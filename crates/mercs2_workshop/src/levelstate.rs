//! World states (`docs/modernization/workshop_pages/level_editor.md`, World-state model): a named set of a
//! level's layers. New game is the master script's; a save's is its `tLayerData` with the layers that stay
//! (`MasterLayers::with_dynamic`); a saved state is the modder's own, a file in the Depot workspace, never a
//! contribution.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use mercs2_engine::layers::{LayerRow, MasterLayers};
use mercs2_formats::hash::pandemic_hash_m2;
use serde::{Deserialize, Serialize};

/// Where a state comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    NewGame,
    /// A `.profile`.
    Save(PathBuf),
    /// A saved state's file.
    Saved(PathBuf),
    /// A scrub: a step of an arc or a story switch, applied to the state it was taken from.
    Scrub,
}

/// A world state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorldState {
    pub name: String,
    pub kind: Kind,
    /// The layers on, by hash.
    pub on: BTreeSet<u32>,
}

pub const NEW_GAME: &str = "New game";

impl WorldState {
    pub fn new_game(master: &MasterLayers, level: &str, rows: &[LayerRow]) -> WorldState {
        WorldState { name: NEW_GAME.into(), kind: Kind::NewGame, on: master.new_game(level, rows) }
    }

    /// The state a `.profile` saves for `level`: none when no layer it names is one of `rows`, as a save of
    /// another level's.
    pub fn of_save(path: &Path, master: &MasterLayers, level: &str, rows: &[LayerRow]) -> Result<Option<WorldState>, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let layers = mercs2_formats::save::parse(&bytes).and_then(|p| p.save_state()).map_err(|e| format!("{}: {e}", path.display()))?.layers;
        let hashes: BTreeSet<u32> = rows.iter().map(|r| r.hash).collect();
        if !layers.iter().any(|l| hashes.contains(&pandemic_hash_m2(l))) {
            return Ok(None);
        }
        let name = path.file_stem().map_or_else(|| path.display().to_string(), |s| s.to_string_lossy().into_owned());
        Ok(Some(WorldState { name, kind: Kind::Save(path.to_path_buf()), on: master.with_dynamic(level, rows, &layers) }))
    }

    /// Entities of the layers on.
    pub fn entities(&self, rows: &[LayerRow]) -> usize {
        rows.iter().filter(|r| self.on.contains(&r.hash)).map(|r| r.entities).sum()
    }
}

/// A saved state's file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedFile {
    pub level: String,
    /// The layers on, by name; a layer with no known name by its hash, `0x…`.
    pub on: Vec<String>,
}

/// The folder a workspace keeps its saved states in.
pub fn saved_dir(workspace: &Path) -> PathBuf {
    workspace.join("states")
}

/// Read the saved state at `path` for `level`: none when it is another level's. A layer it names that the
/// level does not have is an error naming it.
pub fn read_saved(path: &Path, level: &str, rows: &[LayerRow]) -> Result<Option<WorldState>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let f: SavedFile = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    if !f.level.eq_ignore_ascii_case(level) {
        return Ok(None);
    }
    let hashes: BTreeSet<u32> = rows.iter().map(|r| r.hash).collect();
    let mut on = BTreeSet::new();
    for n in &f.on {
        let h = n
            .strip_prefix("0x")
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .unwrap_or_else(|| pandemic_hash_m2(n));
        if !hashes.contains(&h) {
            return Err(format!("{}: {level} has no layer {n}", path.display()));
        }
        on.insert(h);
    }
    let name = path.file_stem().map_or_else(|| path.display().to_string(), |s| s.to_string_lossy().into_owned());
    Ok(Some(WorldState { name, kind: Kind::Saved(path.to_path_buf()), on }))
}

