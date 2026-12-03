//! Import a Shipment (`docs/modernization/workshop_pages/depot.md`, "Getting things in"): the
//! contributions of a Shipment's manifest become Depot items, their files copied into each item's
//! `src/` at the paths the contributions name (D12), so the contributions themselves are unchanged.
//! Contributions that name each other are one item ([`linked_groups`]): a `fetch_package` holds every
//! contribution built `from:` it (D13).
//!
//! Nothing is written over: a row whose name an item already has is shown as the same as that item or as
//! different from it, and is not imported until it is renamed.

use std::path::{Component, Path, PathBuf};

use mercs2_quartermaster::manifest::{Contribution, Manifest};

use crate::depot::{self, Workspace};

/// One item of the import, as the dialog lists it: one contribution, or several that name each other.
#[derive(Clone, Debug)]
pub struct Row {
    /// Its contributions' indices in the manifest, in manifest order.
    pub indices: Vec<usize>,
    /// The kind it is listed by: its `fetch_package`, else its `add_level`, else its first.
    pub kind: &'static str,
    /// The item it becomes; the author may change it.
    pub name: String,
    /// The files its contributions name (`Contribution::sources`), relative to the Shipment and to the
    /// item alike, each once.
    pub files: Vec<PathBuf>,
    pub ticked: bool,
}

/// The contributions of `manifest` that name each other, as groups of indices in manifest order, each
/// group ordered by its first index. A link is one qm's lint follows:
///
/// - an `add_level` or `level_asset` built `from:` a `fetch_package` names that package (M0316);
/// - a `level_asset` of a level other than `vz` names that `add_level`;
/// - a `load_sound` stream names the `add_level` installing it (`sound::stream_level`), or, while any
///   `add_level` is built `from:` a package, those levels, whose streams come from the conversion (M0222).
pub fn linked_groups(manifest: &Manifest) -> Vec<Vec<usize>> {
    use Contribution as C;
    let cs = &manifest.contributions;
    let mut parent: Vec<usize> = (0..cs.len()).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let mut join = |a: usize, b: usize| {
        let (ra, rb) = (root(&mut parent, a), root(&mut parent, b));
        if ra != rb {
            parent[ra.max(rb)] = ra.min(rb);
        }
    };
    let package = |id: &str| cs.iter().position(|c| matches!(c, C::FetchPackage { id: p, .. } if p == id));
    let level = |name: &str| cs.iter().position(|c| matches!(c, C::AddLevel { name: n, .. } if n == name));
    for (i, c) in cs.iter().enumerate() {
        match c {
            C::AddLevel { from: Some(p), .. } | C::LevelAsset { from: Some(p), .. } => {
                if let Some(j) = package(p) {
                    join(i, j);
                }
            }
            _ => {}
        }
        if let C::LevelAsset { level: l, .. } = c {
            if l != mercs2_quartermaster::level::VZ {
                if let Some(j) = level(l) {
                    join(i, j);
                }
            }
        }
        if let C::LoadSound { stream: Some(s), .. } = c {
            match mercs2_quartermaster::sound::stream_level(manifest, s) {
                Ok(l) => {
                    if let Some(j) = level(l) {
                        join(i, j);
                    }
                }
                Err(_) => {
                    for (j, d) in cs.iter().enumerate() {
                        if matches!(d, C::AddLevel { from: Some(_), .. }) {
                            join(i, j);
                        }
                    }
                }
            }
        }
    }
    let mut groups: Vec<(usize, Vec<usize>)> = Vec::new();
    for i in 0..cs.len() {
        let r = root(&mut parent, i);
        match groups.iter_mut().find(|(g, _)| *g == r) {
            Some((_, g)) => g.push(i),
            None => groups.push((r, vec![i])),
        }
    }
    groups.into_iter().map(|(_, g)| g).collect()
}

/// The contribution a group is listed and named by: its `fetch_package`, else its `add_level`, else its
/// first.
fn lead(contributions: &[Contribution], group: &[usize]) -> usize {
    let find = |k: &str| group.iter().copied().find(|&i| contributions[i].kind() == k);
    find("fetch_package").or_else(|| find("add_level")).unwrap_or(group[0])
}

/// A Shipment read for import.
#[derive(Clone, Debug)]
pub struct ShipmentImport {
    /// The Shipment folder.
    pub root: PathBuf,
    /// The workspace folder its items go in: the Shipment's name.
    pub folder: String,
    pub contributions: Vec<Contribution>,
    pub rows: Vec<Row>,
    /// Each row's [`fate`], as of the last [`ShipmentImport::recheck`]: a fate reads files, so it is
    /// not worked out again every frame the dialog is drawn.
    pub fates: Vec<Fate>,
}

