//! `Human` engine binding namespace — luaL_Reg table VA 0x00b99ef0, 21 cfuncs.
//!
//! `REQUIRED` is the full cfunc surface this namespace must eventually back with
//! real bodies (source: the live Surface-B trace `mods/lua_trace_asi/reference/binding_map.json`;
//! `corpus_calls` = call sites observed in `docs/mercs2-luacd`). The exe is the oracle — do not trim
//! this list; a name leaves the "stubs remaining" tally only when [`install`] gives it a real body.
//!
//! To back this namespace: add real bindings inside [`install`] via `b.real(..)` (or
//! `b.stub(..)` for a deliberate faithful no-op), then `b.install_global("Human")`. Nothing else in
//! the crate changes — the coverage harness (see `super`) picks up the delta automatically.

use mercs2_luac::rt::{Lua, MultiValue, Result as LuaResult, Value};

use crate::{Guid, SharedHost};
use super::{Installed, NsBuilder, Required};

/// Stable coverage key (unique per luaL_Reg table; two tables may share a Lua global).
pub const NAMESPACE: &str = "Human";
/// The Lua global table this namespace installs as.
pub const GLOBAL: &str = "Human";
/// luaL_Reg table VA in the unpacked SecuROM image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b99ef0;

pub const REQUIRED: &[Required] = &[
    Required { name: "DoAction", corpus_calls: 8 },
    Required { name: "SetState", corpus_calls: 24 },
    Required { name: "Knockdown", corpus_calls: 4 },
    Required { name: "SetPreemptiveRagdoll", corpus_calls: 4 },
    Required { name: "ForceExitSeatNoSnap", corpus_calls: 10 },
    Required { name: "Emote", corpus_calls: 0 },
    Required { name: "PlayRawAnimation", corpus_calls: 9 },
    Required { name: "PersistTransform", corpus_calls: 5 },
    Required { name: "IsSwimming", corpus_calls: 2 },
    Required { name: "IsCarrying", corpus_calls: 5 },
    Required { name: "Drop", corpus_calls: 5 },
    Required { name: "IsGrappling", corpus_calls: 3 },
    Required { name: "StopGrappling", corpus_calls: 3 },
    Required { name: "EnableWeapons", corpus_calls: 2 },
    Required { name: "DisableWeapons", corpus_calls: 27 },
    Required { name: "SetFireLock", corpus_calls: 4 },
    Required { name: "EquipWeapon", corpus_calls: 0 },
    Required { name: "StowWeapon", corpus_calls: 0 },
    Required { name: "SetAllowCorpseCleanup", corpus_calls: 3 },
    Required { name: "Scrub", corpus_calls: 2 },
    Required { name: "SetJostleEnabled", corpus_calls: 2 },
];

/// Argument 1 as the guid reader `0x59FF50` takes it: a handle (light userdata) or nothing.
fn handle_arg(args: &MultiValue) -> Option<Guid> {
    match (!args.is_empty()).then(|| args.get(0)) {
        Some(v @ Value::LightUserData(_)) => Some(Guid::from_value(&v)),
        _ => None,
    }
}

