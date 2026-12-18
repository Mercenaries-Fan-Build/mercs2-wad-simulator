//! The retail `worldentity` container, read and written by `mercs2_formats::worldentity`.
//!
//! * The container `0x50075B3B` parses with `ucfx::parse_ucfx_tree` and through the typed model,
//!   and re-writes to the identical 1,819,324 bytes.
//! * Every component's `data` is consumed exactly by its layout, and every record re-encodes from
//!   its typed values.
//! * The `info` record count equals the records, and every `flgs` bitset equals the classes the
//!   components give its key.
//! * The facts the format doc states about this container: its counts, the C4 template's records,
//!   the two key ranges.
//!
//! Game-gated: built by the `retail` feature, reads the `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails if it is absent.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::Path;

use mercs2_formats::ffcs::load_ffcs_archive;
use mercs2_formats::schema::FieldValue;
use mercs2_formats::sges::decompress_block;
use mercs2_formats::ucfx::{parse_block_entry_table, parse_ucfx_tree, write_ucfx_tree};
use mercs2_formats::worldentity::{
    Layout, Payload, Value, WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH,
};

/// The retail container and the index of the block it is in.
fn retail_worldentity() -> (u16, Vec<u8>) {
    let wad = mercs2_formats::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR")))
        .unwrap_or_else(|e| panic!("{e}"));
    let mut f = File::open(&wad).expect("open vz.wad");
    let size = f.metadata().expect("stat vz.wad").len();
    let archive = load_ffcs_archive(&mut f, size).expect("read FFCS");
    let rows: Vec<_> =
        archive.aset.iter().filter(|a| a.asset_hash == RETAIL_WORLDENTITY_NAME_HASH).collect();
    assert_eq!(rows.len(), 1, "one ASET row names the worldentity");
    let bi = rows[0].block_index();
    let dec = decompress_block(&mut f, &archive.indx, bi).expect("decompress");
    let (_n, entries) = parse_block_entry_table(&dec);
    let mut pos = 4 + 16 * entries.len();
    let mut found = Vec::new();
    for e in &entries {
        let end = pos + e.chunk_size as usize;
        if e.type_hash == WORLDENTITY_TYPE_HASH {
            assert_eq!(e.name_hash, RETAIL_WORLDENTITY_NAME_HASH);
            found.push(dec[pos..end].to_vec());
        }
        pos = end;
    }
    assert_eq!(found.len(), 1, "block {bi} carries one worldentity");
    assert!(archive.paths[bi as usize].ends_with(r"\VZ\resident_P000_Q3.block"), "{}", archive.paths[bi as usize]);
    (bi, found.pop().unwrap())
}

#[test]
fn the_retail_worldentity_round_trips_through_the_tree_and_the_typed_model() {
    let (bi, c) = retail_worldentity();
    assert_eq!(bi, 3185);
    assert_eq!(c.len(), 1_819_324);

    // The generic UCFX tree reads it strictly and re-writes it.
    let tree = parse_ucfx_tree(&c).expect("parse_ucfx_tree");
    assert_eq!(tree.len(), 200, "CHDR, enum, UNIQ, 195 COMP, flgt, flgs");
    assert_eq!(write_ucfx_tree(&tree), c);

    // The typed model reads every chunk and re-writes the identical bytes.
    let we = WorldEntity::parse(&c).expect("typed parse");
    assert_eq!(we.write().expect("write"), c);

    assert_eq!((we.header.field0, we.header.stride_gate, we.header.flags), (0, 0x33, 1));
    assert_eq!(we.enums.len(), 72);
    assert_eq!(we.instances.len(), 6126);
    assert!(we.instances.windows(2).all(|w| w[0] < w[1]), "UNIQ ascending");
    assert_eq!(we.components.len(), 195);
    assert_eq!(we.flag_table.classes.len(), 215);
    assert_eq!(we.flags.len(), 6057);

    let layouts: BTreeMap<String, Layout> =
        we.components.iter().map(|c| (c.class.clone(), c.layout)).collect();
    assert_eq!(layouts["Name"], Layout::Name);
    assert_eq!(layouts["PointLocation"], Layout::PointLocation);
    assert_eq!(layouts["NetCategoryInfo"], Layout::PackedU16);
    assert_eq!(we.components.iter().filter(|c| c.layout == Layout::Fixed).count(), 192);
    assert_eq!(we.groups_of("LightObject").count(), 2);
}

#[test]
fn every_record_re_encodes_from_its_typed_values() {
    let (_, c) = retail_worldentity();
    let we = WorldEntity::parse(&c).expect("typed parse");
    let mut records = 0usize;
    let mut fields = 0usize;
    for comp in &we.components {
        for r in &comp.records {
            let v = comp.decode(&r.payload).expect("decode");
            fields += v.len();
            assert_eq!(comp.encode(&v).expect("encode"), r.payload, "{}", comp.class);
            records += 1;
        }
    }
    let keys: usize = we.components.iter().map(|c| c.keys().count()).sum();
    eprintln!("{records} records, {fields} field values, {keys} keyed entries");
    assert_eq!(we.names().unwrap().len(), 6126);
}

