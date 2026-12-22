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

use crate::object::{DisguiseEntry, PlayerDisguise, PlayerObject};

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

/// `[0x00B92870]`: the top of the ramp level.
pub const TOP: f32 = 100.0;
/// `[0x00B92874]`: the hold timer's reset value.
pub const HOLD_RESET: f32 = 2.0;
/// `[0x00B9B700]`: the cap the `+0x18` timer grows to.
pub const TIMER_CAP: f32 = 5.0;
/// `[0x00BEAA2C]`: the minuend of the ramp-down rate (negative zero).
pub const RATE_ZERO: f32 = -0.0;
/// `[0x00B977D0]`: an entry timer below this blocks the ramp.
pub const THRESHOLD: f32 = 30.0;
/// `[0x00B9C174]`: the default ramp-up time at `+0x08`.
pub const RAMP_UP: f32 = 10.0;
/// `[0x00B9B724]`: the default ramp-down time at `+0x0C`.
pub const RAMP_DOWN: f32 = 40.0;

/// What the exe's disguise tick reads from, and does to, the rest of the game. Each method names the exe code it stands
/// for. A method that answers `None` says the port has no source for that value: the caller leaves out what depends on it
/// (the host logs the `[unported]` line).
pub trait DisguiseHost {
    /// `[0x00DFBD77]`: path A of `0x006AC020`.
    fn path_a(&self) -> bool;
    /// `0x00648D80` into the pool `[0x00DF9154]`: does the character guid resolve to an object.
    fn character_exists(&mut self, character: u64) -> Option<bool>;
    /// `0x005857E0` over the `VehicleDisguiseScale` table `0x017BD5D8`: has the character's object a row.
    fn scale_row(&mut self, character: u64) -> Option<bool>;
    /// `0x006AC500` (slot `0x033F0000`): the predicate that blocks the ramp.
    fn blocked(&mut self, character: u64) -> Option<bool>;
    /// `0x0058C5D0` on the character's object: zero the record's `+0x78/+0x7C` and answer the low byte of the record pointer.
    /// `default_when_missing`: `0x0058C5D0` answers the default record for a miss, `0x006AC610`'s own lookup answers none.
    fn clear_record(&mut self, character: u64, default_when_missing: bool) -> Option<u8>;
    /// `0x006CDAC0`: the count of joined players.
    fn joined_players(&self) -> i32;
    /// `0x0058EF20`: release every player's hold on the character.
    fn release_players(&mut self, character: u64);
    /// `0x0058EEF0` and the loop in `0x006ABCA0`: `[player+0x17DD] |= 2` for every player.
    fn mark_players(&mut self);
    /// `0x006AC840`: tell the `Disguise.Init` callback an entry was added or removed.
    fn notify_list(&mut self, character: u64, guid: u32, added: bool);
    /// `0x006AC775`'s call of `0x005A06B0`: the stored callback is called with the character and the number `state`.
    fn changed_callback(&mut self, character: u64, state: f64, auto_remove: bool);
    /// `[+0x88] | [+0x8C] != 0`: a callback is stored.
    fn callback_stored(&self) -> bool;
    /// `[0x01176106]`.
    fn gate(&self) -> bool;
    /// `0x006ABF00`: the multiplayer mirror, run when more than one player has joined.
    fn mirror_other_player(&mut self, dt: f32);
}

fn flags_byte(p: &PlayerDisguise) -> u8 {
    u8::from(p.flag_bit0) | u8::from(p.flag_bit1) << 1 | u8::from(p.flag_bit2) << 2 | u8::from(p.flag_bit3) << 3
}

/// `0x006ABC00`: some entry's `+4` value is below [`THRESHOLD`] (`comiss`: an unordered compare counts as not below).
pub fn entry_below_threshold(p: &PlayerDisguise) -> bool {
    p.list[..p.list_count.clamp(0, 8) as usize].iter().any(|e| e.score < THRESHOLD)
}

