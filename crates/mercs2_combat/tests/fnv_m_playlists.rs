//! The reader of the `MusicSource` rows against the shipped `vz.wad`: the template records of the resident
//! `worldentity`, and the objects of the shipped layers that carry one, with the playlist each names.
#![cfg(feature = "retail")]

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;

use mercs2_combat::stats::{read_music_sources, read_placed_music_sources, MusicSourceRow};
use mercs2_formats::be_to_le::ecs::{is_compact, ComponentSchemas};
use mercs2_formats::ffcs::load_ffcs_archive;
use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_formats::placement::{component_payloads, placed_entities};
use mercs2_formats::sges::decompress_block;
use mercs2_formats::types::TYPE_ID_LAYER;
use mercs2_formats::ucfx::parse_block_entry_table;
use mercs2_formats::worldentity::{WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH};

/// The layer container's type hash.
const LAYER_TYPE_HASH: u32 = 0xE6B8_1A54;

/// The playlists `mrxsoundbootstrap.lua` adds (lines 109 to 183), one name an `AddMusicPlaylist` call.
const PLAYLISTS: [&str; 20] = [
    "mu_src_radio",
    "mu_src_civ",
    "mu_src_gr_01",
    "mu_src_plav_op_01",
    "mu_src_pmc_hq_01",
    "mu_src_pr_hq_01",
    "mu_src_up_hq_01",
    "mu_src_up_op_01",
    "mu_src_al_hq_01",
    "mu_src_al_op_01",
    "mu_src_ch_hq_01",
    "mu_src_ch_op_01",
    "mu_src_oc_hq_01",
    "mu_src_oc_hq_01",
    "mu_src_al_op_01_contact",
    "mu_src_ch_op_01_contact",
    "mu_src_plav_op_01_contact",
    "mu_src_oc_hq_01_contact",
    "mu_src_oc_op_01_contact",
    "mu_mission_pircon002_02",
];

/// The container of the asset `name` of type `type_hash` in the decompressed block `dec`.
fn entry(dec: &[u8], type_hash: u32, name: u32) -> Option<&[u8]> {
    let (_, entries) = parse_block_entry_table(dec);
    let mut pos = 4 + 16 * entries.len();
    for e in &entries {
        let end = pos + e.chunk_size as usize;
        if e.type_hash == type_hash && e.name_hash == name {
            return dec.get(pos..end);
        }
        pos = end;
    }
    None
}

