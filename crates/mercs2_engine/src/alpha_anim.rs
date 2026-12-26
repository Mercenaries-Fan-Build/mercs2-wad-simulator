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

/// What a record's step reaches outside the list: the render objects and the delete queue.
pub trait FadeHost {
    /// `0x649C60` on `key`, then `+0x19C` of the render object it finds becomes `alpha`. Answers whether the object exists.
    fn set_alpha(&mut self, key: u32, alpha: f32) -> bool;
    /// `0x4F30D0` with the record `{key, 0, 0, 0, 0}`: the delete queue.
    fn queue_delete(&mut self, key: u32);
}

static DELETE_CHAIN_SAID: AtomicBool = AtomicBool::new(false);
static NOTIFY_SAID: AtomicBool = AtomicBool::new(false);
static REMOVE_SAID: AtomicBool = AtomicBool::new(false);

/// `0x469200(record, key, dt)` (`ret 4`): one step of a record. While the remaining time is not below 0 (NaN counts as
/// below, `comiss` then `jb`), the key's alpha becomes `rem * rate + zero` and the remaining time falls by `scale * dt`.
/// Once it is below 0 the record is over: a record with `delete` queues the key (`0x4F30D0`, after the delete chain,
/// see below), a record without it sets the alpha to 1 and the key stays. Answers whether the record is over; the exe
/// then takes it off the list (`0x5E0580`, at `0x46932B`), which the callers do.
pub fn step_record(rec: &mut FadeRecord, key: u32, dt: f32, host: &mut dyn FadeHost) -> bool {
    if rec.rem.is_nan() || rec.rem < 0.0 {
        if rec.delete() {
            // `0x469269`..`0x4692DE`: `0x6B2EC0`, `0x6B2E80`, `0x6CD820`, `0x6CD880`, `0x6CF4A0` and `0x6CF4E0` decide
            // whether the placed object is removed as well (`0x6CF4E0`). Their bodies are not ported, so the queue push
            // alone is made; every path of the exe's chain ends in that push.
            if !DELETE_CHAIN_SAID.swap(true, Ordering::Relaxed) {
                println!("[unported] 0x00469269 delete chain (0x6B2EC0, 0x6B2E80, 0x6CD820, 0x6CD880, 0x6CF4A0, 0x6CF4E0): whether a placed object is removed as well is not decided; key 0x{key:08X} is queued alone");
            }
            host.queue_delete(key);
        } else {
            host.set_alpha(key, FULL);
        }
        return true;
    }
    host.set_alpha(key, rec.rem * rec.rate + rec.zero);
    rec.rem -= rec.scale * dt;
    false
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

/// The game's [`FadeHost`]: a key's render object (`0x649C60`, its `+0x19C` is the alpha) in the guid map, and the
/// delete queue `0x016E9778` that `0x4F30D0` pushes to.
pub struct RenderFades<'a> {
    pub guids: &'a RefCell<GuidMap>,
    pub queue: &'a RefCell<DeleteQueue>,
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
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the host saw: each `set_alpha` in order, and the deletes.
    #[derive(Default)]
    struct Host {
        alphas: Vec<(u32, f32)>,
        deletes: Vec<u32>,
    }

    impl FadeHost for Host {
        fn set_alpha(&mut self, key: u32, alpha: f32) -> bool {
            self.alphas.push((key, alpha));
            true
        }
        fn queue_delete(&mut self, key: u32) {
            self.deletes.push(key);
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
}
