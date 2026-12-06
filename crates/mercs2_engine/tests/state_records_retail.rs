//! Gate G32: the HumanStateTable's state records parsed from the shipped table
//! ([`mercs2_player::state_table::HumanStateTable::parse`], the AINF handler `0x0068C770`) against the records the game
//! built, read from the hero's table in the captures `20261021_chris-jacobs-mid-mission` (MM) and
//! `20261103_new-game-first-mission-start` (NG): `gate_data/weapons/g32_state_records.tsv`, extracted by the weapons
//! notes' `gates/gen_g32_state_records.py`. Every stance and action, in the chunks' order, with its name, transition
//! count, the six flag bytes `+0x1C`..`+0x21` and the ragdoll hash `+0x24`; the hero's current records; each holder's
//! pointer array sorted by name hash. Negative controls: each wrong reading of the handler the gate must refuse.
//!
//! The TRNS records (ws-anim11): the generator reads every action record's `+0x14` array (`{event, stance, action,
//! +0x0C}`, 0x10 bytes each, in allocation order) with each record's position in the `+0x00` pointer array, requires the
//! two captures' to be the same, and writes the sha256 of those lines (`# trns-sha256`) with Upright / Idle's and
//! InVehicle / Idle's lines in full. The gate builds the same lines from the parsed table (a record's position being its
//! event's rank among the action's events, the binary search `0x24726B0` the lookup `0x68D1E0` reaches) and compares.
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
        if line.starts_with("# trns") {
            continue;
        }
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

/// The TRNS lines as the generator writes them, built from `t`: one per action holding any, `# trns si ai` then each
/// record in the chunks' order as `pos:EVENT.STANCE.ACTION.WORD0C`, `pos` from `position`.
fn trns_lines(t: &HumanStateTable, position: &dyn Fn(&[u32], usize) -> usize, word: &dyn Fn(&mercs2_player::state_table::Transition) -> [u32; 4]) -> Vec<String> {
    let mut out = Vec::new();
    for (si, s) in t.stances.iter().enumerate() {
        for (ai, a) in s.actions.iter().enumerate() {
            if a.trns.is_empty() {
                continue;
            }
            let events: Vec<u32> = a.trns.iter().map(|x| x.event).collect();
            let recs: Vec<String> = a
                .trns
                .iter()
                .enumerate()
                .map(|(k, x)| {
                    let w = word(x);
                    format!("{}:{:08X}.{:08X}.{:08X}.{:08X}", position(&events, k), w[0], w[1], w[2], w[3])
                })
                .collect();
            out.push(format!("# trns {si} {ai} {}", recs.join(" ")));
        }
    }
    out
}

fn digest(lines: &[String]) -> String {
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    mercs2_quartermaster::build::sha256_hex(text.as_bytes())
}

/// The TRNS records: the parsed table's equal the captures' (by the generator's sha256 and the two lines in full), and
/// every record names a stance and an action the table holds (so the handler `0x2475180`'s Find misses, which write a
/// null record, are not reached by a shipped event). Negative controls: positions in the chunks' order, the stance and
/// action words swapped, a `+0x0C` of 1, each give another digest.
#[test]
fn the_shipped_trns_records_are_the_captures() {
    let t = shipped();
    let table = include_str!("../gate_data/weapons/g32_state_records.tsv");
    let head: Vec<&str> = table.lines().find_map(|l| l.strip_prefix("# trns-sha256 ")).expect("the digest line").split(' ').collect();
    assert_eq!((head[1], head[3], &head[5..]), ("lines", "records", &["captures", "MM", "NG"][..]), "{head:?}");
    let full: Vec<&str> = table.lines().filter(|l| l.starts_with("# trns ")).collect();
    let rank = |events: &[u32], k: usize| events.iter().filter(|&&e| e < events[k]).count();
    let real = |x: &mercs2_player::state_table::Transition| [x.event, x.stance, x.action, 0];
    let ours = trns_lines(&t, &rank, &real);
    assert_eq!(ours.len().to_string(), head[2], "actions holding TRNS records");
    let records: usize = t.stances.iter().flat_map(|s| &s.actions).map(|a| a.trns.len()).sum();
    assert_eq!(records.to_string(), head[4], "TRNS records");
    assert_eq!(digest(&ours), head[0], "the TRNS records against the captures'");
    for line in &full {
        assert!(ours.iter().any(|l| l == line), "the line in full: {line}");
    }
    assert_eq!(full.len(), 2);
    // Every TRNS target resolves in the table.
    for s in &t.stances {
        for a in &s.actions {
            for x in &a.trns {
                assert!(t.find(x.stance, x.action).is_some(), "0x{:08X} / 0x{:08X}: TRNS 0x{:08X} -> 0x{:08X} / 0x{:08X} is not in the table", s.name, a.name, x.event, x.stance, x.action);
            }
        }
    }
    // Upright / Idle's EnterVehicleImmediate goes to InVehicle / Idle; MountLadderImmediate to OnLadder / Idle.
    let h = mercs2_formats::hash::pandemic_hash_m2;
    let idle = t.action(t.find(h("Upright"), h("Idle")).unwrap()).unwrap();
    assert_eq!(idle.transition(h("EnterVehicleImmediate")).map(|x| (x.stance, x.action)), Some((h("InVehicle"), h("Idle"))));
    assert_eq!(idle.transition(h("MountLadderImmediate")).map(|x| (x.stance, x.action)), Some((h("OnLadder"), h("Idle"))));
    // Negative controls.
    let chunk_order = |_: &[u32], k: usize| k;
    assert_ne!(digest(&trns_lines(&t, &chunk_order, &real)), head[0], "positions in the chunks' order pass");
    let swapped = |x: &mercs2_player::state_table::Transition| [x.event, x.action, x.stance, 0];
    assert_ne!(digest(&trns_lines(&t, &rank, &swapped)), head[0], "stance and action swapped pass");
    let one = |x: &mercs2_player::state_table::Transition| [x.event, x.stance, x.action, 1];
    assert_ne!(digest(&trns_lines(&t, &rank, &one)), head[0], "+0x0C of 1 passes");
}

