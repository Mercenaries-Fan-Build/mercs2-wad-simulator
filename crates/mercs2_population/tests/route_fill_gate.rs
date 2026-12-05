//! Gate P10: the route list fill `FUN_004DFCC0` ([`fill_route`]) with its entry add `0x4DF820`, junction walk
//! `0x4DF8F0` and order sort `0x4E08F0` / `0x4E0A20`, against the exe's own bytes run on the mid-mission capture.
//!
//! The table `gate_data/p10_route_fill.tsv` is written by the notes repo's
//! `docs/reverse_engineer/population_spawner/gates/p10_route_fill_emu.py` (its docstring has the row layout): the
//! inputs (each looked-up key's template, transform and own rows, the `path` assets' points, the `RtRoadIntersection`
//! container's slots and roads, the road table and free list as the capture holds them), and per case the keys the
//! lookup `0x4DF720` was called with in order, then either the junction whose `RtRoadIntersection` build `0x4DE3C0`
//! would run (`stop`: not ported, the port must stop there) or the answer, the list (count, `+4`, `+8`, `+0xC`, every
//! entry, the order) and the road table's count, free count and changed slots. The cases `cap0` / `cap2` refill the
//! capture's lists 0 and 2 from their own first road, `t` and side; the script asserts the exe's refill equals the
//! captured list.

use std::collections::HashMap;

use mercs2_population::regions::{RoadArms, NO_KEY};
use mercs2_population::{
    component_row, fill_route, JunctionRows, PathSpline, RoadContainer, RoadEntry, RoadIntersections, RoadLookup, RoadSource,
    RoadTable, RoadView, RouteList, RouteRequest, TableLookup, ROAD_POOL, ROAD_TABLE_SLOTS,
};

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
        "ri" => RoadContainer::RoadIntersection,
        _ => panic!("container {s:?}"),
    }
}

/// The lookup the fill calls, recording its keys.
struct Recorded<'a> {
    inner: TableLookup<'a>,
    keys: Vec<u32>,
}

impl RoadLookup for Recorded<'_> {
    fn lookup(&mut self, road: u32) -> Result<Option<RoadView>, String> {
        self.keys.push(road);
        self.inner.lookup(road)
    }
}

/// Everything before the first `case` row.
struct Inputs {
    data: Data,
    junctions: RoadIntersections,
    riq: Vec<(u32, bool)>,
    slots: Vec<(u32, usize)>,
    count: usize,
    free: Vec<usize>,
}

fn inputs(rows: &[Vec<&str>]) -> Inputs {
    let mut d = Data::default();
    let mut j = RoadIntersections::new();
    let mut riq = Vec::new();
    let mut slots = vec![(0u32, 0usize); ROAD_TABLE_SLOTS];
    let (mut count, mut free) = (None, None);
    for r in rows {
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
            "rtic" => {
                let n: usize = r[1].parse().unwrap();
                j = RoadIntersections { keys: vec![NO_KEY; n], multiplier: hex(r[2]), flags: hex(r[3]), arms: vec![RoadArms::default(); n] };
            }
            "rtis" => {
                let s: usize = r[1].parse().unwrap();
                j.keys[s] = hex(r[2]);
                j.arms[s].enabled = std::array::from_fn(|i| hex(r[3 + i]));
            }
            "riq" => riq.push((hex(r[1]), r[2] == "1")),
            "t1" => slots[r[1].parse::<usize>().unwrap()] = (hex(r[2]), r[3].parse().unwrap()),
            "t1n" => count = Some(r[1].parse().unwrap()),
            "free" => free = Some(r[1..].iter().map(|s| s.parse().unwrap()).collect()),
            _ => {}
        }
    }
    Inputs { data: d, junctions: j, riq, slots, count: count.expect("t1n row"), free: free.expect("free row") }
}

/// What a case expects.
#[derive(Default)]
struct Case<'a> {
    name: &'a str,
    req: Option<RouteRequest>,
    client: bool,
    length: Vec<(u32, u32)>,
    looks: Vec<u32>,
    stop: Option<u32>,
    res: Vec<&'a str>,
    ents: Vec<Vec<&'a str>>,
    order: Vec<u32>,
    tab: Vec<&'a str>,
    dt1: Vec<(usize, u32, usize)>,
}

