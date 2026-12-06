//! New file (one reason): gate P16, the `RtPopMembership` consumer ([`PopMembership`]: the make `0x504680`, the add
//! `0x504760`, the leave `0x504720` and `0x503020`'s inline 7 / 8 removal, with the kind lists, the road counters and the
//! `RtPathMember` calls), against the exe's own bytes run on the mid-mission capture.
//!
//! The table `gate_data/p16_membership.tsv` is written by the notes repo's
//! `docs/reverse_engineer/population_spawner/gates/p16_membership_emu.py` (its docstring has the row layout): every
//! held member's same make (an update), side-only make, lane change, direction change and leave; new members on every
//! member road and every lane -5..5 with kinds 0 and 1 (type-0 lanes run the VM helper `0x1A551C0`, lanes past 3 the
//! obfuscated path `0x247020A`); direct adds (lane2 other than lane, kinds 2 and 3, direction 0, member 0, road 0, held
//! members re-added); makes to road 0; members 0, `0x80000001` and -1; leaves of members with no row; a road the table
//! lacks (built by `0x506220`) and one with no transform; the 7 / 8 path on both, one, none and the same member; the
//! client flag; the notify flag off; a full kind list; and a sequence through the map's grow. Compared after every
//! operation: the make's answer, the ECS notifies and `RtPathMember` calls in order, the map's count / slots / changes
//! / `[0x17BFAB0]` and every changed slot, each kind list's two counts and changed table slots and array words, the
//! road table's count, free count, changed slots and every changed pool entry (the counters `+0x40..+0x8B`).

use std::collections::{BTreeMap, HashMap};

use mercs2_population::membership::{KindList, MemberAt, MembershipEnv, MembershipEvent, PopMembership, KIND_LIST_CAP};
use mercs2_population::regions::{ComponentMap, NO_KEY};
use mercs2_population::{KeyTable, PathSpline, RoadContainer, RoadEntry, RoadSource, RoadTable, RtPopMembership, ROAD_POOL, ROAD_TABLE_SLOTS};

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn dec<T: std::str::FromStr>(s: &str) -> T
where
    T::Err: std::fmt::Debug,
{
    s.parse().unwrap_or_else(|e| panic!("{s:?}: {e:?}"))
}

fn table() -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/p16_membership.tsv");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[derive(Default)]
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
        None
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

/// One operation of a case and what the exe left after it.
#[derive(Default)]
struct Op {
    args: Vec<String>,
    ret: Option<u8>,
    events: Vec<String>,
    mapo: Vec<u32>,
    mapd: BTreeMap<usize, (u32, Vec<u32>)>,
    listo: BTreeMap<usize, (usize, usize)>,
    lkeyd: BTreeMap<(usize, usize), (u32, u32)>,
    larrd: BTreeMap<(usize, usize), u32>,
    t1o: (usize, usize),
    t1d: BTreeMap<usize, (u32, usize)>,
    poold: BTreeMap<usize, Vec<u32>>,
}

struct Case {
    name: String,
    sets: Vec<(String, u32)>,
    ops: Vec<Op>,
}

/// A kind list as the table compares it: its table's (key, value) slots and its array's words.
type ListWords = (Vec<(u32, u32)>, Vec<u32>);

/// The port's state as the table compares it.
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

fn event(e: &MembershipEvent) -> String {
    match *e {
        MembershipEvent::Added { member, type_word } => format!("added 0x{member:08X} {type_word}"),
        MembershipEvent::Removed { member, type_word } => format!("removed 0x{member:08X} {type_word}"),
        MembershipEvent::PathInsert { road, member } => format!("pins 0x{road:08X} 0x00000000 0x{member:08X} 0x{member:08X}"),
        MembershipEvent::PathErase { road, member } => format!("perase 0x{road:08X} 0x{member:08X}"),
    }
}

fn at(a: &[String]) -> (u32, MemberAt) {
    let f = |i: usize| f32::from_bits(hex(&a[i]));
    let kind: u32 = dec(&a[7]);
    (
        hex(&a[1]),
        MemberAt {
            road: hex(&a[2]),
            lane: dec(&a[3]),
            lane2: dec(&a[4]),
            t: f(5),
            side: f(6),
            kind: u8::try_from(kind).unwrap_or_else(|_| panic!("kind {kind}")),
            last: hex(&a[8]),
            direction: dec(&a[9]),
        },
    )
}

