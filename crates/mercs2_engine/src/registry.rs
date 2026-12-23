//! `AssetRegistry` — block residency + hash-keyed chunk registries, modelled on the retail engine.
//!
//! The retail engine does NOT resolve assets one-at-a-time. It streams **blocks**; a block going
//! resident registers *every* chunk it carries into global, hash-keyed open-addressing tables, and
//! objects then resolve a name hash against whatever is currently resident. That is why an asset's
//! dependencies live in *other* blocks (`oc_veh_helicopter_md500`'s model is in block 3350; its
//! textures `0x22101D86` / `0xFB385BF0` are in blocks 2976 / 2977) and still bind at runtime.
//!
//! Three rules of the exe, all load-bearing:
//!
//! 1. **Registry insert is get-or-create — FIRST wins.** `FUN_004cc130` probes the pool and, on an
//!    occupied slot, returns the existing cell and creates nothing. A second block carrying the same
//!    chunk hash is *ignored*. (Verified live: the probe `FUN_008242b0` is `slot = key % size` with
//!    an 8-way unrolled linear scan; table base in `ESI`.)
//! 2. **The WAD overlay stack is a different layer, and it IS last-wins.** Which *block* to read for an
//!    asset is found by walking `base + vz-patch.wad + …` in reverse (`0x874A80`, `0x874990`).
//! 3. **A block's entry is created only from the archive and block the stack names for it.** `0x875D80` asks
//!    `0x874C70` ([`mount_blocks_match`]) of every entry: the last-mounted archive that carries the entry's
//!    `[name_hash, type_hash]` must be the one the block was read from, and its ASET row must name that block at
//!    the load's priority. So a copy a patch overrides is never created, whichever block is resident first, and
//!    neither is an entry no row names.
//!
//! The port registers one chunk per asset, the `_P000` copy (priority 3): the exe adds an asset's finer rungs
//! (`_P001` to `_P003`) to the object that copy created, and the port's readers assemble them themselves.
//!
//! Divergence from retail, deliberate: retail never evicts registry entries and carries no owning-block
//! id, so a stale reference resolves to a null sentinel and is dereferenced unchecked (that is the
//! AV at `0x47AA5C`). We track the owning block, evict its chunks with it, and return `None`.
//!
//! See `docs/modernization/model_render_gate_spec.md` §2b.

use crate::asset::{mount_blocks_match, MountCatalog};
use crate::wad::{self, Wad};
use mercs2_formats::ucfx::block_chunk_spans;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

/// Default cap on simultaneously-resident blocks. Blocks are frequently multi-MB decompressed, and
/// `vz.wad` has ~9.4k of them, so unbounded residency is not an option for us even though retail's
/// budget lives in its streaming manager (`mgr+0x4c368`). Eviction is FIFO.
pub const DEFAULT_MAX_RESIDENT_BLOCKS: usize = 32;

/// Where a registered chunk lives: the resident block that owns it, and its span within that block's
/// decompressed bytes. Carrying the owner is what lets us evict coherently (retail cannot).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkRef {
    /// Index into the WAD stack (0 = base, 1.. = overlays in load order).
    pub src: usize,
    pub block: u16,
    pub start: usize,
    pub end: usize,
}

/// What a `make_resident` call did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResidentReport {
    /// The block was already resident; nothing was decompressed or registered.
    pub already_resident: bool,
    /// Chunks this block contributed to the registry.
    pub registered: usize,
    /// Chunks this block carried whose `(type_hash, name_hash)` was already registered by an
    /// earlier block, and were therefore IGNORED (first-wins).
    pub shadowed: usize,
    /// Entries of this block the mount stack does not create from it (`0x874C70` answered false).
    pub refused: usize,
    /// Blocks evicted to stay under the residency cap.
    pub evicted: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RegistryStats {
    pub resident_blocks: usize,
    pub registered_chunks: usize,
    pub shadowed_total: usize,
    pub evicted_total: usize,
}

/// The asset priorities a request names (retail's asset manager `0x873F20` / `0x873F80` takes 1 for a population
/// unit's labelled model, 3 for its references and a `lineregion`; the load queues `0x874A80`..`0x8749E0` walk 3 down).
pub const ASSET_PRIORITIES: usize = 4;

pub struct AssetRegistry {
    /// Decompressed bytes of each resident block, keyed by `(src, block)`.
    resident: HashMap<(usize, u16), Arc<Vec<u8>>>,
    /// Residency order, oldest first — FIFO eviction.
    order: VecDeque<(usize, u16)>,
    /// The global registry: `(type_hash, name_hash) -> chunk`. First writer wins.
    chunks: HashMap<(u32, u32), ChunkRef>,
    /// Held assets: per `(type_hash, name_hash)` the outstanding [`request`](Self::request)s by priority, as retail's
    /// asset manager counts them. The block owning a held asset's registered chunk is never evicted.
    held: HashMap<(u32, u32), [u32; ASSET_PRIORITIES]>,
    max_resident: usize,
    shadowed_total: usize,
    evicted_total: usize,
}

