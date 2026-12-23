//! `AssetSource` — the engine's cohesive WAD asset layer: a base archive plus an ordered stack of
//! patch/overlay WADs, resolved last-writer-wins.
//!
//! This is the game's own patch mechanism (`data/vz-patch.wad`, the online-restore + DLC-port overlay)
//! made first-class: open `vz.wad`, then any overlays *on top*, and every resolver walks the stack in
//! REVERSE (last overlay first, base last) so a later archive's asset shadows an earlier one's — exactly
//! the retail "last-opened wins" rule. Promoted from the workshop's private `WadStack` so the game and
//! the workshop share one implementation instead of each opening `vz.wad` ad hoc.
//!
//! NOTE — two distinct "overlay" vocabularies, do not conflate: THIS overlay = patch-WAD *file* stacking
//! (whole archives layered on top). The `overlays` argument to `game_world::run_game_world` is a
//! DIFFERENT thing — `vz_state` *layers inside one wad*, loaded as dynamic layers by the streaming
//! world. `AssetSource` is the file-stacking one.

use crate::registry::{AssetRegistry, RegistryStats};
use crate::wad::{self, Wad};
use mercs2_formats::be_to_le::ecs::{is_compact, ComponentSchemas};
use mercs2_formats::texture::TextureData;

/// One canonical mount slot. The retail WAD manager (`FUN_004BE0A0`, `0x0149FDA0`) constructs
/// **seven** reader objects and mounts them in this fixed order; the mount state machine
/// `FUN_004BFAF0` dispatches one slot per state pair, and teardown closes them in exact reverse.
/// Because the readers always open as a group and claim array slots in order,
/// **slot index == mount order == resolution rank**
/// ([`docs/fixpack/wad_duplicate_inventory.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/fixpack/wad_duplicate_inventory.md) §B.1–B.3, evidence: `proven`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MountSlot {
    /// 0 — `Loading.wad`. Boot archive: the minimum needed to draw a loading screen.
    Loading,
    /// 1 — `loading-patch.wad`. ⚠ Ranks BELOW the level and language WADs despite its name, so they
    /// can override it (§B.3).
    LoadingPatch,
    /// 2 — `<level>.wad`, the basename from `[0x014A259C]`: **`shell.wad` OR `vz.wad`, never both**.
    /// One slot, one reader; the front-end path writes `"shell"` and the level path writes the level
    /// name, with a close-all → reopen-all cycle between them (§B.5). This is why 106 of the 112
    /// cross-WAD duplicates are the shell↔vz front-end kit: it is baked twice precisely because the
    /// two archives are never co-resident.
    Level,
    /// 3 — `<level>-patch.wad`. Where `vz-patch.wad` lands: immediately above its own base.
    LevelPatch,
    /// 4 — the config-gated extra WAD (full path from `[0x014A25DC]`). Absent in retail.
    Extra,
    /// 5 — the language WAD, opened as `%s\%s.wad` with the lowercase name `english`. Outranks the
    /// level WAD, which is exactly how the six localized main-menu textures shadow their base copies.
    Language,
    /// 6 — `english-patch.wad`. Top of the stack; beats everything.
    LanguagePatch,
}

/// The canonical mount order — index in this array IS the retail slot number (§B.2).
pub const MOUNT_ORDER: [MountSlot; 7] = [
    MountSlot::Loading,
    MountSlot::LoadingPatch,
    MountSlot::Level,
    MountSlot::LevelPatch,
    MountSlot::Extra,
    MountSlot::Language,
    MountSlot::LanguagePatch,
];

/// The engine's mounted WAD stack, in retail mount order. Resolution walks it **in reverse**
/// (highest mounted index first), so the last-mounted archive that owns a key wins — the
/// `RedVirtualDisk` reverse search read out of `FUN_00875E80`/`FUN_00876150` (§B.3, `proven`).
///
/// Absent archives are simply not mounted; the stack stays dense and ordered, matching the retail
/// slot-claim loop, which compacts into the first free array entry.
pub struct AssetSource {
    /// Mounted archives in MOUNT ORDER. Resolution walks this in reverse.
    wads: Vec<Wad>,
    labels: Vec<String>,
    /// Which canonical slot each mounted archive occupies. Parallel to `wads`.
    slots: Vec<MountSlot>,
    /// Index of [`MountSlot::Level`] within `wads` — what [`base`](Self::base) returns.
    ///
    /// ⚠ NOT 0. `Loading.wad` mounts below the level WAD, so the level is no longer the first
    /// element. Every `base()`/`base_mut()` caller means "the level archive" (terrain, world index,
    /// placements), and repointing them at `Loading.wad` would silently load an 8-block boot archive
    /// instead of the 11,370-block world.
    level: usize,
    /// The level WAD path — used to resolve sibling archives without a second ad-hoc open.
    base_path: String,
    /// The layouts compact containers inflate through, read from `vz.wad` at the first one.
    schemas: Option<ComponentSchemas>,
    /// [`Self::level_stack`], opened at its first call.
    level_view: Option<Wad>,
    /// Block residency + the global hash-keyed chunk registry — the retail asset layer. See
    /// `registry.rs`: the WAD stack above is last-wins *file* resolution, an entry of a block is created
    /// only from the archive that resolution names, and registry insert is first-wins.
    registry: AssetRegistry,
}

impl AssetSource {
    /// Mount the level WAD plus each extra overlay, in that order only — the pre-stack shape, kept for
    /// callers that genuinely want just one archive (tools, fixtures). **The game boot should use
    /// [`discover`](Self::discover)**, which mounts the full retail seven-slot stack.
    ///
    /// Fails, naming the archive, if the level WAD or any overlay named here does not open.
    pub fn open(base: &str, overlays: &[String]) -> Result<AssetSource, String> {
        let mut wads = vec![wad::open(base).map_err(|e| format!("level WAD {base}: {e}"))?];
        let mut labels = vec![base.to_string()];
        let mut slots = vec![MountSlot::Level];
        for o in overlays {
            let w = wad::open(o).map_err(|e| format!("overlay {o}: {e}"))?;
            println!("[asset] overlay: {o}");
            wads.push(w);
            labels.push(o.clone());
            slots.push(MountSlot::LevelPatch);
        }
        Ok(AssetSource {
            wads,
            labels,
            slots,
            level: 0,
            base_path: base.to_string(),
            schemas: None,
            level_view: None,
            registry: AssetRegistry::default(),
        })
    }

    /// Mount the **full retail WAD stack** around the level archive at `base`, in the canonical order
    /// of [`MOUNT_ORDER`] (`wad_duplicate_inventory.md` §B.2, `proven`):
    ///
    /// ```text
    /// 0  Loading.wad          3  <level>-patch.wad     6  english-patch.wad
    /// 1  loading-patch.wad    4  <extra>.wad
    /// 2  <level>.wad          5  english.wad
    /// ```
    ///
    /// Every sibling is resolved next to `base`, which is how retail builds them too — one directory,
    /// `%s\<name>.wad`. An absent sibling is not mounted, and a stack of one still boots; a sibling
    /// that is present but does not open fails the mount, naming its path. `extra_overlays` mount in
    /// the `Extra` slot (4), which is where retail's config-gated archive goes — above the level
    /// patch, below the language WAD; each one named must open.
    ///
    /// Note the resulting rank order means **`english.wad` beats
    /// `vz.wad`** — the reason the localized main-menu art is visible at all — and that
    /// `loading-patch.wad` is *below* both, despite its name.
    pub fn discover(base: &str, extra_overlays: &[String]) -> Result<AssetSource, String> {
        let mut wads = Vec::new();
        let mut labels = Vec::new();
        let mut slots = Vec::new();
        let mut level = 0usize;

        // Each entry: (slot, resolved path, required). Order here IS the mount order.
        let mut plan: Vec<(MountSlot, String)> = Vec::new();
        let push = |plan: &mut Vec<_>, slot, name: &str| {
            if let Some(p) = sibling_ci(base, name) {
                plan.push((slot, p));
            }
        };
        push(&mut plan, MountSlot::Loading, "Loading.wad");
        push(&mut plan, MountSlot::LoadingPatch, "loading-patch.wad");
        plan.push((MountSlot::Level, base.to_string()));
        push(&mut plan, MountSlot::LevelPatch, &patch_name_for(base));
        for e in extra_overlays {
            plan.push((MountSlot::Extra, e.clone()));
        }
        // The language slot is opened as the LOWERCASE `english`; the shipped file is `English.wad`.
        // Retail relies on Windows case-insensitivity here, which is a live portability trap on a
        // case-sensitive filesystem (Proton/Wine) — `sibling_ci` resolves it either way.
        push(&mut plan, MountSlot::Language, "english.wad");
        push(&mut plan, MountSlot::LanguagePatch, "english-patch.wad");

        for (slot, path) in plan {
            let w = wad::open(&path).map_err(|e| format!("{slot:?} WAD {path}: {e}"))?;
            if slot == MountSlot::Level {
                level = wads.len();
            }
            println!("[asset] mount {}: {slot:?} <- {path}", wads.len());
            wads.push(w);
            labels.push(path);
            slots.push(slot);
        }
        println!(
            "[asset] stack: {} archive(s), resolution is last-wins (top = {:?})",
            wads.len(),
            slots.last()
        );
        let registry = AssetRegistry::default();
        Ok(AssetSource { wads, labels, slots, level, base_path: base.to_string(), schemas: None, level_view: None, registry })
    }

    /// The canonical slot each mounted archive occupies, in mount order.
    pub fn slots(&self) -> &[MountSlot] {
        &self.slots
    }

    /// Index of the archive mounted in `slot`, if any.
    pub fn index_of(&self, slot: MountSlot) -> Option<usize> {
        self.slots.iter().position(|s| *s == slot)
    }

    /// The mounted archives' paths, in mount order.
    pub fn paths(&self) -> &[String] {
        &self.labels
    }

    /// The base WAD path (for sibling-archive resolution).
    pub fn base_path(&self) -> &str {
        &self.base_path
    }

    /// The **level** archive (`vz.wad`), read-only. This is slot 2, not index 0 — `Loading.wad` mounts
    /// beneath it.
    pub fn base(&self) -> &Wad {
        &self.wads[self.level]
    }

    /// The level archive, mutable — for level-only loader code (terrain, world index) that predates the
    /// stack and reads only `vz.wad`. Overlay-sensitive asset lookups must go through the `extract_*`
    /// resolvers instead so higher-ranked archives win.
    pub fn base_mut(&mut self) -> &mut Wad {
        let i = self.level;
        &mut self.wads[i]
    }

    /// Number of archives in the stack (base + overlays).
    pub fn len(&self) -> usize {
        self.wads.len()
    }

    pub fn is_empty(&self) -> bool {
        self.wads.is_empty()
    }

    /// Short provenance tag for source index `src` (base = "", overlays = "+<file stem>").
    pub fn tag(&self, src: usize) -> String {
        if src == 0 || src >= self.labels.len() {
            return String::new();
        }
        let stem = std::path::Path::new(&self.labels[src])
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("overlay");
        format!("+{stem}")
    }

    /// Resolve a chunk through the residency registry: `(type_hash, name_hash)` → bytes, streaming the
    /// owning block in on demand and registering *every* chunk it carries. Returns `Ok(None)` when the
    /// hash is in no open archive, and an error when the block that holds it does not decompress.
    ///
    /// This is the seam the retail engine actually has. Resolving one asset makes its whole block
    /// resident, so its block-mates are registered too and later lookups for them are free — which is
    /// how a model in block 3350 binds textures that live in blocks 2976/2977.
    pub fn resolve(&mut self, type_hash: u32, name_hash: u32) -> Result<Option<Vec<u8>>, String> {
        let AssetSource { wads, registry, .. } = self;
        let Some(c) = registry.resolve(wads, type_hash, name_hash)? else { return Ok(None) };
        registry
            .slice(c)
            .map(|b| Some(b.to_vec()))
            .ok_or_else(|| format!("0x{type_hash:08X}/0x{name_hash:08X}: registered, but block {} is not resident", c.block))
    }

    /// An ECS container (`worldentity`, a layer) in the named form its readers take. A compact one,
    /// as a console bake or the DLC stores it, inflates through the layouts of the game's `vz.wad`
    /// beside the level, whichever level is open.
    pub fn ecs_container(&mut self, type_hash: u32, name_hash: u32) -> Result<Option<Vec<u8>>, String> {
        let Some(c) = self.resolve(type_hash, name_hash)? else { return Ok(None) };
        if !is_compact(&c) {
            return Ok(Some(c));
        }
        if self.schemas.is_none() {
            let vz = sibling_ci(&self.base_path, "vz.wad")
                .ok_or_else(|| format!("no vz.wad beside {} to lay out its compact containers", self.base_path))?;
            self.schemas = Some(ComponentSchemas::from_vz_wad(std::path::Path::new(&vz))?);
        }
        self.schemas.as_ref().expect("set above").inflate(&c).map(Some)
    }

