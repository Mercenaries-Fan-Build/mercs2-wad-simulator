//! The Depot: the modder's own items, Draft or Ready, kept in one workspace folder
//! (`docs/modernization/workshop_pages/depot.md`).
//!
//! An item is a folder holding `item.yaml`; its files live under its own `src/`. The contributions in
//! `item.yaml` are the manifest's own form ([`Contribution`]), so an item is checked by the same
//! `qm lint` a Shipment is, with the item folder as the root its `src/` paths resolve against.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use mercs2_quartermaster::lint::{Diagnostic, Severity};
use mercs2_quartermaster::manifest::{Contribution, Load, Manifest, Shipment, Target, FORMAT_VERSION};
use mercs2_quartermaster::names::NameTable;
use serde::{Deserialize, Serialize};

/// The file that makes a folder an item.
pub const ITEM_FILE: &str = "item.yaml";

/// Draft until the modder marks it Ready (D3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Draft,
    Ready,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            State::Draft => "Draft",
            State::Ready => "Ready",
        }
    }
}

/// `item.yaml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemFile {
    pub state: State,
    /// The item's number, 1 to [`MAX_ITEM_NUMBER`], from the workspace's counter ([`next_number`]).
    /// Its new entities take keys from [`key_range`]. It never changes; an item made before numbers
    /// existed gets one when it first needs a key ([`number_item`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u16>,
    #[serde(default)]
    pub contributions: Vec<Contribution>,
    /// Each Shipment the item was copied into ([`record_copy`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copies: Vec<CopyRecord>,
}

/// A copy of the item into a Shipment: the Shipment's folder, when (UTC, RFC 3339), the item's
/// [`content_hash`] then, and the contributions as written into the Shipment's manifest. The copy is
/// current while the item's hash is still that one, and counts while the manifest still holds them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopyRecord {
    pub shipment: PathBuf,
    pub at: String,
    pub sha256: String,
    pub contributions: Vec<Contribution>,
}

/// One step of an item's check chain ([`run_chain`]) and what it said.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub name: &'static str,
    pub said: Result<String, String>,
}

/// The item's check chain past `qm lint`: `qm build` of the item alone into `<item>/_build/`, against
/// the game stack `wads`; `aset_refcheck` of the overlay WAD it builds; `qm preflight` of the item
/// alone. The chain stops at the step that fails, which is the last one listed.
pub fn run_chain(item: &Item, wads: &[String], names: Option<&NameTable>, corpus: Option<&Path>) -> Vec<Step> {
    use mercs2_quartermaster::build::{self, BuildError};
    use mercs2_quartermaster::compat::{self, PlanInput};
    use mercs2_quartermaster::plan::{FindingSeverity, Producer};
    let mut steps = Vec::new();
    let f = match &item.file {
        Ok(f) => f,
        Err(e) => {
            steps.push(Step { name: "qm build", said: Err(e.clone()) });
            return steps;
        }
    };
    let shipment = mercs2_quartermaster::discover::LoadedShipment {
        root: item.dir.clone(),
        manifest_path: item.dir.join(ITEM_FILE),
        format: mercs2_quartermaster::Format::Yaml,
        manifest: item_manifest(f),
    };
    let built = crate::quartermaster::build_stack_paths(wads, &shipment.manifest)
        .and_then(|paths| mercs2_quartermaster::game::GameStack::open(&paths).map_err(|e| format!("{e:?}")))
        .and_then(|mut game| match build::build(&shipment, Some(&mut game), names, Some(&item.dir.join(BUILD_DIR)), corpus, None) {
            Ok(r) => Ok(r.wad),
            Err(BuildError::Blocked(ds)) => {
                Err(ds.iter().filter(|d| d.severity >= Severity::Error).map(|d| format!("{}: {}", d.rule.code, d.message)).collect::<Vec<_>>().join("; "))
            }
            Err(e) => Err(e.to_string()),
        });
    let wad = match built {
        Ok(Some(wad)) => {
            let said = std::fs::read(&wad)
                .map(|b| format!("{} ({} bytes, sha256 {})", wad.display(), b.len(), crate::publish::sha256_hex(&b)))
                .map_err(|e| format!("{}: {e}", wad.display()));
            let ok = said.is_ok();
            steps.push(Step { name: "qm build", said });
            if !ok {
                return steps;
            }
            Some(wad)
        }
        Ok(None) => {
            steps.push(Step { name: "qm build", said: Ok("no overlay WAD: the item builds none".into()) });
            None
        }
        Err(e) => {
            steps.push(Step { name: "qm build", said: Err(e) });
            return steps;
        }
    };
    if let Some(wad) = &wad {
        let said = mercs2_formats::aset_refcheck::check(wad).and_then(|r| {
            if r.ok() {
                Ok(format!("{} rows / {} blocks: every LOD ref resolves, {} rungs hold their asset once", r.rows, r.blocks, r.rungs))
            } else {
                Err(format!("{} dangling LOD ref(s), {} rung(s) not holding their asset once", r.dangling.len(), r.unheld.len()))
            }
        });
        let ok = said.is_ok();
        steps.push(Step { name: "aset_refcheck", said });
        if !ok {
            return steps;
        }
    }
    let said = wads
        .first()
        .ok_or_else(|| "preflight needs the game's vz.wad: none is configured".to_string())
        .and_then(|vz| compat::game_root_of(Path::new(vz)))
        .and_then(|root| compat::plan(&[PlanInput { id: "item", shipment: &shipment }], Producer::Preflight, &root).map_err(|e| e.to_string()))
        .and_then(|plan| {
            let errors: Vec<String> = plan
                .findings
                .iter()
                .filter(|f| matches!(f.severity, FindingSeverity::Error | FindingSeverity::Hang))
                .map(|f| format!("{}: {}", f.code, f.message))
                .collect();
            if plan.ok && errors.is_empty() {
                Ok(format!("load plan with {} finding(s), none an error", plan.findings.len()))
            } else {
                Err(errors.join("; "))
            }
        });
    steps.push(Step { name: "qm preflight", said });
    steps
}

