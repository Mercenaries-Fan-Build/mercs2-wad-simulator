//! The library against the retail game, through the C interface an Unreal plugin calls.
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails when it is absent.

use mercs2_ue::data::{self, Placement, Section, Vertex};
use mercs2_ue::ffi;
use mercs2_ue::space;
use std::ffi::{CStr, CString};

/// The retail `vz.wad` path, from the repo-root `.mercs2-local.toml` and nowhere else.
fn vz_wad_path() -> String {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string()
}

fn last_error() -> String {
    unsafe { CStr::from_ptr(ffi::m2ue_last_error()) }.to_string_lossy().into_owned()
}

/// The game opened through the C interface, closed on drop.
struct Game(*mut data::Game);

impl Game {
    fn open() -> Game {
        let path = CString::new(vz_wad_path()).unwrap();
        let g = unsafe { ffi::m2ue_open(path.as_ptr()) };
        assert!(!g.is_null(), "m2ue_open: {}", last_error());
        Game(g)
    }

    fn mesh(&self, hash: u32, terrain: bool) -> Mesh {
        let m = unsafe { if terrain { ffi::m2ue_terrain_cell_load(self.0, hash) } else { ffi::m2ue_model_load(self.0, hash) } };
        assert!(!m.is_null(), "0x{hash:08X}: {}", last_error());
        Mesh(m)
    }

    fn stand_in(&self, hash: u32) -> Mesh {
        let m = unsafe { ffi::m2ue_stand_in_load(self.0, hash) };
        assert!(!m.is_null(), "stand-in 0x{hash:08X}: {}", last_error());
        Mesh(m)
    }

    fn placements(&self, layer: u32) -> Vec<Placement> {
        let l = unsafe { ffi::m2ue_layer_load(self.0, layer) };
        assert!(!l.is_null(), "layer 0x{layer:08X}: {}", last_error());
        let mut n = 0usize;
        let p = unsafe { ffi::m2ue_layer_placements(l, &mut n) };
        let out = if n == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(p, n) }.to_vec() };
        unsafe { ffi::m2ue_layer_free(l) };
        out
    }

    /// Every layer with the base name of the block that ships it.
    fn layers(&self) -> Vec<(data::LayerInfo, String)> {
        let l = unsafe { ffi::m2ue_layers(self.0) };
        assert!(!l.is_null(), "m2ue_layers: {}", last_error());
        let mut n = 0usize;
        let p = unsafe { ffi::m2ue_layers_infos(l, &mut n) };
        let infos = if n == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(p, n) }.to_vec() };
        let out = infos
            .into_iter()
            .enumerate()
            .map(|(i, info)| {
                let block = unsafe { ffi::m2ue_layers_block(l, i) };
                assert!(!block.is_null(), "layer {i}: {}", last_error());
                (info, unsafe { CStr::from_ptr(block) }.to_string_lossy().into_owned())
            })
            .collect();
        assert!(unsafe { ffi::m2ue_layers_block(l, n) }.is_null(), "a block name past the list");
        unsafe { ffi::m2ue_layers_free(l) };
        out
    }
}

impl Drop for Game {
    fn drop(&mut self) {
        unsafe { ffi::m2ue_close(self.0) }
    }
}

/// A mesh from the C interface, freed on drop.
struct Mesh(*mut data::Mesh);

impl Mesh {
    fn vertices(&self) -> &[Vertex] {
        let mut n = 0usize;
        let p = unsafe { ffi::m2ue_mesh_vertices(self.0, &mut n) };
        if n == 0 { &[] } else { unsafe { std::slice::from_raw_parts(p, n) } }
    }

    fn indices(&self) -> &[u32] {
        let mut n = 0usize;
        let p = unsafe { ffi::m2ue_mesh_indices(self.0, &mut n) };
        if n == 0 { &[] } else { unsafe { std::slice::from_raw_parts(p, n) } }
    }

    fn sections(&self) -> &[Section] {
        let mut n = 0usize;
        let p = unsafe { ffi::m2ue_mesh_sections(self.0, &mut n) };
        if n == 0 { &[] } else { unsafe { std::slice::from_raw_parts(p, n) } }
    }
}

