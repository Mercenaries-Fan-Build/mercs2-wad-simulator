//! The playground level's base layer.
//!
//! - `playground-layer --out <file.ucfx>`: build `playground_base`, a layer container of the
//!   retail PC form, on the shared rows of retail `vz_base` (`placement_build::empty_layer`, the
//!   COMP scaffolding of every retail layer), holding two entities: the apartment, placed at the
//!   cell centre — the SW world point the terrain was reshaped around, so that is where its ground
//!   is Pyongyang's — at the displaced ground height under its origin (`insert_entity`); and the
//!   cell itself (`insert_terrain`): a `TerrainObject` record of its terrainmesh joined to a
//!   `Transform` at the cell's retail centre, with the retail cell's `Transform` tail and `flgs`
//!   state, its COMP built from the retail `TerrainObject` scaffold (`comp_scaffold`). The player
//!   spawn is NOT a layer entity: the master script's `_tSpawnLocations` drives it
//!   (`MrxPlayer.SetSpawnLocations`, the proven spawn — no marker entity needed), so the build
//!   computes the two spawn points on the displaced ground past the apartment's footprint and prints
//!   them to copy into `src/playground.lua`. The apartment's model container is read from the
//!   `model/` folder and the cell's terrainmesh from the `terrainmesh/` folder beside the output's
//!   `layer/` folder (the Shipment's `src/level`). The terrainmesh is the SW-reshaped cell, NOT
//!   `vz.wad`'s (the level's ground is Pyongyang), but `displace` pins the cell-edge vertices, so its
//!   edge extent must still equal `vz.wad`'s — the check that keeps the seam with the neighbouring
//!   cells closed. Before writing it checks that no key occurs in any retail layer or the
//!   worldentity, that the apartment stands on the cell, and that a layer already at the output holds
//!   the same apartment record; after building it reads the container back (`read_layer_records`,
//!   `read_terrain_records`), checks it as a block entry (`ucfx::walk_decompressed_block`,
//!   `placement::load_terrain_tiles`) and by its CSUM. Any failed check is exit 1 with nothing
//!   written.
//! - `playground-layer --describe <block.bin>`: the structure of every layer container of a
//!   decompressed block (a `dump-block` output), and of the retail base layer `vz_base`: the UCFX
//!   header, every top-level row, each COMP's class, `info` words and body sizes, and the keyed
//!   records `read_layer_records` reads where the layer has all three placement COMPs; how retail
//!   places a hi-res terrain cell (`TerrainObject` COMP bodies, its entities' records, the
//!   `LowResTerrainObject` record naming the PMC cell, and the `Transform` tails of every layer);
//!   then the marker candidates ([`MARKER_CANDIDATES`]) as `vz.wad` holds them.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use mercs2_engine::asset::AssetSource;
use mercs2_engine::wad;
use mercs2_engine::worldutil::find_terrain_blocks;
use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_formats::placement_build::{
    comp_scaffold, empty_layer, insert_entity, insert_terrain, read_layer_records, read_terrain_records,
    NewEntity, NewTerrain, StoredName, FLGS_MODEL_PLACEMENT, FLGS_TERRAIN_OBJECT, TERRAIN_COMP,
};
use mercs2_formats::terrainmesh::TerrainCell;
use mercs2_formats::types::{TYPE_HASH_LAYER, TYPE_HASH_LOWRES_TERRAIN, TYPE_HASH_MODEL, TYPE_HASH_TERRAIN_MESH};
use mercs2_formats::ucfx::{parse_block_entry_table, parse_ucfx_tree, UcfxNode};

/// The layer this builds.
const LAYER_NAME: &str = "playground_base";
/// The retail layer whose `CHDR`, `enum` and `flgt` rows the new layer is built on: the base layer
/// of the retail level, the one that carries its `PlayerLocation_Start`.
const CARRIER_LAYER: &str = "vz_base";
/// The PMC compound's hi-res terrain cell (`terrain-tiles`: TerrainObject `0x00074642`, centre
/// (2600, 0, -1000)).
const CELL_TERRAIN_MESH: u32 = 0xA241_BC0C;
/// The apartment's model.
const APARTMENT_MODEL: &str = "pydowntown_bld_apartment04";
/// The apartment's authored SW orientation (quaternion x, y, z, w), from its `base`-layer placement
/// row in SW (`sw_placements_rust.tsv`: a ~62° yaw). The terrain maps SW XZ into the cell with the
/// same `x+ z+` convention (no flip), so the SW quaternion is the cell-world quaternion unchanged.
const APARTMENT_QUAT: [f32; 4] = [0.0, 0.514, 0.0, 0.858];
/// The greatest ground-height spread over the apartment's origin and footprint corners this build
/// accepts (metres). SW is flat under the apartment, so the reshaped cell must be too; a large spread
/// means it was NOT reshaped to SW there (e.g. the template cell's own relief still showing through).
const FOOTPRINT_SPREAD_MAX: f64 = 2.0;
/// A spawn point's ground must be within this of the apartment's ground (metres): both stand on the
/// same flat SW plateau, so a larger gap means the spawn fell off it (into a pit or up a slope).
const SPAWN_GROUND_TOL: f64 = 2.0;
/// Retail model names `--describe` reports as marker candidates.
const MARKER_CANDIDATES: [&str; 7] = [
    "global_locationmarker",
    "global_objectivemarker",
    "global_pickupmarker",
    "global_targetmarker",
    "global_vehiclemarker",
    "temp_placeholder",
    "temp_building_marker",
];
/// Metres past the apartment's +X footprint edge to the player spawn.
const SPAWN_GAP: f32 = 5.0;
/// Metres between the two players' spawn points, in X.
const SPAWN_X_GAP: f32 = 3.0;
/// The entity keys: below the runtime spawn keys (`0x4000xxxx`) and with bit 31 (templates)
/// clear (`object_entity_core_code_map.md` §4.0), in a band no retail layer key is in (the run
/// prints the bands), and checked free of every retail layer at run time.
const APARTMENT_KEY: u32 = 0x00D7_A501;
/// The terrain cell's entity key, the next of the band. Not the cell's retail key (`0x00074642`):
/// the level runs over a copy of `vz.wad`, whose `layers_static` places the cell under that key.
const TERRAIN_KEY: u32 = 0x00D7_A503;
/// The terrain cell's gameplay name, stored `"<name> 0x<key>"`. Retail names its cells
/// `"Terrain_rRR_cCC 0"`, a form of neither [`StoredName`]; that name is the retail entity's.
const TERRAIN_NAME: &str = "playground_terrain";

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o + 4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
}