#[test]
fn every_flgs_bitset_is_the_classes_its_key_has() {
    let (_, c) = retail_worldentity();
    let we = WorldEntity::parse(&c).expect("typed parse");
    for f in &we.flags {
        assert_eq!(f.bits, we.derived_flag_bits(f.key), "key 0x{:08X}", f.key);
    }
    // Keys without a flgs record are the ones whose classes give no bit.
    let with: std::collections::BTreeSet<u32> = we.flags.iter().map(|f| f.key).collect();
    let without: Vec<u32> = we.instances.iter().copied().filter(|k| !with.contains(k)).collect();
    assert_eq!(without.len(), 69);
    assert!(without.iter().all(|&k| we.derived_flag_bits(k).is_empty()));
    // Name and NetCategoryInfo are the two classes flgt does not list.
    let unlisted: Vec<&str> = we
        .components
        .iter()
        .filter(|c| we.flag_table.bit_of(&c.class).is_none())
        .map(|c| c.class.as_str())
        .collect();
    assert_eq!(unlisted, ["Name", "NetCategoryInfo"]);
}

#[test]
fn the_c4_template_and_the_key_ranges() {
    let (_, c) = retail_worldentity();
    let we = WorldEntity::parse(&c).expect("typed parse");
    let names = we.names().unwrap();
    let key_of = |n: &str| names.iter().find(|(m, _)| m == n).map(|(_, k)| k.to_vec());
    assert_eq!(key_of("global_particle_explosion_c4"), Some(vec![0x8000_8028]));
    assert_eq!(key_of("fx_Explosion_HugeOil_RigOnly"), Some(vec![0x8000_8756]));
    assert_eq!(key_of("global_particle_fire_carhood"), Some(vec![0x8000_8C06]));

    let classes_of = |key: u32| -> Vec<&str> {
        we.components.iter().filter(|c| c.keys().any(|k| k == key)).map(|c| c.class.as_str()).collect()
    };
    assert_eq!(
        classes_of(0x8000_8028),
        ["EffectTemplate", "HibernationControl", "RedEffectComponent", "SoundEffect", "Name"]
    );
    assert_eq!(
        classes_of(0x8000_8C06),
        ["EffectTemplate", "HibernationControl", "PhysicalLink", "RedEffectComponent", "SoundEffect", "Name"]
    );
    assert_eq!(
        classes_of(0x8000_8756),
        [
            "CameraShake",
            "DamageKey",
            "EffectTemplate",
            "Explosive",
            "GenericLOD",
            "HibernationControl",
            "ObjectScript",
            "PhysicalLink",
            "SoundEffect",
            "Stimulus",
            "Name"
        ]
    );

    // The C4 template's RedEffectComponent `name` field (0x1DE5C824) is the effect asset
    // global_explosion_c4.
    let red = we.groups_of("RedEffectComponent").next().unwrap();
    let rec = red.records.iter().find(|r| r.keys.contains(&0x8000_8028)).unwrap();
    let v = red.decode(&rec.payload).unwrap();
    let at = red.schema.fields.iter().position(|f| f.name_hash == 0x1DE5_C824).unwrap();
    assert_eq!(v[at], Value::Field(FieldValue::U32(0x41B4_326E)));
    assert_eq!(mercs2_formats::hash::pandemic_hash_m2("global_explosion_c4"), 0x41B4_326E);

    // Two key ranges: the top nibble is 8 or 9, every key carries the template bit.
    let all = we.all_keys();
    let n8 = all.iter().filter(|&&k| k >> 28 == 8).count();
    let n9 = all.iter().filter(|&&k| k >> 28 == 9).count();
    assert_eq!((n8, n9, all.len()), (5993, 133, 6126));
    assert_eq!(all.iter().copied().max(), Some(0x9000_01F7));
    assert_eq!(all.iter().copied().filter(|k| k >> 28 == 8).max(), Some(0x8000_B3C4));

    // The PointLocation record: a 32-byte blob and an empty string.
    let pl = we.groups_of("PointLocation").next().unwrap();
    assert!(matches!(&pl.records[0].payload, Payload::PointLocation { text, .. } if text.is_empty()));
}

