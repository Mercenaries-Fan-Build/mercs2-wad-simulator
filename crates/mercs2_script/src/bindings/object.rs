//! `Object` engine binding namespace — luaL_Reg table VA 0x00b99608, 87 cfuncs.
//!
//! `REQUIRED` is the full cfunc surface this namespace must eventually back with
//! real bodies (source: the live Surface-B trace `mods/lua_trace_asi/reference/binding_map.json`;
//! `corpus_calls` = call sites observed in `docs/mercs2-luacd`). The exe is the oracle — do not trim
//! this list; a name leaves the "stubs remaining" tally only when [`install`] gives it a real body.
//!
//! To back this namespace: add real bindings inside [`install`] via `b.real(..)` (or
//! `b.stub(..)` for a deliberate faithful no-op), then `b.install_global("Object")`. Nothing else in
//! the crate changes — the coverage harness (see `super`) picks up the delta automatically.

use mercs2_luac::rt::{Lua, MultiValue, Result as LuaResult, Value};

use super::event::HostWorld;
use super::{Installed, NsBuilder, Required};
use crate::{Guid, SharedHost};

/// An object argument as `FUN_0059FF50` reads one: a guid (light userdata), else none.
fn object_arg(v: Option<&Value>) -> Option<u64> {
    match v {
        Some(v @ Value::LightUserData(_)) => Some(Guid::from_value(v).raw()),
        _ => None,
    }
}

/// `Object.InsideBoundary` (`0x005CF790`) on its arguments: the object is argument 1 and the region argument 2, both
/// guids (`FUN_0059FF50`); nil when either is missing or not a guid, or has no transform. Later arguments are not read.
fn boundary_inside(host: &SharedHost, a: &[Value]) -> Option<bool> {
    let object = object_arg(a.first())?;
    let region = object_arg(a.get(1))?;
    let h = host.borrow();
    crate::boundary::inside_query(&HostWorld(&*h), object, region)
}

/// A name as `0x0059FB00` reads one: a string, or a number as its `%.14g` text (`luaV_tostring`, through
/// [`Lua::coerce_string`]); the bytes up to the first NUL, when their `pandemic_hash_m2` is not 0 (an empty name does
/// not read). `None` for any other value.
fn name_arg(lua: &Lua, v: Option<&Value>) -> LuaResult<Option<Vec<u8>>> {
    let Some(v) = v else { return Ok(None) };
    let Some(s) = lua.coerce_string(v.clone())? else { return Ok(None) };
    let all = s.as_bytes();
    let text = all.split(|&b| b == 0).next().unwrap_or(&[]).to_vec();
    Ok((mercs2_formats::hash::pandemic_hash_m2_bytes(&text) != 0).then_some(text))
}

/// What `0x005CD1F0` reads from its arguments, before the name at argument 2 replaces the target.
struct SetTransformArgs {
    /// Argument 1: the object that moves.
    object: u64,
    /// Argument 2 when it is a name: its bytes up to the first NUL. The target is that object's guid.
    target_name: Option<Vec<u8>>,
    /// The guid read at the index after the name (or at argument 2 when there is none); 0 when none reads.
    target: u64,
    /// The hardpoint name's hash (`pandemic_hash_m2`), 0 when no name reads.
    hardpoint: u32,
}

/// The arguments of `Object.SetTransformToObject` as `0x005CD1F0` reads them, 1-based and in its order: argument 1 a
/// guid (`0x0059FF50`), else nothing is read (`None`). Argument 2 a name (`0x0059FB00`); the guid at the next index is
/// the target (`+1` on a read), else the target is 0. The name at the index after that is the hardpoint.
fn set_transform_args(lua: &Lua, args: &[Value]) -> LuaResult<Option<SetTransformArgs>> {
    let Some(object) = object_arg(args.first()) else { return Ok(None) };
    let mut index = 1;
    let target_name = name_arg(lua, args.get(index))?;
    if target_name.is_some() {
        index += 1;
    }
    let target = match object_arg(args.get(index)) {
        Some(guid) => {
            index += 1;
            guid
        }
        None => 0,
    };
    let hardpoint = match name_arg(lua, args.get(index))? {
        Some(name) => mercs2_formats::hash::pandemic_hash_m2_bytes(&name),
        None => 0,
    };
    Ok(Some(SetTransformArgs { object, target_name, target, hardpoint }))
}

/// Stable coverage key (unique per luaL_Reg table; two tables may share a Lua global).
pub const NAMESPACE: &str = "Object";
/// The Lua global table this namespace installs as.
pub const GLOBAL: &str = "Object";
/// luaL_Reg table VA in the unpacked SecuROM image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b99608;

