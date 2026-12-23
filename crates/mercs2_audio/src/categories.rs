//! Sound categories: per-category volume/pitch, timed fades, and ref-counted master ducking.
//!
//! **Oracle (audio_code_map.md §5, luacd 08_audio_presentation §3):**
//! * `Sound.SetCategoryVolume/Pitch` shims `FUN_005e12f0`/`FUN_005e1390` → impl `FUN_00607960`: a
//!   **double-buffered pending list, max 10 applied per frame**.
//! * `Sound.FadeCategoryDown/Up` — timed category fades with enter/exit lengths
//!   (`MrxSoundCategories.SetFadeCategory(mode, cat, level, enter, exit)`).
//! * `Sound.SetMasterVolume` shim `FUN_005e4240` → `FUN_0082f590` → engine vcall `+0x4C`
//!   (`StartMasterFade`). Ducking (`DuckMasterVolume`/`UnduckMasterVolume`) is **ref-counted** in Lua
//!   (`MrxSoundCategories`).
//!
//! The named categories the game uses (`sfx`, `vo`, `music`, `chatter`, `non_ui`, …) are declared in
//! `MrxSoundBootstrap`. Here a category is keyed by its m2 name-hash so the surface is data-driven —
//! no hard-coded enum.

use std::collections::HashMap;

use mercs2_formats::hash::pandemic_hash_m2;

use crate::sounddb::{param_search, SoundDb};

/// Max category param changes applied per frame (`FUN_00607960` double-buffered pending list).
pub const MAX_CATEGORY_APPLIES_PER_FRAME: usize = 10;

/// A timed linear fade of a scalar (volume or pitch) toward a target.
#[derive(Clone, Copy, Debug)]
pub struct Fade {
    pub current: f32,
    pub target: f32,
    /// Seconds to traverse the full 0→1 range (rate is derived from this).
    pub length: f32,
}

impl Fade {
    fn stable(v: f32) -> Fade {
        Fade {
            current: v,
            target: v,
            length: 0.0,
        }
    }

    /// Retarget over `length` seconds (0 = snap).
    pub fn to(&mut self, target: f32, length: f32) {
        self.target = target;
        self.length = length.max(0.0);
        if self.length == 0.0 {
            self.current = target;
        }
    }

    /// Advance the fade by `dt` seconds.
    pub fn tick(&mut self, dt: f32) {
        if self.current == self.target {
            return;
        }
        if self.length <= 0.0 {
            self.current = self.target;
            return;
        }
        let step = dt / self.length; // fraction of the full range per tick
        if self.current < self.target {
            self.current = (self.current + step).min(self.target);
        } else {
            self.current = (self.current - step).max(self.target);
        }
    }
}

/// One category's live state.
#[derive(Clone, Copy, Debug)]
pub struct Category {
    pub volume: Fade,
    pub pitch: Fade,
}

impl Default for Category {
    fn default() -> Self {
        Category {
            volume: Fade::stable(1.0),
            pitch: Fade::stable(1.0),
        }
    }
}

/// A queued category change, applied ≤10/frame (`FUN_00607960`).
#[derive(Clone, Copy, Debug)]
enum PendingKind {
    Volume,
    Pitch,
}
#[derive(Clone, Copy, Debug)]
struct Pending {
    cat: u32,
    kind: PendingKind,
    target: f32,
    length: f32,
}

/// The category mixer state: master volume + duck ref-count + per-category fades.
#[derive(Clone, Debug)]
pub struct Categories {
    master: Fade,
    /// Ref-counted master duck (`DuckMasterVolume`/`UnduckMasterVolume`). While `> 0`, master is
    /// pulled toward `duck_level`.
    duck_refs: u32,
    duck_level: f32,
    cats: HashMap<u32, Category>,
    pending: Vec<Pending>,
}

impl Default for Categories {
    fn default() -> Self {
        Categories {
            master: Fade::stable(1.0),
            duck_refs: 0,
            duck_level: 0.0,
            cats: HashMap::new(),
            pending: Vec::new(),
        }
    }
}

impl Categories {
    /// Look up (creating on first use) a category by name-hash.
    fn entry(&mut self, cat: u32) -> &mut Category {
        self.cats.entry(cat).or_default()
    }

    /// `Sound.SetCategoryVolume` — queue a category volume change (applied ≤10/frame on [`tick`]).
    pub fn set_category_volume(&mut self, cat: u32, volume: f32, length: f32) {
        self.pending.push(Pending {
            cat,
            kind: PendingKind::Volume,
            target: volume,
            length,
        });
    }

    /// `Sound.SetCategoryPitch` — queue a category pitch change.
    pub fn set_category_pitch(&mut self, cat: u32, pitch: f32, length: f32) {
        self.pending.push(Pending {
            cat,
            kind: PendingKind::Pitch,
            target: pitch,
            length,
        });
    }

