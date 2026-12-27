//! GAME render/boot: the full third-person + free-fly world render path — player avatar, TPS/free
//! camera toggle, and the 19-stage full load (`LOAD_PHASES`: terrain / heightmap / player / clips /
//! c3 cells / placements / interior / props / …). This is GAME code: it spawns the player + the PMC interior + world
//! content, driving the asset-agnostic engine through its public API (`mercs2_engine::{wad, mesh, pose,
//! scene, render, game_world, worldutil}` + `crate::pmc`).
//!
//! Recovered from the pre-teardown engine bin (git 78944ed) — it was wrongly deleted with that bin
//! (it is render/boot code, not the engine). [`Mercs2Game`] (the `Game` impl handed to
//! `mercs2_engine::app::run`) is the TPS entry.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use mercs2_core::glam::{Mat4, Quat, Vec3};
use mercs2_core::{AnimState, Entity, ModelRef, SkinPalette, Transform};
use mercs2_engine::game_world::*;
use mercs2_engine::mesh::Vertex;
use mercs2_engine::render::*;
use mercs2_engine::scene::{AssetStore, ModelAnim, SurfaceError};
use mercs2_engine::worldutil::*;
use mercs2_engine::{mesh, pose, wad};
use winit::keyboard::KeyCode;

// ---------------------------------------------------------------------------
//   Restored render/boot code (verbatim from the deleted engine bin, path-adapted via the `use`
//   prelude above). See git 78944ed:crates/mercs2_engine/src/main.rs.
//
//   W7 relocation: the engine mechanism this file used to hand-roll now lives in its owning crate —
//   `build_placement_markers` / `mesh_collision_tris` / `HeightMap::to_physics_heightmap` in
//   `worldutil`, `load_watermap` in `asset`, the clip resolvers in
//   `game_world`, and `animate_assetstore` in `scene`. This file keeps
//   Mercs2 boot policy + orchestration.
// ---------------------------------------------------------------------------

/// Present the game's [`AssetStore`] as `mercs2_anim::AnimAssets`, so the faithful per-entity
/// [`mercs2_engine::anim::animation_system`] (data-driven clip selection + crossfade over
/// `AnimController` / `HumanAnimationSet`) can drive spawned population **Characters** using the SAME
/// rig + Havok clip decode the hero already loads — no second anim path. The engine's `mesh::BoneRig`
/// and the anim crate's `pose::BoneRig` are structurally identical; the rigs are converted once into an
/// owned map so `rig()` can return a borrow (the trait requires `&[BoneRig]`).
struct StoreAnimAssets<'a> {
    store: &'a AssetStore,
    rigs: HashMap<u32, Vec<mercs2_engine::anim::pose::BoneRig>>,
}

impl<'a> StoreAnimAssets<'a> {
    fn new(store: &'a AssetStore) -> Self {
        let rigs = store
            .models
            .iter()
            .map(|(&h, m)| (h, m.rig.iter().map(conv_bone_rig).collect()))
            .collect();
        StoreAnimAssets { store, rigs }
    }
}

/// Copy an engine `mesh::BoneRig` into the anim crate's structurally identical `pose::BoneRig`.
fn conv_bone_rig(b: &mesh::BoneRig) -> mercs2_engine::anim::pose::BoneRig {
    mercs2_engine::anim::pose::BoneRig {
        parent: b.parent,
        name_hash: b.name_hash,
        world_bind: b.world_bind,
        inv_bind: b.inv_bind,
        local_bind: b.local_bind,
    }
}

impl mercs2_engine::anim::AnimAssets for StoreAnimAssets<'_> {
    fn rig(&self, model: u32) -> Option<&[mercs2_engine::anim::pose::BoneRig]> {
        self.rigs.get(&model).map(|v| v.as_slice())
    }
    fn clip_duration(&self, model: u32, clip: u32) -> Option<f32> {
        let ca = self.store.models.get(&model)?.clips.get(&clip)?;
        Some(ca.clip.duration.max(1e-3))
    }
    fn sample(&self, model: u32, clip: u32, time: f32) -> Option<mercs2_engine::anim::SampledPose> {
        let ca = self.store.models.get(&model)?.clips.get(&clip)?;
        Some(mercs2_engine::anim::SampledPose {
            locals: ca.clip.sample_local(time),
            track_to_hier: ca.track_to_hier.clone(),
            num_transform_tracks: ca.num_transform_tracks,
        })
    }
}

/// One streamable prop's spawn recipe: the mesh it renders as + its authored world Transform
/// (pos + full quat, native game space, no flip), joined from the `ModelName`/`Transform` COMPs.


/// Headless LOD reverse-engineering probe. Answers two build-blocking questions with real data:
///  (a) PER-PROP LOD: do the 464 `ModelName` prop meshes carry multi-tier LOD sub-objects (distinct
///      `SEGM.state_mask` values within one container), or is LOD a building/vehicle-only feature?
///      The renderer currently hardcodes `LOD_BIT=0x01` (keeps tier-0 sub-objects, skips the rest).
///  (b) FINE-CELL QUADTREE: for a multi-tier c3 cell, are the fine leaf blocks spatially DISJOINT
///      (a real quadtree we can stream per-subregion by distance) or overlapping?

// `LoadProgress` now comes from the engine (`mercs2_engine::render::LoadProgress`, glob-imported above) —
// the game's byte-identical copy was removed so the loader shares the engine's staged progress type that
// `app::run` renders the bar off.

/// What the `layers_static` block carries beside its layers' placed entities, read on the load thread and
/// held until a level's script has the block's layers loaded ([`StreamingWorld::static_block_loaded`]). In
/// retail each is made by its own entity's component listener as the layer loads.
struct StaticBlock {
    /// The decompressed block, for its `PopulationSimpleSpawner` records.
    spawners: Vec<u8>,
    regions: Vec<mercs2_engine::atmosphere_regions::RegionShape>,
    settings: Vec<mercs2_formats::atmosphere_base::AtmosphereBase>,
}

impl StaticBlock {
    /// Register the ambient spawners and the atmosphere regions. The load thread read both, so an error is a
    /// broken invariant.
    fn place(self, runtime: &mut mercs2_engine::runtime::GameRuntime, host: &mercs2_engine::script_host::GameScriptHost) {
        let n = runtime.load_population_spawners(&self.spawners).unwrap_or_else(|e| panic!("[population] {e}"));
        println!("[world] population: registered {n} ambient spawners from layers_static");
        host.atmosphere_regions().borrow_mut().place_regions(self.regions, self.settings).unwrap_or_else(|e| panic!("[atmo] {e}"));
    }
}

/// Everything `--world` needs loaded before play: plain CPU data (Send), so it can be produced
/// on a background thread while the window shows the loading spinner.
pub struct WorldData {
    /// The streaming-world runtime (K2 unification): block index, template records and WAD handle,
    /// built on this load thread (it is `Send`). `setup` uploads its terrain and takes ownership of the
    /// [`StreamingWorld`] executor, which loads the layers the scripts request — the world's placed
    /// entities, names, landing pads and lights. Opaque here (its fields are crate-private to
    /// `mercs2_engine`); consumed via `into_streaming_world`.
    streaming: StreamingWorldData,
    /// The decompressed `layers_static` block (block 29), carried off the load thread so `setup` can feed
    /// its authored `PopulationSimpleSpawner` COMPs into the runtime's population manager
    /// (`GameRuntime::load_population_spawners`). Without this the spawner pool stays empty → no ambient
    /// crowds/traffic ever spawn. It is the SAME `ls` the terrain/placement/light passes read above.
    population_block: Vec<u8>,
    /// The `PopulationList` unit lists and unit templates (`game_world::PopulationData`), handed to the
    /// runtime in `setup` before its spawners register.
    population: mercs2_engine::game_world::PopulationData,
    /// The atmosphere regions and their `AtmosphereBase` settings, read from `layers_static`; `setup`
    /// loads them into the script host's manager before the scripts' boot.
    atmosphere: mercs2_engine::atmosphere_regions::AtmosphereRegionData,
    /// What is realized once the scripts' boot has placed the hero (`Mercs2Game::realize`).
    scene: SceneData,
}

/// The part of [`WorldData`] realized after the scripts' boot: the hero, the static geometry around
/// it, the audio and the effects.
struct SceneData {
    /// The merged low-res terrain mesh. DEAD post-K2-streaming: `setup` uploads the streamer's own
    /// terrain (`into_streaming_world`), never this — kept only so the loader's "[world] terrain:" log
    /// + the "vertices" progress phase are unchanged. Remove when the terrain build is pruned.
    #[allow(dead_code)]
    terrain: LoadedModel,
    player: Option<LoadedModel>,
    /// The hero's Upright locomotion clips, resolved from its template's animation identity (see
    /// `load_world_data`); every one of them is loaded into `player.clips`.
    player_clips: mercs2_engine::player::LocomotionClips,
    hero_identity: mercs2_formats::anim_select::AnimIdentity,
    /// The shared swim locomotion clip hash resolved for the hero (loaded into `player.clips`), so the
    /// controller can switch to it in water. `None` if unresolved.
    player_swim_clip: Option<u32>,
    /// The hero template's `_HumanPhysics` and `ControllerPlayer` records
    /// (`TemplateRecords::hero_records`): its speeds, jump, gravity, capsule and aim-state time.
    player_physics: mercs2_formats::human_physics::HumanPhysics,
    player_controller: mercs2_formats::human_physics::ControllerPlayer,
    /// The animation tables and every template's animation identity: what the hero's clips in a
    /// seat are resolved from in play.
    anim: mercs2_engine::game_world::HumanAnimData,
    cells: Vec<(LoadedModel, [f32; 3])>,
    /// Merged placement-marker mesh (one model + one static entity), when `--placements` is set.
    placements: Option<LoadedModel>,
    /// PMC-subset real-geometry models resolved by name→mesh (currently none — see report).
    pmc_models: Vec<(LoadedModel, [f32; 3], f32)>,
    /// Exterior `ModelName` props near the spawn (`--props`): distinct mesh + its placement instances.
    props: Vec<(u32, LoadedModel, Vec<PropInstance>)>,
    hmap: HeightMap,
    /// Static watermap (the `watr` singleton) — surface height + wet mask over the Maracaibo XZ grid.
    /// Drives the player's swim-state FSM (wade/swim/submerge) and buoyant float. `None` if the WAD has
    /// no watermap (e.g. the interior-only boot).
    watermap: Option<mercs2_engine::water_sim::Watermap>,
    /// The `materialparam` tables (the ModifierKey matrix and the unported sibling tables).
    material_params: mercs2_engine::combat::MaterialParams,
    /// The decal matrix and effect rows a bullet's hit reads, and the pictures those rows name.
    impact_tables: mercs2_engine::runtime::ImpactTables,
    impact_pictures: Vec<(u32, mercs2_formats::texture::TextureData)>,
    /// The templates the matrix cells' particle words name, by that word, with the effects they and their linked children
    /// play (a word that names no template is not here), and those effect assets by their name hash.
    impact_puffs: std::collections::BTreeMap<u32, mercs2_engine::impact_puff::PuffTemplate>,
    impact_effects: std::collections::BTreeMap<u32, mercs2_formats::fxdict::EffectContainer>,
    /// The worldentity's weapon and ammo template records, the rows the rounds' host reads.
    weapon_templates: mercs2_engine::combat::WeaponTemplates,
    /// Authored `global_particle_*` FX placements: the effect and where it stands, run by
    /// `mercs2_engine::fx_sim`. Static environmental *glows* (god-ray light shafts) are split out into
    /// `glow_cards` at load, where the WAD is open to read their effect template.
    effects: Vec<(mercs2_formats::fxdict::EffectContainer, [f32; 3])>,
    /// What `effects` draw from: the `vfx` atlas and the `fxdict`. `None` when there are none.
    fx_atlas: Option<(mercs2_formats::texture::TextureData, Vec<mercs2_formats::fxdict::FxRect>)>,
    /// `global_particle_*` placements whose effect the archive does not carry, as a stand-in shape
    /// classified by name.
    particle_fx: Vec<(mercs2_engine::particles::EmitterDesc, [f32; 3])>,
    /// Static additive glow cards for the environmental light-shaft FX (`global_particle_env_godray2`
    /// — the PMC hall god rays descending from the dome). Position/size/tint are data-driven from the
    /// placement + the effect's `TRFM`/`COLR` (see `mercs2_engine::game_world::glow_card_for_effect`).
    glow_cards: Vec<mercs2_engine::particles::GlowCard>,
}

/// The loader's real phases, in order — the SINGLE SOURCE OF TRUTH for the loading bar's total (no
/// hand-synced magic number). `load_world_data` steps once per entry, so adding/removing a phase here
/// (and its matching `progress.step`) keeps the bar honest automatically. These cover the WHOLE load,
/// including the tail (watermap / hero spawn) that used to run AFTER the bar hit 100%.
const LOAD_PHASES: &[&str] = &[
    "terrain", "heightmap", "vertices", "player", "clips", "population units", "cells", "placements", "props",
    "lights + fx", "watermap",
    // The streaming-world build (`load_streaming_world_data`) steps these four itself — the K2
    // executor's Layer-2 catalog and the trees, produced on this same load thread.
    "stream blocks", "stream terrain", "stream catalog", "stream foliage",
];
pub(crate) const LOAD_STAGES: u32 = LOAD_PHASES.len() as u32;

/// Starting health for a destructible prop. **A placeholder**: retail reads per-object HP from the
/// object's own data (Xbox `VehicleHealth` has a vehicle analogue; the prop field is not recovered),
/// so this is a single value until that lands. It only affects how much damage a prop absorbs, not
/// which states its machine reaches.
const DEFAULT_PROP_HEALTH: f32 = 250.0;

pub(crate) fn load_world_data(
    wadpath: &str,
    load_cells: bool,
    load_placements: bool,
    spawn_interior: bool,
    load_props: bool,
    player_models: &[String],
    hero_template: &str,
    progress: &LoadProgress,
) -> Result<WorldData, String> {
    // Cohesive asset layer: base vz.wad + auto-discovered `vz-patch.wad` overlay (the game's patch
    // mechanism), resolved last-writer-wins. `base_mut()` feeds the base-only loader helpers unchanged;
    // patch content wins wherever a call routes through the stack's `extract_*` resolvers.
    let mut assets = mercs2_engine::asset::AssetSource::discover(wadpath, &[])?;
    let (low, ls) = find_terrain_blocks(assets.base_mut())?;
    let tm = mercs2_formats::terrain::load_terrain(&low, &ls)?;
    let ntris = tm.indices.len() / 3;
    println!(
        "[world] terrain: {} verts / {ntris} tris / {} tiles placed / {} tiles decoded (TOC {})",
        tm.positions.len(), tm.tiles_placed, tm.tiles_decoded, tm.toc_entry_count
    );
    progress.step("terrain");
    let hmap = HeightMap::build(&tm);
    println!(
        "[world] heightmap: h(0,0)={:.2} h(100,100)={:.2} h(-100,100)={:.2} h(100,-100)={:.2} h(-100,-100)={:.2}",
        hmap.height_at(0.0, 0.0), hmap.height_at(100.0, 100.0), hmap.height_at(-100.0, 100.0),
        hmap.height_at(100.0, -100.0), hmap.height_at(-100.0, -100.0)
    );
    progress.step("heightmap");
    let textured = tm.texture.is_some();
    let verts = terrain_to_vertices(&tm, textured);
    let mut textures: TexMap = std::collections::HashMap::new();
    // One draw group spanning the whole mesh, bound to the shared atlas hash 0.
    let draws = if let Some(t) = tm.texture.clone() {
        textures.insert(0, t);
        vec![mesh::DrawGroup {
            index_start: 0,
            index_count: tm.indices.len() as u32,
            diffuse: Some(0),
            ..Default::default()
        }]
    } else {
        Vec::new()
    };

    let terrain = LoadedModel {
        machine: None, hier: Vec::new(),
        hash: 0x7E44_A100, // arbitrary key for the merged terrain mesh
        verts,
        indices: tm.indices.clone(),
        draws,
        textures,
        skin: mesh::SkinData::identity(), // identity fit: terrain verts stay in world metres
        clips: Vec::new(),
    };
    progress.step("vertices");

    // Player avatar for the third-person view, at RAW model scale (identity fit) so it sits in
    // world metres alongside the terrain rather than fit-normalised. The MODEL comes from the
    // SAVE (hero + wardrobe outfit, `crate::hero::player_model_candidates`) — candidates are
    // tried in order (saved outfit → hero Original → proven-good fallback).
    // NOTE: world scale and facing are first-pass and not yet calibrated.
    // animate=false: skip load_from_wad's own animgroup scan — all the hero's clips come from ONE
    // cached scan below instead of a full-archive pass each.
    //
    // The hero's locomotion clips, DATA-DRIVEN: the hero template's `HumanAnimationSet` identity
    // (Gender + CharacterName) keys the AnimationLookup rows of retail's Upright locomotion handles
    // (idle / walk / run). The hero carries no weapon here — the reimpl has no inventory equip yet —
    // so the key's equipment class is `Bare`; an equipped weapon's class selects its own rows.
    // The template records read the AnimationLookup once; the hero's clip selection reads that parse.
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets)?;
    let anim = mercs2_engine::game_world::HumanAnimData::load(&mut assets, &templates)?;
    let hero_identity = anim.identity_of_template(hero_template)?;
    let player_clips = anim.locomotion(hero_identity, mercs2_formats::anim_select::EQUIPMENT_BARE)?;
    println!(
        "[world] hero template {hero_template:?} {hero_identity:08X?} → idle 0x{:08X} walk 0x{:08X} run 0x{:08X}",
        player_clips.idle, player_clips.walk, player_clips.run
    );

    let mut player_swim_clip: Option<u32> = None;
    let mut player_loaded = None;
    for name in player_models {
        let hash = name
            .strip_prefix("0x")
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .unwrap_or_else(|| mercs2_formats::hash::pandemic_hash_m2(name));
        match load_from_wad(wadpath, Some(format!("0x{hash:08X}")), None, false, None) {
            Ok(ok) => {
                println!("[world] player model: {name} (0x{hash:08X})");
                player_loaded = Some(ok);
                break;
            }
            Err(e) => println!("[world] player model {name} (0x{hash:08X}) failed ({e}); trying next"),
        }
    }
    let player = match player_loaded.ok_or_else(|| "no player-model candidate built".to_string()) {
        Ok((v, i, d, t, mut s, _c, h, _)) => {
            progress.step("player");
            s.center = [0.0, 0.0, 0.0];
            s.scale = 1.0;
            let hier: Vec<u32> = s.rig.iter().map(|b| b.name_hash).collect();
            // Swim locomotion clip (shared, data-driven from the ActionTable). 0 when unresolved → the
            // load below simply finds no clip for it, and the controller falls back to walk/run in water.
            let swim_clip = resolve_player_swim(assets.base_mut()).unwrap_or(0);
            if swim_clip != 0 {
                println!("[world] player swim clip 0x{swim_clip:08X} (shared Swim-stance anim)");
            }
            let wanted = [player_clips.idle, player_clips.walk, player_clips.run, swim_clip];
            let names = ["idle", "walk", "run", "swim"];
            player_swim_clip = (swim_clip != 0).then_some(swim_clip);

            let mut clips: Vec<ClipAnim> = Vec::new();
            for (found, (&h, name)) in load_clips_for_rig(assets.base_mut(), &hier, &wanted)
                .into_iter()
                .zip(wanted.iter().zip(names))
            {
                match found {
                    Some(ca) => {
                        println!(
                            "[world] {name} clip 0x{:08X}: {} tracks, {} frames, {:.2}s",
                            ca.name_hash, ca.clip.num_tracks, ca.clip.num_frames, ca.clip.duration
                        );
                        clips.push(ca);
                    }
                    None if name == "swim" => println!("[world] {name} clip 0x{h:08X} not found"),
                    None => {
                        return Err(format!(
                            "hero {hero_template:?}: {name} clip 0x{h:08X} is in no animgroup that binds to the model"
                        ))
                    }
                }
            }
            Some(LoadedModel { hash: h, verts: v, indices: i, draws: d, textures: t, skin: s, clips, machine: None, hier: Vec::new() })
        }
        Err(e) => {
            println!("[world] player avatar load failed: {e}");
            progress.step("player");
            None
        }
    };
    progress.step("clips");

    // ---- Ambient-population unit lists ----
    // The population's units spawn through the spawn worker; each one's model and animgroups become
    // resident in its activation (the ModelName / HumanAnimationSystem listeners), so nothing is
    // preloaded here.
    let population =mercs2_engine::game_world::PopulationData::load(&mut assets, &templates)?;
    progress.step("population units");

    // Static c3-cell preload REMOVED (K2 unification): the `StreamingWorld` executor now LOADs c3
    // streaming cells by camera distance each frame, so a fixed near-spawn preload would double-load
    // the same geometry. Kept as an empty vec so the `WorldData` shape (and setup's cell loop) is
    // unchanged. `load_cells` is retained for the CLI shape but no longer drives a static load.
    let _ = load_cells;
    let cells: Vec<(LoadedModel, [f32; 3])> = Vec::new();
    progress.step("cells (streaming)");

    // World placements (layers_static block 29): a merged marker mesh + the interior-hunt report,
    // plus an attempt to resolve the PMC-subset to real geometry (opt-in via `--placements`).
    let (placements, pmc_models) = if load_placements {
        match mercs2_formats::placement::load_placements(&ls) {
            Ok(pl) => {
                report_interior_hunt(&pl);
                let (verts, indices, draws) = build_placement_markers(&pl);
                println!(
                    "[placements] marker mesh: {} placements -> {} verts / {} tris",
                    pl.len(),
                    verts.len(),
                    indices.len() / 3
                );
                let markers = LoadedModel {
        machine: None, hier: Vec::new(),
                    hash: 0x504C_4143, // "PLAC" — arbitrary key for the merged marker mesh
                    verts,
                    indices,
                    draws,
                    textures: TexMap::new(),
                    skin: mesh::SkinData::identity(),
                    clips: Vec::new(),
                };
                let pmc = resolve_pmc_geometry(assets.base_mut(), &ls, &pl);
                (Some(markers), pmc)
            }
            Err(e) => {
                println!("[placements] load failed: {e}");
                (None, Vec::new())
            }
        }
    } else {
        (None, Vec::new())
    };
    progress.step(if load_placements { "placements" } else { "placements (skipped)" });

    // The PMC interior is no stand-in: its hall, rooms and furniture are the placed entities of the
    // `vz_state_pmcinterior*` layers the scripts load on a hub resume, realised and given their authored collision by the streaming world like any layer's. In retail
    // the hall `pmcoutpost_interior_hq` is the placed entity 0x000C73AD (render object class
    // `0xBAB0F0`, `ada55455_disc/pmc` capture), not a scripted actor.
    //
    // Static exterior props REMOVED (K2 unification): the `StreamingWorld` executor now WAKEs
    // `ModelName` props by proximity (its per-entity hibernation distances), replacing the capped
    // near-spawn bubble this used to load. Empty vec keeps the `WorldData` shape + setup's prop loop
    // unchanged.
    let _ = load_props;
    let props: Vec<(u32, LoadedModel, Vec<PropInstance>)> = Vec::new();
    progress.step("props (streaming)");

    // Placed lights are not harvested here: the streaming world sets the scene's lights from each
    // loaded layer's `LightObject`s. Environmental FX placements (Name-keyed `global_particle_*`
    // Transforms) in the interior split by kind: static environmental light-shaft glows (god rays)
    // become additive glow cards resolved against their effect template here (WAD open); fire/smoke/
    // steam run as their effects, resolved here and started at render-thread start.
    let mut effects: Vec<(mercs2_formats::fxdict::EffectContainer, [f32; 3])> = Vec::new();
    let mut particle_fx: Vec<(mercs2_engine::particles::EmitterDesc, [f32; 3])> = Vec::new();
    let mut glow_cards: Vec<mercs2_engine::particles::GlowCard> = Vec::new();
    if spawn_interior {
        if let Ok(dec) = wad::decompress_block_index(assets.base_mut(), PMC_INTERIOR_STATE_BLOCK) {
            for p in mercs2_formats::placement::load_placements(&dec).unwrap_or_default() {
                let raw = p.name.as_deref().unwrap_or("");
                let name = raw.split(" 0x").next().unwrap_or(raw).trim_start_matches('_');
                if !name.starts_with("global_particle") {
                    continue;
                }
                if is_light_shaft_fx(name) {
                    glow_cards.push(mercs2_engine::game_world::glow_card_for_effect(assets.base_mut(), name, p.pos)?);
                } else {
                    // The authored effect if it resolves, else the name-heuristic shape. Resolved
                    // here where the WAD is open, once at load. An effect that resolves but does not
                    // parse fails the load.
                    let hash = mercs2_formats::hash::pandemic_hash_m2(&name.replace("particle_", ""));
                    match mercs2_engine::game_world::load_effect(assets.base_mut(), hash)? {
                        Some(effect) => effects.push((effect, p.pos)),
                        None => particle_fx.extend(classify_particle(name).map(|base| (base, p.pos))),
                    }
                }
            }
        }
    }
    let mut fx_atlas = if effects.is_empty() { None } else { Some(mercs2_engine::game_world::load_fx_atlas(assets.base_mut())?) };
    println!(
        "[world] effect placements: {}; stand-ins: {}; light-shaft glows: {}",
        effects.len(), particle_fx.len(), glow_cards.len()
    );
    // The lights/FX harvest above (incl. the interior state-block decompress) is real load work that
    // used to run AFTER the bar hit 100% — count it as the final stage so the progress reflects reality.
    progress.step("lights + fx");

    // Static watermap (the `watr` singleton in the resident block) — the surface-height + wet-mask grid
    // the player's swim FSM samples. Best-effort: a WAD without it (interior-only) just yields no swim.
    let watermap = assets.load_watermap()?;
    match &watermap {
        Some(wm) => {
            let wet = wm.wet_cell_count();
            let (lo, hi) = wm.wet_height_range().unwrap_or((f32::NAN, f32::NAN));
            println!(
                "[world] watermap loaded (swim enabled): {wet} wet / {} dry cells, surface {lo:.1}..{hi:.1} m",
                wm.width() * wm.height() - wet,
            );
        }
        None => println!("[world] no watermap in WAD (swim disabled)"),
    }
    let material_params = assets.load_material_params()?;
    println!(
        "[world] materialparam: the ModifierKey matrix and {} sibling table(s) whose loaders are not ported (types {:?})",
        material_params.unported().len(),
        material_params.unported().iter().map(|t| t.table_type).collect::<Vec<_>>()
    );
    let impact_tables = assets.load_impact_tables()?;
    let mut impact_pictures = Vec::new();
    for hash in impact_tables.effects.rows().map(|r| r.decal).filter(|&h| h != 0).collect::<std::collections::BTreeSet<u32>>() {
        impact_pictures.push((hash, mercs2_engine::wad::extract_texture_hires(assets.base_mut(), hash).map_err(|e| format!("decal picture 0x{hash:08X}: {e}"))?));
    }
    println!("[world] decal tables: {} effect rows, {} pictures", impact_tables.effects.rows().count(), impact_pictures.len());
    let mut impact_effects = std::collections::BTreeMap::new();
    let mut impact_puffs = std::collections::BTreeMap::new();
    let mut words: std::collections::BTreeSet<u32> = impact_tables.matrix.cells().iter().chain(impact_tables.matrix_b.cells()).map(|c| c[1]).filter(|&w| w != 0).collect();
    // Reader 6's templates: every word of effect table E.
    words.extend(impact_tables.particles.words());
    for &word in &words {
        let Some(puff) = mercs2_engine::impact_puff::resolve(word, &templates)? else {
            println!("[world] decal matrix particle word 0x{word:08X} names no worldentity template: its hits show no puff");
            continue;
        };
        for part in &puff.parts {
            if impact_effects.contains_key(&part.effect) {
                continue;
            }
            match mercs2_engine::game_world::load_effect(assets.base_mut(), part.effect)? {
                Some(effect) => {
                    impact_effects.insert(part.effect, effect);
                }
                None => println!("[world] puff template {:?}: its effect 0x{:08X} is not in the archive: that part shows nothing", puff.name, part.effect),
            }
        }
        impact_puffs.insert(word, puff);
    }
    println!(
        "[world] decal matrix particle words: {}, of which name a template: {}; effect assets of their parts: {}",
        words.len(),
        impact_puffs.len(),
        impact_effects.len()
    );
    let weapon_templates = assets.load_weapon_templates()?;
    println!(
        "[world] weapon templates: {} ProjectilePhysics, {} ControllerVelocity, {} DamageKey row(s)",
        weapon_templates.projectile_physics.len(),
        weapon_templates.controller_velocity.len(),
        weapon_templates.damage_key.len()
    );
    // The effects of everything a death spawns (explosions, their dirt and flash) and a shot does (its round, the muzzle
    // flash, the shell), with their linked children, beside the hits'.
    let mut reached: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
    let mut next: Vec<u32> = weapon_templates.spawn_on_death.values().flatten().map(|r| r.template).collect();
    next.extend(weapon_templates.projectile_base.values().map(|b| b.ammo_template));
    next.extend(weapon_templates.effects.values().flat_map(|e| [e.muzzle_flash_template, e.shell_eject_template]));
    while let Some(template) = next.pop() {
        if !reached.insert(template) {
            continue;
        }
        next.extend(templates.physical_links.get(&template).into_iter().flatten().map(|l| l.child));
        let Some(red) = weapon_templates.red_effect.get(&template) else { continue };
        if impact_effects.contains_key(&red.effect) {
            continue;
        }
        if let Some(effect) = mercs2_engine::game_world::load_effect(assets.base_mut(), red.effect)? {
            impact_effects.insert(red.effect, effect);
        }
    }
    if fx_atlas.is_none() && !impact_effects.is_empty() {
        fx_atlas = Some(mercs2_engine::game_world::load_fx_atlas(assets.base_mut())?);
    }
    println!("[world] templates a death or a shot spawns, with their children: {}; effects loaded with the hits': {}", reached.len(), impact_effects.len());
    progress.step("watermap");

    // Streaming world (K2 unification): `setup` uploads its terrain and drives the executor, which
    // loads the layers the boot scripts request (`vz_base`, the static list, the save's layers). Its
    // four `progress.step`s are the last four `LOAD_PHASES` ("stream …") — the bar stays honest.
    let (player_physics, player_controller) = templates.hero_records(hero_template)?;
    println!(
        "[world] hero template {hero_template:?} _HumanPhysics: walk {} jog {} run {} sprint {} m/s, crouch {} m/s, air {} m/s",
        player_physics.upright_walk_speed, player_physics.upright_jog_speed, player_physics.upright_run_speed,
        player_physics.upright_sprint_speed, player_physics.crouch_walk_speed, player_physics.max_air_speed
    );
    let atmosphere = mercs2_engine::atmosphere_regions::AtmosphereRegionData::load(&ls, &mut assets, &templates.atmospheres)?;
    let streaming = mercs2_engine::game_world::load_streaming_world_data(wadpath, templates, progress)?;
    println!("[world] atmosphere: {} regions, {} settings", atmosphere.regions.len(), atmosphere.settings.len());

    let scene = SceneData { terrain, player, player_clips, player_swim_clip, player_physics, player_controller, anim, hero_identity, cells, placements, pmc_models, props, hmap, watermap, material_params, impact_tables, impact_pictures, impact_puffs, impact_effects, weapon_templates, effects, fx_atlas, particle_fx, glow_cards };
    Ok(WorldData { streaming, population_block: ls, population, atmosphere, scene })
}

/// Whether a `global_particle_*` name is a static environmental light-shaft ("god ray") FX. These are
/// authored as additive textured cards, not spewing emitters — reversed from `global_env_godray2`
/// (effects block: GEOM + TRFM + additive COLR, `EMTR` empty). Routed to a static additive glow card,
/// NOT the particle sim.
fn is_light_shaft_fx(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.contains("godray") || n.contains("lightshaft") || n.contains("light_shaft") || n.contains("_env_light")
}

/// Classify a `global_particle_*` effect name → a billboard [`EmitterDesc`] for the particle sim.
/// Static light-shaft FX are handled separately (see [`is_light_shaft_fx`] / glow cards) and never
/// reach here. Name-heuristic mapping until the `EffectTemplate → EmitterDesc` decode is pinned.
/// Map a live decal instance's material row key back to its category index (0..4 in `PgDecalTable`
/// order — BulletHole/Blood/Scorch/TireTrack/DamageShadow), the index the decal shader selects its
/// look with. Falls back to 0 (bullet hole) for an unrecognised key.
fn decal_category_index(def_key: u32) -> u32 {
    mercs2_engine::decal::DecalType::all()
        .iter()
        .position(|t| t.hash() == def_key)
        .unwrap_or(0) as u32
}

fn classify_particle(name: &str) -> Option<mercs2_engine::particles::EmitterDesc> {
    use mercs2_engine::particles::EmitterDesc;
    let n = name.to_ascii_lowercase();
    if n.contains("fire") || n.contains("flame") || n.contains("ember") {
        return Some(EmitterDesc::demo_fire());
    }
    if n.contains("smoke") || n.contains("dust") || n.contains("steam") || n.contains("fog") {
        return Some(EmitterDesc::demo_smoke());
    }
    None // unknown effect type — don't fabricate one
}

/// Attempt to resolve the PMC-base subset of placements to REAL model geometry (Task 3).
///
/// CRITICAL GAP: `layers_static` Transform records key entities by a u32 *entity key* and carry
/// only pos/quat — NOT a model-asset hash. The `Name` COMP gives a gameplay name
/// (e.g. `_pmcoutpost_bld_barracks01`), not an asset hash either. Mapping name→mesh needs a
/// SEPARATE table that this block does not contain (candidates: the per-cell c3 `model` containers,
/// or an ASET/name-hash lookup — `pandemic_hash_m2(name)` is the natural first guess). We try that
/// hash as the model asset hash and load any that resolve; most will miss, which is the reportable
/// gap. Capped at 64 distinct models. Returns (model, world-pos, yaw) per resolved placement.
fn resolve_pmc_geometry(
    w: &mut wad::Wad,
    block: &[u8],
    placements: &[mercs2_formats::placement::Placement],
) -> Vec<(LoadedModel, [f32; 3], f32)> {
    use mercs2_formats::placement::yaw_from_quat;
    // The REAL entity-key -> model-asset hash mapping, from the block's `ModelName` COMP (joined to each
    // entity's Transform by `load_model_placements`). This replaces the old `pandemic_hash_m2(name)`
    // guess — that hashed the gameplay NAME (`_pmcoutpost_bld_barracks01`), which is not the model asset
    // hash, so it resolved almost nothing. `ModelName`'s second u32 IS the model ASET hash.
    let model_by_key: std::collections::HashMap<u32, u32> =
        mercs2_formats::placement::load_model_placements(block)
            .into_iter()
            .map(|mp| (mp.key, mp.model_hash))
            .collect();
    let subset: Vec<&mercs2_formats::placement::Placement> =
        placements.iter().filter(|p| placement_is_pmc_subset(p)).collect();
    let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
    let mut out: Vec<(LoadedModel, [f32; 3], f32)> = Vec::new();
    let (mut tried, mut ok) = (0u32, 0u32);
    for p in &subset {
        if out.len() >= 64 {
            break;
        }
        // Resolve by the entity's OWN key through the ModelName COMP. A PMC-subset entity without a
        // ModelName record is a pure gameplay marker (no mesh) — skipped, not guessed.
        let Some(&hash) = model_by_key.get(&p.key) else { continue };
        if !seen.insert(hash) {
            continue;
        }
        tried += 1;
        match wad::extract_container(w, hash) {
            Ok(container) => match mesh::build_indexed_from_container(&container) {
                Ok((verts, indices, draws, stats)) => {
                    let textures = match mercs2_engine::render::draw_textures(&draws, |h| wad::extract_texture(w, h)) {
                        Ok(t) => t,
                        Err(e) => {
                            println!("[pmc-geo] model 0x{hash:08X}: {e}");
                            continue;
                        }
                    };
                    let mut skin = stats.skin_data();
                    skin.center = [0.0, 0.0, 0.0];
                    skin.scale = 1.0;
                    let name = p.name.as_deref().unwrap_or("<unnamed>");
                    println!(
                        "[pmc-geo] '{name}' model=0x{hash:08X}: LOADED {} verts / {} tris",
                        verts.len(), indices.len() / 3
                    );
                    out.push((
                        LoadedModel { hash, verts, indices, draws, textures, skin, clips: Vec::new(), machine: None, hier: Vec::new() },
                        p.pos,
                        yaw_from_quat(&p.quat),
                    ));
                    ok += 1;
                }
                Err(e) => println!("[pmc-geo] model 0x{hash:08X}: container parse FAILED: {e}"),
            },
            Err(_) => { /* the ModelName pointed at a model ASET this base WAD lacks — logged by count */ }
        }
    }
    println!(
        "[pmc-geo] key->mesh via ModelName COMP: {} distinct models tried, {} resolved to a model ASET (of {} PMC-subset placements)",
        tried, ok, subset.len()
    );
    out
}


/// Scene path for the terrain: build ONE merged world-space mesh, load it as a
/// single model, spawn ONE static entity (identity transform / palette), and run
/// an elevated bird's-eye camera framing the whole grid.
/// Resolve a shell-menu selection into the boot configuration. `Some(path)` = parse that save
/// (the PLAYER MODEL from the saved hero + wardrobe outfit) — the same derivation `main.rs` uses for
/// direct boots. `None`, or an unreadable save, = new-game defaults (Mattias, Original outfit).
/// Hero template name (`Pg.Spawn`/`CreatePlayerCharacter` character) for the 1-based header hero index
/// (`@0x4D`: 1 Mattias / 2 Chris / 3 Jen) — matches the vanilla trace's `type = chris/jen/mattias`.
fn hero_character_name(hero_idx: u8) -> &'static str {
    match hero_idx {
        2 => "chris",
        3 => "jen",
        _ => "mattias",
    }
}

/// Sun intensity and ambient fill for the two boot environments, `Some((intensity, ambient))`.
/// Interior: no outdoor sun. Shared by `config` (opening value) and `setup` (branch-correct value) so
/// the two cannot drift.
fn atmosphere_for(interior: bool) -> Option<(f32, f32)> {
    if interior {
        Some((0.0, 0.30))
    } else {
        Some((0.9, 0.35))
    }
}

/// Everything a shell selection resolves into before the world loads.
pub(crate) struct BootConfig {
    pub models: Vec<String>,
    /// Human-readable one-liner for the `[shell] boot:` log.
    pub label: String,
    /// The save's active contract. **Display only** — it does NOT decide where the hero spawns; the
    /// master script's boot branch does (see [`mercs2_engine::script_host::run_boot_flow`]).
    pub contract: String,
    /// `mattias` / `chris` / `jen` — the `Pg.Spawn` template the boot flow creates.
    pub hero_character: String,
    /// The save being resumed, or `None` for a **new game**. This is the value that picks the master
    /// script's branch, and therefore the hero's start marker: `None` → `VzaCon001_Start1` (opening
    /// contract); `Some` with `retry_locations` → the mid-contract checkpoint marker (in the world);
    /// `Some` without → `Pmc_Entry1` (HQ entrance). See [`mercs2_engine::script_host::BootSaveState`].
    pub save: Option<mercs2_engine::script_host::BootSaveState>,
}

fn boot_config_from(sel: Option<&std::path::Path>) -> Result<BootConfig, String> {
    // Retail new game = Mattias, upgrade tier 0, wardrobe untouched → his base/default skin
    // (matches the user's observed fresh retail saves).
    //
    // NOTE: a new game carries NO save (`save: None`), which is the whole point — that is what makes
    // `xQ!L.LoadSingleton` take its new-game branch and start the hero at `VzaCon001_Start1`, the
    // opening contract, before the player owns the PMC. `contract` below is a display label for the
    // shell; it is deliberately not consulted when placing the hero.
    let new_game = |label: &str| BootConfig {
        models: crate::hero::player_model_candidates(1, 0),
        label: label.into(),
        contract: "VzaCon001".into(),
        hero_character: "mattias".into(),
        save: None,
    };
    let Some(path) = sel else { return Ok(new_game("new game")) };
    let parsed = std::fs::read(path)
        .map_err(|e| e.to_string())
        .and_then(|b| mercs2_formats::save::parse(&b));
    match parsed {
        Ok(prof) => {
            let hero_idx = prof.character_index; // header @0x4D, 1-based
            // The look is the save's costume (header @0x4F) over the hero's base model.
            let models = crate::hero::player_model_candidates(hero_idx, prof.costume_index);
            let label = format!(
                "{} ({}, ${}, {}s played) as {} [{}]",
                prof.save_name(),
                prof.active_contract(),
                prof.cash,
                prof.play_time_seconds,
                crate::hero::hero(hero_idx).display,
                crate::hero::look_label(hero_idx, prof.upgrade_index, prof.costume_index),
            );
            // The master script loads the save's own payload; one that won't decode cannot be resumed.
            let save = mercs2_engine::script_host::BootSaveState::from_profile(&prof)
                .map_err(|e| format!("save {}: {e}", path.display()))?;
            Ok(BootConfig {
                models,
                label,
                contract: prof.active_contract().to_string(),
                hero_character: hero_character_name(hero_idx).to_string(),
                save: Some(save),
            })
        }
        Err(e) => {
            println!("[shell] save {} unreadable ({e}) — booting new game", path.display());
            Ok(new_game("new game (save unreadable)"))
        }
    }
}


/// The control-driven streaming world with a free-fly camera (the no-arg default boot; also
/// `--stream`). Mirrors the original engine's ONE streaming system (spec §10): a background loader
/// builds the block index + Layer-2 decision catalog, then each frame the hibernation grid turns
/// the camera position into wake/hibernate events, and this executor performs the
/// GPU work — LOAD c3-cell geometry + WAKE `ModelName` props (via the proven recipes), and the
/// net-new UNLOAD path (despawn + free GPU). Free-fly camera reuses the Shadow-PC dual-source mouse
/// input (CursorMoved+recentre fallback, never DeviceEvent on absolute-coordinate streams).
/// Parse `--spawn=X,Y,Z` (comma-separated world coords) into an initial free-fly camera position.
/// `mercs2_game` passes the authentic PMC-interior start; absent = the default exterior bird's-eye.

fn load_from_wad(
    wadpath: &str,
    model: Option<String>,
    index: Option<String>,
    animate: bool,
    clip_hash: Option<u32>,
) -> Result<(Vec<Vertex>, Vec<u32>, Vec<mesh::DrawGroup>, TexMap, mesh::SkinData, Option<ClipAnim>, u32, String), String> {
    // Cohesive asset layer: base vz.wad + auto-discovered `vz-patch.wad` overlay (the game's patch
    // mechanism), resolved last-writer-wins. `base_mut()` feeds the base-only loader helpers unchanged;
    // patch content wins wherever a call routes through the stack's `extract_*` resolvers.
    let mut assets = mercs2_engine::asset::AssetSource::discover(wadpath, &[])?;
    let models = wad::model_list(assets.base());
    if models.is_empty() {
        return Err("no model assets in WAD".into());
    }
    let hash = if let Some(m) = model {
        parse_hash(&m).ok_or_else(|| format!("bad --model hash '{m}'"))?
    } else if let Some(n) = index {
        let n: usize = n.parse().map_err(|_| format!("bad --index '{n}'"))?;
        models
            .get(n)
            .map(|&(h, _)| h)
            .ok_or_else(|| format!("--index {n} out of range (0..{})", models.len()))?
    } else {
        models[0].0
    };
    let container = wad::extract_container(assets.base_mut(), hash)?;
    let (verts, indices, draws, s) = mesh::build_indexed_from_container(&container)?;

    // Extract every texture the placed groups bind (DXT/BC bytes), slot 1 included.
    let textures = mercs2_engine::render::draw_textures(&draws, |h| wad::extract_texture(assets.base_mut(), h))
        .map_err(|e| format!("model 0x{hash:08X}: {e}"))?;

    let ntris = indices.len() / 3;
    println!(
        "loaded model 0x{hash:08X}: {} verts / {ntris} tris / {} groups / {} textures ({} accessory groups skipped)",
        s.vertices, s.meshes, textures.len(), s.skipped
    );

    // Animation: bind the best-matching clip to this model's HIER (only when requested).
    let clip = if animate && !s.rig.is_empty() {
        let hier: Vec<u32> = s.rig.iter().map(|b| b.name_hash).collect();
        match load_clip_for_rig(assets.base_mut(), &hier, clip_hash) {
            Some(ca) => {
                let resolved = ca.track_to_hier.iter().filter(|r| r.is_some()).count();
                println!(
                    "animation: clip 0x{:08X} ({} tracks, {} frames, {:.2}s), {resolved} tracks -> HIER bones",
                    ca.name_hash, ca.clip.num_tracks, ca.clip.num_frames, ca.clip.duration
                );
                Some(ca)
            }
            None => {
                println!("animation: no decodable clip bound to this model — using synthetic driver");
                None
            }
        }
    } else {
        None
    };

    let title = format!("Mercs 2 — model 0x{hash:08X} ({ntris} tris)");
    Ok((verts, indices, draws, textures, s.skin_data(), clip, hash, title))
}


// ===========================================================================
//   Mercs2Game — the TPS boot as a `mercs2_engine::app::Game` (relocated onto the unified engine loop).
//
//   This is the relocation of `run_scene_world_loading`'s body onto the unified engine loop: the ~30
//   `let mut` locals become fields; the world-realize block becomes `setup`; the variable-rate camera +
//   player sim becomes `update`; the sim tick becomes `master_update`; the per-frame FX/shadow
//   becomes `render_prep`; the shell menu becomes `menu`. Behaviour is preserved verbatim — the engine
//   now owns the window / event loop / loading screen / render that this used to duplicate.
// ===========================================================================

/// Third-person vs free-fly debug camera.
#[derive(PartialEq)]
enum CamMode {
    Free,
    ThirdPerson,
}

/// Row-major identity matrix for static-entity skin palettes.
const GAME_IDENTITY: [[f32; 4]; 4] =
    [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
/// Animation crossfade duration on clip switches (was fn-local in run_scene_world_loading).
const GAME_ANIM_BLEND_SEC: f32 = 0.25;

/// The persistent-broadphase unit key for the STATIC collision baseline (interior shells + furniture),
/// inserted once in `setup`. Kept clear of the streamed prop keys (`prop_key` < `2^32`) so it never
/// aliases a streamed unit's insert/remove.
const STATIC_COLLISION_KEY: u64 = 1u64 << 60;

/// The character the local player possesses is the game's own player entity (bound in `setup`), so the
/// streamer must build none for it.
fn adopt_possessed(host: &mercs2_engine::script_host::GameScriptHost, stream: &RefCell<StreamingWorld>) {
    if let Some(c) = host.player().roster.local().map(|p| p.character).filter(|&c| c != 0) {
        stream.borrow_mut().adopt(u32::try_from(c).unwrap_or_else(|_| panic!("character key {c:#x} is not a u32 key")));
    }
}

/// The controller pass's world ([`mercs2_engine::spawn::ControllerWorld`]): the streaming world's reads, soldier pool and
/// builder, the GUID map for the items' keys, the script host's roster for the Players test (as [`drain_human_ops`]),
/// and the hero's key with what its on-foot move last wrote of its physics actor.
struct ControllerReads<'a> {
    stream: &'a RefCell<StreamingWorld>,
    guids: &'a RefCell<mercs2_core::GuidMap>,
    host: &'a mercs2_engine::script_host::GameScriptHost,
    player: Option<(u32, mercs2_engine::spawn::PlayerMotion)>,
    /// The vehicles' animation sets, which a rider's clips are keyed on.
    anim: Option<&'a mercs2_engine::game_world::HumanAnimData>,
}

impl ControllerReads<'_> {
    /// The seat `guid` sits in, its vehicle's template and the seat's name.
    fn rider_seat(&self, guid: u32) -> Option<(u32, u32)> {
        let sw = self.stream.borrow();
        let seat = sw.seat_of_rider(guid)?;
        let template = self.guids.borrow().scene(sw.seat_vehicle(seat)).map(|r| r.template)?;
        Some((template, sw.seat_template(seat)?.name))
    }
}

impl mercs2_engine::spawn::ControllerWorld for ControllerReads<'_> {
    fn rider_seat_name(&self, guid: u32) -> Option<u32> {
        self.rider_seat(guid).map(|(_, seat)| seat)
    }

    fn rider_action_clip(
        &mut self,
        _ecs: &mercs2_core::World,
        _entity: Entity,
        guid: u32,
        handle: u32,
        _rng: &mut mercs2_core::random::Lcg,
    ) -> Result<Option<mercs2_engine::spawn::RiderClip>, String> {
        let (template, seat_name) = self.rider_seat(guid).ok_or_else(|| format!("rider 0x{guid:08X} sits in no seat"))?;
        let identity = self.anim.ok_or("the human animation data is not loaded")?.vehicle_identity(template)?;
        self.stream.borrow_mut().rider_action_clip(guid, handle, identity, seat_name)
    }

    fn rider_base(&self, guid: u32) -> Option<([f32; 3], [f32; 4])> {
        self.guids.borrow().scene(guid).map(|r| (r.pos, r.quat))
    }

    fn orientation(&self, guid: u32) -> Option<[f32; 4]> {
        self.stream.borrow().get_transform_orientation(guid)
    }

    fn speeds(&self, guid: u32) -> Result<[f32; 3], String> {
        self.stream.borrow().human_speeds(guid)
    }

    fn thrown(&self, _ecs: &mercs2_core::World, item: mercs2_core::Entity) -> Result<bool, String> {
        let key = mercs2_engine::combat::firing::slot_key(Some(item), &|e| self.guids.borrow().key_of(e));
        Ok(key != 0 && self.stream.borrow().has_weapon_thrown(key))
    }

    fn soldier(
        &mut self,
        ecs: &mercs2_core::World,
        at: mercs2_engine::spawn::SoldierAt,
        rng: &mut mercs2_core::random::Lcg,
        rt_flags: &mut u16,
    ) -> Result<mercs2_engine::anim::soldier::PooledNode, String> {
        let is_player = self.host.player().roster.iter().any(|p| p.character == u64::from(at.guid));
        self.stream.borrow_mut().soldier_node(ecs, at, is_player, rng, rt_flags)
    }

    fn release(&mut self, node: mercs2_engine::anim::soldier::PooledNode) -> Result<(), String> {
        self.stream.borrow_mut().release_soldier_node(node)
    }

    fn player_motion(&self, guid: u32) -> Option<mercs2_engine::spawn::PlayerMotion> {
        self.player.filter(|(key, _)| *key == guid).map(|(_, m)| m)
    }

    fn skeleton(&mut self, guid: u32) -> Result<std::sync::Arc<mercs2_engine::spawn::CivSkeleton>, String> {
        self.stream.borrow_mut().soldier_skeleton(guid)
    }

    fn pose_records(&self, guid: u32) -> Result<std::cell::RefMut<'_, Vec<mercs2_core::PoseRecord>>, String> {
        mercs2_engine::spawn::instance_pose_records(self.guids, guid)
    }

    fn clip_anim(&self, clip: u32) -> Option<std::sync::Arc<mercs2_formats::anim::AnimClip>> {
        self.stream.borrow().soldier_clip_anim(clip)
    }

    fn action_row(&self, key: &mercs2_formats::anim_select::ActionKey) -> Option<mercs2_formats::anim_select::ActionRow> {
        self.stream.borrow().action_row(key)
    }

    fn action_clip(
        &mut self,
        ecs: &mercs2_core::World,
        entity: Entity,
        guid: u32,
        handle: u32,
        rng: &mut mercs2_core::random::Lcg,
    ) -> Result<Option<mercs2_engine::spawn::ActionClip>, String> {
        self.stream.borrow_mut().action_clip(ecs, entity, guid, handle, rng)
    }

    fn asset_clip(&mut self, guid: u32, clip: u32) -> Result<Option<mercs2_engine::spawn::ActionClip>, String> {
        self.stream.borrow_mut().asset_clip(guid, clip)
    }

    fn physics(&self, guid: u32) -> Result<mercs2_formats::human_physics::HumanPhysics, String> {
        self.stream.borrow().human_physics(guid)
    }

    fn is_player(&self, guid: u32) -> bool {
        self.host.player().roster.iter().any(|p| p.character == u64::from(guid))
    }

    fn health(&self, guid: u32) -> Option<f32> {
        mercs2_engine::script::EngineHost::object_health(self.host, u64::from(guid))
    }
}

/// The effects of a [`SceneData`], started when play begins.
/// The hero's animation in a seat: the seat it was resolved for, its clips
/// ([`mercs2_engine::riding::SeatedClips`], loaded onto the hero's model), and whether its rider
/// receives the steering states. `clips` is `None` for a seat whose resolution failed.
struct SeatedAnim {
    vehicle: u64,
    kind: String,
    clips: Option<(mercs2_engine::riding::SeatedClips, bool)>,
    /// The clips of the gunner tree when the seat's stance is the composite `0xE22B6FE7`
    /// ([`mercs2_engine::riding::GUNNER_TREE_HANDLES`]), loaded onto the hero's model.
    gunner: Vec<u32>,
}

struct SceneFx {
    glow_cards: Vec<mercs2_engine::particles::GlowCard>,
    fx_atlas: Option<(mercs2_formats::texture::TextureData, Vec<mercs2_formats::fxdict::FxRect>)>,
    effects: Vec<(mercs2_formats::fxdict::EffectContainer, [f32; 3])>,
    particle_fx: Vec<(mercs2_engine::particles::EmitterDesc, [f32; 3])>,
}


/// How long the boot may have nothing to do before the scripts have dropped the loading screen. Their
/// longest wait with nothing happening is a 2 s poll (`wifvzatmosphere.lua` `SetupBoundaryEvents`); a
/// boot idle this long has stranded its state machine, and the game stops and says so.
const BOOT_STALL: std::time::Duration = std::time::Duration::from_secs(30);

/// Where the world's standing up is between `setup` and play (`Mercs2Game::settle`).
enum Settling {
    /// The scripts' boot is running: its rounds, the streaming world they load layers into, and the
    /// scene data realized when it settles.
    Boot {
        flow: mercs2_engine::script_host::BootFlow,
        scene: SceneData,
        stream: Rc<RefCell<StreamingWorld>>,
        interior_only: bool,
        frames: usize,
        /// Since when the boot has had nothing to do, if it has nothing to do.
        idle_since: Option<std::time::Instant>,
    },
    /// The streamer is settling around where the boot left the hero.
    Prewarm { fx: SceneFx, steps: usize, frames: usize },
}

/// The arguments [`Mercs2Game::new`] was given: the session the front end's next game starts from is made from them
/// again when play leaves for the front end ([`mercs2_engine::app::Game::leave`]).
#[derive(Clone)]
pub struct BootArgs {
    pub wadpath: String,
    pub start_tps: bool,
    pub load_cells: bool,
    pub load_placements: bool,
    pub spawn_interior: bool,
    pub load_props: bool,
    pub interior_orbit: bool,
    pub stockpile: crate::pmc::Stockpile,
    pub player_models: Vec<String>,
}

pub struct Mercs2Game {
    /// What the session was made from ([`BootArgs`]).
    boot: BootArgs,
    /// The decal pictures the effect rows name, held from the load to the decal pass's enabling.
    impact_pictures: Vec<(u32, mercs2_formats::texture::TextureData)>,
    /// The templates the matrix cells' particle words name and their effect assets ([`SceneData::impact_puffs`]).
    impact_puffs: std::collections::BTreeMap<u32, mercs2_engine::impact_puff::PuffTemplate>,
    impact_effects: std::collections::BTreeMap<u32, mercs2_formats::fxdict::EffectContainer>,
    /// The puffs started and the ones still alive (the scene reaps each when its effect ends).
    puffs_started: usize,
    live_puffs: Vec<mercs2_engine::particles::EmitterId>,
    /// The effects of what the kills spawned that still play: the effect, its entity, and whether the entity goes with it.
    live_spawned: Vec<(mercs2_engine::particles::EmitterId, u32, bool)>,
    /// Effect requests already reported as unplayable, by effect name hash.
    fx_reported: std::collections::BTreeSet<u32>,
    /// The unported listener completes the human-op drains logged ([`drain_human_ops`]), each once.
    unported_listeners: std::collections::BTreeSet<u32>,
    /// The unported code the controller pass reached ([`Mercs2Game::update_controllers`]), each logged once.
    unported_in_controllers: std::collections::BTreeSet<(u32, u32)>,
    // Boot config (all `true` for the retail boot; `--interior-orbit` sets `interior_orbit`).
    wadpath: String,
    /// The level the session plays: `wadpath` is its WAD (`pick_level`).
    level: String,
    start_tps: bool,
    load_cells: bool,
    load_placements: bool,
    spawn_interior: bool,
    load_props: bool,
    interior_orbit: bool,
    /// `--free-camera`: the free-fly camera is the camera the boot plays with, a diagnostic tool; not a
    /// base-game feature (Tab is `PrimarySwitch` in `Mercs2.ini`).
    pub free_camera_tool: bool,
    // Shell menu + the selected (or direct-boot default) save parameters.
    menu: Option<crate::menu::Menu>,
    player_models: Vec<String>,
    hero_character: String,
    test_world: bool,
    menu_gp_prev: [bool; 4],
    menu_open: std::time::Instant,
    /// The camera of the last frame that ran: a paused frame (the game's dt is 0) moves nothing and keeps it.
    last_camera: Option<mercs2_engine::app::Camera>,
    /// `[0xCFB963]`: the player update posts `TogglePDA` only while it is set (`0x6A07F0`). Its `.data` value is 1;
    /// the startup config's key `0xD07F8898` sets it to whether that key reads 0 (`0x4C3B3B`).
    pda_toggle_on: bool,
    /// `[0xCF281A]`: the player update runs the boundary tick `0x6A4BB0` only while it is set (`0x6A0A74`).
    boundaries_on: bool,
    /// The shipped front end, while it runs.
    shell: Option<mercs2_engine::shell::Shell>,
    shell_pad: [bool; 4],
    /// `--shell-shot`: seconds into the front end, and where to write that frame.
    shell_shot: Option<(f32, std::path::PathBuf)>,
    shell_clock: f32,
    /// Front-end frames run, and the longest, for `--shell-shot`'s report.
    shell_frames: u32,
    shell_worst: f32,
    /// Whether the front end has the display's modes and the adapter for its video pages.
    shell_display: bool,
    /// The mouse buttons down last front-end frame, and the keys and buttons a rebind took, which the
    /// menu does not see until they come up.
    shell_mouse: std::collections::HashSet<winit::event::MouseButton>,
    shell_keys_taken: std::collections::HashSet<winit::keyboard::KeyCode>,
    shell_mouse_taken: std::collections::HashSet<winit::event::MouseButton>,
    /// Binds read again after the remap page saved, for the engine's input.
    shell_bindings: Option<mercs2_engine::input::Bindings>,
    /// The pads the front end's control pages have.
    shell_pads: Vec<mercs2_engine::controls::Pad>,
    // Input bindings (Mercs2.ini) — for mouse sensitivity / invert-Y in `update`.
    bindings: mercs2_engine::input::Bindings,
    // The ECS World is owned by the engine (`app::run`) and lent via `Ctx` — the game does NOT keep its
    // own World (that was a two-Worlds bug: models spawned into the game's copy never render, because the
    // engine renders ITS World). The guidmap + Lua host are game-held; the host is attached to the app's
    // World in `setup`.
    guids: std::rc::Rc<std::cell::RefCell<mercs2_core::GuidMap>>,
    script_host: std::rc::Rc<std::cell::RefCell<mercs2_engine::script_host::GameScriptHost>>,
    script: std::rc::Rc<mercs2_engine::script::ScriptHost>,
    /// The Flash widgets' movies during play, made when play first draws ([`Self::play_flash_frame`]).
    play_flash: Option<mercs2_engine::flash::FlashStage>,
    play_flash_tried: bool,
    /// The script host has the option pages' record for the pause ([`Self::attach_play_options`]).
    play_options: bool,
    audio: std::rc::Rc<std::cell::RefCell<mercs2_engine::audio::AudioEngine>>,
    store: std::rc::Rc<std::cell::RefCell<AssetStore>>,
    runtime: mercs2_engine::runtime::GameRuntime,
    // Gameplay/camera runtime state, wired in on load.
    player: mercs2_engine::player::PlayerController,
    /// The hero's visual as setup built it, kept for his switch-on ([`Self::restore_hero`]); `None` before setup.
    hero_visual: Option<HeroVisual>,
    mode: CamMode,
    /// The dev/debug free-fly camera (eye + yaw/pitch); the fly math lives in `mercs2_engine::camera`.
    free_cam: mercs2_engine::camera::FreeCamera,
    tp_yaw: f32,
    tp_pitch: f32,
    /// Rising-edge latch for the `Use` (enter/exit) button. Who sits where is the script host's seat
    /// map: the `Use` key and the scripts both write it, and the camera, the controls and the
    /// streamer read the hero's seat from it.
    use_prev: bool,
    /// The unread parts of the use query already named ([`Self::on_foot_use`]).
    use_logged: bool,
    prompt_logged: bool,
    /// The player's entrance list `player+0x4B0[0..+0x4AC]` (`0x6A8200`): entrance keys, made each on-foot tick after
    /// the use query read the last one.
    use_list: Vec<u32>,
    /// The list's unread parts already named (hijack container, reach branches).
    use_reached_logged: (bool, bool),
    /// A failed entrance enter was named.
    entrance_error_logged: bool,
    /// The animation tables the hero's seat clips are resolved from; set when the scene is realized.
    human_anim: Option<mercs2_engine::game_world::HumanAnimData>,
    /// The seat the hero's clips were last resolved for.
    seated_anim: Option<SeatedAnim>,
    /// The roof gun's aim (`+0x618` / `+0x61C` of its camera) while the hero sits at it: the vehicle's key.
    turret_aim: Option<(u64, mercs2_engine::camera::TurretAim)>,
    /// The hero template's `HumanAnimationSet` identity, the AnimationLookup key of its action clips.
    hero_identity: Option<mercs2_formats::anim_select::AnimIdentity>,
    /// The hero's current state-machine action as the weapon owner's handler last saw it (`FUN_0051C200`), with the weapon
    /// (the in-use one's key) the action began on.
    hero_action: u32,
    hero_weapon: u32,
    /// The clip events everyone's action clips queued in the controller pass, for the weapon owners' handler (`FUN_0051B1E0`).
    weapon_clip_events: Vec<mercs2_engine::anim::graph::QueuedClipEvent>,
    /// The action step's messages already printed (an error is logged once, never repeated every step).
    action_logged: std::collections::HashSet<String>,
    /// What the mapper's reloads handed on, until the action step takes it.
    reload_ports: mercs2_engine::combat::reload::ReloadPorts,
    /// The hero controller's own state `[ctrl+0x170]` ([`mercs2_engine::player::locomotion::air_state`]).
    air_state: mercs2_engine::player::locomotion::AirState,
    /// The height the hero left the ground at (the controller's `+0x180`, written at the ground-to-air change `0x42AEC6`); the
    /// landing `0x42AD40` posts the fall height from it ([`Mercs2Game::land`]).
    fall_start_y: f32,
    /// The fall height of a landing this frame, which the action step takes ([`Mercs2Game::land`]).
    pending_fall: Option<f32>,
    /// The last frame's input record's held bits, which this frame's pressed and released bits are
    /// taken against (`FUN_004FB090`).
    pad_held: u32,
    /// The vehicle and seat the hero rides and the car camera built from that seat's preset.
    car_camera: Option<(u64, String, mercs2_engine::vehicle::camera::CarCamera)>,
    /// A vehicle camera's collision state (`FUN_00713A40`) and the guid it follows; a new one when the
    /// followed object changes.
    vehicle_collision: Option<(u32, mercs2_engine::camera::CameraCollision)>,
    /// The on-foot state's mapper (`FUN_0069C100`) and the human camera it feeds (`FUN_0071DC40`),
    /// built when the hero goes on foot.
    onfoot: mercs2_engine::onfoot::OnFootMapper,
    human_camera: Option<mercs2_engine::human_camera::HumanCamera>,
    /// The on-foot state's camera over the fallen hero, while he is down.
    ragdoll_camera: Option<mercs2_engine::human_camera::RagdollCamera>,
    /// The base camera's glide (`0x714CB0` / `0x714470`) and what it needs between frames: the class of the camera
    /// that ran last frame (`vt + 0x2C`) and the final pose it left (the slot's record, `0x70AAC0`).
    camera_glide: mercs2_engine::camera_glide::CameraGlide,
    camera_class: Option<i32>,
    camera_last_pose: Option<mercs2_engine::camera_glide::GlidePose>,
    /// The hero template's `ControllerPlayer.TimeForAimState`, set when the scene is realized.
    time_for_aim_state: f32,
    /// The control records the hero's mapper made in the last frame, for its vehicle's ring: posted at
    /// the next master update, before the pump.
    pending_controls: Option<(mercs2_engine::vehicle::VehicleClass, Vec<mercs2_engine::vehicle::CommandRecord>)>,
    /// The units whose static-collision triangles were placed again because their bodies moved them,
    /// and the triangles placed, since the world began (the `[world] … havok:` line prints them).
    moved_units: (usize, usize),
    /// The archive seat clips are decoded from, opened at the first seat.
    clip_assets: Option<mercs2_engine::asset::AssetSource>,
    /// The archives the in-game widgets' textures come from, opened at the first widget quad.
    widget_assets: Option<mercs2_engine::asset::AssetSource>,
    widget_fonts: mercs2_engine::widget_pass::FontCache,
    /// The population's held assets (the units' bundles the lists request) and the bundles, set in `setup`.
    population_assets: Option<(mercs2_engine::asset::AssetSource, mercs2_engine::unit_assets::UnitBundles)>,
    /// The gameplay camera's view of the last rendered frame, before the `--offscreen-view` / orbit overrides: what
    /// `0x503E20` reads as camera owner 0 (it runs before the camera update, so it sees the previous frame's).
    population_view: Option<Mat4>,
    /// The gameplay camera owner's record kept with [`Self::population_view`]: render slot 1's projection and frustum
    /// record (`0x856ED0` at `0x8593F2`), which `0x503E20` copies (`0x504400`).
    population_record: Option<mercs2_engine::projection::ViewRecord>,
    /// The `RtRoadIntersection` container (`0x17BFE28`) the region pass's tail walks, and its queue `0xED2360`.
    /// STAND-IN: the container's runtime (ctor `0x647040`, built by `0x4DE3C0`) is not ported; it stays empty.
    roads: mercs2_engine::population::RoadIntersections,
    road_queue: Vec<u32>,
    /// The last logged (players, desired people, desired vehicles, the hero's link owner).
    population_logged: Option<(i32, [i32; 3], [i32; 3], u32)>,
    /// The ambient population's state across frames (the driver, the membership, the route lists, the density, the
    /// spawn, the spawned list).
    ambient: crate::ambient::Ambient,
    /// The population's unported systems reported so far (one line each).
    population_reports: crate::ambient::Reports,
    /// The STATIC collision baseline — interior shells + interior furniture (the exterior props + c3
    /// cells that used to live here are streamed now). Inserted ONCE into the persistent broadphase as
    /// one unit ([`STATIC_COLLISION_KEY`]) in `setup`; the streamer then feeds per-unit WAKE/HIBERNATE
    /// deltas alongside it.
    collision_tris: Vec<[Vec3; 3]>,
    /// The reusable streaming executor (K2 unification), owned once `setup` hands it the loaded state,
    /// and shared with the script host for `Pg.Spawn`. `None` before load, and on the static
    /// `--interior` boot (which streams nothing after the boot).
    stream: Option<Rc<RefCell<StreamingWorld>>>,
    /// What `setup` left for `settle` to carry on, a round a frame; `None` before the load and once
    /// play has begun.
    settling: Option<Settling>,
    /// The Bink player of the scripts' movie widgets (a cinematic), from `setup` on.
    movies: Option<mercs2_engine::movie::MovieStage>,
    /// The engine's loading screen and the stage its movie reads from, from the first loading frame
    /// until the movie has faded out over play.
    loading_flash: Option<(mercs2_engine::flash::FlashStage, mercs2_engine::flash::LoadingScreen)>,
    /// `--world-shot <seconds> <out.png>`, a diagnostic and as many as given: the frames to write,
    /// each by the seconds it is due after `setup`, or after play began when it was given as
    /// `play+<seconds>` (the flag); the one asked of the scene and not yet read back; when `setup`
    /// ran; and when play began.
    world_shots: Vec<(bool, f32, std::path::PathBuf)>,
    world_shot_pending: Option<std::path::PathBuf>,
    /// Whether `setup` has read the `--world-shot` flags.
    world_shots_armed: bool,
    /// The last frame's view matrix, near, and the camera record's fov (`None` for a tool camera with
    /// no record), printed with each `--world-shot` beside the water heights under the eye.
    shot_view: Option<(Mat4, f32, Option<f32>)>,
    /// The five camera owners (`[0x11761B0] + 0x20 + i·0x620`); owner 0's record is the gameplay
    /// view's.
    camera_owners: [mercs2_engine::projection::CameraOwner; mercs2_engine::script_host::CAMERA_OWNERS],
    /// The gameplay camera's shake block (`cam + 0x80`); a camera switch hands it on (`0x70A530`), so one block
    /// stands for whichever camera class is active.
    camera_shake: mercs2_engine::camera_shake::Shake,
    /// The byte `[0xCFE8E7]`: initially 1 in the exe's `.data`; its only writer is `0x4C34C5` inside the startup
    /// config reader `FUN_004C2C20`, which stores the config key `EnableCameraShake` (hash `0x3489AC75`) when the
    /// config names it. The port reads no such config, so it holds the initial value.
    camera_shake_enabled: bool,
    /// `[Render] ViewDistance`, read at boot.
    view_distance: i32,
    /// `--offscreen`, a diagnostic: the frames are drawn offscreen with the window hidden
    /// ([`mercs2_engine::app::GameConfig::offscreen`]) and the run ends after the last `--world-shot`;
    /// with `--offscreen-view`, the view of every play frame is the one it names.
    offscreen: Option<OffscreenRun>,
    /// The unported parts the hero's last controller Update reached, for [`Self::print_hold_trace`].
    hero_unported: Vec<u32>,
    world_clock: std::time::Instant,
    play_clock: Option<std::time::Instant>,
    /// A `--play-frame-times` run: the play frames stepped on its times, and their sum, the run's play time.
    play_frames: usize,
    play_scripted: f64,
    /// Held until the `layers_static` block's layers load.
    static_block: Option<StaticBlock>,
    /// The low-res terrain's surface: the ground under the hero where no hi-res tile is, once the
    /// `layers_static` block has loaded.
    hmap: Option<HeightMap>,
    watermap: Option<mercs2_engine::water_sim::Watermap>,
    /// The water time the water node draws with, set each frame from the sim's water clock.
    water_clock: mercs2_engine::water::WaterClock,
    /// The on-foot mapper's weapon-section hand-offs already reported, by address.
    mapper_reported: std::collections::BTreeSet<u32>,
    /// The keys of the hero's weapons this game hid for a gun seat (inventory `+0x28` = 1, HANDOVER_GUNREAD_3C), shown again when he stands.
    hidden_weapons: Vec<u32>,
    /// The weapons [`Self::weapons_shown_for_action`] hid, by their carrier.
    action_hidden: std::collections::HashMap<u32, Vec<u32>>,
    /// The hero's player state is on foot while his rider row still holds the animated exit (`hero_exiting`); set once the
    /// state's leave ran for this exit.
    exit_state_left: bool,
    /// The hero's rider row held weapons this game hid for a gun seat, as of the last frame ([`Self::unmount_gun`] gives them
    /// back when the row goes without the leave).
    gun_row_seen: bool,
    /// The grenade in the hero's hand (`createexplosiveprop` made it, `releasegrenade` has not let it go): its key, and the
    /// launch velocity once the key has gone up ([`Self::hero_throw`], [`Self::grenade_clip_event`]).
    grenade_in_hand: Option<(u32, Option<mercs2_core::glam::Vec3>)>,
    /// The launch velocity of a key released before `createexplosiveprop` made the prop. The exe's mapper writes it into the
    /// weapon's record at the release (`0x51B54B`..`0x51B5CD` read it back at the event), so it waits there for the event;
    /// `releasegrenade` itself does nothing while the held-prop word `[row+0x1C]` is 0 (`0x51BC0E`..`0x51BC14`).
    grenade_throw_pending: Option<mercs2_core::glam::Vec3>,
    /// The thrown weapon the last press took one from: `0x51A260` reads its WeaponThrown row for the prop's hand.
    grenade_weapon: u32,
    game_start: std::time::Instant,
    mouse_dbg_frames: u32,
    /// The play frames `frame_update` has run, counted from the first: the N of the `[world] hero armed:` line.
    play_frame: u32,
    /// The clock's tick at the last `[camera]` line, for the steps the frame took.
    camera_trace_tick: u64,
    /// The `[world] hero armed:` line is printed, once the hero's primary weapon is first `Some`.
    hero_armed_reported: bool,
    /// The live-bridge server (see [`crate::bridge_host`]), if the REPL port was free at boot. `update` drains
    /// its queued chunks each frame and evaluates them on this (the main) thread's Lua VM.
    bridge: Option<crate::bridge_host::BridgeHost>,
}

/// `--offscreen`, `--offscreen-view <eye x,y,z> <target x,y,z>`, `--hold <from> <to> <Action>` and
/// `--round-series <from> <count> <folder>`.
pub(crate) struct OffscreenRun {
    /// The eye and the point it looks at, in game coordinates, for every play frame.
    view: Option<(Vec3, Vec3)>,
    /// The actions held down by the run itself, as many as given: from and to in seconds of play, and the action by its
    /// `Mercs2.ini` name. With one, every play frame prints the hero's `[hold]` line ([`Mercs2Game::print_hold_trace`]).
    holds: Vec<(f32, f32, mercs2_engine::input::Action)>,
    /// `--round-series <from> <count> <folder>`: after `from` seconds of play, the first frame a round is in flight in and
    /// the `count - 1` after it, each a picture and a `[round]` line per round. The frames are 1/60 s apart from `from` on.
    rounds: Option<RoundSeries>,
    /// `--play-frame-times <seconds,...|@file>`: from play's start, each frame's measured time is the next of these,
    /// repeating, and the run's play time is their sum (a recorded frame clock, such as the original's `frame_dt`).
    play_frame_times: Vec<f32>,
}

/// [`OffscreenRun::rounds`] as it stands.
struct RoundSeries {
    from: f32,
    count: u32,
    folder: std::path::PathBuf,
    /// The pictures asked for so far.
    asked: u32,
}

impl OffscreenRun {
    fn from_args(args: &[String]) -> Option<OffscreenRun> {
        if !args.iter().any(|a| a == "--offscreen") {
            return None;
        }
        let point = |s: Option<&String>| -> Vec3 {
            let v: Vec<f32> = s
                .map(|s| s.split(',').map(|x| x.trim().parse::<f32>().unwrap_or_else(|e| panic!("--offscreen-view {s:?}: {e}"))).collect())
                .unwrap_or_default();
            match v[..] {
                [x, y, z] => Vec3::new(x, y, z),
                _ => panic!("--offscreen-view takes <eye x,y,z> <target x,y,z>"),
            }
        };
        let view = args.iter().position(|a| a == "--offscreen-view").map(|at| (point(args.get(at + 1)), point(args.get(at + 2))));
        let mut holds = Vec::new();
        for (at, _) in args.iter().enumerate().filter(|(_, a)| *a == "--hold") {
            let seconds = |i: usize| args.get(at + i).and_then(|s| s.parse::<f32>().ok());
            match (seconds(1), seconds(2), args.get(at + 3).and_then(|n| mercs2_engine::input::Action::named(n))) {
                (Some(from), Some(to), Some(action)) => holds.push((from, to, action)),
                _ => panic!("--hold takes <from> <to> (seconds of play) and an action by its Mercs2.ini name, such as PrimaryAttack"),
            }
        }
        let rounds = args.iter().position(|a| a == "--round-series").map(|at| {
            let value = |i: usize| args.get(at + i);
            match (value(1).and_then(|s| s.parse().ok()), value(2).and_then(|s| s.parse().ok()), value(3)) {
                (Some(from), Some(count), Some(folder)) => RoundSeries { from, count, folder: folder.into(), asked: 0 },
                _ => panic!("--round-series takes <from> (seconds of play) <count> <folder>"),
            }
        });
        let play_frame_times = match args.iter().position(|a| a == "--play-frame-times") {
            Some(at) => {
                let arg = args.get(at + 1).unwrap_or_else(|| panic!("--play-frame-times takes <seconds,seconds,...> or @<file>"));
                let text = match arg.strip_prefix('@') {
                    Some(path) => std::fs::read_to_string(path).unwrap_or_else(|e| panic!("--play-frame-times {path}: {e}")),
                    None => arg.clone(),
                };
                let times: Vec<f32> = text
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.parse::<f32>().unwrap_or_else(|e| panic!("--play-frame-times {s:?}: {e}")))
                    .collect();
                if times.is_empty() {
                    panic!("--play-frame-times {arg}: no frame time");
                }
                times
            }
            None => Vec::new(),
        };
        Some(OffscreenRun { view, holds, rounds, play_frame_times })
    }

    /// The frame time the run sets itself `since_play` seconds into play: the picture series' step, until it is complete.
    fn frame_dt(&self, since_play: f32) -> Option<f32> {
        self.rounds.as_ref().filter(|r| since_play >= r.from && r.asked < r.count && r.folder.as_os_str() != "-").map(|_| 1.0 / 60.0)
    }

    /// The actions the run holds `since_play` seconds into play.
    fn held_at(&self, since_play: f32) -> Vec<mercs2_engine::input::Action> {
        self.holds.iter().filter(|(from, to, _)| (*from..*to).contains(&since_play)).map(|h| h.2).collect()
    }
}

impl Mercs2Game {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        wadpath: String,
        start_tps: bool,
        load_cells: bool,
        load_placements: bool,
        spawn_interior: bool,
        load_props: bool,
        interior_orbit: bool,
        stockpile: crate::pmc::Stockpile,
        player_models: Vec<String>,
        menu: Option<crate::menu::Menu>,
    ) -> Self {
        let boot = BootArgs {
            wadpath: wadpath.clone(),
            start_tps,
            load_cells,
            load_placements,
            spawn_interior,
            load_props,
            interior_orbit,
            stockpile: stockpile.clone(),
            player_models: player_models.clone(),
        };
        // Persistent mission-Lua host. The live World is attached in `setup` (it's owned by the engine
        // loop, not available at construction) so `Object.*` resolve real entities; the host's entity-key
        // registry is shared with the streaming world. Seed the economy from the save now.
        // The level the startup config names (`LevelName`, `FUN_004C2C20`): its WAD's name, and the name
        // its master script ships under. `Sys.SetLevelName` replaces it for the session ([`Mercs2Game::pick_level`]).
        let startup = mercs2_engine::startup_config::StartupConfig::for_wad(&wadpath, None).unwrap_or_else(|e| {
            eprintln!("mercs2_game: {e}");
            std::process::exit(1);
        });
        let default_level = startup.level_name();
        // The camera-shake byte `[0xCFE8E7]` takes the record's `EnableCameraShake` at start (`0x4C34C5`).
        let camera_shake_enabled = startup.camera_shake_enabled();
        let pda_toggle_on = startup.byte(0xCFB963).unwrap_or(1) != 0;
        // `[0xCF281A]`, the boundaries on (key `0x74EB1432`, `0x4C3BC5`); 1 in the exe's data.
        let boundaries_on = startup.byte(0xCF281A).unwrap_or(1) != 0;
        let script_host = Rc::new(RefCell::new(mercs2_engine::script_host::GameScriptHost::new(&default_level)));
        script_host.borrow_mut().set_shell_latches(mercs2_engine::shell::ShellLatches::at_boot(&startup));
        let guids = script_host.borrow().guids();
        script_host.borrow_mut().set_cash(stockpile.cash);
        // The level's scripts are the ones its WAD stack ships, a patch archive's copy first.
        let script = mercs2_engine::asset::AssetSource::discover(&wadpath, &[])
            .and_then(|assets| mercs2_engine::script_host::level_script_host(script_host.clone(), assets))
            .map(std::rc::Rc::new)
            .unwrap_or_else(|e| {
                eprintln!("mercs2_game: the level's scripts did not start: {e}");
                std::process::exit(1);
            });
        // Shared audio engine (host + fleet drive ONE engine); route it to the output device.
        let audio = script_host.borrow().audio();
        // An offscreen run is a diagnostic run beside whatever the user is doing: its mixer runs
        // with no output device, into a discarded output.
        let offscreen = OffscreenRun::from_args(&std::env::args().collect::<Vec<_>>());
        if offscreen.is_some() {
            println!("[audio] offscreen run — no output device, the mix is discarded");
        } else if audio.borrow_mut().attach_output_device() {
            println!("[audio] output device attached — mixer live");
        } else {
            println!("[audio] no output device — the mix is discarded");
        }
        let mut runtime = mercs2_engine::runtime::GameRuntime::new(
            audio.clone(),
            script_host.borrow().ai_world(),
            script_host.borrow().population_world(),
            script_host.borrow().guids(),
        );
        // One delete queue `0x016E9778`: the loadout bindings write it, the frame's consumer drains it.
        runtime.gameplay.attach_delete_queue(script_host.borrow().delete_queue());
        runtime.gameplay.attach_kill_queue(script_host.borrow().kill_queue());
        let view_distance = mercs2_engine::projection::view_distance(&wadpath).unwrap_or_else(|e| {
            eprintln!("mercs2_game: {e}");
            std::process::exit(1);
        });
        let bindings = mercs2_engine::input::find_mercs2_ini()
            .map(|p| mercs2_engine::input::Bindings::load(&p, mercs2_engine::input::Bindings::XBOX_360_SECTION))
            .unwrap_or_default();
        Mercs2Game {
            impact_pictures: Vec::new(),
            impact_puffs: std::collections::BTreeMap::new(),
            impact_effects: std::collections::BTreeMap::new(),
            puffs_started: 0,
            live_puffs: Vec::new(),
            live_spawned: Vec::new(),
            fx_reported: std::collections::BTreeSet::new(),
            unported_listeners: std::collections::BTreeSet::new(),
            unported_in_controllers: std::collections::BTreeSet::new(),
            boot,
            wadpath,
            level: default_level,
            start_tps,
            load_cells,
            load_placements,
            spawn_interior,
            load_props,
            interior_orbit,
            free_camera_tool: false,
            menu,
            player_models,
            hero_character: String::from("mattias"),
            test_world: false,
            menu_gp_prev: [false; 4],
            menu_open: std::time::Instant::now(),
            last_camera: None,
            pda_toggle_on,
            boundaries_on,
            shell: None,
            shell_pad: [false; 4],
            shell_shot: None,
            shell_clock: 0.0,
            shell_frames: 0,
            shell_worst: 0.0,
            shell_display: false,
            shell_mouse: Default::default(),
            shell_keys_taken: Default::default(),
            shell_mouse_taken: Default::default(),
            shell_bindings: None,
            shell_pads: Vec::new(),
            bindings,
            guids,
            script_host,
            script,
            audio,
            store: Rc::new(RefCell::new(AssetStore::default())),
            runtime,
            player: mercs2_engine::player::PlayerController::new(Vec3::ZERO),
            hero_visual: None,
            mode: CamMode::Free,
            free_cam: mercs2_engine::camera::FreeCamera::new(
                Vec3::new(0.0, 2500.0, 4500.0), 0.0, -0.5,
            ),
            tp_yaw: 0.0,
            tp_pitch: -0.12,
            use_prev: false,
            use_logged: false,
            prompt_logged: false,
            use_list: Vec::new(),
            use_reached_logged: (false, false),
            entrance_error_logged: false,
            human_anim: None,
            seated_anim: None,
            turret_aim: None,
            hero_identity: None,
            hero_action: 0,
            hero_weapon: 0,
            weapon_clip_events: Vec::new(),
            action_logged: Default::default(),
            reload_ports: mercs2_engine::combat::reload::ReloadPorts::default(),
            air_state: 0,
            fall_start_y: 0.0,
            pending_fall: None,
            pad_held: 0,
            car_camera: None,
            vehicle_collision: None,
            onfoot: mercs2_engine::onfoot::OnFootMapper::default(),
            human_camera: None,
            ragdoll_camera: None,
            camera_glide: mercs2_engine::camera_glide::CameraGlide::default(),
            camera_class: None,
            camera_last_pose: None,
            time_for_aim_state: 0.0,
            pending_controls: None,
            moved_units: (0, 0),
            clip_assets: None,
            widget_assets: None,
            widget_fonts: Default::default(),
            population_assets: None,
            population_view: None,
            population_record: None,
            roads: mercs2_engine::population::RoadIntersections::new(),
            road_queue: Vec::new(),
            population_logged: None,
            ambient: crate::ambient::Ambient::new(),
            population_reports: crate::ambient::Reports::default(),
            collision_tris: Vec::new(),
            stream: None,
            settling: None,
            movies: None,
            loading_flash: None,
            play_flash: None,
            play_flash_tried: false,
            play_options: false,
            world_shots: Vec::new(),
            world_shot_pending: None,
            world_shots_armed: false,
            shot_view: None,
            camera_owners: Default::default(),
            camera_shake: Default::default(),
            camera_shake_enabled,
            view_distance,
            offscreen,
            hero_unported: Vec::new(),
            world_clock: std::time::Instant::now(),
            play_clock: None,
            play_frames: 0,
            play_scripted: 0.0,
            static_block: None,
            hmap: None,
            watermap: None,
            water_clock: mercs2_engine::water::WaterClock::default(),
            mapper_reported: std::collections::BTreeSet::new(),
            hidden_weapons: Vec::new(),
            action_hidden: std::collections::HashMap::new(),
            exit_state_left: false,
            gun_row_seen: false,
            grenade_in_hand: None,
            grenade_throw_pending: None,
            grenade_weapon: 0,
            game_start: std::time::Instant::now(),
            mouse_dbg_frames: 0,
            play_frame: 0,
            camera_trace_tick: 0,
            hero_armed_reported: false,
            // Start the live-bridge server (see `bridge_host`). `None` if the port is busy (the retail
            // ASI is running, or another instance) — the game boots regardless.
            bridge: {
                let addr = crate::bridge_host::addr_from_args(&std::env::args().collect::<Vec<_>>()).unwrap_or_else(|e| {
                    eprintln!("mercs2_game: {e}");
                    std::process::exit(2);
                });
                let b = crate::bridge_host::BridgeHost::start(&addr);
                match &b {
                    Some(_) => println!("[mercs2_game] live bridge listening on {addr} — the Workshop console can attach"),
                    None => println!("[mercs2_game] live bridge port {addr} busy — running without a console attach"),
                }
                b
            },
        }
    }

    /// The front end's process globals as this session holds them ([`mercs2_engine::shell::ShellLatches`]).
    pub(crate) fn shell_latches(&self) -> mercs2_engine::shell::ShellLatches {
        self.script_host.borrow().shell_latches()
    }

    /// The front end hands over to play: what it left in the process globals goes on with the session.
    fn take_shell_latches(&mut self) {
        if let Some(shell) = self.shell.as_ref() {
            self.script_host.borrow_mut().set_shell_latches(shell.latches());
        }
    }

    /// Open on the shipped front end instead of the native menu.
    pub(crate) fn set_shell(&mut self, shell: mercs2_engine::shell::Shell, shot: Option<(f32, std::path::PathBuf)>) {
        self.shell = Some(shell);
        self.shell_shot = shot;
    }

    /// Make `level` the session's level, as `Sys.SetLevelName(level)` / `Sys.SetMasterScriptName(master)`
    /// then `Sys.StartSingleplayer` do: the level slot opens `<level>.wad` (and its `-patch`), the
    /// level's scripts are the ones that stack ships, and the host answers `GetLevelName` /
    /// `GetMasterScriptName` with the picked names.
    pub(crate) fn pick_level(&mut self, level: &str, master: &str) -> Result<(), String> {
        let wad = mercs2_engine::asset::level_wad(&self.wadpath, level)?;
        let assets = mercs2_engine::asset::AssetSource::discover(&wad, &[])?;
        let script = mercs2_engine::script_host::level_script_host(self.script_host.clone(), assets)?;
        {
            let mut host = self.script_host.borrow_mut();
            mercs2_engine::script::EngineHost::sys_set_level_name(&mut *host, level);
            mercs2_engine::script::EngineHost::sys_set_master_script_name(&mut *host, master);
        }
        self.wadpath = wad;
        self.script = std::rc::Rc::new(script);
        self.play_flash = None;
        self.play_flash_tried = false;
        self.play_options = false;
        self.level = level.to_string();
        Ok(())
    }

    /// Resolve a picked save into the boot configuration and store it for `spawn_loader`.
    ///
    /// `sel = None` is **New Game**: no save reaches the script host, so the master script takes its
    /// new-game branch and the hero starts at the opening contract instead of inside the PMC HQ.
    pub(crate) fn apply_boot(&mut self, sel: Option<std::path::PathBuf>) {
        let cfg = boot_config_from(sel.as_deref()).unwrap_or_else(|e| {
            eprintln!("[shell] FATAL: {e}");
            panic!("the picked save cannot be loaded: {e}");
        });
        // The PMC interior is the HQ the player only occupies once they own it — the HUB resume
        // (between contracts). That is exactly the branch `xQ!L.LoadSingleton` marks `_bPmcRequired`:
        // a save with NO `retry_locations` (no live mid-contract checkpoint). A MID-CONTRACT save
        // (`retry_locations` present) resumes in the WORLD at its checkpoint, and a new game starts in
        // the exterior opening — neither is inside the PMC. Keying `spawn_interior` off `save.is_some()`
        // put every resume in interior collision/atmosphere mode: since the boot-spawn fix now drops a
        // mid-contract save at its exterior checkpoint, that meant the hero had no interior floor tris
        // under them (the terrain heightmap is only consulted when `interior == false`) → fell through
        // the world, under dark indoor fog. `spawn_interior` must track the HUB resume, not any save.
        self.spawn_interior = cfg.save.as_ref().map_or(false, |s| s.retry_locations.is_empty());
        self.player_models = cfg.models;
        self.hero_character = cfg.hero_character;
        // Hand the save (or nothing) to the script host BEFORE the boot flow runs — `run_boot_flow`
        // answers `Pg.LoadGame` from it, and that answer picks the branch. The save's world-state layers
        // (`tLayerData`) are requested by `MrxLayerManager.LoadSingleton` during that boot.
        self.script_host.borrow_mut().set_boot_save_state(cfg.save);
        println!("[shell] boot: {} [contract {}]", cfg.label, cfg.contract);
    }

    /// Make the changes the option pages asked for, in the front end or in the pause.
    fn apply_option_effects(&mut self, ctx: &mut mercs2_engine::app::Ctx, effects: Vec<mercs2_engine::options::Effect>) -> Result<(), String> {
        use mercs2_engine::options::Effect;
        for effect in effects {
            match effect {
                Effect::Display { width, height, present_immediate, .. } => {
                    if ctx.window.fullscreen().is_some() {
                        return Err(format!("a {width}x{height} display mode in fullscreen: rendering at a chosen size is not built"));
                    }
                    let _ = ctx.window.request_inner_size(winit::dpi::PhysicalSize::new(width, height));
                    ctx.scene.set_present_immediate(present_immediate)?;
                }
                Effect::Gamma(gamma) => println!("[options] gamma {gamma}: the gamma ramp is not drawn yet"),
                Effect::Bindings => {
                    self.bindings = read_bindings(&self.wadpath, &self.shell_pads)?;
                    self.shell_bindings = Some(read_bindings(&self.wadpath, &self.shell_pads)?);
                }
                Effect::CategoryVolume { .. } | Effect::Tutorials(_) => unreachable!("the script host makes these changes itself"),
            }
        }
        Ok(())
    }

    /// The option pages of the pause read the same `Mercs2.ini` record and display as the front end's
    /// (retail has one record, `0x00DFC320`), once the in-play stage's string table is up.
    fn attach_play_options(&mut self, ctx: &mut mercs2_engine::app::Ctx) -> Result<(), String> {
        let Some(stage) = self.play_flash.as_ref() else { return Ok(()) };
        let options = mercs2_engine::options::Options::load(&self.wadpath, stage.strings())?;
        let mut host = self.script_host.borrow_mut();
        host.attach_options(options);
        let (modes, device) = display_of(ctx)?;
        host.attach_display(&modes, device)?;
        self.play_options = true;
        Ok(())
    }

    /// One frame of the shipped front end. Keys and the pad become the controller events its scripts
    /// read; a script error or a movie the player cannot run stops the game rather than limp on.
    fn shell_frame(&mut self, ctx: &mut mercs2_engine::app::Ctx) -> mercs2_engine::app::MenuOutcome {
        use mercs2_engine::app::MenuOutcome;
        use mercs2_engine::input::Action;
        use mercs2_engine::shell::ShellExit;

        let shell = self.shell.as_mut().expect("shell_frame runs with a shell");
        let fatal = |e: String| -> ! {
            eprintln!("[shell] FATAL: {e}");
            panic!("the front end stopped: {e}");
        };
        // A rebind on the remap page takes the lowest id that went down, as `FUN_004FA570` scans them.
        use mercs2_engine::keys;
        use winit::event::MouseButton;
        let new_mouse: Vec<MouseButton> = ctx.input.mouse.difference(&self.shell_mouse).copied().collect();
        self.shell_mouse = ctx.input.mouse.clone();
        self.shell_mouse_taken.retain(|b| ctx.input.mouse.contains(b));
        let mut downs: Vec<u16> = ctx.pressed.iter().filter_map(|&c| keys::of_key(c)).collect();
        downs.extend(new_mouse.iter().filter_map(|&b| keys::of_mouse(b)));
        downs.extend(ctx.wheel_up.then_some(keys::MWUP));
        downs.extend(ctx.wheel_down.then_some(keys::MWDOWN));
        if let Some(&first) = downs.iter().min() {
            if shell.key_down(first).unwrap_or_else(|e| fatal(e)) {
                self.shell_keys_taken.extend(ctx.pressed.iter().filter(|&&c| keys::of_key(c) == Some(first)));
                self.shell_mouse_taken.extend(new_mouse.iter().filter(|&&b| keys::of_mouse(b) == Some(first)));
            }
        }
        for code in ctx.pressed.iter() {
            if self.shell_keys_taken.contains(code) {
                continue;
            }
            if let Some(button) = shell_button(*code) {
                shell.button(button, true).unwrap_or_else(|e| fatal(e));
            }
        }
        for code in ctx.released.iter() {
            if self.shell_keys_taken.remove(code) {
                continue;
            }
            if let Some(button) = shell_button(*code) {
                shell.button(button, false).unwrap_or_else(|e| fatal(e));
            }
        }
        let pad = [
            (1, ctx.input.held(Action::SelectUp)),
            (2, ctx.input.held(Action::SelectDown)),
            (6, ctx.input.held(Action::Jump)),
            (8, ctx.input.held(Action::Crouch)),
        ];
        for (index, (button, held)) in pad.into_iter().enumerate() {
            if held != self.shell_pad[index] {
                self.shell_pad[index] = held;
                shell.button(button, held).unwrap_or_else(|e| fatal(e));
            }
        }
        let size = ctx.scene.size;
        let buttons = [MouseButton::Left, MouseButton::Right, MouseButton::Middle]
            .iter()
            .enumerate()
            .filter(|(_, b)| ctx.input.mouse.contains(b) && !self.shell_mouse_taken.contains(b))
            .fold(0u32, |mask, (bit, _)| mask | 1 << bit);
        let pointer = mercs2_engine::flash::Pointer {
            at: [ctx.cursor[0] / size.width.max(1) as f32, ctx.cursor[1] / size.height.max(1) as f32],
            buttons,
        };
        let screen = [size.width as f32, size.height as f32];
        if !self.shell_display {
            let (modes, device) = display_of(ctx).unwrap_or_else(|e| fatal(e));
            shell.attach_display(&modes, device).unwrap_or_else(|e| fatal(e));
            self.shell_display = true;
        }
        // The pads as the control pages see them, read again when one comes or goes, and the first
        // pad's inputs this frame.
        let pads = ctx.input.gamepad.pads();
        if pads != self.shell_pads {
            shell.attach_pads(&pads).unwrap_or_else(|e| fatal(e));
            self.shell_pads = pads;
            self.bindings = read_bindings(&self.wadpath, &self.shell_pads).unwrap_or_else(|e| fatal(e));
            self.shell_bindings = Some(read_bindings(&self.wadpath, &self.shell_pads).unwrap_or_else(|e| fatal(e)));
        }
        shell.pad_frame(&ctx.input.gamepad.retail_inputs()).unwrap_or_else(|e| fatal(e));
        let exit = shell.tick(ctx.dt, pointer, screen).unwrap_or_else(|e| fatal(e));
        let effects = shell.take_display_effects();
        self.apply_option_effects(ctx, effects).unwrap_or_else(|e| fatal(e));
        let shell = self.shell.as_mut().expect("shell_frame runs with a shell");
        let front = shell.draws().unwrap_or_else(|e| fatal(e));
        ctx.scene.prepare_front_end(&front.flash, front.images, &front.movies).unwrap_or_else(|e| fatal(e));
        let layers = front.layers;
        self.shell_clock += ctx.dt;
        self.shell_frames += 1;
        self.shell_worst = self.shell_worst.max(ctx.dt);
        if self.shell_shot.as_ref().is_some_and(|(at, _)| self.shell_clock >= *at) {
            ctx.scene.request_capture().unwrap_or_else(|e| fatal(e));
        }
        match ctx.scene.render_front_end(&layers) {
            Ok(()) => {}
            Err(SurfaceError::Lost | SurfaceError::Outdated) => ctx.scene.resize(ctx.scene.size),
            Err(SurfaceError::Occluded) => {}
            Err(e) => println!("surface error: {e:?}"),
        }
        if let (Some(frame), Some((_, path))) = (ctx.scene.take_capture(), self.shell_shot.as_ref()) {
            let frame = frame.unwrap_or_else(|e| fatal(e));
            let written = std::fs::File::create(path).map_err(|e| e.to_string()).and_then(|file| {
                let mut enc = png::Encoder::new(std::io::BufWriter::new(file), frame.width, frame.height);
                enc.set_color(png::ColorType::Rgba);
                enc.set_depth(png::BitDepth::Eight);
                enc.write_header().and_then(|mut w| w.write_image_data(&frame.rgba)).map_err(|e| e.to_string())
            });
            written.unwrap_or_else(|e| fatal(format!("write {}: {e}", path.display())));
            println!("[shell] captured {}", path.display());
            println!(
                "[shell] {} frames in {:.2} s: {:.2} ms a frame, the longest {:.2} ms; surface {}x{}",
                self.shell_frames,
                self.shell_clock,
                self.shell_clock * 1000.0 / self.shell_frames as f32,
                self.shell_worst * 1000.0,
                ctx.scene.size.width,
                ctx.scene.size.height
            );
            return MenuOutcome::Exit("shell shot written (--shell-shot run)");
        }
        match exit {
            None => MenuOutcome::Stay,
            Some(ShellExit::Quit) => MenuOutcome::Exit("the shell requested Sys.RequestGameState(\"Exiting\")"),
            Some(ShellExit::Load(path)) => {
                self.take_shell_latches();
                self.shell = None;
                self.apply_boot(Some(path));
                MenuOutcome::StartLoad
            }
            Some(ShellExit::NewGame { character, level, master }) => {
                self.take_shell_latches();
                self.shell = None;
                self.pick_level(&level, &master).unwrap_or_else(|e| panic!("[shell] the picked level {level:?} cannot start: {e}"));
                self.apply_boot(None);
                let hero = hero_index(character.as_deref());
                self.player_models = crate::hero::player_model_candidates(hero, 0);
                self.hero_character = hero_character_name(hero).to_string();
                MenuOutcome::StartLoad
            }
        }
    }
}

type DisplayModes = (Vec<(u32, u32, u32)>, mercs2_engine::options::Device);

/// The display's modes and the adapter for the video pages. The monitor's modes stand in for the
/// adapter's (`IDirect3D9::EnumAdapterModes`).
fn display_of(ctx: &mercs2_engine::app::Ctx) -> Result<DisplayModes, String> {
    let monitor = ctx.window.current_monitor().ok_or("the window is on no monitor")?;
    let modes = monitor.video_modes().map(|m| (m.size().width, m.size().height, (m.refresh_rate_millihertz() + 500) / 1000)).collect();
    let gpu = &ctx.scene.gpu;
    let device = mercs2_engine::options::Device { vendor: gpu.vendor, device: gpu.device, aa_levels: gpu.sample_counts.len() as u32, high_shaders: true };
    Ok((modes, device))
}

/// The install's binds, a pad's from the first pad's own section (its name), as the control pages
/// save them.
fn read_bindings(vz_wad: &str, pads: &[mercs2_engine::controls::Pad]) -> Result<mercs2_engine::input::Bindings, String> {
    let ini = mercs2_engine::ini::path(vz_wad)?;
    let pad = pads.first().map_or(mercs2_engine::input::Bindings::XBOX_360_SECTION, |p| p.name.as_str());
    Ok(mercs2_engine::input::Bindings::load(&ini, pad))
}

/// The third-person look from the keyboard's look keys (and the arrows) at `look` radians a frame and
/// the right stick's `gamepad` delta (`Input::look_delta`), the pitch clamped once at the end.
fn stick_look(yaw: &mut f32, pitch: &mut f32, inp: &mercs2_engine::input::Input, look: f32, gamepad: (f32, f32)) {
    use mercs2_engine::input::Action;
    if inp.keys.contains(&KeyCode::ArrowUp) || inp.kb_held(Action::LookUp) { *pitch += look; }
    if inp.keys.contains(&KeyCode::ArrowDown) || inp.kb_held(Action::LookDown) { *pitch -= look; }
    if inp.keys.contains(&KeyCode::ArrowLeft) || inp.kb_held(Action::LookLeft) { *yaw = mercs2_engine::camera::turn_right(*yaw, -look); }
    if inp.keys.contains(&KeyCode::ArrowRight) || inp.kb_held(Action::LookRight) { *yaw = mercs2_engine::camera::turn_right(*yaw, look); }
    *yaw = mercs2_engine::camera::turn_right(*yaw, gamepad.0);
    *pitch = (*pitch + gamepad.1).clamp(-1.2, 0.6);
}

/// The controller button a key stands in for on the front end.
fn shell_button(code: KeyCode) -> Option<i64> {
    match code {
        KeyCode::ArrowUp => Some(1),
        KeyCode::ArrowDown => Some(2),
        KeyCode::ArrowLeft => Some(3),
        KeyCode::ArrowRight => Some(4),
        KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space => Some(6),
        KeyCode::Backspace => Some(7),
        KeyCode::Escape => Some(8),
        KeyCode::KeyA => Some(9),
        KeyCode::KeyD => Some(10),
        KeyCode::KeyW => Some(11),
        KeyCode::KeyS => Some(12),
        _ => None,
    }
}

/// The 1-based hero of `MrxGuiShellBootstrap.GetSelectedCharacter`'s answer, which is `Chris`, `Jen`
/// or `mattias` (`mrxguishell.lua:610`); no answer is Mattias, as `MrxPlayer.GetSelectedCharacter`'s
/// `or "mattias"` (`mrxplayer.lua:636`).
fn hero_index(character: Option<&str>) -> u8 {
    character.map_or(Some(1), mercs2_engine::script_host::hero_index).unwrap_or_else(|| {
        panic!("[shell] the selected hero {character:?} is none of mattias, chris, jen")
    })
}

impl mercs2_engine::app::Game for Mercs2Game {
    type LoadData = WorldData;

    fn config(&self) -> mercs2_engine::app::GameConfig {
        // NOTE: the engine reads this ONCE, before the menu runs (`app::run`), so on a menu boot the
        // interior/exterior branch is not decided yet — `apply_boot` only learns it when a save is
        // picked. `setup` re-applies the branch-correct value via `Scene::set_sun`; what is chosen here
        // is just the opening value.
        let sun = atmosphere_for(self.spawn_interior);
        let bindings = mercs2_engine::input::find_mercs2_ini()
            .map(|p| mercs2_engine::input::Bindings::load(&p, mercs2_engine::input::Bindings::XBOX_360_SECTION))
            .unwrap_or_default();
        mercs2_engine::app::GameConfig {
            title: "Mercenaries 2 — world".into(),
            size: (1280.0, 720.0),
            grab_cursor: true,
            sun,
            // The live look is set every frame once the world plays (`update`).
            atmosphere: None,
            vz_wad: self.wadpath.clone(),
            load_stages: LOAD_STAGES,
            bindings,
            offscreen: self.offscreen.is_some(),
        }
    }

    fn frame_dt(&self) -> Option<f32> {
        let run = self.offscreen.as_ref()?;
        let since_play = self.since_play()?;
        match run.play_frame_times.as_slice() {
            [] => run.frame_dt(since_play),
            times => Some(times[self.play_frames % times.len()]),
        }
    }

    fn pause_byte(&self) -> bool {
        self.script_host.borrow().paused()
    }

    fn time_scale(&self) -> f32 {
        self.script_host.borrow().time_scale()
    }

    /// An offscreen run ends once the last `--world-shot` is written.
    fn finished(&self) -> bool {
        let series_due = self.offscreen.as_ref().zip(self.since_play()).is_some_and(|(o, t)| o.frame_dt(t).is_some()) || self.play_clock.is_none() && self.offscreen.as_ref().is_some_and(|o| o.rounds.as_ref().is_some_and(|r| r.folder.as_os_str() != "-"));
        self.offscreen.is_some() && self.world_shots_armed && self.world_shots.is_empty() && self.world_shot_pending.is_none() && !series_due
    }

    fn starts_at_menu(&self) -> bool {
        self.menu.is_some() || self.shell.is_some()
    }

    /// The `shell` state the unloading asked for ends the play session: a new session is made from the boot's
    /// arguments and the shipped front end opens for it, as at a menu boot ([`crate::open_front_end`]).
    fn leave(&mut self, _ctx: &mut mercs2_engine::app::Ctx) -> Option<mercs2_engine::app::Leave> {
        if !self.script_host.borrow_mut().take_front_end_request() {
            return None;
        }
        let boot = self.boot.clone();
        let latches = self.shell_latches();
        let shell = crate::open_front_end(&boot.wadpath, latches).unwrap_or_else(|e| {
            eprintln!("mercs2_game: the front end did not start: {e}");
            std::process::exit(1);
        });
        let free_camera_tool = self.free_camera_tool;
        // The live bridge's port goes with the old session before the new one listens on it.
        self.bridge = None;
        *self = Mercs2Game::new(
            boot.wadpath,
            boot.start_tps,
            boot.load_cells,
            boot.load_placements,
            boot.spawn_interior,
            boot.load_props,
            boot.interior_orbit,
            boot.stockpile,
            boot.player_models,
            None,
        );
        self.free_camera_tool = free_camera_tool;
        self.script_host.borrow_mut().set_shell_latches(latches);
        self.set_shell(shell, None);
        Some(mercs2_engine::app::Leave::FrontEnd)
    }

    fn take_bindings(&mut self) -> Option<mercs2_engine::input::Bindings> {
        self.shell_bindings.take()
    }

    fn menu(&mut self, ctx: &mut mercs2_engine::app::Ctx) -> mercs2_engine::app::MenuOutcome {
        use mercs2_engine::app::MenuOutcome;
        use mercs2_engine::input::Action;
        if self.shell.is_some() {
            return self.shell_frame(ctx);
        }
        const MENU_ARM_DELAY: f32 = 0.4;
        let armed = self.menu_open.elapsed().as_secs_f32() > MENU_ARM_DELAY;
        // Gamepad edge nav (dpad/stick + A/Start select, B back), edge-detected vs last frame.
        let (_, my) = ctx.input.move_vec();
        let now = [
            ctx.input.held(Action::SelectUp) || my > 0.5,
            ctx.input.held(Action::SelectDown) || my < -0.5,
            ctx.input.held(Action::Jump) || ctx.input.held(Action::Start),
            ctx.input.held(Action::Crouch),
        ];

        // Nav + draw + render inside a scope that borrows only `self.menu` (disjoint from the fields
        // `apply_boot`/`test_world` touch below), returning the resulting action as a value.
        let action = {
            let Some(m) = self.menu.as_mut() else { return MenuOutcome::StartLoad };
            let mut action = crate::menu::MenuAction::None;
            // Did the keyboard consume this frame's input? A MOVE (Up/Down/Back) returns
            // `MenuAction::None`, so we CANNOT gate the gamepad path on `action == None` — the arrow keys
            // also map to the `Select*` actions the gamepad reads, so a single Down would fire twice
            // (keyboard move + gamepad "SelectDown"), skipping every other row.
            let mut kbd_acted = false;
            // Keyboard edge nav (rising key edges the engine resolved this frame).
            if armed {
                for &code in ctx.pressed.iter() {
                    let nav = match code {
                        KeyCode::ArrowUp | KeyCode::KeyW => Some(crate::menu::Nav::Up),
                        KeyCode::ArrowDown | KeyCode::KeyS => Some(crate::menu::Nav::Down),
                        KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space => Some(crate::menu::Nav::Select),
                        KeyCode::Escape | KeyCode::Backspace => Some(crate::menu::Nav::Back),
                        _ => None,
                    };
                    if let Some(nav) = nav {
                        action = m.nav(nav);
                        kbd_acted = true;
                        if !matches!(action, crate::menu::MenuAction::None) {
                            break;
                        }
                    }
                }
            }
            // Gamepad nav only if the keyboard didn't already provide input this frame.
            if !kbd_acted {
                let navs = [crate::menu::Nav::Up, crate::menu::Nav::Down, crate::menu::Nav::Select, crate::menu::Nav::Back];
                for i in 0..4 {
                    if armed && now[i] && !self.menu_gp_prev[i] {
                        action = m.nav(navs[i]);
                        if !matches!(action, crate::menu::MenuAction::None) {
                            break;
                        }
                    }
                }
            }
            let t = self.menu_open.elapsed().as_secs_f32();
            m.draw(ctx.scene, t);
            match ctx.scene.render_menu(t) {
                Ok(()) => {}
                Err(SurfaceError::Lost | SurfaceError::Outdated) => ctx.scene.resize(ctx.scene.size),
                Err(SurfaceError::Occluded) => {}
                Err(e) => println!("surface error: {e:?}"),
            }
            action
        };
        self.menu_gp_prev = now;

        match action {
            crate::menu::MenuAction::Boot(sel) => {
                self.apply_boot(sel);
                MenuOutcome::StartLoad
            }
            crate::menu::MenuAction::BootTestWorld => {
                self.test_world = true;
                self.apply_boot(None);
                MenuOutcome::StartLoad
            }
            crate::menu::MenuAction::Quit => MenuOutcome::Exit("QUIT chosen on the main menu"),
            crate::menu::MenuAction::None => MenuOutcome::Stay,
        }
    }

    fn spawn_loader(
        &self,
        progress: std::sync::Arc<LoadProgress>,
    ) -> std::sync::mpsc::Receiver<Result<WorldData, String>> {
        let (tx, rx) = std::sync::mpsc::channel();
        let wadpath = self.wadpath.clone();
        let (lc, lp, si, lpr) = (self.load_cells, self.load_placements, self.spawn_interior, self.load_props);
        let models = self.player_models.clone();
        let hero = self.hero_character.clone();
        std::thread::spawn(move || {
            let t0 = std::time::Instant::now();
            let r = load_world_data(&wadpath, lc, lp, si, lpr, &models, &hero, &progress);
            if r.is_ok() {
                println!("[load] done in {:.1}s", t0.elapsed().as_secs_f64());
            }
            let _ = tx.send(r);
        });
        rx
    }

    fn setup(&mut self, ctx: &mut mercs2_engine::app::Ctx, data: WorldData) {
        let WorldData { streaming, population_block, population, atmosphere, scene: scene_data } = data;
        println!(
            "[clock] the frame step 0x4C16E0 in [framerate] mode {}: one master update a frame on its sim dt; Sys time stamps read the tick counter [0xDCBAD4]",
            ctx.time.frame_rate.mode
        );
        // Marry the Lua host to the engine's live World (the one the renderer draws): now `Object.*` and
        // every spawn below land in the World that actually renders.
        self.script_host.borrow_mut().attach_world(ctx.world.clone());
        // The winch owners the Havok step keeps, read and written by the `Object.*Winch*` bindings.
        self.script_host.borrow_mut().attach_winches(self.runtime.havok_game.winches.clone());
        // The winch hooks' keys and render objects come from the game's guid map (`[[0x1176108]+0x10]`, `0x649CB0`).
        self.runtime.havok_game.guids = Some(self.guids.clone());
        let scene = &mut *ctx.scene;
        let scope = ctx.scope;
        // Re-apply the sun now that the boot branch IS known (see `config`): a new game starts outdoors
        // at the opening contract and must not inherit the interior's sunless setting.
        if let Some((intensity, ambient)) = atmosphere_for(self.spawn_interior) {
            scene.set_sun(intensity, ambient);
        }
        // `Mercs2.ini` ShaderLevel: the gate the exe's pixel-shader choice reads (`DAT_00dfc345`). Every device
        // the port runs on has the high-detail capability (`Device::high_shaders`).
        scene.set_shader_level_gate(mercs2_engine::options::shader_level_gate(&self.wadpath, true).unwrap_or_else(|e| panic!("[shader level] {e}")));
        // ---- Ambient population: the unit lists ----
        // The spawners that draw on them are entities of the `layers_static` block and register when its
        // layers load ([`StaticBlock::place`]).
        let mut population = population;
        let bundles = std::mem::take(&mut population.bundles);
        println!("[world] population: {} unit bundles", bundles.len());
        let pop_assets = mercs2_engine::asset::AssetSource::discover(&self.wadpath, &[]).unwrap_or_else(|e| panic!("[population] {e}"));
        self.population_assets = Some((pop_assets, bundles));
        println!("[stand-in] RtRoadIntersection (container 0x17BFE28, ctor 0x647040) is not ported: the region pass's tail 0x2460C77 walks an empty table");
        self.runtime.set_population_data(population);
        // The hero's spawn is the boot Lua flow's alone (`settle`): the master script picks the start
        // marker, `CreatePlayerCharacter` resolves it through `Pg.GetGuidByName` against the live world,
        // and a hub resume then moves the hero into the HQ interior with `MrxUtil._TeleportHero`.
        // `realize` reads where the flow left it.

        // The streaming world over the host's entity-key registry (K2 unification). It starts empty:
        // placed entities, their names, the landing pads and the lights arrive by the layers the boot
        // scripts request. `into_streaming_world` hands back the low-res per-tile terrain (the streamer
        // hides a tile when its hi-res terrainmesh wakes). In --interior the room sits above the SE
        // terrain peak and the exterior would occlude it, so that boot keeps the exterior out of the
        // scene: its world steps headless during the boot and is not kept.
        let interior_only = std::env::args().any(|a| a == "--interior");
        let (stream_terrain, stream) = streaming.into_streaming_world(self.guids.clone(), Some(ctx.world.clone()), self.runtime.havok_game.system_groups(), ctx.scope);
        let stream = Rc::new(RefCell::new(stream));
        self.script_host.borrow_mut().attach_stream(stream.clone());
        self.script_host.borrow_mut().attach_class_lists(self.runtime.havok_game.links.class_lists());
        stream.borrow_mut().attach_script_refs(self.script.script_refs_handle());
        self.runtime.gameplay.attach_stream(stream.clone());
        if !interior_only {
            scene.load_model(
                scope,
                stream_terrain.hash,
                &stream_terrain.verts,
                &stream_terrain.indices,
                &stream_terrain.draws,
                &stream_terrain.textures,
                &stream_terrain.skin,
            );
            ctx.world.borrow_mut().spawn((
                Transform::IDENTITY,
                ModelRef { model: stream_terrain.hash },
                AnimState::default(),
                SkinPalette { mats: scene.model_rest_palette(scope, stream_terrain.hash) },
            ));
        }
        // `--world-shot <seconds> <out.png>`, as many as given; `play+<seconds>` counts from play.
        let args: Vec<String> = std::env::args().collect();
        for (at, _) in args.iter().enumerate().filter(|(_, a)| *a == "--world-shot") {
            let when = args.get(at + 1).map(|s| match s.strip_prefix("play+") {
                Some(rest) => (true, rest.parse::<f32>().ok()),
                None => (false, s.parse::<f32>().ok()),
            });
            match (when, args.get(at + 2)) {
                (Some((from_play, Some(seconds))), Some(path)) => self.world_shots.push((from_play, seconds, std::path::PathBuf::from(path))),
                _ => panic!("--world-shot takes <seconds> or play+<seconds>, then <out.png>"),
            }
        }
        if self.offscreen.is_some() && self.world_shots.is_empty() {
            panic!("--offscreen draws nothing anyone sees: give it at least one --world-shot");
        }
        self.world_shots_armed = true;
        self.world_clock = std::time::Instant::now();
        // The movies the scripts play (the opening cinematic) come out of the install's `Movies`
        // folder, and none skips on a first run, as in the front end. Before the boot: with a player
        // attached a movie widget ends when its movie does, not at once.
        let movies_dir = mercs2_engine::shell::movies_dir(&self.wadpath).unwrap_or_else(|e| panic!("[movies] {e}"));
        let first_run = mercs2_engine::shell::first_run(&self.wadpath).unwrap_or_else(|e| panic!("[movies] {e}"));
        self.movies = Some(mercs2_engine::movie::MovieStage::new(movies_dir, self.script_host.borrow_mut().widgets(), first_run));
        // The look outside every region, loaded before the scripts run. The regions their
        // `ChangeLineRegionSetting` names are entities of the `layers_static` block and arrive with its layers.
        let mercs2_engine::atmosphere_regions::AtmosphereRegionData { regions, settings, global } = atmosphere;
        let outside = mercs2_engine::atmosphere_regions::AtmosphereRegionData { global, ..Default::default() };
        self.script_host.borrow().atmosphere_regions().borrow_mut().set_data(outside).unwrap_or_else(|e| panic!("[atmo] {e}"));
        self.static_block = Some(StaticBlock { spawners: population_block, regions, settings });
        // The scripts' boot starts here and `settle` carries it on, a round a frame.
        self.script_host.borrow_mut().set_boot_context(self.hero_character.clone());
        // The display the widgets are placed on is the configured one, from before any widget script.
        let display = mercs2_engine::ini::back_buffer(&self.wadpath).unwrap_or_else(|e| panic!("[display] {e}"));
        self.script_host.borrow_mut().set_display(display).unwrap_or_else(|e| panic!("[display] {e}"));
        let flow = mercs2_engine::script_host::BootFlow::start(&self.script, &self.script_host, &self.hero_character, &self.level);
        self.settling = Some(Settling::Boot {
            flow,
            scene: scene_data,
            stream,
            interior_only,
            frames: 0,
            idle_since: None,
        });
    }

    fn settle(&mut self, ctx: &mut mercs2_engine::app::Ctx) -> mercs2_engine::app::Settle {
        use mercs2_engine::app::Settle;
        self.script.drive_clock(ctx.time.main_ticks, ctx.time.real_ticks);
        self.world_shot(ctx);
        match self.settling.take() {
            None => Settle::Done,
            Some(Settling::Boot { mut flow, scene: scene_data, stream, interior_only, frames, mut idle_since }) => {
                let frames = frames + 1;
                // Between pumps the world performs the scripts' layer requests and, once the hero
                // exists, steps around it, so what the scripts wait on (the opening boat) activates.
                let settled = {
                    let (host, world) = (self.script_host.clone(), ctx.world.clone());
                    let scene = &mut *ctx.scene;
                    // One round is one frame, as in retail: the frame update `FUN_004C9740` steps the
                    // hibernation grid (`FUN_004F8460`) once and pumps the scripts once (`0x4C99A9`) with
                    // the frame's dt; `FUN_004C09C0` calls it once a tick whatever the state. The
                    // activation queue's stall breaker counts grid passes, so a pass per frame is what
                    // its limits are in.
                    let (guids, runtime, logged) = (self.guids.clone(), &mut self.runtime, &mut self.unported_listeners);
                    let static_block = &mut self.static_block;
                    let mut service = || {
                        let writes = mercs2_engine::locomotion::humans_take_row_writes(&world.borrow(), &mut guids.borrow_mut(), &mut runtime.havok_game, &mut runtime.havok);
                        let viewer = host.borrow().hero_position();
                        adopt_possessed(&host.borrow(), &stream);
                        let settled = {
                            let mut stream = stream.borrow_mut();
                            stream.link_tree_hears(&writes).unwrap_or_else(|e| panic!("[riding] {e}"));
                            match viewer {
                                Some(v) if !interior_only => stream.step(&mut *scene, &mut world.borrow_mut(), v),
                                Some(v) => stream.step_headless(v),
                                None => stream.apply_layer_ops(),
                            }
                            .unwrap_or_else(|e| panic!("[stream] {e}"));
                            if let Some(block) = static_block.take_if(|_| stream.static_block_loaded()) {
                                block.place(runtime, &host.borrow());
                            }
                            stream.settled()
                        };
                        // The rest of the completes this round's activations ran (and the scripts' in-call ones of the
                        // last pump), over the seat map the scripts left: their seat changes reach the riders' actors
                        // first, as after every Lua entry of the loop.
                        mercs2_engine::riding::drain_seat_changes(&host, &world, &guids, &mut runtime.havok_game, &mut runtime.havok)
                            .unwrap_or_else(|e| panic!("[riding] {e}"));
                        let ops = stream.borrow_mut().take_human_ops();
                        runtime.drain_human_ops(&host, &guids, &world, &stream, ops, logged);
                        mercs2_engine::script_host::drain_object_scripts(&self.script, &host, &stream, &world);
                        settled
                    };
                    let now = std::time::Instant::now();
                    let idle = flow.round(&self.script, &self.script_host, ctx.time.dt, &mut service);
                    // The frame's link-tree pass `FUN_004FCD20` (`0x4C9A10`), which `FUN_004C9740` runs after
                    // the grid step (`0x4C998F`) and the scripts' pump (`0x4C99A9`): the roots the frame
                    // posted, the scripts' SetTransforms among them, have their children placed in it.
                    {
                        let writes = mercs2_engine::locomotion::humans_take_row_writes(&world.borrow(), &mut guids.borrow_mut(), &mut self.runtime.havok_game, &mut self.runtime.havok);
                        let mut stream = stream.borrow_mut();
                        stream.link_tree_hears(&writes).unwrap_or_else(|e| panic!("[riding] {e}"));
                        stream.link_pass(&mut world.borrow_mut()).unwrap_or_else(|e| panic!("[riding] {e}"));
                    }
                    // The scripts dismiss the loading screen when the load is over
                    // (`Gui.OnGlobalExit` in `MrxState._GlobalExit`, `mrxstate.lua:121`); what
                    // they do next is play.
                    if self.script_host.borrow().loading_screen() == Some(false) {
                        true
                    } else {
                        // A movie the scripts wait on (the opening cinematic) is something to do.
                        let idle = idle && !self.movies.as_ref().is_some_and(|m| m.any_open());
                        match (idle, idle_since) {
                            (false, _) => idle_since = None,
                            (true, None) => idle_since = Some(now),
                            (true, Some(t)) if now - t > BOOT_STALL => panic!(
                                "the boot has had nothing to do for {} s and the scripts have not dismissed the loading \
                                 screen (`Gui.OnGlobalExit`, mrxstate.lua:121): `MrxState` never reached its global exit. \
                                 The world is settled (no activation queued, no asset-thread job outstanding, no state \
                                 request, no script output): the scripts wait on an event that no longer comes",
                                BOOT_STALL.as_secs()
                            ),
                            (true, Some(_)) => {}
                        }
                        false
                    }
                };
                // The atmosphere regions are tested during the load as in play, in the immediate mode
                // the scripts turn on for it, so play starts in the look of where the hero is. INFERRED:
                // the capture of a New Game's first mission has the blend to `night` starting from
                // the island's own `default`, fully applied, not from the look outside every region.
                {
                    let host = self.script_host.borrow();
                    if let Some(p) = host.hero_position() {
                        host.atmosphere_regions().borrow_mut().tick([p[0], p[2]], ctx.time.dt);
                    }
                }
                if !settled {
                    self.settling = Some(Settling::Boot { flow, scene: scene_data, stream, interior_only, frames, idle_since });
                    // A movie the scripts play during the load (the opening cinematic) is the frame.
                    let layers = self.movie_frame(ctx, false);
                    if layers.is_empty() {
                        return Settle::Loading;
                    }
                    match ctx.scene.render_front_end(&layers) {
                        Ok(()) => {}
                        Err(SurfaceError::Lost | SurfaceError::Outdated) => ctx.scene.resize(ctx.scene.size),
                        Err(SurfaceError::Occluded) => {}
                        Err(e) => println!("surface error: {e:?}"),
                    }
                    return Settle::Drawn;
                }
                flow.finish();
                println!("[world] boot flow: {frames} frames");
                // The realization is a frame's work by itself: the pre-warm starts next frame.
                let fx = self.realize(ctx, scene_data, stream, interior_only);
                self.settling = Some(Settling::Prewarm { fx, steps: 0, frames: 0 });
                Settle::Loading
            }
            Some(Settling::Prewarm { fx, mut steps, frames }) => {
                let frames = frames + 1;
                // Streaming PRE-WARM: step the streamer at the hero's spawn BEFORE the loading bar
                // clears until the hibernation grid has settled and no activation is pending, so the
                // surroundings are awake and the hero has streamed collision under them the instant
                // control starts. Exterior boots only (`self.stream` is `None` for the interior boot).
                // One grid pass a frame, as retail's frame update `FUN_004C9740` calls the grid `FUN_004F8460`
                // once: the activation queue's stall breaker counts passes (`0x4F8CF8` / `0x4F8D2E`), so more
                // passes a frame would drop a blocked entity sooner than retail does (steps == frames below).
                if let Some(stream) = &self.stream {
                    adopt_possessed(&self.script_host.borrow(), stream);
                    let viewer = self.player.pos.to_array();
                    let settled = {
                        let ops = {
                            let mut sw = stream.borrow_mut();
                            sw.step(&mut *ctx.scene, &mut ctx.world.borrow_mut(), viewer).unwrap_or_else(|e| panic!("[stream] {e}"));
                            // The link-tree pass after the grid step, as each frame `FUN_004C9740` runs it
                            // (`0x4C998F`, then `0x4C9A10`): the roots the step's activations posted are solved.
                            sw.link_pass(&mut ctx.world.borrow_mut()).unwrap_or_else(|e| panic!("[riding] {e}"));
                            // Each pre-warm step's Havok deltas go to the add queue, which the enqueue
                            // flushes when it is full and the first physics step otherwise; a unit that
                            // wakes and hibernates before its flush has its pending add cancelled.
                            self.runtime.apply_havok_ops(sw.take_havok_ops()).unwrap_or_else(|e| panic!("[havok] {e}"));
                            sw.take_human_ops()
                        };
                        // The rest of the completes the step's activations ran.
                        self.runtime.drain_human_ops(&self.script_host, &self.guids, ctx.world, stream, ops, &mut self.unported_listeners);
                        mercs2_engine::script_host::drain_object_scripts(&self.script, &self.script_host, stream, ctx.world);
                        steps += 1;
                        stream.borrow().settled()
                    };
                    if !settled {
                        self.settling = Some(Settling::Prewarm { fx, steps, frames });
                        return Settle::Loading;
                    }
                    println!("[world] streaming pre-warm: {} entities awake around spawn after {steps} steps over {frames} frames", stream.borrow().stats().awake);
                }
                self.begin_play(ctx, fx);
                Settle::Done
            }
        }
    }

    fn update(&mut self, ctx: &mut mercs2_engine::app::Ctx) -> mercs2_engine::app::Camera {
        // Retail's pause is the Start action (pad 23, Escape on the keyboard): the pump's start check asks for the
        // `pause` state, whose enter stops the game's time ([`mercs2_engine::script_host::service_play_states`]).
        // While the pause or the pda state holds it, the frame step hands the world a dt of 0 (`0x4F5530`): the
        // frame reads the input and the menus run, and the world, the hero and the camera stand.
        if self.play_clock.is_some() && self.offscreen.as_ref().is_some_and(|o| !o.play_frame_times.is_empty()) {
            self.play_frames += 1;
            self.play_scripted += f64::from(ctx.time.real_dt);
        }
        // An offscreen run's frame clock, a line a play frame: the measured time the step read, the sim dt, the frame
        // dt, the master update's milliseconds and the tick counter.
        if self.offscreen.is_some() {
            let t = ctx.time;
            println!("[frame] {} real {:.7} sim {:.7} frame {:.7} ms {} ticks {}", t.tick, t.real_dt, t.dt, t.frame_dt, t.ms, t.main_ticks);
        }
        if let Some(camera) = self.last_camera.filter(|_| ctx.time.zero_dt) {
            self.paused_frame(ctx);
            return camera;
        }
        let camera = self.frame_update(ctx);
        self.last_camera = Some(camera);
        camera
    }

    fn master_update(&mut self, ctx: &mut mercs2_engine::app::Ctx) {
        // A frame whose step paused it (`[0x1175D2B]`) runs its master update in `paused_frame`.
        self.script.drive_clock(ctx.time.main_ticks, ctx.time.real_ticks);
        if !ctx.time.zero_dt {
            self.fixed_step(ctx);
        }
    }

    fn render_prep(&mut self, ctx: &mut mercs2_engine::app::Ctx) {
        self.prepare_render(ctx);
        self.round_series(ctx);
    }

    /// The engine's loading screen is up while the scripts have asked for the `loading` state and
    /// not yet called `Gui.OnGlobalExit` (`GameScriptHost::loading_screen`).
    fn loading_screen(&self) -> bool {
        self.script_host.borrow().loading_screen() == Some(true)
    }

    fn draw_loading(&mut self, ctx: &mut mercs2_engine::app::Ctx) -> bool {
        self.loading_frame(ctx);
        true
    }
}

impl Mercs2Game {
    /// Seconds since play began: a `--play-frame-times` run's own clock, the frame times stepped since; else the wall's.
    fn since_play(&self) -> Option<f32> {
        let play = self.play_clock?;
        Some(match self.offscreen.as_ref().is_some_and(|o| !o.play_frame_times.is_empty()) {
            true => self.play_scripted as f32,
            false => play.elapsed().as_secs_f32(),
        })
    }

    /// The `[world] shot view` line of a `--world-shot`: the eye and view direction of the frame, its
    /// near and fov, the chase camera's pitch, and under the eye the waterline (`FUN_00480440` flag 1
    /// at y = −1000, the surface height with the wave records) and the watermap cell the water mesh
    /// draws there (its Layer-0 height and wet byte).
    /// `[civ-palette]` (ws-anim14): one line per civilian, the largest difference, over every matrix element, between its
    /// `SkinPalette` and its model's rest palette.
    fn print_civ_palettes(&self, ctx: &mercs2_engine::app::Ctx) {
        let world = ctx.world.borrow();
        for (controller, palette, model) in world.query::<(&mercs2_engine::spawn::HumanAnimationControllerNEW, &mercs2_core::SkinPalette, &mercs2_core::ModelRef)>().iter() {
            if !controller.civ {
                continue;
            }
            let rest = ctx.scene.model_rest_palette(ctx.scope, model.model);
            let worst = palette
                .mats
                .iter()
                .zip(&rest)
                .flat_map(|(a, b)| (0..4).flat_map(move |r| (0..4).map(move |c| (a[r][c] - b[r][c]).abs())))
                .fold(0f32, f32::max);
            println!("[civ-palette] civilian 0x{:08X} model 0x{:08X}: max |palette - rest| {worst:.6}", controller.guid, model.model);
        }
    }

    /// The `[hold]` line of a run with a `--hold`, for the frame last drawn: the hero's aim bits and action, the parts of its
    /// controller Update the port does not run, its right hand's attach bone (`bone_attach_rhand`, the instance records'
    /// hardpoint in the world), and its primary weapon's position with the distance between the two.
    fn print_hold_trace(&self, ctx: &mercs2_engine::app::Ctx) {
        let (Some(run), Some(play), Some(hero), Some(stream)) = (&self.offscreen, self.since_play(), self.player.entity, self.script_host.borrow().stream()) else { return };
        if run.holds.is_empty() {
            return;
        }
        let world = ctx.world.borrow();
        let Some(key) = self.guids.borrow().key_of(hero) else { return };
        let aim = world.get::<&mercs2_core::RtHuman>(hero).map_or(0, |rt| rt.flags_3c & 3);
        let action = world.get::<&mercs2_core::HumanState>(hero).map_or(0, |h| h.action);
        let posture = world.get::<&mercs2_core::HumanState>(hero).map_or(0, |h| h.stance);
        // As the link solve places what the hand holds: the hardpoint in the model, then the hero's SceneObject row.
        let row = self.guids.borrow().scene(key).map(|r| (Vec3::from_array(r.pos), mercs2_core::glam::Quat::from_array(r.quat)));
        let hand = stream
            .borrow_mut()
            .instance_hardpoint(mercs2_engine::game_world::HardpointLookup::LinkSolve, key, mercs2_formats::hash::pandemic_hash_m2("bone_attach_rhand"))
            .unwrap_or_else(|e| panic!("[hold] {e}"))
            .zip(row)
            .map(|(m, (pos, quat))| pos + quat * Vec3::new(m[12], m[13], m[14]));
        let weapon = mercs2_engine::combat::inventory::primary_weapon(&world, hero).and_then(|w| world.get::<&mercs2_core::Transform>(w).ok().map(|t| t.translation));
        let apart = hand.zip(weapon).map(|(h, w)| (h - w).length());
        println!(
            "[hold] t {:.3} held {:?} aim {aim} stance 0x{posture:08X} action 0x{action:08X} hand {hand:.3?} weapon {weapon:.3?} apart {apart:.4?} unported {:08X?}",
            play,
            run.held_at(play),
            self.hero_unported,
        );
    }

    /// A run with a `--hold` prints, on every play frame after the frame's steps and before its draw, the eye the frame
    /// draws from, the pose of the vehicle the hero sits in as the draw will take it, the master updates the frame ran
    /// and the frame's own time: the camera-to-vehicle distance per frame.
    fn print_camera_trace(&mut self, ctx: &mercs2_engine::app::Ctx) {
        let steps = ctx.time.tick - std::mem::replace(&mut self.camera_trace_tick, ctx.time.tick);
        let (Some(run), Some(play), Some((view, ..))) = (&self.offscreen, self.since_play(), self.shot_view) else { return };
        if run.holds.is_empty() {
            return;
        }
        // Seated: the vehicle's pose; on foot: the hero's own, so the same line follows the camera through the change.
        let seat = self.script_host.borrow().hero_seat().and_then(|(vehicle, _)| u32::try_from(vehicle).ok());
        let Some(entity) = seat.and_then(|vehicle| self.guids.borrow().entity_of(vehicle)).or(self.player.entity) else { return };
        let Ok((car, fwd)) = ctx.world.borrow().get::<&mercs2_core::Transform>(entity).map(|t| (t.translation, t.rotation * Vec3::Z)) else { return };
        let eye = view.inverse().w_axis.truncate();
        // The camera's offset from the car in the car's own axes (right, up, forward): where it hangs in a turn.
        let off = eye - car;
        let (right, up) = (Vec3::Y.cross(fwd).normalize_or_zero(), Vec3::Y);
        println!(
            "[camera] t {:.4} dt {:.4} steps {steps} eye {:.4} {:.4} {:.4} car {:.4} {:.4} {:.4} car_fwd {:.4} {:.4} {:.4} local {:.4} {:.4} {:.4} dist {:.4}",
            play,
            ctx.dt,
            eye.x,
            eye.y,
            eye.z,
            car.x,
            car.y,
            car.z,
            fwd.x,
            fwd.y,
            fwd.z,
            off.dot(right),
            off.dot(up),
            off.dot(fwd),
            off.length()
        );
        // The car the hero drives: its gearbox block as the frame left it (`[gearbox]`), and its body's velocity. The
        // wheel rpm is the engine rpm over the gear's ratio and the primary ratio (`0x44FE20`'s e = primary × ratio × rpm).
        if let Some((car_actor, body)) = seat.and_then(|vehicle| self.runtime.havok_game.car(vehicle)).and_then(|c| Some((c.actor.as_ref()?, *c.bodies.first()?))) {
            let g = &car_actor.gearbox;
            let ratio = usize::try_from(g.gear).ok().and_then(|i| g.ratios.get(i).copied()).unwrap_or(f32::NAN);
            let v = self.runtime.havok.motion(body).linear_velocity();
            println!(
                "[gearbox] t {:.4} gear {} rpm {:.2} wheel_rpm {:.3} net {:.3} throttle {:.3} brake {:.3} handbrake {:.3} clutch {:.4} up {:.1} down {:.1} speed_kmh {:.3} vel {:.4} {:.4} {:.4} fwd_speed {:.4}",
                play,
                g.gear,
                g.rpm,
                g.rpm / (g.primary * ratio),
                g.drive,
                car_actor.throttle,
                car_actor.brake,
                car_actor.handbrake,
                g.clutch,
                g.upshift_rpm,
                g.downshift_rpm,
                car_actor.speed_kmh,
                v.x,
                v.y,
                v.z,
                v.dot(fwd)
            );
        }
    }

    fn print_shot_view(&self) {
        let Some((view, near, fov)) = self.shot_view else {
            println!("[world] shot view: no camera built yet");
            return;
        };
        let inv = view.inverse();
        let eye = inv.w_axis.truncate();
        let fwd = inv.z_axis.truncate();
        let fov = fov.map_or("none (tool camera)".to_string(), |f| format!("{f:.6}"));
        let (hit, surface) = self.runtime.water.waterline().query_full([eye.x, -1000.0, eye.z]);
        let cell = self.watermap.as_ref().map(|wm| {
            let (ix, iz) = wm.cell_at(eye.x, eye.z);
            let i = iz * wm.width() + ix;
            (ix, iz, wm.heights()[i], wm.wet()[i])
        });
        println!(
            "[world] shot view: eye ({:.3}, {:.3}, {:.3}) forward ({:.4}, {:.4}, {:.4}) near {near:.4} fov {fov} chase pitch {:.4}; \
             waterline under eye: {} {:?}; eye − waterline {}; watermap cell under eye {:?}",
            eye.x, eye.y, eye.z, fwd.x, fwd.y, fwd.z, self.tp_pitch,
            if hit { "water" } else { "no water" },
            surface,
            surface.map_or("—".to_string(), |h| format!("{:.3} m", eye.y - h)),
            cell,
        );
        let live = self.runtime.decal.pool.iter_live();
        let (marks, triangles) = live.fold((0usize, 0usize), |(m, t), d| d.mark.as_ref().map_or((m, t), |k| (m + 1, t + k.tris.len())));
        println!("[world] shot decals: {} live, {marks} of them marks of the model's triangles ({triangles} triangles)", self.runtime.decal.pool.live_count());
        println!("[world] shot puffs: {} effects started, {} alive", self.puffs_started, self.live_puffs.len());
    }

    /// `--round-series`: once its time has come, the frame about to be drawn is asked for when a round is in flight in it,
    /// and every frame after that until the series is complete, with a line per round (its record, what is drawn of it).
    /// The folder `-` takes the lines without the pictures, at the run's own frame rate.
    fn round_series(&mut self, ctx: &mut mercs2_engine::app::Ctx) {
        let Some(since_play) = self.since_play() else { return };
        let Some(series) = self.offscreen.as_mut().and_then(|o| o.rounds.as_mut()) else { return };
        if since_play < series.from || series.asked >= series.count || self.world_shot_pending.is_some() {
            return;
        }
        let stream = self.script_host.borrow().stream();
        let lines = self.runtime.gameplay.round_lines(&ctx.world.borrow(), stream.as_ref().map(|s| s.borrow()).as_deref());
        if series.asked == 0 && lines.is_empty() {
            return;
        }
        let path = series.folder.join(format!("{:03}.png", series.asked));
        for line in &lines {
            println!("[round] frame {} {line}", series.asked);
        }
        series.asked += 1;
        if series.folder.as_os_str() == "-" {
            return;
        }
        ctx.scene.request_capture().unwrap_or_else(|e| panic!("--round-series {}: {e}", path.display()));
        self.world_shot_pending = Some(path);
    }

    /// `--world-shot`: write the frame asked for last time, once it has been presented, and ask the
    /// scene for the next one that is due. Called at the top of every frame from `setup` on.
    fn world_shot(&mut self, ctx: &mut mercs2_engine::app::Ctx) {
        if self.world_shot_pending.is_some() {
            let Some(frame) = ctx.scene.take_capture() else { return };
            let path = self.world_shot_pending.take().expect("checked above");
            let frame = frame.unwrap_or_else(|e| panic!("--world-shot {}: {e}", path.display()));
            let file = std::fs::File::create(&path).unwrap_or_else(|e| panic!("--world-shot {}: {e}", path.display()));
            let mut enc = png::Encoder::new(std::io::BufWriter::new(file), frame.width, frame.height);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header()
                .and_then(|mut w| w.write_image_data(&frame.rgba))
                .unwrap_or_else(|e| panic!("--world-shot {}: {e}", path.display()));
            println!("[world] --world-shot: wrote {}", path.display());
            self.print_shot_view();
            let held = self.stream.as_ref().map(|s| s.borrow().held_counts()).unwrap_or_default();
            println!("[world] held: {} entities, {} effects of shots and kills, [lights, ribbons, drawn, rounds, model references] {held:?}", ctx.world.borrow().len(), self.live_spawned.len());
            self.print_civ_palettes(ctx);
        }
        let (since_setup, since_play) = (self.world_clock.elapsed().as_secs_f32(), self.since_play());
        let due = self.world_shots.iter().position(|(from_play, at, _)| match from_play {
            false => since_setup >= *at,
            true => since_play.is_some_and(|t| t >= *at),
        });
        if let Some(index) = due {
            let (_, _, path) = self.world_shots.remove(index);
            ctx.scene.request_capture().unwrap_or_else(|e| panic!("--world-shot {}: {e}", path.display()));
            self.world_shot_pending = Some(path);
        }
    }

    /// Advance the scripts' movie widgets by this frame and prepare the ones that show: the layers to
    /// draw, back to front, empty when no movie shows. A held skip button skips the movie, as the
    /// engine does every frame whatever the scripts are doing (`FUN_004C9740`: buttons 1, `0x14` and 6;
    /// 1 and 6 are the two the front end's pad map binds, `shell_frame`).
    ///
    /// `over_play`: the frame is a play frame, and the engine's loading screen, while it is still
    /// fading out, goes over everything else.
    fn movie_frame(&mut self, ctx: &mut mercs2_engine::app::Ctx, over_play: bool) -> Vec<mercs2_engine::scene::FrontLayer> {
        use mercs2_engine::input::Action;
        use mercs2_engine::scene::FrontLayer;
        let Some(movies) = self.movies.as_mut() else { return Vec::new() };
        let screen = [ctx.scene.size.width as f32, ctx.scene.size.height as f32];
        {
            let mut host = self.script_host.borrow_mut();
            if ctx.input.held(Action::SelectUp) || ctx.input.held(Action::Jump) {
                movies.skip(host.widgets());
            }
            host.set_display([screen[0] as u32, screen[1] as u32]).unwrap_or_else(|e| panic!("[display] {e}"));
            movies.advance(host.widgets()).unwrap_or_else(|e| panic!("[movies] {e}"));
        }
        // The scripts' Flash widgets (the round map, ...) step and draw where their widgets are.
        let play = match over_play {
            true => Self::play_flash_frame(&mut self.play_flash, &mut self.play_flash_tried, &self.wadpath, &self.script_host, &self.script, ctx.dt, screen),
            false => Vec::new(),
        };
        if over_play {
            if !self.play_options && self.play_flash.is_some() {
                if let Err(e) = self.attach_play_options(ctx) {
                    println!("[options] the pause's option pages have no record: {e}");
                    self.play_options = true;
                }
            }
            let effects = self.script_host.borrow_mut().take_display_effects();
            if let Err(e) = self.apply_option_effects(ctx, effects) {
                println!("[options] {e}");
            }
        }
        let Some(movies) = self.movies.as_mut() else { return Vec::new() };
        let host = self.script_host.borrow();
        let mut draws = movies.draws(host.widgets_ref());
        draws.sort_by_key(|(z, _)| *z);
        let draws: Vec<mercs2_engine::movie::MovieDraw> = draws.into_iter().map(|(_, d)| d).collect();
        let flash = play;
        let mut none = mercs2_engine::gfx_pass::NoImages;
        let images: &mut dyn mercs2_engine::gfx_pass::GfxImages = match (self.play_flash.as_mut(), flash.is_empty()) {
            (Some(stage), false) => stage.images(),
            _ => &mut none,
        };
        let mut loading_draw = Vec::new();
        let mut loading_images: Option<&mut mercs2_engine::gfx_pass::WadImages> = None;
        if let Some((stage, loading)) = self.loading_flash.as_mut().filter(|_| over_play) {
            loading_draw.push(loading.draw().unwrap_or_else(|e| panic!("[loading screen] {e}")));
            loading_images = Some(stage.images());
        }
        // The widget tree's Image and Sprite quads draw over the movies and under the Flash layers, once
        // play has begun (`0x00619760`; the load's frames are the movies').
        let quads = match over_play {
            true => {
                let viewports = host.widgets_ref().viewports().map_or(0, |t| t.slots.len() as i32);
                let assets = match self.widget_assets.as_mut() {
                    Some(a) => a,
                    None => self.widget_assets.insert(
                        mercs2_engine::asset::AssetSource::discover(&self.wadpath, &[]).unwrap_or_else(|e| panic!("[widgets] {e}")),
                    ),
                };
                let mut fonts = mercs2_engine::widget_pass::AssetFonts(assets, &mut self.widget_fonts);
                mercs2_engine::widget_pass::quads(host.widgets_ref(), viewports, &mut fonts).unwrap_or_else(|e| panic!("[widgets] {e}"))
            }
            false => Vec::new(),
        };
        if draws.is_empty() && flash.is_empty() && loading_draw.is_empty() && quads.is_empty() {
            return Vec::new();
        }
        ctx.scene.prepare_front_end(&flash, images, &draws).unwrap_or_else(|e| panic!("[movies] {e}"));
        if let Some(images) = loading_images {
            if let Err(e) = ctx.scene.prepare_more_flash(&loading_draw, images) {
                println!("[loading screen] its fade is not drawn this frame: {e}");
                loading_draw.clear();
            }
        }
        if !quads.is_empty() {
            let assets = self.widget_assets.as_mut().expect("the quads were laid out over these assets");
            ctx.scene
                .prepare_widgets(&quads, &mut mercs2_engine::widget_pass::AssetImages(assets))
                .unwrap_or_else(|e| panic!("[widgets] {e}"));
        }
        (0..draws.len())
            .map(FrontLayer::Movie)
            .chain((0..quads.len()).filter(|i| !quads[*i].over_flash).map(FrontLayer::Widgets))
            .chain((0..flash.len() + loading_draw.len()).map(FrontLayer::Flash))
            .chain((0..quads.len()).filter(|i| quads[*i].over_flash).map(FrontLayer::Widgets))
            .collect()
    }

    /// Make the in-play Flash stage once, over the archives the level has mounted (its patch holds the
    /// level's movies). It is made by the loading screen's first frame, so no frame of play pays for it.
    fn open_play_flash(stage: &mut Option<mercs2_engine::flash::FlashStage>, tried: &mut bool, wadpath: &str) {
        if stage.is_some() || *tried {
            return;
        }
        *tried = true;
        let wads = mercs2_engine::asset::play_stack_paths(wadpath);
        let opened = std::time::Instant::now();
        match mercs2_engine::flash::FlashStage::open_play(&wads, "english") {
            Ok(s) => {
                println!("[flash] the in-play Flash stage opened over {} archives in {} ms", wads.len(), opened.elapsed().as_millis());
                *stage = Some(s);
            }
            Err(e) => println!("[flash] the in-play Flash stage did not open: {e}"),
        }
    }

    /// Serve the scripts' Flash widgets (`SetSwfFile`, `Invoke`, ...) and step their movies, as the widget
    /// update does each frame, and lay each shown movie over its widget's rect. The stage mounts the
    /// level's own stack (`play_stack_paths`). A movie that fails is logged and left out of that frame.
    fn play_flash_frame(
        stage: &mut Option<mercs2_engine::flash::FlashStage>,
        tried: &mut bool,
        wadpath: &str,
        host: &std::rc::Rc<std::cell::RefCell<mercs2_engine::script_host::GameScriptHost>>,
        script: &std::rc::Rc<mercs2_engine::script::ScriptHost>,
        dt: f32,
        screen: [f32; 2],
    ) -> Vec<mercs2_engine::flash::FlashDraw> {
        Self::open_play_flash(stage, tried, wadpath);
        let Some(stage) = stage.as_mut() else { return Vec::new() };
        let started = std::time::Instant::now();
        if let Err(e) = stage.advance(host, script, dt, mercs2_engine::flash::Pointer::default()) {
            println!("[flash] {e}");
        }
        if let Err(e) = stage.answer_play_commands(host) {
            println!("[flash] {e}");
        }
        let advanced = started.elapsed();
        let host = host.borrow();
        let tree = host.widgets_ref();
        let viewports = tree.viewports().map_or(0, |t| t.slots.len() as i32);
        let draws = stage.draws_in_play(tree, viewports, screen).unwrap_or_else(|e| {
            println!("[flash] {e}");
            Vec::new()
        });
        let total = started.elapsed();
        if total.as_millis() > 50 {
            println!("[flash] slow frame: advance {} ms, draw {} ms, {} movies", advanced.as_millis(), (total - advanced).as_millis(), draws.len());
        }
        draws
    }

    /// The engine's loading screen as retail has it ([`mercs2_engine::flash::LoadingScreen`]), made
    /// when a loading frame first asks for it: step it, draw it and present the frame.
    fn loading_frame(&mut self, ctx: &mut mercs2_engine::app::Ctx) {
        if self.loading_flash.is_none() {
            let wads = mercs2_engine::shell::loading_wads(&self.wadpath).unwrap_or_else(|e| panic!("[loading screen] {e}"));
            let mut stage = mercs2_engine::flash::FlashStage::open(&wads, "english").unwrap_or_else(|e| panic!("[loading screen] {e}"));
            let loading = stage.loading_screen().unwrap_or_else(|e| panic!("[loading screen] {e}"));
            self.loading_flash = Some((stage, loading));
        }
        let (stage, loading) = self.loading_flash.as_mut().expect("made above");
        loading.advance(ctx.dt).unwrap_or_else(|e| panic!("[loading screen] {e}"));
        let draw = loading.draw().unwrap_or_else(|e| panic!("[loading screen] {e}"));
        ctx.scene.prepare_front_end(&[draw], stage.images(), &[]).unwrap_or_else(|e| panic!("[loading screen] {e}"));
        match ctx.scene.render_front_end(&[mercs2_engine::scene::FrontLayer::Flash(0)]) {
            Ok(()) => {}
            Err(SurfaceError::Lost | SurfaceError::Outdated) => ctx.scene.resize(ctx.scene.size),
            Err(SurfaceError::Occluded) => {}
            Err(e) => println!("surface error: {e:?}"),
        }
        // After the loading screen's own frame is on screen: the stage the HUD movies play on.
        Self::open_play_flash(&mut self.play_flash, &mut self.play_flash_tried, &self.wadpath);
    }

    /// Give the fleet the low-res terrain's surface to drive on.
    fn low_res_ground(&mut self) {
        if let Some(hm) = self.hmap.as_ref() {
            let phm = hm.to_physics_heightmap();
            println!("[world] terrain heightmap -> fleet physics ({}x{} grid)", phm.width, phm.depth);
            self.runtime.set_heightmap(Some(phm));
        }
    }

    /// Realize the scene data around where the scripts' boot left the hero: the static geometry, the
    /// hero and its weapon, the population's models and the water. Answers the
    /// effects, which start when play begins ([`Self::begin_play`]).
    fn realize(&mut self, ctx: &mut mercs2_engine::app::Ctx, mut data: SceneData, stream: Rc<RefCell<StreamingWorld>>, interior_only: bool) -> SceneFx {
        const IDENTITY: [[f32; 4]; 4] = GAME_IDENTITY;
        let scene = &mut *ctx.scene;
        let scope = ctx.scope;
        let fx = SceneFx {
            glow_cards: std::mem::take(&mut data.glow_cards),
            fx_atlas: data.fx_atlas.take(),
            effects: std::mem::take(&mut data.effects),
            particle_fx: std::mem::take(&mut data.particle_fx),
        };
        {
            // The game's own answer, unconditionally: where the boot left the hero — spawned at its
            // start marker, then wherever the scripts moved it (the HQ's `_TeleportHero` into the
            // interior), or the vehicle they seated it in (a New Game's opening boat).
            let host = self.script_host.borrow();
            let p = host.hero_position().unwrap_or_else(|| {
                panic!("the boot settled without placing the hero: CreatePlayerCharacter never reached Pg.Spawn")
            });
            self.player.pos = Vec3::new(p[0], p[1], p[2]);
            match host.hero_seat() {
                Some((vehicle, seat)) => println!(
                    "[world] hero after the boot: ({:.1}, {:.1}, {:.1}), seated {seat:?} in {vehicle:#x}",
                    p[0], p[1], p[2]
                ),
                None => println!("[world] hero after the boot: ({:.1}, {:.1}, {:.1})", p[0], p[1], p[2]),
            }
        }

        if interior_only {
            // Not kept, so the lights of the layers it loaded are presented once here.
            stream.borrow().present_lights(scene);
        } else {
            self.stream = Some(stream);
        }

        // Placement-marker DEBUG glyphs (`--markers`).
        if let (Some(pm), true) = (data.placements, std::env::args().any(|a| a == "--markers")) {
            scene.load_model(scope, pm.hash, &pm.verts, &pm.indices, &pm.draws, &pm.textures, &pm.skin);
            ctx.world.borrow_mut().spawn((
                Transform::IDENTITY,
                ModelRef { model: pm.hash },
                AnimState::default(),
                SkinPalette { mats: scene.model_rest_palette(scope, pm.hash) },
            ));
        }

        // PMC-subset real geometry (`--placements`).
        for (m, pos, yaw) in data.pmc_models {
            scene.load_model(scope, m.hash, &m.verts, &m.indices, &m.draws, &m.textures, &m.skin);
            let mut t = Transform::from_translation(Vec3::new(pos[0], pos[1], pos[2]));
            t.rotation = Quat::from_rotation_y(yaw);
            ctx.world.borrow_mut().spawn((t, ModelRef { model: m.hash }, AnimState::default(), SkinPalette { mats: scene.model_rest_palette(scope, m.hash) }));
        }

        // Hi-res c3 cell geometry (`--cells`) — collect world-space triangles for collision.
        for (m, off) in data.cells {
            scene.load_model(scope, m.hash, &m.verts, &m.indices, &m.draws, &m.textures, &m.skin);
            let tr = Vec3::new(off[0], off[1], off[2]);
            self.collision_tris.extend(mercs2_engine::worldutil::mesh_collision_tris(
                &m.verts, &m.indices, off, [0.0, 0.0, 0.0, 1.0],
            ));
            ctx.world.borrow_mut().spawn((
                Transform::from_translation(tr),
                ModelRef { model: m.hash },
                AnimState::default(),
                SkinPalette { mats: scene.model_rest_palette(scope, m.hash) },
            ));
        }

        // ModelName props — each non-water instance blocks → collision.
        let mut prop_meshes = 0usize;
        let mut prop_instances = 0usize;
        let mut prop_destructibles = 0usize;
        for (hash, m, instances) in data.props {
            scene.load_model(scope, hash, &m.verts, &m.indices, &m.draws, &m.textures, &m.skin);
            prop_meshes += 1;
            // Destruction: hand this model's state machine + HIER to the store, then give every
            // instance of a machine-bearing model the components that drive it. A prop WITHOUT a
            // machine is simply indestructible and gets neither — that is the engine's own
            // distinction, not a budget decision, and it keeps `Health` off every fence and bollard.
            self.runtime
                .gameplay
                .destruction_store_mut()
                .insert(hash, m.machine.clone(), m.hier.clone());
            let destructible = m.machine.is_some();
            if destructible {
                prop_destructibles += 1;
            }
            let rest = scene.model_rest_palette(scope, hash);
            for (pos, quat) in instances {
                let tr = Vec3::new(pos[0], pos[1], pos[2]);
                let q = Quat::from_xyzw(quat[0], quat[1], quat[2], quat[3]);
                self.collision_tris.extend(mercs2_engine::worldutil::mesh_collision_tris(
                    &m.verts, &m.indices, pos, quat,
                ));
                let mut t = Transform::from_translation(tr);
                t.rotation = q;
                let e = ctx.world.borrow_mut().spawn((t, ModelRef { model: hash }, AnimState::default(), SkinPalette { mats: rest.clone() }));
                if destructible {
                    // `Health` is the destruction system's INPUT; `Destructible` is where the machine
                    // keeps its position and the node-enable table the draw gate reads.
                    let _ = ctx.world.borrow_mut().insert(
                        e,
                        (
                            mercs2_core::Health::new(DEFAULT_PROP_HEALTH),
                            mercs2_core::Destructible::default(),
                        ),
                    );
                }
                prop_instances += 1;
            }
        }
        if prop_meshes > 0 {
            println!(
                "[world] props spawned: {prop_meshes} distinct meshes, {prop_instances} instances                  ({prop_destructibles} destructible)"
            );
        }

        // Player avatar.
        self.human_anim = Some(data.anim);
        self.hero_identity = Some(data.hero_identity);
        // `HumanPhysics::Activate`: the hero's speeds, jump and capsule from its template.
        self.player.activate(data.player_physics);
        self.time_for_aim_state = data.player_controller.time_for_aim_state;
        if let Some(p) = data.player {
            let loco = data.player_clips;
            self.player.clips = Some(loco);
            self.player.swim_clip = data.player_swim_clip.unwrap_or(0);
            // The walk and run clips' root stride speeds: which clip plays, and its rate, follow the
            // speed against them.
            for c in &p.clips {
                let d = c.clip.duration.max(1e-3);
                let sp = pose::clip_root_speed(
                    &p.skin.rig,
                    &c.clip.sample_local(0.0),
                    &c.clip.sample_local(d * 0.999),
                    &c.track_to_hier,
                    c.num_transform_tracks,
                    d * 0.999,
                );
                if c.name_hash == loco.walk {
                    self.player.dur_walk = d;
                    self.player.walk_clip_speed = sp;
                } else if c.name_hash == loco.run {
                    self.player.dur_run = d;
                    self.player.run_clip_speed = sp;
                }
            }
            scene.load_model(scope, p.hash, &p.verts, &p.indices, &p.draws, &p.textures, &p.skin);
            let rig = p.skin.rig.clone();
            let bind = if rig.is_empty() {
                vec![IDENTITY]
            } else {
                let m = pose::model_poses(&rig, &pose::bind_qs(&rig));
                pose::skin_palette(&rig, &m)
            };
            let min_y = p.verts.iter().map(|v| v.pos[1]).fold(f32::INFINITY, f32::min);
            self.player.foot = if min_y.is_finite() { -min_y } else { 0.0 };
            let playing = !p.clips.is_empty();
            self.store.borrow_mut().models.insert(p.hash, ModelAnim {
                rig,
                clips: p.clips.into_iter().map(|c| (c.name_hash, c)).collect(),
            });
            let anim = if playing { AnimState::playing(loco.idle) } else { AnimState::default() };
            let npc_bind = if self.test_world { bind.clone() } else { Vec::new() };
            let mut t = Transform::from_translation(self.player.pos);
            t.rotation = Quat::from_rotation_y(0.0);
            // The hero entity is the character the local player possesses: the boot flow's spawned hero
            // (`CreatePlayerCharacter` → `Player.AttachToCharacter`), or the construction-time hero
            // when no boot flow ran. The entity its activation's listeners made (the EquipmentLink
            // complete's `RuntimeInventory`) takes the player's components; with none, one is made here.
            let character = self
                .script_host
                .borrow()
                .player()
                .roster
                .local()
                .map(|p| p.character)
                .filter(|&c| c != 0)
                .expect("the local player possesses a character after the boot");
            let key = u32::try_from(character).unwrap_or_else(|_| panic!("the hero's character 0x{character:X} is not a 32-bit key"));
            let bound = self.guids.borrow().entity_of(key).filter(|&e| ctx.world.borrow().contains(e));
            let stream = self.script_host.borrow().stream().expect("the boot attached the streaming world");
            // His visual: the model, the pose and the place, joined onto the entity his activation made (or made here). His
            // `Health` starts at his health row (`FUN_006654B0`), as his switch-on starts it.
            let visual = HeroVisual { model: p.hash, anim, mats: bind };
            let health = stream.borrow().hero_health(key);
            let e = join_hero_visual(&mut ctx.world.borrow_mut(), &self.guids.borrow(), key, t, &visual, health).unwrap_or_else(|e| panic!("[hero] {e}"));
            self.player.entity = Some(e);
            self.hero_visual = Some(visual);
            println!("[world] hero 0x{key:08X} entity {:?} (made at its activation: {})", self.player.entity, bound.is_some());
            if let Some(pe) = self.player.entity {
                let w = ctx.world.borrow();
                let inventory = w.get::<&mercs2_engine::combat::components::RuntimeInventory>(pe).ok().map(|i| (*i).clone());
                println!(
                    "[world] hero held weapon: {:?} (RuntimeInventory {inventory:?})",
                    mercs2_engine::combat::inventory::primary_weapon(&w, pe)
                );
            }
            if let Some(pe) = self.player.entity {
                self.script_host.borrow().bind_entity(character, pe);
                // The seat changes the boot's last round made reach the riders' actors.
                self.apply_seat_changes(ctx.world);
                let guid = u32::try_from(character).unwrap_or_else(|_| panic!("[havok] the hero's character 0x{character:X} is not a 32-bit GUID"));
                let physics = stream.borrow().human_physics(guid).unwrap_or_else(|e| panic!("[havok] the hero: {e}"));
                assert_eq!(physics, data.player_physics, "[havok] the hero's row template carries another _HumanPhysics record than its named template");
                // The hero's listeners from `_HumanPhysics`' on (its physics actor, its animation controller, its
                // `RuntimeInventory`) ran in its activation's complete, as every human's do, when the boot drained them.
                let riding = stream.borrow().riding_of(guid);
                let phantom = ctx.world.borrow().get::<&mercs2_engine::physics::hkp::character::HumanPhysicsActor>(pe).ok().map(|a| a.phantom());
                let cheat = ctx.world.borrow().get::<&mercs2_engine::combat::CheatInfiniteAmmo>(pe).is_ok();
                match phantom {
                    Some(phantom) => println!(
                        "[havok] hero 0x{guid:08X} activated {riding:?}: phantom in the world {}, CheatInfiniteAmmo {cheat}",
                        self.runtime.havok.phantom(phantom).in_world()
                    ),
                    None => println!("[havok] hero 0x{guid:08X} {riding:?}: its activation has not completed (state {:?})", self.guids.borrow().state(guid)),
                }
            }
            // TEST WORLD: a visible NPC (same merc model) facing the hero — an actor to build onto.
            if self.test_world {
                let npc_pos = self.player.pos + Vec3::new(3.0, 0.0, 12.0);
                let mut nt = Transform::from_translation(npc_pos);
                nt.rotation = Quat::from_rotation_y(std::f32::consts::PI);
                let npc_anim = if playing { AnimState::playing(loco.idle) } else { AnimState::default() };
                ctx.world.borrow_mut().spawn((nt, ModelRef { model: p.hash }, npc_anim, SkinPalette { mats: npc_bind }));
                println!("[test-world] NPC placed at ({:.1},{:.1},{:.1}) facing the hero", npc_pos.x, npc_pos.y, npc_pos.z);
            }
        }


        self.hmap = Some(data.hmap);
        self.watermap = data.watermap;
        // The sim system's water mechanism gets the same map. Without this `WaterWorld::tick` is a
        // permanent no-op (it idles on `watermap: None`), so every `Swimmer` in the ECS — NPCs and
        // anything else that floats — stays OnLand no matter how deep it is. The player controller
        // reads the map through `SceneLocomotion` instead; both now see one loaded watermap.
        if let Some(wm) = &self.watermap {
            self.runtime.water.set_watermap(wm.clone());
        }
        self.runtime.gameplay.set_material_params(data.material_params);
        self.runtime.set_impact_tables(data.impact_tables);
        self.impact_pictures = std::mem::take(&mut data.impact_pictures);
        self.impact_puffs = std::mem::take(&mut data.impact_puffs);
        self.impact_effects = std::mem::take(&mut data.impact_effects);
        self.script_host.borrow_mut().set_node_health_rows(data.weapon_templates.node_health.clone());
        self.runtime.gameplay.set_weapon_templates(data.weapon_templates);
        // The fire path's hardpoints (the streaming world's model instances) and shot cones (the game's random state).
        let rng = self.script_host.borrow().game_rng();
        self.runtime.gameplay.set_fire_reads(self.stream.clone(), rng);


        // The water surface (render-graph node).
        if let Some(wm) = &self.watermap {
            let detail = mercs2_engine::water::water_detail(&self.wadpath).unwrap_or_else(|e| panic!("[water] {e}"));
            let node = mercs2_engine::water::WaterNode::new(
                scene.device(),
                scene.queue(),
                scene.surface_format(),
                wm,
                mercs2_engine::water::WaterInputs {
                    detail,
                    clock: self.water_clock.clone(),
                    atmosphere: scene.frame_atmosphere_buffer().clone(),
                    style: mercs2_engine::water::WaterStyle::default(),
                },
            )
            .unwrap_or_else(|e| panic!("[water] {e}"));
            println!("[world] water surface: 128 x 128 projected grid, WaterDetail {detail}");
            scene.add_render_node(Box::new(node));
        }
        println!("[world] collision: {} world-space triangles (buildings + interior shells)", self.collision_tris.len());
        fx
    }

    /// The last of the world's standing up, once the streamer has settled around the hero: the
    /// collision broadphase, the terrain for the fleet, the effects, the camera.
    fn begin_play(&mut self, ctx: &mut mercs2_engine::app::Ctx, mut data: SceneFx) {
        let scene = &mut *ctx.scene;
        let scope = ctx.scope;
        // Seed the PERSISTENT broadphase (retail `hkpWorld`): the STATIC baseline (interior shells +
        // furniture) as ONE unit, then the pre-warmed streamed prop/building units applied incrementally
        // (drain the ops the pre-warm steps accumulated). This is the SINGLE structure every consumer reads
        // — the fleet runtime's own fields AND the player/vehicle/camera/weapon via
        // `runtime.gameplay.physics()` — so the hero stands on streamed ground from frame 0 and later
        // WAKE/HIBERNATE deltas mutate it in place (no clone/regrid). See `master_update`.
        {
            let phys = self.runtime.gameplay.physics_mut();
            phys.clear();
            phys.insert_unit(STATIC_COLLISION_KEY, &self.collision_tris);
        }
        if let Some(sw) = &self.stream {
            let ops = sw.borrow_mut().take_collision_ops();
            let phys = self.runtime.gameplay.physics_mut();
            for op in ops {
                match op {
                    mercs2_engine::game_world::CollisionOp::Insert(key, tris) => phys.insert_unit(key, &tris),
                    mercs2_engine::game_world::CollisionOp::Remove(key) => phys.remove_unit(key),
                }
            }
            // The pre-warmed units' bodies into the Havok world.
            let havok = sw.borrow_mut().take_havok_ops();
            self.runtime.apply_havok_ops(havok).unwrap_or_else(|e| panic!("[havok] {e}"));
            println!(
                "[world] collision broadphase seeded: {} resident collision tris (static baseline + pre-warmed units)",
                self.runtime.gameplay.physics().tris().len()
            );
        }
        // Projected-decal render node (W5): register the `DecalNode` at the `PassId::Blob` seam so the
        // live decal pool (bullet holes / scorch / blood, spawned by combat impacts) actually draws.
        // `render_prep` feeds it each frame from `self.runtime.decal` via `scene.set_decals`.
        scene.enable_decals();
        if let Err(e) = scene.set_decal_pictures(&self.impact_pictures) {
            println!("[decal] {e}: the marks that use a picture are not drawn");
        }
        if self.static_block.is_none() {
            self.low_res_ground();
        }
        // Environmental FX: glow cards (god rays) + particle emitters (fire/smoke/steam).
        {
            let cards = std::mem::take(&mut data.glow_cards);
            let glows = cards.len();
            scene.set_glow_cards(scope, &cards);
            let mut started = 0usize;
            // Resolved at load (WAD open); started at their placements here on the render thread.
            if let Some((atlas, rects)) = data.fx_atlas.take() {
                scene.fx_set_atlas(scope, &atlas, &rects).unwrap_or_else(|e| panic!("{e}"));
            }
            for (effect, pos) in std::mem::take(&mut data.effects) {
                scene
                    .fx_start_effect(scope, &effect, mercs2_engine::fx_sim::Starter::default(), pos, false)
                    .unwrap_or_else(|e| panic!("an effect placement at {pos:?}: {e}"));
                started += 1;
            }
            for (desc, pos) in std::mem::take(&mut data.particle_fx) {
                scene.fx_start_desc(scope, desc, pos);
                started += 1;
            }
            if started + glows > 0 {
                println!("[world] particle FX: {started} emitters + {glows} light-shaft glows started");
            }
        }
        if self.start_tps && self.player.entity.is_some() {
            self.mode = if self.free_camera_tool { CamMode::Free } else { CamMode::ThirdPerson };
        }
        self.game_start = std::time::Instant::now();
        self.play_clock = Some(self.game_start);
        (self.play_frames, self.play_scripted) = (0, 0.0);
        // The scripts' `Gui.OnGlobalExit` ended the load; the loading screen fades out from here,
        // over the world, not over the frames that stood the world up after that call.
        if let Some((_, loading)) = self.loading_flash.as_mut() {
            loading.global_exit().unwrap_or_else(|e| panic!("[loading screen] {e}"));
        }
    }

    /// [`mercs2_engine::app::Game::update`].
    fn frame_update(&mut self, ctx: &mut mercs2_engine::app::Ctx) -> mercs2_engine::app::Camera {
        use mercs2_engine::input::Action;
        self.world_shot(ctx);
        self.print_hold_trace(ctx);
        self.play_frame += 1;
        // The setup line's held weapon can be `None` on a boot whose scripts arm the hero a little later
        // (their timers run on the frame interval), so the armed frame is reported here, once.
        if !self.hero_armed_reported {
            if let Some(pe) = self.player.entity {
                let w = ctx.world.borrow();
                if let Some(weapon) = mercs2_engine::combat::inventory::primary_weapon(&w, pe) {
                    println!("[world] hero armed: {weapon:?} (frame {})", self.play_frame);
                    self.hero_armed_reported = true;
                }
            }
        }
        self.serve_bridge();
        self.apply_seat_changes(ctx.world);
        // The look, the camera and the hero's frame run in the master update on its sim dt.
        let dt = ctx.time.dt;
        self.frame_body(ctx, dt)
    }

    /// ── Live bridge (see `bridge_host`): answer any REPL chunks the worker thread queued since the
    /// last frame, HERE on the main thread — the only one that may touch the Lua VM. Collect first
    /// so the immutable borrow of `self.bridge` is released before we reach for `self.script`. ──
    fn serve_bridge(&mut self) {
        let pending = self.bridge.as_ref().map(|b| b.take_pending()).unwrap_or_default();
        for req in pending {
            // `exec` runs the chunk in the game's own VM; the reply is what the console sees. A
            // call the reimpl has not bound yet (`Loader.Printf`, an unimplemented `Object.*`)
            // returns its Lua error verbatim — an honest report of what this engine serves today,
            // which grows as the bindings do.
            // Mirror the retail lua-bridge: run the chunk and return its VALUE, stringified — so
            // the console and the A/B harness (`mercs2_repl --ab`) diff actual results, not just
            // "ok". Wrapping in a function lets a chunk `return X` or run as statements; a throw
            // (e.g. an `Object.*` the reimpl hasn't bound) surfaces verbatim, an honest report of
            // what this engine serves today.
            let wrapped = format!(
                "local __f = function() {} end\nlocal __ok, __r = pcall(__f)\nif not __ok then error(__r, 0) end\nreturn tostring(__r)",
                req.chunk()
            );
            // Framed as the bridge frames it (`mercs2_formats::lua_exec`), so a client reads one
            // format from either host.
            let out = match self.script.eval::<String>(&wrapped) {
                Ok(s) => format!("[ok]\t\"{s}\""),
                Err(e) => format!("[runtime] \"{e}\""),
            };
            req.respond(out);
        }
    }

    /// The rest of a frame that is not paused, after the bridge and the seat changes.
    fn frame_body(&mut self, ctx: &mut mercs2_engine::app::Ctx, dt: f32) -> mercs2_engine::app::Camera {
        use mercs2_engine::input::Action;
        let look = 1.6 * dt;
        // Mouse-look: apply ini sensitivity + invert-Y to the engine-resolved delta.
        let sens = self.bindings.mouse_rad_per_px;
        let inv_y = if self.bindings.invert_y { -1.0 } else { 1.0 };
        let src = ctx.mouse_delta;
        let mdx = src.0.clamp(-80.0, 80.0) * sens;
        let mdy = src.1.clamp(-80.0, 80.0) * sens * inv_y;
        if src != (0.0, 0.0) && self.mouse_dbg_frames < 20 {
            println!("[mouse] in=({:+.1},{:+.1}) applied=({:+.4},{:+.4})", src.0, src.1, mdx, mdy);
            self.mouse_dbg_frames += 1;
        }
        if self.mode == CamMode::Free {
            self.free_cam.apply_mouse(mdx, mdy);
        }

        let scripted = match (&self.offscreen, self.since_play()) {
            (Some(run), Some(play)) => run.held_at(play),
            _ => Vec::new(),
        };
        let inp = &mercs2_engine::input::Input { scripted: &scripted, ..*ctx.input };
        let (gp_yaw, gp_pitch) = inp.look_delta(dt);
        // The view's horizontal field of view, when its camera sets one (the car camera).
        // The camera's own field of view for its record (`cam+0x5E8`, radians), when its camera sets
        // one: the car camera's (`0x717DF6`) and the human camera's; a camera that is not read keeps
        // the base ctor's.
        let mut camera_fov = None;
        // The near plane the camera's collision writes (`cam+0x5E0`); a camera that runs none keeps the
        // base ctor's.
        let mut camera_near = None;
        // The camera's water timers (`cam+0x508` / `+0x50C`, its vtable `+0x4C`), which `FUN_007140B0`
        // blends the record's params by.
        let mut camera_water = None;
        // The class (`vt + 0x2C`) and the anchor (`vt + 0x1C`) of the camera that ran this frame, for the glide.
        let mut glide_camera: Option<(i32, [f32; 3])> = None;
        // The turret camera's `+0x69C` (`CameraBlendTime`), the time of a glide into it.
        let mut turret_blend = mercs2_engine::camera_glide::NO_GLIDE;
        // `FUN_007106B0` reads render slot 1's near corners as the render last built them: the last
        // frame's projection and view.
        let near_corners = match (ctx.scene.view_projection(), self.shot_view) {
            (Some(p), Some((last, _, _))) => Some(
                mercs2_engine::projection::view_frustum(&p, &last.inverse().to_cols_array()).unwrap_or_else(|e| panic!("[camera] the last view's frustum: {e}")).frustum.corners,
            ),
            _ => None,
        };
        let mut view = match self.mode {
            CamMode::Free => {
                // Arrow-key + gamepad look, accumulated then applied once (clamped) — the engine's
                // fly-cam owns the trig / clamp / movement integration (`FreeCamera`); the game keeps
                // only this input mapping.
                let mut dyaw = gp_yaw;
                let mut dpitch = gp_pitch;
                if inp.keys.contains(&KeyCode::ArrowUp) || inp.kb_held(Action::LookUp) { dpitch += look; }
                if inp.keys.contains(&KeyCode::ArrowDown) || inp.kb_held(Action::LookDown) { dpitch -= look; }
                if inp.keys.contains(&KeyCode::ArrowLeft) || inp.kb_held(Action::LookLeft) { dyaw -= look; }
                if inp.keys.contains(&KeyCode::ArrowRight) || inp.kb_held(Action::LookRight) { dyaw += look; }
                self.free_cam.add_look(dyaw, dpitch);
                let fwd = self.free_cam.forward();
                let right = mercs2_engine::camera::screen_right(fwd);
                let (mx, my) = inp.move_vec();
                let mut mv = fwd * my + right * mx;
                if inp.held(Action::Jump) { mv += Vec3::Y; }
                if inp.held(Action::Crouch) { mv -= Vec3::Y; }
                let sp = if inp.held(Action::Sprint) { 3200.0 } else { 800.0 };
                self.free_cam.translate(mv, sp, dt);
                self.free_cam.view()
            }
            CamMode::ThirdPerson => {
                // `Player.SetInputEnabled`: the scripts take the hero's controls away across a load and
                // its fade-in (`MrxState._GlobalEnter`/`_GlobalExit`) and around cinematics. Disabled,
                // every state mapper reads under mask 0 (`FUN_006A0710`): no move, no stick or key look,
                // no vehicle input; the mouse's look is read without the mask and stays.
                // While the hero's RiderLink row is in a state other than 0 (an enter or exit clip plays) no mapper reads him:
                // INFERRED, the state-11 tick `0x544C90` is the driving-input tick and the exe's other handover points are not read.
                let in_transit = {
                    let host = self.script_host.borrow();
                    host.local_character()
                        .and_then(|c| u32::try_from(c).ok())
                        .zip(self.stream.as_ref())
                        .and_then(|(c, sw)| sw.borrow().rider_link_state(c))
                        .is_some_and(|(_, w)| w[1] != mercs2_engine::game_world::rider_state::SEATED)
                };
                let input_on = !in_transit && self.script_host.borrow().player().roster.local().is_none_or(|p| p.input_enabled);
                // This frame's input record (`FUN_004FB270`), for the state's mapper and its camera,
                // read under the state's mask: the vehicle state's while seated, else the on-foot
                // state's (`FUN_006AA740`).
                let state_mask = if self.script_host.borrow().hero_seat().is_some() {
                    mercs2_engine::vehicle::controls::VEHICLE_MASK
                } else {
                    mercs2_engine::onfoot::ON_FOOT_MASK
                };
                let mask = if input_on { state_mask } else { 0 };
                let record = self.player_input(inp, mask, input_on, src, dt);
                // ── Vehicle ride. The hero's seat is the script host's: the scripts seat it
                // (`Vehicle.Enter`), and so does `Use` here, through the same call, so a script
                // watching the seat (`Event.ObjectInSeat`) sees either. While seated, the input goes to
                // the vehicle's controls when the seat is a control seat; the fixed step drives the
                // vehicle and the link solve puts the hero at the seat (`link_tree::solve`). ──
                use mercs2_engine::script::EngineHost;
                use mercs2_engine::vehicle::{Seats, Vehicle, VehicleClass, VehicleControls};
                let use_edge = input_on && inp.held(Action::Use) && !self.use_prev;
                self.use_prev = inp.held(Action::Use);
                let hero = self.script_host.borrow().local_character();
                let seated = self.script_host.borrow().hero_seat().map(|(vehicle, kind)| (vehicle, kind.to_string()));
                // The player's Use (vehicle_bodies README §2.10.13): on foot, the entrance list and the use query
                // ([`Self::on_foot_use`]) post the link event kind 0, which the seat pump takes into the entrance
                // enter `0x538FE0` ([`Self::run_entrance_enters`]); seated, the press is the vehicle mapper's exit
                // `0x697790` (`0x5359F0`, the splice `0x6979A3`, whose body is not read), here the immediate exit
                // `0x53AD30`, which puts the hero at the exit entrance.
                // The chooser `0x4B30B0` runs once a frame; a Use press while it shows a script's action starts that action
                // (`Event.ContextAction`, kind 6) and is not also an entrance press (INFERRED: the feeder of kind 6 is not read).
                let shown = hero.and_then(|h| self.run_context_actions(h, seated.is_some()));
                let use_edge = match (use_edge, shown, hero) {
                    (true, Some(object), Some(hero)) => {
                        let fired = self.script.fire_context_action(hero, object);
                        println!("[context] Use: the action of 0x{object:08X} for 0x{hero:08X} fired {fired:?} handler(s)");
                        false
                    }
                    _ => use_edge,
                };
                match (&seated, hero) {
                    (None, Some(hero)) => self.on_foot_use(ctx.world, hero, use_edge),
                    (Some((vehicle, _)), Some(hero)) => {
                        self.use_list.clear();
                        // In a seat the use kind is 0: the line of the entrance he took goes.
                        if let (Some(stream), Ok(rider)) = (self.stream.clone(), u32::try_from(hero)) {
                            self.entrance_prompt(&stream, rider, None, 0);
                        }
                        if use_edge {
                            // The exit `0x53A9F0`: a rider with a HumanStateMachine row and a vehicle whose exit
                            // handles resolve to clips takes the animated exit (state 2 / 9, `ExitVehicleOpenDoor` or
                            // `ExitVehicle`); else the immediate exit `FUN_0053AD30` unseats within the call (its
                            // leave `0x53AE84` → the unlink `0x534BE0`), so no link-tree pass places the hero at the
                            // seat after it.
                            if !self.try_animated_exit(ctx.world, *vehicle, hero) {
                                self.script_host.borrow_mut().vehicle_exit(hero);
                                self.apply_seat_changes(ctx.world);
                                self.hero_left_vehicle(ctx.world, *vehicle, hero);
                            }
                        }
                    }
                    (_, None) => {}
                }

                let mut seated = self.script_host.borrow().hero_seat().map(|(vehicle, kind)| (vehicle, kind.to_string()));
                // The vehicle state's reader `0x6AAD10` gives the player's state back to the on-foot one on the kind-6 link event
                // the animated exit posts at its start (`0x53ABAB`, `0x53A9F0`): measured at the press + 0.08 s, the camera
                // object's class and the seat slot change in one frame (`ws-gunner22j/cam_orig.txt`), 1.5 s before the rider
                // leaves his seat. Until the leave the rider's row stays, so the state is read from the row's exit states.
                // A get-in broken off (the rider row goes without the leave having run: he was hit, or the enter was refused) gives
                // the hidden weapons back; the visibility word goes with them.
                // The flag is set by [`Self::seated_gun_step`] when it makes the gun row, and by hidden weapons; a seat
                // lost by any other way (the car destroyed under him, `car_kill` with a gunner) unmounts the gun the same way.
                if seated.is_some() {
                    self.gun_row_seen |= !self.hidden_weapons.is_empty();
                } else if std::mem::take(&mut self.gun_row_seen) {
                    self.unmount_gun(ctx.world, hero.and_then(|h| u32::try_from(h).ok()));
                }
                let exiting = hero.is_some_and(|h| self.hero_exiting(h));
                if exiting {
                    if let (Some((vehicle, _)), Some(h)) = (seated.as_ref(), hero) {
                        if !self.exit_state_left {
                            self.exit_state_left = true;
                            self.hero_left_vehicle_state(ctx.world, *vehicle, h);
                        }
                    }
                    seated = None;
                } else {
                    self.exit_state_left = false;
                }
                if let Some((vehicle, kind)) = seated {
                    // The on-foot state's mapper and camera go with it (`FUN_006AA7C0`); on foot again
                    // the state builds new ones.
                    self.onfoot = mercs2_engine::onfoot::OnFootMapper::default();
                    self.human_camera = None;
                    // The hero is where its vehicle is: the camera's target and the streamer's viewer.
                    if let Some(at) = self.script_host.borrow().hero_position() {
                        self.player.pos = Vec3::from(at);
                    }
                    let entity = u32::try_from(vehicle).ok().and_then(|k| self.guids.borrow().entity_of(k));
                    let hero = u32::try_from(hero.expect("a seated hero has a character")).expect("a character's key is 32 bits");
                    self.seated_gun_step(ctx.world, vehicle, &kind, hero, &record);
                    // Every human on foot has its proxy and phantom where its entity moved to, before the
                    // camera's rays (the character pass `0x4C989C` runs before the camera's `0x4C998A`).
                    mercs2_engine::locomotion::follow_humans(&ctx.world.borrow(), &mut self.runtime.havok_game, &mut self.runtime.havok);
                    // The ridden vehicle's mapper (`FUN_006AB040` picks it by the seat's controller):
                    // a control seat's rider posts the vehicle's commands; every seat's rider posts
                    // the look records (`FUN_00697790`).
                    let ridden = entity.and_then(|e| {
                        let w = ctx.world.borrow();
                        let v = *w.get::<&Vehicle>(e).ok()?;
                        let node = w.get::<&Seats>(e).ok().and_then(|s| s.of_type(&kind).cloned());
                        let controller = node.as_ref().and_then(|n| n.seat.controller);
                        Some((e, v, node, controller))
                    });
                    let mut looks = mercs2_engine::vehicle::controls::map_look(&record, hero);
                    if let Some((_, v, _, Some(controller))) = &ridden {
                        use mercs2_engine::vehicle::controls as map;
                        let mapped = match *controller {
                            // The throttle cap byte `0x017C6654` is 0 in the capture, and nothing that
                            // writes it is known.
                            "ControllerCar" => Some(map::map_car(&record, v.handle, hero, false)),
                            "ControllerBoat" => Some(map::map_boat(&record, v.handle)),
                            "ControllerHelicopter" => Some(map::map_helicopter(&record, v.handle)),
                            // The tank's records go to its owner's command slot `0x441900` (`HavokGame::tank_command`).
                            "ControllerTank" => Some(map::map_tank(&record, v.handle, hero)),
                            // `FUN_006AB040` builds a mapper for these too: `ControllerLW` `FUN_006992D0` (a button
                            // press calls the script "QueryActiveUse") and `ControllerLadder` `FUN_00699E70` /
                            // `FUN_0069A430` (a five-state climb machine). Neither is ported: the seat is entered
                            // with no input mapping, and the look records above still go out (`FUN_00697790`).
                            other => {
                                static SAID: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
                                let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
                                if !said.iter().any(|s| s == other) {
                                    said.push(other.to_string());
                                    let (at, what) = match other {
                                        "ControllerLW" => ("0x006992D0", "the light-weapon seat mapper (QueryActiveUse on a press)"),
                                        "ControllerLadder" => ("0x0069A430", "the ladder climb mapper (builder 0x00699E70)"),
                                        _ => ("0x006AB040", "the mapper"),
                                    };
                                    println!("[unported] {at} {what}: no input mapping for a {other} seat (vehicle 0x{:08X})", v.handle);
                                }
                                None
                            }
                        };
                        if let Some(mapped) = mapped {
                            looks.splice(0..0, mapped.camera);
                            self.pending_controls = Some((v.class, mapped.commands));
                        }
                    }
                    // The gun the seat's `CameraTurret` row names: its seat's rider rides the turret camera, class 9
                    // (`FUN_006A59D0` builds it by `FUN_00722C70`).
                    // The look records the camera's message handler takes (`0x723620`): the stick's yaw and pitch, the
                    // mouse's x (`0x722EB0` turns them into `+0x648` / `+0x630`).
                    let look_of = |id: u32| looks.iter().rev().find(|r| r.id == id).map_or(0.0, |r| r.value);
                    let mouse = (look_of(mercs2_engine::vehicle::controls::look::MOUSE_X) * 0.25).clamp(-1.0, 1.0);
                    let (yaw_in, pitch_in) = (look_of(mercs2_engine::vehicle::controls::look::YAW) + mouse, look_of(mercs2_engine::vehicle::controls::look::PITCH));
                    let gun = ridden.as_ref().and_then(|(e, _, node, _)| {
                        let seat = node.as_ref()?.seat.name;
                        let (gun, xf) = {
                            let w = ctx.world.borrow();
                            let gun = w.get::<&mercs2_engine::vehicle::GunMounts>(*e).ok()?.of_seat(seat)?.clone();
                            let xf = *w.get::<&Transform>(*e).ok()?;
                            (gun, xf)
                        };
                        let pivot = gun.yaw_node?.0;
                        if self.turret_aim.as_ref().is_none_or(|(at, _)| *at != vehicle) {
                            self.turret_aim = Some((vehicle, mercs2_engine::camera::TurretAim::seated()));
                        }
                        let aim = &mut self.turret_aim.as_mut()?.1;
                        aim.step(&gun, yaw_in, pitch_in, dt);
                        if let Some(t) = gun.turret {
                            aim.follow(&t, dt);
                            let shown = mercs2_engine::pose::ShownTurrets(vec![mercs2_engine::pose::ShownTurret { yaw_bone: t.bone_yaw, pitch_bone: t.bone_pitch, yaw: aim.gun_yaw, pitch: aim.gun_pitch }]);
                            let _ = ctx.world.borrow_mut().insert_one(*e, shown);
                        }
                        let (eye, forward) = mercs2_engine::camera::turret_camera_pose(&gun, pivot, xf.translation, xf.rotation, aim.yaw, aim.pitch);
                        Some((Mat4::look_to_lh(eye, forward, Vec3::Y), gun.camera.camera_blend_time, eye))
                    });
                    match ridden {
                        Some(_) if gun.is_some() => {
                            let (m, blend, eye) = gun.unwrap_or_default();
                            turret_blend = blend;
                            glide_camera = Some((mercs2_engine::camera_glide::class::TURRET, eye.to_array()));
                            m
                        }
                        // A car's or a boat's driver rides the car camera (`FUN_00716E30`) of the
                        // seat's preset.
                        Some((e, v, node, Some(controller @ ("ControllerCar" | "ControllerBoat")))) => {
                            let w = ctx.world.borrow();
                            let seat = node.unwrap_or_else(|| panic!("[camera] vehicle 0x{:08X} has no seat of type {kind:?}", v.handle)).seat.name;
                            if self.car_camera.as_ref().is_none_or(|(at, k, _)| *at != vehicle || *k != kind) {
                                // `FUN_006A59D0`: the first of the seat's links that gives a preset; with
                                // none, a rider with a ControllerCar gets the car camera of constants
                                // (`0x6A6401`–`0x6A6822`). For another controller it tries the
                                // ControllerTank camera (`0x6A6830`, not ported) and then branches not
                                // read past `0x6A6B35`.
                                let preset = match (w.get::<&mercs2_engine::vehicle::CameraPresets>(e).ok().and_then(|p| p.of_seat(seat).copied()), controller) {
                                    (Some(p), _) => p,
                                    (None, "ControllerCar") => mercs2_formats::camera_car_preset::DEFAULT_CAR_CAMERA,
                                    (None, _) => panic!("[camera] vehicle 0x{:08X}: no CameraCarPreset for seat 0x{seat:08X} and a {controller} rider: FUN_006A59D0 from 0x6A6830 (ControllerTank, then past 0x6A6B35) is not ported", v.handle),
                                };
                                self.car_camera = Some((vehicle, kind.clone(), mercs2_engine::vehicle::camera::CarCamera::new(preset, hero)));
                            }
                            let xf = *w.get::<&Transform>(e).unwrap_or_else(|_| panic!("[camera] vehicle 0x{:08X} has no Transform", v.handle));
                            // A car's velocity and wheels are its Havok car's: link 0's body and the actor's wheels.
                            let havok_car = self.runtime.havok_game.car(v.handle);
                            let velocity = match (w.get::<&mercs2_engine::vehicle::boat_havok::BoatHavok>(e), havok_car, w.get::<&mercs2_engine::vehicle::ChassisBody>(e)) {
                                (Ok(boat), _, _) => self.runtime.havok.motion(boat.body).linear_velocity(),
                                (Err(_), Some(car), _) => self.runtime.havok.motion(car.bodies[0]).linear_velocity(),
                                (Err(_), None, Ok(body)) => body.linvel,
                                _ => panic!("[camera] vehicle 0x{:08X} has neither a boat body, a car nor a chassis", v.handle),
                            };
                            let c = *w.get::<&VehicleControls>(e).unwrap_or_else(|_| panic!("[camera] vehicle 0x{:08X} has no controls", v.handle));
                            // The camera's reverse timer reads the drive's steering: a car's `+0x28`;
                            // for a boat its actor's turn, the field the boat's handler writes.
                            let steer = if v.class == VehicleClass::Boat { c.boat_turn } else { c.turn };
                            let (_, _, cam) = self.car_camera.as_mut().expect("set above");
                            for r in &looks {
                                cam.message(r, self.bindings.joy_invert);
                            }
                            let wheels = match havok_car {
                                Some(car) => car.actor.as_ref().map(|a| a.wheels.len()),
                                None => w.get::<&mercs2_engine::vehicle::WheelSet>(e).ok().map(|s| s.0.len()),
                            };
                            let actor = mercs2_engine::vehicle::camera::PitchSource::of(v.class, wheels).unwrap_or_else(|err| panic!("[camera] vehicle 0x{:08X}: {err}", v.handle));
                            let state = mercs2_engine::vehicle::camera::CarCameraVehicle { position: xf.translation, rotation: xf.rotation, velocity, steer, actor };
                            let car_view = cam.update(&state, dt);
                            // On foot again, the third-person camera starts from where this one looks.
                            (self.tp_yaw, self.tp_pitch) = (car_view.yaw, car_view.pitch);
                            // `0x717DF6`: fov = [0xDFBE68] (π/180, `0x3C8EFA35`) · lerp(DefaultFov, MaxFov, …).
                            camera_fov = Some(car_view.fov * f32::from_bits(0x3C8E_FA35));
                            // The car class's collision (`FUN_00713A40`, mask `0x2230051A`) following the
                            // vehicle, its rider ignored with it; a boat's focus is on its body
                            // (`FUN_00713650`), a car's the stand-in of `car_pose`.
                            let followed = v.handle;
                            if self.vehicle_collision.as_ref().is_none_or(|(g, _)| *g != followed) {
                                self.vehicle_collision = Some((followed, mercs2_engine::camera::CameraCollision::default()));
                            }
                            let (_, state) = self.vehicle_collision.as_mut().expect("set above");
                            if let Some(c) = &near_corners {
                                state.grow_near_rectangle(&c[..4]);
                            }
                            let pose = mercs2_engine::camera::car_pose(&car_view);
                            let rt = &mut self.runtime;
                            let ignore = [followed, hero];
                            let follows = mercs2_engine::camera::Followed { mask: mercs2_engine::camera::MASK_VEHICLE, ignore: &ignore, body: v.class == VehicleClass::Boat };
                            let water = rt.water.waterline();
                            let (m, near) = mercs2_engine::camera::collide_pose(state, &mut rt.havok, &rt.havok_game, follows, &pose, &|p| water.query_480440(p, 0), dt)
                                .unwrap_or_else(|e| panic!("[camera] vehicle 0x{followed:08X}: {e}"));
                            camera_near = Some(near);
                            camera_water = Some((state.under_water, state.above_water));
                            glide_camera = Some((mercs2_engine::camera_glide::class::CAR, xf.translation.to_array()));
                            m
                        }
                        // The tank and helicopter cameras (`0xBD21A8`, `0xBD20B0`), and what a
                        // passenger's or a gunner's seat rides, are not read: their stand-in presets
                        // orbit with the mouse and stick as on foot. Seated in a vehicle that is not
                        // built yet: nothing to frame but the place.
                        other => {
                            self.car_camera = None;
                            self.tp_yaw = mercs2_engine::camera::turn_right(self.tp_yaw, mdx);
                            self.tp_pitch = (self.tp_pitch - mdy).clamp(-1.2, 0.6);
                            if input_on {
                                stick_look(&mut self.tp_yaw, &mut self.tp_pitch, inp, look, (gp_yaw, gp_pitch));
                            }
                            // The stand-in presets run the real collision with their class's mask: the tank's
                            // and the car's `0x2230051A`, the helicopter's `0x2234651A` (which class a helicopter
                            // seat rides is not read), the human's
                            // when no vehicle is built; the vehicle followed with its rider.
                            use mercs2_engine::camera::{MASK_HUMAN, MASK_VEHICLE};
                            let ridden_class = other.as_ref().map(|(_, v, _, _)| v.class);
                            let (mode, mask, ignore) = match other.map(|(_, v, _, _)| (v.class, v.handle)) {
                                Some((VehicleClass::Tank, h)) => ("CameraTank", MASK_VEHICLE, vec![h, hero]),
                                Some((VehicleClass::Helicopter, h)) => ("CameraHelicopter", MASK_HUMAN, vec![h, hero]),
                                Some((_, h)) => ("CameraCarPreset", MASK_VEHICLE, vec![h, hero]),
                                None => ("", MASK_HUMAN, vec![hero]),
                            };
                            let preset = mercs2_engine::camera::CameraMode::for_ridden((!mode.is_empty()).then_some(mode)).preset();
                            if self.vehicle_collision.as_ref().is_none_or(|(g, _)| *g != ignore[0]) {
                                self.vehicle_collision = Some((ignore[0], mercs2_engine::camera::CameraCollision::default()));
                            }
                            let (_, state) = self.vehicle_collision.as_mut().expect("set above");
                            if let Some(c) = &near_corners {
                                state.grow_near_rectangle(&c[..4]);
                            }
                            let pose = mercs2_engine::camera::preset_pose(&preset, self.player.pos, self.tp_yaw, self.tp_pitch);
                            let rt = &mut self.runtime;
                            let water = rt.water.waterline();
                            let follows = mercs2_engine::camera::Followed { mask, ignore: &ignore, body: false };
                            let (m, near) = mercs2_engine::camera::collide_pose(state, &mut rt.havok, &rt.havok_game, follows, &pose, &|p| water.query_480440(p, 0), dt)
                                .unwrap_or_else(|e| panic!("[camera] preset camera following 0x{:08X}: {e}", ignore[0]));
                            camera_near = Some(near);
                            camera_water = Some((state.under_water, state.above_water));
                            // The class of the camera the stand-in presets stand for; a seat whose class is not
                            // read has none, and the glide skips it ([`Self::glide_step`]).
                            glide_camera = match ridden_class {
                                Some(VehicleClass::Tank) => Some((mercs2_engine::camera_glide::class::TANK, self.player.pos.to_array())),
                                Some(VehicleClass::Helicopter) => Some((mercs2_engine::camera_glide::class::HELICOPTER, self.player.pos.to_array())),
                                _ => None,
                            };
                            m
                        }
                    }
                } else {
                    // ── On foot ──
                    self.car_camera = None;
                    // The on-foot state's human camera is set on the hero with the view it follows (`0x719D40`).
                    let (yaw, pitch, before) = (self.tp_yaw, self.tp_pitch, self.camera_class);
                    let camera = self.human_camera.get_or_insert_with(|| mercs2_engine::human_camera::HumanCamera::after(before, yaw, -pitch));
                    // The on-foot mapper (`FUN_0069C100`): the move on the camera's flattened look, the
                    // sprint, jump, crouch and aim-stance records, and the camera's look records.
                    let (aim_mode, viewport, remote, aim_point, reticle_direction) = {
                        let host = self.script_host.borrow();
                        let players = host.player();
                        let p = players.roster.local();
                        (
                            p.is_some_and(|p| p.aim_mode != 0),
                            p.map_or(-1, |p| p.viewport),
                            p.is_some_and(|p| p.remote),
                            p.map_or([0.0; 3], |p| p.reticle.aim),
                            p.map_or(Vec3::ZERO, |p| Vec3::from(p.reticle.direction)),
                        )
                    };
                    let character = self.script_host.borrow().local_character().map(|c| u32::try_from(c).expect("a character's key is 32 bits")).expect("the hero on foot has a character");
                    let stance = self.player.stance(&ctx.world.borrow()).unwrap_or_else(|e| panic!("[player] {e}"));
                    // The mapper's weapon section reads the raw RuntimeInventory `+0x00` / `+0x04` / `+0x20` (`0x69C2CC`) and the
                    // HSM human's current state record (`+0x1D`, `+0x1E`).
                    let (inventory, state_record) = {
                        let w = ctx.world.borrow();
                        let guids = self.guids.borrow();
                        let key = |e: Option<mercs2_core::Entity>| mercs2_engine::combat::firing::slot_key(e, &|e| guids.key_of(e));
                        let inventory = self.player.entity.and_then(|pe| {
                            w.get::<&mercs2_engine::combat::components::RuntimeInventory>(pe).ok().map(|i| [key(i.equipped_primary), key(i.equipped_secondary), key(i.weapon_in_use)])
                        });
                        // STAND-IN (inventory row 20): nothing in the port sets the HSM stance to Swim (its setter's Swim
                        // path is the anim stream's), so a swimming hero takes Swim/Idle's bytes (+0x1D 0, +0x1E 0, gate G32).
                        let state_record = if self.player.swim.is_swimming() {
                            Some((0, 0))
                        } else {
                            self.player.entity.and_then(|pe| w.get::<&mercs2_engine::player::state_table::HsmRecords>(pe).ok().and_then(|h| {
                                h.current_action().map(|a| (a.byte(0x1D).unwrap_or_else(|e| panic!("[weapons] {e}")), a.byte(0x1E).unwrap_or_else(|e| panic!("[weapons] {e}"))))
                            }))
                        };
                        (inventory, state_record)
                    };
                    let context = mercs2_engine::onfoot::OnFootContext {
                        player: &self.player,
                        stance,
                        look: camera.forward(),
                        aim_mode,
                        time_for_aim_state: self.time_for_aim_state,
                        character,
                        inventory,
                        state_record,
                        // STAND-INS (inventory row 26): the grapple byte (PhysicsActor +0x2F4) is written only by the
                        // grapple, which no stream has ported; player +0x1A4 / +0x1A8 are 0 in both captures and their
                        // writers are not read; the port has no game-state machine, and the on-foot mapper runs only in
                        // the game the boot enters as "ingame" (0x57B5E35A, all three captures).
                        grappling: false,
                        player_1a4_1a8: false,
                        local: viewport != -1 && !remote,
                        remote: viewport != -1 && remote,
                        in_game: true,
                        aim_point,
                        reticle_direction,
                        moving: self.owner_runs(),
                        // `0x4E0BD0` (INFERRED): a character with a joined local player.
                        player_entry: viewport != -1,
                        // `humrec+4`, the HumanStateMachine's stance (0 without the row).
                        posture: self.player.entity.and_then(|pe| ctx.world.borrow().get::<&mercs2_core::HumanState>(pe).ok().map(|h| h.stance)).unwrap_or(0),
                    };
                    let players = self.script_host.borrow().player().roster.iter().filter(|p| p.viewport != -1).count() as u32;
                    let guids = self.guids.clone();
                    let onfoot = &mut self.onfoot;
                    // `FUN_006AA740` (`0x6AA750`): `player+0x463` masks the record for the mapper's call only.
                    let mapped = mercs2_engine::onfoot::mapper_record(&record, self.script_host.borrow().player().roster.local());
                    let frame = {
                        let w = ctx.world.borrow();
                        let mut reported = std::mem::take(&mut self.mapper_reported);
                        let frame = self.runtime.gameplay.with_fire_host(&w, players, |host| {
                            let mut weapons = mercs2_engine::onfoot::EcsMapperWeapons { world: &w, guids: &guids, host, reported: &mut reported };
                            onfoot.map(&mapped, context, dt, &mut weapons)
                        });
                        self.mapper_reported = reported;
                        frame.unwrap_or_else(|e| panic!("[weapons] {e}"))
                    };
                    self.reload_ports.posts.extend(frame.reload.posts.iter().copied());
                    self.reload_ports.magazine.extend(frame.reload.magazine.iter().copied());
                    for u in &frame.reload.unported {
                        if self.mapper_reported.insert(u.address) {
                            println!("[unported] 0x{:08X} reload: {}", u.address, u.what);
                        }
                    }
                    for t in &frame.throws {
                        self.hero_throw(ctx, *t);
                    }
                    if frame.primary_switch {
                        self.weapon_switch_step(ctx, mercs2_engine::script_host::WeaponSwitchStep::Primary);
                    }
                    // The jump is posted to the state machine as `JumpMoving` / `JumpStationary` (`FUN_00423D10`): an action begin
                    // `FUN_0051C200` has no case for, so it cancels a reload (`0x51C81E`).
                    if let Some(jump) = frame.jump {
                        let action = match jump {
                            mercs2_engine::player::JumpCommand::Moving => 0x4BB7_1A5F,
                            mercs2_engine::player::JumpCommand::Stationary => 0x5CBC_3867,
                        };
                        self.hero_post(action);
                    }
                    // The controller reads the world through `LocomotionQuery` rather than taking the collider,
                    // heightmap and watermap as separate parameters — it lives in `mercs2_player` now, and a
                    // leaf crate cannot name `mercs2_water` or the engine's heightmap. `SceneLocomotion`
                    // borrows all three, so building one per frame is free.
                    let stream = self.stream.as_ref().map(|sw| sw.borrow());
                    let q = mercs2_engine::locomotion::SceneLocomotion {
                        tris: self.runtime.gameplay.physics().tris(),
                        hmap: self.hmap.as_ref().filter(|_| self.static_block.is_none()),
                        // Baked hi-res terrain heightfield (retail hkpHeightFieldShape): the resident
                        // `terrainmesh` tiles' near surface, sampled O(1). `None` on the interior boot
                        // (no streamer). This is what the hero stands on outdoors — the terrain tris are
                        // not in the collision broadphase (`runtime.gameplay.physics()`).
                        terrain: stream.as_ref().map(|sw| sw.terrain_field()),
                        water: self.watermap.as_ref(),
                    };
                    // While his ragdoll has him, its hips place and turn him; the step skips him, as it skips every other human then
                    // (`move_unpossessed_humans`). It would stand him upright again, his legs in the ground.
                    let down = self.player.entity.is_some_and(|e| ctx.world.borrow().get::<&mercs2_engine::ragdoll::Ragdolled>(e).is_ok());
                    if exiting || down {
                        // The exit clip walks the hero out of the seat through his controller's action player
                        // ([`Self::hero_in_transit`]); the on-foot controller reads where he is and does not move him.
                        let at = self.player.entity.and_then(|e| ctx.world.borrow().get::<&Transform>(e).ok().map(|t| t.translation));
                        if let Some(at) = at {
                            self.player.pos = at;
                        }
                    } else {
                        self.player.update(&mut ctx.world.borrow_mut(), frame.locomotion, &q, dt);
                    }
                    // The state events `0x42B180` posts when the controller's state changes: JumpInAir, InAir, Falling, OnGround,
                    // MovingOnGround (`FUN_00423D10`); the HumanStateMachine takes the jump through its Jump and landing rows.
                    {
                        let previous = self.air_state;
                        self.air_state = mercs2_engine::player::locomotion::air_state(self.player.state, self.player.velocity.y, previous);
                        let facing = self.player.heading();
                        let along = self.player.velocity.dot(facing.normalize_or_zero());
                        // and what the step itself posts: the run's stop (`0x42B66E`)
                        let mut posts = std::mem::take(&mut self.player.posts);
                        posts.extend(mercs2_engine::player::locomotion::air_event(self.air_state, previous, along));
                        for event in posts {
                            let character = self.script_host.borrow().local_character().and_then(|c| u32::try_from(c).ok()).unwrap_or(0);
                            self.reload_ports.posts.push([character, event, 0]);
                        }
                        // The airborne byte `[+0x178]` (`0x42AEAC`..`0x42AEE3`): states 1, 2 and 3. Its change to set keeps the height
                        // (`+0x180` = the position's y, `0x42AEC6`); its change to clear is the landing `0x42AD40`.
                        if self.air_state != previous {
                            println!("[fall] hero air state {previous} -> {} at y {:.2} (controller state {:?})", self.air_state, self.player.pos.y, self.player.state);
                        }
                        let airborne = |s: u8| (1..=3).contains(&s);
                        if airborne(self.air_state) && !airborne(previous) {
                            self.fall_start_y = self.player.pos.y;
                            println!("[fall] hero leaves the ground at y {:.2} (state {} after {})", self.fall_start_y, self.air_state, previous);
                        } else if !airborne(self.air_state) && airborne(previous) {
                            self.pending_fall = Some(self.fall_start_y - self.player.pos.y);
                        }
                    }
                    // The hero against the moving bodies, its proxy and phantom with it: the character
                    // pass (`0x4C989C`) runs before the camera's (`0x4C998A`).
                    let hero_walks = mercs2_engine::locomotion::Walkers::Hero(&mut self.player);
                    mercs2_engine::locomotion::character_pass(&mut ctx.world.borrow_mut(), &mut self.runtime.havok_game, &mut self.runtime.havok, hero_walks, dt);
                    // The human camera (`FUN_0071DC40`) after the hero moved, through its message
                    // handler's records.
                    let camera = self.human_camera.get_or_insert_with(|| mercs2_engine::human_camera::HumanCamera::after(before, yaw, -pitch));
                    // While his action's ragdoll word is `FULL` (knocked down, dead) the state's other camera has him (`0x6AA6E0`).
                    let fallen_at = self.player.entity.and_then(|e| {
                        let w = ctx.world.borrow();
                        let falls = w.get::<&mercs2_engine::player::state_table::HsmRecords>(e).is_ok_and(|s| mercs2_engine::human_camera::falls(&s));
                        falls.then(|| w.get::<&Transform>(e).ok().map(|t| t.translation)).flatten()
                    });
                    if let Some(at) = fallen_at {
                        let fallen = self.ragdoll_camera.get_or_insert_with(|| mercs2_engine::human_camera::RagdollCamera::new(yaw));
                        for r in &frame.camera {
                            fallen.message(r, self.bindings.joy_invert);
                        }
                        if let Some(c) = &near_corners {
                            fallen.collision.grow_near_rectangle(&c[..4]);
                        }
                        let (m, near) = self.runtime.follow_fallen_hero(fallen, at, character, dt);
                        camera_near = Some(near);
                        camera_water = Some((fallen.collision.under_water, fallen.collision.above_water));
                        glide_camera = Some((mercs2_engine::camera_glide::class::RAGDOLL, at.to_array()));
                        // The human camera is set on him anew when he stands, with this view's heading.
                        let forward = m.inverse().z_axis;
                        self.tp_yaw = forward.x.atan2(forward.z);
                        self.human_camera = None;
                        m
                    } else {
                    self.ragdoll_camera = None;
                    for r in &frame.camera {
                        camera.message(r, self.bindings.joy_invert);
                    }
                    let target = mercs2_engine::human_camera::HumanCameraTarget {
                        position: self.player.pos,
                        crouched_capsule: self.player.crouched,
                        crouched_posture: self.onfoot.crouched,
                    };
                    // Its collision: the human class's mask, following the hero (`cam+0x20`), whose
                    // phantom's link is its actor's list.
                    if let Some(c) = &near_corners {
                        camera.collision.grow_near_rectangle(&c[..4]);
                    }
                    let human_view = self.runtime.follow_hero(camera, &target, character, dt);
                    camera_fov = Some(human_view.fov);
                    camera_near = Some(human_view.near);
                    camera_water = Some((camera.collision.under_water, camera.collision.above_water));
                    // A vehicle's stand-in camera starts from where this one looks.
                    (self.tp_yaw, self.tp_pitch) = (camera.yaw, human_view.forward.y.clamp(-1.0, 1.0).asin());
                    glide_camera = Some((mercs2_engine::camera_glide::class::HUMAN, self.player.pos.to_array()));
                    human_view.matrix()
                    }
                }
            }
        };

        // The glide between cameras (`FUN_00714470`, the base update's `vt + 0x48` on the final pose, after the collision and
        // before the shake pass). A new camera class starts it from the slot's last pose (`FUN_0070AAC0`, `FUN_00714CB0`).
        if self.mode != CamMode::Free {
            use mercs2_engine::camera_glide::{glide_time, skips_glide, GlidePose, NO_GLIDE};
            match glide_camera {
                Some((class, anchor)) => {
                    if let (Some(old_class), Some(old)) = (self.camera_class, self.camera_last_pose) {
                        if old_class != class {
                            // The turret time is the new camera's `+0x69C`.
                            let seconds = if skips_glide(old_class, false, old.pos, class, anchor) { 0.0 } else { glide_time(old_class, class, turret_blend) };
                            println!("[camera] glide class {old_class} -> {class}: {seconds:.2} s");
                            self.camera_glide.start(seconds, &old, anchor);
                        }
                    }
                    self.camera_class = Some(class);
                    if let Some(blended) = self.camera_glide.update(dt, &GlidePose::of_view(&view), anchor) {
                        view = blended.view();
                    }
                }
                None => {
                    if self.camera_class.take().is_some() {
                        println!("[unported] 0x0070AAC0 camera glide: the seated camera's class (`vt + 0x2C`) is not read for this seat; no glide to or from it");
                    }
                }
            }
        }
        // The gameplay camera's shake pass (`FUN_0070C250`, last in every camera class's update): the camera
        // message ring is drained first (`0x70F330`), each message reaching the camera that follows its `h0`
        // (the hero, or the vehicle it rides), then the block moves the record the view is built from. The
        // port's free-fly camera follows no hero, so it takes no shake.
        if self.mode != CamMode::Free {
            let (posts, rng, followed, seated) = {
                let mut host = self.script_host.borrow_mut();
                let seat = host.hero_seat().map(|(v, _)| v);
                let followed = seat.or_else(|| host.local_character());
                (host.take_camera_posts(), host.game_rng(), followed, seat.is_some())
            };
            let followed = followed.map_or(0, |g| u32::try_from(g).expect("a camera's followed object has a 32-bit key"));
            let eye = view.inverse().w_axis;
            let cam = mercs2_engine::camera_shake::HandlerCamera {
                eye: [eye.x, eye.y, eye.z],
                quat: mercs2_engine::camera::view_rotation(&view),
                // `vt + 0x2C`: the car class 8, the human class 6; only the binoculars' 4 answers a recoil.
                class_type: if seated { 8 } else { 6 },
            };
            let mut rng = rng.borrow_mut();
            let stream = self.script_host.borrow().stream().expect("the boot attached the streaming world");
            let guids = self.guids.clone();
            // `[ControllerPlayer(h0) + 4]` (`0x5857E0` on the pool `0x17BCEF8`): `DamageJitterModifier` of the
            // record the object's template carries (INFERRED that an instance holds its template's value; none
            // for a template without the component, as the lookup returns null there).
            let controller_player = |h0: u32| -> Result<Option<f32>, String> {
                let template = guids.borrow().scene(h0).map(|r| r.template).ok_or_else(|| format!("object 0x{h0:08X} has no SceneObject row to find its ControllerPlayer by"))?;
                Ok(stream.borrow().template_controller_player(template).map(|c| c.damage_jitter_modifier))
            };
            for post in posts.iter().filter(|p| mercs2_engine::camera_shake::post_reaches(p.record.h0, followed)) {
                self.camera_shake
                    .handle(post, &cam, self.camera_shake_enabled, &controller_player, &mut rng)
                    .unwrap_or_else(|e| panic!("[camera] shake message 0x{:08X}: {e}", post.record.id));
            }
            view = mercs2_engine::camera_shake::shaken_view(&mut self.camera_shake, &view, dt, &mut rng);
            self.camera_last_pose = Some(mercs2_engine::camera_glide::GlidePose::of_view(&view));
        }
        // The population anchors' camera owner 0 is the rendered camera: kept before the diagnostic overrides below.
        // The free-fly camera (`--free-camera`) is the rendered camera when it is on, so the anchors take its view.
        let gameplay_view = view;
        self.population_view = Some(view);
        // Interior debug orbit (`--interior-orbit`): replace the view with an auto-orbit each frame.
        if self.interior_orbit {
            const ANCHOR: Vec3 = Vec3::new(3779.8, 454.7, -3879.6);
            const RADIUS: f32 = 38.0;
            const HEIGHT: f32 = 52.0;
            let ang = self.game_start.elapsed().as_secs_f32() * 0.25;
            let eye = ANCHOR + Vec3::new(RADIUS * ang.sin(), HEIGHT, RADIUS * ang.cos());
            view = Mat4::look_at_lh(eye, ANCHOR, Vec3::Y);
        }

        // `--offscreen-view`: a fixed diagnostic view for every play frame.
        if let Some((eye, target)) = self.offscreen.as_ref().and_then(|o| o.view) {
            view = Mat4::look_at_lh(eye, target, Vec3::Y);
        }

        let pos = if self.mode == CamMode::Free { self.free_cam.pos } else { self.player.pos };
        // Every other human on foot takes its character step, and every proxy follows its human. STAND-IN for the
        // order: the exe's character pass (`0x4C989C`) steps them with the player's, before the camera's.
        if let Some(sw) = self.stream.as_ref().map(|sw| sw.borrow()) {
            let q = mercs2_engine::locomotion::SceneLocomotion {
                tris: self.runtime.gameplay.physics().tris(),
                hmap: self.hmap.as_ref().filter(|_| self.static_block.is_none()),
                terrain: Some(sw.terrain_field()),
                water: self.watermap.as_ref(),
            };
            let posts = mercs2_engine::locomotion::move_unpossessed_humans(&mut ctx.world.borrow_mut(), &self.guids.borrow(), self.player.entity, &|key| sw.human_physics(key), &q, dt)
                .unwrap_or_else(|e| panic!("[humans] {e}"));
            for m in posts {
                self.runtime.havok_game.ai_ring.post(m);
            }
        }
        let others = mercs2_engine::locomotion::Walkers::Others(self.player.entity);
        mercs2_engine::locomotion::character_pass(&mut ctx.world.borrow_mut(), &mut self.runtime.havok_game, &mut self.runtime.havok, others, dt);
        mercs2_engine::locomotion::follow_humans(&ctx.world.borrow(), &mut self.runtime.havok_game, &mut self.runtime.havok);
        // Their actors' write-back of their rows (`0x432CD0`).
        mercs2_engine::locomotion::humans_commit_rows(&ctx.world.borrow(), &mut self.guids.borrow_mut()).unwrap_or_else(|e| panic!("[havok] {e}"));
        // The camera owners (`FUN_0070AE10`), every frame: the scripts' near/far calls, then the
        // gameplay owner's tick on its camera's record. The camera's near is what `0x713A40` wrote,
        // the base ctor's 0.2 for a camera that runs no collision. Its far is the base ctor's sentinel,
        // which no camera class writes; `FUN_007140B0` turns it into the ViewDistance far.
        for call in self.script_host.borrow_mut().take_near_far() {
            let owner = &mut self.camera_owners[call.viewport];
            match call.what {
                mercs2_engine::script_host::NearFar::Set { near, far } => owner.set_near_far(near, far, call.seconds),
                mercs2_engine::script_host::NearFar::Restore => owner.restore_near_far(call.seconds),
            }
        }
        let mut camera = mercs2_engine::projection::RECORD_START;
        camera[mercs2_engine::projection::NEAR] = camera_near.unwrap_or(mercs2_engine::projection::NEAR_START);
        // `FUN_007140B0`: the params from the camera's own (the base ctor's) by its water timers; a camera
        // that keeps none (the port's free-fly and orbit tools) keeps the reset's (0, 1000), which leave
        // them as they are.
        let (under, above) = camera_water.unwrap_or((0.0, 1000.0));
        let own: [f32; 5] = std::array::from_fn(|i| camera[3 + i]);
        camera[3..8].copy_from_slice(&mercs2_engine::projection::water_blend(own, under, above));
        camera[mercs2_engine::projection::FOV] = camera_fov.unwrap_or(mercs2_engine::projection::FOV_START);
        let record = self.camera_owners[0].tick(&camera, self.view_distance, dt);
        self.population_record = Some(record);
        // The gameplay camera's pose for the scripts' camera spawns: owner 0's camera object (`0x5D6010` reads
        // `[0x11761B0] + 0x200`), the rendered view's camera-to-world, before the diagnostic overrides.
        self.script_host
            .borrow_mut()
            .set_camera_pose(0, Some(mercs2_engine::projection::CameraPose::of_view(gameplay_view)))
            .unwrap_or_else(|e| panic!("[camera] {e}"));
        // The free-fly camera (`--free-camera`) takes the same record as the gameplay camera: its owner ticked it
        // above, so the frame's projection is the one the water's projected grid reads. The interior debug orbit
        // (`--interior-orbit`) is the one tool with no record: a perspective projection.
        let projection = if self.interior_orbit {
            mercs2_engine::app::CameraProjection::Perspective { near: 1.0, far: 30000.0, horizontal_fov: None }
        } else {
            mercs2_engine::app::CameraProjection::Record(record)
        };
        // Camera owner 0's record as PlayerReticleUpdate reads it (`[0x011761B0] + 0x20`): the world matrix's rows 1-3
        // (the view's inverse, as the population anchors take it) and the record's near `+0x50` and fov `+0x58`
        // (INFERRED: the per-view record `FUN_004665E0` assembles is the entry the reticle reads). The free-fly
        // tool has no reticle: the reticle is the gameplay HUD.
        let reticle_camera = match &projection {
            mercs2_engine::app::CameraProjection::Record(r) if self.mode != CamMode::Free => {
                // Not the diagnostic view: the hero aims as he would without it.
                let world = gameplay_view.inverse();
                Some(mercs2_engine::player_reticle::ReticleCamera {
                    up: world.y_axis.truncate().to_array(),
                    forward: world.z_axis.truncate().to_array(),
                    position: world.w_axis.truncate().to_array(),
                    near: r.near,
                    fov: r.fov,
                })
            }
            _ => None,
        };
        self.runtime.gameplay.set_reticle_camera(reticle_camera);
        let hero = self.player.entity.filter(|_| self.player.crouched).and_then(|e| self.guids.borrow().key_of(e));
        self.runtime.gameplay.set_crouched(hero);
        // The audio listener is the rendered camera's world matrix (`FUN_00608AA0` reads the camera
        // owner's): the inverse of the view, D3D row-major.
        self.audio.borrow_mut().update_listener(Some(&view.inverse().to_cols_array()), dt);
        self.shot_view = Some(match &projection {
            mercs2_engine::app::CameraProjection::Record(r) => (view, r.near, Some(r.fov)),
            mercs2_engine::app::CameraProjection::Perspective { near, .. } => (view, *near, None),
        });
        mercs2_engine::app::Camera { view, pos, projection }
    }

    /// The local player's input of a frame, as the player update `0x6A0770` takes it:
    /// - the record (`FUN_004FB270`) with the keyboard's menu actions while a menu state asked for them, and with
    ///   every button counted as held before it after the pause's pad reset (`0x4FB580`);
    /// - `TogglePDA` to the GUI on a PDA press (`0x6A07F0..0x6A0850`: `[0xCFB963]`, the player's `+0x245`, the
    ///   press of pad 24 under the mask of that bit alone);
    /// - the GUI's input handler (`SetDialogBoxMode` / `SetSupportMenuMode`, vtable `0xBCE628`, list key 21 at
    ///   `0x69F840`) sorts ahead of the state mappers (the insert `0x6A0610` keeps the list in falling key order), so
    ///   it claims its buttons first and the mapper reads under its mask without them (`0x6A0734..0x6A073C`), and its
    ///   update `0x6AB290` sends the GUI one `ControllerInput` for the player.
    ///
    /// The record's bits feed the script host's button events (`Event.Button`, `0x5F5B00`) and the game states.
    fn player_input(&mut self, inp: &mercs2_engine::input::Input, mask: u64, input_on: bool, motion: (f32, f32), dt: f32) -> mercs2_engine::vehicle::controls::InputRecord {
        let (menu, reset, capture, local) = {
            let mut host = self.script_host.borrow_mut();
            let menu = host.menu_keys();
            let reset = host.take_menu_pad_reset();
            let player = host.player();
            let local = player.roster.local().map(|p| (p.guid, p.input_enabled_secondary));
            (menu, reset, player.input_capture(), local)
        };
        // `0x4FB580`: the pad's last frame becomes every button 1..31.
        let previous = if reset { 0xFFFF_FFFE } else { self.pad_held };
        let mask = capture.map_or(mask, |c| mask & !u64::from(c.mask));
        let record = inp.record(mask, input_on, motion, previous, menu);
        self.pad_held = record.held;
        let mut host = self.script_host.borrow_mut();
        mercs2_engine::script::EngineHost::set_pad_bits(&mut *host, u64::from(record.pressed), u64::from(record.held), u64::from(record.released));
        let Some((guid, pda_allowed)) = local else { return record };
        const PDA_BUTTON: u32 = 24;
        if self.pda_toggle_on && pda_allowed && record.pressed & 1 << PDA_BUTTON != 0 {
            host.post_gui(mercs2_engine::script_host::GuiPost { event_type: "TogglePDA", player: Some(guid), fields: Vec::new(), texts: Vec::new() });
        }
        if let Some(capture) = capture {
            let claim = u64::from(capture.mask);
            let buttons = |word: u32| (1..26u32).filter(|b| claim & 1 << b != 0 && word & 1 << b != 0).collect::<Vec<_>>();
            // `0x6AB3D4..`: each stick axis whose two pad bits the handler claims, `(pad[pos] − pad[neg]) / 255`, sent
            // when its size is above 0.1 (`[0xB92B58]`), times the frame's time and 30 (`[0xD26394]`, `[0xB977D0]`).
            let mut analog = Vec::new();
            for (name, pos, neg) in [("LeftAnalogX", 9usize, 10usize), ("LeftAnalogY", 11, 12), ("RightAnalogX", 13, 14), ("RightAnalogY", 15, 16)] {
                let value = if claim & 1 << pos != 0 && claim & 1 << neg != 0 {
                    (f32::from(record.pad[pos]) - f32::from(record.pad[neg])) * (1.0 / 255.0)
                } else {
                    0.0
                };
                if value.abs() > 0.1 {
                    analog.push((name, value * dt * 30.0));
                }
            }
            if let Some(post) = mercs2_engine::script_host::GuiPost::controller_input(Some(guid), &buttons(record.pressed), &buttons(record.released), &analog) {
                host.post_gui(post);
            }
        }
        record
    }

    /// A frame while the game is paused: the input is read as every frame (the menus take it through the GUI), and
    /// nothing that moves the world, the hero or the camera runs (its dt is 0, `0x4F5530`).
    fn paused_frame(&mut self, ctx: &mut mercs2_engine::app::Ctx) {
        self.world_shot(ctx);
        self.print_hold_trace(ctx);
        self.play_frame += 1;
        self.serve_bridge();
        let input_on = self.script_host.borrow().player().roster.local().is_none_or(|p| p.input_enabled);
        let state_mask = if self.script_host.borrow().hero_seat().is_some() {
            mercs2_engine::vehicle::controls::VEHICLE_MASK
        } else {
            mercs2_engine::onfoot::ON_FOOT_MASK
        };
        let scripted = match (&self.offscreen, self.since_play()) {
            (Some(run), Some(play)) => run.held_at(play),
            _ => Vec::new(),
        };
        let inp = mercs2_engine::input::Input { scripted: &scripted, ..*ctx.input };
        self.player_input(&inp, if input_on { state_mask } else { 0 }, input_on, ctx.mouse_delta, ctx.dt);
        self.paused_update(ctx);
    }

    /// The master update of a paused frame, once per frame as the exe runs it (one step a frame, `0x4F59AD`), so
    /// the frame's pad presses reach the pause's update once: the game states (the pause's own update reads the
    /// start button) and the scripts' pump run with a dt of 0, so events and the GUI go on and no timer moves; the
    /// sound runs on the frame's time with the game's sounds held; then the GUI's frame.
    fn paused_update(&mut self, ctx: &mut mercs2_engine::app::Ctx) {
        let ground = mercs2_engine::script_host::LentGround { havok_game: &self.runtime.havok_game, havok: &self.runtime.havok, water: &self.runtime.water };
        mercs2_engine::script_host::GameScriptHost::lend_ground(&self.script_host, &ground, || {
            mercs2_engine::script_host::pump_resident(&self.script, &self.script_host, 0.0)
        });
        // `PgSound::Update` and `PgSoundPlayer::Update` run every paused frame on the frame's time (`[0xD26394]`, `0x5FAA30`):
        // a game dt of 0 holds the game's sounds (`0x5FA9DA`, `0x607C00`) and skips the runtime pass (`0x5FAA65`).
        self.runtime.gameplay.audio().borrow_mut().set_game_pause(true);
        if let Err(e) = self.script_host.borrow_mut().update_sound_events(&mut self.runtime.havok_game, &self.runtime.havok, ctx.dt) {
            println!("[sound] the link-event queue 0x11CA560: {e}");
        }
        self.script_host.borrow().update_sound_emitters(ctx.dt);
        self.runtime.gameplay.tick_audio(ctx.dt);
        let world_settled = self.stream.as_ref().is_none_or(|s| s.borrow().settled());
        mercs2_engine::script_host::service_play_states(&self.script, &self.script_host, world_settled, ctx.dt);
        mercs2_engine::script_host::run_gui(&self.script, &self.script_host);
        self.apply_seat_changes(ctx.world);
    }

    /// `0x4E9030(dt)` (`0x5025C2`): the population lists' driver; then `0x503E20` (`0x5025CC`): the local player's
    /// anchors from the gameplay camera ([`mercs2_engine::population::local_anchors`]). `None` on a boot without a
    /// streaming world (no regions to select from). Also returns the hero's `RuntimePhysicalLink` owner (0: none).
    /// The view block is render slot 1's frustum record (`0x504400`) as the render builds it from the camera's
    /// record (`projection`, the scene's) and the gameplay camera.
    fn population_lists_and_anchors(&mut self, dt: f32, projection: Option<mercs2_engine::projection::Projection>) -> Option<(mercs2_engine::population::Anchors, u32)> {
        self.stream.as_ref()?;
        let (source, bundles) = self.population_assets.as_mut().unwrap_or_else(|| panic!("[population] a streaming world and no population assets: setup did not run"));
        let rng = self.script_host.borrow().game_rng();
        {
            let mut view = mercs2_engine::unit_assets::UnitAssetsView { bundles, source };
            let mut pop = self.runtime.population.borrow_mut();
            pop.units.tick_lists(dt, &mut view, &mut rng.borrow_mut()).unwrap_or_else(|e| panic!("[population] 0x4E9030: {e}"));
        }
        let host = self.script_host.borrow();
        let hero = host.local_character().map(|c| u32::try_from(c).expect("a character's key is 32 bits"));
        let owner = hero.and_then(|h| host.physical_links().borrow().owner_of(h)).unwrap_or(0);
        let mut views = Vec::new();
        if let Some(key) = hero {
            use mercs2_engine::population::RoadSource;
            // camera owner 0's world matrix in D3D rows: forward = the third row, eye = the fourth
            let view = self.population_view.unwrap_or_else(|| panic!("[population] 0x503E20: the hero has no gameplay camera yet; the character-position branch 0x504104 is not ported"));
            let world = view.inverse();
            let projection = projection.unwrap_or_else(|| panic!("[population] 0x504400: render slot 1 has no camera record to build its frustum from"));
            let frustum = mercs2_engine::projection::view_frustum(&projection, &world.to_cols_array()).unwrap_or_else(|e| panic!("[population] 0x856ED0: {e}"));
            let block = mercs2_engine::projection::slot_record(&projection, &frustum.frustum);
            let sw = self.stream.as_ref().expect("checked above").borrow();
            let transform = sw.roads().transform(key).map(|(pos, _)| pos);
            views.push(mercs2_engine::population::LocalView { eye: world.w_axis.truncate().to_array(), forward: world.z_axis.truncate().to_array(), link_owner: owner, key, transform, block });
        }
        let inp = mercs2_engine::population::local_anchors(&views).unwrap_or_else(|e| panic!("[population] {e}"));
        Some((inp, owner))
    }

    /// `0x4D60E0` (`0x502624`, run when `dt` > 0 or NaN, `0x5025F6`, and the byte `[0x1175D41]` is 0: both captures
    /// hold 0, its writer is not read): the deactivates' reference releases, then the select, its tail and its
    /// reference calls applied to the population lists. Logs the desired counts and the hero's link owner when they
    /// change. The desired counts are the words `0xED55B0` / `0xED55C8`, kept across frames
    /// ([`crate::ambient::Ambient::desired_people`]).
    fn population_select(&mut self, inp: &mercs2_engine::population::RegionInputs, hero_owner: u32, dt: f32) {
        if dt <= 0.0 {
            return;
        }
        let sw = self.stream.as_ref().expect("anchors are made only with a streaming world");
        let (people, vehicles) = (&mut self.ambient.desired_people, &mut self.ambient.desired_vehicles);
        let (mut ops, frame) = {
            let mut sw = sw.borrow_mut();
            let ops = sw.take_region_ops();
            let frame = sw
                .select_regions(inp, &mut self.roads, &mut self.road_queue, people, vehicles)
                .unwrap_or_else(|e| panic!("[population] 0x4D60E0: {e}"));
            (ops, frame)
        };
        ops.extend(frame.ops.iter().copied());
        if !ops.is_empty() {
            let (source, bundles) = self.population_assets.as_mut().expect("set with the streaming world");
            let mut view = mercs2_engine::unit_assets::UnitAssetsView { bundles, source };
            self.runtime.population.borrow_mut().units.apply_region_ops(&ops, &mut view).unwrap_or_else(|e| panic!("[population] region ops {ops:?}: {e}"));
            println!("[population] region references {ops:?}");
        }
        let (people, vehicles) = (self.ambient.desired_people, self.ambient.desired_vehicles);
        let now = (inp.players, people, vehicles, hero_owner);
        if frame.changed.is_some() && self.population_logged != Some(now) {
            let n = inp.players.max(0) as usize;
            println!(
                "[population] desired people {:?} vehicles {:?} ({} players); owner_of(hero) = 0x{hero_owner:08X} (look-ahead {} m)",
                &people[..n],
                &vehicles[..n],
                inp.players,
                if hero_owner != 0 { mercs2_engine::population::LOOK_AHEAD_LINKED } else { mercs2_engine::population::LOOK_AHEAD }
            );
            self.population_logged = Some(now);
        }
    }

    /// `0x675E50`: the RtAlphaAnimation list's step, every record with the frame's dt
    /// (`alpha_anim::FadeList::step_all`). A record that ends queues its delete (`0x4F30D0`) and leaves the list.
    fn step_fade_list(&self, dt: f32) {
        let host = self.script_host.borrow();
        let fades = host.fade_list();
        let queue = host.delete_queue();
        let players = host.player();
        let mut render = mercs2_engine::alpha_anim::RenderFades {
            guids: &self.guids,
            queue: &queue,
            stream: self.stream.as_deref(),
            players: &players,
        };
        fades.borrow_mut().step_all(dt, &mut render);
    }

    /// The reactor's frame ([`crate::ambient::Ambient::react`]) over the game's answers, and its orders to the bodies, in
    /// their own call after the minds' ones. The velocity of an object is that of its vehicle body: the boat's, the Havok
    /// car's chassis link, else its `ChassisBody`.
    fn react_bystanders(&mut self, ecs: &std::cell::RefCell<mercs2_core::World>, dt: f32) {
        let Some(stream) = self.stream.clone() else { return };
        let damage = self.runtime.havok_game.damage_queue.take_reactor();
        let orders = {
            let world = ecs.borrow();
            let host = self.script_host.borrow();
            let links = host.physical_links();
            let sw = stream.borrow();
            let delete_queue = host.delete_queue();
            let fades = host.fade_list();
            let rng = host.game_rng();
            self.ambient.reactor.client = host.net().borrow().mode == mercs2_engine::script_host::NetMode::Client;
            let (havok, game) = (&self.runtime.havok, &self.runtime.havok_game);
            let velocities = |key: u32| -> Option<[f32; 3]> {
                let e = sw.entity_of_key(key)?;
                if let Ok(boat) = world.get::<&mercs2_engine::vehicle::boat_havok::BoatHavok>(e) {
                    return Some(havok.motion(boat.body).linear_velocity().to_array());
                }
                if let Some(car) = game.car(key) {
                    return Some(havok.motion(car.bodies[0]).linear_velocity().to_array());
                }
                // The tank's and the helicopter's owners answer their vtable `+0x4C` with `0x430400` (PROVEN by disassembly): the
                // velocity vector at `+0x1A0` of the body at `+0x38` of the owner's link, zero with no link. The port takes the
                // body as the owner's `bodies[0]` (INFERRED: the link's body is that body, not read).
                if let Some(tank) = game.tank(key) {
                    return Some(tank.bodies.first().map_or([0.0; 3], |&b| havok.motion(b).linear_velocity().to_array()));
                }
                if let Some(heli) = game.heli(key) {
                    return Some(heli.bodies.first().map_or([0.0; 3], |&b| havok.motion(b).linear_velocity().to_array()));
                }
                world.get::<&mercs2_engine::vehicle::ChassisBody>(e).ok().map(|c| c.linvel.to_array())
            };
            let healths = |key: u32| -> Option<f32> {
                let e = self.guids.borrow().entity_of(key)?;
                world.get::<&mercs2_core::Health>(e).ok().map(|h| h.cur)
            };
            let damage_handle = game.damage_queue.handles[mercs2_engine::subscriber_queue::DAMAGE_REACTOR];
            let players_world = host.player();
            let mut street = crate::ambient::Street {
                guids: &self.guids,
                links: &links,
                players: players_world.roster.all_characters().iter().filter_map(|&c| u32::try_from(c).ok()).collect(),
                sw: &sw,
                velocities: &velocities,
                healths: &healths,
                damage_handle,
                damage,
                delete_queue: &delete_queue,
                fades: &fades,
                stream: &stream,
                players_world: &players_world,
                reports: &self.population_reports,
                orders: Vec::new(),
            };
            self.ambient.react(dt, &mut rng.borrow_mut(), &mut street);
            street.orders
        };
        if let Err(e) = mercs2_engine::minds::order_bodies(&mut ecs.borrow_mut(), &self.guids, &orders) {
            println!("[reactor] {e}");
        }
    }

    /// The population tick's block after the region select ([`crate::ambient::Ambient::tick`]): the driver `0x503020`,
    /// `0x502280`, the density `0x5051A0` through the placer, the spawn and the creator, `0x50AC20`. Its seams are the
    /// streaming world (roads, regions, the spawn worker), the population lists' draw, the RuntimePhysicalLink relation,
    /// the seats, the hero's velocity, the ground and waterline queries.
    fn ambient_frame(&mut self, ecs: &std::cell::RefCell<mercs2_core::World>, anchors: &mercs2_engine::population::Anchors, dt: f32, client: bool, net_enabled: bool) {
        let Some(stream) = self.stream.clone() else { return };
        // Read here and released before the tick: a spawn's Equipment row is written into the world.
        let world = ecs.borrow();
        let host = self.script_host.borrow();
        let links = host.physical_links();
        let characters = host.player().roster.all_characters();
        let seats = mercs2_engine::havok::ScriptSeats::of_stream(&stream.borrow())
            .with_characters(&characters)
            .unwrap_or_else(|e| panic!("[population] {e}"));
        let hero = host.local_character().map(|c| u32::try_from(c).expect("a character's key is 32 bits")).unwrap_or(0);
        let hero_ragdoll = self.runtime.havok_game.ragdolls.velocity(&self.runtime.havok, hero);
        let rng = host.game_rng();
        let delete_queue = host.delete_queue();
        let hero_vehicle = links.borrow().owner_of(hero).filter(|&v| v != 0).map(|key| {
            let sw = stream.borrow();
            let linvel = sw.entity_of_key(key).and_then(|e| world.get::<&mercs2_engine::vehicle::ChassisBody>(e).ok().map(|c| c.linvel.to_array()));
            crate::ambient::HeroVehicle { key, mode: sw.vehicle_mode(key), linvel }
        });
        let left_vehicles = self.ambient.driver.vehicles.iter().filter(|&&v| v != 0).map(|&v| (v, stream.borrow().scene_static_byte(v))).collect();
        // the road members' chassis velocities (`ChassisBody::linvel`, the body's `+0x1A0`), which the vehicle-ahead
        // query 0x551C60 reads through each member's actor (0x432740, vtable +0x4C = 0x430400)
        let member_velocities: std::collections::BTreeMap<u32, [f32; 3]> = {
            let sw = stream.borrow();
            self.ambient
                .members
                .path_members
                .rows
                .iter()
                .filter_map(|&(_, key)| Some((key, sw.entity_of_key(key).and_then(|e| world.get::<&mercs2_engine::vehicle::ChassisBody>(e).ok().map(|c| c.linvel.to_array()))?)))
                .collect()
        };
        drop(world);
        let driver = crate::ambient::GameDriver {
            links: &links,
            seats: &seats,
            hero,
            hero_velocity: self.player.velocity.to_array(),
            hero_ragdoll,
            hero_vehicle,
            left_vehicles,
            havok_game: &self.runtime.havok_game,
            havok: &self.runtime.havok,
            water: &self.runtime.water,
            reports: &self.population_reports,
        };
        let mut sw = stream.borrow_mut();
        let mut population = self.runtime.population.borrow_mut();
        let frame = crate::ambient::AmbientFrame {
            anchors,
            dt,
            sw: &mut sw,
            junctions: &mut self.roads,
            catalog: &mut population.units,
            driver: &driver,
            links: &links,
            member_velocities: &member_velocities,
            delete_queue: &delete_queue,
            rng: &mut rng.borrow_mut(),
            is_client: client,
            net_enabled,
            reports: &self.population_reports,
        };
        self.ambient.tick(frame).unwrap_or_else(|e| panic!("[population] {e}"));
    }

    /// Whether the hero's HumanStateMachine stands in `InVehicle` with one of the six enter / exit actions
    /// ([`mercs2_engine::spawn::transit_actions`]): the controller's action player poses him then
    /// ([`mercs2_engine::spawn::update_human_controllers`]: the row's clip of the vehicle's lookup, the walk on
    /// `Bone_Attach_Root`), so the seated clip's [`AnimState`] writes no palette. The clip's `opendoor` / `closedoor` events reach
    /// the door ring in [`Self::update_controllers`].
    fn hero_in_transit(&mut self, ctx: &mut mercs2_engine::app::Ctx) -> bool {
        let Some(hero_e) = self.player.entity else { return false };
        let in_transit = ctx.world.borrow().get::<&mercs2_core::HumanState>(hero_e).is_ok_and(|s| {
            s.stance == mercs2_formats::anim_select::STANCE_IN_VEHICLE && mercs2_engine::spawn::transit_actions().contains(&s.action)
        });
        if in_transit {
            let w = ctx.world.borrow();
            let stopped = w.get::<&mut AnimState>(hero_e).map(|mut a| a.playing = false);
            drop(stopped);
        }
        in_transit
    }

    /// The hero's animation in a seat ([`docs/reverse_engineer/rider_animation`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/tree/main/docs/reverse_engineer/rider_animation) of the notes repo).
    /// A rider is in the `InVehicle` stance; its seat's name and its vehicle's
    /// `VehicleAnimationSet` pick one looping clip per state (the enter and exit actions play through
    /// [`Self::hero_in_transit`])
    /// ([`mercs2_engine::riding::SeatedClips`]), and each Turn command its vehicle receives posts
    /// the driver's steering state ([`mercs2_engine::riding::Steer`]). The clips are resolved and
    /// loaded onto the hero's model when it takes the seat. A state with no clip to loop leaves
    /// the hero's clip as it is; out of the seat, the on-foot controller picks the clip again.
    fn seated_animation(&mut self, ctx: &mut mercs2_engine::app::Ctx) {
        use mercs2_engine::riding::{steers_by_sweep, SeatedClips, Steer};
        use mercs2_engine::vehicle::{Seats, Vehicle, VehicleClass, VehicleControls};
        let seat = self.script_host.borrow().hero_seat().map(|(vehicle, kind)| (vehicle, kind.to_string()));
        let Some((vehicle, kind)) = seat else {
            self.seated_anim = None;
            if let Some(hero_e) = self.player.entity {
                let _ = ctx.world.borrow_mut().remove_one::<mercs2_engine::riding::GunnerAim>(hero_e);
            }
            return;
        };
        // A vehicle or a hero that is not built yet: the seat is animated once both are.
        let Some(vehicle_e) = u32::try_from(vehicle).ok().and_then(|k| self.guids.borrow().entity_of(k)) else { return };
        let (Some(hero_e), Some(anim)) = (self.player.entity, self.human_anim.as_ref()) else { return };
        let w = ctx.world.borrow();
        let Ok(class) = w.get::<&Vehicle>(vehicle_e).map(|v| v.class) else { return };
        if self.seated_anim.as_ref().is_none_or(|s| s.vehicle != vehicle || s.kind != kind) {
            let key = u32::try_from(vehicle).expect("an entity's key");
            let template = self.guids.borrow().scene(key).map(|row| row.template).unwrap_or_else(|| panic!("[riding] vehicle 0x{key:08X} has no SceneObject row"));
            let node = w.get::<&Seats>(vehicle_e).ok().and_then(|s| s.of_type(&kind).cloned()).unwrap_or_else(|| panic!("[riding] vehicle 0x{key:08X} has no seat of type {kind:?}"));
            let mut gunner: Vec<u32> = Vec::new();
            let resolved = SeatedClips::of_seat(anim, template, node.seat.name).and_then(|clips| {
                let steers = node.seat.controller.is_some() && !steers_by_sweep(anim.vehicle_identity(template)?, class);
                Ok((clips, steers))
            });
            let clips = match resolved {
                Ok((clips, steers)) => {
                    let model = w.get::<&ModelRef>(hero_e).map(|m| m.model).unwrap_or_else(|_| panic!("[riding] the hero has no model"));
                    let mut store = self.store.borrow_mut();
                    let ma = store.models.get_mut(&model).unwrap_or_else(|| panic!("[riding] hero model 0x{model:08X} is not in the asset store"));
                    gunner = if matches!(clips.node(Steer::Zero), mercs2_engine::game_world::SeatedNode::Composite(0xE22B_6FE7)) {
                        anim.gunner_clips(template, node.seat.name).unwrap_or_else(|e| {
                            println!("[riding] LOG: the gunner tree's clips are not resolved and the gunner stands: {e}");
                            Vec::new()
                        })
                    } else {
                        Vec::new()
                    };
                    let missing: Vec<u32> = clips.all().into_iter().chain(gunner.iter().copied()).filter(|c| !ma.clips.contains_key(c)).collect();
                    if !missing.is_empty() {
                        let hier: Vec<u32> = ma.rig.iter().map(|b| b.name_hash).collect();
                        let wadpath = &self.wadpath;
                        let assets = self.clip_assets.get_or_insert_with(|| {
                            mercs2_engine::asset::AssetSource::discover(wadpath, &[]).unwrap_or_else(|e| panic!("[riding] {e}"))
                        });
                        let loaded = mercs2_engine::game_world::load_named_clips(assets.base_mut(), &hier, &missing)
                            .unwrap_or_else(|e| panic!("[riding] seat 0x{:08X} of template 0x{template:08X}: {e}", node.seat.name));
                        ma.clips.extend(loaded.into_iter().map(|c| (c.name_hash, c)));
                    }
                    println!(
                        "[riding] hero in seat 0x{:08X} of template 0x{template:08X}: {:08X?}{}",
                        node.seat.name,
                        clips.0,
                        if steers { ", steering states" } else { "" }
                    );
                    Some((clips, steers))
                }
                Err(e) => {
                    eprintln!("[riding] hero in seat 0x{:08X} of template 0x{template:08X}: no seat animation: {e}", node.seat.name);
                    None
                }
            };
            self.seated_anim = Some(SeatedAnim { vehicle, kind, clips, gunner });
        }
        let Some(SeatedAnim { clips: Some((clips, steers)), gunner, .. }) = &self.seated_anim else { return };
        // The Turn record's value, positive left, which the steering state is posted from
        // (`FUN_005402B0`, `FUN_00540370`): the boat's actor holds it as it comes; a car's drive
        // object holds it negated and clamped, which keeps its band. Helicopters and jets receive no
        // Turn command.
        let steer = match (steers, w.get::<&VehicleControls>(vehicle_e)) {
            (true, Ok(c)) => match class {
                VehicleClass::Boat => Steer::of_turn(c.boat_turn),
                VehicleClass::Car | VehicleClass::Bike | VehicleClass::Tank => Steer::of_turn(-c.turn),
                VehicleClass::Helicopter | VehicleClass::Jet => Steer::Zero,
            },
            _ => Steer::Zero,
        };
        // Without the tree's clips the seat plays `gunner_idle_fb` (the tree's idle node, index 3).
        let gunner_idle = gunner.get(mercs2_engine::riding::GUNNER_IDLE_NODE).copied();
        // The gunner tree's mixers (`0x7423D0`) take the turret's yaw and pitch: the hero is posed by `riding::gunner_palette`.
        // The record's pitch is above 0 with the barrel up, the bone's below 0.
        let gun_aim = match (&self.turret_aim, gunner.len() >= 4) {
            (Some((v, aim)), true) if *v == vehicle => Some((aim.gun_yaw, -aim.gun_pitch)),
            (None, true) => Some((0.0, 0.0)),
            _ => None,
        };
        if let Some((yaw, pitch)) = gun_aim {
            let clips4 = [gunner[0], gunner[1], gunner[2], gunner[mercs2_engine::riding::GUNNER_IDLE_NODE]];
            let idle_time = w.get::<&mercs2_engine::riding::GunnerAim>(hero_e).map_or(0.0, |g| g.idle_time);
            drop(w);
            let _ = ctx.world.borrow_mut().insert_one(hero_e, mercs2_engine::riding::GunnerAim { clips: clips4, yaw, pitch, idle_time });
            return;
        }
        let Some(want) = clips.clip(steer).or(gunner_idle) else { return };
        let Ok(mut a) = w.get::<&mut AnimState>(hero_e) else { return };
        if a.clip != want || !a.playing {
            a.prev_clip = a.clip;
            a.prev_time = a.time;
            a.blend = 0.0;
            a.time = 0.0;
            a.speed = 1.0;
            a.clip = want;
            a.playing = true;
        }
    }

    /// What the scripts asked of people since the last frame (`Human.SetState`, `Knockdown`, `DoAction`), in order: the
    /// setter `0x68CC00` of the guid's HumanStateMachine ([`mercs2_engine::spawn::hsm_set_state`], its record into the
    /// transition queue `0x122ECE8`), or the message `{guid, hash(action), 0}` into the AI message ring (`0x423D10`),
    /// whose HumanStateMachine reader the step runs. A guid with no HumanStateMachine is passed over, as the exe's
    /// lookup `0x520EF0` miss does (`0x5BD83F`, `0x5BD905`).
    fn human_script_commands(&mut self, ctx: &mut mercs2_engine::app::Ctx) {
        use mercs2_engine::script_host::HumanCommand;
        let commands = self.script_host.borrow_mut().take_human_commands();
        if commands.is_empty() {
            return;
        }
        for c in commands {
            let (HumanCommand::SetState { guid, .. } | HumanCommand::Knockdown { guid, .. } | HumanCommand::Action { guid, .. } | HumanCommand::Emote { guid, .. }) = c;
            let Ok(key) = u32::try_from(guid) else { continue };
            if let HumanCommand::Emote { call, .. } = c {
                if let Some(m) = mercs2_engine::emote::human_emote(&mut ctx.world.borrow_mut(), key, &call) {
                    if !self.runtime.havok_game.ai_ring.post(m) {
                        eprintln!("[action] the AI message ring dropped the post {m:08X?}");
                    }
                }
                continue;
            }
            let w = ctx.world.borrow();
            let setter = match c {
                HumanCommand::Emote { .. } => continue,
                HumanCommand::Action { event, .. } => {
                    if self.action_logged.insert("human 0x532DE0".to_string()) {
                        eprintln!("[unported] 0x00532DE0 Human.DoAction publishes a RuntimeAnimationParams record (0x17BF428) for the animation system (stream anim); the ring message goes on");
                    }
                    if !self.runtime.havok_game.ai_ring.post([key, event, 0]) {
                        eprintln!("[action] the AI message ring dropped the post {{0x{key:08X}, 0x{event:08X}, 0}}");
                    }
                    continue;
                }
                HumanCommand::SetState { stance, action, .. } => (stance, action),
                HumanCommand::Knockdown { .. } => (mercs2_engine::spawn::DEFAULT_STANCE, 0x9C9F_3F13),
            };
            let Some(e) = self.guids.borrow().entity_of(key).filter(|&e| w.get::<&mercs2_core::HumanState>(e).is_ok()) else { continue };
            if let Err(err) = mercs2_engine::spawn::hsm_set_state(&w, &mut self.runtime.havok_game.transition_queue, e, key, setter.0, setter.1) {
                if self.action_logged.insert(format!("human setter {err}")) {
                    eprintln!("[action] {err}; the state is not set");
                }
            }
        }
    }

    /// The hero's action step: the weapon code's posts `{person, action, third}` (`0x423D10`: the reload body, the weapon
    /// change's stow and equip, the jump) go into the AI message ring, whose HumanStateMachine reader makes each the person's
    /// action; the controller plays its ActionTable row on the upper body (or the whole body) and posts `Complete`. What the
    /// weapon owner does on the hero's transitions and on the clip's events follows ([`Self::hero_weapon_transition`],
    /// [`Self::weapon_clip_event_step`]).
    fn hero_actions(&mut self, ctx: &mut mercs2_engine::app::Ctx) {
        use mercs2_engine::combat::reload;
        let Some(_hero_e) = self.player.entity else { return };
        let character = self.script_host.borrow().local_character().and_then(|c| u32::try_from(c).ok()).unwrap_or(0);
        if let Some(height) = self.pending_fall.take() {
            self.land(&ctx.world.borrow(), height);
        }
        // `Weapon.Reload(guid, true)`: the reload body's instant branch over each asked weapon (`0x247CC20(guid, 1)`).
        let asked = self.script_host.borrow_mut().take_weapon_reloads();
        for key in asked {
            let players = self.script_host.borrow().player().roster.iter().filter(|p| p.viewport != -1).count() as u32;
            let guids = self.guids.clone();
            let w = ctx.world.borrow();
            let mut ports = reload::ReloadPorts::default();
            let mut reported = std::mem::take(&mut self.mapper_reported);
            let r = self.runtime.gameplay.with_fire_host(&w, players, |host| {
                let mut weapons = mercs2_engine::onfoot::EcsMapperWeapons { world: &w, guids: &guids, host, reported: &mut reported };
                mercs2_engine::onfoot::on_records(&mut weapons, key, |r, h| reload::reload(key, true, r, h, &mut ports))
            });
            self.mapper_reported = reported;
            match r {
                Ok(_) => {}
                Err(e) => {
                    if self.action_logged.insert(format!("luareload {e}")) {
                        eprintln!("[weapons] Weapon.Reload(0x{key:08X}, true): {e}");
                    }
                }
            }
            for u in ports.unported {
                if self.mapper_reported.insert(u.address) {
                    println!("[unported] 0x{:08X} reload: {}", u.address, u.what);
                }
            }
        }
        // The posted actions `{person, action, third}` (`0x423D10`) go into the AI message ring `0x12476F0`, as the exe's
        // posters put them: its HumanStateMachine reader turns each into the person's next action (`hsm_ring_reader`), the
        // controller plays that action's row, and posts `Complete` into the same ring when the clip has ended.
        let posts = std::mem::take(&mut self.reload_ports.posts);
        self.reload_ports.magazine.clear();
        for m in posts {
            if !self.runtime.havok_game.ai_ring.post(m) {
                eprintln!("[action] the AI message ring dropped the post {{0x{:08X}, 0x{:08X}, 0x{:08X}}}", m[0], m[1], m[2]);
            }
        }
        // The state transitions the weapon owner's reader `0x51CFF0` took (INFERRED to reach `FUN_0051C200`), and the clip
        // events the people's actions queued (`FUN_0051B1E0`).
        for r in self.runtime.havok_game.transition_queue.take_weapon_records() {
            self.weapons_shown_for_action(ctx.world, &r, r.guid == character);
            if r.guid == character {
                self.hero_weapon_transition(ctx, &r);
            } else {
                self.agent_weapon_transition(ctx, &r);
            }
            self.dead_mans_weapon(&r);
        }
        let events = std::mem::take(&mut self.weapon_clip_events);
        if !events.is_empty() {
            self.weapon_clip_event_step(ctx, character, &events);
        }
    }

    /// The hero's thrown secondary: the press takes one from the count (`RuntimeWeapon +0x24`, 9 to 8 at the press in the
    /// recording) and posts the event GrabGrenade to the hero's state machine (the Grab action, then Hold while the key is
    /// down); the release posts ThrowGrenadeRun or ThrowGrenadeIdle (`0x5192F0`: [`Self::owner_runs`]) with the ActionDirection
    /// of the aim against the hero's heading, and the throw clip's `releasegrenade` event lets the prop go
    /// ([`Self::grenade_clip_event`]).
    fn hero_throw(&mut self, ctx: &mut mercs2_engine::app::Ctx, t: mercs2_engine::onfoot::ThrowEvent) {
        use mercs2_engine::onfoot::ThrowEvent;
        match t {
            ThrowEvent::Press { weapon } => {
                println!("[grenade] press: weapon 0x{weapon:08X}");
                self.grenade_weapon = weapon;
                self.grenade_throw_pending = None;
                self.hero_post(mercs2_engine::combat::thrown::EVENT_GRAB);
            }
            ThrowEvent::Release { weapon, speed, dir } => {
                use mercs2_engine::combat::thrown;
                println!("[grenade] release: weapon 0x{weapon:08X} speed {speed:.2} dir ({:.3}, {:.3}, {:.3})", dir.x, dir.y, dir.z);
                // `0x5192F0`'s direction bands (PROVEN, listing `0x51946E`..`0x5194C8`, handover 6F "Main's review"): the signed angle
                // `d` = the hero's yaw (`0x823BC0` of its orientation) + `atan2(-x, z)` of the throw direction (`param+0xC`, `+0x14`),
                // wrapped to +-pi (`0x407840`). Front when |d| < 60 degrees, else Back when |d| > 120, else Left when d < 0, else Right.
                let hero_rotation = {
                    let w = ctx.world.borrow();
                    self.player.entity.and_then(|e| w.get::<&mercs2_core::Transform>(e).ok().map(|t| t.rotation))
                };
                let yaw = hero_rotation.map_or(0.0, |q| {
                    let s = 2.0 / (q.x * q.x + q.y * q.y + q.z * q.z + q.w * q.w);
                    (s * (q.x * q.z + q.y * q.w)).atan2(s * (q.z * q.z + q.w * q.w) - 1.0)
                });
                let tau = std::f32::consts::TAU;
                let raw = yaw + (-dir.x).atan2(dir.z);
                let d = raw - ((raw + std::f32::consts::PI) / tau).floor() * tau;
                let sixty = 60.0_f32.to_radians();
                let direction = if d.abs() < sixty {
                    0xE4D5_3DF6
                } else if d.abs() > 2.0 * sixty {
                    0xE490_C918
                } else if d < 0.0 {
                    0x25F2_11AE
                } else {
                    0x1CA1_1CDD
                };
                println!("[grenade] throw band: yaw {:.1} dir-angle {:.1} d {:.1} deg -> 0x{direction:08X}", yaw.to_degrees(), (-dir.x).atan2(dir.z).to_degrees(), d.to_degrees());
                if let Some(e) = self.player.entity {
                    let w = ctx.world.borrow();
                    let set = w.get::<&mut mercs2_engine::spawn::AnimationParams>(e).map(|mut p| p.action_direction = direction).is_ok();
                    drop(w);
                    if !set {
                        let params = mercs2_engine::spawn::AnimationParams { action_direction: direction, ..Default::default() };
                        if let Err(err) = ctx.world.borrow_mut().insert_one(e, params) {
                            eprintln!("[grenade] the throw direction was not given to the hero: {err}");
                        }
                    }
                }
                match &mut self.grenade_in_hand {
                    Some(h) => h.1 = Some(dir * speed),
                    None => self.grenade_throw_pending = Some(dir * speed),
                }
                self.hero_post(if self.owner_runs() { thrown::EVENT_THROW_RUN } else { thrown::EVENT_THROW_IDLE });
            }
        }
    }

    /// The clip events of the hero's grenade actions. `createexplosiveprop` (`0x51B91D`, 0.01 s into Grab): the grenade
    /// appears in the hand, on the hardpoint the weapon's row names (`bone_attach_lhand` for the Grenade), and its fuse starts. `releasegrenade` (`0x51BA1C`, 0.23 / 0.26 s into
    /// Throw): it leaves the hand where the hand is, with the launch velocity of the key's release. A throw whose prop
    /// the event finds not yet made makes it there first.
    fn grenade_clip_event(&mut self, ctx: &mut mercs2_engine::app::Ctx, name: u32) {
        use mercs2_engine::combat::thrown;
        let (Some(stream), Some(hero)) = (self.stream.clone(), self.player.entity) else { return };
        let Some(owner) = self.guids.borrow().key_of(hero) else { return };
        let pos = self.player.pos.to_array();
        if name == thrown::CLIP_CREATE_EXPLOSIVE_PROP && self.grenade_in_hand.is_none() {
            if !self.take_one_grenade(ctx, hero, self.grenade_weapon) {
                return;
            }
            let made = stream.borrow_mut().hold_object(&mut ctx.world.borrow_mut(), thrown::GRENADE_PROJECTILE, owner, self.grenade_weapon, pos);
            match made {
                Ok(Some(key)) => {
                    println!("[grenade] 0x{key:08X} appears in the hand");
                    self.grenade_in_hand = Some((key, self.grenade_throw_pending.take()));
                }
                Ok(None) => println!("[grenade] the spawn of the thrown object dropped its key"),
                Err(e) => eprintln!("[grenade] the thrown object was not made: {e}"),
            }
        } else if name == thrown::CLIP_RELEASE_GRENADE {
            let Some((key, Some(v))) = self.grenade_in_hand else {
                println!("[grenade] releasegrenade with nothing thrown in the hand");
                return;
            };
            self.grenade_in_hand = None;
            let let_go = stream.borrow_mut().release_object(&mut ctx.world.borrow_mut(), key, owner, v.to_array());
            match let_go {
                Ok(Some(at)) => println!("[grenade] 0x{key:08X} leaves the hand at ({:.2}, {:.2}, {:.2}) with ({:.2}, {:.2}, {:.2})", at[0], at[1], at[2], v.x, v.y, v.z),
                Ok(None) => println!("[grenade] 0x{key:08X} was not held"),
                Err(e) => eprintln!("[grenade] 0x{key:08X} was not let go: {e}"),
            }
        }
    }

    /// `0x51A260`'s count, before it makes the prop: a count of 0 leaves without one (`0x51A2E8`..`0x51A2EB`); otherwise the
    /// count falls by one (`0x51A2F1`..`0x51A2F4`). An owner with a CheatInfiniteAmmo row (`0x51A2D5`, `0x520EF0` on `0xDF9B10`)
    /// or a WeaponThrown row whose `+4` (MaxAmmoReserve) is -1 (`0x51A2DE`) skips both the zero test and the decrement
    /// (`jne` / `je` to `0x51A2F8`).
    fn take_one_grenade(&self, ctx: &mercs2_engine::app::Ctx, owner: mercs2_core::Entity, weapon: u32) -> bool {
        let Some(stream) = self.stream.as_ref() else { return false };
        let w = ctx.world.borrow();
        match stream.borrow().weapon_thrown_infinite(weapon) {
            Ok(true) => return true,
            Ok(false) if w.get::<&mercs2_engine::combat::CheatInfiniteAmmo>(owner).is_ok() => return true,
            Ok(false) => {}
            Err(e) => {
                eprintln!("[grenade] createexplosiveprop: 0x{weapon:08X}'s WeaponThrown row was not read: {e}");
                return false;
            }
        }
        let Some(e) = self.guids.borrow().entity_of(weapon) else { return false };
        let Ok(mut rw) = w.get::<&mut mercs2_engine::combat::components::RuntimeWeapon>(e) else { return false };
        if rw.reserve == 0 {
            println!("[grenade] createexplosiveprop: weapon 0x{weapon:08X} has none left (0x51A2E8): no prop");
            return false;
        }
        rw.reserve -= 1;
        println!("[grenade] createexplosiveprop: weapon 0x{weapon:08X} count now {}", rw.reserve);
        true
    }

    /// [`Self::grenade_clip_event`] for everyone but the hero: what he throws is his weapon's AmmoTemplate, and it leaves his
    /// hand the way and as fast as his mind gave the weapon (`RuntimeWeapon +0x0C`, `+0x28`).
    fn agent_grenade_event(&mut self, ctx: &mut mercs2_engine::app::Ctx, guid: u32, name: u32) {
        use mercs2_engine::combat::{components, thrown};
        let Some(stream) = self.stream.clone() else { return };
        let Some(person) = self.guids.borrow().entity_of(guid) else { return };
        let held = stream.borrow().holding(guid);
        let done = if name == thrown::CLIP_CREATE_EXPLOSIVE_PROP {
            let (weapon, pos) = {
                let w = ctx.world.borrow();
                let weapon = w.get::<&components::RuntimeInventory>(person).ok().and_then(|i| i.equipped_secondary).and_then(|e| self.guids.borrow().key_of(e));
                (weapon, w.get::<&mercs2_core::Transform>(person).ok().map(|t| t.translation.to_array()))
            };
            let (Some(weapon), Some(pos), None) = (weapon, pos, held) else { return };
            if !self.take_one_grenade(ctx, person, weapon) {
                return;
            }
            let template = stream.borrow().thrown_template(weapon);
            template.and_then(|t| stream.borrow_mut().hold_object(&mut ctx.world.borrow_mut(), t, guid, weapon, pos)).map(|key| {
                println!("[grenade] 0x{guid:08X} has 0x{:08X} in his hand", key.unwrap_or(0));
            })
        } else {
            let Some(key) = held else { return };
            let velocity = {
                let w = ctx.world.borrow();
                let weapon = w.get::<&components::RuntimeInventory>(person).ok().and_then(|i| i.equipped_secondary);
                weapon.and_then(|e| w.get::<&components::RuntimeWeapon>(e).ok().map(|r| mercs2_core::glam::Vec3::from(r.aim_dir) * f32::from_bits(r.parent)))
            };
            let Some(v) = velocity else { return };
            let let_go = stream.borrow_mut().release_object(&mut ctx.world.borrow_mut(), key, guid, v.to_array());
            let_go.map(|at| println!("[grenade] 0x{guid:08X} throws 0x{key:08X} from {at:.2?} with {:.2?}, {:.2} m/s", v.to_array(), v.length()))
        };
        if let Err(e) = done {
            eprintln!("[grenade] 0x{guid:08X}: {e}");
        }
    }

    /// The thrown objects' frame: the fuses count down ([`mercs2_engine::game_world::StreamingWorld::step_fuses`]).
    fn step_throws(&mut self, ctx: &mut mercs2_engine::app::Ctx) {
        let Some(stream) = self.stream.clone() else { return };
        let dt = ctx.time.dt;
        let fused = stream.borrow_mut().step_fuses(&mut ctx.world.borrow_mut(), dt);
        match fused {
            Ok(gone) => {
                for key in gone {
                    self.runtime.gameplay.delete_entity(key);
                }
            }
            Err(e) => eprintln!("[grenade] a fuse could not go off: {e}"),
        }
    }

    /// The key of the weapon `guid` is using (RuntimeInventory `+0x20`), 0 for none.
    fn weapon_in_use(&self, world: &mercs2_core::World, guid: u32) -> u32 {
        let guids = self.guids.borrow();
        guids
            .entity_of(guid)
            .and_then(|e| world.get::<&mercs2_engine::combat::components::RuntimeInventory>(e).ok().and_then(|i| i.weapon_in_use))
            .and_then(|e| guids.key_of(e))
            .unwrap_or(0)
    }

    /// `FUN_0051C200` on an action that ends a reload of `weapon`: by `Complete` it ends ([`reload::on_action_end`]), by any
    /// other it is cancelled (`0x51C81E`).
    fn reload_transition(&mut self, ctx: &mut mercs2_engine::app::Ctx, r: &mercs2_engine::subscriber_queue::StateTransition, weapon: u32) {
        use mercs2_engine::combat::reload::{self, ACTION_RELOAD_IDLE, ACTION_RELOAD_RUN};
        let is_reload = |a: u32| a == ACTION_RELOAD_IDLE || a == ACTION_RELOAD_RUN;
        if !is_reload(r.old_action) || is_reload(r.action) {
            return;
        }
        let players = self.script_host.borrow().player().roster.iter().filter(|p| p.viewport != -1).count() as u32;
        let guids = self.guids.clone();
        let ended = r.word_14 == mercs2_engine::spawn::EVENT_COMPLETE;
        let w = ctx.world.borrow();
        let mut reported = std::mem::take(&mut self.mapper_reported);
        let res = self.runtime.gameplay.with_fire_host(&w, players, |host| {
            let mut weapons = mercs2_engine::onfoot::EcsMapperWeapons { world: &w, guids: &guids, host, reported: &mut reported };
            mercs2_engine::onfoot::on_records(&mut weapons, weapon, |rec, _| {
                if ended {
                    reload::on_action_end(weapon, rec.weapon, rec.inventory);
                } else {
                    reload::on_cancel(rec.weapon, rec.inventory);
                }
                Ok(())
            })
        });
        self.mapper_reported = reported;
        match res {
            Ok(_) if ended => println!("[action] 0x{:08X}'s action 0x{:08X} ended", r.guid, r.old_action),
            Ok(_) => println!("[action] 0x{:08X}'s reload 0x{:08X} cancelled by action 0x{:08X}", r.guid, r.old_action, r.action),
            Err(e) => {
                if self.action_logged.insert(format!("reloadend {e}")) {
                    eprintln!("[weapons] the end of action 0x{:08X} could not act on weapon 0x{weapon:08X}: {e}", r.old_action);
                }
            }
        }
    }

    /// `0x51C140`, the first thing `FUN_0051C200` does with a person's transition: while the flag byte `+0x20` of his current action's
    /// record is set (`KnockDown`, `KnockedDown` / `Idle`, `Getup`, ..) his inventory's visibility word `+0x28` is 1 and the weapons he
    /// carries are not drawn; with the byte clear it is 0 and they are again. A locked inventory (`+0x2C & 8`) keeps what it has. The
    /// hero's transitions in a vehicle are left to [`Self::hide_weapons_for_gun_seat`] and [`Self::unmount_gun`].
    /// Not ported, logged once: the word 2 (`0x51C1D2`, RTHuman `+0x3E` bit 0 with the byte clear), for which `0x529C00` also hides a
    /// primary that is not the equipped one (`0x2466C5D`..`0x2466C91`).
    fn weapons_shown_for_action(&mut self, world: &std::cell::RefCell<mercs2_core::World>, r: &mercs2_engine::subscriber_queue::StateTransition, hero: bool) {
        use mercs2_engine::combat::components::{RuntimeInventory, WeaponVisibility};
        if hero && r.stance == mercs2_formats::anim_select::STANCE_IN_VEHICLE {
            return;
        }
        let (Some(stream), Some(entity)) = (self.stream.clone(), self.guids.borrow().entity_of(r.guid)) else { return };
        let w = world.borrow();
        let hidden = w.get::<&mercs2_engine::player::state_table::HsmRecords>(entity).ok().and_then(|s| s.current_action().and_then(|a| a.byte(0x20).ok())).unwrap_or(0) != 0;
        if !hidden && w.get::<&mercs2_core::RtHuman>(entity).is_ok_and(|h| h.flags_3e & 1 != 0) && self.action_logged.insert("0x51C1D2".into()) {
            println!("[unported] 0x0051C1D2 man 0x{:08X} has RTHuman +0x3E bit 0, his weapons' visibility word would be 2; taken as 0", r.guid);
        }
        let word = WeaponVisibility(u32::from(hidden));
        let Ok(mut inv) = w.get::<&mut RuntimeInventory>(entity) else { return };
        if inv.flags.locked() || inv.weapon_visibility == word {
            return;
        }
        inv.weapon_visibility = word;
        let mut sw = stream.borrow_mut();
        if !hidden {
            for key in self.action_hidden.remove(&r.guid).unwrap_or_default() {
                sw.set_visible(key, true);
            }
            return;
        }
        let carried: Vec<u32> = {
            let guids = self.guids.borrow();
            [inv.equipped_primary, inv.equipped_secondary, inv.last_primary, inv.last_secondary].into_iter().flatten().filter_map(|e| guids.key_of(e)).collect()
        };
        for key in carried {
            if !sw.is_hidden(key) {
                sw.set_visible(key, false);
                self.action_hidden.entry(r.guid).or_default().push(key);
            }
        }
    }

    /// `FUN_0051C200` for everyone but the hero: the end of a reload, then [`mercs2_engine::minds::action_began`].
    fn agent_weapon_transition(&mut self, ctx: &mut mercs2_engine::app::Ctx, r: &mercs2_engine::subscriber_queue::StateTransition) {
        let Some(entity) = self.guids.borrow().entity_of(r.guid) else { return };
        let weapon = self.weapon_in_use(&ctx.world.borrow(), r.guid);
        self.reload_transition(ctx, r, weapon);
        let players = self.script_host.borrow().player().roster.iter().filter(|p| p.viewport != -1).count() as u32;
        let guids = self.guids.clone();
        let w = ctx.world.borrow();
        let mut reported = std::mem::take(&mut self.mapper_reported);
        let done = self.runtime.gameplay.with_fire_host(&w, players, |host| {
            let mut weapons = mercs2_engine::onfoot::EcsMapperWeapons { world: &w, guids: &guids, host, reported: &mut reported };
            mercs2_engine::minds::action_began(&w, &mut weapons, entity, r.guid)
        });
        self.mapper_reported = reported;
        if let Err(e) = done {
            println!("[mind] 0x{:08X}'s weapon at action 0x{:08X}: {e}", r.guid, r.action);
        }
    }

    /// `FUN_0051C200`'s dispatch on the new action of any person's transition (`0x51C689`): `Dead` `0x5B50C577`, `Die` `0x9E33AD21` and
    /// `DieAnimatedRagdoll` `0xD87391B3` make a person who is not a player drop his equipped primary
    /// ([`GameScriptHost::drop_dead_mans_weapon`], `0x51C7AB..0x51C7D1`).
    fn dead_mans_weapon(&mut self, r: &mercs2_engine::subscriber_queue::StateTransition) {
        if !matches!(r.action, 0x5B50_C577 | 0x9E33_AD21 | 0xD873_91B3) {
            return;
        }
        match self.script_host.borrow_mut().drop_dead_mans_weapon(r.guid) {
            Ok(true) => println!("[weapons] man 0x{:08X} (action 0x{:08X}) dropped his weapon (0x528250)", r.guid, r.action),
            Ok(false) => {}
            Err(e) => eprintln!("[weapons] man 0x{:08X}'s drop (action 0x{:08X}) did not run: {e}", r.guid, r.action),
        }
    }

    /// The weapon owner's handler for the hero's state transition `r` (`FUN_0051C200`): a reload that ends by `Complete` ends
    /// ([`reload::on_action_end`]); a reload that another action replaces is cancelled (`0x51C81E`); the weapon change's pending
    /// action begins or is left behind ([`WeaponSwitchStep::ActionBegin`]). INFERRED: the transition record is how the handler
    /// learns of the action; its end is the record `Complete` makes.
    fn hero_weapon_transition(&mut self, ctx: &mut mercs2_engine::app::Ctx, r: &mercs2_engine::subscriber_queue::StateTransition) {
        use mercs2_engine::combat::reload::{ACTION_RELOAD_IDLE, ACTION_RELOAD_RUN};
        use mercs2_engine::script_host::WeaponSwitchStep;
        let is_reload = |a: u32| a == ACTION_RELOAD_IDLE || a == ACTION_RELOAD_RUN;
        println!("[action] hero action 0x{:08X} (was 0x{:08X}, event 0x{:08X})", r.action, r.old_action, r.word_14);
        self.reload_transition(ctx, r, self.hero_weapon);
        if !is_reload(r.old_action) {
            // The weapon the action begins on: the in-use one.
            self.hero_weapon = self.weapon_in_use(&ctx.world.borrow(), r.guid);
        }
        self.hero_action = r.action;
        self.weapon_switch_step(ctx, WeaponSwitchStep::ActionBegin(r.action));
    }

    /// The clip events of the people's action clips, in order (`FUN_0051B1E0`), each on the weapon its person uses: the
    /// magazine events, `reloadweapon` (the refill), and for the hero (`character`) `stowweaponright` (the holster commit
    /// `0x527670`) and `equipweaponright` / `equipweaponleft` (`0x52A170`). The sounds
    /// went to the translator with the controller pass.
    fn weapon_clip_event_step(&mut self, ctx: &mut mercs2_engine::app::Ctx, character: u32, events: &[mercs2_engine::anim::graph::QueuedClipEvent]) {
        use mercs2_engine::combat::reload::{self, CLIP_RELOADWEAPON};
        use mercs2_engine::combat::switch;
        use mercs2_engine::script_host::WeaponSwitchStep;
        let mut ports = reload::ReloadPorts::default();
        let players = self.script_host.borrow().player().roster.iter().filter(|p| p.viewport != -1).count() as u32;
        let guids = self.guids.clone();
        let mut steps = Vec::new();
        let mut grenade_events = Vec::new();
        for e in events {
            let (name, hero) = (e.b, e.guid == character);
            let w = ctx.world.borrow();
            let weapon = if hero { self.hero_weapon } else { self.weapon_in_use(&w, e.guid) };
            if hero {
                println!("[action] clip event 0x{name:08X} (category 0x{:08X})", e.a);
            }
            match name {
                switch::CLIP_STOW_WEAPON_RIGHT | switch::CLIP_STOW_88B9740D | switch::CLIP_EQUIP_WEAPON_RIGHT | switch::CLIP_EQUIP_WEAPON_LEFT if !hero => {
                    if self.mapper_reported.insert(0x0052_7670) {
                        println!("[unported] 0x00527670 (and 0x52A170) 0x{:08X}, who is no player, changes his weapon: only the hero's change is built", e.guid);
                    }
                }
                CLIP_RELOADWEAPON => {
                    let mut reported = std::mem::take(&mut self.mapper_reported);
                    let r = self.runtime.gameplay.with_fire_host(&w, players, |host| {
                        let mut weapons = mercs2_engine::onfoot::EcsMapperWeapons { world: &w, guids: &guids, host, reported: &mut reported };
                        mercs2_engine::onfoot::on_records(&mut weapons, weapon, |r, h| reload::on_reloadweapon(r, weapon, h, &mut ports))
                    });
                    self.mapper_reported = reported;
                    if let Err(e) = r {
                        if self.action_logged.insert(format!("reloadweapon {e}")) {
                            eprintln!("[weapons] the reloadweapon event could not act on weapon 0x{weapon:08X}: {e}");
                        }
                    }
                }
                mercs2_engine::combat::thrown::CLIP_CREATE_EXPLOSIVE_PROP | mercs2_engine::combat::thrown::CLIP_RELEASE_GRENADE => grenade_events.push((e.guid, name)),
                switch::CLIP_STOW_WEAPON_RIGHT | switch::CLIP_STOW_88B9740D => steps.push(WeaponSwitchStep::Commit),
                switch::CLIP_EQUIP_WEAPON_RIGHT | switch::CLIP_EQUIP_WEAPON_LEFT => steps.push(WeaponSwitchStep::FinishEquip),
                _ => {
                    let we = guids.borrow().entity_of(weapon);
                    if let Some(Ok(mut rw)) = we.map(|we| w.get::<&mut mercs2_engine::combat::components::RuntimeWeapon>(we)) {
                        reload::on_magazine_event(weapon, name, &mut rw, &mut ports);
                    }
                }
            }
        }
        for (weapon, event) in ports.magazine {
            println!("[action] magazine event 0x{event:08X} on weapon 0x{weapon:08X}");
            match event {
                reload::CLIP_EJECT_MAG => self.switch_magazine(ctx, weapon, false),
                reload::CLIP_SHOW_MAG => self.switch_magazine(ctx, weapon, true),
                _ => {
                    if self.mapper_reported.insert(0x0051_9C50) {
                        println!("[unported] 0x00519C50 magazine: the placements of weaponcreatemag / weapondestroymag (the magazine in the hand at bone_attach_lhand, its release) are not built");
                    }
                }
            }
        }
        for u in ports.unported {
            if self.mapper_reported.insert(u.address) {
                println!("[unported] 0x{:08X} reload: {}", u.address, u.what);
            }
        }
        for step in steps {
            self.weapon_switch_step(ctx, step);
        }
        for (guid, name) in grenade_events {
            if guid == character {
                self.grenade_clip_event(ctx, name);
            } else {
                self.agent_grenade_event(ctx, guid, name);
            }
        }
    }

    /// `0x51DB20(hero)`: [`mercs2_engine::combat::reload::owner_runs`] on the hero's gait index (the RTHuman `+0x3C` bits 2-4
    /// byte; Still 0, Walk 1, then jog / run / sprint) and the hero's stance (Crouched while the state graph holds it: the mapper's `Crouch` / `Stand` posts).
    fn owner_runs(&self) -> bool {
        let stance = if self.player.crouched { mercs2_engine::combat::reload::STANCE_CROUCHED } else { 0 };
        mercs2_engine::combat::reload::owner_runs(self.player.gait as u8, stance)
    }

    /// The hero's landing `0x42AD40` after a fall of `height` metres: the kind-7 record `{guid, 7, height}` (`0x410DB0`) and its
    /// reader's arm `0x4B1ED0` ([`mercs2_engine::combat::fall`]): the damage message through the post `0x406170`, and the
    /// event `FallImpactLight` / `FallImpactHeavy` for the hero's state machine unless his action is in the full ragdoll mode.
    /// Not modelled: the player-record gate `0x6CDB70` (`+0x5C` 1 or 2 returns first), a SecuROM stub; the pump's delay (the
    /// exe drains the ring in `0x4B1330`, the port reads the record in the frame it is made); the swims (the port's swim
    /// posts no landing); landings of people other than the hero (no ported physics actor holds `+0x180`).
    fn land(&mut self, world: &mercs2_core::World, height: f32) {
        use mercs2_engine::combat::fall::{fall_impact, RAGDOLL_FULL};
        let physics = *self.player.physics();
        println!(
            "[fall] hero lands after {height:.2} m (FallDistance light {} heavy {} death {}, FallDamage light {} heavy {})",
            physics.fall_distance_light, physics.fall_distance_heavy, physics.fall_distance_death, physics.fall_damage_light, physics.fall_damage_heavy
        );
        let Some(impact) = fall_impact(&physics, height) else { return };
        let character = self.script_host.borrow().local_character().and_then(|c| u32::try_from(c).ok()).unwrap_or(0);
        if self.action_logged.insert("fall 0x6CDB70".to_string()) {
            println!("[unported] 0x006CDB70 the player record whose +0x5C of 1 or 2 returns before a fall damages the hero is a SecuROM stub, not read; the fall damages as if it were another value");
        }
        let message = mercs2_engine::combat::fall::fall_message(character, &impact);
        println!("[fall] hero 0x{character:08X}: damage {} event {:08X?}", impact.damage, impact.event);
        if let Err(e) = self.runtime.havok_game.post_damage_message(message) {
            eprintln!("[fall] the damage message of the hero's landing: {e}");
        }
        let full_ragdoll = self.player.entity.and_then(|e| world.get::<&mercs2_engine::player::state_table::HsmRecords>(e).ok().and_then(|h| h.current_action().map(|a| a.ragdoll))) == Some(RAGDOLL_FULL);
        if let (Some(event), false) = (impact.event, full_ragdoll) {
            self.hero_post(event);
        }
    }

    /// Post the action `action` for the hero into the AI message ring at the next action step (`FUN_00423D10`: `{character, action, 0}`).
    fn hero_post(&mut self, action: u32) {
        let character = self.script_host.borrow().local_character().and_then(|c| u32::try_from(c).ok()).unwrap_or(0);
        self.reload_ports.posts.push([character, action, 0]);
    }

    /// The magazine leaves the gun (`weaponejectmag`) or returns (`weaponshowmag`): the weapon model's `magazineA_loaded`
    /// node (`0x3DF6AA10`, the SWIT child the magazine fitted in the gun is) switched off or on. INFERRED: the consumer of
    /// the queue `0x4D51E0` fills (`0x123B040`) is unread, and the node's role is from the node names and the docs
    /// (`dialect_weapons_props.md` §2.2), not from the exe; `magazineA_prop` (`0x8DE5AD74`) is not switched.
    fn switch_magazine(&mut self, ctx: &mut mercs2_engine::app::Ctx, weapon: u32, on: bool) {
        const MAGAZINE_A_LOADED: u32 = 0x3DF6_AA10;
        let Some(sw) = self.stream.clone() else { return };
        let Some(e) = self.guids.borrow().entity_of(weapon) else { return };
        let r = sw.borrow_mut().switch_nodes(&mut *ctx.scene, &ctx.world.borrow(), weapon, e, &[MAGAZINE_A_LOADED], on, 0);
        match r {
            Ok(n) => println!("[action] magazine node 0x{MAGAZINE_A_LOADED:08X} of weapon 0x{weapon:08X} {} ({n} set)", if on { "on" } else { "off" }),
            Err(e) => {
                if self.action_logged.insert(format!("magazine {e}")) {
                    eprintln!("[weapons] the magazine node of weapon 0x{weapon:08X}: {e}");
                }
            }
        }
    }

    /// One step of the primary weapon change ([`mercs2_engine::combat::switch`]) on the hero. The posts it makes join the
    /// hero's actions; what it hands off without a port is printed once per address.
    fn weapon_switch_step(&mut self, ctx: &mut mercs2_engine::app::Ctx, step: mercs2_engine::script_host::WeaponSwitchStep) {
        let Some(hero_e) = self.player.entity else { return };
        let is_player = self.script_host.borrow().player().roster.local().is_some_and(|p| p.viewport != -1);
        // `[0xDF9990 cell] != 0`: the hero has a HumanStateMachine row; `0x68CCC0` reads the events of its current action.
        let (has_cell, hsm_events) = {
            let w = ctx.world.borrow();
            let records = w.get::<&mercs2_engine::player::state_table::HsmRecords>(hero_e);
            let answer = match &records {
                Ok(h) => (true, h.table.is_some().then(|| h.current_action().map(|a| a.trns.iter().map(|t| t.event).collect()).unwrap_or_default())),
                Err(_) => (false, None),
            };
            answer
        };
        let mut ports = mercs2_engine::combat::switch::SwitchPorts { moving: self.owner_runs(), is_player, has_cell, hsm_events, ..Default::default() };
        let r = self.script_host.borrow_mut().weapon_switch(&mut ctx.world.borrow_mut(), hero_e, step, &mut ports);
        if let Err(e) = r {
            if self.action_logged.insert(format!("switch {e}")) {
                eprintln!("[weapons] the weapon change {step:?}: {e}");
            }
        }
        self.reload_ports.posts.extend(ports.posts.iter().copied());
        for u in ports.unported {
            if self.mapper_reported.insert(u.address) {
                println!("[unported] 0x{:08X} weapon change: {}", u.address, u.what);
            }
        }
    }

    /// [`mercs2_engine::app::Game::master_update`] of a frame with time.
    fn fixed_step(&mut self, ctx: &mut mercs2_engine::app::Ctx) {
        // The atmosphere regions at the hero (`mercs2_engine::atmosphere_regions`).
        self.script_host.borrow().atmosphere_regions().borrow_mut().tick([self.player.pos.x, self.player.pos.z], ctx.time.dt);
        // Streaming tick (K2 unification): decide + execute the LOAD/WAKE/UNLOAD/HIBERNATE diff around
        // the hero, then — only when the streamed collision set actually changed — rebuild the runtime
        // physics collider as the STATIC interior shells MERGED with the streamer's live world-space collider.
        // `animate` poses any woken rigged props (no-op for the clip-less props that dominate).
        // The viewer is the camera's target: the hero on foot, the vehicle when riding (`player.pos`
        // follows the seated vehicle).
        let viewer = self.player.pos.to_array();
        // The vehicles a rider that is not asleep sits in: the seat relations also hold the default riders of parked
        // vehicles (the spawn worker's `Rider` arm), asleep until their seats wake, which do not move a vehicle. A layer
        // unload spares the hero's vehicle by the exe's rule (`GameWorld::layer_unload_spares`), not here.
        let seated: Vec<u32> = {
            let guids = self.guids.borrow();
            let awake = |rider: u64| u32::try_from(rider).ok().and_then(|r| guids.state(r)).is_some_and(|s| s != 0);
            self.script_host.borrow().seated().into_iter().filter(|(r, _, _)| awake(*r)).filter_map(|(_, v, _)| u32::try_from(v).ok()).collect()
        };
        // The script of a level in play asked for a layer of the static block in an earlier step.
        let brought = self.stream.as_ref().is_some_and(|sw| sw.borrow().static_block_loaded());
        if let Some(block) = self.static_block.take_if(|_| brought) {
            block.place(&mut self.runtime, &self.script_host.borrow());
            self.low_res_ground();
        }
        if let Some(sw) = &self.stream {
            adopt_possessed(&self.script_host.borrow(), sw);
            let mut sw = sw.borrow_mut();
            for _ in 0..self.script_host.borrow_mut().take_tiny_inits() {
                sw.init_tiny_geometry();
            }
            {
                let mut w = ctx.world.borrow_mut();
                sw.step(&mut *ctx.scene, &mut w, viewer).unwrap_or_else(|e| panic!("[stream] {e}"));
                // A vehicle somebody sits in moves.
                for &key in &seated {
                    sw.wake_vehicle(key, &mut w).unwrap_or_else(|e| panic!("[riding] {e}"));
                }
            }
            // The same wakes, hibernates and unloads move the Havok world's bodies.
            self.runtime.apply_havok_ops(sw.take_havok_ops()).unwrap_or_else(|e| panic!("[havok] {e}"));
            let ops = sw.take_collision_ops();
            if !ops.is_empty() {
                // Apply the per-unit deltas INCREMENTALLY to the ONE persistent broadphase — `insert_unit`
                // on a WAKE, `remove_unit` on a HIBERNATE (retail `hkpWorld::addEntity`/`removeEntity`).
                // The player controller / vehicle / camera / weapon read this same structure via
                // `runtime.gameplay.physics()`, and the fleet uses it natively — so hero and fleet collide
                // with the identical streamed tris, with NO whole-grid clone and NO grid rebuild.
                //
                // Per-delta work is O(the changed units' triangles), not O(all resident tris): a wake
                // inserts only that unit's tris into the cells they overlap; a hibernate removes only that
                // unit's tris from the cells they occupied. Streamed hi-res TERRAIN never enters here (it
                // bakes into the streamer's `terrain_field` heightfield), so moving across terrain is free.
                let (ins, rem, touched) = self.runtime.apply_collision_ops(&ops);
                // Per-delta cost line: work is O(changed units) — `touched` tris across `ins+rem` units —
                // NOT O(resident). `resident` is the full collider size for context (it is NOT re-touched).
                let st = sw.stats();
                println!(
                    "[world] streamed collision Δ: +{ins} / -{rem} unit(s), {touched} tri(s) touched (O(changed)) | resident={} authored tris | authored_phy2={} no_authored={} | havok: {} fixed bodies, units={} props={} interim={} ({} models), buoyancy actions={} splashes={} sunk={}, moved-unit triangle copies={} ({} tris)",
                    self.runtime.gameplay.physics().tris().len(), st.coll_authored, st.coll_no_authored,
                    self.runtime.havok.island(self.runtime.havok.fixed_island()).entities.len(), st.havok_units, st.havok_props, st.havok_interim, st.havok_interim_models,
                    self.runtime.havok_game.buoyancy_actions(), self.runtime.havok_game.buoyancy_events.splashes, self.runtime.havok_game.buoyancy_events.sunk.len(),
                    self.moved_units.0, self.moved_units.1
                );
            }
            // The door ring's controller drain (`0x693EC0`), the controllers' update, and the notifications they post back.
            {
                let commands = self.script_host.borrow_mut().take_door_commands();
                let undelivered = sw.deliver_door_commands(&ctx.world.borrow(), &commands);
                for m in undelivered {
                    if self.action_logged.insert(format!("door-no-controller {:08X} {:08X}", m.entity, m.name)) {
                        println!("[doors] the door ring's record {{type {}, entity 0x{:08X}, door 0x{:08X}}} finds no door controller on the entity and is dropped, as the exe's candidate search drops it", m.kind, m.entity, m.name);
                    }
                }
            }
            // The scripts' `Object` animation calls, then the pass; its clip events go to the clip queue.
            let animations = self.script_host.borrow_mut().take_object_animations();
            sw.object_animations(&mut ctx.world.borrow_mut(), &animations, ctx.time.dt);
            let clip_events = sw.animate(&mut ctx.world.borrow_mut(), ctx.time.dt).unwrap_or_else(|e| panic!("animation pass: {e}"));
            self.runtime.havok_game.clip_events.post(&clip_events);
            for n in sw.take_door_notifications(&ctx.world.borrow()) {
                self.script_host.borrow_mut().post_door(n);
            }
            // The lamp switches `Vehicle.SetParts` queued (`0x5139D0`).
            let mut switches = self.script_host.borrow_mut().take_part_switches();
            switches.extend(self.runtime.take_lamp_switches());
            // The front-light handler `0x24864C0` on the events its link-queue reader took this frame, after the
            // frame's seat changes.
            let front_events = self.runtime.havok_game.link_queue.take_front_lamp_events();
            let gameplay = &mut self.runtime.gameplay;
            switches.extend(sw.front_lamp_events(&front_events, |key, msg, driver, rows| gameplay.run_front_lamp(key, msg, driver, rows)));
            for (key, part, on) in switches {
                if let Err(e) = sw.switch_vehicle_part(&mut *ctx.scene, &ctx.world.borrow(), key, part, on) {
                    eprintln!("[parts] 0x5139D0 for 0x{key:08X} part {part}: {e}; nothing switched");
                }
            }
        }
        // The removals the streaming step queued (an `Object.Remove` destroy, its delete consumer's deactivate) leave their
        // actors here, before the link passes read the seated humans: the exe destroys the actor inside that deactivate, so
        // no pass finds a human whose key the destroy took ([`mercs2_engine::game_world::StreamingWorld::take_removed_human_ops`]).
        let removed = match &self.stream {
            Some(sw) => sw.borrow_mut().take_removed_human_ops(),
            None => Vec::new(),
        };
        if let (false, Some(stream)) = (removed.is_empty(), self.stream.clone()) {
            self.apply_human_ops(ctx.world, &stream, removed);
        }
        // Animation (idle/walk/run/swim + crossfade) on the sim dt.
        // (a) The hero + AnimState-driven rigs, over the AssetStore.
        mercs2_engine::scene::animate_assetstore(
            &mut ctx.world.borrow_mut(), &self.store.borrow(), ctx.time.dt, GAME_ANIM_BLEND_SEC,
        );
        self.human_script_commands(ctx);
        self.hero_actions(ctx);
        self.step_throws(ctx);
        // (b) Spawned population Characters carry the NEWER `AnimController` + `HumanAnimationSet`
        // bundle (attached by `spawn_character`), not `AnimState`. Drive them through the faithful
        // per-entity `animation_system`, reusing the SAME AssetStore rig/clip decode via the adapter
        // above — so an NPC advances + samples its clip into a `SkinPalette` once it carries a model.
        // Picker = None: NPC clip SELECTION (a `ClipPicker` keyed by the AnimationLookup
        // `CharacterName`, plus the model→character mapping) is the render/asset-seam workstream —
        // CONFIRM-LIVE. With None the system still advances + samples whatever clip a controller holds,
        // so the path lights up the moment the render seam attaches a resident `ModelRef` + clip.
        {
            let store = self.store.borrow();
            let assets = StoreAnimAssets::new(&store);
            mercs2_engine::anim::animation_system(
                &mut ctx.world.borrow_mut(), None, &assets, ctx.time.dt,
            );
        }
        // The AI manager's update `0x58E660` (`0x4C978B`): the agents think on the state the last step left, before the
        // physics step (`0x4C988F`) and the seat pump (`0x4C990C`) that applies their posts.
        if let Some(sw) = self.stream.clone() {
            self.think_minds(ctx.world, &sw, ctx.time.dt);
        }
        // Fleet gameplay (player roster → vehicle/combat/physics/audio) + population, on the same sim dt.
        // The player concern is owned by the script host — Lua is its primary driver — so the tick
        // borrows it rather than holding its own copy. Scoped so the host borrow ends before the
        // mission-Lua pump below takes its own. The hero's mapper's last records go to its vehicle's
        // ring first; the tick's pump applies them before the drive step.
        if let Some((class, records)) = self.pending_controls.take() {
            self.runtime.gameplay.post_controls(class, &records).unwrap_or_else(|e| panic!("[vehicle] {e}"));
        }
        // The physics listener's pushes of this frame's SetTransforms, before the Havok step, and the link
        // tree's posts of them.
        let writes = mercs2_engine::locomotion::humans_take_row_writes(&ctx.world.borrow(), &mut self.guids.borrow_mut(), &mut self.runtime.havok_game, &mut self.runtime.havok);
        if let Some(sw) = &self.stream {
            sw.borrow_mut().link_tree_hears(&writes).unwrap_or_else(|e| panic!("[riding] {e}"));
        }
        // The fleet's step over the frame's viewers, seats and links ([`GameRuntime::step_gameplay`]); the interior boot has no
        // streaming world and so no hibernation grid.
        self.runtime.step_gameplay(ctx.world, &self.script_host, self.stream.as_deref(), &self.guids, ctx.time.dt);
        // The player update's boundary (`0x6A0A62..0x6A0B1B`), after its reticle (`0x6A0A56`).
        mercs2_engine::boundary::update(&self.script, &self.script_host, self.boundaries_on, ctx.time.dt);
        self.run_entrance_enters(ctx.world);
        self.run_seat_ring(ctx.world);
        // A streamed unit's entity follows its body in the Havok world. A unit whose body moved it
        // this step takes its SceneObject row with it (SetTransform, which queues the grid re-cell),
        // and the triangle copy the hero, the camera, wheel rays and bullets collide with is placed
        // again where the unit is now (the port's bookkeeping beside the Havok world, not a rule of
        // the executable): the unit's triangles are replaced under its key, O(the unit's triangles).
        // The write-back is the owner's own (`0x432CD0`): the physics listener skips it (`0x434EAF`), so a unit is
        // not pushed back into its own body by the row's 16-bit rotation.
        let placed = self.runtime.havok_game.take_placed_units();
        for (unit, translation, rotation) in self.runtime.havok_game.unit_transforms(&self.runtime.havok) {
            let sw = self.stream.as_ref().unwrap_or_else(|| panic!("[havok] unit 0x{unit:X} has a body in the Havok world and there is no streamer"));
            let e = sw.borrow().entity_of_unit(unit).unwrap_or_else(|| panic!("[havok] unit 0x{unit:X} has a moving body in the Havok world and no entity"));
            {
                let w = ctx.world.borrow_mut();
                let mut t = w.get::<&mut Transform>(e).unwrap_or_else(|_| panic!("[havok] the entity of unit 0x{unit:X} has no Transform"));
                // A unit a SetTransform placed may already read where its body is; its triangles still have to follow.
                if (t.translation, t.rotation) == (translation, rotation) && !placed.contains(&unit) {
                    continue;
                }
                (t.translation, t.rotation) = (translation, rotation);
            }
            let key = u32::try_from(unit).unwrap_or_else(|_| panic!("[havok] unit 0x{unit:X} has an entity and no entity key"));
            self.guids.borrow_mut().commit_actor_transform(key, translation.to_array(), rotation.to_array());
            if let Some(tris) = sw.borrow_mut().moved_collision(key, translation, rotation).unwrap_or_else(|e| panic!("[havok] {e}")) {
                self.moved_units.0 += 1;
                self.moved_units.1 += tris.len();
                self.runtime.gameplay.physics_mut().insert_unit(unit, &tris);
            }
        }
        // A SetTransform also moves fixed bodies (`0x41DE30`), which no entity follows: the copy goes where the
        // entity was put.
        for unit in self.runtime.havok_game.placed_fixed_units(&self.runtime.havok, &placed) {
            let placed = self.stream.as_ref().and_then(|sw| {
                let e = sw.borrow().entity_of_unit(unit)?;
                let (translation, rotation) = ctx.world.borrow().get::<&Transform>(e).ok().map(|t| (t.translation, t.rotation))?;
                Some((sw, u32::try_from(unit).ok()?, translation, rotation))
            });
            let Some((sw, key, translation, rotation)) = placed else {
                eprintln!("[havok] unit 0x{unit:X} was placed by a SetTransform and has no streamed entity with a Transform: its geometry copy stays");
                continue;
            };
            match sw.borrow_mut().moved_collision(key, translation, rotation) {
                Ok(Some(tris)) => {
                    self.moved_units.0 += 1;
                    self.moved_units.1 += tris.len();
                    self.runtime.gameplay.physics_mut().insert_unit(unit, &tris);
                }
                Ok(None) => {}
                Err(e) => eprintln!("[havok] unit 0x{unit:X} was placed by a SetTransform: its geometry copy stays: {e}"),
            }
        }
        // The vehicles the tick moved take their SceneObject rows with them. Their SetTransforms go to the
        // container's listeners now (the physics push `0x434EA0`, the link tree's `0x4FD400`), and the
        // link-tree pass places every posted root's children (`0x4FD190`, `0x4FC470`): a rider at its seat.
        mercs2_engine::riding::scene_follows_vehicles(&ctx.world.borrow(), &mut self.guids.borrow_mut());
        let writes = mercs2_engine::locomotion::humans_take_row_writes(&ctx.world.borrow(), &mut self.guids.borrow_mut(), &mut self.runtime.havok_game, &mut self.runtime.havok);
        if let Some(sw) = &self.stream {
            let mut sw = sw.borrow_mut();
            sw.link_tree_hears(&writes).unwrap_or_else(|e| panic!("[riding] {e}"));
            sw.link_pass(&mut ctx.world.borrow_mut()).unwrap_or_else(|e| panic!("[riding] {e}"));
        }
        mercs2_engine::locomotion::seated_humans_follow_rows(&ctx.world.borrow(), &self.guids.borrow(), &mut self.runtime.havok_game, &mut self.runtime.havok)
            .unwrap_or_else(|e| panic!("[riding] {e}"));
        if !self.hero_in_transit(ctx) {
            self.seated_animation(ctx);
        }
        // PgSysPopulation::Update `FUN_00502510`: the list driver `0x4E9030` (`0x5025C2`) and the anchors `0x503E20`
        // (`0x5025CC`) before the spawn worker loop `0x4E4100` (`0x50261C`); the region select `0x4D60E0`
        // (`0x502624`) after it.
        // render slot 1's projection as `FUN_00858F30` builds it from the gameplay camera's record (the full-screen slot)
        let viewport = mercs2_engine::projection::Viewport::full_screen(ctx.scene.size.width, ctx.scene.size.height);
        let projection = self.population_record.map(|r| mercs2_engine::projection::build(&viewport, Some(&r)));
        // 0x502542..0x50256F: the 10 Hz counter and the cell grid's step, before the client branch (0x502599)
        self.ambient.tick_head(ctx.time.dt, &self.population_reports).unwrap_or_else(|e| panic!("[population] {e}"));
        // 0x502591: the reactor's frame, every frame, before the client branch.
        self.react_bystanders(ctx.world, ctx.time.dt);
        let anchors = self.population_lists_and_anchors(ctx.time.dt, projection);
        // The tick's gated block (`0x5025F6..0x50263D`) runs when `dt` > 0 (`comiss; jae`: a NaN runs it too) and
        // `[0x1175D41]` is 0 (no `waitforstreaming`, `GameScriptHost::streaming_wait`); a client returned at `0x5025A2`.
        let dt = ctx.time.dt;
        let (client, net_enabled) = {
            let net = self.script_host.borrow().net();
            let n = net.borrow();
            (n.mode == mercs2_engine::script_host::NetMode::Client, n.enabled)
        };
        let gated = (dt > 0.0 || dt.is_nan()) && !self.script_host.borrow().streaming_wait() && !client;
        if gated && self.stream.is_some() {
            self.population_reports.once(0x004D_8490, || format!("0x4D8490(dt {dt}) (population stream) is not ported"));
        }
        // Population draws from the game's one random state (`DAT_00DFCBAC`); a `Health*` spawner reads
        // its owner — the object carrying the spawner, awake in the streamer — through `FUN_004E3DD0`.
        // Each chosen unit goes through the spawn worker (`FUN_006746D0`, `0x4E42EC`), then its
        // `OnUnitSpawned` activation (`0x4E1A79`).
        if gated {
            let rng = self.script_host.borrow().game_rng();
            let stream = &self.stream;
            let chosen = self.runtime.tick_population(
                &mut ctx.world.borrow_mut(),
                ctx.time.dt,
                self.player.pos,
                &mut || rng.borrow_mut().next_draw(),
                &|w, owner| mercs2_engine::runtime::spawner_owner_health(w, stream.as_ref().and_then(|s| s.borrow().entity_of_key(owner))),
            );
            if !chosen.is_empty() {
                let sw = stream.as_ref().unwrap_or_else(|| panic!("[pop] {} units chosen and no streamer to spawn them", chosen.len()));
                let mut sw = sw.borrow_mut();
                for unit in chosen {
                    let (pos, quat) = (unit.transform.translation.to_array(), unit.transform.rotation.to_array());
                    let key = sw.spawn_unit(unit.template, pos, quat, mercs2_engine::game_world::POPULATION_SPAWN_FLAGS).unwrap_or_else(|e| panic!("[pop] {e}"));
                    if let Some(key) = key {
                        sw.on_unit_spawned(key).unwrap_or_else(|e| panic!("[pop] 0x{key:08X}: {e}"));
                    }
                }
            }
        }
        if let (true, Some((anchors, hero_owner))) = (gated, anchors) {
            self.population_select(&anchors.region, hero_owner, dt);
            self.ambient_frame(ctx.world, &anchors, dt, client, net_enabled);
        }
        // 0x4C997D: the RtAlphaAnimation list steps once a frame (`0x675E50`), after the population update.
        self.step_fade_list(ctx.time.dt);
        // The activation window: after the Havok step (`0x4C988F`) and the population update
        // (`0x4C9970`), the activation drain `FUN_004F8460` (`0x4C998F`) runs the queued activations'
        // completes; then the AI manager's retry of pending full-agent requests.
        if let Some(sw) = self.stream.clone() {
            let ops = sw.borrow_mut().take_human_ops();
            self.apply_human_ops(ctx.world, &sw, ops);
            self.retry_pending_agents(ctx.world);
            // The animation controllers' Update (`0x689980`), after the activation window: where retail's update job
            // `0x695B00` runs in the frame is not read (INFERRED placement).
            self.update_controllers(ctx.world, &sw, ctx.time.dt);
        }
        // Persistent mission-Lua: advance the event/timer system. Its `Pg.Spawn`s register in the
        // streamer inside the call; their entities follow at its next step.
        // The ground and water the frame owns are lent to the pump for its call (`Pg.SpawnFromCamera` reads them through
        // the lent reader; the population's `GameDriver` lends the same reads the same way).
        let listener_records = self.runtime.havok_game.transition_queue.take_listener_records();
        let listener_messages = self.runtime.havok_game.ai_ring.take_listener_messages();
        let ground = mercs2_engine::script_host::LentGround { havok_game: &self.runtime.havok_game, havok: &self.runtime.havok, water: &self.runtime.water };
        // The event system's listener reader of the transition queue (bit 1, `0x5EB560`): each record is tested by the
        // `Event.HumanStateTransition` registrations (`0x5F4CE0`) and fired (`0x5F4D40`).
        for r in listener_records {
            let rec = mercs2_engine::script::TransitionRecord {
                guid: r.guid,
                stance: r.stance,
                action: r.action,
                old_stance: r.old_stance,
                old_action: r.old_action,
                word_14: r.word_14,
            };
            mercs2_engine::script_host::GameScriptHost::lend_ground(&self.script_host, &ground, || {
                if let Err(e) = self.script.fire_human_state_transition(rec) {
                    eprintln!("[script] Event.HumanStateTransition: {e:?}");
                }
            });
        }
        // The same walk's ring reader (subscriber bit 0, `0x5ECAF4`): `Event.HumanActionComplete` takes the `Complete` messages.
        for m in listener_messages {
            mercs2_engine::script_host::GameScriptHost::lend_ground(&self.script_host, &ground, || {
                if let Err(e) = self.script.fire_human_action_complete(m[0], m[1]) {
                    eprintln!("[script] Event.HumanActionComplete: {e:?}");
                }
            });
        }
        // The pump changes the Havok world through the winch bindings: it is lent the world to change.
        let mut lent = mercs2_engine::script_host::LentHavok { havok_game: &mut self.runtime.havok_game, havok: &mut self.runtime.havok, water: &self.runtime.water };
        mercs2_engine::script_host::GameScriptHost::lend_havok(&self.script_host, &mut lent, || {
            mercs2_engine::script_host::pump_resident(&self.script, &self.script_host, ctx.time.dt)
        });
        // PgSound::Update (`0x004C9B78`): the engines run, and the frame's weapon and seat events become cues, just before
        // the delete consumer. A frame with time resumes what the pause held (`0x5FA9FA`).
        self.runtime.gameplay.audio().borrow_mut().set_game_pause(false);
        // The sound update reads the frame dt `[0xD26394]` (`0x5FAA30`), not its argument.
        if let Err(e) = self.script_host.borrow_mut().update_sound_events(&mut self.runtime.havok_game, &self.runtime.havok, ctx.dt) {
            println!("[sound] the link-event queue 0x11CA560: {e}");
        }
        // The delete queue's consumer (`0x004C9B7D`) where `FUN_004C9740` runs it: after the population update
        // (`0x4C9970`) and the scripts' pump (`0x4C99A9`), so what they queued this step goes this step. The weapon driver
        // (`0x4C9A1D`) runs in the tick above, before the population (departure). The listener table's population entry
        // `0x501ED0` is the ambient population's.
        if let Some(sw) = &self.stream {
            // `Object.Remove`'s placed branch (`0x5CDCED`..`0x4F82A0`) lands here, beside the delete consumer.
            if let Err(e) = sw.borrow_mut().run_placed_removals() {
                println!("[unported] 0x004F82A0 Object.Remove placed branch: {e}");
            }
        }
        {
            let host = self.script_host.borrow();
            let (ambient, stream, reports) = (&mut self.ambient, &self.stream, &self.population_reports);
            let client = host.net().borrow().mode == mercs2_engine::script_host::NetMode::Client;
            let mut listener = |key: u32| -> Result<(), String> {
                let sw = stream.as_ref().ok_or_else(|| format!("0x501ED0 (0x{key:08X}): no streaming world holds the population's roads"))?;
                let mut sw = sw.try_borrow_mut().map_err(|_| format!("0x501ED0 (0x{key:08X}): the streaming world is borrowed"))?;
                ambient.unit_deleted(key, &mut sw, client, reports)
            };
            self.runtime
                .gameplay
                .consume_deletes(&mut ctx.world.borrow_mut(), &host.player(), &mut listener)
                .unwrap_or_else(|e| panic!("[delete] {e}"));
            // PgSoundPlayer::Update (`0x004C9C0A`) after the consumer: the emitters follow their objects
            // (`FUN_006034B0`), then the audio tick.
            host.update_sound_emitters(ctx.dt);
        }
        self.runtime.gameplay.tick_audio(ctx.dt);
        // The game states the scripts asked for this tick (`Sys.RequestGameState`): without their
        // change events `MrxState` never leaves a state it entered during play.
        let world_settled = self.stream.as_ref().is_none_or(|s| s.borrow().settled());
        mercs2_engine::script_host::service_play_states(&self.script, &self.script_host, world_settled, ctx.time.dt);
        mercs2_engine::script_host::run_gui(&self.script, &self.script_host);
        // The physics listener's pushes of the scripts' SetTransforms, before the next move, and the link
        // tree's posts of them.
        let writes = mercs2_engine::locomotion::humans_take_row_writes(&ctx.world.borrow(), &mut self.guids.borrow_mut(), &mut self.runtime.havok_game, &mut self.runtime.havok);
        if let Some(sw) = &self.stream {
            sw.borrow_mut().link_tree_hears(&writes).unwrap_or_else(|e| panic!("[riding] {e}"));
        }
        self.apply_seat_changes(ctx.world);
    }

    /// The seat changes the scripts made since the last call (their link events and the riders' physics actors),
    /// drained by `mercs2_engine::riding::drain_seat_changes`. Called after every Lua entry of the loop (the
    /// mission pump and the game states above, the live bridge in `frame_update`) and before the
    /// hero's activation reads its seat. The seats are the RiderLink / SeatLink relations of the streaming world the
    /// boot attached to the script host, which the interior boot keeps there too.
    fn apply_seat_changes(&mut self, world: &std::cell::RefCell<mercs2_core::World>) {
        mercs2_engine::riding::drain_seat_changes(&self.script_host, world, &self.guids, &mut self.runtime.havok_game, &mut self.runtime.havok)
            .unwrap_or_else(|e| panic!("[riding] {e}"));
    }

    /// Riders of a vehicle that died leave their seats (`eject_riders_of_dead_vehicles` of the script host); the hero's state
    /// goes back to on foot with it.
    fn run_dead_vehicle_ejections(&mut self, world: &std::cell::RefCell<mercs2_core::World>) {
        let ejected = match self.script_host.borrow_mut().eject_riders_of_dead_vehicles() {
            Ok(e) => e,
            Err(e) => {
                println!("[riding] LOG: the ejection of the riders of a dead vehicle failed and the game goes on: {e}");
                return;
            }
        };
        if ejected.is_empty() {
            return;
        }
        self.apply_seat_changes(world);
        let hero = self.script_host.borrow().hero_key();
        for (rider, vehicle) in ejected {
            println!("[riding] 0x{rider:08X} leaves the seat of the dead vehicle 0x{vehicle:08X}");
            if u64::from(rider) == hero {
                self.hero_left_vehicle(world, vehicle, hero);
            }
        }
    }

    /// The seat pump's kind-0 events (`0x53F182`): each is the entrance enter `0x538FE0(hero, entrance)` of the
    /// streaming world, run after the step because the pump holds no streaming world; its seat change is drained at once.
    /// A refused enter posts its kind-1 event. DEPARTURE: the enter's ring message reaches the HumanStateMachine reader
    /// of the next step, the pump's own reader having run before it.
    fn run_entrance_enters(&mut self, world: &std::cell::RefCell<mercs2_core::World>) {
        // The animated enters the scripts started (`Vehicle.Enter` with a false `bImmediate`): their seat change is applied and a
        // refused one's event posted here.
        let scripted = self.script_host.borrow_mut().take_link_events();
        for event in &scripted {
            self.runtime.havok_game.post_link_event(event);
        }
        self.apply_seat_changes(world);
        self.run_dead_vehicle_ejections(world);
        self.run_scripted_exits(world);
        let enters = std::mem::take(&mut self.runtime.havok_game.entrance_enters);
        for (rider, entrance) in enters {
            self.hide_weapons_for_gun_seat(world, entrance, rider);
            let animated = self.enter_clips_resolve(entrance, rider);
            match self.script_host.borrow_mut().entrance_enter(rider, entrance, animated) {
                Ok(Some(event)) => {
                    self.runtime.havok_game.post_link_event(&event);
                }
                Ok(None) => {}
                Err(e) => {
                    if !self.entrance_error_logged {
                        self.entrance_error_logged = true;
                        println!("[riding] LOG: the entrance enter 0x538FE0 of 0x{rider:08X} into entrance 0x{entrance:08X} failed and the game goes on: {e}");
                    }
                }
            }
            self.apply_seat_changes(world);
        }
    }

    /// Whether the enter through `entrance` by `rider` has clips for every handle the exe's route posts: `EnterVehicle`, and
    /// with a door `EnterVehicleOpenDoor` and `EnterVehicleCloseDoor`, each resolving through the ActionTable and the
    /// VehicleAnimationLookup to a clip that plays once (the placeholder `0x9D886544` of the motorcycles runs
    /// [`mercs2_engine::spawn::PLACEHOLDER_CLIP_SECONDS`]). A handle whose row is a composite, loops or has no ActionTable row is not built, so the
    /// immediate seat takes the rider.
    fn enter_clips_resolve(&self, entrance: u32, rider: u32) -> bool {
        use mercs2_engine::game_world::SeatedNode;
        let (Some(stream), Some(anim)) = (self.stream.as_ref(), self.human_anim.as_ref()) else { return false };
        let sw = stream.borrow();
        let player = self.script_host.borrow().is_player(rider);
        let Some(seat) = sw.entrance_seat(entrance, if player { rider } else { 0 }) else { return false };
        let vehicle = sw.seat_vehicle(seat);
        let Some(template) = self.guids.borrow().scene(vehicle).map(|r| r.template) else { return false };
        let Some(seat_name) = sw.seat_template(seat).map(|s| s.name) else { return false };
        let h = mercs2_formats::hash::pandemic_hash_m2;
        let mut need = vec![h("EnterVehicle")];
        if sw.door_test(entrance) {
            need.extend([h("EnterVehicleOpenDoor"), h("EnterVehicleCloseDoor")]);
        }
        need.iter().all(|&a| matches!(anim.seated(template, seat_name, a), Ok(SeatedNode::Clip { looping: false, .. })))
    }

    /// The exit's counterpart of [`Self::enter_clips_resolve`] for the seat the hero sits in: `ExitVehicle`, and with a door
    /// `ExitVehicleOpenDoor` and `ExitVehicleCloseDoor`.
    fn exit_clips_resolve(&self, hero: u32) -> bool {
        use mercs2_engine::game_world::SeatedNode;
        let (Some(stream), Some(anim)) = (self.stream.as_ref(), self.human_anim.as_ref()) else { return false };
        let sw = stream.borrow();
        let Some((seat, w)) = sw.rider_link_state(hero) else { return false };
        let vehicle = sw.seat_vehicle(seat);
        let Some(template) = self.guids.borrow().scene(vehicle).map(|r| r.template) else { return false };
        let Some(seat_name) = sw.seat_template(seat).map(|s| s.name) else { return false };
        let _ = w;
        let h = mercs2_formats::hash::pandemic_hash_m2;
        let mut need = vec![h("ExitVehicle")];
        if sw.exit_entrance(seat).is_some_and(|e| sw.door_test(e)) {
            need.extend([h("ExitVehicleOpenDoor"), h("ExitVehicleCloseDoor")]);
        }
        need.iter().all(|&a| matches!(anim.seated(template, seat_name, a), Ok(SeatedNode::Clip { looping: false, .. })))
    }

    /// The hero's press of Use while seated: `0x53A9F0`'s animated exit ([`StreamingWorld::begin_exit`]) when the hero has a
    /// HumanStateMachine row and the exit's handles resolve to clips ([`Self::exit_clips_resolve`]). Answers whether the press
    /// was taken (a row in another state refuses it, `0x53AB21`); false leaves the immediate exit.
    fn try_animated_exit(&mut self, world: &std::cell::RefCell<mercs2_core::World>, vehicle: u64, hero: u64) -> bool {
        let Ok(hero_key) = u32::try_from(hero) else { return false };
        let has_machine = self.player.entity.is_some_and(|e| world.borrow().get::<&mercs2_core::HumanState>(e).is_ok());
        if !has_machine {
            return false;
        }
        let state = self.stream.as_ref().and_then(|sw| sw.borrow().rider_link_state(hero_key)).map(|(_, w)| w[1]);
        if state.is_some_and(|s| s != mercs2_engine::game_world::rider_state::SEATED) {
            return true;
        }
        if !self.exit_clips_resolve(hero_key) {
            if self.action_logged.insert("exit-no-clip".to_string()) {
                println!("[unported] 0x0053A9F0 the animated exit of a vehicle whose exit handles do not all resolve to a clip that plays once (a composite, a looping or a missing ActionTable row): the immediate exit 0x53AD30 runs");
            }
            return false;
        }
        let speed_squared = self.vehicle_speed_squared(world, vehicle);
        let begun = self.script_host.borrow_mut().begin_exit(hero_key, speed_squared);
        match begun {
            Ok(r) => {
                self.apply_seat_changes(world);
                if r == mercs2_engine::game_world::ExitBegun::Ditched {
                    self.hero_left_vehicle(world, vehicle, hero);
                }
                true
            }
            Err(e) => {
                println!("[riding] LOG: the animated exit 0x53A9F0 of 0x{hero_key:08X} failed and the immediate exit runs: {e}");
                false
            }
        }
    }

    /// The vehicle's squared speed (`Object.GetVelocity`, the actor's `vtbl+0x4C` of `0x53C660`), from its Havok body.
    fn vehicle_speed_squared(&self, world: &std::cell::RefCell<mercs2_core::World>, vehicle: u64) -> f32 {
        let w = world.borrow();
        let body = u32::try_from(vehicle).ok().and_then(|k| self.guids.borrow().entity_of(k)).and_then(|e| {
            let v = w.get::<&mercs2_engine::vehicle::Vehicle>(e).ok().map(|v| v.handle)?;
            self.runtime.havok_game.car(v).and_then(|c| c.bodies.first().copied()).or_else(|| w.get::<&mercs2_engine::vehicle::boat_havok::BoatHavok>(e).ok().map(|b| b.body))
        });
        body.map_or(0.0, |b| {
            let v = self.runtime.havok.motion(b).linear_velocity;
            v[0] * v[0] + v[1] * v[1] + v[2] * v[2]
        })
    }

    /// The animated exits the scripts asked for (`Vehicle.Exit(vehicle, rider, false)`, `0x53A9F0(rider, 0, 0)`): the rider's
    /// exit by the six actions' exit half through his action player, as the hero's Use starts it. A rider with no
    /// HumanStateMachine row, one in a state other than seated, or a vehicle whose exit handles do not resolve is left by the
    /// immediate exit `0x53AD30` (named once).
    fn run_scripted_exits(&mut self, world: &std::cell::RefCell<mercs2_core::World>) {
        let mut riders = self.script_host.borrow_mut().take_animated_exits();
        riders.append(&mut self.runtime.havok_game.seat_exits);
        for rider in riders {
            let seat_vehicle = self.stream.as_ref().and_then(|sw| {
                let sw = sw.borrow();
                sw.seat_of_rider(rider).map(|s| u64::from(sw.seat_vehicle(s)))
            });
            let Some(vehicle) = seat_vehicle else { continue };
            let machine = self.guids.borrow().entity_of(rider).is_some_and(|e| world.borrow().get::<&mercs2_core::HumanState>(e).is_ok());
            let taken = machine && self.exit_clips_resolve(rider) && {
                let speed_squared = self.vehicle_speed_squared(world, vehicle);
                let begun = self.script_host.borrow_mut().begin_exit(rider, speed_squared);
                self.apply_seat_changes(world);
                match begun {
                    Ok(_) => true,
                    Err(e) => {
                        println!("[riding] LOG: the scripted animated exit 0x53A9F0 of 0x{rider:08X} failed and the immediate exit runs: {e}");
                        false
                    }
                }
            };
            if !taken {
                if self.action_logged.insert("scripted-exit-immediate".to_string()) {
                    println!("[unported] 0x0053A9F0 Vehicle.Exit with a false bImmediate for a rider with no HumanStateMachine row, or whose exit handles do not resolve: the immediate exit 0x53AD30 runs");
                }
                let _ = self.script_host.borrow_mut().exit_now(rider);
                self.apply_seat_changes(world);
            }
        }
    }

    /// The hero is out of the seat: nobody holds the controls any more (the vehicle state's leave posts ClearControls to the
    /// vehicle's ring, `0x698850` for a car and a tank; the boat mapper's record `0x698FB0` carries the payload 1.0,
    /// `0x698FB9`) and the on-foot controller goes where the hero's SceneObject row is (the leave placed it at the exit
    /// entrance, `0x53AE5B`..`0x53AE71`).
    fn hero_left_vehicle(&mut self, world: &std::cell::RefCell<mercs2_core::World>, vehicle: u64, hero: u64) {
        self.hero_left_vehicle_state(world, vehicle, hero);
        self.unmount_gun(world, u32::try_from(hero).ok());
    }

    /// Whether the hero's RiderLink row is in one of the animated exit's states (`rider_state::EXIT_BEGUN`, `EXIT_OPEN_DOOR`,
    /// `EXIT_CLIP`): the exit has begun and the rider has not left his seat yet.
    fn hero_exiting(&self, hero: u64) -> bool {
        use mercs2_engine::game_world::rider_state;
        let Some(stream) = self.stream.as_ref() else { return false };
        let Ok(hero) = u32::try_from(hero) else { return false };
        let state = stream.borrow().rider_link_state(hero).map(|(_, w)| w[1]);
        state.is_some_and(|s| [rider_state::EXIT_BEGUN, rider_state::EXIT_OPEN_DOOR, rider_state::EXIT_CLIP].contains(&s))
    }

    /// The player's state goes back to on foot (the vehicle state's leave): the turret aim is dropped, the gun's seat is
    /// released ([`Self::release_gun_seat`]), the controls are cleared and the on-foot controller goes where the hero is.
    /// The hero's weapons stay hidden until he leaves his seat ([`Self::unmount_gun`]).
    fn hero_left_vehicle_state(&mut self, world: &std::cell::RefCell<mercs2_core::World>, vehicle: u64, hero: u64) {
        use mercs2_engine::vehicle::{CommandRecord, Vehicle, VehicleClass};
        let entity = u32::try_from(vehicle).ok().and_then(|k| self.guids.borrow().entity_of(k));
        self.turret_aim = None;
        self.release_gun_seat(world, u32::try_from(hero).ok());
        let mut w = world.borrow_mut();
        if let Some(v) = entity.and_then(|e| w.get::<&Vehicle>(e).ok().map(|v| *v)) {
            if v.class != VehicleClass::Jet {
                // car/tank 0x698850 (0x698859), heli 0x6994E0 (0x6994E9), boat 0x698FB0 (0x698FB9): payload [0xB9B664] = 1.0
                self.pending_controls = Some((v.class, vec![CommandRecord::new(v.handle, mercs2_engine::vehicle::cmd::CLEAR_CONTROLS, 1.0)]));
            }
        }
        let hero_key = u32::try_from(hero).ok();
        let at = self.stream.as_ref().zip(hero_key).and_then(|(sw, k)| sw.borrow().transform_of(k)).map(|t| Vec3::from(t.0));
        if let Some(at) = at {
            self.player.place(&mut w, at);
        }
    }

    /// The roof gun of the seat `kind` of `vehicle`: the first attached child under the vehicle that has a RuntimeWeapon
    /// row, for a seat whose template has a `CameraTurret` row (the EXT's link: child `0x4000000B`, hardpoint `0xAA86A929`,
    /// run `ws-gunner17g`). INFERRED: the seat's gun is that one weapon (no vehicle with two gun seats was read).
    fn seat_gun(&self, world: &mercs2_core::World, vehicle: u32, kind: &str) -> Option<(u32, mercs2_core::Entity)> {
        use mercs2_engine::combat::components::RuntimeWeapon;
        let guids = self.guids.borrow();
        let e = guids.entity_of(vehicle)?;
        let seat = world.get::<&mercs2_engine::vehicle::Seats>(e).ok()?.of_type(kind)?.seat.name;
        world.get::<&mercs2_engine::vehicle::GunMounts>(e).ok()?.of_seat(seat)?;
        let links = self.script_host.borrow().physical_links();
        let links = links.borrow();
        links.attached_under(vehicle).into_iter().find_map(|key| guids.entity_of(key).filter(|&g| world.get::<&RuntimeWeapon>(g).is_ok()).map(|g| (key, g)))
    }

    /// A seated rider at a gun's seat (`ws-gunner16/join.txt`, the end state in 11 of 11 captured gunners): his
    /// RuntimeInventory `+0x08` is the gun, `+0x28` (weapon visibility) is 1, `+0x20` stays 0, the gun's RuntimeWeapon
    /// owner (`+0x18`) is him and `+0x1C` his player, as `FUN_0051FEE0` writes the pair (both in one frame in the original,
    /// `vehicles/gunner_weapons_seat`); then PrimaryAttack goes to the gun through the fire path the hero on foot uses. The
    /// caller in the exe is not read (open): the state is made on the first seated frame, and [`Self::unmount_gun`] undoes it.
    fn seated_gun_step(&mut self, world: &std::cell::RefCell<mercs2_core::World>, vehicle: u64, kind: &str, hero: u32, record: &mercs2_engine::vehicle::controls::InputRecord) {
        use mercs2_engine::combat::components::{RuntimeInventory, RuntimeWeapon, WeaponVisibility};
        let Ok(vehicle) = u32::try_from(vehicle) else { return };
        // The seat slot takes the gun when the rider has sat down (RiderLink state 0), not while he climbs in: the original's
        // `+0x08` goes from 0 to the gun at 3.82 s, with the press at 1.98 s (HANDOVER_GUNREAD_3C, run `1213_062106`).
        let seated_state = self.stream.as_ref().and_then(|sw| sw.borrow().rider_link_state(hero)).map(|(_, w)| w[1]);
        if seated_state != Some(mercs2_engine::game_world::rider_state::SEATED) {
            return;
        }
        let Some((gun, gun_entity)) = self.seat_gun(&world.borrow(), vehicle, kind) else { return };
        let Some(rider) = self.guids.borrow().entity_of(hero) else { return };
        let player = self.script_host.borrow().player().roster.by_character(u64::from(hero)).and_then(|p| u32::try_from(p.guid).ok()).unwrap_or(0);
        {
            let w = world.borrow();
            let Ok(mut inv) = w.get::<&mut RuntimeInventory>(rider) else { return };
            inv.equipped_vehicle = Some(gun_entity);
            inv.weapon_visibility = WeaponVisibility(1);
            let row = w.get::<&mut RuntimeWeapon>(gun_entity);
            if let Ok(mut rw) = row {
                rw.owner = hero;
                rw.player = player;
            }
        }
        self.gun_row_seen = true;
        let players = self.script_host.borrow().player().roster.iter().filter(|p| p.viewport != -1).count() as u32;
        let guids = self.guids.clone();
        let w = world.borrow();
        let aim_point = self.script_host.borrow().player().roster.local().map_or([0.0; 3], |p| p.reticle.aim);
        let mut reported = std::mem::take(&mut self.mapper_reported);
        let r = self.runtime.gameplay.with_fire_host(&w, players, |host| {
            let mut weapons = mercs2_engine::onfoot::EcsMapperWeapons { world: &w, guids: &guids, host, reported: &mut reported };
            mercs2_engine::onfoot::seated_gun_trigger(record, gun, aim_point, &mut weapons)
        });
        self.mapper_reported = reported;
        if let Err(e) = r {
            if self.action_logged.insert(format!("seatgun {e}")) {
                eprintln!("[weapons] seated gun 0x{gun:08X}: {e}");
            }
        }
    }

    /// The hero's Use takes an entrance whose seat has a gun (`GunMounts` row for the seat's name): from the start of the
    /// get-in his inventory's visibility word `+0x28` is 1 and his carried weapons' render objects are hidden
    /// (HANDOVER_GUNREAD_3C: 0.14 s after the press, while he still walks to the car; undone when he stands on the ground).
    /// Every inventory slot's weapon is hidden; the ones the stream already hides are left as they were.
    /// OPEN: the driver's and passenger's seats were not measured (the hero never entered the driver's seat in the rig), so
    /// only a gun seat does this; the exe's writer of `+0x28` is not read.
    fn hide_weapons_for_gun_seat(&mut self, world: &std::cell::RefCell<mercs2_core::World>, entrance: u32, rider: u32) {
        use mercs2_engine::combat::components::{RuntimeInventory, WeaponVisibility};
        let Some(stream) = self.stream.clone() else { return };
        let hero = self.script_host.borrow().local_character();
        if hero != Some(u64::from(rider)) {
            return;
        }
        let gun_seat = {
            let sw = stream.borrow();
            sw.entrance_seat(entrance, rider).is_some_and(|seat| {
                let vehicle = sw.seat_vehicle(seat);
                let name = sw.seat_template(seat).map(|s| s.name);
                let entity = self.guids.borrow().entity_of(vehicle);
                let w = world.borrow();
                entity.zip(name).is_some_and(|(e, n)| w.get::<&mercs2_engine::vehicle::GunMounts>(e).is_ok_and(|g| g.of_seat(n).is_some()))
            })
        };
        if !gun_seat {
            return;
        }
        let Some(rider_entity) = self.guids.borrow().entity_of(rider) else { return };
        let w = world.borrow();
        let Ok(mut inv) = w.get::<&mut RuntimeInventory>(rider_entity) else { return };
        inv.weapon_visibility = WeaponVisibility(1);
        let carried = [inv.equipped_primary, inv.equipped_secondary, inv.last_primary, inv.last_secondary];
        let mut sw = stream.borrow_mut();
        for e in carried.into_iter().flatten() {
            let Some(key) = self.guids.borrow().key_of(e) else { continue };
            if !sw.is_hidden(key) {
                sw.set_visible(key, false);
                self.hidden_weapons.push(key);
            }
        }
    }

    /// The gun of the seat each AI gunner sits in is his, as the hero's is ([`Self::seated_gun_step`]): his RuntimeInventory
    /// `equipped_vehicle` is the gun and the gun's owner is him, so the mind's weapon is the gun (`minds::gun_of`). The mind
    /// has given every agent its seat in this step; whoever is no gunner in a gun seat any more lets go of the gun (owner 0,
    /// slot cleared). The hero is left to [`Self::seated_gun_step`]. Each frame: the state is the seat's, not a record kept.
    fn join_soldier_guns(&mut self, world: &std::cell::RefCell<mercs2_core::World>) {
        use mercs2_engine::combat::components::{RuntimeInventory, RuntimeWeapon};
        let hero = self.script_host.borrow().local_character();
        let mut wanted: Vec<(u32, Option<(u32, mercs2_core::Entity)>)> = Vec::new();
        {
            let ai = self.runtime.ai.borrow();
            for handle in ai.agent_list.iter() {
                let a = ai.agent(*handle);
                if hero == Some(u64::from(a.guid)) {
                    continue;
                }
                let gun = mercs2_engine::minds::seat_has_gun(a.kind())
                    .then(|| self.script_host.borrow().seat_of(u64::from(a.guid)))
                    .flatten()
                    .and_then(|(vehicle, kind)| Some((u32::try_from(vehicle).ok()?, kind)))
                    .and_then(|(vehicle, kind)| self.seat_gun(&world.borrow(), vehicle, kind));
                if gun.is_none() && mercs2_engine::minds::seat_has_gun(a.kind()) && self.action_logged.insert(format!("gunner without gun {:08X}", a.guid)) {
                    println!("[mind] 0x{:08X}: a gunner's seat has no gun the world joins (seat_gun)", a.guid);
                }
                wanted.push((a.guid, gun));
            }
        }
        let guids = self.guids.borrow();
        let w = world.borrow();
        for (guid, gun) in wanted {
            let Some(rider) = guids.entity_of(guid) else { continue };
            let Ok(mut inv) = w.get::<&mut RuntimeInventory>(rider) else { continue };
            let want = gun.map(|(_, e)| e);
            if inv.equipped_vehicle == want {
                continue;
            }
            if let Some(old) = inv.equipped_vehicle {
                if let Ok(mut rw) = w.get::<&mut RuntimeWeapon>(old) {
                    rw.owner = 0;
                    rw.player = 0;
                }
            }
            inv.equipped_vehicle = want;
            match gun {
                Some((key, g)) => {
                    println!("[mind] 0x{guid:08X}: joined the seat's gun 0x{key:08X}");
                    if let Ok(mut rw) = w.get::<&mut RuntimeWeapon>(g) {
                        rw.owner = guid;
                        rw.player = 0;
                    }
                }
                None => println!("[mind] 0x{guid:08X}: let go of the seat's gun"),
            }
        }
    }

    /// The rider's seat slot lets go of the gun: `+0x08` 0 and the gun's owner 0 (`vehicles/gunner_weapons_seat`: both change in
    /// the frame the camera object leaves the turret class, 0.09 s after the exit press, 1.6 s before he stands on the
    /// ground). The visibility word and the hidden weapons stay ([`Self::unmount_gun`]).
    fn release_gun_seat(&mut self, world: &std::cell::RefCell<mercs2_core::World>, hero: Option<u32>) {
        use mercs2_engine::combat::components::{RuntimeInventory, RuntimeWeapon};
        let Some(rider) = hero.and_then(|h| self.guids.borrow().entity_of(h)) else { return };
        let w = world.borrow();
        let Ok(mut inv) = w.get::<&mut RuntimeInventory>(rider) else { return };
        if let Some(g) = inv.equipped_vehicle.take() {
            let row = w.get::<&mut RuntimeWeapon>(g);
            if let Ok(mut rw) = row {
                rw.owner = 0;
                rw.player = 0;
            }
        }
    }

    /// The rider is out of the gun's seat for good, or his get-in was broken off: `+0x08` 0, the gun's owner 0, visibility 0
    /// (an on-foot human's, 44 of 78 captured), and the weapons [`Self::hide_weapons_for_gun_seat`] hid are shown again.
    fn unmount_gun(&mut self, world: &std::cell::RefCell<mercs2_core::World>, hero: Option<u32>) {
        use mercs2_engine::combat::components::{RuntimeInventory, WeaponVisibility};
        if let Some(stream) = self.stream.as_ref() {
            let mut sw = stream.borrow_mut();
            for key in self.hidden_weapons.drain(..) {
                sw.set_visible(key, true);
            }
        }
        self.release_gun_seat(world, hero);
        let Some(rider) = hero.and_then(|h| self.guids.borrow().entity_of(h)) else { return };
        let w = world.borrow();
        let Ok(mut inv) = w.get::<&mut RuntimeInventory>(rider) else { return };
        inv.weapon_visibility = WeaponVisibility(0);
    }

    /// The seat pump's ring loop `0x53F400` ([`StreamingWorld::rider_ring_event`]) on the messages its reader took from the AI
    /// message ring since the last step: the RiderLink state machine of every rider, the hero's among them. DEPARTURE: it runs
    /// here, after the step, and not inside the seat pump, because the pump holds no streaming world (as
    /// [`Self::run_entrance_enters`]); the message a state posts reaches the HumanStateMachine's reader in the next step.
    fn run_seat_ring(&mut self, world: &std::cell::RefCell<mercs2_core::World>) {
        let messages = self.runtime.havok_game.ai_ring.take_seat_records();
        if messages.is_empty() {
            return;
        }
        let hero = self.script_host.borrow().local_character();
        let before = self.script_host.borrow().hero_seat().map(|(v, _)| v);
        if let Err(e) = self.script_host.borrow_mut().rider_ring(&messages) {
            if !std::mem::replace(&mut self.entrance_error_logged, true) {
                println!("[riding] LOG: the seat pump's ring loop 0x53F400 failed and the game goes on: {e}");
            }
        }
        self.apply_seat_changes(world);
        let after = self.script_host.borrow().hero_seat().map(|(v, _)| v);
        if let (Some(vehicle), None, Some(hero)) = (before, after, hero) {
            self.hero_left_vehicle(world, vehicle, hero);
        }
    }

    /// The context-action chooser `0x4B30B0` for the local hero ([`mercs2_engine::script::ScriptHost::context_frame`]): the
    /// object whose action is shown, if any. A stream not yet up answers nothing.
    fn run_context_actions(&mut self, hero: u64, controlling: bool) -> Option<u64> {
        let stream = self.stream.clone()?;
        let sw = stream.borrow();
        let at = u32::try_from(hero).ok().and_then(|h| sw.transform_of(h)).map(|t| t.0);
        let position = |g: u64| u32::try_from(g).ok().and_then(|g| sw.transform_of(g)).map(|t| t.0);
        let owner = self.script_host.borrow().local_player().unwrap_or(hero);
        match self.script.context_frame(hero, owner, controlling, at, &position) {
            Ok(shown) => shown,
            Err(e) => {
                eprintln!("[context] LOG: SetContextActionMessage: {e}");
                None
            }
        }
    }

    /// The on-foot state's part of the player's Use. The use query `0x69BE60` takes the entrance of the list the last tick
    /// made (`0x5333C0`, [`StreamingWorld::entrance_choice`]); a Use press with one posts the link event kind 0 (`0x69D24D`:
    /// the hero, the entrance, seat 0, the position `[0x11766F0..F8]`) into the queue `0x11CA560`; then the list for the
    /// next tick is made (`0x6A8200`, [`mercs2_engine::entrance_use::entrance_list`]), after the query as the tick orders
    /// them (`0x6A099E`, `0x6A0C27`). The reach is read to the reticle's origin and direction (`player+0x130`, `+0x13C`), taken
    /// as the camera point `[player+8]+0x44` and its facing.
    ///
    /// Not run, named once: the query's other kinds (`player+0x84` kind 0x10, a ladder `0x540500`, the pick-up
    /// `0x5285C0` kinds 2 and 3, `player+0x15C` kind 1), the kind `0x69B460` an entrance answers and the press gate
    /// `0x6A1850` / `0x534350` (so an ObjectScript gets no `Use`, `0x56B2E6`, `0x699361`, `0x6993A6`).
    fn on_foot_use(&mut self, world: &std::cell::RefCell<mercs2_core::World>, hero: u64, use_edge: bool) {
        use mercs2_engine::entrance_use::{entrance_list, ListHero};
        let Some(stream) = self.stream.clone() else { return };
        let Ok(hero) = u32::try_from(hero) else { return };
        let (position, view) = {
            let host = self.script_host.borrow();
            let reticle = host.player().roster.local().map(|p| p.reticle);
            (stream.borrow().transform_of(hero).map(|t| t.0), reticle)
        };
        let Some(view) = view else { return };
        let preferred = u32::try_from(view.target).unwrap_or(0);
        if use_edge {
            if !self.use_logged {
                self.use_logged = true;
                println!("[unported] 0x0069BE60 Use: the use query runs only its entrance kind: player+0x84 (0x10), the ladder 0x540500, the pick-up 0x5285C0 (2, 3) and player+0x15C (1) do not, and the kind 0x69B460 answers, the gate 0x6A1850 and 0x534350 are not read, so no ObjectScript gets `Use` (0x56B2E6, 0x699361, 0x6993A6)");
            }
            {
                let sw = stream.borrow();
                let vehicle_at = |e: u32| sw.entrance_vehicle(e).and_then(|v| sw.transform_of(v)).map(|t| t.0);
                println!("[entrance] Use: the hero at {position:?}, the reticle from {:?} toward {:?}", view.origin, view.direction);
                for r in sw.entrance_usable_rows() {
                    println!(
                        "[entrance]   row 0x{:08X} hard point 0x{:08X} radius {} flags 0x{:X} at {:?}, its vehicle 0x{:08X} at {:?}{}",
                        r.entrance,
                        sw.entrance_hard_point(r.entrance).unwrap_or(0),
                        r.radius,
                        r.flags,
                        r.position,
                        r.vehicle,
                        vehicle_at(r.entrance),
                        if self.use_list.contains(&r.entrance) { " LISTED" } else { "" }
                    );
                }
            }
            let chosen = position.and_then(|at| stream.borrow().entrance_choice(&self.use_list, hero, at, preferred));
            match chosen {
                Some((entrance, seat)) => {
                    let sw = stream.borrow();
                    println!(
                        "[entrance] Use: entrance 0x{entrance:08X} (hard point 0x{:08X}, vehicle 0x{:08X}) leads to seat 0x{seat:08X} (kind {:?}); list {:08X?}",
                        sw.entrance_hard_point(entrance).unwrap_or(0),
                        sw.entrance_vehicle(entrance).unwrap_or(0),
                        sw.seat_code(seat),
                        self.use_list
                    );
                    let position = mercs2_engine::havok::ZERO_VECTOR_11766F0.map(f32::to_bits);
                    self.runtime.havok_game.post_link_event(&mercs2_engine::subscriber_queue::LinkEvent { position, kind: 0, object: hero, target: entrance, ..Default::default() });
                }
                None => println!("[entrance] Use: nothing usable (list {:08X?})", self.use_list),
            }
        }
        self.entrance_prompt(&stream, hero, position, preferred);
        let hero_view = position.map(|position| ListHero { position, camera: view.origin, direction: view.direction });
        let rows = stream.borrow().entrance_usable_rows();
        let w = world.borrow();
        let guids = self.guids.borrow();
        let health = |vehicle: u32| guids.entity_of(vehicle).and_then(|e| w.get::<&mercs2_core::Health>(e).ok().map(|h| h.cur));
        let (list, reached) = entrance_list(false, hero_view, &rows, &health);
        if reached.hijack_container && !std::mem::replace(&mut self.use_reached_logged.0, true) {
            println!("[unported] 0x006A8332 a bHijackOnly entrance needs a row of 0x17C0418, which the port does not hold: such entrances are not listed");
        }
        if reached.reach_branches && !std::mem::replace(&mut self.use_reached_logged.1, true) {
            println!("[unported] 0x006A8392 (..0x6A84BD) the reach beyond the row's radius for a bLongSearchDistance or bLadder entrance (0x4271A0, 0x432740, the water query 0x480440): the reach is 1.0");
        }
        drop((w, guids));
        self.use_list = list;
    }

    /// The label setter `0x6A0C40` for the entrance the use query takes (`0x69BE60` over the list the last tick made): the
    /// hero's use kind and its target vehicle, handed to [`mercs2_script::Script::prompt_frame`] with the vehicle's name
    /// hash. The kind of the seat the entrance leads to is read from the film of the original (driver `d` Drive 6, gunner
    /// `g` Use 9, passenger `p` and the rest Enter 14), not from `0x69B460`, whose other branches are not ported
    /// (STANDINS). No entrance answers kind 0, which removes the line.
    fn entrance_prompt(&mut self, stream: &RefCell<StreamingWorld>, hero: u32, position: Option<[f32; 3]>, preferred: u32) {
        // `Use` names the seat ("Use Gunner Seat"), the others the vehicle ("Drive Raven"), each by its LocalizedName
        // (`0x17BD768`; which of the two a kind takes is read off the original's film, scene `hud/prompts_car`).
        let (kind, vehicle, name) = {
            let sw = stream.borrow();
            let chosen = position.and_then(|at| sw.entrance_choice(&self.use_list, hero, at, preferred));
            match chosen {
                Some((entrance, seat)) => {
                    let kind = match sw.seat_code(seat) {
                        Ok("d") => 6,
                        Ok("g") => 9,
                        _ => 14,
                    };
                    let vehicle = sw.entrance_vehicle(entrance).unwrap_or(0);
                    (kind, vehicle, sw.localized_name(if kind == 9 { seat } else { vehicle }))
                }
                None => (0, 0, None),
            }
        };
        let owner = self.script_host.borrow().local_player().unwrap_or(u64::from(hero));
        if let Err(e) = self.script.prompt_frame(owner, kind, u64::from(vehicle), name) {
            eprintln!("[context] LOG: SetContextActionMessage (use prompt): {e}");
        }
        if kind != 0 && !self.prompt_logged {
            self.prompt_logged = true;
            println!("[unported] 0x006A0C40 the 8th argument of the call and the kinds 1, 2, 3, 4, 5, 0x10 of the setter, and the kinds of 0x69B460 beyond Drive, Use and Enter (ride, pilot, board, hijack, take)");
        }
    }

    /// One drain of human activations and removals ([`drain_human_ops`]) over this game's script host, GUID map and
    /// runtime, the human ops `stream` queued.
    fn apply_human_ops(&mut self, world: &std::cell::RefCell<mercs2_core::World>, stream: &RefCell<StreamingWorld>, ops: Vec<mercs2_engine::game_world::HavokOp>) {
        // The hero's activation place, read before the drain takes the op: his switch-on puts his visual back there.
        let hero = self.hero_key().and_then(|key| activation_place(&ops, key).map(|place| (key, place)));
        self.runtime.drain_human_ops(&self.script_host, &self.guids, world, stream, ops, &mut self.unported_listeners);
        if let Some((key, place)) = hero {
            self.restore_hero(world, stream, key, place);
        }
        mercs2_engine::script_host::drain_object_scripts(&self.script, &self.script_host, stream, world);
    }

    /// The hero's key: the character the local player possesses (setup's).
    fn hero_key(&self) -> Option<u32> {
        let character = self.script_host.borrow().player().roster.local().map(|p| p.character).filter(|&c| c != 0)?;
        u32::try_from(character).ok()
    }

    /// The hero's switch-on: when his activation drained and he has no model (the switch-off took it, [`release_human`]), his
    /// visual goes back on him at the place the activation gives him, by the join setup uses ([`join_hero_visual`]), with the
    /// Health his switch-on gives him ([`StreamingWorld::hero_health`]). Before setup there is no visual yet: the boot's
    /// activation is the one setup builds him on. A join that fails is logged and the game goes on without his visual.
    fn restore_hero(&mut self, world: &RefCell<mercs2_core::World>, stream: &RefCell<StreamingWorld>, key: u32, place: Transform) {
        let Some(visual) = self.hero_visual.clone() else { return };
        let has_model = self.guids.borrow().entity_of(key).is_some_and(|e| world.borrow().get::<&ModelRef>(e).is_ok());
        if has_model {
            return;
        }
        let health = stream.borrow().hero_health(key);
        let e = match join_hero_visual(&mut world.borrow_mut(), &self.guids.borrow(), key, place, &visual, health) {
            Ok(e) => e,
            Err(err) => {
                eprintln!("[hero] 0x{key:08X} switch-on: his visual did not join, the game goes on without it: {err}");
                return;
            }
        };
        self.player.entity = Some(e);
        self.player.place(&mut world.borrow_mut(), place.translation);
        println!("[hero] 0x{key:08X} switched on at {:?}: model 0x{:08X} put back on him at his activation", place.translation, visual.model);
    }

    /// One controller pass ([`mercs2_engine::spawn::update_human_controllers`]) over `world` with `dt`, the streaming world
    /// `stream` building and releasing soldier nodes: a line per dispatch and per node the release walk hands back (with the
    /// pool's free list after it), and each unported part the pass reached logged once
    /// ([`mercs2_engine::spawn::UNPORTED_IN_UPDATE`]).
    fn update_controllers(&mut self, world: &std::cell::RefCell<mercs2_core::World>, stream: &RefCell<StreamingWorld>, dt: f32) {
        // The human actors' step `FUN_00426BD0` (RTHuman `+0x18` towards `+0x1C`) runs before the controller pass that poses
        // from `+0x18` (`aim_pose`, `0x740130`); the fire tick that writes `+0x1C` runs in the frame update, before this.
        mercs2_engine::spawn::facing_pass(&mut world.borrow_mut(), self.player.entity.map(|e| (e, self.player.facing_target())));
        mercs2_engine::spawn::aim_pitch_pass(&mut world.borrow_mut(), dt);
        let passes = {
            let host = self.script_host.borrow();
            let rng = host.game_rng();
            let mut rng = rng.borrow_mut();
            // The hero's on-foot move (`0x428C70`, `self.player`): its proxy velocity and start-ramp state +0x184.
            let player = self.player.entity.and_then(|e| self.guids.borrow().key_of(e)).map(|key| {
                (key, mercs2_engine::spawn::PlayerMotion { velocity: self.player.velocity.to_array(), start_state: self.player.start_state(), heading: self.player.heading().to_array() })
            });
            let mut reads = ControllerReads { stream, guids: &self.guids, host: &host, player, anim: self.human_anim.as_ref() };
            // The controllers' damage messages (0x696C90), whose staggers reach the state machine through the ring.
            let slots = self.runtime.havok_game.damage_queue.take_controllers();
            let (posts, params) = mercs2_engine::spawn::controllers_struck(&world.borrow(), &slots, &mut reads, &|template| self.runtime.gameplay.damage_key(template)).unwrap_or_else(|e| panic!("[anim] {e}"));
            for (guid, p) in params {
                if let Some(e) = self.guids.borrow().entity_of(guid) {
                    let _ = world.borrow_mut().insert_one(e, p);
                }
            }
            let passes = mercs2_engine::spawn::update_human_controllers(&world.borrow(), &mut self.runtime.havok_game.transition_queue, dt, &mut rng, &mut reads)
                .unwrap_or_else(|e| panic!("[anim] {e}"));
            for m in posts.into_iter().chain(passes.iter().flat_map(|p| p.posts.iter().copied())) {
                self.runtime.havok_game.ai_ring.post(m);
            }
            passes
        };
        self.update_ragdolls(world, stream, &passes, dt);
        for p in &passes {
            if let Err(e) = stream.borrow_mut().relink_posed(&mut world.borrow_mut(), p.guid) {
                eprintln!("[riding] the pose job's link post for 0x{:08X}: {e}", p.guid);
            }
        }
        let hero = self.player.entity.and_then(|e| self.guids.borrow().key_of(e));
        for p in &passes {
            if Some(p.guid) == hero {
                self.hero_unported.clone_from(&p.unported);
            }
            self.weapon_clip_events.extend_from_slice(&p.clip_events);
            self.runtime.havok_game.clip_events.post(&p.clip_events);
            // The `opendoor` / `closedoor` events of a rider's enter and exit clips send the open / close command of the entrance's door
            // (`DoorName`; INFERRED: the event names no door) through the door ring (`0x4E57D0`).
            let h = mercs2_formats::hash::pandemic_hash_m2;
            for e in p.clip_events.iter().filter(|e| e.b == h("opendoor") || e.b == h("closedoor")) {
                let kind = if e.b == h("opendoor") { mercs2_engine::anim::bone_controllers::door_message::OPEN } else { mercs2_engine::anim::bone_controllers::door_message::CLOSE };
                let door = stream.borrow().rider_link_state(p.guid).and_then(|(_, row)| stream.borrow().entrance_door(row[2]));
                match door {
                    Some((vehicle, name)) => {
                        println!("[entrance] rider 0x{:08X}: clip event 0x{:08X} (category 0x{:08X}): door 0x{name:08X} of 0x{vehicle:08X} {} posted on the door ring", p.guid, e.b, e.a, if kind == 0 { "open" } else { "close" });
                        self.script_host.borrow_mut().post_door(mercs2_engine::anim::bone_controllers::DoorMessage { kind, entity: vehicle, name, flag: 0 });
                    }
                    None => println!("[unported] 0x004E57D0 rider 0x{:08X}: clip event 0x{:08X} names a door but the rider has no entrance with a door", p.guid, e.b),
                }
            }
            for &stance in &p.dispatched {
                println!("[anim] human 0x{:08X}: controller Update 0x689980 dispatched stance 0x{stance:08X} (0x689B90)", p.guid);
            }
            for &w in &p.released_wrappers {
                let (free, used) = stream.borrow().soldier_pool_lists().unwrap_or_default();
                println!("[anim] human 0x{:08X}: release walk 0x6320B0 handed soldier node wrapper {w} back to the pool (0x68C070); free list {free:?}, used {used:?}", p.guid);
            }
            for &a in &p.unported {
                if self.unported_in_controllers.insert((p.guid, a)) {
                    let (_, what, owner) = mercs2_engine::spawn::UNPORTED_IN_UPDATE.iter().find(|u| u.0 == a).unwrap_or_else(|| panic!("[anim] unported 0x{a:08X} has no entry"));
                    println!("[unported] 0x{a:08X} human 0x{:08X}: controller Update reached it, {what}; stream {owner}; the Update goes on", p.guid);
                }
            }
        }
    }

    /// The ragdolls of the dead ([`mercs2_engine::ragdoll::update`]), on the poses of `passes`; the model they are built from is
    /// read the first time.
    fn update_ragdolls(&mut self, world: &std::cell::RefCell<mercs2_core::World>, stream: &RefCell<StreamingWorld>, passes: &[mercs2_engine::spawn::ControllerPass], dt: f32) {
        // The staggers' headings of the drain's records, to the human actors (`0x68A11C` → `0x42AB80`).
        for p in passes {
            for &yaw in &p.turns {
                let entity = self.guids.borrow().entity_of(p.guid);
                let actor = entity.and_then(|e| world.borrow().get::<&mercs2_engine::physics::hkp::character::HumanPhysicsActor>(e).ok().map(|a| (*a).clone()));
                if let Some(actor) = actor {
                    self.runtime.havok_game.turn_human(&mut self.runtime.havok, &actor, yaw);
                }
            }
        }
        let starts: Vec<_> = passes.iter().filter_map(|p| p.ragdoll.map(|r| (p.guid, r))).collect();
        let transitions: Vec<u32> = passes.iter().flat_map(|p| std::iter::repeat_n(p.guid, p.ragdoll_transitions)).collect();
        let rt = &mut self.runtime;
        if starts.is_empty() && transitions.is_empty() && rt.havok_game.ragdolls.is_empty() {
            return;
        }
        if let Err(e) = mercs2_engine::ragdoll::load_template(&mut rt.havok_game, stream) {
            rt.havok_game.note_unported(format!("0x43D800: no ragdoll is built: {e}"));
            return;
        }
        let guids = &self.guids;
        let host = self.script_host.borrow();
        let mut reads = ControllerReads { stream, guids, host: &host, player: None, anim: self.human_anim.as_ref() };
        let mut skeleton = |guid| mercs2_engine::spawn::ControllerWorld::skeleton(&mut reads, guid);
        let mut ragdoll_reads = mercs2_engine::ragdoll::Reads {
            entity_of: &|guid| guids.borrow().entity_of(guid),
            skeleton: &mut skeleton,
            records: &|guid| mercs2_engine::spawn::instance_pose_records(guids, guid),
        };
        // The RagdollController's `+0x34` on the transitions the controller pass's own drain took (posted after the frame's
        // animation slot).
        for guid in transitions {
            mercs2_engine::ragdoll::transition(&mut world.borrow_mut(), &mut rt.havok_game, &mut rt.havok, guid, &mut ragdoll_reads);
        }
        let stands = mercs2_engine::ragdoll::update(&mut world.borrow_mut(), &mut rt.havok_game, &mut rt.havok, &starts, dt, &mut ragdoll_reads);
        for m in stands {
            rt.havok_game.ai_ring.post(m);
        }
    }

    /// The agents' think (`0x58E9C0`, after the sweep of their records) and what they order their bodies and weapons to do
    /// ([`mercs2_engine::minds`]).
    fn think_minds(&mut self, world: &std::cell::RefCell<mercs2_core::World>, stream: &RefCell<StreamingWorld>, dt: f32) {
        let shots = self.script_host.borrow_mut().shots_fired();
        let orders = {
            let solid = self.runtime.gameplay.physics();
            let mut ai = self.runtime.ai.borrow_mut();
            let rng = self.script_host.borrow().game_rng();
            let players = self.script_host.borrow().player().roster.iter().filter(|p| p.character != 0).map(|p| (p.character as u32, self.player.gait as u8)).collect();
            let drop_zones = ai.drop_zones.clone();
            let mut asks = mercs2_engine::minds::Asks { havok: &self.runtime.havok, game: &self.runtime.havok_game, rng: &rng, reported: &mut self.mapper_reported, claims: Default::default(), throw_wait: 0.0, vehicles: Default::default(), players, drop_zones, viewers: self.script_host.borrow().viewers() };
            let orders = mercs2_engine::minds::think(&world.borrow(), &self.guids, &mut stream.borrow_mut(), &mut ai, solid, dt, &shots, &mut asks);
            self.script_host.borrow_mut().orders_over(mercs2_engine::minds::orders_over(&mut ai));
            orders
        };
        self.run_drop_zones(stream, dt);
        self.join_soldier_guns(world);
        for event in mercs2_engine::minds::link_posts(&orders) {
            self.runtime.havok_game.post_link_event(&event);
        }
        // the pilots' controls (`0x538C00`): the ring drops what does not fit (cap 100), as the exe's does
        if let Err(e) = self.runtime.gameplay.post_controls(mercs2_engine::vehicle::VehicleClass::Helicopter, &mercs2_engine::minds::heli_posts(&orders)) {
            println!("[mind] {e}");
        }
        if orders.is_empty() {
            return;
        }
        if let Err(e) = mercs2_engine::minds::order_bodies(&mut world.borrow_mut(), &self.guids, &orders) {
            println!("[mind] {e}");
        }
        for m in mercs2_engine::minds::state_posts(&orders) {
            if !self.runtime.havok_game.ai_ring.post(m) {
                println!("[mind] the AI message ring dropped 0x{:08X}'s event 0x{:08X}", m[0], m[1]);
            }
        }
        let players = self.script_host.borrow().player().roster.iter().filter(|p| p.viewport != -1).count() as u32;
        let guids = self.guids.clone();
        let mut reported = std::mem::take(&mut self.mapper_reported);
        let w = world.borrow();
        let done = self.runtime.gameplay.with_fire_host(&w, players, |host| {
            let mut weapons = mercs2_engine::onfoot::EcsMapperWeapons { world: &w, guids: &guids, host, reported: &mut reported };
            mercs2_engine::minds::order_weapons(&w, &guids, &mut weapons, &orders)
        });
        self.mapper_reported = reported;
        match done {
            Ok(ports) => self.reload_ports.posts.extend(ports.posts),
            Err(e) => println!("[mind] {e}"),
        }
    }

    /// The AI manager's drop-zone run `0x567890` (`0x58E792`, once a frame: `[0xDFBD77]` is 0, [`mercs2_engine::ai::AiWorld::
    /// networked_client`]): each request one search step; an ended one's callback runs in Lua at once, the ground lent as
    /// to the other calls into Lua this step makes, and what a callback queues is stepped in the same run. INFERRED: the
    /// place after the agents' think inside `0x58E660`.
    fn run_drop_zones(&mut self, stream: &RefCell<StreamingWorld>, dt: f32) {
        let queue = self.runtime.ai.borrow().drop_zones.clone();
        let links = self.script_host.borrow().physical_links();
        let mut asks = mercs2_engine::minds::DropZoneAsks { havok: &self.runtime.havok, game: &self.runtime.havok_game, water: &self.runtime.water, stream, links: &links, guids: &self.guids };
        let ground = mercs2_engine::script_host::LentGround { havok_game: &self.runtime.havok_game, havok: &self.runtime.havok, water: &self.runtime.water };
        let (script, host) = (&self.script, &self.script_host);
        let mut deliver = |callback: (i32, i32), found: bool, at: [f32; 3]| {
            mercs2_engine::script_host::GameScriptHost::lend_ground(host, &ground, || {
                if let Err(e) = script.fire_drop_zone(callback, found, at) {
                    eprintln!("[script] Ai.TestDropZone callback: {e:?}");
                }
            });
        };
        if let Err(e) = mercs2_engine::ai::drop_zone::run(&queue, dt, &mut asks, &mut deliver) {
            println!("[dropzone] 0x567890: {e}");
        }
    }

    /// `FUN_822FAB50`'s retry of the pending full-agent requests
    /// ([`mercs2_engine::locomotion::retry_pending_agents`]), once a step after the human-op drain.
    fn retry_pending_agents(&mut self, world: &std::cell::RefCell<mercs2_core::World>) {
        let host = self.script_host.borrow();
        let guids = self.guids.borrow();
        let rt = &mut self.runtime;
        let stream = host.stream();
        let rng = host.game_rng();
        let mut rng = rng.borrow_mut();
        let inputs_of = |ecs: &mercs2_core::World, guid| {
            let s = stream.as_ref().ok_or_else(|| format!("the agent of 0x{guid:08X} is built with no streaming world attached"))?;
            mercs2_engine::locomotion::agent_inputs(ecs, &guids, &s.borrow(), guid)
        };
        // the retry builds agents only: no HumanAnimationSystem complete runs in it
        let mut agents = mercs2_engine::locomotion::AgentWorld { rng: &mut rng, inputs_of: &inputs_of, soldier: None, hsm_of: None, equipment: None };
        mercs2_engine::locomotion::retry_pending_agents(&world.borrow(), &rt.havok_game, &mut rt.ai.borrow_mut(), &|guid| guids.entity_of(guid), &|guid| mercs2_engine::riding::seated_in(&host, guid), &mut agents)
            .unwrap_or_else(|e| panic!("[npc] {e}"));
    }

    /// The effects of what the kills and the shots spawned (an explosion, a round, a muzzle flash, a shell, and their linked
    /// children): each entity's `RedEffectComponent` (complete `0x0066E350` -> `0x00488D70`) starts where the entity is and
    /// follows it (`0x00665AF0`, the RuntimeSceneObject record's frame, else the SceneObject row's). With `AutoDelete` it
    /// emits for `Duration` seconds and the entity goes when it has ended (INFERRED: that delete is not read); without, for as
    /// long as the entity is awake (`0x00488DDC`–`0x00488E5D`). One whose entity is gone or asleep emits no more.
    fn play_spawned_effects(&mut self, ctx: &mut mercs2_engine::app::Ctx) {
        let Some(stream) = self.stream.clone() else { return };
        let guids = self.guids.clone();
        let frame_of = |key: u32| {
            let guids = guids.borrow();
            guids.runtime_scene(key).map(|r| (r.pos, r.quat)).or_else(|| guids.scene_frame(key))
        };
        let spawned = stream.borrow_mut().take_spawned_effects();
        for (key, template) in spawned {
            let Some(red) = self.runtime.gameplay.red_effect(template) else { continue };
            let Some((pos, quat)) = frame_of(key) else { continue };
            let deletes = red.auto_delete != 0;
            let starter = mercs2_engine::fx_sim::Starter { duration: if deletes { red.duration } else { 0.0 }, per_metre: red.particles_per_meter };
            // What a state's script starts is in no list at the start: its effect is read when it is first asked for.
            if !self.impact_effects.contains_key(&red.effect) && !self.fx_reported.contains(&red.effect) {
                match stream.borrow_mut().read_effect(red.effect) {
                    Ok(Some(effect)) => {
                        self.impact_effects.insert(red.effect, effect);
                    }
                    Ok(None) => {}
                    Err(e) => println!("[fx] the effect 0x{:08X} of template 0x{template:08X} does not read: {e}", red.effect),
                }
            }
            let started = match self.impact_effects.get(&red.effect) {
                Some(effect) => ctx.scene.fx_start_effect(ctx.scope, effect, starter, pos, false),
                None => Err("it is not in the archive".to_string()),
            };
            match started {
                Ok(id) => {
                    if let Some(active) = ctx.scene.fx_effect_mut(id) {
                        active.sim.set_rotation(mercs2_core::glam::Quat::from_array(quat));
                    }
                    if self.fx_reported.insert(template) {
                        println!("[fx] 0x{key:08X} of 0x{template:08X} plays 0x{:08X} at ({:.1}, {:.1}, {:.1}), {starter:?} (once per template)", red.effect, pos[0], pos[1], pos[2]);
                    }
                    self.live_spawned.push((id, key, deletes));
                }
                Err(e) => {
                    if self.fx_reported.insert(red.effect) {
                        println!("[fx] the effect 0x{:08X} of template 0x{template:08X} shows nothing: {e}", red.effect);
                    }
                    if deletes {
                        self.runtime.gameplay.delete_entity(key);
                    }
                }
            }
        }
        let gameplay = &mut self.runtime.gameplay;
        let scene = &mut *ctx.scene;
        self.live_spawned.retain(|&(id, key, deletes)| {
            let Some(active) = scene.fx_effect_mut(id) else {
                if deletes {
                    gameplay.delete_entity(key);
                }
                return false;
            };
            let awake = guids.borrow().state(key) == Some(2);
            match frame_of(key).filter(|_| awake) {
                Some((pos, quat)) => {
                    active.sim.set_position(Vec3::from(pos));
                    active.sim.set_rotation(Quat::from_array(quat));
                }
                None => active.sim.stop(),
            }
            true
        });
    }

    /// [`mercs2_engine::app::Game::render_prep`].
    fn prepare_render(&mut self, ctx: &mut mercs2_engine::app::Ctx) {
        self.water_clock.set(self.runtime.water.waterline().time);
        // The lights of the runtime entities follow their rows, which the frame's link pass has written.
        if let Some(stream) = &self.stream {
            let rng = self.script_host.borrow().game_rng();
            stream.borrow_mut().step_round_visuals(&mut *ctx.scene, &mut ctx.world.borrow_mut()).unwrap_or_else(|e| println!("[rounds] {e}"));
            let hooks: Vec<u32> = self.runtime.havok_game.winch_hooks(&self.runtime.havok).into_iter().map(|h| h.0).collect();
            stream.borrow_mut().step_winch_hooks(&mut *ctx.scene, &mut ctx.world.borrow_mut(), &hooks).unwrap_or_else(|e| println!("[winch] {e}"));
            stream.borrow_mut().step_light_animations(ctx.dt, &mut || rng.borrow_mut().next_unit());
            stream.borrow().present_lights(&mut *ctx.scene);
            stream.borrow().present_flares(&mut *ctx.scene);
            let ribbons = stream.borrow_mut().step_ribbons(ctx.dt);
            ctx.scene.set_ribbons(ctx.scope, ribbons);
        }
        // The muzzle gate reads the entities the colour pass drew in the last frame (their keys).
        self.runtime.gameplay.set_drawn_entities(ctx.scene.drawn_last_frame(ctx.scope));
        self.print_camera_trace(ctx);
        // The engine's loading screen fades out over the first of play, until its movie says `close`
        // (the app destroys the widget on its next tick, `0x006097F6`).
        if let Some((_, loading)) = self.loading_flash.as_mut() {
            loading.advance(ctx.dt).unwrap_or_else(|e| panic!("[loading screen] {e}"));
            if loading.closed() {
                self.loading_flash = None;
            }
        }
        // A movie the scripts play during play draws over the world, and the loading screen over it.
        let layers = self.movie_frame(ctx, true);
        ctx.scene.stage_front_layers(&layers);
        // Pump the software mixer at wall-clock rate.
        self.audio.borrow_mut().pump(ctx.dt);
        // The puffs the hits on objects asked for: the template the matrix cell's particle word names is spawned at the hit
        // (`FUN_00673070` at the mark record's frame `+0x1F8`, `0x0049B254`): the effect of its `RedEffectComponent` and of each
        // linked child, the frame's second axis the surface normal ([`mercs2_engine::impact_puff::hit_frame`]).
        {
            let scene = &mut *ctx.scene;
            self.live_puffs.retain(|&id| scene.fx_effect_mut(id).is_some());
        }
        for puff in self.runtime.take_puffs() {
            let Some(template) = self.impact_puffs.get(&puff.particle) else {
                if self.fx_reported.insert(puff.particle) {
                    println!("[fx] the matrix's particle word 0x{:08X} names no worldentity template: its hits show no puff", puff.particle);
                }
                continue;
            };
            let (origin, turn) = (puff.position, puff.rotation);
            for part in &template.parts {
                let Some(effect) = self.impact_effects.get(&part.effect) else { continue };
                let starter = mercs2_engine::fx_sim::Starter { duration: part.duration, per_metre: part.per_metre };
                let at = origin + turn * part.offset;
                match ctx.scene.fx_start_effect(ctx.scope, effect, starter, at.to_array(), false) {
                    Ok(id) => {
                        if let Some(active) = ctx.scene.fx_effect_mut(id) {
                            active.sim.set_rotation(turn * part.rotation);
                        }
                        self.puffs_started += 1;
                        self.live_puffs.push(id);
                        if self.fx_reported.insert(template.key ^ 0x8000_0000) {
                            println!("[fx] a hit starts template {:?} 0x{:08X}: {} effect(s), the first 0x{:08X} for {} s", template.name, template.key, template.parts.len(), part.effect, part.duration);
                        }
                    }
                    Err(e) => println!("[fx] the puff effect 0x{:08X} of {:?} did not start: {e}", part.effect, template.name),
                }
            }
        }
        self.play_spawned_effects(ctx);
        // No port puff is left to show for an impact: its picture and its template's effects are above.
        drop(self.runtime.take_render_impacts());
        // The nodes the objects' state machines switched: a wreck for a body, a door that came off.
        for switches in self.runtime.gameplay.take_node_switches() {
            let mut states = mercs2_engine::destruction::ScopedScene { scene: &mut *ctx.scene, scope: ctx.scope };
            mercs2_engine::destruction::show_nodes(&mut states, &switches);
        }
        // The owners whose shown parts changed have their bodies made anew from the enabled nodes (`0x403180`).
        if let Some(sw) = &self.stream {
            let mut w = ctx.world.borrow_mut();
            if let Err(e) = self.runtime.rebuild_owners(&mut sw.borrow_mut(), &mut w) {
                println!("[rebuild] {e}");
            }
        }

        // Projected decals (W5): feed this frame's live decal pool into the `DecalNode` registered in
        // `setup`. Each `DecalInstance` (bullet hole / scorch / blood, spawned + aged by the combat
        // runtime) becomes a `DecalDraw` — hit point + surface basis + footprint + category + fade —
        // that the node projects as a depth-tested oriented quad. Empty when nothing has been shot yet.
        let decals: Vec<mercs2_engine::scene::DecalDraw> = self
            .runtime
            .decal
            .iter_live()
            .map(|d| mercs2_engine::scene::DecalDraw {
                position: d.position.to_array(),
                normal: d.normal.to_array(),
                tangent: d.tangent.to_array(),
                size: d.size,
                category: decal_category_index(d.def_key),
                alpha: d.alpha(),
            })
            .collect();
        let marks: Vec<mercs2_engine::scene::MarkDraw> = self
            .runtime
            .decal
            .iter_live()
            .filter_map(|d| {
                d.mark.as_ref().map(|m| mercs2_engine::scene::MarkDraw { picture: m.picture, tris: &m.tris, facing: d.normal.to_array(), alpha: d.alpha() })
            })
            .collect();
        for picture in ctx.scene.set_decals(&decals, &marks) {
            if self.fx_reported.insert(picture) {
                println!("[decal] the picture 0x{picture:08X} of a mark was not loaded: its marks are not drawn");
            }
        }

        // The look the atmosphere regions show: the sky/HDR parameters, and the sun's intensity from
        // its LightIntensity. The ambient fill stays the boot branch's (`atmosphere_for`): the data's
        // AmbientColor is a colour, the scene's fill a scalar, and no reduction between them is known.
        let atmo = self.script_host.borrow().atmosphere_regions().borrow().live().clone();
        if let Some((_, ambient)) = atmosphere_for(self.spawn_interior) {
            ctx.scene.set_sun(atmo.light_intensity, ambient);
        }
        ctx.scene.set_shadow_base_distance(self.script_host.borrow().shadow_base_distance());
        let shadow_sun = mercs2_engine::atmosphere_regions::derive(&atmo).shadow_sun;
        ctx.scene.set_atmosphere(atmo);

        // Directional shadow key light, over the camera's view. Outdoors it travels away from the shadow
        // sun, `−(L+0x30)` (`0x466BEA`–`0x466C40`); the interior keeps its overhead light, since what
        // switches retail to the interior settings is not read.
        let shadow_dir = if self.spawn_interior { [-0.15, -1.0, 0.1] } else { [-shadow_sun[0], -shadow_sun[1], -shadow_sun[2]] };
        // The height the casters' bounds are swept past: the terrain's (layer 1) under the camera, or 0 where
        // the ray finds none (`0x46E683`–`0x46E827`; the exe's ray answers a frame later).
        let ground = self.shot_view.map_or(0.0, |(view, ..)| {
            let eye = view.inverse().w_axis.truncate();
            let down = mercs2_core::WorldRay { from: eye, to: Vec3::new(eye.x, -1000.0, eye.z), layer_mask: 2, ignore: &[], any_hit: false };
            match mercs2_core::WorldRayQuery::cast_ray(&self.runtime.world_rays(), &down) {
                Ok(hit) => hit.map_or(0.0, |h| h.point.y),
                Err(e) => {
                    println!("[world] shadow ground: no height from the ray under the camera, 0 used: {e}");
                    0.0
                }
            }
        });
        ctx.scene.set_shadow_sun(shadow_dir, ground);
    }
}