impl Drop for Mesh {
    fn drop(&mut self) {
        unsafe { ffi::m2ue_mesh_free(self.0) }
    }
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Of the triangles with area and a normal: how many have `cross(b - a, c - a)` opposing the summed
/// vertex normals (Unreal's front face), and how many there are.
fn front_facing(m: &Mesh) -> (usize, usize) {
    let (v, mut opposing, mut total) = (m.vertices(), 0usize, 0usize);
    for t in m.indices().as_chunks::<3>().0 {
        let [a, b, c] = [v[t[0] as usize], v[t[1] as usize], v[t[2] as usize]];
        let face = cross(sub(b.position, a.position), sub(c.position, a.position));
        let normal = [0, 1, 2].map(|k| a.normal[k] + b.normal[k] + c.normal[k]);
        let d = dot(face, normal);
        if d == 0.0 {
            continue;
        }
        total += 1;
        if d < 0.0 {
            opposing += 1;
        }
    }
    (opposing, total)
}

const MODELS: [&str; 4] = ["pmcoutpost_interior_hq", "ch_veh_tank_ztz98", "pmc_hum_mattias", "global_moneylargea"];

#[test]
fn model_triangles_face_the_way_unreal_draws() {
    let game = Game::open();
    for name in MODELS {
        let m = game.mesh(data::hash(name), false);
        let (opposing, total) = front_facing(&m);
        println!("{name}: {opposing} of {total} triangles front-facing for Unreal");
        assert!(total > 0, "{name}: no triangle has area and a normal");
        assert!(opposing * 100 >= total * 95, "{name}: only {opposing} of {total} triangles face the way Unreal draws");
    }
}

#[test]
fn a_model_matches_the_engines_own_assembly() {
    let game = Game::open();
    let mut wad = mercs2_engine::wad::open(&vz_wad_path()).unwrap();
    for name in MODELS {
        let hash = data::hash(name);
        let m = game.mesh(hash, false);
        let native = mercs2_engine::model::Model::load(&mut wad, hash).unwrap_or_else(|e| panic!("{name}: {e}"));
        let (verts, indices, draws, stats) = native.flatten();
        assert_eq!((m.vertices().len(), m.indices().len(), m.sections().len()), (verts.len(), indices.len(), draws.len()), "{name}");
        assert_eq!(unsafe { ffi::m2ue_mesh_lod_count(m.0) }, native.lod_count(), "{name}");
        // A vertex every one of whose bones rests at identity is only converted, bit for bit.
        const IDENT: [[f32; 4]; 4] = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
        let palette = stats.skin_data().rest_palette(&verts).unwrap();
        let mut unposed = 0usize;
        for (got, v) in m.vertices().iter().zip(&verts) {
            let rests = (0..4).all(|k| v.weights[k] == 0 || palette[v.joints[k] as usize] == IDENT);
            if rests && v.weights.iter().filter(|&&w| w != 0).count() == 1 {
                assert_eq!(got.position, space::position(v.pos), "{name}");
                unposed += 1;
            }
            assert_eq!(got.uv, v.uv, "{name}");
        }
        println!("{name}: {} vertices, {unposed} resting at identity, {} sections", verts.len(), draws.len());
        for (s, d) in m.sections().iter().zip(&draws) {
            assert_eq!((s.index_start, s.index_count, s.lod_mask, s.node, s.rung), (d.index_start, d.index_count, d.lod_mask, d.node, d.rung), "{name}");
            assert_eq!(&s.textures[..s.texture_count as usize], d.textures.as_slice(), "{name}");
        }
        let (mut lo, mut hi) = ([0.0f32; 3], [0.0f32; 3]);
        assert_eq!(unsafe { ffi::m2ue_mesh_bounds(m.0, lo.as_mut_ptr(), hi.as_mut_ptr()) }, 1);
        assert!((0..3).all(|k| lo[k] <= hi[k]), "{name}: bounds {lo:?}..{hi:?}");
    }
}

/// A Merida house (`0xA1A48E75`, three tiers): each tier's switch distance is the header's reference
/// distance through the selector, and tier 0 has none.
#[test]
fn a_model_gives_its_tier_switch_distances() {
    let game = Game::open();
    let hash = 0xA1A4_8E75;
    let m = game.mesh(hash, false);
    let mut wad = mercs2_engine::wad::open(&vz_wad_path()).unwrap();
    let native = mercs2_engine::model::Model::load(&mut wad, hash).unwrap();
    let header = native.header.expect("the house has a model header");
    assert_eq!(unsafe { ffi::m2ue_mesh_lod_count(m.0) }, 3);
    let mut last = 0.0f32;
    for tier in 1..3u32 {
        let d = unsafe { ffi::m2ue_mesh_lod_switch_distance(m.0, tier) };
        println!("0x{hash:08X}: reference {} m, tier {tier} from {} m", header.lod_distance, d / space::UNITS_PER_METRE);
        let metres = d / space::UNITS_PER_METRE;
        assert_eq!(u32::from(mercs2_engine::render_state::lod_rung(metres * 1.001, header.lod_distance, data::MAIN_VIEW_LOD_FACTOR, 0, 3)), tier);
        assert_eq!(u32::from(mercs2_engine::render_state::lod_rung(metres * 0.999, header.lod_distance, data::MAIN_VIEW_LOD_FACTOR, 0, 3)), tier - 1);
        assert!(d > last);
        last = d;
    }
    assert_eq!(unsafe { ffi::m2ue_mesh_lod_switch_distance(m.0, 0) }, -1.0);
    assert!(last_error().contains("tier 0"), "{}", last_error());
    assert_eq!(unsafe { ffi::m2ue_mesh_lod_switch_distance(m.0, 3) }, -1.0);
}

/// A section's maps are the slots its pixel shader declares a sampler for, as the engine's own
/// `material_slots` reads them: the tank has sections with a normal map and a specular mask, and the
/// maps are always slots 0, 1 and 2 of the section's own textures.
#[test]
fn a_section_names_the_maps_its_shader_samples() {
    let game = Game::open();
    for name in MODELS {
        let m = game.mesh(data::hash(name), false);
        let (mut normal, mut specular, mut emissive) = (0usize, 0usize, 0usize);
        for s in m.sections() {
            let slot = |i: usize| if i < s.texture_count as usize { s.textures[i] } else { 0 };
            assert!(s.diffuse_map == 0 || s.diffuse_map == slot(0), "{name}");
            assert!(s.slot1_map == 0 || s.slot1_map == slot(1), "{name}");
            assert!(s.normal_map == 0 || s.normal_map == slot(2), "{name}");
            match s.slot1_role {
                data::SLOT1_NONE => assert_eq!(s.slot1_map, 0, "{name}"),
                data::SLOT1_SPECULAR => specular += usize::from(s.slot1_map != 0),
                data::SLOT1_EMISSIVE => emissive += usize::from(s.slot1_map != 0),
                r => panic!("{name}: slot 1 role {r}"),
            }
            normal += usize::from(s.normal_map != 0);
        }
        println!("{name}: {} sections, {normal} with a normal map, {specular} with a specular mask, {emissive} with an emissive map", m.sections().len());
    }
    let tank = game.mesh(data::hash("ch_veh_tank_ztz98"), false);
    assert!(tank.sections().iter().any(|s| s.normal_map != 0 && s.slot1_role == data::SLOT1_SPECULAR && s.slot1_map != 0));
}

/// The hall's wreck-free state: the draws retail shows as the entity activates are a strict subset.
#[test]
fn a_destructible_model_marks_what_it_shows_undamaged() {
    let game = Game::open();
    let m = game.mesh(data::hash("ch_veh_tank_ztz98"), false);
    let enabled = m.sections().iter().filter(|s| s.node_enabled == 1).count();
    println!("ch_veh_tank_ztz98: {enabled} of {} sections enabled at activation", m.sections().len());
    assert!(enabled > 0 && enabled < m.sections().len());
}

#[test]
fn a_texture_ships_its_whole_mip_chain() {
    let game = Game::open();
    let m = game.mesh(data::hash("ch_veh_tank_ztz98"), false);
    let hash = m.sections().iter().find(|s| s.texture_count > 0).expect("the tank has a textured section").textures[0];
    let t = unsafe { ffi::m2ue_texture_load(game.0, hash) };
    assert!(!t.is_null(), "texture 0x{hash:08X}: {}", last_error());
    let mut info = ffi::TextureInfo::default();
    assert_eq!(unsafe { ffi::m2ue_texture_info(t, &mut info) }, 1);
    let mut size = 0usize;
    let p = unsafe { ffi::m2ue_texture_data(t, &mut size) };
    assert!(!p.is_null());
    let block = match info.format {
        data::TEXTURE_BC1 => 8,
        data::TEXTURE_BC3 => 16,
        f => panic!("format {f}"),
    };
    let want: usize = (0..info.mip_count)
        .map(|mip| {
            let (w, h) = ((info.width >> mip).max(1), (info.height >> mip).max(1));
            (w.div_ceil(4) * h.div_ceil(4)) as usize * block
        })
        .sum();
    println!("texture 0x{hash:08X}: {}x{} format {} mips {} bytes {size}", info.width, info.height, info.format, info.mip_count);
    assert_eq!(size, want);
    // The decoded top mip is whole and is not one flat colour.
    let mut rgba_size = 0usize;
    let rgba = unsafe { ffi::m2ue_texture_rgba(t, &mut rgba_size) };
    assert_eq!(rgba_size, (info.width * info.height * 4) as usize);
    let px = unsafe { std::slice::from_raw_parts(rgba, rgba_size) };
    assert!(px.as_chunks::<4>().0.iter().any(|p| p[..] != px[..4]), "every decoded texel equals the first");
    unsafe { ffi::m2ue_texture_free(t) };
}

/// `mrxhq.lua` spawns the `HqInterior` actor at (3750, 450, -3840); the layer's furniture stands around it.
#[test]
fn the_pmc_interior_layer_places_its_furniture_around_the_hall() {
    let game = Game::open();
    let placements = game.placements(data::hash("Vz_State_PmcInterior"));
    let models: Vec<&Placement> = placements.iter().filter(|p| p.kinds & data::PLACEMENT_MODEL != 0).collect();
    println!("Vz_State_PmcInterior: {} entities, {} with a model", placements.len(), models.len());
    assert!(!models.is_empty());
    let hall = space::position([3750.0, 450.0, -3840.0]);
    assert_eq!(hall, [375_000.0, -384_000.0, 45_000.0]);
    for p in &models {
        let off = sub(p.position, hall);
        assert!(off.iter().all(|c| c.abs() < 20_000.0), "entity 0x{:08X} at {:?} is not within 200 m of the hall", p.key, p.position);
        let n: f32 = p.rotation.iter().map(|c| c * c).sum();
        assert!((n - 1.0).abs() < 1e-3, "entity 0x{:08X} rotation {:?}", p.key, p.rotation);
    }
    // Every model the layer places is shipped and assembles; a made-up hash is not shipped.
    let mut distinct: Vec<u32> = models.iter().map(|p| p.model).collect();
    distinct.sort_unstable();
    distinct.dedup();
    for h in &distinct {
        assert_eq!(unsafe { ffi::m2ue_model_exists(game.0, *h) }, 1, "model 0x{h:08X}");
        game.mesh(*h, false);
    }
    assert_eq!(unsafe { ffi::m2ue_model_exists(game.0, 0xDEAD_BEEF) }, 0);
    assert_eq!(ffi::m2ue_length(1.5), 150.0);
    println!("Vz_State_PmcInterior: {} distinct models assemble", distinct.len());
}

#[test]
fn every_layer_reads_and_a_terrain_cell_is_a_ground_mesh() {
    let game = Game::open();
    let layers = game.layers();
    assert!(!layers.is_empty());
    // The interior is a state overlay in its own block; the always-there world is `layers_static`.
    let interior = layers.iter().find(|(i, _)| i.hash == data::hash("Vz_State_PmcInterior")).expect("the interior layer is listed");
    assert_eq!((interior.0.kind, interior.1.as_str()), (data::LAYER_STATE_OVERLAY, "vz_state_pmcinterior"));
    let of = |kind: u32| layers.iter().filter(|(i, _)| i.kind == kind).count();
    println!("layers: {} static, {} state overlay, {} other", of(data::LAYER_STATIC), of(data::LAYER_STATE_OVERLAY), of(data::LAYER_OTHER));
    assert!(of(data::LAYER_STATIC) > 0 && of(data::LAYER_STATE_OVERLAY) > 0);
    assert!(layers.iter().filter(|(i, _)| i.kind == data::LAYER_STATIC).all(|(_, b)| b.to_lowercase().contains("layers_static")));
    let (mut entities, mut lights, mut cell) = (0usize, 0usize, None);
    let (mut stand_ins, mut merida_stand_in) = (0usize, None);
    let mut wake: std::collections::HashMap<u32, f32> = Default::default();
    for l in layers.iter().map(|(i, _)| i.hash) {
        for p in game.placements(l) {
            entities += 1;
            assert!(p.wake_radius > 0.0, "entity 0x{:08X} wakes at {}", p.key, p.wake_radius);
            wake.insert(p.key, p.wake_radius);
            if p.kinds & data::PLACEMENT_TINY_STAND_IN != 0 {
                stand_ins += 1;
                assert_eq!(p.kinds & data::PLACEMENT_MODEL, 0, "stand-in 0x{:08X} is also a model", p.key);
                // `vz_merida_tiny_tinygeometry_tgr12_tgc29_0x00144ece`: row 12, column 29 of the 200 m grid.
                if p.key == 0x0014_4ECE {
                    merida_stand_in = Some(p);
                }
            }
            if p.kinds & data::PLACEMENT_LIGHT != 0 {
                lights += 1;
                assert!(p.light_range > 0.0, "light 0x{:08X} has range {}", p.key, p.light_range);
            }
            if p.kinds & data::PLACEMENT_TERRAIN_CELL != 0 && cell.is_none() {
                cell = Some(p);
            }
        }
    }
    println!("{} layers, {entities} entities, {lights} lights, {stand_ins} TINY stand-ins", layers.len());
    // A stand-in sits unrotated at its cell's centre, (-3900 + 200·col, 0, -3900 + 200·row).
    let s = merida_stand_in.expect("the Merida stand-in 0x00144ECE is placed");
    assert_eq!(s.model, data::hash("vz_merida_tiny_tinygeometry_tgr12_tgc29_0x00144ece"));
    assert_eq!(s.position, space::position([-3900.0 + 200.0 * 29.0, 0.0, -3900.0 + 200.0 * 12.0]));
    assert_eq!(s.rotation, [0.0, 0.0, 0.0, 1.0]);
    // An entity with no HibernationControl of its own or its template's has Distance 100, and wakes
    // inside trunc(1.2 x 100) m.
    // The soldier kit 0x4AB6F9B6 is placed by character templates only; the interior's furniture is props.
    let mut soldier = [0usize; 3];
    for (i, _) in &layers {
        for p in game.placements(i.hash).iter().filter(|p| p.kinds & data::PLACEMENT_MODEL != 0 && p.model == 0x4AB6_F9B6) {
            soldier[p.archetype as usize] += 1;
        }
    }
    println!("model 0x4AB6F9B6 placements by archetype [prop, vehicle, character]: {soldier:?}");
    assert!(soldier[data::ARCHETYPE_CHARACTER as usize] > 0 && soldier[data::ARCHETYPE_PROP as usize] == 0 && soldier[data::ARCHETYPE_VEHICLE as usize] == 0);
    assert!(game.placements(data::hash("Vz_State_PmcInterior")).iter().filter(|p| p.kinds & data::PLACEMENT_MODEL != 0).all(|p| p.archetype == data::ARCHETYPE_PROP));
    let radii: std::collections::BTreeSet<u32> = wake.values().map(|r| *r as u32).collect();
    println!("wake radii: {} distinct, {} cm .. {} cm", radii.len(), radii.first().unwrap(), radii.last().unwrap());
    assert!(radii.contains(&12_000), "no entity wakes at the default 120 m");
    // The stand-in's sections each stand in for one placed world object, in one of its two states.
    let m = game.stand_in(s.model);
    let (mut objects, mut intact, mut ruined) = (std::collections::BTreeSet::new(), 0usize, 0usize);
    for sec in m.sections() {
        assert!(wake.contains_key(&sec.object), "stand-in section for 0x{:08X}, which no layer places", sec.object);
        assert!(sec.ruined <= 1 && sec.index_count >= 3);
        objects.insert(sec.object);
        if sec.ruined == 1 { ruined += 1 } else { intact += 1 }
    }
    println!("stand-in 0x{:08X}: {} vertices, {} sections ({intact} intact, {ruined} ruined) for {} objects", s.model, m.vertices().len(), m.sections().len(), objects.len());
    assert!(intact > 0 && objects.len() > 1);
    // Relative to its placement, a stand-in stays about its 200 m cell.
    for v in m.vertices() {
        assert!(v.position[0].abs() <= 15_000.0 && v.position[1].abs() <= 15_000.0, "stand-in vertex at {:?}", v.position);
    }
    let (opposing, total) = front_facing(&m);
    println!("stand-in: {opposing} of {total} triangles front-facing for Unreal");
    assert!(opposing * 100 >= total * 95);
    let cell = cell.expect("some layer places a terrain cell");
    assert!(cell.terrain_fade[0] < cell.terrain_fade[1], "fade {:?}", cell.terrain_fade);
    let m = game.mesh(cell.terrain_cell, true);
    let ground = m.sections().iter().filter(|s| s.kind == data::SECTION_GROUND).count();
    println!("terrain cell 0x{:08X}: {} vertices, {} sections, {ground} ground", cell.terrain_cell, m.vertices().len(), m.sections().len());
    assert!(ground > 0);
    // A cell is 400 m square and cell-local.
    for v in m.vertices() {
        assert!(v.position[0].abs() <= 20_100.0 && v.position[1].abs() <= 20_100.0, "vertex at {:?}", v.position);
    }
    let (opposing, total) = front_facing(&m);
    println!("terrain cell: {opposing} of {total} triangles front-facing for Unreal");
    assert!(opposing * 100 >= total * 95);
}

/// The atmosphere settings retail ships: 56 records on the regions of `vz_atmosphere_regions` and the
/// global `default` in the `worldentity`. A settled capture is one of them: the PMC capture's light
/// block (`time_0.51`) is the ambient faces, rim colour and sun direction of a shipped record, and its
/// light colour is that record's within the sun-height tint. Merida, where the Unreal slice is, lies
/// in a region.
#[test]
fn the_atmosphere_settings_give_the_captured_light() {
    use mercs2_ue::atmosphere::{captures, Settings, GLOBAL_ENTITY};
    let mut game = data::Game::open(&vz_wad_path()).unwrap();
    let settings = Settings::read(&mut game).unwrap();
    let default = data::hash("default");
    let placed = settings.settings.iter().filter(|s| s.entity < 0x8000_0000).count();
    println!(
        "{} settings ({placed} placed), {} regions, {} entities with a default",
        settings.settings.len(),
        settings.regions.len(),
        settings.settings.iter().filter(|s| s.name == default).count()
    );
    assert_eq!(placed, 56);
    assert!(settings.regions.len() >= 30 && settings.regions.iter().all(|r| r.polygon.len() >= 3));
    assert!(settings.settings.iter().any(|s| s.entity == GLOBAL_ENTITY && s.name == default));
    // Every record reads as a light block, with the sun above the horizon and no negative light.
    let blocks: Vec<_> = settings.settings.iter().map(|s| s.atmosphere().unwrap_or_else(|e| panic!("0x{:08X}: {e}", s.entity))).collect();
    for a in &blocks {
        assert!(a.toward_sun[2] >= 0.0 && a.light_color.iter().chain(a.ambient.iter().flatten()).all(|v| *v >= 0.0), "{a:?}");
    }
    // The PMC capture: taken settled (a second capture, 20261021_mattias-nilson-jacket-skin, holds
    // the same block).
    let noon = captures().unwrap().iter().find(|c| c.name.to_str().unwrap() == "time_0.51").unwrap().atmosphere;
    let close = |a: &[f32; 3], b: &[f32; 3], tolerance: f32| a.iter().zip(b).all(|(x, y)| (x - y).abs() <= tolerance);
    let matches: Vec<_> = blocks
        .iter()
        .zip(&settings.settings)
        .filter(|(a, _)| (a.time - noon.time).abs() < 1e-4 && (0..6).all(|f| close(&a.ambient[f], &noon.ambient[f], 2e-5)))
        .collect();
    println!("records equal to the time_0.51 capture's ambient faces: {:08X?}", matches.iter().map(|(_, s)| (s.entity, s.name)).collect::<Vec<_>>());
    let (a, _) = matches.first().expect("no shipped record has the PMC capture's ambient faces");
    assert!(close(&a.rim_color, &noon.rim_color, 2e-5), "rim {:?} vs {:?}", a.rim_color, noon.rim_color);
    assert!(close(&a.toward_sun, &noon.toward_sun, 1e-3), "sun {:?} vs {:?}", a.toward_sun, noon.toward_sun);
    assert!((a.mie_g - noon.mie_g).abs() < 1e-5);
    let tint: Vec<f32> = (0..3).map(|c| noon.light_color[c] / a.light_color[c]).collect();
    println!("captured light colour / record's: {tint:?}");
    assert!(tint.iter().all(|t| (0.8..=1.12).contains(t)), "{tint:?}");
    // The slice's centre, game (2000, -1400): a region, with a default setting, through the C interface.
    let merida = settings.entity_at(2000.0, -1400.0);
    println!("the entity at game (2000, -1400): 0x{merida:08X}");
    assert_ne!(merida, GLOBAL_ENTITY);
    let through = Game::open();
    let (at, name) = ([2000.0f32, 0.0, -1400.0], CString::new("default").unwrap());
    let mut out = blocks[0];
    assert_eq!(unsafe { ffi::m2ue_atmosphere_at(through.0, at.as_ptr(), name.as_ptr(), &mut out) }, 1, "{}", last_error());
    assert_eq!(out, settings.at(2000.0, -1400.0, "default").unwrap().atmosphere().unwrap());
    println!("Merida default: time {}, sun {:?}, light {:?}, ambient face 2 {:?}", out.time, out.toward_sun, out.light_color, out.ambient[2]);
    let missing = CString::new("no_such_setting").unwrap();
    assert_eq!(unsafe { ffi::m2ue_atmosphere_at(through.0, at.as_ptr(), missing.as_ptr(), &mut out) }, 0);
    assert!(last_error().contains("no setting \"no_such_setting\""), "{}", last_error());
}

/// The soldier kit `0x4AB6F9B6` through the C interface: every section it draws belongs to one part
/// or to everybody, its profiles' combinations are the game's enumeration, and a placed soldier names
/// one of its profiles.
#[test]
fn a_kit_hands_over_its_parts_and_their_rules() {
    let game = Game::open();
    let hash = 0x4AB6_F9B6;
    let kit = unsafe { ffi::m2ue_kit_load(game.0, hash) };
    assert!(!kit.is_null(), "{}", last_error());
    let slice = |p: *const u8, n: usize| if p.is_null() { &[][..] } else { unsafe { std::slice::from_raw_parts(p, n) } };
    let mut n = 0usize;
    let parts = unsafe { std::slice::from_raw_parts(ffi::m2ue_kit_parts(kit, &mut n), n) }.to_vec();
    let compatible = slice(unsafe { ffi::m2ue_kit_compatible(kit, &mut n) }, n).to_vec();
    let profiles = unsafe { std::slice::from_raw_parts(ffi::m2ue_kit_profiles(kit, &mut n), n) }.to_vec();
    let section_parts = unsafe { std::slice::from_raw_parts(ffi::m2ue_kit_section_parts(kit, &mut n), n) }.to_vec();
    let mesh = unsafe { ffi::m2ue_kit_mesh(kit) };
    let sections = unsafe { std::slice::from_raw_parts(ffi::m2ue_mesh_sections(mesh, &mut n), n) };
    assert_eq!((parts.len(), profiles.len(), compatible.len()), (23, 5, 23 * 23));
    assert_eq!(section_parts.len(), sections.len());
    // Every section with triangles is some part's, and every part but the empty one has sections.
    let owned = |p: usize| section_parts.iter().filter(|&&s| s == p as i16).count();
    assert!(section_parts.iter().zip(sections).all(|(p, s)| (0..23).contains(p) && s.node_enabled == 1));
    assert_eq!((0..parts.len()).filter(|&p| owned(p) == 0).count(), 1);
    let mut combinations = Vec::new();
    for profile in 0..profiles.len() {
        let allowed = slice(unsafe { ffi::m2ue_kit_profile_allowed(kit, profile, &mut n) }, n).to_vec();
        assert_eq!(allowed.len(), parts.len());
        let outfits = unsafe { std::slice::from_raw_parts(ffi::m2ue_kit_outfits(kit, profile, &mut n), n) }.to_vec();
        combinations.push(outfits.len());
        for &outfit in &outfits {
            let worn: Vec<usize> = (0..parts.len()).filter(|&p| outfit & (1 << p) != 0).collect();
            // A combination wears only allowed parts, and every two of them go together one way round.
            assert!(worn.iter().all(|&p| allowed[p] == 1), "profile {profile}: {outfit:#x}");
            for &a in &worn {
                for &b in &worn {
                    assert!(a == b || compatible[a * parts.len() + b] == 1 || compatible[b * parts.len() + a] == 1, "profile {profile}: parts {a} and {b}");
                }
            }
        }
    }
    println!("kit 0x{hash:08X}: {} parts, combinations per profile {combinations:?}", parts.len());
    assert_eq!(combinations, [21, 21, 7, 7, 14]);
    assert!(unsafe { ffi::m2ue_kit_outfits(kit, profiles.len(), &mut n) }.is_null());
    // A placed soldier of this kit names one of its profiles.
    let mut placed = std::collections::BTreeMap::new();
    for (layer, _) in game.layers() {
        for p in game.placements(layer.hash) {
            if p.model == hash && p.kinds & data::PLACEMENT_MODEL != 0 {
                *placed.entry(p.mixer_profile).or_insert(0usize) += 1;
            }
        }
    }
    println!("placed soldiers by profile: {placed:08X?}");
    assert!(!placed.is_empty() && placed.keys().all(|p| profiles.contains(p)), "{placed:08X?} vs {profiles:08X?}");
    unsafe { ffi::m2ue_kit_free(kit) };
    // A single character is not a kit.
    assert_eq!(unsafe { ffi::m2ue_model_is_kit(game.0, hash) }, 1, "{}", last_error());
    assert_eq!(unsafe { ffi::m2ue_model_is_kit(game.0, data::hash("pmc_hum_mattias")) }, 0, "{}", last_error());
    assert_eq!(unsafe { ffi::m2ue_model_is_kit(game.0, 0x0BAD_F00D) }, -1);
    assert!(unsafe { ffi::m2ue_kit_load(game.0, data::hash("pmc_hum_mattias")) }.is_null());
    assert!(last_error().contains("not a kit"), "{}", last_error());
}

/// Every placed character and vehicle model, loaded to be skinned. Its skeleton has one root (and
/// not always a name to each bone), its
/// bind matrices are rotations with a translation, and skinning the authored vertices by the
/// reference chain through the binds (the game's `v · bind⁻¹ · pose`, in Unreal's space) gives the
/// model as `m2ue_model_load` hands it over at rest.
#[test]
fn a_skinned_model_posed_by_its_reference_chain_stands_at_rest() {
    use glam::{Mat3, Mat4, Vec3};
    let game = Game::open();
    let mut models: std::collections::BTreeMap<u32, u32> = Default::default();
    for (layer, _) in game.layers() {
        for p in game.placements(layer.hash) {
            if p.kinds & data::PLACEMENT_MODEL != 0 && p.archetype != 0 && unsafe { ffi::m2ue_model_exists(game.0, p.model) } == 1 {
                models.insert(p.model, p.archetype);
            }
        }
    }
    // A record's matrix is row-major for row vectors; read as glam's columns it is the transpose,
    // which takes a column vector the same way.
    let mat = |m: &[f32; 16]| Mat4::from_cols_array(m);
    let (mut worst, mut most_bones, mut scaled, mut skew) = (0.0f32, 0, 0usize, 0.0f32);
    let mut repeated: Vec<(u32, u32, usize)> = Vec::new();
    for (&hash, &archetype) in &models {
        let what = format!("model 0x{hash:08X} (archetype {archetype})");
        let mesh = unsafe { ffi::m2ue_model_load_skinned(game.0, hash) };
        assert!(!mesh.is_null(), "{what}: {}", last_error());
        let rest = unsafe { ffi::m2ue_model_load(game.0, hash) };
        assert!(!rest.is_null(), "{what}: {}", last_error());
        let mut n = 0usize;
        let bones = unsafe { std::slice::from_raw_parts(ffi::m2ue_mesh_bones(mesh, &mut n), n) };
        let skin = unsafe { std::slice::from_raw_parts(ffi::m2ue_mesh_skin(mesh, &mut n), n) };
        let authored = unsafe { std::slice::from_raw_parts(ffi::m2ue_mesh_vertices(mesh, &mut n), n) };
        let rested = unsafe { std::slice::from_raw_parts(ffi::m2ue_mesh_vertices(rest, &mut n), n) };
        assert_eq!((skin.len(), rested.len()), (authored.len(), authored.len()), "{what}");
        assert_eq!(bones.iter().filter(|b| b.parent < 0).count(), 1, "{what}: roots");
        assert_eq!(bones[0].parent, -1, "{what}");
        most_bones = most_bones.max(bones.len());
        // A bone's name does not single it out: some skeletons give one name to several bones.
        let mut named: std::collections::BTreeMap<u32, usize> = Default::default();
        for b in bones {
            *named.entry(b.name).or_default() += 1;
        }
        let again: usize = named.values().map(|&n| n - 1).sum();
        if again > 0 {
            repeated.push((hash, archetype, again));
        }
        // A bone carries skin when a vertex is moved by it or by a bone below it.
        let mut carries = vec![false; bones.len()];
        for s in skin {
            for k in 0..4 {
                if s.weights[k] > 0 {
                    carries[s.bones[k] as usize] = true;
                }
            }
        }
        for i in (0..bones.len()).rev() {
            if carries[i] && bones[i].parent >= 0 {
                carries[bones[i].parent as usize] = true;
            }
        }
        let mut pose: Vec<Mat4> = Vec::new();
        for (i, b) in bones.iter().enumerate() {
            let bind = Mat3::from_mat4(mat(&b.bind));
            let off = (bind * bind.transpose() - Mat3::IDENTITY).to_cols_array().iter().fold((bind.determinant() - 1.0).abs(), |a, x| a.max(x.abs()));
            assert!(off < 1e-3, "{what}: bone {i}'s bind is off a rotation by {off}");
            // The reference local's axes: how far from square to each other, and whether scaled.
            let local = Mat3::from_mat4(mat(&b.reference));
            let axes = [local.row(0), local.row(1), local.row(2)];
            let mut bone_skew = 0.0f32;
            for (a, c) in [(0, 1), (0, 2), (1, 2)] {
                bone_skew = bone_skew.max(axes[a].normalize().dot(axes[c].normalize()).abs());
            }
            let is_scaled = axes.iter().any(|a| (a.length() - 1.0).abs() > 1e-3);
            // A bone that carries no skin can be sheared (73 are, by up to 0.055); nothing drawn
            // depends on its axes.
            if carries[i] {
                skew = skew.max(bone_skew);
                scaled += usize::from(is_scaled);
            }
            // world = local · parent for row vectors; transposed, parentᵀ · localᵀ.
            pose.push(if b.parent < 0 { mat(&b.reference) } else { pose[b.parent as usize] * mat(&b.reference) });
        }
        let skinning: Vec<Mat4> = bones.iter().zip(&pose).map(|(b, p)| *p * mat(&b.bind).inverse()).collect();
        for (i, (v, s)) in authored.iter().zip(skin).enumerate() {
            let total: f32 = s.weights.iter().map(|&w| f32::from(w)).sum();
            let mut at = Vec3::ZERO;
            for k in 0..4 {
                if s.weights[k] > 0 {
                    at += f32::from(s.weights[k]) / total * skinning[s.bones[k] as usize].transform_point3(Vec3::from(v.position));
                }
            }
            let apart = (at - Vec3::from(rested[i].position)).abs().max_element();
            assert!(apart < 0.05, "{what}: vertex {i} skins to {at:?}, and rests at {:?}", rested[i].position);
            worst = worst.max(apart);
        }
        let (mut lo, mut hi, mut rest_lo, mut rest_hi) = ([0.0f32; 3], [0.0f32; 3], [0.0f32; 3], [0.0f32; 3]);
        assert_eq!(unsafe { ffi::m2ue_mesh_bounds(mesh, lo.as_mut_ptr(), hi.as_mut_ptr()) }, 1);
        assert_eq!(unsafe { ffi::m2ue_mesh_bounds(rest, rest_lo.as_mut_ptr(), rest_hi.as_mut_ptr()) }, 1);
        assert_eq!((lo, hi), (rest_lo, rest_hi), "{what}: the skinned mesh's bounds are of the model at rest");
        unsafe { ffi::m2ue_mesh_free(mesh) };
        unsafe { ffi::m2ue_mesh_free(rest) };
    }
    println!("{} models; most bones {most_bones}; worst vertex {worst:.4} cm from rest; {scaled} skin-carrying bones with a scaled reference local, their axes off square by at most {skew:.5}", models.len());
    assert_eq!(models.len(), 171);
    // Four vehicles have more bones than bone names, so a caller cannot key a bone by its name.
    assert_eq!(
        repeated,
        [(0x1CE8_F54F, data::ARCHETYPE_VEHICLE, 7), (0x89D8_DE72, data::ARCHETYPE_VEHICLE, 1), (0x905B_2A87, data::ARCHETYPE_VEHICLE, 1), (0xB6ED_E80B, data::ARCHETYPE_VEHICLE, 3)]
    );
    // Rotation, translation and scale (Unreal's FTransform) hold every reference local that carries
    // skin: four are scaled along one axis, none is sheared.
    assert_eq!(scaled, 4);
    assert!(skew < 1e-3, "a skin-carrying reference local is sheared ({skew}); a transform of rotation, translation and scale cannot hold it");
}

/// Every placed character's template resolves to a standing idle, and the idle poses its model: one
/// key per frame, every bone's offset from its parent the reference pose's, the root at rest.
#[test]
fn a_placed_character_stands_in_its_idle() {
    let game = Game::open();
    // (model, template) -> placed count.
    let mut placed: std::collections::BTreeMap<(u32, u32), usize> = Default::default();
    for (layer, _) in game.layers() {
        for p in game.placements(layer.hash) {
            if p.kinds & data::PLACEMENT_MODEL != 0 && p.archetype == data::ARCHETYPE_CHARACTER && unsafe { ffi::m2ue_model_exists(game.0, p.model) } == 1 {
                *placed.entry((p.model, p.template_key)).or_default() += 1;
            }
        }
    }
    let mut idles: std::collections::BTreeMap<(u32, u32), usize> = Default::default();
    let mut no_idle: std::collections::BTreeMap<String, usize> = Default::default();
    for (&(model, template), &count) in &placed {
        match unsafe { ffi::m2ue_idle_clip(game.0, template) } {
            0 => *no_idle.entry(last_error().split_once(": ").map_or(last_error(), |x| x.1.to_string())).or_default() += count,
            clip => *idles.entry((model, clip)).or_default() += count,
        }
    }
    println!("{} placed (model, template) pairs; {} (model, idle) pairs; without an idle: {no_idle:#?}", placed.len(), idles.len());
    let (mut loaded, mut longest, mut most_keys) = (0, 0.0f32, 0u32);
    let mut not_bound: std::collections::BTreeMap<String, usize> = Default::default();
    let mut furthest = 0.0f32;
    for (&(model, clip), &count) in &idles {
        let c = unsafe { ffi::m2ue_clip_load(game.0, model, clip) };
        if c.is_null() {
            *not_bound.entry(last_error().split_once(": ").map_or(last_error(), |x| x.1.to_string())).or_default() += count;
            continue;
        }
        let mesh = unsafe { ffi::m2ue_model_load_skinned(game.0, model) };
        assert!(!mesh.is_null(), "{}", last_error());
        let mut n = 0usize;
        let bones = unsafe { std::slice::from_raw_parts(ffi::m2ue_mesh_bones(mesh, &mut n), n) };
        let (mut duration, mut frames, mut bone_count) = (0.0f32, 0u32, 0u32);
        assert_eq!(unsafe { ffi::m2ue_clip_shape(c, &mut duration, &mut frames, &mut bone_count) }, 1);
        let locals = unsafe { std::slice::from_raw_parts(ffi::m2ue_clip_locals(c, &mut n), n) };
        assert_eq!((bone_count as usize, locals.len()), (bones.len(), frames as usize * bones.len()), "clip 0x{clip:08X} on 0x{model:08X}");
        assert!(frames >= 1 && duration >= 0.0);
        for (i, m) in locals.iter().enumerate() {
            let bone = &bones[i % bones.len()];
            // The root does not move; a bone below it is where the clip puts it, which for a standing
            // idle is within half a metre of where it rests.
            if bone.parent < 0 {
                assert_eq!(*m, bone.reference);
            }
            let apart = (0..3).map(|k| (m[12 + k] - bone.reference[12 + k]).abs()).fold(0.0f32, f32::max);
            assert!(apart < 50.0, "clip 0x{clip:08X} on 0x{model:08X}: bone {} key {} is {apart} cm from its rest offset", i % bones.len(), i / bones.len());
            furthest = furthest.max(apart);
        }
        loaded += 1;
        longest = longest.max(duration);
        most_keys = most_keys.max(frames);
        unsafe { ffi::m2ue_clip_free(c) };
        unsafe { ffi::m2ue_mesh_free(mesh) };
    }
    println!("{loaded} idles posed; longest {longest:.2} s, most keys {most_keys}; a bone at most {furthest:.1} cm from its rest offset; not bound: {not_bound:#?}");
    assert!(no_idle.is_empty() && not_bound.is_empty());
    // The clips carry offsets and they are handed over: a standing idle shifts the hips.
    assert!(furthest > 1.0, "{furthest}");
    assert_eq!((placed.len(), loaded), (143, 61));
}

/// Every placed ground cover pack loads: each tuft is a section with triangles and a material, its
/// fade ends after it starts, and every run's instances are the pack's.
#[test]
fn every_placed_ground_cover_pack_hands_over_its_tufts() {
    let game = Game::open();
    let mut packs = std::collections::BTreeSet::new();
    for (layer, _) in game.layers() {
        for p in game.placements(layer.hash) {
            if p.kinds & data::PLACEMENT_SCRUB != 0 {
                packs.insert(p.scrub);
            }
        }
    }
    let (mut empty, mut tufts_total, mut instances_total, mut sheared, mut cutout, mut most) = (0, 0usize, 0usize, 0usize, 0usize, 0usize);
    let (mut nearest, mut farthest) = (f32::MAX, 0.0f32);
    let (mut not_shipped, mut failed, mut sizeless, mut sizeless_packs) = (0, 0, 0usize, 0usize);
    for &hash in &packs {
        if unsafe { ffi::m2ue_scrub_exists(game.0, hash) } == 0 {
            not_shipped += 1;
            continue;
        }
        let s = unsafe { ffi::m2ue_scrub_load(game.0, hash) };
        if s.is_null() {
            println!("NOT LOADED {}", last_error());
            failed += 1;
            continue;
        }
        let mut n = 0usize;
        let tufts = unsafe { std::slice::from_raw_parts(ffi::m2ue_scrub_tufts(s, &mut n), n) };
        let instances = unsafe { std::slice::from_raw_parts(ffi::m2ue_scrub_instances(s, &mut n), n) };
        let runs = unsafe { std::slice::from_raw_parts(ffi::m2ue_scrub_runs(s, &mut n), n) };
        let mesh = unsafe { ffi::m2ue_scrub_mesh(s) };
        let sections = unsafe { std::slice::from_raw_parts(ffi::m2ue_mesh_sections(mesh, &mut n), n) };
        assert_eq!(sections.len(), tufts.len(), "scrub 0x{hash:08X}");
        if tufts.is_empty() {
            assert!(instances.is_empty() && runs.is_empty());
            empty += 1;
        }
        for (t, sec) in tufts.iter().zip(sections) {
            assert!(t.whole_to < t.gone_at && sec.index_count >= 3 && sec.kind == data::SECTION_MATERIAL && sec.diffuse_map != 0, "scrub 0x{hash:08X}: {t:?}");
            nearest = nearest.min(t.whole_to);
            farthest = farthest.max(t.gone_at);
            sheared += usize::from(t.sheared);
            cutout += usize::from(t.cutout);
        }
        let mut drawn = vec![false; instances.len()];
        for r in runs {
            assert!((r.tuft as usize) < tufts.len());
            for i in r.first..r.first + r.count {
                assert!(!std::mem::replace(&mut drawn[i as usize], true), "scrub 0x{hash:08X}: instance {i} is in two runs");
            }
        }
        assert!(drawn.iter().all(|&d| d), "scrub 0x{hash:08X}: an instance is in no run");
        // An instance of no size: a place and nothing else.
        let no_size = instances.iter().filter(|m| m[..12].iter().all(|&v| v == 0.0)).count();
        sizeless += no_size;
        sizeless_packs += usize::from(no_size > 0);
        tufts_total += tufts.len();
        instances_total += instances.len();
        most = most.max(instances.len());
        unsafe { ffi::m2ue_scrub_free(s) };
    }
    assert_eq!(failed, 0, "packs that did not load");
    println!("{sizeless} instances of no size, in {sizeless_packs} packs");
    assert_eq!((sizeless, sizeless_packs), (1394, 29));
    println!("{} packs ({not_shipped} not shipped, {empty} empty): {tufts_total} tufts ({sheared} sheared, {cutout} alpha-tested), {instances_total} instances, at most {most} in one; whole to at least {nearest} and gone by at most {farthest} units", packs.len());
    assert_eq!((packs.len(), not_shipped, empty, tufts_total, sheared, cutout, instances_total), (1043, 17, 6, 4000, 3360, 2282, 1_767_683));
    // No tuft fades before 10 m, and every one is gone by 50 m.
    assert_eq!((nearest, farthest), (1000.0, 5000.0));
}

/// The low-resolution terrain: 400 tiles, each inside its own 400 m square, and under every placed
/// terrain cell the tile whose centre is the cell's.
#[test]
fn the_distant_terrain_is_a_tile_under_every_cell() {
    let game = Game::open();
    let t = unsafe { ffi::m2ue_distant_terrain_load(game.0) };
    assert!(!t.is_null(), "{}", last_error());
    let mut n = 0usize;
    let centres = unsafe { std::slice::from_raw_parts(ffi::m2ue_distant_terrain_centres(t, &mut n), n) }.to_vec();
    let mesh = unsafe { ffi::m2ue_distant_terrain_mesh(t) };
    let sections = unsafe { std::slice::from_raw_parts(ffi::m2ue_mesh_sections(mesh, &mut n), n) };
    let vertices = unsafe { std::slice::from_raw_parts(ffi::m2ue_mesh_vertices(mesh, &mut n), n) };
    let indices = unsafe { std::slice::from_raw_parts(ffi::m2ue_mesh_indices(mesh, &mut n), n) };
    assert_eq!((centres.len(), sections.len()), (400, 400));
    let (mut lowest, mut highest) = (f32::MAX, f32::MIN);
    // Every tile wears the same ordinary lit material: the game's `PgDiffSpecFP` with white diffuse
    // and ambient constants, a black specular one, and one map.
    let map = sections[0].diffuse_map;
    assert_ne!(map, 0);
    // A world coordinate's place on the 8 km map, on either axis.
    let on_map = |along: f32| (400_000.0 - along) / 800_000.0;
    for (s, c) in sections.iter().zip(&centres) {
        assert!(s.index_count >= 3);
        assert_eq!((s.kind, s.shader_key, s.diffuse_map, s.slot1_map, s.normal_map, s.texture_count), (data::SECTION_MATERIAL, data::hash("PgDiffSpecFP"), map, 0, 0, 1));
        assert_eq!((s.alpha_tested, s.blended), (0, 0));
        assert_eq!(s.material_data[..4], [[1.0, 1.0, 1.0, 1.0], [0.0, 0.0, 0.0, 1.0], [1.0, 1.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]]);
        for &i in &indices[s.index_start as usize..(s.index_start + s.index_count) as usize] {
            let v = &vertices[i as usize];
            // A tile's vertices are inside its 400 m square (a hair over at the seams), and their
            // texture coordinates are the vertex's place on the 8 km map, which runs against both axes.
            assert!((v.position[0] - c[0]).abs() <= 20_050.0 && (v.position[1] - c[1]).abs() <= 20_050.0, "{:?} in the tile at {c:?}", v.position);
            assert!((v.uv[0] - on_map(v.position[0])).abs() < 1e-3 && (v.uv[1] - on_map(v.position[1])).abs() < 1e-3, "{:?} at {:?}", v.uv, v.position);
            lowest = lowest.min(v.position[2]);
            highest = highest.max(v.position[2]);
        }
    }
    // A texture's size and its largest mip as 8-bit RGBA.
    let texture = |hash: u32| {
        let t = unsafe { ffi::m2ue_texture_load(game.0, hash) };
        assert!(!t.is_null(), "texture 0x{hash:08X}: {}", last_error());
        let mut info = ffi::TextureInfo::default();
        assert_eq!(unsafe { ffi::m2ue_texture_info(t, &mut info) }, 1);
        let mut size = 0usize;
        let rgba = unsafe { std::slice::from_raw_parts(ffi::m2ue_texture_rgba(t, &mut size), size) }.to_vec();
        unsafe { ffi::m2ue_texture_free(t) };
        (info.width as usize, info.height as usize, rgba)
    };
    // The mean luma, in bytes, of the texels a rectangle of texture coordinates covers.
    let luma = |(w, h, rgba): &(usize, usize, Vec<u8>), u: [f32; 2], v: [f32; 2]| {
        let px = |t: f32, size: usize| ((t * size as f32).round() as usize).min(size);
        let (x0, x1) = (px(u[0].min(u[1]), *w), px(u[0].max(u[1]), *w));
        let (y0, y1) = (px(v[0].min(v[1]), *h), px(v[0].max(v[1]), *h));
        assert!(x1 > x0 && y1 > y0, "an empty rectangle {u:?} {v:?}");
        let mut sum = 0f64;
        for y in y0..y1 {
            for p in rgba[(y * w + x0) * 4..(y * w + x1) * 4].as_chunks::<4>().0 {
                sum += 0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2]);
            }
        }
        sum / ((x1 - x0) * (y1 - y0)) as f64
    };
    let far = texture(map);
    println!("400 tiles, {} vertices, {} triangles, heights {lowest:.0} to {highest:.0} units; map 0x{map:08X} {}x{}", vertices.len(), indices.len() / 3, far.0, far.1);
    // Every placed terrain cell has the tile of its centre, and the tiles' map is the cells' own
    // ground maps made small: a sixteenth of a cell's map and the part of the tiles' map over the same
    // ground hold the same picture.
    let mut cells = 0;
    let (mut own, mut tiles) = (Vec::new(), Vec::new());
    for (layer, _) in game.layers() {
        for p in game.placements(layer.hash) {
            if p.kinds & data::PLACEMENT_TERRAIN_CELL == 0 {
                continue;
            }
            cells += 1;
            assert!(centres.iter().any(|c| (c[0] - p.position[0]).abs() < 1.0 && (c[1] - p.position[1]).abs() < 1.0), "no tile under the cell at {:?}", p.position);
            let cell = game.mesh(p.terrain_cell, true);
            let ground: Vec<&Section> = cell.sections().iter().filter(|s| s.kind == data::SECTION_GROUND).collect();
            let g = ground.first().unwrap_or_else(|| panic!("cell 0x{:08X} has no ground", p.terrain_cell)).ground;
            assert!(ground.iter().all(|s| s.ground.global == g.global && s.ground.uv_scale == g.uv_scale), "cell 0x{:08X}'s ground draws differ in their map", p.terrain_cell);
            let global = texture(g.global);
            for by in 0..4 {
                for bx in 0..4 {
                    let (u, v) = ([bx as f32 / 4.0, (bx + 1) as f32 / 4.0], [by as f32 / 4.0, (by + 1) as f32 / 4.0]);
                    own.push(luma(&global, u, v));
                    // The ground samples its map at 0.5 + local · uv_scale; the tiles sample theirs at
                    // the world position's place on the 8 km map.
                    let of_tiles = |t: f32, axis: usize| on_map(p.position[axis] + (t - 0.5) / g.uv_scale[axis]);
                    tiles.push(luma(&far, u.map(|t| of_tiles(t, 0)), v.map(|t| of_tiles(t, 1))));
                }
            }
        }
    }
    assert_eq!(cells, 400);
    let n = own.len() as f64;
    let (mean_own, mean_tiles) = (own.iter().sum::<f64>() / n, tiles.iter().sum::<f64>() / n);
    let (mut both, mut own_spread, mut tiles_spread) = (0.0, 0.0, 0.0);
    for (a, b) in own.iter().zip(&tiles) {
        both += (a - mean_own) * (b - mean_tiles);
        own_spread += (a - mean_own) * (a - mean_own);
        tiles_spread += (b - mean_tiles) * (b - mean_tiles);
    }
    let agreement = both / (own_spread * tiles_spread).sqrt();
    println!("{cells} placed terrain cells, each over a tile; mean luma of the cells' own maps {mean_own:.1} and of the tiles' map {mean_tiles:.1} of 255, correlation {agreement:.3} over {} sixteenths", own.len());
    assert!(agreement > 0.95 && (mean_tiles / mean_own - 1.0).abs() < 0.1);
    unsafe { ffi::m2ue_distant_terrain_free(t) };
}