/// Every template `PopulationSimpleSpawner` record reads by field name through its schema; the
/// `_aloutpost_bld_guardtowershort` template (`0x80004DE2`) carries the guard-tower spawner its
/// `mercs2_probe we-template --class PopulationSimpleSpawner` row shows.
#[test]
fn template_spawner_records_read_by_name() {
    use mercs2_formats::spawner_record::{template_spawner_records, SpawnerRecord};
    let (_, c) = retail_worldentity();
    let we = WorldEntity::parse(&c).expect("typed parse");
    let all = template_spawner_records(&we).unwrap_or_else(|e| panic!("{e}"));
    let total: usize = we.groups_of("PopulationSimpleSpawner").map(|g| g.records.len()).sum();
    assert_eq!(total, 575, "575 template records");
    assert_eq!(
        all[&0x8000_4DE2],
        [SpawnerRecord {
            position: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            spawner_name: 0x24CE_BC21,
            hard_point: 0xEBBF_5043,
            door: 0,
            unit_list: 0x8000_B00D,
            squad_name: 0,
            seconds_per_cycle: 10.0,
            escape_radius: 40.0,
            active_radius: 100.0,
            path_spacing: 0.0,
            wakeup_effect: 0,
            unit_list_weighting: 1,
            radius_type: 1,
            default_state: 1,
            spawner_type: 2,
            group: 3,
            skip_percent_chance: 0,
            max_skips: 0,
            max_no_skips: 0,
            chance_not_active: 0,
            chance_to_deactivate: 0,
            wakeup_fixed_countdown: 0,
            wakeup_random_countdown: 0,
            path_count: 0,
            ignore_model: 0,
            window_spawner: 0,
            traffic_spawner: 0,
        }]
    );
}

/// The shipped templates' `PhysicalLink` records against the container `0xDF6D88`'s sub-key, the record's
/// `NAME`: a template with two records of one `NAME` is the only case where the add `FUN_00649180` finds the
/// (owner, sub-key) row and rewrites it instead of adding one (`mercs2_formats::physical_link::template_physical_links`).
/// Counted per template key after a record group is fanned out to every key it names, as the loader adds it.
///
/// Vanilla has 150 such (template, NAME) pairs, each named twice, because two record groups list the same
/// template (`0x8000769A`'s seven records are in one group of 8 keys and again in one of 10). 147 pairs are
/// the same record twice; the 3 of `0x800085EE` differ only in `HardPoint` (`0xADCA86C9` first, then 0). The
/// NG and MM captures hold one row per pair, `0x800085EE`'s with `HardPoint` 0, the later record
/// (`ws-weapons29/pl_dups2.txt`), so the rule decides how many children those templates spawn.
#[test]
fn shipped_template_physical_links_and_their_duplicate_names() {
    let (_, c) = retail_worldentity();
    let we = WorldEntity::parse(&c).expect("typed parse");
    // The records as stored, in record order and fanned out to every key they name: `template_physical_links`
    // keeps one row per NAME (`link_rows_one_per_owner_and_sub_key`), so the duplicates are counted here.
    let word = |b: &[u8], i: usize| u32::from_le_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]);
    // (child, HardPoint, NAME, x, y, z, serial, qx, qy, qz, qw)
    let mut links: BTreeMap<u32, Vec<[u32; 11]>> = BTreeMap::new();
    for g in we.groups_of("PhysicalLink") {
        for r in &g.records {
            let Payload::Fixed(b) = &r.payload else { panic!("PhysicalLink: not fixed-size") };
            for &k in &r.keys {
                links.entry(k).or_default().push(std::array::from_fn(|i| word(b, i)));
            }
        }
    }
    let records: usize = links.values().map(Vec::len).sum();
    assert_eq!((links.len(), records), (694, 2217), "templates with PhysicalLink records, and their records");
    let (mut pairs, mut same, mut differ) = (0usize, 0usize, Vec::new());
    for (&k, rows) in &links {
        let mut names: BTreeMap<u32, Vec<[u32; 11]>> = BTreeMap::new();
        for r in rows {
            names.entry(r[2]).or_default().push(*r);
        }
        for (name, recs) in names.into_iter().filter(|(_, v)| v.len() > 1) {
            assert_eq!(recs.len(), 2, "0x{k:08X} NAME 0x{name:08X}: {} records", recs.len());
            pairs += 1;
            if recs[0] == recs[1] {
                same += 1;
            } else {
                differ.push((k, name, recs[0], recs[1]));
            }
        }
    }
    assert_eq!((pairs, same), (150, 147), "duplicate (template, NAME) pairs, and those of one record twice");
    let q = |z: f32, w: f32| [0, 0, 0, 0, 0, 0, z.to_bits(), w.to_bits()];
    let rec = |child: u32, hp: u32, name: u32, tail: [u32; 8]| {
        [child, hp, name, tail[0], tail[1], tail[2], tail[3], tail[4], tail[5], tail[6], tail[7]]
    };
    let half = f32::from_bits(0x3F35_04F3);
    let want = [(0xC256_41DF, 0x8000_8C08, q(0.0, 1.0)), (0x014B_C12C, 0x8000_9201, q(0.0, 1.0)), (0x5768_56E6, 0x8000_9201, q(half, half))];
    let mut want: Vec<_> = want.iter().map(|&(name, child, t)| (0x8000_85EE, name, rec(child, 0xADCA_86C9, name, t), rec(child, 0, name, t))).collect();
    want.sort_by_key(|w| w.1);
    assert_eq!(differ, want, "the pairs whose records differ: only 0x800085EE's, only in HardPoint");
}

