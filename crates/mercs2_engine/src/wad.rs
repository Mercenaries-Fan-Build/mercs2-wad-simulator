//! Load real base-game models directly from a Mercenaries 2 WAD (`vz.wad`).
//!
//! Mirrors `mercs2_smuggler`'s extraction: open the FFCS archive, find model assets via the ASET table
//! (`type_id == 19`, primary), decompress the owning block, and slice out the model container
//! (`type_hash == "model"`) — which is the UCFX container `mesh::build_from_container` consumes.

use mercs2_formats::ffcs::{load_ffcs_archive, FfcsArchive};
use mercs2_formats::sges::{decompress_block, decompress_block_head};
use mercs2_formats::types::TYPE_ID_ANIMATION;
use mercs2_formats::ucfx::parse_block_entry_table;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

pub const MODEL_TYPE_HASH: u32 = 0x5B72_4250; // pandemic_hash_m2("model")
pub const MODEL_ASET_TYPE_ID: u32 = 19;
/// ASET `type_id` of a ground cover pack (`scrub`).
pub const SCRUB_ASET_TYPE_ID: u32 = 12;

pub struct Wad {
    file: File,
    archive: FfcsArchive,
    /// The path this archive was opened from — its identity. Caches that are per-ARCHIVE (the clip
    /// index) must key on this: a WadStack holds several open Wads (base + patch overlays), so a
    /// process-wide "the WAD is fixed" assumption silently serves one archive's data for another.
    path: String,
    /// Small MRU cache of recently decompressed blocks (most-recent last). The hi-res texture
    /// assembler re-reads the same c3 finer-LOD blocks for every texture of a model that shares a
    /// cell subtree; caching the (often multi-MB) decompressed blocks avoids re-inflating them.
    block_cache: Vec<(u16, std::sync::Arc<Vec<u8>>)>,
    /// The archives mounted over this one, in mount order ([`open_stack`]). A lookup by asset hash asks
    /// them first, the last mounted before the rest; everything keyed by a block index is this archive's.
    over: Vec<Wad>,
    /// The reader's hash table (`0x8751D0`): [`asset_key`] to the ASET row that carries it, the first in table
    /// order (rows are inserted in that order into an open-addressing table, without a duplicate check, and the
    /// probe `0x8242B0` answers the first match).
    keys: HashMap<u32, usize>,
}

/// The key an asset is looked up by, from `[name_hash, type_hash]`: their exclusive or, or the name when that
/// is zero (`0x874E71`, and `0x875328` as a reader builds its table).
pub fn asset_key(key: [u32; 2]) -> u32 {
    match key[0] ^ key[1] {
        0 => key[0],
        k => k,
    }
}

/// The reader's hash table of an archive's ASET rows (`0x8751D0`). `types` is the archive's own type table: the
/// header words from `0x48`, as many as the DATA row counts at `0x20`. A row's type hash is the entry its
/// type byte (`+0xC`) indexes; a row whose byte is past the table is not inserted (`0x875317`).
fn key_table(aset: &[mercs2_formats::ffcs::AsetEntry], types: &[u32]) -> HashMap<u32, usize> {
    let mut keys = HashMap::with_capacity(aset.len());
    for (row, e) in aset.iter().enumerate() {
        if let Some(&type_hash) = types.get((e.type_id & 0xFF) as usize) {
            keys.entry(asset_key([e.asset_hash, type_hash])).or_insert(row);
        }
    }
    keys
}

/// The archive's own row for `[name_hash, type_hash]`, if it carries one.
pub fn key_row(wad: &Wad, key: [u32; 2]) -> Option<&mercs2_formats::ffcs::AsetEntry> {
    wad.keys.get(&asset_key(key)).map(|&row| &wad.archive.aset[row])
}

/// Reader slot 1 (`0x874E20`) of a mounted archive: `1` when it carries the key, `0` when it does not, `-2`
/// when its row names no `_P000` block (the word at `+0xA` is `0xFFFF`, `0x875336`).
pub fn key_lookup(wad: &Wad, key: [u32; 2]) -> i32 {
    // The probe answers "no row" for a zero key (`0x8242B9`).
    match key_row(wad, key).filter(|_| asset_key(key) != 0) {
        None => 0,
        Some(e) if e.block_index() == 0xFFFF => -2,
        Some(_) => 1,
    }
}

/// The block a row names at `priority` (reader slot 6, `0x875530`, and slot 2, `0x875760`). Positions 3 down to 0
/// are the words at `+0xA`, `+0x8`, `+0x6`, `+0x4` (`_P000` to `_P003`); counted down from 3, the first unused word
/// ends the chain, and a priority below the chain's last position answers that position's block.
pub fn row_block(row: &mercs2_formats::ffcs::AsetEntry, priority: usize) -> u16 {
    let words = [row.secondary_ref as u16, (row.secondary_ref >> 16) as u16, row.packed_block_ref as u16, row.block_index()];
    let lowest = words.iter().rposition(|&w| w == 0xFFFF).map_or(0, |unused| unused + 1);
    // With `_P000` itself unused `lowest` is 4, past the record; `key_lookup` answers -2 for such a row.
    words.get(priority.max(lowest)).copied().unwrap_or(0xFFFF)
}

/// The type table of an archive header ([`key_table`]).
fn type_table(file: &mut File, archive: &FfcsArchive) -> Result<Vec<u32>, String> {
    let count = mercs2_formats::ffcs::find_chunk(&archive.chunks, b"DATA").ok_or("no DATA row")?.meta as usize;
    let mut header = [0u8; mercs2_formats::ffcs::FFCS_HEADER_SIZE];
    file.seek(SeekFrom::Start(0)).and_then(|_| file.read_exact(&mut header)).map_err(|e| format!("read header: {e}"))?;
    let words = header.get(0x48..0x48 + count.saturating_mul(4)).ok_or_else(|| format!("a type table of {count} does not fit the header"))?;
    Ok((0..count).map(|i| archive.endian.u32(words, 4 * i)).collect())
}

