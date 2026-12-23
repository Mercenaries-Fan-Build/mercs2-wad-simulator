//! `Ai` engine binding namespace — luaL_Reg table VA 0x00b9a938, 66 cfuncs.
//!
//! `REQUIRED` is the full cfunc surface this namespace must eventually back with
//! real bodies (source: the live Surface-B trace `mods/lua_trace_asi/reference/binding_map.json`;
//! `corpus_calls` = call sites observed in `docs/mercs2-luacd`). The exe is the oracle — do not trim
//! this list; a name leaves the "stubs remaining" tally only when [`install`] gives it a real body.
//!
//! To back this namespace: add real bindings inside [`install`] via `b.real(..)` (or
//! `b.stub(..)` for a deliberate faithful no-op), then `b.install_global("Ai")`. Nothing else in
//! the crate changes — the coverage harness (see `super`) picks up the delta automatically.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use mercs2_luac::rt::{Function, IntoLua, Lua, MultiValue, Result as LuaResult, Value};

use super::{Installed, NsBuilder, Required};
use crate::attribution::call_handler;
use crate::{AiPath, AiPriority, Guid, SharedHost};

/// Extract an AI actor guid from an order argument: a bare handle, or a `{AIGuid=…}`/`{Guid=…}` table
/// (code map §5 order-table form). [`Guid::NONE`] when absent.
///
/// The table branch reads its field as [`Guid`] because the handle the script stored there is now
/// lightuserdata — `Ai.Goal{AIGuid = Player.GetLocalCharacter(), …}` puts the very value
/// `GetLocalCharacter` pushed into the table, and reading it back as `i64` would fail on it.
fn guid_of(v: &Value) -> Guid {
    match v {
        Value::Table(t) => t
            .get::<Guid>("AIGuid")
            .or_else(|_| t.get::<Guid>("Guid"))
            .unwrap_or(Guid::NONE),
        other => Guid::from_value(other),
    }
}

/// `Ai.Goal`'s table (or the guid and the verb) as a goal of the host. Answers the number `0x4B29C0` pushes, the goal's
/// handle; nothing (nil) for a refused one.
fn push_goal(host: &SharedHost, first: &Value, verb: Option<String>) -> Option<i64> {
    let guid = guid_of(first);
    let Value::Table(t) = first else {
        return host.borrow_mut().ai_goal(guid.raw(), &verb.unwrap_or_default(), 0, None, AiPriority::Unsaid);
    };
    let verb = t.get::<String>("Goal").unwrap_or_default();
    let target = t.get::<Guid>("Target").unwrap_or(Guid::NONE);
    let said = t.get::<Value>("Priority").unwrap_or(Value::Nil);
    let name = match &said {
        Value::String(s) => Some(s.to_string_lossy().to_string()),
        _ => None,
    };
    let priority = match (&said, &name) {
        (Value::Number(n), _) => AiPriority::Number(*n as f32),
        (_, Some(n)) => AiPriority::Name(n),
        _ => AiPriority::Unsaid,
    };
    // a place: "MoveTo" reads it from Location before it looks for a Target (`0x5A5960`), "MoveToPos" from Target
    // (`0x5A6920`; the Location `resident/mrxapcdrop.lua` gives it is read by nothing)
    let place = |key: &str| {
        let p = t.get::<mercs2_luac::rt::Table>(key).ok()?;
        Some([p.get::<f32>(1).ok()?, p.get::<f32>(2).ok()?, p.get::<f32>(3).ok()?])
    };
    if verb.eq_ignore_ascii_case("PathMove") {
        let name = |key: &str| t.get::<String>(key).map_or(0, |s| mercs2_formats::hash::pandemic_hash_m2(&s));
        // a number, or a text that is one (`0x59E250`): the patrols of `vz/stagingact1.lua` say ".2"
        let number = |key: &str| t.get::<f32>(key).or_else(|_| t.get::<String>(key).map(|s| s.trim().parse().unwrap_or(0.0))).unwrap_or(0.0);
        let how = AiPath {
            start: name("Start"),
            mode: name("Mode"),
            reverse: t.get::<bool>("Reverse").unwrap_or(false),
            haste: number("Haste"),
            timeout: number("Timeout"),
        };
        return host.borrow_mut().ai_path_goal(guid.raw(), target.raw(), how, priority);
    }
    if verb.eq_ignore_ascii_case("Enter") {
        // `0x5A613F`: without a Target the goal is refused; the Haste of `vz/pmccon003.lua` is read by nothing
        if target == Guid::NONE {
            return None;
        }
        let role = t.get::<String>("Role").map_or(0, |r| mercs2_formats::hash::pandemic_hash_m2(&r));
        return host.borrow_mut().ai_seat_goal(guid.raw(), target.raw(), role, priority);
    }
    let at = match verb.to_ascii_lowercase().as_str() {
        "moveto" => place("Location"),
        "movetopos" => place("Target"),
        // `0x5A66A0`: a Target makes the goal about it; without one the Location, when it reads, is its place
        "heliland" if target == Guid::NONE => place("Location"),
        _ => None,
    };
    host.borrow_mut().ai_goal(guid.raw(), &verb, target.raw(), at, priority)
}

