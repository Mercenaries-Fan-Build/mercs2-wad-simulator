//! The Level page (`docs/modernization/workshop_pages/level_editor.md`): a level's layers in an outliner,
//! and the open one in the viewport (`crate::layerview`).
//!
//! One worker per level reads its layers (`layers::LevelLayers`, the shipped archives and the level's own
//! WAD) and then each layer the page opens; a second reads the map (`crate::levelmap`). The window never
//! waits on the archive.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::Arc;

use mercs2_engine::asset::AssetSource;
use mercs2_engine::layer_roles::Roles;
use mercs2_engine::layers::{LevelLayers, Lifecycle};
use mercs2_engine::worldutil::LAYER_TYPE_HASH;
use mercs2_formats::hash::pandemic_hash_m2;

use crate::app::commafy as commas;
use crate::gui::theme;
use crate::levelmap::{MapData, MapUi};

/// The level a page shows: where it is read from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub vz_wad: String,
    pub level: String,
    /// The level's own WAD; none for the base game's level.
    pub own: Option<PathBuf>,
}

/// One layer of the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layer {
    pub hash: u32,
    /// Its name, else its hash.
    pub label: String,
    pub named: bool,
    pub block: u16,
    pub entities: usize,
    pub lifecycle: Lifecycle,
    pub role: Option<String>,
    /// The mission it belongs to, in lower case.
    pub mission: Option<String>,
    /// Whether its name is a state's (`<level>_state_…`).
    pub state: bool,
    /// Where it is, once the map has read.
    pub place: Option<String>,
}

/// A level's layers, by name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Catalog {
    pub layers: Vec<Layer>,
    /// Each script that did not read or run, and why.
    pub failed: Vec<(String, String)>,
}

impl Catalog {
    pub fn of(read: &LevelLayers) -> Catalog {
        let roles = Roles::shipped();
        let (lifecycles, role) = (read.lifecycles(), roles.of(&read.level, &read.rows, &read.targets));
        let mut slots: HashMap<u32, BTreeSet<&str>> = HashMap::new();
        for t in &read.targets {
            for layer in t.slots.values() {
                slots.entry(pandemic_hash_m2(layer)).or_default().insert(&t.script);
            }
        }
        let state = format!("{}_state_", read.level.to_ascii_lowercase());
        let mut layers: Vec<Layer> = read
            .rows
            .iter()
            .map(|r| {
                let name = r.name.as_deref().unwrap_or_default().to_ascii_lowercase();
                let script = slots.get(&r.hash).and_then(|s| s.iter().next());
                Layer {
                    hash: r.hash,
                    label: r.name.clone().unwrap_or_else(|| format!("0x{:08X}", r.hash)),
                    named: r.name.is_some(),
                    block: r.home.block,
                    entities: r.entities,
                    lifecycle: lifecycles[&r.hash],
                    role: role[&r.hash].map(str::to_string),
                    mission: mission_in(&name).or_else(|| script.map(|s| s.to_ascii_lowercase())),
                    state: name.starts_with(&state),
                    place: None,
                }
            })
            .collect();
        layers.sort_by_key(|l| l.label.to_ascii_lowercase());
        Catalog { layers, failed: read.failed.clone() }
    }
}

/// The first mission id of a lower-case layer name: three letters, `con`, `job` or `lif`, three digits.
fn mission_in(name: &str) -> Option<String> {
    let b = name.as_bytes();
    (0..b.len().saturating_sub(8))
        .find(|&i| {
            let id = &b[i..i + 9];
            (i == 0 || b[i - 1] == b'_')
                && id[..3].iter().all(u8::is_ascii_lowercase)
                && [&b"con"[..], b"job", b"lif"].contains(&&id[3..6])
                && id[6..].iter().all(u8::is_ascii_digit)
        })
        .map(|i| name[i..i + 9].to_string())
}

/// What the outliner groups by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum GroupBy {
    Place,
    #[default]
    Role,
    Mission,
    Lifecycle,
}

impl GroupBy {
    pub const ALL: [GroupBy; 4] = [GroupBy::Place, GroupBy::Role, GroupBy::Mission, GroupBy::Lifecycle];

    pub fn label(self) -> &'static str {
        match self {
            GroupBy::Place => "Place",
            GroupBy::Role => "Role",
            GroupBy::Mission => "Mission",
            GroupBy::Lifecycle => "Lifecycle",
        }
    }

    /// The grouping called `label`.
    pub fn named(label: &str) -> Option<GroupBy> {
        Self::ALL.into_iter().find(|g| g.label().eq_ignore_ascii_case(label))
    }
}

pub fn lifecycle_label(l: Lifecycle) -> &'static str {
    match l {
        Lifecycle::Static => "Static list",
        Lifecycle::Root => "Level root",
        Lifecycle::NewGame => "New game",
        Lifecycle::Story => "Story switch",
        Lifecycle::Mission => "Mission script",
        Lifecycle::StaticBlock => "In a static layer's block",
        Lifecycle::Unrequested => "No Lua request found",
    }
}

