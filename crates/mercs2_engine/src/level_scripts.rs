//! What a level's scripts say about its layers (`docs/modernization/workshop_pages/level_editor.md`),
//! read from the bytecode the mounted archives hold, so any level answers, with or without a decompile.
//!
//! * **Literals** ([`LevelScripts::sites`]): each script and line whose code names a layer.
//! * **Targets** ([`LevelScripts::targets`]): a job's and an outpost's layer slots. A slot's name can be
//!   built while the script runs (`"vz_State_GurJob002_" .. n`), so these come from running the function
//!   that gives them: a job's `LoadAssets`, whose `_AddTarget` calls are recorded, and an outpost's
//!   `GetOutpostConfig`.
//! * **Missions** ([`LevelScripts::missions`]): the rows of `tMissionData`.
//! * **Story switches** ([`LevelScripts::switches`]): what each mission of a flow script's
//!   `GetOriginalFlowData` marks for removal and addition when it completes, read by running its
//!   `fConseq` with a `MrxLayerManager` that records the marks.
//!
//! A mod's script runs here too. It runs in a [`Sandbox`]: no file, no process, and a bound on how many
//! instructions it may run.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::num::NonZeroU32;

use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_formats::lua_literals::{self, Literals};
use mercs2_formats::script_meta::deps_of;
use mercs2_formats::scripts_block::container_info;
use mercs2_formats::types::{TYPE_HASH_SCRIPT, TYPE_ID_SCRIPT};

use crate::asset::AssetSource;
use crate::facecast::script_luaq;
use crate::layers::MasterLayers;
use crate::script::mercs2_luac::rt::{Function, Lua, Table, Value};

/// The environment a script's chunk runs in: its own globals, over the standard functions that only
/// compute, over a stand-in for anything else that takes any use and does nothing. Nothing here may lead
/// to the real globals, a file or a process: `getfenv`, `setfenv`, `require`, `package`, `debug`, `io`,
/// `os`, and everything that loads code are stand-ins.
///
/// Beside it, a function that makes a task: a stand-in whose `_AddTarget` records its arguments, and the
/// list of them; and one that readies the environment for a flow's `fConseq`: from then on a stand-in
/// called with functions calls them, a few deep, as the engine calls a callback; `MrxLayerManager`
/// records each layer marked or added, and calls what `ProcessMarkedLayers` is given; and
/// `MrxUtil.GetCharacterIdentity` gives no hero, which a flow reads as Mattias.
const STAND_INS: &str = r##"
local PURE, PROXY = {}, {}
for _, k in ipairs({
  "assert", "error", "getmetatable", "ipairs", "math", "next", "pairs", "pcall", "rawequal", "rawget",
  "rawset", "select", "setmetatable", "string", "table", "tonumber", "tostring", "type", "unpack", "xpcall",
}) do
  PURE[k] = _G[k]
end
local function proxy() return setmetatable({}, PROXY) end
PROXY.__index = function(p, k)
  local s = proxy()
  rawset(p, k, s)
  return s
end
local follow, depth = false, 0
PROXY.__call = function(_, ...)
  if follow and depth < 4 then
    depth = depth + 1
    for i = 1, select("#", ...) do
      local a = select(i, ...)
      if type(a) == "function" then pcall(a) end
    end
    depth = depth - 1
  end
  return proxy()
