//! `AssetRegistry` — block residency + hash-keyed chunk registries, modelled on the retail engine.
//!
//! The retail engine does NOT resolve assets one-at-a-time. It streams **blocks**; a block going
//! resident registers *every* chunk it carries into global, hash-keyed open-addressing tables, and
//! objects then resolve a name hash against whatever is currently resident. That is why an asset's
//! dependencies live in *other* blocks (`oc_veh_helicopter_md500`'s model is in block 3350; its
//! textures `0x22101D86` / `0xFB385BF0` are in blocks 2976 / 2977) and still bind at runtime.
//!
//! Two rules recovered from the decomp, both load-bearing, and easy to get backwards:
//!
//! 1. **Registry insert is get-or-create — FIRST wins.** `FUN_004cc130` probes the pool and, on an
//!    occupied slot, returns the existing cell and creates nothing. A second block carrying the same
//!    chunk hash is *ignored*. (Verified live: the probe `FUN_008242b0` is `slot = key % size` with
//!    an 8-way unrolled linear scan; table base in `ESI`.)
//! 2. **The WAD overlay stack is a different layer, and it IS last-wins.** Which *block* to make
//!    resident for a hash is resolved by walking `base + vz-patch.wad + …` in reverse. Once a block
//!    is resident, its chunks register first-wins. The two compose exactly as retail does: a patch
//!    WAD's block is chosen first, so its chunks land in the registry before the base's.
//!
//! Divergence from retail, deliberate: retail never evicts registry entries and carries no owning-block
//! id, so a stale reference resolves to a null sentinel and is dereferenced unchecked (that is the
//! AV at `0x47AA5C`). We track the owning block, evict its chunks with it, and return `None`.
//!
//! See `docs/modernization/model_render_gate_spec.md` §2b.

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

    /// Register every chunk of an already-decompressed block. Split out from [`Self::make_resident`]
    /// so the first-wins and eviction rules are unit-testable without a real archive.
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
        if self.resident.contains_key(&(src, block)) {
            return Ok(ResidentReport { already_resident: true, ..Default::default() });
        }
        let spans = block_chunk_spans(&bytes).map_err(|e| format!("block {block} of wad {src}: {e}"))?;
        let (mut registered, mut shadowed) = (0usize, 0usize);
        for (e, span) in &spans {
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
        Ok(ResidentReport { already_resident: false, registered, shadowed, evicted })
    }

    /// Decompress `block` from `wads[src]` and register its chunks. No-op if already resident.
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
        self.register_block_bytes(src, block, Arc::new(dec))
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
    /// Resident → return the registered chunk. Not resident → find the owning block via the ASET
    /// table, walking the overlay stack in REVERSE so a patch WAD's row wins (retail's last-opened
    /// rule), make it resident, and look up again. Genuinely absent → `Ok(None)` (retail: null
    /// sentinel). A block an ASET row names that does not decompress is an error naming the archive
    /// and the block, never a reason to try a lower archive.
    ///
    /// Two passes over the stack: first considering only ASET rows whose `type_id` matches the
    /// wanted `type_hash`, then any row for the hash. A hash can own rows of several types
    /// (`0x9FCAE910` is both a type-19 model and a type-27 texture), and some containers are only
    /// reachable through a row of a different type — the untyped pass is what the old
    /// `extract_container_typed` did implicitly.
    pub fn resolve(
        &mut self,
        wads: &mut [Wad],
        type_hash: u32,
        name_hash: u32,
    ) -> Result<Option<ChunkRef>, String> {
        if let Some(c) = self.lookup(type_hash, name_hash) {
            return Ok(Some(c));
        }
        let type_id = mercs2_formats::types::type_id_for_type_hash(type_hash);
        for want in [type_id, None] {
            for src in (0..wads.len()).rev() {
                let Some(block) = aset_block(&wads[src], name_hash, want) else { continue };
                // A row naming no block: the per-archive lookup `FUN_00874E20` answers -2 and the walk
                // goes on down the stack.
                if block == 0xFFFF {
                    continue;
                }
                self.make_resident(wads, src, block).map_err(|e| {
                    format!(
                        "0x{type_hash:08X}/0x{name_hash:08X}: block {block} of {}: {e}",
                        wad::wad_path(&wads[src])
                    )
                })?;
                if let Some(c) = self.lookup(type_hash, name_hash) {
                    return Ok(Some(c));
                }
            }
            if type_id.is_none() {
                break; // the typed pass was already the untyped pass
            }
        }
        Ok(None)
    }

    /// Resolve a **singleton** asset class by `type_hash` alone, streaming its block in on demand.
    ///
    /// The name-keyed [`resolve`](Self::resolve) cannot reach `watermap`/`materialtable`: their ASET row
    /// names the resident group that holds them, not the chunk, so there is no name to ask for. Retail
    /// gets them for free — the resident block is always in memory and its entry table is walked by
    /// type. We reproduce that: find the blocks carrying an ASET row of this class's `type_id`
    /// ([`wad::aset_blocks_for_type_id`]), make them resident (which registers every chunk they carry,
    /// exactly as retail's block-streaming does), and take the one row of the wanted type.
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

/// The block owning `name_hash` in one archive. `want` restricts to rows of that `type_id`; `None`
/// accepts any row. Primary rows (`sub_entry == 0xFFFF`) win over sub-entry rows — 1,236 of the
/// 3,007 model hashes have no primary row at all and ride as sub-entries of another block.
fn aset_block(w: &Wad, name_hash: u32, want: Option<u32>) -> Option<u16> {
    let rows = wad::aset_types(w, name_hash);
    let matches = |t: u32| want.is_none_or(|w| w == t);
    rows.iter()
        .find(|(t, primary, _)| matches(*t) && *primary)
        .or_else(|| rows.iter().find(|(t, _, _)| matches(*t)))
        .map(|(_, _, b)| *b)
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

    #[test]
    fn unload_of_an_absent_block_is_inert() {
        let mut r = AssetRegistry::default();
        assert!(!r.unload_block(0, 99));
    }
}
