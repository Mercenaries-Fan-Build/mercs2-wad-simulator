//! Gate P15: the component map's remove `FUN_0064A0D0` (= `0x621C40`, after the callers' probe `FUN_0064A090`;
//! [`ComponentMap::remove`]) and the insert `FUN_0064A600` with its grow ([`ComponentMap::insert`]) on the
//! `RtPopMembership` map `0x17BFA80` (0x14-byte rows) and the `RtRoadIntersection` map `0x17BFE40` ([`RoadArms`]
//! rows), against the exe's own bytes run on both captures.
//!
//! The table `gate_data/p15_component_map.tsv` is written by the notes repo's
//! `docs/reverse_engineer/population_spawner/gates/p15_component_map_emu.py` (its docstring has the row layout): every
//! held key of the membership map and every fourth of the junction map removed from the capture's state, keys the maps
//! lack, and on the membership map a sequence of synthetic inserts (runs that wrap past the last slot) through the
//! grow, then removals of half of them, of two captured keys and of one key twice. Compared after every operation:
//! whether the key was removed or added, the count, the slots, the changes word, and every slot whose key, or whose
//! row under a held key, changed (every slot after a grow).

use std::collections::BTreeMap;

use mercs2_population::regions::{ComponentMap, RoadArms, NO_KEY, ROAD_ARMS_WORDS};

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn dec(s: &str) -> usize {
    s.parse().unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn table() -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/p15_component_map.tsv");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// A map's row type as words.
trait Words: Copy + Default + PartialEq {
    fn words(&self) -> Vec<u32>;
    fn of(w: &[u32]) -> Self;
}

impl Words for [u32; 5] {
    fn words(&self) -> Vec<u32> {
        self.to_vec()
    }
    fn of(w: &[u32]) -> Self {
        w.try_into().unwrap_or_else(|_| panic!("a membership row has 5 words, not {}", w.len()))
    }
}

impl Words for RoadArms {
    fn words(&self) -> Vec<u32> {
        RoadArms::words(self).to_vec()
    }
    fn of(w: &[u32]) -> Self {
        let w: [u32; ROAD_ARMS_WORDS] = w.try_into().unwrap_or_else(|_| panic!("an arms row has 49 words, not {}", w.len()));
        RoadArms::from_words(&w)
    }
}

/// One operation of a case and what the exe left after it.
#[derive(Default)]
struct Op {
    op: String,
    key: u32,
    hit: bool,
    after: [usize; 3],
    row: Vec<u32>,
    diff: BTreeMap<usize, (u32, Vec<u32>)>,
}

/// A held slot as the capture holds it: slot, key, row words.
type Held = (usize, u32, Vec<u32>);

struct MapCase {
    /// The `map` row's fields after its name, and the held slots.
    base: (Vec<String>, Vec<Held>),
    cases: Vec<(String, Vec<Op>)>,
}

fn state<V: Words>(m: &ComponentMap<V>) -> Vec<(u32, Option<Vec<u32>>)> {
    m.keys.iter().zip(&m.rows).map(|(&k, r)| (k, (k != NO_KEY).then(|| r.words()))).collect()
}

fn run<V: Words>(name: &str, mc: &MapCase) -> (usize, usize) {
    let (hdr, held) = &mc.base;
    let slots = dec(&hdr[0]);
    let mut base: ComponentMap<V> = ComponentMap {
        keys: vec![NO_KEY; slots],
        multiplier: hex(&hdr[5]),
        flags: hex(&hdr[6]),
        rows: vec![V::default(); slots],
        count: dec(&hdr[1]),
        changes: dec(&hdr[2]) as u32,
        page: dec(&hdr[3]),
        initial: dec(&hdr[4]),
        revision: dec(&hdr[8]) as u32,
    };
    for (s, k, w) in held {
        base.keys[*s] = *k;
        base.rows[*s] = V::of(w);
    }
    let mut ops = 0;
    for (case, list) in &mc.cases {
        let mut m = base.clone();
        for (i, op) in list.iter().enumerate() {
            let before = state(&m);
            let hit = match op.op.as_str() {
                "rm" => m.remove(op.key),
                "ins" => m.insert(op.key, V::of(&op.row)),
                o => panic!("{name} {case}: op {o}"),
            }
            .unwrap_or_else(|e| panic!("{name} {case} op {i}: {e}"));
            assert_eq!(hit, op.hit, "{name} {case} op {i} {} 0x{:08X}: removed / added", op.op, op.key);
            assert_eq!([m.count, m.keys.len(), m.changes as usize], op.after, "{name} {case} op {i}: count, slots, changes");
            let after = state(&m);
            let grown = after.len() != before.len();
            let got: BTreeMap<usize, (u32, Vec<u32>)> = after
                .iter()
                .enumerate()
                .filter(|&(s, v)| grown || before.get(s) != Some(v))
                .map(|(s, (k, w))| (s, (*k, w.clone().unwrap_or_default())))
                .collect();
            assert_eq!(got, op.diff, "{name} {case} op {i} {} 0x{:08X}: the changed slots", op.op, op.key);
            ops += 1;
        }
    }
    (mc.cases.len(), ops)
}

#[test]
fn the_component_map_remove_and_insert_match_the_exe() {
    let text = table();
    let mut maps: BTreeMap<(String, String), MapCase> = BTreeMap::new();
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split('\t').collect();
        if f[0] == "cap" {
            continue;
        }
        let key = (f[1].to_string(), f[2].to_string());
        if f[0] == "map" {
            let hdr = f[3..].iter().map(|s| s.to_string()).collect();
            maps.insert(key, MapCase { base: (hdr, Vec::new()), cases: Vec::new() });
            continue;
        }
        let mc = maps.get_mut(&key).unwrap_or_else(|| panic!("{line}: no map row before it"));
        match f[0] {
            "held" => {
                let w = f[5..].iter().map(|s| hex(s)).collect();
                mc.base.1.push((dec(f[3]), hex(f[4]), w));
            }
            "case" => mc.cases.push((f[3].to_string(), Vec::new())),
            "op" | "row" | "diff" => {
                let c = mc.cases.last_mut().expect("a case row first");
                assert_eq!(c.0, f[3], "{line}: rows of another case");
                let i = dec(f[4]);
                if f[0] == "op" {
                    assert_eq!(i, c.1.len(), "{line}: op order");
                    c.1.push(Op {
                        op: f[5].to_string(),
                        key: hex(f[6]),
                        hit: f[7] == "1",
                        after: [dec(f[8]), dec(f[9]), dec(f[10])],
                        ..Op::default()
                    });
                    continue;
                }
                let op = c.1.get_mut(i).unwrap_or_else(|| panic!("{line}: no op {i}"));
                if f[0] == "row" {
                    op.row = f[5..].iter().map(|s| hex(s)).collect();
                } else {
                    op.diff.insert(dec(f[5]), (hex(f[6]), f[7..].iter().map(|s| hex(s)).collect()));
                }
            }
            r => panic!("unknown row {r}"),
        }
    }
    let mut seen = Vec::new();
    for ((cap, name), mc) in &maps {
        let n = match name.as_str() {
            "pop" => run::<[u32; 5]>(&format!("{cap} {name}"), mc),
            "rti" => run::<RoadArms>(&format!("{cap} {name}"), mc),
            other => panic!("map {other}"),
        };
        println!("P15 {cap} {name}: {} held, {} cases, {} operations", mc.base.1.len(), n.0, n.1);
        seen.push((cap.clone(), name.clone(), n.1));
    }
    assert_eq!(seen.len(), 4, "both captures, both maps: {seen:?}");
    assert!(seen.iter().all(|s| s.2 > 0), "every map ran operations: {seen:?}");
}

#[test]
fn a_removed_key_leaves_its_run_findable() {
    // Slots 4, multiplier 1: keys 1, 5, 9 all start at slot 1 and sit in 1, 2, 3; removing 1 places 5 and 9 back from
    // slot 1 (0x64A160), so both stay findable.
    let mut m: ComponentMap<[u32; 5]> =
        ComponentMap { keys: vec![NO_KEY; 4], multiplier: 1, rows: vec![[0; 5]; 4], ..ComponentMap::new() };
    for k in [1u32, 5, 9] {
        assert_eq!(m.insert(k, [k; 5]), Ok(true));
    }
    assert_eq!(m.keys, vec![NO_KEY, 1, 5, 9]);
    assert_eq!(m.remove(1), Ok(true));
    assert_eq!((m.rows[1], m.rows[2]), ([5; 5], [9; 5]));
    assert_eq!(m.keys, vec![NO_KEY, 5, 9, NO_KEY]);
    assert_eq!(m.count, 2);
    assert_eq!(m.remove(1), Ok(false));
}