    /// The script resource named by `hash` (`{hash, 0x42498680}`) as the loader reads it
    /// (`0x59CF90`): its INFO name and inherit count, its DEPS and its LuaQ chunk, from the script the
    /// highest-ranked mounted archive holds, so a patch archive's copy is the one that runs. `None`
    /// when no mounted archive holds one.
    pub fn script(&mut self, hash: u32) -> Result<Option<mercs2_script::ScriptResource>, String> {
        let Some(container) = self.resolve(mercs2_formats::types::TYPE_HASH_SCRIPT, hash)? else {
            return Ok(None);
        };
        let info = mercs2_formats::scripts_block::container_info(&container).map_err(|e| format!("script 0x{hash:08X}: INFO: {e}"))?;
        let deps = mercs2_formats::scripts_block::container_deps(&container).map_err(|e| format!("script {}: DEPS: {e}", info.name))?;
        let layout = mercs2_formats::scripts_block::parse_container(&container).map_err(|e| format!("script {}: {e}", info.name))?;
        Ok(Some(mercs2_script::ScriptResource {
            name: info.name,
            deps,
            inherits: info.tail_u8,
            chunk: container[layout.luaq_off..layout.csum_off].to_vec(),
        }))
    }

    /// The block of every script of the mounted stack, as [`Self::script`] reads it: each script name once, with
    /// the `_P000` block of the archive that wins it ([`wad::stack_winner`]), as `(archive index, block)`. The names
    /// are listed archive by archive, last mounted first, an archive's primary rows before its sub-entry rows.
    pub fn script_blocks(&self) -> Result<Vec<(u32, mercs2_script::ScriptBlock)>, String> {
        let ty = mercs2_formats::types::TYPE_HASH_SCRIPT;
        let type_id = mercs2_formats::types::type_id_for_type_hash(ty).ok_or("the script type hash has no ASET type id")?;
        let stack = self.stack();
        let mut rows = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for w in stack.iter().rev() {
            for primary in [true, false] {
                for e in wad::aset_entries(w).iter().filter(|e| e.type_id == type_id && e.is_primary() == primary) {
                    if !seen.insert(e.asset_hash) {
                        continue;
                    }
                    if let Some(at) = wad::stack_winner(&stack, [e.asset_hash, ty]) {
                        rows.push((e.asset_hash, at));
                    }
                }
            }
        }
        Ok(rows)
    }

    /// The DEPS of every script the stack creates from `block` ([`wad::stack_creates`]), by name hash, as each
    /// container stores them (`0x59CF90`'s parse of the block).
    pub fn script_block_deps(&mut self, block: mercs2_script::ScriptBlock) -> Result<std::collections::HashMap<u32, Vec<u32>>, String> {
        let (src, index) = block;
        let w = self.wads.get_mut(src).ok_or_else(|| format!("no archive {src} in the mounted stack"))?;
        let path = wad::wad_path(w).to_string();
        let bytes = wad::decompress_block_index(w, index)?;
        let spans = mercs2_formats::ucfx::block_chunk_spans(&bytes).map_err(|e| format!("block {index} of {path}: {e}"))?;
        let mut out = std::collections::HashMap::new();
        let stack = self.stack();
        let created = |e: &mercs2_formats::ucfx::BlockTableEntry| {
            e.type_hash == mercs2_formats::types::TYPE_HASH_SCRIPT && wad::stack_creates(&stack, src, index, [e.name_hash, e.type_hash])
        };
        for (e, range) in spans.iter().filter(|(e, _)| created(e)) {
            let deps = mercs2_formats::scripts_block::container_deps(&bytes[range.clone()])
                .map_err(|m| format!("script 0x{:08X} in block {index} of {path}: DEPS: {m}", e.name_hash))?;
            out.entry(e.name_hash).or_insert(deps);
        }
        Ok(out)
    }

    /// Hold an asset at `priority` ([`AssetRegistry::request`]): `Ok(false)` when no open archive carries it.
    pub fn request_asset(&mut self, type_hash: u32, name_hash: u32, priority: usize) -> Result<bool, String> {
        let AssetSource { wads, registry, .. } = self;
        registry.request(wads, type_hash, name_hash, priority)
    }

    /// Drop one hold ([`AssetRegistry::release`]).
    pub fn release_asset(&mut self, type_hash: u32, name_hash: u32, priority: usize) -> Result<(), String> {
        self.registry.release(type_hash, name_hash, priority)
    }

    /// The outstanding holds of an asset by priority ([`AssetRegistry::held`]).
    pub fn held_asset(&self, type_hash: u32, name_hash: u32) -> [u32; crate::registry::ASSET_PRIORITIES] {
        self.registry.held(type_hash, name_hash)
    }

    /// Whether the asset's chunk is registered (its block resident). No I/O.
    pub fn asset_resident(&self, type_hash: u32, name_hash: u32) -> bool {
        self.registry.lookup(type_hash, name_hash).is_some()
    }

    /// Residency + registry counters (resident blocks, registered chunks, first-wins shadowed, evicted).
    pub fn registry_stats(&self) -> RegistryStats {
        self.registry.stats()
    }

    /// Model container by hash.
    pub fn extract_container(&mut self, hash: u32) -> Result<Vec<u8>, String> {
        self.resolve(wad::MODEL_TYPE_HASH, hash)?
            .ok_or_else(|| format!("0x{hash:08X}: no model chunk in any open wad"))
    }

    /// A typed CHDR-class container (terrainmesh / watermap / wavebank / sounddb) by hash.
    pub fn extract_container_typed(&mut self, hash: u32, chunk_type: u32) -> Result<Vec<u8>, String> {
        self.resolve(chunk_type, hash)?
            .ok_or_else(|| format!("0x{hash:08X}: no 0x{chunk_type:08X} chunk in any open wad"))
    }

    /// The container of a **singleton** asset class, found by `chunk_type` alone — `watermap`
    /// (`0x4D7D30C4`), `materialtable`, and the other ASET `type_id 0` classes.
    ///
    /// The port knows no name to ask [`extract_container_typed`](Self::extract_container_typed) for: a
    /// chunk's `name_hash` is an authored hash. Returns the chunk's `name_hash` alongside its bytes for
    /// logging/diagnostics; `Ok(None)` when no open archive carries the class.
    pub fn extract_singleton(&mut self, chunk_type: u32) -> Result<Option<(u32, Vec<u8>)>, String> {
        let AssetSource { wads, registry, .. } = self;
        let Some((name_hash, c)) = registry.resolve_singleton(wads, chunk_type)? else { return Ok(None) };
        registry
            .slice(c)
            .map(|b| Some((name_hash, b.to_vec())))
            .ok_or_else(|| format!("singleton 0x{chunk_type:08X}: registered, but block {} is not resident", c.block))
    }

    /// Resident-mip texture (fast path — model loads) by hash — last wins.
    ///
    /// NOT routed through the registry: a texture's mip chain is spread across the finer-LOD blocks of
    /// its own c3 cell subtree and must be *assembled*, not picked (see `wad::extract_texture_hires`).
    /// The registry's one-cell-per-hash rule is the right model for that — retail's pool holds a single
    /// cell per texture and mips accumulate into it — but assembling into a registry cell is the next
    /// step, not this one.
    pub fn extract_texture(&mut self, hash: u32) -> Result<TextureData, String> {
        let i = self.texture_owner(hash)?;
        wad::extract_texture(&mut self.wads[i], hash)
    }

    /// Full streamed (hi-res assembled) texture when available, resident otherwise — last wins.
    pub fn extract_texture_hires(&mut self, hash: u32) -> Result<TextureData, String> {
        let i = self.texture_owner(hash)?;
        wad::extract_texture_hires(&mut self.wads[i], hash)
    }

    /// The archive whose copy of texture `hash` counts ([`wad::stack_winner`]).
    fn texture_owner(&self, hash: u32) -> Result<usize, String> {
        wad::stack_winner(&self.stack(), [hash, mercs2_formats::types::TYPE_HASH_TEXTURE])
            .map(|(i, _)| i)
            .ok_or_else(|| format!("0x{hash:08X}: not in any open wad"))
    }

    /// The mounted archives, in mount order.
    fn stack(&self) -> Vec<&Wad> {
        self.wads.iter().collect()
    }

    /// The level archive with the archives mounted over it, as one [`Wad`]: what a loader that takes a `Wad` reads
    /// so that every asset it asks for is the copy that counts ([`wad::stack_winner`]). Block indices still name the
    /// level archive's blocks; a whole block read by index goes through [`wad::stack_block`]. Its
    /// [`wad::wad_path`] is the level's, as [`Self::base`]'s is; [`wad::stack_paths`] tells the two apart. The
    /// archives mounted beneath the level (`Loading.wad`, `loading-patch.wad`) are not in it.
    pub fn level_stack(&mut self) -> Result<&mut Wad, String> {
        let view = match self.level_view.take() {
            Some(view) => view,
            None => wad::open_stack(&self.labels[self.level..])?,
        };
        Ok(self.level_view.insert(view))
    }

    /// The real loading-screen plate from the sibling `shell.wad` (next to the base `vz.wad`). Folds the
    /// one-off `shell.wad` open into the asset layer instead of a scattered ad-hoc call.
    pub fn loading_plate(&self) -> Result<TextureData, String> {
        wad::shell_loading_plate(&self.base_path)
    }

    /// Load the static watermap singleton (type `0x4D7D30C4`) out of the resident block: resolve its
    /// UCFX container **by type**, pull the `watr` chunk body, and parse the height-field + wet mask.
    ///
    /// By type, not by name: `0x4D7D30C4` is `pandemic_hash_m2("watermap")` — the *type* hash. There is
    /// no asset named "watermap"; retail's watermap sits in `resident_P000_Q3` under an unrelated
    /// authored name hash, so [`extract_singleton`](Self::extract_singleton) finds it by its class.
    /// See `docs/watermap_format.md`. Relocated from
    /// `mercs2_game::world::load_watermap`.
    ///
    /// `Ok(None)` when no mounted WAD carries a watermap; an error when one is carried and does not
    /// read (its block does not decompress, it has no `watr` chunk, or the chunk does not parse).
    pub fn load_watermap(&mut self) -> Result<Option<crate::water_sim::Watermap>, String> {
        let ty = mercs2_formats::types::TYPE_HASH_WATERMAP;
        let Some((name_hash, container)) = self.extract_singleton(ty)? else {
            println!("[world] no watermap chunk (type 0x{ty:08X}) in any mounted WAD");
            return Ok(None);
        };
        let watr = mercs2_formats::ucfx::extract_chunk_body(&container, b"watr")
            .ok_or_else(|| format!("watermap 0x{name_hash:08X}: container carries no `watr` chunk"))?;
        let wm = crate::water_sim::Watermap::from_watr_bytes(&watr)
            .map_err(|e| format!("watermap 0x{name_hash:08X}: watr parse failed: {e:?}"))?;
        println!(
            "[world] watermap 0x{name_hash:08X}: {}x{} @ {} m ({} B watr), origin ({:.0}, {:.0})",
            wm.width(), wm.height(), wm.cell_size(), watr.len(), wm.origin_x, wm.origin_z
        );
        Ok(Some(wm))
    }

    /// Every `materialparam` (`0xDE982D61`) chunk of the mounted archives, each fed through
    /// [`MaterialParams::load_materialparam`](crate::combat::MaterialParams::load_materialparam), the
    /// exe's `FUN_0045F0C0` → `FUN_00631C90` dispatch on its `INFO` table type: type 1 loads the
    /// ModifierKey matrix, types 2–6 are held as unported tables.
    ///
    /// INFERRED: the exe runs that load as each block registers its chunks; here the blocks are the ones
    /// carrying an ASET row of the class's `type_id`, archives walked last-mounted first, each block's
    /// chunks in its entry-table order. Only a chunk the stack creates is loaded ([`wad::stack_creates`]), so a
    /// patch's table is the one of its name. A name met again in one block is passed over: the registration
    /// `FUN_004CC130` answers the entry it holds and runs no load (`0x004CC172`).
    pub fn load_material_params(&mut self) -> Result<crate::combat::MaterialParams, String> {
        let ty = mercs2_formats::types::TYPE_HASH_MATERIAL_PARAMS;
        let type_id = mercs2_formats::types::type_id_for_type_hash(ty)
            .ok_or_else(|| format!("materialparam 0x{ty:08X}: no ASET type_id is known for this type hash"))?;
        let mut params = crate::combat::MaterialParams::new();
        let mut seen = std::collections::HashSet::new();
        for src in (0..self.wads.len()).rev() {
            for block in wad::aset_blocks_for_type_id(&self.wads[src], type_id) {
                if block == 0xFFFF {
                    continue; // a row naming no block: `FUN_00874E20`'s -2
                }
                let dec = wad::decompress_block_index(&mut self.wads[src], block)
                    .map_err(|e| format!("materialparam: block {block} of {}: {e}", wad::wad_path(&self.wads[src])))?;
                let spans = mercs2_formats::ucfx::block_chunk_spans(&dec).map_err(|e| format!("materialparam: block {block}: {e}"))?;
                let stack = self.stack();
                for (e, span) in spans.into_iter().filter(|(e, _)| e.type_hash == ty) {
                    if !wad::stack_creates(&stack, src, block, [e.name_hash, ty]) || !seen.insert(e.name_hash) {
                        continue;
                    }
                    params.load_materialparam(&dec[span]).map_err(|err| format!("materialparam 0x{:08X}: {err}", e.name_hash))?;
                }
            }
        }
        Ok(params)
    }