/// The roles in the order the outliner lists them. A role the rules name and this does not comes after.
const ROLE_ORDER: [&str; 31] = [
    "Terrain",
    "Level root",
    "Area",
    "Job sites",
    "Faction sites",
    "Roads",
    "Scrub",
    "Foliage",
    "Far stand-ins",
    "Billboards",
    "Regions",
    "Locations",
    "Sound",
    "Test",
    "Pristine",
    "Staging",
    "Defenses",
    "Destroyed",
    "Captured",
    "Hostiles",
    "Act",
    "Aftermath",
    "Free roam",
    "Mission",
    "Mission part",
    "Difficulty",
    "Co-op split",
    "Interior",
    "Cinematic",
    "Stand-in pair",
    "Residue",
];
pub(crate) const NO_ROLE: &str = "No role";
const READING_PLACES: &str = "Reading where the layers are";
const NO_MISSION: &str = "No mission";

fn role_color(role: &str) -> egui::Color32 {
    match role {
        "Pristine" => theme::GOOD,
        "Defenses" | "Hostiles" => theme::BAD,
        "Captured" => theme::BRASS,
        "Staging" | "Act" | "Free roam" => theme::BRASS_DK,
        "Destroyed" | "Aftermath" => theme::FAINT,
        _ => theme::DIM,
    }
}

/// A group of the outliner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    /// The heading to draw before it, and how many layers are under it.
    pub section: Option<(&'static str, usize)>,
    /// Which heading it is under: a group of one name can be under each.
    pub state: bool,
    pub name: String,
    /// Indices into [`Catalog::layers`].
    pub layers: Vec<usize>,
    pub entities: usize,
}

/// The groups of `by`, of the layers whose name holds `filter` and, with `place`, that are there. Every
/// layer it lets through is in one.
pub fn groups(c: &Catalog, by: GroupBy, filter: &str, place: Option<&str>) -> Vec<Group> {
    let filter = filter.trim().to_ascii_lowercase();
    // (section, order in it, name): what a group sorts by.
    let mut found: BTreeMap<(usize, usize, String), Vec<usize>> = BTreeMap::new();
    for (i, l) in c.layers.iter().enumerate() {
        if !l.label.to_ascii_lowercase().contains(&filter) || place.is_some_and(|p| l.place.as_deref() != Some(p)) {
            continue;
        }
        let key = match by {
            GroupBy::Place => {
                let name = l.place.as_deref().unwrap_or(READING_PLACES);
                // The places by name, then the layers no one place holds.
                let at = [crate::levelmap::SEVERAL, crate::levelmap::OUTSIDE, crate::levelmap::EMPTY, crate::levelmap::UNREAD, crate::levelmap::NO_PLACES, READING_PLACES]
                    .iter()
                    .position(|n| *n == name)
                    .map_or(0, |k| k + 1);
                (0, at, name.to_string())
            }
            GroupBy::Role => {
                let name = l.role.as_deref().unwrap_or(NO_ROLE);
                let at = ROLE_ORDER.iter().position(|r| *r == name).unwrap_or(ROLE_ORDER.len() + usize::from(l.role.is_none()));
                (usize::from(l.state), at, name.to_string())
            }
            GroupBy::Mission => match &l.mission {
                Some(m) => (0, 0, m.clone()),
                None => (0, 1, NO_MISSION.to_string()),
            },
            GroupBy::Lifecycle => (0, l.lifecycle as usize, lifecycle_label(l.lifecycle).to_string()),
        };
        found.entry(key).or_default().push(i);
    }
    let mut sections = [0; 2];
    for ((s, ..), layers) in &found {
        sections[*s] += layers.len();
    }
    let mut last = None;
    found
        .into_iter()
        .map(|((s, _, name), layers)| {
            let begins = by == GroupBy::Role && last.replace(s) != Some(s);
            let entities = layers.iter().map(|&i| c.layers[i].entities).sum();
            let section = begins.then(|| (["BASE WORLD", "STATE OVERLAYS"][s], sections[s]));
            Group { section, state: s == 1, name, layers, entities }
        })
        .collect()
}

/// What the workers send.
enum Sent {
    Catalog(Result<Box<Catalog>, String>),
    /// A layer's container, by hash.
    Layer(u32, Result<Vec<u8>, String>),
    Map(Result<Box<MapData>, String>),
}

struct Worker {
    source: Source,
    ask: Sender<u32>,
    got: Receiver<Sent>,
    /// Layers the map worker has read, of how many.
    mapped: Arc<AtomicUsize>,
    layers: Arc<AtomicUsize>,
}