/// Copy `item` into the Shipment the Shipment page has open (`p`), replacing its earlier copy there,
/// and record it in `item.yaml` with the time `at`. Returns the Shipment's folder and how many files
/// went into its `src/`.
pub fn copy_to_open(p: &mut crate::quartermaster::Panel, names: Option<&NameTable>, item: &Item, at: String) -> Result<(PathBuf, usize), String> {
    let f = item.file.as_ref().map_err(|e| e.clone())?;
    let root = p.root().ok_or("open a Shipment on the Shipment page first")?.to_path_buf();
    let previous = f.copies.iter().find(|c| c.shipment == root).map(|c| c.contributions.clone()).unwrap_or_default();
    let (files, written) = p.copy_in(names, &item.dir, &f.contributions, &previous)?;
    record_copy(item, &root, at, written)?;
    Ok((root, files.len()))
}

/// The item's content: its contributions as YAML, then each file they name, by path and bytes, in
/// order. A file that does not read is an error.
pub fn content_hash(item: &Item) -> Result<String, String> {
    let f = item.file.as_ref().map_err(|e| e.clone())?;
    let mut data = serde_norway::to_string(&f.contributions).map_err(|e| e.to_string())?.into_bytes();
    for c in &f.contributions {
        for (_, rel) in c.sources() {
            let path = item.dir.join(rel);
            data.push(0);
            data.extend(rel.to_string_lossy().as_bytes());
            data.push(0);
            data.extend(std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?);
        }
    }
    Ok(crate::publish::sha256_hex(&data))
}

/// Record in `item.yaml` that the item was copied into `shipment` at `at`, writing `contributions`,
/// with its [`content_hash`]. A Shipment copied into before keeps one row, the newest.
fn record_copy(item: &Item, shipment: &Path, at: String, contributions: Vec<Contribution>) -> Result<(), String> {
    let mut f = item.file.clone()?;
    let sha256 = content_hash(item)?;
    f.copies.retain(|c| c.shipment != shipment);
    f.copies.push(CopyRecord { shipment: shipment.to_path_buf(), at, sha256, contributions });
    rewrite_item(item, &f)
}

/// The highest item number: an item's keys are `0x0F000000 + (number << 12) + 1..=0xFFF`, and the
/// last item's run ends at `0x0FFFFFFF`, below retail's `0x10001B62` run.
pub const MAX_ITEM_NUMBER: u16 = 0xFFF;

/// The workspace's counter file: the next item number, which only goes up, so a number an item once
/// held is never given again (its keys may already ship in a Shipment).
pub const COUNTER_FILE: &str = ".depot.yaml";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Counter {
    next_number: u16,
}

/// The keys item `number`'s new entities take: `0x0F000000 + (number << 12)` plus 1 to `0xFFF`.
pub fn key_range(number: u16) -> std::ops::RangeInclusive<u32> {
    let base = 0x0F00_0000 + ((number as u32) << 12);
    base + 1..=base + 0xFFF
}