/// `0x006AC775` (through `0x006AC770`) with `al` the low byte the caller leaves in `eax`: remembers a disguise
/// (`+0xA0`) and calls the stored callback with the character and the number 1 or 0.
/// The third value the exe pushes (`0x006ABC50`, through `0x00588350`) is not ported and not pushed.
pub fn changed(p: &mut PlayerDisguise, host: &mut dyn DisguiseHost, al: u8) {
    if p.flag_bit1 && al != 0 {
        p.has_disguised = true;
    }
    if !host.callback_stored() || al == 0 || !p.has_disguised {
        return;
    }
    let state = if host.gate() && p.flag_bit1 { 1.0 } else { 0.0 };
    host.changed_callback(p.base, state, p.flag_bit3);
}

/// `0x006ABCA0` (slot `0x0056F149`, tail `0x006ABCA6`): drop the ramp back to nothing.
pub fn reset(p: &mut PlayerDisguise, host: &mut dyn DisguiseHost) {
    if p.flag_bit1 || (!entry_below_threshold(p) && p.flag_bit2) {
        host.mark_players();
        host.release_players(p.base);
    }
    p.level = 0.0;
    p.hold = HOLD_RESET;
    p.flag_bit2 = false;
    if p.flag_bit1 {
        p.flag_bit1 = false;
        changed(p, host, flags_byte(p));
    }
}

/// `0x006AC550`: bit 0 from the character's object and its `VehicleDisguiseScale` row; `dt` is the caller's.
pub fn condition(p: &mut PlayerDisguise, host: &mut dyn DisguiseHost, dt: f32) {
    p.flag_bit0 = false;
    if host.character_exists(p.base) == Some(true) && host.scale_row(p.base) == Some(true) {
        match host.blocked(p.base) {
            Some(true) => reset(p, host),
            Some(false) => {
                if !entry_below_threshold(p) {
                    let h = p.hold;
                    p.hold = h - dt;
                    if h - dt <= 0.0 {
                        p.flag_bit2 = true;
                        p.hold = 0.0;
                    }
                    p.flag_bit0 = true;
                } else {
                    p.flag_bit0 = true;
                    p.hold = HOLD_RESET;
                }
            }
            None => {}
        }
    }
    if !p.flag_bit0 {
        reset(p, host);
    }
}

/// `0x006AC3B0`: count every entry's timer down; one that reaches zero is dropped (the last entry moves into its place,
/// and the pointer moves on, so the moved entry is first looked at next tick).
pub fn expire_entries(p: &mut PlayerDisguise, host: &mut dyn DisguiseHost, dt: f32) {
    let mut i = 0usize;
    while (i as i32) < p.list_count {
        let t = p.list[i].timer;
        p.list[i].timer = t - dt;
        if t - dt <= 0.0 {
            host.notify_list(p.base, p.list[i].guid, false);
            p.list[i] = DisguiseEntry::default();
            let n = p.list_count;
            if n > 1 {
                p.list[i] = p.list[n as usize - 1];
            }
            p.list_count -= 1;
        }
        i += 1;
    }
}

/// `0x006AC610`: set the disguise state for a mirrored or entered object; `on` is the exe's argument byte.
pub fn set_state(p: &mut PlayerDisguise, host: &mut dyn DisguiseHost, on: bool) {
    let was = p.flag_bit1;
    if on {
        p.flag_bit2 = true;
        p.level = 0.0;
        p.hold = 0.0;
    } else {
        p.flag_bit1 = false;
        reset(p, host);
    }
    if p.flag_bit1 == was {
        return;
    }
    let al = host.clear_record(p.base, false).unwrap_or(0);
    changed(p, host, al);
}

/// `0x006AC6E0`: take a state, level (a fraction of [`TOP`]) and rate from the other side.
pub fn set_synced(p: &mut PlayerDisguise, host: &mut dyn DisguiseHost, on: bool, level: f32, rate: f32) {
    if on != p.flag_bit1 {
        set_state(p, host, on);
        p.flag_bit1 = on;
    }
    p.level = level * TOP;
    p.rate = rate;
}

