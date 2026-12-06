//! The population lists: the runtime unit-list table `FUN_004E8510` finds or builds, the loaded-list set the regions'
//! references acquire (`0x4E90E0`) and release (`0x4E9330` -> `0x248BD20`), and the unit table that counts how many
//! loaded lists name each unit and how many keep its assets requested. Ported from the PC v1.0 bytes (the SecuROM
//! slots resolved through the mid-mission capture), gated by gate P4 (`tests/population_list_gate.rs`).
//!
//! Three probe tables (`FUN_008242B0`: linear probe from `key % slots`, a 0 key ends the probe):
//!
//! | Table | Keys | Values | Count | Insert | Remove |
//! |---|---|---|---|---|---|
//! | lists | `0x16E79F8` (256) | `0x16E75F8`: the list | `[0x16E75F0]` | `0x4EA950` | none |
//! | loaded lists | `0x16E49A0` (100) | `0x16E4810`: the record | `[0x16E4808]` | `0x412C50` (`0x4EA8A0`) | `0x4EA9F0` |
//! | units | `0x16E4D90` (150) | `0x16E4B38`: the unit record | `[0x16E4B30]` | `0x4E5D90` (`0x4EA900`) | `0x24759D0` (`0x4EAA90`) |
//!
//! A remove clears the key and re-inserts every key of the probe run after it; the value words stay as they were.
//! Lists are built from the `PopulationList` entries of the key in data order (`0x4E83F0`, at most 64; a key with
//! none builds nothing; at most `0x100` lists, `[0x1175D18]`) into [`RuntimeUnitList`] (`0x4E8130`).
//!
//! A loaded list (`0x30` bytes, [`ListRecord`]) is made by the first acquire of its key (refused at 64 loaded lists,
//! `0x4E9155`): every unit of the list gains a list reference (`0x4E9290` -> `0x2476D90`; the unit record is made on
//! the unit's first reference, refused at `0x80` units, `0x2476DDD`, and holds whether the unit has an asset bundle,
//! `0x4E93E0` -> `0x4FBC70`). An acquire with byte 0 then starts it (`0x4E8050`): a list of at most 4 units from its
//! first non-negative weight requests the assets of each of them (`0x4EA620`); a longer one requests its heaviest
//! unit and a working set of three more (`0x4EA6B0` -> `0x247BFB0`). The release of the last byte-0 acquire stops it
//! (`0x4E8080` -> `0x4EA510` -> `0x2468EF0`) and, with no byte-1 hold left, unloads it: every unit loses its list
//! reference (`0x4E9230` -> `0x6D5350`), the record leaves the array `0x16E4FE8` and the set (`0x4E80E0`).
//!
//! The per-frame driver `FUN_004E9030(dt)` ([`PopulationLists::tick`], called at `0x5025C2` before the region select)
//! walks the loaded lists in array order (`0x4EA260`): every started list re-reads its units' readiness into their
//! status bytes, and a long list turns its working set over: one member every few seconds is unloaded (`0x4EA470`) and
//! the next unit loaded in its place (`0x4EA4C0`), the third by a draw from the game LCG `[0xDFCBAC]` (`0x4EA400`).
//!
//! The asset side (`0x4E9570` request, `0x4E97A0` release, `0x4E9450` ready, the bundle lookup `0x4FBC70`) is the
//! resource manager's: [`UnitAssets`].
//!
//! Retail reads through a null unit record where a list's unit is not in the unit table (only after the `0x80`
//! cap refused it): the port stops there with an error naming the address. A list of at most 4 started units whose
//! first non-negative weight is past index 3 writes its status bytes past the record (`0x4EA693`): an error too.

use mercs2_core::random::Lcg;
use mercs2_formats::shader_registry::pool_find;
use mercs2_formats::unit_list::{RuntimeUnitList, UnitListEntry, MAX_LIST_ENTRIES};
use mercs2_physics::hkp::sse;
use std::collections::BTreeMap;

/// Slots of the list table (`0x16E79F8`).
pub const LIST_SLOTS: usize = 0x100;
/// Lists the table can hold (`[0x1175D18]` < `0x100`, `0x4E84BD`).
pub const MAX_LISTS: usize = 0x100;
/// Slots of the loaded-list set (`0x16E49A0`).
pub const LOADED_SLOTS: usize = 100;
/// Loaded lists an acquire may add to (`[0x16E4808]` < `0x40`, `0x4E9155`).
pub const MAX_LOADED: i32 = 0x40;
/// Slots of the unit table (`0x16E4D90`).
pub const UNIT_SLOTS: usize = 150;
/// Unit records a list reference may add to (`[0x16E4B30]` < `0x80`, `0x2476DDD`).
pub const MAX_UNITS: i32 = 0x80;
/// The most units from the first non-negative weight a list starts inline (`0x3210007`).
pub const INLINE_UNITS: i32 = 4;
/// The units a long list keeps requested besides its heaviest one (`0x247C1BF`).
pub const WORKING_SET: usize = 3;
/// `+0x04` of a started inline list (`[0x246011C]`, 2 in the mid-mission capture).
pub const STATE_INLINE: u32 = 2;
/// `+0x04` of a started long list (`0x247BFCB`).
pub const STATE_LONG: u32 = 1;
/// `[0x2460010]`: the second state the draw `0x6C6C40` takes. 0 in the image and in the new-game and 7 % captures, 2 in
/// the others; the draw's SecuROM first-call stub `0x24EBF00` (`[0x245F34C]` before its first call) writes it 2 before
/// it first runs the body (`handoff/parity/ws-density23/fc_draw.py` on the new-game capture, both cpuid sets), so the
/// body always reads 2.
pub const DRAW_STATE: u32 = 2;
/// The most units the draw collects (`0x6C6CE4`: `cmp esi, 0x40; jge`).
pub const DRAW_UNITS: usize = 0x40;
/// `[0xB9B664]`: the progress at which a long list's working set takes its next turn (1.0).
pub const TURN_PROGRESS: f32 = 1.0;
/// `[0xB9854C]`: the most of a frame's `dt` the progress takes (0.2).
pub const MAX_STEP: f32 = 0.2;
/// The turn counts at which the working set's `+0x2C`, `+0x2D` and `+0x2E` member is replaced (`0x4EA36A`,
/// `0x4EA3AB`, `0x4EA3E8`); the last one starts the count again.
pub const TURNS: [i32; 3] = [10, 15, 30];

