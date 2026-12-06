//! Gate P22: the spawn's unit draw `FUN_004E86E0` → `0x4EA100` → `[0x245F34C]` = `FUN_006C6C40`
//! ([`PopulationLists::draw`]) against the exe's bytes run in the notes emulator
//! ([`p22_draw_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/population_spawner/gates/p22_draw_emu.py))
//! on `20261021_chris-jacobs-mid-mission.dmp` with the SecuROM VM (the LCG increment helper `0x1A53CE0`; identical
//! tables under both cpuid sets).
//!
//! Cases (262): each of the capture's 30 runtime lists with LCG states (the three loaded ones draw, the others have no
//! record); each loaded list with its state set to 0..3, its status bytes rewritten, its weights rewritten (0,
//! negative, large, mixed) and its first index past its count; key 0. The table holds each case's record, status bytes
//! and runtime list as the exe read them, the LCG before, and the exe's answer and LCG after.
//!
//! A long list forced into state 2 makes the exe read its inline status bytes past the 0x30-byte record (`0x6C6CB0`
//! with `ebp` = record + 0x28): the port stops there with an error, as it does for the list driver (`0x4EA2CB`).

use std::collections::BTreeMap;

use mercs2_core::random::Lcg;
use mercs2_formats::unit_list::RuntimeUnitList;
use mercs2_population::lists::{KeySet, ListRecord, ListTable, PopulationLists, LIST_SLOTS, LOADED_SLOTS};

fn table() -> Vec<Vec<String>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/p22_draw.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(|l| l.split('\t').map(str::to_string).collect()).collect()
}

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.strip_prefix("0x").unwrap_or(s), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

struct Case {
    name: String,
    key: u32,
    lcg: u32,
    eax: u32,
    lcg_after: u32,
    rec: Option<[u32; 12]>,
    stat: Option<Vec<u8>>,
    list: Option<Vec<(u32, i32)>>,
}

fn cases() -> Vec<Case> {
    let mut out: Vec<Case> = Vec::new();
    for r in table() {
        match r[0].as_str() {
            "case" => out.push(Case {
                name: r[1].clone(),
                key: hex(&r[2]),
                lcg: hex(&r[3]),
                eax: hex(&r[4]),
                lcg_after: hex(&r[5]),
                rec: None,
                stat: None,
                list: None,
            }),
            "rec" => out.last_mut().unwrap().rec = (r[2] != "-").then(|| std::array::from_fn(|j| hex(&r[2 + j]))),
            "stat" => out.last_mut().unwrap().stat = (r[2] != "-").then(|| r[2..].iter().map(|b| b.parse().unwrap()).collect()),
            "list" => {
                out.last_mut().unwrap().list = (r[2] != "-").then(|| {
                    r[2].split(',')
                        .map(|p| {
                            let (u, w) = p.split_once(':').unwrap();
                            (hex(u), w.parse().unwrap())
                        })
                        .collect()
                })
            }
            other => panic!("unknown row kind {other:?}"),
        }
    }
    out
}

/// The lists as the exe read them for one case: the runtime list in the table, the record in the loaded set.
fn lists(c: &Case) -> PopulationLists {
    let mut p = PopulationLists::default();
    if let Some(l) = &c.list {
        let units: Vec<u32> = l.iter().map(|x| x.0).collect();
        let weights: Vec<i32> = l.iter().map(|x| x.1).collect();
        let total = weights.iter().map(|&w| w.max(1) as u32).sum();
        let mut slots = KeySet::new(LIST_SLOTS);
        slots.insert(c.key, 0, "gate").unwrap();
        p.table = ListTable { slots, lists: vec![(c.key, RuntimeUnitList { units, weights, total })] };
    }
    if let Some(w) = c.rec {
        let tail: [Option<u8>; 8] = std::array::from_fn(|i| Some(w[10 + i / 4].to_le_bytes()[i % 4]));
        let rec = ListRecord {
            inline: w[0],
            state: w[1],
            ticks: w[2] as i32,
            progress: f32::from_bits(w[3]),
            key: w[4],
            starts: w[5] as i32,
            holds: w[6] as i32,
            units: w[7] as i32,
            first: w[8] as i32,
            count: w[9] as i32,
            tail,
            status: if w[1] == 2 { None } else { c.stat.clone() },
        };
        let mut loaded = KeySet::new(LOADED_SLOTS);
        loaded.insert(c.key, 0, "gate").unwrap();
        p.loaded = loaded;
        p.records = vec![Some(rec)];
        p.order = vec![0];
    }
    p
}

#[test]
fn the_draw_matches_the_exe() {
    let all = cases();
    let (mut drawn, mut none, mut overrun) = (0, 0, 0);
    for c in &all {
        let mut p = lists(c);
        let mut rng = Lcg::new(c.lcg);
        let got = p.draw(c.key, &BTreeMap::new(), &mut rng);
        let inline_past = c.rec.is_some_and(|w| w[1] == 2 && (w[8] as i32..w[7] as i32).any(|i| i >= 8));
        match got {
            Err(e) => {
                assert!(inline_past && e.contains("past its 0x30-byte record"), "{}: {e}", c.name);
                overrun += 1;
            }
            Ok(unit) => {
                assert!(!inline_past || unit != 0 || c.eax == 0, "{}: the port read past the record without an error", c.name);
                assert_eq!(unit, c.eax, "{}: the unit", c.name);
                assert_eq!(rng.state, c.lcg_after, "{}: the LCG after", c.name);
                if unit != 0 {
                    drawn += 1;
                } else {
                    none += 1;
                }
            }
        }
    }
    assert_eq!(all.len(), 262);
    assert!(drawn >= 100 && none >= 50 && overrun >= 1, "drawn {drawn}, none {none}, overrun {overrun}");
}
