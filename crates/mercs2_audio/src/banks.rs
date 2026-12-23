//! Sound/wave bank load state machine.
//!
//! **Oracle (audio_code_map.md §4.3):**
//! * `UpdateLoads` **`FUN_00601dd0`** — a **65-slot (`0x41 × 0x1c`) bank-load state machine** on the
//!   bank manager `DAT_01175f9c`.
//! * `FUN_00602880` bank-slot release/unload (on `soundbank` `0x9F8BCA10` it re-requests the sounddb block).
//! * `FUN_00603110` soundbank/wavebank **async load completion** (Chunk_GetEntryReader → Chunk_Alloc → fixups).
//! * Lua: `Sound.LoadSoundBank` (`FUN_005e2630`), `Sound.LoadWaveBank` (`FUN_005e26b0`),
//!   `Sound.LoadBankWithCallback`/`UnloadBankWithCallback` — both to `FUN_006026c0`, and the Lua
//!   loader (`MrxSoundBanks`) throttles to **64 in-flight** requests.
//! * Wanted banks (Xbox bodies, the PC ones are VM code): a table of **20 entries** `{name hash, type hash,
//!   owner}` at bank manager `+0x728`. Add `0x82364C10` (a duplicate is a no-op; with no free entry the add is
//!   dropped); clear one owner `0x82364CA0` (the entry becomes free and its owner 4); "loaded" `0x82364ED8`
//!   (the soundbank slot and the wavebank slot of the hash are both state 3). Each bank tick (`0x601DD0`,
//!   `0x82364828`) runs the **unload pass** `0x82364D38` (every slot whose owner is not 4 and that no wanted
//!   entry names is unloaded; the pass returns how many are unloading) and, only when that is 0, the **load
//!   pass** `0x82364E00` (each wanted entry with no matching slot is requested with its owner).
//! * Room for temporary (briefing and interior VO) banks: no bank is asked to leave because the slot table is
//!   full. `Sound.LoadTempBank` enters a mode in which the update unloads every slot whose owner is neither
//!   script nor temp ([`BankManager::load_temp`]), and the wanted banks come back when the mode ends.
//!
//! Bank *file* I/O goes through the WAD streaming manager on PC (`FUN_00872f80` etc.); the host reads
//! the requested tables from its mounted WAD stack ([`crate::AudioEngine::serve_bank_requests`]) and
//! completes them with [`BankManager::complete_load_key`]/[`complete_unload_key`]. A request no archive answers
//! stays loading until [`LOAD_TIMEOUT`] seconds pass, then is released with its callback
//! (`FUN_00601FB0` → `FUN_00602430`); a released slot whose owner is not script or temp also clears its
//! wanted entry (`FUN_823650C8`, Xbox `0x823650C8`), so the load pass does not ask for it again.

use std::collections::HashMap;

use mercs2_formats::hash::pandemic_hash_m2;

/// Bank-load slot count (`FUN_00601dd0`: `0x41` slots).
pub const BANK_SLOTS: usize = 0x41; // 65
/// Wanted-bank entry count (`0x82364E00`: `0x14` entries at `+0x728`).
pub const WANTED_SLOTS: usize = 0x14; // 20

/// Seconds a slot may stay loading (`f32 [0xB9B980]` = 20.0): `FUN_00601FB0` adds the update's `dt` to
/// every loading slot's timer (`+0x1C`) and, once 20.0 ≤ it, `FUN_00602430` releases the slot.
pub const LOAD_TIMEOUT: f32 = 20.0;

/// Owner of a slot or wanted entry (`+0x20` of a slot; `+0x730 + 12·i` of a wanted entry).
pub const OWNER_WEAPON: u32 = 0;
/// Vehicle owner (Xbox `0x82361510`).
pub const OWNER_VEHICLE: u32 = 1;
/// Ambience owner.
pub const OWNER_AMBIENCE: u32 = 2;
/// Temp owner.
pub const OWNER_TEMP: u32 = 3;
/// Script owner: a `Sound.Load*` call. The unload pass never touches it (`0x82364D38` skips owner 4).
pub const OWNER_SCRIPT: u32 = 4;

/// `soundbank` m2 asset type hash (`0x9F8BCA10`).
pub const TYPE_SOUNDBANK: u32 = 0x9F8B_CA10;
/// `wavebank` m2 asset type hash (`0xF753F6D0`).
pub const TYPE_WAVEBANK: u32 = 0xF753_F6D0;

/// Bank kind — distinct m2 asset types (audio_code_map.md §7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BankKind {
    /// `soundbank` 0x9F8BCA10 — cue/metadata bank.
    Sound,
    /// `wavebank` 0xF753F6D0 — the PCM waves.
    Wave,
    /// A temp bank (`Sound.LoadTempBank`).
    Temp,
    /// An ambience bank (`Sound.RequestAmbienceBank`, `FUN_005E2FB0`): a wavebank, requested into the
    /// bank manager's ambience slot (X360 `0x82342D88`).
    Ambience,
}

impl BankKind {
    /// The m2 asset-type hash of the table this kind's request is answered with (the soundbank's
    /// sounddb of the same name comes with it, §11.2).
    pub fn type_hash(&self) -> u32 {
        match self {
            BankKind::Sound => TYPE_SOUNDBANK,
            BankKind::Wave => TYPE_WAVEBANK,
            BankKind::Temp => TYPE_SOUNDBANK,
            BankKind::Ambience => TYPE_WAVEBANK,
        }
    }

    /// The kind the slot of this kind's type is kept under: [`BankKind::Sound`] or [`BankKind::Wave`].
    pub fn slot_kind(&self) -> BankKind {
        match self {
            BankKind::Sound | BankKind::Temp => BankKind::Sound,
            BankKind::Wave | BankKind::Ambience => BankKind::Wave,
        }
    }

    /// The kind a wanted entry's type hash names (`0x82364E00` requests a soundbank or a wavebank); `None`
    /// for any other type.
    pub fn from_type_hash(type_hash: u32) -> Option<BankKind> {
        match type_hash {
            TYPE_SOUNDBANK => Some(BankKind::Sound),
            TYPE_WAVEBANK => Some(BankKind::Wave),
            _ => None,
        }
    }
}

/// Per-slot load state (`FUN_00601dd0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadState {
    /// Request queued, not yet submitted to streaming.
    Requested,
    /// Submitted; awaiting async completion (`FUN_00603110`).
    Loading,
    /// Resident.
    Loaded,
    /// Unload requested; awaiting release (`FUN_00602880`).
    Unloading,
}

/// A callback id the caller registers; fired when a batch completes (`LoadBankWithCallback`).
pub type CallbackId = u32;

/// A slot's identity: the bank's name hash and its asset type. The owner is a field of the slot, not part of the
/// key: retail finds a slot by name hash and type only (`0x6026F3`, `0x6026F7`), so a script's load and a weapon's
/// want of the same bank are one slot, and so are a wavebank asked for by script and as ambience. The manager
/// keys and reports a slot by [`BankKind::slot_kind`], whichever kind of the type a caller names.
pub type SlotKey = (u32, BankKind);

/// One bank slot.
#[derive(Clone, Debug)]
pub struct BankSlot {
    /// The bank's name text, for messages; the identity is the hash.
    pub name: String,
    /// `pandemic_hash_m2(name)`, or the hash a wanted entry named.
    pub hash: u32,
    pub kind: BankKind,
    /// The owner that made the request (`+0x20`): [`OWNER_SCRIPT`] for a `Sound.Load*` call, else a wanted
    /// entry's owner.
    pub owner: u32,
    pub state: LoadState,
    /// Seconds loading (`+0x1C`, [`LOAD_TIMEOUT`]).
    pub timer: f32,
    /// The request's place among all requests: banks are answered, and call back, in this order.
    seq: u64,
}

/// One wanted-bank entry (`{name hash, type hash, owner}`, `0x82364C10`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WantedBank {
    pub hash: u32,
    pub type_hash: u32,
    pub owner: u32,
}

/// Entries of the temporary-bank table (`+0x824`, `0xC` of 12 bytes).
pub const TEMP_SLOTS: usize = 0xC;