impl ShipmentImport {
    /// Work out every row's fate again (after a tick, a rename, or a change in the workspace).
    pub fn recheck(&mut self, ws: &Workspace) {
        self.fates = (0..self.rows.len()).map(|i| fate(ws, self, i)).collect();
    }

    /// Row `i`'s contributions, in manifest order: what its item holds.
    pub fn row_contributions(&self, i: usize) -> Vec<Contribution> {
        self.rows[i].indices.iter().map(|&j| self.contributions[j].clone()).collect()
    }
}

/// What importing a row would do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fate {
    /// A new item.
    New,
    /// An item of this name holds the same contribution and the same files: nothing to import.
    Same(PathBuf),
    /// An item of this name holds something else: rename the row to import it.
    Differs(PathBuf),
    /// It cannot be imported, and why.
    Refused(String),
}

impl Fate {
    pub fn label(&self) -> String {
        match self {
            Fate::New => "new".into(),
            Fate::Same(_) => "already in the Depot".into(),
            Fate::Differs(d) => format!("{} holds something else; rename to import", d.display()),
            Fate::Refused(why) => why.clone(),
        }
    }
}

/// Read the Shipment at `root` for import into `ws`. Every row starts ticked when it is new.
pub fn read_shipment(ws: &Workspace, root: &Path) -> Result<ShipmentImport, String> {
    let loaded = mercs2_quartermaster::discover::open(root).map_err(|e| format!("{}: {e}", root.display()))?;
    let folder = loaded.manifest.shipment.name.clone();
    let groups = linked_groups(&loaded.manifest);
    let contributions = loaded.manifest.contributions;
    let leads: Vec<usize> = groups.iter().map(|g| lead(&contributions, g)).collect();
    let names = item_names(&leads.iter().map(|&i| contributions[i].clone()).collect::<Vec<_>>());
    let rows = groups
        .into_iter()
        .zip(leads)
        .zip(names)
        .map(|((indices, l), name)| {
            let mut files: Vec<PathBuf> = Vec::new();
            for &i in &indices {
                for (_, p) in contributions[i].sources() {
                    if !files.iter().any(|f| f == p) {
                        files.push(p.to_path_buf());
                    }
                }
            }
            Row { kind: contributions[l].kind(), indices, name, files, ticked: false }
        })
        .collect();
    let mut imp = ShipmentImport { root: root.to_path_buf(), folder, contributions, rows, fates: Vec::new() };
    tick_new(ws, &mut imp);
    Ok(imp)
}

/// Tick exactly the rows that would import as new items, in order (a row is new only while no earlier
/// ticked row has its name), and recheck.
pub fn tick_new(ws: &Workspace, imp: &mut ShipmentImport) {
    for r in &mut imp.rows {
        r.ticked = false;
    }
    for i in 0..imp.rows.len() {
        imp.rows[i].ticked = fate(ws, imp, i) == Fate::New;
    }
    imp.recheck(ws);
}

/// Each item's name, from the contribution it is listed by: the name the Shipment page shows it by,
/// made a folder name. A second of the same name takes `-<kind>`, a third and later `-<kind>-2`, `-<kind>-3`.
pub fn item_names(contributions: &[Contribution]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in contributions {
        let base = folder_name(&crate::quartermaster::contribution_name(c), c.kind());
        let mut name = base.clone();
        if out.contains(&name) {
            name = format!("{base}-{}", c.kind());
        }
        let mut n = 2;
        while out.contains(&name) {
            name = format!("{base}-{}-{n}", c.kind());
            n += 1;
        }
        out.push(name);
    }
    out
}

/// `name` as one folder name ([`depot::valid_name`]): path separators become `_`, the ends are trimmed
/// and leading dots dropped; nothing left is `fallback`.
pub fn folder_name(name: &str, fallback: &str) -> String {
    let s: String = name.chars().map(|c| if matches!(c, '/' | '\\' | ':') { '_' } else { c }).collect();
    let s = s.trim().trim_start_matches('.').trim();
    if s.is_empty() { fallback.to_string() } else { s.to_string() }
}

/// Why nothing of `imp` can be imported into `ws`, if anything stops it: its items would be written
/// into a Shipment folder (the workspace holds the Shipment, or is inside it).
pub fn refusal(ws: &Workspace, imp: &ShipmentImport) -> Option<String> {
    if let Err(e) = depot::valid_name(&imp.folder) {
        return Some(format!("the Shipment's name is not a folder name: {e}"));
    }
    let dest = ws.root.join(&imp.folder);
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let (dest_c, root_c, ws_c) = (canon(&dest), canon(&imp.root), canon(&ws.root));
    if ws_c.starts_with(&root_c) {
        return Some(format!(
            "the Depot workspace {} is inside this Shipment; its items would be written into {}. Choose a workspace folder of its own in Settings \u{203a} Depot workspace",
            ws.root.display(),
            imp.root.display()
        ));
    }
    if dest_c.starts_with(&root_c) || mercs2_quartermaster::discover::find_manifest(&dest).is_ok() {
        return Some(format!(
            "{} is a Shipment folder; its items would be written into it. Choose a workspace folder of its own in Settings \u{203a} Depot workspace",
            dest.display()
        ));
    }
    None
}