impl Default for AssetRegistry {
    fn default() -> Self {
        AssetRegistry::with_capacity(DEFAULT_MAX_RESIDENT_BLOCKS)
    }
}

impl AssetRegistry {
    pub fn with_capacity(max_resident: usize) -> AssetRegistry {
        AssetRegistry {
            resident: HashMap::new(),
            order: VecDeque::new(),
            chunks: HashMap::new(),
            held: HashMap::new(),
            max_resident: max_resident.max(1),
            shadowed_total: 0,
            evicted_total: 0,
        }
    }

    pub fn stats(&self) -> RegistryStats {
        RegistryStats {
            resident_blocks: self.resident.len(),
            registered_chunks: self.chunks.len(),
            shadowed_total: self.shadowed_total,
            evicted_total: self.evicted_total,
        }
    }

    pub fn is_resident(&self, src: usize, block: u16) -> bool {
        self.resident.contains_key(&(src, block))
    }

    /// Look up a chunk that is already registered. No I/O, no residency change.
    pub fn lookup(&self, type_hash: u32, name_hash: u32) -> Option<ChunkRef> {
        self.chunks.get(&(type_hash, name_hash)).copied()
    }

    /// The registered chunk of a `type_hash`, whatever its name — for the **singleton** classes
    /// (`watermap`, `materialtable`) the engine addresses by type. Returns `(name_hash, ChunkRef)`.
    /// Already-registered only; no I/O. See [`resolve_singleton`](Self::resolve_singleton).
    ///
    /// A singleton class has exactly one chunk in the archive, so the scan is unambiguous; if a class
    /// ever carried several, the lowest name hash is picked so the answer is at least deterministic.
    pub fn lookup_singleton(&self, type_hash: u32) -> Option<(u32, ChunkRef)> {
        self.chunks
            .iter()
            .filter(|((t, _), _)| *t == type_hash)
            .min_by_key(|((_, n), _)| *n)
            .map(|((_, n), c)| (*n, *c))
    }

    /// The bytes of a registered chunk. `None` if its owning block has since been evicted.
    pub fn slice(&self, c: ChunkRef) -> Option<&[u8]> {
        self.resident.get(&(c.src, c.block))?.get(c.start..c.end)
    }

    /// Register every chunk of an already-decompressed block, with no mount stack to ask (rule 3 is
    /// [`Self::make_resident`]'s). Split out so the first-wins and eviction rules are unit-testable without a
    /// real archive.
    ///
    /// A block whose entry table holds fewer entries than its count, or whose chunk sizes run past
    /// the block's end, is an error naming the block and the chunk; nothing of it is registered
    /// (spans are sequential, so one bad size desynchronises every following offset).
    pub fn register_block_bytes(
        &mut self,
        src: usize,
        block: u16,
        bytes: Arc<Vec<u8>>,
    ) -> Result<ResidentReport, String> {
        self.register_created(src, block, bytes, |_, _| true)
    }

    /// [`Self::register_block_bytes`] of the entries `creates(type_hash, name_hash)` answers true for.
    fn register_created(
        &mut self,
        src: usize,
        block: u16,
        bytes: Arc<Vec<u8>>,
        mut creates: impl FnMut(u32, u32) -> bool,
    ) -> Result<ResidentReport, String> {
        if self.resident.contains_key(&(src, block)) {
            return Ok(ResidentReport { already_resident: true, ..Default::default() });
        }
        let spans = block_chunk_spans(&bytes).map_err(|e| format!("block {block} of wad {src}: {e}"))?;
        let (mut registered, mut shadowed, mut refused) = (0usize, 0usize, 0usize);
        for (e, span) in &spans {
            if !creates(e.type_hash, e.name_hash) {
                refused += 1;
                continue;
            }
            match self.chunks.entry((e.type_hash, e.name_hash)) {
                Entry::Vacant(v) => {
                    v.insert(ChunkRef { src, block, start: span.start, end: span.end });
                    registered += 1;
                }
                // FIRST-WINS: retail `FUN_004cc130` returns the occupied cell and creates nothing.
                Entry::Occupied(_) => shadowed += 1,
            }
        }
        self.resident.insert((src, block), bytes);
        self.order.push_back((src, block));
        self.shadowed_total += shadowed;
        let evicted = self.enforce_cap((src, block));
        Ok(ResidentReport { already_resident: false, registered, shadowed, refused, evicted })
    }

