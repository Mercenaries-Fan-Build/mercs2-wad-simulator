//! The RtAlphaAnimation list `0x17BFD38` (its table `0x17BFD50`): the fades that take a drawn thing's alpha (`+0x19C` of its
//! render object) from 1 to 0 over a time, then take the thing away.
//!
//! Its users are `0x596BD0` (a person who ran or fled, [`run_out`]: `0x597680` "RunInDir", `0x597930` "Flee") and
//! `Object.FadeOut` (`0x5CDD40`, [`fade_out`]). The frame steps every record ([`FadeList::step_all`]: `0x675E50`'s loop
//! over the list at `0x676BCB`, one `0x469200` per record with the frame's dt).
//!
//! Departure: the exe keeps the records in a hashed table (`0x64A600` insert, `0x64A090` find, `0x5E0580` remove) and steps
//! them in slot order. This port keeps them in the order they were added. The slot order only sets the order of two delete
//! records queued in one frame; the table's remove (`0x64A0D0`, a SecuROM slot body) and its grow are not read, so the
//! slot order cannot be reproduced yet.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};

use mercs2_core::delete_queue::{DeleteQueue, DeleteRecord};
use mercs2_core::GuidMap;
use mercs2_player::PlayerWorld;

use crate::game_world::StreamingWorld;

/// `[0xB92874]`: the rate of the run-out fade, `1 / 0.5`, and the record's `+0x00`.
const RUN_OUT_RATE: f32 = 2.0;
/// `[0xBBB99C]`: the run-out fade's time, seconds (`+0x0C`).
const RUN_OUT_SECONDS: f32 = 0.5;
/// `[0xB9B664]`: 1.0, the alpha a fade ends at (`0x469200`'s `+0x19C = 1.0`) and the record's `+0x08`.
const FULL: f32 = 1.0;
/// `[0xB977F8]`: the duration below which `Object.FadeOut` takes no rate (`0x5CDE5B`).
const FADE_OUT_MIN_DURATION: f32 = 1e-4;

/// The 20-byte record `0x469200` steps (the element of the table, `+0x00` .. `+0x13`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FadeRecord {
    /// `+0x00`: the alpha is `rem * rate + zero`.
    pub rate: f32,
    /// `+0x04`.
    pub zero: f32,
    /// `+0x08`: how much of the remaining time one second of dt takes.
    pub scale: f32,
    /// `+0x0C`: the seconds left.
    pub rem: f32,
    /// `+0x10`: the flag byte as the exe keeps it. Non-zero, the record ends with a delete; zero, with the alpha at 1 and
    /// the record dropped.
    pub flag: u8,
}

impl FadeRecord {
    /// Whether the record ends with a delete (the flag byte is not zero, `0x469200`'s `cmp byte [esi+0x10], bl`).
    pub fn delete(&self) -> bool {
        self.flag != 0
    }

    /// The record's 20 bytes as the exe lays them out: four floats, then the flag byte and three zero bytes.
    pub fn to_bytes(&self) -> [u8; 20] {
        let mut b = [0u8; 20];
        b[0..4].copy_from_slice(&self.rate.to_bits().to_le_bytes());
        b[4..8].copy_from_slice(&self.zero.to_bits().to_le_bytes());
        b[8..12].copy_from_slice(&self.scale.to_bits().to_le_bytes());
        b[12..16].copy_from_slice(&self.rem.to_bits().to_le_bytes());
        b[16] = self.flag;
        b
    }

    /// The record the 20 bytes at `b` hold (the flag is any non-zero byte).
    pub fn from_bytes(b: &[u8; 20]) -> FadeRecord {
        let f = |o: usize| f32::from_bits(u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]));
        FadeRecord { rate: f(0), zero: f(4), scale: f(8), rem: f(12), flag: b[16] }
    }
}

