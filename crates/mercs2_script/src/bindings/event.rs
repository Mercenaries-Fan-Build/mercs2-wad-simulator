//! `Event` engine binding namespace — luaL_Reg table VA 0x00b987f8, 4 cfuncs.
//!
//! The engine's event system, script side. The game's entire mission/contract layer is
//! `Event.Create`-driven (688 `Create` / 654 `Delete` call sites in the corpus), so this is the
//! keystone for running the real Lua. Grounded in [`docs/reverse_engineer/event_bus_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/event_bus_code_map.md)
//! (name-hash subscriber registry + typed dispatch) and the actual corpus call patterns:
//!
//! ```lua
//! -- fire-on-named-event, with an optional filter predicate on the posted data:
//! e = Event.Create(Event.ScriptEvent, {"mpPlayerLeft", function(tData) return uDriver==tData[2] end},
//!                  OnExit, {uDriver, uGuid})
//! -- one-shot timer:
//! Event.Create(Event.TimerRelative, {0.01}, _DeleteWidget, {oWidget})
//! Event.Delete(e)          -- returns nil (scripts do `e = Event.Delete(e)`)
//! Event.Post("mpPlayerLeft", tData)   -- fires matching ScriptEvent handlers
//! ```
//!
//! **What's real here:** `ScriptEvent` (Post → filter → callback) and `TimerRelative` (advanced by the
//! engine each tick via the non-tracked `Event.__pump(dt)` hook). `Create` vs `CreatePersistent` =
//! one-shot vs re-arm. `ObjectDeath` fires from `fire_object_death` (the `Object.Kill` binding), and
//! `ObjectInSeat` fires from the seat queue (`fire_object_in_seat`, drained by `pump_resident`).
//! DEPARTURE: the exe polls `ObjectInSeat` in its per-tick walk (`FUN_005EB560`, category 4), and the
//! port feeds it from the seat queue instead; the same walk polls `ObjectDeath` (category 2), which the
//! port feeds from `Object.Kill`. `Boundary` (category 7) is polled by the same walk as `ObjectHibernation`
//! (`poll_cat7`, newest first): its parse, test and fire are the exe's, in `crate::boundary`, gated step by
//! step against the exe (`tests/boundary_sequence_gate.rs`). `ObjectHealth` (category 7) is polled by that walk
//! too: its parse `0x5F1530`, test `0x5F16D0` and fire `0x5F17D0` are `parse_health`, `test_cat7` and `poll_cat7`.
//! `ObjectProximity` (category 7) is polled by it as well: parse `0x5F2EE0`, test `0x5F3110` and fire `0x5F3740` are
//! `parse_proximity`, `test_proximity` and `fire_proximity`; a filter of labels and the stationary test are not asked.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use mercs2_luac::rt::{Function, IntoLua, Lua, Result as LuaResult, Table, Value, Variadic};

use super::{Installed, NsBuilder, Required};
use crate::attribution::{call_handler, LuaFnExt};
use crate::boundary::{BoundaryError, BoundaryRecord, BoundaryWorld, FireArgs, RosterSlot, ROSTER_SLOTS};
use crate::{EngineHost, Guid, SharedHost};
use mercs2_formats::lineregion::LineShape;

/// Stable coverage key (unique per luaL_Reg table; two tables may share a Lua global).
pub const NAMESPACE: &str = "Event";
/// The Lua global table this namespace installs as.
pub const GLOBAL: &str = "Event";
/// luaL_Reg table VA in the unpacked SecuROM image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b987f8;

pub const REQUIRED: &[Required] = &[
    Required { name: "Create", corpus_calls: 688 },
    Required { name: "CreatePersistent", corpus_calls: 117 },
    Required { name: "Delete", corpus_calls: 654 },
    Required { name: "Post", corpus_calls: 72 },
];

// Event-kind values. Exact game enum values are not observable from the corpus (scripts use the
// symbolic `Event.X`), so we assign stable distinct ids — only our own Create/pump compares them.
const KIND_SCRIPT_EVENT: i64 = 1;
const KIND_TIMER_RELATIVE: i64 = 2;
const KIND_TIMER_ABSOLUTE: i64 = 3;
const KIND_GAME_STATE_CHANGE: i64 = 4;
const KIND_OBJECT_DEATH: i64 = 5;
const KIND_OBJECT_PROXIMITY: i64 = 6;
const KIND_BOUNDARY: i64 = 7;
const KIND_OBJECT_IN_SEAT: i64 = 8;
const KIND_OBJECT_HIBERNATION: i64 = 9;
const KIND_OBJECT_PHYSICS_EVENT: i64 = 10;
const KIND_BUTTON: i64 = 11;
const KIND_CONTEXT_ACTION: i64 = 12;
/// `Event.ObjectWinched`.
const KIND_OBJECT_WINCHED: i64 = 27;
/// `Event.ObjectTowed` (factory `0x5F2250`, vtable `0xBBB434`, name at `0xBBACF4`).
const KIND_OBJECT_TOWED: i64 = 28;
/// `Event.HumanAnimationNearlyCompleted` (factory `0x5F4EB0`, vtable `0xBBB568`).
const KIND_HUMAN_ANIMATION_NEARLY_COMPLETED: i64 = 19;
/// `Event.AnimationEvent` (factory `0x5F4B20`, vtable `0xBBB540`).
const KIND_ANIMATION_EVENT: i64 = 20;
/// `Event.ObjectHealthLessThan` (factory `0x5F1500`, vtable `0xBBB3BC`).
const KIND_OBJECT_HEALTH_LESS_THAN: i64 = 22;
/// `Event.Player` (factory `0x5F4760`, vtable `0xBBB504`: parse `0x5F46C0`, test `0x5F4730`; name at `0xBB9890`).
const KIND_PLAYER: i64 = 38;
/// Kind 14 of the exe's table (factory `0x5F4D90`, vtable `0xBBB554`); the port's id keeps the table's order.
const KIND_HUMAN_STATE_TRANSITION: i64 = 17;
/// Kind 13 of the exe's table (factory `0x5F58C0`, vtable `0xBBB590`).
const KIND_HUMAN_ACTION_COMPLETE: i64 = 18;
/// `pandemic_hash_m2("Complete")`: the event word the test `0x5F5870` compares the ring message's `+0x04` with.
const EVENT_COMPLETE: u32 = 0xB674_1F78;
/// Category 7 in the exe's kind table (row 0 at `0xD12270`): polled every tick by the walk `FUN_005EB560`.
const KIND_OBJECT_HEALTH: i64 = 21;
/// `ObjectIsReady`, category 7 too (parse `0x5F2670`, test `0x5F2770`, core `0x5F2560`).
const KIND_OBJECT_IS_READY: i64 = 24;
/// `Widget:SetEventHandler` registers its handlers through `Event[EventType]` (`mrxguibase.lua:518`),
/// and they read the state name and the action as positional arguments
/// (`mrxguishell.lua:212`, `HandleGameStateChangeEvent(oWidget, sStateName, sStateAction)`).
const KIND_GUI_GAME_STATE_CHANGE: i64 = 41;

/// The exe's 16 GUI event kinds: the rows `Gui*` of the event-kind table at `0xD1226C` (44 rows of
/// `{name, factory, arg count}`, 12 bytes each). Their handlers register through
/// `Widget:SetEventHandler` (`Event.CreatePersistent(Event[name], {uOwnerGuid}, fn, {widget})`), and
/// the engine's checkers post to them per owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuiEvent {
    Update,
    AmmoUpdate,
    MinimapUpdate,
    HealthUpdate,
    VehicleHealthUpdate,
    ReticleUpdate,
    PauseStateChange,
    AnimateUpdate,
    WeaponEquippedUpdate,
    SupportMenuEnter,
    SeatMenuEnter,
    GameStateChange,
    PlayerReceiveDamage,
    VehicleNameUpdate,
    VehicleDisguiseUpdate,
    GameTimer,
}

impl GuiEvent {
    /// The table's order (rows `0xD12318..0xD123CC`, then `GuiGameTimer` at `0xD123CC`).
    pub const ALL: [GuiEvent; 16] = [
        GuiEvent::Update,
        GuiEvent::AmmoUpdate,
        GuiEvent::MinimapUpdate,
        GuiEvent::HealthUpdate,
        GuiEvent::VehicleHealthUpdate,
        GuiEvent::ReticleUpdate,
        GuiEvent::PauseStateChange,
        GuiEvent::AnimateUpdate,
        GuiEvent::WeaponEquippedUpdate,
        GuiEvent::SupportMenuEnter,
        GuiEvent::SeatMenuEnter,
        GuiEvent::GameStateChange,
        GuiEvent::PlayerReceiveDamage,
        GuiEvent::VehicleNameUpdate,
        GuiEvent::VehicleDisguiseUpdate,
        GuiEvent::GameTimer,
    ];

    /// The `Event.<name>` constant, the string `SetEventHandler` is called with.
    pub fn name(self) -> &'static str {
        match self {
            GuiEvent::Update => "GuiUpdate",
            GuiEvent::AmmoUpdate => "GuiAmmoUpdate",
            GuiEvent::MinimapUpdate => "GuiMinimapUpdate",
            GuiEvent::HealthUpdate => "GuiHealthUpdate",
            GuiEvent::VehicleHealthUpdate => "GuiVehicleHealthUpdate",
            GuiEvent::ReticleUpdate => "GuiReticleUpdate",
            GuiEvent::PauseStateChange => "GuiPauseStateChange",
            GuiEvent::AnimateUpdate => "GuiAnimateUpdate",
            GuiEvent::WeaponEquippedUpdate => "GuiWeaponEquippedUpdate",
            GuiEvent::SupportMenuEnter => "GuiSupportMenuEnter",
            GuiEvent::SeatMenuEnter => "GuiSeatMenuEnter",
            GuiEvent::GameStateChange => "GuiGameStateChange",
            GuiEvent::PlayerReceiveDamage => "GuiPlayerReceiveDamage",
            GuiEvent::VehicleNameUpdate => "GuiVehicleNameUpdate",
            GuiEvent::VehicleDisguiseUpdate => "GuiVehicleDisguiseUpdate",
            GuiEvent::GameTimer => "GuiGameTimer",
        }
    }

    /// This host's id for the kind (the exe's values are not observable from the scripts; only this
    /// module compares them). `GuiGameTimer`, `GuiUpdate` and `GuiGameStateChange` keep the ids they
    /// had; the other thirteen follow.
    pub fn kind(self) -> i64 {
        match self {
            GuiEvent::GameTimer => 35,
            GuiEvent::Update => 36,
            GuiEvent::GameStateChange => KIND_GUI_GAME_STATE_CHANGE,
            GuiEvent::AmmoUpdate => 42,
            GuiEvent::MinimapUpdate => 43,
            GuiEvent::HealthUpdate => 44,
            GuiEvent::VehicleHealthUpdate => 45,
            GuiEvent::ReticleUpdate => 46,
            GuiEvent::PauseStateChange => 47,
            GuiEvent::AnimateUpdate => 48,
            GuiEvent::WeaponEquippedUpdate => 49,
            GuiEvent::SupportMenuEnter => 50,
            GuiEvent::SeatMenuEnter => 51,
            GuiEvent::PlayerReceiveDamage => 52,
            GuiEvent::VehicleNameUpdate => 53,
            GuiEvent::VehicleDisguiseUpdate => 54,
        }
    }

    fn of_kind(kind: i64) -> Option<GuiEvent> {
        GuiEvent::ALL.into_iter().find(|e| e.kind() == kind)
    }

    /// A checker's record before its first check: health (`0x5EEA00`..`0x5EEAC8`) holds
    /// `{cur 0.0, max 1.0 (0xB9B664), bVehicle 0}`; ammo (`0x5EE1BA`) holds seven zeros. A checker's
    /// first observation posts only when it differs from these. The kinds whose parse is ported
    /// ([`parse_gui_record`]) have no lazy record: the parse makes it at `Event.Create`.
    fn initial_state(self) -> Option<Vec<u32>> {
        match self {
            GuiEvent::HealthUpdate => Some(vec![0.0f32.to_bits(), 1.0f32.to_bits(), 0]),
            GuiEvent::AmmoUpdate => Some(vec![0; 7]),
            // The minimap record (`0x5EFBF0`, 7 words): `+0x24..+0x2C` the focus, `+0x30` the rotation; the
            // factory's allocation is zero-filled (INFERRED, as the equip record's).
            GuiEvent::MinimapUpdate => Some(vec![0; 4]),
            // The vehicle-name record (`0x5F1000`, 0x30 bytes): `+0x28` the vehicle shown, 0 after the parse
            // (`0x5F0D58`). The port also keeps the plate's name key and faction as words 1 and 2.
            GuiEvent::VehicleNameUpdate => Some(vec![0; 3]),
            _ => None,
        }
    }

    /// Whether the registration's parse is ported: the reticle's (`0x5EF000`) and the equip event's
    /// (`0x5EFFB0`). Their registrations get their record from [`parse_gui_record`] at `Event.Create`.
    fn has_parse(self) -> bool {
        matches!(self, GuiEvent::ReticleUpdate | GuiEvent::WeaponEquippedUpdate)
    }
}

/// Why a registration's parse (vtable slot 0, called by `0x5EB480` at `0x5EB4EF`) returned false: the
/// exe then registers nothing and `Event.Create` returns nil (`0x5F69CD`: `0x5A0870` releases the
/// callback pair, `0x4B2A50` pushes nil and returns it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseFault {
    /// No owner argument, or one the guid reader `0x59FF50` rejects: false with no message
    /// (`0x5EF0B1`, `0x5F0061`).
    NoOwner,
    /// The owner is no player (`0x5EF0B9` "Not a player" at `0xBBAD64`).
    NotAPlayer,
    /// The player has no character (`0x5EF0C1` "Not a valid character" at `0xBBAD74`).
    NoCharacter,
}

/// A record word holds 32 bits; the port's guids are 64-bit.
fn record_word(guid: u64) -> Result<u32, String> {
    u32::try_from(guid).map_err(|_| format!("guid {guid:#x} does not fit the exe's 32-bit record words"))
}

/// The record a GUI registration's parse leaves, from the owner argument and the player lookup
/// (`player(owner)` = the player's attached character, `player+0x20`, `None` for no player). The
/// reticle's parse (`0x5EF000`) and the equip event's (`0x5EFFB0`) read argument 1 as a guid, look the
/// player up, cache `player+0x20` at `+0x24`, and set the rest of the record. Executed against this
/// function in `mercs2_engine/gate_data/hud_equip/h2_equip.tsv`.
///
/// Outer `Err` is a record word the port cannot hold (a hard error); the inner one is the exe's own
/// false return.
pub fn parse_gui_record(
    event: GuiEvent,
    owner: Option<u64>,
    player: impl FnOnce(u64) -> Option<u64>,
) -> Result<Result<Vec<u32>, ParseFault>, String> {
    assert!(event.has_parse(), "{}: no parse is ported", event.name());
    let Some(owner) = owner else { return Ok(Err(ParseFault::NoOwner)) };
    let Some(character) = player(owner) else { return Ok(Err(ParseFault::NotAPlayer)) };
    if character == 0 {
        return Ok(Err(ParseFault::NoCharacter));
    }
    let mut record = match event {
        GuiEvent::ReticleUpdate => RETICLE_INITIAL.to_vec(),
        _ => EQUIPPED_INITIAL.to_vec(),
    };
    record[0] = record_word(owner)?;
    record[1] = record_word(character)?;
    Ok(Ok(record))
}

/// The equip registration's record as words, from record `+0x20`: `[+0x20 owner, +0x24 character,
/// +0x28 primary weapon, +0x2C holstered primary, +0x30 secondary, +0x34 (zeroed, never read),
/// +0x38 flags]`; the flags' low three bits say what changed this tick (1 = `+0x28`, 2 = `+0x2C`,
/// 4 = `+0x30`). The record is 0x40 bytes (`0x5F0530`).
pub const EQUIPPED_WORDS: usize = 7;
/// The parse (`0x5EFFB0`) zeroes `+0x28..+0x34` and clears the flags' low three bits
/// (`0x5F009A..0x5F00A8`). The factory's allocation supplies the zeros the parse leaves alone
/// (`0x84AC20`, INFERRED zero-filled).
pub const EQUIPPED_INITIAL: [u32; EQUIPPED_WORDS] = [0; EQUIPPED_WORDS];

