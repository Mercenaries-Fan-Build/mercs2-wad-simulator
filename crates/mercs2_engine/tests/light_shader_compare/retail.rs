//! The port's lighting near lamps against the original's own pixel shaders.
//!
//! The original's `ps_3_0` programs run here from the shipped bytes of `shader3.bin` (ShaderLevel 1) on a CPU
//! interpreter ([`sm3`]); the port's real `fs_main` runs on the GPU ([`port`]). Both get the same samples: world
//! position, basis, camera, texels, material, sun, ambient cube and shipped `LightObject` rows. The exe's lamp
//! constants (c36..c75, b0..b6) come from `scene`'s packet code; the port's from its own converters
//! (`game_world::placed_lights_to_gpu` and `placed_spot_lights_to_gpu`).
//!
//! Terms of other systems are neutral on both sides: shadow 1 (exe `v0.w` / `v2.w` = 0, port `cam.sun.w` = 0),
//! fog none (exe multiplier 1 and add 0, port `lex` 1 and `lin` 0), no tone map or bloom (neither pass runs),
//! camera-distance light fade 1, terrain layers off (vertex colour 0, detail off: the albedo is the global map).
//!
//! Families: `PgDiffSpecNormFP` (objects), `PgDiffSpecSSSNormFP` (skin) and `PgTerrainMeshFP` (ground), each
//! with `_pl`, `_sl`, `_pl_sl`. The read formulas cover the object and ground families, not the skin's wrap.
//!
//! The game is `MERCS2_GAME_DIR` (or `VZ_WAD`) when set, else the `vz_wad` of `.mercs2-local.toml`; without
//! it every test that reads the game fails (the two interpreter tests read nothing). `LIGHT_COMPARE_OUT`
//! names the folder the pictures go to (Cargo's test temporary folder when unset).

mod png;
mod port;
mod sm3;

use std::collections::BTreeMap;
use std::f32::consts::PI;
use std::path::PathBuf;

use mercs2_engine::game_world::{placed_lights_to_gpu, placed_spot_lights_to_gpu};
use mercs2_engine::scene::{DrawLightPacket, LightViewState, PointLightNode, SpotLightNode};
use mercs2_engine::wad;
use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_formats::placement::{light_inventory, LightObject, PlacedLight};
use mercs2_formats::shader3::{store_id, Store};
use mercs2_formats::shader_registrations::PixelSamplers;

// ---------------------------------------------------------------------------------------------------------------
// The tolerances. The wiring jobs tighten `PORT_TOLERANCE`.

/// A channel agrees to rounding when `|a - b| <= ABS + REL * |exe|`: the bound `n13_lighting.rs` uses for the
/// same GPU against the same shaders without lamps. A GPU's `pow`, `inverseSqrt` and division are not exact, and
/// a highlight raises `N.H` to the 16th power here, which multiplies its relative error by 16.
const ABS: f32 = 1e-5;
const REL: f32 = 1e-4;

#[derive(Clone, Copy, Debug)]
enum Bound {
    /// Every channel of every sample within [`ABS`] + [`REL`].
    Rounding,
    /// The port differs from the exe: the largest channel difference is at most this.
    Today(f32),
}

/// Per case and family, how far the port may be from the exe's shader. Upper bounds only, on the largest
/// channel difference of any sample. A port that computes the exe's spot cone per pixel in `f32` can stay up to
/// 8e-5 from it on the narrow cones (the cone's `1 / (cosInner - cosOuter)` scales the cosine's rounding), past
/// [`Bound::Rounding`].
#[rustfmt::skip]
const PORT_TOLERANCE: &[(&str, Family, Bound)] = &[
    ("no light at all", Family::Object, Bound::Rounding),
    ("no light at all", Family::Terrain, Bound::Rounding),
    ("sun alone", Family::Object, Bound::Rounding),
    ("sun alone", Family::Terrain, Bound::Rounding),
    ("sun and ambient", Family::Object, Bound::Rounding),
    ("sun and ambient", Family::Terrain, Bound::Rounding),
    ("sun and ambient, tilted normal map", Family::Object, Bound::Rounding),
    ("sun and ambient, tilted normal map", Family::Terrain, Bound::Rounding),
    ("point: curve", Family::Object, Bound::Today(0.093)),
    ("point: curve", Family::Terrain, Bound::Today(0.059)),
    ("point: inside near", Family::Object, Bound::Today(0.161)),
    ("point: inside near", Family::Terrain, Bound::Today(0.241)),
    ("point: grid near 1 far 9", Family::Object, Bound::Today(0.363)),
    ("point: grid near 1 far 9", Family::Terrain, Bound::Today(0.270)),
    ("point: grid near 1 far 16", Family::Object, Bound::Today(0.086)),
    ("point: grid near 1 far 16", Family::Terrain, Bound::Today(0.057)),
    ("point: grid strong", Family::Object, Bound::Today(0.543)),
    ("point: grid strong", Family::Terrain, Bound::Today(0.472)),
    ("point: grid small near", Family::Object, Bound::Today(0.072)),
    ("point: grid small near", Family::Terrain, Bound::Today(0.065)),
    ("points: two", Family::Object, Bound::Today(0.080)),
    ("points: two", Family::Terrain, Bound::Today(0.117)),
    ("points: three", Family::Object, Bound::Today(0.080)),
    ("points: three", Family::Terrain, Bound::Today(0.117)),
    ("points: five", Family::Object, Bound::Today(0.193)),
    ("points: five", Family::Terrain, Bound::Today(0.388)),
    ("spot: cone across", Family::Object, Bound::Today(0.573)),
    ("spot: cone across", Family::Terrain, Bound::Today(0.454)),
    ("spot: grid near 0", Family::Object, Bound::Today(1.238)),
    ("spot: grid near 0", Family::Terrain, Bound::Today(1.263)),
    ("spot: grid near 2.5", Family::Object, Bound::Today(0.944)),
    ("spot: grid near 2.5", Family::Terrain, Bound::Today(1.178)),
    ("spot: grid inner above half the outer", Family::Object, Bound::Today(2.277)),
    ("spot: grid inner above half the outer", Family::Terrain, Bound::Today(2.942)),
    ("spot: grid inner half the outer", Family::Object, Bound::Today(8.14)),
    ("spot: grid inner half the outer", Family::Terrain, Bound::Today(10.96)),
    ("spots: two", Family::Object, Bound::Today(0.460)),
    ("spots: two", Family::Terrain, Bound::Today(0.964)),
    ("spots: three", Family::Object, Bound::Today(0.460)),
    ("spots: three", Family::Terrain, Bound::Today(0.964)),
    ("points and spots", Family::Object, Bound::Today(0.307)),
    ("points and spots", Family::Terrain, Bound::Today(0.986)),
    ("points and spots by day", Family::Object, Bound::Today(0.249)),
    ("points and spots by day", Family::Terrain, Bound::Today(0.986)),
    ("points: eight", Family::Object, Bound::Today(0.185)),
    ("points: eight", Family::Skin, Bound::Today(0.185)),
    ("points: eight", Family::Terrain, Bound::Today(0.468)),
    ("spots: four", Family::Object, Bound::Today(3.493)),
    ("spots: four", Family::Skin, Bound::Today(3.482)),
    ("spots: four", Family::Terrain, Bound::Today(8.835)),
    ("points and spots, tilted normal map", Family::Object, Bound::Today(0.350)),
    ("points and spots, tilted normal map", Family::Skin, Bound::Today(0.348)),
    ("points and spots, tilted normal map", Family::Terrain, Bound::Today(0.986)),
    ("no light at all", Family::Skin, Bound::Rounding),
    ("sun alone", Family::Skin, Bound::Rounding),
    ("sun and ambient", Family::Skin, Bound::Rounding),
    ("sun and ambient, tilted normal map", Family::Skin, Bound::Rounding),
    ("point: curve", Family::Skin, Bound::Today(0.093)),
    ("point: inside near", Family::Skin, Bound::Today(0.152)),
    ("point: grid near 1 far 9", Family::Skin, Bound::Today(0.363)),
    ("point: grid near 1 far 16", Family::Skin, Bound::Today(0.086)),
    ("point: grid strong", Family::Skin, Bound::Today(0.543)),
    ("point: grid small near", Family::Skin, Bound::Today(0.072)),
    ("points: two", Family::Skin, Bound::Today(0.080)),
    ("points: three", Family::Skin, Bound::Today(0.080)),
    ("points: five", Family::Skin, Bound::Today(0.193)),
    ("spot: cone across", Family::Skin, Bound::Today(0.532)),
    ("spot: grid near 0", Family::Skin, Bound::Today(1.238)),
    ("spot: grid near 2.5", Family::Skin, Bound::Today(0.944)),
    ("spot: grid inner above half the outer", Family::Skin, Bound::Today(2.239)),
    ("spot: grid inner half the outer", Family::Skin, Bound::Today(8.125)),
    ("spots: two", Family::Skin, Bound::Today(0.459)),
    ("spots: three", Family::Skin, Bound::Today(0.459)),
    ("points and spots", Family::Skin, Bound::Today(0.307)),
    ("points and spots by day", Family::Skin, Bound::Today(0.243)),
];

