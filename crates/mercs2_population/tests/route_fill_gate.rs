//! Gate P10: the route list fill `FUN_004DFCC0` ([`fill_route`]) with its entry add `0x4DF820`, junction walk
//! `0x4DF8F0` (with the `RtRoadIntersection` build `0x4DE3C0` and insert `0x64A600` of a junction the container lacks)
//! and order sort `0x4E08F0` / `0x4E0A20`, against the exe's own bytes run on the mid-mission capture.
//!
//! The table `gate_data/p10_route_fill.tsv` is written by the notes repo's
//! `docs/reverse_engineer/population_spawner/gates/p10_route_fill_emu.py` (its docstring has the row layout): the
//! inputs (each looked-up or built key's template, transform and own rows, the `path` assets' points, the
//! `RtRoadIntersection` container's words, slots and elements, the hint rows the builds read, the region pool the
//! builds' `0x4DEC10` reads, the road table and free list as the capture holds them), and per case the keys the lookup
//! `0x4DF720` was called with in order, each build with its answer, each component-change notify `0x665590`, the
//! container's words and changed slots after the fill, the answer, the list (count, `+4`, `+8`, `+0xC`, every entry,
//! the order) and the road table's count, free count and changed slots. The cases `cap0` / `cap2` refill the capture's
//! lists 0 and 2 from their own first road, `t` and side; the script asserts the exe's refill equals the captured
//! list. The in-repo table leaves out the far fills of four of the five far roads; `MERCS2_P10_FULL=<path>` runs the
//! full table.

use std::collections::HashMap;

use mercs2_formats::lineregion::LineShape;
use mercs2_population::regions::{IntersectionLinks, LineRegions, Region, RegionPool, RoadArms, NO_KEY, ROAD_ARMS_WORDS};
use mercs2_population::{
    fill_route, JunctionRows, Junctions, PathSpline, RoadContainer, RoadEntry, RoadIntersections, RoadLookup, RoadSource,
    RoadTable, RoadView, RouteList, RouteRequest, TableLookup, JUNCTION_ROADS, ROAD_POOL, ROAD_TABLE_SLOTS, ROUTE_CAP,
};

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn f(s: &str) -> f32 {
    f32::from_bits(hex(s))
}

fn table() -> (String, bool) {
    let (path, full) = match std::env::var("MERCS2_P10_FULL") {
        Ok(p) => (std::path::PathBuf::from(p), true),
        Err(_) => (std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/p10_route_fill.tsv"), false),
    };
    (std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())), full)
}

fn split(text: &str) -> Vec<Vec<&str>> {
    text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(|l| l.split('\t').collect()).collect()
}

