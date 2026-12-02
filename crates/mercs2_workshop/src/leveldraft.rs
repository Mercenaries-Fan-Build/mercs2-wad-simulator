//! The Level page's draft (`docs/modernization/workshop_pages/level_editor.md`, Depot draft): one Depot
//! item every Level edit lands in. A move or a turn of a layer's entity is an `edit_world` record of that
//! layer, in the item's `src/<layer>.yaml`, the contribution added when it is the layer's first. Files are
//! written as the Depot writes them (`depotworld::edited_text`): only what changed is rewritten, and a file
//! changed on disk since it was read is left alone. Undo and redo restore the files a write touched.

use std::path::{Path, PathBuf};

use mercs2_quartermaster::manifest::Contribution;
use mercs2_quartermaster::world::{EntityEdit, LinkEdit};

use crate::depot::{self, Item};
use crate::depotworld::{self, Base, FileRead, Form, Which};

/// A file as it was before a write: its text, or none when the write made it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot(pub Vec<(PathBuf, Option<String>)>);

impl Snapshot {
    fn take(paths: &[PathBuf]) -> Snapshot {
        Snapshot(paths.iter().map(|p| (p.clone(), std::fs::read_to_string(p).ok())).collect())
    }

    /// Put every file back as it was; a file the write made goes.
    fn restore(&self) -> Result<(), String> {
        for (p, text) in &self.0 {
            match text {
                Some(t) => std::fs::write(p, t).map_err(|e| format!("{}: {e}", p.display()))?,
                None if p.exists() => std::fs::remove_file(p).map_err(|e| format!("{}: {e}", p.display()))?,
                None => {}
            }
        }
        Ok(())
    }
}

/// The item the Level page edits, and its history.
#[derive(Default)]
pub struct Draft {
    pub item: Option<PathBuf>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
}

/// The `src/` file a layer's edits go in.
pub fn edits_file(layer: &str) -> PathBuf {
    PathBuf::from("src").join(format!("{}.world.yaml", layer.to_ascii_lowercase()))
}

/// The item's `edit_world` contribution of `layer`, by its index.
pub fn edit_of(item: &Item, layer: &str) -> Option<(usize, PathBuf)> {
    item.file.as_ref().ok()?.contributions.iter().enumerate().find_map(|(i, c)| match c {
        Contribution::EditWorld { layer: l, edits } if l.eq_ignore_ascii_case(layer) => Some((i, edits.clone())),
        _ => None,
    })
}

/// One change of the draft: its layer and its record.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub layer: String,
    pub file: PathBuf,
    pub edit: EntityEdit,
}

/// Every change of the item, from its files as they are.
pub fn changes(item: &Item) -> Result<Vec<Change>, String> {
    let f = item.file.as_ref().map_err(|e| e.clone())?;
    let mut out = Vec::new();
    for c in &f.contributions {
        if let Contribution::EditWorld { layer, edits } = c {
            let path = item.dir.join(edits);
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            let doc = mercs2_quartermaster::world::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            out.extend(doc.edits.into_iter().map(|edit| Change { layer: layer.clone(), file: edits.clone(), edit }));
        }
    }
    Ok(out)
}

impl Draft {
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Bind to the item at `dir`; another item's history goes.
    pub fn open(&mut self, dir: PathBuf) {
        if self.item.as_ref() != Some(&dir) {
            *self = Draft { item: Some(dir), ..Draft::default() };
        }
    }

    /// Keep a write's snapshot for undo.
    pub fn wrote(&mut self, snap: Snapshot) {
        self.undo.push(snap);
        self.redo.clear();
    }

    /// Undo the last write.
    pub fn undo(&mut self) -> Result<(), String> {
        let snap = self.undo.pop().ok_or("nothing to undo")?;
        let now = Snapshot::take(&snap.0.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>());
        snap.restore()?;
        self.redo.push(now);
        Ok(())
    }

    /// Redo the last undone write.
    pub fn redo(&mut self) -> Result<(), String> {
        let snap = self.redo.pop().ok_or("nothing to redo")?;
        let now = Snapshot::take(&snap.0.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>());
        snap.restore()?;
        self.undo.push(now);
        Ok(())
    }
}

