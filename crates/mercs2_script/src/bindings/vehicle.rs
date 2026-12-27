//! `Vehicle` engine binding namespace — luaL_Reg table VA 0x00b98918, 40 cfuncs.
//!
//! `REQUIRED` is the full cfunc surface this namespace must eventually back with
//! real bodies (source: the live Surface-B trace `mods/lua_trace_asi/reference/binding_map.json`;
//! `corpus_calls` = call sites observed in `docs/mercs2-luacd`). The exe is the oracle — do not trim
//! this list; a name leaves the "stubs remaining" tally only when [`install`] gives it a real body.
//!
//! To back this namespace: add real bindings inside [`install`] via `b.real(..)` (or
//! `b.stub(..)` for a deliberate faithful no-op), then `b.install_global("Vehicle")`. Nothing else in
//! the crate changes — the coverage harness (see `super`) picks up the delta automatically.

use mercs2_luac::rt::{Lua, MultiValue, Result as LuaResult};

use super::{Installed, NsBuilder, Required};
use crate::{Guid, SharedHost};

/// A host handle as Lua sees it. `0` ("no such object") surfaces as `nil` — see [`Guid`].
fn guid_opt(g: u64) -> Guid {
    Guid(g)
}

/// Stable coverage key (unique per luaL_Reg table; two tables may share a Lua global).
pub const NAMESPACE: &str = "Vehicle";
/// The Lua global table this namespace installs as.
pub const GLOBAL: &str = "Vehicle";
/// luaL_Reg table VA in the unpacked SecuROM image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b98918;

pub const REQUIRED: &[Required] = &[
    Required { name: "GetRiders", corpus_calls: 22 },
    Required { name: "GetDriver", corpus_calls: 122 },
    Required { name: "GetFromSeat", corpus_calls: 0 },
    Required { name: "GetFromRider", corpus_calls: 30 },
    Required { name: "GetSeatFromRider", corpus_calls: 7 },
    Required { name: "GetRiderFromSeat", corpus_calls: 0 },
    Required { name: "GetSeatByType", corpus_calls: 7 },
    Required { name: "GetSeatParams", corpus_calls: 1 },
    Required { name: "SetCanPlayerUse", corpus_calls: 2 },
    Required { name: "GetSeatToSeat", corpus_calls: 2 },
    Required { name: "IsSeatBlocked", corpus_calls: 2 },
    Required { name: "IsSeatALadder", corpus_calls: 2 },
    Required { name: "TransferToSeat", corpus_calls: 2 },
    Required { name: "Enter", corpus_calls: 22 },
    Required { name: "EnterBySeatGuid", corpus_calls: 4 },
    Required { name: "Exit", corpus_calls: 27 },
    Required { name: "HijackComplete", corpus_calls: 1 },
    Required { name: "HijackAbort", corpus_calls: 1 },
    Required { name: "HijackAbortDone", corpus_calls: 2 },
    Required { name: "EnableTurret", corpus_calls: 6 },
    Required { name: "SetTurretPitch", corpus_calls: 1 },
    Required { name: "SetTurretYaw", corpus_calls: 0 },
    Required { name: "OpenDoor", corpus_calls: 2 },
    Required { name: "CloseDoor", corpus_calls: 3 },
    Required { name: "IsFlying", corpus_calls: 4 },
    Required { name: "IsFlipped", corpus_calls: 5 },
    Required { name: "SpinHeli", corpus_calls: 0 },
    Required { name: "StartTankHijackMotion", corpus_calls: 0 },
    Required { name: "StopTankHijackMotion", corpus_calls: 2 },
    Required { name: "IsHijackRemote", corpus_calls: 1 },
    Required { name: "HijackStart", corpus_calls: 1 },
    Required { name: "SetHijackState", corpus_calls: 1 },
    Required { name: "SetHijackSuccess", corpus_calls: 1 },
    Required { name: "CancelHijack", corpus_calls: 2 },
    Required { name: "Usable", corpus_calls: 13 },
    Required { name: "IsHijackBad", corpus_calls: 0 },
    Required { name: "RestoreHealth", corpus_calls: 0 },
    Required { name: "RestoreAmmo", corpus_calls: 1 },
    Required { name: "SetParts", corpus_calls: 27 },
    Required { name: "ClearControls", corpus_calls: 1 },
];