/// Every template's `HumanAnimationSet` decodes as `{gender, character}` — the layout read live in a
/// retail capture (container `0x017BCD18`). The three hero templates the boot spawns by name carry
/// the `Hero` gender and their own CharacterName, the key the AnimationLookup is joined on.
#[test]
fn hero_templates_carry_their_animation_identity() {
    use mercs2_formats::anim_select::{human_animation_sets, AnimIdentity};
    use mercs2_formats::hash::pandemic_hash_m2 as m2;
    let (_, c) = retail_worldentity();
    let we = WorldEntity::parse(&c).expect("typed parse");
    let sets = human_animation_sets(&we).expect("HumanAnimationSet decodes");
    let names = we.names().expect("names");
    for (template, character) in [("mattias", "mattias"), ("chris", "chris"), ("jen", "jennifer")] {
        let keys: Vec<u32> = names.iter().filter(|(n, _)| n.eq_ignore_ascii_case(template)).flat_map(|(_, k)| k.iter().copied()).collect();
        assert_eq!(keys.len(), 1, "template {template:?} names one key: {keys:X?}");
        assert_eq!(
            sets.get(&keys[0]),
            Some(&AnimIdentity { gender: m2("Hero"), character: m2(character) }),
            "template {template:?} 0x{:08X}",
            keys[0]
        );
    }
}

/// Every template's seats read by field name. The `Speed Boat` (`0x80006A22`, the opening boat's
/// template) has the four its `mercs2_probe we-template "Speed Boat"` rows show, and one of them, the
/// seat whose template carries `ControllerBoat`, is its driver's.
#[test]
fn template_seats_read_by_name() {
    use mercs2_formats::seat_link::{template_seats, Seat, SeatFlags};
    let (_, c) = retail_worldentity();
    let we = WorldEntity::parse(&c).expect("typed parse");
    let all = template_seats(&we).unwrap_or_else(|e| panic!("{e}"));
    // `mercs2_probe we-template --class SeatParameters`: the front-left passenger seat `0x8000A01E`'s
    // first word is 0x120 (bIsRiderVulnerable set), the boarding seats' 0x1004 and the driver's 0x1021.
    let passenger = SeatFlags { driver: false, gunner: false, cargo: false, player_usable: false, rider_vulnerable: true, word: 0x120, min_ditch_speed_bits: 0x40A0_0000 };
    let boarding = Some(SeatFlags { cargo: true, player_usable: true, rider_vulnerable: false, word: 0x1004, ..passenger });
    assert_eq!(
        all[&0x8000_6A22],
        [
            Seat { template: 0x8000_6F81, hard_point: 0x2EF1_BB00, name: 0x6E95_01D2, flags: boarding, controller: None },
            Seat { template: 0x8000_A01E, hard_point: 0xD721_FC8C, name: 0xF7BE_15DE, flags: Some(passenger), controller: None },
            Seat { template: 0x8000_6F80, hard_point: 0xCEF7_340E, name: 0x3734_298B, flags: boarding, controller: None },
            Seat {
                template: 0x8000_A01D,
                hard_point: 0xD6EB_E292,
                name: 0xF8B8_325F,
                flags: Some(SeatFlags { driver: true, player_usable: true, rider_vulnerable: false, word: 0x1021, ..passenger }),
                controller: Some("ControllerBoat"),
            },
        ]
    );
    // How a driver's seat and a control seat relate, over every seat of every template.
    let (mut seats, mut drivers, mut controls, mut both, mut unflagged) = (0, 0, 0, 0, 0);
    for s in all.values().flatten() {
        let driver = s.flags.is_some_and(|f| f.driver);
        seats += 1;
        drivers += usize::from(driver);
        controls += usize::from(s.controller.is_some());
        both += usize::from(driver && s.controller.is_some());
        unflagged += usize::from(s.flags.is_none());
    }
    // 248 of the 3,670 records repeat a vehicle's `NAME` and share its row
    // (`link_rows_one_per_owner_and_sub_key`): every driver-seat template has one driver seat.
    assert_eq!((all.len(), seats, drivers, controls, both, unflagged), (959, 3422, 805, 1408, 789, 1));
}