    /// Decompress `block` from `wads[src]` and register the chunks the mounted stack `wads` (in mount order)
    /// creates from it (`0x875D80`, `0x874C70`). No-op if already resident.
    pub fn make_resident(
        &mut self,
        wads: &mut [Wad],
        src: usize,
        block: u16,
    ) -> Result<ResidentReport, String> {
        if self.resident.contains_key(&(src, block)) {
            return Ok(ResidentReport { already_resident: true, ..Default::default() });
        }
        let w = wads.get_mut(src).ok_or_else(|| format!("no wad at src {src}"))?;
        let dec = wad::decompress_block_index(w, block)?;
        let mut readers: Vec<Reader> = wads.iter().enumerate().map(|(i, wad)| Reader { wad, src: i as u32 }).collect();
        let mut stack: Vec<&mut Reader> = readers.iter_mut().collect();
        self.register_created(src, block, Arc::new(dec), |type_hash, name_hash| {
            let key = [name_hash, type_hash];
            mount_blocks_match(&mut stack, 0, key, src as u32, u32::from(block), LOAD_PRIORITY as u32) & 0xFF != 0
        })
    }

    /// Drop a block's residency and every chunk it owns. Retail has no such path — it leaks registry
    /// entries and faults on stale handles. We unregister coherently so lookups return `None`.
    pub fn unload_block(&mut self, src: usize, block: u16) -> bool {
        if self.resident.remove(&(src, block)).is_none() {
            return false;
        }
        self.order.retain(|k| *k != (src, block));
        self.chunks.retain(|_, c| !(c.src == src && c.block == block));
        true
    }

    /// Resolve `(type_hash, name_hash)` to a chunk, streaming its block in on demand.
    ///
    /// Resident → return the registered chunk. Not resident → ask the stack, last-mounted first, for
    /// `[name_hash, type_hash]` ([`wad::key_lookup`]), make the `_P000` block the first carrying archive's row
    /// names resident, and look up again. Absent → `Ok(None)` (retail: null sentinel). A block an ASET row names
    /// that does not decompress is an error naming the archive and the block, never a reason to try a lower
    /// archive.
    ///
    /// The key carries the type: a name can own rows of several types (`0x9FCAE910` is both a model and a
    /// texture), and each is its own asset.
    pub fn resolve(
        &mut self,
        wads: &mut [Wad],
        type_hash: u32,
        name_hash: u32,
    ) -> Result<Option<ChunkRef>, String> {
        if let Some(c) = self.lookup(type_hash, name_hash) {
            return Ok(Some(c));
        }
        let key = [name_hash, type_hash];
        for src in (0..wads.len()).rev() {
            // `0x874A80` / `0x874990`: the first archive whose lookup is not zero ends the walk, and a -2 (a row
            // naming no `_P000` block) ends it with nothing.
            let block = match wad::key_lookup(&wads[src], key) {
                0 => continue,
                1 => wad::key_row(&wads[src], key).map(|row| wad::row_block(row, LOAD_PRIORITY)),
                _ => None,
            };
            let Some(block) = block else { return Ok(None) };
            self.make_resident(wads, src, block).map_err(|e| {
                format!("0x{type_hash:08X}/0x{name_hash:08X}: block {block} of {}: {e}", wad::wad_path(&wads[src]))
            })?;
            return Ok(self.lookup(type_hash, name_hash));
        }
        Ok(None)
    }

    /// Resolve a **singleton** asset class by `type_hash` alone, streaming its block in on demand.
    ///
    /// For a caller with no name to ask [`resolve`](Self::resolve) for: the `watermap` or `materialtable`
    /// chunk's name is authored. Find the blocks carrying an ASET row of this class's `type_id`
    /// ([`wad::aset_blocks_for_type_id`]), make them resident (which registers the chunks the stack creates
    /// from them), and take the one chunk of the wanted type.
    ///
    /// Walks the WAD stack in REVERSE, so an overlay's copy wins — the same last-opened rule as
    /// [`resolve`](Self::resolve). Returns `(name_hash, ChunkRef)`; `Ok(None)` if no open archive has
    /// one; an error, naming the archive and block, for a block that does not decompress.
    pub fn resolve_singleton(
        &mut self,
        wads: &mut [Wad],
        type_hash: u32,
    ) -> Result<Option<(u32, ChunkRef)>, String> {
        if let Some(hit) = self.lookup_singleton(type_hash) {
            return Ok(Some(hit));
        }
        let type_id = mercs2_formats::types::type_id_for_type_hash(type_hash)
            .ok_or_else(|| format!("singleton 0x{type_hash:08X}: no ASET type_id is known for this type hash"))?;
        for src in (0..wads.len()).rev() {
            for block in wad::aset_blocks_for_type_id(&wads[src], type_id) {
                if block == 0xFFFF {
                    continue; // no block: `FUN_00874E20`'s -2, the walk goes on
                }
                self.make_resident(wads, src, block).map_err(|e| {
                    format!("singleton 0x{type_hash:08X}: block {block} of {}: {e}", wad::wad_path(&wads[src]))
                })?;
                if let Some(hit) = self.lookup_singleton(type_hash) {
                    return Ok(Some(hit));
                }
            }
        }
        Ok(None)
    }