/// A value of a field in a table a checker's push builds. The exe's setters (`0x59F580` etc., twin
/// `FUN_82308030`, `FUN_82307e68`, `FUN_82307f58`, `FUN_82307df8`) push, by Lua type, a light userdata
/// (an int, `u*` fields), a number, a string, a boolean.
#[derive(Clone, Debug, PartialEq)]
pub enum GuiField {
    /// A light userdata holding the int (type 2), 0 included.
    Handle(u32),
    Num(f32),
    Str(&'static str),
    Bool(bool),
}

/// The `GuiReticleUpdate` checker's record as words, from record `+0x20` (the exe's 0x50-byte record,
/// `0x5EF940`): `[+0x20 owner, +0x24 character, +0x28 last target, +0x2C..+0x2F flag bytes,
/// +0x30 relation, +0x34 screen x, +0x38 screen y, +0x3C spread x, +0x40 spread y, +0x44 health,
/// +0x48 max health, +0x4C seconds on the target]`. The flag word holds `+0x2C` (a target is locked),
/// `+0x2D` (screen position posted) and `+0x2E` (spread posted) in its three low bytes.
pub const RETICLE_WORDS: usize = 12;
/// The parse (`0x5EF000`, it also stores `+0x20`/`+0x24`) leaves the record at: `+0x28 = 0`, `+0x2C = 1`,
/// `+0x2D = +0x2E = 0`, `+0x30..+0x40 = 0.0`, `+0x44 = +0x48 = [0xDFDB5C]` (-1.0), `+0x4C = 0.0`
/// (`0x5EF0F7..0x5EF127`). The owner and character words stay 0 until the host parses them.
pub const RETICLE_INITIAL: [u32; RETICLE_WORDS] = [
    0,
    0,
    0,
    0x0000_0001,
    0,
    0,
    0,
    0,
    0,
    0xBF80_0000,
    0xBF80_0000,
    0,
];

/// The arguments `0x5EF750` pushes for a reticle record: relation, then screen x and y, or two nils
/// when `+0x2D` is clear (`0x5EF800`), then spread x and y, or two nils when `+0x2E` is clear
/// (`0x5EF89B`), then health and max health.
pub fn reticle_payload(record: &[u32]) -> Vec<GuiArg> {
    let num = |i: usize| GuiArg::Num(f32::from_bits(record[i]));
    let flags = record[3];
    let mut args = vec![num(4)];
    if (flags >> 8) & 0xFF != 0 {
        args.extend([num(5), num(6)]);
    } else {
        args.extend([GuiArg::Nil, GuiArg::Nil]);
    }
    if (flags >> 16) & 0xFF != 0 {
        args.extend([num(7), num(8)]);
    } else {
        args.extend([GuiArg::Nil, GuiArg::Nil]);
    }
    args.extend([num(9), num(10)]);
    args
}

/// One argument a GUI event hands its handlers, after the registration's own callback args.
#[derive(Clone, Debug, PartialEq)]
pub enum GuiArg {
    /// A Lua number (the exe pushes single floats).
    Num(f32),
    Bool(bool),
    /// A light userdata holding the int (the type-2 push, as the vehicle name's faction `0x5F0EC1..0x5F0F0F`).
    Handle(u32),
    /// A pushed nil (a slot the exe's push writes with type 0, `0x5EF800`).
    Nil,
    Str(String),
    /// A table of named fields; a field holding `None` is absent, as the exe's nil-typed pushes are.
    Table(Vec<(&'static str, Option<f32>)>),
    /// A table of fields of any pushed type, set in order (a repeated key keeps the last).
    Record(Vec<(&'static str, GuiField)>),
}

/// What a checker saw this tick. `observed` is compared with the checker's record; when it differs,
/// `stored` replaces the record and is what the handlers are told. They are separate because the
/// exe's ammo checker compares raw values against the multiplied ones it stored (`0x5EE6B6`..`0x5EE6EF`).
#[derive(Clone, Debug, PartialEq)]
pub struct GuiObservation {
    pub observed: Vec<u32>,
    pub stored: Vec<u32>,
}

/// The handler arguments a checker's record is posted as. Health (`0x5EEC40`): `(cur, max,
/// bVehicle)`. Ammo (`0x5EE750`): one table keyed by the strings at `0xBBAD8C..0xBBAE10`, each value
/// `cvtsi2ss` of the record's int; the two Explosives fields are nil when negative (`0x5EE86D`,
/// `0x5EE8CC`). Other events have no checker modelled: a loud error.
fn checker_args(event: GuiEvent, stored: &[u32]) -> LuaResult<Vec<GuiArg>> {
    let int = |i: usize| stored[i] as i32 as f32;
    match event {
        GuiEvent::HealthUpdate => Ok(vec![
            GuiArg::Num(f32::from_bits(stored[0])),
            GuiArg::Num(f32::from_bits(stored[1])),
            GuiArg::Bool(stored[2] != 0),
        ]),
        GuiEvent::AmmoUpdate => {
            let non_negative = |i: usize| if (stored[i] as i32) >= 0 { Some(int(i)) } else { None };
            Ok(vec![GuiArg::Table(vec![
                ("PrimaryCurrentAmmo", Some(int(0))),
                ("PrimaryStoredAmmo", Some(int(1))),
                ("PrimaryClipSize", Some(int(2))),
                ("ExplosivesCurrentAmmo", non_negative(5)),
                ("ExplosivesStoredAmmo", non_negative(6)),
                ("HolsteredPrimaryCurrentAmmo", Some(int(3))),
                ("HolsteredPrimaryStoredAmmo", Some(int(4))),
            ])])
        }
        GuiEvent::MinimapUpdate => Ok((0..4).map(|i| GuiArg::Num(f32::from_bits(stored[i]))).collect()),
        // Payload `0x5F0E30`: no vehicle (`+0x28` = 0) pushes one nil (`0x5F0FCA`). Else the name as the string
        // `"[0x%08x]"` of the vehicle's `LocalizedName` key (`0x5F0E71`, fmt `0xBB8734`), or `"[yellow]Unknown
        // Vehicle"` (`0xBBAF84`) when it has none; the faction as a light userdata, nil when it has none
        // (`0x5F0F11`); and a bool the port holds false (`0x5F0F89`: the player's flag bit 2 and the byte `0x1176106`).
        GuiEvent::VehicleNameUpdate => {
            if stored[0] == 0 {
                return Ok(vec![GuiArg::Nil]);
            }
            let name = if stored[1] != 0 { format!("[0x{:08x}]", stored[1]) } else { "[yellow]Unknown Vehicle".to_string() };
            let faction = if stored[2] != 0 { GuiArg::Handle(stored[2]) } else { GuiArg::Nil };
            Ok(vec![GuiArg::Str(name), faction, GuiArg::Bool(false)])
        }
        other => Err(mercs2_luac::rt::Error::RuntimeError(format!(
            "{}: no checker is modelled for this GUI event",
            other.name()
        ))),
    }
}

/// Whether an observation equals a checker's record: health compares its two floats with `ucomiss`
/// (so NaN never equals, `0x5EEBEE`), the rest compare words.
fn same_state(event: GuiEvent, record: &[u32], observed: &[u32]) -> bool {
    match event {
        GuiEvent::HealthUpdate => {
            f32::from_bits(record[0]) == f32::from_bits(observed[0])
                && f32::from_bits(record[1]) == f32::from_bits(observed[1])
                && record[2] == observed[2]
        }
        // `0x5EFB49..0x5EFB6F`: four `ucomiss` against the record; a NaN is never equal.
        GuiEvent::MinimapUpdate => (0..4).all(|i| f32::from_bits(record[i]) == f32::from_bits(observed[i])),
        // `0x5F0D70`: posts when the vehicle (`+0x28`) differs from the one shown; the name and faction follow it.
        GuiEvent::VehicleNameUpdate => record[0] == observed[0],
        _ => record == observed,
    }
}

/// The Lua-facing event constants (`Event.ScriptEvent`, …). Kept in one place so `install` and any
/// engine-side condition feeder agree. The 16 GUI kinds are installed from [`GuiEvent::ALL`].
const KINDS: &[(&str, i64)] = &[
    ("ScriptEvent", KIND_SCRIPT_EVENT),
    ("TimerRelative", KIND_TIMER_RELATIVE),
    ("TimerAbsolute", KIND_TIMER_ABSOLUTE),
    ("GameStateChange", KIND_GAME_STATE_CHANGE),
    ("ObjectDeath", KIND_OBJECT_DEATH),
    ("ObjectProximity", KIND_OBJECT_PROXIMITY),
    ("Boundary", KIND_BOUNDARY),
    ("ObjectInSeat", KIND_OBJECT_IN_SEAT),
    ("ObjectHibernation", KIND_OBJECT_HIBERNATION),
    ("ObjectPhysicsEvent", KIND_OBJECT_PHYSICS_EVENT),
    ("Button", KIND_BUTTON),
    ("ContextAction", KIND_CONTEXT_ACTION),
    ("ObjectHealth", KIND_OBJECT_HEALTH),
    // Remaining engine condition/event kinds the game registers handlers for. The engine feeds these
    // conditions as the corresponding runtime state comes online; until then the handler is registered
    // (a valid non-nil `Event.X` constant) and simply stays dormant. Distinct stable ids (13+); only our
    // own Create/pump compares them. Every name is a row of the exe's event-kind table (`0xD1226C`).
    ("WeaponEvent", 14),
    ("HumanStateTransition", KIND_HUMAN_STATE_TRANSITION),
    ("HumanActionComplete", KIND_HUMAN_ACTION_COMPLETE),
    ("HumanAnimationNearlyCompleted", KIND_HUMAN_ANIMATION_NEARLY_COMPLETED),
    ("AnimationEvent", KIND_ANIMATION_EVENT),
    ("ObjectHealthLessThan", KIND_OBJECT_HEALTH_LESS_THAN),
    ("ObjectDelete", 23),
    ("ObjectIsReady", KIND_OBJECT_IS_READY),
    ("ObjectIsGrounded", 25),
    ("ObjectIsVisible", 26),
    ("ObjectWinched", KIND_OBJECT_WINCHED),
    ("ObjectTowed", KIND_OBJECT_TOWED),
    ("Minigame", 34),
    ("Player", KIND_PLAYER),
];

/// The words of an `Event.ObjectInSeat` registration (`{occupant, vehicle, seat, action}`, parse `0x5F1B40`): the
/// seat mask `+0x28` ([`seat_letter_mask`]) and the action mask `+0x29` ([`action_letter_mask`]). The occupant's filter
/// (`+0x20`) and the vehicle's (`+0x24`) are `death_filters[0]` and `[1]`; an empty slot is any.
#[derive(Debug, Clone, Copy)]
struct InSeatFilter {
    seat: u8,
    action: u8,
}

/// The bits the parse `0x5F1B40` gives the letters of a word, each folded to lower case and ORed (`0x5F1BBB`-`0x5F1C11`
/// for the seat word, `0x5F1C17`-`0x5F1C6D` for the action word): a letter of `letters` gives its bit (1, 2, 4, 8 in
/// order), `a` gives all four, every other byte nothing. The word ends at its first NUL.
fn letter_mask(word: &[u8], letters: [u8; 4]) -> u8 {
    word.iter().take_while(|&&b| b != 0).fold(0, |mask, &b| {
        let c = b.to_ascii_lowercase();
        let bit = letters.iter().position(|&l| l == c).map_or(0, |i| 1 << i);
        mask | if c == b'a' { 0xF } else { bit }
    })
}

/// The seat mask of a seat word: `d` driver 1, `p` passenger 2, `g` gunner 4, `c` cargo 8 (`0x5F1BCD`-`0x5F1BF7`).
pub fn seat_letter_mask(word: &[u8]) -> u8 {
    letter_mask(word, *b"dpgc")
}

/// The action mask of an action word: `e` enter 1, `x` exit 2, `i` into a seat 4, `o` out of a seat 8
/// (`0x5F1C29`-`0x5F1C53`). So `"ei"` is 5, `"xo"` 10, and `"exit"` 7: it holds `e`, `x` and `i`.
pub fn action_letter_mask(word: &[u8]) -> u8 {
    letter_mask(word, *b"exio")
}

/// The seat queue's message code of an enter, an exit and a change of seat.
const SEAT_ENTER: u32 = 3;
const SEAT_EXIT: u32 = 7;
const SEAT_TRANSFER: u32 = 11;

/// The action and seat half of the test `0x5F1CC0`, before the filters. The message's code (`+0x0C`) gives the bits it
/// is (`0x5F1CD6`-`0x5F1CFD`: enter `e`, exit `x`, transfer `i` and `o`, 17 `e` when the registration deferred an
/// enter); a registration with every bit takes any code. The registration must share one, and then a seat it names must
/// be in its seat mask: the seat left (message `+0x1C`, for `x` or `o`) or the seat entered (`+0x18`, for `e` or `i`).
/// `seat_matches(entered)` is that test, false when the message has no such seat.
pub fn in_seat_action_passes(action_mask: u8, code: u32, deferred: bool, mut seat_matches: impl FnMut(bool) -> bool) -> bool {
    let bits = match code {
        _ if action_mask == 0xF => 0xF,
        SEAT_ENTER => 1,
        SEAT_EXIT => 2,
        SEAT_TRANSFER => 0xC,
        17 => u8::from(deferred),
        _ => 0,
    };
    if bits & action_mask == 0 {
        return false;
    }
    let left = action_mask & 0xA != 0 && seat_matches(false);
    let entered = action_mask & 5 != 0 && seat_matches(true);
    left || entered
}

/// The seat type string the fire `0x5F1E10` pushes for the bits of the message's seat (`0x5F1E80`-`0x5F1ED9`), the
/// first bit set in the order driver, passenger, gunner, else cargo.
fn seat_type_name(mask: u8) -> &'static str {
    match mask {
        m if m & 1 != 0 => "driver",
        m if m & 2 != 0 => "passenger",
        m if m & 4 != 0 => "gunner",
        _ => "cargo",
    }
}

/// One filter argument of `Event.ObjectInSeat` (`0x5A00A0`, as [`death_filter`]; `GetAnyCharacter()`'s sentinel is a
/// set that passes every player's character). `None` is any: the number 0 passes everything (`0x5F79F0`). A nil never
/// reaches the parse (`params` is [`unpacked_params`]). For the occupant the strings `"Hero"`
/// (`wifpmcgarage.lua:410`, `pmccon003.lua:135`) and `"Human"` (`munitions.lua:268`) are any: a departure, as the host
/// is not asked whether a rider's character carries those labels, and every rider of the port's seat queue is a human.
fn seat_filter(params: &Table, index: usize, host: &SharedHost) -> LuaResult<Option<DeathFilter>> {
    match params.get::<Value>(index)? {
        Value::Number(0.0) => Ok(None),
        Value::String(s) if index == 1 && ["hero", "human"].iter().any(|w| s.as_bytes().eq_ignore_ascii_case(w.as_bytes())) => Ok(None),
        _ => death_filter(params, index, host),
    }
}

/// An `Event.ObjectHibernation` condition (factory `0x5F2530`, parse `0x5F2300`, poll
/// `FUN_005F2440`). The script update polls it every frame ([`docs/reverse_engineer/hibernation_grid.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/hibernation_grid.md)
/// §6a); it is not raised by a transition.
#[derive(Debug, Clone, PartialEq)]
enum HibernationSubject {
    /// A non-zero guid: the entity test.
    Guid(u64),
    /// No guid, a layer name: the layer form.
    Layer(String),
}

#[derive(Debug, Clone, PartialEq)]
struct HibernationCondition {
    subject: HibernationSubject,
    /// The activation state it waits for: 2 when the phase's first letter, case-folded, is `'a'`
    /// (and when there is no phase); 0 for anything else. So `"awake"`/`"a"` wait for awake,
    /// `"hibernated"`/`"s"` for asleep — and the one `"asleep"` site (`gurcon002.lua:194`) waits for
    /// awake, as in retail.
    state: u8,
    /// The optional model detail level (`+0x2C`); only the awake form keeps one.
    detail: Option<i32>,
}

/// Parse `{[layer name], [guid], [phase], [detail]}` the way `0x5F2300` reads its arguments: a
/// string (or number) first is a layer name; a guid is taken only from a lightuserdata/userdata and
/// moves the index on only when read; the phase defaults to `"a"`; the detail is a number truncated
/// toward zero. `None` when there is neither a guid nor a layer name (`Event.Create` returns nil).
fn parse_hibernation(params: &Table) -> LuaResult<Option<HibernationCondition>> {
    let mut i = 1;
    let layer = match params.get::<Value>(i)? {
        Value::String(_) | Value::Number(_) => {
            i += 1;
            Some(params.get::<String>(1)?)
        }
        _ => None,
    };
    let guid = match params.get::<Value>(i)? {
        Value::LightUserData(_) => {
            let g = params.get::<Guid>(i)?.raw();
            i += 1;
            g
        }
        // Retail also reads a full userdata's handle (tag 7, `+0x18`); this host never makes one.
        Value::Other(_, "userdata") => {
            return Err(mercs2_luac::rt::Error::RuntimeError(
                "Event.ObjectHibernation: a full-userdata guid is not modelled by this host".into(),
            ))
        }
        _ => 0,
    };
    let phase = match params.get::<Value>(i)? {
        Value::String(_) => {
            let p = params.get::<String>(i)?;
            i += 1;
            p
        }
        _ => "a".to_string(),
    };
    let state = if phase.bytes().next().is_some_and(|c| c.eq_ignore_ascii_case(&b'a')) { 2 } else { 0 };
    // `cvttss2si` on the single-precision value (`0x59F886`).
    let detail = match params.get::<Value>(i)? {
        Value::Number(n) if state == 2 => Some(n as f32 as i32),
        _ => None,
    };
    let subject = match (guid, layer) {
        (0, None) => return Ok(None),
        (0, Some(l)) => HibernationSubject::Layer(l),
        (g, _) => HibernationSubject::Guid(g),
    };
    Ok(Some(HibernationCondition { subject, state, detail }))
}

/// An `Event.ObjectHealth` condition, read by the parse `0x5F1530` (factory `0x5F1870`, test `0x5F16D0`, fire
/// `0x5F17D0`): the subject guid (`+0x24`), the threshold (`+0x20`) and the op flags (`+0x2C`: `=` bit 0, `<` bit 1,
/// `>` bit 2) that `0x5EDD90` reads from the op string.
#[derive(Debug, Clone, Copy, PartialEq)]
struct HealthCondition {
    subject: u64,
    threshold: f32,
    flags: u8,
    /// `+0x28`: the node hash of the four-argument form (`0x59FB00`), 0 for the whole object.
    node: u32,
}

/// `pandemic_hash_m2("*")`, the node `0x5F12D0` (`0x5F1304`) and the parse `0x5F1530` (`0x5F1618`) compare with: every part.
const NODE_ANY: u32 = 0x27DE_7135;

impl HealthCondition {
    /// `comparator(a = health, b = threshold)` by the flags: `=` `0x5EDD70` (`ucomiss`, unordered is false), `<=`
    /// `0x5EDD10`, `>` `0x5EDD30`, `>=` `0x5EDD50`, and `<` `0x5EDCF0`, which flags 0, 2, 6 and 7 all use.
    fn holds(&self, health: f32) -> bool {
        match self.flags {
            1 => health == self.threshold,
            3 => health <= self.threshold,
            4 => health > self.threshold,
            5 => health >= self.threshold,
            _ => health < self.threshold,
        }
    }
}

/// The flags of an op string, read as `0x5EDD90` reads it: `=` (bit 0) when byte 0 or byte 1 is `=`; then `<`
/// (bit 1) or `>` (bit 2) from byte 0 only. A byte past the end reads as 0. NOT READ: the exe reads byte 1 of an
/// empty string past its terminator; the port does not model that byte.
fn health_op_flags(op: &str) -> u8 {
    let b = op.as_bytes();
    let at = |i: usize| b.get(i).copied().unwrap_or(0);
    let mut flags = 0;
    if at(0) == b'=' || at(1) == b'=' {
        flags |= 1;
    }
    if at(0) == b'<' {
        flags |= 2;
    } else if at(0) == b'>' {
        flags |= 4;
    }
    flags
}

/// The op string the fire pushes, built from the flags by `0x5F17D0`: `<` (bit 1) or else `>` (bit 2), then `=`
/// (bit 0). Flags 0 push `""`, although the test compares with `<` for them.
fn health_op_text(flags: u8) -> &'static str {
    match (flags & 2 != 0, flags & 4 != 0, flags & 1 != 0) {
        (true, _, false) => "<",
        (true, _, true) => "<=",
        (false, true, false) => ">",
        (false, true, true) => ">=",
        (false, false, true) => "=",
        (false, false, false) => "",
    }
}

/// The guid words of the roster sentinels (`0x5F15DC`, `0x5F15EA`): the parse accepts them, and the test walks the
/// characters (`0x5F172A`). That walk is not ported.
const ROSTER_SENTINELS: [u64; 2] = [0xF000_0000, 0xF000_0001];

/// The result of the parse `0x5F1530` on an `Event.ObjectHealth` registration's arguments.
enum HealthParse {
    /// A read the exe's reader rejects: `Event.Create` returns nil (`0x5F1599`, no message), or a guid that is no object
    /// or a node the object lacks (printed by [`parse_health`]).
    Rejected,
    /// Registered and never answered; the reason is logged once at `Event.Create`. The sentinels walk the roster
    /// (`0x5F172A`); that is not ported.
    Unanswered(&'static str),
    Answered(HealthCondition),
}

/// `0x5F1530`'s reads on `{guid, op, threshold}`, or on the four-argument form `{guid, node, op, threshold}` (the form is
/// the count of the argument list, `ecx >= 0x20`). A subject of 0 is rejected: no record can hold guid 0 (INFERRED).
/// After the reads, the exe's common tail (`0x5F15DC`) passes a sentinel and otherwise looks the subject up in its object
/// table `0x17C02D8` (`0x5F15FA`): no row is "Invalid object" (`0xBBAFAC`) and the parse is false. Then, by the node
/// (`0x5F162E`): `*` passes (`0x5F1638`); another node must be one of the object's NodeHealth nodes (`0x649440`), else
/// "Nodehealth not found" (`0xBBAFBC`); node 0 needs a row of the `Health` pool `0x17BBF58` (`0x5F167E`), its own or its
/// template's, else "No health found" (`0xBBAF9C`). The host cannot be asked for that row of an object with no live
/// record ([`crate::EngineHost::object_has_health_record`] answers for a live one only), so such a subject is registered.
fn parse_health(params: &Table, host: &SharedHost) -> LuaResult<HealthParse> {
    let subject = Guid::from_value(&params.get::<Value>(1)?).raw();
    if subject == 0 {
        return Ok(HealthParse::Rejected);
    }
    let four = params.len() >= 4;
    // `0x59FB00`: the node name argument hashed (`0x824270`); no readable name or a hash of 0 is the exe's `< 1`.
    let mut node = 0;
    if four {
        match params.get::<String>(2) {
            Ok(name) if mercs2_formats::hash::pandemic_hash_m2(&name) != 0 => node = mercs2_formats::hash::pandemic_hash_m2(&name),
            _ => return Ok(HealthParse::Rejected),
        }
    }
    let (op_index, threshold_index) = if four { (3, 4) } else { (2, 3) };
    let Ok(op) = params.get::<String>(op_index) else { return Ok(HealthParse::Rejected) };
    let Ok(threshold) = params.get::<f32>(threshold_index) else { return Ok(HealthParse::Rejected) };
    let sentinel = ROSTER_SENTINELS.contains(&subject);
    if sentinel {
        return Ok(HealthParse::Unanswered("a roster sentinel subject (every character) is not ported"));
    }
    let live = host.borrow().object_has_health_record(subject);
    if !live && !host.borrow().object_is_valid(subject) {
        eprintln!("[ObjectHealth] Invalid object: guid {subject:#x} is no object (0xBBAFAC): Event.Create returns nil");
        return Ok(HealthParse::Rejected);
    }
    if node != 0 && node != NODE_ANY && !host.borrow().object_has_node_health(subject, node) {
        eprintln!("[ObjectHealth] Nodehealth not found: guid {subject:#x} has no node {node:#x} (0xBBAFBC): Event.Create returns nil");
        return Ok(HealthParse::Rejected);
    }
    static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if node == 0 && !live && !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
        println!("[unported] 0x005857E0 Event.ObjectHealth on {subject:#x}: no live health record and the Health row is not checked; registered, and not answered until the object has one");
    }
    Ok(HealthParse::Answered(HealthCondition { subject, threshold, flags: health_op_flags(&op), node }))
}

/// An `Event.ObjectIsReady` registration, read by the parse `0x5F2670`: the guid (`+0x20`), the model detail `n`
/// (`0x59F820` on the second argument: a number truncated, anything unreadable `-1`) and the flag (`+0x24`), whether the
/// guid has an `Ai` row when the registration is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ReadyCondition {
    subject: u64,
    n: i32,
    ai_row: bool,
}

/// What the test `0x5F2560` answers.
#[derive(Debug, PartialEq, Eq)]
enum Readiness {
    Ready,
    NotReady,
    /// The exe's answer needs a read the port does not have: the reason is logged once and the object is not ready.
    Unknown(&'static str),
}

impl ReadyCondition {
    /// The core `0x3110000`. With the `Ai` row: the agent is live (`0x58F030`). Without: the physics owner `R`
    /// (`0x432740`) has a link (`[R + 0x50] > 0`); with no owner the exe asks the ModelName container (`0x6496B0`),
    /// which the port does not hold. Past either, `n == -1` is ready; any other `n` is the model clause (`0x520EF0`).
    fn test(&self, host: &dyn EngineHost) -> Readiness {
        if self.subject == 0 {
            return Readiness::Unknown("guid 0: the walk of the object list 0x17BF490 is not ported (no shipped call passes it)");
        }
        let past_core = if self.ai_row {
            host.object_ai_agent_live(self.subject)
        } else {
            match host.object_physics_owner_links(self.subject) {
                Some(links) => links > 0,
                None => return Readiness::Unknown("no physics owner: the exe asks the ModelName container 0x6496B0, which is not ported"),
            }
        };
        if !past_core {
            return Readiness::NotReady;
        }
        if self.n == -1 {
            Readiness::Ready
        } else {
            Readiness::Unknown("n is not -1: the model clause 0x520EF0 / 0x4352B0 is not ported (no shipped call reaches it)")
        }
    }
}

/// `0x5F2670`'s reads on `{guid, [n]}`.
fn parse_ready(params: &Table, host: &SharedHost) -> ReadyCondition {
    let subject = Guid::from_value(&params.get::<Value>(1).unwrap_or(Value::Nil)).raw();
    let n = match params.get::<Value>(2) {
        Ok(Value::Number(_) | Value::String(_)) => params.get::<f32>(2).map_or(-1, |v| v as i32),
        _ => -1,
    };
    let ai_row = host.borrow().object_has_ai_row(subject);
    ReadyCondition { subject, n, ai_row }
}

/// The controller state of one player slot as the exe's button queries read it: the input record's pressed, held and
/// released bits (`+0x20`, `+0x28`, `+0x30`; bit `i` is the Lua `Joystick` pad index `i`), the slot's let-through mask
/// (`+0x8`, `+0xC`), and the owner's two input flags (`Player.SetInputEnabled`: `+0x244`, `+0x245`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PadState {
    pub pressed: u64,
    pub held: u64,
    pub released: u64,
    pub mask: u64,
    pub input_enabled: bool,
    pub input_enabled_secondary: bool,
}

/// The controller slots the exe's button query walks (`[0xED1D08]+8`, four slots of `0x20` bytes).
const PAD_SLOTS: u8 = 4;
/// The start code (`0x17`), which `0x4BEDD0` asks through the owner's secondary input flag.
const START_CODE: u8 = 23;

/// An `Event.Button` registration (parse `0x5F58F0`, test `0x5F5B00`, fire `0x5F5D50`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ButtonCondition {
    /// The player guid (`+0x28`): when it is set, the handler's number must be that player's controller slot.
    subject: u64,
    /// The button code (`+0x20`), from [`button_code`].
    code: u8,
    /// The action the registration names (`+0x24`).
    edge: ButtonEdge,
    /// The flag byte (`+0x2C`); the parse stores a nonzero one for every registration.
    flag: u8,
}

/// The action of an `Event.Button`: `press`, `release`, `held`, and any other string, which calls all three helpers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ButtonEdge {
    Press,
    Release,
    Held,
    Other,
}

impl ButtonEdge {
    /// The action's string, which the fire pushes last (the original's `BTN selection press 0 selection press`, the
    /// scene `events/button`). `Other` has none here: its text is not read yet.
    fn text(self) -> Option<&'static str> {
        match self {
            ButtonEdge::Press => Some("press"),
            ButtonEdge::Release => Some("release"),
            ButtonEdge::Held => Some("held"),
            ButtonEdge::Other => None,
        }
    }
}

/// The code of an `Event.Button` name, from the parse's compare tree (`0x5F58F0`), or `None` for an unknown name
/// ("Invalid button", `0xBBB1F0`). The exe compares the name's case-folded hash, so the match is case-insensitive.
fn button_code(name: &str) -> Option<u8> {
    Some(match name.to_ascii_lowercase().as_str() {
        "action" => 5,
        "selection" => 6,
        "cancel" => 8,
        "lsleft" => 9,
        "lsright" => 10,
        "lbutton" => 18,
        "rtrigger" => 20,
        "start" => 23,
        "select" => 24,
        "drive" => 27,
        _ => return None,
    })
}

