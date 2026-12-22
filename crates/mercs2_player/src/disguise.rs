//! Vehicle disguise — **two mechanisms wearing four similar names**
//! (`player_code_map.md` §7).
//!
//! This is the single easiest part of the `Player` surface to get wrong, because the four cfuncs read
//! like one feature and are not:
//!
//! | cfunc | VA | resolves | acts on |
//! |---|---|---|---|
//! | `SetVehicleDisguise(bEnable)` | `0x005E00B0` | **nothing** | the global byte `[0x01176106]` |
//! | `GetVehicleDisguise()` | `0x005E0130` | **nothing** | the global byte `[0x01176106]` |
//! | `VehicleDisguise({Player=…})` | `0x005E02A0` | `FUN_006CDB70` (**character**) | per-player `+0x430/+0x434/+0x438` |
//! | `GetVehicleDisguiseState({Player=…})` | `0x005E0470` | `FUN_006CDB70` (**character**) | per-player, based at `+0x3A8` |
//!
//! The first pair does **no lookup at all** — `0x005E0100 mov byte [0x1176106], dl` and
//! `0x005E0131 mov bl, byte [0x1176106]`. That byte is also read by `Object.IsDisguised`
//! (`FUN_005CEF20`), and the Lua guards on it: `if not Player.GetVehicleDisguise() then return end`
//! (`wiftutorialvehicledisguise.lua:26`). It is a **global feature gate for the whole disguise
//! system**, not a per-player setting. It lives on [`crate::PlayerWorld`], not here.
//!
//! ## Argument shape — an earlier revision got this wrong
//!
//! `VehicleDisguise` and `GetVehicleDisguiseState` take a **named table**, and its `Player = ` key holds
//! a **character** guid, not a player guid:
//!
//! ```lua
//! Player.VehicleDisguise({Player = uRider, Callback = DisguiseChangedCallback})  -- :18
//! local bState = Player.GetVehicleDisguiseState({Player = uRider})               -- :35
//! Player.VehicleDisguise({Player = uRider, Remove = true})                       -- :97
//! ```
//!
//! where `local uRider = Player.GetLocalCharacter()`. An earlier revision typed `VehicleDisguise` as
//! `Option<bool>` and drops the table entirely, which loses the callback *and* the handle.
//!
//! ## The state's type
//!
//! `GetVehicleDisguiseState` (`0x005E0470`) returns **two Lua values** (the sum of the two push counts at
//! `0x005E0551`): a boolean from `FUN_006ABC30` through `FUN_004B86E0` — the global gate and bit 1 of `+0x438`, and
//! a number from `FUN_006ABC50` through `FUN_004B29C0`. The first is what `tostring(state) == "true"`
//! (`wiftutorialvehicledisguise.lua:37,41`) reads. A player that does not resolve answers no value.
// CONFIRM-LIVE: bp at 0x005E0527 to read the real return, which also closes FUN_006CDB70's M→H.

use crate::object::PlayerObject;

/// The parsed `{Player = …, Callback = …, Remove = …}` table `Player.VehicleDisguise` takes.
///
/// `callback` is `true` when the table carried one — the `mlua::Function` itself is retained by the
/// binding layer and referenced through a [`crate::callbacks::CallbackId`], never held here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisguiseRequest {
    /// The `Player = ` key — ⚠ a **character** guid.
    pub character: u64,
    /// Whether `Remove = true` was set (the teardown call at `wiftutorialvehicledisguise.lua:97`).
    pub remove: bool,
    /// The `AutoRemove = ` key (a boolean, false when absent): stored in bit 3 of `+0x438`.
    pub auto_remove: bool,
}

/// Apply a [`DisguiseRequest`] to the player possessing `request.character`: `FUN_005E02A0`.
///
/// Returns the slot of the player found, `None` for a miss (the exe answers no value then: `0x005E02A0` returns 0).
///
/// `Remove` clears the stored callback pair `+0x430` / `+0x434` and nothing else (`0x005E0389`); the caller unbinds
/// [`crate::callbacks::CallbackSlot::DisguiseChanged`] for it. Without `Remove`, `+0x438` bit 3 is **set** to `AutoRemove`
/// (`0x005E040F..0x005E0424`: `add cl,cl` x3, `xor`, `and 8`, `xor`) and the callback pair is stored
/// (`0x005E041B`, `0x005E0431`; the caller binds it). Nothing is called here: the exe's reader of the stored pair is
/// not ported, so [`crate::callbacks::CallbackSlot::DisguiseChanged`] is never fired by this crate.
pub fn apply(roster: &mut crate::roster::PlayerRoster, request: DisguiseRequest) -> Option<u8> {
    let p = roster.by_character_mut(request.character)?;
    if !request.remove {
        p.disguise.flag_bit3 = request.auto_remove;
    }
    Some(p.slot)
}