/// The link containers keep one row per (owner, sub-key) (`FUN_00649180`; `WorldEntity::link_rows`):
/// `Alouette3 Attack (VZ) (Driver)` (`0x8000822C`) has two `PhysicalLink` records to `0x80006EB4` with one
/// `NAME` (`mercs2_probe we-template 0x8000822C`), which make one child: in the mid-mission capture its
/// links walk to 8 units with `0x80006EB4` once (gate P5's emulator child list, `kids 159`). Over every
/// template, the records each reader collapses, and that no collapsed pair names two different secondary
/// keys or units (so which one a row keeps is not discriminated by shipped data); 112 pairs differ in their
/// other fields, where the later record's win (the row copy `0x649040`).
#[test]
fn link_rows_one_per_owner_and_sub_key() {
    use mercs2_formats::physical_link::{template_physical_links, PhysicalLink};
    let (_, c) = retail_worldentity();
    let we = WorldEntity::parse(&c).expect("typed parse");
    let links = template_physical_links(&we).unwrap_or_else(|e| panic!("{e}"));
    let unit = |child: u32, hard_point: u32, name: u32| PhysicalLink { child, hard_point, name, pos: [0.0; 3], serial: 0, quat: [0.0, 0.0, 0.0, 1.0] };
    assert_eq!(
        links[&0x8000_822C],
        [unit(0x8000_6EB4, 0xEC96_D882, 0xEC96_D882), unit(0x8000_38E6, 0xB9A0_C454, 0xB9A0_C454), unit(0x8000_85EF, 0x7839_3CDD, 0xA62D_C8CD)]
    );
    // Every template's links are, per NAME in first-seen order, the last record that names it.
    let word = |b: &[u8], i: usize| u32::from_le_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]);
    // (child, HardPoint, NAME, x, y, z, qx, qy, qz, qw): the record's words but its padding word 6
    let fields = |b: &[u8]| [0, 1, 2, 3, 4, 5, 7, 8, 9, 10].map(|i| word(b, i));
    let mut raw: BTreeMap<u32, Vec<[u32; 10]>> = BTreeMap::new();
    for g in we.groups_of("PhysicalLink") {
        for r in &g.records {
            let Payload::Fixed(b) = &r.payload else { panic!("PhysicalLink: not fixed-size") };
            for &k in &r.keys {
                let rows = raw.entry(k).or_default();
                match rows.iter().position(|w| w[2] == word(b, 2)) {
                    Some(i) => rows[i] = [[rows[i][0]].as_slice(), &fields(b)[1..]].concat().try_into().expect("ten words"),
                    None => rows.push(fields(b)),
                }
            }
        }
    }
    let ported: BTreeMap<u32, Vec<[u32; 10]>> = links
        .iter()
        .map(|(&k, l)| {
            let row = |l: &PhysicalLink| {
                let [x, y, z] = l.pos.map(f32::to_bits);
                let [qx, qy, qz, qw] = l.quat.map(f32::to_bits);
                [l.child, l.hard_point, l.name, x, y, z, qx, qy, qz, qw]
            };
            (k, l.iter().map(row).collect())
        })
        .collect();
    assert_eq!(ported, raw, "PhysicalLink rows: the last record per NAME");
    // Per class: (records, owners with a collapsed pair, collapsed records, pairs whose first words differ,
    // pairs whose bytes differ at all).
    let mut census = Vec::new();
    for (class, sub) in [("PhysicalLink", Some(2)), ("RiderLink", None), ("SeatLink", Some(2)), ("EntranceLink", Some(2)), ("Rider", Some(0))] {
        let mut by_owner: BTreeMap<u32, Vec<&[u8]>> = BTreeMap::new();
        for g in we.groups_of(class) {
            for r in &g.records {
                let Payload::Fixed(b) = &r.payload else { panic!("{class}: not fixed-size") };
                for &k in &r.keys {
                    by_owner.entry(k).or_default().push(b);
                }
            }
        }
        let (mut records, mut owners, mut collapsed, mut differ, mut rewritten) = (0, 0, 0, 0, 0);
        let mut moved = std::collections::BTreeSet::new();
        for (&owner, recs) in &by_owner {
            records += recs.len();
            let key = |b: &[u8]| sub.map_or(word(b, 0), |i| word(b, i));
            let mut seen: BTreeMap<u32, &[u8]> = BTreeMap::new();
            let mut hit = false;
            for &b in recs {
                match seen.get(&key(b)) {
                    Some(first) => {
                        hit = true;
                        collapsed += 1;
                        // the secondary key (or, for `Rider`, the unit at +4) a row keeps against the one dropped
                        let linked = |b: &[u8]| if class == "Rider" { word(b, 1) } else { word(b, 0) };
                        differ += usize::from(linked(first) != linked(b));
                        // a later record whose bytes differ from the row's first: its fields win
                        rewritten += usize::from(*first != b);
                        if *first != b {
                            moved.insert(owner);
                        }
                    }
                    None => {
                        seen.insert(key(b), b);
                    }
                }
            }
            owners += usize::from(hit);
        }
        println!("[link rows] {class}: templates whose later record rewrites a row with other bytes: {moved:08X?}");
        census.push((class, records, owners, collapsed, differ, rewritten));
    }
    println!("[link rows] {census:?}");
    assert_eq!(
        census,
        [
            ("PhysicalLink", 2217, 43, 150, 0, 3),
            ("RiderLink", 38, 0, 0, 0, 0),
            ("SeatLink", 3670, 95, 248, 0, 10),
            ("EntranceLink", 4022, 163, 304, 0, 99),
            ("Rider", 914, 0, 0, 0, 0)
        ]
    );
}