#[test]
fn the_membership_consumer_matches_the_exe() {
    let text = table();
    let mut d = Data::default();
    let mut slots = vec![(0u32, 0usize); ROAD_TABLE_SLOTS];
    let mut pool = vec![RoadEntry::from_words(&[0; 40]); ROAD_POOL];
    let (mut t1n, mut free) = (0usize, Vec::new());
    let mut glob = Vec::new();
    let mut map_hdr = Vec::new();
    let mut held = Vec::new();
    let mut lists: Vec<KindList> = Vec::new();
    let mut lslots: Vec<Vec<(u32, u32)>> = Vec::new();
    let mut lcounts: Vec<usize> = Vec::new();
    let mut firstcall = Vec::new();
    let mut path_flags = None;
    let mut cases: Vec<Case> = Vec::new();
    for line in text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()) {
        let r: Vec<&str> = line.split('\t').collect();
        let op_of = |cases: &mut Vec<Case>| -> usize {
            let c = cases.last_mut().expect("a case row first");
            assert_eq!(c.name, r[1], "{line}: rows of another case");
            let i: usize = dec(r[2]);
            assert!(i < c.ops.len(), "{line}: no op {i}");
            i
        };
        match r[0] {
            "firstcall" => firstcall.push((hex(r[3]), hex(r[4]))),
            "glob" => glob = r[1..].iter().map(|s| dec::<i64>(s)).collect(),
            "map" => map_hdr = r[1..].iter().map(|s| s.to_string()).collect(),
            "held" => held.push((dec::<usize>(r[1]), hex(r[2]), std::array::from_fn::<u32, 5, _>(|j| hex(r[3 + j])))),
            "list" => {
                assert_eq!(dec::<usize>(r[1]), lists.len(), "lists in order");
                let mut l = KindList::new();
                l.count = dec(r[3]);
                l.cap = dec(r[4]);
                assert_eq!(l.cap, KIND_LIST_CAP);
                lists.push(l);
                lslots.push(vec![(0, 0); 0x500]);
                lcounts.push(dec(r[2]));
            }
            "lkey" => lslots[dec::<usize>(r[1])][dec::<usize>(r[2])] = (hex(r[3]), hex(r[4])),
            "larr" => lists[dec::<usize>(r[1])].members[dec::<usize>(r[2])] = hex(r[3]),
            "pathc" => path_flags = Some(hex(r[1])),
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
            "t1" => slots[dec::<usize>(r[1])] = (hex(r[2]), dec(r[3])),
            "pool" => pool[dec::<usize>(r[1])] = RoadEntry::from_words(&std::array::from_fn(|i| hex(r[2 + i]))),
            "t1n" => t1n = dec(r[1]),
            "free" => free = r[1..].iter().map(|x| dec(x)).collect(),
            "case" => cases.push(Case { name: r[1].to_string(), sets: Vec::new(), ops: Vec::new() }),
            "set" => cases.last_mut().expect("a case row first").sets.push((r[2].to_string(), dec(r[3]))),
            "op" => {
                let c = cases.last_mut().expect("a case row first");
                assert_eq!((c.name.as_str(), dec::<usize>(r[2])), (r[1], c.ops.len()), "{line}: op order");
                c.ops.push(Op { args: r[3..].iter().map(|s| s.to_string()).collect(), ..Op::default() });
            }
            "ret" | "ev" | "mapo" | "mapd" | "listo" | "lkeyd" | "larrd" | "t1o" | "t1d" | "poold" => {
                let i = op_of(&mut cases);
                let op = &mut cases.last_mut().unwrap().ops[i];
                match r[0] {
                    "ret" => op.ret = Some(dec(r[3])),
                    "ev" => op.events.push(r[3..].join(" ")),
                    "mapo" => op.mapo = r[3..].iter().map(|s| dec(s)).collect(),
                    "mapd" => {
                        op.mapd.insert(dec(r[3]), (hex(r[4]), r[5..].iter().map(|s| hex(s)).collect()));
                    }
                    "listo" => {
                        op.listo.insert(dec(r[3]), (dec(r[4]), dec(r[5])));
                    }
                    "lkeyd" => {
                        op.lkeyd.insert((dec(r[3]), dec(r[4])), (hex(r[5]), hex(r[6])));
                    }
                    "larrd" => {
                        op.larrd.insert((dec(r[3]), dec(r[4])), hex(r[5]));
                    }
                    "t1o" => op.t1o = (dec(r[3]), dec(r[4])),
                    "t1d" => {
                        op.t1d.insert(dec(r[3]), (hex(r[4]), dec(r[5])));
                    }
                    _ => {
                        op.poold.insert(dec(r[3]), r[4..].iter().map(|s| hex(s)).collect());
                    }
                }
            }
            other => panic!("row kind {other}"),
        }
    }
    // the first call through the SecuROM stub: [0x246028C] = 1 before [0x2458858] = 0x24700A0, nothing else
    assert_eq!(firstcall, vec![(0x0246_028C, 1), (0x0245_8858, 0x0247_00A0)], "the new-game first call's writes");
    let mut fresh = PopMembership::new(ComponentMap::new(), 0xF0);
    assert_eq!((fresh.type_one, fresh.materialized), (0, false), "the exe image's [0x246028C]");
    {
        let mut roads = RoadTable::new();
        let none = Data::default();
        let mut env = MembershipEnv { roads: &mut roads, src: &none, is_client: false, notify: false };
        let mut out = Vec::new();
        fresh.add(&mut env, 5, &MemberAt { road: 7, lane: 1, lane2: 1, t: 0.5, side: 1.0, kind: 0, last: 0, direction: 1 }, &mut out).unwrap();
    }
    assert_eq!((fresh.type_one, fresh.materialized), (1, true), "the first 0x5060F0 call writes [0x246028C] = 1");
    assert_eq!(path_flags.map(|f| f & 1), Some(1), "RtPathMember keeps several rows per key (0x649180's search)");

    let [ty, notify, client, one] = glob[..] else { panic!("glob {glob:?}") };
    let slots_n: usize = dec(&map_hdr[0]);
    let mut map: ComponentMap<RtPopMembership> = ComponentMap {
        keys: vec![NO_KEY; slots_n],
        multiplier: hex(&map_hdr[5]),
        flags: hex(&map_hdr[6]),
        rows: vec![RtPopMembership::default(); slots_n],
        count: dec(&map_hdr[1]),
        changes: dec(&map_hdr[2]),
        page: dec(&map_hdr[3]),
        initial: dec(&map_hdr[4]),
        revision: dec(&map_hdr[7]),
    };
    for (s, k, w) in &held {
        map.keys[*s] = *k;
        map.rows[*s] = RtPopMembership::from_words(w);
    }
    let mut base = PopMembership::new(map, i16::try_from(ty).unwrap());
    for (k, l) in lists.into_iter().enumerate() {
        base.lists[k] = KindList { table: KeyTable::from_slots(&lslots[k], lcounts[k]).unwrap(), ..l };
    }
    base.type_one = u32::try_from(one).unwrap();
    base.materialized = true;
    let base_roads = RoadTable::from_state(&slots, t1n, pool, free).unwrap();
    let (mut ops, mut adds, mut removes, mut pins, mut erases, mut grew) = (0, 0, 0, 0, 0, 0);
    for c in &cases {
        let name = &c.name;
        let mut m = base.clone();
        let mut roads = base_roads.clone();
        let (mut is_client, mut ntf) = (client != 0, notify != 0);
        for (what, v) in &c.sets {
            match what.as_str() {
                "client" => is_client = *v != 0,
                "notify" => ntf = *v != 0,
                w if w.starts_with("arraycount") => m.lists[dec::<usize>(&w["arraycount".len()..])].count = *v as usize,
                w => panic!("{name}: set {w}"),
            }
        }
        for (i, op) in c.ops.iter().enumerate() {
            let before = snap(&m, &roads);
            let mut out = Vec::new();
            let mut env = MembershipEnv { roads: &mut roads, src: &d, is_client, notify: ntf };
            let a = &op.args;
            let ret = match a[0].as_str() {
                "make" => {
                    let (member, at) = at(a);
                    Some(u8::from(m.make(&mut env, member, &at, &mut out).unwrap_or_else(|e| panic!("{name} op {i}: {e}"))))
                }
                "add" => {
                    let (member, at) = at(a);
                    m.add(&mut env, member, &at, &mut out).unwrap_or_else(|e| panic!("{name} op {i}: {e}"));
                    None
                }
                "leave" => {
                    m.leave(&mut env, hex(&a[1]), &mut out).unwrap_or_else(|e| panic!("{name} op {i}: {e}"));
                    None
                }
                "drop" => {
                    for k in [hex(&a[1]), hex(&a[2])] {
                        m.apply(&mut env, &mercs2_population::Membership::Drop { member: k }, &mut out)
                            .unwrap_or_else(|e| panic!("{name} op {i}: {e}"));
                    }
                    None
                }
                o => panic!("{name}: op {o}"),
            };
            assert_eq!(ret, op.ret, "{name} op {i} {a:?}: the make's answer");
            assert_eq!(out.iter().map(event).collect::<Vec<_>>(), op.events, "{name} op {i} {a:?}: notifies and RtPathMember calls");
            for e in &out {
                match e {
                    MembershipEvent::Added { .. } => adds += 1,
                    MembershipEvent::Removed { .. } => removes += 1,
                    MembershipEvent::PathInsert { .. } => pins += 1,
                    MembershipEvent::PathErase { .. } => erases += 1,
                }
            }
            assert_eq!(
                vec![m.map.count as u32, m.map.keys.len() as u32, m.map.changes, m.map.revision],
                op.mapo,
                "{name} op {i} {a:?}: map count, slots, changes, [0x17BFAB0]"
            );
            let after = snap(&m, &roads);
            let grown = after.map.len() != before.map.len();
            grew += usize::from(grown);
            let got: BTreeMap<usize, (u32, Vec<u32>)> = after
                .map
                .iter()
                .enumerate()
                .filter(|&(s, v)| grown || before.map.get(s) != Some(v))
                .map(|(s, (k, w))| (s, (*k, w.map(|w| w.to_vec()).unwrap_or_default())))
                .collect();
            assert_eq!(got, op.mapd, "{name} op {i} {a:?}: the map's changed slots");
            let listo: BTreeMap<usize, (usize, usize)> = m.lists.iter().enumerate().map(|(k, l)| (k, (l.table.len(), l.count))).collect();
            assert_eq!(listo, op.listo, "{name} op {i} {a:?}: the kind lists' counts");
            let mut lkeyd = BTreeMap::new();
            let mut larrd = BTreeMap::new();
            for k in 0..4 {
                for (s, v) in after.lists[k].0.iter().enumerate() {
                    if before.lists[k].0[s] != *v {
                        lkeyd.insert((k, s), *v);
                    }
                }
                for (j, v) in after.lists[k].1.iter().enumerate() {
                    if before.lists[k].1[j] != *v {
                        larrd.insert((k, j), *v);
                    }
                }
            }
            assert_eq!(lkeyd, op.lkeyd, "{name} op {i} {a:?}: the kind tables' changed slots");
            assert_eq!(larrd, op.larrd, "{name} op {i} {a:?}: the kind arrays' changed words");
            assert_eq!((roads.len(), roads.free()), op.t1o, "{name} op {i} {a:?}: road table count, free");
            let t1d: BTreeMap<usize, (u32, usize)> = (0..ROAD_TABLE_SLOTS)
                .filter(|&s| before.t1[s] != after.t1[s])
                .map(|s| (s, (after.t1[s].0, if after.t1[s].0 != 0 { after.t1[s].1 } else { 0 })))
                .collect();
            assert_eq!(t1d, op.t1d, "{name} op {i} {a:?}: road table's changed slots");
            let poold: BTreeMap<usize, Vec<u32>> = after
                .pool
                .iter()
                .filter(|(j, w)| before.pool.get(j) != Some(w))
                .map(|(j, w)| (*j, w.to_vec()))
                .collect();
            assert_eq!(poold, op.poold, "{name} op {i} {a:?}: the changed pool entries (counters)");
            ops += 1;
        }
    }
    println!(
        "P16: {} cases, {ops} operations ({grew} grew the map), {adds} adds, {removes} removals notified, {pins} RtPathMember inserts, {erases} erases equal the exe's",
        cases.len()
    );
    assert!(cases.len() > 300 && grew > 0 && adds > 0 && removes > 0 && pins > 0 && erases > 0, "P16: a kind of case is missing");
}