pub const REQUIRED: &[Required] = &[
    Required { name: "GetParent", corpus_calls: 17 },
    Required { name: "IsTemplate", corpus_calls: 1 },
    Required { name: "GetPosition", corpus_calls: 201 },
    Required { name: "SetPosition", corpus_calls: 23 },
    Required { name: "SetPositionToObject", corpus_calls: 0 },
    Required { name: "SetTransformToObject", corpus_calls: 28 },
    Required { name: "GetDistanceFrom", corpus_calls: 11 },
    Required { name: "GetYaw", corpus_calls: 50 },
    Required { name: "SetYaw", corpus_calls: 19 },
    Required { name: "GetName", corpus_calls: 13 },
    Required { name: "SetName", corpus_calls: 9 },
    Required { name: "GetModelName", corpus_calls: 0 },
    Required { name: "SetModelName", corpus_calls: 2 },
    Required { name: "GetVelocity", corpus_calls: 12 },
    Required { name: "GetVelocitySquared", corpus_calls: 0 },
    Required { name: "GetVelocityVector", corpus_calls: 0 },
    Required { name: "GetHealth", corpus_calls: 48 },
    Required { name: "SetHealth", corpus_calls: 9 },
    Required { name: "GetMaxHealth", corpus_calls: 12 },
    Required { name: "GetNodeHealth", corpus_calls: 1 },
    Required { name: "GetLocalizedName", corpus_calls: 25 },
    Required { name: "GetCashValue", corpus_calls: 1 },
    Required { name: "IsAlive", corpus_calls: 139 },
    Required { name: "IsPlayerControlled", corpus_calls: 74 },
    Required { name: "InSeat", corpus_calls: 6 },
    Required { name: "InVehicle", corpus_calls: 2 },
    Required { name: "InsideBoundary", corpus_calls: 8 },
    Required { name: "OutsideBoundary", corpus_calls: 1 },
    Required { name: "Remove", corpus_calls: 83 },
    Required { name: "FadeOut", corpus_calls: 21 },
    Required { name: "Kill", corpus_calls: 29 },
    Required { name: "IsValid", corpus_calls: 2 },
    Required { name: "Revive", corpus_calls: 12 },
    Required { name: "AreEqual", corpus_calls: 0 },
    Required { name: "GetInvincible", corpus_calls: 2 },
    Required { name: "SetInvincible", corpus_calls: 35 },
    Required { name: "SetUnkillable", corpus_calls: 3 },
    Required { name: "SetInfiniteAmmo", corpus_calls: 28 },
    Required { name: "AddLabel", corpus_calls: 7 },
    Required { name: "RemoveLabel", corpus_calls: 4 },
    Required { name: "HasLabel", corpus_calls: 117 },
    Required { name: "IsDisguised", corpus_calls: 1 },
    Required { name: "GetMass", corpus_calls: 5 },
    Required { name: "SetMass", corpus_calls: 0 },
    Required { name: "IsAwake", corpus_calls: 17 },
    Required { name: "IsHibernated", corpus_calls: 5 },
    Required { name: "GetHibernationDistance", corpus_calls: 5 },
    Required { name: "SetHibernationDistance", corpus_calls: 2 },
    Required { name: "RevertHibernationDistance", corpus_calls: 0 },
    Required { name: "TransformLocalToWorld", corpus_calls: 0 },
    Required { name: "GetHardpointPosition", corpus_calls: 12 },
    Required { name: "GetHardpointYaw", corpus_calls: 0 },
    Required { name: "GetHardpointPitch", corpus_calls: 0 },
    Required { name: "ApplyImpulse", corpus_calls: 8 },
    Required { name: "ApplyPointImpulse", corpus_calls: 3 },
    Required { name: "ApplyAngularImpulse", corpus_calls: 2 },
    Required { name: "SetVisible", corpus_calls: 7 },
    Required { name: "IsVisible", corpus_calls: 11 },
    Required { name: "EnablePhysics", corpus_calls: 11 },
    Required { name: "DisablePhysics", corpus_calls: 29 },
    Required { name: "GetPhysicsType", corpus_calls: 3 },
    Required { name: "PlayAnimation", corpus_calls: 4 },
    Required { name: "StopAnimation", corpus_calls: 0 },
    Required { name: "StopAnimationChannel", corpus_calls: 1 },
    Required { name: "StopAllAnimation", corpus_calls: 3 },
    Required { name: "Attach", corpus_calls: 8 },
    Required { name: "Detach", corpus_calls: 7 },
    Required { name: "IsAttached", corpus_calls: 1 },
    Required { name: "GetAttachedObjects", corpus_calls: 1 },
    Required { name: "PlayMaterialAnimation", corpus_calls: 13 },
    Required { name: "StopMaterialAnimation", corpus_calls: 3 },
    Required { name: "OpenGate", corpus_calls: 10 },
    Required { name: "CloseGate", corpus_calls: 15 },
    Required { name: "GetWinchState", corpus_calls: 0 },
    Required { name: "SetWinchState", corpus_calls: 5 },
    Required { name: "HasWinch", corpus_calls: 0 },
    Required { name: "IsWinching", corpus_calls: 0 },
    Required { name: "IsWinched", corpus_calls: 7 },
    Required { name: "AttachCargoToWinch", corpus_calls: 5 },
    Required { name: "DetachCargoFromWinch", corpus_calls: 7 },
    Required { name: "AddQualityRef", corpus_calls: 1 },
    Required { name: "RemoveQualityRef", corpus_calls: 1 },
    Required { name: "QueueAcceleration", corpus_calls: 0 },
    Required { name: "BeginQueuedAcceleration", corpus_calls: 0 },
    Required { name: "GetHeightAboveTerrain", corpus_calls: 0 },
    Required { name: "AddToDisposer", corpus_calls: 4 },
    Required { name: "RemoveFromDisposer", corpus_calls: 0 },
];