/// Whether a seated human keeps its phantom (`bIsRiderVulnerable`), over every template and seat
/// type, as the seats the type names ([`Seat::is_of_type`](mercs2_formats::seat_link::Seat::is_of_type))
/// give it. For `d` and `c` every template's seats of the type agree on the bit, so the template
/// and the type alone decide it. For `g` and `p` 44 and 24 templates have seats of the type that
/// disagree, so the bit is that of the seat the pick returns
/// ([`seat_of_type`](mercs2_formats::seat_link::seat_of_type), the first that passes).
#[test]
fn a_seat_types_seats_and_rider_vulnerable() {
    use mercs2_formats::seat_link::{seat_of_type, template_seats, Seat};
    let (_, c) = retail_worldentity();
    let we = WorldEntity::parse(&c).expect("typed parse");
    let all = template_seats(&we).unwrap_or_else(|e| panic!("{e}"));
    let bit = |s: &Seat| s.flags.expect("a seat that passes a type has flags").rider_vulnerable;
    let mut census = BTreeMap::new();
    for (&template, seats) in &all {
        for kind in ["d", "g", "c", "p"] {
            let of: Vec<&Seat> = seats.iter().filter(|s| s.is_of_type(kind)).collect();
            let Some(first) = seat_of_type(seats, kind) else {
                assert!(of.is_empty(), "0x{template:08X} {kind}: no pick with seats of the type");
                continue;
            };
            assert_eq!(first, of[0], "0x{template:08X} {kind}: the pick is the first seat that passes");
            // (templates naming the type, of them with several seats, with seats that disagree).
            let row: &mut (usize, usize, usize) = census.entry(kind).or_default();
            row.0 += 1;
            row.1 += usize::from(of.len() > 1);
            row.2 += usize::from(of.iter().any(|&s| bit(s) != bit(first)));
        }
    }
    let census: Vec<_> = census.into_iter().collect();
    assert_eq!(census, [("c", (57, 56, 0)), ("d", (805, 0, 0)), ("g", (385, 134, 44)), ("p", (785, 422, 24))]);
}

/// Every helicopter template's two records read by field name: 143 templates, 138 of them with an AI
/// record, and the `Alouette3 Superiority (Driver)`'s
/// (`0x800075E8`) fields are the words of its `mercs2_probe we-template` rows: player
/// `44BB8000 41A00000 41F00000 …`, AI `41C80000 41F00000 41200000 …`.
#[test]
fn template_heli_physics_reads_by_name() {
    use mercs2_formats::heli_physics::{template_heli_physics, HeliPhysics};
    let (_, c) = retail_worldentity();
    let we = WorldEntity::parse(&c).expect("typed parse");
    let all = template_heli_physics(&we).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(all.len(), 143);
    assert_eq!(all.values().filter(|r| r.ai.is_some()).count(), 138, "helicopter templates with an AI record");
    let r = all[&0x8000_75E8];
    let player = HeliPhysics {
        mass: 1500.0,
        max_elevation_speed: 20.0,
        max_fwd_speed: 30.0,
        max_right_speed: 30.0,
        fwd_speed_acc: f32::from_bits(0x3F99_999A),
        right_speed_acc: f32::from_bits(0x3F99_999A),
        max_yaw_speed: 3.0,
        yaw_acc: 4.0,
        yaw_damp: 0.0,
        max_pitch: f32::from_bits(0x3F19_999A),
        pitch_accel: 1.5,
        max_roll_fwd: f32::from_bits(0x3E99_999A),
        max_roll_side: f32::from_bits(0x3ECC_CCCD),
        roll_accel: 1.0,
        low_speed_yaw_speed: 4.0,
        low_speed_limit: 15.0,
        hi_speed_yaw_loss: f32::from_bits(0x3E4C_CCCD),
        bank_speed_limit: 25.0,
        max_roll_bank: f32::from_bits(0x3E4C_CCCD),
        bank_yaw_amplification: 4.0,
        fwd_speed_no_input_inertia: f32::from_bits(0x3F19_999A),
        kick_back: 1,
    };
    assert_eq!(r.player, player);
    let ai = r.ai.expect("the AI record");
    assert_eq!(
        ai.flight_words().map(f32::to_bits),
        [
            0x41C8_0000, 0x41F0_0000, 0x4120_0000, 0x3F00_0000, 0x3F80_0000, 0x4000_0000, 0x41A0_0000, 0x4170_0000, 0x3F00_0000, 0x3FC0_0000, 0, 0, 0x3F80_0000, 0x3FC0_0000, 0, 0, 0, 0, 0, 0
        ]
    );
    assert_eq!((ai.mass, ai.kick_back), (0.0, 0));
}

