//! New file (one reason): gate P18, the ambient spawn [`mercs2_population::spawn`] (`FUN_0050AEC0` with its lane frame
//! `0x50A170` / `0x462350`, transform `0x50A3D0`, placement `0x50A7A0`, initial velocity `0x50A9F0`, anchors `0x501F20`,
//! eyes `0x505D20`, box `0x50A4A0`, unit choice `0x24858B0` and group) under the placer `FUN_00508D90`, against the
//! exe's bytes run in the notes emulator
//! ([`p18_spawn_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/population_spawner/gates/p18_spawn_emu.py))
//! on the route lists of `20261021_chris-jacobs-mid-mission.dmp`.
//!
//! The table (`gate_data/p18_spawn.tsv`) holds the lists, each road the lookup answered (with the entry's matrix) and
//! its path, per case the anchors and flags the spawn reads, and per placer call each lookup, each spawn's five words,
//! the inputs of every callee outside this part with the answer the case scripted (the lane spacing `0x5518C0`, the
//! view test `0x4B3C10`, the vehicle ahead `0x551C60`, the cell `0x4E0650`, the box `0x4042B0`, the region `0x4D5FB0`,
//! the draw `0x4E86E0`), the frame's 47 words at each creator call `0x50AC70`, and each spawn's return with the LCG and
//! `[0x198D9C4]`. The port replays the callees and must make the same calls in the same order, word for word.

use mercs2_core::random::Lcg;
use mercs2_population::spawn::{spawn, SpawnArgs, SpawnInputs, SpawnSource, SpawnState};
use mercs2_population::{
    AmbientPlacer, AmbientSpawn, AmbientSpawner, PathSpline, PlaceRequest, RoadContainer, RoadEntry, RoadLookup, RoadSource,
    RoadView, RouteEntry, RouteList, RoutePlacer,
};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};

fn table() -> Vec<Vec<String>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/p18_spawn.tsv");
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

fn f3(r: &[String]) -> [f32; 3] {
    [f(&r[0]), f(&r[1]), f(&r[2])]
}

fn b3(v: [f32; 3]) -> [u32; 3] {
    v.map(f32::to_bits)
}

/// A callee the spawn reaches outside this part, with its recorded inputs and scripted answer.
#[derive(Clone, Debug, PartialEq)]
enum Seam {
    Near { point: [u32; 3], lane: u32, side: u32, road: u32, max: u32, ans: u32 },
    View { sphere: [u32; 4], ans: bool },
    Ahead { point: [u32; 3], lane: u32, dir: u32, t: u32, road: u32, ans: Option<(f32, f32)> },
    Cell { point: [u32; 3], ans: bool },
    Box { min: [u32; 3], max: [u32; 3], ans: bool },
    Region { point: [u32; 3], ans: Option<[u32; 2]> },
    Unit { list: u32, lcg: u32, ans: u32 },
    Create { words: Vec<u32>, ans: u32 },
}

#[derive(Debug)]
struct SpawnCall {
    args: [u32; 5],
    ret: Option<(u32, u32, u32)>,
}

struct Call {
    req: PlaceRequest,
    rng: u32,
    cursor: i32,
    looks: VecDeque<(u32, Option<RoadView>)>,
    spawns: VecDeque<SpawnCall>,
    seams: VecDeque<Seam>,
    ret: Option<(i32, u32, i32, u32)>,
}

struct Replay {
    at: String,
    looks: VecDeque<(u32, Option<RoadView>)>,
    spawns: VecDeque<SpawnCall>,
    seams: VecDeque<Seam>,
    inputs: SpawnInputs,
    state: SpawnState,
    creates: usize,
}

struct Paths(HashMap<u32, PathSpline>);

impl RoadSource for Paths {
    fn own_row(&self, _c: RoadContainer, _key: u32) -> Option<&[u32]> {
        None
    }
    fn template_of(&self, _key: u32) -> u32 {
        0
    }
    fn transform(&self, _key: u32) -> Option<([f32; 3], [f32; 4])> {
        None
    }
    fn path(&self, name: u32) -> Option<&PathSpline> {
        self.0.get(&name)
    }
}

struct Looks<'r>(&'r RefCell<Replay>);
struct Spawns<'r>(&'r RefCell<Replay>, &'r Paths);
struct Callees<'r>(&'r RefCell<Replay>);