end
local env = {import = function() end, inherit = function() end, print = function() end}
env._G = env
setmetatable(env, {__index = function(e, k)
  local v = PURE[k]
  if v == nil then
    v = proxy()
    rawset(e, k, v)
  end
  return v
end})
local function task()
  local targets = {}
  local t = proxy()
  rawset(t, "_AddTarget", function(_, target, layer)
    targets[#targets + 1] = type(target) == "table" and target or {sTarget = target, sTargetLayer = layer}
  end)
  return t, targets
end
local function flow()
  follow = true
  local log = {}
  local function note(op)
    return function(x)
      if type(x) == "string" then
        log[#log + 1] = {op, x}
      elseif type(x) == "table" then
        for _, n in ipairs(x) do
          if type(n) == "string" then log[#log + 1] = {op, n} end
        end
      end
      return proxy()
    end
  end
  local lm = setmetatable({}, PROXY)
  rawset(lm, "MarkForRemoval", note("remove"))
  rawset(lm, "MarkForAddition", note("add"))
  rawset(lm, "Add", note("add"))
  rawset(lm, "ProcessMarkedLayers", function(cb, ...)
    if type(cb) == "function" then pcall(cb, ...) end
  end)
  rawset(env, "MrxLayerManager", lm)
  local util = setmetatable({}, PROXY)
  rawset(util, "GetCharacterIdentity", function() return nil end)
  rawset(env, "MrxUtil", util)
  return log
end
return env, task, flow
"##;

/// How many instructions a script may run. Retail's longest, by far, is a main chunk that builds data.
const INSTRUCTIONS: NonZeroU32 = NonZeroU32::new(20_000_000).unwrap();

/// A script's main chunk, run with stand-ins for the engine and every other module.
pub(crate) struct Sandbox {
    env: Table,
    task: Function,
    flow: Function,
}

impl Sandbox {
    /// Run the main chunk of the bytecode `luaq`.
    pub(crate) fn run(luaq: &[u8]) -> Result<Sandbox, String> {
        let lua = Lua::new().map_err(|e| e.to_string())?;
        let (env, task, flow): (Table, Function, Function) = lua.load(STAND_INS).set_name("@sandbox").call(()).map_err(|e| e.to_string())?;
        lua.limit_instructions(INSTRUCTIONS);
        lua.load(luaq).set_name("@script").set_environment(env.clone()).exec().map_err(|e| e.to_string())?;
        Ok(Sandbox { env, task, flow })
    }

    /// The global `name` the chunk set to a table of its own, or `None` when it set none.
    pub(crate) fn table(&self, name: &str) -> Result<Option<Table>, String> {
        match self.env.raw_get::<Value>(name).map_err(|e| format!("{name}: {e}"))? {
            Value::Nil => Ok(None),
            v => own_table(name, v).map(Some),
        }
    }

    /// The function the chunk defines as the global `name`.
    fn function(&self, name: &str) -> Result<Option<Function>, String> {
        match self.env.raw_get::<Value>(name).map_err(|e| format!("{name}: {e}"))? {
            Value::Function(f) => Ok(Some(f)),
            _ => Ok(None),
        }
    }
}

/// A table the script built itself. A stand-in is what another module would have given.
fn own_table(what: &str, v: Value) -> Result<Table, String> {
    match v {
        Value::Table(t) if t.get_metatable().is_some() => Err(format!("{what} comes from another module, which is not run")),
        Value::Table(t) => Ok(t),
        v => Err(format!("{what} is a {}, not a table", v.type_name())),
    }
}

/// The strings of a list the script built itself.
pub(crate) fn names(what: &str, t: &Table) -> Result<Vec<String>, String> {
    t.sequence_values::<String>().collect::<Result<_, _>>().map_err(|e| format!("{what}: {e}"))
}

/// A place in a script.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Site {
    pub script: String,
    /// The source line, as the chunk's line info gives it; `None` when that is stripped.
    pub line: Option<u32>,
}

/// One script of the mounted stack.
#[derive(Clone, Debug)]
pub struct Script {
    pub name: String,
    /// The modules it inherits from, as written.
    pub inherits: Vec<String>,
    pub literals: Literals,
    luaq: Vec<u8>,
}

impl Script {
    /// Read the script called `name` from its bytecode.
    pub fn read(name: &str, luaq: Vec<u8>) -> Result<Script, String> {
        let inherits = deps_of(&luaq)?.into_iter().filter(|d| d.inherit).map(|d| d.name).collect();
        Ok(Script { name: name.to_string(), inherits, literals: lua_literals::read(&luaq)?, luaq })
    }

    /// The layers it loads, as a level's master script.
    pub fn master(&self) -> Result<MasterLayers, String> {
        MasterLayers::read(&self.luaq)
    }
}

/// One target of a job, or the one building of an outpost, with the layers its script binds to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub script: String,
    /// `sTarget`, or an outpost's `sOutpostBldg`.
    pub name: String,
    /// Each field whose name ends in `Layer`, and the layer it names, as written.
    pub slots: BTreeMap<String, String>,
}

/// A row of `tMissionData`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mission {
    pub id: String,
    /// `tLayers`, as written.
    pub layers: Option<Vec<String>>,
}