/// The pad bit a code's helper calls test: code 27 (`drive`) calls them with 6 (`0x5F5B1A`), every other code is its bit.
fn button_bit(code: u8) -> u8 {
    if code == 27 {
        6
    } else {
        code
    }
}

/// The strings the fire pushes after the number, by code (`0x5F5D50`); codes 9 and 10 push none.
fn button_names(code: u8) -> &'static [&'static str] {
    match code {
        5 => &["action"],
        6 => &["selection"],
        8 => &["cancel"],
        18 => &["lbutton"],
        20 => &["rtrigger", "lbutton"],
        23 => &["start"],
        24 => &["select"],
        27 => &["drive"],
        _ => &[],
    }
}

/// The result of the parse `0x5F58F0` on `{player, name, action, [flag]}`.
enum ButtonParse {
    /// `Event.Create` returns nil: an unknown name, or an action that is not read.
    Rejected,
    Answered(ButtonCondition),
}

fn parse_button(params: &Table) -> LuaResult<ButtonParse> {
    let subject = Guid::from_value(&params.get::<Value>(1)?).raw();
    let Ok(name) = params.get::<String>(2) else { return Ok(ButtonParse::Rejected) };
    let Some(code) = button_code(&name) else {
        eprintln!("[Button] Invalid button \"{name}\" (0xBBB1F0): Event.Create returns nil");
        return Ok(ButtonParse::Rejected);
    };
    let Ok(action) = params.get::<String>(3) else {
        eprintln!("[Button] no action for \"{name}\": Event.Create returns nil (the reader 0x59FB00 on nil is not read)");
        return Ok(ButtonParse::Rejected);
    };
    let edge = match action.to_ascii_lowercase().as_str() {
        "press" => ButtonEdge::Press,
        "release" => ButtonEdge::Release,
        "held" => ButtonEdge::Held,
        _ => ButtonEdge::Other,
    };
    // `0x59F6D0` reads the flag; a value above 0 is stored, anything else (or no value) stores 1.
    let flag_value = params.get::<f32>(4).unwrap_or(0.0);
    let flag = if flag_value > 0.0 { flag_value.clamp(1.0, 255.0) as u8 } else { 1 };
    Ok(ButtonParse::Answered(ButtonCondition { subject, code, edge, flag }))
}

/// One of the exe's three helpers for one edge (`0x4BEAB0` press, `0x4BEBF0` release, `0x4BEB50` held): the first slot,
/// in order, whose player is asked for the code, whose let-through mask holds the code's bit, and whose state holds it.
fn pad_edge_slot(host: &dyn EngineHost, code: u8, flag: u8, edge: ButtonEdge) -> Option<u8> {
    let bit = 1u64 << button_bit(code);
    (0..PAD_SLOTS).find(|&slot| {
        let Some(st) = host.pad_state(slot) else { return false };
        // `0x4BEDD0`: a `flag` of 0 asks no player; start is asked through the secondary flag, the rest the primary.
        let asked = flag != 0 && if code == START_CODE { st.input_enabled_secondary } else { st.input_enabled };
        let bits = match edge {
            ButtonEdge::Press => st.pressed,
            ButtonEdge::Release => st.released,
            ButtonEdge::Held => st.held,
            ButtonEdge::Other => return false,
        };
        asked && st.mask & bit != 0 && bits & bit != 0
    })
}

/// `0x4BEAB0(code, &slot, flag)`: the first controller slot whose player may be asked for `code`, whose let-through
/// mask holds it and whose state has it newly down; the engine's own callers (the pump's start check `0x2485CA0`)
/// ask it as the `Event.Button` test does.
pub fn pad_pressed_slot(host: &dyn EngineHost, code: u8, flag: u8) -> Option<u8> {
    pad_edge_slot(host, code, flag, ButtonEdge::Press)
}

/// The slot the test's helpers answer with. An `Other` action calls press, release and held in turn; the last one that
/// answers sets the number.
fn pad_hit(host: &dyn EngineHost, code: u8, flag: u8, edge: ButtonEdge) -> Option<u8> {
    match edge {
        ButtonEdge::Other => {
            let mut out = None;
            for e in [ButtonEdge::Press, ButtonEdge::Release, ButtonEdge::Held] {
                if let Some(slot) = pad_edge_slot(host, code, flag, e) {
                    out = Some(slot);
                }
            }
            out
        }
        e => pad_edge_slot(host, code, flag, e),
    }
}

/// `0x5F5B00`: the slot that answers the registration. A registration with a subject also needs that player's slot to be
/// the number (the node of `0x6496B0`, `+0x30`); a subject without a slot never fires.
fn test_button(host: &dyn EngineHost, c: &ButtonCondition) -> Option<u8> {
    let out = pad_hit(host, c.code, c.flag, c.edge)?;
    if c.subject != 0 && host.player_slot(c.subject) != Some(out) {
        return None;
    }
    Some(out)
}

/// One registered event handler.
struct EventReg {
    kind: i64,
    persistent: bool,
    callback: Function,
    cbargs: Vec<Value>,
    // ScriptEvent:
    script_name: Option<String>,
    filter: Option<Function>,
    // TimerRelative:
    timer_remaining: Option<f32>,
    timer_period: Option<f32>,
    // Condition kinds (ObjectDeath/…): the subject GUID the engine fires against.
    subject: Option<u64>,
    // ObjectHibernation: what the polled condition tests — see [`HibernationCondition`].
    hibernation: Option<HibernationCondition>,
    // ObjectInSeat: the `{occupant, vehicle, seat, action}` filter. `subject` holds the occupant.
    in_seat: Option<InSeatFilter>,
    // ContextAction (kind 6, factory `0x5F4880`): `{player, object}`; `subject` holds the player, `death_filters[1]` the
    // object's filter (`+0x24`).
    // ObjectWinched (kind 27): `{cargo, winch owner, word}`; `subject` holds the cargo, this the owner and the mask
    // (`+0x28`, [`winch_mask_of_word`]) tested against the event kind the winch posts (`0x4463E0`: 1 attach, 2 detach).
    winched: Option<(Option<u64>, u32)>,
    // AnimationEvent, ObjectTowed, ObjectHealthLessThan, HumanAnimationNearlyCompleted, Player: see [`Rec`].
    rec: Option<Rec>,
    // ObjectDeath: the filters of `{filter, [filter2], [filter3]}`; slot k tests record word k (`0x005F1960`).
    // HumanStateTransition: slot 0 is the person's filter (`+0x20`), tested by `0x5F8390` against the record's guid.
    death_filters: [Option<DeathFilter>; 3],
    // HumanStateTransition: what the parse `0x5F4C10` left at `+0x24..+0x34`.
    transition: Option<TransitionFilter>,
    // ObjectDeath: set once the registration logged that one of its filter handles was freed.
    death_logged: bool,
    // GameStateChange: the state and phase name hashes (`+0x20`, `+0x24`) this handler waits for, fired by the engine's
    // state machine via `fire_game_state_change`.
    state_match: Option<(u32, u32)>,
    // GUI kinds with a checker: the record the checker last posted (the exe's per-registration state).
    gui_state: Option<Vec<u32>>,
    // Boundary: the exe's record (parse, test and fire in `crate::boundary`), polled by the category-7 walk.
    boundary: Option<BoundaryRecord>,
    // Boundary: set once the registration has logged its unported step (see `test_cat7`).
    boundary_logged: bool,
    // ObjectHealth: the condition the category-7 walk tests. A registration the parse does not answer has none.
    health: Option<HealthCondition>,
    // Button: the condition the category-7 walk tests (`test_button`).
    button: Option<ButtonCondition>,
    // ObjectIsReady: the condition the category-7 walk tests, and whether the registration has logged an unknown answer.
    ready: Option<ReadyCondition>,
    ready_logged: bool,
    // ObjectProximity: the record the category-7 walk tests (`test_proximity`).
    proximity: Option<ProximityRecord>,
}

/// The script-side event manager: a handle→registration table. Shared (`Rc<RefCell>`) across the
/// Create/Delete/Post/__pump closures. Single-threaded (the VM + engine share the main thread).
#[derive(Default)]
struct EventManager {
    next: i64,
    regs: BTreeMap<i64, EventReg>,
    /// The engine host the registrations' filters are read from. Set by [`install`], which owns the host for the VM's
    /// lifetime.
    host: Option<SharedHost>,
    /// The kinds whose unfed registration has been named in the log (one line per kind, see [`log_unfed_kind`]).
    unfed_logged: std::collections::BTreeSet<i64>,
}

type Mgr = Rc<RefCell<EventManager>>;

/// Convert the optional callback-args table into an owned `Vec<Value>` (the sequence part).
fn seq_values(t: &Option<Table>) -> LuaResult<Vec<Value>> {
    match t {
        Some(t) => t.clone().sequence_values::<Value>().collect(),
        None => Ok(Vec::new()),
    }
}

/// The words an `Event.HumanStateTransition` registration holds (parse `0x5F4C10`, test `0x5F4CE0`); a 0 word is a wildcard.
#[derive(Debug, Clone, Copy, Default)]
struct TransitionFilter {
    /// `+0x24` / `+0x28`: the stance and action the person left (record `+0x0C` / `+0x10`).
    from: (u32, u32),
    /// `+0x2C` / `+0x30`: the stance and action it entered (record `+0x04` / `+0x08`).
    to: (u32, u32),
    /// `+0x34`: the record's `+0x14` word.
    event: u32,
}

/// The pair parse `0x5F4B50` (a SecuROM stub; its body read from the mid-mission capture, `0x28CD000`): `"Stance.Action"`
/// hashes each half with `pandemic_hash_m2` (`0x824270`); a half that is empty or begins with `*` is 0; a string with no
/// `.` is the stance alone; a string beginning with `*` is both 0. The caller zeroes both words first and does not call for
/// an empty string.
fn parse_state_pair(text: &str) -> (u32, u32) {
    let half = |s: &str| if s.is_empty() || s.starts_with('*') { 0 } else { mercs2_formats::hash::pandemic_hash_m2(s) };
    if text.starts_with('*') {
        return (0, 0);
    }
    match text.split_once('.') {
        None => (half(text), 0),
        Some((stance, action)) => (half(stance), half(action)),
    }
}

/// The test of an `Event.AnimationEvent` registration (vtable slot 2 of `0xBBB540`, `0x5F4AF0`, thiscall, `ret 8`):
/// the registration's subject word (`+0x20`) and the message's first word (`+0x00`) must agree unless either is 0 (a 0
/// word is a wildcard), and the registration's event word (`+0x24`) must equal the message's third word (`+0x08`).
/// Returns the bool the exe leaves in `al`.
pub fn animation_event_matches(subject: u32, event: u32, message: [u32; 3]) -> bool {
    if subject != 0 && message[0] != 0 && subject != message[0] {
        return false;
    }
    event == message[2]
}

/// The attach/detach mask the parse `0x5F1FC0` leaves at `+0x28` of an `Event.ObjectWinched` registration, from the
/// word of its third argument: a first letter that folds to `a` (`0x5F202A`) gives 1, plus 2 when the second letter
/// folds to `n` (`0x5F203B`); any other first letter gives 2. So `"a"` and `"Attach"` are attach only (1), `"any"` is
/// both (3), `"Detach"` and every other word is detach (2). The bytes are the word's, the terminator past its end.
pub fn winch_mask_of_word(word: &[u8]) -> u32 {
    let at = |i: usize| word.get(i).copied().unwrap_or(0).to_ascii_lowercase();
    if at(0) != b'a' {
        return 2;
    }
    1 + 2 * u32::from(at(1) == b'n')
}

/// `pandemic_hash_m2("Attach")`: the word hash for which the parse `0x5F20E0` leaves mask 1 (`0x5F2137`).
pub const TOW_WORD_ATTACH: u32 = 0x3FAB_092A;
/// `pandemic_hash_m2("Detach")`: the word hash for which the parse `0x5F20E0` leaves mask 2 (`0x5F214F`).
pub const TOW_WORD_DETACH: u32 = 0x6A75_ED48;

/// The mask the parse `0x5F20E0` leaves at `+0x28` of an `Event.ObjectTowed` registration, from the hash of its third
/// argument (`0x59FB00`): 1 for `Attach`, 2 for `Detach`, 3 for every other word.
pub fn tow_mask_of_hash(hash: u32) -> u32 {
    if hash == TOW_WORD_ATTACH {
        return 1;
    }
    2 + u32::from(hash != TOW_WORD_DETACH)
}

/// One of the two filter fields of a pair registration's record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterSlot {
    /// Record `+0x20`.
    At20,
    /// Record `+0x24`.
    At24,
}

/// The test of an `Event.ContextAction` registration (`0x5F47D0`, vtable `0xBBB518`): the filter at `+0x24` on the message's word 1
/// (`0x5F47D6`, `0x5F47DC`), then the filter at `+0x20` on word 0 (`0x5F47EE`, `0x5F47F0`). `filter(slot, word index)` is
/// the answer of `0x5F8390` for that slot's filter on that message word.
pub fn pair_matches(mut filter: impl FnMut(FilterSlot, usize) -> bool) -> bool {
    filter(FilterSlot::At24, 1) && filter(FilterSlot::At20, 0)
}

/// The test of an `Event.ObjectWinched` registration (`0x5F2070`): the filter at `+0x24` on message word 1 (`0x5F2076`,
/// `0x5F207C`), then the filter at `+0x20` on word 0 (`0x5F2090`, `0x5F2092`), then the registration's mask (`+0x28`) shares
/// a bit with the message's word 2 (1 attach, 2 detach). The parse `0x5F1FC0` reads argument 1 into `+0x24`.
pub fn winch_matches(mask: u32, kind: u32, filter: impl FnMut(FilterSlot, usize) -> bool) -> bool {
    pair_matches(filter) && mask & kind != 0
}

/// The test of an `Event.ObjectTowed` registration (`0x5F2170`): the filter at `+0x20` on message word 1 (`0x5F2176`,
/// `0x5F217C`), then the filter at `+0x24` on word 0 (`0x5F2190`, `0x5F2192`), then the mask (`+0x28`) against word 2. The
/// parse `0x5F20E0` reads argument 1 into `+0x20` (`0x5F20E8`) and argument 2 into `+0x24` (`0x5F2103`), so argument 1 is
/// tested on word 1: the reverse of `0x5F2070`.
pub fn tow_matches(mask: u32, kind: u32, mut filter: impl FnMut(FilterSlot, usize) -> bool) -> bool {
    filter(FilterSlot::At20, 1) && filter(FilterSlot::At24, 0) && mask & kind != 0
}

/// The test of an `Event.ObjectHealthLessThan` registration (`0x5F14A0`, vtable `0xBBB3BC`): the message's first word is
/// the registration's guid (`+0x24`), and then the exe's health read `0x5F12D0` on that guid decides: a read that finds
/// nothing is true, otherwise true when the threshold (`+0x20`) is greater than the health (`comiss`; unordered is false).
pub fn health_less_than_matches(guid: u32, threshold: f32, message_guid: u32, health: Option<f32>) -> bool {
    if message_guid != guid {
        return false;
    }
    health.is_none_or(|h| threshold > h)
}

/// The test of an `Event.Player` registration (`0x5F4730`): the message's word 0 is the registration's subject (`+0x20`,
/// 0 is any), word 1 its first name (`+0x24`), and word 2 its second name (`+0x28`, 0 is any).
pub fn player_event_matches(subject: u32, first: u32, second: u32, message: [u32; 3]) -> bool {
    (subject == 0 || subject == message[0]) && first == message[1] && (second == 0 || second == message[2])
}

/// The test of an `Event.GameStateChange` registration (`0x5F4660`): the message's word 1 is the registration's state
/// (`+0x20`), word 2 its phase (`+0x24`, 0 is any), and word 0 is 0.
pub fn game_state_matches(state: u32, phase: u32, message: [u32; 3]) -> bool {
    message[1] == state && (phase == 0 || message[2] == phase) && message[0] == 0
}

/// One step of an `Event.TimerRelative` registration's test (`0x5F4590`): the step is added to the elapsed time (`+0x24`),
/// and the timer is due when that is not below the period (`+0x20`; `comiss` then `JB`, so a NaN is never due). The exe
/// steps by one of two clocks, chosen by the registration's flag byte (`+0x28`): `[0xD26394]` when set, else
/// `[0x1175A90]`. `Event.__pump` does not call this: it counts its one time step down.
pub fn timer_relative_elapses(elapsed: &mut f32, step: f32, period: f32) -> bool {
    let sum = step + *elapsed;
    *elapsed = sum;
    sum >= period
}

/// What a `TimerRelative` registration that fired and stays keeps (`0x5F45D0`): the elapsed time less the period, so
/// the overshoot counts towards the next period.
pub fn timer_relative_rearm(elapsed: f32, period: f32) -> f32 {
    elapsed - period
}

/// The name argument at `index` as `0x59FB00` reads it: the C string of a string (or a number's text), hashed by `0x824270`
/// (`pandemic_hash_m2`, the bytes up to the first NUL). `None` for a value that is not a string or number, and for a hash
/// of 0: the exe's reader returns false for both.
fn name_hash_arg(params: &Table, index: usize) -> LuaResult<Option<u32>> {
    let bytes = match params.get::<Value>(index)? {
        Value::String(s) => s.as_bytes(),
        Value::Number(_) => match params.get::<String>(index) {
            Ok(text) => text.into_bytes(),
            Err(_) => return Ok(None),
        },
        _ => return Ok(None),
    };
    let text = bytes.split(|&b| b == 0).next().unwrap_or(&[]);
    Ok(Some(mercs2_formats::hash::pandemic_hash_m2_bytes(text)).filter(|&h| h != 0))
}

/// What a registration of one of the record kinds below holds (the exe's record words).
#[derive(Debug, Clone)]
enum Rec {
    /// `Event.AnimationEvent` (parse `0x5F4AB0`): `+0x20` the subject (0 = any), `+0x24` the event name's hash.
    Animation { subject: u32, event: u32 },
    /// `Event.ObjectTowed` (parse `0x5F20E0`): `first` the first argument (`+0x20`, tested on message word 1 by `0x5F2170`),
    /// `second` the second (`+0x24`, message word 0), `mask` `+0x28`. A guid that is 0 or absent is any.
    Towed { first: Option<u64>, second: Option<u64>, mask: u32 },
    /// `Event.ObjectHealthLessThan` (parse `0x5F1410`): `+0x24` the guid, `+0x20` the threshold.
    HealthLessThan { guid: u32, threshold: f32 },
    /// `Event.HumanAnimationNearlyCompleted` (parse `0x5F4DC0`): `+0x20` the guid, `+0x24` the fraction.
    NearlyCompleted { guid: u32, fraction: f32 },
    /// `Event.Player` (parse `0x5F46C0`): `+0x20` the subject (0 = any), `+0x24` the first name's hash, `+0x28` the
    /// second's (0 = any).
    Player { subject: u32, first: u32, second: u32 },
}

/// One filter slot of an `Event.ObjectDeath` registration (the exe's `+0x20`, `+0x24`, `+0x28`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct DeathFilter {
    /// The ObjectFilter handle in the host's registry; `ObjectFilter.Eval` tests it.
    pub(crate) handle: u64,
    /// True when the registration made the filter (a guid, `"players"`, a label string): it is freed with the
    /// registration. A filter the script passed is shared by reference and stays the script's.
    pub(crate) owned: bool,
}

/// The ObjectFilter a registration's guid or string argument makes, owned by the registration. Retail's coercion
/// `0x005F79F0` (decompile `ghidra/pc-v10/0x005f79f0`): a light-userdata guid is a new filter whose object set holds
/// it (`AddObject`, include); the string `"players"` adds the any-character sentinel `0xF0000000`; any other string is
/// a label expression (`SetFilter`), which must parse (a string the grammar rejects is a Lua error).
fn owned_death_filter(host: &SharedHost, guid: Option<u64>, label: Option<&str>) -> DeathFilter {
    let mut h = host.borrow_mut();
    let handle = h.object_filter_create();
    if let Some(g) = guid {
        h.object_filter_add(handle, g, false);
    }
    if let Some(expr) = label {
        h.object_filter_set_expr(handle, expr);
    }
    DeathFilter { handle, owned: true }
}

/// One filter argument of `Event.ObjectDeath` at `index`, read as the exe's coercion does ([`owned_death_filter`]):
/// a filter handle the script holds is the same filter (by reference, `0x005F79F0`'s userdata arm); nil or a zero
/// guid is absent. Any other value type is not modelled: the registration gets an empty filter (matches nothing,
/// as retail's empty filter does), logged once per registration.
pub(crate) fn death_filter(params: &Table, index: usize, host: &SharedHost) -> LuaResult<Option<DeathFilter>> {
    match params.get::<Value>(index)? {
        Value::Nil => Ok(None),
        Value::String(_) => {
            let text = params.get::<String>(index)?;
            if text.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("players")) {
                return Ok(Some(owned_death_filter(host, Some(mercs2_player::roster::ANY_CHARACTER_SENTINEL), None)));
            }
            if mercs2_core::eval_label_expr(&text, &|_: &str| false).is_none() {
                return Err(mercs2_luac::rt::Error::RuntimeError(format!(
                    "Event filter \"{text}\" is not a label expression"
                )));
            }
            Ok(Some(owned_death_filter(host, None, Some(&text))))
        }
        // `0x005F79F0`'s table arm, for the entries at number keys: a guid is added to the object set, the string
        // `"players"` adds the sentinel, any other string is the label expression (`pmccon015.lua:39` passes
        // `tVehicle = {spVehicle, mpVehicle}`).
        Value::Table(t) => {
            let filter = owned_death_filter(host, None, None);
            for pair in t.pairs::<Value, Value>() {
                match pair? {
                    (Value::Number(_), v @ Value::LightUserData(_)) => {
                        let guid = Guid::from_value(&v).raw();
                        host.borrow_mut().object_filter_add(filter.handle, guid, false);
                    }
                    (Value::Number(_), Value::String(s)) => {
                        let text = s.to_string_lossy();
                        if text.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("players")) {
                            host.borrow_mut().object_filter_add(filter.handle, mercs2_player::roster::ANY_CHARACTER_SENTINEL, false);
                        } else {
                            host.borrow_mut().object_filter_set_expr(filter.handle, &text);
                        }
                    }
                    (key, value) => eprintln!(
                        "[unported] 0x005F79F0 filter argument {index}: the table entry {key:?} = {value:?} is not read"
                    ),
                }
            }
            Ok(Some(filter))
        }
        Value::LightUserData(_) => {
            let raw = params.get::<Guid>(index)?.raw();
            if raw == 0 {
                return Ok(None);
            }
            if host.borrow().object_filter_live(raw) {
                return Ok(Some(DeathFilter { handle: raw, owned: false }));
            }
            Ok(Some(owned_death_filter(host, Some(raw), None)))
        }
        _ => {
            eprintln!(
                "[events] filter argument {index} is not a guid, a string or a filter handle: not modelled; this registration matches nothing"
            );
            Ok(Some(owned_death_filter(host, None, None)))
        }
    }
}

