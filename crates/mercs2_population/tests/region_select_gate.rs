//! Gate P2: [`RegionPool`] (the region select `FUN_004D60E0`, its list pass `0x2460960` with the activation test
//! `0x4D6410`, the anchor test `0x4D6790`, the `LineRegion` test `0x28F1000` -> `0x45EBB0`, and the
//! `PopulationDensity` activate / deactivate `0x66B3A0` / `0x66B3C0` -> region add `0x2478250` / remove `0x2465E50`)
//! against the exe's bytes run in the notes emulator
//! ([`p2_region_select_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/population_spawner/gates/p2_region_select_emu.py))
//! on `20261103_new-game-first-mission-start.dmp` and `20261021_chris-jacobs-mid-mission.dmp`.
//!
//! Cases: each capture as it is (the new game has no region: 2 / 2; mid-mission has five active and four pending);
//! the camera eye walked over every active region's rect corners, centre, one-ulp-outside edge, polygon vertices and
//! edge midpoints, and NaN; every priority equal (100, then 0) so the margin decides; two and three players with the
//! look-ahead point selected for player 1; the look-ahead point moved into each pending region's widened rect, away and
//! back (activations, acquires, releases); the widened rect's corners on and one ulp either side; removes and adds (a fresh slot through
//! the init and the resolve); an asset not yet placed; no players.
//!
//! The table (`gate_data/p2_region_select.tsv`, numbers only) holds each case's lineregion assets, owners, region
//! slots, lists and inputs before step 0 and, after every step, the reference calls in order, the desired counts, the
//! high-water marks, the pass's changed flag, every slot that changed and the lists when they changed. Every word is
//! compared after every step, except a slot's `+0x3C` where the port leaves it unknown ([`Region::mask`] `None`: the
//! faction hash `0x4DEE00` is not ported).

use std::collections::HashMap;

use mercs2_formats::lineregion::LineShape;
use mercs2_population::regions::{LineRegions, Region, RegionInputs, RegionOp, RegionPool};
use mercs2_population::PopulationDensity;

fn table() -> Vec<Vec<String>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/p2_region_select.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(|l| l.split('\t').map(str::to_string).collect()).collect()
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

fn ids(s: &str) -> Vec<u32> {
    if s == "-" {
        Vec::new()
    } else {
        s.split(',').map(hex).collect()
    }
}

fn anchors(f: &[String]) -> [[f32; 3]; 3] {
    let w = |i: usize| f32::from_bits(hex(&f[i]));
    [[w(0), w(1), w(2)], [w(3), w(4), w(5)], [w(6), w(7), w(8)]]
}

#[derive(Default)]
struct World {
    owners: HashMap<u32, (Option<u32>, Option<PopulationDensity>)>,
    shapes: HashMap<u32, LineShape>,
}

impl LineRegions for World {
    fn owner_line(&self, owner: u32) -> Option<u32> {
        self.owners.get(&owner).and_then(|o| o.0)
    }
    fn shape(&self, hash: u32) -> Option<&LineShape> {
        self.shapes.get(&hash)
    }
}

struct Case {
    name: String,
    world: World,
    pool: RegionPool,
    /// slot address -> port slot index, and back
    index: HashMap<u32, usize>,
    addr: Vec<u32>,
    expect: Vec<[u32; 18]>,
    lists: [Vec<u32>; 3],
    inp: RegionInputs,
    people: [i32; 3],
    vehicles: [i32; 3],
    high_water: [i32; 3],
    step: Option<(usize, String, u32)>,
    ops: Vec<RegionOp>,
    changed: Option<bool>,
    pending_out: Option<Vec<String>>,
    steps: usize,
}

impl Case {
    fn new(name: &str) -> Case {
        Case {
            name: name.to_string(),
            world: World::default(),
            pool: RegionPool::new(),
            index: HashMap::new(),
            addr: Vec::new(),
            expect: Vec::new(),
            lists: [Vec::new(), Vec::new(), Vec::new()],
            inp: RegionInputs { players: 0, use_look_ahead: [0; 3], look_ahead: [[0.0; 3]; 3], eye: [[0.0; 3]; 3] },
            people: [0; 3],
            vehicles: [0; 3],
            high_water: [0; 3],
            step: None,
            ops: Vec::new(),
            changed: None,
            pending_out: None,
            steps: 0,
        }
    }