/// One temporary-bank entry (`{name hash, type hash, owner 3}`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TempBank {
    pub hash: u32,
    pub type_hash: u32,
}

/// Entries of the callback table (`+0x8B8`, `0x80` of 16 bytes).
pub const CALLBACK_SLOTS: usize = 0x80;

/// One queued callback (`{name hash, type hash, callback words}`): the bank it waits for and what to run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueuedCallback {
    pub hash: u32,
    pub type_hash: u32,
    pub id: CallbackId,
}

/// The callback table. Every load and unload call queues here; an entry whose hash is 0 is free.
#[derive(Clone, Debug)]
struct CallbackTable([Option<QueuedCallback>; CALLBACK_SLOTS]);

impl Default for CallbackTable {
    fn default() -> CallbackTable {
        CallbackTable([None; CALLBACK_SLOTS])
    }
}

/// The bank manager: the 65-slot load state machine, the 20-entry wanted table, the 12-entry temporary table and
/// the 128-entry callback table. A request is never refused for the number still loading (`0x6026C0` keeps no such count): the 64 in flight
/// is `MrxSoundBanks`' own limit, in Lua.
#[derive(Clone, Debug, Default)]
pub struct BankManager {
    slots: HashMap<SlotKey, BankSlot>,
    /// `+0x728`: a free entry is `None` (the exe's name hash 0).
    wanted: [Option<WantedBank>; WANTED_SLOTS],
    /// `+0x824`: a free entry is `None` (the exe's name hash 0).
    temp: [Option<TempBank>; TEMP_SLOTS],
    /// `+0x8B4`: temporary entries stored minus those removed, in one byte.
    temp_count: u8,
    /// `+0x724`: a temporary bank has been asked for and not yet given up. The update then runs
    /// [`temp_update`](Self::temp_update) instead of the wanted passes.
    temp_mode: bool,
    next_seq: u64,
    /// `+0x8B8`.
    callbacks: CallbackTable,
    /// `+0x10B8`: calls stored minus callbacks fired, in one byte.
    queued: u8,
}

impl BankManager {
    /// Empty manager.
    pub fn new() -> BankManager {
        BankManager::default()
    }

    /// `Sound.LoadSoundBank` / `LoadWaveBank` / `LoadBankWithCallback`: request a bank load for the script
    /// (owner 4). Nothing is unloaded to make room: with all 65 slots held a new bank gets no slot and only its
    /// callback is queued, to fire at the next drain. Returns whether a slot holds the bank or the callback is
    /// queued.
    pub fn load(&mut self, name: &str, kind: BankKind, callback: Option<CallbackId>) -> bool {
        self.request(name, pandemic_hash_m2(name), kind, callback, OWNER_SCRIPT)
    }

    /// `0x006026C0`, the request shared by the script loads and the load pass: a slot for `(hash, kind)`, whatever
    /// its owner. A held slot, in any state, keeps its state and owner and no second request is made: a slot this
    /// request made has its byte `+0x10` set until it is freed (`0x6027DC`), so a load of an unloading bank asks
    /// for nothing and its callback fires once the slot is gone. With no slot of the bank and none free, nothing is
    /// asked for (`0x60270E`). Every path queues the callback.
    fn request(&mut self, name: &str, hash: u32, kind: BankKind, callback: Option<CallbackId>, owner: u32) -> bool {
        let kind = kind.slot_kind();
        let key = (hash, kind);
        let queued = callback.is_some_and(|c| self.queue_callback(hash, kind.type_hash(), c));
        if self.slots.contains_key(&key) {
            return true;
        }
        if self.slots.len() >= BANK_SLOTS {
            return queued;
        }
        self.next_seq += 1;
        self.slots.insert(
            key,
            BankSlot {
                name: name.to_string(),
                hash,
                kind,
                owner,
                state: LoadState::Requested,
                timer: 0.0,
                seq: self.next_seq,
            },
        );
        true
    }

    /// `Sound.LoadTempBank` (`0x00602BD0`, body `0x028BE000`): store the bank in the first free temporary entry,
    /// queue the callback and enter the temporary mode, in which the update unloads every slot whose owner is
    /// neither script nor temp. The same bank asked twice takes two entries. With all 12 held, nothing happens:
    /// no entry, no callback. Returns whether an entry was taken.
    pub fn load_temp(&mut self, name: &str, kind: BankKind, callback: Option<CallbackId>) -> bool {
        self.load_temp_key(pandemic_hash_m2(name), kind, callback)
    }

    fn load_temp_key(&mut self, hash: u32, kind: BankKind, callback: Option<CallbackId>) -> bool {
        let type_hash = kind.type_hash();
        let Some(free) = self.temp.iter_mut().find(|e| e.is_none_or(|t| t.hash == 0)) else {
            return false;
        };
        *free = Some(TempBank { hash, type_hash });
        self.temp_count = self.temp_count.wrapping_add(1);
        if let Some(callback) = callback {
            self.queue_callback(hash, type_hash, callback);
        }
        if !self.temp_mode {
            // The exe's update in this mode also fades and stops the ambience (`[0x1175FA8]`, `0x606130`,
            // `0x6060E0`), holds the temporary loads until it has stopped, and leaves the mode once it has
            // started again. This manager has no such object: it behaves as with the ambience stopped.
            println!("[unported] 0x00606130");
        }
        self.temp_mode = true;
        true
    }

    /// `Sound.UnloadTempBank` (`0x00602CC0`, body `0x02933000`): free the first temporary entry of this bank and
    /// queue the callback. With no such entry, nothing happens, and no callback. Returns whether one was freed.
    pub fn unload_temp(&mut self, name: &str, kind: BankKind, callback: Option<CallbackId>) -> bool {
        self.unload_temp_key(pandemic_hash_m2(name), kind, callback)
    }

    fn unload_temp_key(&mut self, hash: u32, kind: BankKind, callback: Option<CallbackId>) -> bool {
        let entry = TempBank { hash, type_hash: kind.type_hash() };
        let Some(found) = self.temp.iter_mut().find(|e| **e == Some(entry)) else {
            return false;
        };
        *found = None;
        self.temp_count = self.temp_count.wrapping_sub(1);
        if let Some(callback) = callback {
            self.queue_callback(hash, entry.type_hash, callback);
        }
        true
    }

    /// Whether the manager is in the temporary mode (`+0x724`).
    pub fn temp_mode(&self) -> bool {
        self.temp_mode
    }

    /// The update's temporary branch (`0x00601E32`–`0x00601F7D`): every held slot whose owner is neither script
    /// nor temp is unloaded, whether or not its sounds are playing; then the temporary unload pass and, only when
    /// it found nothing to do, the temporary load pass. The mode ends when no temporary entry is left and the two
    /// passes did nothing.
    fn temp_update(&mut self) {
        for (hash, kind) in self.keys_where(|s| s.owner != OWNER_SCRIPT && s.owner != OWNER_TEMP) {
            self.unload_key(hash, kind, None);
        }
        let mut busy = self.temp_unload_pass();
        if busy == 0 {
            busy = self.temp_load_pass();
        }
        if self.temp_count == 0 && busy == 0 {
            self.temp_mode = false;
        }
    }

    /// `0x00602D50`: a temp slot that is unloading is counted; one no temporary entry names is unloaded and
    /// counted.
    fn temp_unload_pass(&mut self) -> usize {
        let mut count = 0;
        for (hash, kind) in self.keys_where(|s| s.owner == OWNER_TEMP) {
            let unloading = self.slot(&(hash, kind)).is_some_and(|s| s.state == LoadState::Unloading);
            let named = self.temp.contains(&Some(TempBank { hash, type_hash: kind.type_hash() }));
            if unloading {
                count += 1;
            } else if !named {
                self.unload_key(hash, kind, None);
                count += 1;
            }
        }
        count
    }

    /// `0x00602DF0`: each temporary entry with no temp slot of its bank is requested with owner temp. Returns the
    /// number requested.
    fn temp_load_pass(&mut self) -> usize {
        let mut count = 0;
        for entry in self.temp.into_iter().flatten() {
            let Some(kind) = BankKind::from_type_hash(entry.type_hash) else { continue };
            if self.owner_of(&(entry.hash, kind)) == Some(OWNER_TEMP) {
                continue;
            }
            let name = format!("0x{:08X}", entry.hash);
            self.request(&name, entry.hash, kind, None, OWNER_TEMP);
            count += 1;
        }
        count
    }