/// One probe table: keys, the value word of each slot and the count word.
#[derive(Clone, Debug, PartialEq)]
pub struct KeySet {
    pub keys: Vec<u32>,
    /// The value word of each slot (a record index); a remove leaves it as it was.
    pub values: Vec<usize>,
    pub count: i32,
}

impl KeySet {
    pub fn new(slots: usize) -> KeySet {
        KeySet { keys: vec![0; slots], values: vec![0; slots], count: 0 }
    }

    /// `FUN_008242B0`: the slot holding `key`.
    pub fn find(&self, key: u32) -> Option<usize> {
        pool_find(key, &self.keys)
    }

    /// The value of `key`'s slot.
    pub fn get(&self, key: u32) -> Option<usize> {
        self.find(key).map(|s| self.values[s])
    }

    /// The insert (`0x4EA950`, `0x412C50`, `0x4E5D90`): the first 0 key from `key % slots` on, then the count.
    /// Retail probes a full table forever; the port refuses it.
    pub fn insert(&mut self, key: u32, value: usize, at: &str) -> Result<(), String> {
        let n = self.keys.len();
        let mut s = key as usize % n;
        let mut probes = 0;
        while self.keys[s] != 0 {
            s = (s + 1) % n;
            probes += 1;
            if probes == n {
                return Err(format!("{at}: insert of 0x{key:08X} into a full table of {n}: retail probes forever"));
            }
        }
        self.keys[s] = key;
        self.values[s] = value;
        self.count += 1;
        Ok(())
    }

    /// The remove (`0x4EA9F0`, `0x24759D0`): clear `key`'s slot, then take out and re-insert every key of the run
    /// after it. False for key 0 or a key not present.
    pub fn remove(&mut self, key: u32, at: &str) -> Result<bool, String> {
        let Some(s) = self.find(key) else { return Ok(false) };
        let n = self.keys.len();
        self.keys[s] = 0;
        self.count -= 1;
        let mut i = (s + 1) % n;
        while self.keys[i] != 0 {
            let (k, v) = (self.keys[i], self.values[i]);
            self.keys[i] = 0;
            self.count -= 1;
            self.insert(k, v, at)?;
            i = (i + 1) % n;
        }
        Ok(true)
    }
}

/// The asset side of the units, behind the bundle each unit's record holds (`+0x0C`).
pub trait UnitAssets {
    /// `0x4E93E0` -> `0x4FBC70`: whether `unit` has an asset bundle (asked once, when its record is made).
    fn has_bundle(&mut self, unit: u32) -> Result<bool, String>;
    /// `0x4E9570`: request the bundle's assets (a unit's first asset reference).
    fn request(&mut self, unit: u32) -> Result<(), String>;
    /// `0x4E97A0`: release them (its last).
    fn release(&mut self, unit: u32) -> Result<(), String>;
    /// `0x4E9450`: every asset of the bundle is loaded.
    fn ready(&mut self, unit: u32) -> Result<bool, String>;
}

/// A unit record (`0x10` bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnitRecord {
    /// `+0x00`: loaded lists naming the unit.
    pub lists: i32,
    /// `+0x04`: started lists keeping its assets requested.
    pub loads: i32,
    /// `+0x08`: the unit key.
    pub key: u32,
    /// `+0x0C` != 0: the unit has an asset bundle.
    pub bundle: bool,
}

/// A loaded list (`0x30` bytes).
#[derive(Clone, Debug, PartialEq)]
pub struct ListRecord {
    /// `+0x00`: 1 when started inline, 0 when started long (`0x321000E` / `0x3210047`); 0 until started.
    pub inline: u32,
    /// `+0x04`: 0, [`STATE_LONG`] or [`STATE_INLINE`].
    pub state: u32,
    /// `+0x08`, `+0x0C`: a long list's turn count and its progress towards the next turn ([`PopulationLists::tick`]);
    /// 0 at load.
    pub ticks: i32,
    pub progress: f32,
    /// `+0x10`: the list key.
    pub key: u32,
    /// `+0x14`: acquires with byte 0 not yet released.
    pub starts: i32,
    /// `+0x18`: acquires with byte 1 not yet released.
    pub holds: i32,
    /// `+0x1C`: the list's units.
    pub units: i32,
    /// `+0x20`: the first index whose weight is not negative (0 when none is).
    pub first: i32,
    /// `+0x24`: `units - first`.
    pub count: i32,
    /// `+0x28..+0x2F` as bytes: an inline list's status bytes (unit `i` at `+0x28 + i`); a long list's working set at
    /// `+0x2C..+0x2E`. `None` where nothing wrote the byte (allocator memory), and `+0x28..+0x2B` while they hold
    /// the pointer to [`ListRecord::status`].
    pub tail: [Option<u8>; 8],
    /// The long list's status bytes (`[+0x28]`, one per unit), while allocated.
    pub status: Option<Vec<u8>>,
}

