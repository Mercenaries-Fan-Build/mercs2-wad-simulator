//! Gate P4: [`PopulationLists`] (the population-list acquire `FUN_004E90E0` with the list table `FUN_004E8510`, the
//! unit acquire `0x2476D90` and the start `0x4E8050` -> inline `0x4EA620` / long `0x247BFB0`, and the release
//! `0x248BD20` with the stop `0x2468EF0`, the unit release `0x6D5350` and the unload `0x4E80E0`) against the exe's bytes
//! run in the notes emulator
//! ([`p4_population_lists_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/population_spawner/gates/p4_population_lists_emu.py))
//! on `20261103_new-game-first-mission-start.dmp` (empty tables: the new-game boot's build-from-empty path) and
//! `20261021_chris-jacobs-mid-mission.dmp` (30 lists, 3 loaded, 39 units).
//!
//! Cases: a life of thirty acquires and releases (inline and long lists, byte-1 holds, a byte-0 release of a held-only
//! list, the two pairs of keys that share a loaded-set home slot, key 0, a key with no list, releases of keys not
//! loaded) under three asset-readiness answers (all, none, even unit keys) on the new game and on mid-mission; the
//! mid-mission lists released and re-acquired; the inline threshold's sides (four units inline, five and six long);
//! the 64-list, 256-list and 128-unit caps (the last reading through a null unit record, the exe's crash, at
//! `0x4EA67C` and `0x247C093`); negative weights poked into captured lists (no captured list has one): a long list
//! from index 1, an inline one from index 2, and an inline one from index 6 of ten whose status bytes run past the
//! record (`0x4EA693`).
//!
//! The table (`gate_data/p4_population_lists.tsv`, numbers only) holds each case's state before step 0 and every row
//! that changed after each step: the list table, the runtime lists, the loaded-list set, its records and array, the
//! unit table and its records; and each step's asset calls in order. Every word is compared after every step, except
//! the record bytes `+0x2C..+0x2F` nothing wrote (allocator memory) and the pointer words. List order is not gated
//! here: the emulator sorts with the port's sort (its body runs in the SecuROM VM), gated against the captures'
//! runtime lists in `mercs2_probe`.
//!
//! The driver table (`gate_data/p4_list_driver.tsv`) gates [`PopulationLists::tick`], the per-frame driver
//! `FUN_004E9030` (`0x4EA260` per loaded list, the turn unload `0x248D330` and load `0x4E5500`, the game-LCG draw at
//! `0x4EA400`), on both captures: 200 frames of an inline, a long and a held-only list with readiness that changes
//! by frame, a release and re-acquire mid-run; 300 frames of `dt` 0.5 / 1 / NaN / −1 / ∞ / one ulp either side of
//! 0.2 / a subnormal / ±0 / a signalling NaN / −∞; the three turns with the draw landing on each working-set member
//! and on the first unit (the walks wrap both ways), the count at `i32::MAX`, NaN, −∞ and just-below-1 progress; the
//! mid-mission capture's own long lists as captured (30 frames at 1/30 s) and turned; negative weights (a long list
//! from index 1; an inline one from index 2, whose units below the first get status 3). The game LCG `[0xDFCBAC]` is
//! compared after every step, the readiness answers replayed in the exe's order.

use std::collections::{BTreeMap, HashMap, VecDeque};

use mercs2_core::random::Lcg;
use mercs2_formats::unit_list::{RuntimeUnitList, UnitListEntry};
use mercs2_population::lists::{ListRecord, PopulationLists, UnitAssets, UnitRecord};

