//! Gate A1b-1: `mercs2_anim::foot_select` against the exe's `FUN_006945C0` / `FUN_00694320` run in the notes emulator
//! ([`a1b_foot_selection_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/a1b_foot_selection_emu.py))
//! on `20261021_chris-jacobs-mid-mission.dmp`.
//!
//! Tables in `gate_data/a1b/`, numbers only (floats as f32 bit patterns):
//! - `a1b_foot_facts_mid_mission.tsv`: the 149 `BoneControllerRuntime` records (46 live humans) with the values the
//!   exe reads at its branch points, and what `FUN_006945C0` did with each record run alone.
//! - `a1b_foot_selection_mid_mission.tsv`: `FUN_00694320` over all records, in five variants of the distances
//!   (the capture's, and four sets overwritten to reach the human, tie, sort-at-16 and range-edge cases).

use mercs2_anim::foot_select::{select, DistanceRecord, Outcome, RecordFacts, Tunables, DEFAULT_KEEP, DEFAULT_RANGE, FLAG_FOOT_PLACEMENT};
use std::collections::HashMap;

fn table(name: &str) -> (Vec<String>, Vec<Vec<String>>) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/a1b").join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut lines = text.lines().filter(|l| !l.starts_with('#') && !l.is_empty());
    let cols: Vec<String> = lines.next().unwrap_or_else(|| panic!("{}: no header", path.display())).split('\t').map(str::to_string).collect();
    let rows = lines
        .enumerate()
        .map(|(n, l)| {
            let v: Vec<String> = l.split('\t').map(str::to_string).collect();
            assert_eq!(v.len(), cols.len(), "{name} row {n}: {} fields for {} columns", v.len(), cols.len());
            v
        })
        .collect();
    (cols, rows)
}

fn rows(name: &str) -> Vec<HashMap<String, String>> {
    let (cols, rows) = table(name);
    rows.into_iter().map(|v| cols.iter().cloned().zip(v).collect()).collect()
}

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.strip_prefix("0x").unwrap_or(s), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn opt<T>(s: &str, f: impl FnOnce(&str) -> T) -> Option<T> {
    if s == "x" {
        None
    } else {
        Some(f(s))
    }
}

/// One facts row as the port's input; `slot` is the pool slot, which orders the records.
fn facts_of(r: &HashMap<String, String>) -> RecordFacts {
    let v696f60 = opt(&r["v696f60"], |s| s.parse::<u32>().unwrap());
    let v431270 = opt(&r["v431270"], |s| s.parse::<u32>().unwrap());
    RecordFacts {
        entity: hex(&r["key"]),
        flags: hex(&r["flags"]) as u8,
        timer: f32::from_bits(hex(&r["timer"])),
        controller_count: r["count24"].parse().unwrap(),
        claimed: r["block_a"] == "1",
        animation_state: match r["anim"].as_str() {
            "x" | "null" => None,
            n => Some(n.parse().unwrap()),
        },
        vehicle_gate: match v696f60 {
            Some(1) => Some(v431270.expect("0x6947BB reached after a non-zero 0x696F60") != 0),
            _ => None,
        },
        human_layer: opt(&r["layer"], |s| s.parse().unwrap()),
        distance: opt(&r["dist"], |s| {
            let p: Vec<&str> = s.split('/').collect();
            DistanceRecord { flags: p[0].parse().unwrap(), field_34_set: p[1] == "1", value: f32::from_bits(hex(p[2])) }
        }),
    }
}

fn facts() -> Vec<(HashMap<String, String>, RecordFacts)> {
    let rows = rows("a1b_foot_facts_mid_mission.tsv");
    let mut last = -1i64;
    rows.into_iter()
        .map(|r| {
            let slot: i64 = r["slot"].parse().unwrap();
            assert!(slot > last, "pool slots are in ascending order");
            last = slot;
            let f = facts_of(&r);
            (r, f)
        })
        .collect()
}

#[test]
fn the_tunables_are_the_exes_initial_data() {
    assert_eq!(DEFAULT_KEEP, 3);
    assert_eq!(DEFAULT_RANGE.to_bits(), 0x4270_0000);
    assert_eq!(Tunables::default(), Tunables::new(DEFAULT_KEEP, DEFAULT_RANGE).unwrap());
    assert!(Tunables::new(16, 60.0).is_err());
    assert!(Tunables::new(15, 60.0).is_ok());
}

