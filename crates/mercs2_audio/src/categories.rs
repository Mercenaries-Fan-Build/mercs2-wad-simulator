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

/// One 0x2C-byte category slot (`[slots + 4 + 0x2C * i]`), as words: `+0` the linked record's address, `+4` and `+8` 1.0 after
/// initialisation, `+0xC` 2, `+0x10`, `+0x14` and `+0x28` 0.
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

/// The exe functions the category items call and the port lacks. Each method is one call, with the arguments the exe passes.
pub trait SlotCallees {
    /// `0x0082FAF0` (`edx` = the slots object, `esi` = the record, `[esp]` = `value`): start the record's volume fade.
    fn fade_record_volume(&mut self, record: usize, value: f32);
    /// `0x0082FBB0` (same registers as `0x0082FAF0`): start the record's pitch fade.
    fn fade_record_pitch(&mut self, record: usize, value: f32);
    /// `0x0082FA80` (`ecx` = the record, `edi` = the slots object, `[esp]` = `guid`, `level`, `length`).
    fn fade_down(&mut self, record: usize, guid: u32, level: f32, length: f32);
    /// `0x0082FB30` (arguments as `0x0082FA80`).
    fn fade_up(&mut self, record: usize, guid: u32, level: f32, length: f32);
    /// `0x008303C0` (`eax` = the slot, `xmm0` = `level`), the tail call of `0x0082F280`.
    fn set_slot_level(&mut self, slot: usize, level: f32);
    /// `0x0082FBF0` (`eax` = the slots object, `[esp]` = 1): the master fade case of `0x6079C0`.
    fn master_fade(&mut self);
}

/// The callees as the port has them: each logs its address and does nothing.
#[derive(Clone, Copy, Debug, Default)]
pub struct UnportedSlotCallees;

impl SlotCallees for UnportedSlotCallees {
    fn fade_record_volume(&mut self, _record: usize, _value: f32) {
        println!("[unported] 0x0082FAF0 category volume fade");
    }
    fn fade_record_pitch(&mut self, _record: usize, _value: f32) {
        println!("[unported] 0x0082FBB0 category pitch fade");
    }
    fn fade_down(&mut self, _record: usize, _guid: u32, _level: f32, _length: f32) {
        println!("[unported] 0x0082FA80 category fade down");
    }
    fn fade_up(&mut self, _record: usize, _guid: u32, _level: f32, _length: f32) {
        println!("[unported] 0x0082FB30 category fade up");
    }
    fn set_slot_level(&mut self, _slot: usize, _level: f32) {
        println!("[unported] 0x008303C0 category slot level");
    }
    fn master_fade(&mut self) {
        println!("[unported] 0x0082FBF0 master fade");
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
    /// `+8`, `+0xC` entries: `records[i]` sits at `record_base + 16 * i`.
    pub records: Vec<CategoryRecord>,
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
        (index < self.records.len()).then_some(index)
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

    /// `0x006069F0` (`ecx` = the guid, `[esp+4]` = `length`, `ret 4`): hands the record and `length` to `0x82FAF0` when the guid
    /// names a record.
    pub fn start_volume_fade(&self, guid: u32, length: f32, ops: &mut dyn SlotCallees) {
        if let Some(i) = self.find_record(guid) {
            ops.fade_record_volume(i, x87_quiet(length));
        }
    }

    /// `0x00606A30` (`ecx` = the guid, `[esp+4]` = `length`, `ret 4`): as `0x6069F0` with `0x82FBB0`.
    pub fn start_pitch_fade(&self, guid: u32, length: f32, ops: &mut dyn SlotCallees) {
        if let Some(i) = self.find_record(guid) {
            ops.fade_record_pitch(i, x87_quiet(length));
        }
    }

    /// `0x0082F280` (`eax` = the machine, `ecx` = the guid, `xmm0` = `level`): the level clamped to [0, 1]; for a named record,
    /// a slot among the first sixteen whose `+0` is the record's address takes the level through `0x8303C0`, and otherwise
    /// the record's volume is the level.
    pub fn set_volume(&mut self, guid: u32, level: f32, ops: &mut dyn SlotCallees) {
        let level = clamp_unit(level);
        let Some(i) = self.find_record(guid) else { return };
        let address = self.record_base.wrapping_add(16 * i as u32);
        let linked = self.slots.iter().take(CATEGORY_SLOT_SEARCHED).position(|s| s.words[0] == address);
        match linked {
            Some(slot) => ops.set_slot_level(slot, level),
            None => self.records[i].volume = level,
        }
    }

    /// `0x0082F310` (`eax` = the guid, `esi` = the machine, `[esp+4]` = `level`, `[esp+8]` = `length`, `ret 8`): the level
    /// clamped to [0, 1]; for a named record, `0x82FA80` gets the record, the guid, the level and the length.
    pub fn category_fade_down(&self, guid: u32, level: f32, length: f32, ops: &mut dyn SlotCallees) {
        let level = clamp_unit(level);
        if let Some(i) = self.find_record(guid) {
            ops.fade_down(i, guid, x87_quiet(level), x87_quiet(length));
        }
    }

    /// `0x0082F380` (registers and stack as `0x82F310`): as `0x82F310` with `0x82FB30`.
    pub fn category_fade_up(&self, guid: u32, level: f32, length: f32, ops: &mut dyn SlotCallees) {
        let level = clamp_unit(level);
        if let Some(i) = self.find_record(guid) {
            ops.fade_up(i, guid, x87_quiet(level), x87_quiet(length));
        }
    }

    /// `0x0082F770` (`eax` = the machine): `0x835DA0` removes the table `table_hash` from `catalog` ([`SoundDb::remove_table`]);
    /// when it removed one and the record count is 0, every slot of the two banks (`i` and `i + 16` for `i < 16`) gets
    /// `+0 = 0`, `+4 = 1.0`, `+8 = 1.0`, `+0xC = 2`, `+0x14 = 0`. When the removed table is the category database the exe's
    /// `0x835DA0` also frees the record array and sets the record count (`+0xC`) to 0; that part of the callee is not ported
    /// and its line is logged when a table was removed.
    pub fn reset_slots(&mut self, catalog: &mut SoundDb, table_hash: u32) {
        if !catalog.remove_table(table_hash) {
            return;
        }
        println!("[unported] 0x00835DA0 category records and count teardown of the removed database table");
        if !self.records.is_empty() {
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

    /// `0x006079C0` (`edi` = the queue's owner, `ebx` = the entry's offset): one queued entry, by its kind word:
    /// 0 master fade (`0x82FBF0`), 1 `set_volume` (`xmm0` = the entry's `+8`), 2 `start_volume_fade` (`+0xC`), 3 and 5
    /// `category_fade_down` / `category_fade_up` (`+8` level, `+0xC` length), 6 `start_pitch_fade` (`+0xC`), 7 `set_pitch`
    /// (`+8`); 4 and any kind above 7 do nothing.
    pub fn apply_pending(&mut self, entry: &PendingEntry, ops: &mut dyn SlotCallees) {
        match entry.kind {
            0 => ops.master_fade(),
            1 => self.set_volume(entry.guid, entry.value, ops),
            2 => self.start_volume_fade(entry.guid, entry.length, ops),
            3 => self.category_fade_down(entry.guid, entry.value, entry.length, ops),
            5 => self.category_fade_up(entry.guid, entry.value, entry.length, ops),
            6 => self.start_pitch_fade(entry.guid, entry.length, ops),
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
}
