//! End-to-end engine asset consumption simulation and diagnostic aggregation.
//!
//! This module orchestrates the complete WAD analysis pipeline:
//! 1. Load and overlay WADs
//! 2. Validate ASET entries for OOB references
//! 3. Discover and prefetch asset blocks
//! 4. Dispatch assets to type-specific consumers
//! 5. Aggregate results into a [`SimulateReport`]
//!
//! # Simulation Report
//!
//! [`SimulateReport`] contains:
//! - Per-type statistics: consumed count, issue count
//! - Aggregate violation counts: structural, ECS float, texture buffer
//! - Cross-reference resolution: resolved, unresolved, rainbow-table annotations
//! - ASET validation results: in-bounds, OOB, decompression failures
//! - Access violations: pathological parse errors
//! - JSON-serializable format for automation
//!
//! # Type-Specific Consumers
//!
//! Each asset type has a dedicated consumer module:
//! - [`crate::model`]: Model hierarchies, rigging, LOD chains
//! - [`crate::texture`]: DXT compression, mip chains, buffer validation
//! - [`crate::animation`]: Skeletal keyframe data
//! - [`crate::placement`]: Instance/placement data
//! - [`crate::script`]: Lua bytecode structure
//! - [`crate::material`]: Shader parameter tables
//! - [`crate::action_table`]: Action dispatcher metadata
//! - [`crate::audio`]: Wavebanks, soundbanks, streaming audio
//! - [`crate::resident`]: FX dictionaries, watermaps
//!
//! # Asset Limits & Sampling
//!
//! Supports partial consumption:
//! - `--asset-limit`: Consume up to N non-audio assets (0 = all)
//! - `--audio-only`: Skip non-audio assets entirely
//! - `--skip-audio`: Skip audio assets
//!
//! # Progress Logging
//!
//! Configurable via `--progress-interval`: log every N asset/block steps.
//!
//! # JSON Export
//!
//! [`SimulateReport`] implements `serde::Serialize` for machine-readable output:
//! ```json
//! {
//!   "access_violations": [],
//!   "type_stats": [
//!     { "type_id": 0x05, "type_name": "Model", "consumed": 42, "issues": 2 }
//!   ],
//!   "structural_violations": 5,
//!   "unresolved": ["0xdeadbeef", "0xcafebabe"],
//!   "in_bounds": 1024,
//!   "out_of_bounds": 3
//! }
//! ```
//!
//! # Usage
//!
//! ```no_run
//! use wad_simulator::simulate::{run_simulate, run_simulate_with_options, SimulateOptions};
//! use std::path::Path;
//!
//! // Defaults: every asset, automatic job count.
//! let report = run_simulate(
//!     Some(Path::new("base.wad")),
//!     Some(Path::new("patch.wad")),
//! )?;
//!
//! // Or tune the run through `SimulateOptions`, which is where the knobs live — the long
//! // positional-argument form this example used to show no longer exists.
//! let report = run_simulate_with_options(
//!     Some(Path::new("base.wad")),
//!     Some(Path::new("patch.wad")),
//!     SimulateOptions::default(),
//! )?;
//!
//!
//! println!("Structural violations: {}", report.structural_violations);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::collections::{HashMap, HashSet};
use std::path::Path;

use colored::*;

use crate::action_table::consume_action_table;
use crate::animation::consume_animation;
use crate::blocks::{
    block_key_for_entry, collect_block_keys, merge_block_issues, parse_blocks_parallel,
    prefetch_blocks_parallel, BlockKey, ParsedBlockCache,
};
use crate::audio::{
    consume_soundbank, consume_wavebank_with_options, LoadedWavebank, WavebankConsumeOptions,
};
use crate::audio::{TYPE_HASH_SOUNDBANK, TYPE_HASH_WAVEBANK, TYPE_ID_SOUNDBANK, TYPE_ID_WAVEBANK};
use crate::consume::{consume_structural, ConsumeResult};
use crate::material::consume_material;
use crate::model::consume_model;
use crate::resident::{consume_fxdict, consume_watermap};
use crate::overlay::{overlay_stats, ResolvedAset, VirtualDisk};
use crate::placement::consume_layer;
use crate::names::RainbowTable;
use crate::progress::{log, log_every};
use crate::pws::audit_audios_dir;
use crate::script::consume_script;
use crate::texture::{consume_texture, texture_buffer_too_small};
use mercs2_formats::safe_slice::SafeSlice;
use mercs2_formats::types::{
    type_hash_for_type_id, type_name, TYPE_HASH_FX_DICTIONARY, TYPE_HASH_TEXTURE,
    TYPE_HASH_WATERMAP, TYPE_ID_ANIMATION, TYPE_ID_FX_DICTIONARY, TYPE_ID_LAYER,
    TYPE_ID_LOWRES_TERRAIN, TYPE_ID_MATERIAL_PARAMS, TYPE_ID_MODEL, TYPE_ID_SCRIPT,
    TYPE_ID_TERRAIN_MESH, TYPE_ID_TEXTURE, TYPE_ID_STANCE, TYPE_ID_WORLD_ENTITY_DATA,
};
use mercs2_formats::ucfx::{
    extract_chunk_body, extract_data_chunk, get_container_by_type_hash, ParsedBlock,
};

#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct TypeStats {
    pub type_id: u32,
    pub type_name: String,
    pub consumed: usize,
    pub issues: usize,
}

#[derive(Debug, Default, serde::Serialize)]
pub struct SimulateReport {
    pub access_violations: Vec<String>,
    pub decode_errors: Vec<String>,
    pub unresolved_hashes: Vec<String>,
    pub ucfx_issues: Vec<String>,
    pub wavebanks_loaded: usize,
    pub soundbanks_loaded: usize,
    pub overlay_total_aset: usize,
    pub assets_by_type: HashMap<u32, TypeStats>,
    pub total_assets_consumed: usize,
    pub xref_checks: usize,
    pub xref_unresolved: usize,
    /// The fan-in map (F7): referenced texture/asset hash → the DISTINCT assets that reference it.
    /// A hash with more than one referrer is SHARED — replacing it (`replace_texture`) reskins every
    /// sharer, which is the M0006 collateral-reskin case. Kept so a measurement can cross-tabulate
    /// fan-in against M0009's no-primary-row predicate and decide whether M0006 needs its own rule.
    pub xref_fan_in: HashMap<u32, Vec<String>>,
    pub pws_files_found: usize,
    pub pws_files_validated: usize,
    pub streaming_clips: usize,
    /// FATAL — a streamed bank's stream file (as the engine opens it) is missing or does not hold what
    /// the records address. Only with `--audios-dir`.
    pub audio_stream_findings: Vec<String>,
    /// Not findings: streams this run did not look for or could not check, each with the reason.
    pub audio_stream_notes: Vec<String>,
    pub has_base_wad: bool,
    pub has_audios_dir: bool,
    pub placements_checked: usize,
    pub position_violations: usize,
    pub flgs_placements_checked: usize,
    pub vertex_violations: usize,
    pub bounds_violations: usize,
    pub structural_violations: u32,
    pub ecs_float_violations: usize,
    /// Differential-only ECS component NaN/Inf strings (oracle diff input). Kept in
    /// the JSON for tools/diff_ecs_violations.py; NOT shown in the UCFX/FORMAT report.
    pub ecs_diff_issues: Vec<String>,
    /// FATAL — engine-accurate streaming buffer-too-small: a texture sub-resource
    /// whose BODY is shorter than the DXT mip chain the engine instantiates from
    /// the dimensions. This is the world-load livelock signal.
    pub texture_buffer_too_small: usize,
    /// Headline messages for `texture_buffer_too_small` (printed untruncated).
    pub texture_buffer_issues: Vec<String>,
    // --- Advisory (NON-fatal) — heuristic checks, excluded from the verdict ---
    pub vertex_advisory: usize,
    pub bounds_advisory: usize,
    pub structural_advisory: u32,
    pub position_advisory: usize,
    /// NON-fatal — engine tags found in WAD data that are not yet validated as WAD
    /// chunks (registered-but-unvalidated UCFX tags, or non-UCFX subsystems). Each
    /// is a "requires deeper investigation" message; deduped across the run.
    pub needs_investigation: Vec<String>,
    /// ADVISORY (NON-fatal) — DLC material texture-provenance render-correctness:
    /// a model loaded from the PATCH wad whose material binds a DIFFUSE texture that
    /// resolves in the BASE wad's ASET but is NOT shipped by the PATCH wad. In a
    /// non-gameplay scene (menu/wardrobe) the base texture isn't resident, so the
    /// engine renders a fallback (a face/skin material binding an unshipped base
    /// texture renders the wrong content). One line per flagged (model,
    /// material_index, diffuse_hash). Excluded from the fatal verdict.
    pub dlc_texture_provenance: Vec<String>,
}

