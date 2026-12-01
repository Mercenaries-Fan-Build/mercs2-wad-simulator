//! A level's placement layers: what each one holds, which of them are on, and who switches each
//! (`docs/modernization/workshop_pages/level_editor.md`).
//!
//! A row ([`LayerRow`]) is read from the layer's container, with its entities resolved as the world's
//! activation does ([`PlacedCatalog`]). Which layers a level loads is what its master script says: the
//! names in `_tStaticLayers` and `_tDefaultDynamicLayers`, read by running the shipped bytecode's main
//! chunk on the game's Lua VM ([`MasterLayers`]), so any level answers, with or without a decompile.
//! Who switches a layer ([`Lifecycle`]) is what the level's scripts say ([`LevelScripts`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_formats::physical_link::placed_links_in_order;
use mercs2_formats::placement::{entity_classes, placed_names};
use mercs2_formats::types::TYPE_ID_LAYER;
use mercs2_formats::worldentity::{WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH};

use crate::asset::AssetSource;
use crate::level_scripts::{names, LevelScripts, Mission, Sandbox, Target};
use crate::worldutil::{PlacedCatalog, TemplateRecords, LAYER_TYPE_HASH};

/// Where a layer is: the archive that resolves it, and its block there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerHome {
    pub archive: String,
    pub block: u16,
    /// The block's path in that archive.
    pub path: String,
}

impl LayerHome {
    /// The name in the block's path, `blocks\VZ\<name>_P000_Q3.block`.
    fn path_name(&self) -> Option<&str> {
        let file = self.path.rsplit(['\\', '/']).next()?;
        let at = file.to_ascii_lowercase().rfind("_p0")?;
        Some(&file[..at])
    }
}

/// One layer.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerRow {
    /// `pandemic_hash_m2` of its name.
    pub hash: u32,
    /// Its name, where one that hashes to it is known ([`Self::read`], [`name_rows`]).
    pub name: Option<String>,
    pub home: LayerHome,
    pub entities: usize,
    /// Entities with a template (`Transform.Parent`).
    pub templated: usize,
    /// Entities with a model, their own or their template's.
    pub models: usize,
    /// Entities a placed `PhysicalLink` of the layer names as its child.
    pub link_children: usize,
    /// `[min x, min z, max x, max z]` of the entities no placed link carries: a child's `Transform` is
    /// not its position. `None` for a layer with no such entity.
    pub bounds: Option<[f32; 4]>,
    /// The entities' names less their number, and how many have each, most first.
    pub names: Vec<(String, usize)>,
    /// The classes its entities or their templates carry, and how many entities do, most first.
    pub classes: Vec<(String, usize)>,
}

/// Every layer of the archives at `paths`, in mount order, and where it is: the last archive that holds
/// one answers for it.
pub fn homes(paths: &[String]) -> Result<BTreeMap<u32, LayerHome>, String> {
    let mut out = BTreeMap::new();
    for path in paths {
        let at = |e: std::io::Error| format!("{path}: {e}");
        let mut f = std::fs::File::open(path).map_err(at)?;
        let size = f.metadata().map_err(at)?.len();
        let arch = mercs2_formats::ffcs::load_ffcs_archive(&mut f, size).map_err(|e| format!("{path}: {e}"))?;
        let archive = std::path::Path::new(path).file_name().map_or(path.clone(), |n| n.to_string_lossy().into_owned());
        for e in arch.aset.iter().filter(|e| e.type_id == TYPE_ID_LAYER) {
            let block = e.block_index();
            let path = arch.paths.get(block as usize).cloned().unwrap_or_default();
            out.insert(e.asset_hash, LayerHome { archive: archive.clone(), block, path });
        }
    }
    Ok(out)
}