/// The filters of `Event.ObjectDeath`'s arguments `{filter, [filter2], [filter3]}` (parse `0x005F18A0`): the first is
/// required (`None` = the registration is nil); the next are read from the following arguments and are absent when nil.
fn read_death_filters(params: &Table, host: &SharedHost) -> LuaResult<Option<[Option<DeathFilter>; 3]>> {
    let mut slots: [Option<DeathFilter>; 3] = Default::default();
    let mut index = 1;
    for (k, slot) in slots.iter_mut().enumerate() {
        match death_filter(params, index, host)? {
            Some(f) => {
                *slot = Some(f);
                index += 1;
            }
            None if k == 0 => return Ok(None),
            None => {}
        }
    }
    Ok(Some(slots))
}

/// Whether a death record passes a registration's filters (test `0x005F1960`): slot k tests candidate k, the victim
/// for the first, `word4` for the second, `word8` for the third, and every present slot must pass.
fn death_filters_pass(host: &SharedHost, reg: &mut EventReg, candidates: [u64; 3]) -> bool {
    (0..3).all(|k| death_slot_passes(host, reg, k, candidates[k]))
}

/// One slot of [`death_filters_pass`]: slot `k` on `candidate`; an empty slot passes.
fn death_slot_passes(host: &SharedHost, reg: &mut EventReg, k: usize, candidate: u64) -> bool {
    let Some(f) = reg.death_filters[k] else { return true };
    let h = host.borrow();
    if !h.object_filter_live(f.handle) {
        drop(h);
        if !reg.death_logged {
            reg.death_logged = true;
            eprintln!("[events] filter handle {} was freed while its registration is live: it matches nothing", f.handle);
        }
        return false;
    }
    h.object_filter_eval(f.handle, candidate)
}

/// Remove a registration and free the filters it owns (a filter the script passed stays).
fn remove_registration(mgr: &Mgr, h: i64) {
    let removed = mgr.borrow_mut().regs.remove(&h);
    let Some(reg) = removed else { return };
    let host = mgr.borrow().host.clone();
    if let Some(host) = host {
        for f in reg.death_filters.iter().flatten().filter(|f| f.owned) {
            host.borrow_mut().object_filter_gc(f.handle);
        }
    }
}

/// A kind no branch of [`make`] feeds: its handler is registered and never answered. Named once per kind, so a script that
/// waits on it shows in the log why nothing comes (the exe's table row says what feeds it; `HANDOVER_EVENTS_3V.md`).
fn log_unfed_kind(mgr: &Mgr, kind: i64) {
    if !mgr.borrow_mut().unfed_logged.insert(kind) {
        return;
    }
    let name = KINDS.iter().find(|(_, k)| *k == kind).map_or("(not a kind of the table)", |(n, _)| *n);
    eprintln!("[events] Event.{name} (kind {kind}): the handler is registered and never answered (this kind is not fed, unported)");
}

/// `Event.Create` / `Event.CreatePersistent` body: register a handler, return its integer handle
/// (`None` = the condition's arguments were rejected and nothing was registered → nil).
fn make(
    mgr: &Mgr,
    host: &SharedHost,
    kind: i64,
    params: Table,
    callback: Function,
    cbargs: Option<Table>,
    persistent: bool,
) -> LuaResult<Option<i64>> {
    let cbargs = seq_values(&cbargs)?;
    // Set only by the ObjectInSeat / ObjectHibernation arms; kept out of the tuple.
    let mut in_seat: Option<InSeatFilter> = None;
    let mut winched: Option<(Option<u64>, u32)> = None;
    let mut rec: Option<Rec> = None;
    let mut death_filters: [Option<DeathFilter>; 3] = Default::default();
    let mut transition: Option<TransitionFilter> = None;
    let mut hibernation: Option<HibernationCondition> = None;
    let mut health: Option<HealthCondition> = None;
    let mut button: Option<ButtonCondition> = None;
    let mut ready: Option<ReadyCondition> = None;
    let mut proximity: Option<ProximityRecord> = None;
    let (script_name, filter, timer_remaining, timer_period, subject, state_match) = if kind == KIND_SCRIPT_EVENT {
        // params = { name, [filter_fn] }
        (params.get::<String>(1).ok(), params.get::<Option<Function>>(2)?, None, None, None, None)
    } else if kind == KIND_TIMER_RELATIVE {
        // params = { seconds }
        let secs: f32 = params.get(1).unwrap_or(0.0);
        (None, None, Some(secs), Some(secs), None, None)
    } else if kind == KIND_OBJECT_DEATH {
        // params = { filter, [filter2], [filter3] } — fired when a dying object passes them (`fire_object_death`).
        // A guid is a filter whose object set holds it, so `{guid}` is the old by-guid form.
        let Some(filters) = read_death_filters(&params, host)? else { return Ok(None) };
        death_filters = filters;
        (None, None, None, None, None, None)
    } else if kind == KIND_OBJECT_HEALTH {
        // params = { guid, [node,] op, threshold } — the parse `0x5F1530` (see [`parse_health`]). The fire is
        // `poll_cat7`'s; the test is `test_cat7`'s.
        match parse_health(&params, host)? {
            HealthParse::Rejected => return Ok(None),
            HealthParse::Unanswered(why) => {
                eprintln!("[ObjectHealth] {why}: this registration is kept and never answered (unported)");
            }
            HealthParse::Answered(c) => health = Some(c),
        }
        (None, None, None, None, None, None)
    } else if kind == KIND_OBJECT_IS_READY {
        // params = { guid, [n] } — the parse `0x5F2670` (see [`parse_ready`]); the test is `test_cat7`'s.
        ready = Some(parse_ready(&params, host));
        (None, None, None, None, None, None)
    } else if kind == KIND_BUTTON {
        // params = { player, name, action, [flag] } — the parse `0x5F58F0` (see [`parse_button`]). The fire is
        // `poll_cat7`'s; the test is `test_cat7`'s.
        match parse_button(&params)? {
            ButtonParse::Rejected => return Ok(None),
            ButtonParse::Answered(c) => button = Some(c),
        }
        (None, None, None, None, None, None)
    } else if kind == KIND_OBJECT_HIBERNATION {
        // params = { [layer name], [guid], [phase], [detail] } — polled by `__pump` against the
        // host, see [`HibernationCondition`]. The awake-gate every real object script opens with:
        //   Event.Create(Event.ObjectHibernation, {uGuid, "awake"}, SetupEvents, {uGuid})
        // Neither a guid nor a layer name: no handler, and `Create` returns nil.
        let Some(c) = parse_hibernation(&params)? else { return Ok(None) };
        hibernation = Some(c);
        (None, None, None, None, None, None)
    } else if kind == KIND_OBJECT_PROXIMITY {
        // params = { who, target, op, distance, [stationary], [flat] } — the parse `0x5F2EE0`: who through the filter
        // coercion `0x5A00A0`, then [`parse_proximity`]. Tested by the category-7 walk (`test_proximity`).
        let Some(who) = death_filter(&params, 1, host)? else { return Ok(None) };
        let Some(rec) = parse_proximity(&params)? else {
            if who.owned {
                host.borrow_mut().object_filter_gc(who.handle);
            }
            return Ok(None);
        };
        death_filters[0] = Some(who);
        proximity = Some(rec);
        (None, None, None, None, None, None)
    } else if kind == KIND_OBJECT_IN_SEAT {
        // params = { occupant, vehicle, seat, action } — the parse `0x5F1B40`: two filters ([`seat_filter`]), then two
        // strings (`0x59FA40`, both required), kept as letter masks.
        let (Ok(seat), Ok(action)) = (params.get::<String>(3), params.get::<String>(4)) else { return Ok(None) };
        death_filters[0] = seat_filter(&params, 1, host)?;
        death_filters[1] = seat_filter(&params, 2, host)?;
        in_seat = Some(InSeatFilter { seat: seat_letter_mask(seat.as_bytes()), action: action_letter_mask(action.as_bytes()) });
        (None, None, None, None, None, None)
    } else if kind == KIND_HUMAN_STATE_TRANSITION {
        // params = { person, from, to, [event] } — the parse `0x5F4C10`: the person through the filter coercion
        // `0x5A00A0`, two required strings (`0x59FA40`: a missing one makes the parse false, so `Create` answers nil),
        // each read by the pair parse ([`parse_state_pair`]; an empty string leaves 0, 0), then the optional event name
        // hashed; an absent name or the default `0x27DE7135` is 0.
        let Some(person) = death_filter(&params, 1, host)? else { return Ok(None) };
        let (Ok(from), Ok(to)) = (params.get::<String>(2), params.get::<String>(3)) else {
            if person.owned {
                host.borrow_mut().object_filter_gc(person.handle);
            }
            return Ok(None);
        };
        let event = params.get::<Option<String>>(4).ok().flatten().filter(|s| !s.is_empty()).map_or(0, |s| mercs2_formats::hash::pandemic_hash_m2(&s));
        death_filters[0] = Some(person);
        transition = Some(TransitionFilter {
            from: if from.is_empty() { (0, 0) } else { parse_state_pair(&from) },
            to: if to.is_empty() { (0, 0) } else { parse_state_pair(&to) },
            event: if event == 0x27DE_7135 { 0 } else { event },
        });
        (None, None, None, None, None, None)
    } else if kind == KIND_HUMAN_ACTION_COMPLETE {
        // params = { person } — the parse `0x5F5850` is the person's filter coercion `0x5A00A0` alone; none makes the parse
        // false, so `Create` answers nil.
        let Some(person) = death_filter(&params, 1, host)? else { return Ok(None) };
        death_filters[0] = Some(person);
        (None, None, None, None, None, None)
    } else if kind == KIND_GAME_STATE_CHANGE {
        // params = { stateName, [phase] } — the parse `0x5F4620`: both names hashed (`0x59FB00`); no readable state makes
        // the parse false, no readable phase is 0 (any). Fired by the engine's state machine
        // (e.g. {"WaitForStreaming","exit"}).
        let Some(state) = name_hash_arg(&params, 1)? else { return Ok(None) };
        let phase = name_hash_arg(&params, 2)?.unwrap_or(0);
        (None, None, None, None, None, Some((state, phase)))
    } else if kind == KIND_CONTEXT_ACTION {
        // params = { player, object } (`collectable.lua:27`): fired by `fire_context_action` when the player uses the
        // action the chooser shows for that object. The parse `0x5F4790` reads both through the filter coercion `0x5A00A0`
        // and is false when either is absent (`params` is [`unpacked_params`]). The object's filter is the one `0x5F79F0`
        // makes: a filter the script holds is that filter, a guid one that holds it, a zero guid one with nothing in it,
        // the number 0 one that passes everything (no slot here). The player is still read as a guid: 0, or a value that
        // is not a guid, is any.
        if params.len() < 2 {
            return Ok(None);
        }
        if !matches!(params.get::<Value>(2)?, Value::Number(n) if n == 0.0) {
            death_filters[1] =
                Some(death_filter(&params, 2, host)?.unwrap_or_else(|| owned_death_filter(host, None, None)));
        }
        (None, None, None, None, params.get::<Guid>(1).unwrap_or(Guid::NONE).opt(), None)
    } else if kind == KIND_OBJECT_WINCHED {
        // params = { cargo, winch owner, word } (`mrxsupportdelivery.lua:195`), fired by `fire_object_winched` from the
        // winch's post `0x4463E0`. The parse `0x5F1FC0` reads the word with `0x59FA40` (a string or a number; anything
        // else makes the parse false, so `Create` answers nil) and keeps the mask [`winch_mask_of_word`] gives. All three
        // values must be there (`params` is [`unpacked_params`], so a nil entry leaves the word missing); an owner of 0 is
        // a wildcard.
        let mask = match params.get::<Value>(3)? {
            Value::String(s) => winch_mask_of_word(&s.as_bytes()),
            // `0x59FA40` also reads a number, as its text, which starts with a digit, `-`, `i` or `n`, never `a`.
            Value::Number(_) => 2,
            _ => return Ok(None),
        };
        winched = Some((params.get::<Guid>(2).unwrap_or(Guid::NONE).opt(), mask));
        (None, None, None, None, params.get::<Guid>(1).unwrap_or(Guid::NONE).opt(), None)
    } else if kind == KIND_OBJECT_TOWED {
        // params = { first, second, word } — the parse `0x5F20E0`: the first argument into `+0x20`, the second into
        // `+0x24`, the word hashed (`0x59FB00`; a missing word or a hash of 0 makes the parse false), the mask
        // [`tow_mask_of_hash`]. All three values must be there (`params` is [`unpacked_params`]); a guid of 0 is a
        // wildcard.
        let Some(hash) = name_hash_arg(&params, 3)? else { return Ok(None) };
        rec = Some(Rec::Towed {
            first: params.get::<Guid>(1).unwrap_or(Guid::NONE).opt(),
            second: params.get::<Guid>(2).unwrap_or(Guid::NONE).opt(),
            mask: tow_mask_of_hash(hash),
        });
        (None, None, None, None, None, None)
    } else if kind == KIND_ANIMATION_EVENT {
        // params = { subject, "event name" } — the parse `0x5F4AB0`: the subject (`0x5A01A0`) into `+0x20` (0 is any),
        // the name hashed (`0x59FB00`; a missing name or a hash of 0 makes the parse false) into `+0x24`.
        let subject = record_word(params.get::<Guid>(1).unwrap_or(Guid::NONE).raw()).map_err(mercs2_luac::rt::Error::RuntimeError)?;
        let Some(event) = name_hash_arg(&params, 2)? else { return Ok(None) };
        rec = Some(Rec::Animation { subject, event });
        (None, None, None, None, None, None)
    } else if kind == KIND_OBJECT_HEALTH_LESS_THAN {
        // params = { guid, threshold } — the parse `0x5F1410`: a guid (`0x59FF50`: a light userdata) into `+0x24`, a number
        // (`0x59F780`) into `+0x20`. The parse is also false, with "No health found" (`0xBBAF9C`, pushed at `0x5F147C`), for a
        // guid without a row in the `Health` pool `0x17BBF58`, its own or its template's (`0x5857E0`, `0x5F1464`). The host's
        // `object_has_health_record` answers for a live record only and `object_health` answers nil for a guid without one,
        // so the row of an object that is not realized cannot be asked for: such a guid is registered.
        let Value::LightUserData(_) = params.get::<Value>(1)? else { return Ok(None) };
        let guid = params.get::<Guid>(1)?.raw();
        let Ok(threshold) = params.get::<f32>(2) else { return Ok(None) };
        static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !host.borrow().object_has_health_record(guid) && !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
            println!("[unported] 0x005857E0 Event.ObjectHealthLessThan on {guid:#x}: no live health record and the Health row is not checked; registered");
        }
        let guid = record_word(guid).map_err(mercs2_luac::rt::Error::RuntimeError)?;
        rec = Some(Rec::HealthLessThan { guid, threshold });
        (None, None, None, None, None, None)
    } else if kind == KIND_HUMAN_ANIMATION_NEARLY_COMPLETED {
        // params = { guid, fraction } — the parse `0x5F4DC0`: a guid (`0x59FF50`) into `+0x20`, a number (`0x59F780`) into
        // `+0x24`. The test `0x5F4E20` asks the character's animation controller (entity `+0xA0`, virtual `+0x2C`), which the
        // host has no query for.
        let Value::LightUserData(_) = params.get::<Value>(1)? else { return Ok(None) };
        let guid = record_word(params.get::<Guid>(1)?.raw()).map_err(mercs2_luac::rt::Error::RuntimeError)?;
        let Ok(fraction) = params.get::<f32>(2) else { return Ok(None) };
        rec = Some(Rec::NearlyCompleted { guid, fraction });
        (None, None, None, None, None, None)
    } else if kind == KIND_PLAYER {
        // params = { subject, "name", ["name"] } (`mrxutil.lua:275`: `{uPlayer, "Human", "Enter"}`) — the parse `0x5F46C0`:
        // the subject through `0x5A01A0` into `+0x20` (a light userdata, or the number 0; anything else makes the parse
        // false), then the two names hashed (`0x59FB00`): the first required, the second 0 when there is none. `params` is
        // [`unpacked_params`].
        let subject = match params.get::<Value>(1)? {
            Value::LightUserData(_) => record_word(params.get::<Guid>(1)?.raw()).map_err(mercs2_luac::rt::Error::RuntimeError)?,
            _ if matches!(params.get::<f32>(1), Ok(n) if n == 0.0) => 0,
            _ => return Ok(None),
        };
        let Some(first) = name_hash_arg(&params, 2)? else { return Ok(None) };
        rec = Some(Rec::Player { subject, first, second: name_hash_arg(&params, 3)?.unwrap_or(0) });
        (None, None, None, None, None, None)
    } else if GuiEvent::of_kind(kind).is_some() {
        // params = { uOwnerGuid } (`mrxguibase.lua:533`): the character the checker watches.
        let owner = params.get::<Guid>(1).unwrap_or(Guid::NONE);
        (None, None, None, None, owner.opt(), None)
    } else {
        log_unfed_kind(mgr, kind);
        (None, None, None, None, None, None)
    };
    // The registration's parse runs here, before the record joins the active list (`0x5EB480`:
    // vtable slot 0 at `0x5EB4EF`), so the character it caches is the one the player has now. A false
    // parse registers nothing and `Event.Create` returns nil (`0x5F69CD`).
    let mut gui_state = None;
    if let Some(event) = GuiEvent::of_kind(kind).filter(|e| e.has_parse()) {
        let parsed = {
            let h = host.borrow();
            parse_gui_record(event, subject, |owner| {
                h.player_world_ref().and_then(|w| w.roster.by_guid(owner).map(|p| p.character))
            })
        }
        .map_err(mercs2_luac::rt::Error::RuntimeError)?;
        match parsed {
            Ok(record) => gui_state = Some(record),
            Err(fault) => {
                eprintln!("[gui] {}: owner {subject:x?}: the exe's parse is false ({fault:?}), so nothing is registered", event.name());
                return Ok(None);
            }
        }
    }
    // The Boundary parse runs here too (`0x5EB480` calls the vtable's parse before the record joins the list).
    let boundary = if kind == KIND_BOUNDARY {
        match create_boundary(&params, host)? {
            Some(rec) => Some(rec),
            None => return Ok(None),
        }
    } else {
        None
    };
    let mut m = mgr.borrow_mut();
    m.next += 1;
    let h = m.next;
    m.regs.insert(
        h,
        EventReg {
            kind,
            persistent,
            callback,
            cbargs,
            script_name,
            filter,
            timer_remaining,
            timer_period,
            subject,
            hibernation,
            in_seat,
            winched,
            rec,
            death_filters,
            transition,
            death_logged: false,
            state_match,
            gui_state,
            boundary,
            boundary_logged: false,
            health,
            button,
            ready,
            ready_logged: false,
            proximity,
        },
    );
    Ok(Some(h))
}

/// The record of an `Event.ObjectProximity` registration (vtable `0xBBB470`), its parse `0x5F2EE0`. The filter of who
/// is watched (`+0x20`) is `death_filters[0]`.
#[derive(Debug, Clone)]
struct ProximityRecord {
    /// `+0x2C`: the target object, 0 for a point. Its position is read at every test.
    target: u64,
    /// `+0x30`: the target point.
    at: [f32; 3],
    /// `+0x45` bit 0: the operator begins with `>`.
    far: bool,
    /// `+0x45` bit 1: the object must also be stationary (`0x5EDE00`).
    stationary: bool,
    /// `+0x45` bit 2: the height is left out.
    flat: bool,
    /// `+0x40`: the distance squared.
    distance_sq: f32,
    /// `+0x24`, `+0x28`: the watched objects a `>` registration has seen within, at most 64.
    inside: Vec<u64>,
    /// Set once the registration has logged what it cannot answer.
    logged: bool,
}

/// The slots of the list at `+0x24` (the 0x100 bytes the parse allocates).
const PROXIMITY_INSIDE_SLOTS: usize = 64;

/// The parse `0x5F2EE0` on `{who, [x, y, z], [target], op, distance, [stationary], [flat]}`, after the filter of who
/// (`params` is [`unpacked_params`], so a nil takes no place): a point of three numbers (`0x59FC30`), then a guid
/// (`0x5A0100`, a light userdata), each passed over when it does not read; the operator (`0x59FA40`) and the distance
/// (`0x59F780`), both required; two booleans (`0x59F6D0`). `None` (`Event.Create` answers nil) for no target (no guid
/// and the point left at 0, 0, 0, `0x5F2FDE`-`0x5F3019`) and for a player sentinel as the target (`0x5F3046`).
fn parse_proximity(params: &Table) -> LuaResult<Option<ProximityRecord>> {
    let number = |i: usize| -> LuaResult<Option<f32>> {
        Ok(match params.get::<Value>(i)? {
            Value::Number(_) | Value::String(_) => params.get::<f32>(i).ok(),
            _ => None,
        })
    };
    let mut index = 2;
    let mut at = [0.0; 3];
    if let (Some(x), Some(y), Some(z)) = (number(2)?, number(3)?, number(4)?) {
        at = [x, y, z];
        index = 5;
    }
    let mut target = 0;
    if let Value::LightUserData(_) = params.get::<Value>(index)? {
        target = params.get::<Guid>(index)?.raw();
        index += 1;
    }
    let op = match params.get::<Value>(index)? {
        Value::String(_) | Value::Number(_) => params.get::<String>(index)?,
        _ => return Ok(None),
    };
    let Some(distance) = number(index + 1)? else { return Ok(None) };
    index += 2;
    let mut flags = [false; 2];
    for flag in &mut flags {
        if let Value::Boolean(b) = params.get::<Value>(index)? {
            *flag = b;
            index += 1;
        }
    }
    if (target == 0 && at == [0.0; 3]) || ROSTER_SENTINELS.contains(&target) {
        return Ok(None);
    }
    Ok(Some(ProximityRecord {
        target,
        at,
        far: op.as_bytes().first() == Some(&b'>'),
        stationary: flags[0],
        flat: flags[1],
        distance_sq: distance * distance,
        inside: Vec::new(),
        logged: false,
    }))
}

/// Whether `from` is within the distance as `0x5F2CF0` (a player's character) and the arming loop (`0x5F35E4`) sum it:
/// x, z, then y; strictly below (`comiss`, `jbe`).
fn within_xzy(rec: &ProximityRecord, to: [f32; 3], from: [f32; 3]) -> bool {
    let d: [f32; 3] = std::array::from_fn(|i| to[i] - from[i]);
    let mut sum = d[0] * d[0] + d[2] * d[2];
    if !rec.flat {
        sum += d[1] * d[1];
    }
    rec.distance_sq > sum
}