fn class_of(n: &UcfxNode) -> Option<String> {
    let b = n.children.first()?.body.as_deref()?;
    let len = b.iter().position(|&x| x == 0).unwrap_or(b.len());
    Some(String::from_utf8_lossy(&b[..len]).into_owned())
}

/// The first `info` word of every named COMP of `layers`, to the class name it follows.
fn retail_classes<'a>(layers: impl IntoIterator<Item = &'a [u8]>) -> Result<BTreeMap<u32, String>, String> {
    let mut out = BTreeMap::new();
    for c in layers {
        for n in parse_ucfx_tree(c)?.iter().filter(|n| &n.tag == b"COMP") {
            let Some(class) = class_of(n) else { continue };
            let info = n.children.first().and_then(|i| i.body.as_deref()).unwrap_or(&[]);
            if let Some(w0) = u32_at(info, class.len() + 1) {
                if let Some(was) = out.insert(w0, class.clone()) {
                    if was != class {
                        return Err(format!("info word 0x{w0:08X} follows two classes, {was} and {class}"));
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Print one layer container's structure; `classes` names an unnamed `info` by its first word.
fn describe_layer(label: &str, c: &[u8], classes: &BTreeMap<u32, String>) -> Result<(), String> {
    if c.len() < 20 || &c[0..4] != b"UCFX" {
        return Err(format!("{label}: not a UCFX container"));
    }
    let w = |o: usize| u32_at(c, o).ok_or_else(|| format!("{label}: short header"));
    println!(
        "{label}: {} bytes; header data_area_off {} word8 0x{:08X} word12 0x{:08X} descriptors {}; trailer {:?}",
        c.len(),
        w(4)?,
        w(8)?,
        w(12)?,
        w(16)?,
        String::from_utf8_lossy(&c[c.len() - 8..c.len() - 4])
    );
    let roots = parse_ucfx_tree(c).map_err(|e| format!("{label}: {e}"))?;
    for n in &roots {
        match &n.tag {
            b"COMP" => {
                let info = n.children.first().and_then(|i| i.body.as_deref()).unwrap_or(&[]);
                // A retail PC `info` is the class name, its NUL and four words; one of four words
                // alone carries no name and is read as words from its start.
                let named = class_of(n).is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic()) && info.len() == s.len() + 1 + 16);
                let class = if named { class_of(n).unwrap_or_default() } else { format!("(unnamed info, {} bytes)", info.len()) };
                let from = if named { class.len() + 1 } else { 0 };
                let words: Vec<String> =
                    (0..(info.len().saturating_sub(from) / 4)).filter_map(|k| u32_at(info, from + 4 * k)).map(|v| format!("0x{v:08X}")).collect();
                let size = |t: &[u8; 4]| n.children.iter().find(|x| &x.tag == t).and_then(|x| x.body.as_ref()).map_or(0, Vec::len);
                let known = if named {
                    String::new()
                } else {
                    let w0 = u32_at(info, 0).unwrap_or(0);
                    format!(" = retail {:?}", classes.get(&w0).map_or("(no retail class)", String::as_str))
                };
                println!(
                    "  COMP {class}{known}: info words {words:?}; schm {} bytes, data {} bytes; rows {:?}",
                    size(b"schm"),
                    size(b"data"),
                    n.children.iter().map(|x| String::from_utf8_lossy(&x.tag).into_owned()).collect::<Vec<_>>()
                );
                let data = n.children.iter().find(|x| &x.tag == b"data").and_then(|x| x.body.as_deref()).unwrap_or(&[]);
                let head: String = data.iter().take(48).map(|x| format!("{x:02x}")).collect();
                println!("    data first bytes {head}");
            }
            b"flgs" => {
                let b = n.body.as_deref().unwrap_or(&[]);
                let count = u32_at(b, 0).unwrap_or(0) as usize;
                let keys: Vec<u32> = (0..count).filter_map(|i| u32_at(b, 4 + 36 * i)).collect();
                println!(
                    "  flgs: {} bytes, count {count} (4 + 36 x count = {}); keys 0x{:08X}..0x{:08X}",
                    b.len(),
                    4 + 36 * count,
                    keys.iter().min().copied().unwrap_or(0),
                    keys.iter().max().copied().unwrap_or(0)
                );
            }
            t => {
                let b = n.body.as_deref().unwrap_or(&[]);
                let head: String = b.iter().take(16).map(|x| format!("{x:02x}")).collect();
                println!("  {}: {} bytes, first bytes {head}", String::from_utf8_lossy(t), b.len());
            }
        }
    }
    match mercs2_formats::placement_build::read_layer_records(c) {
        Ok(r) => {
            println!(
                "  records: {} Name, {} ModelName, {} Transform, {} flgs",
                r.names.len(),
                r.models.len(),
                r.transforms.len(),
                r.flags.len()
            );
            for (k, s) in r.names.iter().filter(|(_, s)| s.starts_with("PlayerLocation")) {
                let model = r.models.iter().find(|m| m.0 == *k).map(|m| format!("0x{:08X}", m.1));
                let flags = r.flags.iter().find(|f| f.0 == *k).map(|f| f.1.iter().map(|x| format!("{x:02x}")).collect::<String>());
                let tf = r.transforms.iter().find(|t| t.0 == *k);
                println!("    0x{k:08X} name {s:?} model {model:?} transform {tf:?} flgs {flags:?}");
            }
        }
        Err(e) => println!("  read_layer_records: {e}"),
    }
    for (k, s) in mercs2_formats::placement::placed_names(c).iter().filter(|(_, s)| s.starts_with("PlayerLocation")) {
        println!("  stored Name 0x{k:08X} {s:?}, m2 0x{:08X}", pandemic_hash_m2(s));
    }
    Ok(())
}

/// Each layer entry of a decompressed block, as (name hash, container).
fn block_layers(block: &[u8]) -> Result<Vec<(u32, Vec<u8>)>, String> {
    let (count, entries) = parse_block_entry_table(block);
    let mut at = 4 + count as usize * 16;
    let mut out = Vec::new();
    for e in &entries {
        let end = at + e.chunk_size as usize;
        let c = block.get(at..end).ok_or_else(|| format!("entry 0x{:08X} runs past the block", e.name_hash))?;
        if e.type_hash == TYPE_HASH_LAYER {
            out.push((e.name_hash, c.to_vec()));
        }
        at = end;
    }
    if at != block.len() {
        return Err(format!("the block's entries cover {at} of its {} bytes", block.len()));
    }
    Ok(out)
}

/// What a model container holds that placing it needs.
struct ModelFacts {
    /// The top-level `INFO` box (min, max), when the container has one.
    info_box: Option<([f32; 3], [f32; 3])>,
    /// The extent of every draw group's vertices (min, max).
    vertex_box: ([f32; 3], [f32; 3]),
    vertices: usize,
    groups: usize,
    /// Whether any row of the tree is a `PHY2` (the model's collision).
    phy2: bool,
}

fn model_facts(container: &[u8]) -> Result<ModelFacts, String> {
    fn walk<'a>(nodes: &'a [UcfxNode], groups: &mut Vec<&'a [UcfxNode]>, phy2: &mut bool) {
        for n in nodes {
            if &n.tag == b"PRMG" {
                groups.push(&n.children);
            }
            *phy2 |= &n.tag == b"PHY2";
            walk(&n.children, groups, phy2);
        }
    }
    let roots = parse_ucfx_tree(container)?;
    let (mut groups, mut phy2) = (Vec::new(), false);
    walk(&roots, &mut groups, &mut phy2);
    let info_box = roots.iter().find(|n| &n.tag == b"INFO").and_then(|n| n.body.as_deref()).map(|b| {
        let f = |o: usize| f32::from_bits(u32_at(b, o).unwrap_or(0));
        ([f(4), f(8), f(12)], [f(16), f(20), f(24)])
    });
    let (mut lo, mut hi, mut vertices) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3], 0usize);
    for g in &groups {
        for v in crate::dlc_census::group_positions(g)? {
            if v.iter().any(|x| !x.is_finite()) {
                return Err("a vertex position is not finite".into());
            }
            vertices += 1;
            for k in 0..3 {
                lo[k] = lo[k].min(v[k]);
                hi[k] = hi[k].max(v[k]);
            }
        }
    }
    if vertices == 0 {
        return Err("the model has no vertices".into());
    }
    Ok(ModelFacts { info_box, vertex_box: (lo, hi), vertices, groups: groups.len(), phy2 })
}

fn print_model(label: &str, m: &ModelFacts) {
    let (lo, hi) = m.vertex_box;
    println!(
        "{label}: {} groups, {} vertices, vertex box {lo:.2?}..{hi:.2?} (size {:.2?}), INFO box {:.2?}, PHY2 {}",
        m.groups,
        m.vertices,
        [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]],
        m.info_box,
        if m.phy2 { "present" } else { "none" }
    );
}