/// Take the next item number of the workspace at `root`: one past the counter file's and every item's
/// number, written back to the counter. An error past [`MAX_ITEM_NUMBER`].
pub fn next_number(ws: &Workspace) -> Result<u16, String> {
    let path = ws.root.join(COUNTER_FILE);
    let counted = match std::fs::read_to_string(&path) {
        Ok(text) => serde_norway::from_str::<Counter>(&text).map_err(|e| format!("{}: {e}", path.display()))?.next_number,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 1,
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let held = ws.items.iter().filter_map(|i| i.file.as_ref().ok().and_then(|f| f.number)).max().map_or(1, |n| n + 1);
    let n = counted.max(held);
    if n > MAX_ITEM_NUMBER {
        return Err(format!("the workspace has given out every item number up to {MAX_ITEM_NUMBER}"));
    }
    let text = serde_norway::to_string(&Counter { next_number: n + 1 }).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(n)
}

/// `item`'s number, giving it the workspace's next one ([`next_number`]) and writing it when it has
/// none.
pub fn number_item(ws: &Workspace, item: &Item) -> Result<u16, String> {
    let mut f = item.file.clone()?;
    if let Some(n) = f.number {
        return Ok(n);
    }
    let n = next_number(ws)?;
    f.number = Some(n);
    rewrite_item(item, &f)?;
    Ok(n)
}

/// One item found in the workspace.
#[derive(Debug, Clone)]
pub struct Item {
    /// The folder name: the item's name.
    pub name: String,
    /// The item folder.
    pub dir: PathBuf,
    /// The top-level workspace folder it sits in; empty for an item at the workspace root.
    pub folder: String,
    /// The parsed `item.yaml`, or why it did not parse.
    pub file: Result<ItemFile, String>,
    /// The `item.yaml` text [`Self::file`] was read from; `None` when it could not be read. A
    /// rewrite is refused once the file on disk is no longer this text ([`rewrite_item`]).
    pub text: Option<String>,
    /// The newest modification time of anything in the item folder.
    pub modified: Option<SystemTime>,
    pub checks: Checks,
    /// Each Shipment the item was copied into, and whether that copy is current: the item's
    /// [`content_hash`] is still the one recorded. Why the hash could not be read, when it could not.
    pub copied: Result<Vec<(PathBuf, bool)>, String>,
}

impl Item {
    pub fn state(&self) -> Option<State> {
        self.file.as_ref().ok().map(|f| f.state)
    }

    /// The kinds this item writes, in order.
    pub fn kinds(&self) -> Vec<&'static str> {
        match &self.file {
            Ok(f) => f.contributions.iter().map(|c| c.kind()).collect(),
            Err(_) => Vec::new(),
        }
    }
}

/// The result of checking one item.
#[derive(Debug, Clone, Default)]
pub struct Checks {
    /// `qm lint` over the item's contributions, rooted at the item folder.
    pub lint: Vec<Diagnostic>,
    /// One row per Lua file a `patch_lua`, `replace_lua` or `add_script` names: the path and the
    /// compile result. A file that does not exist is not compiled; lint reports it (M0110).
    pub lua: Vec<(PathBuf, Result<(), String>)>,
}

impl Checks {
    /// Lint errors and failed compiles. A Hang is an error too.
    pub fn errors(&self) -> usize {
        self.lint.iter().filter(|d| d.severity >= Severity::Error).count()
            + self.lua.iter().filter(|(_, r)| r.is_err()).count()
    }

    pub fn warnings(&self) -> usize {
        self.lint.iter().filter(|d| d.severity == Severity::Warning).count()
    }

    /// The finding a row names: the worst lint finding, else the first failed compile.
    pub fn worst(&self) -> Option<(String, String)> {
        let lint = self.lint.iter().max_by_key(|d| d.severity);
        match lint {
            Some(d) if d.severity >= Severity::Warning => {
                Some((d.rule.code.to_string(), d.rule.title.to_string()))
            }
            _ => self.lua.iter().find_map(|(_, r)| r.as_ref().err().map(|e| ("Lua compile".to_string(), e.clone()))),
        }
    }
}

/// Every item in a workspace, and what is wrong with the workspace as a whole.
#[derive(Debug, Clone, Default)]
pub struct Workspace {
    pub root: PathBuf,
    pub items: Vec<Item>,
    /// The top-level folders, with how many items each holds, by name.
    pub folders: Vec<(String, usize)>,
    /// Item names held by more than one folder, with every folder holding it. Each is an error: the
    /// items' `src/` files would collide in a Shipment that takes both.
    pub duplicates: Vec<(String, Vec<PathBuf>)>,
    /// Item numbers held by more than one item, with each item holding it. Each is an error: their new
    /// entities would take the same keys.
    pub number_clashes: Vec<(u16, Vec<PathBuf>)>,
    /// Folders below the root that are not items: each Shipment, and each other folder holding files
    /// of its own. A Shipment can be imported, a folder of files made an item.
    pub plain: Vec<PlainFolder>,
}

/// A folder of the workspace that is not an item, in no item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlainFolder {
    pub dir: PathBuf,
    /// The top-level workspace folder it sits in, as [`Item::folder`].
    pub folder: String,
    /// A Shipment: it holds a manifest. Its own folders are part of it and are not searched.
    pub shipment: bool,
    /// Its own files, by name (not its sub-folders'); empty for a Shipment.
    pub files: Vec<String>,
}

impl Workspace {
    pub fn count(&self, state: State) -> usize {
        self.items.iter().filter(|i| i.state() == Some(state)).count()
    }

    /// Items with a check error, an unparsable `item.yaml`, or a name another item also has.
    pub fn with_errors(&self) -> usize {
        self.items.iter().filter(|i| self.has_error(i)).count()
    }

    pub fn has_error(&self, item: &Item) -> bool {
        item.file.is_err() || item.checks.errors() > 0 || self.is_duplicate(&item.name) || self.number_clash(item).is_some()
    }

