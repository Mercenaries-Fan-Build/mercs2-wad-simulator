//! Gate P7: the placer [`RoutePlacer`] (`FUN_00508D90` with the route scan `0x4DFF10`, the lane bounds `0x4DF3B0`, the
//! lane pickers `0x500090` / `0x500100` and the draw `0x45D910`) against the exe's bytes run in the notes emulator
//! ([`p7_placer_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/population_spawner/gates/p7_placer_emu.py))
//! on the route lists of `20261021_chris-jacobs-mid-mission.dmp` (slot 0: 27 entries, slot 2: 8) and lists built from
//! them (the first road's head both ways, a stretch below 1e-4, a NaN start, 0x80 entries past the candidate cap, an
//! empty list), over every flag bit, people and vehicles, the vehicle cursor from 0..4 and 7, keys on entry bounds and
//! NaN, the gate float around half a path's length and NaN, and spawns that place or not.
//!
//! The table (`gate_data/p7_placer.tsv`) holds the lists, each road the lookup `0x4DF720` answered (run from the
//! bytes on the capture: the struct, the path length and the `LaneData` record), and per call the arguments, the
//! LCG and cursor before it, each road looked up, each spawn `0x50AEC0` request (its five stack words and the request
//! words the placer writes) with the scripted answer, and the return, LCG and cursor after it. The port replays the
//! lookups and spawns and must make the same ones in the same order, word for word.

use mercs2_core::random::Lcg;
use mercs2_population::{
    AmbientPlacer, AmbientSpawn, AmbientSpawner, PlaceRequest, RoadEntry, RoadLookup, RoadView, RouteEntry, RouteList,
    RoutePlacer,
};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};

fn table() -> Vec<Vec<String>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/p7_placer.tsv");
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

fn f(s: &str) -> f32 {
    f32::from_bits(hex(s))
}

/// A spawn row: the five stack words, the request words from `esp+0x54` and the answer.
#[derive(Debug)]
struct SpawnRow {
    args: [u32; 5],
    req: Vec<u32>,
    ret: bool,
}

/// Answers lookups and spawns from the recorded call after checking they are the recorded ones.
struct Replay {
    at: String,
    /// The lookups the exe made, each with its answer.
    looks: VecDeque<(u32, Option<RoadView>)>,
    spawns: VecDeque<SpawnRow>,
    last: Option<RoadView>,
}

/// The lookup seam and the spawn seam over one replay.
struct Looks<'r>(&'r RefCell<Replay>);
struct Spawns<'r>(&'r RefCell<Replay>);

impl RoadLookup for Looks<'_> {
    fn lookup(&mut self, road: u32) -> Result<Option<RoadView>, String> {
        let mut me = self.0.borrow_mut();
        let (want, v) = me.looks.pop_front().ok_or_else(|| format!("{}: an extra lookup of 0x{road:08X}", me.at))?;
        if want != road {
            return Err(format!("{}: looked up 0x{road:08X}, the exe 0x{want:08X}", me.at));
        }
        me.last = v;
        Ok(v)
    }
}

/// The request words the table records, from `esp+0x54` to `esp+0xC8` without the lookup's struct.
fn request_words(s: &AmbientSpawn) -> Vec<u32> {
    let mut w = vec![
        s.t.to_bits(),
        s.w58.to_bits(),
        s.spread.to_bits(),
        s.w60.to_bits(),
        s.w64,
        s.road,
        s.lane as u32,
        u32::from_le_bytes(s.bytes),
        s.length.to_bits(),
        u32::from_le_bytes(s.mask),
    ];
    w.extend(s.lo.iter().map(|x| x.to_bits()));
    w.extend(s.hi.iter().map(|x| x.to_bits()));
    w.push(s.side as u32);
    w.push(s.lane_index as u32);
    w
}

impl AmbientSpawner for Spawns<'_> {
    fn spawn(&mut self, s: &mut AmbientSpawn, _rng: &mut Lcg) -> Result<bool, String> {
        let mut me = self.0.borrow_mut();
        let want = me.spawns.pop_front().ok_or_else(|| format!("{}: an extra spawn {s:?}", me.at))?;
        let mut args = [s.kind; 5];
        args[1..].copy_from_slice(&s.args);
        let got = request_words(s);
        if args != want.args || got != want.req {
            return Err(format!(
                "{}: spawn args {args:08X?} request {got:08X?}, the exe's {:08X?} {:08X?}",
                me.at, want.args, want.req
            ));
        }
        // the request carries the struct of the lookup just made (asserted on the exe side)
        if Some(s.road_view) != me.last {
            return Err(format!("{}: the request carries {:?}, not the last lookup {:?}", me.at, s.road_view, me.last));
        }
        Ok(want.ret)
    }
}

struct Call {
    req: PlaceRequest,
    rng: u32,
    cursor: i32,
    looks: VecDeque<(u32, Option<RoadView>)>,
    spawns: VecDeque<SpawnRow>,
    ret: Option<(i32, u32, i32)>,
}

