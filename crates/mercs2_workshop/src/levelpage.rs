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
    /// The saves folder, and the folder of the modder's saved states.
    pub saves: Option<PathBuf>,
    pub saved: Option<PathBuf>,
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

/// A level's layers, by name, and its world states.
#[derive(Clone, Debug, PartialEq)]
pub struct Catalog {
    pub layers: Vec<Layer>,
    /// Each script that did not read or run, and why.
    pub failed: Vec<(String, String)>,
    pub level: String,
    /// What a state is made from: the master's lists and the level's layers as read.
    pub master: mercs2_engine::layers::MasterLayers,
    pub rows: Vec<mercs2_engine::layers::LayerRow>,
    /// New game first, then the saves and saved states; and each that did not read, with why.
    pub states: Vec<crate::levelstate::WorldState>,
    pub states_failed: Vec<(String, String)>,
    /// The site arcs and their rules, the story switches, and each script they did not read from.
    pub arcs: Vec<mercs2_engine::site_arcs::Arc>,
    pub rules: Vec<mercs2_engine::site_arcs::Rule>,
    pub switches: Vec<mercs2_engine::level_scripts::Switch>,
    /// Every mission's id (`WifMissionData.tMissionData`), sorted: the key its completion awards.
    pub missions: Vec<String>,
    pub story_failed: Vec<(String, String)>,
    /// Layer names the scripts use that the level has no layer of, with who uses each.
    pub no_layer: Vec<(String, String)>,
    /// Layers whose slot gives one role and whose suffix another of the slots' roles: (layer, by slot,
    /// by name).
    pub disagree: Vec<(String, String, String)>,
    /// The ECS pools of the capture beside the game's presizes ([`crate::levelchecks::pools`]); none before
    /// the page's worker reads `cdbsizes.ini`.
    pub pools: Option<Result<Vec<crate::levelchecks::PoolRow>, String>>,
    /// Every place a script names each layer, by the layer's hash.
    pub sites: HashMap<u32, Vec<mercs2_engine::level_scripts::Site>>,
}

impl Catalog {
    /// The block a layer's name, or a block's name (the name in its path), names, in any case.
    pub fn block_named(&self, name: &str) -> Option<u16> {
        let by_layer = self.rows.iter().find(|r| r.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(name)));
        let by_block = || {
            self.rows.iter().find(|r| {
                let file = r.home.path.rsplit(['\\', '/']).next().unwrap_or_default();
                file.to_ascii_lowercase().strip_suffix("_p000_q3.block").is_some_and(|b| b.eq_ignore_ascii_case(name))
            })
        };
        by_layer.or_else(by_block).map(|r| r.home.block)
    }

    /// How many layers of the level share layer `hash`'s block, with that block's path.
    pub fn block_of(&self, hash: u32) -> Option<(usize, &str)> {
        let home = &self.rows.iter().find(|r| r.hash == hash)?.home;
        let n = self.rows.iter().filter(|r| r.home.archive == home.archive && r.home.block == home.block).count();
        Some((n, home.path.as_str()))
    }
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
        let state = crate::levelstate::WorldState::new_game(&read.master, &read.level, &read.rows);
        let rules = mercs2_engine::site_arcs::rules();
        let arcs = mercs2_engine::site_arcs::arcs(&read.scripts, &read.targets, &rules);
        let switches = read.scripts.switches();
        let rows: BTreeSet<u32> = read.rows.iter().map(|r| r.hash).collect();
        let mut used: BTreeMap<String, (String, String)> = BTreeMap::new();
        let mut note = |name: &str, who: String| {
            used.entry(name.to_ascii_lowercase()).or_insert_with(|| (name.to_string(), who));
        };
        for t in &read.targets {
            for n in t.slots.values() {
                note(n, format!("{} ({})", t.script, t.name));
            }
        }
        for m in &read.missions {
            for n in m.layers() {
                note(&n, format!("tMissionData.{}", m.id));
            }
        }
        for w in &switches.found {
            for n in w.removed.iter().chain(&w.added) {
                note(n, format!("{} {}", w.script, w.mission));
            }
        }
        for n in read.master.statics.iter().chain(&read.master.dynamics) {
            note(n, format!("{} master", read.level));
        }
        let no_layer = used.into_values().filter(|(n, _)| !rows.contains(&pandemic_hash_m2(n))).collect();
        let mut slot_fields: HashMap<u32, BTreeSet<&str>> = HashMap::new();
        for (field, layer) in read.targets.iter().flat_map(|t| &t.slots) {
            slot_fields.entry(pandemic_hash_m2(layer)).or_default().insert(field);
        }
        let none = BTreeSet::new();
        let disagree = read
            .rows
            .iter()
            .filter_map(|r| {
                let name = r.name.as_deref()?;
                let fields = slot_fields.get(&r.hash)?;
                let (by_slot, by_name) = (roles.role(&read.level, name, fields)?, roles.role(&read.level, name, &none)?);
                // Only a suffix that names a slot's role disagrees; a name rule of another kind is not a suffix.
                let slot_roles = ["Pristine", "Staging", "Defenses", "Destroyed", "Captured"];
                (by_slot != by_name && slot_roles.contains(&by_name)).then(|| (name.to_string(), by_slot.to_string(), by_name.to_string()))
            })
            .collect();
        Catalog {
            layers,
            failed: read.failed.clone(),
            level: read.level.clone(),
            master: read.master.clone(),
            rows: read.rows.clone(),
            states: vec![state],
            states_failed: Vec::new(),
            arcs: arcs.found,
            rules,
            switches: switches.found,
            missions: {
                let mut m: Vec<String> = read.missions.iter().map(|m| m.id.clone()).collect();
                m.sort();
                m
            },
            story_failed: [arcs.failed, switches.failed].concat(),
            no_layer,
            disagree,
            pools: None,
            sites: read.scripts.sites(&read.rows.iter().map(|r| r.hash).collect()),
        }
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

