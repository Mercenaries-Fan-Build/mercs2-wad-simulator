//! Gate P12: the nearest road `FUN_004DF0C0` ([`RoadTable::nearest`]) with the path's nearest point `FUN_00461540`
//! ([`PathSpline::nearest`]), against the exe's own bytes run on both captures.
//!
//! The table `gate_data/p12_nearest_road.tsv` is written by the notes repo's
//! `docs/reverse_engineer/population_spawner/gates/p12_nearest_road_emu.py` (its docstring has the row layout). Two
//! states: `mm`, the mid-mission capture as it is (68 active roads, 71 table keys), whose first case is the player's
//! point as `0x503633` passes it (the script asserts the exe's answer is the road the frame stored at `[0xED557C]`);
//! `ng`, the new-game capture with 40 roads added to the active roads by the exe's `0x56F060`, whose first walk builds
//! their entries (the `warm` row: its table is the state of the cases after it). Per case (the point, radius and lane
//! type, any entry released first by `0x633100`), compared: the answer and `t` bit for bit, each `0x461540` call of the
//! walk (its segment, `t` and squared distance, against [`PathSpline::nearest`] on the port's entry), the keys the walk
//! built (`0x4DF14E`) and the entries it took, the table's counts and every changed slot.

use std::collections::HashMap;

use mercs2_population::{ActiveRoads, PathSpline, RoadContainer, RoadEntry, RoadSource, RoadTable, ROAD_POOL, ROAD_TABLE_SLOTS};

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn f(s: &str) -> f32 {
    f32::from_bits(hex(s))
}

fn table() -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/p12_nearest_road.tsv");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[derive(Default, Clone)]
struct Data {
    rows: HashMap<(RoadContainer, u32), Vec<u32>>,
    templates: HashMap<u32, u32>,
    transforms: HashMap<u32, ([f32; 3], [f32; 4])>,
    /// Path name → (state word, the port's spline of its points).
    paths: HashMap<u32, (u16, PathSpline)>,
}

impl RoadSource for Data {
    fn own_row(&self, c: RoadContainer, key: u32) -> Option<&[u32]> {
        self.rows.get(&(c, key)).map(|v| v.as_slice())
    }
    fn template_of(&self, key: u32) -> u32 {
        self.templates.get(&key).copied().unwrap_or(0)
    }
    fn transform(&self, key: u32) -> Option<([f32; 3], [f32; 4])> {
        self.transforms.get(&key).copied()
    }
    fn path(&self, name: u32) -> Option<&PathSpline> {
        self.paths.get(&name).filter(|(state, _)| *state == 2 || *state == 4).map(|(_, s)| s)
    }
}

fn container(s: &str) -> RoadContainer {
    match s {
        "road" => RoadContainer::Road,
        "lanes" => RoadContainer::LaneData,
        "lzd" => RoadContainer::LaneZeroDirection,
        _ => panic!("container {s:?}"),
    }
}

/// One state: its inputs and its cases' rows, in order.
#[derive(Default)]
struct State<'a> {
    name: &'a str,
    data: Data,
    slots: Vec<(u32, usize)>,
    count: usize,
    pool: Vec<RoadEntry>,
    free: Vec<usize>,
    active: Vec<u32>,
    adds: Vec<u32>,
    cases: Vec<Vec<&'a [&'a str]>>,
    warm: Option<&'a str>,
}