/// What importing row `i` of `imp` into `ws` would do.
pub fn fate(ws: &Workspace, imp: &ShipmentImport, i: usize) -> Fate {
    let row = &imp.rows[i];
    if let Err(e) = depot::valid_name(&row.name) {
        return Fate::Refused(e);
    }
    if imp.rows[..i].iter().any(|r| r.ticked && r.name == row.name) {
        return Fate::Refused(format!("another row is also named {}", row.name));
    }
    for f in &row.files {
        if let Err(e) = inside(f) {
            return Fate::Refused(e);
        }
        if !imp.root.join(f).is_file() {
            return Fate::Refused(format!("{} is not in the Shipment", f.display()));
        }
    }
    if let Some(item) = ws.items.iter().find(|it| it.name == row.name) {
        let cs = imp.row_contributions(i);
        let same = item.file.as_ref().is_ok_and(|f| f.contributions == cs)
            && row.files.iter().all(|f| same_bytes(&item.dir.join(f), &imp.root.join(f)));
        return if same { Fate::Same(item.dir.clone()) } else { Fate::Differs(item.dir.clone()) };
    }
    let dir = ws.root.join(&imp.folder).join(&row.name);
    if dir.exists() {
        return Fate::Refused(format!("{} already exists and is not an item", dir.display()));
    }
    Fate::New
}

/// A path a contribution names, which must stay inside the folder it is relative to.
fn inside(p: &Path) -> Result<(), String> {
    if p.is_absolute() || p.components().any(|c| !matches!(c, Component::Normal(_) | Component::CurDir)) {
        return Err(format!("{} leaves the Shipment folder", p.display()));
    }
    Ok(())
}

fn same_bytes(a: &Path, b: &Path) -> bool {
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// Import every ticked row of `imp` into `ws`, each as a Draft item under `<workspace>/<shipment>/`.
/// Every ticked row must be [`Fate::New`] and the import not refused, or nothing is written. Returns
/// the items made, in row order.
pub fn import(ws: &Workspace, imp: &ShipmentImport) -> Result<Vec<PathBuf>, String> {
    if let Some(why) = refusal(ws, imp) {
        return Err(why);
    }
    let ticked: Vec<usize> = (0..imp.rows.len()).filter(|&i| imp.rows[i].ticked).collect();
    if ticked.is_empty() {
        return Err("no row is ticked".into());
    }
    for &i in &ticked {
        match fate(ws, imp, i) {
            Fate::New => {}
            f => return Err(format!("{} ({}): {}", imp.rows[i].name, imp.rows[i].kind, f.label())),
        }
    }
    let mut made = Vec::new();
    for &i in &ticked {
        let row = &imp.rows[i];
        let out = depot::create_item(ws, &imp.folder, &row.name, imp.row_contributions(i)).and_then(|dir| {
            for f in &row.files {
                let to = dir.join(f);
                if let Some(parent) = to.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
                }
                std::fs::copy(imp.root.join(f), &to).map_err(|e| format!("{} \u{2192} {}: {e}", imp.root.join(f).display(), to.display()))?;
            }
            Ok(dir)
        });
        match out {
            Ok(dir) => made.push(dir),
            Err(e) => {
                return Err(format!("made {} of {} items, then {}: {e}", made.len(), ticked.len(), row.name));
            }
        }
    }
    Ok(made)
}

// ─────────────────────────────────────────────────────── dropped files and plain folders

/// Files that make one contribution: the ones sharing a stem, as a clip and its `.trnm` and `.evnt`,
/// or a model and its texture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    /// The files' shared stem: the item a drop makes is named by it.
    pub name: String,
    /// The files, as dropped or as found in the folder.
    pub files: Vec<PathBuf>,
    /// The kinds these files make (qm's file table, `mercs2_quartermaster::filetypes`), in table order.
    pub choices: Vec<&'static str>,
    /// The kind chosen. `None` makes nothing of these files: a drop leaves them out, Make item only
    /// moves them into `src/`.
    pub kind: Option<&'static str>,
}