#[derive(Default, Clone)]
struct Data {
    rows: HashMap<(RoadContainer, u32), Vec<u32>>,
    templates: HashMap<u32, u32>,
    transforms: HashMap<u32, ([f32; 3], [f32; 4])>,
    /// Path name → (state word, the port's spline of its points).
    paths: HashMap<u32, (u16, PathSpline)>,
    hints: HashMap<u32, Vec<[u32; 7]>>,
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

/// No junction in the capture has a `RuntimePhysicalLink` child (the script asserts the build never took one).
impl IntersectionLinks for Data {
    fn hints(&self, key: u32) -> Vec<[u32; 7]> {
        self.hints.get(&key).cloned().unwrap_or_default()
    }
    fn links(&self, _key: u32) -> Vec<u32> {
        Vec::new()
    }
}

#[derive(Default)]
struct World {
    owners: HashMap<u32, Option<u32>>,
    shapes: HashMap<u32, LineShape>,
}

impl LineRegions for World {
    fn owner_line(&self, owner: u32) -> Option<u32> {
        self.owners.get(&owner).copied().flatten()
    }
    fn shape(&self, hash: u32) -> Option<&LineShape> {
        self.shapes.get(&hash)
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

/// The junctions the walk reads, recording each build and its answer.
struct Builds<'a> {
    inner: JunctionRows<'a>,
    calls: Vec<(u32, bool)>,
}

impl Junctions for Builds<'_> {
    fn roads(&self, key: u32) -> Result<Option<[u32; JUNCTION_ROADS]>, String> {
        self.inner.roads(key)
    }
    fn build(&mut self, key: u32) -> Result<bool, String> {
        let al = self.inner.build(key)?;
        self.calls.push((key, al));
        Ok(al)
    }
}

/// Everything before the first `case` row.
struct Inputs {
    data: Data,
    world: World,
    pool: RegionPool,
    junctions: RoadIntersections,
    slots: Vec<(u32, usize)>,
    count: usize,
    free: Vec<usize>,
}

fn ids(s: &str) -> Vec<u32> {
    if s == "-" {
        Vec::new()
    } else {
        s.split(',').map(hex).collect()
    }
}

fn element(w: &[&str]) -> [u32; ROAD_ARMS_WORDS] {
    assert_eq!(w.len(), ROAD_ARMS_WORDS, "element row length");
    std::array::from_fn(|i| hex(w[i]))
}

fn inputs(rows: &[Vec<&str>]) -> Inputs {
    let mut d = Data::default();
    let mut world = World::default();
    let (mut region_slots, mut index): (Vec<[u32; 18]>, HashMap<u32, usize>) = (Vec::new(), HashMap::new());
    let mut pool = None;
    let mut j = None;
    let mut slots = vec![(0u32, 0usize); ROAD_TABLE_SLOTS];
    let (mut count, mut free) = (None, None);
    for r in rows {
        match r[0] {
            "case" => break,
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
                j = Some(RoadIntersections {
                    keys: vec![NO_KEY; n],
                    multiplier: hex(r[2]),
                    flags: hex(r[3]),
                    rows: vec![RoadArms::default(); n],
                    count: r[4].parse().unwrap(),
                    changes: r[5].parse().unwrap(),
                    page: r[6].parse().unwrap(),
                    initial: r[7].parse().unwrap(),
                    revision: r[8].parse().unwrap(),
                });
            }
            "rtis" => {
                let j = j.as_mut().expect("rtic before rtis");
                let s: usize = r[1].parse().unwrap();
                j.keys[s] = hex(r[2]);
                j.rows[s] = RoadArms::from_words(&element(&r[3..]));
            }
            "hint" => d.hints.entry(hex(r[1])).or_default().push(std::array::from_fn(|i| hex(r[2 + i]))),
            "line" => {
                if r[3] != "-" {
                    let n: usize = r[4].parse().unwrap();
                    let w = |i: usize| f(r[i]);
                    world.shapes.insert(
                        hex(r[2]),
                        LineShape {
                            kind: r[3].parse().unwrap(),
                            points: (0..n).map(|p| [w(10 + 2 * p), w(11 + 2 * p)]).collect(),
                            placed: r[5] != "0",
                            min_x: w(6),
                            max_x: w(7),
                            min_z: w(8),
                            max_z: w(9),
                        },
                    );
                }
            }
            "owner" => {
                world.owners.insert(hex(r[2]), (r[3] != "-").then(|| hex(r[3])));
            }
            "slot" => {
                index.insert(hex(r[3]), region_slots.len());
                region_slots.push(std::array::from_fn(|i| hex(r[4 + i])));
            }
            "lists" => {
                let map = |v: Vec<u32>| v.iter().map(|a| index[a]).collect::<Vec<usize>>();
                pool = Some(RegionPool {
                    slots: region_slots.iter().map(Region::from_words).collect(),
                    pending: map(ids(r[3])),
                    active: map(ids(r[4])),
                    free: map(ids(r[5])),
                    high_water: [0; 3],
                });
            }
            "t1" => slots[r[1].parse::<usize>().unwrap()] = (hex(r[2]), r[3].parse().unwrap()),
            "t1n" => count = Some(r[1].parse().unwrap()),
            "free" => free = Some(r[1..].iter().map(|s| s.parse().unwrap()).collect()),
            _ => {}
        }
    }
    Inputs {
        data: d,
        world,
        pool: pool.expect("lists row"),
        junctions: j.expect("rtic row"),
        slots,
        count: count.expect("t1n row"),
        free: free.expect("free row"),
    }
}

/// What a case expects.
#[derive(Default)]
struct Case<'a> {
    name: &'a str,
    req: Option<RouteRequest>,
    client: bool,
    length: Vec<(u32, u32)>,
    looks: Vec<u32>,
    builds: Vec<(u32, bool)>,
    notify: Vec<(u32, u32)>,
    rtd: Vec<usize>,
    rtk: Vec<(usize, u32, [u32; ROAD_ARMS_WORDS])>,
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
            "bld" => c.builds.push((hex(r[2]), r[3] == "1")),
            "ntf" => c.notify.push((hex(r[2]), r[3].parse().unwrap())),
            "rtd" => c.rtd = r[2..].iter().map(|s| s.parse().unwrap()).collect(),
            "rtk" => c.rtk.push((r[2].parse().unwrap(), hex(r[3]), element(&r[4..]))),
            "res" => c.res = r[2..].to_vec(),
            "ent" => c.ents.push(r[2..].to_vec()),
            "ord" => c.order = r[2..].iter().map(|s| s.parse().unwrap()).collect(),
            "tab" => c.tab = r[2..].to_vec(),
            "dt1" => c.dt1.push((r[2].parse().unwrap(), hex(r[3]), r[4].parse().unwrap())),
            other => panic!("{}: row kind {other}", c.name),
        }
    }
    out
}