impl ListRecord {
    /// The record's twelve words, `None` where a byte is unknown or a word holds a pointer.
    pub fn words(&self) -> [Option<u32>; 12] {
        let b = |i: usize| -> Option<u32> {
            let t = &self.tail[i..i + 4];
            if t.iter().all(Option::is_some) {
                Some(u32::from_le_bytes([t[0].unwrap(), t[1].unwrap(), t[2].unwrap(), t[3].unwrap()]))
            } else {
                None
            }
        };
        [
            Some(self.inline),
            Some(self.state),
            Some(self.ticks as u32),
            Some(self.progress.to_bits()),
            Some(self.key),
            Some(self.starts as u32),
            Some(self.holds as u32),
            Some(self.units as u32),
            Some(self.first as u32),
            Some(self.count as u32),
            b(0),
            b(4),
        ]
    }

    fn set_inline(&mut self, i: i32, v: u8, at: &str) -> Result<(), String> {
        if !(0..8).contains(&i) {
            return Err(format!("{at}: list 0x{:08X} writes unit {i}'s status byte at +0x{:X}, past its 0x30-byte record", self.key, 0x28 + i));
        }
        self.tail[i as usize] = Some(v);
        Ok(())
    }
}

/// The runtime unit lists `FUN_004E8510` finds or builds.
#[derive(Clone, Debug, PartialEq)]
pub struct ListTable {
    /// Keys `0x16E79F8`, values `0x16E75F8` (an index into [`ListTable::lists`]), count `[0x16E75F0]`.
    pub slots: KeySet,
    /// `0x16E51F0` in build order (`[0x1175D18]` = the length): the key and the list.
    pub lists: Vec<(u32, RuntimeUnitList)>,
}

impl Default for ListTable {
    fn default() -> Self {
        ListTable { slots: KeySet::new(LIST_SLOTS), lists: Vec::new() }
    }
}

impl ListTable {
    /// `FUN_004E8510`: the list of `key`, built from `entries` (`0x4E83F0`) when the table lacks it; `None` when
    /// there is no list (key 0, no `PopulationList` entry, or the table full).
    pub fn find_or_build(&mut self, key: u32, entries: &BTreeMap<u32, Vec<UnitListEntry>>) -> Result<Option<usize>, String> {
        if let Some(i) = self.slots.get(key) {
            return Ok(Some(i));
        }
        if key == 0 {
            return Ok(None);
        }
        let e = entries.get(&key).map(Vec::as_slice).unwrap_or(&[]);
        if e.is_empty() || self.lists.len() >= MAX_LISTS {
            return Ok(None);
        }
        // 0x4E8428: at most 64 entries are collected
        let list = RuntimeUnitList::build(&e[..e.len().min(MAX_LIST_ENTRIES)]).map_err(|err| format!("0x4E83F0: PopulationList 0x{key:08X}: {err}"))?;
        self.lists.push((key, list));
        self.slots.insert(key, self.lists.len() - 1, "0x4EA950")?;
        Ok(self.slots.get(key))
    }

    pub fn list(&self, i: usize) -> &RuntimeUnitList {
        &self.lists[i].1
    }
}

/// The population-list layer: the list table, the loaded lists and the units.
#[derive(Clone, Debug, PartialEq)]
pub struct PopulationLists {
    pub table: ListTable,
    /// `0x16E49A0` / `0x16E4810` / `[0x16E4808]`: list key -> index into [`PopulationLists::records`].
    pub loaded: KeySet,
    /// `0x16E4FE8` / `[0x16E51E8]`: the loaded lists in the order the per-frame driver walks them.
    pub order: Vec<usize>,
    /// The loaded-list records (`None`: freed).
    pub records: Vec<Option<ListRecord>>,
    /// `0x16E4D90` / `0x16E4B38` / `[0x16E4B30]`: unit key -> index into [`PopulationLists::unit_records`].
    pub units: KeySet,
    pub unit_records: Vec<Option<UnitRecord>>,
}

impl Default for PopulationLists {
    fn default() -> Self {
        PopulationLists {
            table: ListTable::default(),
            loaded: KeySet::new(LOADED_SLOTS),
            order: Vec::new(),
            records: Vec::new(),
            units: KeySet::new(UNIT_SLOTS),
            unit_records: Vec::new(),
        }
    }
}

fn alloc<T>(v: &mut Vec<Option<T>>, x: T) -> usize {
    match v.iter().position(Option::is_none) {
        Some(i) => {
            v[i] = Some(x);
            i
        }
        None => {
            v.push(Some(x));
            v.len() - 1
        }
    }
}

impl PopulationLists {
    /// The loaded record of `key`.
    pub fn record(&self, key: u32) -> Option<&ListRecord> {
        self.loaded.get(key).and_then(|i| self.records[i].as_ref())
    }

    /// The unit record of `unit`.
    pub fn unit(&self, unit: u32) -> Option<&UnitRecord> {
        self.units.get(unit).and_then(|i| self.unit_records[i].as_ref())
    }

    fn rec(&mut self, id: usize) -> &mut ListRecord {
        self.records[id].as_mut().expect("a loaded-list slot names a freed record")
    }

    /// A unit record by key; `at` names the exe's read through the null record when the unit is not in the table.
    fn unit_mut(&mut self, unit: u32, at: &str) -> Result<&mut UnitRecord, String> {
        match self.units.get(unit) {
            Some(i) => Ok(self.unit_records[i].as_mut().expect("a unit slot names a freed record")),
            None => Err(format!("{at}: unit 0x{unit:08X} has no unit record (the 0x80-unit cap refused it); retail reads through a null record here")),
        }
    }

    /// The `i`-th unit of the record's list (`0x4EA210` -> `0x631E30` and the inline loops).
    fn unit_of(&mut self, id: usize, i: i32, entries: &BTreeMap<u32, Vec<UnitListEntry>>, at: &str) -> Result<u32, String> {
        let key = self.rec(id).key;
        let li = self.table.find_or_build(key, entries)?.ok_or_else(|| format!("{at}: loaded list 0x{key:08X} has no runtime list; retail reads through a null list"))?;
        Ok(self.table.list(li).units[i as usize])
    }