/// What a record's step reaches outside the list: the render objects, the delete queue, and the placed and player rows
/// the delete chain reads.
pub trait FadeHost {
    /// `0x649C60` on `key`, then `+0x19C` of the render object it finds becomes `alpha`. Answers whether the object exists.
    fn set_alpha(&mut self, key: u32, alpha: f32) -> bool;
    /// `0x4F30D0` with the record `{key, 0, 0, 0, 0}`: the delete queue.
    fn queue_delete(&mut self, key: u32);
    /// `0x006B2EC0` on a placed key (bits 30..31 clear): the placement's flags bits 0..3 are not 0.
    fn placed_nibble(&mut self, key: u32) -> bool;
    /// `0x006CF4A0` on a key: the placement's flags bit 4 (the row's `+0x1B` bit 0, under its mask).
    fn placed_bit4(&mut self, key: u32) -> bool;
    /// `0x006CD820` or `0x006CD880` on a key: the key is a player's row, or a player's character's relation row.
    fn player(&mut self, key: u32) -> bool;
    /// `0x006CF4E0` (`0x004F82A0`): the placed object is removed.
    fn remove_placed(&mut self, key: u32);
}

static NOTIFY_SAID: AtomicBool = AtomicBool::new(false);
static REMOVE_SAID: AtomicBool = AtomicBool::new(false);
static KEY_ZERO_SAID: AtomicBool = AtomicBool::new(false);

/// `0x469200(record, key, dt)` (`ret 4`): one step of a record. While the remaining time is not below 0 (NaN counts as
/// below, `comiss` then `jb`), the key's alpha becomes `rem * rate + zero` and the remaining time falls by `scale * dt`.
/// Once it is below 0 the record is over: a record with `delete` runs the delete chain ([`delete_chain`]), a record
/// without it sets the alpha to 1 and the key stays. Answers whether the record is over; the exe then takes it off the
/// list (`0x5E0580`, at `0x46932B`), which the callers do.
pub fn step_record(rec: &mut FadeRecord, key: u32, dt: f32, host: &mut dyn FadeHost) -> bool {
    if rec.rem.is_nan() || rec.rem < 0.0 {
        if rec.delete() {
            delete_chain(key, host);
        } else {
            host.set_alpha(key, FULL);
        }
        return true;
    }
    host.set_alpha(key, rec.rem * rec.rate + rec.zero);
    rec.rem -= rec.scale * dt;
    false
}

/// `0x469269`..`0x4692DE`: the delete chain of a record that ends with its flag. The key is queued in every case
/// (`0x4F30D0` at `0x4692DE`); before it, the placed object is removed (`0x6CF4E0`) when the chain decides so and its bit 4
/// is set. The chain asks, in order: a negative key goes straight to the removal test (`0x4692CA`); a placed key
/// (bits 30..31 clear) asks `0x6B2EC0` and goes to the removal test when it is set; otherwise, and for a placed key whose
/// nibble is clear, the Players rows decide (`0x46928B`: `0x6CD820`, then `0x6CD880`). Its net branch (`[0xDFBD77]` set,
/// `0x6B2E80`) is not taken: the flag is 0 in single-player and in both captures, and no net session sets it here.
/// Key 0 asks the Players relation (`0x6CD880`) of a key with no character, which is not read: that key is queued alone
/// with a logged line.
fn delete_chain(key: u32, host: &mut dyn FadeHost) {
    let to_removal_test = if key == 0 {
        if !KEY_ZERO_SAID.swap(true, Ordering::Relaxed) {
            println!("[unported] 0x00469269 key 0: the Players relation of key 0 (0x006CD880) is not read; the record's key is queued without a placed removal");
        }
        false
    } else if (key as i32) < 0 {
        true
    } else if key & 0xC000_0000 == 0 && host.placed_nibble(key) {
        true
    } else {
        host.player(key)
    };
    if to_removal_test && host.placed_bit4(key) {
        host.remove_placed(key);
    }
    host.queue_delete(key);
}

/// The RtAlphaAnimation list: the records by key, in the order they were added.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FadeList {
    entries: Vec<(u32, FadeRecord)>,
    /// `+0x48` of the list (`0x17BFD80`): counts the changes of the table's count (inserts and removes).
    changes: u32,
}