    /// `Sound.FadeCategoryDown` — fade a category's volume down to `level` over `length`.
    pub fn fade_category_down(&mut self, cat: u32, level: f32, length: f32) {
        self.entry(cat).volume.to(level, length);
    }

    /// `Sound.FadeCategoryUp` — restore a category's volume to `level` (usually 1.0) over `length`.
    pub fn fade_category_up(&mut self, cat: u32, level: f32, length: f32) {
        self.entry(cat).volume.to(level, length);
    }

    /// Current (post-fade) linear volume of a category (1.0 if never set).
    pub fn category_volume(&self, cat: u32) -> f32 {
        self.cats.get(&cat).map(|c| c.volume.current).unwrap_or(1.0)
    }

    /// Current pitch multiplier of a category.
    pub fn category_pitch(&self, cat: u32) -> f32 {
        self.cats.get(&cat).map(|c| c.pitch.current).unwrap_or(1.0)
    }

    /// `Sound.SetMasterVolume` → `StartMasterFade` (engine vcall `+0x4C`): fade master to `volume`.
    pub fn set_master_volume(&mut self, volume: f32, length: f32) {
        self.master.to(volume, length);
    }

    /// Current master volume (with any active duck folded in).
    pub fn master_volume(&self) -> f32 {
        self.master.current
    }

    /// `DuckMasterVolume(length)` — push a ref-counted master duck toward `duck_level` (default 0).
    pub fn duck_master(&mut self, level: f32, length: f32) {
        self.duck_refs += 1;
        self.duck_level = level;
        if self.duck_refs == 1 {
            self.master.to(level, length);
        }
    }

    /// `UnduckMasterVolume(length)` — pop a duck ref; restore to 1.0 when the last is released.
    pub fn unduck_master(&mut self, length: f32) {
        if self.duck_refs > 0 {
            self.duck_refs -= 1;
        }
        if self.duck_refs == 0 {
            self.master.to(1.0, length);
        }
    }

    /// Advance all fades and drain up to [`MAX_CATEGORY_APPLIES_PER_FRAME`] pending param changes.
    pub fn tick(&mut self, dt: f32) {
        // Apply ≤10 pending changes this frame; the rest wait (double-buffer, FUN_00607960).
        let n = self.pending.len().min(MAX_CATEGORY_APPLIES_PER_FRAME);
        for p in self.pending.drain(..n).collect::<Vec<_>>() {
            let c = self.entry(p.cat);
            match p.kind {
                PendingKind::Volume => c.volume.to(p.target, p.length),
                PendingKind::Pitch => c.pitch.to(p.target, p.length),
            }
        }
        self.master.tick(dt);
        for c in self.cats.values_mut() {
            c.volume.tick(dt);
            c.pitch.tick(dt);
        }
    }

    /// Effective linear gain for a voice in category `cat`: `master * category_volume`.
    pub fn effective_gain(&self, cat: u32) -> f32 {
        self.master_volume() * self.category_volume(cat)
    }
}

/// Hash a category name to its id (convenience for callers using names rather than pre-hashed ids).
pub fn category_id(name: &str) -> u32 {
    pandemic_hash_m2(name)
}

/// The constant at `0x00B9B664`: 1.0, the upper clamp of every category level and the pitch of an absent category.
const UNIT: f32 = 1.0;

/// Bytes of one category slot (`0x82E650` initialises one, `0x82F770` thirty-two).
pub const CATEGORY_SLOT_BYTES: usize = 0x2C;
/// Slots `0x82F770` initialises (`[slots + 4 + 0x2C * i]` and `[slots + 4 + 0x2C * (i + 16)]` for `i < 16`).
pub const CATEGORY_SLOT_COUNT: usize = 32;
/// Slots `0x82F280` searches for a record's link (the first sixteen).
pub const CATEGORY_SLOT_SEARCHED: usize = 16;
/// Entries one `0x607960` queue buffer holds; a full buffer drops the new entry.
pub const PENDING_BUFFER_CAPACITY: usize = 10;

/// An x87 `FLD m32` / `FSTP m32` round trip: a signalling NaN comes back as the quiet NaN with the same payload, every other
/// value unchanged.
fn x87_quiet(v: f32) -> f32 {
    if v.is_nan() {
        f32::from_bits(v.to_bits() | 0x0040_0000)
    } else {
        v
    }
}

/// `COMISS`-based clamp of `0x82F280`, `0x82F310`, `0x82F380` (`0x82F283..0x82F298`) and the pitch case of `0x6079C0`
/// (`0x607A62..0x607A74`): below 0 gives 0, above 1.0 (`0x00B9B664`) gives 1.0, a NaN passes through.
fn clamp_unit(level: f32) -> f32 {
    level.clamp(0.0, UNIT)
}

