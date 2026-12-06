//! Gate P13: the road frame `FUN_004DC990` ([`PathSpline::frame`]) with the segment locate `FUN_00461470`
//! ([`PathSpline::locate`]) and the Hermite point and derivative `FUN_0041BED0` ([`PathSpline::evaluate`]), and the
//! lane select `FUN_00502650` ([`lane_select`], on [`lane_bounds`]), against the exe's own bytes run on both captures.
//!
//! The table `gate_data/p13_path_frame.tsv` is written by the notes repo's
//! `docs/reverse_engineer/population_spawner/gates/p13_path_frame_emu.py` (its docstring has the row layout): 48 roads
//! per capture whose lookup answers true (12 per capture in the in-repo table; `MERCS2_P13_FULL=<path>` runs all of
//! them), each path at t values on and next to every share boundary, the clamps, signed zeros, NaNs and random ones;
//! synthetic paths with a zero and a negative-zero share, one point and no points; every `LaneData` row those roads use
//! and five synthetic ones, at x on and next to every lane bound, with the side byte under stale upper bytes and
//! `along` signed, zero and NaN. Every path's arrays are the capture's; for a captured path the test also checks that
//! [`PathSpline::new`] of its points gives them. Compared bit for bit: the segment and `u`, the point and the
//! tangent (and whether the tangent was written), the frame's point, direction and across, and the select's answer,
//! lane, direction and the outside distance (and whether it was written).

use std::collections::HashMap;

use mercs2_population::{lane_bounds, lane_select, PathSpline};

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn f(s: &str) -> f32 {
    f32::from_bits(hex(s))
}

fn floats(v: &[&str]) -> Vec<f32> {
    v.iter().map(|s| f(s)).collect()
}

fn table() -> String {
    let path = match std::env::var("MERCS2_P13_FULL") {
        Ok(p) => std::path::PathBuf::from(p),
        Err(_) => std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/p13_path_frame.tsv"),
    };
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn bits3(v: [f32; 3]) -> [u32; 3] {
    v.map(f32::to_bits)
}

fn spline(path: &[&str], chords: &[&str], tans: &[&str], shares: &[&str]) -> PathSpline {
    let n: usize = path[2].parse().unwrap();
    let pts = floats(&path[4..]);
    assert_eq!(pts.len(), 3 * n, "{}: points", path[1]);
    PathSpline {
        points: pts.chunks(3).map(|c| [c[0], c[1], c[2]]).collect(),
        chords: floats(&chords[2..]),
        arcs: Vec::new(),
        tangents: floats(&tans[2..]).chunks(3).map(|c| [c[0], c[1], c[2]]).collect(),
        fractions: floats(&shares[2..]),
        length: f(path[3]),
    }
}

#[test]
fn the_path_frame_and_lane_select_match_the_exe() {
    let text = table();
    let rows: Vec<Vec<&str>> = text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(|l| l.split('\t').collect()).collect();
    let mut paths: HashMap<&str, PathSpline> = HashMap::new();
    let mut entries: HashMap<&str, [f32; 16]> = HashMap::new();
    let mut lanes: HashMap<&str, [u32; 16]> = HashMap::new();
    let (mut checked, mut loc, mut ev, mut unwritten, mut fr, mut sel, mut hits) = (0, 0, 0, 0, 0, 0, 0);
    let mut i = 0;
    while i < rows.len() {
        let r = &rows[i];
        match r[0] {
            "path" => {
                assert_eq!((rows[i + 1][0], rows[i + 2][0], rows[i + 3][0]), ("chords", "tans", "shares"), "row {i}");
                paths.insert(r[1], spline(r, &rows[i + 1], &rows[i + 2], &rows[i + 3]));
                i += 4;
                continue;
            }
            "check" => {
                let s = &paths[r[1]];
                let n = PathSpline::new(s.points.clone());
                let b = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
                assert_eq!(b(&n.chords), b(&s.chords), "{}: chords", r[1]);
                assert_eq!(n.tangents.iter().map(|t| bits3(*t)).collect::<Vec<_>>(), s.tangents.iter().map(|t| bits3(*t)).collect::<Vec<_>>(), "{}: tangents", r[1]);
                assert_eq!(b(&n.fractions), b(&s.fractions), "{}: shares", r[1]);
                assert_eq!(n.length.to_bits(), s.length.to_bits(), "{}: length", r[1]);
                checked += 1;
            }
            "entry" => {
                let m: Vec<f32> = floats(&r[2..18]);
                entries.insert(r[1], m.try_into().unwrap());
            }
            "lanes" => {
                let w: Vec<u32> = r[2..18].iter().map(|s| hex(s)).collect();
                lanes.insert(r[1], w.try_into().unwrap());
            }
            "loc" => {
                let (seg, u) = paths[r[1]].locate(f(r[2]));
                assert_eq!((seg, u.to_bits()), (r[3].parse::<i32>().unwrap(), hex(r[4])), "loc {} t {}", r[1], r[2]);
                loc += 1;
            }
            "ev" => {
                let got = paths[r[1]].evaluate(r[2].parse().unwrap(), f(r[3]));
                let want: Vec<u32> = r[5..11].iter().map(|s| hex(s)).collect();
                match got {
                    Some((p, t)) => {
                        assert_eq!(r[4], "1", "ev {} seg {}: the exe wrote no tangent", r[1], r[2]);
                        assert_eq!([bits3(p), bits3(t)].concat(), want, "ev {} seg {} u {}", r[1], r[2], r[3]);
                    }
                    None => {
                        assert_eq!(r[4], "0", "ev {} seg {}: the exe wrote the tangent", r[1], r[2]);
                        assert_eq!(&want[..3], &[0, 0, 0], "ev {} seg {}: the point", r[1], r[2]);
                        unwritten += 1;
                    }
                }
                ev += 1;
            }
            "fr" => {
                let got = paths[r[1]].frame(&entries[r[2]], f(r[3])).unwrap_or_else(|e| panic!("fr {} t {}: {e}", r[1], r[3]));
                let want: Vec<u32> = r[4..13].iter().map(|s| hex(s)).collect();
                assert_eq!([bits3(got.point), bits3(got.direction), bits3(got.across)].concat(), want, "fr {} {} t {}", r[1], r[2], r[3]);
                fr += 1;
            }
            "sel" => {
                let row = &lanes[r[1]];
                let (_, lo, hi) = lane_bounds(row);
                let got = lane_select(row, &lo, &hi, f(r[2]), hex(r[3]) & 0xFF != 0, f(r[4]));
                let al: u32 = r[5].parse().unwrap();
                let want_hit = (al != 0).then(|| (r[6].parse::<i32>().unwrap(), r[7].parse::<i32>().unwrap()));
                let want_out = (r[8] == "1").then(|| hex(r[9]));
                assert_eq!((got.hit, got.outside.map(f32::to_bits)), (want_hit, want_out), "sel {} x {} side {} along {}", r[1], r[2], r[3], r[4]);
                hits += usize::from(got.hit.is_some());
                sel += 1;
            }
            k => panic!("row {i}: unknown kind {k:?}"),
        }
        i += 1;
    }
    println!("P13: {checked} captured paths checked, {loc} locates, {ev} evaluates ({unwritten} without a tangent), {fr} frames, {sel} lane selects ({hits} hits)");
    assert!(checked > 0 && loc > 0 && ev > 0 && unwritten > 0 && fr > 0 && sel > 0 && hits > 0 && hits < sel, "P13: a kind of case is missing");
}