/// `0x006ABAB0`: the object's reset to its start.
pub fn init(p: &mut PlayerDisguise) {
    p.flag_bit0 = false;
    p.flag_bit1 = false;
    p.flag_bit2 = false;
    p.hold = HOLD_RESET;
    p.level = 0.0;
    p.timer = TIMER_CAP;
    p.list = [DisguiseEntry::default(); 8];
    p.list_count = 0;
    p.rate = 0.0;
    p.field_84 = 0.0;
    p.has_disguised = false;
}

/// The `+0x04/+0x08/+0x0C` load of `0x006AC440`: the row's three floats, or the defaults.
pub fn load_params(p: &mut PlayerDisguise, row: Option<[f32; 3]>) {
    let [a, b, c] = row.unwrap_or([THRESHOLD, RAMP_UP, RAMP_DOWN]);
    p.threshold = a;
    p.ramp_up = b;
    p.ramp_down = c;
}

/// `0x006AC020`: one tick of one player's disguise object, `dt` seconds.
pub fn tick(p: &mut PlayerDisguise, host: &mut dyn DisguiseHost, dt: f32) {
    if dt == 0.0 {
        return;
    }
    if host.path_a() {
        let v = p.rate * dt + p.level;
        p.level = v.clamp(0.0, TOP);
        if let Some(e) = host.character_exists(p.base) {
            p.flag_bit0 = e;
        }
        return;
    }
    let was = p.flag_bit1;
    condition(p, host, dt);
    p.rate = 0.0;
    if p.list_count < 1 {
        if p.flag_bit2 && p.level < TOP {
            p.rate = TOP / p.ramp_up;
        }
    } else {
        p.flag_bit2 = false;
        p.rate = RATE_ZERO - TOP / p.ramp_down;
    }
    p.level += p.rate * dt;
    if TOP <= p.level {
        p.flag_bit1 = true;
    }
    if p.level <= 0.0 {
        if was {
            host.release_players(p.base);
        }
        p.flag_bit2 = false;
        p.flag_bit1 = false;
    }
    p.level = p.level.clamp(0.0, TOP);
    expire_entries(p, host, dt);
    if p.timer < TIMER_CAP {
        p.timer += dt;
    }
    if p.flag_bit1 != was {
        let al = host.clear_record(p.base, true).unwrap_or(0);
        if !p.flag_bit1 {
            p.timer = 0.0;
        }
        changed(p, host, al);
        host.mark_players();
    }
    if host.joined_players() > 1 {
        host.mirror_other_player(dt);
    }
}

fn unported_once(site: &'static str, what: &'static str) {
    static SEEN: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if !seen.contains(&site) {
        seen.push(site);
        println!("[unported] {site} {what}");
    }
}

/// The host of the per-player tick: what the port has of the exe's inputs. The character's object, its
/// `VehicleDisguiseScale` row, the blocking predicate and the awareness record are not in the port, so they answer
/// `None` and log; the callback goes to the [`crate::callbacks::CallbackRegistry`] as the exe's `0x005A06B0` call.
struct RosterHost<'a> {
    callbacks: &'a mut crate::callbacks::CallbackRegistry,
    slot: u8,
    gate: bool,
    joined: i32,
}