#[test]
fn the_placer_matches_the_exe() {
    let rows = table();
    let mut lists: HashMap<String, RouteList> = HashMap::new();
    // the lookup's answers by id: (road, answer)
    let mut roads: HashMap<String, (u32, Option<RoadView>)> = HashMap::new();
    let mut cases: Vec<(String, usize, String, Vec<Call>)> = Vec::new();
    for r in &rows {
        match r[0].as_str() {
            "list" => {
                let n: usize = dec(&r[2]);
                let l = RouteList { start: f(&r[3]), length: f(&r[4]), forward: hex(&r[5]), entries: Vec::with_capacity(n), order: Vec::new() };
                lists.insert(r[1].clone(), l);
            }
            "entry" => {
                let l = lists.get_mut(&r[1]).expect("entry before its list");
                assert_eq!(dec::<usize>(&r[2]), l.entries.len(), "entries in order");
                l.entries.push(RouteEntry {
                    from: f(&r[3]),
                    to: f(&r[4]),
                    road: hex(&r[5]),
                    b12: dec(&r[6]),
                    dir: dec(&r[7]),
                    heading: dec(&r[8]),
                });
            }
            "order" => {
                let l = lists.get_mut(&r[1]).expect("order before its list");
                if r[2] != "-" {
                    l.order = r[2].split(',').map(dec).collect();
                }
            }
            "road" => {
                let v = if r[3] == "1" {
                    // the row holds the struct's words (w0 w1 w3..w9: the entry, row and asset as addresses), the
                    // length and the lanes; the placer reads only the length and the lanes and hands the struct on, so
                    // the replay's view carries the key (w5), the path name (w6), the length and the lanes, and zeros
                    // for the entry and the row
                    let mut lanes = [0u32; 16];
                    for (j, s) in r[14..30].iter().enumerate() {
                        lanes[j] = hex(s);
                    }
                    let entry = RoadEntry { matrix: [0.0; 16], counters: [0; 19], bounds: [0.0; 4], w9c: 0 };
                    Some(RoadView { key: hex(&r[8]), entry, road: [0; 10], path: hex(&r[9]), length: f(&r[13]), lanes, lane_zero: None })
                } else {
                    None
                };
                roads.insert(r[1].clone(), (hex(&r[2]), v));
            }
            "case" => cases.push((r[1].clone(), dec(&r[2]), r[3].clone(), Vec::new())),
            "call" => {
                let c = cases.last_mut().expect("call before its case");
                assert_eq!(r[1], c.0);
                c.3.push(Call {
                    req: PlaceRequest {
                        site: 0,
                        slot: c.1,
                        count: dec(&r[3]),
                        flags: dec(&r[4]),
                        gate: f(&r[5]),
                        reach: f(&r[6]),
                        individual: r[7] == "1",
                    },
                    rng: hex(&r[8]),
                    cursor: dec(&r[9]),
                    looks: VecDeque::new(),
                    spawns: VecDeque::new(),
                    ret: None,
                });
            }
            "look" => {
                let (key, v) = *roads.get(&r[4]).unwrap_or_else(|| panic!("look of an unknown answer {}", r[4]));
                assert_eq!(key, hex(&r[3]), "answer {} is of road {key:08X}", r[4]);
                cases.last_mut().unwrap().3.last_mut().expect("look before its call").looks.push_back((key, v));
            }
            "spawn" => {
                let w: Vec<u32> = r[3..r.len() - 1].iter().map(|s| hex(s)).collect();
                let args = [w[0], w[1], w[2], w[3], w[4]];
                cases.last_mut().unwrap().3.last_mut().expect("spawn before its call").spawns.push_back(SpawnRow {
                    args,
                    req: w[5..].to_vec(),
                    ret: r[r.len() - 1] != "0",
                });
            }
            "ret" => {
                cases.last_mut().unwrap().3.last_mut().expect("ret before its call").ret =
                    Some((dec(&r[3]), hex(&r[4]), dec(&r[5])));
            }
            other => panic!("row kind {other:?}"),
        }
    }
    let (mut calls, mut spawns, mut looks) = (0, 0, 0);
    for (name, slot, lid, case_calls) in cases {
        let list = lists.get(&lid).unwrap_or_else(|| panic!("{name}: list {lid}")).clone();
        let mut slots: [RouteList; 5] = Default::default();
        slots[slot] = list;
        for (k, c) in case_calls.into_iter().enumerate() {
            let at = format!("{name} call {k}");
            let (want_ret, want_rng, want_cursor) = c.ret.unwrap_or_else(|| panic!("{at}: no ret row"));
            spawns += c.spawns.len();
            looks += c.looks.len();
            let replay = RefCell::new(Replay { at: at.clone(), looks: c.looks, spawns: c.spawns, last: None });
            let mut cursor = c.cursor;
            let mut rng = Lcg::new(c.rng);
            let ret = RoutePlacer { lists: &slots, cursor: &mut cursor, roads: &mut Looks(&replay), spawner: &mut Spawns(&replay) }
                .place(&c.req, &mut rng)
                .unwrap_or_else(|e| panic!("{at}: {e}"));
            assert_eq!((ret, rng.state, cursor), (want_ret, want_rng, want_cursor), "{at}: return, LCG, cursor");
            let replay = replay.into_inner();
            assert!(replay.looks.is_empty(), "{at}: lookups the port did not make: {:08X?}", replay.looks);
            assert!(replay.spawns.is_empty(), "{at}: spawns the port did not make: {:?}", replay.spawns);
            calls += 1;
        }
    }
    println!("[p7] {calls} placer calls, {looks} lookups, {spawns} spawns equal the exe's");
    assert!(calls > 300 && spawns > 1000, "the table is the full gate ({calls} calls, {spawns} spawns)");
}
