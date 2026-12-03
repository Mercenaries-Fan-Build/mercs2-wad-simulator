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

    /// One snapshot of several writes made in turn: each file as it was before the first of them.
    fn merge(snaps: Vec<Snapshot>) -> Snapshot {
        let mut out: Vec<(PathBuf, Option<String>)> = Vec::new();
        for s in snaps {
            for (p, text) in s.0 {
                if !out.iter().any(|(q, _)| *q == p) {
                    out.push((p, text));
                }
            }
        }
        Snapshot(out)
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

/// Whether the item writes `layer`: edits it, adds to it, or adds it.
pub fn touches(item: &Item, layer: &str) -> bool {
    item.file.as_ref().is_ok_and(|f| {
        f.contributions.iter().any(|c| match c {
            Contribution::EditWorld { layer: l, .. } | Contribution::AddPlacement { layer: l, .. } | Contribution::AddLayer { name: l, .. } => {
                l.eq_ignore_ascii_case(layer)
            }
            _ => false,
        })
    })
}

/// The `src/` file the entities the item adds to a shipped layer go in (`add_placement`).
pub fn places_file(layer: &str) -> PathBuf {
    PathBuf::from("src").join(format!("{}.place.yaml", layer.to_ascii_lowercase()))
}

/// The `src/` file a new layer's entities go in (`add_layer`).
pub fn layer_file(layer: &str) -> PathBuf {
    PathBuf::from("src").join(format!("{}.layer.yaml", layer.to_ascii_lowercase()))
}

/// The item's entity file placing `key` (an `add_placement` or `add_layer` file) and the record's
/// index; none when the item does not place it.
pub fn owned(item: &Item, key: u32) -> Result<Option<(PathBuf, usize)>, String> {
    let f = item.file.as_ref().map_err(|e| e.clone())?;
    for c in &f.contributions {
        let rel = match c {
            Contribution::AddPlacement { entity, .. } => entity,
            Contribution::AddLayer { entities, .. } => entities,
            _ => continue,
        };
        let path = item.dir.join(rel);
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let file = mercs2_quartermaster::world::read_entities(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        if let Some(i) = file.records.iter().position(|r| r.key == key) {
            return Ok(Some((rel.clone(), i)));
        }
    }
    Ok(None)
}

/// The item's entity file `rel` as read, for a rewrite.
fn read_entity_file(item: &Item, rel: &Path) -> Result<(PathBuf, FileRead, mercs2_quartermaster::world::EntityFile), String> {
    let path = item.dir.join(rel);
    let prior = std::fs::read_to_string(&path).ok();
    let read = FileRead { exists: prior.is_some(), form: depotworld::read_form(Which::Place, prior.as_deref()), prior: prior.unwrap_or_default() };
    let file = match read.form.clone()? {
        Form::Entities(f) => f,
        Form::World(_) => return Err(format!("{} reads as an edit_world file", path.display())),
    };
    Ok((path, read, file))
}

/// Add entity `key` placing `model` at `pos`, turned `yaw` degrees, to `layer`: into the item's
/// `add_placement` file of that shipped layer, or, with `template`, into a new layer of that name in
/// the block `template` names (`add_layer`, and an `activate_layer` turning it on). The contributions
/// are added with the layer's first entity. The files as they were come back, for undo.
pub fn add(item: &Item, layer: &str, template: Option<&str>, key: u32, model: &str, pos: [f32; 3], yaw: f32) -> Result<Snapshot, String> {
    use mercs2_quartermaster::world::{EntityFile, EntityRecord};
    let f = item.file.as_ref().map_err(|e| e.clone())?;
    let existing = f.contributions.iter().find_map(|c| match c {
        Contribution::AddPlacement { layer: l, entity } if template.is_none() && l.eq_ignore_ascii_case(layer) => Some(entity.clone()),
        Contribution::AddLayer { name, entities, .. } if template.is_some() && name.eq_ignore_ascii_case(layer) => Some(entities.clone()),
        _ => None,
    });
    let (rel, contributions) = match (existing, template) {
        (Some(rel), _) => (rel, None),
        (None, None) => {
            let rel = places_file(layer);
            let mut next = f.clone();
            next.contributions.push(Contribution::AddPlacement { layer: layer.to_string(), entity: rel.clone() });
            (rel, Some(next))
        }
        (None, Some(template)) => {
            let rel = layer_file(layer);
            let mut next = f.clone();
            next.contributions.push(Contribution::AddLayer { name: layer.to_string(), template: template.to_string(), entities: rel.clone() });
            next.contributions.push(Contribution::ActivateLayer { layer: layer.to_string(), replaces: Vec::new() });
            (rel, Some(next))
        }
    };
    let (path, read, mut file) = if item.dir.join(&rel).exists() {
        read_entity_file(item, &rel)?
    } else {
        let path = item.dir.join(&rel);
        let read = FileRead { exists: false, prior: String::new(), form: depotworld::read_form(Which::Place, None) };
        (path, read, EntityFile { single: false, records: Vec::new() })
    };
    if file.records.iter().any(|r| r.key == key) {
        return Err(format!("{} already places 0x{key:08X}", path.display()));
    }
    file.records.push(EntityRecord { key, model: model.to_string(), pos, quat: None, yaw: Some(yaw), name: None });
    file.single = false;
    let snap = Snapshot::take(&[path.clone(), item.dir.join(depot::ITEM_FILE)]);
    let text = depotworld::edited_text(&read, Which::Place, &Form::Entities(file), None)?;
    if let Some(next) = contributions {
        depot::rewrite_item(item, &next)?;
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(snap)
}

/// The item's `edit_world` contribution of `layer`, by its index.
pub fn edit_of(item: &Item, layer: &str) -> Option<(usize, PathBuf)> {
    item.file.as_ref().ok()?.contributions.iter().enumerate().find_map(|(i, c)| match c {
        Contribution::EditWorld { layer: l, edits } if l.eq_ignore_ascii_case(layer) => Some((i, edits.clone())),
        _ => None,
    })
}

/// One change of the draft: its layer and its record. An entity the item adds reads as an edit naming
/// its key, model, position and turn, with `added` set.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub layer: String,
    pub file: PathBuf,
    pub edit: EntityEdit,
    pub added: bool,
}

/// Every change of the item, from its files as they are.
pub fn changes(item: &Item) -> Result<Vec<Change>, String> {
    let f = item.file.as_ref().map_err(|e| e.clone())?;
    let mut out = Vec::new();
    for c in &f.contributions {
        let (layer, rel) = match c {
            Contribution::EditWorld { layer, edits } => (layer, edits),
            Contribution::AddPlacement { layer, entity } => (layer, entity),
            Contribution::AddLayer { name, entities, .. } => (name, entities),
            _ => continue,
        };
        let path = item.dir.join(rel);
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        if let Contribution::EditWorld { .. } = c {
            let doc = mercs2_quartermaster::world::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            out.extend(doc.edits.into_iter().map(|edit| Change { layer: layer.clone(), file: rel.clone(), edit, added: false }));
        } else {
            let file = mercs2_quartermaster::world::read_entities(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            out.extend(file.records.into_iter().map(|r| Change {
                layer: layer.clone(),
                file: rel.clone(),
                edit: EntityEdit {
                    entity: format!("0x{:08X}", r.key),
                    pos: Some(r.pos),
                    quat: Some(r.quat.unwrap_or_else(|| depotworld::quat_deg([r.yaw.unwrap_or(0.0), 0.0, 0.0]))),
                    model: Some(r.model),
                    link: None,
                },
                added: true,
            }));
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
    // An entity the item places itself moves in its own record.
    if let Some((rel, i)) = owned(item, key)? {
        let Put::World { pos, quat } = put else {
            return Err(format!("0x{key:08X} is an entity this item adds; it hangs from no link"));
        };
        let (path, read, mut file) = read_entity_file(item, &rel)?;
        let r = &mut file.records[i];
        r.pos = pos;
        r.quat = Some(quat);
        r.yaw = None;
        let snap = Snapshot::take(&[path.clone()]);
        let text = depotworld::edited_text(&read, Which::Place, &Form::Entities(file), None)?;
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        return Ok(snap);
    }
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
    /// The job added `layer` as a new layer in the block this layer or block names, which the page opens.
    pub new_layer: Option<String>,
    /// The layer's container in qm's build, none when the item does not edit the layer; or why qm
    /// refused to build it. A refused build still keeps its write.
    pub container: Result<Option<Vec<u8>>, String>,
}

/// Layer `layer` as the item builds it: its entry of the block qm writes with every one of the item's
/// world writes applied (`build::world_blocks`). None when no block the item writes holds the layer;
/// an error with qm's findings when the build refuses it.
pub fn built(wads: &[PathBuf], item: &Item, layer: &str) -> Result<Option<Vec<u8>>, String> {
    let f = item.file.as_ref().map_err(|e| e.clone())?;
    let manifest = depot::item_manifest(f);
    let mut game = mercs2_quartermaster::game::GameStack::open(wads).map_err(|e| format!("{e:?}"))?;
    let findings: Vec<String> = mercs2_quartermaster::lint::placement_game_checks(&manifest, &item.dir, &mut game)
        .into_iter()
        .filter(|d| d.severity >= mercs2_quartermaster::lint::Severity::Error)
        .map(|d| format!("{}: {}", d.rule.code, d.message))
        .collect();
    if !findings.is_empty() {
        return Err(findings.join("; "));
    }
    let blocks = mercs2_quartermaster::build::world_blocks(&manifest, &item.dir, &mut game, Vec::new(), &mut Vec::new())
        .map_err(|e| e.to_string())?;
    let hash = mercs2_formats::hash::pandemic_hash_m2(layer);
    for b in &blocks {
        if let Some(e) = depotworld::layer_entries(&b.block)?.into_iter().find(|e| e.name == hash) {
            return depotworld::sub_block(&b.block, &[e.index]).map(Some);
        }
    }
    Ok(None)
}

/// The ground under world `(x, z)` at or below `y_from`: the render surface of the hi-res terrain cell
/// whose tile covers the point (`layers_static`'s `TerrainObject` placements), the point taken into the
/// cell's frame. An error when no tile covers it, a tile is turned other than about Y, or the cell has
/// no surface there below `y_from`.
pub fn ground_at(wads: &[PathBuf], x: f32, z: f32, y_from: f32) -> Result<f32, String> {
    use glam::{Quat, Vec3};
    let base = wads.first().ok_or("no game archive")?;
    let mut w = mercs2_engine::wad::open(&base.to_string_lossy())?;
    let (_, ls) = mercs2_engine::worldutil::find_terrain_blocks(&mut w)?;
    let tiles = mercs2_formats::placement::load_terrain_tiles(&ls)?;
    const HALF: f32 = 200.0;
    let tile = tiles
        .iter()
        .find(|t| (x - t.pos[0]).abs() <= HALF && (z - t.pos[2]).abs() <= HALF)
        .ok_or_else(|| format!("no terrain cell covers ({x:.1}, {z:.1})"))?;
    let q = Quat::from_array(tile.quat);
    let up = q * Vec3::Y;
    if (up - Vec3::Y).length() > 1e-4 {
        return Err(format!("terrain cell 0x{:08X} is tilted ({up:?} up); only a turn about Y is read", tile.terrainmesh_hash));
    }
    let local = q.inverse() * (Vec3::new(x, y_from, z) - Vec3::from(tile.pos));
    let container =
        mercs2_engine::wad::extract_container_typed(&mut w, tile.terrainmesh_hash, mercs2_engine::worldutil::TERRAINMESH_TYPE_HASH)?;
    let cell = mercs2_formats::terrainmesh::TerrainCell::decode(&container)?;
    let h = cell
        .height_below(local.x, local.z, local.y)?
        .ok_or_else(|| format!("terrain cell 0x{:08X} has no ground under ({x:.1}, {z:.1}) below {y_from:.1}", tile.terrainmesh_hash))?;
    Ok(h + tile.pos[1])
}

/// Move the entities the item adds to shipped layer `from` into a new layer `name` in the block
/// `template` names: its `add_placement` becomes an `add_layer`, its records move to the new layer's
/// file ([`layer_file`]), and an `activate_layer` turns the new layer on. The new layer's block is what
/// the item then ships, not `from`'s. The files as they were come back, for undo.
pub fn to_new_layer(item: &Item, from: &str, name: &str, template: &str) -> Result<Snapshot, String> {
    let mut f = item.file.clone()?;
    let (at, entity) = f
        .contributions
        .iter()
        .enumerate()
        .find_map(|(i, c)| match c {
            Contribution::AddPlacement { layer, entity } if layer.eq_ignore_ascii_case(from) => Some((i, entity.clone())),
            _ => None,
        })
        .ok_or_else(|| format!("the item adds nothing to {from}"))?;
    if touches(item, name) {
        return Err(format!("the item already writes a layer named {name}"));
    }
    let shared = f.contributions.iter().enumerate().any(|(i, c)| {
        i != at && matches!(c, Contribution::AddPlacement { entity: e, .. } | Contribution::AddLayer { entities: e, .. } if *e == entity)
    });
    if shared {
        return Err(format!("{} is the entity file of another contribution too", entity.display()));
    }
    // The records move to the new layer's own file, so a later add to `from` starts a file of its own.
    let to = layer_file(name);
    let (from_path, to_path) = (item.dir.join(&entity), item.dir.join(&to));
    if to_path.exists() {
        return Err(format!("{} already exists", to_path.display()));
    }
    let text = std::fs::read_to_string(&from_path).map_err(|e| format!("{}: {e}", from_path.display()))?;
    f.contributions[at] = Contribution::AddLayer { name: name.to_string(), template: template.to_string(), entities: to };
    f.contributions.push(Contribution::ActivateLayer { layer: name.to_string(), replaces: Vec::new() });
    let snap = Snapshot::take(&[item.dir.join(depot::ITEM_FILE), from_path.clone(), to_path.clone()]);
    let moved = std::fs::write(&to_path, text)
        .map_err(|e| format!("{}: {e}", to_path.display()))
        .and_then(|()| depot::rewrite_item(item, &f))
        .and_then(|()| std::fs::remove_file(&from_path).map_err(|e| format!("{}: {e}", from_path.display())));
    match moved {
        Ok(()) => Ok(snap),
        Err(e) => {
            snap.restore().map_err(|r| format!("{e}; and the files were not put back: {r}"))?;
            Err(e)
        }
    }
}

/// The mission-flow script a job's switch is appended to: retail switches world layers from its
/// bindings (`vz/wifmissionflow.lua` `GetOriginalFlowData`, e.g. PmcCon003's `fConseq`).
pub const FLOW_SCRIPT: &str = "wifmissionflow";

/// The item's `src/` file holding its job switches ([`switch_with_job`]).
pub fn switch_file() -> PathBuf {
    PathBuf::from("src").join(format!("{FLOW_SCRIPT}.switch.lua"))
}

/// A name that may go into the switch's Lua as written: a layer or a mission id.
fn lua_name(what: &str, name: &str) -> Result<(), String> {
    if !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        Ok(())
    } else {
        Err(format!("{what} {name:?} has a character other than a letter, a digit or _"))
    }
}

/// The Lua that adds a mission-flow binding as retail's are (`MrxMissionFlow.Refresh`,
/// `resident/mrxmissionflow.lua`): when `mission` has completed (its key, `HasKey`), mark `replaces`
/// for removal and `layer` for addition (`MrxLayerManager`). The marks are saved with the game
/// (`MrxLayerManager.SaveSingleton`) and load at the next PMC entry, as retail's own switches do. It
/// wraps the global `GetOriginalFlowData`, which `Reset` reads when the world starts, so several
/// blocks compose.
pub fn switch_block(mission: &str, layer: &str, replaces: &[String]) -> Result<String, String> {
    lua_name("mission", mission)?;
    lua_name("layer", layer)?;
    for r in replaces {
        lua_name("layer", r)?;
    }
    let list = |names: &[String]| names.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(", ");
    let removal = if replaces.is_empty() { String::new() } else { format!("      MrxLayerManager.MarkForRemoval({{{}}})\n", list(replaces)) };
    Ok(format!(
        "\n-- Switch with the job: {layer} goes on when {mission} completes.\n\
         local _qm_flow_{layer} = GetOriginalFlowData\n\
         function GetOriginalFlowData()\n  \
           local t = _qm_flow_{layer}()\n  \
           t.Qm_{layer} = {{\n    \
             fPrereq = function()\n      \
               return HasKey(\"{mission}\")\n    \
             end,\n    \
             fConseq = function()\n\
         {removal}      MrxLayerManager.MarkForAddition({{\"{layer}\"}})\n    \
             end\n  \
           }}\n  \
           return t\n\
         end\n"
    ))
}

/// Switch the item's layer `layer` on when `mission` completes rather than at every world start: its
/// `activate_layer` gives way to a [`switch_block`] in the item's `patch_lua` on [`FLOW_SCRIPT`]
/// ([`switch_file`], made or added to). The files as they were come back, for undo.
pub fn switch_with_job(item: &Item, layer: &str, mission: &str) -> Result<Snapshot, String> {
    let mut f = item.file.clone()?;
    let (at, replaces) = f
        .contributions
        .iter()
        .enumerate()
        .find_map(|(i, c)| match c {
            Contribution::ActivateLayer { layer: l, replaces } if l.eq_ignore_ascii_case(layer) => Some((i, replaces.clone())),
            _ => None,
        })
        .ok_or_else(|| format!("the item does not switch {layer} on at world start"))?;
    let block = switch_block(mission, layer, &replaces)?;
    let rel = switch_file();
    let path = item.dir.join(&rel);
    let patched = f.contributions.iter().any(|c| matches!(c, Contribution::PatchLua { target, append } if target.eq_ignore_ascii_case(FLOW_SCRIPT) && *append == rel));
    f.contributions.remove(at);
    if !patched {
        f.contributions.push(Contribution::PatchLua { target: FLOW_SCRIPT.into(), append: rel.clone() });
    }
    let prior = if path.exists() { std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))? } else { String::new() };
    let snap = Snapshot::take(&[item.dir.join(depot::ITEM_FILE), path.clone()]);
    std::fs::create_dir_all(item.dir.join("src")).map_err(|e| format!("{}: {e}", item.dir.join("src").display()))?;
    let wrote = std::fs::write(&path, prior + &block).map_err(|e| format!("{}: {e}", path.display())).and_then(|()| depot::rewrite_item(item, &f));
    match wrote {
        Ok(()) => Ok(snap),
        Err(e) => {
            snap.restore().map_err(|r| format!("{e}; and the files were not put back: {r}"))?;
            Err(e)
        }
    }
}

/// What the Checks board reads of the draft: the item's number, its changes, its lint findings
/// (`(code, message, is an error)`), and the layers it adds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub number: Option<u16>,
    pub changes: Vec<Change>,
    pub lint: Vec<(String, String, bool)>,
    pub new_layers: Vec<String>,
}

/// The draft item at `dir` of the workspace `root`, read for the Checks board.
pub fn info(root: &Path, dir: &Path) -> Result<Info, String> {
    let item = read_item(root, dir);
    let f = item.file.as_ref().map_err(|e| e.clone())?;
    let lint = item
        .checks
        .lint
        .iter()
        .map(|d| (d.rule.code.to_string(), d.message.clone(), d.severity >= mercs2_quartermaster::lint::Severity::Error))
        .collect();
    let new_layers = f
        .contributions
        .iter()
        .filter_map(|c| match c {
            Contribution::AddLayer { name, .. } => Some(name.clone()),
            _ => None,
        })
        .collect();
    Ok(Info { number: f.number, changes: changes(&item)?, lint, new_layers })
}

/// One layer block the item writes: its path, how many layers it holds, its size decompressed, and the
/// item's layers in it. Another Shipment writing any layer of it conflicts at `qm link` (M0207).
#[derive(Clone, Debug, PartialEq)]
pub struct Claim {
    pub block: String,
    pub layers: usize,
    pub bytes: usize,
    pub writes: Vec<String>,
}

/// Every layer block the item's world writes go into, as qm resolves them (`build::WorldWrite::base`).
pub fn claims(wads: &[PathBuf], item: &Item) -> Result<Vec<Claim>, String> {
    let f = item.file.as_ref().map_err(|e| e.clone())?;
    let mut game = mercs2_quartermaster::game::GameStack::open(wads).map_err(|e| format!("{e:?}"))?;
    let mut out: Vec<Claim> = Vec::new();
    for c in &f.contributions {
        let (name, inputs) = match c {
            Contribution::AddTinyGeometry { layer, .. } => {
                let inputs = game.layer_by_name(layer)?.map(|(i, _)| i).ok_or_else(|| format!("{layer:?} is not a layer of the game stack"))?;
                (layer.clone(), inputs)
            }
            _ => match mercs2_quartermaster::build::WorldWrite::of(c, &item.dir)? {
                Some(w) => {
                    let name = match c {
                        Contribution::EditWorld { layer, .. } | Contribution::AddPlacement { layer, .. } => layer.clone(),
                        Contribution::AddLayer { name, .. } => name.clone(),
                        _ => c.kind().to_string(),
                    };
                    (name, w.base(&mut game)?)
                }
                None => continue,
            },
        };
        match out.iter_mut().find(|k| k.block.eq_ignore_ascii_case(&inputs.path)) {
            Some(k) => {
                if !k.writes.iter().any(|w| w.eq_ignore_ascii_case(&name)) {
                    k.writes.push(name);
                }
            }
            None => out.push(Claim {
                layers: depotworld::layer_entries(&inputs.block)?.len(),
                bytes: inputs.block.len(),
                block: inputs.path,
                writes: vec![name],
            }),
        }
    }
    Ok(out)
}

/// What a worker is asked.
pub enum Job {
    /// Set `key` of `layer` to stand on the ground under `pos`, turned `quat`, and raise or lower each of
    /// `with` (`(layer, key, stored position, turn)`) as far; then build the layer.
    Drop { layer: String, key: u32, pos: [f32; 3], quat: [f32; 4], with: Vec<(String, u32, [f32; 3], [f32; 4])> },
    /// Write `put` for `key` of `layer`, and each of `with` (`(layer, key, put)`); then build the layer.
    Edit { layer: String, key: u32, put: Put, with: Vec<(String, u32, Put)> },
    /// Add an entity of `model` at `pos`, turned `yaw` degrees, to `layer` (a new layer in the block
    /// `template` names, when given), keyed from the item's range; then build the layer.
    Add { layer: String, template: Option<String>, model: String, pos: [f32; 3], yaw: f32 },
    /// Build the layer as the item has it.
    Rebuild { layer: String },
    /// Make the item's additions to the layer `from` a new layer `name` of the block `template` names
    /// ([`to_new_layer`]); then build the new layer.
    NewLayerFrom { from: String, name: String, template: String },
}

/// Write `first`, then each of `with` (`(layer, key, put)`), each read against its own layer's block, as
/// one change of the draft: the files as they were before the first write.
fn write_all(wads: &[PathBuf], root: &Path, dir: &Path, first: (String, u32, Put), with: Vec<(String, u32, Put)>) -> Result<Snapshot, String> {
    let mut snaps = Vec::new();
    for (layer, key, put) in std::iter::once(first).chain(with) {
        let base = depotworld::read_base(wads, Which::Edit, &layer)?;
        snaps.push(write(&read_item(root, dir), &layer, &base, key, put)?);
    }
    Ok(Snapshot::merge(snaps))
}

/// The next free key of the item at `dir`: its number (given now when it has none), then the first key
/// of that range neither the item nor the game stack places.
fn next_key(wads: &[PathBuf], root: &Path, dir: &Path) -> Result<u32, String> {
    let ws = depot::scan(root, None)?;
    let item = ws.items.iter().find(|i| i.dir == dir).ok_or_else(|| format!("{} is not an item of the workspace", dir.display()))?;
    let n = depot::number_item(&ws, item)?;
    let used = depotworld::item_keys(&read_item(root, dir))?;
    let stack = depotworld::read_stack_keys(wads)?;
    depotworld::free_key(n, &used, &stack)
}

/// Run `job` on the item at `dir` of the workspace `root`, against the game stack `wads`, on a worker.
pub fn spawn(wads: Vec<PathBuf>, root: PathBuf, dir: PathBuf, job: Job) -> std::sync::mpsc::Receiver<Result<Done, String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let run = || -> Result<Done, String> {
            let (layer, snapshot, new_layer) = match job {
                Job::Edit { layer, key, put, with } => {
                    let snap = write_all(&wads, &root, &dir, (layer.clone(), key, put), with)?;
                    (layer, Some(snap), None)
                }
                Job::Drop { layer, key, pos, quat, with } => {
                    // From 2 m above where it stands, so an entity sunk a little finds the ground over it.
                    let y = ground_at(&wads, pos[0], pos[2], pos[1] + 2.0)?;
                    let rise = y - pos[1];
                    let with = with.into_iter().map(|(l, k, p, q)| (l, k, Put::World { pos: [p[0], p[1] + rise, p[2]], quat: q })).collect();
                    let snap = write_all(&wads, &root, &dir, (layer.clone(), key, Put::World { pos: [pos[0], y, pos[2]], quat }), with)?;
                    (layer, Some(snap), None)
                }
                Job::Add { layer, template, model, pos, yaw } => {
                    let key = next_key(&wads, &root, &dir)?;
                    let snap = add(&read_item(&root, &dir), &layer, template.as_deref(), key, &model, pos, yaw)?;
                    (layer, Some(snap), template)
                }
                Job::Rebuild { layer } => (layer, None, None),
                Job::NewLayerFrom { from, name, template } => {
                    let snap = to_new_layer(&read_item(&root, &dir), &from, &name, &template)?;
                    (name, Some(snap), Some(template))
                }
            };
            let container = built(&wads, &read_item(&root, &dir), &layer);
            Ok(Done { snapshot, layer, new_layer, container })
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
    /// Make the item's additions to the layer `from` a new layer `name` of the block `template` names.
    NewLayerFrom { from: String, name: String, template: String },
    /// Drop the change held for a name ([`submit`]) unwritten.
    DropHeld,
    /// Copy the item into the Shipment the Shipment page has open.
    CopyToShipment(PathBuf),
    /// Switch the item's layer on when the mission completes, not at world start ([`switch_with_job`]).
    SwitchWithJob { layer: String, mission: String },
}

/// A draft worker's answer.
pub type Running = std::sync::mpsc::Receiver<Result<Done, String>>;

/// Run `job` on the open item of the workspace `root`, against `wads`. With no item open the job is
/// held, and [`name_prompt`] asks once for the name of the item to make for it: `Ok(None)`. An error
/// says why it cannot run: no workspace, a change still being written, or one already held.
pub fn submit(draft: &Draft, root: Option<&Path>, wads: Vec<PathBuf>, busy: bool, job: Job, b: &mut BoardUi) -> Result<Option<Running>, String> {
    let root = root.ok_or("the draft is an item of the Depot workspace: choose one in Settings, Depot workspace")?;
    if busy {
        return Err("the draft is still writing the last change".into());
    }
    match &draft.item {
        Some(dir) => Ok(Some(spawn(wads, root.to_path_buf(), dir.clone(), job))),
        None if b.held.is_some() => Err("name the World edit item the last change goes into first".into()),
        None => {
            b.held = Some(job);
            Ok(None)
        }
    }
}

/// The name prompt of a change held for an item ([`submit`]): Make makes a World edit item of the name
/// and the held change goes into it; Cancel drops the change.
pub fn name_prompt(ctx: &egui::Context, b: &mut BoardUi) -> Vec<DraftAct> {
    use crate::gui::theme;
    let mut acts = Vec::new();
    if b.held.is_none() {
        return acts;
    }
    egui::Window::new("World edit item")
        .id(egui::Id::unique("level.draft.name_prompt"))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .show(ctx, |ui| {
            ui.label("Every change on the Level page goes into a World edit item of the Depot. Name the one this change starts.");
            let field = ui.add(egui::TextEdit::singleline(&mut b.held_name).hint_text("item name").desired_width(260.0));
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let name = b.held_name.trim().to_string();
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    acts.push(DraftAct::DropHeld);
                }
                if (theme::primary_button(ui, "Make it", !name.is_empty()).clicked() || enter) && !name.is_empty() {
                    acts.push(DraftAct::New(name.clone()));
                }
            });
        });
    acts
}