impl DisguiseHost for RosterHost<'_> {
    fn path_a(&self) -> bool {
        false
    }
    fn character_exists(&mut self, _: u64) -> Option<bool> {
        unported_once("0x00648D80", "disguise tick: the character's object is not resolved here; its bit 0 is left as it is");
        None
    }
    fn scale_row(&mut self, _: u64) -> Option<bool> {
        unported_once("0x005857E0", "disguise tick: the VehicleDisguiseScale row of the character's object is not resolved");
        None
    }
    fn blocked(&mut self, _: u64) -> Option<bool> {
        unported_once("0x033F0000", "disguise tick: the blocking predicate (0x00537340 over table 0x00DF8428) is not ported");
        None
    }
    fn clear_record(&mut self, _: u64, _: bool) -> Option<u8> {
        unported_once("0x0058C5D0", "disguise tick: the awareness record (table 0x017B8450) is not ported; the callback is not called");
        None
    }
    fn joined_players(&self) -> i32 {
        self.joined
    }
    fn release_players(&mut self, _: u64) {
        unported_once("0x0058EF20", "disguise: releasing the players' hold on the character (slot 0x005FCD90) is not ported");
    }
    fn mark_players(&mut self) {
        unported_once("0x0058EEF0", "disguise: [player+0x17DD] |= 2 for every player is not ported");
    }
    fn notify_list(&mut self, _: u64, _: u32, _: bool) {
        unported_once("0x006AC840", "disguise: the Disguise.Init InvestigatorCallback pair is not stored by the port");
    }
    fn changed_callback(&mut self, character: u64, state: f64, auto_remove: bool) {
        unported_once("0x00588350", "disguise callback: the third value, from 0x006ABC50, is not pushed");
        self.callbacks.fire(
            crate::callbacks::CallbackSlot::DisguiseChanged(self.slot),
            vec![crate::callbacks::CallbackArg::Guid(character), crate::callbacks::CallbackArg::Number(state)],
        );
        if auto_remove {
            self.callbacks.unbind(crate::callbacks::CallbackSlot::DisguiseChanged(self.slot));
        }
    }
    fn callback_stored(&self) -> bool {
        self.callbacks.bound_to(crate::callbacks::CallbackSlot::DisguiseChanged(self.slot)).is_some()
    }
    fn gate(&self) -> bool {
        self.gate
    }
    fn mirror_other_player(&mut self, _: f32) {
        unported_once("0x006ABF00", "disguise: the multiplayer mirror is not ported");
    }
}

/// `0x006AC770` for the player in `slot`: the callback caller `0x006AC775` with `al` in `eax`, as the callers of the
/// machine's own transitions (the tick, `0x006AC610`, `0x006ABCA0`) make it.
pub fn notify_changed(player: &mut crate::PlayerWorld, slot: u8, al: u8) {
    let gate = player.vehicle_disguise_gate();
    let joined = player.roster.iter().filter(|p| p.is_joined()).count() as i32;
    if let Some(p) = player.roster.iter_mut().find(|p| p.slot == slot) {
        let mut host = RosterHost { callbacks: &mut player.callbacks, slot, gate, joined };
        changed(&mut p.disguise, &mut host, al);
    }
}