/// The three heroes: each one's template, how it moves on foot, and the clips it moves in. A gait's
/// clip carries its root at about the speed the movement record gives that gait.
#[test]
fn a_hero_moves_at_the_speeds_its_clips_stride() {
    let game = Game::open();
    for (name, capsule, speeds) in [
        ("mattias", [40.0, 180.0, 110.0], [150.0, 450.0, 550.0, 1000.0]),
        ("chris", [40.0, 180.0, 110.0], [150.0, 450.0, 625.0, 1000.0]),
        // Jen's record is faster than her clips stride (her walk is 200 on a clip of 155): the record
        // is the speed, and a clip is played faster or slower to keep step with it.
        ("jen", [40.0, 180.0, 110.0], [200.0, 500.0, 700.0, 1200.0]),
    ] {
        let c_name = CString::new(name).unwrap();
        let mut template = mercs2_ue::human::Template::default();
        assert_eq!(unsafe { ffi::m2ue_template_find(game.0, c_name.as_ptr(), &mut template) }, 1, "{}", last_error());
        assert_eq!((template.model, template.archetype), (data::hash(&format!("pmc_hum_{name}")), data::ARCHETYPE_CHARACTER));
        let mut m = mercs2_ue::human::Movement::default();
        assert_eq!(unsafe { ffi::m2ue_human_movement(game.0, template.key, &mut m) }, 1, "{}", last_error());
        let mut l = mercs2_ue::human::Locomotion::default();
        assert_eq!(unsafe { ffi::m2ue_locomotion(game.0, template.key, template.model, &mut l) }, 1, "{}", last_error());
        let gaits = [l.walk, l.jog, l.run, l.sprint];
        println!(
            "{name} 0x{:08X}: capsule {} x {} (crouched {}), speeds {:?}, jump {} under gravity {}, turns {} deg/s, slope {} deg; idle 0x{:08X}, gaits {:?}",
            template.key, m.capsule_radius, m.capsule_height, m.capsule_crouch_height, [m.walk_speed, m.jog_speed, m.run_speed, m.sprint_speed], m.jump_height, m.gravity, m.max_rotation_speed,
            m.impassable_slope_angle, l.idle, gaits.map(|g| format!("0x{:08X} at {:.0}", g.clip, g.root_speed))
        );
        assert_eq!([m.capsule_radius, m.capsule_height, m.capsule_crouch_height], capsule);
        assert_eq!([m.walk_speed, m.jog_speed, m.run_speed, m.sprint_speed], speeds);
        assert_eq!((m.jump_height, m.gravity, m.max_rotation_speed, m.impassable_slope_angle), (100.0, 1650.0, 700.0, 45.0));
        // Each clip strides at between three quarters of its gait's speed and a tenth over it, and the
        // four are a ladder.
        for (gait, speed) in gaits.iter().zip(speeds) {
            let ratio = gait.root_speed / speed;
            assert!(ratio > 0.75 && ratio < 1.1, "clip 0x{:08X} moves at {} for a gait of {speed}", gait.clip, gait.root_speed);
        }
        assert!(gaits.windows(2).all(|w| w[0].root_speed < w[1].root_speed));
        // Its jump, fall and landing clips resolve and bind to its skeleton.
        let mut air = mercs2_ue::human::AirClips::default();
        assert_eq!(unsafe { ffi::m2ue_air_clips(game.0, template.key, template.model, &mut air) }, 1, "{}", last_error());
        println!("{name}: {air:08X?}");
        if name == "mattias" {
            // None of these handles has a row of Mattias's own: these are the shared empty-handed
            // clips, read off the lookup's rows by hand as well.
            assert_eq!(
                air,
                mercs2_ue::human::AirClips {
                    takeoff_standing: 0x298A_7BB5,
                    takeoff_moving: 0x298A_7BB5,
                    jump: 0x47AF_6321,
                    in_air: 0xECD6_D6AC,
                    fall: 0xC387_3D40,
                    land_standing: 0x3F85_2025,
                    land_moving: 0x035D_E8A0,
                }
            );
        }
    }
}