pub struct SimulateOptions<'a> {
    pub audios_dir: Option<&'a Path>,
    /// The game language simulated (`Gui.GetLanguageName()`, e.g. `english`): only that language's
    /// localized streams are resolved. No default.
    pub language: Option<&'a str>,
    /// Optional clip_hash → .pws filename map (from dlc_audio_manifest.json): the file of each clip of a
    /// stream the boot script does not open.
    pub clip_pws_map: Option<std::collections::HashMap<u32, String>>,
    pub skip_audio: bool,
    /// Skip pass-1 mesh/texture/layer consumption (audio + PWS only).
    pub audio_only: bool,
    /// Max non-audio assets to process (0 = unlimited).
    pub asset_limit: usize,
    /// How often to print pass-1 progress (every N assets).
    pub progress_interval: usize,
    /// Parallel threads for block prefetch (0 = auto).
    pub jobs: usize,
    /// Rainbow table for naming texture sub-resources in the buffer sweep.
    pub rainbow: Option<&'a RainbowTable>,
    /// Sibling base WADs (English/shell/Loading/…) whose ASET hashes resolve
    /// cross-references, so refs into other WADs don't false-report as unresolved.
    /// Their assets are NOT consumed — only their ASET hash set is loaded.
    pub aux_wads: Vec<std::path::PathBuf>,
}

impl Default for SimulateOptions<'_> {
    fn default() -> Self {
        Self {
            audios_dir: None,
            language: None,
            clip_pws_map: None,
            skip_audio: false,
            audio_only: false,
            asset_limit: 0,
            progress_interval: 100,
            jobs: 0,
            rainbow: None,
            aux_wads: Vec::new(),
        }
    }
}

/// Load only a WAD's ASET asset-hash set (no block decompression) for cross-ref
/// resolution against sibling base WADs.
fn load_aux_aset_hashes(path: &Path) -> Result<Vec<u32>, Box<dyn std::error::Error>> {
    let mut f = std::fs::File::open(path)?;
    let size = f.metadata()?.len();
    let arch = mercs2_formats::ffcs::load_ffcs_archive(&mut f, size)?;
    Ok(arch.aset.iter().map(|e| e.asset_hash).collect())
}

pub fn run_simulate(
    base_wad: Option<&Path>,
    patch_wad: Option<&Path>,
) -> Result<SimulateReport, Box<dyn std::error::Error>> {
    run_simulate_with_options(base_wad, patch_wad, SimulateOptions::default())
}

