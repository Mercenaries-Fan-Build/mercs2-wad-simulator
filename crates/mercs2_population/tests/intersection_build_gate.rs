//! Gate P11: the `RtRoadIntersection` build `FUN_004DE3C0` ([`build_intersection`], with the link pass `0x4DE270`
//! [`link_levels`] and the region update `0x4DEC10`) and the container insert `FUN_0064A600` with its grow
//! ([`mercs2_population::ComponentMap::insert`]), against the exe's bytes run in the notes emulator
//! ([`p11_intersection_build_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/population_spawner/gates/p11_intersection_build_emu.py))
//! on `20261021_chris-jacobs-mid-mission.dmp` and `20261103_new-game-first-mission-start.dmp`.
//!
//! - Builds: every key with a `RoadIntersection` row, every key the container holds and every junction a `Road` row
//!   names (the in-repo table a subset; `MERCS2_P11_FULL=<path>` runs the full one): the answer and all 49 words.
//!   A key with a row and no transform must stop the port (`0x4DE3FB`).
//! - The running game's own elements: every one the container holds equals the port's build of its key.
//! - Inserts: the mid-mission container (151 keys, 0x140 slots) takes the exe's build of each key it lacks until
//!   the grow to 0x180 slots and two more, then a held key again: the answer, count, slots and changes after each,
//!   every key slot after the grow and every element after the last.
//! - Link cases: the link pass and the `Health` flag with stand-in children (no junction in either capture has one).
//!
//! The table (`gate_data/p11_intersection_build.tsv`): rows as the script's docstring lists them.

use std::collections::HashMap;

use mercs2_formats::lineregion::LineShape;
use mercs2_population::regions::{
    build_intersection, IntersectionLinks, LineRegions, Region, RegionPool, RoadArms, RoadIntersections, NO_KEY,
    ROAD_ARMS_WORDS,
};
use mercs2_population::{PathSpline, RoadContainer, RoadSource};