/// Every layer of the mounted stack, by hash. It reads each layer's block: run it on a worker.
pub fn catalog(assets: &mut AssetSource) -> Result<Vec<LayerRow>, String> {
    let c = assets
        .ecs_container(WORLDENTITY_TYPE_HASH, RETAIL_WORLDENTITY_NAME_HASH)?
        .ok_or("worldentity: in no open wad")?;
    let we = WorldEntity::parse(&c).map_err(|e| format!("worldentity: {e}"))?;
    let templates = TemplateRecords::from_worldentity(&we)?;
    let classes = template_classes(&we);
    let mut rows = Vec::new();
    for (hash, home) in homes(assets.paths())? {
        let block = assets.ecs_container(LAYER_TYPE_HASH, hash)?.ok_or_else(|| format!("layer 0x{hash:08X}: no container"))?;
        rows.push(LayerRow::read(hash, home, &block, &templates, &classes)?);
    }
    Ok(rows)
}

/// Name every row that has none by what `name_of` gives for its hash, when that hashes to it.
pub fn name_rows(rows: &mut [LayerRow], name_of: impl Fn(u32) -> Option<String>) {
    for r in rows.iter_mut().filter(|r| r.name.is_none()) {
        r.name = name_of(r.hash).filter(|n| pandemic_hash_m2(n) == r.hash);
    }
}

/// The classes of every key the world's templates name.
pub fn template_classes(we: &WorldEntity) -> HashMap<u32, BTreeSet<String>> {
    let mut out: HashMap<u32, BTreeSet<String>> = HashMap::new();
    for c in &we.components {
        for r in &c.records {
            for &k in &r.keys {
                out.entry(k).or_default().insert(c.class.clone());
            }
        }
    }
    out
}

/// Counted names, most first, and by name where counts are equal.
fn most_first(counts: BTreeMap<String, usize>) -> Vec<(String, usize)> {
    let mut v: Vec<_> = counts.into_iter().collect();
    v.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    v
}

impl LayerRow {
    /// Read layer `hash` from its container `block`. Its name is its block path's, when that hashes to it.
    pub fn read(
        hash: u32,
        home: LayerHome,
        block: &[u8],
        templates: &TemplateRecords,
        template_classes: &HashMap<u32, BTreeSet<String>>,
    ) -> Result<LayerRow, String> {
        let at = |e: String| format!("layer 0x{hash:08X}: {e}");
        let mut catalog = PlacedCatalog::default();
        let keys = catalog.add_block(block, templates).map_err(at)?;
        let own = entity_classes(block).map_err(at)?;
        let placed: BTreeSet<u32> = keys.iter().copied().collect();
        let children: BTreeSet<u32> = placed_links_in_order(block).map_err(at)?.into_iter().map(|(_, l)| l.child).collect();
        let entity_names: HashMap<u32, String> = placed_names(block).into_iter().collect();
        let (mut templated, mut models) = (0, 0);
        let (mut names, mut classes) = (BTreeMap::<String, usize>::new(), BTreeMap::<String, usize>::new());
        let mut bounds: Option<[f32; 4]> = None;
        for &k in &keys {
            let o = catalog.get(k).expect("add_block returned the key");
            templated += usize::from(o.parent != 0);
            models += usize::from(o.model.is_some());
            if !children.contains(&k) {
                let (x, z) = (o.pos[0], o.pos[2]);
                let b = bounds.get_or_insert([x, z, x, z]);
                *b = [b[0].min(x), b[1].min(z), b[2].max(x), b[3].max(z)];
            }
            if let Some(n) = entity_names.get(&k) {
                let stem = n.split(" 0x").next().unwrap_or(n).trim_end_matches(|c: char| c.is_ascii_digit() || c == ' ' || c == '_');
                *names.entry(stem.to_string()).or_default() += 1;
            }
            let of: BTreeSet<&str> = own.get(&k).into_iter().chain(template_classes.get(&o.parent)).flatten().map(String::as_str).collect();
            for c in of {
                *classes.entry(c.to_string()).or_default() += 1;
            }
        }
        Ok(LayerRow {
            hash,
            name: home.path_name().filter(|n| pandemic_hash_m2(n) == hash).map(str::to_string),
            home,
            entities: keys.len(),
            templated,
            models,
            link_children: children.intersection(&placed).count(),
            bounds,
            names: most_first(names),
            classes: most_first(classes),
        })
    }
}