pub fn run_simulate_with_options(
    base_wad: Option<&Path>,
    patch_wad: Option<&Path>,
    opts: SimulateOptions<'_>,
) -> Result<SimulateReport, Box<dyn std::error::Error>> {
    log("  Loading virtual disk overlay...");
    if let Some(p) = base_wad {
        log(format!("    base: {}", p.display()));
    }
    if let Some(p) = patch_wad {
        log(format!("    patch: {}", p.display()));
    }
    let vd = VirtualDisk::load(base_wad, patch_wad)?;
    let (base_n, patch_n, total) = overlay_stats(&vd);
    log(format!(
        "  Overlay ready: {total} resolved ASET entries (base {base_n}, patch-only overrides {patch_n})"
    ));
    let mut report = SimulateReport {
        overlay_total_aset: total,
        has_base_wad: base_wad.is_some(),
        has_audios_dir: opts.audios_dir.is_some(),
        ..Default::default()
    };

    if let Some(dir) = opts.audios_dir {
        log(format!("  Auditing PWS files in {}...", dir.display()));
        let audit = audit_audios_dir(dir);
        log(format!(
            "  PWS audit: {}/{} files validated",
            audit.files_validated, audit.files_found
        ));
        report.pws_files_found = audit.files_found;
        report.pws_files_validated = audit.files_validated;
        for iss in audit.issues {
            report.ucfx_issues.push(format!("pws: {iss}"));
        }
    }

    let all_entries: Vec<_> = vd.resolved.values().cloned().collect();
    let mut wavebanks: HashMap<u32, LoadedWavebank> = HashMap::new();
    // xref hash → labels of EVERY asset (model/material block) that referenced it. Keeping all
    // referrers rather than the first (F7) turns this into the fan-in map: a texture referenced by
    // several materials is one whose replacement reskins all of them (the M0006 collateral-reskin
    // case), and an unresolved ref names every source that would break, not just the first found.
    let mut xref_sources: HashMap<u32, Vec<String>> = HashMap::new();
    // Texture sub-resources dispatched in Pass 1, keyed (block, name_hash), so the
    // post-pass full-block texture sweep doesn't re-report them.
    let mut dispatched_textures: HashSet<(BlockKey, u32)> = HashSet::new();
    let loaded_hashes: HashSet<u32> = vd.resolved.keys().copied().collect();

    // Per-wad ASET hash sets for the DLC material texture-provenance check: a
    // patch-origin model whose material diffuse resolves in the BASE wad's ASET but
    // is NOT shipped by the PATCH wad binds a base texture the DLC doesn't provide
    // (wrong content in menu/wardrobe scenes). These are the RAW per-wad ASET sets,
    // NOT the overlaid `resolved` (which collapses base+patch).
    let base_aset_hashes: HashSet<u32> = vd
        .base
        .as_ref()
        .map(|a| a.aset.iter().map(|e| e.asset_hash).collect())
        .unwrap_or_default();
    let patch_aset_hashes: HashSet<u32> = vd
        .patch
        .as_ref()
        .map(|a| a.aset.iter().map(|e| e.asset_hash).collect())
        .unwrap_or_default();

    // Sibling base WADs (English/shell/Loading) — ASET hashes only, for cross-ref
    // resolution. A ref into one of these is NOT a fault; the engine loads them too.
    let mut aux_aset_hashes: HashSet<u32> = HashSet::new();
    for p in &opts.aux_wads {
        match load_aux_aset_hashes(p) {
            Ok(hashes) => {
                log(format!("  Aux WAD: {} ({} ASET hashes for xref resolution)", p.display(), hashes.len()));
                aux_aset_hashes.extend(hashes);
            }
            Err(e) => log(format!("  Aux WAD: {} — load failed: {e}", p.display())),
        }
    }

    let progress_every = opts.progress_interval.max(1);
    let non_audio_total = all_entries
        .iter()
        .filter(|e| e.type_id != TYPE_ID_WAVEBANK && e.type_id != TYPE_ID_SOUNDBANK)
        .count();
    let audio_total = all_entries.len() - non_audio_total;

    let prefetch_entries = entries_for_prefetch(&all_entries, &opts);
    let block_keys = collect_block_keys(&prefetch_entries, base_wad, patch_wad);
    let raw_blocks = prefetch_blocks_parallel(block_keys, &vd, opts.jobs, progress_every);
    let parsed_cache = parse_blocks_parallel(&raw_blocks, opts.jobs, progress_every);
    merge_block_issues(&parsed_cache, &mut report.ucfx_issues);

    // Pass 1: non-audio asset consumption
    let mut asset_processed = 0usize;
    if !opts.audio_only {
        let limit_note = if opts.asset_limit > 0 {
            format!(" (limit {})", opts.asset_limit)
        } else {
            String::new()
        };
        log(format!(
            "  Pass 1: consuming up to {non_audio_total} non-audio assets{limit_note}..."
        ));
    }
    for entry in &all_entries {
        if opts.audio_only {
            break;
        }
        if opts.asset_limit > 0 && asset_processed >= opts.asset_limit {
            break;
        }
        if entry.type_id == TYPE_ID_WAVEBANK || entry.type_id == TYPE_ID_SOUNDBANK {
            continue;
        }
        let Some((parsed, label)) = get_parsed_for_entry(
            entry,
            base_wad,
            patch_wad,
            &raw_blocks,
            &parsed_cache,
            &mut report,
        ) else {
            continue;
        };

        let type_hash = resolve_type_hash(parsed, entry);
        let container = match get_container_by_type_hash(&parsed, type_hash, Some(entry.asset_hash))
        {
            Some(c) => c,
            None => continue,
        };

        let data_body = extract_data_chunk(&container);
        let result = dispatch_consume(
            entry.type_id,
            type_hash,
            entry.asset_hash,
            &container,
            data_body.as_deref(),
            &label,
        );
        record_type_stats(&mut report, entry.type_id, &result);
        report.placements_checked += result.placements_validated;
        report.flgs_placements_checked += result.flgs_placements_validated;
        report.vertex_violations += result.vertex_violations;
        report.bounds_violations += result.bounds_violations;
        report.structural_violations += result.structural_violations;
        report.ecs_float_violations += result.ecs_float_violations;
        report
            .ecs_diff_issues
            .extend(result.ecs_diff_issues.iter().cloned());
        report.vertex_advisory += result.vertex_advisory;
        report.bounds_advisory += result.bounds_advisory;
        report.structural_advisory += result.structural_advisory;
        report.position_advisory += result.position_advisory;
        report
            .needs_investigation
            .extend(result.needs_investigation.iter().cloned());
        // Buffer-too-small from consume_texture (ASET) + check_embedded_texture_buffers
        // (layer/model embedded) → the headline counter, same as the block sweep.
        for m in &result.texture_buffer_issues {
            report.texture_buffer_too_small += 1;
            report.texture_buffer_issues.push(format!("BUFFER_TOO_SMALL: {m}"));
        }
        // DLC material texture-provenance render-correctness check (ADVISORY).
        // GENERIC + content-agnostic: for ANY model that originated from the PATCH
        // overlay, walk its material diffuse hashes and flag each one that resolves
        // in the BASE wad's ASET but is NOT shipped by the PATCH wad. Such a diffuse
        // binds a base texture the DLC doesn't provide → fallback render in
        // menu/wardrobe scenes. Works identically for any DLC character; no
        // asset-specific constants.
        if entry.source == crate::overlay::AsetSource::Patch
            && !result.material_diffuse_hashes.is_empty()
        {
            for (mat_idx, &diffuse) in result.material_diffuse_hashes.iter().enumerate() {
                if base_aset_hashes.contains(&diffuse) && !patch_aset_hashes.contains(&diffuse) {
                    let name = opts
                        .rainbow
                        .and_then(|rt| rt.resolve(entry.asset_hash))
                        .map(|n| format!(" ({n})"))
                        .unwrap_or_default();
                    let tex_name = opts
                        .rainbow
                        .and_then(|rt| rt.resolve(diffuse))
                        .map(|n| format!(" ({n})"))
                        .unwrap_or_default();
                    report.dlc_texture_provenance.push(format!(
                        "model 0x{:08X}{name} material[{mat_idx}] diffuse 0x{diffuse:08X}{tex_name} \
                         is base-resident but not shipped by the patch (fallback render)",
                        entry.asset_hash
                    ));
                }
            }
        }
        for h in &result.xref_hashes {
            // Distinct referrers only — one material naming a texture in two slots (diffuse+normal)
            // is one sharer, not two. The fan-in that matters is how many DIFFERENT assets break.
            let refs = xref_sources.entry(*h).or_default();
            if !refs.contains(&label) {
                refs.push(label.clone());
            }
        }
        for iss in &result.issues {
            // FATAL position violations come only from the verified 42-byte
            // Transform check (strings formatted `Transform[{i}] ...`). flgs
            // (heuristic stride) and ECS-schema position strings are advisory
            // (counted into position_advisory / ecs_float_violations).
            if iss.contains("Transform[")
                && (iss.contains("position NaN/Inf")
                    || iss.contains("position out of world bounds")
                    || iss.contains("quaternion NaN/Inf")
                    || iss.contains("quaternion not unit"))
            {
                report.position_violations += 1;
            }
            report.ucfx_issues.push(format!("{}: {iss}", label));
        }
        if entry.type_id == TYPE_ID_TEXTURE {
            if let Some(bk) = block_key_for_entry(entry, base_wad, patch_wad) {
                dispatched_textures.insert((bk, entry.asset_hash));
            }
        }
        report.total_assets_consumed += 1;
        asset_processed += 1;
        log_every(asset_processed, progress_every, || {
            format!(
                "  Pass 1: {asset_processed}/{non_audio_total} non-audio assets ({} blocks parsed)",
                parsed_cache.blocks.len()
            )
        });
    }
    if !opts.audio_only {
        log(format!(
            "  Pass 1 complete: {asset_processed} assets, {} blocks in cache",
            parsed_cache.blocks.len()
        ));
        // Texture buffer-too-small sweep: validate EVERY texture sub-resource in
        // every parsed block's entry table — including ones with no ASET entry,
        // which Pass 1 never dispatches. This is the world-load livelock site.
        log("  Texture sweep: scanning all parsed-block texture sub-resources for buffer-too-small...");
        sweep_texture_buffers(&parsed_cache, &dispatched_textures, opts.rainbow, &mut report);
        if report.texture_buffer_too_small > 0 {
            log(format!(
                "  Texture sweep: {} BUFFER_TOO_SMALL texture(s) found",
                report.texture_buffer_too_small
            ));
        }
    }

    // Pass 2: audio (wavebank then soundbank)
    if !opts.skip_audio {
        log(format!(
            "  Pass 2: loading {audio_total} audio assets (wavebank + soundbank)..."
        ));
        let wb_opts = WavebankConsumeOptions {
            audios_dir: opts.audios_dir,
            language: opts.language,
            clip_pws_map: opts.clip_pws_map.as_ref(),
        };
        let audio_entries: Vec<_> = all_entries
            .iter()
            .filter(|e| e.type_id == TYPE_ID_WAVEBANK || e.type_id == TYPE_ID_SOUNDBANK)
            .collect();

        let mut audio_done = 0usize;
        for entry in audio_entries {
            let Some((parsed, label)) = get_parsed_for_entry(
                entry,
                base_wad,
                patch_wad,
                &raw_blocks,
                &parsed_cache,
                &mut report,
            ) else {
                continue;
            };

            let type_hash = if entry.type_id == TYPE_ID_WAVEBANK {
                TYPE_HASH_WAVEBANK
            } else {
                TYPE_HASH_SOUNDBANK
            };

            let container =
                match get_container_by_type_hash(&parsed, type_hash, Some(entry.asset_hash)) {
                    Some(c) => c,
                    None => continue,
                };

            let body_bytes = match extract_data_chunk(&container) {
                Some(b) => b,
                None => {
                    report.ucfx_issues.push(format!(
                        "{label}: no data chunk for type_hash 0x{type_hash:08X}"
                    ));
                    continue;
                }
            };

            let body = SafeSlice::new(body_bytes, format!("{label}/data"));

            if entry.type_id == TYPE_ID_WAVEBANK {
                match consume_wavebank_with_options(&body, entry.asset_hash, wb_opts) {
                    Ok(wb) => {
                        report.streaming_clips += wb.streaming_clip_count;
                        report.audio_stream_findings.extend(wb.stream_findings.iter().cloned());
                        report.audio_stream_notes.extend(wb.stream_notes.iter().cloned());
                        for iss in &wb.issues {
                            report
                                .ucfx_issues
                                .push(format!("wavebank 0x{:08X}: {iss}", wb.self_hash));
                        }
                        wavebanks.insert(wb.self_hash, wb);
                        report.wavebanks_loaded += 1;
                        record_type_stats(
                            &mut report,
                            TYPE_ID_WAVEBANK,
                            &ConsumeResult {
                                consumed: true,
                                ..Default::default()
                            },
                        );
                    }
                    Err(e) => {
                        report
                            .decode_errors
                            .push(format!("wavebank 0x{:08X}: {e}", entry.asset_hash));
                    }
                }
            } else {
                let resolve = |h: u32| -> bool {
                    wavebanks
                        .values()
                        .any(|wb| crate::audio::wavebank::clip_by_hash(wb, h).is_some())
                        || vd.lookup(h).is_some()
                };
                match consume_soundbank(&body, &resolve) {
                    Ok(sb) => {
                        for iss in &sb.issues {
                            report
                                .ucfx_issues
                                .push(format!("soundbank 0x{:08X}: {iss}", sb.self_hash));
                        }
                        if !sb.unresolved_hashes.is_empty() {
                            for h in &sb.unresolved_hashes {
                                report
                                    .unresolved_hashes
                                    .push(format!("0x{h:08X} (soundbank)"));
                            }
                        }
                        report.soundbanks_loaded += 1;
                        record_type_stats(
                            &mut report,
                            TYPE_ID_SOUNDBANK,
                            &ConsumeResult {
                                consumed: true,
                                ..Default::default()
                            },
                        );
                    }
                    Err(v) => report.access_violations.push(v.to_string()),
                }
            }
            report.total_assets_consumed += 1;
            audio_done += 1;
            log_every(audio_done, progress_every.min(10), || {
                format!(
                    "  Pass 2: {audio_done}/{audio_total} audio assets ({} wavebanks, {} soundbanks)",
                    report.wavebanks_loaded, report.soundbanks_loaded
                )
            });
        }
        log(format!(
            "  Pass 2 complete: {} wavebanks, {} soundbanks",
            report.wavebanks_loaded, report.soundbanks_loaded
        ));
    }

    // Pass 3: cross-reference resolution (placement/model/texture refs → ASET)
    if !xref_sources.is_empty() {
        log(format!(
            "  Pass 3: checking {} cross-references...",
            xref_sources.len()
        ));
    }
    // The engine resolves a ref to ANY loaded resource, not just top-level ASET
    // assets: a MTRL/model ref commonly names a texture EMBEDDED in a block's own
    // entry table (resolved there, not via ASET). So a hash is "present" if it is a
    // top-level ASET asset (base/patch/aux) OR the name_hash of any parsed block's
    // entry. Without this the validator false-reports every embedded sub-resource.
    let block_internal_hashes: HashSet<u32> = parsed_cache
        .blocks
        .values()
        .flat_map(|p| p.entries.iter().map(|e| e.name_hash))
        .collect();
    for (h, sources) in &xref_sources {
        report.xref_checks += 1;
        if !loaded_hashes.contains(h)
            && !aux_aset_hashes.contains(h)
            && !block_internal_hashes.contains(h)
        {
            report.xref_unresolved += 1;
            // Name every referencing model/block so a corrupt MTRL hash array is traceable to ALL
            // its sources, not just the first found — the fan-in is what says how much breaks.
            let mut named: Vec<&str> = sources.iter().map(|s| s.as_str()).collect();
            named.sort_unstable();
            let shown = named.iter().take(4).copied().collect::<Vec<_>>().join(", ");
            let more = if named.len() > 4 {
                format!(" (+{} more)", named.len() - 4)
            } else {
                String::new()
            };
            report
                .unresolved_hashes
                .push(format!("0x{h:08X} (xref from {shown}{more})"));
        }
    }

    if report.xref_checks > 0 {
        log(format!(
            "  Pass 3 complete: {} resolved, {} unresolved",
            report.xref_checks - report.xref_unresolved,
            report.xref_unresolved
        ));
        // F7 measurement: the fan-in distribution. A shared texture (fan-in > 1) is one whose
        // replacement is a collateral reskin — the M0006 case. Reported so the shape is visible
        // rather than assumed; the survey test cross-tabulates it against M0009's predicate.
        let shared = xref_sources.values().filter(|v| v.len() > 1).count();
        let max_fan = xref_sources.values().map(|v| v.len()).max().unwrap_or(0);
        log(format!(
            "  Pass 3 fan-in: {shared} referenced hash(es) are SHARED by >1 asset (max fan-in {max_fan})"
        ));
    }
    report.xref_fan_in = xref_sources;

    Ok(report)
}