impl Worker {
    fn start(source: Source, names: HashMap<u32, String>) -> Worker {
        let (ask, asked) = std::sync::mpsc::channel::<u32>();
        let (send, got) = std::sync::mpsc::channel();
        let (mapped, layers) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let s = source.clone();
        let (done, total) = (mapped.clone(), layers.clone());
        std::thread::spawn(move || {
            let own = s.own.as_ref().map(|p| p.to_string_lossy().into_owned());
            let read = LevelLayers::read(&s.vz_wad, &s.level, own.as_deref(), |h| names.get(&h).cloned());
            if let Ok(r) = &read {
                let want = crate::levelmap::Want {
                    vz_wad: s.vz_wad.clone(),
                    level: s.level.clone(),
                    own: own.clone(),
                    layers: r.rows.iter().map(|l| (l.hash, l.name.clone().unwrap_or_else(|| format!("0x{:08X}", l.hash)))).collect(),
                    new_game: r.master.new_game(&r.level, &r.rows),
                };
                total.store(want.layers.len(), Ordering::Relaxed);
                let send = send.clone();
                std::thread::spawn(move || {
                    let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::levelmap::read(&want, &done)))
                        .unwrap_or_else(|_| Err("the map's reader stopped before it finished".into()));
                    // The page may have gone; then nothing waits for it.
                    let _ = send.send(Sent::Map(read.map(Box::new)));
                });
            }
            if send.send(Sent::Catalog(read.map(|r| Box::new(Catalog::of(&r))))).is_err() {
                return;
            }
            let mut assets = AssetSource::shipped(&s.vz_wad, own.as_deref());
            // Ends when the page drops its side.
            for hash in asked {
                let layer = match &mut assets {
                    Ok(a) => a.ecs_container(LAYER_TYPE_HASH, hash).and_then(|c| c.ok_or_else(|| "no container".to_string())),
                    Err(e) => Err(e.clone()),
                };
                if send.send(Sent::Layer(hash, layer)).is_err() {
                    return;
                }
            }
        });
        Worker { source, ask, got, mapped, layers }
    }
}

/// A layer the worker has read, to open.
pub struct Opened {
    pub layer: Layer,
    pub container: Vec<u8>,
}

/// What a frame of the page asks of the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LevelAct {
    /// Read and open the layer.
    Open(u32),
    GroupBy(GroupBy),
    Map(crate::levelmap::MapAct),
    Mode(crate::levelmap::Mode),
}