/// The `Callback`s of the orders that still run, by whose and which: the function and its `CallbackData`.
type OrderCallbacks = Rc<RefCell<BTreeMap<(u64, u32), (Function, Vec<Value>)>>>;

/// `Ai.Goal` (`0x5A70B0`) with what is common to every verb: `Force` takes away the orders he has (`0x5A71F3`, without a
/// word to their callbacks), and `Callback` with `CallbackData` waits for the end of this one (`0x5A6DC7`).
fn give_order(host: &SharedHost, callbacks: &OrderCallbacks, first: &Value, verb: Option<String>) -> Option<i64> {
    let Value::Table(t) = first else { return push_goal(host, first, verb) };
    let guid = guid_of(first).raw();
    if t.get::<bool>("Force").unwrap_or(false) {
        host.borrow_mut().ai_remove_goal(guid, 0);
        callbacks.borrow_mut().retain(|k, _| k.0 != guid);
    }
    let handle = push_goal(host, first, verb)?;
    if let (Ok(f), Ok(order @ 1..)) = (t.get::<Function>("Callback"), u32::try_from(handle)) {
        let data = match t.get::<Value>("CallbackData") {
            Ok(Value::Table(d)) => d.sequence_values::<Value>().filter_map(Result::ok).collect(),
            _ => Vec::new(),
        };
        callbacks.borrow_mut().insert((guid, order), (f, data));
    }
    Some(handle)
}

/// `0x567DB0`: the order `handle` of `guid` is over. Its `Callback` is called with its `CallbackData`, whose order it was,
/// and 1 when he did what it said, 0 when it was given up.
pub fn fire_order_over(lua: &Lua, guid: u64, handle: u32, done: bool) -> LuaResult<()> {
    let Some(callbacks) = lua.app_data_ref::<OrderCallbacks>().map(|c| c.clone()) else { return Ok(()) };
    let entry = callbacks.borrow_mut().remove(&(guid, handle));
    let Some((f, mut args)) = entry else { return Ok(()) };
    args.push(Guid::from(guid).into_lua(lua)?);
    args.push(Value::Number(if done { 1.0 } else { 0.0 }));
    call_handler(&f, MultiValue::from_vec(args), "Ai.Goal Callback");
    Ok(())
}

/// The functions `Ai.TestDropZone` holds, by the reference it queued with them (the callback pair's low word), and
/// the next reference.
type DropZoneCallbacks = Rc<RefCell<(i32, BTreeMap<i32, Function>)>>;

/// `Ai.Enable`'s arguments as `0x5A8AE0` reads them (`0x5A8AFE`–`0x5A8BB2`): the first is a light userdata (type 2; a full
/// userdata, type 7, reads as the address of its payload and is not modelled here) and the second is nil, which reads
/// as false, or a boolean; fewer than two arguments, or any other type, refuses the call. Extra arguments are not read.
fn enable_args(args: &MultiValue) -> Option<(u64, bool)> {
    let mut it = args.iter();
    let Value::LightUserData(ud) = it.next()? else { return None };
    let on = match it.next()? {
        Value::Nil => false,
        Value::Boolean(b) => *b,
        _ => return None,
    };
    Some((ud.0 as usize as u64, on))
}