/// Write `on` as saved state `name` of `level` into `dir`, refusing a name already taken. The layers go by
/// name, from `rows`.
pub fn write_saved(dir: &Path, name: &str, level: &str, on: &BTreeSet<u32>, rows: &[LayerRow]) -> Result<PathBuf, String> {
    let name = name.trim();
    if name.is_empty() || name.contains(['/', '\\', ':']) || name.starts_with('.') {
        return Err(format!("{name:?} cannot name a file"));
    }
    let path = dir.join(format!("{name}.json"));
    if path.exists() {
        return Err(format!("{} already exists", path.display()));
    }
    let on: Vec<String> = rows
        .iter()
        .filter(|r| on.contains(&r.hash))
        .map(|r| r.name.clone().unwrap_or_else(|| format!("0x{:08X}", r.hash)))
        .collect();
    let text = serde_json::to_string_pretty(&SavedFile { level: level.to_string(), on }).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// Every state of `level`: New game, each save of `saves` that is the level's, each saved state of `saved`.
/// What does not read is listed with why.
pub fn list(
    master: &MasterLayers,
    level: &str,
    rows: &[LayerRow],
    saves: Option<&Path>,
    saved: Option<&Path>,
) -> (Vec<WorldState>, Vec<(String, String)>) {
    let mut states = vec![WorldState::new_game(master, level, rows)];
    let mut failed = Vec::new();
    let files = |dir: Option<&Path>, ext: &str, failed: &mut Vec<(String, String)>| -> Vec<PathBuf> {
        let Some(dir) = dir.filter(|d| d.is_dir()) else { return Vec::new() };
        match std::fs::read_dir(dir) {
            Ok(entries) => {
                let mut v: Vec<PathBuf> = entries
                    .filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|p| p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case(ext)))
                    .collect();
                v.sort();
                v
            }
            Err(e) => {
                failed.push((dir.display().to_string(), e.to_string()));
                Vec::new()
            }
        }
    };
    for p in files(saves, "profile", &mut failed) {
        match WorldState::of_save(&p, master, level, rows) {
            Ok(Some(s)) => states.push(s),
            Ok(None) => {}
            Err(e) => failed.push((p.display().to_string(), e)),
        }
    }
    for p in files(saved, "json", &mut failed) {
        match read_saved(&p, level, rows) {
            Ok(Some(s)) => states.push(s),
            Ok(None) => {}
            Err(e) => failed.push((p.display().to_string(), e)),
        }
    }
    (states, failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mercs2_engine::layers::LayerHome;

    fn row(name: &str, entities: usize) -> LayerRow {
        LayerRow {
            hash: pandemic_hash_m2(name),
            name: Some(name.into()),
            home: LayerHome { archive: "a".into(), block: 1, path: String::new() },
            entities,
            templated: 0,
            models: 0,
            link_children: 0,
            bounds: None,
            names: Vec::new(),
            classes: Vec::new(),
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("levelstate-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn a_saved_state_reads_back_as_written_and_a_taken_name_is_refused() {
        let rows = vec![row("lvl_base", 2), row("lvl_a", 3), row("lvl_b", 5)];
        let dir = scratch("round");
        let on = BTreeSet::from([rows[0].hash, rows[2].hash]);
        let path = write_saved(&dir, "after the raid", "lvl", &on, &rows).unwrap();
        let back = read_saved(&path, "LVL", &rows).unwrap().unwrap();
        assert_eq!((back.name.as_str(), &back.on, back.entities(&rows)), ("after the raid", &on, 7));
        assert!(write_saved(&dir, "after the raid", "lvl", &on, &rows).unwrap_err().contains("exists"));
        assert!(write_saved(&dir, "a/b", "lvl", &on, &rows).is_err());
        assert_eq!(read_saved(&path, "other", &rows).unwrap(), None, "another level's state is not listed");
        let gone = vec![row("lvl_base", 2)];
        assert!(read_saved(&path, "lvl", &gone).unwrap_err().contains("lvl_b"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Game-gated: the retail level's states, from the vendored saves.
#[cfg(all(test, feature = "retail"))]
mod retail {
    use super::*;

    #[test]
    fn every_fixture_save_is_a_state_of_vz() {
        let vz = crate::app::retail_vz_wad();
        let r = mercs2_engine::layers::LevelLayers::read(&vz, "vz", None, |_| None).unwrap();
        let (states, failed) = list(&r.master, "vz", &r.rows, Some(&mercs2_formats::game_paths::save_fixtures()), None);
        assert!(failed.is_empty(), "{failed:?}");
        let got: Vec<(&str, usize, usize)> = states.iter().map(|s| (s.name.as_str(), s.on.len(), s.entities(&r.rows))).collect();
        assert_eq!(
            got,
            [
                ("New game", 421, 75_263),
                ("Chris Jacobs_6A499ED6", 425, 75_489),
                ("Mattias Nilsson_63430745", 474, 77_028),
                ("Mattias Nilsson_6A0E523C", 413, 76_040),
                ("_______ ________48EFABFB", 413, 76_040),
                ("auto_634304EA", 470, 76_847),
                ("auto_6A0BE454", 430, 76_309),
                ("auto_6A447BF8", 428, 76_204),
                ("auto_6A499D08", 425, 75_489),
            ]
        );
    }
}
