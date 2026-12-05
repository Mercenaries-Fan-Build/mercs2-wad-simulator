//! Gate P9: the `Road` handler's deactivate `FUN_0067BB40` ([`RoadTable::deactivate`]) with the table entry release
//! `FUN_00633100` ([`RoadTable::release`], the remove `0x2487E30`) and the active roads' remove `FUN_00602CD0`
//! ([`ActiveRoads::remove`]), and the active roads' add `FUN_0056F060` ([`ActiveRoads::add`]), against the exe's own
//! bytes run on the mid-mission capture.
//!
//! The table `gate_data/p9_road_release.tsv` is written by the notes repo's
//! `docs/reverse_engineer/population_spawner/gates/p9_road_release_emu.py` (its docstring has the row layout): the
//! capture's road table (occupied slots, count, the entries they name), free list, active roads' index and list, the
//! `Road` rows and templates of the keys the calls name, and per case its changes and calls, each call followed by the
//! counts, the slots of both tables it changed, the free list and the active list. Every slot of both tables is
//! compared after every call (an empty slot's key only: a remove clears the key word and leaves the value).

use std::collections::HashMap;

use mercs2_population::{
    ActiveRoads, KeyTable, PathSpline, RoadContainer, RoadEntry, RoadSource, RoadTable, ROAD_POOL, ROAD_TABLE_SLOTS,
};

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn num(s: &str) -> usize {
    s.parse().unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

/// The `Road` rows and templates: the only inputs the deactivate reads outside the population.
#[derive(Default)]
struct Rows {
    roads: HashMap<u32, Vec<u32>>,
    templates: HashMap<u32, u32>,
}

impl RoadSource for Rows {
    fn own_row(&self, c: RoadContainer, key: u32) -> Option<&[u32]> {
        match c {
            RoadContainer::Road => self.roads.get(&key).map(|v| v.as_slice()),
            _ => panic!("the deactivate reads only Road rows ({c:?} of 0x{key:08X})"),
        }
    }
    fn template_of(&self, key: u32) -> u32 {
        *self.templates.get(&key).unwrap_or_else(|| panic!("no template row for 0x{key:08X}"))
    }
    fn transform(&self, key: u32) -> Option<([f32; 3], [f32; 4])> {
        panic!("the deactivate reads no transform (0x{key:08X})")
    }
    fn path(&self, name: u32) -> Option<&PathSpline> {
        panic!("the deactivate reads no path (0x{name:08X})")
    }
}

/// The capture's state.
#[derive(Clone)]
struct Capture {
    t1: Vec<(u32, usize)>,
    t1n: usize,
    entries: HashMap<usize, [u32; 40]>,
    free: Vec<usize>,
    t2: Vec<(u32, u32)>,
    t2n: usize,
    list: Vec<u32>,
    tail: Vec<u32>,
    /// The free list's array past its count (the entries popped before).
    free_tail: Vec<usize>,
}

/// The exe's state after a call.
struct Expected<'a> {
    t1: &'a [(u32, usize)],
    t2: &'a [(u32, u32)],
    free: &'a [usize],
    list: &'a [u32],
    /// The road table's count, the free list's, the index's and the list's.
    counts: [usize; 4],
}

fn check(at: &str, table: &RoadTable, active: &ActiveRoads, exe: &Expected) {
    let Expected { t1, t2, free, list, counts } = exe;
    assert_eq!([table.len(), table.free(), active.index().len(), active.list().len()], *counts, "{at}: counts");
    for s in 0..ROAD_TABLE_SLOTS {
        let (pk, pv) = table.keys().slot(s);
        let (ek, ev) = t1[s];
        assert_eq!(pk, ek, "{at}: road table slot {s} key");
        if ek != 0 {
            assert_eq!(pv, ev, "{at}: road table slot {s} (0x{ek:08X}) entry");
        }
        let (pk, pv) = active.index().slot(s);
        let (ek, ev) = t2[s];
        assert_eq!(pk, ek, "{at}: active index slot {s} key");
        if ek != 0 {
            assert_eq!(pv, ev, "{at}: active index slot {s} (0x{ek:08X}) value");
        }
    }
    assert_eq!(table.free_list(), *free, "{at}: free list");
    assert_eq!(active.list(), *list, "{at}: active list");
}