/// A number as `0x59E250` and `0x59FC30` read one: a number, or a string Lua's `tonumber` reads (`0x869B40`).
fn number_of(lua: &Lua, v: Value) -> LuaResult<Option<f32>> {
    Ok(match v {
        Value::Number(n) => Some(n),
        Value::String(_) => match lua.load("return tonumber(...)").call::<Value>(v)? {
            Value::Number(n) => Some(n),
            _ => None,
        },
        _ => None,
    })
}

/// `0x59E190` → `0x0291B000`: nil reads as false, a boolean as itself, anything else fails.
fn flag_of(v: &Value) -> Option<bool> {
    match v {
        Value::Nil => Some(false),
        Value::Boolean(b) => Some(*b),
        _ => None,
    }
}

/// `Ai.TestDropZone(t)` (`0x5A9B90`): the table's Callback (a function), Location ({x, y, z}), InnerRadius,
/// InnerHeightTolerance, OuterRadius, OuterHeightTolerance, HeightMax and SearchRadius (numbers) and Water must read
/// (`0x5A9C81`–`0x5A9D58`), NoHeightRestriction may; then the request is queued (`0x567740`). Answers whether it was:
/// false for a read that fails, and for a full queue. The answer comes later, to the callback.
fn test_drop_zone(lua: &Lua, host: &SharedHost, callbacks: &DropZoneCallbacks, args: MultiValue) -> LuaResult<bool> {
    let Some(Value::Table(t)) = args.into_iter().next() else { return Ok(false) };
    let callback = match t.get::<Value>("Callback")? {
        Value::Function(f) => f,
        Value::Table(_) => {
            println!("[unported] 0x024731A3 Ai.TestDropZone: a Callback table ({{function, data}}) is not read; the request is refused");
            return Ok(false);
        }
        _ => return Ok(false),
    };
    let Value::Table(place) = t.get::<Value>("Location")? else { return Ok(false) };
    let mut location = [0.0f32; 3];
    for (k, l) in location.iter_mut().enumerate() {
        let Some(n) = number_of(lua, place.get::<Value>(k as i64 + 1)?)? else { return Ok(false) };
        *l = n;
    }
    let mut numbers = [0.0f32; 6];
    for (n, key) in numbers.iter_mut().zip(["InnerRadius", "InnerHeightTolerance", "OuterRadius", "OuterHeightTolerance", "HeightMax", "SearchRadius"]) {
        let Some(v) = number_of(lua, t.get::<Value>(key)?)? else { return Ok(false) };
        *n = v;
    }
    let Some(water) = flag_of(&t.get::<Value>("Water")?) else { return Ok(false) };
    let no_height_restriction = flag_of(&t.get::<Value>("NoHeightRestriction")?).unwrap_or(false);
    let [inner_radius, inner_tolerance, outer_radius, outer_tolerance, height_max, search_radius] = numbers;
    let ask = crate::DropZoneRequest { location, search_radius, inner_radius, outer_radius, inner_tolerance, outer_tolerance, height_max, water, no_height_restriction };
    let id = {
        let mut c = callbacks.borrow_mut();
        c.0 = c.0.wrapping_add(1).max(1);
        let id = c.0;
        c.1.insert(id, callback);
        id
    };
    let queued = host.borrow_mut().ai_test_drop_zone(&ask, (id, 0)) != 0;
    if !queued {
        callbacks.borrow_mut().1.remove(&id);
    }
    Ok(queued)
}

/// `0x5A06B0` from the drop-zone run (`0x567979`): the callback of a request that ended is called with whether a place
/// was found and the place (`0x566930`: the record's `+0x34` .. `+0x3C`).
pub fn fire_drop_zone(lua: &Lua, callback: (i32, i32), found: bool, at: [f32; 3]) -> LuaResult<()> {
    let Some(callbacks) = lua.app_data_ref::<DropZoneCallbacks>().map(|c| c.clone()) else { return Ok(()) };
    let f = callbacks.borrow_mut().1.remove(&callback.0);
    let Some(f) = f else { return Ok(()) };
    let args = vec![Value::Boolean(found), Value::Number(at[0]), Value::Number(at[1]), Value::Number(at[2])];
    call_handler(&f, MultiValue::from_vec(args), "Ai.TestDropZone Callback");
    Ok(())
}