/// The same test as the near loop (`0x5F3691`) and the leave loop (`0x5F330C`) sum it: z, y, then x.
fn within_zyx(rec: &ProximityRecord, to: [f32; 3], from: [f32; 3]) -> bool {
    let d: [f32; 3] = std::array::from_fn(|i| to[i] - from[i]);
    let mut sum = d[2] * d[2];
    if !rec.flat {
        sum += d[1] * d[1];
    }
    sum += d[0] * d[0];
    rec.distance_sq > sum
}

/// What one test of an `Event.ObjectProximity` registration found: the guids the handler's table lists, and what could
/// not be asked, if anything.
struct ProximityAnswer {
    found: Vec<u64>,
    unanswered: Option<&'static str>,
}

/// The test `0x5F3110`, on the port's host.
///
/// A filter that holds a player sentinel (`0x5F8790`) is the players' path `0x5F2D80`: every joined player's character
/// is asked against the current state, at every test; `<` lists those within, `>` those not (a character with no
/// transform is not within); `0xF0000001` lists them only when every joined player is in the list.
///
/// Otherwise the watched objects are the ones the filter names that have a physics owner (`0x432740`). `<` lists those
/// within, at every test. `>` lists an object once, when it is no longer within after having been (the list at `+0x24`).
/// An object is listed when it passes the filter, else each of its riders that does (`0x5F2C60`), once each.
///
/// Not asked: a filter of labels, whose objects the exe collects with a box query (`0x404450`), and whether an object is
/// stationary (`0x5EDE00`); neither lists anything.
fn test_proximity(host: &dyn crate::EngineHost, filter: u64, rec: &mut ProximityRecord) -> ProximityAnswer {
    let world = HostWorld(host);
    let mut answer = ProximityAnswer { found: Vec::new(), unanswered: None };
    if rec.target != 0 {
        let Some(at) = world.transform(rec.target) else { return answer };
        rec.at = at;
    }
    if let Some(sentinel) = host.object_filter_coop_player_guid(filter) {
        let mut joined = 0;
        for slot in 0..ROSTER_SLOTS {
            let Some(p) = world.roster_slot(slot) else { continue };
            if !p.joined {
                continue;
            }
            joined += 1;
            let inside = world.transform(p.character).is_some_and(|from| within_xzy(rec, rec.at, from));
            if inside != rec.far {
                answer.found.push(p.character);
            }
        }
        if sentinel != crate::boundary::SENTINEL_ANY && answer.found.len() != joined {
            answer.found.clear();
        }
        return answer;
    }
    let mut candidates = host.object_filter_objects(filter);
    if candidates.is_empty() {
        answer.unanswered = Some("the filter names no object, and a filter of labels needs the box query 0x00404450");
        return answer;
    }
    candidates.retain(|&g| host.object_physics_owner_links(g).is_some());
    if candidates.is_empty() {
        // The exe skips them too; the line shows an object the port gives no owner.
        answer.unanswered = Some("no watched object has a physics owner (0x00432740)");
        return answer;
    }
    let passes = |g: u64| host.object_filter_eval(filter, g);
    let riders = |g: u64| host.vehicle_riders(g, "dgcp");
    let list = |g: u64, found: &mut Vec<u64>| {
        let listed = if passes(g) { vec![g] } else { riders(g).into_iter().filter(|&r| passes(r)).collect() };
        for o in listed {
            if !found.contains(&o) {
                found.push(o);
            }
        }
    };
    let stationary_unknown = "whether an object is stationary (0x005EDE00) is not asked";
    if rec.far {
        let mut i = 0;
        while i < rec.inside.len() {
            let held = rec.inside[i];
            let left = candidates.iter().position(|&c| c == held).filter(|_| {
                world.transform(held).is_some_and(|from| !within_zyx(rec, rec.at, from))
            });
            match left {
                Some(_) if rec.stationary => {
                    answer.unanswered = Some(stationary_unknown);
                    i += 1;
                }
                Some(k) => {
                    candidates.swap_remove(k);
                    list(held, &mut answer.found);
                    rec.inside.swap_remove(i);
                }
                None => i += 1,
            }
        }
        for g in candidates {
            let inside = world.transform(g).is_some_and(|from| within_xzy(rec, rec.at, from));
            if !rec.inside.contains(&g) && inside && (passes(g) || riders(g).into_iter().any(passes)) && rec.inside.len() < PROXIMITY_INSIDE_SLOTS {
                rec.inside.push(g);
            }
        }
    } else {
        for g in candidates {
            if !world.transform(g).is_some_and(|from| within_zyx(rec, rec.at, from)) {
                continue;
            }
            if rec.stationary {
                answer.unanswered = Some(stationary_unknown);
                continue;
            }
            list(g, &mut answer.found);
        }
    }
    answer
}

/// The engine's reads for `Event.Boundary` and `Object.InsideBoundary` (`crate::boundary::BoundaryWorld`), from the host. A
/// roster slot is the player record `FUN_006CDAF0` finds (`roster.get`); the transform is GetTransform's; the sphere and
/// circle radii are the SphereRegion and CircleRegion pool rows; the line-region row and its asset are the LineRegion pool
/// row and its class lookup; the region shape is the placed LineRegion of the region entity.
pub(crate) struct HostWorld<'a>(pub(crate) &'a dyn crate::EngineHost);

impl BoundaryWorld for HostWorld<'_> {
    fn transform(&self, guid: u64) -> Option<[f32; 3]> {
        self.0.boundary_transform(guid)
    }

    fn roster_slot(&self, slot: u32) -> Option<RosterSlot> {
        let w = self.0.player_world_ref()?;
        w.roster.get(slot).map(|p| RosterSlot { character: p.character, joined: p.is_joined() })
    }

    fn region_shape(&self, region: u64) -> Option<LineShape> {
        self.0.boundary_region_shape(region)
    }

    fn sphere_radius(&self, region: u64) -> Option<f32> {
        self.0.boundary_sphere_radius(region)
    }

    fn circle_radius(&self, region: u64) -> Option<f32> {
        self.0.boundary_circle_radius(region)
    }

    fn line_region_row(&self, region: u64) -> Option<u32> {
        self.0.boundary_line_row(region)
    }

    fn line_region_asset(&self, word: u32) -> Option<LineShape> {
        self.0.boundary_line_asset(word)
    }
}

/// `Event.Boundary`'s parse on the Lua arguments `{subject, region, action, bStop}` (`0x5F3A40`'s readers): a region
/// that is nil or not a guid, or an action that is not a string, is the exe's failed parse (`Event.Create` returns nil,
/// nothing is registered). `bStop` is the boolean `true`; any other value reads as false (`0x59F6D0`'s two checks).
/// A region with no transform is the exe's `Invalid region, region does not exist`, printed here and nil returned.
fn create_boundary(params: &Table, host: &SharedHost) -> LuaResult<Option<BoundaryRecord>> {
    let subject = params.get::<Guid>(1).unwrap_or(Guid::NONE).raw();
    let Some(region) = params.get::<Guid>(2).ok().map(|g| g.raw()).filter(|&r| r != 0) else { return Ok(None) };
    let Ok(action) = params.get::<String>(3) else { return Ok(None) };
    let bstop = matches!(params.get::<Value>(4)?, Value::Boolean(true));
    let h = host.borrow();
    match BoundaryRecord::create(&HostWorld(&*h), subject, region, &action, bstop) {
        Ok(rec) => {
            if rec.flags & crate::boundary::MODE_MASK == 0 {
                // The shape reads as mode 0 (no LineRegion record for the region when the handler is created). An
                // any-subject registration is still evaluated every tick: the wrapper's roster walk takes mode 3 once
                // the region's shape answers containment (`BoundaryRecord::wrapper`). A single-subject one waits for
                // its shape, and once the shape answers it reaches the mode-0 branch (SecuROM code, unported), which
                // logs `Mode0Unported` from `test_cat7` and leaves the registration alone.
                if rec.flags & crate::boundary::BIT_ANY != 0 {
                    eprintln!("[boundary] Event.Boundary on region {region:#010x}: no LineRegion record at Create (mode 0); the any-subject walk evaluates it and takes mode 3 once the region's shape answers");
                } else {
                    eprintln!("[boundary] Event.Boundary on region {region:#010x}: no LineRegion record at Create (mode 0); it waits for the region's shape, then the unported mode-0 branch applies");
                }
            }
            Ok(Some(rec))
        }
        Err(BoundaryError::InvalidRegion(r)) => {
            eprintln!("[boundary] Invalid region, region does not exist (region {r:#010x})");
            Ok(None)
        }
        Err(e) => Err(mercs2_luac::rt::Error::RuntimeError(format!("Event.Boundary parse: {e:?}"))),
    }
}

/// `Event.Post(name, data)` body: fire every `ScriptEvent` handler for `name` whose filter (if any)
/// accepts `data`. One-shot handlers are removed after firing. Reentrancy-safe: callbacks (which may
/// `Event.Create`/`Delete`) run **after** the manager borrow is dropped.
fn post(mgr: &Mgr, name: &str, data: Value) -> LuaResult<()> {
    // Snapshot the candidate handlers under a short borrow — clone the fn handles out.
    let candidates: Vec<(i64, Option<Function>, Function, Vec<Value>, bool)> = {
        let m = mgr.borrow();
        m.regs
            .iter()
            .filter(|(_, r)| r.kind == KIND_SCRIPT_EVENT && r.script_name.as_deref() == Some(name))
            .map(|(h, r)| (*h, r.filter.clone(), r.callback.clone(), r.cbargs.clone(), r.persistent))
            .collect()
    };
    for (h, filter, callback, cbargs, persistent) in candidates {
        let pass = match filter {
            Some(f) => f
                .call_attr::<bool>(data.clone(), "Event.ScriptEvent.Filter")
                .unwrap_or(false),
            None => true,
        };
        if pass {
            call_handler(&callback, Variadic::from_iter(cbargs), "Event.ScriptEvent");
            if !persistent {
                mgr.borrow_mut().regs.remove(&h);
            }
        }
    }
    Ok(())
}

/// One category-7 record that fired this tick: its handler, the arguments it is called with after its own, and the
/// condition's own arguments (`Boundary` only).
struct Due {
    callback: Function,
    cbargs: Vec<Value>,
    persistent: bool,
    args: Option<FireArgs>,
    /// `ObjectHealth`: the observed health and the op string the fire pushes after the callback's arguments.
    health: Option<(f32, &'static str)>,
    /// `Button`: the slot that answered, and the strings the fire pushes after it.
    button: Option<(u8, Vec<&'static str>)>,
    label: &'static str,
}

/// Test one category-7 record (`Boundary`, `ObjectHibernation` or `ObjectHealth`) against the host; `None` when it does
/// not fire. The host is borrowed for the test only.
fn test_cat7(mgr: &Mgr, host: &SharedHost, h: i64) -> LuaResult<Option<Due>> {
    // `0x5F16D0`: the read (`0x5F12D0`, through the host's `object_health`), then the comparator on (health, threshold).
    let health = mgr.borrow().regs.get(&h).and_then(|r| r.health);
    if let Some(c) = health {
        // The exe's read `0x5F12D0` fails for a guid that has no health: the test is false (`0x5F16D0`). The host answers
        // for a live record only; the exe's arm for an object without one (`0x5F13BD`: 0 when the object row's `+0x1A & 1`
        // is set, else the authored `Health` value) is not read here.
        let observed = {
            let h = host.borrow();
            // `0x5F12D0` with a node: an object with a RuntimeNodeHealth row answers from it (`0x5F1315`-`0x5F1380`): the
            // node's entry (`0x435140`; none: false) or, for `*`, the first entry the comparator passes (none: false).
            // An object without a row falls through to its whole-object health (`0x5F13A0`).
            match (c.node != 0).then(|| h.object_part_healths(c.subject)).flatten() {
                Some(parts) if c.node == NODE_ANY => match parts.iter().find(|(_, cur)| c.holds(*cur)) {
                    Some((_, cur)) => *cur,
                    None => return Ok(None),
                },
                Some(parts) => match parts.iter().find(|(node, _)| *node == c.node) {
                    Some((_, cur)) => *cur,
                    None => return Ok(None),
                },
                None => {
                    if !h.object_has_health_record(c.subject) {
                        return Ok(None);
                    }
                    match h.object_health(c.subject) {
                        Some(hp) => hp,
                        None => return Ok(None),
                    }
                }
            }
        };
        if !c.holds(observed) {
            return Ok(None);
        }
        let m = mgr.borrow();
        let Some(r) = m.regs.get(&h) else { return Ok(None) };
        return Ok(Some(Due {
            callback: r.callback.clone(),
            cbargs: r.cbargs.clone(),
            persistent: r.persistent,
            args: None,
            health: Some((observed, health_op_text(c.flags))),
            button: None,
            label: "Event.ObjectHealth",
        }));
    }
    // `0x5F5B00`: the controller slots (`0x4BEAB0`, `0x4BEB50`, `0x4BEBF0`) against the registration's edge.
    let button = mgr.borrow().regs.get(&h).and_then(|r| r.button);
    if let Some(c) = button {
        let out = test_button(&*host.borrow(), &c);
        let Some(out) = out else { return Ok(None) };
        let mut names = button_names(c.code).to_vec();
        names.extend(c.edge.text());
        let m = mgr.borrow();
        let Some(r) = m.regs.get(&h) else { return Ok(None) };
        return Ok(Some(Due {
            callback: r.callback.clone(),
            cbargs: r.cbargs.clone(),
            persistent: r.persistent,
            args: None,
            health: None,
            button: Some((out, names)),
            label: "Event.Button",
        }));
    }
    // `0x5F2770`: the core `0x5F2560` on the registration's guid; no arguments follow the handler's own.
    let ready = mgr.borrow().regs.get(&h).and_then(|r| r.ready);
    if let Some(c) = ready {
        let answer = c.test(&*host.borrow());
        let mut m = mgr.borrow_mut();
        let Some(r) = m.regs.get_mut(&h) else { return Ok(None) };
        match answer {
            Readiness::Ready => {}
            Readiness::NotReady => return Ok(None),
            Readiness::Unknown(why) => {
                if !r.ready_logged {
                    r.ready_logged = true;
                    eprintln!("[unported] 0x005F2770 Event.ObjectIsReady {h} on {:#x}: {why}: the object is not answered ready", c.subject);
                }
                return Ok(None);
            }
        }
        return Ok(Some(Due {
            callback: r.callback.clone(),
            cbargs: r.cbargs.clone(),
            persistent: r.persistent,
            args: None,
            health: None,
            button: None,
            label: "Event.ObjectIsReady",
        }));
    }
    let hibernation = mgr.borrow().regs.get(&h).and_then(|r| r.hibernation.clone());
    if let Some(c) = hibernation {
        let passes = {
            let host = host.borrow();
            match &c.subject {
                HibernationSubject::Guid(g) => host.object_hibernation_passes(*g, c.state, c.detail),
                HibernationSubject::Layer(l) => host.layer_hibernation_passes(l, c.state, c.detail),
            }
        };
        if !passes {
            return Ok(None);
        }
        let m = mgr.borrow();
        let Some(r) = m.regs.get(&h) else { return Ok(None) };
        return Ok(Some(Due {
            callback: r.callback.clone(),
            cbargs: r.cbargs.clone(),
            persistent: r.persistent,
            args: None,
            health: None,
            button: None,
            label: "Event.ObjectHibernation",
        }));
    }
    let fire = {
        let mut m = mgr.borrow_mut();
        let Some(r) = m.regs.get_mut(&h) else { return Ok(None) };
        let Some(rec) = r.boundary.as_mut() else { return Ok(None) };
        let outcome = {
            let host = host.borrow();
            rec.test(&HostWorld(&*host))
        };
        match outcome {
            Ok(false) => None,
            Ok(true) => Some(rec.fire()),
            Err(e) => {
                // The exe's step this port does not evaluate (bStop's predicate, the mode-0 branch): one line, then
                // the registration stays as it is.
                if !r.boundary_logged {
                    r.boundary_logged = true;
                    eprintln!("[unported] 0x005F3CE0 Event.Boundary {h}: {e:?}: the registration is not evaluated");
                }
                None
            }
        }
    };
    let Some(args) = fire else { return Ok(None) };
    let m = mgr.borrow();
    let Some(r) = m.regs.get(&h) else { return Ok(None) };
    Ok(Some(Due {
        callback: r.callback.clone(),
        cbargs: r.cbargs.clone(),
        persistent: r.persistent,
        args: Some(args),
        health: None,
        button: None,
        label: "Event.Boundary",
    }))
}

/// A guid as a Lua value (`lightuserdata`), or nil for `None`: the fire pushes a 0 subject or region as nil.
fn opt_guid(lua: &Lua, guid: Option<u64>) -> LuaResult<Value> {
    match guid {
        Some(g) => Guid::from(g).into_lua(lua),
        None => Ok(Value::Nil),
    }
}

/// Test one `Event.ObjectProximity` record and, when it lists anything, call its handler with its own arguments and one
/// table of the listed guids, in the order found (the fire `0x5F3740`, `0x5A1270`); a one-shot is removed first.
fn fire_proximity(lua: &Lua, mgr: &Mgr, host: &SharedHost, h: i64) -> LuaResult<()> {
    let Some((filter, mut rec)) = mgr.borrow().regs.get(&h).and_then(|r| Some((r.death_filters[0]?, r.proximity.clone()?))) else {
        return Ok(());
    };
    let answer = test_proximity(&*host.borrow(), filter.handle, &mut rec);
    if let Some(why) = answer.unanswered {
        if !rec.logged {
            rec.logged = true;
            eprintln!("[unported] 0x005F3110 Event.ObjectProximity {h} (target {:#x}, distance² {}): {why}", rec.target, rec.distance_sq);
        }
    }
    let due = {
        let mut m = mgr.borrow_mut();
        let Some(r) = m.regs.get_mut(&h) else { return Ok(()) };
        r.proximity = Some(rec);
        (!answer.found.is_empty()).then(|| (r.callback.clone(), r.cbargs.clone(), r.persistent))
    };
    let Some((callback, mut cbargs, persistent)) = due else { return Ok(()) };
    let found = lua.create_table()?;
    for (i, guid) in answer.found.into_iter().enumerate() {
        found.set(i + 1, Guid::from(guid).into_lua(lua)?)?;
    }
    cbargs.push(Value::Table(found));
    if !persistent {
        remove_registration(mgr, h);
    }
    call_handler(&callback, Variadic::from_iter(cbargs), "Event.ObjectProximity");
    Ok(())
}

/// The category-7 walk (`FUN_005EB560`'s direct block): every `Boundary` and `ObjectHibernation` record, newest first
/// (`0x5EB480` links a new record at the head of the list). Each is tested; a fired one hands its handler its
/// arguments and is removed when it is one-shot. A `Boundary` handler gets `(subject, region, "enter"|"exit")` after
/// its own arguments. The host borrow is dropped before any callback runs.
fn poll_cat7(lua: &Lua, mgr: &Mgr, host: &SharedHost) -> LuaResult<()> {
    let handles: Vec<i64> = {
        let m = mgr.borrow();
        m.regs
            .iter()
            .rev()
            .filter(|(_, r)| {
                r.hibernation.is_some() || r.boundary.is_some() || r.health.is_some() || r.button.is_some() || r.ready.is_some() || r.proximity.is_some()
            })
            .map(|(h, _)| *h)
            .collect()
    };
    for h in handles {
        if mgr.borrow().regs.get(&h).is_some_and(|r| r.proximity.is_some()) {
            fire_proximity(lua, mgr, host, h)?;
            continue;
        }
        // A callback fired earlier in this walk may have deleted this handler.
        let Some(due) = test_cat7(mgr, host, h)? else { continue };
        let Due { callback, mut cbargs, persistent, args, health, button, label } = due;
        if let Some((observed, op)) = health {
            cbargs.push(Value::Number(observed));
            cbargs.push(Value::String(lua.create_string(op)?));
        }
        if let Some((slot, names)) = button {
            cbargs.push(Value::Number(f32::from(slot)));
            for name in names {
                cbargs.push(Value::String(lua.create_string(name)?));
            }
        }
        if let Some(a) = args {
            cbargs.push(opt_guid(lua, a.subject)?);
            cbargs.push(opt_guid(lua, a.region)?);
            cbargs.push(Value::String(lua.create_string(a.state)?));
        }
        if !persistent {
            mgr.borrow_mut().regs.remove(&h);
        }
        call_handler(&callback, Variadic::from_iter(cbargs), label);
    }
    Ok(())
}

/// `Event.__pump(dt)` body (engine-driven, not a game cfunc): advance `TimerRelative` handlers and
/// fire the due ones. One-shot timers are removed; persistent ones re-arm to their period.
fn pump(mgr: &Mgr, dt: f32) -> LuaResult<()> {
    let due: Vec<(i64, Function, Vec<Value>, bool)> = {
        let mut m = mgr.borrow_mut();
        let mut due = Vec::new();
        for (h, r) in m.regs.iter_mut() {
            if let Some(rem) = r.timer_remaining.as_mut() {
                *rem -= dt;
                if *rem <= 0.0 {
                    due.push((*h, r.callback.clone(), r.cbargs.clone(), r.persistent));
                }
            }
        }
        due
    };
    for (h, callback, cbargs, persistent) in due {
        call_handler(&callback, Variadic::from_iter(cbargs), "Event.TimerRelative");
        let mut m = mgr.borrow_mut();
        if persistent {
            if let Some(r) = m.regs.get_mut(&h) {
                r.timer_remaining = r.timer_period;
            }
        } else {
            m.regs.remove(&h);
        }
    }
    Ok(())
}

/// The kind argument of `Event.Create` / `CreatePersistent` (`0x5F6660`): a number, or a string
/// `lua_tonumber` reads as one (`0x5F66A8`: type 3, or type 4 through `0x869B40`), is the kind. Any
/// other value (a nil from a name the kind table lacks, such as `Event.Timer` at `antiair.lua:364`)
/// goes to `0x5F6742`, which pushes nil and returns it: nothing is registered and nothing raises.
fn kind_arg(lua: &Lua, kind: Value) -> LuaResult<Option<i64>> {
    match kind {
        Value::Number(n) => Ok(Some(n as i64)),
        Value::String(_) => match lua.load("return tonumber(...)").call::<Value>(kind)? {
            Value::Number(n) => Ok(Some(n as i64)),
            _ => Ok(None),
        },
        _ => Ok(None),
    }
}

/// The body of `Event.Create` / `Event.CreatePersistent` (`0x5F6660`) after its arguments are read: the
/// kind (see [`kind_arg`]), then the callback, which must be a function (the exe's reader returns false
/// for any other type, and `0x5F67E5` pushes nil and returns it: nothing is registered and nothing
/// raises; INFERRED from the Xbox 360 twin `FUN_823582a0` whose reader `FUN_82308e90` tests Lua type 6,
/// the PC reader `0x5A0560` being a SecuROM thunk), then the callback-args table, taken only when it is
/// a table (the twin's second reader tests type 5 and otherwise carries on without it).
fn create(
    lua: &Lua,
    (mgr, host): (&Mgr, &SharedHost),
    kind: Value,
    params: Table,
    (callback, cbargs): (Value, Value),
    persistent: bool,
) -> LuaResult<Option<i64>> {
    let Some(kind) = kind_arg(lua, kind)? else { return Ok(None) };
    let Value::Function(callback) = callback else { return Ok(None) };
    let cbargs = match cbargs {
        Value::Table(t) => Some(t),
        _ => None,
    };
    let params = match kind {
        KIND_PLAYER | KIND_CONTEXT_ACTION | KIND_OBJECT_WINCHED | KIND_OBJECT_TOWED | KIND_OBJECT_IN_SEAT
        | KIND_OBJECT_PROXIMITY => unpacked_params(lua, &params)?,
        _ => params,
    };
    make(mgr, host, kind, params, callback, cbargs, persistent)
}

/// The arguments the parse sees. `0x5F6660` does not hand it the params table: it pushes the values `lua_next` yields from
/// it (`0x5F692D`..`0x5F6982`; `0x59DDB0` through its slot to `0x444AD0` and `luaH_next` `0x868F30`), so a nil entry takes
/// no place and the values after it move down.
fn unpacked_params(lua: &Lua, params: &Table) -> LuaResult<Table> {
    let out = lua.create_table()?;
    for (i, pair) in params.pairs::<Value, Value>().enumerate() {
        out.set(i + 1, pair?.1)?;
    }
    Ok(out)
}

pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;

    // Event-kind enum values (constants, not coverage-tracked cfuncs).
    for (name, val) in KINDS {
        b.value(name, *val)?;
    }
    for e in GuiEvent::ALL {
        b.value(e.name(), e.kind())?;
    }

    let mgr: Mgr = Rc::new(RefCell::new(EventManager { host: Some(host.clone()), ..EventManager::default() }));
    // Share the manager so other bindings (Object.Kill -> ObjectDeath) and the engine tick can fire
    // condition events into it, via `fire_object_death` etc.
    lua.set_app_data(mgr.clone());

    // Create(kind, params, callback, [args]) -> handle
    //
    // Two deliberate non-`Guid` types here (see the nil-handle contract in `super`):
    // - `kind` is a **constant** (`Event.ScriptEvent`, …), not an engine handle. A nil there (a
    //   misspelled `Event.Xxx`) registers nothing and returns nil, as the exe does (see [`kind_arg`]).
    // - the returned event handle is minted by this module's own `EventManager`, not by the engine's
    //   GUID allocator. The corpus only ever stores it and hands it back to `Event.Delete`
    //   (`e = Event.Delete(e)`); no call site type-checks it, so there is no evidence it is a
    //   lightuserdata in retail and no reason to make it one here.
    let m = mgr.clone();
    let hh = host.clone();
    b.real(
        "Create",
        lua.create_function(move |lua, (kind, params, callback, cbargs): (Value, Table, Value, Value)| {
            create(lua, (&m, &hh), kind, params, (callback, cbargs), false)
        })?,
    )?;

    // CreatePersistent(kind, params, callback, [args]) -> handle (re-arms / survives one fire)
    let m = mgr.clone();
    let hh = host.clone();
    b.real(
        "CreatePersistent",
        lua.create_function(move |lua, (kind, params, callback, cbargs): (Value, Table, Value, Value)| {
            create(lua, (&m, &hh), kind, params, (callback, cbargs), true)
        })?,
    )?;

    // Delete(handle) -> nil  (scripts do `e = Event.Delete(e)`; nil-safe)
    let m = mgr.clone();
    b.real(
        "Delete",
        lua.create_function(move |_, h: Option<i64>| {
            if let Some(h) = h {
                remove_registration(&m, h);
            }
            Ok(Value::Nil)
        })?,
    )?;

    // Post(name, [data]) -> fire matching ScriptEvent handlers
    let m = mgr.clone();
    b.real(
        "Post",
        lua.create_function(move |_, (name, data): (String, Option<Value>)| {
            post(&m, &name, data.unwrap_or(Value::Nil))
        })?,
    )?;

    // Engine-driven timer pump (not a game cfunc — the render/sim loop calls this each tick). A VM the
    // engine's frame clock does not drive counts its `Sys` ticks here, first, so a timer callback that
    // reads `Sys.MainTime` sees the tick it fired on. Then the category-7 walk (Boundary and ObjectHibernation).
    let m = mgr.clone();
    let clock = super::script_clock(lua);
    let h = host.clone();
    b.extra(
        "__pump",
        lua.create_function(move |lua, dt: f32| {
            clock.advance(dt);
            pump(&m, dt)?;
            poll_cat7(lua, &m, &h)
        })?,
    )?;

    b.install_global(GLOBAL)
}

/// Fire every `ObjectDeath` handler registered for `guid` (one-shot handlers are removed). The engine
/// calls this when an object dies — today from the `Object.Kill` binding; later from the damage
/// solver / destruction FSM. No-op if the event system isn't installed. This is the condition-feed
/// pattern the other condition kinds (Proximity/Boundary/InSeat) will follow.
/// Fire every `GameStateChange` handler waiting on `(state, phase)` — the engine's state machine
/// calls this when a requested game state reaches that phase (e.g. `("WaitForStreaming", "exit")`),
/// advancing the `MrxState` load chain (`_StateComplete` → next state → … → GlobalEnter/GlobalExit).
pub fn fire_game_state_change(lua: &Lua, state: &str, phase: &str) -> LuaResult<()> {
    let mgr: Mgr = match lua.app_data_ref::<Mgr>() {
        Some(m) => (*m).clone(),
        None => return Ok(()),
    };
    // The message the test `0x5F4660` reads: word 0 is 0 (the registration is answered only for that), then the two name
    // hashes. The hash is without case: the shipped scripts wait on `{"Loading", "Exit"}`, `{"Pause", "exit"}` and
    // `{"unloading", "enter"}` alike.
    let message = [0, mercs2_formats::hash::pandemic_hash_m2(state), mercs2_formats::hash::pandemic_hash_m2(phase)];
    let fired: Vec<(i64, Function, Vec<Value>, bool)> = {
        let m = mgr.borrow();
        m.regs
            .iter()
            .filter(|(_, r)| {
                r.kind == KIND_GAME_STATE_CHANGE && r.state_match.is_some_and(|(s, p)| game_state_matches(s, p, message))
            })
            .map(|(h, r)| (*h, r.callback.clone(), r.cbargs.clone(), r.persistent))
            .collect()
    };
    for (h, callback, cbargs, persistent) in fired {
        call_handler(&callback, Variadic::from_iter(cbargs), "Event.GameStateChange");
        if !persistent {
            mgr.borrow_mut().regs.remove(&h);
        }
    }
    Ok(())
}

fn gui_arg_value(lua: &Lua, arg: &GuiArg) -> LuaResult<Value> {
    Ok(match arg {
        GuiArg::Num(n) => Value::Number(*n),
        GuiArg::Bool(b) => Value::Boolean(*b),
        GuiArg::Handle(h) => Value::LightUserData(mercs2_luac::rt::LightUserData(*h as usize as *mut std::ffi::c_void)),
        GuiArg::Nil => Value::Nil,
        GuiArg::Str(s) => Value::String(lua.create_string(s)?),
        GuiArg::Table(fields) => {
            let t = lua.create_table()?;
            for (key, value) in fields {
                if let Some(v) = value {
                    t.set(*key, Value::Number(*v))?;
                }
            }
            Value::Table(t)
        }
        GuiArg::Record(fields) => {
            let t = lua.create_table()?;
            for (key, field) in fields {
                let v = match field {
                    // The exe's int setter pushes the value as a light userdata, 0 included (a `Guid`
                    // of 0 would become nil).
                    GuiField::Handle(h) => Value::LightUserData(mercs2_luac::rt::LightUserData(*h as usize as *mut std::ffi::c_void)),
                    GuiField::Num(n) => Value::Number(*n),
                    GuiField::Str(s) => Value::String(lua.create_string(s)?),
                    GuiField::Bool(b) => Value::Boolean(*b),
                };
                t.set(*key, v)?;
            }
            Value::Table(t)
        }
    })
}

/// The registrations of `event` for `owner` (`None` = every owner), as `(handle, callback, cbargs,
/// persistent)`.
fn gui_handlers(mgr: &Mgr, event: GuiEvent, owner: Option<u64>) -> Vec<(i64, Function, Vec<Value>, bool)> {
    let m = mgr.borrow();
    m.regs
        .iter()
        .filter(|(_, r)| r.kind == event.kind() && owner.is_none_or(|o| r.subject == Some(o)))
        .map(|(h, r)| (*h, r.callback.clone(), r.cbargs.clone(), r.persistent))
        .collect()
}

fn call_gui_handler(
    lua: &Lua,
    mgr: &Mgr,
    (h, callback, mut cbargs, persistent): (i64, Function, Vec<Value>, bool),
    args: &[GuiArg],
) -> LuaResult<()> {
    for a in args {
        cbargs.push(gui_arg_value(lua, a)?);
    }
    call_handler(&callback, Variadic::from_iter(cbargs), "Event.Gui");
    if !persistent {
        mgr.borrow_mut().regs.remove(&h);
    }
    Ok(())
}

/// Fire every handler registered for GUI `event` whose owner is `owner` (`None` = every handler). The
/// handler is called with its registration's callback args followed by `args`; a one-shot handler is
/// removed. Returns how many handlers ran. No-op (0) if the event system isn't installed.
pub fn fire_gui_event(lua: &Lua, event: GuiEvent, owner: Option<u64>, args: &[GuiArg]) -> LuaResult<usize> {
    let mgr: Mgr = match lua.app_data_ref::<Mgr>() {
        Some(m) => (*m).clone(),
        None => return Ok(0),
    };
    let fired = gui_handlers(&mgr, event, owner);
    let n = fired.len();
    for h in fired {
        call_gui_handler(lua, &mgr, h, args)?;
    }
    Ok(n)
}

/// The owners (`params[1]` guids) with a handler registered for GUI `event`: the characters its
/// checkers watch.
pub fn gui_owners(lua: &Lua, event: GuiEvent) -> Vec<u64> {
    let Some(m) = lua.app_data_ref::<Mgr>() else { return Vec::new() };
    let m = m.borrow();
    let mut owners: Vec<u64> = m.regs.values().filter(|r| r.kind == event.kind()).filter_map(|r| r.subject).collect();
    owners.sort_unstable();
    owners.dedup();
    owners
}

/// Run the checker of GUI `event` for every handler registered for `owner`, as the exe's script-event
/// update does: each registration keeps its own record, `observe` is given that record and returns
/// what the checker saw, and the handler is posted to only when that differs from the record
/// (`FUN_005EE1E0` for ammo, `FUN_005EEAE0` for health). Returns how many handlers were posted to.
pub fn check_gui_event(
    lua: &Lua,
    event: GuiEvent,
    owner: u64,
    observe: &mut dyn FnMut(&[u32]) -> GuiObservation,
) -> LuaResult<usize> {
    let mgr: Mgr = match lua.app_data_ref::<Mgr>() {
        Some(m) => (*m).clone(),
        None => return Ok(0),
    };
    let Some(initial) = event.initial_state() else {
        return Err(mercs2_luac::rt::Error::RuntimeError(format!(
            "{}: no checker is modelled for this GUI event",
            event.name()
        )));
    };
    let mut posted = 0;
    for h in gui_handlers(&mgr, event, Some(owner)) {
        let record = mgr.borrow().regs.get(&h.0).and_then(|r| r.gui_state.clone()).unwrap_or_else(|| initial.clone());
        let seen = observe(&record);
        if same_state(event, &record, &seen.observed) {
            continue;
        }
        let args = checker_args(event, &seen.stored)?;
        if let Some(r) = mgr.borrow_mut().regs.get_mut(&h.0) {
            r.gui_state = Some(seen.stored);
        }
        call_gui_handler(lua, &mgr, h, &args)?;
        posted += 1;
    }
    Ok(posted)
}

/// What a checker whose update mutates its own record decided this tick (`GuiReticleUpdate`,
/// `FUN_005EF140`, and `GuiWeaponEquippedUpdate`, `0x5F00C0`: each returns whether to post, and writes
/// the record whether or not it posts).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuiTick {
    /// The record changed or not, nothing is posted.
    Idle,
    /// Post the record's arguments to the handler.
    Post,
}