    /// The acquire `FUN_004E90E0(key, hold)`.
    pub fn acquire(&mut self, key: u32, hold: bool, entries: &BTreeMap<u32, Vec<UnitListEntry>>, assets: &mut dyn UnitAssets) -> Result<(), String> {
        if key == 0 {
            return Ok(());
        }
        // a key not in the set reads the record word [0x16E480C], which nothing writes: 0
        let id = match self.loaded.get(key) {
            Some(id) => id,
            None => {
                let Some(li) = self.table.find_or_build(key, entries)? else { return Ok(()) };
                let list = self.table.list(li).clone();
                let n = list.units.len() as i32;
                if n == 0 || self.loaded.count >= MAX_LOADED {
                    return Ok(());
                }
                let first = list.weights.iter().position(|&w| w >= 0).unwrap_or(0) as i32;
                let rec = ListRecord {
                    inline: 0,
                    state: 0,
                    ticks: 0,
                    progress: 0.0,
                    key,
                    starts: 0,
                    holds: 0,
                    units: n,
                    first,
                    count: n - first,
                    tail: [Some(0), Some(0), Some(0), Some(0), None, None, None, None],
                    status: None,
                };
                let id = alloc(&mut self.records, rec);
                self.order.push(id);
                self.loaded.insert(key, id, "0x4EA8A0")?;
                for &u in &list.units {
                    self.unit_acquire(u, assets)?;
                }
                id
            }
        };
        if hold {
            self.rec(id).holds += 1;
            Ok(())
        } else {
            self.start(id, entries, assets)
        }
    }

    /// The release `0x4E9330(key, hold)` = `0x248BD20`.
    pub fn release(&mut self, key: u32, hold: bool, entries: &BTreeMap<u32, Vec<UnitListEntry>>, assets: &mut dyn UnitAssets) -> Result<(), String> {
        // a key not in the set reads [[0x24607B0]] = [0x16E480C]: 0, nothing
        let Some(id) = self.loaded.get(key) else { return Ok(()) };
        if hold {
            let r = self.rec(id);
            r.holds -= 1;
            if r.starts != 0 || r.holds != 0 {
                return Ok(());
            }
        } else {
            // 0x4E8080
            let r = self.rec(id);
            if r.starts != 1 {
                r.starts -= 1;
                return Ok(());
            }
            r.starts = 0;
            self.stop(id, entries, assets)?;
            let r = self.rec(id);
            if r.starts != 0 || r.holds != 0 {
                return Ok(());
            }
        }
        // the unload 0x248BDC5
        if let Some(li) = self.table.find_or_build(key, entries)? {
            for u in self.table.list(li).units.clone() {
                self.unit_release(u)?;
            }
        }
        // 0x4E80E0: out of the array (the last entry moves into the hole), then out of the set
        if let Some(p) = self.order.iter().position(|&o| o == id) {
            let last = *self.order.last().expect("non-empty");
            self.order[p] = last;
            self.order.pop();
        }
        self.loaded.remove(key, "0x4EA9F0")?;
        self.records[id] = None;
        Ok(())
    }

    /// `0x2476D90` (`edi` = the unit): one more list naming `unit`.
    fn unit_acquire(&mut self, unit: u32, assets: &mut dyn UnitAssets) -> Result<(), String> {
        // a miss reads [[0x2460400]] = [0x16E4B34], which nothing writes: 0
        if let Some(i) = self.units.get(unit) {
            self.unit_records[i].as_mut().expect("live unit slot").lists += 1;
            return Ok(());
        }
        if self.units.count >= MAX_UNITS {
            return Ok(());
        }
        let bundle = assets.has_bundle(unit)?;
        let id = alloc(&mut self.unit_records, UnitRecord { lists: 1, loads: 0, key: unit, bundle });
        self.units.insert(unit, id, "0x4EA900")
    }

    /// `0x4E9230` = `0x6D5350` (`ecx` = the unit): one list fewer; the record goes with the last.
    fn unit_release(&mut self, unit: u32) -> Result<(), String> {
        // a miss reads [[0x2460404]] = [0x16E4B34]: 0, nothing
        let Some(i) = self.units.get(unit) else { return Ok(()) };
        let r = self.unit_records[i].as_mut().expect("live unit slot");
        if r.lists != 1 {
            r.lists -= 1;
            return Ok(());
        }
        self.units.remove(unit, "0x4EAA90")?;
        self.unit_records[i] = None;
        Ok(())
    }

    /// One more asset reference on a unit record; the first requests (`0x4E9570`).
    fn load(&mut self, unit: u32, at: &str, assets: &mut dyn UnitAssets) -> Result<(), String> {
        let u = self.unit_mut(unit, at)?;
        if u.loads == 0 && u.bundle {
            assets.request(unit)?;
        }
        self.unit_mut(unit, at)?.loads += 1;
        Ok(())
    }

    /// One fewer, when it has any; the last releases (`0x4E97A0`).
    fn unload(&mut self, unit: u32, at: &str, assets: &mut dyn UnitAssets) -> Result<(), String> {
        let u = self.unit_mut(unit, at)?;
        if u.loads > 0 {
            if u.loads == 1 && u.bundle {
                assets.release(unit)?;
            }
            self.unit_mut(unit, at)?.loads -= 1;
        }
        Ok(())
    }