    /// The keys of the slots `wanted` picks, in key order.
    fn keys_where(&self, wanted: impl Fn(&BankSlot) -> bool) -> Vec<SlotKey> {
        let mut keys: Vec<SlotKey> = self.slots.iter().filter(|(_, s)| wanted(s)).map(|(key, _)| *key).collect();
        keys.sort();
        keys
    }

    /// `0x82364C10`: add a wanted entry. The same entry twice is a no-op; with no free entry the add is
    /// dropped. Returns whether the table now holds the entry.
    pub fn wanted_add(&mut self, hash: u32, type_hash: u32, owner: u32) -> bool {
        let entry = WantedBank { hash, type_hash, owner };
        if self.wanted.iter().any(|w| *w == Some(entry)) {
            return true;
        }
        match self.wanted.iter_mut().find(|w| w.is_none()) {
            Some(free) => {
                *free = Some(entry);
                true
            }
            None => false,
        }
    }

    /// `0x82364CA0`, PC `FUN_00602110`: clear every wanted entry of `owner`; each becomes free (hash 0, type 0, owner 4).
    pub fn wanted_clear_owner(&mut self, owner: u32) {
        for w in self.wanted.iter_mut() {
            if w.is_some_and(|e| e.owner == owner) {
                *w = None;
            }
        }
    }

    /// Whether the table holds exactly `(hash, type_hash, owner)`.
    pub fn wanted_contains(&self, hash: u32, type_hash: u32, owner: u32) -> bool {
        self.wanted.iter().any(|w| *w == Some(WantedBank { hash, type_hash, owner }))
    }

    /// The wanted entries in table order (free entries are skipped).
    pub fn wanted(&self) -> Vec<WantedBank> {
        self.wanted.iter().flatten().copied().collect()
    }

    /// `0x82364ED8`: a bank is loaded when its soundbank slot and its wavebank slot of that hash are both
    /// resident (state 3), whatever their owners.
    pub fn is_loaded_by_hash(&self, hash: u32) -> bool {
        let resident = |kind: BankKind| self.slots.iter().any(|((h, k), s)| *h == hash && *k == kind && s.state == LoadState::Loaded);
        resident(BankKind::Sound) && resident(BankKind::Wave)
    }

    /// The unload pass (`0x82364D38`): a slot whose owner is not script and that is already unloading is
    /// counted; one no wanted entry names (same hash, type and owner) is set to unloading and counted. Returns
    /// the count.
    fn unload_pass(&mut self) -> usize {
        let mut keys: Vec<SlotKey> = self.slots.keys().copied().collect();
        keys.sort();
        let mut count = 0;
        for key in keys {
            let (hash, kind, owner, state) = {
                let s = &self.slots[&key];
                (s.hash, s.kind, s.owner, s.state)
            };
            if owner == OWNER_SCRIPT {
                continue;
            }
            if state == LoadState::Unloading {
                count += 1;
                continue;
            }
            if !self.wanted_contains(hash, kind.type_hash(), owner) {
                self.unload_key(hash, kind, None);
                count += 1;
            }
        }
        count
    }

    /// The load pass (`0x82364E00`): each wanted entry with no slot of its hash and type is requested with its
    /// owner. A request the full slot table refuses waits for the next tick.
    fn load_pass(&mut self) {
        for entry in self.wanted() {
            let Some(kind) = BankKind::from_type_hash(entry.type_hash) else { continue };
            if self.slots.contains_key(&(entry.hash, kind)) {
                continue;
            }
            let name = format!("0x{:08X}", entry.hash);
            self.request(&name, entry.hash, kind, None, entry.owner);
        }
    }

    /// The `UpdateLoads` pass (`FUN_00601DD0`) over `dt` seconds: in the temporary mode its temporary branch,
    /// else the unload pass and (only when it returned 0) the load pass; then submitted requests start loading, and every loading slot's timer runs
    /// (`FUN_00601FB0`). A slot whose timer reaches [`LOAD_TIMEOUT`] is released, which lets its callbacks fire
    /// with no failure flag (`FUN_00602430`); a released slot of an owner other than script or temp clears
    /// its wanted entry (`FUN_823650C8`). Returns the released requests, for the host to report.
    pub fn tick(&mut self, dt: f32) -> Vec<(String, BankKind)> {
        if self.temp_mode {
            self.temp_update();
        } else if self.unload_pass() == 0 {
            self.load_pass();
        }
        let mut released = Vec::new();
        for (key, s) in self.slots.iter_mut() {
            match s.state {
                LoadState::Requested | LoadState::Loading => {
                    s.state = LoadState::Loading;
                    s.timer += dt;
                    if LOAD_TIMEOUT <= s.timer {
                        released.push(*key);
                    }
                }
                LoadState::Loaded | LoadState::Unloading => {}
            }
        }
        released.sort();
        let mut names = Vec::new();
        for key in &released {
            if let Some(s) = self.release_slot(key.0, key.1) {
                // `0x602470`–`0x60249F`: a temp slot gives up its temporary entry, any other owner but script its
                // wanted entry.
                if s.owner == OWNER_TEMP {
                    self.unload_temp_key(s.hash, s.kind, None);
                } else if s.owner != OWNER_SCRIPT {
                    self.wanted_clear_matching(s.hash, s.kind.type_hash(), s.owner);
                }
                names.push((s.name, s.kind));
            }
        }
        names
    }

    /// `FUN_823650C8`'s clear of one wanted entry, PC `FUN_006020D0`: the entry with this hash, type and owner becomes
    /// free (hash 0, type 0, owner 4).
    fn wanted_clear_matching(&mut self, hash: u32, type_hash: u32, owner: u32) {
        for w in self.wanted.iter_mut() {
            if w.is_some_and(|e| e.hash == hash && e.type_hash == type_hash && e.owner == owner) {
                *w = None;
            }
        }
    }

    /// The slots whose unload was asked for, in key order.
    pub fn unloading_keys(&self) -> Vec<SlotKey> {
        let mut out: Vec<SlotKey> =
            self.slots.iter().filter(|(_, s)| s.state == LoadState::Unloading).map(|(key, _)| *key).collect();
        out.sort();
        out
    }

    /// The slots asked for whose data has not come in, in the order they were asked for.
    pub fn pending_keys(&self) -> Vec<SlotKey> {
        let mut out: Vec<(u64, SlotKey)> = self
            .slots
            .iter()
            .filter(|(_, s)| matches!(s.state, LoadState::Requested | LoadState::Loading))
            .map(|(key, s)| (s.seq, *key))
            .collect();
        out.sort();
        out.into_iter().map(|(_, key)| key).collect()
    }

    /// The text name of a slot, for messages.
    pub fn name_of(&self, key: &SlotKey) -> Option<&str> {
        self.slot(key).map(|s| s.name.as_str())
    }

    /// The slot a caller's key names.
    fn slot(&self, key: &SlotKey) -> Option<&BankSlot> {
        self.slots.get(&(key.0, key.1.slot_kind()))
    }

    /// The owner of a held slot (`+0x20`), `None` when no slot of this hash and kind is held.
    pub fn owner_of(&self, key: &SlotKey) -> Option<u32> {
        self.slot(key).map(|s| s.owner)
    }

    /// Whether a slot of this hash and kind is held, whatever its owner or state.
    pub fn holds(&self, hash: u32, kind: BankKind) -> bool {
        self.slot(&(hash, kind)).is_some()
    }

    /// The banks asked for whose data has not come in, by name and kind, in name order.
    pub fn pending(&self) -> Vec<(String, BankKind)> {
        self.named(self.pending_keys())
    }

    /// The banks resident, by name and kind, in name order.
    pub fn loaded(&self) -> Vec<(String, BankKind)> {
        let mut keys: Vec<SlotKey> =
            self.slots.iter().filter(|(_, s)| s.state == LoadState::Loaded).map(|(key, _)| *key).collect();
        keys.sort();
        self.named(keys)
    }

