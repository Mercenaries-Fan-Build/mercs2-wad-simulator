//! Load real base-game models directly from a Mercenaries 2 WAD (`vz.wad`).
//!
//! Mirrors `mercs2_smuggler`'s extraction: open the FFCS archive, find model assets via the ASET table
//! (`type_id == 19`, primary), decompress the owning block, and slice out the model container
//! (`type_hash == "model"`) — which is the UCFX container `mesh::build_from_container` consumes.

use crate::asset::{mount_blocks_match, mount_carrier, MountCatalog};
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

/// The priority of the port's load of an asset: 3, the first the asset manager walks (`0x874027`), whose block is
/// the row's `_P000`.
pub const LOAD_PRIORITY: usize = 3;

/// A mounted archive as the mount stack's walks read it; its id is its place in the stack (retail's is the
/// reader's file handle, `[reader+0x59C]`).
struct Mounted<'a> {
    wad: &'a Wad,
    id: u32,
}

impl MountCatalog for Mounted<'_> {
    fn reader_id(&mut self) -> u32 {
        self.id
    }
    fn carries(&mut self, key: [u32; 2]) -> i32 {
        key_lookup(self.wad, key)
    }
    fn names_block(&mut self, key: [u32; 2], block: u32, priority: u32) -> u32 {
        u32::from(key_row(self.wad, key).is_some_and(|row| u32::from(row_block(row, priority as usize)) == block))
    }
}

fn mounted<'a>(stack: &[&'a Wad]) -> Vec<Mounted<'a>> {
    stack.iter().enumerate().map(|(i, &wad)| Mounted { wad, id: i as u32 }).collect()
}

/// Which copy of an asset counts, for every reader: of the archives of `stack` (in mount order), the last mounted
/// that carries `[name_hash, type_hash]` ([`mount_carrier`], the walk of the by-name requests `0x874A80` and
/// `0x874990`), and the block its row names at priority 3, as `(place in stack, block)`. `None` when no archive
/// carries the key, or the first that does names no `_P000` block for it.
pub fn stack_winner(stack: &[&Wad], key: [u32; 2]) -> Option<(usize, u16)> {
    let mut readers = mounted(stack);
    let at = mount_carrier(&mut readers.iter_mut().collect::<Vec<_>>(), key)?;
    key_row(stack[at], key).map(|row| (at, row_block(row, LOAD_PRIORITY)))
}

/// [`stack_winner`] for a list kept in lookup order, the last mounted first (`WadImages`, [`crate::asset::play_stack_paths`]):
/// `(place in the list, block)`.
pub fn lookup_winner(wads: &[Wad], key: [u32; 2]) -> Option<(usize, u16)> {
    let stack: Vec<&Wad> = wads.iter().rev().collect();
    stack_winner(&stack, key).map(|(at, block)| (wads.len() - 1 - at, block))
}

/// Whether the mounted `stack` creates the asset `[name_hash, type_hash]` from an entry of `block` of the archive
/// at `src` ([`mount_blocks_match`], `0x874C70`, as `0x875D80` asks it of every entry of a block it has read).
pub fn stack_creates(stack: &[&Wad], src: usize, block: u16, key: [u32; 2]) -> bool {
    let mut readers = mounted(stack);
    let mut readers: Vec<&mut Mounted> = readers.iter_mut().collect();
    mount_blocks_match(&mut readers, 0, key, src as u32, u32::from(block), LOAD_PRIORITY as u32) & 0xFF != 0
}

/// `wad` and the archives over it, in mount order.
fn stack_of(wad: &Wad) -> Vec<&Wad> {
    std::iter::once(wad).chain(&wad.over).collect()
}

/// The archive at place `at` of [`stack_of`].
fn stack_at(wad: &mut Wad, at: usize) -> &mut Wad {
    match at {
        0 => wad,
        _ => &mut wad.over[at - 1],
    }
}