/// Humanoid state surface. `SetState`/`DoAction` (the boot-relevant teleport + civ/hijack drivers) and
/// the carry/swim/grapple queries are **real** — they record onto / read the host's per-human state.
/// The remaining animation/weapon/ragdoll *actions* (Knockdown, PlayRawAnimation, DisableWeapons, …)
/// are faithful no-ops: this build has no ragdoll/weapon-lock runtime, so the game's Lua control flow
/// runs unchanged and simply produces no ragdoll/anim side effect.
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;

    // --- driven state (real: recorded on the host, keyed by GUID) ---
    // Human.SetState(guid, stance, action) — mrxutil.lua:314 teleport calls ("upright","idle"); the
    // civ/hijack tables drive ("InVehicle", <animation>). `action` is optional (SetState(g,"Cower")).
    let h = host.clone();
    b.real(
        "SetState",
        lua.create_function(move |_, (guid, stance, action): (Guid, String, Option<String>)| {
            h.borrow_mut().human_set_state(guid.raw(), &stance, action.as_deref().unwrap_or(""));
            Ok(())
        })?,
    )?;
    let h = host.clone();
    b.real(
        "DoAction",
        lua.create_function(move |_, (guid, action): (Guid, String)| {
            h.borrow_mut().human_do_action(guid.raw(), &action);
            Ok(())
        })?,
    )?;

    // --- queries (real: read host state) ---
    // `IsSwimming` (`0x5BDC00`), `IsCarrying` (`0x5BDD10`), `IsGrappling` (`0x5BDF00`): a handle argument the guid reader
    // `0x59FF50` takes answers the query as one boolean; an absent argument or one that is not a handle answers one nil.
    for name in ["IsSwimming", "IsCarrying", "IsGrappling"] {
        let h = host.clone();
        b.real(name, lua.create_function(move |_, args: MultiValue| {
            Ok(match handle_arg(&args) {
                Some(guid) => {
                    let host = h.borrow();
                    Value::Boolean(match name {
                        "IsSwimming" => host.human_is_swimming(guid.raw()),
                        "IsCarrying" => host.human_is_carrying(guid.raw()),
                        _ => host.human_is_grappling(guid.raw()),
                    })
                }
                None => Value::Nil,
            })
        })?)?;
    }

    // --- weapon / ragdoll / grapple / carry / jostle flags → the real per-human flag store ---
    let h = host.clone();
    b.real("EnableWeapons", lua.create_function(move |_, g: Guid| { h.borrow_mut().human_enable_weapons(g.raw(), true); Ok(()) })?)?;
    let h = host.clone();
    b.real("DisableWeapons", lua.create_function(move |_, g: Guid| { h.borrow_mut().human_enable_weapons(g.raw(), false); Ok(()) })?)?;
    let h = host.clone();
    b.real("SetFireLock", lua.create_function(move |_, (g, on): (Guid, Option<bool>)| { h.borrow_mut().human_set_fire_lock(g.raw(), on.unwrap_or(true)); Ok(()) })?)?;
    let h = host.clone();
    b.real("Knockdown", lua.create_function(move |_, (g, duration): (Guid, f32)| { h.borrow_mut().human_knockdown(g.raw(), duration); Ok(()) })?)?;
    let h = host.clone();
    // `SetPreemptiveRagdoll` (`0x5BD9B0`): an absent or non-handle argument 1 answers one nil; otherwise the byte
    // `[component+0xC0]` is set to 1 whatever argument 2 holds (the exe never reads it); answers nothing.
    b.real("SetPreemptiveRagdoll", lua.create_function(move |_, args: MultiValue| {
        let Some(g) = handle_arg(&args) else { return Ok(MultiValue::from_vec(vec![Value::Nil])) };
        h.borrow_mut().human_set_ragdoll(g.raw(), true);
        Ok(MultiValue::new())
    })?)?;
    let h = host.clone();
    b.real("StopGrappling", lua.create_function(move |_, g: Guid| { h.borrow_mut().human_stop_grappling(g.raw()); Ok(()) })?)?;
    let h = host.clone();
    // `Drop` (`0x5BDDD0`): an absent or non-handle argument 1 answers one nil. The exe then reads argument 2 as a flag
    // (`0x59F6D0`), answers false for an entity without the `+0x3C & 0x800` carrying bit, and otherwise calls `0x4F9E10`
    // and answers true; the port's host has the drop only, so the answer is left out (`[unported]` is the host's).
    b.real("Drop", lua.create_function(move |_, args: MultiValue| {
        let Some(g) = handle_arg(&args) else { return Ok(MultiValue::from_vec(vec![Value::Nil])) };
        h.borrow_mut().human_drop_carried(g.raw());
        Ok(MultiValue::new())
    })?)?;
    let h = host.clone();
    b.real("SetJostleEnabled", lua.create_function(move |_, (g, on): (Guid, Option<bool>)| { h.borrow_mut().human_set_jostle(g.raw(), on.unwrap_or(true)); Ok(()) })?)?;
    let h = host.clone();
    b.real("SetAllowCorpseCleanup", lua.create_function(move |_, (g, on): (Guid, Option<bool>)| { h.borrow_mut().human_set_corpse_cleanup(g.raw(), on.unwrap_or(true)); Ok(()) })?)?;
    let h = host.clone();
    b.real("EquipWeapon", lua.create_function(move |_, g: Guid| { h.borrow_mut().human_set_weapon_drawn(g.raw(), true); Ok(()) })?)?;
    let h = host.clone();
    b.real("StowWeapon", lua.create_function(move |_, g: Guid| { h.borrow_mut().human_set_weapon_drawn(g.raw(), false); Ok(()) })?)?;
    // Emote / raw animation → recorded as the human's current action (drives the anim selector).
    let h = host.clone();
    b.real("Emote", lua.create_function(move |_, (g, name, full, looping, keep, blend, driven): (Guid, Option<String>, Option<bool>, Option<bool>, Option<bool>, Option<f32>, Option<bool>)| {
        let Some(name) = name else { return Ok(None) };
        let args = crate::HumanEmoteArgs { raw: false, full_body: full.unwrap_or(false), looping: looping.unwrap_or(false), keep_blend: keep.unwrap_or(true), blend: blend.unwrap_or(-1.0), driven: driven.unwrap_or(false) };
        Ok(h.borrow_mut().human_emote(g.raw(), &name, args).then_some(true))
    })?)?;
    let h = host.clone();
    b.real("PlayRawAnimation", lua.create_function(move |_, (g, name, looping, keep, blend, driven): (Guid, Option<String>, Option<bool>, Option<bool>, Option<f32>, Option<bool>)| {
        let Some(name) = name else { return Ok(None) };
        let args = crate::HumanEmoteArgs { raw: true, full_body: false, looping: looping.unwrap_or(false), keep_blend: keep.unwrap_or(true), blend: blend.unwrap_or(-1.0), driven: driven.unwrap_or(false) };
        Ok(h.borrow_mut().human_emote(g.raw(), &name, args).then_some(true))
    })?)?;

    // ForceExitSeatNoSnap → clear the human's seat occupancy (real host state).
    let h = host.clone();
    // `0x5BD1E0`: the handle goes to `0x53AD30(guid, 0)`, nothing answered; an absent or non-handle argument answers one nil.
    b.real("ForceExitSeatNoSnap", lua.create_function(move |_, args: MultiValue| {
        let Some(g) = handle_arg(&args) else { return Ok(MultiValue::from_vec(vec![Value::Nil])) };
        h.borrow_mut().human_exit_seat(g.raw());
        Ok(MultiValue::new())
    })?)?;

    // Transform persistence + scrub → recorded Human commands; nothing reads them.
    super::record_all(&mut b, lua, host, "Human", &[("PersistTransform", 0x005BDA70), ("Scrub", 0x005BE730)])?;

    b.install_global(GLOBAL)
}
