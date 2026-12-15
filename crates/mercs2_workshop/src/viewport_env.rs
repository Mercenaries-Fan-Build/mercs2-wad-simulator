//! The Workshop's model viewport environment: the sky the engine's sky pass draws behind a model, the sun
//! that lights it, and a floor under it. These are the Workshop's own aids, not game systems: the sky is the
//! look the game's non-VZ level start selects, the sun is the value the game's world sets with it, and the
//! floor is the Workshop's floor, not a game system (it has no collision and no game object behind it).

use mercs2_core::{Entity, ModelRef, SkinPalette, Transform, World};
use mercs2_engine::mesh::{DrawGroup, SkinData, Vertex};
use mercs2_engine::render::TexMap;
use mercs2_engine::scene::{Scene, WorldScope};
use mercs2_formats::atmosphere::Atmosphere;
use mercs2_formats::hash::pandemic_hash_m2;

/// The outdoor sun's ambient fill: the second value of `mercs2_game` `world.rs` `atmosphere_for(false)`,
/// which the game's world passes to `Scene::set_sun` with the look's `light_intensity` (`world.rs:5919..5924`).
const OUTDOOR_AMBIENT: f32 = 0.35;

/// The floor's checker texture key: the hash of a Workshop-only name. The test level's own `qm_flats_grid` is in
/// the test rig's `qm_flats-patch.wad`, not in a game install, so the Workshop makes its own checker
/// ([`checker_texture`]) in the two greens of that level's ground as the film sheets show them.
const FLOOR_TEXTURE: &str = "workshop.floor.checker";
/// The floor's key in the scene: the hash of a Workshop-only name, so no asset's hash.
const FLOOR_NAME: &str = "workshop.floor";
/// The checker's two colours (sRGB albedo; a Workshop choice, not game data): about 60 % of the two greens the
/// film sheets of qm_flats show, because those are lit and tone-mapped and the sun lights this floor again.
const CHECKER_LIGHT: [u8; 3] = [0x4C, 0x59, 0x4D];
const CHECKER_DARK: [u8; 3] = [0x42, 0x50, 0x44];
/// Half the floor's side, in metres. A square big enough that no model's viewport reaches its edge.
const FLOOR_HALF_SIDE: f32 = 1000.0;
/// Metres one repeat of the checker texture covers on the floor. The qm_flats cell size is not read from the
/// game (the cell size is INFERRED from the film), so this is a Workshop choice.
const FLOOR_TILE_METRES: f32 = 8.0;

/// The Workshop's per-scene environment state: what is loaded into a scene and which entity is its floor.
#[derive(Default)]
pub struct ViewportEnv {
    /// The archive whose grain map is set on the scene. The grain map is a per-scene resource, set once.
    grain_wad: Option<String>,
    /// The floor's entity in the viewport's world, spawned on first use.
    floor: Option<Entity>,
}

impl ViewportEnv {
    /// Per frame, before a model viewport renders: the sky (the non-VZ level look), the sun, and the grain map
    /// the tone map needs (set once per archive). Errors are for the caller to show.
    pub fn sky(&mut self, scene: &mut Scene, wad: &str) -> Result<(), String> {
        if self.grain_wad.as_deref() != Some(wad) {
            set_grain(scene, wad)?;
            self.grain_wad = Some(wad.to_string());
        }
        let look = Atmosphere::default();
        scene.set_sun(look.light_intensity, OUTDOOR_AMBIENT);
        scene.set_atmosphere(look);
        Ok(())
    }

    /// Per frame, for the viewport whose models are `world`'s entities in `scope`: the floor under them, at the
    /// lowest rest vertex among their `ModelRef`s (their `Transform`s added). The floor loads once.
    pub fn floor(&mut self, scene: &mut Scene, world: &mut World, scope: WorldScope) -> Result<(), String> {
        let hash = pandemic_hash_m2(FLOOR_NAME);
        if !scene.has_model(scope, hash) {
            let (verts, indices, draws, textures) = floor_geometry();
            scene.load_model(scope, hash, &verts, &indices, &draws, &textures, &SkinData::identity());
        }
        let floor = match self.floor.filter(|e| world.contains(*e)) {
            Some(e) => e,
            None => {
                let rest = scene.model_rest_palette(scope, hash);
                let e = world.spawn((Transform::IDENTITY, ModelRef { model: hash }, SkinPalette { mats: rest }));
                self.floor = Some(e);
                e
            }
        };
        let mut lowest: Option<f32> = None;
        for (e, model, at) in world.query::<(Entity, &ModelRef, &Transform)>().iter() {
            if e == floor || model.model == hash {
                continue;
            }
            if let Some(y) = scene.model_lowest_y(scope, model.model) {
                let y = y + at.translation.y;
                lowest = Some(lowest.map_or(y, |l| l.min(y)));
            }
        }
        let mut at = world.get::<&mut Transform>(floor).map_err(|e| format!("the floor's transform: {e}"))?;
        at.translation.y = lowest.unwrap_or(0.0);
        Ok(())
    }
}