/// Where the chunk of `type_hash` and, when `name` is given, of that name lies in a decompressed block.
fn chunk_span(dec: &[u8], type_hash: u32, name: Option<u32>) -> Option<std::ops::Range<usize>> {
    let (count, entries) = parse_block_entry_table(dec);
    let mut offset = 4 + count as usize * 16;
    for e in &entries {
        let end = offset + e.chunk_size as usize;
        if e.type_hash == type_hash && name.is_none_or(|n| e.name_hash == n) && end <= dec.len() {
            return Some(offset..end);
        }
        offset = end;
    }
    None
}

/// The winning copy of `[name_hash, type_hash]` in `wad` and the archives over it: its block's bytes and the chunk's
/// span in them. A block that holds no such chunk is an error, never a reason to read a lower archive.
fn winning_chunk(
    wad: &mut Wad,
    name_hash: u32,
    type_hash: u32,
) -> Result<(std::sync::Arc<Vec<u8>>, std::ops::Range<usize>), String> {
    let (at, block) = stack_winner(&stack_of(wad), [name_hash, type_hash])
        .ok_or_else(|| format!("no ASET for 0x{name_hash:08X} of type 0x{type_hash:08X}"))?;
    let owner = stack_at(wad, at);
    let dec = cached_block(owner, block).map_err(|e| format!("block {block} of {}: {e}", owner.path))?;
    let span = chunk_span(&dec, type_hash, Some(name_hash)).ok_or_else(|| {
        format!("chunk type 0x{type_hash:08X} name 0x{name_hash:08X} not found in block {block} of {}", owner.path)
    })?;
    Ok((dec, span))
}

/// The blocks that hold the winning copies of every asset of `type_hash` that `wad` and the archives over it carry,
/// as `(place of the archive, block)` for [`stack_block`]: what a scan of one asset class reads instead of one
/// archive's blocks.
pub fn stack_blocks_of_type(wad: &Wad, type_hash: u32) -> Vec<(usize, u16)> {
    let stack = stack_of(wad);
    let type_id = mercs2_formats::types::type_id_for_type_hash(type_hash);
    let names: std::collections::HashSet<u32> = stack
        .iter()
        .flat_map(|w| w.archive.aset.iter().filter(|e| Some(e.type_id) == type_id).map(|e| e.asset_hash))
        .collect();
    let mut blocks: Vec<(usize, u16)> = names.into_iter().filter_map(|n| stack_winner(&stack, [n, type_hash])).collect();
    blocks.sort_unstable();
    blocks.dedup();
    blocks
}

/// Block `block` of the archive at place `at` (0 is `wad`, the rest the archives over it in mount order) with each
/// entry's chunk taken from the copy that counts: an asset whose winning copy ([`stack_winner`]) is in another
/// archive, or another block of this one, gives that copy's chunk, and an entry whose key no row answers is left out
/// (the exe creates nothing from it).
/// For a reader of a whole `_P000` block by its index or path. An asset the block does not list is not added: ask
/// for it by name.
pub fn stack_block(wad: &mut Wad, at: usize, block: u16) -> Result<Vec<u8>, String> {
    if at > wad.over.len() {
        return Err(format!("no archive {at} over {}", wad.path));
    }
    let owner = stack_at(wad, at);
    let dec = cached_block(owner, block)?;
    let spans = mercs2_formats::ucfx::block_chunk_spans(&dec).map_err(|e| format!("block {block} of {}: {e}", owner.path))?;
    let mut table = Vec::new();
    let mut chunks = Vec::new();
    let mut count = 0u32;
    for (e, span) in &spans {
        let Some((winner, from)) = stack_winner(&stack_of(wad), [e.name_hash, e.type_hash]) else { continue };
        let held;
        let bytes = if (winner, from) == (at, block) {
            &dec[span.clone()]
        } else {
            let owner = stack_at(wad, winner);
            held = cached_block(owner, from).map_err(|m| format!("block {from} of {}: {m}", owner.path))?;
            let span = chunk_span(&held, e.type_hash, Some(e.name_hash)).ok_or_else(|| {
                format!("chunk type 0x{:08X} name 0x{:08X} not found in block {from} of {}", e.type_hash, e.name_hash, owner.path)
            })?;
            &held[span]
        };
        for word in [e.name_hash, e.type_hash, e.field_c, bytes.len() as u32] {
            table.extend_from_slice(&word.to_le_bytes());
        }
        chunks.extend_from_slice(bytes);
        count += 1;
    }
    let mut out = count.to_le_bytes().to_vec();
    out.extend(table);
    out.extend(chunks);
    Ok(out)
}

