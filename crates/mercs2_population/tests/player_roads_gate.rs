//! Gate P14: the per-player section `0x503603..0x503CA7` of `FUN_00503020` ([`player_roads`]), against the exe's own
//! bytes run on the mid-mission capture.
//!
//! The table `gate_data/p14_player_roads.tsv` is written by the notes repo's
//! `docs/reverse_engineer/population_spawner/gates/p14_player_roads_emu.py` (its docstring has the row layout). Case
//! `asis` is the frame the exe's own head left at `0x503603` (the script asserts its mode, road and kind equal the words
//! the capture holds); the others rewrite the players' inputs on that frame: points across and along 40 active roads,
//! velocities, link parents, riding, modes 7 / 8 / 0 / 2 / 6, players 1 and 2, the forward vector carried across three
//! players (players with no transform) and set before a player, a far and a NaN point. Per player, compared bit for
//! bit: the words `[0xED558C / 0xED557C / 0xED563C / 0xED562C + 4p]`, the carried forward and `[esp+0x4C]`, each
//! `RtPopMembership` call (`0x504680`'s args, member and direction; the no-lane path's member at `0x503A5B`; the 7 / 8
//! path's members at `0x503AED` / `0x503BD0`) and the fill `0x4DFCC0`'s list and request.

use std::collections::HashMap;

use mercs2_population::{
    player_roads, ActiveRoads, DriverCarry, Membership, PathSpline, PlayerFrame, RoadContainer, RoadEntry, RoadSource, RoadTable,
    RouteRequest, ROAD_POOL, ROAD_TABLE_SLOTS,
};

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn f(s: &str) -> f32 {
    f32::from_bits(hex(s))
}

fn table() -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/p14_player_roads.tsv");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[derive(Default)]
struct Data {
    rows: HashMap<(RoadContainer, u32), Vec<u32>>,
    templates: HashMap<u32, u32>,
    transforms: HashMap<u32, ([f32; 3], [f32; 4])>,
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
        _ => panic!("container {s:?}"),
    }
}