/// A group, across reads of the level: its grouping, its heading and its name.
type Fold = (&'static str, bool, String);

#[derive(Default)]
pub struct Page {
    pub group: GroupBy,
    filter: String,
    /// The groups folded open.
    unfolded: BTreeSet<Fold>,
    worker: Option<Worker>,
    catalog: Option<Result<Box<Catalog>, String>>,
    /// The layer asked for and not yet read.
    asked: Option<u32>,
    /// Put this layer's row in view on the next frame.
    follow: Option<u32>,
    /// Scroll to this line on the next frame.
    top: Option<usize>,
    /// The map, or why there is none; `None` while it is read.
    map: Option<Result<Box<MapData>, String>>,
    /// Entities per hibernation cell at a new game, once the map has read.
    density: Option<crate::levelmap::Density>,
    pub map_ui: MapUi,
    /// Show only the layers of this place.
    pub place: Option<String>,
}

impl Page {
    /// Show `source`: start reading it unless it is the one shown. `names` are the layers' by hash.
    pub fn show(&mut self, source: Source, names: impl FnOnce() -> HashMap<u32, String>) {
        if self.worker.as_ref().is_some_and(|w| w.source == source) {
            return;
        }
        *self = Page {
            group: self.group,
            filter: std::mem::take(&mut self.filter),
            unfolded: std::mem::take(&mut self.unfolded),
            map_ui: self.map_ui.kept(),
            ..Page::default()
        };
        self.worker = Some(Worker::start(source, names()));
    }

    pub fn set_filter(&mut self, filter: &str) {
        self.filter = filter.to_string();
    }

    /// Fold open the group called `name`, in any case, of the grouping shown, under each heading it has.
    pub fn unfold(&mut self, name: &str) -> Result<(), String> {
        let c = self.catalog().ok_or("the level's layers are still being read")?.map_err(str::to_string)?;
        let (by, all) = (self.group.label(), groups(c, self.group, "", None));
        let found: Vec<Fold> =
            all.iter().filter(|g| g.name.eq_ignore_ascii_case(name)).map(|g| (by, g.state, g.name.clone())).collect();
        if found.is_empty() {
            let names: Vec<&str> = all.iter().map(|g| g.name.as_str()).collect();
            return Err(format!("no {by} group named {name:?}; there are {}", names.join(", ")));
        }
        self.unfolded.extend(found);
        Ok(())
    }

    /// Read again whatever is shown next.
    pub fn forget(&mut self) {
        self.worker = None;
        self.catalog = None;
        self.asked = None;
        self.map = None;
        self.density = None;
        self.place = None;
    }

    /// What the map view draws from, with its view to change.
    pub fn map_view(&mut self) -> (Option<&Result<Box<MapData>, String>>, &mut MapUi, crate::levelmap::StateDensity<'_>) {
        (self.map.as_ref(), &mut self.map_ui, self.density.as_ref().map(|d| (d, "New game")))
    }

    /// What the map's inspector draws from, with its view to change.
    pub fn map_inspector(&mut self) -> (Option<&MapData>, Option<&Catalog>, &mut MapUi, crate::levelmap::StateDensity<'_>) {
        let map = self.map.as_ref().and_then(|m| m.as_deref().ok());
        let catalog = self.catalog.as_ref().and_then(|c| c.as_deref().ok());
        (map, catalog, &mut self.map_ui, self.density.as_ref().map(|d| (d, "New game")))
    }

    /// Layer `open`'s rectangle on the map.
    pub fn layer_bounds(&self, open: Option<u32>) -> Option<([f32; 2], [f32; 2])> {
        self.map().and_then(Result::ok)?.layers.get(&open?)?.bounds
    }

    /// What Frame selection frames: the open layer, else the chosen place.
    pub fn selection(&self, open: Option<u32>) -> Option<([f32; 2], [f32; 2])> {
        self.layer_bounds(open).or_else(|| {
            let p = &self.map().and_then(Result::ok)?.places.as_ref().ok()?[self.map_ui.place?];
            let lo = p.outline.iter().fold([f32::MAX; 2], |a, q| [a[0].min(q[0]), a[1].min(q[1])]);
            let hi = p.outline.iter().fold([f32::MIN; 2], |a, q| [a[0].max(q[0]), a[1].max(q[1])]);
            Some((lo, hi))
        })
    }

    /// Give each layer of the catalog its place, once both are read.
    fn place_layers(&mut self) {
        let (Some(Ok(c)), Some(Ok(m))) = (&mut self.catalog, &self.map) else { return };
        for l in &mut c.layers {
            l.place = Some(m.at_label(m.layer_at(l.hash)).to_string());
        }
    }

    /// The map, or why there is none; `None` while it is read.
    pub fn map(&self) -> Option<Result<&MapData, &str>> {
        self.map.as_ref().map(|m| m.as_deref().map_err(String::as_str))
    }

    /// Layers the map has read, of how many.
    pub fn map_progress(&self) -> (usize, usize) {
        self.worker.as_ref().map_or((0, 0), |w| (w.mapped.load(Ordering::Relaxed), w.layers.load(Ordering::Relaxed)))
    }

    /// Show only the layers of place `name`, by role; with `role`, that role's group open.
    pub fn open_place(&mut self, name: &str, role: Option<&str>) {
        self.place = Some(name.to_string());
        self.group = GroupBy::Role;
        if let Some(r) = role {
            for state in [false, true] {
                self.unfolded.insert((GroupBy::Role.label(), state, r.to_string()));
            }
        }
        self.top = Some(0);
    }

    /// The catalog, or why there is none; `None` while it is read.
    pub fn catalog(&self) -> Option<Result<&Catalog, &str>> {
        self.catalog.as_ref().map(|c| c.as_deref().map_err(String::as_str))
    }

    /// Whether the worker has yet to answer.
    pub fn is_reading(&self) -> bool {
        self.worker.is_some() && (self.catalog.is_none() || self.asked.is_some())
    }

    /// The layer called `name`, in any case.
    pub fn named(&self, name: &str) -> Result<&Layer, String> {
        let c = self.catalog().ok_or("the level's layers are still being read")?.map_err(str::to_string)?;
        c.layers.iter().find(|l| l.label.eq_ignore_ascii_case(name)).ok_or_else(|| format!("no layer named {name:?}"))
    }

    /// Ask for layer `hash`, and show its row.
    pub fn open(&mut self, hash: u32) -> Result<(), String> {
        let w = self.worker.as_ref().ok_or("no level is open")?;
        w.ask.send(hash).map_err(|_| "the level's reader has stopped".to_string())?;
        self.asked = Some(hash);
        self.reveal(hash);
        Ok(())
    }

    /// Unfold the group of layer `hash` and scroll to its row.
    fn reveal(&mut self, hash: u32) {
        let Some(Ok(c)) = &self.catalog else { return };
        let Some(i) = c.layers.iter().position(|l| l.hash == hash) else { return };
        let group = groups(c, self.group, &self.filter, self.place.as_deref()).into_iter().find(|g| g.layers.contains(&i));
        if let Some(g) = group {
            self.unfolded.insert((self.group.label(), g.state, g.name));
            self.follow = Some(hash);
        }
    }

    /// Take what the worker sent: the layer last asked for, once it is read.
    pub fn poll(&mut self) -> Option<Result<Opened, String>> {
        let mut opened = None;
        while let Some(w) = &self.worker {
            match w.got.try_recv() {
                Ok(Sent::Catalog(c)) => {
                    self.catalog = Some(c);
                    self.place_layers();
                }
                Ok(Sent::Map(m)) => {
                    self.density = m.as_ref().ok().map(|m| crate::levelmap::Density::of(&m.layers, &m.new_game));
                    self.map = Some(m);
                    self.place_layers();
                }
                // A layer asked for before another is not opened.
                Ok(Sent::Layer(hash, _)) if self.asked != Some(hash) => {}
                Ok(Sent::Layer(hash, read)) => {
                    self.asked = None;
                    let layer = self.catalog().and_then(Result::ok).and_then(|c| c.layers.iter().find(|l| l.hash == hash)).cloned();
                    opened = Some(match (layer, read) {
                        (Some(layer), Ok(container)) => Ok(Opened { layer, container }),
                        (Some(l), Err(e)) => Err(format!("{}: {e}", l.label)),
                        (None, _) => Err(format!("0x{hash:08X}: not a layer of the level")),
                    });
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if self.is_reading() {
                        self.catalog = Some(Err("the level's reader stopped before it finished".into()));
                        self.asked = None;
                    }
                    break;
                }
            }
        }
        opened
    }
}

const ROW: f32 = 20.0;

/// The outliner. `open` is the layer in the viewport; `menu` draws a layer's row menu.
pub fn navigator(
    ui: &mut egui::Ui,
    page: &mut Page,
    open: Option<u32>,
    menu: &mut dyn FnMut(&mut egui::Ui, &Layer),
) -> Vec<LevelAct> {
    let mut acts = Vec::new();
    ui.horizontal(|ui| {
        ui.label(theme::disp_text("LAYERS", theme::style_title(), theme::TX));
        if let Some(Ok(c)) = page.catalog() {
            ui.label(egui::RichText::new(commas(c.layers.len())).monospace().color(theme::DIM));
        }
    });
    ui.add_space(7.0);
    theme::filter_field(ui, &mut page.filter);
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        for g in GroupBy::ALL {
            if theme::pill(ui, g.label(), page.group == g).clicked() && page.group != g {
                acts.push(LevelAct::GroupBy(g));
            }
        }
    });
    if let Some(p) = page.place.clone() {
        if theme::pill(ui, &format!("{p}  \u{d7}"), true).on_hover_text("Show every place's layers").clicked() {
            page.place = None;
        }
    }
    ui.add_space(6.0);
    let catalog = match &page.catalog {
        None => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(egui::RichText::new("Reading the level's layers").color(theme::DIM));
            });
            return acts;
        }
        Some(Err(e)) => {
            ui.label(egui::RichText::new(e).color(theme::BAD));
            return acts;
        }
        Some(Ok(c)) => c,
    };
    if !catalog.failed.is_empty() {
        let n = catalog.failed.len();
        let text = if n == 1 { "1 script not read".to_string() } else { format!("{n} scripts not read") };
        let all: Vec<String> = catalog.failed.iter().map(|(s, e)| format!("{s}: {e}")).collect();
        ui.label(egui::RichText::new(text).color(theme::BAD)).on_hover_text(all.join("\n"));
    }
    let shown = groups(catalog, page.group, &page.filter, page.place.as_deref());
    let by = page.group.label();
    let mut lines = Vec::new();
    for (g, group) in shown.iter().enumerate() {
        if let Some((name, n)) = group.section {
            lines.push(Line::Section(name, n));
        }
        lines.push(Line::Group(g));
        // A filter shows what it found.
        if !page.filter.trim().is_empty() || page.unfolded.contains(&(by, group.state, group.name.clone())) {
            lines.extend(group.layers.iter().map(|&i| Line::Layer(i)));
        }
    }
    if lines.is_empty() {
        ui.label(egui::RichText::new("No layer has that in its name").color(theme::DIM));
        return acts;
    }
    let mut area = theme::scroll_vertical().id_salt("level_layers").auto_shrink([false, false]);
    if let Some(hash) = page.follow.take() {
        if let Some(at) = lines.iter().position(|l| matches!(l, Line::Layer(i) if catalog.layers[*i].hash == hash)) {
            area = area.vertical_scroll_offset((at.saturating_sub(4)) as f32 * ROW);
        }
    }
    if let Some(at) = page.top.take() {
        area = area.vertical_scroll_offset(at as f32 * ROW);
    }
    let mut fold = None;
    let mut span = ui.available_rect_before_wrap().x_range();
    ui.spacing_mut().item_spacing.y = 0.0;
    let list = area.show_rows(ui, ROW, lines.len(), |ui, range| {
        for line in &lines[range] {
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), egui::Sense::click());
            span = rect.x_range();
            match line {
                Line::Section(name, n) => {
                    let end = row_end(ui, rect, n.to_string());
                    row_text(ui, rect, rect.left()..=end, name, theme::font(&theme::style_eyebrow()), theme::DIM);
                }
                Line::Group(g) => {
                    let group = &shown[*g];
                    group_row(ui, rect, resp.hovered(), group, page.group);
                    if resp.clicked() {
                        fold = Some((by, group.state, group.name.clone()));
                    }
                }
                Line::Layer(i) => {
                    let layer = &catalog.layers[*i];
                    let is_open = open == Some(layer.hash);
                    if is_open {
                        ui.painter().rect_filled(rect, 3.0, theme::BRASS_SOFT);
                    } else if resp.hovered() {
                        ui.painter().rect_filled(rect, 3.0, theme::G3);
                    }
                    let end = row_end(ui, rect, commas(layer.entities));
                    let color = if is_open { theme::BRASS } else { theme::TX };
                    let body = theme::font(&egui::TextStyle::Body);
                    let cut = row_text(ui, rect, rect.left() + 14.0..=end, &layer.label, body, color);
                    let resp = if cut { resp.on_hover_text(&layer.label) } else { resp };
                    if resp.clicked() {
                        acts.push(LevelAct::Open(layer.hash));
                    }
                    theme::context_menu(&resp, |ui| menu(ui, layer));
                }
            }
        }
    });
    // The heading of the group at the top stays in view while its layers scroll under it.
    let offset = list.state.clamped_offset().y;
    if let Some((at, g, up)) = held_heading(&lines, offset) {
        let group = &shown[g];
        let top = list.inner_rect.top() - up;
        let rect = egui::Rect::from_x_y_ranges(span, top..=top + ROW);
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(list.inner_rect));
        ui.set_clip_rect(list.inner_rect.intersect(ui.clip_rect()));
        let resp = ui.interact(rect, ui.scope_id().with("level_held_heading"), egui::Sense::click());
        ui.painter().rect_filled(rect, 0.0, theme::G1);
        group_row(&ui, rect, resp.hovered(), group, page.group);
        if resp.clicked() {
            fold = Some((by, group.state, group.name.clone()));
            page.top = Some(at);
        }
    }
    if let Some(key) = fold {
        if !page.unfolded.remove(&key) {
            page.unfolded.insert(key);
        }
    }
    acts
}