// ---------------------------------------------------------------------------------------------------------------
// The shared inputs.

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Family {
    Object,
    Skin,
    Terrain,
}

const FAMILIES: [Family; 3] = [Family::Object, Family::Skin, Family::Terrain];
/// The families [`formula`] evaluates.
const FORMULA_FAMILIES: [Family; 2] = [Family::Object, Family::Terrain];
/// The pixel shader's record suffix by the packet's light class.
const CLASS_SUFFIX: [&str; 4] = ["", "_pl", "_sl", "_pl_sl"];

impl Family {
    fn stem(self) -> &'static str {
        match self {
            Family::Object => "PgDiffSpecNormFP",
            Family::Skin => "PgDiffSpecSSSNormFP",
            Family::Terrain => "PgTerrainMeshFP",
        }
    }
}

/// The one texel each texture holds (exact half floats).
#[derive(Clone, Copy, Debug)]
struct Texels {
    /// `diffuseMap`, and the terrain's `GlobalMap`.
    diffuse: [f32; 4],
    /// `normalMap`: x in alpha, y in green.
    normal: [f32; 4],
    specular: [f32; 4],
}

const TEXELS: Texels = Texels { diffuse: [0.5, 0.625, 0.75, 0.25], normal: [0.0, 0.5, 0.0, 0.5], specular: [0.5, 0.5, 0.25, 1.0] };

/// `materialData` c93..c98: diffuse, specular, ambient, emissive, subsurface, constant0 (z = specular power,
/// w = the alpha multiplier).
const MATERIAL: [[f32; 4]; 6] = [
    [0.75, 0.875, 1.0, 1.0],
    [1.0, 1.0, 1.0, 1.0],
    [1.0, 1.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 0.0],
    [0.5, 0.25, 0.125, 0.5], // subsurface: only the skin's shader reads it
    [0.0, 1.0, 16.0, 1.0],
];

/// The sun's direction of travel (`dirLightDir`), a unit vector.
const SUN_DIRECTION: [f32; 3] = [0.48, -0.8, 0.36];
const DAY_SUN: [f32; 3] = [0.5, 0.4375, 0.375];
/// The ambient cube's faces +X -X +Y -Y +Z -Z.
const DAY_CUBE: [[f32; 3]; 6] =
    [[0.25, 0.25, 0.3], [0.2, 0.2, 0.25], [0.35, 0.4, 0.5], [0.1, 0.08, 0.06], [0.22, 0.24, 0.28], [0.18, 0.18, 0.2]];
const NIGHT_CUBE: [[f32; 3]; 6] = [[0.03125, 0.03125, 0.0625]; 6];
const DARK: [[f32; 3]; 6] = [[0.0; 3]; 6];

#[derive(Clone, Copy, Debug)]
struct Scene {
    camera: [f32; 3],
    sun: [f32; 3],
    cube: [[f32; 3]; 6],
    texels: Texels,
    material: [[f32; 4]; 6],
}

impl Scene {
    fn new(camera: [f32; 3], sun: [f32; 3], cube: [[f32; 3]; 6]) -> Scene {
        Scene { camera, sun, cube, texels: TEXELS, material: MATERIAL }
    }

    /// `globalLightData`: dirLightDir, dirLightColor, rimLightColor, the cube, shadowFade, then zeros.
    fn global_light(&self) -> [[f32; 4]; 27] {
        let v = |a: [f32; 3]| [a[0], a[1], a[2], 0.0];
        let mut gl = [[0.0; 4]; 27];
        gl[0] = v(SUN_DIRECTION);
        gl[1] = v(self.sun);
        for (face, colour) in self.cube.iter().enumerate() {
            gl[3 + face] = v(*colour);
        }
        gl[9] = [0.0, 0.0, 0.0, 1.0];
        gl
    }

    /// The vertex stage's ambient for a normal: the input the terrain's shader takes as `TEXCOORD1`.
    fn ambient(&self, n: [f32; 3]) -> [f32; 3] {
        let face = |axis: usize| self.cube[2 * axis + usize::from(n[axis] < 0.0)];
        std::array::from_fn(|c| (0..3).map(|axis| face(axis)[c] * n[axis] * n[axis]).sum())
    }
}

/// One point of a surface.
#[derive(Clone, Debug)]
struct Sample {
    /// Where on the case's grid it is.
    at: String,
    position: [f32; 3],
    t: [f32; 3],
    b: [f32; 3],
    n: [f32; 3],
    ambient: [f32; 3],
}

struct Case {
    name: &'static str,
    lamps: Vec<PlacedLight>,
    scene: Scene,
    samples: Vec<Sample>,
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + b[i])
}
fn scale(a: [f32; 3], s: f32) -> [f32; 3] {
    a.map(|v| v * s)
}
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn unit(a: [f32; 3]) -> [f32; 3] {
    scale(a, 1.0 / dot(a, a).sqrt())
}

/// A surface point with normal `n`, the basis made to suit it.
fn sample(scene: &Scene, at: String, position: [f32; 3], n: [f32; 3]) -> Sample {
    let n = unit(n);
    let helper = if n[2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] };
    let t = unit(cross(n, helper));
    let b = cross(n, t);
    Sample { at, position, t, b, n, ambient: scene.ambient(n) }
}

