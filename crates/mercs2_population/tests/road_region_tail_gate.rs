//! Gate P6: the region pass's tail `0x2460C77` ([`road_region_tail`]: the `RtRoadIntersection` requeue and the
//! drain of the queue `0xED2360`, with `0x4DEC10` -> `0x4D5FB0` = [`arm_regions`] / [`RegionPool::region_at`]) run as
//! part of the whole region select `FUN_004D60E0` from the exe's bytes in the notes emulator
//! ([`p6_road_region_tail_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/population_spawner/gates/p6_road_region_tail_emu.py))
//! on `20261103_new-game-first-mission-start.dmp` and `20261021_chris-jacobs-mid-mission.dmp`.
//!
//! Cases: the new game as it is (no region, no change: nothing runs); the new game with its 14 keys queued plus two
//! keys the table lacks (the drain against no active region: every enabled arm -1; a miss costs no budget); the
//! mid-mission capture with the look-ahead point moved into each pending region, far away and back, each followed by
//! drain frames (151 intersections requeued per change, 10 found a frame); the mid-mission table filled to 300 live keys
//! (the requeue's 256-entry queue overflows and the rest update at once, `0x2460CF1`; mutation-backed).
//!
//! The table (`gate_data/p6_road_region_tail.tsv`) holds each case's lineregion assets, owners, region slots (with
//! `+0x3C` as the capture holds it), lists, anchors, the container's slots / multiplier / flags, every occupied key with
//! its element's arms, and the queue; after every frame the changed flag, the desired counts, the key slots `0x4DEC10`
//! ran on in order, every element whose `+0x94..` words changed, every region slot and list that changed, and the queue
//! when it changed. All compared after every frame, bit for bit.

use std::collections::HashMap;

use mercs2_formats::lineregion::LineShape;
use mercs2_population::regions::{
    road_region_tail, LineRegions, Region, RegionInputs, RegionPool, RoadArms, RoadIntersections, NO_KEY,
};

fn table() -> Vec<Vec<String>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/p6_road_region_tail.tsv");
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

struct Case {
    name: String,
    world: World,
    pool: RegionPool,
    index: HashMap<u32, usize>,
    addr: Vec<u32>,
    slots_in: Vec<[u32; 18]>,
    inp: RegionInputs,
    roads: RoadIntersections,
    queue: Vec<u32>,
}

/// The expectations after one frame.
#[derive(Default)]
struct Expect {
    changed: bool,
    vehicles: [i32; 3],
    people: [i32; 3],
    done: Vec<usize>,
    arms: Vec<(usize, [u32; 6])>,
    slots: Vec<(u32, [u32; 18])>,
    lists: Option<[Vec<u32>; 3]>,
    queue: Option<Vec<u32>>,
}

fn queue_of(f: &[String]) -> Vec<u32> {
    let n: usize = dec(&f[3]);
    let q: Vec<u32> = f[4..].iter().map(|s| hex(s)).collect();
    assert_eq!(q.len(), n, "queue row length");
    q
}

