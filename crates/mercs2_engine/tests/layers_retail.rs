//! [`mercs2_engine::layers`] and [`mercs2_engine::level_scripts`] over the retail `vz` level: the catalog
//! of its 925 layers, the layers its master script and a save load, and what its scripts say of each.
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails when it is absent.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::OnceLock;

use mercs2_engine::layer_roles::Roles;
use mercs2_engine::layers::{LayerRow, LevelLayers, Lifecycle};
use mercs2_engine::level_scripts::Target;
use mercs2_formats::hash::pandemic_hash_m2 as m2;
use mercs2_quartermaster::names::{NameTable, PRODUCTION_NAMES};

fn vz(name_of: impl Fn(u32) -> Option<String>) -> LevelLayers {
    let path = mercs2_formats::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display()));
    let level = LevelLayers::read(path, "vz", None, name_of).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(level.failed, [], "scripts that do not read or run");
    level
}

/// `vz`, its names completed from the workshop's table.
fn retail() -> &'static LevelLayers {
    static RETAIL: OnceLock<LevelLayers> = OnceLock::new();
    RETAIL.get_or_init(|| {
        let table = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(PRODUCTION_NAMES);
        let table = NameTable::load(&table).unwrap_or_else(|e| panic!("{e}"));
        vz(|h| table.reverse(h).map(str::to_string))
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

/// Block 29 is named `layers_static`, so its layers' names are the scripts' or the name table's.
#[test]
fn the_archives_name_every_layer_but_four_and_the_name_table_the_rest() {
    let alone = vz(|_| None);
    let unnamed: Vec<_> = alone.rows.iter().filter(|r| r.name.is_none()).collect();
    assert_eq!(unnamed.len(), 4);
    assert!(unnamed.iter().all(|r| r.home.block == 29));
    assert!(retail().rows.iter().all(|r| r.name.as_deref().is_some_and(|n| m2(n) == r.hash)));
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
    let of = r.lifecycles();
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
fn sixteen_missions_switch_the_world() {
    let w = retail().scripts.switches();
    assert!(w.failed.is_empty(), "{:?}", w.failed);
    let switching: Vec<&str> = w.found.iter().filter(|x| !x.removed.is_empty() || !x.added.is_empty()).map(|x| x.mission.as_str()).collect();
    assert_eq!(
        switching,
        [
            "AllCon001", "AllCon003", "ChiCon001", "ChiCon002", "ChiCon003", "GurCon001", "GurCon002", "GurCon003", "JetCon001", "OilCon001",
            "OilCon002", "OilCon021", "OilCon050", "OilCon051", "PmcCon001", "PmcCon003"
        ]
    );
    // The four `_x3` flows give a costume (`_AddHeroCostume`, no layer): it does arithmetic on a stand-in.
    let stopped: Vec<&str> = w.found.iter().filter(|x| x.stopped.is_some()).map(|x| x.mission.as_str()).collect();
    assert_eq!(stopped, ["PmcCon031_x3", "PmcCon032_x3", "PmcCon033_x3", "PmcCon034_x3"]);
    let pmc = w.found.iter().find(|x| x.mission == "PmcCon003").expect("PmcCon003 switches");
    assert_eq!((pmc.removed.len(), pmc.added.len()), (5, 65));
}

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
    let roles = Roles::shipped();
    let of = roles.of("vz", &r.rows, &r.targets);
    let mut got: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for l in &r.rows {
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

#[test]
fn every_job_and_outpost_has_an_arc() {
    use mercs2_engine::site_arcs::{arcs, rules};
    let r = retail();
    let rules = rules();
    let a = arcs(&r.scripts, &r.targets, &rules);
    assert!(a.failed.is_empty(), "{:?}", a.failed);
    let new_game = r.master.new_game("vz", &r.rows);
    let entities = |on: &BTreeSet<u32>| r.rows.iter().filter(|l| on.contains(&l.hash)).map(|l| l.entities).sum::<usize>();
    assert_eq!((a.found.len(), a.found.iter().map(|x| x.targets.len()).sum::<usize>()), (124, 133));
    let saved = |file: &str| {
        let path = mercs2_formats::game_paths::save_fixtures().join(file);
        let layers = mercs2_formats::save::parse(&std::fs::read(&path).unwrap()).and_then(|p| p.save_state()).unwrap().layers;
        r.master.with_dynamic("vz", &r.rows, &layers)
    };
    let save = saved("Mattias Nilsson_6A0E523C.profile");
    let other = saved("_______ ________48EFABFB.profile");
    let arc = |target: &str| a.found.iter().find(|x| x.targets.iter().any(|t| t == target)).unwrap_or_else(|| panic!("{target}"));
    let chi = arc("ChiJob006_C_Objective0");
    assert_eq!((chi.class.as_str(), chi.steps(&rules, &new_game).each_ref().map(entities)), ("MrxTaskJobDestroySet", [109, 281, 281, 11]));
    let all = arc("AllJob001_03_Outpost");
    assert_eq!((all.class.as_str(), all.steps(&rules, &new_game).each_ref().map(entities)), ("MrxTaskContractOutpost", [78, 136, 136, 92]));
    // Both end-game saves (98% complete) hold both sites taken; the other fixtures hold both at step 1.
    assert_eq!((chi.step_of(&rules, &new_game, &save), all.step_of(&rules, &new_game, &save)), (Some(3), Some(3)));
    assert_eq!((chi.step_of(&rules, &new_game, &other), all.step_of(&rules, &new_game, &other)), (Some(3), Some(3)));
}