/// Where the lamps stand unless a case moves them.
const LAMP_AT: [f32; 3] = [100.0, 10.0, -50.0];

/// Distances from a lamp with range `near..far`. A lamp with no near range has no distance inside it.
fn distances(near: f32, far: f32) -> Vec<(String, f32)> {
    let mut d: Vec<(String, f32)> = [0.25, 0.5, 1.0].iter().filter(|_| near > 0.0).map(|f| (format!("{f} near"), near * f)).collect();
    d.extend([0.05, 0.25, 0.5, 0.75, 0.875, 0.95, 0.99].iter().map(|&t| (format!("t {t}"), near + (far - near) * t)));
    d.extend([1.0, 1.05].iter().map(|f| (format!("{f} far"), far * f)));
    d
}

/// Surfaces straight under a point lamp at each distance, tilted by each angle from facing it.
fn point_grid(scene: &Scene, lamp: &PlacedLight, chosen: &[(String, f32)], tilts: &[f32]) -> Vec<Sample> {
    let mut out = Vec::new();
    for (label, d) in chosen {
        for &tilt in tilts {
            let (s, c) = tilt.to_radians().sin_cos();
            out.push(sample(scene, format!("d {d:.3} m ({label}), tilt {tilt}"), add(lamp.pos, [0.0, -d, 0.0]), [s, c, 0.0]));
        }
    }
    out
}

/// Surfaces round a spot lamp: at each angle from its axis and each distance, facing the lamp or tilted.
fn spot_grid(scene: &Scene, lamp: &PlacedLight, chosen: &[(String, f32)], tilts: &[f32]) -> Vec<Sample> {
    let axis = unit(lamp.cone_axis());
    let helper = if axis[1].abs() < 0.9 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
    let side = unit(cross(axis, helper));
    let inner = (lamp.light.params[4] * 0.5).to_degrees();
    let outer = (lamp.light.params[5] * 0.5).to_degrees();
    let between = |t: f32| inner + (outer - inner) * t;
    let angles = [0.0, inner * 0.5, inner, between(0.25), between(0.5), between(0.75), outer * 0.999, outer * 1.1, 60.0, 135.0, 180.0];
    let mut out = Vec::new();
    for (label, d) in chosen {
        for angle in angles {
            let (s, c) = angle.to_radians().sin_cos();
            let dir = add(scale(axis, c), scale(side, s));
            let to_lamp = scale(dir, -1.0);
            let q = unit(cross(to_lamp, side.map(|v| v + 0.25)));
            for &tilt in tilts {
                let (ts, tc) = tilt.to_radians().sin_cos();
                let n = add(scale(to_lamp, tc), scale(q, ts));
                out.push(sample(scene, format!("angle {angle:.2} (inner {inner:.2} outer {outer:.2}), d {d:.3} m ({label}), tilt {tilt}"), add(lamp.pos, scale(dir, *d)), n));
            }
        }
    }
    out
}

/// A flat ground at height `y`, `side` samples each way over `±half` metres round `centre`.
fn ground(scene: &Scene, centre: [f32; 3], y: f32, half: f32, side: usize) -> Vec<Sample> {
    let step = 2.0 * half / side as f32;
    let mut out = Vec::new();
    for row in 0..side {
        for column in 0..side {
            let x = -half + (column as f32 + 0.5) * step;
            let z = half - (row as f32 + 0.5) * step;
            out.push(sample(scene, format!("x {x:.2} z {z:.2}"), [centre[0] + x, y, centre[2] + z], [0.0, 1.0, 0.0]));
        }
    }
    out
}