impl RoadLookup for Looks<'_> {
    fn lookup(&mut self, road: u32) -> Result<Option<RoadView>, String> {
        let mut me = self.0.borrow_mut();
        let (want, v) = me.looks.pop_front().ok_or_else(|| format!("{}: an extra lookup of 0x{road:08X}", me.at))?;
        if want != road {
            return Err(format!("{}: looked up 0x{road:08X}, the exe 0x{want:08X}", me.at));
        }
        Ok(v)
    }
}

impl Callees<'_> {
    fn next(&mut self, what: &str) -> Result<Seam, String> {
        let mut me = self.0.borrow_mut();
        me.seams.pop_front().ok_or_else(|| format!("{}: an extra {what} call", me.at))
    }
    fn at(&self) -> String {
        self.0.borrow().at.clone()
    }
}

impl SpawnSource for Callees<'_> {
    fn members_near(&mut self, point: [f32; 3], lane: i32, side: i32, road: u32, max: f32) -> Result<u32, String> {
        match self.next("0x5518C0")? {
            Seam::Near { point: p, lane: l, side: s, road: r, max: m, ans } if (p, l, s, r, m) == (b3(point), lane as u32, side as u32, road, max.to_bits()) => Ok(ans),
            other => Err(format!("{}: 0x5518C0 {:08X?} lane {lane} side {side} road 0x{road:08X} max {max}, the exe {other:?}", self.at(), b3(point))),
        }
    }
    fn out_of_view(&mut self, sphere: [f32; 4]) -> Result<bool, String> {
        match self.next("0x4B3C10")? {
            Seam::View { sphere: s, ans } if s == sphere.map(f32::to_bits) => Ok(ans),
            other => Err(format!("{}: 0x4B3C10 {:08X?}, the exe {other:?}", self.at(), sphere.map(f32::to_bits))),
        }
    }
    fn vehicle_ahead(&mut self, point: [f32; 3], lane: i32, direction: i32, t: f32, road: u32) -> Result<Option<(f32, f32)>, String> {
        match self.next("0x551C60")? {
            Seam::Ahead { point: p, lane: l, dir: d, t: tt, road: r, ans } if (p, l, d, tt, r) == (b3(point), lane as u32, direction as u32, t.to_bits(), road) => Ok(ans),
            other => Err(format!("{}: 0x551C60 {:08X?} lane {lane} dir {direction} t {t} road 0x{road:08X}, the exe {other:?}", self.at(), b3(point))),
        }
    }
    fn cell_blocked(&mut self, point: [f32; 3]) -> Result<bool, String> {
        match self.next("0x4E0650")? {
            Seam::Cell { point: p, ans } if p == b3(point) => Ok(ans),
            other => Err(format!("{}: 0x4E0650 {:08X?}, the exe {other:?}", self.at(), b3(point))),
        }
    }
    fn box_blocked(&mut self, min: [f32; 3], max: [f32; 3]) -> Result<bool, String> {
        match self.next("0x4042B0")? {
            Seam::Box { min: a, max: b, ans } if (a, b) == (b3(min), b3(max)) => Ok(ans),
            other => Err(format!("{}: 0x4042B0 {:08X?} {:08X?}, the exe {other:?}", self.at(), b3(min), b3(max))),
        }
    }
    fn region_lists(&mut self, point: [f32; 3]) -> Result<Option<[u32; 2]>, String> {
        match self.next("0x4D5FB0")? {
            Seam::Region { point: p, ans } if p == b3(point) => Ok(ans),
            other => Err(format!("{}: 0x4D5FB0 {:08X?}, the exe {other:?}", self.at(), b3(point))),
        }
    }
    fn draw_unit(&mut self, list: u32, rng: &mut Lcg) -> Result<u32, String> {
        match self.next("0x4E86E0")? {
            Seam::Unit { list: l, lcg, ans } if (l, lcg) == (list, rng.state) => Ok(ans),
            other => Err(format!("{}: 0x4E86E0 list 0x{list:08X} lcg 0x{:08X}, the exe {other:?}", self.at(), rng.state)),
        }
    }
    fn create(&mut self, s: &AmbientSpawn) -> Result<u32, String> {
        let got = frame_words(s);
        match self.next("0x50AC70")? {
            Seam::Create { words, ans } => {
                let diff: Vec<String> = got
                    .iter()
                    .enumerate()
                    .filter_map(|(i, g)| g.filter(|&g| g != words[i]).map(|g| format!("+0x{:02X} 0x{g:08X} (exe 0x{:08X})", 4 * i, words[i])))
                    .collect();
                if !diff.is_empty() {
                    return Err(format!("{}: 0x50AC70's frame differs: {}", self.at(), diff.join(", ")));
                }
                self.0.borrow_mut().creates += 1;
                Ok(ans)
            }
            other => Err(format!("{}: 0x50AC70, the exe {other:?}", self.at())),
        }
    }
}

