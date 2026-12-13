//! The hero's state-machine actions that play one clip with an event track (the reload, the weapon change): the
//! action → clip chain of the exe (`ActionTable` row for `(Stance, Action)` → Handle → `AnimationLookup` row keyed by the
//! equipment the hero holds → clip) and the clip's `evnt` track stepped against the clip's playback time.
//!
//! Not built: the animation graph's partitions (`ActionRow::partition_mask`): the clip owns the whole body while it
//! plays, where the exe plays it on its partition under the locomotion.

use mercs2_formats::anim_select::{ActionKey, AnimIdentity, AnimSelector, LookupKey};

use crate::game_world::HumanAnimData;

/// `Upright` and `Crouched`, the ActionTable's Stance keys.
pub const STANCE_UPRIGHT: u32 = 0x12C0_7B18;
pub const STANCE_CROUCHED: u32 = 0xC888_6020;

/// One event of a clip's `evnt` track: when, and the hashes of its name and category.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimedEvent {
    pub time: f32,
    pub name: u32,
    pub category: u32,
}

/// The clip an action plays: its ActionTable row's handle, then the AnimationLookup row the key picks. `draw` is the
/// game's random draw for a row that lists several clips (`LookupRow::clip_at`).
pub fn action_clip(selector: &AnimSelector, stance: u32, action: u32, key: &LookupKey, draw: u32) -> Result<u32, String> {
    let row = selector
        .action(&ActionKey { stance, action, ..ActionKey::default() })
        .ok_or_else(|| format!("action 0x{action:08X} in stance 0x{stance:08X}: no ActionTable row"))?;
    let lookup = selector
        .query(row.handle, key)
        .ok_or_else(|| format!("action 0x{action:08X}: handle 0x{:08X} has no AnimationLookup row for {key:08X?}", row.handle))?;
    if lookup.clips.is_empty() {
        return Err(format!("action 0x{action:08X}: handle 0x{:08X}'s lookup row lists no clip", row.handle));
    }
    Ok(lookup.clip_at(draw))
}

/// The AnimationLookup key of the hero holding `primary` / `in_use` (`FUN_00743B20`).
pub fn hero_key(identity: AnimIdentity, primary: u32, in_use: u32, equipment: impl Fn(u32) -> Option<mercs2_formats::anim_select::EquipmentWords>) -> LookupKey {
    LookupKey::of_human(Some(identity), Some(mercs2_formats::anim_select::HeldItems { primary, in_use }), equipment)
}

/// [`action_clip`] over the loaded animation data.
pub fn resolve(anim: &HumanAnimData, stance: u32, action: u32, key: &LookupKey, draw: u32) -> Result<u32, String> {
    action_clip(&anim.selector, stance, action, key, draw)
}

/// An action's clip while it plays.
#[derive(Clone, Debug, PartialEq)]
pub struct ActionPlay {
    pub action: u32,
    pub clip: u32,
    /// The weapon the action belongs to (the key the events act on).
    pub weapon: u32,
    events: Vec<TimedEvent>,
    prev: f32,
}

impl ActionPlay {
    pub fn new(action: u32, clip: u32, weapon: u32, events: Vec<TimedEvent>) -> ActionPlay {
        ActionPlay { action, clip, weapon, events, prev: -1.0 }
    }

    /// The clip is at `time` now: the events passed since the last step, in order, and whether the clip ended. A time below
    /// the last one is the clip's wrap (the player advances time modulo the duration), which ends it after the events
    /// that were left.
    pub fn step(&mut self, time: f32) -> (Vec<TimedEvent>, bool) {
        let ended = time < self.prev;
        let fired: Vec<TimedEvent> = self.events.iter().copied().filter(|e| e.time > self.prev && (ended || e.time <= time)).collect();
        // An event at 0.0 fires on the first step.
        let fired = if self.prev < 0.0 { self.events.iter().copied().filter(|e| e.time <= time).collect() } else { fired };
        self.prev = time;
        (fired, ended)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(time: f32, name: u32) -> TimedEvent {
        TimedEvent { time, name, category: 0 }
    }

    #[test]
    fn events_fire_once_in_time_order_and_the_wrap_ends_the_clip() {
        let mut p = ActionPlay::new(1, 2, 3, vec![ev(0.0, 10), ev(0.5, 11), ev(1.0, 12)]);
        assert_eq!(p.step(0.0), (vec![ev(0.0, 10)], false));
        assert_eq!(p.step(0.4), (vec![], false));
        assert_eq!(p.step(0.6), (vec![ev(0.5, 11)], false));
        assert_eq!(p.step(1.0), (vec![ev(1.0, 12)], false));
        assert_eq!(p.step(0.05), (vec![], true), "wrapped: nothing left, ended");
    }

    #[test]
    fn a_wrap_fires_the_events_left_before_it_ends() {
        let mut p = ActionPlay::new(1, 2, 3, vec![ev(0.5, 11), ev(1.0, 12)]);
        assert_eq!(p.step(0.2), (vec![], false));
        assert_eq!(p.step(0.1), (vec![ev(0.5, 11), ev(1.0, 12)], true));
    }
}