/// `Player.GetVehicleDisguiseState({Player = uChar})` — the first value it answers: `FUN_006ABC30` (`0x006ABC30`) is
/// the global gate `[0x01176106]` and `+0x438` bit 1 (`[+0x3A8 object + 0x90]`, `0x006ABC39`), pushed as a boolean by
/// `0x004B86E0`. The second value (`FUN_006ABC50` into `0x004B29C0`, a number from the object row of the character's
/// guid through `0x00588350`) is not ported: the binding says so.
pub fn state(p: &PlayerObject, gate: bool) -> bool {
    gate && p.disguise.flag_bit1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::possession::{attach_to_character, CheatFlags};
    use crate::roster::PlayerRoster;

    fn possessed(character: u64) -> PlayerRoster {
        let mut r = PlayerRoster::single_player(0x4000_0001);
        attach_to_character(&mut r, 0, character, CheatFlags::default());
        r
    }

    /// The request resolves by **character**, not by player guid — the whole point of `FUN_006CDB70`.
    /// Passing the player's own guid must miss.
    #[test]
    fn the_request_resolves_through_a_character_handle() {
        let mut r = possessed(0xC0FFEE);
        let player_guid = r.get(0).unwrap().guid;

        assert_eq!(apply(&mut r, DisguiseRequest { character: 0xC0FFEE, ..Default::default() }), Some(0), "a character handle resolves");
        assert_eq!(
            apply(&mut r, DisguiseRequest { character: player_guid, ..Default::default() }),
            None,
            "a PLAYER handle must not resolve — typing these as player handles fails silently"
        );
    }

    /// A miss is `None`, never a panic, so the binding answers no value.
    #[test]
    fn an_unresolvable_character_is_a_miss_not_a_panic() {
        let mut r = PlayerRoster::single_player(0x4000_0001);
        assert_eq!(apply(&mut r, DisguiseRequest { character: 0xBAD, ..Default::default() }), None);
    }

    /// READ from `0x005E02A0`, not run against the exe: bit 3 of `+0x438` is set to `AutoRemove` when there is no
    /// `Remove` (the tutorial's call, with a Callback only, leaves it 0) and `Remove` leaves it alone.
    #[test]
    fn bit3_is_set_to_auto_remove_and_remove_leaves_it() {
        let mut r = possessed(0xC0FFEE);
        let on = DisguiseRequest { character: 0xC0FFEE, remove: false, auto_remove: true };
        apply(&mut r, DisguiseRequest { auto_remove: false, ..on });
        assert!(!r.get(0).unwrap().disguise.flag_bit3, "the tutorial's Callback-only call gives bit 3 = 0");
        apply(&mut r, on);
        assert!(r.get(0).unwrap().disguise.flag_bit3, "AutoRemove = true sets it");
        apply(&mut r, DisguiseRequest { auto_remove: false, ..on });
        assert!(!r.get(0).unwrap().disguise.flag_bit3, "a set, not a toggle: AutoRemove = false clears it");
        apply(&mut r, on);
        apply(&mut r, DisguiseRequest { remove: true, ..on });
        assert!(r.get(0).unwrap().disguise.flag_bit3, "Remove touches the callback pair only");
    }

    /// READ from `0x006ABC30` (`0x006ABC37`, `0x006ABC39`): the first value is the gate and bit 1 of `+0x438`, never bit 3.
    #[test]
    fn state_is_the_gate_and_bit1_not_bit3() {
        let mut r = possessed(0xC0FFEE);
        r.get_mut(0).unwrap().disguise.flag_bit3 = true;
        assert!(!state(r.get(0).unwrap(), true), "bit 3 is not read");
        r.get_mut(0).unwrap().disguise.flag_bit1 = true;
        assert!(state(r.get(0).unwrap(), true));
        assert!(!state(r.get(0).unwrap(), false), "the gate off answers false");
    }
}
