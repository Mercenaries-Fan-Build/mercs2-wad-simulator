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

use std::sync::atomic::{AtomicBool, Ordering};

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
    if !(rec.rem >= 0.0) {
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
    let rate = if !(duration.abs() > FADE_OUT_MIN_DURATION) { 0.0 } else { FULL / duration };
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
