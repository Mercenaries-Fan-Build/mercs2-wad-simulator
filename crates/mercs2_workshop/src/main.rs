//! `mercs2_workshop` — the engine's first dedicated developer tool.
//!
//! A native workshop over the SAME `mercs2_engine` renderer the game boots: browse every model /
//! texture in the install, preview them faithfully (materials, skinning, clips), inspect layers
//! (HIER, per-material draw groups, texture plates), and use them as donors for new contributions —
//! all without booting the game. See `docs/modernization/workshop_charter.md` for the
//! workbench roadmap (mission design, model import/fix, AV replacement, unlock auditing).
//!
//! Run `cargo run -p mercs2_workshop` to open the window. Every workbench action also has a
//! headless flag, so the same code paths are scriptable.
//!
//! WAD selection (applies to all modes):
//! - `--wad <path>` overrides the registry-discovered `vz.wad`.
//! - `--overlay <path>` (repeatable) opens patch WADs ON TOP of the base — the game's own
//!   `vz-patch.wad` mechanism (last-opened wins), which is how DLC-ported content (obama, sarah,
//!   the DLC world blocks) gets into the workbench. A `vz-patch.wad` sitting next to the base
//!   wad is auto-loaded, exactly as the retail exe does; `--no-auto-patch` disables that.
//!
//! Headless modes (each runs and exits). `<name|0xH>` takes a raw m2 hash or a name to hash:
//! - `--list [filter]`                     — catalog dump (models + textures), substring-filtered
//! - `--inventory [class]`                 — models grouped by vehicle class (heli, tank, car, …):
//!                                           the class of the templates that name the model, then
//!                                           of its name (`index::AssetRow::vehicle_class`)
//! - `--check <name|0xH>`                  — load a model end-to-end: geometry, textures, clips,
//!                                           bones, LOD tiers, destruction SM, ActionTable coverage
//! - `--states <name|0xH>`                 — dump the destruction state machine, names resolved
//! - `--export <name|0xH>`                 — OBJ + MTL + PNG -> `workshop_export/<name>/`
//! - `--export-bundle <name|0xH|class:X> [--out dir]`
//!                                         — LOSSLESS bundle (see `bundle`): editable glTF + PNG
//!                                           skins + every LOD rung's ORIGINAL bytes + manifest
//! - `--mod-new <name> <donor|0xH> <mesh> [--mod-group N] [--mod-out path]`
//!                                         — publish a NOVEL new-hash model into a patch WAD
//! - `--import-check <file>`               — parse a foreign `.obj`/`.gltf`/`.glb`, print what imports
//! - `--tex-check <name|0xH>`              — one texture's dims/format/mips
//! - `--tex-png <name|0xH> <out.png>`      — decode a texture to PNG (full mip chain)
//! - `--tex-png-block <blk> <0xH> <out.png>` — decode ONE block's texture chunk (one mip level)
//! - `--tex-scan` / `--tex-scan-blocks`    — dims/format of every texture ASET / every texture CHUNK
//! - `--hash <names…>` / `--hash-file <f>` — m2-hash names (hash-hunting)
//! - `--block-strings <blk>`               — printable ASCII (≥5 chars) from a decompressed block
//! - `--pack-data [dir]`                   — build the redistributable `workshop_data/` bundle from
//!                                           the sources `.mercs2-local.toml` names (see `pack_data`)
//!
//! Every mode that resolves names reads the reference bundle (`index::require_data_home`): found
//! through `index::data_home`, else downloaded from the release, else the run fails naming where
//! to get it.
//!
//! Module map:
//! - [`app`]     — the window: winit loop over the engine `Scene`, the rail and its pages, the
//!                 Retarget / Fit benches, the OBJ/PNG exporter.
//! - [`bundle`]  — the lossless export bundle; nothing is discarded (raw rung bytes survive).
//! - [`gui`]     — egui host: hand-rolled winit → egui bridge + the egui-wgpu paint path.
//! - [`import`]  — foreign model import (`.obj`/`.gltf`/`.glb`) into the engine's `ModelData`.
//! - [`fetch`]   — download + install the released reference bundle (`workshop_data`), automatically
//!                 when none is found and from the Settings page on request.
//! - [`index`]   — asset catalog + name resolution (packed `names.bin`, embedded ASET dictionary).
//! - [`live`]    — the Live page + the lua-bridge reachability probe behind its rail dot.
//! - [`luaview`] — read-only Lua source viewer (hand-rolled lexer/highlighter).
//! - [`publish`] — background-threaded mod publishing: inject, compress, SHA-256, load self-test.
//! - [`settings`] — persisted game-archive + reference-bundle paths: the Settings workbench, the
//!                 first-run picker, and the resolution chain both of them feed.
//! - [`texenc`]  — CPU BC1/BC3 encode for imported images.
//! - [`texpng`]  — CPU BC1/BC3 decode + PNG write for the headless texture dumps.
//! - [`ui_state`] — `--ui-state`: open the window in a named state and capture the frame.

mod app;
mod audioidx; // Captioned audio inventory (the Audio domain's real content)
mod audioplay; // One-shot audio preview on the default output device (cpal)
mod audioroute; // Which banks and cues play each VO line, from English.wad
mod audioexport; // VO clips out as WAV + captions.csv
mod audiopage; // Inspect's AUDIO tab: banks, clips, preview, export, Add to Shipment
mod depot; // The Depot: the modder's own Draft/Ready items in one workspace folder
mod depotpage; // The Depot page: All items, the selected item, New item
mod depotstates; // The destruction-states editor of an edit_state_machine item
mod depottext; // The string-table editors of the text kinds' items
mod depotworld; // The world editors of the placement kinds' items, and the layer they build
mod depottiny; // The add_tiny_geometry preview: the stand-in qm builds, and its objects
mod depotsound; // The sound kinds' preview: each cue shipped beside the cue qm builds, playable
mod depottex; // The texture kinds' preview: the game's texture, the PNG and the texture qm builds
mod depotfx; // The effect kinds' editor and preview: the effect qm builds, run in the engine
mod depotanim; // The animation kinds' editor and preview: the clip on a hero, played in the engine
mod kindform; // Every kind's field editor parts: pickers over the game's lists, optional parts, list rows
mod statemachine; // A destruction state machine as the Depot edits it: script lines, the build's checks
mod collision; // A model's PHY2 collision: the shipped body, its facts, its outline
mod layerview; // Inspect's LAYERS tab: every entity of a layer in 3D, where the layer places it
mod textpage; // Inspect's TEXT tab: every string table side by side by key
mod movieview; // Inspect's UI tab: a Scaleform movie playing in the viewport, on the engine's player
mod vfxview; // Inspect's VFX tab: an effect playing on the pedestal, run by the retail sim
mod heroidx; // every model's skeleton, for ranking the hero clips and faces play on
mod levelaudio; // A level's wavebanks as the Audio page's lines
mod levels; // The levels the game can boot by name, found beside the base WAD
mod vostream; // Stream VO PCM straight from the game's vo_stream.english.pws
mod voiceidx; // Every wavebank clip by its hash: a FaceFX take's voice line
mod bundle;
mod chains; // Where the game archive and the reference bundle come from, first match wins
mod domain;
mod drivingboat; // The Driving page's boat systems: hull springs, thrust, steering gain
mod drivingdata; // The Driving page's reads: a vehicle template's fields by name, the fleets, wheels, rotors, nodes
mod drivingheli; // The Driving page's helicopter systems: flight, yaw, attitude, for the player and the AI record
mod drivingmath; // The four vehicle classes' drive, steering and flight math, as the executable computes it
mod drivingpage; // The Driving page: systems bar, benches and cards for one vehicle's template; the car's systems
mod drivingplane; // The Driving page's plane system: the path Airstrike.Flyby flies and the bank in a turn
mod drivingtank; // The Driving page's tank systems: running gear, thrust, steering kept
mod plot; // Charts and scaled drawings painted by hand: data-to-pixel mapping, axes, lines, labels
mod fetch;
mod gui;
mod import;
mod index;
mod live;
mod live_cam;
mod live_link;
mod live_log;
mod live_map;
mod live_overlay;
mod live_world;
mod luaview;
mod blueprint;
mod engine_calls; // Which script functions the game's executables call by name, and its engine bindings
mod missions;
mod missions_debug;
mod missions_layout; // Where the Missions canvas puts each node, and how readable that is
#[cfg(test)]
mod precache; // The game's Precache\*.precache files; no page reads them yet
mod publish;
mod retarget;
// The preview-only half (`rebind_matrices` / `animation_rig`) is an extension trait now that the
// mapper itself lives in `mercs2_formats::retarget`; the call sites below are unchanged.
use crate::retarget::RetargetPreview as _;
mod quartermaster;
mod saves;
mod game_rules; // The shipped mission, reward and flow scripts, run on the game's VM
mod save_flow; // Contract state changes on a save: complete, undo, offer, lock
mod save_tables; // Read-only inspector sections for every other save table
mod save_inspect; // The Saves right-click Inspect window: a readable account of one save
mod settings;
mod settingspage; // Settings' navigator and its Game archive / Reference data sections
mod shipment;
mod shot;
mod statenamer; // Name a clip's unnamed table values while it plays, written to both name homes
mod texenc;
mod texpng;
mod ui_state;
mod viewport_env; // The model viewport's sky: a level's atmosphere, read by the engine's own loaders (Workshop only)

use mercs2_engine::{mesh, wad};

/// A model's vertices for the shot renderer, with its own BLENDINDICES/BLENDWEIGHT; `joint_base` is
/// where the model's bones start in the palette the frame draws with.
fn shot_verts(md: &app::ModelData, joint_base: u32) -> Vec<shot::SV> {
    md.verts
        .iter()
        .map(|v| shot::SV {
            pos: v.pos,
            _p0: 0.0,
            normal: v.normal,
            _p1: 0.0,
            uv: v.uv,
            _p2: [0.0, 0.0],
            tangent: v.tangent,
            joints: [0, 1, 2, 3].map(|k| v.joints[k] as u32 + joint_base),
            weights: [0, 1, 2, 3].map(|k| v.weights[k] as f32 / 255.0),
            color: v.color,
        })
        .collect()
}

/// The (rung, group) pairs of model `hash` whose PRMT records draw. Keyed by rung because every LOD
/// block numbers its groups from 0.
fn shot_gate(w: &mut app::WadStack, hash: u32, md: &app::ModelData) -> std::collections::HashSet<(u8, usize)> {
    match w.model_lods(hash) {
        Ok(lods) => {
            let mut g = std::collections::HashSet::new();
            for l in &lods {
                match mercs2_formats::model_inject::group_draw_report(&l.container) {
                    Ok(rep) => g.extend(rep.iter().filter(|r| r.1 > 0 && r.2 > 0).map(|r| (l.level, r.0))),
                    Err(e) => {
                        eprintln!("--render: draw report failed for rung {} ({e}); rendering its every group", l.level);
                        g.extend(md.draws.iter().filter(|d| d.rung == l.level).map(|d| (d.rung, d.group_index)));
                    }
                }
            }
            g
        }
        Err(e) => {
            eprintln!("--render: container unavailable ({e}); rendering every group");
            md.draws.iter().map(|d| (d.rung, d.group_index)).collect()
        }
    }
}

/// How `--render` draws materials: what each slot binds (the retail pixel shaders' samplers),
/// `--render-flat` (no textures) and `--render-flip-green` (the normal maps' green inverted).
struct ShotLook<'a> {
    samplers: &'a mercs2_formats::shader_registrations::PixelSamplers,
    flat: bool,
    flip_green: bool,
}

/// The draws of a model the engine's gate lets through, each with its textures decoded: `gate`
/// ([`shot_gate`]) and `rs.segment_visible`, clauses (2) and (3) of `FUN_004722a0` — an ANY-bit
/// overlap of the segment's LOD mask with the object's view state, and the node-enable table.
/// `index_base` is where the model's indices start in the frame's index buffer.
fn shot_draws(
    md: &app::ModelData,
    hash: u32,
    rs: &mercs2_engine::render_state::RenderState,
    gate: &std::collections::HashSet<(u8, usize)>,
    look: &ShotLook,
    index_base: u32,
) -> Vec<shot::DrawTex> {
    let flat = look.flat;
    md.draws
        .iter()
        .filter(|d| gate.contains(&(d.rung, d.group_index)) && rs.segment_visible(d.lod_mask, d.node))
        .map(|d| {
            let s = mercs2_engine::render::material_slots(d, look.samplers).unwrap_or_else(|e| {
                eprintln!("--render 0x{hash:08X}: {e}");
                std::process::exit(1)
            });
            shot::DrawTex {
                index_start: d.index_start + index_base,
                index_count: d.index_count,
                diffuse: if flat { None } else { s.diffuse.and_then(|h| md.textures.get(&h)).map(texpng::decode_bc) },
                slot1: if flat { None } else { s.slot1.and_then(|h| md.textures.get(&h)).map(texpng::decode_bc) },
                slot1_role: if flat { mercs2_engine::render::Slot1Role::None } else { s.slot1_role },
                normal: if flat {
                    None
                } else {
                    s.normal.and_then(|h| md.textures.get(&h)).map(|td| {
                        let (w, h, mut rgba) = texpng::decode_bc(td);
                        if look.flip_green {
                            for px in rgba.chunks_exact_mut(4) {
                                px[1] = 255 - px[1];
                            }
                        }
                        (w, h, rgba)
                    })
                },
                material_flags: d.material_flags,
                material_data: d.material_data,
                output_alpha: s.output_alpha,
            }
        })
        .collect()
}

