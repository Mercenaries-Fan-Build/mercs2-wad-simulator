//! Gate A0: every capture's blend target (the to-buffer `0xDCDFB0`, table
//! `gate_data/n13_atmosphere/A_capture.tsv`) is one shipped `AtmosphereBase` record as
//! `mercs2_formats::atmosphere_base` reads it and `apply_to` writes it, every carried float bit for bit:
//! the record reader (`FUN_004ED6F0`) and the port's agree on each field, colour multiplier order
//! included.
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails when it is absent.

mod n13_atmosphere;

use mercs2_engine::asset::AssetSource;
use mercs2_engine::atmosphere_regions::AtmosphereRegionData;
use mercs2_formats::atmosphere::Atmosphere;
use mercs2_formats::atmosphere_base::AtmosphereBase;
use n13_atmosphere::{f, f4, Table, CAPTURES};

fn records() -> Vec<AtmosphereBase> {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let (_, ls) = mercs2_engine::worldutil::find_terrain_blocks(assets.base_mut()).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let data = AtmosphereRegionData::load(&ls, &mut assets, &templates.atmospheres).unwrap_or_else(|e| panic!("{e}"));
    let mut all = data.settings;
    all.extend(templates.atmospheres);
    assert_eq!(all.len(), 78, "56 layer records and 22 worldentity records");
    all
}

/// The floats the record writes into the look, by to-buffer offset (record at `+0x10`, colours at
/// `+0x300..`), against the port's `apply_to` of `r`.
fn misses(r: &AtmosphereBase, b: &[u32]) -> Vec<usize> {
    let mut a = Atmosphere::default();
    r.apply_to(&mut a);
    // `+0x14` (InterpolateTime), the blend's duration and not a field the look carries, is compared by
    // the test itself: MM's buffer holds 1.5 where its record ships 20, and that writer is not read.
    let mut pairs: Vec<(usize, f32)> = vec![(0x28, a.light_intensity), (0x2C, a.time)];
    pairs.extend(a.light_multiplier.iter().enumerate().map(|(i, &v)| (0x18 + 4 * i, v)));
    pairs.extend(a.ambient_color.iter().enumerate().map(|(i, &v)| (0x300 + 4 * i, v)));
    for (k, c) in a.ambient_cube.iter().enumerate() {
        pairs.extend(c.iter().enumerate().map(|(i, &v)| (0x310 + 16 * k + 4 * i, v)));
    }
    pairs.extend(a.rim_color.iter().enumerate().map(|(i, &v)| (0x370 + 4 * i, v)));
    let s = &a.scatter;
    let tail = [s.henyey_greenstein, s.turbinity, s.inscattering, s.extinction, s.beta_ray, s.beta_mie];
    pairs.extend(tail.iter().enumerate().map(|(i, &v)| (0x84 + 4 * i, v)));
    pairs.extend([(0x9C, a.atmosphere_limit), (0xA0, a.atmosphere_force), (0xA4, a.haze_limit), (0xA8, a.haze_force)]);
    let mut out: Vec<usize> = pairs.into_iter().filter(|&(off, v)| v.to_bits() != f(b, off).to_bits()).map(|(off, _)| off).collect();
    if r.name != b[0x10 / 4] {
        out.push(0x10);
    }
    out
}

#[test]
fn every_blend_target_is_one_record_as_the_port_reads_it() {
    let all = records();
    let t = Table::load();
    for cap in CAPTURES {
        let b = t.words(cap, "to", "");
        let hits: Vec<&AtmosphereBase> = all.iter().filter(|r| misses(r, &b).is_empty()).collect();
        // Several entities can carry identical records; every hit must be the same values.
        assert!(!hits.is_empty(), "{cap}: no record reproduces the to-buffer; nearest misses {:?}",
            all.iter().map(|r| misses(r, &b)).min_by_key(|m| m.len()));
        let name = hits[0].name;
        println!(
            "[n13] {cap}: to-buffer = record 0x{name:08X} ({} record(s), entities {:08X?}), LightTime {}, buffer InterpolateTime {} vs record {:?}",
            hits.len(),
            hits.iter().map(|r| r.entity_key).collect::<Vec<_>>(),
            f(&b, 0x2C),
            f(&b, 0x14),
            hits.iter().map(|r| r.interpolate_time).collect::<Vec<_>>()
        );
        assert!(hits.iter().all(|r| r.name == name), "{cap}");
        let duration = if cap == "MM" { 1.5 } else { hits[0].interpolate_time };
        assert_eq!(f(&b, 0x14), duration, "{cap}: the to-buffer's InterpolateTime");
        // The rim colour carries its multiplier on alpha too (NG 1.12 in the light block).
        assert_eq!(f4(&b, 0x370), hits[0].rim_color, "{cap}");
    }
}

/// The monochrome ramp table (`+0x380` of the blend's to-buffer, `FUN_004ED1B0`) the new-game capture
/// holds is, byte for byte, the table the port builds from the `Gradient0..4_Index1/Index2/Color1/Color2`
/// fields of the shipped record that capture's blend target is (`gate_data/n13_atmosphere/G_monochrome.tsv`,
/// row `to`, 1024 bytes of buffer `0xDCE330`).
#[test]
fn the_new_game_ramp_table_is_built_from_its_record() {
    let all = records();
    let t = Table::load();
    let b = t.words("NG", "to", "");
    let hits: Vec<&AtmosphereBase> = all.iter().filter(|r| misses(r, &b).is_empty()).collect();
    assert!(!hits.is_empty());
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/n13_atmosphere/G_monochrome.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let row = text.lines().find(|l| l.starts_with("to\t")).expect("a `to` row");
    let hex = row.split('\t').nth(1).expect("the hex column");
    let want: Vec<u8> = (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).expect("hex")).collect();
    assert_eq!(want.len(), 1024);
    for r in &hits {
        let diff: Vec<usize> = (0..1024).filter(|&i| r.monochrome.0[i] != want[i]).collect();
        assert!(diff.is_empty(), "record 0x{:08X} of entity 0x{:08X}: {} of 1024 table bytes differ, first at {:?}", r.name, r.entity_key, diff.len(), &diff[..diff.len().min(8)]);
    }
    println!("[n13] NG ramp table: {} record(s) rebuild all 1024 bytes", hits.len());
}