fn states<'a>(rows: &'a [Vec<&'a str>]) -> Vec<State<'a>> {
    let mut out: Vec<State> = Vec::new();
    for r in rows {
        if r[0] == "state" {
            out.push(State {
                name: r[1],
                slots: vec![(0, 0); ROAD_TABLE_SLOTS],
                pool: vec![RoadEntry::from_words(&[0; 40]); ROAD_POOL],
                ..State::default()
            });
            continue;
        }
        let s = out.last_mut().expect("a state row first");
        let d = &mut s.data;
        match r[0] {
            "own" => {
                d.rows.insert((container(r[1]), hex(r[2])), r[3..].iter().map(|s| hex(s)).collect());
            }
            "key" => {
                let k = hex(r[1]);
                d.templates.insert(k, hex(r[2]));
                if r[3] == "1" {
                    let v: Vec<f32> = r[4..11].iter().map(|s| f(s)).collect();
                    d.transforms.insert(k, ([v[0], v[1], v[2]], [v[3], v[4], v[5], v[6]]));
                }
            }
            "path" => {
                let n: usize = r[3].parse().unwrap();
                let w: Vec<f32> = r[4..].iter().map(|s| f(s)).collect();
                assert_eq!(w.len(), 3 * n, "path {}", r[1]);
                let pts = (0..n).map(|i| [w[3 * i], w[3 * i + 1], w[3 * i + 2]]).collect();
                d.paths.insert(hex(r[1]), (r[2].parse().unwrap(), PathSpline::new(pts)));
            }
            "usespath" | "nopath" => {}
            "t1" => s.slots[r[1].parse::<usize>().unwrap()] = (hex(r[2]), r[3].parse().unwrap()),
            "pool" => {
                let w: [u32; 40] = std::array::from_fn(|i| hex(r[2 + i]));
                s.pool[r[1].parse::<usize>().unwrap()] = RoadEntry::from_words(&w);
            }
            "t1n" => s.count = r[1].parse().unwrap(),
            "free" => s.free = r[1..].iter().map(|x| x.parse().unwrap()).collect(),
            "act" => s.active = r[1..].iter().map(|x| hex(x)).collect(),
            "add" => s.adds.push(hex(r[1])),
            "case" => s.cases.push(vec![r.as_slice()]),
            "warm" => s.warm = Some(r[1]),
            "set" | "pn" | "bld" | "res" | "tab" | "dt1" => s.cases.last_mut().expect("a case row first").push(r.as_slice()),
            other => panic!("row kind {other}"),
        }
    }
    out
}

#[test]
fn the_nearest_road_matches_the_exe() {
    let text = table();
    let rows: Vec<Vec<&str>> =
        text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(|l| l.split('\t').collect()).collect();
    let all = states(&rows);
    assert_eq!(all.iter().map(|s| s.name).collect::<Vec<_>>(), ["mm", "ng"]);
    let (mut walks, mut found, mut built, mut calls) = (0, 0, 0, 0);
    for st in &all {
        let mut active = ActiveRoads::default();
        for &k in st.active.iter().chain(&st.adds) {
            active.add(k).unwrap();
        }
        let mut base = RoadTable::from_state(&st.slots, st.count, st.pool.clone(), st.free.clone()).unwrap();
        let mut first = true;
        for c in &st.cases {
            let head = c[0];
            let name = head[1];
            if first && st.name == "mm" {
                assert_eq!(name, "player0", "mm's first case is the player's point");
            }
            first = false;
            let p = [f(head[2]), f(head[3]), f(head[4])];
            let (radius, kind) = (f(head[5]), head[6].parse::<u32>().unwrap());
            let mut table = base.clone();
            let mut want_builds = Vec::new();
            let (mut res, mut tab, mut dt1, mut near) = (None, None, Vec::new(), Vec::new());
            for r in &c[1..] {
                match r[0] {
                    "set" => {
                        assert_eq!(r[2], "release", "{name}: set {:?}", r[2]);
                        table.release(hex(r[3])).unwrap();
                    }
                    "bld" => want_builds = r[2..].iter().map(|s| hex(s)).collect::<Vec<u32>>(),
                    "res" => res = Some((hex(r[2]), hex(r[3]))),
                    "tab" => tab = Some((r[2].parse::<usize>().unwrap(), r[3].parse::<usize>().unwrap())),
                    "dt1" => dt1.push((r[2].parse::<usize>().unwrap(), hex(r[3]), r[4].parse::<usize>().unwrap())),
                    "pn" => near.push((hex(r[2]), r[3].parse::<usize>().unwrap(), hex(r[4]), hex(r[5]))),
                    other => panic!("{name}: row {other}"),
                }
            }
            let free_before = table.free();
            let got = table.nearest(&st.data, &active, p, radius, kind).unwrap_or_else(|e| panic!("{name}: {e}"));
            let added: Vec<u32> = active.list().iter().copied().filter(|&k| table.entry(k).is_some()).collect();
            for k in &want_builds {
                assert!(added.contains(k), "{name}: the exe built 0x{k:08X}; the port's table lacks it");
            }
            assert_eq!(free_before - table.free(), want_builds.len(), "{name}: entries the walk took from the free list");
            let (key, t) = res.unwrap_or_else(|| panic!("{name}: no res row"));
            assert_eq!((got.key, got.t.to_bits()), (key, t), "{name}: the road and t ({} vs {})", got.t, f32::from_bits(t));
            assert_eq!(Some((table.len(), table.free())), tab, "{name}: table and free counts");
            let mut changed = Vec::new();
            for s in 0..ROAD_TABLE_SLOTS {
                let (k, v) = table.keys().slot(s);
                let (bk, bv) = base.keys().slot(s);
                if (k, v) != (bk, bv) && !(k == 0 && bk == 0) {
                    changed.push((s, k, if k == 0 { 0 } else { v }));
                }
            }
            assert_eq!(changed, dt1, "{name}: the road table's changed slots");
            // each 0x461540 call of the exe's walk against the port's, on the entry the port's walk left
            for &(k, seg, t, d2) in &near {
                let e = table.entry(k).unwrap_or_else(|| panic!("{name}: no entry for 0x{k:08X}"));
                let road = mercs2_population::component_row(&st.data, RoadContainer::Road, k).expect("Road row");
                let path = st.data.path(road[0]).expect("the path asset");
                let got = path.nearest(&e.matrix, p).unwrap_or_else(|err| panic!("{name}: {err}"));
                assert_eq!(
                    (got.segment, got.t.unwrap_or(0.0).to_bits(), got.distance_sq.to_bits()),
                    (seg, t, d2),
                    "{name}: 0x461540 on 0x{k:08X}: segment, t, squared distance ({got:?})"
                );
            }
            calls += near.len();
            walks += 1;
            found += usize::from(got.key != 0);
            built += want_builds.len();
            if st.warm == Some(name) {
                base = table;
            }
        }
    }
    println!("P12: {walks} walks ({found} found a road, {built} builds, {calls} 0x461540 calls) equal the exe's");
    assert!(walks >= 2900 && found > walks / 3 && built >= 40 && calls > walks, "walks {walks}, found {found}, built {built}, calls {calls}");
}