/// A retail model's container as `vz.wad` holds it (the block `wad::extract_container_typed` reads).
fn retail_model(w: &mut wad::Wad, name: &str) -> Result<Vec<u8>, String> {
    let h = pandemic_hash_m2(name);
    wad::extract_container_typed(w, h, TYPE_HASH_MODEL).map_err(|e| format!("model {name} (0x{h:08X}): {e}"))
}

/// The heights of the cell's render surface over each world XZ (highest first); a point with no
/// surface under it is an error.
fn surface_at(cell: &TerrainCell, centre: [f32; 3], points: &[[f32; 2]]) -> Result<Vec<Vec<f64>>, String> {
    let local: Vec<[f32; 2]> = points.iter().map(|p| [p[0] - centre[0], p[1] - centre[2]]).collect();
    let heights = mercs2_formats::scrub::surface_heights(cell, &local)?;
    for (p, h) in points.iter().zip(&heights) {
        if h.is_empty() {
            return Err(format!("no surface of cell 0x{CELL_TERRAIN_MESH:08X} under world ({}, {})", p[0], p[1]));
        }
    }
    Ok(heights)
}

/// Every key of every layer: their `Name`, `ModelName` and `Transform` records and `flgs`.
fn layer_keys<'a>(layers: impl IntoIterator<Item = &'a [u8]>) -> Result<BTreeSet<u32>, String> {
    let mut keys = BTreeSet::new();
    for c in layers {
        keys.extend(mercs2_formats::placement::entity_key_set(c));
        let roots = parse_ucfx_tree(c)?;
        let fl = roots.iter().find(|n| &n.tag == b"flgs").and_then(|n| n.body.as_deref()).ok_or("a layer has no flgs")?;
        let count = u32_at(fl, 0).ok_or("a layer's flgs has no count")? as usize;
        if fl.len() != 4 + 36 * count {
            return Err(format!("a layer's flgs is {} bytes for {count} records", fl.len()));
        }
        keys.extend((0..count).filter_map(|i| u32_at(fl, 4 + 36 * i)));
    }
    Ok(keys)
}

fn contains_word(hay: &[u8], word: u32) -> bool {
    let w = word.to_le_bytes();
    hay.windows(4).any(|x| x == w)
}

