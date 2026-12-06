//! New file (one reason): gate P26 has its own table and runner. The spawn's vehicle-ahead query `FUN_00551C60`
//! ([`PopMembership::vehicle_ahead`]) against the exe's own bytes run on the mid-mission capture.
//!
//! The table `gate_data/p26_vehicle_ahead.tsv` is written by the notes repo's
//! `docs/reverse_engineer/population_spawner/gates/p26_vehicle_ahead_emu.py` (its docstring has the row layout): each
//! road's members in the cursor's order with their rows and transforms, then per case the arguments and what the exe
//! answered and wrote, with the velocity it read.

use mercs2_population::components::RtPopMembership;
use mercs2_population::{AheadQuery, ComponentMap, PathSpline, PopMembership, RoadContainer, RoadSource};
use std::collections::HashMap;

/// The words the exe's out pointers start as (a word it does not write stays this).
const FILL: u32 = 0xA5A5_A5A5;

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

#[derive(Default)]
struct Transforms(HashMap<u32, ([f32; 3], [f32; 4])>);

impl RoadSource for Transforms {
    fn own_row(&self, _c: RoadContainer, _key: u32) -> Option<&[u32]> {
        panic!("0x551C60 reads no road row")
    }
    fn template_of(&self, _key: u32) -> u32 {
        panic!("0x551C60 reads no template")
    }
    fn transform(&self, key: u32) -> Option<([f32; 3], [f32; 4])> {
        self.0.get(&key).copied()
    }
    fn path(&self, _name: u32) -> Option<&PathSpline> {
        panic!("0x551C60 reads no path")
    }
}

/// Runs the table; returns (cases, found, with a speed).
fn run(text: &str) -> (usize, usize, usize) {
    let rows: Vec<Vec<&str>> = text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(|l| l.split('\t').collect()).collect();
    let mut map = ComponentMap::new();
    // the RtPopMembership container's flags in both captures: bit 3, own rows only
    map.flags = 0x28;
    let mut pm = PopMembership::new(map, 0xF0);
    let mut src = Transforms::default();
    let mut at = 0;
    while rows[at][0] == "member" {
        let r = &rows[at];
        at += 1;
        let (road, key) = (hex(r[1]), hex(r[2]));
        pm.path_members.insert(road, key);
        if r[3] == "1" {
            let w: Vec<u32> = r[4..9].iter().map(|s| hex(s)).collect();
            if pm.row(key).unwrap().is_none() {
                pm.map.insert(key, RtPopMembership::from_words(&[w[0], w[1], w[2], w[3], w[4]])).unwrap_or_else(|e| panic!("0x{key:08X}: {e}"));
            }
        }
        if r[9] == "1" {
            let v: Vec<f32> = r[10..17].iter().map(|s| f32::from_bits(hex(s))).collect();
            src.0.insert(key, ([v[0], v[1], v[2]], [v[3], v[4], v[5], v[6]]));
        }
    }
    let (mut cases, mut found, mut moving) = (0, 0, 0);
    while at < rows.len() {
        let c = &rows[at];
        let g = &rows[at + 1];
        at += 2;
        assert_eq!((c[0], g[0]), ("case", "got"), "row layout at {at}");
        let name = c[1];
        let q = AheadQuery {
            point: [f32::from_bits(hex(c[3])), f32::from_bits(hex(c[4])), f32::from_bits(hex(c[5]))],
            skip: hex(c[6]),
            lane: c[7].parse().unwrap(),
            direction: c[8].parse().unwrap(),
            t: f32::from_bits(hex(c[9])),
            road: hex(c[2]),
            mode: c[10].parse().unwrap(),
        };
        let want_key = hex(g[2]);
        let words: Vec<u32> = g[3..9].iter().map(|s| hex(s)).collect();
        let vel = match g[9] {
            "v" => Some(Some([f32::from_bits(hex(g[10])), f32::from_bits(hex(g[11])), f32::from_bits(hex(g[12]))])),
            "none" => Some(None),
            _ => None,
        };
        let mut asked = Vec::new();
        let mut velocity = |key: u32| -> Result<Option<[f32; 3]>, String> {
            asked.push(key);
            vel.ok_or_else(|| format!("{name}: the exe read no velocity, the port asks for 0x{key:08X}'s"))
        };
        let a = pm.vehicle_ahead(&src, &mut velocity, &q).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(a.key, want_key, "{name}: the key");
        let opt = |w: &[u32]| if w.iter().all(|&x| x == FILL) { None } else { Some(w.to_vec()) };
        assert_eq!(a.position.map(|p| p.map(f32::to_bits).to_vec()), opt(&words[0..3]), "{name}: &position");
        assert_eq!(a.distance.map(|d| vec![d.to_bits()]), opt(&words[3..4]), "{name}: &distance");
        assert_eq!(a.speed.to_bits(), words[4], "{name}: &speed");
        assert_eq!(a.t_found.to_bits(), words[5], "{name}: &t_found");
        assert_eq!(asked.len(), usize::from(vel.is_some()), "{name}: the velocity read");
        cases += 1;
        found += usize::from(want_key != 0);
        moving += usize::from(want_key != 0 && words[4] != 0);
    }
    (cases, found, moving)
}

#[test]
fn the_vehicle_ahead_matches_the_exe() {
    let (cases, found, moving) = run(include_str!("../gate_data/p26_vehicle_ahead.tsv"));
    println!("P26: {cases} cases, {found} with a member found, {moving} of them moving");
    assert!(found > 0 && cases > found && moving > 0);
}
