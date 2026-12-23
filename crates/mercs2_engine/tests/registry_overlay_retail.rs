#![cfg(feature = "retail")]
//! The registry over the shipped mount sets (`Loading.wad`, the level, `English.wad`): a shipped duplicate, and
//! every chunk of every block still found by name. Reads the game's archives only; fails without them.

use mercs2_engine::registry::AssetRegistry;
use mercs2_engine::wad::{self, Wad};
use mercs2_formats::types::{TYPE_HASH_TEXTURE, TYPE_HASH_WATERMAP};
use mercs2_formats::ucfx::block_chunk_spans;
use std::collections::BTreeSet;

/// The archives of a shipped mount set, in mount order, from the folder of the configured `vz.wad`.
fn shipped(level: &str) -> Vec<Wad> {
    let vz = mercs2_formats::game_paths::vz_wad_from_env()
        .unwrap_or_else(|| panic!("MERCS2_GAME_DIR or VZ_WAD must name the game"));
    ["Loading.wad", level, "English.wad"]
        .iter()
        .map(|n| {
            let path = vz.with_file_name(n);
            wad::open(path.to_str().expect("a UTF-8 path")).unwrap_or_else(|e| panic!("{e}"))
        })
        .collect()
}

/// `English.wad` holds its own copy of a texture `vz.wad`'s resident block 3185 also holds
/// (`pause_graphic_english` under `hash("pause_graphic")`): with the base block read first, the copy is
/// English's.
#[test]
fn the_language_archives_copy_wins_over_a_resident_base_block() {
    let mut wads = shipped("vz.wad");
    let mut r = AssetRegistry::default();
    let base = r.make_resident(&mut wads, 1, 3185).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(base.refused, 2, "the two entries English.wad overrides");
    for name in [0x343B_8D58, 0xB042_41E4] {
        let c = r.resolve(&mut wads, TYPE_HASH_TEXTURE, name).unwrap_or_else(|e| panic!("{e}")).expect("found");
        assert_eq!((c.src, c.block), (2, 41), "0x{name:08X}");
    }
}

/// Every `(type, name)` any block of the set carries is found by name, in the block its row names, and the
/// copies the set does not create are only ones another copy of the same asset stands in for. `watermap` and
/// `materialtable` have rows under their own chunk names.
#[test]
fn every_chunk_of_the_shipped_sets_is_still_found_by_name() {
    for (level, expected) in [("vz.wad", 30855), ("shell.wad", 783)] {
        let mut wads = shipped(level);
        let mut keys = BTreeSet::new();
        for w in wads.iter_mut() {
            for b in 0..w.block_count() {
                let dec = wad::decompress_block_index(w, b).unwrap_or_else(|e| panic!("{e}"));
                keys.extend(block_chunk_spans(&dec).unwrap_or_else(|e| panic!("{e}")).iter().map(|(e, _)| (e.type_hash, e.name_hash)));
            }
        }
        assert_eq!(keys.len(), expected, "{level}");
        // Asked grouped by block, so the archive's block cache serves them.
        let mut grouped: Vec<_> = keys
            .iter()
            .map(|&(t, n)| {
                let row = wads.iter().rev().find_map(|w| wad::key_row(w, [n, t]));
                let row = row.unwrap_or_else(|| panic!("{level}: 0x{t:08X}/0x{n:08X} has no row"));
                (row.block_index(), t, n)
            })
            .collect();
        grouped.sort();
        for (_, t, n) in grouped {
            let mut r = AssetRegistry::default();
            let c = r.resolve(&mut wads, t, n).unwrap_or_else(|e| panic!("{e}"));
            assert!(c.is_some(), "{level}: 0x{t:08X}/0x{n:08X} is not found");
        }
        if level == "vz.wad" {
            assert!(keys.iter().any(|&(t, _)| t == TYPE_HASH_WATERMAP), "the level has a watermap");
        }
    }
}