    fn slot(&mut self, a: u32) -> usize {
        *self.index.get(&a).unwrap_or_else(|| panic!("{}: slot 0x{a:08X} not in the case's lists", self.name))
    }

    fn build_pool(&mut self, f: &[String]) {
        // the lists row before step 0: every slot was dumped above it
        let lists = [ids(&f[3]), ids(&f[4]), ids(&f[5])];
        let map = |c: &mut Case, l: &Vec<u32>| l.iter().map(|&a| c.slot(a)).collect::<Vec<usize>>();
        let (p, a, fr) = (map(self, &lists[0]), map(self, &lists[1]), map(self, &lists[2]));
        self.pool = RegionPool {
            slots: self.expect.iter().map(Region::from_words).collect(),
            free: fr,
            pending: p,
            active: a,
            high_water: self.high_water,
        };
        self.lists = lists;
    }

    fn run_step(&mut self) {
        let (k, kind, arg) = self.step.clone().expect("a step");
        let (ops, changed) = match kind.as_str() {
            "frame" => {
                let fr = self
                    .pool
                    .region_select(&self.inp, &self.world, &mut self.people, &mut self.vehicles)
                    .unwrap_or_else(|e| panic!("{} step {k}: {e}", self.name));
                (fr.ops, fr.changed)
            }
            "add" => {
                let rec = self.world.owners.get(&arg).and_then(|o| o.1);
                self.pool.add(arg, rec.as_ref(), &self.world).unwrap_or_else(|e| panic!("{} step {k}: {e}", self.name));
                (Vec::new(), None)
            }
            "remove" => {
                let has = self.world.owners.get(&arg).is_some_and(|o| o.1.is_some());
                (self.pool.remove(arg, has), None)
            }
            other => panic!("{}: step kind {other}", self.name),
        };
        assert_eq!(ops, self.ops, "{} step {k}: the reference calls", self.name);
        assert_eq!(changed, self.changed, "{} step {k}: the pass's changed flag", self.name);
        self.ops.clear();
    }

    fn check(&mut self, k: usize) {
        let n = &self.name;
        let out = self.pending_out.take().expect("an out row");
        let want = |i: usize| dec::<i32>(&out[i]);
        // the out row's veh0..veh2 are [0xED55C8 + 4p] (vehicles), ppl0..ppl2 [0xED55B0 + 4p] (people)
        assert_eq!(self.vehicles, [want(5), want(6), want(7)], "{n} step {k}: desired vehicles");
        assert_eq!(self.people, [want(8), want(9), want(10)], "{n} step {k}: desired people");
        assert_eq!(self.pool.high_water, [want(11), want(12), want(13)], "{n} step {k}: high-water marks");
        for (i, w) in self.expect.iter().enumerate() {
            let got = self.pool.slots[i].to_words();
            for (j, (g, e)) in got.iter().zip(w.iter()).enumerate() {
                if let Some(g) = g {
                    assert_eq!(*g, *e, "{n} step {k}: slot 0x{:08X} word {j} (+0x{:02X})", self.addr[i], 4 * j);
                } else {
                    assert_eq!(j, 15, "{n} step {k}: only +0x3C may be unknown");
                }
            }
        }
        let addr = |v: &Vec<usize>| v.iter().map(|&i| self.addr[i]).collect::<Vec<u32>>();
        assert_eq!(addr(&self.pool.pending), self.lists[0], "{n} step {k}: pending list");
        assert_eq!(addr(&self.pool.active), self.lists[1], "{n} step {k}: active list");
        assert_eq!(addr(&self.pool.free), self.lists[2], "{n} step {k}: free list");
        self.steps += 1;
    }
}