fn table(name: &str) -> Vec<Vec<String>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data").join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(|l| l.split('\t').map(str::to_string).collect()).collect()
}

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.strip_prefix("0x").unwrap_or(s), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn dec(s: &str) -> i32 {
    s.parse().unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn pairs(s: &str) -> Vec<(u32, i32)> {
    if s == "-" {
        return Vec::new();
    }
    s.split(',')
        .map(|p| {
            let (u, w) = p.split_once(':').unwrap_or_else(|| panic!("{p:?}"));
            (hex(u), dec(w))
        })
        .collect()
}

/// The asset side replayed: each unit's bundle answer and readiness answer as the exe got them; every call logged.
/// The driver table's readiness changes by frame: there the answers come from the step's own rows, in order.
struct Assets {
    bundle: HashMap<u32, bool>,
    ready: HashMap<u32, bool>,
    queue: Option<VecDeque<(u32, bool)>>,
    log: Vec<Vec<String>>,
}

impl UnitAssets for Assets {
    fn has_bundle(&mut self, unit: u32) -> Result<bool, String> {
        let b = *self.bundle.get(&unit).unwrap_or_else(|| panic!("no bundle answer for 0x{unit:08X}"));
        self.log.push(vec!["bundle".into(), format!("0x{unit:08X}"), (b as u8).to_string()]);
        Ok(b)
    }
    fn request(&mut self, unit: u32) -> Result<(), String> {
        self.log.push(vec!["request".into(), format!("0x{unit:08X}")]);
        Ok(())
    }
    fn release(&mut self, unit: u32) -> Result<(), String> {
        self.log.push(vec!["release".into(), format!("0x{unit:08X}")]);
        Ok(())
    }
    fn ready(&mut self, unit: u32) -> Result<bool, String> {
        let r = match &mut self.queue {
            Some(q) => {
                let (u, r) = q.pop_front().unwrap_or_else(|| panic!("a ready call for 0x{unit:08X} the exe did not make"));
                assert_eq!(u, unit, "ready asked for 0x{unit:08X} where the exe asked for 0x{u:08X}");
                r
            }
            None => *self.ready.get(&unit).unwrap_or_else(|| panic!("no ready answer for 0x{unit:08X}")),
        };
        self.log.push(vec!["ready".into(), format!("0x{unit:08X}"), (r as u8).to_string()]);
        Ok(r)
    }
}

/// The exe's state as the rows last gave it.
#[derive(Default)]
struct Expect {
    rows: HashMap<String, Vec<String>>,
    lists: HashMap<u32, Vec<String>>,
    lrec: HashMap<u32, Vec<String>>,
    urec: HashMap<u32, Vec<String>>,
}

impl Expect {
    fn apply(&mut self, r: &[String]) {
        let v = r[3..].to_vec();
        match r[0].as_str() {
            "list" => drop(self.lists.insert(hex(&v[0]), v)),
            "lrec" => drop(self.lrec.insert(hex(&v[0]), v)),
            "urec" => drop(self.urec.insert(hex(&v[0]), v)),
            k => drop(self.rows.insert(k.to_string(), v)),
        }
    }

    fn row(&self, k: &str) -> &[String] {
        self.rows.get(k).unwrap_or_else(|| panic!("no {k} row"))
    }

    fn keys(&self, k: &str) -> Vec<u32> {
        let r = self.row(k);
        let skip = if k == "ltab" { 2 } else { 1 };
        r[skip..].iter().map(|s| hex(s)).collect()
    }
}

fn record_from(v: &[String]) -> ListRecord {
    let w: Vec<u32> = v[1..11].iter().map(|s| hex(s)).collect();
    let mut tail = [None; 8];
    for (i, b) in v[11..19].iter().enumerate() {
        if b != "??" {
            tail[i] = Some(u8::from_str_radix(b, 16).unwrap());
        }
    }
    let status = (v[19] != "-").then(|| (0..v[19].len() / 2).map(|i| u8::from_str_radix(&v[19][2 * i..2 * i + 2], 16).unwrap()).collect());
    ListRecord {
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
        status,
    }
}

/// The port's state from the exe's state before step 0.
fn import(x: &Expect) -> PopulationLists {
    let mut p = PopulationLists::default();
    let lt = x.row("ltab");
    p.table.slots.count = dec(&lt[0]);
    let built = dec(&lt[1]) as usize;
    p.table.lists = vec![(0, RuntimeUnitList { units: Vec::new(), weights: Vec::new(), total: 0 }); built];
    for v in x.lists.values() {
        let (key, idx) = (hex(&v[0]), dec(&v[1]) as usize);
        let e = pairs(&v[4]);
        p.table.lists[idx] = (key, RuntimeUnitList { units: e.iter().map(|x| x.0).collect(), weights: e.iter().map(|x| x.1).collect(), total: dec(&v[3]) as u32 });
    }
    for (s, k) in x.keys("ltab").into_iter().enumerate() {
        p.table.slots.keys[s] = k;
        if k != 0 {
            p.table.slots.values[s] = p.table.lists.iter().position(|l| l.0 == k).unwrap();
        }
    }
    p.loaded.count = dec(&x.row("lset")[0]);
    for (s, k) in x.keys("lset").into_iter().enumerate() {
        p.loaded.keys[s] = k;
        if k != 0 {
            p.records.push(Some(record_from(&x.lrec[&k])));
            p.loaded.values[s] = p.records.len() - 1;
        }
    }
    let ord = x.row("order");
    if ord[1] != "-" {
        p.order = ord[1].split(',').map(|k| p.loaded.get(hex(k)).unwrap()).collect();
    }
    p.units.count = dec(&x.row("uset")[0]);
    for (s, k) in x.keys("uset").into_iter().enumerate() {
        p.units.keys[s] = k;
        if k != 0 {
            let v = &x.urec[&k];
            p.unit_records.push(Some(UnitRecord { lists: dec(&v[1]), loads: dec(&v[2]), key: k, bundle: v[3] == "1" }));
            p.units.values[s] = p.unit_records.len() - 1;
        }
    }
    p
}

fn compare(name: &str, k: &str, p: &PopulationLists, x: &Expect) {
    let at = format!("{name} after {k}");
    let lt = x.row("ltab");
    assert_eq!(p.table.slots.count, dec(&lt[0]), "{at}: list count");
    assert_eq!(p.table.lists.len(), dec(&lt[1]) as usize, "{at}: lists built");
    assert_eq!(p.table.slots.keys, x.keys("ltab"), "{at}: list keys");
    for &key in p.table.slots.keys.iter().filter(|&&k| k != 0) {
        let v = &x.lists[&key];
        let idx = p.table.slots.get(key).unwrap();
        let l = p.table.list(idx);
        assert_eq!(idx, dec(&v[1]) as usize, "{at}: list 0x{key:08X} index");
        assert_eq!(l.units.len(), dec(&v[2]) as usize, "{at}: list 0x{key:08X} n");
        assert_eq!(l.total, dec(&v[3]) as u32, "{at}: list 0x{key:08X} total");
        let e: Vec<(u32, i32)> = l.units.iter().copied().zip(l.weights.iter().copied()).collect();
        assert_eq!(e, pairs(&v[4]), "{at}: list 0x{key:08X} units");
    }
    assert_eq!(p.loaded.count, dec(&x.row("lset")[0]), "{at}: loaded count");
    assert_eq!(p.loaded.keys, x.keys("lset"), "{at}: loaded keys");
    let ord = x.row("order");
    assert_eq!(p.order.len() as i32, dec(&ord[0]), "{at}: array count");
    let keys: Vec<String> = p.order.iter().map(|&i| format!("0x{:08X}", p.records[i].as_ref().unwrap().key)).collect();
    assert_eq!(if keys.is_empty() { "-".to_string() } else { keys.join(",") }, ord[1], "{at}: array");
    for &key in p.loaded.keys.iter().filter(|&&k| k != 0) {
        let got = p.record(key).unwrap();
        let want = record_from(&x.lrec[&key]);
        let gw = got.words();
        let ww = want.words();
        for i in 0..10 {
            assert_eq!(gw[i], ww[i], "{at}: record 0x{key:08X} word {i}");
        }
        for i in 0..8 {
            match (got.tail[i], want.tail[i]) {
                (Some(g), Some(w)) => assert_eq!(g, w, "{at}: record 0x{key:08X} byte +0x{:X}", 0x28 + i),
                (Some(_), None) => panic!("{at}: record 0x{key:08X} byte +0x{:X}: the port has a byte where the exe has a pointer", 0x28 + i),
                (None, None) => {}
                // a byte nothing wrote: the exe's allocator memory
                (None, Some(_)) => assert!(i >= 4, "{at}: record 0x{key:08X} byte +0x{:X} unknown", 0x28 + i),
            }
        }
        assert_eq!(got.status, want.status, "{at}: record 0x{key:08X} status");
    }
    assert_eq!(p.units.count, dec(&x.row("uset")[0]), "{at}: unit count");
    assert_eq!(p.units.keys, x.keys("uset"), "{at}: unit keys");
    for &key in p.units.keys.iter().filter(|&&k| k != 0) {
        let u = p.unit(key).unwrap();
        let v = &x.urec[&key];
        assert_eq!((u.lists, u.loads, u.key, u.bundle), (dec(&v[1]), dec(&v[2]), key, v[3] == "1"), "{at}: unit 0x{key:08X}");
    }
}

/// Every case of one table: (cases, steps run, crashes, asset calls, frames).
fn run(file: &str, driver: bool) -> (usize, usize, usize, usize, usize) {
    let rows = table(file);
    let mut cases: Vec<(String, Vec<Vec<String>>)> = Vec::new();
    for r in rows {
        if r[0] == "case" {
            cases.push((r[1].clone(), Vec::new()));
        } else {
            cases.last_mut().expect("a row before any case").1.push(r);
        }
    }
    let (mut steps_run, mut ops_seen, mut crashes, mut frames) = (0, 0, 0, 0);
    for (name, rows) in &cases {
        // the data and the asset answers the case uses (pure functions of the key)
        let mut entries: BTreeMap<u32, Vec<UnitListEntry>> = BTreeMap::new();
        let mut assets = Assets { bundle: HashMap::new(), ready: HashMap::new(), queue: None, log: Vec::new() };
        for r in rows {
            match r[0].as_str() {
                "entries" => drop(entries.insert(hex(&r[2]), pairs(&r[3]).into_iter().map(|(unit, weight)| UnitListEntry { unit, weight }).collect())),
                "op" if r[4] == "bundle" => drop(assets.bundle.insert(hex(&r[5]), r[6] == "1")),
                "op" if r[4] == "ready" && !driver => {
                    let prev = assets.ready.insert(hex(&r[5]), r[6] == "1");
                    assert!(prev.is_none() || prev == Some(r[6] == "1"), "{name}: two ready answers for {}", r[5]);
                }
                _ => {}
            }
        }
        let mut x = Expect::default();
        for r in rows.iter().filter(|r| r.len() > 2 && r[2] == "in") {
            x.apply(r);
        }
        let mut p = import(&x);
        let mut rng = Lcg::new(if driver { hex(&x.row("lcg")[0]) } else { 0 });
        compare(name, "in", &p, &x);
        let mut i = 0;
        while i < rows.len() {
            let r = &rows[i];
            i += 1;
            if r[0] != "step" {
                continue;
            }
            let k = r[2].clone();
            let mut want_ops = Vec::new();
            let mut out = None;
            let mut j = i;
            while j < rows.len() && rows[j][0] != "step" {
                let q = &rows[j];
                match q[0].as_str() {
                    "op" if q[2] == k => want_ops.push(q[4..].to_vec()),
                    "out" if q[2] == k => out = Some(q[3..].to_vec()),
                    _ => {}
                }
                j += 1;
            }
            if driver {
                assets.queue = Some(want_ops.iter().filter(|o| o[0] == "ready").map(|o| (hex(&o[1]), o[2] == "1")).collect());
            }
            assets.log.clear();
            let key = hex(&r[4]);
            let res = match r[3].as_str() {
                "acq" => p.acquire(key, r[5] == "1", &entries, &mut assets),
                "rel" => p.release(key, r[5] == "1", &entries, &mut assets),
                "tick" => {
                    frames += 1;
                    p.tick(f32::from_bits(key), &entries, &mut assets, &mut rng)
                }
                "ticks" => {
                    p.records[p.loaded.get(key).expect("a loaded list")].as_mut().unwrap().ticks = dec(&r[5]);
                    Ok(())
                }
                "prog" => {
                    p.records[p.loaded.get(key).expect("a loaded list")].as_mut().unwrap().progress = f32::from_bits(hex(&r[5]));
                    Ok(())
                }
                "lcg" => {
                    rng.state = key;
                    Ok(())
                }
                s => panic!("{name} step {k}: step kind {s:?}"),
            };
            steps_run += 1;
            while i < j {
                let q = &rows[i];
                if q.len() > 2 && q[2] == k && !matches!(q[0].as_str(), "entries" | "op" | "out") {
                    x.apply(q);
                }
                i += 1;
            }
            ops_seen += want_ops.len();
            assert_eq!(assets.log, want_ops, "{name} step {k}: asset calls");
            let out = out.unwrap_or_else(|| panic!("{name} step {k}: no out row"));
            if out[0] == "crash" {
                let err = res.expect_err(&format!("{name} step {k}: the exe crashed at {}", out[1]));
                let at = err.split(':').next().unwrap();
                assert_eq!(hex(at), hex(&out[1]), "{name} step {k}: {err}");
                crashes += 1;
                break;
            }
            res.unwrap_or_else(|e| panic!("{name} step {k}: {e}"));
            compare(name, &k, &p, &x);
            if driver {
                assert_eq!(format!("0x{:08X}", rng.state), x.row("lcg")[0], "{name} after {k}: LCG 0xDFCBAC");
            }
        }
    }
    (cases.len(), steps_run, crashes, ops_seen, frames)
}

#[test]
fn population_lists_match_the_exe() {
    let (cases, steps, crashes, ops, frames) = run("p4_population_lists.tsv", false);
    assert_eq!((cases, steps, crashes, frames), (13, 165, 3, 0), "cases, steps run, crashes, frames");
    assert!(ops > 600, "only {ops} asset calls");
}

#[test]
fn the_list_driver_matches_the_exe() {
    let (cases, steps, crashes, ops, frames) = run("p4_list_driver.tsv", true);
    assert_eq!((cases, steps, crashes, frames), (7, 707, 0, 608), "cases, steps run, crashes, frames");
    assert!(ops > 3000, "only {ops} asset calls");
}