/// Run the update of GUI `event` for every handler registered for `owner`: `update` is given that
/// handler's record to change in place and says whether to post, `payload` builds the handler's
/// arguments from the record when it does (the exe's push, vtable slot 3). The record is kept after
/// every tick, posted or not, and is the one the registration's parse made at `Event.Create`: a
/// registration with none is a defect of this port, a hard error.
pub fn check_gui_update(
    lua: &Lua,
    event: GuiEvent,
    owner: u64,
    update: &mut dyn FnMut(&mut Vec<u32>) -> Result<GuiTick, String>,
    payload: &mut dyn FnMut(&[u32]) -> Result<Vec<GuiArg>, String>,
) -> LuaResult<usize> {
    let mgr: Mgr = match lua.app_data_ref::<Mgr>() {
        Some(m) => (*m).clone(),
        None => return Ok(0),
    };
    if !event.has_parse() {
        return Err(mercs2_luac::rt::Error::RuntimeError(format!(
            "{}: no update is modelled for this GUI event",
            event.name()
        )));
    }
    let mut posted = 0;
    for h in gui_handlers(&mgr, event, Some(owner)) {
        let Some(mut record) = mgr.borrow().regs.get(&h.0).and_then(|r| r.gui_state.clone()) else {
            return Err(mercs2_luac::rt::Error::RuntimeError(format!(
                "{}: registration {} has no record: its parse did not run at Event.Create",
                event.name(),
                h.0
            )));
        };
        let tick = update(&mut record).map_err(mercs2_luac::rt::Error::RuntimeError)?;
        if let Some(r) = mgr.borrow_mut().regs.get_mut(&h.0) {
            r.gui_state = Some(record.clone());
        }
        if tick == GuiTick::Post {
            let args = payload(&record).map_err(mercs2_luac::rt::Error::RuntimeError)?;
            call_gui_handler(lua, &mgr, h, &args)?;
            posted += 1;
        }
    }
    Ok(posted)
}

/// The fire of the ObjectDeath registration (`0x005F19B0`): the callback's arguments are its own, then the record's
/// three words `{guid, word4, word8}`, each pushed as an object handle, or as nil when it is 0.
pub fn fire_object_death(lua: &Lua, guid: u64, word4: u32, word8: u32) -> LuaResult<()> {
    let mgr: Mgr = match lua.app_data_ref::<Mgr>() {
        Some(m) => (*m).clone(),
        None => return Ok(()),
    };
    let host = mgr.borrow().host.clone();
    let Some(host) = host else {
        return Err(mercs2_luac::rt::Error::RuntimeError("Event.ObjectDeath: no engine host is installed".into()));
    };
    let candidates = [guid, u64::from(word4), u64::from(word8)];
    let fired: Vec<(i64, Function, Vec<Value>, bool)> = {
        let mut m = mgr.borrow_mut();
        let mut fired = Vec::new();
        for (h, r) in m.regs.iter_mut() {
            if r.kind == KIND_OBJECT_DEATH && death_filters_pass(&host, r, candidates) {
                fired.push((*h, r.callback.clone(), r.cbargs.clone(), r.persistent));
            }
        }
        fired
    };
    for (h, callback, mut cbargs, persistent) in fired {
        for word in candidates {
            cbargs.push(Guid::from(word).into_lua(lua)?);
        }
        call_handler(&callback, Variadic::from_iter(cbargs), "Event.ObjectDeath");
        if !persistent {
            remove_registration(&mgr, h);
        }
    }
    Ok(())
}


/// One 0x18-byte record of the transition queue `0x122ECE8` as the `HumanStateTransition` test reads it.
#[derive(Debug, Clone, Copy)]
pub struct TransitionRecord {
    pub guid: u32,
    pub stance: u32,
    pub action: u32,
    pub old_stance: u32,
    pub old_action: u32,
    pub word_14: u32,
}

/// Fire every `HumanStateTransition` handler the record passes: the five words of the test `0x5F4CE0` (a 0 word of the
/// registration is a wildcard), then the person's filter (`0x5F8390`). The fire `0x5F4D40` hands the callback the guid of
/// the record after its own arguments (nil when 0).
pub fn fire_human_state_transition(lua: &Lua, rec: TransitionRecord) -> LuaResult<()> {
    let mgr: Mgr = match lua.app_data_ref::<Mgr>() {
        Some(m) => (*m).clone(),
        None => return Ok(()),
    };
    let host = mgr.borrow().host.clone();
    let Some(host) = host else {
        return Err(mercs2_luac::rt::Error::RuntimeError("Event.HumanStateTransition: no engine host is installed".into()));
    };
    let fired: Vec<(i64, Function, Vec<Value>, bool)> = {
        let mut m = mgr.borrow_mut();
        let mut fired = Vec::new();
        for (h, r) in m.regs.iter_mut() {
            let Some(t) = r.transition else { continue };
            if r.kind != KIND_HUMAN_STATE_TRANSITION {
                continue;
            }
            let word = |want: u32, have: u32| want == 0 || want == have;
            if word(t.from.0, rec.old_stance)
                && word(t.from.1, rec.old_action)
                && word(t.to.0, rec.stance)
                && word(t.to.1, rec.action)
                && word(t.event, rec.word_14)
                && death_filters_pass(&host, r, [u64::from(rec.guid), 0, 0])
            {
                fired.push((*h, r.callback.clone(), r.cbargs.clone(), r.persistent));
            }
        }
        fired
    };
    for (h, callback, mut cbargs, persistent) in fired {
        cbargs.push(Guid::from(u64::from(rec.guid)).into_lua(lua)?);
        call_handler(&callback, Variadic::from_iter(cbargs), "Event.HumanStateTransition");
        if !persistent {
            remove_registration(&mgr, h);
        }
    }
    Ok(())
}

/// Fire every `HumanActionComplete` handler a message of the AI ring `{guid, event, arg}` passes: the test `0x5F5870`
/// wants the event word to be `Complete` ([`EVENT_COMPLETE`]), then the person's filter (`0x5F8390`) on the guid. The fire
/// slot `0x9AB820` is a bare return: the callback gets its own arguments only.
pub fn fire_human_action_complete(lua: &Lua, guid: u32, event: u32) -> LuaResult<()> {
    if event != EVENT_COMPLETE {
        return Ok(());
    }
    let mgr: Mgr = match lua.app_data_ref::<Mgr>() {
        Some(m) => (*m).clone(),
        None => return Ok(()),
    };
    let host = mgr.borrow().host.clone();
    let Some(host) = host else {
        return Err(mercs2_luac::rt::Error::RuntimeError("Event.HumanActionComplete: no engine host is installed".into()));
    };
    let fired: Vec<(i64, Function, Vec<Value>, bool)> = {
        let mut m = mgr.borrow_mut();
        let mut fired = Vec::new();
        for (h, r) in m.regs.iter_mut() {
            if r.kind == KIND_HUMAN_ACTION_COMPLETE && death_filters_pass(&host, r, [u64::from(guid), 0, 0]) {
                fired.push((*h, r.callback.clone(), r.cbargs.clone(), r.persistent));
            }
        }
        fired
    };
    for (h, callback, cbargs, persistent) in fired {
        call_handler(&callback, Variadic::from_iter(cbargs), "Event.HumanActionComplete");
        if !persistent {
            remove_registration(&mgr, h);
        }
    }
    Ok(())
}

/// Fire every `ObjectInSeat` handler the test `0x5F1CC0` passes for `(occupant, vehicle, seat, action)` — the engine
/// calls this when a character takes or leaves a seat.
///
/// `action` is `"e"` (entered) or `"x"` (exited), the port's two seat messages (codes 3 and 7); `seat` is the real seat
/// code (`"d"`, `"p"`, `"g"`, `"c"`). The exe tests the action and the seat ([`in_seat_action_passes`]), then the
/// vehicle's filter and the occupant's (`0x5F1D8D`, `0x5F1D9C`).
///
/// The handler is called with its own arguments, then what the fire `0x5F1E10` pushes: occupant, vehicle, the seat type
/// ([`seat_type_name`]), the seat's guid and `"enter"` or `"exit"`
/// (`mrxtaskobjectivedeliver.lua:531`, `_OnPlayerInVehicle(self, uPlayerChar, uVehicle, sSeatType, uSeat, sAction)`).
/// The port's seat message carries no seat guid: it is nil here, the value the exe pushes for a seat of 0.
pub fn fire_object_in_seat(
    lua: &Lua,
    occupant: u64,
    vehicle: u64,
    seat: &str,
    action: &str,
) -> LuaResult<()> {
    let mgr: Mgr = match lua.app_data_ref::<Mgr>() {
        Some(m) => (*m).clone(),
        None => return Ok(()),
    };
    let (code, action_name) = match action {
        "e" => (SEAT_ENTER, "enter"),
        "x" => (SEAT_EXIT, "exit"),
        other => return Err(mercs2_luac::rt::Error::RuntimeError(format!("Event.ObjectInSeat: \"{other}\" is no seat message"))),
    };
    let seat = seat_letter_mask(seat.as_bytes());
    let fired: Vec<(i64, Function, Vec<Value>, bool)> = {
        let mut m = mgr.borrow_mut();
        let Some(host) = m.host.clone() else {
            return Err(mercs2_luac::rt::Error::RuntimeError("Event.ObjectInSeat: no engine host is installed".into()));
        };
        let mut fired = Vec::new();
        for (h, r) in m.regs.iter_mut() {
            let Some(f) = r.in_seat else { continue };
            let passes = in_seat_action_passes(f.action, code, false, |entered| entered == (code == SEAT_ENTER) && f.seat & seat != 0)
                && death_slot_passes(&host, r, 1, vehicle)
                && death_slot_passes(&host, r, 0, occupant);
            if passes {
                fired.push((*h, r.callback.clone(), r.cbargs.clone(), r.persistent));
            }
        }
        fired
    };
    static SAID: std::sync::Once = std::sync::Once::new();
    if !fired.is_empty() {
        SAID.call_once(|| {
            eprintln!("[unported] 0x005F1E10 Event.ObjectInSeat: the seat message carries no seat guid (pushed as nil); 0x00538E00 (an enter deferred to message 17) is not asked");
        });
    }
    for (h, callback, mut cbargs, persistent) in fired {
        // Through `Guid`, not a hand-built `LightUserData`: that is the one place the handle→Lua
        // representation is defined (non-zero → lightuserdata, 0 → nil), and the scripts receiving
        // these values type-check them with `type(u) == "userdata"`.
        cbargs.push(Guid::from(occupant).into_lua(lua)?);
        cbargs.push(Guid::from(vehicle).into_lua(lua)?);
        cbargs.push(Value::String(lua.create_string(seat_type_name(seat))?));
        cbargs.push(Value::Nil);
        cbargs.push(Value::String(lua.create_string(action_name)?));
        call_handler(&callback, Variadic::from_iter(cbargs), "Event.ObjectInSeat");
        if !persistent {
            remove_registration(&mgr, h);
        }
    }
    Ok(())
}

