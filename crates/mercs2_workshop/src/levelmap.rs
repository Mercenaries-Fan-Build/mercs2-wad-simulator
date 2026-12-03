//! The Level page's world map (`docs/modernization/workshop_pages/level_editor.md`, World map): the
//! level's map image, the places the game names, where each layer's entities are, and how many entities
//! each hibernation cell holds in a world state.
//!
//! A worker reads it once per level. Every layer goes through [`LayerView::read`], so an entity a placed
//! `PhysicalLink` names sits at its link at rest: its parent times the link's offset. The hard point
//! counts only once the parent's model is in, which the map never loads.
//!
//! A place is a `LineRegion` of `<level>_poi_lineregions` with a `LocalizedName`: a region the HUD names
//! on entering it (`wifvzregionnames.lua` shows `Object.GetLocalizedName` of the region, and nothing for
//! one without). Its name is the string its `LocalizedName` keys in the `english` table. The layer holds
//! other regions, such as `DisableDBs`, which switches dangerous buildings off around Caracas.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};

use mercs2_core::hibernation::{quantize, CELL_SIZE, GRID_DIM, GRID_ORIGIN};
use mercs2_engine::asset::AssetSource;
use mercs2_engine::worldutil::LAYER_TYPE_HASH;
use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_formats::placement::{component_words, placed_entities, placed_names};
use mercs2_formats::types::{TYPE_HASH_LINEREGION, TYPE_HASH_STRINGDB};
use mercs2_formats::worldentity::{WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH};

use crate::gui::theme;
use crate::layerview::{LayerView, Templates, KIND_TERRAIN};

/// A grid the map draws.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub label: &'static str,
    /// Its cell's side and where its first cell starts, on X and on Z, in metres.
    pub size: f32,
    pub origin: f32,
    pub cells: u32,
}

/// The grids, in the order the Grids card lists them.
pub const GRIDS: [Grid; 3] = [
    // `terrain_cell_format.md`: 20 × 20 tiles of 400 m, centred at −3800 + 400·k.
    Grid { label: "Terrain cell 400 m", size: 400.0, origin: -4000.0, cells: 20 },
    // `mercs2_core::hibernation`: 32 × 32 cells of 256 m from −4096.
    Grid { label: "Hibernation 256 m", size: CELL_SIZE as f32, origin: GRID_ORIGIN, cells: GRID_DIM as u32 },
    // `manifest_format.md`, `add_tiny_geometry`: `col = floor((x + 4000) / 200)`, 0 to 39.
    Grid { label: "Far stand-in 200 m", size: 200.0, origin: -4000.0, cells: 40 },
];
/// The rows of one hibernation block: a cell holding more chains another (`hibernation_grid.md` §1).
pub const BLOCK_ROWS: u32 = 32;
/// Ten blocks: over this the density lens reads red.
pub const CROWDED: u32 = 320;
const CELLS: usize = (GRID_DIM * GRID_DIM) as usize;

/// The level's map image and the world rectangle it covers.
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// The world X and Z of its edges: `max` at its left and top, as the game draws it.
    pub min: [f32; 2],
    pub max: [f32; 2],
}

/// A place the game names.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub key: u32,
    /// Its entity name, `poi_Maracaibo`.
    pub entity: String,
    /// What the HUD shows for it.
    pub label: String,
    /// Its outline in world X and Z.
    pub outline: Vec<[f32; 2]>,
    pub area: f32,
    /// The smallest place holding it.
    pub within: Option<usize>,
}

/// One entity of a layer, on the map.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub at: [f32; 2],
    /// It hangs from a placed `PhysicalLink` and follows its parent, so the hibernation grid holds the
    /// parent and not it.
    pub linked: bool,
    pub key: u32,
    /// Its `Transform` record's position, and its turn: the record's for an entity not linked, the
    /// resting turn for a linked one.
    pub stored: [f32; 3],
    pub quat: [f32; 4],
}

/// Where a layer's entities are.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spots {
    pub spots: Vec<Spot>,
    /// The rectangle round them; none for a layer with no entities.
    pub bounds: Option<([f32; 2], [f32; 2])>,
}

impl Spots {
    pub fn of(spots: Vec<Spot>) -> Spots {
        let bounds = spots.iter().fold(None, |b: Option<([f32; 2], [f32; 2])>, s| {
            let (lo, hi) = b.unwrap_or((s.at, s.at));
            Some(([lo[0].min(s.at[0]), lo[1].min(s.at[1])], [hi[0].max(s.at[0]), hi[1].max(s.at[1])]))
        });
        Spots { spots, bounds }
    }
}

/// Where a layer is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum At {
    /// More than half its entities are in this place, or in places it holds.
    Place(usize),
    /// Its entities are in places, no one of them holding more than half.
    Several,
    Outside,
    Empty,
    /// It did not read.
    Unread,
    /// The level's places did not read, or it has none.
    NoPlaces,
}

pub const SEVERAL: &str = "Several places";
pub const OUTSIDE: &str = "Outside the named places";
pub const EMPTY: &str = "No entities";
pub const UNREAD: &str = "Did not read";
pub const NO_PLACES: &str = "The level names no places";

/// The level's map.
pub struct MapData {
    pub level: String,
    pub image: Result<Image, String>,
    pub places: Result<Vec<Place>, String>,
    pub layers: HashMap<u32, Spots>,
    pub at: HashMap<u32, At>,
    /// Each layer that did not read, and why.
    pub failed: Vec<(String, String)>,
    /// What the checks read from every layer.
    pub checks: LayerChecks,
}

/// What the Checks board reads from every layer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayerChecks {
    /// A child two placed `PhysicalLink` records of a layer name, with how many: the last wins.
    pub links_twice: Vec<(String, u32, usize)>,
    /// `TinyGeometryObject` placements, as `qm` counts them against the 1,400 slot lists (M0246).
    pub stand_ins: usize,
    /// Template models no archive of the stack holds, of all the templates' models, by hash.
    pub missing_models: Vec<u32>,
    pub models: usize,
}

