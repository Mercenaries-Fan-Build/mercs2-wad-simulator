//! Havok's convex geometry from points as the P2b hull `0x4363A0` builds it: createConvexGeometry
//! `0x906AD0` (`0x905C00` → `0x93F7C0`), then the `hkpConvexVerticesShape` ctor `0x8BBAF0` on the vertices
//! and planes it leaves.
//!
//! `0x906AD0(&{points, n, 0x10}, &geometry, &planes, 1)` (`0x436B8D`): `0x905C00` hands 16-aligned points
//! with stride 0x10 straight to `0x93F7C0(points, n, builder, geometry, 1)` (`0x905C0B`–`0x905C2B`), whose
//! tolerance block starts at its `[esp+0xC]` (stores `0x93F7D0`–`0x93F85E`): byte 0 = 0 (`0x93F824`),
//! byte 1 = 0 (`0x93F82D`), byte 2 = (the last argument == 2) (`0x93F7F2`, `0x93F801`; 0 here, the
//! argument is 1, `0x436B53`), `+4` = f32 `[0xB5A20C]` (2e-5, the weld tolerance), then the other
//! tolerances.
//!
//! Ported, in the exe's order ([`welded_points`]):
//! 1. `0x93F7C0`: the points copied (`fld`/`fstp` per lane, `0x93F870`–`0x93F8BF`), sorted by
//!    [`less_xyz`] with the quicksort `0x936AF0` when there are two or more (`0x93F8C5`–`0x93F8D9`), welded
//!    ([`weld`] with `+4`, `0x93F8E1`–`0x93F8F3`).
//! 2. `0x93F630` (the geometry's vertex count set to 0 by its SecuROM split `0x93F644` → `[0x245551C]` =
//!    `0x433C72`, `mov dword [esi+4], 0`, back to `0x93F64B`, `jle 0x93F69A`): the welded points copied into
//!    the geometry's vertices (`0x93F653`–`0x93F698`); byte 1 = 0 skips `0x9389C0` (`0x93F69D`); sorted again
//!    (`0x93F6B6`–`0x93F6CC`) and welded again (`0x93F6D4`–`0x93F6E1`); byte 2 = 0 skips `0x93B2B0`
//!    (`0x93F6E9`); the hull loop zeroes every w lane (`0x93F72F`–`0x93F740`) and calls the hull builder
//!    `0x93F190` (`0x93F757`).
//!
//! The quicksort `0x936AF0` has the control flow of [`super::sort::hoare_quicksort`] (pivot item
//! `(lo + hi) >> 1` copied once per pass, `0x936B00`–`0x936B2E`; the exchange `0x936BCD`–`0x936C25`; the
//! recursion on (lo, j) and the loop on (i, hi), `0x936C3A`–`0x936C59`). Its copies and the exchange are
//! `fld`/`fstp dword` of each lane, which keep every float but a signalling NaN; the points are products of
//! x87 and SSE arithmetic (`0x4363A0`), which make no signalling NaN.
//!
//! Not ported: the hull builder `0x93F190` and the rest of `0x93F630`'s loop (`0x93D2B0`, `0x9399E0`), the
//! validity test `0x943290` with its retries and planar path, the triangles `0x93D550`, the planes
//! `0x93D620`, and the ctor `0x8BBAF0`. [`convex_vertices_shape`] stops there with an error naming them.

use super::shape::ConvexVerticesShape;
use super::sort::hoare_quicksort;
use super::x87::{ld, st};

/// `[0xB5A20C]`: the tolerance block's `+4`, the squared distance under which [`weld`] merges two points.
const WELD_TOLERANCE: u32 = 0x37A7_C5AC;
/// `qword [0xB57FB0]`: how far below a point's x [`weld`] looks back for a point to merge it with.
const WELD_X_WINDOW: u64 = 0x3F84_7AE1_4000_0000;

/// `0x938740(&out, a, b)`, the quicksort's comparator here (pushed at `0x93F6BE` and `0x93F8CA`): a.x < b.x,
/// or x equal (`fucompp`, an unordered pair is not equal) and a.y < b.y, or x and y equal and a.z < b.z
/// (`fcompp` on the floats, a NaN compares false).
fn less_xyz(a: &[f32; 4], b: &[f32; 4]) -> bool {
    a[0] < b[0] || (a[0] == b[0] && (a[1] < b[1] || (a[1] == b[1] && a[2] < b[2])))
}