    /// The other items holding `item`'s number, when any do.
    pub fn number_clash(&self, item: &Item) -> Option<&[PathBuf]> {
        let n = item.file.as_ref().ok()?.number?;
        self.number_clashes.iter().find(|(m, _)| *m == n).map(|(_, dirs)| dirs.as_slice())
    }

    pub fn is_duplicate(&self, name: &str) -> bool {
        self.duplicates.iter().any(|(n, _)| n == name)
    }
}

/// Is `root` a usable workspace? It must be an existing, readable folder. Reports what it holds.
pub fn check_root(root: &Path) -> Result<String, String> {
    let ws = scan(root, None)?;
    Ok(format!(
        "{} items \u{b7} {} draft \u{b7} {} ready",
        ws.items.len(),
        ws.count(State::Draft),
        ws.count(State::Ready)
    ))
}

/// Read the whole workspace and check every item.
pub fn scan(root: &Path, names: Option<&NameTable>) -> Result<Workspace, String> {
    if !root.is_dir() {
        return Err(format!("{} is not a folder", root.display()));
    }
    let mut dirs = Vec::new();
    let mut plain = Vec::new();
    find_items(root, root, &mut dirs, &mut plain)?;
    let mut items: Vec<Item> = dirs.into_iter().map(|d| load_item(root, &d, names)).collect();
    items.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.dir.cmp(&b.dir)));

    let mut duplicates: Vec<(String, Vec<PathBuf>)> = Vec::new();
    for i in &items {
        let same: Vec<PathBuf> = items.iter().filter(|j| j.name == i.name).map(|j| j.dir.clone()).collect();
        if same.len() > 1 && !duplicates.iter().any(|(n, _)| *n == i.name) {
            duplicates.push((i.name.clone(), same));
        }
    }

    let mut number_clashes: Vec<(u16, Vec<PathBuf>)> = Vec::new();
    for i in &items {
        let Some(n) = i.file.as_ref().ok().and_then(|f| f.number) else { continue };
        let same: Vec<PathBuf> =
            items.iter().filter(|j| j.file.as_ref().ok().and_then(|f| f.number) == Some(n)).map(|j| j.dir.clone()).collect();
        if same.len() > 1 && !number_clashes.iter().any(|(m, _)| *m == n) {
            number_clashes.push((n, same));
        }
    }

    let mut folders: Vec<(String, usize)> = Vec::new();
    for entry in read_dir_sorted(root)? {
        if entry.is_dir() && !is_item_dir(&entry) && !is_hidden(&entry) {
            let name = file_name(&entry);
            let n = items.iter().filter(|i| i.folder == name).count();
            folders.push((name, n));
        }
    }
    Ok(Workspace { root: root.to_path_buf(), items, folders, duplicates, number_clashes, plain })
}

/// The top-level workspace folder `dir` sits in; empty when `dir` is the root's own child.
fn top_folder(root: &Path, dir: &Path) -> String {
    match dir.strip_prefix(root).ok().and_then(|r| r.components().next()) {
        Some(c) if dir.parent() != Some(root) => c.as_os_str().to_string_lossy().into_owned(),
        _ => String::new(),
    }
}

/// Read and check one item folder.
pub fn load_item(root: &Path, dir: &Path, names: Option<&NameTable>) -> Item {
    let name = file_name(dir);
    let folder = top_folder(root, dir);
    let path = dir.join(ITEM_FILE);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()));
    let file = text.as_ref().map_err(String::clone).and_then(|t| parse_item(&path, t));
    let checks = match &file {
        Ok(f) => check(dir, f, names),
        Err(_) => Checks::default(),
    };
    let mut item = Item { name, dir: dir.to_path_buf(), folder, file, text: text.ok(), modified: newest_mtime(dir), checks, copied: Ok(Vec::new()) };
    let copies = item.file.as_ref().map(|f| f.copies.clone()).unwrap_or_default();
    if !copies.is_empty() {
        item.copied = content_hash(&item).map(|now| copies.into_iter().map(|c| (c.shipment, c.sha256 == now)).collect());
    }
    item
}