/// A car template hands over its tuning record converted, and its wheels as bones of its model.
#[test]
fn a_car_hands_over_its_tuning_and_its_wheels() {
    let game = Game::open();
    // Index of a field in the record: its place in schema order, the centre of mass offset as three.
    const MASS: usize = 0;
    const STEER_MAX_ANGLE: usize = 1;
    const MAX_SPEED: usize = 16;
    const ENGINE_TORQUE: usize = 17;
    const FRONT_WHEEL_RADIUS: usize = 20;
    const GEAR_RATIO_PRIMARY: usize = 40;
    const GEAR_UPSHIFT_RPM: usize = 56;
    const CENTRE_OF_MASS: usize = 72;
    const LOW_SPEED_STEER_BOOST: usize = 75;
    for (name, model, mass, kmh, torque, wheel_count) in [
        ("W12 (normal)", "civ_veh_car_w12_normal", 2300.0, 115.0, 265.0, 4),
        ("Pony (normal)", "civ_veh_car_pony_normal", 1050.0, 85.0, 90.0, 4),
        ("Austin (CIV)", "civ_veh_semi_austin", 27000.0, 90.0, 1600.0, 0),
        ("HMMWV (Softtop)", "al_veh_truck_hmmwv_softtop", 3400.0, 100.0, 350.0, 4),
    ] {
        let c_name = std::ffi::CString::new(name).unwrap();
        let mut template = mercs2_ue::human::Template::default();
        assert_eq!(unsafe { ffi::m2ue_template_find(game.0, c_name.as_ptr(), &mut template) }, 1, "{name}: {}", last_error());
        assert_eq!((template.model, template.archetype), (data::hash(model), data::ARCHETYPE_VEHICLE), "{name}");
        let mut tuning = mercs2_ue::car::CarTuning { values: [0.0; mercs2_ue::car::CAR_VALUES] };
        assert_eq!(unsafe { ffi::m2ue_car_tuning(game.0, template.key, &mut tuning) }, 1, "{name}: {}", last_error());
        let v = &tuning.values;
        assert_eq!((v[MASS], v[ENGINE_TORQUE]), (mass, torque), "{name}");
        // Kilometres an hour came over as centimetres a second.
        assert!((v[MAX_SPEED] - kmh / 3.6 * 100.0).abs() < 0.01, "{name}: {}", v[MAX_SPEED]);
        assert!(v[STEER_MAX_ANGLE] > 10.0 && v[STEER_MAX_ANGLE] < 60.0, "{name}: steers {} degrees", v[STEER_MAX_ANGLE]);
        assert!(v[FRONT_WHEEL_RADIUS] > 20.0 && v[FRONT_WHEEL_RADIUS] < 80.0, "{name}: wheel radius {} cm", v[FRONT_WHEEL_RADIUS]);
        assert!(v[GEAR_RATIO_PRIMARY] > 0.0 && v[GEAR_UPSHIFT_RPM] > 0.0, "{name}");
        let mut count = 0usize;
        let mut wheels = [mercs2_ue::car::CarWheel::default(); 16];
        assert_eq!(unsafe { ffi::m2ue_car_wheels(game.0, template.key, template.model, wheels.as_mut_ptr(), wheels.len(), &mut count) }, 1, "{name}: {}", last_error());
        let wheels = &wheels[..count];
        println!(
            "{name} 0x{:08X}: {} kg, {} km/h, steers {:.1} deg, radius {} cm, centre of mass offset {:?}, low speed steer boost {}, wheels {wheels:?}",
            template.key, v[MASS], kmh, v[STEER_MAX_ANGLE], v[FRONT_WHEEL_RADIUS], &v[CENTRE_OF_MASS..CENTRE_OF_MASS + 3], v[LOW_SPEED_STEER_BOOST]
        );
        if wheel_count != 0 {
            assert_eq!(count, wheel_count, "{name}");
        }
        // Its collider's shapes one by one: each a run of the collision's vertices, together all of them.
        let collision = unsafe { ffi::m2ue_model_collision_load(game.0, template.model) };
        assert!(!collision.is_null(), "{name}: {}", last_error());
        let mut n = 0usize;
        let vertices = unsafe { std::slice::from_raw_parts(ffi::m2ue_collision_vertices(collision, &mut n), n) }.len();
        let pieces = unsafe { std::slice::from_raw_parts(ffi::m2ue_collision_pieces(collision, &mut n), n) }.to_vec();
        let mut next = 0u32;
        let mut kinds = [0usize; 4];
        for p in &pieces {
            assert_eq!(p.first_vertex, next, "{name}");
            assert!(p.vertices >= 4, "{name}: a shape of {} vertices", p.vertices);
            next += p.vertices;
            kinds[p.kind as usize] += 1;
        }
        assert_eq!(next as usize, vertices, "{name}");
        println!("  collision: {vertices} vertices in {} shapes: {} meshes, {} hulls, {} boxes, {} spheres", pieces.len(), kinds[0], kinds[1], kinds[2], kinds[3]);
        assert!(kinds[1] + kinds[2] > 0, "{name}: nothing convex to make a moving body of");
        unsafe { ffi::m2ue_collision_free(collision) };
        assert!(count >= 4 && count % 2 == 0, "{name}: {count} wheels");
        // Front and rear in pairs, and no bone the suspension of two wheels.
        assert!(wheels.iter().filter(|w| w.rear == 0).count() >= 2 && wheels.iter().filter(|w| w.rear == 1).count() >= 2, "{name}");
        let mut suspensions: Vec<u32> = wheels.iter().map(|w| w.suspension).collect();
        suspensions.sort_unstable();
        suspensions.dedup();
        assert_eq!(suspensions.len(), count, "{name}");
    }
    // W12: its centre of mass sits 0.3 m above the wheels' mean, which is Unreal's up.
    let c_name = std::ffi::CString::new("W12 (normal)").unwrap();
    let mut template = mercs2_ue::human::Template::default();
    assert_eq!(unsafe { ffi::m2ue_template_find(game.0, c_name.as_ptr(), &mut template) }, 1);
    let mut tuning = mercs2_ue::car::CarTuning { values: [0.0; mercs2_ue::car::CAR_VALUES] };
    assert_eq!(unsafe { ffi::m2ue_car_tuning(game.0, template.key, &mut tuning) }, 1);
    let offset = &tuning.values[CENTRE_OF_MASS..CENTRE_OF_MASS + 3];
    assert!(offset[0].abs() < 1e-3 && offset[1].abs() < 1e-3 && (offset[2] - 30.0).abs() < 1e-3, "{offset:?}");
    // A character is not a car.
    let c_name = std::ffi::CString::new("mattias").unwrap();
    assert_eq!(unsafe { ffi::m2ue_template_find(game.0, c_name.as_ptr(), &mut template) }, 1);
    assert_eq!(unsafe { ffi::m2ue_car_tuning(game.0, template.key, &mut tuning) }, 0);
    assert!(last_error().contains("_CarPhysicsV2"), "{}", last_error());
}

