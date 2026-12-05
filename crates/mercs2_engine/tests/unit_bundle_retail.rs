//! Gate P5: the unit bundle map of the first build (`0x4E9A20`, `mercs2_formats::unit_bundle`), built from the
//! shipped worldentity, against the map the captures `20261103_new-game-first-mission-start` and
//! `20261021_chris-jacobs-mid-mission` hold (equal in both): `gate_data/population/p5_unit_bundles.tsv`, extracted
//! by the population notes' `gates/p5_unit_bundles_capture.py`. Every bundle's order, map slot, unit, head words,
//! label flag and sorted references equal.
//!
//! Game-gated: built by the `retail` feature, reads the `vz.wad` named by the repo-root `.mercs2-local.toml`
//! (with the patch WADs `AssetSource::discover` mounts beside it), and fails when it is absent.

use mercs2_engine::asset::AssetSource;
use mercs2_engine::population::lists::KeySet;
use mercs2_formats::unit_bundle::{first_build_units, AssetRef, BundleSource};
use mercs2_formats::worldentity::{WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH};

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s}: {e}"))
}

fn refs_of(s: &str) -> Vec<AssetRef> {
    s.split(',')
        .filter(|s| !s.is_empty())
        .map(|r| {
            let (k, t) = r.split_once(':').unwrap_or_else(|| panic!("{r}"));
            AssetRef { key: hex(k), type_hash: hex(t) }
        })
        .collect()
}

fn show(v: &[AssetRef]) -> String {
    v.iter().map(|r| format!("{:08X}:{:08X}", r.key, r.type_hash)).collect::<Vec<_>>().join(",")
}

/// The bundle map's slots (`0x16E8B00`, `0x4EA9A0`).
const MAP_SLOTS: usize = 0x200;

#[test]
fn the_first_build_is_the_captures_bundle_map() {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let we = assets.ecs_container(WORLDENTITY_TYPE_HASH, RETAIL_WORLDENTITY_NAME_HASH).unwrap().expect("the worldentity");
    let we = WorldEntity::parse(&we).unwrap_or_else(|e| panic!("worldentity: {e}"));
    let units = first_build_units(&we).unwrap_or_else(|e| panic!("{e}"));
    let source = BundleSource::from_worldentity(&we).unwrap_or_else(|e| panic!("{e}"));
    let mut map = KeySet::new(MAP_SLOTS);
    for (i, &u) in units.iter().enumerate() {
        map.insert(u, i, "0x4EA9A0").unwrap_or_else(|e| panic!("{e}"));
    }
    let table = include_str!("../gate_data/population/p5_unit_bundles.tsv");
    let mut rows = 0;
    let mut most = 0;
    let mut bad = Vec::new();
    for line in table.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split('\t').collect();
        assert_eq!(f.len(), 7, "{line}");
        let (order, slot, unit) = (f[0].parse::<usize>().unwrap(), f[1].parse::<usize>().unwrap(), hex(f[2]));
        assert_eq!(units.get(order), Some(&unit), "bundle {order}");
        assert_eq!(map.find(unit), Some(slot), "unit 0x{unit:08X}: map slot");
        let b = source.bundle(unit).unwrap_or_else(|e| panic!("{e}"));
        let head = b.head.map_or([0, 0], |h| [h.key, h.type_hash]);
        assert_eq!([head[0], head[1], b.labelled as u32], [hex(f[3]), hex(f[4]), hex(f[5])], "unit 0x{unit:08X}: head");
        let want = refs_of(f[6]);
        if b.refs != want {
            bad.push(format!("bundle {order} unit 0x{unit:08X}: port {} capture {}", show(&b.refs), show(&want)));
        }
        most = most.max(source.gather(unit).unwrap_or_else(|e| panic!("{e}")).len());
        rows += 1;
    }
    assert!(bad.is_empty(), "{} of {rows} bundles' references differ:\n{}", bad.len(), bad.join("\n"));
    // what 0x4E9C00 wrote, in its order, run on the mid-mission capture's containers by the notes emulator
    let mut gathers = 0;
    for line in include_str!("../gate_data/population/p5_unit_gathers.tsv").lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split('\t').collect();
        assert_eq!(f.len(), 4, "{line}");
        let (order, unit, n) = (f[0].parse::<usize>().unwrap(), hex(f[1]), f[2].parse::<usize>().unwrap());
        assert_eq!(units.get(order), Some(&unit), "gather {order}");
        let want = refs_of(f[3]);
        assert_eq!(want.len(), n, "{line}");
        let got = source.gather(unit).unwrap_or_else(|e| panic!("{e}"));
        if got != want {
            bad.push(format!("gather {order} unit 0x{unit:08X}: port {} emulator {}", show(&got), show(&want)));
        }
        gathers += 1;
    }
    assert!(bad.is_empty(), "{} of {gathers} gathers differ:\n{}", bad.len(), bad.join("\n"));
    assert_eq!(gathers, units.len());
    // Every reference resolves in the archives except the models of two units of "Spawnlist (CHI BasePeds)"
    // (0x80008BA1): "Chinese Medic" and "Chinese Airborne". No archive carries a chunk of either name; retail's
    // request leaves such an asset in state 3 (0x4E974F), so its unit is never ready.
    let mut seen = std::collections::BTreeSet::new();
    let mut missing = Vec::new();
    for &u in &units {
        let b = source.bundle(u).unwrap_or_else(|e| panic!("{e}"));
        for r in b.refs.iter().chain(b.head.iter()) {
            if seen.insert(*r) && assets.resolve(r.type_hash, r.key).unwrap_or_else(|e| panic!("{e}")).is_none() {
                missing.push((u, r.key, r.type_hash));
            }
        }
    }
    let model = mercs2_formats::types::TYPE_HASH_MODEL;
    assert_eq!(missing, [(0x8000_81B1, 0x5C78_0BF8, model), (0x8000_82B9, 0xF41C_C4EC, model)], "{} references", seen.len());
    println!("[p5] {} distinct references; the archives carry all but 2", seen.len());
    assert_eq!(rows, units.len(), "the first build has {} units, the captures {rows}", units.len());
    println!("[p5] {rows} unit bundles equal the captures' map; 0x4E9C00 writes at most {most} of its room of 100");
}