#[test]
fn the_road_deactivate_matches_the_exe() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/gate_data/p9_road_release.tsv");
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let rows: Vec<Vec<&str>> = text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(|l| l.split('\t').collect()).collect();

    let mut src = Rows::default();
    let mut cap = Capture {
        t1: vec![(0, 0); ROAD_TABLE_SLOTS],
        t1n: 0,
        entries: HashMap::new(),
        free: Vec::new(),
        t2: vec![(0, 0); ROAD_TABLE_SLOTS],
        t2n: 0,
        list: Vec::new(),
        tail: Vec::new(),
        free_tail: Vec::new(),
    };
    let mut at = 0;
    while at < rows.len() && rows[at][0] != "case" {
        let r = &rows[at];
        match r[0] {
            "key" => {
                src.templates.insert(hex(r[1]), hex(r[2]));
            }
            "own" => {
                assert_eq!(r[1], "road");
                src.roads.insert(hex(r[2]), r[3..].iter().map(|s| hex(s)).collect());
            }
            "t1" => cap.t1[num(r[1])] = (hex(r[2]), num(r[3])),
            "t1n" => cap.t1n = num(r[1]),
            "entry" => {
                let w: Vec<u32> = r[2..].iter().map(|s| hex(s)).collect();
                cap.entries.insert(num(r[1]), w.try_into().expect("40 words"));
            }
            "free" => cap.free = r[1..].iter().map(|s| num(s)).collect(),
            "t2" => cap.t2[num(r[1])] = (hex(r[2]), hex(r[3])),
            "t2n" => cap.t2n = num(r[1]),
            "list" => cap.list = r[1..].iter().map(|s| hex(s)).collect(),
            "tail" => cap.tail = r[1..].iter().map(|s| hex(s)).collect(),
            "freetail" => cap.free_tail = r[1..].iter().map(|s| num(s)).collect(),
            s => panic!("row {s:?}"),
        }
        at += 1;
    }
    assert_eq!((cap.t1n, cap.free.len(), cap.t2n, cap.list.len()), (71, 953, 68, 68), "the capture's counts");

    let (mut cases, mut calls, mut released) = (0, 0, 0);
    while at < rows.len() {
        assert_eq!(rows[at][0], "case");
        let name = rows[at][1];
        at += 1;
        cases += 1;
        let mut c = cap.clone();
        let mut client = false;
        while at < rows.len() && rows[at][0] == "set" {
            let r = &rows[at];
            match r[1] {
                "zero" => {
                    let k = hex(r[2]);
                    let i = c.t1.iter().find(|s| s.0 == k).unwrap_or_else(|| panic!("{name}: zero 0x{k:08X}: not in the table")).1;
                    let w = c.entries.get_mut(&i).unwrap();
                    w[16] = 0;
                    w[17] = 0;
                }
                "client" => client = true,
                "listn" => {
                    let n = num(r[2]);
                    c.list.extend_from_slice(&cap.tail[..n - cap.list.len()]);
                }
                "insert" => {
                    let (k, s, i) = (hex(r[2]), num(r[3]), num(r[4]));
                    assert_eq!(c.free.pop(), Some(i), "{name}: insert takes the free list's top");
                    c.t1[s] = (k, i);
                    c.t1n += 1;
                    c.entries.insert(i, [0; 40]);
                }
                "listadd" => c.list.push(hex(r[2])),
                "freen" => {
                    let n = num(r[2]);
                    c.free.extend_from_slice(&cap.free_tail[..n - cap.free.len()]);
                }
                s => panic!("{name}: set {s:?}"),
            }
            at += 1;
        }
        let mut pool = vec![RoadEntry::from_words(&[0; 40]); ROAD_POOL];
        for (&i, w) in &c.entries {
            pool[i] = RoadEntry::from_words(w);
        }
        let mut table = RoadTable::from_state(&c.t1, c.t1n, pool, c.free.clone()).unwrap();
        let mut active = ActiveRoads::from_parts(c.list.clone(), KeyTable::from_slots(&c.t2, c.t2n).unwrap());
        let (mut t1, mut t2) = (c.t1.clone(), c.t2.clone());
        let mut call = 0;
        while at < rows.len() && rows[at][0] == "call" {
            let r = &rows[at];
            assert_eq!(r[1], name);
            let key = hex(r[3]);
            let before = table.len();
            match r[2] {
                "deact" => table.deactivate(&src, &mut active, key, client),
                "add" => active.add(key),
                s => panic!("{name}: call {s:?}"),
            }
            .unwrap_or_else(|e| panic!("{name}: 0x{key:08X}: {e}"));
            released += before - table.len();
            calls += 1;
            call += 1;
            at += 1;
            let a = &rows[at];
            assert_eq!((a[0], a[1]), ("after", name));
            let counts = [num(a[2]), num(a[3]), num(a[4]), num(a[5])];
            at += 1;
            while rows[at][0] == "dt1" || rows[at][0] == "dt2" {
                let d = &rows[at];
                let (s, k) = (num(d[2]), hex(d[3]));
                if d[0] == "dt1" {
                    t1[s] = (k, num(d[4]));
                } else {
                    t2[s] = (k, hex(d[4]));
                }
                at += 1;
            }
            let d = &rows[at];
            assert_eq!(d[0], "dfree");
            let mut free = cap.free[..num(d[2])].to_vec();
            free.extend(d[3..].iter().map(|s| num(s)));
            at += 1;
            let d = &rows[at];
            assert_eq!(d[0], "dlist");
            let exe_list: Vec<u32> = d[2..].iter().map(|s| hex(s)).collect();
            at += 1;
            let exe = Expected { t1: &t1, t2: &t2, free: &free, list: &exe_list, counts };
            check(&format!("{name} call {call}"), &table, &active, &exe);
        }
    }
    eprintln!("P9: {cases} cases, {calls} calls, {released} entries released, equal to the exe's");
    assert_eq!((cases, calls), (89, 238), "the table's cases and calls");
}