impl MapData {
    /// The swap partners of entity `key` of layer `layer`: the entities of every other layer standing
    /// within [`crate::levelcompare::WITHIN`] of its stored position, neither linked, nearest first, as
    /// `(layer, spot)`. None for an entity the map does not hold or a linked one.
    pub fn partners(&self, layer: u32, key: u32) -> Vec<(u32, Spot)> {
        let Some(me) = self.layers.get(&layer).and_then(|s| s.spots.iter().find(|s| s.key == key && !s.linked)) else {
            return Vec::new();
        };
        let at = glam::Vec3::from(me.stored);
        let mut out: Vec<(u32, Spot, f32)> = self
            .layers
            .iter()
            .filter(|(h, _)| **h != layer)
            .flat_map(|(h, s)| s.spots.iter().filter(|s| !s.linked).map(move |s| (*h, *s)))
            .map(|(h, s)| (h, s, glam::Vec3::from(s.stored).distance(at)))
            .filter(|(_, _, d)| *d <= crate::levelcompare::WITHIN)
            .collect();
        out.sort_by(|a, b| a.2.total_cmp(&b.2).then(a.0.cmp(&b.0)));
        out.into_iter().map(|(h, s, _)| (h, s)).collect()
    }

    /// The name of where `at` is.
    pub fn at_label(&self, at: At) -> &str {
        match at {
            At::Place(i) => self.places.as_ref().map_or(UNREAD, |p| p[i].label.as_str()),
            At::Several => SEVERAL,
            At::Outside => OUTSIDE,
            At::Empty => EMPTY,
            At::Unread => UNREAD,
            At::NoPlaces => NO_PLACES,
        }
    }

    /// Where layer `hash` is.
    pub fn layer_at(&self, hash: u32) -> At {
        self.at.get(&hash).copied().unwrap_or(At::Unread)
    }
}

/// Whether `p` is inside `outline` (even-odd).
pub fn inside(outline: &[[f32; 2]], p: [f32; 2]) -> bool {
    let mut odd = false;
    let n = outline.len();
    for i in 0..n {
        let (a, b) = (outline[i], outline[(i + n - 1) % n]);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0] {
            odd = !odd;
        }
    }
    odd
}

fn area(outline: &[[f32; 2]]) -> f32 {
    let n = outline.len();
    (0..n).map(|i| outline[i][0] * outline[(i + 1) % n][1] - outline[(i + 1) % n][0] * outline[i][1]).sum::<f32>().abs() / 2.0
}

/// Give each place the smallest larger place holding all of its outline.
pub fn nest(places: &mut [Place]) {
    let within: Vec<Option<usize>> = (0..places.len())
        .map(|i| {
            (0..places.len())
                .filter(|&j| j != i && places[j].area > places[i].area)
                .filter(|&j| places[i].outline.iter().all(|&p| inside(&places[j].outline, p)))
                .min_by(|&a, &b| places[a].area.total_cmp(&places[b].area))
        })
        .collect();
    for (p, w) in places.iter_mut().zip(within) {
        p.within = w;
    }
}

/// The smallest place holding `p`.
pub fn place_at(places: &[Place], p: [f32; 2]) -> Option<usize> {
    (0..places.len()).filter(|&i| inside(&places[i].outline, p)).min_by(|&a, &b| places[a].area.total_cmp(&places[b].area))
}

/// The outermost place holding place `i`.
pub fn outermost(places: &[Place], mut i: usize) -> usize {
    while let Some(w) = places[i].within {
        i = w;
    }
    i
}

/// Where a layer with `spots` is, among the outermost places.
pub fn layer_at(spots: &[Spot], places: &[Place]) -> At {
    if spots.is_empty() {
        return At::Empty;
    }
    let mut count: BTreeMap<usize, usize> = BTreeMap::new();
    for s in spots {
        if let Some(i) = place_at(places, s.at) {
            *count.entry(outermost(places, i)).or_default() += 1;
        }
    }
    match count.iter().max_by_key(|(_, n)| **n) {
        Some((&i, &n)) if 2 * n > spots.len() => At::Place(i),
        Some(_) => At::Several,
        None => At::Outside,
    }
}

/// Entities per hibernation cell.
#[derive(Clone, Debug, PartialEq)]
pub struct Density {
    /// By `32 · row + col`.
    pub cells: Vec<u32>,
    /// Entities outside the grid.
    pub outside: usize,
    pub entities: usize,
    pub layers: usize,
}

impl Density {
    /// The entities of `on` the hibernation grid holds: every one but those that follow a parent.
    pub fn of(layers: &HashMap<u32, Spots>, on: &BTreeSet<u32>) -> Density {
        let mut d = Density { cells: vec![0; CELLS], outside: 0, entities: 0, layers: 0 };
        for s in on.iter().filter_map(|h| layers.get(h)) {
            d.layers += 1;
            for spot in s.spots.iter().filter(|s| !s.linked) {
                d.entities += 1;
                match grid_cell(spot.at) {
                    Some(c) => d.cells[c] += 1,
                    None => d.outside += 1,
                }
            }
        }
        d
    }

    /// Cells over [`BLOCK_ROWS`] and over [`CROWDED`].
    pub fn chained(&self) -> (usize, usize) {
        let over = |n: u32| self.cells.iter().filter(|&&c| c > n).count();
        (over(BLOCK_ROWS) - over(CROWDED), over(CROWDED))
    }

    /// The `n` fullest cells, fullest first.
    pub fn fullest(&self, n: usize) -> Vec<(usize, u32)> {
        let mut all: Vec<(usize, u32)> = self.cells.iter().copied().enumerate().filter(|(_, c)| *c > 0).collect();
        all.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        all.truncate(n);
        all
    }
}

/// The hibernation cell of world X and Z; none outside the grid, where the game's quantiser would put the
/// point in another row's cell.
pub fn grid_cell(at: [f32; 2]) -> Option<usize> {
    let within = |v: f32| (GRID_ORIGIN..GRID_ORIGIN + (GRID_DIM * CELL_SIZE) as f32).contains(&v);
    (within(at[0]) && within(at[1])).then(|| quantize([at[0], 0.0, at[1]]).cell as usize)
}

/// A state's density, and the state's name.
pub type StateDensity<'a> = Option<(&'a Density, &'a str)>;

/// A hibernation cell's column and row.
pub fn cell_of(cell: usize) -> (usize, usize) {
    (cell % GRID_DIM as usize, cell / GRID_DIM as usize)
}

/// A hibernation cell's world rectangle.
pub fn cell_rect(cell: usize) -> ([f32; 2], [f32; 2]) {
    let (col, row) = cell_of(cell);
    let side = CELL_SIZE as f32;
    let lo = [GRID_ORIGIN + col as f32 * side, GRID_ORIGIN + row as f32 * side];
    (lo, [lo[0] + side, lo[1] + side])
}