/// Every placed prop and vehicle model hands over the collision of its intact state, and it lies
/// about where the model is drawn.
#[test]
fn a_models_collision_lies_about_its_drawn_model() {
    let game = Game::open();
    let mut models = std::collections::BTreeMap::new();
    for (layer, _) in game.layers() {
        for p in game.placements(layer.hash) {
            if p.kinds & data::PLACEMENT_MODEL != 0 && p.archetype != data::ARCHETYPE_CHARACTER {
                models.insert(p.model, p.archetype);
            }
        }
    }
    let mut total = mercs2_ue::collision::Counts::default();
    let (mut with, mut without, mut triangles, mut fit, mut over) = (0usize, 0usize, 0usize, 0usize, Vec::new());
    let mut failed: std::collections::BTreeMap<String, Vec<u32>> = Default::default();
    for (&model, _) in &models {
        if unsafe { ffi::m2ue_model_exists(game.0, model) } == 0 {
            continue;
        }
        let c = unsafe { ffi::m2ue_model_collision_load(game.0, model) };
        if c.is_null() {
            // The message without its hashes, so like failures count together.
            let message: String = last_error().split("collision").nth(1).unwrap_or("?").chars().filter(|ch| !ch.is_ascii_digit()).collect();
            failed.entry(message).or_default().push(model);
            continue;
        }
        let mut n = 0usize;
        let vertices = unsafe { std::slice::from_raw_parts(ffi::m2ue_collision_vertices(c, &mut n), n) };
        let indices = unsafe { std::slice::from_raw_parts(ffi::m2ue_collision_indices(c, &mut n), n) };
        let mut counts = mercs2_ue::collision::Counts::default();
        assert_eq!(unsafe { ffi::m2ue_collision_counts(c, &mut counts) }, 1);
        assert!(indices.len() % 3 == 0 && indices.iter().all(|&i| (i as usize) < vertices.len()));
        total.meshes += counts.meshes;
        total.hulls += counts.hulls;
        total.boxes += counts.boxes;
        total.spheres += counts.spheres;
        total.hidden += counts.hidden;
        if indices.is_empty() {
            without += 1;
        } else {
            with += 1;
            triangles += indices.len() / 3;
            // How far the collision reaches past the box of the model as it is drawn at rest.
            let drawn = game.mesh(model, false);
            let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
            for v in drawn.vertices() {
                for k in 0..3 {
                    lo[k] = lo[k].min(v.position[k]);
                    hi[k] = hi[k].max(v.position[k]);
                }
            }
            let mut past = 0f32;
            for v in vertices {
                for k in 0..3 {
                    past = past.max(lo[k] - v[k]).max(v[k] - hi[k]);
                }
            }
            if past <= 25.0 {
                fit += 1;
            } else {
                over.push((past, model));
            }
        }
        unsafe { ffi::m2ue_collision_free(c) };
    }
    over.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    println!("{} placed prop and vehicle models: {with} with collision ({triangles} triangles), {without} with none, {} that failed", models.len(), failed.values().map(Vec::len).sum::<usize>());
    println!("shapes: {} meshes, {} hulls, {} boxes, {} spheres shown; {} hidden as the model activates", total.meshes, total.hulls, total.boxes, total.spheres, total.hidden);
    println!("{fit} reach no more than 25 units past the drawn model; {} reach further, the furthest {:?}", over.len(), over.iter().take(8).map(|(p, m)| format!("0x{m:08X} {p:.0}")).collect::<Vec<_>>());
    for (message, hashes) in &failed {
        println!("failed ({}):{message} e.g. 0x{:08X}", hashes.len(), hashes[0]);
    }
    assert!(failed.is_empty());
    // 46 placed models ship no collider and 4 an empty one. Most shapes belong to wreckage and
    // detached pieces, which a model hides as it activates.
    assert_eq!((models.len(), with, without, triangles), (1375, 1325, 50, 479_351));
    assert_eq!(total, mercs2_ue::collision::Counts { meshes: 2324, hulls: 2967, boxes: 400, spheres: 2, hidden: 15_305 });
    // The ones that reach further are colliders for what their model does not draw: blockers and
    // ramps beside a flat marker, a building's footing.
    assert_eq!((fit, over.len()), (1264, 61));
}

