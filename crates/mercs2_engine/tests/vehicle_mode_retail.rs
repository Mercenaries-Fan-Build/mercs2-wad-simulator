//! The ambient driver's vehicle mode `0x4F20D0` ([`mercs2_engine::game_world::StreamingWorld::vehicle_mode`]: the
//! template's `Label` rows through `mercs2_population::label_mode`, gate P23) on the templates of the vehicles the
//! captures' runs of `0x503020` read (gate P17): the labels `vz.wad`'s worldentity gives each template, in order, are
//! the ones the exe's iterator `0x6499F0(0xDF8108, 1, 1)` handed `0x2465370` on the capture
//! (`p23_vehicle_mode_emu.py`'s walk of the template key and of the vehicle, read at `0x2465400`):
//! - new game: the hero's vehicle `0x000B378F`, template `0x80006A22` (`0x6654B0`): `0x02C6FE82`, `0xDCC8B14D`,
//!   `0x2B8D1FDF`, `0x45847B03` → 6 (the vehicle's own walk reads the same four: it has no own row);
//! - mid-mission: `0x40049FBC` (template `0x800063D8`) and `0x4004A8B0` (template `0x80009455`): `0x02C6FE82`,
//!   `0xE947B797`, `0x2B8D1FDF`, `0xCE27C791` → 2 (their own walks read the creator's "disposable" `0xF956736B` first,
//!   which is no mode).
//!
//! Game-gated: built by the `retail` feature, reads the `vz.wad` named by the repo-root `.mercs2-local.toml` (with the
//! patch WADs `AssetSource::discover` mounts beside it), and fails when it is absent.

use mercs2_engine::asset::AssetSource;
use mercs2_engine::population::label_mode;

#[test]
fn the_captured_vehicles_templates_give_the_exes_labels_and_modes() {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let cases: [(u32, &[u32], i32); 3] = [
        (0x8000_6A22, &[0x02C6_FE82, 0xDCC8_B14D, 0x2B8D_1FDF, 0x4584_7B03], 6),
        (0x8000_63D8, &[0x02C6_FE82, 0xE947_B797, 0x2B8D_1FDF, 0xCE27_C791], 2),
        (0x8000_9455, &[0x02C6_FE82, 0xE947_B797, 0x2B8D_1FDF, 0xCE27_C791], 2),
    ];
    for (template, exe, mode) in cases {
        let labels = templates.labels.get(&template).unwrap_or_else(|| panic!("template 0x{template:08X}: no Label rows"));
        assert_eq!(labels.as_slice(), exe, "template 0x{template:08X}'s Label rows");
        assert_eq!(label_mode(labels), (mode, exe.len()), "template 0x{template:08X}");
    }
}