/// The world rectangle the terrain tiles at `tiles` cover: each tile the spacing between them wide.
pub fn tile_extent(tiles: &[[f32; 2]]) -> Result<([f32; 2], [f32; 2]), String> {
    let mut lo = [f32::MAX; 2];
    let mut hi = [f32::MIN; 2];
    let mut step = [f32::MAX; 2];
    for axis in 0..2 {
        let mut v: Vec<f32> = tiles.iter().map(|t| t[axis]).collect();
        v.sort_by(f32::total_cmp);
        v.dedup_by(|a, b| (*a - *b).abs() < 0.5);
        if v.len() < 2 {
            return Err(format!("{} terrain tile column(s): the map's extent needs two", v.len()));
        }
        step[axis] = v.windows(2).map(|w| w[1] - w[0]).fold(f32::MAX, f32::min);
        lo[axis] = v[0];
        hi[axis] = v[v.len() - 1];
    }
    if (step[0] - step[1]).abs() > 0.5 {
        return Err(format!("terrain tiles {} m apart on X and {} m on Z", step[0], step[1]));
    }
    let half = step[0] / 2.0;
    Ok(([lo[0] - half, lo[1] - half], [hi[0] + half, hi[1] + half]))
}

/// The level's places, from `<level>_poi_lineregions`.
fn read_places(assets: &mut AssetSource, level: &str) -> Result<Vec<Place>, String> {
    let name = format!("{level}_poi_lineregions");
    let block = assets.ecs_container(LAYER_TYPE_HASH, pandemic_hash_m2(&name))?.ok_or_else(|| format!("{level} has no layer {name}"))?;
    let entities: HashMap<u32, [f32; 3]> = placed_entities(&block)?.into_iter().map(|e| (e.key, e.pos)).collect();
    let names: HashMap<u32, String> = placed_names(&block).into_iter().collect();
    let localized: HashMap<u32, u32> = component_words(&block, "LocalizedName")?.into_iter().collect();
    let c = assets.resolve(TYPE_HASH_STRINGDB, pandemic_hash_m2("english")).ok_or("no english string table")?;
    let db = mercs2_formats::stringdb::read_container(&c).map_err(|e| format!("english string table: {e}"))?;
    let table: HashMap<u32, String> = db.entries.into_iter().map(|e| (e.key_hash, e.text)).collect();
    let mut places = Vec::new();
    for (key, region) in component_words(&block, "LineRegion")? {
        let Some(k) = localized.get(&key) else { continue };
        let entity = names.get(&key).cloned().unwrap_or_else(|| format!("0x{key:08X}"));
        let pos = entities.get(&key).ok_or_else(|| format!("{entity}: a LineRegion with no Transform"))?;
        let c = assets.resolve(TYPE_HASH_LINEREGION, region).ok_or_else(|| format!("{entity}: lineregion 0x{region:08X} is in no archive"))?;
        let body = mercs2_formats::ucfx::extract_chunk_body(&c, b"data").ok_or_else(|| format!("{entity}: lineregion 0x{region:08X} has no data chunk"))?;
        let outline: Vec<[f32; 2]> = crate::live_overlay::region_points(&body)?.into_iter().map(|[x, z]| [pos[0] + x, pos[2] + z]).collect();
        if outline.len() < 3 {
            return Err(format!("{entity}: a region of {} points", outline.len()));
        }
        let label = table.get(k).cloned().ok_or_else(|| format!("{entity}: LocalizedName 0x{k:08X} is not in the english table"))?;
        let area = area(&outline);
        places.push(Place { key, entity, label, outline, area, within: None });
    }
    places.sort_by(|a, b| a.label.cmp(&b.label).then(a.key.cmp(&b.key)));
    nest(&mut places);
    Ok(places)
}

/// What the map worker reads.
pub struct Want {
    pub vz_wad: String,
    pub level: String,
    pub own: Option<String>,
    /// Every layer, by hash, with its label.
    pub layers: Vec<(u32, String)>,
}

/// Read the map of `want`, counting each layer read in `done`. Run it on a worker.
pub fn read(want: &Want, done: &AtomicUsize) -> Result<MapData, String> {
    let mut assets = AssetSource::shipped(&want.vz_wad, want.own.as_deref())?;
    let we = assets.ecs_container(WORLDENTITY_TYPE_HASH, RETAIL_WORLDENTITY_NAME_HASH)?.ok_or("worldentity: in no open archive")?;
    let we = WorldEntity::parse(&we).map_err(|e| format!("worldentity: {e}"))?;
    let mut checks = LayerChecks::default();
    {
        let records = mercs2_engine::worldutil::TemplateRecords::from_worldentity(&we)?;
        let wads = assets.paths().iter().map(|p| mercs2_engine::wad::open(p)).collect::<Result<Vec<_>, _>>()?;
        let models: BTreeSet<u32> = records.models.values().copied().filter(|&m| m != 0).collect();
        checks.models = models.len();
        checks.missing_models = models.into_iter().filter(|&m| !wads.iter().any(|w| !mercs2_engine::wad::aset_types(w, m).is_empty())).collect();
    }
    let templates = Templates::of(we)?;
    let (mut layers, mut failed, mut tiles) = (HashMap::new(), Vec::new(), Vec::new());
    for (i, (hash, label)) in want.layers.iter().enumerate() {
        let read = assets.ecs_container(LAYER_TYPE_HASH, *hash).and_then(|c| c.ok_or_else(|| "no container".to_string())).and_then(|c| {
            let mut children: BTreeMap<u32, usize> = BTreeMap::new();
            for (_, l) in mercs2_formats::physical_link::placed_links_in_order(&c)? {
                *children.entry(l.child).or_default() += 1;
            }
            checks.links_twice.extend(children.into_iter().filter(|(_, n)| *n > 1).map(|(k, n)| (label.clone(), k, n)));
            let one = std::collections::BTreeMap::from([(*hash, c.clone())]);
            checks.stand_ins += mercs2_quartermaster::tiny::World::read(&one)?.stand_ins.len();
            LayerView::read(*hash, label.clone(), 0, &c, &templates)
        });
        match read {
            Ok(v) => {
                tiles.extend(v.entities.iter().filter(|e| e.kind == KIND_TERRAIN).map(|e| [e.pos[0], e.pos[2]]));
                let spots = v
                    .entities
                    .iter()
                    .map(|e| Spot { at: [e.pos[0], e.pos[2]], linked: e.link.is_some(), key: e.key, stored: e.stored_pos, quat: e.quat })
                    .collect();
                layers.insert(*hash, Spots::of(spots));
            }
            Err(e) => failed.push((label.clone(), e)),
        }
        done.store(i + 1, Ordering::Relaxed);
    }
    let image = tile_extent(&tiles).and_then(|(min, max)| {
        let name = format!("{}_lrterrain", want.level);
        let t = assets.extract_texture(pandemic_hash_m2(&name)).map_err(|e| format!("{name}: {e}"))?;
        let (width, height, rgba) = crate::texpng::decode_bc(&t);
        Ok(Image { width, height, rgba, min, max })
    });
    let places = read_places(&mut assets, &want.level);
    let at = want
        .layers
        .iter()
        .map(|(h, _)| {
            let at = match (layers.get(h), &places) {
                (None, _) => At::Unread,
                (Some(s), Ok(p)) => layer_at(&s.spots, p),
                (Some(_), Err(_)) => At::NoPlaces,
            };
            (*h, at)
        })
        .collect();
    Ok(MapData { level: want.level.clone(), image, places, layers, at, failed, checks })
}

