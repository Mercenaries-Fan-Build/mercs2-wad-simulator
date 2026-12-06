//! New file (one reason): gate P17, the ambient driver `FUN_00503020` whole ([`ambient_driver`]: the head, the section,
//! the `RtPopMembership` calls, the tail `0x503D90` / `0x503CF0` / `0x504880` / `0x4CCE40` / `0x504C10` / `0x504910` /
//! `0x5049B0`), against the exe's own bytes run on the mid-mission and new-game captures.
//!
//! The table `gate_data/p17_ambient_driver.tsv` is written by the notes repo's
//! `docs/reverse_engineer/population_spawner/gates/p17_ambient_driver_emu.py` (its docstring has the row layout). Each
//! case is one run of `0x503020` from its entry on a capture, as captured or rewritten; what the port reads through
//! [`DriverSource`] answers from the `ans` rows the run recorded where the exe read them (a question the exe did not ask
//! fails the case). Compared bit for bit: the driver's words after the run, the ordered writes outside them (the route
//! list clears and fills, the look-ahead, the ECS notifies, the `RtPathMember` calls, the disposer calls, the
//! `InitialVelocity` removals) and the `RtPopMembership` map, kind lists and road table after the run.

use std::collections::{BTreeMap, HashMap};

use mercs2_physics::hkp::ground::GroundAnswer;
use mercs2_population::membership::{KindList, MembershipEvent, PopMembership, KIND_LIST_CAP};
use mercs2_population::regions::{ComponentMap, NO_KEY};
use mercs2_population::{
    ambient_driver, ActiveRoads, DriverEvent, DriverInputs, DriverSource, DriverState, DriverWorld, KeyTable, PathSpline, RoadContainer,
    RoadEntry, RoadSource, RoadTable, RtPopMembership, ROAD_POOL, ROAD_TABLE_SLOTS, VIEW_WORDS,
};

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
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

fn table() -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/p17_ambient_driver.tsv");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[derive(Default)]
struct Roads {
    rows: HashMap<(RoadContainer, u32), Vec<u32>>,
    templates: HashMap<u32, u32>,
    transforms: HashMap<u32, ([f32; 3], [f32; 4])>,
    paths: HashMap<u32, (u16, PathSpline)>,
}

impl RoadSource for Roads {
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
        _ => panic!("container {s:?}"),
    }
}

/// The answers one run of the exe gave where it read what the port asks [`DriverSource`] for.
#[derive(Default)]
struct Answers {
    case: String,
    link: HashMap<u32, u32>,
    driver: HashMap<u32, u32>,
    mode: HashMap<u32, i32>,
    disposer: bool,
    scene: HashMap<u32, Option<u8>>,
    disposable: HashMap<u32, bool>,
    actor: HashMap<u32, Option<u32>>,
    ragdoll: HashMap<u32, bool>,
    velocity: HashMap<(u32, bool), [f32; 3]>,
    ground: HashMap<(u32, u32), GroundAnswer>,
    water: HashMap<([u32; 3], u8), (bool, Option<f32>)>,
}

impl Answers {
    fn miss<T>(&self, what: &str) -> Result<T, String> {
        Err(format!("{}: the port asks {what}, which the exe's run did not read", self.case))
    }
}