/// What an edit writes for one entity: where it stands in the world (its Transform), or, for a linked
/// child, its offset on its parent's link (the game puts a linked child where its link says).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Put {
    World { pos: [f32; 3], quat: [f32; 4] },
    Link { pos: [f32; 3], quat: [f32; 4] },
}

/// Write `put` for entity `key` of `layer` in the item, read against `base` (the layer's block as
/// shipped); its other fields of an earlier edit stay. The files as they were come back, for undo.
pub fn write(item: &Item, layer: &str, base: &Base, key: u32, put: Put) -> Result<Snapshot, String> {
    let (contribution, rel) = match edit_of(item, layer) {
        Some((_, rel)) => (None, rel),
        None => {
            let rel = edits_file(layer);
            let mut f = item.file.clone()?;
            f.contributions.push(Contribution::EditWorld { layer: layer.to_string(), edits: rel.clone() });
            (Some(f), rel)
        }
    };
    let path = item.dir.join(&rel);
    let item_yaml = item.dir.join("item.yaml");
    let snap = Snapshot::take(&[path.clone(), item_yaml]);
    let prior = std::fs::read_to_string(&path).ok();
    let read = FileRead { exists: prior.is_some(), form: depotworld::read_form(Which::Edit, prior.as_deref()), prior: prior.unwrap_or_default() };
    let Form::World(mut doc) = read.form.clone()? else { return Err("an edit_world file reads as a world file".into()) };
    let i = match doc.edits.iter().position(|e| base.key_of(&e.entity) == Some(key)) {
        Some(i) => i,
        None => {
            doc.edits.push(EntityEdit { entity: format!("0x{key:08X}"), pos: None, quat: None, model: None, link: None });
            doc.edits.len() - 1
        }
    };
    let e = &mut doc.edits[i];
    match put {
        Put::World { pos, quat } => {
            e.pos = Some(pos);
            e.quat = Some(quat);
        }
        Put::Link { pos, quat } => e.link = Some(LinkEdit { pos: Some(pos), quat: Some(quat) }),
    }
    let text = depotworld::edited_text(&read, Which::Edit, &Form::World(doc), Some(base))?;
    if let Some(f) = contribution {
        depot::rewrite_item(item, &f)?;
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(snap)
}


/// The item at `dir`, read now.
pub fn read_item(root: &Path, dir: &Path) -> Item {
    depot::load_item(root, dir, None)
}

/// What a draft worker hands back: the write's snapshot (none for a rebuild alone), and the layer as the
/// item builds it.
pub struct Done {
    pub snapshot: Option<Snapshot>,
    pub layer: String,
    /// The layer's container in qm's build, none when the item does not edit the layer; or why qm
    /// refused to build it. A refused build still keeps its write.
    pub container: Result<Option<Vec<u8>>, String>,
}

/// Layer `layer` as the item builds it: its entry of qm's block. None when the item does not edit it; an
/// error with qm's findings when the build refuses it.
pub fn built(wads: &[PathBuf], item: &Item, layer: &str) -> Result<Option<Vec<u8>>, String> {
    let Some((index, _)) = edit_of(item, layer) else { return Ok(None) };
    let f = item.file.as_ref().map_err(|e| e.clone())?;
    let a = depotworld::after(wads, &item.dir, &f.contributions, index)?;
    if !a.findings.is_empty() {
        return Err(a.findings.join("; "));
    }
    let hash = mercs2_formats::hash::pandemic_hash_m2(layer);
    let e = depotworld::layer_entries(&a.block)?
        .into_iter()
        .find(|e| e.name == hash)
        .ok_or_else(|| format!("qm's block holds no layer {layer}"))?;
    depotworld::sub_block(&a.block, &[e.index]).map(Some)
}

/// What a worker is asked.
pub enum Job {
    /// Set `key` of `layer` to `pos` and `quat`, then build the layer.
    Edit { layer: String, key: u32, put: Put },
    /// Build the layer as the item has it.
    Rebuild { layer: String },
}

/// Run `job` on the item at `dir` of the workspace `root`, against the game stack `wads`, on a worker.
pub fn spawn(wads: Vec<PathBuf>, root: PathBuf, dir: PathBuf, job: Job) -> std::sync::mpsc::Receiver<Result<Done, String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let run = || -> Result<Done, String> {
            let (layer, snapshot) = match job {
                Job::Edit { layer, key, put } => {
                    let base = depotworld::read_base(&wads, Which::Edit, &layer)?;
                    let snap = write(&read_item(&root, &dir), &layer, &base, key, put)?;
                    (layer, Some(snap))
                }
                Job::Rebuild { layer } => (layer, None),
            };
            let container = built(&wads, &read_item(&root, &dir), &layer);
            Ok(Done { snapshot, layer, container })
        };
        let _ = tx.send(run());
    });
    rx
}