/// What the map shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Map,
    View3d,
    /// The state's entities as marks in X and Z, by role.
    Plan,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Map, Mode::View3d, Mode::Plan];

    pub fn label(self) -> &'static str {
        match self {
            Mode::Map => "Map",
            Mode::View3d => "3D",
            Mode::Plan => "Plan",
        }
    }

    /// Whether it draws on the map's canvas.
    pub fn flat(self) -> bool {
        self != Mode::View3d
    }

    pub fn named(label: &str) -> Option<Mode> {
        Self::ALL.into_iter().find(|m| m.label().eq_ignore_ascii_case(label))
    }
}

/// What the plan draws: the layers on and shown, each in its colour, and the open layer.
pub struct Plan<'a> {
    pub on: &'a BTreeSet<u32>,
    pub hidden: &'a BTreeSet<u32>,
    pub color: &'a dyn Fn(u32) -> egui::Color32,
    pub open: Option<u32>,
}

/// The lenses over the map.
pub const LENSES: [&str; 2] = ["Density", "Layer bounds"];

/// Which of `labels` `names` turns on, by label in any case; a name that is none of them is an error.
pub fn switches<const N: usize>(labels: [&str; N], names: &[String]) -> Result<[bool; N], String> {
    let mut on = [false; N];
    for n in names {
        let i = labels.iter().position(|l| l.eq_ignore_ascii_case(n)).ok_or_else(|| format!("{n:?} is not one of {}", labels.join(", ")))?;
        on[i] = true;
    }
    Ok(on)
}

/// The labels of `labels` that `on` turns on.
pub fn switched<const N: usize>(labels: [&str; N], on: [bool; N]) -> Vec<String> {
    labels.iter().zip(on).filter(|(_, on)| *on).map(|(l, _)| l.to_string()).collect()
}

/// The grids' labels.
pub fn grid_labels() -> [&'static str; 3] {
    GRIDS.map(|g| g.label)
}

/// The map's view and what it draws.
pub struct MapUi {
    pub mode: Mode,
    /// The world X and Z at the centre, and metres per point; none until it is first framed.
    pub view: Option<([f32; 2], f32)>,
    pub grids: [bool; 3],
    /// [`LENSES`], on or off.
    pub lenses: [bool; 2],
    /// The place whose card shows.
    pub place: Option<usize>,
    texture: Option<(String, egui::TextureHandle)>,
    /// Frame this world rectangle on the next draw.
    pub frame: Option<([f32; 2], [f32; 2])>,
}

impl MapUi {
    /// What another level keeps of this view: the mode, the grids and the lenses.
    pub fn kept(&self) -> MapUi {
        MapUi { mode: self.mode, grids: self.grids, lenses: self.lenses, ..MapUi::default() }
    }
}

impl Default for MapUi {
    fn default() -> MapUi {
        MapUi { mode: Mode::Map, view: None, grids: [false, true, false], lenses: [true, true], place: None, texture: None, frame: None }
    }
}

/// What a frame of the map asks of the page.
#[derive(Clone, Debug, PartialEq)]
pub enum MapAct {
    /// Group by Place and show only this place's layers; with a role, by Role and that role open.
    OpenPlace(String, Option<String>),
    /// The grids or lenses changed: save them.
    Settings,
    /// Show this world rectangle in 3D.
    Show3d([f32; 2], [f32; 2]),
}

/// The world-to-screen mapping of a view: world X grows to the left and Z upwards, as the image has it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    pub rect: egui::Rect,
    pub centre: [f32; 2],
    /// Metres per point.
    pub scale: f32,
}

impl Screen {
    pub fn to_screen(&self, p: [f32; 2]) -> egui::Pos2 {
        let c = self.rect.center();
        egui::pos2(c.x - (p[0] - self.centre[0]) / self.scale, c.y - (p[1] - self.centre[1]) / self.scale)
    }

    pub fn to_world(&self, s: egui::Pos2) -> [f32; 2] {
        let c = self.rect.center();
        [self.centre[0] - (s.x - c.x) * self.scale, self.centre[1] - (s.y - c.y) * self.scale]
    }

    /// The screen rectangle of world rectangle `lo..hi`.
    pub fn rect_of(&self, lo: [f32; 2], hi: [f32; 2]) -> egui::Rect {
        egui::Rect::from_two_pos(self.to_screen(lo), self.to_screen(hi))
    }

