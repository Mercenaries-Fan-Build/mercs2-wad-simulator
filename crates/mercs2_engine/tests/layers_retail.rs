//! [`mercs2_engine::layers`] over the retail `vz` level: the catalog of its 925 layers, and the layers
//! its master script loads.
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails when it is absent.

use std::sync::OnceLock;

use mercs2_engine::asset::AssetSource;
use mercs2_engine::facecast::script_luaq;
use mercs2_engine::layers::{catalog, LayerRow, MasterLayers};
use mercs2_formats::hash::pandemic_hash_m2 as m2;
use mercs2_formats::types::TYPE_HASH_SCRIPT;

struct Retail {
    rows: Vec<LayerRow>,
    master: MasterLayers,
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
        let rows = catalog(&mut assets).unwrap_or_else(|e| panic!("{e}"));
        let script = assets
            .ecs_container(TYPE_HASH_SCRIPT, m2("vz"))
            .unwrap_or_else(|e| panic!("vz: {e}"))
            .expect("the vz master script");
        let luaq = script_luaq(&script).unwrap_or_else(|e| panic!("vz: {e}"));
        let master = MasterLayers::read(&luaq).unwrap_or_else(|e| panic!("vz: {e}"));
        Retail { rows, master }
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

#[test]
fn the_masters_lists_are_retails() {
    let m = &retail().master;
    assert_eq!((m.statics.len(), m.dynamics.len()), (170, 246));
}

#[test]
fn a_new_game_is_421_layers() {
    let r = retail();
    let on = r.master.new_game("vz", &r.rows);
    assert_eq!(on.len(), 421);
    assert_eq!(r.rows.iter().filter(|l| on.contains(&l.hash)).map(|l| l.entities).sum::<usize>(), 75_263);
}