    /// `0x4E8050` (`esi` = the record; live code `0x3210000`).
    fn start(&mut self, id: usize, entries: &BTreeMap<u32, Vec<UnitListEntry>>, assets: &mut dyn UnitAssets) -> Result<(), String> {
        if self.rec(id).starts == 0 {
            if self.rec(id).count > INLINE_UNITS {
                self.rec(id).inline = 0;
                self.start_long(id, entries, assets)?;
            } else {
                self.rec(id).inline = 1;
                self.start_inline(id, entries, assets)?;
            }
        }
        self.rec(id).starts += 1;
        Ok(())
    }

    /// `0x4EA620` (called through `[0x245A64C]` − `[0x4E5AC0]`).
    fn start_inline(&mut self, id: usize, entries: &BTreeMap<u32, Vec<UnitListEntry>>, assets: &mut dyn UnitAssets) -> Result<(), String> {
        if self.rec(id).state == STATE_INLINE {
            return Ok(());
        }
        self.rec(id).state = STATE_INLINE;
        let (first, n) = (self.rec(id).first, self.rec(id).units);
        for i in first..n {
            let u = self.unit_of(id, i, entries, "0x4EA638")?;
            self.load(u, "0x4EA67C", assets)?;
            self.rec(id).set_inline(i, 1, "0x4EA693")?;
        }
        Ok(())
    }

    /// `0x4EA6B0` = `0x247BFB0`: the heaviest unit, then up to three more from the next heaviest down whose assets
    /// are ready, then whichever are left from the next heaviest down until three.
    fn start_long(&mut self, id: usize, entries: &BTreeMap<u32, Vec<UnitListEntry>>, assets: &mut dyn UnitAssets) -> Result<(), String> {
        let (first, n) = (self.rec(id).first, self.rec(id).units);
        {
            let r = self.rec(id);
            r.state = STATE_LONG;
            r.status = Some(vec![0; n as usize]);
            r.tail[..4].fill(None);
        }
        let mut marked = vec![false; n as usize];
        let last = n - 1;
        // 0x247C06A: the heaviest unit's byte was just zeroed, so this always runs
        let b = self.rec(id).status.as_ref().expect("allocated")[last as usize];
        if b == 0 || b == 3 {
            let u = self.unit_of(id, last, entries, "0x247C093")?;
            self.load(u, "0x247C093", assets)?;
            self.rec(id).status.as_mut().expect("allocated")[last as usize] = 1;
        }
        marked[last as usize] = true;
        let mut found = 0usize;
        // 0x247C076: the index walks as a signed byte
        let top = (n - 2) as u8 as i8 as i32;
        let mut cur = top;
        while cur >= first && found < WORKING_SET {
            let u = self.unit_of(id, cur, entries, "0x247C0F4")?;
            let bundle = self.unit_mut(u, "0x247C13D")?.bundle;
            if bundle && assets.ready(u)? {
                self.load(u, "0x247C15B", assets)?;
                let r = self.rec(id);
                r.tail[4 + found] = Some(cur as u8);
                r.status.as_mut().expect("allocated")[cur as usize] = 1;
                found += 1;
                marked[cur as usize] = true;
            }
            cur = (cur as i8).wrapping_sub(1) as i32;
        }
        let mut i = top;
        while found < WORKING_SET && i >= first {
            if !marked[i as usize] {
                let u = self.unit_of(id, i, entries, "0x247C20C")?;
                self.load(u, "0x247C243", assets)?;
                let r = self.rec(id);
                r.tail[4 + found] = Some(i as u8);
                r.status.as_mut().expect("allocated")[i as usize] = 1;
                found += 1;
                marked[i as usize] = true;
            }
            i -= 1;
        }
        Ok(())
    }

    /// `0x4EA510` = `0x2468EF0`: an inline list releases each unit from its first non-negative one and clears their
    /// bytes; a long list releases the units whose byte is 1 or 2, clears those bytes and frees them.
    fn stop(&mut self, id: usize, entries: &BTreeMap<u32, Vec<UnitListEntry>>, assets: &mut dyn UnitAssets) -> Result<(), String> {
        let state = self.rec(id).state;
        if state == 0 {
            return Ok(());
        }
        let (first, n) = (self.rec(id).first, self.rec(id).units);
        if state == STATE_INLINE {
            for i in first..n {
                let u = self.unit_of(id, i, entries, "0x2468F45")?;
                self.unload(u, "0x2468F8F", assets)?;
                self.rec(id).set_inline(i, 0, "0x2468FD1")?;
            }
            // 0x2468FE2..0x2468FFB writes +0x04 from the SecuROM VM (not emulated): 0, as the long branch's literal
            // at 0x24690C8 (inferred)
            self.rec(id).state = 0;
            return Ok(());
        }
        let Some(status) = self.rec(id).status.clone() else {
            return Err(format!("0x2469017: long list 0x{:08X} started with no status array; retail reads through a null pointer", self.rec(id).key));
        };
        for (i, &b) in status.iter().enumerate() {
            if b == 1 || b == 2 {
                let u = self.unit_of(id, i as i32, entries, "0x2469022")?;
                self.unload(u, "0x246904D", assets)?;
                self.rec(id).status.as_mut().expect("allocated")[i] = 0;
            }
        }
        let r = self.rec(id);
        r.status = None;
        r.tail[..4].fill(Some(0));
        r.state = 0;
        Ok(())
    }

    /// The per-frame driver `FUN_004E9030(dt)`: [`PopulationLists::drive`] on each loaded list in the array's order
    /// (`0x16E4FE8`, the count re-read each pass). `dt` reaches it through `fld` / `fstp` (`0x4E9047`), which quiets a
    /// signalling NaN.
    pub fn tick(&mut self, dt: f32, entries: &BTreeMap<u32, Vec<UnitListEntry>>, assets: &mut dyn UnitAssets, rng: &mut Lcg) -> Result<(), String> {
        let dt = if dt.is_nan() { f32::from_bits(dt.to_bits() | 0x0040_0000) } else { dt };
        let mut i = 0;
        while i < self.order.len() {
            let id = self.order[i];
            self.drive(id, dt, entries, assets, rng)?;
            i += 1;
        }
        Ok(())
    }