impl Mission {
    /// The layers the mission loads: its own list, or the one named for it (`mrxmissionflow.lua`,
    /// `tMissionConfig.tLayers or {"Vz_State_" .. sMissionName}`).
    pub fn layers(&self) -> Vec<String> {
        self.layers.clone().unwrap_or_else(|| vec![format!("Vz_State_{}", self.id)])
    }
}

/// What a mission of a flow script marks when it completes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Switch {
    pub script: String,
    pub mission: String,
    /// The layers marked for removal and for addition, in the order marked, as written.
    pub removed: Vec<String>,
    pub added: Vec<String>,
    /// Why its `fConseq` stopped, when it did; the marks are those made before.
    pub stopped: Option<String>,
}

/// What was read, and every script that did not read, with why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found<T> {
    pub found: Vec<T>,
    pub failed: Vec<(String, String)>,
}

impl<T> Default for Found<T> {
    fn default() -> Self {
        Found { found: Vec::new(), failed: Vec::new() }
    }
}

/// The scripts of a mounted stack.
#[derive(Clone, Debug, Default)]
pub struct LevelScripts {
    /// By lower-case name.
    scripts: BTreeMap<String, Script>,
    /// Each script that did not read, by name or hash, and why.
    pub failed: Vec<(String, String)>,
}

impl LevelScripts {
    /// Every script of the mounted stack. It reads each script's block: run it on a worker.
    pub fn read(assets: &mut AssetSource) -> Result<LevelScripts, String> {
        let mut hashes = BTreeSet::new();
        for path in assets.paths() {
            let wad = crate::wad::open(path)?;
            hashes.extend(crate::wad::aset_entries(&wad).iter().filter(|e| e.type_id == TYPE_ID_SCRIPT).map(|e| e.asset_hash));
        }
        let mut out = LevelScripts::default();
        for hash in hashes {
            let c = assets.resolve(TYPE_HASH_SCRIPT, hash).ok_or_else(|| format!("script 0x{hash:08X}: no container"))?;
            let script = container_info(&c).map_err(|e| format!("INFO: {e}")).and_then(|i| Script::read(&i.name, script_luaq(&c)?));
            match script {
                Ok(s) => out.add(s),
                Err(e) => out.failed.push((format!("0x{hash:08X}"), e)),
            }
        }
        Ok(out)
    }

    pub fn add(&mut self, script: Script) {
        self.scripts.insert(script.name.to_ascii_lowercase(), script);
    }

    pub fn get(&self, name: &str) -> Option<&Script> {
        self.scripts.get(&name.to_ascii_lowercase())
    }

    pub fn iter(&self) -> impl Iterator<Item = &Script> {
        self.scripts.values()
    }

    /// Whether `script` inherits from `base`, directly or through others.
    pub fn inherits(&self, script: &Script, base: &str) -> bool {
        let mut todo: Vec<&str> = script.inherits.iter().map(String::as_str).collect();
        let mut seen = BTreeSet::new();
        while let Some(name) = todo.pop() {
            if name.eq_ignore_ascii_case(base) {
                return true;
            }
            if seen.insert(name.to_ascii_lowercase()) {
                todo.extend(self.get(name).into_iter().flat_map(|s| s.inherits.iter().map(String::as_str)));
            }
        }
        false
    }

    /// Every place a script's code holds a string of hash `h`, for each `h` of `hashes`.
    pub fn sites(&self, hashes: &BTreeSet<u32>) -> HashMap<u32, Vec<Site>> {
        let mut out: HashMap<u32, Vec<Site>> = HashMap::new();
        for s in self.iter() {
            for (text, lines) in &s.literals.strings {
                let hash = pandemic_hash_m2(text);
                if !hashes.contains(&hash) {
                    continue;
                }
                let sites = out.entry(hash).or_default();
                if lines.is_empty() {
                    sites.push(Site { script: s.name.clone(), line: None });
                }
                sites.extend(lines.iter().map(|&l| Site { script: s.name.clone(), line: Some(l) }));
            }
        }
        for sites in out.values_mut() {
            sites.sort();
            sites.dedup();
        }
        out
    }

    /// The string a script's code holds for each of `hashes`, as written.
    pub fn names(&self, hashes: &BTreeSet<u32>) -> HashMap<u32, String> {
        let mut out = HashMap::new();
        for text in self.iter().flat_map(|s| s.literals.strings.keys()) {
            let hash = pandemic_hash_m2(text);
            if hashes.contains(&hash) {
                out.entry(hash).or_insert_with(|| text.clone());
            }
        }
        out
    }

