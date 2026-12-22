//! The context-action store (`0x017BFF18`, vtable `0xBC3A10`, capacity 16) behind `Pg.AddContextAction` (`0x5D7630` ->
//! `0x4B2C60`) and `Pg.RemoveContextAction` (`0x5D7820` -> `0x4B2DE0`), and the chooser `0x4B30B0` that picks, per player,
//! the nearest action in range and hands its label to the Lua global `SetContextActionMessage(label, player)`
//! (`mrxguihudmelee.lua:21`), which draws the line.
//!
//! One engine frame: [`choose`] for every player (positions are the host's), then [`send_message`] with the answer.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use mercs2_luac::rt::{Function, IntoLua, Lua, MultiValue, Result as LuaResult, Value};

use crate::Guid;

/// The store's pool size (`DAT_017BFF18+0xC` = 0x10 in the `hud/prompts` capture, `ws-prompts2` section 3).
pub const CAPACITY: usize = 16;

/// One stored action. The exe's record keeps the label (`+0`, 0x7F chars), the range float (`Pg.AddContextAction`'s third
/// argument, default 2.0, read by `0x59F780` at `0x5D76E9`) and the object guid.
#[derive(Clone, Debug, PartialEq)]
pub struct ActionRecord {
    pub object: u64,
    pub label: String,
    /// Metres. Negative means the object's bounding box grown by `1 - range` (`0x4B34F5`..`0x4B3590`).
    pub range: f32,
}

/// The store, shared by the Lua bindings and the engine's per-frame chooser.
#[derive(Default)]
pub struct Store {
    records: Vec<ActionRecord>,
    /// Players whose last message carried a label (the exe keeps this in the player record `+0x84`, `0x4B3B2C`).
    shown: BTreeSet<u64>,
    logged_full: bool,
    logged_box: bool,
    /// Per player, the use kind and target the label setter `0x6A0C40` last handled (player record `+0x88`, `+0x8C`).
    prompts: std::collections::BTreeMap<u64, (u32, u64)>,
}

/// What the label setter `0x6A0C40` asks of the widget for one player: the removal of the old kind's line
/// (`0x4B2BA0`: `SetContextActionMessage(nil, player, old kind)`) and the new line (`0x4B2AD0`:
/// `SetContextActionMessage(label, player, kind)`). The kind is the message's priority argument.
#[derive(Clone, Debug, PartialEq)]
pub struct PromptCalls {
    pub remove: Option<u32>,
    pub add: Option<u32>,
}

pub type Shared = Rc<RefCell<Store>>;

pub fn shared(lua: &Lua) -> Shared {
    if let Some(s) = lua.app_data_ref::<Shared>() {
        return s.clone();
    }
    let s: Shared = Rc::new(RefCell::new(Store::default()));
    lua.set_app_data(s.clone());
    s
}

impl Store {
    /// `0x4B2C60`: a zero guid or a range of exactly 0.0 answers false (`0x4B2C74`, `0x4B2C81`..`0x4B2C8C`); a full pool
    /// answers false (INFERRED: `0x532DE0` is the pool's insert). An object that has an action has it replaced (INFERRED).
    pub fn add(&mut self, object: u64, label: &str, range: f32) -> bool {
        if object == 0 || range == 0.0 {
            return false;
        }
        let record = ActionRecord { object, label: label.chars().take(0x7F).collect(), range };
        if let Some(r) = self.records.iter_mut().find(|r| r.object == object) {
            *r = record;
            return true;
        }
        if self.records.len() >= CAPACITY {
            if !std::mem::replace(&mut self.logged_full, true) {
                println!("[context] LOG: the action store holds {CAPACITY} records (0x017BFF18): an add answers nil (INFERRED from the pool insert 0x532DE0)");
            }
            return false;
        }
        self.records.push(record);
        true
    }

    /// `0x4B2DE0`: removes the object's record; `Pg.RemoveContextAction` answers true either way (`0x5D7890`..`0x5D78A5`).
    pub fn remove(&mut self, object: u64) {
        self.records.retain(|r| r.object != object);
    }

    pub fn records(&self) -> &[ActionRecord] {
        &self.records
    }

    /// `0x6A0C40`'s state test (`0x6A0C52..0x6A0C8F`): the same kind and target as the last call answers nothing; else the
    /// old kind (when not 0) is removed, the pair is stored, and a kind other than 0 is added.
    pub fn prompt_step(&mut self, player: u64, kind: u32, target: u64) -> PromptCalls {
        let (old_kind, old_target) = self.prompts.get(&player).copied().unwrap_or((0, 0));
        if old_kind == kind && old_target == target {
            return PromptCalls { remove: None, add: None };
        }
        self.prompts.insert(player, (kind, target));
        PromptCalls { remove: (old_kind != 0).then_some(old_kind), add: (kind != 0).then_some(kind) }
    }
}