/// A line of the outliner.
enum Line {
    Section(&'static str, usize),
    /// Index into the groups shown.
    Group(usize),
    /// Index into [`Catalog::layers`].
    Layer(usize),
}

/// The group heading to hold at the top of a list scrolled to `offset`: its line, its group, and how far
/// the next heading has pushed it up. None where the top edge is not below a group's heading.
fn held_heading(lines: &[Line], offset: f32) -> Option<(usize, usize, f32)> {
    let first = ((offset / ROW) as usize).min(lines.len().checked_sub(1)?);
    let at = (0..=first).rev().find(|&i| !matches!(lines[i], Line::Layer(_)))?;
    let Line::Group(group) = lines[at] else { return None };
    if at as f32 * ROW >= offset {
        return None;
    }
    let next = (at + 1..lines.len()).find(|&i| !matches!(lines[i], Line::Layer(_))).unwrap_or(lines.len());
    Some((at, group, (offset + ROW - next as f32 * ROW).max(0.0)))
}

/// Draw `text` at a row's right edge: where it starts.
fn row_end(ui: &egui::Ui, rect: egui::Rect, text: String) -> f32 {
    let g = ui.painter().layout_no_wrap(text, theme::font(&egui::TextStyle::Monospace), theme::DIM);
    let at = egui::pos2(rect.right() - 5.0 - g.size().x, rect.center().y - g.size().y / 2.0);
    ui.painter().galley(at, g, theme::DIM);
    at.x
}

/// Draw `text` in a row over `x`, cut to fit: whether it was cut.
fn row_text(
    ui: &egui::Ui,
    rect: egui::Rect,
    x: std::ops::RangeInclusive<f32>,
    text: &str,
    font: egui::FontId,
    color: egui::Color32,
) -> bool {
    let (x, end) = x.into_inner();
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width((end - x - 6.0).max(0.0));
    let g = ui.painter().layout_job(job);
    let cut = g.elided;
    ui.painter().galley(egui::pos2(x, rect.center().y - g.size().y / 2.0), g, color);
    cut
}

fn group_row(ui: &egui::Ui, rect: egui::Rect, hovered: bool, group: &Group, by: GroupBy) {
    if hovered {
        ui.painter().rect_filled(rect, 3.0, theme::G3);
    }
    let end = row_end(ui, rect, format!("{} · {}", group.layers.len(), commas(group.entities)));
    let color = if by == GroupBy::Role { role_color(&group.name) } else { theme::DIM };
    let dot = egui::Rect::from_center_size(egui::pos2(rect.left() + 4.0, rect.center().y), egui::vec2(7.0, 7.0));
    ui.painter().rect_filled(dot, 2.0, color);
    row_text(ui, rect, rect.left() + 14.0..=end, &group.name, theme::font(&egui::TextStyle::Body), theme::TX);
}

/// The level and the open layer, as the command bar shows them.
pub fn breadcrumb(page: &Page, open: Option<u32>) -> Option<&str> {
    let c = page.catalog()?.ok()?;
    c.layers.iter().find(|l| Some(l.hash) == open).map(|l| l.label.as_str())
}

/// The open layer's role, lifecycle and mission, in its card's header.
pub fn tags(ui: &mut egui::Ui, page: &Page, open: u32) {
    let Some(layer) = page.catalog().and_then(Result::ok).and_then(|c| c.layers.iter().find(|l| l.hash == open)) else { return };
    ui.spacing_mut().item_spacing.x = 4.0;
    let role = layer.role.as_deref().unwrap_or(NO_ROLE);
    theme::tag(ui, role, Some(role_color(role)).filter(|c| *c != theme::DIM));
    theme::tag(ui, lifecycle_label(layer.lifecycle), None);
    if let Some(m) = &layer.mission {
        theme::tag(ui, m, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(name: &str, role: Option<&str>, lifecycle: Lifecycle, entities: usize) -> Layer {
        Layer {
            hash: pandemic_hash_m2(name),
            label: name.into(),
            named: true,
            block: 0,
            entities,
            lifecycle,
            role: role.map(str::to_string),
            mission: mission_in(name),
            state: name.starts_with("vz_state_"),
            place: None,
        }
    }

    fn catalog() -> Catalog {
        Catalog {
            layers: vec![
                layer("vz_car_city", Some("Area"), Lifecycle::Static, 5000),
                layer("vz_state_pmccon001", Some("Mission"), Lifecycle::Mission, 200),
                layer("vz_state_pmccon001_pristine", Some("Pristine"), Lifecycle::NewGame, 30),
                layer("vz_state_odd", None, Lifecycle::Unrequested, 4),
                layer("vz_terrain", Some("Terrain"), Lifecycle::Static, 400),
            ],
            failed: Vec::new(),
        }
    }

    #[test]
    fn a_mission_is_the_id_in_the_name() {
        assert_eq!(mission_in("vz_state_pmccon001_pristine").as_deref(), Some("pmccon001"));
        assert_eq!(mission_in("vz_state_oiljob012_03").as_deref(), Some("oiljob012"));
        assert_eq!(mission_in("vz_car_city"), None);
        assert_eq!(mission_in("vz_state_xpmccon001"), None, "an id starts a part of the name");
        assert_eq!(mission_in("con"), None);
    }

    #[test]
    fn every_layer_is_in_one_group_whatever_it_groups_by() {
        let c = catalog();
        for by in GroupBy::ALL {
            let mut all: Vec<usize> = groups(&c, by, "", None).into_iter().flat_map(|g| g.layers).collect();
            all.sort_unstable();
            assert_eq!(all, [0, 1, 2, 3, 4], "{by:?}");
        }
    }

    #[test]
    fn roles_are_listed_as_the_board_does_under_their_headings() {
        let got: Vec<_> = groups(&catalog(), GroupBy::Role, "", None).into_iter().map(|g| (g.section, g.name, g.entities)).collect();
        assert_eq!(
            got,
            [
                (Some(("BASE WORLD", 2)), "Terrain".to_string(), 400),
                (None, "Area".to_string(), 5000),
                (Some(("STATE OVERLAYS", 3)), "Pristine".to_string(), 30),
                (None, "Mission".to_string(), 200),
                (None, NO_ROLE.to_string(), 4),
            ]
        );
    }

    #[test]
    fn the_board_and_the_rules_have_the_same_roles() {
        let shipped = Roles::shipped();
        let (mut rules, mut board) = (shipped.names(), ROLE_ORDER.to_vec());
        rules.sort_unstable();
        board.sort_unstable();
        assert_eq!(rules, board);
    }

    #[test]
    fn a_filter_keeps_what_has_it_in_its_name_in_any_case() {
        let got: Vec<usize> = groups(&catalog(), GroupBy::Mission, " PMCcon001 ", None).into_iter().flat_map(|g| g.layers).collect();
        assert_eq!(got, [1, 2]);
        assert!(groups(&catalog(), GroupBy::Role, "nothing", None).is_empty());
    }

    #[test]
    fn layers_of_no_mission_come_last() {
        let got: Vec<String> = groups(&catalog(), GroupBy::Mission, "", None).into_iter().map(|g| g.name).collect();
        assert_eq!(got, ["pmccon001", NO_MISSION]);
    }

    /// A page with no worker behind it, its catalog read.
    fn page() -> (Page, Sender<Sent>, Receiver<u32>) {
        let (ask, asked) = std::sync::mpsc::channel();
        let (send, got) = std::sync::mpsc::channel();
        let source = Source { vz_wad: "vz.wad".into(), level: "vz".into(), own: None };
        let (mapped, layers) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let mut p = Page { worker: Some(Worker { source, ask, got, mapped, layers }), ..Page::default() };
        send.send(Sent::Catalog(Ok(Box::new(catalog())))).unwrap();
        assert!(p.poll().is_none());
        (p, send, asked)
    }

    #[test]
    fn a_layer_opens_by_its_name_in_any_case_when_the_worker_has_read_it() {
        let (mut p, send, asked) = page();
        let hash = p.named("VZ_Terrain").unwrap().hash;
        assert!(p.named("vz_terrai").is_err());
        p.open(hash).unwrap();
        assert_eq!(asked.recv().unwrap(), hash);
        assert!(p.is_reading() && p.poll().is_none());
        send.send(Sent::Layer(hash, Ok(vec![1, 2]))).unwrap();
        let opened = p.poll().unwrap().unwrap();
        assert_eq!((opened.layer.label.as_str(), opened.container), ("vz_terrain", vec![1, 2]));
        assert!(!p.is_reading());
    }

    #[test]
    fn the_layer_asked_for_last_is_the_one_that_opens() {
        let (mut p, send, _asked) = page();
        let (a, b) = (p.named("vz_terrain").unwrap().hash, p.named("vz_car_city").unwrap().hash);
        p.open(a).unwrap();
        p.open(b).unwrap();
        send.send(Sent::Layer(a, Ok(vec![1]))).unwrap();
        assert!(p.poll().is_none() && p.is_reading());
        send.send(Sent::Layer(b, Ok(vec![2]))).unwrap();
        assert_eq!(p.poll().unwrap().unwrap().container, [2]);
    }

    #[test]
    fn a_reader_that_stops_is_an_error_and_not_a_wait() {
        let (mut p, send, _asked) = page();
        p.open(p.named("vz_terrain").unwrap().hash).unwrap();
        drop(send);
        assert!(p.poll().is_none());
        assert!(!p.is_reading());
        assert!(p.catalog().unwrap().is_err());
    }

    #[test]
    fn a_layer_that_does_not_read_says_which_and_why() {
        let (mut p, send, _asked) = page();
        let hash = p.named("vz_terrain").unwrap().hash;
        p.open(hash).unwrap();
        send.send(Sent::Layer(hash, Err("no container".into()))).unwrap();
        assert_eq!(p.poll().unwrap().err().unwrap(), "vz_terrain: no container");
    }

    #[test]
    fn opening_a_layer_unfolds_its_group() {
        let (mut p, _send, _asked) = page();
        p.open(p.named("vz_state_pmccon001_pristine").unwrap().hash).unwrap();
        assert!(p.unfolded.contains(&("Role", true, "Pristine".to_string())));
        assert!(!p.unfolded.contains(&("Role", false, "Pristine".to_string())), "one of its name under the other heading stays");
    }

    #[test]
    fn a_groups_heading_is_held_until_the_next_one_pushes_it_off() {
        let lines = [
            Line::Section("BASE WORLD", 2),
            Line::Group(0),
            Line::Layer(0),
            Line::Layer(1),
            Line::Group(1),
        ];
        assert_eq!(held_heading(&lines, 0.0), None, "the heading is in view");
        assert_eq!(held_heading(&lines, ROW), None, "it is the top line");
        assert_eq!(held_heading(&lines, ROW + 5.0), Some((1, 0, 0.0)));
        assert_eq!(held_heading(&lines, 3.0 * ROW), Some((1, 0, 0.0)));
        assert_eq!(held_heading(&lines, 3.0 * ROW + 5.0), Some((1, 0, 5.0)));
        assert_eq!(held_heading(&lines, 4.0 * ROW), None);
        assert_eq!(held_heading(&lines, 4.0 * ROW + 5.0), Some((4, 1, 5.0)), "a folded group's goes with its line");
        assert_eq!(held_heading(&[], 0.0), None);
    }

    #[test]
    fn a_group_unfolds_by_its_name_in_any_case_and_an_unknown_one_is_an_error() {
        let (mut p, _send, _asked) = page();
        p.unfold("pristine").unwrap();
        assert!(p.unfolded.contains(&("Role", true, "Pristine".to_string())));
        assert!(p.unfold("Pristin").unwrap_err().contains("Terrain, Area, Pristine"));
    }
}

/// Game-gated: the retail `vz` level through the page's own worker.
#[cfg(all(test, feature = "retail"))]
mod retail {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait(p: &mut Page) -> Option<Result<Opened, String>> {
        let end = Instant::now() + Duration::from_secs(60);
        while p.is_reading() {
            assert!(Instant::now() < end, "the worker did not answer in 60 s");
            if let Some(o) = p.poll() {
                return Some(o);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        None
    }

    #[test]
    fn the_page_lists_every_layer_of_vz_and_reads_the_one_it_opens() {
        let vz = crate::app::retail_vz_wad();
        let mut p = Page::default();
        p.show(Source { vz_wad: vz, level: "vz".into(), own: None }, HashMap::new);
        assert!(p.is_reading());
        assert!(wait(&mut p).is_none());
        let c = p.catalog().expect("read").unwrap_or_else(|e| panic!("{e}")).clone();
        assert_eq!((c.layers.len(), c.failed.as_slice()), (925, &[][..]));
        for by in GroupBy::ALL {
            let shown = groups(&c, by, "", None);
            assert_eq!(shown.iter().map(|g| g.layers.len()).sum::<usize>(), 925, "{by:?}");
            assert_eq!(shown.iter().map(|g| g.entities).sum::<usize>(), 101_299, "{by:?}");
        }
        let sections: Vec<_> = groups(&c, GroupBy::Role, "", None).into_iter().filter_map(|g| g.section).collect();
        assert_eq!(sections, [("BASE WORLD", 179), ("STATE OVERLAYS", 746)]);

        let hash = p.named("Vz_State_Mar_City_PRISTINE").unwrap().hash;
        p.open(hash).unwrap();
        let o = wait(&mut p).expect("a layer").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((o.layer.entities, o.layer.block, o.layer.role.as_deref()), (330, 594, Some("Pristine")));
        assert!(!o.container.is_empty());
    }

    /// A level that is not there is said, and the page does not wait for it.
    #[test]
    fn a_level_that_does_not_read_is_an_error() {
        let vz = crate::app::retail_vz_wad();
        let mut p = Page::default();
        p.show(Source { vz_wad: vz, level: "no_level".into(), own: None }, HashMap::new);
        assert!(wait(&mut p).is_none());
        assert!(p.catalog().expect("read").unwrap_err().contains("no_level"));
    }
}