/// Fire every `ContextAction` handler registered for `(player, object)`: the callback's own arguments, then the player
/// and the object, the two message words the fire `0x5F4800` pushes in that order, each nil when 0
/// (`mrxtaskobjectiveaction.lua:33`, `_TargetActioned(self, uActioner, uActionee)`). The exe's feeder of kind 6 is not
/// read; one fire per Use press.
pub fn fire_context_action(lua: &Lua, player: u64, object: u64) -> LuaResult<usize> {
    let mgr: Mgr = match lua.app_data_ref::<Mgr>() {
        Some(m) => (*m).clone(),
        None => return Ok(0),
    };
    let fired: Vec<(i64, Function, Vec<Value>, bool)> = {
        let mut m = mgr.borrow_mut();
        let Some(host) = m.host.clone() else { return Ok(0) };
        m.regs
            .iter_mut()
            .filter(|(_, r)| {
                r.kind == KIND_CONTEXT_ACTION && r.subject.is_none_or(|s| s == player || ROSTER_SENTINELS.contains(&s))
            })
            .filter_map(|(h, r)| {
                death_slot_passes(&host, r, 1, object).then(|| (*h, r.callback.clone(), r.cbargs.clone(), r.persistent))
            })
            .collect()
    };
    let n = fired.len();
    if n == 0 {
        let m = mgr.borrow();
        let held: Vec<(Option<u64>, Option<u64>)> = m
            .regs
            .values()
            .filter(|r| r.kind == KIND_CONTEXT_ACTION)
            .map(|r| (r.subject, r.death_filters[1].map(|f| f.handle)))
            .collect();
        println!("[context] no ContextAction handler for player 0x{player:08X} object 0x{object:08X}; registered (player, object filter): {held:X?}");
    }
    for (h, callback, mut cbargs, persistent) in fired {
        cbargs.push(Guid::from(player).into_lua(lua)?);
        cbargs.push(Guid::from(object).into_lua(lua)?);
        call_handler(&callback, Variadic::from_iter(cbargs), "Event.ContextAction");
        if !persistent {
            remove_registration(&mgr, h);
        }
    }
    Ok(n)
}

/// Fire every `ObjectWinched` handler for the winch's post `0x4463E0` `{owner, cargo, kind}` (1 attach, 2 detach). The
/// handler is called with its own arguments, then the cargo, the owner and "attach" or "detach": what
/// `MrxTaskObjectiveDeliver._OnObjectWinched(self, uObject, uWincher, sState)` (`mrxtaskobjectivedeliver.lua:516`) takes
/// and compares with `"attach"` (`:519`). INFERRED from the scripts: the exe's push of these is not read. Returns how
/// many fired.
pub fn fire_object_winched(lua: &Lua, owner: u64, cargo: u64, kind: u32) -> LuaResult<usize> {
    let mgr: Mgr = match lua.app_data_ref::<Mgr>() {
        Some(m) => (*m).clone(),
        None => return Ok(0),
    };
    let fired: Vec<(i64, Function, Vec<Value>, bool)> = mgr
        .borrow()
        .regs
        .iter()
        .filter(|(_, r)| {
            r.kind == KIND_OBJECT_WINCHED
                && r.winched.is_some_and(|(o, mask)| {
                    // Message word 0 is the owner, word 1 the cargo; the cargo filter is the one at `+0x24`.
                    winch_matches(mask, kind, |slot, word| {
                        let w = [owner, cargo][word];
                        match slot {
                            FilterSlot::At24 => r.subject.is_none_or(|s| s == w),
                            FilterSlot::At20 => o.is_none_or(|o| o == w),
                        }
                    })
                })
        })
        .map(|(h, r)| (*h, r.callback.clone(), r.cbargs.clone(), r.persistent))
        .collect();
    let n = fired.len();
    for (h, callback, mut cbargs, persistent) in fired {
        cbargs.push(Guid::from(cargo).into_lua(lua)?);
        cbargs.push(Guid::from(owner).into_lua(lua)?);
        cbargs.push((if kind == 1 { "attach" } else { "detach" }).into_lua(lua)?);
        call_handler(&callback, Variadic::from_iter(cbargs), "Event.ObjectWinched");
        if !persistent {
            mgr.borrow_mut().regs.remove(&h);
        }
    }
    Ok(n)
}

/// Call the handlers of `kind` whose registration `pass` accepts, each with its own arguments; a one-shot handler is
/// removed. Returns how many fired. The manager borrow is dropped before any callback runs.
fn fire_kind(
    lua: &Lua,
    kind: i64,
    label: &'static str,
    pass: impl Fn(&mut EventReg, &SharedHost) -> bool,
) -> LuaResult<usize> {
    let mgr: Mgr = match lua.app_data_ref::<Mgr>() {
        Some(m) => (*m).clone(),
        None => return Ok(0),
    };
    let fired: Vec<(i64, Function, Vec<Value>, bool)> = {
        let mut m = mgr.borrow_mut();
        let Some(host) = m.host.clone() else { return Ok(0) };
        m.regs
            .iter_mut()
            .filter(|(_, r)| r.kind == kind)
            .filter_map(|(h, r)| pass(r, &host).then(|| (*h, r.callback.clone(), r.cbargs.clone(), r.persistent)))
            .collect()
    };
    let n = fired.len();
    for (h, callback, cbargs, persistent) in fired {
        call_handler(&callback, Variadic::from_iter(cbargs), label);
        if !persistent {
            mgr.borrow_mut().regs.remove(&h);
        }
    }
    Ok(n)
}

/// Fire every `AnimationEvent` handler whose test `0x5F4AF0` accepts the message `[subject, _, event]` (the animation
/// system's post: the character's guid and the event name's hash). The handler gets its own arguments only.
pub fn fire_animation_event(lua: &Lua, subject: u32, event: u32) -> LuaResult<usize> {
    fire_kind(lua, KIND_ANIMATION_EVENT, "Event.AnimationEvent", |r, _| {
        matches!(r.rec, Some(Rec::Animation { subject: s, event: e }) if animation_event_matches(s, e, [subject, 0, event]))
    })
}

/// Fire every `ObjectTowed` handler whose test `0x5F2170` accepts the message `[word0, word1, kind]` (1 attach, 2
/// detach): the registration's first argument is tested on `word1`, its second on `word0`. A registration's guid of 0 is
/// any. The handler gets its own arguments only.
pub fn fire_object_towed(lua: &Lua, word0: u64, word1: u64, kind: u32) -> LuaResult<usize> {
    fire_kind(lua, KIND_OBJECT_TOWED, "Event.ObjectTowed", |r, _| {
        matches!(r.rec, Some(Rec::Towed { first, second, mask })
            if tow_matches(mask, kind, |slot, word| {
                let w = [word0, word1][word];
                match slot {
                    FilterSlot::At20 => first.is_none_or(|f| f == w),
                    FilterSlot::At24 => second.is_none_or(|s| s == w),
                }
            }))
    })
}

/// Fire every `Event.Player` handler whose test `0x5F4730` accepts the message `[subject, first, second]` (a player's
/// guid and two name hashes). The handler gets its own arguments only.
pub fn fire_player_event(lua: &Lua, subject: u32, first: u32, second: u32) -> LuaResult<usize> {
    fire_kind(lua, KIND_PLAYER, "Event.Player", |r, _| {
        matches!(r.rec, Some(Rec::Player { subject: s, first: a, second: b })
            if player_event_matches(s, a, b, [subject, first, second]))
    })
}

/// The per-tick walk's test of every `HumanAnimationNearlyCompleted` registration (`0x5F4E20`): the exe finds the
/// character's entity (`0x6496B0` on the guid at `+0x20`) and asks the animation controller at entity `+0xA0`, virtual
/// `+0x2C`, whether the fraction at `+0x24` is reached. The host has no such query, so no registration is answered; each
/// is named once. Returns 0.
pub fn poll_human_animation_nearly_completed(lua: &Lua) -> LuaResult<usize> {
    fire_kind(lua, KIND_HUMAN_ANIMATION_NEARLY_COMPLETED, "Event.HumanAnimationNearlyCompleted", |r, _| {
        let Some(Rec::NearlyCompleted { guid, fraction }) = r.rec else { return false };
        if !std::mem::replace(&mut r.death_logged, true) {
            eprintln!("[unported] 0x005F4E20 Event.HumanAnimationNearlyCompleted on {guid:#x} fraction {fraction}: the animation controller's virtual +0x2C (entity +0xA0) has no host query: not answered");
        }
        false
    })
}

/// Fire every `ObjectHealthLessThan` handler whose test `0x5F14A0` accepts the message `[guid]`: the exe's health read
/// (`0x5F12D0`, node 0) through the host's `object_has_health_record` and `object_health`. The handler gets its own
/// arguments only.
pub fn fire_object_health_less_than(lua: &Lua, guid: u32) -> LuaResult<usize> {
    fire_kind(lua, KIND_OBJECT_HEALTH_LESS_THAN, "Event.ObjectHealthLessThan", |r, host| {
        let Some(Rec::HealthLessThan { guid: g, threshold }) = r.rec else { return false };
        let h = host.borrow();
        let health = h.object_has_health_record(u64::from(g)).then(|| h.object_health(u64::from(g))).flatten();
        health_less_than_matches(g, threshold, guid, health)
    })
}

/// Number of event handlers still registered. The engine doesn't need this; tooling does — a script
/// that re-registers on every stream-in without `Event.Delete`ing on stream-out shows up here as a
/// count that climbs each cycle (the duplicate-handler leak).
pub fn live_handle_count(lua: &Lua) -> usize {
    match lua.app_data_ref::<Mgr>() {
        Some(m) => m.borrow().regs.len(),
        None => 0,
    }
}

#[cfg(test)]
mod health_op_tests {
    use super::*;

    /// The op strings `0x5EDD90` reads: `=` from byte 0 or byte 1, `<`/`>` from byte 0 only.
    #[test]
    fn the_op_string_gives_the_flags_the_exe_reads() {
        for (op, flags) in [("", 0), ("=", 1), ("==", 1), ("!=", 1), ("=>", 1), ("=<", 1), ("<", 2), ("<>", 2), ("<=", 3), (">", 4), (">=", 5), ("x<", 0)] {
            assert_eq!(health_op_flags(op), flags, "op {op:?}");
        }
    }

    /// The fire pushes the op the flags say (`0x5F17D0`), which is not the comparator's name for flags 0 (`""`).
    #[test]
    fn the_fire_pushes_the_op_the_flags_say() {
        for (flags, text) in [(0, ""), (1, "="), (2, "<"), (3, "<="), (4, ">"), (5, ">="), (6, "<"), (7, "<=")] {
            assert_eq!(health_op_text(flags), text, "flags {flags}");
        }
    }

    /// Each comparator is the exe's (`0x5EDD70`..`0x5EDCF0`); `=` is false for NaN (`ucomiss`).
    #[test]
    fn each_comparator_is_the_flags_comparator() {
        let c = |flags| HealthCondition { subject: 1, threshold: 50.0, flags, node: 0 };
        assert!(c(1).holds(50.0) && !c(1).holds(49.0) && !c(1).holds(f32::NAN));
        assert!(c(3).holds(50.0) && c(3).holds(49.0) && !c(3).holds(51.0));
        assert!(c(4).holds(51.0) && !c(4).holds(50.0));
        assert!(c(5).holds(50.0) && !c(5).holds(49.0));
        assert!(c(2).holds(49.0) && !c(2).holds(50.0));
        assert!(c(0).holds(49.0) && !c(0).holds(50.0), "flags 0 compare with <");
    }
}

#[cfg(test)]
mod state_pair_tests {
    use super::*;

    /// The pair parse `0x5F4B50` as the scripts write it ("*", "Swim.*", "KnockedDown.Idle").
    #[test]
    fn the_pair_parse_reads_stance_dot_action_with_star_for_any() {
        let h = mercs2_formats::hash::pandemic_hash_m2;
        assert_eq!(parse_state_pair("*"), (0, 0));
        assert_eq!(parse_state_pair("Swim.*"), (h("Swim"), 0));
        // A string that begins with `*` leaves both words 0 (`0x28CD006`: the first byte is tested before the dot is looked for).
        assert_eq!(parse_state_pair("*.Idle"), (0, 0));
        assert_eq!(parse_state_pair("KnockedDown.Idle"), (h("KnockedDown"), h("Idle")));
        assert_eq!(parse_state_pair("Upright"), (h("Upright"), 0));
        assert_eq!(parse_state_pair("Upright."), (h("Upright"), 0));
    }
}

#[cfg(test)]
mod hibernation_parse_tests {
    use super::*;

    fn parse(lua: &Lua, src: &str) -> Option<HibernationCondition> {
        lua.globals().set("__g", Guid(0x4000_0010)).unwrap();
        let t: Table = lua.load(&format!("return {src}")).eval().unwrap();
        parse_hibernation(&t).unwrap()
    }

    /// The phase's first letter, case-folded, picks the state — so `"asleep"` waits for AWAKE, as
    /// retail's `tolower(phase[0]) == 'a'` (`0x5F240B`) does — and a missing phase means awake.
    #[test]
    fn the_phase_is_its_first_letter() {
        let lua = Lua::new().unwrap();
        for (p, state) in [("\"awake\"", 2), ("\"a\"", 2), ("\"Awake\"", 2), ("\"asleep\"", 2), ("\"hibernated\"", 0), ("\"s\"", 0)] {
            let c = parse(&lua, &format!("{{__g, {p}}}")).unwrap();
            assert_eq!((c.subject, c.state), (HibernationSubject::Guid(0x4000_0010), state), "{p}");
        }
        assert_eq!(parse(&lua, "{__g}").unwrap().state, 2, "no phase: awake");
    }

    /// The detail is the argument after the phase, truncated toward zero, and only the awake form
    /// keeps it (`0x5F241A` forces -1 otherwise).
    #[test]
    fn the_detail_follows_the_phase_and_only_for_awake() {
        let lua = Lua::new().unwrap();
        assert_eq!(parse(&lua, "{__g, \"awake\", 2.9}").unwrap().detail, Some(2));
        assert_eq!(parse(&lua, "{__g, \"awake\"}").unwrap().detail, None);
        assert_eq!(parse(&lua, "{__g, \"hibernated\", 2}").unwrap().detail, None);
    }

    /// A string first is a layer name; the guid read after it does not consume a non-guid argument,
    /// so the phase is the second argument. Neither guid nor layer: no condition.
    #[test]
    fn the_layer_form_and_the_empty_form() {
        let lua = Lua::new().unwrap();
        let c = parse(&lua, "{\"Vz_State_X\", \"hibernated\"}").unwrap();
        assert_eq!((c.subject, c.state), (HibernationSubject::Layer("Vz_State_X".into()), 0));
        let c = parse(&lua, "{\"Vz_State_X\", __g}").unwrap();
        assert_eq!(c.subject, HibernationSubject::Guid(0x4000_0010), "a guid wins over the layer");
        assert_eq!(parse(&lua, "{nil, \"awake\"}"), None);
    }
}

/// The exe's vectors for this file's private items (`tests/fn_vectors/<va>.vec`, written by `mercs2_probe fn-vectors`
/// from `tests/fn_vectors/<va>.yaml`). Each test runs every returned row through the port's own item.
#[cfg(test)]
mod fn_vectors {
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for that image; every row must have returned.
    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row of {function} must return");
        v
    }

    /// One row of a comparator: input 0 is `a` (the health), input 1 is `b` (the threshold), and the exe returns the bool
    /// in `eax`. The port's `holds` runs once for each op flag the dispatcher `0x005EDD90` routes to this comparator.
    fn check_comparator_row(function: &str, case: &Case, flags: &[u8]) {
        let (a, b) = (case.input_f32(0), case.input_f32(1));
        for &f in flags {
            let c = HealthCondition { subject: 1, threshold: b, flags: f, node: 0 };
            assert_eq!(
                u32::from(c.holds(a)),
                case.output_u32(0),
                "{function} row {} flags {f}: a {:#010x} b {:#010x}",
                case.index,
                case.input_u32(0),
                case.input_u32(1)
            );
        }
    }

    /// The comparator `function` against the port's `holds` on every row, for each flag in `flags`.
    fn compare_comparator(text: &str, function: &str, flags: &[u8]) {
        let v = load(text, function);
        assert_eq!(v.header("captures"), Some("eax"), "a comparator returns its bool in eax");
        for case in &v.cases {
            check_comparator_row(function, case, flags);
        }
    }

    /// `0x005EDCF0`: the `<` comparator; the dispatcher (`0x005EDD90`, table at `0x005EDDE8`) routes flags 0, 2, 6 and 7 here.
    #[test]
    fn fn_005edcf0_less_than_comparator_agrees() {
        compare_comparator(include_str!("../../tests/fn_vectors/005edcf0.vec"), "0x005edcf0", &[0, 2, 6, 7]);
    }

    /// `0x005EDD10`: the `<=` comparator (flag 3), returns `threshold >= health`.
    #[test]
    fn fn_005edd10_less_or_equal_comparator_agrees() {
        compare_comparator(include_str!("../../tests/fn_vectors/005edd10.vec"), "0x005edd10", &[3]);
    }

    /// `0x005EDD30`: the `>` comparator (flag 4), returns `health > threshold`.
    #[test]
    fn fn_005edd30_greater_than_comparator_agrees() {
        compare_comparator(include_str!("../../tests/fn_vectors/005edd30.vec"), "0x005edd30", &[4]);
    }

    /// `0x005EDD50`: the `>=` comparator (flag 5), returns `health >= threshold`.
    #[test]
    fn fn_005edd50_greater_or_equal_comparator_agrees() {
        compare_comparator(include_str!("../../tests/fn_vectors/005edd50.vec"), "0x005edd50", &[5]);
    }

    /// `0x005EDD70`: the `=` comparator (flag 1), `ucomiss` with NaN giving false.
    #[test]
    fn fn_005edd70_equal_comparator_agrees() {
        compare_comparator(include_str!("../../tests/fn_vectors/005edd70.vec"), "0x005edd70", &[1]);
    }

    /// `0x028CD000`: the pair parse body. Its two stack arguments are the stance word's and the action word's addresses, and
    /// the text is in EDI. Every row writes the same two words the port's `parse_state_pair` returns (the caller reads only
    /// those words: `eax` is overwritten after the call at `0x005F4C98` and `0x005F4CBA`).
    #[test]
    fn fn_028cd000_pair_parse_words_agree() {
        let v = load(include_str!("../../tests/fn_vectors/028cd000.vec"), "0x028cd000");
        assert_eq!(v.header("captures"), Some("out:stance,out:action"));
        for case in &v.cases {
            let bytes = &case.inputs[0];
            let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
            let text = std::str::from_utf8(&bytes[..end]).expect("the vectors' texts are ASCII");
            assert_eq!(
                parse_state_pair(text),
                (case.output_u32(0), case.output_u32(1)),
                "row {} text {text:?}",
                case.index
            );
        }
    }
}

/// The registrations' parses (`0x5F1FC0`, `0x5F20E0`, `0x5F4AB0`, `0x5F4DC0`, `0x5F4790`) against the exe's vectors: each
/// row's fake lua_State stack is rebuilt as the Lua arguments of `Event.Create`, `make` runs on them, and the answer (a
/// registration or none) and the words the parse left in the record are compared with what the exe returned and wrote.
#[cfg(test)]
mod fn_vectors_script_event {
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_luac::rt::LightUserData;

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// A guid [`NoHost`] has no object for.
    const NO_OBJECT: u64 = 0x4000_0666;

    /// The host the registrations run on; the health queries keep the trait's defaults (no health record, no nodes).
    struct NoHost {
        guids: Rc<RefCell<mercs2_core::GuidMap>>,
        /// The guid each object filter holds; a filter's handle is its index plus 1.
        filters: Vec<u64>,
    }