#[test]
fn the_player_section_matches_the_exe() {
    let text = table();
    let rows: Vec<Vec<&str>> = text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(|l| l.split('\t').collect()).collect();
    let mut d = Data::default();
    let mut slots = vec![(0u32, 0usize); ROAD_TABLE_SLOTS];
    let mut pool = vec![RoadEntry::from_words(&[0; 40]); ROAD_POOL];
    let (mut count, mut free, mut active_keys) = (0usize, Vec::new(), Vec::new());
    let mut cases: Vec<Vec<&[&str]>> = Vec::new();
    for r in &rows {
        match r[0] {
            "state" => assert_eq!(r[1], "mm"),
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
                d.paths.insert(hex(r[1]), (r[2].parse().unwrap(), PathSpline::new((0..n).map(|i| [w[3 * i], w[3 * i + 1], w[3 * i + 2]]).collect())));
            }
            "usespath" | "nopath" => {}
            "t1" => slots[r[1].parse::<usize>().unwrap()] = (hex(r[2]), r[3].parse().unwrap()),
            "pool" => {
                let w: [u32; 40] = std::array::from_fn(|i| hex(r[2 + i]));
                pool[r[1].parse::<usize>().unwrap()] = RoadEntry::from_words(&w);
            }
            "t1n" => count = r[1].parse().unwrap(),
            "free" => free = r[1..].iter().map(|x| x.parse().unwrap()).collect(),
            "act" => active_keys = r[1..].iter().map(|x| hex(x)).collect(),
            "case" => cases.push(vec![r.as_slice()]),
            "pl" | "out" | "mem" | "fill" => cases.last_mut().expect("a case row first").push(r.as_slice()),
            other => panic!("row kind {other}"),
        }
    }
    let mut active = ActiveRoads::default();
    for &k in &active_keys {
        active.add(k).unwrap();
    }
    let base = RoadTable::from_state(&slots, count, pool, free).unwrap();
    let (mut players, mut makes, mut leaves, mut drops, mut fills, mut lanes_hit) = (0, 0, 0, 0, 0, 0);
    assert_eq!(cases[0][0][1], "asis", "the first case is the head's own frame");
    for c in &cases {
        let name = c[0][1];
        let mut carry = DriverCarry { forward: [f(c[0][2]), f(c[0][3]), f(c[0][4])], word_4c: c[0][5].parse().unwrap() };
        let mut table = base.clone();
        let mut i = 1;
        while i < c.len() {
            let r = c[i];
            assert_eq!(r[0], "pl", "{name}: row {i}");
            let v = |k: usize| f(r[k]);
            let frame = PlayerFrame {
                index: r[2].parse().unwrap(),
                mode: r[3].parse().unwrap(),
                key: hex(r[4]),
                vehicle: hex(r[5]),
                riding: r[6] != "0",
                parent: hex(r[7]),
                velocity: (r[8] == "1").then(|| [v(9), v(10), v(11)]),
                point: [v(12), v(13), v(14)],
            };
            let got = player_roads(&mut table, &d, &active, &mut carry, &frame).unwrap_or_else(|e| panic!("{name}: {e}"));
            i += 1;
            let mut want_mem = Vec::new();
            let mut want_fill = None;
            let mut out = None;
            while i < c.len() && c[i][0] != "pl" {
                let w = c[i];
                assert_eq!(w[2], r[2], "{name}: row for another player");
                match w[0] {
                    "out" => out = Some(w),
                    "mem" => want_mem.push(match w[3] {
                        "make" => Membership::Make {
                            member: hex(w[4]),
                            road: hex(w[5]),
                            lane: w[6].parse().unwrap(),
                            t: f(w[7]),
                            side: f(w[8]),
                            kind: w[9].parse().unwrap(),
                            direction: w[10].parse().unwrap(),
                        },
                        "leave" => Membership::Leave { member: hex(w[4]) },
                        "drop" => Membership::Drop { member: hex(w[4]) },
                        k => panic!("{name}: mem {k}"),
                    }),
                    "fill" => {
                        assert_eq!(w[3], w[2], "{name}: the fill's list is the player's");
                        want_fill = Some(RouteRequest { road: hex(w[4]), t: f(w[5]), range: f(w[6]), side: w[7].parse().unwrap() });
                    }
                    k => panic!("{name}: row {k}"),
                }
                i += 1;
            }
            let o = out.unwrap_or_else(|| panic!("{name}: no out row"));
            assert_eq!(
                (got.mode, got.road, got.kind, got.speed_along.to_bits()),
                (o[3].parse().unwrap(), hex(o[4]), o[5].parse().unwrap(), hex(o[6])),
                "{name} p{}: mode, road, kind, speed along",
                r[2]
            );
            assert_eq!(
                (carry.forward.map(f32::to_bits), carry.word_4c),
                ([hex(o[7]), hex(o[8]), hex(o[9])], o[10].parse().unwrap()),
                "{name} p{}: the carried forward and [esp+0x4C]",
                r[2]
            );
            let bits = |m: &Membership| match *m {
                Membership::Make { member, road, lane, t, side, kind, direction } => {
                    format!("make {member:08X} {road:08X} {lane} {:08X} {:08X} {kind} {direction}", t.to_bits(), side.to_bits())
                }
                other => format!("{other:?}"),
            };
            assert_eq!(got.memberships.iter().map(bits).collect::<Vec<_>>(), want_mem.iter().map(bits).collect::<Vec<_>>(), "{name} p{}: memberships", r[2]);
            let fb = |q: &Option<RouteRequest>| q.map(|q| (q.road, q.t.to_bits(), q.range.to_bits(), q.side));
            assert_eq!(fb(&got.fill), fb(&want_fill), "{name} p{}: the fill", r[2]);
            players += 1;
            lanes_hit += usize::from(got.kind != 0);
            for m in &got.memberships {
                match m {
                    Membership::Make { .. } => makes += 1,
                    Membership::Leave { .. } => leaves += 1,
                    Membership::Drop { .. } => drops += 1,
                }
            }
            fills += usize::from(got.fill.is_some());
        }
    }
    println!("P14: {} cases, {players} players ({lanes_hit} on a lane), {makes} makes, {leaves} leaves, {drops} drops, {fills} fills equal the exe's", cases.len());
    assert!(players > 400 && makes > 0 && leaves > 0 && drops > 0 && fills > 0, "P14: a kind of case is missing");
}