fn cases<'a>(rows: &'a [Vec<&'a str>]) -> Vec<Case<'a>> {
    let mut out: Vec<Case> = Vec::new();
    for r in rows {
        if r[0] == "case" {
            out.push(Case {
                name: r[1],
                req: Some(RouteRequest { road: hex(r[2]), t: f(r[3]), range: f(r[4]), side: r[5].parse().unwrap() }),
                ..Case::default()
            });
            continue;
        }
        let Some(c) = out.last_mut() else { continue };
        match r[0] {
            "set" if r[1] == "client" => c.client = true,
            "set" if r[1] == "length" => c.length.push((hex(r[2]), hex(r[3]))),
            "set" => panic!("{}: set {:?}", c.name, r[1]),
            "look" => c.looks = r[2..].iter().map(|s| hex(s)).collect(),
            "stop" => c.stop = Some(hex(r[2])),
            "res" => c.res = r[2..].to_vec(),
            "ent" => c.ents.push(r[2..].to_vec()),
            "ord" => c.order = r[2..].iter().map(|s| s.parse().unwrap()).collect(),
            "tab" => c.tab = r[2..].to_vec(),
            "dt1" => c.dt1.push((r[2].parse().unwrap(), hex(r[3]), r[4].parse().unwrap())),
            _ => {}
        }
    }
    out
}

#[test]
fn the_route_fill_matches_the_exe() {
    let text = include_str!("../gate_data/p10_route_fill.tsv");
    let rows: Vec<Vec<&str>> = text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(|l| l.split('\t').collect()).collect();
    let inp = inputs(&rows);
    // the build's first step answers as 0x4DE3C0 did in the exe
    for &(k, has_row) in &inp.riq {
        assert_eq!(component_row(&inp.data, RoadContainer::RoadIntersection, k).is_some(), has_row, "RoadIntersection row of 0x{k:08X}");
    }
    let zero = RoadEntry::from_words(&[0; 40]);
    let (mut fills, mut entries, mut looks, mut stops) = (0, 0, 0, 0);
    let all = cases(&rows);
    assert!(all.iter().any(|c| c.name == "cap0") && all.iter().any(|c| c.name == "cap2"));
    for c in &all {
        let req = c.req.expect("case row");
        let mut data = inp.data.clone();
        for &(name, bits) in &c.length {
            data.paths.get_mut(&name).unwrap_or_else(|| panic!("{}: length of a path the table lacks", c.name)).1.length = f32::from_bits(bits);
        }
        let mut table = RoadTable::from_state(&inp.slots, inp.count, vec![zero; ROAD_POOL], inp.free.clone()).unwrap();
        let mut junctions = inp.junctions.clone();
        let mut lookup = Recorded { inner: TableLookup { table: &mut table, source: &data }, keys: Vec::new() };
        let mut rows = JunctionRows { rows: &mut junctions, source: &data };
        let mut list = RouteList::default();
        let got = fill_route(&mut list, &mut lookup, &mut rows, c.client, req);
        assert_eq!(lookup.keys, c.looks, "{}: the keys the lookup was called with", c.name);
        looks += c.looks.len();
        if let Some(k) = c.stop {
            let e = got.expect_err(&format!("{}: the exe would build junction 0x{k:08X}; the port must stop there", c.name));
            assert!(e.contains(&format!("0x{k:08X}")) && e.contains("0x4DE3C0"), "{}: {e}", c.name);
            stops += 1;
            continue;
        }
        let al = got.unwrap_or_else(|e| panic!("{}: {e}", c.name));
        fills += 1;
        let res = [
            u32::from(al).to_string(),
            list.entries.len().to_string(),
            format!("0x{:08X}", list.start.to_bits()),
            format!("0x{:08X}", list.length.to_bits()),
            list.forward.to_string(),
        ];
        assert_eq!(res.iter().map(String::as_str).collect::<Vec<_>>(), c.res, "{}: answer, count, +4, +8, +0xC", c.name);
        for (i, (e, want)) in list.entries.iter().zip(&c.ents).enumerate() {
            let got = [
                i.to_string(),
                format!("0x{:08X}", e.from.to_bits()),
                format!("0x{:08X}", e.to.to_bits()),
                format!("0x{:08X}", e.road),
                e.b12.to_string(),
                format!("0x{:02X}", e.dir),
                e.heading.to_string(),
            ];
            assert_eq!(got.iter().map(String::as_str).collect::<Vec<_>>(), *want, "{}: entry {i}", c.name);
        }
        assert_eq!(list.entries.len(), c.ents.len(), "{}: entries", c.name);
        entries += c.ents.len();
        assert_eq!(list.order, c.order, "{}: the order +0x810", c.name);
        assert_eq!([table.len().to_string(), table.free().to_string()].iter().map(String::as_str).collect::<Vec<_>>(), c.tab, "{}: table and free counts", c.name);
        let mut changed = Vec::new();
        for s in 0..ROAD_TABLE_SLOTS {
            let (k, v) = table.keys().slot(s);
            if (k, v) != inp.slots[s] && !(k == 0 && inp.slots[s].0 == 0) {
                changed.push((s, k, if k == 0 { 0 } else { v }));
            }
        }
        assert_eq!(changed, c.dt1, "{}: the road table's changed slots", c.name);
    }
    println!("P10: {fills} fills ({entries} entries, {looks} lookups) and {stops} stops at an unported build equal the exe's");
    assert!(fills > 0 && entries > 0 && stops > 0);
}

/// A network client skips a junction without an `RtRoadIntersection` element (`0x4DFA34`), so the far fills that stop
/// at a build on a host run to the 0x80 entry cap on a client.
#[test]
fn a_client_skips_missing_junctions() {
    let text = include_str!("../gate_data/p10_route_fill.tsv");
    let rows: Vec<Vec<&str>> = text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(|l| l.split('\t').collect()).collect();
    let all = cases(&rows);
    let host: Vec<&Case> = all.iter().filter(|c| c.name.starts_with("far0") || c.name.starts_with("far1")).collect();
    assert!(!host.is_empty() && host.iter().all(|c| c.stop.is_some()), "every far host case stops at a build");
    for c in host {
        let client = all.iter().find(|x| x.name == c.name.replacen("far", "farc", 1)).expect("its client twin");
        assert!(client.stop.is_none() && client.ents.len() == mercs2_population::ROUTE_CAP, "{}", client.name);
    }
}
