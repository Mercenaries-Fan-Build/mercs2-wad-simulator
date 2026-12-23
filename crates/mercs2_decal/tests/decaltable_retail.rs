//! The shipped `decaltable` (`0x306169B7`, resident) through `mercs2_decal::table`.
//!
//! Game-gated: reads the `vz.wad` named by the repo-root `.mercs2-local.toml`, and fails if it is absent.

use std::collections::BTreeSet;
use std::fs::File;
use std::path::Path;

use mercs2_decal::table::{effect_set_size, DecalType, EffectRow, EffectTable, DECALTABLE_TYPE_HASH};
use mercs2_formats::ffcs::load_ffcs_archive;
use mercs2_formats::sges::decompress_block;
use mercs2_formats::ucfx::parse_block_entry_table;

/// The name hash of the one `decaltable` the base archive ships.
const RETAIL_DECALTABLE: u32 = 0x3061_69B7;

fn retail_decaltable() -> Vec<u8> {
    let wad = mercs2_formats::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR")))
        .unwrap_or_else(|e| panic!("{e}"));
    let mut f = File::open(&wad).expect("open vz.wad");
    let size = f.metadata().expect("stat vz.wad").len();
    let archive = load_ffcs_archive(&mut f, size).expect("read FFCS");
    let rows: Vec<_> = archive.aset.iter().filter(|a| a.asset_hash == RETAIL_DECALTABLE).collect();
    assert_eq!(rows.len(), 1, "one ASET row names the decaltable");
    let dec = decompress_block(&mut f, &archive.indx, rows[0].block_index()).expect("decompress");
    let (_n, entries) = parse_block_entry_table(&dec);
    let mut pos = 4 + 16 * entries.len();
    let mut found = Vec::new();
    for e in &entries {
        let end = pos + e.chunk_size as usize;
        if e.type_hash == DECALTABLE_TYPE_HASH && e.name_hash == RETAIL_DECALTABLE {
            found.push(dec[pos..end].to_vec());
        }
        pos = end;
    }
    assert_eq!(found.len(), 1, "the block carries one decaltable");
    found.pop().unwrap()
}

/// The `{key, row}` records of the container's `DECL`, read here from the bytes to compare the loader with.
fn records(container: &[u8]) -> (usize, Vec<(u32, [u32; 8])>) {
    let word = |o: usize| u32::from_le_bytes(container[o..o + 4].try_into().expect("four bytes"));
    let data = word(4) as usize;
    let chunk = |tag: &[u8]| {
        (0..word(0x10) as usize)
            .map(|i| 0x14 + 0x14 * i)
            .find(|&d| &container[d..d + 4] == tag)
            .map(|d| (data + word(d + 4) as usize, word(d + 8) as usize))
            .expect("the chunk")
    };
    let (info, _) = chunk(b"INFO");
    let count = u16::from_le_bytes([container[info + 2], container[info + 3]]) as usize;
    let (decl, len) = chunk(b"DECL");
    assert!(count <= len / 0x24, "{count} records in {len} bytes");
    let records = (0..count).map(|i| decl + 0x24 * i).map(|at| (word(at), std::array::from_fn(|k| word(at + 4 + 4 * k)))).collect();
    (count, records)
}

fn words(r: &EffectRow) -> [u32; 8] {
    [r.width.to_bits(), r.height.to_bits(), r.depth.to_bits(), r.decal, r.words[0], r.words[1], r.words[2], r.words[3]]
}

/// Every record of the shipped table answers its row by key, with the set sized as the exe sizes it; no category name of
/// [`DecalType`] is a key; every row's sizes are finite and positive. The table is printed.
#[test]
fn the_shipped_decaltable_loads_and_holds_no_category_row() {
    let container = retail_decaltable();
    let (count, records) = records(&container);
    let table = EffectTable::parse(&container).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(count, 33);
    assert_eq!(effect_set_size(count as i16), 64);
    let keys: BTreeSet<u32> = records.iter().map(|r| r.0).filter(|&k| k != 0).collect();
    assert_eq!(table.rows().count(), keys.len());
    println!("key       width height depth  decal     word0     word1     word2     word3");
    for (key, row) in &records {
        let got = table.row(*key).unwrap_or_else(|| panic!("0x{key:08X}: no row"));
        assert_eq!(words(got), *row, "0x{key:08X}");
        let mark = table.mark_row(*key).expect("a mark's row");
        assert_eq!((mark.textures, mark.depth, mark.height), ([got.decal, got.words[1]], got.depth, got.height), "0x{key:08X}");
        println!(
            "{key:08X}  {:<5} {:<6} {:<5}  {:08X}  {:08X}  {:08X}  {:08X}  {:08X}",
            got.width, got.height, got.depth, got.decal, got.words[0], got.words[1], got.words[2], got.words[3]
        );
        for x in [got.width, got.height, got.depth] {
            assert!(x.is_finite() && x > 0.0, "0x{key:08X}: {x}");
        }
    }
    for ty in DecalType::all() {
        assert!(table.row(ty.hash()).is_none(), "{} is a key", ty.canonical_name());
    }
}