/// One 16-byte record of the category table (`[0x011763FC] + 8`): the category's state the volume and pitch getters read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CategoryRecord {
    /// `+0`: the parent record, a pointer to another record of the table in the exe, `None` for 0 (the root).
    pub parent: Option<usize>,
    /// `+4`: the record's volume.
    pub volume: f32,
    /// `+8`: the record's pitch.
    pub pitch: f32,
    /// `+0xC`: a word no function of this file reads.
    pub word3: u32,
}

/// `[0x00B97EEC]` = 0.01: the duration `0x8301E0` gives a fade it opens straight into the holding state.
const HELD_FADE_DURATION: f32 = 0.01;
/// `[0x00B929D8]` = 0.001: how close to its target a stepped value counts as arrived (`0x83013B`, `0x8301B3`).
const FADE_ARRIVED: f32 = 0.001;

/// Word indices of a [`CategorySlot`].
/// `+0`: the address of the linked record, 0 for a free slot.
const SLOT_LINK: usize = 0;
/// `+4`: the record's volume from before the fade.
const SLOT_SAVED_VOLUME: usize = 1;
/// `+8`: the record's pitch from before the fade.
const SLOT_SAVED_PITCH: usize = 2;
/// `+0xC`: the fade state, one of the `FADE_*` values.
const SLOT_STATE: usize = 3;
/// `+0x10`: what the slot fades: 0 the record's volume, anything else its pitch (`0x82EC40` sets 1 on slots 16..31).
const SLOT_KIND: usize = 4;
/// `+0x14`: how many fade requests hold the slot.
const SLOT_REFS: usize = 5;
/// `+0x18`: the value the running fade started from.
const SLOT_START: usize = 6;
/// `+0x1C`: the value the running fade goes to.
const SLOT_TARGET: usize = 7;
/// `+0x20`: the running fade's length in seconds.
const SLOT_DURATION: usize = 8;
/// `+0x24`: seconds of the running fade already stepped.
const SLOT_ELAPSED: usize = 9;
/// `+0x28`: the word `0x8301E0` takes in `esi`: the category guid of the request that took the slot.
const SLOT_GUID: usize = 10;

/// Slot state 0: going to the target.
const FADE_IN: u32 = 0;
/// Slot state 1: going back to the saved value.
const FADE_OUT: u32 = 1;
/// Slot state 2: free.
const FADE_IDLE: u32 = 2;
/// Slot state 3: arrived at the target and holding it.
const FADE_HELD: u32 = 3;

/// One 0x2C-byte category slot (`[slots + 4 + 0x2C * i]`), as words: `+0` the linked record's address, `+4` and `+8` the
/// record's saved volume and pitch, `+0xC` the state, `+0x10` volume or pitch, `+0x14` the holders, `+0x18` start, `+0x1C`
/// target, `+0x20` length, `+0x24` elapsed, `+0x28` the guid. Slots 0..16 fade volume, slots 16..32 pitch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CategorySlot {
    pub words: [u32; CATEGORY_SLOT_BYTES / 4],
}

impl CategorySlot {
    /// `0x0082E650` (`ecx` = the slot): `+0 = 0`, `+4 = 1.0` (`0x00B9B664`), `+0xC = 2`, `+0x10 = 0`, `+0x14 = 0`,
    /// `+0x28 = 0`; the other words are left alone.
    pub fn init(&mut self) {
        self.words[0] = 0;
        self.words[1] = UNIT.to_bits();
        self.words[3] = 2;
        self.words[4] = 0;
        self.words[5] = 0;
        self.words[10] = 0;
    }
}

/// The category part of the Pal machine (`[0x011763FC]`): `+4` the slots object, `+8` the record array with its count at
/// `+0xC`, `+0x10` the sound database whose category keys the records follow.
#[derive(Clone, Debug, PartialEq)]
pub struct CategoryTable {
    /// `+0x10`: the category keys of the sound database (`0x83C570` searches `[db + [db + 0x14]]`, 8-byte entries, count
    /// the `u16` at `db + 0xA`; the key is the entry's first word): [`SoundDb::categories`]' `category` words, the table
    /// [`SoundDb::parse`] reads at `+0xA` and `+0x14`; `None` for a null pointer.
    pub db: Option<Vec<u32>>,
    /// Which loaded table `+0x10` points into, by its bank hash ([`SoundDb::remove_table`]'s key); `None` with no database.
    pub db_table: Option<u32>,
    /// `+8`: the record array; `records[i]` sits at `record_base + 16 * i`. A slot's link is followed into it without
    /// reading [`Self::count`].
    pub records: Vec<CategoryRecord>,
    /// `+0xC`: the record count, read by the guid lookup and by `0x82F770`.
    pub count: usize,
    /// `+8`: the address of the first record, the value a slot's `+0` holds for record 0.
    pub record_base: u32,
    /// `+4`: the slots object's slots, from `+4`.
    pub slots: Vec<CategorySlot>,
}