/// Normals all round, on one point.
fn sphere(scene: &Scene) -> Vec<Sample> {
    let mut out = Vec::new();
    for elevation in (-75..=90).step_by(15) {
        for heading in (0..360).step_by(30) {
            let (es, ec) = (elevation as f32).to_radians().sin_cos();
            let (hs, hc) = (heading as f32).to_radians().sin_cos();
            out.push(sample(scene, format!("normal elevation {elevation} heading {heading}"), [100.0, 0.0, -50.0], [ec * hc, es, ec * hs]));
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------
// The game's files.

struct Game {
    store: Store,
    samplers: PixelSamplers,
    rows: BTreeMap<&'static str, PlacedLight>,
}

fn vz_wad_path() -> PathBuf {
    let vars = mercs2_formats::game_paths::GAME_DIR_VARS;
    if vars.iter().any(|v| std::env::var_os(v).is_some_and(|s| !s.is_empty())) {
        mercs2_formats::game_paths::vz_wad_from_env().unwrap_or_else(|| panic!("{vars:?} is set but holds no vz.wad"))
    } else {
        mercs2_formats::game_paths::local_config_vz_wad(std::path::Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"))
    }
}

/// The angles the rows author, in radians (the shipped floats are within 1e-5 of these).
const DEG_5: f32 = PI / 36.0;
const DEG_15: f32 = PI / 12.0;
const DEG_20: f32 = PI / 9.0;
/// The frozen `params[4]` and `params[5]` of every point row, and the node constructor's cone angles.
const DEG_30: f32 = PI / 6.0;
const DEG_40: f32 = 2.0 * PI / 9.0;
const DEG_45: f32 = PI / 4.0;

/// A shipped `LightObject` row the cases use: (name here, block, entity key, type, params 0..6).
const ROWS: &[(&str, u16, u32, u32, [f32; 6])] = &[
    ("point near 1 far 9", 335, 0x000C_C380, 2, [5.0, 1.0, 9.0, 1.0, DEG_30, DEG_45]),
    ("point near 5 far 15", 220, 0x000C_C667, 2, [2.0, 5.0, 15.0, 1.0, DEG_30, DEG_45]),
    ("point near 1 far 16", 29, 0x0010_4476, 2, [1.25, 1.0, 16.0, 1.0, DEG_30, DEG_45]),
    ("point near 1 far 6, strong", 1, 0x0012_B366, 2, [8.0, 1.0, 6.0, 1.0, DEG_30, DEG_45]),
    ("point near 0.25 far 6", 29, 0x0011_82E2, 2, [1.0, 0.25, 6.0, 1.0, DEG_30, DEG_45]),
    ("spot near 0", 29, 0x0011_88BC, 3, [6.0, 0.0, 25.0, 1.0, DEG_15, DEG_40]),
    ("spot near 2.5", 335, 0x000C_C38D, 3, [7.5, 2.5, 35.0, 1.0, DEG_5, DEG_20]),
    ("spot inner above half the outer", 335, 0x000C_C389, 3, [5.0, 1.0, 10.0, 1.0, DEG_30, DEG_45]),
    ("spot inner half the outer", 1, 0x0012_B35B, 3, [20.0, 0.0, 45.0, 1.0, DEG_15, DEG_30]),
];

impl Game {
    fn load() -> Game {
        let vz = vz_wad_path();
        let store_path = vz.with_file_name("shader3.bin");
        println!("game data: {} and {}", vz.display(), store_path.display());
        let bytes = std::fs::read(&store_path).unwrap_or_else(|e| panic!("{}: {e}", store_path.display()));
        assert_eq!(bytes.len(), 2_565_008, "{}: not the retail shader3.bin", store_path.display());
        let store = Store::parse(bytes).unwrap_or_else(|e| panic!("{}: {e}", store_path.display()));
        let samplers = PixelSamplers::from_store(&store, false).unwrap_or_else(|e| panic!("{e}"));
        let mut w = wad::open(vz.to_str().expect("UTF-8 vz.wad path")).unwrap_or_else(|e| panic!("{e}"));
        let mut blocks: BTreeMap<u16, Vec<PlacedLight>> = BTreeMap::new();
        let mut rows = BTreeMap::new();
        for &(name, block, key, light_type, params) in ROWS {
            let lights = blocks.entry(block).or_insert_with(|| {
                light_inventory(&wad::decompress_block_index(&mut w, block).unwrap_or_else(|e| panic!("block {block}: {e}")))
            });
            let mut row = lights.iter().find(|l| l.key == key).unwrap_or_else(|| panic!("block {block} has no light 0x{key:08X}")).clone();
            assert_eq!(row.light.light_type, light_type, "{name}");
            for (i, want) in params.iter().enumerate() {
                assert!((row.light.params[i] - want).abs() < 1e-5, "{name}: params[{i}] is {}, not {want}", row.light.params[i]);
            }
            row.pos = LAMP_AT;
            rows.insert(name, row);
        }
        Game { store, samplers, rows }
    }

    fn row(&self, name: &str) -> PlacedLight {
        self.rows.get(name).unwrap_or_else(|| panic!("no row `{name}`")).clone()
    }

    fn moved(&self, name: &str, offset: [f32; 3]) -> PlacedLight {
        let mut row = self.row(name);
        row.pos = add(LAMP_AT, offset);
        row
    }

    /// Each model family's lighting terms and output alpha, as the engine reads them off the shader.
    fn materials(&self) -> BTreeMap<Family, port::Material> {
        [Family::Object, Family::Skin, Family::Terrain]
            .into_iter()
            .map(|f| {
                // The ground's draw has no material: the port reads neither for it.
                let key = pandemic_hash_m2(if f == Family::Terrain { Family::Object.stem() } else { f.stem() });
                let terms = self.samplers.light_terms(key).unwrap_or_else(|e| panic!("{e}"));
                assert_eq!(terms.subsurface, f == Family::Skin, "{f:?}");
                (f, port::Material { terms, output_alpha: self.samplers.output_alpha(key).unwrap_or_else(|e| panic!("{e}")) })
            })
            .collect()
    }

    fn program(&self, stem: &str) -> sm3::Program {
        let id = store_id(stem, false).unwrap_or_else(|e| panic!("{e}"));
        let record = self.store.records.iter().find(|r| r.id == id).unwrap_or_else(|| panic!("shader3.bin has no {stem}"));
        sm3::Program::decode(self.store.blob(record)).unwrap_or_else(|e| panic!("{stem}: {e}"))
    }

    /// Each family's four programs, by light class.
    fn programs(&self) -> BTreeMap<Family, Vec<sm3::Program>> {
        FAMILIES.iter().map(|&f| (f, CLASS_SUFFIX.iter().map(|s| self.program(&format!("{}{s}", f.stem()))).collect())).collect()
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The exe's side.

/// What the light node update leaves: a node built from the row as `0x66D630` fills it (intensity = params[0],
/// near = params[1], far = `max(params[2], 0.01)`, the third float 1 for a point and `max(params[3], 1e-6)` for a
/// spot, inner = params[4], outer = params[5] in `0..=pi`), with a fade window that leaves the fade at 1.
fn node_state(lamp: &PlacedLight, third: f32) -> LightViewState {
    let l = &lamp.light;
    LightViewState {
        fade_clamp: true,
        changed_views: 0,
        distance: [0.0; 3],
        fade: [0.0; 3],
        fade_start: 1.0e9,
        fade_span: 1.0,
        colour: l.color,
        intensity: l.params[0],
        range_near: l.params[1],
        range_far: l.params[2].max(0.01),
        range_third: third,
        position: lamp.pos,
    }
}

fn point_record(lamp: &PlacedLight, camera: [f32; 3]) -> [f32; 12] {
    let mut node = PointLightNode { state: node_state(lamp, 1.0), record: [0.0; 12] };
    node.record[..3].copy_from_slice(&lamp.pos);
    assert!(node.update_view(camera, 0));
    assert_eq!(node.state.fade[0], 1.0);
    node.record
}

fn spot_record(lamp: &PlacedLight, camera: [f32; 3]) -> [f32; 16] {
    let p = lamp.light.params;
    let mut node = SpotLightNode {
        state: node_state(lamp, p[3].max(1e-6)),
        axis: lamp.cone_axis(),
        cone_inner: p[4],
        cone_outer: p[5].clamp(0.0, std::f32::consts::PI),
        record: [0.0; 16],
    };
    node.record[..3].copy_from_slice(&lamp.pos);
    assert!(node.update_view(camera, 0));
    assert_eq!(node.state.fade[0], 1.0);
    node.record
}

/// The draw's packet for these lamps. A slot no lamp takes holds a placeholder: colour 0, range 0..1.
fn packet(lamps: &[PlacedLight], camera: [f32; 3]) -> DrawLightPacket {
    let placeholder = PlacedLight {
        key: 0,
        name: None,
        pos: [0.0; 3],
        quat: [0.0, 0.0, 0.0, 1.0],
        light: LightObject { light_type: LightObject::TYPE_POINT, color: [0.0; 3], params: [0.0, 0.0, 1.0, 1.0, DEG_30, DEG_45, 1.0, 1.0, 1.0] },
        sub_block: 0,
    };
    let mut points = [point_record(&placeholder, camera); 8];
    let mut spots = [spot_record(&placeholder, camera); 4];
    let (mut np, mut ns) = (0, 0);
    for lamp in lamps {
        if lamp.light.is_spot() {
            spots[ns] = spot_record(lamp, camera);
            ns += 1;
        } else {
            points[np] = point_record(lamp, camera);
            np += 1;
        }
    }
    DrawLightPacket::pack(points, spots, np as i32, ns as i32).expect("counts inside the table")
}

fn uniforms(scene: &Scene, packet: &DrawLightPacket) -> sm3::Uniforms {
    let mut u = sm3::Uniforms::default();
    for (i, row) in scene.global_light().iter().enumerate() {
        u.constants[9 + i] = Some(*row);
    }
    for (i, record) in packet.points.iter().enumerate() {
        for (k, reg) in record.as_chunks::<4>().0.iter().enumerate() {
            u.constants[36 + 3 * i + k] = Some(*reg);
        }
    }
    for (i, record) in packet.spots.iter().enumerate() {
        for (k, reg) in record.as_chunks::<4>().0.iter().enumerate() {
            u.constants[60 + 4 * i + k] = Some(*reg);
        }
    }
    u.constants[92] = Some([scene.camera[0], scene.camera[1], scene.camera[2], 0.0]);
    for (i, row) in scene.material.iter().enumerate() {
        u.constants[93 + i] = Some(*row);
    }
    for i in 0..4 {
        u.booleans[i] = Some(packet.point_mask[i] != 0);
    }
    for i in 0..3 {
        u.booleans[4 + i] = Some(packet.spot_mask[i] != 0);
    }
    let t = scene.texels;
    for (name, texel) in [
        ("diffuseMap", t.diffuse),
        ("GlobalMap", t.diffuse),
        ("normalMap", t.normal),
        ("specularMap", t.specular),
        ("globalDirLightShadowMap", [1.0; 4]),
    ] {
        u.textures.insert(name.to_string(), texel);
    }
    u
}

/// The registers the program's constant table names are the ones [`uniforms`] filled.
fn check_registers(program: &sm3::Program) {
    for (name, want) in [("globalLightData", 9), ("pointLights", 36), ("spotLights", 60), ("cameraPos", 92), ("materialData", 93), ("numPointLights", 0), ("numSpotLights", 4)] {
        if let Some(&(_, first, _)) = program.constants.get(name) {
            assert_eq!(first, want, "{name}");
        }
    }
}

fn run_exe(family: Family, program: &sm3::Program, u: &sm3::Uniforms, samples: &[Sample]) -> Vec<[f32; 4]> {
    check_registers(program);
    let v = |a: [f32; 3], w: f32| [a[0], a[1], a[2], w];
    samples
        .iter()
        .map(|s| {
            let inputs: BTreeMap<&str, [f32; 4]> = match family {
                // uv (z = view depth, w = shadow fade), tangent, bitangent, normal, fog, fog add, position.
                Family::Object | Family::Skin => [
                    ("texcoord", [0.5, 0.5, 1.0, 0.0]),
                    ("texcoord1", v(s.t, 0.0)),
                    ("texcoord2", v(s.b, 0.0)),
                    ("texcoord3", v(s.n, 0.0)),
                    ("texcoord4", [1.0; 4]),
                    ("texcoord5", [0.0; 4]),
                    ("texcoord6", v(s.position, 1.0)),
                ]
                .into(),
                // uv, ambient, normal (w = shadow fade), fog, fog add, position (w = view depth).
                Family::Terrain => [
                    ("texcoord", [0.5, 0.5, 0.0, 0.0]),
                    ("texcoord1", v(s.ambient, 0.0)),
                    ("texcoord3", v(s.n, 0.0)),
                    ("texcoord4", [1.0; 4]),
                    ("texcoord5", [0.0; 4]),
                    ("texcoord6", v(s.position, 1.0)),
                ]
                .into(),
            };
            program.run(u, &inputs).unwrap_or_else(|e| panic!("{family:?} at {}: {e}", s.at))
        })
        .collect()
}

/// The exe's colours for a case: the record its packet's class selects.
fn exe_case(programs: &BTreeMap<Family, Vec<sm3::Program>>, family: Family, case: &Case) -> Vec<[f32; 4]> {
    let packet = packet(&case.lamps, case.scene.camera);
    run_exe(family, &programs[&family][packet.class as usize], &uniforms(&case.scene, &packet), &case.samples)
}

fn port_case(port: &port::Port, materials: &BTreeMap<Family, port::Material>, family: Family, case: &Case) -> Vec<[f32; 4]> {
    let material = &materials[&family];
    let lamps = placed_lights_to_gpu(&case.lamps);
    let spots = placed_spot_lights_to_gpu(&case.lamps);
    assert_eq!(lamps.len() + spots.len(), case.lamps.len(), "{}: the port dropped a lamp", case.name);
    port.draw(family, &case.scene, &case.samples, (&lamps, &spots), material, 64)
}

// ---------------------------------------------------------------------------------------------------------------
// The formulas of READ_LIGHT_SHADER.md §2, evaluated in Rust from the packet: a second account of the exe's side.

#[derive(Clone, Copy, PartialEq)]
enum Falloff {
    Exe,
    /// The control: the square of the exe's point attenuation.
    Squared,
}

fn formula(family: Family, scene: &Scene, packet: &DrawLightPacket, s: &Sample, falloff: Falloff) -> [f32; 4] {
    assert!(FORMULA_FAMILIES.contains(&family), "no formula for {family:?}");
    let texels = scene.texels;
    let n = match family {
        Family::Object | Family::Skin => {
            let x = 2.0 * (texels.normal[3] - 0.5);
            let y = 2.0 * (texels.normal[1] - 0.5);
            let z = (1.0 - x * x - 2.0 * y).abs().sqrt();
            unit(add(add(scale(s.t, x), scale(s.b, y)), scale(s.n, z)))
        }
        Family::Terrain => unit(s.n),
    };
    let view = unit(add(scene.camera, scale(s.position, -1.0)));
    let power = scene.material[5][2];
    let sun_l = scale(SUN_DIRECTION, -1.0);
    let nl = dot(n, sun_l);
    let mut diffuse = scale(scene.sun, nl.max(0.0));
    let mut specular = [0.0; 3];
    let highlight = |l: [f32; 3]| {
        let nh = dot(unit(add(view, l)), n);
        if dot(n, l) > 0.0 && nh > 0.0 { nh.powf(power) } else { 0.0 }
    };
    specular = add(specular, scale(scene.sun, highlight(sun_l)));
    let evaluated = |mask: &[u32], counts: &[usize]| (0..counts.len()).rev().find(|&i| mask[i] != 0).map_or(0, |i| counts[i]);
    let mut local = |colour: [f32; 3], l: [f32; 3]| {
        diffuse = add(diffuse, scale(colour, dot(n, l).max(0.0)));
        specular = add(specular, scale(colour, highlight(l)));
    };
    for r in packet.points.iter().take(evaluated(&packet.point_mask, &[1, 2, 4, 8])) {
        let offset = add(s.position, [-r[0], -r[1], -r[2]]);
        let d = dot(offset, offset).sqrt();
        let mut atten = (d * r[8] + r[10]).clamp(0.0, 1.0);
        if falloff == Falloff::Squared {
            atten *= atten;
        }
        local(scale([r[4], r[5], r[6]], atten), scale(offset, -1.0 / d));
    }
    for r in packet.spots.iter().take(evaluated(&packet.spot_mask[..3], &[1, 2, 4])) {
        let offset = add(s.position, [-r[0], -r[1], -r[2]]);
        let d = dot(offset, offset).sqrt();
        let from = scale(offset, 1.0 / d);
        let (near, e, far, w) = (r[12], r[13], r[14], r[15]);
        let by_distance = ((far - d.clamp(near, far)) / (far - near)).powf(e);
        let (cos_outer, cos_inner) = (r[3], r[7]);
        let c = dot([r[4], r[5], r[6]], from);
        let by_cone = 1.0 - ((cos_inner - c.clamp(cos_outer, cos_inner)) * w).powf(e);
        let gate = if c >= 0.0 { 1.0 } else { 0.0 };
        local(scale([r[8], r[9], r[10]], by_distance * by_cone * gate), scale(from, -1.0));
    }
    let clamp = |v: f32| v.clamp(0.00001, 30000.0);
    let albedo = texels.diffuse;
    match family {
        Family::Terrain => {
            let c: [f32; 3] = std::array::from_fn(|i| clamp((diffuse[i] + s.ambient[i]) * albedo[i]));
            [c[0], c[1], c[2], 1.0]
        }
        Family::Object | Family::Skin => {
            let m = scene.material;
            let ambient = scene.ambient(n);
            let lit_specular: [f32; 3] = std::array::from_fn(|i| specular[i] * texels.specular[i] * m[1][i]);
            let c: [f32; 3] = std::array::from_fn(|i| clamp((diffuse[i].clamp(0.0, 1.0) * m[0][i] + ambient[i] * m[2][i]) * albedo[i] + lit_specular[i]));
            let luminance = dot(lit_specular, [0.299, 0.587, 0.114]);
            [c[0], c[1], c[2], (albedo[3] * m[5][3]).max(luminance).clamp(0.0, 1.0)]
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Differences.

#[derive(Debug)]
struct Difference {
    largest: [f32; 4],
    mean: [f32; 4],
    /// Where the largest difference of any channel is, and both colours there.
    at: String,
    /// The worst `|a - b| / (ABS + REL * |b|)`.
    rounding: f32,
}

impl Difference {
    /// `a` against the exe's `b`. A NaN on either side is a failure.
    fn of(a: &[[f32; 4]], b: &[[f32; 4]], samples: &[Sample]) -> Difference {
        assert!(a.len() == b.len() && a.len() == samples.len());
        let mut d = Difference { largest: [0.0; 4], mean: [0.0; 4], at: "nowhere".into(), rounding: 0.0 };
        let mut worst = 0.0f32;
        for ((a, b), s) in a.iter().zip(b).zip(samples) {
            for c in 0..4 {
                let e = (a[c] - b[c]).abs();
                assert!(!e.is_nan(), "NaN at {}: {a:?} against {b:?}", s.at);
                d.largest[c] = d.largest[c].max(e);
                d.mean[c] += e / samples.len() as f32;
                d.rounding = d.rounding.max(e / (ABS + REL * b[c].abs()));
                if e > worst {
                    worst = e;
                    d.at = format!("{}: {} {a:.4?} against exe {b:.4?}", s.at, ["red", "green", "blue", "alpha"][c]);
                }
            }
        }
        d
    }

    fn max(&self) -> f32 {
        self.largest.iter().fold(0.0, |a, &b| a.max(b))
    }

    fn line(&self) -> String {
        format!("largest {:.6?} mean {:.6?}, {:.2} of the rounding bound\n        worst: {}", self.largest, self.mean, self.rounding, self.at)
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The cases.

/// The cases with no lamp.
fn lamp_free_cases() -> Vec<Case> {
    let eye = [103.0, 2.0, -53.0];
    let case = |name, sun, cube, texels| {
        let mut scene = Scene::new(eye, sun, cube);
        scene.texels = texels;
        let samples = sphere(&scene);
        Case { name, lamps: Vec::new(), scene, samples }
    };
    let tilted = Texels { normal: [0.0, 0.375, 0.0, 0.625], ..TEXELS };
    vec![
        case("no light at all", [0.0; 3], DARK, TEXELS),
        case("sun alone", DAY_SUN, DARK, TEXELS),
        case("sun and ambient", DAY_SUN, DAY_CUBE, TEXELS),
        case("sun and ambient, tilted normal map", DAY_SUN, DAY_CUBE, tilted),
    ]
}

fn lamp_cases(game: &Game) -> Vec<Case> {
    let mut cases = Vec::new();
    let eye = add(LAMP_AT, [2.0, 1.0, -1.5]);
    let night = Scene::new(eye, [0.0; 3], NIGHT_CUBE);
    let day = Scene::new(eye, DAY_SUN, DAY_CUBE);
    let tilts = [0.0, 40.0, 70.0, 88.0, 110.0];
    let mut one = |name, scene: Scene, lamps: Vec<PlacedLight>, samples: Vec<Sample>| cases.push(Case { name, lamps, scene, samples });

    // One point lamp, one known difference at a time.
    let lamp = game.row("point near 1 far 16");
    let curve: Vec<(String, f32)> = (1..20).map(|i| i as f32 / 20.0).map(|t| (format!("t {t}"), 1.0 + 15.0 * t)).collect();
    one("point: curve", night, vec![lamp.clone()], point_grid(&night, &lamp, &curve, &[0.0]));
    let lamp = game.row("point near 5 far 15");
    let near: Vec<(String, f32)> = [0.2, 0.4, 0.6, 0.8, 1.0].iter().map(|&f| (format!("{f} near"), 5.0 * f)).collect();
    one("point: inside near", night, vec![lamp.clone()], point_grid(&night, &lamp, &near, &[0.0, 40.0]));
    for (name, row) in [
        ("point: grid near 1 far 9", "point near 1 far 9"),
        ("point: grid near 1 far 16", "point near 1 far 16"),
        ("point: grid strong", "point near 1 far 6, strong"),
        ("point: grid small near", "point near 0.25 far 6"),
    ] {
        let lamp = game.row(row);
        let p = lamp.light.params;
        one(name, night, vec![lamp.clone()], point_grid(&night, &lamp, &distances(p[1], p[2]), &tilts));
    }

    // Several point lamps over flat ground: counts 2, 3 (four evaluated) and 5 (eight evaluated).
    let points = [
        game.moved("point near 1 far 16", [-3.0, 0.0, 1.0]),
        game.moved("point near 1 far 9", [3.0, -1.0, -1.0]),
        game.moved("point near 0.25 far 6", [0.0, -2.0, 3.0]),
        game.moved("point near 5 far 15", [1.0, 1.0, -4.0]),
        game.moved("point near 1 far 6, strong", [-4.0, -2.0, -3.0]),
    ];
    let floor = ground(&night, LAMP_AT, LAMP_AT[1] - 3.0, 8.0, 24);
    one("points: two", night, points[..2].to_vec(), floor.clone());
    one("points: three", night, points[..3].to_vec(), floor.clone());
    one("points: five", night, points.to_vec(), floor.clone());

    // Spot lamps: one known difference at a time, then the grids.
    let lamp = game.row("spot near 0");
    // At 0.618 of the range, (1 - x*x)^2 equals 1 - x: the two distance curves meet and the cone is left.
    let mid = vec![("0.618 far".to_string(), 25.0 * 0.618_034)];
    one("spot: cone across", night, vec![lamp.clone()], spot_grid(&night, &lamp, &mid, &[0.0]));
    for (name, row) in [
        ("spot: grid near 0", "spot near 0"),
        ("spot: grid near 2.5", "spot near 2.5"),
        ("spot: grid inner above half the outer", "spot inner above half the outer"),
        ("spot: grid inner half the outer", "spot inner half the outer"),
    ] {
        let lamp = game.row(row);
        let p = lamp.light.params;
        one(name, night, vec![lamp.clone()], spot_grid(&night, &lamp, &distances(p[1], p[2]), &[0.0, 50.0]));
    }

    // Several spots over the ground, and spots with points.
    let spots = [
        game.moved("spot near 0", [-2.0, 4.0, 0.0]),
        game.moved("spot near 2.5", [2.0, 5.0, 1.0]),
        game.moved("spot inner above half the outer", [0.0, 3.0, -2.0]),
    ];
    let wide = ground(&night, LAMP_AT, LAMP_AT[1] - 3.0, 12.0, 32);
    one("spots: two", night, spots[..2].to_vec(), wide.clone());
    one("spots: three", night, spots.to_vec(), wide.clone());
    let mixed: Vec<PlacedLight> = points[..2].iter().chain(&spots[..2]).cloned().collect();
    one("points and spots", night, mixed.clone(), wide.clone());
    let wide_day = ground(&day, LAMP_AT, LAMP_AT[1] - 3.0, 12.0, 32);
    one("points and spots by day", day, mixed.clone(), wide_day);

    // The full packet: eight points and four spots, the most the exe's bool rows select.
    let mut eight = points.to_vec();
    eight.push(game.moved("point near 1 far 16", [5.0, -1.0, 4.0]));
    eight.push(game.moved("point near 1 far 9", [-5.0, -1.0, 4.0]));
    eight.push(game.moved("point near 0.25 far 6", [5.0, -2.0, -5.0]));
    one("points: eight", night, eight, floor);
    let mut four = spots.to_vec();
    four.push(game.moved("spot inner half the outer", [3.0, 4.0, 3.0]));
    one("spots: four", night, four, wide.clone());

    // Lamps on a surface whose normal map leans away from the vertex normal, with another specular power.
    let mut leaning = night;
    leaning.texels.normal = [0.0, 0.375, 0.0, 0.625];
    leaning.material[5][2] = 8.0;
    one("points and spots, tilted normal map", leaning, mixed, wide);
    cases
}

fn all_cases(game: &Game) -> Vec<Case> {
    let mut cases = lamp_free_cases();
    cases.extend(lamp_cases(game));
    cases
}

// ---------------------------------------------------------------------------------------------------------------
// The interpreter on small shaders, results worked out by hand.

fn run_small(body: &str, booleans: &[(usize, bool)]) -> Result<[f32; 4], String> {
    let blob = mercs2_formats::sm3asm::assemble(&format!("ps_3_0\n{body}\n")).unwrap_or_else(|e| panic!("{e}"));
    let program = sm3::Program::decode(&blob)?;
    let mut u = sm3::Uniforms::default();
    for &(i, v) in booleans {
        u.booleans[i] = Some(v);
    }
    program.run(&u, &BTreeMap::new())
}

#[test]
fn the_interpreter_does_small_shaders_by_hand() {
    let ok = |body: &str, b: &[(usize, bool)]| run_small(body, b).unwrap_or_else(|e| panic!("{body}: {e}"));
    // nrm: (3,0,4) has length 5; w is divided by it too.
    assert_eq!(ok("def c0, 3, 0, 4, 2\nnrm r0, c0\nmov oC0, r0", &[]), [0.6, 0.0, 0.8, 0.4]);
    // pow takes the magnitude of its base.
    assert_eq!(ok("def c0, -0.5, 0, 0, 0\ndef c1, 2, 0, 0, 0\npow r0, c0.x, c1.x\nmov oC0, r0", &[]), [0.25; 4]);
    // cmp picks the second source where the first is >= 0; -0 is.
    assert_eq!(ok("def c0, -1, 0, 1, -0\ndef c1, 1, 2, 3, 4\ndef c2, 5, 6, 7, 8\ncmp r0, c0, c1, c2\nmov oC0, r0", &[]), [5.0, 2.0, 3.0, 4.0]);
    // mad_sat: (1, 3, -2, 0.75) clamped.
    assert_eq!(ok("def c0, 0.5, 2, -1, 0.25\ndef c1, 2, 2, 2, 2\ndef c2, 0, -1, 0, 0.25\nmad_sat r0, c0, c1, c2\nmov oC0, r0", &[]), [1.0, 1.0, 0.0, 0.75]);
    // A partial write mask leaves the other components; a short swizzle repeats its last letter.
    assert_eq!(ok("def c1, 1, 2, 3, 4\ndef c2, 5, 6, 7, 8\nmov r0, c1\nmov r0.yw, c2\nmov oC0, r0", &[]), [1.0, 6.0, 3.0, 8.0]);
    assert_eq!(ok("def c1, 1, 2, 3, 4\nmov oC0, c1.wz", &[]), [4.0, 3.0, 3.0, 3.0]);
    // Source modifiers: negate, absolute value and both, after the swizzle.
    assert_eq!(ok("def c0, 1, -2, 3, -4\nmov oC0, -c0_abs.wzyx", &[]), [-4.0, -3.0, -2.0, -1.0]);
    assert_eq!(ok("def c0, 1, -2, 3, -4\nmov oC0, -c0", &[]), [-1.0, 2.0, -3.0, 4.0]);
    assert_eq!(ok("def c0, 1, -2, 3, -4\nmov oC0, c0_abs", &[]), [1.0, 2.0, 3.0, 4.0]);
    // rcp and rsq.
    assert_eq!(ok("def c0, -4, 0, 0, 0\nrsq r0, c0.x\nrcp r1, c0.x\nmov oC0, r0\nmov oC0.y, r1", &[]), [0.5, -0.25, 0.5, 0.5]);
    // `if b#` with else, nested.
    let nested = "def c0, 1, 1, 1, 1\ndef c1, 2, 2, 2, 2\ndef c2, 3, 3, 3, 3\nif b0\nif b1\nmov oC0, c0\nelse\nmov oC0, c1\nendif\nelse\nmov oC0, c2\nendif";
    for (b0, b1, want) in [(true, true, 1.0), (true, false, 2.0), (false, true, 3.0)] {
        assert_eq!(ok(nested, &[(0, b0), (1, b1)]), [want; 4]);
    }
}

#[test]
fn the_interpreter_names_what_it_does_not_know() {
    let error = |body: &str| run_small(body, &[(0, false)]).expect_err(body);
    assert!(error("def c0, 1, 1, 1, 1\nexp r0, c0.x\nmov oC0, r0").contains("`exp`"));
    // In a branch that is not taken too.
    assert!(error("def c0, 1, 1, 1, 1\nmov oC0, c0\nif b0\nlog r0, c0.x\nendif").contains("`log`"));
    assert!(error("def c0, 1, 1, 1, 1\nmul_x2 r0, c0, c0\nmov oC0, r0").contains("_x2"));
    // And it does not invent a value.
    assert!(error("mov oC0, c5").contains("nothing set"));
    assert!(error("def c0, 1, 1, 1, 1\nmov r0.x, c0\nmov oC0, r0").contains("nothing set"));
}

// ---------------------------------------------------------------------------------------------------------------
// The controls.

/// Control: the exe's shaders agree with the formulas of READ_LIGHT_SHADER.md on every case, and a `_pl` or `_sl`
/// record agrees with the `_pl_sl` record given the same packet.
#[test]
fn the_exe_shaders_agree_with_the_read_formulas() {
    let game = Game::load();
    let programs = game.programs();
    for family in FORMULA_FAMILIES {
        let mut worst = 0.0f32;
        for case in all_cases(&game) {
            let packet = packet(&case.lamps, case.scene.camera);
            let exe = exe_case(&programs, family, &case);
            let read: Vec<_> = case.samples.iter().map(|s| formula(family, &case.scene, &packet, s, Falloff::Exe)).collect();
            let d = Difference::of(&read, &exe, &case.samples);
            assert!(d.rounding <= 1.0, "{family:?} `{}`: {}", case.name, d.line());
            worst = worst.max(d.rounding);
            let both = run_exe(family, &programs[&family][3], &uniforms(&case.scene, &packet), &case.samples);
            let d = Difference::of(&both, &exe, &case.samples);
            assert!(d.rounding <= 1.0, "{family:?} `{}`: class {} against _pl_sl: {}", case.name, packet.class, d.line());
        }
        println!("{family:?}: formulas against the shaders, worst {worst:.3} of the rounding bound");
    }
}

/// The point attenuation the shipped bytes give at near 1, far 9 (CHECK_LIGHT_SHADER.md §a).
#[test]
fn the_shipped_point_falloff_is_linear() {
    let game = Game::load();
    let programs = game.programs();
    let mut lamp = game.row("point near 1 far 9");
    lamp.light.color = [1.0; 3];
    lamp.light.params[0] = 0.5;
    let scene = Scene::new(add(LAMP_AT, [0.0, 1.0, 0.0]), [0.0; 3], DARK);
    let d: Vec<(String, f32)> = [0.5, 1.0, 3.0, 5.0, 7.0, 8.0, 9.0, 12.0].iter().map(|&d| (format!("{d} m"), d)).collect();
    let case = Case { name: "falloff", lamps: vec![lamp.clone()], samples: point_grid(&scene, &lamp, &d, &[0.0]), scene };
    let out = exe_case(&programs, Family::Terrain, &case);
    let got: Vec<f32> = out.iter().map(|c| c[0] / (0.5 * TEXELS.diffuse[0])).collect();
    for (got, want) in got.iter().zip([1.0, 1.0, 0.75, 0.5, 0.25, 0.125, 0.0, 0.0]) {
        // The output floor of 1e-5 stands in for 0.
        assert!((got - want).abs() < 5e-5, "{got} against {want}");
    }
}

/// Control: with no lamp the port and the exe agree to rounding.
#[test]
fn without_a_lamp_the_exe_and_the_port_agree() {
    let game = Game::load();
    let (programs, materials) = (game.programs(), game.materials());
    let port = port::Port::new(&port::geometry_source());
    let mut failed = Vec::new();
    for family in FAMILIES {
        for case in lamp_free_cases() {
            let d = Difference::of(&port_case(&port, &materials, family, &case), &exe_case(&programs, family, &case), &case.samples);
            println!("{family:?} `{}` ({} samples): {}", case.name, case.samples.len(), d.line());
            if d.rounding > 1.0 {
                failed.push(format!("{family:?} `{}`: {}", case.name, d.line()));
            }
        }
    }
    assert!(failed.is_empty(), "the port's sun or ambient differs:\n{}", failed.join("\n"));
}

/// Control: a wrong falloff shows, both in the formulas against the exe and in the port's draw of a lamp given a
/// shorter range.
#[test]
fn a_wrong_falloff_shows() {
    let game = Game::load();
    let (programs, materials) = (game.programs(), game.materials());
    let cases = lamp_cases(&game);
    let case = cases.iter().find(|c| c.name == "point: curve").expect("the curve case");
    let packet = packet(&case.lamps, case.scene.camera);
    let exe = exe_case(&programs, Family::Terrain, case);
    let squared: Vec<_> = case.samples.iter().map(|s| formula(Family::Terrain, &case.scene, &packet, s, Falloff::Squared)).collect();
    let d = Difference::of(&squared, &exe, &case.samples);
    println!("squared falloff against the exe: {}", d.line());
    assert!(d.max() > 0.05 && d.rounding > 100.0);

    // Through the port's converter and shader, whatever their formula is.
    let port = port::Port::new(&port::geometry_source());
    let mut short = Case { name: case.name, lamps: case.lamps.clone(), scene: case.scene, samples: case.samples.clone() };
    short.lamps[0].light.params[2] *= 0.8;
    let d = Difference::of(&port_case(&port, &materials, Family::Terrain, &short), &port_case(&port, &materials, Family::Terrain, case), &case.samples);
    println!("the port with 0.8 of the range against itself: {}", d.line());
    assert!(d.max() > 0.01);
}

// ---------------------------------------------------------------------------------------------------------------
// The measure.

/// Today's port against the exe's shaders, case by case, within [`PORT_TOLERANCE`].
#[test]
fn the_port_against_the_exe_shaders() {
    let game = Game::load();
    let (programs, materials) = (game.programs(), game.materials());
    let port = port::Port::new(&port::geometry_source());
    let mut failed = Vec::new();
    for case in all_cases(&game) {
        for family in FAMILIES {
            let d = Difference::of(&port_case(&port, &materials, family, &case), &exe_case(&programs, family, &case), &case.samples);
            println!("{family:?} `{}` ({} samples, {} lamps): {}", case.name, case.samples.len(), case.lamps.len(), d.line());
            println!("ROW\t{}\t{family:?}\t{:.6}\t{:.3}", case.name, d.max(), d.rounding);
            match PORT_TOLERANCE.iter().find(|t| t.0 == case.name && t.1 == family) {
                None => failed.push(format!("{family:?} `{}` has no row in PORT_TOLERANCE", case.name)),
                Some((_, _, Bound::Rounding)) if d.rounding > 1.0 => failed.push(format!("{family:?} `{}` is past rounding: {}", case.name, d.line())),
                Some((_, _, Bound::Today(most))) if d.max() > *most => failed.push(format!("{family:?} `{}` is past {most}: {}", case.name, d.line())),
                Some(_) => {}
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

// ---------------------------------------------------------------------------------------------------------------
// The pictures.

/// A flat ground under one real point lamp, 3 m up, drawn both ways, and their difference times four.
#[test]
fn pictures_of_a_lit_ground() {
    const SIDE: usize = 256;
    let game = Game::load();
    let (programs, materials) = (game.programs(), game.materials());
    let port = port::Port::new(&port::geometry_source());
    let out = std::env::var_os("LIGHT_COMPARE_OUT").map_or_else(|| PathBuf::from(env!("CARGO_TARGET_TMPDIR")), PathBuf::from);
    std::fs::create_dir_all(&out).unwrap_or_else(|e| panic!("{}: {e}", out.display()));
    let lamp = game.row("point near 1 far 16");
    let scene = Scene::new(add(LAMP_AT, [0.0, 12.0, -16.0]), [0.0; 3], NIGHT_CUBE);
    let samples = ground(&scene, LAMP_AT, LAMP_AT[1] - 3.0, 17.0, SIDE);
    let case = Case { name: "picture", lamps: vec![lamp], scene, samples };
    for (family, label) in [(Family::Terrain, "terrain"), (Family::Object, "object")] {
        let exe = exe_case(&programs, family, &case);
        let lamps = placed_lights_to_gpu(&case.lamps);
        let ours = port.draw(family, &case.scene, &case.samples, (&lamps, &[]), &materials[&family], SIDE as u32);
        let rgb = |v: &[[f32; 4]]| v.iter().map(|c| [c[0], c[1], c[2]]).collect::<Vec<_>>();
        let difference: Vec<[f32; 3]> = ours.iter().zip(&exe).map(|(a, b)| std::array::from_fn(|i| (a[i] - b[i]).abs() * 4.0)).collect();
        for (name, pixels) in [("exe", rgb(&exe)), ("port", rgb(&ours)), ("difference_x4", difference)] {
            let path = out.join(format!("ground_{label}_{name}.png"));
            std::fs::write(&path, png::encode(SIDE, SIDE, &pixels)).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            println!("wrote {}", path.display());
        }
        println!("{label}: {}", Difference::of(&ours, &exe, &case.samples).line());
    }
}