    /// The draw `FUN_004E86E0` (`eax` = the list key; the spawn's unit choice `0x24858B0` calls it): the list
    /// `0x4E8510` (built when the table lacks it; none: 0), the loaded record of the key (`0x8242B0` on `0x16E49A0`; a key
    /// not in the set reads `[0x16E480C]`, which nothing writes: 0), then `0x4EA100` → `[0x245F34C]` = `0x6C6C40`:
    /// - a record whose state `+4` is neither 1 nor [`DRAW_STATE`] draws nothing (0);
    /// - the units from the first non-negative weight `+0x20` up to `+0x1C` whose status byte (inline at `+0x28 + i` for
    ///   state 2, else in the array `[+0x28]`) is 2 or 3, at most 64, each weighted `max(w, 1)`; none: 0;
    /// - `r` = the game LCG's draw `% Σ` (its first step's increment from the VM helper `0x1A53CE0`, descriptor
    ///   `0x2457A06`, the second `0x3C6EF35F`); the first unit whose weight brings the remainder to 0 or below, else the
    ///   last one taken.
    pub fn draw(&mut self, key: u32, entries: &BTreeMap<u32, Vec<UnitListEntry>>, rng: &mut Lcg) -> Result<u32, String> {
        let Some(li) = self.table.find_or_build(key, entries)? else { return Ok(0) };
        let Some(id) = self.loaded.get(key) else { return Ok(0) };
        let r = self.records[id].as_ref().ok_or_else(|| format!("0x4E8717: loaded list 0x{key:08X} names a freed record"))?;
        if r.state != STATE_LONG && r.state != DRAW_STATE {
            return Ok(0);
        }
        let (first, units) = (r.first, r.units);
        let list = self.table.list(li);
        let mut taken: Vec<(u32, u32)> = Vec::new();
        let mut sum = 0u32;
        for i in first..units {
            let b = self.status_byte(id, i, "0x6C6CB0")?;
            if b != 2 && b != 3 {
                continue;
            }
            let ix = usize::try_from(i).map_err(|_| format!("0x6C6CBE: list 0x{key:08X} unit index {i}"))?;
            let unit = *list.units.get(ix).ok_or_else(|| format!("0x6C6CBE: list 0x{key:08X} has no unit {i}"))?;
            let w = (*list.weights.get(ix).ok_or_else(|| format!("0x6C6CC8: list 0x{key:08X} has no weight {i}"))?).max(1) as u32;
            taken.push((unit, w));
            sum = sum.wrapping_add(w);
            if taken.len() >= DRAW_UNITS {
                break;
            }
        }
        if taken.is_empty() {
            return Ok(0);
        }
        let mut rem = (rng.next_draw() % sum) as i32;
        for &(unit, w) in &taken {
            rem = rem.wrapping_sub(w as i32);
            if rem <= 0 {
                return Ok(unit);
            }
        }
        Ok(taken.last().expect("not empty").0)
    }

    /// A status byte of a started list: an inline list's at `+0x28 + i`, a long list's in its array `[+0x28]`.
    fn status_byte(&self, id: usize, i: i32, at: &str) -> Result<u8, String> {
        let r = self.records[id].as_ref().expect("a loaded list");
        if r.state == STATE_INLINE {
            if !(0..8).contains(&i) {
                return Err(format!("{at}: list 0x{:08X} reads unit {i}'s status byte at +0x{:X}, past its 0x30-byte record", r.key, 0x28 + i));
            }
            // An inline list started from a first non-negative weight past index 4 never wrote the bytes from +0x2C to
            // its first unit: retail reads the allocator's memory there (retail defect #51); the port reads 0.
            return Ok(r.tail[i as usize].unwrap_or(0));
        }
        let s = r.status.as_ref().ok_or_else(|| format!("{at}: long list 0x{:08X} has no status array; retail reads through a null pointer", r.key))?;
        usize::try_from(i).ok().and_then(|i| s.get(i)).copied().ok_or_else(|| format!("{at}: list 0x{:08X} reads status byte {i} outside its {} bytes", r.key, s.len()))
    }

    fn set_status_byte(&mut self, id: usize, i: i32, v: u8) {
        let r = self.rec(id);
        if r.state == STATE_INLINE {
            r.tail[i as usize] = Some(v);
        } else {
            r.status.as_mut().expect("checked by status_byte")[i as usize] = v;
        }
    }