    /// The view that shows world rectangle `lo..hi` whole in `rect`, with a margin.
    pub fn framing(rect: egui::Rect, lo: [f32; 2], hi: [f32; 2]) -> ([f32; 2], f32) {
        let span = [(hi[0] - lo[0]).max(CELL_SIZE as f32), (hi[1] - lo[1]).max(CELL_SIZE as f32)];
        let scale = (span[0] / rect.width().max(1.0)).max(span[1] / rect.height().max(1.0)) * 1.1;
        ([(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0], scale)
    }

    /// Zoom by `factor` (under 1 is in) about screen point `at`, between `min` and `max` metres per point.
    pub fn zoom(&self, factor: f32, at: egui::Pos2, min: f32, max: f32) -> ([f32; 2], f32) {
        let w = self.to_world(at);
        let scale = (self.scale * factor).clamp(min, max);
        let c = self.rect.center();
        ([w[0] + (at.x - c.x) * scale, w[1] + (at.y - c.y) * scale], scale)
    }
}

/// A scale bar's length in metres for `scale` metres per point: the longest of a few round lengths
/// that fits in 160 points.
pub fn scale_bar(scale: f32) -> f32 {
    [50.0, 100.0, 250.0, 500.0, 1000.0, 2000.0, 5000.0].into_iter().rev().find(|m| m / scale <= 160.0).unwrap_or(50.0)
}

/// The map, filling `ui`. `density` is the state's; `bounds` the open layer's rectangle.
pub fn center(
    ui: &mut egui::Ui,
    map: Option<&Result<Box<MapData>, String>>,
    read: (usize, usize),
    m: &mut MapUi,
    density: StateDensity,
    bounds: Option<([f32; 2], [f32; 2])>,
    plan: &Plan,
) -> Vec<MapAct> {
    let acts = Vec::new();
    let (rect, resp) = ui.allocate_exact_size(ui.available_size(), egui::Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, theme::G0);
    let note = |text: &str, color: egui::Color32| {
        painter.text(rect.center(), egui::Align2::CENTER_CENTER, text, theme::font(&egui::TextStyle::Body), color);
    };
    let data = match map {
        None => {
            note(&format!("Reading where the layers are: {} of {}", read.0, read.1), theme::DIM);
            ui.ctx().request_repaint();
            return acts;
        }
        Some(Err(e)) => {
            note(e, theme::BAD);
            return acts;
        }
        Some(Ok(d)) => d,
    };
    let on_map = m.mode == Mode::Map;
    // The map needs its image; the plan draws on the hibernation grid's square when there is none.
    let image = match (&data.image, on_map) {
        (Ok(i), _) => Some(i),
        (Err(e), true) => {
            note(&format!("No map: {e}"), theme::BAD);
            return acts;
        }
        (Err(_), false) => None,
    };
    let texture = image.filter(|_| on_map).map(|img| match &m.texture {
        Some((level, t)) if *level == data.level => t.clone(),
        _ => {
            let pixels = egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.rgba);
            let t = ui.ctx().load_texture("level_map", pixels, egui::TextureOptions::LINEAR);
            m.texture = Some((data.level.clone(), t.clone()));
            t
        }
    });
    let grid_end = GRID_ORIGIN + (GRID_DIM * CELL_SIZE) as f32;
    let (lo, hi) = image.map_or(([GRID_ORIGIN; 2], [grid_end; 2]), |i| (i.min, i.max));
    let (fit_centre, fit) = Screen::framing(rect, lo, hi);
    let finest = CELL_SIZE as f32 / rect.width().min(rect.height()).max(1.0);
    if let Some((lo, hi)) = m.frame.take() {
        let (c, s) = Screen::framing(rect, lo, hi);
        m.view = Some((c, s.clamp(finest, fit)));
    }
    let (centre, scale) = m.view.unwrap_or((fit_centre, fit));
    let mut s = Screen { rect, centre, scale };
    if resp.dragged() {
        let d = resp.drag_delta();
        s.centre = [s.centre[0] + d.x * s.scale, s.centre[1] + d.y * s.scale];
    }
    if let Some(at) = resp.hover_pos() {
        let wheel = ui.input(|i| i.smooth_scroll_delta.y);
        if wheel != 0.0 {
            (s.centre, s.scale) = s.zoom((-wheel * 0.002).exp(), at, finest, fit);
        }
    }
    m.view = Some((s.centre, s.scale));
    if let (Some(t), Some(img)) = (&texture, image) {
        painter.image(t.id(), s.rect_of(img.min, img.max), egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
    }
    if !on_map {
        // The plan: every entity of the layers on and shown, by its layer's colour; the open layer's last.
        for (h, spots) in data.layers.iter().filter(|(h, _)| plan.on.contains(h) && !plan.hidden.contains(h) && plan.open != Some(**h)) {
            let c = (plan.color)(*h);
            for sp in &spots.spots {
                let at = s.to_screen(sp.at);
                if rect.contains(at) {
                    painter.rect_filled(egui::Rect::from_center_size(at, egui::vec2(2.0, 2.0)), 0.0, c);
                }
            }
        }
        if let Some(spots) = plan.open.and_then(|h| data.layers.get(&h)) {
            for sp in &spots.spots {
                painter.rect_filled(egui::Rect::from_center_size(s.to_screen(sp.at), egui::vec2(3.0, 3.0)), 0.0, theme::BRASS);
            }
        }
    }
    if let (true, true, Some((d, _))) = (on_map, m.lenses[0], density) {
        for (cell, &n) in d.cells.iter().enumerate().filter(|(_, n)| **n > BLOCK_ROWS) {
            let (lo, hi) = cell_rect(cell);
            let color = if n > CROWDED { theme::BAD } else { theme::BRASS };
            painter.rect_filled(s.rect_of(lo, hi), 0.0, color.gamma_multiply(0.45));
        }
    }
    for (g, _) in GRIDS.iter().zip(m.grids).filter(|(_, on)| *on) {
        let end = g.origin + g.size * g.cells as f32;
        let stroke = egui::Stroke::new(1.0, theme::TX.gamma_multiply(0.12));
        for k in 0..=g.cells {
            let v = g.origin + g.size * k as f32;
            painter.line_segment([s.to_screen([v, g.origin]), s.to_screen([v, end])], stroke);
            painter.line_segment([s.to_screen([g.origin, v]), s.to_screen([end, v])], stroke);
        }
    }
    let places = data.places.as_ref().ok();
    let hovered_place = resp.hover_pos().and_then(|p| places.and_then(|ps| place_at(ps, s.to_world(p)).map(|i| outermost(ps, i))));
    if let Some(ps) = places {
        for (i, p) in ps.iter().enumerate() {
            let shown = m.place == Some(i) || hovered_place == Some(i);
            if shown {
                let line: Vec<egui::Pos2> = p.outline.iter().map(|&q| s.to_screen(q)).collect();
                let color = if m.place == Some(i) { theme::BRASS } else { theme::TX.gamma_multiply(0.5) };
                painter.add(egui::Shape::closed_line(line, egui::Stroke::new(1.5, color)));
            }
        }
        // The outermost places' names, at the middle of their outlines: the chosen place's first, then the
        // largest, each where no name is yet.
        let mut order: Vec<usize> = (0..ps.len()).filter(|&i| ps[i].within.is_none()).collect();
        order.sort_by(|&a, &b| (m.place != Some(a)).cmp(&(m.place != Some(b))).then(ps[b].area.total_cmp(&ps[a].area)));
        let mut taken: Vec<egui::Rect> = Vec::new();
        for p in order.into_iter().map(|i| &ps[i]) {
            let n = p.outline.len() as f32;
            let mid = [p.outline.iter().map(|q| q[0]).sum::<f32>() / n, p.outline.iter().map(|q| q[1]).sum::<f32>() / n];
            let at = s.to_screen(mid);
            let g = painter.layout_no_wrap(p.label.clone(), theme::font(&theme::style_eyebrow()), theme::TX);
            let r = egui::Rect::from_min_size(at + egui::vec2(6.0, -g.size().y / 2.0), g.size()).expand2(egui::vec2(4.0, 0.0));
            if !rect.contains(at) || taken.iter().any(|t| t.intersects(r.expand(1.0))) {
                continue;
            }
            taken.push(r);
            painter.circle(at, 3.5, theme::G0, egui::Stroke::new(1.5, theme::BRASS));
            painter.rect_filled(r, 2.0, theme::G0.gamma_multiply(0.82));
            painter.galley(at + egui::vec2(6.0, -g.size().y / 2.0), g, theme::TX);
        }
    }
    if let Err(e) = &data.places {
        painter.text(rect.center_bottom() + egui::vec2(0.0, -40.0), egui::Align2::CENTER_BOTTOM, format!("No places: {e}"), theme::font(&egui::TextStyle::Body), theme::BAD);
    }
    if !data.failed.is_empty() {
        let all: Vec<String> = data.failed.iter().map(|(l, e)| format!("{l}: {e}")).collect();
        let text = format!("{} layers did not read; the map leaves them out", data.failed.len());
        let at = rect.center_top() + egui::vec2(0.0, 12.0);
        let r = painter.text(at, egui::Align2::CENTER_TOP, text, theme::font(&egui::TextStyle::Body), theme::BAD);
        ui.interact(r, ui.scope_id().with("level_map_failed"), egui::Sense::hover()).on_hover_text(all.join("\n"));
    }
    if let (true, Some((lo, hi))) = (m.lenses[1], bounds) {
        let r = s.rect_of(lo, hi);
        painter.rect(r, 0.0, theme::BRASS.gamma_multiply(0.07), egui::Stroke::new(1.5, theme::BRASS), egui::StrokeKind::Inside);
    }
    if resp.clicked() {
        m.place = hovered_place;
    }
    // The legend, the readout and the scale bar.
    let glass = |at: egui::Pos2, pivot: egui::Align2, lines: &[(Option<egui::Color32>, String)]| {
        let font = theme::font(&egui::TextStyle::Monospace);
        let galleys: Vec<_> = lines.iter().map(|(_, t)| painter.layout_no_wrap(t.clone(), font.clone(), theme::DIM)).collect();
        let w = galleys.iter().map(|g| g.size().x).fold(0.0, f32::max) + 16.0 + if lines.iter().any(|(c, _)| c.is_some()) { 14.0 } else { 0.0 };
        let h: f32 = galleys.iter().map(|g| g.size().y + 2.0).sum::<f32>() + 10.0;
        let r = pivot.anchor_size(at, egui::vec2(w, h));
        painter.rect(r, 4.0, theme::G0.gamma_multiply(0.85), egui::Stroke::new(1.0, theme::LINE), egui::StrokeKind::Inside);
        let mut y = r.top() + 5.0;
        for ((c, _), g) in lines.iter().zip(galleys) {
            let mut x = r.left() + 8.0;
            if let Some(c) = c {
                painter.rect_filled(egui::Rect::from_min_size(egui::pos2(x, y + 2.0), egui::vec2(9.0, 9.0)), 0.0, *c);
                x += 14.0;
            }
            let gh = g.size().y;
            painter.galley(egui::pos2(x, y), g, theme::DIM);
            y += gh + 2.0;
        }
    };
    if let (true, true, Some((d, state))) = (on_map, m.lenses[0], density) {
        let (amber, red) = d.chained();
        glass(
            rect.left_top() + egui::vec2(10.0, 10.0),
            egui::Align2::LEFT_TOP,
            &[
                (None, format!("ENTITIES PER 256 M CELL · {state}")),
                (Some(theme::BRASS), format!("{} to {CROWDED}  {amber} cells", BLOCK_ROWS + 1)),
                (Some(theme::BAD), format!("over {CROWDED}  {red} cells")),
            ],
        );
    }
    if let Some(p) = resp.hover_pos() {
        let w = s.to_world(p);
        let mut text = format!("x {:.0} z {:.0}", w[0], w[1]);
        if let Some(c) = grid_cell(w) {
            let (col, row) = cell_of(c);
            text = format!("cell {col},{row} · {text}");
            if let Some((d, _)) = density {
                text = format!("{text} · {} entities", d.cells[c]);
            }
        }
        glass(rect.left_bottom() + egui::vec2(10.0, -10.0), egui::Align2::LEFT_BOTTOM, &[(None, text)]);
    }
    let bar = scale_bar(s.scale);
    let label = if bar >= 1000.0 { format!("{} km", bar / 1000.0) } else { format!("{bar} m") };
    let g = painter.layout_no_wrap(label, theme::font(&egui::TextStyle::Monospace), theme::DIM);
    let length = bar / s.scale;
    let r = egui::Align2::RIGHT_BOTTOM.anchor_size(rect.right_bottom() + egui::vec2(-10.0, -10.0), egui::vec2(length + g.size().x + 26.0, g.size().y + 10.0));
    painter.rect(r, 4.0, theme::G0.gamma_multiply(0.85), egui::Stroke::new(1.0, theme::LINE), egui::StrokeKind::Inside);
    let y = r.center().y + 2.0;
    let x0 = r.left() + 8.0;
    let tick = egui::Stroke::new(1.0, theme::DIM);
    painter.line_segment([egui::pos2(x0, y), egui::pos2(x0 + length, y)], tick);
    painter.line_segment([egui::pos2(x0, y - 4.0), egui::pos2(x0, y)], tick);
    painter.line_segment([egui::pos2(x0 + length, y - 4.0), egui::pos2(x0 + length, y)], tick);
    painter.galley(egui::pos2(x0 + length + 10.0, r.top() + 5.0), g, theme::DIM);
    acts
}

/// The map's inspector cards: the chosen place, the grids, the fullest cells.
pub fn inspector(
    ui: &mut egui::Ui,
    data: Option<&MapData>,
    catalog: Option<&crate::levelpage::Catalog>,
    m: &mut MapUi,
    density: StateDensity,
    state: Option<&crate::levelstate::WorldState>,
) -> Vec<MapAct> {
    let mut acts = Vec::new();
    if let (Some(d), Some(c), Some(i)) = (data, catalog, m.place) {
        let place = d.places.as_ref().ok().and_then(|p| p.get(i));
        if let Some(p) = place {
            let mine: Vec<&crate::levelpage::Layer> = c.layers.iter().filter(|l| d.layer_at(l.hash) == At::Place(i)).collect();
            theme::card(ui, "Place", Some(&format!("{} layers", mine.len())), |ui| {
                ui.label(theme::disp_text(&p.label, theme::style_title(), theme::TX));
                let overlays = mine.iter().filter(|l| l.state).count();
                theme::kv(ui, "base layers", egui::RichText::new((mine.len() - overlays).to_string()));
                theme::kv(ui, "state overlays", egui::RichText::new(overlays.to_string()));
                if let Some(s) = state {
                    let on: Vec<_> = mine.iter().filter(|l| s.on.contains(&l.hash)).collect();
                    let on_n: usize = on.iter().map(|l| l.entities).sum();
                    theme::kv(ui, &format!("on in {}", s.name), egui::RichText::new(format!("{} · {}", on.len(), crate::app::commafy(on_n))));
                }
                theme::kv(ui, "every layer", egui::RichText::new(crate::app::commafy(mine.iter().map(|l| l.entities).sum())));
                ui.add_space(4.0);
                theme::eyebrow(ui, "By role");
                let mut roles: BTreeMap<&str, usize> = BTreeMap::new();
                for l in &mine {
                    *roles.entry(l.role.as_deref().unwrap_or(crate::levelpage::NO_ROLE)).or_default() += 1;
                }
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(3.0, 3.0);
                    for (role, n) in roles {
                        if theme::pill(ui, &format!("{role} {n}"), false).clicked() {
                            acts.push(MapAct::OpenPlace(p.label.clone(), Some(role.to_string())));
                        }
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button("Open layers").clicked() {
                        acts.push(MapAct::OpenPlace(p.label.clone(), None));
                    }
                    if ui.button("Show in 3D").clicked() {
                        let lo = p.outline.iter().fold([f32::MAX; 2], |a, q| [a[0].min(q[0]), a[1].min(q[1])]);
                        let hi = p.outline.iter().fold([f32::MIN; 2], |a, q| [a[0].max(q[0]), a[1].max(q[1])]);
                        acts.push(MapAct::Show3d(lo, hi));
                    }
                });
            });
        }
    }
    theme::card(ui, "Grids", None, |ui| {
        for (g, on) in GRIDS.iter().zip(m.grids.iter_mut()) {
            ui.horizontal(|ui| {
                if ui.checkbox(on, g.label).changed() {
                    acts.push(MapAct::Settings);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new(format!("{0} × {0}", g.cells)).monospace().color(theme::DIM));
                });
            });
        }
    });
    if let Some((d, state)) = density {
        theme::card(ui, "Fullest cells", Some(state), |ui| {
            let places = data.and_then(|d| d.places.as_ref().ok());
            for (cell, n) in d.fullest(8) {
                let (col, row) = cell_of(cell);
                let (lo, hi) = cell_rect(cell);
                let mid = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0];
                let place = places.and_then(|p| place_at(p, mid).map(|i| p[i].label.as_str())).unwrap_or("");
                let r = ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(format!("{col},{row}")).monospace().color(theme::DIM));
                    ui.label(place);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(egui::RichText::new(crate::app::commafy(n as usize)).monospace());
                    });
                });
                if r.response.interact(egui::Sense::click()).clicked() {
                    m.frame = Some((lo, hi));
                }
            }
        });
    }
    acts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(lo: f32, hi: f32) -> Vec<[f32; 2]> {
        vec![[lo, lo], [hi, lo], [hi, hi], [lo, hi]]
    }

    fn place(label: &str, outline: Vec<[f32; 2]>) -> Place {
        let area = area(&outline);
        Place { key: 0, entity: label.into(), label: label.into(), outline, area, within: None }
    }

    fn spot(x: f32, z: f32) -> Spot {
        Spot { at: [x, z], linked: false, key: 0, stored: [x, 0.0, z], quat: [0.0, 0.0, 0.0, 1.0] }
    }

    #[test]
    fn a_point_is_inside_an_outline_by_crossings() {
        let s = square(0.0, 10.0);
        assert!(inside(&s, [5.0, 5.0]));
        assert!(!inside(&s, [15.0, 5.0]));
        let l = vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [5.0, 10.0], [5.0, 5.0], [0.0, 5.0]];
        assert!(!inside(&l, [2.0, 8.0]), "the notch of an L");
        assert!(inside(&l, [8.0, 8.0]));
    }

    #[test]
    fn a_place_nests_in_the_smallest_place_holding_it() {
        let mut p = vec![place("City", square(0.0, 100.0)), place("Park", square(10.0, 20.0)), place("Region", square(-10.0, 200.0))];
        nest(&mut p);
        assert_eq!(p.iter().map(|p| p.within).collect::<Vec<_>>(), [Some(2), Some(0), None]);
        assert_eq!(outermost(&p, 1), 2);
        assert_eq!(place_at(&p, [15.0, 15.0]), Some(1));
    }

    #[test]
    fn a_layer_is_where_more_than_half_its_entities_are() {
        let mut p = vec![place("A", square(0.0, 10.0)), place("B", square(20.0, 30.0)), place("A park", square(1.0, 2.0))];
        nest(&mut p);
        assert_eq!(layer_at(&[spot(5.0, 5.0), spot(1.5, 1.5), spot(25.0, 25.0)], &p), At::Place(0), "a place holds what its parks hold");
        assert_eq!(layer_at(&[spot(5.0, 5.0), spot(25.0, 25.0)], &p), At::Several);
        assert_eq!(layer_at(&[spot(5.0, 5.0), spot(50.0, 50.0), spot(60.0, 60.0)], &p), At::Several);
        assert_eq!(layer_at(&[spot(50.0, 50.0)], &p), At::Outside);
        assert_eq!(layer_at(&[], &p), At::Empty);
    }

    /// An entity's partners are the unlinked entities of other layers within 5 cm of it, nearest first.
    #[test]
    fn swap_partners_stand_within_five_centimetres_in_other_layers() {
        let at = |key: u32, x: f32, linked: bool| Spot { key, linked, ..spot(x, 0.0) };
        let layers = HashMap::from([
            (1, Spots::of(vec![at(10, 0.0, false), at(11, 0.03, false)])),
            (2, Spots::of(vec![at(20, 0.04, false), at(21, 0.01, false), at(22, 0.0, true), at(23, 5.0, false)])),
            (3, Spots::of(vec![at(30, 0.06, false)])),
        ]);
        let m = MapData {
            level: "vz".into(),
            image: Err(String::new()),
            places: Ok(Vec::new()),
            layers,
            at: HashMap::new(),
            failed: Vec::new(),
            checks: LayerChecks::default(),
        };
        let keys: Vec<(u32, u32)> = m.partners(1, 10).iter().map(|(h, s)| (*h, s.key)).collect();
        assert_eq!(keys, [(2, 21), (2, 20)], "same layer, linked and too far are left out");
        assert!(m.partners(2, 22).is_empty(), "a linked entity has none");
        assert!(m.partners(9, 10).is_empty());
    }

    #[test]
    fn density_counts_what_the_grid_holds_by_its_cell() {
        let spots = Spots::of(vec![spot(-4096.0, -4096.0), spot(-3840.0, -4096.0), Spot { linked: true, ..spot(0.0, 0.0) }, spot(5000.0, 0.0)]);
        let layers = HashMap::from([(1, spots), (2, Spots::of(vec![spot(0.0, 0.0)]))]);
        let d = Density::of(&layers, &BTreeSet::from([1]));
        assert_eq!((d.cells[0], d.cells.iter().sum::<u32>(), d.outside, d.entities, d.layers), (1, 2, 1, 3, 1));
        assert_eq!(cell_of(1), (1, 0));
        assert_eq!(grid_cell([4095.0, -4096.0]), Some(31));
        assert_eq!(grid_cell([4096.0, 0.0]), None, "past the last column, not the next row's first");
        assert_eq!(cell_rect(33), ([-3840.0, -3840.0], [-3584.0, -3584.0]));
    }

    #[test]
    fn the_chained_and_the_crowded_cells_count_apart() {
        let mut d = Density { cells: vec![0; CELLS], outside: 0, entities: 0, layers: 0 };
        d.cells[3] = 32;
        d.cells[4] = 33;
        d.cells[5] = 321;
        assert_eq!(d.chained(), (1, 1));
        assert_eq!(d.fullest(2), [(5, 321), (4, 33)]);
    }

    #[test]
    fn the_tiles_give_the_map_its_extent() {
        let tiles: Vec<[f32; 2]> = (0..20).flat_map(|r| (0..20).map(move |c| [-3800.0 + 400.0 * c as f32, -3800.0 + 400.0 * r as f32])).collect();
        assert_eq!(tile_extent(&tiles).unwrap(), ([-4000.0, -4000.0], [4000.0, 4000.0]));
        assert!(tile_extent(&[[0.0, 0.0]]).is_err());
    }

    #[test]
    fn the_screen_mirrors_x_and_flips_z_as_the_image_does() {
        let s = Screen { rect: egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 800.0)), centre: [0.0, 0.0], scale: 10.0 };
        assert_eq!(s.to_screen([4000.0, 4000.0]), egui::pos2(0.0, 0.0), "the image's top left");
        assert_eq!(s.to_world(egui::pos2(800.0, 800.0)), [-4000.0, -4000.0]);
        let (c, k) = s.zoom(0.5, egui::pos2(0.0, 0.0), 1.0, 100.0);
        let z = Screen { centre: c, scale: k, ..s };
        assert_eq!(z.to_world(egui::pos2(0.0, 0.0)), [4000.0, 4000.0], "the point under the cursor stays");
        assert_eq!(scale_bar(10.0), 1000.0);
    }

    #[test]
    fn switches_are_named_by_label_in_any_case() {
        assert_eq!(switches(LENSES, &["density".into()]).unwrap(), [true, false]);
        assert!(switches(LENSES, &["Awake".into()]).unwrap_err().contains("Density, Layer bounds"));
        assert_eq!(switched(grid_labels(), [false, true, false]), ["Hibernation 256 m"]);
    }
}

