//! The template `Anchor` records the agent constructor reads (`FUN_822D7310`; container `0x017BD268`), as
//! `mercs2_engine::worldutil::TemplateRecords::anchors` reads them from the worldentity, against the live
//! container of the capture `20261021_chris-jacobs-mid-mission`: `gate_data/ai_agent/anchor_templates_mid_mission.tsv`
//! holds its 553 records whose key is a template key (generator: the AI runtime notes'
//! `gen/anchor_records_table.py` over `mercs2_probe dump-pool <capture> Anchor`). Every one of them is the
//! template's record word for word: the worldentity stores the record in the container's layout.
//!
//! Game-gated: built by the `retail` feature, reads the `vz.wad` named by the repo-root `.mercs2-local.toml`
//! (with the patch WADs `AssetSource::discover` mounts beside it), and fails when it is absent.

use mercs2_engine::asset::AssetSource;

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s}: {e}"))
}

#[test]
fn the_template_anchor_records_are_the_captures() {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let table = include_str!("../gate_data/ai_agent/anchor_templates_mid_mission.tsv");
    let mut rows = 0;
    for line in table.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split('\t').collect();
        assert_eq!(f.len(), 5, "{line}");
        let key = hex(f[0]);
        let r = templates.anchors.get(&key).unwrap_or_else(|| panic!("template 0x{key:08X}: no Anchor record"));
        assert_eq!(
            [r.dist.to_bits(), r.reset_dist.to_bits(), r.flags, r.threat_range.to_bits()],
            [hex(f[1]), hex(f[2]), hex(f[3]), hex(f[4])],
            "template 0x{key:08X}"
        );
        rows += 1;
    }
    assert_eq!(rows, 553);
}