impl FadeList {
    pub fn new() -> FadeList {
        FadeList::default()
    }

    /// The number of records (the table's count, `0x17BFD54`).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The record of `key`, if it has one.
    pub fn get(&self, key: u32) -> Option<FadeRecord> {
        self.entries.iter().find(|(k, _)| *k == key).map(|(_, r)| *r)
    }

    /// The changes counter (`0x17BFD80`).
    pub fn changes(&self) -> u32 {
        self.changes
    }

    /// `0x64A600` (with the counter of `0x596BD0` and `0x532DE0`): a key with a record has its record replaced in place
    /// (the count stays); a new key is added (the count and the counter go up). Answers whether the count changed.
    pub fn insert(&mut self, key: u32, rec: FadeRecord) -> bool {
        if let Some(e) = self.entries.iter_mut().find(|(k, _)| *k == key) {
            e.1 = rec;
            return false;
        }
        self.entries.push((key, rec));
        self.changes = self.changes.wrapping_add(1);
        true
    }

    /// `0x5E0580` on the list: the key's record leaves the list, and the counter goes up when there was one.
    pub fn remove(&mut self, key: u32) -> bool {
        let Some(i) = self.entries.iter().position(|(k, _)| *k == key) else { return false };
        self.entries.remove(i);
        self.changes = self.changes.wrapping_add(1);
        if !REMOVE_SAID.swap(true, Ordering::Relaxed) {
            println!("[unported] 0x005E0580 tail jump through the SecuROM slot 0x2455738 (the list's notify after a remove) is not read");
        }
        true
    }

    /// The frame's step (`0x675E50`'s loop over the list): every record, in order, takes [`step_record`] with `dt`; a
    /// record that is over leaves the list (its `0x5E0580`).
    pub fn step_all(&mut self, dt: f32, host: &mut dyn FadeHost) {
        let mut i = 0;
        while i < self.entries.len() {
            let key = self.entries[i].0;
            if step_record(&mut self.entries[i].1, key, dt, host) {
                self.remove(key);
            } else {
                i += 1;
            }
        }
    }
}

/// `0x596BD0` (the guid in ESI): the run-out fade of a person. Builds the record `{2.0, 0.0, 1.0, 0.5, delete}`, takes one
/// step of it with dt 0 (the alpha goes to 1: the person is drawn whole), and puts it on the list under the key. The
/// notify of signature 241 (`0x665590`, gated by the byte `0xCFB58A`) is not ported: a logged line says so.
pub fn run_out(list: &mut FadeList, host: &mut dyn FadeHost, key: u32) {
    let mut rec = FadeRecord { rate: RUN_OUT_RATE, zero: 0.0, scale: FULL, rem: RUN_OUT_SECONDS, flag: 1 };
    if step_record(&mut rec, key, 0.0, host) {
        list.remove(key);
    }
    if list.insert(key, rec) {
        notify_unported("0x00596C43 (the gate 0xCFB58A, read 1 in the mid-mission dump, and the notify 0x665590 of signature 241)", key);
    }
}

/// `Object.FadeOut(guid, duration, flag)` (`0x5CDD40`): the record's rate is `1 / duration` (0 when `|duration|` is not
/// above 1e-4, NaN included), the record is `{rate, 0.0, 1.0, duration, flag}`. One step with dt 0, then the list
/// (`0x532DE0`). With `flag` the key is deleted when the duration runs out; without it the alpha goes back to 1.
pub fn fade_out(list: &mut FadeList, host: &mut dyn FadeHost, key: u32, duration: f32, flag: bool) {
    let rate = if duration.is_nan() || duration.abs() <= FADE_OUT_MIN_DURATION { 0.0 } else { FULL / duration };
    let mut rec = FadeRecord { rate, zero: 0.0, scale: FULL, rem: duration, flag: u8::from(flag) };
    if step_record(&mut rec, key, 0.0, host) {
        list.remove(key);
    }
    if list.insert(key, rec) {
        notify_unported("0x00532E08 (the notify of signature 241 after an insert, reached through the SecuROM slot 0x244FE40)", key);
    }
}