/// Game-gated: the retail `vz` map.
#[cfg(all(test, feature = "retail"))]
mod retail {
    use super::*;

    #[test]
    fn the_vz_map_reads_its_image_places_and_every_layer() {
        let vz = crate::app::retail_vz_wad();
        let read = mercs2_engine::layers::LevelLayers::read(&vz, "vz", None, |_| None).unwrap();
        let want = Want {
            vz_wad: vz,
            level: "vz".into(),
            own: None,
            layers: read.rows.iter().map(|r| (r.hash, r.name.clone().unwrap_or_default())).collect(),
        };
        let new_game = read.master.new_game("vz", &read.rows);
        let done = AtomicUsize::new(0);
        let map = read_map(&want, &done);
        assert_eq!(done.load(Ordering::Relaxed), 925);
        assert!(map.failed.is_empty(), "{:?}", map.failed);
        let img = map.image.as_ref().unwrap();
        assert_eq!((img.width, img.height, img.min, img.max), (2048, 2048, [-4000.0; 2], [4000.0; 2]));
        let places = map.places.as_ref().unwrap();
        // 42 regions; DisableDBs has no LocalizedName.
        assert_eq!(places.len(), 41);
        assert!(places.iter().all(|p| p.entity != "DisableDBs"));
        // A place's own point is inside its outline but for two highways, thin strips with the point beside
        // them, and Cambias, whose point is in the notch of its L.
        let block = {
            let mut a = AssetSource::shipped(&want.vz_wad, None).unwrap();
            a.ecs_container(LAYER_TYPE_HASH, pandemic_hash_m2("vz_poi_lineregions")).unwrap().unwrap()
        };
        let pos: HashMap<u32, [f32; 3]> = placed_entities(&block).unwrap().into_iter().map(|e| (e.key, e.pos)).collect();
        let outside: BTreeSet<&str> = places.iter().filter(|p| !inside(&p.outline, [pos[&p.key][0], pos[&p.key][2]])).map(|p| p.entity.as_str()).collect();
        assert_eq!(outside, BTreeSet::from(["poi_Cambias", "poi_caracashighway", "poi_maracaibohighway"]));
        let maracaibo = places.iter().position(|p| p.entity == "poi_Maracaibo").unwrap();
        assert_eq!(places[maracaibo].within, None);
        let entities: usize = map.layers.values().map(|s| s.spots.len()).sum();
        assert_eq!(entities, 101_299);
        let d = Density::of(&map.layers, &new_game);
        assert_eq!(d.layers, 421);
        assert_eq!((d.entities, d.outside, d.chained()), (74_381, 0, (405, 45)));
        assert_eq!(d.fullest(3), [(342, 718), (580, 705), (309, 601)]);
        let mut by: BTreeMap<String, usize> = BTreeMap::new();
        for at in map.at.values() {
            *by.entry(map.at_label(*at).to_string()).or_default() += 1;
        }
        assert_eq!(by.values().sum::<usize>(), 925);
        assert_eq!(by.len(), 27);
        let n = |k: &str| by[k];
        assert_eq!((n("Maracaibo"), n("Caracas"), n(SEVERAL), n(OUTSIDE), n(EMPTY)), (34, 50, 146, 234, 11));
    }

    fn read_map(want: &Want, done: &AtomicUsize) -> MapData {
        read(want, done).unwrap()
    }
}