/// The frame's 47 words `+0x00..+0xB8` as the port holds them; `None` for the road struct's pointers (`+0x4C`, `+0x50`,
/// `+0x58`, `+0x5C`), its unwritten `+0x54` and its byte word `+0x70` (compared through the lookup's rows).
fn frame_words(s: &AmbientSpawn) -> [Option<u32>; 47] {
    let mut w = [None; 47];
    let mut put = |i: usize, v: u32| w[i] = Some(v);
    for k in 0..3 {
        put(k, s.pos[k].to_bits());
        put(8 + k, s.velocity[k].to_bits());
        put(41 + k, s.forward[k].to_bits());
        put(44 + k, s.point[k].to_bits());
    }
    put(3, s.counter);
    for k in 0..4 {
        put(4 + k, s.quat[k].to_bits());
        put(31 + k, s.lo[k].to_bits());
        put(35 + k, s.hi[k].to_bits());
    }
    put(11, s.t.to_bits());
    put(12, s.w58.to_bits());
    put(13, s.spread.to_bits());
    put(14, s.w60.to_bits());
    put(15, s.w64);
    put(16, s.road);
    put(17, s.lane as u32);
    put(18, u32::from_le_bytes(s.bytes));
    put(24, s.road_view.key);
    put(25, s.road_view.path);
    put(26, 0xBCFE_6314);
    put(27, s.road_view.word_20().unwrap_or(u32::MAX));
    put(29, s.length.to_bits());
    put(30, u32::from_le_bytes(s.mask));
    put(39, s.side as u32);
    put(40, s.lane_index as u32);
    w
}

impl AmbientSpawner for Spawns<'_> {
    fn spawn(&mut self, s: &mut AmbientSpawn, rng: &mut Lcg) -> Result<bool, String> {
        let (want, inputs, mut state) = {
            let mut me = self.0.borrow_mut();
            let want = me.spawns.pop_front().ok_or_else(|| format!("{}: an extra spawn", me.at))?;
            (want, me.inputs, me.state)
        };
        let mut args = [s.kind; 5];
        args[1..].copy_from_slice(&s.args);
        let at = self.0.borrow().at.clone();
        if args != want.args {
            return Err(format!("{at}: spawn args {args:08X?}, the exe's {:08X?}", want.args));
        }
        let key = spawn(s, &SpawnArgs::of(s), &inputs, &mut state, self.1, &mut Callees(self.0), rng)?;
        self.0.borrow_mut().state = state;
        let (eax, lcg, toggle) = want.ret.ok_or_else(|| format!("{at}: no sret row"))?;
        if (key, rng.state, state.group_toggle) != (eax, lcg, toggle) {
            return Err(format!("{at}: spawn returned 0x{key:08X} lcg 0x{:08X} toggle {}, the exe 0x{eax:08X} 0x{lcg:08X} {toggle}", rng.state, state.group_toggle));
        }
        Ok(key != 0)
    }
}

/// A case: its name, list slot, list id, anchors and toggle, and its placer calls.
type Case = (String, usize, String, Option<(SpawnInputs, SpawnState)>, Vec<Call>);

fn inputs_of(r: &[String]) -> (SpawnInputs, SpawnState) {
    let mut inp = SpawnInputs {
        views: dec(&r[2]),
        eyes: [[0.0; 3]; 3],
        look_ahead: [[0.0; 3]; 3],
        turned: [0; 3],
        view_angle: [0.0; 3],
        flag: dec(&r[3]),
        camera_test: r[4] != "0",
        camera: f3(&r[5..8]),
        grid: r[8] != "0",
        alternate_create: false,
    };
    for i in 0..3 {
        let b = 10 + 8 * i;
        inp.eyes[i] = f3(&r[b..b + 3]);
        inp.look_ahead[i] = f3(&r[b + 3..b + 6]);
        inp.turned[i] = dec(&r[b + 6]);
        inp.view_angle[i] = f(&r[b + 7]);
    }
    (inp, SpawnState { group_toggle: dec(&r[9]) })
}