/// Every template's `_BoatPhysics` reads by field name: 110 templates, and the `Speed Boat`'s
/// (`0x80006A22`) fields are the words of its `mercs2_probe we-template --class _BoatPhysics` row.
#[test]
fn template_boat_physics_reads_by_name() {
    use mercs2_formats::boat_physics::{template_boat_physics, BoatPhysics};
    let (_, c) = retail_worldentity();
    let we = WorldEntity::parse(&c).expect("typed parse");
    let all = template_boat_physics(&we).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(all.len(), 110);
    assert_eq!(
        all[&0x8000_6A22],
        BoatPhysics {
            mass: 8000.0,
            max_speed: 120.0,
            max_speed_reverse: 40.0,
            steering: 1.4,
            water_drag_side: 2.0,
            water_drag_fwd: 0.2,
            water_drag_up: 2.0,
            ang_damp_yaw: 2.5,
            out_of_water_gravity_factor_up: 2.0,
            out_of_water_gravity_factor_down: 2.0,
            engine_torque_multi_at_collision: 1.0,
            hull_friction: 0.3,
            ang_damp_roll: 8.0,
            ang_damp_pitch: 20.0,
            brake_drag: 3.0,
            no_speed_steering: 0.2,
            low_speed_steering: 2.0,
            low_speed_limit: 60.0,
            high_speed_steer_loss: 0.27,
            steer_inertia: 0.87,
            steer_no_input_inertia: 0.75,
            air_ctrl_steering: 4.0,
            engine_torque: 1000.0,
            engine_reverse_torque: 500.0,
            engine_inertia: 0.975,
            engine_torque_ratio: [1.0, 0.7, 0.6, 0.5],
            engine_torque_pos: [0.25, 0.5],
            roll_from_turning: 0.3,
            roll_inertia: 0.8,
            pitch_from_acceleration: 0.1,
            pitch_up_speed: 0.5,
            pitch_down_inertia: 0.98,
            spring_lo_speed_start_offset: 0.6,
            spring_lo_speed_end_offset: -0.1,
            spring_hi_speed_start_offset: 1.0,
            spring_hi_speed_end_offset: -0.1,
            spring_lo_speed_strength: 7.0,
            spring_hi_speed_strength: 6.0,
            spring_lo_speed_dampening: 1.0,
            spring_hi_speed_dampening: 0.5,
            hand_brake_inertia: 0.98,
            hand_brake_steer_boost: 1.5,
            hand_brake_anti_side_drag: 0.0,
            hand_brake_momentum_keep: 0.2,
            shallow_depth: 5.0,
            shallow_lin_damp: 0.5,
            shallow_ang_damp: 0.0,
            spring_water_smoothing: 0.5,
            collision_stabilization: 0.5,
            center_of_mass_offset: [0.0; 3],
            vis_rudder_bone: 0,
            vis_rudder_max_angle: 0.0,
            vis_rudder_inertia: 0.0,
            wake_offset: [0.0, 0.0, 1.0],
            wake_rate: 0.09,
            wake_speed: 6.0,
            wake_life_time: 4.0,
            wake_size: 0.35,
            num_samples_per_spring_x: 1,
            num_samples_per_spring_z: 1,
            flip_on_land_enable: true,
        }
    );
}

/// `[u32 template key][record]` rows of a gate table read from a memory capture of the retail game
/// (the notes repo's `vehicle_bodies/gate/records.py`).
fn gate_rows(table: &[u8], record: usize) -> Vec<(u32, &[u8])> {
    assert_eq!(table.len() % (4 + record), 0, "a whole number of {record}-byte rows");
    table.chunks_exact(4 + record).map(|r| (u32::from_le_bytes(r[..4].try_into().unwrap()), &r[4..])).collect()
}