impl CategoryTable {
    /// The record the guid names: `0x83C570`'s index (`param_search`, the same search over the key words; `0xFFFF` when
    /// absent) when the database exists and the index is below the record count (`0x606940..0x606965`).
    pub fn find_record(&self, guid: u32) -> Option<usize> {
        let keys = self.db.as_ref()?;
        let index = usize::from(param_search(keys, guid).unwrap_or(0xFFFF));
        (index < self.count && index < self.records.len()).then_some(index)
    }

    /// The product of `field` over the record `start` and its ancestors, the root first (`0x836940` / `0x836960`: each level
    /// multiplies its parent's product by its own word, in x87 double precision).
    fn ancestry_product(&self, start: usize, field: fn(&CategoryRecord) -> f32) -> f64 {
        let mut chain = Vec::new();
        let mut at = Some(start);
        while let Some(i) = at {
            let Some(record) = self.records.get(i) else { break };
            if chain.len() > self.records.len() {
                break;
            }
            chain.push(f64::from(field(record)));
            at = record.parent;
        }
        chain.into_iter().rev().reduce(|up, own| up * own).unwrap_or(f64::from(UNIT))
    }

    fn combined(&self, record: &CategoryRecord, field: fn(&CategoryRecord) -> f32) -> f32 {
        match record.parent {
            Some(parent) => (self.ancestry_product(parent, field) * f64::from(field(record))) as f32,
            None => field(record),
        }
    }

    /// `0x00606940` (`ecx` = the guid, result in `xmm0`): the record's volume times its ancestors' (`0x836940`); 0.0 when the
    /// guid names no record.
    pub fn volume_of(&self, guid: u32) -> f32 {
        match self.find_record(guid) {
            Some(i) => self.combined(&self.records[i], |r| r.volume),
            None => 0.0,
        }
    }

    /// `0x00606990` (`ecx` = the guid, result in `xmm0`): the record's pitch times its ancestors' (`0x836960`); 1.0
    /// (`0x00B9B664`) when the guid names no record.
    pub fn pitch_of(&self, guid: u32) -> f32 {
        match self.find_record(guid) {
            Some(i) => self.combined(&self.records[i], |r| r.pitch),
            None => UNIT,
        }
    }

    /// `0x006069F0` (`ecx` = the guid, `[esp+4]` = `length`, `ret 4`), `Sound.FadeCategoryUp`: releases the named record's
    /// volume fade over `length` seconds ([`Self::release_record_volume`]).
    pub fn category_fade_up(&mut self, guid: u32, length: f32) {
        if let Some(i) = self.find_record(guid) {
            self.release_record_volume(i, x87_quiet(length));
        }
    }

    /// `0x00606A30` (`ecx` = the guid, `[esp+4]` = `length`, `ret 4`), `Sound.PitchCategoryDeactivate`: as `0x6069F0` with
    /// the pitch fade ([`Self::release_record_pitch`]).
    pub fn pitch_category_deactivate(&mut self, guid: u32, length: f32) {
        if let Some(i) = self.find_record(guid) {
            self.release_record_pitch(i, x87_quiet(length));
        }
    }

    /// `0x0082F280` (`eax` = the machine, `ecx` = the guid, `xmm0` = `level`): the level clamped to [0, 1]; for a named record,
    /// a slot among the first sixteen whose `+0` is the record's address takes the level through `0x8303C0`, and otherwise
    /// the record's volume is the level.
    pub fn set_volume(&mut self, guid: u32, level: f32) {
        let level = clamp_unit(level);
        let Some(i) = self.find_record(guid) else { return };
        let address = self.record_address(i);
        let linked = self.slots.iter().take(CATEGORY_SLOT_SEARCHED).position(|s| s.words[SLOT_LINK] == address);
        match linked {
            Some(slot) => self.set_slot_level(slot, level),
            None => self.records[i].volume = level,
        }
    }

    /// `0x0082F310` (`eax` = the guid, `esi` = the machine, `[esp+4]` = `level`, `[esp+8]` = `length`, `ret 8`),
    /// `Sound.FadeCategoryDown`: the level clamped to [0, 1]; for a named record, a volume fade to it
    /// ([`Self::fade_record_volume`]).
    pub fn category_fade_down(&mut self, guid: u32, level: f32, length: f32) {
        let level = clamp_unit(level);
        if let Some(i) = self.find_record(guid) {
            self.fade_record_volume(i, guid, x87_quiet(level), x87_quiet(length));
        }
    }