pub(crate) fn role_color(role: &str) -> egui::Color32 {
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
            let catalog = read.map(|r| {
                let mut c = Catalog::of(&r);
                (c.states, c.states_failed) = crate::levelstate::list(&r.master, &r.level, &r.rows, s.saves.as_deref(), s.saved.as_deref());
                let ini = std::path::Path::new(&s.vz_wad).with_file_name("cdbsizes.ini");
                c.pools = Some(
                    std::fs::read_to_string(&ini)
                        .map_err(|e| format!("{}: {e}", ini.display()))
                        .and_then(|t| crate::levelchecks::pools(crate::levelchecks::POOLS_CAPTURE, &t)),
                );
                Box::new(c)
            });
            if send.send(Sent::Catalog(catalog)).is_err() {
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

/// What the map's inspector draws from, with its view to change.
pub struct MapInspector<'a> {
    pub map: Option<&'a MapData>,
    pub catalog: Option<&'a Catalog>,
    pub view: &'a mut MapUi,
    pub density: crate::levelmap::StateDensity<'a>,
    pub state: Option<&'a crate::levelstate::WorldState>,
}

/// What a frame of the page asks of the app.
#[derive(Clone, Debug, PartialEq)]
pub enum LevelAct {
    /// Count the draft in the state's density, or not.
    AddDraft(bool),
    /// Start a new layer `name` in the block `template` names, in the draft, with an entity of `model`.
    NewLayer { name: String, template: String, model: String },
    /// Read and open the layer.
    Open(u32),
    /// Read the layer and show it beside the open one, in the same 3D view.
    OpenBeside(u32),
    /// Take the layer shown beside the open one out of the view.
    CloseBeside(u32),
    GroupBy(GroupBy),
    Map(crate::levelmap::MapAct),
    Mode(crate::levelmap::Mode),
    /// Open the Compare board on these.
    Compare(crate::levelcompare::Side, crate::levelcompare::Side),
    /// Read the level again.
    Recheck,
    Draft(crate::leveldraft::DraftAct),
    /// Show the layers of this lifecycle in the outliner.
    ShowLifecycle(Lifecycle),
    /// Show the world state of this index.
    State(usize),
    /// Save the shown state's layers, less the hidden ones, under this name.
    SaveState(String),
    /// Back from the open layer to the world state.
    CloseLayer,
    /// Show these layers as a scrub of this name.
    Scrub(String, BTreeSet<u32>),
    Board(Board),
}

/// The page's boards.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Board {
    /// The map, the 3D view and the plan.
    #[default]
    World,
    /// States, story switches and site arcs.
    States,
    /// Two layers or two states side by side.
    Compare,
    /// What the level holds that the game may not take, and its budgets.
    Checks,
    /// The Depot item Level edits land in.
    Draft,
}

