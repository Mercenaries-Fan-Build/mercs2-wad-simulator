//! Gate of `mercs2_water::grid::build_grid` (`FUN_00486390`) against the executable.
//!
//! `gate_data/grid/grid_rows.txt`, written by
//! <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/water_surface/grid/grid_rows.py>,
//! holds one row per capture of the five and 23 synthetic rows per capture. A capture row's expected words
//! are the capture's own `W+0x9E0..0xA27` and `W+0xC50..0xC8F`, and its `rcp` line the estimates the
//! capture CPU's `rcpps` gave for the LOD points' w (the rows' other divides use the port's estimate). A
//! synthetic row's inputs were poked into a capture's state, its slot rebuilt by the exe's `FUN_00858F30`
//! and its words written by the exe bytes of `FUN_00486390`, executed.
//!
//! The watermap heights of a row are only the cells of the rectangle the band scan reads; the rest are NaN,
//! so a read outside it shows in the result.

use std::collections::HashMap;

use mercs2_water::grid::{build_grid, rcpps_estimate, GridBuild, GridInputs};
use mercs2_water::Watermap;

struct Row {
    name: String,
    kind: String,
    flags: [bool; 3],
    rec: Vec<f32>,
    corners: Vec<f32>,
    view: [f32; 16],
    c2w: [f32; 16],
    proj: [f32; 16],
    amp: f32,
    map: Option<Watermap>,
    rcp: HashMap<u32, f32>,
    out: Vec<u32>,
    invisible: bool,
    skipped: bool,
}

fn f32s(tokens: &[&str]) -> Vec<f32> {
    tokens.iter().map(|t| f32::from_bits(u32::from_str_radix(t, 16).unwrap())).collect()
}

fn rows() -> Vec<Row> {
    let text = include_str!("../gate_data/grid/grid_rows.txt");
    let mut rows = Vec::new();
    let mut cur: Option<Row> = None;
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let t: Vec<&str> = line.split(' ').collect();
        match t[0] {
            "row" => {
                cur = Some(Row {
                    name: t[1].to_string(),
                    kind: t[2].to_string(),
                    flags: [false; 3],
                    rec: vec![],
                    corners: vec![],
                    view: [0.0; 16],
                    c2w: [0.0; 16],
                    proj: [0.0; 16],
                    amp: 0.0,
                    map: None,
                    rcp: HashMap::new(),
                    out: vec![],
                    invisible: false,
                    skipped: false,
                })
            }
            "end" => rows.push(cur.take().unwrap()),
            key => {
                let r = cur.as_mut().unwrap();
                match key {
                    "flags" => r.flags = [t[1] == "1", t[2] == "1", t[3] == "1"],
                    "rec" => r.rec = f32s(&t[1..]),
                    "corners" => r.corners = f32s(&t[1..]),
                    "view" => r.view = f32s(&t[1..]).try_into().unwrap(),
                    "c2w" => r.c2w = f32s(&t[1..]).try_into().unwrap(),
                    "proj" => r.proj = f32s(&t[1..]).try_into().unwrap(),
                    "amp" => r.amp = f32s(&t[1..])[0],
                    "wm" if t[1] == "none" => {}
                    "wm" => {
                        let (nx, nz): (usize, usize) = (t[1].parse().unwrap(), t[2].parse().unwrap());
                        let cell_x0_z0 = f32s(&t[3..6]);
                        assert_eq!(t[6], "rect");
                        let rect: Vec<i64> = t[7..11].iter().map(|v| v.parse().unwrap()).collect();
                        let mut heights = vec![f32::NAN; nx * nz];
                        let hs = f32s(&t[11..]);
                        let mut k = 0;
                        for iz in rect[1]..=rect[3] {
                            for ix in rect[0]..=rect[2] {
                                heights[iz as usize * nx + ix as usize] = hs[k];
                                k += 1;
                            }
                        }
                        assert_eq!(k, hs.len());
                        r.map = Some(Watermap::from_parts(nx, nz, cell_x0_z0[0], cell_x0_z0[1], cell_x0_z0[2], heights, vec![255; nx * nz]));
                    }
                    "rcp" => {
                        for pair in t[1..].iter().filter(|p| !p.is_empty() && **p != "exact") {
                            let (w, v) = pair.split_once(':').unwrap();
                            r.rcp.insert(u32::from_str_radix(w, 16).unwrap(), f32::from_bits(u32::from_str_radix(v, 16).unwrap()));
                        }
                    }
                    "out" => match t[1] {
                        "skipped" => r.skipped = true,
                        "invisible" => r.invisible = true,
                        "visible" => r.out = t[2..].iter().map(|w| u32::from_str_radix(w, 16).unwrap()).collect(),
                        other => panic!("out {other}"),
                    },
                    other => panic!("row key {other}"),
                }
            }
        }
    }
    rows
}