    /// `0x0082F380` (registers and stack as `0x82F310`), `Sound.PitchCategoryActivate`: as `0x82F310` with the pitch fade
    /// ([`Self::fade_record_pitch`]).
    pub fn pitch_category_activate(&mut self, guid: u32, level: f32, length: f32) {
        let level = clamp_unit(level);
        if let Some(i) = self.find_record(guid) {
            self.fade_record_pitch(i, guid, x87_quiet(level), x87_quiet(length));
        }
    }

    /// The exe's address of record `record`.
    fn record_address(&self, record: usize) -> u32 {
        self.record_base.wrapping_add(16 * record as u32)
    }

    /// The record of the array whose address is `address`.
    fn record_at(&self, address: u32) -> Option<usize> {
        let offset = address.wrapping_sub(self.record_base);
        let index = (offset / 16) as usize;
        (offset.is_multiple_of(16) && index < self.records.len()).then_some(index)
    }

    /// The record field a slot of kind `kind` fades: the volume (`+4`) for 0, the pitch (`+8`) otherwise.
    fn faded(record: &mut CategoryRecord, kind: u32) -> &mut f32 {
        if kind == 0 {
            &mut record.volume
        } else {
            &mut record.pitch
        }
    }

    /// The slot of the sixteen from `bank` that fades `record`, or else the first free one of them (`0x0082FA84..0x0082FAB9`).
    fn slot_for(&self, bank: usize, record: usize) -> Option<usize> {
        let address = self.record_address(record);
        let bank = self.slots.iter().enumerate().skip(bank).take(CATEGORY_SLOT_SEARCHED);
        let holds = |word: u32| bank.clone().find(|(_, s)| s.words[SLOT_LINK] == word).map(|(at, _)| at);
        holds(address).or_else(|| holds(0))
    }

    /// `0x0082FA80` (`ecx` = the record, `edi` = the slots object, `[esp+4]` = `guid`, `level`, `length`, `ret 0xC`): the
    /// record's volume slot, or a free one of the first sixteen, takes the fade (`0x8301E0`); with none, nothing.
    pub fn fade_record_volume(&mut self, record: usize, guid: u32, level: f32, length: f32) {
        if let Some(slot) = self.slot_for(0, record) {
            self.fade_slot(slot, record, guid, x87_quiet(level), x87_quiet(length));
        }
    }

    /// `0x0082FB30` (arguments as `0x82FA80`): the same among the second sixteen slots, the pitch bank (`slots + 0x2C4`).
    pub fn fade_record_pitch(&mut self, record: usize, guid: u32, level: f32, length: f32) {
        if let Some(slot) = self.slot_for(CATEGORY_SLOT_SEARCHED, record) {
            self.fade_slot(slot, record, guid, x87_quiet(level), x87_quiet(length));
        }
    }

    /// `0x008301E0` (`eax` = the slot, `ecx` = the record, `esi` = `guid`, `[esp+4]` = `level`, `[esp+8]` = `length`,
    /// `ret 8`): one request on a slot, by the slot's state. Going in (0): a level at or below the target replaces the target.
    /// Releasing (1): a level below the record's value starts a fade to it, any other holds the value where it is (state 3).
    /// Free (2): the slot links the record and saves its volume and pitch; a level below the value starts a fade to it, any
    /// other holds the value (target the value, length 0.01, elapsed `length`). Holding (3): a level below the record's value
    /// starts a fade from the linked record's value. Each of these counts one more holder; a state above 3 does nothing.
    pub fn fade_slot(&mut self, slot: usize, record: usize, guid: u32, level: f32, length: f32) {
        let address = self.record_address(record);
        let Some(&CategorySlot { mut words }) = self.slots.get(slot) else { return };
        let Some(own) = self.records.get_mut(record) else { return };
        let kind = words[SLOT_KIND];
        let current = *Self::faded(own, kind);
        // The value a new fade to `level` starts from, when this request starts one.
        let from = match words[SLOT_STATE] {
            FADE_IN => {
                // A NaN on either side is not above, so it replaces the target (`JA` at 0x8301FD).
                let above = level > f32::from_bits(words[SLOT_TARGET]);
                if !above {
                    words[SLOT_TARGET] = level.to_bits();
                }
                None
            }
            FADE_OUT => {
                let above = current > level;
                if !above {
                    words[SLOT_STATE] = FADE_HELD;
                }
                above.then_some(current)
            }
            FADE_IDLE => {
                let (volume, pitch) = (x87_quiet(own.volume), own.pitch);
                words[SLOT_LINK] = address;
                words[SLOT_GUID] = guid;
                words[SLOT_SAVED_VOLUME] = volume.to_bits();
                if current > level {
                    words[SLOT_SAVED_PITCH] = pitch.to_bits();
                    Some(if kind == 0 { volume } else { pitch })
                } else {
                    words[SLOT_SAVED_PITCH] = x87_quiet(pitch).to_bits();
                    words[SLOT_TARGET] = if kind == 0 { words[SLOT_SAVED_VOLUME] } else { words[SLOT_SAVED_PITCH] };
                    words[SLOT_DURATION] = HELD_FADE_DURATION.to_bits();
                    words[SLOT_STATE] = FADE_HELD;
                    words[SLOT_ELAPSED] = length.to_bits();
                    None
                }
            }
            FADE_HELD => {
                if current > level {
                    let linked = self.record_at(words[SLOT_LINK]);
                    linked.map(|i| *Self::faded(&mut self.records[i], kind))
                } else {
                    None
                }
            }
            _ => return,
        };
        if let Some(from) = from {
            words[SLOT_START] = from.to_bits();
            words[SLOT_DURATION] = length.to_bits();
            words[SLOT_TARGET] = level.to_bits();
            words[SLOT_STATE] = FADE_IN;
            words[SLOT_ELAPSED] = 0;
        }
        words[SLOT_REFS] = words[SLOT_REFS].wrapping_add(1);
        self.slots[slot].words = words;
    }