/// Engine-accurate buffer-too-small sweep over EVERY parsed block.
///
/// The engine's per-sub-resource create (worker thread) instantiates the full DXT
/// mip chain from the texture's DIMENSIONS (`dxt_mip_count` down to 4x4) and reads
/// that many bytes from BODY; a BODY shorter than that chain over-reads →
/// `STATUS_BUFFER_TOO_SMALL` → the `STATE_WAITFORSTREAMING` world-load livelock.
/// Pass 1 only dispatches ASET-referenced containers, so a texture that is its own
/// entry-table row but has no ASET entry (incl. the converter's Python-path
/// ECS-layer-embedded textures) is never checked. This walks every block's entry
/// table and validates each `TYPE_HASH_TEXTURE` sub-resource, deduping against the
/// ones Pass 1 already covered.
fn sweep_texture_buffers(
    parsed_cache: &ParsedBlockCache,
    dispatched: &HashSet<(BlockKey, u32)>,
    rainbow: Option<&RainbowTable>,
    report: &mut SimulateReport,
) {
    for (key, parsed) in &parsed_cache.blocks {
        for (i, entry) in parsed.entries.iter().enumerate() {
            if entry.type_hash != TYPE_HASH_TEXTURE {
                continue;
            }
            if dispatched.contains(&(key.clone(), entry.name_hash)) {
                continue; // already validated by Pass 1's consume_texture
            }
            let Some(container) = parsed.containers.get(i) else {
                continue;
            };
            let Some(info) = extract_chunk_body(container, b"INFO") else {
                continue;
            };
            // Same body precedence as consume_texture (texture.rs).
            let Some(body) = extract_chunk_body(container, b"BODY")
                .or_else(|| extract_chunk_body(container, b"DXT1"))
                .or_else(|| extract_chunk_body(container, b"data"))
            else {
                continue;
            };
            let label = match rainbow.and_then(|rt| rt.resolve(entry.name_hash)) {
                Some(name) => format!(
                    "texture 0x{:08X} ({name}) [block {} entry {i}]",
                    entry.name_hash, key.block_idx
                ),
                None => format!(
                    "texture 0x{:08X} [block {} entry {i}]",
                    entry.name_hash, key.block_idx
                ),
            };
            if let Some(msg) = texture_buffer_too_small(&info, body.len(), &label) {
                report.texture_buffer_too_small += 1;
                report
                    .texture_buffer_issues
                    .push(format!("BUFFER_TOO_SMALL: {msg}"));
            }
        }
    }
}

