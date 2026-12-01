//! [`mercs2_engine::layers`] and [`mercs2_engine::level_scripts`] over the retail `vz` level: the catalog
//! of its 925 layers, the layers its master script and a save load, and what its scripts say of each.
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails when it is absent.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use mercs2_engine::asset::AssetSource;
use mercs2_engine::layer_roles::Roles;
use mercs2_engine::layers::{catalog, name_rows, LayerRow, Lifecycle, MasterLayers};
use mercs2_engine::level_scripts::{LevelScripts, Mission, Target};
use mercs2_formats::hash::pandemic_hash_m2 as m2;

struct Retail {
    rows: Vec<LayerRow>,
    master: MasterLayers,
    scripts: LevelScripts,
    targets: Vec<Target>,
    missions: Vec<Mission>,
}

fn retail() -> &'static Retail {
    static RETAIL: OnceLock<Retail> = OnceLock::new();
    RETAIL.get_or_init(|| {
        let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
        let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
        // The retail archives alone: a `vz-patch.wad` beside them is a mod's.
        let english = std::path::Path::new(&path).with_file_name("English.wad");
        let loading = std::path::Path::new(&path).with_file_name("Loading.wad");
        let others = [loading, english].map(|p| p.to_str().expect("a UTF-8 path").to_string());
        let mut assets = AssetSource::open(&path, &others).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(assets.paths().len(), 3, "{:?}", assets.paths());
        let mut rows = catalog(&mut assets).unwrap_or_else(|e| panic!("{e}"));
        let scripts = LevelScripts::read(&mut assets).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(scripts.failed, [], "scripts that do not read");
        let master = scripts.get("vz").expect("the vz master script").master().unwrap_or_else(|e| panic!("vz: {e}"));
        let named = scripts.names(&rows.iter().map(|r| r.hash).collect());
        name_rows(&mut rows, named.values().map(String::as_str));
        let (targets, missions) = (scripts.targets(), scripts.missions());
        assert_eq!((targets.failed, missions.failed), (Vec::new(), Vec::new()), "scripts that do not run");
        Retail { rows, master, scripts, targets: targets.found, missions: missions.found }
    })
}

fn row(name: &str) -> &'static LayerRow {
    retail().rows.iter().find(|r| r.hash == m2(name)).unwrap_or_else(|| panic!("no layer {name}"))
}

#[test]
fn the_catalog_holds_every_layer_and_every_placed_entity() {
    let rows = &retail().rows;
    assert_eq!(rows.len(), 925);
    assert_eq!(rows.iter().map(|r| r.entities).sum::<usize>(), 101_299);
}

#[test]
fn a_layers_row_is_what_it_holds() {
    let l = row("vz_state_mar_city_pristine");
    assert_eq!((l.entities, l.models, l.home.block), (330, 246, 594));
    assert_eq!(row("vz_car_city").entities, 5848);
    assert_eq!(row("vz_terrain").entities, 400);
    assert!(row("english_base").bounds.is_none());
}

/// The layers whose name is in no block path and no script: the workshop's name table has them.
const TABLE_NAMES: [&str; 4] = ["vz_angel_falls_base", "vz_angel_falls_scrub", "vz_chi_job005_b", "vz_gur_job012_e"];

/// Block 29 is named `layers_static`, so its layers' names are the scripts' or the name table's.
#[test]
fn every_layer_but_four_has_its_name_from_the_archives() {
    let unnamed: Vec<_> = retail().rows.iter().filter(|r| r.name.is_none()).collect();
    let got: BTreeSet<u32> = unnamed.iter().map(|r| r.hash).collect();
    assert_eq!(got, TABLE_NAMES.map(m2).into());
    assert!(unnamed.iter().all(|r| r.home.block == 29));
    assert!(retail().rows.iter().all(|r| r.name.as_deref().is_none_or(|n| m2(n) == r.hash)));
}

#[test]
fn the_masters_lists_are_retails() {
    let m = &retail().master;
    assert_eq!((m.statics.len(), m.dynamics.len()), (170, 246));
}

fn entities(on: &BTreeSet<u32>) -> usize {
    retail().rows.iter().filter(|l| on.contains(&l.hash)).map(|l| l.entities).sum()
}

#[test]
fn a_new_game_is_421_layers() {
    let r = retail();
    let on = r.master.new_game("vz", &r.rows);
    assert_eq!((on.len(), entities(&on)), (421, 75_263));
}

#[test]
fn a_save_is_its_dynamic_layers_and_the_ones_that_stay() {
    let r = retail();
    let path = mercs2_formats::game_paths::save_fixtures().join("Mattias Nilsson_6A0E523C.profile");
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let layers = mercs2_formats::save::parse(&bytes).and_then(|p| p.save_state()).unwrap_or_else(|e| panic!("{e}")).layers;
    let on = r.master.with_dynamic("vz", &r.rows, &layers);
    assert_eq!((layers.len(), on.len(), entities(&on)), (238, 413, 76_040));
}