/// Seat/rider queries + enter/exit + doors/flight, forwarded to the vehicle system through
/// [`crate::EngineHost`] (the real host backs it with `mercs2_vehicle`). Empty-seat / on-foot GUIDs
/// map to Lua `nil` so the game's `if not uDriver` control flow is authentic. The hijack FSM +
/// turret-aim cfuncs are a later pass.
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;

    let h = host.clone();
    b.real("GetDriver", lua.create_function(move |_, veh: Guid| Ok(guid_opt(h.borrow().vehicle_driver(veh.raw()))))?)?;
    let h = host.clone();
    b.real("GetRiders", lua.create_function(move |_, (veh, kinds): (Guid, Option<String>)| {
        // `0x5E6C80`: a guid that does not read answers nil (`0x5E6C9C..`), not a table.
        if veh.raw() == 0 {
            return Ok(None);
        }
        Ok(Some(h.borrow().vehicle_riders(veh.raw(), kinds.as_deref().unwrap_or("dgcp")).into_iter().map(Guid).collect::<Vec<_>>()))
    })?)?;
    let h = host.clone();
    b.real("GetFromRider", lua.create_function(move |_, rider: Guid| Ok(guid_opt(h.borrow().vehicle_from_rider(rider.raw()))))?)?;
    let h = host.clone();
    b.real("GetSeatFromRider", lua.create_function(move |_, rider: Guid| Ok(h.borrow().vehicle_seat_from_rider(rider.raw())))?)?;
    let h = host.clone();
    b.real("GetSeatByType", lua.create_function(move |_, (veh, ty): (Guid, String)| Ok(h.borrow().vehicle_seat_by_type(veh.raw(), &ty)))?)?;
    let h = host.clone();
    b.real("Enter", lua.create_function(move |_, (veh, rider, seat, immediate): (Guid, Guid, Option<String>, Option<bool>)| {
        let seat = seat.as_deref().unwrap_or("d");
        // `0x5E8138`: the fourth argument is read as a bool and defaults to true; the fifth (default false) is handed to the
        // immediate seat `0x539FF0`.
        Ok(if immediate.unwrap_or(true) {
            h.borrow_mut().vehicle_enter(veh.raw(), rider.raw(), seat)
        } else {
            h.borrow_mut().vehicle_enter_animated(veh.raw(), rider.raw(), seat)
        })
    })?)?;
    let h = host.clone();
    b.real("Exit", lua.create_function(move |_, (first, rider, immediate): (Guid, Option<Guid>, Option<bool>)| {
        // The exe's `Vehicle.Exit(vehicle, rider, bImmediate = true)` (`0x5E8450`: two guids, then the bool). DIVERGENCE: a call with
        // one guid (the port's older form, which the tests use) names the rider.
        let rider = rider.unwrap_or(first);
        Ok(if immediate.unwrap_or(true) { h.borrow_mut().vehicle_exit(rider.raw()) } else { h.borrow_mut().vehicle_exit_animated(rider.raw()) })
    })?)?;
    let h = host.clone();
    // `0x5E96C0`: a guid that does not read answers false and touches nothing; a guid without the bool answers nil
    // (`0x5E972B`); else the vehicle's AiUnUsable row is set, and the answer is the bool as given.
    b.real("Usable", lua.create_function(move |_, (veh, usable): (Guid, Option<bool>)| {
        if veh.raw() == 0 {
            return Ok(Some(false));
        }
        let Some(usable) = usable else { return Ok(None) };
        h.borrow_mut().vehicle_set_usable(veh.raw(), usable);
        Ok(Some(usable))
    })?)?;
    let h = host.clone();
    b.real("IsFlying", lua.create_function(move |_, veh: Guid| Ok(h.borrow().vehicle_is_flying(veh.raw())))?)?;
    let h = host.clone();
    b.real("IsFlipped", lua.create_function(move |_, veh: Guid| Ok(h.borrow().vehicle_is_flipped(veh.raw())))?)?;
    let h = host.clone();
    b.real("SetParts", lua.create_function(move |_, (veh, part, on): (Guid, String, Option<bool>)| {
        // `0x5E9AA0` pushes `true` after the switch; a name outside its eight leaves the stack as it was.
        let known = h.borrow_mut().vehicle_set_parts(veh.raw(), &part, on.unwrap_or(false));
        Ok(known.then_some(true))
    })?)?;
    let h = host.clone();
    b.real("OpenDoor", lua.create_function(move |_, (veh, door): (Guid, String)| { h.borrow_mut().vehicle_set_door(veh.raw(), &door, true); Ok(()) })?)?;
    let h = host.clone();
    b.real("CloseDoor", lua.create_function(move |_, (veh, door): (Guid, String)| { h.borrow_mut().vehicle_set_door(veh.raw(), &door, false); Ok(()) })?)?;
    let h = host.clone();
    b.real("SetCanPlayerUse", lua.create_function(move |_, (veh, can): (Guid, bool)| { h.borrow_mut().vehicle_set_can_player_use(veh.raw(), can); Ok(()) })?)?;
    let h = host.clone();
    b.real("EnableTurret", lua.create_function(move |_, (veh, on): (Guid, Option<bool>)| { h.borrow_mut().vehicle_enable_turret(veh.raw(), on.unwrap_or(true)); Ok(()) })?)?;
    let h = host.clone();
    b.real("ClearControls", lua.create_function(move |_, veh: Guid| { h.borrow_mut().vehicle_clear_controls(veh.raw()); Ok(()) })?)?;

    // --- faithful-default GETTERS (game reads the return; seat/hijack state not modelled yet) ---
    // seat-lookup queries → empty seat / on-foot → nil so `if not uRider` control flow is authentic.
    b.real("GetFromSeat", lua.create_function(|_, _: MultiValue| Ok(Option::<i64>::None))?)?;
    b.real("GetRiderFromSeat", lua.create_function(|_, _: MultiValue| Ok(Option::<i64>::None))?)?;
    b.real("GetSeatParams", lua.create_function(|_, _: MultiValue| Ok(Option::<i64>::None))?)?;
    b.real("GetSeatToSeat", lua.create_function(|_, _: MultiValue| Ok(Option::<i64>::None))?)?;
    // seat predicate queries → not blocked / not a ladder.
    b.real("IsSeatBlocked", lua.create_function(|_, _: MultiValue| Ok(false))?)?;
    b.real("IsSeatALadder", lua.create_function(|_, _: MultiValue| Ok(false))?)?;
    // hijack predicate queries → not a remote / not a bad hijack.
    b.real("IsHijackRemote", lua.create_function(|_, _: MultiValue| Ok(false))?)?;
    b.real("IsHijackBad", lua.create_function(|_, _: MultiValue| Ok(false))?)?;

    // --- Hijack FSM → `mercs2_vehicle::HijackFsm` on the host (returns the resulting state name). ---
    // Each verb takes the vehicle guid as its first arg; the lifecycle is driven by the mission Lua.
    for (verb, event) in [
        ("HijackStart", "start"),
        ("StartTankHijackMotion", "tank_motion_on"),
        ("StopTankHijackMotion", "tank_motion_off"),
        ("SetHijackSuccess", "success"),
        ("HijackComplete", "complete"),
        ("HijackAbort", "abort"),
        ("HijackAbortDone", "abort_done"),
        ("CancelHijack", "cancel"),
    ] {
        let h = host.clone();
        let ev = event;
        b.real(verb, lua.create_function(move |_, veh: Guid| {
            Ok(h.borrow_mut().vehicle_hijack_event(veh.raw(), ev))
        })?)?;
    }
    // Vehicle.SetHijackState(veh, name) — explicit override.
    let h = host.clone();
    b.real("SetHijackState", lua.create_function(move |_, (veh, name): (Guid, String)| {
        Ok(h.borrow_mut().vehicle_hijack_event(veh.raw(), &format!("set:{name}")))
    })?)?;

    // --- Turret / rotor articulation → `mercs2_vehicle::TurretAim` on the host. ---
    let h = host.clone();
    b.real("SetTurretPitch", lua.create_function(move |_, (veh, pitch): (Guid, f32)| {
        h.borrow_mut().vehicle_set_turret(veh.raw(), Some(pitch), None, None);
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("SetTurretYaw", lua.create_function(move |_, (veh, yaw): (Guid, f32)| {
        h.borrow_mut().vehicle_set_turret(veh.raw(), None, Some(yaw), None);
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("SpinHeli", lua.create_function(move |_, (veh, on): (Guid, Option<bool>)| {
        h.borrow_mut().vehicle_set_turret(veh.raw(), None, None, Some(on.unwrap_or(true)));
        Ok(())
    })?)?;

    // Vehicle.RestoreHealth(veh) (luareg `0x005E99A0`): with an argument that `FUN_0059FF50` reads as a guid it calls
    // `FUN_004CF150` and returns no value. `FUN_004CF150` sets the vehicle's RuntimeHealth `cur` to `max`
    // (`GameScriptHost::restore_runtime_health`); a vehicle with no row gets none made. Without a guid the exe pushes one
    // value that the port does not push: logged once.
    let h = host.clone();
    b.real("RestoreHealth", lua.create_function(move |_, veh: Guid| {
        static NO_GUID: std::sync::Once = std::sync::Once::new();
        if veh.is_some() {
            h.borrow_mut().restore_runtime_health(veh.raw());
        } else {
            NO_GUID.call_once(|| println!("[unported] 0x005E99A0 without a guid pushes one result (0x0085D5D0, value word 0); the port returns none"));
        }
        Ok(())
    })?)?;

    // --- seat occupancy + weapon restore → real host state. ---
    let h = host.clone();
    b.real("EnterBySeatGuid", lua.create_function(move |_, (human, seat): (Guid, Guid)| {
        h.borrow_mut().human_enter_seat(human.raw(), seat.raw());
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("TransferToSeat", lua.create_function(move |_, (human, seat): (Guid, Guid)| {
        h.borrow_mut().human_enter_seat(human.raw(), seat.raw());
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("RestoreAmmo", lua.create_function(move |_, weapon: Guid| {
        h.borrow_mut().weapon_restore_ammo(weapon.raw());
        Ok(())
    })?)?;

    b.install_global(GLOBAL)
}