/// Every placed terrain cell has one collision mesh, and it lies on the cell's drawn ground: in the
/// cell's own space, a collision vertex has a drawn vertex beside it at about its height.
#[test]
fn a_terrain_cells_collision_lies_on_its_ground() {
    let game = Game::open();
    let (mut cells, mut vertices_total, mut triangles_total) = (0usize, 0usize, 0usize);
    let (mut sampled, mut beside) = (0usize, 0usize);
    let mut apart: Vec<f32> = Vec::new();
    let mut widest = 0f32;
    for (layer, _) in game.layers() {
        for p in game.placements(layer.hash) {
            if p.kinds & data::PLACEMENT_TERRAIN_CELL == 0 {
                continue;
            }
            cells += 1;
            let c = unsafe { ffi::m2ue_terrain_cell_collision_load(game.0, p.terrain_cell) };
            assert!(!c.is_null(), "{}", last_error());
            let mut n = 0usize;
            let vertices = unsafe { std::slice::from_raw_parts(ffi::m2ue_collision_vertices(c, &mut n), n) };
            let indices = unsafe { std::slice::from_raw_parts(ffi::m2ue_collision_indices(c, &mut n), n) };
            assert!(indices.len() % 3 == 0 && indices.iter().all(|&i| (i as usize) < vertices.len()));
            vertices_total += vertices.len();
            triangles_total += indices.len() / 3;
            // The drawn cell's vertices, by the 5 m square they stand in.
            let drawn = game.mesh(p.terrain_cell, true);
            const SQUARE: f32 = 500.0;
            let square = |v: [f32; 3]| ((v[0] / SQUARE).floor() as i32, (v[1] / SQUARE).floor() as i32);
            let mut by_square: std::collections::HashMap<(i32, i32), Vec<[f32; 3]>> = Default::default();
            for v in drawn.vertices() {
                by_square.entry(square(v.position)).or_default().push(v.position);
            }
            for v in vertices {
                // A cell is 400 m square; its collision does not reach past it by more than a seam.
                widest = widest.max(v[0].abs()).max(v[1].abs());
            }
            for v in vertices.iter().step_by(37) {
                sampled += 1;
                let (sx, sy) = square(*v);
                let mut nearest: Option<(f32, f32)> = None;
                for dx in -1..=1 {
                    for dy in -1..=1 {
                        for d in by_square.get(&(sx + dx, sy + dy)).into_iter().flatten() {
                            let flat = ((d[0] - v[0]).powi(2) + (d[1] - v[1]).powi(2)).sqrt();
                            if nearest.is_none_or(|(best, _)| flat < best) {
                                nearest = Some((flat, (d[2] - v[2]).abs()));
                            }
                        }
                    }
                }
                // A drawn vertex within 1 m on the ground plan is beside this one.
                if let Some((_, up)) = nearest.filter(|(flat, _)| *flat <= 100.0) {
                    beside += 1;
                    apart.push(up);
                }
            }
            unsafe { ffi::m2ue_collision_free(c) };
        }
    }
    apart.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let (median, most) = (apart[apart.len() / 2], apart[apart.len() * 95 / 100]);
    println!(
        "{cells} cells: {vertices_total} collision vertices, {triangles_total} triangles, reaching {widest:.0} units from a cell's centre; of {sampled} sampled vertices {beside} have a drawn vertex within 1 m on plan, at a median {median:.1} and 95th percentile {most:.1} units of height apart"
    );
    assert_eq!((cells, vertices_total, triangles_total), (400, 2_065_722, 3_983_915));
    // No collision reaches past its cell's 400 m square; nine in ten vertices stand on a drawn one,
    // most within a centimetre of its height (the rest are over overlays and the cell's skirts).
    assert!(widest <= 20_000.5, "{widest}");
    assert!(beside * 10 >= sampled * 9 && median < 2.0 && most < 20.0);
}