/// `UnitAssets` on the asset layer: a unit is ready once every reference is resident, its holds count by priority and
/// its release drops them; a unit whose model ships in no archive ("Chinese Medic") is never ready, with no error and
/// one report; unit 0 has no bundle.
#[test]
fn unit_assets_hold_and_release_a_bundle() {
    use mercs2_engine::population::UnitAssets;
    use mercs2_engine::unit_assets::{UnitAssetsView, UnitBundles, HEAD_PRIORITY, REFERENCE_PRIORITY};
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let we = assets.ecs_container(WORLDENTITY_TYPE_HASH, RETAIL_WORLDENTITY_NAME_HASH).unwrap().expect("the worldentity");
    let we = WorldEntity::parse(&we).unwrap_or_else(|e| panic!("worldentity: {e}"));
    let source = BundleSource::from_worldentity(&we).unwrap_or_else(|e| panic!("{e}"));
    let mut bundles = UnitBundles::from_worldentity(&we).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(bundles.len(), 386);
    // the first build's first unit, and "Chinese Medic"
    let units = first_build_units(&we).unwrap_or_else(|e| panic!("{e}"));
    const MEDIC: u32 = 0x8000_81B1;
    const AIRBORNE: u32 = 0x8000_82B9;
    let unit = *units.iter().find(|&&u| u != MEDIC && u != AIRBORNE).expect("a unit");
    let g = source.bundle(unit).unwrap_or_else(|e| panic!("{e}"));
    assert!(!g.refs.is_empty());
    println!("[p5] holding unit 0x{unit:08X}: {} references, labelled {}", g.refs.len(), g.labelled);
    {
        let mut v = UnitAssetsView { bundles: &mut bundles, source: &mut assets };
        assert_eq!(v.has_bundle(0), Ok(false));
        assert_eq!(v.has_bundle(unit), Ok(true));
        v.request(unit).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(v.ready(unit), Ok(true), "every reference resident after the request");
        v.request(MEDIC).unwrap_or_else(|e| panic!("{e}"));
        v.request(MEDIC).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(v.ready(MEDIC), Ok(false), "a model in no archive: never ready");
    }
    assert_eq!(bundles.never_ready().iter().copied().collect::<Vec<u32>>(), [MEDIC], "one report for the medic");
    let registry_held = |a: &AssetSource, r: &AssetRef| a.held_asset(r.type_hash, r.key);
    for r in &g.refs {
        assert!(registry_held(&assets, r)[REFERENCE_PRIORITY] >= 1, "0x{:08X} held at 3", r.key);
    }
    if let Some(h) = g.head.filter(|_| g.labelled) {
        assert!(registry_held(&assets, &h)[HEAD_PRIORITY] >= 1);
    }
    let mut v = UnitAssetsView { bundles: &mut bundles, source: &mut assets };
    v.release(unit).unwrap_or_else(|e| panic!("{e}"));
    v.release(MEDIC).unwrap_or_else(|e| panic!("{e}"));
    v.release(MEDIC).unwrap_or_else(|e| panic!("{e}"));
    assert!(v.release(unit).is_err(), "a release past the last request");
    for r in &g.refs {
        assert_eq!(registry_held(&assets, r), [0; mercs2_engine::registry::ASSET_PRIORITIES], "0x{:08X} released", r.key);
    }
}