/// The full name map for a headless mode ([`index::load_all_names`]), or exit 1 printing why the
/// reference bundle could not be found, downloaded or read.
fn names_or_exit() -> std::collections::HashMap<u32, String> {
    match index::load_all_names() {
        Ok(names) => names,
        Err(e) => {
            eprintln!("workshop: {e}");
            std::process::exit(1);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let get = |flag: &str| {
        args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned()
    };

    // Probe: can wgpu get ANY adapter here (real GPU or software fallback)? Decides whether an
    // offscreen render can run in this environment at all.
    if args.iter().any(|a| a == "--gpu-check") {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        for fb in [false, true] {
            let a = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: None,
                force_fallback_adapter: fb,
                apply_limit_buckets: false,
            }));
            match a {
                Ok(a) => {
                    let i = a.get_info();
                    println!("adapter(fallback={fb}): {} type={:?} backend={:?}", i.name, i.device_type, i.backend);
                }
                Err(e) => println!("adapter(fallback={fb}): NONE ({e})"),
            }
        }
        return;
    }

    // The WAD stays OPTIONAL until after the `--pack-data` branch below. Every other mode needs a
    // game install, but building the reference bundle does not: its names come from this crate's
    // committed `data/production_names.json`, and the WAD is consulted only by the fallback trim. Failing here
    // made `--pack-data` unrunnable on a machine without the game — i.e. on the CI runner that is
    // supposed to PUBLISH the bundle, which is why released workshops shipped with no bone names.
    //
    // Resolution is `chains::game`: the flag (a one-off run must never rewrite the saved config),
    // this run's choice from Settings, the saved setting, an install the workshop sits inside, then
    // `$MERCS2_GAME_DIR` / `$VZ_WAD` and only THEN the registry key. Two independent reasons this
    // tool works off Windows: `registry_vz_wad` is `cfg(not(windows)) -> None`, so before the saved
    // setting a macOS or Linux user had to retype `--wad <path>` on every launch, and before the
    // environment step a machine configured for every other tool in the repo still looked
    // unconfigured to this one.
    //
    // The flag and the environment both take an install root, its `data` folder, or the file. A
    // source a person set that does not resolve STOPS the chain rather than falling through to the
    // next source: the run then fails naming the path the user actually gave, instead of silently
    // succeeding against a different install.
    let wad_flag = get("--wad");
    let game_chain = chains::game(wad_flag.as_deref());
    let wadpath = game_chain.in_use().map(|p| p.to_string_lossy().into_owned());

    // Overlay stack: an auto-loaded `vz-patch.wad` next to the base (unless --no-auto-patch) — the
    // retail exe's own patch lookup — then every `--overlay <path>`, in argument order.
    let auto_patch = !args.iter().any(|a| a == "--no-auto-patch");
    let extra_overlays: Vec<String> = (0..args.len().saturating_sub(1))
        .filter(|&i| args[i] == "--overlay")
        .map(|i| args[i + 1].clone())
        .collect();
    let overlays = match &wadpath {
        Some(w) => app::overlays_for(w, auto_patch, &extra_overlays),
        None => extra_overlays.clone(),
    };

    // Build the redistributable reference bundle: everything the workshop consults that is NOT a
    // game-distributed file, in load-fast formats. The app then runs self-contained from
    // `workshop_data/` next to the exe (see index::data_home) — and this is the substrate the
    // richer insight features (Identity panel, COMP inspector, the Lua blueprint editor) read.
    if let Some(i) = args.iter().position(|a| a == "--pack-data") {
        let out = args
            .get(i + 1)
            .filter(|s| !s.starts_with("--"))
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("workshop_data"));
        // Optional, but not when one was set and is broken: packing untrimmed against a typo'd
        // `--wad` would publish a bundle nobody asked for.
        if game_chain.blocker().is_some() {
            eprintln!("--pack-data: {}", game_chain.unresolved("the game archive"));
            std::process::exit(2);
        }
        if let Err(e) = pack_data(&out, wadpath.as_deref(), &overlays) {
            eprintln!("--pack-data: {e}");
            std::process::exit(1);
        }
        return;
    }

    // Every mode past this point reads the game archive. An unresolved chain means one of two very
    // different situations, and treating them alike is what made the tool unopenable off Windows:
    // a HEADLESS run has nobody to fix it and must fail with a message a script can read (exit 2),
    // but the GUI launch has a user right there — so the window opens on Settings with the chain in
    // red, which is where it is fixed. (A native picker here, before the window, set the macOS app
    // up ahead of winit's event loop, and winit then panicked.)
    // `--shipment` CONFIGURES the GUI run rather than replacing it, so it belongs here: treating it
    // as a mode flag would open a Shipment into a window that never appears. `--ui-state` likewise.
    const PASSIVE_FLAGS: [&str; 7] =
        ["--wad", "--names", "--overlay", "--no-auto-patch", "--shipment", "--ui-state", "--level"];
    let headless =
        args[1..].iter().any(|a| a.starts_with("--") && !PASSIVE_FLAGS.contains(&a.as_str()));
    let shipment = get("--shipment").map(std::path::PathBuf::from);
    let ui_state = match get("--ui-state").map(|p| ui_state::UiState::load(std::path::Path::new(&p))) {
        Some(Ok(st)) => Some(st),
        Some(Err(e)) => {
            eprintln!("--ui-state: {e}");
            std::process::exit(2);
        }
        None => None,
    };
    let gui_options = || app::Options {
        wad_flag: wad_flag.clone(),
        auto_patch,
        extra_overlays: extra_overlays.clone(),
        level: get("--level"),
        shipment: shipment.clone(),
        ui_state: ui_state.clone(),
    };
    let wadpath = match wadpath {
        Some(p) => p,
        None if headless => {
            eprintln!("workshop: {}", game_chain.unresolved("the game archive"));
            std::process::exit(2);
        }
        None => return app::run(gui_options()),
    };

    // Headless: one TSV row per model, in ONE wad open:
    //   `hash <TAB> resolves <TAB> bones <TAB> skinned_groups <TAB> verts <TAB> tris <TAB> tex,tex,...`
    //
    // For NAME RECOVERY. A model's hash is all we have when its name was never recovered, but the
    // TEXTURES it binds are frequently named, and a texture name carries the model's own stem
    // (`pmc_veh_motorcycle_r71_dm` -> `pmc_veh_motorcycle_r71`). That turns naming an unknown model
    // from a blind 32-bit search into a handful of candidates checked against ONE hash, which is the
    // difference between a result and a pile of collisions. `--check` already computes this set per
    // model; this is the same thing for the whole catalog without re-opening the 2.5 GB wad 900 times.
    //
    // A model that does not resolve is REPORTED (`resolves=0`) rather than skipped: "no geometry in
    // any open wad" is itself the finding for a name hunt — such an asset binds no textures, so it
    // has no prior to work from and no amount of candidate generation will reach it.
    if args.iter().any(|a| a == "--dump-bindings") {
        let mut w = match app::WadStack::open(&wadpath, &overlays) {
            Ok(s) => s,
            Err(e) => return eprintln!("workshop: cannot open {wadpath}: {e}"),
        };
        let hashes: Vec<u32> = {
            let idx = index::AssetIndex::build(&w.wads, &w.side, names_or_exit());
            idx.models().iter().map(|r| r.hash).collect()
        };
        println!("hash\tresolves\tbones\tskinned_groups\tverts\ttris\ttextures");
        let (mut ok, mut failed) = (0usize, 0usize);
        for h in hashes {
            let Ok(md) = app::load_model_data(&mut w, h) else {
                println!("0x{h:08X}\t0\t0\t0\t0\t0\t");
                failed += 1;
                continue;
            };
            let mut tex: Vec<u32> = md
                .draws
                .iter()
                .flat_map(mercs2_engine::render::material_textures)
                .flatten()
                .collect();
            tex.sort_unstable();
            tex.dedup();
            let list: Vec<String> = tex.iter().map(|t| format!("0x{t:08X}")).collect();
            let skinned = md.draws.iter().filter(|d| d.skinned).count();
            println!(
                "0x{h:08X}\t1\t{}\t{skinned}\t{}\t{}\t{}",
                md.skin.rig.len(),
                md.verts.len(),
                md.indices.len() / 3,
                list.join(",")
            );
            ok += 1;
        }
        eprintln!("--dump-bindings: {ok} models dumped, {failed} unresolvable");
        return;
    }

    // Headless: dump the catalog (optionally substring-filtered) and exit.
    if let Some(i) = args.iter().position(|a| a == "--list") {
        let filter = args.get(i + 1).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
        let mut stack = match app::WadStack::open(&wadpath, &overlays) {
            Ok(s) => s,
            Err(e) => return eprintln!("workshop: cannot open {wadpath}: {e}"),
        };
        let mut idx = index::AssetIndex::build(&stack.wads, &stack.side, names_or_exit());
        // The kit template rows, as the GUI catalog lists them.
        match app::load_kit_templates(&mut stack) {
            Ok(t) => {
                idx.add_kit_templates(&t);
            }
            Err(e) => {
                eprintln!("--list: cannot read the world's templates (worldentity): {e}");
                std::process::exit(1);
            }
        }
        for (kind, rows) in
            [(index::Kind::Model, &idx.models()), (index::Kind::Texture, &idx.textures())]
        {
            for r in rows.iter().filter(|r| {
                filter.is_empty() || r.label().to_ascii_lowercase().contains(&filter)
            }) {
                println!("{}{}\t0x{:08X}\t{}", kind.label(), stack.tag(r.src), r.hash, r.label());
            }
        }
        return;
    }

    // Headless: the Model Workbench vehicle inventory — models grouped by class (helicopter,
    // tank, car, boat, …). `--inventory [class]` filters to one class.
    if let Some(i) = args.iter().position(|a| a == "--inventory") {
        let want = args.get(i + 1).filter(|s| !s.starts_with("--")).map(|s| s.to_ascii_lowercase());
        let mut stack = match app::WadStack::open(&wadpath, &overlays) {
            Ok(s) => s,
            Err(e) => return eprintln!("workshop: cannot open {wadpath}: {e}"),
        };
        let mut idx = index::AssetIndex::build(&stack.wads, &stack.side, names_or_exit());
        // The world's templates: a model a vehicle template names is a vehicle, named or not.
        match app::load_kit_templates(&mut stack) {
            Ok(t) => {
                idx.add_kit_templates(&t);
            }
            Err(e) => {
                eprintln!("--inventory: cannot read the world's templates (worldentity): {e}");
                std::process::exit(1);
            }
        }
        let mut by_class: std::collections::BTreeMap<&'static str, Vec<&index::AssetRow>> =
            std::collections::BTreeMap::new();
        for r in idx.models().iter().filter(|r| r.template.is_none()) {
            if let Some(c) = r.vehicle_class() {
                if want.as_deref().is_none_or(|w| w == c) {
                    by_class.entry(c).or_default().push(r);
                }
            }
        }
        for (class, mut rows) in by_class {
            rows.sort_by(|a, b| a.label().cmp(&b.label()));
            println!("\n== {class} ({}) ==", rows.len());
            for r in rows {
                // A model with no name is told apart by the templates that name it.
                let templates = match r.name {
                    Some(_) => String::new(),
                    None => {
                        let of: Vec<String> = idx.world_templates.iter().filter(|t| t.model == r.hash).map(|t| t.label()).collect();
                        format!("  ({})", of.join("; "))
                    }
                };
                println!("  0x{:08X}{}  {}{templates}", r.hash, stack.tag(r.src), r.label());
            }
        }
        return;
    }

    // Headless: publish a NOVEL new-hash model asset (the GUI Mod-project flow, scriptable).
    // --mod-new <name> <donor name|0xHASH> <mesh.obj|.gltf|.glb> [--mod-group N] [--mod-out path]
    if let Some(i) = args.iter().position(|a| a == "--mod-new") {
        let (Some(name), Some(donor_arg), Some(mesh_path)) =
            (args.get(i + 1), args.get(i + 2), args.get(i + 3))
        else {
            eprintln!("--mod-new <name> <donor name|0xHASH> <mesh file>");
            return;
        };
        let donor = donor_arg
            .strip_prefix("0x")
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .unwrap_or_else(|| mercs2_formats::hash::pandemic_hash_m2(donor_arg));
        let group: usize = get("--mod-group").and_then(|s| s.parse().ok()).unwrap_or(0);
        let out = get("--mod-out").map(std::path::PathBuf::from).unwrap_or_else(|| {
            std::path::Path::new(&wadpath)
                .parent()
                .map(|d| d.join("vz-mod.wad"))
                .unwrap_or_else(|| std::path::PathBuf::from("vz-mod.wad"))
        });
        // Conformant path: keep the donor's REAL skeleton, route each imported material to its own
        // donor drawing group, and repoint that group's MTRL slots at the material's OWN textures
        // (diffuse/specular/normal-DXT5nm). So glass/lights/body each keep their distinct skin.
        let (parts, mat_images, spec_images, normal_images) =
            match extract_skel_parts(std::path::Path::new(mesh_path)) {
                Ok(p) => p,
                Err(e) => return eprintln!("--mod-new: import {mesh_path}: {e}"),
            };
        let _ = group;
        let hash = mercs2_formats::hash::pandemic_hash_m2(name);
        let mut paths = vec![wadpath.clone()];
        paths.extend(overlays.iter().cloned());
        match publish::publish_conformant(
            &paths, donor, donor_arg, name, parts, mat_images, spec_images, normal_images, &out,
        ) {
            Ok(r) => {
                println!("wrote {} ({} bytes)\nsha256 {}", r.path.display(), r.bytes, r.sha256);
                for (n, res) in &r.results {
                    match res {
                        Ok(s) => println!("self-test {n} (0x{hash:08X}): {s}"),
                        Err(e) => println!("self-test {n} (0x{hash:08X}): FAIL {e}"),
                    }
                }
            }
            Err(e) => eprintln!("--mod-new: {e}"),
        }
        return;
    }

    // --mod-skel <name> <donor|0xHASH> <mesh.glb> [--mod-out path]
    // Conform a NOVEL multi-part model onto a FRESH SKELETON of novel bones (one authored HIER node
    // per part) minted under a NEW hash — does NOT overwrite the donor. Large parts auto-split
    // across donor draw groups (u16). Rotor parts ride the donor's engine-spun rotor node.
    if let Some(i) = args.iter().position(|a| a == "--mod-skel") {
        let (Some(name), Some(donor_arg), Some(mesh_path)) =
            (args.get(i + 1), args.get(i + 2), args.get(i + 3))
        else {
            eprintln!("--mod-skel <name> <donor name|0xHASH> <mesh.glb>");
            return;
        };
        let donor = donor_arg
            .strip_prefix("0x")
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .unwrap_or_else(|| mercs2_formats::hash::pandemic_hash_m2(donor_arg));
        let out = get("--mod-out").map(std::path::PathBuf::from).unwrap_or_else(|| {
            std::path::Path::new(&wadpath)
                .parent()
                .map(|d| d.join("vz-mod-skel.wad"))
                .unwrap_or_else(|| std::path::PathBuf::from("vz-mod-skel.wad"))
        });
        let (parts, mat_images, spec_images, normal_images) =
            match extract_skel_parts(std::path::Path::new(mesh_path)) {
                Ok(p) => p,
                Err(e) => return eprintln!("--mod-skel: import {mesh_path}: {e}"),
            };
        // Per-slot resolved counts, not just the material count: a material whose slot stayed `None`
        // silently keeps the DONOR's texture there, and that is worth seeing before publishing.
        println!(
            "[mod-skel] {} parts, {} materials from {mesh_path} ({} diffuse / {} specular / {} normal resolved)",
            parts.len(),
            mat_images.len(),
            mat_images.iter().filter(|i| i.is_some()).count(),
            spec_images.iter().filter(|i| i.is_some()).count(),
            normal_images.iter().filter(|i| i.is_some()).count(),
        );
        let mut paths = vec![wadpath.clone()];
        paths.extend(overlays.iter().cloned());
        match publish::publish_skel(
            &paths, donor, donor_arg, name, parts, mat_images, spec_images, normal_images, &out,
        ) {
            Ok(r) => {
                println!("wrote {} ({} bytes)\nsha256 {}", r.path.display(), r.bytes, r.sha256);
                for (n, res) in &r.results {
                    match res {
                        Ok(s) => println!("self-test {n}: {s}"),
                        Err(e) => println!("self-test {n}: FAIL {e}"),
                    }
                }
            }
            Err(e) => eprintln!("--mod-skel: {e}"),
        }
        return;
    }

    // Headless: export voice-over clips as the Audio page does — `--audio-export <bank|query> <dir>`:
    // the bank of that name, or else every clip the query finds, as WAVs plus captions.csv under
    // <dir>/<bank or query>. Exit 0, or 2 with the reason.
    if let Some(i) = args.iter().position(|a| a == "--audio-export") {
        let (Some(what), Some(dir)) = (args.get(i + 1), args.get(i + 2)) else {
            eprintln!("--audio-export: usage: --audio-export <bank|query> <dir>");
            std::process::exit(2);
        };
        let level = match get("--level") {
            None => None,
            Some(name) => match levels::found(std::path::Path::new(&wadpath), &extra_overlays).and_then(|l| Ok(levels::pick(&l, &name)?.clone())) {
                Ok(l) => Some(l),
                Err(e) => {
                    eprintln!("--level: {e}");
                    std::process::exit(2);
                }
            },
        };
        match audiopage::export_headless(std::path::Path::new(&wadpath), level.as_ref(), what, std::path::Path::new(dir)) {
            Ok(r) => println!("exported {} clip(s) and captions.csv -> {}", r.clips, r.dir.display()),
            Err(e) => {
                eprintln!("--audio-export {what}: {e}");
                std::process::exit(2);
            }
        }
        return;
    }

    // Headless: export a model to workshop_export/<name>/ (OBJ + MTL + PNG textures).
    if let Some(arg) = get("--export") {
        let hash = arg
            .strip_prefix("0x")
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .unwrap_or_else(|| mercs2_formats::hash::pandemic_hash_m2(arg.trim_start_matches('_')));
        match app::export_by_hash(&wadpath, &overlays, hash, &arg) {
            Ok(dir) => println!("exported {arg} -> {dir}"),
            Err(e) => eprintln!("--export {arg}: {e}"),
        }
        return;
    }

    // Headless: LOSSLESS export bundle(s) — editable glTF + PNG skins + the ORIGINAL container
    // bytes of every LOD rung + a reassembly manifest. `--export-bundle <name|0xHASH|class:heli>`.
    // Nothing is discarded: chunks we cannot yet decode survive byte-exact in raw/.
    if let Some(i) = args.iter().position(|a| a == "--export-bundle") {
        let arg = args.get(i + 1).cloned().unwrap_or_default();
        let outroot = std::path::PathBuf::from(
            args.iter().position(|a| a == "--out").and_then(|j| args.get(j + 1)).cloned()
                .unwrap_or_else(|| "workshop_export".into()),
        );
        let mut stack = match app::WadStack::open(&wadpath, &overlays) {
            Ok(s) => s,
            Err(e) => return eprintln!("workshop: cannot open {wadpath}: {e}"),
        };
        let mut idx = index::AssetIndex::build(&stack.wads, &stack.side, names_or_exit());
        match app::load_kit_templates(&mut stack) {
            Ok(t) => {
                idx.add_kit_templates(&t);
            }
            Err(e) => {
                eprintln!("--export-bundle: cannot read the world's templates (worldentity): {e}");
                std::process::exit(1);
            }
        }
        // A kit template's outfit: "<template name>"[#n], n counted from 1.
        let (tpl_name, tpl_outfit) = match arg.rsplit_once('#') {
            Some((a, b)) => match b.parse::<usize>() {
                Ok(n) if n >= 1 => (a.to_string(), Some(n - 1)),
                _ => {
                    eprintln!("--export-bundle: {arg:?}: the part after '#' is an outfit number from 1");
                    std::process::exit(1);
                }
            },
            None => (arg.clone(), None),
        };
        let tpl = idx.models().iter().find(|r| r.template.as_deref() == Some(tpl_name.as_str())).map(|r| r.hash);
        let mut outfit = None;
        // A whole vehicle class ("class:helicopter"), a kit template, or a single asset.
        let targets: Vec<(u32, String)> = if let Some(cls) = arg.strip_prefix("class:") {
            idx.models().iter()
                .filter(|r| r.vehicle_class() == Some(cls))
                .map(|r| (r.hash, r.label()))
                .collect()
        } else if let Some(h) = tpl {
            outfit = tpl_outfit;
            vec![(h, tpl_name.clone())]
        } else {
            let h = arg.strip_prefix("0x").and_then(|x| u32::from_str_radix(x, 16).ok())
                .unwrap_or_else(|| mercs2_formats::hash::pandemic_hash_m2(&arg));
            let label = idx.names.get(&h).cloned().unwrap_or_else(|| arg.clone());
            vec![(h, label)]
        };
        if targets.is_empty() {
            return eprintln!("--export-bundle: nothing matched '{arg}'");
        }
        drop(stack);
        let (mut ok, mut fail) = (0, 0);
        for (h, label) in &targets {
            match app::export_bundle_by_hash(&wadpath, &overlays, *h, label, label, &idx, &outroot, outfit) {
                Ok(d) => { ok += 1; println!("  [ok]   {label} (0x{h:08X}) -> {d}"); }
                Err(e) => { fail += 1; eprintln!("  [FAIL] {label} (0x{h:08X}): {e}"); }
            }
        }
        println!("
exported {ok} bundle(s), {fail} failed -> {}", outroot.display());
        return;
    }

    // Headless: m2-hash arbitrary names (for identifying unknown hashes by guess-list).
    if let Some(i) = args.iter().position(|a| a == "--hash") {
        for a in &args[i + 1..] {
            println!("0x{:08X}  {a}", mercs2_formats::hash::pandemic_hash_m2(a));
        }
        return;
    }

    // Read-only diagnostic: dump a donor container's MTRL records (per-slot texture hashes) so the
    // authored slot order (diffuse/normal/specular) can be confirmed by hash-matching _dm/_nm/_sm.
    if let Some(i) = args.iter().position(|a| a == "--dump-mtrl") {
        let Some(donor_arg) = args.get(i + 1) else {
            eprintln!("--dump-mtrl <donor name|0xHASH>");
            return;
        };
        let donor = donor_arg
            .strip_prefix("0x")
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .unwrap_or_else(|| mercs2_formats::hash::pandemic_hash_m2(donor_arg));
        let mut paths = vec![wadpath.clone()];
        paths.extend(overlays.iter().cloned());
        match publish::donor_block(&paths, donor) {
            Ok(block) => {
                let magic = String::from_utf8_lossy(&block[0..4.min(block.len())]).to_string();
                let has_ucfx = block.windows(4).position(|w| w == b"UCFX");
                let has_mtrl = block.windows(4).position(|w| w == b"MTRL");
                println!("donor {donor_arg} (0x{donor:08X}): {} bytes, magic {:?}, UCFX@{:?}, MTRL@{:?}",
                    block.len(), magic, has_ucfx, has_mtrl);
                // parse from the UCFX start (block may carry a leading header)
                let ucfx_start = has_ucfx.unwrap_or(0);
                let mats = mercs2_formats::texture::parse_mtrl(&block[ucfx_start..], mercs2_formats::texture::MtrlSource::Model)
                    .unwrap_or_else(|e| panic!("donor {donor_arg} MTRL: {e}"));
                println!("donor {donor_arg} (0x{donor:08X}): {} MTRL records", mats.len());
                for (mi, m) in mats.iter().enumerate() {
                    let slots: Vec<String> = m.textures.iter().enumerate()
                        .map(|(s, h)| format!("slot{s}=0x{h:08X}")).collect();
                    println!("  MTRL {mi}: flags=0x{:04X} texc={} [{}]", m.flags, m.textures.len(), slots.join(" "));
                }
            }
            Err(e) => eprintln!("--dump-mtrl: {e}"),
        }
        return;
    }

    // Headless: dump printable ASCII strings (≥5 chars) from a decompressed block — pairs with
    // --hash-file for hash-hunting names that live INSIDE game data (Havok annotations etc.).
    if let Some(blk) = get("--block-strings") {
        let blk: u16 = blk.parse().unwrap_or(0);
        let mut w = match app::WadStack::open(&wadpath, &overlays) {
            Ok(s) => s,
            Err(e) => return eprintln!("workshop: cannot open {wadpath}: {e}"),
        };
        match mercs2_engine::wad::decompress_block_index(&mut w.wads[0], blk) {
            Ok(dec) => {
                let mut cur = Vec::new();
                for &b in dec.iter().chain(std::iter::once(&0u8)) {
                    if (0x20..0x7f).contains(&b) {
                        cur.push(b);
                    } else {
                        if cur.len() >= 5 {
                            println!("{}", String::from_utf8_lossy(&cur));
                        }
                        cur.clear();
                    }
                }
            }
            Err(e) => eprintln!("--block-strings {blk}: {e}"),
        }
        return;
    }

    // Headless: m2-hash every line of a file (bulk hash-hunting, e.g. exe string harvests).
    if let Some(f) = get("--hash-file") {
        match std::fs::read_to_string(&f) {
            Ok(text) => {
                for line in text.lines() {
                    let n = line.trim();
                    if !n.is_empty() {
                        println!("0x{:08X}\t{n}", mercs2_formats::hash::pandemic_hash_m2(n));
                    }
                }
            }
            Err(e) => eprintln!("--hash-file {f}: {e}"),
        }
        return;
    }

    // Headless: dump a model's destruction STATE MACHINE (the engine's own format —
    // docs/destruction_orchestrator_format.md) with names resolved, plus HIER/SEGM correlation.
    if let Some(arg) = get("--states") {
        let hash = arg
            .strip_prefix("0x")
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .unwrap_or_else(|| mercs2_formats::hash::pandemic_hash_m2(arg.trim_start_matches('_')));
        let mut w = match app::WadStack::open(&wadpath, &overlays) {
            Ok(s) => s,
            Err(e) => return eprintln!("workshop: cannot open {wadpath}: {e}"),
        };
        let container = match w.extract_container(hash) {
            Ok(c) => c,
            Err(e) => return eprintln!("--states '{arg}' (0x{hash:08X}): {e}"),
        };
        let names = names_or_exit();
        let nm = |h: u32| names.get(&h).cloned().unwrap_or_else(|| format!("0x{h:08X}"));
        let hier = mercs2_formats::orchestrator::parse_hier(&container);
        let hier_hashes: std::collections::HashSet<u32> = hier.iter().map(|n| n.hash).collect();
        let tiers = mesh::state_tiers(&container);
        println!(
            "0x{hash:08X} {}: {} HIER nodes, SEGM tiers [{}]",
            nm(hash),
            hier.len(),
            tiers.iter().map(|b| format!("0x{b:02X}")).collect::<Vec<_>>().join(" ")
        );
        match mercs2_formats::orchestrator::parse_state_machine(&container) {
            None => println!("no state machine (NODE/STAT family absent)"),
            Some(sm) => {
                println!(
                    "state machine: {} switch slot(s) {:?}, {} node(s)",
                    sm.switch_slots.len(),
                    sm.switch_slots.iter().map(|s| format!("0x{s:08X}")).collect::<Vec<_>>(),
                    sm.nodes.len()
                );
                let resolve = |h: u32| {
                    let tag = if hier_hashes.contains(&h) { "HIER:" } else { "" };
                    format!("{tag}{}", nm(h))
                };
                for (ni, node) in sm.nodes.iter().enumerate() {
                    println!("  node {ni}: {} ({} state(s))", nm(node.name_hash), node.states.len());
                    for st in &node.states {
                        println!("    state {}", nm(st.name_hash));
                        let enter = mercs2_formats::orchestrator::decode_script(&st.enter, resolve);
                        let exit = mercs2_formats::orchestrator::decode_script(&st.exit, resolve);
                        if !enter.is_empty() {
                            println!("      enter: {enter}");
                        }
                        if !exit.is_empty() {
                            println!("      exit:  {exit}");
                        }
                    }
                }
            }
        }
        return;
    }

    // Headless: parse a foreign model (.obj/.gltf/.glb) and print what would import.
    if let Some(file) = get("--import-check") {
        match import::import_model(std::path::Path::new(&file)) {
            Ok(im) => {
                println!(
                    "{file}: {} verts, {} tris, {} draw groups, {} textures, bbox {:?}..{:?}",
                    im.verts.len(),
                    im.indices.len() / 3,
                    im.draws.len(),
                    im.textures.len(),
                    im.stats.bbox_min,
                    im.stats.bbox_max
                );
                // Report the source rig: an unrigged import (empty skin_joints) is the
                // failure mode that silently sinks a character — the Skeleton workbench
                // has nothing to retarget. Name it here so it is caught before injection.
                if im.skin_joints.is_empty() {
                    println!("  rig: NONE (unrigged) — the Skeleton/Retarget workbench needs a skinned source");
                } else {
                    let rig = crate::retarget::SourceRig::detect(&im.skin_joints);
                    println!(
                        "  rig: {} — {} source joints (e.g. {})",
                        rig.label(),
                        im.skin_joints.len(),
                        im.skin_joints
                            .iter()
                            .take(3)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
            }
            Err(e) => eprintln!("--import-check {file}: {e}"),
        }
        return;
    }

    // Headless: decode one texture and print its dims/format/mips.
    if let Some(arg) = get("--tex-check") {
        let hash = arg
            .strip_prefix("0x")
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .unwrap_or_else(|| mercs2_formats::hash::pandemic_hash_m2(arg.trim_start_matches('_')));
        let mut w = match app::WadStack::open(&wadpath, &overlays) {
            Ok(w) => w,
            Err(e) => return eprintln!("workshop: cannot open {wadpath}: {e}"),
        };
        match w.texture_resident(hash) {
            Ok(td) => println!(
                "0x{hash:08X}: {}x{}  {:?}  {} mips  {} bytes",
                td.width, td.height, td.format, td.mip_count, td.all_mips.len()
            ),
            Err(e) => eprintln!("--tex-check '{arg}' (0x{hash:08X}): {e}"),
        }
        return;
    }

    // Headless: dims/format of EVERY texture ASET in the wad (one pass — for hunting art by size).
    if args.iter().any(|a| a == "--tex-scan") {
        let mut w = match wad::open(&wadpath) {
            Ok(w) => w,
            Err(e) => return eprintln!("workshop: cannot open {wadpath}: {e}"),
        };
        let names = names_or_exit();
        let list: Vec<u32> = wad::all_asets(&w)
            .into_iter()
            .filter(|&(_, ty, primary)| ty == mercs2_formats::types::TYPE_ID_TEXTURE && primary)
            .map(|(h, _, _)| h)
            .collect();
        for h in list {
            if let Ok(td) = wad::extract_texture(&mut w, h) {
                let name = names.get(&h).map(String::as_str).unwrap_or("-");
                println!("0x{h:08X}\t{}x{}\t{:?}\t{name}", td.width, td.height, td.format);
            }
        }
        return;
    }

    // Headless: walk EVERY block's entry table and report each texture CHUNK (block, hash, dims).
    // Ground truth when ASET resolution dedupes to the wrong chunk (multi-texture shell blocks).
    if args.iter().any(|a| a == "--tex-scan-blocks") {
        let mut w = match wad::open(&wadpath) {
            Ok(w) => w,
            Err(e) => return eprintln!("workshop: cannot open {wadpath}: {e}"),
        };
        let names = names_or_exit();
        let nblocks = wad::block_paths(&w).len();
        for blk in 0..nblocks as u16 {
            let Ok(dec) = wad::decompress_block_index(&mut w, blk) else { continue };
            let (count, entries) = mercs2_formats::ucfx::parse_block_entry_table(&dec);
            let mut off = 4 + count as usize * 16;
            for e in &entries {
                let end = off + e.chunk_size as usize;
                if e.type_hash == mercs2_formats::types::TYPE_HASH_TEXTURE && end <= dec.len() {
                    if let Ok(td) = mercs2_formats::texture::parse_texture_container(&dec[off..end]) {
                        let name = names.get(&e.name_hash).map(String::as_str).unwrap_or("-");
                        println!(
                            "blk {blk}\t0x{:08X}\t{}x{}\t{:?}\toff {off}\tfield_c 0x{:X}\t{name}",
                            e.name_hash, td.width, td.height, td.format, e.field_c
                        );
                    }
                }
                off = end;
            }
        }
        return;
    }

    // Headless: decode one texture chunk from ONE specific block to PNG
    // (`--tex-png-block <block> <0xHASH> <out.png>`).
    if let Some(i) = args.iter().position(|a| a == "--tex-png-block") {
        let (Some(blk), Some(arg), Some(out)) = (args.get(i + 1), args.get(i + 2), args.get(i + 3))
        else {
            return eprintln!("--tex-png-block <block> <0xHASH> <out.png>");
        };
        let blk: u16 = blk.parse().unwrap_or(0);
        let hash = arg
            .strip_prefix("0x")
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .unwrap_or_else(|| mercs2_formats::hash::pandemic_hash_m2(arg.trim_start_matches('_')));
        let mut w = match wad::open(&wadpath) {
            Ok(w) => w,
            Err(e) => return eprintln!("workshop: cannot open {wadpath}: {e}"),
        };
        match wad::tex_from_block(&mut w, blk, hash) {
            Some(td) => {
                // Decoded dims, not declared: one block holds one mip level, so the surface here is
                // usually coarser than the texture's full size.
                let (pw, ph, rgba) = texpng::decode_bc(&td);
                match texpng::write_png(out, pw, ph, &rgba) {
                    Ok(()) => println!("blk {blk} 0x{hash:08X}: {pw}x{ph} of {}x{} {:?} -> {out}", td.width, td.height, td.format),
                    Err(e) => eprintln!("--tex-png-block: PNG write failed: {e}"),
                }
            }
            None => eprintln!("--tex-png-block: no texture 0x{hash:08X} in block {blk}"),
        }
        return;
    }

    // Headless: decode one texture to PNG for visual inspection (`--tex-png <name|0xH> <out.png>`).
    if let Some(i) = args.iter().position(|a| a == "--tex-png") {
        let (Some(arg), Some(out)) = (args.get(i + 1), args.get(i + 2)) else {
            return eprintln!("--tex-png <name|0xHASH> <out.png>");
        };
        let hash = arg
            .strip_prefix("0x")
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .unwrap_or_else(|| mercs2_formats::hash::pandemic_hash_m2(arg.trim_start_matches('_')));
        let mut w = match app::WadStack::open(&wadpath, &overlays) {
            Ok(w) => w,
            Err(e) => return eprintln!("workshop: cannot open {wadpath}: {e}"),
        };
        // Full mip chain assembled from the finer LOD blocks, falling back to the resident tail —
        // a texture dump should hand back the real image, not the coarse residency budget.
        match w.texture_best(hash) {
            Ok(td) => {
                let (pw, ph, rgba) = texpng::decode_bc(&td);
                match texpng::write_png(out, pw, ph, &rgba) {
                    Ok(()) => println!("0x{hash:08X}: {pw}x{ph} of {}x{} {:?} -> {out}", td.width, td.height, td.format),
                    Err(e) => eprintln!("--tex-png: PNG write failed: {e}"),
                }
            }
            Err(e) => eprintln!("--tex-png '{arg}' (0x{hash:08X}): {e}"),
        }
        return;
    }

    // Headless: load one model end-to-end (geometry + textures + clips) and print its stats.
    // Overlay-aware: resolves through the full stack, like the window does.
    // Headless render of the FAITHFUL retarget path (the GUI's Export/preview), so the workshop's
    // actual output can be checked without opening the GUI. This runs faithful_char_skin (now with
    // donor transfer) exactly as the Skeleton workbench does.
    // Usage: --faithful <file.glb> --rebind-target <name> [--faithful-out p] [--faithful-clip 0x..]
    // ── Export a SHIPMENT: the artifact the Quartermaster consumes. ──────────────────────────
    //
    // `retarget.bones` is documented as "written by the Workshop … the build is reproducible from
    // the Shipment alone", and nothing wrote it. The Workshop had no manifest emitter at all, so
    // the handoff at the centre of Workshop -> Quartermaster did not exist: an author previewed
    // here and then hand-wrote YAML somewhere else.
    //
    // The map written is the one the lowering actually uses — `convention_overrides`, resolved to
    // NAMES so it lands correctly on a donor that orders its HIER differently. Names, not indices,
    // because a Shipment is reviewed in a diff and rebuilt against whatever donor it names.
    if let Some(glb) = get("--export-shipment") {
        let target = get("--rebind-target").unwrap_or_else(|| "pmc_hum_mattias".into());
        let outdir = get("--shipment-out").unwrap_or_else(|| "shipment".into());
        let name = get("--shipment-name").unwrap_or_else(|| "my_outfit".into());
        let wearer = get("--shipment-wearer").unwrap_or_else(|| "mattias".into());
        let mut w = match app::WadStack::open(&wadpath, &overlays) {
            Ok(s) => s,
            Err(e) => return eprintln!("workshop: {e}"),
        };
        let thash = mercs2_formats::hash::pandemic_hash_m2(target.trim_start_matches('_'));
        let src = std::path::Path::new(&glb);
        // A retarget rebuilt from the FILE. This is the derivable half only — there is no UI here,
        // so there are no hand adjustments to carry. The GUI's "Export Shipment…" is the one that
        // records those; this exists for scripting.
        let rt = match import::import_model(src).map(|im| {
            let (tn, tp, tpar) = app::target_bone_info(&mut w, thash, &names_or_exit());
            crate::retarget::Retarget::build_full(
                im.skin_joints, im.skin_joint_pos, im.skin_ibm, im.skin_parents, tn, tp, tpar,
            )
        }) {
            Ok(r) => r,
            Err(e) => return eprintln!("--export-shipment: {e}"),
        };
        let dir = std::path::Path::new(&outdir);
        // Same write path as the GUI: scaffold if the folder is not already a Shipment, copy the
        // source in, then append the contribution. The emitter no longer formats YAML by hand, so
        // this and the GUI cannot drift into producing differently-shaped manifests.
        let mut panel = crate::quartermaster::Panel::default();
        let qm_names = mercs2_quartermaster::names::NameTable::find_from(
            &std::env::current_dir().unwrap_or_default(),
        );
        let out = (|| -> Result<(usize, crate::shipment::BoneMapStats), String> {
            if mercs2_quartermaster::discover::find_manifest(dir).is_ok() {
                panel.open_shipment(dir, qm_names.as_ref());
            } else {
                std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                panel.scaffold(dir, qm_names.as_ref())?;
            }
            let model = crate::quartermaster::Panel::import_source(dir, src)?;
            let (c, st) = shipment::outfit_contribution(&name, &wearer, &target, model, &rt)?;
            let at = panel.upsert_contribution(qm_names.as_ref(), None, c)?;
            Ok((at, st))
        })();
        let (at, st) = match out {
            Ok(v) => v,
            Err(e) => return eprintln!("--export-shipment: {e}"),
        };
        println!(
            "wrote {}/manifest.yaml contributions[{at}] ({} source rig, {} bone rows{})",
            dir.display(),
            rt.convention.slug(),
            st.rows,
            if st.unnamed > 0 {
                format!(", {} target bone(s) left to the automap — no name in the corpus", st.unnamed)
            } else {
                String::new()
            }
        );
        println!("build it:  qm build {} --corpus <mercs2-luacd/src>", dir.display());
        return;
    }

    if let Some(glb) = get("--faithful") {
        let target = get("--rebind-target").unwrap_or_else(|| "pmc_hum_mattias".into());
        let out = get("--faithful-out").unwrap_or_else(|| "faithful".into());
        let mut w = match app::WadStack::open(&wadpath, &overlays) {
            Ok(s) => s,
            Err(e) => return eprintln!("workshop: {e}"),
        };
        let thash = mercs2_formats::hash::pandemic_hash_m2(target.trim_start_matches('_'));
        let mut paths = vec![wadpath.clone()];
        paths.extend(overlays.iter().cloned());
        let rt = match import::import_model(std::path::Path::new(&glb))
            .and_then(|im| {
                let (tn, tp, tpar) = app::target_bone_info(&mut w, thash, &names_or_exit());
                Ok(crate::retarget::Retarget::build_full(
                    im.skin_joints, im.skin_joint_pos, im.skin_ibm, im.skin_parents, tn, tp, tpar,
                ))
            }) {
            Ok(r) => r,
            Err(e) => return eprintln!("--faithful: {e}"),
        };
        let (cs, glbd, _donor) = match app::faithful_char_skin(&paths, thash, &rt, std::path::Path::new(&glb)) {
            Ok(v) => v,
            Err(e) => return eprintln!("--faithful: {e}"),
        };
        let target_rig = app::load_model_data(&mut w, thash).map(|m| m.skin.rig).unwrap_or_default();
        // Build the model EXACTLY as the Skeleton workbench's Apply does, materials included, so this
        // flag reports the workbench's real material binding headlessly. The RENDER below stays flat
        // white on purpose (that is the surface a geometry break shows on) — it builds its own
        // untextured draw group and ignores `im.draws` / `im.textures`.
        let mats = import::load_material_textures(std::path::Path::new(&glb)).unwrap_or_default();
        let im = import::char_skin_to_imported(&cs, &glbd, target_rig.clone(), Some(&mats));
        println!(
            "--faithful: {} draw groups ({} diffuse / {} specular / {} normal bound), {} textures \
             from {} materials",
            im.draws.len(),
            im.draws.iter().filter(|d| d.diffuse.is_some()).count(),
            im.draws.iter().filter(|d| d.specular.is_some()).count(),
            im.draws.iter().filter(|d| d.normal.is_some()).count(),
            im.textures.len(),
            mats.diffuse.len(),
        );
        // Pose exactly like --render: in-place havok palette, or identity at bind.
        const IDENT: [[f32; 4]; 4] =
            [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
        let hier: Vec<u32> = target_rig.iter().map(|b| b.name_hash).collect();
        let t_frac: f32 = get("--faithful-t").and_then(|s| s.parse().ok()).unwrap_or(0.35);
        let palette: Vec<[[f32; 4]; 4]> = match get("--faithful-clip")
            .and_then(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok())
        {
            Some(ch) => match w.clip_for_rig(&hier, ch) {
                Some(ca) => {
                    let sample = ca.clip.sample_local(ca.clip.duration * t_frac);
                    mercs2_engine::pose::havok_palette_in_place(&im.skin.rig, &sample, &ca.track_to_hier, ca.num_transform_tracks)
                }
                None => vec![IDENT; im.skin.rig.len().max(1)],
            },
            None => vec![IDENT; im.skin.rig.len().max(1)],
        };
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        let sv: Vec<shot::SV> = im.verts.iter().map(|v| {
            for k in 0..3 { lo[k]=lo[k].min(v.pos[k]); hi[k]=hi[k].max(v.pos[k]); }
            shot::SV { pos: v.pos, _p0: 0.0, normal: v.normal, _p1: 0.0, uv: v.uv, _p2: [0.0,0.0],
                tangent: v.tangent,
                joints: [v.joints[0] as u32, v.joints[1] as u32, v.joints[2] as u32, v.joints[3] as u32],
                weights: [v.weights[0] as f32/255.0, v.weights[1] as f32/255.0, v.weights[2] as f32/255.0, v.weights[3] as f32/255.0],
                color: v.color }
        }).collect();
        // Flat white geometry, matching the workshop white-mesh view (the surface where the break shows).
        let draws = vec![shot::DrawTex {
            index_start: 0,
            index_count: im.indices.len() as u32,
            diffuse: None,
            normal: None,
            slot1: None,
            slot1_role: mercs2_engine::render::Slot1Role::None,
            material_flags: 0,
            material_data: mercs2_engine::mesh::NO_MATERIAL_DATA,
            output_alpha: None,
        }];
        println!("--faithful: {} verts, {} tris, target {target}", im.verts.len(), im.indices.len()/3);
        // The renderer FRAMES the bbox, so a conform that got the proportions wrong still fills the
        // image and reads as correct. Print the conformed extent in METRES beside the target rig's
        // own landmark heights — that comparison is what actually says whether the body is the right
        // size and whether its joints landed where the donor's are.
        println!(
            "--faithful: conformed bbox  x {:.3}..{:.3}  y {:.3}..{:.3}  z {:.3}..{:.3}   height {:.3} m",
            lo[0], hi[0], lo[1], hi[1], lo[2], hi[2], hi[1] - lo[1]
        );
        // ── CONFORM AUDIT: per-band LATERAL extents ─────────────────────────────────────────────
        // The whole-body bbox above cannot see a stance collapse: the arms dominate X, so a body
        // whose FEET landed 6 cm medial of the ankle bones that drive them still reports a normal
        // x-range. Measure each anatomical band's lateral extent on ONE side (x > 0.02 excludes the
        // midline) and print the target rig's own joint x beside it. A band whose extent is inboard
        // of its driving bone will be thrown across the midline by any rotation of that bone —
        // invisible at bind, gross under a clip.
        {
            let band = |y0: f32, y1: f32| -> Option<(f32, f32)> {
                let xs: Vec<f32> = im
                    .verts
                    .iter()
                    .filter(|v| v.pos[1] >= y0 && v.pos[1] < y1 && v.pos[0] > 0.02)
                    .map(|v| v.pos[0])
                    .collect();
                (!xs.is_empty()).then(|| {
                    (
                        xs.iter().cloned().fold(f32::MAX, f32::min),
                        xs.iter().cloned().fold(f32::MIN, f32::max),
                    )
                })
            };
            // Target joint x at each band, by name, so the comparison is against the real rig.
            let tx = |n: &str| -> Option<f32> {
                target_rig
                    .iter()
                    .find(|b| b.name_hash == mercs2_formats::hash::pandemic_hash_m2(n))
                    .map(|b| b.world_bind[3][0])
            };
            println!("--faithful: conform audit — lateral extents, x>0.02 side only");
            println!(
                "  {:16}{:>9}{:>10}{:>8}   {:>10}",
                "band", "medial", "lateral", "span", "tgt bone x"
            );
            for (nm, y0, y1, bone) in [
                ("foot", 0.00f32, 0.13f32, "Bone_LFootBone1"),
                ("ankle/low shin", 0.13, 0.30, "Bone_LFootBone1"),
                ("knee", 0.40, 0.55, "Bone_LShin"),
                ("thigh", 0.60, 0.90, "Bone_LThigh"),
                ("hip", 0.95, 1.10, "Bone_Hips"),
                ("chest", 1.15, 1.35, "Bone_Chest"),
            ] {
                match band(y0, y1) {
                    None => println!("  {nm:16}   (no verts)"),
                    Some((med, lat)) => println!(
                        "  {:16}{:+9.3}{:+10.3}{:8.3}   {:>10}",
                        nm,
                        med,
                        lat,
                        lat - med,
                        tx(bone).map(|x| format!("{x:+.3}")).unwrap_or_else(|| "?".into())
                    ),
                }
            }
            // The number that predicts mid-stride interpenetration: how much clear air is left
            // between the two feet at bind. The donor's is the specification.
            let lf = im.verts.iter().filter(|v| v.pos[1] < 0.13 && v.pos[0] > 0.02).map(|v| v.pos[0]);
            let rf = im.verts.iter().filter(|v| v.pos[1] < 0.13 && v.pos[0] < -0.02).map(|v| v.pos[0]);
            let l_inner = lf.fold(f32::MAX, f32::min);
            let r_inner = rf.fold(f32::MIN, f32::max);
            if l_inner.is_finite() && r_inner.is_finite() {
                println!(
                    "  medial gap between feet: {:.4} m   (L inner {:+.4}, R inner {:+.4})",
                    l_inner - r_inner, l_inner, r_inner
                );
            }
        }
        shot::render(&sv, &im.indices, &palette, (lo, hi), &out, &draws, &[]);
        return;
    }

    // Headless OFFSCREEN RENDER of a retargeted import to PNGs (front/side/3q) — a visual check.
    // Usage: --shot <file.glb> [--rebind-target <name>] [--shot-out <prefix>] [--shot-clip 0x..]
    if let Some(glb) = get("--shot") {
        const IDENT: [[f32; 4]; 4] =
            [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
        let target = get("--rebind-target").unwrap_or_else(|| "pmc_hum_jen_v2".into());
        let out = get("--shot-out").unwrap_or_else(|| "shot".into());
        let im = match import::import_model(std::path::Path::new(&glb)) {
            Ok(i) => i,
            Err(e) => return eprintln!("--shot: {e}"),
        };
        let thash = mercs2_formats::hash::pandemic_hash_m2(target.trim_start_matches('_'));
        let mut w = match app::WadStack::open(&wadpath, &overlays) {
            Ok(s) => s,
            Err(e) => return eprintln!("workshop: {e}"),
        };
        let (tnames, tpos, tparents) = app::target_bone_info(&mut w, thash, &names_or_exit());
        let tmd = match app::load_model_data(&mut w, thash) {
            Ok(m) => m,
            Err(e) => return eprintln!("--shot target {target}: {e}"),
        };
        // NON-DESTRUCTIVE retarget: keep the imported mesh + its own skeleton (bind pose, proportions,
        // gear) untouched; only RELABEL the imported bones with the target's bone-name hashes so the
        // target's clips bind, then transfer the clip's ROTATIONS onto the imported skeleton.
        let r = crate::retarget::Retarget::build_full(
            im.skin_joints.clone(), im.skin_joint_pos.clone(), im.skin_ibm.clone(), im.skin_parents.clone(),
            tnames.clone(), tpos.clone(), tparents,
        );
        let table = r.joint_table(tnames.len().max(1));
        let target_hashes: Vec<u32> = tmd.skin.rig.iter().map(|b| b.name_hash).collect();
        let rig = r.animation_rig(&table, &target_hashes);
        if rig.is_empty() {
            return eprintln!("--shot: import carried no skeleton (need a rigged glTF/glb)");
        }
        // Mesh vertices are used AS AUTHORED; joints keep indexing the import's own bones.
        let mut sv = Vec::with_capacity(im.verts.len());
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for v in &im.verts {
            for k in 0..3 {
                lo[k] = lo[k].min(v.pos[k]);
                hi[k] = hi[k].max(v.pos[k]);
            }
            sv.push(shot::SV {
                pos: v.pos,
                _p0: 0.0,
                normal: v.normal,
                _p1: 0.0,
                uv: v.uv,
                _p2: [0.0, 0.0],
                tangent: v.tangent,
                joints: [v.joints[0] as u32, v.joints[1] as u32, v.joints[2] as u32, v.joints[3] as u32],
                weights: [
                    v.weights[0] as f32 / 255.0, v.weights[1] as f32 / 255.0,
                    v.weights[2] as f32 / 255.0, v.weights[3] as f32 / 255.0,
                ],
                color: v.color,
            });
        }
        // Palette indexed by the IMPORT's own bones. Bind pose (no clip) = identity. With a clip, drive
        // the import's skeleton via CROSS-SKELETON retarget: the clip binds to JEN's rig (source), and
        // its per-bone world rotation deltas are transferred onto the import's bind pose.
        let bone_count = rig.len();
        let jen_hashes: Vec<u32> = tmd.skin.rig.iter().map(|b| b.name_hash).collect();
        let palette: Vec<[[f32; 4]; 4]> = match get("--shot-clip")
            .and_then(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok())
        {
            Some(ch) => match w.clip_for_rig(&jen_hashes, ch) {
                Some(ca) => {
                    let sample = ca.clip.sample_local(ca.clip.duration * 0.35);
                    mercs2_engine::pose::havok_palette_retarget_cross(
                        &rig, &tmd.skin.rig, &table, &sample, &ca.track_to_hier, ca.num_transform_tracks,
                    )
                }
                None => {
                    eprintln!("--shot: clip 0x{ch:08X} does not bind the target rig; rendering bind pose");
                    vec![IDENT; bone_count]
                }
            },
            None => vec![IDENT; bone_count],
        };
        // One untextured range: --shot previews a raw glTF import, which carries no WAD material.
        let draws = vec![shot::DrawTex {
            index_start: 0,
            index_count: im.indices.len() as u32,
            diffuse: None,
            normal: None,
            slot1: None,
            slot1_role: mercs2_engine::render::Slot1Role::None,
            material_flags: 0,
            material_data: mercs2_engine::mesh::NO_MATERIAL_DATA,
            output_alpha: None,
        }];
        shot::render(&sv, &im.indices, &palette, (lo, hi), &out, &draws, &[]);
        return;
    }

    // Headless: render a WAD ASSET (by name/hash, overlay-aware) to PNGs on the engine renderer.
    // Loads the full LOD-block chain (same path as --check/preview), then offscreen-renders it static
    // (identity palette — model-space bake). Writes `<out>_front/_side/_threeq.png`.
    // Usage: --render <name|0xHASH> [--render-out prefix]
    if let Some(arg) = get("--render") {
        let hash = arg
            .strip_prefix("0x")
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .unwrap_or_else(|| mercs2_formats::hash::pandemic_hash_m2(arg.trim_start_matches('_')));
        let out = get("--render-out").unwrap_or_else(|| "render".into());
        let mut w = match app::WadStack::open(&wadpath, &overlays) {
            Ok(s) => s,
            Err(e) => return eprintln!("workshop: cannot open {wadpath}: {e}"),
        };
        let md = match app::load_model_data(&mut w, hash) {
            Ok(md) => md,
            Err(e) => return eprintln!("--render '{arg}' (0x{hash:08X}): {e}"),
        };
        let hier: Vec<u32> = md.skin.rig.iter().map(|b| b.name_hash).collect();
        // What each material slot binds comes from the retail pixel shaders (`shader3.bin` beside the
        // archive).
        let samplers = mercs2_engine::render::pixel_samplers(std::path::Path::new(&wadpath)).unwrap_or_else(|e| {
            eprintln!("--render: {e}");
            std::process::exit(2)
        });

        // List the clips this model's rig can bind, so a clip can be chosen by name rather than
        // guessed at. Names come from the same index the GUI uses.
        if args.iter().any(|a| a == "--render-clips") {
            let idx = index::AssetIndex::build(&w.wads, &w.side, names_or_exit());
            let (clips, names) = app::clips_for_export(&mut w, &arg, &md.skin.rig, &idx);
            println!("--render-clips 0x{hash:08X}: {} clip(s) bind this rig", clips.len());
            for c in &clips {
                let bound = c.track_to_hier.iter().filter(|t| t.is_some()).count();
                println!(
                    "  0x{:08X}  {:<40} {:>3}/{:<3} tracks bound  {:.2}s",
                    c.name_hash,
                    names.get(&c.name_hash).cloned().unwrap_or_default(),
                    bound,
                    c.num_transform_tracks,
                    c.clip.duration
                );
            }
            return;
        }

        // Real skinning: the model's own BLENDINDICES/BLENDWEIGHT, not a single identity bone.
        // Without this the render cannot show a skinning defect at all, which is the whole point.
        let mut sv = shot_verts(&md, 0);

        // IN-PLACE posing, the same call app.rs uses for a WAD model. Correct here because this
        // geometry already lives in its own rig's bind space -- unlike --shot, which previews a
        // foreign import and must retarget across skeletons. No clip = the model's REST palette
        // (`SkinData::bones`: the reference pose retail holds for undriven nodes), the "before
        // animation" view.
        const IDENT: [[f32; 4]; 4] =
            [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
        let rest: Vec<[[f32; 4]; 4]> = if md.skin.bones.is_empty() { vec![IDENT] } else { md.skin.bones.clone() };
        let t_frac: f32 = get("--render-t").and_then(|s| s.parse().ok()).unwrap_or(0.35);
        let flip_green = args.iter().any(|a| a == "--render-flip-green");
        let flat = args.iter().any(|a| a == "--render-flat");
        let mut palette: Vec<[[f32; 4]; 4]> = match get("--render-clip")
            .and_then(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok())
        {
            Some(ch) => match w.clip_for_rig(&hier, ch) {
                Some(ca) => {
                    let bound = ca.track_to_hier.iter().filter(|t| t.is_some()).count();
                    println!(
                        "  clip 0x{ch:08X}: {bound}/{} tracks bound, {:.2}s, sampling t={t_frac}",
                        ca.num_transform_tracks, ca.clip.duration
                    );
                    if bound == 0 {
                        eprintln!("  WARNING: clip binds NO tracks on this rig -- this is a bind pose, not an animation");
                    }
                    let sample = ca.clip.sample_local(ca.clip.duration * t_frac);
                    mercs2_engine::pose::havok_palette_in_place(
                        &md.skin.rig, &sample, &ca.track_to_hier, ca.num_transform_tracks,
                    )
                }
                None => {
                    eprintln!("--render: clip 0x{ch:08X} not found for this rig; rendering the rest pose");
                    rest.clone()
                }
            },
            None => rest.clone(),
        };

        // THE ENGINE'S DRAW GATE. The mesh builder emits a range for every PRMG group it can
        // de-stripe, but the engine only draws a group whose PRMT draw count (+8) is non-zero --
        // and that is exactly the field injection zeroes to neutralise the groups it did not fill.
        // Without this filter the preview renders the DONOR's leftover head, hair and gear inside
        // the import and disagrees with the game, which makes it worse than useless: it would show
        // a defect that is not there and hide one that is.
        // Rung 0 (close-up) with the destruction machine at its pristine default -- the state a
        // freshly-placed instance gets. For a character this is all-true: characters ship no
        // destruction machine, so clause (3) is a no-op for them and only the LOD tier bites.
        let mut rs = app::default_render_state(&mut w, hash);
        // A character KIT (a model carrying a MIXR) holds several heads, bodies and accessories; a
        // spawn shows one outfit of them. `--render-outfits` lists the kit's templates and the
        // outfits each can show (the exe's enumeration, `mercs2_formats::mixr`);
        // `--render-outfit "<template name>"[#n]` renders outfit n (from 1; default 1) of that template —
        // the parts the spawn path sets `visible`, run through the same state machine.
        let list_outfits = args.iter().any(|a| a == "--render-outfits");
        if list_outfits || get("--render-outfit").is_some() {
            let die = |m: String| -> ! {
                eprintln!("--render-outfit: {m}");
                std::process::exit(1)
            };
            let kit = match app::kit_outfits(&mut w, hash) {
                Ok(Some(k)) => k,
                Ok(None) => die(format!("0x{hash:08X} carries no MIXR; it is not a character kit")),
                Err(e) => die(e),
            };
            if list_outfits {
                println!("--render-outfits 0x{hash:08X}: {} parts, {} profiles", kit.mixr.parts.len(), kit.mixr.profiles.len());                for t in &kit.templates {
                    let name = t.label();
                    match kit.mixr.template_outfits(t) {
                        Ok((pi, outfits)) => {
                            println!("  {name:?}: profile {pi} (0x{:08X}), {} outfit(s)", t.profile, outfits.len());
                            for (k, o) in outfits.iter().enumerate() {
                                println!("    {}", kit.mixr.outfit_line(k + 1, *o));
                            }
                        }
                        Err(e) => println!("  {name:?}: {e}"),
                    }
                }
                return;
            }
            let spec = get("--render-outfit").expect("checked above");
            let (name, n) = match spec.rsplit_once('#') {
                Some((a, b)) => match b.parse::<usize>() {
                    Ok(n) if n >= 1 => (a.to_string(), n),
                    _ => die(format!("{spec:?}: the part after '#' is an outfit number from 1")),
                },
                None => (spec.clone(), 1),
            };
            let (pi, outfits) = kit.of_template(&name).unwrap_or_else(|e| die(e));
            let Some(&outfit) = outfits.get(n - 1) else {
                die(format!("{name:?} has {} outfit(s); #{n} does not exist", outfits.len()))
            };
            rs = app::outfit_render_state(&mut w, hash, &kit.mixr, outfit).unwrap_or_else(|e| die(e));
            println!(
                "outfit #{n} of {} for {name:?} (profile {pi}): parts {:?}",
                outfits.len(),
                kit.mixr.parts_of(outfit)
            );
        }
        // `--render-view-state 0xNN` forces the draw gate's view_state, which is otherwise pinned
        // to 0x01 (rung 0). Without it a model's LOD tiers can only be REPORTED, never seen — and
        // "geometry on a 0x02 group previews perfectly and is invisible in game" is a failure this
        // project has already shipped once. Being able to render tier 0x02/0x04/0x08 is what makes
        // that checkable rather than reasoned about.
        if let Some(v) = get("--render-view-state") {
            let t = v.trim();
            match t
                .strip_prefix("0x")
                .map(|h| u8::from_str_radix(h, 16))
                .unwrap_or_else(|| t.parse::<u8>())
            {
                Ok(bits) if bits != 0 => {
                    rs.view_state = bits;
                    println!("view_state forced to 0x{bits:02X}");
                }
                _ => return eprintln!(
                    "--render-view-state '{v}': expected a non-zero tier bitmask, e.g. 0x02"
                ),
            }
        }
        // Keyed by (rung, group): every LOD block numbers its groups from 0, and a multi-block
        // model's close-up geometry lives in a finer block (the allied elite kit's rung-0 bodies are
        // in its `_P001` block). A gate read from the resident container alone dropped those groups
        // and checked overlapping indices against the wrong block's draw counts.
        let gate = shot_gate(&mut w, hash, &md);

        // One range per draw group, each binding its own diffuse. Decoding here (not in `shot`)
        // reuses texpng::decode_bc, which already resolves a streamed texture's resident mip tail.
        let look = ShotLook { samplers: &samplers, flat, flip_green };
        let mut draws = shot_draws(&md, hash, &rs, &gate, &look, 0);
        let untextured = draws.iter().filter(|d| d.diffuse.is_none()).count();
        println!(
            "--render 0x{hash:08X}: {} verts / {} tris / {} draws ({untextured} untextured), {} bones, bbox {:?}..{:?}",
            md.verts.len(),
            md.indices.len() / 3,
            md.draws.len(),
            md.skin.rig.len(),
            md.stats.bbox_min,
            md.stats.bbox_max
        );
        // Ranges with a zero index count are the injector's NEUTRALISED groups. Reporting them
        // separately is what proves this preview draws what the engine draws: if the neutralised
        // geometry were rendered here, the picture would show the donor's leftovers and quietly
        // disagree with the game.
        let live: u32 = draws.iter().map(|d| d.index_count).sum();
        println!(
            "    drawing {} of {} groups (PRMT gate), {live} of {} indices",
            draws.len(),
            md.draws.len(),
            md.indices.len()
        );
        for d in md.draws.iter().filter(|d| gate.contains(&(d.rung, d.group_index)) && d.index_count > 0) {
            if !rs.segment_visible(d.lod_mask, d.node) {
                println!(
                    "    group {:>2}  {:>6} idx  lod 0x{:02X}  node {:>4}  <-- GATED OUT, invisible in game",
                    d.group_index, d.index_count, d.lod_mask, d.node
                );
                continue;
            }
            // lod_mask and node are draw-gate clauses 2 and 3: the engine tests lod_mask against
            // the object's view_state (ANY-bit overlap) and `node` against its node-enable table
            // (negative = no node = always visible). A host group that fails either is invisible in
            // game while rendering fine here, which is precisely how a costume can lose its torso.
            println!(
                "    group {:>2}  {:>6} idx  lod 0x{:02X}  node {:>4}  seg {:>2}  diffuse {}  {}",
                d.group_index,
                d.index_count,
                d.lod_mask,
                d.node,
                d.seg_id,
                d.diffuse.map(|h| format!("0x{h:08X}")).unwrap_or_else(|| "-".into()),
                match d.diffuse {
                    Some(h) if md.textures.contains_key(&h) => "loaded",
                    Some(_) => "MISSING from block",
                    None => "untextured",
                }
            );
        }
        // `--render-rider "<vehicle template name|0xKEY>,<seat type>,<rider name|0xHASH>"` seats a rider
        // in the rendered vehicle the way the game does: the template's `SeatLink` seat of that type
        // (`Seats::of_type`), at the model node its `HardPoint` names (`link_tree::solve`), in the
        // clip the seat's `InVehicle` `Idle` resolves to (`riding::SeatedClips`), sampled at
        // `--render-t`.
        let mut indices = md.indices.clone();
        if let Some(spec) = get("--render-rider") {
            use glam::Mat4;
            let die = |m: String| -> ! {
                eprintln!("--render-rider: {m}");
                std::process::exit(1)
            };
            let parts: Vec<&str> = spec.split(',').map(str::trim).collect();
            let &[template, kind, rider] = parts.as_slice() else {
                die(format!("{spec:?}: expected <vehicle template name|0xKEY>,<seat type>,<rider name|0xHASH>"))
            };
            let hex = |s: &str| s.strip_prefix("0x").and_then(|h| u32::from_str_radix(h, 16).ok());
            let mut assets = mercs2_engine::asset::AssetSource::discover(&wadpath, &[]).unwrap_or_else(|e| die(e));
            let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| die(e));
            let anim = mercs2_engine::game_world::HumanAnimData::load(&mut assets, &templates).unwrap_or_else(|e| die(e));
            let key = hex(template)
                .or_else(|| templates.names.iter().find(|(_, n)| n == template).map(|(k, _)| *k))
                .unwrap_or_else(|| die(format!("no worldentity template is named {template:?}")));
            if templates.models.get(&key) != Some(&hash) {
                die(format!("template 0x{key:08X}'s ModelName is {:08X?}; the rendered model is 0x{hash:08X}", templates.models.get(&key)));
            }
            let links = templates.seats.get(&key).unwrap_or_else(|| die(format!("template 0x{key:08X} has no SeatLink")));
            let nodes = mercs2_engine::game_world::node_places(&md.skin.rig);
            let seats = mercs2_engine::vehicle::Seats(mercs2_engine::game_world::seat_nodes(links, Some(&nodes)));
            let node = seats.of_type(kind).unwrap_or_else(|| die(format!("template 0x{key:08X} has no seat of type {kind:?}")));
            let (at, turn) = node.local.unwrap_or_else(|| die(format!("the model has no node 0x{:08X}", node.seat.hard_point)));
            let clip = mercs2_engine::riding::SeatedClips::of_seat(&anim, key, node.seat.name)
                .unwrap_or_else(|e| die(e))
                .clip(mercs2_engine::riding::Steer::Zero)
                .unwrap_or_else(|| die(format!("seat 0x{:08X} of template 0x{key:08X} loops no Idle clip", node.seat.name)));
            let rider_hash = hex(rider).unwrap_or_else(|| mercs2_formats::hash::pandemic_hash_m2(rider));
            let rmd = app::load_model_data(&mut w, rider_hash).unwrap_or_else(|e| die(format!("{rider:?} (0x{rider_hash:08X}): {e}")));
            let rider_hier: Vec<u32> = rmd.skin.rig.iter().map(|b| b.name_hash).collect();
            let ca = mercs2_engine::game_world::load_named_clips(assets.base_mut(), &rider_hier, &[clip]).unwrap_or_else(|e| die(e)).remove(0);
            let sample = ca.clip.sample_local(ca.clip.duration * t_frac);
            let pose = mercs2_engine::pose::havok_palette_in_place(&rmd.skin.rig, &sample, &ca.track_to_hier, ca.num_transform_tracks);
            // Row-major skin matrices are column-vector matrices read by columns: the seat goes on the left.
            let seat = Mat4::from_rotation_translation(turn, at);
            println!(
                "rider 0x{rider_hash:08X} in seat 0x{:08X} (node 0x{:08X} at {at:?}) of template 0x{key:08X}: clip 0x{clip:08X} at {:.3} s",
                node.seat.name,
                node.seat.hard_point,
                ca.clip.duration * t_frac
            );
            let (joint_base, vertex_base, index_base) = (palette.len() as u32, sv.len() as u32, indices.len() as u32);
            palette.extend(pose.iter().map(|m| (seat * Mat4::from_cols_array_2d(m)).to_cols_array_2d()));
            sv.extend(shot_verts(&rmd, joint_base));
            indices.extend(rmd.indices.iter().map(|i| i + vertex_base));
            let rider_state = app::default_render_state(&mut w, rider_hash);
            let rider_gate = shot_gate(&mut w, rider_hash, &rmd);
            draws.extend(shot_draws(&rmd, rider_hash, &rider_state, &rider_gate, &look, index_base));
        }
        // `--render-views "name:yaw,pitch,distance@x,y,z;…"`: a frame per entry beside the canned three.
        let views: Vec<shot::View> = match get("--render-views") {
            Some(list) => list.split(';').map(shot::View::parse).collect::<Result<_, _>>().unwrap_or_else(|e| {
                eprintln!("--render-views: {e}");
                std::process::exit(2)
            }),
            None => Vec::new(),
        };
        shot::render(&sv, &indices, &palette, (md.stats.bbox_min, md.stats.bbox_max), &out, &draws, &views);
        return;
    }

    // Headless: numerically diagnose the retarget REBIND. Rebinds the import onto the target both ways
    // (world_bind as-is vs transposed) and reports, per key body part, where its verts LAND vs where
    // the target bone actually is — so we can see which convention is correct instead of eyeballing.
    // Usage: --rebind-check <file.glb> [--rebind-target <name>]
    if let Some(file) = get("--rebind-check") {
        let target = get("--rebind-target").unwrap_or_else(|| "pmc_hum_jen_v2".into());
        let im = match import::import_model(std::path::Path::new(&file)) {
            Ok(i) => i,
            Err(e) => return eprintln!("--rebind-check: {e}"),
        };
        let thash = mercs2_formats::hash::pandemic_hash_m2(target.trim_start_matches('_'));
        let mut w = match app::WadStack::open(&wadpath, &overlays) {
            Ok(s) => s,
            Err(e) => return eprintln!("workshop: cannot open {wadpath}: {e}"),
        };
        let (tnames, tpos, tparents) = app::target_bone_info(&mut w, thash, &names_or_exit());
        let tmd = match app::load_model_data(&mut w, thash) {
            Ok(m) => m,
            Err(e) => return eprintln!("--rebind-check target {target}: {e}"),
        };
        let world_bind: Vec<[[f32; 4]; 4]> = tmd.skin.rig.iter().map(|b| b.world_bind).collect();
        let r = crate::retarget::Retarget::build_full(
            im.skin_joints.clone(),
            im.skin_joint_pos.clone(),
            im.skin_ibm.clone(),
            im.skin_parents.clone(),
            tnames.clone(),
            tpos.clone(),
            tparents,
        );
        let table = r.joint_table(tnames.len().max(1));
        // Unit scale source→target from the bind-pose Y extents (inches→metres for a CoD import).
        let yext = |ps: &[[f32; 3]]| {
            let (mut lo, mut hi) = (f32::MAX, f32::MIN);
            for p in ps {
                lo = lo.min(p[1]);
                hi = hi.max(p[1]);
            }
            (hi - lo).max(1e-3)
        };
        let uscale = yext(&tpos) / yext(&im.skin_joint_pos);
        println!("source→target unit scale = {uscale:.5}");
        // Dump the mapping for every hip/pelvis/leg/gear source bone WITH the source and target X sign
        // (side): a mismatch (src +X → tgt −X) is a left/right swap for that bone.
        println!("--- hip/pelvis/gear region mapping (src.x sign vs tgt.x sign) ---");
        for (si, name) in im.skin_joints.iter().enumerate() {
            let ln = name.to_ascii_lowercase();
            if !(ln.contains("hip") || ln.contains("mainroot") || ln.contains("origin")
                || ln.contains("sling") || ln.contains("cosmetic") || ln.contains("holster")
                || ln.contains("knee") || ln.contains("ball"))
            {
                continue;
            }
            let ti = table.get(si).copied().unwrap_or(0);
            let sz = im.skin_joint_pos.get(si).map(|p| p[2]).unwrap_or(0.0); // source side = Z (left=-Z)
            let tx = tpos.get(ti).map(|p| p[0]).unwrap_or(0.0); // target side = X (left=+X)
            let ssrc = if sz < -0.5 { "L" } else if sz > 0.5 { "R" } else { "mid" };
            let stgt = if tx > 0.03 { "L" } else if tx < -0.03 { "R" } else { "mid" };
            let swap = ssrc != stgt && ssrc != "mid" && stgt != "mid";
            println!(
                "  {name:26} src.z={sz:+.2} src-side={ssrc} -> {:20} tgt.x={tx:+.2} tgt-side={stgt} {}",
                tnames.get(ti).cloned().unwrap_or_default(),
                if swap { "*** SIDE SWAP ***" } else { "" }
            );
        }
        // Key source bones and the region they represent — BOTH sides, to catch a left/right swap.
        let probes = [
            "j_mainroot", "j_hip_le", "j_hip_ri", "j_knee_le", "j_knee_ri", "j_wrist_le",
            "j_wrist_ri", "j_shoulder_le", "j_shoulder_ri", "j_hipholster_ri", "j_ankle_le",
            "j_ankle_ri",
        ];
        // Variant A = the world-space rebind the workshop now ships (`Retarget::rebind_matrices`,
        // position snap + shortest-arc direction). Variant B = the legacy `TargetBind·SourceInvBind`
        // form, kept side-by-side so the OFF→MATCH and TWIST collapse between them is visible.
        let tgt_bind_asis: Vec<glam::Mat4> = world_bind.iter().map(glam::Mat4::from_cols_array_2d).collect();
        for (label, legacy) in
            [("A: world-space (new)", false), ("B: legacy TargetBind\u{00B7}SourceInvBind", true)]
        {
            let scale_m = glam::Mat4::from_scale(glam::Vec3::splat(uscale));
            let rebind: Vec<glam::Mat4> = if legacy {
                (0..im.skin_ibm.len())
                    .map(|s| {
                        let t = table.get(s).copied().unwrap_or(0).min(tgt_bind_asis.len().saturating_sub(1));
                        tgt_bind_asis.get(t).copied().unwrap_or(glam::Mat4::IDENTITY)
                            * scale_m
                            * glam::Mat4::from_cols_array_2d(&im.skin_ibm[s])
                    })
                    .collect()
            } else {
                r.rebind_matrices(&table, &tgt_bind_asis)
            };
            let reb = |v: &mesh::Vertex| -> glam::Vec3 {
                let (mut np, mut wsum) = (glam::Vec3::ZERO, 0.0f32);
                for k in 0..4 {
                    let wt = v.weights[k] as f32 / 255.0;
                    if wt <= 0.0 {
                        continue;
                    }
                    let rb = rebind.get(v.joints[k] as usize).copied().unwrap_or(glam::Mat4::IDENTITY);
                    np += wt * rb.transform_point3(glam::Vec3::from(v.pos));
                    wsum += wt;
                }
                if wsum > 1e-6 {
                    np / wsum
                } else {
                    glam::Vec3::from(v.pos)
                }
            };
            // Centroid of the verts whose DOMINANT bone is source joint `si`, in rebound space.
            let src_centroid = |si: usize| -> Option<glam::Vec3> {
                let (mut c, mut n) = (glam::Vec3::ZERO, 0.0f32);
                for v in &im.verts {
                    let dom = (0..4).max_by_key(|&k| v.weights[k]).unwrap();
                    if v.joints[dom] as usize == si && v.weights[dom] > 0 {
                        c += reb(v);
                        n += 1.0;
                    }
                }
                (n > 0.0).then(|| c / n)
            };
            let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
            for v in &im.verts {
                let p = reb(v);
                for k in 0..3 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
            }
            // Determinant sign of a representative rebind matrix — negative = a reflection (mirror),
            // which flips facing (Z) and inverts normals (parts render as invisible backfaces).
            let det = rebind.get(1).map(|m| m.determinant()).unwrap_or(0.0);
            println!(
                "\n[{label}] rebound bbox y {:.2}..{:.2} (height {:.2} m)  rebind det={:.4} {}",
                lo[1], hi[1], hi[1] - lo[1], det,
                if det < 0.0 { "*** REFLECTION (mirror/flip) ***" } else { "" }
            );
            for pname in probes {
                let Some(si) = im.skin_joints.iter().position(|n| n == pname) else { continue };
                let ti = table.get(si).copied().unwrap_or(0);
                let tp = tpos.get(ti).copied().unwrap_or([0.0; 3]);
                let Some(c) = src_centroid(si) else { continue };
                let ok = |a: f32, b: f32| (a - b).abs() < 0.20;
                // TWIST: the position check above can MATCH while the limb is rotationally twisted. Compare
                // the rebound limb direction (this bone's centroid → its mapped child's centroid) against
                // the target bone's bind direction (bone → its target child). A large angle = a twist the
                // position probe can't see — the crumpled-hand failure mode.
                let child_src = r
                    .source_parents
                    .iter()
                    .enumerate()
                    .find(|&(c, &p)| p == si as i32 && table.get(c).copied() != Some(ti))
                    .map(|(c, _)| c);
                let twist = child_src.and_then(|cs| {
                    let cc = src_centroid(cs)?;
                    let tc = table.get(cs).copied().unwrap_or(ti);
                    let limb = (cc - c).normalize_or_zero();
                    let bone = (glam::Vec3::from(tpos.get(tc).copied().unwrap_or(tp)) - glam::Vec3::from(tp))
                        .normalize_or_zero();
                    if limb.length_squared() > 0.0 && bone.length_squared() > 0.0 {
                        Some(limb.dot(bone).clamp(-1.0, 1.0).acos().to_degrees())
                    } else {
                        None
                    }
                });
                println!(
                    "  {pname:14} -> {:18} land ({:+.2},{:+.2},{:+.2}) bone ({:+.2},{:+.2},{:+.2}) {} {}",
                    tnames.get(ti).cloned().unwrap_or_default(),
                    c.x, c.y, c.z, tp[0], tp[1], tp[2],
                    if ok(c.x, tp[0]) && ok(c.y, tp[1]) && ok(c.z, tp[2]) { "MATCH" } else { "OFF" },
                    match twist {
                        Some(a) => format!("TWIST {a:5.1}\u{00B0}{}", if a > 30.0 { " ***" } else { "" }),
                        None => String::new(),
                    }
                );
            }
        }

        // ── POSED-FRAME CHECK ── apply a real clip to the shipping (world-space) rebound mesh and see
        // whether each body part still tracks its (posed) bone. Detects the animation-time bug the
        // static bind check can't: if a limb's verts drift far from its posed bone, the deformation is wrong.
        let tgt_bind: Vec<glam::Mat4> = world_bind.iter().map(glam::Mat4::from_cols_array_2d).collect();
        let rebind = r.rebind_matrices(&table, &tgt_bind);
        let rebound: Vec<glam::Vec3> = im
            .verts
            .iter()
            .map(|v| {
                let (mut np, mut wsum) = (glam::Vec3::ZERO, 0.0f32);
                for k in 0..4 {
                    let wt = v.weights[k] as f32 / 255.0;
                    if wt <= 0.0 {
                        continue;
                    }
                    np += wt
                        * rebind
                            .get(v.joints[k] as usize)
                            .copied()
                            .unwrap_or(glam::Mat4::IDENTITY)
                            .transform_point3(glam::Vec3::from(v.pos));
                    wsum += wt;
                }
                if wsum > 1e-6 {
                    np / wsum
                } else {
                    glam::Vec3::from(v.pos)
                }
            })
            .collect();
        // Optionally test a SPECIFIC clip by hash (--rebind-clip 0x...) loaded via the CHARACTER path
        // (clip_for_rig) — that's where the workshop's jennifer/pistol clips come from — else a normal
        // generic full-body clip.
        let want_clip = get("--rebind-clip")
            .and_then(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok());
        let hier: Vec<u32> = tmd.skin.rig.iter().map(|b| b.name_hash).collect();
        let owned = want_clip.and_then(|h| w.clip_for_rig(&hier, h));
        let clips = w.clips_for_model(&tmd.skin.rig);
        let Some(ca) = owned.as_ref().or_else(|| {
            clips
                .iter()
                .filter(|c| c.num_transform_tracks >= 20 && c.num_transform_tracks <= 70)
                .max_by_key(|c| c.num_transform_tracks)
                .or_else(|| clips.iter().max_by_key(|c| c.num_transform_tracks))
        }) else {
            println!("\n(no clips bind to this rig — can't run posed check)");
            return;
        };
        let sample = ca.clip.sample_local(ca.clip.duration * 0.35);
        let palette = mercs2_engine::pose::havok_palette(
            &tmd.skin.rig,
            &sample,
            &ca.track_to_hier,
            ca.num_transform_tracks,
        );
        let skin_of = |t: usize| glam::Mat4::from_cols_array_2d(&palette[t.min(palette.len() - 1)]);
        // Posed bone position = the bone origin pushed through its skin matrix.
        let posed_bone = |t: usize| skin_of(t).transform_point3(glam::Vec3::from(tpos[t.min(tpos.len() - 1)]));
        let skinned = |i: usize| -> glam::Vec3 {
            let v = &im.verts[i];
            let (mut acc, mut wsum) = (glam::Vec3::ZERO, 0.0f32);
            for k in 0..4 {
                let wt = v.weights[k] as f32 / 255.0;
                if wt <= 0.0 {
                    continue;
                }
                let t = table.get(v.joints[k] as usize).copied().unwrap_or(0);
                acc += wt * skin_of(t).transform_point3(rebound[i]);
                wsum += wt;
            }
            if wsum > 1e-6 {
                acc / wsum
            } else {
                rebound[i]
            }
        };
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for i in 0..im.verts.len() {
            let p = skinned(i);
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        println!(
            "\n== POSED FRAME (clip 0x{:08X}, {} tracks, t={:.2}s) ==",
            ca.name_hash,
            ca.num_transform_tracks,
            ca.clip.duration * 0.35
        );
        println!(
            "posed skinned bbox x {:.2}..{:.2} y {:.2}..{:.2} z {:.2}..{:.2}",
            lo[0], hi[0], lo[1], hi[1], lo[2], hi[2]
        );
        for pname in probes {
            let Some(si) = im.skin_joints.iter().position(|n| n == pname) else { continue };
            let ti = table.get(si).copied().unwrap_or(0);
            // Dominant verts of this source bone.
            let idxs: Vec<usize> = (0..im.verts.len())
                .filter(|&i| {
                    let v = &im.verts[i];
                    let dom = (0..4).max_by_key(|&k| v.weights[k]).unwrap();
                    v.joints[dom] as usize == si && v.weights[dom] > 0
                })
                .collect();
            if idxs.is_empty() {
                continue;
            }
            // Spread (RMS distance from centroid) at BIND (rebound) vs POSED (skinned). A rigid limb
            // keeps its spread → ratio≈1; a twist/collapse/balloon shows ratio far from 1 even when the
            // CENTROID still tracks the bone. This is the distortion the position-only check missed.
            let mean = |f: &dyn Fn(usize) -> glam::Vec3| {
                let s: glam::Vec3 = idxs.iter().map(|&i| f(i)).sum();
                s / idxs.len() as f32
            };
            let rms = |f: &dyn Fn(usize) -> glam::Vec3, c: glam::Vec3| {
                (idxs.iter().map(|&i| (f(i) - c).length_squared()).sum::<f32>() / idxs.len() as f32).sqrt()
            };
            let bind_f: &dyn Fn(usize) -> glam::Vec3 = &|i| rebound[i];
            let pose_f: &dyn Fn(usize) -> glam::Vec3 = &|i| skinned(i);
            let bc = mean(bind_f);
            let pc = mean(pose_f);
            let brms = rms(bind_f, bc);
            let prms = rms(pose_f, pc);
            let ratio = if brms > 1e-4 { prms / brms } else { 0.0 };
            let b = posed_bone(ti);
            let d = (pc - b).length();
            println!(
                "  {pname:14} posed@({:+.2},{:+.2},{:+.2}) dist={:.2} {}  spread {:.3}->{:.3} ratio={:.2} {}",
                pc.x, pc.y, pc.z,
                d,
                if d < 0.25 { "tracks" } else { "DRIFT" },
                brms,
                prms,
                ratio,
                if ratio > 1.6 || ratio < 0.6 { "*** DISTORTED ***" } else { "rigid-ok" }
            );
        }

        // ── JEN NATIVE CONTROL ── pose Jen's OWN mesh with the SAME clip and same metric. If Jen's
        // spread ratios match Roze's, the retarget deforms identically to native (→ any mangling is the
        // clip, not the retarget). If Jen stays rigid where Roze distorts, the retarget is the culprit.
        println!("-- JEN NATIVE (control, same clip) --");
        let jskin = |i: usize| -> glam::Vec3 {
            let v = &tmd.verts[i];
            let (mut acc, mut wsum) = (glam::Vec3::ZERO, 0.0f32);
            for k in 0..4 {
                let wt = v.weights[k] as f32 / 255.0;
                if wt <= 0.0 {
                    continue;
                }
                acc += wt * skin_of(v.joints[k] as usize).transform_point3(glam::Vec3::from(v.pos));
                wsum += wt;
            }
            if wsum > 1e-6 {
                acc / wsum
            } else {
                glam::Vec3::from(v.pos)
            }
        };
        for pname in probes {
            let Some(si) = im.skin_joints.iter().position(|n| n == pname) else { continue };
            let ti = table.get(si).copied().unwrap_or(0);
            let idxs: Vec<usize> = (0..tmd.verts.len())
                .filter(|&i| {
                    let v = &tmd.verts[i];
                    let dom = (0..4).max_by_key(|&k| v.weights[k]).unwrap();
                    v.joints[dom] as usize == ti && v.weights[dom] > 0
                })
                .collect();
            if idxs.is_empty() {
                continue;
            }
            let mean = |f: &dyn Fn(usize) -> glam::Vec3| {
                idxs.iter().map(|&i| f(i)).sum::<glam::Vec3>() / idxs.len() as f32
            };
            let rms = |f: &dyn Fn(usize) -> glam::Vec3, c: glam::Vec3| {
                (idxs.iter().map(|&i| (f(i) - c).length_squared()).sum::<f32>() / idxs.len() as f32).sqrt()
            };
            let bind_f: &dyn Fn(usize) -> glam::Vec3 = &|i| glam::Vec3::from(tmd.verts[i].pos);
            let pose_f: &dyn Fn(usize) -> glam::Vec3 = &jskin;
            let brms = rms(bind_f, mean(bind_f));
            let prms = rms(pose_f, mean(pose_f));
            let ratio = if brms > 1e-4 { prms / brms } else { 0.0 };
            println!(
                "  {:18} spread bind={:.3} posed={:.3} ratio={:.2} {}",
                tnames.get(ti).cloned().unwrap_or_default(),
                brms,
                prms,
                ratio,
                if ratio > 1.6 || ratio < 0.6 { "*** DISTORTED ***" } else { "rigid-ok" }
            );
        }
        return;
    }

    // Headless: dump a model's HIER bone names in index order (the strings the retarget maps onto).
    if let Some(arg) = get("--bones") {
        let hash = arg
            .strip_prefix("0x")
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .unwrap_or_else(|| mercs2_formats::hash::pandemic_hash_m2(arg.trim_start_matches('_')));
        let mut w = match app::WadStack::open(&wadpath, &overlays) {
            Ok(s) => s,
            Err(e) => return eprintln!("workshop: cannot open {wadpath}: {e}"),
        };
        let (names, pos, _parents) = app::target_bone_info(&mut w, hash, &names_or_exit());
        println!("{arg} (0x{hash:08X}): {} bones", names.len());
        for (i, (n, p)) in names.iter().zip(pos.iter()).enumerate() {
            println!("{i:3} {n}  [{:.3}, {:.3}, {:.3}]", p[0], p[1], p[2]);
        }
        return;
    }

    if let Some(arg) = get("--check") {
        let hash = arg
            .strip_prefix("0x")
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .unwrap_or_else(|| mercs2_formats::hash::pandemic_hash_m2(arg.trim_start_matches('_')));
        let mut w = match app::WadStack::open(&wadpath, &overlays) {
            Ok(s) => s,
            Err(e) => return eprintln!("workshop: cannot open {wadpath}: {e}"),
        };
        let container = match w.extract_container(hash) {
            Ok(c) => c,
            Err(e) => return eprintln!("--check '{arg}' (0x{hash:08X}): {e}"),
        };
        // What resolving ONE model cost the asset layer: the owning block went resident and every
        // chunk it carries (sibling models, the resident texture tail, the scrub) is now registered.
        // `shadowed` counts chunks a later block re-declared and lost to the first-wins insert rule.
        let rs = w.registry.stats();
        println!(
            "asset layer: {} resident block(s), {} chunk(s) registered, {} shadowed, {} evicted",
            rs.resident_blocks, rs.registered_chunks, rs.shadowed_total, rs.evicted_total
        );
        // Load through the SAME path the preview and the exporter use: the full LOD-block chain.
        // `build_indexed_from_container` reads only the resident block, so for any model whose near
        // geometry lives in a finer rung it found nothing and reported "no placed drawing groups" —
        // a false failure. `civ_hum_beachfemale_a` is the case in point: its resident container holds
        // only mask-0x08 (far) geometry, and `Model::load` assembles 2 rungs / 15 draws just fine.
        match app::load_model_data(&mut w, hash) {
            Ok(md) => {
                let (verts, indices, draws, stats) = (&md.verts, &md.indices, &md.draws, &md.stats);
                let mut tex_all = std::collections::HashSet::new();
                for d in draws {
                    tex_all.extend(mercs2_engine::render::material_textures(d).into_iter().flatten());
                }
                // `load_model_data` already resolved every slot at full resolution.
                let tex_ok = md.textures.len();
                let tiers: Vec<String> = md.tiers.iter().map(|b| format!("0x{b:02X}")).collect();
                let skin = &md.skin;
                let clips = w.clips_for_model(&skin.rig);
                println!(
                    "0x{hash:08X}: {} verts, {} tris, {} draw groups, {} bones, {} clips, {tex_ok}/{} textures, tiers [{}], bbox {:?}..{:?}",
                    verts.len(),
                    indices.len() / 3,
                    draws.len(),
                    skin.rig.len(),
                    clips.len(),
                    tex_all.len(),
                    tiers.join(" "),
                    stats.bbox_min,
                    stats.bbox_max
                );
                // The engine's destruction state machine (game data — see --states for the dump).
                if let Some(sm) = mercs2_formats::orchestrator::parse_state_machine(&container) {
                    println!(
                        "destruction state machine: {} switch node(s), {} state(s), {} switch slot(s)",
                        sm.nodes.len(),
                        sm.nodes.iter().map(|n| n.states.len()).sum::<usize>(),
                        sm.switch_slots.len()
                    );
                }

                // Character-specific clip set (the AnimationLookup chain), when the name maps.
                if let Some(sel) = w.anim_selector() {
                    for cand in app::character_candidates(&arg) {
                        let key = mercs2_formats::anim_select::AnimSelector::character_name(&cand);
                        let rows = sel.character_clips(key);
                        if !rows.is_empty() {
                            let mut clips: Vec<u32> = rows.iter().map(|r| r.clip).collect();
                            clips.sort_unstable();
                            clips.dedup();
                            println!(
                                "character '{cand}' (0x{key:08X}): {} lookup rows, {} distinct clips; first 8: {}",
                                rows.len(),
                                clips.len(),
                                clips
                                    .iter()
                                    .take(8)
                                    .map(|c| format!("0x{c:08X}"))
                                    .collect::<Vec<_>>()
                                    .join(" ")
                            );
                            // ActionTable coverage: how many of this character's handles have
                            // state rows, and the loadout-context row count.
                            let mut handles: Vec<u32> = rows.iter().map(|r| r.handle).collect();
                            handles.sort_unstable();
                            handles.dedup();
                            let with_actions = handles
                                .iter()
                                .filter(|&&h| !sel.handle_actions(h).is_empty())
                                .count();
                            let action_rows: usize =
                                handles.iter().map(|&h| sel.handle_actions(h).len()).sum();
                            let ctx_rows: usize =
                                handles.iter().map(|&h| sel.lookup_context(h, key).len()).sum();
                            println!(
                                "  ActionTable: {with_actions}/{} handles have state rows ({action_rows} rows); {ctx_rows} loadout-context rows",
                                handles.len()
                            );
                            break;
                        }
                    }
                }
            }
            Err(e) => eprintln!("--check '{arg}' (0x{hash:08X}): container parse FAILED: {e}"),
        }
        return;
    }

    app::run(gui_options());
}

/// Every hash `names.bin` is actually asked to resolve: ASET catalog assets, animgroup clip names, and
/// Extract a GLB into per-primitive parts (world-space geometry baked from the node transforms) for
/// a fresh-skeleton inject. Each primitive → one `SkelRawPart`; a primitive whose material name (or
/// its owning node's name) contains "rotor" is flagged to ride the donor's engine-spun rotor node.
/// Materials all point at donor slot 0 for now (real skins are a later pass).
fn extract_skel_parts(
    path: &std::path::Path,
) -> Result<
    (
        Vec<publish::SkelRawPart>,
        Vec<Option<(u32, u32, Vec<u8>)>>, // diffuse (slot 0)
        Vec<Option<(u32, u32, Vec<u8>)>>, // specular (slot 1)
        Vec<Option<(u32, u32, Vec<u8>)>>, // normal (slot 2)
    ),
    String,
> {
    use mercs2_formats::model_inject::ExternalMesh;
    let (doc, buffers, images) =
        gltf::import(path).map_err(|e| format!("gltf import: {e}"))?;
    let buf = |b: gltf::Buffer| buffers.get(b.index()).map(|d| &d.0[..]);

    // Per-material base-colour image as straight RGBA8 (index by glTF material index). None = the
    // material carries no diffuse texture (keep the donor's skin for parts using it).
    let to_rgba = |img: &gltf::image::Data| -> Option<(u32, u32, Vec<u8>)> {
        use gltf::image::Format::*;
        let (w, h, p) = (img.width, img.height, &img.pixels);
        let rgba: Vec<u8> = match img.format {
            R8G8B8A8 => p.clone(),
            R8G8B8 => p.chunks_exact(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect(),
            R8 => p.iter().flat_map(|&v| [v, v, v, 255]).collect(),
            R8G8 => p.chunks_exact(2).flat_map(|c| [c[0], c[0], c[0], c[1]]).collect(),
            _ => return None, // 16-bit / float formats: skip (rare for game skins)
        };
        Some((w, h, rgba))
    };
    let mat_count = doc.materials().len().max(1);
    // slot 0 = diffuse (baseColor), slot 1 = specular (metallicRoughness / JC2 _mpm),
    // slot 2 = normal (normalTexture / JC2 _nrm). Empirically-confirmed MTRL slot order.
    let mut mat_images: Vec<Option<(u32, u32, Vec<u8>)>> = vec![None; mat_count];
    let mut spec_images: Vec<Option<(u32, u32, Vec<u8>)>> = vec![None; mat_count];
    let mut normal_images: Vec<Option<(u32, u32, Vec<u8>)>> = vec![None; mat_count];
    for m in doc.materials() {
        let Some(idx) = m.index() else { continue };
        if let Some(t) = m.pbr_metallic_roughness().base_color_texture() {
            if let Some(img) = images.get(t.texture().source().index()) {
                mat_images[idx] = to_rgba(img);
            }
        }
        // metallicRoughness is the usual slot-1 carrier, but a Blender/Substance export of a game rip
        // often has none and puts the gloss under KHR_materials_specular — without the fallback those
        // materials silently keep the DONOR's specular instead of the mod's.
        let spec = m
            .pbr_metallic_roughness()
            .metallic_roughness_texture()
            .or_else(|| m.specular().and_then(|s| s.specular_texture()))
            .or_else(|| m.specular().and_then(|s| s.specular_color_texture()));
        if let Some(t) = spec {
            if let Some(img) = images.get(t.texture().source().index()) {
                spec_images[idx] = to_rgba(img);
            }
        }
        if let Some(t) = m.normal_texture() {
            if let Some(img) = images.get(t.texture().source().index()) {
                normal_images[idx] = to_rgba(img);
            }
        }
    }

    // column-major 4x4 multiply (glTF), point/dir transforms.
    fn mm(a: &[[f32; 4]; 4], b: &[[f32; 4]; 4]) -> [[f32; 4]; 4] {
        let mut o = [[0f32; 4]; 4];
        for c in 0..4 {
            for r in 0..4 {
                for k in 0..4 {
                    o[c][r] += a[k][r] * b[c][k];
                }
            }
        }
        o
    }
    fn mp(m: &[[f32; 4]; 4], p: [f32; 3]) -> [f32; 3] {
        [
            m[0][0] * p[0] + m[1][0] * p[1] + m[2][0] * p[2] + m[3][0],
            m[0][1] * p[0] + m[1][1] * p[1] + m[2][1] * p[2] + m[3][1],
            m[0][2] * p[0] + m[1][2] * p[1] + m[2][2] * p[2] + m[3][2],
        ]
    }
    fn md(m: &[[f32; 4]; 4], v: [f32; 3]) -> [f32; 3] {
        let o = [
            m[0][0] * v[0] + m[1][0] * v[1] + m[2][0] * v[2],
            m[0][1] * v[0] + m[1][1] * v[1] + m[2][1] * v[2],
            m[0][2] * v[0] + m[1][2] * v[1] + m[2][2] * v[2],
        ];
        let l = (o[0] * o[0] + o[1] * o[1] + o[2] * o[2]).sqrt().max(1e-8);
        [o[0] / l, o[1] / l, o[2] / l]
    }
    const IDENT: [[f32; 4]; 4] =
        [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

    let scene = doc.default_scene().or_else(|| doc.scenes().next()).ok_or("no scene")?;
    let mut parts = Vec::new();
    let mut stack: Vec<(gltf::Node, [[f32; 4]; 4])> =
        scene.nodes().map(|n| (n, IDENT)).collect();
    while let Some((node, parent)) = stack.pop() {
        let world = mm(&parent, &node.transform().matrix());
        for c in node.children() {
            stack.push((c, world));
        }
        let node_name = node.name().unwrap_or("").to_ascii_lowercase();
        let Some(mesh) = node.mesh() else { continue };
        for prim in mesh.primitives() {
            let reader = prim.reader(buf);
            let Some(pos) = reader.read_positions() else { continue };
            let positions: Vec<[f32; 3]> = pos.map(|p| mp(&world, p)).collect();
            let normals: Vec<[f32; 3]> = reader
                .read_normals()
                .map(|it| it.map(|n| md(&world, n)).collect())
                .unwrap_or_else(|| vec![[0.0, 1.0, 0.0]; positions.len()]);
            let uvs: Vec<[f32; 2]> = reader
                .read_tex_coords(0)
                .map(|tc| tc.into_f32().collect())
                .unwrap_or_else(|| vec![[0.0, 0.0]; positions.len()]);
            let idx: Vec<u32> = match reader.read_indices() {
                Some(ind) => ind.into_u32().collect(),
                None => (0..positions.len() as u32).collect(),
            };
            let tris: Vec<[u32; 3]> = idx.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
            if positions.is_empty() || tris.is_empty() {
                continue;
            }
            let mat = prim.material();
            let mat_name = mat.name().unwrap_or("").to_ascii_lowercase();
            let is_rotor = mat_name.contains("rotor") || node_name.contains("rotor");
            let label = node
                .name()
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("mat{}", mat.index().unwrap_or(0)));
            parts.push(publish::SkelRawPart {
                label,
                mesh: ExternalMesh {
                    positions,
                    normals,
                    uvs,
                    tris,
                    joints: Vec::new(),
                    weights: Vec::new(),
                },
                is_rotor,
                material_index: mat.index().unwrap_or(0) as u32,
            });
        }
    }
    if parts.is_empty() {
        return Err("no mesh primitives in GLB".into());
    }
    Ok((parts, mat_images, spec_images, normal_images))
}

/// HIER node names (bone/hardpoint). The rainbow table names ~972k hashes but only these ~tens-of-k are
/// ever displayed, so intersecting against this set drops the speculative-candidate bulk. Returns an
/// EMPTY set if the WAD can't be opened (released binary with no game data) — the caller then skips
/// trimming rather than writing an empty pack.
fn referenced_hashes(wadpath: &str, overlays: &[String]) -> Result<std::collections::HashSet<u32>, String> {
    use std::collections::HashSet;
    // Scan the WHOLE open stack, not just the base. A patch WAD carries its own assets (260 models /
    // 1,259 textures in the retail vz-patch), and a hash that lives ONLY there was previously absent
    // from `referenced`, so the trim below silently deleted its name — the workshop could never show
    // a name for any patch/DLC-only asset no matter how many were recovered, and it failed quietly:
    // the name was in the corpus, hash-verified, and just never appeared.
    let mut set: HashSet<u32> = HashSet::new();
    for p in std::iter::once(wadpath).chain(overlays.iter().map(|s| s.as_str())) {
        set.extend(referenced_hashes_one(p)?);
    }
    Ok(set)
}

/// The per-WAD scan behind [`referenced_hashes`]. An error when an `animationtable` asset does not
/// extract or parse ([`animtable_values`]).
fn referenced_hashes_one(wadpath: &str) -> Result<std::collections::HashSet<u32>, String> {
    use mercs2_engine::wad;
    use std::collections::{BTreeMap, HashSet};
    let mut set: HashSet<u32> = HashSet::new();
    let Ok(mut w) = wad::open(wadpath) else {
        eprintln!("[pack] no WAD at {wadpath} — writing UNTRIMMED names.bin");
        return Ok(set);
    };
    for (asset_hash, _type, _prim) in wad::all_asets(&w) {
        set.insert(asset_hash);
    }
    // HIER node hashes: sweep models grouped by block so each block decompresses once.
    let mut by_block: BTreeMap<u16, Vec<u32>> = BTreeMap::new();
    for (hash, block) in wad::model_list_all(&w) {
        by_block.entry(block).or_default().push(hash);
    }
    for (block, models) in by_block {
        let Ok(dec) = wad::decompress_block_index(&mut w, block) else { continue };
        for m in models {
            // Fast path from the decompressed block; fall back to full extraction for multi-block
            // models model_span_in can't resolve (e.g. al_veh_boat_destroyer).
            let mut hier = wad::model_span_in(&dec, m)
                .map(|c| mercs2_formats::orchestrator::parse_hier(&c))
                .unwrap_or_default();
            if hier.is_empty() {
                if let Ok(c) = wad::extract_container(&mut w, m) {
                    hier = mercs2_formats::orchestrator::parse_hier(&c);
                }
            }
            for n in hier {
                set.insert(n.hash);
            }
        }
    }
    // animgroup clip name-hashes + the per-track BONE hashes (catches anim-only bones like bone_rotor
    // / bone_yaw_radar that live in no mesh HIER) + any serialized skeleton bones.
    for blk in wad::animgroup_blocks(&w) {
        let Ok(dec) = wad::decompress_block_index(&mut w, blk) else { continue };
        if let Ok(ag) = mercs2_formats::animgroup::parse_animgroup(&dec) {
            if let Some(sk) = &ag.skeleton {
                set.extend(sk.bone_name_hashes.iter().copied());
            }
            for c in &ag.clips {
                set.insert(c.name_hash);
                set.extend(c.binding.track_to_bone_hash.iter().copied());
            }
        }
    }
    // The animation tables' values (Stance, Action, equipment class, CharacterName, …), which the
    // model preview's clip list names its clips by.
    set.extend(animtable_values(&mut w)?);
    Ok(set)
}

/// Every value an `animationtable` asset of `w` holds: each column name's hash, every `VALU` cell
/// (the defaults row and the data rows), and the `ASTO` pool. An error naming the table when one
/// does not extract or parse.
fn animtable_values(w: &mut mercs2_engine::wad::Wad) -> Result<std::collections::HashSet<u32>, String> {
    use mercs2_formats::anim_select::{AnimTable, TYPE_ANIMTABLE};
    let type_id = mercs2_formats::aset_type_ids::type_id_for_type_hash(TYPE_ANIMTABLE)
        .ok_or_else(|| format!("no ASET type id for the animationtable type 0x{TYPE_ANIMTABLE:08X}"))?;
    let tables: std::collections::BTreeSet<u32> = mercs2_engine::wad::all_asets(w)
        .into_iter()
        .filter(|&(_, t, _)| t == type_id)
        .map(|(h, _, _)| h)
        .collect();
    let mut set = std::collections::HashSet::new();
    for h in tables {
        let cont = mercs2_engine::wad::extract_container_typed(w, h, TYPE_ANIMTABLE)
            .map_err(|e| format!("animationtable 0x{h:08X}: {e}"))?;
        let t = AnimTable::parse(&cont).map_err(|e| format!("animationtable 0x{h:08X}: {e}"))?;
        set.extend(t.cols().iter().map(|c| mercs2_formats::hash::pandemic_hash_m2(c)));
        set.extend(t.defaults().iter().copied());
        set.extend(t.data_rows().flatten().copied());
        set.extend(t.pool().iter().copied());
    }
    Ok(set)
}

/// The checkout this binary was built from (the workspace root, two levels above this crate's
/// manifest). `--pack-data` reads its in-repo sources here and nowhere else.
fn repo_root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The reference files committed in the repo's `workshop_data/` that `--pack-data` copies into
/// every bundle: the captioned audio inventory (`audioidx`), and the Japanese face the Text page
/// draws with (`gui::theme::CJK_FONT`) with its license.
const REPO_BUNDLE_FILES: [&str; 3] = ["audio_manifest.json", gui::theme::CJK_FONT, "NotoSansJP-OFL.txt"];

/// The committed production lookup: this crate's `data/production_names.json` (curated,
/// hash-verified node/asset names) in the checkout this binary was built from. `Ok(None)` when
/// that path is not a file (the regeneration step in `data/README.md` packs without it); an error
/// when it is a file that cannot be read or parsed. Every `(hash, name)` pair on this crate's
/// `data/rejected_names.json` is dropped, so the table that regenerates from `names.bin` keeps
/// none of that debris.
fn load_production_names() -> Result<Option<std::collections::HashMap<u32, String>>, String> {
    let cand = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("data/production_names.json");
    if !cand.is_file() {
        return Ok(None);
    }
    let txt = std::fs::read_to_string(&cand).map_err(|e| format!("{}: {e}", cand.display()))?;
    let v: serde_json::Value =
        serde_json::from_str(&txt).map_err(|e| format!("{}: bad JSON: {e}", cand.display()))?;
    let map = v
        .get("pandemic_hash_m2")
        .and_then(|m| m.as_object())
        .ok_or_else(|| format!("{}: no `pandemic_hash_m2` object", cand.display()))?;
    let rejected = index::load_rainbow_json(&index::crate_data_file("rejected_names.json")?)?;
    let mut out = std::collections::HashMap::with_capacity(map.len());
    for (k, name) in map {
        if let (Ok(h), Some(n)) = (u32::from_str_radix(k.trim_start_matches("0x"), 16), name.as_str()) {
            if rejected.get(&h).map(String::as_str) != Some(n) {
                out.insert(h, n.to_string());
            }
        }
    }
    eprintln!("[pack] names source: {}", cand.display());
    Ok(Some(out))
}

/// Whether `src` and `dst` are the same file on disk. `dst` not existing is `false`. On Unix this
/// compares device and inode, so a hard link or a differently spelled path to the same file counts;
/// elsewhere it compares the canonicalized paths.
fn same_file(src: &std::path::Path, dst: &std::path::Path) -> Result<bool, String> {
    if !dst.exists() {
        return Ok(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let a = std::fs::metadata(src).map_err(|e| format!("{}: {e}", src.display()))?;
        let b = std::fs::metadata(dst).map_err(|e| format!("{}: {e}", dst.display()))?;
        Ok(a.dev() == b.dev() && a.ino() == b.ino())
    }
    #[cfg(not(unix))]
    {
        let a = std::fs::canonicalize(src).map_err(|e| format!("{}: {e}", src.display()))?;
        let b = std::fs::canonicalize(dst).map_err(|e| format!("{}: {e}", dst.display()))?;
        Ok(a == b)
    }
}

/// Copy each of [`REPO_BUNDLE_FILES`] from `src_dir` into `out`. A file whose destination already
/// IS the source (`out` is the repo's own `workshop_data/`, as in the release workflow) is left in
/// place. The caller checks every source exists before anything is written.
fn copy_repo_bundle_files(src_dir: &std::path::Path, out: &std::path::Path) -> Result<(), String> {
    for name in REPO_BUNDLE_FILES {
        let src = src_dir.join(name);
        let dst = out.join(name);
        if same_file(&src, &dst)? {
            eprintln!("[pack] {name}: already in place at {}", dst.display());
            continue;
        }
        std::fs::copy(&src, &dst).map_err(|e| format!("{} -> {}: {e}", src.display(), dst.display()))?;
        eprintln!("[pack] {name} <- {}", src.display());
    }
    Ok(())
}

/// `--pack-data <dir>`: assemble the reference bundle into `out`, a portable directory.
///
/// Every source is read from the checkout this binary was built from:
/// * this crate's `data/live_registry_hashes.csv`, `data/spawnable_templates.csv` and
///   `data/mercs2-ecs/`, copied into the bundle;
/// * the script corpora vendored in `mercs2_script` (`corpus::root`, `corpus::dlc_root`), copied
///   into the bundle's `lua/` and `lua_dlc/`;
/// * the [`REPO_BUNDLE_FILES`] committed in the repo's `workshop_data/` ([`repo_root`]), copied into
///   the bundle;
/// * the names, from this crate's `data/production_names.json` (see [`load_production_names`]).
///   Only when that file is absent are they merged from the raw corpora
///   ([`index::load_all_names_raw`]), which adds dev-machine files named by `.mercs2-local.toml`.
///
/// A missing source is an error naming it, raised before anything is written.
///
/// An existing `manifest.json` is removed before anything else is written, and the new one is
/// written last; its presence marks `out` as a complete bundle for [`index::data_home`].
fn pack_data(
    out: &std::path::Path,
    // `None` when no game install was found. Only the raw-corpora path below needs it; the
    // committed-production-names path is fully self-contained, so a missing WAD is not fatal here.
    wadpath: Option<&str>,
    // The patch/DLC overlays opened on top of the base — their assets must be scanned too, or the
    // trim drops every patch-only name. See `referenced_hashes`.
    overlays: &[String],
) -> Result<(), String> {
    use mercs2_engine::script::corpus;
    use mercs2_formats::game_paths::LOCAL_CONFIG;
    let start = std::env::current_dir().map_err(|e| format!("current directory: {e}"))?;
    let mut files: Vec<(std::path::PathBuf, &str)> = Vec::new();
    for name in ["live_registry_hashes.csv", "spawnable_templates.csv"] {
        files.push((index::crate_data_file(name)?, name));
    }
    let ecs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("data").join("mercs2-ecs");
    if !ecs.is_dir() {
        return Err(format!(
            "{} is not a directory (committed in the checkout {} was built from)",
            ecs.display(),
            env!("CARGO_PKG_NAME")
        ));
    }
    let lua = corpus::root().ok_or(format!(
        "the script corpus mercs2_script/corpus/mercs2-luacd/src (or {}) is not a directory",
        corpus::CORPUS_ENV
    ))?;
    let lua_dlc = corpus::dlc_root()
        .ok_or("the DLC script corpus mercs2_script/corpus/mercs2-dlc-luacd/src is not a directory")?;
    let trees: Vec<(std::path::PathBuf, &str)> = vec![(ecs, "ecs_schemas"), (lua, "lua"), (lua_dlc, "lua_dlc")];
    let repo = repo_root();
    let repo_bundle = repo.join("workshop_data");
    for name in REPO_BUNDLE_FILES {
        let src = repo_bundle.join(name);
        if !src.is_file() {
            return Err(format!(
                "{} is not a file (committed in this repo's workshop_data/, the checkout {} was built from)",
                src.display(),
                env!("CARGO_PKG_NAME")
            ));
        }
    }

    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let manifest_path = out.join(index::BUNDLE_MANIFEST);
    if manifest_path.exists() {
        std::fs::remove_file(&manifest_path)
            .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
    }

    // 1. names.bin. PREFERRED source: the committed, curated `data/production_names.json` that ships
    // IN this crate. The raw corpora + WAD-trim path runs only when the production file is absent.
    let (names, full) = match load_production_names()? {
        Some(p) => {
            eprintln!("[pack] names.bin: from committed data/production_names.json ({} names)", p.len());
            let n = p.len();
            (p, n)
        }
        None => {
            eprintln!("[pack] no production_names.json — merging raw name corpora (slow one-time parse)…");
            let mut names = index::load_all_names_raw(&start)?;
            if names.is_empty() {
                return Err(format!("the raw name corpora named in {LOCAL_CONFIG} merged to zero names"));
            }
            let full = names.len();
            let referenced = match wadpath {
                Some(w) => {
                    eprintln!(
                        "[pack] scanning WAD + {} overlay(s) for referenced hashes (assets + clips + bone nodes + animation tables)…",
                        overlays.len()
                    );
                    referenced_hashes(w, overlays)?
                }
                // No install: ship the whole pool rather than nothing. Untrimmed is bigger, never wrong.
                None => {
                    eprintln!("[pack] no WAD — writing UNTRIMMED names.bin");
                    Default::default()
                }
            };
            if !referenced.is_empty() {
                names.retain(|h, _| referenced.contains(h));
            }
            (names, full)
        }
    };
    index::write_names_pack(&out.join("names.bin"), &names).map_err(|e| e.to_string())?;
    eprintln!(
        "[pack] names.bin: {} names (source pool {full})",
        names.len(),
    );

    // 2. Structured reference tables + corpora, copied verbatim for the insight features.
    for (src, dest) in files {
        std::fs::copy(&src, out.join(dest)).map_err(|e| format!("{}: {e}", src.display()))?;
        eprintln!("[pack] {dest} <- {}", src.display());
    }
    for (src, dest) in trees {
        let n = copy_tree(&src, &out.join(dest))?;
        eprintln!("[pack] {dest}/: {n} files <- {}", src.display());
    }
    // 3. The reference files committed in this repo's `workshop_data/`.
    copy_repo_bundle_files(&repo_bundle, out)?;

    // 4. Manifest (provenance + counts), written last.
    let repo_contents: String = REPO_BUNDLE_FILES.iter().map(|f| format!(", \"{f}\"")).collect();
    let manifest = format!(
        "{{\n  \"format\": 1,\n  \"names\": {},\n  \"sources\": [\"bone_name_candidates\", \"rainbow_table\", \"live_registry\"],\n  \"contents\": [\"names.bin\", \"live_registry_hashes.csv\", \"spawnable_templates.csv\", \"ecs_schemas/\", \"lua/\", \"lua_dlc/\"{repo_contents}]\n}}\n",
        names.len()
    );
    std::fs::write(&manifest_path, manifest)
        .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
    println!("packed workshop_data -> {}", out.display());
    Ok(())
}

/// Recursive copy; returns the number of files copied.
fn copy_tree(src: &std::path::Path, dst: &std::path::Path) -> Result<usize, String> {
    std::fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    let mut n = 0usize;
    for entry in std::fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let p = entry.path();
        let d = dst.join(entry.file_name());
        if p.is_dir() {
            n += copy_tree(&p, &d)?;
        } else {
            std::fs::copy(&p, &d).map_err(|e| e.to_string())?;
            n += 1;
        }
    }
    Ok(n)
}

#[cfg(all(test, feature = "retail"))]
mod pack_retail_tests {
    /// The trim keeps the animation tables' values, which the clip list names clips by: Upright,
    /// Rifle, InVehicle (state and equipment cells) and mattias (a CharacterName cell).
    #[test]
    fn the_trim_keeps_the_animation_table_values() {
        let set = super::referenced_hashes(&crate::app::retail_vz_wad(), &[]).unwrap_or_else(|e| panic!("{e}"));
        for name in ["Upright", "Rifle", "InVehicle", "mattias"] {
            let h = mercs2_formats::hash::pandemic_hash_m2(name);
            assert!(set.contains(&h), "the trim drops {name} 0x{h:08X}");
        }
    }
}

#[cfg(test)]
mod pack_tests {
    use super::*;

    /// A scratch directory holding every [`REPO_BUNDLE_FILES`] entry, each with distinct content.
    fn source_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("m2ws_pack_{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in REPO_BUNDLE_FILES {
            std::fs::write(dir.join(name), format!("content of {name}")).unwrap();
        }
        dir
    }

    #[test]
    fn repo_bundle_files_are_copied_into_the_bundle() {
        let src = source_dir("copy_src");
        let out = std::env::temp_dir().join("m2ws_pack_copy_out");
        let _ = std::fs::remove_dir_all(&out);
        std::fs::create_dir_all(&out).unwrap();
        copy_repo_bundle_files(&src, &out).unwrap();
        for name in REPO_BUNDLE_FILES {
            assert_eq!(std::fs::read_to_string(out.join(name)).unwrap(), format!("content of {name}"));
        }
        let _ = std::fs::remove_dir_all(&src);
        let _ = std::fs::remove_dir_all(&out);
    }

    /// Packing into the source folder itself, where every source is also its destination, leaves
    /// every file byte-for-byte intact.
    #[test]
    fn packing_into_the_source_folder_leaves_the_files_intact() {
        let src = source_dir("self");
        copy_repo_bundle_files(&src, &src).unwrap();
        for name in REPO_BUNDLE_FILES {
            assert_eq!(
                std::fs::read_to_string(src.join(name)).unwrap(),
                format!("content of {name}"),
                "{name} was altered by copying onto itself"
            );
        }
        // The same folder reached through a different spelling of its path.
        let dotted = src.join(".");
        copy_repo_bundle_files(&src, &dotted).unwrap();
        for name in REPO_BUNDLE_FILES {
            assert_eq!(std::fs::read_to_string(src.join(name)).unwrap(), format!("content of {name}"));
        }
        let _ = std::fs::remove_dir_all(&src);
    }

    /// The committed sources `--pack-data` reads exist in the checkout this binary is built from.
    #[test]
    fn the_repo_holds_every_committed_bundle_file() {
        let dir = repo_root().join("workshop_data");
        for name in REPO_BUNDLE_FILES {
            assert!(dir.join(name).is_file(), "{} is missing", dir.join(name).display());
        }
    }
}
