//! `Airstrike` engine binding namespace — luaL_Reg table VA 0x00b9a8c8, 12 cfuncs.
//!
//! `REQUIRED` is the full cfunc surface this namespace must eventually back with
//! real bodies (source: the live Surface-B trace `mods/lua_trace_asi/reference/binding_map.json`;
//! `corpus_calls` = call sites observed in `docs/mercs2-luacd`). The exe is the oracle — do not trim
//! this list; a name leaves the "stubs remaining" tally only when [`install`] gives it a real body.
//!
//! To back this namespace: add real bindings inside [`install`] via `b.real(..)` (or
//! `b.stub(..)` for a deliberate faithful no-op), then `b.install_global("Airstrike")`. Nothing else in
//! the crate changes — the coverage harness (see `super`) picks up the delta automatically.

use mercs2_luac::rt::{Lua, MultiValue, Result as LuaResult};

use crate::{Guid, SharedHost};
use super::{Installed, NsBuilder, Required};

/// Stable coverage key (unique per luaL_Reg table; two tables may share a Lua global).
pub const NAMESPACE: &str = "Airstrike";
/// The Lua global table this namespace installs as.
pub const GLOBAL: &str = "Airstrike";
/// luaL_Reg table VA in the unpacked SecuROM image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b9a8c8;

pub const REQUIRED: &[Required] = &[
    Required { name: "SpawnCarpetBombLine", corpus_calls: 2 },
    Required { name: "SpawnPlaneNew", corpus_calls: 0 },
    Required { name: "SpawnOrdnance", corpus_calls: 20 },
    Required { name: "SpawnTargettedOrdnance", corpus_calls: 7 },
    Required { name: "ConeSpawn", corpus_calls: 14 },
    Required { name: "FindExitPoint", corpus_calls: 0 },
    Required { name: "EquipDesignator", corpus_calls: 3 },
    Required { name: "RemoveDesignator", corpus_calls: 2 },
    Required { name: "RefillDesignator", corpus_calls: 2 },
    Required { name: "Flyby", corpus_calls: 21 },
    Required { name: "SpawnDirectedObject", corpus_calls: 3 },
    Required { name: "FindDesignatorOwner", corpus_calls: 1 },
];

/// Support / airstrike spawns + laser designator. Spawning ordnance/planes and the designator
/// lifecycle drive systems we don't own yet, so those are faithful no-ops; the two queries
/// (`FindExitPoint`, `FindDesignatorOwner`) return a faithful nil (no result). A later system backs the
/// spawns with the real support system (see report — needs `airstrike_*` / spawn host methods).
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;

    // FindDesignatorOwner → the real per-player designator registry. The owner is a player handle, so
    // it leaves as lightuserdata; `0` becomes nil, which is what `mrxsupportmanager.lua:138`'s
    // `if uPlayerGuid then` guard needs before it indexes `CurrentlyEquippedSupport[uPlayerGuid]`
    // (:139) — the same table other call sites key with a `"userdata"`-checked player handle.
    let h = host.clone();
    b.real("FindDesignatorOwner", lua.create_function(move |_, _: MultiValue| {
        Ok(Guid(h.borrow().airstrike_designator_owner()))
    })?)?;
    // No exit-point pathing yet. This returns a *position*, not a handle, so it stays a plain nil.
    b.real("FindExitPoint", lua.create_function(|_, _: MultiValue| Ok(Option::<f32>::None))?)?;

    // Designator lifecycle → the real per-player designator state.
    let h = host.clone();
    b.real("EquipDesignator", lua.create_function(move |_, p: Guid| { h.borrow_mut().airstrike_equip_designator(p.raw()); Ok(()) })?)?;
    let h = host.clone();
    b.real("RemoveDesignator", lua.create_function(move |_, p: Guid| { h.borrow_mut().airstrike_remove_designator(p.raw()); Ok(()) })?)?;
    let h = host.clone();
    b.real("RefillDesignator", lua.create_function(move |_, p: Guid| { h.borrow_mut().airstrike_refill_designator(p.raw()); Ok(()) })?)?;

    // Ordnance/plane spawns → recorded airstrike requests (kind + position); nothing spawns them.
    for (name, kind, cfunc) in [
        ("SpawnOrdnance", "ordnance", 0x005AC550),
        ("SpawnTargettedOrdnance", "targetted_ordnance", 0x005AC7A0),
        ("SpawnCarpetBombLine", "carpet_bomb", 0x005ACB70),
        ("SpawnPlaneNew", "plane", 0x005AD240),
        ("ConeSpawn", "cone", 0x005ACA50),
        ("Flyby", "flyby", 0x005AD650),
        ("SpawnDirectedObject", "directed_object", 0x005AD860),
    ] {
        let h = host.clone();
        let k = kind;
        let unported = super::UnportedVerb::new(&format!("Airstrike.{name}"), cfunc);
        b.real(name, lua.create_function(move |_, args: MultiValue| {
            // Pull the first three numeric args as the spawn position (common leading-arg shape).
            // Lua integers and floats both count (as_f32 only matches floats).
            let nums: Vec<f32> = args
                .iter()
                .filter_map(|v| v.as_f32().or_else(|| v.as_i64().map(|i| i as f32)))
                .collect();
            let pos = [
                nums.first().copied().unwrap_or(0.0),
                nums.get(1).copied().unwrap_or(0.0),
                nums.get(2).copied().unwrap_or(0.0),
            ];
            let acted = h.borrow_mut().airstrike_spawn(k, pos);
            unported.note(acted);
            Ok(())
        })?)?;
    }

    b.install_global(GLOBAL)
}