#[test]
fn road_region_tail_matches_the_exe() {
    let rows = table();
    let mut cases = 0usize;
    let mut frames = 0usize;
    let mut updates = 0usize;
    let mut overflowed = false;
    let mut i = 0;
    while i < rows.len() {
        assert_eq!(rows[i][0], "case", "row {i}");
        let mut c = Case {
            name: rows[i][1].clone(),
            world: World::default(),
            pool: RegionPool::new(),
            index: HashMap::new(),
            addr: Vec::new(),
            slots_in: Vec::new(),
            inp: RegionInputs { players: 0, use_look_ahead: [0; 3], look_ahead: [[0.0; 3]; 3], eye: [[0.0; 3]; 3] },
            roads: RoadIntersections::new(),
            queue: Vec::new(),
        };
        cases += 1;
        i += 1;
        // the state before step 0
        while i < rows.len() && rows[i][0] != "step" && rows[i][0] != "case" {
            let f = &rows[i];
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
                "in" => {
                    c.inp.players = dec(&f[2]);
                    c.inp.use_look_ahead = [dec(&f[3]), dec(&f[4]), dec(&f[5])];
                    c.inp.look_ahead = anchors(&f[6..15]);
                    c.inp.eye = anchors(&f[15..24]);
                }
                "slot" => {
                    let a = hex(&f[3]);
                    c.index.insert(a, c.addr.len());
                    c.addr.push(a);
                    c.slots_in.push(std::array::from_fn(|j| hex(&f[4 + j])));
                }
                "lists" => {
                    let map = |v: Vec<u32>| v.iter().map(|a| c.index[a]).collect::<Vec<usize>>();
                    c.pool = RegionPool {
                        slots: c.slots_in.iter().map(Region::from_words).collect(),
                        pending: map(ids(&f[3])),
                        active: map(ids(&f[4])),
                        free: map(ids(&f[5])),
                        high_water: [0; 3],
                    };
                }
                "roads" => {
                    let n: usize = dec(&f[2]);
                    c.roads = RoadIntersections {
                        keys: vec![NO_KEY; n],
                        multiplier: hex(&f[3]),
                        flags: hex(&f[4]),
                        rows: vec![RoadArms::default(); n],
                        ..RoadIntersections::new()
                    };
                }
                "key" => {
                    let s: usize = dec(&f[2]);
                    c.roads.keys[s] = hex(&f[3]);
                    let w = |j: usize| hex(&f[4 + j]);
                    c.roads.rows[s] = RoadArms {
                        points: std::array::from_fn(|a| std::array::from_fn(|x| f32::from_bits(w(3 * a + x)))),
                        enabled: std::array::from_fn(|a| w(18 + a)),
                        regions: std::array::from_fn(|a| w(24 + a)),
                        ..RoadArms::default()
                    };
                }
                "queue" => c.queue = queue_of(f),
                other => panic!("{}: row kind {other} before the steps", c.name),
            }
            i += 1;
        }
        let live = c.roads.keys.iter().filter(|&&k| k != NO_KEY).count();
        // the steps
        while i < rows.len() && rows[i][0] == "step" {
            let f = &rows[i];
            let k: usize = dec(&f[2]);
            c.inp.look_ahead = anchors(&f[3..12]);
            c.inp.eye = anchors(&f[12..21]);
            i += 1;
            let mut ex = Expect::default();
            while i < rows.len() && rows[i][0] != "step" && rows[i][0] != "case" {
                let f = &rows[i];
                match f[0].as_str() {
                    "out" => {
                        ex.changed = dec::<u8>(&f[3]) != 0;
                        // veh0..veh2 = [0xED55C8 + 4p] (vehicles), ppl0..ppl2 = [0xED55B0 + 4p] (people)
                        ex.vehicles = [dec(&f[4]), dec(&f[5]), dec(&f[6])];
                        ex.people = [dec(&f[7]), dec(&f[8]), dec(&f[9])];
                    }
                    "done" => ex.done = f[3..].iter().map(|s| dec(s)).collect(),
                    "arms" => ex.arms.push((dec(&f[3]), std::array::from_fn(|j| hex(&f[4 + j])))),
                    "slot" => ex.slots.push((hex(&f[3]), std::array::from_fn(|j| hex(&f[4 + j])))),
                    "lists" => ex.lists = Some([ids(&f[3]), ids(&f[4]), ids(&f[5])]),
                    "queue" => ex.queue = Some(queue_of(f)),
                    other => panic!("{}: row kind {other} after step {k}", c.name),
                }
                i += 1;
            }
            let n = c.name.clone();
            let before: Vec<[u32; 6]> = c.roads.rows.iter().map(|a| a.regions).collect();
            let queue_before = c.queue.clone();
            let mut people = [0i32; 3];
            let mut vehicles = [0i32; 3];
            let fr = c.pool.region_select(&c.inp, &c.world, &mut people, &mut vehicles).unwrap_or_else(|e| panic!("{n} step {k}: {e}"));
            let changed = fr.changed.unwrap_or_else(|| panic!("{n} step {k}: the pass did not run"));
            assert_eq!(changed, ex.changed, "{n} step {k}: the pass's changed flag");
            assert_eq!((vehicles, people), (ex.vehicles, ex.people), "{n} step {k}: desired counts");
            let done = road_region_tail(changed, &mut c.queue, &mut c.roads, &c.pool, &c.world)
                .unwrap_or_else(|e| panic!("{n} step {k}: {e}"));
            assert_eq!(done, ex.done, "{n} step {k}: the slots 0x4DEC10 ran on, in order");
            updates += done.len();
            if changed && live > mercs2_population::ROAD_QUEUE {
                overflowed = true;
            }
            for (s, a) in c.roads.rows.iter().enumerate() {
                let want = ex.arms.iter().find(|e| e.0 == s).map(|e| e.1).unwrap_or(before[s]);
                assert_eq!(a.regions, want, "{n} step {k}: key slot {s} +0x94..+0xAB");
            }
            assert_eq!(c.queue, ex.queue.clone().unwrap_or(queue_before), "{n} step {k}: the queue 0xED2368");
            for (a, w) in &ex.slots {
                let got = c.pool.slots[c.index[a]].to_words();
                for (j, (g, e)) in got.iter().zip(w.iter()).enumerate() {
                    assert_eq!(*g, Some(*e), "{n} step {k}: region slot 0x{a:08X} word {j}");
                }
            }
            if let Some(l) = &ex.lists {
                let addr = |v: &Vec<usize>| v.iter().map(|&s| c.addr[s]).collect::<Vec<u32>>();
                assert_eq!(addr(&c.pool.pending), l[0], "{n} step {k}: pending");
                assert_eq!(addr(&c.pool.active), l[1], "{n} step {k}: active");
                assert_eq!(addr(&c.pool.free), l[2], "{n} step {k}: free");
            }
            frames += 1;
        }
    }
    assert_eq!(cases, 4, "the table's cases");
    assert!(overflowed, "no frame overflowed the queue");
    assert!(frames >= 70 && updates >= 600, "frames {frames}, updates {updates}");
    println!("gate P6: {cases} cases, {frames} frames, {updates} intersection updates, every word equal");
}

/// Bit 3 of the container's flags clear sends a missing key through `0x6654B0`, which is not ported: an error, not a
/// silent skip. A found key does not need it.
#[test]
fn a_missing_key_without_bit_3_is_an_error() {
    let pool = RegionPool::new();
    let world = World::default();
    let mut roads = RoadIntersections {
        keys: vec![NO_KEY; 4],
        multiplier: 0x9E37_79B9,
        flags: 0x10,
        rows: vec![RoadArms::default(); 4],
        ..RoadIntersections::new()
    };
    let k = (0u32..).find(|k| 0x9E37_79B9u32.wrapping_mul(*k) % 4 == 2).expect("a key");
    roads.keys[2] = k;
    roads.rows[2].enabled[0] = 1;
    let mut q = vec![k];
    assert_eq!(road_region_tail(false, &mut q, &mut roads, &pool, &world), Ok(vec![2]));
    assert_eq!(roads.rows[2].regions[0], NO_KEY);
    let mut q = vec![0x1234_5678];
    let e = road_region_tail(false, &mut q, &mut roads, &pool, &world).expect_err("bit 3 clear, key missing");
    assert!(e.contains("0x2460EBF"), "{e}");
}