fn inputs(r: &Row) -> GridInputs<'_> {
    let c: Vec<[f32; 3]> = r.corners.chunks(3).map(|c| [c[0], c[1], c[2]]).collect();
    GridInputs {
        view_enabled: r.flags[0],
        view_index_is_2: r.flags[1],
        water_globals: r.flags[2],
        near: r.rec[0],
        far: r.rec[1],
        forward: [r.rec[2], r.rec[3], r.rec[4]],
        eye: [r.rec[5], r.rec[6], r.rec[7]],
        corners: c.try_into().unwrap(),
        view: r.view,
        camera_to_world: r.c2w,
        projection: r.proj,
        watermap: r.map.as_ref(),
        amplitude_sum: r.amp,
    }
}

/// The departure from retail, measured: with the port's estimate in place of the capture CPU's `rcpps`
/// for the LOD points, the capture rows that pin those values (NG and WI) come out different, by the
/// ill-conditioning of the grid (grid spec §5); mid-mission, whose points all divide as `f32(1/w)` gives,
/// does not.
#[test]
fn the_port_rcpps_estimate_differs_from_the_capture_cpu_on_two_captures() {
    let mut differing = Vec::new();
    for r in rows().iter().filter(|r| r.kind == "capture" && !r.rcp.is_empty()) {
        let with_cpu = build_grid(&inputs(r), |w: f32| r.rcp.get(&w.to_bits()).copied().unwrap_or_else(|| rcpps_estimate(w))).unwrap();
        let with_estimate = build_grid(&inputs(r), rcpps_estimate).unwrap();
        if with_cpu != with_estimate {
            differing.push(r.name.clone());
        }
    }
    assert_eq!(differing.len(), 2, "{differing:?}");
}

#[test]
fn build_grid_equals_the_executable_on_every_row() {
    let rows = rows();
    assert_eq!(rows.len(), 120);
    let (mut visible, mut invisible, mut skipped, mut captures) = (0, 0, 0, 0);
    for r in &rows {
        let rcp = |w: f32| r.rcp.get(&w.to_bits()).copied().unwrap_or_else(|| rcpps_estimate(w));
        let got = build_grid(&inputs(r), rcp).unwrap_or_else(|e| panic!("{}: {e}", r.name));
        captures += usize::from(r.kind == "capture");
        match got {
            GridBuild::Skipped => {
                assert!(r.skipped, "{}: skipped", r.name);
                skipped += 1;
            }
            GridBuild::Invisible => {
                assert!(r.invisible, "{}: invisible", r.name);
                invisible += 1;
            }
            GridBuild::Visible(w) => {
                let words: Vec<u32> = w.sub_div_params.iter().chain(w.wake_world_uv.iter()).map(|x| x.to_bits()).collect();
                assert_eq!(words, r.out, "{} ({}): SubDivParams and WakeWorldUV words", r.name, r.kind);
                visible += 1;
            }
        }
    }
    assert_eq!(captures, 5);
    // Every branch of the builder is in the table: visible and invisible frames, the early exits.
    assert!(visible >= 60 && invisible >= 5 && skipped >= 8, "visible {visible}, invisible {invisible}, skipped {skipped}");
}
