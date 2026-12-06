//! Gate P24: the spawned units' despawn walk `FUN_00502280` ([`despawn_tick`]: `0x5020E0` over list A and 20 keys of
//! list B, the distance test `0x501F20`, the removal `0x508760` = `0x6D6430`) against the exe's bytes run in the notes
//! emulator
//! ([`p24_despawn_walk_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/population_spawner/gates/p24_despawn_walk_emu.py))
//! on `20261021_chris-jacobs-mid-mission.dmp` with the SecuROM VM (identical tables under both cpuid sets).
//!
//! Cases (68): the capture as it is; the cursor at 0, 3, 15, 16, 19, 40; no view; 60 with the eye and look-ahead
//! moved around the units, the turned flag, `[0x1175D70]` and the cursor rewritten, list A filled, keys without a
//! transform in lists A and B, the key set's values cleared or keys added. The table holds the inputs, every answer the
//! walk read (GetTransform, the set's value, the label test, the view test with its sphere) in order, and the exe's
//! delete-queue records, lists and cursor after. The port reads the same answers through [`DespawnSource`] and must
//! queue the same keys in the same order and leave the same lists and cursor.

use std::collections::{BTreeMap, VecDeque};

use mercs2_population::{despawn_tick, DespawnInputs, DespawnSource, KeySet, SpawnedUnits, SPAWNED_SLOTS};

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.strip_prefix("0x").unwrap_or(s), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn keys(s: &str) -> Vec<u32> {
    if s == "-" {
        Vec::new()
    } else {
        s.split(',').map(hex).collect()
    }
}

#[derive(Default)]
struct Case {
    name: String,
    views: usize,
    sparse: bool,
    cursor0: i32,
    cursor1: i32,
    eyes: [[f32; 3]; 3],
    look: [[f32; 3]; 3],
    turned: [u32; 3],
    a0: Vec<u32>,
    b0: Vec<u32>,
    a1: Vec<u32>,
    b1: Vec<u32>,
    miss: u32,
    count: i32,
    set: Vec<(usize, u32, u32)>,
    transforms: BTreeMap<u32, Option<[f32; 3]>>,
    values: Vec<(u32, u32)>,
    labels: BTreeMap<u32, bool>,
    views_asked: VecDeque<([u32; 4], bool)>,
    deleted: Vec<u32>,
}

fn cases() -> Vec<Case> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/p24_despawn_walk.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut out: Vec<Case> = Vec::new();
    for line in text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()) {
        let r: Vec<&str> = line.split('\t').collect();
        if r[0] == "case" {
            out.push(Case {
                name: r[1].to_string(),
                views: r[2].parse().unwrap(),
                sparse: r[3] != "0",
                cursor0: r[4].parse().unwrap(),
                cursor1: r[5].parse().unwrap(),
                ..Case::default()
            });
            continue;
        }
        let c = out.last_mut().unwrap();
        assert_eq!(r[1], c.name, "row {line:?}");
        let f = |s: &str| f32::from_bits(hex(s));
        match r[0] {
            "eye" => {
                let i: usize = r[2].parse().unwrap();
                c.eyes[i] = [f(r[3]), f(r[4]), f(r[5])];
                c.look[i] = [f(r[6]), f(r[7]), f(r[8])];
                c.turned[i] = r[9].parse().unwrap();
            }
            "la0" => c.a0 = keys(r[2]),
            "lb0" => c.b0 = keys(r[2]),
            "la1" => c.a1 = keys(r[2]),
            "lb1" => c.b1 = keys(r[2]),
            "miss" => {
                c.miss = hex(r[2]);
                c.count = r[3].parse().unwrap();
            }
            "set" => c.set.push((r[2].parse().unwrap(), hex(r[3]), hex(r[4]))),
            "tr" => {
                let ans = (r[3] != "0").then(|| [f(r[4]), f(r[5]), f(r[6])]);
                let prev = c.transforms.insert(hex(r[2]), ans);
                assert!(prev.is_none() || prev == Some(ans), "{}: two transforms of {}", c.name, r[2]);
            }
            "val" => c.values.push((hex(r[2]), hex(r[3]))),
            "lab" => {
                c.labels.insert(hex(r[2]), hex(r[3]) != 0);
            }
            "view" => c.views_asked.push_back(([hex(r[2]), hex(r[3]), hex(r[4]), hex(r[5])], r[6] != "0")),
            "del" => {
                assert_eq!(&r[3..7], ["0", "0", "0", "0"], "{}: the record's bytes", c.name);
                c.deleted.push(hex(r[2]));
            }
            other => panic!("row kind {other:?}"),
        }
    }
    out
}