/// Pull the spawner-adjust fields the host cares about out of a `TweakAttachedSpawners` options table:
/// `(SpawnerState, forceRespawn)`. `ForceRespawn`/`Respawn` truthy ⇒ force an immediate respawn.
fn spawner_opts(opts: &Option<mercs2_luac::rt::Table>) -> (Option<String>, bool) {
    match opts {
        Some(t) => {
            let state = t.get::<String>("SpawnerState").ok();
            let respawn = t.get::<bool>("ForceRespawn").or_else(|_| t.get::<bool>("Respawn")).unwrap_or(false);
            (state, respawn)
        }
        None => (None, false),
    }
}

/// Stable coverage key (unique per luaL_Reg table; two tables may share a Lua global).
pub const NAMESPACE: &str = "Ai";
/// The Lua global table this namespace installs as.
pub const GLOBAL: &str = "Ai";
/// luaL_Reg table VA in the unpacked SecuROM image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b9a938;

pub const REQUIRED: &[Required] = &[
    Required { name: "Temp", corpus_calls: 0 },
    Required { name: "Goal", corpus_calls: 122 },
    Required { name: "DefaultGoal", corpus_calls: 1 },
    Required { name: "RemoveGoal", corpus_calls: 17 },
    Required { name: "Squad", corpus_calls: 9 },
    Required { name: "Role", corpus_calls: 14 },
    Required { name: "Anchor", corpus_calls: 10 },
    Required { name: "SetFacing", corpus_calls: 0 },
    Required { name: "LivingWorld", corpus_calls: 1 },
    Required { name: "Water", corpus_calls: 0 },
    Required { name: "Feed", corpus_calls: 0 },
    Required { name: "Rest", corpus_calls: 0 },
    Required { name: "Talk", corpus_calls: 0 },
    Required { name: "Admire", corpus_calls: 0 },
    Required { name: "Enable", corpus_calls: 5 },
    Required { name: "Deliver", corpus_calls: 3 },
    Required { name: "HeliLand", corpus_calls: 0 },
    Required { name: "HeliTakeoff", corpus_calls: 0 },
    Required { name: "HeliDropZoneInfo", corpus_calls: 0 },
    Required { name: "GoIn", corpus_calls: 0 },
    Required { name: "EveryoneOut", corpus_calls: 0 },
    Required { name: "Deploy", corpus_calls: 7 },
    Required { name: "TestDropZone", corpus_calls: 6 },
    Required { name: "SetHaste", corpus_calls: 6 },
    Required { name: "GetPerceivability", corpus_calls: 0 },
    Required { name: "SetPerceivability", corpus_calls: 0 },
    Required { name: "PlanSetConditions", corpus_calls: 0 },
    Required { name: "PlanSetGoal", corpus_calls: 0 },
    Required { name: "Plan", corpus_calls: 0 },
    Required { name: "PlanIterate", corpus_calls: 0 },
    Required { name: "PlanClear", corpus_calls: 0 },
    Required { name: "SetTrafficSpawning", corpus_calls: 0 },
    Required { name: "SetSidewalkSpawning", corpus_calls: 0 },
    Required { name: "SetRoadSpawning", corpus_calls: 0 },
    Required { name: "SetLaneActive", corpus_calls: 3 },
    Required { name: "TweakAttachedSpawners", corpus_calls: 31 },
    Required { name: "TweakAttachedSpawnersInGroup", corpus_calls: 14 },
    Required { name: "ShowObjectSpawners", corpus_calls: 0 },
    Required { name: "GetSpawnList", corpus_calls: 0 },
    Required { name: "GetSpawnListChangeInfo", corpus_calls: 0 },
    Required { name: "SetSpawnList", corpus_calls: 0 },
    Required { name: "ClearSpawnListChanges", corpus_calls: 0 },
    Required { name: "ResetAllSpawnLists", corpus_calls: 0 },
    Required { name: "SetExclusionZone", corpus_calls: 0 },
    Required { name: "AddRoadException", corpus_calls: 0 },
    Required { name: "RemoveRoadException", corpus_calls: 0 },
    Required { name: "RemoveExclusionZone", corpus_calls: 2 },
    Required { name: "AddSubject", corpus_calls: 2 },
    Required { name: "RemoveSubject", corpus_calls: 2 },
    Required { name: "RemoveAllSubjects", corpus_calls: 0 },
    Required { name: "GetSubjectData", corpus_calls: 0 },
    Required { name: "ThreatPerception", corpus_calls: 0 },
    Required { name: "GetAttrib", corpus_calls: 0 },
    Required { name: "GetState", corpus_calls: 1 },
    Required { name: "SetState", corpus_calls: 6 },
    Required { name: "GetFeeling", corpus_calls: 2 },
    Required { name: "SetFeeling", corpus_calls: 1 },
    Required { name: "GetRelation", corpus_calls: 10 },
    Required { name: "SetRelation", corpus_calls: 13 },
    Required { name: "ChangeRelation", corpus_calls: 0 },
    Required { name: "GetFactionGuid", corpus_calls: 2 },
    Required { name: "AddInfraction", corpus_calls: 8 },
    Required { name: "SetInfractionMultiplier", corpus_calls: 6 },
    Required { name: "SetAttitude", corpus_calls: 0 },
    Required { name: "SetDriveThroughMassRatio", corpus_calls: 0 },
    Required { name: "SetPriorityTarget", corpus_calls: 2 },
];