    /// Every job's and outpost's targets.
    pub fn targets(&self) -> Found<Target> {
        let mut out = Found::default();
        for s in self.iter() {
            let read = if self.inherits(s, "MrxTaskJob") {
                job_targets(s)
            } else if self.inherits(s, "MrxTaskContractOutpost") {
                outpost_targets(s)
            } else {
                continue;
            };
            match read {
                Ok(t) => out.found.extend(t),
                Err(e) => out.failed.push((s.name.clone(), e)),
            }
        }
        out
    }

    /// Every mission that switches layers when it completes, of every script that inherits
    /// `MrxMissionFlow` and has a `GetOriginalFlowData`, by mission.
    pub fn switches(&self) -> Found<Switch> {
        let mut out = Found::default();
        for s in self.iter().filter(|s| self.inherits(s, "MrxMissionFlow")) {
            match switches(s) {
                Ok(m) => out.found.extend(m),
                Err(e) => out.failed.push((s.name.clone(), e)),
            }
        }
        out.found.sort_by(|a, b| a.mission.cmp(&b.mission));
        out
    }

    /// The rows of `tMissionData`, in every script that sets it.
    pub fn missions(&self) -> Found<Mission> {
        let mut out = Found::default();
        for s in self.iter().filter(|s| s.literals.globals.contains("tMissionData")) {
            match missions(s) {
                Ok(m) => out.found.extend(m),
                Err(e) => out.failed.push((s.name.clone(), e)),
            }
        }
        out
    }
}

fn job_targets(s: &Script) -> Result<Vec<Target>, String> {
    let sandbox = Sandbox::run(&s.luaq)?;
    let Some(load) = sandbox.function("LoadAssets")? else { return Ok(Vec::new()) };
    let (task, targets): (Table, Table) = sandbox.task.call(()).map_err(|e| e.to_string())?;
    load.call::<()>((task, Value::Nil)).map_err(|e| format!("LoadAssets: {e}"))?;
    targets
        .sequence_values::<Value>()
        .map(|t| target(s, "sTarget", &own_table("a target", t.map_err(|e| e.to_string())?)?))
        .collect()
}

fn outpost_targets(s: &Script) -> Result<Vec<Target>, String> {
    let sandbox = Sandbox::run(&s.luaq)?;
    let Some(config) = sandbox.function("GetOutpostConfig")? else { return Ok(Vec::new()) };
    let (task, _): (Table, Table) = sandbox.task.call(()).map_err(|e| e.to_string())?;
    let config: Value = config.call(task).map_err(|e| format!("GetOutpostConfig: {e}"))?;
    Ok(vec![target(s, "sOutpostBldg", &own_table("the outpost's config", config)?)?])
}

fn target(s: &Script, name: &str, t: &Table) -> Result<Target, String> {
    let text = |key: &str, v: Value| match v {
        Value::String(s) => Ok(s.to_string_lossy()),
        v => Err(format!("{key} is a {}, not a string", v.type_name())),
    };
    let mut slots = BTreeMap::new();
    for pair in t.pairs::<Value, Value>() {
        let (k, v) = pair.map_err(|e| e.to_string())?;
        let Some(k) = k.as_str().filter(|k| k.ends_with("Layer")) else { continue };
        slots.insert(k.clone(), text(&k, v)?);
    }
    let of = text(name, t.raw_get(name).map_err(|e| e.to_string())?)?;
    Ok(Target { script: s.name.clone(), name: of, slots })
}