    /// The tables a bullet's hit reads to pick its mark and puff (`FUN_0049718B` `0x497EE4`..`0x497F59`): the type-5
    /// `materialparam` decal matrix (A, a hit with damage), the type-6 one (B, a hit without) and the `decaltable` effect rows.
    pub fn load_impact_tables(&mut self) -> Result<crate::runtime::ImpactTables, String> {
        let params = self.load_material_params()?;
        let t5 = params.unported().iter().find(|t| t.table_type == 5).ok_or("the decal matrix (materialparam type 5) is not in the archives")?;
        let matrix = crate::decal::DecalMatrix::parse(t5.n_rows, t5.n_cols, t5.body())?;
        let t6 = params.unported().iter().find(|t| t.table_type == 6).ok_or("the second decal matrix (materialparam type 6) is not in the archives")?;
        let matrix_b = crate::decal::DecalMatrix::parse(t6.n_rows, t6.n_cols, t6.body())?;
        let t2 = params.unported().iter().find(|t| t.table_type == 2).ok_or("the effect table E (materialparam type 2) is not in the archives")?;
        let particles = crate::decal::table::ParticleMatrix::parse(t2.n_rows, t2.n_cols, t2.body())?;
        let t3 = params.unported().iter().find(|t| t.table_type == 3).ok_or("the material key table (materialparam type 3) is not in the archives")?;
        let sound = crate::decal::table::ParticleMatrix::parse(t3.n_rows, t3.n_cols, t3.body())?;
        let container = self
            .resolve(crate::decal::DECALTABLE_TYPE_HASH, 0x3061_69B7)?
            .ok_or("the decaltable (0x306169B7) is not in the archives")?;
        Ok(crate::runtime::ImpactTables { matrix, matrix_b, particles, sound, effects: crate::decal::EffectTable::parse(&container)? })
    }

    /// The weapon and ammo template records of the `worldentity` the stack resolves
    /// ([`crate::combat::WeaponTemplates::read`]): the rows the rounds' host answers ProjectilePhysics,
    /// ControllerVelocity and DamageKey from.
    pub fn load_weapon_templates(&mut self) -> Result<crate::combat::WeaponTemplates, String> {
        use mercs2_formats::worldentity::{WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH};
        let we = self.ecs_container(WORLDENTITY_TYPE_HASH, RETAIL_WORLDENTITY_NAME_HASH)?.ok_or("worldentity 0x50075B3B: in no open wad")?;
        crate::combat::WeaponTemplates::read(&WorldEntity::parse(&we).map_err(|e| format!("worldentity: {e}"))?)
    }
}

/// The virtual methods of a mounted archive reader that the mount stack's walkers call. The reader objects are the
/// seven the WAD manager constructor `0x4BE0A0` builds (each `0x5B4` bytes from `0x149FDB0`, initialised by `0x874D50`);
/// their vtable is `0xBEA8F8`, which overrides every slot of the base vtable `0xBEA8B0` that `0x874D30` sets
/// (`0xBEA8B0` slot 1 is `0x9EE286`, the C runtime's pure-virtual stub; its slot 9 is `0x874CF0`, `return 4`). Slots, by
/// their offset in the vtable: `+0x04` `0x874E20`, `+0x14` `0x8755B0`, `+0x18` `0x875530`, `+0x1C` `0x875620`, `+0x20`
/// `0x8756C0`, `+0x24` `0x8753C0`, `+0x2C` `0x8754A0`, `+0x30` `0x8755D0`, `+0x34` `0x8755F0`, `+0x40` `0x8753B0`.
///
/// A reader holds a per-block state nibble (bits 28-31 of the 12-byte block record at `[reader+0x44C]+4+block*12`) and a
/// 16-byte record per hash it carries (four 16-bit block indices at `+4..+0xB`, `0xFFFF` unused); a `key` is the
/// two-word hash pair the lookup is asked about.
pub trait MountReader {
    /// Slot 1 (`+0x04`, `0x874E20`): whether this reader carries `key`. `0` when it is not mounted, `1` when the hash's
    /// table row names a record, `0` again for a row answered `-1` in the per-thread cache, `-2` for any other negative
    /// row (the answer is cached per thread at `+0x58C`).
    fn lookup(&mut self, key: [u32; 2]) -> i32;
    /// Slot 5 (`+0x14`, `0x8755B0`): clear the state nibble of block record `block`.
    fn clear_block_state(&mut self, block: u32);
    /// Slot 6 (`+0x18`, `0x875530`): whether `key`'s record names `block` at the position `priority`, clamped up
    /// to the record's last used position (position 3 is the word at `+0xA`, `_P000`). The answer is a bool in `al`.
    fn block_matches(&mut self, key: [u32; 2], block: u32, priority: u32) -> u32;
    /// Slot 7 (`+0x1C`, `0x875620`): over the block indices of `key`'s record below `count`, a state nibble that is not
    /// zero becomes 4.
    fn raise_blocks(&mut self, key: [u32; 2], count: u32);
    /// Slot 8 (`+0x20`, `0x8756C0`): over the block indices of `key`'s record below `count`, state nibble 2 becomes 1.
    fn lower_blocks(&mut self, key: [u32; 2], count: u32);
    /// Slot 9 (`+0x24`, `0x8753C0`): `4` minus the number of block indices of `key`'s record, counted down from the
    /// fourth, that are in use before the first unused one.
    fn block_count(&mut self, key: [u32; 2]) -> u32;
    /// Slot 11 (`+0x2C`, `0x8754A0`): set the state nibble of the block `key`'s record names at position `count` (the
    /// position clamps up to the record's first used slot) to `state`.
    fn set_block_state(&mut self, key: [u32; 2], count: u32, state: u32);
    /// Slot 12 (`+0x30`, `0x8755D0`): the state nibble of block record `block`.
    fn block_state(&mut self, block: u32) -> u32;
    /// Slot 13 (`+0x34`, `0x8755F0`): set the state nibble of block record `block`.
    fn put_block_state(&mut self, block: u32, state: u32);
    /// Slot 16 (`+0x40`, `0x8753B0`): the reader's id (`[reader+0x59C]`).
    fn id(&mut self) -> u32;
}

/// What `0x874A30` answers when no reader carries the hash, and when a reader answers `-2`.
pub const MOUNT_NO_ANSWER: u32 = 4;

/// What `0x874B50` answers when no reader has the id.
pub const MOUNT_NO_READER: u32 = 0xFF;

/// `0x874A30` (`edi` = the mount manager at `[0x1175014]`, whose reader pointers sit at `+0` and whose count is `[+0x100]`;
/// `ebx` = `key`; `ret 4`): walk the readers last-mounted first and ask each one's lookup (slot 1). An answer of `-2`
/// stops the walk and the function answers [`MOUNT_NO_ANSWER`] (4); any other nonzero answer returns that reader's slot 9
/// ([`MountReader::block_count`]); `0` goes on to the next reader; no reader left answers 4.
///
/// The one caller, `0x8731F0`, stores the answer in bits 11-12 of the asset record's flags (`+0x16`,
/// `flags ^= (answer << 11 ^ flags) & 0x1800`; an answer of 4 lands as `0` there). The by-name request walks
/// `0x874A80` and `0x874990` stop on `-2` too; [`mount_blocks_match`] goes on past it in a reader above the one
/// that loaded the block.
pub fn mount_block_count(readers: &mut [&mut dyn MountReader], key: [u32; 2]) -> u32 {
    for r in readers.iter_mut().rev() {
        let answer = r.lookup(key);
        if answer == -2 {
            break;
        }
        if answer != 0 {
            return r.block_count(key);
        }
    }
    MOUNT_NO_ANSWER
}

/// `0x874AD0` (`edi` = the manager; stack `key`, `count`; `ret 8`): for every reader, last-mounted first, whose lookup
/// (slot 1) answers `1`, call its slot 11 ([`MountReader::set_block_state`]) with `key`, `count` and state `1`. The
/// first six bytes after the prologue (`mov esi,[edi+0x100]`, the reader count) are entered through the SecuROM slot
/// `0x245537C` (VM entry `0x24B9320`), which returns to `0x874AE1`; the walk then reads like its neighbours'.
pub fn mount_set_block_state(readers: &mut [&mut dyn MountReader], key: [u32; 2], count: u32) {
    for r in readers.iter_mut().rev() {
        if r.lookup(key) == 1 {
            r.set_block_state(key, count, 1);
        }
    }
}

/// `0x874B10` (`edi` = the manager; stack `id`, `block`; `ret 8`): for every reader, last-mounted first, whose id
/// (slot 16) is `id`, call slot 5 ([`MountReader::clear_block_state`]) with `block`.
pub fn mount_clear_block_state(readers: &mut [&mut dyn MountReader], id: u32, block: u32) {
    for r in readers.iter_mut().rev() {
        if r.id() == id {
            r.clear_block_state(block);
        }
    }
}

/// `0x874B50` (`edi` = the manager; stack `id`, `block`; `ret 8`): the first reader, last-mounted first, whose id
/// (slot 16) is `id` answers its slot 12 ([`MountReader::block_state`]) for `block`; no such reader answers
/// [`MOUNT_NO_READER`] (`0xFF`).
pub fn mount_block_state(readers: &mut [&mut dyn MountReader], id: u32, block: u32) -> u32 {
    for r in readers.iter_mut().rev() {
        if r.id() == id {
            return r.block_state(block);
        }
    }
    MOUNT_NO_READER
}

/// `0x874BA0` (`edi` = the manager; stack `id`, `block`, `state`; `ret 0xC`): the first reader, last-mounted first,
/// whose id (slot 16) is `id` gets slot 13 ([`MountReader::put_block_state`]) with `block` and `state`; the walk ends
/// there.
pub fn mount_put_block_state(readers: &mut [&mut dyn MountReader], id: u32, block: u32, state: u32) {
    for r in readers.iter_mut().rev() {
        if r.id() == id {
            r.put_block_state(block, state);
            return;
        }
    }
}

/// `0x874BF0` (`edi` = the manager; stack `key`, `count`; `ret 8`): the first reader, last-mounted first, whose lookup
/// (slot 1) answers exactly `1` gets slot 7 ([`MountReader::raise_blocks`]) with `key` and `count`; the walk ends there.
pub fn mount_raise_blocks(readers: &mut [&mut dyn MountReader], key: [u32; 2], count: u32) {
    for r in readers.iter_mut().rev() {
        if r.lookup(key) == 1 {
            r.raise_blocks(key, count);
            return;
        }
    }
}

/// `0x874C30` (`edi` = the manager; stack `key`, `count`; `ret 8`): as [`mount_raise_blocks`] with slot 8
/// ([`MountReader::lower_blocks`]).
pub fn mount_lower_blocks(readers: &mut [&mut dyn MountReader], key: [u32; 2], count: u32) {
    for r in readers.iter_mut().rev() {
        if r.lookup(key) == 1 {
            r.lower_blocks(key, count);
            return;
        }
    }
}

/// The walk the by-name requests share (`0x874A80`, `0x874990`): the readers last-mounted first, each asked its
/// lookup (slot 1) for `key`. `-2` ends it with no reader; the first other nonzero answer names that reader; `0`
/// goes on to the next. `None` when no reader is left.
pub fn mount_carrier<R: MountCatalog + ?Sized>(readers: &mut [&mut R], key: [u32; 2]) -> Option<usize> {
    for (at, r) in readers.iter_mut().enumerate().rev() {
        match r.carries(key) {
            -2 => return None,
            0 => {}
            _ => return Some(at),
        }
    }
    None
}

/// The two slots the by-name requests call on the reader [`mount_carrier`] names.
pub trait MountRequests: MountCatalog {
    /// Slot 10 (`+0x28`, `0x875420`): the state nibble of the block `key`'s record names at the position
    /// `priority`, clamped up to the record's last used position.
    fn key_block_state(&mut self, key: [u32; 2], priority: u32) -> u32;
    /// Slot 2 (`+0x08`, `0x875760`): queue the load of that block; answers its load node.
    fn queue_load(&mut self, key: [u32; 2], priority: u32) -> u32;
}

/// What `0x874A80` answers when no reader carries the key, or the walk meets a `-2`.
pub const MOUNT_NOT_CARRIED: u32 = 0xFF;

/// `0x874A80` (`edi` = the manager; stack `key`, `priority`; `ret 8`): the slot 10
/// ([`MountRequests::key_block_state`]) of the reader [`mount_carrier`] names, else [`MOUNT_NOT_CARRIED`].
pub fn mount_key_block_state<R: MountRequests + ?Sized>(readers: &mut [&mut R], key: [u32; 2], priority: u32) -> u32 {
    match mount_carrier(readers, key) {
        Some(at) => readers[at].key_block_state(key, priority),
        None => MOUNT_NOT_CARRIED,
    }
}

/// `0x874990` (as [`mount_key_block_state`], with slot 2): the load node [`MountRequests::queue_load`] answers for
/// the reader [`mount_carrier`] names, else `0`.
pub fn mount_queue_load<R: MountRequests + ?Sized>(readers: &mut [&mut R], key: [u32; 2], priority: u32) -> u32 {
    match mount_carrier(readers, key) {
        Some(at) => readers[at].queue_load(key, priority),
        None => 0,
    }
}