/// The chooser's pick for one player at `at` (`0x4B3280`..`0x4B3764`): over the records in store order, those whose object is
/// not the player and has a position, whose distance is under the range (`dist^2 < range^2`, `0x4B3744`), and of those the
/// least `dist^2` (a later record must be strictly nearer to replace an earlier one, `0x4B3861`).
/// `position` answers an object's place; `None` is an object the exe's lookup (`0x64A090`, type bits `0x3000 == 0x2000`) refuses.
pub fn choose<'a>(
    store: &'a mut Store,
    player: u64,
    at: [f32; 3],
    position: &dyn Fn(u64) -> Option<[f32; 3]>,
) -> Option<&'a ActionRecord> {
    let mut best: Option<(usize, f32)> = None;
    let mut box_range = false;
    for (i, r) in store.records.iter().enumerate() {
        if r.object == player {
            continue;
        }
        let Some(p) = position(r.object) else { continue };
        if r.range < 0.0 {
            box_range = true;
            continue;
        }
        let d = (p[0] - at[0]) * (p[0] - at[0]) + (p[1] - at[1]) * (p[1] - at[1]) + (p[2] - at[2]) * (p[2] - at[2]);
        if d < r.range * r.range && best.is_none_or(|(_, b)| d < b) {
            best = Some((i, d));
        }
    }
    if box_range && !std::mem::replace(&mut store.logged_box, true) {
        println!("[unported] 0x004B34F5 context: a negative range grows the object's bounding box by 1 - range (0x4B34F5..0x4B3590, the model bounds 0x6496B0/0x874150): such actions are never in range");
    }
    best.map(|(i, _)| &store.records[i])
}

/// What one player's frame sends to the widget: `None` skips the call. A player who controls a vehicle gets one message
/// without a label when one was shown, then none (`0x4B31CB`..`0x4B31DA`, `0x4B3B2C`); a player on foot gets one each frame.
pub fn plan_message(store: &mut Store, player: u64, controlling: bool, label: Option<&str>) -> Option<Option<String>> {
    if controlling {
        return store.shown.remove(&player).then_some(None);
    }
    match label {
        Some(l) => {
            store.shown.insert(player);
            Some(Some(l.to_string()))
        }
        None => {
            store.shown.remove(&player);
            Some(None)
        }
    }
}

/// The line the label setter `0x6A0C40` builds for a use kind (`0x6A0C95..0x6A0E08`). With a name hash (the first dword of
/// the record `0x17BD768` of the target, `0x6A0D28..0x6A0D3E`) the kind's template of the table `0xDFDCD8` (`[ContextAction.
/// DriveVehicleName:[0x%08X]]`); `ClimbVehicle` (13) has none; without a name the plain form of the table `0xDFDD28 + 4 *
/// kind` (`0x6A0E01`). `None` for the kinds whose strings are not names of this table (4, 5, 16..: `MZ` bytes in the
/// capture, kind 1 `Grapple` and `0x10` which the setter treats apart).
pub fn prompt_label(kind: u32, name: Option<u32>) -> Option<String> {
    const WITH_NAME: [(u32, &str); 10] = [
        (6, "DriveVehicleName"),
        (7, "RideVehicleName"),
        (8, "PilotVehicleName"),
        (9, "UseVehicleName"),
        (10, "TakeVehicleName"),
        (11, "HijackVehicleName"),
        (12, "BoardVehicleName"),
        (14, "EnterVehicleName"),
        (15, "ExitVehicleName"),
        (2, "PickupWeaponName"),
    ];
    const PLAIN: [(u32, &str); 12] = [
        (2, "PickupWeapon"),
        (3, "TakeAmmo"),
        (6, "DriveVehicle"),
        (7, "RideVehicle"),
        (8, "PilotVehicle"),
        (9, "UseVehicle"),
        (10, "TakeVehicle"),
        (11, "HijackVehicle"),
        (12, "BoardVehicle"),
        (13, "ClimbVehicle"),
        (14, "EnterVehicle"),
        (15, "ExitVehicle"),
    ];
    if kind == 13 {
        return Some("[ContextAction.ClimbVehicle]".to_string());
    }
    if kind == 3 {
        return Some("[ContextAction.TakeAmmo]".to_string());
    }
    if let Some(h) = name.filter(|h| *h != 0) {
        if let Some((_, key)) = WITH_NAME.iter().find(|(k, _)| *k == kind) {
            return Some(format!("[ContextAction.{key}:[0x{h:08X}]]"));
        }
    }
    PLAIN.iter().find(|(k, _)| *k == kind).map(|(_, key)| format!("[ContextAction.{key}]"))
}

/// `SetContextActionMessage(label | nil, player | nil)` (`0x4B3AEF`: two arguments) of the module hashed `0xB8984DBC`
/// (`pandemic_hash_m2("MrxGuiHudMelee")`, `0x4B3126`), `module` being its env. An absent function is the exe's silent exit at
/// `0x4B314E`.
pub fn send_message(lua: &Lua, module: Option<mercs2_luac::rt::Table>, label: Option<&str>, player: u64) -> LuaResult<()> {
    send_prompt(lua, module, label, player, None)
}

