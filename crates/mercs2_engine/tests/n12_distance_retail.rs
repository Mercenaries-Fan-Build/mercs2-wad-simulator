//! The models' LOD fields as the port reads them from the retail `vz.wad`, against the five v1.0
//! captures (render distance §B.5, §B.6), and the census of rungs two blocks both carry.
//!
//! Table `gate_data/n12_distance/B_models.tsv`, written by
//! [`B_tables.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/render_distance/gate/B_tables.py):
//! one row per (capture, model) of a model-class render object, with the model's `M+0x7C/+0x80/+0x84/
//! +0x88`, its four slot masks `M+0x8C`, its resident slot `(M+0x16 >> 6) & 7`, its SEGM LOD masks
//! and its per-rung lists `M+0x94` as the capture holds them.
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails when it is absent.

mod n12_distance;

use mercs2_engine::model::{LodModel, Model};
use mercs2_engine::wad;
use n12_distance::rows;

fn open_vz_wad() -> wad::Wad {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
    wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"))
}

/// Gate B minLOD and rung lists on the disk models: for every captured model, the header fields the
/// port reads equal the capture's, its SEGM masks and the per-rung lists built from them equal the
/// capture's, and the capture's minLOD is `ctz` of the capture's resident slot's mask. The port loads
/// a model's whole chain, so its own minLOD comes from the finest block; that slot is never coarser
/// than the captured one.
#[test]
fn the_models_lod_fields_equal_the_captures() {
    let mut w = open_vz_wad();
    let table = rows("B_models.tsv");
    let mut cache: std::collections::HashMap<u32, (LodModel, Vec<u8>, u8)> = Default::default();
    let mut same_slot = 0;
    for r in &table {
        let at = format!("line {} ({} {})", r.line, r.s("cap"), r.s("model_hash_hex"));
        let hash = r.bits("model_hash_hex");
        let (lod, segmasks, finest) = cache
            .entry(hash)
            .or_insert_with(|| {
                let m = Model::load(&mut w, hash).unwrap_or_else(|e| panic!("{at}: {e}"));
                let lod = m.lod().unwrap_or_else(|e| panic!("{at}: {e}"));
                let finest = m.rungs.iter().map(|r| r.level).max().expect("a block");
                (lod, m.segm.iter().map(|s| s.state_mask).collect(), finest)
            })
            .clone();
        assert_eq!(i64::from(lod.rung_count), r.i("m7c"), "{at}: M+0x7C");
        assert_eq!(lod.unit.to_bits(), r.f("m84").to_bits(), "{at}: M+0x84");
        assert_eq!(lod.sharpness.to_bits(), r.f("m88").to_bits(), "{at}: M+0x88");
        let masks = [r.bits("mask0_hex"), r.bits("mask1_hex"), r.bits("mask2_hex"), r.bits("mask3_hex")].map(|m| m as u16);
        assert_eq!(lod.slot_masks, masks, "{at}: M+0x8C");
        let want_segm: Vec<u8> = r.s("segmasks").split(',').map(|s| u8::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{at}: {e}"))).collect();
        assert_eq!(segmasks, want_segm, "{at}: SEGM byte 3");
        let want_lists: Vec<Vec<u32>> = r
            .s("lists")
            .split(';')
            .map(|l| {
                let rows = l.split_once(':').unwrap_or_else(|| panic!("{at}: list {l:?}")).1;
                rows.split(',').filter(|s| !s.is_empty()).map(|s| s.parse().unwrap_or_else(|e| panic!("{at}: {e}"))).collect()
            })
            .collect();
        assert_eq!(lod.rung_rows, want_lists, "{at}: M+0x94");
        let slot = r.i("slot") as u8;
        assert!(slot < 4, "{at}: resident slot {slot}");
        assert_eq!(i64::from(LodModel::min_lod_for(&masks, 3 - slot).unwrap_or_else(|e| panic!("{at}: {e}"))), r.i("m80"), "{at}: M+0x80");
        let port_slot = 3 - finest;
        assert!(port_slot <= slot, "{at}: the port's finest block _P{finest:03} is coarser than the captured slot {slot}");
        if port_slot == slot {
            same_slot += 1;
        }
    }
    println!("B_models: {} rows, {} distinct models; the port's slot equals the captured one on {same_slot}", table.len(), cache.len());
    assert_eq!(table.len(), 453, "rows of B_models.tsv");
}

/// Census over every model of `vz.wad` (TINY containers are their own render class and are counted
/// apart): for each rung the selector can pick with the whole chain loaded (minLOD to the top rung),
/// the triangles the raw SEGM masks draw, and every (model, rung, node) whose rows come from two
/// blocks. Retail's draw gate tests the same raw byte, so these are what it draws too with both
/// blocks resident; the census names them.
#[test]
fn census_of_rungs_two_blocks_carry() {
    let mut w = open_vz_wad();
    let all = wad::model_list_all(&w);
    let (mut models, mut tiny, mut doubled) = (0usize, 0usize, Vec::new());
    let mut failures = Vec::new();
    for (hash, _) in &all {
        let container = match wad::extract_container(&mut w, *hash) {
            Ok(c) => c,
            Err(e) => {
                failures.push(format!("0x{hash:08X}: {e}"));
                continue;
            }
        };
        if mercs2_formats::tiny_model::is_tiny_container(&container) {
            tiny += 1;
            continue;
        }
        let m = match Model::load(&mut w, *hash) {
            Ok(m) => m,
            Err(e) => {
                failures.push(format!("0x{hash:08X}: {e}"));
                continue;
            }
        };
        let lod = match m.lod() {
            Ok(l) => l,
            Err(e) => {
                failures.push(format!("0x{hash:08X}: {e}"));
                continue;
            }
        };
        models += 1;
        for rung in lod.min_lod..lod.rung_count {
            let bit = 1u8 << rung;
            let mut by_node: std::collections::BTreeMap<i16, std::collections::BTreeSet<u8>> = Default::default();
            let mut tris = 0u32;
            for r in &m.rungs {
                for d in r.draws.iter().filter(|d| d.lod_mask & bit != 0) {
                    tris += d.index_count / 3;
                    by_node.entry(d.node).or_default().insert(r.level);
                }
            }
            for (node, levels) in by_node.iter().filter(|(_, l)| l.len() > 1) {
                doubled.push(format!("0x{hash:08X} rung {rung} node {node} blocks {levels:?} ({tris} triangles at the rung)"));
            }
        }
    }
    println!("census: {} models, {tiny} TINY containers, {} (model, rung, node) carried by two blocks", models, doubled.len());
    for d in &doubled {
        println!("  {d}");
    }
    assert!(failures.is_empty(), "{} models did not load: {failures:?}", failures.len());
    assert_eq!(models + tiny, all.len(), "every model of vz.wad counted");
}
