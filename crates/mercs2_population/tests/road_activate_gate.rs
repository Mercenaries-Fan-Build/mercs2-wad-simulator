//! New file (one reason): gate P19 has its own table and runner. The road activation `FUN_00506620`
//! ([`RoadTable::activate`], the tail of the `Road` handler's begin `0x66C470`) with the active roads' add `0x56F060` and
//! the entry build `0x506220` it ends in, against the exe's own bytes run on the mid-mission capture.
//!
//! The table `gate_data/p19_road_activate.tsv` is written by the notes repo's
//! `docs/reverse_engineer/population_spawner/gates/p19_road_activate_emu.py` (its docstring has the row layout): each
//! key's own `Road` / `LaneData` / `LaneZeroDirection` / `PopulationDynamicRoad` rows and its template's, its template and
//! transform; per case, after each activation, the active list, the index's occupied slots, and every table key's
//! entry (matrix, box, `+0x9C`). Every case starts from an empty table and empty active roads.
//!
//! The in-repo table holds a subset of the capture's 3732 roads (see the script); `MERCS2_P19_FULL=<tsv>` also runs the
//! full table the script writes beside it.

use std::collections::HashMap;

use mercs2_population::{ActiveRoads, KeyTable, PathSpline, RoadContainer, RoadSource, RoadTable, ROAD_POOL};

/// `[0xDD1274]` in the mid-mission capture: the free entries before every case.
const CAPTURE_FREE: usize = 953;

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

#[derive(Default, Clone)]
struct Data {
    rows: HashMap<(RoadContainer, u32), Vec<u32>>,
    templates: HashMap<u32, u32>,
    transforms: HashMap<u32, ([f32; 3], [f32; 4])>,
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
    fn path(&self, _name: u32) -> Option<&PathSpline> {
        panic!("the activation reads no path asset")
    }
}

fn container(s: &str) -> RoadContainer {
    match s {
        "road" => RoadContainer::Road,
        "lanes" => RoadContainer::LaneData,
        "lzd" => RoadContainer::LaneZeroDirection,
        "pdr" => RoadContainer::PopulationDynamicRoad,
        _ => panic!("container {s:?}"),
    }
}

/// Runs one table; returns (activations, cases, roads the exe added) compared.
fn run(text: &str) -> (usize, usize, usize) {
    let rows: Vec<Vec<&str>> = text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(|l| l.split('\t').collect()).collect();
    let mut d = Data::default();
    for r in &rows {
        match r[0] {
            "own" => {
                d.rows.insert((container(r[1]), hex(r[2])), r[3..].iter().map(|s| hex(s)).collect());
            }
            "key" => {
                let k = hex(r[1]);
                d.templates.insert(k, hex(r[2]));
                if r[3] == "1" {
                    let v: Vec<f32> = r[4..11].iter().map(|s| f32::from_bits(hex(s))).collect();
                    d.transforms.insert(k, ([v[0], v[1], v[2]], [v[3], v[4], v[5], v[6]]));
                }
            }
            _ => {}
        }
    }
    let (mut calls, mut cases, mut added) = (0, 0, 0);
    let mut at = 0;
    while at < rows.len() {
        if rows[at][0] != "case" {
            at += 1;
            continue;
        }
        let name = rows[at][1];
        at += 1;
        cases += 1;
        let mut table = RoadTable::new();
        let mut active = ActiveRoads::default();
        // the exe's index slots and table keys as the rows have built them up so far in this case
        let mut index: HashMap<usize, (u32, u32)> = HashMap::new();
        let mut held: Vec<u32> = Vec::new();
        let mut src = d.clone();
        while rows[at][0] == "set" {
            match rows[at][1] {
                "listn" => {
                    let n: u32 = rows[at][2].parse().unwrap();
                    active = ActiveRoads::from_parts((1..=n).collect(), KeyTable::new());
                }
                "road" => {
                    let row = src.rows.get_mut(&(RoadContainer::Road, hex(rows[at][2]))).unwrap_or_else(|| panic!("{name}: no own Road row to rewrite"));
                    row[rows[at][3].parse::<usize>().unwrap()] = hex(rows[at][4]);
                }
                s => panic!("{name}: set {s:?}"),
            }
            at += 1;
        }
        let d = &src;
        while at < rows.len() && rows[at][0] == "call" {
            let key = hex(rows[at][2]);
            at += 1;
            calls += 1;
            table.activate(d, &mut active, key).unwrap_or_else(|e| panic!("{name}: 0x{key:08X}: {e}"));
            let after = &rows[at];
            assert_eq!(after[0], "after", "{name}: row layout");
            at += 1;
            let n = |i: usize| -> usize { after[i].parse().unwrap() };
            assert_eq!(active.list().len(), n(2), "{name}: 0x{key:08X}: list count");
            assert_eq!(active.index().len(), n(3), "{name}: 0x{key:08X}: index count");
            assert_eq!(table.len(), n(4), "{name}: 0x{key:08X}: table count");
            assert_eq!(ROAD_POOL - table.free(), CAPTURE_FREE - n(5), "{name}: 0x{key:08X}: entries taken");
            let list: Vec<u32> = rows[at][2..].iter().map(|s| hex(s)).collect();
            assert_eq!(rows[at][0], "list");
            at += 1;
            assert_eq!(active.list(), &list[..], "{name}: 0x{key:08X}: the active list");
            while at < rows.len() && rows[at][0] == "index" {
                index.insert(rows[at][2].parse::<usize>().unwrap(), (hex(rows[at][3]), hex(rows[at][4])));
                at += 1;
            }
            for s in 0..active.index().slots() {
                let exe = index.get(&s).copied().unwrap_or((0, 0));
                let (k, v) = active.index().slot(s);
                // an empty slot's value is never read: compare it only where a key sits
                assert_eq!((k, if k == 0 { 0 } else { v }), (exe.0, if exe.0 == 0 { 0 } else { exe.1 }), "{name}: 0x{key:08X}: index slot {s}");
            }
            while at < rows.len() && rows[at][0] == "entry" {
                let k = hex(rows[at][2]);
                let w: Vec<u32> = rows[at][3..].iter().map(|s| hex(s)).collect();
                at += 1;
                held.push(k);
                let e = table.entry(k).unwrap_or_else(|| panic!("{name}: 0x{key:08X}: the exe holds an entry for 0x{k:08X}, the port none")).words();
                assert_eq!(e[..16], w[..16], "{name}: 0x{k:08X}: matrix");
                assert_eq!(e[35..39], w[16..20], "{name}: 0x{k:08X}: box");
                assert_eq!(e[39], w[20], "{name}: 0x{k:08X}: +0x9C");
            }
            assert_eq!(held.len(), table.len(), "{name}: 0x{key:08X}: the entries");
            assert!(held.iter().all(|&k| table.entry(k).is_some()), "{name}: 0x{key:08X}: a held entry went");
        }
        if name.starts_with('k') && active.list().len() == 1 {
            added += 1;
        }
    }
    (calls, cases, added)
}

#[test]
fn the_road_activation_matches_the_exe() {
    let (calls, cases, added) = run(include_str!("../gate_data/p19_road_activate.tsv"));
    println!("P19: {cases} cases, {calls} activations, {added} single roads added");
    assert!(calls > 0 && added > 0 && cases > added);
    if let Ok(full) = std::env::var("MERCS2_P19_FULL") {
        let text = std::fs::read_to_string(&full).unwrap_or_else(|e| panic!("{full}: {e}"));
        let (calls, cases, added) = run(&text);
        println!("P19 full table: {cases} cases, {calls} activations, {added} single roads added");
    }
}