fn ext(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn stem(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The kinds `files` make together: each kind with a main field taking one of the files, whose other
/// fields take every other file. One file no kind lists is a `place_file`, the kind that takes any.
pub fn choices_for(files: &[PathBuf]) -> Vec<&'static str> {
    use mercs2_quartermaster::filetypes as ft;
    let mut out: Vec<&'static str> = Vec::new();
    for (i, f) in files.iter().enumerate() {
        for main in ft::main_fields_for(&ext(f)) {
            let others_join = files
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .all(|(_, g)| !ft::joining_fields(main.kind, &ext(g)).is_empty());
            if others_join && !out.contains(&main.kind) {
                out.push(main.kind);
            }
        }
    }
    if out.is_empty() && files.len() == 1 && ft::FILE_FIELDS.iter().all(|f| !f.main || !ft::takes(f, &ext(&files[0]))) {
        out.push("place_file");
    }
    out
}

/// `files` grouped by stem (case folded), in the order each stem first appears. A group with one
/// choice has it chosen.
pub fn group_files(files: &[PathBuf]) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for f in files {
        let s = stem(f);
        match groups.iter_mut().find(|g| g.name.to_lowercase() == s.to_lowercase()) {
            Some(g) => g.files.push(f.clone()),
            None => groups.push(Group { name: s, files: vec![f.clone()], choices: Vec::new(), kind: None }),
        }
    }
    for g in &mut groups {
        g.choices = choices_for(&g.files);
        g.kind = if g.choices.len() == 1 { Some(g.choices[0]) } else { None };
    }
    groups
}

/// Make an optional or list field of `c` present, so it can be named a file.
fn open_slot(c: &mut Contribution, field: &str) {
    use Contribution as C;
    match c {
        C::AddOutfit { model, .. } if field == "model" => {
            model.get_or_insert_with(PathBuf::new);
        }
        C::AddOutfit { textures, .. } | C::AddModel { textures, .. } => match field {
            "textures.diffuse" => {
                textures.diffuse.get_or_insert_with(PathBuf::new);
            }
            "textures.normal" => {
                textures.normal.get_or_insert_with(PathBuf::new);
            }
            "textures.specular" => {
                textures.specular.get_or_insert_with(PathBuf::new);
            }
            _ => {}
        },
        C::AddAnimation { events, .. } | C::ReplaceAnimation { events, .. } if field == "events" => {
            events.get_or_insert_with(PathBuf::new);
        }
        C::AddLevel { streams, .. } if field == "streams" && streams.is_empty() => streams.push(PathBuf::new()),
        C::NativeHook { plugin, .. } if field == "plugin" => {
            plugin.get_or_insert_with(PathBuf::new);
        }
        _ => {}
    }
}

/// Point `c`'s first `field` at `rel`.
fn set_file(c: &mut Contribution, field: &str, rel: PathBuf) -> Result<(), String> {
    open_slot(c, field);
    let kind = c.kind();
    let mut slots = c.sources_mut();
    let slot = slots.iter_mut().find(|(f, _)| *f == field).ok_or_else(|| format!("{kind} has no {field} to name a file"))?;
    *slot.1 = rel;
    Ok(())
}

/// The contribution of `kind` that `files` make: the kind's stub with each file in the field that
/// takes it, under `src/<file name>`. Returns it and each file's `src/` path with where it is now.
pub fn contribution_for(kind: &'static str, files: &[PathBuf]) -> Result<(Contribution, Vec<(PathBuf, PathBuf)>), String> {
    use mercs2_quartermaster::filetypes as ft;
    let mut c = crate::quartermaster::seeded(kind, "", 1).ok_or_else(|| format!("no stub for {kind}"))?;
    let mut placed: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut used: Vec<&'static str> = Vec::new();
    // The main file first, then each other file in the first field that takes it and is not yet used.
    let main = files
        .iter()
        .position(|f| ft::FILE_FIELDS.iter().any(|x| x.kind == kind && x.main && ft::takes(x, &ext(f))))
        .or(if kind == "place_file" { Some(0) } else { None })
        .ok_or_else(|| format!("no file here is a {kind}'s main file"))?;
    let order: Vec<usize> = std::iter::once(main).chain((0..files.len()).filter(|&i| i != main)).collect();
    for i in order {
        let f = &files[i];
        let name = f.file_name().ok_or_else(|| format!("{} has no file name", f.display()))?;
        let field = ft::FILE_FIELDS
            .iter()
            .filter(|x| x.kind == kind && (x.main == (i == main)) && ft::takes(x, &ext(f)) && !used.contains(&x.field))
            .map(|x| x.field)
            .next()
            .ok_or_else(|| format!("{kind} has no field for {}", f.display()))?;
        let rel = Path::new("src").join(name);
        set_file(&mut c, field, rel.clone())?;
        used.push(field);
        placed.push((rel, f.clone()));
    }
    Ok((c, placed))
}

