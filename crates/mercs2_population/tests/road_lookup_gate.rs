//! Gate P8: the road lookup `FUN_004DF720` ([`RoadTable::lookup`]) with the runtime road table entries it builds
//! (`FUN_00506220` / `FUN_005062D0`) and the `path` assets' arc lengths ([`PathSpline`], `0x460F50` / `0x463896`),
//! against the exe's own bytes run on the mid-mission capture.
//!
//! The table `gate_data/p8_road_lookup.tsv` is written by the notes repo's
//! `docs/reverse_engineer/population_spawner/gates/p8_road_lookup_emu.py` (its docstring has the row layout): the
//! inputs the lookup reads (each container's own rows, each key's template and transform, the resident `path` assets'
//! points), and per case each lookup's answer, the free list and table counts after it, whether the `LaneZeroDirection`
//! helper ran, and with a true answer the new entry's matrix and box, whose rows the struct points at, the path's name
//! and length, `+0x20` and `+0x24`. Every `spline` row (the arrays the running game's loader left in the asset) is
//! compared with [`PathSpline::new`] of the same points, and every `cap` row (an entry the running game built) with the
//! port's entry for that key.
//!
//! The in-repo table holds a subset of the capture's 3732 roads (see the script); `MERCS2_P8_FULL=<tsv>` also runs the
//! full table the script writes beside it.

use std::collections::HashMap;

use mercs2_population::{PathSpline, RoadContainer, RoadSource, RoadTable, ROAD_POOL};

/// `[0xDD1274]` in the mid-mission capture: the free entries before every case.
const CAPTURE_FREE: usize = 953;

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn f(s: &str) -> f32 {
    f32::from_bits(hex(s))
}

#[derive(Default, Clone)]
struct Data {
    rows: HashMap<(RoadContainer, u32), Vec<u32>>,
    templates: HashMap<u32, u32>,
    transforms: HashMap<u32, ([f32; 3], [f32; 4])>,
    /// Path name → (state word, the port's spline of its points).
    paths: HashMap<u32, (u16, PathSpline)>,
    /// Keys answered with a transform the capture does not hold (the drained pool of `set free 0`).
    filler: Option<u32>,
}