fn notify_unported(at: &str, key: u32) {
    if !NOTIFY_SAID.swap(true, Ordering::Relaxed) {
        println!("[unported] {at}: the signature notify of key 0x{key:08X} is not made");
    }
}

/// The game's [`FadeHost`]: a key's render object (`0x649C60`, its `+0x19C` is the alpha) in the guid map, the delete
/// queue `0x016E9778` that `0x4F30D0` pushes to, the streamed placed rows (`0x6B2EC0`, `0x6CF4A0`, `0x4F82A0`) and the
/// Players container (`0x6CD820`, `0x6CD880`). With no streaming world attached no placed row answers, as the exe's row
/// lookup answers 0 for a key with no row.
pub struct RenderFades<'a> {
    pub guids: &'a RefCell<GuidMap>,
    pub queue: &'a RefCell<DeleteQueue>,
    pub stream: Option<&'a RefCell<StreamingWorld>>,
    pub players: &'a PlayerWorld,
}

impl RenderFades<'_> {
    /// A question of the streamed catalog: false with no streaming world, and a line when the world is borrowed.
    fn stream_answer(&self, key: u32, at: &str, ask: impl FnOnce(&StreamingWorld) -> bool) -> bool {
        let Some(stream) = self.stream else { return false };
        match stream.try_borrow() {
            Ok(s) => ask(&s),
            Err(_) => {
                println!("[fades] {at} (0x{key:08X}): the streaming world is borrowed; the answer is not read");
                false
            }
        }
    }
}