#[test]
fn music_source_rows_of_the_shipped_world() {
    let wad = mercs2_formats::game_paths::local_config_vz_wad(std::path::Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"));
    let mut f = File::open(&wad).unwrap_or_else(|e| panic!("{}: {e}", wad.display()));
    let size = f.metadata().expect("stat vz.wad").len();
    let archive = load_ffcs_archive(&mut f, size).expect("read FFCS");
    let row = archive.aset.iter().find(|a| a.asset_hash == RETAIL_WORLDENTITY_NAME_HASH).expect("the worldentity's ASET row");
    let dec = decompress_block(&mut f, &archive.indx, row.block_index()).expect("decompress");
    let container = entry(&dec, WORLDENTITY_TYPE_HASH, RETAIL_WORLDENTITY_NAME_HASH).expect("the worldentity chunk");
    let we = WorldEntity::parse(container).unwrap_or_else(|e| panic!("worldentity: {e}"));
    let templates = read_music_sources(&we).unwrap_or_else(|e| panic!("{e}"));
    let template_names: BTreeMap<u32, String> = we.names().expect("names").into_iter().flat_map(|(n, keys)| keys.iter().map(move |&k| (k, n.clone()))).collect();

    let playlist_names: BTreeMap<u32, &str> = PLAYLISTS.iter().map(|n| (pandemic_hash_m2(n), *n)).collect();
    let name_of = |hash: u32| playlist_names.get(&hash).map_or_else(|| format!("0x{hash:08X} (never added)"), |n| (*n).to_string());
    for (k, r) in &templates {
        println!("template 0x{k:08X} {:?}: playlist {} radius {}", template_names.get(k), name_of(r.playlist), r.radius);
    }

    let schemas = ComponentSchemas::from_vz_wad(&wad).expect("component schemas");
    let layers: BTreeSet<(u32, u32)> = archive.aset.iter().filter(|a| a.type_id == TYPE_ID_LAYER).map(|a| (a.asset_hash, u32::from(a.block_index()))).collect();
    let mut placed: Vec<(u32, u32, u32, bool, MusicSourceRow)> = Vec::new();
    let mut blocks: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
    for &(layer, block) in &layers {
        let dec = blocks.entry(block).or_insert_with(|| decompress_block(&mut f, &archive.indx, block as u16).expect("decompress"));
        let c = entry(dec, LAYER_TYPE_HASH, layer).unwrap_or_else(|| panic!("layer 0x{layer:08X}: not in its block"));
        let c = if is_compact(c) { schemas.inflate(c).unwrap_or_else(|e| panic!("layer 0x{layer:08X}: {e}")) } else { c.to_vec() };
        let own = read_placed_music_sources(&c).unwrap_or_else(|e| panic!("layer 0x{layer:08X}: {e}"));
        // The same records walked by the other reader of a placement block.
        let walked: Vec<u32> = component_payloads(&c, "MusicSource").unwrap_or_else(|e| panic!("layer 0x{layer:08X}: {e}")).into_iter().map(|(k, _)| k).collect();
        assert_eq!(walked.len(), own.len(), "layer 0x{layer:08X}: records");
        assert!(walked.iter().all(|k| own.contains_key(k)), "layer 0x{layer:08X}: keys");
        for e in placed_entities(&c).unwrap_or_else(|e| panic!("layer 0x{layer:08X}: {e}")) {
            let record = own.get(&e.key).map(|r| (true, *r)).or_else(|| templates.get(&e.parent).map(|r| (false, *r)));
            if let Some((is_own, r)) = record {
                placed.push((layer, e.key, e.parent, is_own, r));
            }
        }
    }
    for (layer, key, parent, is_own, r) in &placed {
        println!(
            "layer 0x{layer:08X} object 0x{key:08X} template 0x{parent:08X} {:?} {}: playlist {} radius {}",
            template_names.get(parent),
            if *is_own { "own record" } else { "template's record" },
            name_of(r.playlist),
            r.radius
        );
    }
    let mut by_playlist: BTreeMap<String, usize> = BTreeMap::new();
    for p in &placed {
        *by_playlist.entry(name_of(p.4.playlist)).or_default() += 1;
    }
    let own_records = placed.iter().filter(|p| p.3).count();
    println!("{} template records; {} layers; {} placed objects, {own_records} with a record of their own; by playlist {by_playlist:?}", templates.len(), layers.len(), placed.len());
    assert_eq!((templates.len(), placed.len(), own_records), (14, 62, 41), "template records, placed objects, own records");
    assert_eq!(placed.iter().map(|p| p.1).collect::<BTreeSet<_>>().len(), placed.len(), "each object once");
    let want = [
        ("mu_mission_pircon002_02", 1),
        ("mu_src_al_op_01", 10),
        ("mu_src_ch_op_01", 9),
        ("mu_src_civ", 1),
        ("mu_src_gr_01", 5),
        ("mu_src_plav_op_01", 5),
        ("mu_src_pmc_hq_01", 4),
        ("mu_src_pr_hq_01", 6),
        ("mu_src_radio", 11),
        ("mu_src_up_op_01", 10),
    ];
    assert_eq!(by_playlist, want.iter().map(|&(n, c)| (n.to_string(), c)).collect::<BTreeMap<_, _>>(), "objects by playlist");
    assert!(templates.values().all(|r| playlist_names.contains_key(&r.playlist)), "every template's playlist is one the scripts add");
    let radii: BTreeSet<u32> = placed.iter().map(|p| p.4.radius.to_bits()).collect();
    assert_eq!(radii, [25.0f32, 50.0, 125.0].iter().map(|r| r.to_bits()).collect(), "radii");
}