    /// Hold `(type_hash, name_hash)` at `priority`: one more outstanding request (retail `0x873F20`), then resolve it
    /// ([`resolve`](Self::resolve)), streaming its block in. `Ok(false)` when no open archive carries it (retail marks
    /// the asset state 3 and keeps the count: the holder is never ready); a block that does not decompress is an
    /// error. While any count is non-zero the block owning its chunk is pinned against eviction.
    pub fn request(&mut self, wads: &mut [Wad], type_hash: u32, name_hash: u32, priority: usize) -> Result<bool, String> {
        if priority >= ASSET_PRIORITIES {
            return Err(format!("0x{type_hash:08X}/0x{name_hash:08X}: asset priority {priority} (0..{ASSET_PRIORITIES})"));
        }
        self.held.entry((type_hash, name_hash)).or_insert([0; ASSET_PRIORITIES])[priority] += 1;
        Ok(self.resolve(wads, type_hash, name_hash)?.is_some())
    }

    /// One outstanding request of `(type_hash, name_hash)` at `priority` fewer (retail `0x873F80`); with no count left
    /// at any priority the asset is no longer held and its block may be evicted again. A release without a request is
    /// an error.
    pub fn release(&mut self, type_hash: u32, name_hash: u32, priority: usize) -> Result<(), String> {
        let counts = self
            .held
            .get_mut(&(type_hash, name_hash))
            .filter(|c| priority < ASSET_PRIORITIES && c[priority] > 0)
            .ok_or_else(|| format!("0x{type_hash:08X}/0x{name_hash:08X}: released at priority {priority} without a request"))?;
        counts[priority] -= 1;
        if counts.iter().all(|&n| n == 0) {
            self.held.remove(&(type_hash, name_hash));
        }
        Ok(())
    }

    /// The outstanding requests of `(type_hash, name_hash)` by priority (all 0 when not held).
    pub fn held(&self, type_hash: u32, name_hash: u32) -> [u32; ASSET_PRIORITIES] {
        self.held.get(&(type_hash, name_hash)).copied().unwrap_or([0; ASSET_PRIORITIES])
    }

    /// The blocks owning a held asset's registered chunk.
    fn pinned(&self) -> std::collections::HashSet<(usize, u16)> {
        self.held.keys().filter_map(|k| self.chunks.get(k)).map(|c| (c.src, c.block)).collect()
    }

    /// Evict oldest blocks until under the cap, never evicting `protect` or a block a held asset lives in. When every
    /// other resident block is pinned the residency stays above the cap (the cap is the port's own memory bound;
    /// retail's budget lives in its streaming manager).
    fn enforce_cap(&mut self, protect: (usize, u16)) -> usize {
        let mut evicted = 0;
        let pinned = self.pinned();
        while self.resident.len() > self.max_resident {
            let Some(&victim) = self.order.iter().find(|k| **k != protect && !pinned.contains(k)) else { break };
            self.unload_block(victim.0, victim.1);
            evicted += 1;
        }
        self.evicted_total += evicted;
        evicted
    }
}

/// The priority of the port's one load of a block: 3, the last of [`ASSET_PRIORITIES`], whose block is `_P000`.
const LOAD_PRIORITY: usize = ASSET_PRIORITIES - 1;

/// A mounted archive as the mount stack's creation test ([`mount_blocks_match`]) reads it; its id is its place
/// in the stack (retail's is the reader's file handle, `[reader+0x59C]`).
struct Reader<'a> {
    wad: &'a Wad,
    src: u32,
}