/// The archive a hash lookup reads: the last mounted over `wad` that `holds` the asset, else `wad` itself.
fn owner(wad: &mut Wad, holds: impl Fn(&Wad) -> bool) -> &mut Wad {
    match wad.over.iter().rposition(holds) {
        Some(i) => &mut wad.over[i],
        None => wad,
    }
}

impl Wad {
    /// Whether this archive alone has an ASET row of `name_hash` as a `type_id` asset.
    fn has_row(&self, name_hash: u32, type_id: u32) -> bool {
        self.archive.aset.iter().any(|e| e.asset_hash == name_hash && e.type_id == type_id)
    }

    /// How many blocks the archive holds.
    pub fn block_count(&self) -> u16 {
        self.archive.paths.len() as u16
    }

    /// The archive path of a block.
    pub fn block_path(&self, block: u16) -> &str {
        self.archive.paths.get(block as usize).map_or("", String::as_str)
    }
}

/// Discover `vz.wad` from the game's EA Games registry key
/// (`HKLM\SOFTWARE\WOW6432Node\EA Games\Mercenaries 2 World in Flames` → `Install Dir` + `data\vz.wad`).
/// Returns the path only if the file actually exists.
#[cfg(windows)]
pub fn registry_vz_wad() -> Option<String> {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;
    let key = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"SOFTWARE\WOW6432Node\EA Games\Mercenaries 2 World in Flames")
        .ok()?;
    let dir: String = key.get_value("Install Dir").ok()?;
    let mut p = std::path::PathBuf::from(dir);
    p.push("data");
    p.push("vz.wad");
    p.exists().then(|| p.to_string_lossy().into_owned())
}

#[cfg(not(windows))]
pub fn registry_vz_wad() -> Option<String> {
    None
}

/// The name of the environment variable that overrides WAD discovery. Accepts the same file-or-folder
/// forms [`resolve_vz_wad`] does.
pub const VZ_WAD_ENV: &str = "VZ_WAD";

/// Turn a user-supplied path into an actual `vz.wad` file path.
///
/// Accepts whichever of these the user has in hand — a game *folder* is the form people actually know,
/// and requiring the full `…/data/vz.wad` is a papercut:
///
/// - the install root (`…/Mercenaries 2 World in Flames`) → probes `data/vz.wad`
/// - the `data` folder itself → probes `vz.wad`
/// - the `vz.wad` file directly
///
/// Returns `None` if nothing on those probes exists, so callers can fall through to the next source.
pub fn vz_wad_in(path: impl AsRef<std::path::Path>) -> Option<String> {
    let p = path.as_ref();
    // A file that exists is taken as-is — this also lets a caller point at a renamed or copied archive
    // rather than insisting on the shipped filename.
    if p.is_file() {
        return Some(p.to_string_lossy().into_owned());
    }
    // Retail layout is `<install>/data/vz.wad`; accept either level. `data` first so an install root
    // that also happens to hold a stray `vz.wad` still prefers the real one.
    for probe in [p.join("data").join("vz.wad"), p.join("vz.wad")] {
        if probe.is_file() {
            return Some(probe.to_string_lossy().into_owned());
        }
    }
    None
}

/// Resolve `vz.wad` from, in order: an explicit path (CLI flag), `$VZ_WAD`, then the EA Games registry
/// key. The first two accept a folder or a file (see [`vz_wad_in`]); the registry is Windows-only and
/// yields nothing elsewhere, which is why an explicit path has to exist at all — a non-Windows host, or
/// a copied-off `data` folder, has no registry key to read.
pub fn resolve_vz_wad(explicit: Option<&str>) -> Option<String> {
    if let Some(p) = explicit.filter(|s| !s.is_empty()) {
        return vz_wad_in(p);
    }
    // Delegate the environment scan so this honours EVERY variable, in the same order, as
    // `crate::paths::resolve_game_dir` and the headless crates. This used to read `VZ_WAD` alone,
    // which meant `MERCS2_GAME_DIR` — the documented primary name — silently did nothing here and
    // WAD-dependent tests reported "no wad" while the install was perfectly well configured.
    if let Some(p) = mercs2_formats::game_paths::vz_wad_from_env() {
        return Some(p.to_string_lossy().into_owned());
    }
    registry_vz_wad()
}

pub fn open(path: &str) -> Result<Wad, String> {
    let mut file = File::open(path).map_err(|e| format!("open {path}: {e}"))?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    let archive =
        load_ffcs_archive(&mut file, size).map_err(|e| format!("parse FFCS archive: {e}"))?;
    let types = type_table(&mut file, &archive).map_err(|e| format!("{path}: {e}"))?;
    let keys = key_table(&archive.aset, &types);
    Ok(Wad { file, archive, path: path.to_string(), block_cache: Vec::new(), over: Vec::new(), keys })
}

/// Open `paths[0]` with the rest mounted over it, in mount order: a lookup by asset hash answers the last
/// mounted archive's copy, as the mounted stack does (`FUN_00875E80` / `FUN_00876150`, a reverse search).
pub fn open_stack(paths: &[String]) -> Result<Wad, String> {
    let (first, over) = paths.split_first().ok_or("an archive stack of no archives")?;
    let mut w = open(first)?;
    w.over = over.iter().map(|p| open(p)).collect::<Result<_, _>>()?;
    Ok(w)
}

/// The paths [`open_stack`] opens this archive and the ones over it from.
pub fn stack_paths(wad: &Wad) -> Vec<String> {
    std::iter::once(wad).chain(&wad.over).map(|w| w.path.clone()).collect()
}

/// Whether the archive, or one mounted over it, has an ASET row of `name_hash` as a `type_id` asset.
pub fn has_asset(wad: &Wad, name_hash: u32, type_id: u32) -> bool {
    std::iter::once(wad).chain(&wad.over).any(|w| w.has_row(name_hash, type_id))
}

/// The archive's identity (the path it was opened from) — the key for any per-archive cache.
pub fn wad_path(wad: &Wad) -> &str {
    &wad.path
}

