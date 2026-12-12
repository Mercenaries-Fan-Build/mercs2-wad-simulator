//! The `VehiclePart` lamp rows of the shipped vehicle templates against the model nodes they name, and the node
//! table a parked car draws with at activation (`activation_render_state`).
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails when it is absent.

use mercs2_engine::asset::AssetSource;
use mercs2_engine::game_world::{activation_render_state, load_model_by_hash};
use mercs2_engine::worldutil::TemplateRecords;
use mercs2_formats::vehicle_part::{PART_BRAKE, PART_FRONT, PART_REVERSE};

/// The `EXT` template.
const EXT: u32 = 0x8000_63D8;

fn assets() -> AssetSource {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
    AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn the_ext_lamp_rows_name_nodes_of_its_model_and_the_activation_table_gives_their_state() {
    let mut assets = assets();
    let templates = TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let rows = &templates.vehicle_parts[&EXT];
    let nodes_of = |part: u32| -> Vec<u32> {
        let mut v: Vec<u32> = rows.iter().filter(|r| r.kind == part).map(|r| r.node).collect();
        v.sort_unstable();
        v
    };
    assert_eq!(nodes_of(PART_FRONT), vec![0x342C_3BB7, 0x8BC2_1F85, 0xD809_2CF6, 0xFE1F_4EA3]);
    assert_eq!(nodes_of(PART_BRAKE), vec![0x4119_F5A8, 0x98B7_6A82]);
    assert_eq!(nodes_of(PART_REVERSE), vec![0xD871_B369, 0xFA92_EE23]);

    let model = templates.models[&EXT];
    let (m, _, _) = load_model_by_hash(assets.base_mut(), model).unwrap_or_else(|e| panic!("{e}"));
    let state = activation_render_state(m.machine.as_ref(), &m.hier).unwrap_or_else(|e| panic!("{e}"));
    for r in rows.iter().filter(|r| matches!(r.kind, PART_BRAKE | PART_REVERSE | PART_FRONT)) {
        let i = m.hier.iter().position(|n| n.hash == r.node).unwrap_or_else(|| panic!("model 0x{model:08X} has no node 0x{:08X}", r.node));
        let draws = m.draws.iter().filter(|d| d.node == i as i16).count();
        let enabled = state.as_ref().map(|s| s.node_enable.get(i).copied());
        println!("RESULT part {} node 0x{:08X} index {i}: activation enable {enabled:?}, {draws} draws", r.kind, r.node);
        // A parked car shows no lamp: the machine's activation state hides every lamp node, each of which carries a draw.
        assert_eq!(enabled, Some(Some(false)), "lamp node 0x{:08X} is enabled at activation", r.node);
        assert!(draws >= 1, "lamp node 0x{:08X} carries no draw", r.node);
    }
}