/// Entries whose blocks we prefetch before consumption passes.
fn entries_for_prefetch(
    all_entries: &[ResolvedAset],
    opts: &SimulateOptions<'_>,
) -> Vec<ResolvedAset> {
    let mut out = Vec::new();
    if !opts.audio_only {
        let mut n = 0usize;
        for entry in all_entries {
            if entry.type_id == TYPE_ID_WAVEBANK || entry.type_id == TYPE_ID_SOUNDBANK {
                continue;
            }
            if opts.asset_limit > 0 && n >= opts.asset_limit {
                break;
            }
            out.push(entry.clone());
            n += 1;
        }
    }
    if !opts.skip_audio {
        for entry in all_entries {
            if entry.type_id == TYPE_ID_WAVEBANK || entry.type_id == TYPE_ID_SOUNDBANK {
                out.push(entry.clone());
            }
        }
    }
    out
}

fn get_parsed_for_entry<'a>(
    entry: &ResolvedAset,
    base_wad: Option<&Path>,
    patch_wad: Option<&Path>,
    raw_blocks: &HashMap<BlockKey, Result<Vec<u8>, String>>,
    parsed_cache: &'a ParsedBlockCache,
    report: &mut SimulateReport,
) -> Option<(&'a ParsedBlock, String)> {
    let key = block_key_for_entry(entry, base_wad, patch_wad)?;
    let block_idx = key.block_idx;

    if let Some(Err(e)) = raw_blocks.get(&key) {
        report
            .access_violations
            .push(format!("block {block_idx} decompress: {e}"));
        return None;
    }

    let parsed = parsed_cache.blocks.get(&key)?;
    let label = format!("block[{block_idx}] hash=0x{:08X}", entry.asset_hash);
    Some((parsed, label))
}

fn resolve_type_hash(parsed: &ParsedBlock, entry: &ResolvedAset) -> u32 {
    // The engine's resident asset map is keyed by name hash, and loading an entry whose hash is
    // already present OVERWRITES the earlier one. So when a block carries two assets under one
    // name hash — resident_P000_Q3 holds a BINN asset (idx 816) and the real fxdict (idx 5889)
    // both at 0x86BF6C5B — the one the game actually resolves is the LAST loaded, not the first.
    // Walk in reverse to be faithful to that overwrite; picking the first consumed the wrong asset
    // and flagged the stock fxdict as "missing INFO/DICT".
    for e in parsed.entries.iter().rev() {
        if e.name_hash == entry.asset_hash {
            return e.type_hash;
        }
    }
    type_hash_for_type_id(entry.type_id).unwrap_or(0)
}

fn dispatch_consume(
    type_id: u32,
    type_hash: u32,
    asset_hash: u32,
    container: &[u8],
    data_body: Option<&[u8]>,
    label: &str,
) -> ConsumeResult {
    let mut result = match type_hash {
        TYPE_HASH_WATERMAP => consume_watermap(container, data_body, label),
        TYPE_HASH_FX_DICTIONARY => consume_fxdict(container, data_body, label),
        _ => match type_id {
            TYPE_ID_MODEL | TYPE_ID_LOWRES_TERRAIN | TYPE_ID_TERRAIN_MESH => {
                consume_model(container, data_body, label)
            }
            TYPE_ID_TEXTURE => consume_texture(container, data_body, label),
            TYPE_ID_LAYER => consume_layer(container, data_body, label),
            TYPE_ID_SCRIPT => consume_script(container, data_body, label),
            TYPE_ID_ANIMATION => consume_animation(container, data_body, label),
            TYPE_ID_STANCE => consume_action_table(asset_hash, container, data_body, label),
            TYPE_ID_MATERIAL_PARAMS => consume_material(container, data_body, label),
            TYPE_ID_FX_DICTIONARY => consume_fxdict(container, data_body, label),
            TYPE_ID_WORLD_ENTITY_DATA => consume_structural(container, data_body, label),
            _ => consume_structural(container, data_body, label),
        },
    };
    // Engine-verified per-chunk structural invariants (PTCH/INST/PTMS record
    // alignment, POFF/PTYP min-size, PHY2 Havok magic), applied to any container.
    let inv = crate::chunk_invariants::validate_chunk_invariants(container, label);
    result.structural_advisory += inv.violations;
    result.issues.extend(inv.issues);
    // Registry-driven flag: any tag the engine dispatches on but we have not yet
    // validated as a WAD chunk (or that belongs to a non-UCFX subsystem) gets a
    // "requires deeper investigation" entry, regardless of asset type.
    result
        .needs_investigation
        .extend(scan_needs_investigation(container, label));
    result
}

/// Walk a UCFX container's descriptor tags and flag any whose registry status is
/// `NeedsInvestigation` (deduped per tag). See `mercs2_formats::tag_registry`.
fn scan_needs_investigation(container: &[u8], label: &str) -> Vec<String> {
    use mercs2_formats::ffcs::read_u32_le;
    use mercs2_formats::tag_registry;

    let mut out = Vec::new();
    if container.len() < 20 || &container[0..4] != b"UCFX" {
        return out;
    }
    let n_desc = read_u32_le(container, 16) as usize;
    let max_desc = container.len().saturating_sub(20) / 20;
    if n_desc > max_desc {
        return out;
    }
    let mut seen = std::collections::HashSet::new();
    for i in 0..n_desc {
        let row = 20 + i * 20;
        if row + 4 > container.len() {
            break;
        }
        let mut tag = [0u8; 4];
        tag.copy_from_slice(&container[row..row + 4]);
        if !seen.insert(tag) {
            continue;
        }
        if let Some(info) = tag_registry::needs_investigation(tag) {
            let disp = String::from_utf8_lossy(&tag);
            let note = if info.note.is_empty() {
                "no invariant recorded"
            } else {
                info.note
            };
            out.push(format!(
                "{label}: tag '{disp}' ({}) present — requires deeper investigation: {note}",
                info.subsystem.label()
            ));
        }
    }
    out
}