/// Make an item of each group of a drop that has a kind, in workspace folder `folder`, named by the
/// group and holding a copy of its files. Every such group must make a new item, or nothing is
/// written. Returns the items made.
pub fn make_dropped(ws: &Workspace, folder: &str, groups: &[Group]) -> Result<Vec<PathBuf>, String> {
    let chosen: Vec<&Group> = groups.iter().filter(|g| g.kind.is_some()).collect();
    if chosen.is_empty() {
        return Err("no dropped file has a kind chosen".into());
    }
    let names: Vec<String> = chosen.iter().map(|g| folder_name(&g.name, g.kind.unwrap_or("item"))).collect();
    let mut planned = Vec::new();
    for (i, g) in chosen.iter().enumerate() {
        let name = names[i].clone();
        depot::valid_name(&name)?;
        if ws.items.iter().any(|it| it.name == name) || names[..i].contains(&name) {
            return Err(format!("an item named {name} already exists; rename the file or the item"));
        }
        let parent = if folder.is_empty() { ws.root.clone() } else { ws.root.join(folder) };
        if parent.join(&name).exists() {
            return Err(format!("{} already exists", parent.join(&name).display()));
        }
        planned.push((name, contribution_for(g.kind.expect("chosen"), &g.files)?));
    }
    let mut made = Vec::new();
    for (name, (c, files)) in planned {
        let out = depot::create_item(ws, folder, &name, vec![c]).and_then(|dir| {
            for (rel, from) in &files {
                let to = dir.join(rel);
                std::fs::copy(from, &to).map_err(|e| format!("{} \u{2192} {}: {e}", from.display(), to.display()))?;
            }
            Ok(dir)
        });
        match out {
            Ok(dir) => made.push(dir),
            Err(e) => return Err(format!("made {} items, then {name}: {e}", made.len())),
        }
    }
    Ok(made)
}

/// The moves Make item makes: each of the folder's own files into its `src/`.
pub fn make_item_moves(plain: &depot::PlainFolder) -> Vec<(PathBuf, PathBuf)> {
    plain.files.iter().map(|f| (plain.dir.join(f), plain.dir.join("src").join(f))).collect()
}

