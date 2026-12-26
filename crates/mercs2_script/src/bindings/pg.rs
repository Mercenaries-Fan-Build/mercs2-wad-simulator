//! `Pg` engine binding namespace — luaL_Reg table VA 0x00b99328, 80 cfuncs.
//!
//! `REQUIRED` is the full cfunc surface this namespace must eventually back with
//! real bodies (source: the live Surface-B trace `mods/lua_trace_asi/reference/binding_map.json`;
//! `corpus_calls` = call sites observed in `corpus/mercs2-luacd/src`). The exe is the oracle — do not trim
//! this list; a name leaves the "stubs remaining" tally only when [`install`] gives it a real body.
//!
//! To back this namespace: add real bindings inside [`install`] via `b.real(..)` (or
//! `b.stub(..)` for a deliberate faithful no-op), then `b.install_global("Pg")`. Nothing else in
//! the crate changes — the coverage harness (see `super`) picks up the delta automatically.

use mercs2_luac::rt::{FromLua, Lua, MultiValue, Result as LuaResult, Table, Value};

use super::{Installed, NsBuilder, Required};
use crate::{CameraPointArgs, CameraSpawnArgs, Guid, SharedHost, SpawnArgs, SpawnTemplate};

/// `lua_isnumber` + `lua_tonumber` (Lua 5.1: a numeric string converts).
pub(super) fn lua_number(v: Option<&Value>) -> Option<f32> {
    match v? {
        Value::Number(n) => Some(*n),
        Value::String(s) => String::from_utf8(s.as_bytes()).ok()?.trim().parse().ok(),
        _ => None,
    }
}

/// The `Pg.FastCollect*` functions and the classes each asks `0x005D3950` for, in its order: Humans (`0x005D4180`),
/// Buildings (`0x005D45A0`), Tanks (`0x005D3DF0`), Helicopters (`0x005D3A60`), GroundVehicles (`0x005D4030`: 3 then 2),
/// Flying (`0x005D3CA0`: 8 then 4).
const FAST_COLLECT: [(&str, &[i32]); 6] = [
    ("FastCollectHumans", &[1]),
    ("FastCollectBuildings", &[6]),
    ("FastCollectTanks", &[3]),
    ("FastCollectHelicopters", &[4]),
    ("FastCollectGroundVehicles", &[3, 2]),
    ("FastCollectFlying", &[8, 4]),
];

/// One `Pg.FastCollect*` call. `0x0059FC30` reads three numbers from the first argument, else the point is the origin
/// and the next read is still the first argument. `0x0059F780` then reads a number as the radius, else -1.0
/// (`[0x00DFDB5C]`) and the argument stays for the filter.
fn fast_collect(lua: &Lua, host: &SharedHost, classes: &[i32], args: MultiValue) -> LuaResult<Table> {
    let args: Vec<Value> = args.into_iter().collect();
    let num = |i: usize| lua_number(args.get(i));
    let (centre, mut next) = match (num(0), num(1), num(2)) {
        (Some(x), Some(y), Some(z)) => ([x, y, z], 3),
        _ => ([0.0; 3], 0),
    };
    let radius = match num(next) {
        Some(r) => {
            next += 1;
            r
        }
        None => -1.0,
    };
    let filter = match args.get(next) {
        Some(v) => fast_collect_filter(lua, host, v)?,
        None => None,
    };
    let found = host.borrow_mut().objects_of_class_in_sphere(classes, centre, radius, filter.map(|(handle, _)| handle));
    if let Some((handle, true)) = filter {
        host.borrow_mut().object_filter_gc(handle);
    }
    let t = lua.create_table()?;
    for (i, g) in found.into_iter().enumerate() {
        t.set(i + 1, crate::Guid(g))?;
    }
    Ok(t)
}

/// A present fifth argument as `0x02920000` → `0x005F79F0` turns it into an ObjectFilter: `(handle, made here)`, or
/// `None` for a filter that passes everything (the number 0 sets the constant-true override, `+0x22 |= 0xC0`). A filter
/// handle is the script's own; a string, table or guid makes a filter; every other value, and every other number, makes
/// a filter with nothing in it, which matches nothing.
fn fast_collect_filter(lua: &Lua, host: &SharedHost, value: &Value) -> LuaResult<Option<(u64, bool)>> {
    match value {
        Value::Number(n) if *n == 0.0 => return Ok(None),
        Value::String(_) | Value::Table(_) | Value::LightUserData(_) => {
            let params = lua.create_table()?;
            params.set(1, value.clone())?;
            if let Some(f) = super::event::death_filter(&params, 1, host)? {
                return Ok(Some((f.handle, f.owned)));
            }
        }
        _ => {}
    }
    Ok(Some((host.borrow_mut().object_filter_create(), true)))
}

/// A guid argument as `FUN_0059FF50` reads it: a lightuserdata; a full userdata is not modelled.
fn guid_arg(v: Option<&Value>) -> LuaResult<Option<u64>> {
    match v {
        Some(Value::LightUserData(_)) => Ok(Some(Guid::from_value(v.expect("matched")).raw())),
        Some(Value::Other(_, "userdata")) => {
            Err(mercs2_luac::rt::Error::RuntimeError("Pg: a full-userdata guid is not modelled by this host".into()))
        }
        _ => Ok(None),
    }
}