    /// `0x4EA260(record, dt)`. A started list sets each unit's status byte from its bundle's readiness (`0x4E9450`):
    /// 1 (loading) becomes 2 once ready; 0 and 3 become 3 when ready, else 0; 2 stays. A long list then adds
    /// `min(dt, 0.2)` to its progress until it reaches 1.0; the frame after, it counts a turn and starts the progress
    /// again, and at turns 10, 15 and 30 swaps one working-set member for the next unit that no other member holds.
    fn drive(&mut self, id: usize, dt: f32, entries: &BTreeMap<u32, Vec<UnitListEntry>>, assets: &mut dyn UnitAssets, rng: &mut Lcg) -> Result<(), String> {
        let state = self.rec(id).state;
        if state != STATE_LONG && state != STATE_INLINE {
            return Ok(());
        }
        let key = self.rec(id).key;
        let li = self.table.find_or_build(key, entries)?.ok_or_else(|| format!("0x4EA28D: loaded list 0x{key:08X} has no runtime list; retail reads through a null list"))?;
        // 0x4EA260 reads the units through the entry's +0x20, the head of the script-override chain. With no
        // override, +0x20 points at the entry's own +8 list, so the walk reads the base list. Only `Ai.SetSpawnList`
        // (0x005A5180 -> 0x4E82C0) puts a node on the chain; the shipped Lua never calls it (mercs2_script
        // bindings/ai.rs `corpus_calls: 0`), and the port's binding is an error until the chain is ported.
        let units = self.table.list(li).units.clone();
        let n = self.rec(id).units;
        for i in 0..n {
            let u = *units.get(i as usize).ok_or_else(|| format!("0x4EA2A2: list 0x{key:08X} has {} units, its record {n}", units.len()))?;
            // 0x4EA2AF: a unit missing from the table reads the word [0x16E4B34] (0) as its record; the record is
            // read only by the 0 / 1 / 3 branches
            let b = self.status_byte(id, i, "0x4EA2CB")?;
            match b {
                1 => {
                    let bundle = self.unit_mut(u, "0x4EA2D2")?.bundle;
                    if bundle && assets.ready(u)? {
                        self.set_status_byte(id, i, 2);
                    }
                }
                0 | 3 => {
                    let bundle = self.unit_mut(u, "0x4EA2F1")?.bundle;
                    let ready = bundle && assets.ready(u)?;
                    self.set_status_byte(id, i, if ready { 3 } else { 0 });
                }
                _ => {}
            }
        }
        if self.rec(id).state != STATE_LONG {
            return Ok(());
        }
        let r = self.rec(id);
        // 0x4EA32F: comiss 1.0, progress; jbe: a NaN progress turns
        if r.progress < TURN_PROGRESS {
            // 0x4EA342: comiss dt, 0.2; jbe: a NaN dt is added as it is
            let step = if dt > MAX_STEP { MAX_STEP } else { dt };
            r.progress = sse::add(r.progress, step);
            return Ok(());
        }
        r.ticks = r.ticks.wrapping_add(1);
        r.progress = 0.0;
        // 0x4EA367: [esp+0x18] = units − 2; its low byte is where a walk down from the first unit wraps to
        let top = r.units.wrapping_sub(2);
        let first = r.first;
        if self.rec(id).ticks == TURNS[0] {
            let mut b = self.member(id, 0)?;
            self.turn_unload(id, b as i8 as i32, entries, assets)?;
            let (o1, o2) = (self.member(id, 1)?, self.member(id, 2)?);
            b = walk(b, o1, o2, |b| if (b as i8 as i32) >= top { first as u8 } else { b.wrapping_add(1) }, "0x4EA387")?;
            self.turn_load(id, b as i8 as i32, entries, assets)?;
            self.rec(id).tail[4] = Some(b);
        }
        if self.rec(id).ticks == TURNS[1] {
            let mut b = self.member(id, 1)?;
            self.turn_unload(id, b as i8 as i32, entries, assets)?;
            let (o0, o2) = (self.member(id, 0)?, self.member(id, 2)?);
            b = walk(b, o0, o2, |b| if (b as i8 as i32) == first { top as u8 } else { b.wrapping_sub(1) }, "0x4EA3C3")?;
            self.turn_load(id, b as i8 as i32, entries, assets)?;
            self.rec(id).tail[5] = Some(b);
        }
        if self.rec(id).ticks == TURNS[2] {
            let old = self.member(id, 2)?;
            self.turn_unload(id, old as i8 as i32, entries, assets)?;
            // 0x4EA3F8: one game-LCG draw, taken modulo the units from the first non-negative weight less one
            let draw = rng.next_draw();
            let m = self.rec(id).count.wrapping_sub(1) as u32;
            if m == 0 {
                return Err(format!("0x4EA42C: list 0x{key:08X} draws modulo 0; retail faults on the divide"));
            }
            let mut b = ((draw % m) as u8).wrapping_add(first as u8);
            let (o0, o1) = (self.member(id, 0)?, self.member(id, 1)?);
            // the draw itself is checked against the other two members only, so it may be the member just unloaded
            if b == o0 || b == o1 {
                b = walk(b, o0, o1, |b| if (b as i8 as i32) == first { top as u8 } else { b.wrapping_sub(1) }, "0x4EA43F")?;
            }
            self.turn_load(id, b as i8 as i32, entries, assets)?;
            let r = self.rec(id);
            r.tail[6] = Some(b);
            r.ticks = 0;
        }
        Ok(())
    }

    /// The working set's `k`-th member (`+0x2C + k`), which the long start always writes.
    fn member(&self, id: usize, k: usize) -> Result<u8, String> {
        let r = self.records[id].as_ref().expect("a loaded list");
        r.tail[4 + k].ok_or_else(|| format!("0x4EA260: long list 0x{:08X} has no working-set member +0x{:X}", r.key, 0x2C + k))
    }

    /// `0x4EA470` = `0x248D330` (`edi` = the index): a unit whose byte is 1 or 2 loses one asset reference (the last
    /// releases, `0x4E97A0`; none left: nothing) and its byte becomes 0.
    fn turn_unload(&mut self, id: usize, i: i32, entries: &BTreeMap<u32, Vec<UnitListEntry>>, assets: &mut dyn UnitAssets) -> Result<(), String> {
        let b = self.status_byte(id, i, "0x248D338")?;
        if b != 1 && b != 2 {
            return Ok(());
        }
        // the record through 0x4EA210 (a push / ret to [0x245ABE8] + [0x248D232] = 0x4EA210)
        let u = self.unit_of(id, i, entries, "0x248D374")?;
        self.unload(u, "0x248D382", assets)?;
        self.set_status_byte(id, i, 0);
        Ok(())
    }