/// Make the plain folder an item (D12): its files move into its `src/`, and its `item.yaml` holds the
/// contribution of each group that has a kind. Refused, with nothing moved, when the folder is a
/// Shipment or already an item, no group has a kind, or a file of that name is already in `src/`.
pub fn make_item(plain: &depot::PlainFolder, groups: &[Group]) -> Result<PathBuf, String> {
    if plain.shipment {
        return Err(format!("{} is a Shipment; import it instead", plain.dir.display()));
    }
    if plain.dir.join(depot::ITEM_FILE).exists() {
        return Err(format!("{} is already an item", plain.dir.display()));
    }
    let mut contributions = Vec::new();
    for g in groups {
        if let Some(kind) = g.kind {
            contributions.push(contribution_for(kind, &g.files)?.0);
        }
    }
    if contributions.is_empty() {
        return Err("no group of files has a kind chosen".into());
    }
    let moves = make_item_moves(plain);
    if let Some((_, to)) = moves.iter().find(|(_, to)| to.exists()) {
        return Err(format!("{} already exists; nothing was moved", to.display()));
    }
    let src = plain.dir.join("src");
    std::fs::create_dir_all(&src).map_err(|e| format!("{}: {e}", src.display()))?;
    for (i, (from, to)) in moves.iter().enumerate() {
        std::fs::rename(from, to).map_err(|e| format!("moved {i} of {} files, then {} \u{2192} {}: {e}", moves.len(), from.display(), to.display()))?;
    }
    depot::write_item(&plain.dir, &depot::ItemFile { state: depot::State::Draft, number: None, contributions, copies: Vec::new() })?;
    Ok(plain.dir.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("m2ws_import_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A Shipment named `demo` with a texture replace, a patch_lua and a spawn-list edit (no file).
    fn shipment(root: &Path) {
        std::fs::create_dir_all(root.join("src/textures")).unwrap();
        std::fs::write(root.join("src/textures/coil.png"), b"png bytes").unwrap();
        std::fs::write(root.join("src/gurcon002.lua"), b"print('hi')\n").unwrap();
        std::fs::write(
            root.join("manifest.yaml"),
            "format: 2\nshipment:\n  name: demo\n  version: 0.1.0\n  target: retail\ncontributions:\n  \
             - kind: replace_texture\n    target: energy_coil\n    image: src/textures/coil.png\n  \
             - kind: patch_lua\n    target: gurcon002\n    append: src/gurcon002.lua\n  \
             - kind: set_spawn_lists\n    target: gurcon002\n    lists: []\n",
        )
        .unwrap();
    }

    #[test]
    fn a_shipment_imports_as_one_item_per_contribution_with_its_files() {
        let base = temp("round_trip");
        let (ship, ws_dir) = (base.join("ship"), base.join("depot"));
        shipment(&ship);
        std::fs::create_dir_all(&ws_dir).unwrap();
        let ws = depot::scan(&ws_dir, None).unwrap();
        let imp = read_shipment(&ws, &ship).unwrap();
        assert_eq!(imp.folder, "demo");
        let names: Vec<&str> = imp.rows.iter().map(|r| r.name.as_str()).collect();
        // patch_lua and set_spawn_lists both name gurcon002: the second takes its kind.
        assert_eq!(names, ["energy_coil", "gurcon002", "gurcon002-set_spawn_lists"]);
        assert!(imp.rows.iter().all(|r| r.ticked), "every row is new");
        assert_eq!(refusal(&ws, &imp), None);

        let made = import(&ws, &imp).unwrap();
        assert_eq!(made.len(), 3);
        let coil = ws_dir.join("demo/energy_coil");
        assert_eq!(std::fs::read(coil.join("src/textures/coil.png")).unwrap(), b"png bytes");
        let f = depot::read_item(&coil).unwrap();
        assert_eq!(f.state, depot::State::Draft);
        assert_eq!(f.contributions, vec![imp.contributions[0].clone()], "the contribution is unchanged");
        assert!(ws_dir.join("demo/gurcon002/src/gurcon002.lua").is_file());
        let spawn = depot::read_item(&ws_dir.join("demo/gurcon002-set_spawn_lists")).unwrap();
        assert_eq!(spawn.contributions.len(), 1);

        // Read again: every row is already in the Depot, so none is ticked and none would import.
        let ws = depot::scan(&ws_dir, None).unwrap();
        let again = read_shipment(&ws, &ship).unwrap();
        for i in 0..again.rows.len() {
            assert!(matches!(fate(&ws, &again, i), Fate::Same(_)), "row {i}: {:?}", fate(&ws, &again, i));
            assert!(!again.rows[i].ticked);
        }
        assert!(import(&ws, &again).is_err(), "nothing ticked");
    }

    #[test]
    fn a_changed_file_differs_and_imports_only_under_a_new_name() {
        let base = temp("differs");
        let (ship, ws_dir) = (base.join("ship"), base.join("depot"));
        shipment(&ship);
        std::fs::create_dir_all(&ws_dir).unwrap();
        let ws = depot::scan(&ws_dir, None).unwrap();
        import(&ws, &read_shipment(&ws, &ship).unwrap()).unwrap();
        std::fs::write(ship.join("src/textures/coil.png"), b"repainted").unwrap();

        let ws = depot::scan(&ws_dir, None).unwrap();
        let mut imp = read_shipment(&ws, &ship).unwrap();
        assert!(matches!(fate(&ws, &imp, 0), Fate::Differs(_)));
        imp.rows[0].ticked = true;
        assert!(import(&ws, &imp).is_err(), "a row that differs is not written over");
        assert_eq!(std::fs::read(ws_dir.join("demo/energy_coil/src/textures/coil.png")).unwrap(), b"png bytes");

        imp.rows[0].name = "energy_coil_repainted".into();
        assert_eq!(fate(&ws, &imp, 0), Fate::New);
        let made = import(&ws, &imp).unwrap();
        assert_eq!(made, vec![ws_dir.join("demo/energy_coil_repainted")]);
        assert_eq!(std::fs::read(made[0].join("src/textures/coil.png")).unwrap(), b"repainted");
    }

    #[test]
    fn a_missing_or_escaping_file_refuses_its_row() {
        let base = temp("refused");
        let (ship, ws_dir) = (base.join("ship"), base.join("depot"));
        shipment(&ship);
        std::fs::remove_file(ship.join("src/gurcon002.lua")).unwrap();
        std::fs::create_dir_all(&ws_dir).unwrap();
        let ws = depot::scan(&ws_dir, None).unwrap();
        let mut imp = read_shipment(&ws, &ship).unwrap();
        assert_eq!(fate(&ws, &imp, 1), Fate::Refused("src/gurcon002.lua is not in the Shipment".into()));
        assert!(!imp.rows[1].ticked);
        imp.rows[0].files = vec![PathBuf::from("../outside.png")];
        assert!(matches!(fate(&ws, &imp, 0), Fate::Refused(ref w) if w.contains("leaves the Shipment")));
    }

    #[test]
    fn a_workspace_that_holds_the_shipment_is_refused() {
        // The workspace is the folder of Shipments, as `shipments/` is: the items would land in the
        // Shipment's own folder.
        let ws_dir = temp("holds");
        let ship = ws_dir.join("demo");
        shipment(&ship);
        let ws = depot::scan(&ws_dir, None).unwrap();
        let imp = read_shipment(&ws, &ship).unwrap();
        let why = refusal(&ws, &imp).expect("refused");
        assert!(why.contains("is a Shipment folder"), "{why}");
        assert!(import(&ws, &imp).is_err());
        assert!(!ship.join("energy_coil").exists(), "nothing was written into the Shipment");

        // A workspace inside the Shipment is refused too.
        let inner = ship.join("depot");
        std::fs::create_dir_all(&inner).unwrap();
        let ws = depot::scan(&inner, None).unwrap();
        let imp = read_shipment(&ws, &ship).unwrap();
        assert!(refusal(&ws, &imp).expect("refused").contains("inside this Shipment"));
    }

    #[test]
    fn files_group_by_stem_and_choose_the_kinds_their_main_file_makes() {
        let p = |s: &str| PathBuf::from(format!("/drop/{s}"));
        let groups = group_files(&[p("walk.hkx"), p("coil.png"), p("walk.trnm"), p("walk.evnt"), p("readme.md"), p("intro.gfx")]);
        let got: Vec<(&str, Vec<&str>, Option<&str>)> =
            groups.iter().map(|g| (g.name.as_str(), g.choices.clone(), g.kind)).collect();
        assert_eq!(
            got,
            [
                ("walk", vec!["add_animation", "replace_animation"], None),
                ("coil", vec!["add_texture", "replace_texture", "add_fx_sprite"], None),
                ("readme", vec!["place_file"], Some("place_file")),
                ("intro", vec!["add_movie", "add_ui"], None),
            ]
        );
        assert_eq!(groups[0].files.len(), 3, "the clip's trnm and evnt join it");
        // A model with a same-stem texture: the kinds whose other fields take a PNG.
        assert_eq!(choices_for(&[p("truck.glb"), p("truck.png")]), ["add_outfit", "add_model"]);
        assert_eq!(choices_for(&[p("truck.glb")]), ["add_outfit", "add_model", "add_tiny_geometry"]);
        assert_eq!(choices_for(&[p("gurcon002.lua")]), ["patch_lua", "add_script", "replace_lua"]);
    }

    #[test]
    fn a_contribution_names_each_file_in_the_field_that_takes_it() {
        use mercs2_quartermaster::manifest::Contribution as C;
        let p = |s: &str| PathBuf::from(format!("/drop/{s}"));
        let (c, files) = contribution_for("add_animation", &[p("walk.trnm"), p("walk.hkx"), p("walk.evnt")]).unwrap();
        match &c {
            C::AddAnimation { clip, trnm, events, .. } => {
                assert_eq!(clip, Path::new("src/walk.hkx"));
                assert_eq!(trnm, Path::new("src/walk.trnm"));
                assert_eq!(events.as_deref(), Some(Path::new("src/walk.evnt")));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(files[0], (PathBuf::from("src/walk.hkx"), p("walk.hkx")), "the main file first");
        let (c, _) = contribution_for("add_outfit", &[p("truck.glb"), p("truck.png")]).unwrap();
        match &c {
            C::AddOutfit { model, textures, .. } => {
                assert_eq!(model.as_deref(), Some(Path::new("src/truck.glb")));
                assert_eq!(textures.diffuse.as_deref(), Some(Path::new("src/truck.png")));
            }
            other => panic!("{other:?}"),
        }
        let (c, _) = contribution_for("add_level", &[p("dlc.pws")]).unwrap();
        assert!(matches!(&c, C::AddLevel { streams, .. } if streams == &[PathBuf::from("src/dlc.pws")]), "{c:?}");
        assert!(contribution_for("add_texture", &[p("walk.hkx")]).is_err());
    }

    #[test]
    fn a_drop_makes_one_item_per_chosen_group_and_refuses_a_taken_name() {
        let base = temp("drop");
        let (from, ws_dir) = (base.join("from"), base.join("depot"));
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&ws_dir).unwrap();
        std::fs::write(from.join("coil.png"), b"png").unwrap();
        std::fs::write(from.join("gurcon002.lua"), b"print(1)\n").unwrap();
        let ws = depot::scan(&ws_dir, None).unwrap();
        let mut groups = group_files(&[from.join("coil.png"), from.join("gurcon002.lua")]);
        groups[0].kind = Some("replace_texture");
        // The Lua is left without a kind: it is not made.
        let made = make_dropped(&ws, "", &groups).unwrap();
        assert_eq!(made, vec![ws_dir.join("coil")]);
        assert_eq!(std::fs::read(ws_dir.join("coil/src/coil.png")).unwrap(), b"png");
        assert!(from.join("coil.png").is_file(), "a drop copies");
        let ws = depot::scan(&ws_dir, None).unwrap();
        assert!(make_dropped(&ws, "", &groups).unwrap_err().contains("already exists"));
    }

    #[test]
    fn make_item_moves_the_folders_files_into_src_and_writes_the_item() {
        let ws_dir = temp("make");
        let dir = ws_dir.join("textures/coil");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("coil.png"), b"png").unwrap();
        std::fs::write(dir.join("notes.md"), b"# notes").unwrap();
        let ws = depot::scan(&ws_dir, None).unwrap();
        assert!(ws.items.is_empty());
        let plain = ws.plain.iter().find(|p| p.dir == dir).expect("a plain folder").clone();
        assert_eq!(plain.files, ["coil.png", "notes.md"]);
        assert_eq!(plain.folder, "textures");
        let mut groups = group_files(&plain.files.iter().map(|f| dir.join(f)).collect::<Vec<_>>());
        assert!(make_item(&plain, &groups).is_err(), "no kind chosen: nothing moves");
        assert!(dir.join("coil.png").is_file());
        groups[0].kind = Some("add_texture");
        groups[1].kind = None;
        assert_eq!(make_item(&plain, &groups).unwrap(), dir);
        assert!(dir.join("src/coil.png").is_file() && dir.join("src/notes.md").is_file(), "every file moves");
        assert!(!dir.join("coil.png").exists());
        let f = depot::read_item(&dir).unwrap();
        assert_eq!(f.contributions.len(), 1);
        assert_eq!(f.contributions[0].sources()[0].1, Path::new("src/coil.png"));
        let ws = depot::scan(&ws_dir, None).unwrap();
        assert_eq!(ws.items.len(), 1);
        assert!(ws.plain.is_empty(), "it is an item now");
    }

    #[test]
    fn a_shipment_in_the_workspace_is_listed_not_searched() {
        let ws_dir = temp("listed");
        shipment(&ws_dir.join("demo"));
        let ws = depot::scan(&ws_dir, None).unwrap();
        assert_eq!(ws.plain.len(), 1);
        assert!(ws.plain[0].shipment && ws.plain[0].files.is_empty());
        assert!(make_item(&ws.plain[0], &[]).unwrap_err().contains("import it"));
    }

    /// blow-it-up-again's shape: a package, a level and rows built `from:` it, a `load_sound` whose
    /// stream the converted level installs, and contributions naming none of them.
    #[test]
    fn a_package_and_what_is_built_from_it_import_as_one_item() {
        let base = temp("linked");
        let (ship, ws_dir) = (base.join("ship"), base.join("depot"));
        std::fs::create_dir_all(ship.join("src")).unwrap();
        std::fs::write(ship.join("src/menu.lua"), b"-- menu\n").unwrap();
        std::fs::write(
            ship.join("manifest.yaml"),
            "format: 2\nshipment:\n  name: dlc\n  version: 0.1.0\n  target: retail\ncontributions:\n  \
             - kind: fetch_package\n    id: pkg\n    format: ps3_dlc_pkg\n    url: http://example.invalid/a.pkg\n    sha256: d62081de1b9efbc484766fb586adba04b03edd5f8571ed03cf6e722bd70263e4\n    size: 1\n  \
             - kind: patch_lua\n    target: menu\n    append: src/menu.lua\n  \
             - kind: load_sound\n    stream: vo_stream_DLCTest\n    in: [gameplay]\n  \
             - kind: level_asset\n    level: vz\n    type: model\n    name: energy_coil\n    from: pkg\n  \
             - kind: add_level\n    name: dlc01\n    display: The DLC\n    from: pkg\n",
        )
        .unwrap();
        let m = mercs2_quartermaster::discover::open(&ship).unwrap().manifest;
        assert_eq!(linked_groups(&m), vec![vec![0, 2, 3, 4], vec![1]]);

        std::fs::create_dir_all(&ws_dir).unwrap();
        let ws = depot::scan(&ws_dir, None).unwrap();
        let imp = read_shipment(&ws, &ship).unwrap();
        let rows: Vec<(&str, &str, usize)> = imp.rows.iter().map(|r| (r.kind, r.name.as_str(), r.indices.len())).collect();
        assert_eq!(rows, [("fetch_package", "pkg", 4), ("patch_lua", "menu", 1)], "the item is named by its package");
        import(&ws, &imp).unwrap();
        let f = depot::read_item(&ws_dir.join("dlc/pkg")).unwrap();
        assert_eq!(f.contributions, imp.row_contributions(0), "every linked contribution, in manifest order");
        let ws = depot::scan(&ws_dir, None).unwrap();
        let pkg = ws.items.iter().find(|i| i.name == "pkg").unwrap();
        let linked: Vec<&str> = pkg.checks.lint.iter().filter(|d| matches!(d.rule.code, "M0316" | "M0222")).map(|d| d.rule.code).collect();
        assert!(linked.is_empty(), "linked contributions lint clean of the cross-reference rules: {linked:?}");
    }

    #[test]
    fn folder_names_drop_separators_and_leading_dots() {
        assert_eq!(folder_name("vz_layer src/a.yaml", "x"), "vz_layer src_a.yaml");
        assert_eq!(folder_name(" .hidden ", "x"), "hidden");
        assert_eq!(folder_name("", "add_texture"), "add_texture");
    }
}