/// Read `Pg.Spawn`'s arguments as `0x5D5D20` does (Xbox `0x82336B70`), with an index that moves only
/// past what it reads: a string template name, else a guid; three numbers of position
/// (`None` without them: the binding pushes nil); an optional number of yaw (0 otherwise); two
/// booleans, each also taking a nil (`FUN_0059F6D0` accepts type 0 or 1), defaulting to false and
/// true; an optional guid.
fn parse_spawn(args: &[Value]) -> LuaResult<Option<SpawnArgs>> {
    let mut i = 0;
    let template = match args.first() {
        Some(Value::String(s)) => {
            i += 1;
            SpawnTemplate::Name(
                String::from_utf8(s.as_bytes()).map_err(|e| mercs2_luac::rt::Error::RuntimeError(format!("Pg.Spawn: template name: {e}")))?,
            )
        }
        // `lua_isstring` takes a number too and converts it with the VM's number format, which is
        // not decoded; no shipped script passes one.
        Some(Value::Number(n)) => {
            return Err(mercs2_luac::rt::Error::RuntimeError(format!("Pg.Spawn: a number template ({n}) is not modelled")))
        }
        v => match guid_arg(v)? {
            Some(g) => {
                i += 1;
                SpawnTemplate::Guid(g)
            }
            None => SpawnTemplate::Guid(0),
        },
    };
    let (Some(x), Some(y), Some(z)) = (lua_number(args.get(i)), lua_number(args.get(i + 1)), lua_number(args.get(i + 2))) else {
        return Ok(None);
    };
    i += 3;
    let yaw = match lua_number(args.get(i)) {
        Some(v) => {
            i += 1;
            v
        }
        None => 0.0,
    };
    let mut flag = |default: bool| match args.get(i) {
        Some(Value::Boolean(b)) => {
            i += 1;
            *b
        }
        Some(Value::Nil) => {
            i += 1;
            false
        }
        _ => default,
    };
    let remove_alpha_animation = flag(false);
    let net = flag(true);
    let collision_source = guid_arg(args.get(i))?.unwrap_or(0);
    Ok(Some(SpawnArgs { template, pos: [x, y, z], yaw, remove_alpha_animation, net, collision_source }))
}

/// `Pg.SpawnFromCamera`'s arguments as `0x5D6010` reads them (defaults in [`CameraSpawnArgs`]): a template (a
/// string, or a handle as `Pg.Spawn`'s), then four optional numbers and booleans, each with its default when absent or
/// nil, then the character handle.
fn parse_spawn_from_camera(args: &[Value]) -> LuaResult<CameraSpawnArgs> {
    let mut i = 0;
    let template = match args.first() {
        Some(Value::String(s)) => {
            i += 1;
            SpawnTemplate::Name(
                String::from_utf8(s.as_bytes()).map_err(|e| mercs2_luac::rt::Error::RuntimeError(format!("Pg.SpawnFromCamera: template name: {e}")))?,
            )
        }
        Some(Value::Number(n)) => {
            return Err(mercs2_luac::rt::Error::RuntimeError(format!("Pg.SpawnFromCamera: a number template ({n}) is not modelled")))
        }
        v => match guid_arg(v)? {
            Some(g) => {
                i += 1;
                SpawnTemplate::Guid(g)
            }
            None => SpawnTemplate::Guid(0),
        },
    };
    let distance = optional_number(args, &mut i, 10.0);
    let altitude = optional_number(args, &mut i, 1.0);
    let placement = optional_flag(args, &mut i, false);
    let character = guid_arg(args.get(i))?.unwrap_or(0);
    i += 1;
    let remove_alpha_animation = optional_flag(args, &mut i, false);
    let net = optional_flag(args, &mut i, true);
    Ok(CameraSpawnArgs { template, distance, altitude, placement, character, remove_alpha_animation, net })
}

/// `Pg.FindPointFromCamera`'s arguments as `0x5D68E0` reads them (defaults in [`CameraPointArgs`]).
fn parse_find_point_from_camera(args: &[Value]) -> LuaResult<CameraPointArgs> {
    let mut i = 0;
    let distance = optional_number(args, &mut i, 10.0);
    let altitude = optional_number(args, &mut i, 1.0);
    let radius = optional_number(args, &mut i, -1.0);
    let handle = guid_arg(args.get(i))?.unwrap_or(0);
    i += 1;
    let angle = optional_number(args, &mut i, 0.0);
    Ok(CameraPointArgs { distance, altitude, radius, handle, angle })
}

/// An optional number at `*i` (advancing it when present), else `default`.
fn optional_number(args: &[Value], i: &mut usize, default: f32) -> f32 {
    match lua_number(args.get(*i)) {
        Some(v) => {
            *i += 1;
            v
        }
        None => default,
    }
}

/// An optional boolean at `*i` (a nil takes false, as `FUN_0059F6D0` does), else `default`.
fn optional_flag(args: &[Value], i: &mut usize, default: bool) -> bool {
    match args.get(*i) {
        Some(Value::Boolean(b)) => {
            *i += 1;
            *b
        }
        Some(Value::Nil) => {
            *i += 1;
            false
        }
        _ => default,
    }
}

/// Stable coverage key (unique per luaL_Reg table; two tables may share a Lua global).
pub const NAMESPACE: &str = "Pg";
/// The Lua global table this namespace installs as.
pub const GLOBAL: &str = "Pg";
/// luaL_Reg table VA in the unpacked SecuROM image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b99328;