/// The layers a level's master script loads.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MasterLayers {
    /// `_tStaticLayers`, as written.
    pub statics: Vec<String>,
    /// `_tDefaultDynamicLayers`, as written; empty when the master declares none.
    pub dynamics: Vec<String>,
}

impl MasterLayers {
    /// Run the main chunk of a master script's bytecode and read its lists. It has the standard functions
    /// that only compute; every other function, module and engine namespace is an inert stand-in (`qm
    /// link` splices a hook that uses them onto a linked master), and a list that is one, or holds one,
    /// is an error. So is a chunk that runs on and on: run it on a worker.
    pub fn read(luaq: &[u8]) -> Result<MasterLayers, String> {
        let master = Sandbox::run(luaq).map_err(|e| format!("master script: {e}"))?;
        let list = |name: &str| master.table(name)?.map(|t| names(name, &t)).transpose();
        Ok(MasterLayers {
            statics: list("_tStaticLayers")?.ok_or("the master script has no _tStaticLayers")?,
            dynamics: list("_tDefaultDynamicLayers")?.unwrap_or_default(),
        })
    }

    /// The layers that stay for the whole level, by hash, of `rows`: `<level>_base`, the statics, and
    /// every layer sharing a block with a static. That last part is INFERRED: three layers of vz's block
    /// 29 that no script requests are live in captures, as if a load of one layer brought its block.
    pub fn resident(&self, level: &str, rows: &[LayerRow]) -> BTreeSet<u32> {
        let statics: BTreeSet<u32> = self.statics.iter().map(|n| pandemic_hash_m2(n)).collect();
        let blocks: BTreeSet<(&str, u16)> =
            rows.iter().filter(|r| statics.contains(&r.hash)).map(|r| (r.home.archive.as_str(), r.home.block)).collect();
        let root = pandemic_hash_m2(&format!("{level}_base"));
        rows.iter().filter(|r| r.hash == root || blocks.contains(&(r.home.archive.as_str(), r.home.block))).map(|r| r.hash).collect()
    }

    /// The layers on at a new game, by hash, of `rows`: [`Self::resident`] and the dynamics.
    pub fn new_game(&self, level: &str, rows: &[LayerRow]) -> BTreeSet<u32> {
        self.with_dynamic(level, rows, &self.dynamics)
    }

    /// The layers on with the dynamic layers `names` (a save's), by hash, of `rows`.
    pub fn with_dynamic<S: AsRef<str>>(&self, level: &str, rows: &[LayerRow], names: &[S]) -> BTreeSet<u32> {
        let named: BTreeSet<u32> = names.iter().map(|n| pandemic_hash_m2(n.as_ref())).collect();
        let mut on = self.resident(level, rows);
        on.extend(rows.iter().map(|r| r.hash).filter(|h| named.contains(h)));
        on
    }
}

/// Who switches a layer. A layer is the first of these that holds of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Lifecycle {
    /// In the master's `_tStaticLayers`.
    Static,
    /// `<level>_base`.
    Root,
    /// In the master's `_tDefaultDynamicLayers`.
    NewGame,
    /// Named by a script that inherits `MrxMissionFlow`.
    Story,
    /// Named by another script, in a job's or an outpost's slot, or a mission's own layer.
    Mission,
    /// Shares a block with a static layer, and nothing above.
    StaticBlock,
    /// None of these. It does not say the layer never loads.
    Unrequested,
}