#[test]
fn the_route_fill_matches_the_exe() {
    let (text, full) = table();
    let rows = split(&text);
    let inp = inputs(&rows);
    let zero = RoadEntry::from_words(&[0; 40]);
    let (mut fills, mut entries, mut looks, mut built, mut added) = (0, 0, 0, 0, 0);
    let mut types = Vec::new();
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
        let inner = JunctionRows { rows: &mut junctions, source: &data, links: &data, pool: &inp.pool, lines: &inp.world, added: Vec::new() };
        let mut rows = Builds { inner, calls: Vec::new() };
        let mut list = RouteList::default();
        let got = fill_route(&mut list, &mut lookup, &mut rows, c.client, req);
        assert_eq!(lookup.keys, c.looks, "{}: the keys the lookup was called with", c.name);
        looks += c.looks.len();
        let al = got.unwrap_or_else(|e| panic!("{}: {e}", c.name));
        assert_eq!(rows.calls, c.builds, "{}: the builds and their answers", c.name);
        built += c.builds.len();
        let notified: Vec<u32> = c.notify.iter().map(|n| n.0).collect();
        assert_eq!(rows.inner.added, notified, "{}: the keys a build added (each notified by 0x665590)", c.name);
        added += notified.len();
        types.extend(c.notify.iter().map(|n| n.1));
        drop(rows);
        assert_eq!(
            vec![junctions.count, junctions.keys.len(), junctions.changes as usize, junctions.revision as usize],
            c.rtd,
            "{}: the container's count, slots, changes and builds",
            c.name
        );
        let grew = junctions.keys.len() != inp.junctions.keys.len();
        let changed: Vec<(usize, u32, [u32; ROAD_ARMS_WORDS])> = (0..junctions.keys.len())
            .filter(|&s| {
                let k = junctions.keys[s];
                k != NO_KEY
                    && (grew || (k, junctions.rows[s].words()) != (inp.junctions.keys[s], inp.junctions.rows[s].words()))
            })
            .map(|s| (s, junctions.keys[s], junctions.rows[s].words()))
            .collect();
        assert_eq!(changed.len(), c.rtk.len(), "{}: the container's changed slots", c.name);
        for (g, w) in changed.iter().zip(&c.rtk) {
            assert_eq!((g.0, g.1), (w.0, w.1), "{}: changed slot", c.name);
            for (i, (a, b)) in g.2.iter().zip(&w.2).enumerate() {
                assert_eq!(a, b, "{}: slot {} (0x{:08X}) word {i} (+0x{:X})", c.name, g.0, g.1, 4 * i);
            }
        }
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
    types.dedup();
    assert_eq!(types.len(), 1, "every notify names the one component type: {types:?}");
    println!("P10: {fills} fills ({entries} entries, {looks} lookups, {built} builds, {added} keys added) equal the exe's");
    let min_built = if full { 150 } else { 60 };
    assert!(fills >= 169 && entries > 0 && built >= min_built && added > 0, "fills {fills}, builds {built}, added {added}");
}

/// A network client skips a junction without an `RtRoadIntersection` element (`0x4DFA34`): the far fills that build
/// junctions on a host build none on a client, and run to the 0x80 entry cap.
#[test]
fn a_client_skips_missing_junctions() {
    let (text, _) = table();
    let rows = split(&text);
    let all = cases(&rows);
    let host: Vec<&Case> = all.iter().filter(|c| c.name.starts_with("far0") || c.name.starts_with("far1")).collect();
    assert!(!host.is_empty() && host.iter().all(|c| c.builds.iter().any(|b| b.1)), "every far host case builds a junction");
    for c in host {
        let client = all.iter().find(|x| x.name == c.name.replacen("far", "farc", 1)).expect("its client twin");
        assert!(client.builds.is_empty() && client.ents.len() == ROUTE_CAP, "{}", client.name);
    }
}