    impl EngineHost for NoHost {
        fn object_filter_create(&mut self) -> u64 {
            self.filters.push(0);
            self.filters.len() as u64
        }
        fn object_filter_add(&mut self, handle: u64, guid: u64, _exclude: bool) {
            self.filters[handle as usize - 1] = guid;
        }
        fn object_filter_live(&self, handle: u64) -> bool {
            handle >= 1 && handle <= self.filters.len() as u64 && self.filters[handle as usize - 1] != u64::MAX
        }
        fn object_filter_eval(&self, handle: u64, guid: u64) -> bool {
            self.filters[handle as usize - 1] == guid
        }
        fn object_filter_gc(&mut self, handle: u64) {
            self.filters[handle as usize - 1] = u64::MAX;
        }
        /// [`NO_OBJECT`] is the one guid that names nothing.
        fn object_is_valid(&self, guid: u64) -> bool {
            guid != 0 && guid != NO_OBJECT
        }
        fn pg_spawn_from_camera(&mut self, _: &crate::CameraSpawnArgs) -> Result<u64, String> {
            Err("this host models no camera".to_string())
        }
        fn pg_find_point_from_camera(&mut self, _: &crate::CameraPointArgs) -> Result<Option<[f32; 3]>, String> {
            Err("this host models no camera".to_string())
        }
        fn log(&mut self, _source: &str, _msg: &str) {}
        fn guids(&self) -> Rc<RefCell<mercs2_core::GuidMap>> {
            self.guids.clone()
        }
        fn object_activation_state(&self, _guid: u64) -> Option<u8> {
            None
        }
        fn object_has_ai_row(&self, _guid: u64) -> bool {
            false
        }
        fn object_ai_agent_live(&self, _guid: u64) -> bool {
            false
        }
        fn object_physics_owner_links(&self, _guid: u64) -> Option<usize> {
            None
        }
        fn object_hibernation_distance(&self, _guid: u64) -> f32 {
            -1.0
        }
        fn get_level_name(&self) -> String {
            "vz".into()
        }
        fn guid_by_name(&mut self, _name: &str) -> u64 {
            0
        }
        fn pg_spawn(&mut self, _spawn: &crate::SpawnArgs) -> Result<u64, String> {
            Ok(1)
        }
        fn object_set_name(&mut self, _guid: u64, _name: &str) {}
        fn object_set_position(&mut self, _guid: u64, _pos: [f32; 3]) {}
        fn object_set_yaw(&mut self, _guid: u64, _yaw: f32) {}
        fn teleport_hero(&mut self, _pos: [f32; 3]) {}
    }

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row of {function} must return");
        v
    }

    fn word(block: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(block[off..off + 4].try_into().expect("a word is 4 bytes"))
    }

    /// The C string at `+0x10` of a TString buffer the spec built.
    fn c_string(buffer: &[u8]) -> Vec<u8> {
        buffer[0x10..].iter().copied().take_while(|&b| b != 0).collect()
    }

    /// A fake lua_State stack slot (value word, tag word) as the Lua value the port is given; `None` for a tag the port
    /// cannot be handed (a full userdata, tag 7: the port mints none). A string's bytes come from `strings`.
    fn slot_value(lua: &Lua, stk: &[u8], i: usize, strings: Option<&[u8]>) -> Option<Value> {
        let (value, tag) = (word(stk, 8 * i), word(stk, 8 * i + 4));
        Some(match tag {
            0 => Value::Nil,
            1 => Value::Boolean(value != 0),
            2 => Value::LightUserData(LightUserData(value as usize as *mut std::ffi::c_void)),
            3 => Value::Number(f32::from_bits(value)),
            4 => Value::String(lua.create_string(strings.map_or_else(|| b"x".to_vec(), c_string)).ok()?),
            5 => Value::Table(lua.create_table().ok()?),
            6 => Value::Function(lua.create_function(|_, ()| Ok(())).ok()?),
            _ => return None,
        })
    }

    /// A light userdata guid.
    fn guid(g: usize) -> Value {
        Value::LightUserData(LightUserData(g as *mut std::ffi::c_void))
    }

    /// `make` on `kind` with the registration's arguments built by `items` in the one Lua state: the manager, and
    /// whether a handle came back. `None` when `items` does (a value the port cannot be handed).
    fn register(kind: i64, items: impl FnOnce(&Lua) -> Option<Vec<Value>>) -> Option<(Mgr, bool)> {
        let lua = Lua::new().expect("a Lua state");
        let host: SharedHost = Rc::new(RefCell::new(NoHost { guids: Rc::default(), filters: Vec::new() }));
        let mgr: Mgr = Rc::new(RefCell::new(EventManager { host: Some(host.clone()), ..EventManager::default() }));
        let params = lua.create_table().expect("a table");
        for (i, v) in items(&lua)?.into_iter().enumerate() {
            params.set(i + 1, v).expect("a table slot");
        }
        let callback = lua.create_function(|_, ()| Ok(())).expect("a function");
        let made = make(&mgr, &host, kind, params, callback, None, false).expect("make answers");
        Some((mgr, made.is_some()))
    }

    /// A registration's kind, its record and its winch mask.
    type RegView = (i64, Option<Rec>, Option<(Option<u64>, u32)>);

    /// What the registration `register` made holds.
    fn only_reg(mgr: &Mgr) -> RegView {
        let m = mgr.borrow();
        let r = m.regs.values().next().expect("one registration");
        (r.kind, r.rec.clone(), r.winched)
    }

    /// One row of a parse that reads `n` arguments from the fake stack in input 3 (`stk`) and, for a string, the buffer in
    /// input 4 (`word`), when it has one.
    fn row_items(lua: &Lua, case: &Case, n: usize, with_word: bool) -> Option<Vec<Value>> {
        let strings = with_word.then(|| case.inputs[4].as_slice());
        (0..n).map(|i| slot_value(lua, &case.inputs[3], i, strings)).collect()
    }

    /// The row's NaN rule (BRIEF_LANE.md, "Signalling NaNs"): when the row's float input is a signalling NaN the exe's
    /// emulator keeps its bits and the processor quiets it; set the top mantissa bit of a NaN on both sides.
    fn quiet_if_signalling(input: u32, bits: u32) -> u32 {
        let is_snan = |b: u32| (b & 0x7F80_0000) == 0x7F80_0000 && (b & 0x007F_FFFF) != 0 && (b & 0x0040_0000) == 0;
        if is_snan(input) && (bits & 0x7F80_0000) == 0x7F80_0000 && (bits & 0x007F_FFFF) != 0 {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    /// `0x005F1FC0`: the winch parse. The filter reader `0x5A00A0` is a stub in the vectors, so the two filters are
    /// guids here that make a registration; the word's mask at `+0x28` and the answer are compared.
    #[test]
    fn fn_005f1fc0_winch_parse_agrees_on_the_word() {
        let v = load(include_str!("../../tests/fn_vectors/005f1fc0.vec"), "0x005f1fc0");
        assert_eq!(v.header("captures"), Some("eax,this,calls"));
        let mut made = 0;
        for case in &v.cases {
            // Arguments 1 and 2 are the stubbed filter reads: the port reads a guid there.
            let made_row = register(KIND_OBJECT_WINCHED, |lua| {
                let mut items = row_items(lua, case, 3, true)?;
                items[0] = guid(0x4000_0010);
                items[1] = guid(0x4000_0020);
                Some(items)
            });
            let Some((mgr, got)) = made_row else { continue };
            assert_eq!(got, case.output_u32(0) & 0xFF == 1, "row {}: answer", case.index);
            if got {
                made += 1;
                assert_eq!(only_reg(&mgr).2.map(|(_, m)| m), Some(word(&case.outputs[1], 0x28)), "row {}: mask", case.index);
            }
        }
        assert!(made >= 15, "{made} rows made a registration");
    }

    /// `0x005F20E0`: the tow parse: the mask at `+0x28` and the answer.
    #[test]
    fn fn_005f20e0_tow_parse_agrees_on_the_word() {
        let v = load(include_str!("../../tests/fn_vectors/005f20e0.vec"), "0x005f20e0");
        let mut made = 0;
        for case in &v.cases {
            let made_row = register(KIND_OBJECT_TOWED, |lua| {
                let mut items = row_items(lua, case, 3, true)?;
                items[0] = guid(0x4000_0010);
                items[1] = guid(0x4000_0020);
                Some(items)
            });
            let Some((mgr, got)) = made_row else { continue };
            assert_eq!(got, case.output_u32(0) & 0xFF == 1, "row {}: answer", case.index);
            if got {
                made += 1;
                let Some(Rec::Towed { mask, .. }) = only_reg(&mgr).1 else { panic!("a Towed record") };
                assert_eq!(mask, word(&case.outputs[1], 0x28), "row {}: mask", case.index);
            }
        }
        assert!(made >= 8, "{made} rows made a registration");
    }

    /// `0x005F4AB0`: the animation-event parse: the event hash at `+0x24` and the answer (the subject read at `+0x20` is a
    /// stub in the vectors).
    #[test]
    fn fn_005f4ab0_animation_event_parse_agrees_on_the_hash() {
        let v = load(include_str!("../../tests/fn_vectors/005f4ab0.vec"), "0x005f4ab0");
        let mut made = 0;
        for case in &v.cases {
            let made_row = register(KIND_ANIMATION_EVENT, |lua| {
                let mut items = row_items(lua, case, 2, true)?;
                items[0] = guid(0x4000_0010);
                Some(items)
            });
            let Some((mgr, got)) = made_row else { continue };
            assert_eq!(got, case.output_u32(0) & 0xFF == 1, "row {}: answer", case.index);
            if got {
                made += 1;
                let Some(Rec::Animation { event, .. }) = only_reg(&mgr).1 else { panic!("an Animation record") };
                assert_eq!(event, word(&case.outputs[1], 0x24), "row {}: event hash", case.index);
            }
        }
        assert!(made >= 5, "{made} rows made a registration");
    }

    /// `0x005F4DC0`: the nearly-completed parse: a light userdata guid into `+0x20`, a number into `+0x24`. A row whose
    /// argument is a full userdata (tag 7, which `0x59FF50` accepts) is skipped: the port is never handed one.
    #[test]
    fn fn_005f4dc0_nearly_completed_parse_agrees() {
        let v = load(include_str!("../../tests/fn_vectors/005f4dc0.vec"), "0x005f4dc0");
        let (mut made, mut skipped) = (0, 0);
        for case in &v.cases {
            let Some((mgr, got)) = register(KIND_HUMAN_ANIMATION_NEARLY_COMPLETED, |lua| row_items(lua, case, 2, false)) else {
                skipped += 1;
                continue;
            };
            assert_eq!(got, case.output_u32(0) & 0xFF == 1, "row {}: answer", case.index);
            if got {
                made += 1;
                let Some(Rec::NearlyCompleted { guid, fraction }) = only_reg(&mgr).1 else { panic!("a NearlyCompleted record") };
                assert_eq!(guid, word(&case.outputs[1], 0x20), "row {}: guid", case.index);
                let input = word(&case.inputs[3], 8);
                assert_eq!(
                    quiet_if_signalling(input, fraction.to_bits()),
                    quiet_if_signalling(input, word(&case.outputs[1], 0x24)),
                    "row {}: fraction",
                    case.index
                );
            }
        }
        assert!(made >= 8 && skipped <= 12, "{made} made, {skipped} skipped");
    }

    /// `0x005F4790`: the `Event.ContextAction` parse on two guids: the exe answers 1 (its filter reader is a stub) and the
    /// port registers.
    #[test]
    fn fn_005f4790_context_action_parse_registers_two_filters() {
        let v = load(include_str!("../../tests/fn_vectors/005f4790.vec"), "0x005f4790");
        assert_eq!(v.cases.len(), 1);
        assert_eq!(v.cases[0].output_u32(0) & 0xFF, 1);
        let (mgr, got) =
            register(KIND_CONTEXT_ACTION, |_| Some(vec![guid(0x4000_0010), guid(0x4000_0020)])).expect("two guids");
        assert!(got);
        assert_eq!(only_reg(&mgr).0, KIND_CONTEXT_ACTION);
        // The second filter is required (`0x5F47BE`, `0x5F47C2`: the answer is its read's `>= 1`); read, not in the vectors.
        let (_, one) = register(KIND_CONTEXT_ACTION, |_| Some(vec![guid(0x4000_0010)])).expect("one guid");
        assert!(!one);
    }

    /// `0x005F46C0`: the `Event.Player` parse: the subject at `+0x20`, the two name hashes at `+0x24` and `+0x28`, and the
    /// answer. Rows whose subject tag the port is never handed (a full userdata) are skipped.
    #[test]
    fn fn_005f46c0_player_parse_agrees() {
        let v = load(include_str!("../../tests/fn_vectors/005f46c0.vec"), "0x005f46c0");
        let (mut made, mut skipped) = (0, 0);
        for case in &v.cases {
            let row = register(KIND_PLAYER, |lua| {
                let strings = [None, Some(case.inputs[4].as_slice()), Some(case.inputs[5].as_slice())];
                (0..3).map(|i| slot_value(lua, &case.inputs[3], i, strings[i])).collect()
            });
            let Some((mgr, got)) = row else {
                skipped += 1;
                continue;
            };
            assert_eq!(got, case.output_u32(0) & 0xFF == 1, "row {}: answer", case.index);
            if got {
                made += 1;
                let Some(Rec::Player { subject, first, second }) = only_reg(&mgr).1 else { panic!("a Player record") };
                assert_eq!(
                    [subject, first, second],
                    [word(&case.outputs[1], 0x20), word(&case.outputs[1], 0x24), word(&case.outputs[1], 0x28)],
                    "row {}: record",
                    case.index
                );
            }
        }
        assert!(made >= 8 && skipped <= 1, "{made} made, {skipped} skipped");
    }

    /// `0x005F4620`: the `Event.GameStateChange` parse: the state and phase hashes at `+0x20` and `+0x24`, and the answer.
    #[test]
    fn fn_005f4620_game_state_parse_agrees() {
        let v = load(include_str!("../../tests/fn_vectors/005f4620.vec"), "0x005f4620");
        let mut made = 0;
        for case in &v.cases {
            let (mgr, got) = register(KIND_GAME_STATE_CHANGE, |lua| {
                let strings = [case.inputs[4].as_slice(), case.inputs[5].as_slice()];
                (0..2).map(|i| slot_value(lua, &case.inputs[3], i, Some(strings[i]))).collect()
            })
            .expect("tags the port is handed");
            assert_eq!(got, case.output_u32(0) & 0xFF == 1, "row {}: answer", case.index);
            if got {
                made += 1;
                let held = mgr.borrow().regs.values().next().and_then(|r| r.state_match);
                assert_eq!(held, Some((word(&case.outputs[1], 0x20), word(&case.outputs[1], 0x24))), "row {}", case.index);
            }
        }
        assert!(made >= 5, "{made} rows made a registration");
    }

    /// How many handlers each post in `posts` fires for one persistent registration of `kind` on `items`.
    fn fired_per_post(kind: i64, items: impl FnOnce(&Lua) -> Vec<Value>, posts: &[&dyn Fn(&Lua)]) -> Vec<u32> {
        let lua = Lua::new().expect("a Lua state");
        let host: SharedHost = Rc::new(RefCell::new(NoHost { guids: Rc::default(), filters: Vec::new() }));
        let mgr: Mgr = Rc::new(RefCell::new(EventManager { host: Some(host.clone()), ..EventManager::default() }));
        lua.set_app_data(mgr.clone());
        let params = lua.create_table().expect("a table");
        for (i, v) in items(&lua).into_iter().enumerate() {
            params.set(i + 1, v).expect("a table slot");
        }
        let count = Rc::new(std::cell::Cell::new(0));
        let seen = count.clone();
        let callback = lua.create_function(move |_, ()| {
            seen.set(seen.get() + 1);
            Ok(())
        });
        let made = make(&mgr, &host, kind, params, callback.expect("a function"), None, true).expect("make answers");
        assert!(made.is_some(), "the registration is made");
        posts
            .iter()
            .map(|post| {
                count.set(0);
                post(&lua);
                count.get()
            })
            .collect()
    }

    /// Argument 1 of `Event.ObjectTowed` is tested on message word 1 and argument 2 on word 0 (`0x5F2176`, `0x5F2190`).
    #[test]
    fn fire_object_towed_gives_each_filter_its_message_word() {
        let (a, b) = (0x4000_0010, 0x4000_0020);
        let got = fired_per_post(
            KIND_OBJECT_TOWED,
            |lua| vec![guid(a), guid(b), Value::String(lua.create_string("Attach").expect("a string"))],
            &[
                &|lua| _ = fire_object_towed(lua, a as u64, b as u64, 1).expect("fires"),
                &|lua| _ = fire_object_towed(lua, b as u64, a as u64, 1).expect("fires"),
            ],
        );
        assert_eq!(got, [0, 1]);
    }

    /// `Event.ObjectWinched {cargo, owner, word}` on the winch's post `{owner, cargo, kind}` (`0x443422`–`0x44343F`): the
    /// cargo is tested on word 1 and the owner on word 0 (`0x5F2076`, `0x5F2090`).
    #[test]
    fn fire_object_winched_gives_each_filter_its_message_word() {
        let (cargo, owner) = (0x4000_0010, 0x4000_0020);
        let got = fired_per_post(
            KIND_OBJECT_WINCHED,
            |lua| vec![guid(cargo), guid(owner), Value::String(lua.create_string("a").expect("a string"))],
            &[
                &|lua| _ = fire_object_winched(lua, cargo as u64, owner as u64, 1).expect("fires"),
                &|lua| _ = fire_object_winched(lua, owner as u64, cargo as u64, 1).expect("fires"),
            ],
        );
        assert_eq!(got, [0, 1]);
    }

    /// `Event.Create` itself on a params table with `items` at their indices (a `Value::Nil` entry is a hole).
    fn created(kind: i64, items: &[Value], persistent: bool, lua: &Lua) -> (SharedHost, Mgr, LuaResult<Option<i64>>) {
        let host: SharedHost = Rc::new(RefCell::new(NoHost { guids: Rc::default(), filters: Vec::new() }));
        let mgr: Mgr = Rc::new(RefCell::new(EventManager { host: Some(host.clone()), ..EventManager::default() }));
        lua.set_app_data(mgr.clone());
        let params = lua.create_table().expect("a table");
        for (i, v) in items.iter().enumerate() {
            params.set(i + 1, v.clone()).expect("a table slot");
        }
        let callback = Value::Function(lua.create_function(|_, ()| Ok(())).expect("a function"));
        let made = create(lua, (&mgr, &host), Value::Number(kind as f32), params, (callback, Value::Nil), persistent);
        (host, mgr, made)
    }

    fn text(lua: &Lua, s: &str) -> Value {
        Value::String(lua.create_string(s).expect("a string"))
    }

    /// The parse of `Event.ObjectWinched` and `Event.ObjectTowed` sees the values `lua_next` yields (`0x5F692D`): a nil
    /// filter argument leaves the third read with nothing, so nothing is registered; the number 0 is a value.
    #[test]
    fn winched_and_towed_need_all_three_values() {
        let lua = Lua::new().expect("a Lua state");
        let a = 0x4000_0010;
        for (kind, word) in [(KIND_OBJECT_WINCHED, "any"), (KIND_OBJECT_TOWED, "Attach")] {
            for items in [
                [Value::Nil, guid(a), text(&lua, word)],
                [guid(a), Value::Nil, text(&lua, word)],
                [guid(a), guid(a), Value::Nil],
            ] {
                let (_, _, made) = created(kind, &items, false, &lua);
                assert_eq!(made.expect("no error"), None, "{kind}: {items:?}");
            }
            let (_, _, made) = created(kind, &[guid(a), Value::Number(0.0), text(&lua, word)], false, &lua);
            assert!(made.expect("no error").is_some(), "{kind}: the number 0 is there");
        }
        // `wifpmcgarage.lua:417`, `crate.lua:14`: the owner 0 is any winch.
        let (_, _, made) = created(KIND_OBJECT_WINCHED, &[guid(a), Value::Number(0.0), text(&lua, "any")], true, &lua);
        assert!(made.expect("no error").is_some());
        assert_eq!(fire_object_winched(&lua, 0x4000_0077, a as u64, 1).expect("fires"), 1);
    }

    /// `Event.ContextAction` (`0x5F4790`): fewer than two values answer nil; a nil entry is no value. The shipped
    /// `{0, object}` registers and fires for any player.
    #[test]
    fn context_action_needs_both_values() {
        let lua = Lua::new().expect("a Lua state");
        let a = 0x4000_0010;
        for items in [&[guid(a)][..], &[guid(a), Value::Nil], &[Value::Nil, guid(a)]] {
            let (_, _, made) = created(KIND_CONTEXT_ACTION, items, false, &lua);
            assert_eq!(made.expect("no error"), None, "{items:?}");
        }
        let (_, _, made) = created(KIND_CONTEXT_ACTION, &[Value::Number(0.0), guid(a)], true, &lua);
        assert!(made.expect("no error").is_some());
        assert_eq!(fire_context_action(&lua, 0x4000_0099, a as u64).expect("fires"), 1);
    }

    /// The object argument is a filter: one the script holds passes its members and stays the script's
    /// (`mrxtaskobjectiveaction.lua:9`), a guid passes itself and the filter made for it is freed with a one-shot.
    #[test]
    fn context_action_object_is_a_filter() {
        let lua = Lua::new().expect("a Lua state");
        let (a, b) = (0x4000_0010_u64, 0x4000_0020_u64);
        let (host, mgr, made) = created(KIND_CONTEXT_ACTION, &[Value::Number(0.0), guid(a as usize)], false, &lua);
        assert!(made.expect("no error").is_some());
        assert_eq!(fire_context_action(&lua, 7, b).expect("fires"), 0);
        assert_eq!(fire_context_action(&lua, 7, a).expect("fires"), 1);
        assert!(mgr.borrow().regs.is_empty() && !host.borrow().object_filter_live(1), "the owned filter is freed");

        // The script's filter, holding `b`.
        let filter = {
            let mut h = host.borrow_mut();
            let f = h.object_filter_create();
            h.object_filter_add(f, b, false);
            f
        };
        let params = lua.create_table().expect("a table");
        params.set(1, Value::Number(0.0)).expect("a slot");
        params.set(2, guid(filter as usize)).expect("a slot");
        let callback = Value::Function(lua.create_function(|_, ()| Ok(())).expect("a function"));
        let made = create(&lua, (&mgr, &host), Value::Number(KIND_CONTEXT_ACTION as f32), params, (callback, Value::Nil), false);
        assert!(made.expect("no error").is_some());
        assert_eq!(fire_context_action(&lua, 7, filter).expect("fires"), 0, "the handle is no member");
        assert_eq!(fire_context_action(&lua, 7, b).expect("fires"), 1);
        assert!(host.borrow().object_filter_live(filter), "the script's filter stays");
    }

    /// `mrxutil.lua:275`: `{uPlayer, "Human", "Enter"}` registers and takes its own message only.
    #[test]
    fn player_takes_the_guid_and_the_two_names() {
        let lua = Lua::new().expect("a Lua state");
        let a = 0x4000_0010;
        let hash = mercs2_formats::hash::pandemic_hash_m2;
        let items = [guid(a), text(&lua, "Human"), text(&lua, "Enter")];
        let (_, _, made) = created(KIND_PLAYER, &items, true, &lua);
        assert!(made.expect("no error").is_some());
        let fire = |who, x, y| fire_player_event(&lua, who, hash(x), hash(y)).expect("fires");
        assert_eq!(fire(a as u32, "human", "enter"), 1);
        assert_eq!(fire(a as u32, "enter", "human"), 0);
        assert_eq!(fire(a as u32 + 1, "human", "enter"), 0);
        // A nil entry is no value: the names move up, and `"Human"` is no subject (`0x5A01A0`).
        let (_, _, made) = created(KIND_PLAYER, &[Value::Nil, text(&lua, "Human"), text(&lua, "Enter")], true, &lua);
        assert_eq!(made.expect("no error"), None);
    }

    /// `0x005F1530`'s three checks: the object table for every guid (`0x5F15FA`), the NodeHealth node for a named one
    /// (`0x5F1645`), the `Health` row for node 0 only, which the host cannot be asked about, so that subject registers.
    #[test]
    fn object_health_parse_checks_the_object_then_the_node() {
        let lua = Lua::new().expect("a Lua state");
        let a = 0x4000_0010;
        let less = |g: u64| [guid(g as usize), text(&lua, "<"), Value::Number(50.0)];
        let node = |g: u64, n: &str| [guid(g as usize), text(&lua, n), text(&lua, "<"), Value::Number(50.0)];
        let made = |items: &[Value]| created(KIND_OBJECT_HEALTH, items, false, &lua).2.expect("no error").is_some();
        assert!(made(&less(a)), "an object with no live record registers");
        assert!(made(&node(a, "*")), "`*` needs no health");
        assert!(!made(&node(a, "wall")), "a node the object lacks");
        assert!(!made(&less(NO_OBJECT)), "no object");
        assert!(!made(&node(NO_OBJECT, "*")), "no object");
        // Registered without a live record: the walk does not answer it.
        let (host, mgr, got) = created(KIND_OBJECT_HEALTH, &less(a), false, &lua);
        let h = got.expect("no error").expect("registered");
        assert!(test_cat7(&mgr, &host, h).expect("the test runs").is_none());
    }
}