impl Lifecycle {
    /// The lifecycle of each of `rows`, by hash.
    pub fn of(
        level: &str,
        rows: &[LayerRow],
        master: &MasterLayers,
        scripts: &LevelScripts,
        targets: &[Target],
        missions: &[Mission],
    ) -> HashMap<u32, Lifecycle> {
        let hashes = |names: &[String]| names.iter().map(|n| pandemic_hash_m2(n)).collect::<BTreeSet<_>>();
        let (statics, dynamics) = (hashes(&master.statics), hashes(&master.dynamics));
        let root = pandemic_hash_m2(&format!("{level}_base"));
        let sites = scripts.sites(&rows.iter().map(|r| r.hash).collect());
        let flow = |script: &str| scripts.get(script).is_some_and(|s| scripts.inherits(s, "MrxMissionFlow"));
        let story: BTreeSet<u32> = sites.iter().filter(|(_, s)| s.iter().any(|s| flow(&s.script))).map(|(h, _)| *h).collect();
        let mut mission: BTreeSet<u32> = sites.into_keys().collect();
        mission.extend(targets.iter().flat_map(|t| t.slots.values()).map(|n| pandemic_hash_m2(n)));
        mission.extend(missions.iter().flat_map(Mission::layers).map(|n| pandemic_hash_m2(&n)));
        let resident = master.resident(level, rows);
        rows.iter()
            .map(|r| {
                let of = [
                    (statics.contains(&r.hash), Lifecycle::Static),
                    (r.hash == root, Lifecycle::Root),
                    (dynamics.contains(&r.hash), Lifecycle::NewGame),
                    (story.contains(&r.hash), Lifecycle::Story),
                    (mission.contains(&r.hash), Lifecycle::Mission),
                    (resident.contains(&r.hash), Lifecycle::StaticBlock),
                ];
                (r.hash, of.into_iter().find(|(holds, _)| *holds).map_or(Lifecycle::Unrequested, |(_, l)| l))
            })
            .collect()
    }
}

/// A level's layers, and what its scripts say of them.
#[derive(Clone, Debug)]
pub struct LevelLayers {
    pub level: String,
    pub rows: Vec<LayerRow>,
    pub master: MasterLayers,
    pub scripts: LevelScripts,
    pub targets: Vec<Target>,
    pub missions: Vec<Mission>,
    /// Each script that did not read or run, by name or hash, and why.
    pub failed: Vec<(String, String)>,
}

impl LevelLayers {
    /// Read `level` from the game's shipped archives beside `vz_wad` and the level's own WAD, `own`:
    /// none for the one `vz_wad` holds. An installed `vz-patch.wad` is a mod's and is not read. The rows
    /// of a level with its own WAD are the layers that WAD holds. A layer its block's path does not name
    /// takes a script's string, else what `name_of` gives for its hash. Run it on a worker.
    pub fn read(
        vz_wad: &str,
        level: &str,
        own: Option<&str>,
        name_of: impl Fn(u32) -> Option<String>,
    ) -> Result<LevelLayers, String> {
        let mut assets = AssetSource::shipped(vz_wad, own)?;
        let mut rows = catalog(&mut assets)?;
        if let Some(own) = own {
            let held = homes(&[own.to_string()])?;
            rows.retain(|r| held.contains_key(&r.hash));
        }
        let scripts = LevelScripts::read(&mut assets)?;
        let master = scripts.get(level).ok_or_else(|| format!("level {level}: no script {level} in {:?}", assets.paths()))?.master()?;
        let named = scripts.names(&rows.iter().map(|r| r.hash).collect());
        name_rows(&mut rows, |h| named.get(&h).cloned());
        name_rows(&mut rows, name_of);
        let (targets, missions) = (scripts.targets(), scripts.missions());
        let failed = [scripts.failed.clone(), targets.failed, missions.failed].concat();
        Ok(LevelLayers { level: level.to_string(), rows, master, scripts, targets: targets.found, missions: missions.found, failed })
    }