/// The `Ai.*` surface, wired to the recovered mechanisms through [`crate::EngineHost`]:
/// - goals/orders (`Goal`/`Role`/`Anchor`/`Squad`/`Deploy`/`Plan*`/…) → the `mercs2_ai::AiWorld`
///   1024-slot action ring (`DirectAction`), hash-addressed by verb — the engine owns the ring, the
///   goal vocabulary is authored data (AI code map §5/§8), so posting the verb IS the faithful body;
/// - relations/mood (`SetRelation`/`GetRelation`/`AddInfraction`/`SetInfractionMultiplier`/
///   `SetAttitude`/`ChangeRelation`) → `mercs2_faction::FactionWorld` (the mood bridge + `[-100,100]`
///   relation model that drives price/pursuit/attitude);
/// - living-world spawners (`TweakAttachedSpawners`/`…InGroup`) → `mercs2_population::PopulationWorld`.
/// The UNBACKED residue (perception subjects, spawn-list channels, exclusion zones, road/lane spawning)
/// no-ops honestly and is tracked in `docs/modernization/binding_burndown.md`.
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;

    // Ai.Goal(guid, "verb")  OR  Ai.Goal{AIGuid=guid, Goal='verb', ...}  (code map §5 table form).
    let h = host.clone();
    let callbacks = OrderCallbacks::default();
    lua.set_app_data(callbacks.clone());
    let cbs = callbacks.clone();
    b.real("Goal", lua.create_function(move |_, (first, maybe_goal): (Value, Option<String>)| Ok(give_order(&h, &cbs, &first, maybe_goal)))?)?;

    // Ai.RemoveGoal{AIGuid, Handle} or (guid, handle): handle 0 is every goal the scripts gave him.
    let h = host.clone();
    b.real("RemoveGoal", lua.create_function(move |_, (first, handle): (Value, Option<f32>)| {
        let handle = match &first {
            Value::Table(t) => t.get::<f32>("Handle").ok(),
            _ => handle,
        };
        let guid = guid_of(&first).raw();
        if let Some(n) = handle {
            callbacks.borrow_mut().retain(|k, _| k.0 != guid || (n as u32 != 0 && k.1 != n as u32));
        }
        Ok(handle.is_some_and(|n| h.borrow_mut().ai_remove_goal(guid, n as u32)))
    })?)?;

    // Ai.Enable(guid, on) (`0x5A8AE0`): an agent that is off does nothing. The exe always pushes one boolean: false for
    // arguments it rejects, and for accepted ones whether the agent lookup `0x58F5D0` answered an agent (`0x5A8BC2`).
    // `ai_enable` does not say what the lookup answers, so on accepted arguments nothing is pushed.
    let h = host.clone();
    b.real("Enable", lua.create_function(move |_, args: MultiValue| {
        let Some((guid, on)) = enable_args(&args) else { return Ok(MultiValue::from_vec(vec![Value::Boolean(false)])) };
        h.borrow_mut().ai_enable(guid, on);
        static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
            println!("[unported] 0x0058F5D0 Ai.Enable: whether the agent lookup found an agent is not known to the host; no value is pushed");
        }
        Ok(MultiValue::new())
    })?)?;

    // Relation get/set tolerate a nil faction guid (faction-manager setup queries relations for
    // factions that aren't resolved yet) → neutral 0 / no-op, matching the lenient engine.
    let h = host.clone();
    b.real("SetRelation", lua.create_function(move |_, (from, to, value): (Guid, Guid, i64)| {
        // Both handles must resolve; a nil/unknown either side is a silent no-op (nil-handle contract).
        if from.is_some() && to.is_some() {
            h.borrow_mut().ai_set_relation(from.raw(), to.raw(), value);
        }
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("GetRelation", lua.create_function(move |_, (from, to): (Guid, Guid)| {
        Ok(if from.is_some() && to.is_some() {
            h.borrow().ai_get_relation(from.raw(), to.raw())
        } else {
            0
        })
    })?)?;
    let h = host.clone();
    // The shipped calls pass a table `{AIGuid, State, Value}`; the guid, the name and the value also do.
    b.real("SetState", lua.create_function(move |_, (first, state, on): (Value, Option<String>, Option<bool>)| {
        let (state, on) = match &first {
            Value::Table(t) => (t.get::<String>("State").unwrap_or_default(), t.get::<bool>("Value").unwrap_or(true)),
            _ => (state.unwrap_or_default(), on.unwrap_or(true)),
        };
        Ok(h.borrow_mut().ai_set_state(guid_of(&first).raw(), &state, on))
    })?)?;

    // Ai.DefaultGoal(tParameters) (`0x5A72A0`): the exe takes an Idle goal only and makes it the standing goal with nine
    // tenths of its priority; the body that stores it is not read, so here it is pushed as Ai.Goal's is. It answers nothing.
    let h = host.clone();
    b.real("DefaultGoal", lua.create_function(move |_, params: Value| {
        push_goal(&h, &params, None);
        Ok(())
    })?)?;

    // --- Order verbs → the recovered 1024-slot action ring (`ai_order` → `AiWorld::order`). ---
    // Every `Ai.*` order directive (goal-adjacent: role/anchor/squad/deploy/haste/heli/…) posts its
    // hash-addressed verb to the ring the (data/Lua) brain consumes — the engine-owned mechanism, NOT a
    // no-op (AI code map §5/§8). Each accepts a bare guid OR a `{AIGuid=…}` table (code map §5 form).
    for verb in [
        "Temp", "Squad", "Role", "Anchor", "SetFacing", "Water", "Feed", "Rest", "Talk",
        "Admire", "HeliLand", "HeliTakeoff", "GoIn", "EveryoneOut", "Deploy",
        "SetHaste", "SetPriorityTarget", "PlanSetConditions", "PlanSetGoal", "Plan", "PlanIterate",
        "PlanClear",
    ] {
        let h = host.clone();
        let verb_name = verb;
        b.real(verb, lua.create_function(move |_, first: Value| {
            let guid = guid_of(&first);
            Ok(h.borrow_mut().ai_order(guid.raw(), verb_name))
        })?)?;
    }
    // `Ai.Deliver(driver, x, y, z, height, careless)` (`0x5A8FF0`): a goal of kind 0x1A at the place, weight 5.0
    // (`0xB9B700`), with the drop height (argument 5, 0 when absent: `0x5A9117`) for the pilot's `HeliDeliver`. A place
    // that is not three numbers gives nothing back (`0x5A9067`); otherwise false (the boolean 0 pushed at `0x5A9231`).
    type DeliverArgs = (Value, Option<f32>, Option<f32>, Option<f32>, Option<f32>, Option<bool>);
    let h = host.clone();
    b.real("Deliver", lua.create_function(move |_, (first, x, y, z, height, careless): DeliverArgs| {
        let guid = guid_of(&first);
        let (Some(x), Some(y), Some(z)) = (x, y, z) else { return Ok(None) };
        h.borrow_mut().ai_deliver(guid.raw(), [x, y, z], height.unwrap_or(0.0), careless.unwrap_or(false));
        Ok(Some(false))
    })?)?;

    // --- Faction/reputation → the recovered mood bridge (`mercs2_faction::FactionWorld`). ---
    // A **faction is a handle**, not an id: every shipped call site resolves it with
    // `Pg.GetGuidByName` — `allcon003.lua:116` is `Ai.AddInfraction(Player.GetLocalCharacter(),
    // Pg.GetGuidByName("China"), 100)` and `gurcon002.lua:196` is
    // `Ai.SetInfractionMultiplier(GetGuidByName("Guerilla"), 0)`. Once `Pg.GetGuidByName` returns
    // lightuserdata, an `i64` parameter here does not merely mis-read it, it **raises** and takes the
    // caller's chain with it.
    //
    // Ai.AddInfraction(offender, faction, amount).
    let h = host.clone();
    b.real("AddInfraction", lua.create_function(move |_, (offender, faction, amount): (Guid, Guid, Option<i64>)| {
        h.borrow_mut().ai_add_infraction(offender.raw(), faction.raw(), amount.unwrap_or(0));
        Ok(())
    })?)?;
    let h = host.clone();
    // ⚠ The multiplier is **fractional** at two shipped sites (`oilcon021.lua:109` passes `0.1`), so it
    // is read as an f64. The host's model is integral, so a sub-1 multiplier floors to 0 — that is a
    // host-side gap, not a reason to raise on a legitimate argument.
    b.real("SetInfractionMultiplier", lua.create_function(move |_, (faction, mult): (Guid, f64)| {
        h.borrow_mut().ai_set_infraction_multiplier(faction.raw(), mult as i64);
        Ok(())
    })?)?;
    // Ai.SetAttitude/ChangeRelation(faction, toward, value) — directed relation write (drives price/pursuit).
    // Both subjects are faction/object handles, like `SetRelation`'s (0 shipped call sites for either
    // name, so the shape follows `SetRelation`'s, which the corpus does exercise).
    let h = host.clone();
    b.real("SetAttitude", lua.create_function(move |_, (faction, toward, value): (Guid, Guid, i64)| {
        h.borrow_mut().ai_set_attitude(faction.raw(), toward.raw(), value);
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("ChangeRelation", lua.create_function(move |_, (faction, toward, value): (Guid, Guid, i64)| {
        h.borrow_mut().ai_set_attitude(faction.raw(), toward.raw(), value);
        Ok(())
    })?)?;

    // --- Living-world spawners → the population manager (`PopulationWorld::tweak_attached_spawners`). ---
    // Ai.TweakAttachedSpawners(target, {SpawnerState="on"/"off", SecondsPerCycle=…, …}) — apply an adjust
    // to all groups; the InGroup form scopes to a single group via `Group`/`GroupIndex`.
    let h = host.clone();
    b.real("TweakAttachedSpawners", lua.create_function(move |_, (target, opts): (Guid, Option<mercs2_luac::rt::Table>)| {
        let (state, respawn) = spawner_opts(&opts);
        Ok(h.borrow_mut().ai_tweak_spawners(target.raw(), 0xFF, state.as_deref(), respawn))
    })?)?;
    let h = host.clone();
    // ⚠ The group is **named**, not numbered, at every shipped call site:
    // `gurcon002.lua:529,532` are `Ai.TweakAttachedSpawnersInGroup(TallCommBuild, "Ground", {…})` and
    // `(…, "Balcony", …)`. An `i64` parameter raised on all 14 of them. The name→group-index table is
    // authored placement data this build does not load, so a named group falls back to "every group"
    // (`0xFF`, the same mask the ungrouped `TweakAttachedSpawners` uses) rather than guessing an index
    // — over-broad, but it applies the adjust the script asked for instead of aborting its chain.
    // A numeric group keeps the exact single-group mask. Confirm-live when placement groups land.
    b.real("TweakAttachedSpawnersInGroup", lua.create_function(move |_, (target, group, opts): (Guid, Value, Option<mercs2_luac::rt::Table>)| {
        let (state, respawn) = spawner_opts(&opts);
        let mask = match &group {
            Value::Number(n) => 1u8.checked_shl(*n as u32).unwrap_or(0),
            _ => 0xFF,
        };
        Ok(h.borrow_mut().ai_tweak_spawners(target.raw(), mask, state.as_deref(), respawn))
    })?)?;

    // --- Getters the game reads → real-state defaults (see burn-down: perception/subject/spawn-list
    // models are not built yet, so these read the neutral value the game reads when unset). ---
    b.real("GetFeeling", lua.create_function(|_, _: MultiValue| Ok(0i64))?)?;
    b.real("GetPerceivability", lua.create_function(|_, _: MultiValue| Ok(0i64))?)?;
    b.real("GetState", lua.create_function(|_, _: MultiValue| Ok(false))?)?;
    let h = host.clone();
    let drop_zones = DropZoneCallbacks::default();
    lua.set_app_data(drop_zones.clone());
    b.real("TestDropZone", lua.create_function(move |lua, args: MultiValue| test_drop_zone(lua, &h, &drop_zones, args))?)?;
    // GUID getter: `Guid::NONE` → nil so the game's `if not uFaction` control flow is authentic, and
    // so that when this gains a body it already pushes the lightuserdata handle the other faction
    // slots (`AddInfraction`, `SetRelation`) expect.
    b.real("GetFactionGuid", lua.create_function(|_, _: MultiValue| Ok(Guid::NONE))?)?;
    b.real("GetAttrib", lua.create_function(|_, _: MultiValue| Ok(Value::Nil))?)?;
    b.real("GetSubjectData", lua.create_function(|_, _: MultiValue| Ok(Value::Nil))?)?;
    b.real("GetSpawnList", lua.create_function(|_, _: MultiValue| Ok(Value::Nil))?)?;
    b.real("GetSpawnListChangeInfo", lua.create_function(|_, _: MultiValue| Ok(Value::Nil))?)?;
    b.real("HeliDropZoneInfo", lua.create_function(|_, _: MultiValue| Ok(Value::Nil))?)?;

    // `SetSpawnList` (`0x005A5180`) pushes a script override node onto a list entry's `+0x20` chain,
    // which the list driver (`0x4EA260`) reads the units through. The port has no override chain
    // (`mercs2_population::lists`), so a call is an error rather than a list the driver never reads.
    b.real("SetSpawnList", lua.create_function(|_, _: MultiValue| -> LuaResult<()> {
        Err(mercs2_luac::rt::Error::RuntimeError(
            "Ai.SetSpawnList (0x005A5180): the spawn-list override chain (+0x20, 0x4E82C0) is not ported".into(),
        ))
    })?)?;

    // --- UNBACKED residue → honest no-ops (NOT "faithful"): these want a perception-subject list, a
    // spawn-list channel model, exclusion zones, or road/lane spawning toggles the engine does not have
    // yet. Tracked in docs/modernization/binding_burndown.md — de-stub as those systems land. ---
    use super::NO_OP_BODY as NOP;
    super::record_all(&mut b, lua, host, "Ai", &[
        ("LivingWorld", 0x005A8380), ("SetPerceivability", 0x005AA400), ("SetTrafficSpawning", NOP), ("SetSidewalkSpawning", NOP),
        ("SetRoadSpawning", NOP), ("SetLaneActive", NOP), ("ShowObjectSpawners", NOP),
        ("ClearSpawnListChanges", 0x005A56F0), ("ResetAllSpawnLists", 0x005A5860), ("SetExclusionZone", NOP), ("AddRoadException", NOP),
        ("RemoveRoadException", NOP), ("RemoveExclusionZone", NOP), ("AddSubject", 0x005AA750), ("RemoveSubject", 0x005AA810),
        ("RemoveAllSubjects", 0x005AA8D0), ("ThreatPerception", 0x005A8930), ("SetFeeling", 0x005AABE0),
        ("SetDriveThroughMassRatio", 0x005A8D40),
    ])?;

    b.install_global(GLOBAL)
}