/// The three slots [`mount_blocks_match`] calls (16, 1 and 6): what a reader must answer to say whether an entry
/// of a block is created. Every [`MountReader`] has them.
pub trait MountCatalog {
    /// Slot 16 ([`MountReader::id`]).
    fn reader_id(&mut self) -> u32;
    /// Slot 1 ([`MountReader::lookup`]).
    fn carries(&mut self, key: [u32; 2]) -> i32;
    /// Slot 6 ([`MountReader::block_matches`]).
    fn names_block(&mut self, key: [u32; 2], block: u32, priority: u32) -> u32;
}

impl<R: MountReader + ?Sized> MountCatalog for R {
    fn reader_id(&mut self) -> u32 {
        self.id()
    }
    fn carries(&mut self, key: [u32; 2]) -> i32 {
        self.lookup(key)
    }
    fn names_block(&mut self, key: [u32; 2], block: u32, priority: u32) -> u32 {
        self.block_matches(key, block, priority)
    }
}

/// `0x874C70` (`edi` = the manager; stack `key`, `id`, `block`, `priority`; `ret 0x10`; `eax_in` is the caller's `eax`):
/// for each reader, last-mounted first, ask its id (slot 16) and then its lookup (slot 1) for `key`. The first reader
/// whose lookup answers `1` ends the walk: when its id is `id` the answer is its slot 6
/// ([`MountReader::block_matches`]) with `key`, `block` and `priority`, otherwise false. A reader whose id is `id` but
/// whose lookup did not answer `1` also ends the walk, false. False leaves `al` zero and bits 8-31 of `eax` as the last
/// lookup answer (`eax_in` when no reader was asked).
///
/// `0x875D80` (`0x875DE1`) asks it of every entry of a block it has read, with the `[name_hash, type_hash]` of the
/// entry and the reader id (`+0x3C`), block (`+0x58`) and priority (`+0x5A`) of the load node, and creates the asset
/// only when it answers true. The port's [`AssetRegistry`](crate::registry::AssetRegistry) filters what it registers
/// with it, and every other reader of one asset ([`wad::stack_creates`]).
pub fn mount_blocks_match<R: MountCatalog + ?Sized>(
    readers: &mut [&mut R],
    eax_in: u32,
    key: [u32; 2],
    id: u32,
    block: u32,
    priority: u32,
) -> u32 {
    let mut eax = eax_in;
    for r in readers.iter_mut().rev() {
        let id_matches = r.reader_id() == id;
        let answer = r.carries(key);
        eax = answer as u32;
        if answer == 1 {
            if id_matches {
                return r.names_block(key, block, priority);
            }
            break;
        }
        if id_matches {
            break;
        }
    }
    eax & 0xFFFF_FF00
}

/// The standard patch-WAD path for a base: `vz-patch.wad` alongside `vz.wad`. Kept separate so the
/// discovery contract is unit-testable without a real archive on disk.
#[cfg(test)]
fn patch_sibling(base: &str) -> std::path::PathBuf {
    std::path::Path::new(base).with_file_name(patch_name_for(base))
}

/// `<level>-patch.wad` for a level WAD path — retail builds it from the same basename that opened the
/// level (`%s\%s-patch.wad`, name from `[0x014A259C]`), so a `shell.wad` mount looks for
/// `shell-patch.wad`, not `vz-patch.wad`.
fn patch_name_for(base: &str) -> String {
    let stem = std::path::Path::new(base)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("vz");
    format!("{stem}-patch.wad")
}

/// The level archive at `base` with the archives retail mounts over it (slots 3 to 6, [`MOUNT_ORDER`]), for
/// the streaming world's reads: a layer, terrain mesh, model or texture a level patch carries is the one the
/// world gets. The slots are [`AssetSource::discover`]'s; `Loading.wad`, beneath the level, is not among them.
pub fn open_level_stack(base: &str) -> Result<Wad, String> {
    let mut paths = vec![base.to_string()];
    paths.extend([patch_name_for(base).as_str(), "english.wad", "english-patch.wad"].into_iter().filter_map(|n| sibling_ci(base, n)));
    wad::open_stack(&paths)
}

/// The archives a play level has mounted ([`AssetSource::discover`]'s plan), the last mounted first: the
/// stack the in-play Flash movies read (the level's own patch holds the level's movies).
pub fn play_stack_paths(base: &str) -> Vec<String> {
    let mut paths: Vec<String> = ["Loading.wad", "loading-patch.wad"].iter().filter_map(|n| sibling_ci(base, n)).collect();
    paths.push(base.to_string());
    paths.extend([patch_name_for(base).as_str(), "english.wad", "english-patch.wad"].into_iter().filter_map(|n| sibling_ci(base, n)));
    paths.reverse();
    paths
}

/// Resolve `name` as a sibling of `base`, **case-insensitively**, returning `None` if absent.
///
/// Retail opens the language slot as lowercase `english.wad` and the boot slot as `loading.wad`, while
/// the shipped files are `English.wad` and `Loading.wad`. On Windows that works by accident of
/// case-insensitive filesystem matching; on a case-sensitive one (Proton/Wine with a case-sensitive
/// prefix, or Linux) the exact-name open silently fails and the archive is never mounted — losing the
/// localized art with no error. Matching on a lowercased comparison reproduces the Windows behaviour
/// everywhere. Called out explicitly in `wad_duplicate_inventory.md` §B.2.
/// The WAD of level `level` next to `base`: retail's level slot opens `<data>\<level>.wad`
/// (`%s\<name>.wad`). A level whose archive is not there is an error naming the file.
pub fn level_wad(base: &str, level: &str) -> Result<String, String> {
    if level.is_empty() || level.contains(['/', '\\']) {
        return Err(format!("level name {level:?} is not a file name"));
    }
    let name = format!("{level}.wad");
    sibling_ci(base, &name).ok_or_else(|| format!("level {level:?}: {name} is not next to {base}"))
}