fn parse_item(path: &Path, text: &str) -> Result<ItemFile, String> {
    serde_norway::from_str(text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Parse `<dir>/item.yaml`.
#[cfg(test)]
pub fn read_item(dir: &Path) -> Result<ItemFile, String> {
    let path = dir.join(ITEM_FILE);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse_item(&path, &text)
}

/// Refused unless `item`'s `item.yaml` on disk is still the text it was read from: a write from
/// what was read would lose what changed since.
pub fn unchanged(item: &Item) -> Result<(), String> {
    let path = item.dir.join(ITEM_FILE);
    let now = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if item.text.as_deref() == Some(now.as_str()) {
        Ok(())
    } else {
        Err(format!("{} changed on disk since it was read; it is left as it is", path.display()))
    }
}

/// Write `f` over `item`'s `item.yaml`, once [`unchanged`] holds, rewriting only what changed.
pub fn rewrite_item(item: &Item, f: &ItemFile) -> Result<(), String> {
    unchanged(item)?;
    let path = item.dir.join(ITEM_FILE);
    let prior = item.text.as_deref().ok_or_else(|| format!("{}: it was not read", path.display()))?;
    write_over(&path, prior, f)
}

/// Make the item at `dir` a Draft, rewriting only its `state:`.
pub fn make_draft(dir: &Path) -> Result<(), String> {
    let path = dir.join(ITEM_FILE);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut f = parse_item(&path, &text)?;
    f.state = State::Draft;
    write_over(&path, &text, &f)
}

/// Write `f` over `path`, which holds `prior`: only what changed is rewritten, so the rest of the
/// author's text, comments included, stays ([`mercs2_quartermaster::lossless`]).
fn write_over(path: &Path, prior: &str, f: &ItemFile) -> Result<(), String> {
    let text = mercs2_quartermaster::lossless::rewrite(prior, mercs2_quartermaster::Format::Yaml, f, |t| parse_item(path, t), item_text)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

fn item_text(item: &ItemFile) -> Result<String, String> {
    serde_norway::to_string(item).map_err(|e| e.to_string())
}

/// Write `<dir>/item.yaml`.
pub fn write_item(dir: &Path, item: &ItemFile) -> Result<(), String> {
    let path = dir.join(ITEM_FILE);
    std::fs::write(&path, item_text(item)?).map_err(|e| format!("{}: {e}", path.display()))
}

/// Set an item's state and write it ([`rewrite_item`]). Ready is refused while the item has a
/// check error.
pub fn set_state(item: &Item, state: State) -> Result<(), String> {
    let mut f = item.file.clone()?;
    if state == State::Ready && item.checks.errors() > 0 {
        return Err(format!(
            "{} has {} check error(s); fix them before marking it Ready",
            item.name,
            item.checks.errors()
        ));
    }
    f.state = state;
    rewrite_item(item, &f)
}

/// Make a new Draft item `<root>/<folder>/<name>` holding `contributions`, with an empty `src/`.
/// Refused when an item of that name exists anywhere in the workspace, or the folder exists.
pub fn create_item(
    ws: &Workspace,
    folder: &str,
    name: &str,
    contributions: Vec<Contribution>,
) -> Result<PathBuf, String> {
    valid_name(name)?;
    if ws.items.iter().any(|i| i.name == name) {
        return Err(format!("an item named {name} already exists"));
    }
    let parent = if folder.is_empty() { ws.root.clone() } else { ws.root.join(folder) };
    let dir = parent.join(name);
    if dir.exists() {
        return Err(format!("{} already exists", dir.display()));
    }
    let number = next_number(ws)?;
    std::fs::create_dir_all(dir.join("src")).map_err(|e| format!("{}: {e}", dir.display()))?;
    write_item(&dir, &ItemFile { state: State::Draft, number: Some(number), contributions, copies: Vec::new() })?;
    Ok(dir)
}

/// An item name is one folder name: not empty, no path separators, not `.`/`..`, not hidden.
pub fn valid_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("an item needs a name".into());
    }
    if name != name.trim() {
        return Err(format!("\u{201c}{name}\u{201d} starts or ends with a space"));
    }
    if name.starts_with('.') {
        return Err(format!("\u{201c}{name}\u{201d} starts with a dot"));
    }
    if name.contains(['/', '\\', ':']) {
        return Err(format!("\u{201c}{name}\u{201d} holds a path separator"));
    }
    Ok(())
}

/// Lint the item's contributions as a manifest rooted at the item folder, and compile its Lua.
pub fn check(dir: &Path, item: &ItemFile, names: Option<&NameTable>) -> Checks {
    let manifest = item_manifest(item);
    let lint = mercs2_quartermaster::lint::lint(&manifest, Some(dir), names);
    let mut lua = Vec::new();
    for c in &item.contributions {
        let path = match c {
            Contribution::PatchLua { append, .. } => append,
            Contribution::ReplaceLua { source, .. } | Contribution::AddScript { source, .. } => source,
            _ => continue,
        };
        let file = dir.join(path);
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        let chunk = format!("@{}", path.display());
        let result = mercs2_luac::compile(&text, &chunk).map(|_| ()).map_err(|e| e.to_string());
        lua.push((path.clone(), result));
    }
    Checks { lint, lua }
}

/// The manifest `qm lint` reads for an item: its contributions under a fixed, valid identity. The
/// identity is not the item's; a Shipment gives its own when the item is copied into it.
pub fn item_manifest(item: &ItemFile) -> Manifest {
    Manifest {
        format: FORMAT_VERSION,
        shipment: Shipment {
            name: "depot-item".into(),
            title: None,
            version: "0.0.0".into(),
            authors: Vec::new(),
            description: None,
            target: Target::Retail,
            quartermaster: None,
            license: None,
            homepage: None,
            tags: Vec::new(),
        },
        supersedes: Vec::new(),
        load: Load::default(),
        contributions: item.contributions.clone(),
    }
}

fn is_item_dir(dir: &Path) -> bool {
    dir.join(ITEM_FILE).is_file()
}

/// A dot-folder (`.git`, `.DS_Store`'s kin) is not the modder's content.
fn is_hidden(p: &Path) -> bool {
    file_name(p).starts_with('.')
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

fn read_dir_sorted(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        out.push(e.map_err(|e| format!("{}: {e}", dir.display()))?.path());
    }
    out.sort();
    Ok(out)
}

/// Every item folder under `dir`, and every [`PlainFolder`]. An item's own folders are part of it and
/// are not searched; nor are a Shipment's.
fn find_items(root: &Path, dir: &Path, out: &mut Vec<PathBuf>, plain: &mut Vec<PlainFolder>) -> Result<(), String> {
    for p in read_dir_sorted(dir)? {
        if !p.is_dir() || is_hidden(&p) {
            continue;
        }
        if is_item_dir(&p) {
            out.push(p);
        } else if mercs2_quartermaster::discover::find_manifest(&p).is_ok() {
            plain.push(PlainFolder { folder: top_folder(root, &p), dir: p, shipment: true, files: Vec::new() });
        } else {
            let files: Vec<String> = read_dir_sorted(&p)?
                .into_iter()
                .filter(|f| f.is_file() && !is_hidden(f))
                .map(|f| file_name(&f))
                .collect();
            if !files.is_empty() {
                plain.push(PlainFolder { folder: top_folder(root, &p), dir: p.clone(), shipment: false, files });
            }
            find_items(root, &p, out, plain)?;
        }
    }
    Ok(())
}

/// The folder the item's check chain builds into ([`run_chain`]): output, not the item.
pub const BUILD_DIR: &str = "_build";

/// The newest modification time of the item's files, `_build/` left out: a build changes no item.
fn newest_mtime(dir: &Path) -> Option<SystemTime> {
    let mut newest = None;
    let Ok(rd) = std::fs::read_dir(dir) else { return newest };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() && e.file_name() == BUILD_DIR {
            continue;
        }
        let t = if p.is_dir() { newest_mtime(&p) } else { e.metadata().and_then(|m| m.modified()).ok() };
        if t > newest {
            newest = t;
        }
    }
    newest
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("m2ws_depot_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn patch_lua(target: &str, append: &str) -> Contribution {
        Contribution::PatchLua { target: target.into(), append: PathBuf::from(append) }
    }

    /// Copy to Shipment records the copy in `item.yaml`: current until the item changes, out of date
    /// after, current again once copied again, one row per Shipment; with no Shipment open, refused.
    #[test]
    fn a_copy_is_recorded_and_goes_out_of_date_with_the_item() {
        let root = temp("copy");
        let ws = scan(&root, None).unwrap();
        let c = Contribution::AddPlacement { layer: "vz_state_pmccon004".into(), entity: PathBuf::from("src/props.place.yaml") };
        let dir = create_item(&ws, "", "props", vec![c]).unwrap();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/props.place.yaml"), "- key: \"0x0F001001\"\n  model: global_barrela\n  pos: [1.0, 2.0, 3.0]\n").unwrap();
        let mut p = crate::quartermaster::Panel::default();
        let none = copy_to_open(&mut p, None, &load_item(&root, &dir, None), "2026-12-03T00:00:00Z".into()).unwrap_err();
        assert!(none.contains("open a Shipment"), "{none}");
        let shipment = temp("copy_shipment");
        p.scaffold(&shipment, None).unwrap();
        copy_to_open(&mut p, None, &load_item(&root, &dir, None), "2026-12-03T00:00:00Z".into()).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(load_item(&root, &dir, None).copied, Ok(vec![(shipment.clone(), true)]));
        std::fs::write(dir.join("src/props.place.yaml"), "- key: \"0x0F001001\"\n  model: global_barrela\n  pos: [5.0, 2.0, 3.0]\n").unwrap();
        assert_eq!(load_item(&root, &dir, None).copied, Ok(vec![(shipment.clone(), false)]), "out of date once the item changes");
        let count = p.contribution_count();
        copy_to_open(&mut p, None, &load_item(&root, &dir, None), "2026-12-03T00:01:00Z".into()).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(p.contribution_count(), count, "the copy again replaces the last");
        let item = load_item(&root, &dir, None);
        assert_eq!(item.copied, Ok(vec![(shipment.clone(), true)]));
        assert_eq!(item.file.unwrap().copies.iter().map(|c| c.at.as_str()).collect::<Vec<_>>(), ["2026-12-03T00:01:00Z"]);
    }

    #[test]
    fn an_item_round_trips_through_item_yaml() {
        let root = temp("roundtrip");
        let ws = scan(&root, None).unwrap();
        let dir = create_item(&ws, "missions", "gurcon002_spawn_lists", vec![patch_lua("gurcon002", "src/a.lua")])
            .unwrap();
        assert_eq!(dir, root.join("missions").join("gurcon002_spawn_lists"));
        assert!(dir.join("src").is_dir());
        let f = read_item(&dir).unwrap();
        assert_eq!(f.state, State::Draft);
        assert_eq!(f.contributions, vec![patch_lua("gurcon002", "src/a.lua")]);
        let text = std::fs::read_to_string(dir.join(ITEM_FILE)).unwrap();
        assert!(text.contains("state: draft"), "{text}");
        assert!(text.contains("kind: patch_lua"), "{text}");
    }

    /// Each new item takes the next number; the counter only goes up, so a number an item once held is
    /// never given again; an older item with none gets one; two items holding one number are an error.
    #[test]
    fn items_are_numbered_from_a_counter_that_only_goes_up() {
        let root = temp("numbers");
        let ws = scan(&root, None).unwrap();
        let a = create_item(&ws, "", "a", vec![]).unwrap();
        let ws = scan(&root, None).unwrap();
        let b = create_item(&ws, "", "b", vec![]).unwrap();
        assert_eq!((read_item(&a).unwrap().number, read_item(&b).unwrap().number), (Some(1), Some(2)));
        // b's folder is renamed away: the counter still gives 3, not 2.
        std::fs::rename(&b, root.join("gone")).unwrap();
        std::fs::remove_file(root.join("gone").join(ITEM_FILE)).unwrap();
        let ws = scan(&root, None).unwrap();
        let c = create_item(&ws, "", "c", vec![]).unwrap();
        assert_eq!(read_item(&c).unwrap().number, Some(3));
        // An item made before numbers: none until it needs one.
        let old = root.join("old");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join(ITEM_FILE), "state: draft\n").unwrap();
        let ws = scan(&root, None).unwrap();
        let item = ws.items.iter().find(|i| i.name == "old").unwrap();
        assert_eq!(number_item(&ws, item).unwrap(), 4);
        assert_eq!(read_item(&old).unwrap().number, Some(4));
        assert_eq!(std::fs::read_to_string(old.join(ITEM_FILE)).unwrap(), "state: draft\nnumber: 4\n");
        // A hand-copied item holds its source's number: both are errors.
        std::fs::create_dir_all(root.join("copy")).unwrap();
        std::fs::copy(c.join(ITEM_FILE), root.join("copy").join(ITEM_FILE)).unwrap();
        let ws = scan(&root, None).unwrap();
        assert_eq!(ws.number_clashes.len(), 1);
        assert!(ws.items.iter().filter(|i| i.name == "c" || i.name == "copy").all(|i| ws.has_error(i)));
        assert!(!ws.has_error(ws.items.iter().find(|i| i.name == "a").unwrap()));
        assert_eq!(key_range(10), 0x0F00_A001..=0x0F00_AFFF);
        assert_eq!(*key_range(MAX_ITEM_NUMBER).end(), 0x0FFF_FFFF);
    }

    #[test]
    fn scan_finds_items_at_any_depth_and_counts_top_level_folders() {
        let root = temp("scan");
        let ws = scan(&root, None).unwrap();
        create_item(&ws, "missions", "a", vec![]).unwrap();
        create_item(&ws, "", "b", vec![]).unwrap();
        std::fs::create_dir_all(root.join("characters").join("deep")).unwrap();
        let ws = scan(&root, None).unwrap();
        create_item(&ws, "characters/deep", "c", vec![]).unwrap();
        std::fs::create_dir_all(root.join(".git").join("x")).unwrap();
        write_item(&root.join(".git").join("x"), &ItemFile { state: State::Draft, number: None, contributions: vec![], copies: Vec::new() })
            .unwrap();

        let ws = scan(&root, None).unwrap();
        let names: Vec<(&str, &str)> = ws.items.iter().map(|i| (i.name.as_str(), i.folder.as_str())).collect();
        assert_eq!(names, vec![("a", "missions"), ("b", ""), ("c", "characters")]);
        assert_eq!(ws.folders, vec![("characters".to_string(), 1), ("missions".to_string(), 1)]);
    }

    #[test]
    fn an_unparsable_item_yaml_is_listed_with_its_error() {
        let root = temp("broken");
        let dir = root.join("x");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(ITEM_FILE), "state: maybe\n").unwrap();
        let ws = scan(&root, None).unwrap();
        assert_eq!(ws.items.len(), 1);
        let err = ws.items[0].file.as_ref().unwrap_err();
        assert!(err.contains("item.yaml"), "{err}");
        assert!(ws.has_error(&ws.items[0]));
    }

    #[test]
    fn two_items_with_one_name_are_an_error_naming_both() {
        let root = temp("dupes");
        for f in ["missions", "world"] {
            let d = root.join(f).join("same");
            std::fs::create_dir_all(&d).unwrap();
            write_item(&d, &ItemFile { state: State::Draft, number: None, contributions: vec![], copies: Vec::new() }).unwrap();
        }
        let ws = scan(&root, None).unwrap();
        assert_eq!(ws.duplicates.len(), 1);
        assert_eq!(ws.duplicates[0].1.len(), 2);
        assert_eq!(ws.with_errors(), 2);
        assert!(create_item(&ws, "", "same", vec![]).is_err());
    }

    #[test]
    fn a_missing_source_is_m0110_and_blocks_ready() {
        let root = temp("m0110");
        let ws = scan(&root, None).unwrap();
        create_item(&ws, "", "lua", vec![patch_lua("gurcon002", "src/missing.lua")]).unwrap();
        let ws = scan(&root, None).unwrap();
        let item = &ws.items[0];
        assert!(item.checks.lint.iter().any(|d| d.rule.code == "M0110"), "{:?}", item.checks.lint);
        assert!(set_state(item, State::Ready).is_err());
        assert_eq!(read_item(&item.dir).unwrap().state, State::Draft);
    }

    #[test]
    fn a_clean_patch_lua_item_has_no_errors_and_can_be_marked_ready_and_back() {
        let root = temp("clean");
        let ws = scan(&root, None).unwrap();
        let dir = create_item(&ws, "", "lua", vec![patch_lua("gurcon002", "src/a.lua")]).unwrap();
        std::fs::write(dir.join("src/a.lua"), "local x = 1\n").unwrap();
        let ws = scan(&root, None).unwrap();
        let item = &ws.items[0];
        assert_eq!(item.checks.errors(), 0, "{:?} {:?}", item.checks.lint, item.checks.lua);
        assert_eq!(item.checks.lua.len(), 1);
        set_state(item, State::Ready).unwrap();
        let ws = scan(&root, None).unwrap();
        assert_eq!(ws.items[0].state(), Some(State::Ready));
        set_state(&ws.items[0], State::Draft).unwrap();
        assert_eq!(read_item(&dir).unwrap().state, State::Draft);
    }

    /// An `item.yaml` changed on disk after the item was read is not written over: the state change
    /// is refused and the hand edit stays.
    #[test]
    fn a_state_change_is_refused_once_the_file_changed_on_disk() {
        let root = temp("stale");
        let ws = scan(&root, None).unwrap();
        let dir = create_item(&ws, "", "lua", vec![patch_lua("gurcon002", "src/a.lua")]).unwrap();
        std::fs::write(dir.join("src/a.lua"), "local x = 1\n").unwrap();
        let ws = scan(&root, None).unwrap();
        let by_hand = format!("# by hand\n{}", std::fs::read_to_string(dir.join(ITEM_FILE)).unwrap());
        std::fs::write(dir.join(ITEM_FILE), &by_hand).unwrap();
        let e = set_state(&ws.items[0], State::Ready).unwrap_err();
        assert!(e.contains("changed on disk"), "{e}");
        assert_eq!(std::fs::read_to_string(dir.join(ITEM_FILE)).unwrap(), by_hand);
        // Read again, it changes.
        let ws = scan(&root, None).unwrap();
        set_state(&ws.items[0], State::Ready).unwrap();
        assert_eq!(read_item(&dir).unwrap().state, State::Ready);
    }

    /// A hand-written `item.yaml` keeps its comments, spacing and quoting: a state change, and a
    /// duplicate made Draft, rewrite the `state:` value and nothing else.
    #[test]
    fn a_state_change_rewrites_only_the_state_of_a_hand_written_item() {
        let root = temp("byhand");
        let dir = root.join("lua");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.lua"), "local x = 1\n").unwrap();
        let text = "# spawn lists for gurcon002\nstate: draft   # until it is played\n\ncontributions:\n  - kind: patch_lua\n    target: 'gurcon002'\n    append: src/a.lua   # the wrapper\n";
        std::fs::write(dir.join(ITEM_FILE), text).unwrap();
        let ws = scan(&root, None).unwrap();
        set_state(&ws.items[0], State::Ready).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join(ITEM_FILE)).unwrap(), text.replace("state: draft", "state: ready"));
        make_draft(&dir).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join(ITEM_FILE)).unwrap(), text);
    }

    #[test]
    fn a_lua_syntax_error_is_a_check_error() {
        let root = temp("luaerr");
        let ws = scan(&root, None).unwrap();
        let dir = create_item(&ws, "", "lua", vec![patch_lua("gurcon002", "src/a.lua")]).unwrap();
        std::fs::write(dir.join("src/a.lua"), "function (\n").unwrap();
        let ws = scan(&root, None).unwrap();
        let item = &ws.items[0];
        assert!(item.checks.lua[0].1.is_err());
        assert_eq!(item.checks.errors(), 1, "{:?}", item.checks.lint);
    }

    #[test]
    fn names_that_are_not_one_folder_are_refused() {
        for bad in ["", " a", "a/b", "a\\b", ".x", "c:d"] {
            assert!(valid_name(bad).is_err(), "{bad:?}");
        }
        assert!(valid_name("gurcon002_spawn_lists").is_ok());
    }

    #[test]
    fn a_workspace_that_is_not_a_folder_is_refused() {
        let root = temp("notdir");
        let f = root.join("file");
        std::fs::write(&f, "x").unwrap();
        assert!(check_root(&f).is_err());
        assert!(check_root(&root.join("absent")).is_err());
        assert_eq!(check_root(&root).unwrap(), "0 items \u{b7} 0 draft \u{b7} 0 ready");
    }
}