/// The exe's answers, in the order it read them.
struct Answers<'a> {
    case: &'a Case,
    views: VecDeque<([u32; 4], bool)>,
    deleted: Vec<u32>,
}

impl DespawnSource for Answers<'_> {
    fn transform(&mut self, key: u32) -> Result<Option<[f32; 3]>, String> {
        self.case.transforms.get(&key).copied().ok_or_else(|| format!("the exe read no transform of 0x{key:08X}"))
    }
    fn labelled(&mut self, key: u32) -> Result<bool, String> {
        self.case.labels.get(&key).copied().ok_or_else(|| format!("the exe tested no label of 0x{key:08X}"))
    }
    fn out_of_view(&mut self, sphere: [f32; 4]) -> Result<bool, String> {
        let (s, al) = self.views.pop_front().ok_or("the exe ran no further view test")?;
        let bits = sphere.map(f32::to_bits);
        if bits != s {
            return Err(format!("the view test's sphere {bits:08X?}, the exe's {s:08X?}"));
        }
        Ok(al)
    }
    fn delete(&mut self, key: u32) -> Result<(), String> {
        self.deleted.push(key);
        Ok(())
    }
}

#[test]
fn the_despawn_walk_equals_the_exe() {
    let cases = cases();
    let mut failures = Vec::new();
    let (mut deleted, mut views, mut gone) = (0, 0, 0);
    for c in &cases {
        let mut set = KeySet::new(SPAWNED_SLOTS);
        for &(s, k, v) in &c.set {
            set.keys[s] = k;
            set.values[s] = v as usize;
        }
        set.count = c.count;
        let mut units = SpawnedUnits { a: c.a0.clone(), b: c.b0.clone(), set, miss: c.miss, cursor: c.cursor0 };
        for &(k, v) in &c.values {
            if units.value(k) != v {
                failures.push(format!("{}: the set's value of 0x{k:08X}: port 0x{:08X}, exe 0x{v:08X}", c.name, units.value(k)));
            }
        }
        let inp = DespawnInputs { views: c.views, eyes: c.eyes, look_ahead: c.look, turned: c.turned, sparse: c.sparse };
        let mut src = Answers { case: c, views: c.views_asked.clone(), deleted: Vec::new() };
        let got = match despawn_tick(&mut units, &inp, &mut src) {
            Ok(g) => g,
            Err(e) => {
                failures.push(format!("{}: {e}", c.name));
                continue;
            }
        };
        let want = (&c.deleted, &c.a1, &c.b1, c.cursor1, 0);
        let have = (&got, &units.a, &units.b, units.cursor, src.views.len());
        if want != have || got != src.deleted {
            failures.push(format!("{}: exe {want:08X?}, port {have:08X?}", c.name));
        }
        deleted += c.deleted.len();
        views += c.views_asked.len();
        gone += c.transforms.values().filter(|t| t.is_none()).count();
    }
    println!("P24: {} cases, {deleted} deletes, {views} view tests, {gone} keys without a transform", cases.len());
    assert!(failures.is_empty(), "{} of {} cases differ:\n{}", failures.len(), cases.len(), failures.join("\n"));
    assert_eq!((cases.len(), deleted, views, gone), (68, 138, 85, 13));
}
