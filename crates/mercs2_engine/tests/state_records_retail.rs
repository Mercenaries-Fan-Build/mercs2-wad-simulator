//! Gate G32: the HumanStateTable's state records parsed from the shipped table
//! ([`mercs2_player::state_table::HumanStateTable::parse`], the AINF handler `0x0068C770`) against the records the game
//! built, read from the hero's table in the captures `20261021_chris-jacobs-mid-mission` (MM) and
//! `20261103_new-game-first-mission-start` (NG): `gate_data/weapons/g32_state_records.tsv`, extracted by the weapons
//! notes' `gates/gen_g32_state_records.py`. Every stance and action, in the chunks' order, with its name, transition
//! count, the six flag bytes `+0x1C`..`+0x21` and the ragdoll hash `+0x24`; the hero's current records; each holder's
//! pointer array sorted by name hash. Negative controls: each wrong reading of the handler the gate must refuse.
//!
//! Game-gated: built by the `retail` feature, reads the `vz.wad` named by the repo-root `.mercs2-local.toml`, and fails
//! when it is absent.

use mercs2_engine::asset::AssetSource;
use mercs2_formats::unit_bundle::human_animation_system_records;
use mercs2_formats::worldentity::{WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH};
use mercs2_player::state_table::{ActionRecord, HsmRecords, HumanStateTable, RecordAt, TYPE_HUMAN_STATE_TABLE};

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s}: {e}"))
}

/// One captured action row.
struct Row {
    capture: String,
    stance_index: usize,
    stance_pos: usize,
    stance: u32,
    action_index: usize,
    action_pos: usize,
    action: u32,
    trns: u16,
    bytes: [u8; 6],
    ragdoll: u32,
}

/// A `# hero` row: the capture, the human's stance and action, the stance and action records' indices.
type Hero = (String, u32, u32, usize, usize);

/// One record as the gate compares it: `(stance, stance pos, action, action pos, trns, bytes, ragdoll)`.
type Flat = (u32, usize, u32, usize, u16, [u8; 6], u32);