fn build(wadpath: &str, out: &Path, no_terrain: bool) -> Result<(), String> {
    let layer_hash = pandemic_hash_m2(LAYER_NAME);
    println!("layer {LAYER_NAME}: name hash 0x{layer_hash:08X}, type 0x{TYPE_HASH_LAYER:08X}");

    // The retail layers: the carrier, the COMP scaffolding, and every key in use.
    let mut game = mercs2_quartermaster::GameStack::open(&[PathBuf::from(wadpath)]).map_err(|e| e.to_string())?;
    let retail = game.layer_containers()?;
    let scaffold = game.layer_scaffold()?;
    let carrier_hash = pandemic_hash_m2(CARRIER_LAYER);
    let carrier = retail.get(&carrier_hash).ok_or_else(|| format!("{wadpath}: no layer {CARRIER_LAYER} (0x{carrier_hash:08X})"))?;
    println!("carrier {CARRIER_LAYER} 0x{carrier_hash:08X}: {} bytes; scaffold read over {} retail layers", carrier.len(), retail.len());
    let used = layer_keys(retail.values().map(Vec::as_slice))?;
    let (lo, hi) = (used.first().copied().unwrap_or(0), used.last().copied().unwrap_or(0));
    println!("retail layer keys (Name/ModelName/Transform records and flgs): {} keys, 0x{lo:08X}..0x{hi:08X}", used.len());
    let mut spans: BTreeMap<u32, (usize, u32, u32)> = BTreeMap::new();
    for &k in &used {
        let s = spans.entry(k >> 20).or_insert((0, k, k));
        s.0 += 1;
        s.2 = k;
    }
    for (b, (n, first, last)) in &spans {
        println!("  0x{:08X} band: {n} keys, 0x{first:08X}..0x{last:08X}", b << 20);
    }
    let mut assets = AssetSource::discover(wadpath, &[])?;
    let we = assets
        .ecs_container(mercs2_formats::worldentity::WORLDENTITY_TYPE_HASH, mercs2_formats::worldentity::RETAIL_WORLDENTITY_NAME_HASH)?
        .ok_or("worldentity: in no open wad")?;
    for key in [APARTMENT_KEY, TERRAIN_KEY] {
        if key & 0xF000_0000 != 0 {
            return Err(format!("key 0x{key:08X} is in the template (bit 31) or runtime (0x4000_0000) space"));
        }
        if used.contains(&key) {
            return Err(format!("key 0x{key:08X} is a retail layer key"));
        }
        if let Some((h, _)) = retail.iter().find(|(_, c)| contains_word(c, key)) {
            return Err(format!("key 0x{key:08X} occurs as a word in retail layer 0x{h:08X}"));
        }
        if contains_word(&we, key) {
            return Err(format!("key 0x{key:08X} occurs as a word in the worldentity"));
        }
        println!("key 0x{key:08X}: no retail layer record, and no 4-byte occurrence in any of the {} retail layers or the worldentity", retail.len());
    }

    // The cell: its placement and its surface.
    let mut w = wad::open(wadpath).map_err(|e| format!("open {wadpath}: {e}"))?;
    let (_low, layers_block) = find_terrain_blocks(&mut w)?;
    let tiles: Vec<_> = mercs2_formats::placement::load_terrain_tiles(&layers_block)?
        .into_iter()
        .filter(|t| t.terrainmesh_hash == CELL_TERRAIN_MESH)
        .collect();
    let [tile] = tiles.as_slice() else {
        return Err(format!("{} TerrainObject placements draw cell 0x{CELL_TERRAIN_MESH:08X}; one was expected", tiles.len()));
    };
    if tile.quat != [0.0, 0.0, 0.0, 1.0] {
        return Err(format!("cell 0x{CELL_TERRAIN_MESH:08X}'s placement turns it ({:?}); this reads cell-local as world minus its position", tile.quat));
    }
    let centre = tile.pos;
    let vz_cell_bytes = assets
        .resolve(TYPE_HASH_TERRAIN_MESH, CELL_TERRAIN_MESH)
        .ok_or_else(|| format!("0x{CELL_TERRAIN_MESH:08X}: no terrainmesh in {:?}", assets.paths()))?;
    let vz_edge = TerrainCell::decode(&vz_cell_bytes)?.edge_extent()?;

    let apt_hash = pandemic_hash_m2(APARTMENT_MODEL);
    let level = out.parent().and_then(Path::parent).ok_or_else(|| format!("{}: not inside a <level>/layer folder", out.display()))?;

    // The cell's terrainmesh as the Shipment holds it: the SW-reshaped cell (the level's ground is
    // Pyongyang, not the PMC compound), so it is NOT vz.wad's bytes. `displace` pins the cell-edge
    // vertices, so its edge extent must still equal vz.wad's — the seam with the neighbouring cells
    // stays closed and the cell fills its retail TerrainObject frame. Every surface the apartment and
    // spawn sit on is sampled from THIS cell.
    let tm_path = level.join("terrainmesh").join(format!("0x{CELL_TERRAIN_MESH:08X}.0.ucfx"));
    let tm_bytes = fs::read(&tm_path).map_err(|e| format!("the cell's terrainmesh: read {}: {e}", tm_path.display()))?;
    if tm_bytes.get(0..4) != Some(b"UCFX".as_slice()) {
        return Err(format!("{}: not a UCFX container", tm_path.display()));
    }
    if let Some(issues) = mercs2_formats::ucfx::verify_ucfx_container(&tm_bytes, "terrainmesh", TYPE_HASH_TERRAIN_MESH) {
        return Err(format!("{}: {:?}", tm_path.display(), issues.iter().map(|i| format!("{}: {}", i.context, i.detail)).collect::<Vec<_>>()));
    }
    let cell = TerrainCell::decode(&tm_bytes).map_err(|e| format!("{}: {e}", tm_path.display()))?;
    let (elo, ehi) = cell.edge_extent()?;
    if (elo, ehi) != vz_edge {
        return Err(format!(
            "{}: its edge extent {:?} is not vz.wad's {vz_edge:?}; the seam with the neighbouring cells would open (displace must pin the cell-edge vertices)",
            tm_path.display(),
            (elo, ehi)
        ));
    }
    println!(
        "terrainmesh {}: {} bytes, UCFX, decodes as a cell; edge extent {:?} equals vz.wad's (seam preserved); it reshapes vz's 0x{CELL_TERRAIN_MESH:08X} to SW's ground",
        tm_path.display(),
        tm_bytes.len(),
        (elo, ehi)
    );
    let (cx0, cx1, cz0, cz1) = (centre[0] + elo[0], centre[0] + ehi[0], centre[2] + elo[1], centre[2] + ehi[1]);
    println!("cell 0x{CELL_TERRAIN_MESH:08X}: TerrainObject 0x{:08X} at {centre:?}; world X {cx0}..{cx1}, Z {cz0}..{cz1}", tile.key);
    let inside = |p: [f32; 2]| p[0] >= cx0 && p[0] <= cx1 && p[1] >= cz0 && p[1] <= cz1;

    // The cell's retail entity: its TerrainObject layer's COMP scaffold, Transform tail and flgs state.
    let tcomp = comp_scaffold(retail.values().map(Vec::as_slice), TERRAIN_COMP)?;
    let (tail, retail_flgs) = retail_cell_records(&retail, tile.key)?;
    if retail_flgs != FLGS_TERRAIN_OBJECT {
        return Err(format!("the retail cell 0x{:08X}'s flgs state {} is not FLGS_TERRAIN_OBJECT", tile.key, hex(&retail_flgs)));
    }
    println!("retail cell entity 0x{:08X}: Transform tail {}, flgs state = FLGS_TERRAIN_OBJECT; TerrainObject info {} schm {}", tile.key, hex(&tail), hex(&tcomp.0), hex(&tcomp.1));
    // The tail's first word is the Transform's `Parent` (placement_data_format.md §2.5): a template.
    let parent = u32_at(&tail, 0).ok_or("short tail")?;
    let world = mercs2_formats::worldentity::WorldEntity::parse(&we).map_err(|e| format!("worldentity: {e}"))?;
    let named: Vec<String> = world.names()?.into_iter().filter(|(_, ks)| ks.contains(&parent)).map(|(n, _)| n).collect();
    let [template] = named.as_slice() else {
        return Err(format!("the cell's Transform Parent 0x{parent:08X} names {} worldentity templates; one was expected", named.len()));
    };
    println!("the cell's Transform Parent 0x{parent:08X} is worldentity template {template:?}");
    for (h, c) in &retail {
        let roots = parse_ucfx_tree(c)?;
        let Some((_, data, count)) = comp_of(&roots, "LowResTerrainObject") else { continue };
        for (k, r) in comp_records("LowResTerrainObject", data, count)? {
            if u32_at(&r, 8) == Some(tile.key) {
                let lo = u32_at(&r, 4).ok_or("short LowResTerrainObject record")?;
                let resolves = assets.resolve(TYPE_HASH_LOWRES_TERRAIN, lo).map(|b| b.len());
                println!(
                    "retail LowResTerrainObject 0x{k:08X} (layer 0x{h:08X}) names the cell's key; its word 0x{lo:08X} as lowresterrain 0x{TYPE_HASH_LOWRES_TERRAIN:08X}: {}; the playground layer carries no LowResTerrainObject",
                    resolves.map_or("not found".to_string(), |n| format!("{n} bytes"))
                );
            }
        }
    }

    let apt_path = level.join("model").join(format!("0x{apt_hash:08X}.0.ucfx"));
    let apt_bytes = fs::read(&apt_path).map_err(|e| format!("the apartment model {APARTMENT_MODEL} (0x{apt_hash:08X}): read {}: {e}", apt_path.display()))?;
    let apt = model_facts(&apt_bytes).map_err(|e| format!("{}: {e}", apt_path.display()))?;
    print_model(&format!("apartment {APARTMENT_MODEL} 0x{apt_hash:08X} ({})", apt_path.display()), &apt);
    // The footprint covers both the vertices and the INFO box.
    let (mut flo, mut fhi) = apt.vertex_box;
    if let Some((ilo, ihi)) = apt.info_box {
        for k in 0..3 {
            flo[k] = flo[k].min(ilo[k]);
            fhi[k] = fhi[k].max(ihi[k]);
        }
    }
    // The apartment stands at the cell centre: the SW world point the terrain was reshaped around
    // (`sw-terrain-displace --center-x/-z`), so that is exactly where the reshaped ground is the
    // apartment's own Pyongyang block, turned to its authored SW orientation ([`APARTMENT_QUAT`]).
    let (ax, az) = (centre[0], centre[2]);
    let corners = [[ax + flo[0], az + flo[2]], [ax + fhi[0], az + flo[2]], [ax + flo[0], az + fhi[2]], [ax + fhi[0], az + fhi[2]]];
    if let Some(c) = corners.iter().find(|c| !inside(**c)) {
        return Err(format!("the apartment's footprint corner {c:?} is off the cell"));
    }
    let mut samples = vec![[ax, az]];
    samples.extend(corners);
    let heights = surface_at(&cell, centre, &samples)?;
    for (p, h) in samples.iter().zip(&heights) {
        println!("  surface at ({}, {}), highest first: {h:.3?}", p[0], p[1]);
    }
    // The model's base sits on the displaced ground under its origin: pos.y lifts the model so its
    // lowest vertex (flo[1], the footprint's min Y in model-local metres) meets that surface.
    let ground_origin = heights[0][0];
    let apt_min_y = flo[1] as f64;
    let apt_y = (ground_origin - apt_min_y) as f32;
    let tops: Vec<f64> = heights.iter().map(|h| h[0]).collect();
    let spread = tops.iter().copied().fold(f64::NEG_INFINITY, f64::max) - tops.iter().copied().fold(f64::INFINITY, f64::min);
    if spread > FOOTPRINT_SPREAD_MAX {
        return Err(format!(
            "the apartment's footprint ground spans {spread:.3} m (origin + corner tops {tops:.3?}), over the {FOOTPRINT_SPREAD_MAX} m limit — the cell was not reshaped to SW's (flat) ground under the apartment; nothing written"
        ));
    }
    println!(
        "apartment at ({ax}, {apt_y:.3}, {az}), quat {APARTMENT_QUAT:?}: origin ground {ground_origin:.3} − model min-Y {apt_min_y:.3}; the footprint's ground spans {spread:.3} m (≤ {FOOTPRINT_SPREAD_MAX} m)"
    );

    // The player spawn is NOT a layer entity (the master script's `_tSpawnLocations` drives it via
    // `MrxPlayer.SetSpawnLocations` — proven, no marker needed). Compute the two spawn points on the
    // displaced ground, SPAWN_GAP past the apartment's +X footprint edge and SPAWN_X_GAP apart, and
    // print them to copy verbatim into `src/playground.lua`.
    let spawn_x = ax + fhi[0] + SPAWN_GAP;
    let spawns = [[spawn_x, az], [spawn_x + SPAWN_X_GAP, az]];
    for s in &spawns {
        if !inside(*s) {
            return Err(format!("spawn point {s:?} is off the cell"));
        }
    }
    let spawn_h = surface_at(&cell, centre, &spawns)?;
    for (s, h) in spawns.iter().zip(&spawn_h) {
        let gap = (h[0] - ground_origin).abs();
        if gap > SPAWN_GROUND_TOL {
            return Err(format!(
                "spawn point {s:?} ground {:.3} m differs from the apartment ground {ground_origin:.3} m by {gap:.3} m, over the {SPAWN_GROUND_TOL} m limit — it is off the flat plateau; nothing written",
                h[0]
            ));
        }
    }
    println!("spawn points for the master script's _tSpawnLocations (copy into src/playground.lua, {{x, y, z, yaw}}):");
    for (s, h) in spawns.iter().zip(&spawn_h) {
        println!("  {{{:.3}, {:.3}, {:.3}, 0}},  -- surface highest first {h:.3?}", s[0], h[0], s[1]);
    }

    // The layer.
    let apartment = NewEntity {
        key: APARTMENT_KEY,
        model_hash: apt_hash,
        pos: [ax, apt_y, az],
        quat: APARTMENT_QUAT,
        name: APARTMENT_MODEL.to_string(),
    };
    let terrain = NewTerrain {
        key: TERRAIN_KEY,
        terrainmesh_hash: CELL_TERRAIN_MESH,
        pos: tile.pos,
        quat: tile.quat,
        tail,
        name: TERRAIN_NAME.to_string(),
    };
    let fresh = empty_layer(carrier, &scaffold)?;
    let with_apartment = insert_entity(&fresh, &apartment, FLGS_MODEL_PLACEMENT)?;
    // `--no-terrain` leaves the cell's TerrainObject record out (the bisect of a load stall); the
    // apartment is built exactly as with it.
    let container = if no_terrain {
        with_apartment
    } else {
        insert_terrain(&with_apartment, &terrain, StoredName::Suffixed, &tcomp, FLGS_TERRAIN_OBJECT)?
    };

    // Gates.
    let r = read_layer_records(&container)?;
    // A layer already at `out` keeps its apartment: the same key, name, model and flgs state. Its
    // position follows the apartment model's footprint and the displaced ground, so it may move; the
    // move is printed.
    if out.exists() {
        let was = fs::read(out).map_err(|e| format!("read {}: {e}", out.display()))?;
        let w = read_layer_records(&was).map_err(|e| format!("{}: {e}", out.display()))?;
        let keep = |k: u32| k == APARTMENT_KEY;
        let same = w.names.iter().filter(|x| keep(x.0)).eq(r.names.iter().filter(|x| keep(x.0)))
            && w.models.iter().filter(|x| keep(x.0)).eq(r.models.iter().filter(|x| keep(x.0)))
            && w.flags.iter().filter(|x| keep(x.0)).eq(r.flags.iter().filter(|x| keep(x.0)));
        let one = w.names.iter().filter(|x| keep(x.0)).count() == 1;
        if !same || !one {
            return Err(format!(
                "{} holds an apartment other than the one built now (or none); nothing written\n  there: {w:?}\n  built: {r:?}",
                out.display()
            ));
        }
        let at = |l: &mercs2_formats::placement_build::LayerRecords| l.transforms.iter().find(|t| t.0 == APARTMENT_KEY).map(|t| (t.1, t.2));
        println!("{}: entity 0x{APARTMENT_KEY:08X} kept; Transform there {:?}, built {:?}", out.display(), at(&w), at(&r));
    }
    let mut want_names = vec![(APARTMENT_KEY, format!("{APARTMENT_MODEL} 0x{APARTMENT_KEY:08x}"))];
    let mut want_tf: Vec<_> = vec![(apartment.key, apartment.pos, apartment.quat, [0u8; 6])];
    let mut want_flags = vec![(APARTMENT_KEY, FLGS_MODEL_PLACEMENT)];
    if !no_terrain {
        want_names.push((TERRAIN_KEY, format!("{TERRAIN_NAME} 0x{TERRAIN_KEY:08x}")));
        want_tf.push((TERRAIN_KEY, terrain.pos, terrain.quat, terrain.tail));
        want_flags.push((TERRAIN_KEY, FLGS_TERRAIN_OBJECT));
    }
    if r.names != want_names {
        return Err(format!("read back, the Name records are {:?}, not {want_names:?}", r.names));
    }
    let want_models = vec![(APARTMENT_KEY, apt_hash)];
    if r.models != want_models {
        return Err(format!("read back, the ModelName records are {:?}, not {want_models:?}", r.models));
    }
    if r.transforms != want_tf {
        return Err(format!("read back, the Transform records are {:?}, not {want_tf:?}", r.transforms));
    }
    if r.flags != want_flags {
        return Err(format!("read back, the flgs records are {:?}, not {want_flags:?}", r.flags));
    }
    let terr = read_terrain_records(&container)?;
    let want_terr: Vec<(u32, u32)> = if no_terrain { vec![] } else { vec![(TERRAIN_KEY, CELL_TERRAIN_MESH)] };
    if terr != want_terr {
        return Err(format!("read back, the TerrainObject records are {terr:08X?}, not {want_terr:08X?}"));
    }
    println!("read_layer_records + read_terrain_records: exactly the entities built (terrain record {}), keys, names, models, positions, flgs as built", if no_terrain { "absent" } else { "present" });
    let csum_at = container.len() - 8;
    let stored = u32_at(&container, csum_at + 4).ok_or("no CSUM word")?;
    let computed = mercs2_formats::crc32::crc32_mercs2(&container[..csum_at]);
    if &container[csum_at..csum_at + 4] != b"CSUM" || stored != computed {
        return Err(format!("CSUM: stored 0x{stored:08X}, computed 0x{computed:08X}"));
    }
    let block = mercs2_formats::placement_build::append_entry(&0u32.to_le_bytes(), layer_hash, TYPE_HASH_LAYER, &container)?;
    let (parsed, issues) = mercs2_formats::ucfx::walk_decompressed_block(&block, LAYER_NAME);
    if !issues.is_empty() || parsed.containers.len() != 1 || parsed.containers[0] != container {
        return Err(format!("as a block entry: {} containers, issues {:?}", parsed.containers.len(), issues.iter().map(|i| format!("{}: {}", i.context, i.detail)).collect::<Vec<_>>()));
    }
    let tiles = mercs2_formats::placement::load_terrain_tiles(&block)?;
    if no_terrain {
        if !tiles.is_empty() {
            return Err(format!("load_terrain_tiles finds {} tiles in the layer built without the cell", tiles.len()));
        }
        println!("load_terrain_tiles: no tile, as built with --no-terrain");
    } else {
        let [t] = tiles.as_slice() else {
            return Err(format!("load_terrain_tiles finds {} tiles in the layer; one was expected", tiles.len()));
        };
        if (t.key, t.terrainmesh_hash, t.pos, t.quat) != (TERRAIN_KEY, CELL_TERRAIN_MESH, tile.pos, tile.quat) {
            return Err(format!("load_terrain_tiles reads {t:?}"));
        }
        println!("load_terrain_tiles: one tile, key 0x{:08X}, terrainmesh 0x{:08X}, at {:?} {:?}", t.key, t.terrainmesh_hash, t.pos, t.quat);
    }
    if mercs2_formats::ucfx::write_ucfx_tree(&parse_ucfx_tree(&container)?) != container {
        return Err("the container does not rewrite to its own bytes".into());
    }
    println!("CSUM 0x{stored:08X} verifies; as a one-entry block walk_decompressed_block finds no issue; the tree rewrites to the same bytes");
    describe_layer(LAYER_NAME, &container, &retail_classes(retail.values().map(Vec::as_slice))?)?;
    if let Some(dir) = out.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    }
    fs::write(out, &container).map_err(|e| format!("write {}: {e}", out.display()))?;
    println!("wrote {} ({} bytes)", out.display(), container.len());
    Ok(())
}

