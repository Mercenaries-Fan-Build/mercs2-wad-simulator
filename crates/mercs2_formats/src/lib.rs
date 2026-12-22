//! Asset-format layer for the Mercenaries 2 modernization project: readers, writers and authoring
//! tools for the game's WAD/sges/UCFX container stack and everything inside it.
//!
//! No rendering, no simulation, no I/O policy — just format code, reverse-engineered from the
//! retail PC build and its console siblings. The dependencies are `flate2`, `gltf` (the import
//! readers) and `loadprobe` (`load_ladder`); the `ps3_*` DLC decrypt chain additionally links
//! `aes` + `cmac`.
//!
//! # Getting bytes out of a WAD
//!
//! The archive path is always the same three steps: read the FFCS tables, inflate the block an
//! asset lives in, then walk the UCFX containers inside it.
//!
//! ```no_run
//! use std::fs::File;
//! use mercs2_formats::{ffcs, hash, texture};
//!
//! let mut f = File::open("vz.wad")?;
//! let size = f.metadata()?.len();
//! let archive = ffcs::load_ffcs_archive(&mut f, size)?;   // INDX + ASET + PTHS + endian
//!
//! let name = hash::pandemic_hash_m2("pmc_hum_mattias_v2_dm");
//! let tex = texture::extract_texture(&mut f, &archive, name)?;   // raw DXT/BC, wgpu-ready
//! println!("{}x{} {:?}, {} mips", tex.width, tex.height, tex.format, tex.mip_count);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! For anything the `extract_*` helpers don't cover, do it by hand:
//! [`sges::decompress_block`] → [`ucfx::walk_decompressed_block`] →
//! [`ucfx::get_container_by_type_hash`] → the decoder for that asset type.
//!
//! # Module map
//!
//! **Archive / container**
//! - [`ffcs`] — FFCS WAD header + `INDX`/`ASET`/`PTHS` tables (LE on the PC bake, BE on console).
//! - [`sges`] — segmented-deflate block decompression/compression; whole-block and head-only reads.
//! - [`ucfx`] — UCFX descriptor-tree walk, chunk-body extraction, container `CSUM` verification.
//! - [`chunk_validate`], [`tags`], [`tag_registry`] — chunk-layout validators; the tag enum; the
//!   registry of all 232 FourCCs the engine dispatches on.
//! - [`types`], [`aset_type_ids`] — ASET `type_id` / UCFX `type_hash` constants and the map between.
//! - [`hash`], [`crc32`] — Pandemic FNV-1a name hashing; the `CSUM` CRC-32 (init 0, no final XOR).
//! - [`schema`], [`safe_slice`] — `COMP`/`schm` reflection records; bounds-checked byte buffer.
//!
//! **Assets**
//! - [`texture`], [`texsize`] — `MTRL` materials, per-group material binding, texture containers →
//!   raw DXT/BC (incl. hi-res mip assembly); the shared mip-chain sizing rule.
//! - [`skeleton`], [`havok`], [`anim`], [`animgroup`], [`anim_select`] — `HIER` rest pose; the
//!   little-endian Havok 5.5 packfile reader (`PHY2` collision); `hkaAnimation` clip decode; the
//!   `animation` block; the engine's data-driven clip picker.
//! - [`anim_container`] — the `animation` asset container, read and written byte-identically:
//!   `info`/`data`/`trnm`/`evnt` Havok clips and `MANM`/`MINF`/`TRCK` keyframe animations.
//! - [`terrain`], [`placement`], [`world_index`], [`world`] — low-res terrain; `layers_static`
//!   placements; the Layer-1 world block index that feeds streaming; world spatial constants.
//! - [`terrainmesh`] — the 400 hi-res terrain cells (`0x7C569307`): byte-exact decode/encode,
//!   vertical displacement with normal/tangent/bounds recompute, triangle-strip codec, collision
//!   rebuild; [`scrub`] — the ground-cover instances beside them, kept on the edited ground.
//! - [`model`] — the static/skinned model container (`INFO`, `HIER`, `MTRL`, `BSHP`, `SEGM`, `PHY2`,
//!   `GEOM` with `MESH`/`SKIN` groups) and its `GEOM`-only LOD blocks: typed decode, byte-identical
//!   encode.
//! - [`tiny_model`] — the TINY far-distance stand-in model container: full decode, byte-identical
//!   encode.
//! - [`facefx`] — the `facefxactor` / `facefxanimationset` FaceFX SDK archives: face bones, the
//!   face graph and its bone poses, anim curves.
//! - [`orchestrator`], [`fxdict`], [`atmosphere`] — destruction state machines; FX dictionaries; the
//!   `Graphics.Atmosphere.*` sky/HDR parameter model.
//! - [`gfx`], [`gfx_stream`], [`gfx_tags`], [`gfx_def`], [`gfx_edit`] — Scaleform GFx/SWF movies: the
//!   feature inventory and `cfx_pack` container; the tag stream read and written byte for byte; the
//!   layout tags (placements, frames, labels, edit text, exports, imports) as stored values that write
//!   back to their bytes, and the rules retail's exporter writes them by; the definitions the player
//!   draws, read through those; a timeline's instances and the edits made to them.
//! - [`save`], [`save_write`] — the PC `.profile` save (13,404 bytes, zlib Lua payload at `0x468`).
//! - [`shader3`], [`sm3asm`] — the PC shader stores (parse, record ids, retail-layout writer) and the
//!   Shader Model 3 assembler/exact disassembler.
//!
//! **Authoring / write side**
//! - [`model_build`] — author a static model container from scratch (no donor).
//! - [`model_inject`], [`model_cubeize`] — conform novel geometry into a *real* donor container.
//!   The engine rejects a hand-built container's decl/material/shader bindings (`0x004CC064`), so
//!   the donor path is the one that ships.
//! - [`retarget`] — foreign-rig retargeting.
//! - [`placement_build`], [`patch_wad`] — append a new world placement; serialize a `vz-patch.wad`.
//! - [`dlc_input`], [`dlc_stfs`] — big-endian Xbox 360 DLC readers; STFS container + RAR extraction.
//! - [`ps3_pkg`], [`ps3_edat`], [`ps3_self`], [`ps3_klic`], [`ps3_crypto`], [`ps3_keys`] — the PS3
//!   "Blow It Up Again" DLC decrypt chain: PSN PKG → NPDRM EDAT → inner BE `SCFF` WAD, plus SCE
//!   SELF→ELF and sliding-window AES-CMAC klicensee recovery. Output feeds the same BE `dlc_input`
//!   + `ucfx` pipeline as the Xbox path.
//!
//! **Mod runtime (`m2-sdk.dll`, built by `crates/mercs2_mod_runtime`)**
//! - [`ini`], [`lua_stack`], [`shader_registry`], [`load_ladder`] — the logic behind the DLL's INI
//!   reader, its Lua argument readers, its shader registry queue and admission rules, and its load
//!   triggers, kept here so it is tested on any host.
//! - [`exe_image`], [`lua_sites`] — the game executable's sections (from a file or the mapped image);
//!   the Lua host's code sites found by signature and by `luaL_Reg` name, never by per-build address.
//! - [`fn_vectors`] — the reader of the vectors file `mercs2_probe fn-vectors` writes: the inputs and
//!   outputs of one exe function run in an emulator, for a port test to compare against.
//! - [`lua_exec`] — the result text and status rules of the DLL's chunk executor.
//! - [`shader_sites`] — the shader registry's functions, pool, ShaderLevel and 45 family vtables, found in the
//!   game image by signature and structure.
//! - [`tree_sites`] — the billboard-tree render loops the BUG-014 fix detours and repeats, found in the game
//!   image by signature and checked against the frame stores.
//! - [`display_mode_sites`], [`display_mode`] — the render state's mode-list filter, `ApplySettings`' two mode
//!   searches and the mode list's records, for the BUG-016 fix (keep every listed mode; replace the 640×480 at
//!   60 Hz fallback with the ini or desktop resolution at the refresh rate closest to 60 Hz).
//! - [`chatter_sites`] — the `ChatterSet` component's container and its lookup, add and mask functions, for a
//!   `Human.SetChatterSet` binding (PS3 v1.03 only).
//! - [`mod_runtime`] — bindings a Rust mod calls the loaded `m2-sdk.dll` through (`raw-dylib`, 32-bit
//!   Windows), so nothing of the runtime is compiled into the mod.
//!
//! # Gotchas
//!
//! - **No coordinate conversion is applied.** [`anim`] returns Havok values verbatim (right-handed,
//!   +Y up, metres). Game space is left-handed, +Y up — the RH→LH conversion belongs to the
//!   integrator, not this crate.
//! - **One Havok packfile walker.** [`anim`] reuses [`havok::parse_packfile_raw`] for the
//!   section/classname/fixup pass and only adds the animation classes. Do not re-implement it.
//! - See `README.md`, `SAVE_FORMAT.md`, and the deferred-work list in `DEFERRED.md`.
//!
//! Binaries in `src/bin/` (probes, injectors, forges) and the examples in `examples/` drive these
//! modules from the command line; `tests/wavelet_*.rs` gate the animation decoder against a live
//! x32dbg capture.