fn rows() -> (Vec<Row>, Vec<Hero>) {
    let table = include_str!("../gate_data/weapons/g32_state_records.tsv");
    let mut rows = Vec::new();
    let mut heroes = Vec::new();
    for line in table.lines().skip(1) {
        if let Some(h) = line.strip_prefix("# hero ") {
            let f: Vec<&str> = h.split(' ').collect();
            assert_eq!(f.len(), 9, "{line}");
            heroes.push((f[0].to_string(), hex(f[3]), hex(f[5]), f[7].parse().unwrap(), f[8].parse().unwrap()));
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        assert_eq!(f.len(), 15, "{line}");
        let n = |i: usize| f[i].parse::<usize>().unwrap_or_else(|e| panic!("{line}: {e}"));
        rows.push(Row {
            capture: f[0].to_string(),
            stance_index: n(1),
            stance_pos: n(2),
            stance: hex(f[3]),
            action_index: n(4),
            action_pos: n(5),
            action: hex(f[6]),
            trns: f[7].parse().unwrap(),
            bytes: std::array::from_fn(|k| f[8 + k].parse().unwrap()),
            ragdoll: hex(f[14]),
        });
    }
    (rows, heroes)
}

fn shipped() -> HumanStateTable {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let we = assets.ecs_container(WORLDENTITY_TYPE_HASH, RETAIL_WORLDENTITY_NAME_HASH).unwrap().expect("the worldentity");
    let we = WorldEntity::parse(&we).unwrap_or_else(|e| panic!("worldentity: {e}"));
    // The HumanAnimationSystem record's word +4 is the table the complete acquires (0x00667D12).
    let keys: std::collections::BTreeSet<u32> = human_animation_system_records(&we).unwrap_or_else(|e| panic!("{e}")).values().map(|w| w[1]).collect();
    assert_eq!(keys.len(), 1, "the templates name HumanStateTables {keys:08X?}");
    let key = *keys.first().unwrap();
    let c = assets.resolve(TYPE_HUMAN_STATE_TABLE, key).unwrap_or_else(|e| panic!("{e}")).unwrap_or_else(|| panic!("HumanStateTable 0x{key:08X}: in no open wad"));
    println!("HumanStateTable 0x{key:08X}: {} bytes", c.len());
    HumanStateTable::parse(&c).unwrap_or_else(|e| panic!("0x{key:08X}: {e}"))
}

fn bytes(a: &ActionRecord) -> [u8; 6] {
    std::array::from_fn(|k| a.byte(0x1C + k as u32).unwrap())
}

/// The table's records as `(stance, stance pos, action, action pos, trns, bytes, ragdoll)` in the rows' order, the
/// positions being each name's rank among its holder's names (the sorted pointer arrays).
fn flatten(t: &HumanStateTable) -> Vec<Flat> {
    let rank = |names: &[u32], n: u32| names.iter().filter(|&&m| m < n).count();
    let snames: Vec<u32> = t.stances.iter().map(|s| s.name).collect();
    let mut out = Vec::new();
    for s in &t.stances {
        let anames: Vec<u32> = s.actions.iter().map(|a| a.name).collect();
        for a in &s.actions {
            out.push((s.name, rank(&snames, s.name), a.name, rank(&anames, a.name), a.transitions, bytes(a), a.ragdoll));
        }
    }
    out
}

fn captured(rows: &[Row], capture: &str) -> Vec<Flat> {
    let mut last = (0usize, 0usize);
    let mut out = Vec::new();
    for (k, r) in rows.iter().filter(|r| r.capture == capture).enumerate() {
        // the rows walk the stance records, then each one's action records, in order
        assert!(k == 0 || (r.stance_index, r.action_index) == (last.0, last.1 + 1) || (r.stance_index == last.0 + 1 && r.action_index == 0), "row order");
        last = (r.stance_index, r.action_index);
        out.push((r.stance, r.stance_pos, r.action, r.action_pos, r.trns, r.bytes, r.ragdoll));
    }
    out
}

#[test]
fn the_shipped_table_is_the_captures_state_records() {
    let t = shipped();
    let (rows, heroes) = rows();
    let ours = flatten(&t);
    assert_eq!(ours.len(), 394);
    for capture in ["MM", "NG"] {
        let theirs = captured(&rows, capture);
        assert_eq!(theirs.len(), ours.len(), "{capture}: record count");
        for (k, (a, b)) in ours.iter().zip(&theirs).enumerate() {
            assert_eq!(a, b, "{capture}: record {k}");
        }
    }
    assert_eq!(heroes.len(), 2);
    for (capture, stance, action, si, ai) in &heroes {
        let h = HsmRecords::install(Some(std::sync::Arc::new(t.clone())), *stance, *action);
        assert_eq!(h.current, Some(RecordAt { stance: *si, action: *ai }), "{capture}: the hero's +0x18 / +0x1C");
    }
    // Upright / Idle, the on-foot hero's state: +0x1D and +0x1E are 1 (the mapper's 0x0069CBAA and 0x0069C245 reads).
    let h = mercs2_formats::hash::pandemic_hash_m2;
    let idle = t.action(t.find(h("Upright"), h("Idle")).unwrap()).unwrap();
    assert_eq!(bytes(idle), [1, 1, 1, 1, 0, 1]);
}

/// Negative controls: each wrong reading of `0x0068C770` gives records the captures refute.
#[test]
fn the_gate_refutes_wrong_readings() {
    let t = shipped();
    let (rows, _) = rows();
    let theirs = captured(&rows, "MM");
    let differs = |f: &dyn Fn(&ActionRecord) -> [u8; 6]| -> usize {
        let mut n = 0;
        let mut k = 0;
        for s in &t.stances {
            for a in &s.actions {
                if f(a) != theirs[k].5 {
                    n += 1;
                }
                k += 1;
            }
        }
        n
    };
    let real = |a: &ActionRecord| bytes(a);
    assert_eq!(differs(&real), 0);
    // +0x1D and +0x1E swapped (flag 3 at +0x1D)
    let swapped = |a: &ActionRecord| {
        let mut b = bytes(a);
        b.swap(1, 2);
        b
    };
    assert!(differs(&swapped) > 0, "+0x1D / +0x1E swapped passes");
    // +0x21 from TRUE alone (MOVEONLY ignored)
    let true_only = |a: &ActionRecord| {
        let mut b = bytes(a);
        b[5] = b[0];
        b
    };
    assert!(differs(&true_only) > 0, "+0x21 without MOVEONLY passes");
    // every flag but FALSE counts (the shipped typo FASLE as true)
    let not_false = |a: &ActionRecord| {
        let mut b = bytes(a);
        if a.name == mercs2_formats::hash::pandemic_hash_m2("Idle") && b[3] == 1 && b[4] == 0 && b[0] == 0 && b[1] == 0 && b[2] == 0 && a.transitions == 7 {
            b[4] = 1;
        }
        b
    };
    assert!(differs(&not_false) > 0, "FASLE read as TRUE passes");
}
