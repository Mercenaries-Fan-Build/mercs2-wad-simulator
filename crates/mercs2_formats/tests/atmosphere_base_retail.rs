//! The retail `AtmosphereBase` records and the region polygon they apply in, read by
//! `mercs2_formats::atmosphere_base` and `mercs2_formats::lineregion`.
//!
//! * Block 29 (`layers_static`) carries one `AtmosphereBase` group: 185 fields, 740-byte payloads,
//!   56 records on 40 region entities, every one of which has a `default`.
//! * `rgn_atmo_carmonaislandrain` (key `0x000CC5DC`) has `default` and `night`; `night` holds the
//!   values the decoded record lists (LightIntensity 0.55, LightTime 0.1, InterpolateTime 20,
//!   AmbientColor `0xFFC4A29D` × 1).
//! * Its `LineRegion` names `lineregion` `0xB32EACF8`, a polygon in the resident block.
//!
//! Game-gated: built by the `retail` feature, reads the `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails if it is absent.

use std::collections::BTreeSet;
use std::fs::File;
use std::path::Path;

use mercs2_formats::atmosphere_base::{atmosphere_bases, CLASS};
use mercs2_formats::ffcs::load_ffcs_archive;
use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_formats::sges::decompress_block;
use mercs2_formats::types::TYPE_HASH_LINEREGION;
use mercs2_formats::ucfx::{extract_chunk_body, parse_block_entry_table};

const LAYERS_STATIC_BLOCK: u16 = 29;
const RESIDENT_BLOCK: u16 = 3185;
const CARMONA_RAIN: u32 = 0x000C_C5DC;
const CARMONA_RAIN_REGION: u32 = 0xB32E_ACF8;

fn open() -> (File, mercs2_formats::ffcs::FfcsArchive) {
    let wad = mercs2_formats::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR")))
        .unwrap_or_else(|e| panic!("{e}"));
    let mut f = File::open(&wad).expect("open vz.wad");
    let size = f.metadata().expect("stat vz.wad").len();
    let archive = load_ffcs_archive(&mut f, size).expect("read FFCS");
    (f, archive)
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-5
}

#[test]
fn the_retail_atmosphere_settings_read_by_field_name() {
    let (mut f, archive) = open();
    assert!(
        archive.paths[LAYERS_STATIC_BLOCK as usize].ends_with(r"\VZ\layers_static_P000_Q3.block"),
        "{}",
        archive.paths[LAYERS_STATIC_BLOCK as usize]
    );
    let ls = decompress_block(&mut f, &archive.indx, LAYERS_STATIC_BLOCK).expect("decompress layers_static");

    // One group, the schema the records were decoded against.
    let (containers, issues) = mercs2_formats::ucfx::placement_containers(&ls, CLASS);
    assert!(issues.is_empty(), "{issues:?}");
    let groups: Vec<_> = containers
        .iter()
        .flat_map(|c| mercs2_formats::schema::parse_comp_groups(c))
        .filter(|g| g.name.as_deref() == Some(CLASS))
        .collect();
    assert_eq!(groups.len(), 1);
    let schema = groups[0].schema().expect("schm");
    assert_eq!((schema.fields.len(), schema.payload_stride), (185, 740));

    let recs = atmosphere_bases(&ls).expect("AtmosphereBase");
    assert_eq!(recs.len(), 56);
    let default = pandemic_hash_m2("default");
    let night = pandemic_hash_m2("night");
    let keys: BTreeSet<u32> = recs.iter().map(|r| r.entity_key).collect();
    let with_default: BTreeSet<u32> = recs.iter().filter(|r| r.name == default).map(|r| r.entity_key).collect();
    assert_eq!(keys.len(), 40);
    assert_eq!(with_default, keys, "every region has a default");

    let carmona: Vec<_> = recs.iter().filter(|r| r.entity_key == CARMONA_RAIN).collect();
    let names: BTreeSet<u32> = carmona.iter().map(|r| r.name).collect();
    assert_eq!(names, BTreeSet::from([default, night]));
    let n = carmona.iter().find(|r| r.name == night).expect("night");
    assert!(near(n.light_intensity, 0.55), "{}", n.light_intensity);
    assert!(near(n.light_time, 0.1), "{}", n.light_time);
    assert!(near(n.interpolate_time, 20.0), "{}", n.interpolate_time);
    let want = [157.0 / 255.0, 162.0 / 255.0, 196.0 / 255.0, 1.0];
    assert!(n.ambient_color.iter().zip(want).all(|(a, b)| near(*a, b)), "{:?}", n.ambient_color);
    let d = carmona.iter().find(|r| r.name == default).expect("default");
    assert!(near(d.light_intensity, 0.75), "{}", d.light_intensity);

    // Its region polygon.
    let words = mercs2_formats::placement::component_words(&ls, "LineRegion").expect("LineRegion");
    let region: Vec<u32> = words.iter().filter(|(k, _)| *k == CARMONA_RAIN).map(|(_, a)| *a).collect();
    assert_eq!(region, [CARMONA_RAIN_REGION]);
    assert!(archive.paths[RESIDENT_BLOCK as usize].ends_with(r"\VZ\resident_P000_Q3.block"));
    let res = decompress_block(&mut f, &archive.indx, RESIDENT_BLOCK).expect("decompress resident");
    let (_n, entries) = parse_block_entry_table(&res);
    let mut pos = 4 + 16 * entries.len();
    let mut found = Vec::new();
    for e in &entries {
        let end = pos + e.chunk_size as usize;
        if e.type_hash == TYPE_HASH_LINEREGION && e.name_hash == CARMONA_RAIN_REGION {
            found.push(res[pos..end].to_vec());
        }
        pos = end;
    }
    assert_eq!(found.len(), 1, "one lineregion 0x{CARMONA_RAIN_REGION:08X}");
    let body = extract_chunk_body(&found[0], b"data").expect("data chunk");
    let points = mercs2_formats::lineregion::points(&body).expect("polygon");
    assert!(points.len() >= 3, "{} points", points.len());
}