/// `0x0058EEA0`: every joined player's object ticked (`0x006AC020`), in slot order.
///
/// A player's object takes the `0x006AC440` start (its three parameters, `0x006ABAB0`) on its first tick: the exe does it
/// when the controller mapper is entered (`0x006AA900`), which is not ported.
pub fn disguise_system(player: &mut crate::PlayerWorld, dt: f32) {
    let gate = player.vehicle_disguise_gate();
    let joined = player.roster.iter().filter(|p| p.is_joined()).count() as i32;
    for p in player.roster.iter_mut() {
        if !p.is_joined() {
            continue;
        }
        let mut host = RosterHost { callbacks: &mut player.callbacks, slot: p.slot, gate, joined };
        if !p.disguise.entered {
            p.disguise.entered = true;
            load_params(&mut p.disguise, None);
            init(&mut p.disguise);
        }
        tick(&mut p.disguise, &mut host, dt);
    }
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

    /// A host whose character resolves, has a `VehicleDisguiseScale` row and is not blocked: the branches of
    /// `0x006AC550` the vectors cannot reach (they need the pools and the `0x033F0000` predicate).
    #[derive(Default)]
    struct Resolving {
        blocked: bool,
        released: u32,
    }

    impl DisguiseHost for Resolving {
        fn path_a(&self) -> bool {
            false
        }
        fn character_exists(&mut self, _: u64) -> Option<bool> {
            Some(true)
        }
        fn scale_row(&mut self, _: u64) -> Option<bool> {
            Some(true)
        }
        fn blocked(&mut self, _: u64) -> Option<bool> {
            Some(self.blocked)
        }
        fn clear_record(&mut self, _: u64, _: bool) -> Option<u8> {
            Some(0x20)
        }
        fn joined_players(&self) -> i32 {
            1
        }
        fn release_players(&mut self, _: u64) {
            self.released += 1;
        }
        fn mark_players(&mut self) {}
        fn notify_list(&mut self, _: u64, _: u32, _: bool) {}
        fn changed_callback(&mut self, _: u64, _: f64, _: bool) {}
        fn callback_stored(&self) -> bool {
            false
        }
        fn gate(&self) -> bool {
            true
        }
        fn mirror_other_player(&mut self, _: f32) {}
    }

    fn started() -> PlayerDisguise {
        let mut p = PlayerDisguise::default();
        load_params(&mut p, None);
        init(&mut p);
        p
    }

    /// READ from `0x006AC550` / `0x006AC020`: with nothing listed and nothing blocking, the hold timer (2.0) runs out,
    /// bit 2 is set, the level then climbs `100 / ramp_up` per second (10 s here) and bit 1 is set at the top; the
    /// level never leaves 0..100.
    #[test]
    fn the_ramp_climbs_after_the_hold_and_sets_bit1_at_the_top() {
        let mut p = started();
        let mut h = Resolving::default();
        for _ in 0..2 {
            tick(&mut p, &mut h, 1.0);
        }
        assert!(p.flag_bit0 && p.flag_bit2 && !p.flag_bit1, "the hold ran out: bit 2");
        assert_eq!(p.level, 10.0, "the tick that set bit 2 already integrated one second of 100 / ramp_up");
        for _ in 0..8 {
            tick(&mut p, &mut h, 1.0);
            assert!(!p.flag_bit1 && p.level <= TOP);
        }
        tick(&mut p, &mut h, 1.0);
        assert!(p.flag_bit1, "level reached the top");
        assert_eq!(p.level, TOP);
    }

    /// READ from `0x006AC020`: a listed entry clears bit 2 and the level ramps down at `100 / ramp_down`; at 0 the
    /// disguised bit is dropped and the players' hold is released (`0x0058EF20`) because bit 1 was set.
    #[test]
    fn a_listed_entry_ramps_the_level_down_and_drops_bit1_at_zero() {
        let mut p = started();
        p.flag_bit1 = true;
        p.level = TOP;
        p.list[0] = DisguiseEntry { guid: 7, score: 1.0, timer: 1000.0 };
        p.list_count = 1;
        let mut h = Resolving::default();
        tick(&mut p, &mut h, 10.0);
        assert_eq!(p.level, 75.0, "100 - 10 s * 100/40");
        assert!(p.flag_bit1 && !p.flag_bit2);
        for _ in 0..3 {
            tick(&mut p, &mut h, 10.0);
        }
        assert_eq!(p.level, 0.0);
        assert!(!p.flag_bit1, "bit 1 dropped at zero");
        assert!(h.released >= 1, "0x0058EF20 was called for the character");
    }

    /// READ from `0x006AC3B0`: an entry whose timer runs out is dropped and the last entry takes its place; the moved
    /// entry is first looked at on the next tick.
    #[test]
    fn an_expired_entry_is_replaced_by_the_last_and_skipped_that_tick() {
        let mut p = started();
        p.list[0] = DisguiseEntry { guid: 1, score: 5.0, timer: 0.5 };
        p.list[1] = DisguiseEntry { guid: 2, score: 5.0, timer: 0.4 };
        p.list[2] = DisguiseEntry { guid: 3, score: 5.0, timer: 9.0 };
        p.list_count = 3;
        let mut h = Resolving::default();
        expire_entries(&mut p, &mut h, 0.5);
        assert_eq!(p.list_count, 1, "entries 0 and 1 ran out");
        assert_eq!(p.list[0].guid, 3, "the last entry moved into the first freed place");
        assert_eq!(p.list[0].timer, 9.0, "and was not counted down this tick: the pointer moved on");
        assert_eq!(p.list[1], DisguiseEntry::default(), "the second freed place copied the zeroed last entry");
    }
}