pub mod anim;
pub mod anim_container;
pub mod anim_select;
pub mod animgroup;
pub mod aset_type_ids;
pub mod atmosphere;
pub mod atmosphere_base;
pub mod bink;
pub mod char_import;
pub mod char_lower;
pub mod char_skin;
pub mod retarget;
pub mod chunk_validate;
pub mod crc32;
pub mod dlc_input;
pub mod dlc_mount;
pub mod dlc_stfs;
pub mod entrance_link;
pub mod exe_image;
pub mod donor;
pub mod facefx;
pub mod ffcs;
pub mod fn_vectors;
pub mod foliage;
pub mod font;
pub mod frame_capture;
pub mod fxdict;
pub mod game_paths;
pub mod gfx;
pub mod gfx_actions;
pub mod gfx_def;
pub mod gfx_edit;
pub mod gfx_stream;
pub mod gfx_tags;
pub mod hash;
pub mod havok;
pub mod ima;
pub mod havok_write;
pub mod ini;
pub mod keys;
pub mod lineregion;
pub mod load_ladder;
pub mod load_plan;
pub mod manm;
pub mod lua_exec;
pub mod live_reads;
pub mod lua_sites;
pub mod lua_stack;
pub mod mesh_import;
pub mod mixr;
pub mod mod_runtime;
pub mod model;
pub mod model_build;
pub mod model_cubeize;
pub mod model_inject;
pub mod mopp;
pub mod orchestrator;
pub mod patch_wad;
pub mod path;
pub mod phy2_build;
pub mod phy2_container;
pub mod phy2_moppswap;
pub mod phy2_wrapper;
pub mod physical_link;
pub mod placement;
pub mod placement_build;
pub mod pmc_sites;
pub mod prof_samples;
pub mod profd;
pub mod profiler_sites;
pub mod ps3_crypto;
pub mod ps3_edat;
pub mod ps3_keys;
pub mod ps3_klic;
pub mod ps3_pkg;
pub mod ps3_self;
pub mod safe_slice;
pub mod save;
pub mod save_lua;
pub mod save_write;
pub mod schema;
pub mod script_loader;
pub mod script_meta;
pub mod scripts_block;
pub mod scrub;
pub mod shader3;
pub mod shader_registrations;
pub mod shader_registry;
pub mod shader_sites;
pub mod sm3asm;
pub mod sges;
pub mod skeleton;
pub mod sound_table;
pub mod stringdb;
pub mod tag_registry;
pub mod tags;
pub mod terrain;
pub mod terrainmesh;
pub mod texsize;
pub mod texture;
pub mod texture_encode;
pub mod tiny_model;
pub mod tree_sites;
pub mod display_mode;
pub mod display_mode_sites;
pub mod chatter_sites;
pub mod be_to_le;
pub mod lua_scan;
pub mod luachunk;
pub mod lua_linemap;
pub mod lua_debug;
pub mod lua_proto;
pub mod lzx;
pub mod model_edit;
pub mod pws;
pub mod types;
pub mod watermap_codec;
pub mod ucfx;
mod ucfx_codec;
pub mod spawner_record;
pub mod boat_physics;
pub mod bone_controllers;
pub mod camera_car_preset;
pub mod camera_turret;
pub mod car_physics;
pub mod health;
pub mod heli_physics;
pub mod hibernation_control;
pub mod human_physics;
pub mod model_name;
pub mod physics_components;
pub mod render_node;
pub mod rotor;
pub mod seat_link;
pub mod tank_physics;
pub mod template_records;
pub mod unit_bundle;
pub mod unit_list;
pub mod veg;
pub mod template_fields;
pub mod vehicle_engines;
pub mod vehicle_part;
pub mod world;
pub mod world_index;
pub mod worldentity;