    /// `0x00830350` (`eax` = the slot, `[esp+4]` = `length`, `ret 4`): one holder fewer. When the slot is not already releasing
    /// and no holder is left (signed count), a fade over `length` from the linked record's value back to the saved one starts.
    pub fn release_slot(&mut self, slot: usize, length: f32) {
        let Some(&CategorySlot { mut words }) = self.slots.get(slot) else { return };
        words[SLOT_REFS] = words[SLOT_REFS].wrapping_sub(1);
        if words[SLOT_STATE] != FADE_OUT && words[SLOT_REFS] as i32 <= 0 {
            let kind = words[SLOT_KIND];
            words[SLOT_TARGET] = if kind == 0 { words[SLOT_SAVED_VOLUME] } else { words[SLOT_SAVED_PITCH] };
            words[SLOT_ELAPSED] = 0;
            words[SLOT_DURATION] = length.to_bits();
            if let Some(i) = self.record_at(words[SLOT_LINK]) {
                words[SLOT_START] = Self::faded(&mut self.records[i], kind).to_bits();
            }
            words[SLOT_STATE] = FADE_OUT;
        }
        self.slots[slot].words = words;
    }

    /// The first of the sixteen slots from `bank` linked to `record`.
    fn linked_slot(&self, bank: usize, record: usize) -> Option<usize> {
        let address = self.record_address(record);
        (bank..bank + CATEGORY_SLOT_SEARCHED).find(|&at| self.slots.get(at).is_some_and(|s| s.words[SLOT_LINK] == address))
    }

    /// `0x0082FAF0` (`edx` = the slots object, `esi` = the record, `[esp+4]` = `length`, `ret 4`): releases the record's slot
    /// among the first sixteen (`0x830350`); with none, nothing.
    pub fn release_record_volume(&mut self, record: usize, length: f32) {
        if let Some(slot) = self.linked_slot(0, record) {
            self.release_slot(slot, x87_quiet(length));
        }
    }

    /// `0x0082FBB0` (registers as `0x82FAF0`): the same among the second sixteen slots, the pitch bank.
    pub fn release_record_pitch(&mut self, record: usize, length: f32) {
        if let Some(slot) = self.linked_slot(CATEGORY_SLOT_SEARCHED, record) {
            self.release_slot(slot, x87_quiet(length));
        }
    }

    /// `0x0082FBF0` (`eax` = the slots object, `[esp+4]` = `restore`, `ret 4`): every one of the 32 slots, `i` then `i + 16`,
    /// becomes free (`+0 = 0`, `+4 = 1.0`, `+8 = 1.0`, `+0xC = 2`, `+0x14 = 0`); with `restore`, a linked record first gets
    /// its saved volume or pitch back.
    pub fn restore_slots(&mut self, restore: bool) {
        for i in 0..CATEGORY_SLOT_COUNT / 2 {
            for at in [i, i + CATEGORY_SLOT_COUNT / 2] {
                let Some(&CategorySlot { mut words }) = self.slots.get(at) else { continue };
                if restore && words[SLOT_LINK] != 0 {
                    if let Some(record) = self.record_at(words[SLOT_LINK]) {
                        let kind = words[SLOT_KIND];
                        let saved = if kind == 0 { words[SLOT_SAVED_VOLUME] } else { words[SLOT_SAVED_PITCH] };
                        *Self::faded(&mut self.records[record], kind) = x87_quiet(f32::from_bits(saved));
                    }
                }
                words[SLOT_LINK] = 0;
                words[SLOT_SAVED_VOLUME] = UNIT.to_bits();
                words[SLOT_SAVED_PITCH] = UNIT.to_bits();
                words[SLOT_STATE] = FADE_IDLE;
                words[SLOT_REFS] = 0;
                self.slots[at].words = words;
            }
        }
    }