    /// The lifecycle of each row, by hash.
    pub fn lifecycles(&self) -> HashMap<u32, Lifecycle> {
        Lifecycle::of(&self.level, &self.rows, &self.master, &self.scripts, &self.targets, &self.missions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level_scripts::Script;
    use crate::script::mercs2_luac::compile;

    fn row(name: &str, block: u16) -> LayerRow {
        LayerRow {
            hash: pandemic_hash_m2(name),
            name: Some(name.into()),
            home: LayerHome { archive: "vz.wad".into(), block, path: String::new() },
            entities: 1,
            templated: 0,
            models: 0,
            link_children: 0,
            bounds: None,
            names: Vec::new(),
            classes: Vec::new(),
        }
    }

    fn master(src: &str) -> Result<MasterLayers, String> {
        MasterLayers::read(&compile(src, "@master").unwrap())
    }

    #[test]
    fn a_masters_lists_are_read_from_its_main_chunk() {
        let m = master(
            "import('MrxState')\n_tStaticLayers = {'A_one', 'a_two'}\n_tDefaultDynamicLayers = {'dyn'}\n\
             function Init() MrxState.Enter() end",
        )
        .unwrap();
        assert_eq!(m.statics, ["A_one", "a_two"]);
        assert_eq!(m.dynamics, ["dyn"]);
    }

    #[test]
    fn a_master_with_no_dynamic_list_has_none_and_one_with_no_static_list_is_refused() {
        assert!(master("_tStaticLayers = {}").unwrap().dynamics.is_empty());
        assert!(master("_tDefaultDynamicLayers = {}").unwrap_err().contains("no _tStaticLayers"));
        assert!(master("_tStaticLayers = 5").unwrap_err().contains("not a table"));
    }

    /// `qm link` appends a hook to a linked master's main chunk.
    #[test]
    fn a_main_chunk_that_goes_on_to_use_the_engine_still_gives_its_lists() {
        let m = master("_tStaticLayers = {'a'}\nEvent.Create(Event.Timer, {1}, print)\nlocal g = rawget(_G, 'MrxPlayer')").unwrap();
        assert_eq!(m.statics, ["a"]);
    }

    /// Only this chunk runs, so a list from another module's data would read as empty.
    #[test]
    fn a_list_that_comes_from_another_module_is_refused() {
        assert!(master("_tStaticLayers = MrxData.tLayers").unwrap_err().contains("another module"));
        assert!(master("_tStaticLayers = {MrxData.sLayer}").is_err());
        assert!(master("_tStaticLayers = {'vz_' .. MrxData.sLayer}").is_err());
    }

    /// A mod's master runs here too, so nothing its script can reach may touch the machine.
    #[test]
    fn a_main_chunk_cannot_reach_the_machine() {
        let path = std::env::temp_dir().join(format!("mercs2_layers_reach_{}", std::process::id()));
        assert!(!path.exists(), "{} is left over", path.display());
        let file = path.to_str().unwrap().replace('\\', "/");
        let mut wrote = Vec::new();
        for reach in [
            "io",
            "_G.io",
            "_G._G.io",
            "rawget(_G, 'io')",
            "getmetatable(_G).__index(_G, 'io')",
            "getfenv(0).io",
            "getfenv(pairs).io",
            "require('io')",
            "package.loaded.io",
            "debug.getregistry()._LOADED.io",
            "loadstring('return io')()",
        ] {
            let src = format!("_tStaticLayers = {{}}\npcall(function() local f = ({reach}).open('{file}', 'w') f:write('x') f:close() end)");
            assert!(master(&src).unwrap().statics.is_empty(), "{reach}");
            if path.exists() {
                std::fs::remove_file(&path).unwrap();
                wrote.push(reach);
            }
        }
        assert!(wrote.is_empty(), "wrote a file through {wrote:?}");
    }

    #[test]
    fn a_main_chunk_has_the_functions_that_only_compute() {
        let m = master(
            "_tStaticLayers = {}\nfor i, s in ipairs({'a', 'b'}) do table.insert(_tStaticLayers, string.upper(s) .. math.max(i, 1)) end\n\
             table.insert(_G._tStaticLayers, type(rawget(_G, '_tStaticLayers')))",
        )
        .unwrap();
        assert_eq!(m.statics, ["A1", "B2", "table"]);
    }

    #[test]
    fn a_new_game_is_the_root_the_statics_with_their_block_and_the_dynamics() {
        let m = master("_tStaticLayers = {'L_One'}\n_tDefaultDynamicLayers = {'L_dyn', 'not_in_the_game'}").unwrap();
        let rows = [row("l_one", 29), row("l_mate", 29), row("lvl_base", 3), row("l_dyn", 5), row("l_other", 7)];
        let h = |n: &str| pandemic_hash_m2(n);
        assert_eq!(m.resident("lvl", &rows), BTreeSet::from([h("l_one"), h("l_mate"), h("lvl_base")]));
        assert_eq!(m.new_game("lvl", &rows), BTreeSet::from([h("l_one"), h("l_mate"), h("lvl_base"), h("l_dyn")]));
        assert_eq!(m.with_dynamic("lvl", &rows, &["l_other"]), BTreeSet::from([h("l_one"), h("l_mate"), h("lvl_base"), h("l_other")]));
    }

    #[test]
    fn a_layer_is_named_by_its_block_only_when_the_name_is_its_own() {
        let home = |path: &str| LayerHome { archive: "vz.wad".into(), block: 0, path: path.into() };
        assert_eq!(home(r"blocks\VZ\vz_state_a_P000_Q3.block").path_name(), Some("vz_state_a"));
        assert_eq!(home(r"blocks\VZ\vz_p01_P000_Q3.block").path_name(), Some("vz_p01"));
        assert_eq!(home("odd").path_name(), None);
        let mut rows = [row("vz_one", 1), row("vz_two", 2)];
        rows[0].name = None;
        rows[1].name = None;
        name_rows(&mut rows, |h| Some(if h == pandemic_hash_m2("vz_one") { "not_its_name" } else { "VZ_Two" }.to_string()));
        assert_eq!(rows.map(|r| r.name), [None, Some("VZ_Two".to_string())]);
    }

    #[test]
    fn a_layers_lifecycle_is_the_first_that_holds_of_it() {
        let m = master("_tStaticLayers = {'L_one'}\n_tDefaultDynamicLayers = {'l_dyn'}").unwrap();
        let mut scripts = LevelScripts::default();
        for (name, src) in [
            ("flow", "inherit('MrxMissionFlow')\nMark('l_dyn') Mark('l_story')"),
            ("con", "Add('l_story') Add('l_con') Add('l_one')"),
        ] {
            scripts.add(Script::read(name, compile(src, name).unwrap()).unwrap());
        }
        let target = Target { script: "job".into(), name: "T".into(), slots: BTreeMap::from([("sStagingLayer".into(), "L_slot".into())]) };
        let mission = Mission { id: "PmcCon001".into(), layers: None };
        let rows = [
            ("l_one", 29),
            ("lvl_base", 3),
            ("l_dyn", 5),
            ("l_story", 6),
            ("l_con", 7),
            ("l_slot", 8),
            ("vz_state_pmccon001", 9),
            ("l_mate", 29),
            ("l_none", 10),
        ]
        .map(|(n, b)| row(n, b));
        let of = Lifecycle::of("lvl", &rows, &m, &scripts, &[target], &[mission]);
        use Lifecycle as L;
        let want = [L::Static, L::Root, L::NewGame, L::Story, L::Mission, L::Mission, L::Mission, L::StaticBlock, L::Unrequested];
        assert_eq!(rows.map(|r| of[&r.hash]), want);
    }
}