impl DriverSource for Answers {
    fn link_owner(&self, key: u32) -> Result<u32, String> {
        self.link.get(&key).copied().map_or_else(|| self.miss(&format!("the link owner of 0x{key:08X}")), Ok)
    }
    fn driver(&self, vehicle: u32) -> Result<u32, String> {
        self.driver.get(&vehicle).copied().map_or_else(|| self.miss(&format!("the driver of 0x{vehicle:08X}")), Ok)
    }
    fn vehicle_mode(&self, vehicle: u32) -> Result<i32, String> {
        self.mode.get(&vehicle).copied().map_or_else(|| self.miss(&format!("the mode of 0x{vehicle:08X}")), Ok)
    }
    fn disposer_on(&self) -> Result<bool, String> {
        Ok(self.disposer)
    }
    fn scene_flags(&self, key: u32) -> Result<Option<u8>, String> {
        self.scene.get(&key).copied().map_or_else(|| self.miss(&format!("the SceneObject row of 0x{key:08X}")), Ok)
    }
    fn disposable(&self, key: u32) -> Result<bool, String> {
        self.disposable.get(&key).copied().map_or_else(|| self.miss(&format!("the label of 0x{key:08X}")), Ok)
    }
    fn physics_actor(&self, key: u32) -> Result<Option<u32>, String> {
        self.actor.get(&key).copied().map_or_else(|| self.miss(&format!("the PhysicsActor of 0x{key:08X}")), Ok)
    }
    fn ragdoll_active(&self, key: u32) -> Result<bool, String> {
        self.ragdoll.get(&key).copied().map_or_else(|| self.miss(&format!("the ragdoll of 0x{key:08X}")), Ok)
    }
    fn velocity(&self, key: u32, ragdoll: bool) -> Result<[f32; 3], String> {
        self.velocity.get(&(key, ragdoll)).copied().map_or_else(|| self.miss(&format!("the velocity of 0x{key:08X} ({ragdoll})")), Ok)
    }
    fn ground(&self, x: f32, z: f32) -> Result<GroundAnswer, String> {
        self.ground.get(&(x.to_bits(), z.to_bits())).copied().map_or_else(|| self.miss(&format!("the ground at {x} {z}")), Ok)
    }
    fn water(&self, p: [f32; 3], flag: u8) -> Result<(bool, Option<f32>), String> {
        self.water.get(&(p.map(f32::to_bits), flag)).copied().map_or_else(|| self.miss(&format!("the water at {p:?} ({flag})")), Ok)
    }
}

/// A capture's state as the cases start from it.
struct Capture {
    name: String,
    roads: Roads,
    table: RoadTable,
    active: ActiveRoads,
    members: PopMembership,
    iv_type: i32,
}

/// One case's rows.
#[derive(Default)]
struct Case {
    name: String,
    inp: Vec<Vec<String>>,
    rows: Vec<Vec<String>>,
}

/// The driver's state words in the order the table holds them.
fn state_words(s: &DriverState) -> Vec<u32> {
    let mut w: Vec<u32> = s.vehicles.to_vec();
    w.extend(s.mode.iter().map(|&m| m as u32));
    w.extend(s.road);
    w.extend(s.kind);
    w.extend(s.speed_along.map(f32::to_bits));
    w.extend(s.velocity.iter().flat_map(|v| v.map(f32::to_bits)));
    w.extend(s.heights.map(f32::to_bits));
    w.extend([s.height_max.to_bits(), s.height_min.to_bits(), s.level]);
    w.extend(s.ring_angle.map(f32::to_bits));
    w.extend([s.turn_angle.to_bits(), s.turn_index as u32]);
    w
}

fn state_of(w: &[u32]) -> DriverState {
    let fl = |i: usize| f32::from_bits(w[i]);
    DriverState {
        vehicles: [w[0], w[1], w[2]],
        mode: [w[3] as i32, w[4] as i32, w[5] as i32],
        road: [w[6], w[7], w[8]],
        kind: [w[9], w[10], w[11]],
        speed_along: [fl(12), fl(13), fl(14)],
        velocity: [[fl(15), fl(16), fl(17)], [fl(18), fl(19), fl(20)], [fl(21), fl(22), fl(23)]],
        heights: [fl(24), fl(25), fl(26)],
        height_max: fl(27),
        height_min: fl(28),
        level: w[29],
        ring_angle: [fl(30), fl(31)],
        turn_angle: fl(32),
        turn_index: w[33] as i32,
    }
}