/// The tone map's grain texture, `global_noise` (`s2` of `PgToneMappingFP`), from the same archive: the game's
/// `app` binds it at start (`mercs2_engine` `app.rs`), and the post chain of a lit scene cannot run without it.
fn set_grain(scene: &mut Scene, wad: &str) -> Result<(), String> {
    let td = mercs2_engine::wad::open(wad)
        .and_then(|mut w| mercs2_engine::wad::extract_texture_hires(&mut w, mercs2_engine::post::grain_map_hash()))?;
    scene.set_grain_map(&td)
}

/// One BC1 block of a single colour: both end points the colour (RGB565), every index 0.
fn bc1_solid(rgb: [u8; 3]) -> [u8; 8] {
    let c = (u16::from(rgb[0] >> 3) << 11) | (u16::from(rgb[1] >> 2) << 5) | u16::from(rgb[2] >> 3);
    let [lo, hi] = c.to_le_bytes();
    [lo, hi, lo, hi, 0, 0, 0, 0]
}

/// The floor's checker: 8x8 texels, two cells of 4x4 each way (one repeat of the pattern), BC1 with its full mip
/// chain (4x4, 2x2, 1x1: the two colours' mean), so the far floor fades to one tone instead of shimmering.
fn checker_texture() -> mercs2_formats::texture::TextureData {
    let (a, b) = (bc1_solid(CHECKER_LIGHT), bc1_solid(CHECKER_DARK));
    let mean: [u8; 3] = std::array::from_fn(|i| ((u16::from(CHECKER_LIGHT[i]) + u16::from(CHECKER_DARK[i])) / 2) as u8);
    let m = bc1_solid(mean);
    let mip0: Vec<u8> = [a, b, b, a].concat();
    let all_mips: Vec<u8> = [a, b, b, a, m, m, m].concat();
    mercs2_formats::texture::TextureData {
        width: 8,
        height: 8,
        format: mercs2_formats::texture::TexFormat::Bc1,
        mip0,
        all_mips,
        mip_count: 4,
    }
}

/// The floor's geometry, both faces (so it reads from below too), with the Workshop's checker texture.
fn floor_geometry() -> (Vec<Vertex>, Vec<u32>, Vec<DrawGroup>, TexMap) {
    let tex = pandemic_hash_m2(FLOOR_TEXTURE);
    let mut textures = TexMap::new();
    textures.insert(tex, checker_texture());
    let h = FLOOR_HALF_SIDE;
    let repeat = 2.0 * h / FLOOR_TILE_METRES;
    let corner = |x: f32, z: f32, u: f32, v: f32| Vertex {
        pos: [x, 0.0, z],
        color: [1.0; 4],
        uv: [u, v],
        normal: [0.0, 1.0, 0.0],
        tangent: [1.0, 0.0, 0.0, 1.0],
        joints: [0; 4],
        weights: [255, 0, 0, 0],
    };
    let verts = vec![
        corner(-h, -h, 0.0, 0.0),
        corner(h, -h, repeat, 0.0),
        corner(h, h, repeat, repeat),
        corner(-h, h, 0.0, repeat),
    ];
    let indices = vec![0, 2, 1, 0, 3, 2, 0, 1, 2, 0, 2, 3];
    let draws = vec![DrawGroup { index_start: 0, index_count: indices.len() as u32, diffuse: Some(tex), textures: vec![tex], ..Default::default() }];
    (verts, indices, draws, textures)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The checker's BC1 bytes: a solid block repeats its RGB565 end point and has all indices 0; the mip chain is
    /// 4 + 1 + 1 + 1 blocks of 8 bytes for an 8x8 surface.
    #[test]
    fn the_checker_is_bc1_with_its_mip_chain() {
        assert_eq!(bc1_solid([0xFF, 0xFF, 0xFF]), [0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0]);
        assert_eq!(bc1_solid([0, 0, 0]), [0; 8]);
        let t = checker_texture();
        assert_eq!((t.width, t.height, t.mip_count), (8, 8, 4));
        assert_eq!(t.mip0.len(), 4 * 8);
        assert_eq!(t.all_mips.len(), 7 * 8);
        assert_eq!(&t.all_mips[..t.mip0.len()], &t.mip0[..]);
        assert_ne!(t.mip0[..8], t.mip0[8..16], "neighbouring cells differ");
    }
}