#[test]
fn every_layer_has_one_lifecycle() {
    let r = retail();
    let of = Lifecycle::of("vz", &r.rows, &r.master, &r.scripts, &r.targets, &r.missions);
    let mut got: BTreeMap<Lifecycle, (usize, usize)> = BTreeMap::new();
    for l in &r.rows {
        let n = got.entry(of[&l.hash]).or_default();
        *n = (n.0 + 1, n.1 + l.entities);
    }
    let want = BTreeMap::from([
        (Lifecycle::Static, (170, 60_737)),
        (Lifecycle::Root, (1, 58)),
        (Lifecycle::NewGame, (246, 11_963)),
        (Lifecycle::Story, (96, 9_044)),
        (Lifecycle::Mission, (304, 13_965)),
        (Lifecycle::StaticBlock, (4, 2_505)),
        (Lifecycle::Unrequested, (104, 3_027)),
    ]);
    assert_eq!(got, want);
}

/// The slots the job and outpost classes read (`mrxtaskjobdestroyset.lua`, `mrxtaskjobverifyset.lua`,
/// `mrxtaskcontractoutpost.lua`).
const SLOTS: [&str; 6] = ["sPristineLayer", "sStagingLayer", "sDefenseLayer", "sDestroyedLayer", "sCapturedLayer", "sVerifiedLayer"];

#[test]
fn the_slots_of_every_job_and_outpost_are_read() {
    let r = retail();
    let bound = |t: &Target| -> BTreeMap<String, u32> {
        t.slots.iter().filter(|(k, _)| SLOTS.contains(&k.as_str())).map(|(k, n)| (k.clone(), m2(n))).collect()
    };
    let subjects: BTreeSet<_> = r.targets.iter().map(bound).collect();
    let layers: BTreeSet<u32> = subjects.iter().flat_map(|s| s.values().copied()).collect();
    let scripts: BTreeSet<&str> = r.targets.iter().map(|t| t.script.as_str()).collect();
    // Two sites of ChiJob006 have 8 and 3 targets with the same layers.
    assert_eq!((scripts.len(), r.targets.len(), subjects.len(), layers.len()), (24, 133, 124, 409));
    let none: Vec<_> = (1..=5).map(|n| m2(&format!("vz_state_alljob009_0{n}"))).collect();
    assert!(layers.iter().all(|h| none.contains(h) != r.rows.iter().any(|l| l.hash == *h)));
    let t = r.targets.iter().find(|t| t.name == "GurJob012_03_Target").expect("a target its script names as it runs");
    assert_eq!(t.slots["sStagingLayer"], "vz_State_GurJob012_03_staging");
}

/// The card's example: who loads and removes a layer.
#[test]
fn a_layers_sites_are_where_the_scripts_name_it() {
    let h = m2("vz_state_mar_city_pristine");
    let sites = retail().scripts.sites(&BTreeSet::from([h]));
    let scripts: Vec<&str> = sites[&h].iter().map(|s| s.script.as_str()).collect();
    assert_eq!(scripts, ["chicon002", "vz", "wifmissionflow"]);
    assert!(sites[&h].iter().all(|s| s.line.is_some()));
}

#[test]
fn every_layer_has_a_role() {
    let r = retail();
    let mut rows = r.rows.clone();
    name_rows(&mut rows, TABLE_NAMES);
    let roles = Roles::shipped();
    let of = roles.of("vz", &rows, &r.targets);
    let mut got: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for l in &rows {
        let role = of[&l.hash].unwrap_or_else(|| panic!("no role for {:?}", l.name));
        let n = got.entry(role).or_default();
        *n = (n.0 + 1, n.1 + l.entities);
    }
    assert_eq!(got.len(), roles.names().len(), "a role no layer has");
    let want = BTreeMap::from([
        ("Terrain", (2, 800)),
        ("Level root", (3, 58)),
        ("Area", (24, 41_709)),
        ("Job sites", (82, 10_978)),
        ("Faction sites", (6, 2_107)),
        ("Roads", (15, 4_923)),
        ("Scrub", (9, 1_123)),
        ("Foliage", (9, 145)),
        ("Far stand-ins", (10, 438)),
        ("Billboards", (7, 414)),
        ("Regions", (4, 178)),
        ("Locations", (4, 239)),
        ("Sound", (1, 187)),
        ("Test", (3, 133)),
        ("Pristine", (156, 4_342)),
        ("Staging", (127, 9_468)),
        ("Defenses", (129, 3_884)),
        ("Destroyed", (69, 568)),
        ("Captured", (17, 1_004)),
        ("Hostiles", (3, 67)),
        ("Act", (37, 1_600)),
        ("Aftermath", (7, 571)),
        ("Free roam", (20, 4_510)),
        ("Mission", (65, 6_505)),
        ("Mission part", (76, 3_287)),
        ("Difficulty", (16, 365)),
        ("Co-op split", (7, 107)),
        ("Interior", (5, 182)),
        ("Cinematic", (1, 600)),
        ("Stand-in pair", (3, 7)),
        ("Residue", (8, 800)),
    ]);
    assert_eq!(got, want);
}