fn table() -> (Vec<Vec<String>>, bool) {
    let (path, full) = match std::env::var("MERCS2_P11_FULL") {
        Ok(p) => (std::path::PathBuf::from(p), true),
        Err(_) => (std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/p11_intersection_build.tsv"), false),
    };
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let rows = text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(|l| l.split('\t').map(str::to_string).collect());
    (rows.collect(), full)
}

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.strip_prefix("0x").unwrap_or(s), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn dec<T: std::str::FromStr>(s: &str) -> T
where
    T::Err: std::fmt::Debug,
{
    s.parse().unwrap_or_else(|e| panic!("{s:?}: {e:?}"))
}

fn words(f: &[String]) -> [u32; ROAD_ARMS_WORDS] {
    assert_eq!(f.len(), ROAD_ARMS_WORDS, "element row length");
    std::array::from_fn(|i| hex(&f[i]))
}

fn ids(s: &str) -> Vec<u32> {
    if s == "-" {
        Vec::new()
    } else {
        s.split(',').map(hex).collect()
    }
}

/// A key's position and quaternion (`0x665AF0`).
type Transform = ([f32; 3], [f32; 4]);

/// The rows outside the population, as the script read them from the capture.
#[derive(Default)]
struct Src {
    /// Key → (template, transform).
    keys: HashMap<u32, (u32, Option<Transform>)>,
    own: HashMap<(RoadContainer, u32), Vec<u32>>,
    hints: HashMap<u32, Vec<[u32; 7]>>,
    links: HashMap<u32, Vec<u32>>,
}

impl RoadSource for Src {
    fn own_row(&self, c: RoadContainer, key: u32) -> Option<&[u32]> {
        self.own.get(&(c, key)).map(Vec::as_slice)
    }
    fn template_of(&self, key: u32) -> u32 {
        self.keys.get(&key).unwrap_or_else(|| panic!("no key row for 0x{key:08X}")).0
    }
    fn transform(&self, key: u32) -> Option<([f32; 3], [f32; 4])> {
        self.keys.get(&key).unwrap_or_else(|| panic!("no key row for 0x{key:08X}")).1
    }
    fn path(&self, name: u32) -> Option<&PathSpline> {
        panic!("the build asked for path 0x{name:08X}")
    }
}

impl IntersectionLinks for Src {
    fn hints(&self, key: u32) -> Vec<[u32; 7]> {
        self.hints.get(&key).cloned().unwrap_or_default()
    }
    fn links(&self, key: u32) -> Vec<u32> {
        self.links.get(&key).cloned().unwrap_or_default()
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

#[derive(Default)]
struct Ins {
    rtic: Vec<String>,
    held: Vec<(usize, u32)>,
    steps: Vec<Vec<String>>,
    keys_after: HashMap<usize, Vec<(usize, u32)>>,
    elements: Vec<(usize, [u32; ROAD_ARMS_WORDS])>,
}

struct LinkCase {
    name: String,
    junction: u32,
    children: Vec<u32>,
    health: Vec<(u32, u32)>,
    al: u8,
    el: [u32; ROAD_ARMS_WORDS],
}

#[derive(Default)]
struct Capture {
    name: String,
    src: Src,
    world: World,
    slots: Vec<[u32; 18]>,
    index: HashMap<u32, usize>,
    pool: RegionPool,
    builds: Vec<(u32, u8, [u32; ROAD_ARMS_WORDS])>,
    notransform: Vec<u32>,
    stored: Vec<(usize, u32, [u32; ROAD_ARMS_WORDS])>,
    ins: Ins,
    cases: Vec<LinkCase>,
}

fn captures() -> (Vec<Capture>, bool) {
    let (rows, full) = table();
    let mut caps: Vec<Capture> = Vec::new();
    for f in &rows {
        if f[0] == "cap" {
            caps.push(Capture { name: f[1].clone(), pool: RegionPool::new(), ..Capture::default() });
            continue;
        }
        let c = caps.last_mut().expect("a cap row first");
        assert_eq!(f[1], c.name, "row of another capture: {f:?}");
        match f[0].as_str() {
            "line" => {
                if f[3] != "-" {
                    let n: usize = dec(&f[4]);
                    let w = |j: usize| f32::from_bits(hex(&f[j]));
                    let s = LineShape {
                        kind: dec(&f[3]),
                        points: (0..n).map(|p| [w(10 + 2 * p), w(11 + 2 * p)]).collect(),
                        placed: dec::<u8>(&f[5]) != 0,
                        min_x: w(6),
                        max_x: w(7),
                        min_z: w(8),
                        max_z: w(9),
                    };
                    c.world.shapes.insert(hex(&f[2]), s);
                }
            }
            "owner" => {
                c.world.owners.insert(hex(&f[2]), (f[3] != "-").then(|| hex(&f[3])));
            }
            "slot" => {
                c.index.insert(hex(&f[3]), c.slots.len());
                c.slots.push(std::array::from_fn(|j| hex(&f[4 + j])));
            }
            "lists" => {
                let map = |v: Vec<u32>| v.iter().map(|a| c.index[a]).collect::<Vec<usize>>();
                c.pool = RegionPool {
                    slots: c.slots.iter().map(Region::from_words).collect(),
                    pending: map(ids(&f[3])),
                    active: map(ids(&f[4])),
                    free: map(ids(&f[5])),
                    high_water: [0; 3],
                };
            }
            "key" => {
                let w = |j: usize| f32::from_bits(hex(&f[j]));
                let t = (dec::<u8>(&f[4]) != 0).then(|| ([w(5), w(6), w(7)], [w(8), w(9), w(10), w(11)]));
                c.src.keys.insert(hex(&f[2]), (hex(&f[3]), t));
            }
            "own" => {
                let kind = match f[2].as_str() {
                    "ri" => RoadContainer::RoadIntersection,
                    "health" => RoadContainer::Health,
                    other => panic!("own row of {other}"),
                };
                let w: Vec<u32> = f[4..].iter().map(|s| hex(s)).collect();
                assert_eq!(w.len(), kind.words(), "{f:?}");
                c.src.own.insert((kind, hex(&f[3])), w);
            }
            "hint" => c.src.hints.entry(hex(&f[2])).or_default().push(std::array::from_fn(|j| hex(&f[3 + j]))),
            "link" => c.src.links.entry(hex(&f[2])).or_default().push(hex(&f[3])),
            "build" => c.builds.push((hex(&f[2]), dec(&f[3]), words(&f[4..]))),
            "notransform" => c.notransform.push(hex(&f[2])),
            "stored" => c.stored.push((dec(&f[2]), hex(&f[3]), words(&f[4..]))),
            "rtic" => c.ins.rtic = f[2..].to_vec(),
            "rtik" => c.ins.held.push((dec(&f[2]), hex(&f[3]))),
            "ins" => c.ins.steps.push(f[2..].to_vec()),
            "insk" => c.ins.keys_after.entry(dec(&f[2])).or_default().push((dec(&f[3]), hex(&f[4]))),
            "inse" => c.ins.elements.push((dec(&f[3]), words(&f[4..]))),
            "lcase" => c.cases.push(LinkCase {
                name: f[2].clone(),
                junction: hex(&f[3]),
                children: ids(&f[4]),
                health: Vec::new(),
                al: 0,
                el: [0; ROAD_ARMS_WORDS],
            }),
            "lhealth" => {
                let lc = c.cases.last_mut().expect("lcase first");
                assert_eq!(lc.name, f[2]);
                lc.health.push((hex(&f[3]), hex(&f[4])));
            }
            "lbuild" => {
                let lc = c.cases.last_mut().expect("lcase first");
                assert_eq!(lc.name, f[2]);
                lc.al = dec(&f[3]);
                lc.el = words(&f[4..]);
            }
            other => panic!("row kind {other}"),
        }
    }
    (caps, full)
}

fn build(c: &Capture, key: u32) -> Result<Option<RoadArms>, String> {
    build_intersection(&c.src, &c.src, &c.pool, &c.world, key)
}

#[test]
fn the_builds_match_the_exe() {
    let (caps, full) = captures();
    assert_eq!(caps.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["mm", "ng"]);
    let mut total = 0usize;
    let mut hinted = 0usize;
    for c in &caps {
        let n = &c.name;
        let mut by_key = HashMap::new();
        for &(k, al, w) in &c.builds {
            let got = build(c, k).unwrap_or_else(|e| panic!("{n} 0x{k:08X}: {e}"));
            assert_eq!(got.is_some(), al != 0, "{n} 0x{k:08X}: the answer");
            if let Some(el) = got {
                let g = el.words();
                for (j, (a, b)) in g.iter().zip(&w).enumerate() {
                    assert_eq!(a, b, "{n} 0x{k:08X}: word {j} (+0x{:X})", 4 * j);
                }
                by_key.insert(k, g);
            }
            if c.src.hints.contains_key(&k) {
                hinted += 1;
            }
            total += 1;
        }
        for &k in &c.notransform {
            let e = build(c, k).expect_err("a junction without a transform");
            assert!(e.contains("0x4DE3FB"), "{n} 0x{k:08X}: {e}");
        }
        assert!(!c.notransform.is_empty(), "{n}: no key without a transform");
        let mut equal = 0usize;
        for &(s, k, w) in &c.stored {
            let g = by_key.get(&k).unwrap_or_else(|| panic!("{n}: held key 0x{k:08X} (slot {s}) has no true build"));
            assert_eq!(*g, w, "{n}: the running game's element of 0x{k:08X} (slot {s})");
            equal += 1;
        }
        println!("gate P11 {n}: {} builds, {} without a transform, {equal} held elements equal", c.builds.len(), c.notransform.len());
    }
    let (mm_held, ng_held) = (caps[0].stored.len(), caps[1].stored.len());
    assert_eq!((mm_held, ng_held), (151, 14), "the held elements");
    assert!(hinted >= 20, "builds with hint rows: {hinted}");
    if full {
        assert!(total >= 2800, "full table: {total} builds");
    }
}

#[test]
fn the_insert_and_its_grow_match_the_exe() {
    let (caps, _) = captures();
    let c = &caps[0];
    let r = &c.ins.rtic;
    let slots: usize = dec(&r[0]);
    let mut t = RoadIntersections {
        keys: vec![NO_KEY; slots],
        multiplier: hex(&r[5]),
        flags: hex(&r[6]),
        rows: vec![RoadArms::default(); slots],
        count: dec(&r[1]),
        changes: dec(&r[2]),
        page: dec(&r[3]),
        initial: dec(&r[4]),
        revision: 0,
    };
    let held: HashMap<usize, [u32; ROAD_ARMS_WORDS]> = c.stored.iter().map(|&(s, _, w)| (s, w)).collect();
    for &(s, k) in &c.ins.held {
        t.keys[s] = k;
        t.rows[s] = RoadArms::from_words(&held[&s]);
    }
    let built: HashMap<u32, [u32; ROAD_ARMS_WORDS]> = c.builds.iter().filter(|b| b.1 != 0).map(|&(k, _, w)| (k, w)).collect();
    let mut grew = 0usize;
    let mut found = 0usize;
    for f in &c.ins.steps {
        let i: usize = dec(&f[0]);
        let k = hex(&f[1]);
        let el = RoadArms::from_words(&built[&k]);
        let before = t.keys.len();
        let added = t.insert(k, el).unwrap_or_else(|e| panic!("insert {i}: {e}"));
        assert_eq!(added, f[2] == "1", "insert {i} of 0x{k:08X}: added");
        assert_eq!((t.count, t.keys.len(), t.changes), (dec(&f[3]), dec(&f[4]), dec(&f[5])), "insert {i}: count, slots, changes");
        if !added {
            found += 1;
        }
        if t.keys.len() != before {
            grew += 1;
            let want = &c.ins.keys_after[&i];
            let got: Vec<(usize, u32)> = t.keys.iter().enumerate().filter(|(_, &k)| k != NO_KEY).map(|(s, &k)| (s, k)).collect();
            assert_eq!(&got, want, "insert {i}: the key slots after the grow");
        }
    }
    assert_eq!((grew, found), (1, 1), "one grow and one held key");
    let got: Vec<(usize, [u32; ROAD_ARMS_WORDS])> =
        t.keys.iter().enumerate().filter(|(_, &k)| k != NO_KEY).map(|(s, _)| (s, t.rows[s].words())).collect();
    assert_eq!(got.len(), c.ins.elements.len(), "elements after the last insert");
    for ((s, g), (es, ew)) in got.iter().zip(&c.ins.elements) {
        assert_eq!((s, g), (es, ew), "the element of slot {es} after the last insert");
    }
    println!("gate P11 inserts: {} inserts, slots {} -> {}, every key slot and element equal", c.ins.steps.len(), slots, t.keys.len());
}

#[test]
fn the_link_pass_matches_the_exe() {
    let (mut caps, _) = captures();
    let c = &mut caps[0];
    assert!(c.cases.len() >= 40, "link cases: {}", c.cases.len());
    let mut marked = 0usize;
    let cases = std::mem::take(&mut c.cases);
    for lc in &cases {
        let saved: Vec<(u32, Option<Vec<u32>>)> =
            lc.health.iter().map(|&(k, _)| (k, c.src.own.get(&(RoadContainer::Health, k)).cloned())).collect();
        for &(k, w) in &lc.health {
            let row = c.src.own.get_mut(&(RoadContainer::Health, k)).unwrap_or_else(|| panic!("{}: no Health row of 0x{k:08X}", lc.name));
            row[0] = w;
        }
        c.src.links.insert(lc.junction, lc.children.clone());
        let got = build(c, lc.junction).unwrap_or_else(|e| panic!("{}: {e}", lc.name));
        c.src.links.remove(&lc.junction);
        for (k, row) in saved {
            c.src.own.insert((RoadContainer::Health, k), row.expect("the row existed"));
        }
        assert_eq!(got.is_some(), lc.al != 0, "{}: the answer", lc.name);
        let g = got.expect("a true answer").words();
        for (j, (a, b)) in g.iter().zip(&lc.el).enumerate() {
            assert_eq!(a, b, "{}: word {j} (+0x{:X})", lc.name, 4 * j);
        }
        marked += lc.el[31..37].iter().filter(|&&w| w != 0).count();
    }
    assert!(marked >= 20, "levels set across the cases: {marked}");
    println!("gate P11 link cases: {} cases, {marked} levels set, every word equal", cases.len());
}

/// A hint row naming an arm outside the 6×6 table: retail writes past it into its frame (`0x4DE5BD`); the port stops.
#[test]
fn a_hint_arm_outside_the_table_stops_the_port() {
    let (mut caps, _) = captures();
    let c = &mut caps[0];
    let k = c.builds.iter().find(|b| b.1 != 0).expect("a true build").0;
    for arm in [6u32, 0xFFFF_FFFF] {
        c.src.hints.insert(k, vec![[0, arm, 0, 1, 1, 1, 1]]);
        let e = build(c, k).expect_err("an arm outside the table");
        assert!(e.contains("0x4DE5BD"), "{e}");
    }
    c.src.hints.insert(k, vec![[0, 7, 1, 1, 1, 1, 1]]);
    assert!(build(c, k).is_ok(), "a row with word 2 set is skipped before its arm is read");
}