    /// `0x008303C0` (`eax` = the slot, `xmm0` = `level`), the tail call of `0x82F280`: a set level on a record with a volume
    /// slot. When the record's volume times its ancestors' is above `level` and the slot is releasing or holding, or is going
    /// in to a target above `level`, the record's volume becomes `level` and the slot is freed; otherwise `level` becomes the
    /// saved volume.
    pub fn set_slot_level(&mut self, slot: usize, level: f32) {
        let Some(&CategorySlot { mut words }) = self.slots.get(slot) else { return };
        let Some(i) = self.record_at(words[SLOT_LINK]) else { return };
        let current = self.combined(&self.records[i], |r| r.volume);
        let takes_over = current > level
            && match words[SLOT_STATE] {
                FADE_OUT | FADE_HELD => true,
                FADE_IN => f32::from_bits(words[SLOT_TARGET]) > level,
                _ => false,
            };
        if takes_over {
            self.records[i].volume = level;
            words[SLOT_STATE] = FADE_IDLE;
            words[SLOT_LINK] = 0;
            words[SLOT_REFS] = 0;
        } else {
            words[SLOT_SAVED_VOLUME] = level.to_bits();
        }
        self.slots[slot].words = words;
    }

    /// `0x008300A0` (`eax` = the slot, `[esp+4]` = `dt`, `ret 4`): one step of a slot going in (state 0) or releasing (state
    /// 1); any other state does nothing. The value is linear from the start over the length, at the elapsed time from before
    /// this step, which then grows by `dt`. Going in, it is held at or above the target and at or below 1.0, and the slot
    /// holds (state 3) once within 0.001 of the target. Releasing, it is held between 0 and the saved value, and the slot is
    /// freed once within 0.001 of the target. The value is written to the linked record. A length of 0 at elapsed 0 makes the
    /// value a NaN for that step.
    pub fn step_slot(&mut self, slot: usize, dt: f32) {
        let Some(&CategorySlot { mut words }) = self.slots.get(slot) else { return };
        let state = words[SLOT_STATE];
        if state != FADE_IN && state != FADE_OUT {
            return;
        }
        let Some(record) = self.record_at(words[SLOT_LINK]) else { return };
        let word = |at: usize| f32::from_bits(words[at]);
        let kind = words[SLOT_KIND];
        let goal = match state {
            FADE_IN => word(SLOT_TARGET),
            _ if kind == 0 => word(SLOT_SAVED_VOLUME),
            _ => word(SLOT_SAVED_PITCH),
        };
        let (start, elapsed, target) = (word(SLOT_START), word(SLOT_ELAPSED), word(SLOT_TARGET));
        let mut value = (goal - start) / word(SLOT_DURATION) * elapsed;
        words[SLOT_ELAPSED] = (elapsed + dt).to_bits();
        value += start;
        if state == FADE_IN {
            if goal > value {
                value = goal;
            } else if value > UNIT {
                value = UNIT;
            }
        } else if 0.0 > value {
            value = 0.0;
        } else if value > goal {
            value = goal;
        }
        *Self::faded(&mut self.records[record], kind) = value;
        if (target - value).abs() <= FADE_ARRIVED {
            if state == FADE_IN {
                words[SLOT_STATE] = FADE_HELD;
            } else {
                words[SLOT_STATE] = FADE_IDLE;
                words[SLOT_LINK] = 0;
            }
        }
        self.slots[slot].words = words;
    }

    /// `0x0082FA40` (`eax` = the slots object, `[esp+4]` = `dt`, `ret 4`): steps every slot, `i` then `i + 16` for `i < 16`.
    /// The machine's per-frame update `0x82EE60` calls it (`0x82F09F`).
    pub fn step_fades(&mut self, dt: f32) {
        let dt = x87_quiet(dt);
        for i in 0..CATEGORY_SLOT_COUNT / 2 {
            self.step_slot(i, dt);
            self.step_slot(i + CATEGORY_SLOT_COUNT / 2, dt);
        }
    }

    /// `0x0082F770` (`eax` = the machine): `0x835DA0` removes the table `table_hash` from `catalog` ([`SoundDb::remove_table`]);
    /// when it removed one and the record count is 0, every slot of the two banks (`i` and `i + 16` for `i < 16`) gets
    /// `+0 = 0`, `+4 = 1.0`, `+8 = 1.0`, `+0xC = 2`, `+0x14 = 0`. When the removed table is the category database,
    /// `0x835DA0` also frees the record array, sets the record count (`+0xC`) to 0 and clears the database pointer (`+0x10`)
    /// (`0x835DCD..0x835DE8`).
    pub fn reset_slots(&mut self, catalog: &mut SoundDb, table_hash: u32) {
        if !catalog.remove_table(table_hash) {
            return;
        }
        if self.db_table == Some(table_hash) {
            self.records.clear();
            self.count = 0;
            self.db = None;
            self.db_table = None;
        }
        if self.count != 0 {
            return;
        }
        for i in 0..CATEGORY_SLOT_COUNT / 2 {
            for at in [i, i + CATEGORY_SLOT_COUNT / 2] {
                if let Some(slot) = self.slots.get_mut(at) {
                    slot.words[0] = 0;
                    slot.words[1] = UNIT.to_bits();
                    slot.words[2] = UNIT.to_bits();
                    slot.words[3] = 2;
                    slot.words[5] = 0;
                }
            }
        }
    }