impl MountCatalog for Reader<'_> {
    fn reader_id(&mut self) -> u32 {
        self.src
    }
    fn carries(&mut self, key: [u32; 2]) -> i32 {
        wad::key_lookup(self.wad, key)
    }
    fn names_block(&mut self, key: [u32; 2], block: u32, priority: u32) -> u32 {
        u32::from(wad::key_row(self.wad, key).is_some_and(|row| u32::from(wad::row_block(row, priority as usize)) == block))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a synthetic decompressed block: `u32 count` + `count × 16B` entry rows + chunk payloads.
    fn block(chunks: &[(u32, u32, &[u8])]) -> Arc<Vec<u8>> {
        let mut b = Vec::new();
        b.extend_from_slice(&(chunks.len() as u32).to_le_bytes());
        for (name, ty, data) in chunks {
            b.extend_from_slice(&name.to_le_bytes());
            b.extend_from_slice(&ty.to_le_bytes());
            b.extend_from_slice(&0u32.to_le_bytes()); // field_c
            b.extend_from_slice(&(data.len() as u32).to_le_bytes());
        }
        for (_, _, data) in chunks {
            b.extend_from_slice(data);
        }
        Arc::new(b)
    }

    const MODEL: u32 = mercs2_formats::types::TYPE_HASH_MODEL;
    const TEX: u32 = mercs2_formats::types::TYPE_HASH_TEXTURE;

    #[test]
    fn registers_every_chunk_and_slices_it_back() {
        let mut r = AssetRegistry::default();
        let rep = r.register_block_bytes(0, 7, block(&[(0xAA, MODEL, b"mesh"), (0xBB, TEX, b"pixels")])).unwrap();
        assert_eq!((rep.registered, rep.shadowed), (2, 0));

        let m = r.lookup(MODEL, 0xAA).expect("model registered");
        assert_eq!(r.slice(m), Some(&b"mesh"[..]));
        let t = r.lookup(TEX, 0xBB).expect("texture registered");
        assert_eq!(r.slice(t), Some(&b"pixels"[..]));
        // Same name, different type = a different key. md500 owns both 0x9FCAE910 rows.
        assert_eq!(r.lookup(TEX, 0xAA), None);
    }

    /// A singleton class is addressed by TYPE, not by name — the watermap's chunk name hash is an
    /// authored value nobody can predict, so `lookup(type, name)` is unusable for it and
    /// `lookup(type, pandemic_hash("watermap"))` (the type hash reused as a name) finds nothing.
    #[test]
    fn singletons_are_found_by_type_not_by_name() {
        const WATERMAP: u32 = mercs2_formats::types::TYPE_HASH_WATERMAP;
        let mut r = AssetRegistry::default();
        // The resident block: the watermap under an unrelated authored name, plus block-mates.
        r.register_block_bytes(
            0,
            3185,
            block(&[(0xAA, MODEL, b"mesh"), (0x3A03_2A6F, WATERMAP, b"watr-body")]),
        )
        .unwrap();

        // The old name-keyed path, with the type hash pressed into service as a name: nothing.
        assert_eq!(r.lookup(WATERMAP, WATERMAP), None);
        // By type: found, and it reports the authored name so callers can log it.
        let (name, c) = r.lookup_singleton(WATERMAP).expect("watermap found by type");
        assert_eq!(name, 0x3A03_2A6F);
        assert_eq!(r.slice(c), Some(&b"watr-body"[..]));
        // A class with nothing of that type registered stays absent rather than matching a neighbour.
        assert_eq!(r.lookup_singleton(TEX), None);
    }

    #[test]
    fn insert_is_first_wins_not_last_wins() {
        // Retail FUN_004cc130: an occupied slot returns the existing cell and creates nothing.
        let mut r = AssetRegistry::default();
        r.register_block_bytes(0, 1, block(&[(0xAA, TEX, b"first")])).unwrap();
        let rep = r.register_block_bytes(0, 2, block(&[(0xAA, TEX, b"second")])).unwrap();

        assert_eq!((rep.registered, rep.shadowed), (0, 1));
        let c = r.lookup(TEX, 0xAA).unwrap();
        assert_eq!(c.block, 1, "the FIRST block to register the hash keeps the entry");
        assert_eq!(r.slice(c), Some(&b"first"[..]));
        assert_eq!(r.stats().shadowed_total, 1);
    }

    #[test]
    fn eviction_unregisters_the_evicted_blocks_chunks() {
        // Retail leaks these entries and faults on the stale handle (AV 0x47AA5C). We return None.
        let mut r = AssetRegistry::with_capacity(2);
        r.register_block_bytes(0, 1, block(&[(0x01, MODEL, b"a")])).unwrap();
        r.register_block_bytes(0, 2, block(&[(0x02, MODEL, b"b")])).unwrap();
        assert!(r.lookup(MODEL, 0x01).is_some());

        let rep = r.register_block_bytes(0, 3, block(&[(0x03, MODEL, b"c")])).unwrap();
        assert_eq!(rep.evicted, 1);
        assert!(!r.is_resident(0, 1), "oldest block evicted");
        assert_eq!(r.lookup(MODEL, 0x01), None, "its chunks unregistered with it");
        assert!(r.lookup(MODEL, 0x02).is_some());
        assert!(r.lookup(MODEL, 0x03).is_some(), "the block just registered is never the victim");
    }

    #[test]
    fn re_registering_a_resident_block_is_a_no_op() {
        let mut r = AssetRegistry::default();
        r.register_block_bytes(0, 1, block(&[(0xAA, MODEL, b"x")])).unwrap();
        let rep = r.register_block_bytes(0, 1, block(&[(0xAA, MODEL, b"x")])).unwrap();
        assert!(rep.already_resident);
        assert_eq!(rep.registered, 0);
        assert_eq!(r.stats().resident_blocks, 1);
    }

    #[test]
    fn a_truncated_entry_is_an_error_naming_the_chunk() {
        // Spans are sequential: one bad size makes every following offset wrong. Nothing registers.
        let mut b = Vec::new();
        b.extend_from_slice(&2u32.to_le_bytes());
        for (name, size) in [(0xAAu32, 4u32), (0xBB, 0xFFFF_FFFF)] {
            b.extend_from_slice(&name.to_le_bytes());
            b.extend_from_slice(&MODEL.to_le_bytes());
            b.extend_from_slice(&0u32.to_le_bytes());
            b.extend_from_slice(&size.to_le_bytes());
        }
        b.extend_from_slice(b"good");
        let mut r = AssetRegistry::default();
        let err = r.register_block_bytes(0, 1, Arc::new(b)).unwrap_err();
        assert!(err.contains("block 1 of wad 0") && err.contains("chunk 0x000000BB"), "{err}");
        assert_eq!(r.lookup(MODEL, 0xAA), None, "a block that fails registers none of its chunks");
        assert!(!r.is_resident(0, 1));
    }

    #[test]
    fn an_entry_table_shorter_than_its_count_is_an_error() {
        let mut b = Vec::new();
        b.extend_from_slice(&3u32.to_le_bytes());
        b.extend_from_slice(&[0u8; 16]);
        let mut r = AssetRegistry::default();
        let err = r.register_block_bytes(0, 9, Arc::new(b)).unwrap_err();
        assert!(err.contains("block 9 of wad 0") && err.contains("claims 3, holds 1"), "{err}");
    }

    #[test]
    fn a_held_asset_pins_its_block_until_its_last_release() {
        let mut r = AssetRegistry::with_capacity(2);
        r.register_block_bytes(0, 1, block(&[(0x01, MODEL, b"a")])).unwrap();
        r.register_block_bytes(0, 2, block(&[(0x02, MODEL, b"b")])).unwrap();
        assert_eq!(r.request(&mut [], MODEL, 0x01, 3), Ok(true));
        assert_eq!(r.request(&mut [], MODEL, 0x01, 1), Ok(true));
        assert_eq!(r.held(MODEL, 0x01), [0, 1, 0, 1]);
        // block 1 is the oldest but held: block 2 goes instead
        r.register_block_bytes(0, 3, block(&[(0x03, MODEL, b"c")])).unwrap();
        assert!(r.is_resident(0, 1) && !r.is_resident(0, 2));
        r.release(MODEL, 0x01, 3).unwrap();
        r.register_block_bytes(0, 4, block(&[(0x04, MODEL, b"d")])).unwrap();
        assert!(r.is_resident(0, 1), "still held at priority 1");
        r.release(MODEL, 0x01, 1).unwrap();
        assert_eq!(r.held(MODEL, 0x01), [0; ASSET_PRIORITIES]);
        r.register_block_bytes(0, 5, block(&[(0x05, MODEL, b"e")])).unwrap();
        assert!(!r.is_resident(0, 1), "released: evicted oldest first again");
    }

    #[test]
    fn every_other_block_pinned_leaves_the_residency_over_the_cap() {
        let mut r = AssetRegistry::with_capacity(1);
        r.register_block_bytes(0, 1, block(&[(0x01, MODEL, b"a")])).unwrap();
        r.request(&mut [], MODEL, 0x01, 3).unwrap();
        let rep = r.register_block_bytes(0, 2, block(&[(0x02, MODEL, b"b")])).unwrap();
        assert_eq!(rep.evicted, 0);
        assert!(r.is_resident(0, 1) && r.is_resident(0, 2));
    }

    #[test]
    fn an_asset_in_no_archive_is_held_but_not_found() {
        let mut r = AssetRegistry::default();
        assert_eq!(r.request(&mut [], MODEL, 0x5C78_0BF8, 3), Ok(false));
        assert_eq!(r.held(MODEL, 0x5C78_0BF8)[3], 1);
        r.release(MODEL, 0x5C78_0BF8, 3).unwrap();
    }

    #[test]
    fn a_release_without_a_request_is_an_error() {
        let mut r = AssetRegistry::default();
        let e = r.release(MODEL, 0xAA, 3).unwrap_err();
        assert!(e.contains("without a request"), "{e}");
        r.request(&mut [], MODEL, 0xAA, 3).unwrap();
        assert!(r.release(MODEL, 0xAA, 1).is_err(), "held at 3, not at 1");
        assert!(r.request(&mut [], MODEL, 0xAA, ASSET_PRIORITIES).is_err());
    }

    /// A block of an archive built for a test: its decompressed bytes and the ASET rows that name it.
    type TestBlock = (Arc<Vec<u8>>, Vec<mercs2_formats::patch_wad::AsetEntry>);

    /// An ASET row of `name` as a `type_hash` asset, its finer rung `_P001` in block `p001` (`0xFFFF`: none). The
    /// block that holds the row in [`stack`] is its `_P000`.
    fn row(name: u32, type_hash: u32, p001: u16) -> mercs2_formats::patch_wad::AsetEntry {
        let type_id = mercs2_formats::types::type_id_for_type_hash(type_hash).expect("a known type");
        mercs2_formats::patch_wad::AsetEntry::new(name, 0xFFFF_FFFF, u32::from(p001), type_id)
    }

    /// Write `blocks` as an archive and open it.
    fn archive(tag: &str, blocks: &[TestBlock]) -> Wad {
        archive_edited(tag, blocks, |_| {})
    }

    /// [`archive`] with its bytes changed by `edit` before it is opened.
    fn archive_edited(tag: &str, blocks: &[TestBlock], edit: impl FnOnce(&mut [u8])) -> Wad {
        use mercs2_formats::patch_wad::{build_patch_wad_multi, PatchBlock, FFCS_CERT_BLOB};
        let built: Vec<PatchBlock> = blocks
            .iter()
            .enumerate()
            .map(|(i, (bytes, rows))| {
                PatchBlock::from_decompressed(bytes, format!("blocks\\test\\{i}.block"), rows.clone(), None).unwrap()
            })
            .collect();
        let path = std::env::temp_dir().join(format!("mercs2_registry_{tag}_{}.wad", std::process::id()));
        let mut bytes = build_patch_wad_multi(&built, 0, &FFCS_CERT_BLOB).unwrap();
        edit(&mut bytes);
        std::fs::write(&path, bytes).unwrap();
        let wad = wad::open(path.to_str().unwrap()).unwrap();
        std::fs::remove_file(&path).unwrap();
        wad
    }

    fn bytes_of(r: &AssetRegistry, type_hash: u32, name: u32) -> Option<&[u8]> {
        r.lookup(type_hash, name).and_then(|c| r.slice(c))
    }

    /// A base archive and a patch over it that both hold texture `0xAA`: whichever block is resident first, the
    /// copy is the patch's, and the base's block still gives what only it carries.
    #[test]
    fn a_patched_asset_is_the_patchs_copy_in_either_load_order() {
        let base = || (block(&[(0xAA, TEX, b"base"), (0xBB, TEX, b"only base")]), vec![row(0xAA, TEX, 0xFFFF), row(0xBB, TEX, 0xFFFF)]);
        let patch = || (block(&[(0xAA, TEX, b"patch")]), vec![row(0xAA, TEX, 0xFFFF)]);
        for base_first in [true, false] {
            let mut wads = vec![archive("order_base", &[base()]), archive("order_patch", &[patch()])];
            let mut r = AssetRegistry::default();
            let order = if base_first { [0, 1] } else { [1, 0] };
            let reports: Vec<_> = order.iter().map(|&src| r.make_resident(&mut wads, src, 0).unwrap()).collect();
            let of_base = reports[order.iter().position(|&s| s == 0).unwrap()];
            assert_eq!((of_base.registered, of_base.refused, of_base.shadowed), (1, 1, 0), "base first: {base_first}");
            assert_eq!(bytes_of(&r, TEX, 0xAA), Some(&b"patch"[..]), "base first: {base_first}");
            assert_eq!(bytes_of(&r, TEX, 0xBB), Some(&b"only base"[..]));
        }
        // Asked by name with the base block resident for its other chunk.
        let mut wads = vec![archive("name_base", &[base()]), archive("name_patch", &[patch()])];
        let mut r = AssetRegistry::default();
        r.resolve(&mut wads, TEX, 0xBB).unwrap().expect("base only");
        let c = r.resolve(&mut wads, TEX, 0xAA).unwrap().expect("patched");
        assert_eq!((c.src, r.slice(c)), (1, Some(&b"patch"[..])));
    }

    /// The type is part of the key: a patch's model of a name leaves the base's texture of it standing.
    #[test]
    fn an_override_is_of_one_type_of_a_name() {
        let mut wads = vec![
            archive("type_base", &[(block(&[(0xAA, TEX, b"pixels")]), vec![row(0xAA, TEX, 0xFFFF)])]),
            archive("type_patch", &[(block(&[(0xAA, MODEL, b"mesh")]), vec![row(0xAA, MODEL, 0xFFFF)])]),
        ];
        let mut r = AssetRegistry::default();
        let t = r.resolve(&mut wads, TEX, 0xAA).unwrap().expect("texture");
        assert_eq!((t.src, r.slice(t)), (0, Some(&b"pixels"[..])));
        let m = r.resolve(&mut wads, MODEL, 0xAA).unwrap().expect("model");
        assert_eq!((m.src, r.slice(m)), (1, Some(&b"mesh"[..])));
    }

    /// A row names `_P000` and `_P001`: the port's one load is of `_P000`, so the finer rung's block, resident
    /// first, registers nothing of the asset.
    #[test]
    fn a_finer_rungs_block_does_not_register_the_asset() {
        let blocks = [
            (block(&[(0xAA, TEX, b"coarse")]), vec![row(0xAA, TEX, 1)]),
            (block(&[(0xAA, TEX, b"finer")]), vec![]),
        ];
        let mut wads = vec![archive("rungs", &blocks)];
        let mut r = AssetRegistry::default();
        let rep = r.make_resident(&mut wads, 0, 1).unwrap();
        assert_eq!((rep.registered, rep.refused), (0, 1));
        let c = r.resolve(&mut wads, TEX, 0xAA).unwrap().expect("asked by name");
        assert_eq!((c.block, r.slice(c)), (0, Some(&b"coarse"[..])));
    }

    /// An entry no row names is not created, and neither is a copy in a block the archive's row does not name.
    #[test]
    fn an_entry_is_created_only_from_the_block_its_row_names() {
        let blocks = [
            (block(&[(0xAA, TEX, b"named")]), vec![row(0xAA, TEX, 0xFFFF)]),
            (block(&[(0xAA, TEX, b"other block"), (0xCC, TEX, b"no row")]), vec![]),
        ];
        let mut wads = vec![archive("named", &blocks)];
        let mut r = AssetRegistry::default();
        assert_eq!(r.make_resident(&mut wads, 0, 1).unwrap().refused, 2);
        assert_eq!(r.resolve(&mut wads, TEX, 0xCC), Ok(None));
        assert_eq!(r.resolve(&mut wads, TEX, 0xAA).unwrap().map(|c| c.block), Some(0));
    }

    /// Two rows of one key in one archive: the first in table order is the one the lookup answers.
    #[test]
    fn the_first_row_of_a_key_wins_within_an_archive() {
        let blocks = [
            (block(&[(0xAA, TEX, b"first")]), vec![row(0xAA, TEX, 0xFFFF)]),
            (block(&[(0xAA, TEX, b"second")]), vec![row(0xAA, TEX, 0xFFFF)]),
        ];
        let mut wads = vec![archive("duprow", &blocks)];
        let mut r = AssetRegistry::default();
        assert_eq!(r.make_resident(&mut wads, 0, 1).unwrap().refused, 1);
        assert_eq!(r.resolve(&mut wads, TEX, 0xAA).unwrap().map(|c| c.block), Some(0));
    }

    /// A row naming no `_P000` block answers -2: the by-name walk ends there with nothing (`0x874A80`), while the
    /// base's block, read for its own sake, still creates the asset (`0x874C70` goes on past the -2).
    #[test]
    fn a_row_with_no_p000_block_ends_the_by_name_walk() {
        let held = || [(block(&[(0xAA, TEX, b"base")]), vec![row(0xAA, TEX, 0xFFFF)])];
        // The one row's `_P000` word: `+0xA` of the first ASET row, whose offset the header holds at `0x34`.
        let no_p000 = |bytes: &mut [u8]| {
            let aset = u32::from_le_bytes(bytes[0x34..0x38].try_into().unwrap()) as usize;
            bytes[aset + 0xA..aset + 0xC].copy_from_slice(&0xFFFFu16.to_le_bytes());
        };
        let mut wads = vec![archive("hole_base", &held()), archive_edited("hole_patch", &held(), no_p000)];
        let mut r = AssetRegistry::default();
        assert_eq!(wad::key_lookup(&wads[1], [0xAA, TEX]), -2);
        assert_eq!(r.resolve(&mut wads, TEX, 0xAA), Ok(None));
        r.make_resident(&mut wads, 0, 0).unwrap();
        assert_eq!(bytes_of(&r, TEX, 0xAA), Some(&b"base"[..]));
    }

    #[test]
    fn unload_of_an_absent_block_is_inert() {
        let mut r = AssetRegistry::default();
        assert!(!r.unload_block(0, 99));
    }
}