/// The same function with its third argument, the priority: the label setter's calls `0x4B2AD0` (label, player, kind) and
/// `0x4B2BA0` (nil, player, kind) through the handle `[0xD89DE8]` of the same module and name (`0x4B3119..0x4B3149`).
pub fn send_prompt(lua: &Lua, module: Option<mercs2_luac::rt::Table>, label: Option<&str>, player: u64, priority: Option<u32>) -> LuaResult<()> {
    let found = module.and_then(|m| m.get::<Value>("SetContextActionMessage").ok());
    let Some(Value::Function(f)) = found else {
        thread_local! { static NAMED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) } }
        if !NAMED.with(|n| n.replace(true)) {
            println!("[context] MrxGuiHudMelee.SetContextActionMessage is not defined yet (0x4B314E leaves the chooser silently); no line is drawn until mrxguihudmelee.lua has run");
        }
        return Ok(());
    };
    let f: Function = f;
    let label = match label {
        Some(l) => Value::String(lua.create_string(l)?),
        None => Value::Nil,
    };
    let mut args = vec![label, Guid::from(player).into_lua(lua)?];
    if let Some(p) = priority {
        args.push(Value::Number(p as f32));
    }
    let args = MultiValue::from_vec(args);
    crate::attribution::call_handler(&f, args, "SetContextActionMessage");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(p: [f32; 3]) -> impl Fn(u64) -> Option<[f32; 3]> {
        move |_| Some(p)
    }

    #[test]
    fn an_action_in_range_is_chosen_and_one_out_of_range_is_not() {
        let mut s = Store::default();
        assert!(s.add(7, "[ContextAction.Toolbox]", 2.0));
        assert_eq!(choose(&mut s, 1, [0.0, 0.0, 1.0], &at([0.0, 0.0, 0.0])).map(|r| r.object), Some(7));
        assert!(choose(&mut s, 1, [0.0, 0.0, 2.0], &at([0.0, 0.0, 0.0])).is_none());
    }

    #[test]
    fn the_nearer_record_wins_and_a_tie_keeps_the_first() {
        let mut s = Store::default();
        s.add(7, "a", 5.0);
        s.add(8, "b", 5.0);
        let pos = |g: u64| Some(if g == 7 { [0.0, 0.0, 3.0] } else { [0.0, 0.0, 1.0] });
        assert_eq!(choose(&mut s, 1, [0.0; 3], &pos).map(|r| r.object), Some(8));
        assert_eq!(choose(&mut s, 1, [0.0; 3], &at([0.0, 0.0, 1.0])).map(|r| r.object), Some(7));
    }

    #[test]
    fn add_refuses_a_zero_guid_a_zero_range_and_a_full_pool() {
        let mut s = Store::default();
        assert!(!s.add(0, "x", 1.0));
        assert!(!s.add(1, "x", 0.0));
        for g in 1..=CAPACITY as u64 {
            assert!(s.add(g, "x", 1.0));
        }
        assert!(!s.add(99, "x", 1.0));
        assert!(s.add(3, "y", 1.0));
        s.remove(3);
        assert!(s.add(99, "x", 1.0));
    }

    #[test]
    fn the_label_is_the_kinds_template_with_the_name_hash() {
        assert_eq!(prompt_label(6, Some(0xD6A3_3B6C)).unwrap(), "[ContextAction.DriveVehicleName:[0xD6A33B6C]]");
        assert_eq!(prompt_label(14, Some(1)).unwrap(), "[ContextAction.EnterVehicleName:[0x00000001]]");
        assert_eq!(prompt_label(9, None).unwrap(), "[ContextAction.UseVehicle]");
        assert_eq!(prompt_label(13, Some(1)).unwrap(), "[ContextAction.ClimbVehicle]");
        assert!(prompt_label(5, Some(1)).is_none());
    }

    #[test]
    fn the_setter_acts_only_when_kind_or_target_changes() {
        let mut s = Store::default();
        assert_eq!(s.prompt_step(1, 0, 0), PromptCalls { remove: None, add: None });
        assert_eq!(s.prompt_step(1, 6, 9), PromptCalls { remove: None, add: Some(6) });
        assert_eq!(s.prompt_step(1, 6, 9), PromptCalls { remove: None, add: None });
        assert_eq!(s.prompt_step(1, 6, 10), PromptCalls { remove: Some(6), add: Some(6) });
        assert_eq!(s.prompt_step(1, 0, 0), PromptCalls { remove: Some(6), add: None });
    }

    #[test]
    fn a_player_in_a_vehicle_clears_once_then_is_skipped() {
        let mut s = Store::default();
        assert_eq!(plan_message(&mut s, 1, false, Some("a")), Some(Some("a".into())));
        assert_eq!(plan_message(&mut s, 1, true, None), Some(None));
        assert_eq!(plan_message(&mut s, 1, true, None), None);
        assert_eq!(plan_message(&mut s, 1, false, None), Some(None));
    }
}