    /// The banks whose unload was asked for, by name and kind, in name order.
    pub fn unloading(&self) -> Vec<(String, BankKind)> {
        self.named(self.unloading_keys())
    }

    fn named(&self, keys: Vec<SlotKey>) -> Vec<(String, BankKind)> {
        let mut out: Vec<(String, BankKind)> =
            keys.iter().filter_map(|key| self.slots.get(key).map(|s| (s.name.clone(), s.kind))).collect();
        out.sort();
        out
    }

    /// Async completion of the slot of this name and kind (the script's [`load`](Self::load) or a weapon's want,
    /// the same slot).
    pub fn complete_load(&mut self, name: &str, kind: BankKind) {
        self.complete_load_key(&(pandemic_hash_m2(name), kind));
    }

    /// Async completion (`FUN_00603110`): a `Loading` or `Requested` slot becomes `Loaded`.
    pub fn complete_load_key(&mut self, key: &SlotKey) {
        if let Some(s) = self.slots.get_mut(&(key.0, key.1.slot_kind())) {
            if s.state == LoadState::Loading || s.state == LoadState::Requested {
                s.state = LoadState::Loaded;
            }
        }
    }

    /// `FUN_00602E90`: queue a callback for the bank `(hash, type_hash)`. It goes into the first of the 128
    /// entries whose hash is 0; with none free the call is dropped (`0x602EAA`). Returns whether it was stored.
    pub fn queue_callback(&mut self, hash: u32, type_hash: u32, id: CallbackId) -> bool {
        let Some(free) = self.callbacks.0.iter_mut().find(|e| e.is_none_or(|c| c.hash == 0)) else {
            return false;
        };
        *free = Some(QueuedCallback { hash, type_hash, id });
        self.queued = self.queued.wrapping_add(1);
        true
    }

    /// `Sound.UnloadSoundBank`/`UnloadBankWithCallback`: [`unload_key`](Self::unload_key) of this name.
    pub fn unload(&mut self, name: &str, kind: BankKind, callback: Option<CallbackId>) -> bool {
        self.unload_key(pandemic_hash_m2(name), kind, callback)
    }

    /// `FUN_00602880`: unload the slot of this hash and kind, whatever its owner. A slot still loading (state 1)
    /// is freed at once (`0x602984`–`0x6029B2`); a resident one is set to unloading (state 4, `0x6029B8`) until
    /// its release; one already unloading is left. The callback is queued on every path, slot or not (`0x602E90`).
    /// Returns whether a slot was held.
    pub fn unload_key(&mut self, hash: u32, kind: BankKind, callback: Option<CallbackId>) -> bool {
        let kind = kind.slot_kind();
        let held = match self.slots.get_mut(&(hash, kind)) {
            Some(s) => {
                match s.state {
                    LoadState::Requested | LoadState::Loading => {
                        self.release_slot(hash, kind);
                    }
                    LoadState::Loaded => s.state = LoadState::Unloading,
                    LoadState::Unloading => {}
                }
                true
            }
            None => false,
        };
        if let Some(callback) = callback {
            self.queue_callback(hash, kind.type_hash(), callback);
        }
        held
    }

    /// `FUN_00602AC0`: free the slot of this hash and kind, as a slot goes back to the free state (the exe zeroes the
    /// slot's words and sets its owner to 4). The exe also takes one off the manager's byte `+5`, a count that the
    /// completion `0x6029E0` raises (`0x602A74`) and the request does not; the port keeps no such count. Returns the
    /// slot, `None` when no slot of this hash and kind is held.
    pub fn release_slot(&mut self, hash: u32, kind: BankKind) -> Option<BankSlot> {
        self.slots.remove(&(hash, kind.slot_kind()))
    }

    /// Release completion for an `Unloading` slot: removes it.
    pub fn complete_unload_key(&mut self, key: &SlotKey) {
        self.release_slot(key.0, key.1);
    }

    /// Is a bank resident, of any kind?
    pub fn is_loaded(&self, name: &str) -> bool {
        let hash = pandemic_hash_m2(name);
        self.slots.iter().any(|((h, _), s)| *h == hash && s.state == LoadState::Loaded)
    }

    /// Banks asked for whose data has not come in.
    pub fn outstanding(&self) -> usize {
        self.pending_keys().len()
    }