/// Every row of the archive's asset table.
pub fn aset_entries(wad: &Wad) -> &[mercs2_formats::ffcs::AsetEntry] {
    &wad.archive.aset
}

/// Every ASET `(type_id, is_primary, block_index)` a hash appears under (any type). For diagnosing
/// what asset type a name-hash resolves to (e.g. model=19 vs a foliage/other type).
pub fn aset_types(wad: &Wad, name_hash: u32) -> Vec<(u32, bool, u16)> {
    wad.archive
        .aset
        .iter()
        .filter(|e| e.asset_hash == name_hash)
        .map(|e| (e.type_id, e.is_primary(), e.block_index()))
        .collect()
}

/// Every block carrying an ASET row of `type_id`, primaries first, in table order, deduped.
///
/// The lookup path for the **singleton** asset classes (ASET `type_id` 0 — `watermap`,
/// `materialtable`, `0x34612F86`), for callers with no name to ask for: a chunk's `name_hash` is an
/// authored hash. The block's entry table is then walked for the `type_hash` of the wanted class.
pub fn aset_blocks_for_type_id(wad: &Wad, type_id: u32) -> Vec<u16> {
    let rows = || wad.archive.aset.iter().filter(|e| e.type_id == type_id);
    let mut v: Vec<u16> = rows().filter(|e| e.is_primary()).map(|e| e.block_index()).collect();
    v.extend(rows().filter(|e| !e.is_primary()).map(|e| e.block_index()));
    let mut seen = std::collections::HashSet::new();
    v.retain(|b| seen.insert(*b));
    v
}

/// The chunk of a singleton class, found as [`aset_blocks_for_type_id`] says the engine finds one. `None`
/// when no block of this archive, nor of one mounted over it, carries the class, as a level with no trees
/// has no `foliage`.
pub fn singleton_chunk(wad: &mut Wad, type_hash: u32) -> Result<Option<Vec<u8>>, String> {
    for over in wad.over.iter_mut().rev() {
        if let Some(chunk) = singleton_chunk(over, type_hash)? {
            return Ok(Some(chunk));
        }
    }
    let type_id = mercs2_formats::types::type_id_for_type_hash(type_hash)
        .ok_or_else(|| format!("0x{type_hash:08X} is not an asset class"))?;
    for block in aset_blocks_for_type_id(wad, type_id) {
        let dec = cached_block(wad, block)?;
        let spans = mercs2_formats::ucfx::block_chunk_spans(&dec).map_err(|e| format!("block {block}: {e}"))?;
        if let Some((_, range)) = spans.iter().find(|(e, _)| e.type_hash == type_hash) {
            return Ok(Some(dec[range.clone()].to_vec()));
        }
    }
    Ok(None)
}