pub const REQUIRED: &[Required] = &[
    Required { name: "LoadingStaticLayers", corpus_calls: 2 },
    Required { name: "GetLoadingStaticLayers", corpus_calls: 1 },
    Required { name: "IsStaticLayer", corpus_calls: 3 },
    Required { name: "UnloadingStaticLayers", corpus_calls: 6 },
    Required { name: "GetUnloadingStaticLayers", corpus_calls: 3 },
    Required { name: "ResetSingletonDone", corpus_calls: 5 },
    Required { name: "LoadLayer", corpus_calls: 1 },
    Required { name: "UnloadLayer", corpus_calls: 2 },
    Required { name: "ReloadLayer", corpus_calls: 1 },
    Required { name: "AssetExists", corpus_calls: 1 },
    Required { name: "LoadAsset", corpus_calls: 36 },
    Required { name: "UnloadAsset", corpus_calls: 31 },
    Required { name: "ReloadAsset", corpus_calls: 0 },
    Required { name: "Spawn", corpus_calls: 130 },
    Required { name: "SpawnRelative", corpus_calls: 0 },
    Required { name: "SpawnFromCamera", corpus_calls: 13 },
    Required { name: "GetGuidByName", corpus_calls: 1240 },
    Required { name: "GetAllGuidsByName", corpus_calls: 0 },
    Required { name: "GetObjectsInArea", corpus_calls: 17 },
    Required { name: "GetAwakeObjects", corpus_calls: 2 },
    Required { name: "GetAllLandingZones", corpus_calls: 2 },
    Required { name: "FastCollectHelicopters", corpus_calls: 1 },
    Required { name: "FastCollectJets", corpus_calls: 0 },
    Required { name: "FastCollectFlying", corpus_calls: 1 },
    Required { name: "FastCollectTanks", corpus_calls: 3 },
    Required { name: "FastCollectCars", corpus_calls: 0 },
    Required { name: "FastCollectGroundVehicles", corpus_calls: 6 },
    Required { name: "FastCollectGroundVehiclesExceptTanks", corpus_calls: 0 },
    Required { name: "FastCollectHumans", corpus_calls: 11 },
    Required { name: "FastCollectBoats", corpus_calls: 0 },
    Required { name: "FastCollectUsables", corpus_calls: 0 },
    Required { name: "FastCollectProps", corpus_calls: 0 },
    Required { name: "FastCollectBuildings", corpus_calls: 4 },
    Required { name: "SpawnPlayer", corpus_calls: 0 },
    Required { name: "SpawnPlayerAdvanced", corpus_calls: 0 },
    Required { name: "AddContextAction", corpus_calls: 27 },
    Required { name: "RemoveContextAction", corpus_calls: 32 },
    Required { name: "FindPointFromCamera", corpus_calls: 48 },
    Required { name: "IsPointInBoundary", corpus_calls: 4 },
    Required { name: "GetLineRegionPoints", corpus_calls: 2 },
    Required { name: "SetBoundaryRadius", corpus_calls: 1 },
    Required { name: "GetBoundaryRadius", corpus_calls: 0 },
    Required { name: "SetWarningRadius", corpus_calls: 0 },
    Required { name: "GetWarningRadius", corpus_calls: 0 },
    Required { name: "GetTetherDiameterStart", corpus_calls: 2 },
    Required { name: "GetTetherDiameterEnd", corpus_calls: 0 },
    Required { name: "Rumble", corpus_calls: 5 },
    Required { name: "EnableRoad", corpus_calls: 0 },
    Required { name: "EnableIntersection", corpus_calls: 2 },
    Required { name: "SaveGame", corpus_calls: 3 },
    Required { name: "LoadGame", corpus_calls: 2 },
    Required { name: "ContractActivated", corpus_calls: 1 },
    Required { name: "ContractCancelled", corpus_calls: 1 },
    Required { name: "ContractCompleted", corpus_calls: 1 },
    Required { name: "LoadIsRetry", corpus_calls: 10 },
    Required { name: "GetDistantSpawnPointOnPath", corpus_calls: 3 },
    Required { name: "AchievementIsGranted", corpus_calls: 1 },
    Required { name: "AchievementAddCount", corpus_calls: 2 },
    Required { name: "LockPursuit", corpus_calls: 1 },
    Required { name: "ClearPursuitLock", corpus_calls: 1 },
    Required { name: "SetPursuit", corpus_calls: 1 },
    Required { name: "SetPursuitSeconds", corpus_calls: 1 },
    Required { name: "AdjustPursuitLevel", corpus_calls: 0 },
    Required { name: "AdjustPursuitTimer", corpus_calls: 0 },
    Required { name: "GetPursuitState", corpus_calls: 1 },
    Required { name: "RestrictAllPursuit", corpus_calls: 0 },
    Required { name: "RestrictPursuitFaction", corpus_calls: 0 },
    Required { name: "RestrictPursuitType", corpus_calls: 0 },
    Required { name: "SetMaxPursuitLevel", corpus_calls: 0 },
    Required { name: "SetMaxPursuitTime", corpus_calls: 0 },
    Required { name: "SetPursuitLevelTimes", corpus_calls: 1 },
    Required { name: "ClearPursuitRestrictions", corpus_calls: 1 },
    Required { name: "TweakPursuitParam", corpus_calls: 0 },
    Required { name: "SetCustomPursuit", corpus_calls: 3 },
    Required { name: "ClearCustomPursuit", corpus_calls: 2 },
    Required { name: "StartHeliWaveSpawner", corpus_calls: 1 },
    Required { name: "StopHeliWaveSpawner", corpus_calls: 1 },
    Required { name: "SetSkirmishTable", corpus_calls: 0 },
    Required { name: "AddSkirmishTemplate", corpus_calls: 0 },
    Required { name: "SetGlobalSkirmishState", corpus_calls: 0 },
];