    /// Number of occupied slots.
    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// `0x602EF0`: take the callbacks that are due, in table order (the VM invokes their Lua closures). An
    /// entry is held while a slot of its bank's hash and type is held and not resident (state 3); with no such
    /// slot, or a resident one, it fires and its entry is free again. The count byte is tested as a signed byte
    /// (`cmp byte [+0x10B8],0; jle`), so nothing fires while it reads 0 or `0x80` and up.
    pub fn drain_callbacks(&mut self) -> Vec<CallbackId> {
        let mut due = Vec::new();
        if (self.queued as i8) <= 0 {
            return due;
        }
        for entry in self.callbacks.0.iter_mut() {
            let Some(c) = *entry else { continue };
            if c.hash == 0 {
                continue;
            }
            let waits = BankKind::from_type_hash(c.type_hash)
                .and_then(|kind| self.slots.get(&(c.hash, kind)))
                .is_some_and(|s| s.state != LoadState::Loaded);
            if !waits {
                due.push(c.id);
                *entry = None;
                self.queued = self.queued.wrapping_sub(1);
            }
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SB: u32 = TYPE_SOUNDBANK;
    const WB: u32 = TYPE_WAVEBANK;

    /// A request nothing answers stays loading until its timer reaches 20.0 s, then the slot is
    /// released and the callback fires (`FUN_00601FB0`, `FUN_00602430`).
    #[test]
    fn an_unanswered_request_is_released_after_twenty_seconds() {
        let mut m = BankManager::new();
        assert!(m.load("no_such_bank", BankKind::Sound, Some(7)));
        assert!(m.tick(0.0).is_empty(), "submitted: now loading");
        for _ in 0..159 {
            assert!(m.tick(0.125).is_empty());
        }
        assert!(m.drain_callbacks().is_empty());
        let released = m.tick(0.125);
        assert_eq!(released, vec![("no_such_bank".to_string(), BankKind::Sound)]);
        assert_eq!(m.drain_callbacks(), vec![7]);
        assert_eq!(m.slot_count(), 0);
        assert_eq!(m.outstanding(), 0);
    }

    /// Loading a bank that is loaded asks for nothing and fires the new callback on the next drain.
    #[test]
    fn loading_a_loaded_bank_fires_its_callback_without_a_request() {
        let mut m = BankManager::new();
        m.load("ui_hud", BankKind::Wave, Some(1));
        let key = (pandemic_hash_m2("ui_hud"), BankKind::Wave);
        m.complete_load_key(&key);
        assert_eq!(m.drain_callbacks(), vec![1]);
        assert!(m.load("ui_hud", BankKind::Wave, Some(2)));
        assert!(m.pending().is_empty());
        assert_eq!(m.drain_callbacks(), vec![2]);
    }

    /// The wanted table: a duplicate add is a no-op, a full table drops the add, and a clear frees the entries
    /// of its owner only (`0x82364C10`, `0x82364CA0`).
    #[test]
    fn wanted_add_is_idempotent_full_drops_and_clear_frees_one_owner() {
        let mut m = BankManager::new();
        assert!(m.wanted_add(0x11, SB, OWNER_WEAPON));
        assert!(m.wanted_add(0x11, SB, OWNER_WEAPON), "the same entry twice is a no-op");
        assert_eq!(m.wanted().len(), 1);
        for h in 0..(WANTED_SLOTS as u32 - 1) {
            assert!(m.wanted_add(0x100 + h, WB, OWNER_VEHICLE));
        }
        assert_eq!(m.wanted().len(), WANTED_SLOTS);
        assert!(!m.wanted_add(0x999, SB, OWNER_WEAPON), "no free entry: the add is dropped");
        m.wanted_clear_owner(OWNER_WEAPON);
        assert!(!m.wanted_contains(0x11, SB, OWNER_WEAPON));
        assert_eq!(m.wanted().len(), WANTED_SLOTS - 1, "the vehicle entries stay");
        assert!(m.wanted_add(0x999, SB, OWNER_WEAPON), "a cleared entry is free again");
    }

    /// The load pass requests each wanted bank with its owner; the second tick then changes nothing.
    #[test]
    fn the_load_pass_requests_each_wanted_bank_once() {
        let mut m = BankManager::new();
        m.wanted_add(0x2222, SB, OWNER_WEAPON);
        m.tick(0.0);
        assert_eq!(m.pending_keys(), vec![(0x2222, BankKind::Sound)]);
        assert_eq!(m.owner_of(&(0x2222, BankKind::Sound)), Some(OWNER_WEAPON));
        m.tick(0.0);
        assert_eq!(m.slot_count(), 1);
    }

    /// The load pass waits while a slot unloads: a weapon's bank that is no longer wanted starts unloading,
    /// and a wanted bank of another weapon is requested only after that unload completes (`0x82364E00` runs
    /// only when `0x82364D38` returned 0).
    #[test]
    fn the_load_pass_waits_while_a_slot_unloads() {
        let mut m = BankManager::new();
        m.wanted_add(0x3333, SB, OWNER_WEAPON);
        m.tick(0.0);
        m.complete_load_key(&(0x3333, BankKind::Sound));
        m.wanted_clear_owner(OWNER_WEAPON);
        m.wanted_add(0x4444, SB, OWNER_WEAPON);
        m.tick(0.0);
        assert_eq!(m.unloading_keys(), vec![(0x3333, BankKind::Sound)]);
        assert!(!m.holds(0x4444, BankKind::Sound), "the load pass waited");
        m.complete_unload_key(&(0x3333, BankKind::Sound));
        m.tick(0.0);
        assert_eq!(m.pending_keys(), vec![(0x4444, BankKind::Sound)]);
    }

    /// A script's slot is never unloaded by the pass, even when no wanted entry names it.
    #[test]
    fn the_unload_pass_never_touches_a_script_slot() {
        let mut m = BankManager::new();
        m.load("ui_hud", BankKind::Wave, None);
        m.complete_load_key(&(pandemic_hash_m2("ui_hud"), BankKind::Wave));
        m.tick(0.0);
        assert!(m.unloading_keys().is_empty());
        assert!(m.is_loaded("ui_hud"));
    }

    /// A script's bank that a weapon then wants is one slot: the owner stays 4 and the want requests nothing
    /// (`0x6026F3`, `0x6026F7`). Clearing the want leaves the bank loaded, since the unload pass skips owner 4.
    #[test]
    fn a_script_bank_a_weapon_wants_is_one_slot_with_owner_four() {
        let mut m = BankManager::new();
        let hash = pandemic_hash_m2("ui_hud");
        assert!(m.load("ui_hud", BankKind::Sound, None));
        m.complete_load_key(&(hash, BankKind::Sound));
        m.wanted_add(hash, SB, OWNER_WEAPON);
        m.tick(0.0);
        assert_eq!(m.slot_count(), 1);
        assert_eq!(m.owner_of(&(hash, BankKind::Sound)), Some(OWNER_SCRIPT));
        assert!(m.pending_keys().is_empty(), "the want requests no second slot");
        m.wanted_clear_owner(OWNER_WEAPON);
        m.tick(0.0);
        assert_eq!(m.slot_count(), 1);
        assert!(m.is_loaded("ui_hud"));
        assert!(m.unloading_keys().is_empty());
    }

    /// A weapon's want of a bank a script is still loading keeps the script's owner and state, and the
    /// script's callback still fires on completion.
    #[test]
    fn a_want_of_a_loading_script_bank_keeps_its_owner_and_callback() {
        let mut m = BankManager::new();
        let hash = pandemic_hash_m2("ui_hud");
        m.load("ui_hud", BankKind::Sound, Some(9));
        m.tick(0.0);
        m.wanted_add(hash, SB, OWNER_WEAPON);
        assert!(m.load("ui_hud", BankKind::Sound, Some(10)));
        m.tick(0.0);
        assert_eq!(m.owner_of(&(hash, BankKind::Sound)), Some(OWNER_SCRIPT));
        assert_eq!(m.pending_keys(), vec![(hash, BankKind::Sound)]);
        m.complete_load_key(&(hash, BankKind::Sound));
        assert_eq!(m.drain_callbacks(), vec![9, 10]);
    }

    /// A weapon slot's release by timeout clears its wanted entry, so the load pass does not ask again
    /// (`FUN_823650C8`).
    #[test]
    fn a_timed_out_weapon_want_is_cleared() {
        let mut m = BankManager::new();
        m.wanted_add(0x5555, SB, OWNER_WEAPON);
        m.tick(0.0);
        for _ in 0..160 {
            m.tick(0.125);
        }
        assert_eq!(m.slot_count(), 0);
        assert!(!m.wanted_contains(0x5555, SB, OWNER_WEAPON));
    }

    /// A wavebank asked for by script and as ambience is one slot, and unloading it under either name unloads it
    /// (`0x6026F3`, `0x6026F7`; the unload `0x602880` searches the same two words).
    #[test]
    fn ambience_and_wave_of_one_name_are_one_slot() {
        let mut m = BankManager::new();
        assert!(m.load("amb", BankKind::Wave, None));
        assert!(m.load("amb", BankKind::Ambience, None));
        assert_eq!(m.slot_count(), 1);
        m.complete_load("amb", BankKind::Ambience);
        assert_eq!(m.loaded(), vec![("amb".to_string(), BankKind::Wave)]);
        assert!(m.unload("amb", BankKind::Ambience, None));
        assert_eq!(m.unloading_keys(), vec![(pandemic_hash_m2("amb"), BankKind::Wave)]);
    }

    /// A temporary bank evicts every slot but the script's and its own, wanted or not; the wanted banks come back
    /// once the last temporary bank is gone (`0x601E32`–`0x601F7D`).
    #[test]
    fn a_temporary_bank_evicts_the_wanted_banks_until_it_is_given_up() {
        let mut m = BankManager::new();
        m.load("ui_hud", BankKind::Sound, None);
        m.complete_load("ui_hud", BankKind::Sound);
        m.wanted_add(0x7777, WB, OWNER_WEAPON);
        m.tick(0.0);
        m.complete_load_key(&(0x7777, BankKind::Wave));
        assert!(m.load_temp("vo_scene", BankKind::Sound, Some(3)));
        let temp = (pandemic_hash_m2("vo_scene"), BankKind::Sound);
        m.tick(0.0);
        assert_eq!(m.unloading_keys(), vec![(0x7777, BankKind::Wave)], "the weapon's bank leaves, still wanted");
        assert_eq!(m.owner_of(&temp), Some(OWNER_TEMP));
        assert!(m.drain_callbacks().is_empty(), "held while the temporary bank loads");
        m.complete_unload_key(&(0x7777, BankKind::Wave));
        m.complete_load_key(&temp);
        assert_eq!(m.drain_callbacks(), vec![3]);
        m.tick(0.0);
        assert!(!m.holds(0x7777, BankKind::Wave), "no wanted load in the temporary mode");
        assert!(m.holds(pandemic_hash_m2("ui_hud"), BankKind::Sound), "the script's bank stays");
        assert!(m.unload_temp("vo_scene", BankKind::Sound, None));
        m.tick(0.0);
        assert_eq!(m.unloading_keys(), vec![temp]);
        assert!(m.temp_mode());
        m.complete_unload_key(&temp);
        m.tick(0.0);
        assert!(!m.temp_mode());
        m.tick(0.0);
        assert_eq!(m.pending_keys(), vec![(0x7777, BankKind::Wave)]);
    }

    /// The 13th temporary bank and the unload of one not held do nothing and call nothing back.
    #[test]
    fn a_full_temporary_table_and_a_missing_entry_call_nothing_back() {
        let mut m = BankManager::new();
        for i in 0..TEMP_SLOTS {
            assert!(m.load_temp_key(0x100 + i as u32, BankKind::Sound, None));
        }
        assert!(!m.load_temp_key(0x200, BankKind::Sound, Some(1)));
        assert!(!m.unload_temp_key(0x200, BankKind::Sound, Some(2)));
        assert!(m.drain_callbacks().is_empty());
    }

    /// "Loaded" needs both the soundbank and the wavebank of the hash resident (`0x82364ED8`).
    #[test]
    fn loaded_by_hash_needs_both_tables() {
        let mut m = BankManager::new();
        m.wanted_add(0x6666, SB, OWNER_WEAPON);
        m.wanted_add(0x6666, WB, OWNER_WEAPON);
        m.tick(0.0);
        m.complete_load_key(&(0x6666, BankKind::Sound));
        assert!(!m.is_loaded_by_hash(0x6666));
        m.complete_load_key(&(0x6666, BankKind::Wave));
        assert!(m.is_loaded_by_hash(0x6666));
    }
}

/// Job `t_banks`: the bank manager's update, requests and temporary banks against the exe's own bytes
/// (`tests/fn_vectors/<va>.yaml` and `.vec`). Each test decodes the row's manager bytes into the port's manager, runs
/// the port's item and compares everything the port's manager holds with the decoding of the exe's output bytes.
#[cfg(test)]
mod fn_vectors_t_banks {
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        v
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The exe's manager as the port's: slots by their state word (0 free), the wanted and temporary entries and the
    /// callbacks by their hash word (0 free). Word B of a callback, the requested byte `+0x10` and byte `+5` have no
    /// port item.
    fn manager_of(mgr: &[u8]) -> BankManager {
        let mut port = BankManager::new();
        for i in 0..BANK_SLOTS {
            let at = 8 + 0x1C * i;
            let state = match word(mgr, at + 0xC) {
                0 => continue,
                1 => LoadState::Loading,
                3 => LoadState::Loaded,
                4 => LoadState::Unloading,
                other => panic!("slot {i}: state {other}"),
            };
            let (hash, type_hash) = (word(mgr, at), word(mgr, at + 4));
            let kind = BankKind::from_type_hash(type_hash).expect("a bank type");
            let timer = f32::from_bits(word(mgr, at + 0x14));
            let slot = BankSlot { name: String::new(), hash, kind, owner: word(mgr, at + 0x18), state, timer, seq: i as u64 };
            assert!(port.slots.insert((hash, kind), slot).is_none(), "slot {i}: the bank is held twice");
        }
        port.next_seq = BANK_SLOTS as u64;
        for (i, entry) in port.wanted.iter_mut().enumerate() {
            let at = 0x728 + 12 * i;
            let (hash, type_hash, owner) = (word(mgr, at), word(mgr, at + 4), word(mgr, at + 8));
            *entry = (hash != 0).then_some(WantedBank { hash, type_hash, owner });
        }
        for (i, entry) in port.temp.iter_mut().enumerate() {
            let at = 0x824 + 12 * i;
            let (hash, type_hash) = (word(mgr, at), word(mgr, at + 4));
            *entry = (hash != 0).then_some(TempBank { hash, type_hash });
        }
        port.temp_count = mgr[0x8B4];
        port.temp_mode = mgr[0x724] != 0;
        for (i, entry) in port.callbacks.0.iter_mut().enumerate() {
            let at = 0x8B8 + 16 * i;
            let (hash, type_hash, id) = (word(mgr, at), word(mgr, at + 4), word(mgr, at + 8));
            *entry = (hash != 0).then_some(QueuedCallback { hash, type_hash, id });
        }
        port.queued = mgr[0x10B8];
        port
    }

    /// Everything the port's manager holds that the exe's has a word for.
    #[derive(Debug, PartialEq)]
    struct State {
        /// `(hash, type, state, owner, timer bits of a loading slot)`, sorted.
        slots: Vec<(u32, u32, u32, u32, u32)>,
        wanted: Vec<Option<WantedBank>>,
        temp: Vec<Option<TempBank>>,
        temp_count: u8,
        temp_mode: bool,
        callbacks: Vec<Option<QueuedCallback>>,
        queued: u8,
    }

    fn state_of(m: &BankManager) -> State {
        let mut slots: Vec<_> = m
            .slots
            .values()
            .map(|s| {
                let (state, timer) = match s.state {
                    LoadState::Requested | LoadState::Loading => (1, s.timer.to_bits()),
                    LoadState::Loaded => (3, 0),
                    LoadState::Unloading => (4, 0),
                };
                (s.hash, s.kind.type_hash(), state, s.owner, timer)
            })
            .collect();
        slots.sort_unstable();
        State {
            slots,
            wanted: m.wanted.to_vec(),
            temp: m.temp.to_vec(),
            temp_count: m.temp_count,
            temp_mode: m.temp_mode,
            callbacks: m.callbacks.0.iter().map(|e| e.filter(|c| c.hash != 0)).collect(),
            queued: m.queued,
        }
    }

    /// The port's manager holds what the exe's does, and the exe wrote none of the bytes around byte `+5` (the one
    /// header byte it writes, with no port item).
    fn check(c: &Case, port: &BankManager) {
        let (input, out) = (&c.inputs[0], &c.outputs[0]);
        assert_eq!(state_of(port), state_of(&manager_of(out)), "case {}", c.index);
        assert_eq!((&input[..5], &input[6..8]), (&out[..5], &out[6..8]), "case {} the manager's header", c.index);
    }

    /// A call's callback words as the port's one id: none when both words are 0.
    fn callback_of(a: u32, b: u32) -> Option<CallbackId> {
        (a | b != 0).then_some(a)
    }

    /// `0x601DD0` with its passes, the timer and the drain: [`BankManager::tick`] then
    /// [`BankManager::drain_callbacks`].
    #[test]
    fn fn_00601dd0_update() {
        let v = load(include_str!("../tests/fn_vectors/00601dd0.vec"), "0x00601dd0");
        assert_eq!(v.cases.len(), 45);
        let (mut fired, mut mode_rows, mut left_mode) = (0, 0, 0);
        for c in &v.cases {
            let input = manager_of(&c.inputs[0]);
            let mut port = input.clone();
            port.tick(c.input_f32(1));
            let due = port.drain_callbacks();
            check(c, &port);

            // What fired is what the exe's table no longer holds.
            let exe = manager_of(&c.outputs[0]);
            let gone: Vec<CallbackId> = input
                .callbacks
                .0
                .iter()
                .zip(exe.callbacks.0.iter())
                .filter_map(|(before, after)| if after.is_none() { before.map(|c| c.id) } else { None })
                .collect();
            assert_eq!(due, gone, "case {} the callbacks that fired", c.index);
            fired += due.len();
            mode_rows += usize::from(input.temp_mode);
            left_mode += usize::from(input.temp_mode && !exe.temp_mode);
        }
        assert!(fired >= 8 && mode_rows >= 10 && left_mode >= 2, "fired {fired}, temporary rows {mode_rows}, left {left_mode}");
    }

    // OPEN 0x00601DD0: the ambience player `[0x1175FA8]`, which the port does not have. While its playing byte `+0x30` is
    // set on entering the temporary mode, the exe makes no temporary request that update, and its drain fires a
    // temporary load's callback before the bank has a slot; the port requests in the same update and holds the callback
    // until the bank is resident. With no temporary entry left the exe stays in the mode until the player has started
    // again; the port leaves it. The test below states the exe's answers and compares no port item.

    /// `0x601DD0` where the ambience player decides: the exe's side only.
    #[test]
    fn fn_00601dd0_ambience_rows_the_port_answers_otherwise() {
        let v = load(include_str!("../tests/fn_vectors/00601dd0_ambience.vec"), "0x00601dd0");
        assert_eq!(v.cases.len(), 2);
        for c in &v.cases {
            let (input, out) = (&c.inputs[0], &c.outputs[0]);
            assert_eq!((&input[..5], &input[6..8]), (&out[..5], &out[6..8]), "case {} the manager's header", c.index);
        }

        let entered = manager_of(&v.cases[0].outputs[0]);
        assert_eq!(state_of(&entered).slots, vec![(101, TYPE_SOUNDBANK, 4, OWNER_WEAPON, 0)], "evicted, nothing asked for");
        assert_eq!((entered.temp_mode, entered.temp_count, entered.queued), (true, 1, 0), "the callback has fired");
        assert!(entered.callbacks.0.iter().all(Option::is_none));

        let leaving = manager_of(&v.cases[1].outputs[0]);
        assert_eq!((leaving.temp_mode, leaving.temp_count, leaving.slots.len()), (true, 0, 0), "still in the mode");
    }

    /// `0x6026C0`: [`BankManager::request`]. A row makes a stream request exactly when the port makes a slot.
    #[test]
    fn fn_006026c0_request() {
        let v = load(include_str!("../tests/fn_vectors/006026c0.vec"), "0x006026c0");
        assert_eq!(v.cases.len(), 24);
        let mut new = 0;
        for c in &v.cases {
            let mut port = manager_of(&c.inputs[0]);
            let held = port.slot_count();
            let (callback, owner) = (callback_of(c.input_u32(1), c.input_u32(2)), c.input_u32(3));
            let (hash, type_hash) = (c.input_u32(4), c.input_u32(5));
            port.request("", hash, BankKind::from_type_hash(type_hash).expect("a bank type"), callback, owner);
            check(c, &port);
            let asked = word(&c.outputs[1], 0) != 0;
            assert_eq!(port.slot_count() > held, asked, "case {} asked for", c.index);
            new += usize::from(asked);
        }
        assert!(new >= 5 && new < v.cases.len(), "new slots {new}");
    }

    /// `0x6026C0` with all 65 slots held: no slot is freed, no request made, the callback queued. The exe's 65
    /// identical filled slots are 65 banks of the port's.
    #[test]
    fn fn_006026c0_full_request_with_no_free_slot() {
        let v = load(include_str!("../tests/fn_vectors/006026c0_full.vec"), "0x006026c0");
        assert_eq!(v.cases.len(), 2);
        for c in &v.cases {
            let (input, out) = (&c.inputs[0], &c.outputs[0]);
            let mut port = BankManager::new();
            for i in 0..BANK_SLOTS as u32 {
                assert!(port.request("", 0x1000 + i, BankKind::Wave, None, OWNER_SCRIPT), "case {} slot {i}", c.index);
            }
            assert_eq!(port.slot_count(), BANK_SLOTS, "case {} a full table", c.index);
            for (i, entry) in port.callbacks.0.iter_mut().enumerate() {
                let at = 0x8B8 + 16 * i;
                let (hash, type_hash, id) = (word(input, at), word(input, at + 4), word(input, at + 8));
                *entry = (hash != 0).then_some(QueuedCallback { hash, type_hash, id });
            }
            port.queued = input[0x10B8];
            let before = state_of(&port).slots;
            let (callback, owner) = (callback_of(c.input_u32(1), c.input_u32(2)), c.input_u32(3));
            let kind = BankKind::from_type_hash(c.input_u32(5)).expect("a bank type");
            assert!(port.request("", c.input_u32(4), kind, callback, owner), "case {} queued", c.index);
            assert_eq!(state_of(&port).slots, before, "case {} slots", c.index);
            assert_eq!(input[..0x8B8], out[..0x8B8], "case {} the exe writes no slot", c.index);
            assert_eq!(word(&c.outputs[1], 0), 0, "case {} no stream request", c.index);
            for (i, entry) in port.callbacks.0.iter().enumerate() {
                let at = 0x8B8 + 16 * i;
                let held = (word(out, at), word(out, at + 4), word(out, at + 8));
                assert_eq!(entry.map(|c| (c.hash, c.type_hash, c.id)), Some(held), "case {} entry {i}", c.index);
            }
            assert_eq!(port.queued, out[0x10B8], "case {} count", c.index);
        }
    }

    /// `0x602880`: [`BankManager::unload_key`].
    #[test]
    fn fn_00602880_unload() {
        let v = load(include_str!("../tests/fn_vectors/00602880.vec"), "0x00602880");
        assert_eq!(v.cases.len(), 21);
        let mut freed = 0;
        for c in &v.cases {
            let mut port = manager_of(&c.inputs[0]);
            let held = port.slot_count();
            let kind = BankKind::from_type_hash(c.input_u32(2)).expect("a bank type");
            port.unload_key(c.input_u32(1), kind, callback_of(c.input_u32(3), c.input_u32(4)));
            check(c, &port);
            freed += usize::from(port.slot_count() < held);
        }
        assert!(freed >= 1, "freed {freed}");
    }

    /// `0x602BD0`: [`BankManager::load_temp`] by hash. The entry's third word (owner 3) is written by the routine
    /// the spec stubs, and the port holds no such word: it is not compared.
    #[test]
    fn fn_00602bd0_load_temp() {
        let v = load(include_str!("../tests/fn_vectors/00602bd0.vec"), "0x00602bd0");
        assert_eq!(v.cases.len(), 21);
        let mut full = 0;
        for c in &v.cases {
            let mut port = manager_of(&c.inputs[0]);
            let kind = BankKind::from_type_hash(c.input_u32(4)).expect("a bank type");
            let took = port.load_temp_key(c.input_u32(1), kind, callback_of(c.input_u32(2), c.input_u32(3)));
            check(c, &port);
            assert_eq!(took, word(&c.outputs[1], 0) == 1, "case {} an entry was taken", c.index);
            full += usize::from(!took);
        }
        assert!(full >= 1, "full {full}");
    }

    /// `0x602CC0`: [`BankManager::unload_temp`] by hash.
    #[test]
    fn fn_00602cc0_unload_temp() {
        let v = load(include_str!("../tests/fn_vectors/00602cc0.vec"), "0x00602cc0");
        assert_eq!(v.cases.len(), 20);
        let mut missed = 0;
        for c in &v.cases {
            let mut port = manager_of(&c.inputs[0]);
            let kind = BankKind::from_type_hash(c.input_u32(2)).expect("a bank type");
            let freed = port.unload_temp_key(c.input_u32(1), kind, callback_of(c.input_u32(3), c.input_u32(4)));
            check(c, &port);
            missed += usize::from(!freed);
        }
        assert!(missed >= 2 && missed < v.cases.len(), "missed {missed}");
    }
}

/// Job `b_chunks`: the bank manager's small functions against the exe's own bytes (`mercs2_probe fn-vectors`; the specs
/// and vectors are `tests/fn_vectors/<va>.yaml` and `.vec`). Each test builds the port's manager from the row's input
/// words, calls the port's item and compares what the port holds with the exe's output words.
#[cfg(test)]
mod fn_vectors_b_chunks {
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        v
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The exe's wanted table (20 entries of `{hash, type, owner}` at `+0x728`) as the port holds it: an entry whose
    /// hash is 0 is free.
    fn wanted_of(mgr: &[u8]) -> [Option<WantedBank>; WANTED_SLOTS] {
        let mut table = [None; WANTED_SLOTS];
        for (i, entry) in table.iter_mut().enumerate() {
            let at = 0x728 + 12 * i;
            let (hash, type_hash, owner) = (word(mgr, at), word(mgr, at + 4), word(mgr, at + 8));
            *entry = (hash != 0).then_some(WantedBank { hash, type_hash, owner });
        }
        table
    }

    /// A wanted-table row: the port's table after the call equals the exe's output table, every byte outside the table
    /// is unchanged, and an entry the exe changed is the free entry `{0, 0, 4}`.
    fn check_wanted_row(c: &Case, port: &BankManager) -> usize {
        let (input, out) = (&c.inputs[0], &c.outputs[0]);
        assert_eq!(port.wanted, wanted_of(out), "case {} the wanted table", c.index);
        assert_eq!(input[..0x728], out[..0x728], "case {} bytes before the table", c.index);
        assert_eq!(input[0x728 + 240..], out[0x728 + 240..], "case {} bytes after the table", c.index);
        let mut cleared = 0;
        for i in 0..WANTED_SLOTS {
            let at = 0x728 + 12 * i;
            if input[at..at + 12] != out[at..at + 12] {
                assert_eq!((word(out, at), word(out, at + 4), word(out, at + 8)), (0, 0, OWNER_SCRIPT), "case {} entry {i}", c.index);
                cleared += 1;
            }
        }
        cleared
    }

    /// `0x6020D0`: [`BankManager::wanted_clear_matching`] with the owner in `esi`, the type in `edi` and the hash on the stack.
    #[test]
    fn fn_006020d0_wanted_clear_matching() {
        let v = load(include_str!("../tests/fn_vectors/006020d0.vec"), "0x006020d0");
        assert_eq!(v.cases.len(), 97);
        let (mut changed, mut untouched) = (0, 0);
        for c in &v.cases {
            let (owner, type_hash, hash) = (c.input_u32(1), c.input_u32(2), c.input_u32(3));
            let mut port = BankManager::new();
            port.wanted = wanted_of(&c.inputs[0]);
            port.wanted_clear_matching(hash, type_hash, owner);
            if check_wanted_row(c, &port) > 0 {
                changed += 1;
            } else {
                untouched += 1;
            }
        }
        assert!(changed > 20 && untouched > 20, "rows that clear: {changed}, rows that keep: {untouched}");
    }

    /// `0x602110`: [`BankManager::wanted_clear_owner`] with the owner in `edx`.
    #[test]
    fn fn_00602110_wanted_clear_owner() {
        let v = load(include_str!("../tests/fn_vectors/00602110.vec"), "0x00602110");
        assert_eq!(v.cases.len(), 94);
        let (mut changed, mut untouched) = (0, 0);
        for c in &v.cases {
            let mut port = BankManager::new();
            port.wanted = wanted_of(&c.inputs[0]);
            port.wanted_clear_owner(c.input_u32(1));
            if check_wanted_row(c, &port) > 0 {
                changed += 1;
            } else {
                untouched += 1;
            }
        }
        assert!(changed > 20 && untouched >= 2, "rows that clear: {changed}, rows that keep: {untouched}");
    }

    /// The exe's type words of the specs: the function compares a slot's type word for equality only, so the spec's small
    /// values stand for the two bank types the port keeps (1 the soundbank, 2 the wavebank).
    fn kind_of(type_word: u32) -> Option<BankKind> {
        match type_word {
            1 => Some(BankKind::Sound),
            2 => Some(BankKind::Wave),
            _ => None,
        }
    }

    // OPEN 0x00602AC0: the exe also takes one off the manager's byte `+5`, which the port has no item for, so no row
    // compares it with the port. The request `0x6026C0` does not write it, the completion `0x6029E0` adds one as it
    // marks a held slot resident (`0x602A74`), and `0x602AC0` (`0x602B2B`) and `0x602880` (`0x6029B2`) take one off.

    /// `0x602AC0`, the slot it frees: [`BankManager::release_slot`]. The manager's 65 slots (`+8`, 0x1C bytes: hash,
    /// type, +8, +0xC, byte, f32, owner at +0x18) become the port's slots; a slot of type 0 is free. The count byte at
    /// `+5` is checked in the exe's bytes only (see OPEN above).
    #[test]
    fn fn_00602ac0_release_slot() {
        let v = load(include_str!("../tests/fn_vectors/00602ac0.vec"), "0x00602ac0");
        assert_eq!(v.cases.len(), 41);
        let (mut released, mut kept) = (0, 0);
        for c in &v.cases {
            let (input, out) = (&c.inputs[0], &c.outputs[0]);
            let (hash, type_word) = (c.input_u32(1), c.input_u32(2));
            let mut port = BankManager::new();
            for i in 0..BANK_SLOTS {
                let at = 8 + 0x1C * i;
                let Some(kind) = kind_of(word(input, at + 4)) else {
                    assert_eq!(word(input, at), 0, "case {} slot {i}: a free slot has no hash", c.index);
                    continue;
                };
                let key = (word(input, at), kind);
                let slot = BankSlot {
                    name: String::new(),
                    hash: key.0,
                    kind,
                    owner: word(input, at + 0x18),
                    state: LoadState::Loaded,
                    timer: 0.0,
                    seq: i as u64,
                };
                assert!(port.slots.insert(key, slot).is_none(), "case {} slot {i}: the key is held twice", c.index);
            }
            let held_before = port.slot_count();
            let freed = port.release_slot(hash, kind_of(type_word).expect("a type of the spec"));

            // The slots the exe holds after the call are the port's, and every byte but the freed slot's and the count's is kept.
            let mut want = input.clone();
            for i in 0..BANK_SLOTS {
                let at = 8 + 0x1C * i;
                if word(input, at) == hash && word(input, at + 4) == type_word {
                    want[at..at + 0x18].fill(0);
                    want[at + 0x18..at + 0x1C].copy_from_slice(&4u32.to_le_bytes());
                    break;
                }
            }
            want[5] = input[5].wrapping_sub(u8::from(freed.is_some()));
            assert_eq!(*out, want, "case {} manager bytes", c.index);
            assert_eq!(port.slot_count(), held_before - usize::from(freed.is_some()), "case {} slot count", c.index);
            let exe_held = (0..BANK_SLOTS).filter(|i| word(out, 8 + 0x1C * i + 4) != 0).count();
            assert_eq!(port.slot_count(), exe_held, "case {} slots the exe holds", c.index);
            for i in 0..BANK_SLOTS {
                let at = 8 + 0x1C * i;
                let held = kind_of(word(out, at + 4)).is_some_and(|kind| port.holds(word(out, at), kind));
                assert_eq!(held, kind_of(word(out, at + 4)).is_some(), "case {} slot {i} held", c.index);
            }
            if freed.is_some() {
                released += 1;
            } else {
                kept += 1;
            }
        }
        assert!(released >= 5 && kept >= 5, "released {released}, kept {kept}");
    }

    /// The exe's callback table (128 entries of `{hash, type, A, B}` at `+0x8B8`) as the port holds it: the entries
    /// with a hash, each with its word A.
    fn callbacks_of(mgr: &[u8]) -> Vec<Option<QueuedCallback>> {
        (0..CALLBACK_SLOTS)
            .map(|i| {
                let at = 0x8B8 + 16 * i;
                let (hash, type_hash, id) = (word(mgr, at), word(mgr, at + 4), word(mgr, at + 8));
                (hash != 0).then_some(QueuedCallback { hash, type_hash, id })
            })
            .collect()
    }

    /// `0x602E90`: [`BankManager::queue_callback`]. The exe stores the call (hash, type, A, B) in the lowest free entry
    /// and counts it at `+0x10B8`, or writes nothing when none is free; the port's table and count equal the exe's. The
    /// port keeps one callback id for the word pair, so word B is checked in the exe's bytes only.
    #[test]
    fn fn_00602e90_queue_callback() {
        let v = load(include_str!("../tests/fn_vectors/00602e90.vec"), "0x00602e90");
        assert_eq!(v.cases.len(), 37);
        let (mut stored, mut full) = (0, 0);
        for c in &v.cases {
            let (input, out) = (&c.inputs[0], &c.outputs[0]);
            let (a, b, hash, type_word) = (c.input_u32(1), c.input_u32(2), c.input_u32(3), c.input_u32(4));
            let mut port = BankManager::new();
            for (entry, held) in port.callbacks.0.iter_mut().zip(callbacks_of(input)) {
                *entry = held;
            }
            port.queued = input[0x10B8];
            let kept = port.queue_callback(hash, type_word, a);

            let exe: Vec<Option<QueuedCallback>> = callbacks_of(out);
            let held: Vec<Option<QueuedCallback>> = port.callbacks.0.iter().map(|e| e.filter(|c| c.hash != 0)).collect();
            assert_eq!(held, exe, "case {} the callback table", c.index);
            assert_eq!(port.queued, out[0x10B8], "case {} the count byte", c.index);
            let mut want = input.clone();
            if let Some(i) = (0..CALLBACK_SLOTS).find(|i| word(input, 0x8B8 + 16 * i) == 0) {
                let at = 0x8B8 + 16 * i;
                for (k, w) in [hash, type_word, a, b].into_iter().enumerate() {
                    want[at + 4 * k..at + 4 * k + 4].copy_from_slice(&w.to_le_bytes());
                }
                want[0x10B8] = input[0x10B8].wrapping_add(1);
                assert!(kept, "case {} stored", c.index);
                stored += 1;
            } else {
                assert!(!kept, "case {} dropped", c.index);
                full += 1;
            }
            assert_eq!(*out, want, "case {} manager bytes", c.index);
        }
        assert!(stored >= 8 && full >= 1, "stored {stored}, full {full}");
    }
}
