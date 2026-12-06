//! New file (one reason): gate P20 has its own table and runner. The spawn's lane-member test `FUN_005518C0`
//! ([`PopMembership::members_near`]) against the exe's own bytes run on the mid-mission capture.
//!
//! The table `gate_data/p20_members_near.tsv` is written by the notes repo's
//! `docs/reverse_engineer/population_spawner/gates/p20_members_near_emu.py` (its docstring has the row layout): per
//! case the arguments, each member the exe's cursor handed over (in its order) with the `RtPopMembership` row and the
//! transform the exe read for it, and the count it answered.

use mercs2_population::components::RtPopMembership;
use mercs2_population::{ComponentMap, PathSpline, PopMembership, RoadContainer, RoadSource};
use std::collections::HashMap;

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

#[derive(Default)]
struct Transforms(HashMap<u32, ([f32; 3], [f32; 4])>);

impl RoadSource for Transforms {
    fn own_row(&self, _c: RoadContainer, _key: u32) -> Option<&[u32]> {
        panic!("0x5518C0 reads no road row")
    }
    fn template_of(&self, _key: u32) -> u32 {
        panic!("0x5518C0 reads no template")
    }
    fn transform(&self, key: u32) -> Option<([f32; 3], [f32; 4])> {
        self.0.get(&key).copied()
    }
    fn path(&self, _name: u32) -> Option<&PathSpline> {
        panic!("0x5518C0 reads no path")
    }
}

/// Runs the table; returns (cases, counted cases).
fn run(text: &str) -> (usize, usize) {
    let rows: Vec<Vec<&str>> = text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(|l| l.split('\t').collect()).collect();
    let (mut cases, mut counted) = (0, 0);
    let mut at = 0;
    while at < rows.len() {
        let c = &rows[at];
        assert_eq!(c[0], "case", "row layout at {at}");
        at += 1;
        let name = c[1];
        let road = hex(c[2]);
        let point = [f32::from_bits(hex(c[3])), f32::from_bits(hex(c[4])), f32::from_bits(hex(c[5]))];
        let lane: i32 = c[6].parse().unwrap();
        let max = f32::from_bits(hex(c[8]));
        let count: i32 = c[9].parse().unwrap();
        let mut map = ComponentMap::new();
        // the RtPopMembership container's flags in both captures: bit 3, own rows only
        map.flags = 0x28;
        let mut pm = PopMembership::new(map, 0xF0);
        let mut src = Transforms::default();
        while rows[at][0] == "member" {
            let r = &rows[at];
            at += 1;
            let key = hex(r[2]);
            pm.path_members.insert(road, key);
            if r[3] == "1" {
                let w: Vec<u32> = r[4..9].iter().map(|s| hex(s)).collect();
                pm.map.insert(key, RtPopMembership::from_words(&[w[0], w[1], w[2], w[3], w[4]])).unwrap_or_else(|e| panic!("{name}: {e}"));
            }
            if r[9] == "1" {
                let v: Vec<f32> = r[10..17].iter().map(|s| f32::from_bits(hex(s))).collect();
                src.0.insert(key, ([v[0], v[1], v[2]], [v[3], v[4], v[5], v[6]]));
            }
        }
        let got = &rows[at];
        assert_eq!(got[0], "got", "{name}: row layout");
        at += 1;
        let want: u32 = got[2].parse().unwrap();
        let port = pm.members_near(&src, point, lane, road, max, count).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(port, want, "{name}: the count");
        cases += 1;
        if want != 0 {
            counted += 1;
        }
    }
    (cases, counted)
}

#[test]
fn the_lane_member_test_matches_the_exe() {
    let (cases, counted) = run(include_str!("../gate_data/p20_members_near.tsv"));
    println!("P20: {cases} cases, {counted} with members counted");
    assert!(counted > 0 && cases > counted);
}