fn le_words(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// Every `_CarPhysicsV2` record the port's native reader (`FUN_00638F80`) loads from the retail
/// worldentity is, byte for byte, the record the retail game holds in its `_CarPhysicsV2`
/// container: all 454 of the mid-mission capture's (the new-game and winch captures hold the same
/// 454). The by-name converter `FUN_00658F60` would differ at `+0xF0`, which it fills from a
/// second read of `TorqueFactorAtMinRPM`.
#[test]
fn template_car_physics_matches_the_captured_records() {
    use mercs2_formats::car_physics::{template_car_physics, RECORD_BYTES};
    let (_, c) = retail_worldentity();
    let we = WorldEntity::parse(&c).expect("typed parse");
    let all = template_car_physics(&we).unwrap_or_else(|e| panic!("{e}"));
    let rows = gate_rows(include_bytes!("../gate_data/vehicle_records/car_MM.bin"), RECORD_BYTES);
    assert_eq!(rows.len(), 454);
    assert_eq!(all.len(), rows.len(), "one record per template");
    for (key, want) in rows {
        let got = all.get(&key).unwrap_or_else(|| panic!("template 0x{key:08X}: no record"));
        assert_eq!(le_words(&got.words), want, "template 0x{key:08X}");
    }
}

/// Every `_CarWheel` record the port's native reader (`FUN_00639000`) loads is the captured
/// container's: 2,002 wheels, compared per template as sets. The order the capture's walk of the
/// container (`mercs2_probe dump-pool`) lists a template's wheels in is not the worldentity's record
/// order for every template (`0x8000A265` lists its last record first, `0x8000464D` does not); the
/// order a car takes its wheels in is its constructor's walk of the container.
#[test]
fn template_car_wheels_match_the_captured_records() {
    use mercs2_formats::car_physics::template_car_wheels;
    let (_, c) = retail_worldentity();
    let we = WorldEntity::parse(&c).expect("typed parse");
    let all = template_car_wheels(&we).unwrap_or_else(|e| panic!("{e}"));
    let rows = gate_rows(include_bytes!("../gate_data/vehicle_records/wheel_MM.bin"), 0x14);
    assert_eq!(rows.len(), 2002);
    let mut want: BTreeMap<u32, Vec<Vec<u8>>> = BTreeMap::new();
    for (key, rec) in rows {
        want.entry(key).or_default().push(rec.to_vec());
    }
    assert_eq!(all.len(), want.len(), "templates with wheels");
    for (key, mut recs) in want {
        let mut got: Vec<Vec<u8>> = all
            .get(&key)
            .unwrap_or_else(|| panic!("template 0x{key:08X}: no wheels"))
            .iter()
            .map(|w| le_words(&[w.susp_bone, w.vis_yaw_bone, w.vis_rot_bone, w.vis_pos_bone, w.axle]))
            .collect();
        got.sort();
        recs.sort();
        assert_eq!(got, recs, "template 0x{key:08X}");
    }
}

/// Every `_TankPhysics` record the port's native reader (`FUN_00639040`) loads is the captured
/// container's: 72.
#[test]
fn template_tank_physics_matches_the_captured_records() {
    use mercs2_formats::tank_physics::{template_tank_physics, RECORD_BYTES};
    let (_, c) = retail_worldentity();
    let we = WorldEntity::parse(&c).expect("typed parse");
    let all = template_tank_physics(&we).unwrap_or_else(|e| panic!("{e}"));
    let rows = gate_rows(include_bytes!("../gate_data/vehicle_records/tank_MM.bin"), RECORD_BYTES);
    assert_eq!(rows.len(), 72);
    assert_eq!(all.len(), rows.len(), "one record per template");
    for (key, want) in rows {
        let got = all.get(&key).unwrap_or_else(|| panic!("template 0x{key:08X}: no record"));
        assert_eq!(le_words(&got.words), want, "template 0x{key:08X}");
    }
}

/// The three flare templates' rows are the captured pool's (`FlareObject`, container `0x017BE4D8`): Flare0
/// `0x80008DC3`, Flare1 `0x80008DC6` (the speedboat's roll-bar lamps) and Flare2 `0x80008622` (the lamp posts).
#[test]
fn template_flares_match_the_captured_rows() {
    use mercs2_formats::render_node::template_flares;
    let (_, c) = retail_worldentity();
    let we = WorldEntity::parse(&c).expect("typed parse");
    let all = template_flares(&we).unwrap_or_else(|e| panic!("{e}"));
    for (k, r) in &all {
        println!("flare template 0x{k:08X}: {r:?}");
    }
    let row = |k: u32| *all.get(&k).unwrap_or_else(|| panic!("template 0x{k:08X}: no FlareObject"));
    let lamp = row(0x8000_8622);
    assert_eq!((lamp.colour, lamp.power), ([0.82, 0.81, 0.85], [1.0; 3]));
    assert_eq!((lamp.far_size[..2].to_vec(), lamp.near_size[..2].to_vec()), (vec![0.08, 0.08], vec![0.6, 0.6]));
    assert_eq!((lamp.near, lamp.far, lamp.spin, lamp.texture), (6.0, 40.0, 0.0, 0));
    let boat = row(0x8000_8DC6);
    assert_eq!((boat.colour, boat.power), ([0.82, 0.81, 0.85], [1.0; 3]));
    assert_eq!((boat.far_size[..2].to_vec(), boat.near_size[..2].to_vec()), (vec![0.01, 0.01], vec![0.4, 0.4]));
    assert_eq!((boat.near, boat.far, boat.spin, boat.texture), (4.0, 20.0, 0.0, 0));
    let first = row(0x8000_8DC3);
    assert_eq!(first.colour, [0.58, 0.56, 0.52]);
}