impl RoadSource for Data {
    fn own_row(&self, c: RoadContainer, key: u32) -> Option<&[u32]> {
        self.rows.get(&(c, key)).map(|v| v.as_slice())
    }
    fn template_of(&self, key: u32) -> u32 {
        self.templates.get(&key).copied().unwrap_or(0)
    }
    fn transform(&self, key: u32) -> Option<([f32; 3], [f32; 4])> {
        if self.filler.is_some_and(|base| key >= base) {
            return Some(([0.0; 3], [0.0, 0.0, 0.0, 1.0]));
        }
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

fn bits(v: &[f32]) -> Vec<u32> {
    v.iter().map(|x| x.to_bits()).collect()
}

/// Runs one table; returns (lookups, true answers, splines, capture entries) compared.
fn run(text: &str) -> (usize, usize, usize, usize) {
    let rows: Vec<Vec<&str>> = text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(|l| l.split('\t').collect()).collect();
    let mut d = Data::default();
    let mut caps: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut splines = 0;
    for r in &rows {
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
            "cap" => {
                caps.insert(hex(r[1]), r[2..].iter().map(|s| hex(s)).collect());
            }
            "path" => {
                let n: usize = r[3].parse().unwrap();
                let w: Vec<f32> = r[4..].iter().map(|s| f(s)).collect();
                assert_eq!(w.len(), 3 * n, "path {}", r[1]);
                let pts = (0..n).map(|i| [w[3 * i], w[3 * i + 1], w[3 * i + 2]]).collect();
                d.paths.insert(hex(r[1]), (r[2].parse().unwrap(), PathSpline::new(pts)));
            }
            "spline" => {
                let name = hex(r[1]);
                let s = &d.paths.get(&name).unwrap_or_else(|| panic!("spline before path {}", r[1])).1;
                let n = s.points.len();
                let w: Vec<u32> = r[2..].iter().map(|s| hex(s)).collect();
                assert_eq!(w.len(), 6 * n + 1, "spline {}", r[1]);
                let tan: Vec<f32> = s.tangents.iter().flatten().copied().collect();
                // the loader leaves the arc and share slots of the last point unwritten (heap contents)
                let seg = n.saturating_sub(1);
                assert_eq!(bits(&s.chords), w[..n], "path 0x{name:08X} chords");
                assert_eq!(bits(&s.arcs), w[n..n + seg], "path 0x{name:08X} arcs");
                if n >= 2 {
                    assert_eq!(bits(&tan), w[2 * n..5 * n], "path 0x{name:08X} tangents");
                }
                assert_eq!(bits(&s.fractions), w[5 * n..5 * n + seg], "path 0x{name:08X} shares");
                assert_eq!(s.length.to_bits(), w[6 * n], "path 0x{name:08X} length");
                splines += 1;
            }
            _ => {}
        }
    }
    let (mut looks, mut trues, mut capped) = (0, 0, std::collections::HashSet::new());
    let mut at = 0;
    while at < rows.len() {
        if rows[at][0] != "case" {
            at += 1;
            continue;
        }
        let name = rows[at][1];
        at += 1;
        let mut src = d.clone();
        let mut table = RoadTable::new();
        let mut empty_pool = false;
        while at < rows.len() && rows[at][0] == "set" {
            match rows[at][1] {
                "free" => {
                    assert_eq!(rows[at][2], "0", "{name}: only an empty free list is modelled");
                    empty_pool = true;
                }
                "state" => src.paths.get_mut(&hex(rows[at][2])).expect("state of a path the table holds").0 = rows[at][3].parse().unwrap(),
                s => panic!("{name}: set {s:?}"),
            }
            at += 1;
        }
        if empty_pool {
            // build entries for keys past every key of the capture until the pool is empty
            src.filler = Some(0xF000_0000);
            for i in 0..ROAD_POOL as u32 {
                assert_eq!(table.lookup(&src, 0xF000_0000 + i).unwrap(), None);
            }
            assert_eq!(table.free(), 0);
        }
        while at < rows.len() && rows[at][0] == "look" {
            let r = &rows[at];
            at += 1;
            looks += 1;
            let key = hex(r[2]);
            let got = table.lookup(&src, key);
            if empty_pool {
                // retail answers false (0x506277); the port, which never releases an entry, stops
                assert_eq!(r[3], "0", "{name}: the exe answers false on an empty pool");
                let e = got.expect_err("the port stops on an empty pool");
                assert!(e.contains("0x633100"), "{name}: {e}");
                continue;
            }
            let got = got.unwrap_or_else(|e| panic!("{name}: 0x{key:08X}: {e}"));
            let exe_free: usize = r[4].parse().unwrap();
            assert_eq!(ROAD_POOL - table.free(), CAPTURE_FREE - exe_free, "{name}: 0x{key:08X}: entries taken");
            assert_eq!(table.len().to_string(), r[5], "{name}: 0x{key:08X}: table count");
            // the helper runs when the LaneZeroDirection path finds a row (0x247C75C)
            assert_eq!(got.as_ref().is_some_and(|v| v.lane_zero.is_some()), r[6] == "1", "{name}: 0x{key:08X}: the LaneZeroDirection helper");
            match (r[3], got) {
                ("0", None) => {
                    // a false answer may still have built the key's entry (0x506220 runs first)
                    let w: Vec<u32> = r[7..].iter().map(|s| hex(s)).collect();
                    match table.entry(key) {
                        None => assert!(w.is_empty(), "{name}: 0x{key:08X}: the exe built an entry, the port none"),
                        Some(e) => {
                            assert_eq!(w.len(), 20, "{name}: 0x{key:08X}: the port built an entry, the exe none");
                            let e = e.words();
                            assert_eq!(e[..16], w[..16], "{name}: 0x{key:08X}: matrix of a false answer's entry");
                            assert_eq!(e[35..39], w[16..20], "{name}: 0x{key:08X}: box of a false answer's entry");
                        }
                    }
                }
                ("1", Some(v)) => {
                    trues += 1;
                    let w: Vec<u32> = r[7..].iter().map(|s| hex(s)).collect();
                    let e = v.entry.words();
                    assert_eq!(e[..16], w[..16], "{name}: 0x{key:08X}: matrix");
                    assert_eq!(e[35..39], w[16..20], "{name}: 0x{key:08X}: box");
                    assert!(e[16..35].iter().all(|&x| x == 0) && e[39] == 0, "{name}: 0x{key:08X}: a new entry's other words");
                    let road_key = if src.own_row(RoadContainer::Road, key).is_some() { key } else { src.template_of(key) };
                    let lanes_key = if src.own_row(RoadContainer::LaneData, key).is_some() { key } else { src.template_of(key) };
                    assert_eq!(v.road[..], *src.own_row(RoadContainer::Road, w[20]).unwrap(), "{name}: 0x{key:08X}: Road row");
                    assert_eq!(v.lanes[..], *src.own_row(RoadContainer::LaneData, w[21]).unwrap(), "{name}: 0x{key:08X}: LaneData row");
                    assert_eq!((road_key, lanes_key), (w[20], w[21]), "{name}: 0x{key:08X}: whose rows");
                    assert_eq!((v.path, v.length.to_bits()), (w[22], w[23]), "{name}: 0x{key:08X}: path and length");
                    // the helper 0x1A53CE0 answered 0 in the emulation: +0x20 = (word != 0)
                    assert_eq!(v.lane_zero.map_or(0, |z| u32::from(z != 0)), w[24], "{name}: 0x{key:08X}: +0x20");
                    assert_eq!(v.word_20().is_err(), v.lane_zero.is_some());
                    assert_eq!(r[r.len() - 1], "1", "{name}: +0x24");
                    if let Some(c) = caps.get(&key) {
                        capped.insert(key);
                        assert_eq!(e[..16], c[..16], "0x{key:08X}: matrix against the running game's entry");
                        assert_eq!(e[35..40], c[35..40], "0x{key:08X}: box against the running game's entry");
                    }
                }
                (a, g) => panic!("{name}: 0x{key:08X}: the exe answers {a}, the port {g:?}"),
            }
        }
    }
    (looks, trues, splines, capped.len())
}

#[test]
fn the_road_lookup_matches_the_exe() {
    let text = include_str!("../gate_data/p8_road_lookup.tsv");
    let (looks, trues, splines, capped) = run(text);
    println!("P8: {looks} lookups ({trues} true), {splines} path splines, {capped} entries of the running game equal the exe's");
    assert!(looks > 0 && trues > 0 && splines > 0 && capped > 0);
    if let Ok(full) = std::env::var("MERCS2_P8_FULL") {
        let text = std::fs::read_to_string(&full).unwrap_or_else(|e| panic!("{full}: {e}"));
        let (looks, trues, splines, capped) = run(&text);
        println!("P8 full table: {looks} lookups ({trues} true), {splines} path splines, {capped} entries of the running game equal the exe's");
    }
}