fn event_rows(e: &DriverEvent, iv_type: i32) -> Vec<String> {
    let x = |v: f32| format!("0x{:08X}", v.to_bits());
    match *e {
        DriverEvent::Clear(l) => vec![format!("clear {l}")],
        DriverEvent::Fill(l, q) => vec![format!("fill {l} 0x{:08X} {} {} {}", q.road, x(q.t), x(q.range), q.side)],
        DriverEvent::Turned { player, look_ahead: c } => vec![format!("turned {player} {} {} {}", x(c[0]), x(c[1]), x(c[2]))],
        DriverEvent::Membership(m) => vec![match m {
            MembershipEvent::Added { member, type_word } => format!("added 0x{member:08X} {type_word}"),
            MembershipEvent::Removed { member, type_word } => format!("removed 0x{member:08X} {type_word}"),
            MembershipEvent::PathInsert { road, member } => format!("pins 0x{road:08X} 0x00000000 0x{member:08X} 0x{member:08X}"),
            MembershipEvent::PathErase { road, member } => format!("perase 0x{road:08X} 0x{member:08X}"),
        }],
        DriverEvent::DisposerRemove { vehicle } => vec![format!("dremove 0x{vehicle:08X}")],
        DriverEvent::DisposerAdd { vehicle } => {
            vec![format!("dadd 0x{vehicle:08X} 0x00000000 0x00000000 0x00000000 {}", x(5.0))]
        }
        DriverEvent::InitialVelocityRemove { vehicle, notified } => {
            let mut v = vec![format!("ivremove 0x{vehicle:08X}")];
            if notified {
                v.push(format!("removed 0x{vehicle:08X} {iv_type}"));
            }
            v
        }
    }
}

/// A kind list as the table compares it: its table's (key, value) slots and its array's words.
type ListWords = (Vec<(u32, u32)>, Vec<u32>);

/// The membership and road state as the table compares it (as gate P16).
struct Snap {
    map: Vec<(u32, Option<[u32; 5]>)>,
    lists: Vec<ListWords>,
    t1: Vec<(u32, usize)>,
    pool: BTreeMap<usize, [u32; 40]>,
}

fn snap(m: &PopMembership, roads: &RoadTable) -> Snap {
    let map = m.map.keys.iter().zip(&m.map.rows).map(|(&k, r)| (k, (k != NO_KEY).then(|| r.words()))).collect();
    let lists = m.lists.iter().map(|l| ((0..l.table.slots()).map(|s| l.table.slot(s)).collect(), l.members.clone())).collect();
    let t1: Vec<(u32, usize)> = (0..ROAD_TABLE_SLOTS).map(|s| roads.keys().slot(s)).collect();
    let pool = t1.iter().filter(|(k, _)| *k != 0).map(|&(k, i)| (i, roads.entry(k).expect("a held key's entry").words())).collect();
    Snap { map, lists, t1, pool }
}

/// The diff rows of a run, in the generator's order.
fn diff_rows(m: &PopMembership, before: &Snap, after: &Snap, roads: &RoadTable) -> Vec<String> {
    let mut out = vec![format!("mapo {} {} {} {}", m.map.count, m.map.keys.len(), m.map.changes, m.map.revision)];
    let grown = after.map.len() != before.map.len();
    for (s, (k, w)) in after.map.iter().enumerate() {
        if grown || before.map.get(s) != Some(&(*k, *w)) {
            let mut r = format!("mapd {s} 0x{k:08X}");
            for x in w.iter().flatten() {
                r += &format!(" 0x{x:08X}");
            }
            out.push(r);
        }
    }
    for k in 0..4 {
        out.push(format!("listo {k} {} {}", m.lists[k].table.len(), m.lists[k].count));
        for (s, v) in after.lists[k].0.iter().enumerate() {
            if before.lists[k].0[s] != *v {
                out.push(format!("lkeyd {k} {s} 0x{:08X} 0x{:08X}", v.0, v.1));
            }
        }
        for (j, v) in after.lists[k].1.iter().enumerate() {
            if before.lists[k].1[j] != *v {
                out.push(format!("larrd {k} {j} 0x{v:08X}"));
            }
        }
    }
    out.push(format!("t1o {} {}", roads.len(), roads.free()));
    for s in 0..ROAD_TABLE_SLOTS {
        if before.t1[s] != after.t1[s] {
            let (k, i) = after.t1[s];
            out.push(format!("t1d {s} 0x{k:08X} {}", if k != 0 { i } else { 0 }));
        }
    }
    for (j, w) in &after.pool {
        if before.pool.get(j) != Some(w) {
            let mut r = format!("poold {j}");
            for x in w {
                r += &format!(" 0x{x:08X}");
            }
            out.push(r);
        }
    }
    out
}