fn sibling_ci(base: &str, name: &str) -> Option<String> {
    let dir = std::path::Path::new(base).parent()?;
    let exact = dir.join(name);
    if exact.exists() {
        return Some(exact.to_string_lossy().into_owned());
    }
    let want = name.to_ascii_lowercase();
    std::fs::read_dir(dir).ok()?.flatten().find_map(|e| {
        let p = e.path();
        let f = p.file_name()?.to_str()?;
        (f.to_ascii_lowercase() == want).then(|| p.to_string_lossy().into_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a stack shell with only labels populated — enough to exercise the pure provenance/ordering
    /// logic without opening real WADs (which the ignored integration probes cover).
    fn labeled(labels: &[&str]) -> AssetSource {
        AssetSource {
            wads: Vec::new(),
            slots: vec![MountSlot::Level; labels.len()],
            level: 0,
            labels: labels.iter().map(|s| s.to_string()).collect(),
            base_path: labels.first().copied().unwrap_or_default().to_string(),
            schemas: None,
            level_view: None,
            registry: AssetRegistry::default(),
        }
    }

    /// A script a patch overrides is the patch block's: the base block neither lists it nor gives its DEPS.
    #[test]
    fn a_block_gives_the_deps_of_the_scripts_it_is_the_winner_for() {
        use crate::registry::tests::{archive, block, row};
        use mercs2_formats::script_meta::{Dep, ScriptMeta};
        use mercs2_formats::types::TYPE_HASH_SCRIPT as SCRIPT;
        let script = |dep: u32| {
            let deps = vec![Dep { name: String::new(), hash: dep, inherit: false }];
            mercs2_formats::scripts_block::build_container(&ScriptMeta { name: "s".into(), globals: 0, inherits: 0, deps }, b"")
        };
        let (old, kept, new) = (script(0x10), script(0x20), script(0x30));
        let base = (block(&[(0xAA, SCRIPT, &old), (0xBB, SCRIPT, &kept)]), vec![row(0xAA, SCRIPT, 0xFFFF), row(0xBB, SCRIPT, 0xFFFF)]);
        let patch = (block(&[(0xAA, SCRIPT, &new)]), vec![row(0xAA, SCRIPT, 0xFFFF)]);
        let mut a = labeled(&["base", "patch"]);
        a.wads = vec![archive("deps_base", &[base]), archive("deps_patch", &[patch])];
        assert_eq!(a.script_blocks().unwrap(), [(0xAA, (1, 0)), (0xBB, (0, 0))]);
        assert_eq!(a.script_block_deps((0, 0)).unwrap(), [(0xBB, vec![0x20])].into());
        assert_eq!(a.script_block_deps((1, 0)).unwrap(), [(0xAA, vec![0x30])].into());
    }

    #[test]
    fn base_has_no_tag_overlays_are_stemmed() {
        let a = labeled(&["data/vz.wad", "data/vz-patch.wad", "mods/foo.wad"]);
        assert_eq!(a.tag(0), ""); // base carries no provenance marker
        assert_eq!(a.tag(1), "+vz-patch"); // overlay tagged by file stem
        assert_eq!(a.tag(2), "+foo");
        assert_eq!(a.tag(99), ""); // out of range is inert, never panics
    }

    #[test]
    fn discover_looks_for_vz_patch_next_to_the_base() {
        // The patch drop is resolved as a sibling of the base wad, whatever the base directory is.
        assert!(patch_sibling("C:/game/data/vz.wad").ends_with("vz-patch.wad"));
        assert_eq!(
            patch_sibling("C:/game/data/vz.wad").parent(),
            std::path::Path::new("C:/game/data/vz.wad").parent()
        );
    }

    /// The patch name follows the basename that opened the slot, so a `shell.wad` mount looks for
    /// `shell-patch.wad` — retail builds both from the same `[0x014A259C]` string.
    #[test]
    fn patch_name_follows_the_level_basename() {
        assert_eq!(patch_name_for("data/vz.wad"), "vz-patch.wad");
        assert_eq!(patch_name_for("data/shell.wad"), "shell-patch.wad");
    }

    /// `MOUNT_ORDER` is the retail slot order, and rank is positional: anything later in the array
    /// outranks anything earlier, because resolution walks the mounted stack backwards.
    #[test]
    fn mount_order_matches_the_retail_slots() {
        assert_eq!(MOUNT_ORDER.len(), 7, "the WAD manager constructs exactly seven readers");
        assert_eq!(MOUNT_ORDER[0], MountSlot::Loading);
        assert_eq!(MOUNT_ORDER[2], MountSlot::Level);
        assert_eq!(MOUNT_ORDER[5], MountSlot::Language);
        let rank = |s: MountSlot| MOUNT_ORDER.iter().position(|x| *x == s).unwrap();
        // The two consequences §B.3 calls out explicitly, as assertions.
        assert!(rank(MountSlot::Language) > rank(MountSlot::Level), "English.wad beats the level WAD");
        assert!(
            rank(MountSlot::LoadingPatch) < rank(MountSlot::Level),
            "loading-patch.wad ranks BELOW the level WAD, despite its name"
        );
        assert!(rank(MountSlot::LevelPatch) == rank(MountSlot::Level) + 1, "a patch sits directly above its base");
    }

    /// Case-insensitive sibling resolution: retail opens lowercase `english.wad`/`loading.wad` while the
    /// shipped files are `English.wad`/`Loading.wad`. Without this, a case-sensitive filesystem mounts
    /// neither and silently loses the localized art.
    #[test]
    fn sibling_resolves_regardless_of_case() {
        let dir = std::env::temp_dir().join(format!("mercs2_asset_ci_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let base = dir.join("vz.wad");
        std::fs::write(&base, b"x").unwrap();
        std::fs::write(dir.join("English.wad"), b"x").unwrap();
        let base = base.to_string_lossy().into_owned();

        // Asked for lowercase, shipped as capitalized — must still resolve.
        assert!(sibling_ci(&base, "english.wad").is_some(), "english.wad must find English.wad");
        assert!(sibling_ci(&base, "English.wad").is_some(), "exact match still works");
        assert!(sibling_ci(&base, "nope.wad").is_none(), "a genuinely absent archive stays absent");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The level slot opens `<level>.wad` next to the base; a level with no archive, or a name that is
    /// not a file name, is an error naming it.
    #[test]
    fn level_wad_is_the_sibling_named_for_the_level() {
        let dir = std::env::temp_dir().join(format!("mercs2_asset_level_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let base = dir.join("vz.wad");
        std::fs::write(&base, b"x").unwrap();
        std::fs::write(dir.join("DLC01.wad"), b"x").unwrap();
        let base = base.to_string_lossy().into_owned();

        // A case-insensitive filesystem answers with the asked spelling, a case-sensitive one with the shipped.
        assert!(level_wad(&base, "dlc01").unwrap().eq_ignore_ascii_case(&dir.join("DLC01.wad").to_string_lossy()));
        assert_eq!(level_wad(&base, "vz").unwrap(), base);
        assert!(level_wad(&base, "nope").unwrap_err().contains("nope.wad"));
        assert!(level_wad(&base, "../vz").is_err());
        assert!(level_wad(&base, "").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Game-gated: built by the `retail` feature, these read the retail `vz.wad` named by the repo-root
    /// `.mercs2-local.toml` and fail when it is absent.
    #[cfg(feature = "retail")]
    mod retail {
        use super::*;

        /// Integration: the bank requests the scripts make are answered from the mounted stack
        /// (`GameScriptHost::serve_sound_banks`). A soundbank request brings its sounddb, so a cue the
        /// catalog routes resolves through sounddb → soundbank cue → group → wavebank and plays; the
        /// localized VO banks come from `English.wad` under their `.english` names; a name no archive
        /// holds stays loading and is released, callback fired, once 20 s have passed.
        #[test]
        fn bank_requests_are_answered_from_the_mounted_stack() {
            use crate::audio::banks::BankKind;
            use crate::script_host::GameScriptHost;
            use mercs2_script::EngineHost;
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut host = GameScriptHost::new("vz");
            host.attach_sound_assets(std::rc::Rc::new(std::cell::RefCell::new(AssetSource::discover(&path, &[]).expect("mount the stack"))));
            let requests = [
                ("ui_hud", false, 1),
                ("ui_hud", true, 2),
                ("vo_fiona.english", false, 3),
                ("vo_stream.english", true, 4),
                ("no_such_bank", false, 5),
            ];
            for (name, wave, cb) in requests {
                assert!(host.sound_bank_op_with_callback(name, wave, true, cb), "{name} accepted");
            }
            host.serve_sound_banks().expect("the tables parse");
            let audio = host.audio();
            assert_eq!(audio.borrow_mut().banks.drain_callbacks(), vec![1, 2, 3, 4]);
            assert_eq!(audio.borrow().banks.pending(), vec![("no_such_bank".to_string(), BankKind::Sound)]);

            let ui = mercs2_formats::hash::pandemic_hash_m2("ui_PDA_Open_01_st");
            audio.borrow_mut().cue_sound(ui, None).expect("ui_PDA_Open_01_st starts");
            for _ in 0..8 {
                audio.borrow_mut().tick(0.02);
            }
            assert!(crate::audio::mixer::rms_i16(&audio.borrow_mut().render(4096)) > 0.0, "ui_PDA_Open_01_st is audible");

            // The boot's VO line routes through vo_Fiona's sounddb to the streamed vo_stream wave.
            let fiona = mercs2_formats::hash::pandemic_hash_m2("Fiona-In-Mission-Contract-Vz01-146");
            let entry = *audio.borrow().sounddb.find_cue(fiona).expect("vo_Fiona routes the line");
            assert_eq!((entry.bank_hash, entry.cue_index), (mercs2_formats::hash::pandemic_hash_m2("vo_fiona"), 723));

            for _ in 0..160 {
                audio.borrow_mut().tick(0.125);
            }
            assert_eq!(audio.borrow_mut().banks.drain_callbacks(), vec![5], "released after 20 s");
            assert!(audio.borrow().banks.pending().is_empty());
        }

        /// The opening mission's music, from the scripts' calls to the mix: the boot loads the `music` banks
        /// and the two music tables and declares the misc state (`mrxsoundbanks.lua:113`, `mrxmusic.lua:355`),
        /// then `GetToBeach` turns dynamic music off and plays `mu_nomission_water_threat_01`
        /// (`vzacon001.lua:250`, `mrxmusic.lua:478`). Nothing else plays, so the render is the track alone;
        /// without the last call it is silent.
        #[test]
        fn the_opening_missions_music_plays_from_its_script_calls() {
            use crate::script_host::GameScriptHost;
            use mercs2_audio::stream::AUDIO_DIR;
            use mercs2_script::{EngineHost, ScriptHost};
            use std::path::Path;
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let install = Path::new(&path).parent().and_then(Path::parent).expect("the install folder").to_path_buf();
            let cue = mercs2_formats::hash::pandemic_hash_m2("mu_nomission_water_threat_01");
            let play = |asked: bool| -> Vec<f64> {
                let mut game = GameScriptHost::new("vz");
                game.attach_sound_assets(std::rc::Rc::new(std::cell::RefCell::new(AssetSource::discover(&path, &[]).expect("mount the stack"))));
                assert!(game.sound_bank_op_with_callback("music", false, true, 1), "music sound bank accepted");
                assert!(game.sound_bank_op_with_callback("music", true, true, 2), "music wave bank accepted");
                let audio = game.audio();
                audio.borrow_mut().set_game_dir(install.clone());
                audio.borrow_mut().open_stream_file(&format!("{AUDIO_DIR}\\music.pws"), "music.pws").expect("the music stream opens");
                let host = std::rc::Rc::new(std::cell::RefCell::new(game));
                let sh = ScriptHost::bare().expect("the Lua host");
                sh.register_engine(host.clone()).expect("the engine binds");
                sh.exec(
                    r#"
                    Pg.LoadAsset("MusicMarkers", "musicmarkers")
                    Pg.LoadAsset("MusicTransitions", "musictransitions")
                    Sound.AddFactionMusic("pmc")
                    Sound.AddMusicState("misc_1", 0, -1, 0, 0, 4)
                    Sound.AddMusicState("silence", 0, -1, 0, 0, 4)
                    Sound.SetDynamicMusic(false)
                    Sound.ClearMusicCues("misc_1")
                    Sound.BindMusicCue("mu_nomission_water_threat_01", "misc_1")
                    "#,
                    "@boot",
                )
                .expect("the boot's calls run");
                host.borrow_mut().serve_sound_banks().expect("the tables parse");
                assert!(audio.borrow().music.decks().enabled(), "both tables are in memory");
                if asked {
                    sh.exec(r#"Sound.TransitionMusic("misc_1")"#, "@mission").expect("TransitionMusic runs");
                }
                let rms = (0..180)
                    .map(|_| {
                        host.borrow().update_sound_emitters(1.0 / 60.0);
                        audio.borrow_mut().tick(1.0 / 60.0);
                        let frame = audio.borrow_mut().render(735);
                        f64::from(crate::audio::mixer::rms_i16(&frame))
                    })
                    .collect();
                assert_eq!(audio.borrow().music.decks().current_cue(), if asked { cue } else { 0 });
                rms
            };
            let heard = play(true);
            let (early, late) = (heard[..30].iter().sum::<f64>(), heard[150..].iter().sum::<f64>());
            println!("[music-test] 0x{cue:08X}: rms sum {early:.1} in the first half second, {late:.1} in the last");
            assert!(late > 0.0, "the track is audible once faded in");
            assert!(play(false).iter().all(|r| *r == 0.0), "nothing sounds unasked");
        }

        /// `VO.Cue` from Lua plays the retail line's wave and calls its callback once the line has played
        /// to its end, with the callback's argument table ahead of the state (`gurpodium.lua`'s
        /// `CueFinished(uGuid)` and `mrxvosequence.lua`'s `_NextStage(sVoState)`). The line is stage 1
        /// of a mission VO sequence (`Fiona-In-Mission-Contract-Vz01-146`); the boot's `vo_fiona` and
        /// `vo_stream` banks and its stream file are loaded as the boot loads them. The FNV-1a hash the
        /// port used before names no cue.
        #[test]
        fn vo_cue_plays_the_retail_line_and_calls_back_when_it_ends() {
            use crate::script_host::GameScriptHost;
            use mercs2_audio::stream::AUDIO_DIR;
            use mercs2_script::{EngineHost, ScriptHost};
            use std::path::Path;
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut game = GameScriptHost::new("vz");
            game.attach_sound_assets(std::rc::Rc::new(std::cell::RefCell::new(AssetSource::discover(&path, &[]).expect("mount the stack"))));
            assert!(game.sound_bank_op_with_callback("vo_fiona.english", false, true, 1), "vo_fiona.english accepted");
            assert!(game.sound_bank_op_with_callback("vo_stream.english", true, true, 2), "vo_stream.english accepted");
            game.serve_sound_banks().expect("the tables parse");
            let install = Path::new(&path).parent().and_then(Path::parent).expect("the install folder").to_path_buf();
            let audio = game.audio();
            audio.borrow_mut().set_game_dir(install);
            audio.borrow_mut().open_stream_file(&format!("{AUDIO_DIR}\\vo_stream.english.pws"), "vo_stream.pws").expect("the boot's VO stream opens");

            let fiona = mercs2_formats::hash::pandemic_hash_m2("Fiona-In-Mission-Contract-Vz01-146");
            assert!(audio.borrow().sounddb.find_cue(fiona).is_some(), "vo_Fiona routes the line");
            let fnv = {
                let mut h: u32 = 0x811c_9dc5;
                for b in "Fiona-In-Mission-Contract-Vz01-146".as_bytes() {
                    h ^= u32::from(*b);
                    h = h.wrapping_mul(0x0100_0193);
                }
                h
            };
            assert!(audio.borrow().sounddb.find_cue(fnv).is_none(), "the FNV-1a hash names no cue");

            let host = std::rc::Rc::new(std::cell::RefCell::new(game));
            let sh = ScriptHost::bare().expect("the Lua host");
            sh.register_engine(host.clone()).expect("the engine binds");
            sh.exec(
                r#"VO_state = nil; VO_arg = nil; VO_ok = VO.Cue(1, "Fiona-In-Mission-Contract-Vz01-146", function(a, s) VO_state = s; VO_arg = a end, {"ctx"}, 2, false)"#,
                "@vo",
            )
            .expect("VO.Cue runs");
            assert!(sh.eval::<bool>("return VO_ok").expect("VO.Cue returns a boolean"), "VO.Cue accepts the line");
            assert!(audio.borrow().vo_is_active(), "the line is the active VO line");

            // Advance the frame loop: audio ticks, then the script pump. The callback must stay silent
            // while the wave plays, and must fire once the line has played to its end.
            let shared: mercs2_script::SharedHost = host.clone();
            let mut audible_ticks = 0usize;
            let mut ticks = 0usize;
            loop {
                let state: Option<String> = sh.eval("return VO_state").expect("VO_state reads");
                if let Some(state) = state {
                    assert_eq!(state, "complete", "the line played to its end");
                    break;
                }
                assert!(ticks < 60 * 60, "the line did not end within 60 s");
                audio.borrow_mut().tick(1.0 / 60.0);
                audible_ticks += usize::from(crate::audio::mixer::rms_i16(&audio.borrow_mut().render(735)) > 0.0);
                sh.pump_callbacks(&shared, 1.0 / 60.0).expect("the callback pump");
                ticks += 1;
            }
            println!("[vo-test] Fiona-In-Mission-Contract-Vz01-146: audible for {audible_ticks} ticks; callback fired after {ticks} ticks");
            assert!(audible_ticks >= 60, "the wave was audible for {audible_ticks} ticks");
            assert!(ticks >= audible_ticks, "the callback fired after the wave");
            assert_eq!(sh.eval::<String>("return VO_arg").expect("the argument reads"), "ctx", "the callback's args come first");
            assert!(!audio.borrow().vo_is_active(), "the ended line is no longer the active line");

            // VO.Cancel addresses the same cue hash: the cancelled line's callback runs inside the call.
            sh.exec(
                r#"VO_state = nil; VO_ok = VO.Cue(1, "Fiona-In-Mission-Contract-Vz01-146", function(s) VO_state = s end, {}, 2, false); VO.Cancel(1, "Fiona-In-Mission-Contract-Vz01-146")"#,
                "@vo",
            )
            .expect("VO.Cue then VO.Cancel run");
            assert_eq!(sh.eval::<String>("return VO_state").expect("VO_state reads"), "cancel", "Cancel ends the line as cancelled, at once");
            assert!(!audio.borrow().vo_is_active(), "Cancel removed the line");
        }

        /// `Sound.GetAudioDir` returns the exe's `.\Data\Audios`, and the boot's three
        /// `Sound.OpenStreamFile(GetAudioDir() .. "\" .. file, alias)` calls open the install's `.pws`
        /// files in the stream table (`mrxsoundbanks.lua:89-108`, `0x035F0000`); the same call again
        /// makes no second entry, `CloseStreamFile` by alias frees one.
        #[test]
        fn the_boots_stream_files_open_from_the_game_folder() {
            use mercs2_script::EngineHost;
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut host = crate::script_host::GameScriptHost::new("vz");
            host.attach_sound_assets(std::rc::Rc::new(std::cell::RefCell::new(AssetSource::discover(&path, &[]).expect("mount the stack"))));
            let dir = host.sound_audio_dir();
            assert_eq!(dir, ".\\Data\\Audios");
            let audio = host.audio();
            for (file, alias) in [("vo_stream.english.pws", "vo_stream.pws"), ("music.pws", "music.pws"), ("ambience.pws", "ambience.pws")] {
                host.sound_open_stream_file(&format!("{dir}\\{file}"), alias);
            }
            assert_eq!(audio.borrow().open_stream_count(), 3);
            host.sound_open_stream_file(&format!("{dir}\\music.pws"), "music.pws");
            assert_eq!(audio.borrow().open_stream_count(), 3, "the same path and alias is the same entry");
            host.sound_close_stream_file("music.pws");
            assert_eq!(audio.borrow().open_stream_count(), 2);
        }

        /// A stream file the install does not hold stops the game, naming the file and the alias.
        #[test]
        #[should_panic(expected = "vo_stream.french.pws\" (alias \"vo_stream.pws\")")]
        fn a_missing_stream_file_stops_the_game() {
            use mercs2_script::EngineHost;
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut host = crate::script_host::GameScriptHost::new("vz");
            host.attach_sound_assets(std::rc::Rc::new(std::cell::RefCell::new(AssetSource::discover(&path, &[]).expect("mount the stack"))));
            host.sound_open_stream_file(".\\Data\\Audios\\vo_stream.french.pws", "vo_stream.pws");
        }

        /// The music system the boot Lua builds equals the one in the new-game capture
        /// (`20261103_new-game-first-mission-start.dmp`, `M = [soundsys+0x48]` = `0x205D5C40`): the
        /// region names (`+0xD894`, count `+0xD8C4`) and, per region, every state's name hash, `p1`..`p6`,
        /// and transitions `{to, a, c, b}`, bound cue count and the two action thresholds
        /// (`tests/music_regions/new_game.tsv`, bits as stored). The capture's current region (1) and
        /// faction lock come from `EnterContractMusic` at mission start, after this boot.
        #[test]
        fn the_boot_lua_builds_the_captures_music_regions() {
            use crate::script_host::{level_script_host, GameScriptHost};
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let host = std::rc::Rc::new(std::cell::RefCell::new(GameScriptHost::new("vz")));
            let sh = level_script_host(host.clone(), AssetSource::discover(&path, &[]).expect("mount the stack"))
                .unwrap_or_else(|e| panic!("{e}"));
            sh.load_module("MrxSoundBootstrap").unwrap_or_else(|e| panic!("MrxSoundBootstrap.Init: {e:?}"));
            let audio = host.borrow().audio();
            let eng = audio.borrow();

            let table = include_str!("../tests/music_regions/new_game.tsv");
            let mut lines = table.lines();
            let names: Vec<u32> = lines
                .next()
                .and_then(|l| l.strip_prefix("# names "))
                .expect("names line")
                .split(',')
                .map(|h| u32::from_str_radix(h, 16).expect("hash"))
                .collect();
            assert_eq!(eng.music.region_names(), &names[..], "the regions AddFactionMusic added, in order");

            let mut compared = 0;
            let mut cue_differences: Vec<(usize, usize, usize, usize)> = Vec::new();
            for line in lines.filter(|l| !l.starts_with('#')) {
                let f: Vec<&str> = line.split('\t').collect();
                let (region, index): (usize, usize) = (f[0].parse().unwrap(), f[1].parse().unwrap());
                let state = &eng.music.regions()[region].states()[index];
                let bits = |s: &str| f32::from_bits(u32::from_str_radix(s, 16).unwrap());
                let at = format!("region {region} state {index}");
                assert_eq!(state.name_hash, u32::from_str_radix(f[2], 16).unwrap(), "{at}: name hash");
                let p = state.params;
                assert_eq!(p.p1.to_bits(), bits(f[3]).to_bits(), "{at}: p1");
                assert_eq!(p.p2, f[4].parse::<i32>().unwrap(), "{at}: p2");
                assert_eq!(p.p3.to_bits(), bits(f[5]).to_bits(), "{at}: p3");
                assert_eq!(p.p4.to_bits(), bits(f[6]).to_bits(), "{at}: p4");
                assert_eq!(p.p6.to_bits(), bits(f[7]).to_bits(), "{at}: p6");
                assert_eq!(p.p5, f[8].parse::<u8>().unwrap(), "{at}: p5");
                let want: Vec<(usize, u32, i32, i32)> = if f[9] == "-" {
                    Vec::new()
                } else {
                    f[9].split(',')
                        .map(|t| {
                            let t: Vec<&str> = t.split(':').collect();
                            (t[0].parse().unwrap(), u32::from_str_radix(t[1], 16).unwrap(), t[2].parse().unwrap(), t[3].parse().unwrap())
                        })
                        .collect()
                };
                let got: Vec<(usize, u32, i32, i32)> = state.transitions.iter().map(|t| (t.to, t.a.to_bits(), t.c, t.b)).collect();
                assert_eq!(got, want, "{at}: transitions {{to, a, c, b}}");
                let captured_cues = f[10].parse::<usize>().unwrap();
                if state.cues.len() != captured_cues {
                    cue_differences.push((region, index, state.cues.len(), captured_cues));
                }
                assert_eq!(state.action_thresholds[0].to_bits(), bits(f[11]).to_bits(), "{at}: threshold 0");
                assert_eq!(state.action_thresholds[1].to_bits(), bits(f[12]).to_bits(), "{at}: threshold 1");
                compared += 1;
            }
            // The one cue the capture holds beyond the boot: region 1 (its current region) state
            // `misc1` (0xB0CF7626), the special-music slot `MrxMusic.PlaySpecialMusic` binds a cue to
            // at mission start (`_SetMiscMusicIndex` moves the index 0 -> 1).
            assert_eq!(cue_differences, vec![(1, 10, 0, 1)], "(region, state, port cues, captured cues)");
            let held: usize = eng.music.regions().iter().map(|r| r.states().len()).sum();
            assert_eq!(held, compared, "the port holds no state the capture lacks");
            assert!(compared > 100, "the table has {compared} states");
        }

        /// Integration: the banks the game's own boot Lua asks for, served as the game serves them, and
        /// how every cue of the catalog they make resolves.
        ///
        /// The level's scripts come from the mounted stack (`level_script_host`, the host `mercs2_game`
        /// boots, `world.rs`). Importing `MrxSoundBootstrap` runs its `Init`, which calls `LoadBanks`
        /// (`resident/mrxsoundbootstrap.lua:108`, `:192-246`) as shipped: each `MrxSoundBanks._AddAssetRequest` submits at once (51 < `MAX_SUBMITTED`
        /// 64) through `Sound.LoadBankWithCallback`, `vo_` names localized by `_GetLocalizedName`. Those
        /// 51 requests are the boot's only bank calls: the `mercs2_autoplay boot --trace` record holds 51
        /// `LoadBankWithCallback`, every one from `mrxsoundbanks:58`, and no unload or `LoadTempBank`. One
        /// `pump_resident` round, the game's per-tick path, serves them (`serve_sound_banks`) and runs the
        /// Lua callbacks; `_FlagAssetOpComplete` brings Lua's `_nOutstandingAssets` back to 0.
        ///
        /// A soundbank request brings the soundbank and the sounddb of its name (`0x00602768`–`0x006027A1`),
        /// a wavebank request the wavebank. Every catalog cue then resolves through sounddb → soundbank cue
        /// → every track's sounds → group → wavebank (a wave that streams from a `.pws` resolves to its
        /// record, the stream opening when the wave is made, `FUN_00837830`), or stops at a wavebank no
        /// request made resident; any other `ResolveError`, `SoundbankNotResident` among them, is a fault.
        ///
        /// The same catalog over the same wavebanks with no soundbank resolves nothing, every cue stopping at
        /// `SoundbankNotResident`: the soundbank is the resolver's first hop. That engine is fed the tables
        /// directly; it isolates the hop and is not a residency the game reaches.
        ///
        /// Against the twelve banks the port used to load at level load: wavebanks 12 → 13 (no
        /// `ui_shell`, which no request of the boot names; plus the
        /// `bulding_destruct` wavebank, spelled as `LoadBanks` spells it, and `vo_stream.english`),
        /// soundbanks and sounddbs 11 → 38 (no `ui_shell`; plus `building_destruct` and the 27
        /// localized `vo_*`), catalog cues 807 → 12,881, fully resolved 605 → 632. The census baseline
        /// (`mercs2_probe audio-census` over the boot trace plus `veh_boatracing`, 12,891 cues) differs
        /// by `veh_boatracing`'s 10 cues, every one of which resolves (its 642 started-or-refused-at-start
        /// = 632 + 10); its 12,196 streamed cues, which resolved nothing while a streamed wave was
        /// refused, resolve now, and its wavebank-not-resident (53, same banks) are these.
        #[test]
        fn the_boots_bank_requests_resolve_every_catalog_cue() {
            use crate::audio::banks::BankKind;
            use crate::audio::ResolveError;
            use crate::script_host::{level_script_host, pump_resident, GameScriptHost};
            use mercs2_formats::types::TYPE_HASH_WAVEBANK;
            use std::collections::BTreeMap;
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let host = std::rc::Rc::new(std::cell::RefCell::new(GameScriptHost::new("vz")));
            let sh = level_script_host(host.clone(), AssetSource::discover(&path, &[]).expect("mount the stack"))
                .unwrap_or_else(|e| panic!("{e}"));
            sh.load_module("MrxSoundBootstrap").unwrap_or_else(|e| panic!("MrxSoundBootstrap.Init: {e:?}"));
            sh.exec("import(\"MrxSoundBanks\")", "@sound_bootstrap").unwrap_or_else(|e| panic!("bind MrxSoundBanks: {e:?}"));
            let audio = host.borrow().audio();
            assert_eq!(audio.borrow().banks.pending().len(), 51, "LoadBanks submits 51 requests");
            pump_resident(&sh, &host, crate::script_host::BootFlow::ROUND_DT);
            let outstanding: f64 = sh.eval("return _MODULES.mrxsoundbanks._nOutstandingAssets").expect("Lua's outstanding count");
            assert_eq!(outstanding, 0.0, "every request's callback ran");

            let eng = audio.borrow();
            assert!(eng.banks.pending().is_empty(), "requests no archive answered: {:?}", eng.banks.pending());
            let loaded = eng.banks.loaded();

            // The tables those requests hold, read again from the same stack for the first-hop engine.
            let mut assets = AssetSource::discover(&path, &[]).expect("mount the stack");
            let mut table = |ty: u32, name: &str| {
                let c = assets.resolve(ty, mercs2_formats::hash::pandemic_hash_m2(name)).unwrap_or_else(|e| panic!("{name} 0x{ty:08X}: {e}")).unwrap_or_else(|| panic!("{name} 0x{ty:08X}"));
                mercs2_formats::ucfx::extract_chunk_body(&c, b"data").unwrap_or_else(|| panic!("{name}: no data chunk"))
            };
            let mut bare = crate::audio::AudioEngine::default();
            let mut per_table: BTreeMap<u32, usize> = BTreeMap::new();
            let (mut wavebanks, mut soundbanks) = (0, 0);
            for (name, kind) in &loaded {
                match kind {
                    BankKind::Wave => {
                        wavebanks += 1;
                        bare.load_wavebank(&table(TYPE_HASH_WAVEBANK, name)).expect("wavebank parses");
                    }
                    BankKind::Sound => {
                        soundbanks += 1;
                        let db = crate::audio::SoundDb::parse(&table(crate::audio::sounddb::ASSET_TYPE_SOUNDDB, name)).expect("sounddb parses");
                        for c in &db.cues {
                            *per_table.entry(c.guid).or_default() += 1;
                        }
                        bare.add_sounddb(&db);
                    }
                    other => panic!("{name}: LoadBanks asks for no {other:?} bank"),
                }
            }
            let routed_twice = per_table.values().filter(|&&n| n > 1).count();

            let (mut ok, mut elsewhere) = (0usize, 0usize);
            let mut not_resident: BTreeMap<u32, usize> = BTreeMap::new();
            for c in &eng.sounddb.cues {
                match eng.resolve_cue(c) {
                    Ok(_) => ok += 1,
                    Err(ResolveError::WavebankNotResident(h)) => {
                        elsewhere += 1;
                        *not_resident.entry(h).or_default() += 1;
                    }
                    Err(e) => panic!("cue 0x{:08X}: {e}", c.guid),
                }
            }
            let first_hop = bare
                .sounddb
                .cues
                .iter()
                .filter(|c| matches!(bare.resolve_cue(c), Err(ResolveError::SoundbankNotResident(_))))
                .count();
            println!(
                "[audio] {} requests resident: {wavebanks} wavebank, {soundbanks} soundbank (+ sounddb); {} catalog cues \
                 ({} routed by more than one sounddb): {ok} resolve, {elsewhere} wavebank not resident \
                 {not_resident:08X?}; without soundbanks {first_hop} of {} stop at the first hop",
                loaded.len(),
                eng.sounddb.cues.len(),
                routed_twice,
                bare.sounddb.cues.len(),
            );
            assert_eq!((loaded.len(), wavebanks, soundbanks), (51, 13, 38), "the resident set");
            assert_eq!(eng.sounddb.cues.len(), 12_881, "catalog cues");
            assert_eq!(routed_twice, 0, "no guid is routed by two sounddbs, so the catalog is the same in any load order");
            assert_eq!(ok + elsewhere, 12_881);
            // 12,196 cues stopped at a streamed wave before; 17 of them also reach a wavebank no
            // request made resident, which the streamed refusal had hidden.
            assert_eq!((ok, elsewhere), (632 + 12_196 - 17, 53 + 17));
            assert_eq!(
                not_resident.into_iter().collect::<Vec<_>>(),
                vec![
                    (0x080A_C2C2, 1), (0x0843_A8DC, 40), (0x0CA0_3B08, 2), (0x1401_9539, 4), (0x2957_13DE, 1), (0x2EE3_C270, 1),
                    (0x3605_1D83, 2), (0x3823_72DB, 1), (0x3D22_5030, 1), (0x4EA3_50E8, 1), (0x7B2B_2189, 3), (0x7FFB_6913, 2),
                    (0x8403_E5D4, 1), (0x86A1_F7D8, 1), (0x98E0_2613, 1), (0xA7D2_69D1, 1), (0xCAB2_A2AD, 1), (0xF79F_B29F, 6),
                ],
                "the wavebanks no boot request makes resident (the 17 cues added are ones a streamed wave used to stop first)"
            );
            assert_eq!(bare.sounddb.cues.len(), 12_881);
            assert_eq!(first_hop, 12_881, "without soundbanks every cue stops at the first hop");
        }

        /// Integration: mount the real shipped stack and assert the documented order + that `base()` still
        /// means the LEVEL archive rather than `Loading.wad`, which now sits beneath it.
        ///
        /// English.wad ships beside vz.wad in a retail install, so it must mount, and must outrank the level.
        #[test]
        fn real_wad_stack_mounts_in_the_documented_order() {
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let src = AssetSource::discover(&path, &[]).expect("mount the stack");
            println!("[stack] {:?}", src.slots());

            // Mounted slots must be a subsequence of the canonical order — never reordered.
            let ranks: Vec<usize> =
                src.slots().iter().map(|s| MOUNT_ORDER.iter().position(|x| x == s).unwrap()).collect();
            assert!(ranks.windows(2).all(|w| w[0] < w[1]), "mount order must be strictly ascending: {ranks:?}");

            // The level archive is the world, not the 8-block boot archive.
            let level = src.index_of(MountSlot::Level).expect("the level WAD is required");
            assert_eq!(level, src.level, "base() must follow the Level slot");
            assert!(
                wad::block_paths(src.base()).len() > 1000,
                "base() must be the level archive (11,370 blocks), not Loading.wad (8)"
            );

            // English.wad ships next to vz.wad in a retail install, so it must have mounted, and it must
            // outrank the level.
            let lang = src.index_of(MountSlot::Language).unwrap_or_else(|| {
                panic!("English.wad did not mount from the retail install beside {path}")
            });
            assert!(lang > level, "English.wad must outrank the level WAD (§B.3)");
        }

        /// A patch archive that is present but does not open stops the mount, naming its path, in both
        /// The car model `0x9B994D39`'s 14 materials carry the surface keys `HANDOVER_IMPACT_10` read from the shipped MTRL
        /// leaf (the last dword of each record), and every one is a row key of the decal matrix; every picture the effect
        /// rows name is a texture the archive holds.
        #[test]
        fn the_shipped_car_materials_carry_surface_keys_the_matrix_knows_and_its_pictures_load() {
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut w = crate::wad::open(&path).expect("open vz.wad");
            let container = crate::wad::extract_container(&mut w, 0x9B99_4D39).expect("the car model");
            let mats = mercs2_formats::texture::parse_mtrl(&container, mercs2_formats::texture::MtrlSource::Model).expect("the car's MTRL");
            let keys: Vec<u32> = mats.iter().map(|m| m.surface_key).collect();
            assert_eq!(
                keys,
                [
                    0x0B55_EAD7, 0xF375_6D42, 0xDC99_1B8B, 0x4FF9_F863, 0xF375_6D42, 0xDC99_1B8B, 0xF375_6D42, 0xF375_6D42, 0xF375_6D42,
                    0x3E74_8631, 0xF375_6D42, 0x959D_8470, 0x959D_8470, 0x959D_8470
                ]
            );
            let mut src = AssetSource::open(&path, &[]).expect("mount vz.wad");
            let tables = src.load_impact_tables().unwrap_or_else(|e| panic!("{e}"));
            let bullet = 0x74FD_1BA9;
            let metal = tables.matrix.cell(0xF375_6D42, bullet).expect("the metal row");
            assert_eq!(metal[0], 0x4F2B_90CD, "metal x bullet: the effect row of `global_decal_metal_bullet_01`");
            let mut pictures = 0;
            let named: std::collections::BTreeSet<u32> = tables.effects.rows().map(|r| r.decal).filter(|&h| h != 0).collect();
            for &row in &named {
                let td = crate::wad::extract_texture_hires(&mut w, row).unwrap_or_else(|e| panic!("picture 0x{row:08X}: {e}"));
                assert!(td.width > 0 && td.height > 0, "picture 0x{row:08X}");
                pictures += 1;
            }
            println!("retail decal pictures: {pictures} loaded; car surface keys {keys:08X?}");
            let params = src.load_material_params().unwrap_or_else(|e| panic!("{e}"));
            let t6 = params.unported().iter().find(|t| t.table_type == 6).expect("the type-6 table");
            let b = crate::decal::DecalMatrix::parse(t6.n_rows, t6.n_cols, t6.body()).unwrap_or_else(|e| panic!("{e}"));
            println!("matrix B {} x {}", t6.n_rows, t6.n_cols);
            for k in &keys {
                println!("surface {k:08X}: A bullet cell {:08X?}, B bullet cell {:08X?}", tables.matrix.cell(*k, bullet), b.cell(*k, bullet));
            }
            assert_eq!(pictures, 27);
        }

        /// The shipped `decaltable` (`0x306169B7`) and the type-5 `materialparam` decal matrix against the mid-mission
        /// capture (`20261021_chris-jacobs-mid-mission.dmp`): every effect key sits in the slot the exe's key array
        /// `0x1FC5FF00` holds it in, and a bullet (`bullet` `0x74FD1BA9`) on each named surface reaches the decal row the
        /// capture's table `0x1FAE5800` holds: `asphalt`, `concrete`, `wood`, `metal`, `dirt` and `grass` give 8 cm marks.
        #[test]
        fn the_shipped_decal_tables_answer_a_bullet_per_surface() {
            use crate::decal::{effect_for, DecalMatrix, EffectTable};
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut src = AssetSource::open(&path, &[]).expect("mount vz.wad");
            let c = src.resolve(0x3B0A_ABF8, 0x3061_69B7).unwrap_or_else(|e| panic!("{e}")).expect("the resident decaltable");
            let table = EffectTable::parse(&c).unwrap_or_else(|e| panic!("{e}"));
            // (effect key, slot in the capture's key array)
            let slots: [(u32, usize); 33] = [
                (0xF598A3E7, 39), (0xF1E2E0F4, 52), (0x68D172C5, 5), (0x038DF5DE, 30), (0xAF0EAAC7, 7), (0x609D62D4, 20),
                (0x40AB5308, 8), (0xE87627B5, 53), (0xE0AD3346, 6), (0xC4082637, 55), (0xC8E03C9B, 27), (0x187A9C88, 9),
                (0x384244C0, 0), (0x8C435E19, 25), (0x86FC1EF6, 54), (0x4F2B90CD, 13), (0x1F9C0856, 22), (0x563367E5, 37),
                (0xA1ED28FE, 62), (0x22F705F9, 57), (0x429E1B22, 34), (0x826FE664, 36), (0xA236EE4A, 10), (0x2B837CC4, 4),
                (0x013C3541, 1), (0xE5318627, 40), (0x48D0CFF0, 48), (0x1903105E, 31), (0x049A18D6, 23), (0xD31EC7B7, 56),
                (0x39F98882, 2), (0x94D07EEA, 42), (0x1E2610B6, 58),
            ];
            for (key, slot) in slots {
                assert_eq!(table.slot(key), Some(slot), "effect key 0x{key:08X}");
            }
            let p = src.load_material_params().unwrap_or_else(|e| panic!("{e}"));
            let t5 = p.unported().iter().find(|t| t.table_type == 5).expect("the type-5 table");
            let matrix = DecalMatrix::parse(t5.n_rows, t5.n_cols, t5.body()).unwrap_or_else(|e| panic!("{e}"));
            let bullet = 0x74FD_1BA9;
            let named: [(&str, u32, u32); 6] = [
                ("asphalt", 0xD7E1_859A, 0xAC8E_2265),
                ("concrete", 0x3E5D_61FC, 0x5F2E_7103),
                ("wood", 0x2ACB_32E6, 0xC66F_B541),
                ("metal", 0xF375_6D42, 0xA58E_EC4D),
                ("dirt", 0x4FFF_923E, 0xC66F_B541),
                ("grass", 0x3CCC_4CF5, 0x8174_520E),
            ];
            for (name, surface, decal) in named {
                let row = effect_for(&matrix, &table, surface, bullet).unwrap_or_else(|| panic!("{name}: no row"));
                assert_eq!(row.decal, decal, "{name}");
                assert_eq!((row.width, row.height), (0.08, 0.08), "{name}");
            }
            assert!(effect_for(&matrix, &table, 0xF375_6D42, 0xED05_7225).is_none(), "the `any` column marks nothing");
        }

        /// The shipped type-2 `materialparam` is the effect table E `0x017BBD50`: its 30 row keys and 16 column keys are those
        /// of the mid-mission capture (HANDOVER_IMPACT_17R section 6), and its Bullet column (`0x74FD1BA9`) holds the hashes of
        /// the templates `global_particle_<name>` of `ws-impact17r/table_e.txt` (a hash that matches the name is the proof of
        /// the name).
        #[test]
        fn the_shipped_effect_table_e_matches_the_capture() {
            use mercs2_formats::hash::pandemic_hash_m2;
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut src = AssetSource::open(&path, &[]).expect("mount vz.wad");
            let tables = src.load_impact_tables().unwrap_or_else(|e| panic!("{e}"));
            let e = &tables.particles;
            let rows: [u32; 30] = [
                0xED05_7225, 0x2B8D_1FDF, 0x2592_ED9B, 0xB60B_3805, 0x79A7_16BB, 0x8F74_920D, 0xD6E3_E216, 0xFFE1_AA12, 0x55FF_4EE0, 0xC0A4_6C4C,
                0xCE9F_3040, 0xFCC3_0C93, 0x1A25_FA25, 0x8347_85EB, 0x3CCC_4CF5, 0xD7E1_859A, 0x4FFF_923E, 0x16F6_76BA, 0xCB62_B325, 0x1564_7409,
                0x128B_B6F1, 0x5DA4_C94E, 0x0EEC_28B8, 0xBD92_3D99, 0x8BAD_EBCF, 0xBFFD_E8F8, 0xB727_8F60, 0xAD43_1BF0, 0x5172_8909, 0xF7F3_B4D4,
            ];
            let cols: [u32; 16] = [
                0xED05_7225, 0x2B8D_1FDF, 0x7A31_3866, 0xB60B_3805, 0x79A7_16BB, 0x8F74_920D, 0x74FD_1BA9, 0x7F01_0E06, 0x0CCE_918F, 0x1095_04EB,
                0x9EAE_C21D, 0x5434_C7ED, 0xB7F0_83AA, 0x1693_0AFE, 0xDC0A_895F, 0,
            ];
            assert_eq!((e.row_keys(), e.col_keys()), (&rows[..], &cols[..]));
            let bullet = 0x74FD_1BA9;
            let named: [(u32, Option<&str>); 30] = [
                (rows[0], None), (rows[1], None), (rows[2], None), (rows[3], Some("impact_bullet_dirt")), (rows[4], None), (rows[5], None),
                (rows[6], None), (rows[7], None), (rows[8], None), (rows[9], None), (rows[10], None), (rows[11], None),
                (rows[12], Some("impact_blood")), (rows[13], None), (rows[14], None), (rows[15], None), (rows[16], None), (rows[17], None),
                (rows[18], Some("impact_bullet_leaves")), (rows[19], Some("impact_leaves")), (rows[20], Some("impact_bullet_leaves")),
                (rows[21], Some("impact_bullet_water")), (rows[22], Some("impact_bullet_stone")), (rows[23], Some("impact_bullet_dirt")),
                (rows[24], Some("impact_bullet_leaves")), (rows[25], Some("impact_bullet_dirt")), (rows[26], Some("impact_bullet_stone")),
                (rows[27], None), (rows[28], None), (rows[29], Some("explosion_plaster_chips")),
            ];
            for (row, name) in named {
                let want = name.map_or(0, |n| pandemic_hash_m2(&format!("global_particle_{n}")));
                assert_eq!(e.cell(row, bullet), Some([want, 0]), "row 0x{row:08X} x Bullet");
            }
            assert_eq!(e.cell(0x1234_5678, bullet), e.cell(rows[0], bullet), "an unknown row key reads row 0");
            // Reader 6 on a water hit (damage below 5.0 passes for water) and on a helmet head: the shipped templates.
            let hit = |amount, surface, key| {
                let m = mercs2_combat::projectile::HitMessage {
                    round: 0x4000_0001, hit: 0, body: 0, shape_key: 0, shape_sub: 0, node: 0, pos: [0.0; 3], dir: [0.0, -1.0, 0.0], normal: [0.0, 1.0, 0.0],
                    amount, particle_key: key, damage_key: bullet, surface_key: surface, no_decal: true, serial: 1,
                };
                crate::hit_effect::read(&m, key, e).map(|f| f.template)
            };
            assert_eq!(hit(1.0, 0x5DA4_C94E, 0), Some(pandemic_hash_m2("global_particle_impact_bullet_water")), "water");
            assert_eq!(hit(20.0, 0x326734E1, 0xF7F3_B4D4), Some(pandemic_hash_m2("global_particle_explosion_plaster_chips")), "HeadshotHelmet");
            assert_eq!(hit(20.0, 0x326734E1, 0x1A25_FA25), Some(pandemic_hash_m2("global_particle_impact_blood")), "Flesh");
            assert_eq!(hit(20.0, 0xCE27_C791, 0x2B8D_1FDF), None, "a car's Vehicle row: nothing for a bullet");
            println!("retail effect table E: {} template words", e.words().len());
        }

        /// The shipped `vz.wad` alone: its `materialparam` chunks load the 34 × 37 ModifierKey matrix
        /// and hold one sibling table of each type 2–6, none of whose loaders is ported.
        #[test]
        fn the_shipped_material_params_load_the_matrix_and_hold_the_siblings() {
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut src = AssetSource::open(&path, &[]).expect("mount vz.wad");
            // The archive's own index: six distinct materialparam assets (type_id 14), the matrix and five.
            let mut named: Vec<u32> = wad::aset_entries(src.base()).iter().filter(|a| a.type_id == 14).map(|a| a.asset_hash).collect();
            named.sort_unstable();
            named.dedup();
            assert_eq!(named.len(), 6, "materialparam ASET names {named:08X?}");
            let p = src.load_material_params().unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(1 + p.unported().len(), named.len(), "every indexed materialparam loads once");
            assert_eq!(p.matrix.cell(0xED05_7225, 0x5DA4_C94E), Some(1000.0), "row 0, the water column");
            let got: Vec<(u32, &str, u32, u32, usize)> =
                p.unported().iter().map(|t| (t.table_type, t.loader, t.n_rows, t.n_cols, t.len())).collect();
            assert_eq!(
                got,
                [
                    (3, "FUN_00632E00", 115, 103, 95632),
                    (4, "FUN_00633230", 6, 3, 180),
                    (2, "FUN_006328E0", 30, 16, 4024),
                    (5, "FUN_00633710 on 0x00DF6B20", 34, 8, 5608),
                    (6, "FUN_00633710 on 0x00DF6B44", 30, 9, 5556),
                ],
                "the sibling tables: (type, loader, rows, columns, DATA bytes) in load order"
            );
        }

        /// An overlay that carries the level's `materialparam` tables again (`vz.wad` over itself): each name
        /// loads once and the boot goes on, as the registration holds its first entry (`0x004CC172`).
        #[test]
        fn a_material_param_an_overlay_repeats_loads_once() {
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let load = |overlays: &[String]| {
                AssetSource::open(&path, overlays).expect("mount the stack").load_material_params().unwrap_or_else(|e| panic!("{e}"))
            };
            let (alone, twice) = (load(&[]), load(std::slice::from_ref(&path)));
            let held = |p: &crate::combat::MaterialParams| -> Vec<(u32, usize)> {
                p.unported().iter().map(|t| (t.table_type, t.len())).collect()
            };
            assert_eq!(held(&twice), held(&alone), "no sibling table is held twice");
            assert_eq!(held(&twice).len(), 5);
            assert_eq!(twice.matrix.cell(0xED05_7225, 0x5DA4_C94E), Some(1000.0), "row 0, the water column");
        }

        /// Gate for the rounds' template reads against the mid-mission capture's containers
        /// (`mercs2_probe dump-pool 20261021_chris-jacobs-mid-mission.dmp ProjectilePhysics|DamageKey --key
        /// 0x8000AF92`): the loaded templates hold as many rows as the live containers (ProjectilePhysics
        /// `0x017BCB88` 109, DamageKey `0x017BDF38` 1039), and a round with no row of its own (the spawn copies
        /// none, `FUN_00531850`) whose SceneObject names the "Carbine Bullet" (`0x8000AF92`) resolves
        /// (`FUN_00649C00`, one hop through `+0x14`) to that key's captured records, bit for bit (ProjectilePhysics
        /// at `0x214388E0`, `+0x00`..`+0x20`; DamageKey at `0x21582D5C`); a guid whose SceneObject names no
        /// template resolves to nothing.
        #[test]
        fn a_round_resolves_its_ammo_templates_shipped_rows() {
            use crate::combat::round_spawn::{resolve, RoundHost};
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut src = AssetSource::open(&path, &[]).expect("mount vz.wad");
            let t = src.load_weapon_templates().unwrap_or_else(|e| panic!("{e}"));
            assert_eq!((t.projectile_physics.len(), t.damage_key.len()), (109, 1039), "the capture's live record counts");
            let gm = std::cell::RefCell::new(mercs2_core::GuidMap::new());
            gm.borrow_mut().set_scene(0x4000_0001, mercs2_core::SceneRow { pos: [0.0; 3], quat: [0.0, 0.0, 0.0, 1.0], template: 0x8000_AF92, state: 2 });
            gm.borrow_mut().set_scene(0x4000_0002, mercs2_core::SceneRow { pos: [0.0; 3], quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 2 });
            let mut q = mercs2_core::delete_queue::DeleteQueue::default();
            let reported = std::cell::RefCell::new(std::collections::BTreeSet::new());
            let (mut requests, mut fakes, weapons) = (Vec::new(), std::collections::BTreeMap::new(), std::collections::BTreeMap::new());
            let host = crate::round_host::EngineRoundHost {
                guids: &gm,
                queue: &mut q,
                templates: Some(&t),
                deleting: false,
                stream: None,
                players: None,
                reported: &reported,
                requests: &mut requests,
                fakes: &mut fakes,
                weapons: &weapons,
                listener: None,
                kill: None,
                noise: Default::default(),
            };
            let p = resolve(&host, 0x4000_0001, |g| host.projectile_physics_row(g)).unwrap().expect("the bullet's ProjectilePhysics");
            let f = |v: f32| v.to_bits();
            let words = [
                f(p.mass),
                f(p.damage),
                f(p.damage_dropoff),
                f(p.damage_dropoff_start),
                f(p.damage_dropoff_stop),
                f(p.damage_minimum),
                f(p.gravity_scale),
                f(p.hero_multiplier),
                p.fired_from_weapon,
            ];
            assert_eq!(words, [0x3DCC_CCCD, 0x40C0_0000, 0x3DCC_CCCD, 0x4170_0000, 0x4248_0000, 0x4040_0000, 0, 0x4040_0000, 1], "the captured record 0x214388E0");
            let k = resolve(&host, 0x4000_0001, |g| host.damage_key_row(g)).unwrap();
            assert_eq!(k, Some(0x74FD_1BA9), "the captured DamageKey 0x21582D5C");
            assert_eq!(resolve(&host, 0x4000_0002, |g| host.damage_key_row(g)), Ok(None));
        }

        /// Gate for a car body hit's surface through the engine's host (`resolve` on `modifier_key_row`, own row
        /// else the SceneObject template's) and its verdict against the shipped ModifierKey matrix (`MaterialParams`,
        /// type 1). A runtime key whose SceneObject names the Offroad Motorcycle (`0x80006385`, a car: record 0
        /// `Car`) has the surface `Car`, a runtime key naming the Allied Soldier (`0x80006E3C`) `Human`, and a key naming no
        /// template none; [`met_hit`] decides each by the matrix's cells for the Carbine bullet's DamageKey (`0x74FD1BA9`,
        /// the test above) and its amount by the bullet's ProjectilePhysics.
        #[test]
        fn a_car_body_hit_resolves_its_surface_and_stops_or_passes_by_the_matrix() {
            use crate::combat::components::{RuntimeProjectile, WeaponFrame};
            use crate::combat::projectile::{met_hit, HitOutcome, Met, RayRequest, SURFACE_KEY_CAR};
            use crate::combat::round_spawn::{resolve, RoundHost};
            use crate::combat::DamageKeyComponent;
            let round = |flags| RuntimeProjectile {
                pose: WeaponFrame { pos: [1.0, 2.0, 0.0], stamp: 1, quat: [0.0, 0.0, 0.0, 1.0] },
                ray: 0,
                travelled: 6.0,
                dt_acc: 0.0,
                pull_back: 0.0,
                penetrated: 0,
                weapon: 0,
                ignore: 0,
                association: 0,
                gravity_scale: 0.0,
                speed: 300.0,
                hibernation: 0.0,
                linked: [0; 4],
                flags,
            };
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut src = AssetSource::open(&path, &[]).expect("mount vz.wad");
            let t = src.load_weapon_templates().unwrap_or_else(|e| panic!("{e}"));
            let params = src.load_material_params().unwrap_or_else(|e| panic!("{e}"));
            let m = &params.matrix;
            let gm = std::cell::RefCell::new(mercs2_core::GuidMap::new());
            let scene = |template| mercs2_core::SceneRow { pos: [0.0; 3], quat: [0.0, 0.0, 0.0, 1.0], template, state: 2 };
            gm.borrow_mut().set_scene(0x4000_0001, scene(0x8000_AF92));
            gm.borrow_mut().set_scene(0x4000_0003, scene(0x8000_6385));
            gm.borrow_mut().set_scene(0x4000_0004, scene(0x8000_6E3C));
            gm.borrow_mut().set_scene(0x4000_0002, scene(0));
            let mut q = mercs2_core::delete_queue::DeleteQueue::default();
            let reported = std::cell::RefCell::new(std::collections::BTreeSet::new());
            let (mut requests, mut fakes, weapons) = (Vec::new(), std::collections::BTreeMap::new(), std::collections::BTreeMap::new());
            let host = crate::round_host::EngineRoundHost {
                guids: &gm,
                queue: &mut q,
                templates: Some(&t),
                deleting: false,
                stream: None,
                players: None,
                reported: &reported,
                requests: &mut requests,
                fakes: &mut fakes,
                weapons: &weapons,
                listener: None,
                kill: None,
                noise: Default::default(),
            };
            let damage = resolve(&host, 0x4000_0001, |g| host.damage_key_row(g)).unwrap().expect("the Carbine bullet's DamageKey");
            assert_eq!(damage, 0x74FD_1BA9, "the captured DamageKey 0x21582D5C");
            assert_eq!(resolve(&host, 0x4000_0002, |g| host.modifier_key_row(g)), Ok(None), "a key naming no template has no surface");
            let human = resolve(&host, 0x4000_0004, |g| host.modifier_key_row(g)).unwrap().expect("the Allied Soldier's ModifierKey");
            assert_eq!(human, mercs2_formats::hash::pandemic_hash_m2("Human"), "the Allied Soldier is a human, not a car");
            assert_ne!(human, SURFACE_KEY_CAR);
            let car = resolve(&host, 0x4000_0003, |g| host.modifier_key_row(g)).unwrap().expect("the Offroad Motorcycle's ModifierKey");
            assert_eq!(car, SURFACE_KEY_CAR, "the Offroad Motorcycle's record 0 is Car");
            let hit = mercs2_core::WorldRayHit {
                point: glam::Vec3::new(1.0, 2.0, 3.0),
                normal: glam::Vec3::Y,
                fraction: 0.5,
                owner_guid: 0x4000_0003,
                owner_kind: 2,
                owner_flag_15: false,
                link_index: 0,
                surface: [0, 0],
                surface_flag: 0,
                shape_keys: [0; 8],
            };
            let physics = resolve(&host, 0x4000_0001, |g| host.projectile_physics_row(g)).unwrap().expect("the Carbine bullet's ProjectilePhysics");
            let request = RayRequest { from: [1.0, 2.0, 0.0], to: [1.0, 2.0, 6.0], mask: 0, ignore: 0, ignore_flag: 0, tag: 0 };
            let met = |surface, flags| {
                let mut rec = round(flags);
                let mut hits = Vec::new();
                let got = met_hit(&mut rec, 0x4000_0001, &Met::body(&hit, &request, surface), Some(DamageKeyComponent(damage)), Some(&physics), m, &mut hits);
                (got, hits[0].amount, m.cell(surface, damage).unwrap())
            };
            // The carbine's 6, × 3 from the hero; the matrix's share (a car 0.025, a man 1) is the consumer's.
            assert_eq!(met(car, 0), (HitOutcome::Stop, 6.0, 0.025));
            assert_eq!(met(human, 0), (HitOutcome::Stop, 6.0, 1.0));
            assert_eq!(met(human, crate::combat::components::PF_HERO), (HitOutcome::Stop, 18.0, 1.0));
            // The ground has no ModifierKey: the matrix's first key, which a bullet does not hurt but which stops it.
            assert_eq!(met(0, 0), (HitOutcome::Stop, 100.0, 0.0));
        }

        /// `discover` (the sibling `<level>-patch.wad`) and `open` (a named overlay). The level is a
        /// copy of the install's `Loading.wad` in a scratch folder; the patch beside it is not an FFCS
        /// archive.
        #[test]
        fn a_present_unreadable_patch_fails_the_mount_with_its_path() {
            let vz = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let loading = sibling_ci(&vz, "Loading.wad").unwrap_or_else(|| panic!("no Loading.wad beside {vz}"));
            let dir = std::env::temp_dir().join(format!("mercs2_asset_unreadable_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let level = dir.join("lvl.wad");
            std::fs::copy(&loading, &level).unwrap();
            let level = level.to_string_lossy().into_owned();
            AssetSource::discover(&level, &[]).unwrap_or_else(|e| panic!("the level alone mounts: {e}"));

            let patch = dir.join("lvl-patch.wad");
            std::fs::write(&patch, b"not an FFCS archive").unwrap();
            let patch = patch.to_string_lossy().into_owned();
            let e = AssetSource::discover(&level, &[]).err().expect("an unreadable patch must fail discover");
            assert!(e.contains(&patch), "the error names the patch: {e}");
            let e = AssetSource::open(&level, &[patch.clone()]).err().expect("an unreadable overlay must fail open");
            assert!(e.contains(&patch), "the error names the overlay: {e}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