impl FadeHost for RenderFades<'_> {
    fn set_alpha(&mut self, key: u32, alpha: f32) -> bool {
        let mut guids = self.guids.borrow_mut();
        let ro = guids.runtime_scene(key).map_or(0, |r| r.render_object);
        match guids.render_node_mut(ro) {
            Some(node) if ro != 0 => {
                node.alpha = alpha;
                true
            }
            _ => false,
        }
    }

    fn queue_delete(&mut self, key: u32) {
        match self.queue.try_borrow_mut() {
            Ok(mut q) => q.push(DeleteRecord { guid: key, bytes: [0; 4] }),
            Err(_) => println!("[fades] 0x4F30D0 (0x{key:08X}): the delete queue 0x016E9778 is borrowed, the record's delete is lost"),
        }
    }

    fn placed_nibble(&mut self, key: u32) -> bool {
        self.stream_answer(key, "0x006B2EC0", |s| s.placed_nibble(key))
    }

    fn placed_bit4(&mut self, key: u32) -> bool {
        self.stream_answer(key, "0x006CF4A0", |s| s.placed_bit4(key))
    }

    /// `0x6CD820` (the player's row) or `0x6CD880` (the owner of the character's row). A key whose relation owner is
    /// wider than 32 bits is not a key ([`crate::script_host::players_relation_owner`]'s error): it is logged and not a player.
    fn player(&mut self, key: u32) -> bool {
        if self.players.roster.by_guid(u64::from(key)).is_some() {
            return true;
        }
        match crate::script_host::players_relation_owner(self.players, key) {
            Ok(owner) => owner != 0,
            Err(e) => {
                println!("[fades] {e}");
                false
            }
        }
    }

    fn remove_placed(&mut self, key: u32) {
        let Some(stream) = self.stream else {
            println!("[fades] 0x006CF4E0 (0x{key:08X}): no streaming world is attached, the placed removal is not made");
            return;
        };
        match stream.try_borrow_mut() {
            Ok(mut s) => s.remove_placed(key),
            Err(_) => println!("[fades] 0x006CF4E0 (0x{key:08X}): the streaming world is borrowed, the placed removal is lost"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the host saw: each `set_alpha` in order, and the deletes. The placed and player answers are set per test
    /// (all false by default: a person with no placed row and no player row); `removed` is each `remove_placed`.
    #[derive(Default)]
    struct Host {
        alphas: Vec<(u32, f32)>,
        deletes: Vec<u32>,
        nibble: bool,
        bit4: bool,
        player: bool,
        removed: Vec<u32>,
    }

    impl FadeHost for Host {
        fn set_alpha(&mut self, key: u32, alpha: f32) -> bool {
            self.alphas.push((key, alpha));
            true
        }
        fn queue_delete(&mut self, key: u32) {
            self.deletes.push(key);
        }
        fn placed_nibble(&mut self, _: u32) -> bool {
            self.nibble
        }
        fn placed_bit4(&mut self, _: u32) -> bool {
            self.bit4
        }
        fn player(&mut self, _: u32) -> bool {
            self.player
        }
        fn remove_placed(&mut self, key: u32) {
            self.removed.push(key);
        }
    }

    /// A person who ran out of the way: whole when the run-out starts, clear half a second later, then deleted at the
    /// step after (`0x469200`'s end with the flag byte set: `0x4F30D0`), and off the list.
    #[test]
    fn a_person_who_runs_out_clears_over_half_a_second_then_is_deleted() {
        let (mut list, mut host) = (FadeList::new(), Host::default());
        run_out(&mut list, &mut host, 0x1234);
        assert_eq!(host.alphas, vec![(0x1234, 1.0)], "the run-out's first step (dt 0) draws the person whole");
        assert_eq!(list.get(0x1234).map(|r| r.rem), Some(0.5));
        // dt 0.125 is exact in binary: the alphas are 1, 0.75, 0.5, 0.25, 0 and the delete is the sixth step's.
        for _ in 0..5 {
            list.step_all(0.125, &mut host);
        }
        let alphas: Vec<f32> = host.alphas.iter().map(|(_, a)| *a).collect();
        assert_eq!(alphas, vec![1.0, 1.0, 0.75, 0.5, 0.25, 0.0], "the fade's alphas, one per step");
        assert!(host.deletes.is_empty(), "the alpha reaches 0 at the fifth step, the person is not yet deleted");
        list.step_all(0.125, &mut host);
        assert_eq!(host.deletes, vec![0x1234], "the person is deleted once, at the end");
        assert!(list.is_empty(), "the record leaves the list with its delete");
    }

    /// `Object.FadeOut` with its flag set deletes the object when the duration runs out (the flag is the deletion).
    #[test]
    fn fade_out_with_its_flag_deletes_at_the_end() {
        let (mut list, mut host) = (FadeList::new(), Host::default());
        fade_out(&mut list, &mut host, 0x55, 1.0, true);
        // The record's remaining second runs out in four steps of 0.5 (alpha 1, 0.5, 0, then over).
        for _ in 0..4 {
            list.step_all(0.5, &mut host);
        }
        assert_eq!(host.deletes, vec![0x55]);
        assert!(list.is_empty());
    }

    /// `Object.FadeOut` without its flag puts the alpha back to 1 at the end and drops the record: nothing is deleted.
    #[test]
    fn fade_out_without_its_flag_keeps_the_object_drawn() {
        let (mut list, mut host) = (FadeList::new(), Host::default());
        fade_out(&mut list, &mut host, 0x55, 1.0, false);
        for _ in 0..4 {
            list.step_all(0.5, &mut host);
        }
        assert!(host.deletes.is_empty(), "no flag, no delete");
        assert_eq!(host.alphas.last(), Some(&(0x55, 1.0)), "the alpha ends at 1");
        assert!(list.is_empty());
    }

    /// A duration of 1e-4 or less takes no rate (`0x5CDE5B`): the alpha stays 0 for the fade.
    #[test]
    fn a_zero_duration_fade_takes_no_rate() {
        let (mut list, mut host) = (FadeList::new(), Host::default());
        fade_out(&mut list, &mut host, 0x66, 0.0, false);
        assert_eq!(list.get(0x66).map(|r| r.rate), Some(0.0));
    }

    /// A key that already has a record has it replaced in place (`0x64A600`): the count and the counter stay.
    #[test]
    fn a_second_run_out_replaces_the_record_in_place() {
        let (mut list, mut host) = (FadeList::new(), Host::default());
        run_out(&mut list, &mut host, 0x77);
        let changes = list.changes();
        list.step_all(0.25, &mut host);
        run_out(&mut list, &mut host, 0x77);
        assert_eq!(list.len(), 1);
        assert_eq!(list.changes(), changes, "an insert over a key keeps the counter");
        assert_eq!(list.get(0x77).map(|r| r.rem), Some(0.5), "the new record starts again");
    }

    /// A deleting record that ends for a placed key whose nibble is set and whose bit 4 is clear: the key is queued and
    /// not removed (`0x6CF4A0` is false), so the delete check refuses it later (`0x471D57`).
    #[test]
    fn a_placed_key_with_its_nibble_and_no_bit_4_is_queued_but_not_removed() {
        let mut rec = FadeRecord { rate: 0.0, zero: 0.0, scale: 1.0, rem: -1.0, flag: 1 };
        let mut host = Host { nibble: true, bit4: false, ..Host::default() };
        assert!(step_record(&mut rec, 0x1000_0042, 0.0, &mut host));
        assert_eq!(host.deletes, vec![0x1000_0042], "the queue push is made in every case");
        assert!(host.removed.is_empty(), "bit 4 clear: the fade does not remove the placed object");
    }

    /// The same record with bit 4 set: the placed object is removed (`0x6CF4E0`), then the key is queued.
    #[test]
    fn a_placed_key_with_its_nibble_and_bit_4_is_removed_then_queued() {
        let mut rec = FadeRecord { rate: 0.0, zero: 0.0, scale: 1.0, rem: -1.0, flag: 1 };
        let mut host = Host { nibble: true, bit4: true, ..Host::default() };
        assert!(step_record(&mut rec, 0x1000_0042, 0.0, &mut host));
        assert_eq!(host.removed, vec![0x1000_0042]);
        assert_eq!(host.deletes, vec![0x1000_0042]);
    }

    /// A placed key with a clear nibble, whose Players rows answer no: queued alone, whatever bit 4 says.
    #[test]
    fn a_placed_key_with_a_clear_nibble_is_queued_alone() {
        let mut rec = FadeRecord { rate: 0.0, zero: 0.0, scale: 1.0, rem: -1.0, flag: 1 };
        let mut host = Host { nibble: false, bit4: true, player: false, ..Host::default() };
        assert!(step_record(&mut rec, 0x1000_0042, 0.0, &mut host));
        assert!(host.removed.is_empty(), "no nibble and no player row: the removal test is not reached");
        assert_eq!(host.deletes, vec![0x1000_0042]);
    }

    /// A player's key takes the Players rows (`0x46928B`): a row answers, and bit 4 set removes it.
    #[test]
    fn a_player_key_with_a_row_takes_the_removal_test() {
        let mut rec = FadeRecord { rate: 0.0, zero: 0.0, scale: 1.0, rem: -1.0, flag: 1 };
        let mut host = Host { player: true, bit4: true, ..Host::default() };
        assert!(step_record(&mut rec, 0x4000_0014, 0.0, &mut host));
        assert_eq!(host.removed, vec![0x4000_0014]);
        assert_eq!(host.deletes, vec![0x4000_0014]);
    }

    /// A negative key goes straight to the removal test (`0x4692CA`), without the nibble.
    #[test]
    fn a_negative_key_takes_the_removal_test_at_once() {
        let mut rec = FadeRecord { rate: 0.0, zero: 0.0, scale: 1.0, rem: -1.0, flag: 1 };
        let mut host = Host { bit4: true, ..Host::default() };
        assert!(step_record(&mut rec, 0xFFFF_FF00, 0.0, &mut host));
        assert_eq!(host.removed, vec![0xFFFF_FF00]);
    }
}