/// What the Draft board asks of the app.
#[derive(Clone, Debug, PartialEq)]
pub enum DraftAct {
    /// Edit into this item from now on.
    Use(PathBuf),
    /// Make a World edit item of this name and use it.
    New(String),
    Undo,
    Redo,
    /// Open the item on the Depot page: its checks, its build, Ready, Copy to Shipment.
    InDepot(PathBuf),
    /// Open this layer and select this entity (`0xKEY` or a name).
    Show(String, String),
}

/// The board's state: the name a new item takes, and the workspace's items as last read.
#[derive(Default)]
pub struct BoardUi {
    pub new_name: String,
    pub items: Option<Result<Vec<Item>, String>>,
}

impl BoardUi {
    /// Read the workspace again on the next draw.
    pub fn forget(&mut self) {
        self.items = None;
    }
}

/// The Draft board, filling `ui`. `root` is the Depot workspace.
pub fn center(ui: &mut egui::Ui, draft: &Draft, root: Option<&Path>, b: &mut BoardUi) -> Vec<DraftAct> {
    use crate::gui::theme;
    let mut acts = Vec::new();
    ui.painter().rect_filled(ui.available_rect_before_wrap(), 0.0, theme::G0);
    let Some(root) = root else {
        egui::Frame::NONE.inner_margin(egui::Margin::same(12)).show(ui, |ui| {
            ui.label(egui::RichText::new("The draft is an item of the Depot workspace: choose one in Settings, Depot workspace").color(theme::DIM));
        });
        return acts;
    };
    if b.items.is_none() {
        b.items = Some(depot::scan(root, None).map(|w| w.items));
    }
    let open = draft.item.as_ref().map(|d| read_item(root, d));
    egui::Frame::NONE.inner_margin(egui::Margin::same(12)).show(ui, |ui| {
        ui.columns(2, |cols| {
            let (l, r) = cols.split_at_mut(1);
            let ui = &mut l[0];
            theme::card(ui, "World edit item", open.as_ref().and_then(|i| i.state()).map(|s| s.label()), |ui| match &open {
                Some(item) => {
                    ui.label(egui::RichText::new(&item.name).color(theme::TX));
                    ui.label(egui::RichText::new(item.dir.display().to_string()).small().color(theme::DIM));
                    ui.horizontal(|ui| {
                        if ui.add_enabled(draft.can_undo(), egui::Button::new("Undo")).clicked() {
                            acts.push(DraftAct::Undo);
                        }
                        if ui.add_enabled(draft.can_redo(), egui::Button::new("Redo")).clicked() {
                            acts.push(DraftAct::Redo);
                        }
                        if ui.button("Open in Depot").on_hover_text("Its checks and build, Mark Ready, Copy to Shipment").clicked() {
                            acts.push(DraftAct::InDepot(item.dir.clone()));
                        }
                    });
                    if let Some((code, why)) = item.checks.worst() {
                        ui.label(egui::RichText::new(format!("{code}: {why}")).color(theme::BAD));
                    }
                }
                None => {
                    ui.label(egui::RichText::new("No item: a move or turn in the 3D view needs one").color(theme::DIM));
                }
            });
            theme::card(ui, "Use an item", None, |ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut b.new_name).hint_text("new item's name").desired_width(180.0));
                    if ui.add_enabled(!b.new_name.trim().is_empty(), egui::Button::new("New World edit item")).clicked() {
                        acts.push(DraftAct::New(b.new_name.trim().to_string()));
                    }
                });
                match &b.items {
                    Some(Ok(items)) => {
                        theme::scroll_vertical().id_salt("draft_items").max_height(320.0).show(ui, |ui| {
                            for i in items {
                                let kinds = i.kinds();
                                let world = kinds.iter().all(|k| matches!(*k, "edit_world" | "add_placement" | "add_layer" | "activate_layer"));
                                if !world {
                                    continue;
                                }
                                let on = draft.item.as_ref() == Some(&i.dir);
                                let label = if kinds.is_empty() { i.name.clone() } else { format!("{}  {}", i.name, kinds.join(", ")) };
                                if ui.selectable_label(on, label).clicked() && !on {
                                    acts.push(DraftAct::Use(i.dir.clone()));
                                }
                            }
                        });
                    }
                    Some(Err(e)) => {
                        ui.label(egui::RichText::new(e).color(theme::BAD));
                    }
                    None => {}
                }
            });
            let ui = &mut r[0];
            let Some(item) = &open else { return };
            theme::scroll_vertical().id_salt("draft_right").auto_shrink([false, false]).show(ui, |ui| {
                match changes(item) {
                    Ok(c) => {
                        theme::card(ui, "Changes", Some(&c.len().to_string()), |ui| {
                            for ch in &c {
                                let what = [
                                    ch.edit.pos.map(|p| format!("pos {:.2} {:.2} {:.2}", p[0], p[1], p[2])),
                                    ch.edit.quat.map(|q| {
                                        let e = depotworld::euler_deg(q);
                                        format!("turn {:.1} {:.1} {:.1}", e[0], e[1], e[2])
                                    }),
                                    ch.edit.model.clone().map(|m| format!("model {m}")),
                                    ch.edit.link.and_then(|l| l.pos).map(|p| format!("link offset {:.2} {:.2} {:.2}", p[0], p[1], p[2])),
                                    ch.edit.link.and_then(|l| l.quat).map(|q| {
                                        let e = depotworld::euler_deg(q);
                                        format!("link turn {:.1} {:.1} {:.1}", e[0], e[1], e[2])
                                    }),
                                ]
                                .into_iter()
                                .flatten()
                                .collect::<Vec<_>>()
                                .join(" · ");
                                let r = ui.add(egui::Label::new(format!("{} · {} · {what}", ch.layer, ch.edit.entity)).truncate().sense(egui::Sense::click()));
                                if r.clicked() {
                                    acts.push(DraftAct::Show(ch.layer.clone(), ch.edit.entity.clone()));
                                }
                            }
                        });
                    }
                    Err(e) => {
                        ui.label(egui::RichText::new(e).color(theme::BAD));
                    }
                }
                theme::card(ui, "Files", None, |ui| {
                    let mut files = vec![PathBuf::from("item.yaml")];
                    if let Ok(f) = &item.file {
                        files.extend(f.contributions.iter().filter_map(|c| match c {
                            Contribution::EditWorld { edits, .. } => Some(edits.clone()),
                            _ => None,
                        }));
                    }
                    for rel in files {
                        theme::eyebrow(ui, &rel.display().to_string());
                        let text = std::fs::read_to_string(item.dir.join(&rel)).unwrap_or_else(|e| e.to_string());
                        ui.label(egui::RichText::new(text).monospace().small());
                    }
                });
            });
        });
    });
    acts
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};

    fn base() -> Base {
        Base { path: "blocks\\VZ\\x_P000_Q3.block".into(), block: Vec::new(), places: Vec::new(), at: HashMap::new(), models: HashMap::new(), keys: HashSet::new() }
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("leveldraft-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn an_edit_adds_the_layers_contribution_once_and_undo_puts_the_files_back() {
        let root = scratch("edit");
        std::fs::create_dir_all(&root).unwrap();
        let ws = depot::scan(&root, None).unwrap();
        let dir = depot::create_item(&ws, "", "raid", Vec::new()).unwrap();
        let mut d = Draft::default();
        d.open(dir.clone());
        let item = read_item(&root, &dir);
        d.wrote(write(&item, "vz_state_pmccon004", &base(), 0x10, Put::World { pos: [1.0, 2.0, 3.0], quat: [0.0, 0.0, 0.0, 1.0] }).unwrap());
        let item = read_item(&root, &dir);
        let c = changes(&item).unwrap();
        assert_eq!((c.len(), c[0].edit.pos, c[0].layer.as_str()), (1, Some([1.0, 2.0, 3.0]), "vz_state_pmccon004"));
        // The same entity again changes its record; another adds one; the contribution is not added twice.
        d.wrote(write(&item, "vz_state_pmccon004", &base(), 0x10, Put::World { pos: [4.0, 2.0, 3.0], quat: [0.0, 0.0, 0.0, 1.0] }).unwrap());
        let item = read_item(&root, &dir);
        d.wrote(write(&item, "vz_state_pmccon004", &base(), 0x11, Put::World { pos: [0.0, 0.0, 0.0], quat: [0.0, 0.0, 0.0, 1.0] }).unwrap());
        let item = read_item(&root, &dir);
        assert_eq!(item.file.as_ref().unwrap().contributions.len(), 1);
        let c = changes(&item).unwrap();
        assert_eq!(c.iter().map(|c| c.edit.pos.unwrap()[0]).collect::<Vec<_>>(), [4.0, 0.0]);
        d.undo().unwrap();
        d.undo().unwrap();
        d.undo().unwrap();
        let item = read_item(&root, &dir);
        assert!(item.file.as_ref().unwrap().contributions.is_empty(), "the first write's item.yaml is back");
        assert!(!dir.join(edits_file("vz_state_pmccon004")).exists(), "the file it made is gone");
        d.redo().unwrap();
        assert_eq!(changes(&read_item(&root, &dir)).unwrap().len(), 1);
        assert!(!d.can_redo() || d.can_undo());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A linked child's edit writes its link's offset and leaves its Transform fields unwritten.
    #[test]
    fn a_linked_childs_edit_writes_its_link_offset() {
        let root = scratch("link");
        std::fs::create_dir_all(&root).unwrap();
        let ws = depot::scan(&root, None).unwrap();
        let dir = depot::create_item(&ws, "", "lamp", Vec::new()).unwrap();
        let item = read_item(&root, &dir);
        write(&item, "vz_state_mar_city_pristine", &base(), 0x0010_D532, Put::Link { pos: [4.0, 0.5, 0.0], quat: [0.0, 0.0, 0.0, 1.0] }).unwrap();
        let c = changes(&read_item(&root, &dir)).unwrap();
        assert_eq!((c[0].edit.pos, c[0].edit.quat), (None, None));
        assert_eq!(c[0].edit.link, Some(LinkEdit { pos: Some([4.0, 0.5, 0.0]), quat: Some([0.0, 0.0, 0.0, 1.0]) }));
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// Game-gated: a move written through the worker, built by qm, reads back moved.
#[cfg(all(test, feature = "retail"))]
mod retail {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_move_is_written_built_and_undone() {
        let vz = PathBuf::from(crate::app::retail_vz_wad());
        let root = std::env::temp_dir().join(format!("leveldraft-retail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let ws = depot::scan(&root, None).unwrap();
        let dir = depot::create_item(&ws, "", "move one", Vec::new()).unwrap();
        let base = depotworld::read_base(std::slice::from_ref(&vz), Which::Edit, "vz_state_pmccon004").unwrap();
        let p = base.places.iter().find(|p| !base.keys.is_empty() && p.pos != [0.0; 3]).expect("a placed entity");
        let (key, to) = (p.key, [p.pos[0] + 5.0, p.pos[1], p.pos[2]]);
        let job = Job::Edit { layer: "vz_state_pmccon004".into(), key, put: Put::World { pos: to, quat: p.quat } };
        let done = spawn(vec![vz.clone()], root.clone(), dir.clone(), job).recv_timeout(Duration::from_secs(120)).unwrap().unwrap();
        let mut d = Draft::default();
        d.open(dir.clone());
        d.wrote(done.snapshot.expect("a write"));
        let c = done.container.unwrap().expect("the layer as built");
        let moved = mercs2_formats::placement::load_placements(&c).unwrap().into_iter().find(|q| q.key == key).unwrap();
        assert_eq!(moved.pos, to);
        assert_eq!(changes(&read_item(&root, &dir)).unwrap().len(), 1);
        d.undo().unwrap();
        assert!(read_item(&root, &dir).file.unwrap().contributions.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