#[test]
fn every_record_is_judged_as_the_exe_judges_it() {
    let fs = facts();
    assert_eq!(fs.len(), 149);
    assert_eq!(fs.iter().filter(|(r, _)| r["human"] == "1").count(), 46);
    let t = Tunables::default();
    let (mut early, mut listed) = (0, 0);
    for (r, f) in &fs {
        let want = if r["early"] == "1" {
            Outcome::Early
        } else if r["appended"] == "1" {
            Outcome::Candidate(f32::from_bits(hex(&r["key_bits"])))
        } else {
            Outcome::Unlisted
        };
        assert_eq!(f.outcome(&t), want, "{r:?}");
        early += (want == Outcome::Early) as usize;
        listed += matches!(want, Outcome::Candidate(_)) as usize;
    }
    // The exe's own paths this table must reach: the early exit, listed records, a listed live human.
    assert!(early > 0, "no record leaves through 0x6947C6");
    assert!(listed > 0, "no record is listed");
    assert!(fs.iter().any(|(r, _)| r["human"] == "1" && r["appended"] == "1"), "no live human is listed");
}

#[test]
fn the_selection_equals_the_exe_in_every_variant() {
    let fs = facts();
    let t = Tunables::default();
    let sel = rows("a1b_foot_selection_mid_mission.tsv");
    let mut variants: Vec<String> = Vec::new();
    for r in &sel {
        if !variants.contains(&r["variant"]) {
            variants.push(r["variant"].clone());
        }
    }
    assert_eq!(variants, ["capture", "humans_near", "ties", "rolling", "range_edge"]);
    let human: HashMap<u32, bool> = fs.iter().map(|(r, f)| (f.entity, r["human"] == "1")).collect();
    for v in &variants {
        let rows: Vec<&HashMap<String, String>> = sel.iter().filter(|r| &r["variant"] == v).collect();
        let overrides: HashMap<u32, u32> = rows.iter().filter_map(|r| opt(&r["dist"], hex).map(|b| (hex(&r["key"]), b))).collect();
        let records: Vec<RecordFacts> = fs
            .iter()
            .map(|(_, f)| {
                let mut f = *f;
                if let Some(bits) = overrides.get(&f.entity) {
                    f.distance.as_mut().unwrap_or_else(|| panic!("{v}: 0x{:08X} has no distance record to overwrite", f.entity)).value = f32::from_bits(*bits);
                }
                f
            })
            .collect();
        let got = select(&records, &t);
        // The exe's list: entries the table names by position, and its length.
        let count: usize = rows[0]["count"].parse().unwrap();
        assert_eq!(got.list().len(), count, "{v}: list length");
        for r in &rows {
            let key = hex(&r["key"]);
            match opt(&r["list_pos"], |s| s.parse::<usize>().unwrap()) {
                Some(p) => {
                    let (e, k) = got.list()[p];
                    assert_eq!((e, k.to_bits()), (key, hex(&r["list_key"])), "{v}: list position {p}");
                }
                None => assert!(!got.list().iter().any(|(e, _)| *e == key), "{v}: 0x{key:08X} is not in the exe's list"),
            }
            let selected = got.selected().iter().any(|(e, _)| *e == key);
            assert_eq!(selected, r["bit2"] == "1", "{v}: bit {:#x} of 0x{key:08X}", FLAG_FOOT_PLACEMENT);
        }
        // Every record of the exe's list has a row, and exactly the selected ones carry the bit.
        assert_eq!(rows.iter().filter(|r| opt(&r["list_pos"], |_| ()).is_some()).count(), count, "{v}: listed records");
        assert_eq!(got.selected().len(), rows.iter().filter(|r| r["bit2"] == "1").count(), "{v}: selected count");
        let humans_selected = got.selected().iter().filter(|(e, _)| human[e]).count();
        match v.as_str() {
            "capture" => assert_eq!(humans_selected, 0, "no live human is among the capture's nearest three"),
            "humans_near" => assert!(humans_selected > 0, "the variant puts live humans nearest"),
            _ => {}
        }
    }
}

#[test]
fn no_live_human_is_among_the_captures_nearest_three() {
    let fs = facts();
    let t = Tunables::default();
    let records: Vec<RecordFacts> = fs.iter().map(|(_, f)| *f).collect();
    let human: HashMap<u32, bool> = fs.iter().map(|(r, f)| (f.entity, r["human"] == "1")).collect();
    let captured = select(&records, &t);
    assert!(captured.selected().iter().all(|(e, _)| !human[e]), "no live human is among the capture's nearest three");
}