/// The x87 sum the weld's distance takes (`0x9394CB`–`0x9394E7`): (y·y + x·x) + z·z of the differences,
/// stored as a float.
fn dist2(e: &[f32; 4], p: &[f32; 4]) -> f32 {
    let d = [st(ld(e[0]) - ld(p[0])), st(ld(e[1]) - ld(p[1])), st(ld(e[2]) - ld(p[2]))];
    st((ld(d[1]) * ld(d[1]) + ld(d[0]) * ld(d[0])) + ld(d[2]) * ld(d[2]))
}

/// `0x939460(tolerance, &array, &count)`: the x-sorted points welded in place. In order, each point is
/// compared with the points already kept, from the last kept backward while that one's x is not below
/// the point's x − [`WELD_X_WINDOW`] (the difference held on the x87 stack, `0x9394A0`–`0x9394AD`).
/// - No kept point within the tolerance (squared distance not below it, `0x9394EF`–`0x9394F6`): the point
///   is kept (`0x939501`–`0x939522`, all four lanes).
/// - A kept point e within it (`0x93952A`): the point is dropped, and so is every point after it, in
///   order, whose squared distance to e is below the tolerance; the first that is not ends the run
///   (`0x93953B`–`0x9396EA`, four at a time, then one at a time).
///
/// The array's count becomes the kept number (`0x939703`–`0x939733`).
fn weld(tolerance: f32, v: &mut Vec<[f32; 4]>) {
    let window = f64::from_bits(WELD_X_WINDOW);
    let tol = ld(tolerance);
    let mut kept = 0usize;
    let mut i = 0usize;
    while i < v.len() {
        let p = v[i];
        let low = ld(p[0]) - window;
        let mut matched = None;
        let mut k = kept;
        while k > 0 {
            let e = v[k - 1];
            if ld(e[0]) < low {
                break;
            }
            if ld(dist2(&e, &p)) < tol {
                matched = Some(e);
                break;
            }
            k -= 1;
        }
        match matched {
            None => {
                v[kept] = p;
                kept += 1;
            }
            Some(e) => {
                while i + 1 < v.len() && ld(dist2(&e, &v[i + 1])) < tol {
                    i += 1;
                }
            }
        }
        i += 1;
    }
    v.truncate(kept);
}

/// One sort and weld of `0x93F7C0` / `0x93F630`: the quicksort `0x936AF0` with [`less_xyz`] when there are
/// two or more points, then [`weld`].
fn sort_and_weld(v: &mut Vec<[f32; 4]>, tolerance: f32) {
    if v.len() > 1 {
        let hi = v.len() as i32 - 1;
        hoare_quicksort(v, &less_xyz, 0, hi);
    }
    weld(tolerance, v);
}

/// The vertices the hull builder `0x93F190` gets at its first call (`0x93F757`): the points sorted and
/// welded by `0x93F7C0`, copied into the geometry and sorted and welded again by `0x93F630`, every w lane
/// 0 (`0x93F72F`–`0x93F740`).
fn welded_points(points: &[[f32; 4]]) -> Vec<[f32; 4]> {
    let tolerance = f32::from_bits(WELD_TOLERANCE);
    let mut v = points.to_vec();
    sort_and_weld(&mut v, tolerance);
    sort_and_weld(&mut v, tolerance);
    for p in &mut v {
        p[3] = 0.0;
    }
    v
}