fn record_type_stats(report: &mut SimulateReport, type_id: u32, result: &ConsumeResult) {
    let stats = report
        .assets_by_type
        .entry(type_id)
        .or_insert_with(|| TypeStats {
            type_id,
            type_name: type_name(type_id).to_string(),
            ..Default::default()
        });
    if result.consumed {
        stats.consumed += 1;
    }
    stats.issues += result.issues.len();
}

pub fn print_simulate_report(report: &SimulateReport, rainbow: Option<&crate::names::RainbowTable>) {
    println!(
        "{}",
        "╔══════════════════════════════════════════════════════════════╗".bright_cyan()
    );
    println!(
        "{}",
        "║              ENGINE CONSUMPTION SIMULATION                   ║".bright_cyan()
    );
    println!(
        "{}",
        "╚══════════════════════════════════════════════════════════════╝".bright_cyan()
    );
    println!();
    println!(
        "  Overlay ASET entries: {}",
        report.overlay_total_aset.to_string().bright_white()
    );
    println!(
        "  Assets consumed:      {}",
        report.total_assets_consumed.to_string().bright_white()
    );
    println!(
        "  Wavebanks loaded:     {}",
        report.wavebanks_loaded.to_string().bright_white()
    );
    println!(
        "  Soundbanks loaded:    {}",
        report.soundbanks_loaded.to_string().bright_white()
    );
    if report.streaming_clips > 0 {
        println!(
            "  Streaming clips:      {}{}",
            report.streaming_clips.to_string().bright_white(),
            if report.has_audios_dir {
                String::new()
            } else {
                // Not decoded, and NOT a defect: streaming clips stream from the game's audio at
                // runtime. Hedge like the no-base-wad case rather than faulting on a missing input.
                " (not decoded — no --audios-dir; they stream from the game at runtime)"
                    .dimmed()
                    .to_string()
            }
        );
    }
    if report.pws_files_found > 0 {
        println!(
            "  PWS files:            {} validated / {}",
            report.pws_files_validated.to_string().bright_white(),
            report.pws_files_found
        );
    }
    if report.xref_checks > 0 {
        println!(
            "  Cross-refs:           {} resolved, {} unresolved",
            (report.xref_checks - report.xref_unresolved).to_string().bright_white(),
            report.xref_unresolved
        );
    }
    if report.placements_checked > 0 || report.position_violations > 0 {
        println!(
            "  Placements checked:   {}",
            report.placements_checked.to_string().bright_white()
        );
        if report.position_violations > 0 {
            println!(
                "  Position violations:  {}",
                report.position_violations.to_string().red().bold()
            );
        } else {
            println!(
                "  Position violations:  {}",
                "0".green()
            );
        }
    }
    if report.flgs_placements_checked > 0 {
        println!(
            "  Flgs placements:      {}",
            report.flgs_placements_checked.to_string().bright_white()
        );
    }
    if report.vertex_violations > 0 {
        println!(
            "  Vertex violations:    {}",
            report.vertex_violations.to_string().red().bold()
        );
    }
    if report.bounds_violations > 0 {
        println!(
            "  Bounds violations:    {}",
            report.bounds_violations.to_string().red().bold()
        );
    }
    if report.structural_violations > 0 {
        println!(
            "  Structural violations:{}",
            report.structural_violations.to_string().red().bold()
        );
    }
    if report.ecs_float_violations > 0 {
        println!(
            "  ECS float (differential-only): {}  (component-field NaN/Inf; retail itself carries these — compare vs retail oracle via ecs_diff_issues in --json-output; NOT a defect on its own)",
            report.ecs_float_violations.to_string().yellow()
        );
    }
    // Heuristic checks (unverified offsets/strides) — advisory, excluded from the
    // verdict. They false-positive on WADs that load fine in-game.
    for (name, n) in [
        ("Vertex (advisory, heuristic)    ", report.vertex_advisory),
        ("Bounds (advisory, heuristic)    ", report.bounds_advisory),
        ("Structural (advisory, heuristic)", report.structural_advisory as usize),
        ("flgs pos (advisory, heuristic)  ", report.position_advisory),
    ] {
        if n > 0 {
            println!("  {name}: {}  (not fatal)", n.to_string().yellow());
        }
    }
    println!();

    if !report.needs_investigation.is_empty() {
        // Dedup by message (per-tag text is identical apart from the asset label,
        // which we strip so a tag shows once with an example occurrence).
        let mut by_tag: std::collections::BTreeMap<&str, (usize, &str)> =
            std::collections::BTreeMap::new();
        for msg in &report.needs_investigation {
            // message form: "<label>: tag '<X>' (...) present — ..."
            if let Some(idx) = msg.find(": tag '") {
                let key = &msg[idx + 2..]; // from "tag '..."
                let e = by_tag.entry(key).or_insert((0, msg.as_str()));
                e.0 += 1;
            }
        }
        println!(
            "  {} {} distinct tag(s) ({} occurrence(s))",
            "REQUIRES DEEPER INVESTIGATION:".magenta().bold(),
            by_tag.len(),
            report.needs_investigation.len()
        );
        for (key, (count, _)) in by_tag.iter().take(40) {
            println!("    {} x{}", key.magenta(), count);
        }
        if by_tag.len() > 40 {
            println!("    ... and {} more distinct tags", by_tag.len() - 40);
        }
        println!();
    }

    if !report.dlc_texture_provenance.is_empty() {
        println!(
            "  {} {} patch-model material diffuse(s) bind a base texture not shipped by the patch",
            "DLC TEXTURE-PROVENANCE (advisory, render-correctness):".yellow().bold(),
            report.dlc_texture_provenance.len()
        );
        for m in report.dlc_texture_provenance.iter().take(40) {
            println!("    {}", m.yellow());
        }
        if report.dlc_texture_provenance.len() > 40 {
            println!(
                "    ... and {} more",
                report.dlc_texture_provenance.len() - 40
            );
        }
        println!("    (not fatal — flags fallback-render risk in menu/wardrobe scenes)");
        println!();
    }

    if !report.assets_by_type.is_empty() {
        println!("  {}", "ASSETS BY TYPE:".bright_white().bold());
        let mut types: Vec<_> = report.assets_by_type.values().collect();
        types.sort_by_key(|t| t.type_id);
        for t in &types {
            println!(
                "    type_id {:2} {:16} consumed={:5} issues={}",
                t.type_id, t.type_name, t.consumed, t.issues
            );
        }
        println!();
    }

    if !report.access_violations.is_empty() {
        println!(
            "  {} {}",
            "ACCESS VIOLATIONS:".red().bold(),
            report.access_violations.len()
        );
        for v in report.access_violations.iter().take(20) {
            println!("    {}", v.red());
        }
        if report.access_violations.len() > 20 {
            println!("    ... and {} more", report.access_violations.len() - 20);
        }
        println!();
    }

    if !report.decode_errors.is_empty() {
        println!(
            "  {} {}",
            "DECODE ERRORS:".red().bold(),
            report.decode_errors.len()
        );
        for e in report.decode_errors.iter().take(20) {
            println!("    {}", e.red());
        }
        if report.decode_errors.len() > 20 {
            println!("    ... and {} more", report.decode_errors.len() - 20);
        }
        println!();
    }

    if !report.unresolved_hashes.is_empty() {
        if report.has_base_wad {
            println!(
                "  {} {}",
                "UNRESOLVED HASHES:".red().bold(),
                report.unresolved_hashes.len()
            );
        } else {
            println!(
                "  {} {} (no --base-wad; these likely resolve in vz.wad)",
                "UNRESOLVED HASHES:".yellow().bold(),
                report.unresolved_hashes.len()
            );
        }
        for h_str in report.unresolved_hashes.iter().take(15) {
            let annotated = if let Some(rt) = rainbow {
                if let Some(hex_part) = h_str.split_whitespace().next() {
                    let hex_clean = hex_part.trim_start_matches("0x");
                    if let Ok(val) = u32::from_str_radix(hex_clean, 16) {
                        if let Some(name) = rt.resolve(val) {
                            format!("{h_str} → {name}")
                        } else {
                            h_str.clone()
                        }
                    } else {
                        h_str.clone()
                    }
                } else {
                    h_str.clone()
                }
            } else {
                h_str.clone()
            };
            println!("    {}", annotated.yellow());
        }
        if report.unresolved_hashes.len() > 15 {
            println!("    ... and {} more", report.unresolved_hashes.len() - 15);
        }
        println!();
    }

    if report.texture_buffer_too_small > 0 {
        println!(
            "  {} {} texture sub-resource(s) — the world-load streaming livelock",
            "BUFFER_TOO_SMALL:".red().bold(),
            report.texture_buffer_too_small
        );
        // Headline — print every one untruncated; this is the fix target.
        for m in &report.texture_buffer_issues {
            println!("    {}", m.red());
        }
        println!();
    }

    if !report.audio_stream_findings.is_empty() {
        println!(
            "  {} {}",
            "AUDIO STREAMS:".red().bold(),
            report.audio_stream_findings.len()
        );
        for f in &report.audio_stream_findings {
            println!("    {}", f.red());
        }
        println!();
    }

    if !report.audio_stream_notes.is_empty() {
        println!(
            "  {} {}",
            "AUDIO STREAMS NOT CHECKED:".yellow().bold(),
            report.audio_stream_notes.len()
        );
        for n in &report.audio_stream_notes {
            println!("    {}", n.dimmed());
        }
        println!();
    }

    if !report.ucfx_issues.is_empty() {
        println!(
            "  {} {}",
            "UCFX / FORMAT:".yellow().bold(),
            report.ucfx_issues.len()
        );
        for u in report.ucfx_issues.iter().take(15) {
            println!("    {}", u.dimmed());
        }
        if report.ucfx_issues.len() > 15 {
            println!("    ... and {} more", report.ucfx_issues.len() - 15);
        }
        println!();
    }

    let findings = fatal_findings(report);
    if findings.is_empty() {
        println!("  {} no fatal findings.", "CONSUMPTION:".green().bold());
    } else {
        println!(
            "  {} {} — engine would likely fault or misbehave loading this WAD.",
            "CONSUMPTION:".red().bold(),
            findings.join(", ")
        );
    }
    println!();
}