impl Board {
    pub const ALL: [Board; 5] = [Board::World, Board::States, Board::Compare, Board::Checks, Board::Draft];

    pub fn label(self) -> &'static str {
        match self {
            Board::World => "World",
            Board::States => "States",
            Board::Compare => "Compare",
            Board::Checks => "Checks",
            Board::Draft => "Draft",
        }
    }

}

/// `layers` with the draft's changes in place: a moved entity at its new position, an added one in its
/// layer, a new layer's entities under that layer's hash. Also the edits it could not place: those that
/// name their entity by name, not by key.
pub fn with_draft(
    layers: &HashMap<u32, crate::levelmap::Spots>,
    d: &crate::leveldraft::Info,
) -> (HashMap<u32, crate::levelmap::Spots>, Vec<String>) {
    use crate::levelmap::{Spot, Spots};
    let mut out = layers.clone();
    let mut unplaced = Vec::new();
    for ch in &d.changes {
        let hash = mercs2_formats::hash::pandemic_hash_m2(&ch.layer);
        let Some(pos) = ch.edit.pos else { continue };
        let Some(key) = mercs2_quartermaster::manifest::bare_hash(&ch.edit.entity) else {
            unplaced.push(format!("{} \u{b7} {}", ch.layer, ch.edit.entity));
            continue;
        };
        let quat = ch.edit.quat.unwrap_or([0.0, 0.0, 0.0, 1.0]);
        let spot = Spot { at: [pos[0], pos[2]], linked: false, key, stored: pos, quat };
        let mut spots = out.get(&hash).map(|s| s.spots.clone()).unwrap_or_default();
        match spots.iter_mut().find(|s| s.key == key) {
            Some(s) if !ch.added => *s = Spot { linked: s.linked, ..spot },
            _ => spots.push(spot),
        }
        out.insert(hash, Spots::of(spots));
    }
    (out, unplaced)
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
    /// The state shown, by its index in the catalog's states; and the one to show once they are read, by
    /// name.
    state: usize,
    pub want_state: Option<String>,
    /// The name Save state as… writes under.
    pub save_as: String,
    /// Why the state asked for is not the one shown.
    pub state_error: Option<String>,
    /// Layers the views leave out, whatever the state.
    pub hidden: BTreeSet<u32>,
    pub map_ui: MapUi,
    pub board: Board,
    /// Show only the layers of this place.
    pub place: Option<String>,
    /// The draft item as the Checks board reads it, or why it did not read; none when there is no draft.
    pub draft: Option<Result<crate::leveldraft::Info, String>>,
    /// Count the draft's moves, adds and new layers in the state's density.
    pub add_draft: bool,
    /// The outliner's New layer form, while it is open: the name, the layer or block whose block it
    /// joins, and its first entity's model.
    pub new_layer: Option<(String, String, String)>,
}

impl Page {
    /// The draft as it now is; the density counts it again when Add my draft is on.
    pub fn set_draft(&mut self, draft: Option<Result<crate::leveldraft::Info, String>>) {
        self.draft = draft;
        self.recount();
    }

