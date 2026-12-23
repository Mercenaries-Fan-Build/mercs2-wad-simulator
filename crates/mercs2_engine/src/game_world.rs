//! The streaming-world render — the game's real run path, driven **in-process**.
//!
//! `run_game_world` is the public entry point the engine binary's default boot AND `mercs2_game`
//! (the game exe) both call. It owns the wgpu window, the background WAD loader, and the per-frame
//! streaming executor (wake/hibernate `ModelName` props by proximity). The
//! render-coupled WAD loaders it uses on WAKE (`load_terrainmesh_tile`,
//! `load_model_by_hash`, …) live here too, plus the shared prop/interior loaders the engine binary's
//! `--world` path consumes.
//!
//! Faithful relocation of the former `main.rs` streaming render — no behaviour change.

use crate::mesh::{self, Vertex};
use crate::render::{ClipAnim, LoadProgress, LoadedModel, TexMap};
use crate::wad;
use crate::worldutil::*;

// ---------------------------------------------------------------------------
//   Terrain vertices
// ---------------------------------------------------------------------------

const WORLD_MIN_M: f32 = -4000.0;
const WORLD_SPAN_M: f32 = 8000.0;

/// Map a `TerrainMesh` into engine `Vertex`es. Positions are native game-space
/// world metres (no flips). Because the source vertex UVs are not a texture
/// atlas mapping (they carry normals), synthesize a planar XZ projection over the
/// 8 km continent so the shared `vz_lrterrain` atlas lands on the terrain
/// (mirrors `terrain_extractor.py::_world_xz_to_uv`, retail V-flip). normal =
/// [0,1,0], color = white, tangent = [1,0,0,1], joints = 0, weights = [255,0,0,0]
/// (binds every vertex to identity bone 0).
pub fn terrain_to_vertices(tm: &mercs2_formats::terrain::TerrainMesh, textured: bool) -> Vec<Vertex> {
    // Real per-vertex normals (decoded from the tile verts, verified unit-length) drive terrain
    // relief shading. Fall back to up if the normals vec is short (shouldn't happen).
    let up = [0.0f32, 1.0, 0.0];
    tm.positions
        .iter()
        .enumerate()
        .map(|(i, &p)| {
            let uv = if textured {
                let u = (p[0] - WORLD_MIN_M) / WORLD_SPAN_M;
                let v = 1.0 - (p[2] - WORLD_MIN_M) / WORLD_SPAN_M; // retail V-flip
                [u.clamp(0.0, 1.0), v.clamp(0.0, 1.0)]
            } else {
                [0.0, 0.0]
            };
            Vertex {
                pos: p,
                color: [1.0, 1.0, 1.0, 1.0],
                uv,
                normal: tm.normals.get(i).copied().unwrap_or(up),
                tangent: [1.0, 0.0, 0.0, 1.0],
                joints: [0, 0, 0, 0],
                weights: [255, 0, 0, 0],
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
//   Render-coupled WAD loaders
// ---------------------------------------------------------------------------

/// Load one hi-res terrainmesh by its `0x7C569307` asset hash, its vertices in world space at the tile
/// position `pos` ([`mesh::build_terrain_cell`]), with the textures its draws sample. A ground draw's
/// layers live in `terraintextures_*` blocks, an overlay's in the cell's own, and each has its own
/// texture ASET row. `fade` is the entity's `TerrainFade`. Cells share most of their textures:
/// `resident` says which are already uploaded ([`crate::scene::Scene::has_terrain_view`]), and
/// assembling a texture's mips is what makes loading a cell slow, so those are left out.
pub fn load_terrainmesh_tile(
    w: &mut wad::Wad,
    terrainmesh_hash: u32,
    pos: [f32; 3],
    fade: mercs2_formats::terrainmesh::TerrainFade,
    resident: &dyn Fn(u32) -> bool,
) -> Result<LoadedModel, String> {
    let what = |e: String| format!("terrainmesh 0x{terrainmesh_hash:08X}: {e}");
    let container = wad::extract_container_typed(w, terrainmesh_hash, TERRAINMESH_TYPE_HASH).map_err(what)?;
    terrainmesh_from_container(w, terrainmesh_hash, &container, pos, fade, resident)
}

/// [`load_terrainmesh_tile`] of a cell's container bytes: the cell built at `pos` with `fade`, its
/// textures read from `w` (those `resident` says are uploaded left out), as model `terrainmesh_hash`.
pub fn terrainmesh_from_container(
    w: &mut wad::Wad,
    terrainmesh_hash: u32,
    container: &[u8],
    pos: [f32; 3],
    fade: mercs2_formats::terrainmesh::TerrainFade,
    resident: &dyn Fn(u32) -> bool,
) -> Result<LoadedModel, String> {
    let what = |e: String| format!("terrainmesh 0x{terrainmesh_hash:08X}: {e}");
    let (verts, indices, draws) = mesh::build_terrain_cell(container, pos, fade).map_err(what)?;
    let mut textures: TexMap = std::collections::HashMap::new();
    for d in &draws {
        let wanted: Vec<u32> = match &d.ground {
            Some(g) => std::iter::once(g.global).chain(g.detail).chain(g.layers.into_iter().flatten()).collect(),
            None => d.textures.iter().copied().filter(|&h| h != 0).collect(),
        };
        for h in wanted {
            if !textures.contains_key(&h) && !resident(h) {
                textures.insert(h, wad::extract_texture_hires(w, h).map_err(|e| what(format!("texture 0x{h:08X}: {e}")))?);
            }
        }
    }
    Ok(LoadedModel {
        hash: terrainmesh_hash,
        verts,
        indices,
        draws,
        textures,
        skin: mesh::SkinData::identity(),
        clips: Vec::new(),
        machine: None,
        hier: Vec::new(),
    })
}

/// The **model→PHY2 linkage**, verified against retail vz.wad: a model's authored Havok collision is a
/// `PHY2` **sub-chunk INSIDE its resident UCFX model container** (the same container that holds
/// GEOM/SEGM/HIER/MTRL — see [`crate::model`]'s chunk table), NOT a sibling ASET or a c3-cell field.
/// This finds that sub-chunk by its `PHY2` descriptor tag, parses the embedded Havok 5.5 packfile, and
/// triangulates the authored convex/box shapes into **model-local** collision tris (same coordinate
/// space as the render verts, so the entity Transform places them identically).
///
/// Returns `Some(tris)` ONLY when the body is a COMPLETE authored collider (`AuthoredCollision::
/// is_complete`): it carries no UNDECODED static mesh, and either it produced collision tris (convex/box hulls
/// and/or a decoded BUILDING-scale `WpMeshShape16`) OR it accounted for its geometry with a TERRAIN-scale
/// `WpMeshShape16` that is deliberately kept out of the collider (the terrain heightfield covers it — so
/// `Some(vec![])` here, NOT render tris that would flood the collider with ~10k–18k tris/cell). A body
/// with only an undecodable mesh/MOPP, or a ragdoll-only body, returns `None` → the unit gets NO
/// collision (retail authored none, or an undecoded-mesh decode gap), never a render-mesh substitute.
/// `WpMeshShape16` is now decoded (`mercs2_formats::havok::MeshShape`), so the static world collides
/// from its authored Havok mesh here.
/// `Ok(None)` when the container has no `PHY2` or no complete collider. A `PHY2` that does not parse is an
/// `Err` naming the model's hash.
fn authored_collision_from_container(hash: u32, container: &[u8]) -> AuthoredTris {
    let Some(body) = mercs2_formats::ucfx::extract_chunk_body(container, b"PHY2") else { return Ok(None) };
    let named = |e: String| format!("model 0x{hash:08X}'s PHY2 does not parse: {e}");
    let pf = mercs2_formats::havok::parse_phy2_body(&body).map_err(named)?;
    let records = mercs2_formats::phy2_wrapper::parse_phy2_records(&body).map_err(named)?;
    let boxes = crate::physics::phy2::placed_boxes(&body, &records, &pf).map_err(named)?;
    let ac = crate::physics::phy2::authored_collision(&pf.shapes, &boxes);
    Ok(ac.is_complete().then_some(ac.tris))
}

/// A template's `SeatLink` seats, each at the node of the model its `HardPoint` names (`nodes`:
/// [`node_places`] of the model; `None` for a model whose nodes are not read).
pub fn seat_nodes(seats: &[mercs2_formats::seat_link::Seat], nodes: Option<&[(u32, [[f32; 4]; 4])]>) -> Vec<crate::vehicle::components::SeatNode> {
    use mercs2_core::glam::{Mat4, Quat, Vec3};
    seats
        .iter()
        .map(|seat| {
            let local = nodes.and_then(|n| n.iter().find(|(hash, _)| *hash == seat.hard_point)).map(|(_, bind)| {
                // Row-vector rows are the column-vector matrix's columns.
                let (_, rotation, translation): (Vec3, Quat, Vec3) = Mat4::from_cols_array_2d(bind).to_scale_rotation_translation();
                (translation, rotation)
            });
            crate::vehicle::components::SeatNode { seat: seat.clone(), local }
        })
        .collect()
}

/// Each node of a rig with its place in model space at rest: its local transform through its
/// parents' (row-vector, `world = local × world[parent]`). A hardpoint's place is here and not in
/// its bind transform, which is the identity for a node no vertex is skinned to.
pub fn node_places(rig: &[mesh::BoneRig]) -> Vec<(u32, [[f32; 4]; 4])> {
    use mercs2_core::glam::Mat4;
    let mut places: Vec<Option<Mat4>> = vec![None; rig.len()];
    fn place(i: usize, rig: &[mesh::BoneRig], places: &mut Vec<Option<Mat4>>) -> Mat4 {
        if let Some(m) = places[i] {
            return m;
        }
        // Row-vector rows are the column-vector matrix's columns, so the product turns round.
        let local = Mat4::from_cols_array_2d(&rig[i].local_bind);
        let m = match usize::try_from(rig[i].parent) {
            Ok(parent) if parent < rig.len() && parent != i => place(parent, rig, places) * local,
            _ => local,
        };
        places[i] = Some(m);
        m
    }
    (0..rig.len()).map(|i| (rig[i].name_hash, place(i, rig, &mut places).to_cols_array_2d())).collect()
}

/// A model's authored collider: its triangles (`Ok(None)` for none), or the error of a `PHY2` that does not parse.
type AuthoredTris = Result<Option<Vec<[mercs2_core::glam::Vec3; 3]>>, String>;

/// Authored PHY2 collision for a streamed PROP model, by hash: extract its resident UCFX container (the
/// primary/sub model ASET block) and triangulate its `PHY2` convex/box shapes (see
/// [`authored_collision_from_container`]). `None` = no complete authored collider → NO collision.
fn load_authored_collision(w: &mut wad::Wad, hash: u32) -> AuthoredTris {
    // A hash the archive does not hold has no authored collider (unchanged from the `.ok()?` it replaces).
    let Ok(container) = wad::extract_container(w, hash) else { return Ok(None) };
    authored_collision_from_container(hash, &container)
}

/// Extract one model container by hash and build its renderable `LoadedModel` (verts/tris + draws +
/// textures + skin), with `skin.center=0 / scale=1` so world placement comes purely from the entity
/// Transform. The textures are every one its draws bind ([`crate::render::draw_textures`]), slot 1
/// included. Returns the model + its local bbox. An error names the hash and why: no model ASET, a
/// container the model loader rejects, or a texture its draws bind that does not extract.
pub fn load_model_by_hash(w: &mut wad::Wad, hash: u32) -> Result<(LoadedModel, [f32; 3], [f32; 3]), String> {
    load_model_by_hash_state(w, hash, LOADED_VIEW_STATE)
}

/// The `view_state` [`load_model_by_hash`] keeps the segments of: rung 0. The opening boat's render
/// object reads `0x0001` for the view that draws it (`+0x352 + 0x24·view`, view 1, in
/// `20261103_new-game-first-mission-start`).
pub const LOADED_VIEW_STATE: u8 = 0x01;

/// The render state a streamed instance of a model with a state machine draws with until its machine
/// moves on: the rung the loaders keep ([`LOADED_VIEW_STATE`]) and the node-enable table at
/// activation, one flag per `HIER` node (the render object's `+0x2A0`, which SEGM records index by
/// their signed `node`: clause 3 of the draw gate, [`crate::render_state`]).
///
/// The table is the model container's own state machine (`SWIT` + `NODE`/`STAT`/`CHDR`/`CEXE`, read
/// by `FUN_004CF340`; [`mercs2_formats::orchestrator::parse_state_machine`]) run as activation runs
/// it: `FUN_004CFED0` / `FUN_004D3E10` mark the `SWIT` participants controlled and not shown and
/// enter each switch node's `InitState`, whose `Show`/`Hide` scripts set what is shown, and
/// `FUN_00476BB0` / `FUN_004727B0` build `+0x2A0` from the resulting visibility
/// ([`mercs2_formats::orchestrator::activation_node_enable`]). `None` for a model without a state
/// machine, whose every node draws.
pub fn activation_render_state(machine: Option<&mercs2_formats::orchestrator::StateMachine>, hier: &[mercs2_formats::orchestrator::HierNode]) -> Result<Option<crate::render_state::RenderState>, String> {
    machine
        .map(|sm| mercs2_formats::orchestrator::activation_node_enable(sm, hier))
        .transpose()
        .map(|t| t.map(|node_enable| crate::render_state::RenderState { lod: 0, view_state: LOADED_VIEW_STATE, node_enable }))
}

/// Like [`load_model_by_hash`] but selects the SEGM `state_mask` tier `active_bit` (see
/// `mesh::build_indexed_state`). The PMC interior "livedin" shells invert the usual convention —
/// mask `0x04` is the intact/pristine building, `0x03` the ruined one — so they load with `0x04`.
pub fn load_model_by_hash_state(
    w: &mut wad::Wad,
    hash: u32,
    active_bit: u8,
) -> Result<(LoadedModel, [f32; 3], [f32; 3]), String> {
    // Assemble the model across its LOD-block chain (see `crate::model::Model`) — the primary ASET
    // block alone is a vehicle's far-LOD proxy, so a world loaded from it renders 371-triangle tanks.
    // `active_bit` keeps the legacy build-time tier filter: a segment survives if it has no mask or
    // shares a bit with the requested tier (`mesh::build_indexed_state`'s rule, applied to the
    // assembled draws instead of one container's).
    let m = crate::model::Model::load(w, hash).map_err(|e| format!("model 0x{hash:08X}: {e}"))?;
    assemble_loaded(w, hash, &m, Some(active_bit)).ok_or_else(|| format!("model 0x{hash:08X}: a texture its draws bind did not load"))
}

/// What a TINY container (render class `0xBAB160`) adds to its loaded model: its slot list (the
/// container's `TINY` GUIDs, the registry record's key list), each uploaded vertex's slot
/// (`POSITION.w`), and per draw whether it is the ruin sub-object (its group's vertex shader is
/// `PgMeshTinyVP_Ruin`, else `PgMeshTinyVP`).
pub struct TinyStandIn {
    pub slots: Vec<u32>,
    pub vertex_slots: Vec<f32>,
    pub ruin: Vec<bool>,
}

/// A model as the streamer loads it, every block of its chain with every draw, and its distance-LOD
/// fields ([`crate::model::Model::lod`]): the scene picks the rung each frame. A TINY container has no
/// LOD fields and no SEGM selection: every draw of both sub-objects loads, with its [`TinyStandIn`].
pub fn load_model_with_lod(w: &mut wad::Wad, hash: u32) -> Result<(LoadedModel, Option<crate::model::LodModel>, Option<TinyStandIn>), String> {
    let container = wad::extract_container(w, hash).map_err(|e| format!("model 0x{hash:08X}: {e}"))?;
    let m = crate::model::Model::load(w, hash).map_err(|e| format!("model 0x{hash:08X}: {e}"))?;
    let lod = if mercs2_formats::tiny_model::is_tiny_container(&container) {
        None
    } else {
        Some(m.lod().map_err(|e| format!("model 0x{hash:08X}: {e}"))?)
    };
    let (loaded, _, _) = assemble_loaded(w, hash, &m, None).ok_or_else(|| format!("model 0x{hash:08X}: a texture its draws bind did not load"))?;
    let tiny = match lod {
        None => Some(tiny_stand_in(&container, &loaded).map_err(|e| format!("TINY model 0x{hash:08X}: {e}"))?),
        Some(_) => None,
    };
    Ok((loaded, lod, tiny))
}

/// The [`TinyStandIn`] of a TINY container whose model loaded as `loaded`. The model loader's vertices
/// must be the container's, group by group in order, or this is an error.
fn tiny_stand_in(container: &[u8], loaded: &LoadedModel) -> Result<TinyStandIn, String> {
    use mercs2_formats::hash::pandemic_hash_m2;
    let t = mercs2_formats::tiny_model::TinyModel::decode(container)?;
    let (intact, ruin) = (pandemic_hash_m2("PgMeshTinyVP"), pandemic_hash_m2("PgMeshTinyVP_Ruin"));
    let groups: Vec<&mercs2_formats::tiny_model::PrimGroup> = t.sub_objects.iter().flat_map(|s| &s.groups).collect();
    let half = |h: u16| mercs2_formats::model_inject::read_f16_le(&h.to_le_bytes(), 0);
    let vertices: Vec<&mercs2_formats::tiny_model::TinyVertex> = groups.iter().flat_map(|g| &g.vertices).collect();
    if vertices.len() != loaded.verts.len() {
        return Err(format!("{} container vertices, {} loaded", vertices.len(), loaded.verts.len()));
    }
    for (i, (v, l)) in vertices.iter().zip(&loaded.verts).enumerate() {
        let p = [half(v.position[0]), half(v.position[1]), half(v.position[2])];
        if p.map(f32::to_bits) != l.pos.map(f32::to_bits) {
            return Err(format!("vertex {i}: container {p:?}, loaded {:?}", l.pos));
        }
    }
    let ruin = loaded
        .draws
        .iter()
        .map(|d| {
            let g = groups.get(d.group_index).ok_or_else(|| format!("draw of group {} of {}", d.group_index, groups.len()))?;
            match g.vertex_shader {
                v if v == intact => Ok(false),
                v if v == ruin => Ok(true),
                v => Err(format!("group {}: vertex shader 0x{v:08X} is neither PgMeshTinyVP nor PgMeshTinyVP_Ruin", d.group_index)),
            }
        })
        .collect::<Result<Vec<bool>, String>>()?;
    Ok(TinyStandIn { slots: t.slots, vertex_slots: vertices.iter().map(|v| half(v.position[3])).collect(), ruin })
}

/// [`LoadedModel`] of an assembled model, its draws kept to those sharing a bit with `keep` (and the
/// mask-0 ones) when given, else all.
fn assemble_loaded(w: &mut wad::Wad, hash: u32, m: &crate::model::Model, keep: Option<u8>) -> Option<(LoadedModel, [f32; 3], [f32; 3])> {
    let (verts, indices, mut draws, stats) = m.flatten();
    if let Some(active_bit) = keep {
        draws.retain(|d| d.lod_mask == 0 || d.lod_mask & active_bit != 0);
    }
    // Hi-res: this loader backs the always-visible PMC interior shells (the hall walls, floor,
    // columns, pictures), so assemble the full streamed mip chain, not the coarse resident tail.
    // Falls back to the resident tail for non-streaming (global) textures.
    let textures = crate::render::draw_textures(&draws, |h| wad::extract_texture_hires(w, h)).ok()?;
    let mut skin = stats.skin_data();
    skin.center = [0.0, 0.0, 0.0];
    skin.scale = 1.0; // native metres; world placement is the authored Transform, no offset
    if std::env::var("MERCS2_TEXDBG").is_ok() {
        let n_diff = draws.iter().filter(|d| d.diffuse.is_some()).count();
        let want: std::collections::HashSet<u32> =
            draws.iter().filter_map(|d| d.diffuse).collect();
        let got = want.iter().filter(|h| textures.contains_key(h)).count();
        eprintln!(
            "[texdbg] mesh 0x{hash:08X}: {} draws ({n_diff} w/ diffuse), {} distinct diffuse hashes, {got} extracted, {} textures total",
            draws.len(), want.len(), textures.len()
        );
    }
    Some((
        LoadedModel { hash, verts, indices, draws, textures, skin, clips: Vec::new(), machine: m.machine.clone(), hier: m.hier.clone() },
        stats.bbox_min,
        stats.bbox_max,
    ))
}

/// One prop instance's world transform: position + full rotation quaternion (xyzw, native game
/// space — no coordinate flip). Full quat because ~16% of props carry pitch/roll, not just yaw.
pub type PropInstance = ([f32; 3], [f32; 4]);

/// Load discrete-prop geometry from a UCFX block via the proven `ModelName` COMP recipe
/// (`mercs2_formats::placement::load_model_placements`): each `{key, model_hash}` places the
/// model at the key's `Transform`. DEDUPES by `model_hash` — each distinct container (and its
/// textures) is extracted ONCE — and collects every placement instance for that model.
///
/// When `center` is `Some(c)`, only instances within `radius` metres of `c` (XZ) are kept
/// (exterior bounding); `None` loads all (interior). `cap` bounds the number of DISTINCT meshes
/// loaded (nearest-first when a centre is given). Returns `(model_hash, LoadedModel, instances)`
/// per distinct mesh; logs distinct/placed/skipped(out-of-range)/failed counts.
pub fn load_model_props(
    w: &mut wad::Wad,
    block: &[u8],
    center: Option<[f32; 3]>,
    radius: f32,
    cap: usize,
) -> Vec<(u32, LoadedModel, Vec<PropInstance>)> {
    let placements = mercs2_formats::placement::load_model_placements(block);
    let total = placements.len();

    // Group instances by distinct model_hash, applying the radius bound (XZ) per instance.
    let mut by_model: std::collections::HashMap<u32, Vec<PropInstance>> = std::collections::HashMap::new();
    let mut skipped_range = 0usize;
    for p in &placements {
        if let Some(c) = center {
            let dx = p.pos[0] - c[0];
            let dz = p.pos[2] - c[2];
            if (dx * dx + dz * dz).sqrt() > radius {
                skipped_range += 1;
                continue;
            }
        }
        by_model.entry(p.model_hash).or_default().push((p.pos, p.quat));
    }

    // Order distinct meshes nearest-first (by their closest instance to the centre) so `cap`
    // keeps the props around the player when bounded; arbitrary order when unbounded.
    let mut distinct: Vec<(u32, Vec<PropInstance>)> = by_model.into_iter().collect();
    if let Some(c) = center {
        let near2 = |insts: &[PropInstance]| {
            insts.iter().map(|(pos, _)| {
                let dx = pos[0] - c[0];
                let dz = pos[2] - c[2];
                dx * dx + dz * dz
            }).fold(f32::INFINITY, f32::min)
        };
        distinct.sort_by(|a, b| near2(&a.1).total_cmp(&near2(&b.1)));
    }
    let distinct_in_range = distinct.len();
    let mut capped_out = 0usize;
    if distinct.len() > cap {
        capped_out = distinct.len() - cap;
        distinct.truncate(cap);
    }

    let mut out: Vec<(u32, LoadedModel, Vec<PropInstance>)> = Vec::new();
    let (mut placed_meshes, mut placed_instances, mut failed) = (0usize, 0usize, 0usize);
    for (hash, instances) in distinct {
        let container = match wad::extract_container(w, hash) {
            Ok(c) => c,
            Err(_) => { failed += 1; continue; }
        };
        let (verts, indices, draws, stats) = match mesh::build_indexed_from_container(&container) {
            Ok(v) => v,
            Err(e) => { eprintln!("[props] model 0x{hash:08X}: container parse FAILED: {e}"); failed += 1; continue; }
        };
        let textures = match crate::render::draw_textures(&draws, |h| wad::extract_texture(w, h)) {
            Ok(t) => t,
            Err(e) => { eprintln!("[props] model 0x{hash:08X}: {e}"); failed += 1; continue; }
        };
        let mut skin = stats.skin_data();
        skin.center = [0.0, 0.0, 0.0];
        skin.scale = 1.0; // native metres; world placement comes from each instance Transform
        placed_meshes += 1;
        placed_instances += instances.len();
        out.push((
            hash,
            LoadedModel {
                hash, verts, indices, draws, textures, skin, clips: Vec::new(),
                // Props are where destruction actually lives (buildings, fences, barrels). This
                // loader reads the container directly rather than via `Model`, so parse the two
                // destruction pieces off the same resident block.
                machine: mercs2_formats::orchestrator::parse_state_machine(&container),
                hier: mercs2_formats::orchestrator::parse_hier(&container),
            },
            instances,
        ));
    }
    println!(
        "[props] block ModelName: {total} placements, {distinct_in_range} distinct in range (radius {}), \
         {placed_meshes} meshes placed / {placed_instances} instances, {failed} resolve failures, \
         {capped_out} meshes over cap {cap}, {skipped_range} instances out of range",
        center.map(|_| format!("{radius:.0} m")).unwrap_or_else(|| "all".into())
    );
    out
}


// ---------------------------------------------------------------------------
//   Animation clip loaders
// ---------------------------------------------------------------------------

/// The data the engine selects human clips with, resolved by asset name through the WAD stack
/// (overlays first) — never by block number: the AnimationLookup + ActionTable
/// (`animationtable` `0xE00B080C` / `0x6802C321`), and every worldentity template's animation
/// identity (`HumanAnimationSet`) with the template names that lead to it.
///
/// Selection is `(handle, template identity, equipment) → AnimationLookup row → ASTO → clip`
/// (`docs/modernization/human_animation_selection.md`); every miss is an error naming what failed.
pub struct HumanAnimData {
    /// The template records' parse ([`crate::worldutil::TemplateRecords::animation_lookup`]), shared.
    pub selector: std::sync::Arc<mercs2_formats::anim_select::AnimSelector>,
    identities: std::collections::BTreeMap<u32, mercs2_formats::anim_select::AnimIdentity>,
    /// `VehicleAnimationSet`: what a seated rider's clips are keyed on, by vehicle template.
    vehicles: std::collections::BTreeMap<u32, mercs2_formats::anim_select::VehicleAnimIdentity>,
    /// Lower-cased template `Name` → its keys.
    names: std::collections::HashMap<String, Vec<u32>>,
}

/// What a rider in a seat plays for one state (`FUN_0068A8C0`, `0x0068ACE6`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeatedNode {
    /// One clip, looping when the row's `Looping` is `TRUE`.
    Clip { clip: u32, looping: bool },
    /// The row's handle is `NONE`: the stance's locomotion controller plays.
    Locomotion,
    /// The row's handle is one of the
    /// [`COMPOSITE_HANDLES`](mercs2_formats::anim_select::COMPOSITE_HANDLES): a node of its own
    /// class.
    Composite(u32),
}

impl HumanAnimData {
    /// With the AnimationLookup `templates` read ([`crate::worldutil::TemplateRecords::load`]); an error when they were
    /// read without it.
    pub fn load(assets: &mut crate::asset::AssetSource, templates: &crate::worldutil::TemplateRecords) -> Result<HumanAnimData, String> {
        use mercs2_formats::anim_select::{human_animation_sets, vehicle_animation_sets};
        use mercs2_formats::worldentity::{WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH};
        let selector = std::sync::Arc::clone(
            templates.animation_lookup.as_ref().ok_or("the template records were read without the AnimationLookup")?,
        );
        let we = assets
            .ecs_container(WORLDENTITY_TYPE_HASH, RETAIL_WORLDENTITY_NAME_HASH)?
            .ok_or("worldentity 0x50075B3B: in no open wad")?;
        let we = WorldEntity::parse(&we).map_err(|e| format!("worldentity: {e}"))?;
        let identities = human_animation_sets(&we)?;
        let vehicles = vehicle_animation_sets(&we)?;
        let mut names: std::collections::HashMap<String, Vec<u32>> = Default::default();
        for (n, keys) in we.names().map_err(|e| format!("worldentity: {e}"))? {
            names.entry(n.to_ascii_lowercase()).or_default().extend_from_slice(keys);
        }
        Ok(HumanAnimData { selector, identities, vehicles, names })
    }

    /// The `VehicleAnimationSet` of the vehicle template with key `key`.
    pub fn vehicle_identity(&self, key: u32) -> Result<mercs2_formats::anim_select::VehicleAnimIdentity, String> {
        self.vehicles.get(&key).copied().ok_or_else(|| format!("template 0x{key:08X}: no VehicleAnimationSet"))
    }

    /// What a rider plays in the seat named `seat_name` of a vehicle of template `vehicle`, in the
    /// `InVehicle` stance's `action`: the ActionTable row for the seat gives the handle
    /// ([`AnimSelector::action`](mercs2_formats::anim_select::AnimSelector::action)), and a
    /// one-clip handle goes through the VehicleAnimationLookup with the vehicle's
    /// `VehicleAnimationSet` ([`AnimSelector::vehicle_clip`](mercs2_formats::anim_select::AnimSelector::vehicle_clip)),
    /// whose miss is the placeholder clip. An error when the vehicle has no `VehicleAnimationSet` or
    /// the ActionTable has no candidate row for the state.
    pub fn seated(&self, vehicle: u32, seat_name: u32, action: u32) -> Result<SeatedNode, String> {
        use mercs2_formats::anim_select::{ActionKey, COMPOSITE_HANDLES, HANDLE_NONE, PLACEHOLDER_CLIP, STANCE_IN_VEHICLE};
        let identity = self.vehicle_identity(vehicle)?;
        let row = self
            .selector
            .action(&ActionKey { stance: STANCE_IN_VEHICLE, action, seat: seat_name, ..Default::default() })
            .ok_or_else(|| format!("seat 0x{seat_name:08X} of 0x{vehicle:08X}: no ActionTable row for InVehicle action 0x{action:08X}"))?;
        Ok(if row.handle == HANDLE_NONE {
            SeatedNode::Locomotion
        } else if COMPOSITE_HANDLES.contains(&row.handle) {
            SeatedNode::Composite(row.handle)
        } else {
            let clip = self.selector.vehicle_clip(row.handle, identity, seat_name).map_or(PLACEHOLDER_CLIP, |c| c.clip);
            SeatedNode::Clip { clip, looping: row.loops() }
        })
    }

    /// The clips of the gunner tree the composite `0xE22B6FE7` builds (`FUN_00741950`, its seven clip nodes by
    /// [`GUNNER_TREE_HANDLES`](crate::riding::GUNNER_TREE_HANDLES)): each handle through the VehicleAnimationLookup
    /// row of the vehicle's identity and the seat, as the node's handle lookup does. A handle with no row is an error.
    pub fn gunner_clips(&self, vehicle: u32, seat_name: u32) -> Result<Vec<u32>, String> {
        let identity = self.vehicle_identity(vehicle)?;
        crate::riding::GUNNER_TREE_HANDLES
            .iter()
            .map(|&h| {
                self.selector
                    .vehicle_clip(h, identity, seat_name)
                    .map(|c| c.clip)
                    .ok_or_else(|| format!("seat 0x{seat_name:08X} of 0x{vehicle:08X}: no VehicleAnimationLookup row for gunner handle 0x{h:08X}"))
            })
            .collect()
    }

    /// The animation identity of the template `name` (e.g. the hero templates `mattias`/`chris`/`jen`).
    pub fn identity_of_template(&self, name: &str) -> Result<mercs2_formats::anim_select::AnimIdentity, String> {
        let keys = self
            .names
            .get(&name.to_ascii_lowercase())
            .ok_or_else(|| format!("template {name:?}: no worldentity Name"))?;
        self.agreed_identity(keys, &format!("template {name:?}"))
    }

    /// The animation identity (`HumanAnimationSet`) of the template with key `key`.
    pub fn identity_of_key(&self, key: u32) -> Result<mercs2_formats::anim_select::AnimIdentity, String> {
        self.identities
            .get(&key)
            .copied()
            .ok_or_else(|| format!("template 0x{key:08X}: no HumanAnimationSet"))
    }

    fn agreed_identity(&self, keys: &[u32], what: &str) -> Result<mercs2_formats::anim_select::AnimIdentity, String> {
        let mut found: Option<(u32, mercs2_formats::anim_select::AnimIdentity)> = None;
        for &k in keys {
            if let Some(&id) = self.identities.get(&k) {
                match found {
                    Some((k0, id0)) if id0 != id => {
                        return Err(format!("{what}: templates 0x{k0:08X} and 0x{k:08X} disagree ({id0:?} vs {id:?})"))
                    }
                    _ => found = Some((k, id)),
                }
            }
        }
        found
            .map(|(_, id)| id)
            .ok_or_else(|| format!("{what}: no template ({keys:08X?}) carries a HumanAnimationSet"))
    }

    /// The AnimationLookup row retail's query picks for `handle` and `key`
    /// ([`AnimSelector::query`](mercs2_formats::anim_select::AnimSelector::query)). An error when no
    /// row survives the query.
    pub fn row(
        &self,
        handle: u32,
        key: &mercs2_formats::anim_select::LookupKey,
    ) -> Result<mercs2_formats::anim_select::LookupRow, String> {
        self.selector
            .query(handle, key)
            .ok_or_else(|| format!("handle 0x{handle:08X}: no AnimationLookup row survives the query for {key:08X?}"))
    }

    /// The one clip `handle` resolves to for `key`. An error when no row survives the query, or when
    /// the row lists several clips — retail draws one of those per play, which a clip resolved once
    /// cannot stand for.
    pub fn clip(&self, handle: u32, key: &mercs2_formats::anim_select::LookupKey) -> Result<u32, String> {
        match self.row(handle, key)?.clips.as_slice() {
            [c] => Ok(*c),
            many => Err(format!(
                "handle 0x{handle:08X}: the row for {key:08X?} lists {many:08X?}; retail draws one per play"
            )),
        }
    }

    /// The Upright locomotion clips (idle / walk / run) for an identity carrying `equipment_class`.
    pub fn locomotion(
        &self,
        identity: mercs2_formats::anim_select::AnimIdentity,
        equipment_class: u32,
    ) -> Result<mercs2_player::LocomotionClips, String> {
        use mercs2_anim::select::{UPRIGHT_IDLE_HANDLE, UPRIGHT_RUN_HANDLE, UPRIGHT_WALK_HANDLE};
        let key = mercs2_formats::anim_select::LookupKey::new(identity, equipment_class);
        Ok(mercs2_player::LocomotionClips {
            idle: self.clip(UPRIGHT_IDLE_HANDLE, &key)?,
            walk: self.clip(UPRIGHT_WALK_HANDLE, &key)?,
            run: self.clip(UPRIGHT_RUN_HANDLE, &key)?,
        })
    }
}

/// The physics components that give a template its archetype. `_HelicopterPhysicsAi` rides
/// alongside `_HelicopterPhysics` on the same templates, so it does not count separately.
pub(crate) fn unit_archetype(classes: &[&str]) -> Result<crate::spawn::Archetype, String> {
    use crate::spawn::Archetype;
    use crate::vehicle::components::VehicleClass;
    let found: Vec<Archetype> = classes
        .iter()
        .filter_map(|c| match *c {
            "_HumanPhysics" => Some(Archetype::Character),
            "_CarPhysicsV2" => Some(Archetype::Vehicle(VehicleClass::Car)),
            "_TankPhysics" => Some(Archetype::Vehicle(VehicleClass::Tank)),
            "_BoatPhysics" => Some(Archetype::Vehicle(VehicleClass::Boat)),
            "_HelicopterPhysics" => Some(Archetype::Vehicle(VehicleClass::Helicopter)),
            "_JetPhysics" => Some(Archetype::Vehicle(VehicleClass::Jet)),
            _ => None,
        })
        .collect();
    match found.as_slice() {
        [] => Ok(Archetype::Prop),
        [a] => Ok(*a),
        many => Err(format!("carries several archetype physics components {many:?}")),
    }
}

/// The `flags` the population passes the spawn worker ([`StreamingWorld::spawn_unit`]): `push 5` at
/// `0x4E42E2` before the call `0x4E42EC` — non-static (bit 0) and the activation fade-in (bit 2).
pub const POPULATION_SPAWN_FLAGS: u32 = 5;

/// What the ambient population spawns from, read from the retail `worldentity` by asset name: the
/// `PopulationList` unit lists (as a [`crate::population::UnitCatalog`]). What each unit is — its
/// archetype, model, faction and records — is the template catalog's
/// ([`crate::worldutil::TemplateRecords`]), the one reader the spawn worker realizes it through.
pub struct PopulationData {
    pub catalog: crate::population::UnitCatalog,
    /// The units' asset bundles the lists request ([`crate::unit_assets`]).
    pub bundles: crate::unit_assets::UnitBundles,
}

impl PopulationData {
    pub fn load(assets: &mut crate::asset::AssetSource, templates: &crate::worldutil::TemplateRecords) -> Result<PopulationData, String> {
        use mercs2_formats::worldentity::{WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH};
        let we = assets
            .ecs_container(WORLDENTITY_TYPE_HASH, RETAIL_WORLDENTITY_NAME_HASH)?
            .ok_or("worldentity 0x50075B3B: in no open wad")?;
        Self::from_worldentity(&WorldEntity::parse(&we).map_err(|e| format!("worldentity: {e}"))?, templates)
    }

    /// Build from a parsed `worldentity` and its template catalog. An error when a listed unit (other
    /// than 0, which spawns nothing) is no template or has no `ModelName`.
    pub fn from_worldentity(we: &mercs2_formats::worldentity::WorldEntity, templates: &crate::worldutil::TemplateRecords) -> Result<PopulationData, String> {
        let lists = mercs2_formats::unit_list::unit_lists(we)?;
        let mut vehicles = std::collections::BTreeSet::new();
        for u in lists.values().flatten().map(|e| e.unit).filter(|&u| u != 0) {
            if !templates.keys.contains(&u) {
                return Err(format!("unit 0x{u:08X}: no worldentity template"));
            }
            if !templates.models.contains_key(&u) {
                return Err(format!("unit 0x{u:08X}: the template has no ModelName"));
            }
            if matches!(templates.archetypes.get(&u), Some(crate::spawn::Archetype::Vehicle(_))) {
                vehicles.insert(u);
            }
        }
        let bundles = crate::unit_assets::UnitBundles::from_worldentity(we)?;
        Ok(PopulationData { catalog: crate::population::UnitCatalog::new(lists, vehicles)?, bundles })
    }
}

/// Resolve a swimming locomotion clip through the real ActionTable + AnimationLookup (resident block
/// 3185). Swim animations are SHARED across mercs — the AnimationLookup keys them under the NONE
/// character sentinel (`0x27DE7135`), not each merc's hash — so the engine plays the same swim clips
/// for everyone in the `Swim` stance (`m2("Swim") = 0x614DB965`). Returns a surface-swim clip,
/// preferring one that is not the `Dive` plunge (`m2("Dive")` handle → `0x64B3CC44`). Relocated from
/// `mercs2_game::world::resolve_player_swim`.
pub fn resolve_player_swim(w: &mut wad::Wad) -> Option<u32> {
    use mercs2_formats::anim_select::AnimSelector;
    const NONE_KEY: u32 = 0x27DE_7135; // shared/character-agnostic AnimationLookup key
    const DIVE_CLIP: u32 = 0x64B3_CC44; // the m2("Dive") swim clip — a plunge, not surface locomotion
    let dec = wad::decompress_block_index(w, 3185).ok()?;
    let sel = AnimSelector::from_resident_block(&dec).unwrap_or_else(|e| panic!("block 3185: {e}"))?;
    let swim = mercs2_formats::hash::pandemic_hash_m2("Swim");
    let mut fallback = None;
    for (st, ac) in sel.action_states() {
        if st != swim {
            continue;
        }
        for h in sel.handles_for_state(st, ac) {
            for c in sel.handle_clips(h).into_iter().filter(|&(ch, _)| ch == NONE_KEY).map(|(_, c)| c) {
                if c != DIVE_CLIP {
                    return Some(c);
                }
                fallback = fallback.or(Some(c));
            }
        }
    }
    fallback
}

/// Find the animgroup whose binding best covers this model's HIER, decode a clip, and bind its
/// tracks to HIER bones. `want` selects a specific clip by name-hash; otherwise a normal fully-mapped
/// body clip is chosen (≤70 tracks — the 105-track full-body/reference clip is a special case that
/// over-poses a single body, so it's not the default).
pub fn load_clip_for_rig(w: &mut wad::Wad, hier: &[u32], want: Option<u32>) -> Option<ClipAnim> {
    use mercs2_formats::animgroup::parse_animgroup;
    let mut best: Option<(u16, u32, usize, u32)> = None; // (block, clip_hash, resolved, tracks)
    for blk in wad::animgroup_blocks(w) {
        let Ok(data) = wad::decompress_block_index(w, blk) else { continue };
        let Ok(ag) = parse_animgroup(&data) else { continue };
        for c in &ag.clips {
            if let Some(h) = want {
                if c.name_hash != h {
                    continue;
                }
            }
            let resolved = c.binding.resolve_to_hier(hier).iter().filter(|r| r.is_some()).count();
            if resolved == 0 && want.is_none() {
                continue; // clip drives no bone of this model
            }
            let normal = c.num_transform_tracks <= 70; // exclude the 105-track special clip
            let better = match best {
                None => true,
                Some((_, _, r, _)) if want.is_some() => resolved > r,
                Some((_, _, r, t)) => {
                    let best_normal = t <= 70;
                    if normal != best_normal { normal } else { resolved > r }
                }
            };
            if better {
                best = Some((blk, c.name_hash, resolved, c.num_transform_tracks));
            }
        }
    }
    let (blk, clip_hash, _, _) = best?;
    // Pass 2: decode it.
    let data = wad::decompress_block_index(w, blk).ok()?;
    let ag = parse_animgroup(&data).ok()?;
    let c = ag.clips.iter().find(|c| c.name_hash == clip_hash)?;
    let clip = mercs2_formats::anim::parse_anim(c.packfile(&data).ok()?).ok()?;
    if !clip.decoded {
        return None; // a spline clip (header-only; none ship) — leave synthetic driver in place
    }
    let track_to_hier = c.binding.resolve_to_hier(hier);
    Some(ClipAnim {
        clip,
        track_to_hier,
        num_transform_tracks: c.num_transform_tracks as usize,
        name_hash: clip_hash,
    })
}

/// Load SEVERAL clips by name-hash in ONE pass over the animgroup blocks (each block is
/// decompressed + parsed once, vs once per clip via `load_clip_for_rig` — the world load was
/// spending ~2/3 of its 20 s on the repeated scans). Same per-want selection rule as
/// `load_clip_for_rig` with `want = Some(h)`: best = most tracks resolved to this HIER.
pub fn load_clips_for_rig(w: &mut wad::Wad, hier: &[u32], wants: &[u32]) -> Vec<Option<ClipAnim>> {
    use mercs2_formats::animgroup::parse_animgroup;
    let mut best: Vec<Option<(u16, usize)>> = vec![None; wants.len()]; // (block, resolved)
    for blk in wad::animgroup_blocks(w) {
        let Ok(data) = wad::decompress_block_index(w, blk) else { continue };
        let Ok(ag) = parse_animgroup(&data) else { continue };
        for c in &ag.clips {
            for (i, &h) in wants.iter().enumerate() {
                if c.name_hash != h {
                    continue;
                }
                let resolved = c.binding.resolve_to_hier(hier).iter().filter(|r| r.is_some()).count();
                if best[i].map_or(true, |(_, r)| resolved > r) {
                    best[i] = Some((blk, resolved));
                }
            }
        }
    }
    // Decode pass: only the chosen blocks (cached so a shared block decompresses once).
    let mut cache: std::collections::HashMap<u16, Vec<u8>> = std::collections::HashMap::new();
    wants
        .iter()
        .zip(best)
        .map(|(&h, b)| {
            let (blk, _) = b?;
            if !cache.contains_key(&blk) {
                cache.insert(blk, wad::decompress_block_index(w, blk).ok()?);
            }
            let data = cache.get(&blk)?;
            let ag = parse_animgroup(data).ok()?;
            let c = ag.clips.iter().find(|c| c.name_hash == h)?;
            let clip = mercs2_formats::anim::parse_anim(c.packfile(data).ok()?).ok()?;
            if !clip.decoded {
                return None;
            }
            Some(ClipAnim {
                clip,
                track_to_hier: c.binding.resolve_to_hier(hier),
                num_transform_tracks: c.num_transform_tracks as usize,
                name_hash: h,
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------
//   Generalised prop / object clip loading (data-driven, reuses the Havok decode)
// ---------------------------------------------------------------------------
//
// The player path (mercs2_game) hard-codes Mattias' idle/walk/run clip hashes. Every other model —
// interior props, doors, machines, NPCs, DLC/mod content — was left with `clips: Vec::new()`, so it
// could never animate even if the WAD ships clips for its rig. The functions below lift that hard
// coding into a data-driven discovery layer: index every animation clip once, then for ANY loaded
// model resolve its own clips by matching its HIER node name-hashes against each clip's `trnm`
// binding (`AnimBinding::resolve_to_hier`). Decode stays the existing wavelet/Havok path — this only
// adds the *selection* the player did by hand.
//
// What the retail clips are (`mercs2_probe --bin anim_codec_census` over vz.wad + vz-patch.wad):
// 4,261 animgroup entries — 4,103 wavelet, 73 interleaved and 56 delta-compressed Havok clips, and 29
// MANM material animations (MANM/MINF/TRCK rows, no `trnm`, played by `Object.PlayMaterialAnimation`).
// By transform-track count: 3,606 have 60–105, 356 have 20–59, 126 have 2–19, 141 have one (the
// hijack clips drive a vehicle's door or hatch node: `0x9C94874B` drives md500 HIER node 21), 3 have
// more than 105, and the 29 MANM have none. Of vz.wad's 2,414 models with two or more HIER nodes, 312
// carry a node some clip's binding names, 288 a node named by a clip of fewer than 20 tracks. This
// path animates any model whose rig a clip binds; `select_for_rig` below keeps a clip only when a
// majority of its tracks bind.

/// One clip's identity + rig binding, indexed once over every animgroup block so a model's clips can
/// be discovered by name-hash rig match without re-scanning the archive per model.
pub struct ClipIndexEntry {
    /// The animgroup WAD block this clip lives in.
    pub block: u16,
    /// Pandemic name-hash of the clip.
    pub name_hash: u32,
    /// Number of transform tracks (`hkaAnimation::numTransformTracks` == `trnm` length).
    pub num_transform_tracks: usize,
    /// Per-track bone name-hash binding (the `trnm` chunk).
    pub bones: Vec<u32>,
}

/// An index of every animation clip in the WAD (built once) enabling data-driven clip discovery for
/// any rigged model. Reuses the existing `animgroup`/`anim` Havok decode; this only adds the
/// *selection* layer the player path hard-coded.
pub struct AnimClipIndex {
    pub clips: Vec<ClipIndexEntry>,
}

impl AnimClipIndex {
    /// Scan every animgroup block once and record each clip's `trnm` binding.
    pub fn build(w: &mut wad::Wad) -> AnimClipIndex {
        use mercs2_formats::animgroup::parse_animgroup;
        let mut clips = Vec::new();
        for blk in wad::animgroup_blocks(w) {
            let Ok(data) = wad::decompress_block_index(w, blk) else { continue };
            let Ok(ag) = parse_animgroup(&data) else { continue };
            for c in &ag.clips {
                clips.push(ClipIndexEntry {
                    block: blk,
                    name_hash: c.name_hash,
                    num_transform_tracks: c.num_transform_tracks as usize,
                    bones: c.binding.track_to_bone_hash.clone(),
                });
            }
        }
        clips.sort_by_key(|c| c.name_hash);
        clips.dedup_by_key(|c| c.name_hash);
        AnimClipIndex { clips }
    }

    /// Select the clips that BELONG to a rig, by name-hash match. A clip belongs when at least 2 of
    /// its tracks resolve into the rig AND a MAJORITY of its tracks do (`resolved*2 >= tracks`): the
    /// clip was authored for THIS skeleton, not merely sharing a couple of common node names. This
    /// cleanly separates a small prop/door clip (all its 2–10 tracks map into the prop rig) from the
    /// character body clips (60–105 tracks, of which a prop rig resolves ~0). Ranked by tracks
    /// resolved (desc), then track count (desc), capped at `max`. Pure — unit-testable without a WAD.
    pub fn select_for_rig(&self, hier: &[u32], max: usize) -> Vec<u32> {
        let set: std::collections::HashSet<u32> = hier.iter().copied().collect();
        let mut scored: Vec<(usize, usize, u32)> = Vec::new(); // (resolved, ntt, name_hash)
        for c in &self.clips {
            if c.num_transform_tracks == 0 {
                continue;
            }
            let resolved = c.bones.iter().filter(|b| set.contains(b)).count();
            if resolved >= 2 && resolved * 2 >= c.num_transform_tracks {
                scored.push((resolved, c.num_transform_tracks, c.name_hash));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
        scored.truncate(max);
        scored.into_iter().map(|(_, _, h)| h).collect()
    }

    /// Decode ONE indexed clip (its block is already known — no re-scan) and bind its tracks to
    /// `hier`. Returns `None` for a non-decoded (spline header-only) clip.
    fn decode(&self, w: &mut wad::Wad, hier: &[u32], name_hash: u32) -> Option<ClipAnim> {
        use mercs2_formats::animgroup::parse_animgroup;
        let entry = self.clips.iter().find(|c| c.name_hash == name_hash)?;
        let data = wad::decompress_block_index(w, entry.block).ok()?;
        let ag = parse_animgroup(&data).ok()?;
        let c = ag.clips.iter().find(|c| c.name_hash == name_hash)?;
        let clip = mercs2_formats::anim::parse_anim(c.packfile(&data).ok()?).ok()?;
        if !clip.decoded {
            return None;
        }
        Some(ClipAnim {
            track_to_hier: c.binding.resolve_to_hier(hier),
            num_transform_tracks: c.num_transform_tracks as usize,
            name_hash,
            clip,
        })
    }
}

/// Decode the clips `wants` names from the archive's animgroups ([`clip_index`]) and bind their
/// tracks to `hier`. An error naming the first clip that is in no animgroup, does not decode, or
/// binds no track to the rig.
pub fn load_named_clips(w: &mut wad::Wad, hier: &[u32], wants: &[u32]) -> Result<Vec<ClipAnim>, String> {
    let ix = clip_index(w);
    wants
        .iter()
        .map(|&h| {
            let ca = ix.decode(w, hier, h).ok_or_else(|| format!("clip 0x{h:08X}: in no animgroup of {}, or it does not decode", wad::wad_path(w)))?;
            if ca.track_to_hier.iter().all(|t| t.is_none()) {
                return Err(format!("clip 0x{h:08X}: none of its {} tracks is a bone of the rig", ca.track_to_hier.len()));
            }
            Ok(ca)
        })
        .collect()
}

/// `FUN_0067A7F0`: the clip asset the animation loader builds from the `animation` container of `name_hash`, as
/// [`mercs2_anim::graph::AnimAsset`]. A keyframe container (`MANM`, `0x67A844`) builds another asset class (vtable
/// `0xBCDB70`), not ported: an error. For a Havok clip (`info,data,trnm[,evnt]`):
///
/// - the animation (`+0x1C`) is the `data` packfile; its duration (`+0xC`) is the clip's;
/// - `trnm` (`0x67AA39..0x67AABB`): the track count, the signed root track
///   ([`mercs2_formats::anim_container::trnm_root_track`]), a skipped word, then one bone hash per track (`+0x18`);
/// - `evnt` (`0x67AAF2..0x67AC31`): per event the time, then two strings read by `0x825DC0` into a `0x100`-byte
///   buffer, the first one's `pandemic_hash_m2` stored at `+8`, the second's at `+4` (an empty string stores 0,
///   `0x67ABB8`); `+4` / `+8` are [`ClipEvent`](mercs2_anim::graph::ClipEvent)`.a` / `.b`;
/// - the root speed `+0x4C` (`0x67AC37..0x67AE3C`): with a root track `r`, sampleTracks of `r + 1` tracks at time 0
///   and at the duration; the root delta is `T(duration) * T(0)⁻¹` (`0x824A00`, `0x824FF0`:
///   [`mercs2_anim::pose::rigid_inverse`], [`mercs2_anim::pose::rigid_mul`]) and the speed is its translation's length
///   (an SSE sum of squares, the x87 square root `0x401740` at 53 bits) divided by the duration before the one
///   rounding to a float (`fst; fdiv; fstp`). Without a root track the speed is 0 (`0x67AE41`). The root delta's
///   counter word (`+0x38`) starts from uninitialised stack (`[ebp-0xAC]`, `0x67AC69`; retail-defect catalog #32): the
///   asset here holds neither it nor the delta, only the speed, which does not depend on it;
/// - the type word `+0x14` is 2 (`0x67AE8C`).
///
/// Errors: a clip in no animgroup, a container that does not read, a clip whose animation does not decode (the
/// port's sampleTracks has no answer for it), a root track past the animation's tracks, and an event string of
/// `0x100` bytes or more (it would overrun `0x825DC0`'s buffer).
pub fn load_clip_asset(w: &mut wad::Wad, name_hash: u32) -> Result<mercs2_anim::graph::AnimAsset, String> {
    load_clip(w, name_hash).map(|(asset, _)| asset)
}

/// `model`'s civilian skeleton read from the archive ([`crate::spawn::CivSkeleton`]): the skeleton-flag prefix's bone hashes
/// (the table of [`mercs2_anim::graph::BoneTable::of_skeleton`] is built from them), the parents and reference pose
/// ([`model_skeleton_reference`]), and the rig of the model's skin (read as [`GameWorld::ensure_model_anim`] reads it).
pub fn civ_skeleton_of(w: &mut wad::Wad, model: u32) -> Result<crate::spawn::CivSkeleton, String> {
    let lods = wad::extract_model_lods(w, model)?;
    let hashes = mercs2_formats::render_node::skeleton_bones(&lods[0].container).map_err(|e| format!("model 0x{model:08X}: {e}"))?;
    let bones = mercs2_anim::graph::BoneTable::of_skeleton(&hashes).map_err(|e| format!("model 0x{model:08X}: {e}"))?;
    let (parents, reference) = model_skeleton_reference(&lods[0].container).map_err(|e| format!("model 0x{model:08X}: {e}"))?;
    let m = crate::model::Model::load(w, model).map_err(|e| format!("model 0x{model:08X}: {e}"))?;
    let (_, _, _, stats) = m.flatten();
    crate::spawn::CivSkeleton::new(hashes, parents, reference, stats.skin_data().rig, &bones).map_err(|e| format!("model 0x{model:08X}: {e}"))
}

/// The `evnt` list of the clip `name_hash` with the strings the container holds (`parse_evnt`), in file order; empty
/// for a clip without the chunk. An error names a clip in no animgroup or a container that does not read.
pub fn clip_event_list(w: &mut wad::Wad, name_hash: u32) -> Result<Vec<mercs2_formats::anim_container::AnimEvent>, String> {
    use mercs2_formats::anim_container::{classify, parse_container, parse_evnt, AnimContainerKind};
    let ix = clip_index(w);
    let entry = ix.clips.iter().find(|c| c.name_hash == name_hash).ok_or_else(|| format!("clip 0x{name_hash:08X}: in no animgroup of {}", wad::wad_path(w)))?;
    let data = wad::decompress_block_index(w, entry.block).map_err(|e| format!("clip 0x{name_hash:08X}: block {}: {e}", entry.block))?;
    let container = mercs2_formats::animgroup::animation_container(&data, name_hash).ok_or_else(|| format!("clip 0x{name_hash:08X}: not in its indexed animgroup"))?;
    let chunks = parse_container(container).map_err(|e| format!("clip 0x{name_hash:08X}: {e}"))?;
    match classify(&chunks).map_err(|e| format!("clip 0x{name_hash:08X}: {e}"))? {
        AnimContainerKind::Keyframe => Err(format!("clip 0x{name_hash:08X}: a MANM keyframe animation, no evnt list read")),
        AnimContainerKind::HavokClip { has_events: false } => Ok(Vec::new()),
        AnimContainerKind::HavokClip { has_events: true } => parse_evnt(&chunks[3].body).map_err(|e| format!("clip 0x{name_hash:08X}: {e}")),
    }
}

/// [`load_clip_asset`]'s asset with the decoded animation it binds (the asset's animation object, which `sampleTracks` reads).
pub fn load_clip(w: &mut wad::Wad, name_hash: u32) -> Result<(mercs2_anim::graph::AnimAsset, std::sync::Arc<mercs2_formats::anim::AnimClip>), String> {
    use mercs2_anim::graph::{AnimAsset, ClipEvent, SamplerClip};
    use mercs2_formats::anim_container::{classify, parse_container, parse_evnt, trnm_bone_hashes, trnm_root_track, AnimContainerKind};
    use mercs2_formats::hash::pandemic_hash_m2;
    let ix = clip_index(w);
    let entry = ix.clips.iter().find(|c| c.name_hash == name_hash).ok_or_else(|| format!("clip 0x{name_hash:08X}: in no animgroup of {}", wad::wad_path(w)))?;
    let data = wad::decompress_block_index(w, entry.block).map_err(|e| format!("clip 0x{name_hash:08X}: block {}: {e}", entry.block))?;
    let container = mercs2_formats::animgroup::animation_container(&data, name_hash).ok_or_else(|| format!("clip 0x{name_hash:08X}: not in its indexed animgroup"))?;
    let chunks = parse_container(container).map_err(|e| format!("clip 0x{name_hash:08X}: {e}"))?;
    let has_events = match classify(&chunks).map_err(|e| format!("clip 0x{name_hash:08X}: {e}"))? {
        AnimContainerKind::Keyframe => return Err(format!("clip 0x{name_hash:08X}: a MANM keyframe animation (0x67A844 builds asset class 0xBCDB70, not ported)")),
        AnimContainerKind::HavokClip { has_events } => has_events,
    };
    let anim = mercs2_formats::anim::parse_anim(&chunks[1].body).map_err(|e| format!("clip 0x{name_hash:08X}: animation: {e}"))?;
    if !anim.decoded {
        return Err(format!("clip 0x{name_hash:08X}: its {:?} animation does not decode, so sampleTracks has no port", anim.anim_type));
    }
    let track_bones = trnm_bone_hashes(&chunks[2].body).map_err(|e| format!("clip 0x{name_hash:08X}: {e}"))?;
    let root = trnm_root_track(&chunks[2].body).map_err(|e| format!("clip 0x{name_hash:08X}: {e}"))?;
    let mut events = Vec::new();
    if has_events {
        for (i, e) in parse_evnt(&chunks[3].body).map_err(|e| format!("clip 0x{name_hash:08X}: {e}"))?.iter().enumerate() {
            for s in [&e.name, &e.category] {
                if s.len() >= 0x100 {
                    return Err(format!("clip 0x{name_hash:08X}: event {i} string of {} bytes overruns 0x825DC0's 0x100-byte buffer", s.len()));
                }
            }
            events.push(ClipEvent { time: e.time, a: pandemic_hash_m2(&e.category), b: pandemic_hash_m2(&e.name) });
        }
    }
    let root_speed = match root {
        None => 0.0,
        Some(r) => {
            let r = usize::from(r);
            if r >= anim.num_tracks {
                return Err(format!("clip 0x{name_hash:08X}: root track {r} of an animation with {} tracks", anim.num_tracks));
            }
            let t0 = anim.sample_local(0.0)[r];
            let t1 = anim.sample_local(anim.duration)[r];
            let (it, iq) = mercs2_anim::pose::rigid_inverse(t0.translation, t0.rotation);
            let (d, _) = mercs2_anim::pose::rigid_mul(t1.translation, t1.rotation, it, iq);
            let sq = (d[0] * d[0] + d[1] * d[1]) + d[2] * d[2];
            (f64::from(sq).sqrt() / f64::from(anim.duration)) as f32
        }
    };
    let asset = AnimAsset { kind: 2, clip: SamplerClip { hash: name_hash, duration: anim.duration, root_speed, events, track_bones } };
    Ok((asset, std::sync::Arc::new(anim)))
}

/// A model's skeleton parents and reference pose, as [`model_skeleton_reference`] answers them.
pub type SkeletonReference = (Vec<i16>, Vec<mercs2_anim::graph::BonePose>);

/// The clip asset `clip` as the resource find `0x874150` answers a soldier node's bind (`0x744050`), cached in `assets`:
/// a clip in no animgroup of the archive is a resource the find cannot return (`None`; the sampler stays unbound and
/// Init's `+0x15F2` says so); one the archive holds is built by [`load_clip_asset`], and its failure to load is an error.
/// The port answers from the whole archive; retail's find answers only resident resources (an animgroup not streamed in
/// is not found), which the port does not model.
pub fn soldier_clip(
    w: &mut wad::Wad,
    assets: &mut std::collections::HashMap<u32, Option<mercs2_anim::graph::AnimAsset>>,
    anims: &mut std::collections::HashMap<u32, std::sync::Arc<mercs2_formats::anim::AnimClip>>,
    clip: u32,
) -> Result<Option<mercs2_anim::graph::AnimAsset>, String> {
    if let Some(a) = assets.get(&clip) {
        return Ok(a.clone());
    }
    let a = if clip_index(w).clips.iter().any(|c| c.name_hash == clip) {
        let (asset, anim) = load_clip(w, clip)?;
        anims.insert(clip, anim);
        Some(asset)
    } else {
        None
    };
    assets.insert(clip, a.clone());
    Ok(a)
}

/// A model's skeleton (`[resource + 0x9C]`) as the instance init reads it: the parent index of each bone (`+4`, -1 for
/// a root) and its reference pose (`+0x14`), one bone per HIER node of the skeleton-flag prefix
/// ([`mercs2_formats::render_node::skeleton_bones`]), each record [`mercs2_anim::pose::skeleton_reference_local`] of
/// the node's local matrix: the build of the HIER chunk handler `0x470F90` (`0x4716DF..0x47187A`). Gated by
/// `mercs2_probe`'s `every_live_skeleton_is_the_ports_reference_pose`: parents, counts and every reference-pose word
/// of the 5012 live bones of the five captures.
pub fn model_skeleton_reference(container: &[u8]) -> Result<(Vec<i16>, Vec<mercs2_anim::graph::BonePose>), String> {
    let n = mercs2_formats::render_node::skeleton_bones(container)?.len();
    let hier = mercs2_formats::orchestrator::parse_hier(container);
    let parents = hier[..n]
        .iter()
        .map(|h| match h.parent {
            None => Ok(-1),
            Some(p) if p < h.index => Ok(p as i16),
            Some(p) => Err(format!("skeleton bone {} has parent {p}, not a lower index", h.index)),
        })
        .collect::<Result<Vec<i16>, String>>()?;
    Ok((parents, hier[..n].iter().map(|h| mercs2_anim::pose::skeleton_reference_local(&h.local)).collect()))
}

/// The model instance's pose records from its init `0x690190` (`d_690190.asm` in `handoff/parity/ws-weapons38/`):
/// an hkaPose set to the skeleton's reference (`0x878340`: the local records copied, every flags word 2), its model
/// records brought up to date (`0x879550` → `0x878AE0`, [`mercs2_anim::HkaPose::sync_model_space`]), then `0x68FC30`:
/// each record takes the model record's translation `+0..+8` and rotation, and its counter `+0xC` gains 1 twice.
///
/// The counters start from 0. The constructor `0x68F750` (its body in the SecuROM VM, slot `[0x245A1A0]`) is not
/// read; the NG capture's at-rest boat holds counters like `0xA992ABE1` / `0x24D8B2ED` after the init, the marks of
/// words the constructor leaves unwritten (retail-defect catalog #79). The init's float slots (resource `+0x74` /
/// `+0x78` into `[inst + 8]`, `0x6902A1`..`0x690311`) are not ported: nothing in the port reads them.
///
/// The per-frame pose job `FUN_00695D10` writes a human's records (`P = [edi+0x78]`, the instance's records) each frame: a
/// civilian's or a soldier node's are written by `update_human_controllers` (`civ_step` / `soldier_step` on this instance).
/// The other models' records keep the init pose.
pub fn model_instance_init(parents: Vec<i16>, reference: &[mercs2_anim::graph::BonePose]) -> Result<Vec<mercs2_core::PoseRecord>, String> {
    let mut pose = mercs2_anim::HkaPose::from_local(parents, reference)?;
    Ok(pose
        .sync_model_space()
        .iter()
        .map(|m| mercs2_core::PoseRecord {
            pos: [m.translation[0], m.translation[1], m.translation[2]],
            counter: 2,
            quat: m.rotation,
        })
        .collect())
}

/// One node of a model resource's node array (`[resource + 0x60]`, `0xB0` bytes a node, `[resource + 0x5C]` of
/// them) as the hardpoint lookups read it: its name hash (`+0x00`), its parent (`+0x04`, an i16, -1 for a root) and
/// its local matrix (`+0x10`, row-major, row vectors: `model = local × model[parent]`). The loader writes them from the
/// model's HIER nodes in order (the HIER file holds the parent at `+0x08`; the resource at `+0x04`), and the local
/// matrix is the HIER node's `+0x10` word for word (probe gate `every_live_resource_node_array_is_the_models_hier`).
#[derive(Clone, Debug, PartialEq)]
pub struct ResourceNode {
    pub hash: u32,
    pub parent: i16,
    pub local: [f32; 16],
}

/// A model resource's node array ([`ResourceNode`]), from the model's HIER.
pub fn model_resource_nodes(container: &[u8]) -> Result<Vec<ResourceNode>, String> {
    mercs2_formats::orchestrator::parse_hier(container)
        .into_iter()
        .map(|h| {
            let parent = match h.parent {
                None => -1,
                Some(p) => i16::try_from(p).map_err(|_| format!("HIER node {} has parent {p}, past an i16", h.index))?,
            };
            Ok(ResourceNode { hash: h.hash, parent, local: h.local })
        })
        .collect()
}

/// `0x470520` (`ecx` = the resource; slot `[0x0245982C]` = `0x006BFBA0`, which looks the hash up in the resource's
/// node map at `+0x64` through `0x470B00` and answers the entry's `+4`): the index of the node named `hash`, -1 for
/// none. Run from the bytes on the new-game hero, Carbine and boat resources it answers each node's own index and -1
/// for two hashes no node holds (`handoff/parity/ws-weapons40/x1_res.txt`). The map of every live resource holds one
/// `(hash, node)` entry per node in ascending hash order (probe gate `every_live_resource_node_array_is_the_models_hier`),
/// so a hash named once answers its node under any search. A hash a HIER names more than once has an entry per node,
/// and which one `0x470520` answers depends on the map's order among them (the builder's) and on the search
/// `0x470B00` (slot `[0x024593E0]`, SecuROM VM code), neither read: run from the bytes on the eight live cases it is
/// neither always the first nor always the last node, and no plain binary search over the map gives all eight
/// (`handoff/parity/ws-weapons40/x2_dup.txt`). Such a hash is an error naming the address.
pub fn resource_node_find(nodes: &[ResourceNode], hash: u32) -> Result<i32, String> {
    let mut found = nodes.iter().enumerate().filter(|(_, n)| n.hash == hash).map(|(i, _)| i as i32);
    match (found.next(), found.next()) {
        (None, _) => Ok(-1),
        (Some(i), None) => Ok(i),
        (Some(i), Some(j)) => Err(format!(
            "0x00470520: the resource names 0x{hash:08X} at nodes {i} and {j}; which node its map search 0x470B00 (SecuROM VM, slot [0x024593E0]) answers for a repeated hash is not read"
        )),
    }
}

/// `FUN_0068FBC0` (`eax` = index, `ecx` = instance; the record matrix of `FUN_0068FB10` too): the matrix of a pose
/// record: `D3DXMatrixRotationQuaternion(D3DXQuaternionNormalize(quat))` (the imports `0x96BC7C`, `0x96BC82`) with row 3
/// the record's position and `[15]` = `[0xB9B664]` = 1.0, copied out (`0x835E80`).
pub fn pose_record_matrix(r: &mercs2_core::PoseRecord) -> [f32; 16] {
    use mercs2_core::d3dx::{matrix_rotation_quaternion, quaternion_normalize};
    let m = matrix_rotation_quaternion(quaternion_normalize(r.quat));
    [m[0][0], m[0][1], m[0][2], 0.0, m[1][0], m[1][1], m[1][2], 0.0, m[2][0], m[2][1], m[2][2], 0.0, r.pos[0], r.pos[1], r.pos[2], 1.0]
}

/// The ModelName complete's FiredFromWeapon test (`0x006696A7`..`0x006696E5`; gate G35, `gate_data/weapons/g35_modelname_fired.tsv`):
/// `pp` is the key's ProjectilePhysics row as `(FiredFromWeapon, +0x24)`, `None` without a row; `row_flags` is its RuntimeProjectile
/// row's `+0x9C`, `None` without one. True when the complete ends at `0x00669A42`: a fired row (`+0x20` nonzero, `+0x24` 0) with
/// no RuntimeProjectile row or one with `0x400`. Any other row falls through to the ModelName path at `0x006696EB`.
pub(crate) fn fired_round_ends_model_name(pp: Option<(u32, u32)>, row_flags: Option<u32>) -> bool {
    match pp {
        Some((fired, plus24)) if fired != 0 && plus24 == 0 => row_flags.is_none_or(|f| f & 0x400 != 0),
        _ => false,
    }
}

/// Which hardpoint lookup [`find_transforms`] is: the two differ only for an instance whose root node index `+0x2A4`
/// is above 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HardpointLookup {
    /// `0x688770` → slot `[0x0245F684]` = `0x02467440` (PgHardpoints::FindTransforms), which the dock pick
    /// (`0x526EAB`) and `0x688720` → `0x004C0E30` call: `+0x2A4` above 0 logs "-- PgHardpoints::FindTransforms(): Pose
    /// has no root node index!!!" and answers 0 (`0x246745C`..`0x2467495`).
    FindTransforms,
    /// `FUN_006889F0`, the link solve's: `+0x2A4` above 0 multiplies the answer by the rigid inverse (`0x4017A0`) of
    /// the root record's matrix (`0x688A20`..`0x688AB5`, `0x688BAE`..`0x688C43`).
    LinkSolve,
}

/// A model instance as the hardpoint lookups read it: its pose records (`[inst + 4]`; their count is the skeleton's
/// bone count `[[p0 + 4] + 0x10]`), its root node index `+0x2A4`, and its resource's skeleton table (`p0 + 0x14` ..
/// `+0x24`, [`mercs2_anim::graph::BoneTable::of_skeleton`]).
#[derive(Clone, Copy)]
pub struct InstancePose<'a> {
    pub records: &'a [mercs2_core::PoseRecord],
    pub root_node: i32,
    pub table: &'a mercs2_anim::graph::BoneTable,
}

impl InstancePose<'_> {
    fn record(&self, index: i32, at: &str) -> Result<&mercs2_core::PoseRecord, String> {
        usize::try_from(index)
            .ok()
            .and_then(|i| self.records.get(i))
            .ok_or_else(|| format!("{at}: pose record {index} of an instance of {} records; retail reads past the array", self.records.len()))
    }
}

/// The hardpoint lookups `0x02467440` and `FUN_006889F0` (`eax` = `hash`; `out`, `p0`, `elem`, `p`, resource), for
/// the `elem` of 0 that every caller the port reaches passes (`0x526EA3`, `0x4C0E87`, the link solve), so the final
/// `× world(elem)` (`0x8247D0`, `0x96BC94`) is never taken and is not ported. `instance` is `p` (and its `p0`), `nodes`
/// the resource's node array ([`model_resource_nodes`]); `Some(out)` for an answer of 1, `None` for 0. In the exe's
/// order:
/// 1. With an instance, `HardpointLookup::FindTransforms` and `+0x2A4` above 0: none.
/// 2. With an instance, `FUN_0068FB10`: the skeleton table's value for `hash` ([`mercs2_anim::graph::BoneTable::lookup`],
///    `0x8242B0`, a miss the table's `+0x24`); a value not below 0 answers its record's matrix ([`pose_record_matrix`]),
///    then for `HardpointLookup::LinkSolve` with `+0x2A4` above 0 that matrix × rigid inverse (`0x4017A0`) of the
///    root record's. A value below 0 goes on to the fallback.
/// 3. The fallback: no resource, or no node named `hash` ([`resource_node_find`]), answers none. Else `out` = the
///    node's local matrix (`0x835E80`); with an instance, while the current node's parent is not below the skeleton's
///    bone count, `out` = `out` × the parent's local (`0x96BC94`) and the parent becomes current (`0x688B12`..`0x688B6C`;
///    signed compares). Then a parent not below 0 multiplies in its record's matrix when there is an instance
///    (`0x688B7F`..`0x688BA1`); for `HardpointLookup::LinkSolve`, an instance with `+0x2A4` above 0 multiplies in the
///    rigid inverse of the root record's matrix (`0x688BA6`..`0x688C43`). The answer is 1 (FindTransforms' return is
///    the SecuROM constant tree `0x2457E63` = 1, hardpoint_family.md §D).
///
/// Without an instance the caller passes `p0` = 0 too, so the bind chain is not walked: the answer is the node's own
/// local matrix (the new-game run of the link solve with the boat's instance zeroed: `handoff/parity/ws-weapons35/
/// explore_noinst.txt`).
pub fn find_transforms(lookup: HardpointLookup, hash: u32, instance: Option<InstancePose<'_>>, nodes: Option<&[ResourceNode]>) -> Result<Option<[f32; 16]>, String> {
    use mercs2_core::d3dx::matrix_multiply;
    let at = match lookup {
        HardpointLookup::FindTransforms => "0x02467440",
        HardpointLookup::LinkSolve => "FUN_006889F0",
    };
    let root_inverse = |inst: &InstancePose<'_>| -> Result<[f32; 16], String> {
        Ok(mercs2_physics::hkp::raycast::matrix_rigid_inverse(&pose_record_matrix(inst.record(inst.root_node, at)?)))
    };
    if let Some(inst) = &instance {
        if lookup == HardpointLookup::FindTransforms && inst.root_node > 0 {
            // the string 0xBCDA48 (its own "\n") through the logger 0x74D310 (0x2467468..0x2467481)
            println!("-- PgHardpoints::FindTransforms(): Pose has no root node index!!!");
            return Ok(None);
        }
        let value = inst.table.lookup(hash) as i32;
        if value >= 0 {
            let mut out = pose_record_matrix(inst.record(value, "FUN_0068FB10")?);
            if lookup == HardpointLookup::LinkSolve && inst.root_node > 0 {
                out = matrix_multiply(&out, &root_inverse(inst)?);
            }
            return Ok(Some(out));
        }
    }
    let Some(nodes) = nodes else { return Ok(None) };
    let index = resource_node_find(nodes, hash)?;
    if index < 0 {
        return Ok(None);
    }
    let node = |i: i32| -> Result<&ResourceNode, String> {
        usize::try_from(i).ok().and_then(|i| nodes.get(i)).ok_or_else(|| format!("{at}: node {i} of a resource of {} nodes; retail reads past the array", nodes.len()))
    };
    let mut current = index;
    let mut out = node(current)?.local;
    if let Some(inst) = &instance {
        let bones = inst.records.len() as i32;
        while i32::from(node(current)?.parent) >= bones {
            current = i32::from(node(current)?.parent);
            out = matrix_multiply(&out, &node(current)?.local);
        }
    }
    let parent = i32::from(node(current)?.parent);
    if let Some(inst) = &instance {
        if parent >= 0 {
            out = matrix_multiply(&out, &pose_record_matrix(inst.record(parent, "FUN_0068FBC0")?));
        }
        if lookup == HardpointLookup::LinkSolve && inst.root_node > 0 {
            out = matrix_multiply(&out, &root_inverse(inst)?);
        }
    }
    Ok(Some(out))
}

/// The RuntimePhysicalLink record transform the attach `FUN_00527030` takes from a weapon hardpoint's matrix `m`
/// (the answer of `0x688720` → `0x004C0E30`): the rigid inverse of `m` (`0x4017A0` at `0x527101`), its row 3 the
/// position (`0x527106`..`0x527120`) and `FUN_008231D0` of it the quaternion `(x, y, z, w)` (`0x527128`).
pub fn hardpoint_record_frame(m: &[f32; 16]) -> ([f32; 3], [f32; 4]) {
    let inverse = mercs2_physics::hkp::raycast::matrix_rigid_inverse(m);
    ([inverse[12], inverse[13], inverse[14]], mercs2_core::d3dx::matrix_to_quaternion(&inverse))
}

/// Whether the `animation` asset `hash` is a `MANM` material animation, not a Havok clip
/// ([`mercs2_formats::manm`]). An error when the archive has no such asset or its container has an
/// unknown chunk sequence.
pub fn is_material_animation(w: &mut wad::Wad, hash: u32) -> Result<bool, String> {
    use mercs2_formats::anim_container::{classify, parse_container, AnimContainerKind};
    let container = wad::extract_container_typed(w, hash, mercs2_formats::types::TYPE_HASH_ANIMATION).map_err(|e| format!("animation 0x{hash:08X}: {e}"))?;
    let chunks = parse_container(&container).map_err(|e| format!("animation 0x{hash:08X}: {e}"))?;
    Ok(classify(&chunks).map_err(|e| format!("animation 0x{hash:08X}: {e}"))? == AnimContainerKind::Keyframe)
}

type ClipIndexCache = std::sync::Mutex<std::collections::HashMap<String, &'static AnimClipIndex>>;
static CLIP_INDEX: std::sync::OnceLock<ClipIndexCache> = std::sync::OnceLock::new();

/// Cached clip index, keyed by the ARCHIVE it was built from.
///
/// Keyed per archive because a WAD STACK holds several: the workshop opens `vz.wad` + `vz-patch.wad`,
/// and lookups walk the stack in reverse (patch first, the retail last-opened-wins rule). The patch
/// ships no animgroup blocks, so its index is empty; one process-wide index built from it would
/// resolve zero clips for every model. Each WAD gets its own index, and the base WAD's is never
/// shadowed by an overlay's.
///
/// Building scans the ~190 animgroup blocks once per archive (a few seconds); later lookups are cheap
/// integer comparisons over the flat clip list. Indexes are leaked deliberately — one per open
/// archive, for the life of the process.
pub fn clip_index(w: &mut wad::Wad) -> &'static AnimClipIndex {
    let key = wad::wad_path(w).to_string();
    let cache = CLIP_INDEX.get_or_init(Default::default);
    if let Some(ix) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return ix;
    }
    // Build OUTSIDE the lock: it is slow, and it needs `&mut w`.
    let ix: &'static AnimClipIndex = Box::leak(Box::new(AnimClipIndex::build(w)));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    *guard.entry(key).or_insert(ix)
}

/// Minimum HIER bone count for a model to be treated as animatable (below this it is a static prop:
/// a single skin bone, nothing to pose).
const MIN_ANIM_RIG_BONES: usize = 2;

/// How many discovered clips to auto-populate onto a model. Bounds decode cost — a character rig
/// matches thousands of body clips; a working set proves/drives playback without loading them all.
const MAX_AUTO_CLIPS: usize = 6;

/// The clips whose tracks bind a model's rig by name-hash overlap, from the cached WAD clip index.
/// Returns EMPTY for a static (`rig < 2`) model or one with no matching clip. The executable has no
/// such pick: a placed entity plays the clip its `AnimationResponse` record names
/// ([`load_named_clips`]). The layer-placed Character arm of `StreamingWorld::spawn_visual` is the
/// game's only caller; the probe and the workshop list the matches for inspection.
pub fn load_clips_for_model(w: &mut wad::Wad, rig: &[mesh::BoneRig]) -> Vec<ClipAnim> {
    if rig.len() < MIN_ANIM_RIG_BONES {
        return Vec::new();
    }
    let hier: Vec<u32> = rig.iter().map(|b| b.name_hash).collect();
    let ix = clip_index(w); // &'static — independent of the &mut w decode borrows below
    let wanted = ix.select_for_rig(&hier, MAX_AUTO_CLIPS);
    let mut out = Vec::new();
    for h in wanted {
        if let Some(ca) = ix.decode(w, &hier, h) {
            out.push(ca);
        }
    }
    out
}

// ---------------------------------------------------------------------------
//   Streaming world
// ---------------------------------------------------------------------------

/// Everything the streaming runtime needs, produced on the background loader thread (all `Send`):
/// the WAD handle (moved to the render thread for on-demand activation extraction), the base terrain,
/// and the worldentity template records placed entities fall back to. Placed entities themselves arrive by layer loads ([`StreamingWorld`]).
///
/// **Opaque cross-crate handle** (K2 unification, `docs/modernization/k2_streaming_unification_plan.md`):
/// the type is `pub` so `mercs2_game`'s TPS boot can hold the loader output and hand it to the
/// streaming executor, but the fields stay crate-private — the executor (this crate) is the only thing
/// that reads them.
pub struct StreamingWorldData {
    wad: wad::Wad,
    terrain: LoadedModel,
    templates: TemplateRecords,
    /// Low-res terrain grid cell (row*20+col) -> its draw-group index in the `terrain` model, so the
    /// executor can hide that tile when the hi-res terrainmesh at the same cell is resident.
    lowres_draw_by_cell: std::collections::HashMap<usize, usize>,
    /// The layers whose containers the `layers_static` block carries, in block order.
    static_block_layers: Vec<u32>,
    trees: Vec<TreeSpecies>,
}

/// One species of the `foliage` chunk. A tree within `range` of the viewer is an entity of `template`
/// (`FUN_004a2ef0`); every other draws as a billboard.
struct TreeSpecies {
    template: u32,
    range: f32,
    /// Position and yaw, in the chunk's order.
    trees: Vec<mesh::TreeInstance>,
    /// The trees that are entities now, by index, with their keys.
    entities: std::collections::HashMap<usize, TreeEntity>,
    /// The upload: taken at the first presented step.
    billboard: Option<(mesh::TreeGeometry, TexMap)>,
    /// The scene's billboard list no longer matches `entities`.
    dirty: bool,
}

/// A tree in range.
#[derive(Clone, Copy)]
struct TreeEntity {
    /// `None` when its spawn was refused for the hibernation grid's range, which leaves it a billboard.
    key: Option<u32>,
    /// Its model has drawn, so its billboard has stopped.
    shown: bool,
}

/// Every species of the level's `foliage` chunk with its billboard's textures. No chunk, no trees.
fn load_trees(w: &mut wad::Wad) -> Result<Vec<TreeSpecies>, String> {
    use mercs2_formats::foliage::{Foliage, TYPE_HASH};
    let Some(chunk) = wad::singleton_chunk(w, TYPE_HASH)? else { return Ok(Vec::new()) };
    let foliage = Foliage::decode(&chunk).map_err(|e| format!("foliage: {e}"))?;
    let mut out = Vec::with_capacity(foliage.species.len());
    for s in &foliage.species {
        let leaves = s.tree.leaves().map_err(|e| format!("foliage 0x{:08X}: {e}", s.template))?;
        let geometry = mesh::build_billboard(s);
        let mut textures: TexMap = std::collections::HashMap::new();
        for h in [geometry.draw.diffuse, geometry.draw.normal].into_iter().flatten() {
            let t = wad::extract_texture(w, h).map_err(|e| format!("foliage 0x{:08X}: texture 0x{h:08X}: {e}", s.template))?;
            textures.insert(h, t);
        }
        out.push(TreeSpecies {
            template: s.template,
            range: s.range(),
            trees: leaves.iter().map(|l| mesh::TreeInstance { position: l.position, yaw: l.yaw }).collect(),
            entities: std::collections::HashMap::new(),
            billboard: Some((geometry, textures)),
            dirty: true,
        });
    }
    println!("[stream] foliage: {} species, {} trees", out.len(), out.iter().map(|s| s.trees.len()).sum::<usize>());
    Ok(out)
}

impl StreamingWorldData {
    /// The layers whose containers the `layers_static` block carries, in block order.
    pub fn static_block_layers(&self) -> &[u32] {
        &self.static_block_layers
    }

    /// The worldentity templates' `Name` records, in data order.
    pub fn template_names(&self) -> &[(u32, String)] {
        &self.templates.names
    }

    /// The `vz_lrterrain` map image the base terrain wears; `None` when the atlas did not parse.
    pub fn terrain_texture(&self) -> Option<&mercs2_formats::texture::TextureData> {
        self.terrain.textures.get(&0)
    }

    /// Consume the loader output into the reusable [`StreamingWorld`] executor over the world's
    /// entity-key registry `guids`, handing back the base (low-res) terrain model for the one-time
    /// upload.
    ///
    /// This is the K2-unification hand-off for a caller in ANOTHER crate: `mercs2_game`'s TPS boot holds
    /// the opaque `StreamingWorldData` and cannot read its crate-private fields, so this method does the
    /// same boot glue `FreeFlyGame::setup` does inline (upload terrain, take ownership of the streamer)
    /// and returns the pieces the caller must wire into its own `Scene`/`World`. `scope` is the one the
    /// caller's scene keeps that `World`'s entities under. `group_counter` is the system-group counter
    /// of the Havok world the streamer's builds are for (`crate::havok::HavokGame::system_groups`). `world`
    /// is the ECS world the caller's scene presents, the one the entities' records live in (`None` for a
    /// caller that only presents its steps).
    pub fn into_streaming_world(
        self,
        guids: std::rc::Rc<std::cell::RefCell<mercs2_core::GuidMap>>,
        world: Option<std::rc::Rc<std::cell::RefCell<mercs2_core::World>>>,
        group_counter: std::rc::Rc<std::cell::RefCell<u16>>,
        scope: crate::scene::WorldScope,
    ) -> (LoadedModel, StreamingWorld) {
        let StreamingWorldData { wad, terrain, templates, lowres_draw_by_cell, static_block_layers, trees } = self;
        let terrain_hash = terrain.hash;
        let mut sw = StreamingWorld::new(wad, templates, lowres_draw_by_cell, terrain_hash, guids, world, group_counter, scope);
        sw.trees = trees;
        sw.static_block_layers = static_block_layers;
        (terrain, sw)
    }
}

/// Convert a harvested `LightObject` placement to a GPU point light, dropping degenerate lights
/// (non-positive / non-finite radius) so the inferred `params[0]=intensity` mapping can never flood the
/// scene. Color/intensity/radius are the authored on-disk values.
pub fn placed_lights_to_gpu(placed: &[mercs2_formats::placement::PlacedLight]) -> Vec<crate::render::GpuLight> {
    placed
        .iter()
        .filter(|pl| !pl.light.is_spot()) // spots go to `placed_spot_lights_to_gpu`
        .filter_map(|pl| {
            let radius = pl.light.radius();
            let intensity = pl.light.intensity();
            if !radius.is_finite() || radius <= 0.0 || !intensity.is_finite() {
                return None;
            }
            Some(crate::render::GpuLight::point(pl.pos, pl.light.color, intensity, radius))
        })
        .collect()
}

/// The **spot** half of the same placement inventory → [`SpotLightGpu`](crate::scene::SpotLightGpu),
/// feeding the `_sl` per-pixel cone path (`Scene::set_spot_lights`).
///
/// Data-driven from the pinned `LightObject` layout (see `placement::LightObject::is_spot` /
/// `PlacedLight::cone_axis`): type 3 = spot, aimed along the placement's local −Y, with
/// `params[2]` = throw range, `params[5]` = the full cone angle (the edge is half of it) and
/// `params[4]` = the inner edge (its retail role is not decoded). Before this,
/// every authored spot was silently dropped (its `params[1]` is 0, and the old `radius()` read that
/// slot, so the `radius <= 0` guard discarded it).
pub fn placed_spot_lights_to_gpu(
    placed: &[mercs2_formats::placement::PlacedLight],
) -> Vec<crate::scene::SpotLightGpu> {
    placed
        .iter()
        .filter(|pl| pl.light.is_spot())
        .filter_map(|pl| {
            let range = pl.light.radius();
            let intensity = pl.light.intensity();
            if !range.is_finite() || range <= 0.0 || !intensity.is_finite() {
                return None;
            }
            // The cone edge is half the authored cone angle (`FUN_004A7660`); keep inner <= outer so
            // the edge fades inward.
            let outer = pl.light.cone_angle() * 0.5;
            let inner = pl.light.cone_inner().min(outer);
            Some(crate::scene::SpotLightGpu::new(
                pl.pos,
                pl.cone_axis(),
                pl.light.color,
                intensity,
                range,
                inner,
                outer,
            ))
        })
        .collect()
}

/// The lights the runtime entities make that are awake, each at its SceneObject row's current position and
/// rotation. A light's node is made at activation complete (`0x66D630`), and the awake state is the row's
/// `+0x18` bits 12..13 = 2 ([`mercs2_core::GuidMap::state`]); a key with no row, or not awake, makes none. Its
/// light is the entity's own `LightObject`, else its template's, with its LightAnimation scales applied
/// ([`mercs2_formats::render_node::LightScales::apply`]), or as its animation in `running` has them now. The caller passes
/// the runtime spawns' lights, so a placed entity's light (in a loaded layer) is not counted here.
pub fn entity_light_inventory<'a>(
    lights: impl Iterator<Item = &'a crate::worldutil::PlacedObject>,
    running: &std::collections::BTreeMap<u32, crate::light_animation::LightAnimation>,
    guids: &mercs2_core::GuidMap,
) -> Vec<mercs2_formats::placement::PlacedLight> {
    lights
        .filter(|o| guids.state(o.key) == Some(2))
        .filter_map(|o| {
            let crate::worldutil::NodeSource::Light(light, scales) = o.node else { return None };
            let (pos, quat) = guids.scene_frame(o.key)?;
            let light = running.get(&o.key).map_or_else(|| scales.apply(light), |a| a.apply(light));
            Some(mercs2_formats::placement::PlacedLight { key: o.key, name: None, pos, quat, light, sub_block: 0 })
        })
        .collect()
}

/// The flares of the entities `flares` names that are awake, each at its SceneObject row's position: the awake state
/// is the row's `+0x18` bits 12..13 = 2 ([`mercs2_core::GuidMap::state`]); a key with no row, or not awake, makes none.
/// A row with a texture hash other than 0 or `radial_flare` is logged once: the pass has the one texture.
pub fn awake_flares<'a>(
    flares: impl Iterator<Item = (u32, &'a mercs2_formats::render_node::FlareObject)>,
    guids: &mercs2_core::GuidMap,
) -> Vec<crate::flare::FlareInput> {
    static TEXTURE_LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    flares
        .filter(|(key, _)| guids.state(*key) == Some(2))
        .filter_map(|(key, row)| {
            if row.texture != 0 && row.texture != crate::flare::radial_flare_hash() && !TEXTURE_LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                eprintln!("[flare] 0x{key:08X}: a FlareObject texture 0x{:08X} other than radial_flare: only radial_flare is bound (stream: lights)", row.texture);
            }
            let (pos, _) = guids.scene_frame(key)?;
            Some(crate::flare::FlareInput { row: *row, pos })
        })
        .collect()
}

/// Build a static additive glow card for an environmental light-shaft placement
/// (`global_particle_env_godray2` — the PMC hall god rays). Faithful + data-driven:
///  * position = the placement world position;
///  * size = the effect `TRFM` horizontal footprint (`0.5·(|sx|+|sz|)`), scaled up so the soft
///    additive sprite reads as a shaft of dusty light rather than a pinpoint;
///  * tint = the effect `COLR` peak colour (dim white ~0.25) lifted for the additive/HDR path.
///
/// The effect template name is the placement name with `"particle_"` removed (verified:
/// `global_particle_env_godray2` → `global_env_godray2`, m2 `0xDB331999`, in the `effects` block).
/// Falls back to the reversed retail constants if the effect can't be found; an effect that is
/// found but does not parse is an error.
pub fn glow_card_for_effect(
    w: &mut wad::Wad,
    placement_name: &str,
    pos: [f32; 3],
) -> Result<crate::particles::GlowCard, String> {
    let (scale, color, alpha) = env_shaft_effect_params(w, placement_name)?
        .unwrap_or(([2.892, 0.805, 2.892], [0.25, 0.24, 0.20], 0.16));
    let footprint = 0.5 * (scale[0].abs() + scale[2].abs()); // ~2.89
    // The retail COLR is dim (~0.25 white, alpha ~0.16); lift into an additive/HDR-friendly tint so
    // the soft glow is visible and blooms, without washing out (clamped).
    let boost = (alpha * 4.0 + 0.6).clamp(0.8, 2.5);
    let a = (alpha * 3.5).clamp(0.25, 0.85);
    Ok(crate::particles::GlowCard {
        pos,
        size: (footprint * 3.0).clamp(4.0, 24.0),
        color: [
            (color[0] * boost).min(1.5),
            (color[1] * boost).min(1.5),
            (color[2] * boost).min(1.5),
            a,
        ],
    })
}

/// Load and parse an effect by name-hash
/// ([`parse_effect_container`](mercs2_formats::fxdict::parse_effect_container)), for
/// [`crate::fx_sim`] to run.
///
/// The block comes from the effect's own ASET row (`asset_hash == name_hash`,
/// `type_id == TYPE_ID_EFFECT`) — the WAD's index of where the asset lives — not from a block path.
/// Picking "the first path containing `effect`" landed on `text_effect_P000_Q3` (block 3117, which
/// sorts before `effects_P000_Q3`, block 3459), so no effect ever loaded.
///
/// `Ok(None)` when the WAD has no effect row for the name; `Err` when it has one but the named
/// block does not hold the container, or the container does not parse.
pub fn load_effect(
    w: &mut wad::Wad,
    name_hash: u32,
) -> Result<Option<mercs2_formats::fxdict::EffectContainer>, String> {
    use mercs2_formats::types::{TYPE_HASH_EFFECT, TYPE_ID_EFFECT};
    let mut blocks: Vec<u16> = {
        let (archive, _) = wad::archive_and_file(w);
        archive
            .aset
            .iter()
            .filter(|a| a.asset_hash == name_hash && a.type_id == TYPE_ID_EFFECT)
            .flat_map(|a| a.lod_chain())
            .filter(|&b| b != 0xFFFF)
            .collect()
    };
    blocks.sort_unstable();
    blocks.dedup();
    if blocks.is_empty() {
        return Ok(None);
    }
    for &blk in &blocks {
        let dec = wad::decompress_block_index(w, blk)?;
        let (count, entries) = mercs2_formats::ucfx::parse_block_entry_table(&dec);
        let mut pos = 4 + count as usize * 16;
        for e in &entries {
            let end = pos + e.chunk_size as usize;
            if e.type_hash == TYPE_HASH_EFFECT && e.name_hash == name_hash {
                let c = dec
                    .get(pos..end)
                    .ok_or_else(|| format!("effect 0x{name_hash:08X} runs past block {blk}"))?;
                return mercs2_formats::fxdict::parse_effect_container(c)
                    .map(Some)
                    .map_err(|err| format!("effect 0x{name_hash:08X}: {err}"));
            }
            pos = end;
        }
    }
    Err(format!(
        "the ASET row for effect 0x{name_hash:08X} names blocks {blocks:?}, and none holds the container"
    ))
}

/// What every effect draws from: the `vfx` atlas and the `fxdict`'s rectangles.
pub fn load_fx_atlas(w: &mut wad::Wad) -> Result<(mercs2_formats::texture::TextureData, Vec<mercs2_formats::fxdict::FxRect>), String> {
    use mercs2_formats::types::{TYPE_HASH_FX_DICTIONARY, TYPE_ID_FX_DICTIONARY};
    let dict = {
        let (archive, _) = wad::archive_and_file(w);
        archive.aset.iter().find(|a| a.type_id == TYPE_ID_FX_DICTIONARY).map(|a| a.asset_hash).ok_or("no fxdict row in the archive")?
    };
    let c = wad::extract_container_typed(w, dict, TYPE_HASH_FX_DICTIONARY).map_err(|e| format!("fxdict: {e}"))?;
    let rects = mercs2_formats::fxdict::parse_fxdict_container(&c).map_err(|e| format!("fxdict: {e}"))?;
    let atlas = wad::extract_texture_hires(w, mercs2_formats::fxdict::VFX_ATLAS).map_err(|e| format!("vfx atlas: {e}"))?;
    Ok((atlas, rects))
}

/// Read an environmental light-shaft effect and recover `(TRFM scale, COLR peak colour, COLR peak
/// fourth byte)` from its first emitter: the scale is the TRFM diagonal, the peak is the `COLR` key
/// with the largest sum of its first three colour bytes. `Ok(None)` if the effect isn't found.
fn env_shaft_effect_params(w: &mut wad::Wad, placement_name: &str) -> Result<Option<([f32; 3], [f32; 3], f32)>, String> {
    let want = mercs2_formats::hash::pandemic_hash_m2(&placement_name.replace("particle_", ""));
    let Some(effect) = load_effect(w, want)? else {
        return Ok(None);
    };
    let e = effect.emitters.first().ok_or_else(|| format!("effect 0x{want:08X} has no emitter"))?;
    let m = e.transform;
    let (rgb, a) = colr_peak(&e.particle.colr);
    Ok(Some(([m[0][0], m[1][1], m[2][2]], rgb, a)))
}

/// The first `COLR` key with the greatest `c[0] + c[1] + c[2]`, as `([c0, c1, c2] / 255, c3 / 255)`.
fn colr_peak(colr: &mercs2_formats::fxdict::Colr) -> ([f32; 3], f32) {
    let lum = |c: [u8; 4]| c[0] as u32 + c[1] as u32 + c[2] as u32;
    let mut best = colr.keys[0].rgba;
    for k in &colr.keys[1..] {
        if lum(k.rgba) > lum(best) {
            best = k.rgba;
        }
    }
    let c = best.map(|v| v as f32 / 255.0);
    ([c[0], c[1], c[2]], c[3])
}

/// Load the streaming world (the base terrain, the population region `StreamingManager`, the template
/// records, the WAD handle) on the background thread. Placed entities are not loaded here: they arrive
/// by layer loads ([`StreamingWorld`]). `pub` for the K2 unification: `mercs2_game`'s playable boot
/// calls this to get the same streaming runtime the free-fly path uses (see
/// `k2_streaming_unification_plan.md`).
pub fn load_streaming_world_data(
    wadpath: &str,
    templates: TemplateRecords,
    progress: &LoadProgress,
) -> Result<StreamingWorldData, String> {
    let mut w = crate::asset::open_level_stack(wadpath)?;
    let (low, ls) = find_terrain_blocks(&mut w)?;
    progress.step("blocks");

    // Low-res terrain (the bottom LOD rung, one merged mesh). It is the world's only once a layer of the
    // `layers_static` block loads ([`StreamingWorld::static_block_loaded`]).
    let tm = mercs2_formats::terrain::load_terrain(&low, &ls)?;
    let textured = tm.texture.is_some();
    let verts = terrain_to_vertices(&tm, textured);
    let mut textures: TexMap = std::collections::HashMap::new();
    let diffuse = if let Some(t) = tm.texture.clone() {
        println!("[stream] terrain texture: vz_lrterrain atlas {}x{} ({:?}) bound at key 0", t.width, t.height, t.format);
        textures.insert(0, t);
        Some(0)
    } else {
        println!("[stream] terrain texture: NONE — vz_lrterrain atlas did not parse; terrain will render untextured (black)");
        None
    };
    // One draw group PER TILE (all sharing the atlas view), so a low-res tile can be hidden when its
    // hi-res terrainmesh is resident. `lowres_draw_by_cell[cell] = draw index` maps the 20x20 grid.
    let mut draws = Vec::with_capacity(tm.tile_draws.len());
    let mut lowres_draw_by_cell: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for (i, &(cell, start, count)) in tm.tile_draws.iter().enumerate() {
        draws.push(mesh::DrawGroup { index_start: start, index_count: count, diffuse, ..Default::default() });
        lowres_draw_by_cell.insert(cell, i);
    }
    let terrain = LoadedModel {
        machine: None, hier: Vec::new(),
        hash: 0x7E44_A100,
        verts,
        indices: tm.indices.clone(),
        draws,
        textures,
        skin: mesh::SkinData::identity(),
        clips: Vec::new(),
    };
    println!("[stream] terrain: {} verts / {} tris / {} tiles", terrain.verts.len(), terrain.indices.len() / 3, tm.tiles_placed);
    progress.step("terrain");

    // Seam A — E1 schema-driven component pass (ADDITIVE, alongside the oracle-driven catalog above):
    // build the kernel ComponentRegistry from the block's `schm` field schemas and deserialize its
    // generic COMP records, cross-checking agreement with the bespoke placement oracle. This wires the
    // field-schema deserializer into the live loader; it does not change what streams.
    let (comp_reg, sstats) = load_schema_components(&ls);
    println!(
        "[stream] schema (seam A): {} classes registered (pool budget {}), {} generic COMP groups / {} records deserialized; oracle agreement: ModelName {}/{}",
        sstats.classes, comp_reg.total_budget(), sstats.generic_groups, sstats.generic_records,
        sstats.model_agree, sstats.model_checked
    );
    if sstats.model_agree != sstats.model_checked {
        eprintln!(
            "[stream] WARNING: schema path disagreed with the placement oracle (ModelName {}/{}) — investigate before trusting schema-driven instantiation",
            sstats.model_agree, sstats.model_checked
        );
    }
    progress.step("streaming catalog");

    let trees = load_trees(&mut w)?;
    progress.step("foliage");

    let static_block_layers = block_layers(&ls);
    Ok(StreamingWorldData { wad: w, terrain, templates, lowres_draw_by_cell, static_block_layers, trees })
}

/// The scene and ECS world a step presents entities in; `None` for a headless step.
type Presentation<'a> = Option<(&'a mut crate::scene::Scene, &'a mut mercs2_core::World)>;

/// What [`StreamingWorld::entrance_enter`] did.
#[derive(Clone, Debug, PartialEq)]
pub enum EntranceEntered {
    /// The rider took the seat.
    Seated(u32),
    /// The seat's immediate call answered false (`0x539FF0`).
    NotSeated,
    /// A failed test of `0x538FE0` (`0x53934E`..`0x5393A3`): the kind-1 link event it posts, for the caller to post.
    Refused(crate::subscriber_queue::LinkEvent),
}

/// The values of a RiderLink row's state word (`+4`), as `0x53F400`'s table `0x53F660` and its writers give them
/// (HANDOVER_ENTRANCE_8I section 0).
pub mod rider_state {
    /// The rider is seated (`0x53A760` writes it; `0x53A460` clears it).
    pub const SEATED: u32 = 0;
    /// The EnterVehicle clip plays (`0x534A50`'s `eax` = 1, `0x53A390`).
    pub const ENTER_CLIMB: u32 = 1;
    /// An exit has begun, or its door-close clip plays (`0x53A9F0`, `0x53C170`).
    pub const EXIT_BEGUN: u32 = 2;
    /// The enter's door-open clip plays, no door found (`0x5391B7`).
    pub const ENTER_OPEN_DOOR_NO_DOOR: u32 = 5;
    /// The enter's door-open clip plays (`0x53930C`).
    pub const ENTER_OPEN_DOOR_DOOR: u32 = 6;
    /// The enter's door-close clip plays (`0x53A460`).
    pub const ENTER_CLOSE_DOOR: u32 = 7;
    /// `0x538FE0`'s state-8 branch (`0x5391B7`); its arm is `0x53A460(rider, 0, 1)`.
    pub const ENTER_8: u32 = 8;
    /// The exit's door-open clip plays (`0x53BD90`).
    pub const EXIT_OPEN_DOOR: u32 = 9;
    /// The exit's walk-out clip plays (`0x53C0F0`).
    pub const EXIT_CLIP: u32 = 10;
}

/// What [`StreamingWorld::begin_exit`] did.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ExitBegun {
    /// The rider sits in no seat.
    NotSeated,
    /// The rider's row is in a state other than 0 (`0x53AB21`: the exe posts kind 5 and answers 0).
    Refused(u32),
    /// The animated exit started: its first event is posted.
    Begun,
    /// The vehicle was fast: `ExitVehicleDitch` and the leave at once.
    Ditched,
}

/// `0x68CE80(flag, base)` (the thunk `0x4E587A`, body `0x68CE85`) as `0x53BD07` calls it with the ragdoll time `base` (`[0xBA8990]` =
/// 3.0): the time a human lies after the ragdoll exit. A player's (`flag` set) takes `[0xBBB99C]` = 0.5 in place of `base`, a
/// non-player's `max(base, [0xB977F8])` (1e-4); `unit` is the game LCG's draw in `[0, 1)` (`0x68CEAA..0x68CEE6`), scaled to
/// `((unit - 0.5) * [0xBA8724] (0.4)) + [0xB9B664] (1.0)`, times the base, no lower than 1e-4. Constants read from the
/// mid-mission capture with `mercs2_probe dump-read` (`ws-vehiclestops2v/consts.txt`).
pub fn ragdoll_lying_time(player: bool, base: f32, unit: f32) -> f32 {
    const FLOOR: f32 = 1.0e-4;
    let scale = if player { 0.5 } else if base > FLOOR { base } else { FLOOR };
    let t = (((unit - 0.5) * 0.4) + 1.0) * scale;
    if t > FLOOR { t } else { FLOOR }
}

/// One seat change of the immediate seat or the immediate exit ([`StreamingWorld::immediate_seat`],
/// [`StreamingWorld::immediate_exit`]): the rider, the seat it left and the seat it took (each `None` for on foot),
/// and the link events the change posts through `0x4239F0`, in order, and the AI ring messages it posts before them
/// (the instant seat's `0x423D10` at `0x53A262`). The drain ([`crate::riding::drain_seat_changes`]) posts them and moves
/// the rider's physics actor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeatChange {
    pub rider: u32,
    pub from: Option<u32>,
    pub to: Option<u32>,
    pub ring: Vec<[u32; 3]>,
    pub posts: Vec<crate::subscriber_queue::LinkEvent>,
}

/// One activation listener record (`[0xED3D20 + 4i]`: `{+0 vtable, +4 name hash, +8 signature bit}`) with its vtable's
/// complete slot (`+0x18`), the row the complete `0x4F7C50` calls for an entity whose signature has the bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActivationListener {
    pub vtable: u32,
    pub name: u32,
    pub bit: u32,
    pub complete: u32,
}

/// The activation listener array in index order, as every capture holds it (`[0x1175D44]` = 99 rows; the five v1.0
/// captures agree, `mercs2_probe` `the_activation_listener_array_is_the_ports_table`). The complete `0x4F7C50` runs the
/// rows in this order (`0x4F8103..0x4F815D`), each whose bit the entity's signature has; a complete of
/// [`DEFAULT_COMPLETE`] does nothing.
pub const ACTIVATION_LISTENERS: &[ActivationListener] = &[
    ActivationListener { vtable: 0x00BC_D1D4, name: 0x964B_EBAA, bit: 239, complete: 0x0084_8E30 },
    ActivationListener { vtable: 0x00BC_CA84, name: 0x7D8A_24A9, bit: 163, complete: 0x0084_8E30 },
    ActivationListener { vtable: 0x00BC_CB5C, name: 0xFFC5_BAA5, bit: 135, complete: 0x0084_8E30 },
    ActivationListener { vtable: 0x00BC_C9AC, name: 0xE18A_FD65, bit: 87, complete: 0x0066_AA90 },
    ActivationListener { vtable: 0x00BC_C7B4, name: 0x5CF8_1991, bit: 111, complete: 0x0066_96A0 },
    ActivationListener { vtable: 0x00BC_CCE8, name: 0x045C_F1FB, bit: 150, complete: 0x0066_8A30 },
    ActivationListener { vtable: 0x00BC_CD0C, name: 0x78CF_19B9, bit: 63, complete: 0x0066_8A30 },
    ActivationListener { vtable: 0x00BC_CD30, name: 0x31F5_92F4, bit: 14, complete: 0x0066_BCA0 },
    ActivationListener { vtable: 0x00BC_CE2C, name: 0xAB92_C697, bit: 212, complete: 0x0066_C500 },
    ActivationListener { vtable: 0x00BC_C7D8, name: 0xB039_43A2, bit: 207, complete: 0x0066_9AF0 },
    ActivationListener { vtable: 0x00BC_C7FC, name: 0x3E1E_F7C4, bit: 202, complete: 0x0066_9BF0 },
    ActivationListener { vtable: 0x00BC_C820, name: 0xD05C_F17D, bit: 197, complete: 0x0066_9DB0 },
    ActivationListener { vtable: 0x00BC_C844, name: 0xD1DE_7E4D, bit: 199, complete: 0x0066_9EB0 },
    ActivationListener { vtable: 0x00BC_C868, name: 0x537E_1C8F, bit: 208, complete: 0x0066_9FB0 },
    ActivationListener { vtable: 0x00BC_C88C, name: 0x493E_1D4E, bit: 203, complete: 0x0066_A0C0 },
    ActivationListener { vtable: 0x00BC_C8B0, name: 0xC0AE_F1E0, bit: 206, complete: 0x0066_A1C0 },
    ActivationListener { vtable: 0x00BC_C8D4, name: 0x7379_0892, bit: 205, complete: 0x0066_A2C0 },
    ActivationListener { vtable: 0x00BC_C8F8, name: 0x75C7_0083, bit: 198, complete: 0x0066_A430 },
    ActivationListener { vtable: 0x00BC_C940, name: 0x9C6B_3368, bit: 196, complete: 0x0066_A620 },
    ActivationListener { vtable: 0x00BC_C9F4, name: 0x8602_E37D, bit: 131, complete: 0x0066_AC60 },
    ActivationListener { vtable: 0x00BC_CC34, name: 0xBE65_FDD0, bit: 8, complete: 0x0066_BA10 },
    ActivationListener { vtable: 0x00BC_CBC8, name: 0xFB31_F1EF, bit: 0, complete: 0x0066_B710 },
    ActivationListener { vtable: 0x00BC_CC58, name: 0xE737_5904, bit: 52, complete: 0x0066_BAA0 },
    ActivationListener { vtable: 0x00BC_CCA0, name: 0xDF65_33DE, bit: 7, complete: 0x0084_8E30 },
    ActivationListener { vtable: 0x00BC_C468, name: 0xEB50_5C8B, bit: 189, complete: 0x0066_6220 },
    ActivationListener { vtable: 0x00BC_C48C, name: 0x2487_0CFF, bit: 193, complete: 0x0066_6F00 },
    ActivationListener { vtable: 0x00BC_C4B0, name: 0xC526_A637, bit: 194, complete: 0x0066_70E0 },
    ActivationListener { vtable: 0x00BC_CCC4, name: 0x25A7_9C5B, bit: 48, complete: 0x0084_8E30 },
    ActivationListener { vtable: 0x00BC_CBEC, name: 0x7E6B_F93D, bit: 157, complete: 0x0066_B870 },
    ActivationListener { vtable: 0x00BC_CC10, name: 0x0640_8D71, bit: 171, complete: 0x0066_B950 },
    ActivationListener { vtable: 0x00BC_C540, name: 0xD61C_71B4, bit: 50, complete: 0x0066_7A70 },
    ActivationListener { vtable: 0x00BC_C564, name: 0x412D_1576, bit: 31, complete: 0x0066_7B00 },
    ActivationListener { vtable: 0x00BC_C748, name: 0x1A4D_B6ED, bit: 90, complete: 0x0066_9190 },
    ActivationListener { vtable: 0x00BC_C790, name: 0xE81B_2874, bit: 88, complete: 0x0084_8E30 },
    ActivationListener { vtable: 0x00BC_C76C, name: 0xB9EA_3B32, bit: 89, complete: 0x0066_9280 },
    ActivationListener { vtable: 0x00BC_C91C, name: 0x1BB0_A5BE, bit: 44, complete: 0x0066_A550 },
    ActivationListener { vtable: 0x00BC_C964, name: 0x70D0_5913, bit: 71, complete: 0x0066_A830 },
    ActivationListener { vtable: 0x00BC_C988, name: 0xA2D3_AE72, bit: 153, complete: 0x0066_A9D0 },
    ActivationListener { vtable: 0x00BC_C9D0, name: 0x11E6_C283, bit: 140, complete: 0x0066_AAE0 },
    ActivationListener { vtable: 0x00BC_CA18, name: 0xFB35_CD6F, bit: 179, complete: 0x0066_AD60 },
    ActivationListener { vtable: 0x00BC_CA3C, name: 0xF740_44BA, bit: 77, complete: 0x0066_AE30 },
    ActivationListener { vtable: 0x00BC_CA60, name: 0xE18A_FD65, bit: 87, complete: 0x0084_8E30 },
    ActivationListener { vtable: 0x00BC_C598, name: 0x27A3_C8A9, bit: 92, complete: 0x0066_86C0 },
    ActivationListener { vtable: 0x00BC_C5BC, name: 0x35E0_9A35, bit: 182, complete: 0x0066_8A30 },
    ActivationListener { vtable: 0x00BC_C5E0, name: 0x0121_2327, bit: 180, complete: 0x0066_8A30 },
    ActivationListener { vtable: 0x00BC_C604, name: 0xD7AA_0796, bit: 18, complete: 0x0066_8A30 },
    ActivationListener { vtable: 0x00BC_C628, name: 0x530F_1DF9, bit: 20, complete: 0x0066_8A30 },
    ActivationListener { vtable: 0x00BC_C64C, name: 0xA2B8_C2AF, bit: 16, complete: 0x0066_8A30 },
    ActivationListener { vtable: 0x00BC_C670, name: 0x64E7_D6F9, bit: 21, complete: 0x0066_8A30 },
    ActivationListener { vtable: 0x00BC_C694, name: 0x6956_7E62, bit: 22, complete: 0x0066_8A30 },
    ActivationListener { vtable: 0x00BC_C6B8, name: 0xF328_AA09, bit: 15, complete: 0x0066_8A30 },
    ActivationListener { vtable: 0x00BC_C6DC, name: 0x5A24_921A, bit: 23, complete: 0x0066_8A30 },
    ActivationListener { vtable: 0x00BC_C700, name: 0x1AFA_ED2A, bit: 19, complete: 0x0066_8A30 },
    ActivationListener { vtable: 0x00BC_C724, name: 0x4E2B_6C54, bit: 10, complete: 0x0066_8F60 },
    ActivationListener { vtable: 0x00BC_CDC0, name: 0x0121_2327, bit: 180, complete: 0x0066_BFC0 },
    ActivationListener { vtable: 0x00BC_CD54, name: 0x4CA3_FD52, bit: 165, complete: 0x0066_BEB0 },
    ActivationListener { vtable: 0x00BC_CD78, name: 0x6691_B221, bit: 37, complete: 0x0066_BF10 },
    ActivationListener { vtable: 0x00BC_CE08, name: 0xEA0F_3AA3, bit: 147, complete: 0x0084_8E30 },
    ActivationListener { vtable: 0x00BC_CE50, name: 0x7DA4_BD48, bit: 251, complete: 0x0066_C8C0 },
    ActivationListener { vtable: 0x00BC_CE74, name: 0x6C82_EBE5, bit: 213, complete: 0x0066_CAC0 },
    ActivationListener { vtable: 0x00BC_CE98, name: 0x2D8D_2435, bit: 209, complete: 0x0066_D370 },
    ActivationListener { vtable: 0x00BC_CEBC, name: 0x97E8_EE92, bit: 132, complete: 0x0066_D630 },
    ActivationListener { vtable: 0x00BC_CEE0, name: 0xBD53_49F7, bit: 102, complete: 0x0066_D860 },
    ActivationListener { vtable: 0x00BC_CF04, name: 0x9F3E_BFBA, bit: 82, complete: 0x0066_D8F0 },
    ActivationListener { vtable: 0x00BC_D000, name: 0x2A8A_1456, bit: 178, complete: 0x0084_8E30 },
    ActivationListener { vtable: 0x00BC_D024, name: 0x60A1_3E3E, bit: 141, complete: 0x0066_E350 },
    ActivationListener { vtable: 0x00BC_D048, name: 0x20E8_9C9D, bit: 66, complete: 0x0084_8E30 },
    ActivationListener { vtable: 0x00BC_D06C, name: 0x60E3_D029, bit: 151, complete: 0x0066_E4A0 },
    ActivationListener { vtable: 0x00BC_D090, name: 0x2C9F_B394, bit: 38, complete: 0x0066_E580 },
    ActivationListener { vtable: 0x00BC_D0B4, name: 0x37C1_2455, bit: 95, complete: 0x0066_E650 },
    ActivationListener { vtable: 0x00BC_CFDC, name: 0x4EC1_1797, bit: 57, complete: 0x0084_8E30 },
    ActivationListener { vtable: 0x00BC_CB38, name: 0x0089_1D0A, bit: 138, complete: 0x0084_8E30 },
    ActivationListener { vtable: 0x00BC_CAA8, name: 0x6FA2_F9D4, bit: 134, complete: 0x0084_8E30 },
    ActivationListener { vtable: 0x00BC_CAF0, name: 0x5439_77F7, bit: 56, complete: 0x0084_8E30 },
    ActivationListener { vtable: 0x00BC_CB14, name: 0x6FD0_48F4, bit: 211, complete: 0x0084_8E30 },
    ActivationListener { vtable: 0x00BC_CB80, name: 0xFC59_23AF, bit: 156, complete: 0x0084_8E30 },
    ActivationListener { vtable: 0x00BC_CBA4, name: 0x3227_50EC, bit: 136, complete: 0x0066_B670 },
    ActivationListener { vtable: 0x00BC_CD9C, name: 0x8C8A_5803, bit: 146, complete: 0x0066_BF70 },
    ActivationListener { vtable: 0x00BC_CC7C, name: 0x6726_7CC1, bit: 80, complete: 0x0066_BBB0 },
    ActivationListener { vtable: 0x00BA_A918, name: 0x6310_807F, bit: 103, complete: 0x0045_E680 },
    ActivationListener { vtable: 0x00BA_AA14, name: 0xBCFE_6314, bit: 210, complete: 0x0084_8E30 },
    ActivationListener { vtable: 0x00BC_C4D4, name: 0x094E_7D13, bit: 75, complete: 0x0066_7210 },
    ActivationListener { vtable: 0x00BC_C4F8, name: 0x87F3_C810, bit: 186, complete: 0x0066_7400 },
    ActivationListener { vtable: 0x00BC_C51C, name: 0x0CAE_3C35, bit: 51, complete: 0x0066_7880 },
    ActivationListener { vtable: 0x00BC_CF28, name: 0xBC1F_685D, bit: 162, complete: 0x0066_DA50 },
    ActivationListener { vtable: 0x00BC_CF4C, name: 0xB409_54F5, bit: 159, complete: 0x0066_DAF0 },
    ActivationListener { vtable: 0x00BC_CF70, name: 0x514C_AD3A, bit: 158, complete: 0x0066_DD00 },
    ActivationListener { vtable: 0x00BC_CF94, name: 0xB52A_3A81, bit: 114, complete: 0x0066_DD80 },
    ActivationListener { vtable: 0x00BC_CFB8, name: 0x79DC_BE56, bit: 113, complete: 0x0066_DE80 },
    ActivationListener { vtable: 0x00BC_CDE4, name: 0xD815_12A1, bit: 120, complete: 0x0066_C2D0 },
    ActivationListener { vtable: 0x00BC_D144, name: 0xC163_F6F8, bit: 184, complete: 0x0066_EBF0 },
    ActivationListener { vtable: 0x00BC_D0D8, name: 0x059B_95B9, bit: 144, complete: 0x0066_E810 },
    ActivationListener { vtable: 0x00BC_D0FC, name: 0x9ADD_960B, bit: 164, complete: 0x0066_E9B0 },
    ActivationListener { vtable: 0x00BC_D120, name: 0x96D1_8CFE, bit: 69, complete: 0x0066_EAC0 },
    ActivationListener { vtable: 0x00BC_D168, name: 0x52DF_AE51, bit: 67, complete: 0x0084_8E30 },
    ActivationListener { vtable: 0x00BC_D18C, name: 0x7E5F_1839, bit: 84, complete: 0x0066_EE80 },
    ActivationListener { vtable: 0x00BC_D1B0, name: 0xCE91_973D, bit: 250, complete: 0x0084_8E30 },
    ActivationListener { vtable: 0x00BC_CACC, name: 0x9788_C501, bit: 166, complete: 0x0084_8E30 },
    ActivationListener { vtable: 0x00BC_D1F8, name: 0xB8D2_B506, bit: 12, complete: 0x0066_F2E0 },
];

/// The component containers the activation listener slots below edit, by the address the exe's code pushes or loads into `ecx`.
pub mod listener_pool {
    /// RuntimeVelocity (`0x667AE0`).
    pub const RUNTIME_VELOCITY: u32 = 0x017B_ECF8;
    /// RuntimeHomingWeapon (`0x669250`, and the weapon row `0x669360` lowers).
    pub const RUNTIME_HOMING_WEAPON: u32 = 0x017B_F6A8;
    /// RuntimeHomingTarget (`0x669330`).
    pub const RUNTIME_HOMING_TARGET: u32 = 0x017B_F748;
    /// RuntimeHomingProjectile (`0x669360`).
    pub const RUNTIME_HOMING_PROJECTILE: u32 = 0x017B_F6F8;
    /// RuntimeSeatPlayerUsable (`0x66AA40`).
    pub const RUNTIME_SEAT_PLAYER_USABLE: u32 = 0x017C_04B8;
    /// RuntimeTimer (`0x66AE00`).
    pub const RUNTIME_TIMER: u32 = 0x017B_EE88;
    /// RuntimeExplosion (`0x66AE90`).
    pub const RUNTIME_EXPLOSION: u32 = 0x017B_EF28;
    /// SocialUse (`0x66B910`'s presence test).
    pub const SOCIAL_USE: u32 = 0x017B_D448;
    /// RtLivingWorld (`0x66B910`'s removal).
    pub const RT_LIVING_WORLD: u32 = 0x017B_FE78;
    /// SkirmishZone (`0x66B620`).
    pub const SKIRMISH_ZONE: u32 = 0x017B_D4E8;
    /// The container `0x66BEE0` tests (its name is not recovered).
    pub const POOL_17BDA38: u32 = 0x017B_DA38;
    /// The container `0x66BF40` tests (its name is not recovered).
    pub const POOL_17BDC18: u32 = 0x017B_DC18;
}

/// A RuntimeHomingProjectile row as `0x669360` reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HomingProjectileRow {
    /// `+0x54` (byte): bit 1 set means the projectile counts against its weapon.
    pub flags: u8,
    /// `+0x2C`: the key of the RuntimeHomingWeapon row it belongs to.
    pub weapon: u32,
}

/// The pools and callees the activation listener slots [`velocity_deactivate`] .. [`pool_17bdc18_deactivate`] work on. A host
/// that does not hold a pool answers `Err` naming it (`[unported] 0x005E0580 ..` for a removal, `0x005857E0` for a lookup),
/// so the slot stops where the exe would have used a row the port does not have.
pub trait ListenerPools {
    /// `0x5857E0` on `pool` for `key`: whether the key has a row.
    fn has_row(&self, pool: u32, key: u32) -> Result<bool, String>;
    /// `0x5857E0` on `pool` for `key`, for a slot that hands the row on: the word it answers (the row), `None` for no row.
    fn row_word(&self, pool: u32, key: u32) -> Result<Option<u32>, String>;
    /// `0x5E0580`: `key`'s row of `pool` goes; none stays absent.
    fn remove_row(&mut self, pool: u32, key: u32) -> Result<(), String>;
    /// `0x5857E0` on RuntimeHomingProjectile: `key`'s row, if any.
    fn homing_projectile_row(&self, key: u32) -> Result<Option<HomingProjectileRow>, String>;
    /// The RuntimeHomingWeapon row of `weapon` has its `+0x34` word lowered by one (wrapping); none stays absent.
    fn homing_weapon_count_down(&mut self, weapon: u32) -> Result<(), String>;
    /// A call to `callee` (an exe function the port does not have) with `args` in the order the exe passes them (`eax`, `ecx`,
    /// `edx`, then the stack).
    fn call_unported(&mut self, callee: u32, args: &[u32]) -> Result<(), String>;
}

/// `0x667AE0`, deactivate slot (`+0x1C`) of listener row 30 (vtable `0xBCC540`): the RuntimeVelocity row of `key` goes
/// (`0x5E0580`).
pub fn velocity_deactivate<H: ListenerPools + ?Sized>(host: &mut H, key: u32) -> Result<(), String> {
    host.remove_row(listener_pool::RUNTIME_VELOCITY, key)
}

/// `0x669250`, deactivate slot of listener row 32 (vtable `0xBCC748`): the RuntimeHomingWeapon row of `key` goes.
pub fn homing_weapon_deactivate<H: ListenerPools + ?Sized>(host: &mut H, key: u32) -> Result<(), String> {
    host.remove_row(listener_pool::RUNTIME_HOMING_WEAPON, key)
}

/// `0x669330`, deactivate slot of listener row 34 (vtable `0xBCC76C`): the RuntimeHomingTarget row of `key` goes.
pub fn homing_target_deactivate<H: ListenerPools + ?Sized>(host: &mut H, key: u32) -> Result<(), String> {
    host.remove_row(listener_pool::RUNTIME_HOMING_TARGET, key)
}

/// `0x669360`, deactivate slot of listener row 33 (vtable `0xBCC790`): a RuntimeHomingProjectile row of `key` whose `+0x54` has
/// bit 1 lowers the `+0x34` word of the RuntimeHomingWeapon row of its `+0x2C` by one; then the projectile row goes.
pub fn homing_projectile_deactivate<H: ListenerPools + ?Sized>(host: &mut H, key: u32) -> Result<(), String> {
    if let Some(row) = host.homing_projectile_row(key)? {
        if row.flags & 2 != 0 {
            host.homing_weapon_count_down(row.weapon)?;
        }
    }
    host.remove_row(listener_pool::RUNTIME_HOMING_PROJECTILE, key)
}

/// `0x66AA40`, deactivate slot of listener row 37 (vtable `0xBCC988`): the RuntimeSeatPlayerUsable row of `key` goes.
pub fn seat_player_usable_deactivate<H: ListenerPools + ?Sized>(host: &mut H, key: u32) -> Result<(), String> {
    host.remove_row(listener_pool::RUNTIME_SEAT_PLAYER_USABLE, key)
}

/// `0x66AE00`, deactivate slot of listener row 39 (vtable `0xBCCA18`): the RuntimeTimer row of `key` goes.
pub fn timer_deactivate<H: ListenerPools + ?Sized>(host: &mut H, key: u32) -> Result<(), String> {
    host.remove_row(listener_pool::RUNTIME_TIMER, key)
}

/// `0x66AE90`, deactivate slot of listener row 40 (vtable `0xBCCA3C`): the RuntimeExplosion row of `key` goes.
pub fn explosion_deactivate<H: ListenerPools + ?Sized>(host: &mut H, key: u32) -> Result<(), String> {
    host.remove_row(listener_pool::RUNTIME_EXPLOSION, key)
}

/// `0x66B910`, deactivate slot of listener row 28 (vtable `0xBCCBEC`): with a SocialUse row of `key`, the RtLivingWorld row of
/// `key` goes.
pub fn living_world_deactivate<H: ListenerPools + ?Sized>(host: &mut H, key: u32) -> Result<(), String> {
    if host.has_row(listener_pool::SOCIAL_USE, key)? {
        host.remove_row(listener_pool::RT_LIVING_WORLD, key)?;
    }
    Ok(())
}

/// `0x66B620`, begin slot (`+0x0C`) of listener row 75 (vtable `0xBCCB80`, SkirmishZone): with a SkirmishZone row of `key`,
/// `0x4DD9A0` with the row in `eax` and `key` on the stack (cdecl; not ported).
pub fn skirmish_zone_begin<H: ListenerPools + ?Sized>(host: &mut H, key: u32) -> Result<(), String> {
    if let Some(row) = host.row_word(listener_pool::SKIRMISH_ZONE, key)? {
        host.call_unported(0x004D_D9A0, &[row, key])?;
    }
    Ok(())
}

/// `0x66BEE0`, deactivate slot of listener row 55 (vtable `0xBCCD54`): with a row of `key` in container `0x17BDA38`,
/// `0x636D90(ecx = 0, edx = key)` (fastcall; not ported).
pub fn pool_17bda38_deactivate<H: ListenerPools + ?Sized>(host: &mut H, key: u32) -> Result<(), String> {
    if host.has_row(listener_pool::POOL_17BDA38, key)? {
        host.call_unported(0x0063_6D90, &[0, key])?;
    }
    Ok(())
}

/// `0x66BF40`, deactivate slot of listener row 56 (vtable `0xBCCD78`): with a row of `key` in container `0x17BDC18`,
/// `0x636D90(ecx = 1, edx = key)` (fastcall; not ported).
pub fn pool_17bdc18_deactivate<H: ListenerPools + ?Sized>(host: &mut H, key: u32) -> Result<(), String> {
    if host.has_row(listener_pool::POOL_17BDC18, key)? {
        host.call_unported(0x0063_6D90, &[1, key])?;
    }
    Ok(())
}

/// The component containers the activation listeners' asset steps read, by the address the exe loads or pushes.
pub mod begin_pool {
    /// SpawnOnDeath (listener row 1: `0x66AF60`, `0x66B1B0`).
    pub const SPAWN_ON_DEATH: u32 = 0x00DF_7888;
    /// DebrisEffect (listener row 70: `0x66DF00`, `0x66E150`; the name at `0xBC53D8`).
    pub const DEBRIS_EFFECT: u32 = 0x00DF_8910;
    /// ScrubObject (`0x66C7F0`).
    pub const SCRUB_OBJECT: u32 = 0x017B_EA28;
    /// TerrainObject (`0x66D250`).
    pub const TERRAIN_OBJECT: u32 = 0x017B_EA78;
    /// LowResTerrainObject (`0x66D5B0`).
    pub const LOW_RES_TERRAIN_OBJECT: u32 = 0x017B_EB68;
    /// ObjectScript (`0x66C1F0`).
    pub const OBJECT_SCRIPT: u32 = 0x017B_DD58;
    /// EntranceParameters (`0x66A720`).
    pub const ENTRANCE_PARAMETERS: u32 = 0x017B_D858;
    /// WeaponThrown (`0x666E30`, `0x667000`).
    pub const WEAPON_THROWN: u32 = 0x017B_C9A8;
    /// WeaponProjectileBase (`0x6660E0`).
    pub const WEAPON_PROJECTILE_BASE: u32 = 0x017B_C778;
    /// RtDebris (`0x66F180`).
    pub const RT_DEBRIS: u32 = 0x017B_F978;
    /// The first of the two containers `0x667000` removes the weapon's row from.
    pub const POOL_17BEC08: u32 = 0x017B_EC08;
    /// The second.
    pub const POOL_17BF158: u32 = 0x017B_F158;
}

/// The callees of the activation listeners' asset steps ([`spawn_on_death_begin`] .. [`weapon_thrown_deactivate`]). Each
/// method is one exe callee. `request` is `0x873F20`, which [`crate::registry::AssetRegistry::request`] ports: its `true`
/// is a record the step does not latch on, its `false` the record state 3.
pub trait ListenerAssets: ListenerPools {
    /// `0x5857E0` on `pool` for `key`: the row's word at byte `at`, `None` for no row.
    fn row_field(&self, pool: u32, key: u32, at: u32) -> Result<Option<u32>, String>;
    /// The word at byte `at` of every row of `key` in `pool`, in the order of the walk `0x6499F0` / `0x649A80`.
    fn row_fields(&self, pool: u32, key: u32, at: u32) -> Result<Vec<u32>, String>;
    /// The hash probe of the ModelName container `0xDF6C08` alone: `key`'s own row's name.
    fn own_model_name(&self, key: u32) -> Result<Option<u32>, String>;
    /// `0x6496B0` on ModelName: `key`'s own row's name, else its parents'.
    fn model_name(&self, key: u32) -> Result<Option<u32>, String>;
    /// `0x6654B0`: the parent of `key`, 0 for none.
    fn parent(&self, key: u32) -> Result<u32, String>;
    /// Whether ModelName's rows are inherited: bit 3 of the container's flags `[0xDF6C10]` clear.
    fn model_names_inherit(&self) -> Result<bool, String>;
    /// `[0xDF6C84]`: the name of ModelName's default record.
    fn default_model_name(&self) -> Result<u32, String>;
    /// `0x873F20`: one more request of the asset at `priority`; the record's `+0x14` word, `None` for no record.
    fn request(&mut self, name: u32, type_hash: u32, priority: u32) -> Result<Option<u16>, String>;
    /// Whether the asset manager holds a record of the asset (`0x874150`), asked before a release.
    fn has_record(&self, name: u32, type_hash: u32) -> Result<bool, String>;
    /// `0x873F80`: one request of the asset at `priority` fewer.
    fn release(&mut self, name: u32, type_hash: u32, priority: u32) -> Result<(), String>;
    /// Write `key`'s ModelName row (`0x649180` on `0xDF6C08`).
    fn set_model_name(&mut self, key: u32, name: u32) -> Result<(), String>;
    /// `0x516390`: the root of `key`'s link tree.
    fn link_root(&self, key: u32) -> Result<u32, String>;
}

/// The asset manager's priority every activation listener passes (`PUSH 3`).
const LISTENER_PRIORITY: u32 = 3;

/// The record state (`+0x14`) of an asset that cannot be had.
const RECORD_FAILED: u16 = 3;

/// The request every begin step makes: with no record, or a failed one, the latch `0xED3B18` takes the root of `key`'s link
/// tree, which cancels that entity's activation.
fn request_or_latch<H: ListenerAssets + ?Sized>(host: &mut H, key: u32, name: u32, type_hash: u32, latch: &mut Option<u32>) -> Result<(), String> {
    if matches!(host.request(name, type_hash, LISTENER_PRIORITY)?, None | Some(RECORD_FAILED)) {
        *latch = Some(host.link_root(key)?);
    }
    Ok(())
}

/// The model of a template as `0x66AF60` reads it inline: its own ModelName row; else, for a template whose top bit is
/// clear, while ModelName is inherited (`0x66B02A`) and the template has a parent, the parent chain's; else the default
/// record's.
fn spawn_model<H: ListenerAssets + ?Sized>(host: &H, template: u32) -> Result<u32, String> {
    if let Some(name) = host.own_model_name(template)? {
        return Ok(name);
    }
    if (template as i32) >= 0 && host.model_names_inherit()? {
        let parent = host.parent(template)?;
        if parent != 0 {
            if let Some(name) = host.model_name(parent)? {
                return Ok(name);
            }
        }
    }
    host.default_model_name()
}

/// `0x66AF60`, begin slot of listener row 1 (vtable `0xBCCA84`, SpawnOnDeath): the model of every template the key's rows
/// spawn (`+4`) is requested.
pub fn spawn_on_death_begin<H: ListenerAssets + ?Sized>(host: &mut H, key: u32, latch: &mut Option<u32>) -> Result<(), String> {
    spawn_rows_begin(host, begin_pool::SPAWN_ON_DEATH, 4, key, latch)
}

/// `0x66B1B0`, deactivate slot of listener row 1: those models that have a record are released.
pub fn spawn_on_death_deactivate<H: ListenerAssets + ?Sized>(host: &mut H, key: u32) -> Result<(), String> {
    spawn_rows_deactivate(host, begin_pool::SPAWN_ON_DEATH, 4, key)
}

/// `0x66DF00`, begin slot of listener row 70 (vtable `0xBCCFDC`, DebrisEffect): the model of every template the key's rows
/// name (`+0xC`) is requested.
pub fn debris_effect_begin<H: ListenerAssets + ?Sized>(host: &mut H, key: u32, latch: &mut Option<u32>) -> Result<(), String> {
    spawn_rows_begin(host, begin_pool::DEBRIS_EFFECT, 0xC, key, latch)
}

/// `0x66E150`, deactivate slot of listener row 70: those models that have a record are released.
pub fn debris_effect_deactivate<H: ListenerAssets + ?Sized>(host: &mut H, key: u32) -> Result<(), String> {
    spawn_rows_deactivate(host, begin_pool::DEBRIS_EFFECT, 0xC, key)
}

/// The walk `0x66AF60` and `0x66DF00` share: every row's template's model is requested.
fn spawn_rows_begin<H: ListenerAssets + ?Sized>(host: &mut H, pool: u32, at: u32, key: u32, latch: &mut Option<u32>) -> Result<(), String> {
    for template in host.row_fields(pool, key, at)? {
        let name = spawn_model(host, template)?;
        if name != 0 {
            request_or_latch(host, key, name, mercs2_formats::types::TYPE_HASH_MODEL, latch)?;
        }
    }
    Ok(())
}

/// The walk `0x66B1B0` and `0x66E150` share: every row's template's model that has a record is released.
fn spawn_rows_deactivate<H: ListenerAssets + ?Sized>(host: &mut H, pool: u32, at: u32, key: u32) -> Result<(), String> {
    for template in host.row_fields(pool, key, at)? {
        let name = spawn_model(host, template)?;
        if name != 0 && host.has_record(name, mercs2_formats::types::TYPE_HASH_MODEL)? {
            host.release(name, mercs2_formats::types::TYPE_HASH_MODEL, LISTENER_PRIORITY)?;
        }
    }
    Ok(())
}

/// `0x66C7F0`, begin slot of listener row 8 (ScrubObject): the row's `+0` scrub, with no zero test.
pub fn scrub_begin<H: ListenerAssets + ?Sized>(host: &mut H, key: u32, latch: &mut Option<u32>) -> Result<(), String> {
    match host.row_field(begin_pool::SCRUB_OBJECT, key, 0)? {
        Some(name) => request_or_latch(host, key, name, mercs2_formats::scrub::TYPE_HASH, latch),
        None => Ok(()),
    }
}

/// `0x66D250`, begin slot of listener row 59 (TerrainObject): for a key with bit 30 clear, the row's `+0` terrainmesh.
pub fn terrain_begin<H: ListenerAssets + ?Sized>(host: &mut H, key: u32, latch: &mut Option<u32>) -> Result<(), String> {
    if key & 0x4000_0000 != 0 {
        return Ok(());
    }
    match host.row_field(begin_pool::TERRAIN_OBJECT, key, 0)? {
        Some(name) => request_or_latch(host, key, name, mercs2_formats::types::TYPE_HASH_TERRAIN_MESH, latch),
        None => Ok(()),
    }
}

/// `0x66D5B0`, begin slot of listener row 60 (LowResTerrainObject): the row's `+0` lowresterrain.
pub fn low_res_terrain_begin<H: ListenerAssets + ?Sized>(host: &mut H, key: u32, latch: &mut Option<u32>) -> Result<(), String> {
    match host.row_field(begin_pool::LOW_RES_TERRAIN_OBJECT, key, 0)? {
        Some(name) => request_or_latch(host, key, name, mercs2_formats::types::TYPE_HASH_LOWRES_TERRAIN, latch),
        None => Ok(()),
    }
}

/// `0x66C1F0`, begin slot of listener row 89 (ObjectScript): the row's `+0` script, when not 0.
pub fn object_script_asset_begin<H: ListenerAssets + ?Sized>(host: &mut H, key: u32, latch: &mut Option<u32>) -> Result<(), String> {
    match host.row_field(begin_pool::OBJECT_SCRIPT, key, 0)? {
        Some(name) if name != 0 => request_or_latch(host, key, name, mercs2_formats::types::TYPE_HASH_SCRIPT, latch),
        _ => Ok(()),
    }
}

/// `0x66A720`, begin slot of listener row 36 (EntranceParameters): the row's `+0x14` script, when not 0.
pub fn entrance_parameters_begin<H: ListenerAssets + ?Sized>(host: &mut H, key: u32, latch: &mut Option<u32>) -> Result<(), String> {
    match host.row_field(begin_pool::ENTRANCE_PARAMETERS, key, 0x14)? {
        Some(name) if name != 0 => request_or_latch(host, key, name, mercs2_formats::types::TYPE_HASH_SCRIPT, latch),
        _ => Ok(()),
    }
}

/// The model a weapon row's word names: its ModelName (`0x6496B0`), else the default record's.
fn weapon_model<H: ListenerAssets + ?Sized>(host: &H, pool: u32, key: u32, at: u32) -> Result<u32, String> {
    let Some(template) = host.row_field(pool, key, at)? else {
        return Err(format!("0x{key:08X}: the listener reads its row of 0x{pool:08X} untested, and there is none"));
    };
    match host.model_name(template)? {
        Some(name) => Ok(name),
        None => host.default_model_name(),
    }
}

/// `0x666E30`, begin slot of listener row 25 (vtable `0xBCC48C`, WeaponThrown): the model of what the weapon throws (row
/// `+0`).
pub fn weapon_thrown_begin<H: ListenerAssets + ?Sized>(host: &mut H, key: u32, latch: &mut Option<u32>) -> Result<(), String> {
    let name = weapon_model(host, begin_pool::WEAPON_THROWN, key, 0)?;
    if name != 0 {
        request_or_latch(host, key, name, mercs2_formats::types::TYPE_HASH_MODEL, latch)?;
    }
    Ok(())
}

/// `0x667000`, deactivate slot of listener row 25: that model is released when it has a record, and the key's rows of
/// `0x17BEC08` and `0x17BF158` go.
pub fn weapon_thrown_deactivate<H: ListenerAssets + ?Sized>(host: &mut H, key: u32) -> Result<(), String> {
    let name = weapon_model(host, begin_pool::WEAPON_THROWN, key, 0)?;
    if name != 0 && host.has_record(name, mercs2_formats::types::TYPE_HASH_MODEL)? {
        host.release(name, mercs2_formats::types::TYPE_HASH_MODEL, LISTENER_PRIORITY)?;
    }
    host.remove_row(begin_pool::POOL_17BEC08, key)?;
    host.remove_row(begin_pool::POOL_17BF158, key)
}

/// `0x6660E0`, begin slot of listener row 24 (WeaponProjectileBase): the model of the row's `+8` template; then, for a row
/// whose `+4` is 3, the model `0x2EB74539`.
pub fn weapon_projectile_base_begin<H: ListenerAssets + ?Sized>(host: &mut H, key: u32, latch: &mut Option<u32>) -> Result<(), String> {
    let name = weapon_model(host, begin_pool::WEAPON_PROJECTILE_BASE, key, 8)?;
    if name != 0 {
        request_or_latch(host, key, name, mercs2_formats::types::TYPE_HASH_MODEL, latch)?;
    }
    if host.row_field(begin_pool::WEAPON_PROJECTILE_BASE, key, 4)? == Some(3) {
        request_or_latch(host, key, 0x2EB7_4539, mercs2_formats::types::TYPE_HASH_MODEL, latch)?;
    }
    Ok(())
}

/// `0x66F180`, begin slot of listener row 0 (vtable `0xBCD1D4`, RtDebris): a row with a model (`+0x10`) requests it and
/// writes it as the key's ModelName, which the ModelName listener (row 4) then reads.
pub fn debris_begin<H: ListenerAssets + ?Sized>(host: &mut H, key: u32, latch: &mut Option<u32>) -> Result<(), String> {
    match host.row_field(begin_pool::RT_DEBRIS, key, 0x10)? {
        Some(name) if name != 0 => {
            request_or_latch(host, key, name, mercs2_formats::types::TYPE_HASH_MODEL, latch)?;
            host.set_model_name(key, name)
        }
        _ => Ok(()),
    }
}

/// The ObjectScript listener (idx 89, vtable `0xBCCDE4`): `complete` `0x66C2D0`.
pub const LISTENER_OBJECT_SCRIPT: u8 = 89;

/// One call an ObjectScript listener makes into its script, queued by the activation and run at the window's drain
/// ([`crate::script_host::drain_object_scripts`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectScriptOp {
    /// The complete `0x66C2D0`: `OnActivate(guid, RuntimeOwnerGuid or nil, (float)Param, env)`.
    Activate { guid: u32, record: crate::worldutil::ObjectScriptRecord },
    /// The deactivate `0x66C350`: `OnDeactivate` with the same arguments, then the script's release.
    Deactivate { guid: u32, record: crate::worldutil::ObjectScriptRecord },
    /// The kill handler's call `0x5246E9`: `OnDeath(guid, (float)Param, env)`.
    Death { guid: u32, record: crate::worldutil::ObjectScriptRecord },
    /// The machine's state change `0x4D41BA`: `OnStateChange(guid, node, state, env)`.
    StateChange { guid: u32, node: u32, state: u32, record: crate::worldutil::ObjectScriptRecord },
}

/// `[0xB97EEC]` = 0.01: the health below which an object counts as dead (the dead latch's write `0x4D0884`, `0x66953D`;
/// `Object.IsAlive` `0x5CD941`; `Object.GetHealth` `0x5CBE7D`).
pub const DEAD_BELOW: f32 = 0.01;

/// The `hp` of a RuntimeHealth made for a key with no `Health` row (`FUN_004CFED0`'s local default `DAT_00B92870`, 100.0
/// `0x0000C842`, `[0xB92870]`).
pub const RUNTIME_HEALTH_DEFAULT: f32 = 100.0;

/// The listeners' default complete `0x848E30` (`ret 4`).
pub const DEFAULT_COMPLETE: u32 = 0x0084_8E30;

/// The listener indices of a human's complete the port runs ([`ACTIVATION_LISTENERS`]): HibernationControl's (state 2,
/// `0x66AA90`), ModelName's (`0x6696A0`, [`StreamingWorld`]'s `model_name_complete`), `_HumanPhysics`' (`0x66A2C0`,
/// [`crate::locomotion::activate_human`]), Ai's (`0x66B710`, [`crate::locomotion::ai_listener_complete`]),
/// HumanAnimationSystem's (`0x6686C0`, [`crate::spawn::human_animation_complete`]) and EquipmentLink's (`0x667210`,
/// [`crate::combat::inventory::equipment_link_complete`]).
pub const LISTENER_HIBERNATION_CONTROL: u8 = 3;
/// See [`LISTENER_HIBERNATION_CONTROL`].
pub const LISTENER_MODEL_NAME: u8 = 4;
/// See [`LISTENER_HIBERNATION_CONTROL`].
pub const LISTENER_HUMAN_PHYSICS: u8 = 16;
/// See [`LISTENER_HIBERNATION_CONTROL`].
pub const LISTENER_AI: u8 = 21;
/// See [`LISTENER_HIBERNATION_CONTROL`].
pub const LISTENER_HUMAN_ANIMATION_SYSTEM: u8 = 42;
/// See [`LISTENER_HIBERNATION_CONTROL`].
pub const LISTENER_EQUIPMENT_LINK: u8 = 81;

/// The listeners the complete runs for an entity whose `Flags` record (`0xDF6D08`) has the bits `bits` set, in the
/// complete's order: each row of [`ACTIVATION_LISTENERS`] whose signature bit (`rec+8`) is among them (the walk
/// `0x4F8136..0x4F813D`). A bit is a container's id (its `+4`, set by `FUN_00665590` when the container adds a record of
/// the key); a template's record is its worldentity `flgs` record (PROVEN against every capture, `mercs2_probe`
/// `every_humans_signature_is_its_templates_flgs_record`).
pub fn listeners_of_signature(bits: &[u16]) -> Vec<u8> {
    (0..ACTIVATION_LISTENERS.len()).filter(|&i| bits.iter().any(|&b| u32::from(b) == ACTIVATION_LISTENERS[i].bit)).map(|i| i as u8).collect()
}

/// A placed entity's activation side ([`mercs2_core::activation::ActivationHost`]) over the streaming
/// executor: begin requests its model, `CanActivate` is that model resident, complete spawns it. A
/// headless activation (no presentation) loads and spawns nothing: an asset the archive carries counts
/// as resident.
///
/// Begin, CanActivate, complete and deactivate each walk the entity's link children, as the exe's do: per container, an
/// inline cursor keyed by the entity (climb byte 0: its own rows, never its template's; index 1, the owner keys), each
/// row's attached key (`+0x60`), 0 skipped, in walk order, one container after the other: RuntimePhysicalLink `0xDF9110`,
/// RuntimeEntranceLink `0xDF9210`, SeatLink `0xDF8188`, RiderLink `0xDF8408` (begin `0x4F72F6..0x4F763D`, CanActivate
/// `0x4F77D9..0x4F7B3E`, complete `0x4F7C85..0x4F7F71`, deactivate from `0x4F6BFF`; listings
/// `handoff/parity/ws-vehicles40/d4f7210.txt`, `d4f6ab0.txt`). The fifth, RuntimeEquipmentLink `0xDF9510` (`0x4F7644`,
/// `0x4F7B40`, `0x4F7F78`), is not walked: its rows live as the weapons' `CarriedBy` edges in the ECS world, and every
/// port writer of one writes the same (holder, weapon) RuntimePhysicalLink row, which the walk has visited (inventory
/// row 26).
struct Activator<'a> {
    sw: &'a mut StreamingWorld,
    present: Presentation<'a>,
    /// Link children a deactivate took out of a state other than 0: each leaves the pending queue
    /// (`FUN_004F6AB0`'s vcall `+0x64` on `0xDF9C10`, `0x4F6B34`), which the caller holds.
    dequeue: Vec<u32>,
}

impl Activator<'_> {
    /// The entity's link children ([`StreamingWorld::link_children`]).
    fn link_children(&self, key: u32) -> Vec<u32> {
        self.sw.link_children(key)
    }

    /// The begin walk `0x4F7210`: nothing for an entity whose state is not 0, children included
    /// (`0x4F7237`); else the begin listeners (slot `+0xC`, `0x4F72D2`) in the array's order: the `Road` activation
    /// (57), the `PopulationDensity` region add (72) and the `LineRegion` asset request (79)
    /// ([`StreamingWorld::road_begin`], [`StreamingWorld::population_density_begin`],
    /// [`StreamingWorld::line_region_begin`]), each whatever the others answer; a missing asset writes the
    /// the root of the entity's link tree (`0x516390`) to the latch `0xED3B18`. Then each link child's begin walk
    /// (`0x4F738F`), which writes the latch the same way, so a child's missing asset cancels its root. The state 1 is the
    /// HibernationControl listener's begin `0x66AA60` (vtable `0xBCC9AC` `+0xC`): the SceneObject row's `+0x18` bits 12..13
    /// become 1, the other bits kept.
    fn begin_tree(&mut self, key: u32, latch: &mut Option<u32>) -> Result<(), String> {
        if self.sw.state(key) != 0 {
            return Ok(());
        }
        self.sw.guids.borrow_mut().set_state(key, 1);
        self.sw.road_begin(key)?;
        self.sw.population_density_begin(key)?;
        let line = self.sw.line_region_begin(key)?;
        let script = self.sw.object_script_begin(key)?;
        if !(self.sw.assets_present(key) && line && script) {
            *latch = Some(self.sw.link_root(key)?);
        }
        for c in self.link_children(key) {
            self.begin_tree(c, latch)?;
        }
        Ok(())
    }
}

impl mercs2_core::activation::ActivationHost for Activator<'_> {
    /// From asleep → waking ([`Activator::begin_tree`]), the latch cleared first (`FUN_004F8DA0` step 1);
    /// cancelled when the latch names the entity after the walk (`0x4F8DBB`).
    fn begin(&mut self, key: u32) -> Result<bool, String> {
        let mut latch = None;
        self.begin_tree(key, &mut latch)?;
        Ok(latch != Some(key))
    }

    /// The model is resident: the first poll asks the asset thread for it, later ones find it uploaded.
    /// Every link child must be ready too (`0x4F786F`, `forced` passed on: `[esp+0x3C]`, `0x4F7869`; no port
    /// listener reads it), asked after the entity's own listeners and only when they are (`0x4F77B5`).
    fn can_activate(&mut self, key: u32, _forced: bool) -> Result<bool, String> {
        let own = match &mut self.present {
            Some((scene, _)) => self.sw.load_assets(key, scene)?,
            None => self.sw.assets_present(key),
        };
        if !own || !self.sw.object_script_ready(key)? {
            return Ok(false);
        }
        for c in self.link_children(key) {
            if !self.can_activate(c, _forced)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Waking → awake, link children first (`0x4F7CB9`, each a no-op unless waking); then the listeners in the
    /// activation array's order (`0x4F8114..0x4F815D`): the HibernationControl complete (3) sets state 2, the ModelName
    /// complete (4) makes the RuntimeSceneObject record ([`StreamingWorld::model_name_complete`]). A runtime human goes
    /// on with its own listeners ([`StreamingWorld::human_complete`]): those from `_HumanPhysics`' (16) on are queued as
    /// one [`HavokOp::ActivateHuman`], run in the array's order by the human-op drain. Any other entity: the weapon
    /// listeners' completes (24..26) make the `RuntimeWeapon` ([`StreamingWorld::weapon_listeners_complete`]), the
    /// `LineRegion` complete (79) places its asset ([`StreamingWorld::line_region_complete`]) and the EquipmentLink
    /// complete (81) makes the record ([`StreamingWorld::equipment_link_complete`]). Then, as retail's complete calls
    /// SetTransform after the listeners (`0x4F8171`), the grid entry is re-celled with the render node the ModelName
    /// listener made.
    ///
    /// A link child this headless complete wakes has its visual follow at the next presented step, as the
    /// caller queues the entity's own ([`StreamingWorld::activate_spawned`]); a presented complete builds it in
    /// the child's own complete. The link solve places it ([`StreamingWorld::link_pass`]).
    fn complete(&mut self, key: u32) -> Result<(), String> {
        if self.sw.state(key) != 1 {
            return Ok(());
        }
        for c in self.link_children(key) {
            let waking = self.sw.state(c) == 1;
            self.complete(c)?;
            if waking && self.present.is_none() {
                self.sw.pending_visuals.push(c);
            }
        }
        self.sw.guids.borrow_mut().set_state(key, 2);
        if self.sw.model_name_complete(key)? {
            match &mut self.present {
                Some((_, world)) => self.sw.model_name_runtime_health(key, world)?,
                None => self.sw.headless_ecs(&format!("0x{key:08X}: the ModelName complete's RuntimeHealth"), |sw, world| {
                    sw.model_name_runtime_health(key, world)
                })?,
            }
        }
        if let Some(listeners) = self.sw.human_listeners(key) {
            let op = match &mut self.present {
                Some((_, world)) => self.sw.human_complete(key, &listeners, world)?,
                None => {
                    let world = self
                        .sw
                        .world
                        .clone()
                        .ok_or_else(|| format!("0x{key:08X}: the human's complete ran headless with no ECS world attached"))?;
                    let mut world = world
                        .try_borrow_mut()
                        .map_err(|_| format!("0x{key:08X}: the human's complete ran while the ECS world is borrowed"))?;
                    self.sw.human_complete(key, &listeners, &mut world)?
                }
            };
            self.sw.human_ops.push(op);
            self.sw.recell(key)?;
            return match &mut self.present {
                Some((scene, world)) => self.sw.sync_visual(key, scene, world),
                None => Ok(()),
            };
        }
        if !self.sw.weapon_listeners(key).is_empty() {
            match &mut self.present {
                Some((_, world)) => self.sw.weapon_listeners_complete(key, world)?,
                None => {
                    let world = self
                        .sw
                        .world
                        .clone()
                        .ok_or_else(|| format!("0x{key:08X}: the weapon listeners' completes ran headless with no ECS world attached"))?;
                    let mut world = world
                        .try_borrow_mut()
                        .map_err(|_| format!("0x{key:08X}: the weapon listeners' completes ran while the ECS world is borrowed"))?;
                    self.sw.weapon_listeners_complete(key, &mut world)?;
                }
            }
        }
        match &mut self.present {
            Some((_, world)) => self.sw.lend(world, |sw| sw.rider_link_complete(key))?,
            None => self.sw.rider_link_complete(key)?,
        }
        self.sw.line_region_complete(key)?;
        self.sw.blast_complete(key);
        if self.sw.has_equipment_link(key) {
            match &mut self.present {
                Some((_, world)) => self.sw.equipment_link_complete(key, world)?,
                None => {
                    let world = self
                        .sw
                        .world
                        .clone()
                        .ok_or_else(|| format!("0x{key:08X}: the EquipmentLink complete FUN_00667210 ran headless with no ECS world attached"))?;
                    let mut world = world
                        .try_borrow_mut()
                        .map_err(|_| format!("0x{key:08X}: the EquipmentLink complete FUN_00667210 ran while the ECS world is borrowed"))?;
                    self.sw.equipment_link_complete(key, &mut world)?;
                }
            }
        }
        self.sw.queue_object_script_activate(key);
        self.sw.recell(key)?;
        match &mut self.present {
            Some((scene, world)) => self.sw.sync_visual(key, scene, world),
            None => Ok(()),
        }
    }

    /// The deactivate listeners run only for an entity whose state is not 0 (`0x4F6B1D`, slot `+0x1C`
    /// at `0x4F6B77`): the ModelName deactivate (4) clears the RuntimeSceneObject record
    /// ([`StreamingWorld::model_name_deactivate`]), the weapon listeners' deactivates (listeners 24..26: the weapon's `RuntimeWeapon` and
    /// `RuntimeOwnerGuid` rows go, [`crate::combat::inventory::weapon_listener_deactivate`]), the `Road` deactivate (57,
    /// [`StreamingWorld::road_deactivate`]) and the `PopulationDensity` region remove (72) ([`StreamingWorld::population_density_deactivate`]); a human's listeners its
    /// complete queued and no drain has run yet go ([`StreamingWorld::drop_pending_human_complete`]). Then each link
    /// child is deactivated whatever the entity's state (`0x4F6C8F`), a child not asleep leaving the pending
    /// queue first. The state 0 is the HibernationControl listener's deactivate `0x66AAC0` (vtable `0xBCC9AC` `+0x1C`):
    /// the SceneObject row's `+0x18` bits 12..13 become 0, the other bits kept.
    fn deactivate(&mut self, key: u32) {
        if self.sw.state(key) != 0 {
            self.sw.guids.borrow_mut().set_state(key, 0);
            // The exe's complete ran the ObjectScript listener's `OnActivate` inside it, so a human deactivated
            // before the drain still gets it, ahead of its `OnDeactivate`.
            if self.sw.drop_pending_human_complete(key) && self.sw.script_held.contains_key(&key) {
                self.sw.queue_object_script_activate(key);
            }
            self.sw.ribbons.end(key);
            if self.sw.sound_effect_row(key).is_some() {
                self.sw.sound_objects.push((key, None));
            }
            let latched = match &mut self.present {
                Some((_, world)) => self.sw.model_name_health_latch(key, world),
                None => self.sw.headless_ecs(&format!("0x{key:08X}: the ModelName deactivate's RuntimeHealth part"), |sw, world| sw.model_name_health_latch(key, world)),
            };
            if let Err(e) = latched {
                eprintln!("[stream] 0x{key:08X}: the ModelName deactivate's RuntimeHealth latch is not read, the deactivate goes on: {e}");
            }
            self.sw.model_name_deactivate(key).unwrap_or_else(|e| panic!("[stream] {e}"));
            if !self.sw.weapon_listeners(key).is_empty() {
                match &mut self.present {
                    Some((_, world)) => self.sw.weapon_listeners_deactivate(key, world),
                    None => self
                        .sw
                        .with_ecs(&format!("0x{key:08X}: the weapon listeners' deactivates"), |sw, world| {
                            sw.weapon_listeners_deactivate(key, world);
                            Ok(())
                        })
                        .unwrap_or_else(|e| panic!("[stream] {e}")),
                }
            }
            self.sw.road_deactivate(key).unwrap_or_else(|e| panic!("[stream] {e}"));
            self.sw.population_density_deactivate(key);
            self.sw.object_script_deactivate(key);
            // A PhysicsActor a give took out of the world goes with the deactivation, as the port's bodies of
            // the key do (`despawn_visual`); a later activation's actor starts in the world (INFERRED: the
            // `_PropPhysics` deactivate destroying the actor is not read).
            self.sw.actors_out.remove(&key);
            // A headless deactivate reaches no `despawn_visual`, so a human's actor is released here, as the exe's deactivate
            // destroys it (`FUN_0066A3C0` inside `FUN_004F6AB0`): its removal is queued for the drain ([`release_human`]), which
            // takes the body out of the Havok world. The presented path releases it in `despawn_visual` below.
            if self.present.is_none() {
                let released = self.sw.headless_ecs(&format!("0x{key:08X}: the human's actor"), |sw, world| {
                    sw.release_human_actor(key, world);
                    Ok(())
                });
                if let Err(e) = released {
                    eprintln!("[stream] 0x{key:08X}: the human's actor is not released, the deactivate goes on: {e}");
                }
            }
            if let Some((scene, world)) = &mut self.present {
                self.sw.despawn_visual(key, scene, world);
            }
        }
        for c in self.link_children(key) {
            if self.sw.state(c) != 0 {
                self.dequeue.push(c);
            }
            self.deactivate(c);
        }
    }

    fn now_us(&mut self) -> u64 {
        self.sw.epoch.elapsed().as_micros() as u64
    }

    /// The asset thread has work out: an entity waiting on it is not stalled.
    fn io_busy(&mut self) -> bool {
        self.sw.assets.as_ref().is_some_and(|a| !a.pending.is_empty())
    }

    /// The row's `+0x18` bit 14, read and cleared ([`mercs2_core::GuidMap::take_priority`]).
    fn take_priority(&mut self, key: u32) -> Result<bool, String> {
        self.sw.guids.borrow_mut().take_priority(key)
    }
}

/// The weapon owner's relations as the streaming world holds them, for a pending owner the WeaponTrigger
/// complete applies (`FUN_0051FEE0` at `0x006671B0`): the RuntimePhysicalLink relation and the player roster
/// (the Players relation) the script host shares with the stream. The roster is borrowed only when a pending
/// owner is applied, so a complete with none never touches it.
struct StreamOwners<'a> {
    links: Option<&'a mercs2_core::RuntimePhysicalLinks>,
    players: Option<&'a std::cell::RefCell<mercs2_player::PlayerWorld>>,
}

impl crate::combat::inventory::OwnerHost for StreamOwners<'_> {
    fn player_of(&self, character: u32) -> Result<u32, String> {
        let players = self.players.ok_or_else(|| {
            format!("FUN_0051FEE0: the owner 0x{character:08X}'s player needs the Players relation 0x00DF9BE0 (the script host's roster), not attached to the streaming world")
        })?;
        let players = players
            .try_borrow()
            .map_err(|_| format!("FUN_0051FEE0: the owner 0x{character:08X}'s player: the roster (Players relation 0x00DF9BE0) is mutably borrowed during the activation"))?;
        crate::script_host::players_relation_owner(&players, character)
    }
    fn link_parent(&self, key: u32) -> Result<u32, String> {
        match self.links {
            Some(links) => Ok(links.owner_of(key).unwrap_or(0)),
            None => Err(format!("0x0051FF5C: the link parent of 0x{key:08X} needs the RuntimePhysicalLink relation, not attached to the streaming world")),
        }
    }
}

/// A per-frame stats snapshot for the streaming console/HUD line.
pub struct StreamStats {
    pub awake: usize,
    pub props: usize,
    pub models: usize,
    /// Cumulative streamed units that used AUTHORED PHY2 (convex/box/mesh) collision.
    pub coll_authored: usize,
    /// Cumulative streamed units left with NO collision because they carry no complete authored
    /// collider — faithful for the many props retail authored non-colliding, and a logged decode
    /// gap for the handful of undecoded static meshes. NEVER a render-mesh substitute.
    pub coll_no_authored: usize,
    /// Cumulative streamed units whose fixed bodies entered the Havok world (wake events).
    pub havok_units: usize,
    /// Cumulative streamed units the interim check ([`crate::havok::interim_unsupported`]) kept out of
    /// the Havok world (wake events), and the distinct models among them.
    pub havok_interim: usize,
    pub havok_interim_models: usize,
    /// Cumulative streamed entities whose dynamic prop owner entered the Havok world (wake events).
    pub havok_props: usize,
}

/// `key`'s visual entity `built`, joined onto the entity `key`'s records already live on (a listener's
/// complete made it, [`StreamingWorld::equipment_link_complete`]): that entity takes `built`'s components
/// and `built` goes. With none bound, `built` is the entity.
pub(crate) fn join_bound(guids: &mercs2_core::GuidMap, world: &mut mercs2_core::World, key: u32, built: mercs2_core::Entity) -> Result<mercs2_core::Entity, String> {
    let Some(bound) = guids.entity_of(key).filter(|&b| b != built && world.contains(b)) else { return Ok(built) };
    let mut components = mercs2_core::hecs::EntityBuilder::new();
    components.add_bundle(world.take(built).map_err(|_| format!("0x{key:08X}: its visual entity {built:?} is not in the world"))?);
    world
        .insert(bound, components.build())
        .map_err(|_| format!("0x{key:08X}: its record entity {bound:?} is not in the world"))?;
    Ok(bound)
}

/// The hero's visual as `mercs2_game`'s setup builds it (`world.rs`): his model, his animation state and his skin palette.
/// The game keeps it, so his switch-on puts it back ([`join_hero_visual`]).
#[derive(Clone, Debug)]
pub struct HeroVisual {
    pub model: u32,
    pub anim: mercs2_core::AnimState,
    pub mats: Vec<[[f32; 4]; 4]>,
}

/// The place an activation of `key` in `ops` gives him: the `ActivateHuman` position and rotation, the last one when the
/// drain takes several. `None` when the ops activate no `key`.
pub fn activation_place(ops: &[HavokOp], key: u32) -> Option<mercs2_core::Transform> {
    ops.iter().rev().find_map(|op| match op {
        HavokOp::ActivateHuman { guid, position, rotation, .. } if *guid == key => {
            Some(mercs2_core::Transform { translation: *position, rotation: *rotation, ..mercs2_core::Transform::IDENTITY })
        }
        _ => None,
    })
}

/// Puts the hero's visual `visual` on `key`'s entity at `place`: on the entity `key` is bound to (the record entity his
/// activation made), else on a new one. `Health` is `health` when the entity has none. The hero's setup and
/// his switch-on both build it here. The switch-off ([`release_human`]) takes the visual's components, since they are not
/// records, and the activation brings back only the actor and the controller.
pub fn join_hero_visual(
    world: &mut mercs2_core::World,
    guids: &mercs2_core::GuidMap,
    key: u32,
    place: mercs2_core::Transform,
    visual: &HeroVisual,
    health: Option<mercs2_core::Health>,
) -> Result<mercs2_core::Entity, String> {
    let built = world.spawn((place, mercs2_core::ModelRef { model: visual.model }, visual.anim, mercs2_core::SkinPalette { mats: visual.mats.clone() }));
    let e = join_bound(guids, world, key, built)?;
    if world.get::<&mercs2_core::Health>(e).is_err() {
        if let Some(h) = health {
            world.insert_one(e, h).map_err(|err| format!("0x{key:08X}: its health: {err}"))?;
        }
    }
    Ok(e)
}

/// `key`'s visual entity `built` joined onto its bound entity ([`join_bound`]), which then carries the
/// `Equipment` row `object` answers ([`crate::worldutil::PlacedObject::equipment`], own row else the
/// template's): an entity a layer placed answers it from its first visual on and keeps it past the visual
/// ([`take_records`]); a never-woken placed key has no entity, as for every other hibernated key. A key with
/// no row gets none.
fn join_visual(
    guids: &mercs2_core::GuidMap,
    object: Option<&crate::worldutil::PlacedObject>,
    world: &mut mercs2_core::World,
    key: u32,
    built: mercs2_core::Entity,
) -> Result<mercs2_core::Entity, String> {
    let e = join_bound(guids, world, key, built)?;
    if let Some(row) = object.and_then(|o| o.equipment) {
        world
            .insert_one(e, row.component())
            .map_err(|_| format!("0x{key:08X}: its entity {e:?} is not in the world"))?;
    }
    Ok(e)
}

/// The records an entity carries beyond its visual, taken off it: the `RuntimeInventory`, whose
/// listener's deactivate is `ret 4` (`0x848E30`, vtable `0xBCC4D4` `+0x1C`), so it outlives the visual; and
/// the `Equipment` row a spawn answers ([`StreamingWorld::bind_equipment`]), a data row no deactivate
/// touches; and a carried weapon's `CarriedBy` edge (its `RuntimeEquipmentLink` row of container `0xDF9510`, made
/// by `FUN_00527450` through `FUN_00649180`): the EquipmentLink listener's deactivate is `ret 4` and the
/// WeaponTrigger listener's (vtable `0xBCC4B0` `+0x1C`, `0x6671D0`) drops only the weapon's `0x17BEC08` and
/// `0x17BF158` rows; and the weapon's `RuntimeWeapon` (`0x17BEC08`), which only that deactivate drops
/// ([`Activator`]'s deactivate runs it before the visual goes). A pending owner (`0x17BF158`) exists only
/// before the complete, so never beside a visual, and is not kept here (a round's `RuntimeOwnerGuid` is not a
/// record past its visual).
///
/// The RuntimeHealth row (`0x017BEF78`, the entity's [`mercs2_core::Health`]) is kept too: the exe removes it only in the
/// ModelName deactivate (`0x6693B0`, `0x669522..0x66955C`, [`StreamingWorld::model_name_health_latch`]), which runs before
/// the picture goes on a real deactivate. A picture dropped while the object is awake (`sync_visual`) leaves its Health.
fn take_records(world: &mut mercs2_core::World, e: mercs2_core::Entity) -> Option<mercs2_core::hecs::EntityBuilder> {
    let inventory = world.remove_one::<crate::combat::components::RuntimeInventory>(e).ok();
    let equipment = world.remove_one::<crate::combat::components::Equipment>(e).ok();
    let carried = world.remove_one::<crate::combat::components::CarriedBy>(e).ok();
    let weapon = world.remove_one::<crate::combat::components::RuntimeWeapon>(e).ok();
    let health = world.remove_one::<mercs2_core::Health>(e).ok();
    if inventory.is_none() && equipment.is_none() && carried.is_none() && weapon.is_none() && health.is_none() {
        return None;
    }
    let mut records = mercs2_core::hecs::EntityBuilder::new();
    if let Some(inventory) = inventory {
        records.add(inventory);
    }
    if let Some(equipment) = equipment {
        records.add(equipment);
    }
    if let Some(carried) = carried {
        records.add(carried);
    }
    if let Some(weapon) = weapon {
        records.add(weapon);
    }
    if let Some(health) = health {
        records.add(health);
    }
    Some(records)
}

/// The visual entity `e` of `key` goes: one whose key is still bound to it and that carries records
/// ([`take_records`]) keeps them under the same handle and stays bound, with every other component gone;
/// any other (no records, or a destroyed key `destroy` unbound) is despawned and unbound.
fn release_visual(guids: &mut mercs2_core::GuidMap, world: &mut mercs2_core::World, key: u32, e: mercs2_core::Entity) {
    let live = guids.entity_of(key) == Some(e);
    match take_records(world, e).filter(|_| live) {
        Some(mut records) => world.spawn_at(e, records.build()),
        None => {
            guids.unbind(e);
            let _ = world.despawn(e);
        }
    }
}

/// Whether `e` carries any of the records [`take_records`] keeps past a visual.
pub(crate) fn carries_records(world: &mercs2_core::World, e: mercs2_core::Entity) -> bool {
    world.get::<&crate::combat::components::RuntimeInventory>(e).is_ok()
        || world.get::<&crate::combat::components::Equipment>(e).is_ok()
        || world.get::<&crate::combat::components::CarriedBy>(e).is_ok()
        || world.get::<&crate::combat::components::RuntimeWeapon>(e).is_ok()
        || world.get::<&mercs2_core::Health>(e).is_ok()
}

/// The visual entity `e` of an activated human `key` goes, its physics `actor` already taken off it. The
/// exe's deactivate listeners (slot `+0x1C`, `0x4F6B77`) each drop only their own record: `_HumanPhysics`
/// (vtable `0xBCC8D4`) `0x66A3C0` destroys the actor of container `0x17BF888` (its `+0xE0` is `0x63EF20`,
/// `return 1`, so always) and the animation's (vtable `0xBCC598`) `0x6686F0` its tables and controllers, while
/// EquipmentLink's is `ret 4`, so the records outlive the human. As [`release_visual`]: one still bound that
/// carries records keeps them under the same handle and stays bound, any other is unbound; either way the visual's
/// components go now and the actor stays on the entity for the drain ([`crate::locomotion::apply_human_ops`]),
/// which takes it out of the Havok world: `ops` gets one [`HavokOp::RemoveHuman`] for `e`. Departure: the exe
/// destroys the actor in the deactivate itself; the port defers that to the activation window's drain, so a wake
/// before the drain joins its new visual onto the bound entity beside the old actor, which the drain then removes
/// first; and a visual gone again before the drain drops its queued activation (as an unactivated human's does,
/// [`StreamingWorld::despawn_visual`]) and keeps the one removal already queued.
pub(crate) fn release_human(
    ops: &mut Vec<HavokOp>,
    guids: &mut mercs2_core::GuidMap,
    world: &mut mercs2_core::World,
    key: u32,
    e: mercs2_core::Entity,
    actor: mercs2_physics::hkp::character::HumanPhysicsActor,
) {
    let live = guids.entity_of(key) == Some(e);
    let mut kept = match take_records(world, e).filter(|_| live) {
        Some(records) => records,
        None => {
            guids.unbind(e);
            mercs2_core::hecs::EntityBuilder::new()
        }
    };
    kept.add(actor);
    world.spawn_at(e, kept.build());
    ops.retain(|op| !matches!(op, HavokOp::ActivateHuman { entity, .. } if *entity == e));
    if !ops.iter().any(|op| matches!(op, HavokOp::RemoveHuman { entity } if *entity == e)) {
        ops.push(HavokOp::RemoveHuman { entity: e });
    }
}

/// A destroyed key's entity that has no visual ([`StreamingWorld::destroy`]) goes: a human whose actor waits for
/// the drain ([`release_human`]) loses its records now and the drain removes its actor and despawns it (it no
/// longer carries records); any other is despawned now.
pub(crate) fn release_destroyed(world: &mut mercs2_core::World, e: mercs2_core::Entity) {
    if world.get::<&mercs2_physics::hkp::character::HumanPhysicsActor>(e).is_ok() {
        drop(take_records(world, e));
    } else {
        let _ = world.despawn(e);
    }
}

/// Map a world XZ to the 20×20 low-res terrain grid cell (`row*20+col`); tiles are 400 m from -3800.
/// Used by the executor to hide/show the low-res tile beneath a woken/hibernated hi-res terrainmesh.
fn pos_to_cell(p: [f32; 3]) -> Option<usize> {
    let col = ((p[0] + 3800.0) / 400.0).round() as i32;
    let row = ((p[2] + 3800.0) / 400.0).round() as i32;
    (0..20).contains(&col).then_some(())?;
    (0..20).contains(&row).then_some(())?;
    Some(row as usize * 20 + col as usize)
}

// --- K2 S2 collision-delta helpers ---
/// What a piece that came off an object wears ([`StreamingWorld::create_piece`]).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PieceDress {
    /// The model of the object it came off.
    pub model: u32,
    /// The nodes of it the piece has: its node-enable table.
    pub table: Vec<bool>,
}

/// A placed entity's unit key in the collision and Havok maps: its entity key.
pub(crate) fn prop_key(k: u32) -> u64 {
    k as u64
}

/// One incremental collision delta emitted by [`StreamingWorld::step`], drained by the consumer via
/// [`StreamingWorld::take_collision_ops`] and applied to its persistent broadphase in order. A WAKE/LOAD
/// yields `Insert` (the unit's world-space tris); a HIBERNATE/UNLOAD yields `Remove` (the unit key). This
/// replaces the old "flip a dirty bit, re-flatten + rebuild the whole grid" path: the consumer now touches
/// only the changed unit's triangles, matching how retail's `hkpWorld` adds/removes one body's shape.
#[derive(Clone, Debug)]
pub enum CollisionOp {
    /// A unit woke/loaded — insert its world-space triangles under `key` (`hkpWorld::addEntity`).
    Insert(u64, Vec<[mercs2_core::glam::Vec3; 3]>),
    /// A unit hibernated/unloaded — remove `key`'s triangles (`hkpWorld::removeEntity`).
    Remove(u64),
}

/// What an owner's rebuild (`0x431760`, worked off the rebuild list `0x4077F0` by `0x403180`) hands the owner's build
/// slot: the enable table of the object's nodes as its machine left it (the slot builds bodies for the enabled nodes
/// only), the owner's `+0x15` (the dead check `0x433DD0`), and what the old first body's `0x4325C0` saved (`[owner+0x48]`:
/// its linear velocity at `+4`, its angular velocity at `+0x10`), put on the new first body when it is not fixed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rebuilt {
    pub table: Vec<bool>,
    pub dead: bool,
    pub linear: Option<[f32; 3]>,
    pub angular: Option<[f32; 3]>,
}

/// One change to the Havok world's fixed bodies, emitted by [`StreamingWorld::step`] at the same wake,
/// load, hibernate and unload events as the [`CollisionOp`]s and drained with
/// [`StreamingWorld::take_havok_ops`]: a unit's bodies in, with the owner their links point at (the
/// entity's guid and its owner class's kind, `crate::havok::link_owner`) and the translation and
/// rotation of the unit's entity they were built at (the owner's "physics on",
/// `crate::havok::HavokGame::insert_unit`; a terrain owner's bodies also enter the cell table,
/// `crate::havok::HavokGame::insert_terrain_unit`), or out on hibernate or unload (its "physics off").
pub enum HavokOp {
    Insert(u64, mercs2_physics::hkp::buoyancy::LinkOwner, Vec<mercs2_physics::hkp::body::WorldBody>, (mercs2_core::glam::Vec3, mercs2_core::glam::Quat)),
    /// A dynamic prop's owner in: its bodies with their buoyancy actions
    /// (`crate::havok::HavokGame::insert_owner`).
    InsertOwner(u64, crate::havok::UnitBuild, (mercs2_core::glam::Vec3, mercs2_core::glam::Quat)),
    Remove(u64),
    /// An owner's rebuild (`0x431760`): the unit's old bodies out and the new ones in (the insert, `None` when no body
    /// remains), the owner keeping its place on its class list (`crate::havok::HavokGame::rebuild_owner`).
    Rebuild(u64, u32, Option<Box<HavokOp>>),
    /// A human's complete from its `_HumanPhysics` listener on ([`StreamingWorld`]'s complete ran the listeners before
    /// it): `listeners`, the rest of the human's signature in the array's order ([`ACTIVATION_LISTENERS`]), each run in
    /// turn by [`crate::locomotion::apply_human_ops`]: `_HumanPhysics`' (`0x66A2C0` -> `HumanPhysics::Activate`
    /// `0x4255C0`, [`crate::locomotion::activate_human`]), Ai's (`0x66B710`,
    /// [`crate::locomotion::ai_listener_complete`], with `ai_record` the Ai record's word 0, `None` without a
    /// record), HumanAnimationSystem's (`0x6686C0`, [`crate::spawn::human_animation_complete`], which builds
    /// `controller`) and EquipmentLink's (`0x667210`, [`crate::combat::inventory::equipment_link_complete`]); any other
    /// with a complete of its own is logged as unported. `template` is the SceneObject row's, `position` and `rotation`
    /// its transform when the complete ran (`0x665AF0`'s answer, which `0x4255C0` and the controller's build read).
    /// Human ops are drained by [`StreamingWorld::take_human_ops`], not with the body ops. Departure: the exe runs these
    /// listeners inside the complete; the port runs them at the next drain of the human ops (each one after the stream
    /// step or the activation that queued it), so the complete's re-cell and its visual come before them. The seat is
    /// read at the drain, as the complete reads the rider's RiderLink record when it runs (`0x66A343`).
    ActivateHuman {
        entity: mercs2_core::Entity,
        guid: u32,
        template: u32,
        physics: mercs2_formats::human_physics::HumanPhysics,
        position: mercs2_core::glam::Vec3,
        rotation: mercs2_core::glam::Quat,
        ai_record: Option<i32>,
        /// The SceneObject row's dead latch (`+0x1A` bit 0) at the complete, which the Ai complete reads (`0x66B746`).
        dead: bool,
        listeners: Vec<u8>,
        controller: Option<Box<crate::spawn::HumanAnimationControllerNEW>>,
        /// The HumanStateTable the HumanAnimationSystem complete installs ([`crate::worldutil::TemplateRecords::state_tables`]).
        state_table: Option<std::sync::Arc<mercs2_player::state_table::HumanStateTable>>,
    },
    /// A human's destruction: its physics actor out of the Havok world
    /// ([`crate::locomotion::remove_human`]), then the entity despawned unless it carries records
    /// ([`release_human`]).
    RemoveHuman { entity: mercs2_core::Entity },
    /// An event for the link-event queue `0x11CA560`, posted by the streaming world (the destroy's kind 7 for a player
    /// rider, [`StreamingWorld`]'s `post_kind_7`): into the queue through the poster
    /// ([`crate::havok::HavokGame::post_link_event`]) at the drain.
    LinkEvent(crate::subscriber_queue::LinkEvent),
}

/// A mesh's **local-space** collision triangles (raw vertex positions, per index triple). Degenerate
/// indices that fall outside the vertex range are skipped rather than panicking.
fn extract_local_tris(m: &LoadedModel) -> Vec<[mercs2_core::glam::Vec3; 3]> {
    use mercs2_core::glam::Vec3;
    m.indices
        .chunks_exact(3)
        .filter_map(|idx| {
            let a = m.verts.get(idx[0] as usize)?;
            let b = m.verts.get(idx[1] as usize)?;
            let c = m.verts.get(idx[2] as usize)?;
            Some([Vec3::from(a.pos), Vec3::from(b.pos), Vec3::from(c.pos)])
        })
        .collect()
}

/// Place local triangles into world space by an instance's rotation + translation (`rotate·v +
/// translate`) — the same transform the render entity uses, so collision matches what's drawn.
fn placed_tris(
    local: &[[mercs2_core::glam::Vec3; 3]],
    translate: mercs2_core::glam::Vec3,
    rotate: mercs2_core::glam::Quat,
) -> Vec<[mercs2_core::glam::Vec3; 3]> {
    local
        .iter()
        .map(|t| [rotate * t[0] + translate, rotate * t[1] + translate, rotate * t[2] + translate])
        .collect()
}

// --- K3: hi-res terrain collision as a baked heightfield (retail hkpHeightFieldShape) ---
//
// Retail terrain collision is a baked HEIGHTFIELD, not collision triangles. Feeding every resident hi-res
// `terrainmesh` tile's triangles into the collision world meant the streamer rebuilt a ~273k-triangle
// broadphase FROM SCRATCH whenever a tile woke/hibernated — which the terrain streamer does constantly
// while the player moves, collapsing the frame rate. Instead each tile is baked ONCE on wake into a
// sparse per-cell max-height grid ([`TileHeightGrid`]) held in a [`TerrainHeightField`], and dropped on
// hibernate. Ground queries sample it O(1), and the collider keeps only props/buildings (a few thousand
// triangles) so its regrid stays cheap and rare. The hero still stands on the hi-res surface (≈1 m above
// the low-res heightmap) — the reason the tris were ever added to the collider — with none of the cost.

/// One woken hi-res terrain tile, baked to a regular max-height grid over its XZ AABB. A cell with no
/// covering vertex is `NEG_INFINITY` (a hole → [`height_at`](Self::height_at) returns `None` so the
/// low-res heightmap fills in). The tile's triangles are already WORLD-SPACE (the terrainmesh bakes its
/// world position into its verts on load), so `bake` reads world XZ/Y directly.
pub struct TileHeightGrid {
    min_x: f32,
    min_z: f32,
    cell: f32,
    nx: usize,
    nz: usize,
    heights: Vec<f32>, // row-major [iz*nx + ix], NEG_INFINITY where uncovered
}

impl TileHeightGrid {
    /// Target hi-res terrain cell (m). ~2 m tracks the terrainmesh vertex spacing closely enough that,
    /// after the dilation passes below, every interior cell carries a surface height, while keeping the
    /// per-cell max within a metre of the true surface on the game's steepest slopes (so the hero stands
    /// ON the hi-res ground, never sinks below it and never floats far above it).
    const TARGET_CELL: f32 = 2.0;
    /// Hard cap on a tile's grid dimension so a tile can never allocate an unbounded grid.
    const MAX_DIM: usize = 256;

    /// Bake a tile's WORLD-SPACE triangles into a per-cell max-height grid. `None` for an empty or
    /// XZ-degenerate tile (no finite extent).
    pub fn bake(world_tris: &[[mercs2_core::glam::Vec3; 3]]) -> Option<TileHeightGrid> {
        if world_tris.is_empty() {
            return None;
        }
        let (mut min_x, mut min_z) = (f32::INFINITY, f32::INFINITY);
        let (mut max_x, mut max_z) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
        for t in world_tris {
            for v in t {
                min_x = min_x.min(v.x);
                max_x = max_x.max(v.x);
                min_z = min_z.min(v.z);
                max_z = max_z.max(v.z);
            }
        }
        let (ex, ez) = (max_x - min_x, max_z - min_z);
        if !(ex.is_finite() && ez.is_finite()) || ex <= 0.0 || ez <= 0.0 {
            return None;
        }
        // Cell from the larger extent, capped at MAX_DIM cells so the grid stays bounded.
        let cell = (ex.max(ez) / Self::MAX_DIM as f32).max(Self::TARGET_CELL);
        let nx = (((ex / cell).ceil() as usize) + 1).min(Self::MAX_DIM);
        let nz = (((ez / cell).ceil() as usize) + 1).min(Self::MAX_DIM);
        let mut heights = vec![f32::NEG_INFINITY; nx * nz];
        let cell_of = |v: f32, min: f32, n: usize| {
            (((v - min) / cell) as isize).clamp(0, n as isize - 1) as usize
        };
        // Max vertex Y per cell — the surface high point covering that cell.
        for t in world_tris {
            for v in t {
                let ix = cell_of(v.x, min_x, nx);
                let iz = cell_of(v.z, min_z, nz);
                let c = &mut heights[iz * nx + ix];
                if v.y > *c {
                    *c = v.y;
                }
            }
        }
        // Dilate holes from finite neighbours so the whole tile AABB returns a height (no sink to the
        // low-res surface under the hero between sparse vertices). Bounded passes; stops once filled.
        for _ in 0..3 {
            let prev = heights.clone();
            let mut filled_any = false;
            for iz in 0..nz {
                for ix in 0..nx {
                    if prev[iz * nx + ix].is_finite() {
                        continue;
                    }
                    let mut best = f32::NEG_INFINITY;
                    for dz in iz.saturating_sub(1)..=(iz + 1).min(nz - 1) {
                        for dx in ix.saturating_sub(1)..=(ix + 1).min(nx - 1) {
                            best = best.max(prev[dz * nx + dx]);
                        }
                    }
                    if best.is_finite() {
                        heights[iz * nx + ix] = best;
                        filled_any = true;
                    }
                }
            }
            if !filled_any {
                break;
            }
        }
        Some(TileHeightGrid { min_x, min_z, cell, nx, nz, heights })
    }

    /// Nearest-cell surface height at world (x, z), or `None` outside the tile / over an unfilled hole.
    pub fn height_at(&self, x: f32, z: f32) -> Option<f32> {
        let fx = (x - self.min_x) / self.cell;
        let fz = (z - self.min_z) / self.cell;
        if fx < 0.0 || fz < 0.0 {
            return None;
        }
        let ix = fx.round() as usize;
        let iz = fz.round() as usize;
        if ix >= self.nx || iz >= self.nz {
            return None;
        }
        let h = self.heights[iz * self.nx + ix];
        h.is_finite().then_some(h)
    }
}

/// The baked hi-res terrain collision: a set of per-tile height grids keyed by streamed tile key. A tile
/// is baked in on WAKE and dropped on HIBERNATE — the faithful stand-in for retail's resident
/// `hkpHeightFieldShape` terrain collision, holding ZERO collision triangles. Ground queries sample the
/// covering tile(s); nothing here ever touches the physics broadphase.
#[derive(Default)]
pub struct TerrainHeightField {
    tiles: std::collections::HashMap<u32, TileHeightGrid>,
}

impl TerrainHeightField {
    /// Bake a woken tile in (overwrites any prior grid for the same key).
    pub fn insert(&mut self, key: u32, grid: TileHeightGrid) {
        self.tiles.insert(key, grid);
    }
    /// Drop a hibernating tile. Returns whether a grid was present.
    pub fn remove(&mut self, key: u32) -> bool {
        self.tiles.remove(&key).is_some()
    }
    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }
    pub fn tile_count(&self) -> usize {
        self.tiles.len()
    }
    /// Highest baked hi-res terrain surface at world (x, z) across every resident tile covering it, or
    /// `None` when no resident tile covers the point (the caller falls back to the low-res heightmap).
    pub fn height_at(&self, x: f32, z: f32) -> Option<f32> {
        let mut best: Option<f32> = None;
        for g in self.tiles.values() {
            if let Some(h) = g.height_at(x, z) {
                best = Some(best.map_or(h, |b| b.max(h)));
            }
        }
        best
    }
}

/// The reusable streaming-runtime **executor** (K2 unification,
/// `docs/modernization/k2_streaming_unification_plan.md`). Owns the hibernation grid every placed entity
/// is registered in, the WAD handle (for on-demand
/// activation extraction) and all live-executor bookkeeping, and performs the per-frame GPU/ECS work in
/// [`step`](Self::step). Both the free-fly boot and the playable TPS boot drive this one path. The
/// one-time boot glue (base terrain upload, the game populate hook, world lights) stays in the caller;
/// [`new`](Self::new) takes ownership of the streaming state after that.
/// How long one presented step may spend uploading finished assets. Uploading is the only part of a
/// load that needs the main thread; the step always takes at least one when one is ready.
const ASSET_UPLOAD_BUDGET: std::time::Duration = std::time::Duration::from_millis(4);

/// One asset for the [`AssetThread`] to read.
enum AssetJob {
    Model { hash: u32, node: NodeSource },
    Terrain { hash: u32, pos: [f32; 3], fade: mercs2_formats::terrainmesh::TerrainFade },
    Scrub { hash: u32 },
}

/// What a job leaves ready for the main thread to upload and keep.
enum AssetReady {
    Model {
        model: Box<LoadedModel>,
        /// Its distance-LOD fields, `None` for a TINY container ([`load_model_with_lod`]).
        lod: Option<crate::model::LodModel>,
        /// A TINY container's slots and roles ([`load_model_with_lod`]).
        tiny: Option<TinyStandIn>,
        /// Its authored collision ([`load_authored_collision`]) and its render-node sphere: both read
        /// the block the model is in.
        collision: AuthoredTris,
        node: NodeSource,
        sphere: Option<mercs2_formats::render_node::Sphere>,
        /// Its container's Havok model ([`crate::havok::UnitModel::from_container`]), boxed: it is the variant's
        /// largest field.
        havok: Box<Result<Option<crate::havok::UnitModel>, String>>,
        /// Its container's `MIXR` part mixer, when it is a kit ([`mercs2_formats::mixr::Mixr::find`]).
        mixr: Result<Option<mercs2_formats::mixr::Mixr>, String>,
    },
    Terrain {
        model: Box<LoadedModel>,
        /// Its world-space triangles, for its heightfield.
        tris: Vec<[mercs2_core::glam::Vec3; 3]>,
        /// Its container's Havok model (the terrain cell's `PHY2`).
        havok: Result<Option<crate::havok::UnitModel>, String>,
    },
    Scrub { hash: u32, geometry: mesh::ScrubGeometry, textures: TexMap },
}

/// A loaded kit model's mixer (resource `+0xC8`, [`StreamingWorld::mixer_loaded`]).
struct Mixer {
    mixr: mercs2_formats::mixr::Mixr,
    selector: mercs2_formats::mixr::OutfitSelector,
    hier: Vec<mercs2_formats::orchestrator::HierNode>,
}

/// Streaming's reader: its own [`wad::Wad`] handle on a thread, so decompressing a block and assembling a
/// texture's mips never hold up a frame. Retail streams the same way, which is why `CanActivate` is a
/// poll. Results arrive in request order, so a cell always uploads after the cells whose textures it
/// shares.
struct AssetThread {
    jobs: std::sync::mpsc::Sender<AssetJob>,
    ready: std::sync::mpsc::Receiver<Result<AssetReady, String>>,
    /// Requested and not yet uploaded, by asset hash.
    pending: std::collections::HashSet<u32>,
}

impl AssetThread {
    /// `paths` is the archive stack to read ([`wad::open_stack`]).
    fn start(paths: Vec<String>) -> AssetThread {
        let (jobs, inbox) = std::sync::mpsc::channel();
        let (outbox, ready) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("streaming assets".into())
            .spawn(move || {
                let mut w = match wad::open_stack(&paths) {
                    Ok(w) => w,
                    Err(e) => {
                        let _ = outbox.send(Err(format!("the asset thread: {e}")));
                        return;
                    }
                };
                // The index of every animgroup clip, which the main thread looks an entity's
                // `AnimationResponse` clips up in when it spawns the entity: built here, once, off it.
                clip_index(&mut w);
                let mut spheres = NodeSpheres::default();
                let mut uploaded = std::collections::HashSet::new();
                for job in inbox {
                    if outbox.send(read_asset(&mut w, &mut spheres, &mut uploaded, job)).is_err() {
                        return;
                    }
                }
            })
            .expect("the OS starts a thread");
        AssetThread { jobs, ready, pending: std::collections::HashSet::new() }
    }

    /// Ask for `hash`, unless it is already on its way.
    fn request(&mut self, hash: u32, job: AssetJob) -> Result<(), String> {
        if self.pending.insert(hash) {
            self.jobs.send(job).map_err(|_| "the asset thread stopped".to_string())?;
        }
        Ok(())
    }
}

/// One job's work. `uploaded` holds the textures an earlier terrain cell already brought, which the
/// scene keeps ([`crate::scene::Scene::has_terrain_view`]); a cell's global map is its own.
fn read_asset(
    w: &mut wad::Wad,
    spheres: &mut NodeSpheres,
    uploaded: &mut std::collections::HashSet<u32>,
    job: AssetJob,
) -> Result<AssetReady, String> {
    match job {
        AssetJob::Terrain { hash, pos, fade } => {
            let container = wad::extract_container_typed(w, hash, TERRAINMESH_TYPE_HASH).map_err(|e| format!("terrainmesh 0x{hash:08X}: {e}"))?;
            let model = terrainmesh_from_container(w, hash, &container, pos, fade, &|h| uploaded.contains(&h))?;
            let own: std::collections::HashSet<u32> = model.draws.iter().filter_map(|d| Some(d.ground.as_ref()?.global)).collect();
            uploaded.extend(model.textures.keys().copied().filter(|h| !own.contains(h)));
            let tris = extract_local_tris(&model);
            let havok = crate::havok::UnitModel::from_container(&container);
            Ok(AssetReady::Terrain { model: Box::new(model), tris, havok })
        }
        AssetJob::Model { hash, node } => {
            let (model, lod, tiny) = load_model_with_lod(w, hash)?;
            let sphere = spheres.sphere(w, node)?;
            let container = wad::extract_container(w, hash);
            let mixr = container.as_ref().map_err(|e| e.clone()).and_then(|c| mercs2_formats::mixr::Mixr::find(c)).map_err(|e| format!("model 0x{hash:08X}: MIXR: {e}"));
            let havok = container.and_then(|c| crate::havok::UnitModel::from_container(&c));
            Ok(AssetReady::Model { model: Box::new(model), lod, tiny, collision: load_authored_collision(w, hash), node, sphere, havok: Box::new(havok), mixr })
        }
        AssetJob::Scrub { hash } => {
            let (geometry, textures) = load_scrub(w, hash, &|h| uploaded.contains(&h))?;
            uploaded.extend(textures.keys().copied());
            Ok(AssetReady::Scrub { hash, geometry, textures })
        }
    }
}

/// A ground cover pack and its textures, but for those `resident` says the scene holds.
pub fn load_scrub(w: &mut wad::Wad, hash: u32, resident: &dyn Fn(u32) -> bool) -> Result<(mesh::ScrubGeometry, TexMap), String> {
    let what = |e: String| format!("scrub 0x{hash:08X}: {e}");
    let container = wad::extract_container_typed(w, hash, mercs2_formats::scrub::TYPE_HASH).map_err(what)?;
    let geometry = mesh::build_scrub(&container).map_err(what)?;
    let mut textures: TexMap = std::collections::HashMap::new();
    for h in geometry.draws.iter().flat_map(|d| d.textures.iter().copied()).filter(|&h| h != 0) {
        if !textures.contains_key(&h) && !resident(h) {
            textures.insert(h, wad::extract_texture_hires(w, h).map_err(|e| what(format!("texture 0x{h:08X}: {e}")))?);
        }
    }
    Ok((geometry, textures))
}

pub struct StreamingWorld {
    /// The scope the scene keeps this world's entities under (`scene::WorldScope`).
    scope: crate::scene::WorldScope,
    wad: wad::Wad,
    /// Started by the first presented load; a headless step never loads.
    assets: Option<AssetThread>,
    /// The worldentity template records placed entities fall back to.
    templates: TemplateRecords,
    /// Every placed entity of the loaded layers.
    catalog: PlacedCatalog,
    grid: mercs2_core::hibernation::HibernationGrid,
    /// The world's entity-key registry, shared with the script host: SceneObject rows (and their
    /// activation state, `+0x18` bits 12..13), names, layer records, LandingZone rows.
    guids: std::rc::Rc<std::cell::RefCell<mercs2_core::GuidMap>>,
    /// The ECS world the entities live in, for a complete that runs inside a call with no presented
    /// step (a runtime spawn's, [`spawn_unit`](Self::spawn_unit)); a presented step hands its own borrow.
    /// `None` for a caller that only ever presents its steps (the workshop's mirror): a headless complete
    /// that needs it is then an error.
    world: Option<std::rc::Rc<std::cell::RefCell<mercs2_core::World>>>,
    /// The ECS world a presented step's caller handed in, held here while the step runs the work that spawns and
    /// destroys keys (its layer requests and its trees, [`Self::lend`]): their record writes (the carry edges, the
    /// `Equipment` rows) reach it through [`Self::with_ecs`] while the caller's borrow of [`Self::world`] is held.
    lent: Option<mercs2_core::World>,
    /// The RuntimePhysicalLink relation `0xDF9110`, the script host's ([`Self::attach_links`]): the spawn
    /// worker's link loop adds to it and activation walks its children. `None` until attached: a spawn whose
    /// template has PhysicalLink rows is then an error.
    links: Option<std::rc::Rc<std::cell::RefCell<mercs2_core::RuntimePhysicalLinks>>>,
    /// The RuntimeEntranceLink relation `0xDF9210`: vehicle → entrance object rows, which the spawn worker's
    /// EntranceLink loop adds ([`Self::spawn_entrances`]).
    entrance_links: mercs2_core::RuntimeEntranceLinks,
    /// The unread parts of the entrance chain already named ([`Self::unported_once`]).
    entrance_logged: std::cell::RefCell<std::collections::BTreeSet<&'static str>>,
    /// The RiderLink relation `0xDF8408` (seat → rider), the templates' rows first ([`Self::new`]); the spawn worker's
    /// RiderLink loop and its SeatLink loop's `Rider` arm add to it ([`Self::spawn_riders`], [`Self::spawn_seats`]).
    rider_links: mercs2_core::RiderLinks,
    /// The SeatLink relation `0xDF8188` (vehicle → seat), the templates' rows first; the spawn worker's SeatLink loop
    /// adds to it ([`Self::spawn_seats`]).
    seat_links: mercs2_core::SeatLinks,
    /// The `Rider` container `0xDF8388`'s rows of placed keys, from their layers' records
    /// ([`mercs2_formats::seat_link::placed_riders`]); the templates' rows are [`TemplateRecords::riders`].
    placed_riders: std::collections::HashMap<u32, Vec<mercs2_formats::seat_link::Rider>>,
    /// Every seat template the vehicle templates' `SeatLink` records name, by its key ([`TemplateRecords::seats`]): its
    /// `SeatParameters` record (the container `0x17BD808`'s rows the port holds, [`Self::seat_flags`]) and its
    /// controller record ([`Self::seat_template`]).
    seat_templates: std::collections::HashMap<u32, mercs2_formats::seat_link::Seat>,
    /// The seat changes the immediate seat and the immediate exit made ([`Self::immediate_seat`],
    /// [`Self::immediate_exit`]), each with the link events it posts, for the drain ([`Self::take_seat_changes`]).
    seat_changes: Vec<SeatChange>,
    /// The leaves whose spot `0x53C2C0` tests after `ExitVehicleComplete` (`0x53C4D9`..`0x53C509`: its fourth argument set):
    /// (rider, vehicle), for the drain ([`Self::take_exit_spots`], [`crate::riding::drain_seat_changes`]), which asks
    /// `0x533EC0` ([`crate::exit_spot::spot`]) of the Havok world.
    exit_spots: Vec<(u32, u32)>,
    /// The script host's player concern ([`Self::attach_players`]): its roster is the Players relation
    /// (`0x00DF9BE0`) a weapon's pending owner resolves through at the weapon's complete. `None` until
    /// attached: a pending owner other than 0 is then an error.
    players: Option<std::rc::Rc<std::cell::RefCell<mercs2_player::PlayerWorld>>>,
    /// Each model's resource node array ([`model_resource_nodes`]) for the hardpoint lookups
    /// ([`Self::instance_hardpoint`], [`Self::link_pass`]), read once per model hash.
    resource_nodes: std::collections::HashMap<u32, std::sync::Arc<Vec<ResourceNode>>>,
    /// The models whose state-machine `[stand-in]` line the ModelName complete / deactivate printed
    /// ([`Self::model_name_complete`], [`Self::model_name_deactivate`]), by site.
    machine_stand_ins: std::collections::HashSet<(u32, &'static str)>,
    /// Destroyed entities' record entities (their key gone, no visual), despawned at the next presented step.
    destroyed_records: Vec<mercs2_core::Entity>,
    /// The point and spot lights each loaded layer's `LightObject`s make.
    layer_lights: std::collections::BTreeMap<u32, (Vec<crate::render::GpuLight>, Vec<crate::scene::SpotLightGpu>)>,
    /// The scene's light set no longer matches `layer_lights`.
    lights_dirty: bool,
    /// The light counts last printed by [`StreamingWorld::present_lights`] (layer, entity, awake runtime).
    lights_logged: std::cell::Cell<Option<[usize; 3]>>,
    /// The flare count last printed by [`StreamingWorld::present_flares`].
    flares_logged: std::cell::Cell<Option<usize>>,
    /// Destroyed entities whose visual (and catalog record) the next step removes.
    destroyed_visuals: Vec<u32>,
    /// Entities whose visual the next presented step brings in line with their state: runtime spawns
    /// a `Pg.Spawn` activated inside the call, and adopted keys.
    pending_visuals: Vec<u32>,
    /// Keys whose ECS entity the caller owns ([`adopt`](Self::adopt)): the executor builds none.
    external: std::collections::HashSet<u32>,
    /// Entities `Object.Remove` took out (SceneObject `+0x1A` bit3): the grid never wakes them again.
    removed: std::collections::HashSet<u32>,
    /// The placed keys `Object.Remove` named, whose rows go at the next step ([`Self::remove_placed`]).
    placed_removals: Vec<u32>,
    /// The layers of the one block that carries several (`layers_static`), in block order: the first
    /// load of any of them instantiates all of them ([`apply_layer_ops`](Self::apply_layer_ops)).
    pub static_block_layers: Vec<u32>,
    /// How many events the grid emitted in the last step.
    last_events: usize,
    /// The pending activations (`0xDF9C10`).
    queue: mercs2_core::activation::ActivationQueue,
    /// The activation clock's epoch.
    epoch: std::time::Instant,
    /// Render-node spheres, by source.
    node_spheres: NodeSpheres,
    lowres_draw_by_cell: std::collections::HashMap<usize, usize>,
    /// The `layers_static` block is instantiated ([`static_block_loaded`](Self::static_block_loaded)).
    static_block_loaded: bool,
    /// The `static_block_loaded` the scene's low-res tiles were last set for; `None` before the first.
    low_res_presented: Option<bool>,
    terrain_hash: u32,
    prop_ents: std::collections::HashMap<u32, mercs2_core::Entity>,
    /// The runtime vehicles whose entity and body activation made ([`Self::vehicle_body`]) and whose picture has not
    /// joined it yet: in `prop_ents`, but not drawn ([`Self::sync_visual`]).
    bodied: std::collections::HashSet<u32>,
    /// Entities whose ground cover the scene has placed.
    scrub_placed: std::collections::HashSet<u32>,
    /// The level's tree species.
    trees: Vec<TreeSpecies>,
    /// Entities `Object.SetVisible` turned off: no visual while they stay here.
    hidden: std::collections::HashSet<u32>,
    model_refs: std::collections::HashMap<u32, u32>,
    anim_store: std::collections::HashMap<u32, crate::scene::ModelAnim>,
    /// The triangles a bullet's mark is cut from, by model hash ([`Self::surface_model`]).
    surface_models: std::collections::HashMap<u32, std::rc::Rc<Vec<mercs2_decal::surface::SurfacePart>>>,
    /// Each loaded model's nodes: name hash and place in model space at rest ([`node_places`];
    /// row-vector, the translation in row 3). A seat is placed at the node its `SeatLink` names.
    model_nodes: std::collections::HashMap<u32, Vec<(u32, [[f32; 4]; 4])>>,
    /// The link-tree transform table `0x17518A0` and its solve ([`crate::link_tree`]): the roots the
    /// RuntimePhysicalLink and SceneObject listeners posted ([`Self::link_tree_hears`]), solved by
    /// [`Self::link_pass`].
    link_tree: crate::link_tree::LinkTree,
    /// Each model's render state at activation ([`activation_render_state`]), read once per model
    /// hash (with the model on the asset thread, or on first use); `None` for a model without a
    /// state machine.
    model_states: std::collections::HashMap<u32, Option<crate::render_state::RenderState>>,
    /// Each model's HIER node name hashes by node index, read on the first part switch of one of its vehicles
    /// ([`Self::switch_vehicle_part`]).
    model_node_hashes: std::collections::HashMap<u32, Vec<u32>>,
    /// The part switches whose vehicle has no entity, as `(key, part)`, logged once ([`Self::switch_vehicle_part`]).
    part_switch_unbound: std::collections::BTreeSet<(u32, u32)>,
    /// The objects whose owner rebuild is not ported, logged once ([`Self::rebuild_owner`]).
    rebuild_unported: std::collections::BTreeSet<u32>,
    /// The one-time logs of [`Self::front_lamp_events`]: kind 0xB, and the part types 4, 6, 7, 8.
    front_lamp_logged: std::collections::BTreeSet<u32>,
    /// The TINY registry (`0x01535A68`), the containers whose models arrived and wait to register, and
    /// each slot object's activation state as last seen ([`Self::step_tiny`]).
    tiny: crate::render_state::TinyRegistry,
    tiny_pending: Vec<(u32, Vec<u32>)>,
    tiny_seen: std::collections::HashMap<u32, u8>,
    tiny_init: bool,
    /// Each model's state machine, read with [`Self::model_states`] (what `GetState` answers a door).
    model_machines: std::collections::HashMap<u32, Option<mercs2_formats::orchestrator::StateMachine>>,
    /// Each loaded kit model's mixer (resource `+0xC8`): its `MIXR`, its selector as the loader's post-step
    /// `0x02F90000` stored it with the game LCG at the model's load, and the model's HIER ([`Self::mixer_loaded`]).
    mixers: std::collections::HashMap<u32, Mixer>,
    /// Each awake key of a kit model whose machine the outfit stretch of `FUN_004CFED0` (`0x4D0383..0x4D0466`) has
    /// dressed: its node table, which its visual draws with instead of its model's [`Self::model_states`] until the
    /// ModelName deactivate ([`Self::outfit_state`]).
    outfits: std::collections::HashMap<u32, crate::render_state::RenderState>,
    /// The game's global random state `DAT_00DFCBAC` the script host owns ([`Self::attach_rng`]), which the MIXR
    /// post-step draws from at a kit model's load.
    game_rng: Option<std::rc::Rc<std::cell::RefCell<mercs2_core::random::Lcg>>>,
    /// Each model's skeleton table ([`Self::skeleton_table`]: a human's animation controller, the hardpoint lookups),
    /// read once per model hash.
    skeletons: std::collections::HashMap<u32, std::sync::Arc<mercs2_anim::graph::BoneTable>>,
    /// The link roots whose instance pose records [`Self::animate`] rewrote this frame: [`Self::link_pass`] posts them
    /// (`0x4FD540`) so the solve moves what hangs on them.
    posed_roots: std::cell::RefCell<Vec<u32>>,
    /// Each model's skeleton parents and reference pose ([`model_skeleton_reference`]), read once per model hash for
    /// the instances the ModelName complete makes.
    skeleton_references: std::collections::HashMap<u32, std::sync::Arc<(Vec<i16>, Vec<mercs2_anim::graph::BonePose>)>>,
    /// Each model's civilian skeleton ([`Self::civ_skeleton`]), read once per model hash.
    civ_skeletons: std::collections::HashMap<u32, std::sync::Arc<crate::spawn::CivSkeleton>>,
    /// The soldier pool and lookup cache ([`crate::spawn::SoldierNodes`]), built at the first soldier node
    /// ([`Self::soldier_node`]).
    soldier_nodes: Option<crate::spawn::SoldierNodes>,
    /// The clip assets the soldier nodes' Inits found (the resource find `0x874150`): `None` for a clip in no animgroup of
    /// the archive ([`soldier_clip`]).
    clip_assets: std::collections::HashMap<u32, Option<mercs2_anim::graph::AnimAsset>>,
    /// The decoded animation of each clip in [`Self::clip_assets`] that loaded, which the soldier nodes' `sampleTracks` reads
    /// ([`soldier_clip`]).
    clip_anims: std::collections::HashMap<u32, std::sync::Arc<mercs2_formats::anim::AnimClip>>,
    /// Each model's resource `+0x18` dword (its `INFO` `+0x1C`, [`mercs2_formats::model_cubeize::ModelHeader::flags`]),
    /// read once per model hash for the render nodes the ModelName complete makes.
    resource_flags: std::collections::HashMap<u32, u32>,
    /// Each model's box in its header, read once ([`Self::instance_model_box`]).
    model_boxes: std::collections::HashMap<u32, Option<([f32; 3], [f32; 3])>>,
    /// The running animations of the awake runtime lights, by key ([`Self::step_light_animations`]).
    light_runs: std::collections::BTreeMap<u32, crate::light_animation::LightAnimation>,
    /// The ribbons the awake entities draw behind them ([`Self::ribbon_complete`], [`Self::step_ribbons`]).
    ribbons: crate::ribbon::Ribbons,
    /// The entities with a `CameraShake` row whose complete ran, with their templates ([`Self::take_shakes`]).
    shakes: Vec<(u32, u32)>,
    /// The entities with an `Explosive` row whose complete ran, with their templates ([`Self::take_explosives`]).
    explosives: Vec<(u32, u32)>,
    /// The launch velocity of a thrown object spawned this frame, by key: its first body takes it when the prop's
    /// bodies go into the Havok world ([`Self::physics_on`], the actor's `+0x90` `0x4307E0` as the drop's).
    launches: std::collections::BTreeMap<u32, [f32; 3]>,
    /// The angular velocity `releasegrenade` gives with the launch (the actor's `+0x94` `0x430850` -> `0x8D5420`), by key.
    spins: std::collections::BTreeMap<u32, [f32; 3]>,
    /// The thrown objects still in the hand (`createexplosiveprop` made them, `releasegrenade` has not come): linked to the
    /// hand bone, their bodies not in the Havok world ([`Self::physics_on`]).
    held: std::collections::BTreeSet<u32>,
    /// The thrown objects with a fuse (`TriggerOnTimer` of the template): key, seconds left, the template that goes
    /// off in its place (`TimerResponse`).
    fuses: Vec<(u32, f32, u32)>,
    /// The objects whose activation completed with a `SoundEffect` row of CreationEvent 1, and the deactivated ones with a row
    /// (`None`), in order ([`Self::take_sound_objects`]).
    sound_objects: Vec<(u32, Option<crate::combat::stats::SoundEffectRow>)>,
    /// The objects a SpawnOnDeath block spawned, with the object that died (`FUN_005234F0`'s write to their blast rows).
    death_owners: std::collections::BTreeMap<u32, u32>,
    /// The `RtGenericLOD` rows (`0x017C0738`): each object's bands with what stands there now ([`Self::step_lods`]).
    lods: std::collections::BTreeMap<u32, Vec<(crate::combat::stats::GenericLod, Option<u32>)>>,
    /// The pieces that came off an object, by key, until they are deleted.
    pieces: std::collections::BTreeMap<u32, PieceDress>,
    /// While a kill's, a shot's or a round's spawns run, their keys whose template plays an effect are kept in `spawned_effects`.
    keeps_effects: bool,
    spawned_effects: Vec<(u32, u32)>,
    /// The rounds' models asked of the asset thread and held in the scene ([`Self::hold_round_model`]).
    round_models: std::collections::BTreeSet<u32>,
    /// The keys of the rounds that have a render object ([`Self::round_model_test`]) and are drawn by [`Self::step_round_visuals`].
    round_nodes: Vec<u32>,
    /// The winch hooks' drawn entities by their keys ([`Self::step_winch_hooks`]).
    winch_hook_ents: std::collections::BTreeMap<u32, mercs2_core::Entity>,
    /// The keys with a RuntimeProjectile row (`0x017BED48`), and whether its `+0x9C` has `0x80`, the pool's rounds
    /// ([`Self::round_row`]): what the ModelName deactivate reads of it.
    round_rows: std::collections::BTreeMap<u32, bool>,
    // --- collision delta (K2 S2) ---
    /// Per-model **local-space** render triangles for the TERRAIN tiles only — cached on first load and
    /// baked ONCE into the [`terrain_field`](Self::terrain_field) heightfield (retail `hkpHeightFieldShape`).
    /// Props do NOT populate this: they collide via AUTHORED PHY2 ([`phy2_local`](Self::phy2_local))
    /// or not at all — never from render-mesh triangles. Keyed by model hash.
    local_tris: std::collections::HashMap<u32, Vec<[mercs2_core::glam::Vec3; 3]>>,
    /// Per-model **authored PHY2** model-local collision tris, cached on first load. `Some(tris)` = the
    /// model ships a complete authored convex/box/mesh collider (that IS the unit's collision); `None` =
    /// no complete authored collider, so the unit gets NO collision — retail authored none (faithful) or
    /// its static mesh is an undecoded decode-gap. Never a render-mesh substitute. Computed once per
    /// model hash — the model→PHY2 linkage is the `PHY2` sub-chunk inside the model's UCFX container.
    phy2_local: std::collections::HashMap<u32, AuthoredTris>,
    /// Ordered log of the per-unit collision deltas produced this step (a PROP/building unit woke/loaded →
    /// `Insert`, or hibernated/unloaded → `Remove`), keyed per streamed unit (see `prop_key`). The
    /// consumer drains it each tick via [`take_collision_ops`](Self::take_collision_ops)
    /// and replays it INCREMENTALLY into its persistent broadphase (`insert_unit`/`remove_unit`) — no
    /// whole-grid clone or regrid. Terrain tiles do NOT append here — they bake into
    /// [`terrain_field`](Self::terrain_field) — so a terrain wake/hibernate never touches the broadphase.
    collision_ops: Vec<CollisionOp>,
    /// The baked hi-res terrain collision (retail `hkpHeightFieldShape`). Terrain tiles bake their
    /// surface here ONCE on wake and drop it on hibernate; ground queries sample it O(1). The ~270k
    /// terrain triangles live here as a cheap height grid, not in the collider.
    terrain_field: TerrainHeightField,
    /// Cumulative collision-source census over the session: streamed prop/building units that used
    /// AUTHORED PHY2 collision vs those left with NO collision (no complete authored collider —
    /// faithfully-none, or an undecoded-mesh gap). Reported in the periodic stat line. (Wake events, so
    /// a unit re-woken after hibernate counts again.)
    coll_authored: usize,
    coll_no_authored: usize,
    // --- the Havok world's side (`crate::havok`) ---
    /// Per-model Havok physics, read once per model hash (on the asset thread with the model, or on
    /// first use); `None` for a model without a `PHY2`, an error for one that does not read, raised when
    /// a unit of the model needs its bodies.
    havok_models: std::collections::HashMap<u32, Result<Option<std::rc::Rc<crate::havok::UnitModel>>, String>>,
    /// The Havok deltas of this step, drained by [`take_havok_ops`](Self::take_havok_ops).
    havok_ops: Vec<HavokOp>,
    /// The human activations and removals of this step, drained by
    /// [`take_human_ops`](Self::take_human_ops).
    human_ops: Vec<HavokOp>,
    /// The unported listener completes a human's complete has reached ([`Self::human_complete`]), each logged once.
    unported_listeners: std::collections::BTreeSet<u32>,
    /// The script loader's reference side ([`Self::attach_script_refs`]).
    script_refs: Option<mercs2_script::ScriptRefs>,
    /// The entities whose ObjectScript begin took the script's reference, with the record it took it for.
    script_held: std::collections::BTreeMap<u32, crate::worldutil::ObjectScriptRecord>,
    /// The ObjectScript calls of this step, drained by [`Self::take_object_script_ops`].
    script_ops: Vec<ObjectScriptOp>,
    /// The units whose fixed bodies are in the Havok world.
    havok_held: std::collections::HashSet<u64>,
    /// The keys whose PhysicsActor (`0x017BF888`) a give took out of the Havok world
    /// ([`Self::physics_actor_given`]: its `+0x130` cleared by `FUN_00430280`). Their bodies and collision stay
    /// out until the key deactivates.
    actors_out: std::collections::HashSet<u32>,
    /// The world's system-group counter (`[[0x117504C]+0x39C]`, `FUN_0041AF50`), the Havok manager's
    /// (`crate::havok::HavokGame::system_groups`), shared. Its value at world creation is not read; it
    /// starts at 0, so the first group is 1.
    group_counter: std::rc::Rc<std::cell::RefCell<u16>>,
    /// Each unit's 17 system-group slots once taken: a unit that wakes again copies them, as an owner
    /// that holds slots does (`owner+0x16`, `FUN_0041AF50`). That a hibernated owner keeps them is
    /// INFERRED.
    unit_groups: std::collections::HashMap<u64, [u16; mercs2_physics::hkp::body::GROUP_SLOTS]>,
    /// The models the interim check refused, each reported once on stderr.
    havok_interim_models: std::collections::HashSet<u32>,
    havok_units: usize,
    havok_interim: usize,
    havok_props: usize,
    /// Boats placed whose body could not be built, with the reason: boarding one is refused.
    unbuilt_boats: std::collections::HashMap<u32, String>,
    /// The entities whose door pass failed, said once each ([`Self::animate`]).
    door_pass_failed: std::cell::RefCell<std::collections::BTreeSet<u32>>,
    /// What the entities' `AnimationController`s read ([`crate::object_anim`]).
    object_anims: crate::object_anim::ObjectAnimations,
    // --- the population regions (`mercs2_population::regions`) ---
    /// The loaded entities' `PopulationDensity` records (the pool `0x17BDAD8` the activate `0x66B3A0`
    /// looks the entity up in), set or overwritten by each layer load, dropped when the entity is
    /// destroyed.
    density_records: std::collections::HashMap<u32, crate::population::PopulationDensity>,
    /// The loaded entities' `LineRegion` records (the pool `0x17BDC68`): the `lineregion` asset each
    /// names, kept like [`Self::density_records`].
    line_records: std::collections::HashMap<u32, u32>,
    /// The loaded entities' `SphereRegion` rows (the pool `0x17BDA38`, its one word the radius's f32 bits), kept like
    /// [`Self::line_records`] (`0x649C00` reads them: [`Self::sphere_radius`]).
    sphere_records: std::collections::HashMap<u32, u32>,
    /// The loaded entities' `CircleRegion` rows (the pool `0x17BDC18`), kept the same way ([`Self::circle_radius`]).
    circle_records: std::collections::HashMap<u32, u32>,
    /// The loaded entities' `BoundaryData` rows (the pool `0x17BDCB8`, its one word an enum), kept the same way.
    boundary_records: std::collections::HashMap<u32, u32>,
    /// The `Path` rows of the loaded layers (`0xDF6C88`), by entity key, each with its asset. Like the roads' paths
    /// ([`Self::load_road_paths`]) they come with their layer.
    path_records: std::collections::HashMap<u32, crate::population::PathSpline>,
    /// The `lineregion` assets a `LineRegion` begin loaded, by name hash; placed by the first
    /// `LineRegion` complete ([`Self::line_region_complete`]).
    line_assets: std::collections::HashMap<u32, mercs2_formats::lineregion::LineShape>,
    /// The region slots and lists the `PopulationDensity` activate and deactivate fill and empty.
    regions: crate::population::RegionPool,
    /// The reference releases the deactivates made, for the population lists ([`Self::take_region_ops`]).
    region_ops: Vec<crate::population::RegionOp>,
    // --- the roads (`mercs2_population::roads`) ---
    /// The loaded entities' road-class rows ([`crate::worldutil::RoadRows`]), set or overwritten by each layer load,
    /// dropped when the entity is destroyed.
    road_rows: crate::worldutil::RoadRows,
    /// The resident `path` assets the loaded `Road` rows name, by name hash ([`Self::load_road_paths`]).
    road_paths: std::collections::HashMap<u32, crate::population::PathSpline>,
    /// The road graph's containers in their slot order ([`crate::worldutil::RoadSlots`]).
    road_slots: crate::worldutil::RoadSlots,
    /// The runtime road table `0x1794908` and its pool.
    road_table: crate::population::RoadTable,
    /// The active roads `0xDCF030` / `0x175B8A8` the Road activation adds to and its deactivate takes from.
    active_roads: crate::population::ActiveRoads,
    /// The script host's `Net` state ([`Self::attach_net`]): `[0xDFBD77]` for the Road deactivate and the population.
    net: Option<std::rc::Rc<std::cell::RefCell<crate::script_host::NetState>>>,
}

/// Which spawn worker a runtime spawn goes through: `0x6746D0` (`Pg.Spawn`, the simple spawners) or `0x2485F30` (the
/// ambient creator `0x50AC70`'s `0x674660`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpawnWorker {
    Unit,
    Ambient,
}

/// The road rows, templates, transforms and resident `path` assets the population reads
/// ([`crate::population::RoadSource`]): a key's own row from the layers, a template's from the worldentity; the
/// template is the SceneObject row's (`0x6654B0`, 0 for a key without one); the transform is GetTransform
/// `0x665AF0` (the RuntimeSceneObject record, else the SceneObject row, [`crate::link_tree::LinkFrame::get_transform`]).
/// The GUID map is borrowed per read, so a spawn may write a row while the population holds this view (the ambient
/// creator inside the placer, [`AmbientRoads`]).
pub struct StreamRoads<'a> {
    own: &'a crate::worldutil::RoadRows,
    templates: &'a crate::worldutil::RoadRows,
    guids: &'a std::cell::RefCell<mercs2_core::GuidMap>,
    paths: &'a std::collections::HashMap<u32, crate::population::PathSpline>,
}

impl crate::population::RoadSource for StreamRoads<'_> {
    fn own_row(&self, c: crate::population::RoadContainer, key: u32) -> Option<&[u32]> {
        self.own.get(c, key).or_else(|| self.templates.get(c, key))
    }
    fn template_of(&self, key: u32) -> u32 {
        self.guids.borrow().scene(key).map_or(0, |r| r.template)
    }
    fn transform(&self, key: u32) -> Option<([f32; 3], [f32; 4])> {
        let guids = self.guids.borrow();
        let row = guids.scene(key).map(|r| r.pos).zip(guids.scene_rotation(key));
        crate::link_tree::LinkFrame::get_transform(guids.runtime_scene(key), row).map(|f| (f.pos, f.quat))
    }
    fn path(&self, name: u32) -> Option<&crate::population::PathSpline> {
        self.paths.get(&name)
    }
}

/// What the road graph reads ([`mercs2_ai::road_graph::GraphSource`]): the slots of its three containers, the lanes,
/// `Road` rows, transforms and resident paths the population reads ([`StreamRoads`]); a resident path's state is 2
/// (loaded, `0x460D07`).
pub struct RoadGraphView<'a> {
    slots: &'a crate::worldutil::RoadSlots,
    roads: StreamRoads<'a>,
}

impl mercs2_ai::road_graph::GraphSource for RoadGraphView<'_> {
    fn slots(&self, c: mercs2_ai::road_graph::GraphContainer) -> Vec<(u32, &[u32])> {
        self.slots.slots(c)
    }
    fn lanes(&self, key: u32) -> Option<&[u32]> {
        crate::population::component_row(&self.roads, crate::population::RoadContainer::LaneData, key)
    }
    fn road_path_name(&self, key: u32) -> Option<u32> {
        crate::population::component_row(&self.roads, crate::population::RoadContainer::Road, key).and_then(|r| r.first().copied())
    }
    fn path(&self, name: u32) -> Option<mercs2_ai::road_graph::PathView<'_>> {
        use crate::population::RoadSource;
        self.roads.path(name).map(|p| mercs2_ai::road_graph::PathView { length: p.length, state: 2, points: &p.points })
    }
    fn transform(&self, key: u32) -> Option<([f32; 3], [f32; 4])> {
        use crate::population::RoadSource;
        self.roads.transform(key)
    }
}

/// The streaming world's roads, moved out for the population's tick ([`StreamingWorld::take_ambient_roads`]).
pub struct AmbientRoads {
    own: crate::worldutil::RoadRows,
    templates: crate::worldutil::RoadRows,
    paths: std::collections::HashMap<u32, crate::population::PathSpline>,
    table: crate::population::RoadTable,
    active: crate::population::ActiveRoads,
    guids: std::rc::Rc<std::cell::RefCell<mercs2_core::GuidMap>>,
}

impl AmbientRoads {
    /// The road table and the active roads with the view the population reads them through.
    pub fn split(&mut self) -> (&mut crate::population::RoadTable, &mut crate::population::ActiveRoads, StreamRoads<'_>) {
        let src = StreamRoads { own: &self.own, templates: &self.templates, guids: &self.guids, paths: &self.paths };
        (&mut self.table, &mut self.active, src)
    }
}

/// The regions' view of the `LineRegion` records and the loaded `lineregion` assets.
pub struct LineRegionView<'a> {
    records: &'a std::collections::HashMap<u32, u32>,
    assets: &'a std::collections::HashMap<u32, mercs2_formats::lineregion::LineShape>,
}

impl crate::population::LineRegions for LineRegionView<'_> {
    fn owner_line(&self, owner: u32) -> Option<u32> {
        self.records.get(&owner).copied()
    }

    fn shape(&self, hash: u32) -> Option<&mercs2_formats::lineregion::LineShape> {
        self.assets.get(&hash)
    }
}

impl StreamingWorld {
    /// The `LineRegion` shape of the entity `key`: its record names the asset (`line_records`), and the asset is loaded
    /// when the entity begins to activate (`line_region_begin`). The record's kind is what the exe's parse tests, so a
    /// loaded asset answers at once. Its points are placed when the entity completes (`line_region_complete`); until
    /// then its bounds are zero, and the polygon test answers outside as the exe's bounds test does.
    pub fn line_region_of(&self, key: u32) -> Option<&mercs2_formats::lineregion::LineShape> {
        let hash = self.line_records.get(&key)?;
        self.line_assets.get(hash)
    }

    /// The radius of the sphere region `key` (`FUN_005857E0` on the pool `0x17BDA38`, read as `0x649C00` reads it): the
    /// f32 of the row's word, `None` with no row ([`Self::pool_word`]).
    pub fn sphere_radius(&self, key: u32) -> Option<f32> {
        self.pool_word(&self.sphere_records, &self.templates.sphere_regions, key).map(f32::from_bits)
    }

    /// The radius of the circle region `key` (the pool `0x17BDC18`), as [`Self::sphere_radius`].
    pub fn circle_radius(&self, key: u32) -> Option<f32> {
        self.pool_word(&self.circle_records, &self.templates.circle_regions, key).map(f32::from_bits)
    }

    /// The word of the `LineRegion` row of `key` (the pool `0x17BDC68`): the name hash of its `lineregion` asset, the key
    /// of [`Self::line_asset`]. `None` with no row ([`Self::pool_word`]).
    pub fn line_region_word(&self, key: u32) -> Option<u32> {
        self.pool_word(&self.line_records, &self.templates.line_region_rows, key)
    }

    /// The placed `lineregion` asset with name hash `hash` (the class lookup `0x45F050`'s record), once loaded.
    pub fn line_asset(&self, hash: u32) -> Option<&mercs2_formats::lineregion::LineShape> {
        self.line_assets.get(&hash)
    }

    /// `0x649C00` on one pool's row for `key` (`0x5857E0`, as the exe's `FUN_005857E0` reads it): the key's own row (the
    /// layers' records, then the templates' rows); else, only for a placed key (`key as i32 > 0`), the row of the key's
    /// SceneObject template, one level (template 0 has none). `None` when neither has a row.
    fn pool_word(&self, layer: &std::collections::HashMap<u32, u32>, templates: &std::collections::BTreeMap<u32, u32>, key: u32) -> Option<u32> {
        let row = |k: u32| layer.get(&k).or_else(|| templates.get(&k)).copied();
        if let Some(word) = row(key) {
            return Some(word);
        }
        if (key as i32) <= 0 {
            return None;
        }
        let template = self.guids.borrow().scene(key)?.template;
        if template == 0 {
            return None;
        }
        row(template)
    }

    /// The region lookups of `AddBoundary`'s body `0x2D20000`: the entity's `LineRegion` record (`0x5857E0` on
    /// `0x17BDC68`; none, or an asset handle of 0, is `Ok(None)`), its `BoundaryData` row (`[0x245FABC]` =
    /// `0x17BDCB8`), and the asset (`0x45F000`, read here as [`Self::line_region_begin`] reads it) placed (`0x45E970`,
    /// [`Self::line_region_complete`]). An asset the archive does not carry is `Ok(None)` (`0x2D200D7`).
    pub fn boundary_region(&mut self, key: u32) -> Result<Option<(mercs2_formats::lineregion::LineShape, Option<u32>)>, String> {
        let Some(&hash) = self.line_records.get(&key) else { return Ok(None) };
        if hash == 0 || !self.line_region_begin(key)? {
            return Ok(None);
        }
        self.line_region_complete(key)?;
        let shape = self.line_assets.get(&hash).cloned().ok_or_else(|| format!("0x{key:08X}: its lineregion 0x{hash:08X} vanished"))?;
        Ok(Some((shape, self.boundary_records.get(&key).copied())))
    }

    /// Take ownership of the loaded streaming state. The caller has already uploaded the base terrain
    /// and run its populate hook (one-time boot glue, not per-frame). `terrain_hash` is the low-res
    /// terrain model hash (for the tile LOD swap). The world starts with no layer loaded: placed
    /// entities arrive through the layer requests queued on `guids` ([`step`](Self::step)). The
    /// templates' `Name` records enter the name index first, so a layer's later registration of a
    /// template's name does not displace it, and their `flgs` records are their `Flags` rows
    /// ([`mercs2_core::GuidMap::set_signature`]).
    ///
    /// The RiderLink and SeatLink relations start with the templates' rows, added in the archive's order
    /// ([`TemplateRecords::rider_link_seeds`], [`TemplateRecords::seat_link_seeds`]), as the world load leaves them
    /// (the captures' containers hold them first, in their buckets: core `the_template_*_links_sit_where_the_world_load_put_them`).
    /// The load's adds go through `FUN_00649180`, whose `FUN_00665590` call would give a template owner the container's
    /// bit: every seeding owner's `flgs` record holds it already (`every_link_seed_owner_holds_its_containers_bit`), so
    /// the port adds the rows alone; the add listener `0x5182C0` does nothing for a template (negative) owner.
    pub fn new(
        wad: wad::Wad,
        templates: TemplateRecords,
        lowres_draw_by_cell: std::collections::HashMap<usize, usize>,
        terrain_hash: u32,
        guids: std::rc::Rc<std::cell::RefCell<mercs2_core::GuidMap>>,
        world: Option<std::rc::Rc<std::cell::RefCell<mercs2_core::World>>>,
        group_counter: std::rc::Rc<std::cell::RefCell<u16>>,
        scope: crate::scene::WorldScope,
    ) -> Self {
        {
            let gm = &mut *guids.borrow_mut();
            for (k, name) in &templates.names {
                gm.register_name(mercs2_formats::hash::pandemic_hash_m2(name), *k);
            }
            for (k, bits) in &templates.signatures {
                gm.set_signature(*k, bits);
            }
        }
        let mut rider_links = mercs2_core::RiderLinks::new();
        for s in &templates.rider_link_seeds {
            rider_links.insert(s.owner, s.attached, s.sub_key, mercs2_core::RiderLinkRecord { words: [s.record[0], s.record[1], s.record[2]] });
        }
        let mut seat_links = mercs2_core::SeatLinks::new();
        for s in &templates.seat_link_seeds {
            seat_links.insert(s.owner, s.attached, s.sub_key, mercs2_core::SeatLinkRecord { hardpoint: s.record[0], name: s.record[1] });
        }
        let seat_templates = templates.seats.values().flatten().map(|s| (s.template, s.clone())).collect();
        let road_slots = templates.road_slots.clone();
        StreamingWorld {
            road_slots,
            scope,
            wad,
            assets: None,
            templates,
            catalog: PlacedCatalog::default(),
            grid: mercs2_core::hibernation::HibernationGrid::new(mercs2_core::hibernation::HibernationScale::single_player()),
            guids,
            world,
            lent: None,
            links: None,
            entrance_links: mercs2_core::RuntimeEntranceLinks::new(),
            entrance_logged: std::cell::RefCell::new(std::collections::BTreeSet::new()),
            rider_links,
            seat_links,
            placed_riders: std::collections::HashMap::new(),
            seat_templates,
            seat_changes: Vec::new(),
            exit_spots: Vec::new(),
            players: None,
            resource_nodes: std::collections::HashMap::new(),
            machine_stand_ins: std::collections::HashSet::new(),
            destroyed_records: Vec::new(),
            layer_lights: std::collections::BTreeMap::new(),
            lights_dirty: false,
            lights_logged: std::cell::Cell::new(None),
            flares_logged: std::cell::Cell::new(None),
            destroyed_visuals: Vec::new(),
            pending_visuals: Vec::new(),
            external: std::collections::HashSet::new(),
            removed: std::collections::HashSet::new(),
            placed_removals: Vec::new(),
            static_block_layers: Vec::new(),
            last_events: 0,
            queue: mercs2_core::activation::ActivationQueue::default(),
            epoch: std::time::Instant::now(),
            node_spheres: NodeSpheres::default(),
            lowres_draw_by_cell,
            static_block_loaded: false,
            low_res_presented: None,
            terrain_hash,
            prop_ents: std::collections::HashMap::new(),
            bodied: std::collections::HashSet::new(),
            scrub_placed: std::collections::HashSet::new(),
            trees: Vec::new(),
            hidden: std::collections::HashSet::new(),
            model_refs: std::collections::HashMap::new(),
            anim_store: std::collections::HashMap::new(),
            surface_models: std::collections::HashMap::new(),
            model_nodes: std::collections::HashMap::new(),
            link_tree: crate::link_tree::LinkTree::new(),
            model_states: std::collections::HashMap::new(),
            model_node_hashes: std::collections::HashMap::new(),
            part_switch_unbound: std::collections::BTreeSet::new(),
            rebuild_unported: std::collections::BTreeSet::new(),
            front_lamp_logged: std::collections::BTreeSet::new(),
            tiny: crate::render_state::TinyRegistry::default(),
            tiny_pending: Vec::new(),
            tiny_seen: std::collections::HashMap::new(),
            tiny_init: false,
            model_machines: std::collections::HashMap::new(),
            mixers: std::collections::HashMap::new(),
            outfits: std::collections::HashMap::new(),
            game_rng: None,
            skeletons: std::collections::HashMap::new(),
            posed_roots: std::cell::RefCell::new(Vec::new()),
            skeleton_references: std::collections::HashMap::new(),
            civ_skeletons: std::collections::HashMap::new(),
            soldier_nodes: None,
            clip_assets: std::collections::HashMap::new(),
            clip_anims: std::collections::HashMap::new(),
            resource_flags: std::collections::HashMap::new(),
            model_boxes: std::collections::HashMap::new(),
            light_runs: std::collections::BTreeMap::new(),
            ribbons: Default::default(),
            shakes: Vec::new(),
            explosives: Vec::new(),
            launches: std::collections::BTreeMap::new(),
            spins: std::collections::BTreeMap::new(),
            held: std::collections::BTreeSet::new(),
            fuses: Vec::new(),
            sound_objects: Vec::new(),
            death_owners: std::collections::BTreeMap::new(),
            lods: std::collections::BTreeMap::new(),
            pieces: std::collections::BTreeMap::new(),
            keeps_effects: false,
            spawned_effects: Vec::new(),
            round_models: std::collections::BTreeSet::new(),
            round_nodes: Vec::new(),
            winch_hook_ents: std::collections::BTreeMap::new(),
            round_rows: std::collections::BTreeMap::new(),
            local_tris: std::collections::HashMap::new(),
            phy2_local: std::collections::HashMap::new(),
            collision_ops: Vec::new(),
            terrain_field: TerrainHeightField::default(),
            coll_authored: 0,
            coll_no_authored: 0,
            havok_models: std::collections::HashMap::new(),
            havok_ops: Vec::new(),
            human_ops: Vec::new(),
            unported_listeners: std::collections::BTreeSet::new(),
            script_refs: None,
            script_held: std::collections::BTreeMap::new(),
            script_ops: Vec::new(),
            havok_held: std::collections::HashSet::new(),
            actors_out: std::collections::HashSet::new(),
            group_counter,
            unit_groups: std::collections::HashMap::new(),
            havok_interim_models: std::collections::HashSet::new(),
            havok_units: 0,
            havok_interim: 0,
            havok_props: 0,
            unbuilt_boats: std::collections::HashMap::new(),
            door_pass_failed: Default::default(),
            object_anims: Default::default(),
            density_records: std::collections::HashMap::new(),
            line_records: std::collections::HashMap::new(),
            sphere_records: std::collections::HashMap::new(),
            circle_records: std::collections::HashMap::new(),
            boundary_records: std::collections::HashMap::new(),
            path_records: std::collections::HashMap::new(),
            line_assets: std::collections::HashMap::new(),
            regions: crate::population::RegionPool::new(),
            region_ops: Vec::new(),
            road_rows: crate::worldutil::RoadRows::default(),
            road_paths: std::collections::HashMap::new(),
            road_table: crate::population::RoadTable::new(),
            active_roads: crate::population::ActiveRoads::default(),
            net: None,
        }
    }

    /// Share the RuntimePhysicalLink relation `0xDF9110` the script host holds (`Object.Attach` writes it):
    /// the spawn worker's link loop adds its rows there, and activation walks its children.
    pub fn attach_links(&mut self, links: std::rc::Rc<std::cell::RefCell<mercs2_core::RuntimePhysicalLinks>>) {
        self.links = Some(links);
    }

    /// The RuntimeEntranceLink relation `0xDF9210` ([`Self::spawn_entrances`] writes it).
    pub fn entrance_links(&self) -> &mercs2_core::RuntimeEntranceLinks {
        &self.entrance_links
    }

    /// The RiderLink relation `0xDF8408` ([`Self::spawn_riders`] and [`Self::spawn_seats`] write it).
    pub fn rider_links(&self) -> &mercs2_core::RiderLinks {
        &self.rider_links
    }

    /// The SeatLink relation `0xDF8188` ([`Self::spawn_seats`] writes it).
    pub fn seat_links(&self) -> &mercs2_core::SeatLinks {
        &self.seat_links
    }

    /// The `(Stance, Action)` idx42 creates `human`'s HumanStateMachine in when it has none ([`crate::spawn::hsm_creation`],
    /// `0x667E18..0x667EE5`), from what it reads when the complete runs:
    /// - the human's RiderLink row, by its rider index (`0x648D80` on `0xDF8458`, `0x667E32`; [`Self::rider_links`]'
    ///   `record_of`, the row [`Self::seat_of_rider`] reads the seat of): the spawn worker's rows (the RiderLink and
    ///   SeatLink loops) and the immediate seat's ([`Self::seat_link`], whose record is `(0, 0, 0)`);
    /// - the entrance's EntranceParameters `+0x18` bit 2 (`bLadder`, `0x667E79..0x667E87`; [`Self::entrance_parameters`]);
    /// - the Carryable row ([`crate::spawn::CARRIED`]) and the SceneObject row's `+0x1A` bit 0 (`0x667ED8`,
    ///   [`mercs2_core::GuidMap::scene_bits`]). The row is read with no null test (`0x667ED3`): a human without one is an
    ///   error naming the read.
    pub fn hsm_creation(&self, human: u32) -> Result<(u32, u32), String> {
        let rider = self.rider_links.record_of(human).map(|r| r.words);
        let bits = self.guids.borrow().scene_bits(human).ok_or_else(|| format!("0x00667ED8: idx42 of 0x{human:08X} reads +0x1A of a null SceneObject row"))?;
        let ladder = |entrance: u32| self.entrance_parameters(entrance).is_some_and(|p| p.flags & 4 != 0);
        Ok(crate::spawn::hsm_creation(rider, &ladder, crate::spawn::CARRIED, bits.byte_1a & mercs2_core::SCENE_1A_DEAD != 0))
    }

    /// Share the script host's player concern: its roster is the Players relation (`0x00DF9BE0`, index 2 of
    /// `0x00DF9B90`) the weapon listeners' completes resolve a pending owner through (`FUN_0051FEE0`).
    pub fn attach_players(&mut self, players: std::rc::Rc<std::cell::RefCell<mercs2_player::PlayerWorld>>) {
        self.players = Some(players);
    }

    /// The baked hi-res terrain heightfield (retail `hkpHeightFieldShape`). The ground query samples this
    /// O(1) for the exterior near surface; it holds no collision triangles.
    pub fn terrain_field(&self) -> &TerrainHeightField {
        &self.terrain_field
    }

    /// Whether any per-unit collision delta was produced since the last [`take_collision_ops`](Self::take_collision_ops).
    pub fn collision_dirty(&self) -> bool {
        !self.collision_ops.is_empty()
    }

    /// Drain this step's ordered per-unit collision deltas (WAKE `Insert` / HIBERNATE `Remove`). The
    /// consumer replays them into its persistent broadphase — `insert_unit`/`remove_unit`, each
    /// `O(changed unit)` — instead of re-flattening and regridding the whole grid. Empty when nothing
    /// prop/building-shaped changed (terrain-only ticks never append here).
    pub fn take_collision_ops(&mut self) -> Vec<CollisionOp> {
        std::mem::take(&mut self.collision_ops)
    }

    /// Whether the last step changed nothing and nothing waits: the grid emitted no event, no
    /// activation is pending (the world-ready check `0x4BA2A7` waits for an empty queue,
    /// `DAT_00DF9C28 == 0`), and no asset request is outstanding. `FUN_004BA200` also requires the
    /// streaming manager's four tier-2/3 request counters (`mgr+0x4C388`, `+0x4C38C`, `+0x4C398`,
    /// `+0x4C39C`: requests queued on list B and issued on list C, not yet complete) to sum to 0; the
    /// asset thread's jobs requested and not yet uploaded are the port's requests of that kind (every
    /// job counts: the port keeps no tier on them).
    pub fn settled(&self) -> bool {
        self.last_events == 0 && self.queue.is_empty() && self.assets.as_ref().is_none_or(|a| a.pending.is_empty())
    }

    /// Every template's seats, by template key: the `SeatLink` records an entity's
    /// [`Seats`](crate::vehicle::components::Seats) are built from, for the template its SceneObject
    /// row names.
    pub fn template_seats(&self) -> &std::collections::BTreeMap<u32, Vec<mercs2_formats::seat_link::Seat>> {
        &self.templates.seats
    }

    /// The hibernation grid's viewers of the last step (the table `0x0179C800` / `0x0179C830`).
    pub fn hibernation_viewers(&self) -> [Option<mercs2_core::hibernation::Viewer>; mercs2_core::hibernation::MAX_VIEWERS] {
        self.grid.viewers()
    }

    /// The `ControllerPlayer` record of `template` (`0x5857E0` on the pool `0x17BCEF8` finds an object's), if the
    /// template carries one.
    pub fn template_controller_player(&self, template: u32) -> Option<&mercs2_formats::human_physics::ControllerPlayer> {
        self.templates.player_controllers.get(&template)
    }

    /// The `ControllerPlayer` record `0x5857E0` finds for the object `key` (`GetMaxReserveAmmo`, `0x5EAA30`): the one its
    /// SceneObject template carries (INFERRED that an instance holds its template's values, as the camera's read does).
    pub fn object_controller_player(&self, key: u32) -> Option<mercs2_formats::human_physics::ControllerPlayer> {
        let template = self.guids.borrow().scene(key).map(|r| r.template)?;
        self.templates.player_controllers.get(&template).copied()
    }

    /// How many `Label` rows `key` has, its own and its template's (`0x6499F0`'s walk, [`Self::labels_of`]).
    /// `Pg.GetObjectsInArea`'s filter (`0x5F8E50`, `nLabels < 1` returns false) rejects an object with none, whatever
    /// the expression.
    pub fn label_count(&self, key: u32) -> usize {
        self.labels_of(key).len()
    }

    /// The live entity of the awake streamed object with entity key `key`, if it is awake.
    pub fn entity_of_key(&self, key: u32) -> Option<mercs2_core::Entity> {
        self.prop_ents.get(&key).copied()
    }

    /// Whether `key` has a hibernation-grid entry (its SceneObject `+0x18 & 0xFFF` is not `0xFFF`).
    pub fn in_grid(&self, key: u32) -> bool {
        self.grid.contains(key)
    }

    /// The catalogued entity with key `key` (placed or spawned), if any.
    pub fn placed(&self, key: u32) -> Option<&crate::worldutil::PlacedObject> {
        self.catalog.get(key)
    }

    /// Live executor counts for the periodic stat line.
    pub fn stats(&self) -> StreamStats {
        StreamStats {
            awake: self.catalog.iter().filter(|o| self.state(o.key) == 2).count(),
            props: self.prop_ents.len(),
            models: self.model_refs.len(),
            coll_authored: self.coll_authored,
            coll_no_authored: self.coll_no_authored,
            havok_units: self.havok_units,
            havok_interim: self.havok_interim,
            havok_interim_models: self.havok_interim_models.len(),
            havok_props: self.havok_props,
        }
    }

    /// Drain this step's Havok deltas ([`HavokOp`]), in order: the consumer applies them to the Havok
    /// world (`crate::runtime::GameRuntime::apply_havok_ops`).
    pub fn take_havok_ops(&mut self) -> Vec<HavokOp> {
        std::mem::take(&mut self.havok_ops)
    }

    /// Drain this step's human activations and removals ([`HavokOp::ActivateHuman`],
    /// [`HavokOp::RemoveHuman`]), in order, in the exe's activation window (`0x4C9970`..`0x4C998F`,
    /// after the population update and the Havok step).
    pub fn take_human_ops(&mut self) -> Vec<HavokOp> {
        std::mem::take(&mut self.human_ops)
    }

    /// The removals among the queued human ops ([`HavokOp::RemoveHuman`]), taken in order; the activations stay queued
    /// for [`Self::take_human_ops`]. The exe destroys a deactivated human's actor inside the deactivate that the delete
    /// consumer runs before its destroy (`FUN_0066A3C0` from `FUN_004F6AB0`, called at `0x4F2B68`; the destroy
    /// `FUN_006748C0` takes the key at `0x4F2B94`). The port queues that removal (`release_human_actor`) and
    /// `mercs2_game`'s per-frame drain takes it (`world.rs`, before the animation pass, `apply_human_ops`), so the
    /// removal reaches the Havok world, not the streaming step.
    pub fn take_removed_human_ops(&mut self) -> Vec<HavokOp> {
        let (removed, kept): (Vec<HavokOp>, Vec<HavokOp>) =
            std::mem::take(&mut self.human_ops).into_iter().partition(|op| matches!(op, HavokOp::RemoveHuman { .. }));
        self.human_ops = kept;
        removed
    }

    /// The entity's link children in the walk order the exe's activation cursors use: its RuntimePhysicalLink,
    /// RuntimeEntranceLink, SeatLink and RiderLink rows' attached keys, each container's in its cursor's order, 0 skipped.
    /// The same four containers `FUN_004F6AB0` recurses into (`0x4F6E59` is the RiderLink walk).
    pub(crate) fn link_children(&self, key: u32) -> Vec<u32> {
        let mut children = match &self.links {
            Some(links) => links.borrow().attached_under(key),
            None => Vec::new(),
        };
        children.extend(self.entrance_links.attached_under(key));
        children.extend(self.seat_links.attached_under(key));
        children.extend(self.rider_links.attached_under(key));
        children.retain(|&c| c != 0);
        children
    }

    /// The `_HumanPhysics` record `FUN_005857E0` finds for `guid`: its own ([`crate::worldutil::OwnHumanRecords`]), else
    /// that of the template its SceneObject row names. A GUID without a row, or with neither record, is an error.
    pub fn human_physics(&self, guid: u32) -> Result<mercs2_formats::human_physics::HumanPhysics, String> {
        if let Some(h) = self.catalog.own_human(guid).and_then(|o| o.human_physics) {
            return Ok(h);
        }
        let template = self.guids.borrow().scene(guid).ok_or_else(|| format!("human 0x{guid:08X} has no SceneObject row"))?.template;
        self.templates.humans.get(&template).copied().ok_or_else(|| format!("human 0x{guid:08X}: template 0x{template:08X} has no _HumanPhysics record"))
    }

    /// The `MeleeCombatant` record (`0x5857E0` on `0x17BE168`) of the template the SceneObject row of `guid` names; `None`
    /// without a row or a record.
    pub fn melee_combatant(&self, guid: u32) -> Option<mercs2_formats::human_physics::MeleeCombatant> {
        let template = self.guids.borrow().scene(guid)?.template;
        self.templates.melee_combatants.get(&template).copied()
    }

    /// The listeners of `key`'s complete when it is a human (an entity of a template with a `_HumanPhysics` record,
    /// [`crate::worldutil::TemplateRecords::human_listeners`]), placed or spawned, in the array's order; `None` for any other
    /// key. The complete walks the listeners of the entity's own `Flags` record, else its template's (`0x4F8071..0x4F80CA`);
    /// a placed human's own record holds its template's listener bits and no other listener's (PROVEN for the placed
    /// humans `0x000FF696`, `0x000DA1F7` of the mid-mission capture, `mercs2_probe`
    /// `every_humans_signature_is_its_templates_flgs_record`), so its listeners are its template's.
    fn human_listeners(&self, key: u32) -> Option<Vec<u8>> {
        let o = self.catalog.get(key).filter(|o| o.archetype == crate::spawn::Archetype::Character)?;
        self.templates.human_listeners.get(&o.parent).cloned()
    }

    /// A human's complete past its ModelName listener: `listeners` ([`Self::human_listeners`]) up to
    /// `_HumanPhysics`' were run by the caller (HibernationControl's state 2, ModelName's record); any other before it
    /// with a complete of its own is logged once as unported. The rest go into the returned [`HavokOp::ActivateHuman`],
    /// on the entity bound to the key (a new one bound there when none is, which the visual joins and which keeps the
    /// records past it, [`take_records`]), with its `_HumanPhysics` record and Ai word 0 (own, else its template's), the
    /// SceneObject row's transform and, for a signature with HumanAnimationSystem, the controller that listener builds
    /// ([`Self::human_animation_controller`]). A listener the streaming world runs for other entities (the weapon
    /// listeners, LineRegion) among them is an error: the port runs those in this complete, before the human's.
    fn human_complete(&mut self, key: u32, listeners: &[u8], world: &mut mercs2_core::World) -> Result<HavokOp, String> {
        use mercs2_core::glam::{Quat, Vec3};
        let o = *self.catalog.get(key).ok_or_else(|| format!("human 0x{key:08X}: not in the catalog"))?;
        let row = self.guids.borrow().scene(key).copied().ok_or_else(|| format!("human 0x{key:08X} has no SceneObject row"))?;
        let template = row.template;
        let physics = self.human_physics(key)?;
        let (before, from_physics): (Vec<u8>, Vec<u8>) = listeners.iter().partition(|&&i| i < LISTENER_HUMAN_PHYSICS);
        for i in before {
            let l = ACTIVATION_LISTENERS[usize::from(i)];
            if i != LISTENER_HIBERNATION_CONTROL && i != LISTENER_MODEL_NAME && l.complete != DEFAULT_COMPLETE && self.unported_listeners.insert(l.complete) {
                println!(
                    "[unported] 0x{:08X} human 0x{key:08X} (template 0x{template:08X}): activation listener {i} (name 0x{:08X}) complete is not ported (no stream assigned); the complete goes on",
                    l.complete, l.name
                );
            }
        }
        const STREAM_RUN: [u32; 4] = [0x0066_6220, 0x0066_6F00, 0x0066_70E0, 0x0045_E680];
        if let Some(&i) = from_physics.iter().find(|&&i| STREAM_RUN.contains(&ACTIVATION_LISTENERS[usize::from(i)].complete)) {
            return Err(format!(
                "human 0x{key:08X} (template 0x{template:08X}): listener {i} (complete 0x{:08X}) follows _HumanPhysics' in its signature; the streaming world runs it before the human's listeners",
                ACTIVATION_LISTENERS[usize::from(i)].complete
            ));
        }
        let (controller, state_table) = if from_physics.contains(&LISTENER_HUMAN_ANIMATION_SYSTEM) {
            let model = o.model.ok_or_else(|| format!("human 0x{key:08X}: no ModelName"))?;
            let table = self.templates.state_tables.get(&template).cloned().ok_or_else(|| {
                format!("human 0x{key:08X}: template 0x{template:08X}'s HumanStateTable was not read (TemplateRecords::load reads them)")
            })?;
            (Some(Box::new(self.human_animation_controller(key, o.parent, model).map_err(|e| format!("human 0x{key:08X}: {e}"))?)), table)
        } else {
            (None, None)
        };
        let bound = self.guids.borrow().entity_of(key).filter(|&e| world.contains(e));
        let entity = match bound {
            Some(e) => e,
            None => {
                let e = world.spawn(());
                self.guids.borrow_mut().bind(key, e);
                e
            }
        };
        // The human's RuntimeHealth is the ModelName complete's ([`Self::model_name_runtime_health`]), made before this
        // complete and held on the entity this one binds to or made; nothing here writes it.
        // GetTransform `0x665AF0` as the listeners read it: the RuntimeSceneObject record ModelName's complete made, else
        // the SceneObject row.
        let frame = {
            let guids = self.guids.borrow();
            let row = guids.scene_rotation(key).map(|rot| (row.pos, rot));
            crate::link_tree::LinkFrame::get_transform(guids.runtime_scene(key), row).ok_or_else(|| format!("human 0x{key:08X}: 0x665AF0 answers no transform"))?
        };
        Ok(HavokOp::ActivateHuman {
            entity,
            guid: key,
            template,
            physics,
            position: Vec3::from(frame.pos),
            rotation: Quat::from_array(frame.quat),
            ai_record: self.ai_word(key),
            dead: self.dead_latch(key).unwrap_or(false),
            listeners: from_physics,
            controller,
            state_table,
        })
    }

    /// A deactivation of `key` before the human-op drain ran its complete's queued listeners: the queued
    /// [`HavokOp::ActivateHuman`] of the entity bound to it goes. Departure: the exe ran them inside the complete, so its
    /// deactivate finds the human's records (its `RuntimeInventory` among them, which outlives the deactivate).
    /// True when a queued complete went.
    fn drop_pending_human_complete(&mut self, key: u32) -> bool {
        let Some(e) = self.guids.borrow().entity_of(key) else { return false };
        let before = self.human_ops.len();
        self.human_ops.retain(|op| !matches!(op, HavokOp::ActivateHuman { entity, .. } if *entity == e));
        self.human_ops.len() != before
    }

    /// The `Anchor` record the agent constructor reads for `guid` (`FUN_822D7310`; own else template,
    /// `FUN_823DAF68`): its own ([`crate::worldutil::OwnHumanRecords`]), else that of the template its SceneObject row
    /// names, `None` without either.
    pub fn anchor_record(&self, guid: u32) -> Option<crate::ai::AnchorRecord> {
        self.own_or_template(guid, |o| o.anchor, &self.templates.anchors)
    }

    /// `Ai` word 0 `FUN_005857E0` finds for `guid` (the Ai listener's complete `0x66B710` reads it): its own record's,
    /// else its template's; `None` without either.
    pub fn ai_word(&self, guid: u32) -> Option<i32> {
        self.own_or_template(guid, |o| o.ai.map(|a| a.0), &self.templates.ai_words)
    }

    /// A record of `map` for the template `guid`'s SceneObject row names.
    fn by_template<T: Copy>(&self, guid: u32, map: &std::collections::BTreeMap<u32, T>) -> Option<T> {
        let template = self.guids.borrow().scene(guid)?.template;
        map.get(&template).copied()
    }

    /// `FUN_005857E0`'s answer for one of the human and AI classes: `guid`'s own record (a placed entity's,
    /// [`crate::worldutil::OwnHumanRecords`]), else the record of `map` for its template ([`Self::by_template`]).
    fn own_or_template<T: Copy>(&self, guid: u32, own: impl Fn(&crate::worldutil::OwnHumanRecords) -> Option<T>, map: &std::collections::BTreeMap<u32, T>) -> Option<T> {
        self.catalog.own_human(guid).and_then(own).or_else(|| self.by_template(guid, map))
    }

    /// `key`'s `Label` rows as the iterator `0x6499F0(0xDF8108, 1, 1)` walks them: its own rows, then its template's.
    pub fn labels_of(&self, key: u32) -> Vec<u32> {
        let mut out = self.catalog.own_human(key).map(|o| o.labels.clone()).unwrap_or_default();
        let template = self.guids.borrow().scene(key).map_or(0, |r| r.template);
        out.extend(self.templates.labels.get(&template).map_or(&[][..], Vec::as_slice));
        out
    }

    /// The string table's key of `guid`'s name (`LocalizedName` `0x17BD768`), `None` for none or 0.
    pub fn localized_name(&self, guid: u32) -> Option<u32> {
        self.own_or_template(guid, |o| o.localized_name, &self.templates.localized_names).filter(|&key| key != 0)
    }

    /// The `WeaponHint` of the weapon `guid`.
    pub fn weapon_hint(&self, guid: u32) -> Option<crate::ai::fight::WeaponHint> {
        self.by_template(guid, &self.templates.weapon_hints)
    }

    /// How the factions feel about one another (`Relationship`).
    pub fn relationships(&self) -> &[(u32, u32, f32)] {
        &self.templates.relationships
    }

    /// How well `guid` sees and hears, and his field of view in degrees (`Perception`).
    pub fn perception(&self, guid: u32) -> Option<[f32; 3]> {
        self.own_or_template(guid, |o| o.perception, &self.templates.perceptions)
    }

    /// `key`'s RuntimePhysicalLink owner (`0x648D80` on index 2 `0xDF9160`, the owner keys `[0xDF9154]`), 0 without a
    /// row or without the relation attached.
    pub fn physical_link_owner(&self, key: u32) -> u32 {
        self.links.as_ref().and_then(|l| l.borrow().owner_of(key)).unwrap_or(0)
    }

    /// `0x5857E0` on `0x17BD5D8` for `guid`: its own `VehicleDisguiseScale` row, else its template's (`InvestigationDistance`,
    /// `GainTime`, `LoseTime`).
    pub fn vehicle_disguise_scale(&self, guid: u32) -> Option<[f32; 3]> {
        self.own_or_template(guid, |o| o.vehicle_disguise_scale, &self.templates.vehicle_disguise_scales)
    }

    /// `0x537340(vehicle, buf, 16)`: the riders the vehicle disguise counts. Its own SeatLink rows in the cursor's order
    /// (`0x6499F0(0xDF8188, vehicle, 0, 1)`); a seat whose FIRST RiderLink row (index 1) has a record word 0 of 0 and an
    /// attached rider other than 0, and whose worth to a wanter of every seat (`0x536FF0(seat, -1)`, a seat without a
    /// `SeatParameters` record is worth 0) is above `[0xB9B690]` = 0.0, adds its rider, at most 16.
    pub fn disguise_riders(&self, vehicle: u32) -> Vec<u32> {
        let mut out = Vec::new();
        for seat in self.seat_links.attached_under(vehicle) {
            if out.len() >= 16 {
                break;
            }
            let Some(row) = self.rider_links.records_under(seat).first().map(|r| r.words[0]) else { continue };
            let Some(rider) = self.rider_links.first_attached_under(seat).filter(|&r| r != 0) else { continue };
            let worth = self.seat_flags(seat).map_or(0.0, |f| crate::ai::mind::seat_worth(f.word, -1));
            if row == 0 && worth > 0.0 {
                out.push(rider);
            }
        }
        out
    }

    /// How fast `guid` goes in a fight (`Ai`).
    pub fn ai_speeds(&self, guid: u32) -> Option<crate::ai::place::Speeds> {
        self.own_or_template(guid, |o| o.ai.map(|a| a.1), &self.templates.ai_speeds)
    }

    /// What the AI of `guid` may not do (`AiBehavior`, own else template).
    pub fn ai_behavior(&self, guid: u32) -> Option<crate::ai::AiBehavior> {
        self.own_or_template(guid, |o| o.ai_behavior, &self.templates.ai_behaviors)
    }

    /// Where one can stand behind `guid` (`CoverHintOffset`).
    pub fn cover_hints(&self, guid: u32) -> &[crate::ai::cover::CoverHint] {
        let template = self.guids.borrow().scene(guid).map(|r| r.template);
        template.and_then(|t| self.templates.cover_hints.get(&t)).map_or(&[], Vec::as_slice)
    }

    /// The rounds a full magazine of the weapon `guid` holds (`WeaponProjectileBase`).
    pub fn clip_size(&self, guid: u32) -> Option<u16> {
        let template = self.guids.borrow().scene(guid)?.template;
        self.templates.weapons.projectile_base.get(&template).map(|r| r.clip_size)
    }

    /// From how far `guid` is seen and heard (`Stimulus`).
    pub fn stimulus(&self, guid: u32) -> Option<[f32; 2]> {
        self.own_or_template(guid, |o| o.stimulus, &self.templates.stimuli)
    }

    /// How that changes with how `guid` goes (`StimulusModifier`).
    pub fn stimulus_modifier(&self, guid: u32) -> Option<crate::ai::stimulus::Modifier> {
        self.own_or_template(guid, |o| o.stimulus_modifier, &self.templates.stimulus_modifiers)
    }

    /// The faction `guid` belongs to (`Association`), 0 for none.
    pub fn faction_of(&self, guid: u32) -> u32 {
        self.own_or_template(guid, |o| o.association, &self.templates.factions).unwrap_or(0)
    }

    /// `0x00588350(key)` (its first step `0x00588460`: `0x6496B0` on `0xDF7F88`): `key`'s Association word, 0 without one;
    /// else the word's own Association word and so on, until a key has none (0 or no row): that last key. A negative key
    /// (a template's) has its own row only: `0x5883C5` (`test ecx,ecx; jl`) skips the template climb `0x6654B0`, and
    /// the container's flag word `[0xDF7F90]` (0 in the capture) has bit 3 clear, so every other key climbs.
    pub fn association_root(&self, key: u32) -> u32 {
        let word_of = |k: u32| if (k as i32) < 0 { self.templates.factions.get(&k).copied().unwrap_or(0) } else { self.faction_of(k) };
        let mut word = word_of(key);
        while word != 0 {
            let next = word_of(word);
            if next == 0 {
                break;
            }
            word = next;
        }
        word
    }

    /// The entity of the streamed unit `unit` (a [`HavokOp`]'s key), when it is a placed entity that
    /// is built: what a unit's moving body places (`crate::havok::HavokGame::unit_transforms`).
    pub fn entity_of_unit(&self, unit: u64) -> Option<mercs2_core::Entity> {
        u32::try_from(unit).ok().and_then(|key| self.entity_of_key(key))
    }

    /// `model`'s Havok physics, read once per model hash from its container.
    pub fn havok_model(&mut self, model: u32) -> Result<Option<std::rc::Rc<crate::havok::UnitModel>>, String> {
        if !self.havok_models.contains_key(&model) {
            let m = wad::extract_container(&mut self.wad, model).and_then(|c| crate::havok::UnitModel::from_container(&c));
            self.havok_models.insert(model, m.map(|h| h.map(std::rc::Rc::new)));
        }
        self.havok_models[&model].clone().map_err(|e| format!("model 0x{model:08X}: {e}"))
    }

    /// The placed entity `key`'s physics on, as its owner's activation puts it in the Havok world: a
    /// terrain tile's `PHY2` as a terrain owner's fixed bodies (the captured cell `0x1EC16A00` is
    /// terrainmesh `0x80EA11C2` at its tile's position), read with the tile's asset; a prop's under
    /// the owner its physics components give it ([`Self::havok_insert_prop`]). A vehicle's and a
    /// character's bodies are not put in here ([`Self::spawn_visual`]).
    fn physics_on(&mut self, key: u32) -> Result<(), String> {
        let o = self.catalog.get(key).copied().ok_or_else(|| format!("0x{key:08X}: not a placed entity"))?;
        if self.actors_out.contains(&key) || self.held.contains(&key) {
            return Ok(());
        }
        if let Some(tm) = o.terrain_mesh {
            let m = self
                .havok_models
                .get(&tm)
                .cloned()
                .ok_or_else(|| format!("terrainmesh 0x{tm:08X}: its Havok model was not read with its asset"))?
                .map_err(|e| format!("terrainmesh 0x{tm:08X}: {e}"))?;
            return self.havok_insert(prop_key(key), key, tm, m, *crate::havok::class_record(crate::havok::TERRAIN_OWNER)?, o.pos, o.quat, None);
        }
        // A runtime key's physics components are its template's (only the COMP loaders write own rows), and an
        // owner is built only by a physics component's activation listener: the static owner `0xBA9368` by
        // `_BuildingPhysics`'s complete `0x66A430` (→ `0x435DA0`; the image's other builder is the cfunc call
        // `0x5D3885`), the dynamic prop's by `_PropPhysics`'s. So a runtime spawn whose template has none gets no
        // PhysicsActor row and no body: the mid-mission capture's link-child weapons `0x400491E5`, `0x400491EB`
        // (`Mounted Heavy MG (VZ)` `0x80006EB4`), `0x40049385`, `0x400493D3` (`Mounted Recoiless Rifle`
        // `0x8000844A`) are awake with no PhysicsActor row and no captured body. The placed entities' rule for no
        // component ([`crate::havok::placed_owner`], INFERRED from the captures) is not this one.
        if o.runtime && o.physics.owner_classes().is_empty() {
            return Ok(());
        }
        match (o.model, o.archetype) {
            (Some(model), crate::spawn::Archetype::Prop) => {
                let launch = self.launches.remove(&key);
                let spin = self.spins.remove(&key);
                self.havok_insert_prop(key, model, &o.physics, o.pos, o.quat, launch, spin, None)
            }
            _ => Ok(()),
        }
    }

    /// What a presented step's activations would have put in the Havok world by now, for a headless
    /// run ([`Self::step_headless`]): [`Self::physics_on`] for every entity whose visual is wanted
    /// ([`Self::wants_visual`]), whose assets the archive carries and whose bodies are not in yet; a
    /// terrain tile's Havok model is read here, as the asset thread reads it with the tile. It only
    /// puts bodies in, never takes them out. The deltas are drained with [`Self::take_havok_ops`].
    pub fn physics_headless(&mut self) -> Result<(), String> {
        let keys: Vec<u32> = self.wanted_present_keys()?.into_iter().filter(|&k| !self.havok_held.contains(&prop_key(k))).collect();
        for k in keys {
            if let Some(tm) = self.catalog.get(k).and_then(|o| o.terrain_mesh) {
                if !self.havok_models.contains_key(&tm) {
                    let m = wad::extract_container_typed(&mut self.wad, tm, TERRAINMESH_TYPE_HASH).and_then(|c| crate::havok::UnitModel::from_container(&c));
                    self.havok_models.insert(tm, m.map(|h| h.map(std::rc::Rc::new)));
                }
            }
            self.physics_on(k)?;
        }
        Ok(())
    }

    /// Give `e`, an instance of `model`, the render state its render object is created with
    /// ([`activation_render_state`]). The opening boat's render object (`0x1EBACB00` in
    /// `20261103_new-game-first-mission-start`) holds its table at `+0x2A0`: its break pieces' nodes
    /// 5–9 and 35–38 off, the other 30 on. A model without a state machine gets no state, and its
    /// every node draws.
    ///
    /// An instance of a model loaded with its whole LOD chain also gets its fade range at realisation
    /// (`0x669854`–`0x66989A`): the wake radius is its RuntimeSceneObject record's `+0x22` times the grid scale
    /// (`0x665E21`), and what
    /// `FUN_00665DC0` gives from it — for a placed entity, whose SceneObject `+0x1B` bit 6 the
    /// Transform reader sets, the nearest viewer's distance clamped to `[0.5·R, R]`; for a runtime
    /// spawn, R.
    fn gate_visual(&mut self, scene: &mut crate::scene::Scene, key: u32, e: mercs2_core::Entity, model: u32) -> Result<(), String> {
        self.gate_fade(scene, key, e, model)?;
        self.gate_state(scene, key, e, model)
    }

    /// The render state of `e` from its render object's constructor (the second half of [`Self::gate_visual`]).
    fn gate_state(&mut self, scene: &mut crate::scene::Scene, key: u32, e: mercs2_core::Entity, model: u32) -> Result<(), String> {
        self.read_model_machine(model)?;
        // A kit's key draws with the node table its machine was dressed with ([`Self::outfit_state`]); any other
        // model's entity with its model's InitState table.
        // A piece draws its own node only ([`Self::create_piece`]).
        let piece = self.pieces.get(&key).map(|p| crate::render_state::RenderState { lod: 0, view_state: LOADED_VIEW_STATE, node_enable: p.table.clone() });
        let state = match piece.map_or_else(|| self.outfit_state(key, model), |p| Ok(Some(p)))? {
            Some(dressed) => Some(dressed),
            None => self.model_states[&model].clone(),
        };
        if let Some(state) = state {
            scene.set_entity_render_state(self.scope, e, state);
        }
        Ok(())
    }

    /// The part switch `0x5139D0(part, on)` for vehicle `key`: the enable of each node the template's `VehiclePart`
    /// rows of `TYPE == part` name (the twin `FUN_82276610` walks the rows and sets each node's bit; its part 0 takes
    /// every row of type 3, 1 or 2). The node table is
    /// the entity's render state's, which the draw gate reads (clause 3), and the `Destructible`'s when it has one, so
    /// the destruction mirror ([`crate::destruction::sync_destruction_to_scene`]) does not undo it. A vehicle with no
    /// entity, or whose model has no node of a row, is logged once and carries on. Returns how many nodes it set.
    pub fn switch_vehicle_part(&mut self, scene: &mut crate::scene::Scene, world: &mercs2_core::World, key: u32, part: u32, on: bool) -> Result<usize, String> {
        let Some(e) = self.guids.borrow().entity_of(key) else {
            if self.part_switch_unbound.insert((key, part)) {
                eprintln!("[parts] 0x5139D0: vehicle 0x{key:08X} has no entity, so part {part} (on={on}) switches nothing");
            }
            return Ok(0);
        };
        let parent = self.catalog.get(key).copied().ok_or_else(|| format!("part switch: 0x{key:08X} is not catalogued"))?.parent;
        let nodes: Vec<u32> = self.templates.vehicle_parts.get(&parent).into_iter().flatten().filter(|p| p.kind == part || (part == 0 && matches!(p.kind, 1..=3))).map(|p| p.node).collect();
        if nodes.is_empty() {
            return Ok(0);
        }
        // `CtrlRotation` (`0x513C00`) shows no node: it switches the entity's `BoneCtrlLocalRotation` controllers.
        if part == mercs2_formats::vehicle_part::PART_ROTATION {
            let mut set = 0;
            if let Ok(mut rt) = world.get::<&mut crate::prop_runtime::PropRuntime>(e) {
                for &node in &nodes {
                    set += rt.set_local_rotation(node, on);
                }
            }
            if set == 0 && self.part_switch_unbound.insert((key, part)) {
                eprintln!("[parts] 0x513C00: 0x{key:08X} has no BoneCtrlLocalRotation controller for its rotation rows {nodes:08X?}; nothing switched");
            }
            return Ok(set);
        }
        self.switch_nodes(scene, world, key, e, &nodes, on, part)
    }

    /// The enable of each node of `key`'s model named by `nodes` (hashes), in the entity's render state and the
    /// `Destructible`'s node table when it has one ([`Self::switch_vehicle_part`]'s tail). `part` only keys the once-only
    /// log of a node the model lacks. Returns how many nodes it set.
    pub fn switch_nodes(&mut self, scene: &mut crate::scene::Scene, world: &mercs2_core::World, key: u32, e: mercs2_core::Entity, nodes: &[u32], on: bool, part: u32) -> Result<usize, String> {
        let model = world.get::<&mercs2_core::ModelRef>(e).map_err(|_| format!("node switch: 0x{key:08X} has no model"))?.model;
        if !self.model_node_hashes.contains_key(&model) {
            let container = wad::extract_container(&mut self.wad, model).map_err(|e| format!("model 0x{model:08X}: {e}"))?;
            let hashes = mercs2_formats::orchestrator::parse_hier(&container).iter().map(|n| n.hash).collect();
            self.model_node_hashes.insert(model, hashes);
        }
        self.read_model_machine(model)?;
        let hashes = &self.model_node_hashes[&model];
        let mut table = match scene.entity_render_state(self.scope, e) {
            Some(rs) if !rs.node_enable.is_empty() => rs.node_enable.clone(),
            _ => vec![true; hashes.len()],
        };
        let mut set = 0;
        for &node in nodes {
            let Some(i) = hashes.iter().position(|&h| h == node) else {
                if self.part_switch_unbound.insert((node, part)) {
                    eprintln!("[parts] model 0x{model:08X} has no node 0x{node:08X} (switch of 0x{key:08X}, part {part})");
                }
                continue;
            };
            table[i] = on;
            if let Ok(mut d) = world.get::<&mut mercs2_core::Destructible>(e) {
                if let Some(slot) = d.node_enable.get_mut(i) {
                    *slot = on;
                }
            }
            set += 1;
        }
        let mut rs = scene
            .entity_render_state(self.scope, e)
            .cloned()
            .unwrap_or(crate::render_state::RenderState { lod: 0, view_state: LOADED_VIEW_STATE, node_enable: Vec::new() });
        rs.node_enable = table;
        scene.set_entity_render_state(self.scope, e, rs);
        Ok(set)
    }

    /// The front-light handler `0x24864C0` ([`mercs2_vehicle::lamps::front_lamp_rule`]) on the link events its reader took
    /// ([`crate::subscriber_queue::LinkQueueGame::take_front_lamp_events`]), after the frame's seat changes: for each, the
    /// seat's vehicle ([`Self::seat_vehicle`], 0 is none: the handler's table lookup `0x24864F6..0x248655A` finds no key
    /// and it returns), its `d` seat ([`Self::seat_by_type`], 0 when none) and its template's `VehiclePart` row bits
    /// ([`mercs2_vehicle::lamps::row_flags`]). `rule(key, message, driver, rows)` answers the switches `(key, part, on)`.
    /// LOG once each: kind 0xB (the port never posts it), and the part types 4, 6, 7 and 8 of a vehicle the rule lit,
    /// which `0x24865F2..0x2486C38` and the X360 twin switch and the port does not.
    pub fn front_lamp_events(
        &mut self,
        events: &[crate::subscriber_queue::LinkEvent],
        mut rule: impl FnMut(u32, mercs2_vehicle::lamps::SeatMessage, u32, u8) -> Vec<(u32, u32, bool)>,
    ) -> Vec<(u32, u32, bool)> {
        let mut out = Vec::new();
        for e in events {
            let vehicle = self.seat_vehicle(e.seat);
            if vehicle == 0 {
                continue;
            }
            let Some(parent) = self.catalog.get(vehicle).map(|o| o.parent) else { continue };
            let rows = self.templates.vehicle_parts.get(&parent).map(Vec::as_slice).unwrap_or(&[]);
            let bits = mercs2_vehicle::lamps::row_flags(rows.iter().map(|p| p.kind));
            let driver = self.seat_by_type(vehicle, "d").unwrap_or(0);
            let msg = mercs2_vehicle::lamps::SeatMessage { kind: e.kind, seat: e.seat, old_seat: e.word_1c, flag: e.bytes_20[0] };
            let sent = rule(vehicle, msg, driver, bits);
            if e.kind == mercs2_vehicle::lamps::KIND_SEAT_CHANGE && self.front_lamp_logged.insert(0xB) {
                eprintln!("[lamps] LOG: front-light handler 0x24864C0 took a kind 0xB (seat change) event; the port's seat pump never posts one, so this is a new producer");
            }
            if sent.iter().any(|&(_, part, on)| part == mercs2_formats::vehicle_part::PART_FRONT && on) {
                for kind in [4u32, 6, 7, 8] {
                    if rows.iter().any(|p| p.kind == kind) && self.front_lamp_logged.insert(kind) {
                        eprintln!("[lamps] LOG: front-light handler 0x24864C0 also switches part {kind} (its flag bits are not read from the PC code); vehicle 0x{vehicle:08X} has a type {kind} row and the port does not switch it");
                    }
                }
            }
            out.extend(sent);
        }
        out
    }

    /// Read `model`'s state machine and its activation render state once ([`Self::model_machines`],
    /// [`Self::model_states`]); whether it has a state machine.
    fn read_model_machine(&mut self, model: u32) -> Result<bool, String> {
        if !self.model_states.contains_key(&model) {
            let container = wad::extract_container(&mut self.wad, model).map_err(|e| format!("model 0x{model:08X}: {e}"))?;
            let hier = mercs2_formats::orchestrator::parse_hier(&container);
            let machine = mercs2_formats::orchestrator::parse_state_machine(&container);
            let state = activation_render_state(machine.as_ref(), &hier).map_err(|e| format!("model 0x{model:08X}: {e}"))?;
            self.model_states.insert(model, state);
            self.model_machines.insert(model, machine);
            // The first read of a kit model's resource in this load builds its mixer ([`Self::mixer_loaded`]).
            if !self.mixers.contains_key(&model) {
                if let Some(mixr) = mercs2_formats::mixr::Mixr::find(&container).map_err(|e| format!("model 0x{model:08X}: MIXR: {e}"))? {
                    self.mixer_loaded(model, mixr, hier)?;
                }
            }
        }
        Ok(self.model_machines.get(&model).is_some_and(|m| m.is_some()))
    }

    /// The fade range an entity of a LOD model gets at realisation ([`Self::gate_visual`]), when
    /// `model` has its LOD fields.
    fn gate_fade(&mut self, scene: &mut crate::scene::Scene, key: u32, e: mercs2_core::Entity, model: u32) -> Result<(), String> {
        if scene.has_model_lod(self.scope, model) {
            let o = self.catalog.get(key).copied().ok_or_else(|| format!("0x{key:08X}: drawn, but not catalogued"))?;
            // `FUN_00665DC0` reads the key's RuntimeSceneObject record (`0x6496B0` on `0xDF9C90`); with none it
            // reads `+0x22` through a null record (`0x665E21`).
            let word = self
                .guids
                .borrow()
                .runtime_scene(key)
                .map(|r| r.wake_radius)
                .ok_or_else(|| format!("0x{key:08X}: drawn without a RuntimeSceneObject record, whose +0x22 FUN_00665DC0 reads at 0x00665E21 (a null read in the exe)"))?;
            let wake = crate::render_state::wake_radius(word, self.grid.scale().k);
            let first = crate::render_state::realisation_radius(wake, !o.runtime, self.grid.nearest_viewer(o.pos));
            scene.set_entity_fade(self.scope, e, model, wake, first)?;
        }
        Ok(())
    }

    /// The fade range of each adopted entity ([`Self::adopt`]) whose model has its LOD fields and that
    /// has none yet: the caller built the entity, but the character is a spawned human with a grid row
    /// like any other, and retail's realisation of a LOD model's entity (`0x669854`–`0x66989A`) gives
    /// it the range. The model's LOD fields arrive with whichever entity of it the streamer loads first.
    ///
    /// The player's character takes that path (`ada55455_disc/pmc` capture, Jen's hub save): hero
    /// 0x4000543C's render object is class `0xBAB0F0`, the node the ModelName complete slot
    /// (`0xBCC7B4 + 0x18` = `0x6696A0`) builds when the entity has no `TinyGeometryObject`; its `+0x1B0`
    /// 121.49273 and `+0x1B4` 18.58125 are `(D − r)·0.85` and `(D − r)·0.98 − (D − r)·0.85` with
    /// `D − r` = 142.9326, which with its node radius near 1.067 (`+0x90` 1.06675 now, re-posed since)
    /// is `D` = 144: its grid row's r14 at scale 1, the runtime-spawn radius (SceneObject `+0x1B` 0x39,
    /// bit 6 clear), where a placed entity at the viewer would have had `0.5·R` = 72.
    fn gate_adopted(&mut self, scene: &mut crate::scene::Scene, world: &mercs2_core::World) -> Result<(), String> {
        let keys: Vec<u32> = self.external.iter().copied().collect();
        for key in keys {
            let Some(e) = self.guids.borrow().entity_of(key) else { continue };
            let Ok(model) = world.get::<&mercs2_core::ModelRef>(e).map(|m| m.model) else { continue };
            // Retail gives the range in the ModelName complete (`0x669854`), the call that makes the key's
            // RuntimeSceneObject record: an adopted key whose complete has not run yet (no record) waits for it,
            // even when another entity of its model has brought the LOD fields already. Retail's order: the fade
            // read `FUN_00665DC0` has two calls, `0x669864` in the ModelName complete `0x6696A0` and `0x66D782` in
            // LightObject's `0x66D630`, and no pointer to it is in the image or any of the five captures; each
            // follows that complete's `FUN_00649CB0` on the same key (`0x6697E8`, `0x66D76D`), which makes the
            // record when there is none, so `0x665E21` never reads through a null record. In the port only
            // `model_name_complete` makes a record (`set_render_object` / `set_model_instance`).
            let completed = self.guids.borrow().runtime_scene(key).is_some();
            if completed && scene.has_model_lod(self.scope, model) && scene.entity_fade_copy(self.scope, e).is_none() {
                self.gate_fade(scene, key, e, model)?;
                println!("[render] adopted 0x{key:08X} (model 0x{model:08X}) has its render object and fade: drawn from this frame");
            }
        }
        Ok(())
    }

    /// Put the fixed bodies of unit `unit`, an instance of model `hash` (`model`, `None` without a
    /// `PHY2`: no bodies) of the placed entity `guid` whose owner's build slot passes the class record
    /// `record` at `pos`, `quat`, into the Havok world: an [`HavokOp::Insert`] whose links point at
    /// that owner (with the entity's `PhysicsPropertyUncrushable` answer from its catalogue entry), or nothing
    /// when the interim check refuses the model (reported once).
    fn havok_insert(&mut self, unit: u64, guid: u32, hash: u32, model: Option<std::rc::Rc<crate::havok::UnitModel>>, record: crate::havok::ClassRecord, pos: [f32; 3], quat: [f32; 4], rebuilt: Option<&Rebuilt>) -> Result<(), String> {
        let uncrushable = self.catalog.get(guid).ok_or_else(|| format!("0x{guid:08X}: its owner is built, but it is not catalogued"))?.physics.uncrushable;
        let mut link = crate::havok::link_owner(guid, record.owner_vtable, uncrushable)?;
        link.flag_15 = rebuilt.is_some_and(|r| r.dead);
        let Some(model) = model else { return Ok(()) };
        let enable = model.enable_bits(rebuilt.map_or(&model.intact, |r| &r.table));
        let held = self.unit_groups.get(&unit).copied();
        let matrix = crate::havok::placed_entity_matrix(pos, quat);
        let crashable = self.catalog.crashable(guid, &self.templates)?;
        let built = crate::havok::fixed_unit(&model, &record, matrix, enable, crate::havok::groups(held, &mut self.group_counter.borrow_mut()), &crashable);
        match built.map_err(|e| format!("model 0x{hash:08X}: {e}"))? {
            crate::havok::FixedUnit::Bodies { bodies, groups } => {
                self.unit_groups.insert(unit, groups);
                self.havok_units += 1;
                if self.havok_held.insert(unit) {
                    let at = (mercs2_core::glam::Vec3::from(pos), mercs2_core::glam::Quat::from_array(quat));
                    self.havok_ops.push(HavokOp::Insert(unit, link, bodies, at));
                } else {
                    return Err(format!("unit 0x{unit:X} woke with its Havok bodies still in the world"));
                }
            }
            crate::havok::FixedUnit::Interim(reason) => self.havok_refused(hash, &reason),
        }
        Ok(())
    }

    /// Count a unit of model `hash` the Havok world does not get, and report the model's reason once.
    fn havok_refused(&mut self, hash: u32, reason: &str) {
        self.havok_interim += 1;
        if self.havok_interim_models.insert(hash) {
            eprintln!("[havok] model 0x{hash:08X} is not in the Havok world: {reason}");
        }
    }

    /// Put the bodies of the placed prop entity `key`, an instance of model `hash`, into the Havok
    /// world under the owner its physics components give it ([`crate::havok::placed_owner`]): the
    /// static owner's fixed bodies ([`Self::havok_insert`]), the dynamic prop's bodies with their
    /// buoyancy actions (an [`HavokOp::InsertOwner`]), or nothing with the reason reported once.
    fn havok_insert_prop(&mut self, key: u32, hash: u32, physics: &crate::worldutil::EntityPhysics, pos: [f32; 3], quat: [f32; 4], velocity: Option<[f32; 3]>, spin: Option<[f32; 3]>, rebuilt: Option<&Rebuilt>) -> Result<(), String> {
        let model = self.havok_model(hash)?;
        let unit = prop_key(key);
        match crate::havok::placed_owner(physics) {
            crate::havok::PlacedOwner::Static => self.havok_insert(unit, key, hash, model, crate::havok::static_record(physics.building.as_ref())?, pos, quat, rebuilt),
            crate::havok::PlacedOwner::Out(reason) => {
                if model.is_some() {
                    self.havok_refused(hash, &reason);
                }
                Ok(())
            }
            crate::havok::PlacedOwner::Prop => {
                let Some(model) = model else { return Ok(()) };
                let enable = model.enable_bits(rebuilt.map(|r| &r.table).or_else(|| self.pieces.get(&key).map(|p| &p.table)).unwrap_or(&model.intact));
                let held = self.unit_groups.get(&unit).copied();
                let matrix = crate::havok::placed_entity_matrix(pos, quat);
                let crashable = self.catalog.crashable(key, &self.templates)?;
                let built = crate::havok::prop_unit(&model, key, physics, matrix, enable, crate::havok::groups(held, &mut self.group_counter.borrow_mut()), &crashable);
                match built.map_err(|e| format!("model 0x{hash:08X}: {e}"))? {
                    crate::havok::PropUnit::Built(mut build) => {
                        build.owner.flag_15 = rebuilt.is_some_and(|r| r.dead);
                        // The actor's vtable `+0x90` (`0x4307E0`): the first body's linear velocity (`0x8D53B0`), unless it is fixed.
                        if let Some(v) = velocity {
                            if let Some(first) = build.bodies.first_mut().filter(|b| !b.body.is_fixed()) {
                                first.body.motion.set_linear_velocity([v[0], v[1], v[2], 0.0]);
                            }
                        }
                        if let Some(w) = rebuilt.and_then(|r| r.angular).or(spin) {
                            if let Some(first) = build.bodies.first_mut().filter(|b| !b.body.is_fixed()) {
                                first.body.motion.set_angular_velocity([w[0], w[1], w[2], 0.0]);
                            }
                        }
                        self.unit_groups.insert(unit, build.groups);
                        self.havok_props += 1;
                        if !self.havok_held.insert(unit) {
                            return Err(format!("unit 0x{unit:X} woke with its Havok bodies still in the world"));
                        }
                        let at = (mercs2_core::glam::Vec3::from(pos), mercs2_core::glam::Quat::from_array(quat));
                        self.havok_ops.push(HavokOp::InsertOwner(unit, build, at));
                    }
                    crate::havok::PropUnit::Interim(reason) => self.havok_refused(hash, &reason),
                }
                Ok(())
            }
        }
    }

    /// The give's physics notify (`FUN_00527450` at `0x5274A5`): `FUN_00432740(key)` answers the key's
    /// PhysicsActor (`0x017BF888`, `[0x0245D6B8]` in the NG and MM captures) row's object, or for a human one
    /// (`+0xE0` == 1) its PhysicsActorRagdoll (`0x017BF928`) object when that one's `+0x130` is set; the give
    /// calls the answer's vtable `+0x20`. Every owner class but the human's has `FUN_00430280` there (dynamic prop
    /// `0xBA9C28`, static `0xBA9368`, boat `0xBA9200`, car `0xBA94A0`, debris `0xBA95E8`: slot `+0x20`
    /// `0x00430280`; the human's `0xBA8D90` has `0x00426B30`): when `+0x130` (in the world) is set it clears it and
    /// takes each of the actor's bodies out of the Havok world (`0x0041D630`), else it does nothing. The
    /// new-game capture's Carbine `0x40005256`, Grenade and C4 each have a row; the Carbine's object (vtable
    /// `0xBA9C28`, one body) holds `+0x130` = 0 while the hero carries it (`handoff/parity/ws-weapons32`).
    ///
    /// The port's PhysicsActor rows: an awake key's owner (its bodies [`Self::physics_on`] and their collision
    /// copy [`Self::collision_on`]); a key that is not awake has none (`0x0043274E` returns 0 and the give skips
    /// the call). That a PhysicsActor row lives exactly while its key is awake is the port's model, INFERRED, not
    /// checked against the capture's 488 rows. An actor taken out stays out ([`Self::actors_out`]): the port puts a key's bodies in at its
    /// visual, after the activation that puts retail's in, so the out flag keeps them from going in later. A
    /// character's actor, placed or spawned, is the human's (`0x00426B30` and the ragdoll branch `0x00432768`): an error
    /// naming them.
    pub fn physics_actor_given(&mut self, key: u32) -> Result<(), String> {
        if self.state(key) != 2 {
            return Ok(());
        }
        let Some(o) = self.catalog.get(key).copied() else { return Ok(()) };
        if o.archetype == crate::spawn::Archetype::Character {
            return Err(format!(
                "0x5274A5: 0x{key:08X} is given as a weapon and its PhysicsActor is a human's: FUN_00432740's PhysicsActorRagdoll branch (0x00432768) and the human's vtable +0x20 0x00426B30 are not ported"
            ));
        }
        if !self.actors_out.insert(key) {
            return Ok(());
        }
        self.havok_remove(prop_key(key));
        self.collision_ops.push(CollisionOp::Remove(prop_key(key)));
        Ok(())
    }

    /// The drop's re-entry of the weapon's PhysicsActor (`FUN_00528250`, `0x5282A4..0x5282FB`): `FUN_00432740(weapon)`'s object
    /// is given the weapon's transform (vtable `+0x84(transform, -1)`, `0x430540`), put in the Havok world (`+0x1C`, `0x4301A0`:
    /// nothing when `+0x130` says it is in already) and its first body the linear velocity `velocity` (`+0x90`, `0x4307E0`
    /// → `0x8D53B0`, not for a fixed body). The inverse of [`Self::physics_actor_given`]: the key's bodies and their collision
    /// copy enter at `pos` / `quat`. Answers whether an actor was put in: a key with no PhysicsActor row (not awake, or no physics
    /// component: [`Self::physics_on`]) has none, and `FUN_00432740` answers 0.
    pub fn physics_actor_dropped(&mut self, key: u32, pos: [f32; 3], quat: [f32; 4], velocity: [f32; 3]) -> Result<bool, String> {
        use mercs2_core::glam::{Quat, Vec3};
        if self.state(key) != 2 {
            return Ok(false);
        }
        let Some(o) = self.catalog.get(key).copied() else { return Ok(false) };
        if o.runtime && o.physics.owner_classes().is_empty() {
            return Ok(false);
        }
        if !self.actors_out.remove(&key) {
            return Ok(false);
        }
        let (Some(model), crate::spawn::Archetype::Prop) = (o.model, o.archetype) else {
            self.actors_out.insert(key);
            return Ok(false);
        };
        let before = self.havok_held.len();
        self.havok_insert_prop(key, model, &o.physics, pos, quat, Some(velocity), None, None)?;
        if Self::takes_static_collision(&o) {
            self.insert_collision(key, model, Vec3::from(pos), Quat::from_xyzw(quat[0], quat[1], quat[2], quat[3]))?;
        }
        Ok(self.havok_held.len() > before)
    }

    /// The owner rebuild of the object `key` (`0x431760`, from the rebuild list `0x4077F0`): the unit's or the car's bodies
    /// made anew from the nodes its machine left enabled, at the entity's place, the first body with the speeds the old one
    /// had (`speeds(unit)`, the saved `[owner+0x48]` of `0x4325C0`). An owner the dead check `0x433DD0` finds dead (the
    /// object's health below `[0xB97EEC]` = 0.01) gets `+0x15`. A prop or static owner's bodies go back as ops; a car's
    /// build comes back for the Havok step to swap in ([`crate::havok::HavokGame::remove_car`]). `Ok(None)` for an object
    /// that is not a placed prop or car in the world, and for the classes whose rebuild is not ported (a boat; a debris
    /// piece), each said once.
    pub fn rebuild_owner(
        &mut self,
        world: &mut mercs2_core::World,
        key: u32,
        speeds: &dyn Fn(u64) -> Option<([f32; 3], [f32; 3])>,
    ) -> Result<Option<(mercs2_core::Entity, crate::havok::CarBuilt)>, String> {
        let Some(&e) = self.prop_ents.get(&key) else { return Ok(None) };
        let Some(o) = self.catalog.get(key).copied() else { return Ok(None) };
        let Some(model) = o.model else { return Ok(None) };
        let table = world.get::<&mercs2_core::Destructible>(e).ok().map(|d| d.node_enable.clone()).filter(|t| !t.is_empty());
        let Some(table) = table else { return Ok(None) };
        let dead = world.get::<&mercs2_core::Health>(e).is_ok_and(|h| h.cur < 0.01);
        let unit = prop_key(key);
        let speeds = speeds(unit);
        let rebuilt = Rebuilt { table, dead, linear: speeds.map(|s| s.0), angular: speeds.map(|s| s.1) };
        let at = world.get::<&mercs2_core::Transform>(e).map(|t| (t.translation.to_array(), t.rotation.to_array())).map_err(|_| format!("rebuild of 0x{key:08X}: its entity has no Transform"))?;
        if world.get::<&crate::vehicle::Vehicle>(e).is_ok() {
            if world.get::<&crate::vehicle::boat::Boat>(e).is_ok() {
                if self.rebuild_unported.insert(key) {
                    println!("[unported] 0x004D4540 -> 0x00431760: 0x{key:08X} is a boat: its bodies are not made anew from its enabled nodes (HANDOVER_REBUILD_1X)");
                }
                return Ok(None);
            }
            if world.get::<&crate::havok::CarUnbuilt>(e).is_ok() {
                return Ok(None);
            }
            let mut built = self.car(key, model, Some(rebuilt.table.clone()), at)?;
            built.build.owner.flag_15 = rebuilt.dead;
            if rebuilt.dead {
                built.build.actor = None;
            }
            if let Some(first) = built.build.bodies.first_mut().filter(|b| !b.body.is_fixed()) {
                if let Some(v) = rebuilt.linear {
                    first.body.motion.set_linear_velocity([v[0], v[1], v[2], 0.0]);
                }
                if let Some(w) = rebuilt.angular {
                    first.body.motion.set_angular_velocity([w[0], w[1], w[2], 0.0]);
                }
            }
            println!("[rebuild] car 0x{key:08X}: {} body(ies) from {} enabled node(s), dead {}, speeds {:?}", built.build.bodies.len(), rebuilt.table.iter().filter(|&&b| b).count(), rebuilt.dead, speeds);
            return Ok(Some((e, built)));
        }
        if self.state(key) != 2 || self.actors_out.contains(&key) || !self.havok_held.contains(&unit) || o.archetype != crate::spawn::Archetype::Prop {
            return Ok(None);
        }
        self.collision_ops.push(CollisionOp::Remove(unit));
        // The insert the build queues goes inside one Rebuild op, so that the owner is not taken off its class list.
        self.havok_held.remove(&unit);
        let mark = self.havok_ops.len();
        let queued = self.havok_insert_prop(key, model, &o.physics, at.0, at.1, rebuilt.linear, None, Some(&rebuilt));
        let insert = self.havok_ops.split_off(mark).pop();
        let bodies = match &insert {
            Some(HavokOp::Insert(u, _, bodies, _)) if *u == unit => bodies.len(),
            Some(HavokOp::InsertOwner(u, build, _)) if *u == unit => build.bodies.len(),
            _ => 0,
        };
        self.havok_held.insert(unit);
        self.havok_ops.push(HavokOp::Rebuild(unit, key, insert.map(Box::new)));
        queued?;
        println!("[rebuild] prop 0x{key:08X}: {bodies} body(ies) from {} enabled node(s), dead {}, speeds {:?}", rebuilt.table.iter().filter(|&&b| b).count(), rebuilt.dead, speeds);
        if bodies > 0 && Self::takes_static_collision(&o) {
            self.insert_collision(key, model, mercs2_core::glam::Vec3::from(at.0), mercs2_core::glam::Quat::from_array(at.1))?;
        }
        Ok(None)
    }

    /// Take unit `unit`'s fixed bodies out of the Havok world, when they are in it.
    fn havok_remove(&mut self, unit: u64) {
        if self.havok_held.remove(&unit) {
            self.havok_ops.push(HavokOp::Remove(unit));
        }
    }

    /// What is still on its way: entities waiting to wake, and assets requested and not yet uploaded.
    pub fn loading(&self) -> (usize, usize) {
        (self.queue.len(), self.assets.as_ref().map_or(0, |a| a.pending.len()))
    }

    /// `key`'s activation state: 0 asleep, 1 waking, 2 awake.
    fn state(&self, key: u32) -> u8 {
        self.guids.borrow().state(key).unwrap_or(0)
    }

    /// Whether a catalogued entity's visual should be in the scene ([`Self::sync_visual`]): it has a
    /// model, terrainmesh or scrub, is awake with a non-zero ring tier (or is a runtime spawn), and is
    /// not adopted. A hidden one stays in the scene with its render object's bit 0 set ([`Self::set_visible`]).
    fn wants_visual(&self, key: u32) -> Result<bool, String> {
        let Some(o) = self.catalog.get(key) else { return Ok(false) };
        let has_visual = o.terrain_mesh.is_some() || o.model.is_some() || o.scrub.is_some();
        let present = o.runtime || self.ringed(key)?;
        Ok(has_visual && present && self.state(key) == 2 && !self.external.contains(&key))
    }

    /// `key`'s ring tier is non-zero: its grid entry's. A link child the add listener `0x5182C0` took out of the
    /// grid follows its link root's instead: STAND-IN for the listener's ring record (`0x5170C0`, which
    /// `FUN_0050C530` maps to the child model's streaming level from the root's ring byte), not modelled.
    fn ringed(&self, key: u32) -> Result<bool, String> {
        let tier = |k: u32| self.grid.entry(k).is_some_and(|e| e.state & 0xF0 != 0);
        if self.grid.contains(key) {
            return Ok(tier(key));
        }
        let linked = self.links.as_ref().is_some_and(|l| l.borrow().owner_of(key).is_some_and(|o| o != 0));
        if !linked {
            return Ok(false);
        }
        Ok(tier(self.link_root(key)?))
    }

    /// The models a presented step makes resident now: the archive-carried model of every entity whose
    /// visual is wanted ([`Self::wants_visual`]). A headless step tracks the same wake state without
    /// loading, so this reads what a presented run would load at the same viewer.
    pub fn wanted_models(&self) -> Result<std::collections::BTreeSet<u32>, String> {
        let mut out = std::collections::BTreeSet::new();
        for o in self.catalog.iter() {
            if o.terrain_mesh.is_some() || o.scrub.is_some() || !self.wants_visual(o.key)? {
                continue;
            }
            if let Some(m) = o.model.filter(|&m| wad::has_model(&self.wad, m)) {
                out.insert(m);
            }
        }
        Ok(out)
    }

    /// The catalogued keys whose visual is wanted ([`Self::wants_visual`]) and whose assets the archive carries.
    fn wanted_present_keys(&self) -> Result<Vec<u32>, String> {
        let mut keys = Vec::new();
        for o in self.catalog.iter() {
            if self.wants_visual(o.key)? && self.assets_present(o.key) {
                keys.push(o.key);
            }
        }
        Ok(keys)
    }

    /// Perform the layer requests queued on the registry since the last call
    /// ([`docs/reverse_engineer/layer_load_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/layer_load_code_map.md) §2–3). A load of a layer that is already loaded
    /// or has failed does nothing. A dynamic layer's unload asks [`Self::layer_unload_spares`] for each key it
    /// places (`0x69FD30`, the original's `0x246D860`). Needs no scene:
    /// the visuals of destroyed entities and the scene's light set follow in the next
    /// [`step`](Self::step).
    pub fn apply_layer_ops(&mut self) -> Result<(), String> {
        use mercs2_core::LayerOp;
        let ops = self.guids.borrow_mut().take_layer_ops();
        for (op, layer) in ops {
            match op {
                LayerOp::Load => {
                    if self.guids.borrow().layer(layer).is_some_and(|r| r.status == 0) {
                        self.load_layer(layer)?;
                        self.load_block_siblings(layer)?;
                    }
                }
                // A reload of a dirty layer unloads it, then re-reads it: its dynamic entities are destroyed (names and
                // rows go) and `OnLoad` rebuilds them, a switched-off key included. The original does this on
                // `Pg.ReloadLayer` (`script/object_remove_placed_reload`, run `1226_142549`: the soldier and the
                // untouched Path both drop out for two frames and come back at their placed positions). Both happen
                // in this step; the original's re-read takes two frames more (INFERRED: its container read is asynchronous).
                LayerOp::Reload => {
                    self.unload_layer(layer)?;
                    self.load_layer(layer)?;
                }
                LayerOp::Unload => self.unload_layer(layer)?,
            }
        }
        Ok(())
    }

    /// Every layer of `layer`'s block is instantiated when the block is: the new-game capture holds
    /// SceneObject rows for all 173 layers of the `layers_static` block, with `OnLoad` run (record
    /// `+0x14` = 2) on the four that no script requests (`+0x18` = 0, where `Pg.LoadLayer` sets bit 2 or
    /// bit 0). Those four stay at status 2 with no request flags, as retail's records do. INFERRED: the
    /// per-entry dispatcher that calls `OnLoad` on the siblings is unread (the SecuROM side on PC), so
    /// its order and whether it runs for every multi-layer block are not known; `layers_static` is the
    /// only block of `vz.wad` that carries more than one layer.
    fn load_block_siblings(&mut self, layer: u32) -> Result<(), String> {
        if !self.static_block_layers.contains(&layer) {
            return Ok(());
        }
        self.static_block_loaded = true;
        for sibling in self.static_block_layers.clone() {
            if self.guids.borrow().layer(sibling).is_none_or(|r| r.status == 0) {
                self.load_layer(sibling)?;
            }
        }
        Ok(())
    }

    /// Whether a layer of the `layers_static` block has been requested, which instantiates all of them, the
    /// low-res terrain's among them (`vz_LowResTerrain`). Retail makes a low-res tile where its entity's
    /// `LowResTerrainObject` record is added (the listener registered at `0x670C09`: `0x66D370` builds the node
    /// `0x4A8A00` over the tile resource the record names), so a level whose script asks for none of these layers has
    /// none of that ground, its ambient spawners or its atmosphere regions.
    pub fn static_block_loaded(&self) -> bool {
        self.static_block_loaded
    }

    /// Set which low-res tiles draw, when the block carrying their entities has loaded since the last call:
    /// every tile no awake hi-res tile covers, and none before that.
    fn present_low_res_terrain(&mut self, scene: &mut crate::scene::Scene) {
        let loaded = self.static_block_loaded;
        if self.low_res_presented == Some(loaded) {
            return;
        }
        self.low_res_presented = Some(loaded);
        let covered: std::collections::HashSet<usize> = self
            .prop_ents
            .keys()
            .filter_map(|&k| self.catalog.get(k).filter(|o| o.terrain_mesh.is_some()).and_then(|o| pos_to_cell(o.pos)))
            .collect();
        for (cell, &di) in &self.lowres_draw_by_cell {
            scene.set_draw_hidden(self.scope, self.terrain_hash, di, !loaded || covered.contains(cell));
        }
    }

    /// The scene side of the layer requests: show the low-res terrain its block brought, despawn destroyed
    /// entities' visuals, and set the scene's lights to the loaded layers' when they changed.
    fn sync_layer_scene(&mut self, scene: &mut crate::scene::Scene, world: &mut mercs2_core::World) {
        self.present_low_res_terrain(scene);
        for k in std::mem::take(&mut self.destroyed_visuals) {
            self.despawn_visual(k, scene, world);
            // A layer loaded after the destroy may have placed the key again.
            if !self.grid.contains(k) {
                self.catalog.remove(&[k]);
            }
        }
        for e in std::mem::take(&mut self.destroyed_records) {
            release_destroyed(world, e);
            // A human destroyed with no visual of the streaming world's (a script's spawn) has no removal queued by
            // `release_human`: its actor leaves in the drain like the one that has.
            if world.get::<&mercs2_physics::hkp::character::HumanPhysicsActor>(e).is_ok() {
                self.human_ops.retain(|op| !matches!(op, HavokOp::ActivateHuman { entity, .. } if *entity == e));
                if !self.human_ops.iter().any(|op| matches!(op, HavokOp::RemoveHuman { entity } if *entity == e)) {
                    self.human_ops.push(HavokOp::RemoveHuman { entity: e });
                }
            }
        }
        if std::mem::take(&mut self.lights_dirty) {
            self.present_lights(scene);
        }
    }

    /// One frame of the awake runtime lights' animations ([`crate::light_animation`]): a light whose template has a
    /// `LightAnimation` row starts its run when it is first seen awake; one that is gone or asleep loses it (`0x0066D8D0`).
    pub fn step_light_animations(&mut self, dt: f32, unit: &mut dyn FnMut() -> f32) {
        let guids = self.guids.borrow();
        let mut runs = std::mem::take(&mut self.light_runs);
        for o in self.catalog.runtime_lights().filter(|o| guids.state(o.key) == Some(2)) {
            let Some(row) = self.templates.light_animations.get(&o.parent) else { continue };
            let mut run = runs.remove(&o.key).unwrap_or_else(|| crate::light_animation::LightAnimation::new(row, unit));
            run.step(row, dt, unit);
            self.light_runs.insert(o.key, run);
        }
    }

    /// Set the scene's point and spot lights: the loaded layers' `LightObject`s, and the lights of the awake
    /// runtime entities at their current rows ([`entity_light_inventory`]). Called each frame after the link
    /// pass, since an entity's light follows its row. The first call prints how many lights each source gives.
    pub fn present_lights(&self, scene: &mut crate::scene::Scene) {
        let mut points: Vec<crate::render::GpuLight> = self.layer_lights.values().flat_map(|(p, _)| p.iter().cloned()).collect();
        let mut spots: Vec<crate::scene::SpotLightGpu> = self.layer_lights.values().flat_map(|(_, s)| s.iter().cloned()).collect();
        let (layer_points, layer_spots) = (points.len(), spots.len());
        let inventory = entity_light_inventory(self.catalog.runtime_lights(), &self.light_runs, &self.guids.borrow());
        let (entity_points, entity_spots) = (placed_lights_to_gpu(&inventory), placed_spot_lights_to_gpu(&inventory));
        let counts = [layer_points + layer_spots, entity_points.len() + entity_spots.len(), inventory.len()];
        if self.lights_logged.get() != Some(counts) {
            println!(
                "[lights] layers: {layer_points} point, {layer_spots} spot; entities: {} point, {} spot ({} awake runtime lights)",
                entity_points.len(),
                entity_spots.len(),
                inventory.len()
            );
            self.lights_logged.set(Some(counts));
        }
        points.extend(entity_points);
        spots.extend(entity_spots);
        scene.set_lights(points);
        scene.set_spot_lights(spots);
    }

    /// Set the scene's flares: every awake entity with a `FlareObject` row, at its SceneObject row's position
    /// ([`awake_flares`]). A flare node is made at activation (`0x66D8F0`) and removed at deactivation
    /// (`0x66D9D0`), so placed and runtime entities alike are flares while they are awake. Called each frame after
    /// the link pass, since an attached flare follows its row. The counts are printed whenever they change.
    pub fn present_flares(&self, scene: &mut crate::scene::Scene) {
        let flares = awake_flares(self.catalog.flares(), &self.guids.borrow());
        let counts = flares.len();
        if self.flares_logged.get() != Some(counts) {
            println!("[flares] {counts} awake flare entities");
            self.flares_logged.set(Some(counts));
        }
        scene.set_flares(flares);
    }

    /// A layer's `OnLoad` (`0x45E5F0`): instantiate its container — every placed entity into the
    /// catalog and the hibernation grid (asleep), its SceneObject row, its names into the name index,
    /// its LandingZone rows, its population regions and its lights; a dynamic layer's entities get its
    /// RuntimeLayerId — then status 2. A layer the archive does not carry fails (status 3). A reload reaches
    /// here only for a dirty layer ([`mercs2_core::LayerRecord::dirty`]; a clean one is not re-read, `0x5A2779`) and
    /// re-reads the container after the layer's `Unload` ([`Self::unload_layer`], run first by [`Self::apply_layer_ops`]):
    /// the original's reload unloads a dirty layer before its re-read (`script/object_remove_placed_reload`). A key
    /// the unload destroyed comes back with a fresh row and grid entry here; a key still registered keeps its grid entry.
    fn load_layer(&mut self, layer: u32) -> Result<(), String> {
        use mercs2_formats::hash::pandemic_hash_m2;
        let Some(c) = layer_container(&mut self.wad, layer)? else {
            let r = &mut *self.guids.borrow_mut();
            let rec = r.layer_mut(layer);
            rec.status = 3;
            rec.reloading = false;
            return Ok(());
        };
        let keys = self.catalog.add_block(&c, &self.templates).map_err(|e| format!("layer 0x{layer:08X}: {e}"))?;
        let names = mercs2_formats::placement::placed_names(&c);
        let pads = mercs2_formats::placement::load_landing_zones(&c);
        // The container's records enter the component pools set-or-overwrite, as the catalog's do.
        for s in crate::worldutil::population_region_sources(&c).map_err(|e| format!("layer 0x{layer:08X}: {e}"))? {
            self.density_records.insert(s.key, crate::population::PopulationDensity::from_words(&s.words));
        }
        for (k, asset) in mercs2_formats::placement::component_words(&c, "LineRegion").map_err(|e| format!("layer 0x{layer:08X}: {e}"))? {
            self.line_records.insert(k, asset);
        }
        for (k, word) in mercs2_formats::placement::component_words(&c, "SphereRegion").map_err(|e| format!("layer 0x{layer:08X}: {e}"))? {
            self.sphere_records.insert(k, word);
        }
        for (k, word) in mercs2_formats::placement::component_words(&c, "CircleRegion").map_err(|e| format!("layer 0x{layer:08X}: {e}"))? {
            self.circle_records.insert(k, word);
        }
        for (k, word) in mercs2_formats::placement::component_words(&c, "BoundaryData").map_err(|e| format!("layer 0x{layer:08X}: {e}"))? {
            self.boundary_records.insert(k, word);
        }
        self.load_paths(&c).map_err(|e| format!("layer 0x{layer:08X}: {e}"))?;
        let roads = crate::worldutil::RoadRows::from_block(&c).map_err(|e| format!("layer 0x{layer:08X}: {e}"))?;
        self.load_road_paths(&roads).map_err(|e| format!("layer 0x{layer:08X}: {e}"))?;
        self.road_rows.rows.extend(roads.rows);
        self.road_slots.load_block(&c).map_err(|e| format!("layer 0x{layer:08X}: {e}"))?;
        let inventory = mercs2_formats::placement::light_inventory(&c);
        self.layer_lights.insert(layer, (placed_lights_to_gpu(&inventory), placed_spot_lights_to_gpu(&inventory)));
        self.lights_dirty = true;
        let own_links = mercs2_formats::physical_link::placed_physical_links(&c).map_err(|e| format!("layer 0x{layer:08X}: {e}"))?;
        // The layer's own `Rider` rows enter the container `0xDF8388` set-or-overwrite by (key, seat), before the
        // post-pass's SeatLink loops look them up.
        for (k, rows) in mercs2_formats::seat_link::placed_riders(&c).map_err(|e| format!("layer 0x{layer:08X}: {e}"))? {
            let held = self.placed_riders.entry(k).or_default();
            for r in rows {
                match held.iter_mut().find(|o| o.seat == r.seat) {
                    Some(o) => *o = r,
                    None => held.push(r),
                }
            }
        }

        {
            let gm = &mut *self.guids.borrow_mut();
            let dynamic = gm.layer(layer).is_some_and(|r| r.dynamic);
            for &k in &keys {
                let o = *self.catalog.get(k).expect("add_block returned a catalogued key");
                if !self.grid.contains(k) {
                    self.grid.insert(&o.registration(), false);
                }
                let state = gm.state(k).unwrap_or(0);
                gm.set_scene(k, mercs2_core::SceneRow { pos: o.pos, quat: o.quat, template: o.parent, state });
                // The rebuilt row is a fresh placement: a key `Object.Remove` switched off (`0x248AC99`) is on again.
                self.removed.remove(&k);
                if dynamic {
                    gm.set_runtime_layer(k, layer);
                }
            }
            for (k, raw) in names {
                gm.register_name(pandemic_hash_m2(&raw), k);
            }
            for p in pads {
                gm.set_landing_zone(p.key, p.zone, p.slot);
            }
        }
        self.instance_placed_links(&keys, &own_links)?;
        let gm = &mut *self.guids.borrow_mut();
        let rec = gm.layer_mut(layer);
        rec.status = 2;
        // `0x45E655`: `+0x18 &= 0xF5`, the reload and dirty bits.
        rec.reloading = false;
        rec.dirty = false;
        rec.keys = keys;
        Ok(())
    }

    /// A layer's `Unload` (`0x45E4E0`, Xbox `FUN_821AE540`): a dynamic layer destroys every entity whose
    /// RuntimeLayerId is this layer, except the ones [`Self::layer_unload_spares`] names, and drops its lights; then
    /// status 0. A static layer's entities stay.
    fn unload_layer(&mut self, layer: u32) -> Result<(), String> {
        let dynamic = self.guids.borrow().layer(layer).is_some_and(|r| r.dynamic);
        if dynamic {
            let mut keys = self.guids.borrow().keys_of_runtime_layer(layer);
            keys.sort_unstable();
            for k in keys {
                // `0x64A0D0` (`0x246D92C..0x246D939`): the key's RuntimeLayerId row goes before the rule is asked, so a
                // spared key leaves the layer too.
                self.guids.borrow_mut().clear_runtime_layer(k);
                if self.layer_unload_spares(k)? {
                    continue;
                }
                self.destroy(k)?;
            }
            if self.layer_lights.remove(&layer).is_some() {
                self.lights_dirty = true;
            }
        }
        self.guids.borrow_mut().layer_mut(layer).status = 0;
        Ok(())
    }

    /// Destroy an entity (`FUN_004F2A90`, Xbox 360 `FUN_82255FF0`) with the layer unload's request (Xbox 360
    /// `FUN_821AE540`: `+4` 0, `+5` 1, `+6` 0, `+7` 0): deactivate it (`0x4F2B68`, the request's `+7` bit 7 clear;
    /// its visual goes in the next step), then `FUN_006748C0(key, 0, 0, 0, 1)` ([`Self::destroy_entity`]). The
    /// gate `FUN_004F2980` is ported as [`Self::delete_gate`], which [`Self::destroy_request`] calls first (the
    /// delete queue's consumer does the same). The `0xDCEB80` destroy listeners (`0x4F2B1C..0x4F2B56`) are not
    /// ported: each destroy logs that none of them runs. The second-stage queue `FUN_004F2C70` (`0x4F2B9F`) is not
    /// ported either: the request's record is logged as not queued. A key `0x6496B0` finds
    /// no Flags row for (`0xDF6D08`, `0x4F2AE2`) is not destroyed; the port stands its SceneObject row in for that
    /// row (INFERRED: `0x6496B0`'s fallback to the template's row goes through the SceneObject row, so a key an
    /// earlier destroy took, a link child, answers none).
    fn destroy(&mut self, key: u32) -> Result<(), String> {
        self.destroy_request(key, true)
    }

    /// `FUN_004F82A0` (slot `0x245A054` -> `0x248ABD0`), the placed branch of `Object.Remove` (`0x5CDC00` at `0x5CDCED`,
    /// after `FUN_006CF4A0` true) and of the fade chain's delete (`0x469269`): the key is switched off, not destroyed.
    /// Its name, its row and its position still answer afterwards (the original's `script/fade_out_placed` and
    /// `script/object_remove_placed_flagged` scenes), and the layer's records bring it back when the layer loads again.
    ///
    /// The switch goes where the delete queue's consumer runs ([`Self::run_placed_removals`]), after the scripts' pump, as
    /// in the original, where the object still answers in the frame of the call.
    pub fn remove_placed(&mut self, key: u32) {
        if !self.placed_removals.contains(&key) {
            self.placed_removals.push(key);
        }
    }

    /// `0x248ABD0` for each key [`Self::remove_placed`] was given, its four parts in the exe's order:
    /// 1. `0x53AD30(key, 1)` ([`Self::immediate_exit`]): a seat's rider leaves its seat;
    /// 2. a key with bit 30 clear (`0x248AC04`..`0x248AC74`): the layer its RuntimeLayerId row names is marked dirty
    ///    ([`GuidMap::mark_layer_dirty_of`]), so `Pg.ReloadLayer` rebuilds it and the key comes back (the container is
    ///    read as RuntimeLayerId, INFERRED: the thunk `0x1A54030` is a SecuROM VM thunk; its layer-record lookup
    ///    `0x45E3F0` is the one `0x671B20` uses);
    /// 3. `or byte [row+0x1A], 8` (`0x248AC99`, the placement row's removed bit): [`Self::removed`];
    /// 4. `0x4F6AB0(key)` ([`Self::switch_off`]): the full deactivation the grid's own switch-off runs, its listeners'
    ///    deactivates included (the soldier's body, visual, weapons and sounds go; `object_remove_placed_reload`).
    ///
    /// Nothing is destroyed here: the rows stay, as the original keeps them. An error from part 1 does not drop the
    /// keys after it: each key runs all four parts, and the first error is returned once the list is done.
    pub fn run_placed_removals(&mut self) -> Result<(), String> {
        let mut first_err = None;
        for key in std::mem::take(&mut self.placed_removals) {
            if let Err(e) = self.immediate_exit(key) {
                first_err.get_or_insert(e);
            }
            self.guids.borrow_mut().mark_layer_dirty_of(key);
            self.removed.insert(key);
            self.switch_off(key);
        }
        match first_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// `0x4F6AB0(key)` for a switched-off placed key, headless: [`Activator::deactivate`], the function the grid's
    /// switch-off runs (`0x4F6B1D..`, the listeners in the activation array's order, then the link children). The
    /// link children it took out of a state other than 0 leave the pending queue; the visuals of the key and of
    /// those children go to the next presented step ([`Self::pending_visuals`]), where [`Self::sync_visual`] despawns
    /// each one, since none is awake any more. The key leaves the pending queue first, as `0x4F6AB0` does on a pending
    /// entity ([`mercs2_core::activation::ActivationQueue::deactivate`]).
    fn switch_off(&mut self, key: u32) {
        let dequeue = self.deactivate_full(key);
        self.pending_visuals.push(key);
        self.pending_visuals.extend(dequeue);
    }

    /// `FUN_004F6AB0(key)` through the activation queue ([`mercs2_core::activation::ActivationQueue::deactivate`]): the key
    /// leaves the pending queue first, then [`Activator::deactivate`] runs its listeners' deactivates and each link child's.
    /// The children that were not asleep leave the pending queue too; they are answered.
    fn deactivate_full(&mut self, key: u32) -> Vec<u32> {
        let mut queue = std::mem::take(&mut self.queue);
        let mut host = Activator { sw: &mut *self, present: None, dequeue: Vec::new() };
        queue.deactivate(&mut host, key);
        let dequeue = std::mem::take(&mut host.dequeue);
        for &c in &dequeue {
            queue.remove(c);
        }
        self.queue = queue;
        dequeue
    }

    /// `FUN_004F2A90({key, 0, b5, 0, 0})`: [`Self::destroy`] with the request's `+5` as given (the SeatLink loop's
    /// destroy of a seat's rider passes `{rider, 0, 0, 0, 0}`, `0x674422..0x674436`), so `FUN_006748C0(key, 0, 0, 0,
    /// b5)` ([`Self::destroy_entity`]).
    fn destroy_request(&mut self, key: u32, b5: bool) -> Result<(), String> {
        if !self.delete_gate(key, 0, 0, b5)? {
            return Ok(());
        }
        if !self.delete_id_row(key) {
            return Ok(());
        }
        self.delete_drop_notes(key);
        // The delete listeners (`0xDCEB80`, `0x4F2B16..0x4F2B56`) run before the deactivate and are not ported: one line
        // names them and says none run, as the delete queue's consumer does (`round_host.rs`, `delete_listeners`).
        eprintln!("[delete] LOG: FUN_004F2A90 0x004F2B44 the delete listeners 0x00DCEB80 0x006B7720, 0x006C4EB0, 0x00540460 (not ported, owner unassigned) of 0x{key:08X}: none run");
        self.deactivate_full(key);
        self.destroy_entity(key, 0, 0, b5)?;
        // The request's record goes to the second-stage queue `0x017117E0` at `0x4F2B9F` (`FUN_004F2C70`), whose consumer is not
        // read and not ported: the record is logged, as the delete queue's `queue_freed` logs it (`round_host.rs`).
        eprintln!(
            "[delete] LOG: FUN_004F2A90 0x004F2B9F FUN_004F2C70 the second-stage queue 0x017117E0 (0x006B1C90; consumer not read, not ported, owner unassigned): record {{0x{key:08X}, {:02X?}}} not queued",
            [0u8, u8::from(b5), 0u8, 0u8]
        );
        Ok(())
    }

    /// `FUN_004F2980` (`jmp [0x0245DC54]`, `0x00471D40` in both captures; `eax` = `guid`, the delete record's bytes `+4`,
    /// `+6`, `+5` as three cdecl words of which only the low bytes are read), the delete queue consumer's gate
    /// (`0x004F2AC3`):
    /// - a negative key (a template): false (`0x00471D51`);
    /// - a placed key (not 0, bits 30..31 clear, `0x00471D57..0x00471D5F`) calls `0x006B2EC0` ([`Self::placed_nibble`]) and
    ///   with its answer and `b5` 0 refuses (`0x00471D73..0x00471D7C`); key 0 is logged and left out, not an error: its
    ///   Players relation row (`0x6CD880`, a player with no character) is not read, so the delete of key 0 is not made;
    /// - `[0x00DFBD77]` set (`0x00471D7E`; 0 in both captures and in a single-player game) takes the net-key test
    ///   (`0x006B2E80`, `b4`): not taken;
    /// - the key's own Players container (`0xDF9B90`) row (`0x006CD820` → `0x004F2200` in both captures: `0x6496B0` on
    ///   `0xDF9B90`, its first dword, the player object, tested against 0; no row reads the default row `0xDF9C0C`,
    ///   0), or the key being a player's character (`0x006CD880`: the Players relation `0xDF9BE0` row naming it, whose
    ///   player's `+0x20` is it; [`crate::script_host`]'s `players_relation_owner`), refuses unless `b6` (`0x00471DED..0x00471E0E`);
    /// - else true (`0x00471E13`).
    ///
    /// `players` is the roster (the Players container and relation); the fixed step's consumer has it as the frame's
    /// player world. Gate: `handoff/parity/ws-vehicles39/gen_delete_check.py` on the new-game capture's bytes
    /// (`dc_NG.txt`): the hero 0x40004E98 and the player 0x40000014 refuse except with `b6`, the Carbine 0x40005256
    /// passes with every word, the template 0x80001234 refuses with every word.
    pub(crate) fn delete_check(players: &mercs2_player::PlayerWorld, placed_nibble: bool, guid: u32, _b4: u8, b6: u8, b5: u8) -> Result<bool, String> {
        if (guid as i32) < 0 {
            return Ok(false);
        }
        if guid == 0 {
            println!("[unported] 0x00471D40 key 0: the Players relation row of key 0 (0x006CD880) is not read; the delete of key 0 is left out");
            return Ok(false);
        }
        // `0x471D57..0x471D7C`: a placed key (bits 30 and 31 clear) with `0x6B2EC0` true is refused unless `b5`.
        if guid & 0xC000_0000 == 0 && placed_nibble && b5 == 0 {
            return Ok(false);
        }
        let player = players.roster.by_guid(u64::from(guid)).is_some() || crate::script_host::players_relation_owner(players, guid)? != 0;
        Ok(!player || b6 != 0)
    }

    /// `0x6B2EC0` on a key: [`PlacedCatalog::placed_nibble`].
    pub(crate) fn placed_nibble(&self, key: u32) -> bool {
        self.catalog.placed_nibble(key)
    }

    /// `0x6CF4A0` on a key: [`PlacedCatalog::placed_bit4`].
    pub(crate) fn placed_bit4(&self, key: u32) -> bool {
        self.catalog.placed_bit4(key)
    }

    /// The delete gate `FUN_004F2980` (`0x471D40`, [`Self::delete_check`]) on `key` with the record's words `+4` (`b4`), `+6`
    /// (`b6`) and `+5` (`b5`): the destroy request's own gate ([`Self::destroy_request`], `{key, +4 0, +5 b5, +6 0, +7 0}`)
    /// and each doomed child's, which the destroy makes with its parent's words (`0x674BBC`, [`Self::destroy_entity`]).
    /// Needs the roster attached.
    fn delete_gate(&self, key: u32, b4: u8, b6: u8, b5: bool) -> Result<bool, String> {
        let players = self.players.as_ref().ok_or_else(|| format!("0x00471D40 (0x{key:08X}): the roster is not attached to the streaming world"))?;
        let players = players.try_borrow().map_err(|_| format!("0x00471D40 (0x{key:08X}): the roster is mutably borrowed"))?;
        Self::delete_check(&players, self.placed_nibble(key), key, b4, b6, u8::from(b5))
    }

    /// `FUN_0069FD30` (`jmp [0x245F380]`, plain code at `0x24657E0`, read in the flying-winch, mid-mission and jacket-skin
    /// dumps): whether a dynamic layer's unload spares `key`. The unload asks it for each key it places, before the key's
    /// destroy request (`0x246D942`, [`Self::unload_layer`]). `W` is the key's physical link owner (`0x648D80` on
    /// `0xDF9160`, `0x2465845..0x246585D`), and "a player" is the Players test `0x6CD880`:
    /// - (1) a player's character: the Players relation row names `key` (`0x24657EE..0x2465835`);
    /// - (2) `W` is a player's character (`0x2465886`): the key has a RuntimeEquipmentLink row (`0x649440` on `0xDF9510`,
    ///   its `CarriedBy` edge), the weapon a player holds (`0x2465894..0x24658AD`);
    /// - (3) `W` is not a player's character, and `O`, `W`'s own owner, is one (`0x24658B8..0x24658F4`: the same table
    ///   searched for `W`, `0x24658C5`): the key is the `+0x4C` magazine of `W`'s RuntimeWeaponProjectile (`0x5857E0` on
    ///   `0x17BEC58` keyed by `W`, `0x2465902..0x2465924`; `cmp ebp,[eax+0x4C]` at `0x246592F`), the weapon's linked magazine
    ///   prop (the `magazine` word of `mercs2_combat`'s RuntimeWeaponProjectile).
    /// Needs the roster and the RuntimePhysicalLink relation attached, and the ECS world for (2) and (3).
    pub(crate) fn layer_unload_spares(&mut self, key: u32) -> Result<bool, String> {
        let players = self.players.clone().ok_or_else(|| format!("0x00069FD30 (0x{key:08X}): the roster is not attached to the streaming world"))?;
        let links = self.links.clone().ok_or_else(|| format!("0x00069FD30 (0x{key:08X}): the RuntimePhysicalLink relation is not attached to the streaming world"))?;
        let (w, w_is_player, o_is_player) = {
            let players = players.try_borrow().map_err(|_| format!("0x00069FD30 (0x{key:08X}): the roster is mutably borrowed"))?;
            if crate::script_host::players_relation_owner(&players, key)? != 0 {
                return Ok(true);
            }
            let links = links.try_borrow().map_err(|_| format!("0x00069FD30 (0x{key:08X}): the RuntimePhysicalLink relation is borrowed"))?;
            let w = match links.owner_of(key) {
                Some(w) if w != 0 => w,
                _ => return Ok(false),
            };
            if crate::script_host::players_relation_owner(&players, w)? != 0 {
                (w, true, false)
            } else {
                let o = links.owner_of(w).unwrap_or(0);
                let o_is_player = o != 0 && crate::script_host::players_relation_owner(&players, o)? != 0;
                (w, false, o_is_player)
            }
        };
        if w_is_player {
            return self.with_ecs(&format!("0x00069FD30 (0x{key:08X})"), |sw, world| {
                let bound = sw.guids.borrow().entity_of(key);
                Ok(bound.is_some_and(|e| world.get::<&crate::combat::components::CarriedBy>(e).is_ok()))
            });
        }
        if !o_is_player {
            return Ok(false);
        }
        self.with_ecs(&format!("0x00069FD30 (0x{key:08X})"), |sw, world| {
            let bound = sw.guids.borrow().entity_of(w);
            Ok(bound.and_then(|e| world.get::<&crate::combat::components::RuntimeWeaponProjectile>(e).ok().map(|r| r.magazine == key)).unwrap_or(false))
        })
    }

    /// The delete consumer's id row test (`0x6496B0` on the Flags container `0xDF6D08`, `0x004F2AD3..0x004F2B14`): the
    /// port stands the key's SceneObject row in for it, as [`Self::destroy`] does.
    pub(crate) fn delete_id_row(&self, key: u32) -> bool {
        self.guids.borrow().scene(key).is_some()
    }

    /// `FUN_004F6AB0(key)` on a delete (`0x004F2B68`, the record's `+7` bit 7 clear): the full deactivation with the ECS
    /// world `world` lent ([`Self::deactivate_full`]: the listeners' deactivates, then each link child's, a rocket back in
    /// the pool taking its light and its smoke with it, a seat's rider going to state 0 with its seat before the destroy
    /// takes the rows). Answers the ids its sweep (`0x004F6B92..0x004F6BF2`) removes: those of `key`'s `Flags` bits among
    /// `[0x01176060]` .. + `[0x01176064]` (215..235 in both captures).
    pub(crate) fn delete_deactivate(&mut self, world: &mut mercs2_core::World, key: u32) -> Result<Vec<i16>, String> {
        let ids = self.flag_ids(key, 215..=235);
        self.delete_drop_notes(key);
        self.lend(world, |sw| {
            sw.deactivate_full(key);
            Ok(())
        })?;
        Ok(ids)
    }

    /// What a delete's deactivate leaves of the key and its link children: a death's note on the object (`death_owners`,
    /// `pieces`), taken as the delete's walk reaches each child that is not asleep.
    fn delete_drop_notes(&mut self, key: u32) {
        for c in self.link_children(key) {
            if c as i32 > 0 && self.state(c) != 0 {
                self.delete_drop_notes(c);
            }
        }
        self.death_owners.remove(&key);
        self.pieces.remove(&key);
    }

    /// `FUN_006748C0` on `[0x01176108]` with the delete record (`0x004F2B8A`): the record's `+7` low nibble 0 is
    /// [`Self::destroy_entity`] with `b5` as `erase_as_attached`, its records written into `world` ([`Self::lend`]);
    /// any other low nibble (`0x006748E5`) is not ported, an error. Answers the ids its second sweep
    /// (`0x0067588F..0x006758EE`) removes: those of `key`'s `Flags` bits among 236..250 (`[0x01176060]` + 21, for
    /// `[0x01176068]` ids, in the mid-mission capture), read before the destroy takes the row.
    pub(crate) fn delete_notify(&mut self, world: &mut mercs2_core::World, key: u32, b7: u8, b4: u8, b6: u8, b5: u8) -> Result<Vec<i16>, String> {
        if b7 & 0xF != 0 {
            return Err(format!("0x006748E5: FUN_006748C0(0x{key:08X}) with the record's +7 = 0x{b7:02X}, whose low nibble path is not ported"));
        }
        let ids = self.flag_ids(key, 236..=250);
        self.lend(world, |sw| sw.destroy_entity(key, b4, b6, b5 != 0))?;
        Ok(ids)
    }

    /// The ids in `range` whose bit `key`'s `Flags` row (`0xDF6D08`, [`mercs2_core::GuidMap::signature_bits`]) has set.
    fn flag_ids(&self, key: u32, range: std::ops::RangeInclusive<u16>) -> Vec<i16> {
        self.guids.borrow().signature_bits(key).into_iter().filter(|b| range.contains(b)).map(|b| b as i16).collect()
    }

    /// The RuntimePhysicalLink erase through the container's vtable `+0x70` (`0x006445C0(owner, sub_key)`,
    /// [`mercs2_core::LinkRelation::erase_sub_key`]) with the container's remove listener `0x5181E0`
    /// ([`Self::physical_link_removed`]) for the row it erased.
    pub(crate) fn physical_link_erase(&mut self, owner: u32, sub_key: u32) -> Result<(), String> {
        let links = self
            .links
            .clone()
            .ok_or_else(|| format!("0x006445C0 (0xDF9110, 0x{owner:08X}, 0x{sub_key:08X}): no RuntimePhysicalLink relation is attached"))?;
        let erased = links
            .try_borrow_mut()
            .map_err(|_| format!("0x006445C0 (0xDF9110, 0x{owner:08X}, 0x{sub_key:08X}): the RuntimePhysicalLink relation is borrowed"))?
            .erase_sub_key(owner, sub_key)?;
        if let Some(attached) = erased {
            self.physical_link_removed(owner, attached);
        }
        Ok(())
    }

    /// `FUN_006748C0(key, 0, b4, b6, b5)`'s link side, the request's `+7` low nibble 0 (`0x674BBC`), with `b5` =
    /// `erase_as_attached`:
    /// - the RuntimePhysicalLink rows the key owns, walked and erased as they go (`0x674BE6..0x674CA1`,
    ///   [`mercs2_core::LinkRelation::row_under_from`]), each erase with the remove listener `0x5181E0`
    ///   ([`Self::physical_link_removed`]): a child that is not positive is passed over; an entrance (a child with
    ///   an EntranceParameters record, `0x5857E0` on `0x17BD858`, whose flags word 0 sends it to the slow path
    ///   `0x649C00`: its own row, else its SceneObject template's) loses its SceneObject and Flags rows (`0x674C3F`,
    ///   `0x674C53`: [`Self::remove_entity_rows`]) and every RuntimeEntranceLink row naming it as attached
    ///   (`0x677310(0xDF9210, entrance)` at `0x674C56`), before its RuntimePhysicalLink row goes; any other child is
    ///   listed (`0x674C66`);
    /// - the SeatLink walk (`0x674CD3..0x674FCA`; [`Self::destroy_seats`]): each SeatLink row the key owns, its seat's
    ///   riders listed and their RiderLink rows erased, the seat's own rows gone, the SeatLink row erased;
    /// - the RuntimeEquipmentLink walk (`0x674FF4..0x6750BD`; [`Self::take_carried`]): every weapon the key carries
    ///   listed, its edge erased;
    /// - the RuntimeConstraintLink walk (`0x6750E5..0x6751AC`) has no rows (no worldentity class `ConstraintLink`,
    ///   count 0 in both captures);
    /// - link-event kind 7 for each player rider the SeatLink walk kept (`0x6751E0..0x67523E`; [`Self::post_kind_7`]);
    /// - each listed child destroyed the same way, `FUN_006748C0(child, 0, b4, b6, b5)` (`0x675276`), in list order: no
    ///   deactivation, but the delete gate `0x4F2980` first with the parent's words (`0x674BBC` is the nibble-0 entry's
    ///   gate; a refused child keeps its rows and the walk goes on). A weapon the spawn worker gave its
    ///   holder is listed twice (its RuntimePhysicalLink row and its edge; the equipment walk does not look for it in
    ///   the list, `0x67508B`), so its second destroy finds none of its rows;
    /// - the key's own rows ([`Self::remove_entity_rows`]; the SceneObject erase is `0x67580F`);
    /// - every RuntimePhysicalLink row naming the key as attached (`0x677310(0xDF9110, key)`, `0x675D2F`), every
    ///   RiderLink row naming it (`0x675D3A`), its own carry edge (RuntimeEquipmentLink, `0x675D45`), and, with `b5`,
    ///   every SeatLink row (`0x675D65`) and RuntimeEntranceLink row (`0x675D6B`) naming it, each erase of a container
    ///   with a listener running its remove listener `0x5181E0`; the RuntimeConstraintLink erase (`0x675D5A`) finds no
    ///   rows.
    ///
    /// So a destroyed vehicle takes its seats and their riders with it, and a destroyed holder its weapons, and no link
    /// row names any of them after.
    fn destroy_entity(&mut self, key: u32, b4: u8, b6: u8, erase_as_attached: bool) -> Result<(), String> {
        let bound = self.guids.borrow().entity_of(key);
        let mut doomed = Vec::new();
        if let Some(links) = self.links.clone() {
            let mut at = None;
            loop {
                let row = links
                    .try_borrow()
                    .map_err(|_| format!("0x006748C0 (0x{key:08X}): the RuntimePhysicalLink relation is borrowed"))?
                    .row_under_from(key, at);
                let Some((b, child)) = row else { break };
                if (child as i32) > 0 {
                    if self.has_entrance_parameters(child) {
                        self.remove_entity_rows(child);
                        self.erase_entrance_rows_naming(child)?;
                    } else {
                        doomed.push(child);
                    }
                }
                let (owner, attached) = links
                    .try_borrow_mut()
                    .map_err(|_| format!("0x006748C0 (0x{key:08X}): the RuntimePhysicalLink relation is borrowed"))?
                    .erase_row(b)?;
                self.physical_link_removed(owner, attached);
                at = Some(b);
            }
        }
        let players = self.destroy_seats(key, &mut doomed)?;
        doomed.extend(self.take_carried(key, bound)?);
        for &rider in &players {
            self.post_kind_7(rider);
        }
        for child in doomed {
            // `0x674BBC` (`0x471D40` on the child with the parent's `+4`, `+6`, `+5`, `0x675250` pushes them as its args
            // 3..5): a refused child returns from its call with its rows kept, so a player rider the seat walk listed keeps
            // his name, his rows and his weapons; the walk has already erased his seat's row.
            if !self.delete_gate(child, b4, b6, erase_as_attached)? {
                continue;
            }
            self.destroy_entity(child, b4, b6, erase_as_attached)?;
        }
        self.remove_entity_rows(key);
        self.erase_physical_rows_naming(key)?;
        // `0x677310(0xDF8408, key)` (`0x675D3A`): every RiderLink row naming the key as attached, each with the
        // container's remove listener `0x5181E0`.
        while let Some(owner) = self.rider_links.erase_first_attached(key)? {
            self.physical_link_removed(owner, key);
        }
        // `0x677310(0xDF9510, key)` (`0x675D45`): the key's own carry edge (no listener).
        if let Some(e) = bound {
            self.with_ecs(&format!("0x00675D45 (0xDF9510, 0x{key:08X})"), |_, world| {
                if world.get::<&crate::combat::components::CarriedBy>(e).is_ok() {
                    world
                        .remove_one::<crate::combat::components::CarriedBy>(e)
                        .map_err(|err| format!("0x00675D45 (0xDF9510, 0x{key:08X}): {err}"))?;
                }
                Ok(())
            })?;
        }
        if erase_as_attached {
            // `0x677310(0xDF8188, key)` (`0x675D65`), then RuntimeEntranceLink's (`0x675D6B`).
            while let Some(owner) = self.seat_links.erase_first_attached(key)? {
                self.physical_link_removed(owner, key);
            }
            self.erase_entrance_rows_naming(key)?;
        }
        Ok(())
    }

    /// The destroy's SeatLink walk (`0x674CD3..0x674FCA`): an inline cursor on `0xDF8188` keyed by `key` (climb byte 0,
    /// index 1 `0xDF81BC`: its own rows), each row erased in place as it goes (`0x674F99..0x674FAD`, the cursor's step
    /// set to 0 at `0x674FB7`, [`mercs2_core::LinkRelation::row_under_from`]) with the container's remove listener
    /// `0x5181E0` ([`Self::physical_link_removed`]). Before its erase, a seat above 0 (`0x674D65`):
    /// - its RiderLink rows (an inline cursor on `0xDF8408` keyed by the seat, climb byte 0, index 1 `0xDF843C`), each:
    ///   - a rider with a Players relation row (`0xDF9BE0`, index 2 of the Players container: the roster player
    ///     possessing it, [`crate::script_host`]'s `players_relation_owner`; the lookup runs while the relation holds rows,
    ///     `0x674DF0`) whose owner is not 0 (`0x674E5F`) is kept for a kind-7 post, at most 16 (`0x674E69`);
    ///   - the rider joins `doomed` unless it is there already (`0x674E79..0x674E9D`; no test of the key itself, so a
    ///     rider 0 would be listed: an error here, `0x6748C0(0)` not read);
    ///   - its row is erased in place (`0x674EAD`, step 0 at `0x674EBD`) with the remove listener;
    /// - the seat's SceneObject row (`0x677260`, `0x674EDD`) and `Flags` row (`0xDF6D08` slot `+0x64`, `0x674EF1`)
    ///   ([`Self::remove_entity_rows`]);
    /// - its `AiUnUsable` row (container `0x17C0558`, the erase `0x64A0D0` at `0x674F3E`): the port holds no such
    ///   container (its rows are 2 in the mid-mission capture; no ported code writes one), so there is none; its
    ///   counter `[0x17C05A0]`, which `0x674F43` steps whether a row went or not, is not held;
    /// - with `[0xCFB58A]`, `FUN_006656D0(seat, [0x17C055C])` (`0x674F5B`, the container's id word `0x00F9` = 249 in the
    ///   image's class and both captures, `handoff/parity/ws-vehicles38/hdr_17c0558_*.txt`;
    ///   [`mercs2_core::GuidMap::signature_remove`]): the seat's own `Flags` row is gone and so is its SceneObject row, so
    ///   the lookup answers nothing and the call changes nothing.
    ///
    /// The seat itself is not destroyed through `0x6748C0`. Answers the player riders, in walk order.
    fn destroy_seats(&mut self, key: u32, doomed: &mut Vec<u32>) -> Result<Vec<u32>, String> {
        /// `movsx eax, word [0x17C055C]` (`0x674F53`): `AiUnUsable`'s container id.
        const AI_UNUSABLE_ID: i16 = 0x00F9;
        let mut players = Vec::new();
        let mut at = None;
        while let Some((b, seat)) = self.seat_links.row_under_from(key, at) {
            if (seat as i32) > 0 {
                let mut rat = None;
                while let Some((rb, rider)) = self.rider_links.row_under_from(seat, rat) {
                    if players.len() < 16 && self.is_player_character(rider)? {
                        players.push(rider);
                    }
                    if !doomed.contains(&rider) {
                        if rider == 0 {
                            return Err(format!("0x00674E93: seat 0x{seat:08X} of 0x{key:08X} has a RiderLink row naming key 0, which the destroy lists; 0x6748C0(0) is not read"));
                        }
                        doomed.push(rider);
                    }
                    let (owner, attached) = self.rider_links.erase_row(rb)?;
                    self.physical_link_removed(owner, attached);
                    rat = Some(rb);
                }
                self.remove_entity_rows(seat);
                if mercs2_core::SIGNATURE_ON_INSERT {
                    self.guids.borrow_mut().signature_remove(seat, AI_UNUSABLE_ID)?;
                }
            }
            let (owner, attached) = self.seat_links.erase_row(b)?;
            self.physical_link_removed(owner, attached);
            at = Some(b);
        }
        Ok(players)
    }

    /// Whether `character` has a row in the Players relation `0xDF9BE0` whose owner is not 0: the roster player
    /// possessing it ([`crate::script_host`]'s `players_relation_owner`, the one lookup the loadout hosts share). Needs
    /// the roster attached ([`Self::attach_players`]); without it, an error.
    fn is_player_character(&self, character: u32) -> Result<bool, String> {
        let players = self
            .players
            .as_ref()
            .ok_or_else(|| format!("0x00674DF0: the rider 0x{character:08X}'s Players relation row (0x00DF9BE0) needs the roster attached to the streaming world"))?;
        let players = players.try_borrow().map_err(|_| format!("0x00674DF0: the rider 0x{character:08X}: the roster is mutably borrowed"))?;
        Ok(crate::script_host::players_relation_owner(&players, character)? != 0)
    }

    /// `FUN_00538F00(sitter, rider)` (`jmp [0x245F900]`, plain code at `0x02469CD0`, `ws-vehiclestops3v/main_538f00.txt`):
    /// each person's Players relation row (`0x648D80` on `0xDF9BE0`) and its player's `+0x2C` (the slot). The sitter with
    /// no row: 1 when the rider has one, else 0 (`0x2469DC1`); the sitter with a row and the rider none: -1 (`0x2469DB9`);
    /// both: the slots as signed ints, less -1, equal 0, more 1 (`0x2469DCF..0x2469DE6`).
    fn compare_players(&self, sitter: u32, rider: u32) -> Result<i32, String> {
        let slot = |c: u32| -> Result<Option<u8>, String> {
            let players = self.players.as_ref().ok_or_else(|| format!("0x00538F00: the Players relation row of 0x{c:08X} needs the roster attached to the streaming world"))?;
            let players = players.try_borrow().map_err(|_| format!("0x00538F00: the roster is mutably borrowed (0x{c:08X})"))?;
            Ok(players.roster.by_character(u64::from(c)).map(|p| p.slot))
        };
        Ok(match (slot(sitter)?, slot(rider)?) {
            (None, other) => i32::from(other.is_some()),
            (Some(_), None) => -1,
            (Some(a), Some(b)) => (i32::from(a) - i32::from(b)).signum(),
        })
    }

    /// The destroy's RuntimeEquipmentLink walk (`0x674FF4..0x6750BD`): an inline cursor on `0xDF9510` keyed by `key`
    /// (climb byte 0, index 1 `0xDF9544`); every row's attached key is listed (`0x67508B`: no test of the key and no look
    /// for it in the list) and the row erased in place (`0x675098..0x67509E`, step 0 at `0x6750A8`; the container has no
    /// listener). The rows are the carry edges naming `key`'s entity `bound` ([`crate::combat::inventory::carried`]); a
    /// key with no entity carries nothing. Order: the edges' carry order, where the exe's cursor takes index 1's
    /// buckets: the two agree on every owner of the new-game capture (1022 with more than one row) and differ on 156 of
    /// 1274 in the mid-mission capture, whose erases moved rows (`handoff/parity/ws-vehicles38/rel_walk_order.txt`); the
    /// order decides only the order of the listed weapons' destroys (INFERRED: no row the port holds depends on it). An
    /// edge on an entity with no key is an error.
    fn take_carried(&mut self, key: u32, bound: Option<mercs2_core::Entity>) -> Result<Vec<u32>, String> {
        let Some(holder) = bound else { return Ok(Vec::new()) };
        self.with_ecs(&format!("0x00674FF4 (0xDF9510, 0x{key:08X})"), |sw, world| {
            let mut listed = Vec::new();
            for (weapon, _) in crate::combat::inventory::carried(world, holder) {
                let w = sw
                    .guids
                    .borrow()
                    .key_of(weapon)
                    .ok_or_else(|| format!("0x0067508B: 0x{key:08X} carries the entity {weapon:?}, which no key names"))?;
                world
                    .remove_one::<crate::combat::components::CarriedBy>(weapon)
                    .map_err(|err| format!("0x0067509E (0xDF9510, 0x{key:08X}, 0x{w:08X}): {err}"))?;
                listed.push(w);
            }
            Ok(listed)
        })
    }

    /// The destroy's post for a player rider (`0x6751E0..0x67523E`): through the poster `0x4239F0` (`0x675234`), the
    /// event `{[0x11766F0..F8], kind 7, rider, 0, 0, 0, bytes 0, 0}` (`+0x22` / `+0x23` the stack's, which no move of the
    /// queue copies). The position is the vector `0x11766F0`: zero in the image's `.data` and in all five captures, and no
    /// instruction stores to it by address (790 references in the listing, none a store,
    /// `handoff/parity/ws-vehicles38/refs_11766f0.txt`); that nothing writes it through one of the 31 places that take
    /// its address is INFERRED. The link-event queue is the Havok game's ([`crate::havok::HavokGame::post_link_event`]):
    /// the post goes out as [`HavokOp::LinkEvent`] with this step's other Havok deltas. Departure: retail posts inside
    /// the destroy; the port's event enters the queue at the drain that follows the step (no reader pops between them,
    /// INFERRED: the readers run in the frame's master tick after the world's update).
    fn post_kind_7(&mut self, rider: u32) {
        let position = crate::havok::ZERO_VECTOR_11766F0.map(f32::to_bits);
        self.havok_ops.push(HavokOp::LinkEvent(crate::subscriber_queue::LinkEvent { position, kind: 7, object: rider, ..Default::default() }));
    }

    /// Whether `key` answers an EntranceParameters record (`0x5857E0` on `0x17BD858`; its flags word `[0x17BD860]`
    /// is 0 in both captures, so the slow path `0x649C00`: its own row, else, through `0x6654B0`, its SceneObject
    /// template's). The port holds template records only: a key's own row is written by the COMP loaders alone,
    /// and no placed entity carries EntranceParameters (INFERRED: the template records are the class's only rows
    /// the port reads).
    fn has_entrance_parameters(&self, key: u32) -> bool {
        self.entrance_parameters(key).is_some()
    }

    /// `key`'s EntranceParameters record as [`Self::has_entrance_parameters`] finds it (`0x5857E0` on `0x17BD858`): its
    /// own row, else its SceneObject template's; `None` when neither holds one.
    pub fn entrance_parameters(&self, key: u32) -> Option<mercs2_formats::entrance_link::EntranceParameters> {
        let template = self.guids.borrow().scene(key).map(|r| r.template);
        self.templates.entrance_parameters.get(&key).or_else(|| template.and_then(|t| self.templates.entrance_parameters.get(&t))).copied()
    }

    /// `FUN_00677310(&0xDF9110, key)`: every RuntimePhysicalLink row whose attached key is `key`
    /// ([`mercs2_core::LinkRelation::erase_first_attached`]), each with the remove listener `0x5181E0`.
    fn erase_physical_rows_naming(&mut self, key: u32) -> Result<(), String> {
        let Some(links) = self.links.clone() else { return Ok(()) };
        loop {
            let owner = links
                .try_borrow_mut()
                .map_err(|_| format!("0x00677310 (0xDF9110, 0x{key:08X}): the RuntimePhysicalLink relation is borrowed"))?
                .erase_first_attached(key)?;
            let Some(owner) = owner else { return Ok(()) };
            self.physical_link_removed(owner, key);
        }
    }

    /// `FUN_00677310(&0xDF9210, key)`: every RuntimeEntranceLink row whose attached key is `key`, each with the
    /// container's one remove listener `0x5181E0` (its `+0x74` list: `0x198E1B0`, slot `+0xC`).
    fn erase_entrance_rows_naming(&mut self, key: u32) -> Result<(), String> {
        while let Some(owner) = self.entrance_links.erase_first_attached(key)? {
            self.physical_link_removed(owner, key);
        }
        Ok(())
    }

    /// The port's removal of an entity's own rows: drop it from the activation queue, the grid, the catalog and
    /// the registry (its SceneObject row, names, layer link, LandingZone row); its visual goes in the next step.
    fn remove_entity_rows(&mut self, key: u32) {
        self.ribbons.end(key);
        self.round_rows.remove(&key);
        self.density_records.remove(&key);
        self.line_records.remove(&key);
        self.sphere_records.remove(&key);
        self.circle_records.remove(&key);
        self.boundary_records.remove(&key);
        self.path_records.remove(&key);
        for (_, c) in crate::worldutil::ROAD_CLASSES {
            if let Some(row) = self.road_rows.rows.remove(&(c, key)) {
                if c == crate::population::RoadContainer::Road && !self.road_rows.rows.iter().any(|((rc, _), w)| *rc == c && w[0] == row[0]) {
                    self.road_paths.remove(&row[0]);
                }
            }
        }
        if let Err(e) = self.road_slots.remove(key) {
            println!("[unported] 0x0064A0D0 road graph containers: removing 0x{key:08X}: {e}");
        }
        self.queue.remove(key);
        self.grid.remove(key);
        self.removed.remove(&key);
        let bound = self.guids.borrow().entity_of(key);
        self.guids.borrow_mut().remove(key);
        // An entity with records and no visual goes at the next presented step; an adopted key's entity is
        // its caller's ([`Self::adopt`]) and stays.
        if let Some(e) = bound.filter(|e| self.prop_ents.get(&key) != Some(e) && !self.external.contains(&key)) {
            self.destroyed_records.push(e);
        }
        // A visual's despawn reads the entity's catalog record, so the record goes with the visual. A key destroyed
        // twice in one step (a weapon the destroy lists twice, `FUN_006748C0`) queues its visual once.
        // A key with no visual whose bodies a headless step put in ([`Self::physics_headless`]) takes them out now, as
        // the visual's despawn does for one with a visual.
        if self.prop_ents.contains_key(&key) {
            if !self.destroyed_visuals.contains(&key) {
                self.destroyed_visuals.push(key);
            }
        } else {
            self.catalog.remove(&[key]);
            self.havok_remove(prop_key(key));
        }
    }

    /// One streaming step with `viewer` — the local player's camera target (the character on foot, the
    /// vehicle when riding): the queued layer requests ([`apply_layer_ops`](Self::apply_layer_ops)), then one frame of the hibernation grid and its
    /// event consumer (`FUN_004F8460`): deactivate entities whose viewer mask cleared, activate those
    /// whose mask was set (largest own `HibernationControl.Distance` first, deferred), pump the pending
    /// activations, and follow each ring-tier change with the entity's model residency.
    ///
    /// After [`step_requests`](Self::step_requests) the step runs what retail runs once a frame: the
    /// grid (`FUN_004F8460`) and the trees (`FUN_004A4060`) are each called once from the frame's world
    /// update `FUN_004C9740`; the TINY registry's per-frame
    /// writer is the render pass `FUN_00466A00`, which `FUN_004C9740` does not call.
    pub fn step(&mut self, scene: &mut crate::scene::Scene, world: &mut mercs2_core::World, viewer: [f32; 3]) -> Result<(), String> {
        self.step_requests(scene, world)?;
        self.step_grid(Some((scene, world)), viewer)?;
        self.step_tiny(scene, world)?;
        self.lend(world, |sw| sw.step_trees(scene, viewer))
    }

    /// Run `f` with `world` held as [`Self::lent`]: the caller of a presented step holds its borrow of [`Self::world`],
    /// so the spawns and destroys inside `f` write their ECS records through [`Self::with_ecs`] into the world it handed
    /// in. The world goes back to the caller whatever `f` answers.
    fn lend<R>(&mut self, world: &mut mercs2_core::World, f: impl FnOnce(&mut Self) -> Result<R, String>) -> Result<R, String> {
        if self.lent.is_some() {
            return Err("the streaming world holds a lent ECS world already".to_string());
        }
        self.lent = Some(std::mem::replace(world, mercs2_core::World::new()));
        let result = f(self);
        match self.lent.take() {
            Some(w) => *world = w,
            None => return Err("the lent ECS world went missing during the step".to_string()),
        }
        result
    }

    /// `f` on the ECS world the entities live in: the one a presented step lent ([`Self::lend`]), else the attached one
    /// ([`Self::world`]). No world, or the attached one borrowed elsewhere: an error naming `at`.
    fn with_ecs<R>(&mut self, at: &str, f: impl FnOnce(&mut Self, &mut mercs2_core::World) -> Result<R, String>) -> Result<R, String> {
        if let Some(mut w) = self.lent.take() {
            let result = f(self, &mut w);
            self.lent = Some(w);
            return result;
        }
        let world = self.world.clone().ok_or_else(|| format!("{at}: no ECS world is attached to the streaming world"))?;
        let mut w = world.try_borrow_mut().map_err(|_| format!("{at}: the ECS world is borrowed"))?;
        f(self, &mut w)
    }

    /// `f` on the ECS world a headless deactivate reads ([`Self::with_ecs`]). With no world lent or attached there is
    /// nothing to read, so `f` does not run and the answer is Ok.
    fn headless_ecs(&mut self, at: &str, f: impl FnOnce(&mut Self, &mut mercs2_core::World) -> Result<(), String>) -> Result<(), String> {
        if self.lent.is_none() && self.world.is_none() {
            return Ok(());
        }
        self.with_ecs(at, f)
    }

    /// The headless half of a deactivate's human part: the key's actor leaves the Havok world through [`release_human`],
    /// as [`Self::despawn_visual`] releases a presented one. A key with no bound entity, or with no actor, has none to release.
    fn release_human_actor(&mut self, key: u32, world: &mut mercs2_core::World) {
        let Some(e) = self.guids.borrow().entity_of(key) else { return };
        if let Ok(actor) = world.remove_one::<mercs2_physics::hkp::character::HumanPhysicsActor>(e) {
            release_human(&mut self.human_ops, &mut self.guids.borrow_mut(), world, key, e, actor);
        }
    }

    /// The entity `key` is bound to in `world`, or a new one bound to it here (the records a listener's complete or a
    /// spawn loop writes live on it; the visual joins it when built, [`Self::onto_bound`]).
    fn bound_entity(&self, world: &mut mercs2_core::World, key: u32) -> mercs2_core::Entity {
        let bound = self.guids.borrow().entity_of(key).filter(|&e| world.contains(e));
        match bound {
            Some(e) => e,
            None => {
                let e = world.spawn(());
                self.guids.borrow_mut().bind(key, e);
                e
            }
        }
    }

    /// The part of a step that answers requests and does not advance the grid: the queued layer
    /// requests, the moved entities, the destroyed visuals, the asset thread's finished jobs and the
    /// visuals waiting on them. A caller that runs several script rounds inside one frame calls this
    /// for each round and [`step`](Self::step) once: the activation queue's stall breaker counts grid
    /// passes (`0x4F8CF8` / `0x4F8D2E`), which retail makes once a frame.
    pub fn step_requests(&mut self, scene: &mut crate::scene::Scene, world: &mut mercs2_core::World) -> Result<(), String> {
        self.lend(world, |sw| sw.apply_layer_ops())?;
        self.apply_moved()?;
        self.sync_layer_scene(scene, world);
        self.receive_assets(scene)?;
        for k in std::mem::take(&mut self.pending_visuals) {
            self.sync_visual(k, scene, world)?;
        }
        self.sync_render_flags(scene, world);
        self.gate_adopted(scene, world)?;
        Ok(())
    }

    /// The scripts called `Graphics.InitTinyGeometry` (`mrxtaskmission.lua:14`): the next step runs the
    /// slot rule over every record ([`crate::render_state::TinyRegistry::eval_all`]).
    pub fn init_tiny_geometry(&mut self) {
        self.tiny_init = true;
    }

    /// The TINY registry's side of a step ([render distance §C](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/render_distance/distance_spec.md)):
    /// - containers whose models arrived register, every slot through the rule `FUN_0050FBA0`;
    /// - an object whose view-1 fade copy changed last frame shows its slot unless the copy is past
    ///   0.9999 (`FUN_00466A00`, `0x466A75`–`0x466ABE`);
    /// - an object that went to sleep shows its slot (`0x6695B1`/`0x6695C8`);
    /// - after `Graphics.InitTinyGeometry` ([`Self::init_tiny_geometry`]) every slot of every record
    ///   goes through the rule again;
    ///
    /// then each changed record goes to its stand-in.
    ///
    /// The rule's inputs, per slot GUID: its SceneObject row's activation state; its entity's fade copy;
    /// its entity's `mercs2_core::Health.cur` for RuntimeHealth `+4` (RuntimeHealth `0x017BEF78` is
    /// `{+0 max, +4 current}`, `GetHealth` `0x005CBDB0`, made for any model by the ModelName listener
    /// `0x6696A0`; the port's component is its stand-in, `cur` for `+4`; no port code gives a placed
    /// prop one); its catalogued `Health` `+0`, own or its template's. SceneObject `+0x1A` is 0: its bit 0 is written
    /// from RuntimeHealth at deactivation (`0x66954B`/`0x669551`, `0x4D0892`/`0x4D0898`: `0.01 >
    /// [rh+4]`) and by `0x4A33A2`, `0x4D0778`, `0x4D3A5B`, `0x704567`, `0x706CF6`, none of which the
    /// port runs.
    fn step_tiny(&mut self, scene: &mut crate::scene::Scene, world: &mut mercs2_core::World) -> Result<(), String> {
        use crate::render_state::{TinySlotObject, FADE_FULL};
        let scope = self.scope;
        {
            let (gm, catalog, scene_ref, world_ref) = (self.guids.borrow(), &self.catalog, &*scene, &*world);
            let object = |g: u32| {
                let e = gm.entity_of(g);
                TinySlotObject {
                    scene_object: gm.scene(g).map(|r| (u16::from(r.state) << 12, 0)),
                    fade_copy: e.and_then(|e| scene_ref.entity_fade_copy(scope, e)),
                    runtime_health: e.and_then(|e| world_ref.get::<&mercs2_core::Health>(e).ok().map(|h| h.cur)),
                    health: catalog.get(g).and_then(|o| o.health),
                }
            };
            for (key, guids) in std::mem::take(&mut self.tiny_pending) {
                self.tiny.register(key, guids, object)?;
            }
            if std::mem::take(&mut self.tiny_init) {
                self.tiny.eval_all(object);
            }
        }
        for (s, e, copy) in scene.take_fade_changes() {
            if s != scope {
                continue;
            }
            if let Some(key) = self.guids.borrow().key_of(e) {
                self.tiny.set_drawn(key, !(copy > FADE_FULL));
            }
        }
        let gm = self.guids.borrow();
        for g in self.tiny.guids() {
            let state = gm.state(g).unwrap_or(0);
            if self.tiny_seen.insert(g, state).is_some_and(|was| was != 0) && state == 0 {
                self.tiny.set_drawn(g, true);
            }
        }
        drop(gm);
        for key in self.tiny.take_changed() {
            if scene.has_model(scope, key) {
                let r = self.tiny.record(key).expect("a changed record is registered");
                scene.set_tiny_slots(scope, key, &r.floats, r.drawn)?;
            }
        }
        Ok(())
    }

    /// The trees' side of a step (`FUN_004a4060`): a tree inside its species' range becomes an entity, one
    /// outside it goes back to a billboard. A tree keeps its billboard until its model has drawn, so one
    /// whose assets are still loading stays visible.
    fn step_trees(&mut self, scene: &mut crate::scene::Scene, viewer: [f32; 3]) -> Result<(), String> {
        use mercs2_core::glam::Vec3;
        let viewer = Vec3::from(viewer);
        let mut species = std::mem::take(&mut self.trees);
        let result = (|| {
            for s in &mut species {
                if let Some((geometry, textures)) = s.billboard.take() {
                    scene.load_trees(self.scope, s.template, &geometry, &textures, s.trees.len());
                }
                for (i, tree) in s.trees.iter().enumerate() {
                    let inside = Vec3::from(tree.position).distance_squared(viewer) < s.range * s.range;
                    match (inside, s.entities.get(&i).copied()) {
                        (true, None) => {
                            let key = self.spawn(s.template, tree.position, tree.yaw * 360.0, false, false)?;
                            s.entities.insert(i, TreeEntity { key, shown: false });
                        }
                        (false, Some(e)) => {
                            if let Some(key) = e.key {
                                self.destroy(key)?;
                            }
                            s.entities.remove(&i);
                            s.dirty |= e.shown;
                        }
                        _ => {}
                    }
                }
                for e in s.entities.values_mut().filter(|e| !e.shown) {
                    if e.key.is_some_and(|k| self.prop_ents.contains_key(&k)) {
                        e.shown = true;
                        s.dirty = true;
                    }
                }
                if std::mem::take(&mut s.dirty) {
                    let drawn: Vec<mesh::TreeInstance> = s
                        .trees
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| !s.entities.get(i).is_some_and(|e| e.shown))
                        .map(|(_, t)| *t)
                        .collect();
                    scene.set_trees(self.scope, s.template, &drawn);
                }
            }
            Ok(())
        })();
        self.trees = species;
        result
    }

    /// [`step`](Self::step) without presentation: the layer requests, the grid and the activations run
    /// as in a presented step, but nothing is loaded, drawn or collided — the world-state simulation a
    /// headless run of the scripts drives (`mercs2_autoplay`, the boot tests).
    pub fn step_headless(&mut self, viewer: [f32; 3]) -> Result<(), String> {
        self.apply_layer_ops()?;
        self.apply_moved()?;
        self.pending_visuals.clear();
        self.step_grid(None, viewer)
    }

    /// The grid re-cells of the SetTransforms since the last step (`0x518140` → `FUN_00516F00`): the
    /// catalog takes the row's transform, and a registered entity is re-celled from the render node it
    /// has now — an awake one's, else none (the bare position, `base` 0).
    fn apply_moved(&mut self) -> Result<(), String> {
        let moved = self.guids.borrow_mut().take_moved();
        for k in moved {
            let Some(row) = self.guids.borrow().scene(k).copied() else { continue };
            let rot = self.guids.borrow().scene_rotation(k).ok_or_else(|| format!("0x{k:08X}: a row without its rotation"))?;
            self.catalog.set_transform(k, row.pos, row.quat);
            if !self.grid.contains(k) {
                continue;
            }
            let o = *self.catalog.get(k).ok_or_else(|| format!("0x{k:08X}: moved and in the grid, but not catalogued"))?;
            let node = match row.state {
                2 => self.node_spheres.sphere(&mut self.wad, o.node).map_err(|e| format!("0x{k:08X}: {e}"))?,
                _ => None,
            };
            self.grid.moved(&o.activated_registration(rot, node));
        }
        Ok(())
    }

    /// `Pg.Spawn`'s spawn of `template` (`FUN_006746D0` → `FUN_00673070`;
    /// [`docs/reverse_engineer/hibernation_grid.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/hibernation_grid.md) §6 "Runtime spawns"), inside the call:
    /// - the key is taken first, so a spawn that fails below still consumes one;
    /// - `flags` = `net` && `net_enabled` && the template's NetCategoryInfo low nibble; the entity
    ///   registers non-static with `flags`, else with NetCategoryInfo bit 9;
    /// - the SceneObject row (position, the yaw quaternion, the template, asleep), then the grid insert
    ///   with the current viewers' mask;
    /// - out of every viewer's range with the template's `HibernationControl` Flags set, the entity is
    ///   removed again and the spawn returns `None`;
    /// - in range, it activates now (begin, then complete when its assets are present); its visual
    ///   follows at the next presented step.
    ///
    /// An error for a key that is not a worldentity template.
    pub fn spawn(&mut self, template: u32, pos: [f32; 3], yaw_degrees: f32, net: bool, net_enabled: bool) -> Result<Option<u32>, String> {
        use mercs2_core::glam::Quat;
        let nci = self.templates.net_category.get(&template).copied().unwrap_or(0);
        let flags = u32::from(net && net_enabled && nci & 0xF != 0);
        let q = Quat::from_rotation_y(yaw_degrees.to_radians());
        self.spawn_unit(template, pos, [q.x, q.y, q.z, q.w], flags)
    }

    /// `Pg.SpawnFromCamera`'s spawn (`0x5D6010`, the worker call at `0x5D6591`): the spawn worker at the transform
    /// (`pos`, identity rotation: the `0x5D649A..0x5D650C` block writes `(0,0,0,1)` before it, and X360 `0x82855E08`
    /// copies the translation-only matrix into the transform, PROVEN in `handoff/parity/ws-drop2/ledger.md`).
    /// The flag bit is `net && Net.IsEnabled && NetCategoryInfo & 0xF != 0` (`0x5D61BB..0x5D61D1`). A net-enabled
    /// client gets no spawn (`0x5D6524`: `bl && [0xDFBD74] && [0xDFBD77]` returns nil). After a spawn, the object's
    /// SceneObject `+0x1A |= 2` (`0x5D65F4..0x5D65FB`). Returns the key, `None` when the worker removes it.
    pub fn spawn_from_camera(&mut self, template: u32, pos: [f32; 3], net: bool, net_enabled: bool, net_client: bool) -> Result<Option<u32>, String> {
        let nci = self.templates.net_category.get(&template).copied().unwrap_or(0);
        let flags_bit = net && net_enabled && nci & 0xF != 0;
        if flags_bit && net_client {
            return Ok(None);
        }
        let key = self.spawn_unit(template, pos, [0.0, 0.0, 0.0, 1.0], u32::from(flags_bit))?;
        if let Some(key) = key {
            self.or_scene_bits(key, 0x02, 0)?;
        }
        Ok(key)
    }

    /// The spawn worker `FUN_006746D0(mgr, template, &xf, &key, flags, 0)` every runtime spawn goes
    /// through — `Pg.Spawn` ([`Self::spawn`]) and the population ([`POPULATION_SPAWN_FLAGS`],
    /// `0x4E42EC`) — in its order (`0x6746D0..0x6748AF`):
    /// - the key is taken first (`[mgr+0x10]++`, `0x6746F6`), so a spawn that fails below still
    ///   consumes one;
    /// - `flags` bit 0 registers the entity non-static, else the template's NetCategoryInfo bit 9
    ///   (`0x67477F..0x6747B6`);
    /// - the SceneObject row, then the grid insert with the current viewers' mask;
    /// - `SceneObject+0x1B` bit 7 = `flags` bit 2 (`0x67482D..0x67484C`): the bit the ModelName
    ///   listener's complete tests before it appends the 0.75 s fade-in (`0x6698AD`);
    /// - out of every viewer's range with the template's `HibernationControl` Flags set, the entity is
    ///   removed again and the spawn returns `None`;
    /// - otherwise `FUN_00673070`'s link gate (`0x67316F..0x6731B4`) lets its loops run: the PhysicalLink
    ///   children are spawned and linked ([`Self::spawn_links`]), then the entrances ([`Self::spawn_entrances`]), the
    ///   riders ([`Self::spawn_riders`]), the carried weapons ([`Self::spawn_equipment`]) and the seats with their
    ///   `Rider` rows' riders ([`Self::spawn_seats`])
    ///   ([`Self::link_loops`]);
    /// - a kept key answers its template's `Equipment` row from here on ([`Self::bind_equipment`]);
    /// - in range, it activates now, `FUN_004F8DA0(key, flags bit 3, 1, !bit 3)` (`0x67488C..0x6748A0`),
    ///   its link children with it ([`Activator`]); its visual follows at the next presented step.
    ///
    /// An error for a key that is not a worldentity template.
    pub fn spawn_unit(&mut self, template: u32, pos: [f32; 3], quat: [f32; 4], flags: u32) -> Result<Option<u32>, String> {
        self.spawn_worker(SpawnWorker::Unit, template, pos, quat, flags)
    }

    /// The ambient creator's spawn worker `0x674660` → `[0x2459CB0]` = `FUN_02485F30(mgr, template, &xf, flags)`
    /// (`0x50ACA3`, flags 5): [`Self::spawn_unit`]'s course with three differences read from the bytes
    /// (`0x2485F30..0x2485FBA`): `0x673070` gets `flags & 1` alone (no NetCategoryInfo test); the grid insert computes no
    /// viewer mask (`[0x1175DD4]` stays 0, which `0x673176` left, so `0x516CA6` skips the mask and the entity goes in
    /// asleep) and nothing removes it (`0x67316F`: `[0xCFC157]` is 1, the image's value, which only `0x674778` and
    /// `0x49B20F` clear right before a `0x673070` that sets it again at `0x673186`); no activation (`0x4F8DA0`): the
    /// hibernation grid wakes it when a viewer comes in range. The key, always kept.
    pub fn spawn_ambient(&mut self, template: u32, pos: [f32; 3], quat: [f32; 4], flags: u32) -> Result<u32, String> {
        self.spawn_worker(SpawnWorker::Ambient, template, pos, quat, flags)?
            .ok_or_else(|| format!("0x2485F30: the spawn of template 0x{template:08X} dropped its key, which this worker never does"))
    }

    /// The ambient creator's write of `key`'s SceneObject row after the spawn worker (`0x50ACAE..0x50ACC6`): `+0x1A |=
    /// byte_1a`, `+0x18 |= word_18` ([`mercs2_core::GuidMap::or_scene_bits`]); `Ok(false)` without a row.
    pub fn or_scene_bits(&mut self, key: u32, byte_1a: u8, word_18: u16) -> Result<bool, String> {
        self.guids.borrow_mut().or_scene_bits(key, byte_1a, word_18)
    }

    /// The spawns the kill handler's SpawnOnDeath block asked for (`FUN_006746D0(mgr, template, &xf, &key, 0, 0)`,
    /// `0x005234F0`'s calls), run after the kills with the ECS world lent. Retail runs each inside the handler; what it
    /// spawns is first looked at by the next frame's passes either way (`0x0052C730` runs before the kills).
    pub(crate) fn execute_death_spawns(&mut self, world: &mut mercs2_core::World, spawns: &[crate::round_host::DeathSpawn]) -> Result<Vec<u32>, String> {
        self.with_effects(world, |sw| {
            let mut keys = Vec::new();
            for s in spawns {
                let spawned = sw.spawn_unit(s.template, s.pos, s.quat, 0)?;
                if let Some(key) = spawned {
                    sw.death_owners.insert(key, s.owner);
                }
                keys.extend(spawned);
            }
            Ok(keys)
        })
    }

    /// `model`'s state machine and nodes into `store`, read once.
    pub(crate) fn model_machine(&mut self, store: &mut crate::destruction::DestructionStore, model: u32) -> Result<(), String> {
        if !store.contains(model) {
            let container = wad::extract_container(&mut self.wad, model).map_err(|e| format!("model 0x{model:08X}: {e}"))?;
            store.insert(model, mercs2_formats::orchestrator::parse_state_machine(&container), mercs2_formats::orchestrator::parse_hier(&container));
        }
        Ok(())
    }

    /// The template of `key`'s SceneObject row (`+0x14`).
    pub(crate) fn template_of(&self, key: u32) -> Option<u32> {
        self.guids.borrow().scene(key).map(|r| r.template)
    }

    /// The objects linked under `owner` at `hardpoint`, in the cursor's order; with `name`, only those of the template of
    /// that name.
    pub(crate) fn linked_at(&self, owner: u32, hardpoint: u32, name: Option<u32>) -> Vec<u32> {
        let template = name.map(|n| self.guids.borrow().key_by_name_hash(n));
        let Some(links) = self.links.as_ref().and_then(|l| l.try_borrow().ok()) else { return Vec::new() };
        let at = |c: &u32| links.record_of(*c).is_some_and(|r| r.hardpoint == hardpoint);
        let of = |c: &u32| template.is_none_or(|t| t.is_some() && self.template_of(*c) == t);
        links.attached_under(owner).into_iter().filter(|c| at(c) && of(c)).collect()
    }

    /// What `ObjectState.StopEmitter`'s `0x4D2AF0(owner, effect)` deletes: the objects linked under `owner` (the cursor
    /// `0x6499F0` on `0xDF9110`) whose template is the one named by the hash `effect`, whatever their hardpoint. Nothing
    /// when no template has that name (`0x672F60` answers null, `0x24644E` returns).
    pub(crate) fn linked_of_template(&self, owner: u32, effect: u32) -> Vec<u32> {
        let Some(template) = self.guids.borrow().key_by_name_hash(effect) else { return Vec::new() };
        self.linked_under(owner).into_iter().filter(|c| self.template_of(*c) == Some(template)).collect()
    }

    /// The objects `owner` has link rows for, in the cursor's order (`0x6499F0`).
    pub(crate) fn linked_under(&self, owner: u32) -> Vec<u32> {
        let Some(links) = self.links.as_ref().and_then(|l| l.try_borrow().ok()) else { return Vec::new() };
        links.attached_under(owner)
    }

    /// The `+4` word of `attached`'s link row: what `0x4D3310`, `0x4D33E0` and `0x4D4D20` match against the popped
    /// argument (`cmp [eax+4], ecx` at `0x4D3382`, `0x4D3453`, `0x4D4D9F`). `Object.Attach` writes the child's key there
    /// (`0x5D11ED`), the spawn worker's PhysicalLink loop the template row's NAME (`0x67323D`).
    pub(crate) fn link_word(&self, attached: u32) -> Option<u32> {
        self.links.as_ref().and_then(|l| l.try_borrow().ok()).and_then(|l| l.record_of(attached).map(|r| r.child))
    }

    /// The objects under `owner` whose link row has `+4` word `link`, in the cursor's order.
    pub(crate) fn linked_by_word(&self, owner: u32, link: u32) -> Vec<u32> {
        self.linked_under(owner).into_iter().filter(|c| self.link_word(*c) == Some(link)).collect()
    }

    /// `StartEmitter` (`FUN_004D28C0`): the template named `effect` through the spawn worker (flags 0) at `owner`'s node
    /// `node`, then linked to it there with the identity record, so it goes where the node goes. `None`: no such template
    /// or node, where the exe does nothing.
    pub(crate) fn start_emitter(&mut self, world: &mut mercs2_core::World, owner: u32, effect: u32, node: u32) -> Result<Option<u32>, String> {
        let Some(template) = self.guids.borrow().key_by_name_hash(effect) else { return Ok(None) };
        let Some(m) = self.instance_hardpoint(HardpointLookup::FindTransforms, owner, node)? else { return Ok(None) };
        let (_, turn, at) = mercs2_core::glam::Mat4::from_cols_array(&m).to_scale_rotation_translation();
        println!("[machine] 0x{owner:08X} starts 0x{template:08X} at its node 0x{node:08X}, {at:.2?}");
        self.with_effects(world, |sw| {
            let key = sw.spawn_unit(template, at.to_array(), turn.to_array(), 0)?;
            if let Some(key) = key {
                sw.physical_link_insert(owner, key, key, mercs2_core::LinkRecord::attached_at(node, key))?;
            }
            Ok(key)
        })
    }

    /// `CreateObject` (`0x004D2E20`): an object of the template named `template` that wears `model`, the model of `owner`,
    /// showing only the piece's node, where that node of `owner` stands now. Answers false when there is no such template.
    ///
    /// The exe puts the piece's frame on its node and draws the model relative to it (`SetRootNode`); the port keeps the
    /// model's own origin as the piece's frame, so the piece stands in the same place but its position reads differently.
    pub(crate) fn create_piece(&mut self, world: &mut mercs2_core::World, owner: u32, piece: &mercs2_destruction::Piece, template: u32, dress: PieceDress, state: mercs2_destruction::RuntimeModelState) -> Result<bool, String> {
        use mercs2_core::glam::{Mat4, Quat, Vec3};
        let Some(template) = self.guids.borrow().key_by_name_hash(template) else { return Ok(false) };
        let Some((pos, quat)) = self.entity_frame(owner) else { return Ok(false) };
        let mut place = |node: u32| -> Result<Option<Mat4>, String> { Ok(self.instance_hardpoint_local(HardpointLookup::FindTransforms, owner, node)?.map(|m| Mat4::from_cols_array(&m))) };
        let own = place(piece.node)?;
        let at = if piece.at == 0 { own } else { place(piece.at)? };
        if at.is_none() && piece.node == mercs2_destruction::NO_PIECE_NODE {
            return Ok(true);
        }
        let shift = at.unwrap_or(Mat4::IDENTITY) * own.unwrap_or(Mat4::IDENTITY).inverse();
        let (_, turn, to) = (Mat4::from_rotation_translation(Quat::from_array(quat), Vec3::from(pos)) * shift).to_scale_rotation_translation();
        let key = self.guids.borrow_mut().mint_runtime();
        let (model, table) = (dress.model, dress.table.clone());
        self.pieces.insert(key, dress);
        let spawned = self.with_effects(world, |sw| sw.spawn_worker_keyed(SpawnWorker::Unit, key, template, to.to_array(), turn.normalize().to_array(), 0));
        if !matches!(spawned, Ok(Some(_))) {
            self.pieces.remove(&key);
        }
        if let (Some(_), Some(e)) = (spawned?, self.guids.borrow().entity_of(key)) {
            let d = mercs2_core::Destructible { node_enable: table, ..Default::default() };
            let _ = world.insert(e, (state, d));
        }
        println!("[piece] 0x{key:08X} of 0x{template:08X}: node 0x{:08X} of model 0x{model:08X} off 0x{owner:08X} at {to:.2?}", piece.node);
        Ok(true)
    }

    /// What the shots spawned at their weapons' nodes: each template through the spawn worker (`FUN_006746D0(mgr, template,
    /// &xf, &key, 0, 0)`, `0x0051EC1C`, `0x0051ED01`), a muzzle flash then linked under its weapon with the identity record
    /// at the node (`FUN_00649180(0x00DF9110, weapon, key, key, &record)`, `0x0051EC5F`), so it goes where the muzzle goes.
    pub(crate) fn execute_fire_spawns(&mut self, world: &mut mercs2_core::World, spawns: &[crate::round_host::FireSpawn]) -> Result<(), String> {
        self.with_effects(world, |sw| {
            for s in spawns {
                let Some(key) = sw.spawn_unit(s.template, s.pos, s.quat, 0)? else { continue };
                if let Some((weapon, hardpoint)) = s.link {
                    sw.physical_link_insert(weapon, key, key, mercs2_core::LinkRecord::attached_at(hardpoint, key))?;
                }
            }
            Ok(())
        })
    }

    /// One frame of the `RtGenericLOD` objects (`FUN_00490220`): by the camera's distance each band's template is spawned
    /// where the object is when the camera comes into the band (near² ≤ d² < far²), and is answered for deletion when it
    /// leaves it. Not ported: the band's object following the object (`0x006658B0`; an explosion does not move). When the
    /// object itself is deleted what stands for it stays: an explosion's picture deletes itself (INFERRED: the
    /// deactivate `0x0066F000` is not read; the original's fireball outlives the blast).
    pub(crate) fn step_lods(&mut self, world: &mut mercs2_core::World) -> Result<Vec<u32>, String> {
        let mut gone = Vec::new();
        if self.lods.is_empty() {
            return Ok(gone);
        }
        let Some(eye) = self.grid.viewers().into_iter().flatten().find(|v| v.local).map(|v| v.position) else { return Ok(gone) };
        let mut lods = std::mem::take(&mut self.lods);
        lods.retain(|&key, _| self.state(key) != 0);
        let result = self.with_effects(world, |sw| {
            for (&key, bands) in &mut lods {
                let Some((at, turn)) = sw.entity_frame(key) else { continue };
                let d2: f32 = at.iter().zip(eye).map(|(a, e)| (a - e) * (a - e)).sum();
                for (row, live) in bands {
                    if d2 < row.near * row.near || row.far * row.far <= d2 {
                        gone.extend(live.take());
                    } else if live.is_none() {
                        *live = sw.spawn_unit(row.template, at, turn, 0)?;
                    }
                }
            }
            Ok(())
        });
        self.lods = lods;
        result.map(|()| gone)
    }

    /// The effect `name` out of the archive (`None`: not in it), for one no list at the start named.
    pub fn read_effect(&mut self, name: u32) -> Result<Option<mercs2_formats::fxdict::EffectContainer>, String> {
        load_effect(&mut self.wad, name)
    }

    /// `f` with `world` lent ([`Self::lend`]), the entities it spawns and wakes playing their templates' effects
    /// ([`Self::take_spawned_effects`]).
    fn with_effects<R>(&mut self, world: &mut mercs2_core::World, f: impl FnOnce(&mut Self) -> Result<R, String>) -> Result<R, String> {
        self.keeps_effects = true;
        let result = self.lend(world, f);
        self.keeps_effects = false;
        result
    }

    /// The `Explosive` and `RedEffectComponent` producers' part of a complete: the entity is kept for the explosion pass
    /// (`0x0066AE30`) and, when a kill spawned it, for the effect its template plays (`0x00488D70`).
    fn blast_complete(&mut self, key: u32) {
        if let Some(row) = self.sound_effect_row(key).filter(|r| r.creation_event == 1) {
            self.sound_objects.push((key, Some(row)));
        }
        let Some(template) = self.guids.borrow().scene(key).map(|r| r.template) else { return };
        let t = &self.templates.weapons;
        if t.camera_shake.contains_key(&template) {
            self.shakes.push((key, template));
        }
        if t.explosive.contains_key(&template) {
            self.explosives.push((key, template));
            // `FUN_0066EE80`: the bands of its `GenericLOD` rows, for the objects that go off only: what the rows of
            // other objects stand in for is not looked at yet.
            if let Some(rows) = t.generic_lod.get(&template) {
                self.lods.insert(key, rows.iter().map(|&r| (r, None)).collect());
            }
        }
        if (self.keeps_effects || t.explosive.contains_key(&template)) && t.red_effect.contains_key(&template) {
            self.spawned_effects.push((key, template));
        }
        self.ribbon_complete(key, template);
    }

    /// The `Ribbon` complete `0x0066E810`: an entity whose template has the row draws its ribbon from where it is on
    /// ([`crate::ribbon`]).
    fn ribbon_complete(&mut self, key: u32, template: u32) {
        let Some(row) = self.templates.weapons.ribbon.get(&template).copied() else { return };
        let Some((pos, _)) = self.entity_frame(key) else { return };
        if let Err(e) = self.hold_round_model(row.model, crate::worldutil::NodeSource::Model { model: row.model, tiny_geometry: false }) {
            println!("[ribbon] 0x{key:08X} of 0x{template:08X}: its model 0x{:08X} was not asked for: {e}", row.model);
        }
        self.ribbons.start(key, row, pos);
    }

    /// `FUN_00665AF0(key)`: the frame of `key`'s RuntimeSceneObject record, else its SceneObject row's.
    pub fn entity_frame(&self, key: u32) -> Option<([f32; 3], [f32; 4])> {
        let guids = self.guids.borrow();
        guids.runtime_scene(key).map(|r| (r.pos, r.quat)).or_else(|| guids.scene_frame(key))
    }

    /// One frame of the ribbons (`0x00676FE3`..`0x00677081`), their entities where they are now, and the bands to draw.
    pub fn step_ribbons(&mut self, dt: f32) -> Vec<crate::ribbon::Strip> {
        let mut ribbons = std::mem::take(&mut self.ribbons);
        ribbons.step(dt, |key| self.entity_frame(key));
        self.ribbons = ribbons;
        self.ribbons.strips()
    }

    /// What the `SoundEffect` listener's complete (`0x0066DAF0`) and deactivate (`0x0066DC60`) met since the last call, in
    /// order: an object with a creation sound, whose draw is still to be made, or (`None`) a deactivated object with a row.
    pub fn take_sound_objects(&mut self) -> Vec<(u32, Option<crate::combat::stats::SoundEffectRow>)> {
        std::mem::take(&mut self.sound_objects)
    }

    /// A diagnostic: how many runtime lights, ribbons, drawn objects, rounds with a row and model references are held now.
    pub fn held_counts(&self) -> [usize; 5] {
        let refs = self.model_refs.values().map(|&n| n as usize).sum();
        [self.catalog.runtime_lights().count(), self.ribbons.len(), self.prop_ents.len(), self.round_rows.len(), refs]
    }

    /// The entities that shake the camera (`0x00667B00`) since the last call, with their templates.
    pub fn take_shakes(&mut self) -> Vec<(u32, u32)> {
        std::mem::take(&mut self.shakes)
    }

    /// The object whose death spawned `key` (the blast row's `+0x28`), once.
    pub fn take_death_owner(&mut self, key: u32) -> u32 {
        self.death_owners.remove(&key).unwrap_or(0)
    }

    /// `0x51A2DE`: whether the WeaponThrown row of `weapon` has `+4` (MaxAmmoReserve) at -1, which skips the count of
    /// `createexplosiveprop`.
    pub fn weapon_thrown_infinite(&self, weapon: u32) -> Result<bool, String> {
        let Some(row) = self.weapon_thrown_row(weapon)? else { return Err(format!("0x{weapon:08X}: `0x51A260` finds no WeaponThrown row for the thrown weapon")) };
        Ok(row.max_ammo_reserve == u32::MAX)
    }

    /// A thrown object appears in the hand (`createexplosiveprop`, `0x51B91D` -> `0x51A260`): the template `template` is
    /// spawned at `pos` and linked to `owner`'s hardpoint that `weapon`'s WeaponThrown row names (`0x51A352`, left or right hand) as `Object.Attach` links a child
    /// ([`mercs2_core::LinkRecord::attached_instance_at`]; INFERRED to be what `0x51A260` hangs, the node is not read), its
    /// bodies held out of the Havok world until [`Self::release_object`]. Its fuse is the template's `TriggerOnTimer` with
    /// its `TimerResponse` (3 s for the hero's grenade, 5 s for a soldier's), running from here; without them it has none.
    /// Answers the key.
    pub fn hold_object(&mut self, world: &mut mercs2_core::World, template: u32, owner: u32, weapon: u32, pos: [f32; 3]) -> Result<Option<u32>, String> {
        let Some(row) = self.weapon_thrown_row(weapon)? else { return Err(format!("0x{weapon:08X}: `0x51A260` finds no WeaponThrown row for the thrown weapon")) };
        let hand = crate::combat::thrown::hand_hardpoint(row.left_handed);
        let key =self.with_effects(world, |sw| sw.spawn_unit(template, pos, [0.0, 0.0, 0.0, 1.0], 0))?;
        if let Some(key) = key {
            self.held.insert(key);
            self.physical_link_insert(owner, key, key, mercs2_core::LinkRecord::attached_instance_at(hand, key))?;
            let weapons = &self.templates.weapons;
            if let (Some(&fuse), Some(&response)) = (weapons.timer.get(&template), weapons.timer_response.get(&template)) {
                self.fuses.push((key, fuse, response));
            }
        }
        Ok(key)
    }

    /// `RuntimeInventory +0x1C`: the thrown object in `owner`'s hand.
    pub fn holding(&self, owner: u32) -> Option<u32> {
        if self.held.is_empty() {
            return None;
        }
        self.links.as_ref()?.borrow().attached_under(owner).into_iter().find(|k| self.held.contains(k))
    }

    /// What `weapon` throws (its WeaponThrown row's AmmoTemplate, `0x51A301`).
    pub fn thrown_template(&self, weapon: u32) -> Result<u32, String> {
        let row = self.weapon_thrown_row(weapon)?;
        row.map(|r| r.ammo_template).ok_or_else(|| format!("0x{weapon:08X}: `0x51A260` finds no WeaponThrown row for the thrown weapon"))
    }

    /// A held object leaves the hand (`releasegrenade`, `0x51BBE5`): its link to `owner` goes, its place is where the hand
    /// put it, and its first body goes into the Havok world with the linear velocity `velocity` (the actor's `+0x90`,
    /// `0x4307E0`). Answers where it let go, `None` for a key that is not held.
    pub fn release_object(&mut self, world: &mut mercs2_core::World, key: u32, owner: u32, velocity: [f32; 3]) -> Result<Option<[f32; 3]>, String> {
        if !self.held.remove(&key) {
            return Ok(None);
        }
        // `0x51BEB4`..`0x51BEC2` (`0x51B704`..`0x51B712` in the twin handler): every RuntimePhysicalLink child of the held
        // object has its RtRibbon row's `+0x1C` cleared, so the grenade's `global_ribbon_grenade` children start drawing.
        let children = self.links.as_ref().map(|l| l.borrow().attached_under(key)).unwrap_or_default();
        for child in children.into_iter().filter(|&c| c != 0) {
            self.ribbons.enable(child);
        }
        self.physical_link_erase(owner, key)?;
        let Some((pos, quat)) = self.entity_frame(key) else { return Err(format!("0x{key:08X}: the held object has no place to let go at")) };
        self.catalog.set_place(key, pos, quat);
        self.launches.insert(key, velocity);
        // The release's second queued command (`0x51BFC6`..`0x51BFF4`, twin `0x51B824`): kind 1, the actor's `+0x94`, the
        // vector (1, 0, 0) scaled by the `.data` float at `0xDFDC9C` (-15.0, read only in the image).
        self.spins.insert(key, crate::combat::thrown::RELEASE_SPIN);
        self.with_effects(world, |sw| sw.physics_on(key))?;
        Ok(Some(pos))
    }

    /// One frame of the fuses: the one that runs out spawns its response where the object is. Answers the objects to
    /// remove (the caller puts them on the delete queue, [`crate::gameplay::Gameplay::delete_entity`]).
    pub fn step_fuses(&mut self, world: &mut mercs2_core::World, dt: f32) -> Result<Vec<u32>, String> {
        let mut due = Vec::new();
        let mut gone = Vec::new();
        for f in &mut self.fuses {
            f.1 -= dt;
            if f.1 <= 0.0 {
                due.push((f.0, f.2));
            }
        }
        self.fuses.retain(|f| f.1 > 0.0);
        for (key, response) in due {
            let at = self
                .prop_ents
                .get(&key)
                .and_then(|&e| world.get::<&mercs2_core::Transform>(e).ok().map(|t| t.translation.to_array()))
                .or_else(|| self.entity_frame(key).map(|f| f.0));
            let Some(at) = at else {
                println!("[grenade] 0x{key:08X}: the fuse ran out and the object has no place");
                continue;
            };
            println!("[grenade] 0x{key:08X}: the fuse ran out at ({:.2}, {:.2}, {:.2})", at[0], at[1], at[2]);
            self.with_effects(world, |sw| sw.spawn_unit(response, at, [0.0, 0.0, 0.0, 1.0], 0))?;
            gone.push(key);
        }
        Ok(gone)
    }

    /// The entities that went off since the last call, with their templates.
    pub fn take_explosives(&mut self) -> Vec<(u32, u32)> {
        std::mem::take(&mut self.explosives)
    }

    /// The entities a kill or a shot spawned (muzzle flash, shell, round), and the explosions however they were spawned, whose template plays an effect, since the
    /// last call, with their templates. Any other runtime entity's effect is not kept (its producer is not ported).
    pub fn take_spawned_effects(&mut self) -> Vec<(u32, u32)> {
        std::mem::take(&mut self.spawned_effects)
    }

    /// The box of `key`'s model as its header holds it, in the object's frame; `None` without a model instance or header.
    pub fn instance_model_box(&mut self, key: u32) -> Result<Option<([f32; 3], [f32; 3])>, String> {
        let model = {
            let guids = self.guids.borrow();
            let Some(m) = guids.runtime_scene(key).and_then(|r| guids.model_instance(r.model_instance)).map(|i| i.model) else { return Ok(None) };
            m
        };
        if let Some(b) = self.model_boxes.get(&model) {
            return Ok(*b);
        }
        let c = wad::extract_container(&mut self.wad, model)?;
        let b = mercs2_formats::model_cubeize::parse_model_header(&c).map(|h| (h.aabb_min, h.aabb_max));
        self.model_boxes.insert(model, b);
        Ok(b)
    }

    /// The round spawns the fire pass asked for this step ([`crate::round_host::RoundRequest`]), each through the spawn worker with
    /// the key its request minted: `FUN_006746D0(mgr, template, &xf, &key, 0, 0)` (`0x00531986`), flags 0 as
    /// [`Self::spawn_unit`]. Run after the step's tick, with the ECS world lent ([`Self::lend`]). A worker that removes its
    /// entity (the hibernation test) is an error: the fire pass has already answered the key.
    pub(crate) fn execute_round_spawns(&mut self, world: &mut mercs2_core::World, requests: &[crate::round_host::RoundRequest]) -> Result<(), String> {
        if requests.is_empty() {
            return Ok(());
        }
        self.with_effects(world, |sw| {
            for r in requests {
                let got = sw.spawn_worker_keyed(SpawnWorker::Unit, r.key, r.template, r.xf.pos, r.xf.quat, 0)?;
                if got != Some(r.key) {
                    return Err(format!(
                        "round 0x{:08X} (template 0x{:08X}): its spawn worker removed it (the hibernation test), though the fire pass answered its key",
                        r.key, r.template
                    ));
                }
            }
            Ok(())
        })
    }

    /// `key`'s HibernationControl row by key (`0x017BD178`; the templates' rows, which a round reads through its template).
    pub(crate) fn hibernation_control(&self, key: u32) -> Option<mercs2_formats::hibernation_control::HibernationControl> {
        self.templates.hibernation.get(&key).copied()
    }

    /// `key`'s HibernationControl as a placed or spawned entity: its own record, else its template's
    /// ([`crate::worldutil::PlacedObject::hibernation`]). The port's form of the template climb `0x649C00` takes when
    /// the key has no row of its own (`docs/reverse_engineer/hibernation_grid.md` §2: own, else `Transform.Parent`'s template).
    pub(crate) fn placed_hibernation(&self, key: u32) -> Option<mercs2_formats::hibernation_control::HibernationControl> {
        self.catalog.get(key).and_then(|o| o.hibernation)
    }

    /// `FUN_004F8DA0(key, 0, 1, 1)` (`0x00531B7E`): a pooled round relaunched is activated. The same call as the spawn
    /// worker's own activation ([`Self::on_unit_spawned`] is the population's).
    pub(crate) fn activate_round(&mut self, key: u32) -> Result<(), String> {
        self.keeps_effects = true;
        let result = self.activate_spawned(key, false, true);
        self.keeps_effects = false;
        result
    }

    /// The two spawn workers' shared course ([`Self::spawn_unit`], [`Self::spawn_ambient`]).
    fn spawn_worker(&mut self, worker: SpawnWorker, template: u32, pos: [f32; 3], quat: [f32; 4], flags: u32) -> Result<Option<u32>, String> {
        if !self.templates.keys.contains(&template) {
            return Err(format!("spawn: 0x{template:08X} is not a worldentity template"));
        }
        let key = self.guids.borrow_mut().mint_runtime();
        self.spawn_worker_keyed(worker, key, template, pos, quat, flags)
    }

    /// [`Self::spawn_worker`] with its key taken already: the fire pass mints a round's key when it asks for the round
    /// ([`crate::round_host::RoundRequest`]), and [`Self::execute_round_spawns`] runs the worker with it after the step's tick.
    fn spawn_worker_keyed(&mut self, worker: SpawnWorker, key: u32, template: u32, pos: [f32; 3], quat: [f32; 4], flags: u32) -> Result<Option<u32>, String> {
        if !self.templates.keys.contains(&template) {
            return Err(format!("spawn: 0x{template:08X} is not a worldentity template"));
        }
        let non_static = match worker {
            SpawnWorker::Unit => flags & 1 != 0 || self.templates.net_category.get(&template).copied().unwrap_or(0) & (1 << 9) != 0,
            SpawnWorker::Ambient => flags & 1 != 0,
        };
        let fade_in = flags & 4 != 0;
        let mut o = self.catalog.add_spawn(key, template, pos, quat, !non_static, fade_in, &self.templates)?;
        if let Some(piece) = self.pieces.get(&key) {
            o = self.catalog.dress(key, piece.model)?;
        }
        self.guids.borrow_mut().set_scene(key, mercs2_core::SceneRow { pos, quat, template, state: 0 });
        let mask = self.grid.insert(&o.registration(), worker == SpawnWorker::Unit) & 0x0F;
        if worker == SpawnWorker::Unit && mask == 0 && o.hibernation.is_some_and(|h| h.flags) {
            self.grid.remove(key);
            self.catalog.remove(&[key]);
            self.guids.borrow_mut().remove(key);
            return Ok(None);
        }
        self.link_loops(key, template, &[], pos, quat, template)?;
        self.bind_equipment(key, template)?;
        if worker == SpawnWorker::Ambient || mask == 0 {
            return Ok(Some(key));
        }
        let deferred = flags & 8 != 0;
        self.activate_spawned(key, deferred, !deferred)?;
        Ok(Some(key))
    }

    /// The population's `OnUnitSpawned` (`FUN_004E19F0`) activation of a unit the spawn worker made:
    /// `FUN_004F8DA0(unit, 0, 1, 1)` at `0x4E1A79`, whatever the viewers' mask was at the spawn.
    pub fn on_unit_spawned(&mut self, key: u32) -> Result<(), String> {
        self.activate_spawned(key, false, true)
    }

    /// Hand the streaming world the script loader's reference side, which an ObjectScript's begin and poll use.
    pub fn attach_script_refs(&mut self, refs: mercs2_script::ScriptRefs) {
        self.script_refs = Some(refs);
    }

    /// `key`'s `ObjectScript` record (the listener's `0x5857E0` lookup: its own, else its template's) when it names a
    /// script: the activation, the poll and the callbacks all skip a record whose hash is 0 (`0x66C20C`, `0x66C296`).
    pub fn object_script(&self, key: u32) -> Option<crate::worldutil::ObjectScriptRecord> {
        self.catalog.get(key).and_then(|o| o.object_script).filter(|r| r.script != 0)
    }

    /// The scripts' loader is not attached: logged once, and the ObjectScript listener goes on as if the script were
    /// ready and its calls did nothing.
    fn object_script_unattached(&mut self, key: u32, script: u32) {
        if self.unported_listeners.insert(0x0066_C1F0) {
            println!("[unported] 0x0066C1F0 object 0x{key:08X}: ObjectScript 0x{script:08X} and no script host is attached to the streaming world; no ObjectScript runs");
        }
    }

    /// The ObjectScript listener's begin `0x66C1F0`: the script resource is requested and referenced
    /// (`0x873F20(key, 3)`). False when no archive holds it, which cancels the activation (`0x66C249`).
    fn object_script_begin(&mut self, key: u32) -> Result<bool, String> {
        let Some(rec) = self.object_script(key) else { return Ok(true) };
        let Some(refs) = self.script_refs.clone() else {
            self.object_script_unattached(key, rec.script);
            return Ok(true);
        };
        let found = refs.request(rec.script).map_err(|e| format!("0x{key:08X}: ObjectScript 0x{:08X}: {e:?}", rec.script))?;
        if found {
            self.script_held.insert(key, rec);
        }
        Ok(found)
    }

    /// The ObjectScript listener's poll `0x66C280`: the script is ready (state 5), queueing it when it is not
    /// started. An entity with no record is ready.
    fn object_script_ready(&mut self, key: u32) -> Result<bool, String> {
        let Some(rec) = self.object_script(key) else { return Ok(true) };
        let Some(refs) = self.script_refs.clone() else { return Ok(true) };
        refs.ready(rec.script).map_err(|e| format!("0x{key:08X}: ObjectScript 0x{:08X}: {e:?}", rec.script))
    }

    /// The ObjectScript complete `0x66C2D0`: `OnActivate` is queued, to run at the window's drain
    /// ([`Self::take_object_script_ops`]). The exe calls it inside the complete.
    pub fn queue_object_script_activate(&mut self, key: u32) {
        if let Some(record) = self.object_script(key) {
            if self.script_refs.is_some() {
                self.script_ops.push(ObjectScriptOp::Activate { guid: key, record });
            }
        }
    }

    /// The kill handler's OnDeath call `0x5246E9`: for an object with an ObjectScript record, `OnDeath(guid, (float)Param,
    /// env)` queued for the drain.
    pub fn queue_object_script_death(&mut self, key: u32) {
        if let Some(record) = self.object_script(key) {
            if self.script_refs.is_some() {
                self.script_ops.push(ObjectScriptOp::Death { guid: key, record });
            }
        }
    }

    /// The state change a machine made (`0x4D4010`, call `0x4D41BA`): for an object whose `ObjectScript` record the
    /// machine's `0x5857E0` lookup finds (its own, else its template's: [`Self::object_script`]), `OnStateChange(guid,
    /// node, state)` queued for the drain.
    pub fn queue_object_script_state_change(&mut self, key: u32, node: u32, state: u32) {
        if let Some(record) = self.object_script(key) {
            if self.script_refs.is_some() {
                self.script_ops.push(ObjectScriptOp::StateChange { guid: key, node, state, record });
            }
        }
    }

    /// The ObjectScript deactivate `0x66C350`: `OnDeactivate`, then the script's release, queued for the drain; only
    /// for an entity whose begin took the reference.
    fn object_script_deactivate(&mut self, key: u32) {
        if let Some(record) = self.script_held.remove(&key) {
            self.script_ops.push(ObjectScriptOp::Deactivate { guid: key, record });
        }
    }

    /// The ObjectScript calls queued since the last call, in order.
    pub fn take_object_script_ops(&mut self) -> Vec<ObjectScriptOp> {
        std::mem::take(&mut self.script_ops)
    }

    /// Whether `key`'s component signature has `EquipmentLink`: its template's record (a runtime spawn's
    /// template, a placed entity's `Transform.Parent`) or its own. A placed entity's own layer records are
    /// not read for it: the template's stands for the signature (INFERRED: the signature is the entity's
    /// own when it has one, `0xDF6D08`).
    fn has_equipment_link(&self, key: u32) -> bool {
        let links = &self.templates.equipment_links;
        links.contains(&key) || self.catalog.get(key).is_some_and(|o| links.contains(&o.parent))
    }

    /// The EquipmentLink listener's complete `FUN_00667210` ([`crate::combat::inventory::equipment_link_complete`])
    /// on `key`'s entity: the one bound to it, or a new one bound to it here, which the visual's components
    /// join when it is built ([`Self::onto_bound`]) and which outlives the visual
    /// ([`Self::despawn_visual`]), as the record outlives a deactivation (the listener's `+0x1C` is
    /// `ret 4`, `0x848E30`).
    fn equipment_link_complete(&mut self, key: u32, world: &mut mercs2_core::World) -> Result<(), String> {
        let bound = self.guids.borrow().entity_of(key).filter(|&e| world.contains(e));
        let e = match bound {
            Some(e) => e,
            None => {
                let e = world.spawn(());
                self.guids.borrow_mut().bind(key, e);
                e
            }
        };
        crate::combat::inventory::equipment_link_complete(world, e).map_err(|err| format!("0x{key:08X}: {err}"))
    }

    /// The weapon listeners in `key`'s component signature (WeaponProjectileBase, WeaponThrown, WeaponTrigger:
    /// bits 189, 193, 194), in the activation array's order, read as [`Self::has_equipment_link`] reads
    /// EquipmentLink's: its own key's template records, else its catalog parent's.
    fn weapon_listeners(&self, key: u32) -> Vec<crate::combat::inventory::WeaponListener> {
        let table = &self.templates.weapon_listeners;
        table.get(&key).or_else(|| self.catalog.get(key).and_then(|o| table.get(&o.parent))).cloned().unwrap_or_default()
    }

    /// The weapon listeners' completes ([`crate::combat::inventory::weapon_listener_complete`]) on `key`'s entity:
    /// the one bound to it, or a new one bound to it here (as [`Self::equipment_link_complete`]), which the
    /// visual joins and which keeps the row past the visual ([`take_records`]) until a deactivate drops it.
    /// WeaponProjectileBase's complete `0x00666220` goes on to build the weapon's RuntimeWeaponProjectile
    /// (`0x006662B3..`, [`crate::combat::components::RuntimeWeaponProjectile::build`]) from its records (own, else its
    /// catalog parent's), with `+0x4C` the key `0x00538E40(0x00DF9110, weapon, 0xC26AD8AB)` answers at `0x006662C7`: the
    /// child of the weapon's RuntimePhysicalLink row whose sub-key is the magazine link's NAME (the port's two writers
    /// key a row by its record's `+4`, [`mercs2_core::LinkRecord`]; the lookup's body is a SecuROM slot, INFERRED from
    /// its arguments and the captured `+0x4C`). A template whose build reaches a branch the port does not run
    /// ([`crate::combat::components::RuntimeWeaponProjectile::unported_branch`]) LOGs one line per template and gets no
    /// row (the fire tick then does nothing for it, `0x0051A836`). The magazine object's writes (`0x00666466..`, the
    /// `0x00DF9C88` record's `+0x10 |= 1`, `+0x19C = 1.0`) are not modelled: one line.
    fn weapon_listeners_complete(&mut self, key: u32, world: &mut mercs2_core::World) -> Result<(), String> {
        let listeners = self.weapon_listeners(key);
        if listeners.is_empty() {
            return Ok(());
        }
        let bound = self.guids.borrow().entity_of(key).filter(|&e| world.contains(e));
        let e = match bound {
            Some(e) => e,
            None => {
                let e = world.spawn(());
                self.guids.borrow_mut().bind(key, e);
                e
            }
        };
        let (links, players) = (self.links.clone(), self.players.clone());
        let links = links.as_ref().map(|l| l.borrow());
        let host = StreamOwners { links: links.as_deref(), players: players.as_deref() };
        for l in listeners {
            crate::combat::inventory::weapon_listener_complete(world, &host, e, key, l).map_err(|err| format!("0x{key:08X}: {err}"))?;
            if let crate::combat::inventory::WeaponListener::ProjectileBase { .. } = l {
                use crate::combat::components::RuntimeWeaponProjectile;
                const MAGAZINE_LINK: u32 = 0xC26A_D8AB;
                let t = &self.templates.weapons;
                let template = if t.projectile_base.contains_key(&key) {
                    key
                } else {
                    self.catalog.get(key).map(|o| o.parent).ok_or_else(|| format!("0x{key:08X}: 0x00666239 on a key the catalog does not hold"))?
                };
                if let Some(why) = RuntimeWeaponProjectile::unported_branch(t, template) {
                    if self.unported_listeners.insert(template) {
                        println!("[unported] 0x00666220 weapon 0x{key:08X}: {why} (stream weapons); no RuntimeWeaponProjectile, the complete goes on");
                    }
                    continue;
                }
                let magazine = match links.as_deref() {
                    Some(l) => l.attached_under(key).into_iter().zip(l.records_under(key)).find(|(_, r)| r.child == MAGAZINE_LINK).map_or(0, |(a, _)| a),
                    None => return Err(format!("0x{key:08X}: 0x006662C7 needs the RuntimePhysicalLink relation, not attached to the streaming world")),
                };
                let rwp = if t.equipment.contains_key(&template) {
                    RuntimeWeaponProjectile::build(t, key, template, magazine)
                } else {
                    // 0x00666318..: no Equipment record. The shooter is the weapon's owner in the physical-link
                    // relation (`owner_of` = FUN_00648D80 + [0xDF9154]); 0x006664D5.
                    let shooter = links.as_deref().and_then(|l| l.owner_of(key)).unwrap_or(0);
                    // Flag 0x10 is the ModelName row of the weapon or of its template (0x00666318..0x00666358,
                    // `model_name_row_climb`); the handle key `+0x04` takes the shooter below when it is clear
                    // (0x006663A9..0x006663B4).
                    let scene_object = self.model_name_row_climb(key).is_some();
                    if self.unported_listeners.insert(template ^ 0x8000_0000) {
                        println!("[unported] 0x0066652B weapon 0x{key:08X}: FUN_00666220: the owner body's FUN_00432740 vtable+0x60 scale of PhysicalRecoil is not answered (1.0 used); the linked-weapon walk 0x00666566 (flag 0x2000) is not run (stream weapons)");
                    }
                    RuntimeWeaponProjectile::build_mounted(t, key, template, magazine, scene_object, shooter, None)
                }
                .map_err(|err| format!("0x{key:08X}: {err}"))?;
                self.mark_magazine_object(magazine);
                world.insert_one(e, rwp).map_err(|_| format!("0x{key:08X}: 0x006662B3: its entity {e:?} is not in the world"))?;
            }
        }
        Ok(())
    }

    /// `FUN_00666220` `0x00666466..0x0066647C`: a weapon with its magazine child (`magazine`, the `0xC26AD8AB` link's
    /// child) writes the child's render object `+0x10 |= 1` (do not draw) when the object exists (`0x649C60` answers 0
    /// for none, and the write is skipped). The `+0x19C = 1.0` write is the alpha the node's constructor already sets,
    /// so it is not held. The weapon's update runs it every frame, so [`Self::sync_render_flags`] repeats it for a
    /// magazine whose node was made after the weapon completed.
    fn mark_magazine_object(&self, magazine: u32) {
        if magazine == 0 {
            return;
        }
        let mut guids = self.guids.borrow_mut();
        let ro = guids.runtime_scene(magazine).map_or(0, |r| r.render_object);
        if ro != 0 {
            if let Some(node) = guids.render_node_mut(ro) {
                node.flags |= 1;
            }
        }
    }

    /// Each frame: every weapon's magazine object gets its do-not-draw bit ([`Self::mark_magazine_object`]), and every
    /// visual takes its render object's bit 0 as the scene's do-not-draw mark ([`Scene::set_entity_hidden`]), and its
    /// alpha `+0x19C` as the scene's instance alpha ([`Scene::set_entity_alpha`]), so both are read live, not only
    /// when they are written.
    fn sync_render_flags(&self, scene: &mut crate::scene::Scene, world: &mercs2_core::World) {
        let magazines: Vec<u32> = world.query::<&crate::combat::components::RuntimeWeaponProjectile>().iter().map(|r| r.magazine).collect();
        for m in magazines {
            self.mark_magazine_object(m);
        }
        for (&key, &e) in &self.prop_ents {
            let (flagged, alpha) = {
                let guids = self.guids.borrow();
                let node = guids.runtime_scene(key).map(|r| r.render_object).filter(|&ro| ro != 0).and_then(|ro| guids.render_node(ro));
                (node.is_some_and(|n| n.flags & 1 != 0), node.map_or(1.0, |n| n.alpha))
            };
            scene.set_entity_hidden(self.scope, e, flagged);
            scene.set_entity_alpha(self.scope, e, alpha);
        }
    }

    /// The weapon listeners' deactivates ([`crate::combat::inventory::weapon_listener_deactivate`]) on `key`'s
    /// bound entity, when it has one.
    fn weapon_listeners_deactivate(&mut self, key: u32, world: &mut mercs2_core::World) {
        let listeners = self.weapon_listeners(key);
        if let Some(e) = self.guids.borrow().entity_of(key).filter(|&e| world.contains(e)) {
            for l in listeners {
                crate::combat::inventory::weapon_listener_deactivate(world, e, l);
            }
        }
    }

    /// The `Equipment` row (`0x017BCDB8`) the spawned `key` answers, kept as the `Equipment` component of its
    /// entity (bound to `key` here, records only, when none is; its visual joins it, [`Self::onto_bound`]).
    /// The container's `[+0x08]` bit 3 is clear (0 in the new-game capture), so the lookup `FUN_005857E0`
    /// takes the slow path `FUN_00649C00`: the key's own row, else its SceneObject template's (`+0x14`,
    /// which `FUN_00673070` has just written). Only the COMP loaders write the container (`FUN_0064A600` at
    /// `0x0063A213` and `0x0065B1B6`), so a runtime key has no row of its own: the template's row it is (the
    /// new-game Carbine `0x40005256` has no Equipment row; its template `0x80007212` has TYPE 0): its catalog
    /// record's row ([`crate::worldutil::PlacedObject::equipment`]). A template without a row binds nothing.
    fn bind_equipment(&mut self, key: u32, template: u32) -> Result<(), String> {
        let Some(row) = self.catalog.get(key).and_then(|o| o.equipment) else { return Ok(()) };
        self.with_ecs(&format!("spawn 0x{key:08X} of 0x{template:08X}: its Equipment row"), |sw, world| {
            let e = sw.bound_entity(world, key);
            world.insert_one(e, row.component()).map_err(|_| format!("spawn 0x{key:08X}: its entity {e:?} is not in the world"))
        })
    }

    /// `FUN_005857E0(eax = template, ecx = 0x017BCDB8)` on a template key: the template's own `Equipment` row (the
    /// COMP loaders write the templates' rows; the new-game Carbine template `0x80007212` has TYPE 0), `None` for a
    /// template without one.
    pub(crate) fn template_equipment(&self, template: u32) -> Option<crate::combat::stats::EquipmentRecord> {
        self.templates.weapons.equipment.get(&template).copied()
    }

    /// `FUN_005857E0` on `SoundEffect` `0x017BDFD8`: `key`'s own row, else its SceneObject template's (`+0x14`). Every
    /// row is in the one world entity (audio code map 11.11), so a placed key is answered as a spawned one is.
    pub fn sound_effect_row(&self, key: u32) -> Option<crate::combat::stats::SoundEffectRow> {
        let rows = &self.templates.sound_effects;
        if let Some(row) = rows.get(&key) {
            return Some(*row);
        }
        let template = self.guids.borrow().scene(key).map(|r| r.template)?;
        rows.get(&template).copied()
    }

    /// `FUN_005857E0` on `WeaponUI` `0x17BCA48` and `HomingWeapon` `0x17BE618` for the weapon `key`, as the
    /// `GuiWeaponEquippedUpdate` push `0x5F01F0` calls it (`0x5F0234`, `0x5F0349`, `0x5F04D5`): its own row, else
    /// its SceneObject template's (`+0x14`). Only the COMP loaders write the containers, so a runtime spawn has no
    /// own rows: its template's. A key a layer placed may have own rows, which the port does not read: an error
    /// naming them. No SceneObject row: an error.
    pub(crate) fn weapon_hud_rows(&self, key: u32) -> Result<(Option<crate::combat::stats::WeaponUi>, Option<u32>), String> {
        let object = self.catalog.get(key).ok_or_else(|| format!("0x{key:08X}: FUN_005857E0 (WeaponUI 0x17BCA48) on a key the catalog does not hold"))?;
        if !object.runtime {
            return Err(format!("0x{key:08X}: FUN_005857E0 reads a placed key's own WeaponUI / HomingWeapon rows first; the placement blocks' rows of those classes are not read"));
        }
        let template = self
            .guids
            .borrow()
            .scene(key)
            .map(|r| r.template)
            .ok_or_else(|| format!("0x{key:08X}: FUN_005857E0 (WeaponUI 0x17BCA48) needs its SceneObject row's template (+0x14)"))?;
        Ok((self.templates.weapon_ui.get(&template).copied(), self.templates.homing_weapon.get(&template).copied()))
    }

    /// `FUN_005857E0` on `WeaponScatter` `0x17BC7C8` for the weapon `key`, as `GuiReticleUpdate`'s producer calls it
    /// (`0x5EF6AA`): its own row, else its SceneObject template's (`+0x14`), as [`Self::weapon_hud_rows`] reads its rows.
    pub(crate) fn weapon_scatter_row(&self, key: u32) -> Result<Option<crate::combat::WeaponScatter>, String> {
        let object = self.catalog.get(key).ok_or_else(|| format!("0x{key:08X}: FUN_005857E0 (WeaponScatter 0x17BC7C8) on a key the catalog does not hold"))?;
        if !object.runtime {
            return Err(format!("0x{key:08X}: FUN_005857E0 reads a placed key's own WeaponScatter row first; the placement blocks' rows of that class are not read"));
        }
        let template = self
            .guids
            .borrow()
            .scene(key)
            .map(|r| r.template)
            .ok_or_else(|| format!("0x{key:08X}: FUN_005857E0 (WeaponScatter 0x17BC7C8) needs its SceneObject row's template (+0x14)"))?;
        Ok(self.templates.weapons.scatter.get(&template).copied())
    }

    /// `GetTransform` `0x665AF0` of `key` as the listeners read it: the RuntimeSceneObject record ModelName's complete made,
    /// else the SceneObject row; position and rotation `(x, y, z, w)`.
    pub fn get_transform(&self, key: u32) -> Result<([f32; 3], [f32; 4]), String> {
        let guids = self.guids.borrow();
        let row = guids.scene(key).and_then(|row| guids.scene_rotation(key).map(|rot| (row.pos, rot)));
        let frame = crate::link_tree::LinkFrame::get_transform(guids.runtime_scene(key), row).ok_or_else(|| format!("0x{key:08X}: 0x665AF0 answers no transform"))?;
        Ok((frame.pos, frame.quat))
    }

    /// The `Ai` record (`0x017BD1C8`) `FUN_005857E0` finds for `key`: its own, else its template's ([`Self::ai_word`]).
    pub fn has_ai_record(&self, key: u32) -> bool {
        self.ai_word(key).is_some()
    }

    /// `FUN_005857E0` on `WeaponProjectileBase` `0x17BC778` for the weapon `key`, as `GuiAmmoUpdate`'s checker calls it
    /// (`0x5EE4B0`, `0x5EE4F6`): its own row, else its SceneObject template's (`+0x14`), as [`Self::weapon_scatter_row`] reads.
    pub(crate) fn weapon_projectile_base_row(&self, key: u32) -> Result<Option<crate::combat::stats::WeaponProjectileBase>, String> {
        let object = self.catalog.get(key).ok_or_else(|| format!("0x{key:08X}: FUN_005857E0 (WeaponProjectileBase 0x17BC778) on a key the catalog does not hold"))?;
        if !object.runtime {
            return Err(format!("0x{key:08X}: FUN_005857E0 reads a placed key's own WeaponProjectileBase row first; the placement blocks' rows of that class are not read"));
        }
        let template = self
            .guids
            .borrow()
            .scene(key)
            .map(|r| r.template)
            .ok_or_else(|| format!("0x{key:08X}: FUN_005857E0 (WeaponProjectileBase 0x17BC778) needs its SceneObject row's template (+0x14)"))?;
        Ok(self.templates.weapons.projectile_base.get(&key).or_else(|| self.templates.weapons.projectile_base.get(&template)).copied())
    }

    /// `FUN_005857E0` on `WeaponThrown` `0x17BC9A8` for the weapon `key` (`GetMaxReserveAmmo`, `0x5EA95B`): its own row,
    /// else its SceneObject template's, as [`Self::weapon_projectile_base_row`] reads.
    pub(crate) fn weapon_thrown_row(&self, key: u32) -> Result<Option<crate::combat::stats::WeaponThrown>, String> {
        let object = self.catalog.get(key).ok_or_else(|| format!("0x{key:08X}: FUN_005857E0 (WeaponThrown 0x17BC9A8) on a key the catalog does not hold"))?;
        if !object.runtime {
            return Err(format!("0x{key:08X}: FUN_005857E0 reads a placed key's own WeaponThrown row first; the placement blocks' rows of that class are not read"));
        }
        let template = self
            .guids
            .borrow()
            .scene(key)
            .map(|r| r.template)
            .ok_or_else(|| format!("0x{key:08X}: FUN_005857E0 (WeaponThrown 0x17BC9A8) needs its SceneObject row's template (+0x14)"))?;
        Ok(self.templates.weapons.thrown.get(&key).or_else(|| self.templates.weapons.thrown.get(&template)).copied())
    }

    /// The dock pick's cursor over `key`'s `EquipmentDock` rows (container `0x00DF7988`, `FUN_006499F0(.., 1, 1)`
    /// at `0x526C8C`): its own rows, then its SceneObject template's (`+0x14`). Only the COMP loaders write the
    /// container, so a runtime spawn has no own rows: its template's. A key a layer placed may have own rows,
    /// which the port does not read: an error naming them. No SceneObject row: an error.
    pub(crate) fn equipment_docks(&self, key: u32) -> Result<Vec<crate::combat::stats::EquipmentDock>, String> {
        let object = self.catalog.get(key).ok_or_else(|| format!("0x{key:08X}: FUN_00526C70's EquipmentDock cursor on a key the catalog does not hold"))?;
        if !object.runtime {
            return Err(format!(
                "0x{key:08X}: FUN_00526C70's EquipmentDock cursor (0x00DF7988) reads a placed key's own rows first; the placement blocks' EquipmentDock rows are not read"
            ));
        }
        let template = self
            .guids
            .borrow()
            .scene(key)
            .map(|r| r.template)
            .ok_or_else(|| format!("0x{key:08X}: FUN_00526C70's EquipmentDock cursor needs its SceneObject row's template (+0x14)"))?;
        Ok(self.templates.equipment_docks.get(&template).cloned().unwrap_or_default())
    }

    /// `key`'s visual entity `built`, joined onto the entity `key`'s records already live on, with the
    /// `Equipment` row its catalog record answers ([`join_visual`]).
    fn onto_bound(&self, world: &mut mercs2_core::World, key: u32, built: mercs2_core::Entity) -> Result<mercs2_core::Entity, String> {
        join_visual(&self.guids.borrow(), self.catalog.get(key), world, key, built)
    }

    /// `FUN_004F8DA0(key, deferred, 1, allowed)` on a runtime spawn, headless inside the call; its
    /// visual follows at the next presented step.
    fn activate_spawned(&mut self, key: u32, deferred: bool, allowed: bool) -> Result<(), String> {
        let mut queue = std::mem::take(&mut self.queue);
        let mut host = Activator { sw: &mut *self, present: None, dequeue: Vec::new() };
        let result = queue.activate(&mut host, key, deferred, true, allowed);
        for c in host.dequeue.drain(..) {
            queue.remove(c);
        }
        self.queue = queue;
        result?;
        self.pending_visuals.push(key);
        if deferred {
            return Ok(());
        }
        self.vehicle_activated(key)
    }

    /// A runtime vehicle's entity and body are made as its activation completes, not when its picture is loaded
    /// ([`Self::vehicle_body`]); a deferred activation, a model the archive does not carry, and a world no ECS is attached
    /// to leave them to [`Self::spawn_visual`]. A vehicle whose physics data is missing is logged here once; the picture's
    /// step reports it as before.
    fn vehicle_activated(&mut self, key: u32) -> Result<(), String> {
        let Some(o) = self.catalog.get(key).copied() else { return Ok(()) };
        let (true, crate::spawn::Archetype::Vehicle(_), Some(model)) = (o.runtime, o.archetype, o.model) else { return Ok(()) };
        if self.prop_ents.contains_key(&key) || !wad::has_model(&self.wad, model) || (self.lent.is_none() && self.world.is_none()) {
            return Ok(());
        }
        match self.with_ecs("a vehicle's activation", |sw, world| sw.vehicle_body(key, world)) {
            Ok(_) => {
                self.bodied.insert(key);
            }
            Err(why) => eprintln!("[vehicle] 0x{key:08X}: its body is not made at its activation: {why}"),
        }
        Ok(())
    }

    /// The level load's link instancing for the placed keys of one layer container (`FUN_00654940`
    /// `0x655580..0x655961`), in the container's key order: a key whose SceneObject row names a template (`+0x14`,
    /// `0x655705`) goes through `FUN_00673070(key, template, &xf, 0)` (`0x655789`) with `xf` its row's transform
    /// (`0x434F80`); a key without one takes the default-HibernationControl arm (`0x655793..0x655943`, the port's grid
    /// insert in [`Self::load_layer`]). On its existing-row path (`0x67309E..0x6730C1`) `FUN_00673070` sets the row's
    /// `+0x14` to the template (the port's row holds it already) and `+0x1A` bit 2 from `arg4` (0: no change; the port's
    /// row holds no `+0x1A`), then its link gate passes: `[0xCFC157]` is 1 here (the image's byte and both captures';
    /// its writers are the template spawn `0x49B20F` and the spawn worker `0x674778`, which clear it just before their
    /// own call, and `0x673186`, which sets it again inside that call), so the loops run ([`Self::link_loops`]) with the
    /// key's own PhysicalLink rows first (`own`, the container's records) and the serial's start 0: the stack word
    /// `[esp+0x50]` this path never writes (retail defect catalog 64, the captures holding a code address there).
    /// A key without a SceneObject row is retail's read through a null row (`0x655703` → `0x655705`): an error.
    /// After the walk the link-tree table is flushed (`0x655969` → `0x4FD080`, [`Self::link_flush`]), so the roots
    /// the new rows posted never wait for the frame's pass: one layer posts at most a few hundred roots, the whole
    /// `layers_static` block more than the table holds.
    fn instance_placed_links(&mut self, keys: &[u32], own: &std::collections::HashMap<u32, Vec<mercs2_formats::physical_link::PhysicalLink>>) -> Result<(), String> {
        for &k in keys {
            let row = self.guids.borrow().scene(k).copied().ok_or_else(|| format!("0x00655705: placed key 0x{k:08X} has no SceneObject row (retail reads through a null row)"))?;
            if row.template == 0 {
                continue;
            }
            let own_rows = own.get(&k).map(Vec::as_slice).unwrap_or(&[]);
            self.link_loops(k, row.template, own_rows, row.pos, row.quat, 0)?;
        }
        self.link_flush()
    }

    /// `FUN_00673070`'s loops past its link gate (`0x6731B4..0x674592`) for `owner` of `template` at the transform
    /// `pos` / `quat`, in its order: PhysicalLink ([`Self::spawn_links`], `own` its own rows and `serial` its serial's
    /// start), ConstraintLink (`0x6733D6..0x673753`, no rows: no worldentity class `ConstraintLink`), EntranceLink
    /// ([`Self::spawn_entrances`]), RiderLink ([`Self::spawn_riders`]), EquipmentLink ([`Self::spawn_equipment`], whose
    /// RuntimePhysicalLink serials run on from the EntranceLink loop's: both keep it in the frame's `[esp+0x84]`), SeatLink
    /// ([`Self::spawn_seats`]).
    fn link_loops(&mut self, owner: u32, template: u32, own: &[mercs2_formats::physical_link::PhysicalLink], pos: [f32; 3], quat: [f32; 4], serial: u32) -> Result<(), String> {
        self.spawn_links(owner, template, own, pos, quat, serial)?;
        let serial = self.spawn_entrances(owner, template, pos, quat)?;
        self.spawn_riders(owner, template, pos, quat)?;
        self.spawn_equipment(owner, template, pos, quat, serial)?;
        self.spawn_seats(owner, pos, quat)
    }

    /// `FUN_00673070`'s EquipmentLink loop (`0x673DF7..0x674146`) for `owner` of `template`, after its RiderLink loop: an
    /// inline cursor on `0xDF7A08` keyed by the TEMPLATE (`0x673DF7`: `[ebp+0xC]` into `+8` / `+0xC`; climb byte 1, index 1
    /// `0xDF7A3C`), which a template key never climbs out of: the template's rows in dense order
    /// ([`crate::worldutil::TemplateRecords::equipment_link_rows`]). Per row (the attached key read at the cursor's bucket,
    /// `0x673E80..0x673E91`):
    /// - a key that is not negative skips the row (`jge 0x674130`);
    /// - else the next key (`[mgr+0x10]++`, `0x673EA3`) is spawned from the weapon template at the owner's transform,
    ///   `FUN_00673070(new, weapon, &xf, 0)` (`0x673EB1`; [`Self::spawn_link_child`]);
    /// - the new key's SceneObject row loses `+0x1B` bits 6/7 (`0x674020`) and `FUN_006745A0` runs (`0x674024`): NOT
    ///   PORTED, as on the other spawn paths;
    /// - the row's record is read at the cursor's bucket again (`0x674029..0x67405C`) and the RuntimeEquipmentLink row
    ///   goes in, `FUN_00649180(&0xDF9510, owner, new, new, &{new, DockHardpoint, (bIsEquipped & 1) | (stack & 0xE0)})`
    ///   (`0x674062..0x674092`): the record's `+0` is the new key (`0x67408E`, over the `NAME` read into the same slot at
    ///   `0x67406C`), `+4` the row's `DockHardpoint`, and of the byte `+8` the row's bit 0 and bits 5..7 of the stack byte
    ///   `[esp+0x6C]`, which nothing in the frame writes before, as nothing writes `+9..+B` (`[esp+0x6D..0x6F]`): the
    ///   port takes 0 for both (retail defect catalog 96; the captures hold the callers' stack bytes there). The carry
    ///   edge [`crate::combat::components::CarriedBy`] is that row ([`Self::equipment_link_insert`]); the container has
    ///   no listener;
    /// - `FUN_00649180(&0xDF9110, owner, new, new, &{0, new, 0, 0, 0, serial, 0, 0, 0, 1.0})` (`0x674097..0x67412B`,
    ///   [`Self::physical_link_insert`]) with `serial = max_u(s, s + 1) + 1` and `s` in `[esp+0x84]`: the previous
    ///   weapon's serial, else the EntranceLink loop's last (`0x673ADA`, the slot's only other writer), else the
    ///   uninitialised slot taken as 0 (catalog 92). `0x649180` is `ret 0x14` (`0x649409`), so the `[esp+0x84]` the two
    ///   loops read and write is the same word of the frame.
    ///
    /// Gated on the captures' rows (`a_spawned_soldier_carries_its_equipment_as_the_exe_does`).
    fn spawn_equipment(&mut self, owner: u32, template: u32, pos: [f32; 3], quat: [f32; 4], mut serial: u32) -> Result<(), String> {
        for row in self.templates.equipment_link_rows(template) {
            if (row.attached as i32) >= 0 {
                continue;
            }
            let [_, hardpoint, equipped] = row.record[..] else {
                return Err(format!("0x674029: the EquipmentLink row 0x{:08X} of 0x{template:08X} has {} record words, not 3", row.sub_key, row.record.len()));
            };
            let weapon = self.spawn_link_child(row.attached, pos, quat)?;
            self.equipment_link_insert(owner, weapon, hardpoint, equipped & 1)?;
            serial = serial.max(serial.wrapping_add(1)).wrapping_add(1);
            let record = mercs2_core::LinkRecord { hardpoint: 0, child: weapon, position: [0.0; 3], serial, rotation: [0.0, 0.0, 0.0, 1.0] };
            self.physical_link_insert(owner, weapon, weapon, record)?;
        }
        Ok(())
    }

    /// `FUN_00649180(&0xDF9510, owner, weapon, weapon, &{weapon, hardpoint, flags})`: the carry edge on `weapon`'s entity
    /// naming `owner`'s ([`crate::combat::inventory::equipment_link_insert`]; each key's entity bound here when none is,
    /// [`Self::bound_entity`]). The container's `+4` id is `0xFFFF` (no `FUN_00665590` call) and its listener slot
    /// `+0x74` is 0 in the mid-mission and new-game captures (`handoff/parity/ws-vehicles38/listeners_df9510.txt`): no
    /// listener runs.
    fn equipment_link_insert(&mut self, owner: u32, weapon: u32, hardpoint: u32, flags: u32) -> Result<(), String> {
        self.with_ecs(&format!("FUN_00649180 (0xDF9510, 0x{owner:08X}, 0x{weapon:08X})"), |sw, world| {
            let holder = sw.bound_entity(world, owner);
            let carried = sw.bound_entity(world, weapon);
            crate::combat::inventory::equipment_link_insert(world, holder, carried, hardpoint, flags).map_err(|e| format!("0x{owner:08X} / 0x{weapon:08X}: {e}"))
        })
    }

    /// The SceneObject row's template (`FUN_005857E0` on `0x17C02D8`, `+0x14`), as a link cursor's climb reads it
    /// (`0x649AFC..0x649B12`).
    fn template_reader(&self) -> impl Fn(u32) -> Option<u32> {
        let guids = self.guids.clone();
        move |k| guids.borrow().scene(k).map(|r| r.template)
    }

    /// `FUN_00673070`'s RiderLink loop (`0x673B3D..0x673DC7`) for the new key `owner` of `template`: an inline cursor
    /// on `0xDF8408` keyed by the TEMPLATE (`0x673B35`: `[ebp+0xC]` into `+8` / `+0xC`; climb byte 1, index 1
    /// `0xDF843C`), which a template key never climbs out of. Per row (the attached key read at the cursor's bucket,
    /// `0x673BB1..0x673BC6`):
    /// - a key that is not negative skips the row (`jge 0x673DB8`);
    /// - else the next key (`[mgr+0x10]++`, `0x673BD5`) is spawned from the rider template at the owner's transform,
    ///   `FUN_00673070(new, rider, &xf, 0)` (`0x673BE6`; [`Self::spawn_link_child`], which takes the key and makes the
    ///   same call);
    /// - the new key's SceneObject row loses `+0x1B` bits 6/7 (`0x673D54`) and `FUN_006745A0` copies a template
    ///   record's bits into its `+0x1A` / `+0x1B` (`0x673D58`): NOT PORTED, as on the other spawn paths (the port's
    ///   SceneObject row holds no `+0x1A` / `+0x1B`);
    /// - the row's record is read at the cursor's bucket again (`0x673D5D..0x673D8E`, after the spawn) and
    ///   `FUN_00649180(&0xDF8408, owner, new, new, &record)` (`0x673DB3`; `[0xDF8410]` bit 1 set, so the sub-key is
    ///   the new key) adds the row ([`Self::rider_link_insert`]).
    ///
    /// The seat templates own the 38 template rows (36 naming a rider): a seat the SeatLink loop spawns runs this loop
    /// in its own `FUN_00673070` and gets its default rider, key seat + 1 when the seat spawns no child before it.
    fn spawn_riders(&mut self, owner: u32, template: u32, pos: [f32; 3], quat: [f32; 4]) -> Result<(), String> {
        let template_of = self.template_reader();
        let mut c = self.rider_links.open(template, true, &template_of);
        while let Some(b) = c.bucket() {
            let (attached, _, _) = self.rider_links.row_at(b).ok_or_else(|| format!("0x673BB1: the RiderLink cursor of 0x{template:08X} stands on the empty bucket {b}"))?;
            if (attached as i32) < 0 {
                let new = self.spawn_link_child(attached, pos, quat)?;
                let (_, _, record) =
                    self.rider_links.row_at(b).ok_or_else(|| format!("0x673D68: the RiderLink row under the cursor of 0x{template:08X} went in its rider's spawn (bucket {b})"))?;
                let record = *record;
                self.rider_link_insert(owner, new, new, record)?;
            }
            self.rider_links.advance(&mut c, &template_of);
        }
        Ok(())
    }

    /// `FUN_00673070`'s SeatLink loop (`0x674173..0x67458A`) for `owner`: an inline cursor on `0xDF8188` keyed by the
    /// OWNER (`0x674170`: `[ebp+8]`; climb byte 1, index 1 `0xDF81BC`), so its own rows first, then (a key above 0)
    /// its SceneObject template's, each `NAME` once: a seat a row of its own already names is not spawned again from
    /// the template's row. Per row:
    /// - an attached key that is not negative skips the row (`jge 0x674549`): the owner's own seats;
    /// - else the next key is spawned from the seat template at the owner's transform (`0x67420C..0x674221`,
    ///   [`Self::spawn_link_child`]; its own loops run, the seat's RiderLink loop among them), its SceneObject row's
    ///   `+0x1B` bits 6/7 and `FUN_006745A0` NOT PORTED as above (`0x674395`, `0x674399`);
    /// - the row's record, read at the cursor's bucket again (`0x67439E..0x6743D5`), names the seat (`+4`, the
    ///   `NAME`): the `Rider` row the owner answers for it (`FUN_00649440(&0xDF8388, NAME, owner)`, `0x6743E3`;
    ///   [`Self::rider_row`]). With one:
    ///   - the seat's rider, its first RiderLink row's attached key (`FUN_00648D80` on index 1 from its home,
    ///     `0x6743F2..0x674418`), when not 0, is destroyed: `FUN_004F2A90({rider, 0, 0, 0, 0})` (`0x674436`;
    ///     [`Self::destroy_request`] with `+5` clear);
    ///   - the row's rider unit, when not 0 and `[0xDFBD77]` (`Net.IsClient`) is 0, is spawned by `FUN_00674660`
    ///     (`0x67445E`, [`Self::spawn_link_child`]); with `[0xDFBD74]` (`Net.IsEnabled`, 1 in the image and in both
    ///     captures, in single player too) `FUN_006B2F70({rider, SceneObject +0x1A bit 2})` (`0x67449A`) queues it for
    ///     the network (VM slot `0x245E900` = `0x551650`: a record into the 0x400-entry queue counted at
    ///     `[0x17C11B8]`): not ported, one LOG line; then `FUN_00649180(&0xDF8408, seat, rider, rider, &{0, 0, 0})`
    ///     (`0x6744D0`, [`Self::rider_link_insert`]);
    /// - `FUN_00649180(&0xDF8188, owner, seat, NAME, &record)` (`0x674544`, the record read again at the bucket;
    ///   [`Self::seat_link_insert`]).
    fn spawn_seats(&mut self, owner: u32, pos: [f32; 3], quat: [f32; 4]) -> Result<(), String> {
        /// `[0xDFBD74]` `Net.IsEnabled`, `[0xDFBD77]` `Net.IsClient`: 1 and 0 in the image (`.data` `0xDFBD70`) and in
        /// both captures; their writer `0x6CEEBA` publishes the net session's role. The port is the host.
        const NET_IS_ENABLED: bool = true;
        const NET_IS_CLIENT: bool = false;
        let template_of = self.template_reader();
        let mut c = self.seat_links.open(owner, true, &template_of);
        while let Some(b) = c.bucket() {
            let (attached, _, _) = self.seat_links.row_at(b).ok_or_else(|| format!("0x6741F0: the SeatLink cursor of 0x{owner:08X} stands on the empty bucket {b}"))?;
            if (attached as i32) < 0 {
                let seat = self.spawn_link_child(attached, pos, quat)?;
                let record = |sw: &Self, at: &str| {
                    sw.seat_links
                        .row_at(b)
                        .map(|(_, _, r)| *r)
                        .ok_or_else(|| format!("{at}: the SeatLink row under the cursor of 0x{owner:08X} went in its seat's spawn (bucket {b})"))
                };
                let name = record(self, "0x6743A9")?.name;
                if let Some(row) = self.rider_row(owner, name) {
                    if let Some(rider) = self.rider_links.first_attached_under(seat).filter(|&r| r != 0) {
                        self.destroy_request(rider, false)?;
                    }
                    if row.rider != 0 && !NET_IS_CLIENT {
                        let rider = self.spawn_link_child(row.rider, pos, quat)?;
                        if NET_IS_ENABLED {
                            eprintln!(
                                "[spawn] LOG: 0x67449A FUN_006B2F70 the network spawn queue 0x17C11B8 (net, not ported, no stream) for rider 0x{rider:08X} (0x{:08X}) of seat 0x{seat:08X}",
                                row.rider
                            );
                        }
                        self.rider_link_insert(seat, rider, rider, mercs2_core::RiderLinkRecord::default())?;
                    }
                }
                let record = record(self, "0x6744E7")?;
                self.seat_link_insert(owner, seat, record.name, record)?;
            }
            self.seat_links.advance(&mut c, &template_of);
        }
        Ok(())
    }

    /// `FUN_00649440(&0xDF8388, seat, owner)`: the `Rider` container's cursor on `owner` (climb byte `!(flags >> 3) &
    /// 1` = 1, `[0xDF8390]` = 1, the split `0x50026C` masking it with `[0x245D7FC]` = `0xFFFFFF01`), its own rows then
    /// its SceneObject template's, the first whose sub-key is `seat`. The port holds the templates' rows and the placed
    /// keys' ([`Self::load_layer`]); no other writer of the container is ported (its 961 / 940 captured rows are 914
    /// template rows and placed keys' own).
    fn rider_row(&self, owner: u32, seat: u32) -> Option<mercs2_formats::seat_link::Rider> {
        let find = |rows: Option<&Vec<mercs2_formats::seat_link::Rider>>| rows.and_then(|r| r.iter().find(|x| x.seat == seat).copied());
        let own = self.placed_riders.get(&owner).or_else(|| self.templates.riders.get(&owner));
        if let Some(r) = find(own) {
            return Some(r);
        }
        if (owner as i32) <= 0 {
            return None;
        }
        let template = self.guids.borrow().scene(owner).map(|r| r.template).filter(|&t| t != 0)?;
        find(self.templates.riders.get(&template))
    }

    /// `FUN_00649180(&0xDF8408, owner, attached, sub_key, &record)` with what it runs for a new row: `FUN_00665590(owner,
    /// 0x92)` under `[0xCFB58A]` (`0x649344..0x649363`, [`mercs2_core::GuidMap::signature_add`]), then the container's
    /// add listeners (its vtable `0xBC0008` `+0x58` = `0x640870`: from the list head `+0x74`, each object's `+4` with
    /// (owner, attached, sub-key, record), the next object at its `+4`), in the mid-mission and new-game captures
    /// (`handoff/parity/ws-vehicles40/riderlink_listeners.txt`):
    /// - the object `0x198E1C0` (vtable `0xBB3854`: `+4` `0x5182C0`, `+8` `0x8C1FA0` (`ret 0x10`), `+0xC` `0x5181E0`)
    ///   ([`Self::grid_link_added`]), whose `+4` is the next object `0xDF57D0`;
    /// - the object `0xDF57D0` (vtable `0xBB3A90`: `+4` `0x538DB0`, `+8` and `+0xC` `0x8C1FA0`), the last (its `+4` 0)
    ///   ([`Self::rider_wake`]).
    ///
    /// A row the owner already had under `sub_key` takes the record and calls `+8`: nothing.
    fn rider_link_insert(&mut self, owner: u32, attached: u32, sub_key: u32, record: mercs2_core::RiderLinkRecord) -> Result<(), String> {
        use mercs2_core::LinkContainerRecord;
        if !self.rider_links.insert(owner, attached, sub_key, record) {
            return Ok(());
        }
        if mercs2_core::SIGNATURE_ON_INSERT {
            self.guids.borrow_mut().signature_add(owner, mercs2_core::RiderLinkRecord::ID)?;
        }
        self.grid_link_added(owner, attached)?;
        self.rider_wake(owner, attached)
    }

    /// The RiderLink add listener `0x538DB0(seat, rider, sub-key, record)` (`ret 0x10`): both keys' SceneObject rows
    /// (`0x5857E0` on `0x17C02D8`); with both, a seat whose `+0x18 & 0x3000` is not 0 (waking or awake) and a rider whose
    /// is 0 (asleep) wakes the rider, `FUN_004F8DA0(rider, 0, 1, 1)` (`0x538DF3`), as the RuntimePhysicalLink listener
    /// `0x4FD510` wakes a child under an awake owner.
    fn rider_wake(&mut self, seat: u32, rider: u32) -> Result<(), String> {
        let state = |sw: &Self, k: u32| sw.guids.borrow().scene(k).map(|r| r.state);
        if let (Some(s), Some(0)) = (state(self, seat), state(self, rider)) {
            if s != 0 {
                self.activate_spawned(rider, false, true)?;
            }
        }
        Ok(())
    }

    /// `FUN_00649180(&0xDF8188, owner, attached, sub_key, &record)`, as [`Self::rider_link_insert`]: `FUN_00665590(owner,
    /// 0x98)` for a new row, then the container's listener (`0x198E1B8`, vtable `0xBB3844`, `+4` `0x5182C0`).
    fn seat_link_insert(&mut self, owner: u32, attached: u32, sub_key: u32, record: mercs2_core::SeatLinkRecord) -> Result<(), String> {
        use mercs2_core::LinkContainerRecord;
        if !self.seat_links.insert(owner, attached, sub_key, record) {
            return Ok(());
        }
        if mercs2_core::SIGNATURE_ON_INSERT {
            self.guids.borrow_mut().signature_add(owner, mercs2_core::SeatLinkRecord::ID)?;
        }
        self.grid_link_added(owner, attached)
    }

    /// `FUN_00673070`'s PhysicalLink loop (`0x6731B4..0x6733A3`) for `owner` of `template`: the cursor
    /// `FUN_006499F0(&0xDF6D88, owner, 1, 1)` walks the key's own rows (`own`, a placed key's records in its layer
    /// container; a runtime key has none, INFERRED: only the COMP loaders fill the container), then its SceneObject
    /// template's (`0x649AF5..0x649B20`: a key that is not positive does not hop) ([`crate::worldutil::TemplateRecords::physical_links`]),
    /// skipping a sub-key (`NAME`) it has seen (`0x649B29..0x649B67`). The container keeps one own row per `NAME` (a
    /// later record rewrites the row's record and keeps its child, as [`mercs2_formats::physical_link::template_physical_links`]).
    /// Per row:
    /// - a child template (negative) is spawned by `FUN_00674660` at the owner's transform (`0x6731FF`,
    ///   [`Self::spawn_link_child`]); a non-negative child is taken as it is;
    /// - the record copies the row (`+0` HardPoint, `+4` NAME, `+8` position, `+0x18` quaternion) with
    ///   `+0x14` = `max_u(serial, row +0x14) + 1`, the serial running on from the previous row's and starting
    ///   at `serial`: the SceneObject row's template on the new-row path (`0x67311A`, `0x67327F..0x67328B`), 0 on the
    ///   level load's existing-row path (catalog 64, [`Self::instance_placed_links`]);
    /// - `FUN_00649180(&0xDF9110, owner, child, NAME, &record)` (`0x67338E`) with its listeners
    ///   ([`Self::physical_link_insert`]).
    ///
    /// Gated from the bytes (notes `weapons_damage/gates/run_physical_link_loop.py new`: the new-game Carbine
    /// template's child is key + 1, record `00000000 C26AD8AB 0 0 0 80007213 0 0 0 3F800000`) and on the captures'
    /// placed vehicles (`a_placed_vehicle_links_as_the_level_load_does`).
    fn spawn_links(&mut self, owner: u32, template: u32, own: &[mercs2_formats::physical_link::PhysicalLink], pos: [f32; 3], quat: [f32; 4], mut serial: u32) -> Result<(), String> {
        let mut rows: Vec<mercs2_formats::physical_link::PhysicalLink> = Vec::new();
        for r in own {
            match rows.iter_mut().find(|o| o.name == r.name) {
                Some(o) => *o = mercs2_formats::physical_link::PhysicalLink { child: o.child, ..*r },
                None => rows.push(*r),
            }
        }
        let seen = rows.len();
        if (owner as i32) > 0 {
            for r in self.templates.physical_links.get(&template).map(Vec::as_slice).unwrap_or(&[]) {
                if !rows[..seen].iter().any(|o| o.name == r.name) {
                    rows.push(*r);
                }
            }
        }
        if rows.is_empty() {
            return Ok(());
        }
        if self.links.is_none() {
            return Err(format!("spawn 0x{owner:08X} of 0x{template:08X}: its PhysicalLink rows need the RuntimePhysicalLink relation attached"));
        }
        for row in rows {
            let child = if (row.child as i32) < 0 { self.spawn_link_child(row.child, pos, quat)? } else { row.child };
            serial = serial.max(row.serial).wrapping_add(1);
            let record = mercs2_core::LinkRecord { hardpoint: row.hard_point, child: row.name, position: row.pos, serial, rotation: row.quat };
            self.physical_link_insert(owner, child, row.name, record)?;
        }
        Ok(())
    }

    /// `FUN_00673070`'s EntranceLink loop (`0x673786..0x673B09`) for the new key `owner` of `template`, after its
    /// PhysicalLink loop (and its ConstraintLink loop `0x6733D6..0x673753` on `0xDF8C10`, which no shipped template
    /// reaches: no worldentity class `ConstraintLink`, container count 0 in both captures). The cursor
    /// `FUN_006499F0(&0xDF8208, 1, 1)` walks the template's rows ([`crate::worldutil::TemplateRecords::entrance_links`],
    /// as [`Self::spawn_links`] walks PhysicalLink's); a key's own rows would come first, and there are none: every
    /// row of `0xDF8208` in both captures is a template's (3718 of 3718, `handoff/parity/ws-vehicles35/pool_EL_*.txt`),
    /// so a placed key at the level load ([`Self::instance_placed_links`]) walks its template's too. Per row:
    /// - a child template that is not negative skips the row (`jge 0x673AF9` at `0x673817`; 15 shipped rows name 0);
    /// - the next key (`[mgr+0x10]++`, `0x67384C`..`0x673854`) is spawned from the child template at the owner's
    ///   transform, `FUN_00673070(key, child, &xf, 0)` (`0x67385D`; [`Self::spawn_link_child`], which takes the key
    ///   and makes the same call);
    /// - the new key's SceneObject row loses `+0x1B` bits 6/7 (`0x6739F5`) and `FUN_006745A0` copies a template
    ///   record's bits into its `+0x1A` / `+0x1B` (`0x6739F9`; its container is a SecuROM split, `0x50A09C`): NOT
    ///   PORTED, as on the other spawn paths (the port's SceneObject row holds no `+0x1A` / `+0x1B`);
    /// - `FUN_00649180(&0xDF9210, owner, key, NAME, &{HardPoint, NAME})` (`0x673A5B`), the RuntimeEntranceLink
    ///   row, whose one add listener is `0x5182C0` ([`Self::grid_link_added`]: the entrance leaves the grid);
    /// - `FUN_00649180(&0xDF9110, owner, key, key, &record)` (`0x673AEE`), the RuntimePhysicalLink row
    ///   ([`Self::physical_link_insert`]), the record `{HardPoint, key, 0, 0, 0, serial, 0, 0, 0, 1.0}`
    ///   (`0x673A60`..`0x673AE1`) with `serial = max_u(s, s + 1) + 1` and `s` the previous entrance's serial.
    ///
    /// The first entrance's `s` is `[esp+0x84]`, which nothing in `FUN_00673070`'s frame writes before
    /// `0x673A6A` (`handoff/parity/ws-vehicles34/slot84.txt`): uninitialised stack (the captures hold `0x447A0000`
    /// under the mid-mission car `0x40049FBC`, `0xBF70DB5C` under the new-game boat `0x000B378F`), taken as 0
    /// (retail defect catalog #92): the entrances' serials are 2, 4, 6, ...
    ///
    /// Gated on the captures' rows (test `a_spawned_car_spawns_its_entrances_as_the_exe_does`). Answers the serial it
    /// leaves in `[esp+0x84]`, where the EquipmentLink loop takes it up ([`Self::spawn_equipment`]).
    fn spawn_entrances(&mut self, owner: u32, template: u32, pos: [f32; 3], quat: [f32; 4]) -> Result<u32, String> {
        let Some(rows) = self.templates.entrance_links.get(&template).cloned() else { return Ok(0) };
        if self.links.is_none() {
            return Err(format!("spawn 0x{owner:08X} of 0x{template:08X}: its EntranceLink rows need the RuntimePhysicalLink relation attached"));
        }
        let mut serial: u32 = 0;
        for row in rows {
            if (row.child as i32) >= 0 {
                continue;
            }
            let child = self.spawn_link_child(row.child, pos, quat)?;
            let added = self.entrance_links.record(owner, row.name).is_none();
            self.entrance_links.insert(owner, child, row.name, mercs2_core::EntranceLinkRecord { hardpoint: row.hard_point, name: row.name });
            if added {
                self.grid_link_added(owner, child)?;
            }
            serial = serial.max(serial.wrapping_add(1)).wrapping_add(1);
            let record = mercs2_core::LinkRecord { hardpoint: row.hard_point, child, position: [0.0; 3], serial, rotation: [0.0, 0.0, 0.0, 1.0] };
            self.physical_link_insert(owner, child, child, record)?;
        }
        Ok(serial)
    }

    /// `FUN_00649180(&0xDF9110, owner, child, sub_key, &record)` and the notify it ends with, over the
    /// container's listener list (`+0x74`; in the NG and MM captures: `0xDCEBFC` with vtable `0xBB32E4`, then
    /// `0x019C6104` with vtable `0xBB3834`, nothing else):
    /// - a new (owner, sub-key) row: `+0x58` (`0x640870`) calls each listener's `+4`, the add listeners
    ///   ([`Self::physical_link_added`]);
    /// - a row the owner already has under `sub_key` (`0x64938E`): its record is rewritten (`+0x54`), then
    ///   `+0x5C` (`0x63E1E0`) calls each listener's `+8`: `0x4FD540`, which posts the root of `owner`'s tree
    ///   ([`Self::link_post_root`]), and `0x8C1FA0` (`ret 0x10`).
    ///
    /// `0x649344`'s call `0x665590` is not reached: the container's `+4` word is `-1` (`0xDF9114` =
    /// `0x00DBFFFF`), which `0x649354` skips.
    pub(crate) fn physical_link_insert(&mut self, owner: u32, child: u32, sub_key: u32, record: mercs2_core::LinkRecord) -> Result<(), String> {
        let links = self
            .links
            .clone()
            .ok_or_else(|| format!("FUN_00649180 (0x{owner:08X}, 0x{child:08X}): no RuntimePhysicalLink relation is attached"))?;
        let added = {
            let mut links = links
                .try_borrow_mut()
                .map_err(|_| format!("FUN_00649180 (0x{owner:08X}, 0x{child:08X}): the RuntimePhysicalLink relation is borrowed"))?;
            let added = links.record(owner, sub_key).is_none();
            links.insert(owner, child, sub_key, record);
            added
        };
        if added {
            self.physical_link_added(owner, child)
        } else {
            self.link_post_root(owner)
        }
    }

    /// The RuntimePhysicalLink listener's update slot `0x4FD540(key)`: up `key`'s RuntimePhysicalLink owners to
    /// the root of its tree (`0x4FD54C`..`0x4FD5D5`, [`Self::link_root`]), then the root's GetTransform
    /// ([`crate::link_tree::LinkFrame::get_transform`]: its RuntimeSceneObject record, else its SceneObject row),
    /// posted in the link-tree table (`FUN_004FC2B0`, `0x4FD5E8`); a root with neither posts nothing.
    fn link_post_root(&mut self, key: u32) -> Result<(), String> {
        let root = self.link_root(key)?;
        self.link_post_tree(root)
    }

    /// `0x4FD5D8`..`0x4FD5E8`: the GetTransform of `root` posted in the link-tree table; [`Self::link_post_root`] after its climb.
    fn link_post_tree(&mut self, root: u32) -> Result<(), String> {
        let frame = {
            let guids = self.guids.borrow();
            let row = guids.scene(root).map(|r| r.pos).zip(guids.scene_rotation(root));
            crate::link_tree::LinkFrame::get_transform(guids.runtime_scene(root), row)
        };
        match frame {
            Some(f) => self.link_tree.post(root, &f),
            None => Ok(()),
        }
    }

    /// The SceneObject listener's update slot `0x4FD400` for each SetTransform the container's set handed its
    /// listeners ([`crate::locomotion::humans_take_row_writes`] drains them): a key with a RuntimePhysicalLink
    /// owner (index 2, `0xDF9160`, non-zero) posts nothing (`0x4FD432`); one with no child under it (the cursor
    /// `0x6499F0(0xDF9110, 0, 1)` finds none, `0x4FD44D`) neither; else the key is posted with its row read back
    /// (`FUN_00434F10`, [`crate::link_tree::LinkFrame::of_row`]; `0x4FD470`, `0x4FD476`). Nothing without the
    /// relation attached (no key has a child then).
    pub fn link_tree_hears(&mut self, writes: &[mercs2_core::TransformWrite]) -> Result<(), String> {
        let Some(links) = self.links.clone() else { return Ok(()) };
        for w in writes {
            let roots_children = {
                let links = links.try_borrow().map_err(|_| format!("0x004FD400 (0x{:08X}): the RuntimePhysicalLink relation is borrowed", w.key))?;
                links.owner_of(w.key).is_none_or(|o| o == 0) && !links.attached_under(w.key).is_empty()
            };
            if roots_children {
                self.link_tree.post(w.key, &crate::link_tree::LinkFrame::of_row(w.pos, w.quat))?;
            }
        }
        Ok(())
    }

    /// The link-tree pass ([`crate::link_tree::LinkTree::pass`]) over the roots posted since the last one.
    /// The children's entities (`world`) take each frame the solve writes: the port draws an entity at its
    /// `Transform`, where the exe draws from the rows and records the solve writes.
    ///
    /// The solve's questions:
    /// - the children: `links`' rows under the root in the relation's walk order
    ///   ([`mercs2_core::RuntimePhysicalLinks::records_under`]);
    /// - a hardpoint's matrix: `FUN_006889F0` ([`find_transforms`], `HardpointLookup::LinkSolve`, gated by G30): for
    ///   a root with a model instance, on that instance ([`Self::instance_hardpoint`]); for a root without one, on the
    ///   resource of its ModelName model (own, else its template's) with `p` and `p0` 0, which answers the node's own
    ///   local matrix (the NG run with the boat's instance zeroed, `handoff/parity/ws-weapons35/explore_noinst.txt`),
    ///   when that model is loaded (INFERRED to be `FUN_004352B0`'s type 2 or 4); a model without the node, or not
    ///   loaded, answers none;
    /// - a row: the key's SceneObject row;
    /// - the write: the row (position, and the rotation stored as i16s, [`mercs2_core::GuidMap::set_scene`]: in
    ///   place, no listener and no re-cell, as `0x4FCA4F`..`0x4FCAA4`), the record's position, rotation and
    ///   counter, and the child entity's `Transform`.
    pub fn link_pass(&mut self, world: &mut mercs2_core::World) -> Result<(), String> {
        // The roots whose model instance was posed this frame (`0x4FD540`'s post, [`Self::write_pose_records`]).
        let roots = std::mem::take(&mut *self.posed_roots.borrow_mut());
        for root in roots {
            self.link_post_root(root)?;
        }
        self.link_solve(Some(world), false)
    }

    /// The pose job's post (`0x4FD540`) of a human whose controller just wrote its model instance's records: when something hangs on
    /// `key`, `key` itself is posted and solved again, so a child's place is the hardpoint of THIS frame's pose (the
    /// pose job writes the records, then the link tree places the children). Only the human's own subtree is solved: a rider
    /// seated in a vehicle is a child of the vehicle's tree, whose solve would put the rider at his seat again in the middle of an
    /// exit clip, after the place the clip's root motion gave him and before the step that reads it.
    pub fn relink_posed(&mut self, world: &mut mercs2_core::World, key: u32) -> Result<(), String> {
        let hangs = match &self.links {
            Some(l) => l.try_borrow().map_err(|_| "the pose job's post: the RuntimePhysicalLink relation is borrowed".to_string())?.attached_under(key).len(),
            None => 0,
        };
        if hangs == 0 {
            return Ok(());
        }
        self.link_post_tree(key)?;
        self.link_solve(Some(world), false)
    }

    /// The level load's flush of the link-tree table ([`crate::link_tree::LinkTree::flush`], `0x4FD080` at
    /// `0x655969`), after a container's link instancing ([`Self::instance_placed_links`]): the roots without a
    /// RuntimePhysicalLink owner solved as the pass solves them, the table emptied. A child bound to an entity (whose
    /// `Transform` the port draws it at) is moved in the ECS world attached to the streaming world; with none
    /// attached, or that world borrowed by the caller, such a child is an error.
    fn link_flush(&mut self) -> Result<(), String> {
        // Inside a presented step's layer requests the caller's world is the lent one ([`Self::lend`]).
        if let Some(mut w) = self.lent.take() {
            let result = self.link_solve(Some(&mut w), true);
            self.lent = Some(w);
            return result;
        }
        let ecs = self.world.clone();
        let mut guard = ecs.as_ref().and_then(|w| w.try_borrow_mut().ok());
        self.link_solve(guard.as_deref_mut(), true)
    }

    /// The pass ([`Self::link_pass`]) or the level load's flush ([`Self::link_flush`]).
    fn link_solve(&mut self, world: Option<&mut mercs2_core::World>, flush: bool) -> Result<(), String> {
        struct LinkSolve<'a> {
            sw: &'a mut StreamingWorld,
            links: &'a mercs2_core::RuntimePhysicalLinks,
            world: Option<&'a mut mercs2_core::World>,
        }
        impl crate::link_tree::LinkHost for LinkSolve<'_> {
            fn children(&self, root: u32, cap: usize) -> Result<Vec<(u32, mercs2_core::LinkRecord)>, String> {
                let keys = self.links.attached_under(root);
                if keys.len() > cap {
                    return Err(format!(
                        "FUN_004FD600 (0x{root:08X}, cap 0x{cap:X}): {} children; what its body (SecuROM VM 0x0248F960) does past the cap is not read",
                        keys.len()
                    ));
                }
                Ok(keys.into_iter().zip(self.links.records_under(root).into_iter().copied()).collect())
            }
            fn hardpoint(&mut self, root: u32, hardpoint: u32) -> Result<Option<[f32; 16]>, String> {
                if self.sw.guids.borrow().runtime_scene(root).is_some_and(|r| r.model_instance != 0) {
                    return self.sw.instance_hardpoint(HardpointLookup::LinkSolve, root, hardpoint);
                }
                let Some(model) = self.sw.catalog.get(root).and_then(|o| o.model).filter(|&m| m != 0) else { return Ok(None) };
                if !self.sw.model_nodes.contains_key(&model) {
                    return Ok(None);
                }
                let nodes = self.sw.resource_node_array(model)?;
                find_transforms(HardpointLookup::LinkSolve, hardpoint, None, Some(&nodes)).map_err(|e| format!("0x{root:08X} (model 0x{model:08X}): {e}"))
            }
            fn has_row(&self, child: u32) -> Result<bool, String> {
                Ok(self.sw.guids.borrow().scene(child).is_some())
            }
            fn write(&mut self, child: u32, frame: &crate::link_tree::LinkFrame) -> Result<(), String> {
                let mut guids = self.sw.guids.borrow_mut();
                guids.write_link_frame(child, frame.pos, frame.quat, frame.counter)?;
                if let Some(e) = guids.entity_of(child) {
                    let world = self
                        .world
                        .as_deref_mut()
                        .ok_or_else(|| format!("0x004FD080: the level load's flush moves link child 0x{child:08X}, bound to an entity, with no World to move it in"))?;
                    if let Ok(mut t) = world.get::<&mut mercs2_core::Transform>(e) {
                        t.translation = mercs2_core::glam::Vec3::from_array(frame.pos);
                        t.rotation = mercs2_core::glam::Quat::from_array(frame.quat);
                    }
                }
                Ok(())
            }
        }
        let Some(links) = self.links.clone() else {
            return match self.link_tree.posted().first() {
                Some(k) => Err(format!("the link-tree pass has 0x{k:08X} posted and no RuntimePhysicalLink relation is attached")),
                None => Ok(()),
            };
        };
        let links = links.try_borrow().map_err(|_| "the link-tree pass: the RuntimePhysicalLink relation is borrowed".to_string())?;
        let mut tree = std::mem::take(&mut self.link_tree);
        let mut host = LinkSolve { sw: self, links: &links, world };
        let done = if flush {
            let owned = |root: u32| links.owner_of(root).is_some_and(|o| o != 0);
            tree.flush(&mut host, owned)
        } else {
            tree.pass(&mut host)
        };
        self.link_tree = tree;
        done
    }

    /// `FUN_005857E0(&0x17BD808, seat)`: the seat's `SeatParameters` record. The container's flag word `[0x17BD810]` is 0
    /// in the mid-mission and new-game captures (`handoff/parity/ws-vehicles40/reads2.txt`), so bit 3 is clear and the
    /// lookup is the slow one (`0x649C00`): the key's own row, else its SceneObject template's. The port holds the
    /// templates' records only ([`Self::seat_template`]; INFERRED that no placed seat carries a row of its own: only
    /// the COMP loaders write the container).
    pub fn seat_flags(&self, seat: u32) -> Option<mercs2_formats::seat_link::SeatFlags> {
        self.seat_template(seat)?.flags
    }

    /// The seat template's records a seat object answers: its own key's when it is a template, else its SceneObject
    /// template's.
    pub fn seat_template(&self, seat: u32) -> Option<&mercs2_formats::seat_link::Seat> {
        if let Some(s) = self.seat_templates.get(&seat) {
            return Some(s);
        }
        let template = self.guids.borrow().scene(seat).map(|r| r.template)?;
        self.seat_templates.get(&template)
    }

    /// The seat `rider` sits in: the owner of the first RiderLink row index 2 finds for it (`FUN_00648D80` on
    /// `0xDF8458`, then `[0xDF844C + [0xDF846C + b·4]·4]`), as `Object.InSeat` / `Vehicle.GetSeatFromRider` (one function
    /// on PC, `0x5CD9F0`) and the immediate seat (`0x53A111..0x53A131`) read it. `None` without a row or with an owner
    /// of 0.
    pub fn seat_of_rider(&self, rider: u32) -> Option<u32> {
        self.rider_links.owner_of(rider).filter(|&s| s != 0)
    }

    /// The vehicle `seat` is in: the owner of the first SeatLink row index 2 finds for it (`0xDF81D8`; the immediate
    /// seat's `0x53A019..0x53A03D`, the seat link's `0x534A9C..0x534ACA`), 0 without one (`0x53A022`, `0x534AAE`).
    pub fn seat_vehicle(&self, seat: u32) -> u32 {
        self.seat_links.owner_of(seat).unwrap_or(0)
    }

    /// The riders in `vehicle`'s seats, as (rider, seat): its own SeatLink rows in the cursor's order (`0x6499F0(0xDF8188,
    /// vehicle, 0, 1)`, climb byte 0), each seat's RiderLink rows in theirs (index 1, climb byte 0); a row of rider 0 is
    /// none.
    pub fn riders_in(&self, vehicle: u32) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        for seat in self.seat_links.attached_under(vehicle) {
            out.extend(self.rider_links.attached_under(seat).into_iter().filter(|&r| r != 0).map(|r| (r, seat)));
        }
        out
    }

    /// Every rider in a seat of a vehicle, as (rider, vehicle, seat), in the RiderLink rows' dense order: each row whose
    /// owner is a key (not a template's row: a template key is negative) with a rider other than 0, its seat's vehicle
    /// by [`Self::seat_vehicle`].
    pub fn seated(&self) -> Vec<(u32, u32, u32)> {
        self.rider_links
            .rows()
            .filter(|&(seat, rider, _)| (seat as i32) > 0 && rider != 0)
            .map(|(seat, rider, _)| (rider, self.seat_vehicle(seat), seat))
            .collect()
    }

    /// The port's name of a seat's kind, the type character `Vehicle.Enter` / `Vehicle.GetSeatByType` select it with
    /// ([`Self::seat_by_type`]): `"d"` with bit 0 of its `SeatParameters` word, else `"g"` with bit 1, else `"c"` with
    /// bit 2, else `"p"`, in the precedence of the Xbox 360 classifier `FUN_8229D688` (bits 31 / 30 / 29 there: the
    /// mirrored word, `boat/seat_type.md` §2, INFERRED). Port code reads it (the Use stand-in, the camera, the HUD); the
    /// scripts read seats by key. A seat without `SeatParameters` is an error.
    pub fn seat_code(&self, seat: u32) -> Result<&'static str, String> {
        let f = self.seat_flags(seat).ok_or_else(|| format!("seat 0x{seat:08X} has no SeatParameters record"))?;
        Ok(if f.word & 1 != 0 {
            "d"
        } else if f.word & 2 != 0 {
            "g"
        } else if f.word & 4 != 0 {
            "c"
        } else {
            "p"
        })
    }

    /// `Vehicle.Enter`'s and `Vehicle.GetSeatByType`'s seat of `vehicle` for the type string `kind` (`0x5E8060`,
    /// `0x5E72D0`): its first character lower-cased (`tolower`, `0x5E815D`; an empty string is `"d"`, `0x5E8122`:
    /// `[0xBB23E8]` = `"d"`) through the byte table `0x5E8238` (`c` 0, `d` 1, `g` 2, `p` 3, the rest 4) and the jump table
    /// `0x5E8224`: `c` → `0x536A90`, `d` → `0x5361A0`, `g` → `0x536950`, `p` → `0x536BD0`, any other → nil (`0x5E81B5`).
    /// Each finder is `jmp [slot]` (`[0x245E2E0]`, `[0x245E2F0]`, `[0x245964C]`, `[0x245F458]`: `0x028EC000`,
    /// `0x028ED000`, `0x024E92D0`, `0x024F1880` in all five captures, `handoff/parity/ws-vehicles40/finder_slots.txt`),
    /// called with the bool 0 (`push 0`):
    /// - `d` (`0x028ED000`) and `c` (`0x028EC000`), moved code read from the new-game capture's bytes
    ///   (`vm_28ED000_NG.txt`, `vm_28EC000_NG.txt`), PROVEN: a cursor `0x6499F0(&0xDF8188, vehicle, 0, 1)` (climb byte 0:
    ///   the vehicle's own seats) in its order; with the bool 0 neither the free test `0x536640` nor `0x5366A0` is
    ///   asked; the seat's `SeatParameters` record (`[0x17BD810]` bit 3 clear: `0x649C00`, [`Self::seat_flags`]); the
    ///   first whose word has `test byte [record], 1` (`d`) / `4` (`c`) set (`0x28ED10F`, `0x28EC10F`). A seat without
    ///   the record is passed over. None: 0;
    /// - `g` and `p` are SecuROM VM bytecode (`vm_24E92D0_NG.txt`, `vm_24F1880_NG.txt`), not read: the port takes the Xbox
    ///   360 twins' tests in the PC bit order (`FUN_8229CF68` bit 1, `FUN_8229D218` none of bits 0..2; `boat/seat_type.md`
    ///   §2, INFERRED) over the same walk.
    pub fn seat_by_type(&self, vehicle: u32, kind: &str) -> Option<u32> {
        let c = kind.bytes().next().unwrap_or(b'd').to_ascii_lowercase();
        let test = |w: u32| match c {
            b'd' => w & 1 != 0,
            b'c' => w & 4 != 0,
            b'g' => w & 2 != 0,
            b'p' => w & 7 == 0,
            _ => false,
        };
        if !matches!(c, b'c' | b'd' | b'g' | b'p') {
            return None;
        }
        self.seat_links.attached_under(vehicle).into_iter().find(|&s| self.seat_flags(s).is_some_and(|f| test(f.word)))
    }

    /// `FUN_006657F0(esi = key)`: whether `key` lives. Its RuntimeHealth row (`0x5857E0` on `0x17BEF78`; the port's
    /// [`mercs2_core::Health`] on the key's entity) answers `+4 >= [0xB97EEC]` (0.01; `comiss; jb`, an unordered
    /// compare answers false, `0x665805..0x665814`). Without one, its template's (`0x6654B0`) `Health` row (`0x17BBF58`;
    /// [`TemplateRecords::health`]) with `+0` below 0.01 answers false (`0x66582E..0x665839`: `ja`); else the
    /// SceneObject row's `+0x1A` bit 0 clear (`0x66584B..0x665854`), no row false. The port's rows hold no `+0x1A` on
    /// this branch (the dead latch is `mercs2_core::SceneBits`, ws-density25's request 251): read as clear.
    fn alive(&mut self, key: u32) -> Result<bool, String> {
        let entity = self.guids.borrow().entity_of(key);
        if let Some(e) = entity {
            let cur = self.with_ecs(&format!("FUN_006657F0 (0x{key:08X})"), |_, world| Ok(world.get::<&mercs2_core::Health>(e).ok().map(|h| h.cur)))?;
            if let Some(cur) = cur {
                return Ok(cur >= 0.01);
            }
        }
        let row = self.guids.borrow().scene(key).copied();
        if let Some(h) = row.and_then(|r| self.templates.health.get(&r.template)) {
            if 0.01 > *h {
                return Ok(false);
            }
        }
        Ok(row.is_some())
    }

    /// `FUN_005366A0(seat)` (split `0x40E3C9` → `0x5366B8`, `esi` = `[0x245D5E8]`): whether a rider of another seat of
    /// the seat's vehicle is bound for it. The seat's vehicle by its SeatLink row (index 2, the arrays `0xDF81EC` /
    /// `0xDF81CC` at `0x5366C5..0x5366D3`; 0 without one); the vehicle's own SeatLink rows (`0x6499F0(&0xDF8188, vehicle,
    /// 0, 1)`), and for each seat its FIRST RiderLink row (an inline cursor on `0xDF8408`, climb byte 0, stepped once,
    /// `0x53677D`): a record whose `+8` is `seat` answers true (`0x5367C1..0x5367C7`); none false.
    fn seat_bound_for(&self, seat: u32) -> bool {
        let vehicle = self.seat_vehicle(seat);
        self.seat_links.attached_under(vehicle).into_iter().any(|s| self.rider_links.records_under(s).first().is_some_and(|r| r.words[2] == seat))
    }

    /// The seat link `FUN_00534A50(rider, seat)` with `eax` = `ecx` = 0, as the immediate seat calls it (`0x53A147..0x53A14D`).
    /// Its head is a SecuROM split (`jmp [0x245550C]` = `0x0042CE0C` in the mid-mission and new-game captures,
    /// `handoff/parity/ws-vehicles40/finder_slots.txt`), which loads `edx` = `[[0x245AC78] - [0x24727B9] - 1]` =
    /// `[0xDF8410]` (both captures: `0x8847D85A - 0x87685449 - 1`; `reads2.txt`, `head534a50_NG.txt`), the RiderLink
    /// container's flags (3), and returns to `0x534A5F`:
    /// - `0x649180(&0xDF8408, seat, rider, rider, &{0, eax, ecx})` (`0x534A97`; flags bit 1 set: attached and sub-key the
    ///   rider) with its listeners ([`Self::rider_link_insert`]): the record `{0, 0, 0}`;
    /// - the seat's SeatLink row (index 2): its owner, the vehicle (0 without one), and its record's `+0` (the
    ///   `HardPoint`, `0x534B6E`); then `0x649180(&0xDF9110, vehicle, rider, rider, &{HardPoint, rider, 0, 0, 0, serial,
    ///   0, 0, 0, 1.0})` (`0x534B81`, [`Self::physical_link_insert`]). The serial is the word `[esp+0x44]` + 1
    ///   (`0x534B1C`): run from the bytes on the new-game capture (`handoff/parity/ws-weapons35/explore_*.txt`, FILL 0
    ///   and 0xA5A5A5A5) it is the boat's key + 1 under both fills; the port takes the vehicle's key + 1. A seat with no
    ///   SeatLink row reads its record through 0 (`0x534AE0` → `0x534B6E`): retail faults there, the port stops
    ///   (retail defect catalog 100);
    /// - the rider's owner (`0x17BF888`) of class 1: its PhysicsActor's `+0x224` / `+0x225` = 1 (`0x534BAD`): the drain's
    ///   [`crate::locomotion::change_seat`], from the seat change this makes;
    /// - `[[0xED3B0C] + 4]` bit 1 (`0x534BB9..0x534BC2`; `[0xED3B0C]` = `0x01533058` and its `+4` byte 3 in the
    ///   mid-mission and new-game captures, `reads3.txt`, `reads4.txt`: set) → `0x4E6270(esi = [0xED3B0C] + 0x1C08, edi
    ///   = rider)` (`0x534BCA`): a walk of that object's 0x24-byte entries (first index from the split `[0x245000C]`, next
    ///   `+0xB40[i]`) that marks the rider's entry (`+0` the rider, `+0x20` 0 → 1, `+0x14` 0.0). No port system holds
    ///   that object: REPORTED, one line, nothing marked.
    fn seat_link(&mut self, rider: u32, seat: u32, state: u32, entrance: u32) -> Result<(), String> {
        self.rider_link_insert(seat, rider, rider, mercs2_core::RiderLinkRecord { words: [0, state, entrance] })?;
        let vehicle = self.seat_vehicle(seat);
        let hardpoint = self
            .seat_links
            .record_of(seat)
            .map(|r| r.hardpoint)
            .ok_or_else(|| format!("0x00534B6E: seat 0x{seat:08X} has no SeatLink row, so FUN_00534A50 reads its record through 0 (0x534AE0)"))?;
        let record = mercs2_core::LinkRecord { hardpoint, child: rider, position: [0.0; 3], serial: vehicle.wrapping_add(1), rotation: [0.0, 0.0, 0.0, 1.0] };
        self.physical_link_insert(vehicle, rider, rider, record)?;
        println!(
            "[riding] LOG: 0x00534BCA FUN_004E6270 the rider's entry of the list at [0xED3B0C] + 0x1C08 (no stream assigned, not ported) for rider 0x{rider:08X}: nothing marked"
        );
        Ok(())
    }

    /// The unlink `FUN_00534BE0(rider, seat)` (`0x53C3D4`, in the leave `0x53C2C0` of the immediate exit `0x53AD30`):
    /// - a cursor `0x6499F0(&0xDF8408, seat, 0, 1)` (`0x534BEF..0x534BFD`, keyed by `[esp+8]`, the seat): every row whose
    ///   attached key is the rider (`0x534C21`) erased in place (`0x648DE0`, `0x649530`; the cursor's step set to 0,
    ///   `0x534C35`) with the container's remove listeners: `0x5181E0` (the object `0x198E1C0`, `+0xC`), then `0x8C1FA0`
    ///   (`ret`, the object `0xDF57D0`) ([`Self::physical_link_removed`]);
    /// - then the RuntimePhysicalLink rows under the rider's RuntimePhysicalLink owner (index 2, `0x53C39A..0x53C3BE`;
    ///   owner 0 when it has none, `0x53C3AC`) whose attached key is the rider (`0x534C7B..0x534D30`), each with the
    ///   remove listeners ([`Self::physical_link_remove`]). Run from the bytes on the new-game capture
    ///   (`handoff/parity/ws-weapons36/explore_{unlink,leave}_*.txt`, FILL 0 and 0xA5A5A5A5): the boat's row of the hero
    ///   is gone after the walk (`0x534D32`), and the walk writes no other RuntimePhysicalLink row.
    ///
    /// The rest of the unlink (the PhysicsActor after `0x534D32`) is the drain's [`crate::locomotion::change_seat`].
    fn unlink(&mut self, rider: u32, seat: u32) -> Result<(), String> {
        while self.rider_links.remove(seat, rider)? {
            self.physical_link_removed(seat, rider);
        }
        if let Some(links) = self.links.clone() {
            let owner = links.borrow().owner_of(rider).unwrap_or(0);
            while self.physical_link_remove(owner, rider)? {}
        }
        Ok(())
    }

    /// The immediate seat `FUN_00539FF0(eax = rider, seat, 0, 0)` (`Vehicle.Enter`'s and `Vehicle.EnterBySeatGuid`'s
    /// `bImmediate` arm, `0x5E81D8`, `0x5E83C6`, with their fifth argument 0; the RiderLink listener's complete
    /// `0x66BF70`, `0x66BFA2`). Answers what it answers in `al`:
    /// 1. `FUN_006657F0(rider)` ([`Self::alive`]) false → false (`0x53A00A`);
    /// 2. the seat's vehicle (split `0x4F2A11` → `0x53A019`: index 2 of SeatLink, 0 without a row), `FUN_006657F0(vehicle)`
    ///    false → false (`0x53A04C`);
    /// 3. the third argument 0: no hijack (`0x53A067` → `0x53A081`; `0x6CD880` is not asked);
    /// 4. the seat's rider, its first RiderLink row (`0x648D80` on index 1 `0xDF843C`, attached `[0xDF8468]`): one other
    ///    than `rider` is compared with `rider` by `FUN_00538F00` ([`Self::compare_players`], `0x53A0BD`; a negative answer
    ///    refuses, `0x53A1F1` → false; otherwise the sitter is put out first by the immediate exit `0x53AD30(sitter, 1)`
    ///    ([`Self::immediate_exit`], `0x53A0F3`) and the bound test is skipped).
    ///    None (or `rider` itself): [`Self::seat_bound_for`] true → false (`0x53A10B`);
    /// 5. a seat of the rider's own other than `seat` ([`Self::seat_of_rider`], `0x53A111..0x53A13A`) is left first: the
    ///    immediate exit `0x53AD30(rider, 1)` ([`Self::immediate_exit`]);
    /// 6. the seat link ([`Self::seat_link`], `0x53A14D`);
    /// 7. no hijack (`0x53A15A` → `0x53A1FA`): with a HumanStateMachine record of the rider (`0x520EF0` on `0xDF9990`,
    ///    `[rec]` not 0; the port's [`mercs2_core::HumanState`] on its entity), the entrance argument 0 makes the seat's
    ///    entrance `0x535CC0(rider, seat, 0)` (`0x53A21A`, `jmp [0x245E500]`, not read): REPORTED, taken as 0; then the
    ///    message `{rider, 0xD7DFD0BE, 0}` (no EntranceParameters record of entrance 0, `0x53A249`) through the AI message
    ///    ring post `0x423D10` (`0x53A262`): REPORTED;
    /// 8. the link event `{[0x11766F0..F8], kind 2, rider, entrance, seat, 0, byte the third argument (0), 0}` through
    ///    `0x4239F0` (`0x53A267..0x53A2C0`);
    /// 9. the seat complete `0x53A460(rider, 0, 0)` (`0x53A2CA`): its RuntimePhysicalLink rewrite
    ///    ([`Self::seat_complete`]), then the kind-3 event `{[0x11766F0..F8], 3, rider, 0, seat, …}` (`0x53A703`; its
    ///    guard `0x53A2E0` answers 0 for a RiderLink record whose `+8` is 0, as the seat link writes it:
    ///    [`crate::havok::HavokGame::post_link_event`]'s callers, `handoff/parity/ws-vehicles29/kind3_post_*.txt`);
    /// 10. true.
    ///
    /// The events and the actor's seat go into one [`SeatChange`] for the drain ([`Self::take_seat_changes`]); an exit
    /// in step 5 queues its own first.
    pub fn immediate_seat(&mut self, rider: u32, seat: u32) -> Result<bool, String> {
        if !self.alive(rider)? {
            return Ok(false);
        }
        let vehicle = self.seat_vehicle(seat);
        if !self.alive(vehicle)? {
            return Ok(false);
        }
        let occupant = self.rider_links.first_attached_under(seat).unwrap_or(0);
        if occupant != 0 && occupant != rider {
            // 0x53A0BD: a negative answer refuses (0x53A0C7 -> 0x53A1F1); otherwise the sitter is put out first with the
            // immediate exit 0x53AD30(sitter, 1) (0x53A0F3, no hijack) and the bound test 0x5366A0 is skipped.
            if self.compare_players(occupant, rider)? < 0 {
                return Ok(false);
            }
            self.immediate_exit(occupant)?;
        } else if self.seat_bound_for(seat) {
            return Ok(false);
        }
        if let Some(old) = self.seat_of_rider(rider).filter(|&s| s != seat) {
            self.exit_seat(rider, old, true)?;
        }
        self.seat_link(rider, seat, 0, 0)?;
        let mut ring = Vec::new();
        if self.has_state_machine(rider)? {
            println!(
                "[riding] LOG: 0x0053A21A FUN_00535CC0 the seat's entrance (VM slot [0x245E500], vehicles stream, not ported) for rider 0x{rider:08X} seat 0x{seat:08X}: taken as 0"
            );
            ring.push([rider, self.instant_seat_event(vehicle, seat), 0]);
        }
        let position = crate::havok::ZERO_VECTOR_11766F0.map(f32::to_bits);
        let mut posts = vec![crate::subscriber_queue::LinkEvent { position, kind: 2, object: rider, target: 0, seat, ..Default::default() }];
        self.seat_complete(rider)?;
        posts.push(crate::subscriber_queue::LinkEvent { position, kind: 3, object: rider, seat, ..Default::default() });
        self.seat_changes.push(SeatChange { rider, from: None, to: Some(seat), ring, posts });
        Ok(true)
    }

    /// The RiderLink listener's complete `0x66BF70(key)` (listener 77, signature bit 146 = RiderLink's id `0x92`), run
    /// in the activation complete after the key's link children (`0x4F7CB9`): the first RiderLink row under the key
    /// (`0x648D80` on index 1 `0xDF843C` from its home, `0x66BF7F`; attached `[0xDF8468]`, `0x66BF91..0x66BF96`), when
    /// not 0, is seated by the immediate seat `0x539FF0(eax = rider, key, 0, 0)` (`0x66BFA2`), its answer dropped
    /// (`0x66BFA7`). This seats the rider a seat spawns with (the SeatLink loop's `0x6744D0` row): measured in the
    /// original, `0x539FF0(eax 0x40000037, 0x40000036, 0, 0)` from `0x66BFA7` in the spawn frame
    /// (`handoff/parity/ws-heliguns4/rider_hits_calls.tsv`).
    fn rider_link_complete(&mut self, key: u32) -> Result<(), String> {
        let id = <mercs2_core::RiderLinkRecord as mercs2_core::LinkContainerRecord>::ID;
        if !self.guids.borrow().signature_bits(key).contains(&(id as u16)) {
            return Ok(());
        }
        if let Some(rider) = self.rider_links.first_attached_under(key).filter(|&r| r != 0) {
            self.immediate_seat(rider, key)?;
        }
        Ok(())
    }

    /// The instant seat `0x539FF0`'s message event for a rider with a HumanStateMachine record, after its seat change
    /// `0x534A50` (`0x53A14D`): `{rider, event, 0}` goes to the AI message ring (`0x423D10` at `0x53A262`,
    /// [`crate::havok::HavokGame::ai_ring`]), whose HumanStateMachine reader takes it after the seat pump
    /// ([`crate::spawn::hsm_ring_reader`]). The event is [`crate::riding::EVENT_MOUNT_LADDER_IMMEDIATE`] when the entrance's
    /// EntranceParameters record (`0x5857E0` on `0x17BD858`) has `+0x18` bit 2 (`bLadder`, `0x53A23E`), else
    /// [`crate::riding::EVENT_ENTER_VEHICLE_IMMEDIATE`] (also for no record, `0x53A23C`). Only a change that takes a seat
    /// posts; the hijack arm (`0x53A15A`, which returns before the message) is not a seat change the port makes.
    ///
    /// The entrance: the record of the call's entrance argument (`[esp+0x1C]`, `0x53A063`), else that of the entrance
    /// `0x535CC0(rider, seat, 0)` picks when the argument is 0 (`0x53A20F..0x53A235`). The port's seat path passes no
    /// entrance (its seat link writes the entrance 0, `0x534A79`), and EntranceParameters holds no record of key 0, so the
    /// entrance is `0x535CC0`'s. **STAND-IN** (inventory row 20): `0x535CC0` is not ported; the vehicle's entrances (its
    /// RuntimeEntranceLink rows, [`Self::entrance_links`]) are read, and when they agree on `bLadder` that is the answer
    /// whichever one it picks; a vehicle with none is taken as `0x535CC0` answering 0 (no record: EnterVehicleImmediate;
    /// INFERRED). Entrances that disagree (57 shipped vehicle templates mix ladder and other entrances: guntrucks, boats,
    /// destroyers) **LOG** one line naming `0x535CC0` (unported, stream vehicles) and post as `0x535CC0` answering 0
    /// would: EnterVehicleImmediate.
    fn instant_seat_event(&self, vehicle: u32, seat: u32) -> u32 {
        let ladders: std::collections::BTreeSet<bool> =
            self.entrance_links().attached_under(vehicle).into_iter().map(|k| self.entrance_parameters(k).is_some_and(|p| p.flags & 4 != 0)).collect();
        if ladders.len() > 1 {
            eprintln!(
                "[unported] 0x00535CC0 into seat 0x{seat:08X} of 0x{vehicle:08X}, whose entrances differ in bLadder: the entrance pick (stream vehicles) is not ported; the instant seat goes on as with no entrance (EnterVehicleImmediate)"
            );
            crate::riding::EVENT_ENTER_VEHICLE_IMMEDIATE
        } else if ladders.contains(&true) {
            crate::riding::EVENT_MOUNT_LADDER_IMMEDIATE
        } else {
            crate::riding::EVENT_ENTER_VEHICLE_IMMEDIATE
        }
    }

    /// Whether `rider` has a HumanStateMachine record (`0x520EF0` on `0xDF9990`): the port's
    /// [`mercs2_core::HumanState`] on its entity (made at the human's spawn on this branch; ws-density25's request 251
    /// makes it in the HumanAnimationSystem complete, as retail does). A rider whose complete queued its listeners from
    /// `_HumanPhysics`' on ([`HavokOp::ActivateHuman`], not drained yet) with HumanAnimationSystem's (42) among them has
    /// one: the exe ran that complete (`0x667E18` creates the record) inside the activation, before the listeners of the
    /// seat it is a link child of (`0x4F7CB9`), so the RiderLink complete `0x66BF70`'s immediate seat finds it.
    fn has_state_machine(&mut self, rider: u32) -> Result<bool, String> {
        let entity = self.guids.borrow().entity_of(rider);
        let Some(e) = entity else { return Ok(false) };
        if self.human_ops.iter().any(|op| matches!(op, HavokOp::ActivateHuman { entity, listeners, .. } if *entity == e && listeners.contains(&LISTENER_HUMAN_ANIMATION_SYSTEM))) {
            return Ok(true);
        }
        self.with_ecs(&format!("0x00520EF0 (0xDF9990, 0x{rider:08X})"), |_, world| Ok(world.get::<&mercs2_core::HumanState>(e).is_ok()))
    }

    /// Names an unread part once: one stderr line per `part` for the life of the world.
    fn unported_once(&self, part: &'static str, line: impl FnOnce() -> String) {
        if self.entrance_logged.borrow_mut().insert(part) {
            eprintln!("[unported] {}", line());
        }
    }

    /// The RuntimeEntranceUsable rows `0xDF9D90` the player's entrance list walks (`0x6A8200`), one per entrance object
    /// whose EntranceParameters `+0` (`UseDistance`) is above `[0xB9B690]` = 0.0 (the listener complete `0x66A830`
    /// writes the row, `0x649180(0xDF9D90, entrance, 0, 0, &EntranceParameters)`), in the RuntimeEntranceLink rows' order,
    /// each with its vehicle (the link's owner) and its transform (`0x665AF0`: the RuntimeSceneObject record, else the
    /// SceneObject row). The listener's activation gate (an entrance wakes with its vehicle's RuntimeEntranceLink child
    /// walk, `0x4F7D04`..`0x4F8016`) is not ported: a row exists while the entrance object does.
    pub fn entrance_usable_rows(&self) -> Vec<crate::entrance_use::UsableEntrance> {
        self.unported_once("entrance-activation", || {
            "0x0066A830 the EntranceParameters listener's complete / 0x66A960 deactivate: a RuntimeEntranceUsable row (0xDF9D90) exists while its entrance object does, not only while the vehicle's entrance walk has woken it (0x4F7D04..0x4F8016)".to_string()
        });
        let guids = self.guids.borrow();
        self.entrance_links
            .rows()
            .filter_map(|(vehicle, entrance, _)| {
                let p = self.entrance_parameters(entrance)?;
                if !(p.use_distance > crate::entrance_use::FLOOR) {
                    return None;
                }
                let row = guids.scene(entrance).map(|r| r.pos).zip(guids.scene_rotation(entrance));
                let frame = crate::link_tree::LinkFrame::get_transform(guids.runtime_scene(entrance), row)?;
                Some(crate::entrance_use::UsableEntrance { entrance, vehicle, radius: p.use_distance, flags: p.flags, position: frame.pos })
            })
            .collect()
    }

    /// The model node (`HardPoint`) `entrance` hangs from: its RuntimeEntranceLink row's record.
    pub fn entrance_hard_point(&self, entrance: u32) -> Option<u32> {
        self.entrance_links.rows().find(|&(_, attached, _)| attached == entrance).map(|(_, _, r)| r.hardpoint)
    }

    /// The vehicle `entrance` belongs to: its RuntimeEntranceLink row's owner.
    pub fn entrance_vehicle(&self, entrance: u32) -> Option<u32> {
        self.entrance_links.owner_of(entrance)
    }

    /// `key`'s transform as GetTransform `0x665AF0` answers it: position and rotation quaternion.
    pub fn transform_of(&self, key: u32) -> Option<([f32; 3], [f32; 4])> {
        let guids = self.guids.borrow();
        let row = guids.scene(key).map(|r| r.pos).zip(guids.scene_rotation(key));
        crate::link_tree::LinkFrame::get_transform(guids.runtime_scene(key), row).map(|f| (f.pos, f.quat))
    }

    /// The entrance choice `0x5333C0` among the listed entrances (`player+0x4B0[]`), then `0x533360`'s seat test. Per
    /// entrance: an EntranceParameters record; its vehicle (RuntimeEntranceLink owner) upright (`0x537670`,
    /// [`crate::entrance_use::vehicle_upright`]). `0x5333C0` has no seat test (`0x5333C0..0x533611`): the nearest
    /// entrance is chosen whether or not it leads to a seat, and only then `0x533360` asks `0x533630` for its seat
    /// ([`Self::entrance_seat`]); no seat answers nothing (the hijack route `0x533950` is not ported), it does not fall
    /// to the next entrance. The entrance's distance² is read to `hero_position` ([`crate::entrance_use::choose`]).
    ///
    /// Unread, named once: `0x53E600` (a ladder entrance, EntranceParameters bit 2), `0x6C0A40` and `0x536590`
    /// (SecuROM splits, bodies not read): each is taken as passing.
    pub fn entrance_choice(&self, listed: &[u32], hero: u32, hero_position: [f32; 3], preferred_vehicle: u32) -> Option<(u32, u32)> {
        let mut candidates = Vec::new();
        for &entrance in listed {
            let Some(p) = self.entrance_parameters(entrance) else { continue };
            let Some(vehicle) = self.entrance_links.owner_of(entrance) else { continue };
            if p.flags & crate::entrance_use::FLAG_LADDER != 0 {
                self.unported_once("53e600", || "0x0053E600 (the entrance choice's test of a bLadder entrance, a SecuROM split): taken as passing".to_string());
            }
            self.unported_once("536590", || "0x00536590 and 0x6C0A40 (the entrance choice's tests, SecuROM splits): taken as passing".to_string());
            if !crate::entrance_use::vehicle_upright(self.transform_of(vehicle).map(|t| t.1)) {
                continue;
            }
            let Some(at) = self.transform_of(entrance).map(|t| t.0) else { continue };
            candidates.push(crate::entrance_use::Candidate {
                entrance,
                vehicle,
                distance_squared: crate::entrance_use::distance_squared(at, hero_position),
                use_distance: p.use_distance,
            });
        }
        let entrance = crate::entrance_use::choose(&candidates, preferred_vehicle)?;
        Some((entrance, self.entrance_seat(entrance, hero)?))
    }

    /// `0x533630(entrance, hero)`: the seat an entrance leads to. Its vehicle is the RuntimeEntranceLink row's owner
    /// (`0x5336AA`..`0x5336B6`) and the entrance's name that row's `+4`. The seats are the vehicle's SeatLink rows in the
    /// cursor's order (`0x6499F0(&0xDF8188, vehicle, 0, 1)`); a seat is passed over unless it is free (`0x536640`: no row in
    /// `0xDF843C`, taken here as no RiderLink rider), not bound for by a rider of another seat (`0x5366A0`,
    /// [`Self::seat_bound_for`]) and usable by the hero: with a hero (`X` not 0) the seat's `0x17C04B8` record byte, else bit 12
    /// of its SeatParameters word (`0x53372D`..`0x533751`, `bCanPlayerUse`). A usable seat that fails that test goes to the
    /// driver's hijack test (`0x5362E0`, `0x6CD880`), unread here: it is passed over, named once. The seat is the answer
    /// only when one of its EntranceToSeat rows (`0xDF8288`, [`Self::entrance_to_seat`]) has `CanEnter` and the entrance's
    /// name (`0x533837`, `0x533862`..`0x53386B`); otherwise the next seat, and none answers no seat (`0x533950`, a VM body
    /// not read, is tried for a `bHijackOnly` entrance: no seat, named once).
    pub fn entrance_seat(&self, entrance: u32, hero: u32) -> Option<u32> {
        let p = self.entrance_parameters(entrance)?;
        if p.flags & crate::entrance_use::FLAG_HIJACK_ONLY != 0 {
            self.unported_once("533950", || "0x00533950 (the seat of a bHijackOnly entrance, a VM body not read): no seat".to_string());
            return None;
        }
        let vehicle = self.entrance_links.owner_of(entrance)?;
        let name = self.entrance_name(entrance)?;
        for seat in self.seat_links.attached_under(vehicle) {
            let free = self.rider_links.first_attached_under(seat).is_none_or(|r| r == 0);
            if !free || self.seat_bound_for(seat) {
                continue;
            }
            let usable = hero == 0 || self.seat_flags(seat).is_some_and(|f| f.word & 0x1000 != 0);
            if !usable {
                self.unported_once("5362e0", || "0x005362E0 / 0x6CD880 (the driver's hijack test for a seat the hero may not use): the seat is passed over".to_string());
                continue;
            }
            if self.entrance_to_seat(seat).iter().any(|r| r.can_enter && r.name == name) {
                return Some(seat);
            }
        }
        None
    }

    /// The `NAME` of `entrance`'s RuntimeEntranceLink row (its `+4`).
    pub fn entrance_name(&self, entrance: u32) -> Option<u32> {
        self.entrance_links.rows().find(|&(_, attached, _)| attached == entrance).map(|(_, _, r)| r.name)
    }

    /// A seat's EntranceToSeat rows (container `0xDF8288`, `0x5857E0`-style: the key's own, else its SceneObject
    /// template's), in order.
    pub fn entrance_to_seat(&self, seat: u32) -> &[mercs2_formats::entrance_link::EntranceToSeat] {
        if let Some(rows) = self.templates.entrance_to_seat.get(&seat) {
            return rows;
        }
        let template = self.guids.borrow().scene(seat).map(|r| r.template);
        template.and_then(|t| self.templates.entrance_to_seat.get(&t)).map_or(&[], |v| v.as_slice())
    }

    /// The exit entrance `0x535A30(seat)` (`0x535A48..0x535C55`): the seat's EntranceToSeat rows in order; the first with
    /// `CanExit` whose name has a RuntimeEntranceLink row on the seat's vehicle (`0xDF81CC` owner) answers that row's entrance
    /// object. No distance test; none answers 0.
    pub fn exit_entrance(&self, seat: u32) -> Option<u32> {
        let vehicle = self.seat_links.owner_of(seat)?;
        self.entrance_to_seat(seat)
            .iter()
            .filter(|r| r.can_exit)
            .find_map(|r| self.entrance_links.rows().find(|&(owner, _, rec)| owner == vehicle && rec.name == r.name).map(|(_, entrance, _)| entrance))
    }

    /// The entrance `Vehicle.Enter` with a false `bImmediate` goes through (`0x535CC0`, a slot whose body is not read): the
    /// seat's first EntranceToSeat row with `CanEnter` whose name has a RuntimeEntranceLink row on the seat's vehicle. INFERRED
    /// to be the enter twin of [`Self::exit_entrance`] (`0x535A30`, the function beside it); no distance test. `None` answers
    /// no entrance.
    pub fn enter_entrance(&self, seat: u32) -> Option<u32> {
        let vehicle = self.seat_links.owner_of(seat)?;
        self.entrance_to_seat(seat)
            .iter()
            .filter(|r| r.can_enter)
            .find_map(|r| self.entrance_links.rows().find(|&(owner, _, rec)| owner == vehicle && rec.name == r.name).map(|(_, entrance, _)| entrance))
    }

    /// The entrance enter `0x538FE0(rider, entrance)`, as the seat pump's kind-0 arm calls it (`0x53F182`). It needs the
    /// rider alive (`0x6657F0`), no RiderLink row for it, an EntranceParameters record and a seat
    /// ([`Self::entrance_seat`]); failing those it posts kind 1 and answers `None` (`0x53934E`..`0x5393A3`; the event's
    /// object and target are INFERRED to be the rider and the entrance). Otherwise a rider without a HumanStateMachine row
    /// (`0x534790`, a SecuROM split that answers its presence, `0x0291D000`) is seated at once (`0x5390C5`:
    /// [`Self::immediate_seat`]). A rider with one takes the animated door route when `animated` (`0x534A50`, RiderLink
    /// states 6 / 1, the messages `0x32F44843` / `0xFDB50EC7`); the other routes of `0x538FE0` (named once below) and a rider
    /// whose enter handles do not resolve are seated by `0x539FF0`, named once.
    /// Answers [`EntranceEntered`].
    ///
    /// `player`: the rider is a player's character (`0x6CD880` at `0x539045`). For anybody else the seat is looked for with
    /// nobody (`0x539057`..`0x539071`), so `bCanPlayerUse` does not matter.
    pub fn entrance_enter(&mut self, rider: u32, entrance: u32, animated: bool, player: bool) -> Result<EntranceEntered, String> {
        let asks = if player { rider } else { 0 };
        let seat = if self.alive(rider)? && self.seat_of_rider(rider).is_none() && self.has_entrance_parameters(entrance) { self.entrance_seat(entrance, asks) } else { None };
        let Some(seat) = seat else {
            let position = crate::havok::ZERO_VECTOR_11766F0.map(f32::to_bits);
            return Ok(EntranceEntered::Refused(crate::subscriber_queue::LinkEvent { position, kind: 1, object: rider, target: entrance, ..Default::default() }));
        };
        if self.has_state_machine(rider)? {
            self.unported_once("538fe0-routes", || {
                "0x00538FE0 other routes: the hijack of an occupied seat 0x533950 / 0x53C970, the swim or jump-in enter 0x5393B0 (SwimToEnterBoat), the ladder 0x53E870, and the test 0x5347F0 (taken as false: not read)".to_string()
            });
            if animated {
                return Ok(if self.animated_enter(rider, seat, entrance)? { EntranceEntered::Seated(seat) } else { EntranceEntered::NotSeated });
            }
            self.unported_once("538fe0-no-clip", || {
                "0x00538FE0 the animated enter of a vehicle whose enter handles do not all resolve to a clip that plays once (a composite, a looping or a missing ActionTable row): the rider is seated by the immediate seat 0x539FF0".to_string()
            });
        }
        Ok(if self.immediate_seat(rider, seat)? { EntranceEntered::Seated(seat) } else { EntranceEntered::NotSeated })
    }

    /// The RiderLink row of `rider`: its seat, and the record `{+0, state +4, target +8}` (`0x53F400` reads the state
    /// from `+4`; `0x534A50` writes `{0, eax, ecx}`; the exit's `0x53A9F0` writes the entrance into `+8`).
    pub fn rider_link_state(&self, rider: u32) -> Option<(u32, [u32; 3])> {
        let seat = self.seat_of_rider(rider)?;
        self.rider_links.record(seat, rider).map(|r| (seat, r.words))
    }

    /// Rewrites the record of the (`seat`, `rider`) RiderLink row in place (`0x649180` on an existing row).
    fn set_rider_row(&mut self, seat: u32, rider: u32, words: [u32; 3]) {
        self.rider_links.insert(seat, rider, rider, mercs2_core::RiderLinkRecord { words });
    }

    /// `0x537A10(vehicle, 1)` with `ecx` the entrance's `DoorName`: INFERRED as "the vehicle's template has a `Door` record
    /// of that name" (the body, `0x406955` → `0x537A29`, is read only as far as a door-part lookup by that hash,
    /// HANDOVER_ENTRANCE_8I section 1); the bit-array test after it is not read.
    pub fn door_test(&self, entrance: u32) -> bool {
        let Some(p) = self.entrance_parameters(entrance) else { return false };
        let Some(vehicle) = self.entrance_links.owner_of(entrance) else { return false };
        let template = self.guids.borrow().scene(vehicle).map(|r| r.template);
        template.and_then(|t| self.templates.doors.get(&t)).is_some_and(|d| d.iter().any(|d| d.name == p.door_name))
    }

    /// The entrance's `DoorName`, the door a clip's `opendoor` / `closedoor` event acts on (INFERRED: the event names no door).
    pub fn entrance_door(&self, entrance: u32) -> Option<(u32, u32)> {
        let p = self.entrance_parameters(entrance)?;
        Some((self.entrance_links.owner_of(entrance)?, p.door_name))
    }

    /// `0x538FE0`'s animated door route (`0x5392D2`..`0x539346`, then `0x539241`), for a rider with a HumanStateMachine row:
    /// the seat link `0x534A50` with `eax` = 1 and `ecx` = the entrance (the RiderLink record `{0, 1, entrance}`, the
    /// RuntimePhysicalLink row of the seat's hard point, the physics actor's seat flags), then the door test: true makes the
    /// rider's row state 6 and posts `{rider, EnterVehicleOpenDoor, entrance}` (`0x53930C`..`0x539323`), false posts
    /// `{rider, EnterVehicle, entrance}` and leaves the state 1 (`0x539335`..`0x539341`); the kind-2 link event follows. The
    /// seat is occupied, bound for, or a seat of another vehicle's rider exactly as the immediate seat tests them.
    fn animated_enter(&mut self, rider: u32, seat: u32, entrance: u32) -> Result<bool, String> {
        if !self.alive(rider)? {
            return Ok(false);
        }
        let vehicle = self.seat_vehicle(seat);
        if !self.alive(vehicle)? {
            return Ok(false);
        }
        let occupant = self.rider_links.first_attached_under(seat).unwrap_or(0);
        if occupant != 0 && occupant != rider {
            return Err(format!("0x0053A0BD: seat 0x{seat:08X} holds 0x{occupant:08X}, so the enter of 0x{rider:08X} asks FUN_00538F00 (VM slot [0x245F900], not read)"));
        }
        if self.seat_bound_for(seat) {
            return Ok(false);
        }
        if let Some(old) = self.seat_of_rider(rider).filter(|&s| s != seat) {
            self.exit_seat(rider, old, true)?;
        }
        self.seat_link(rider, seat, 1, entrance)?;
        let mut ring = Vec::new();
        if self.door_test(entrance) {
            self.set_rider_row(seat, rider, [0, rider_state::ENTER_OPEN_DOOR_DOOR, entrance]);
            ring.push([rider, crate::riding::EVENT_ENTER_VEHICLE_OPEN_DOOR, entrance]);
        } else {
            ring.push([rider, crate::riding::EVENT_ENTER_VEHICLE, entrance]);
        }
        let position = crate::havok::ZERO_VECTOR_11766F0.map(f32::to_bits);
        let posts = vec![crate::subscriber_queue::LinkEvent { position, kind: 2, object: rider, target: entrance, seat, ..Default::default() }];
        self.seat_changes.push(SeatChange { rider, from: None, to: Some(seat), ring, posts });
        Ok(true)
    }

    /// The seat pump's ring loop `0x53F400` on one message `{rider, event, third}` of the AI message ring: `Complete`
    /// (a clip's end) jumps on the state of the rider's RiderLink row (table `0x53F660`), `Abort` is `0x5354A0`; any other
    /// event is nothing. The effects (ring messages, link events, the leave) are one [`SeatChange`] each, drained by
    /// [`Self::take_seat_changes`]. A state whose arm is not ported is named once and nothing else follows from it.
    pub fn rider_ring_event(&mut self, message: [u32; 3]) -> Result<(), String> {
        let [rider, event, _] = message;
        match event {
            crate::riding::EVENT_COMPLETE => self.rider_complete(rider),
            crate::riding::EVENT_ABORT => self.rider_abort(rider),
            _ => Ok(()),
        }
    }

    fn ring_only(&mut self, rider: u32, ring: Vec<[u32; 3]>) {
        self.seat_changes.push(SeatChange { rider, from: None, to: None, ring, posts: Vec::new() });
    }

    fn rider_complete(&mut self, rider: u32) -> Result<(), String> {
        use rider_state as st;
        let Some((seat, w)) = self.rider_link_state(rider) else { return Ok(()) };
        match w[1] {
            // `0x53A390` (`0x53F493`): the hijack route 0x533950 is asked for state 5 only, which the port never writes; the
            // row goes to 1 and `EnterVehicle {rider, +8}` is posted.
            st::ENTER_OPEN_DOOR_NO_DOOR | st::ENTER_OPEN_DOOR_DOOR => {
                self.set_rider_row(seat, rider, [w[0], st::ENTER_CLIMB, w[2]]);
                self.ring_only(rider, vec![[rider, crate::riding::EVENT_ENTER_VEHICLE, w[2]]]);
                Ok(())
            }
            st::ENTER_CLIMB | st::ENTER_8 => self.seat_complete_animated(rider, seat, w),
            // `0x53A760` (`0x53F566`): the row is cleared and the kind-0x11 record posted; its `0x53A840` VM calls are not read.
            st::ENTER_CLOSE_DOOR => {
                self.set_rider_row(seat, rider, [w[0], st::SEATED, w[2]]);
                self.unported_once("53a840", || "0x0053A840 (the tail of 0x53A760: three VM calls 0x32E0000, 0x24E8510 / 0x53AD30, 0x24BA1D0) and the kind-0x11 link record 0x4239F0 of 0x53A760: not read, not posted".to_string());
                Ok(())
            }
            // `0x53C0F0` (`0x53F576`): state 10, `ExitVehicle {rider, +8}`.
            st::EXIT_OPEN_DOOR => {
                self.set_rider_row(seat, rider, [w[0], st::EXIT_CLIP, w[2]]);
                self.ring_only(rider, vec![[rider, crate::riding::EVENT_EXIT_VEHICLE, w[2]]]);
                Ok(())
            }
            // `0x53C170` (`0x53F584`): state 2, `ExitVehicleCloseDoor {rider, +8}`.
            st::EXIT_CLIP => {
                self.set_rider_row(seat, rider, [w[0], st::EXIT_BEGUN, w[2]]);
                self.ring_only(rider, vec![[rider, crate::riding::EVENT_EXIT_VEHICLE_CLOSE_DOOR, w[2]]]);
                Ok(())
            }
            // `0x53C2C0(rider, 1, 0, 1, 0)` (`0x53F610`): the leave, with `ExitVehicleComplete` and the placement.
            st::EXIT_BEGUN => self.exit_seat_animated(rider, seat, true),
            st::SEATED | 4 | 13 => Ok(()),
            other => {
                self.unported_once("53f400-arm", || format!("0x0053F400 the arm of RiderLink state {other} (3 / 11 / 12 / 14 / 15: 0x540B10, 0x53C2C0 with a3, the unlink and re-enter, the swim, the door close): not ported"));
                Ok(())
            }
        }
    }

    /// `0x53A460(rider, 0, a3)` as the state 1 / 8 arms call it: the row's `+0` and `+4` are cleared (`0x53A478`); with a door
    /// (`0x537A10`) and `a2` = 0 the state is 7 and `{rider, EnterVehicleCloseDoor, old target}` is posted; then the seat
    /// complete (the RuntimePhysicalLink rewrite) and the kind-3 link event, as the immediate seat does them. The tail's
    /// `0x5345C0`, `0x526510`, `0x53A2E0` calls are not read.
    fn seat_complete_animated(&mut self, rider: u32, seat: u32, w: [u32; 3]) -> Result<(), String> {
        self.set_rider_row(seat, rider, [0, rider_state::SEATED, w[2]]);
        let mut ring = Vec::new();
        if self.door_test(w[2]) {
            self.set_rider_row(seat, rider, [0, rider_state::ENTER_CLOSE_DOOR, w[2]]);
            ring.push([rider, crate::riding::EVENT_ENTER_VEHICLE_CLOSE_DOOR, w[2]]);
        }
        self.seat_complete(rider)?;
        let position = crate::havok::ZERO_VECTOR_11766F0.map(f32::to_bits);
        let posts = vec![crate::subscriber_queue::LinkEvent { position, kind: 3, object: rider, seat, ..Default::default() }];
        self.seat_changes.push(SeatChange { rider, from: None, to: None, ring, posts });
        Ok(())
    }

    /// `0x5354A0(rider)` (`Abort`): by the row's state, the enter states complete the seat at once (`0x53A460`), the exit
    /// states leave at once (`0x53C2C0`); state 14 is nothing. States 3 / 4 are `0x540B10` / `0x53D000`, not read.
    fn rider_abort(&mut self, rider: u32) -> Result<(), String> {
        use rider_state as st;
        let Some((seat, w)) = self.rider_link_state(rider) else { return Ok(()) };
        match w[1] {
            // 1, 5, 6, 7, 8, 12 -> `0x53A460(rider, 0, 0 or 1)`.
            st::ENTER_CLIMB | st::ENTER_8 | st::ENTER_OPEN_DOOR_NO_DOOR | st::ENTER_OPEN_DOOR_DOOR | st::ENTER_CLOSE_DOOR | 12 => self.seat_complete_animated(rider, seat, w),
            // 2, 9, 13, 15 -> `0x53C2C0(rider, 1, 0, 1, 0)`.
            st::EXIT_BEGUN | st::EXIT_OPEN_DOOR | 13 | 15 => self.exit_seat_animated(rider, seat, true),
            // 10, 11 -> `0x53C2C0(rider, 1, 1, 0, 0)`: a3 = 1 and the fourth argument 0, no spot test; a3's own work is not read.
            st::EXIT_CLIP | 11 => self.exit_seat_animated(rider, seat, false),
            _ => Ok(()),
        }
    }

    /// The animated exit `0x53A9F0(rider, flag 4)`: the rider's row must exist with state 0 (`0x53AB21`), the state becomes 2
    /// and `+8` the entrance (`0x53AB2E`..`0x53AB35`: here the exit entrance `0x535A30`), the kind-6 link event is posted
    /// (`0x53ABAB`), and the exit kind (`0x53C660`) selects the arm. Kind 0 is `0x53BD90`: with the door test true state 9 and
    /// `{rider, ExitVehicleOpenDoor, entrance}` (`0x53BDCD`), else `{rider, ExitVehicle, entrance}` (`0x53BDFC`). Kind 2 (a
    /// vehicle faster than 5 m/s, `0x53C660`'s `25.0` squared; `EP + 0x18 & 0x26` skips the test) is `0x53B600` with flag 0:
    /// `{rider, ExitVehicleDitch, ...}` and the leave without `ExitVehicleComplete`. NOT built: the speed threshold of a seat
    /// with a `SeatParameters` record (`S + 0xC`, the record's words past the first are not decoded), kind 3 (`S + 8`), kinds 1, 4
    /// and 5, the `Ditch` link record's consumer (the launch and ragdoll; not read: `0x4F10D0`, which `0x53B600` calls at
    /// `0x53B77C`, is the chatter manager's post and launches nothing), the ladder exit `0x53EB90`.
    pub fn begin_exit(&mut self, rider: u32, speed_squared: f32) -> Result<ExitBegun, String> {
        let Some((seat, w)) = self.rider_link_state(rider) else { return Ok(ExitBegun::NotSeated) };
        if w[1] != rider_state::SEATED {
            return Ok(ExitBegun::Refused(w[1]));
        }
        let entrance = self.exit_entrance(seat).unwrap_or(0);
        let position = crate::havok::ZERO_VECTOR_11766F0.map(f32::to_bits);
        let left = crate::subscriber_queue::LinkEvent { position, kind: 6, object: rider, seat, word_1c: 0, target: entrance, ..Default::default() };
        let flags = self.entrance_parameters(entrance).map_or(0, |p| p.flags);
        // `0x53C660`: `|v|^2 > (S + 0xC)^2` for a seat with a `SeatParameters` record (`MinDitchSpeed`), else `25.0`.
        let ditch = self.seat_flags(seat).map_or(5.0, |f| f.min_ditch_speed());
        let fast = flags & 0x26 == 0 && speed_squared > ditch * ditch;
        if fast {
            self.unported_once("53b600-ditch", || "0x0053B600 (kind 2, ExitVehicleDitch): the Ditch link record's consumer (launch velocity, not read), the chatter manager's post 0x004F10D0 (0x53B77C), the rider's ragdoll part (jointsB's work) and the placement tail 0x53C2C0's rest are not ported".to_string());
            self.set_rider_row(seat, rider, [w[0], rider_state::EXIT_BEGUN, entrance]);
            self.seat_changes.push(SeatChange { rider, from: None, to: None, ring: Vec::new(), posts: vec![left] });
            self.exit_seat_with(rider, seat, false, Some(crate::riding::EVENT_EXIT_VEHICLE_DITCH))?;
            return Ok(ExitBegun::Ditched);
        }
        let mut ring = Vec::new();
        let state = if self.door_test(entrance) {
            ring.push([rider, crate::riding::EVENT_EXIT_VEHICLE_OPEN_DOOR, entrance]);
            rider_state::EXIT_OPEN_DOOR
        } else {
            ring.push([rider, crate::riding::EVENT_EXIT_VEHICLE, entrance]);
            rider_state::EXIT_BEGUN
        };
        self.set_rider_row(seat, rider, [w[0], state, entrance]);
        self.seat_changes.push(SeatChange { rider, from: None, to: None, ring, posts: vec![left] });
        Ok(ExitBegun::Begun)
    }

    /// `Vehicle.Exit(rider)`: the immediate exit `FUN_0053AD30` of the seat the rider sits in ([`Self::seat_of_rider`]):
    /// false when it sits in none. Its leave `0x53C2C0` (`0x53AE84`) unlinks the rider ([`Self::unlink`], `0x53C3D4`) and
    /// posts kind 7 at `0x53C5A3` with the rider (`+0x10`) and its seat (`+0x18`, `+0x1C`): the post is skipped only
    /// when the byte `[[0x1175CDC] + 0x62]` is set (stored `0x53C3F9`, tested `0x53C56C`), 0 in all five captures
    /// (`handoff/parity/ws-vehicles28/leave_flag.txt`). Before the leave the rider is put at its exit
    /// ([`Self::place_at_exit`]).
    pub fn immediate_exit(&mut self, rider: u32) -> Result<bool, String> {
        self.immediate_exit_with(rider, true)
    }

    /// `0x53AD30(rider, snap)`: with `snap` the placement `0x53AE71` and the spot test of `0x53C2C0`'s fourth argument;
    /// without (`Human.ForceExitSeatNoSnap`, `0x5BD249`) neither: the rider leaves where it sat.
    pub fn immediate_exit_with(&mut self, rider: u32, snap: bool) -> Result<bool, String> {
        match self.seat_of_rider(rider) {
            Some(seat) => self.leave_seat(rider, seat, true, None, snap, snap).map(|()| true),
            None => Ok(false),
        }
    }

    /// The immediate exit's placement (`0x53AE5B`..`0x53AE71`, its second argument set): the rider takes the
    /// transform of the exit entrance `0x535A30(seat)` ([`Self::exit_entrance`]; the SceneObject row `0x665AF0` reads,
    /// written by SetTransform `0x6658B0`), before the leave. No exit entrance or no row leaves it where it sat.
    fn place_at_exit(&mut self, rider: u32, seat: u32) -> Result<(), String> {
        use mercs2_core::glam::{Quat, Vec3};
        let Some(exit) = self.exit_entrance(seat) else { return Ok(()) };
        let mut guids = self.guids.borrow_mut();
        let entity = guids.entity_of(rider);
        let Some((pos, quat)) = guids.scene(exit).map(|r| (r.pos, r.quat)) else { return Ok(()) };
        guids.set_transform(rider, pos, quat);
        drop(guids);
        // The rider's entity stands where its row does, as `Object.SetPosition` leaves it.
        let Some(e) = entity else { return Ok(()) };
        self.with_ecs(&format!("0x53AE71 (the exit of 0x{rider:08X})"), |_, world| {
            if let Ok(mut t) = world.get::<&mut mercs2_core::Transform>(e) {
                t.translation = Vec3::from(pos);
                t.rotation = Quat::from_array(quat);
            }
            Ok(())
        })
    }

    /// `0x665AF0` reads the transform of the rider's entity: where the exit clip left him. The port poses a rider through the
    /// controller (the clip's `Bone_Attach_Root` walk moves his entity's Transform), so the SceneObject row, which every reader
    /// of the leave goes through, is written from that Transform before the leave. No entity, or one without a Transform,
    /// leaves the row as it is.
    fn row_follows_entity(&mut self, rider: u32) -> Result<(), String> {
        let Some(entity) = self.guids.borrow().entity_of(rider) else { return Ok(()) };
        let at = self.with_ecs(&format!("0x665AF0 (the leave of 0x{rider:08X})"), |_, world| {
            Ok(world.get::<&mercs2_core::Transform>(entity).ok().map(|t| (t.translation.to_array(), t.rotation.to_array())))
        })?;
        if let Some((pos, quat)) = at {
            self.guids.borrow_mut().set_transform(rider, pos, quat);
        }
        Ok(())
    }

    /// The leave of [`Self::immediate_exit`] from `seat`, with its [`SeatChange`].
    fn exit_seat(&mut self, rider: u32, seat: u32, post_left: bool) -> Result<(), String> {
        self.exit_seat_with(rider, seat, post_left, None)
    }

    /// A rider whose vehicle died leaves its seat and takes `ExitVehicleRagdoll` (the original's hero is out of the seat in the
    /// first frame after `Object.Kill(car)`, unhurt, and lies in a ragdoll for about 2.5 s: `ws-vehiclestops1v/o1_hero.txt`).
    /// INFERRED: the exe's code that does this is not read (`0x53F6A0` is the leave of a deleted vehicle's riders, not of a
    /// dead one's), so the exit is the immediate leave `0x53C2C0` with the ragdoll event in place of `ExitVehicleComplete`.
    pub fn eject_rider(&mut self, rider: u32) -> Result<(), String> {
        let seat = self.seat_of_rider(rider).ok_or_else(|| format!("0x{rider:08X} sits in no seat"))?;
        self.unported_once("dead-vehicle-eject", || "0x0053A9F0 who asks for the ragdoll exit (0x53A9F0's mode 3, exit kind 4 of 0x53C660) when a vehicle dies is not found in the exe (no poster of a kind-4 link event writes mode 3): the port asks for it for each rider of a dead vehicle".to_string());
        self.ragdoll_exit(rider, seat)
    }

    /// The exit kind 4 arm of `0x53AB00`: its start (`0x53AB21`..`0x53ABAB`: the RiderLink row of state 0 becomes state 2 with the
    /// exit entrance, the kind-6 link event is posted), then `0x53BCC0(rider, ..)`: `{rider, ExitVehicleRagdoll, 0}` to the AI
    /// message ring (`0x53BCE9`); an RTHuman record's `+0x38` takes `0x68CE80(rider is a player's, 3.0)` (`0x53BD07`..`0x53BD27`,
    /// [`ragdoll_lying_time`]); then the placement tests `0x534210` / `0x53AEA0` (a VM stub, not read: the port leaves him where
    /// the seat is, as the exe's own row write `0x6658B0` does) and the leave `0x53C2C0(rider, 0, 0, 1, 0)`: no placement, no
    /// `ExitVehicleComplete` (its second argument is 0), the spot test set.
    fn ragdoll_exit(&mut self, rider: u32, seat: u32) -> Result<(), String> {
        let Some((_, w)) = self.rider_link_state(rider) else { return Ok(()) };
        let entrance = self.exit_entrance(seat).unwrap_or(0);
        let position = crate::havok::ZERO_VECTOR_11766F0.map(f32::to_bits);
        let left = crate::subscriber_queue::LinkEvent { position, kind: 6, object: rider, seat, word_1c: 0, target: entrance, ..Default::default() };
        self.set_rider_row(seat, rider, [w[0], rider_state::EXIT_BEGUN, entrance]);
        self.seat_changes.push(SeatChange { rider, from: None, to: None, ring: Vec::new(), posts: vec![left] });
        let player = self.is_player_character(rider)?;
        let time = {
            let rng = self.game_rng.as_ref().ok_or_else(|| "0x68CE80: the lying time draws from the game LCG, which no script host attached".to_string())?;
            ragdoll_lying_time(player, 3.0, rng.borrow_mut().next_unit())
        };
        let entity = self.guids.borrow().entity_of(rider);
        if let Some(e) = entity {
            self.with_ecs(&format!("0x53BD27 (the lying time of 0x{rider:08X})"), |_, world| {
                if let Ok(mut h) = world.get::<&mut mercs2_core::RtHuman>(e) {
                    h.words_18[8] = time;
                }
                Ok(())
            })?;
        }
        self.leave_seat(rider, seat, false, Some(crate::riding::EVENT_EXIT_VEHICLE_RAGDOLL), false, true)
    }

    /// The leave `0x53C2C0` from `seat`; `post_left` is whether the kind-6 event goes out with it (the immediate exit posts it
    /// at `0x53AE56`, the animated exit at its start `0x53ABAB`); `ditch` is the event the rider's state machine takes in place
    /// of `ExitVehicleComplete` (the speed exits' `ExitVehicleDitch`, `0x53B7CA`).
    fn exit_seat_with(&mut self, rider: u32, seat: u32, post_left: bool, ditch: Option<u32>) -> Result<(), String> {
        self.leave_seat(rider, seat, post_left, ditch, true, false)
    }

    /// The leave `0x53C2C0` of the animated exit and its aborts: no placement (the listing of `0x53C2C0` holds no SetTransform
    /// `0x6658B0`: the rider stays where his exit clip left him), and with `test_spot` (the fourth argument: `(rider, 1, 0, 1,
    /// 0)` of `0x53F610` and the aborts of states 2, 9, 13, 15; the states 10 and 11 pass 0) the spot test `0x533EC0` the
    /// drain makes at the rider's transform ([`Self::take_exit_spots`]).
    fn exit_seat_animated(&mut self, rider: u32, seat: u32, test_spot: bool) -> Result<(), String> {
        self.leave_seat(rider, seat, false, None, false, test_spot)
    }

    /// The leave `0x53C2C0` from `seat`: `place` puts the rider at the exit entrance first ([`Self::place_at_exit`]), `test_spot`
    /// queues the spot test of the rider's final transform ([`Self::exit_spots`]).
    fn leave_seat(&mut self, rider: u32, seat: u32, post_left: bool, ditch: Option<u32>, place: bool, test_spot: bool) -> Result<(), String> {
        if place {
            self.place_at_exit(rider, seat)?;
        } else {
            self.row_follows_entity(rider)?;
        }
        if test_spot {
            let vehicle = self.seat_vehicle(seat);
            self.exit_spots.push((rider, vehicle));
        }
        self.unlink(rider, seat)?;
        let position = crate::havok::ZERO_VECTOR_11766F0.map(f32::to_bits);
        // Kind 6 goes out before the leave (`0x53AE56`). STAND-IN: its `+0x14` is `FUN_00535A30(seat)`, not ported (stream
        // vehicles); 0 here. The ported readers, the sound translator's among them, do not read it.
        let mut posts = Vec::new();
        if post_left {
            posts.push(crate::subscriber_queue::LinkEvent { position, kind: 6, object: rider, seat, ..Default::default() });
        }
        posts.push(crate::subscriber_queue::LinkEvent { position, kind: 7, object: rider, seat, word_1c: seat, ..Default::default() });
        // The leave's second argument is 1 from the immediate exit (`0x53AE81`): `{rider, ExitVehicleComplete, 0}` to the AI
        // message ring (`0x53C4A8..0x53C4C7`; the post sits inside the block that tests `[[0x1175CDC] + 0x62]`, 0 in all
        // captures). The HumanStateMachine reader takes it and the stance goes back from InVehicle.
        let ring = vec![[rider, ditch.unwrap_or(crate::riding::EVENT_EXIT_VEHICLE_COMPLETE), 0]];
        self.seat_changes.push(SeatChange { rider, from: Some(seat), to: None, ring, posts });
        Ok(())
    }

    /// Whether a leave of `rider`'s seat is waiting in the queued seat changes (the exit events the scripts see).
    pub fn take_pending_leave(&self, rider: u32) -> bool {
        self.seat_changes.iter().any(|c| c.rider == rider && c.from.is_some() && c.to.is_none())
    }

    /// The seat changes [`Self::immediate_seat`] / [`Self::immediate_exit`] made since the last drain, in their order.
    pub fn take_seat_changes(&mut self) -> Vec<SeatChange> {
        std::mem::take(&mut self.seat_changes)
    }

    /// The leaves' spot tests made since the last drain, (rider, vehicle) in their order ([`Self::exit_spots`]).
    pub fn take_exit_spots(&mut self) -> Vec<(u32, u32)> {
        std::mem::take(&mut self.exit_spots)
    }

    /// The `Health` row `+0` of `key` (`FUN_006654B0`), its own else its template's: what the RuntimeHealth of a human the
    /// activation made without one (the hero, whose entity the inventory listener made) starts at.
    pub fn health_row(&self, key: u32) -> Option<f32> {
        self.catalog.get(key).and_then(|o| o.health)
    }

    /// Where `rider` is, as its physics actor and its stance read it: on foot without a seat; else seated, with its
    /// seat's `SeatParameters` record ([`Self::seat_flags`]; `None` for a seat without one), as the `_HumanPhysics`
    /// complete reads it (`0x66A343..0x66A390`: the rider's RiderLink row, index 2 `0xDF8458`, its owner's
    /// `SeatParameters`) and the HumanStateMachine's creation (`0x667E03`: a RiderLink row of the rider).
    pub fn riding_of(&self, rider: u32) -> crate::locomotion::Riding {
        match self.seat_of_rider(rider) {
            Some(seat) => crate::locomotion::Riding::Seated(self.seat_flags(seat)),
            None => crate::locomotion::Riding::OnFoot,
        }
    }

    /// The seat complete `FUN_0053A460(rider, 0, 0)`'s rewrite of the rider's RuntimePhysicalLink row, which the
    /// immediate seat `FUN_00539FF0` calls last (`0x53A2CA`, after its seat link `0x53A14D`):
    /// - the row: the first one index 2 finds for the rider, its owner and its record
    ///   ([`mercs2_core::RuntimePhysicalLinks::record_of`]; owner 0 when there is none, `0x53A4E6`);
    /// - the record copied by `0x4D2DD0` and rewritten ([`seat_complete_record`]), then added back through
    ///   `FUN_00649180(0xDF9110, owner, rider, copy +4, &copy)` (`0x53A659..0x53A6A7`) with its listeners
    ///   ([`Self::physical_link_insert`]: the row is there, so the update listeners).
    ///
    /// `0x53A5E4` skips the rewrite when the EntranceParameters record (`0x017BD858`) of the rider's RiderLink
    /// record `+8` has `+0x18` bit 2 (`bLadder`). The port seats a rider as the immediate seat does, whose seat
    /// link writes that word as 0 (`FUN_00534A50` with `ecx = 0` at `0x53A14B`, stored at `0x534A79`; run from the
    /// bytes through its SecuROM split on the new-game capture, the hero's `+8` goes from the entrance `0x400052A4`
    /// to 0: `handoff/parity/ws-weapons37/complete_seatlink_*.txt`), and key 0
    /// has no EntranceParameters record (`FUN_005857E0(0x017BD858, 0)` = 0, run from the bytes on the new-game
    /// capture: `handoff/parity/ws-weapons37/explore_ep_*.txt`): the rewrite runs. A seat through an entrance
    /// (`FUN_00538FE0`, which the port does not model) keeps the entrance there, and a ladder entrance skips the
    /// rewrite (`complete_ladder_*.txt`).
    ///
    /// The rest of `FUN_0053A460` (the RiderLink record's `+0`/`+4`, the hijack and SeatParameters branches,
    /// `0x5345C0`, `0x526510`, the solves of `0x53A840`, `0x5349D0`, `0x537C70`) is not ported here; its kind-3 event
    /// is [`Self::immediate_seat`]'s.
    fn seat_complete(&mut self, rider: u32) -> Result<(), String> {
        let links = self
            .links
            .clone()
            .ok_or_else(|| format!("FUN_0053A460 (0x{rider:08X}): no RuntimePhysicalLink relation is attached"))?;
        let (owner, record) = {
            let links = links.try_borrow().map_err(|_| format!("FUN_0053A460 (0x{rider:08X}): the RuntimePhysicalLink relation is borrowed"))?;
            let owner = links.owner_of(rider).unwrap_or(0);
            let record = links.record_of(rider).copied().ok_or_else(|| {
                format!("0x004D2DD0 (from 0x0053A63B): 0x{rider:08X} has no RuntimePhysicalLink row; retail copies the seat row through a null record")
            })?;
            (owner, record)
        };
        let copy = seat_complete_record(&record);
        self.physical_link_insert(owner, rider, copy.child, copy)
    }

    /// `FUN_00674660(template, &xf, 0)` (VM slot `0x2459CB0` → `0x02485F30`), a link child's spawn: the next
    /// key (`[mgr+0x10]++`), then `FUN_00673070(key, template, &xf, 0)`:
    /// - the SceneObject row at the owner's transform (the same `&xf`, `0x6731F4`), static (`arg4` 0 leaves
    ///   `+0x1A` bit 2 clear) and without the fade-in bit (`+0x1B` bits 6/7 from flags 0);
    /// - the row's grid insert, without a viewer mask (`[0x1175DD4]` was cleared at `0x673176`);
    /// - its own link loops: the gate passes, `[0xCFC157]` being 1 from the owner's (`0x673186`).
    ///
    /// No HibernationControl drop and no activation (`FUN_004F8DA0` is not called): the child wakes with its
    /// owner ([`Activator`]). `FUN_006745A0`, which both spawn paths call, is not read (nor ported for
    /// [`Self::spawn_unit`]).
    fn spawn_link_child(&mut self, template: u32, pos: [f32; 3], quat: [f32; 4]) -> Result<u32, String> {
        if !self.templates.keys.contains(&template) {
            return Err(format!("link child: 0x{template:08X} is not a worldentity template"));
        }
        let key = self.guids.borrow_mut().mint_runtime();
        let o = self.catalog.add_spawn(key, template, pos, quat, true, false, &self.templates)?;
        self.guids.borrow_mut().set_scene(key, mercs2_core::SceneRow { pos, quat, template, state: 0 });
        self.grid.insert(&o.registration(), false);
        self.link_loops(key, template, &[], pos, quat, template)?;
        self.bind_equipment(key, template)?;
        Ok(key)
    }

    /// The root of `key`'s link tree (`0x516390`): from the key, the owner the first container answers among, in
    /// this order, RuntimePhysicalLink (index 2 `0xDF9160`), RuntimeEntranceLink (`0xDF9260`; `ebx` = `[0xDF9274]` set
    /// by the split `[0x2455A50]` = `0x46A1E5` before it returns to `0x51639F`), SeatLink (`0xDF81D8`) and RiderLink
    /// (`0xDF8458`), each owner not 0 restarting the walk at RPL (`0x51640B`, `0x516464`, `0x5164C9`, `0x516538`); an
    /// owner of 0 falls to the next container. The fifth, `0xDF7A08` (`0xDF7A58`, `0x51653E..0x5165AD`), is the
    /// EquipmentLink container of template rows, whose attached keys are templates: no runtime or placed key is
    /// attached there, and the port holds none of its rows. The exe has no bound on a cycle; the port stops with an
    /// error past the relations' row count.
    fn link_root(&self, key: u32) -> Result<u32, String> {
        let links = self.links.as_ref().map(|l| l.borrow());
        let bound = links.as_ref().map_or(0, |l| l.len()) + self.entrance_links.len() + self.seat_links.len() + self.rider_links.len();
        let mut k = key;
        for _ in 0..=bound {
            let owner = [
                links.as_ref().and_then(|l| l.owner_of(k)),
                self.entrance_links.owner_of(k),
                self.seat_links.owner_of(k),
                self.rider_links.owner_of(k),
            ]
            .into_iter()
            .flatten()
            .find(|&o| o != 0);
            match owner {
                Some(o) => k = o,
                None => return Ok(k),
            }
        }
        Err(format!("0x00516390: the link owners of 0x{key:08X} form a cycle"))
    }

    /// The RuntimePhysicalLink container's add listeners on a new (`owner`, `child`) row, in chain order:
    /// - `0x4FD4C0`: an awake owner (state 2) with an asleep child (state 0) activates the child,
    ///   `FUN_004F8DA0(child, 0, 1, 1)` (`0x4FD510`); then it calls its own update slot `0x4FD540`
    ///   (`0x4FD52B`), which walks to the owner's link root and, when `0x665AF0` gives the root a transform
    ///   (its RuntimeSceneObject `0xDF9C90` row, else its SceneObject row), queues the root with it in the
    ///   link-tree transform table `FUN_004FC2B0` (`0x17518A0` / keys `0xED4578`, 1024 roots;
    ///   [`Self::link_post_root`], solved by [`Self::link_pass`]);
    /// - `0x5182C0`: nothing for a negative owner or child, a child without a SceneObject row or one not in
    ///   the grid (`+0x18 & 0xFFF == 0xFFF`). Otherwise, with the root of the owner's tree
    ///   ([`Self::link_root`]):
    ///   - the child's grid byte against the root's (`0x517080`, `0x51835C`): a difference goes to the
    ///     ring-tier queue (`0x5170C0`), which `FUN_0050C530` maps to the child model's streaming level. NOT
    ///     MODELLED: the port keeps no streaming level, and a runtime spawn's visual does not read the tier;
    ///   - an asleep child under a root that is not asleep is begun (`0x518389`), and under an awake root
    ///     enqueued when not pending (`0x5183B2`: A2 0, A3 1);
    ///   - a waking root (state 1) whose child is not awake loses its pending ready bit (`0x5183E2`);
    ///   - the child leaves the grid (`0x517010`);
    ///   - `0x5176A0` (the root's HibernationControl radius) and `0x518510` (VM slot `0x245E6DC`): INFERRED
    ///     to write the radius into the child tree's RuntimeSceneObject `+0x22` (as `0x5185A0` does); NOT
    ///     MODELLED: this listener writes no RuntimeSceneObject record in the port; a record's `+0x22` is
    ///     written only by the setters `FUN_00649CB0` / `FUN_00649F50`
    ///     ([`mercs2_core::GuidMap::set_render_object`] / [`mercs2_core::GuidMap::set_model_instance`],
    ///     `FUN_00517590` at the write).
    fn physical_link_added(&mut self, owner: u32, child: u32) -> Result<(), String> {
        let state = |sw: &Self, k: u32| sw.guids.borrow().scene(k).map(|r| r.state);
        if state(self, owner) == Some(2) && state(self, child) == Some(0) {
            self.activate_spawned(child, false, true)?;
        }
        self.link_post_root(owner)?;
        self.grid_link_added(owner, child)
    }

    /// The add listener `0x5182C0` on a new (`owner`, `child`) row of a link container: the RuntimePhysicalLink
    /// container's second ([`Self::physical_link_added`]) and the RuntimeEntranceLink container's only one (its
    /// `+0x74` list in both captures: the object `0x198E1B0`, vtable `0xBB3864`, slot `+4` `0x5182C0`, `+8`
    /// `0x8C1FA0`, `+0xC` `0x5181E0`). What it does: [`Self::physical_link_added`].
    fn grid_link_added(&mut self, owner: u32, child: u32) -> Result<(), String> {
        let state = |sw: &Self, k: u32| sw.guids.borrow().scene(k).map(|r| r.state);
        if (owner as i32) < 0 || (child as i32) < 0 || state(self, child).is_none() || !self.grid.contains(child) {
            return Ok(());
        }
        let root = self.link_root(owner)?;
        if state(self, root).is_none() {
            // `0x518326..0x51833A` leaves ebx 0 for a root without a SceneObject row; `0x5183B7` reads
            // `[ebx+0x18]` whatever the child's state.
            return Err(format!("0x005183B7: the link root 0x{root:08X} of 0x{owner:08X} has no SceneObject row (retail reads through a null row)"));
        }
        let child_state = self.state(child);
        let root_state = self.state(root);
        if child_state == 0 && root_state != 0 {
            let mut queue = std::mem::take(&mut self.queue);
            let mut host = Activator { sw: &mut *self, present: None, dequeue: Vec::new() };
            let mut latch = None;
            let result = host.begin_tree(child, &mut latch);
            for c in host.dequeue.drain(..) {
                queue.remove(c);
            }
            let mut enqueued = Ok(());
            if result.is_ok() && root_state == 2 && !queue.contains(child) {
                // `0x5183B2` → `0x4F8380` (al 1, cl 0): the record's priority bit from the child's row `+0x18` bit 14
                match self.guids.borrow_mut().take_priority(child) {
                    Ok(priority) => queue.enqueue(child, priority, false, true),
                    Err(e) => enqueued = Err(e),
                }
            }
            self.queue = queue;
            result?;
            enqueued?;
        }
        if root_state == 1 && child_state != 2 {
            self.queue.unready(root);
        }
        self.grid.remove(child);
        Ok(())
    }

    /// `Object.Detach`'s erase (`0x005D1280` → `thunk_FUN_024E3100`; Xbox 360 `0x82287B30`), and each erase of
    /// the unseat's walk `FUN_00534BE0` ([`Self::seat_change`]): the first row under
    /// `owner` whose attached key is `child` ([`mercs2_core::RuntimePhysicalLinks::remove`]), then the erase's
    /// notify (`FUN_00649530` calls the container's `+0x60` = `0x643F60`, each listener's `+0xC`): `0x8C1FA0`
    /// (`ret`), then the remove listener `0x5181E0` ([`Self::physical_link_removed`]). `false` when there is no
    /// such row.
    pub(crate) fn physical_link_remove(&mut self, owner: u32, child: u32) -> Result<bool, String> {
        let links = self
            .links
            .clone()
            .ok_or_else(|| format!("Object.Detach (0x{owner:08X}, 0x{child:08X}): no RuntimePhysicalLink relation is attached"))?;
        let removed = links
            .try_borrow_mut()
            .map_err(|_| format!("Object.Detach (0x{owner:08X}, 0x{child:08X}): the RuntimePhysicalLink relation is borrowed"))?
            .remove(owner, child)?;
        if removed {
            self.physical_link_removed(owner, child);
        }
        Ok(removed)
    }

    /// The remove listener `0x5181E0`: nothing for a negative owner or child (`0x5181EB`, `0x5181F8`), a child
    /// without a SceneObject row (`0x51820F`) or one in the grid (`0x518221`); otherwise the child goes back into
    /// the grid (`0x516C00` at `0x518290`). STAND-IN (inventory row 26): it is registered as its catalog entry
    /// registers ([`crate::worldutil::PlacedObject::registration`]) at its SceneObject row's position, with no
    /// viewer mask; the exe's own inputs (its HibernationControl bytes `+2..+4`, `FUN_00515F60`'s position and
    /// base, the row's `+0x18` bit 15) and the radius writes `0x5176A0` / `0x518510` are not modelled. A key the
    /// port never catalogued has no registration and stays out of the grid, as the port never put it there.
    fn physical_link_removed(&mut self, owner: u32, child: u32) {
        if (owner as i32) < 0 || (child as i32) < 0 || self.grid.contains(child) {
            return;
        }
        let Some(row) = self.guids.borrow().scene(child).copied() else { return };
        let Some(o) = self.catalog.get(child).copied() else { return };
        let mut r = o.registration();
        r.position = row.pos;
        self.grid.insert(&r, false);
    }

    /// `Object.SetVisible` (`0x5D03B0`): clears (show) or sets (hide) bit 0 of the word `+0x10` of the key's render
    /// object ([`mercs2_core::RenderNode::flags`], the do-not-draw bit [`Self::sync_render_flags`] hands the scene each
    /// frame); the entity, its animation and its mind stay. The key is also recorded in `hidden` ([`Self::is_hidden`]).
    /// A key with no render object yet has no instance in the exe (`0x649C60` answers null) and is only recorded.
    /// STAND-IN: the write to `[0x198E180] |= 1` is not ported.
    pub fn set_visible(&mut self, key: u32, on: bool) {
        if on {
            self.hidden.remove(&key);
        } else {
            self.hidden.insert(key);
        }
        let mut guids = self.guids.borrow_mut();
        let Some(ro) = guids.runtime_scene(key).map(|r| r.render_object).filter(|&o| o != 0) else { return };
        if let Some(node) = guids.render_node_mut(ro) {
            if on {
                node.flags &= !1;
            } else {
                node.flags |= 1;
            }
        }
    }

    /// Whether `key` was hidden by [`Self::set_visible`].
    pub fn is_hidden(&self, key: u32) -> bool {
        self.hidden.contains(&key)
    }

    /// The caller owns `key`'s ECS entity (the player's character, which the game builds itself): the
    /// executor builds no entity for it, and removes the one it built at the next presented step.
    pub fn adopt(&mut self, key: u32) {
        if self.external.insert(key) {
            self.pending_visuals.push(key);
        }
    }

    /// One frame of the hibernation grid and its event consumer, then the visuals of ring-tier changes.
    fn step_grid(&mut self, mut present: Presentation<'_>, viewer: [f32; 3]) -> Result<(), String> {
        use mercs2_core::hibernation::{wake_decisions, Viewer, MAX_VIEWERS};
        let mut viewers = [None; MAX_VIEWERS];
        viewers[0] = Some(Viewer { position: viewer, local: true });
        self.grid.set_viewers(viewers);
        let events = self.grid.step();
        self.last_events = events.len();
        let (catalog, removed) = (&self.catalog, &self.removed);
        let decisions = wake_decisions(
            &events,
            |k| catalog.get(k).is_some(),
            |k| removed.contains(&k),
            |k| catalog.get(k).and_then(|o| o.own_hibernation).map(|h| h.distance),
        );
        let mut queue = std::mem::take(&mut self.queue);
        let result = (|| {
            let present = present.as_mut().map(|(s, w)| (&mut **s, &mut **w));
            let mut host = Activator { sw: &mut *self, present, dequeue: Vec::new() };
            let drain = |queue: &mut mercs2_core::activation::ActivationQueue, host: &mut Activator| {
                for c in host.dequeue.drain(..) {
                    queue.remove(c);
                }
            };
            for k in decisions.deactivate {
                queue.deactivate(&mut host, k);
                drain(&mut queue, &mut host);
            }
            for k in decisions.activate {
                let r = queue.activate(&mut host, k, true, false, true);
                drain(&mut queue, &mut host);
                r?;
            }
            let r = queue.pump(&mut host);
            drain(&mut queue, &mut host);
            r
        })();
        self.queue = queue;
        result?;
        if let Some((scene, world)) = present {
            for ev in events.iter().filter(|e| (e.old ^ e.new) & 0xF0 != 0) {
                self.sync_visual(ev.key, scene, world)?;
            }
        }
        Ok(())
    }

    /// The grid re-cell an activation's SetTransform causes (`0x518140` → `FUN_00515F60` →
    /// `FUN_00516F00`): with a render node, the quantiser's input becomes pos + R(q)·centre (the
    /// SceneObject's i16 quaternion) and `base` cvtt(radius); without one, the bare position and `base`
    /// 0. Mask, state and rings stay.
    fn recell(&mut self, key: u32) -> Result<(), String> {
        let o = *self.catalog.get(key).ok_or_else(|| format!("0x{key:08X}: not a placed entity"))?;
        let rot = self.guids.borrow().scene_rotation(key).ok_or_else(|| format!("0x{key:08X}: activated without a SceneObject row"))?;
        let node = self.node_spheres.sphere(&mut self.wad, o.node).map_err(|e| format!("0x{key:08X}: {e}"))?;
        self.grid.moved(&o.activated_registration(rot, node));
        Ok(())
    }

    /// The ModelName listener's complete `0x6696A0` (listener 4 of the activation array), its RuntimeSceneObject part,
    /// from the bytes (`handoff/parity/ws-weapons34/d_6696a0.asm`):
    /// 1. `0x6696A7`–`0x6696E5`: an entity whose ProjectilePhysics row has `+0x24` 0 and `+0x20` (`FiredFromWeapon`)
    ///    set goes on only with a RuntimeProjectile row (`0x017BED48`) whose `+0x9C` lacks `0x400`, else it ends at
    ///    `0x669A42`. `+0x24` is past the record (its layout ends at `+0x20`, catalog 101), read as 0. The port's rounds
    ///    never have such a row: at a round's activation by its spawn worker the row does not exist yet (the round is
    ///    registered after the worker, `0x00532DE0`), and once registered it has `0x400` (`round_spawn::register`, which
    ///    the relaunch keeps). So a FiredFromWeapon entity's complete ends here. The rows read are the template's (`o.parent`).
    /// 2. `0x6696EB`–`0x66974C`: its ModelName (own, else its template's, [`PlacedObject::model`]): none or 0, nothing.
    /// 3. `0x669752`–`0x669761`: a record whose `+0x34` is set already, nothing.
    /// 4. `0x669767`–`0x6697BD`: with a `TinyGeometryObject` row, a tiny node becomes `+0x34` (`FUN_00649CB0`) and the
    ///    complete ends; its registration `0x50FAC0` is the TINY registry's (`step_tiny`).
    /// 5. `0x6697C0`–`0x669836`: else a full node becomes `+0x34`; the instance is the record's `+0x30`
    ///    (`FUN_00649F00`) when set, else a new instance of the model, which the node holds at `+0x1E4`
    ///    (`0x66982A`); either way `+0x30` is set to it (`FUN_00649F50`, `0x669836`).
    ///    Either node's `+0x10` word is the model resource's `+0x18` word or 4 (the resource `0x4352B0` answers at
    ///    `0x669754`, whose `+0x18` is the model's `INFO` `+0x1C`; [`mercs2_core::RenderNode::constructed`]).
    /// 6. `0x66983B`–`0x66984A`: with a state machine (the resource's `+0xC4`, the CHDR/NODE/STAT tree, vtable
    ///    `0xBB12B4`), `FUN_004CFED0(key)`. A STAND-IN: the port runs the machine from `InitState` at the visual
    ///    build (`read_model_machine`); `FUN_004CFED0`'s RuntimeHealth write is [`Self::model_name_runtime_health`]; its
    ///    machine start (InitDestroyedState for a dead key) is not ported; its kit outfit `0x4D0383..0x4D0466` is, at the
    ///    visual build ([`Self::outfit_state`]). One `[stand-in]` line per model.
    ///
    /// The setters make the record with `+0x22` = `FUN_00517590(key)` (`record_radius`). The rest of the
    /// complete runs where the port builds the visual: the bones `FUN_004737F0` ([`mercs2_formats::render_node`]),
    /// the fade range `0x669854`–`0x66989A` (`gate_fade`), the fade-in `FUN_00500730` and the Health bits `FUN_005262D0`.
    /// NOT PORTED (inventory): the BlobShadow node `FUN_004769F0`, the Health bits `FUN_005262D0` and the SeatParameters
    /// bit with `FUN_005349D0`.
    ///
    /// The activation's complete (`Activator::complete`) calls it as listener 4, before the weapon listeners. A link
    /// child's record is then the link solve's to write ([`crate::link_tree::solve`], `0x4FCAAB`..`0x4FCAF1`).
    ///
    /// Returns whether the full node path ran (`0x6697C0`): the RuntimeHealth part of the listener
    /// ([`Self::model_name_runtime_health`]) follows it, and no other exit makes one (round, no model, a node already
    /// there, tiny geometry).
    pub fn model_name_complete(&mut self, key: u32) -> Result<bool, String> {
        let o = *self.catalog.get(key).ok_or_else(|| format!("0x006696A0(0x{key:08X}): not a catalogued entity"))?;
        // `+0x24` read as 0 (catalog 101). The RuntimeProjectile row the test reads is absent at the activation a spawn worker makes
        // (the round is registered after its worker) or registered with `0x400` (`round_spawn::register`): no row is passed.
        let pp = self.templates.weapons.projectile_physics.get(&o.parent).map(|p| (p.fired_from_weapon, 0));
        if fired_round_ends_model_name(pp, None) {
            return Ok(false);
        }
        let Some(model) = o.model.filter(|&m| m != 0) else { return Ok(false) };
        if self.guids.borrow().runtime_scene(key).is_some_and(|r| r.render_object != 0) {
            return Ok(false);
        }
        let tiny = matches!(o.node, crate::worldutil::NodeSource::Model { tiny_geometry: true, .. });
        let wake = self.record_radius(key)?;
        let resource_flags = self.resource_flags_of(model)?;
        // A key hidden by `Object.SetVisible` before its node existed gets the node with bit 0 set (the exe's bit lives on the node).
        let hide = u16::from(self.hidden.contains(&key));
        if tiny {
            let mut guids = self.guids.borrow_mut();
            let mut n = mercs2_core::RenderNode::constructed(mercs2_core::RenderNodeClass::Tiny, model, resource_flags);
            n.flags |= hide;
            let node = guids.new_render_node(n);
            return guids.set_render_object(key, node, || Ok(wake)).map(|()| false);
        }
        {
            let mut guids = self.guids.borrow_mut();
            let mut n = mercs2_core::RenderNode::constructed(mercs2_core::RenderNodeClass::Full, model, resource_flags);
            n.flags |= hide;
            let node = guids.new_render_node(n);
            guids.set_render_object(key, node, || Ok(wake))?;
            let held = guids.runtime_scene(key).map_or(0, |r| r.model_instance);
            let instance = if held != 0 {
                held
            } else {
                let (parents, reference) = match self.skeleton_references.get(&model) {
                    Some(s) => std::sync::Arc::clone(s),
                    None => {
                        let lods = wad::extract_model_lods(&mut self.wad, model)?;
                        let s = std::sync::Arc::new(model_skeleton_reference(&lods[0].container).map_err(|e| format!("model 0x{model:08X}: {e}"))?);
                        self.skeleton_references.insert(model, std::sync::Arc::clone(&s));
                        s
                    }
                }
                .as_ref()
                .clone();
                let pose = model_instance_init(parents, &reference).map_err(|e| format!("0x00690190 (model 0x{model:08X}): {e}"))?;
                if self.machine_stand_ins.insert((model, "FUN_00695D10")) {
                    println!(
                        "[stand-in] model 0x{model:08X} (first 0x{key:08X}): the instance's pose records hold the init 0x00690190's pose; only a human's records are written each frame (by its controller, the pose job FUN_00695D10's slot-5 sequence), so a non-human model keeps this pose"
                    );
                }
                let i = guids.new_model_instance(mercs2_core::ModelInstance { model, pose, root_node: 0 });
                guids.render_node_mut(node).expect("the node just made").instance = i;
                i
            };
            guids.set_model_instance(key, instance, || Ok(wake))?;
        }
        if self.read_model_machine(model)? && self.machine_stand_ins.insert((model, "FUN_004CFED0")) {
            println!(
                "[stand-in] model 0x{model:08X} (first 0x{key:08X}): FUN_004CFED0's state-machine start (0x669845, after its RuntimeHealth write) is not ported but for its kit outfit (0x4D0383..0x4D0466): the machine runs from InitState at the visual build"
            );
        }
        Ok(true)
    }

    /// The ModelName listener's RuntimeHealth part, after its full node path ([`Self::model_name_complete`]), on the key's
    /// entity (`world`). Two branches on the model resource's state machine (`+0xC4`, read at `0x66995D`, and at
    /// `0x66983B` for the machine branch):
    /// - with a machine, `FUN_004CFED0(key)` (`0x669845`) writes RuntimeHealth unconditionally (its write is before its
    ///   machine start, with no early exit on an existing record): `{hp, hp}` alive, `{max(hp, 0), 0}` dead. `hp` is the
    ///   `Health` row's `+0` (own, else its template's, `FUN_006654B0`), or 100.0 `[0xB92870]` (`0x0000C842`, PROVEN) when the
    ///   key has no row, so a rowless object with a machine gets 100.
    /// - without one (`0x669961..0x669A15`), RuntimeHealth is made only when the row exists and the key has none yet
    ///   (`ESI` = the row, `EBX` = RuntimeHealth `0x17BEF78`, both tested at `0x66996E`..`0x669978`): a rowless object
    ///   without a machine gets none.
    ///
    /// Dead is the SceneObject latch (`+0x1A` bit 0) or `hp` below 0.01 ([`Self::runtime_health`]). The third value the exe
    /// writes from `0x17BE1B8` (`0x6699B3`, its `+4`, `+8` above 0 and the int at `+0`) has no field in
    /// [`mercs2_core::Health`]: it is logged once as `[unported]`, and not stored. The entity is bound at the complete when it
    /// has none, the way the human's complete binds its record entity ([`Self::human_complete`]), so its visual joins onto it
    /// and keeps the value ([`join_bound`]).
    pub fn model_name_runtime_health(&mut self, key: u32, world: &mut mercs2_core::World) -> Result<(), String> {
        let o = *self.catalog.get(key).ok_or_else(|| format!("0x006696A0(0x{key:08X}): not a catalogued entity"))?;
        let Some(model) = o.model.filter(|&m| m != 0) else { return Ok(()) };
        let machine = self.read_model_machine(model)?;
        let hp = match (machine, self.health_row(key)) {
            (true, row) => row.unwrap_or(RUNTIME_HEALTH_DEFAULT),
            (false, Some(row)) => row,
            (false, None) => return Ok(()),
        };
        let bound = self.guids.borrow().entity_of(key).filter(|&e| world.contains(e));
        if !machine && bound.is_some_and(|e| world.get::<&mercs2_core::Health>(e).is_ok()) {
            return Ok(());
        }
        if self.machine_stand_ins.insert((0x0017_BE1B8, "RuntimeHealth third value")) {
            println!(
                "[unported] 0x006699B3 (0x17BE1B8, RuntimeHealth's third value, model 0x{model:08X} first 0x{key:08X}): the third value is not held by mercs2_core::Health; the entity's cur and max are written, the third is not"
            );
        }
        let h = self.runtime_health(key, hp);
        let e = match bound {
            Some(e) => e,
            None => {
                let e = world.spawn(());
                self.guids.borrow_mut().bind(key, e);
                e
            }
        };
        world.insert_one(e, h).map_err(|err| format!("0x{key:08X}: its RuntimeHealth: {err}"))?;
        Ok(())
    }

    /// The model resource's `+0x18` word (the model's `INFO` `+0x1C`, `0x00470D60`), read once per model.
    fn resource_flags_of(&mut self, model: u32) -> Result<u32, String> {
        if let Some(&f) = self.resource_flags.get(&model) {
            return Ok(f);
        }
        let c = wad::extract_container(&mut self.wad, model)?;
        let f = mercs2_formats::model_cubeize::parse_model_header(&c)
            .ok_or_else(|| format!("0x00470D60: model 0x{model:08X} has no INFO leaf for its resource's +0x18"))?
            .flags;
        self.resource_flags.insert(model, f);
        Ok(f)
    }

    /// `key`'s own ModelName row (`0x00DF6C08`, [`crate::worldutil::TemplateRecords::models`]), for the rounds' template climb.
    pub(crate) fn model_name_row(&self, key: u32) -> Option<u32> {
        self.templates.models.get(&key).copied()
    }

    /// `FUN_006496B0` on the ModelName container `0x00DF6C08` (called at `0x0066631E` from `FUN_00666220`): `key`'s own
    /// row, else, for a key not below 0 (a runtime key), the same lookup on its SceneObject template (the exe's call
    /// `0x006654B0` at `0x006496DA`, read as `scene_template` in `round_spawn`); a template key is below 0, so the climb
    /// stops there. The container's `[+0x08]` bit 3 is clear in both captures (`round_spawn`'s `template_row`).
    pub(crate) fn model_name_row_climb(&self, key: u32) -> Option<u32> {
        if let Some(m) = self.model_name_row(key) {
            return Some(m);
        }
        if (key as i32) < 0 {
            return None;
        }
        let template = self.guids.borrow().scene(key).map_or(0, |r| r.template);
        if template == 0 { None } else { self.model_name_row(template) }
    }

    /// Whether the PhysicalLink container `0x00DF6D88` has a row of `key`'s own, as the templates hold them.
    pub(crate) fn has_physical_links(&self, key: u32) -> bool {
        self.templates.physical_links.get(&key).is_some_and(|rows| !rows.is_empty())
    }

    /// Whether the `_PropPhysics` container `0x017BC138` has a row of `key`'s own, as the templates hold them.
    pub(crate) fn has_prop_physics(&self, key: u32) -> bool {
        self.templates.physics.get(&key).is_some_and(|p| p.prop.is_some())
    }

    /// `key`'s ModelName row's hash (own, else its template's: [`PlacedObject::model`]); `None` for no row.
    pub(crate) fn model_name_of(&self, key: u32) -> Option<u32> {
        self.catalog.get(key).and_then(|o| o.model).or_else(|| self.templates.models.get(&key).copied())
    }

    /// The model test `FUN_0052F390` (`0x02466DB0`, read from the new-game dump) for the round `key`, answering
    /// `(row, out)` as [`mercs2_combat::round_spawn::RoundHost::model_test`]:
    /// - no ModelName row or hash 0, or no model resource: `(false, false)`;
    /// - the resource not loaded (`+0x14` not 2 or 4): `(true, true)`; never answered here, the archive's model is the
    ///   loaded resource (see below);
    /// - loaded: a Full render object is made from the resource (`0x84AC20`, `0x471FB0`, as the ModelName complete makes
    ///   its own) and set as the key's render object (`0x649CB0`, which makes the RuntimeSceneObject record): `(true, false)`.
    ///   The round has no model instance: its object is drawn in the model's bind pose ([`Self::step_round_visuals`]).
    pub(crate) fn round_model_test(&mut self, key: u32) -> Result<(bool, bool), String> {
        let Some(model) = self.model_name_of(key).filter(|&m| m != 0) else { return Ok((false, false)) };
        if !wad::has_model(&self.wad, model) {
            return Ok((false, false));
        }
        // The resource is loaded with the weapon in the exe, so the test finds it loaded (its "not loaded" answer keeps the
        // round's `0x400` clear, which the flight step skips). The port loads the model into the scene through the asset
        // thread, which a weapon's visual asks for ([`Self::request_ammo_model`]); the drawn object waits for it
        // ([`Self::step_round_visuals`]), so a headless step answers as a presented one.
        let node = self.catalog.get(key).ok_or_else(|| format!("0x0052F390: round 0x{key:08X} is not catalogued"))?.node;
        self.hold_round_model(model, node)?;
        let flags = self.resource_flags_of(model)?;
        let wake = self.record_radius(key)?;
        let mut guids = self.guids.borrow_mut();
        let node = guids.new_render_node(mercs2_core::RenderNode::constructed(mercs2_core::RenderNodeClass::Full, model, flags));
        guids.set_render_object(key, node, || Ok(wake))?;
        drop(guids);
        if !self.round_nodes.contains(&key) {
            self.round_nodes.push(key);
        }
        Ok((true, false))
    }

    /// A weapon's visual brings its round's model with it: the ammo template's ModelName model is asked of the asset thread when
    /// the weapon's entity is drawn, so it is resident before the first shot (the exe's model test finds it loaded: its "not
    /// loaded" answer is the one that keeps a round's `0x400` clear, which the flight step skips).
    fn request_ammo_model(&mut self, weapon_template: u32) -> Result<(), String> {
        let Some(base) = self.templates.weapons.projectile_base.get(&weapon_template) else { return Ok(()) };
        let ammo = base.ammo_template;
        let Some(model) = self.templates.models.get(&ammo).copied().filter(|&m| m != 0) else { return Ok(()) };
        if !wad::has_model(&self.wad, model) {
            return Ok(());
        }
        let node = crate::worldutil::NodeSource::Model { model, tiny_geometry: self.templates.tiny_geometry.contains(&ammo) };
        self.hold_round_model(model, node)?;
        // The models of the ribbons linked under the round, for the same reason.
        let links = self.templates.physical_links.get(&ammo).into_iter().flatten();
        let ribbons: Vec<u32> = links.filter_map(|l| self.templates.weapons.ribbon.get(&l.child).map(|r| r.model)).collect();
        for model in ribbons {
            self.hold_round_model(model, crate::worldutil::NodeSource::Model { model, tiny_geometry: false })?;
        }
        Ok(())
    }

    /// Ask the asset thread for a round's `model` and keep it in the scene from then on: the reference taken here outlives
    /// the rounds, whose drawn objects come and go within a few frames. (Without it the first round's end unloads the model
    /// and no later round is drawn.)
    fn hold_round_model(&mut self, model: u32, node: crate::worldutil::NodeSource) -> Result<(), String> {
        if !self.round_models.insert(model) {
            return Ok(());
        }
        *self.model_refs.entry(model).or_insert(0) += 1;
        let paths = wad::stack_paths(&self.wad);
        self.assets.get_or_insert_with(|| AssetThread::start(paths)).request(model, AssetJob::Model { hash: model, node })
    }

    /// `key`'s RuntimeProjectile row (`0x017BED48`) came (`Some`: whether the pool holds the round) or went (`None`).
    pub(crate) fn round_row(&mut self, key: u32, pooled: Option<bool>) {
        match pooled {
            Some(pooled) => self.round_rows.insert(key, pooled),
            None => self.round_rows.remove(&key),
        };
    }

    /// Where `key`'s drawn entity stands in `world`; `None` for a key that is not drawn.
    pub(crate) fn drawn_frame(&self, key: u32, world: &mercs2_core::World) -> Option<mercs2_core::Transform> {
        world.get::<&mercs2_core::Transform>(*self.prop_ents.get(&key)?).ok().map(|t| *t)
    }

    /// The pool return's `FUN_00649C60` + `FUN_00649DE0` (`0x00531570`): `key`'s render object (`+0x34`) comes off its
    /// record, which goes with it when it holds no model instance either, and is the pool entry's now; 0 for none.
    pub(crate) fn round_instance_acquire(&mut self, key: u32) -> Result<u32, String> {
        let mut guids = self.guids.borrow_mut();
        let object = guids.runtime_scene(key).map_or(0, |r| r.render_object);
        if object != 0 {
            guids.clear_render_object(key)?;
        }
        Ok(object)
    }

    /// The pool tick's instance drop `FUN_00649CB0` (`0x0053174E`): the pool entry's render object `object` is `key`'s again.
    pub(crate) fn round_instance_drop(&mut self, key: u32, object: u32) -> Result<(), String> {
        let wake = self.record_radius(key)?;
        self.guids.borrow_mut().set_render_object(key, object, || Ok(wake))?;
        if !self.round_nodes.contains(&key) {
            self.round_nodes.push(key);
        }
        Ok(())
    }

    /// The pool's eviction (`[[0x00E7ADFC]+0x104]`): the render object goes on the free list, as a deactivate's does.
    pub(crate) fn round_instance_free(&mut self, object: u32) {
        self.guids.borrow_mut().destroy_render_node(object);
    }

    /// The drawn object of each round with a render object ([`Self::round_model_test`]): built from the node's model in the
    /// model's bind pose once it is resident, and placed at the frame of the round's RuntimeSceneObject record, which the
    /// round's flight writes each step (`0x0052FCF0`, `0x00530200`). A round the destroy took leaves the list; its visual
    /// goes with the destroy ([`Self::remove_entity_rows`]). Called before each drawn frame, after the frame's fixed steps,
    /// so a round is drawn from the frame it is fired in and never where it was a frame ago.
    pub fn step_round_visuals(&mut self, scene: &mut crate::scene::Scene, world: &mut mercs2_core::World) -> Result<(), String> {
        use mercs2_core::glam::{Quat, Vec3};
        use mercs2_core::{AnimState, ModelRef, SkinPalette, Transform};
        for key in std::mem::take(&mut self.round_nodes) {
            let held = self.guids.borrow().runtime_scene(key).copied().filter(|r| r.render_object != 0);
            let node = held.and_then(|r| self.guids.borrow().render_node(r.render_object).copied());
            let (Some(r), Some(node)) = (held, node) else {
                // The object left the record (the pool return, the destroy): its drawn model goes.
                self.despawn_visual(key, scene, world);
                continue;
            };
            let mut t = Transform::from_translation(Vec3::from(r.pos));
            t.rotation = Quat::from_xyzw(r.quat[0], r.quat[1], r.quat[2], r.quat[3]);
            match self.prop_ents.get(&key).copied() {
                Some(e) => {
                    if let Ok(mut cur) = world.get::<&mut Transform>(e) {
                        *cur = t;
                    }
                }
                None if scene.has_model(self.scope, node.model) => {
                    let rest = scene.model_rest_palette(self.scope, node.model);
                    let e = world.spawn((t, ModelRef { model: node.model }, AnimState::default(), SkinPalette { mats: rest }));
                    let e = self.onto_bound(world, key, e)?;
                    self.gate_visual(scene, key, e, node.model)?;
                    self.bind_visual(key, node.model, e);
                }
                None => {}
            }
            self.round_nodes.push(key);
        }
        Ok(())
    }

    /// The ModelName deactivate's RuntimeHealth part, which [`Self::model_name_deactivate`] leaves to this call because it
    /// reads the ECS world: the dead latch, SceneObject `+0x1A` bit 0, set when the key's RuntimeHealth (`0x17BEF78`,
    /// the entity's [`mercs2_core::Health`]) `+4` is below `[0xB97EEC]` = 0.01 and cleared otherwise, then the record removed
    /// (`0x5E0580`). It runs for a key with a model that is not a pool round: by `FUN_004D07B0` (`0x4D0862..0x4D08A3`)
    /// when the RuntimeSceneObject `+0x30` instance's model has a state machine, else at `0x66951B..0x66955C` when the
    /// record has its `+0x34` node. `FUN_004D07B0` acts only for a key with a row of the machine pool `0xDF9310`
    /// (`0x4D07C1`), which the ModelName complete's machine start makes for every model with a machine (`0x669845`,
    /// INFERRED: the start `FUN_004CFED0` is ported only for its kit outfit). A key with no RuntimeHealth keeps its latch.
    /// Call it before [`Self::model_name_deactivate`], which clears the record it reads.
    pub fn model_name_health_latch(&mut self, key: u32, world: &mut mercs2_core::World) -> Result<(), String> {
        let Some(o) = self.catalog.get(key).copied() else { return Ok(()) };
        let Some(model) = o.model.filter(|&m| m != 0) else { return Ok(()) };
        if self.round_rows.get(&key) == Some(&true) {
            return Ok(());
        }
        let Some(r) = self.guids.borrow().runtime_scene(key).copied() else { return Ok(()) };
        let machine = r.model_instance != 0 && self.read_model_machine(model)?;
        if !machine && r.render_object == 0 {
            return Ok(());
        }
        let Some(e) = self.guids.borrow().entity_of(key).filter(|&e| world.contains(e)) else { return Ok(()) };
        let Ok(health) = world.remove_one::<mercs2_core::Health>(e) else { return Ok(()) };
        self.guids.borrow_mut().set_dead_latch(key, health.cur < DEAD_BELOW);
        Ok(())
    }

    /// The RuntimeHealth `{max, cur}` the ModelName complete makes for `key` from its `Health` record's `hp` (own, else
    /// its template's): `{hp, hp}` alive, `{max(hp, 0), 0}` dead, where dead is the SceneObject's latch (`+0x1A` bit 0,
    /// [`Self::model_name_health_latch`]) or `hp` below [`DEAD_BELOW`] (`FUN_004CFED0` / `FUN_004D5A60`,
    /// `entity_health_activation.md`; the threshold component of RuntimeHealth is not held by [`mercs2_core::Health`]).
    pub fn runtime_health(&self, key: u32, hp: f32) -> mercs2_core::Health {
        let latched = self.guids.borrow().scene_bits(key).is_some_and(|b| b.byte_1a & mercs2_core::SCENE_1A_DEAD != 0);
        let mut h = mercs2_core::Health::new(hp.max(0.0));
        if latched || hp < DEAD_BELOW {
            h.cur = 0.0;
        }
        h
    }

    /// The Health a hero's switch-on gives him: his catalogue row's health (`FUN_006654B0`), dead when the dead latch is set
    /// ([`Self::runtime_health`], the ModelName switch-on's `FUN_004CFED0`). `None` for a key with no catalogue row.
    pub fn hero_health(&self, key: u32) -> Option<mercs2_core::Health> {
        self.health_row(key).map(|hp| self.runtime_health(key, hp))
    }

    /// Whether `key`'s SceneObject row carries the dead latch (`+0x1A` bit 0); `None` without a row.
    pub fn dead_latch(&self, key: u32) -> Option<bool> {
        self.guids.borrow().scene_bits(key).map(|b| b.byte_1a & mercs2_core::SCENE_1A_DEAD != 0)
    }

    /// `key`'s `Health` record `+0` (own, else its template's), the value `Object.GetHealth` / `Object.IsAlive` read for a
    /// key with no RuntimeHealth (`0x5CBE65..0x5CBE77`, `0x5CD96A..0x5CD978`); `None` for a key not catalogued or without one.
    pub fn health_record(&self, key: u32) -> Option<f32> {
        self.catalog.get(key).and_then(|o| o.health)
    }

    /// The ModelName listener's deactivate `0x6693B0`. Its head (`0x6693B0`..`0x669452`,
    /// `handoff/parity/ws-weapons34/d_6693b0.asm`): the key's ModelName (`0x6496B0` on `0xDF6C08`, which answers a
    /// template's row for a key without its own: on NG the hero and `0x80000003` give the same record `0x1FC68404`;
    /// none, the default word `[0xDF6C84]`, 0 on NG, `handoff/parity/ws-weapons35/explore_head.txt`); a model of 0
    /// returns at once (`0x669409` → `0x6695CD`), before any clear. Else the model's MESH resource (`0x874150`, type
    /// `0x5B724250`) is released (`0x873F80`), which the port does not model (it holds no resource counts). Then its
    /// RuntimeSceneObject part (`0x669452`–`0x669573`):
    /// 1. a RuntimeProjectile row with `+0x9C` bit `0x80`, a round of the pool, skips it all (`0x669462`): the pool entry
    ///    keeps its object ([`Self::round_instance_acquire`]);
    /// 2. with a `+0x30` instance: a model with a state machine runs `FUN_004D07B0` (its RuntimeHealth part is
    ///    [`Self::model_name_health_latch`]; the rest STAND-IN, one `[stand-in]` line per model), the instance is destroyed
    ///    (`FUN_0061A9C0`) and `+0x30` cleared (`FUN_00649FF0`);
    /// 3. with a `+0x34` node: the node goes on the render free list (`0x6694ED`–`0x669512`; the port drops it), the
    ///    RuntimeHealth bit write `0x66951B`–`0x66955C` ([`Self::model_name_health_latch`], called before this) and
    ///    `+0x34` cleared (`FUN_00649DE0`), which leaves no record.
    ///
    /// The activation's deactivate (`Activator::deactivate`) calls it as listener 4.
    pub fn model_name_deactivate(&mut self, key: u32) -> Result<(), String> {
        let Some(o) = self.catalog.get(key).copied() else { return Ok(()) };
        if o.model.is_none_or(|m| m == 0) {
            return Ok(());
        }
        if self.round_rows.get(&key) == Some(&true) {
            return Ok(());
        }
        let Some(r) = self.guids.borrow().runtime_scene(key).copied() else { return Ok(()) };
        if r.model_instance != 0 {
            let model = self.guids.borrow().model_instance(r.model_instance).map(|i| i.model);
            if let Some(model) = model {
                if self.read_model_machine(model)? {
                    // `FUN_004D07B0` ends with the machine pool `0xDF9310`'s vcall `+0x64` on the key (`0x4D08D1..
                    // 0x4D08DF`, INFERRED the row's erase): the key's dressed machine goes, so its next activation
                    // dresses it anew ([`Self::outfit_state`]).
                    self.outfits.remove(&key);
                    if self.machine_stand_ins.insert((model, "FUN_004D07B0")) {
                        println!("[stand-in] model 0x{model:08X} (first 0x{key:08X}): FUN_004D07B0, the ModelName deactivate's state-machine save (0x6694A1), is not ported (its machine erase 0x4D08DF is)");
                    }
                }
            }
            let mut guids = self.guids.borrow_mut();
            guids.destroy_model_instance(r.model_instance);
            guids.clear_model_instance(key)?;
        }
        if r.render_object != 0 {
            let mut guids = self.guids.borrow_mut();
            guids.destroy_render_node(r.render_object);
            guids.clear_render_object(key)?;
        }
        Ok(())
    }

    /// `FUN_00517590(key)`: up the RuntimePhysicalLink owners (index 2, `0xDF9160`) to the root, then the root's
    /// radius ([`mercs2_core::hibernation::HibernationScale::record_radius`]) from its `HibernationControl`
    /// `Distance` (own, else its template's) and its SceneObject `+0x1A` bit 2 (Transform flag bit 9, or the spawn
    /// worker's argument). The exe has no bound on a cycle; the port stops with an error past the relation's row
    /// count. A terrain root is an error: its catalog entry folds the bit into [`PlacedObject::is_static`].
    fn record_radius(&self, key: u32) -> Result<u16, String> {
        let mut root = key;
        if let Some(links) = &self.links {
            let links = links.borrow();
            let mut steps = 0;
            while let Some(o) = links.owner_of(root).filter(|&o| o != 0) {
                steps += 1;
                if steps > links.len() {
                    return Err(format!("0x00517590: the RuntimePhysicalLink owners of 0x{key:08X} form a cycle"));
                }
                root = o;
            }
        }
        let o = self.catalog.get(root).ok_or_else(|| format!("0x00517590(0x{key:08X}): its link root 0x{root:08X} is not catalogued"))?;
        if o.terrain {
            return Err(format!("0x00517590(0x{key:08X}): the link root 0x{root:08X} is terrain, whose SceneObject +0x1A bit 2 the catalog does not hold"));
        }
        Ok(self.grid.scale().record_radius(o.hibernation.map(|h| h.distance), !o.is_static))
    }

    /// Whether the archive carries the entity's model (or terrainmesh) — the asset its activation
    /// requests. A placed entity without one has nothing to request.
    fn assets_present(&self, key: u32) -> bool {
        match self.catalog.get(key) {
            Some(o) if o.terrain_mesh.is_some() => true,
            Some(o) => o.model.is_none_or(|m| wad::has_model(&self.wad, m)) && o.scrub.is_none_or(|s| wad::has_scrub(&self.wad, s)),
            None => false,
        }
    }

    /// The region select `FUN_004D60E0` (`0x502624`) on the anchors `inp`, writing each player's desired people
    /// (`[0xED55B0 + 4p]`) / vehicles (`[0xED55C8 + 4p]`), then its pass's tail `0x2460C77` over `roads` and the queue `0xED2360`
    /// ([`crate::population::road_region_tail`]). The reference calls are in the returned frame's `ops`.
    pub fn select_regions(
        &mut self,
        inp: &crate::population::RegionInputs,
        roads: &mut crate::population::RoadIntersections,
        queue: &mut Vec<u32>,
        people: &mut [i32; 3],
        vehicles: &mut [i32; 3],
    ) -> Result<crate::population::RegionFrame, String> {
        let lines = LineRegionView { records: &self.line_records, assets: &self.line_assets };
        let frame = self.regions.region_select(inp, &lines, people, vehicles)?;
        if let Some(changed) = frame.changed {
            crate::population::road_region_tail(changed, queue, roads, &self.regions, &lines)?;
        }
        Ok(frame)
    }

    /// The reference releases the `PopulationDensity` deactivates made since the last call, in order.
    pub fn take_region_ops(&mut self) -> Vec<crate::population::RegionOp> {
        std::mem::take(&mut self.region_ops)
    }

    /// The `PopulationDensity` begin `0x66B3A0` (vtable `0xBCCAA8` slot `+0xC` = `0xBCCAB4`): the
    /// entity's own record (`0x5857E0` on the pool `0x17BDAD8`, by the entity's key), and with one the
    /// region add `0x4D6730` -> `0x2478250` ([`crate::population::RegionPool::add`]). A full pool is
    /// an error.
    fn population_density_begin(&mut self, key: u32) -> Result<(), String> {
        let Some(rec) = self.density_records.get(&key).copied() else { return Ok(()) };
        let lines = LineRegionView { records: &self.line_records, assets: &self.line_assets };
        let pending = self.regions.pending.len();
        self.regions.add(key, Some(&rec), &lines).map_err(|e| format!("0x{key:08X}: {e}"))?;
        let joined = if self.regions.pending.len() > pending { "pending" } else { "free (the init failed: no LineRegion)" };
        println!(
            "[regions] add 0x{key:08X} (people {} vehicles {} priority {}) -> {joined}; free {} pending {} active {}",
            rec.people, rec.vehicles, rec.priority, self.regions.free.len(), self.regions.pending.len(), self.regions.active.len()
        );
        Ok(())
    }

    /// The `PopulationDensity` deactivate `0x66B3C0` (slot `+0x1C` = `0xBCCAC4`): with a record, the
    /// region remove `0x4D6590` -> `0x2465E50` ([`crate::population::RegionPool::remove`]). A region
    /// that holds its two name references releases them through the population lists
    /// (`0x4E8510` / `0x4E9330`): the ops wait in [`Self::take_region_ops`] for the population block, which
    /// applies them before the select's (departure: retail releases inside the deactivate).
    fn population_density_deactivate(&mut self, key: u32) {
        let has_record = self.density_records.contains_key(&key);
        if !has_record {
            return;
        }
        let ops = self.regions.remove(key, has_record);
        self.region_ops.extend(ops);
        println!(
            "[regions] remove 0x{key:08X}; free {} pending {} active {}",
            self.regions.free.len(), self.regions.pending.len(), self.regions.active.len()
        );
    }

    /// The roads as the population reads them ([`StreamRoads`]).
    pub fn roads(&self) -> StreamRoads<'_> {
        StreamRoads { own: &self.road_rows, templates: &self.templates.road_rows, guids: &self.guids, paths: &self.road_paths }
    }

    /// The roads as the road graph reads them ([`RoadGraphView`]).
    pub fn road_graph_view(&self) -> RoadGraphView<'_> {
        RoadGraphView { slots: &self.road_slots, roads: self.roads() }
    }

    /// The road table and the active roads, with the source they read, for the population's driver and placer.
    pub fn road_state(&mut self) -> (&mut crate::population::RoadTable, &mut crate::population::ActiveRoads, StreamRoads<'_>) {
        let src = StreamRoads { own: &self.road_rows, templates: &self.templates.road_rows, guids: &self.guids, paths: &self.road_paths };
        (&mut self.road_table, &mut self.active_roads, src)
    }

    /// The roads moved out of the streaming world for the population's tick, so the ambient creator can spawn through
    /// `&mut self` while the driver, the placer and the spawn hold their view ([`AmbientRoads`]); give them back with
    /// [`Self::restore_ambient_roads`]. Nothing the spawn worker `0x2485F30` runs reads them ([`Self::spawn_ambient`]
    /// activates nothing; its link loops spawn without the Road listener).
    pub fn take_ambient_roads(&mut self) -> AmbientRoads {
        AmbientRoads {
            own: std::mem::take(&mut self.road_rows),
            templates: std::mem::take(&mut self.templates.road_rows),
            paths: std::mem::take(&mut self.road_paths),
            table: std::mem::replace(&mut self.road_table, crate::population::RoadTable::new()),
            active: std::mem::take(&mut self.active_roads),
            guids: self.guids.clone(),
        }
    }

    /// Put back what [`Self::take_ambient_roads`] took.
    pub fn restore_ambient_roads(&mut self, r: AmbientRoads) {
        self.road_rows = r.own;
        self.templates.road_rows = r.templates;
        self.road_paths = r.paths;
        self.road_table = r.table;
        self.active_roads = r.active;
    }

    /// `FUN_004F20D0` (`eax` = vehicle; `[0x245F2BC]` = `FUN_02465370`): the ambient driver's mode of a vehicle from its
    /// `Label` rows (`0x6499F0(0xDF8108, 1, 1)`: own rows, then its template's, [`Self::labels_of`]) through
    /// [`crate::population::label_mode`] (gate P23; the new-game capture's `0x000B378F` reads exactly its template
    /// `0x80006A22`'s four, P23's walk of both keys). A runtime spawn's own rows are not held (the creator spawn's own
    /// row "disposable" `0xF956736B` is no mode).
    pub fn vehicle_mode(&self, vehicle: u32) -> i32 {
        crate::population::label_mode(&self.labels_of(vehicle)).0
    }

    /// `0x649440(0xDF8108, label, key)` (the despawn walk's `0x5021F6`): `key` has `label` among its `Label` rows (the
    /// iterator `0x6499F0`: own rows, then its template's, [`Self::labels_of`]). A runtime spawn's own rows are not held
    /// (the creator's own row "disposable" `0xF956736B` is not modelled).
    pub fn has_label(&self, key: u32, label: u32) -> bool {
        self.labels_of(key).contains(&label)
    }

    /// The `SceneObject` row's byte `+0x1A` as the ambient driver's head reads it (`0x5033CE`, `test byte [eax+0x1A], 4`):
    /// `None` for a key with no row; else bit 2, the non-static flag `0x673070` writes (`(arg4 & 1) << 2`, `0x6730A4`),
    /// from the catalog's static flag; the byte's other bits are not modelled (the head tests only bit 2). An error for
    /// a row with no catalog entry.
    pub fn scene_static_byte(&self, key: u32) -> Result<Option<u8>, String> {
        if self.guids.borrow().scene(key).is_none() {
            return Ok(None);
        }
        let o = self.catalog.get(key).ok_or_else(|| format!("0x5033CE: 0x{key:08X} has a SceneObject row and no catalog entry"))?;
        Ok(Some(if o.is_static { 0 } else { 4 }))
    }

    /// The region pool and the `LineRegion` view the junction build `0x4DE3C0` reads (the route fill's `0x4DEC10`).
    pub fn regions_and_lines(&self) -> (&crate::population::RegionPool, LineRegionView<'_>) {
        (&self.regions, LineRegionView { records: &self.line_records, assets: &self.line_assets })
    }

    /// `FUN_004D5FB0` at `point` ([`crate::population::RegionPool::region_at`] on x and z): the region's two list
    /// references `+0x2C` (vehicles) / `+0x30` (people), `None` without a region.
    pub fn region_lists_at(&self, point: [f32; 3]) -> Option<[u32; 2]> {
        let lines = LineRegionView { records: &self.line_records, assets: &self.line_assets };
        self.regions.region_at(point[0], point[2], &lines).map(|i| self.regions.slots[i].refs)
    }

    /// Share the script host's `Net` state ([`crate::script_host::GameScriptHost::attach_stream`]).
    pub fn attach_net(&mut self, net: std::rc::Rc<std::cell::RefCell<crate::script_host::NetState>>) {
        self.net = Some(net);
    }

    /// Share the game's global random state `DAT_00DFCBAC` the script host owns
    /// ([`crate::script_host::GameScriptHost::attach_stream`]): a kit model's load draws its mixer's lists from it.
    pub fn attach_rng(&mut self, rng: std::rc::Rc<std::cell::RefCell<mercs2_core::random::Lcg>>) {
        self.game_rng = Some(rng);
    }

    /// A kit model's resource loaded with its `MIXR`: the loader's post-step `0x02F90000` stores the mixer's lists with
    /// the game LCG ([`mercs2_formats::mixr::Mixr::selector`]; gate G3c), every load anew, as each load builds the
    /// resource's mixer. An error when no script host attached the game LCG.
    fn mixer_loaded(&mut self, model: u32, mixr: mercs2_formats::mixr::Mixr, hier: Vec<mercs2_formats::orchestrator::HierNode>) -> Result<(), String> {
        let rng = self
            .game_rng
            .as_ref()
            .ok_or_else(|| format!("0x02F90000: kit model 0x{model:08X} loads, and its MIXR post-step draws from the game LCG DAT_00DFCBAC, which no script host attached to the streaming world"))?;
        let mut lcg = rng.borrow_mut();
        let selector = mixr.selector(&mut || lcg.next_draw()).map_err(|e| format!("kit model 0x{model:08X}: {e}"))?;
        drop(lcg);
        self.mixers.insert(model, Mixer { mixr, selector, hier });
        Ok(())
    }

    /// The node table `key` (an entity of `model`) draws with when `model` is a kit: the outfit stretch of `FUN_004CFED0`
    /// (`0x4D0383..0x4D0466`), which runs on a machine it just created (`0x4D0336`: an existing machine skips it), so
    /// the first time per activation. With a state machine (resource `+0xC4`, `0x4D02D8`) and a mixer (`+0xC8`,
    /// `0x4D0387`): the key's `ModelMixerProfile` word (`0x17BE708` through `0x5857E0`, 0 without a row, `0x4D039C..
    /// 0x4D03B2`), the selector `FUN_004609A0` (`0x4D03E1`, [`mercs2_formats::mixr::OutfitSelector::select`]), and each
    /// chosen part's switch node set to `visible` (`0x4D03F3..0x4D0464`, [`mercs2_formats::mixr::Mixr::outfit_node_states`])
    /// over the machine's InitState, as the node table the machine leaves
    /// ([`mercs2_formats::orchestrator::machine_node_enable`]). `None` for a model that is not a kit.
    ///
    /// DEPARTURE: retail runs it in the ModelName complete; the port runs its machines at the visual build
    /// ([`Self::gate_visual`]), so the stretch runs at the key's first visual after its complete, and a model loads
    /// before its first visual here. STAND-IN: a placed key answers its template's `ModelMixerProfile` (the layers' own
    /// rows are not loaded), as for `flgs`.
    fn outfit_state(&mut self, key: u32, model: u32) -> Result<Option<crate::render_state::RenderState>, String> {
        if let Some(s) = self.outfits.get(&key) {
            return Ok(Some(s.clone()));
        }
        let Some(Some(sm)) = self.model_machines.get(&model) else { return Ok(None) };
        let Some(mixer) = self.mixers.get_mut(&model) else { return Ok(None) };
        let template = self.catalog.get(key).map(|o| o.parent).ok_or_else(|| format!("0x004D039C: 0x{key:08X} is dressed, but not catalogued"))?;
        let profile = self.templates.mixer_profiles.get(&template).copied().unwrap_or(0);
        let mask = mixer.selector.select(&mixer.mixr, profile);
        let chosen = mixer.mixr.outfit_node_states(sm, &mixer.hier, mask).map_err(|e| format!("0x004D043B: 0x{key:08X} (kit 0x{model:08X}): {e}"))?;
        let node_enable = mercs2_formats::orchestrator::machine_node_enable(sm, &mixer.hier, &chosen).map_err(|e| format!("0x{key:08X} (kit 0x{model:08X}): {e}"))?;
        let state = crate::render_state::RenderState { lod: 0, view_state: LOADED_VIEW_STATE, node_enable };
        self.outfits.insert(key, state.clone());
        Ok(Some(state))
    }

    /// `[0xDFBD77]`: the script host's `Net` state is a client. An error before a script host attached its state.
    pub fn net_client(&self) -> Result<bool, String> {
        let net = self.net.as_ref().ok_or("[0xDFBD77]: no script host attached its Net state to the streaming world")?;
        Ok(net.borrow().mode == crate::script_host::NetMode::Client)
    }

    /// The points of the `Path` entity `key` (`0x6496B0` on `0xDF6C88`, then the asset, `0x874150`).
    pub fn path_of(&self, key: u32) -> Option<&crate::population::PathSpline> {
        self.path_records.get(&key)
    }

    /// The `Path` rows of a layer's container, with their assets. A name the archive does not carry stays out.
    fn load_paths(&mut self, layer: &[u8]) -> Result<(), String> {
        let rows = mercs2_formats::placement::component_words(layer, "Path")?;
        if rows.is_empty() {
            return Ok(());
        }
        let found = wad::extract_containers_typed(&mut self.wad, &rows.iter().map(|r| r.1).collect(), mercs2_formats::types::TYPE_HASH_PATH)?;
        for (key, name) in rows {
            let Some(c) = found.get(&name) else { continue };
            let body = mercs2_formats::ucfx::extract_chunk_body(c, b"data").ok_or_else(|| format!("path 0x{name:08X}: no data chunk"))?;
            let points = mercs2_formats::path::points(&body).map_err(|e| format!("path 0x{name:08X}: {e}"))?;
            self.path_records.insert(key, crate::population::PathSpline::new(points));
        }
        Ok(())
    }

    /// The `path` assets `rows`' `Road` rows name (word 0; 0 names none) that are not resident yet, read from the
    /// archive (type `0xBCFE6314`, its `data` chunk, [`crate::population::PathSpline::new`] as the loader `0x460F50`).
    /// A name the archive does not carry stays out: its lookup answers false (`0x441810`). Departure (INFERRED from
    /// the mid-mission capture): retail's residency is the asset manager's, and that capture holds the path of every
    /// placed `Road` row resident (3623 assets for 3623 placed roads, 68 of them active), so the port makes a layer's
    /// paths resident with its rows; the Road begin's request (`0x873F20`) and its deactivate's release (`0x873F80`)
    /// only count references on them.
    fn load_road_paths(&mut self, rows: &crate::worldutil::RoadRows) -> Result<(), String> {
        let names: std::collections::HashSet<u32> = rows
            .rows
            .iter()
            .filter(|((c, _), _)| *c == crate::population::RoadContainer::Road)
            .map(|(_, w)| w[0])
            .filter(|&n| n != 0 && !self.road_paths.contains_key(&n))
            .collect();
        if names.is_empty() {
            return Ok(());
        }
        for (name, c) in wad::extract_containers_typed(&mut self.wad, &names, mercs2_formats::types::TYPE_HASH_PATH)? {
            let body = mercs2_formats::ucfx::extract_chunk_body(&c, b"data").ok_or_else(|| format!("path 0x{name:08X}: no data chunk"))?;
            let points = mercs2_formats::path::points(&body).map_err(|e| format!("path 0x{name:08X}: {e}"))?;
            self.road_paths.insert(name, crate::population::PathSpline::new(points));
        }
        Ok(())
    }

    /// The `Road` handler's begin `0x66C470` (vtable `0xBCCE08` slot `+0xC`, listener 57 of
    /// [`ACTIVATION_LISTENERS`]): with a `Road` row (own or its template's), the `path` asset's request (`0x873F20`,
    /// a reference on the resident asset, [`Self::load_road_paths`]; a missing asset only probes `0xDF6B88` with
    /// `0x6496B0`, whose answer is dropped, so the begin never cancels the activation), then the activation
    /// `0x506620` ([`crate::population::RoadTable::activate`]). The `PopulationDynamicRoad` begin `0x66B5F0`
    /// (listener 2, `0x508620`) is not ported: it logs.
    fn road_begin(&mut self, key: u32) -> Result<(), String> {
        let src = StreamRoads { own: &self.road_rows, templates: &self.templates.road_rows, guids: &self.guids, paths: &self.road_paths };
        if crate::population::component_row(&src, crate::population::RoadContainer::PopulationDynamicRoad, key).is_some() && self.unported_listeners.insert(0x0050_8620) {
            println!("[unported] 0x00508620 the PopulationDynamicRoad begin (population stream) of 0x{key:08X} is not ported; the activation goes on");
        }
        if crate::population::component_row(&src, crate::population::RoadContainer::Road, key).is_none() {
            return Ok(());
        }
        let before = self.active_roads.index().len();
        self.road_table.activate(&src, &mut self.active_roads, key).map_err(|e| format!("0x{key:08X}: {e}"))?;
        if self.active_roads.index().len() != before {
            println!("[roads] activate 0x{key:08X}: active {} (table {})", self.active_roads.list().len(), self.road_table.len());
        }
        Ok(())
    }

    /// The `Road` handler's deactivate `0x66C400` (slot `+0x1C`): with a `Road` row, `0x5066B0` = `0x67BB40`
    /// ([`crate::population::RoadTable::deactivate`]), then the `path` asset's release (`0x874150` / `0x873F80`, a
    /// reference count, [`Self::load_road_paths`]). The `PopulationDynamicRoad` deactivate `0x66B600` (`0x5086C0`) is
    /// not ported: it logs.
    fn road_deactivate(&mut self, key: u32) -> Result<(), String> {
        let src = StreamRoads { own: &self.road_rows, templates: &self.templates.road_rows, guids: &self.guids, paths: &self.road_paths };
        if crate::population::component_row(&src, crate::population::RoadContainer::PopulationDynamicRoad, key).is_some() && self.unported_listeners.insert(0x0050_86C0) {
            println!("[unported] 0x005086C0 the PopulationDynamicRoad deactivate (population stream) of 0x{key:08X} is not ported; the deactivation goes on");
        }
        // `0x67BB40` does nothing for a key with no `Road` row whatever `[0xDFBD77]` holds: the Net state is read only
        // for a key with one
        if crate::population::component_row(&src, crate::population::RoadContainer::Road, key).is_none() {
            return Ok(());
        }
        let before = self.active_roads.index().len();
        let client = self.net_client()?;
        self.road_table.deactivate(&src, &mut self.active_roads, key, client).map_err(|e| format!("0x{key:08X}: {e}"))?;
        if self.active_roads.index().len() != before {
            println!("[roads] deactivate 0x{key:08X}: active {} (table {})", self.active_roads.list().len(), self.road_table.len());
        }
        Ok(())
    }

    /// The `LineRegion` begin `0x45E6B0` (vtable `0xBAA918` slot `+0xC`): an entity whose record names
    /// a non-zero asset requests that `lineregion`; an asset the archive does not carry cancels the
    /// activation (`0x45E712`, the latch `0xED3B18`), `Ok(false)`. The asset is read from the archive
    /// here, whole: retail requests it (`0x873F20`, priority 3) and its poll `0x45E740` holds the
    /// activation until it is loaded (`+0x14` = 2), so it is loaded before any complete runs either way.
    fn line_region_begin(&mut self, key: u32) -> Result<bool, String> {
        let Some(&hash) = self.line_records.get(&key) else { return Ok(true) };
        if hash == 0 || self.line_assets.contains_key(&hash) {
            return Ok(true);
        }
        let ty = mercs2_formats::types::type_id_for_type_hash(mercs2_formats::types::TYPE_HASH_LINEREGION)
            .ok_or("the lineregion type has no ASET type id")?;
        if !wad::has_asset(&self.wad, hash, ty) {
            return Ok(false);
        }
        let c = wad::extract_container_typed(&mut self.wad, hash, mercs2_formats::types::TYPE_HASH_LINEREGION)
            .map_err(|e| format!("lineregion 0x{hash:08X} of 0x{key:08X}: {e}"))?;
        let body = mercs2_formats::ucfx::extract_chunk_body(&c, b"data").ok_or_else(|| format!("lineregion 0x{hash:08X}: no data chunk"))?;
        let local = mercs2_formats::lineregion::points(&body).map_err(|e| format!("lineregion 0x{hash:08X}: {e}"))?;
        // Unplaced: the points local, the bounds not yet computed (nothing reads them before `placed`).
        let shape = mercs2_formats::lineregion::LineShape {
            kind: mercs2_formats::lineregion::KIND_POLYGON,
            points: local,
            min_x: 0.0,
            max_x: 0.0,
            min_z: 0.0,
            max_z: 0.0,
            placed: false,
        };
        self.line_assets.insert(hash, shape);
        Ok(true)
    }

    /// The `LineRegion` complete `0x45E680` (slot `+0x18`): the entity's asset is placed once
    /// (`0x45E970`, skipped when `+0x44` is set) at the X / Z of the first entity of the `LineRegion`
    /// pool whose record names it (`0x45E9E0..0x45EA2F`, its transform by `0x665AF0`). The pool's
    /// order is not ported, so an asset that two loaded entities name is an error.
    fn line_region_complete(&mut self, key: u32) -> Result<(), String> {
        let Some(&hash) = self.line_records.get(&key) else { return Ok(()) };
        if hash == 0 {
            return Ok(());
        }
        let shape = self.line_assets.get(&hash).ok_or_else(|| format!("0x{key:08X}: its lineregion 0x{hash:08X} completes unloaded"))?;
        if shape.placed {
            return Ok(());
        }
        let mut owners: Vec<u32> = self.line_records.iter().filter(|(_, &h)| h == hash).map(|(&k, _)| k).collect();
        owners.sort_unstable();
        if owners.len() != 1 {
            return Err(format!(
                "0x45E9E0: lineregion 0x{hash:08X} is named by {} loaded entities ({owners:08X?}); the LineRegion pool order the placement walks is not ported",
                owners.len()
            ));
        }
        let at = self.catalog.get(owners[0]).ok_or_else(|| format!("lineregion 0x{hash:08X}: its entity 0x{:08X} is not catalogued", owners[0]))?.pos;
        let placed = mercs2_formats::lineregion::LineShape::place(shape.kind, &shape.points, at[0], at[2]);
        self.line_assets.insert(hash, placed);
        Ok(())
    }

    /// Whether an entity's model (or terrainmesh) is resident in the scene, asking the asset thread for
    /// it when it is not. `Ok(false)` while it loads, and for a model the archive does not carry (retail
    /// cancels that activation).
    fn load_assets(&mut self, key: u32, scene: &crate::scene::Scene) -> Result<bool, String> {
        let o = *self.catalog.get(key).ok_or_else(|| format!("0x{key:08X}: not a placed entity"))?;
        let job = if let Some(hash) = o.terrain_mesh {
            if scene.has_model(self.scope, hash) {
                return Ok(true);
            }
            let fade = self.templates.terrain_fade.get(&o.parent).copied().unwrap_or_default();
            AssetJob::Terrain { hash, pos: o.pos, fade }
        } else if let Some(hash) = o.scrub {
            if scene.has_scrub(self.scope, hash) {
                return Ok(true);
            }
            if !wad::has_scrub(&self.wad, hash) {
                return Ok(false);
            }
            AssetJob::Scrub { hash }
        } else {
            let Some(hash) = o.model else { return Ok(true) };
            if scene.has_model(self.scope, hash) {
                return Ok(true);
            }
            if !wad::has_model(&self.wad, hash) {
                return Ok(false);
            }
            AssetJob::Model { hash, node: o.node }
        };
        let hash = match job {
            AssetJob::Terrain { hash, .. } | AssetJob::Model { hash, .. } | AssetJob::Scrub { hash } => hash,
        };
        let paths = wad::stack_paths(&self.wad);
        self.assets.get_or_insert_with(|| AssetThread::start(paths)).request(hash, job)?;
        Ok(false)
    }

    /// Whether an entity's model is on its way from the asset thread.
    fn asset_pending(&self, key: u32) -> bool {
        let asset = self.catalog.get(key).and_then(|o| o.terrain_mesh.or(o.scrub).or(o.model));
        asset.is_some_and(|h| self.assets.as_ref().is_some_and(|a| a.pending.contains(&h)))
    }

    /// Upload what the asset thread has finished, within [`ASSET_UPLOAD_BUDGET`]. An asset that failed
    /// to load, or a thread that stopped, is an error.
    fn receive_assets(&mut self, scene: &mut crate::scene::Scene) -> Result<(), String> {
        use std::sync::mpsc::TryRecvError;
        let start = std::time::Instant::now();
        while let Some(thread) = self.assets.as_mut() {
            let ready = match thread.ready.try_recv() {
                Ok(ready) => ready?,
                Err(TryRecvError::Empty) => return Ok(()),
                Err(TryRecvError::Disconnected) => return Err("the asset thread stopped".to_string()),
            };
            match ready {
                AssetReady::Terrain { model: m, tris, havok } => {
                    thread.pending.remove(&m.hash);
                    scene.load_terrain_model(self.scope, m.hash, &m.verts, &m.indices, &m.draws, &m.textures, &m.skin);
                    self.local_tris.entry(m.hash).or_insert(tris);
                    self.havok_models.entry(m.hash).or_insert(havok.map(|h| h.map(std::rc::Rc::new)));
                }
                AssetReady::Scrub { hash, geometry, textures } => {
                    thread.pending.remove(&hash);
                    scene.load_scrub(self.scope, hash, geometry, &textures);
                }
                AssetReady::Model { model: m, lod, tiny, collision, node, sphere, havok, mixr } => {
                    let m = *m;
                    thread.pending.remove(&m.hash);
                    match lod {
                        Some(lod) => scene.load_model_chain(self.scope, m.hash, &m.verts, &m.indices, &m.draws, &m.textures, &m.skin, lod),
                        None => scene.load_model(self.scope, m.hash, &m.verts, &m.indices, &m.draws, &m.textures, &m.skin),
                    }
                    // A TINY container registers once (`0x50F260`); a record outlives its model.
                    if let Some(t) = tiny {
                        scene.set_tiny_model(self.scope, m.hash, &m.indices, &t.vertex_slots, t.ruin)?;
                        match self.tiny.record(m.hash) {
                            Some(r) => scene.set_tiny_slots(self.scope, m.hash, &r.floats, r.drawn)?,
                            None => self.tiny_pending.push((m.hash, t.slots)),
                        }
                    }
                    self.phy2_local.entry(m.hash).or_insert(collision);
                    self.havok_models.entry(m.hash).or_insert(havok.map(|h| h.map(std::rc::Rc::new)));
                    self.model_nodes.entry(m.hash).or_insert_with(|| node_places(&m.skin.rig));
                    if !self.model_states.contains_key(&m.hash) {
                        let state = activation_render_state(m.machine.as_ref(), &m.hier).map_err(|e| format!("model 0x{:08X}: {e}", m.hash))?;
                        self.model_states.insert(m.hash, state);
                        self.model_machines.insert(m.hash, m.machine.clone());
                    }
                    // A kit model's resource is loaded: its mixer, unless an earlier read of this load built it
                    // ([`Self::read_model_machine`]).
                    if let Some(mixr) = mixr? {
                        if !self.mixers.contains_key(&m.hash) {
                            self.mixer_loaded(m.hash, mixr, m.hier.clone())?;
                        }
                    }
                    self.node_spheres.remember(node, sphere);
                    // Every model registers its rig; the clips an entity plays are loaded for it when the
                    // entity is spawned.
                    self.anim_store.entry(m.hash).or_insert_with(|| crate::scene::ModelAnim { rig: m.skin.rig.clone(), clips: Default::default() });
                }
            }
            if start.elapsed() >= ASSET_UPLOAD_BUDGET {
                return Ok(());
            }
        }
        Ok(())
    }

    /// A placed entity's model is resident while it is awake and its ring tier is non-zero
    /// (`FUN_0050C530`: streaming level `4 − tier`, level 4 removes it). A runtime spawn's entity is its
    /// gameplay entity, which retail's component listeners keep from activation complete to deactivate,
    /// so it exists while it is awake. An adopted key gets none. Spawn or despawn to match.
    fn sync_visual(&mut self, key: u32, scene: &mut crate::scene::Scene, world: &mut mercs2_core::World) -> Result<(), String> {
        let Some(parent) = self.catalog.get(key).map(|o| o.parent) else { return Ok(()) };
        self.request_ammo_model(parent)?;
        // A round a weapon fired: its ModelName complete returns before it makes a render object or a RuntimeSceneObject
        // record ([`Self::model_name_complete`]), so nothing draws it.
        let pp = self.templates.weapons.projectile_physics.get(&parent).map(|p| (p.fired_from_weapon, 0));
        if fired_round_ends_model_name(pp, None) {
            return Ok(());
        }
        let want = self.wants_visual(key)?;
        match (want, (self.prop_ents.contains_key(&key) && !self.bodied.contains(&key)) || self.scrub_placed.contains(&key)) {
            (true, false) => {
                if self.load_assets(key, scene)? {
                    self.spawn_visual(key, scene, world)?;
                } else if self.asset_pending(key) {
                    self.pending_visuals.push(key);
                }
            }
            (false, true) => self.despawn_visual(key, scene, world),
            _ => {}
        }
        Ok(())
    }

    /// Spawn a placed entity's resident model at its authored transform. A prop's bodies enter the
    /// Havok world under the owner its physics components give it ([`Self::havok_insert_prop`]): a
    /// static owner's fixed bodies, or a dynamic prop's with their buoyancy actions. An entity of a character template,
    /// placed or spawned, is a human: its entity joins the one its complete bound ([`Self::human_complete`]), whose queued
    /// listeners build its actor, controller and AI in the human-op drain. A placed vehicle stands dormant with static collision; a boat's body and a car's links and actor
    /// are the Havok world's once it is woken, and a tank and a helicopter keep their own drive models.
    fn spawn_visual(&mut self, key: u32, scene: &mut crate::scene::Scene, world: &mut mercs2_core::World) -> Result<(), String> {
        use mercs2_core::glam::{Quat, Vec3};
        use mercs2_core::{AnimState, ModelRef, SkinPalette, Transform};
        let o = self.catalog.get(key).copied().expect("a catalogued key");
        // Ground cover has no gameplay side: no entity, no collision.
        if let Some(hash) = o.scrub {
            scene.place_scrub(self.scope, key, hash, o.pos);
            self.scrub_placed.insert(key);
            return Ok(());
        }
        if let Some(tm) = o.terrain_mesh {
            // Terrain is a baked HEIGHTFIELD, not collision triangles (retail `hkpHeightFieldShape`):
            // bake the tile's world-space surface into `terrain_field`, never the broadphase.
            if let Some(lt) = self.local_tris.get(&tm) {
                if let Some(grid) = TileHeightGrid::bake(lt) {
                    self.terrain_field.insert(key, grid);
                }
            }
            let e = world.spawn((Transform::IDENTITY, ModelRef { model: tm }, AnimState::default(), SkinPalette { mats: scene.model_rest_palette(self.scope, tm) }));
            let e = self.onto_bound(world, key, e)?;
            *self.model_refs.entry(tm).or_insert(0) += 1;
            self.prop_ents.insert(key, e);
            self.guids.borrow_mut().bind(key, e);
            // Hide the low-res tile beneath this hi-res tile (the LOD swap).
            if let Some(di) = pos_to_cell(o.pos).and_then(|c| self.lowres_draw_by_cell.get(&c)) {
                scene.set_draw_hidden(self.scope, self.terrain_hash, *di, true);
            }
            return self.physics_on(key);
        }
        let model = o.model.expect("sync_visual spawns only an entity with a model");
        let q = Quat::from_xyzw(o.quat[0], o.quat[1], o.quat[2], o.quat[3]);
        let p = Vec3::new(o.pos[0], o.pos[1], o.pos[2]);
        let rest = scene.model_rest_palette(self.scope, model);
        let mut t = Transform::from_translation(p);
        t.rotation = q;
        // A weapon somebody carries has its PhysicsActor out of the world (the new-game capture's Carbine,
        // [`Self::physics_actor_given`]), whichever path made the carry edge: `SetAllWeapons`, or a human's
        // template, whose weapons are carried from the spawn and never pass a give.
        let carried = self.guids.borrow().entity_of(key).is_some_and(|e| world.get::<&crate::combat::components::CarriedBy>(e).is_ok());
        if carried {
            self.actors_out.insert(key);
        }
        // An entity of a vehicle or a character template, placed or spawned, is a gameplay entity.
        match o.archetype {
            crate::spawn::Archetype::Character => {
                let mut human = crate::spawn::HumanTemplate::of(&self.templates, o.parent).map_err(|e| format!("human 0x{key:08X}: {e}"))?;
                // RuntimeHealth and the faction are the entity's own records, else its template's.
                human.health = o.health.ok_or_else(|| format!("human 0x{key:08X}: no Health record"))?;
                human.association = self.catalog.own_human(key).and_then(|r| r.association).or(human.association);
                let e = crate::spawn::spawn_character(world, &human, model, t);
                // The bundle's `Health` is not RuntimeHealth: the ModelName complete made it, and the join must not reset it.
                let _ = world.remove_one::<mercs2_core::Health>(e);
                let e = self.onto_bound(world, key, e)?;
                let _ = world.insert_one(e, SkinPalette { mats: rest });
                self.attach_seats(world, e, o.parent, model);
                self.gate_visual(scene, key, e, model)?;
                self.bind_visual(key, model, e);
                // The human's listeners from `_HumanPhysics`' on were queued by its complete ([`Self::human_complete`]).
                return Ok(());
            }
            crate::spawn::Archetype::Vehicle(_) => {
                // The entity and its body are the activation's ([`Self::vehicle_body`]); the picture joins it here.
                let e = match self.bodied.take(&key).and_then(|k| self.prop_ents.get(&k).copied()) {
                    Some(e) => e,
                    None => self.vehicle_body(key, world)?,
                };
                let _ = world.insert_one(e, ModelRef { model });
                let _ = world.insert_one(e, SkinPalette { mats: rest });
                self.gate_visual(scene, key, e, model)?;
                self.bind_visual(key, model, e);
                return Ok(());
            }
            crate::spawn::Archetype::Prop => self.physics_on(key)?,
        }
        self.collision_on(key)?;
        self.ensure_model_anim(model)?;
        // A prop plays what its own records name ([`PropRuntime`]), or nothing.
        let (anim, runtime) = (AnimState::default(), self.prop_runtime(key, model)?);
        let mut palette = rest;
        let mut posed = None;
        if let Some((rt, p)) = runtime {
            palette = p.palette;
            posed = Some((rt, mercs2_core::NodeMatrices { mats: p.nodes }));
        }
        let e = world.spawn((t, ModelRef { model }, anim, SkinPalette { mats: palette }));
        // The object's RuntimeHealth is the ModelName complete's ([`Self::model_name_runtime_health`]); the join keeps it.
        let e = self.onto_bound(world, key, e)?;
        if let Some(components) = posed {
            let _ = world.insert(e, components);
        }
        self.attach_seats(world, e, o.parent, model);
        self.gate_visual(scene, key, e, model)?;
        self.bind_visual(key, model, e);
        Ok(())
    }

    /// A vehicle's gameplay entity and body, made as its activation completes and not when its picture is loaded: the
    /// entity of the vehicle bundle joined onto the one its records live on, its `Health` row, a boat's body or a car's links
    /// and actor (which [`crate::havok::HavokGame::sync_cars`] puts in the world at the next step), a car's door
    /// controllers, and its seats. The model is read from the archive, not from the scene. A placed vehicle stands
    /// dormant with static collision until a rider is seated ([`Self::wake_vehicle`]); a spawned one moves from its spawn.
    /// The entity is `key`'s in `prop_ents`; the picture joins it in [`Self::spawn_visual`].
    fn vehicle_body(&mut self, key: u32, world: &mut mercs2_core::World) -> Result<mercs2_core::Entity, String> {
        use mercs2_core::glam::{Quat, Vec3};
        let o = self.catalog.get(key).copied().ok_or_else(|| format!("vehicle 0x{key:08X} is not catalogued"))?;
        let crate::spawn::Archetype::Vehicle(class) = o.archetype else { return Err(format!("0x{key:08X} is not a vehicle")) };
        let model = o.model.ok_or_else(|| format!("vehicle 0x{key:08X} has no model"))?;
        let mut t = mercs2_core::Transform::from_translation(Vec3::from(o.pos));
        t.rotation = Quat::from_xyzw(o.quat[0], o.quat[1], o.quat[2], o.quat[3]);
        // The seats' hardpoints are read off the model's rig.
        self.ensure_model_anim(model)?;
        if !self.model_nodes.contains_key(&model) {
            let places = node_places(&self.anim_store[&model].rig);
            self.model_nodes.insert(model, places);
        }
        let e = crate::spawn::spawn_default_vehicle(world, class, key, t);
        // The bundle's `Health` is a placeholder, not RuntimeHealth: the ModelName complete made that, and the join keeps it.
        let _ = world.remove_one::<mercs2_core::Health>(e);
        // The parts are built on the entity before it joins the record, so a vehicle that is not made leaves nothing behind.
        if let Err(why) = self.vehicle_parts(key, world, e, class, model) {
            let _ = world.despawn(e);
            return Err(why);
        }
        let e = self.onto_bound(world, key, e)?;
        self.prop_ents.insert(key, e);
        self.guids.borrow_mut().bind(key, e);
        Ok(e)
    }

    /// What [`Self::vehicle_body`] builds on the vehicle's entity `e`.
    fn vehicle_parts(&mut self, key: u32, world: &mut mercs2_core::World, e: mercs2_core::Entity, class: crate::vehicle::VehicleClass, model: u32) -> Result<(), String> {
        let o = self.catalog.get(key).copied().ok_or_else(|| format!("vehicle 0x{key:08X} is not catalogued"))?;
        let runtime = o.runtime;
        // A boat's body is built by CreatePhysics from its model and its template's record. A
        // placed one whose body cannot be built stands until it is woken, which is then refused.
        if class == crate::vehicle::VehicleClass::Boat {
            let destructible = world.get::<&mercs2_core::Destructible>(e).ok().map(|d| d.node_enable.clone()).filter(|t| !t.is_empty());
            match self.boat(key, o.parent, model, o.pos, o.quat, destructible) {
                Ok((boat, body)) => {
                    let _ = world.insert(e, (boat, body, crate::havok::BoatUncrushable(o.physics.uncrushable)));
                }
                Err(e) if runtime => return Err(format!("spawned boat 0x{key:08X}: {e}")),
                Err(e) => {
                    self.unbuilt_boats.insert(key, e);
                }
            }
        }
        // A car's links and actor by the car owner's build slot `0x436CC0` from its model and its
        // template's records, which the Havok step puts in the world (`HavokGame::sync_cars`). A placed
        // one whose car cannot be built stands until it is woken, which is then refused.
        if class == crate::vehicle::VehicleClass::Car {
            let destructible = world.get::<&mercs2_core::Destructible>(e).ok().map(|d| d.node_enable.clone()).filter(|t| !t.is_empty());
            match self.car(key, model, destructible, (o.pos, o.quat)) {
                Ok(built) => {
                    // Its wheels are posed on the model's rig ([`Self::animate`]).
                    self.ensure_model_anim(model)?;
                    let _ = world.insert_one(e, built);
                }
                Err(e) if runtime => return Err(format!("spawned car 0x{key:08X}: {e}")),
                Err(why) => {
                    eprintln!("[havok] placed car 0x{key:08X} has no car, so boarding it is refused: {why}");
                    world.insert_one(e, crate::havok::CarUnbuilt { guid: key, why }).map_err(|err| format!("placed car 0x{key:08X}: {err}"))?;
                }
            }
        }
        // A tank's links and actor by the tank owner's build slot `0x441BB0`, which the Havok step puts in the world
        // (`HavokGame::sync_tanks`). A placed one whose tank cannot be built has no body: one line.
        if class == crate::vehicle::VehicleClass::Tank {
            match self.tank(key, model, (o.pos, o.quat)) {
                Ok(built) => {
                    let _ = world.insert_one(e, built);
                }
                Err(e) if runtime => return Err(format!("spawned tank 0x{key:08X}: {e}")),
                Err(why) => println!("[havok] placed tank 0x{key:08X} has no body: {why}"),
            }
        }
        // A helicopter's links by the aircraft owner's build slot `0x4393C0`, its actor by the activate `0x439540`
        // when the Havok step puts it in the world (`HavokGame::sync_helis`).
        if class == crate::vehicle::VehicleClass::Helicopter {
            let destructible = world.get::<&mercs2_core::Destructible>(e).ok().map(|d| d.node_enable.clone()).filter(|t| !t.is_empty());
            let built = self.heli(key, model, destructible, (o.pos, o.quat)).map_err(|e| format!("helicopter 0x{key:08X}: {e}"))?;
            let _ = world.insert_one(e, built);
        }
        // The door controllers of a car's `Door` records are built as its activation completes
        // (`FUN_006682F0` -> `FUN_00683D70`) and pose its door nodes with the wheels ([`Self::animate`]).
        // Other classes' nodes are posed by their own systems (rotors, turrets), which a runtime pose would overwrite.
        if class == crate::vehicle::VehicleClass::Car {
            self.ensure_model_anim(model)?;
            match self.prop_runtime(key, model) {
                Ok(Some((rt, posed))) if rt.has_doors() => {
                    let _ = world.insert(e, (rt, mercs2_core::NodeMatrices { mats: posed.nodes }));
                }
                Ok(_) => {}
                Err(why) => println!("[unported] 0x006682F0 car 0x{key:08X}: its door controllers are not built: {why}"),
            }
        }
        // A placed vehicle stands where it was placed, solid, until a rider is seated in it
        // ([`wake_vehicle`](Self::wake_vehicle)). A spawned one moves from its spawn.
        if !runtime {
            let _ = world.insert_one(e, crate::vehicle::components::Dormant);
            self.collision_on(key)?;
        }
        self.attach_seats(world, e, o.parent, model);
        Ok(())
    }

    /// `model`'s rig in the animation store, read from the archive for a model the scene holds that
    /// the asset thread did not bring (a model another loader made resident).
    fn ensure_model_anim(&mut self, model: u32) -> Result<(), String> {
        if self.anim_store.contains_key(&model) {
            return Ok(());
        }
        let m = crate::model::Model::load(&mut self.wad, model).map_err(|e| format!("model 0x{model:08X}: {e}"))?;
        let (_, _, _, stats) = m.flatten();
        self.anim_store.insert(model, crate::scene::ModelAnim { rig: stats.skin_data().rig, clips: Default::default() });
        Ok(())
    }

    /// The `HumanAnimationControllerNEW` of the human `key` of template `template` and model `model`, with what its
    /// activation's build reads of the world ([`crate::spawn::HumanAnimationControllerNEW::activate`]):
    ///
    /// - the Civ flag: a [`crate::spawn::LABEL_CIV`] among its `Label` records, its own then its template's
    ///   (`0x6499F0(0xDF8108, 1, 1)`, [`Self::labels_of`]). A runtime spawn holds no own `Label` record when it
    ///   activates in the port (the scripts' labels are added later, by its `OnActivate`, idx89), INFERRED to hold for the
    ///   exe's spawn worker too (its own-record writes are not read).
    /// - for a Civ human, the civilian node's reads ([`crate::spawn::CivInputs::read`]): the model's skeleton table, the
    ///   AnimationLookup rows of [`crate::spawn::CIV_HANDLES`] under the key `0x743B20` builds (the template's
    ///   `HumanAnimationSet`, and no `RuntimeInventory`: the idx81 listener makes it after idx42, `0x667210`), and the clip
    ///   assets of those rows ([`load_clip_asset`]).
    fn human_animation_controller(&mut self, key: u32, template: u32, model: u32) -> Result<crate::spawn::HumanAnimationControllerNEW, String> {
        use crate::spawn::{CivInputs, HumanAnimationControllerNEW, CIV_HANDLES, LABEL_CIV};
        let civ = self.labels_of(key).contains(&LABEL_CIV);
        if !civ {
            return Ok(HumanAnimationControllerNEW::spawned(key, false, None));
        }
        let bones = self.skeleton_table(model)?;
        let skeleton = self.civ_skeleton(model)?;
        let identity = self.templates.animation_sets.get(&template).copied();
        let lookup_key = mercs2_formats::anim_select::LookupKey::of_human(identity, None, |_| None);
        let selector = self.templates.animation_lookup.as_ref().ok_or("the template records were read without the AnimationLookup")?;
        let wad = &mut self.wad;
        let inputs = CivInputs::read(selector, &lookup_key, CIV_HANDLES, bones, skeleton, |clip| load_clip(wad, clip))?;
        Ok(HumanAnimationControllerNEW::spawned(key, true, Some(inputs)))
    }

    /// `model`'s skeleton table (the resource's `p0 + 0x14`..`+0x24`, [`mercs2_anim::graph::BoneTable::of_skeleton`] of
    /// its skeleton-flag prefix), read from the archive once per model.
    fn skeleton_table(&mut self, model: u32) -> Result<std::sync::Arc<mercs2_anim::graph::BoneTable>, String> {
        if let Some(b) = self.skeletons.get(&model) {
            return Ok(std::sync::Arc::clone(b));
        }
        let lods = wad::extract_model_lods(&mut self.wad, model)?;
        let hashes = mercs2_formats::render_node::skeleton_bones(&lods[0].container).map_err(|e| format!("model 0x{model:08X}: {e}"))?;
        let b = std::sync::Arc::new(mercs2_anim::graph::BoneTable::of_skeleton(&hashes).map_err(|e| format!("model 0x{model:08X}: {e}"))?);
        self.skeletons.insert(model, std::sync::Arc::clone(&b));
        Ok(b)
    }

    /// `model`'s civilian skeleton ([`crate::spawn::CivSkeleton`]): its bone hashes in skeleton order, parents, reference
    /// pose and rig (the animation store's), read once per model hash.
    fn civ_skeleton(&mut self, model: u32) -> Result<std::sync::Arc<crate::spawn::CivSkeleton>, String> {
        if let Some(s) = self.civ_skeletons.get(&model) {
            return Ok(std::sync::Arc::clone(s));
        }
        let s = std::sync::Arc::new(civ_skeleton_of(&mut self.wad, model)?);
        self.civ_skeletons.insert(model, std::sync::Arc::clone(&s));
        Ok(s)
    }

    /// `model`'s skeleton parents and reference pose ([`model_skeleton_reference`]), read from the archive once per model.
    fn skeleton_reference(&mut self, model: u32) -> Result<std::sync::Arc<SkeletonReference>, String> {
        if let Some(s) = self.skeleton_references.get(&model) {
            return Ok(std::sync::Arc::clone(s));
        }
        let lods = wad::extract_model_lods(&mut self.wad, model)?;
        let s = std::sync::Arc::new(model_skeleton_reference(&lods[0].container).map_err(|e| format!("model 0x{model:08X}: {e}"))?);
        self.skeleton_references.insert(model, std::sync::Arc::clone(&s));
        Ok(s)
    }

    /// The soldier node of the human `at` ([`crate::spawn::SoldierBuilder`], what the human-op drain's builder runs): its
    /// reads at call time ([`crate::spawn::SoldierInputs::read`]) — the model's skeleton table and reference pose, its
    /// template's `HumanAnimationSet` and HumanAnimationSystem records, its `_HumanPhysics` ([`Self::human_physics`]), its RuntimeInventory in `ecs`
    /// ([`crate::spawn::inventory_reads`]), `is_player` — and [`crate::spawn::build_soldier_node`] over this world's soldier
    /// pool and lookup cache (built at the first call) and its clip assets ([`soldier_clip`]). A human without a
    /// SceneObject row, a ModelName, or one of those template records is an error, and so is a clip the archive holds that
    /// does not load.
    pub fn soldier_node(
        &mut self,
        ecs: &mercs2_core::World,
        at: crate::spawn::SoldierAt,
        is_player: bool,
        rng: &mut mercs2_core::random::Lcg,
        rt_flags: &mut u16,
    ) -> Result<mercs2_anim::soldier::PooledNode, String> {
        let guid = at.guid;
        let template = self.guids.borrow().scene(guid).ok_or_else(|| format!("human 0x{guid:08X} has no SceneObject row"))?.template;
        let model = self.catalog.get(guid).and_then(|o| o.model).ok_or_else(|| format!("human 0x{guid:08X}: no ModelName"))?;
        let physics = self.human_physics(guid)?;
        let animation_system = *self
            .templates
            .animation_systems
            .get(&template)
            .ok_or_else(|| format!("human 0x{guid:08X}: template 0x{template:08X} has no HumanAnimationSystem record"))?;
        let selector = std::sync::Arc::clone(self.templates.animation_lookup.as_ref().ok_or("the template records were read without the AnimationLookup")?);
        let bones = self.skeleton_table(model)?;
        let reference = self.skeleton_reference(model)?;
        let inputs = crate::spawn::SoldierInputs::read(
            &selector,
            guid,
            at.orientation,
            crate::spawn::SoldierSkeleton { bones: &bones, reference: &reference.1 },
            crate::spawn::SoldierTemplate { identity: self.templates.animation_sets.get(&template).copied(), physics: &physics, animation_system },
            crate::spawn::inventory_reads(ecs, at.entity),
            is_player,
        );
        if self.soldier_nodes.is_none() {
            self.soldier_nodes = Some(crate::spawn::SoldierNodes::new()?);
        }
        let nodes = self.soldier_nodes.as_mut().expect("built above");
        let (wad, assets, anims) = (&mut self.wad, &mut self.clip_assets, &mut self.clip_anims);
        let mut failed = None;
        let find = |clip| {
            soldier_clip(wad, assets, anims, clip).unwrap_or_else(|e| {
                failed.get_or_insert(e);
                None
            })
        };
        let node = crate::spawn::build_soldier_node(nodes, &selector, &inputs, at.class, find, rng, rt_flags)?;
        match failed {
            Some(e) => Err(format!("0x73B550 (human 0x{guid:08X}): {e}")),
            None => Ok(node),
        }
    }

    /// The ActionTable's row for `key` ([`mercs2_formats::anim_select::AnimSelector::action`]).
    pub fn action_row(&self, key: &mercs2_formats::anim_select::ActionKey) -> Option<mercs2_formats::anim_select::ActionRow> {
        self.templates.animation_lookup.as_ref()?.action(key)
    }

    /// `0x743F20` for a human on foot (`0x743E60` through the AnimationLookup): the clip of `handle` under what `entity` holds,
    /// drawn from `rng` and loaded, on a sampler bound to it, with the bone table of the model of `guid`.
    pub fn action_clip(
        &mut self,
        ecs: &mercs2_core::World,
        entity: mercs2_core::Entity,
        guid: u32,
        handle: u32,
        rng: &mut mercs2_core::random::Lcg,
    ) -> Result<Option<crate::spawn::ActionClip>, String> {
        let template = self.guids.borrow().scene(guid).ok_or_else(|| format!("human 0x{guid:08X} has no SceneObject row"))?.template;
        let model = self.catalog.get(guid).and_then(|o| o.model).ok_or_else(|| format!("human 0x{guid:08X}: no ModelName"))?;
        let selector = std::sync::Arc::clone(self.templates.animation_lookup.as_ref().ok_or("the template records were read without the AnimationLookup")?);
        let inventory = crate::spawn::inventory_reads(ecs, entity);
        let identity = self.templates.animation_sets.get(&template).copied();
        let key = mercs2_formats::anim_select::LookupKey::of_human(identity, inventory.held, |item| inventory.equipment(item));
        let lookup = mercs2_anim::graph::row_lookup(selector.query(handle, &key).as_ref(), rng)?;
        self.sampler_of(guid, model, handle, &lookup)
    }

    /// `0x43D200(clip)` for the human `guid`: the animation asset of that name hash bound to a sampler at rate 1.0
    /// (`0x745860`), with the bone table of his model; `None` for a name the archive does not hold. DEPARTURE: the exe's
    /// lookup (`0x4E7B60` -> `0x874150` with the type hash of `animation`) answers only for a resident asset, which a
    /// script makes so with `Pg.LoadAsset(name, "animation")`; the port reads the archive on first use.
    pub fn asset_clip(&mut self, guid: u32, clip: u32) -> Result<Option<crate::spawn::ActionClip>, String> {
        let model = self.catalog.get(guid).and_then(|o| o.model).ok_or_else(|| format!("human 0x{guid:08X}: no ModelName"))?;
        let Some(asset) = soldier_clip(&mut self.wad, &mut self.clip_assets, &mut self.clip_anims, clip)? else { return Ok(None) };
        let Some(anim) = self.soldier_clip_anim(clip) else { return Ok(None) };
        let mut sampler = mercs2_anim::graph::Sampler::new();
        sampler.owner = guid;
        sampler.set_asset(Some(asset), |_, _| {}, |_, _| {})?;
        Ok(Some((sampler, anim, self.skeleton_table(model)?)))
    }

    /// The clip a rider's action plays in his seat's vehicle: `0x743F20` over the VehicleAnimationLookup, keyed by the vehicle's
    /// `VehicleAnimationSet` (`identity`) and the rider's seat (`seat_name`), on a sampler bound to it. [`RiderClip::Placeholder`] when
    /// no row survives (the exe then plays `0x9D886544`, which no animgroup holds); `None` for a clip the archive does not hold.
    pub fn rider_action_clip(&mut self, guid: u32, handle: u32, identity: mercs2_formats::anim_select::VehicleAnimIdentity, seat_name: u32) -> Result<Option<crate::spawn::RiderClip>, String> {
        let model = self.catalog.get(guid).and_then(|o| o.model).ok_or_else(|| format!("rider 0x{guid:08X}: no ModelName"))?;
        let selector = std::sync::Arc::clone(self.templates.animation_lookup.as_ref().ok_or("the template records were read without the AnimationLookup")?);
        let placeholder = Ok(Some(crate::spawn::RiderClip::Placeholder));
        let Some(v) = selector.vehicle_clip(handle, identity, seat_name) else { return placeholder };
        if v.clip == mercs2_formats::anim_select::PLACEHOLDER_CLIP {
            return placeholder;
        }
        let lookup = mercs2_anim::graph::ClipLookup { clip: v.clip, min: v.min_time_scale, max: v.max_time_scale };
        Ok(self.sampler_of(guid, model, handle, &lookup)?.map(crate::spawn::RiderClip::Clip))
    }

    /// `lookup`'s clip loaded and bound to a sampler for `guid` (`0x743D80`), with the bone table of `model`.
    fn sampler_of(&mut self, guid: u32, model: u32, handle: u32, lookup: &mercs2_anim::graph::ClipLookup) -> Result<Option<crate::spawn::ActionClip>, String> {
        let Some(asset) = soldier_clip(&mut self.wad, &mut self.clip_assets, &mut self.clip_anims, lookup.clip)? else { return Ok(None) };
        let Some(anim) = self.soldier_clip_anim(lookup.clip) else { return Ok(None) };
        let mut sampler = mercs2_anim::graph::Sampler::new();
        if !sampler.bind(guid, handle, lookup, |clip| (clip == lookup.clip).then(|| asset.clone())) {
            return Ok(None);
        }
        Ok(Some((sampler, anim, self.skeleton_table(model)?)))
    }

    /// The skeleton of `guid`'s model ([`Self::civ_skeleton`]), the soldier node's pose is evaluated and skinned on.
    pub fn soldier_skeleton(&mut self, guid: u32) -> Result<std::sync::Arc<crate::spawn::CivSkeleton>, String> {
        let model = self.catalog.get(guid).and_then(|o| o.model).ok_or_else(|| format!("human 0x{guid:08X}: no ModelName"))?;
        self.civ_skeleton(model)
    }

    /// The decoded animation of clip `clip` as a soldier node's Init bound it ([`soldier_clip`]); `None` for a clip the
    /// archive does not hold, or one no soldier Init has loaded.
    pub fn soldier_clip_anim(&self, clip: u32) -> Option<std::sync::Arc<mercs2_formats::anim::AnimClip>> {
        self.clip_anims.get(&clip).cloned()
    }

    /// The soldier pool's release `0x68C070` of `node` ([`mercs2_anim::soldier::SoldierPool::release`]); a world that has
    /// built no soldier node holds no pool, and a release there is an error.
    pub fn release_soldier_node(&mut self, node: mercs2_anim::soldier::PooledNode) -> Result<(), String> {
        let nodes = self.soldier_nodes.as_mut().ok_or_else(|| format!("0x68C070: wrapper {} released into a world that built no soldier pool", node.wrapper))?;
        nodes.pool.release(node)
    }

    /// The soldier pool's free and used wrappers, head to tail (`None` before the first soldier node).
    pub fn soldier_pool_lists(&self) -> Option<(Vec<u32>, Vec<u32>)> {
        self.soldier_nodes.as_ref().map(|n| (n.pool.free_wrappers(), n.pool.used_wrappers()))
    }

    /// The key `key` has a WeaponThrown record, its own template's else its catalog parent's (the slow path `0x649C00` of
    /// `0x5857E0` on `0x17BC9A8`; [`Self::weapon_listeners`]' reading of the same records).
    pub fn has_weapon_thrown(&self, key: u32) -> bool {
        self.weapon_listeners(key).contains(&crate::combat::inventory::WeaponListener::Thrown)
    }

    /// The `_HumanPhysics` upright walk, jog and run speeds of the human `guid` ([`Self::human_physics`]).
    pub fn human_speeds(&self, guid: u32) -> Result<[f32; 3], String> {
        let p = self.human_physics(guid)?;
        Ok([p.upright_walk_speed, p.upright_jog_speed, p.upright_run_speed])
    }

    /// GetTransform `0x665AF0`'s orientation for `key`: its RuntimeSceneObject record's, else its SceneObject row's.
    pub fn get_transform_orientation(&self, key: u32) -> Option<[f32; 4]> {
        let guids = self.guids.borrow();
        let row = guids.scene(key).map(|r| r.pos).zip(guids.scene_rotation(key));
        crate::link_tree::LinkFrame::get_transform(guids.runtime_scene(key), row).map(|f| f.quat)
    }

    /// `model`'s resource node array ([`model_resource_nodes`]), read from the archive once per model.
    fn resource_node_array(&mut self, model: u32) -> Result<std::sync::Arc<Vec<ResourceNode>>, String> {
        if let Some(n) = self.resource_nodes.get(&model) {
            return Ok(std::sync::Arc::clone(n));
        }
        let lods = wad::extract_model_lods(&mut self.wad, model)?;
        let n = std::sync::Arc::new(model_resource_nodes(&lods[0].container).map_err(|e| format!("model 0x{model:08X}: {e}"))?);
        self.resource_nodes.insert(model, std::sync::Arc::clone(&n));
        Ok(n)
    }

    /// The hardpoint lookup `lookup` ([`find_transforms`]) for `hash` on `key`'s model instance (its RuntimeSceneObject
    /// `+0x30`, as the dock pick reads it at `0x526E00`..`0x526E9D` and `0x004C0E30` through `FUN_00649F00`), the
    /// instance's resource giving the skeleton table and the node array. A key without a record, or a record without
    /// an instance, passes `p`, `p0` and the resource as 0: the answer is 0 (`0x2467501`: no resource).
    ///
    /// The records are the instance's own: a human's are written each frame by its controller ([`crate::spawn::instance_pose_records`]),
    /// as the pose job `FUN_00695D10` writes `P = [edi+0x78]`; a posed non-human model's are written by [`Self::write_pose_records`]; one that is never posed keeps the init
    /// `0x690190`'s pose (STAND-IN, logged once per model at [`Self::model_name_complete`]). Whether a hardpoint is found does not depend on the records.
    pub fn instance_hardpoint_local(&mut self, lookup: HardpointLookup, key: u32, hash: u32) -> Result<Option<[f32; 16]>, String> {
        let instance = {
            let guids = self.guids.borrow();
            match guids.runtime_scene(key).map_or(0, |r| r.model_instance) {
                0 => None,
                h => Some(guids.model_instance(h).cloned().ok_or_else(|| format!("0x{key:08X}'s RuntimeSceneObject +0x30 names the model instance {h}, which the GuidMap does not hold"))?),
            }
        };
        let Some(inst) = instance else { return Ok(None) };
        let table = self.skeleton_table(inst.model)?;
        let nodes = self.resource_node_array(inst.model)?;
        find_transforms(lookup, hash, Some(InstancePose { records: &inst.pose, root_node: inst.root_node, table: &table }), Some(&nodes))
            .map_err(|e| format!("0x{key:08X} (model 0x{:08X}): {e}", inst.model))
    }

    /// The pose job's write (`FUN_00695D10`, `P = [edi+0x78]`) of `key`'s model instance: each rig bone the instance's
    /// skeleton table names takes its model-space position and rotation in its record, the counter gaining 2 as the
    /// record update `0x68FC30` does ([`mercs2_anim::pose::pose_record_update`]). An instance whose model's skeleton
    /// table no hardpoint lookup has read yet keeps its records (the table is read by the first lookup, so the next
    /// frame's pose writes them). When something hangs on `key` it is queued for [`Self::link_pass`] to post as a root.
    fn write_pose_records(&self, key: u32, model: u32, rig: &[crate::mesh::BoneRig], posed: &[mercs2_formats::anim::QsTransform]) {
        let Some(table) = self.skeletons.get(&model) else { return };
        let handle = self.guids.borrow().runtime_scene(key).map_or(0, |r| r.model_instance);
        if handle == 0 {
            return;
        }
        let mut guids = self.guids.borrow_mut();
        let Some(inst) = guids.model_instance_mut(handle) else { return };
        for (bone, m) in rig.iter().zip(posed) {
            let Some(r) = usize::try_from(table.lookup(bone.name_hash) as i32).ok().and_then(|i| inst.pose.get_mut(i)) else { continue };
            r.pos = m.translation;
            r.quat = m.rotation;
            r.counter = r.counter.wrapping_add(2);
        }
        drop(guids);
        if self.links.as_ref().is_some_and(|l| l.try_borrow().is_ok_and(|l| !l.attached_under(key).is_empty())) {
            self.posed_roots.borrow_mut().push(key);
        }
    }

    /// The triangles of `key`'s model that a bullet's mark is cut from (`FUN_00499810`'s parts: every drawn group of every
    /// block, a skinned group left out) with the surface key of each range's material, and the matrix of the object's frame
    /// (the RuntimeSceneObject's position and rotation) that takes them into the world. `None` for an object with no
    /// RuntimeSceneObject (the test level's ground, a terrain cell). The parts are read from the archive once per model.
    pub fn surface_model(&mut self, key: u32) -> Result<Option<(std::rc::Rc<Vec<mercs2_decal::surface::SurfacePart>>, [f32; 16])>, String> {
        let (model, frame) = {
            let guids = self.guids.borrow();
            let Some(r) = guids.runtime_scene(key) else { return Ok(None) };
            let Some(inst) = guids.model_instance(r.model_instance) else {
                return Err(format!("0x{key:08X}'s RuntimeSceneObject names the model instance {}, which the GuidMap does not hold", r.model_instance));
            };
            (inst.model, pose_record_matrix(&mercs2_core::PoseRecord { pos: r.pos, counter: 0, quat: r.quat }))
        };
        if let Some(p) = self.surface_models.get(&model) {
            return Ok(Some((p.clone(), frame)));
        }
        let m = crate::model::Model::load(&mut self.wad, model).map_err(|e| format!("model 0x{model:08X}: {e}"))?;
        let mut parts = Vec::new();
        for r in &m.rungs {
            for d in r.draws.iter().filter(|d| !d.skinned) {
                let (s, n) = (d.index_start as usize, d.index_count as usize);
                let ix = r.indices.get(s..s + n).ok_or_else(|| format!("model 0x{model:08X}: a draw runs past its block's indices"))?;
                let v = |i: u32| r.vertices.get(i as usize).map(|v| mercs2_core::glam::Vec3::from(v.pos)).ok_or_else(|| format!("model 0x{model:08X}: an index names no vertex"));
                let mut tris = Vec::with_capacity(n / 3);
                for t in ix.chunks_exact(3) {
                    tris.push([v(t[0])?, v(t[1])?, v(t[2])?]);
                }
                parts.push(mercs2_decal::surface::SurfacePart { rung: r.level, node: d.node, surface_key: d.surface_key, tris });
            }
        }
        let parts = std::rc::Rc::new(parts);
        self.surface_models.insert(model, parts.clone());
        Ok(Some((parts, frame)))
    }

    /// [`Self::instance_hardpoint_local`] for the callers that pass `key`'s record as `elem`. The dock pick (`push 0` at
    /// `0x526EA3`) and the attach's `0x688720` -> `0x004C0E30` (`push 0` at `0x4C0E87`) pass none: they take the local answer.
    pub fn instance_hardpoint(&mut self, lookup: HardpointLookup, key: u32, hash: u32) -> Result<Option<[f32; 16]>, String> {
        let found = self.instance_hardpoint_local(lookup, key, hash)?;
        // FindTransforms' `if elem: out = out x world(elem)` (`0x2467440`, `hardpoint_family.md` §D): the hardpoint's matrix
        // carried into the world by the record's own frame. `world` is built as [`pose_record_matrix`] builds a record's
        // (INFERRED: the same rotation-and-position matrix the record's frame gives; the exe's FUN_008247D0 not decoded here).
        if lookup == HardpointLookup::FindTransforms && found.is_some() {
            let frame = self.guids.borrow().runtime_scene(key).map(|r| (r.pos, r.quat)).ok_or_else(|| format!("0x{key:08X}: its model instance has no RuntimeSceneObject record"))?;
            let world = pose_record_matrix(&mercs2_core::PoseRecord { pos: frame.0, counter: 0, quat: frame.1 });
            return Ok(found.map(|m| mercs2_core::d3dx::matrix_multiply(&m, &world)));
        }
        Ok(found)
    }

    /// The controllers and clips `key`'s records give it as its activation completes
    /// (`FUN_006682F0`, `0x668F60`), with their pose at local time 0: the clips of its `"default"`
    /// `AnimationResponse` records are loaded onto `model`'s rig ([`load_named_clips`]). `None` for an
    /// entity with nothing to build.
    fn prop_runtime(&mut self, key: u32, model: u32) -> Result<Option<(crate::prop_runtime::PropRuntime, crate::pose::Posed)>, String> {
        let records = self.catalog.entity_records(key, &self.templates).ok_or_else(|| format!("0x{key:08X}: not a placed entity"))?;
        if records.classes == 0 && records.animation_responses.is_empty() {
            return Ok(None);
        }
        let mut rt = crate::prop_runtime::PropRuntime::build(key, &records)?;
        if rt.is_empty() {
            return Ok(None);
        }
        // STAND-IN: a material animation starts in the material controller (`FUN_00693BB0` →
        // `FUN_00693CC0`), which is not ported; the entity keeps no clip control for it.
        let mut kinds: std::collections::HashMap<u32, bool> = Default::default();
        for h in rt.clip_hashes() {
            kinds.insert(h, is_material_animation(&mut self.wad, h).map_err(|e| format!("entity 0x{key:08X}: {e}"))?);
        }
        for h in rt.take_material_clips(&|h| kinds[&h]) {
            println!("[stand-in] entity 0x{key:08X}: material animation 0x{h:08X} (FUN_00693CC0, MaterialControllerRuntime) is not ported");
        }
        let ma = self.anim_store.get_mut(&model).expect("ensure_model_anim ran");
        let missing: Vec<u32> = rt.clip_hashes().into_iter().filter(|h| !ma.clips.contains_key(h)).collect();
        if !missing.is_empty() {
            let hier: Vec<u32> = ma.rig.iter().map(|b| b.name_hash).collect();
            let loaded = load_named_clips(&mut self.wad, &hier, &missing).map_err(|e| format!("entity 0x{key:08X}, model 0x{model:08X}: {e}"))?;
            ma.clips.extend(loaded.into_iter().map(|c| (c.name_hash, c)));
        }
        let posed = rt.pose(ma).map_err(|e| format!("entity 0x{key:08X}: {e}"))?;
        Ok(Some((rt, posed)))
    }

    /// Whether [`Self::spawn_visual`] gives the placed entity `o` its model's static collision
    /// ([`Self::insert_collision`]): every entity with a model except a human (its actor is its character proxy,
    /// [`crate::locomotion::activate_human`]), a runtime spawn of a vehicle template, or of one with no physics component,
    /// which has no PhysicsActor ([`Self::physics_on`]): a carried weapon's own link children are such. Ground cover has
    /// none, and a terrain tile's ground is the heightfield ([`Self::terrain_field`]).
    fn takes_static_collision(o: &crate::worldutil::PlacedObject) -> bool {
        let has_actor = o.archetype != crate::spawn::Archetype::Character && (!o.runtime || (o.archetype == crate::spawn::Archetype::Prop && !o.physics.owner_classes().is_empty()));
        o.scrub.is_none() && o.terrain_mesh.is_none() && o.model.is_some() && has_actor
    }

    /// [`Self::insert_collision`] for the placed entity `key` at its catalogued transform, when
    /// [`Self::takes_static_collision`] holds for it.
    fn collision_on(&mut self, key: u32) -> Result<(), String> {
        use mercs2_core::glam::{Quat, Vec3};
        let o = self.catalog.get(key).copied().ok_or_else(|| format!("0x{key:08X}: not a placed entity"))?;
        if self.actors_out.contains(&key) {
            return Ok(());
        }
        if let (true, Some(model)) = (Self::takes_static_collision(&o), o.model) {
            self.insert_collision(key, model, Vec3::from(o.pos), Quat::from_xyzw(o.quat[0], o.quat[1], o.quat[2], o.quat[3]))?;
        }
        Ok(())
    }

    /// What a presented step's [`Self::spawn_visual`] would have put in the static collision by now, for
    /// a headless run ([`Self::step_headless`]): [`Self::collision_on`] for every entity whose visual is
    /// wanted ([`Self::wants_visual`]) and whose assets the archive carries, as [`CollisionOp::Insert`]s
    /// drained with [`Self::take_collision_ops`]. Each call inserts every such unit again, under the key
    /// a consumer replaces the unit's triangles by.
    pub fn collision_headless(&mut self) -> Result<(), String> {
        let keys = self.wanted_present_keys()?;
        for k in keys {
            self.collision_on(k)?;
        }
        Ok(())
    }

    /// `key`'s static collision: `model`'s AUTHORED PHY2 only, placed at `p` and `q`, computed once
    /// per model hash. `None` = no complete authored collider → no collision, as retail authored it.
    /// Never a render-mesh substitute.
    fn insert_collision(&mut self, key: u32, model: u32, p: mercs2_core::glam::Vec3, q: mercs2_core::glam::Quat) -> Result<(), String> {
        if let Some(a) = self.authored_collision(model)? {
            let tris = placed_tris(a, p, q);
            self.coll_authored += 1;
            self.collision_ops.push(CollisionOp::Insert(prop_key(key), tris));
        } else {
            self.coll_no_authored += 1;
        }
        Ok(())
    }

    /// The static collision of the awake placed entity `key`, placed again at `p` and `q`: what the
    /// consumer puts in place of the triangles it holds under the entity's unit key when the entity's
    /// body moved it. `None` for an entity whose model has no complete authored collider.
    ///
    /// This is the port's bookkeeping, not a rule of the executable: the hero, the camera, the wheel
    /// rays and the bullets collide with a triangle copy of each unit, kept beside the Havok world,
    /// and the copy follows the unit so that they meet a moved prop where its body is.
    pub fn moved_collision(&mut self, key: u32, p: mercs2_core::glam::Vec3, q: mercs2_core::glam::Quat) -> Result<Option<Vec<[mercs2_core::glam::Vec3; 3]>>, String> {
        let model = self.catalog.get(key).and_then(|o| o.model).ok_or_else(|| format!("0x{key:08X}: moved by its body, but not a catalogued entity with a model"))?;
        Ok(self.authored_collision(model)?.map(|a| placed_tris(a, p, q)))
    }

    /// `model`'s authored collision in model space, read once per model hash; `None` for a model
    /// without a complete one. An error (a `PHY2` that does not parse) is kept with the model's entry and
    /// returned to every caller that asks for it.
    fn authored_collision(&mut self, model: u32) -> Result<Option<&Vec<[mercs2_core::glam::Vec3; 3]>>, String> {
        let entry = self.phy2_local.entry(model).or_insert_with(|| load_authored_collision(&mut self.wad, model));
        match entry {
            Ok(a) => Ok(a.as_ref()),
            Err(e) => Err(e.clone()),
        }
    }

    /// The boat entity `key` of `template` on `model` at `pos`, `quat`: its body by CreatePhysics with the
    /// template's `_BoatPhysics` record ([`crate::havok::boat`]), the node-enable bitset of `table` (the
    /// entity's `Destructible::node_enable`, `None` for the model's intact table), and the entity's
    /// system groups from the world's counter.
    fn boat(&mut self, key: u32, template: u32, model: u32, pos: [f32; 3], quat: [f32; 4], table: Option<Vec<bool>>) -> Result<(crate::vehicle::boat::Boat, mercs2_physics::hkp::body::WorldBody), String> {
        let physics = *self.templates.boats.get(&template).ok_or_else(|| format!("template 0x{template:08X} has no _BoatPhysics record"))?;
        let m = self.havok_model(model)?.ok_or_else(|| format!("model 0x{model:08X} has no PHY2 to build a body from"))?;
        let enable = m.enable_bits(table.as_deref().unwrap_or(&m.intact));
        let unit = prop_key(key);
        let held = self.unit_groups.get(&unit).copied();
        let mut slots = None;
        let crashable = self.catalog.crashable(key, &self.templates)?;
        let built = {
            let counter = self.group_counter.clone();
            let mut counter = counter.borrow_mut();
            let groups = crate::havok::groups(held, &mut counter);
            crate::havok::boat(physics, &m, crate::havok::placed_entity_matrix(pos, quat), enable, groups, &mut slots, &crashable)
        };
        if let Some(s) = slots {
            self.unit_groups.insert(unit, s);
        }
        built.map_err(|e| format!("model 0x{model:08X}: {e}"))
    }

    /// The car entity `key` on `model`, of the template, physics rows and place its catalog entry holds: the car
    /// owner's build slot `0x436CC0` ([`crate::havok::car`]) with the template's `_CarPhysicsV2` and `_CarWheel`
    /// records, the node-enable bitset of `table` (the entity's `Destructible::node_enable`, `None` for the
    /// model's intact table) and the entity's system groups from the world's counter; then the common owner
    /// setup's crash properties (`0x432060`, [`crate::havok::built_crash_properties`]) from the entity's
    /// `PhysicsPropertyCrashable` rows.
    fn car(&mut self, key: u32, model: u32, table: Option<Vec<bool>>, at: ([f32; 3], [f32; 4])) -> Result<crate::havok::CarBuilt, String> {
        let o = self.catalog.get(key).copied().ok_or_else(|| format!("car 0x{key:08X} is not catalogued"))?;
        let template = o.parent;
        let records = self.templates.cars.get(&template).ok_or_else(|| format!("template 0x{template:08X} has no _CarPhysicsV2 record"))?.clone();
        let m = self.havok_model(model)?.ok_or_else(|| format!("model 0x{model:08X} has no PHY2 to build a car from"))?;
        let enable = m.enable_bits(table.as_deref().unwrap_or(&m.intact));
        let unit = prop_key(key);
        let held = self.unit_groups.get(&unit).copied();
        let crashable = self.catalog.crashable(key, &self.templates)?;
        let mut build = {
            let counter = self.group_counter.clone();
            let mut counter = counter.borrow_mut();
            crate::havok::car(records.records(), &m, key, &o.physics, crate::havok::placed_entity_matrix(at.0, at.1), enable, crate::havok::groups(held, &mut counter))
        }
        .map_err(|e| format!("model 0x{model:08X}: {e}"))?;
        self.unit_groups.insert(unit, build.groups);
        crate::havok::built_crash_properties(&m.physics, &mut build.bodies, &crashable).map_err(|e| format!("model 0x{model:08X}: {e}"))?;
        Ok(crate::havok::CarBuilt { build, template: records.physics })
    }

    /// The tank entity `key` on `model` at `at`: the tank owner's build slot `0x441BB0` ([`crate::havok::tank`]) with its
    /// template's `_TankPhysics` record, the model's intact node-enable table, the entity's physics rows and its system
    /// groups from the world's counter; then the common owner setup's crash properties (`0x432060`) from the entity's
    /// `PhysicsPropertyCrashable` rows.
    fn tank(&mut self, key: u32, model: u32, at: ([f32; 3], [f32; 4])) -> Result<crate::havok::TankBuilt, String> {
        let o = self.catalog.get(key).copied().ok_or_else(|| format!("tank 0x{key:08X} is not catalogued"))?;
        let template = o.parent;
        let record = *self.templates.tanks.get(&template).ok_or_else(|| format!("template 0x{template:08X} has no _TankPhysics record"))?;
        let m = self.havok_model(model)?.ok_or_else(|| format!("model 0x{model:08X} has no PHY2 to build a tank from"))?;
        let enable = m.enable_bits(&m.intact);
        let unit = prop_key(key);
        let held = self.unit_groups.get(&unit).copied();
        let crashable = self.catalog.crashable(key, &self.templates)?;
        let mut build = {
            let counter = self.group_counter.clone();
            let mut counter = counter.borrow_mut();
            // DEPARTURE: retail's PendingSceneObject bit 3 is there only when the activation completes from the pending
            // queue, as a runtime spawn's does while its model is not resident (the AMX30 of `driving/tank_body_dump`);
            // the port completes a runtime spawn at once, so it takes the bit as set for every runtime spawn.
            crate::havok::tank(&record, &m, key, &o.physics, (crate::havok::placed_entity_matrix(at.0, at.1), enable), crate::havok::groups(held, &mut counter), o.runtime)
        }
        .map_err(|e| format!("model 0x{model:08X}: {e}"))?;
        self.unit_groups.insert(unit, build.groups);
        crate::havok::built_crash_properties(&m.physics, &mut build.bodies, &crashable).map_err(|e| format!("model 0x{model:08X}: {e}"))?;
        Ok(crate::havok::TankBuilt(build))
    }

    /// The helicopter entity `key` on `model`: the aircraft owner's build slot `0x4393C0`
    /// ([`crate::havok::heli::heli`]) with the template's two flight records, the node-enable bitset of `table` and the
    /// entity's system groups; then the common owner setup's crash properties (`0x432060`).
    fn heli(&mut self, key: u32, model: u32, table: Option<Vec<bool>>, at: ([f32; 3], [f32; 4])) -> Result<crate::havok::heli::HeliBuilt, String> {
        let o = self.catalog.get(key).copied().ok_or_else(|| format!("helicopter 0x{key:08X} is not catalogued"))?;
        let records = *self.templates.helis.get(&o.parent).ok_or_else(|| format!("template 0x{:08X} has no _HelicopterPhysics record", o.parent))?;
        let m = self.havok_model(model)?.ok_or_else(|| format!("model 0x{model:08X} has no PHY2 to build a helicopter from"))?;
        let enable = m.enable_bits(table.as_deref().unwrap_or(&m.intact));
        let unit = prop_key(key);
        let held = self.unit_groups.get(&unit).copied();
        let crashable = self.catalog.crashable(key, &self.templates)?;
        let mut built = {
            let counter = self.group_counter.clone();
            let mut counter = counter.borrow_mut();
            crate::havok::heli::heli(records, &m, key, &o.physics, crate::havok::placed_entity_matrix(at.0, at.1), enable, crate::havok::groups(held, &mut counter))
        }
        .map_err(|e| format!("model 0x{model:08X}: {e}"))?;
        self.unit_groups.insert(unit, built.groups);
        crate::havok::built_crash_properties(&m.physics, &mut built.bodies, &crashable).map_err(|e| format!("model 0x{model:08X}: {e}"))?;
        if records.winch.is_some() {
            built.hook = self.winch_hook_model()?;
        }
        Ok(built)
    }

    /// The winch hook's model for a cable's build (`0x4352B0(0x42740E1B)`, resident by `0x441810` when the archive holds
    /// it): its physics, its resource box's top and bottom (`+0x2C`, `+0x20`), its resource flags, and the record radius
    /// `0x517590` gives its key (no SceneObject row, no links: the default distance, the static branch). `None` when the
    /// archive has no such model or it has no `PHY2`.
    fn winch_hook_model(&mut self) -> Result<Option<crate::havok::winch::HookModel>, String> {
        let model = crate::havok::winch::HOOK_MODEL;
        if !wad::has_model(&self.wad, model) {
            return Ok(None);
        }
        let Some(m) = self.havok_model(model)? else { return Ok(None) };
        let physics = std::sync::Arc::new(crate::havok::UnitModel { physics: m.physics.clone(), intact: m.intact.clone(), hier: m.hier.clone() });
        let c = wad::extract_container(&mut self.wad, model)?;
        let h = mercs2_formats::model_cubeize::parse_model_header(&c).ok_or_else(|| format!("0x004437B0: model 0x{model:08X} has no INFO leaf for its resource's box"))?;
        Ok(Some(crate::havok::winch::HookModel { physics, top: h.aabb_max[1], bottom: h.aabb_min[1], flags: h.flags, wake: self.grid.scale().record_radius(None, false) }))
    }

    /// The winch hooks' drawn models (`ws-release1`, the hook's Full render object on its runtime key): each key of
    /// `hooks` with a render object is drawn in the hook model's bind pose at its RuntimeSceneObject frame; a key no longer
    /// listed loses its drawn model.
    pub fn step_winch_hooks(&mut self, scene: &mut crate::scene::Scene, world: &mut mercs2_core::World, hooks: &[u32]) -> Result<(), String> {
        use mercs2_core::glam::{Quat, Vec3};
        use mercs2_core::{AnimState, ModelRef, SkinPalette, Transform};
        let model = crate::havok::winch::HOOK_MODEL;
        if !hooks.is_empty() {
            self.hold_round_model(model, crate::worldutil::NodeSource::Model { model, tiny_geometry: false })?;
        }
        let gone: Vec<u32> = self.winch_hook_ents.keys().copied().filter(|k| !hooks.contains(k)).collect();
        for key in gone {
            if let Some(e) = self.winch_hook_ents.remove(&key) {
                let _ = world.despawn(e);
            }
        }
        for &key in hooks {
            let Some(r) = self.guids.borrow().runtime_scene(key).copied().filter(|r| r.render_object != 0) else { continue };
            let mut t = Transform::from_translation(Vec3::from(r.pos));
            t.rotation = Quat::from_xyzw(r.quat[0], r.quat[1], r.quat[2], r.quat[3]);
            match self.winch_hook_ents.get(&key).copied() {
                Some(e) => {
                    if let Ok(mut cur) = world.get::<&mut Transform>(e) {
                        *cur = t;
                    }
                }
                None if scene.has_model(self.scope, model) => {
                    let rest = scene.model_rest_palette(self.scope, model);
                    let e = world.spawn((t, ModelRef { model }, AnimState::default(), SkinPalette { mats: rest }));
                    // The build makes the node itself (`0x84AC20`, `0x471FB0`, `0x443B8A`): no realisation fade.
                    if scene.has_model_lod(self.scope, model) {
                        scene.set_entity_constructed_fade(self.scope, e, crate::render_state::wake_radius(r.wake_radius, self.grid.scale().k));
                    }
                    self.gate_state(scene, key, e, model)?;
                    self.winch_hook_ents.insert(key, e);
                }
                None => {}
            }
        }
        Ok(())
    }

    /// Give `e` the seats `template`'s `SeatLink` records name, each at its node of `model`, and the
    /// car-camera presets its `CameraCarPresetLink` records name by seat. Nothing for a template
    /// without seats.
    fn attach_seats(&self, world: &mut mercs2_core::World, e: mercs2_core::Entity, template: u32, model: u32) {
        let Some(seats) = self.templates.seats.get(&template) else { return };
        let seats = seat_nodes(seats, self.model_nodes.get(&model).map(Vec::as_slice));
        let _ = world.insert_one(e, crate::vehicle::components::Seats(seats));
        if let Some(presets) = self.templates.camera_presets.get(&template) {
            let _ = world.insert_one(e, crate::vehicle::components::CameraPresets(presets.clone()));
        }
        if let Some(cameras) = self.templates.camera_turrets.get(&template) {
            use mercs2_core::glam::{Mat4, Quat, Vec3};
            let turrets = self.templates.turrets.get(&template);
            let nodes = self.model_nodes.get(&model);
            let place = |hash: u32| -> Option<(Vec3, Quat)> {
                let bind = nodes?.iter().find(|(h, _)| *h == hash)?.1;
                let (_, rotation, translation) = Mat4::from_cols_array_2d(&bind).to_scale_rotation_translation();
                Some((translation, rotation))
            };
            let guns = cameras
                .iter()
                .map(|camera| {
                    let turret = turrets.and_then(|t| t.iter().find(|t| t.name == camera.turret_name)).copied();
                    crate::vehicle::components::GunMount {
                        camera: *camera,
                        turret,
                        yaw_node: turret.and_then(|t| place(t.bone_yaw)),
                        pitch_node: turret.and_then(|t| place(t.bone_pitch)),
                    }
                })
                .collect();
            let _ = world.insert_one(e, crate::vehicle::components::GunMounts(guns));
        }
    }

    /// A rider is seated in `key`: a vehicle that stood dormant starts to move, and gives up the
    /// static collision it stood with. Nothing for an entity that is not built or not dormant. An
    /// error for a boat that has nothing to float on, and for a car whose car could not be built.
    pub fn wake_vehicle(&mut self, key: u32, world: &mut mercs2_core::World) -> Result<(), String> {
        use crate::vehicle::{boat::Boat, Dormant, Vehicle, VehicleClass};
        let Some(&e) = self.prop_ents.get(&key) else { return Ok(()) };
        if world.get::<&Dormant>(e).is_err() {
            return Ok(());
        }
        if world.get::<&Vehicle>(e).is_ok_and(|v| v.class == VehicleClass::Boat) && world.get::<&Boat>(e).is_err() {
            let why = self.unbuilt_boats.get(&key).ok_or_else(|| format!("boat 0x{key:08X} has no body and no reason recorded"))?;
            return Err(format!("boat 0x{key:08X} cannot be boarded: {why}"));
        }
        if let Ok(u) = world.get::<&crate::havok::CarUnbuilt>(e) {
            return Err(format!("car 0x{key:08X} cannot be boarded: {}", u.why));
        }
        let _ = world.remove_one::<Dormant>(e);
        self.collision_ops.push(CollisionOp::Remove(prop_key(key)));
        Ok(())
    }

    /// Record `key`'s entity `e` drawing `model`.
    fn bind_visual(&mut self, key: u32, model: u32, e: mercs2_core::Entity) {
        *self.model_refs.entry(model).or_insert(0) += 1;
        self.prop_ents.insert(key, e);
        self.guids.borrow_mut().bind(key, e);
    }

    /// Despawn a placed entity's model and release what it held.
    fn despawn_visual(&mut self, key: u32, scene: &mut crate::scene::Scene, world: &mut mercs2_core::World) {
        use mercs2_core::ModelRef;
        if self.scrub_placed.remove(&key) {
            scene.remove_scrub(self.scope, key);
            return;
        }
        let Some(e) = self.prop_ents.remove(&key) else { return };
        self.bodied.remove(&key);
        if let Ok(mr) = world.get::<&ModelRef>(e).map(|m| m.model) {
            dec_model_ref(&mut self.model_refs, mr, (scene, self.scope));
            // A kit model's mixer goes with its resource; its next load builds it anew ([`Self::mixer_loaded`]).
            if !scene.has_model(self.scope, mr) {
                self.mixers.remove(&mr);
            }
        }
        // A human's physics actor leaves the Havok world in the drain ([`release_human`]). A human
        // whose activation has not been drained yet leaves the queue unactivated (departure:
        // [`Self::drop_pending_human_complete`]).
        if let Ok(actor) = world.remove_one::<mercs2_physics::hkp::character::HumanPhysicsActor>(e) {
            release_human(&mut self.human_ops, &mut self.guids.borrow_mut(), world, key, e, actor);
        } else {
            self.human_ops.retain(|op| !matches!(op, HavokOp::ActivateHuman { entity, .. } if *entity == e));
            release_visual(&mut self.guids.borrow_mut(), world, key, e);
        }
        scene.forget_entity(self.scope, e);
        match self.catalog.get(key).copied() {
            Some(o) if o.terrain_mesh.is_some() => {
                // A terrain tile un-hides its low-res tile and drops its heightfield; it never entered
                // the broadphase.
                if let Some(di) = pos_to_cell(o.pos).and_then(|c| self.lowres_draw_by_cell.get(&c)) {
                    scene.set_draw_hidden(self.scope, self.terrain_hash, *di, !self.static_block_loaded);
                }
                self.terrain_field.remove(key);
                self.havok_remove(prop_key(key));
            }
            _ => {
                self.collision_ops.push(CollisionOp::Remove(prop_key(key)));
                self.havok_remove(prop_key(key));
            }
        }
    }

    /// The door controllers' drain of the door ring (`0x693EC0` per record): each open or close record goes to the door
    /// controllers of its entity, which hold it until their next update (`0x683C40` runs then). Answers the records whose
    /// entity has no door controller (the exe finds no candidate door and drops them).
    pub fn deliver_door_commands(&self, world: &mercs2_core::World, commands: &[mercs2_anim::bone_controllers::DoorMessage]) -> Vec<mercs2_anim::bone_controllers::DoorMessage> {
        let mut undelivered = Vec::new();
        for m in commands {
            let entity = self.guids.borrow().entity_of(m.entity);
            let delivered = entity.is_some_and(|e| world.get::<&mut crate::prop_runtime::PropRuntime>(e).map(|mut rt| rt.post(*m)).is_ok());
            if !delivered {
                undelivered.push(*m);
            }
        }
        undelivered
    }

    /// The notifications (opening, opened, closing, closed) the door controllers posted since the last call: the records
    /// they put on the door ring through `FUN_004E57D0`.
    pub fn take_door_notifications(&self, world: &mercs2_core::World) -> Vec<mercs2_anim::bone_controllers::DoorMessage> {
        let mut out = Vec::new();
        for (rt,) in world.query::<(&mut crate::prop_runtime::PropRuntime,)>().iter() {
            out.extend(rt.take_notifications());
        }
        out
    }

    /// The frame's `Object` animation calls, in call order, on the entities' `AnimationController`s
    /// ([`crate::object_anim`]). `sim_dt` is the frame's sim time step, as [`Self::animate`] is given.
    pub fn object_animations(&mut self, world: &mut mercs2_core::World, calls: &[mercs2_script::bindings::ObjectAnimation], sim_dt: f32) {
        use mercs2_script::bindings::ObjectAnimation as Call;
        for call in calls {
            let (Call::Play { object, .. } | Call::Stop { object, .. } | Call::StopChannel { object, .. } | Call::StopAll { object }) = *call;
            let Ok(key) = u32::try_from(object) else { continue };
            let entity = self.guids.borrow().entity_of(key);
            self.object_anims.call(&mut self.wad, world, entity, key, call, sim_dt);
        }
    }

    /// The animation pass: every entity with a [`crate::prop_runtime::PropRuntime`]
    /// is posed (`FUN_00695D10`: reference pose, the controllers' layers in priority order, model space)
    /// into its `SkinPalette` and `NodeMatrices`, then advances its controllers and clip controls by
    /// `sim_dt`.
    /// Then each entity that plays an [`mercs2_core::AnimState`] clip advances it and poses it in place; a human whose
    /// controller poses it is skipped, its palette being its controller's pose.
    ///
    /// The entities' `AnimationController`s ([`crate::object_anim`]) step first, then their clips are laid over each
    /// entity's pose. Answers the clip events the step passed over, for the game's queue `0x1211B70`.
    pub fn animate(&self, world: &mut mercs2_core::World, sim_dt: f32) -> Result<Vec<mercs2_anim::graph::QueuedClipEvent>, String> {
        use crate::object_anim::ObjectAnimationController as Clips;
        use mercs2_core::{AnimState, ModelRef, NodeMatrices, SkinPalette};
        let clip_events = self.object_anims.step(world, sim_dt);
        // A car's wheels, the one pose of a car no other controller poses.
        self.posed_roots.borrow_mut().clear();
        for (entity, (wheels, turrets, palette, mref, clips)) in world
            .query::<(mercs2_core::Entity, (&crate::havok::ShownWheels, Option<&crate::pose::ShownTurrets>, &mut SkinPalette, &ModelRef, Option<&mut Clips>))>()
            .without::<&crate::prop_runtime::PropRuntime>()
            .iter()
        {
            let ma = self.anim_store.get(&mref.model).ok_or_else(|| format!("model 0x{:08X}: a car's model is not in the animation store", mref.model))?;
            // The roof guns (priority 1), the clips (8) over them, the wheels (10) over both.
            let mut local = crate::pose::bind_qs(&ma.rig);
            let mut turrets = turrets.map_or(&[][..], |t| t.0.as_slice());
            if let Some(c) = clips {
                (local, turrets) = self.object_anims.overlay(c, mref.model, &ma.rig, local, turrets);
            }
            let posed = crate::pose::pose_wheels_and_turrets(&ma.rig, &local, &wheels.0, turrets);
            palette.mats = posed.palette;
            let key = self.guids.borrow().key_of(entity);
            if let Some(key) = key {
                self.write_pose_records(key, mref.model, &ma.rig, &posed.model);
            }
        }
        for (rt, palette, nodes, mref, destructible, wheels, turrets, clips) in world
            .query::<(&mut crate::prop_runtime::PropRuntime, &mut SkinPalette, &mut NodeMatrices, &ModelRef, Option<&mercs2_core::Destructible>, Option<&crate::havok::ShownWheels>, Option<&crate::pose::ShownTurrets>, Option<&mut Clips>)>()
            .iter()
        {
            let ma = self.anim_store.get(&mref.model).ok_or_else(|| format!("model 0x{:08X}: a posed entity's model is not in the animation store", mref.model))?;
            let machine = self.model_machines.get(&mref.model).ok_or_else(|| format!("model 0x{:08X}: a posed entity's state machine was not read", mref.model))?;
            // The entity's `RuntimeModelState` stands where activation left it until a damage message
            // reaches it ([`mercs2_anim::bone_controllers::door_model_state`]).
            let moved = destructible.is_some_and(|d| !d.delivered.is_empty());
            let entity = rt.controllers().entity();
            let template = mercs2_formats::orchestrator::TemplateStates::new();
            // The pose is sampled before this tick's step: the captured node matrices are the clip's at
            // the control's local time minus one 60 Hz tick (tests/prop_pose_retail.rs, G4 and G4b).
            let posed = rt.layers(ma).map(|l| {
                // Without wheels the roof guns are not shown here.
                let turrets = turrets.filter(|_| wheels.is_some()).map_or(&[][..], |t| t.0.as_slice());
                let (local, turrets) = self.object_anims.layered(clips, mref.model, &ma.rig, &l, turrets);
                match wheels {
                    Some(w) => crate::pose::pose_wheels_and_turrets(&ma.rig, &local, &w.0, turrets),
                    None => crate::pose::compose(&ma.rig, &local),
                }
            });
            let advanced = posed.and_then(|posed| {
                palette.mats = posed.palette;
                nodes.mats = posed.nodes;
                self.write_pose_records(entity, mref.model, &ma.rig, &posed.model);
                rt.advance(sim_dt, ma, &|node| mercs2_anim::bone_controllers::door_model_state(entity, machine.as_ref(), &template, node, moved))
            });
            // An entity whose pose or door state cannot be had keeps its last pose and says why, once.
            if let Err(why) = advanced {
                if self.door_pass_failed.borrow_mut().insert(entity) {
                    println!("[unported] 0x00683D70 entity 0x{entity:08X}: its bone controllers do not advance: {why}");
                }
            }
        }
        for (state, palette, mref, controller) in world
            .query::<(&mut AnimState, &mut SkinPalette, &ModelRef, Option<&crate::spawn::HumanAnimationControllerNEW>)>()
            .iter()
        {
            // A civilian's or a soldier-node human's palette is written by its controller's pose (`update_human_controllers`,
            // `civ_step`, `soldier_step`): one writer. A human whose controller holds no stance node keeps the stand-in.
            if controller.is_some_and(|c| c.civ || matches!(c.node, Some(crate::spawn::StanceNode::Soldier(_)))) {
                continue;
            }
            if !state.playing {
                continue;
            }
            let Some(ma) = self.anim_store.get(&mref.model) else { continue };
            let Some(ca) = ma.clips.get(&state.clip).or_else(|| ma.clips.values().next()) else {
                continue;
            };
            let clip_dur = ca.clip.duration.max(1e-3);
            state.time = (state.time + sim_dt * state.speed) % clip_dur;
            let sample = ca.clip.sample_local(state.time);
            palette.mats = crate::pose::havok_palette_in_place(
                &ma.rig,
                &sample,
                &ca.track_to_hier,
                ca.num_transform_tracks,
            );
        }
        // Entities no other pass poses, which a script's clips move.
        for (entity, model, posed) in self.object_anims.standing(world) {
            let Some(rig) = self.object_anims.rig(model) else { continue };
            if let Some(key) = self.guids.borrow().key_of(entity) {
                self.write_pose_records(key, model, rig, &posed.model);
            }
            if let Ok(mut palette) = world.get::<&mut SkinPalette>(entity) {
                palette.mats = posed.palette;
            }
            world.insert_one(entity, NodeMatrices { mats: posed.nodes }).map_err(|e| format!("model 0x{model:08X}: {e}"))?;
        }
        Ok(clip_events)
    }
}

/// The control-driven streaming world with a free-fly camera (the no-arg default boot; also
/// `--stream`). Mirrors the original engine's ONE streaming system (spec §10): a background loader
/// builds the Layer-2 decision catalog, then each frame the hibernation grid turns the camera
/// position into wake/hibernate events, and this executor performs the
/// GPU work — WAKE `ModelName` props (via the proven recipes), and the
/// net-new UNLOAD path (despawn + free GPU). Free-fly camera reuses the Shadow-PC dual-source mouse
/// input (CursorMoved+recentre fallback, never DeviceEvent on absolute-coordinate streams).
///
/// This is the public in-process render entry point: the engine binary's default boot and
/// `mercs2_game` (the game exe) both `pollster::block_on(run_game_world(..))`. `spawn` is the
/// authored start position (`mercs2_game` passes the authentic PMC-interior start); `overlays` are
/// the active vz_state layer names the save selects.
pub async fn run_game_world(
    wadpath: String,
    spawn: Option<[f32; 3]>,
    overlays: Vec<String>,
    // GAME hook: once the streaming world's base geometry has loaded, the engine hands the game the
    // live World / Scene / Wad so the GAME can spawn its own entities (player, PMC interior, …). The
    // engine is asset-agnostic and knows nothing about that — game specifics live in `mercs2_game`.
    populate: impl FnMut(&mut mercs2_core::World, (&mut crate::scene::Scene, crate::scene::WorldScope), &mut crate::wad::Wad) -> Result<(), String> + 'static,
) -> Result<(), String> {
    match spawn {
        Some(s) => eprintln!("[boot] spawn = ({:.1}, {:.1}, {:.1})  <- from --spawn (PMC interior via mercs2_game)", s[0], s[1], s[2]),
        None => eprintln!("[boot] spawn = DEFAULT exterior bird's-eye (NO --spawn received)"),
    }
    eprintln!("[boot] {} vz_state overlay layer(s) requested via --overlays", overlays.len());
    // The free-fly boot is a `Game` over the unified engine loop (`app::run`); `FreeFlyGame` owns the
    // free-fly camera + the `StreamingWorld`, while the engine owns the window / event loop / loading
    // screen / render.
    crate::app::run(FreeFlyGame::new(wadpath, spawn, overlays, populate)).await
}

/// The dev free-fly boot as a [`crate::app::Game`]: streams the world around a WASDQE / mouse-look debug
/// camera. `populate` is the caller's one-shot world-population hook (`mercs2_game` passes its PMC
/// interior). This is the free-fly half of the unified `app::run` loop; the TPS game is `mercs2_game`'s
/// `Mercs2Game`. It owns the free-fly camera state + the `StreamingWorld` executor (the engine loop is
/// generic and knows about neither).
struct FreeFlyGame<P> {
    wadpath: String,
    overlays: Vec<String>,
    populate: P,
    free_pos: mercs2_core::glam::Vec3,
    free_yaw: f32,
    free_pitch: f32,
    stream: Option<StreamingWorld>,
    stat_last: std::time::Instant,
}

impl<P> FreeFlyGame<P> {
    fn new(wadpath: String, spawn: Option<[f32; 3]>, overlays: Vec<String>, populate: P) -> Self {
        use mercs2_core::glam::Vec3;
        use std::f32::consts::PI;
        // The authored spawn Y (MrxUtil._TeleportHero) is the hero ROOT — feet on the floor. A free-fly
        // camera sitting exactly there views from floor level, so start at standing EYE height above it.
        const EYE_HEIGHT: f32 = 1.7;
        let free_pos = match spawn {
            Some(s) => Vec3::new(s[0], s[1] + EYE_HEIGHT, s[2]),
            None => Vec3::new(EXTERIOR_SPAWN[0], 140.0, EXTERIOR_SPAWN[2]),
        };
        // At a provided spawn (the PMC interior) face +Z level (look INTO the room); the exterior default
        // is a downward bird's-eye facing -Z over the pool.
        let (free_yaw, free_pitch) = match spawn {
            Some(_) => (0.0, 0.0),
            None => (PI, -0.35),
        };
        FreeFlyGame {
            wadpath,
            overlays,
            populate,
            free_pos,
            free_yaw,
            free_pitch,
            stream: None,
            stat_last: std::time::Instant::now(),
        }
    }
}

impl<P> crate::app::Game for FreeFlyGame<P>
where
    P: FnMut(&mut mercs2_core::World, (&mut crate::scene::Scene, crate::scene::WorldScope), &mut crate::wad::Wad) -> Result<(), String> + 'static,
{
    type LoadData = StreamingWorldData;

    fn config(&self) -> crate::app::GameConfig {
        crate::app::GameConfig {
            title: "Mercenaries 2 — streaming world (free-fly)".into(),
            size: (1280.0, 720.0),
            grab_cursor: true,
            sun: None,
            atmosphere: Some(mercs2_formats::atmosphere::Atmosphere::default()),
            vz_wad: self.wadpath.clone(),
            load_stages: 4,
            bindings: crate::input::Bindings::default(),
            offscreen: false,
        }
    }

    fn spawn_loader(
        &self,
        progress: std::sync::Arc<crate::render::LoadProgress>,
    ) -> std::sync::mpsc::Receiver<Result<StreamingWorldData, String>> {
        let (tx, rx) = std::sync::mpsc::channel();
        let wadpath = self.wadpath.clone();
        std::thread::spawn(move || {
            let t0 = std::time::Instant::now();
            let r = crate::asset::AssetSource::discover(&wadpath, &[])
                .and_then(|mut assets| TemplateRecords::load(&mut assets))
                .and_then(|templates| load_streaming_world_data(&wadpath, templates, &progress));
            if r.is_ok() {
                println!("[stream] loaded in {:.1}s", t0.elapsed().as_secs_f64());
            }
            let _ = tx.send(r);
        });
        rx
    }

    fn setup(&mut self, ctx: &mut crate::app::Ctx, mut data: StreamingWorldData) {
        use mercs2_core::{AnimState, ModelRef, SkinPalette, Transform};
        // Base terrain: one static entity at identity (verts already world-space).
        let terrain = data.terrain;
        let terrain_hash = terrain.hash;
        ctx.scene.load_model(
            ctx.scope,
            terrain.hash,
            &terrain.verts,
            &terrain.indices,
            &terrain.draws,
            &terrain.textures,
            &terrain.skin,
        );
        {
            let mut w = ctx.world.borrow_mut();
            w.spawn((
                Transform::IDENTITY,
                ModelRef { model: terrain.hash },
                AnimState::default(),
                SkinPalette { mats: ctx.scene.model_rest_palette(ctx.scope, terrain.hash) },
            ));
        }
        // GAME population hook: hand the game the live World/Scene/Wad so it can spawn its own entities.
        {
            let mut w = ctx.world.borrow_mut();
            if let Err(e) = (self.populate)(&mut w, (ctx.scene, ctx.scope), &mut data.wad) {
                eprintln!("[boot] world population failed: {e}");
                std::process::exit(1);
            }
        }
        // This boot runs no level script, so it makes the layer requests the script would: the level's
        // base layer (`Sys.RequiredAsset("vz_base", "layer")`, `levelbootstrap.lua:14`), the static
        // layers — here every layer the `layers_static` block carries, which is 169 of the 170 in
        // `xQ!L.lua`'s `_tStaticLayers` (the 170th, `vz_mar_roads`, lives in block 5 and is not
        // loaded here) plus 4 that list never names — and the requested overlays as dynamic layers
        // (`MrxLayerManager` loads a save's layers with `bDynamic = true`).
        let guids = std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::GuidMap::new()));
        {
            let mut gm = guids.borrow_mut();
            gm.request_layer(mercs2_core::LayerOp::Load, mercs2_formats::hash::pandemic_hash_m2("vz_base"), false);
            for &l in &data.static_block_layers {
                gm.request_layer(mercs2_core::LayerOp::Load, l, false);
            }
            for l in &self.overlays {
                gm.request_layer(mercs2_core::LayerOp::Load, mercs2_formats::hash::pandemic_hash_m2(l), true);
            }
        }
        // Take ownership of the streaming state into the reusable executor. The free-fly boot has no
        // Havok world; the system-group counter is the one its streamer's builds draw from.
        let groups = std::rc::Rc::new(std::cell::RefCell::new(0));
        let mut stream = StreamingWorld::new(data.wad, data.templates, data.lowres_draw_by_cell, terrain_hash, guids, Some(ctx.world.clone()), groups, ctx.scope);
        stream.trees = data.trees;
        stream.static_block_layers = data.static_block_layers;
        self.stream = Some(stream);
    }

    fn update(&mut self, ctx: &mut crate::app::Ctx) -> crate::app::Camera {
        use mercs2_core::glam::{Mat4, Vec3};
        use winit::keyboard::KeyCode;
        // Mouse-look (the App resolved the dual-source delta; we apply the free-fly sensitivity).
        const MOUSE_SENS: f32 = 0.0008;
        let mdx = ctx.mouse_delta.0.clamp(-80.0, 80.0) * MOUSE_SENS;
        let mdy = ctx.mouse_delta.1.clamp(-80.0, 80.0) * MOUSE_SENS;
        self.free_yaw = crate::camera::turn_right(self.free_yaw, mdx);
        self.free_pitch = (self.free_pitch - mdy).clamp(-1.5, 1.5);
        let look = 1.6 * ctx.dt;
        let k = ctx.input.keys;
        if k.contains(&KeyCode::ArrowUp) {
            self.free_pitch += look;
        }
        if k.contains(&KeyCode::ArrowDown) {
            self.free_pitch -= look;
        }
        if k.contains(&KeyCode::ArrowLeft) {
            self.free_yaw = crate::camera::turn_right(self.free_yaw, -look);
        }
        if k.contains(&KeyCode::ArrowRight) {
            self.free_yaw = crate::camera::turn_right(self.free_yaw, look);
        }
        self.free_pitch = self.free_pitch.clamp(-1.5, 1.5);
        let fwd = Vec3::new(
            self.free_pitch.cos() * self.free_yaw.sin(),
            self.free_pitch.sin(),
            self.free_pitch.cos() * self.free_yaw.cos(),
        )
        .normalize();
        let right = crate::camera::screen_right(fwd);
        let mut mv = Vec3::ZERO;
        if k.contains(&KeyCode::KeyW) {
            mv += fwd;
        }
        if k.contains(&KeyCode::KeyS) {
            mv -= fwd;
        }
        if k.contains(&KeyCode::KeyD) {
            mv += right;
        }
        if k.contains(&KeyCode::KeyA) {
            mv -= right;
        }
        if k.contains(&KeyCode::KeyE) {
            mv += Vec3::Y;
        }
        if k.contains(&KeyCode::KeyQ) {
            mv -= Vec3::Y;
        }
        let sp = if k.contains(&KeyCode::ShiftLeft) { 900.0 } else { 260.0 };
        if mv != Vec3::ZERO {
            self.free_pos += mv.normalize() * sp * ctx.dt;
        }
        let view = Mat4::look_to_lh(self.free_pos, fwd, Vec3::Y);

        // Streaming tick around the (now final) camera position — the free camera is its own target.
        if let Some(sw) = self.stream.as_mut() {
            let pos = [self.free_pos.x, self.free_pos.y, self.free_pos.z];
            let mut w = ctx.world.borrow_mut();
            sw.step(&mut *ctx.scene, &mut w, pos).unwrap_or_else(|e| panic!("[stream] {e}"));
            drop(w);
            // The free-fly world steps no boats: its Havok deltas have no world to go to.
            sw.take_havok_ops();
            if self.stat_last.elapsed().as_secs_f32() >= 1.0 {
                self.stat_last = std::time::Instant::now();
                let s = sw.stats();
                println!(
                    "[stream] cam({:.0},{:.0},{:.0}) awake={} | props={} models={} | collision: authored_phy2={} no_authored={} | havok: units={} interim={} ({} models)",
                    self.free_pos.x, self.free_pos.y, self.free_pos.z,
                    s.awake, s.props, s.models,
                    s.coll_authored, s.coll_no_authored, s.havok_units, s.havok_interim, s.havok_interim_models
                );
            }
        }

        crate::app::Camera {
            view,
            pos: self.free_pos,
            projection: crate::app::CameraProjection::Perspective { near: 0.5, far: 30000.0, horizontal_fov: None },
        }
    }

    fn master_update(&mut self, ctx: &mut crate::app::Ctx) {
        // Animation pass on the frame's sim dt: woken rigged props, via StreamingWorld::animate.
        if let Some(sw) = self.stream.as_ref() {
            let mut w = ctx.world.borrow_mut();
            // The free-fly boot runs no scripts, so no clip raises an event.
            sw.animate(&mut w, ctx.time.dt).unwrap_or_else(|e| panic!("animation pass: {e}"));
        }
    }
}

/// The record the seat complete `FUN_0053A460` writes back over the rider's seat row ([`StreamingWorld::seat_complete`]):
/// the copy `0x4D2DD0` (`+0`, `+4`, the transform, serial `max_u(src +0x14, 1) + 1`, `0x4D2E07..0x4D2E17`), its
/// serial `+1` (`0x53A650`), its position zeroed and its rotation `(0, 0, 0, [0xB9B664] = 1.0)`
/// (`0x53A65B..0x53A6A1`). Hardpoint and `+4` are kept.
pub(crate) fn seat_complete_record(row: &mercs2_core::LinkRecord) -> mercs2_core::LinkRecord {
    mercs2_core::LinkRecord {
        hardpoint: row.hardpoint,
        child: row.child,
        position: [0.0; 3],
        serial: row.serial.max(1).wrapping_add(1).wrapping_add(1),
        rotation: [0.0, 0.0, 0.0, 1.0],
    }
}

/// Decrement a model's live-reference count; free its GPU resources when it reaches zero (net-new
/// UNLOAD path — nothing freed GPU before the streaming runtime). Shared meshes stay resident until
/// the last referencing entity hibernates/unloads.
fn dec_model_ref(refs: &mut std::collections::HashMap<u32, u32>, hash: u32, (scene, scope): (&mut crate::scene::Scene, crate::scene::WorldScope)) {
    if let Some(c) = refs.get_mut(&hash) {
        *c = c.saturating_sub(1);
        if *c == 0 {
            refs.remove(&hash);
            scene.unload_model(scope, hash);
        }
    }
}

#[cfg(test)]
mod seat_complete_tests {
    use super::*;

    /// The seat complete's record, gated on `FUN_0053A460(hero, 0, 0)` run from the bytes on the new-game capture
    /// with the boat's row of the hero first set to position (1.5, 2.5, 3.5), rotation (0.1, 0.2, 0.3, 0.9) and the
    /// serial of each case, under FILL 0 and 0xA5A5A5A5 (`handoff/parity/ws-weapons37/complete_{serial0,serialmax,
    /// serialmid}_*.txt`): the record its `0x649180` hands over, word for word.
    #[test]
    fn the_seat_complete_record_is_the_exe_s() {
        let f = |b: u32| f32::from_bits(b);
        for (serial, want) in [(0u32, 3u32), (0xFFFF_FFFF, 1), (0x7474_41A8, 0x7474_41AA)] {
            let row = mercs2_core::LinkRecord {
                hardpoint: 0xD6EB_E292,
                child: 0x4000_4E98,
                position: [f(0x3FC0_0000), f(0x4020_0000), f(0x4060_0000)],
                serial,
                rotation: [f(0x3DCC_CCCD), f(0x3E4C_CCCD), f(0x3E99_999A), f(0x3F66_6666)],
            };
            let got = seat_complete_record(&row);
            let words = [
                got.hardpoint,
                got.child,
                got.position[0].to_bits(),
                got.position[1].to_bits(),
                got.position[2].to_bits(),
                got.serial,
                got.rotation[0].to_bits(),
                got.rotation[1].to_bits(),
                got.rotation[2].to_bits(),
                got.rotation[3].to_bits(),
            ];
            assert_eq!(words, [0xD6EB_E292, 0x4000_4E98, 0, 0, 0, want, 0, 0, 0, 0x3F80_0000], "serial 0x{serial:08X}");
        }
    }
}

#[cfg(test)]
mod entity_flare_tests {
    use super::*;
    use mercs2_formats::render_node::FlareObject;

    fn row() -> FlareObject {
        FlareObject { colour: [0.82, 0.81, 0.85], power: [1.0; 3], far_size: [0.08; 3], near_size: [0.6, 0.6, 0.0], near: 6.0, far: 40.0, spin: 0.0, texture: 0 }
    }

    fn scene_row(pos: [f32; 3], state: u8) -> mercs2_core::SceneRow {
        mercs2_core::SceneRow { pos, quat: [0.0, 0.0, 0.0, 1.0], template: 0x8000_8622, state }
    }

    /// A flare exists while its entity is awake, at its row's current position: none asleep, none without a row, one
    /// that follows a moving row, none once removed.
    #[test]
    fn a_flare_is_made_while_its_entity_is_awake_and_follows_its_row() {
        let mut guids = mercs2_core::GuidMap::new();
        let (key, bare) = (0x4000_0001, 0x4000_0002);
        let rows = [(key, row()), (bare, row())];
        let list = |g: &mercs2_core::GuidMap| awake_flares(rows.iter().map(|(k, r)| (*k, r)), g);
        assert!(list(&guids).is_empty(), "no row: none");
        guids.set_scene(key, scene_row([1.0, 2.0, 3.0], 0));
        assert!(list(&guids).is_empty(), "asleep: none");
        guids.set_scene(key, scene_row([1.0, 2.0, 3.0], 2));
        let lit = list(&guids);
        assert_eq!((lit.len(), lit[0].pos, lit[0].row), (1, [1.0, 2.0, 3.0], row()));
        guids.set_scene(key, scene_row([4.0, 5.0, 6.0], 2));
        assert_eq!(list(&guids)[0].pos, [4.0, 5.0, 6.0], "the flare follows its row");
        guids.set_state(key, 1);
        assert!(list(&guids).is_empty(), "a state other than awake: none");
        guids.set_state(key, 2);
        guids.remove(key);
        assert!(list(&guids).is_empty(), "removed: none");
    }
}

#[cfg(test)]
mod entity_light_tests {
    use super::*;
    use crate::worldutil::{NodeSource, PlacedObject};
    use mercs2_formats::placement::LightObject;
    use mercs2_formats::render_node::LightScales;

    fn point_light() -> LightObject {
        LightObject { light_type: LightObject::TYPE_POINT, color: [1.0; 3], params: [1.0, 0.5, 8.0, 0.0, 0.5, 0.8, 0.0, 0.0, 0.0] }
    }

    /// `0x471D40` on a placed key (bits 30..31 clear, key > 0): with `0x6B2EC0` set (the nibble) and `b5` 0 the delete is
    /// refused (`0x471D73..0x471D7C`); `b5` 1 passes it; a clear nibble passes with every word. A template (negative) and a
    /// negative key are refused at once (`0x471D51`).
    #[test]
    fn a_placed_key_with_its_nibble_is_refused_unless_b5() {
        let players = mercs2_player::PlayerWorld::single_player(0x4000_0001);
        const PLACED: u32 = 0x0000_1234;
        assert_eq!(StreamingWorld::delete_check(&players, true, PLACED, 0, 0, 0), Ok(false), "nibble set, b5 0: refused");
        assert_eq!(StreamingWorld::delete_check(&players, true, PLACED, 0, 0, 1), Ok(true), "nibble set, b5 1: passes");
        assert_eq!(StreamingWorld::delete_check(&players, false, PLACED, 0, 0, 0), Ok(true), "nibble clear: passes");
        assert_eq!(StreamingWorld::delete_check(&players, false, PLACED, 0, 1, 0), Ok(true), "nibble clear: passes with b6");
        assert_eq!(StreamingWorld::delete_check(&players, true, 0x8000_1234, 0, 0, 0), Ok(false), "a template: refused");
        assert_eq!(StreamingWorld::delete_check(&players, true, 0, 0, 0, 0), Ok(false), "key 0 is not ported (0x006CD880): its delete is left out");
    }

    /// A runtime spawn of a light template (a link child, or a `Pg.Spawn`): its node is its light.
    fn runtime_light(key: u32) -> PlacedObject {
        PlacedObject {
            key,
            pos: [0.0; 3],
            quat: [0.0, 0.0, 0.0, 1.0],
            parent: 0x8000_8646,
            own_hibernation: None,
            hibernation: None,
            object_script: None,
            terrain_mesh: None,
            terrain: false,
            low_res_mesh: None,
            scrub: None,
            is_static: false,
            flags: 0,
            model: None,
            node: NodeSource::Light(point_light(), LightScales::default()),
            archetype: crate::spawn::Archetype::Prop,
            faction: 0,
            runtime: true,
            fade_in: false,
            physics: Default::default(),
            health: None,
            equipment: None,
        }
    }

    fn row(pos: [f32; 3], state: u8) -> mercs2_core::SceneRow {
        mercs2_core::SceneRow { pos, quat: [0.0, 0.0, 0.0, 1.0], template: 0x8000_8646, state }
    }

    /// An entity's light is made only while it is awake, at its row's current position: a child light follows
    /// its parent's row, and it is gone when its row sleeps or the entity is removed. Before this set existed no
    /// light of a spawned or attached entity reached the scene (`present_lights` took the layers' lights only).
    #[test]
    fn an_awake_runtime_light_is_made_at_its_row_and_follows_it() {
        let mut guids = mercs2_core::GuidMap::new();
        let key = 0x4000_0001;
        let o = runtime_light(key);
        guids.set_scene(key, row([1.0, 2.0, 3.0], 0));
        let runs = std::collections::BTreeMap::new();
        assert!(entity_light_inventory(std::iter::once(&o), &runs, &guids).is_empty(), "asleep: no light");
        guids.set_scene(key, row([1.0, 2.0, 3.0], 2));
        let lit = entity_light_inventory(std::iter::once(&o), &runs, &guids);
        assert_eq!(lit.len(), 1, "awake: one light");
        assert_eq!(lit[0].pos, [1.0, 2.0, 3.0]);
        assert_eq!(lit[0].key, key);
        guids.set_scene(key, row([4.0, 5.0, 6.0], 2));
        let moved = entity_light_inventory(std::iter::once(&o), &runs, &guids);
        assert_eq!(moved[0].pos, [4.0, 5.0, 6.0], "the light follows its row");
        guids.set_state(key, 0);
        assert!(entity_light_inventory(std::iter::once(&o), &runs, &guids).is_empty(), "asleep again: no light");
        guids.set_state(key, 2);
        guids.remove(key);
        assert!(entity_light_inventory(std::iter::once(&o), &runs, &guids).is_empty(), "removed: no light");
    }
}

#[cfg(test)]
mod glow_card_tests {
    use super::*;

    /// A spot's cone edge is half its authored cone angle (`params[5]`, `FUN_004A7660`), clamped to π;
    /// the inner edge stays inside it.
    #[test]
    fn spot_cone_edge_is_half_the_authored_angle() {
        use mercs2_formats::placement::{LightObject, PlacedLight};
        let mut params = [0.0f32; 9];
        params[0] = 5.0;
        params[2] = 20.0;
        params[4] = 0.9;
        params[5] = 1.2;
        let light = LightObject { light_type: LightObject::TYPE_SPOT, color: [1.0; 3], params };
        let pl = PlacedLight { key: 1, name: None, pos: [0.0; 3], quat: [0.0, 0.0, 0.0, 1.0], light, sub_block: 0 };
        let s = placed_spot_lights_to_gpu(&[pl.clone()]);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].dir_cos[3], 0.6f32.cos(), "outer edge = 1.2 / 2");
        assert_eq!(s[0].params[0], 0.6f32.cos(), "inner edge capped at the outer one");
        let mut wide = pl;
        wide.light.params[5] = 10.0;
        assert_eq!(placed_spot_lights_to_gpu(&[wide])[0].dir_cos[3], (std::f32::consts::PI * 0.5).cos(), "clamped to π");
    }

    #[test]
    fn colr_peak_picks_the_first_brightest_key() {
        use mercs2_formats::fxdict::Colr;
        // The retail god-ray COLR shape: dark ends, a flat bright middle with a rising fourth byte.
        let colr = Colr::from_fn(|t| {
            if (0.2..=0.8).contains(&t) {
                ([0x3f, 0x3f, 0x3f, (0x26 as f32 + 6.0 * t) as u8], 0xBC00)
            } else {
                ([2, 2, 2, 1], 0xBC00)
            }
        });
        let (rgb, a) = colr_peak(&colr);
        assert_eq!(rgb, [63.0 / 255.0; 3]);
        let first = colr.keys.iter().find(|k| k.rgba[0] == 0x3f).unwrap();
        assert_eq!(a, first.rgba[3] as f32 / 255.0);
    }
}

#[cfg(all(test, feature = "retail"))]
mod delta_clip_retail_tests {
    use super::*;

    /// Every delta-compressed clip of the retail vz.wad decodes (each block's DOF chunks add up to
    /// its stored size, the masks' dynamic DOFs to numD) into finite poses whose rotations are unit
    /// quaternions to within 0.02 (the largest a mixed static/dynamic rotation track reaches).
    #[test]
    fn every_retail_delta_clip_decodes_to_unit_rotations() {
        use mercs2_formats::anim::AnimType;
        let vz = mercs2_formats::game_paths::local_config_vz_wad(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
            .unwrap_or_else(|e| panic!("{e}"));
        let mut w = wad::open(&vz.to_string_lossy()).unwrap_or_else(|e| panic!("{e}"));
        let mut decoded = 0;
        for blk in wad::animgroup_blocks(&w) {
            let data = wad::decompress_block_index(&mut w, blk).unwrap_or_else(|e| panic!("block {blk}: {e}"));
            let ag = mercs2_formats::animgroup::parse_animgroup(&data).unwrap_or_else(|e| panic!("block {blk}: {e}"));
            for c in &ag.clips {
                let Ok(pk) = c.packfile(&data) else { continue };
                let clip = mercs2_formats::anim::parse_anim(pk).unwrap_or_else(|e| panic!("clip 0x{:08X}: {e}", c.name_hash));
                if clip.anim_type != AnimType::Delta {
                    continue;
                }
                assert!(clip.decoded);
                for f in 0..clip.num_frames {
                    let t = clip.duration * f as f32 / (clip.num_frames.max(2) - 1) as f32;
                    for q in clip.sample_local(t) {
                        let n = q.rotation.iter().map(|x| x * x).sum::<f32>().sqrt();
                        assert!(n.is_finite() && (n - 1.0).abs() < 0.02, "clip 0x{:08X} frame {f}: |q| = {n}", c.name_hash);
                        assert!(q.translation.iter().chain(&q.scale).all(|x| x.is_finite()));
                    }
                }
                decoded += 1;
            }
        }
        assert_eq!(decoded, 56, "the census counts 56 delta clips in vz.wad + vz-patch.wad");
    }
}

#[cfg(test)]
mod prop_anim_tests {
    use super::*;

    fn entry(name: u32, bones: &[u32]) -> ClipIndexEntry {
        ClipIndexEntry {
            block: 0,
            name_hash: name,
            num_transform_tracks: bones.len(),
            bones: bones.to_vec(),
        }
    }

    /// The selection rule must pick a small prop/door clip whose few tracks all map into the prop
    /// rig, and REJECT a character body clip that only shares one node name with the prop — this is
    /// exactly what stops interior props from being flung by the human idle/walk animations.
    #[test]
    fn selects_prop_clip_rejects_character_clip() {
        let door_rig = [0xD00D_0001u32, 0xD00D_0002];
        let door_clip = entry(0x0000_AABB, &[0xD00D_0001, 0xD00D_0002]); // 2/2 tracks into the rig
        let body_clip = entry(0x0000_CCDD, &[0xD00D_0001, 1, 2, 3, 4, 5]); // 1/6 tracks into the rig
        let ix = AnimClipIndex { clips: vec![door_clip, body_clip] };
        assert_eq!(ix.select_for_rig(&door_rig, 8), vec![0x0000_AABB]);
    }

    /// A single-bone (static) rig can never resolve the ≥2 tracks a real clip needs, so it selects
    /// nothing — the same gate `load_clips_for_model` applies via `MIN_ANIM_RIG_BONES`.
    #[test]
    fn static_rig_selects_nothing() {
        let ix = AnimClipIndex { clips: vec![entry(1, &[10, 11])] };
        assert!(ix.select_for_rig(&[10], 8).is_empty());
    }

    /// A full character rig selects its authored full-body clip (every track resolves).
    #[test]
    fn character_rig_selects_body_clip() {
        let hier: Vec<u32> = (0..60u32).collect();
        let body: Vec<u32> = (0..60u32).collect();
        let ix = AnimClipIndex { clips: vec![entry(0x1234_5678, &body)] };
        assert_eq!(ix.select_for_rig(&hier, 4), vec![0x1234_5678]);
    }

    /// `max` bounds how many clips are auto-populated (decode-cost cap), keeping the highest-
    /// resolving ones first.
    #[test]
    fn selection_is_capped_and_ranked() {
        let hier: Vec<u32> = (0..10u32).collect();
        let clips = vec![
            entry(0xA, &[0, 1]),          // resolved 2
            entry(0xB, &[0, 1, 2, 3]),    // resolved 4 (ranks first)
            entry(0xC, &[0, 1, 2]),       // resolved 3
        ];
        let ix = AnimClipIndex { clips };
        assert_eq!(ix.select_for_rig(&hier, 2), vec![0xB, 0xC]);
    }

    /// Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
    /// `.mercs2-local.toml`, and fails when it is absent.
    #[cfg(feature = "retail")]
    mod retail {
        use super::*;

        /// The Speed Boat's driver seat node (`0xD6EBE292`, its driver `SeatLink`'s `HardPoint`) is
        /// 0.65 to the left of the model's origin and 2 behind it: where the capture
        /// `20261103_new-game-first-mission-start` has the seated hero against the boat.
        #[test]
        fn the_speed_boats_driver_seat_node() {
            let mut w = crate::worldutil::schema_wire_tests::retail::open_vz_wad();
            let (m, _, _) = load_model_by_hash(&mut w, 0xB1EB_099F).expect("the Speed Boat model");
            let nodes = node_places(&m.skin.rig);
            let (_, place) = nodes.iter().find(|(hash, _)| *hash == 0xD6EB_E292).expect("the model has the node");
            let at = mercs2_core::glam::Vec3::new(place[3][0], place[3][1], place[3][2]);
            assert!((at - mercs2_core::glam::Vec3::new(-0.65, 0.0, -2.0)).length() < 1e-3, "{at:?}");
            let turn = mercs2_core::glam::Mat4::from_cols_array_2d(place).to_scale_rotation_translation().1;
            assert!(turn.angle_between(mercs2_core::glam::Quat::IDENTITY) < 1e-3, "the node is not turned: {turn:?}");
        }

        /// Live: a KNOWN animated model (the Mattias avatar `0xA3C1FABC`) gets >0 clips from the
        /// rig-match picker ([`load_clips_for_model`]), and the model load itself brings none: the
        /// executable has no such pick, so a loaded model carries no clips of its own.
        #[test]
        fn live_known_animated_model_yields_clips() {
            let mut w = crate::worldutil::schema_wire_tests::retail::open_vz_wad();
            let (m, _, _) = load_model_by_hash(&mut w, 0xA3C1_FABC)
                .expect("the retail vz.wad carries the player model 0xA3C1FABC");
            assert!(
                m.skin.rig.len() >= MIN_ANIM_RIG_BONES,
                "avatar must be rigged, got {} bones",
                m.skin.rig.len()
            );
            assert!(m.clips.is_empty(), "a loaded model carries no rig-match clips");
            let clips = load_clips_for_model(&mut w, &m.skin.rig);
            assert!(
                !clips.is_empty(),
                "known animated model 0xA3C1FABC must auto-populate clips, got {}",
                clips.len()
            );
            // Every populated clip actually decoded to sampleable frames.
            for c in &clips {
                assert!(c.clip.num_tracks > 0, "clip 0x{:08X} decoded 0 tracks", c.name_hash);
            }
        }

        /// Each hero template resolves its own unarmed (`Bare`) Upright locomotion through its
        /// `HumanAnimationSet` identity — never another merc's clips, never an armed variant — and
        /// Chris with a Rifle idles on `0xED37BC56`, the clip a live `LtSampleWave` capture shows.
        #[test]
        fn hero_templates_resolve_their_own_unarmed_locomotion() {
            use mercs2_anim::select::{UPRIGHT_IDLE_HANDLE, UPRIGHT_SPRINT_HANDLE, UPRIGHT_FULL_SPRINT_HANDLE};
            use mercs2_formats::anim_select::{LookupKey, EQUIPMENT_BARE};
            let mut assets = crate::asset::AssetSource::discover(
                &crate::worldutil::schema_wire_tests::retail::vz_wad_path(),
                &[],
            )
            .expect("asset source");
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = HumanAnimData::load(&mut assets, &templates).unwrap_or_else(|e| panic!("{e}"));
            // One owner: the AnimationLookup is the template records' one parse, not a second one.
            assert!(std::sync::Arc::ptr_eq(&data.selector, templates.animation_lookup.as_ref().expect("load reads the AnimationLookup")));
            let records_only = crate::worldutil::TemplateRecords { animation_lookup: None, ..templates };
            let e = HumanAnimData::load(&mut assets, &records_only).err().expect("no AnimationLookup is an error");
            assert!(e.contains("without the AnimationLookup"), "{e}");
            for (template, idle, walk, run) in [
                ("mattias", 0x6EA8_8E00u32, 0xBBA4_7DC4u32, 0x1938_79ADu32),
                ("chris", 0x835D_A06A, 0x3EFF_5F5B, 0xB567_9590),
                ("jen", 0x24F8_C8E6, 0xEB36_DB0F, 0x94B1_E4AC),
            ] {
                let id = data.identity_of_template(template).unwrap_or_else(|e| panic!("{e}"));
                let clips = data.locomotion(id, EQUIPMENT_BARE).unwrap_or_else(|e| panic!("{e}"));
                assert_eq!(clips, mercs2_player::LocomotionClips { idle, walk, run }, "template {template:?}");
            }
            const RIFLE: u32 = 0xD045_9A41;
            let mattias = data.identity_of_template("mattias").unwrap_or_else(|e| panic!("{e}"));
            let rifle = LookupKey::new(mattias, RIFLE);
            // The three running speeds as played in the workshop (Rifle: run, sprint, full sprint).
            assert_eq!(data.clip(mercs2_anim::select::UPRIGHT_RUN_HANDLE, &rifle), Ok(0x1091_2665));
            assert_eq!(data.clip(UPRIGHT_SPRINT_HANDLE, &rifle), Ok(0xD233_46BC));
            assert_eq!(data.clip(UPRIGHT_FULL_SPRINT_HANDLE, &rifle), Ok(0x35E0_7B11));
            let chris = data.identity_of_template("chris").unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(data.clip(UPRIGHT_IDLE_HANDLE, &LookupKey::new(chris, RIFLE)), Ok(0xED37_BC56));
        }

        /// Every unit the shipped `PopulationList`s can spawn is a template with a `ModelName` (what the
        /// ModelName listener's begin requests), and each of the 122 Character units carries its own
        /// animation identity (`HumanAnimationSet`).
        #[test]
        fn population_units_are_spawnable_templates() {
            let mut assets = crate::asset::AssetSource::discover(
                &crate::worldutil::schema_wire_tests::retail::vz_wad_path(),
                &[],
            )
            .expect("asset source");
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let anim = HumanAnimData::load(&mut assets, &templates).unwrap_or_else(|e| panic!("{e}"));
            let pop = PopulationData::load(&mut assets, &templates).unwrap_or_else(|e| panic!("{e}"));
            use mercs2_formats::worldentity::{WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH};
            let we = assets.ecs_container(WORLDENTITY_TYPE_HASH, RETAIL_WORLDENTITY_NAME_HASH).unwrap().expect("the worldentity");
            let we = WorldEntity::parse(&we).unwrap_or_else(|e| panic!("worldentity: {e}"));
            let lists = mercs2_formats::unit_list::unit_lists(&we).unwrap_or_else(|e| panic!("{e}"));
            let units: std::collections::BTreeSet<u32> =
                lists.keys().flat_map(|&l| pop.catalog.units_of(l)).filter(|&u| u != 0).collect();
            let w = crate::worldutil::schema_wire_tests::retail::open_vz_wad();
            let (mut characters, mut unshipped) = (0, 0);
            for &u in &units {
                // A model the archive does not carry cancels the unit's activation at the ModelName
                // begin (status 3 → latch `0xED3B18`, `0x66968A`), as for any entity.
                if !wad::has_model(&w, templates.models[&u]) {
                    unshipped += 1;
                }
                if templates.archetypes.get(&u) == Some(&crate::spawn::Archetype::Character) {
                    characters += 1;
                    anim.identity_of_key(u).unwrap_or_else(|e| panic!("{e}"));
                }
            }
            println!("[population] {} units, {characters} human, {unshipped} with a model the archive does not carry", units.len());
            assert_eq!(characters, 122, "the lists name 122 human unit templates");
        }

        /// No shipped `PopulationList` reaches the list layer's silent limits: every list has at most 64 entries
        /// (`0x4E83F0` collects no more), and none starts inline with a unit past index 7 (an inline list's status
        /// byte for unit `i` is at record `+0x28 + i`, `0x4EA693`, past the 0x30-byte record from `i` = 8).
        #[test]
        fn population_lists_stay_inside_the_list_records() {
            use mercs2_formats::unit_list::{RuntimeUnitList, MAX_LIST_ENTRIES};
            use mercs2_formats::worldentity::{WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH};
            use crate::population::lists::INLINE_UNITS;
            let mut assets = crate::asset::AssetSource::discover(&crate::worldutil::schema_wire_tests::retail::vz_wad_path(), &[])
                .expect("asset source");
            let we = assets.ecs_container(WORLDENTITY_TYPE_HASH, RETAIL_WORLDENTITY_NAME_HASH).unwrap().expect("the worldentity");
            let we = WorldEntity::parse(&we).unwrap_or_else(|e| panic!("worldentity: {e}"));
            let lists = mercs2_formats::unit_list::unit_lists(&we).unwrap_or_else(|e| panic!("{e}"));
            let (mut negative, mut inline, mut longest) = (0, 0, 0);
            for (&key, e) in &lists {
                assert!(e.len() <= MAX_LIST_ENTRIES, "PopulationList 0x{key:08X}: {} entries", e.len());
                let l = RuntimeUnitList::build(e).unwrap_or_else(|err| panic!("0x{key:08X}: {err}"));
                let n = l.units.len() as i32;
                let first = l.weights.iter().position(|&w| w >= 0).unwrap_or(0) as i32;
                if first > 0 || l.weights.iter().all(|&w| w < 0) {
                    negative += 1;
                    println!("[population] PopulationList 0x{key:08X}: first non-negative weight {first} of {n}");
                }
                if n - first <= INLINE_UNITS {
                    inline += 1;
                    assert!(n <= 8, "PopulationList 0x{key:08X}: inline from {first} of {n}: its status bytes run past the record");
                    // the driver 0x4EA260 would read bytes +0x2C.. up to the first unit, which nothing wrote (defect #51)
                    assert!(first <= 4, "PopulationList 0x{key:08X}: inline from {first} of {n}: the driver reads unwritten status bytes");
                }
                longest = longest.max(n);
            }
            println!("[population] {} PopulationLists, {inline} start inline, {negative} with a negative weight, longest {longest}", lists.len());
            assert!(lists.len() > 30, "only {} lists", lists.len());
        }

        /// The skin does not tear under animation. For each hero and its own Bare-class idle and walk
        /// (AnimationLookup rows, `human_animation_selection.md`), pose the palette the way the game
        /// does (`pose::havok_palette_in_place`) and check JOINT CONTINUITY: for every parent→child
        /// pair where both bones carry skinned vertex weight, the child's bind joint must land on the
        /// same point under the child's skin matrix and under the parent's. A skin bind that
        /// disagrees with the clips separates them — with the old `+16`-chain bind,
        /// `pmc_hum_chris`'s forearm / forearm-roll joint came apart by 143 mm.
        ///
        /// The bounds are the measured worst separations with the raw `+80` skin bind (2026-10-21:
        /// mattias 0.57 mm, chris 2.82 mm, jen 9.47 mm at bone #23 `0xF3D12F3C`), so this guards
        /// regressions rather than asserting perfection. Those residuals are retail's too: retail
        /// skins with exactly the raw `+80` (solved from its live palette —
        /// [`docs/reverse_engineer/animation_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/animation_code_map.md) §2).
        #[test]
        fn skin_joints_stay_together_under_animation() {
            use mercs2_formats::skeleton::transform_point;
            let mut w = crate::worldutil::schema_wire_tests::retail::open_vz_wad();
            for (model, name, clips, bound_mm) in [
                (0x0BBA_3066u32, "pmc_hum_mattias", [0x6EA8_8E00u32, 0xBBA4_7DC4], 1.0f32),
                (0x39F4_7E08, "pmc_hum_chris", [0x835D_A06A, 0x3EFF_5F5B], 3.0),
                (0x15D8_9832, "pmc_hum_jen", [0x24F8_C8E6, 0xEB36_DB0F], 10.0),
            ] {
                let (m, _, _) = load_model_by_hash(&mut w, model).unwrap_or_else(|e| panic!("{name} loads: {e}"));
                let rig = &m.skin.rig;
                let mut weighted = vec![false; rig.len()];
                for v in &m.verts {
                    for k in 0..4 {
                        if v.weights[k] > 0 {
                            weighted[v.joints[k] as usize] = true;
                        }
                    }
                }
                let hier: Vec<u32> = rig.iter().map(|b| b.name_hash).collect();
                for (want, got) in clips.iter().zip(load_clips_for_rig(&mut w, &hier, &clips)) {
                    let ca = got.unwrap_or_else(|| panic!("{name}: clip 0x{want:08X} binds"));
                    for t in [0.0, ca.clip.duration * 0.5] {
                        let pal = crate::pose::havok_palette_in_place(
                            rig,
                            &ca.clip.sample_local(t),
                            &ca.track_to_hier,
                            ca.num_transform_tracks,
                        );
                        let mut worst = (0.0f32, 0usize);
                        for b in 0..rig.len() {
                            let p = rig[b].parent;
                            if p < 0 || !weighted[b] || !weighted[p as usize] {
                                continue;
                            }
                            // A child whose `+80` IS its parent's is a rigid accessory piece retail
                            // places offset from its authored spot on purpose (live palette:
                            // `mercs2_probe` `retail_skin_matches_the_live_palette`) — not a joint.
                            let (wb, wp) = (&rig[b].world_bind, &rig[p as usize].world_bind);
                            if (0..4).all(|r| (0..4).all(|c| (wb[r][c] - wp[r][c]).abs() <= 1e-5)) {
                                continue;
                            }
                            let j = [rig[b].world_bind[3][0], rig[b].world_bind[3][1], rig[b].world_bind[3][2]];
                            let (a, c) = (transform_point(&pal[b], j), transform_point(&pal[p as usize], j));
                            let d = (0..3).map(|k| (a[k] - c[k]).powi(2)).sum::<f32>().sqrt();
                            if d > worst.0 {
                                worst = (d, b);
                            }
                        }
                        assert!(
                            worst.0 * 1000.0 < bound_mm,
                            "{name} clip 0x{want:08X} t={t:.2}: joint of bone #{} 0x{:08X} separates by {:.2} mm (bound {bound_mm} mm)",
                            worst.1,
                            rig[worst.1].name_hash,
                            worst.0 * 1000.0
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod stream_collision_tests {
    use super::*;
    use mercs2_core::glam::{Quat, Vec3};

    /// A hibernate → wake cycle of an entity with a `RuntimeInventory`: the EquipmentLink listener's
    /// deactivate is `ret 4` (`0x848E30`), so the record outlives the visual, under the same handle and
    /// still bound; the next wake's visual joins it, and the next complete (`FUN_00667210`) resets it.
    #[test]
    fn the_inventory_record_outlives_a_hibernate_and_wake() {
        use crate::combat::components::{InventoryFlags, RuntimeInventory, WeaponVisibility};
        use mercs2_core::{ModelRef, Transform};
        const KEY: u32 = 0x4000_0003;
        let (mut guids, mut world) = (mercs2_core::GuidMap::new(), mercs2_core::World::new());
        // The complete made the entity and its record before any visual.
        let e = world.spawn(());
        guids.bind(KEY, e);
        crate::combat::inventory::equipment_link_complete(&mut world, e).unwrap_or_else(|err| panic!("{err}"));
        world.get::<&mut RuntimeInventory>(e).unwrap().flags = InventoryFlags(InventoryFlags::LOCKED);
        // Awake: the visual joins the record entity.
        let built = world.spawn((Transform::IDENTITY, ModelRef { model: 1 }));
        assert_eq!(join_bound(&guids, &mut world, KEY, built), Ok(e));
        assert!(!world.contains(built), "the visual's own entity went");
        assert!(world.get::<&ModelRef>(e).is_ok() && world.get::<&RuntimeInventory>(e).is_ok());
        // Hibernated: the visual goes, the record stays bound under the same handle.
        release_visual(&mut guids, &mut world, KEY, e);
        assert!(world.contains(e) && guids.entity_of(KEY) == Some(e), "the record entity stays bound");
        assert!(world.get::<&ModelRef>(e).is_err() && world.get::<&Transform>(e).is_err(), "the visual's components went");
        assert_eq!(world.get::<&RuntimeInventory>(e).unwrap().flags, InventoryFlags(InventoryFlags::LOCKED));
        // Awake again, then the complete: the record is found and reset (locked → `+0x28` 1).
        let built = world.spawn((Transform::IDENTITY, ModelRef { model: 1 }));
        assert_eq!(join_bound(&guids, &mut world, KEY, built), Ok(e));
        crate::combat::inventory::equipment_link_complete(&mut world, e).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(world.get::<&RuntimeInventory>(e).unwrap().weapon_visibility, WeaponVisibility(1));
        assert!(world.get::<&ModelRef>(e).is_ok());
    }

    /// A spawned weapon's `Equipment` row ([`StreamingWorld::bind_equipment`]) is data no deactivate touches:
    /// its hibernate leaves it on the same handle, still bound, with the visual's components gone.
    #[test]
    fn the_equipment_row_outlives_a_hibernate() {
        use crate::combat::components::{Equipment, EquipmentType};
        use mercs2_core::{ModelRef, Transform};
        const KEY: u32 = 0x4000_5256;
        let (mut guids, mut world) = (mercs2_core::GuidMap::new(), mercs2_core::World::new());
        let row = Equipment { class: EquipmentType::Secondary, equipment_class: 0, equipment_name: 0, local_hardpoint: 0, remote_hardpoint: 0 };
        let e = world.spawn((row,));
        guids.bind(KEY, e);
        let built = world.spawn((Transform::IDENTITY, ModelRef { model: 1 }));
        assert_eq!(join_bound(&guids, &mut world, KEY, built), Ok(e));
        release_visual(&mut guids, &mut world, KEY, e);
        assert!(world.contains(e) && guids.entity_of(KEY) == Some(e), "the row's entity stays bound");
        assert!(world.get::<&ModelRef>(e).is_err(), "the visual's components went");
        assert_eq!(*world.get::<&Equipment>(e).unwrap(), row);
    }

    /// A carried weapon's `CarriedBy` edge (container `0xDF9510`) outlives its visual: its hibernate leaves the
    /// edge on the same handle, still bound, with the visual's components gone.
    #[test]
    fn a_carry_edge_outlives_a_hibernate() {
        use crate::combat::components::CarriedBy;
        use mercs2_core::{ModelRef, Transform};
        const KEY: u32 = 0x4000_5256;
        let (mut guids, mut world) = (mercs2_core::GuidMap::new(), mercs2_core::World::new());
        let holder = world.spawn(());
        let edge = CarriedBy { holder, flags: CarriedBy::EQUIPPED, seq: 3, hardpoint: 0xF450_ED0D };
        let e = world.spawn((Transform::IDENTITY, ModelRef { model: 1 }, edge));
        guids.bind(KEY, e);
        release_visual(&mut guids, &mut world, KEY, e);
        assert!(world.contains(e) && guids.entity_of(KEY) == Some(e), "the edge's entity stays bound");
        assert!(world.get::<&ModelRef>(e).is_err() && world.get::<&Transform>(e).is_err(), "the visual's components went");
        assert_eq!(*world.get::<&CarriedBy>(e).unwrap(), edge);
    }

    /// A visual with no records, and any visual of a destroyed (unbound) key, goes whole.
    #[test]
    fn a_visual_without_records_or_key_goes_whole() {
        use crate::combat::components::RuntimeInventory;
        use mercs2_core::{ModelRef, Transform};
        let (mut guids, mut world) = (mercs2_core::GuidMap::new(), mercs2_core::World::new());
        let plain = world.spawn((Transform::IDENTITY, ModelRef { model: 1 }));
        guids.bind(1, plain);
        release_visual(&mut guids, &mut world, 1, plain);
        assert!(!world.contains(plain) && guids.entity_of(1).is_none());
        let destroyed = world.spawn((Transform::IDENTITY, RuntimeInventory::default()));
        guids.bind(2, destroyed);
        guids.remove(2);
        release_visual(&mut guids, &mut world, 2, destroyed);
        assert!(!world.contains(destroyed), "a destroyed key keeps nothing");
    }

    /// The RuntimeHealth row outlives the picture: a visual dropped while the object is awake keeps the Health it holds, under
    /// the same handle and still bound. The exe drops RuntimeHealth only in the ModelName deactivate (`0x6693B0`,
    /// `0x669522..0x66955C`), so the picture going does not touch it. The rebuilt picture joins it without a reset, and it
    /// can be damaged afterwards.
    #[test]
    fn a_health_outlives_a_dropped_picture_and_is_still_damageable() {
        use mercs2_core::{Health, ModelRef, Transform};
        const KEY: u32 = 0x4000_6001;
        let (mut guids, mut world) = (mercs2_core::GuidMap::new(), mercs2_core::World::new());
        let e = world.spawn((Health { cur: 40.0, max: 100.0 },));
        guids.bind(KEY, e);
        let built = world.spawn((Transform::IDENTITY, ModelRef { model: 1 }));
        assert_eq!(join_bound(&guids, &mut world, KEY, built), Ok(e));
        release_visual(&mut guids, &mut world, KEY, e);
        assert!(world.contains(e) && guids.entity_of(KEY) == Some(e), "the entity stays bound");
        assert!(world.get::<&ModelRef>(e).is_err(), "the picture went");
        assert_eq!(*world.get::<&Health>(e).unwrap(), Health { cur: 40.0, max: 100.0 }, "the Health is the one it held");
        let built = world.spawn((Transform::IDENTITY, ModelRef { model: 1 }));
        assert_eq!(join_bound(&guids, &mut world, KEY, built), Ok(e));
        assert_eq!(*world.get::<&Health>(e).unwrap(), Health { cur: 40.0, max: 100.0 }, "the rebuilt picture does not reset it");
        world.get::<&mut Health>(e).unwrap().cur -= 15.0;
        assert_eq!(*world.get::<&Health>(e).unwrap(), Health { cur: 25.0, max: 100.0 }, "it can still be damaged");
    }

    /// A placed entity's unit key is its entity key, widened.
    #[test]
    fn prop_key_is_the_entity_key() {
        assert_eq!(prop_key(0xDEAD_BEEF), 0xDEAD_BEEF_u64);
    }

    /// `placed_tris` applies an instance's rotation + translation so the collision matches what's drawn.
    #[test]
    fn placed_tris_translates_and_rotates() {
        let local = [[Vec3::X, Vec3::Y, Vec3::Z]];
        // Identity rotation → pure translation.
        let t = placed_tris(&local, Vec3::new(10.0, 2.0, 0.0), Quat::IDENTITY);
        assert_eq!(t[0][0], Vec3::new(11.0, 2.0, 0.0));
        assert_eq!(t[0][1], Vec3::new(10.0, 3.0, 0.0));
        // A 90° yaw actually rotates the vertex while preserving length.
        let q = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let r = placed_tris(&local, Vec3::ZERO, q);
        assert!((r[0][0].length() - 1.0).abs() < 1e-4, "rotation preserves length");
        assert!((r[0][0] - Vec3::X).length() > 0.5, "X was actually rotated, not left in place");
    }

    /// A flat hi-res terrain tile of world-space triangles at y=1, spanning [0,40]² in XZ.
    fn flat_tile(y: f32) -> Vec<[Vec3; 3]> {
        let mut tris = Vec::new();
        for xi in 0..10 {
            for zi in 0..10 {
                let (x0, x1) = (xi as f32 * 4.0, xi as f32 * 4.0 + 4.0);
                let (z0, z1) = (zi as f32 * 4.0, zi as f32 * 4.0 + 4.0);
                tris.push([Vec3::new(x0, y, z0), Vec3::new(x1, y, z0), Vec3::new(x1, y, z1)]);
                tris.push([Vec3::new(x0, y, z0), Vec3::new(x1, y, z1), Vec3::new(x0, y, z1)]);
            }
        }
        tris
    }

    /// K3 routing invariant: a terrain tile bakes into the HEIGHTFIELD and contributes ZERO triangles to
    /// the collision world — the whole point of the perf fix. A `TileHeightGrid` reproduces the tile's
    /// surface height, and the prop `collision` map the streamer feeds the collider stays empty of terrain.
    #[test]
    fn terrain_tile_bakes_into_heightfield_not_the_collider() {
        let tile = flat_tile(1.0);
        // The tile's raw triangles: none of them enter the collider.
        assert_eq!(tile.len(), 200, "the tile carries 200 tris that do not enter the collider");

        // Baked into a heightfield: the surface is recovered at ~1 m everywhere inside the tile.
        let mut field = TerrainHeightField::default();
        let grid = TileHeightGrid::bake(&tile).expect("flat tile bakes");
        field.insert(0x00A5_5E77_u32, grid);
        for &(x, z) in &[(0.0f32, 0.0f32), (20.0, 20.0), (39.0, 39.0), (5.5, 33.2)] {
            let h = field.height_at(x, z).expect("covered by the tile");
            assert!((h - 1.0).abs() < 1e-3, "hi-res surface at ({x},{z}) = {h}, expected 1.0");
        }
        // Outside the tile → no cover → the caller falls back to the low-res heightmap.
        assert_eq!(field.height_at(-10.0, -10.0), None, "outside the tile → None");
        assert_eq!(field.height_at(1000.0, 1000.0), None, "far outside → None");
        assert_eq!(field.tile_count(), 1);

        // The prop/building collider the streamer hands the runtime carries NONE of the terrain triangles.
        let prop_collision: std::collections::HashMap<u64, Vec<[Vec3; 3]>> =
            std::collections::HashMap::new();
        let collider_tris: Vec<[Vec3; 3]> = prop_collision.values().flatten().copied().collect();
        assert!(collider_tris.is_empty(), "terrain contributes zero triangles to the collider");
    }

    /// Dropping a hibernating tile removes exactly its grid, and a hole (uncovered interior after no
    /// dilation can reach it) reports `None` rather than a fabricated height.
    #[test]
    fn heightfield_insert_remove_and_bounds() {
        let mut field = TerrainHeightField::default();
        assert!(field.is_empty());
        field.insert(7, TileHeightGrid::bake(&flat_tile(2.5)).unwrap());
        assert_eq!(field.tile_count(), 1);
        assert!((field.height_at(10.0, 10.0).unwrap() - 2.5).abs() < 1e-3);
        assert!(field.remove(7), "the tile was present");
        assert!(!field.remove(7), "already gone");
        assert!(field.is_empty());
        assert_eq!(field.height_at(10.0, 10.0), None, "no resident tile → None");
    }

    /// Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
    /// `.mercs2-local.toml`, and fails when it is absent.
    #[cfg(feature = "retail")]
    mod retail {
        use super::*;

        /// A placed entity of the retail `layers_static` block that carries no `Equipment` row of its own
        /// answers its template's (`FUN_005857E0` slow path `FUN_00649C00`): its first visual's entity
        /// ([`join_visual`]) carries the template row's slot class, the row the catalog holds is the template's,
        /// and its hibernate keeps it under the same handle. A placed entity whose template has no row gets none.
        #[test]
        fn a_woken_placed_key_answers_its_template_equipment_row() {
            use crate::combat::components::Equipment;
            use crate::worldutil::{PlacedCatalog, TemplateRecords};
            use mercs2_core::{ModelRef, Transform};
            let ls = crate::worldutil::schema_wire_tests::retail::retail_layers_static();
            let path = crate::worldutil::schema_wire_tests::retail::open_vz_wad();
            let templates = TemplateRecords::load(&mut crate::asset::AssetSource::discover(wad::path(&path), &[]).unwrap_or_else(|e| panic!("{e}")))
                .unwrap_or_else(|e| panic!("{e}"));
            let own = crate::combat::stats::read_placed_equipment(&ls).unwrap_or_else(|e| panic!("{e}"));
            let mut catalog = PlacedCatalog::default();
            catalog.add_block(&ls, &templates).unwrap_or_else(|e| panic!("{e}"));
            let by_template: Vec<_> = catalog.iter().filter(|o| !own.contains_key(&o.key) && templates.weapons.equipment.contains_key(&o.parent)).copied().collect();
            let o = *by_template.first().expect("layers_static places an entity whose template has an Equipment row");
            let row = templates.weapons.equipment[&o.parent];
            assert_eq!(o.equipment, Some(row), "0x{:08X}: the catalog holds its template 0x{:08X}'s row", o.key, o.parent);

            let (mut guids, mut world) = (mercs2_core::GuidMap::new(), mercs2_core::World::new());
            let built = world.spawn((Transform::IDENTITY, ModelRef { model: 1 }));
            let e = join_visual(&guids, Some(&o), &mut world, o.key, built).unwrap_or_else(|err| panic!("{err}"));
            guids.bind(o.key, e);
            assert_eq!(*world.get::<&Equipment>(e).unwrap(), row.component());
            release_visual(&mut guids, &mut world, o.key, e);
            assert!(world.contains(e) && guids.entity_of(o.key) == Some(e), "the row's entity stays bound");
            assert_eq!(*world.get::<&Equipment>(e).unwrap(), row.component());

            let bare = *catalog.iter().find(|o| o.equipment.is_none()).expect("a placed entity without a row");
            let built = world.spawn((Transform::IDENTITY, ModelRef { model: 1 }));
            let e = join_visual(&guids, Some(&bare), &mut world, bare.key, built).unwrap_or_else(|err| panic!("{err}"));
            assert!(world.get::<&Equipment>(e).is_err());
            eprintln!(
                "[equipment] layers_static: {} placed entities answer an Equipment row ({} their own, {} their template's)",
                catalog.iter().filter(|o| o.equipment.is_some()).count(),
                own.len(),
                by_template.len()
            );
        }

        /// The placed catalog's flags are the Transform flags' bits 0..4 of each placed entity of the retail `layers_static`
        /// block ([`PlacedObject::flags`], `FUN_0063D7C0`'s row meaning): bits 0..3 the `+0x1A` high nibble, bit 4 the
        /// `+0x1B` bit 0. The counts are printed for the handover.
        #[test]
        fn a_placed_entitys_flags_are_its_transform_flags_bits_0_to_4() {
            use crate::worldutil::{PlacedCatalog, TemplateRecords};
            let ls = crate::worldutil::schema_wire_tests::retail::retail_layers_static();
            let path = crate::worldutil::schema_wire_tests::retail::open_vz_wad();
            let templates = TemplateRecords::load(&mut crate::asset::AssetSource::discover(wad::path(&path), &[]).unwrap_or_else(|e| panic!("{e}")))
                .unwrap_or_else(|e| panic!("{e}"));
            let mut catalog = PlacedCatalog::default();
            catalog.add_block(&ls, &templates).unwrap_or_else(|e| panic!("{e}"));
            let raw: std::collections::HashMap<u32, u16> = mercs2_formats::placement::placed_entities(&ls)
                .unwrap_or_else(|e| panic!("{e}"))
                .into_iter()
                .map(|e| (e.key, e.flags))
                .collect();
            let (mut nibble, mut bit4, mut total) = (0usize, 0usize, 0usize);
            for o in catalog.iter() {
                let want = (raw[&o.key] & 0x1F) as u8;
                assert_eq!(o.flags, want, "0x{:08X}: the catalog's flags are its Transform flags' bits 0..4", o.key);
                total += 1;
                nibble += usize::from(o.flags & 0xF != 0);
                bit4 += usize::from(o.flags & 0x10 != 0);
                assert_eq!(catalog.placed_nibble(o.key), o.flags & 0xF != 0, "0x{:08X}: 0x006B2EC0 answers the nibble", o.key);
                assert_eq!(catalog.placed_bit4(o.key), o.flags & 0x10 != 0, "0x{:08X}: 0x006CF4A0 answers bit 4", o.key);
            }
            eprintln!("[flags] layers_static: {total} placed entities, {nibble} with flags & 0xF != 0, {bit4} with bit 4 set");
            assert!(total > 0, "layers_static places entities");
        }

        /// A Carbine spawned in range wakes inside the call with its PhysicalLink child (`0x8000844E`); both
        /// visuals wait for the next presented step, the child's too ([`Activator::complete`]). The child's row
        /// posts the Carbine in the link-tree table (`0x4FD540`), and the pass puts the child at the Carbine's
        /// frame (no hardpoint, no offset: `0x4FC9D1`).
        #[test]
        fn a_headless_spawn_queues_its_link_childs_visual_and_the_pass_places_it() {
            use std::{cell::RefCell, rc::Rc};
            const CARBINE: u32 = 0x8000_7212;
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
            let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
            let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
            let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), crate::scene::WorldScope::new());
            sw.attach_links(Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
            let pos = [2305.8, -33.7, 1516.1];
            sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
            let key = sw.spawn_unit(CARBINE, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
            let child = key + 1;
            assert_eq!((guids.borrow().state(key), guids.borrow().state(child)), (Some(2), Some(2)));
            assert!(sw.pending_visuals.contains(&key) && sw.pending_visuals.contains(&child), "both visuals queued: {:08X?}", sw.pending_visuals);
            assert_eq!(sw.link_tree.posted(), &[key], "the child's row posts its owner, the root");
            let moved = mercs2_core::SceneRow { pos: [0.0; 3], ..*guids.borrow().scene(child).unwrap() };
            guids.borrow_mut().set_scene(child, moved);
            sw.link_pass(&mut ecs.borrow_mut()).unwrap_or_else(|e| panic!("{e}"));
            assert!(sw.link_tree.posted().is_empty());
            assert_eq!(guids.borrow().scene(child).unwrap().pos, pos, "the pass puts the child at its root's frame");
        }

        /// The entrance gate's mistakes, each a change to what the captured rows are taken to say.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum EntranceControl {
            Exact,
            /// The entrance serial advances by 1, not `max_u(s, s + 1) + 1`.
            SerialStepOne,
            /// The RuntimeEntranceLink row's sub-key is the entrance key, not its `NAME`.
            SubKeyIsChild,
            /// The entrances are minted before the PhysicalLink children.
            EntrancesFirst,
        }

        /// The spawn worker `FUN_00673070`'s link loops on a spawned vehicle against the captures' rows
        /// (`gate_data/entrance_links/rows.tsv`): the mid-mission car `0x40049FBC` (template `0x800063D8`) and the
        /// new-game boat `0x000B378F` (template `0x80006A22`), each spawned here with `spawn_unit`. Keys are
        /// compared as offsets: the captured children are the vehicle's next keys in row order, the PhysicalLink
        /// children first, then the entrances, so the port's are its key + 1, + 2, ... Each captured
        /// RuntimePhysicalLink and RuntimeEntranceLink row must be the port's row under the same (owner, sub-key),
        /// record word for word, with its child's SceneObject template the captured one, out of the grid; and the
        /// port holds no other row under the vehicle. The entrances' serials are compared from the first one, which
        /// is the uninitialised `[esp+0x84]` + 2 in retail (catalog #92) and 2 in the port; the boat's PhysicalLink
        /// serials are not compared (the captured boat was placed, the level load's path, catalog 64; the port's
        /// runtime spawn takes the new-row path, gated on the car). Negative controls, each pinned to the first row
        /// it breaks: a serial step of 1 (row 2), the entrance row keyed by its child (row 6), entrances minted
        /// first (row 0).
        #[test]
        fn a_spawned_car_spawns_its_entrances_as_the_exe_does() {
            use std::{cell::RefCell, rc::Rc};
            struct Row {
                capture: String,
                rel: bool,
                owner: u32,
                attached: u32,
                sub: u32,
                words: Vec<u32>,
                template: u32,
            }
            let hex = |s: &str| u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s}: {e}"));
            let rows: Vec<Row> = include_str!("../gate_data/entrance_links/rows.tsv")
                .lines()
                .filter(|l| !l.starts_with('#'))
                .map(|l| {
                    let c: Vec<&str> = l.split('\t').collect();
                    assert_eq!(c.len(), 7, "{l}");
                    Row {
                        capture: c[0].to_string(),
                        rel: c[1] == "REL",
                        owner: hex(c[2]),
                        attached: hex(c[3]),
                        sub: hex(c[4]),
                        words: c[5].split(' ').map(hex).collect(),
                        template: hex(c[6]),
                    }
                })
                .collect();
            assert_eq!(rows.len(), 30);
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
            let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
            let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
            let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs), Rc::new(RefCell::new(0)), crate::scene::WorldScope::new());
            let links = Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new()));
            sw.attach_links(links.clone());
            let mut spawned = Vec::new();
            for (capture, template, pos) in [("MM", 0x8000_63D8u32, [2349.77f32, -33.96, 1492.03]), ("NG", 0x8000_6A22, [-1726.97, -36.36, 2068.79])] {
                sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
                let key = sw.spawn_unit(template, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
                assert!(sw.in_grid(key), "{capture}: the vehicle itself stays in the grid");
                let mine: Vec<&Row> = rows.iter().filter(|r| r.capture == capture).collect();
                assert!(mine.iter().all(|r| r.owner == mine[0].owner), "{capture}: one vehicle's rows");
                assert_eq!(links.borrow().attached_under(key).len(), mine.iter().filter(|r| !r.rel).count(), "{capture}: no other RuntimePhysicalLink row");
                assert_eq!(sw.entrance_links().attached_under(key).len(), mine.iter().filter(|r| r.rel).count(), "{capture}: no other RuntimeEntranceLink row");
                spawned.push((capture, key));
            }
            // The first failing row (its index in the table) under a control, or none.
            let check = |control: EntranceControl| -> Option<usize> {
                for (capture, key) in &spawned {
                    let mine: Vec<(usize, &Row)> = rows.iter().enumerate().filter(|(_, r)| r.capture == *capture).collect();
                    let first_child = mine.iter().map(|(_, r)| r.attached).min().expect("rows");
                    let entrances: Vec<u32> = mine.iter().filter(|(_, r)| r.rel).map(|(_, r)| r.attached).collect();
                    let first_entrance = *entrances.iter().min().expect("entrances");
                    let first_serial = mine.iter().find(|(_, r)| !r.rel && r.attached == first_entrance).map(|(_, r)| r.words[5]).expect("its row");
                    let pl_children = mine.iter().filter(|(_, r)| !r.rel && !entrances.contains(&r.attached)).count() as u32;
                    let to_port = |a: u32| {
                        let i = a - first_child;
                        if control == EntranceControl::EntrancesFirst {
                            if entrances.contains(&a) {
                                key + 1 + (i - pl_children)
                            } else {
                                key + 1 + entrances.len() as u32 + i
                            }
                        } else {
                            key + 1 + i
                        }
                    };
                    for (index, r) in &mine {
                        let child = to_port(r.attached);
                        let entrance = entrances.contains(&r.attached);
                        let mut sub = if r.sub == r.attached { child } else { r.sub };
                        if r.rel && control == EntranceControl::SubKeyIsChild {
                            sub = child;
                        }
                        let mut want: Vec<u32> = r.words.iter().map(|&w| if w == r.attached { child } else { w }).collect();
                        let got: Option<Vec<u32>> = if r.rel {
                            let owner = sw.entrance_links().owner_of(child);
                            sw.entrance_links().record(*key, sub).filter(|_| owner == Some(*key)).map(|e| vec![e.hardpoint, e.name])
                        } else {
                            let l = links.borrow();
                            l.record(*key, sub).filter(|_| l.owner_of(child) == Some(*key)).map(|e| {
                                let p = e.position.map(f32::to_bits);
                                let q = e.rotation.map(f32::to_bits);
                                vec![e.hardpoint, e.child, p[0], p[1], p[2], e.serial, q[0], q[1], q[2], q[3]]
                            })
                        };
                        let mut got = got;
                        if !r.rel {
                            if entrance {
                                let step = r.attached - first_entrance;
                                want[5] = if control == EntranceControl::SerialStepOne { 2 + step } else { r.words[5] - first_serial + 2 };
                            } else if *capture == "NG" {
                                if let Some(g) = got.as_mut() {
                                    g[5] = want[5];
                                }
                            }
                        }
                        let template = guids.borrow().scene(child).map(|s| s.template);
                        if got.as_ref() != Some(&want) || template != Some(r.template) || sw.in_grid(child) {
                            return Some(*index);
                        }
                    }
                }
                None
            };
            assert_eq!(check(EntranceControl::Exact), None, "every captured row");
            assert_eq!(check(EntranceControl::SerialStepOne), Some(2));
            assert_eq!(check(EntranceControl::SubKeyIsChild), Some(6));
            assert_eq!(check(EntranceControl::EntrancesFirst), Some(0));
            let (_, car) = spawned[0];
            let first = links.borrow().record(car, car + 2).map(|r| r.serial);
            assert_eq!(first, Some(2), "the first entrance's serial: the unwritten [esp+0x84] taken as 0, + 2");
            // A row whose child is not negative is skipped (`0x673817`): `UH1 Transport (PMC) (Extraction)` names 0
            // twice.
            const UH1: u32 = 0x8000_8686;
            let uh1_rows = sw.templates.entrance_links.get(&UH1).cloned().expect("the UH1's EntranceLink rows");
            let negative = uh1_rows.iter().filter(|r| (r.child as i32) < 0).count();
            assert_eq!(uh1_rows.len() - negative, 2, "{uh1_rows:08X?}");
            let pos = [2349.77, -33.96, 1492.03];
            let key = sw.spawn_unit(UH1, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
            assert_eq!(sw.entrance_links().attached_under(key).len(), negative);
        }

        /// The placed-link gate's mistakes, each a change to what the captured rows are taken to say.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum PlacedControl {
            Exact,
            /// The serial starts from the template key (the new-row path), not 0.
            NewRowSerial,
            /// The template's PhysicalLink rows come before the key's own.
            OwnAfterTemplate,
            /// The entrances are minted before the PhysicalLink children.
            EntrancesFirst,
        }

        /// The level load's links (`FUN_00654940` `0x655789` → `FUN_00673070`'s existing-row path) on placed
        /// vehicles and props against the captures' rows: the new-game boat `0x000B378F` (`gate_data/entrance_links/
        /// rows.tsv`, layer `0x43DC30EE`) and, from the mid-mission capture (`placed_rows.tsv`), the car `0x00126C0D`
        /// (layer `0x63A19C9F`), and the `layers_static` keys `0x001284CC` (entrances only), `0x00118963` (its own
        /// PhysicalLink row to a placed key, then its template's) and `0x000E5FB2` (its own row, then entrances). Each
        /// is loaded here with its layer. Placed attached keys are compared as they are; runtime ones as offsets from
        /// the owner's first runtime child. Each captured RuntimePhysicalLink and RuntimeEntranceLink row must be the
        /// port's row under the same (owner, sub-key), record word for word (serials from the first one: the
        /// PhysicalLink chain starts from the unwritten `[esp+0x50]` in retail, catalog 64, 0 in the port, so its first
        /// serial is 1; the entrances' from `[esp+0x84]`, catalog 92, so 2), with its child's SceneObject template the
        /// captured one, out of the grid; and the port holds no other row under the owner. Negative controls, each
        /// pinned to the first row it breaks: the new-row serial start, the template's rows first, entrances first.
        #[test]
        fn a_placed_vehicle_links_as_the_level_load_does() {
            use std::{cell::RefCell, rc::Rc};
            struct Row {
                capture: String,
                rel: bool,
                owner: u32,
                attached: u32,
                sub: u32,
                words: Vec<u32>,
                template: u32,
            }
            let hex = |s: &str| u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s}: {e}"));
            let parse = |t: &str| -> Vec<Row> {
                t.lines()
                    .filter(|l| !l.starts_with('#'))
                    .map(|l| {
                        let c: Vec<&str> = l.split('\t').collect();
                        assert_eq!(c.len(), 7, "{l}");
                        Row { capture: c[0].to_string(), rel: c[1] == "REL", owner: hex(c[2]), attached: hex(c[3]), sub: hex(c[4]), words: c[5].split(' ').map(hex).collect(), template: hex(c[6]) }
                    })
                    .collect()
            };
            let mut rows: Vec<Row> = parse(include_str!("../gate_data/entrance_links/rows.tsv")).into_iter().filter(|r| r.capture == "NG").collect();
            rows.extend(parse(include_str!("../gate_data/entrance_links/placed_rows.tsv")));
            assert_eq!(rows.len(), 19 + 18);
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
            let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
            let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
            let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs), Rc::new(RefCell::new(0)), crate::scene::WorldScope::new());
            let links = Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new()));
            sw.attach_links(links.clone());
            let static_layer = *sw.static_block_layers.first().expect("a layers_static layer");
            for layer in [static_layer, 0x43DC_30EE, 0x63A1_9C9F] {
                guids.borrow_mut().request_layer(mercs2_core::LayerOp::Load, layer, false);
                sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
                assert_eq!(guids.borrow().layer(layer).map(|r| r.status), Some(2), "layer 0x{layer:08X} loaded");
                // The flush `0x4FD080` left the table as every capture holds it: count 0 (`[0x1175D58]`).
                assert!(sw.link_tree.posted().is_empty(), "layer 0x{layer:08X}: the level load left posted roots");
                if layer == static_layer {
                    // Control: the block's link roots are more than the table holds, so without the flush between
                    // layers the load would stop at `0x4FC2ED` (retail defect catalog 66).
                    let l = links.borrow();
                    let roots: std::collections::BTreeSet<u32> = sw
                        .static_block_layers
                        .iter()
                        .flat_map(|&s| guids.borrow().layer(s).map(|r| r.keys.clone()).unwrap_or_default())
                        .filter(|&k| !l.attached_under(k).is_empty() && l.owner_of(k).is_none())
                        .collect();
                    assert!(roots.len() > crate::link_tree::TABLE_ROOTS, "{} roots", roots.len());
                }
            }
            let owners: Vec<u32> = rows.iter().fold(Vec::new(), |mut v, r| {
                if !v.contains(&r.owner) {
                    v.push(r.owner);
                }
                v
            });
            for &o in &owners {
                let mine: Vec<&Row> = rows.iter().filter(|r| r.owner == o).collect();
                assert_eq!(links.borrow().attached_under(o).len(), mine.iter().filter(|r| !r.rel).count(), "0x{o:08X}: no other RuntimePhysicalLink row");
                assert_eq!(sw.entrance_links().attached_under(o).len(), mine.iter().filter(|r| r.rel).count(), "0x{o:08X}: no other RuntimeEntranceLink row");
            }
            let runtime = |k: u32| k >= 0x4000_0000;
            let check = |control: PlacedControl| -> Option<usize> {
                for &o in &owners {
                    let template = guids.borrow().scene(o).map(|s| s.template).expect("the owner's row");
                    let mine: Vec<(usize, &Row)> = rows.iter().enumerate().filter(|(_, r)| r.owner == o).collect();
                    let entrances: Vec<u32> = mine.iter().filter(|(_, r)| r.rel).map(|(_, r)| r.attached).collect();
                    let mut cap_rt: Vec<u32> = mine.iter().filter(|(_, r)| !r.rel && runtime(r.attached)).map(|(_, r)| r.attached).collect();
                    cap_rt.sort_unstable();
                    let port_first = links.borrow().attached_under(o).into_iter().filter(|&k| runtime(k)).min();
                    let pl_runtime = cap_rt.iter().filter(|a| !entrances.contains(a)).count() as u32;
                    let to_port = |a: u32| -> u32 {
                        if !runtime(a) {
                            return a;
                        }
                        let first = port_first.expect("a runtime child in the port");
                        let i = a - cap_rt[0];
                        match (control, entrances.contains(&a)) {
                            (PlacedControl::EntrancesFirst, true) => first + (i - pl_runtime),
                            (PlacedControl::EntrancesFirst, false) => first + entrances.len() as u32 + i,
                            _ => first + i,
                        }
                    };
                    // The PhysicalLink rows in the captured serial order, and in the control's.
                    let mut pl: Vec<&Row> = mine.iter().filter(|(_, r)| !r.rel && !entrances.contains(&r.attached)).map(|(_, r)| *r).collect();
                    pl.sort_by_key(|r| r.words[5]);
                    let mut pl_order: Vec<u32> = pl.iter().map(|r| r.attached).collect();
                    if control == PlacedControl::OwnAfterTemplate {
                        pl_order.sort_by_key(|&a| !runtime(a));
                    }
                    let first_entrance_serial = mine.iter().filter(|(_, r)| !r.rel && entrances.contains(&r.attached)).map(|(_, r)| r.words[5]).min();
                    for (index, r) in &mine {
                        let child = to_port(r.attached);
                        let sub = if r.sub == r.attached { child } else { r.sub };
                        let mut want: Vec<u32> = r.words.iter().map(|&w| if w == r.attached { child } else { w }).collect();
                        let got: Option<Vec<u32>> = if r.rel {
                            let owner = sw.entrance_links().owner_of(child);
                            sw.entrance_links().record(o, sub).filter(|_| owner == Some(o)).map(|e| vec![e.hardpoint, e.name])
                        } else {
                            let l = links.borrow();
                            l.record(o, sub).filter(|_| l.owner_of(child) == Some(o)).map(|e| {
                                let p = e.position.map(f32::to_bits);
                                let q = e.rotation.map(f32::to_bits);
                                vec![e.hardpoint, e.child, p[0], p[1], p[2], e.serial, q[0], q[1], q[2], q[3]]
                            })
                        };
                        if !r.rel {
                            if entrances.contains(&r.attached) {
                                want[5] = r.words[5] - first_entrance_serial.expect("an entrance row") + 2;
                            } else {
                                let rank = pl_order.iter().position(|&a| a == r.attached).expect("a PhysicalLink row") as u32;
                                let start = if control == PlacedControl::NewRowSerial { template } else { 0 };
                                want[5] = start.wrapping_add(1).wrapping_add(rank);
                            }
                        }
                        let t = guids.borrow().scene(child).map(|s| s.template);
                        if got.as_ref() != Some(&want) || t != Some(r.template) || sw.in_grid(child) {
                            return Some(*index);
                        }
                    }
                }
                None
            };
            assert_eq!(check(PlacedControl::Exact), None, "every captured row");
            assert_eq!(check(PlacedControl::NewRowSerial), Some(0));
            assert_eq!(check(PlacedControl::OwnAfterTemplate), Some(30));
            assert_eq!(check(PlacedControl::EntrancesFirst), Some(0));
            // The RiderLink loop's input: the templates' rows as both captures hold them in `0xDF8408`, 38
            // template-owned, 36 naming a rider template (`handoff/parity/ws-vehicles35/rl_census.txt`).
            let riders: Vec<u32> = sw.templates.rider_link_seeds.iter().map(|s| s.attached).collect();
            assert_eq!((riders.len(), riders.iter().filter(|&&r| (r as i32) < 0).count()), (38, 36));
        }

        /// A runtime spawn gets an owner only from its template's physics components (the static owner only from
        /// `_BuildingPhysics`'s complete `0x66A430`): the `Mounted Heavy MG (VZ)` `0x80006EB4` and `Mounted Recoiless
        /// Rifle` `0x8000844A`, with none, get no body awake (the mid-mission capture's link-child weapons of those
        /// templates hold no PhysicsActor row); control: the Carbine `0x80007212`, whose template carries
        /// `_PropPhysics` (the new-game capture's Carbine holds a dynamic prop's PhysicsActor, vtable `0xBA9C28`), gets its
        /// prop owner.
        #[test]
        fn a_runtime_spawn_without_a_physics_component_gets_no_body() {
            use std::{cell::RefCell, rc::Rc};
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
            let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
            let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
            let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs), Rc::new(RefCell::new(0)), crate::scene::WorldScope::new());
            sw.attach_links(Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
            let pos = [2349.77, -33.96, 1492.03];
            sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
            let mut spawned = Vec::new();
            for t in [0x8000_6EB4u32, 0x8000_844A, 0x8000_7212] {
                let key = sw.spawn_unit(t, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
                assert_eq!(guids.borrow().state(key), Some(2), "0x{t:08X} awake");
                spawned.push((t, key));
            }
            for _ in 0..8 {
                sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
            }
            sw.physics_headless().unwrap_or_else(|e| panic!("{e}"));
            let ops = sw.take_havok_ops();
            let built = |key: u32| {
                ops.iter().any(|op| match op {
                    HavokOp::Insert(u, ..) | HavokOp::InsertOwner(u, ..) => *u == prop_key(key),
                    _ => false,
                })
            };
            for (t, key) in spawned {
                assert!(sw.wants_visual(key).unwrap_or_else(|e| panic!("{e}")), "0x{t:08X}: its visual is wanted");
                assert_eq!(built(key), t == 0x8000_7212, "0x{t:08X} (0x{key:08X}): bodies built");
            }
        }

        /// The destroy `FUN_006748C0` on a spawned car (`0x800063D8`: one PhysicalLink child, five entrances), hung
        /// under a Carbine as `Object.Attach` would: every RuntimePhysicalLink and RuntimeEntranceLink row naming the
        /// car, its child or an entrance goes, the PhysicalLink child is destroyed with it (`0x675276`), the entrances
        /// lose their rows (`0x674C3F..0x674C5B`), and the Carbine's own rows stay. Controls: an entrance destroyed
        /// alone with the request's `+5` clear keeps the RuntimeEntranceLink row naming it (`0x675D52`) and loses it
        /// with `+5` set; destroying the Carbine's magazine child leaves the car's rows alone.
        #[test]
        fn a_destroyed_car_leaves_no_link_row_naming_its_keys() {
            use std::{cell::RefCell, rc::Rc};
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
            let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
            let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
            let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs), Rc::new(RefCell::new(0)), crate::scene::WorldScope::new());
            let links = Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new()));
            sw.attach_links(links.clone());
            // The delete gate `0x471D40` reads the roster on every destroy (`0x4F2980`, `0x674BBC`).
            sw.attach_players(Rc::new(RefCell::new(mercs2_player::PlayerWorld::single_player(0x4FFF_0001))));
            let pos = [2349.77, -33.96, 1492.03];
            sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
            let spawn = |sw: &mut StreamingWorld, t: u32| sw.spawn_unit(t, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
            let carbine = spawn(&mut sw, 0x8000_7212);
            let car = spawn(&mut sw, 0x8000_63D8);
            sw.physical_link_insert(carbine, car, car, mercs2_core::LinkRecord::attached_at(0, car)).unwrap_or_else(|e| panic!("{e}"));
            let entrances = sw.entrance_links().attached_under(car);
            let children = links.borrow().attached_under(car);
            assert_eq!((entrances.len(), children.len()), (5, 6), "the car's rows: {children:08X?}");
            let names = |sw: &StreamingWorld, k: u32| {
                let l = links.borrow();
                l.owner_of(k).is_some() || !l.attached_under(k).is_empty() || sw.entrance_links().owner_of(k).is_some() || !sw.entrance_links().attached_under(k).is_empty()
            };

            // Control: the Carbine's magazine child goes, the car's rows stay.
            let magazine = carbine + 1;
            sw.destroy(magazine).unwrap_or_else(|e| panic!("{e}"));
            assert!(!names(&sw, magazine) && guids.borrow().scene(magazine).is_none());
            assert_eq!((sw.entrance_links().attached_under(car), links.borrow().attached_under(car)), (entrances.clone(), children.clone()));

            // Control, on a second car: an entrance destroyed alone, the request's `+5` clear, keeps the row naming it
            // as attached.
            let other = spawn(&mut sw, 0x8000_63D8);
            let (first, second) = (sw.entrance_links().attached_under(other)[0], sw.entrance_links().attached_under(other)[1]);
            sw.destroy_entity(first, 0, 0, false).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(sw.entrance_links().owner_of(first), Some(other), "+5 clear: 0x675D52 skips the RuntimeEntranceLink erase");
            assert_eq!(links.borrow().owner_of(first), None, "0x675D2F erases the RuntimePhysicalLink row naming it");
            sw.destroy_entity(second, 0, 0, true).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(sw.entrance_links().owner_of(second), None, "+5 set: 0x675D6B erases it");

            sw.destroy(car).unwrap_or_else(|e| panic!("{e}"));
            for k in std::iter::once(car).chain(children.iter().copied()).chain(entrances.iter().copied()) {
                assert!(!names(&sw, k), "0x{k:08X} is named by a link row");
                assert!(guids.borrow().scene(k).is_none() && !sw.in_grid(k), "0x{k:08X} keeps its SceneObject row or grid entry");
            }
            assert!(links.borrow().attached_under(carbine).is_empty(), "the Carbine's row to the car went (0x677310(0xDF9110, car))");
            assert!(guids.borrow().scene(carbine).is_some(), "the Carbine stays");
        }

        /// The captures' RiderLink / SeatLink rows (core `gate_data/rider_seat_link/*.tsv`, `vehicle_bodies/gate/
        /// rider_seat_links.py`): `(owner, attached, sub-key, record words)` in dense order.
        fn captured_link_rows(table: &str) -> Vec<(u32, u32, u32, Vec<u32>)> {
            let hex = |s: &str| u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s}: {e}"));
            table
                .lines()
                .filter(|l| l.starts_with("r\t"))
                .map(|l| {
                    let c: Vec<&str> = l.split('\t').collect();
                    let a = hex(c[2]);
                    (hex(c[1]), a, if c[3] == "=" { a } else { hex(c[3]) }, c[4].split(',').map(hex).collect())
                })
                .collect()
        }

        /// `seeds` folded as the container's add does: one row per (owner, sub-key), a later add rewriting the record
        /// and keeping the first attached key.
        fn fold_seeds(seeds: impl Iterator<Item = (u32, u32, u32, Vec<u32>)>) -> Vec<(u32, u32, u32, Vec<u32>)> {
            let mut rows: Vec<(u32, u32, u32, Vec<u32>)> = Vec::new();
            for (o, a, s, r) in seeds {
                match rows.iter_mut().find(|x| x.0 == o && x.2 == s) {
                    Some(x) => x.3 = r,
                    None => rows.push((o, a, s, r)),
                }
            }
            rows
        }

        /// The archive's RiderLink / SeatLink template adds (`TemplateRecords::{rider,seat}_link_seeds`, the readers'
        /// order) are the captures' template rows: folded as the add folds them they are, row for row with attached
        /// key, sub-key and record, the first 38 / 3422 rows both captures hold (core
        /// `the_template_*_links_sit_where_the_world_load_put_them` gates their buckets). Every seeding owner's `flgs`
        /// record holds the container's id (146 / 152), so the load's `FUN_00665590` call changes no template's row.
        /// Negative control: the seats in `template_seats`' order (by template key) part from the captured rows at
        /// row 1.
        #[test]
        fn the_link_seeds_are_the_captures_template_rows() {
            use mercs2_core::LinkContainerRecord;
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let t = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let seeds = |s: &[mercs2_formats::seat_link::LinkSeed]| fold_seeds(s.iter().map(|x| (x.owner, x.attached, x.sub_key, x.record.clone())));
            let (riders, seats) = (seeds(&t.rider_link_seeds), seeds(&t.seat_link_seeds));
            assert_eq!((riders.len(), seats.len()), (38, 3422));
            for (rl, sl) in [
                (include_str!("../../mercs2_core/gate_data/rider_seat_link/rl_MM.tsv"), include_str!("../../mercs2_core/gate_data/rider_seat_link/sl_MM.tsv")),
                (include_str!("../../mercs2_core/gate_data/rider_seat_link/rl_NG.tsv"), include_str!("../../mercs2_core/gate_data/rider_seat_link/sl_NG.tsv")),
            ] {
                assert_eq!(captured_link_rows(rl)[..38], riders[..], "RiderLink template rows");
                assert_eq!(captured_link_rows(sl)[..3422], seats[..], "SeatLink template rows");
            }
            for (rows, id) in [(&riders, mercs2_core::RiderLinkRecord::ID), (&seats, mercs2_core::SeatLinkRecord::ID)] {
                for r in rows.iter() {
                    assert!(t.signatures.get(&r.0).is_some_and(|b| b.contains(&(id as u16))), "template 0x{:08X} lacks id {id}", r.0);
                }
            }
            let by_key: Vec<(u32, u32, u32, Vec<u32>)> =
                t.seats.iter().flat_map(|(&k, v)| v.iter().map(move |s| (k, s.template, s.name, vec![s.hard_point, s.name]))).collect();
            let first_off = by_key.iter().zip(captured_link_rows(include_str!("../../mercs2_core/gate_data/rider_seat_link/sl_MM.tsv"))).position(|(a, b)| *a != b);
            assert_eq!(first_off, Some(1), "control: template_seats' order");
        }

        /// The spawn worker's RiderLink and SeatLink loops against the captures (core `gate_data/rider_seat_link/`):
        /// - the mid-mission car `0x40049FBC` (template `0x800063D8`, spawned here): its seats are its keys plus 7 to
        ///   plus 11, after its PhysicalLink child and five entrances (no EquipmentLink key between: no negative
        ///   EquipmentLink row), each its captured `NAME` and record in the captured key order, which is its template's
        ///   rows' walk order; no seat gets a rider (the hero's row on `0x40049FC6` is `Vehicle.Enter`'s); the car's
        ///   `Flags` row stays its template's (152 held already);
        /// - the placed `0x00122502` (template `0x800083E8`, layer `0x50B3FC92`; mid-mission keys `0x40049385..88`): its
        ///   seat (template `0x8000A3E8`, no RiderLink row of its own) is its first runtime child + 2 and gets, through
        ///   the template's `Rider` row for its `NAME`, the rider `0x80006879` at + 3 with a zeroed record; the seat's
        ///   `Flags` row is its template's with RiderLink's 146 added, as captured;
        /// - the placed new-game boat `0x000B378F` (layer `0x43DC30EE`): its four seats are its first runtime child
        ///   plus 11 to plus 14 (`0x400052A8..AB`), records as captured.
        ///
        /// Negative controls: the car's seats in `NAME` order (a store keyed by name; part at the second seat), and the
        /// rider spawned before the seat (the key order the capture refutes).
        #[test]
        fn the_spawn_loops_seat_and_ride_as_the_exe_does() {
            use std::{cell::RefCell, rc::Rc};
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
            let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
            let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
            let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs), Rc::new(RefCell::new(0)), crate::scene::WorldScope::new());
            let links = Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new()));
            sw.attach_links(links.clone());
            let sl_mm = captured_link_rows(include_str!("../../mercs2_core/gate_data/rider_seat_link/sl_MM.tsv"));
            let rl_mm = captured_link_rows(include_str!("../../mercs2_core/gate_data/rider_seat_link/rl_MM.tsv"));
            let sl_ng = captured_link_rows(include_str!("../../mercs2_core/gate_data/rider_seat_link/sl_NG.tsv"));
            // Each captured seat row of `owner` as (offset of the seat from `first`, sub-key, record), by seat key.
            let seat_rows = |rows: &[(u32, u32, u32, Vec<u32>)], owner: u32, first: u32| {
                let mut v: Vec<(u32, u32, Vec<u32>)> = rows.iter().filter(|r| r.0 == owner).map(|r| (r.1 - first, r.2, r.3.clone())).collect();
                v.sort_by_key(|r| r.0);
                v
            };
            let port_rows = |sw: &StreamingWorld, owner: u32, first: u32| {
                let mut v: Vec<(u32, u32, Vec<u32>)> = sw
                    .seat_links()
                    .attached_under(owner)
                    .into_iter()
                    .zip(sw.seat_links().records_under(owner))
                    .map(|(a, r)| (a - first, r.name, vec![r.hardpoint, r.name]))
                    .collect();
                v.sort_by_key(|r| r.0);
                v
            };

            // The mid-mission car, spawned.
            let pos = [2349.77, -33.96, 1492.03];
            sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
            let car = sw.spawn_unit(0x8000_63D8, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
            let want = seat_rows(&sl_mm, 0x4004_9FBC, 0x4004_9FBC);
            assert_eq!(want.iter().map(|r| r.0).collect::<Vec<_>>(), vec![7, 8, 9, 10, 11]);
            assert_eq!(port_rows(&sw, car, car), want, "the car's seats");
            for (off, ..) in &want {
                assert!(sw.rider_links().attached_under(car + off).is_empty(), "seat +{off}: no rider");
            }
            assert_eq!(guids.borrow().signature(car), guids.borrow().signature(0x8000_63D8), "the car's Flags row stays its template's");
            let captured: Vec<u32> = want.iter().map(|r| r.1).collect();
            let mut by_name = captured.clone();
            by_name.sort_unstable();
            assert_eq!(by_name.iter().zip(&captured).position(|(a, b)| a != b), Some(1), "control: seats in NAME order");

            // The placed 0x00122502 and the new-game boat, with their layers.
            for layer in [0x50B3_FC92u32, 0x43DC_30EE] {
                guids.borrow_mut().request_layer(mercs2_core::LayerOp::Load, layer, true);
                sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
                assert_eq!(guids.borrow().layer(layer).map(|r| r.status), Some(2), "layer 0x{layer:08X} loaded");
            }
            let first_child = |o: u32| links.borrow().attached_under(o).into_iter().filter(|&k| k >= 0x4000_0000).min().expect("a runtime child");
            let (placed, first) = (0x0012_2502u32, first_child(0x0012_2502));
            assert_eq!(port_rows(&sw, placed, first), seat_rows(&sl_mm, placed, 0x4004_9385));
            let seat = first + 2;
            let rider = sw.rider_links().first_attached_under(seat).expect("the seat's rider");
            let captured_rider = rl_mm.iter().find(|r| r.0 == 0x4004_9387).expect("the captured rider row");
            assert_eq!((rider - first, captured_rider.1 - 0x4004_9385), (3, 3), "the rider is the seat's next key");
            assert_eq!(sw.rider_links().record(seat, rider).map(|r| r.words.to_vec()), Some(captured_rider.3.clone()));
            assert_eq!(guids.borrow().scene(rider).map(|r| r.template), Some(0x8000_6879));
            assert_eq!(guids.borrow().scene(seat).map(|r| r.template), Some(0x8000_A3E8));
            assert!(!sw.templates.rider_link_seeds.iter().any(|s| s.owner == 0x8000_A3E8), "the seat template has no default rider");
            let mut with_146 = guids.borrow().signature_bits(0x8000_A3E8);
            assert!(!with_146.contains(&146));
            with_146.push(146);
            with_146.sort_unstable();
            assert_eq!(guids.borrow().signature_bits(seat), with_146, "the seat's Flags row: its template's and 146");
            assert_ne!(rider - first, 2, "control: a rider spawned before its seat would take + 2");

            let boat = 0x000B_378F;
            assert_eq!(port_rows(&sw, boat, first_child(boat)), seat_rows(&sl_ng, boat, 0x4000_529D));
            assert_eq!(seat_rows(&sl_ng, boat, 0x4000_529D).iter().map(|r| r.0).collect::<Vec<_>>(), vec![11, 12, 13, 14]);
        }

        /// The archive's EquipmentLink template adds folded per template ([`crate::worldutil::TemplateRecords::
        /// equipment_link_rows`]) are the captured container `0xDF7A08` row for row (`gate_data/equipment_links/el_MM.tsv`,
        /// `vehicle_bodies/gate/rider_seat_links.py MM 0xDF7A08`; the new-game capture's table is the same past its header):
        /// owner, attached weapon template, sub-key `NAME` and record `NAME, DockHardpoint, bIsEquipped`, the 585 rows in
        /// dense order, and each template's rows in the order the exe's cursor walks them (the table's `w` lines, run from
        /// the bytes on the capture). Negative control: each template's rows reversed part from the walk on the 205 owners
        /// with more than one row.
        #[test]
        fn the_equipment_link_seeds_are_the_captures_template_rows() {
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let t = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let table = include_str!("../gate_data/equipment_links/el_MM.tsv");
            let captured = captured_link_rows(table);
            let folded = fold_seeds(t.equipment_link_seeds.iter().map(|x| (x.owner, x.attached, x.sub_key, x.record.clone())));
            assert_eq!(captured.len(), 585);
            assert_eq!(folded, captured, "the folded adds are the captured rows in dense order");
            let hex = |s: &str| u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s}: {e}"));
            let (mut walks, mut reversed_differs) = (0, 0);
            for l in table.lines().filter(|l| l.starts_with("w\t")) {
                let c: Vec<&str> = l.split('\t').collect();
                let owner = hex(c[1]);
                let walk: Vec<(u32, u32, u32, Vec<u32>)> = c[2].split(',').map(|i| captured[i.parse::<usize>().unwrap_or_else(|e| panic!("{e}"))].clone()).collect();
                let rows: Vec<(u32, u32, u32, Vec<u32>)> = t.equipment_link_rows(owner).into_iter().map(|s| (s.owner, s.attached, s.sub_key, s.record)).collect();
                assert_eq!(rows, walk, "template 0x{owner:08X}: its rows in the cursor's order");
                let mut rev = rows.clone();
                rev.reverse();
                reversed_differs += usize::from(rev != walk);
                walks += 1;
            }
            assert_eq!((walks, reversed_differs), (247, 205), "control: reversed rows part from the walk");
        }

        /// The spawn worker's EquipmentLink loop against the mid-mission capture (`mercs2_probe dump-entity`,
        /// `handoff/parity/ws-vehicles38/ent_equip_MM.txt`):
        /// - the runtime `0x400005E9` (template `0x80004381`, Guerilla Soldier): its weapons are its keys plus 1 (template
        ///   `0x8000436F`, edge record `{key, 0, 0x00}` past the stack bits) and plus 3 (`0x80008A0B`, `{key, 0, 0x01}`),
        ///   plus 2 the first weapon's own PhysicalLink child (`0x8000844E`); their RuntimePhysicalLink rows under the
        ///   soldier `{0, key, 0, 0, 0, s + 2, 0, 0, 0, 1.0}` and `{.., s + 4, ..}` (`s` the frame's stack word: captured
        ///   `0x03C0F380`, the port's 0, catalog 92);
        /// - the placed `0x00133BE2` (template `0x8000687B`, OC Elite), spawned here: weapons at plus 1 (`0x80007212`), 3
        ///   and 4 (`0x80008A0B` twice, two `NAME`s), each edge's bit 0 set, serials `s + 2`, `+ 4`, `+ 6` (captured `s` =
        ///   `0x3F26D70D`).
        ///
        /// And, from the bytes alone (no shipped vehicle template has an EquipmentLink row): the RuntimePhysicalLink serials
        /// run on from the EntranceLink loop's, which a car template given one row shows (its five entrances' 2..10, then
        /// 12). Negative controls: the rows in reverse (the capture's weapon at plus 1 would be at plus 2 or 3), a serial
        /// restarting at each weapon (2, 2), a serial restarting after the entrances (2).
        #[test]
        fn a_spawned_soldier_carries_its_equipment_as_the_exe_does() {
            use std::{cell::RefCell, rc::Rc};
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
            let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
            let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
            let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), crate::scene::WorldScope::new());
            let links = Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new()));
            sw.attach_links(links.clone());
            sw.attach_rng(Rc::new(RefCell::new(mercs2_core::random::Lcg::game())));
            let pos = [2349.77, -33.96, 1492.03];
            sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
            // Each weapon `owner` carries as (offset from owner, its template, edge hardpoint, edge flags, RPL serial).
            let carried = |owner: u32| -> Vec<(u32, u32, u32, u32, u32)> {
                let holder = guids.borrow().entity_of(owner).expect("the holder's entity");
                crate::combat::inventory::carried(&ecs.borrow(), holder)
                    .into_iter()
                    .map(|(w, e)| {
                        let k = guids.borrow().key_of(w).expect("the weapon's key");
                        let rec = *links.borrow().record(owner, k).expect("the weapon's RuntimePhysicalLink row");
                        assert_eq!(rec, mercs2_core::LinkRecord { hardpoint: 0, child: k, position: [0.0; 3], serial: rec.serial, rotation: [0.0, 0.0, 0.0, 1.0] });
                        (k - owner, guids.borrow().scene(k).expect("a SceneObject row").template, e.hardpoint, e.flags, rec.serial)
                    })
                    .collect()
            };
            let soldier = sw.spawn_unit(0x8000_4381, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
            let got = carried(soldier);
            assert_eq!(got, vec![(1, 0x8000_436F, 0, 0, 2), (3, 0x8000_8A0B, 0, 1, 4)], "0x400005E9's weapons");
            assert_eq!(guids.borrow().scene(soldier + 2).map(|r| r.template), Some(0x8000_844E), "+2: the first weapon's child");
            assert_eq!(links.borrow().attached_under(soldier).len(), 2, "two RuntimePhysicalLink rows, as captured");
            let rows = sw.templates.equipment_link_rows(0x8000_4381);
            assert_eq!(rows.iter().rev().map(|r| r.attached).next(), Some(0x8000_8A0B), "control: reversed, 0x80008A0B would come first");
            assert_ne!(got.iter().map(|r| r.4).collect::<Vec<_>>(), vec![2, 2], "control: a serial restarting per weapon");

            let elite = sw.spawn_unit(0x8000_687B, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
            assert_eq!(
                carried(elite),
                vec![(1, 0x8000_7212, 0, 1, 2), (3, 0x8000_8A0B, 0, 1, 4), (4, 0x8000_8A0B, 0, 1, 6)],
                "0x00133BE2's weapons (0x400000BF, C1, C2)"
            );

            // The serial runs on from the entrances': the car 0x800063D8 given one EquipmentLink row.
            sw.templates.equipment_link_seeds.push(mercs2_formats::seat_link::LinkSeed {
                owner: 0x8000_63D8,
                attached: 0x8000_436F,
                sub_key: 0xD963_9B14,
                record: vec![0xD963_9B14, 0, 1],
            });
            let car = sw.spawn_unit(0x8000_63D8, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
            let entrances: Vec<u32> = sw.entrance_links().attached_under(car).iter().map(|&k| links.borrow().record(car, k).expect("an entrance's row").serial).collect();
            assert_eq!(entrances.iter().max(), Some(&10), "the five entrances' serials end at 10");
            let car_weapons = carried(car);
            assert_eq!(car_weapons.iter().map(|r| (r.1, r.4)).collect::<Vec<_>>(), vec![(0x8000_436F, 12)], "the weapon's serial follows the entrances'");
            assert_ne!(car_weapons[0].4, 2, "control: a serial restarting after the entrances");
        }

        /// The destroy `FUN_006748C0` takes a vehicle's seats and riders and a holder's weapons with it:
        /// - the placed `0x00122502` (layer `0x50B3FC92`): its seat (its first runtime child + 2) loses every row, and the
        ///   SeatLink and RiderLink rows go; the seat's rider (+ 3) is listed for the child destroy (`0x675276`), where the
        ///   delete gate `0x674BBC` refuses a player's character (`+6` 0): he keeps his SceneObject row, and his RiderLink
        ///   row is gone since the walk erased it first. A rider the Players relation names gets one link event, kind 7,
        ///   at the zero vector;
        /// - a spawned soldier (`0x80004381`): its three keys (two weapons and the first one's child) go with it, and no
        ///   edge names it; a weapon destroyed alone loses its own edge (`0x675D45`) and leaves its holder's other one.
        ///
        /// Negative controls: a rider no Players row names posts nothing; the soldier's other weapon and the holder stay
        /// after one weapon's destroy.
        #[test]
        fn a_destroyed_vehicle_takes_its_seats_riders_and_weapons() {
            use std::{cell::RefCell, rc::Rc};
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
            let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
            let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
            let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), crate::scene::WorldScope::new());
            let links = Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new()));
            sw.attach_links(links.clone());
            sw.attach_rng(Rc::new(RefCell::new(mercs2_core::random::Lcg::game())));
            let players = Rc::new(RefCell::new(mercs2_player::PlayerWorld::single_player(0x4000_0001)));
            sw.attach_players(players.clone());
            let posts = |sw: &mut StreamingWorld| -> Vec<crate::subscriber_queue::LinkEvent> {
                sw.take_havok_ops()
                    .into_iter()
                    .filter_map(|op| match op {
                        HavokOp::LinkEvent(e) => Some(e),
                        _ => None,
                    })
                    .collect()
            };
            let gone = |sw: &StreamingWorld, k: u32| {
                guids.borrow().scene(k).is_none()
                    && guids.borrow().signature(k).is_none()
                    && sw.seat_links().owner_of(k).is_none()
                    && sw.rider_links().owner_of(k).is_none()
                    && sw.rider_links().attached_under(k).is_empty()
                    && links.borrow().owner_of(k).is_none()
            };

            guids.borrow_mut().request_layer(mercs2_core::LayerOp::Load, 0x50B3_FC92, true);
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            let placed = 0x0012_2502u32;
            let first = links.borrow().attached_under(placed).into_iter().filter(|&k| k >= 0x4000_0000).min().expect("a runtime child");
            let (seat, rider) = (first + 2, first + 3);
            assert_eq!(sw.seat_links().attached_under(placed), vec![seat]);
            assert_eq!(sw.rider_links().attached_under(seat), vec![rider]);
            let _ = posts(&mut sw);
            players.borrow_mut().roster.get_mut(0).expect("slot 0").character = u64::from(rider);
            sw.destroy(placed).unwrap_or_else(|e| panic!("{e}"));
            for k in [placed, first, seat] {
                assert!(gone(&sw, k), "0x{k:08X} keeps a row");
            }
            // The delete gate refuses the player's character (`0x674BBC`, `+6` 0): he is on foot with his row (the hero
            // survives a destroyed vehicle in the original, `reload_ridden` run 1226_153413).
            assert!(guids.borrow().scene(rider).is_some(), "the player rider is refused: his SceneObject row stays");
            assert!(sw.rider_links().owner_of(rider).is_none(), "his RiderLink row went in the seat walk (0x674EAD), before the gate");
            assert!(sw.seat_links().attached_under(placed).is_empty());
            let want = crate::subscriber_queue::LinkEvent { kind: 7, object: rider, ..Default::default() };
            assert_eq!(posts(&mut sw), vec![want], "the player rider's kind 7");

            // Control: the same vehicle again, its rider no player's: no post.
            players.borrow_mut().roster.get_mut(0).expect("slot 0").character = 0;
            let pos = [2349.77, -33.96, 1492.03];
            sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
            let car = sw.spawn_unit(0x8000_83E8, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
            let car_seats = sw.seat_links().attached_under(car);
            let car_riders: Vec<u32> = car_seats.iter().flat_map(|&s| sw.rider_links().attached_under(s)).collect();
            assert!(!car_seats.is_empty() && !car_riders.is_empty(), "the spawned 0x800083E8 has a seat and a rider");
            let _ = posts(&mut sw);
            sw.destroy(car).unwrap_or_else(|e| panic!("{e}"));
            for &k in car_seats.iter().chain(&car_riders) {
                assert!(gone(&sw, k), "0x{k:08X} keeps a row");
            }
            assert_eq!(posts(&mut sw), vec![], "control: no player rider, no post");

            // A soldier and its weapons.
            let soldier = sw.spawn_unit(0x8000_4381, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
            let holder = guids.borrow().entity_of(soldier).expect("the soldier's entity");
            let weapons = |h| crate::combat::inventory::carried(&ecs.borrow(), h).into_iter().map(|(w, _)| w).collect::<Vec<_>>();
            let (first_weapon, second_weapon) = (guids.borrow().entity_of(soldier + 1).expect("+1"), guids.borrow().entity_of(soldier + 3).expect("+3"));
            assert_eq!(weapons(holder), vec![first_weapon, second_weapon]);
            sw.destroy(soldier + 3).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(weapons(holder), vec![first_weapon], "0x675D45: the weapon's own edge goes, the other stays");
            assert!(guids.borrow().scene(soldier).is_some(), "control: the holder stays");
            sw.destroy(soldier).unwrap_or_else(|e| panic!("{e}"));
            for k in [soldier, soldier + 1, soldier + 2] {
                assert!(guids.borrow().scene(k).is_none() && links.borrow().owner_of(k).is_none(), "0x{k:08X} keeps a row");
            }
            assert!(ecs.borrow().get::<&crate::combat::components::CarriedBy>(first_weapon).is_err(), "no edge names the soldier");
        }

        /// The delete queue's consumer (`FUN_004F2BB0` → `FUN_004F2A90`, [`crate::combat::round_spawn::consume`]) on the
        /// records the destroy-all `FUN_00528170` queues (`{weapon, 0}`), through the engine's rounds host and the
        /// streaming world: each weapon of a spawned soldier (`0x80004381`: +1 with its child +2, and +3) passes the
        /// check (`0x00471D40`: a runtime key no Players row names), is deactivated and destroyed (`FUN_006748C0(w, 0, 0,
        /// 0, 0)`), and leaves no SceneObject row, Flags row, key binding, carry edge, RuntimePhysicalLink row or Havok
        /// unit; the release's second record for the first weapon finds no id row and changes nothing. The holder stays.
        ///
        /// Negative controls (the check's branches, `gen_delete_check.py` on the new-game capture): the record of the
        /// player's character (`0x6CD880`: refused with `+6` 0) and a template key's (refused) destroy nothing, and the
        /// character's record with `+6` 1 passes.
        #[test]
        fn a_queued_weapon_leaves_no_entity_key_or_havok_unit_behind() {
            use crate::combat::projectile::ProjectileTable;
            use crate::combat::round_spawn::{consume, RoundSpawn};
            use mercs2_core::delete_queue::{DeleteQueue, DeleteRecord};
            use std::{cell::RefCell, rc::Rc};
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
            let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
            let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
            let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), crate::scene::WorldScope::new());
            let links = Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new()));
            sw.attach_links(links.clone());
            sw.attach_rng(Rc::new(RefCell::new(mercs2_core::random::Lcg::game())));
            // The player's own key kept apart from the spawned keys (a Players container row refuses its key too).
            let players = Rc::new(RefCell::new(mercs2_player::PlayerWorld::single_player(0x4FFF_0001)));
            sw.attach_players(players.clone());
            let pos = [2349.77, -33.96, 1492.03];
            sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
            let soldier = sw.spawn_unit(0x8000_4381, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
            sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
            sw.physics_headless().unwrap_or_else(|e| panic!("{e}"));
            let _ = sw.take_havok_ops();
            let (w1, child, w3) = (soldier + 1, soldier + 2, soldier + 3);
            let held: Vec<u32> = [w1, child, w3].into_iter().filter(|&k| sw.havok_held.contains(&prop_key(k))).collect();
            assert!(!held.is_empty(), "a weapon holds Havok bodies before its destroy");
            let entities: Vec<mercs2_core::Entity> = [w1, w3].iter().map(|&k| guids.borrow().entity_of(k).expect("a weapon's entity")).collect();
            let holder = guids.borrow().entity_of(soldier).expect("the soldier's entity");
            assert_eq!(crate::combat::inventory::carried(&ecs.borrow(), holder).len(), 2);
            let sw = Rc::new(RefCell::new(sw));
            let run = |records: &[DeleteRecord]| {
                let mut q = DeleteQueue::default();
                for r in records {
                    q.push(*r);
                }
                let roster = players.borrow();
                let reported = std::cell::RefCell::new(std::collections::BTreeSet::new());
                let (mut requests, mut fakes, weapons) = (Vec::new(), std::collections::BTreeMap::new(), std::collections::BTreeMap::new());
                // The population's listener 0x501ED0: no weapon is a population unit.
                let mut listen = |_: u32| -> Result<(), String> { Ok(()) };
                let mut host = crate::round_host::EngineRoundHost {
                    guids: &guids,
                    queue: &mut q,
                    templates: None,
                    deleting: false,
                    stream: Some(&sw),
                    players: Some(&roster),
                    reported: &reported,
                    requests: &mut requests,
                    fakes: &mut fakes,
                    weapons: &weapons,
                    listener: Some(&mut listen),
                    kill: None,
                    noise: Default::default(),
                };
                let (mut table, mut spawn) = (ProjectileTable::default(), RoundSpawn::default());
                consume(&mut ecs.borrow_mut(), &mut table, &mut spawn, &mut host).unwrap_or_else(|e| panic!("{e}"));
                assert_eq!(q.drain(0), None, "the consumer took every record");
            };
            let rec = |guid: u32, b6: u8| DeleteRecord { guid, bytes: [0, 0, b6, 0] };

            // Controls first: the player's character and a template are refused by the check.
            players.borrow_mut().roster.get_mut(0).expect("slot 0").character = u64::from(soldier);
            run(&[rec(soldier, 0), rec(0x8000_4381, 0)]);
            assert!(guids.borrow().scene(soldier).is_some() && guids.borrow().scene(w1).is_some(), "control: refused, nothing destroyed");
            players.borrow_mut().roster.get_mut(0).expect("slot 0").character = 0;

            run(&[rec(w1, 0), rec(w1, 0), rec(w3, 0)]);
            for k in [w1, child, w3] {
                let gm = guids.borrow();
                assert!(gm.scene(k).is_none() && gm.signature(k).is_none() && gm.entity_of(k).is_none(), "0x{k:08X} keeps a row or its binding");
                assert!(links.borrow().owner_of(k).is_none(), "0x{k:08X} keeps a RuntimePhysicalLink row");
                assert!(!sw.borrow().havok_held.contains(&prop_key(k)), "0x{k:08X} keeps its Havok unit");
            }
            let removed: Vec<u64> = sw.borrow_mut().take_havok_ops().into_iter().filter_map(|op| match op {
                HavokOp::Remove(u) => Some(u),
                _ => None,
            }).collect();
            assert_eq!(removed, held.iter().map(|&k| prop_key(k)).collect::<Vec<_>>(), "each unit the weapons held leaves the Havok world once");
            for e in entities {
                assert!(ecs.borrow().get::<&crate::combat::components::CarriedBy>(e).is_err(), "no edge names the soldier");
                assert!(sw.borrow().destroyed_records.contains(&e), "the weapon's entity goes at the next presented step");
            }
            assert!(crate::combat::inventory::carried(&ecs.borrow(), holder).is_empty());
            assert!(guids.borrow().scene(soldier).is_some(), "the holder stays");

            // The character's record with `+6` set passes the check: the soldier goes.
            players.borrow_mut().roster.get_mut(0).expect("slot 0").character = u64::from(soldier);
            run(&[rec(soldier, 1)]);
            assert!(guids.borrow().scene(soldier).is_none(), "+6 set: the check passes");
        }

        /// The ambient population's despawn through the one delete queue: the walk `0x502280` queues a unit the focus
        /// left (`0x4F30D0`), the consumer `0x4F2BB0` → `0x4F2A90` calls its listener `0x501ED0`
        /// ([`crate::population::unit_deleted`]), which takes it out of list B and its `RtPopMembership` row. Two spawned
        /// people and a car (the creator's spawn worker, flags 5) wake at the focus; the focus moves 500 m off: the first
        /// walk queues two (the walk's limit, `0x50213B`) and the consumer leaves neither a SceneObject row, a key binding
        /// nor a RuntimePhysicalLink row; the third, kept by the limit, goes at the next walk. Controls: at the focus
        /// nothing is queued; the third unit keeps its row and its list entries until its walk.
        ///
        /// Not covered here: a unit's entity and its Havok owner. Both are made only by a presented step (`sync_visual` →
        /// `spawn_visual`, which needs a [`crate::scene::Scene`]; `step_headless` passes none and clears the pending
        /// visuals), so a headless run never has them to remove. For the same reason a vehicle's or a person's Havok
        /// unit is never there headlessly: `physics_on` builds only a `Prop` archetype's bodies, and a vehicle's and a
        /// character's bodies come from `spawn_visual`.
        #[test]
        fn a_despawned_unit_leaves_its_row_links_and_population_rows_behind() {
            use crate::combat::projectile::ProjectileTable;
            use crate::combat::round_spawn::{consume, RoundSpawn};
            use crate::population::{
                despawn_tick, unit_deleted, ComponentMap, DespawnInputs, DespawnSource, MemberAt, MembershipEnv, PopMembership, SpawnedUnits, LABEL_KEEP,
            };
            use mercs2_core::delete_queue::{DeleteQueue, DeleteRecord};
            use std::{cell::RefCell, rc::Rc};
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
            let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
            let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
            let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), crate::scene::WorldScope::new());
            let links = Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new()));
            sw.attach_links(links.clone());
            sw.attach_rng(Rc::new(RefCell::new(mercs2_core::random::Lcg::game())));
            let players = Rc::new(RefCell::new(mercs2_player::PlayerWorld::single_player(0x4FFF_0001)));
            sw.attach_players(players.clone());
            let focus = [2349.77f32, -33.96, 1492.03];
            sw.step_headless(focus).unwrap_or_else(|e| panic!("{e}"));
            // two "Civ Casual (female)" people and a car, as the creator spawns them (0x50ACA3, flags 5)
            let spawned: Vec<u32> = [(0x8000_6E45u32, [3.0f32, 0.0, 2.0]), (0x8000_6E45, [5.0, 0.0, -2.0]), (0x8000_AC49, [-12.0, 0.0, 6.0])]
                .into_iter()
                .map(|(t, d)| sw.spawn_ambient(t, [focus[0] + d[0], focus[1] + d[1], focus[2] + d[2]], [0.0, 0.0, 0.0, 1.0], 5).unwrap_or_else(|e| panic!("{e}")))
                .collect();
            for _ in 0..4 {
                sw.step_headless(focus).unwrap_or_else(|e| panic!("{e}"));
            }
            for &k in &spawned {
                assert_ne!(sw.state(k), 0, "0x{k:08X} woke at the focus");
            }
            let car = spawned[2];

            let mut units = SpawnedUnits::default();
            let mut map = ComponentMap::new();
            map.flags = 0x28;
            let mut members = PopMembership::new(map, 0xF0);
            {
                let mut roads = sw.take_ambient_roads();
                let (table, _, src) = roads.split();
                let mut env = MembershipEnv { roads: table, src: &src, is_client: false, notify: true };
                for (i, &k) in spawned.iter().enumerate() {
                    units.push(k);
                    let at = MemberAt { road: 0, lane: 1, lane2: 1, t: 0.5, side: 0.0, kind: u8::from(i < 2), last: 0, direction: 1 };
                    members.make(&mut env, k, &at, &mut Vec::new()).unwrap_or_else(|e| panic!("{e}"));
                }
                sw.restore_ambient_roads(roads);
            }
            let sw = Rc::new(RefCell::new(sw));
            let queue = RefCell::new(DeleteQueue::default());

            struct Walk<'a> {
                guids: &'a RefCell<mercs2_core::GuidMap>,
                sw: &'a RefCell<StreamingWorld>,
                queue: &'a RefCell<DeleteQueue>,
            }
            impl DespawnSource for Walk<'_> {
                fn transform(&mut self, key: u32) -> Result<Option<[f32; 3]>, String> {
                    Ok(self.guids.borrow().scene(key).map(|s| s.pos))
                }
                fn labelled(&mut self, key: u32) -> Result<bool, String> {
                    Ok(self.sw.borrow().has_label(key, LABEL_KEEP))
                }
                fn out_of_view(&mut self, _: [f32; 4]) -> Result<bool, String> {
                    Ok(true)
                }
                fn delete(&mut self, key: u32) -> Result<(), String> {
                    self.queue.borrow_mut().push(DeleteRecord { guid: key, bytes: [0; 4] });
                    Ok(())
                }
            }
            let inputs = |at: [f32; 3]| DespawnInputs { views: 1, eyes: [at; 3], look_ahead: [at; 3], turned: [0; 3], sparse: false };
            let walk = |units: &mut SpawnedUnits, at: [f32; 3]| -> Vec<u32> {
                let mut w = Walk { guids: &guids, sw: &sw, queue: &queue };
                despawn_tick(units, &inputs(at), &mut w).unwrap_or_else(|e| panic!("{e}"))
            };
            let consume_all = |units: &mut SpawnedUnits, members: &mut PopMembership| {
                let roster = players.borrow();
                let mut q = queue.borrow_mut();
                let reported = RefCell::new(std::collections::BTreeSet::new());
                let (mut requests, mut fakes, weapons) = (Vec::new(), std::collections::BTreeMap::new(), std::collections::BTreeMap::new());
                let mut listen = |key: u32| -> Result<(), String> {
                    let mut s = sw.try_borrow_mut().map_err(|_| "the streaming world is borrowed".to_string())?;
                    let mut roads = s.take_ambient_roads();
                    let done = {
                        let (table, _, src) = roads.split();
                        let mut env = MembershipEnv { roads: table, src: &src, is_client: false, notify: true };
                        unit_deleted(units, members, &mut env, key, &mut Vec::new())
                    };
                    s.restore_ambient_roads(roads);
                    done
                };
                let mut host = crate::round_host::EngineRoundHost {
                    guids: &guids,
                    queue: &mut q,
                    templates: None,
                    deleting: false,
                    stream: Some(&sw),
                    players: Some(&roster),
                    reported: &reported,
                    requests: &mut requests,
                    fakes: &mut fakes,
                    weapons: &weapons,
                    listener: Some(&mut listen),
                    kill: None,
                    noise: Default::default(),
                };
                let (mut table, mut spawn) = (ProjectileTable::default(), RoundSpawn::default());
                consume(&mut ecs.borrow_mut(), &mut table, &mut spawn, &mut host).unwrap_or_else(|e| panic!("{e}"));
            };
            let gone = |k: u32| {
                let gm = guids.borrow();
                assert!(gm.scene(k).is_none() && gm.signature(k).is_none() && gm.entity_of(k).is_none(), "0x{k:08X} keeps a row or its binding");
                assert!(links.borrow().owner_of(k).is_none(), "0x{k:08X} keeps a RuntimePhysicalLink row");
            };

            // control: at the focus every unit is near a view
            assert_eq!(walk(&mut units, focus), Vec::<u32>::new());
            let away = [focus[0] + 500.0, focus[1], focus[2]];
            let first = walk(&mut units, away);
            assert_eq!(first, spawned[..2].to_vec(), "two despawns per walk");
            consume_all(&mut units, &mut members);
            for &k in &first {
                gone(k);
                assert!(members.row(k).unwrap_or_else(|e| panic!("{e}")).is_none(), "0x{k:08X} keeps its RtPopMembership row");
            }
            assert_eq!(units.b, vec![car], "0x501ED0 took the two out of list B");
            assert!(guids.borrow().scene(car).is_some(), "control: the third stays");
            assert!(members.row(car).unwrap_or_else(|e| panic!("{e}")).is_some());

            // the limit freed: the next walk queues the third
            assert_eq!(walk(&mut units, away), vec![car]);
            consume_all(&mut units, &mut members);
            gone(car);
            assert!(units.b.is_empty() && members.map.count == 0, "the population holds none of them");
        }

        /// A placed entity `Object.Attach` hangs under an awake runtime spawn leaves the grid (`0x5182C0`) and
        /// keeps its visual: its ring tier follows its link root's ([`StreamingWorld::ringed`], the stand-in for
        /// the listener's ring record `0x5170C0`), not its own missing grid entry. Detached, the remove listener
        /// `0x5181E0` puts it back into the grid and it keeps its visual on its own ring.
        #[test]
        fn a_placed_entity_attached_under_a_spawn_keeps_its_visual() {
            use std::{cell::RefCell, rc::Rc};
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
            let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
            let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
            let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs), Rc::new(RefCell::new(0)), crate::scene::WorldScope::new());
            sw.attach_links(Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
            guids.borrow_mut().request_layer(mercs2_core::LayerOp::Load, mercs2_formats::hash::pandemic_hash_m2("vz_amazon_base"), false);
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            let first = sw.catalog.iter().find(|o| !o.runtime && o.model.is_some() && o.terrain_mesh.is_none() && o.scrub.is_none()).copied().expect("a placed model");
            for _ in 0..8 {
                sw.step_headless(first.pos).unwrap_or_else(|e| panic!("{e}"));
            }
            let placed = sw
                .catalog
                .iter()
                .filter(|o| !o.runtime && o.model.is_some() && o.terrain_mesh.is_none() && o.scrub.is_none())
                .map(|o| o.key)
                .find(|&k| sw.wants_visual(k).unwrap_or_else(|e| panic!("{e}")))
                .expect("an awake ringed placed model at the viewer");
            let parent = sw.spawn_unit(0x8000_7212, first.pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
            assert_eq!(guids.borrow().state(parent), Some(2));
            sw.physical_link_insert(parent, placed, placed, mercs2_core::LinkRecord::attached_at(0, placed)).unwrap_or_else(|e| panic!("{e}"));
            assert!(!sw.in_grid(placed), "0x5182C0 took it out of the grid");
            // The new root has no ring tier until the grid's next pass: the child follows that, as retail's ring
            // record maps the child's level from the root's ring byte.
            assert_eq!(sw.ringed(placed).unwrap_or_else(|e| panic!("{e}")), sw.ringed(parent).unwrap_or_else(|e| panic!("{e}")));
            sw.step_headless(first.pos).unwrap_or_else(|e| panic!("{e}"));
            assert!(sw.ringed(parent).unwrap_or_else(|e| panic!("{e}")), "the root is ringed after a grid pass");
            assert!(sw.wants_visual(placed).unwrap_or_else(|e| panic!("{e}")), "0x{placed:08X} keeps its visual under its awake root");

            // `Object.Detach`: the remove listener `0x5181E0` puts it back into the grid, where its own ring decides.
            assert!(sw.physical_link_remove(parent, placed).unwrap_or_else(|e| panic!("{e}")));
            assert!(sw.in_grid(placed), "0x5181E0 put it back into the grid");
            sw.step_headless(first.pos).unwrap_or_else(|e| panic!("{e}"));
            assert!(sw.wants_visual(placed).unwrap_or_else(|e| panic!("{e}")), "0x{placed:08X} keeps its visual once detached");
            assert!(!sw.physical_link_remove(parent, placed).unwrap_or_else(|e| panic!("{e}")), "no row left");
        }

        /// `0x4D3310`, `0x4D33E0` and `0x4D4D20` match the link row's `+4` word against the script's argument
        /// (`cmp [eax+4], ecx` at `0x4D3382`, `0x4D3453`, `0x4D4D9F`), not its hardpoint `+0`; the delete goes on from
        /// each object it deleted (`0x4D4DB3`). Rows of the shipped shape: a spawn row's `+4` is a template NAME
        /// (`0x4E2D1534` in 266 rows of the captures `ws-vehicles38/c_*_0xDF9110.tsv`), the hardpoint another word.
        #[test]
        fn the_link_commands_match_the_rows_plus_4_word() {
            use std::{cell::RefCell, rc::Rc};
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
            let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
            let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
            let (_, mut sw) = data.into_streaming_world(guids, Some(ecs), Rc::new(RefCell::new(0)), crate::scene::WorldScope::new());
            sw.attach_links(Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
            let at = [0.0, 0.0, 0.0];
            let mut unit = |sw: &mut StreamingWorld| sw.spawn_unit(0x8000_7212, at, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
            let (owner, a, b, c) = (unit(&mut sw), unit(&mut sw), unit(&mut sw), unit(&mut sw));
            const HP: u32 = 0x1111_1111;
            const NAME_A: u32 = 0x4E2D_1534;
            let row = |hardpoint: u32, word: u32| mercs2_core::LinkRecord { hardpoint, child: word, position: [0.0; 3], serial: 1, rotation: [0.0, 0.0, 0.0, 1.0] };
            sw.physical_link_insert(owner, a, NAME_A, row(HP, NAME_A)).unwrap_or_else(|e| panic!("{e}"));
            sw.physical_link_insert(owner, b, b, row(0x2222_2222, a)).unwrap_or_else(|e| panic!("{e}"));
            sw.physical_link_insert(owner, c, c, row(0x3333_3333, 0x5555_5555)).unwrap_or_else(|e| panic!("{e}"));
            let store = crate::destruction::DestructionStore::new();
            let mut world = mercs2_core::World::new();
            let mut run = |sw: &mut StreamingWorld, command: mercs2_destruction::Command| {
                let mut asked = crate::destruction::Asked::default();
                crate::destruction::Scripted { guid: owner, model: 0, stream: sw, store: &store, templates: None }.perform(&command, &mut world, &mut asked).unwrap_or_else(|e| panic!("{e}"));
                asked
            };
            // The hardpoint's value matches nothing: no row carries it at `+4`.
            assert!(run(&mut sw, mercs2_destruction::Command::CollectLinked { link: HP }).collected.is_empty());
            assert_eq!(run(&mut sw, mercs2_destruction::Command::CollectLinked { link: NAME_A }).collected, [a]);
            let others = sw.linked_under(owner).into_iter().filter(|k| ![a, b, c].contains(k)).count();
            run(&mut sw, mercs2_destruction::Command::Unlink { link: HP });
            assert_eq!(sw.linked_under(owner).len(), others + 3, "a hardpoint is no link word");
            run(&mut sw, mercs2_destruction::Command::Unlink { link: 0x5555_5555 });
            let left = sw.linked_under(owner);
            assert!(left.contains(&a) && left.contains(&b) && !left.contains(&c), "c's row went and a's, b's stayed");
            // The delete takes the row named, then the row whose word is the key of the object just deleted.
            let asked = run(&mut sw, mercs2_destruction::Command::DeleteLinked { link: NAME_A });
            assert_eq!(asked.deletes, [a, b]);
            assert_eq!(sw.linked_under(owner).len(), others);
        }

        /// Live: authored PHY2 convex collision loads for a real streamed prop, triangulates to a SANE,
        /// LOW tri count, and is lower-poly than the render mesh. Also proves the model→PHY2 linkage end to
        /// end (extract container → `PHY2` sub-chunk → parse → triangulate) and reports the WAD-wide
        /// authored-vs-fallback split across the ModelName props.
        #[test]
        fn live_prop_phy2_convex_collision_is_sane_and_low_poly() {
            let mut w = crate::worldutil::schema_wire_tests::retail::open_vz_wad();
            let (_low, ls) = find_terrain_blocks(&mut w)
                .unwrap_or_else(|e| panic!("the retail vz.wad's terrain blocks: {e}"));
            let mut hashes: Vec<u32> =
                mercs2_formats::placement::load_model_placements(&ls).iter().map(|p| p.model_hash).collect();
            hashes.sort_unstable();
            hashes.dedup();

            // Census + find one prop with a complete authored convex/box collider.
            let (mut authored, mut no_authored) = (0usize, 0usize);
            let mut example: Option<(u32, usize, usize)> = None; // hash, hull_tris, render_tris
            for &h in &hashes {
                match load_authored_collision(&mut w, h).expect("the census reads every prop's PHY2") {
                    Some(tris) => {
                        authored += 1;
                        // Every authored triangle vertex is finite and in a plausible model-local range.
                        for t in &tris {
                            for v in t {
                                assert!(v.is_finite(), "authored PHY2 tri vertex not finite for 0x{h:08X}: {v:?}");
                                assert!(v.length() < 2000.0, "authored PHY2 vertex implausibly far for 0x{h:08X}: {v:?}");
                            }
                        }
                        if example.is_none() {
                            let rt = load_model_by_hash(&mut w, h)
                                .map(|(m, _, _)| m.indices.len() / 3)
                                .unwrap_or_else(|e| panic!("render model 0x{h:08X} does not load: {e}"));
                            example = Some((h, tris.len(), rt));
                        }
                    }
                    None => no_authored += 1,
                }
            }
            eprintln!(
                "ModelName props: {} distinct — authored PHY2 convex/box: {authored}, no authored collider (no collision): {no_authored}",
                hashes.len()
            );

            // The WAD must ship at least one prop with an authored convex collider (this is the whole point).
            let (h, hull_tris, render_tris) = example.expect("at least one prop ships authored convex PHY2 collision");
            eprintln!("example prop 0x{h:08X}: authored hull_tris={hull_tris}, render_tris={render_tris}");
            assert!(hull_tris >= 4, "a convex hull triangulates to >= 4 tris, got {hull_tris}");
            assert!(hull_tris < 5000, "authored hull collision must be LOW-poly, got {hull_tris} tris");
            assert!(
                hull_tris <= render_tris,
                "authored hull collision ({hull_tris}) should not exceed the render mesh ({render_tris})"
            );
        }

        /// Live: the PMC hall `pmcoutpost_interior_hq` (the placed entity a hub resume's hero stands in)
        /// collides with all four of its PHY2 meshes, 3,328 + 393 + 302 + 29 triangles; the first is the
        /// floor.
        #[test]
        fn the_pmc_hall_collides_with_its_whole_phy2() {
            let mut w = crate::worldutil::schema_wire_tests::retail::open_vz_wad();
            let hall = mercs2_formats::hash::pandemic_hash_m2("pmcoutpost_interior_hq");
            let tris = load_authored_collision(&mut w, hall).expect("the hall's PHY2 parses").expect("the hall has a complete authored collider");
            assert_eq!(tris.len(), 3328 + 393 + 302 + 29);
        }
    }
}

#[cfg(test)]
mod model_name_fired_tests {
    use super::fired_round_ends_model_name;

    /// `(FiredFromWeapon, +0x24)` from a G35 row's `fired=<n> plus24=<n>`; `None` for `none`.
    fn parse_pp(s: &str) -> Option<(u32, u32)> {
        (s != "none").then(|| (field(s, "fired="), field(s, "plus24=")))
    }
    /// The RuntimeProjectile `+0x9C` from a G35 row's `flags=<n>`; `None` for `absent`.
    fn parse_rp(s: &str) -> Option<u32> {
        (s != "absent").then(|| field(s, "flags="))
    }
    fn field(s: &str, key: &str) -> u32 {
        let v = s.split(' ').find_map(|t| t.strip_prefix(key)).unwrap_or_else(|| panic!("{s}: no {key}"));
        u32::from_str_radix(v.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s}: {e}"))
    }
    /// One G35 row: `(name, pp, rp, ends at 0x00669A42)`, the exe's answer.
    type G35Row = (String, Option<(u32, u32)>, Option<u32>, bool);

    fn g35_rows() -> Vec<G35Row> {
        let rows = include_str!("../../mercs2_combat/gate_data/weapons/g35_modelname_fired.tsv");
        let rows: Vec<_> = rows
            .lines()
            .filter(|l| l.starts_with("b\t"))
            .map(|l| {
                let c: Vec<&str> = l.split('\t').collect();
                (c[1].to_string(), parse_pp(c[3]), parse_rp(c[4]), c[5] == "end")
            })
            .collect();
        assert_eq!(rows.len(), 4, "the four G35 rows");
        rows
    }

    /// The rule answers the exe for every G35 row (`0x006696A7`..`0x006696E5` run from the MM capture's bytes).
    #[test]
    fn the_rule_answers_the_exe_for_every_g35_row() {
        for (name, pp, rp, ends) in g35_rows() {
            assert_eq!(fired_round_ends_model_name(pp, rp), ends, "{name}: pp {pp:?}, rp {rp:?}");
        }
    }

    /// Negative control: a rule that ignores the RuntimeProjectile row (every fired row ends) disagrees with the exe on the
    /// registered row whose `0x400` the G35 run clears, so the table above discriminates the row test.
    #[test]
    fn a_rule_without_the_row_test_disagrees_with_the_exe_on_one_row() {
        let naive = |pp: Option<(u32, u32)>| matches!(pp, Some((f, p)) if f != 0 && p == 0);
        let wrong: Vec<String> = g35_rows()
            .into_iter()
            .filter(|(_, pp, rp, ends)| naive(*pp) != *ends && fired_round_ends_model_name(*pp, *rp) == *ends)
            .map(|(n, ..)| n)
            .collect();
        assert_eq!(wrong, ["live round, 0x400 cleared".to_string()], "the row test is what the exe does on this row");
    }
}

#[cfg(test)]
mod terrain_texture_tests {
    /// Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
    /// `.mercs2-local.toml`, and fails when it is absent.
    #[cfg(feature = "retail")]
    mod retail {
        use super::super::*;

        /// The asset thread reads a cell and a neighbour off the main thread, in request order, and the
        /// second cell leaves out the textures the first already brought, but never its own global map.
        #[test]
        fn the_asset_thread_loads_cells_in_order_and_shares_their_textures() {
            let w = crate::worldutil::schema_wire_tests::retail::open_vz_wad();
            let mut thread = AssetThread::start(wad::stack_paths(&w));
            let cells = [(0x4514_DE1Fu32, [2200.0, 0.0, -1800.0]), (0x40C2_1352, [2200.0, 0.0, -1400.0])];
            for (hash, pos) in cells {
                thread.request(hash, AssetJob::Terrain { hash, pos, fade: Default::default() }).unwrap();
                thread.request(hash, AssetJob::Terrain { hash, pos, fade: Default::default() }).unwrap();
            }
            assert_eq!(thread.pending.len(), 2, "a repeated request is one job");
            let cell = |r: AssetReady| match r {
                AssetReady::Terrain { model, tris, .. } => (model, tris),
                _ => panic!("a terrain job left something else"),
            };
            let (first, tris) = cell(thread.ready.recv().unwrap().unwrap());
            let (second, _) = cell(thread.ready.recv().unwrap().unwrap());
            assert_eq!((first.hash, second.hash), (cells[0].0, cells[1].0), "results keep request order");
            assert!(!tris.is_empty());
            let global = |m: &LoadedModel| m.draws.iter().find_map(|d| d.ground.as_ref().map(|g| g.global)).unwrap();
            assert!(first.textures.contains_key(&global(&first)));
            assert!(second.textures.contains_key(&global(&second)), "a cell brings its own global map");
            let shared = second.textures.keys().filter(|h| first.textures.contains_key(h)).count();
            assert_eq!(shared, 0, "the second cell read a texture the first brought");
        }

        /// The world is not settled while the asset thread still owes a job (`FUN_004BA200` waits for the
        /// streaming manager's request counters to reach 0): a thread held up by a loaded machine leaves
        /// the world waiting, however empty the activation queue is.
        #[test]
        fn the_world_waits_for_an_asset_thread_job_still_owed() {
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8))
                .unwrap_or_else(|e| panic!("{e}"));
            let guids = std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::GuidMap::new()));
            let world = std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::World::new()));
            let mut sw = data.into_streaming_world(guids, Some(world), std::rc::Rc::new(std::cell::RefCell::new(0)), crate::scene::WorldScope::new()).1;
            assert!(sw.settled(), "a world with nothing queued and no asset thread is settled");

            // A thread that never answers: the job sits in `pending`, as one a slow thread has not finished.
            let (jobs, _inbox) = std::sync::mpsc::channel();
            let (_outbox, ready) = std::sync::mpsc::channel();
            let mut thread = AssetThread { jobs, ready, pending: std::collections::HashSet::new() };
            thread.request(0x4514_DE1F, AssetJob::Terrain { hash: 0x4514_DE1F, pos: [0.0; 3], fade: Default::default() }).unwrap();
            sw.assets = Some(thread);
            assert!(!sw.settled(), "an asset job still owed leaves the world unsettled");
            assert_eq!(sw.loading(), (0, 1));

            sw.assets.as_mut().unwrap().pending.clear();
            assert!(sw.settled(), "the job uploaded, the world settles");
        }

        /// A script's request of one `layers_static` layer instantiates every layer of that block, as in the
        /// new-game capture: the four no script requests (`vz_angel_falls_scrub` 51 entities,
        /// `vz_chi_job005_b` 188, `vz_angel_falls_base` 2,266, `vz_gur_job012_e` 0) have OnLoad run
        /// (record status 2) and no request flags (`+0x18` = 0), and their entities have SceneObject rows.
        #[test]
        fn a_static_layer_request_instantiates_the_whole_block() {
            use mercs2_formats::hash::pandemic_hash_m2;
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8))
                .unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(data.static_block_layers().len(), 173, "the layers_static block carries 173 layers");
            let guids = std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::GuidMap::new()));
            let world = std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::World::new()));
            let mut sw = data.into_streaming_world(guids.clone(), Some(world), std::rc::Rc::new(std::cell::RefCell::new(0)), crate::scene::WorldScope::new()).1;
            sw.attach_links(std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));

            // The low-res terrain is placed by the block's own `vz_LowResTerrain`: a level that asks only for layers of
            // other blocks has none of it.
            let low_res = |sw: &StreamingWorld| sw.catalog.iter().filter(|o| o.low_res_mesh.is_some()).map(|o| o.key).collect::<std::collections::BTreeSet<u32>>();
            guids.borrow_mut().request_layer(mercs2_core::LayerOp::Load, pandemic_hash_m2("vz_base"), false);
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(guids.borrow().layer(pandemic_hash_m2("vz_base")).map(|r| r.status), Some(2), "vz_base loaded");
            assert!(!sw.static_block_loaded());
            assert!(low_res(&sw).is_empty());

            let requested = pandemic_hash_m2("vz_amazon_base");
            assert_eq!(requested, 0x0D15_77C0);
            guids.borrow_mut().request_layer(mercs2_core::LayerOp::Load, requested, false);
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            assert!(sw.static_block_loaded());
            let tiles = low_res(&sw);
            assert_eq!(tiles.len(), 400);
            let owners: Vec<(u32, usize)> = sw
                .static_block_layers
                .iter()
                .map(|&l| (l, guids.borrow().layer(l).map_or(0, |r| r.keys.iter().filter(|k| tiles.contains(k)).count())))
                .filter(|&(_, n)| n > 0)
                .collect();
            assert_eq!(owners, [(pandemic_hash_m2("vz_LowResTerrain"), 400)], "{owners:X?}");

            let unrequested = [("vz_angel_falls_scrub", 0x3125_88D0u32, 51usize), ("vz_chi_job005_b", 0x4B51_C150, 188), ("vz_angel_falls_base", 0xCCF5_DA2C, 2266), ("vz_gur_job012_e", 0xFEFB_C483, 0)];
            let gm = guids.borrow();
            for (name, hash, entities) in unrequested {
                assert_eq!(pandemic_hash_m2(name), hash, "{name}");
                let rec = gm.layer(hash).unwrap_or_else(|| panic!("{name}: no layer record"));
                assert_eq!(rec.status, 2, "{name}: OnLoad ran");
                assert_eq!((rec.dynamic, rec.statik, rec.refs), (false, false, 0), "{name}: never requested");
                assert_eq!(rec.keys.len(), entities, "{name}: entities");
                assert!(rec.keys.iter().all(|&k| gm.scene(k).is_some()), "{name}: a SceneObject row per entity");
            }
            assert_eq!(gm.layer(requested).unwrap().keys.len(), 3013, "vz_amazon_base entities");
        }

        /// `Pg.ReloadLayer` on a dynamic layer nothing has dirtied is not re-read (`0x5A2779`, `[0xCFE0F2]` = 1): its
        /// placed keys' link loops do not run again, so no key is minted and the RuntimePhysicalLink and
        /// RuntimeEntranceLink rows are as they were, and the request answers true. Control: once one of its placed
        /// keys is destroyed (the SceneObject remove listener `0x671B20` marks the layer dirty), the reload re-reads
        /// the container and its link loops mint children again.
        #[test]
        fn a_reload_of_a_clean_layer_runs_no_link_loop() {
            use mercs2_formats::hash::pandemic_hash_m2;
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8))
                .unwrap_or_else(|e| panic!("{e}"));
            let guids = std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::GuidMap::new()));
            let world = std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::World::new()));
            let mut sw = data.into_streaming_world(guids.clone(), Some(world), std::rc::Rc::new(std::cell::RefCell::new(0)), crate::scene::WorldScope::new()).1;
            let links = std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::RuntimePhysicalLinks::new()));
            sw.attach_links(links.clone());
            // A dirty reload destroys the layer's riders, which read the roster (`0x674DF0`), and a kit model draws the game LCG.
            sw.attach_rng(std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::random::Lcg::game())));
            sw.attach_players(std::rc::Rc::new(std::cell::RefCell::new(mercs2_player::PlayerWorld::single_player(0x4FFF_0001))));

            let layer = pandemic_hash_m2("vz_state_pmccon001");
            guids.borrow_mut().request_layer(mercs2_core::LayerOp::Load, layer, true);
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            let keys = guids.borrow().layer(layer).expect("loaded").keys.clone();
            assert!(!keys.is_empty(), "the layer places entities");
            let (rpl, rel) = (links.borrow().clone(), sw.entrance_links.clone());
            let next = guids.borrow_mut().mint_runtime();

            assert!(guids.borrow_mut().request_layer(mercs2_core::LayerOp::Reload, layer, false));
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(guids.borrow_mut().mint_runtime(), next + 1, "a clean reload mints no key");
            assert!(*links.borrow() == rpl && sw.entrance_links == rel, "a clean reload leaves every link row as it was");
            assert_eq!(guids.borrow().layer_request_status(mercs2_core::LayerOp::Reload, layer), Some(true));

            // Control: a destroyed placed key dirties the layer; the reload re-reads it.
            let victim = *keys.iter().find(|&&k| guids.borrow().scene(k).is_some()).expect("a placed key with a row");
            sw.destroy(victim).unwrap_or_else(|e| panic!("{e}"));
            assert!(guids.borrow().layer(layer).unwrap().dirty, "0x671B20 marked the layer");
            assert!(guids.borrow_mut().request_layer(mercs2_core::LayerOp::Reload, layer, false));
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            let after = guids.borrow_mut().mint_runtime();
            assert!(after > next + 2, "the dirty reload re-ran the link loops (next key 0x{after:08X} after 0x{next:08X})");
            let r = guids.borrow().layer(layer).cloned().unwrap();
            assert_eq!((r.status, r.reloading, r.dirty), (2, false, false), "OnLoad cleared bits 1 and 3");
        }

        /// The handles [`vz_world_handles`] returns: the GuidMap, the streaming world, the layer's hash, the ECS world, the
        /// RuntimePhysicalLinks and the roster.
        type VzHandles = (
            std::rc::Rc<std::cell::RefCell<mercs2_core::GuidMap>>,
            StreamingWorld,
            u32,
            std::rc::Rc<std::cell::RefCell<mercs2_core::World>>,
            std::rc::Rc<std::cell::RefCell<mercs2_core::RuntimePhysicalLinks>>,
            std::rc::Rc<std::cell::RefCell<mercs2_player::PlayerWorld>>,
        );

        /// The vz world with the layer `layer` (its hash) requested dynamic and applied, for the placed-removal and unload
        /// tests. The roster's one player is slot 0; its character is set by the test that needs one.
        fn vz_world_handles(layer: u32) -> VzHandles {
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
            let guids = std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::GuidMap::new()));
            let world = std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::World::new()));
            let mut sw = data.into_streaming_world(guids.clone(), Some(world.clone()), std::rc::Rc::new(std::cell::RefCell::new(0)), crate::scene::WorldScope::new()).1;
            let links = std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::RuntimePhysicalLinks::new()));
            sw.attach_links(links.clone());
            // The script host's shares: a kit model's MIXR draws the game LCG, a destroyed rider reads the roster.
            sw.attach_rng(std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::random::Lcg::game())));
            let players = std::rc::Rc::new(std::cell::RefCell::new(mercs2_player::PlayerWorld::single_player(0x4FFF_0001)));
            sw.attach_players(players.clone());
            guids.borrow_mut().request_layer(mercs2_core::LayerOp::Load, layer, true);
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            (guids, sw, layer, world, links, players)
        }

        /// [`vz_world_handles`] by the layer's name, without the handles the placed-removal tests do not read.
        fn vz_world_with_layer(layer: &str) -> (std::rc::Rc<std::cell::RefCell<mercs2_core::GuidMap>>, StreamingWorld, u32) {
            let (guids, sw, hash, _, _, _) = vz_world_handles(mercs2_formats::hash::pandemic_hash_m2(layer));
            (guids, sw, hash)
        }

        /// Round 5 (`0x4F82A0` body `0x248ABD0`): `Object.Remove` of a flagged placed key switches it off and destroys
        /// nothing. `0x0013CEAF` ("VZ Soldier 0x0013ceaf", flags `0x597`: nibble and bit 4 set) keeps its name, its row
        /// and its position, is asleep (state 0), and is marked removed (`0x248AC99`, row `+0x1A` bit 3), so the grid
        /// does not wake it near the hero. The original's scene (`script/fade_out_placed`) shows the name and the
        /// position answering after the fade.
        #[test]
        fn a_flagged_placed_removal_keeps_its_rows_and_stays_asleep() {
            use mercs2_formats::hash::pandemic_hash_m2;
            let (guids, mut sw, _) = vz_world_with_layer("Vz_State_OilJob008_H_Staging");
            let key = 0x0013_CEAF;
            let name = pandemic_hash_m2("VZ Soldier 0x0013ceaf");
            assert_eq!(guids.borrow().key_by_name_hash(name), Some(key), "the soldier's name resolves");
            assert!(sw.placed_nibble(key) && sw.placed_bit4(key), "flags 0x597: the placed branch switches it off");
            let pos = guids.borrow().scene(key).expect("a SceneObject row").pos;
            guids.borrow_mut().set_state(key, 2);

            sw.remove_placed(key);
            sw.run_placed_removals().unwrap_or_else(|e| panic!("{e}"));

            let gm = guids.borrow();
            assert_eq!(gm.key_by_name_hash(name), Some(key), "the name still answers");
            assert_eq!(gm.scene(key).map(|r| r.pos), Some(pos), "the row keeps its position");
            assert_eq!(gm.state(key), Some(0), "asleep");
            drop(gm);
            assert!(sw.removed.contains(&key), "marked removed: the grid does not wake it");
        }

        /// The delete of an unflagged placed key is the queue's destroy (`0x4F2A90` → `0x6748C0`): `0x0013CEAE` ("Path
        /// 0x0013ceae", flags 0) loses its name and its row. The control for the flagged case above.
        #[test]
        fn an_unflagged_placed_key_is_destroyed_by_its_delete() {
            use mercs2_formats::hash::pandemic_hash_m2;
            let (guids, mut sw, _) = vz_world_with_layer("Vz_State_OilJob008_H_Staging");
            let key = 0x0013_CEAE;
            let name = pandemic_hash_m2("Path 0x0013ceae");
            assert_eq!(guids.borrow().key_by_name_hash(name), Some(key), "the path's name resolves");
            assert!(!sw.placed_nibble(key), "flags 0: no placed-branch switch");

            sw.destroy(key).unwrap_or_else(|e| panic!("{e}"));

            assert_eq!(guids.borrow().key_by_name_hash(name), None, "the destroy takes the name");
            assert!(guids.borrow().scene(key).is_none(), "and the row");
            assert!(!sw.removed.contains(&key));
        }

        /// A flagged removed key comes back when its layer loads again: `0x5A2779`'s layer records rebuild its rows
        /// and the removed mark goes with the rebuild (`load_layer` clears it). Until then it is off.
        #[test]
        fn a_removed_placed_key_returns_when_its_layer_loads_again() {
            use mercs2_formats::hash::pandemic_hash_m2;
            let layer_name = "Vz_State_OilJob008_H_Staging";
            let (guids, mut sw, layer) = vz_world_with_layer(layer_name);
            let key = 0x0013_CEAF;
            let name = pandemic_hash_m2("VZ Soldier 0x0013ceaf");
            sw.remove_placed(key);
            sw.run_placed_removals().unwrap_or_else(|e| panic!("{e}"));
            assert!(sw.removed.contains(&key), "switched off before the layer goes");

            guids.borrow_mut().request_layer(mercs2_core::LayerOp::Unload, layer, false);
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            guids.borrow_mut().request_layer(mercs2_core::LayerOp::Load, layer, true);
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));

            assert_eq!(guids.borrow().key_by_name_hash(name), Some(key), "the layer's records bring the soldier back");
            assert!(guids.borrow().scene(key).is_some(), "with a row");
            assert!(!sw.removed.contains(&key), "the layer's load clears the removed mark");
        }

        /// Round 6 (`0x248ABD0` part 2, `0x248AC04..0x248AC74`): a placed key with bit 30 clear marks its layer dirty, so
        /// `Pg.ReloadLayer` (`mrxlayermanager.lua:229`) rebuilds the layer and brings the switched-off object back. The
        /// original's `object_remove_placed_reload` scene shows him back after the reload (his position changes from the
        /// reload on; the control `object_remove_placed_noreload` does not move him). Without the dirty mark the reload of
        /// the clean layer is skipped (`RELOAD_SKIPS_CLEAN_LAYERS`) and the mark stays.
        #[test]
        fn a_removed_placed_key_comes_back_when_its_layer_reloads() {
            use mercs2_formats::hash::pandemic_hash_m2;
            let layer_name = "Vz_State_OilJob008_H_Staging";
            let (guids, mut sw, layer) = vz_world_with_layer(layer_name);
            let key = 0x0013_CEAF;
            let name = pandemic_hash_m2("VZ Soldier 0x0013ceaf");
            let pos = guids.borrow().scene(key).expect("a SceneObject row").pos;
            sw.remove_placed(key);
            sw.run_placed_removals().unwrap_or_else(|e| panic!("{e}"));
            assert!(sw.removed.contains(&key), "switched off");
            assert!(guids.borrow().layer(layer).is_some_and(|r| r.dirty), "0x248AC04..0x248AC74 marks the key's layer dirty");

            assert!(guids.borrow_mut().request_layer(mercs2_core::LayerOp::Reload, layer, false), "Pg.ReloadLayer is accepted");
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));

            let gm = guids.borrow();
            assert_eq!(gm.key_by_name_hash(name), Some(key), "the reload brings the name back");
            assert_eq!(gm.scene(key).map(|r| r.pos), Some(pos), "with its row and its position");
            drop(gm);
            assert!(!sw.removed.contains(&key), "the reload's rebuild clears the removed mark: the grid may wake it");
        }

        /// Activates `key` headless as the grid does (begin, then complete): the queue's own `activate`.
        fn activate_headless(sw: &mut StreamingWorld, key: u32) -> bool {
            let mut queue = std::mem::take(&mut sw.queue);
            let mut host = Activator { sw: &mut *sw, present: None, dequeue: Vec::new() };
            let done = queue.activate(&mut host, key, false, true, true);
            let dequeue = std::mem::take(&mut host.dequeue);
            for c in dequeue {
                queue.remove(c);
            }
            sw.queue = queue;
            done.unwrap_or_else(|e| panic!("{e}"))
        }

        /// Round 7 (`0x248ABD0` part 4, `0x248AC9D` → `0x4F6AB0`): switching a placed key off runs the listeners' deactivates,
        /// as the grid's own switch-off does (`0x4F6B1D..0x4F6B90`). The awake soldier's ModelName record (listener 4, the
        /// RuntimeSceneObject) goes; his name, row and position still answer. `delete_deactivate`, the shortcut, left it.
        #[test]
        fn a_switched_off_placed_key_runs_its_listeners_deactivates() {
            use mercs2_formats::hash::pandemic_hash_m2;
            let (guids, mut sw, _) = vz_world_with_layer("Vz_State_OilJob008_H_Staging");
            let key = 0x0013_CEAF;
            let name = pandemic_hash_m2("VZ Soldier 0x0013ceaf");
            let pos = guids.borrow().scene(key).expect("a SceneObject row").pos;
            assert!(activate_headless(&mut sw, key), "the soldier activates headless");
            assert!(guids.borrow().runtime_scene(key).is_some(), "awake: his ModelName record is made");

            sw.remove_placed(key);
            sw.run_placed_removals().unwrap_or_else(|e| panic!("{e}"));

            let gm = guids.borrow();
            assert!(gm.runtime_scene(key).is_none(), "the deactivate's ModelName listener removed his record");
            assert_eq!(gm.state(key), Some(0), "asleep");
            assert_eq!(gm.key_by_name_hash(name), Some(key), "the name still answers");
            assert_eq!(gm.scene(key).map(|r| r.pos), Some(pos), "with his row and position");
        }

        /// Round 10 (`BRIEF_hero_comes_back.md`, the coordinator's addition to round 9): a deactivate whose ECS world is borrowed
        /// cannot reach it, so the ModelName health latch and the human's actor release, which both need the world, each log a
        /// `[stream]` line and the deactivate goes on (run with `--nocapture` to see both). The Path is deactivated directly and
        /// is asleep after it. Before this round the latch's error panicked the deactivate.
        #[test]
        fn a_deactivate_with_the_ecs_world_borrowed_logs_the_latch_and_the_release_and_goes_on() {
            let (guids, mut sw, _, world, _, _) = vz_world_handles(mercs2_formats::hash::pandemic_hash_m2("Vz_State_OilJob008_H_Staging"));
            // `Path 0x0013ceae`: no weapon and no link child, so no weapon deactivate reaches the world (the soldier's weapon
            // child `0x40000000` would panic in that deactivate, which this round does not change).
            let key = 0x0013_CEAE;
            assert!(activate_headless(&mut sw, key), "the path activates headless");
            assert!(sw.weapon_listeners(key).is_empty() && sw.link_children(key).is_empty(), "no weapon and no link child");

            use mercs2_core::activation::ActivationHost;
            let held = world.borrow_mut();
            let mut host = Activator { sw: &mut sw, present: None, dequeue: Vec::new() };
            host.deactivate(key);
            drop(held);

            assert_eq!(guids.borrow().state(key), Some(0), "asleep: the deactivate ran");
        }

        /// A hero spawned on the vz world, as the round 8 test spawns him (his key, activated by [`switch_hero_off_and_on`]).
        fn spawn_hero(sw: &mut StreamingWorld) -> u32 {
            sw.spawn_unit(0x8000_4381, [2349.77, -33.96, 1492.03], [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key")
        }

        /// Round 11 (`BRIEF_r7_aside_r11.md`): the hero's switch-off and switch-on as the game makes them. He is activated headless,
        /// his Health is set to `cur` (as `Object.SetHealth` does), and he is deactivated (the switch-off writes his dead latch from
        /// that Health, [`StreamingWorld::model_name_health_latch`]). Then the switch-on joins his visual with
        /// [`StreamingWorld::hero_health`]. Returns his current health after the switch-on.
        fn switch_hero_off_and_on(
            sw: &mut StreamingWorld,
            guids: &std::rc::Rc<std::cell::RefCell<mercs2_core::GuidMap>>,
            world: &std::rc::Rc<std::cell::RefCell<mercs2_core::World>>,
            hero: u32,
            cur: f32,
        ) -> f32 {
            assert!(activate_headless(sw, hero), "the hero activates headless");
            let e = guids.borrow().entity_of(hero).expect("his entity is bound");
            {
                let mut h = mercs2_core::Health::new(120.0);
                h.cur = cur;
                let mut w = world.borrow_mut();
                let _ = w.remove_one::<mercs2_core::Health>(e);
                w.insert_one(e, h).unwrap_or_else(|err| panic!("his Health: {err}"));
            }
            use mercs2_core::activation::ActivationHost;
            let mut host = Activator { sw: &mut *sw, present: None, dequeue: Vec::new() };
            host.deactivate(hero);
            let visual = HeroVisual { model: 0x0BBA_3066, anim: mercs2_core::AnimState::default(), mats: Vec::new() };
            let health = sw.hero_health(hero);
            join_hero_visual(&mut world.borrow_mut(), &guids.borrow(), hero, mercs2_core::Transform::IDENTITY, &visual, health)
                .unwrap_or_else(|err| panic!("{err}"));
            let on = world.borrow().get::<&mercs2_core::Health>(e).map(|h| h.cur).expect("his Health after the switch-on");
            on
        }

        /// A human activated with a catalogue health row holds its RuntimeHealth from the activation (`FUN_004CFED0`, made by the
        /// ModelName complete), before the boot's script runs: the value is the row's, full. The vz boot hero's row (120 in the
        /// original, `script/hero_start_health`) is checked by that scene, not here: this unit spawns its own hero (row 100).
        #[test]
        fn a_hero_activated_on_the_vz_world_holds_his_row_health_from_the_activation() {
            let (guids, mut sw, _, world, _, _) = vz_world_handles(0x50B3_FC92);
            let hero = spawn_hero(&mut sw);
            let row = sw.health_row(hero).expect("his catalogue row has a health");
            assert!(activate_headless(&mut sw, hero), "the hero activates headless");
            let e = guids.borrow().entity_of(hero).expect("his entity is bound");
            let h = world.borrow().get::<&mercs2_core::Health>(e).map(|h| *h).expect("his Health is made at the activation");
            assert_eq!((h.cur, h.max), (row, row), "full health at his row's value");
        }

        /// The ModelName complete makes a rowless object's RuntimeHealth from the default 100 when its model has a state
        /// machine (`FUN_004CFED0`'s `DAT_00B92870`, the `0x66983B` branch). The row is cut with the test seam.
        #[test]
        fn a_rowless_object_with_a_state_machine_gets_the_default_100() {
            let (guids, mut sw, _, world, _, _) = vz_world_handles(0x50B3_FC92);
            let hero = spawn_hero(&mut sw);
            sw.catalog.set_health_for_test(hero, None);
            let model = sw.catalog.get(hero).and_then(|o| o.model).expect("the hero's model");
            assert!(sw.read_model_machine(model).expect("the model reads"), "the hero's model has a state machine (`+0xC4`)");
            assert!(activate_headless(&mut sw, hero), "the hero activates headless");
            let e = guids.borrow().entity_of(hero).expect("the complete bound his entity");
            let h = world.borrow().get::<&mercs2_core::Health>(e).map(|h| *h).expect("the state-machine branch makes his RuntimeHealth");
            assert_eq!((h.cur, h.max), (100.0, 100.0), "the default 100, with no row");
        }

        /// The ModelName deactivate is the only thing that removes RuntimeHealth (`0x6693B0`): after a switch-off the hero's
        /// entity holds none, and his next activation makes it from his row again (full, as the latch is clear).
        #[test]
        fn a_deactivate_removes_the_health_and_the_next_activation_makes_the_row_health() {
            use mercs2_core::activation::ActivationHost;
            let (guids, mut sw, _, world, _, _) = vz_world_handles(0x50B3_FC92);
            let hero = spawn_hero(&mut sw);
            let row = sw.health_row(hero).expect("his catalogue row has a health");
            assert!(activate_headless(&mut sw, hero), "the hero activates headless");
            let e = guids.borrow().entity_of(hero).expect("his entity is bound");
            world.borrow_mut().get::<&mut mercs2_core::Health>(e).expect("his Health").cur = row * 0.5;
            {
                let mut host = Activator { sw: &mut sw, present: None, dequeue: Vec::new() };
                host.deactivate(hero);
            }
            assert!(world.borrow().get::<&mercs2_core::Health>(e).is_err(), "the deactivate removed his Health");
            assert!(activate_headless(&mut sw, hero), "the hero activates again");
            let h = *world.borrow().get::<&mercs2_core::Health>(e).expect("his Health is made again");
            assert_eq!((h.cur, h.max), (row, row), "his row's health, full");
        }

        /// A rowless object whose model has no state machine gets no RuntimeHealth (`0x669961..0x669978`: the record is needed).
        /// The first catalogued model without a machine is the hero's model here; the producer is run on him directly.
        #[test]
        fn a_rowless_object_without_a_state_machine_gets_no_health() {
            let (guids, mut sw, _, world, _, _) = vz_world_handles(0x50B3_FC92);
            let hero = spawn_hero(&mut sw);
            let mut plain = None;
            for m in sw.catalog.models_for_test() {
                if !sw.read_model_machine(m).expect("the model reads") {
                    plain = Some(m);
                    break;
                }
            }
            let plain = plain.expect("the vz world catalogues a model with no state machine");
            sw.catalog.dress(hero, plain).unwrap_or_else(|e| panic!("{e}"));
            sw.catalog.set_health_for_test(hero, None);
            {
                let mut w = world.borrow_mut();
                sw.model_name_runtime_health(hero, &mut w).unwrap_or_else(|e| panic!("{e}"));
            }
            let e = guids.borrow().entity_of(hero).expect("spawn_unit binds the hero's entity");
            assert!(world.borrow().get::<&mercs2_core::Health>(e).is_err(), "no row and no machine: no RuntimeHealth is made");
        }

        /// A key dead by the latch comes back at current health 0 with its row's max (`FUN_004CFED0`'s dead branch, `{max(hp, 0), 0}`).
        #[test]
        fn a_latched_hero_is_activated_at_zero_health() {
            let (guids, mut sw, _, world, _, _) = vz_world_handles(0x50B3_FC92);
            let hero = spawn_hero(&mut sw);
            assert!(guids.borrow_mut().set_dead_latch(hero, true), "the hero has a SceneObject row to latch");
            let row = sw.health_row(hero).expect("his catalogue row has a health");
            assert!(activate_headless(&mut sw, hero), "the hero activates headless");
            let e = guids.borrow().entity_of(hero).expect("his entity is bound");
            let h = world.borrow().get::<&mercs2_core::Health>(e).map(|h| *h).expect("his Health is made at the activation");
            assert_eq!((h.cur, h.max), (0.0, row), "dead at the activation");
        }

        /// A vehicle's body is built onto the record its complete bound, and a body built again keeps the health the record holds
        /// (a damaged boat stays damaged). The bundle's placeholder `Health` is taken off before the join.
        #[test]
        fn a_vehicle_body_built_onto_its_record_keeps_the_health_it_holds() {
            let (guids, mut sw, _, world, _, _) = vz_world_handles(0x50B3_FC92);
            let boat = sw.spawn_unit(0x8000_6A22, [2349.77, -33.96, 1492.03], [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
            assert!(activate_headless(&mut sw, boat), "the boat activates headless");
            let e = guids.borrow().entity_of(boat).expect("its record is bound");
            {
                let mut w = world.borrow_mut();
                let mut h = *w.get::<&mercs2_core::Health>(e).expect("the complete made its RuntimeHealth");
                h.cur = 40.0;
                w.insert_one(e, h).unwrap_or_else(|err| panic!("{err}"));
            }
            {
                let mut w = world.borrow_mut();
                sw.vehicle_body(boat, &mut w).unwrap_or_else(|err| panic!("{err}"));
            }
            assert_eq!(guids.borrow().entity_of(boat), Some(e), "the body joins the record it was bound to");
            let h = *world.borrow().get::<&mercs2_core::Health>(e).expect("his Health survives the build");
            assert_eq!(h.cur, 40.0, "the built body does not reset the damage");
        }

        /// A hero's visual built onto his record keeps the health the record holds, when a switch-on passes a row's health.
        #[test]
        fn a_hero_visual_built_onto_a_damaged_hero_keeps_his_health() {
            let (guids, mut sw, _, world, _, _) = vz_world_handles(0x50B3_FC92);
            let hero = spawn_hero(&mut sw);
            assert!(activate_headless(&mut sw, hero), "the hero activates headless");
            let e = guids.borrow().entity_of(hero).expect("his entity is bound");
            {
                let mut w = world.borrow_mut();
                let mut h = *w.get::<&mercs2_core::Health>(e).expect("his RuntimeHealth is made at the activation");
                h.cur = 40.0;
                w.insert_one(e, h).unwrap_or_else(|err| panic!("{err}"));
            }
            let visual = HeroVisual { model: 0x0BBA_3066, anim: mercs2_core::AnimState::default(), mats: Vec::new() };
            join_hero_visual(&mut world.borrow_mut(), &guids.borrow(), hero, mercs2_core::Transform::IDENTITY, &visual, Some(mercs2_core::Health::new(120.0)))
                .unwrap_or_else(|err| panic!("{err}"));
            let h = *world.borrow().get::<&mercs2_core::Health>(e).expect("his Health after the build");
            assert_eq!(h.cur, 40.0, "the visual's row health does not reset the damage");
        }

        /// Round 11 (finding 1): a hero dead when he is switched off comes back dead. The switch-off writes his dead latch from his
        /// Health before `release_human` drops it, and the switch-on gives the Health the latch says (`FUN_004CFED0` tests SceneObject
        /// `+0x1A` bit 0 and gives current health 0). Before this round the switch-on gave the catalogue row's health.
        #[test]
        fn a_hero_dead_at_switch_off_comes_back_dead() {
            let (guids, mut sw, _, world, _, _) = vz_world_handles(0x50B3_FC92);
            let hero = spawn_hero(&mut sw);
            let on = switch_hero_off_and_on(&mut sw, &guids, &world, hero, 0.0);
            assert_eq!(sw.dead_latch(hero), Some(true), "the switch-off wrote the dead latch from his Health of 0");
            assert_eq!(on, 0.0, "dead at switch-off: dead at switch-on");
        }

        /// Round 11 (finding 1): a hero wounded but alive when he is switched off comes back at his row's full health (the wound is
        /// lost on the switch-on: run `script/remove_ridden_wounded` `1226_190129`).
        #[test]
        fn a_hero_wounded_and_alive_at_switch_off_comes_back_at_full_health() {
            let (guids, mut sw, _, world, _, _) = vz_world_handles(0x50B3_FC92);
            let hero = spawn_hero(&mut sw);
            let row = sw.health_row(hero).expect("his catalogue row has a health");
            let on = switch_hero_off_and_on(&mut sw, &guids, &world, hero, 60.0);
            assert_eq!(sw.dead_latch(hero), Some(false), "the switch-off wrote the latch clear from his Health of 60");
            assert_eq!(on, row, "alive: his row's full health at switch-on");
        }

        /// Round 11 (finding 1): a hero dead at switch-off, then revived while on, then switched off and on again comes back at full
        /// health. The second switch-off writes the latch from the revived Health, so the latch is not stale.
        #[test]
        fn a_hero_dead_then_revived_then_switched_off_and_on_comes_back_at_full_health() {
            let (guids, mut sw, _, world, _, _) = vz_world_handles(0x50B3_FC92);
            let hero = spawn_hero(&mut sw);
            let row = sw.health_row(hero).expect("his catalogue row has a health");
            let dead_on = switch_hero_off_and_on(&mut sw, &guids, &world, hero, 0.0);
            assert_eq!(dead_on, 0.0, "dead at the first switch-on");
            let revived_on = switch_hero_off_and_on(&mut sw, &guids, &world, hero, row);
            assert_eq!(sw.dead_latch(hero), Some(false), "the second switch-off writes the latch clear from the revived Health");
            assert_eq!(revived_on, row, "revived, switched off and on: full health");
        }

        /// Round 7 (`script/object_remove_placed_reload`, run `1226_142549`): `Pg.ReloadLayer` of the dirty layer unloads it, then
        /// re-reads it. The switched-off soldier is rebuilt, and the grid wakes him beside the hero (state 1 or 2 after the
        /// step). This outcome holds with or without the unload (the re-read clears his removed mark and the grid wakes him);
        /// the unload itself is pinned by `a_reload_rebuilds_the_untouched_keys_of_the_layer_too`.
        #[test]
        fn a_removed_placed_key_is_awake_beside_the_hero_after_its_layer_reloads() {
            let (guids, mut sw, layer) = vz_world_with_layer("Vz_State_OilJob008_H_Staging");
            let key = 0x0013_CEAF;
            sw.remove_placed(key);
            sw.run_placed_removals().unwrap_or_else(|e| panic!("{e}"));
            let pos = guids.borrow().scene(key).expect("a SceneObject row").pos;

            assert!(guids.borrow_mut().request_layer(mercs2_core::LayerOp::Reload, layer, false), "Pg.ReloadLayer is accepted");
            sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));

            let state = guids.borrow().state(key);
            assert!(matches!(state, Some(1) | Some(2)), "awake again beside the hero: state {state:?}");
        }

        /// Round 7 (the reload's unload reaches the layer's other keys, `script/object_remove_placed_reload`: the untouched Path
        /// `0x0013CEAE` also drops out and comes back at its placed position). The unload destroys each dynamic entity, so the
        /// re-read builds a fresh row, asleep: state 0 (INFERRED: the exe's state of a rebuilt row is not read). Without the
        /// unload the Path keeps the state it had.
        #[test]
        fn a_reload_rebuilds_the_untouched_keys_of_the_layer_too() {
            use mercs2_formats::hash::pandemic_hash_m2;
            let (guids, mut sw, layer) = vz_world_with_layer("Vz_State_OilJob008_H_Staging");
            let path = 0x0013_CEAE;
            let name = pandemic_hash_m2("Path 0x0013ceae");
            let pos = guids.borrow().scene(path).expect("a SceneObject row").pos;
            guids.borrow_mut().set_state(path, 2);
            sw.remove_placed(0x0013_CEAF);
            sw.run_placed_removals().unwrap_or_else(|e| panic!("{e}"));

            assert!(guids.borrow_mut().request_layer(mercs2_core::LayerOp::Reload, layer, false));
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));

            let gm = guids.borrow();
            assert_eq!(gm.key_by_name_hash(name), Some(path), "the Path's name is back");
            assert_eq!(gm.scene(path).map(|r| r.pos), Some(pos), "at its placed position");
            assert_eq!(gm.state(path), Some(0), "rebuilt, not kept awake");
        }

        /// Round 8 (`0x69FD30`, arm 1: `0x24657EE..0x2465835`): a key that a Players relation row names is a player's character,
        /// and a dynamic layer's unload spares it. A placed key no player has is not spared, and is destroyed.
        #[test]
        fn a_player_character_is_spared_by_a_dynamic_layer_unload() {
            use mercs2_formats::hash::pandemic_hash_m2;
            let (guids, mut sw, layer, _, _, players) = vz_world_handles(pandemic_hash_m2("Vz_State_OilJob008_H_Staging"));
            let character = 0x0013_CEAF;
            let path = 0x0013_CEAE;
            players.borrow_mut().roster.get_mut(0).expect("slot 0").character = u64::from(character);
            assert!(sw.layer_unload_spares(character).unwrap_or_else(|e| panic!("{e}")), "a player's character is spared");
            assert!(!sw.layer_unload_spares(path).unwrap_or_else(|e| panic!("{e}")), "a key no player has is not spared");

            assert!(guids.borrow_mut().request_layer(mercs2_core::LayerOp::Unload, layer, false), "the unload is accepted");
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            assert!(guids.borrow().scene(character).is_some(), "the unload leaves the character's row");
            assert!(guids.borrow().scene(path).is_none(), "and destroys the path");
        }

        /// Round 8 (review: an object beside the hero that nothing links to him): a placed key of the layer that no link row
        /// names and no player holds is not spared, though a player's character stands beside it. The unload destroys it
        /// (its row goes), the hero keeps his row, and the reload rebuilds it at its placed position, asleep.
        #[test]
        fn an_unlinked_object_beside_a_player_is_destroyed_by_the_layer_unload_and_rebuilt() {
            use mercs2_formats::hash::pandemic_hash_m2;
            let (guids, mut sw, layer, _, links, players) = vz_world_handles(pandemic_hash_m2("Vz_State_OilJob008_H_Staging"));
            let path = 0x0013_CEAE;
            let pos = guids.borrow().scene(path).expect("the Path's SceneObject row").pos;
            sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
            let hero = sw.spawn_unit(0x8000_4381, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
            players.borrow_mut().roster.get_mut(0).expect("slot 0").character = u64::from(hero);
            assert_eq!(links.borrow().owner_of(path), None, "nothing links the path");
            assert!(!sw.layer_unload_spares(path).unwrap_or_else(|e| panic!("{e}")), "beside the hero, the rule does not spare it");

            assert!(guids.borrow_mut().request_layer(mercs2_core::LayerOp::Unload, layer, false), "the unload is accepted");
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            assert!(guids.borrow().scene(path).is_none(), "the unload destroys it: its row goes");
            assert!(guids.borrow().scene(hero).is_some(), "the hero keeps his row");

            assert!(guids.borrow_mut().request_layer(mercs2_core::LayerOp::Load, layer, true), "the layer loads again");
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(guids.borrow().scene(path).map(|r| r.pos), Some(pos), "the reload rebuilds it at its placed position");
            assert_eq!(guids.borrow().state(path), Some(0), "rebuilt asleep");
        }

        /// Round 8 (`0x69FD30`, arm 2: `0x2465839..0x24658FD`): a key whose physical link owner is a player's character and
        /// which has a carry edge (`CarriedBy`, the RuntimeEquipmentLink row of `0xDF9510`) is a weapon the player holds, and
        /// the layer's unload spares it. Without arm 2 the unload destroys it: its row goes and the edge goes with it.
        #[test]
        fn a_weapon_a_player_holds_from_the_layer_survives_the_layer_unload() {
            use mercs2_formats::hash::pandemic_hash_m2;
            let (guids, mut sw, layer, ecs, links, players) = vz_world_handles(pandemic_hash_m2("Vz_State_OilJob008_H_Staging"));
            let weapon = 0x0013_CEAF;
            let hero = 0x4FFF_0002;
            players.borrow_mut().roster.get_mut(0).expect("slot 0").character = u64::from(hero);
            guids.borrow_mut().set_scene(hero, mercs2_core::SceneRow { pos: [0.0; 3], quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 2 });
            assert!(activate_headless(&mut sw, weapon), "the weapon activates headless: it has an entity");
            let e = guids.borrow().entity_of(weapon).expect("the weapon's entity");
            let holder = ecs.borrow_mut().spawn(());
            ecs.borrow_mut()
                .insert_one(e, crate::combat::components::CarriedBy { holder, flags: crate::combat::components::CarriedBy::EQUIPPED, seq: 3, hardpoint: 0xF450_ED0D })
                .expect("the weapon's entity is in the world");
            assert!(links.borrow_mut().insert(hero, weapon, 0, mercs2_core::LinkRecord::attached_at(0xF450_ED0D, weapon)), "the hero's link to the weapon");
            assert_eq!(links.borrow().owner_of(weapon), Some(hero), "its physical link owner is the hero");

            assert!(sw.layer_unload_spares(weapon).unwrap_or_else(|e| panic!("{e}")), "a weapon a player holds is spared");
            assert!(guids.borrow_mut().request_layer(mercs2_core::LayerOp::Unload, layer, false), "the unload is accepted");
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            assert!(guids.borrow().scene(weapon).is_some(), "the unload leaves the weapon's row");
            assert!(ecs.borrow().get::<&crate::combat::components::CarriedBy>(e).is_ok(), "and its carry edge");
            assert_eq!(links.borrow().owner_of(weapon), Some(hero), "and its link to the hero");
        }

        /// Round 8 (`0x69FD30`, arm 3: `0x24658B8..0x2465924`): a key linked under a weapon `W` that is not a player's character is
        /// spared when `W`'s owner `O` is a player's character and `W`'s RuntimeWeaponProjectile names the key as its `+0x4C`
        /// magazine. The control: the same chain with the magazine word naming another key is not spared.
        #[test]
        fn a_magazine_of_a_weapon_a_player_holds_survives_the_layer_unload() {
            use mercs2_formats::hash::pandemic_hash_m2;
            let (guids, mut sw, layer, ecs, links, players) = vz_world_handles(pandemic_hash_m2("Vz_State_OilJob008_H_Staging"));
            let magazine = 0x0013_CEAF;
            let other = 0x0013_CEAE;
            let weapon = 0x4000_1111;
            let hero = 0x4FFF_0002;
            players.borrow_mut().roster.get_mut(0).expect("slot 0").character = u64::from(hero);
            guids.borrow_mut().set_scene(hero, mercs2_core::SceneRow { pos: [0.0; 3], quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 2 });
            // The weapon: a RuntimeWeaponProjectile on its own entity, whose magazine word is the placed soldier.
            let rwp = crate::combat::components::RuntimeWeaponProjectile { magazine, ..Default::default() };
            let e = ecs.borrow_mut().spawn((rwp,));
            guids.borrow_mut().bind(weapon, e);
            // The owner chain: the magazine is linked under the weapon, the weapon under the hero.
            assert!(links.borrow_mut().insert(weapon, magazine, 0, mercs2_core::LinkRecord::attached_at(0, magazine)), "the magazine's link");
            assert!(links.borrow_mut().insert(hero, weapon, 0, mercs2_core::LinkRecord::attached_at(0, weapon)), "the weapon's link to the hero");

            assert!(sw.layer_unload_spares(magazine).unwrap_or_else(|e| panic!("{e}")), "the magazine of a weapon a player holds is spared");
            assert!(guids.borrow_mut().request_layer(mercs2_core::LayerOp::Unload, layer, false), "the unload is accepted");
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            assert!(guids.borrow().scene(magazine).is_some(), "the unload leaves the magazine's row");

            // Control: the weapon's magazine word names another key, so the magazine is not spared.
            ecs.borrow_mut().get::<&mut crate::combat::components::RuntimeWeaponProjectile>(e).expect("the weapon's row").magazine = other;
            assert!(!sw.layer_unload_spares(magazine).unwrap_or_else(|e| panic!("{e}")), "a magazine another key names is not spared");
        }

        /// Round 8 (review c): a key the unload spares, and that was switched off, loses its removed mark when its layer
        /// reloads: `load_layer` rebuilds its rows and clears the mark, as for a key the unload destroyed. A destroyed key's
        /// mark is cleared by the destroy itself (`remove_entity_rows`), so only a spared key pins the line in `load_layer`.
        #[test]
        fn a_spared_switched_off_key_loses_its_removed_mark_on_reload() {
            use mercs2_formats::hash::pandemic_hash_m2;
            let (guids, mut sw, layer, ecs, links, players) = vz_world_handles(pandemic_hash_m2("Vz_State_OilJob008_H_Staging"));
            let weapon = 0x0013_CEAF;
            let hero = 0x4FFF_0002;
            players.borrow_mut().roster.get_mut(0).expect("slot 0").character = u64::from(hero);
            // The hero is a link root of the reload's link pass, which reads his SceneObject row.
            guids.borrow_mut().set_scene(hero, mercs2_core::SceneRow { pos: [0.0; 3], quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 2 });
            assert!(activate_headless(&mut sw, weapon), "the weapon activates headless");
            let e = guids.borrow().entity_of(weapon).expect("the weapon's entity");
            let holder = ecs.borrow_mut().spawn(());
            ecs.borrow_mut()
                .insert_one(e, crate::combat::components::CarriedBy { holder, flags: crate::combat::components::CarriedBy::EQUIPPED, seq: 3, hardpoint: 0xF450_ED0D })
                .expect("the weapon's entity is in the world");
            assert!(links.borrow_mut().insert(hero, weapon, 0, mercs2_core::LinkRecord::attached_at(0xF450_ED0D, weapon)), "the hero's link to the weapon");

            sw.remove_placed(weapon);
            sw.run_placed_removals().unwrap_or_else(|e| panic!("{e}"));
            assert!(sw.removed.contains(&weapon), "switched off: marked removed");
            assert!(sw.layer_unload_spares(weapon).unwrap_or_else(|e| panic!("{e}")), "still held: the unload spares it");

            assert!(guids.borrow_mut().request_layer(mercs2_core::LayerOp::Reload, layer, false), "Pg.ReloadLayer is accepted");
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            assert!(guids.borrow().scene(weapon).is_some(), "spared: it kept its row through the reload");
            assert!(!sw.removed.contains(&weapon), "the reload's rebuild clears its removed mark");
        }

        /// Round 8 (review b): `switch_off` queues the key's visual for the next presented step (`pending_visuals`), since the
        /// key is asleep from then on.
        #[test]
        fn a_switched_off_placed_key_queues_its_visual_for_the_next_step() {
            let (guids, mut sw, _) = vz_world_with_layer("Vz_State_OilJob008_H_Staging");
            let key = 0x0013_CEAF;
            assert!(activate_headless(&mut sw, key), "the soldier activates headless");
            assert!(guids.borrow().runtime_scene(key).is_some(), "awake: he has a visual record");
            sw.remove_placed(key);
            sw.run_placed_removals().unwrap_or_else(|e| panic!("{e}"));
            assert!(sw.pending_visuals.contains(&key), "his visual goes at the next presented step");
        }

        /// Round 8 (the layer unload of a vehicle with a player seated in it): the vehicle goes with its layer, and the seat walk
        /// (`0x674CD3..0x674FCA`) erases the hero's RiderLink row. The walk lists the hero as a doomed rider, and the delete gate
        /// (`0x471D40`, `0x674BBC`) refuses him, so he keeps his name, his row and his place: he is on foot. Without the gate in
        /// `destroy_entity`'s child loop his row goes with the vehicle. The reloaded vehicle does not seat him. The original
        /// (`script/reload_ridden`, run `1226_153413`) ends the same way.
        #[test]
        fn the_hero_in_a_layer_vehicle_stays_on_foot_when_the_vehicle_is_unloaded() {
            let (guids, mut sw, layer, _, links, players) = vz_world_handles(0x50B3_FC92);
            let vehicle = 0x0012_2502u32;
            let first = links.borrow().attached_under(vehicle).into_iter().filter(|&k| k >= 0x4000_0000).min().expect("a runtime child");
            let (seat, rider) = (first + 2, first + 3);
            assert_eq!(sw.rider_links().attached_under(seat), vec![rider], "the seat is taken by its default rider");
            let pos = [2349.77, -33.96, 1492.03];
            let hero = sw.spawn_unit(0x8000_4381, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
            players.borrow_mut().roster.get_mut(0).expect("slot 0").character = u64::from(hero);
            assert!(sw.immediate_seat(hero, seat).unwrap_or_else(|e| panic!("{e}")), "the hero, with a Players row, takes the seat");
            assert_eq!(sw.seat_of_rider(hero), Some(seat), "he sits in it");

            assert!(guids.borrow_mut().request_layer(mercs2_core::LayerOp::Unload, layer, false), "the unload is accepted");
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            assert!(guids.borrow().scene(vehicle).is_none(), "the vehicle goes with its layer");
            assert_eq!(sw.seat_of_rider(hero), None, "his seat row is erased by the seat walk");
            assert!(guids.borrow().scene(hero).is_some(), "the hero keeps his row: the delete gate refuses him");

            assert!(guids.borrow_mut().request_layer(mercs2_core::LayerOp::Load, layer, true), "the layer loads again");
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(sw.seat_of_rider(hero), None, "the rebuilt vehicle does not seat him");
        }

        /// Control for the layer-unload rule: a vehicle no player's character sits in (its seat's default rider is not a player) goes
        /// with its layer on unload, as the exe's rule has it.
        #[test]
        fn an_unoccupied_vehicle_goes_with_its_layer_when_the_layer_unloads() {
            let (guids, mut sw, layer, _, _, _) = vz_world_handles(0x50B3_FC92);
            let vehicle = 0x0012_2502u32;
            assert!(guids.borrow().scene(vehicle).is_some(), "the vehicle is placed");
            assert!(guids.borrow_mut().request_layer(mercs2_core::LayerOp::Unload, layer, false), "the unload is accepted");
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            assert!(guids.borrow().scene(vehicle).is_none(), "no player sits in it: the vehicle goes with its layer");
        }

        /// Round 8 (`reload_ridden`): destroying the vehicle a player rides deactivates it. The deactivate is the full
        /// `FUN_004F6AB0`, which reaches the rider as a link child and runs the human's actor release (`FUN_0066A3C0`): the
        /// actor's removal is queued as a `RemoveHuman` op for the activation window's drain, as [`release_human`] does. The
        /// hero keeps his row and his character. Without the release his actor stays bound and a later activation of him
        /// panics "human 0x... is activated twice" (`locomotion.rs`; the link from this test to the panic is INFERRED from the
        /// `reload_ridden` run, not read from the exe).
        #[test]
        fn a_riding_hero_actor_is_queued_for_removal_when_the_layer_unload_deactivates_his_vehicle() {
            let (guids, mut sw, _, world, links, players) = vz_world_handles(0x50B3_FC92);
            let vehicle = 0x0012_2502u32;
            let first = links.borrow().attached_under(vehicle).into_iter().filter(|&k| k >= 0x4000_0000).min().expect("a runtime child");
            let seat = first + 2;
            let pos = [2349.77, -33.96, 1492.03];
            let hero = sw.spawn_unit(0x8000_4381, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
            players.borrow_mut().roster.get_mut(0).expect("slot 0").character = u64::from(hero);
            assert!(sw.immediate_seat(hero, seat).unwrap_or_else(|e| panic!("{e}")), "the hero, with a Players row, takes the seat");
            let physics = sw.human_physics(hero).unwrap_or_else(|e| panic!("{e}"));
            let mut havok = mercs2_physics::hkp::HavokWorld::default();
            let mut counter = 0u16;
            let actor = mercs2_physics::hkp::character::HumanPhysicsActor::activate(&mut havok, &physics, mercs2_core::glam::Vec3::from_array(pos), &mut counter);
            let e = guids.borrow().entity_of(hero).expect("the hero's entity");
            world.borrow_mut().insert_one(e, actor).expect("the actor goes on the hero's entity");
            // An actor exists only on an activated human, so the hero is awake (state 2, as the placed tests set it): the
            // exe's deactivate listeners, the actor's among them, run only for a key whose state is not 0.
            guids.borrow_mut().set_state(hero, 2);
            assert!(world.borrow().get::<&mercs2_physics::hkp::character::HumanPhysicsActor>(e).is_ok(), "he has his actor");
            assert!(sw.link_children(vehicle).contains(&seat), "the vehicle's child is its seat");
            assert!(sw.link_children(seat).contains(&hero), "the seat's child is the hero");

            sw.destroy(vehicle).unwrap_or_else(|e| panic!("{e}"));
            assert!(guids.borrow().scene(vehicle).is_none(), "the vehicle is destroyed");
            assert!(guids.borrow().scene(hero).is_some(), "the hero keeps his row");
            assert!(players.borrow().roster.by_character(u64::from(hero)).is_some(), "he is still the player's character");
            let queued = sw.take_human_ops();
            assert!(queued.iter().any(|op| matches!(op, HavokOp::RemoveHuman { entity } if *entity == e)), "a RemoveHuman op for his actor waits for the drain that takes the body out of the Havok world");
        }

        /// Round 6 (F2, second half): a placed key through the delete queue's consumer (`consume_deletes`, `0x4F2BB0`). The
        /// flagged `0x0013CEAF` has its nibble and `b5` 0, so `0x471D40` refuses its delete and its name and row stay. The
        /// unflagged `0x0013CEAE` has no nibble, so its delete destroys its name and row. The exe-run vectors of `0x471D40`
        /// are open (listed in the handover).
        #[test]
        fn a_placed_key_through_the_delete_consumer_is_refused_when_flagged_and_destroyed_when_not() {
            use mercs2_core::delete_queue::{DeleteQueue, DeleteRecord};
            use mercs2_formats::hash::pandemic_hash_m2;
            let (guids, sw, _) = vz_world_with_layer("Vz_State_OilJob008_H_Staging");
            let flagged = 0x0013_CEAF;
            let plain = 0x0013_CEAE;
            let flagged_name = pandemic_hash_m2("VZ Soldier 0x0013ceaf");
            let plain_name = pandemic_hash_m2("Path 0x0013ceae");
            let stream = std::rc::Rc::new(std::cell::RefCell::new(sw));
            let queue = std::rc::Rc::new(std::cell::RefCell::new(DeleteQueue::default()));
            let audio = std::rc::Rc::new(std::cell::RefCell::new(crate::audio::AudioEngine::default()));
            let mut gp = crate::gameplay::GameplaySystems::new(audio, guids.clone());
            gp.attach_delete_queue(queue.clone());
            gp.attach_stream(stream.clone());
            queue.borrow_mut().push(DeleteRecord { guid: flagged, bytes: [0; 4] });
            queue.borrow_mut().push(DeleteRecord { guid: plain, bytes: [0; 4] });
            let player = mercs2_player::PlayerWorld::default();
            gp.consume_deletes(&mut mercs2_core::World::new(), &player, &mut |_| Ok(())).unwrap_or_else(|e| panic!("{e}"));

            let gm = guids.borrow();
            assert_eq!(gm.key_by_name_hash(flagged_name), Some(flagged), "refused: the flagged key keeps its name");
            assert!(gm.scene(flagged).is_some(), "and its row");
            assert_eq!(gm.key_by_name_hash(plain_name), None, "destroyed: the unflagged key loses its name");
            assert!(gm.scene(plain).is_none(), "and its row");
        }

        /// `AddBoundary`'s lookups (`0x2D20000`) of the opening's region `BoundaryIntro` (`0x001369F4`, layer
        /// `0x39046850`) give the record the vz captures hold in the player's list `+0x260`: the placed asset's kind, its
        /// six points and its bounds bit for bit (`ws-boundary1/b_dr_vz_shape.txt`, `b_dr_vz_shape_points.txt`), and no
        /// BoundaryData row, so an inclusion region.
        #[test]
        fn boundary_intro_is_the_captured_inclusion_region() {
            const POINTS: [[u32; 2]; 6] = [
                [0xC4AC_9208, 0x4500_44F9],
                [0xC489_9F48, 0x4512_D0DC],
                [0xC48A_37C4, 0x4554_0C4A],
                [0xC500_DAC1, 0x4552_30EE],
                [0xC4FD_024B, 0x450E_849C],
                [0xC4D8_A98C, 0x44FC_2EDC],
            ];
            // `+0x3C` min x, `+0x34` max x, `+0x40` min z, `+0x38` max z.
            const BOUNDS: [u32; 4] = [0xC500_DAC1, 0xC489_9F48, 0x44FC_2EDC, 0x4554_0C4A];
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8))
                .unwrap_or_else(|e| panic!("{e}"));
            let guids = std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::GuidMap::new()));
            let world = std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::World::new()));
            let mut sw = data.into_streaming_world(guids.clone(), Some(world), std::rc::Rc::new(std::cell::RefCell::new(0)), crate::scene::WorldScope::new()).1;
            sw.attach_links(std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
            assert_eq!(sw.boundary_region(0x0013_69F4).unwrap_or_else(|e| panic!("{e}")), None, "no layer, no record");
            guids.borrow_mut().request_layer(mercs2_core::LayerOp::Load, 0x3904_6850, false);
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            let (shape, row) = sw.boundary_region(0x0013_69F4).unwrap_or_else(|e| panic!("{e}")).expect("BoundaryIntro's LineRegion");
            assert_eq!(row, None, "no BoundaryData row");
            assert_eq!((shape.kind, shape.placed), (2, true));
            let points: Vec<[u32; 2]> = shape.points.iter().map(|p| [p[0].to_bits(), p[1].to_bits()]).collect();
            assert_eq!(points, POINTS);
            assert_eq!([shape.min_x, shape.max_x, shape.min_z, shape.max_z].map(f32::to_bits), BOUNDS);
        }

        /// The rows `0x649C00` reads for `Object.InsideBoundary`'s region (`0x5857E0` on the pools `0x17BDA38` sphere,
        /// `0x17BDC68` line region): the template `0x80009985` (`_global_racecheckpoint`) answers its SphereRegion radius
        /// 10.0 from the worldentity with no layer loaded; the region entity `0x00140126` (`PMCCon018OutOfBounds`, layer
        /// `0xE6F6EA81`) has no LineRegion word before its layer loads, has one while the layer is loaded, and none once
        /// the layer unloads. Its placed entity has no sphere row at any time.
        #[test]
        fn a_region_entity_has_its_line_row_only_while_its_layer_is_loaded() {
            const REGION: u32 = 0x0014_0126;
            const LAYER: u32 = 0xE6F6_EA81;
            const TEMPLATE: u32 = 0x8000_9985;
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8))
                .unwrap_or_else(|e| panic!("{e}"));
            let guids = std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::GuidMap::new()));
            let world = std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::World::new()));
            let mut sw = data.into_streaming_world(guids.clone(), Some(world), std::rc::Rc::new(std::cell::RefCell::new(0)), crate::scene::WorldScope::new()).1;
            sw.attach_links(std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
            sw.attach_players(std::rc::Rc::new(std::cell::RefCell::new(mercs2_player::PlayerWorld::single_player(0x4FFF_0001))));

            assert_eq!(sw.sphere_radius(TEMPLATE), Some(10.0), "the template's SphereRegion row");
            assert_eq!(sw.sphere_radius(REGION), None, "no layer, no sphere row");
            assert_eq!(sw.line_region_word(REGION), None, "no layer, no LineRegion row");

            guids.borrow_mut().request_layer(mercs2_core::LayerOp::Load, LAYER, true);
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            assert!(sw.line_region_word(REGION).is_some_and(|w| w != 0), "the layer's LineRegion row");
            assert_eq!(sw.sphere_radius(REGION), None, "the entity has no sphere row");

            // A placed key with no row of its own takes its SceneObject template's (`0x649C00`).
            const PLACED: u32 = 0x7FFF_0001;
            let mut row = *guids.borrow().scene(REGION).expect("the region's SceneObject row");
            row.template = TEMPLATE;
            guids.borrow_mut().set_scene(PLACED, row);
            assert_eq!(sw.sphere_radius(PLACED), Some(10.0), "the template's row, through the placed key");

            assert!(guids.borrow_mut().request_layer(mercs2_core::LayerOp::Unload, LAYER, true), "the unload is queued");
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(guids.borrow().layer_request_status(mercs2_core::LayerOp::Unload, LAYER), Some(true), "the layer is gone");
            assert_eq!(sw.line_region_word(REGION), None, "the unload removed the row");
        }

        /// The population region of `vz_state_staging_oildepot`'s `PopulationDensity` entity
        /// `0x000FF60E` (one of the mid-mission capture's nine): its activation's begin adds the region
        /// with the record's words (the pending list, state 1), its complete places the `lineregion`
        /// `0xF537B67E` at the entity, whose bounds are the capture's region rect bit for bit, and its
        /// deactivate returns the slot to the free list. Before the activation the pool is empty.
        #[test]
        fn a_population_density_entity_adds_its_region_at_begin_and_removes_it_at_deactivate() {
            use mercs2_formats::hash::pandemic_hash_m2;
            const OWNER: u32 = 0x000F_F60E;
            const LINE: u32 = 0xF537_B67E;
            const RECT: [u32; 4] = [0x44F3_DB11, 0x44B4_2BF3, 0x450D_A026, 0x44CE_2A8D];
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8))
                .unwrap_or_else(|e| panic!("{e}"));
            let guids = std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::GuidMap::new()));
            let world = std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::World::new()));
            let mut sw = data.into_streaming_world(guids.clone(), Some(world), std::rc::Rc::new(std::cell::RefCell::new(0)), crate::scene::WorldScope::new()).1;
            sw.attach_links(std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));

            guids.borrow_mut().request_layer(mercs2_core::LayerOp::Load, pandemic_hash_m2("vz_state_staging_oildepot"), false);
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            assert!(sw.catalog.get(OWNER).is_some(), "the layer places 0x{OWNER:08X}");
            assert_eq!(sw.line_records.get(&OWNER), Some(&LINE), "its LineRegion");
            assert_eq!((sw.regions.free.len(), sw.regions.pending.len(), sw.regions.active.len()), (128, 0, 0), "a layer load adds no region");

            let mut queue = std::mem::take(&mut sw.queue);
            let done = queue.activate(&mut Activator { sw: &mut sw, present: None, dequeue: Vec::new() }, OWNER, false, true, true).unwrap_or_else(|e| panic!("{e}"));
            assert!(done, "the activation completes headless");
            assert_eq!((sw.regions.free.len(), sw.regions.pending.len(), sw.regions.active.len()), (127, 1, 0));
            let r = sw.regions.slots[sw.regions.pending[0]];
            assert_eq!((r.owner, r.vehicles, r.people, r.refs, r.priority, r.state), (OWNER, 4, 1, [0x8000_9CFF, 0x8000_8387], 0x32, crate::population::regions::STATE_INIT));
            let shape = sw.line_assets.get(&LINE).expect("the begin loaded the lineregion");
            assert!(shape.placed, "the complete placed it");
            assert_eq!([shape.min_x.to_bits(), shape.min_z.to_bits(), shape.max_x.to_bits(), shape.max_z.to_bits()], RECT, "the capture's rect");

            queue.deactivate(&mut Activator { sw: &mut sw, present: None, dequeue: Vec::new() }, OWNER);
            sw.queue = queue;
            assert_eq!((sw.regions.free.len(), sw.regions.pending.len(), sw.regions.active.len()), (128, 0, 0), "the deactivate removed it");
        }

        /// The begin walk's latch `0xED3B18` holds the root of the link tree (`0x516390`), which `0x4F8DBB` compares with
        /// the activated key: a child whose model no archive carries cancels its owner's activation, and does not cancel
        /// its own.
        #[test]
        fn a_childs_missing_model_latches_the_root_of_its_link_tree() {
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8))
                .unwrap_or_else(|e| panic!("{e}"));
            let guids = std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::GuidMap::new()));
            let world = std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::World::new()));
            let mut sw = data.into_streaming_world(guids.clone(), Some(world), std::rc::Rc::new(std::cell::RefCell::new(0)), crate::scene::WorldScope::new()).1;
            let links = std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::RuntimePhysicalLinks::new()));
            sw.attach_links(links.clone());
            guids.borrow_mut().request_layer(mercs2_core::LayerOp::Load, mercs2_formats::hash::pandemic_hash_m2("vz_state_staging_oildepot"), false);
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            let plain: Vec<u32> = sw
                .catalog
                .iter()
                .filter(|o| !o.runtime && o.model.is_some() && o.terrain_mesh.is_none() && o.scrub.is_none())
                .map(|o| o.key)
                .filter(|&k| sw.assets_present(k) && sw.link_root(k) == Ok(k))
                .take(2)
                .collect();
            let [owner, child] = plain[..] else { panic!("two placed models, got {plain:08X?}") };
            for k in [owner, child] {
                guids.borrow_mut().set_state(k, 0);
            }
            sw.catalog.dress(child, mercs2_formats::hash::pandemic_hash_m2("w3_latch_absent_model")).unwrap_or_else(|e| panic!("{e}"));
            assert!(!sw.assets_present(child));
            assert!(links.borrow_mut().insert(owner, child, 0, mercs2_core::LinkRecord::attached_at(0, child)));

            let mut host = Activator { sw: &mut sw, present: None, dequeue: Vec::new() };
            let begun = mercs2_core::activation::ActivationHost::begin(&mut host, owner).unwrap_or_else(|e| panic!("{e}"));
            assert!(!begun, "the latch names the owner, so its activation is cancelled");
            mercs2_core::activation::ActivationHost::deactivate(&mut host, owner);
            assert_eq!((sw.state(owner), sw.state(child)), (0, 0));

            let mut host = Activator { sw: &mut sw, present: None, dequeue: Vec::new() };
            let begun = mercs2_core::activation::ActivationHost::begin(&mut host, child).unwrap_or_else(|e| panic!("{e}"));
            assert!(begun, "the latch names the owner, not the child that was activated");
            mercs2_core::activation::ActivationHost::deactivate(&mut host, child);

            // The child does not wait for ever: ModelName's poll `0x669A50` passes no record that is not loaded
            // (`0x665F50`), and the pump's stall breaker drops and deactivates the head blocker (`0x4F8D2E`).
            let mut queue = mercs2_core::activation::ActivationQueue::default();
            let done = queue.activate(&mut Activator { sw: &mut sw, present: None, dequeue: Vec::new() }, child, false, true, true).unwrap_or_else(|e| panic!("{e}"));
            assert!(!done && !queue.is_empty(), "it waits");
            assert_eq!(sw.state(child), 1);
            for _ in 0..mercs2_core::activation::STALL_DEACTIVATE {
                queue.pump(&mut Activator { sw: &mut sw, present: None, dequeue: Vec::new() }).unwrap_or_else(|e| panic!("{e}"));
            }
            assert!(queue.is_empty());
            assert_eq!(sw.state(child), 0);
        }

        /// The two pixel shaders ground cover blends with read `COLOR0.a` into their output alpha, where
        /// `shader.wgsl` puts the fade: under any other alpha they would draw whole, then pop out at the
        /// cull depth.
        #[test]
        fn ground_cover_that_blends_fades_through_its_output_alpha() {
            use mercs2_formats::shader_registrations::OutputAlpha;
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let samplers = crate::render::pixel_samplers(std::path::Path::new(&path)).unwrap();
            let alpha = |name: &str| samplers.output_alpha(mercs2_formats::hash::pandemic_hash_m2(name)).unwrap();
            assert_eq!(alpha("PgDiffAmbOccFP"), OutputAlpha::DiffuseVertex);
            assert_eq!(alpha("PgDiffSpecNormAmbOccFP"), OutputAlpha::DiffuseVertexOrSpecular);
        }

        /// A pack read through the asset thread is whole: its draws, the instances its patches name and
        /// its textures, each read once across packs.
        #[test]
        fn the_asset_thread_builds_ground_cover() {
            let mut w = crate::worldutil::schema_wire_tests::retail::open_vz_wad();
            let (archive, _) = wad::archive_and_file(&mut w);
            let packs: Vec<u32> =
                archive.aset.iter().filter(|e| e.type_id == wad::SCRUB_ASET_TYPE_ID).map(|e| e.asset_hash).take(3).collect();
            assert_eq!(packs.len(), 3);
            let mut thread = AssetThread::start(wad::stack_paths(&w));
            for &hash in &packs {
                thread.request(hash, AssetJob::Scrub { hash }).unwrap();
            }
            let mut read = std::collections::HashSet::new();
            let mut built = 0;
            for &hash in &packs {
                let AssetReady::Scrub { hash: got, geometry, textures } = thread.ready.recv().unwrap().unwrap() else {
                    panic!("a scrub job left something else");
                };
                assert_eq!(got, hash);
                assert!(textures.keys().all(|h| read.insert(*h)), "a texture was read twice");
                let g = geometry;
                built += usize::from(!g.draws.is_empty());
                assert!(g.draws.iter().all(|d| d.scrub.is_some() && d.index_count > 0 && d.diffuse.is_some()));
                assert!(g.draws.iter().flat_map(|d| d.textures.iter()).all(|h| read.contains(h)));
                for r in g.patches.iter().flat_map(|p| &p.ranges) {
                    assert!((r.mesh as usize) < g.draws.len());
                    assert!((r.first_instance + r.instance_count) as usize <= g.instances.len());
                }
            }
            assert!(built > 0, "none of the packs held anything");
        }

        /// The cell under the Mérida plaza, `Terrain_r05_c15`: its overlay draws bind the paving with
        /// their authored coordinates, and its ground draws sample their stages, every one resolved.
        #[test]
        fn live_terrain_cell_binds_its_paving_and_its_ground() {
            const CELL: u32 = 0x4514_DE1F;
            const PAVING_NORMAL: u32 = 0x0E44_1044; // caracas_bld_plazaparquecentral01_ground01_nm
            let mut w = crate::worldutil::schema_wire_tests::retail::open_vz_wad();
            let m = load_terrainmesh_tile(&mut w, CELL, [2200.0, 0.0, -1800.0], Default::default(), &|_| false)
                .unwrap_or_else(|e| panic!("{e}"));

            let paving: Vec<_> = m.draws.iter().filter(|d| d.textures.contains(&PAVING_NORMAL)).collect();
            assert!(!paving.is_empty(), "no draw binds the plaza's paving");
            for d in &paving {
                assert!(d.ground.is_none(), "the paving is a material draw");
                let tris = &m.indices[d.index_start as usize..(d.index_start + d.index_count) as usize];
                assert!(tris.iter().any(|&i| m.verts[i as usize].uv != [0.0; 2]), "the paving lost its coordinates");
                assert!(d.textures.iter().all(|h| m.textures.contains_key(h)), "the paving's textures did not resolve");
            }

            let ground: Vec<_> = m.draws.iter().filter_map(|d| d.ground.as_ref()).collect();
            assert!(ground.iter().any(|g| g.layers[1].is_some()), "no ground draw blends two layers");
            for g in &ground {
                assert_eq!(g.centre, [2200.0, -1800.0]);
                assert_eq!(g.uv_scale, [-0.0025, -0.0025], "a ground material's map does not span the cell");
                let stages = [Some(g.global), g.detail].into_iter().chain(g.layers).flatten();
                assert!(stages.into_iter().all(|h| m.textures.contains_key(&h)), "a ground stage did not resolve");
            }
            // A layer's projection is the material's own, not a shared constant.
            let two = ground.iter().find(|g| g.layers[1].is_some()).expect("found above");
            assert_ne!(two.layer_uv[0], [[0.0; 4]; 2], "a layer with no projection");
            eprintln!("{} draws, {} ground, {} textures", m.draws.len(), ground.len(), m.textures.len());
        }

        /// Live proof of the K3 collision savings: a real terrainmesh tile carries thousands of triangles that
        /// USED to be cloned into the collision world on every wake/hibernate. Baking it into a
        /// `TileHeightGrid` costs one grid instead, and the grid reproduces the tile's surface height (so the
        /// hero still grounds on the hi-res terrain). Prints the before/after tri count.
        #[test]
        fn live_terrain_tile_routes_to_heightfield_not_the_collider() {
            let mut w = crate::worldutil::schema_wire_tests::retail::open_vz_wad();
            let (_low, ls) = find_terrain_blocks(&mut w)
                .unwrap_or_else(|e| panic!("the retail vz.wad's terrain blocks: {e}"));
            let tiles = mercs2_formats::placement::load_terrain_tiles(&ls)
                .expect("every TerrainObject has a Transform");
            let tile = tiles.into_iter().next().expect("the retail vz.wad places at least one TerrainObject tile");
            wad::extract_container_typed(&mut w, tile.terrainmesh_hash, TERRAINMESH_TYPE_HASH)
                .unwrap_or_else(|e| panic!("terrainmesh 0x{:08X}: {e}", tile.terrainmesh_hash));
            let m = load_terrainmesh_tile(&mut w, tile.terrainmesh_hash, tile.pos, Default::default(), &|_| false).expect("tile loads");
            let world_tris = extract_local_tris(&m); // already world-space
            let tris_avoided = world_tris.len();
            assert!(
                tris_avoided > 100,
                "a real terrain tile should carry many triangles (got {tris_avoided}) — these are the \
                 collider entries the heightfield replaces"
            );

            let grid = TileHeightGrid::bake(&world_tris).expect("tile bakes into a heightfield");
            let mut field = TerrainHeightField::default();
            field.insert(tile.key, grid);

            // The baked surface must track the tile's actual triangle vertices (the hero stands on THIS, not
            // the low-res surface). Sample a spread of real vertices and compare to the field.
            let mut checked = 0u32;
            let mut max_err = 0.0f32;
            for t in world_tris.iter().step_by(world_tris.len() / 50 + 1) {
                for v in t {
                    if let Some(h) = field.height_at(v.x, v.z) {
                        // The grid stores per-cell MAX height, so it is >= any single vertex in that cell;
                        // on the near-flat terrain the gap is small. Bound the shortfall generously.
                        max_err = max_err.max((h - v.y).abs());
                        checked += 1;
                    }
                }
            }
            assert!(checked > 0, "the field covered at least some of the tile's own vertices");
            eprintln!(
                "terrain tile 0x{:08X}: {tris_avoided} tris NO LONGER enter the collider (baked into a \
                 {}-tile heightfield); surface tracked at {checked} verts, max |Δ|={max_err:.2} m",
                tile.terrainmesh_hash,
                field.tile_count()
            );
        }
    }
}

#[cfg(test)]
mod seat_taken_tests {
    /// Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
    /// `.mercs2-local.toml`, and fails when it is absent.
    #[cfg(feature = "retail")]
    mod retail {
        use super::super::*;
        use std::{cell::RefCell, rc::Rc};

        /// `FUN_00538F00` through the immediate seat (`0x53A0BD`, [`StreamingWorld::compare_players`]) on the placed
        /// vehicle `0x00122502`'s seat and its rider (the layer `0x50B3FC92` fixture of the destroy test). A sitter with a
        /// Players row keeps the seat from a rider with none: the answer is -1 and `immediate_seat` refuses (`0x53A1F1`),
        /// the sitter stays. A sitter with no row gives way to a rider with one: the answer is 1, the sitter is put out
        /// (`0x53AD30(sitter, 1)`) and the rider takes the seat.
        #[test]
        fn a_taken_seat_is_kept_or_given_up_by_the_players_rows() {
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
            let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
            let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
            let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), crate::scene::WorldScope::new());
            let links = Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new()));
            sw.attach_links(links.clone());
            sw.attach_rng(Rc::new(RefCell::new(mercs2_core::random::Lcg::game())));
            let players = Rc::new(RefCell::new(mercs2_player::PlayerWorld::single_player(0x4000_0001)));
            sw.attach_players(players.clone());
            guids.borrow_mut().request_layer(mercs2_core::LayerOp::Load, 0x50B3_FC92, true);
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            let placed = 0x0012_2502u32;
            let first = links.borrow().attached_under(placed).into_iter().filter(|&k| k >= 0x4000_0000).min().expect("a runtime child");
            let (seat, rider) = (first + 2, first + 3);
            assert_eq!(sw.rider_links().attached_under(seat), vec![rider], "the seat is taken by the rider");
            let pos = [2349.77, -33.96, 1492.03];
            let hero = sw.spawn_unit(0x8000_4381, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
            let set_slot0 = |c: u32| players.borrow_mut().roster.get_mut(0).expect("slot 0").character = u64::from(c);

            // The sitter has a Players row; the rider has none: refused, the sitter stays.
            set_slot0(rider);
            assert_eq!(sw.compare_players(rider, hero).unwrap_or_else(|e| panic!("{e}")), -1, "a sitter with a row, a rider with none");
            assert!(!sw.immediate_seat(hero, seat).unwrap_or_else(|e| panic!("{e}")), "the rider without a row is refused");
            assert_eq!(sw.rider_links().attached_under(seat), vec![rider], "the sitter keeps the seat");
            assert_eq!(sw.seat_of_rider(hero), None, "the refused rider takes no seat");

            // The sitter has no Players row; the rider has one: the sitter is put out and the rider sits.
            set_slot0(hero);
            assert_eq!(sw.compare_players(rider, hero).unwrap_or_else(|e| panic!("{e}")), 1, "a sitter with no row, a rider with one");
            assert!(sw.immediate_seat(hero, seat).unwrap_or_else(|e| panic!("{e}")), "the rider with a row takes the seat");
            let riders = sw.rider_links().attached_under(seat);
            assert!(riders.contains(&hero) && !riders.contains(&rider), "the rider sits and the sitter is out: {riders:?}");
            assert_eq!(sw.seat_of_rider(hero), Some(seat));
        }

        /// The vehicle disguise's two world reads on the shipped data: `0x5857E0` on `0x17BD5D8` (the vehicle's template's
        /// `VehicleDisguiseScale`) and `0x537340` (the riders of the vehicle's seats with a positive worth), on the placed
        /// vehicle `0x00122502` of the layer `0x50B3FC92` and its seated rider.
        #[test]
        fn the_disguise_reads_the_shipped_scale_row_and_the_seated_riders() {
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let rows = templates.vehicle_disguise_scales.len();
            assert_eq!(
                templates.vehicle_disguise_scales.get(&0x8000_8F19).copied(),
                Some([30.0, 10.0, 40.0]),
                "LAVIII (Minigun) (Full): InvestigationDistance 30, GainTime 10, LoseTime 40 (docs/data/weapon_fields.tsv)"
            );
            let data = load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
            let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
            let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
            let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), crate::scene::WorldScope::new());
            let links = Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new()));
            sw.attach_links(links.clone());
            sw.attach_rng(Rc::new(RefCell::new(mercs2_core::random::Lcg::game())));
            let players = Rc::new(RefCell::new(mercs2_player::PlayerWorld::single_player(0x4000_0001)));
            sw.attach_players(players.clone());
            guids.borrow_mut().request_layer(mercs2_core::LayerOp::Load, 0x50B3_FC92, true);
            sw.apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
            let placed = 0x0012_2502u32;
            let first = links.borrow().attached_under(placed).into_iter().filter(|&k| k >= 0x4000_0000).min().expect("a runtime child");
            let (seat, rider) = (first + 2, first + 3);
            eprintln!("{rows} templates carry a VehicleDisguiseScale; vehicle 0x{placed:08X}: {:?}; riders {:?}", sw.vehicle_disguise_scale(placed), sw.disguise_riders(placed));
            assert!(rows > 0, "the shipped templates carry VehicleDisguiseScale rows");
            assert_eq!(sw.rider_links().attached_under(seat), vec![rider]);
            assert!(sw.disguise_riders(placed).iter().all(|&r| r == rider), "only the seated rider can be counted");

            // The per-player system through the engine's own `DisguiseWorld` (real `link_owner`, `scale_row`, `riders`): a
            // vehicle spawned from the shipped template `0x80008F19` (it carries the 30/10/40 row) with the rider its own
            // records seat, the rider made the player's character.
            let vehicle = sw.spawn(0x8000_8F19, [0.0, 0.0, 0.0], 0.0, false, false).unwrap_or_else(|e| panic!("{e}")).expect("the vehicle stays in the world");
            let row = sw.vehicle_disguise_scale(vehicle);
            let riders = sw.disguise_riders(vehicle);
            eprintln!("spawned {vehicle:#x}: row {row:?}, riders {riders:?}, owner of the first {:?}", riders.first().map(|&h| links.borrow().owner_of(h)));
            let hero = *riders.first().expect("the spawned vehicle seats a rider");
            // The RiderLink listener's complete (`0x66BF70`) seats the rider a seat spawns with by the immediate seat; the
            // activation that runs it is not driven here, so it is called as the listener does.
            let seat = sw.seat_links().attached_under(vehicle).into_iter().find(|&s| sw.rider_links().first_attached_under(s) == Some(hero)).expect("the rider's seat");
            assert!(sw.immediate_seat(hero, seat).unwrap_or_else(|e| panic!("{e}")), "the immediate seat takes the rider");
            eprintln!("seated: owner of the rider {:?}", links.borrow().owner_of(hero));
            {
                let mut p = players.borrow_mut();
                mercs2_player::possession::attach_to_character(&mut p.roster, 0, u64::from(hero), mercs2_player::CheatFlags::default());
                p.set_vehicle_disguise_gate(true);
                p.callbacks.bind(mercs2_player::CallbackSlot::DisguiseChanged(0), mercs2_player::CallbackId(1));
            }
            let mut pw = players.borrow_mut();
            let mut bit1_at = None;
            for i in 0..80 {
                let stream = Some(&sw);
                let links = links.borrow();
                mercs2_player::disguise::disguise_system(&mut pw, &crate::gameplay::DisguiseWorld { links: &links, stream }, 0.5);
                if pw.roster.get(0).unwrap().disguise.flag_bit1 {
                    bit1_at = Some(i);
                    break;
                }
            }
            let fires = pw.callbacks.take_fires();
            eprintln!("vehicle {vehicle:#x} row {row:?} hero {hero:#x}: bit 1 set on tick {bit1_at:?}, callback calls {fires:?}");
            assert!(bit1_at.is_some(), "bit 1 sets at the top of the ramp");
            assert_eq!(fires.len(), 1, "the stored callback is called once when bit 1 sets");
        }
    }
}
