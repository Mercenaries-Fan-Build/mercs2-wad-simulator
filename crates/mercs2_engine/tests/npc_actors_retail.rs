//! NPC actors against the retail captures (npc_actors notes, gate G5).
//!
//! Tables in `gate_data/npc_actors/`, written by the notes' generators
//! ([`g5_upright_nodes.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/g5_upright_nodes.py),
//! [`g5_equipment.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/g5_equipment.py))
//! from `20261021_chris-jacobs-mid-mission.dmp`:
//! - `g5_upright_slots_mid_mission.tsv`: every clip node (vtable `0x00BD3330`) inside the
//!   stance-locomotion node of each of the 18 live Upright humans — its Handle and the clip it holds.
//! - `g5_equipment_mid_mission.tsv`: what each of them holds — RuntimeInventory `+0x00` (primary) and
//!   `+0x20` (in use) — with each item template's `Equipment` class and name words.
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails when it is absent.

use std::collections::HashMap;

use mercs2_engine::asset::AssetSource;
use mercs2_engine::game_world::HumanAnimData;
use mercs2_formats::anim_select::{LookupKey, EQUIPMENT_BARE};

/// One table row, by column name.
struct Row {
    line: usize,
    fields: HashMap<String, String>,
}

impl Row {
    fn s(&self, col: &str) -> &str {
        self.fields.get(col).unwrap_or_else(|| panic!("line {}: no column {col}", self.line))
    }
    fn hex(&self, col: &str) -> u32 {
        let s = self.s(col);
        let digits = s.strip_prefix("0x").unwrap_or_else(|| panic!("line {}: {col} {s:?} is not 0x-hex", self.line));
        u32::from_str_radix(digits, 16).unwrap_or_else(|e| panic!("line {}: {col} {s:?}: {e}", self.line))
    }
}

/// Every row of `gate_data/npc_actors/<name>`: tab-separated, `#` comment lines, a header row.
fn rows(name: &str) -> Vec<Row> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/npc_actors").join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut lines = text.lines().enumerate().filter(|(_, l)| !l.starts_with('#') && !l.is_empty());
    let (_, header) = lines.next().unwrap_or_else(|| panic!("{}: no header", path.display()));
    let cols: Vec<&str> = header.split('\t').collect();
    lines
        .map(|(n, l)| {
            let vals: Vec<&str> = l.split('\t').collect();
            assert_eq!(vals.len(), cols.len(), "{} line {}: {} fields for {} columns", path.display(), n + 1, vals.len(), cols.len());
            Row { line: n + 1, fields: cols.iter().zip(vals).map(|(c, v)| (c.to_string(), v.to_string())).collect() }
        })
        .collect()
}

fn assets() -> AssetSource {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
    AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"))
}

/// Gate G5, the AnimationLookup query: for every clip node of every live Upright human, the row the
/// port's query ([`HumanAnimData::row`]) picks for the node's Handle and the human's key holds the
/// clip the capture's node holds.
///
/// The key is built as the exe's key builder `0x743B20` builds it: the template's
/// `HumanAnimationSet` Gender / CharacterName (each only when non-zero); the primary item's
/// `Equipment` class and name, or `Bare` with no name when there is no primary item or no
/// RuntimeInventory (`0x743B92` / `0x743B98` → `0x743BC9` / `0x743BFC`); the in-use item's class and
/// name when there is one.
///
/// Strength: a row with one clip is checked exactly. A row with several clips is checked for
/// membership only — the exe draws one of them per node with the game LCG (`FUN_00743CD0`
/// `0x743D25..0x743D5B`), and the spawn-time draw index cannot be pinned because the capture does not
/// hold the LCG state at spawn. The test prints the count of each kind.
#[test]
fn g5_every_upright_slot_resolves_to_the_captured_clip() {
    let mut assets = assets();
    let anim = HumanAnimData::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let held: HashMap<String, Row> = rows("g5_equipment_mid_mission.tsv").into_iter().map(|r| (r.s("key").to_string(), r)).collect();
    assert_eq!(held.len(), 18, "the 18 live Upright humans");

    let slots = rows("g5_upright_slots_mid_mission.tsv");
    assert_eq!(slots.len(), 450, "rows of g5_upright_slots_mid_mission.tsv");
    let (mut exact, mut member) = (0usize, 0usize);
    let mut failures = Vec::new();
    for r in &slots {
        let at = format!("line {} ({} {} slot {})", r.line, r.s("key"), r.s("name"), r.s("slot"));
        let h = held.get(r.s("key")).unwrap_or_else(|| panic!("{at}: no equipment row"));
        let identity = anim.identity_of_key(r.hex("template")).unwrap_or_else(|e| panic!("{at}: {e}"));
        let primary = h.hex("primary_item");
        let key = LookupKey {
            character: identity.character,
            gender: identity.gender,
            primary_equipment_class: if primary == 0 { EQUIPMENT_BARE } else { h.hex("primary_class") },
            primary_equipment_name: if primary == 0 { 0 } else { h.hex("primary_name") },
            in_use_equipment_class: if h.hex("in_use_item") == 0 { 0 } else { h.hex("in_use_class") },
            in_use_equipment_name: if h.hex("in_use_item") == 0 { 0 } else { h.hex("in_use_name") },
        };
        let (handle, clip) = (r.hex("handle"), r.hex("clip"));
        let row = match anim.row(handle, &key) {
            Ok(row) => row,
            Err(e) => {
                failures.push(format!("{at}: {e}"));
                continue;
            }
        };
        match row.clips.as_slice() {
            [one] if *one == clip => exact += 1,
            [one] => failures.push(format!("{at}: handle 0x{handle:08X} → 0x{one:08X}, capture 0x{clip:08X} (key {key:08X?})")),
            many if many.contains(&clip) => member += 1,
            many => failures.push(format!("{at}: handle 0x{handle:08X} → {many:08X?}, capture 0x{clip:08X} (key {key:08X?})")),
        }
    }
    println!("[g5] {} slots: {exact} one-clip rows matched exactly, {member} multi-clip rows by membership, {} failed", slots.len(), failures.len());
    assert!(failures.is_empty(), "{} of {} slots differ:\n{}", failures.len(), slots.len(), failures.join("\n"));
}