#[test]
fn region_select_matches_the_exe() {
    let rows = table();
    let mut cases: Vec<Case> = Vec::new();
    let mut checked = 0usize;
    let mut i = 0;
    while i < rows.len() {
        let f = &rows[i];
        let c = cases.last_mut();
        match f[0].as_str() {
            "case" => cases.push(Case::new(&f[1])),
            "line" => {
                let c = c.expect("a case");
                if f[3] != "-" {
                    let n: usize = dec(&f[4]);
                    let w = |j: usize| f32::from_bits(hex(&f[j]));
                    let points = (0..n).map(|p| [w(10 + 2 * p), w(11 + 2 * p)]).collect();
                    let s = LineShape {
                        kind: dec(&f[3]),
                        points,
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
                let c = c.expect("a case");
                let line = (f[3] != "-").then(|| hex(&f[3]));
                let rec = (f[4] != "-").then(|| {
                    let w: [u32; 7] = std::array::from_fn(|j| hex(&f[4 + j]));
                    PopulationDensity::from_words(&w)
                });
                c.world.owners.insert(hex(&f[2]), (line, rec));
            }
            "in" => {
                let c = c.expect("a case");
                c.inp.players = dec(&f[2]);
                c.inp.use_look_ahead = [dec(&f[3]), dec(&f[4]), dec(&f[5])];
                c.inp.look_ahead = anchors(&f[6..15]);
                c.inp.eye = anchors(&f[15..24]);
                c.high_water = [dec(&f[24]), dec(&f[25]), dec(&f[26])];
                // veh0..veh2 = [0xED55C8 + 4p] (vehicles), ppl0..ppl2 = [0xED55B0 + 4p] (people)
                c.vehicles = [dec(&f[27]), dec(&f[28]), dec(&f[29])];
                c.people = [dec(&f[30]), dec(&f[31]), dec(&f[32])];
            }
            "slot" => {
                let c = c.expect("a case");
                let a = hex(&f[3]);
                let w: [u32; 18] = std::array::from_fn(|j| hex(&f[4 + j]));
                if f[2] == "in" {
                    c.index.insert(a, c.addr.len());
                    c.addr.push(a);
                    c.expect.push(w);
                } else {
                    let s = c.slot(a);
                    c.expect[s] = w;
                }
            }
            "lists" => {
                let c = c.expect("a case");
                if f[2] == "in" {
                    c.build_pool(f);
                } else {
                    c.lists = [ids(&f[3]), ids(&f[4]), ids(&f[5])];
                }
            }
            "step" => {
                let c = c.expect("a case");
                let k: usize = dec(&f[2]);
                if f[3] == "frame" {
                    c.inp.look_ahead = anchors(&f[5..14]);
                    c.inp.eye = anchors(&f[14..23]);
                }
                let arg = if f[4] == "-" { 0 } else { hex(&f[4]) };
                c.step = Some((k, f[3].clone(), arg));
            }
            "op" => {
                let c = c.expect("a case");
                let h = hex(&f[5]);
                // acquire / release are the port's ops; load and drop are what a release did inside the list owner
                match f[4].as_str() {
                    "acquire" => c.ops.push(RegionOp::Acquire(h)),
                    "release" => c.ops.push(RegionOp::Release(h)),
                    "load" | "drop" => {}
                    other => panic!("op kind {other}"),
                }
            }
            "out" => {
                let c = c.expect("a case");
                c.changed = match f[3].as_str() {
                    "-" => None,
                    v => Some(dec::<u8>(v) != 0),
                };
                c.pending_out = Some(f.clone());
                c.run_step();
            }
            other => panic!("row kind {other}"),
        }
        // a step's slot and lists rows follow its out row: check once the next step, case or the end comes
        let next = rows.get(i + 1).map(|r| r[0].as_str());
        if let Some(c) = cases.last_mut() {
            if c.pending_out.is_some() && !matches!(next, Some("slot") | Some("lists")) {
                let k = c.step.as_ref().map(|s| s.0).expect("a step");
                c.check(k);
                checked += 1;
            }
        }
        i += 1;
    }
    assert_eq!(cases.len(), 12, "the table's cases");
    assert!(checked > 600, "steps checked: {checked}");
    println!("gate P2: {} cases, {checked} steps, every word equal", cases.len());
}

/// The new-game capture has no region at all (every slot free), so the one player gets the 2 / 2 default; the
/// mid-mission capture's five active regions give its player 6 / 10 (the priority-100 region `0x16D1470`).
#[test]
fn the_captures_give_the_default_and_the_mid_mission_counts() {
    let rows = table();
    let out = |case: &str| -> Vec<String> {
        rows.iter().find(|r| r[0] == "out" && r[1] == case && r[2] == "0").cloned().unwrap_or_else(|| panic!("{case}"))
    };
    let ng = out("ng");
    assert_eq!((&ng[5][..], &ng[8][..]), ("2", "2"));
    let mm = out("mm");
    assert_eq!((&mm[5][..], &mm[8][..]), ("6", "10"));
    let lists = rows.iter().find(|r| r[0] == "lists" && r[1] == "ng" && r[2] == "in").expect("ng lists");
    assert_eq!((&lists[3][..], &lists[4][..]), ("-", "-"), "the new game holds no pending and no active region");
}