#[test]
fn the_spawn_matches_the_exe() {
    let rows = table();
    let mut lists: HashMap<String, RouteList> = HashMap::new();
    let mut roads: HashMap<String, (u32, Option<RoadView>)> = HashMap::new();
    let mut paths: HashMap<u32, PathSpline> = HashMap::new();
    let mut cases: Vec<Case> = Vec::new();
    let floats = |v: &[String]| -> Vec<f32> { v.iter().map(|s| f(s)).collect() };
    for r in &rows {
        match r[0].as_str() {
            "list" => {
                let n: usize = dec(&r[2]);
                lists.insert(r[1].clone(), RouteList { start: f(&r[3]), length: f(&r[4]), forward: hex(&r[5]), entries: Vec::with_capacity(n), order: Vec::new() });
            }
            "entry" => {
                let l = lists.get_mut(&r[1]).expect("entry before its list");
                l.entries.push(RouteEntry { from: f(&r[3]), to: f(&r[4]), road: hex(&r[5]), b12: dec(&r[6]), dir: dec(&r[7]), heading: dec(&r[8]) });
            }
            "order" => {
                if r[2] != "-" {
                    lists.get_mut(&r[1]).expect("order before its list").order = r[2].split(',').map(dec).collect();
                }
            }
            "road" => {
                let v = if r[3] == "1" {
                    let mut lanes = [0u32; 16];
                    for (j, s) in r[14..30].iter().enumerate() {
                        lanes[j] = hex(s);
                    }
                    let mut matrix = [0.0f32; 16];
                    for (j, s) in r[30..46].iter().enumerate() {
                        matrix[j] = f(s);
                    }
                    assert_eq!(hex(&r[46]), 0, "road {}: the lane-zero word (the SecuROM helper 0x1A53CE0 is answered 0 by the gate)", r[1]);
                    let entry = RoadEntry { matrix, counters: [0; 19], bounds: [0.0; 4], w9c: 0 };
                    Some(RoadView { key: hex(&r[8]), entry, road: [0; 10], path: hex(&r[9]), length: f(&r[13]), lanes, lane_zero: None })
                } else {
                    None
                };
                roads.insert(r[1].clone(), (hex(&r[2]), v));
            }
            "path" => {
                let n: usize = dec(&r[2]);
                let pts = floats(&r[4..]);
                assert_eq!(pts.len(), 3 * n);
                paths.insert(hex(&r[1]), PathSpline { points: pts.chunks(3).map(|c| [c[0], c[1], c[2]]).collect(), chords: Vec::new(), arcs: Vec::new(), tangents: Vec::new(), fractions: Vec::new(), length: f(&r[3]) });
            }
            "chord" => paths.get_mut(&hex(&r[1])).expect("chords after the path").chords = floats(&r[2..]),
            "tan" => paths.get_mut(&hex(&r[1])).expect("tangents after the path").tangents = floats(&r[2..]).chunks(3).map(|c| [c[0], c[1], c[2]]).collect(),
            "share" => paths.get_mut(&hex(&r[1])).expect("shares after the path").fractions = floats(&r[2..]),
            "case" => cases.push((r[1].clone(), dec(&r[2]), r[3].clone(), None, Vec::new())),
            "setup" => cases.last_mut().expect("setup before its case").3 = Some(inputs_of(r)),
            "call" => {
                let c = cases.last_mut().expect("call before its case");
                c.4.push(Call {
                    req: PlaceRequest { site: 0, slot: c.1, count: dec(&r[3]), flags: dec(&r[4]), gate: f(&r[5]), reach: f(&r[6]), individual: r[7] == "1" },
                    rng: hex(&r[8]),
                    cursor: dec(&r[9]),
                    looks: VecDeque::new(),
                    spawns: VecDeque::new(),
                    seams: VecDeque::new(),
                    ret: None,
                });
            }
            kind => {
                let c = cases.last_mut().expect("a row before its case").4.last_mut().expect("a row before its call");
                match kind {
                    "look" => {
                        let (key, v) = *roads.get(&r[4]).unwrap_or_else(|| panic!("look of an unknown answer {}", r[4]));
                        c.looks.push_back((key, v));
                    }
                    "spawn" => c.spawns.push_back(SpawnCall { args: [hex(&r[3]), hex(&r[4]), hex(&r[5]), hex(&r[6]), hex(&r[7])], ret: None }),
                    "sret" => c.spawns.back_mut().expect("sret after its spawn").ret = Some((hex(&r[3]), hex(&r[4]), dec(&r[5]))),
                    "near" => c.seams.push_back(Seam::Near { point: b3(f3(&r[3..6])), lane: hex(&r[6]), side: hex(&r[7]), road: hex(&r[8]), max: hex(&r[9]), ans: dec(&r[10]) }),
                    "view" => c.seams.push_back(Seam::View { sphere: [hex(&r[3]), hex(&r[4]), hex(&r[5]), hex(&r[6])], ans: r[7] != "0" }),
                    "ahead" => c.seams.push_back(Seam::Ahead {
                        point: b3(f3(&r[3..6])),
                        lane: hex(&r[6]),
                        dir: hex(&r[7]),
                        t: hex(&r[8]),
                        road: hex(&r[9]),
                        ans: (r[10] != "0").then(|| (f(&r[11]), f(&r[12]))),
                    }),
                    "cell" => c.seams.push_back(Seam::Cell { point: b3(f3(&r[3..6])), ans: r[6] != "0" }),
                    "box" => c.seams.push_back(Seam::Box { min: b3(f3(&r[3..6])), max: b3(f3(&r[6..9])), ans: r[9] != "0" }),
                    "region" => c.seams.push_back(Seam::Region { point: b3(f3(&r[3..6])), ans: (r[6] == "1").then(|| [hex(&r[7]), hex(&r[8])]) }),
                    "unit" => c.seams.push_back(Seam::Unit { list: hex(&r[3]), lcg: hex(&r[4]), ans: hex(&r[5]) }),
                    "create" => c.seams.push_back(Seam::Create { words: r[3..50].iter().map(|s| hex(s)).collect(), ans: hex(&r[50]) }),
                    "ret" => c.ret = Some((dec(&r[3]), hex(&r[4]), dec(&r[5]), dec(&r[7]))),
                    other => panic!("row kind {other:?}"),
                }
            }
        }
    }
    let paths = Paths(paths);
    let (mut calls, mut spawns, mut creates) = (0, 0, 0);
    for (name, slot, lid, setup, case_calls) in cases {
        let (inputs, state0) = setup.unwrap_or_else(|| panic!("{name}: no setup row"));
        let list = lists.get(&lid).unwrap_or_else(|| panic!("{name}: list {lid}")).clone();
        let mut slots: [RouteList; 5] = Default::default();
        slots[slot] = list;
        let mut state = state0;
        for (k, c) in case_calls.into_iter().enumerate() {
            let at = format!("{name} call {k}");
            let (want_ret, want_rng, want_cursor, want_toggle) = c.ret.unwrap_or_else(|| panic!("{at}: no ret row"));
            spawns += c.spawns.len();
            let replay = RefCell::new(Replay { at: at.clone(), looks: c.looks, spawns: c.spawns, seams: c.seams, inputs, state, creates: 0 });
            let mut cursor = c.cursor;
            let mut rng = Lcg::new(c.rng);
            let ret = RoutePlacer { lists: &slots, cursor: &mut cursor, roads: &mut Looks(&replay), spawner: &mut Spawns(&replay, &paths) }
                .place(&c.req, &mut rng)
                .unwrap_or_else(|e| panic!("{at}: {e}"));
            let replay = replay.into_inner();
            state = replay.state;
            assert_eq!((ret, rng.state, cursor, state.group_toggle), (want_ret, want_rng, want_cursor, want_toggle), "{at}: return, LCG, cursor, toggle");
            assert!(replay.looks.is_empty(), "{at}: lookups the port did not make: {:08X?}", replay.looks);
            assert!(replay.spawns.is_empty(), "{at}: spawns the port did not make: {:?}", replay.spawns);
            assert!(replay.seams.is_empty(), "{at}: callees the port did not reach: {:?}", replay.seams);
            creates += replay.creates;
            calls += 1;
        }
    }
    println!("[p18] {calls} placer calls, {spawns} spawns, {creates} creates equal the exe's");
    assert!(calls >= 650 && spawns >= 1300 && creates >= 160, "the table is the full gate ({calls} calls, {spawns} spawns, {creates} creates)");
}