fn answers(c: &Case, disposer: bool) -> Answers {
    let mut a = Answers { case: c.name.clone(), disposer, ..Answers::default() };
    for r in c.rows.iter().filter(|r| r[0] == "ans") {
        let v = &r[3..];
        match r[2].as_str() {
            "link" => {
                a.link.insert(hex(&v[0]), hex(&v[1]));
            }
            "driver" => {
                a.driver.insert(hex(&v[0]), hex(&v[1]));
            }
            "mode" => {
                a.mode.insert(hex(&v[0]), dec(&v[1]));
            }
            "scene" => {
                a.scene.insert(hex(&v[0]), Some(hex(&v[1]) as u8));
            }
            "noscene" => {
                a.scene.insert(hex(&v[0]), None);
            }
            "disposable" => {
                a.disposable.insert(hex(&v[0]), hex(&v[1]) != 0);
            }
            "actor" => {
                a.actor.insert(hex(&v[0]), Some(hex(&v[1])));
            }
            "noactor" => {
                a.actor.insert(hex(&v[0]), None);
            }
            "ragdoll" => {
                a.ragdoll.insert(hex(&v[0]), hex(&v[1]) != 0);
            }
            "velocity" => {
                a.velocity.insert((hex(&v[0]), hex(&v[1]) != 0), [f(&v[2]), f(&v[3]), f(&v[4])]);
            }
            "ground" => {
                let g = GroundAnswer { al: hex(&v[2]) != 0, h: f(&v[3]), normal: [f(&v[4]), f(&v[5]), f(&v[6])] };
                a.ground.insert((hex(&v[0]), hex(&v[1])), g);
            }
            "water" => {
                let wet = hex(&v[4]) != 0;
                a.water.insert(([hex(&v[0]), hex(&v[1]), hex(&v[2])], hex(&v[3]) as u8), (wet, wet.then(|| f(&v[5]))));
            }
            k => panic!("{}: answer {k}", c.name),
        }
    }
    a
}