/// Every fatal category of `report`, as `"<count> <category>"`; empty when nothing is fatal. The
/// advisory results (`*_advisory`, `needs_investigation`, `dlc_texture_provenance`,
/// `ecs_float_violations`) are never listed, and unresolved hashes only with a base WAD.
pub fn fatal_findings(report: &SimulateReport) -> Vec<String> {
    let fatal_ucfx = report
        .ucfx_issues
        .iter()
        .filter(|u| u.contains("codec 0x05") || u.contains("codec 0x01") || u.contains("XMA"))
        .count()
        + report.audio_stream_findings.len();
    // NOTE: ecs_float_violations is intentionally NOT fatal — without per-field
    // world-position semantics it false-positives on retail-valid non-Transform
    // Vec3/Blob32 fields (e.g. Road@0x0 ref data). Use it differentially vs a
    // retail oracle (tools/diff_ecs_violations.py) to find DLC-specific deltas.
    let unresolved = if report.has_base_wad { report.unresolved_hashes.len() } else { 0 };
    [
        (report.access_violations.len(), "access violation", "access violations"),
        (report.decode_errors.len(), "decode error", "decode errors"),
        (report.texture_buffer_too_small, "texture buffer too small", "texture buffers too small"),
        (report.position_violations, "position violation", "position violations"),
        (report.vertex_violations, "vertex violation", "vertex violations"),
        (report.bounds_violations, "bounds violation", "bounds violations"),
        (report.structural_violations as usize, "structural violation", "structural violations"),
        (unresolved, "unresolved hash", "unresolved hashes"),
        (fatal_ucfx, "fatal audio issue", "fatal audio issues"),
    ]
    .into_iter()
    .filter(|&(n, _, _)| n > 0)
    .map(|(n, one, many)| crate::verdict::count(n, one, many))
    .collect()
}

pub fn simulate_exit_code(report: &SimulateReport) -> i32 {
    if fatal_findings(report).is_empty() {
        0
    } else {
        1
    }
}