/// Every distinct ASET `(name_hash, type_id, is_primary)` in the archive — for reverse-name hunts over
/// assets that aren't primary models (e.g. props whose mesh isn't a type-19 primary ASET, like the
/// recruitheli mesh). Sorted + deduped.
pub fn all_asets(wad: &Wad) -> Vec<(u32, u32, bool)> {
    let mut v: Vec<(u32, u32, bool)> = wad
        .archive
        .aset
        .iter()
        .map(|e| (e.asset_hash, e.type_id, e.is_primary()))
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// All model assets as `(name_hash, block_index)` from primary ASET entries, sorted + deduped.
pub fn model_list(wad: &Wad) -> Vec<(u32, u16)> {
    let mut v: Vec<(u32, u16)> = wad
        .archive
        .aset
        .iter()
        .filter(|e| e.type_id == MODEL_ASET_TYPE_ID && e.is_primary())
        .map(|e| (e.asset_hash, e.block_index()))
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// Like [`model_list`] but INCLUDES non-primary model ASET entries. Some multi-block models register
/// only non-primary (e.g. `al_veh_boat_destroyer`), so `model_list` excludes them entirely; a complete
/// census/pack needs them and reaches them via [`extract_container`] (which itself falls back to
/// non-primary). One `(name_hash, block_index)` per distinct model, sorted + deduped by hash.
pub fn model_list_all(wad: &Wad) -> Vec<(u32, u16)> {
    let mut v: Vec<(u32, u16)> = wad
        .archive
        .aset
        .iter()
        .filter(|e| e.type_id == MODEL_ASET_TYPE_ID)
        .map(|e| (e.asset_hash, e.block_index()))
        .collect();
    v.sort_unstable();
    v.dedup_by_key(|(h, _)| *h);
    v
}

/// Every model of `wad` ([`model_list_all`]) with its container and HIER nodes, block by block so
/// each block decompresses once. A model is sliced out of its decompressed block; one that slice
/// cannot resolve (a multi-block model, e.g. `al_veh_boat_destroyer`) is extracted whole
/// ([`extract_container`]). `each(model, read)`: `Ok((container, hier))` (`hier` empty when the
/// model has none), `Err` naming why neither read found it — a block that does not decompress fails
/// each of its models. `progress(done_blocks, total_blocks)` after each block.
pub fn for_each_model_hier(
    wad: &mut Wad,
    mut progress: impl FnMut(usize, usize),
    mut each: impl FnMut(u32, Result<(&[u8], Vec<mercs2_formats::orchestrator::HierNode>), String>),
) {
    use mercs2_formats::orchestrator::parse_hier;
    let mut by_block: std::collections::BTreeMap<u16, Vec<u32>> = std::collections::BTreeMap::new();
    for (hash, block) in model_list_all(wad) {
        by_block.entry(block).or_default().push(hash);
    }
    let total = by_block.len();
    for (bi, (block, models)) in by_block.into_iter().enumerate() {
        let dec = decompress_block_index(wad, block);
        for m in models {
            let sliced = dec.as_ref().ok().and_then(|d| model_span_in(d, m));
            let hier = sliced.as_deref().map(parse_hier).unwrap_or_default();
            if let (Some(c), false) = (&sliced, hier.is_empty()) {
                each(m, Ok((c, hier)));
                continue;
            }
            match extract_container(wad, m) {
                Ok(c) => {
                    let hier = parse_hier(&c);
                    each(m, Ok((&c, hier)));
                }
                Err(e) => match (&dec, sliced) {
                    // The block read, the slice found the model, it has no HIER: that is the answer.
                    (Ok(_), Some(c)) => each(m, Ok((&c, Vec::new()))),
                    (Err(be), _) => each(m, Err(format!("block {block}: {be}; whole extract: {e}"))),
                    (Ok(_), None) => each(m, Err(e)),
                },
            }
        }
        progress(bi + 1, total);
    }
}

/// Slice the model container (`type_hash == "model"`) out of a decompressed block.
/// The model container for `name_hash` inside an already-decompressed block, if that block carries
/// one. A model's LODs are not all in its primary ASET block (see `extract_texture_hires` for the
/// same pattern on mips), so callers that assemble across a cell subtree need to ask block-by-block.
pub fn model_span_in(decompressed: &[u8], name_hash: u32) -> Option<Vec<u8>> {
    let (s, e) = find_model_span(decompressed, Some(name_hash))?;
    Some(decompressed[s..e].to_vec())
}

fn find_model_span(decompressed: &[u8], want: Option<u32>) -> Option<(usize, usize)> {
    let (count, entries) = parse_block_entry_table(decompressed);
    let mut offset = 4 + count as usize * 16;
    for e in &entries {
        let end = offset + e.chunk_size as usize;
        if e.type_hash == MODEL_TYPE_HASH
            && want.map_or(true, |w| e.name_hash == w)
            && end <= decompressed.len()
        {
            return Some((offset, end));
        }
        offset = end;
    }
    None
}

/// Extract + decode the texture chunk `name_hash` from ONE specific block (not the ASET-resolved
/// primary). For auditing texture streaming: the same texture hash appears in several blocks (a
/// resident low-res tail in the model's block + finer mips in the c3 subtree's deeper blocks).
///
/// The runtime registry keeps the FIRST block to register a hash, not the last: `FUN_004cc130` probes
/// the 5120-cell pool and, on an occupied slot, returns the existing cell and creates nothing. Mips
/// accumulate into that one cell (see `extract_texture_hires`); later blocks do not clobber it. (The
/// last-wins rule that *does* exist is WAD-overlay file resolution — a different layer. See
/// `registry.rs` and `docs/modernization/model_render_gate_spec.md` §2b.)
///
/// Returns None if the block has no matching texture chunk.
pub fn tex_from_block(
    wad: &mut Wad,
    block: u16,
    name_hash: u32,
) -> Option<mercs2_formats::texture::TextureData> {
    let dec = decompress_block_index(wad, block).ok()?;
    let (count, entries) = parse_block_entry_table(&dec);
    let mut off = 4 + count as usize * 16;
    for e in &entries {
        let end = off + e.chunk_size as usize;
        if e.type_hash == mercs2_formats::types::TYPE_HASH_TEXTURE && e.name_hash == name_hash && end <= dec.len() {
            return mercs2_formats::texture::parse_texture_container(&dec[off..end]).ok();
        }
        off = end;
    }
    None
}

/// Cell prefix of a block path (`…\c33286_P000_Q3.block` → `c33286`), or None for non-cell blocks.
/// c3 streaming blocks name their cell subtree before the `_P<level>` LOD suffix.
fn block_cell_prefix(paths: &[String], blk: u16) -> Option<String> {
    let p = paths.get(blk as usize)?;
    let fname = p.rsplit(['\\', '/']).next()?;
    let idx = fname.find("_P")?;
    Some(fname[..idx].to_string())
}

/// Full-resolution texture extraction: the resident ASET block ships only a coarse mip tail; the
/// higher mips stream from FINER LOD blocks in the SAME c3 cell subtree (`c33286_P000_Q3` resident →
/// `c33286-…_P00N_Q(3-N)` finer, each a lone BODY chunk = one finer mip). Gather every BODY the hash
/// carries across its subtree and assemble the full linear chain. Falls back to the resident (low-res)
/// texture for non-cell/global textures that don't stream. See memory `world-streaming-spec` §6.
pub fn extract_texture_hires(
    wad: &mut Wad,
    name_hash: u32,
) -> Result<mercs2_formats::texture::TextureData, String> {
    let wad = owner(wad, |w| w.has_row(name_hash, mercs2_formats::types::TYPE_ID_TEXTURE));
    let resident = extract_texture(wad, name_hash)?;
    // Resident block (primary texture ASET row, else any) → its cell subtree prefix.
    let rblk = wad.archive.aset.iter()
        .find(|e| e.asset_hash == name_hash && e.type_id == mercs2_formats::types::TYPE_ID_TEXTURE && e.is_primary())
        .or_else(|| wad.archive.aset.iter().find(|e| e.asset_hash == name_hash && e.type_id == mercs2_formats::types::TYPE_ID_TEXTURE))
        .map(|e| e.block_index());
    let Some(rblk) = rblk else { return Ok(resident) };
    let Some(prefix) = block_cell_prefix(&wad.archive.paths, rblk) else { return Ok(resident) };
    let dash_prefix = format!("{prefix}-");

    // Blocks in this cell subtree (the cell itself + finer descendants that append child cell ids).
    let subtree: Vec<u16> = (0..wad.archive.paths.len() as u16)
        .filter(|&b| match block_cell_prefix(&wad.archive.paths, b) {
            Some(cp) => cp == prefix || cp.starts_with(&dash_prefix),
            None => false,
        })
        .collect();

    let mut bodies: Vec<Vec<u8>> = Vec::new();
    for b in subtree {
        if let Some(dec) = decompress_block_index(wad, b).ok() {
            let (count, entries) = parse_block_entry_table(&dec);
            let mut off = 4 + count as usize * 16;
            for e in &entries {
                let end = off + e.chunk_size as usize;
                if e.type_hash == mercs2_formats::types::TYPE_HASH_TEXTURE && e.name_hash == name_hash && end <= dec.len() {
                    if let Some(body) = mercs2_formats::texture::texture_body(&dec[off..end]) {
                        bodies.push(body);
                    }
                    break;
                }
                off = end;
            }
        }
    }
    if bodies.len() <= 1 {
        return Ok(resident); // only the resident tail present → nothing finer to assemble
    }
    Ok(mercs2_formats::texture::assemble_hires(resident.width, resident.height, resident.format, bodies))
}

/// Extract + decode a texture asset (DXT/BC bytes + dims) by its hash.
pub fn extract_texture(
    wad: &mut Wad,
    name_hash: u32,
) -> Result<mercs2_formats::texture::TextureData, String> {
    let wad = owner(wad, |w| w.has_row(name_hash, mercs2_formats::types::TYPE_ID_TEXTURE));
    mercs2_formats::texture::extract_texture(&mut wad.file, &wad.archive, name_hash)
}

/// The real loading-screen background from `shell.wad` (sibling of the given `vz.wad`):
/// the `lti_precache1` plate (2048x1024 DXT1, hash 0x7329D083), cropped to its content.
pub fn shell_loading_plate(vz_wadpath: &str) -> Result<mercs2_formats::texture::TextureData, String> {
    let shell = std::path::Path::new(vz_wadpath).with_file_name("shell.wad");
    let mut wad = open(&shell.to_string_lossy())?;
    let hash = mercs2_formats::hash::pandemic_hash_m2("lti_precache1");
    let td = extract_texture(&mut wad, hash)?;
    Ok(crop_loading_plate(td))
}

/// Crop the plate to its content rect: the art is a 1280x720 frame inset at (384,149) in the
/// 2048x1024 texture, surrounded by transparent black (measured non-black bbox). Cropping on
/// 4px block boundaries (x 384, y 148) makes the quad's aspect match the art. Returns the
/// texture unchanged if it isn't the expected plate layout.
fn crop_loading_plate(td: mercs2_formats::texture::TextureData) -> mercs2_formats::texture::TextureData {
    use mercs2_formats::texture::TexFormat;
    const RECT: (u32, u32, u32, u32) = (384, 148, 1280, 720); // x, y, w, h
    let (cx, cy, cw, ch) = RECT;
    let block_bytes = match td.format {
        TexFormat::Bc1 => 8usize,
        TexFormat::Bc3 => 16usize,
    };
    let src_blocks_wide = (td.width / 4) as usize;
    let need = src_blocks_wide * (td.height / 4) as usize * block_bytes;
    if td.width < cx + cw || td.height < cy + ch || td.mip0.len() < need {
        return td;
    }
    let row_bytes = (cw / 4) as usize * block_bytes;
    let mut mip0 = Vec::with_capacity((ch / 4) as usize * row_bytes);
    for by in (cy / 4)..((cy + ch) / 4) {
        let s = (by as usize * src_blocks_wide + (cx / 4) as usize) * block_bytes;
        mip0.extend_from_slice(&td.mip0[s..s + row_bytes]);
    }
    mercs2_formats::texture::TextureData {
        width: cw,
        height: ch,
        format: td.format,
        all_mips: mip0.clone(),
        mip0,
        mip_count: 1,
    }
}

/// Decompress a raw block by index (for animgroup blocks, which `animgroup::parse_animgroup`
/// consumes whole — they are not `type_hash=="model"` containers).
pub fn decompress_block_index(wad: &mut Wad, block: u16) -> Result<Vec<u8>, String> {
    Ok((*cached_block(wad, block)?).clone())
}

/// Decompressed blocks a [`Wad`] keeps, in bytes. A size, not a count: texture assembly walks a whole
/// cell subtree in order for each texture, so a cache shorter than the walk never hits.
const BLOCK_CACHE_BYTES: usize = 256 << 20;

/// The decompressed `block`, from the cache when it is there.
fn cached_block(wad: &mut Wad, block: u16) -> Result<std::sync::Arc<Vec<u8>>, String> {
    if let Some(at) = wad.block_cache.iter().position(|(b, _)| *b == block) {
        let hit = wad.block_cache.remove(at);
        let data = hit.1.clone();
        wad.block_cache.push(hit);
        return Ok(data);
    }
    let data = std::sync::Arc::new(decompress_block(&mut wad.file, &wad.archive.indx, block)?);
    remember_block(&mut wad.block_cache, block, data.clone(), BLOCK_CACHE_BYTES);
    Ok(data)
}

/// Add a block as the most recent, dropping the least recent until the cache fits in `limit` bytes. The
/// newest stays whatever its size.
fn remember_block(cache: &mut Vec<(u16, std::sync::Arc<Vec<u8>>)>, block: u16, data: std::sync::Arc<Vec<u8>>, limit: usize) {
    cache.push((block, data));
    let mut held: usize = cache.iter().map(|(_, d)| d.len()).sum();
    while held > limit && cache.len() > 1 {
        held -= cache.remove(0).1.len();
    }
}

/// The path this archive was opened from.
pub fn path(wad: &Wad) -> &str {
    &wad.path
}

/// Block path strings (PTHS), indexed by block index (e.g. `…\c30123\…` names cell blocks).
pub fn block_paths(wad: &Wad) -> &[String] {
    &wad.archive.paths
}

/// One chunk of a block, as [`for_each_chunk`] hands it over.
pub struct BlockChunk<'a> {
    pub block: u16,
    /// The block's PTHS path.
    pub path: &'a str,
    pub entry: &'a mercs2_formats::ucfx::BlockTableEntry,
    pub bytes: &'a [u8],
}

/// Visit every chunk of every block, block by block in entry-table order — the whole archive, not
/// only what the ASET table names. A block that cannot be decompressed, or whose entry table does
/// not lay out (`ucfx::block_chunk_spans`), is not visited: it comes back as one
/// `"block {b} {path}: …"` line.
pub fn for_each_chunk(wad: &mut Wad, mut f: impl FnMut(BlockChunk<'_>)) -> Vec<String> {
    let paths = wad.archive.paths.clone();
    let mut failures = Vec::new();
    for (b, path) in paths.iter().enumerate() {
        let b = b as u16;
        let dec = match decompress_block_index(wad, b) {
            Ok(d) => d,
            Err(e) => {
                failures.push(format!("block {b} {path}: decompress: {e}"));
                continue;
            }
        };
        match mercs2_formats::ucfx::block_chunk_spans(&dec) {
            Ok(spans) => {
                for (entry, range) in &spans {
                    f(BlockChunk { block: b, path, entry, bytes: &dec[range.clone()] });
                }
            }
            Err(e) => failures.push(format!("block {b} {path}: {e}")),
        }
    }
    failures
}

/// Decompress only the head of a block (enough for its entry table) — a cheap format probe
/// that avoids inflating multi-MB texture/stream blocks during scans.
pub fn peek_block_head(wad: &mut Wad, block: u16, max_out: usize) -> Result<Vec<u8>, String> {
    decompress_block_head(&mut wad.file, &wad.archive.indx, block, max_out)
}

/// Distinct block indices that hold an animation-type ASET asset (candidate animgroups),
/// found directly from the ASET table — no need to decompress every block.
pub fn animgroup_blocks(wad: &Wad) -> Vec<u16> {
    let mut v: Vec<u16> = wad
        .archive
        .aset
        .iter()
        .filter(|e| e.type_id == TYPE_ID_ANIMATION)
        .map(|e| e.block_index())
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// Split the `Wad` into its raw FFCS archive + backing file, for consumers (e.g.
/// `mercs2_formats::world_index::WorldIndex::build`) that read blocks directly through the
/// format-crate primitives rather than the engine wrapper.
pub fn archive_and_file(wad: &mut Wad) -> (&FfcsArchive, &mut File) {
    (&wad.archive, &mut wad.file)
}

/// Whether the archive carries a model of `name_hash` (any ASET row of the model type).
pub fn has_model(wad: &Wad, name_hash: u32) -> bool {
    has_asset(wad, name_hash, MODEL_ASET_TYPE_ID)
}

/// Whether the archive carries ground cover pack `name_hash`.
pub fn has_scrub(wad: &Wad, name_hash: u32) -> bool {
    has_asset(wad, name_hash, SCRUB_ASET_TYPE_ID)
}

/// Extract the UCFX model container for `name_hash` via its ASET block. Prefers the PRIMARY model
/// entry, but falls back to a SUB-ENTRY (`is_primary == false`) — the instanced world content
/// (trees/rocks/bushes/lamps like `jungle_env_plantlarge04`) is a shared model carried as a sub-entry
/// in another block, not a primary asset; those were previously unresolvable.
pub fn extract_container(wad: &mut Wad, name_hash: u32) -> Result<Vec<u8>, String> {
    let wad = owner(wad, |w| w.has_row(name_hash, MODEL_ASET_TYPE_ID));
    let block = wad
        .archive
        .aset
        .iter()
        .find(|e| e.asset_hash == name_hash && e.type_id == MODEL_ASET_TYPE_ID && e.is_primary())
        .or_else(|| {
            wad.archive
                .aset
                .iter()
                .find(|e| e.asset_hash == name_hash && e.type_id == MODEL_ASET_TYPE_ID)
        })
        .map(|e| e.block_index())
        .ok_or_else(|| format!("no model ASET for 0x{name_hash:08X}"))?;
    let dec = cached_block(wad, block)?;
    let (s, e) = find_model_span(&dec, Some(name_hash))
        .ok_or_else(|| format!("model 0x{name_hash:08X} not found in block {block}"))?;
    Ok(dec[s..e].to_vec())
}

/// One rung of a model's on-disk LOD chain: the block it lives in and its container bytes.
pub struct ModelLod {
    pub block: u16,
    /// `P000_Q3` (coarsest, resident) … `P002_Q1` (finest, streamed). Parsed from the block path.
    pub level: u8,
    pub container: Vec<u8>,
}

/// A model's FULL LOD chain, coarsest first. `extract_container` returns only the primary ASET
/// block, which for every vehicle is the COARSEST rung — a low-poly proxy skinned `*_lod_dm`. The
/// finer rungs stream from sibling blocks named `<model>_P00N_Q(3-N)`, the same c3 LOD-block scheme
/// that carries a texture's higher mips (see [`extract_texture_hires`]). A tank's resident block
/// holds 4,435 triangles; its `_P002_Q1` block holds 28,620. Characters ship a single block and have
/// no chain. Coarse rungs carry per-mesh LOD masks; the streamed rungs do not — their rung IS the
/// block.
pub fn extract_model_lods(wad: &mut Wad, name_hash: u32) -> Result<Vec<ModelLod>, String> {
    let wad = owner(wad, |w| w.has_row(name_hash, MODEL_ASET_TYPE_ID));
    let resident = wad
        .archive
        .aset
        .iter()
        .find(|e| e.asset_hash == name_hash && e.type_id == MODEL_ASET_TYPE_ID && e.is_primary())
        .or_else(|| {
            wad.archive
                .aset
                .iter()
                .find(|e| e.asset_hash == name_hash && e.type_id == MODEL_ASET_TYPE_ID)
        })
        .map(|e| e.block_index())
        .ok_or_else(|| format!("no model ASET for 0x{name_hash:08X}"))?;

    // The chain is the resident block's cell subtree: the cell itself plus finer descendants, which
    // append child cell ids (`c31664` -> `c31664-c20959`). Model-named blocks share the bare stem.
    let stem = block_lod_stem(&wad.archive.paths, resident);
    let candidates: Vec<u16> = match &stem {
        None => vec![resident],
        Some(s) => {
            let dashed = format!("{s}-");
            (0..wad.archive.paths.len() as u16)
                .filter(|&b| match block_lod_stem(&wad.archive.paths, b) {
                    Some(c) => c == *s || c.starts_with(&dashed),
                    None => false,
                })
                .collect()
        }
    };

    let mut lods: Vec<ModelLod> = Vec::new();
    for b in candidates {
        let level = block_lod_level(&wad.archive.paths, b).unwrap_or(0);
        let Ok(dec) = decompress_block_index(wad, b) else { continue };
        if let Some(container) = model_span_in(&dec, name_hash) {
            lods.push(ModelLod { block: b, level, container });
        }
    }
    if lods.is_empty() {
        return Err(format!("model 0x{name_hash:08X} in no block"));
    }
    lods.sort_by_key(|l| l.level);
    Ok(lods)
}

/// Stem of a LOD block path: `ch_veh_tank_ztz98_P002_Q1.block` -> `ch_veh_tank_ztz98`, and
/// `c31664-c20959_P001_Q2.block` -> `c31664-c20959`. None if the block isn't `_P<level>_Q<n>`-named.
fn block_lod_stem(paths: &[String], blk: u16) -> Option<String> {
    let f = paths.get(blk as usize)?.rsplit(['\\', '/']).next()?;
    Some(f[..f.find("_P")?].to_string())
}

/// The `N` in a `_P00N_` block name — the LOD rung, 0 = coarsest/resident.
fn block_lod_level(paths: &[String], blk: u16) -> Option<u8> {
    let f = paths.get(blk as usize)?.rsplit(['\\', '/']).next()?;
    let i = f.find("_P")? + 2;
    let digits: String = f[i..].chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// Extract a container chunk of a given CHDR class `chunk_type` (e.g. the `0x7C569307` terrainmesh)
/// by its asset hash: every ASET row for the hash names a block, primary rows first; the first of
/// those blocks whose entry table holds a chunk with `type_hash == chunk_type` and the name gives it.
///
/// One name can be several assets of different types — `italian` in `Italian.wad` is a music state
/// map and a script in block 24 and the string table in block 29 — so the first primary row is not
/// necessarily this type's. Not every asset carries a PRIMARY row (the `vo_stream.english` wavebank
/// is only reachable through a plain row), so plain rows are tried too.
pub fn extract_container_typed(
    wad: &mut Wad,
    name_hash: u32,
    chunk_type: u32,
) -> Result<Vec<u8>, String> {
    if let Some(type_id) = mercs2_formats::types::type_id_for_type_hash(chunk_type) {
        if let Some(over) = wad.over.iter_mut().rev().find(|w| w.has_row(name_hash, type_id)) {
            return extract_container_typed(over, name_hash, chunk_type);
        }
    }
    let mut blocks: Vec<u16> = Vec::new();
    for primary in [true, false] {
        for e in wad.archive.aset.iter().filter(|e| e.asset_hash == name_hash && e.is_primary() == primary) {
            if !blocks.contains(&e.block_index()) {
                blocks.push(e.block_index());
            }
        }
    }
    if blocks.is_empty() {
        return Err(format!("no ASET for 0x{name_hash:08X}"));
    }
    for &block in &blocks {
        let dec = cached_block(wad, block)?;
        let (count, entries) = mercs2_formats::ucfx::parse_block_entry_table(&dec);
        let mut pos = 4 + count as usize * 16;
        for e in &entries {
            let end = pos + e.chunk_size as usize;
            if e.type_hash == chunk_type && e.name_hash == name_hash && end <= dec.len() {
                return Ok(dec[pos..end].to_vec());
            }
            pos = end;
        }
    }
    Err(format!("chunk type 0x{chunk_type:08X} name 0x{name_hash:08X} not found in blocks {blocks:?}"))
}

/// [`extract_container_typed`] for every name of `names` at once: one pass over the ASET rows and each block
/// decompressed once. A name the archive does not carry, or whose blocks hold no chunk of that type, is absent from
/// the answer.
pub fn extract_containers_typed(
    wad: &mut Wad,
    names: &std::collections::HashSet<u32>,
    chunk_type: u32,
) -> Result<std::collections::HashMap<u32, Vec<u8>>, String> {
    use std::collections::HashMap;
    let mut order: HashMap<u32, Vec<u16>> = HashMap::new();
    for primary in [true, false] {
        for e in wad.archive.aset.iter().filter(|e| e.is_primary() == primary && names.contains(&e.asset_hash)) {
            let blocks = order.entry(e.asset_hash).or_default();
            if !blocks.contains(&e.block_index()) {
                blocks.push(e.block_index());
            }
        }
    }
    let mut blocks: Vec<u16> = order.values().flatten().copied().collect();
    blocks.sort_unstable();
    blocks.dedup();
    let mut chunks: HashMap<(u16, u32), Vec<u8>> = HashMap::new();
    for block in blocks {
        let dec = cached_block(wad, block)?;
        let (count, entries) = mercs2_formats::ucfx::parse_block_entry_table(&dec);
        let mut pos = 4 + count as usize * 16;
        for e in &entries {
            let end = pos + e.chunk_size as usize;
            if e.type_hash == chunk_type && names.contains(&e.name_hash) && end <= dec.len() {
                chunks.entry((block, e.name_hash)).or_insert_with(|| dec[pos..end].to_vec());
            }
            pos = end;
        }
    }
    let mut out = HashMap::new();
    for (name, blocks) in order {
        if let Some(c) = blocks.iter().find_map(|&b| chunks.remove(&(b, name))) {
            out.insert(name, c);
        }
    }
    // Mount order: the last mounted archive's copy is the one that stays.
    for over in &mut wad.over {
        out.extend(extract_containers_typed(over, names, chunk_type)?);
    }
    Ok(out)
}

#[cfg(all(test, feature = "retail"))]
mod typed_retail_tests {
    /// Archives mounted over another answer for the assets they carry, and the one beneath for the rest:
    /// `vz.wad` mounted over `English.wad` gives the stack `vz.wad`'s layers and trees, and the stack's paths
    /// open the same stack again.
    #[test]
    fn an_archive_mounted_over_another_answers_for_its_assets() {
        use mercs2_formats::hash::pandemic_hash_m2;
        use mercs2_formats::types::{TYPE_HASH_WAVEBANK, TYPE_ID_WAVEBANK};
        let vz = mercs2_formats::game_paths::local_config_vz_wad(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
            .unwrap_or_else(|e| panic!("{e}"));
        let path = |p: std::path::PathBuf| p.to_string_lossy().into_owned();
        let (english, vz) = (path(vz.with_file_name("English.wad")), path(vz));
        let mut alone = super::open(&vz).unwrap();
        let mut under = super::open(&english).unwrap();
        let mut stack = super::open_stack(&[english.clone(), vz.clone()]).unwrap();
        assert_eq!(super::stack_paths(&stack), [english, vz]);

        let (layer, ty) = (pandemic_hash_m2("vz_terrain"), crate::worldutil::LAYER_TYPE_HASH);
        assert!(!super::has_asset(&under, layer, 9));
        assert!(super::has_asset(&stack, layer, 9));
        let held = super::extract_container_typed(&mut alone, layer, ty).unwrap();
        assert_eq!(super::extract_container_typed(&mut stack, layer, ty).unwrap(), held);
        assert_eq!(super::extract_containers_typed(&mut stack, &[layer].into(), ty).unwrap()[&layer], held);
        let trees = super::singleton_chunk(&mut alone, mercs2_formats::foliage::TYPE_HASH).unwrap();
        assert!(trees.is_some());
        assert_eq!(super::singleton_chunk(&mut stack, mercs2_formats::foliage::TYPE_HASH).unwrap(), trees);

        // A wave bank only the archive beneath carries.
        let bank = super::aset_entries(&under)
            .iter()
            .find(|e| e.type_id == TYPE_ID_WAVEBANK && !super::has_asset(&alone, e.asset_hash, e.type_id))
            .expect("English.wad carries a wave bank vz.wad does not")
            .asset_hash;
        let beneath = super::extract_container_typed(&mut under, bank, TYPE_HASH_WAVEBANK).unwrap();
        assert!(super::extract_container_typed(&mut alone, bank, TYPE_HASH_WAVEBANK).is_err());
        assert!(super::extract_container_typed(&mut stack, bank, TYPE_HASH_WAVEBANK).unwrap() == beneath);
    }

    /// `italian` in the retail `Italian.wad` is a music state map and a script (block 24) and the
    /// string table (block 29): the typed read finds the string table, where taking the first
    /// primary row looked in block 24 and failed.
    #[test]
    fn a_name_several_assets_share_reads_the_type_asked_for() {
        let vz = mercs2_formats::game_paths::local_config_vz_wad(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
            .unwrap_or_else(|e| panic!("{e}"));
        let dir = vz.parent().expect("vz.wad has a folder");
        let italian = std::fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
            .filter_map(Result::ok)
            .map(|e| e.path())
            .find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("italian.wad")))
            .unwrap_or_else(|| panic!("no Italian.wad beside {}", vz.display()));
        let mut w = super::open(&italian.to_string_lossy()).unwrap_or_else(|e| panic!("{e}"));
        let name = mercs2_formats::hash::pandemic_hash_m2("italian");
        let c = super::extract_container_typed(&mut w, name, mercs2_formats::types::TYPE_HASH_STRINGDB)
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(mercs2_formats::ucfx::extract_chunk_body(&c, b"KEYS").is_some(), "the container read is not a string table");
    }
}

#[cfg(test)]
mod resolve_tests {
    use super::*;

    /// All three shapes a user might hand us resolve to the same file. The install-root form is the
    /// one people actually have (`--game-dir "C:\...\Mercenaries 2 World in Flames"`); requiring the
    /// full `data\vz.wad` was the papercut this fixes.
    #[test]
    fn folder_or_file_both_resolve() {
        let tmp = std::env::temp_dir().join("mercs2_wad_resolve_test");
        let data = tmp.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let wad = data.join("vz.wad");
        std::fs::write(&wad, b"not a real archive").unwrap();

        let want = wad.to_string_lossy().into_owned();
        assert_eq!(vz_wad_in(&tmp).as_deref(), Some(want.as_str()), "install root → data/vz.wad");
        assert_eq!(vz_wad_in(&data).as_deref(), Some(want.as_str()), "data folder → vz.wad");
        assert_eq!(vz_wad_in(&wad).as_deref(), Some(want.as_str()), "the file itself");

        // A folder with no archive under it resolves to nothing, so the caller falls through to the
        // next source rather than being handed a path that cannot be opened.
        assert!(vz_wad_in(tmp.join("nope")).is_none());

        // An explicit path takes precedence over the environment and the registry.
        assert_eq!(resolve_vz_wad(Some(&want)).as_deref(), Some(want.as_str()));
        // An explicit *folder* resolves through the same precedence, not just an explicit file.
        assert_eq!(resolve_vz_wad(Some(&tmp.to_string_lossy())).as_deref(), Some(want.as_str()));

        std::fs::remove_dir_all(&tmp).ok();
    }

    /// The cache is bounded by bytes, drops the least recent first, and keeps a block larger than the
    /// whole limit: the caller is about to read it.
    #[test]
    fn the_block_cache_keeps_the_most_recent_within_its_bytes() {
        let block = |n: usize| std::sync::Arc::new(vec![0u8; n]);
        let held = |c: &Vec<(u16, std::sync::Arc<Vec<u8>>)>| c.iter().map(|(b, _)| *b).collect::<Vec<_>>();
        let mut cache = Vec::new();
        for b in 0..4 {
            remember_block(&mut cache, b, block(10), 30);
        }
        assert_eq!(held(&cache), [1, 2, 3]);
        remember_block(&mut cache, 4, block(15), 30);
        assert_eq!(held(&cache), [3, 4]);
        remember_block(&mut cache, 5, block(100), 30);
        assert_eq!(held(&cache), [5]);
    }
}