fn switches(s: &Script) -> Result<Vec<Switch>, String> {
    let sandbox = Sandbox::run(&s.luaq)?;
    let Some(get) = sandbox.function("GetOriginalFlowData")? else { return Ok(Vec::new()) };
    let log: Table = sandbox.flow.call(()).map_err(|e| e.to_string())?;
    let data = own_table("GetOriginalFlowData()", get.call::<Value>(()).map_err(|e| format!("GetOriginalFlowData: {e}"))?)?;
    let mut out = Vec::new();
    for pair in data.pairs::<String, Value>() {
        let (mission, row) = pair.map_err(|e| format!("GetOriginalFlowData(): {e}"))?;
        let Value::Function(conseq) = own_table(&mission, row)?.raw_get::<Value>("fConseq").map_err(|e| format!("{mission}: {e}"))? else {
            continue;
        };
        let from = log.len();
        let stopped = conseq.call::<()>(()).err().map(|e| e.to_string());
        let (mut removed, mut added) = (Vec::new(), Vec::new());
        for i in from + 1..=log.len() {
            let mark: Table = log.raw_get(i).map_err(|e| e.to_string())?;
            let (op, name): (String, String) = (mark.raw_get(1).map_err(|e| e.to_string())?, mark.raw_get(2).map_err(|e| e.to_string())?);
            if op == "remove" { &mut removed } else { &mut added }.push(name);
        }
        if !removed.is_empty() || !added.is_empty() || stopped.is_some() {
            out.push(Switch { script: s.name.clone(), mission, removed, added, stopped });
        }
    }
    Ok(out)
}