impl Wad {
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

/// Whether a request for `name_hash` as a `type_id` asset (an index of the archives' type table) finds a copy in
/// the archive or one mounted over it ([`stack_winner`]).
pub fn has_asset(wad: &Wad, name_hash: u32, type_id: u32) -> bool {
    mercs2_formats::types::type_hash_for_type_id(type_id)
        .is_some_and(|type_hash| stack_winner(&stack_of(wad), [name_hash, type_hash]).is_some())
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

/// The chunk of a singleton class: of the blocks [`aset_blocks_for_type_id`] names, the archives walked last
/// mounted first, the first chunk of the class the stack creates ([`stack_creates`]). `None` when no archive of
/// the stack carries the class, as a level with no trees has no `foliage`. Two assets of one class under different
/// names are both created by the exe; the class alone cannot choose between them, so a caller that knows which it
/// wants asks by name ([`extract_container_typed`]).
pub fn singleton_chunk(wad: &mut Wad, type_hash: u32) -> Result<Option<Vec<u8>>, String> {
    let type_id = mercs2_formats::types::type_id_for_type_hash(type_hash)
        .ok_or_else(|| format!("0x{type_hash:08X} is not an asset class"))?;
    for at in (0..=wad.over.len()).rev() {
        for block in aset_blocks_for_type_id(stack_at(wad, at), type_id) {
            if block == 0xFFFF {
                continue;
            }
            let dec = cached_block(stack_at(wad, at), block)?;
            let spans = mercs2_formats::ucfx::block_chunk_spans(&dec).map_err(|e| format!("block {block}: {e}"))?;
            let stack = stack_of(wad);
            let created = |e: &mercs2_formats::ucfx::BlockTableEntry| {
                e.type_hash == type_hash && stack_creates(&stack, at, block, [e.name_hash, type_hash])
            };
            if let Some((_, range)) = spans.iter().find(|(e, _)| created(e)) {
                return Ok(Some(dec[range.clone()].to_vec()));
            }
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
    chunk_span(decompressed, MODEL_TYPE_HASH, want).map(|s| (s.start, s.end))
}

/// Extract + decode the texture chunk `name_hash` from ONE specific block of `wad` itself: the caller names the
/// block, so nothing is chosen between archives. A caller that wants the copy the game shows asks
/// [`extract_texture`]. For auditing texture streaming: the same texture hash appears in several blocks (a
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

/// The blocks the winning row of `[name_hash, type_hash]` names, in block order, with its archive's place: `_P000`
/// and the finer rungs `_P001` to `_P003` in use. The exe asks the same key at each priority from 3 down
/// (`0x873FF0`), and each position answers [`row_block`].
fn rung_blocks(wad: &Wad, name_hash: u32, type_hash: u32) -> Option<(usize, Vec<u16>)> {
    let stack = stack_of(wad);
    let (at, _) = stack_winner(&stack, [name_hash, type_hash])?;
    let row = key_row(stack[at], [name_hash, type_hash])?;
    let mut blocks: Vec<u16> = (0..=LOAD_PRIORITY).map(|priority| row_block(row, priority)).collect();
    blocks.sort_unstable();
    blocks.dedup();
    Some((at, blocks))
}

/// Full-resolution texture extraction: the `_P000` block ships only a coarse mip tail; the higher mips stream from
/// the finer blocks the asset's row names (`_P001` to `_P003`, each a lone BODY chunk = one finer mip). Gather
/// every BODY and assemble the full linear chain; a texture with one rung is the `_P000` copy.
pub fn extract_texture_hires(
    wad: &mut Wad,
    name_hash: u32,
) -> Result<mercs2_formats::texture::TextureData, String> {
    let resident = extract_texture(wad, name_hash)?;
    let ty = mercs2_formats::types::TYPE_HASH_TEXTURE;
    let Some((at, blocks)) = rung_blocks(wad, name_hash, ty) else { return Ok(resident) };
    let wad = stack_at(wad, at);

    let mut bodies: Vec<Vec<u8>> = Vec::new();
    for b in blocks {
        let dec = cached_block(wad, b).map_err(|e| format!("texture 0x{name_hash:08X}: block {b} of {}: {e}", wad.path))?;
        if let Some(body) = chunk_span(&dec, ty, Some(name_hash)).and_then(|s| mercs2_formats::texture::texture_body(&dec[s])) {
            bodies.push(body);
        }
    }
    if bodies.len() <= 1 {
        return Ok(resident); // only the resident tail present → nothing finer to assemble
    }
    Ok(mercs2_formats::texture::assemble_hires(resident.width, resident.height, resident.format, bodies))
}

/// Extract + decode a texture asset (DXT/BC bytes + dims) by its hash: the `_P000` copy of the archive that wins
/// it ([`stack_winner`]).
pub fn extract_texture(
    wad: &mut Wad,
    name_hash: u32,
) -> Result<mercs2_formats::texture::TextureData, String> {
    let dec = winning_chunk(wad, name_hash, mercs2_formats::types::TYPE_HASH_TEXTURE)?;
    mercs2_formats::texture::parse_texture_container(&dec.0[dec.1]).map_err(|e| format!("texture 0x{name_hash:08X}: {e}"))
}

/// The real loading-screen background from `shell.wad` (sibling of the given `vz.wad`):
/// the `lti_precache1` plate (2048x1024 DXT1, hash 0x7329D083), cropped to its content.
pub fn shell_loading_plate(vz_wadpath: &str) -> Result<mercs2_formats::texture::TextureData, String> {
    let shell = std::path::Path::new(vz_wadpath).with_file_name("shell.wad");
    let mut wad = crate::asset::open_level_stack(&shell.to_string_lossy())?;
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

/// The UCFX model container for `name_hash`: the `_P000` copy of the archive that wins it ([`stack_winner`]).
/// The instanced world content (trees, rocks, lamps such as `jungle_env_plantlarge04`) is a shared model carried
/// in another asset's block; its row names that block like any other.
pub fn extract_container(wad: &mut Wad, name_hash: u32) -> Result<Vec<u8>, String> {
    if stack_winner(&stack_of(wad), [name_hash, MODEL_TYPE_HASH]).is_none() {
        return Err(format!("no model ASET for 0x{name_hash:08X}"));
    }
    extract_container_typed(wad, name_hash, MODEL_TYPE_HASH)
}

/// One rung of a model's on-disk LOD chain: the block it lives in and its container bytes.
pub struct ModelLod {
    pub block: u16,
    /// `P000_Q3` (coarsest, resident) … `P002_Q1` (finest, streamed). Parsed from the block path.
    pub level: u8,
    pub container: Vec<u8>,
}

/// A model's FULL LOD chain, coarsest first. `extract_container` returns only the `_P000` block's, which for
/// every vehicle is the COARSEST rung — a low-poly proxy skinned `*_lod_dm`. The finer rungs are in the blocks the
/// asset's row names (`_P001` to `_P003`), as a texture's higher mips are (see [`extract_texture_hires`]). A
/// tank's resident block holds 4,435 triangles; its `_P002_Q1` block holds 28,620. Characters ship a single block
/// and have no chain. Coarse rungs carry per-mesh LOD masks; the streamed rungs do not — their rung IS the block.
pub fn extract_model_lods(wad: &mut Wad, name_hash: u32) -> Result<Vec<ModelLod>, String> {
    let (at, blocks) =
        rung_blocks(wad, name_hash, MODEL_TYPE_HASH).ok_or_else(|| format!("no model ASET for 0x{name_hash:08X}"))?;
    let wad = stack_at(wad, at);

    let mut lods: Vec<ModelLod> = Vec::new();
    for b in blocks {
        let level = block_lod_level(&wad.archive.paths, b).unwrap_or(0);
        let dec = cached_block(wad, b).map_err(|e| format!("model 0x{name_hash:08X}: block {b} of {}: {e}", wad.path))?;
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

/// The `N` in a `_P00N_` block name — the LOD rung, 0 = coarsest/resident.
fn block_lod_level(paths: &[String], blk: u16) -> Option<u8> {
    let f = paths.get(blk as usize)?.rsplit(['\\', '/']).next()?;
    let i = f.find("_P")? + 2;
    let digits: String = f[i..].chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// The asset `[name_hash, chunk_type]` (e.g. a `0x7C569307` terrainmesh): its chunk in the `_P000` block of the
/// archive that wins it ([`stack_winner`]).
///
/// The type is part of the name: `italian` in `Italian.wad` is a music state map and a script in block 24 and the
/// string table in block 29, each found by its own row.
pub fn extract_container_typed(
    wad: &mut Wad,
    name_hash: u32,
    chunk_type: u32,
) -> Result<Vec<u8>, String> {
    winning_chunk(wad, name_hash, chunk_type).map(|(dec, span)| dec[span].to_vec())
}

/// [`extract_container_typed`] for every name of `names` at once, each block decompressed once. A name no archive
/// carries, or whose winning block holds no chunk of that type, is absent from the answer.
pub fn extract_containers_typed(
    wad: &mut Wad,
    names: &std::collections::HashSet<u32>,
    chunk_type: u32,
) -> Result<std::collections::HashMap<u32, Vec<u8>>, String> {
    let mut wanted: std::collections::BTreeMap<(usize, u16), Vec<u32>> = std::collections::BTreeMap::new();
    let stack = stack_of(wad);
    for &name in names {
        if let Some(at) = stack_winner(&stack, [name, chunk_type]) {
            wanted.entry(at).or_default().push(name);
        }
    }
    let mut out = std::collections::HashMap::new();
    for ((at, block), names) in wanted {
        let dec = cached_block(stack_at(wad, at), block)?;
        for name in names {
            if let Some(span) = chunk_span(&dec, chunk_type, Some(name)) {
                out.insert(name, dec[span].to_vec());
            }
        }
    }
    Ok(out)
}

/// Every reader of one asset answers the same copy ([`stack_winner`]), over archives built in memory.
#[cfg(test)]
mod stack_tests {
    use super::*;
    use crate::registry::tests::{archive, archive_edited, block, row, TestBlock};
    use mercs2_formats::types::{TYPE_HASH_MODEL as MODEL, TYPE_HASH_TEXTURE as TEX, TYPE_HASH_WATERMAP as WATER};

    fn held() -> TestBlock {
        (
            block(&[(0xAA, MODEL, b"base"), (0xBB, MODEL, b"only base"), (0xCC, TEX, b"no row"), (0x11, WATER, b"base water")]),
            vec![row(0xAA, MODEL, 0xFFFF), row(0xBB, MODEL, 0xFFFF), row(0x11, WATER, 0xFFFF)],
        )
    }

    fn patched() -> TestBlock {
        (
            block(&[(0x11, WATER, b"patch water"), (0xAA, MODEL, b"patch"), (0xDD, MODEL, b"new")]),
            vec![row(0x11, WATER, 0xFFFF), row(0xAA, MODEL, 0xFFFF), row(0xDD, MODEL, 0xFFFF)],
        )
    }

    fn stack(tag: &str, over: Wad) -> Wad {
        let mut w = archive(tag, &[held()]);
        w.over = vec![over];
        w
    }

    #[test]
    fn each_reader_gives_the_copy_of_the_last_archive_that_carries_the_asset() {
        let mut w = stack("stack_base", archive("stack_patch", &[patched()]));
        assert_eq!(extract_container(&mut w, 0xAA).unwrap(), b"patch");
        assert_eq!(extract_container(&mut w, 0xBB).unwrap(), b"only base");
        let lods: Vec<_> = extract_model_lods(&mut w, 0xAA).unwrap().into_iter().map(|l| l.container).collect();
        assert_eq!(lods, [b"patch".to_vec()]);
        let many = extract_containers_typed(&mut w, &[0xAA, 0xBB, 0xDD, 0xEE].into(), MODEL).unwrap();
        assert_eq!(many.len(), 3);
        assert_eq!(many[&0xAA], b"patch");
        assert_eq!(singleton_chunk(&mut w, WATER).unwrap().unwrap(), b"patch water");
        assert!(has_model(&w, 0xDD) && !has_model(&w, 0xEE));
        assert_eq!(stack_blocks_of_type(&w, MODEL), [(0, 0), (1, 0)]);
        // The block with its entries replaced: the entry no row names is left out, the patch's new model not added.
        let want = block(&[(0xAA, MODEL, b"patch"), (0xBB, MODEL, b"only base"), (0x11, WATER, b"patch water")]);
        assert_eq!(stack_block(&mut w, 0, 0).unwrap(), *want);
        assert_eq!(stack_block(&mut w, 1, 0).unwrap(), *patched().0);
        assert!(stack_block(&mut w, 2, 0).is_err());
    }

    /// A second block of one archive holds an asset whose row names the first: it gives the first block's copy.
    #[test]
    fn a_block_gives_the_copy_the_row_names_in_another_of_its_blocks() {
        let first = (block(&[(0xAA, MODEL, b"named")]), vec![row(0xAA, MODEL, 0xFFFF)]);
        let second = (block(&[(0xAA, MODEL, b"other")]), Vec::new());
        let mut w = archive("two_blocks", &[first, second]);
        assert_eq!(stack_block(&mut w, 0, 1).unwrap(), *block(&[(0xAA, MODEL, b"named")]));
    }

    #[test]
    fn a_list_in_lookup_order_gives_the_same_winner() {
        let wads = [archive("lookup_patch", &[patched()]), archive("lookup_base", &[held()])];
        assert_eq!(lookup_winner(&wads, [0xAA, MODEL]), Some((0, 0)));
        assert_eq!(lookup_winner(&wads, [0xBB, MODEL]), Some((1, 0)));
        assert_eq!(lookup_winner(&wads, [0xEE, MODEL]), None);
    }

    /// A row naming no `_P000` block ends the walk, and a winning block without the chunk is an error: neither falls
    /// to a lower archive.
    #[test]
    fn a_winner_that_cannot_give_the_chunk_is_not_replaced_by_a_lower_archive() {
        let no_p000 = |bytes: &mut [u8]| {
            let aset = u32::from_le_bytes(bytes[0x34..0x38].try_into().unwrap()) as usize;
            bytes[aset + 0xA..aset + 0xC].copy_from_slice(&0xFFFFu16.to_le_bytes());
        };
        let over = || [(block(&[(0xAA, MODEL, b"patch")]), vec![row(0xAA, MODEL, 0xFFFF)])];
        let mut w = stack("hole_base2", archive_edited("hole_over", &over(), no_p000));
        assert!(!has_model(&w, 0xAA));
        assert!(extract_container(&mut w, 0xAA).is_err());

        let empty = (block(&[(0x99, TEX, b"x")]), vec![row(0xAA, MODEL, 0xFFFF)]);
        let mut w = stack("empty_base", archive("empty_over", &[empty]));
        let e = extract_container(&mut w, 0xAA).unwrap_err();
        assert!(e.contains("not found in block 0"), "{e}");
    }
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