/// Load clip_hash → pws filename from manifest JSON (first candidate per clip).
pub fn load_clip_pws_map(manifest_path: &Path) -> Option<std::collections::HashMap<u32, String>> {
    let text = std::fs::read_to_string(manifest_path).ok()?;
    let root: serde_json::Value = serde_json::from_str(&text).ok()?;
    let clips = root.get("clips")?.as_array()?;
    let mut map = std::collections::HashMap::new();
    for clip in clips {
        let hash = clip.get("clip_hash")?.as_u64()? as u32;
        if let Some(cands) = clip.get("pws_candidates").and_then(|c| c.as_array()) {
            if let Some(first) = cands.first().and_then(|v| v.as_str()) {
                map.entry(hash).or_insert_with(|| first.to_string());
            }
        }
    }
    if map.is_empty() {
        None
    } else {
        Some(map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_stats_default() {
        let stats = TypeStats::default();
        assert_eq!(stats.type_id, 0);
        assert!(stats.type_name.is_empty());
        assert_eq!(stats.consumed, 0);
        assert_eq!(stats.issues, 0);
    }

    #[test]
    fn type_stats_construction() {
        let stats = TypeStats {
            type_id: 42,
            type_name: "Model".to_string(),
            consumed: 100,
            issues: 5,
        };

        assert_eq!(stats.type_id, 42);
        assert_eq!(stats.type_name, "Model");
        assert_eq!(stats.consumed, 100);
        assert_eq!(stats.issues, 5);
    }

    #[test]
    fn simulate_report_default() {
        let report = SimulateReport::default();
        assert!(report.access_violations.is_empty());
        assert!(report.decode_errors.is_empty());
        assert!(report.unresolved_hashes.is_empty());
        assert!(report.ucfx_issues.is_empty());
        assert_eq!(report.wavebanks_loaded, 0);
        assert_eq!(report.soundbanks_loaded, 0);
        assert_eq!(report.total_assets_consumed, 0);
        assert_eq!(report.texture_buffer_too_small, 0);
        assert!(!report.has_base_wad);
    }

    #[test]
    fn simulate_options_default() {
        let opts = SimulateOptions::default();
        assert!(opts.audios_dir.is_none());
        assert!(opts.language.is_none());
        assert!(opts.clip_pws_map.is_none());
        assert!(!opts.skip_audio);
        assert!(!opts.audio_only);
        assert_eq!(opts.asset_limit, 0);
        assert_eq!(opts.progress_interval, 100);
        assert_eq!(opts.jobs, 0);
        assert!(opts.rainbow.is_none());
        assert!(opts.aux_wads.is_empty());
    }

    #[test]
    fn simulate_exit_code_clean() {
        let report = SimulateReport::default();
        assert_eq!(simulate_exit_code(&report), 0);
    }

    #[test]
    fn simulate_exit_code_has_issues() {
        let mut report = SimulateReport::default();
        report.access_violations.push("test violation".to_string());
        assert_eq!(simulate_exit_code(&report), 1);
    }

    #[test]
    fn simulate_exit_code_decode_errors() {
        let mut report = SimulateReport::default();
        report.decode_errors.push("codec error".to_string());
        assert_eq!(simulate_exit_code(&report), 1);
    }

    #[test]
    fn simulate_exit_code_texture_too_small() {
        let mut report = SimulateReport::default();
        report.texture_buffer_too_small = 1;
        assert_eq!(simulate_exit_code(&report), 1);
    }

    #[test]
    fn simulate_exit_code_position_violations() {
        let mut report = SimulateReport::default();
        report.position_violations = 5;
        assert_eq!(simulate_exit_code(&report), 1);
    }

    #[test]
    fn simulate_exit_code_vertex_violations() {
        let mut report = SimulateReport::default();
        report.vertex_violations = 3;
        assert_eq!(simulate_exit_code(&report), 1);
    }

    #[test]
    fn simulate_exit_code_bounds_violations() {
        let mut report = SimulateReport::default();
        report.bounds_violations = 2;
        assert_eq!(simulate_exit_code(&report), 1);
    }

    #[test]
    fn simulate_exit_code_structural_violations() {
        let mut report = SimulateReport::default();
        report.structural_violations = 1;
        assert_eq!(simulate_exit_code(&report), 1);
    }

    #[test]
    fn simulate_exit_code_unresolved_xref_with_base() {
        let mut report = SimulateReport::default();
        report.has_base_wad = true;
        report.unresolved_hashes.push("0x12345678".to_string());
        assert_eq!(simulate_exit_code(&report), 1);
    }

    #[test]
    fn simulate_exit_code_unresolved_xref_without_base() {
        let mut report = SimulateReport::default();
        report.has_base_wad = false;
        report.unresolved_hashes.push("0x12345678".to_string());
        // Should not fail without base_wad
        assert_eq!(simulate_exit_code(&report), 0);
    }

    #[test]
    fn simulate_exit_code_fatal_ucfx_codec() {
        let mut report = SimulateReport::default();
        report.ucfx_issues.push("unsupported codec 0x05".to_string());
        assert_eq!(simulate_exit_code(&report), 1);
    }

    #[test]
    fn simulate_exit_code_xma_issue() {
        let mut report = SimulateReport::default();
        report.ucfx_issues.push("XMA codec not supported".to_string());
        assert_eq!(simulate_exit_code(&report), 1);
    }

    #[test]
    fn simulate_exit_code_multiple_issues() {
        let mut report = SimulateReport::default();
        report.access_violations.push("access".to_string());
        report.decode_errors.push("decode".to_string());
        report.vertex_violations = 10;
        assert_eq!(simulate_exit_code(&report), 1);
    }

    #[test]
    fn fatal_findings_clean_is_empty() {
        assert!(fatal_findings(&SimulateReport::default()).is_empty());
    }

    #[test]
    fn fatal_findings_names_every_fatal_category_with_its_count() {
        let report = SimulateReport {
            access_violations: vec!["a".into()],
            decode_errors: vec!["d".into(), "e".into()],
            texture_buffer_too_small: 1,
            position_violations: 2,
            vertex_violations: 1,
            bounds_violations: 3,
            structural_violations: 1,
            has_base_wad: true,
            unresolved_hashes: vec!["0x1".into(), "0x2".into()],
            ucfx_issues: vec!["codec 0x01 (XMA) on PC build".into(), "harmless".into()],
            audio_stream_findings: vec!["wavebank 0x1 (stream music.pws): music.pws is not in Audios".into()],
            ..Default::default()
        };
        assert_eq!(
            fatal_findings(&report),
            [
                "1 access violation",
                "2 decode errors",
                "1 texture buffer too small",
                "2 position violations",
                "1 vertex violation",
                "3 bounds violations",
                "1 structural violation",
                "2 unresolved hashes",
                "2 fatal audio issues",
            ]
        );
    }

    #[test]
    fn fatal_findings_leaves_out_advisories_and_baseless_unresolved_hashes() {
        let report = SimulateReport {
            unresolved_hashes: vec!["0x1".into()],
            vertex_advisory: 4,
            bounds_advisory: 4,
            structural_advisory: 4,
            position_advisory: 4,
            ecs_float_violations: 4,
            needs_investigation: vec!["x: tag 'ABCD'".into()],
            dlc_texture_provenance: vec!["m".into()],
            ucfx_issues: vec!["harmless".into()],
            ..Default::default()
        };
        assert!(fatal_findings(&report).is_empty(), "{:?}", fatal_findings(&report));
        assert_eq!(simulate_exit_code(&report), 0);
    }

    #[test]
    fn type_stats_serializes() {
        let stats = TypeStats {
            type_id: 10,
            type_name: "Texture".to_string(),
            consumed: 50,
            issues: 2,
        };

        let json = serde_json::to_string(&stats);
        assert!(json.is_ok());
        let json_str = json.unwrap();
        assert!(json_str.contains("\"type_id\":10"));
        assert!(json_str.contains("\"consumed\":50"));
    }

    #[test]
    fn simulate_report_serializes() {
        let mut report = SimulateReport::default();
        report.total_assets_consumed = 100;
        report.wavebanks_loaded = 5;

        let json = serde_json::to_string(&report);
        assert!(json.is_ok());
        let json_str = json.unwrap();
        assert!(json_str.contains("\"total_assets_consumed\":100"));
        assert!(json_str.contains("\"wavebanks_loaded\":5"));
    }

    #[test]
    fn simulate_report_with_errors() {
        let mut report = SimulateReport::default();
        report.access_violations.push("violation1".to_string());
        report.access_violations.push("violation2".to_string());
        report.decode_errors.push("error1".to_string());

        assert_eq!(report.access_violations.len(), 2);
        assert_eq!(report.decode_errors.len(), 1);
        assert_eq!(simulate_exit_code(&report), 1);
    }

    #[test]
    fn type_stats_accumulation() {
        let mut map: HashMap<u32, TypeStats> = HashMap::new();
        map.insert(
            10,
            TypeStats {
                type_id: 10,
                type_name: "Model".to_string(),
                consumed: 50,
                issues: 3,
            },
        );
        map.insert(
            20,
            TypeStats {
                type_id: 20,
                type_name: "Texture".to_string(),
                consumed: 100,
                issues: 5,
            },
        );

        assert_eq!(map.len(), 2);
        assert_eq!(map[&10].consumed, 50);
        assert_eq!(map[&20].consumed, 100);
    }
}