    /// The pitch case of `0x006079C0` (`0x607A5D..0x607A96`): the pitch clamped to [0, 1] becomes the named record's pitch.
    pub fn set_pitch(&mut self, guid: u32, pitch: f32) {
        let pitch = clamp_unit(pitch);
        if let Some(i) = self.find_record(guid) {
            self.records[i].pitch = pitch;
        }
    }

    /// The per-entry block of `0x006079C0` (`0x6079F0..0x607AC6`; `edi` = the queue's owner, `ebx` = the entry's offset): one
    /// queued entry, by its kind word: 0 restore every slot (`0x82FBF0` with 1), 1 `set_volume` (`xmm0` = the entry's `+8`),
    /// 2 `category_fade_up` (`+0xC`), 3 and 5 `category_fade_down` / `pitch_category_activate` (`+8` level, `+0xC` length), 6
    /// `pitch_category_deactivate` (`+0xC`), 7 `set_pitch` (`+8`); 4 and any kind above 7 do nothing.
    pub fn apply_pending(&mut self, entry: &PendingEntry) {
        match entry.kind {
            0 => self.restore_slots(true),
            1 => self.set_volume(entry.guid, entry.value),
            2 => self.category_fade_up(entry.guid, entry.length),
            3 => self.category_fade_down(entry.guid, entry.value, entry.length),
            5 => self.pitch_category_activate(entry.guid, entry.value, entry.length),
            6 => self.pitch_category_deactivate(entry.guid, entry.length),
            7 => self.set_pitch(entry.guid, entry.value),
            _ => {}
        }
    }
}

/// One 16-byte queue entry (`0x607960`): `+0` the kind, `+4` the guid, `+8` the value (`xmm0`), `+0xC` the length.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PendingEntry {
    pub kind: u32,
    pub guid: u32,
    pub value: f32,
    pub length: f32,
}

/// The double buffer of queued category changes in the sound script object: `+0x134` / `+0x138` the two entry arrays,
/// `+0x13C` / `+0x140` their counts, `+0x144` the index of the buffer being drained.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingQueue {
    /// `+0x144`: 0 or 1.
    pub index: u32,
    /// `+0x13C`, `+0x140`.
    pub counts: [i32; 2],
    /// `+0x134`, `+0x138`: [`PENDING_BUFFER_CAPACITY`] entries each.
    pub buffers: [[PendingEntry; PENDING_BUFFER_CAPACITY]; 2],
}

impl PendingQueue {
    /// `0x00607960` (`edx` = the owner, `xmm0` = `value`, `[esp+4]` = `kind`, `[esp+8]` = `guid`, `[esp+0xC]` = `length`,
    /// `ret 0xC`): appends the entry to the buffer other than `index` when it holds fewer than ten; a full buffer drops it.
    pub fn enqueue(&mut self, kind: u32, guid: u32, value: f32, length: f32) {
        let which = (self.index.wrapping_add(1) & 1) as usize;
        let Ok(count) = usize::try_from(self.counts[which]) else { return };
        if count >= PENDING_BUFFER_CAPACITY {
            return;
        }
        self.buffers[which][count] = PendingEntry { kind, guid, value, length };
        self.counts[which] += 1;
    }

    /// `0x006079C0` (`edi` = the owner): every entry of buffer `index`, in order, through
    /// [`CategoryTable::apply_pending`]; the count is compared signed. The entry count and `index` are left as they are
    /// ([`Self::swap`] clears the buffer). The loop's tail is behind the slot `[0x0244FEF0]` (`0x51DCC1`, then `0x607ACC`).
    pub fn drain(&self, table: &mut CategoryTable) {
        let which = (self.index & 1) as usize;
        let count = usize::try_from(self.counts[which]).unwrap_or(0);
        for entry in self.buffers[which].iter().take(count) {
            table.apply_pending(entry);
        }
    }

    /// The queue part of `0x00608110` (`esi` = the owner, `0x608111..0x60813A`): the drained buffer's count becomes 0 and
    /// `index` flips, so the next drain takes the entries queued since.
    pub fn swap(&mut self) {
        let which = (self.index & 1) as usize;
        self.counts[which] = 0;
        self.index = self.index.wrapping_add(1) & 1;
    }
}