    /// Count the draft in the density, or not.
    pub fn set_add_draft(&mut self, on: bool) {
        self.add_draft = on;
        self.recount();
    }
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
            board: self.board,
            draft: self.draft.take(),
            add_draft: self.add_draft,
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
        let state = self.catalog.as_ref().and_then(|c| c.as_deref().ok()).and_then(|c| c.states.get(self.state));
        let name = state.map_or(crate::levelstate::NEW_GAME, |s| s.name.as_str());
        (self.map.as_ref(), &mut self.map_ui, self.density.as_ref().map(|d| (d, name)))
    }

    /// What the map's inspector draws from, with its view to change.
    pub fn map_inspector(&mut self) -> MapInspector<'_> {
        let map = self.map.as_ref().and_then(|m| m.as_deref().ok());
        let catalog = self.catalog.as_ref().and_then(|c| c.as_deref().ok());
        let state = catalog.and_then(|c| c.states.get(self.state));
        let name = state.map_or(crate::levelstate::NEW_GAME, |s| s.name.as_str());
        MapInspector { map, catalog, view: &mut self.map_ui, density: self.density.as_ref().map(|d| (d, name)), state }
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

    /// The world states, New game first.
    pub fn states(&self) -> &[crate::levelstate::WorldState] {
        self.catalog().and_then(Result::ok).map_or(&[], |c| &c.states)
    }

    /// The state shown.
    pub fn state(&self) -> Option<&crate::levelstate::WorldState> {
        self.states().get(self.state)
    }

    /// Show state `i`.
    pub fn set_state(&mut self, i: usize) {
        if i < self.states().len() {
            self.state = i;
            self.recount();
        }
    }

    /// Show the state called `name`, in any case.
    pub fn state_named(&mut self, name: &str) -> Result<(), String> {
        let i = self.states().iter().position(|s| s.name.eq_ignore_ascii_case(name)).ok_or_else(|| {
            let all: Vec<&str> = self.states().iter().map(|s| s.name.as_str()).collect();
            format!("no world state named {name:?}; there are {}", all.join(", "))
        })?;
        self.set_state(i);
        Ok(())
    }

    /// Entities per hibernation cell in the state shown, and its name.
    pub fn density_shown(&self) -> crate::levelmap::StateDensity<'_> {
        let name = self.state().map_or(crate::levelstate::NEW_GAME, |s| s.name.as_str());
        self.density.as_ref().map(|d| (d, name))
    }

    /// Show the layers of `l` in the outliner: grouped by lifecycle, its group open.
    pub fn show_lifecycle(&mut self, l: Lifecycle) {
        self.group = GroupBy::Lifecycle;
        self.place = None;
        self.unfolded.insert((GroupBy::Lifecycle.label(), false, lifecycle_label(l).to_string()));
        self.top = Some(0);
    }

    /// Show `on` as the scrub called `name`, in place of any scrub before it.
    pub fn scrub(&mut self, name: String, on: BTreeSet<u32>) {
        if let Some(Ok(c)) = &mut self.catalog {
            c.states.retain(|s| s.kind != crate::levelstate::Kind::Scrub);
            c.states.push(crate::levelstate::WorldState { name, kind: crate::levelstate::Kind::Scrub, on });
            self.state = c.states.len() - 1;
        }
        self.recount();
    }

    /// Add a state just saved, and show it.
    pub fn add_state(&mut self, s: crate::levelstate::WorldState) {
        if let Some(Ok(c)) = &mut self.catalog {
            c.states.push(s);
            self.state = c.states.len() - 1;
        }
        self.recount();
    }

    /// Count the shown state's entities per cell again.
    fn recount(&mut self) {
        let on = self.state().map(|s| s.on.clone());
        self.density = match (&self.map, on, &self.draft) {
            (Some(Ok(m)), Some(mut on), Some(Ok(d))) if self.add_draft => {
                let (layers, _) = with_draft(&m.layers, d);
                on.extend(d.new_layers.iter().map(|n| mercs2_formats::hash::pandemic_hash_m2(n)));
                Some(crate::levelmap::Density::of(&layers, &on))
            }
            (Some(Ok(m)), Some(on), _) => Some(crate::levelmap::Density::of(&m.layers, &on)),
            _ => None,
        };
    }

    /// Give each layer of the catalog its place, once both are read.
    fn place_layers(&mut self) {
        if let Some(name) = self.want_state.clone().filter(|_| !self.states().is_empty()) {
            self.want_state = None;
            self.state_error = self.state_named(&name).err();
        }
        self.recount();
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
    /// The name of layer `hash`, when the catalog knows one.
    pub fn named_hash(&self, hash: u32) -> Option<String> {
        let c = self.catalog()?.ok()?;
        c.rows.iter().find(|r| r.hash == hash)?.name.clone()
    }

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

pub(crate) const ROW: f32 = 20.0;

/// The outliner. `open` is the layer in the viewport; `menu` draws a layer's row menu.
pub fn navigator(
    ui: &mut egui::Ui,
    page: &mut Page,
    open: Option<u32>,
    sources: &crate::kindform::Sources,
    menu: &mut dyn FnMut(&mut egui::Ui, &Layer),
) -> Vec<LevelAct> {
    let mut acts = Vec::new();
    ui.horizontal(|ui| {
        ui.label(theme::disp_text("LAYERS", theme::style_title(), theme::TX));
        if let Some(Ok(c)) = page.catalog() {
            ui.label(egui::RichText::new(commas(c.layers.len())).monospace().color(theme::DIM));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("New layer").on_hover_text("Start an add_layer in the draft").clicked() && page.new_layer.is_none() {
                let template = open.and_then(|h| page.named_hash(h)).unwrap_or_default();
                page.new_layer = Some((String::new(), template, String::new()));
            }
        });
    });
    if let Some((name, template, model)) = &mut page.new_layer {
        let mut close = false;
        theme::card(ui, "New layer", None, |ui| {
            theme::text_field(ui, "Name", name, "vz_state_\u{2026}", if name.trim().is_empty() { theme::FieldState::Bad } else { theme::FieldState::Neutral });
            theme::text_field(ui, "Joins the block of", template, "a layer or block, in full", theme::FieldState::Neutral);
            crate::kindform::pick(ui, "First entity's model", model, crate::kindform::List::Models, sources, true, "a model name or 0x\u{2026}");
            ui.label(egui::RichText::new("Placed at the view's centre; an activate_layer turns the layer on at PMC entry").small().color(theme::DIM));
            ui.horizontal(|ui| {
                let ready = !name.trim().is_empty() && !template.trim().is_empty() && !model.trim().is_empty();
                if theme::primary_button(ui, "Create", ready).clicked() {
                    acts.push(LevelAct::NewLayer { name: name.trim().into(), template: template.trim().into(), model: model.trim().into() });
                    close = true;
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
        });
        if close {
            page.new_layer = None;
        }
    }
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
    let mut hide = None;
    let state_on = catalog.states.get(page.state).map(|s| &s.on);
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
                    let on = state_on.is_none_or(|s| s.contains(&layer.hash));
                    let shown = !page.hidden.contains(&layer.hash);
                    if is_open {
                        ui.painter().rect_filled(rect, 3.0, theme::BRASS_SOFT);
                    } else if resp.hovered() {
                        ui.painter().rect_filled(rect, 3.0, theme::G3);
                    }
                    // The eye: shows or hides the layer in the views, whatever the state.
                    let eye = egui::Rect::from_center_size(egui::pos2(rect.left() + 6.0, rect.center().y), egui::vec2(12.0, 12.0));
                    eye_icon(ui.painter(), eye, if shown { theme::DIM } else { theme::FAINT }, shown);
                    let end = row_end(ui, rect, commas(layer.entities));
                    let color = match (is_open, on && shown) {
                        (true, _) => theme::BRASS,
                        (false, true) => theme::TX,
                        (false, false) => theme::FAINT,
                    };
                    let body = theme::font(&egui::TextStyle::Body);
                    let cut = row_text(ui, rect, rect.left() + 14.0..=end, &layer.label, body, color);
                    let resp = if cut { resp.on_hover_text(&layer.label) } else { resp };
                    if resp.clicked() {
                        if resp.interact_pointer_pos().is_some_and(|p| p.x < eye.right() + 2.0) {
                            hide = Some(layer.hash);
                        } else {
                            acts.push(LevelAct::Open(layer.hash));
                        }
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
    if let Some(h) = hide {
        if !page.hidden.remove(&h) {
            page.hidden.insert(h);
        }
    }
    acts
}

/// An eye in `r`: open when `open`, struck through when not.
fn eye_icon(p: &egui::Painter, r: egui::Rect, color: egui::Color32, open: bool) {
    let s = egui::Stroke::new(1.2, color);
    let (c, w, h) = (r.center(), r.width() / 2.0, r.height() / 4.0);
    let lid = |dir: f32| -> Vec<egui::Pos2> {
        (0..=8).map(|k| {
            let t = k as f32 / 8.0 * std::f32::consts::PI;
            egui::pos2(c.x - w * t.cos(), c.y + dir * h * t.sin())
        }).collect()
    };
    p.add(egui::Shape::line(lid(-1.0), s));
    p.add(egui::Shape::line(lid(1.0), s));
    p.circle_stroke(c, h * 0.9, s);
    if !open {
        p.line_segment([r.left_bottom(), r.right_top()], s);
    }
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
pub(crate) fn row_end(ui: &egui::Ui, rect: egui::Rect, text: String) -> f32 {
    let g = ui.painter().layout_no_wrap(text, theme::font(&egui::TextStyle::Monospace), theme::DIM);
    let at = egui::pos2(rect.right() - 5.0 - g.size().x, rect.center().y - g.size().y / 2.0);
    ui.painter().galley(at, g, theme::DIM);
    at.x
}

/// Draw `text` in a row over `x`, cut to fit: whether it was cut.
pub(crate) fn row_text(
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

/// Each layer's colour in the plan: its role's.
pub fn layer_colors(page: &Page) -> HashMap<u32, egui::Color32> {
    page.catalog()
        .and_then(Result::ok)
        .map(|c| c.layers.iter().map(|l| (l.hash, role_color(l.role.as_deref().unwrap_or(NO_ROLE)))).collect())
        .unwrap_or_default()
}

/// The header's world-state picker: every state with its layers and entities, and Save state as….
pub fn state_picker(ui: &mut egui::Ui, page: &mut Page) -> Vec<LevelAct> {
    let mut acts = Vec::new();
    let Some(Ok(c)) = &page.catalog else { return acts };
    let label = |s: &crate::levelstate::WorldState| format!("{}  {} layers \u{b7} {}", s.name, s.on.len(), commas(s.entities(&c.rows)));
    ui.label(theme::disp_text("WORLD STATE", theme::style_eyebrow(), theme::DIM));
    let shown = c.states.get(page.state).map(&label).unwrap_or_default();
    egui::ComboBox::from_id_salt("level-state").selected_text(shown).width(320.0).show_ui(ui, |ui| {
        for (i, s) in c.states.iter().enumerate() {
            if ui.selectable_label(i == page.state, label(s)).clicked() && i != page.state {
                acts.push(LevelAct::State(i));
            }
        }
        if !c.states_failed.is_empty() {
            ui.separator();
            for (what, why) in &c.states_failed {
                ui.label(egui::RichText::new(format!("{what}: {why}")).color(theme::BAD));
            }
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut page.save_as).hint_text("name").desired_width(160.0));
            let enabled = !page.save_as.trim().is_empty();
            if ui.add_enabled(enabled, egui::Button::new("Save state as")).on_hover_text("The layers on, less those hidden, as a file of the Depot workspace").clicked() {
                acts.push(LevelAct::SaveState(page.save_as.trim().to_string()));
            }
        });
    });
    if let Some(e) = &page.state_error {
        ui.label(egui::RichText::new(e).color(theme::BAD));
    }
    acts
}

/// The layers the views show: the state's, less the hidden.
pub fn shown_layers(page: &Page) -> BTreeSet<u32> {
    page.state().map(|s| s.on.difference(&page.hidden).copied().collect()).unwrap_or_default()
}

/// The layers of the shown level that stay for all of it.
pub fn resident_layers(page: &Page) -> BTreeSet<u32> {
    page.catalog().and_then(Result::ok).map(|c| c.master.resident(&c.level, &c.rows)).unwrap_or_default()
}

/// The level and the open layer, as the command bar shows them.
pub fn breadcrumb(page: &Page, open: Option<u32>) -> Option<&str> {
    let c = page.catalog()?.ok()?;
    c.layers.iter().find(|l| Some(l.hash) == open).map(|l| l.label.as_str())
}

/// The open layer's role, lifecycle and mission, in its card's header.
/// The open layer's block, how many layers share it, and every place a script names the layer.
pub fn block_and_scripts(ui: &mut egui::Ui, page: &Page, open: u32) {
    let Some(c) = page.catalog().and_then(Result::ok) else { return };
    let sites = c.sites.get(&open).map(Vec::as_slice).unwrap_or_default();
    theme::card(ui, "Block and scripts", Some(&sites.len().to_string()), |ui| {
        if let Some((n, path)) = c.block_of(open) {
            ui.add(egui::Label::new(egui::RichText::new(path).small().color(theme::DIM)).truncate());
            theme::kv(ui, "layers in the block", egui::RichText::new(n.to_string()));
        }
        if sites.is_empty() {
            ui.label(egui::RichText::new("No script names this layer").color(theme::DIM));
        }
        theme::scroll_vertical().id_salt("layer_sites").max_height(160.0).show(ui, |ui| {
            for s in sites {
                let at = s.line.map_or(format!("{}.lua", s.script), |l| format!("{}.lua:{l}", s.script));
                ui.add(egui::Label::new(egui::RichText::new(at).small()).truncate());
            }
        });
    });
}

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
pub(crate) mod tests {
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

    pub(crate) fn catalog() -> Catalog {
        Catalog {
            layers: vec![
                layer("vz_car_city", Some("Area"), Lifecycle::Static, 5000),
                layer("vz_state_pmccon001", Some("Mission"), Lifecycle::Mission, 200),
                layer("vz_state_pmccon001_pristine", Some("Pristine"), Lifecycle::NewGame, 30),
                layer("vz_state_odd", None, Lifecycle::Unrequested, 4),
                layer("vz_terrain", Some("Terrain"), Lifecycle::Static, 400),
            ],
            failed: Vec::new(),
            level: "vz".into(),
            master: Default::default(),
            rows: Vec::new(),
            states: Vec::new(),
            states_failed: Vec::new(),
            arcs: Vec::new(),
            rules: Vec::new(),
            switches: Vec::new(),
            missions: Vec::new(),
            story_failed: Vec::new(),
            no_layer: Vec::new(),
            disagree: Vec::new(),
            pools: None,
            sites: HashMap::new(),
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
        let source = Source { vz_wad: "vz.wad".into(), level: "vz".into(), own: None, saves: None, saved: None };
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

    /// The layer card's facts for `vz_state_mar_city_pristine`: the scripts that name it, at the source
    /// lines the retail chunks carry (the original lines, not a decompile's), and the layers its block
    /// holds.
    #[test]
    fn a_layer_card_names_its_scripts_and_its_blocks_layers() {
        let vz = crate::app::retail_vz_wad();
        let read = mercs2_engine::layers::LevelLayers::read(&vz, "vz", None, |_| None).unwrap();
        let c = Catalog::of(&read);
        let hash = mercs2_formats::hash::pandemic_hash_m2("vz_state_mar_city_pristine");
        let at: Vec<String> = c.sites[&hash].iter().map(|s| format!("{}:{}", s.script, s.line.map_or("-".into(), |l| l.to_string()))).collect();
        assert_eq!(at, ["chicon002:16", "vz:232", "wifmissionflow:489"]);
        let (n, path) = c.block_of(hash).expect("its block");
        eprintln!("{path}: {n} layers");
        assert!(n >= 1);
        let row = |name: &str| c.rows.iter().find(|r| r.name.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(name))).unwrap().home.block;
        assert_eq!(c.block_named("VZ_State_Mar_City_PRISTINE"), Some(row("vz_state_mar_city_pristine")));
        let statics = c.rows.iter().find(|r| r.home.path.to_ascii_lowercase().ends_with("\\layers_static_p000_q3.block")).unwrap().home.block;
        assert_eq!(c.block_named("layers_static"), Some(statics), "a block named by its path");
        assert_eq!(c.block_named("no_such_layer"), None);
    }

    #[test]
    fn the_page_lists_every_layer_of_vz_and_reads_the_one_it_opens() {
        let vz = crate::app::retail_vz_wad();
        let mut p = Page::default();
        p.show(Source { vz_wad: vz, level: "vz".into(), own: None, saves: None, saved: None }, HashMap::new);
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
        p.show(Source { vz_wad: vz, level: "no_level".into(), own: None, saves: None, saved: None }, HashMap::new);
        assert!(wait(&mut p).is_none());
        assert!(p.catalog().expect("read").unwrap_err().contains("no_level"));
    }
}
