//! The retail sound cue lookup (`mercs2_formats::sound_table`) on the shipped `Sounds` and
//! `SoundsAppendix` animationtables, with the `SoundEffect` payloads of the shipped world-entity
//! container (`0x5647C35D` is the container's type; its templates name the banks).
//!
//! Game-gated: built by the `retail` feature, reads the `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails if it is absent.
//!
//! The weapon table is written when `MERCS2_SOUND_TABLE_TSV` names a file: one row per weapon
//! template (a template whose `SoundEffect` word 4 is the hash of a `wpn_` name in the workshop's asset
//! names), with the cue of each action for its first shot variant.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::File;
use std::path::{Path, PathBuf};

use mercs2_formats::anim_select::TYPE_ANIMTABLE;
use mercs2_formats::ffcs::load_ffcs_archive;
use mercs2_formats::hash::pandemic_hash_m2 as m2;
use mercs2_formats::schema::FieldValue;
use mercs2_formats::sges::decompress_block;
use mercs2_formats::sound_table::{SoundTables, SHOT_VARIANTS};
use mercs2_formats::ucfx::parse_block_entry_table;
use mercs2_formats::worldentity::{Value, WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH};

/// The ASET type id of an animationtable (`types.rs:96`, `(0x207359C7, 11)`); the block entry's
/// type hash is [`TYPE_ANIMTABLE`].
const ASET_ANIMTABLE: u32 = 11;

/// The tables' none value: the third key of a query with no third key (`0x027DE7135`).
const NONE: u32 = 0x27DE_7135;

/// `SoundEffect` field hashes (`docs/reverse_engineer/audio_code_map.md` §11.11).
const FIELD_WORD0: u32 = 0x2EB6_2242;
const FIELD_BANK: u32 = 0x14A6_7FA6;

/// A shot (event `0x2C49ADC9`), heard from anyone, and from the player's own weapon once its bank is in.
const SHOT: u32 = 0x3842_7A98;
const OWN_SHOT: u32 = 0x8F87_F89C;
/// Firing that goes on while the trigger is down: started by the press (`0x3A0AB2EF`), stopped by the
/// release (`0x603E7B14`).
const FIRING: u32 = 0x9987_DA7E;
const OWN_FIRING: u32 = 0xA670_3286;

/// The actions the weapon handlers pass (`0x5FEF40`, `0x5FF530`), with the event they come from.
const ACTIONS: [(u32, &str); 11] = [
    (SHOT, "shot"),
    (OWN_SHOT, "own shot"),
    (0x4504_59D9, "own shot, layer 2"),
    (0x134B_D12F, "own shot, layer 3"),
    (FIRING, "press"),
    (OWN_FIRING, "own press"),
    (0x0428_32FB, "own release, layer 1"),
    (0x64F9_3D5F, "own release, layer 2"),
    (0x6EEA_9C0F, "dry fire"),
    (0xA639_AF36, "pickup"),
    (0x19C3_1860, "event 0xBFBD4CAB"),
];

fn vz_wad() -> PathBuf {
    mercs2_formats::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR")))
        .unwrap_or_else(|e| panic!("{e}"))
}

/// The container named `asset` in the block its ASET row names. `want_type` filters the ASET rows
/// by `type_id` (the animationtables); the worldentity's row is found by name alone, as its test does.
fn container(asset: u32, want_type: Option<u32>, entry_type: u32) -> Vec<u8> {
    let mut f = File::open(vz_wad()).expect("open vz.wad");
    let size = f.metadata().expect("stat vz.wad").len();
    let archive = load_ffcs_archive(&mut f, size).expect("read FFCS");
    let rows: Vec<_> = archive
        .aset
        .iter()
        .filter(|a| a.asset_hash == asset && want_type.map_or(true, |t| a.type_id == t))
        .collect();
    let all_types: Vec<String> =
        archive.aset.iter().filter(|a| a.asset_hash == asset).map(|a| format!("0x{:08X}", a.type_id)).collect();
    assert_eq!(rows.len(), 1, "ASET rows of 0x{asset:08X} wanted type {want_type:?}; all its rows: {all_types:?}");
    let bi = rows[0].block_index();
    let dec = decompress_block(&mut f, &archive.indx, bi).expect("decompress");
    let (_n, entries) = parse_block_entry_table(&dec);
    let mut pos = 4 + 16 * entries.len();
    let mut found = Vec::new();
    for e in &entries {
        let end = pos + e.chunk_size as usize;
        if e.type_hash == entry_type && e.name_hash == asset {
            found.push(dec[pos..end].to_vec());
        }
        pos = end;
    }
    assert_eq!(found.len(), 1, "block {bi} holds 0x{asset:08X} once");
    found.pop().unwrap()
}

fn workshop_data(file: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../mercs2_workshop/data").join(file);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The names the workshop's two lists give, by `m2(name)`: the asset names (the banks) and the
/// discovered names (the cues).
fn known_names() -> BTreeMap<u32, String> {
    let (assets, discovered) = (workshop_data("aset_names.tsv"), workshop_data("aset_discovered_names.json"));
    let assets = assets.lines().filter_map(|l| l.split('\t').nth(1));
    let discovered = discovered.split('"').filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic() && b != b'\\'));
    assets.chain(discovered).map(|n| (m2(n), n.to_string())).collect()
}