/// The board's state: the name a new item takes, and the workspace's items as last read.
#[derive(Default)]
pub struct BoardUi {
    pub new_name: String,
    pub items: Option<Result<Vec<Item>, String>>,
    /// The Put it in a new layer form: the layer the additions leave, the new layer's name, and the
    /// layer or block it joins.
    pub new_layer: Option<(String, String, String)>,
    /// A change made with no item open, held while [`name_prompt`] asks for the item's name.
    pub held: Option<Job>,
    pub held_name: String,
    /// The Shipment the Shipment page has open: what Copy to Shipment copies into. Set by the app.
    pub shipment: Option<PathBuf>,
    /// The level's missions, for Switch with the job; set by the app from the catalog. The one chosen.
    pub missions: Vec<String>,
    pub mission: String,
    /// The open item's claims ([`claims`]): being read on a worker, or read; for the item at `.0`.
    claims: Option<(PathBuf, ClaimsRead)>,
}

enum ClaimsRead {
    Reading(std::sync::mpsc::Receiver<Result<Vec<Claim>, String>>),
    Read(Result<Vec<Claim>, String>),
}

impl BoardUi {
    /// Read the workspace, and the open item's claims, again on the next draw.
    pub fn forget(&mut self) {
        self.items = None;
        self.claims = None;
    }