fn missions(s: &Script) -> Result<Vec<Mission>, String> {
    let sandbox = Sandbox::run(&s.luaq)?;
    let rows = sandbox.table("tMissionData")?.ok_or("tMissionData is nil after the main chunk")?;
    let mut out = Vec::new();
    for pair in rows.pairs::<String, Value>() {
        let (id, row) = pair.map_err(|e| format!("tMissionData: {e}"))?;
        let layers = match own_table(&id, row)?.raw_get::<Value>("tLayers").map_err(|e| format!("{id}: {e}"))? {
            Value::Nil => None,
            v => Some(names(&id, &own_table(&format!("{id}.tLayers"), v)?)?),
        };
        out.push(Mission { id, layers });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::mercs2_luac::compile;

    fn scripts(of: &[(&str, &str)]) -> LevelScripts {
        let mut out = LevelScripts::default();
        for (name, src) in of {
            out.add(Script::read(name, compile(src, name).unwrap()).unwrap());
        }
        out
    }

    const JOB: &str = "inherit('MrxTaskJob')";

    /// A flow's `fConseq` marks reach the recorder, through a callback, a list and `ProcessMarkedLayers`.
    #[test]
    fn a_flows_switches_are_what_its_missions_mark() {
        let s = scripts(&[
            ("mrxmissionflow", ""),
            (
                "flow",
                "inherit('MrxMissionFlow')\n\
                 function GetOriginalFlowData()\n\
                 local who = MrxUtil.GetCharacterIdentity(Player.GetPrimaryCharacter())\n\
                 local letter = who and string.upper(string.sub(who, 1, 1))\n\
                 return {\n\
                 A = {fConseq = function()\n\
                   local function c() MrxLayerManager.MarkForAddition({'l_b', 'l_c'}) MrxLayerManager.ProcessMarkedLayers(function() MrxLayerManager.MarkForRemoval('l_d') end) end\n\
                   MrxLayerManager.MarkForRemoval('l_a')\n\
                   MrxState.Exit(MrxState.STATE_WAITFORGAME, c)\n\
                 end},\n\
                 B = {fConseq = function() Hud.Show() end},\n\
                 C = {fConseq = function() MrxLayerManager.MarkForRemoval('l_e') error('stop') end},\n\
                 }\n\
                 end",
            ),
        ]);
        let got = s.switches();
        assert!(got.failed.is_empty(), "{:?}", got.failed);
        let rows: Vec<_> = got.found.iter().map(|w| (w.mission.as_str(), w.removed.clone(), w.added.clone(), w.stopped.is_some())).collect();
        assert_eq!(
            rows,
            [
                ("A", vec!["l_a".to_string(), "l_d".to_string()], vec!["l_b".to_string(), "l_c".to_string()], false),
                ("C", vec!["l_e".to_string()], vec![], true),
            ]
        );
    }

    #[test]
    fn a_script_inherits_through_others() {
        let s = scripts(&[("mrxtaskjobverifyset", JOB), ("gurjob002", "inherit('MrxTaskJobVerifySet')"), ("other", "import('MrxTaskJob')")]);
        assert!(s.inherits(s.get("GurJob002").unwrap(), "MrxTaskJob"));
        assert!(!s.inherits(s.get("other").unwrap(), "MrxTaskJob"));
    }

    #[test]
    fn two_scripts_that_inherit_each_other_do_not_hang() {
        let s = scripts(&[("a", "inherit('b')"), ("b", "inherit('a')")]);
        assert!(!s.inherits(s.get("a").unwrap(), "c"));
    }

    #[test]
    fn a_jobs_slots_are_its_targets_fields_named_layer() {
        let s = scripts(&[
            ("set", JOB),
            (
                "job",
                "inherit('set')\nfunction LoadAssets(self, t)\n\
                 for i = 1, 2 do\nlocal n = string.format('%02d', i)\n\
                 self:_AddTarget({sTarget = 'T_' .. n, sStagingLayer = 'vz_' .. n .. '_staging', vNearVoSequence = 'vo'})\nend\n\
                 set.LoadAssets(self, t)\nend",
            ),
        ]);
        let t = s.targets();
        assert!(t.failed.is_empty(), "{:?}", t.failed);
        let got: Vec<_> = t.found.iter().map(|t| (t.name.as_str(), t.slots["sStagingLayer"].as_str(), t.slots.len())).collect();
        assert_eq!(got, [("T_01", "vz_01_staging", 1), ("T_02", "vz_02_staging", 1)]);
    }

    /// `MrxTaskJob._AddTarget(self, sTarget, sTargetLayer)`.
    #[test]
    fn a_job_can_add_a_target_by_name_and_layer() {
        let s = scripts(&[("job", "inherit('MrxTaskJob')\nfunction LoadAssets(self) self:_AddTarget('T', 'vz_t') self:_AddTarget('U') end")]);
        let t = s.targets().found;
        assert_eq!((t[0].name.as_str(), t[0].slots["sTargetLayer"].as_str()), ("T", "vz_t"));
        assert!(t[1].slots.is_empty());
    }

    #[test]
    fn an_outposts_slots_are_its_configs() {
        let s = scripts(&[(
            "con",
            "inherit('MrxTaskContractOutpost')\nfunction GetOutpostConfig() return {sOutpostBldg = 'B', sCapturedLayer = 'vz_c', nRusherQuota = 1} end",
        )]);
        let t = s.targets().found;
        assert_eq!((t[0].name.as_str(), t[0].slots["sCapturedLayer"].as_str(), t[0].slots.len()), ("B", "vz_c", 1));
    }

    #[test]
    fn a_job_that_does_not_run_is_reported_and_the_rest_are_read() {
        let s = scripts(&[
            ("bad", "inherit('MrxTaskJob')\nfunction LoadAssets(self) error('no') end"),
            ("far", "inherit('MrxTaskJob')\nfunction LoadAssets(self) self:_AddTarget({sTarget = 'T', sStagingLayer = MrxData.s}) end"),
            ("long", "inherit('MrxTaskJob')\nfunction LoadAssets(self) while true do end end"),
            ("good", "inherit('MrxTaskJob')\nfunction LoadAssets(self) self:_AddTarget({sTarget = 'T'}) end"),
        ]);
        let t = s.targets();
        assert_eq!(t.found.len(), 1);
        let failed: Vec<_> = t.failed.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(failed, ["bad", "far", "long"]);
        assert!(t.failed[1].1.contains("sStagingLayer"), "{:?}", t.failed[1]);
        assert!(t.failed[2].1.contains("limit"), "{:?}", t.failed[2]);
    }

    #[test]
    fn a_missions_layers_are_its_own_or_the_one_named_for_it() {
        let s = scripts(&[("wifmissiondata", "tMissionData = {B = {tLayers = {'x', 'y'}}, A = {sModuleName = 'A'}}"), ("other", "x = WifMissionData.tMissionData")]);
        let m = s.missions();
        assert!(m.failed.is_empty(), "{:?}", m.failed);
        assert_eq!(m.found.iter().map(Mission::layers).collect::<Vec<_>>(), [vec!["Vz_State_A"], vec!["x", "y"]]);
    }

    #[test]
    fn a_site_is_each_line_that_names_a_layer_in_any_case() {
        let s = scripts(&[("one", "local a = 'Vz_A'\nf('other')\ng('vz_a')"), ("two", "f('VZ_A')")]);
        let h = pandemic_hash_m2("vz_a");
        let at = |s: &str, l| Site { script: s.into(), line: Some(l) };
        assert_eq!(s.sites(&BTreeSet::from([h]))[&h], [at("one", 1), at("one", 3), at("two", 1)]);
        assert_eq!(pandemic_hash_m2(&s.names(&BTreeSet::from([h]))[&h]), h);
    }
}