fn describe_markers(wadpath: &str) -> Result<(), String> {
    let mut w = wad::open(wadpath).map_err(|e| format!("open {wadpath}: {e}"))?;
    for name in MARKER_CANDIDATES {
        match retail_model(&mut w, name).and_then(|c| model_facts(&c)) {
            Ok(m) => print_model(&format!("marker candidate {name} 0x{:08X}", pandemic_hash_m2(name)), &m),
            Err(e) => println!("marker candidate {name}: {e}"),
        }
    }
    Ok(())
}

/// The `data` body and `info` record count of the COMP of class `class` in `roots`.
fn comp_of<'a>(roots: &'a [UcfxNode], class: &str) -> Option<(&'a UcfxNode, &'a [u8], u32)> {
    let n = roots.iter().find(|n| &n.tag == b"COMP" && class_of(n).as_deref() == Some(class))?;
    let info = n.children.first()?.body.as_deref()?;
    let data = n.children.iter().find(|x| &x.tag == b"data")?.body.as_deref()?;
    Some((n, data, u32_at(info, class.len() + 1 + 8)?))
}

/// A COMP's records as (key, bytes): `Name` records end at their NUL and a flag byte; the others
/// are `data.len() / count` bytes each, which must divide evenly.
fn comp_records(class: &str, data: &[u8], count: u32) -> Result<Vec<(u32, Vec<u8>)>, String> {
    let mut out = Vec::new();
    if class == "Name" {
        let mut o = 0usize;
        while o < data.len() {
            let key = u32_at(data, o).ok_or_else(|| format!("Name data ends inside a key at +{o}"))?;
            let z = data[o + 4..].iter().position(|&b| b == 0).ok_or_else(|| format!("Name 0x{key:08X} has no NUL"))?;
            let end = o + 4 + z + 2;
            out.push((key, data.get(o..end).ok_or_else(|| format!("Name 0x{key:08X} runs past its data"))?.to_vec()));
            o = end;
        }
    } else {
        if count == 0 || data.len() % count as usize != 0 {
            return Err(format!("{class}: {} data bytes do not split into {count} records", data.len()));
        }
        let stride = data.len() / count as usize;
        out.extend(data.chunks(stride).map(|r| (u32_at(r, 0).unwrap_or(0), r.to_vec())));
    }
    if out.len() != count as usize {
        return Err(format!("{class}: info counts {count} records, data holds {}", out.len()));
    }
    Ok(out)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The `Transform` tail and `flgs` state of the retail entity `key`, read from the one retail layer
/// whose `TerrainObject` COMP has a record for it.
fn retail_cell_records(retail: &BTreeMap<u32, Vec<u8>>, key: u32) -> Result<([u8; 6], [u8; 32]), String> {
    let mut found = Vec::new();
    for (h, c) in retail {
        let roots = parse_ucfx_tree(c)?;
        let Some((_, data, count)) = comp_of(&roots, TERRAIN_COMP) else { continue };
        if !comp_records(TERRAIN_COMP, data, count)?.iter().any(|r| r.0 == key) {
            continue;
        }
        let (_, td, tn) = comp_of(&roots, "Transform").ok_or_else(|| format!("layer 0x{h:08X} has no Transform"))?;
        let tf = comp_records("Transform", td, tn)?;
        let [(_, t)] = &tf.iter().filter(|r| r.0 == key).collect::<Vec<_>>()[..] else {
            return Err(format!("layer 0x{h:08X} does not hold one Transform record for 0x{key:08X}"));
        };
        let fl = roots.iter().find(|n| &n.tag == b"flgs").and_then(|n| n.body.as_deref()).ok_or_else(|| format!("layer 0x{h:08X} has no flgs"))?;
        let n = u32_at(fl, 0).ok_or("flgs has no count")? as usize;
        let states: Vec<&[u8]> = (0..n).filter_map(|i| fl.get(4 + 36 * i..4 + 36 * (i + 1))).filter(|r| u32_at(r, 0) == Some(key)).collect();
        let [s] = states[..] else {
            return Err(format!("layer 0x{h:08X} holds {} flgs records for 0x{key:08X}", states.len()));
        };
        let mut tail = [0u8; 6];
        tail.copy_from_slice(&t[36..42]);
        let mut state = [0u8; 32];
        state.copy_from_slice(&s[4..36]);
        found.push((tail, state));
    }
    match found[..] {
        [one] => Ok(one),
        _ => Err(format!("{} retail TerrainObject layers hold the entity 0x{key:08X}; one was expected", found.len())),
    }
}

/// How retail places a hi-res terrain cell: every layer with a `TerrainObject` COMP, that COMP's
/// `info`/`schm` bodies, which COMPs its entities have records in, the distinct `Transform` tails,
/// `flgs` states and name forms of those entities, every record of [`CELL_TERRAIN_MESH`]'s entity,
/// the `LowResTerrainObject` record that names that entity, and every retail layer holding its key.
fn describe_terrain(retail: &BTreeMap<u32, Vec<u8>>) -> Result<(), String> {
    let mut cell_key = None;
    for (h, c) in retail {
        let roots = parse_ucfx_tree(c)?;
        let Some((comp, data, count)) = comp_of(&roots, "TerrainObject") else { continue };
        let info = comp.children.first().and_then(|n| n.body.as_deref()).unwrap_or(&[]);
        let schm = comp.children.iter().find(|n| &n.tag == b"schm").and_then(|n| n.body.as_deref()).unwrap_or(&[]);
        println!("TerrainObject layer 0x{h:08X}: {count} records, {} data bytes", data.len());
        println!("  info ({} bytes) {}", info.len(), hex(info));
        println!("  schm ({} bytes) {}", schm.len(), hex(schm));
        let recs = comp_records("TerrainObject", data, count)?;
        let keys: BTreeSet<u32> = recs.iter().map(|r| r.0).collect();
        let classes: Vec<String> = roots.iter().filter(|n| &n.tag == b"COMP").filter_map(class_of).collect();
        println!("  COMPs of the layer, in order: {classes:?}");
        for class in &classes {
            let (_, d, n) = comp_of(&roots, class).ok_or_else(|| format!("COMP {class} has no data"))?;
            let rs = comp_records(class, d, n)?;
            let have = rs.iter().filter(|r| keys.contains(&r.0)).count();
            println!("  {class}: {} records, {have} of them of TerrainObject keys", rs.len());
        }
        let (_, td, tn) = comp_of(&roots, "Transform").ok_or("the TerrainObject layer has no Transform")?;
        let mut tails: BTreeMap<Vec<u8>, usize> = BTreeMap::new();
        let mut serials: BTreeMap<u32, usize> = BTreeMap::new();
        for (k, r) in comp_records("Transform", td, tn)? {
            if keys.contains(&k) {
                *tails.entry(r[36..].to_vec()).or_default() += 1;
                *serials.entry(u32_at(&r, 16).unwrap_or(0)).or_default() += 1;
            }
        }
        println!("  Transform of TerrainObject keys: {} distinct tails, {} distinct +16 words", tails.len(), serials.len());
        for (t, n) in tails.iter().take(8) {
            println!("    tail {} x{n}", hex(t));
        }
        for (w, n) in serials.iter().take(4) {
            println!("    +16 word 0x{w:08X} x{n}");
        }
        let fl = roots.iter().find(|n| &n.tag == b"flgs").and_then(|n| n.body.as_deref()).ok_or("no flgs")?;
        let fcount = u32_at(fl, 0).ok_or("flgs has no count")? as usize;
        let mut states: BTreeMap<Vec<u8>, usize> = BTreeMap::new();
        for i in 0..fcount {
            let r = fl.get(4 + 36 * i..4 + 36 * (i + 1)).ok_or("flgs short")?;
            if keys.contains(&u32_at(r, 0).unwrap_or(0)) {
                *states.entry(r[4..].to_vec()).or_default() += 1;
            }
        }
        println!("  flgs of TerrainObject keys: {} distinct states", states.len());
        for (s, n) in &states {
            let bits: Vec<usize> = (0..256).filter(|b| s[b / 8] >> (b % 8) & 1 == 1).collect();
            println!("    state {} (bits {bits:?}) x{n}", hex(s));
        }
        let (_, nd, nn) = comp_of(&roots, "Name").ok_or("the TerrainObject layer has no Name")?;
        let names = comp_records("Name", nd, nn)?;
        let mut suffixed = 0usize;
        for (k, r) in names.iter().filter(|r| keys.contains(&r.0)) {
            let s = String::from_utf8_lossy(&r[4..r.len() - 2]).into_owned();
            suffixed += usize::from(s.ends_with(&format!(" 0x{k:08x}")));
        }
        println!("  Name of TerrainObject keys: {suffixed} of {} end \" 0x<key>\"", keys.len());
        for (k, r) in names.iter().filter(|r| keys.contains(&r.0)).take(3) {
            println!("    0x{k:08X} {:?} flag byte {:02x}", String::from_utf8_lossy(&r[4..r.len() - 2]), r[r.len() - 1]);
        }
        if let Some((k, r)) = recs.iter().find(|r| u32_at(&r.1, 4) == Some(CELL_TERRAIN_MESH)) {
            cell_key = Some(*k);
            println!("  cell 0x{CELL_TERRAIN_MESH:08X}: TerrainObject record {}", hex(r));
            for class in &classes {
                let (_, d, n) = comp_of(&roots, class).ok_or_else(|| format!("COMP {class} has no data"))?;
                for (_, rr) in comp_records(class, d, n)?.iter().filter(|x| x.0 == *k) {
                    println!("    {class} record ({} bytes) {}", rr.len(), hex(rr));
                }
            }
            for i in 0..fcount {
                let r = &fl[4 + 36 * i..4 + 36 * (i + 1)];
                if u32_at(r, 0) == Some(*k) {
                    println!("    flgs record {}", hex(r));
                }
            }
        }
    }
    let cell_key = cell_key.ok_or_else(|| format!("no retail TerrainObject record draws 0x{CELL_TERRAIN_MESH:08X}"))?;
    let mut hi_keys = BTreeSet::new();
    for c in retail.values() {
        let roots = parse_ucfx_tree(c)?;
        if let Some((_, data, count)) = comp_of(&roots, TERRAIN_COMP) {
            hi_keys.extend(comp_records(TERRAIN_COMP, data, count)?.iter().map(|r| r.0));
        }
    }
    for (h, c) in retail {
        let roots = parse_ucfx_tree(c)?;
        if let Some((_, data, count)) = comp_of(&roots, "LowResTerrainObject") {
            let recs = comp_records("LowResTerrainObject", data, count)?;
            println!("LowResTerrainObject layer 0x{h:08X}: {count} records of {} bytes", data.len() / count.max(1) as usize);
            let third: BTreeSet<u32> = recs.iter().filter_map(|r| u32_at(&r.1, 8)).collect();
            println!(
                "  +8 words: {} distinct, {} of them TerrainObject keys; {} of the {} TerrainObject keys are named",
                third.len(),
                third.intersection(&hi_keys).count(),
                hi_keys.iter().filter(|k| third.contains(k)).count(),
                hi_keys.len()
            );
            for (k, r) in recs.iter().filter(|r| r.1.windows(4).skip(1).any(|w| w == cell_key.to_le_bytes())) {
                println!("  record 0x{k:08X} names the cell's key 0x{cell_key:08X}: {}", hex(r));
            }
        }
        if contains_word(c, cell_key) {
            println!("retail layer 0x{h:08X} holds the word 0x{cell_key:08X}");
        }
    }
    // Transform tails across every retail layer: one tail per layer, or several.
    let (mut single, mut several, mut all) = (0usize, 0usize, BTreeMap::<Vec<u8>, usize>::new());
    let mut where_single: BTreeMap<Vec<u8>, usize> = BTreeMap::new();
    for c in retail.values() {
        let roots = parse_ucfx_tree(c)?;
        let Some((_, d, n)) = comp_of(&roots, "Transform") else { continue };
        if n == 0 {
            continue;
        }
        let mut tails = BTreeSet::new();
        for (_, r) in comp_records("Transform", d, n)? {
            *all.entry(r[36..].to_vec()).or_default() += 1;
            tails.insert(r[36..].to_vec());
        }
        if tails.len() == 1 {
            single += 1;
            *where_single.entry(tails.into_iter().next().unwrap_or_default()).or_default() += 1;
        } else {
            several += 1;
        }
    }
    println!("Transform tails: {single} retail layers carry one tail, {several} carry several; {} distinct tails over every record", all.len());
    let mut by_count: Vec<(&Vec<u8>, &usize)> = all.iter().collect();
    by_count.sort_by(|a, b| b.1.cmp(a.1));
    for (t, n) in by_count.iter().take(6) {
        println!("  tail {} on {n} records, the only tail of {} layers", hex(t), where_single.get(*t).copied().unwrap_or(0));
    }
    Ok(())
}

pub fn run(wadpath: &str, out: Option<String>, describe_block: Option<String>, no_terrain: bool) -> i32 {
    let result = match (out, describe_block) {
        (Some(o), None) => build(wadpath, Path::new(&o), no_terrain),
        (None, Some(b)) if !no_terrain => describe(wadpath, &b).and_then(|()| describe_markers(wadpath)),
        _ => {
            eprintln!("playground-layer: usage: mercs2_probe playground-layer --out <file.ucfx> [--no-terrain] | --describe <block.bin>");
            return 2;
        }
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("playground-layer: {e}");
            1
        }
    }
}

fn describe(wadpath: &str, block_path: &str) -> Result<(), String> {
    let block = fs::read(block_path).map_err(|e| format!("read {block_path}: {e}"))?;
    let layers = block_layers(&block)?;
    if layers.is_empty() {
        return Err(format!("{block_path}: no layer entry"));
    }
    let mut game = mercs2_quartermaster::GameStack::open(&[PathBuf::from(wadpath)]).map_err(|e| e.to_string())?;
    let retail = game.layer_containers()?;
    let classes = retail_classes(retail.values().map(Vec::as_slice))?;
    println!("{} retail layers name {} COMP classes by their first info word", retail.len(), classes.len());
    for (h, c) in &layers {
        describe_layer(&format!("{block_path} layer 0x{h:08X}"), c, &classes)?;
    }
    let base = pandemic_hash_m2("vz_base");
    let c = retail.get(&base).ok_or_else(|| format!("{wadpath}: no layer vz_base (0x{base:08X})"))?;
    describe_layer(&format!("retail vz_base 0x{base:08X}"), c, &classes)?;
    describe_terrain(&retail)
}