#[test]
fn the_ambient_driver_matches_the_exe() {
    let text = table();
    let mut caps: Vec<(Capture, Vec<Case>)> = Vec::new();
    // per capture, the state rows as they come
    let mut roads = Roads::default();
    let mut slots = vec![(0u32, 0usize); ROAD_TABLE_SLOTS];
    let mut pool = vec![RoadEntry::from_words(&[0; 40]); ROAD_POOL];
    let (mut t1n, mut free, mut active_keys) = (0usize, Vec::new(), Vec::new());
    let mut glob: Vec<i64> = Vec::new();
    let mut map_hdr: Vec<String> = Vec::new();
    let mut held = Vec::new();
    let mut lists: Vec<KindList> = Vec::new();
    let mut lslots: Vec<Vec<(u32, u32)>> = Vec::new();
    let mut lcounts: Vec<usize> = Vec::new();
    let mut iv_type = 0i32;
    let mut name = String::new();
    let mut cases: Vec<Case> = Vec::new();
    let finish = |name: &str,
                      roads: Roads,
                      slots: &[(u32, usize)],
                      t1n: usize,
                      pool: Vec<RoadEntry>,
                      free: Vec<usize>,
                      active_keys: &[u32],
                      glob: &[i64],
                      map_hdr: &[String],
                      held: &[(usize, u32, [u32; 5])],
                      lists: Vec<KindList>,
                      lslots: &[Vec<(u32, u32)>],
                      lcounts: &[usize],
                      iv_type: i32,
                      cases: Vec<Case>,
                      caps: &mut Vec<(Capture, Vec<Case>)>| {
        // the notify and client words are each case's (its `in` row)
        let [ty, _, _, one] = glob[..] else { panic!("glob {glob:?}") };
        let n: usize = dec(&map_hdr[0]);
        let mut map: ComponentMap<RtPopMembership> = ComponentMap {
            keys: vec![NO_KEY; n],
            multiplier: hex(&map_hdr[5]),
            flags: hex(&map_hdr[6]),
            rows: vec![RtPopMembership::default(); n],
            count: dec(&map_hdr[1]),
            changes: dec(&map_hdr[2]),
            page: dec(&map_hdr[3]),
            initial: dec(&map_hdr[4]),
            revision: dec(&map_hdr[7]),
        };
        for (s, k, w) in held {
            map.keys[*s] = *k;
            map.rows[*s] = RtPopMembership::from_words(w);
        }
        let mut members = PopMembership::new(map, i16::try_from(ty).unwrap());
        for (k, l) in lists.into_iter().enumerate() {
            members.lists[k] = KindList { table: KeyTable::from_slots(&lslots[k], lcounts[k]).unwrap(), ..l };
        }
        members.type_one = u32::try_from(one).unwrap();
        members.materialized = one == 1;
        let mut active = ActiveRoads::default();
        for &k in active_keys {
            active.add(k).unwrap();
        }
        let table = RoadTable::from_state(slots, t1n, pool, free).unwrap();
        caps.push((
            Capture { name: name.to_string(), roads, table, active, members, iv_type },
            cases,
        ));
    };
    for line in text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()) {
        let r: Vec<String> = line.split('\t').map(str::to_string).collect();
        match r[0].as_str() {
            "capture" => {
                if !name.is_empty() {
                    finish(
                        &name,
                        std::mem::take(&mut roads),
                        &slots,
                        t1n,
                        std::mem::replace(&mut pool, vec![RoadEntry::from_words(&[0; 40]); ROAD_POOL]),
                        std::mem::take(&mut free),
                        &active_keys,
                        &glob,
                        &map_hdr,
                        &held,
                        std::mem::take(&mut lists),
                        &lslots,
                        &lcounts,
                        iv_type,
                        std::mem::take(&mut cases),
                        &mut caps,
                    );
                    slots = vec![(0u32, 0usize); ROAD_TABLE_SLOTS];
                    held.clear();
                    lslots.clear();
                    lcounts.clear();
                    active_keys.clear();
                }
                name = r[1].clone();
            }
            "glob" => glob = r[1..].iter().map(|s| dec::<i64>(s)).collect(),
            "ivtype" => iv_type = dec(&r[1]),
            "map" => map_hdr = r[1..].to_vec(),
            "held" => held.push((dec::<usize>(&r[1]), hex(&r[2]), std::array::from_fn::<u32, 5, _>(|j| hex(&r[3 + j])))),
            "list" => {
                assert_eq!(dec::<usize>(&r[1]), lists.len(), "lists in order");
                let mut l = KindList::new();
                l.count = dec(&r[3]);
                l.cap = dec(&r[4]);
                assert_eq!(l.cap, KIND_LIST_CAP);
                lists.push(l);
                lslots.push(vec![(0, 0); 0x500]);
                lcounts.push(dec(&r[2]));
            }
            "lkey" => lslots[dec::<usize>(&r[1])][dec::<usize>(&r[2])] = (hex(&r[3]), hex(&r[4])),
            "larr" => lists[dec::<usize>(&r[1])].members[dec::<usize>(&r[2])] = hex(&r[3]),
            "pathc" => assert_eq!(hex(&r[1]) & 1, 1, "RtPathMember keeps several rows per key"),
            "own" => drop(roads.rows.insert((container(&r[1]), hex(&r[2])), r[3..].iter().map(|s| hex(s)).collect())),
            "key" => {
                let k = hex(&r[1]);
                roads.templates.insert(k, hex(&r[2]));
                if r[3] == "1" {
                    let v: Vec<f32> = r[4..11].iter().map(|s| f(s)).collect();
                    roads.transforms.insert(k, ([v[0], v[1], v[2]], [v[3], v[4], v[5], v[6]]));
                }
            }
            "path" => {
                let n: usize = dec(&r[3]);
                let w: Vec<f32> = r[4..].iter().map(|s| f(s)).collect();
                assert_eq!(w.len(), 3 * n, "path {}", r[1]);
                roads.paths.insert(hex(&r[1]), (dec(&r[2]), PathSpline::new((0..n).map(|i| [w[3 * i], w[3 * i + 1], w[3 * i + 2]]).collect())));
            }
            "usespath" | "nopath" => {}
            "t1" => slots[dec::<usize>(&r[1])] = (hex(&r[2]), dec(&r[3])),
            "pool" => pool[dec::<usize>(&r[1])] = RoadEntry::from_words(&std::array::from_fn(|i| hex(&r[2 + i]))),
            "t1n" => t1n = dec(&r[1]),
            "free" => free = r[1..].iter().map(|x| dec(x)).collect(),
            "act" => active_keys = r[1..].iter().map(|x| hex(x)).collect(),
            "case" => cases.push(Case { name: r[1].clone(), ..Case::default() }),
            "in" | "inp" | "view" | "st0" => {
                let c = cases.last_mut().expect("a case row first");
                assert_eq!(c.name, r[1], "{line}");
                c.inp.push(r);
            }
            "st1" | "ans" | "ev" | "mapo" | "mapd" | "listo" | "lkeyd" | "larrd" | "t1o" | "t1d" | "poold" => {
                let c = cases.last_mut().expect("a case row first");
                assert_eq!(c.name, r[1], "{line}");
                c.rows.push(r);
            }
            other => panic!("row kind {other}"),
        }
    }
    finish(
        &name,
        roads,
        &slots,
        t1n,
        pool,
        free,
        &active_keys,
        &glob,
        &map_hdr,
        &held,
        lists,
        &lslots,
        &lcounts,
        iv_type,
        cases,
        &mut caps,
    );

    let (mut runs, mut players, mut events, mut fills, mut ring_fills, mut turned, mut removals) = (0, 0, 0, 0, 0, 0, 0);
    let (mut disposer_adds, mut disposer_removes, mut iv, mut ground_misses, mut wet) = (0, 0, 0, 0, 0);
    let mut per_capture = Vec::new();
    for (cap, cases) in &caps {
        for c in cases {
            let name = c.name.as_str();
            let row = |k: &str| c.inp.iter().find(|r| r[0] == k).unwrap_or_else(|| panic!("{name}: no {k} row"));
            let inr = row("in");
            let (client, notify, disposer) = (inr[4] != "0", inr[5] != "0", inr[6] != "0");
            let mut inp = DriverInputs {
                players: dec(&inr[2]),
                views: dec(&inr[3]),
                keys: [0; 3],
                positions: [[0.0; 3]; 3],
                eyes: [[0.0; 3]; 3],
                view_blocks: [[0.0; VIEW_WORDS]; 3],
            };
            for r in c.inp.iter().filter(|r| r[0] == "inp") {
                let p: usize = dec(&r[2]);
                inp.keys[p] = hex(&r[3]);
                inp.positions[p] = [f(&r[4]), f(&r[5]), f(&r[6])];
                inp.eyes[p] = [f(&r[7]), f(&r[8]), f(&r[9])];
            }
            for r in c.inp.iter().filter(|r| r[0] == "view") {
                let p: usize = dec(&r[2]);
                inp.view_blocks[p] = std::array::from_fn(|i| f(&r[3 + i]));
            }
            let st0: Vec<u32> = row("st0")[2..].iter().map(|s| hex(s)).collect();
            let mut st = state_of(&st0);
            assert_eq!(state_words(&st), st0, "{name}: the state's words round trip");
            let src = answers(c, disposer);
            let mut table = cap.table.clone();
            let mut members = cap.members.clone();
            let before = snap(&members, &table);
            let frame = {
                let mut w = DriverWorld {
                    roads: &mut table,
                    road_src: &cap.roads,
                    active: &cap.active,
                    members: &mut members,
                    src: &src,
                    is_client: client,
                    notify,
                };
                ambient_driver(&mut st, &inp, &mut w).unwrap_or_else(|e| panic!("{} {name}: {e}", cap.name))
            };
            let st1: Vec<u32> = c.rows.iter().find(|r| r[0] == "st1").unwrap_or_else(|| panic!("{name}: no st1"))[2..].iter().map(|s| hex(s)).collect();
            assert_eq!(state_words(&st).iter().map(|w| format!("0x{w:08X}")).collect::<Vec<_>>(), st1.iter().map(|w| format!("0x{w:08X}")).collect::<Vec<_>>(), "{name}: the driver's words after the run");
            let want_ev: Vec<String> = c.rows.iter().filter(|r| r[0] == "ev").map(|r| r[2..].join(" ")).collect();
            let got_ev: Vec<String> = frame.events.iter().flat_map(|e| event_rows(e, cap.iv_type)).collect();
            assert_eq!(got_ev, want_ev, "{name}: the ordered writes and calls outside the driver's words");
            let after = snap(&members, &table);
            let want_diff: Vec<String> = c
                .rows
                .iter()
                .filter(|r| matches!(r[0].as_str(), "mapo" | "mapd" | "listo" | "lkeyd" | "larrd" | "t1o" | "t1d" | "poold"))
                .map(|r| std::iter::once(r[0].clone()).chain(r[3..].iter().cloned()).collect::<Vec<_>>().join(" "))
                .collect();
            assert_eq!(diff_rows(&members, &before, &after, &table), want_diff, "{name}: the membership and road state after the run");
            runs += 1;
            players += inp.players;
            events += frame.events.len();
            for e in &frame.events {
                match e {
                    DriverEvent::Fill(l, _) if *l < 2 => fills += 1,
                    DriverEvent::Fill(..) => ring_fills += 1,
                    DriverEvent::Turned { .. } => turned += 1,
                    DriverEvent::Membership(MembershipEvent::Removed { .. }) => removals += 1,
                    DriverEvent::DisposerAdd { .. } => disposer_adds += 1,
                    DriverEvent::DisposerRemove { .. } => disposer_removes += 1,
                    DriverEvent::InitialVelocityRemove { .. } => iv += 1,
                    _ => {}
                }
            }
            ground_misses += src.ground.values().filter(|g| !g.al).count();
            wet += src.water.values().filter(|w| w.0).count();
        }
        per_capture.push((cap.name.clone(), cases.len()));
    }
    println!(
        "P17: {runs} runs ({per_capture:?}), {players} players, {events} events ({fills} fills of lists 0 / 1, {ring_fills} of lists 2 / 3, \
         {turned} turns, {removals} removals, {disposer_adds} / {disposer_removes} disposer calls, {iv} InitialVelocity removals; \
         {ground_misses} ground misses, {wet} wet points) equal the exe's"
    );
    assert!(
        runs >= 100
            && per_capture.iter().all(|(_, n)| *n >= 40)
            && fills > 0
            && ring_fills > 0
            && turned > 0
            && removals > 0
            && disposer_adds > 0
            && disposer_removes > 0
            && iv > 0
            && ground_misses > 0
            && wet > 0,
        "P17: a kind of case is missing"
    );
}