/// Boot slice: `Pg.GetGuidByName` (name → runtime GUID; 0 → Lua `nil` so the game's `if not uGuid`
/// is authentic) and `Pg.Spawn` (the bottom-out of `MrxUtil.SpawnActor`). The rest of the `Pg` world
/// surface (regions, homing projectiles, heli waves, skirmish tables) is for later systems — note the
/// dev/asset-dump bindings that share the `Pg` global live in `pg_world` (table 0x00b99e28).
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;

    let h = host.clone();
    b.real(
        "GetGuidByName",
        // `0x5D3220` (Xbox `0x82334398`, PS3 `0x54EFA0`) reads arg 1 twice into one key: its name hash
        // (`FUN_0059FB00`; a string or a number, and 0 for "" and every other type, which fails the
        // read), else its value as a guid (`FUN_0059FF50`). That key probes the `Name` hash index
        // (`0xDF6BD8`), so a handle is looked up as if it were a name hash, not resolved to itself.
        // A key the index does not hold, or an argument neither reader takes, pushes nil.
        //
        // The handle arm is reached by shipped code: `mrxbunkerbuster.lua:31` (`:21` in the decompile)
        // passes its inherited `uDeliveryVehicle` where every sibling passes `sDeliveryVehicle`.
        lua.create_function(move |lua, args: MultiValue| {
            let args: Vec<Value> = args.into_iter().collect();
            let guid = match args.first() {
                Some(name @ (Value::String(_) | Value::Number(_))) => {
                    let name = String::from_lua(name.clone(), lua)?;
                    if name.is_empty() { 0 } else { h.borrow_mut().guid_by_name(&name) }
                }
                arg => match guid_arg(arg)? {
                    Some(raw) => {
                        let key = u32::try_from(raw).map_err(|_| {
                            mercs2_luac::rt::Error::RuntimeError(format!(
                                "Pg.GetGuidByName: handle {raw:#x} does not fit the 32-bit name index key"
                            ))
                        })?;
                        let guids = h.borrow().guids();
                        let owner = guids.borrow().key_by_name_hash(key);
                        owner.map_or(0, u64::from)
                    }
                    None => 0,
                },
            };
            // A handle crosses as lightuserdata (retail tag 2); 0 stays nil (`crate::guid`).
            Ok::<Guid, mercs2_luac::rt::Error>(Guid(guid))
        })?,
    )?;

    let h = host.clone();
    // Pg.Spawn(template | guid, x, y, z, [yaw], [arg6], [arg7], [arg8]) -> guid | nil
    b.real(
        "Spawn",
        lua.create_function(move |_, args: MultiValue| {
            let args: Vec<Value> = args.into_iter().collect();
            let guid = match parse_spawn(&args)? {
                Some(spawn) => h.borrow_mut().pg_spawn(&spawn).map_err(mercs2_luac::rt::Error::RuntimeError)?,
                None => 0,
            };
            Ok::<Guid, mercs2_luac::rt::Error>(Guid(guid))
        })?,
    )?;

    // ===== Static-layer state queries (mrxlayermanager reads these as booleans). =====
    // No static-layer streaming state on the host yet → faithful "nothing loading / not static" so the
    // layer manager's add/remove guards run authentically instead of hitting a nil.
    // `Pg.AssetExists(name, type)` → true: the level's layers/assets exist (else MrxLayerManager culls
    // every layer as "does not exist" and the world never streams in).
    b.real("AssetExists", lua.create_function(|_, _: MultiValue| Ok(true))?)?;

    // The static-layer teardown flag (`[0x1175F58]`) and the layer record's static bit.
    let h = host.clone();
    b.real("UnloadingStaticLayers", lua.create_function(move |_, on: Option<bool>| {
        h.borrow_mut().set_unloading_static_layers(on.unwrap_or(false));
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("GetUnloadingStaticLayers", lua.create_function(move |_, _: MultiValue| Ok(h.borrow().unloading_static_layers()))?)?;
    let h = host.clone();
    b.real("IsStaticLayer", lua.create_function(move |_, layer: String| Ok(h.borrow().is_static_layer(&layer)))?)?;
    // `Pg.LoadingStaticLayers` / `GetLoadingStaticLayers` stay a fixed false below: their flag's role
    // in the layer load is not decoded (`mrxtask.lua:312-315` only saves and restores it).

    for name in [
        "LoadingStaticLayers",
        "GetLoadingStaticLayers",
        "AchievementIsGranted",
    ] {
        b.real(name, lua.create_function(|_, _: MultiValue| Ok(false))?)?;
    }
    // `Pg.LoadIsRetry` (`0x5D7E70`): the save manager's `+0xC3D`, which every `Pg.LoadGame` writes.
    let h = host.clone();
    b.real("LoadIsRetry", lua.create_function(move |_, _: MultiValue| Ok(h.borrow().load_is_retry()))?)?;
    // `Pg.LoadGame(sName)` (`0x5D7D30` → `0x5A4520`).
    let h = host.clone();
    b.real("LoadGame", lua.create_function(move |lua, name: Value| Ok(load_game(lua, &h, &name)))?)?;
    // `Pg.SaveGame(sName)` (`0x5D7CB0` → `0x5A4050`).
    let h = host.clone();
    b.real("SaveGame", lua.create_function(move |lua, name: Value| Ok(save_game(lua, &h, &name)))?)?;
    // `Pg.IsPointInBoundary(x, y, z, region)` (`0x5D6D60`): the region's LineRegion asset (no placement here), kind 2 or
    // 4, its test `0x45EBB0` at `(x, z)`; false without a record or asset, nil for a missing argument.
    let h = host.clone();
    b.real("IsPointInBoundary", lua.create_function(move |_, (x, _y, z, region): (Option<f32>, Option<f32>, Option<f32>, Option<Guid>)| {
        let (Some(x), Some(z), Some(region)) = (x, z, region) else { return Ok(None) };
        let shape = h.borrow().boundary_region_shape(region.raw());
        Ok(Some(shape.is_some_and(|s| s.kind_ok() && s.holds(x, z))))
    })?)?;

    // `Pg.GetAllLandingZones(nSlot)` — the world's transit pads for **co-op player slot** `nSlot`,
    // keyed by **absolute landing-zone number**.
    //
    // The key is sparse, not a dense 1..n index: retail `vz` ships zones 1..8, 12, 15..18, 20..25,
    // 27..30 (23 of them, each with a pad per slot — measured off the shipped `layers_static` block,
    // not inferred). `MrxTransit.Reset` writes `_tLandingZones[nIndex]` straight from the iteration
    // key (`corpus/mercs2-luacd/src/resident/mrxtransit.lua:334-342`), `vz/wifhqdata.lua`'s
    // `nLandingZone` fields enumerate absolute numbers, and missions address them the same way
    // (`MrxTransit.SetLocationIsNuked(30, …)`, `vz/wifmissionflow.lua:1245`). Handing back a densely
    // packed table would silently renumber every pad.
    //
    // Values are object handles — `Reset` feeds each to `Object.GetLocalizedName`/`GetPosition` — so
    // they cross as lightuserdata like every other guid.
    let h = host.clone();
    b.real(
        "GetAllLandingZones",
        lua.create_function(move |lua, slot: Option<u32>| {
            let t = lua.create_table()?;
            for (zone, guid) in h.borrow().landing_zones(slot.unwrap_or(1)) {
                t.set(zone, crate::Guid(guid))?;
            }
            Ok::<Table, mercs2_luac::rt::Error>(t)
        })?,
    )?;

    // ===== Collection / query getters (the game reads the returned list). =====
    // No world-object index on the host yet → faithful empty list so the mission Lua's `for _,g in
    // tObjs` / `#tObjs` loops run with zero results instead of nil-indexing.
    for name in [
        "GetAllGuidsByName",
        "GetAwakeObjects",
        "FastCollectJets",
        "FastCollectCars",
        "FastCollectGroundVehiclesExceptTanks",
        "FastCollectBoats",
        "FastCollectUsables",
        "FastCollectProps",
        "GetPursuitState",
    ] {
        b.real(name, lua.create_function(|lua, _: MultiValue| lua.create_table())?)?;
    }

    // Pg.GetObjectsInArea(x, y, z, radius, [filter]) -> { guid, ... } (`0x005D4910`): the objects of the world's
    // box query `0x404480` around the point whose class (vtable `+0xE0`) is one of 0, 2, 3, 4, 6, 10, 12, and
    // that pass the optional filter `FUN_005f8330` (a string is a label expression).
    let h = host.clone();
    b.real(
        "GetObjectsInArea",
        lua.create_function(move |lua, args: MultiValue| {
            let args: Vec<Value> = args.into_iter().collect();
            let num = |i: usize| match args.get(i) {
                Some(Value::Number(n)) => Some(*n as f32),
                _ => None,
            };
            let t = lua.create_table()?;
            let (Some(x), Some(y), Some(z), Some(r)) = (num(0), num(1), num(2), num(3)) else { return Ok::<Table, mercs2_luac::rt::Error>(t) };
            let expr = match args.get(4) {
                Some(Value::String(s)) => Some(s.to_string_lossy().to_string()),
                None => None,
                // A fifth argument that is present and not a string is a filter that matches nothing: on the original
                // `Pg.GetObjectsInArea(x, y, z, r, nil)` and `(…, false)` answer an empty table where the four-argument
                // call answers every object (scene `weapons/objects_in_area`).
                Some(Value::Nil | Value::Boolean(false)) => Some(String::new()),
                Some(_) => {
                    static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                    if !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
                        eprintln!("[unported] 0x005F8330 Pg.GetObjectsInArea: a fifth argument that is neither a string nor nil/false (an ObjectFilter handle?) is not read (0x5F8330); it matches nothing");
                    }
                    Some(String::new())
                }
            };
            for (i, g) in h.borrow_mut().objects_in_area([x, y, z], r, expr.as_deref()).into_iter().enumerate() {
                t.set(i + 1, crate::Guid(g))?;
            }
            Ok(t)
        })?,
    )?;

    // Pg.FastCollect*([x, y, z], [radius], [filter]) -> { guid, ... }: each wrapper reads the same arguments and calls
    // `0x005D3950` once for each class of its row, all into one table.
    for (name, classes) in FAST_COLLECT {
        let h = host.clone();
        b.real(name, lua.create_function(move |lua, args: MultiValue| fast_collect(lua, &h, classes, args))?)?;
    }

    // ===== Scalar radius/tether getters (read as numbers). =====
    for name in [
        "GetBoundaryRadius",
        "GetWarningRadius",
        "GetTetherDiameterStart",
        "GetTetherDiameterEnd",
    ] {
        b.real(name, lua.create_function(|_, _: MultiValue| Ok(0.0f32))?)?;
    }

    // ===== Spawn-family cfuncs that return a guid (no camera/relative spawn seam yet → nil = "no
    // object", the same faithful convention as `Pg.Spawn` failing). =====
    for name in ["SpawnRelative", "SpawnPlayer", "SpawnPlayerAdvanced"] {
        b.real(
            name,
            lua.create_function(|_, _: MultiValue| Ok::<Guid, mercs2_luac::rt::Error>(Guid::NONE))?,
        )?;
    }

    // Pg.SpawnFromCamera(template, [distance], [altitude], [placement], [character], [remove alpha], [net]) -> guid | nil
    let h = host.clone();
    b.real(
        "SpawnFromCamera",
        lua.create_function(move |_, args: MultiValue| {
            let args: Vec<Value> = args.into_iter().collect();
            let spawn = parse_spawn_from_camera(&args)?;
            let guid = h.borrow_mut().pg_spawn_from_camera(&spawn).map_err(mercs2_luac::rt::Error::RuntimeError)?;
            Ok::<Guid, mercs2_luac::rt::Error>(Guid(guid))
        })?,
    )?;

    // Pg.FindPointFromCamera(distance, [altitude], [radius], [handle], [angle]) -> x, y, z | nil, nil, nil
    let h = host.clone();
    b.real(
        "FindPointFromCamera",
        lua.create_function(move |_, args: MultiValue| {
            let args: Vec<Value> = args.into_iter().collect();
            let point = parse_find_point_from_camera(&args)?;
            let found = h.borrow_mut().pg_find_point_from_camera(&point).map_err(mercs2_luac::rt::Error::RuntimeError)?;
            Ok::<(Option<f32>, Option<f32>, Option<f32>), mercs2_luac::rt::Error>(match found {
                Some([x, y, z]) => (Some(x), Some(y), Some(z)),
                None => (None, None, None),
            })
        })?,
    )?;
    // Pg.GetLineRegionPoints(region, [bInvert]) -> tX, tY (`0x5D7160`): the region's placed points; nothing for a
    // region with no record, no asset or 2 points or fewer.
    let h = host.clone();
    b.real(
        "GetLineRegionPoints",
        lua.create_function(move |lua, (region, invert): (Option<Guid>, Option<bool>)| {
            let Some(region) = region else { return Ok(MultiValue::from_vec(vec![Value::Nil])) };
            let found = h.borrow_mut().boundary_region_add(region.raw());
            let Some((xs, zs)) = found.and_then(|(shape, _)| shape.lua_point_lists(invert.unwrap_or(false))) else {
                return Ok(MultiValue::new());
            };
            let tx = lua.create_sequence_from(xs)?;
            let tz = lua.create_sequence_from(zs)?;
            Ok(MultiValue::from_vec(vec![Value::Table(tx), Value::Table(tz)]))
        })?,
    )?;
    // Pg.GetDistantSpawnPointOnPath(...) -> res, x, y, z, yaw. res=false → callers take the backup point.
    b.real(
        "GetDistantSpawnPointOnPath",
        lua.create_function(|_, _: MultiValue| Ok((false, 0.0f32, 0.0f32, 0.0f32, 0.0f32)))?,
    )?;

    // ===== Side-effect actions (return value the game ignores) → faithful no-ops. =====
    // Layer/asset streaming, context actions, region radii, rumble, roads, save/contract signals,
    // achievements, the whole pursuit-director surface, heli-wave + skirmish spawners. Wired to real
    // behavior by later world/AI systems; the game's Lua control flow runs unchanged here.
    // Layer/asset load, context actions, boundary + pursuit control, contract lifecycle, heli-wave/
    // skirmish spawners → recorded Pg commands the world/pursuit/streaming runtime drains.
    //
    // Layer load/unload/reload (`https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/layer_load_code_map.md` §2–3): the host makes
    // the request (a refused one returns nil and tracks nothing); an accepted one with a callback
    // enters the request tracker, which `__flush_layer_loads` polls each script update against the
    // layer record (`FUN_005A28F0`), firing `cb(sRequestType, sLayerName, "layer", bSuccess)` once the
    // request completes. The callback never runs inside the request call itself.
    // `Pg.LoadLayer(sName, bDynamic, fCallback, tCallbackData, bLoadingScreen)`;
    // `Pg.ReloadLayer` / `Pg.UnloadLayer(sName, fCallback, tCallbackData, bLoadingScreen)`
    // (`mrxlayermanager.lua:224-236`).
    for (name, req) in [("LoadLayer", "Load"), ("ReloadLayer", "Reload"), ("UnloadLayer", "Unload")] {
        let h = host.clone();
        b.real(name, lua.create_function(move |lua, args: mercs2_luac::rt::MultiValue| {
            use mercs2_luac::rt::Value;
            let args: Vec<Value> = args.into_iter().collect();
            let arg = |i: usize| args.get(i).cloned().unwrap_or(Value::Nil);
            let layer: String = match arg(0) {
                Value::String(s) => s.to_string_lossy(),
                v => return Err(mercs2_luac::rt::Error::RuntimeError(format!("Pg.{name}: layer name expected, got {}", v.type_name()))),
            };
            let (dynamic, first) = if req == "Load" { (matches!(arg(1), Value::Boolean(true)), 2) } else { (false, 1) };
            if !h.borrow_mut().layer_request(req, &layer, dynamic) {
                return Ok(Value::Nil);
            }
            if let Value::Function(cb) = arg(first) {
                let pend: mercs2_luac::rt::Table = match lua.globals().get("__pending_layer_loads") {
                    Ok(t) => t,
                    Err(_) => { let t = lua.create_table()?; lua.globals().set("__pending_layer_loads", t.clone())?; t }
                };
                let entry = lua.create_table()?;
                entry.set("cb", cb)?;
                entry.set("data", arg(first + 1))?;
                entry.set("req", req)?;
                entry.set("layer", layer)?;
                pend.push(entry)?;
            }
            Ok(Value::Boolean(true))
        })?)?;
    }
    // The tracker poll the resident pump runs each script update: fire each completed request's
    // callback, keep the pending ones.
    let h = host.clone();
    b.extra("__flush_layer_loads", lua.create_function(move |lua, ()| {
        let Ok(pend) = lua.globals().get::<mercs2_luac::rt::Table>("__pending_layer_loads") else { return Ok(()) };
        let entries: Vec<mercs2_luac::rt::Table> = pend.clone().sequence_values::<mercs2_luac::rt::Table>().collect::<Result<_, _>>()?;
        let mut done = Vec::new();
        let still = lua.create_table()?;
        for e in entries {
            let req: String = e.get("req")?;
            let layer: String = e.get("layer")?;
            match h.borrow().layer_request_status(&req, &layer) {
                Some(success) => done.push((e, req, layer, success)),
                None => still.push(e)?,
            }
        }
        lua.globals().set("__pending_layer_loads", still)?;
        // The callback receives its callback data unpacked, then (sLayerName, "layer", bSuccess):
        // `_LayerStatusChange(sRequestType, sLayerName, sLayerType, bSuccess)` is registered with
        // `{"Load"}` / `{"Reload"}` / `{"Unload"}` (`mrxlayermanager.lua:204-206, 245`).
        for (e, _req, layer, success) in done {
            let cb: mercs2_luac::rt::Function = e.get("cb")?;
            let mut cargs: Vec<mercs2_luac::rt::Value> = match e.get::<Option<Table>>("data")? {
                Some(t) => t.sequence_values::<mercs2_luac::rt::Value>().collect::<Result<_, _>>()?,
                None => Vec::new(),
            };
            cargs.push(mercs2_luac::rt::IntoLua::into_lua(layer, lua)?);
            cargs.push(mercs2_luac::rt::IntoLua::into_lua("layer", lua)?);
            cargs.push(mercs2_luac::rt::Value::Boolean(success));
            crate::attribution::call_handler(&cb, mercs2_luac::rt::Variadic::from_iter(cargs), "Pg.LayerLoadComplete");
        }
        Ok(())
    })?)?;

    // Pg.AddContextAction(guid, label, [range = 2.0], ...) -> true | nil (`0x5D7630`): a missing guid answers nothing, a
    // missing label nil; the other arguments are read by `0x59F780`/`0x59FE40`/`0x59FB00`/`0x5A01A0`/`0x59F6D0` and only the
    // range (the first number after the label) is used by the chooser.
    let store = super::context_action::shared(lua);
    let s = store.clone();
    b.real(
        "AddContextAction",
        lua.create_function(move |_, args: MultiValue| {
            let args: Vec<Value> = args.into_iter().collect();
            let Some(object) = guid_arg(args.first())? else { return Ok(MultiValue::new()) };
            let Some(Value::String(label)) = args.get(1) else { return Ok(MultiValue::from_vec(vec![Value::Nil])) };
            let label = String::from_utf8_lossy(&label.as_bytes()).into_owned();
            // `0x5D76F6`..`0x5D76FE`: the number missing, the range is `[0xB92874]` = 2.0.
            let range = lua_number(args.get(2)).unwrap_or(2.0);
            let added = s.borrow_mut().add(object, &label, range);
            Ok(MultiValue::from_vec(vec![if added { Value::Boolean(true) } else { Value::Nil }]))
        })?,
    )?;
    // Pg.RemoveContextAction(guid) -> true (`0x5D7820`).
    let s = store;
    b.real(
        "RemoveContextAction",
        lua.create_function(move |_, args: MultiValue| {
            let args: Vec<Value> = args.into_iter().collect();
            let Some(object) = guid_arg(args.first())? else { return Ok(MultiValue::new()) };
            s.borrow_mut().remove(object);
            Ok(MultiValue::from_vec(vec![Value::Boolean(true)]))
        })?,
    )?;

    // `Pg.ResetSingletonDone()` (`0x5D4BE0`): `[0x1175A7D]` and `[0x1175A7E]` to 1.
    let h = host.clone();
    b.real("ResetSingletonDone", lua.create_function(move |_, _: MultiValue| {
        h.borrow_mut().reset_singleton_done();
        Ok(())
    })?)?;
    super::record_all(&mut b, lua, host, "Pg", &[
        ("LoadAsset", 0x005D54C0),
        ("UnloadAsset", 0x005D5500),
        ("ReloadAsset", 0x005D5540),
        ("SetBoundaryRadius", 0x005D78B0),
        ("SetWarningRadius", 0x005D7970),
        ("Rumble", 0x005D8240),
        ("EnableRoad", 0x005D7AD0),
        ("EnableIntersection", 0x005D7BD0),
        ("ContractActivated", 0x005D7DB0),
        ("ContractCancelled", 0x005D7E40),
        ("ContractCompleted", 0x005D7E40),
        ("AchievementAddCount", 0x005D8410),
        ("LockPursuit", 0x005D84F0),
        ("ClearPursuitLock", 0x005D8620),
        ("SetPursuit", 0x005D8690),
        ("SetPursuitSeconds", 0x005D87D0),
        ("AdjustPursuitLevel", 0x005D8910),
        ("AdjustPursuitTimer", 0x005D8B50),
        ("RestrictAllPursuit", 0x005D90F0),
        ("RestrictPursuitFaction", 0x005D9150),
        ("RestrictPursuitType", 0x005D9250),
        ("SetMaxPursuitLevel", 0x005D93C0),
        ("SetMaxPursuitTime", 0x005D9420),
        ("SetPursuitLevelTimes", 0x005D94A0),
        ("ClearPursuitRestrictions", 0x005D9020),
        ("TweakPursuitParam", 0x005D92E0),
        ("SetCustomPursuit", 0x005D9A30),
        ("ClearCustomPursuit", 0x005D9C10),
        ("StartHeliWaveSpawner", 0x005DA4D0),
        ("StopHeliWaveSpawner", 0x005DA790),
        ("SetSkirmishTable", 0x005D9CC0),
        ("AddSkirmishTemplate", 0x005DA010),
        ("SetGlobalSkirmishState", 0x005DA130),
    ])?;

    b.install_global(GLOBAL)
}

/// The name a save call reads (`0x5D7D30`/`0x5D7CB0`): a string, or a number as `lua_tolstring` gives it.
fn save_name(lua: &Lua, name: &Value) -> Option<String> {
    String::from_lua(name.clone(), lua).ok()
}

/// The master script's module env (`[0x1175B78]`, the call by name `0x5A0CC0`), `None` when it is not loaded.
fn master_env(lua: &Lua, host: &SharedHost) -> Option<Table> {
    let name = host.borrow().sys_master_script_name().to_ascii_lowercase();
    let modules: Table = lua.globals().get("_MODULES").ok()?;
    modules.raw_get::<Option<Table>>(name).ok().flatten()
}

/// `Pg.LoadGame(sName)` (`0x5A4520`): the text the name selects ([`crate::EngineHost::load_game_source`]) after
/// `"return "` is loaded as the chunk `LoadGame` (`0x5A1490`) and run (`0x85DF50`); a run that raised answers
/// false. A run that did not runs the reset `0x5A4440`; then a table result goes to the master's
/// `LoadSingleton(t)` (`0x5A47E0`), and the answer is whether that ran.
fn load_game(lua: &Lua, host: &SharedHost, name: &Value) -> bool {
    let Some(name) = save_name(lua, name) else {
        println!("[retail-crash] 0x005A4531 Pg.LoadGame({name:?}): _stricmp on a name that is no string");
        return false;
    };
    let Some(text) = host.borrow_mut().load_game_source(&name) else { return false };
    let chunk = [b"return ".as_slice(), &text].concat();
    let Ok(f) = lua.load(chunk).set_name("LoadGame").into_function() else { return false };
    let Ok(result) = f.call::<MultiValue>(()) else { return false };
    host.borrow_mut().load_game_reset();
    let Some(Value::Table(save)) = result.into_iter().next() else { return false };
    let Some(env) = master_env(lua, host) else { return false };
    let Ok(load) = env.get::<mercs2_luac::rt::Function>("LoadSingleton") else { return false };
    match load.call::<()>((save, env)) {
        Ok(()) => true,
        Err(e) => {
            println!("[lua] Pg.LoadGame({name}): LoadSingleton: {e}");
            false
        }
    }
}

/// `Pg.SaveGame(sName)` (`0x5A4050`). `retry`: the players' retry positions, then `0x5A4250`: the master's
/// `SaveSingleton()` (`0x5A3C40`) as text ([`save_text`]), packed (`0x75AFE0`) into the retry buffer. Every other
/// name is the profile save.
fn save_game(lua: &Lua, host: &SharedHost, name: &Value) -> bool {
    let Some(name) = save_name(lua, name) else {
        println!("[retail-crash] 0x005A406B Pg.SaveGame({name:?}): _stricmp on a name that is no string");
        return false;
    };
    if !name.eq_ignore_ascii_case("retry") {
        return host.borrow_mut().save_game_profile(&name);
    }
    host.borrow_mut().save_retry_positions();
    let Some(env) = master_env(lua, host) else { return false };
    let Ok(save) = env.get::<mercs2_luac::rt::Function>("SaveSingleton") else { return false };
    let table = match save.call::<Value>(env) {
        Ok(Value::Table(t)) => t,
        Ok(_) => return false,
        Err(e) => {
            println!("[lua] Pg.SaveGame(retry): SaveSingleton: {e}");
            return false;
        }
    };
    let text = save_text(&table);
    if text.len() > SAVE_TEXT_BUFFER {
        println!("[unported] 0x005A3C40 Pg.SaveGame(retry): {} bytes of save text overrun the writer's 0x18000-byte buffer (its writer 0xBE1358 is not read)", text.len());
    }
    match mercs2_formats::save_write::pack_save_blob(text.as_bytes()) {
        Some(blob) => host.borrow_mut().store_retry_save(blob),
        None => false,
    }
}

/// The text writer `0x5A4250` gives `0x5A3C40`: `0x18000` bytes.
const SAVE_TEXT_BUFFER: usize = 0x18000;

/// `0x5A3C40` with `0x5A3A90`: a save table as the `{ … }` text the loader runs back. Each pair whose key is a
/// light userdata, number or string and whose value is a boolean, light userdata, number, string or table is
/// written `[key] = value`; other pairs are left out. Tables open `{` and close `},` (the outermost `}`), every
/// other value ends `,`, each on its own line, in `lua_next` order.
pub fn save_text(table: &Table) -> String {
    fn scalar(v: &Value) -> Option<String> {
        match v {
            Value::Boolean(b) => Some(if *b { "true" } else { "false" }.to_string()),
            Value::LightUserData(ud) => Some(format!("Sys.StringToGuid( '0x{:08X}' )", ud.0 as usize)),
            Value::Number(n) => Some(format!("{:.6}", f64::from(*n))),
            Value::String(s) => Some(format!("\"{}\"", s.to_string_lossy())),
            _ => None,
        }
    }
    fn walk(out: &mut String, table: &Table, depth: usize) {
        out.push_str("{\n");
        for (key, value) in table.pairs::<Value, Value>().flatten() {
            if !matches!(key, Value::LightUserData(_) | Value::Number(_) | Value::String(_)) {
                continue;
            }
            let Some(key) = scalar(&key) else { continue };
            match &value {
                Value::Table(t) => {
                    out.push('[');
                    out.push_str(&key);
                    out.push_str("] = ");
                    walk(out, t, depth + 1);
                }
                v => {
                    let Some(v) = scalar(v) else { continue };
                    out.push('[');
                    out.push_str(&key);
                    out.push_str("] = ");
                    out.push_str(&v);
                    out.push_str(",\n");
                }
            }
        }
        out.push_str(if depth > 0 { "},\n" } else { "}\n" });
    }
    let mut out = String::new();
    walk(&mut out, table, 0);
    out
}

#[cfg(test)]
mod save_text_tests {
    use super::*;

    /// The capture's retry text (`20261103_new-game-first-mission-start`, `[[0xED565C]+0x40398]` inflated): keys in
    /// brackets, numbers `%f`, a nested table `{` … `},`, the outermost `}`.
    #[test]
    fn a_save_table_is_written_as_the_capture_holds_it() {
        let lua = Lua::new().unwrap();
        let t: Table = lua.load("return { nTimeElapsed = 3, tCulled = { [1] = 'Start' }, bOn = true, f = print, [true] = 1 }").eval().unwrap();
        let text = save_text(&t);
        assert!(text.starts_with("{\n") && text.ends_with("}\n"), "{text}");
        assert!(text.contains("[\"nTimeElapsed\"] = 3.000000,\n"), "{text}");
        assert!(text.contains("[\"tCulled\"] = {\n[1.000000] = \"Start\",\n},\n"), "{text}");
        assert!(text.contains("[\"bOn\"] = true,\n"), "{text}");
        assert!(!text.contains("\"f\"") && !text.contains("[true]"), "a function value and a boolean key are left out: {text}");
        let back: Table = lua.load(format!("return {text}")).eval().unwrap();
        assert_eq!(back.get::<f32>("nTimeElapsed").unwrap(), 3.0);
        assert_eq!(back.get::<Table>("tCulled").unwrap().get::<String>(1).unwrap(), "Start");
    }
}

#[cfg(test)]
mod spawn_parse_tests {
    use super::*;

    fn parse(lua: &Lua, src: &str) -> Option<SpawnArgs> {
        lua.globals().set("__g", Guid(0x8000_75E7)).unwrap();
        lua.globals().set("__s", Guid(0x4000_0010)).unwrap();
        let v: MultiValue = lua.load(&format!("return {src}")).eval().unwrap();
        parse_spawn(&v.into_iter().collect::<Vec<_>>()).unwrap()
    }

    /// The shipped call shapes: `MrxUtil.SpawnActor`'s `(t, 0,0,0, 0, false, true)`, a guid template
    /// with a collision source (`soldier.lua:37`), and `MrxPlayer.CreatePlayerCharacter`'s trailing
    /// `false` where the guid would be.
    #[test]
    fn reads_the_shipped_shapes() {
        let lua = Lua::new().unwrap();
        let a = parse(&lua, "\"Veyron\", 1, 2, 3, 90, false, true").unwrap();
        assert_eq!(a, SpawnArgs { template: SpawnTemplate::Name("Veyron".into()), pos: [1.0, 2.0, 3.0], yaw: 90.0, remove_alpha_animation: false, net: true, collision_source: 0 });
        let b = parse(&lua, "__g, 1, 2, 3, 0, false, true, __s").unwrap();
        assert_eq!((b.template, b.collision_source), (SpawnTemplate::Guid(0x8000_75E7), 0x4000_0010));
        let c = parse(&lua, "\"chris\", 1, 2, 3, 45, false, false, false").unwrap();
        assert_eq!((c.net, c.collision_source), (false, 0));
    }

    /// The yaw is optional and does not consume a non-number: `pmccon034.lua:293` passes
    /// `(t, x, y, z, false, true)`, which is yaw 0 with arg6 false and arg7 true.
    #[test]
    fn a_missing_yaw_does_not_move_the_index() {
        let lua = Lua::new().unwrap();
        let a = parse(&lua, "\"El Grande (Driver)\", 1, 2, 3, false, true").unwrap();
        assert_eq!((a.yaw, a.remove_alpha_animation, a.net), (0.0, false, true));
        let b = parse(&lua, "\"x\", 1, 2, 3").unwrap();
        assert_eq!((b.yaw, b.remove_alpha_animation, b.net), (0.0, false, true), "defaults");
        let c = parse(&lua, "\"x\", 1, 2, 3, 0, true").unwrap();
        assert!(c.remove_alpha_animation && c.net);
    }

    /// A nil where a boolean is read counts as false and is consumed (`FUN_0059F6D0` takes type 0).
    #[test]
    fn a_nil_flag_is_false() {
        let lua = Lua::new().unwrap();
        let a = parse(&lua, "\"x\", 1, 2, 3, 0, nil, nil").unwrap();
        assert_eq!((a.remove_alpha_animation, a.net), (false, false));
    }

    /// Without three numbers of position the binding pushes nil (`0x5D5DC0`).
    #[test]
    fn no_position_is_nil() {
        let lua = Lua::new().unwrap();
        assert!(parse(&lua, "\"x\", 1, 2").is_none());
        assert!(parse(&lua, "\"x\"").is_none());
    }
}