/// Gate A15: the HumanStateMachine's event handler `0x2475180` ([`mercs2_engine::spawn::hsm_event`]) against the exe's
/// own bytes run on the mid-mission capture's hero set to Upright / Idle (`gate_data/hsm_event/rows_MM.tsv`, notes
/// `npc_actors/gates/a15_hsm_event_emu.py`, the SecuROM VM run): for each event the HumanStateMachine's `+0x04` /
/// `+0x08`, its `+0x18` / `+0x1C` records (indices in the chunks' order, gate G32) and the record posted to the
/// transition queue, or none. The exe's `+0x10` stamp is written exactly when the action changes (a column the port does
/// not model, checked here as that rule). Negative controls: the action read from the TRNS `+0x04`, a post on every
/// event that has a TRNS, the setter's `+0x14` of 0, a stamp on every stance change.
#[test]
fn the_event_handler_is_the_exes() {
    use mercs2_engine::spawn::hsm_event;
    use mercs2_engine::subscriber_queue::{StateTransition, TransitionQueueGame};
    let t = std::sync::Arc::new(shipped());
    let h = mercs2_formats::hash::pandemic_hash_m2;
    let start = t.find(h("Upright"), h("Idle")).unwrap();
    let rows: Vec<Vec<&str>> = include_str!("../gate_data/hsm_event/rows_MM.tsv").lines().skip(1).map(|l| l.split('\t').collect()).collect();
    assert_eq!(rows.len(), 7);
    let mut stamp_on_stance = 0;
    let mut post_on_trns = 0;
    let mut swapped = 0;
    for r in &rows {
        let event = hex(r[1]);
        let mut w = mercs2_core::World::new();
        let state = mercs2_core::HumanState { stance: h("Upright"), action: h("Idle"), ..mercs2_core::HumanState::default() };
        let e = w.spawn((state, HsmRecords { table: Some(t.clone()), current: Some(start) }));
        let mut q = TransitionQueueGame::default();
        hsm_event(&w, &mut q, e, [0x4000_5398, event, 0]).unwrap_or_else(|err| panic!("{}: {err}", r[0]));
        let st = *w.get::<&mercs2_core::HumanState>(e).unwrap();
        let at = w.get::<&HsmRecords>(e).unwrap().current.unwrap();
        assert_eq!((st.stance, st.action), (hex(r[2]), hex(r[3])), "{}: +0x04 / +0x08", r[0]);
        assert_eq!((at.stance, at.action), (r[5].parse().unwrap(), r[6].parse().unwrap()), "{}: +0x18 / +0x1C", r[0]);
        assert_eq!(q.queue.count.to_string(), r[7], "{}: posted", r[0]);
        if q.queue.count == 1 {
            let s = q.queue.slots[0];
            let words: Vec<u32> = r[8].split('.').map(hex).collect();
            assert_eq!(s, StateTransition { guid: words[0], stance: words[1], action: words[2], old_stance: words[3], old_action: words[4], word_14: words[5] }, "{}: the record", r[0]);
            assert_ne!(s.word_14, 0, "{}: the setter's +0x14 of 0 passes", r[0]);
        }
        // The exe's stamp: the action changed.
        let action_changed = st.action != h("Idle");
        assert_eq!(r[4] == "1", action_changed, "{}: +0x10", r[0]);
        let trns = t.action(start).unwrap().transition(event);
        stamp_on_stance += usize::from((st.stance != h("Upright")) != (r[4] == "1"));
        post_on_trns += usize::from(trns.is_some() && r[7] == "0");
        swapped += usize::from(trns.is_some_and(|x| x.stance != hex(r[3]) && r[7] == "1"));
    }
    assert!(stamp_on_stance > 0, "a stamp on every stance change passes");
    assert!(post_on_trns > 0, "a post on every event with a TRNS passes");
    assert!(swapped > 0, "the action read from the TRNS +0x04 passes");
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