/// The `hkpConvexVerticesShape` with convex radius `radius` that createConvexGeometry `0x906AD0` and the
/// ctor `0x8BBAF0` build from `points` (the P2b hull `0x4363A0`'s call, `0x436B8D`–`0x436BE5`).
///
/// The builder is ported up to the hull builder `0x93F190` ([`welded_points`]); from there on it is not,
/// and every call ends in an error naming what is missing.
pub fn convex_vertices_shape(points: &[[f32; 4]], radius: f32) -> Result<ConvexVerticesShape, String> {
    let v = welded_points(points);
    Err(format!(
        "createConvexGeometry 0x906AD0 on {} points (welded to {}, convex radius {radius}): the hull builder 0x93F190 (0x93F757) and what follows it (0x93D2B0, 0x9399E0, the validity test 0x943290, the triangles 0x93D550, the planes 0x93D620) and the hkpConvexVerticesShape ctor 0x8BBAF0 are not ported",
        points.len(),
        v.len()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A table of `vehicle_bodies/gate/car_hull_builder.py` (notes repo): its rows by column name.
    fn table(text: &str) -> Vec<std::collections::HashMap<String, String>> {
        let mut lines = text.lines().filter(|l| !l.starts_with('#'));
        let head: Vec<&str> = lines.next().expect("a header").split('\t').collect();
        lines.map(|l| head.iter().map(|h| h.to_string()).zip(l.split('\t').map(str::to_string)).collect()).collect()
    }

    /// `x,y,z,w;…` hex words.
    fn vec4s(s: &str) -> Vec<[f32; 4]> {
        s.split(';')
            .filter(|p| !p.is_empty())
            .map(|p| {
                let w: Vec<f32> = p.split(',').map(|h| f32::from_bits(u32::from_str_radix(h, 16).expect("a hex word"))).collect();
                [w[0], w[1], w[2], w[3]]
            })
            .collect()
    }

    fn bits(v: &[[f32; 4]]) -> Vec<[u32; 4]> {
        v.iter().map(|p| p.map(f32::to_bits)).collect()
    }

    /// The emulator tables: the 73 `UseIkarugaShape` car templates (points from `mercs2_probe
    /// car-hull-points`), the 19 cars of the mid-mission capture and the 3 of the flying-winch one (points
    /// from `car_hull.py`), and two rows made to weld: the mid-mission car `0x000D4ECE`'s points with copies
    /// and moves within the weld tolerance added (no car's points weld).
    fn rows() -> Vec<(&'static str, std::collections::HashMap<String, String>)> {
        let mut out = Vec::new();
        for (name, text) in [
            ("templates", include_str!("gate_data/convex_geometry/car_hull_builder_templates.tsv")),
            ("MM", include_str!("gate_data/convex_geometry/car_hull_builder_MM.tsv")),
            ("WI", include_str!("gate_data/convex_geometry/car_hull_builder_WI.tsv")),
            ("weld", include_str!("gate_data/convex_geometry/car_hull_builder_weld.tsv")),
        ] {
            for r in table(text) {
                out.push((name, r));
            }
        }
        out
    }

    /// The front stage, bit for bit: the exe's own `0x906AD0` run in the emulator on each row's points
    /// gives, at the first entry of the hull builder `0x93F190`, the vertex array `welded`; the port's
    /// [`welded_points`] gives the same on all 97 rows. No car's 16 points weld; the two weld rows drop 9
    /// and 7 (the weld's merge arm, runs of up to six). Negative control: a sort on x alone (the prisms'
    /// points come in x ties) leaves another order on every row.
    #[test]
    fn the_points_reach_the_hull_builder_sorted_and_welded_as_the_exe_leaves_them() {
        let rows = rows();
        assert_eq!(rows.len(), 97, "rows: 73 templates, 19 + 3 captured cars, 2 weld rows");
        let mut welded_away = std::collections::BTreeMap::new();
        for (name, r) in &rows {
            let points = vec4s(&r["points"]);
            let want = vec4s(&r["welded"]);
            let got = welded_points(&points);
            assert_eq!(bits(&got), bits(&want), "{name} {}: the welded vertices", r["key"]);
            *welded_away.entry(*name).or_insert(0) += points.len() - got.len();
            let mut control = points.clone();
            let hi = control.len() as i32 - 1;
            hoare_quicksort(&mut control, &|a: &[f32; 4], b: &[f32; 4]| a[0] < b[0], 0, hi);
            weld(f32::from_bits(WELD_TOLERANCE), &mut control);
            for p in &mut control {
                p[3] = 0.0;
            }
            assert_ne!(bits(&control), bits(&want), "{name} {}: the negative control (a sort on x alone)", r["key"]);
        }
        assert_eq!(welded_away.into_iter().collect::<Vec<_>>(), [("MM", 0), ("WI", 0), ("templates", 0), ("weld", 16)], "points welded away, by table");
    }

    /// [`convex_vertices_shape`] stops at the hull builder with an error naming it.
    #[test]
    fn the_shape_is_refused_at_the_hull_builder() {
        let (_, r) = &rows()[0];
        let e = convex_vertices_shape(&vec4s(&r["points"]), 0.1).expect_err("the hull builder is not ported");
        assert!(e.contains("0x93F190") && e.contains("0x8BBAF0"), "{e}");
    }
}
