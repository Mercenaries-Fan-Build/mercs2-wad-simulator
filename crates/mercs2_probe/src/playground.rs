//! The playground level: probes for choosing and grabbing one Mercs2 terrain cell.
//!
//! - `terrain-tiles --tsv <file>`: every hi-res terrain tile of the base world, one row each: the
//!   TerrainObject entity key, the terrainmesh hash, and the world position of the tile's centre.

use std::fs;

use mercs2_engine::wad;
use mercs2_engine::worldutil::find_terrain_blocks;
use mercs2_formats::placement::load_terrain_tiles;

pub fn terrain_tiles(wadpath: &str, tsv: &str) -> i32 {
    if tsv.is_empty() {
        eprintln!("terrain-tiles: usage: mercs2_probe terrain-tiles --tsv <file>");
        return 2;
    }
    let mut w = match wad::open(wadpath) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("terrain-tiles: open {wadpath}: {e}");
            return 1;
        }
    };
    let (_low, layers) = match find_terrain_blocks(&mut w) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("terrain-tiles: {e}");
            return 1;
        }
    };
    let tiles = match load_terrain_tiles(&layers) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("terrain-tiles: {e}");
            return 1;
        }
    };
    let mut out = String::from("key\tterrainmesh_hash\tx\ty\tz\n");
    for t in &tiles {
        out.push_str(&format!(
            "0x{:08X}\t0x{:08X}\t{}\t{}\t{}\n",
            t.key, t.terrainmesh_hash, t.pos[0], t.pos[1], t.pos[2]
        ));
    }
    if let Err(e) = fs::write(tsv, out) {
        eprintln!("terrain-tiles: write {tsv}: {e}");
        return 1;
    }
    println!("{} terrain tiles -> {tsv}", tiles.len());
    0
}