fn u32_field(comp: &mercs2_formats::worldentity::Component, v: &[Value], hash: u32) -> u32 {
    let at = comp
        .schema
        .fields
        .iter()
        .position(|f| f.name_hash == hash)
        .unwrap_or_else(|| panic!("SoundEffect has no field 0x{hash:08X}"));
    match &v[at] {
        Value::Field(FieldValue::U32(x)) => *x,
        other => panic!("SoundEffect field 0x{hash:08X} is not a U32: {other:?}"),
    }
}

#[test]
fn the_shipped_sound_tables_load_and_parse() {
    let sounds = container(m2("Sounds"), Some(ASET_ANIMTABLE), TYPE_ANIMTABLE);
    let appendix = container(m2("SoundsAppendix"), Some(ASET_ANIMTABLE), TYPE_ANIMTABLE);
    SoundTables::from_containers(Some(&sounds), Some(&appendix)).expect("both tables parse");
}

#[test]
fn weapon_templates_get_their_cues_from_the_retail_tables() {
    let sounds = container(m2("Sounds"), Some(ASET_ANIMTABLE), TYPE_ANIMTABLE);
    let appendix = container(m2("SoundsAppendix"), Some(ASET_ANIMTABLE), TYPE_ANIMTABLE);
    let tables = SoundTables::from_containers(Some(&sounds), Some(&appendix)).expect("both parse");

    let wc = container(RETAIL_WORLDENTITY_NAME_HASH, None, WORLDENTITY_TYPE_HASH);
    let we = WorldEntity::parse(&wc).expect("typed parse");
    let names = we.names().expect("names");
    let mut name_of: BTreeMap<u32, String> = BTreeMap::new();
    for (n, keys) in &names {
        for &k in keys.iter() {
            name_of.entry(k).or_insert_with(|| n.clone());
        }
    }

    // Every SoundEffect record: its template keys, word 0 and the bank word (word 4).
    let mut effects: BTreeMap<u32, (u32, u32)> = BTreeMap::new();
    let mut multi = 0usize;
    for comp in we.groups_of("SoundEffect") {
        for r in &comp.records {
            let v = comp.decode(&r.payload).expect("decode SoundEffect");
            let word0 = u32_field(comp, &v, FIELD_WORD0);
            let bank = u32_field(comp, &v, FIELD_BANK);
            for &k in &r.keys {
                if effects.insert(k, (word0, bank)).is_some() {
                    multi += 1;
                }
            }
        }
    }
    eprintln!("SoundEffect: {} templates, {multi} repeated keys", effects.len());

    // The weapon banks: the `wpn_` names among the workshop's asset names.
    let known = known_names();
    let assets = workshop_data("aset_names.tsv");
    let wpn_banks: BTreeSet<u32> =
        assets.lines().filter_map(|l| l.split('\t').nth(1)).filter(|n| n.starts_with("wpn_")).map(m2).collect();
    eprintln!("weapon banks named: {}", wpn_banks.len());

    let bank_name = |h: u32| known.get(&h).cloned().unwrap_or_default();
    let cue_cell = |c: Option<u32>| match c {
        Some(c) => match known.get(&c) {
            Some(n) => format!("0x{c:08X} {n}"),
            None => format!("0x{c:08X}"),
        },
        None => "-".to_string(),
    };

    let mut tsv = String::from("template\ttemplate_key\tword0\tword4\tbank");
    for (a, what) in ACTIONS {
        let _ = write!(tsv, "\t0x{a:08X} ({what})");
    }
    tsv.push('\n');

    let mut weapons = 0usize;
    let mut silent = Vec::new();
    let mut pistol: Option<(u32, u32)> = None;
    for (&key, &(word0, bank)) in &effects {
        if !wpn_banks.contains(&bank) {
            continue;
        }
        weapons += 1;
        let template = name_of.get(&key).cloned().unwrap_or_else(|| format!("0x{key:08X}"));
        let cues = ACTIONS.iter().map(|&(a, _)| tables.cue(word0, a, SHOT_VARIANTS[0]).or_else(|| tables.cue(word0, a, NONE)));
        let cues: Vec<Option<u32>> = cues.collect();
        let _ = write!(tsv, "{template}\t0x{key:08X}\t0x{word0:08X}\t0x{bank:08X}\t{}", bank_name(bank));
        for c in &cues {
            let _ = write!(tsv, "\t{}", cue_cell(*c));
        }
        tsv.push('\n');
        // Every variant of a shot, or of the firing a held trigger starts, gives the weapon a sound.
        let heard = |a: u32| SHOT_VARIANTS.iter().all(|&v| tables.cue(word0, a, v).is_some());
        if !heard(SHOT) && !heard(FIRING) {
            silent.push(template.clone());
        }
        if template == "Pistol" {
            pistol = Some((word0, bank));
        }
    }
    eprintln!("weapon templates: {weapons}");
    assert!(weapons > 0 && silent.is_empty(), "no sound when fired: {silent:?}");
    if let Ok(path) = std::env::var("MERCS2_SOUND_TABLE_TSV") {
        std::fs::write(&path, &tsv).unwrap_or_else(|e| panic!("{path}: {e}"));
    }

    // The pistol's two shots, by their cues' names, whichever variant the weapon drew.
    let (word0, bank) = pistol.expect("a template named Pistol with a weapon bank");
    assert_eq!(bank, m2("wpn_pistol"));
    for v in SHOT_VARIANTS {
        assert_eq!(tables.cue(word0, SHOT, v), Some(m2("wpn_pistol_fire_npc")));
        assert_eq!(tables.cue(word0, OWN_SHOT, v), Some(m2("wpn_pistol_fire")));
    }
}