    /// The claims of the item at `dir`: read on a worker the first time they are asked for; `None` while
    /// it reads.
    fn claims(&mut self, wads: &[PathBuf], root: &Path, dir: &Path) -> Option<&Result<Vec<Claim>, String>> {
        if self.claims.as_ref().is_none_or(|(d, _)| d != dir) {
            let (tx, rx) = std::sync::mpsc::channel();
            let (wads, item) = (wads.to_vec(), read_item(root, dir));
            std::thread::spawn(move || {
                let _ = tx.send(claims(&wads, &item));
            });
            self.claims = Some((dir.to_path_buf(), ClaimsRead::Reading(rx)));
        }
        let (_, state) = self.claims.as_mut()?;
        if let ClaimsRead::Reading(rx) = state {
            match rx.try_recv() {
                Ok(r) => *state = ClaimsRead::Read(r),
                Err(std::sync::mpsc::TryRecvError::Empty) => return None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => *state = ClaimsRead::Read(Err("the claims reader stopped before it finished".into())),
            }
        }
        match state {
            ClaimsRead::Read(r) => Some(r),
            ClaimsRead::Reading(_) => None,
        }
    }
}

/// The Draft board, filling `ui`. `root` is the Depot workspace.
pub fn center(ui: &mut egui::Ui, draft: &Draft, root: Option<&Path>, wads: &[PathBuf], b: &mut BoardUi) -> Vec<DraftAct> {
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
    let claims = draft.item.as_ref().and_then(|d| b.claims(wads, root, d)).cloned();
    egui::Frame::NONE.inner_margin(egui::Margin::same(12)).show(ui, |ui| {
        ui.columns(2, |cols| {
            let (l, r) = cols.split_at_mut(1);
            let ui = &mut l[0];
            theme::card(ui, "World edit item", open.as_ref().and_then(|i| i.state()).map(|s| s.label()), |ui| match &open {
                Some(item) => {
                    ui.label(egui::RichText::new(&item.name).color(theme::TX));
                    ui.label(egui::RichText::new(item.dir.display().to_string()).small().color(theme::DIM));
                    ui.horizontal_wrapped(|ui| {
                        if ui.add_enabled(draft.can_undo(), egui::Button::new("Undo")).clicked() {
                            acts.push(DraftAct::Undo);
                        }
                        if ui.add_enabled(draft.can_redo(), egui::Button::new("Redo")).clicked() {
                            acts.push(DraftAct::Redo);
                        }
                        if ui.button("Open in Depot").on_hover_text("Its checks and build, Mark Ready, Copy to Shipment").clicked() {
                            acts.push(DraftAct::InDepot(item.dir.clone()));
                        }
                        let label = match &b.shipment {
                            Some(s) => format!("Copy to {}", s.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()),
                            None => "Copy to Shipment".to_string(),
                        };
                        let copy = ui.add_enabled(b.shipment.is_some(), egui::Button::new(label));
                        if copy.on_disabled_hover_text("Open a Shipment on the Shipment page first").clicked() {
                            acts.push(DraftAct::CopyToShipment(item.dir.clone()));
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
            if open.is_some() {
                let count = claims.as_ref().and_then(|r| r.as_ref().ok()).map(|c| c.len().to_string());
                theme::card(ui, "Claims", count.as_deref(), |ui| match &claims {
                    None => {
                        ui.label(egui::RichText::new("Reading the blocks the item writes\u{2026}").color(theme::DIM));
                    }
                    Some(Err(e)) => {
                        ui.label(egui::RichText::new(e).color(theme::BAD));
                    }
                    Some(Ok(list)) if list.is_empty() => {
                        ui.label(egui::RichText::new("The item writes no layer block").color(theme::DIM));
                    }
                    Some(Ok(list)) => {
                        ui.label(
                            egui::RichText::new("Each block ships whole: another Shipment writing any layer of it conflicts at qm link (M0207)")
                                .small()
                                .color(theme::DIM),
                        );
                        for c in list {
                            theme::eyebrow(ui, &c.block);
                            theme::kv(ui, "layers in the block", egui::RichText::new(c.layers.to_string()));
                            theme::kv(ui, "size", egui::RichText::new(format!("{:.2} MB", c.bytes as f64 / 1e6)));
                            ui.label(egui::RichText::new("this item writes").color(theme::DIM));
                            ui.add(egui::Label::new(egui::RichText::new(c.writes.join(", ")).color(theme::TX)).wrap());
                        }
                    }
                });
                let added: Vec<String> = open
                    .as_ref()
                    .and_then(|i| i.file.as_ref().ok())
                    .map(|f| {
                        f.contributions
                            .iter()
                            .filter_map(|c| match c {
                                Contribution::AddPlacement { layer, .. } => Some(layer.clone()),
                                _ => None,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let at_start: Vec<String> = open
                    .as_ref()
                    .and_then(|i| i.file.as_ref().ok())
                    .map(|f| {
                        f.contributions
                            .iter()
                            .filter_map(|c| match c {
                                Contribution::ActivateLayer { layer, .. } => Some(layer.clone()),
                                _ => None,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if !at_start.is_empty() {
                    theme::card(ui, "Switch", Some(&at_start.len().to_string()), |ui| {
                        ui.label(
                            egui::RichText::new(
                                "These go on at every world start (activate_layer). Switched with a job, a layer goes on when that mission completes, saved with the game, and loads at the next PMC visit, as the game's own switches do",
                            )
                            .small()
                            .color(theme::DIM),
                        );
                        egui::ComboBox::from_id_salt("draft.switch.mission")
                            .selected_text(if b.mission.is_empty() { "a mission" } else { b.mission.as_str() })
                            .width(200.0)
                            .show_ui(ui, |ui| {
                                for m in &b.missions {
                                    ui.selectable_value(&mut b.mission, m.clone(), m);
                                }
                            });
                        for layer in &at_start {
                            ui.horizontal(|ui| {
                                ui.add(egui::Label::new(egui::RichText::new(layer).color(theme::TX)).truncate());
                                let ready = !b.mission.is_empty();
                                let go = ui.add_enabled(ready, egui::Button::new("Switch with the job"));
                                if go.on_disabled_hover_text("Choose the mission first").clicked() {
                                    acts.push(DraftAct::SwitchWithJob { layer: layer.clone(), mission: b.mission.clone() });
                                }
                            });
                        }
                    });
                }
                if !added.is_empty() {
                    theme::card(ui, "Put it in a new layer", None, |ui| {
                        ui.label(
                            egui::RichText::new("The item's additions to a layer become a layer of their own, which the item activates")
                                .small()
                                .color(theme::DIM),
                        );
                        for from in &added {
                            let on = b.new_layer.as_ref().is_some_and(|(f, _, _)| f.eq_ignore_ascii_case(from));
                            if ui.selectable_label(on, format!("the additions to {from}")).clicked() {
                                b.new_layer = if on { None } else { Some((from.clone(), String::new(), from.clone())) };
                            }
                        }
                        if let Some((from, name, template)) = &mut b.new_layer {
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new("name").color(theme::DIM));
                                ui.add(egui::TextEdit::singleline(name).hint_text("vz_state_my_layer").desired_width(200.0));
                            });
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new("joins the block of").color(theme::DIM));
                                ui.add(egui::TextEdit::singleline(template).desired_width(200.0));
                            });
                            let ready = !name.trim().is_empty() && !template.trim().is_empty();
                            if ui.add_enabled(ready, egui::Button::new("Put it in a new layer")).clicked() {
                                acts.push(DraftAct::NewLayerFrom {
                                    from: from.clone(),
                                    name: name.trim().to_string(),
                                    template: template.trim().to_string(),
                                });
                            }
                        }
                    });
                }
            }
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
                                let verb = if ch.added { "added" } else { "edited" };
                                let r = ui.add(
                                    egui::Label::new(format!("{} · {} {verb} · {what}", ch.layer, ch.edit.entity)).truncate().sense(egui::Sense::click()),
                                );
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
    use std::collections::HashMap;

    fn base() -> Base {
        Base { path: "blocks\\VZ\\x_P000_Q3.block".into(), block: Vec::new(), places: Vec::new(), at: HashMap::new(), models: HashMap::new() }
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

    /// An entity added to a shipped layer goes in that layer's `add_placement` file, added with the
    /// layer's first entity; a move of it rewrites its own record, not an `edit_world`; a new layer's
    /// first entity adds `add_layer` and `activate_layer`; undo takes an add back.
    #[test]
    fn an_added_entity_lives_in_the_items_own_file_and_moves_there() {
        let root = scratch("add");
        std::fs::create_dir_all(&root).unwrap();
        let ws = depot::scan(&root, None).unwrap();
        let dir = depot::create_item(&ws, "", "props", Vec::new()).unwrap();
        let mut d = Draft::default();
        d.open(dir.clone());
        let item = read_item(&root, &dir);
        d.wrote(add(&item, "vz_state_pmccon004", None, 0x0F00_1001, "global_barrela", [1.0, 2.0, 3.0], 90.0).unwrap());
        let item = read_item(&root, &dir);
        add(&item, "vz_state_pmccon004", None, 0x0F00_1002, "global_barrela", [5.0, 2.0, 3.0], 0.0).unwrap();
        let item = read_item(&root, &dir);
        assert_eq!(
            item.file.as_ref().unwrap().contributions,
            vec![Contribution::AddPlacement { layer: "vz_state_pmccon004".into(), entity: places_file("vz_state_pmccon004") }]
        );
        assert_eq!(owned(&item, 0x0F00_1002).unwrap(), Some((places_file("vz_state_pmccon004"), 1)));
        assert!(add(&item, "vz_state_pmccon004", None, 0x0F00_1002, "m", [0.0; 3], 0.0).unwrap_err().contains("already places"));
        write(&item, "vz_state_pmccon004", &base(), 0x0F00_1001, Put::World { pos: [9.0, 2.0, 3.0], quat: [0.0, 0.0, 0.0, 1.0] }).unwrap();
        let item = read_item(&root, &dir);
        assert_eq!(item.file.as_ref().unwrap().contributions.len(), 1, "no edit_world for an entity the item adds");
        let c = changes(&item).unwrap();
        assert!(c.iter().all(|c| c.added));
        assert_eq!(c.iter().map(|c| c.edit.pos.unwrap()[0]).collect::<Vec<_>>(), [9.0, 5.0]);
        let refused = write(&item, "vz_state_pmccon004", &base(), 0x0F00_1001, Put::Link { pos: [0.0; 3], quat: [0.0, 0.0, 0.0, 1.0] });
        assert!(refused.unwrap_err().contains("no link"));

        add(&item, "vz_state_props_new", Some("vz_state_pmccon004"), 0x0F00_1003, "global_barrela", [0.0; 3], 0.0).unwrap();
        let kinds = read_item(&root, &dir).kinds();
        assert_eq!(kinds, ["add_placement", "add_layer", "activate_layer"]);
        let text = std::fs::read_to_string(dir.join(layer_file("vz_state_props_new"))).unwrap();
        assert_eq!(
            mercs2_quartermaster::world::read_entities(&text).unwrap().records.iter().map(|r| r.key).collect::<Vec<_>>(),
            [0x0F00_1003]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Switch with the job: the item's `activate_layer` gives way to a binding in its `patch_lua` on
    /// `wifmissionflow`, which compiles with the game's Lua; a second layer's binding joins the same
    /// file; a name that is not a plain identifier is refused; undo puts every file back.
    #[test]
    fn a_layer_switches_with_a_job() {
        let block = switch_block("PmcCon003", "vz_state_props_new", &["vz_state_old".to_string()]).unwrap();
        assert_eq!(
            block,
            "\n-- Switch with the job: vz_state_props_new goes on when PmcCon003 completes.\n\
             local _qm_flow_vz_state_props_new = GetOriginalFlowData\n\
             function GetOriginalFlowData()\n\
             \x20 local t = _qm_flow_vz_state_props_new()\n\
             \x20 t.Qm_vz_state_props_new = {\n\
             \x20   fPrereq = function()\n\
             \x20     return HasKey(\"PmcCon003\")\n\
             \x20   end,\n\
             \x20   fConseq = function()\n\
             \x20     MrxLayerManager.MarkForRemoval({\"vz_state_old\"})\n\
             \x20     MrxLayerManager.MarkForAddition({\"vz_state_props_new\"})\n\
             \x20   end\n\
             \x20 }\n\
             \x20 return t\n\
             end\n"
        );
        mercs2_luac::compile(&block, "=switch").unwrap_or_else(|e| panic!("{e:?}"));
        assert!(switch_block("PmcCon003", "a\"); os.exit(", &[]).unwrap_err().contains("character"));

        let root = scratch("switch");
        std::fs::create_dir_all(&root).unwrap();
        let ws = depot::scan(&root, None).unwrap();
        let layers = [("vz_state_a", "src/a.layer.yaml"), ("vz_state_b", "src/b.layer.yaml")];
        let mut contributions = Vec::new();
        for (l, file) in layers {
            contributions.push(Contribution::AddLayer { name: l.into(), template: "vz_state_pmccon004".into(), entities: PathBuf::from(file) });
            contributions.push(Contribution::ActivateLayer { layer: l.into(), replaces: Vec::new() });
        }
        let dir = depot::create_item(&ws, "", "switch", contributions).unwrap();
        let before = std::fs::read(dir.join(depot::ITEM_FILE)).unwrap();
        let mut d = Draft::default();
        d.open(dir.clone());
        d.wrote(switch_with_job(&read_item(&root, &dir), "vz_state_a", "PmcCon003").unwrap());
        d.wrote(switch_with_job(&read_item(&root, &dir), "vz_state_b", "ChiCon002").unwrap());
        assert_eq!(read_item(&root, &dir).kinds(), ["add_layer", "add_layer", "patch_lua"]);
        let text = std::fs::read_to_string(dir.join(switch_file())).unwrap();
        assert!(text.contains("HasKey(\"PmcCon003\")") && text.contains("HasKey(\"ChiCon002\")"), "{text}");
        mercs2_luac::compile(&text, "=switches").unwrap_or_else(|e| panic!("{e:?}"));
        assert!(switch_with_job(&read_item(&root, &dir), "vz_state_a", "PmcCon003").unwrap_err().contains("does not switch"));
        d.undo().unwrap();
        d.undo().unwrap();
        assert_eq!(std::fs::read(dir.join(depot::ITEM_FILE)).unwrap(), before);
        assert!(!dir.join(switch_file()).exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A change with no item open is held once for a name; a second waits for the first; none runs
    /// without a workspace or while one is written.
    #[test]
    fn a_change_with_no_item_is_held_for_a_name() {
        let root = scratch("held");
        let (d, mut b) = (Draft::default(), BoardUi::default());
        let job = || Job::Rebuild { layer: "vz_state_pmccon004".into() };
        assert!(submit(&d, None, Vec::new(), false, job(), &mut b).unwrap_err().contains("Depot workspace"));
        assert!(submit(&d, Some(&root), Vec::new(), true, job(), &mut b).unwrap_err().contains("still writing"));
        assert!(b.held.is_none());
        assert!(submit(&d, Some(&root), Vec::new(), false, job(), &mut b).unwrap().is_none());
        assert!(matches!(b.held, Some(Job::Rebuild { .. })));
        assert!(submit(&d, Some(&root), Vec::new(), false, job(), &mut b).unwrap_err().contains("name the World edit item"));
    }

    /// Put it in a new layer: the item's additions to a layer become an `add_layer` of their own file,
    /// which the item activates; a later add to the shipped layer starts a file of its own; a name the
    /// item already writes is refused; undo puts every file back.
    #[test]
    fn additions_to_a_layer_move_to_a_new_layer() {
        let root = scratch("newlayer");
        std::fs::create_dir_all(&root).unwrap();
        let ws = depot::scan(&root, None).unwrap();
        let dir = depot::create_item(&ws, "", "props", Vec::new()).unwrap();
        let mut d = Draft::default();
        d.open(dir.clone());
        add(&read_item(&root, &dir), "vz_state_pmccon004", None, 0x0F00_1001, "global_barrela", [1.0, 2.0, 3.0], 0.0).unwrap();
        let before = std::fs::read(dir.join(depot::ITEM_FILE)).unwrap();
        let placed = std::fs::read(dir.join(places_file("vz_state_pmccon004"))).unwrap();
        let item = read_item(&root, &dir);
        assert!(to_new_layer(&item, "vz_state_pmccon005", "vz_state_x", "vz_state_pmccon004").unwrap_err().contains("adds nothing"));
        assert!(to_new_layer(&item, "vz_state_pmccon004", "VZ_STATE_PMCCON004", "vz_state_pmccon004").unwrap_err().contains("already writes"));
        d.wrote(to_new_layer(&item, "vz_state_pmccon004", "vz_state_props_new", "vz_state_pmccon040").unwrap());
        let item = read_item(&root, &dir);
        assert_eq!(
            item.file.as_ref().unwrap().contributions,
            vec![
                Contribution::AddLayer {
                    name: "vz_state_props_new".into(),
                    template: "vz_state_pmccon040".into(),
                    entities: layer_file("vz_state_props_new"),
                },
                Contribution::ActivateLayer { layer: "vz_state_props_new".into(), replaces: Vec::new() },
            ]
        );
        assert_eq!(owned(&item, 0x0F00_1001).unwrap(), Some((layer_file("vz_state_props_new"), 0)));
        assert!(!dir.join(places_file("vz_state_pmccon004")).exists(), "the records left the shipped layer's file");
        d.wrote(add(&item, "vz_state_pmccon004", None, 0x0F00_1002, "global_barrela", [4.0, 2.0, 3.0], 0.0).unwrap());
        let item = read_item(&root, &dir);
        assert_eq!(owned(&item, 0x0F00_1002).unwrap(), Some((places_file("vz_state_pmccon004"), 0)), "a file of its own");
        assert_eq!(owned(&item, 0x0F00_1001).unwrap(), Some((layer_file("vz_state_props_new"), 0)));
        d.undo().unwrap();
        d.undo().unwrap();
        assert_eq!(std::fs::read(dir.join(depot::ITEM_FILE)).unwrap(), before);
        assert_eq!(std::fs::read(dir.join(places_file("vz_state_pmccon004"))).unwrap(), placed);
        assert!(!dir.join(layer_file("vz_state_props_new")).exists(), "the file the move made is gone");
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
        let p = base.places.iter().find(|p| p.pos != [0.0; 3]).expect("a placed entity");
        let (key, to) = (p.key, [p.pos[0] + 5.0, p.pos[1], p.pos[2]]);
        let job = Job::Edit { layer: "vz_state_pmccon004".into(), key, put: Put::World { pos: to, quat: p.quat }, with: Vec::new() };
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

    /// The ground under the telephone pole `0x00102868` (placed at y −33.754 on the Maracaibo street) is
    /// within 10 cm of where retail stands it; the low-res map under it is printed beside, for the record.
    #[test]
    fn the_ground_under_a_retail_pole_is_where_it_stands() {
        let vz = PathBuf::from(crate::app::retail_vz_wad());
        let (x, y, z) = (2425.373_f32, -33.753906_f32, 1063.0313_f32);
        let ground = ground_at(std::slice::from_ref(&vz), x, z, y + 2.0).unwrap_or_else(|e| panic!("{e}"));
        let mut w = mercs2_engine::wad::open(&vz.to_string_lossy()).unwrap();
        let (low, ls) = mercs2_engine::worldutil::find_terrain_blocks(&mut w).unwrap();
        let tm = mercs2_formats::terrain::load_terrain(&low, &ls).unwrap();
        let coarse = mercs2_engine::worldutil::HeightMap::build(&tm).height_at_near(x, z, y);
        eprintln!("pole y {y}, hi-res ground {ground}, low-res map {coarse}");
        assert!((ground - y).abs() < 0.1, "hi-res ground {ground} vs the pole's {y}");
        let tiles = mercs2_formats::placement::load_terrain_tiles(&ls).unwrap();
        let turned = tiles.iter().filter(|t| t.quat != [0.0, 0.0, 0.0, 1.0]).count();
        eprintln!("{} terrain tiles, {turned} turned", tiles.len());
        assert!(ground_at(std::slice::from_ref(&vz), 9000.0, 0.0, 0.0).unwrap_err().contains("no terrain cell"));
    }

    /// An item editing two layers of `layers_static` claims that one block, with both layers and the
    /// block's layer count and size.
    #[test]
    fn edits_of_two_layers_of_one_block_claim_it_once() {
        let vz = PathBuf::from(crate::app::retail_vz_wad());
        let root = std::env::temp_dir().join(format!("leveldraft-retail-claims-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let ws = depot::scan(&root, None).unwrap();
        let dir = depot::create_item(&ws, "", "two", Vec::new()).unwrap();
        for layer in ["vz_angel_falls_base", "vz_chi_job005_b"] {
            let base = depotworld::read_base(std::slice::from_ref(&vz), Which::Edit, layer).unwrap();
            let p = base.places.iter().find(|p| p.pos != [0.0; 3]).unwrap();
            write(&read_item(&root, &dir), layer, &base, p.key, Put::World { pos: [p.pos[0] + 1.0, p.pos[1], p.pos[2]], quat: p.quat }).unwrap();
        }
        let c = claims(std::slice::from_ref(&vz), &read_item(&root, &dir)).unwrap();
        assert_eq!(c.len(), 1, "{c:?}");
        assert!(c[0].block.to_ascii_lowercase().contains("layers_static"), "{}", c[0].block);
        assert_eq!(c[0].writes, ["vz_angel_falls_base", "vz_chi_job005_b"]);
        eprintln!("{}: {} layers, {} bytes", c[0].block, c[0].layers, c[0].bytes);
        assert!(c[0].layers > 100 && c[0].bytes > 1_000_000, "{c:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A move of ChiJob006_C's pristine building with its destroyed partner ticked: the draft holds both
    /// edits, each in its own layer's file, the partner moved as far; one undo takes both back.
    #[test]
    fn a_move_takes_its_swap_partner_along_in_one_change() {
        use crate::levelcompare::{join, read_layers, WITHIN};
        use mercs2_formats::hash::pandemic_hash_m2;
        let vz = crate::app::retail_vz_wad();
        let (pa, pb) = ("vz_state_chijob006_c_pristine", "vz_state_chijob006_c_destroyed");
        let (a, b) = read_layers(&vz, None, (pandemic_hash_m2(pa), pa.into()), (pandemic_hash_m2(pb), pb.into())).unwrap_or_else(|e| panic!("{e}"));
        let j = join(&a, &b, WITHIN);
        let &(ia, ib, _) = j.pairs.first().expect("the pristine building has a destroyed partner");
        let (one, two) = (&a[ia], &b[ib]);
        let root = std::env::temp_dir().join(format!("leveldraft-retail-pair-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let ws = depot::scan(&root, None).unwrap();
        let dir = depot::create_item(&ws, "", "pair", Vec::new()).unwrap();
        let q = [0.0, 0.0, 0.0, 1.0];
        let to = [one.pos[0] + 4.0, one.pos[1], one.pos[2]];
        let with = vec![(pb.to_string(), two.key, Put::World { pos: [two.pos[0] + 4.0, two.pos[1], two.pos[2]], quat: q })];
        let job = Job::Edit { layer: pa.into(), key: one.key, put: Put::World { pos: to, quat: q }, with };
        let done = spawn(vec![PathBuf::from(&vz)], root.clone(), dir.clone(), job).recv_timeout(Duration::from_secs(180)).unwrap().unwrap();
        let c = changes(&read_item(&root, &dir)).unwrap();
        let mut got: Vec<(&str, f32)> = c.iter().map(|c| (c.layer.as_str(), c.edit.pos.unwrap()[0])).collect();
        got.sort_by(|x, y| x.0.cmp(y.0));
        assert_eq!(got, [(pb, two.pos[0] + 4.0), (pa, one.pos[0] + 4.0)]);
        let mut d = Draft::default();
        d.open(dir.clone());
        d.wrote(done.snapshot.expect("a write"));
        d.undo().unwrap();
        assert!(changes(&read_item(&root, &dir)).unwrap().is_empty(), "one undo takes both back");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// An add through the worker: the item's first key, qm's build of the layer holding the edit and
    /// the add together, and a new layer built as its own entry.
    #[test]
    fn an_add_takes_the_items_first_key_and_builds_with_its_edits() {
        let vz = PathBuf::from(crate::app::retail_vz_wad());
        let root = std::env::temp_dir().join(format!("leveldraft-retail-add-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let ws = depot::scan(&root, None).unwrap();
        let dir = depot::create_item(&ws, "", "props", Vec::new()).unwrap();
        let n = depot::read_item(&dir).unwrap().number.expect("a new item has a number");
        let layer = "vz_state_pmccon004";
        let base = depotworld::read_base(std::slice::from_ref(&vz), Which::Edit, layer).unwrap();
        let p = base.places.iter().find(|p| p.pos != [0.0; 3]).expect("a placed entity").clone();
        let run = |job: Job| spawn(vec![vz.clone()], root.clone(), dir.clone(), job).recv_timeout(Duration::from_secs(180)).unwrap().unwrap();
        run(Job::Edit { layer: layer.into(), key: p.key, put: Put::World { pos: [p.pos[0] + 5.0, p.pos[1], p.pos[2]], quat: p.quat }, with: Vec::new() });
        let at = [p.pos[0], p.pos[1], p.pos[2] + 4.0];
        let done = run(Job::Add { layer: layer.into(), template: None, model: "global_barrela".into(), pos: at, yaw: 90.0 });
        let first = *depot::key_range(n).start();
        let c = done.container.unwrap().expect("the layer as built");
        let places = mercs2_formats::placement::load_placements(&c).unwrap();
        assert_eq!(places.iter().find(|q| q.key == first).map(|q| q.pos), Some(at), "the add, keyed from item {n}");
        assert_eq!(places.iter().find(|q| q.key == p.key).map(|q| q.pos[0]), Some(p.pos[0] + 5.0), "the edit beside it");

        let done = run(Job::Add { layer: "vz_state_props_new".into(), template: Some(layer.into()), model: "global_barrela".into(), pos: at, yaw: 0.0 });
        let c = done.container.unwrap().expect("the new layer as built");
        let keys: Vec<u32> = mercs2_formats::placement::load_placements(&c).unwrap().iter().map(|q| q.key).collect();
        assert_eq!(keys, [first + 1]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The check chain past lint on a World edit item that adds a barrel: qm build writes an overlay into
    /// the item's `_build/`, aset_refcheck finds every LOD ref in it resolving, and qm preflight's plan
    /// has no error.
    #[test]
    fn the_check_chain_passes_a_world_edit_item() {
        let vz = PathBuf::from(crate::app::retail_vz_wad());
        let root = std::env::temp_dir().join(format!("leveldraft-retail-chain-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let ws = depot::scan(&root, None).unwrap();
        let dir = depot::create_item(&ws, "", "barrel", Vec::new()).unwrap();
        let layer = "vz_state_pmccon004";
        let base = depotworld::read_base(std::slice::from_ref(&vz), Which::Edit, layer).unwrap();
        let p = base.places.iter().find(|p| p.pos != [0.0; 3]).expect("a placed entity").clone();
        let job = Job::Add { layer: layer.into(), template: None, model: "global_barrela".into(), pos: [p.pos[0], p.pos[1], p.pos[2] + 4.0], yaw: 0.0 };
        spawn(vec![vz.clone()], root.clone(), dir.clone(), job).recv_timeout(Duration::from_secs(180)).unwrap().unwrap();
        let modified = read_item(&root, &dir).modified;
        let steps = depot::run_chain(&read_item(&root, &dir), &[vz.to_string_lossy().to_string()], None, crate::quartermaster::corpus_root().as_deref());
        assert_eq!(read_item(&root, &dir).modified, modified, "the build's _build/ is not the item: its run stays current");
        for s in &steps {
            eprintln!("{}: {:?}", s.name, s.said);
        }
        assert_eq!(steps.iter().map(|s| s.name).collect::<Vec<_>>(), ["qm build", "aset_refcheck", "qm preflight"]);
        assert!(steps.iter().all(|s| s.said.is_ok()), "{steps:#?}");
        let built: Vec<_> = std::fs::read_dir(dir.join("_build")).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
        assert!(built.iter().any(|n| n.to_string_lossy().ends_with(".wad")), "{built:?}");

        // A block path names no layer (manifest_format.md): the build refuses, and the chain stops there.
        let bad = depot::create_item(&depot::scan(&root, None).unwrap(), "", "block", Vec::new()).unwrap();
        std::fs::create_dir_all(bad.join("src")).unwrap();
        std::fs::write(bad.join("src/e.yaml"), "- key: \"0x0F002001\"\n  model: global_barrela\n  pos: [0.0, 0.0, 0.0]\n").unwrap();
        let mut f = read_item(&root, &bad).file.unwrap();
        f.contributions.push(Contribution::AddPlacement { layer: "layers_static".into(), entity: PathBuf::from("src/e.yaml") });
        depot::rewrite_item(&read_item(&root, &bad), &f).unwrap();
        let steps = depot::run_chain(&read_item(&root, &bad), &[vz.to_string_lossy().to_string()], None, None);
        eprintln!("{steps:#?}");
        assert_eq!(steps.len(), 1, "{steps:#?}");
        assert!(steps[0].name == "qm build" && steps[0].said.is_err(), "{steps:#?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A new layer switched with PmcCon003: qm builds the item, its append spliced onto the shipped
    /// `wifmissionflow`, and the overlay and plan pass.
    #[test]
    fn a_layer_switched_with_a_job_builds() {
        let vz = PathBuf::from(crate::app::retail_vz_wad());
        let root = std::env::temp_dir().join(format!("leveldraft-retail-switch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let ws = depot::scan(&root, None).unwrap();
        let dir = depot::create_item(&ws, "", "switched", Vec::new()).unwrap();
        let base = depotworld::read_base(std::slice::from_ref(&vz), Which::Edit, "vz_state_pmccon004").unwrap();
        let p = base.places.iter().find(|p| p.pos != [0.0; 3]).expect("a placed entity").clone();
        let job = Job::Add { layer: "vz_state_qm_switch_test".into(), template: Some("vz_state_pmccon004".into()), model: "global_barrela".into(), pos: p.pos, yaw: 0.0 };
        spawn(vec![vz.clone()], root.clone(), dir.clone(), job).recv_timeout(Duration::from_secs(180)).unwrap().unwrap();
        switch_with_job(&read_item(&root, &dir), "vz_state_qm_switch_test", "PmcCon003").unwrap();
        assert_eq!(read_item(&root, &dir).kinds(), ["add_layer", "patch_lua"]);
        let corpus = crate::quartermaster::corpus_root();
        assert!(corpus.is_some(), "the reference bundle's Lua corpus (MERCS2_WORKSHOP_DATA)");
        let steps = depot::run_chain(&read_item(&root, &dir), &[vz.to_string_lossy().to_string()], None, corpus.as_deref());
        for s in &steps {
            eprintln!("{}: {:?}", s.name, s.said);
        }
        assert!(steps.len() == 3 && steps.iter().all(|s| s.said.is_ok()), "{steps:#?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Put it in a new layer through the worker: the additions to a shipped layer, built by qm as a new
    /// layer of their own, with the same key; the shipped layer no longer has it.
    #[test]
    fn additions_put_in_a_new_layer_build_as_that_layer() {
        let vz = PathBuf::from(crate::app::retail_vz_wad());
        let root = std::env::temp_dir().join(format!("leveldraft-retail-newlayer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let ws = depot::scan(&root, None).unwrap();
        let dir = depot::create_item(&ws, "", "props", Vec::new()).unwrap();
        let layer = "vz_state_pmccon004";
        let base = depotworld::read_base(std::slice::from_ref(&vz), Which::Edit, layer).unwrap();
        let p = base.places.iter().find(|p| p.pos != [0.0; 3]).expect("a placed entity").clone();
        let run = |job: Job| spawn(vec![vz.clone()], root.clone(), dir.clone(), job).recv_timeout(Duration::from_secs(180)).unwrap().unwrap();
        let at = [p.pos[0], p.pos[1], p.pos[2] + 4.0];
        run(Job::Add { layer: layer.into(), template: None, model: "global_barrela".into(), pos: at, yaw: 0.0 });
        let key = depotworld::item_keys(&read_item(&root, &dir)).unwrap().into_iter().next().expect("the add's key");
        let done = run(Job::NewLayerFrom { from: layer.into(), name: "vz_state_props_new".into(), template: layer.into() });
        assert_eq!((done.layer.as_str(), done.new_layer.as_deref()), ("vz_state_props_new", Some(layer)));
        let c = done.container.unwrap().expect("the new layer as built");
        let places = mercs2_formats::placement::load_placements(&c).unwrap();
        assert_eq!(places.iter().map(|q| (q.key, q.pos)).collect::<Vec<_>>(), [(key, at)]);
        // The new layer joins the shipped layer's block, so the block is built with the shipped layer as
        // it ships.
        let shipped = built(std::slice::from_ref(&vz), &read_item(&root, &dir), layer).unwrap().expect("the shipped layer in the block");
        let shipped = mercs2_formats::placement::load_placements(&shipped).unwrap();
        assert!(!shipped.iter().any(|q| q.key == key), "{layer} no longer has 0x{key:08X}");
        assert_eq!(shipped.len(), base.places.len());
        // A later add to the shipped layer: its own record only, and no key placed twice (M0198, which
        // `built` refuses).
        let done = run(Job::Add { layer: layer.into(), template: None, model: "global_barrela".into(), pos: at, yaw: 0.0 });
        let c = done.container.unwrap_or_else(|e| panic!("{e}")).expect("the shipped layer as built");
        let shipped = mercs2_formats::placement::load_placements(&c).unwrap();
        assert_eq!(shipped.len(), base.places.len() + 1);
        assert!(!shipped.iter().any(|q| q.key == key), "the moved record stays in the new layer");
        let _ = std::fs::remove_dir_all(&root);
    }
}