/// Boot slice: the transform/name mutators the `MrxUtil.SpawnActor` recipe uses. `Attach` / `DisablePhysics` are accepted as no-ops so the full `SpawnActor` +
/// `_SpawnActorComplete` body runs without erroring (wired to real behavior by a later system). The other ~79 `Object.*` cfuncs
/// (health, physics impulses, animation, winch, hibernation) are for later systems.
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;

    let h = host.clone();
    b.real(
        "SetName",
        lua.create_function(move |_, (guid, name): (Guid, String)| {
            h.borrow_mut().object_set_name(guid.raw(), &name);
            Ok(())
        })?,
    )?;
    let h = host.clone();
    b.real(
        "SetPosition",
        lua.create_function(move |_, (guid, x, y, z): (Guid, f32, f32, f32)| {
            h.borrow_mut().object_set_position(guid.raw(), [x, y, z]);
            Ok(())
        })?,
    )?;
    let h = host.clone();
    b.real(
        "SetYaw",
        lua.create_function(move |_, (guid, yaw): (Guid, f32)| {
            h.borrow_mut().object_set_yaw(guid.raw(), yaw);
            Ok(())
        })?,
    )?;
    let h = host.clone();
    b.real(
        "GetPosition",
        lua.create_function(move |_, guid: Guid| {
            if !h.borrow().object_has_place(guid.raw()) {
                return Ok(mercs2_luac::rt::MultiValue::from_vec(vec![mercs2_luac::rt::Value::Nil]));
            }
            let p = h.borrow_mut().object_get_position(guid.raw());
            Ok(mercs2_luac::rt::MultiValue::from_vec(p.iter().map(|&c| mercs2_luac::rt::Value::Number(c)).collect()))
        })?,
    )?;
    // `0x005CC4E0`: nil for no argument (`0x005CC500`–`0x005CC508`), for an argument `FUN_0059FF50` reads as no
    // guid (`0x005CC51F`), and for a guid GetTransform finds no row for (`0x005CC563` → `0x005CC5B0`).
    let h = host.clone();
    b.real(
        "GetYaw",
        lua.create_function(move |_, args: MultiValue| {
            let a: Vec<Value> = args.into_iter().collect();
            if a.is_empty() {
                return Ok(None);
            }
            Ok(object_arg(a.first()).and_then(|guid| h.borrow_mut().object_get_yaw(guid)))
        })?,
    )?;

    // --- health / life / labels (the highest-traffic Object cfuncs) ---
    let h = host.clone();
    b.real("GetHealth", lua.create_function(move |_, guid: Guid| Ok(h.borrow().object_health(guid.raw())))?)?;
    let h = host.clone();
    // `Object.SetHealth(guid, hp)` (`0x005CBEE0`): a guid `FUN_0059FF50` reads and a number `hp` (`FUN_0059F780`) set the
    // RuntimeHealth `cur`, clamped to `0..=max`. Any other argument takes the exe's no-number branch: nothing is written and
    // no Lua error is raised. That branch pushes one value in the exe and the port pushes none: logged once.
    b.real("SetHealth", lua.create_function(move |_, (guid, hp): (Guid, Value)| {
        static NO_NUMBER: std::sync::Once = std::sync::Once::new();
        match (guid.is_some(), hp) {
            (true, Value::Number(n)) => h.borrow_mut().object_set_health(guid.raw(), n as f32),
            _ => NO_NUMBER.call_once(|| println!("[unported] 0x005CBEE0 without a guid or a number pushes one result (0x0085D5D0, value word 0); the port returns none")),
        }
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("GetMaxHealth", lua.create_function(move |_, guid: Guid| Ok(h.borrow().object_max_health(guid.raw())))?)?;
    let h = host.clone();
    b.real("GetVelocity", lua.create_function(move |_, guid: Guid| Ok(h.borrow().object_velocity(guid.raw())))?)?;
    let h = host.clone();
    b.real("IsAlive", lua.create_function(move |_, guid: Guid| Ok(h.borrow().object_is_alive(guid.raw())))?)?;
    let h = host.clone();
    // Kill also fires the object's ObjectDeath handlers (the condition-feed via the shared event mgr).
    b.real("Kill", lua.create_function(move |lua, guid: Guid| {
        h.borrow_mut().object_kill(guid.raw());
        if !h.borrow().object_kill_queued(guid.raw()) {
            super::event::fire_object_death(lua, guid.raw(), 0, 0)?;
        }
        Ok(())
    })?)?;
    let h = host.clone();
    // `Object.Revive(guid, fraction)` (`0x005CE170`) acts only when its first argument reads as a guid (`FUN_0059FF50`);
    // without one it does nothing and pushes one value, which the port does not push (logged once). The second argument is
    // read as a float, and one that is not a number leaves the fraction at 1.0 (`DAT_00B9B664`).
    b.real(
        "Revive",
        lua.create_function(move |_, (guid, fraction): (Guid, Value)| {
            static NO_GUID: std::sync::Once = std::sync::Once::new();
            if !guid.is_some() {
                NO_GUID.call_once(|| println!("[unported] 0x005CE170 without a guid pushes one result (0x0085D5D0, value word 0); the port returns none"));
                return Ok(());
            }
            let fraction = match fraction {
                Value::Number(n) => n as f32,
                _ => 1.0,
            };
            h.borrow_mut().object_revive(guid.raw(), fraction);
            Ok(())
        })?,
    )?;
    let h = host.clone();
    b.real("Remove", lua.create_function(move |_, guid: Guid| { h.borrow_mut().object_remove(guid.raw()); Ok(()) })?)?;
    let h = host.clone();
    b.real("GetName", lua.create_function(move |_, guid: Guid| Ok(h.borrow().object_name(guid.raw())))?)?;
    let h = host.clone();
    b.real("AddLabel", lua.create_function(move |_, (guid, label): (Guid, String)| { h.borrow_mut().object_add_label(guid.raw(), &label); Ok(()) })?)?;
    let h = host.clone();
    b.real("RemoveLabel", lua.create_function(move |_, (guid, label): (Guid, String)| { h.borrow_mut().object_remove_label(guid.raw(), &label); Ok(()) })?)?;
    let h = host.clone();
    // Tolerant of a nil guid (data-setup code like MrxUtil.GetFaction probes objects that only spawn at
    // runtime) → false, matching the lenient engine rather than erroring on the arg.
    b.real("HasLabel", lua.create_function(move |_, (guid, label): (Guid, String)| {
        Ok(if guid.is_some() { h.borrow().object_has_label(guid.raw(), &label) } else { false })
    })?)?;
    let h = host.clone();
    // `0x005CE5E0`: the bool defaults to true, the reason (a name hashed by the reader) to the exe's default bit.
    b.real("SetInvincible", lua.create_function(move |_, (guid, on, reason): (Guid, Option<bool>, Option<String>)| {
        h.borrow_mut().object_set_invincible(guid.raw(), on.unwrap_or(true), reason.as_deref());
        Ok(())
    })?)?;

    // --- identity / naming (real: host state) ---
    let h = host.clone();
    b.real("GetParent", lua.create_function(move |_, guid: Guid| {
        Ok(Guid(h.borrow().object_parent(guid.raw())))
    })?)?;
    let h = host.clone();
    b.real("GetModelName", lua.create_function(move |_, guid: Guid| Ok(h.borrow().object_model_name(guid.raw())))?)?;
    let h = host.clone();
    b.real("SetModelName", lua.create_function(move |_, (guid, name): (Guid, String)| { h.borrow_mut().object_set_model_name(guid.raw(), &name); Ok(()) })?)?;
    let h = host.clone();
    // `0x005CC250`: the key as the bracket text the string table reads (`"[0x%08x]"`, `0xBB8734`), nothing without one. A
    // true second argument answers something else (the thunk `0x03300000`, not read): said once, the bracket text is given.
    b.real("GetLocalizedName", lua.create_function(move |_, (guid, other): (Guid, Option<bool>)| {
        if other == Some(true) {
            static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
                println!("[unported] 0x005CC250 Object.GetLocalizedName: the answer for a true second argument (0x03300000) is not read; the bracket text is given");
            }
        }
        Ok(h.borrow().object_localized_name(guid.raw()).map(|key| format!("[0x{key:08x}]")))
    })?)?;
    let h = host.clone();
    b.real("GetCashValue", lua.create_function(move |_, guid: Guid| Ok(h.borrow().object_cash_value(guid.raw())))?)?;

    // --- validity / control / disguise (real: host state) ---
    // `0x5CDF60` reads no world row: it is true when argument 1's Lua type tag is 2 (light userdata) or 7 (userdata),
    // so a removed object's handle is still valid (PROVEN, scenes/script/object_remove.scene: rcar_valid stays 1).
    b.real("IsValid", lua.create_function(move |_, v: mercs2_luac::rt::Value| {
        Ok(matches!(v, mercs2_luac::rt::Value::LightUserData(_) | mercs2_luac::rt::Value::Other(..)))
    })?)?;
    let h = host.clone();
    // ⚠ Returns a player HANDLE (nil when none), not a boolean — the shipped Lua binds the result and
    // passes it to `Player.*`. See `EngineHost::object_is_player_controlled`.
    b.real("IsPlayerControlled", lua.create_function(move |_, guid: Guid| {
        Ok(Guid(h.borrow().object_is_player_controlled(guid.raw())))
    })?)?;
    let h = host.clone();
    b.real("IsDisguised", lua.create_function(move |_, guid: Guid| Ok(h.borrow().object_is_disguised(guid.raw())))?)?;
    let h = host.clone();
    b.real("GetInvincible", lua.create_function(move |_, (guid, reason): (Guid, Option<String>)| Ok(h.borrow().object_get_invincible(guid.raw(), reason.as_deref())))?)?;
    let h = host.clone();
    b.real("IsTemplate", lua.create_function(move |_, guid: Guid| Ok(h.borrow().object_is_template(guid.raw())))?)?;

    // --- comparison / distance (real: computed from host positions) ---
    b.real("AreEqual", lua.create_function(|_, (a, b): (Guid, Guid)| Ok(a == b))?)?;
    let h = host.clone();
    b.real("GetDistanceFrom", lua.create_function(move |_, (a, b): (Guid, Guid)| Ok(h.borrow_mut().object_distance(a.raw(), b.raw())))?)?;

    // --- physics / mass / velocity (real getters + record setters) ---
    let h = host.clone();
    b.real("GetMass", lua.create_function(move |_, guid: Guid| Ok(h.borrow().object_mass(guid.raw())))?)?;
    let h = host.clone();
    b.real("SetMass", lua.create_function(move |_, (guid, m): (Guid, f32)| { h.borrow_mut().object_set_mass(guid.raw(), m); Ok(()) })?)?;
    let h = host.clone();
    b.real("GetPhysicsType", lua.create_function(move |_, guid: Guid| Ok(h.borrow().object_physics_type(guid.raw())))?)?;
    let h = host.clone();
    b.real("GetVelocityVector", lua.create_function(move |_, guid: Guid| { let v = h.borrow().object_velocity_vector(guid.raw()); Ok((v[0], v[1], v[2])) })?)?;
    let h = host.clone();
    b.real("GetVelocitySquared", lua.create_function(move |_, guid: Guid| { let s = h.borrow().object_velocity(guid.raw()); Ok(s * s) })?)?;
    let h = host.clone();
    b.real("EnablePhysics", lua.create_function(move |_, guid: Guid| Ok(h.borrow_mut().object_set_physics_enabled(guid.raw(), true).then_some(true)))?)?;

    // --- visibility (real: host state) ---
    let h = host.clone();
    b.real("IsVisible", lua.create_function(move |_, guid: Guid| Ok(h.borrow().object_is_visible(guid.raw())))?)?;
    let h = host.clone();
    b.real("SetVisible", lua.create_function(move |_, (guid, on): (Guid, Option<bool>)| Ok(h.borrow_mut().object_set_visible(guid.raw(), on.unwrap_or(true))))?)?;

    // --- hibernation / streaming (real: host state; part of the world-streaming spec) ---
    let h = host.clone();
    // State 2 / not 2; nil for a guid with no SceneObject row (`0x5CF300` / `0x5CF240`).
    b.real("IsAwake", lua.create_function(move |_, guid: Guid| Ok(h.borrow().object_activation_state(guid.raw()).map(|s| s == 2)))?)?;
    let h = host.clone();
    b.real("IsHibernated", lua.create_function(move |_, guid: Guid| Ok(h.borrow().object_activation_state(guid.raw()).map(|s| s != 2)))?)?;
    let h = host.clone();
    // `0x5CF420`: the argument must be a light userdata (`0x59FF50` fails on any other tag, and the cfunc then pushes
    // nil); no argument, nil, or a number is nil.
    b.real("GetHibernationDistance", lua.create_function(move |_, args: MultiValue| {
        let a: Vec<Value> = args.into_iter().collect();
        Ok(object_arg(a.first()).map(|key| h.borrow().object_hibernation_distance(key)))
    })?)?;
    let h = host.clone();
    b.real("SetHibernationDistance", lua.create_function(move |_, (guid, d): (Guid, f32)| { h.borrow_mut().object_set_hibernation_distance(guid.raw(), d); Ok(()) })?)?;

    // --- attachment (real getters) ---
    let h = host.clone();
    // `0x005D13C0`: two objects; a missing one answers false.
    b.real("IsAttached", lua.create_function(move |_, args: MultiValue| {
        let a: Vec<Value> = args.into_iter().collect();
        Ok(match (object_arg(a.first()), object_arg(a.get(1))) {
            (Some(x), Some(y)) if x != 0 && y != 0 => h.borrow().object_is_attached(x, y),
            _ => false,
        })
    })?)?;
    let h = host.clone();
    b.real("GetAttachedObjects", lua.create_function(move |lua, guid: Guid| {
        let t = lua.create_table()?;
        for (i, g) in h.borrow().object_attached_objects(guid.raw()).into_iter().enumerate() {
            t.set(i + 1, Guid(g))?;
        }
        Ok(t)
    })?)?;

    // --- life-adjacent actions (real: host state) ---
    let h = host.clone();
    // `0x5CDD40`: the duration (arg 2, `FUN_0059F780`) is required: without it the call pushes one nil and does
    // nothing. With it, rate = 1/duration (0 when |duration| is under the epsilon `0xB977F8`) goes to the fade
    // list `0x17BFD38`; the object stays alive and valid (PROVEN, scenes/script/object_remove.scene). Returns true.
    b.real("FadeOut", lua.create_function(move |_, (guid, duration, flag): (Guid, Option<f32>, Option<bool>)| {
        let Some(duration) = duration else { return Ok(mercs2_luac::rt::Value::Nil) };
        h.borrow_mut().object_fade_out(guid.raw(), duration, flag.unwrap_or(false));
        Ok(mercs2_luac::rt::Value::Boolean(true))
    })?)?;
    let h = host.clone();
    b.real("SetUnkillable", lua.create_function(move |_, (guid, on, reason): (Guid, Option<bool>, Option<String>)| {
        h.borrow_mut().object_set_unkillable(guid.raw(), on.unwrap_or(true), reason.as_deref());
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("SetInfiniteAmmo", lua.create_function(move |_, (guid, on): (Guid, Option<bool>)| { h.borrow_mut().object_set_infinite_ammo(guid.raw(), on.unwrap_or(true)); Ok(true) })?)?;

    // `0x5CC120`: `(guid, name)`; the guid by `0x59FF50`, the name by `0x59FB00` (the argument as a string, a string or a
    // number, through `0x59F990`, hashed by `0x824270`; a hash of 0 fails). Either failing pushes nil. Else the number is
    // the node's current health in the object's RuntimeNodeHealth row, 0.0 when the object has no row or the row no node.
    let h = host.clone();
    b.real("GetNodeHealth", lua.create_function(move |_, args: MultiValue| {
        let a: Vec<Value> = args.into_iter().collect();
        let Some(guid) = object_arg(a.first()) else { return Ok(None) };
        let name = match a.get(1) {
            Some(Value::String(s)) => String::from_utf8_lossy(&s.as_bytes()).into_owned(),
            Some(Value::Number(n)) => n.to_string(),
            _ => return Ok(None),
        };
        let node = mercs2_formats::hash::pandemic_hash_m2(&name);
        if node == 0 {
            return Ok(None);
        }
        Ok(Some(h.borrow().object_node_health(guid, node)))
    })?)?;
    // `0x005CF790` (`Object.InsideBoundary`) and `0x005CF880` (`Object.OutsideBoundary`): the containment of the object
    // (argument 1) in the region (argument 2), `FUN_005CF6C0`; nil for a missing argument or a guid with no transform.
    // OutsideBoundary is the negation of InsideBoundary's boolean (`0x5CF880`: `FUN_004B86E0` of `cVar1 == 0`). Argument
    // 3 (the corpus passes `true` in `oilcon001.lua:2215`) is not read.
    let h = host.clone();
    b.real("InsideBoundary", lua.create_function(move |_, args: MultiValue| {
        let a: Vec<Value> = args.into_iter().collect();
        Ok(boundary_inside(&h, &a))
    })?)?;
    let h = host.clone();
    b.real("OutsideBoundary", lua.create_function(move |_, args: MultiValue| {
        let a: Vec<Value> = args.into_iter().collect();
        Ok(boundary_inside(&h, &a).map(|inside| !inside))
    })?)?;
    // --- const-default getters (faithful: unmodelled → neutral, so Lua never hits nil) ---
    // `InSeat` (`0x5CD9F0`) answers the key of the seat of the character's `RiderLink`, nil without one. `InVehicle` is
    // answered from the same state; what else the exe's gives is not read (`vz/oilcon001.lua` takes a vehicle from it).
    let h = host.clone();
    b.real("InSeat", lua.create_function(move |_, guid: Guid| Ok(Guid::from(h.borrow().object_seat(guid.raw()))))?)?;
    let h = host.clone();
    b.real("InVehicle", lua.create_function(move |_, guid: Guid| Ok(h.borrow().object_in_seat(guid.raw())))?)?;
    b.real("GetHeightAboveTerrain", lua.create_function(|_, _: MultiValue| Ok(0.0f32))?)?;
    // The winch owner (pool `0x17BF8D8`, by the helicopter's guid; `mercs2_vehicle::winch`).
    // `0x5D1D30`: whether the guid has a winch owner (a boolean, false for none).
    let h = host.clone();
    b.real("HasWinch", lua.create_function(move |_, guid: Guid| Ok(h.borrow().winch_state(guid.raw()).is_some()))?)?;
    // `0x5D1DE0`: the owner's cargo `+0x170` (`0x4B1270`), nil with none or without an owner.
    let h = host.clone();
    b.real("IsWinching", lua.create_function(move |_, guid: Guid| Ok(Guid::from(h.borrow().winch_cargo(guid.raw()).unwrap_or(0))))?)?;
    // `0x5D1EA0`: the owner whose cargo is this object, nil for none.
    let h = host.clone();
    b.real("IsWinched", lua.create_function(move |_, guid: Guid| Ok(Guid::from(h.borrow().winched_by(guid.raw()).unwrap_or(0))))?)?;
    // `0x5D2250`: the name of the owner's state `+0x140`, nil without an owner.
    let h = host.clone();
    b.real("GetWinchState", lua.create_function(move |_, guid: Guid| Ok(h.borrow().winch_state(guid.raw())))?)?;
    // `0x5D2350`: the state named by the second argument's hash; a name not one of the four, or no owner, changes nothing.
    let h = host.clone();
    b.real("SetWinchState", lua.create_function(move |_, (guid, name): (Guid, String)| {
        h.borrow_mut().winch_set_state(guid.raw(), &name);
        Ok(())
    })?)?;
    // `0x5D1FE0`: the cargo (argument 1) placed under the owner's cable and hung (`0x443100`).
    let h = host.clone();
    b.real("AttachCargoToWinch", lua.create_function(move |_, (cargo, owner): (Guid, Guid)| {
        h.borrow_mut().winch_attach(cargo.raw(), owner.raw());
        Ok(())
    })?)?;
    // `0x5D21C0`: the owner lets its cargo go (`0x443450`).
    let h = host.clone();
    b.real("DetachCargoFromWinch", lua.create_function(move |_, owner: Guid| {
        h.borrow_mut().winch_detach(owner.raw());
        Ok(())
    })?)?;
    // Hardpoint queries: faithful stand-in — return the object's own transform (no per-hardpoint rig yet).
    let h = host.clone();
    b.real("GetHardpointPosition", lua.create_function(move |_, (guid, _hp): (Guid, Option<String>)| { let p = h.borrow_mut().object_get_position(guid.raw()); Ok((p[0], p[1], p[2])) })?)?;
    let h = host.clone();
    b.real("GetHardpointYaw", lua.create_function(move |_, (guid, _hp): (Guid, Option<String>)| Ok(h.borrow_mut().object_get_yaw(guid.raw())))?)?;
    b.real("GetHardpointPitch", lua.create_function(|_, _: MultiValue| Ok(0.0f32))?)?;
    // Local→world transform: faithful identity passthrough (returns the point unchanged) so callers get
    // usable coords rather than nil (no per-object basis modelled yet).
    b.real("TransformLocalToWorld", lua.create_function(|_, (_guid, x, y, z): (Guid, f32, f32, f32)| Ok((x, y, z)))?)?;

    // Anchor/attachment: Attach/Detach drive the real host attachment graph (GetParent/IsAttached/
    // GetAttachedObjects read it).
    // `0x005CD1F0`: argument 1 is the object; argument 2 a name (`0x0059FB00`), when one reads it replaces the target
    // with that object's guid (`0x00648D80`: 0 when no name holds it), else the target is the guid read at that index
    // (`0x0059FF50`); then a hardpoint name. The hardpoint's matrix (`0x006886A0`) or else the target's own transform
    // (`0x00665AF0`) takes the object's position and rotation, and the call returns true. Nil when there is no
    // target to read, or no transform to take.
    let h = host.clone();
    b.real(
        "SetTransformToObject",
        lua.create_function(move |lua, args: MultiValue| {
            let a: Vec<Value> = args.into_iter().collect();
            let Some(t) = set_transform_args(lua, &a)? else { return Ok(None) };
            let target = match t.target_name {
                // The exe hashes the name's bytes. Every name the host holds came from a UTF-8 string, so one that
                // is not is a name that is not found: 0.
                Some(name) => std::str::from_utf8(&name).map_or(0, |name| h.borrow_mut().guid_by_name(name)),
                None => t.target,
            };
            Ok(h.borrow_mut().object_set_transform_to_object(t.object, target, t.hardpoint).then_some(true))
        })?,
    )?;
    let h = host.clone();
    // `0x005D1060`: the parent (link owner +0x44), then a hardpoint name when argument 2 is a string
    // (`0x0059FB00` hashes it with `0x00824270`), then the child (+0x60). Pushes true and the attached guid,
    // or nil.
    b.real("Attach", lua.create_function(move |_, args: MultiValue| {
        let a: Vec<Value> = args.into_iter().collect();
        let Some(parent) = object_arg(a.first()) else { return Ok((None, None)) };
        let (hardpoint, at) = match a.get(1) {
            Some(Value::String(s)) => {
                let name = String::from_utf8(s.as_bytes()).map_err(|e| mercs2_luac::rt::Error::RuntimeError(format!("Object.Attach: hardpoint name: {e}")))?;
                (mercs2_formats::hash::pandemic_hash_m2(&name), 2)
            }
            _ => (0, 1),
        };
        let Some(child) = object_arg(a.get(at)) else { return Ok((None, None)) };
        let attached = h.borrow_mut().object_attach(parent, hardpoint, child).map_err(mercs2_luac::rt::Error::RuntimeError)?;
        Ok(match attached {
            Some(g) => (Some(true), Some(Guid(g))),
            None => (None, None),
        })
    })?)?;
    let h = host.clone();
    // `0x005D1280`: (parent, child). A missing or 0 child answers false; a parent that is not the child's
    // owner, nil; else the row comes off and it answers true.
    b.real("Detach", lua.create_function(move |_, args: MultiValue| {
        let a: Vec<Value> = args.into_iter().collect();
        let Some(parent) = object_arg(a.first()) else { return Ok(None) };
        match object_arg(a.get(1)) {
            Some(child) if child != 0 => h.borrow_mut().object_detach(parent, child).map_err(mercs2_luac::rt::Error::RuntimeError),
            _ => Ok(Some(false)),
        }
    })?)?;
    // `0x5D0750` -> `0x5D0650(guid, 0)`: true when the guid has a physics owner (`0x432740`), else nil (`0x5D06C8`..`0x5D06E7`).
    let h = host.clone();
    b.real("DisablePhysics", lua.create_function(move |_, guid: Guid| Ok(h.borrow_mut().object_set_physics_enabled(guid.raw(), false).then_some(true)))?)?;

    // --- animation / gate / impulse / disposer / accel actions → recorded object commands; no
    // runtime reads them. ---
    super::record_all(&mut b, lua, host, "Object", &[
        ("SetPositionToObject", 0x005CCFF0),
        ("PlayAnimation", 0x005D0BD0),
        ("StopAnimation", 0x005D0DF0),
        ("StopAnimationChannel", 0x005D0EE0),
        ("StopAllAnimation", 0x005D0FD0),
        ("PlayMaterialAnimation", 0x005D1660),
        ("StopMaterialAnimation", 0x005D17F0),
        ("OpenGate", 0x005D18E0),
        ("CloseGate", 0x005D19E0),
        ("ApplyImpulse", 0x005CFEE0),
        ("ApplyPointImpulse", 0x005D0060),
        ("ApplyAngularImpulse", 0x005D0230),
        ("QueueAcceleration", 0x005D2480),
        ("BeginQueuedAcceleration", 0x005D2700),
        ("AddQualityRef", 0x005D1B00),
        ("RemoveQualityRef", 0x005D1C70),
        ("AddToDisposer", 0x005D2900),
        ("RemoveFromDisposer", 0x005D29F0),
        ("RevertHibernationDistance", 0x005CF600),
    ])?;

    b.install_global(GLOBAL)
}

#[cfg(test)]
mod fn_vectors_sys3_move {
    //! `0x005CD1F0` (`Object.SetTransformToObject`) against the exe's own bytes: each test reads the vectors file
    //! `mercs2_probe fn-vectors` wrote for the spec (`tests/fn_vectors/<name>.yaml` -> `.vec`), rebuilds the exe's four
    //! stack slots as Lua values, runs [`set_transform_args`] on them, and compares what the exe handed its callees with
    //! what the port reads. The host's `guid_by_name` is not run here: the exe's name stub answers -1 (not found), and the
    //! port's name step gives target 0 for a name, so the comparison uses 0 for a name's target. Found names are not covered.

    use super::set_transform_args;
    use mercs2_formats::fn_vectors::{Case, End, RecordedCall, Vectors};
    use mercs2_formats::hash::pandemic_hash_m2_bytes;
    use mercs2_luac::rt::{LightUserData, Lua, Value};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    /// The TValue tags of the exe's stack (`stk` in the spec): nil, light userdata, string.
    const TAG_NIL: u32 = 0;
    const TAG_LIGHT: u32 = 2;
    const TAG_STRING: u32 = 4;
    /// Where the harness puts the string buffers `tstr1..3`: the first three heap blocks, with their input index.
    const STRINGS: [(u32, usize); 3] = [(0x0E00_0100, 0), (0x0E00_0220, 1), (0x0E00_0340, 2)];
    /// The input index of `L` (the inputs are `tstr1, tstr2, tstr3, L, cib, stk, hb, gs`): its `top` at +8, `base` at +12.
    const L_INPUT: usize = 3;
    /// The input index of `stk` (the inputs are `tstr1, tstr2, tstr3, L, cib, stk, hb, gs`).
    const STK_INPUT: usize = 5;
    /// The output index of `out:stk` (the captures are `eax, out:L, out:stk, calls`).
    const STK_OUTPUT: usize = 2;
    const CALLS_OUTPUT: usize = 3;

    fn load(text: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x005cd1f0"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} did not return", c.index);
        }
        v
    }

    fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"))
    }

    /// The characters of the string at `address`: its buffer's bytes from +0x10 up to the first NUL.
    fn string_at(c: &Case, address: u32) -> Vec<u8> {
        let (_, input) = STRINGS
            .iter()
            .copied()
            .find(|(a, _)| *a == address)
            .unwrap_or_else(|| panic!("case {}: 0x{address:08x} is not one of the string buffers", c.index));
        c.inputs[input][0x10..].split(|&x| x == 0).next().expect("a split yields a piece").to_vec()
    }

    /// The number of arguments the exe saw: `(L->top - L->base) / 8` on its input `L`.
    fn stack_count(c: &Case) -> usize {
        let l = &c.inputs[L_INPUT];
        let (top, base) = (word(l, 8), word(l, 12));
        assert!(top >= base && (top - base) % 8 == 0, "case {}: L->top {top:#x} is not a whole number of slots above base {base:#x}", c.index);
        ((top - base) / 8) as usize
    }

    /// The stack slots the exe saw, as the Lua values `Object.SetTransformToObject` is called with.
    fn stack_values(lua: &Lua, c: &Case) -> Vec<Value> {
        let stk = &c.inputs[STK_INPUT];
        (0..stack_count(c))
            .map(|k| {
                let (value, tag) = (word(stk, 8 * k), word(stk, 8 * k + 4));
                match tag {
                    TAG_NIL => Value::Nil,
                    TAG_LIGHT => Value::LightUserData(LightUserData(value as usize as _)),
                    TAG_STRING => Value::String(lua.create_string(string_at(c, value)).expect("a Lua string")),
                    other => panic!("case {}: slot {k} has tag {other}, which this spec does not make", c.index),
                }
            })
            .collect()
    }

    fn calls_to<'a>(calls: &'a [RecordedCall], stub: &str) -> Vec<&'a RecordedCall> {
        calls.iter().filter(|c| c.stub == stub).collect()
    }

    fn arg(call: &RecordedCall, name: &str) -> u32 {
        call.args.iter().find(|a| a.name == name).unwrap_or_else(|| panic!("{}: no argument {name}", call.stub)).word
    }

    /// Every row: the port reads from the exe's stack what the exe hands its callees, and returns nil exactly when the
    /// exe pushed nil with no call.
    fn check(v: &Vectors) {
        for (i, c) in v.cases.iter().enumerate() {
            let lua = Lua::new().expect("a Lua state");
            let args = stack_values(&lua, c);
            let parsed = set_transform_args(&lua, &args).expect("the port reads the arguments");
            let calls = v.calls(i, CALLS_OUTPUT).expect("the calls decode");
            // The exe pushes its result at its top (slot `count`), so its tag is at 8 * count + 4.
            let pushed_tag = word(&c.outputs[STK_OUTPUT], 8 * stack_count(c) + 4);
            let Some(port) = parsed else {
                // No object: the port answers nil without reading a name, a target or a hardpoint, and the exe pushes nil with no call.
                assert!(calls.is_empty(), "case {}: nil before any call", c.index);
                assert_eq!(pushed_tag, TAG_NIL, "case {}: nil is pushed", c.index);
                continue;
            };

            // Once the object reads, the exe asks for a hardpoint or takes the target's transform: one of the two is always called.
            assert!(calls.iter().any(|c| c.stub == "hardpoint" || c.stub == "get_transform"), "case {}: no transform call", c.index);

            // 0x648D80 is handed the target's name hash exactly when the port has a target name.
            let names = calls_to(&calls, "name_lookup");
            match &port.target_name {
                Some(name) => {
                    assert_eq!(names.len(), 1, "case {}: the name is looked up once", c.index);
                    assert_eq!(arg(names[0], "hash"), pandemic_hash_m2_bytes(name), "case {}: the name hash", c.index);
                }
                None => assert!(names.is_empty(), "case {}: no name, no lookup", c.index),
            }

            // The target the exe hands 0x6886A0 or 0x665AF0 is the port's target (0 where a name is looked up: not found).
            let port_target = if port.target_name.is_some() { 0 } else { port.target as u32 };
            for call in calls.iter().filter(|c| c.stub == "hardpoint" || c.stub == "get_transform") {
                assert_eq!(arg(call, "target"), port_target, "case {}: the target {}", c.index, call.stub);
            }

            // The hardpoint hash the exe hands 0x6886A0 is the port's hardpoint; 0x6886A0 is called exactly when there is one.
            let hardpoints = calls_to(&calls, "hardpoint");
            if port.hardpoint == 0 {
                assert!(hardpoints.is_empty(), "case {}: no hardpoint name, no hardpoint call", c.index);
            } else {
                assert_eq!(hardpoints.len(), 1, "case {}: the hardpoint is asked once", c.index);
                assert_eq!(arg(hardpoints[0], "hash"), port.hardpoint, "case {}: the hardpoint hash", c.index);
            }

            // The object the exe moves (0x6658B0) is the port's object; a SetTransform happens exactly when the exe pushed true.
            let set = calls_to(&calls, "set_transform");
            if let Some(set) = set.first() {
                assert_eq!(set.args[0].word, port.object as u32, "case {}: the object moved", c.index);
                assert_eq!(set.args.len(), 2, "case {}: one stack word and the transform register", c.index);
            }
            assert_eq!(set.is_empty(), pushed_tag == TAG_NIL, "case {}: true is pushed exactly when SetTransform ran", c.index);
        }
    }

    #[test]
    fn fn_005cd1f0_set_transform_to_object() {
        check(&load(include_str!("../../tests/fn_vectors/005cd1f0.vec")));
    }

    /// The hardpoint stub answers 0: every hardpoint takes the GetTransform path.
    #[test]
    fn fn_005cd1f0_hardpoint_zero() {
        check(&load(include_str!("../../tests/fn_vectors/005cd1f0_hp0.vec")));
    }

    /// The hardpoint and GetTransform stubs answer 0: a target with no transform pushes nil and skips SetTransform.
    #[test]
    fn fn_005cd1f0_transform_zero() {
        check(&load(include_str!("../../tests/fn_vectors/005cd1f0_hp0_gt0.vec")));
    }

    /// No argument: the exe's first branch pushes nil with no call.
    #[test]
    fn fn_005cd1f0_no_argument() {
        check(&load(include_str!("../../tests/fn_vectors/005cd1f0_n0.vec")));
    }

    /// The edges of the readers: an empty name does not advance the index, a light guid 0 is an object.
    #[test]
    fn fn_005cd1f0_edges() {
        check(&load(include_str!("../../tests/fn_vectors/005cd1f0_edges.vec")));
    }
}