    /// `0x4EA4C0` = `0x4E5500` (`edi` = the index): a unit whose byte is 0 or 3 gains one asset reference (the first
    /// requests, `0x4E9570`) and its byte becomes 1.
    fn turn_load(&mut self, id: usize, i: i32, entries: &BTreeMap<u32, Vec<UnitListEntry>>, assets: &mut dyn UnitAssets) -> Result<(), String> {
        let b = self.status_byte(id, i, "0x4E5508")?;
        if b != 0 && b != 3 {
            return Ok(());
        }
        let u = self.unit_of(id, i, entries, "0x4E552D")?;
        self.load(u, "0x4E552F", assets)?;
        self.set_status_byte(id, i, 1);
        Ok(())
    }
}

/// A working-set walk: step `b` until it is neither `a` nor `c` (bytes, as the exe compares them). Retail walks
/// forever when every index of the walk is taken; the port stops after a whole byte's worth of steps.
fn walk(mut b: u8, a: u8, c: u8, step: impl Fn(u8) -> u8, at: &str) -> Result<u8, String> {
    for _ in 0..=u8::MAX as usize {
        b = step(b);
        if b != a && b != c {
            return Ok(b);
        }
    }
    Err(format!("{at}: the working-set walk finds no free unit; retail loops forever"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Log(Vec<String>, bool);

    impl UnitAssets for Log {
        fn has_bundle(&mut self, unit: u32) -> Result<bool, String> {
            self.0.push(format!("bundle {unit:X}"));
            Ok(true)
        }
        fn request(&mut self, unit: u32) -> Result<(), String> {
            self.0.push(format!("request {unit:X}"));
            Ok(())
        }
        fn release(&mut self, unit: u32) -> Result<(), String> {
            self.0.push(format!("release {unit:X}"));
            Ok(())
        }
        fn ready(&mut self, unit: u32) -> Result<bool, String> {
            self.0.push(format!("ready {unit:X}"));
            Ok(self.1)
        }
    }

    fn lists(v: &[(u32, &[(u32, i32)])]) -> BTreeMap<u32, Vec<UnitListEntry>> {
        v.iter().map(|(k, e)| (*k, e.iter().map(|&(unit, weight)| UnitListEntry { unit, weight }).collect())).collect()
    }

    /// A remove re-inserts the run after the hole: the second key of a collision moves back to its home slot.
    #[test]
    fn a_remove_reinserts_the_run_after_it() {
        let mut s = KeySet::new(100);
        s.insert(205, 1, "t").unwrap();
        s.insert(305, 2, "t").unwrap();
        s.insert(6, 3, "t").unwrap();
        assert_eq!((s.find(205), s.find(305), s.find(6)), (Some(5), Some(6), Some(7)));
        assert!(s.remove(205, "t").unwrap());
        assert_eq!((s.find(305), s.find(6), s.count), (Some(5), Some(6), 2));
        assert!(!s.remove(205, "t").unwrap());
    }

    /// An inline list requests each unit from its first non-negative weight, once per unit, and its last release
    /// unloads everything.
    #[test]
    fn an_inline_list_requests_its_units_and_unloads_on_the_last_release() {
        let e = lists(&[(0x8000_0010, &[(1, 5), (2, -1), (3, 2)])]);
        let mut p = PopulationLists::default();
        let mut a = Log::default();
        p.acquire(0x8000_0010, false, &e, &mut a).unwrap();
        // sorted [2 (-1), 3 (2), 1 (5)]: first = 1
        let r = p.record(0x8000_0010).unwrap().clone();
        assert_eq!((r.first, r.count, r.state, r.starts, r.inline), (1, 2, STATE_INLINE, 1, 1));
        assert_eq!(r.tail[..4], [Some(0), Some(1), Some(1), Some(0)]);
        assert_eq!(a.0, ["bundle 2", "bundle 3", "bundle 1", "request 3", "request 1"]);
        p.acquire(0x8000_0010, false, &e, &mut a).unwrap();
        assert_eq!(p.record(0x8000_0010).unwrap().starts, 2);
        p.release(0x8000_0010, false, &e, &mut a).unwrap();
        assert_eq!(p.units.count, 3);
        p.release(0x8000_0010, false, &e, &mut a).unwrap();
        assert_eq!(&a.0[5..], ["release 3", "release 1"]);
        assert_eq!((p.loaded.count, p.units.count, p.order.len()), (0, 0, 0));
    }

    /// A long list loads its heaviest unit, then three ready ones from the next heaviest down; with none ready, the
    /// next three heaviest.
    #[test]
    fn a_long_list_keeps_its_heaviest_unit_and_three_more() {
        let e = lists(&[(0x8000_0020, &[(1, 1), (2, 2), (3, 3), (4, 4), (5, 5), (6, 6)])]);
        for ready in [true, false] {
            let mut p = PopulationLists::default();
            let mut a = Log(Vec::new(), ready);
            p.acquire(0x8000_0020, false, &e, &mut a).unwrap();
            let r = p.record(0x8000_0020).unwrap();
            assert_eq!(r.state, STATE_LONG);
            assert_eq!(r.tail[4..7], [Some(4), Some(3), Some(2)]);
            assert_eq!(r.status.as_deref(), Some(&[0, 0, 1, 1, 1, 1][..]));
            assert_eq!(p.unit(6).unwrap().loads, 1);
            assert_eq!(p.unit(1).unwrap().loads, 0);
            p.release(0x8000_0020, false, &e, &mut a).unwrap();
            assert_eq!(p.loaded.count, 0);
        }
    }

    /// The 0x80-unit cap leaves a unit without a record; starting its list then stops where retail reads through
    /// the null record.
    #[test]
    fn a_unit_the_cap_refused_stops_the_start() {
        let e = lists(&[(0x8000_0030, &[(7, 1)])]);
        let mut p = PopulationLists::default();
        p.units.count = MAX_UNITS;
        let err = p.acquire(0x8000_0030, false, &e, &mut Log::default()).unwrap_err();
        assert!(err.starts_with("0x4EA67C"), "{err}");
    }
}
