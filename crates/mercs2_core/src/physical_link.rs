//! `RuntimePhysicalLink` (container `0x00DF9110`, stride 40): the owner → attached relation `Object.Attach`
//! writes and `Object.GetAttachedObjects`, `Object.Detach`, `Object.IsAttached` and the ray ignore-list
//! expander `0x0062E540` read.
//!
//! The container is the engine's two-key class (descriptor flags `0x0B`: bit 0 a sub-key per row, bit 1 a
//! second key index). Rows are dense (`+0x18` count); index 1 (`+0x34`) maps the owner key and index 2
//! (`+0x50`) the attached key to dense rows through open-addressing bucket arrays. Walk order is bucket
//! order, so the buckets are modelled exactly: a walk under an owner yields its rows in the order the
//! exe's cursor `FUN_006499F0(&0xDF9110, 0, 1)` + `FUN_00649A80` does.
//!
//! - Insert `FUN_00649180`: an (owner, sub-key) row already present gets the new record (its attached key
//!   is kept); otherwise a new dense row, growing first when full.
//! - Grow `FUN_00649060` / rehash `FUN_00648E70`: buckets = `(int)(capacity · 1.3333334f)`, the dense rows
//!   re-inserted in dense order.
//! - Erase `FUN_00649530` (Xbox 360 `0x823DA4F8`): swap-remove; each index empties the bucket and
//!   re-inserts the rest of its cluster (`FUN_00648CF0`, Xbox 360 `0x823D9668`).
//!
//! The container's listener chain (`+0x74`: `0x4FD4C0` wake-on-attach through `0x4F8DA0`, `0x5182C0` /
//! `0x5181E0` hibernation-grid block handling) is not part of this type.
//!
//! The `RuntimeEntranceLink` container `0x00DF9210` is the same class (descriptor flags `0x0B`, the same
//! multiplier and page, stride 8, its first grow `0x100`), so both are [`LinkRelation`]s, each with its own
//! record ([`LinkContainerRecord`]). So are `RiderLink` `0x00DF8408` and `SeatLink` `0x00DF8188` (flags `0x03`:
//! bit 3, which `FUN_00649180` does not test, clear), whose `+4` low word is a component id: a new row's insert
//! reports it for the owner (`FUN_00665590`, [`LinkContainerRecord::ID`]).

/// `[desc+0x28]` = `[index+0xC]` = `0x9E3779B9`: the bucket hash multiplier (the same in `0xDF9110` and
/// `0xDF9210`, both captures).
const MULT: u32 = 0x9E37_79B9;
/// `[0x00B9267C]` = 1.3333334f: buckets per row of capacity (`FUN_00648E70`).
const BUCKETS_PER_ROW: f32 = f32::from_bits(0x3FAA_AAAB);
/// `[0x00D09AB4]` = 1.15f and `[0x00BEADE4]` = 64.0f: the grow of a full container (`0x0064925A`).
const GROW_FACTOR: f32 = f32::from_bits(0x3F93_3333);
const GROW_ADD: f32 = 64.0;
/// `[desc+0x20]` = 256 rows per page; a grow rounds the capacity up to whole pages.
const PAGE: i32 = 256;
const EMPTY: i32 = -1;

/// One 40-byte row: `+0` the hardpoint hash the child hangs from, `+4` a word its writer chooses, `+8` its
/// local transform (position, `+0x14` the transform's serial, then `+0x18` the rotation quaternion
/// `x, y, z, w`).
///
/// The two writers the port has write `+4` differently, so the field keeps its first name:
/// - `Object.Attach` (`0x005D1060`) writes the child key (`0x005D11ED`), and the row's sub-key is the child;
/// - the spawn worker's PhysicalLink loop (`FUN_00673070`, `0x0067323D`) copies the template row's `+4`,
///   its `NAME` (the Carbine's magazine link: `0xC26AD8AB`), which is also the row's sub-key (`0x006732B6`).
///
/// No reader of `+4` is ported.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinkRecord {
    pub hardpoint: u32,
    pub child: u32,
    pub position: [f32; 3],
    /// `+0x14`, the transform's serial: every copy of a transform writes `max_u(dst, src) + 1`
    /// (`0x00824790`; the spawn loop inlines it at `0x0067327F..0x0067328B`).
    pub serial: u32,
    pub rotation: [f32; 4],
}

impl LinkRecord {
    /// The record `Object.Attach` (`0x005D1060`) builds for a child key it was given (`0x005D11DD`): the
    /// identity transform of `0x0042C1E0`, copied by `0x00824790`. The serial is `max_u(R, I + 1) + 1` with
    /// `R` the record's `+0x14` ([esp+0x3C]) and `I` the identity's `+0xC` ([esp+0x5C]), neither written on
    /// this path before it is read: run from the bytes, FILL 0 / 0xA5A5A5A5 / 0x10 give 2 / 0xA5A5A5A7 / 0x12
    /// (notes `weapons_damage/gates/run_object_attach_serial.py`). Uninitialised stack, taken as 0 (retail
    /// defect catalog 65): 2.
    pub fn attached_at(hardpoint: u32, child: u32) -> LinkRecord {
        LinkRecord { hardpoint, child, position: [0.0; 3], serial: 2, rotation: [0.0, 0.0, 0.0, 1.0] }
    }

    /// The record `Object.Attach` builds for a template it instanced first (`0x005D11AF`): `0x008244D0`
    /// writes the identity's `+0xC` = 1 (`0x008244E6`), so the serial is `max_u(R, 2) + 1` with `R` the
    /// record's unwritten `+0x14`, taken as 0 (catalog 65): 3. INFERRED from the bytes (this path was not
    /// run).
    pub fn attached_instance_at(hardpoint: u32, child: u32) -> LinkRecord {
        LinkRecord { serial: 3, ..LinkRecord::attached_at(hardpoint, child) }
    }
}

/// One key index: `{+0 count, +4 dense capacity, +8 buckets, +0xC mult, +0x10 keys, +0x14 slots}`.
///
/// Public so the exe-vector tests can run the bucket functions on a table of a given size: a relation's own tables
/// are sized by its capacity, so no public path sets a small one (`tests/fn_vectors.rs`).
#[derive(Clone, Debug, Default, PartialEq)]
#[doc(hidden)]
pub struct KeyIndex {
    /// `+0x10`: the key of each dense row.
    keys: Vec<u32>,
    /// `+0x14`: bucket → dense row, `-1` empty.
    slots: Vec<i32>,
}

impl KeyIndex {
    /// An index in a given state: the keys of its dense rows and its bucket table. Nothing checks that a slot names a row of
    /// `keys`: a slot past `keys` makes `probe` index out of range and panic.
    #[doc(hidden)]
    pub fn from_state(keys: Vec<u32>, slots: Vec<i32>) -> KeyIndex {
        KeyIndex { keys, slots }
    }

    /// `+0x14`: bucket → dense row, `-1` empty.
    #[doc(hidden)]
    pub fn slots(&self) -> &[i32] {
        &self.slots
    }

    fn home(&self, key: u32) -> usize {
        (MULT.wrapping_mul(key) % self.slots.len() as u32) as usize
    }

    fn next(&self, b: usize) -> usize {
        if b + 1 < self.slots.len() { b + 1 } else { 0 }
    }

    /// `FUN_00648D80`: from `start` (the home bucket when `None`) to the first empty bucket, the first
    /// bucket whose row has `key`.
    #[doc(hidden)]
    pub fn probe(&self, key: u32, start: Option<usize>) -> Option<usize> {
        if self.keys.is_empty() {
            return None;
        }
        let mut b = start.unwrap_or_else(|| self.home(key));
        while self.slots[b] != EMPTY {
            if self.keys[self.slots[b] as usize] == key {
                return Some(b);
            }
            b = self.next(b);
        }
        None
    }

    /// `FUN_00648CB0`: the first empty bucket from `key`'s home gets `dense`.
    #[doc(hidden)]
    pub fn place(&mut self, key: u32, dense: usize) {
        let mut b = self.home(key);
        while self.slots[b] != EMPTY {
            b = self.next(b);
        }
        self.slots[b] = dense as i32;
    }

    /// `FUN_00648DE0` (Xbox 360 `0x823D97D0`): the bucket holding `dense`.
    fn bucket_of(&self, dense: usize) -> Result<usize, String> {
        let key = self.keys[dense];
        let mut at = self.probe(key, None);
        while let Some(b) = at {
            if self.slots[b] == dense as i32 {
                return Ok(b);
            }
            at = self.probe(key, Some(self.next(b)));
        }
        Err(format!("0x00648DE0: dense row {dense} (key 0x{key:08X}) is in no bucket"))
    }

    /// `FUN_00648CF0` (Xbox 360 `0x823D9668`): empty bucket `b`, then take out and re-place each following
    /// bucket of the cluster, in cluster order, up to the first empty one.
    #[doc(hidden)]
    pub fn empty_bucket(&mut self, b: usize) {
        self.slots[b] = EMPTY;
        let mut i = self.next(b);
        while self.slots[i] != EMPTY {
            let dense = self.slots[i] as usize;
            self.slots[i] = EMPTY;
            let key = self.keys[dense];
            self.place(key, dense);
            i = self.next(i);
        }
    }

    /// `FUN_00648E30` / the index-1 removal inside `FUN_00649530` (Xbox 360 `0x823D9840`): empty the
    /// bucket of `dense`; the last dense row moves into its place.
    fn remove(&mut self, b: usize) -> Result<(), String> {
        let dense = self.slots[b] as usize;
        self.empty_bucket(b);
        let last = self.keys.len() - 1;
        if dense != last {
            let bl = self.bucket_of(last)?;
            self.keys[dense] = self.keys[last];
            self.slots[bl] = dense as i32;
        }
        self.keys.pop();
        Ok(())
    }

    /// `FUN_00648E70`: new buckets for `capacity` rows, the dense rows re-placed in dense order.
    fn rehash(&mut self, capacity: usize) {
        let buckets = (capacity as i32 as f32 * BUCKETS_PER_ROW) as i32 as usize;
        self.slots = vec![EMPTY; buckets];
        for dense in 0..self.keys.len() {
            let key = self.keys[dense];
            self.place(key, dense);
        }
    }
}

/// The record of one two-key link container, the container's first grow (`[desc+0x0C]`) and its id (the `+4` low
/// word).
pub trait LinkContainerRecord: Clone {
    const FIRST_CAPACITY: usize;
    /// `[desc+4]`'s low word, read as a signed word by the insert (`0x64934D..0x649354`): a new row's owner is
    /// reported to `FUN_00665590(owner, id)` when it is not negative and `[0xCFB58A]` is set
    /// ([`crate::GuidMap::signature_add`]); `-1` (`0xFFFF`) for a container whose rows report nothing.
    const ID: i16;
}

/// `0xDF9110`'s `[desc+0x0C]` = `0x5900`; `[desc+4]` = `0x00DBFFFF`.
impl LinkContainerRecord for LinkRecord {
    const FIRST_CAPACITY: usize = 0x5900;
    const ID: i16 = -1;
}

/// One 8-byte `RuntimeEntranceLink` row (`0xDF9210`, stride 8): the template's `EntranceLink` row, `HardPoint`
/// then `NAME`, as the spawn worker's EntranceLink loop copies it (`0x6739FE`–`0x673A0B`, the `0x649180` at
/// `0x673A5B`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EntranceLinkRecord {
    pub hardpoint: u32,
    pub name: u32,
}

/// `0xDF9210`'s `[desc+0x0C]` = `0x100` (mid-mission and new-game captures); `[desc+4]` = `0x00DDFFFF`.
impl LinkContainerRecord for EntranceLinkRecord {
    const FIRST_CAPACITY: usize = 0x100;
    const ID: i16 = -1;
}

/// One 12-byte `RiderLink` row (`0xDF8408`, stride 12). The template rows' records are the class's record after its
/// keyed first word (the rider), zero in every template row of both captures; the spawn worker's RiderLink loop copies
/// the template row's (`0x673D5D..0x673D90`) and its SeatLink loop's `Rider` arm inserts zeros (`0x6744A5..0x6744B4`).
/// `Vehicle.Enter`'s add (`0x534A50`, not ported) writes the entrance into the third word (the new-game hero's row
/// `0, 0, 0x400052A4`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RiderLinkRecord {
    pub words: [u32; 3],
}

/// `0xDF8408`'s `[desc+0x0C]` = `0x400`; `[desc+4]` = `0x00830092`: RiderLink's id `0x92` (146) (all five captures).
impl LinkContainerRecord for RiderLinkRecord {
    const FIRST_CAPACITY: usize = 0x400;
    const ID: i16 = 0x92;
}

/// One 8-byte `SeatLink` row (`0xDF8188`, stride 8): the template's `SeatLink` record after its keyed first word (the
/// seat template), `HardPoint` then `NAME`; the row's sub-key is the `NAME` (`0x674536`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SeatLinkRecord {
    pub hardpoint: u32,
    pub name: u32,
}

/// `0xDF8188`'s `[desc+0x0C]` = `0x3400`; `[desc+4]` = `0x007C0098`: SeatLink's id `0x98` (152) (all five captures).
impl LinkContainerRecord for SeatLinkRecord {
    const FIRST_CAPACITY: usize = 0x3400;
    const ID: i16 = 0x98;
}

/// A cursor over one key's rows of a [`LinkRelation`], as `FUN_006499F0(c, key, climb, 1)` opens it and `FUN_00649A80`
/// steps it ([`LinkRelation::open`], [`LinkRelation::advance`]). It holds the index-1 bucket it stands on, not the
/// row, so rows the walk's own inserts add, or a grow that re-places the buckets, are met as the exe's cursor meets
/// them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkCursor {
    /// `+8`: the key it probes for, the SceneObject template's after a climb.
    key: u32,
    /// `+4`: the bucket; `None` once the walk ended (`-1`).
    bucket: Option<usize>,
    /// `+0x14`: the climb byte.
    climb: bool,
    /// `+0x1C`: the sub-keys the walk has yielded (`0x649B41..0x649B7B`, added by `0x649970`).
    seen: Vec<u32>,
}

impl LinkCursor {
    /// The index-1 bucket of the row the cursor stands on, `None` past the last.
    pub fn bucket(&self) -> Option<usize> {
        self.bucket
    }
}

/// The `RiderLink` relation `0xDF8408`: seat → rider rows (index 2 the riders, `0xDF8458`), sub-key the rider.
pub type RiderLinks = LinkRelation<RiderLinkRecord>;

/// The `SeatLink` relation `0xDF8188`: vehicle → seat rows (index 2 the seats, `0xDF81D8`), sub-key the seat's `NAME`.
/// The templates' rows (the seat templates as attached keys) live in the same container.
pub type SeatLinks = LinkRelation<SeatLinkRecord>;

/// One of the engine's two-key link containers (see the module doc), with its record `R`.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkRelation<R> {
    /// `+0x1C`: rows the dense arrays hold before the next grow.
    capacity: usize,
    /// Index 1 (`+0x34`): the owner keys (`+0x44`).
    owners: KeyIndex,
    /// Index 2 (`+0x50`): the attached keys (`+0x60`).
    attached: KeyIndex,
    /// `+0x6C`: each row's sub-key.
    sub_keys: Vec<u32>,
    records: Vec<R>,
}

/// The `RuntimePhysicalLink` relation `0xDF9110`.
pub type RuntimePhysicalLinks = LinkRelation<LinkRecord>;

/// The `RuntimeEntranceLink` relation `0xDF9210` (descriptor flags `0x0B`, the same class): vehicle → entrance
/// object rows, sub-key the entrance's `NAME`, which the spawn worker's EntranceLink loop writes.
pub type RuntimeEntranceLinks = LinkRelation<EntranceLinkRecord>;

impl<R: LinkContainerRecord> Default for LinkRelation<R> {
    fn default() -> Self {
        Self::new()
    }
}

impl<R: LinkContainerRecord> LinkRelation<R> {
    /// The empty relation, before its first grow (`+0x1C` = 0).
    pub const fn new() -> LinkRelation<R> {
        const NO_INDEX: KeyIndex = KeyIndex { keys: Vec::new(), slots: Vec::new() };
        LinkRelation { capacity: 0, owners: NO_INDEX, attached: NO_INDEX, sub_keys: Vec::new(), records: Vec::new() }
    }

    /// `+0x18`: the row count.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// `+0x1C`.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// `+0x2C` = `[index+8]`: the bucket count of each index.
    pub fn buckets(&self) -> usize {
        self.owners.slots.len()
    }

    /// `FUN_00649060`.
    fn grow(&mut self, capacity: usize) {
        self.capacity = capacity;
        self.owners.rehash(capacity);
        self.attached.rehash(capacity);
    }

    /// The buckets of index 1 under `owner`, in the exe cursor's order (`FUN_006499F0(c, 0, 1)` +
    /// `FUN_00649A80`): from the home bucket along the cluster, wrapping past the last bucket.
    fn owner_buckets(&self, owner: u32) -> Vec<usize> {
        let mut out = Vec::new();
        let mut at = self.owners.probe(owner, None);
        while let Some(b) = at {
            out.push(b);
            at = self.owners.probe(owner, Some(self.owners.next(b)));
        }
        out
    }

    /// `FUN_00649180(&container, owner, attached, sub_key, record)`. Answers whether a row was added: the caller then
    /// runs what the insert runs for a new row, `FUN_00665590(owner, R::ID)` when `[0xCFB58A]` is set
    /// (`0x649344..0x649363`; [`crate::GuidMap::signature_add`]) and the container's add listeners (`+0x58`,
    /// `0x649366`); a row the owner already had under `sub_key` gets the record and its listeners' `+8`.
    pub fn insert(&mut self, owner: u32, attached: u32, sub_key: u32, record: R) -> bool {
        let found = self.owner_buckets(owner).into_iter().find(|&b| self.sub_keys[self.owners.slots[b] as usize] == sub_key);
        if let Some(b) = found {
            let dense = self.owners.slots[b] as usize;
            self.records[dense] = record;
            self.sub_keys[dense] = sub_key;
            return false;
        }
        if self.capacity == 0 {
            self.grow(R::FIRST_CAPACITY);
        }
        if self.records.len() == self.capacity {
            let cap = self.capacity as i32;
            let grown = ((cap as f32 * GROW_FACTOR + GROW_ADD) as i32 - 1 + PAGE) >> 8;
            self.grow((grown * PAGE) as usize);
        }
        let dense = self.records.len();
        self.records.push(record);
        self.sub_keys.push(sub_key);
        self.owners.place(owner, dense);
        self.owners.keys.push(owner);
        self.attached.place(attached, dense);
        self.attached.keys.push(attached);
        true
    }

    /// `FUN_006499F0(c, key, climb, 1)`: a cursor on index 1 for `key` (`+8` = `+0xC` = `key`, `+4` = -1, step 0),
    /// stepped once ([`Self::advance`]) onto `key`'s first row. `template_of` is the SceneObject row's template
    /// (`FUN_005857E0` on `0x17C02D8`, `+0x14`) a climb reads.
    pub fn open(&self, key: u32, climb: bool, template_of: &dyn Fn(u32) -> Option<u32>) -> LinkCursor {
        let mut c = LinkCursor { key, bucket: None, climb, seen: Vec::new() };
        self.step(&mut c, None, template_of);
        c
    }

    /// `FUN_00649A80`: from the bucket after the cursor's (step 1; past the last bucket, from bucket 0), the next bucket
    /// of the cursor's key before an empty one (`0x648D80`). With none and the climb byte set, a key above 0 hops to
    /// its SceneObject template (none, or a template of 0, ends the walk) and probes from that key's home
    /// (`0x649AF5..0x649B20`); a template key (negative) never hops. A row whose sub-key the walk has yielded is passed
    /// over (`0x649B67` → `0x649A90`). A cursor past its last row stays there (callers do not step it again).
    pub fn advance(&self, c: &mut LinkCursor, template_of: &dyn Fn(u32) -> Option<u32>) {
        if let Some(b) = c.bucket {
            self.step(c, Some(self.owners.next(b)), template_of);
        }
    }

    fn step(&self, c: &mut LinkCursor, mut from: Option<usize>, template_of: &dyn Fn(u32) -> Option<u32>) {
        loop {
            let mut b = self.owners.probe(c.key, from);
            if b.is_none() && c.climb && (c.key as i32) > 0 {
                if let Some(t) = template_of(c.key).filter(|&t| t != 0) {
                    c.key = t;
                    b = self.owners.probe(t, None);
                }
            }
            let Some(at) = b else {
                c.bucket = None;
                return;
            };
            let sub = self.sub_keys[self.owners.slots[at] as usize];
            if c.seen.contains(&sub) {
                from = Some(self.owners.next(at));
                continue;
            }
            c.seen.push(sub);
            c.bucket = Some(at);
            return;
        }
    }

    /// The row at index-1 bucket `b` as the exe reads it there: its attached key (`[+0x60 + dense·4]`), its sub-key
    /// and its record. `None` for an empty bucket, which the spawn loops would read through (dense `-1`): only a grow
    /// inside their walk leaves one under the cursor.
    pub fn row_at(&self, b: usize) -> Option<(u32, u32, &R)> {
        let dense = usize::try_from(*self.owners.slots.get(b)?).ok()?;
        Some((self.attached.keys[dense], self.sub_keys[dense], &self.records[dense]))
    }

    /// The attached key of `owner`'s first row, probed on index 1 from its home bucket (`FUN_00648D80`, eax = -1),
    /// as the SeatLink loop reads a seat's rider (`0x6743F2..0x674413`) and the RiderLink listener's complete
    /// `0x66BF70` does.
    pub fn first_attached_under(&self, owner: u32) -> Option<u32> {
        self.owners.probe(owner, None).map(|b| self.attached.keys[self.owners.slots[b] as usize])
    }

    /// `FUN_00649530` on the index-1 bucket `b`.
    fn erase(&mut self, b: usize) -> Result<(), String> {
        let dense = self.owners.slots[b] as usize;
        let b2 = self.attached.bucket_of(dense)?;
        self.owners.remove(b)?;
        self.attached.remove(b2)?;
        self.records.swap_remove(dense);
        self.sub_keys.swap_remove(dense);
        Ok(())
    }

    /// The erase `Object.Detach` reaches (`0x005D1280` → `thunk_FUN_024E3100`; Xbox 360 `0x82287B30`): the
    /// first row under `owner`, in walk order, whose attached key is `attached`. `false` when there is none.
    pub fn remove(&mut self, owner: u32, attached: u32) -> Result<bool, String> {
        let hit = self.owner_buckets(owner).into_iter().find(|&b| self.attached.keys[self.owners.slots[b] as usize] == attached);
        match hit {
            Some(b) => self.erase(b).map(|()| true),
            None => Ok(false),
        }
    }

    /// The containers' vtable `+0x70` erase `0x006445C0(owner, sub_key)` (`ret 8`; the release `FUN_00527380` calls it on
    /// `0xDF9510` and `0xDF9110`, `0x00527412` / `0x00527424`): the cursor `FUN_006499F0(c, owner, 0, 1)` walks index 1
    /// for `owner` until a row's sub-key (`+0x6C`) is `sub_key` (`0x00644601`), which `0x648DE0` + `0x649530` erase
    /// (`0x00644653..0x00644659`). Answers the erased row's attached key, `None` when there is no such row.
    pub fn erase_sub_key(&mut self, owner: u32, sub_key: u32) -> Result<Option<u32>, String> {
        let hit = self.owner_buckets(owner).into_iter().find(|&b| self.sub_keys[self.owners.slots[b] as usize] == sub_key);
        match hit {
            Some(b) => self.erase_row(b).map(|(_, attached)| Some(attached)),
            None => Ok(None),
        }
    }

    /// The owner walk the destroy `FUN_006748C0` erases as it goes (`0x674BE6..0x674CA1` on `0xDF9110`): the
    /// cursor `FUN_006499F0(c, owner, 0, 1)` probes index 1 for `owner` from the home bucket (`from` = `None`); after
    /// each erase the destroy sets the cursor's step `+0x10` to 0 (`0x674C8E`), so `FUN_00649A80` probes again from
    /// the bucket it stood on (`from` = that bucket). Answers the row's index-1 bucket and its attached key (`+0x60`).
    pub fn row_under_from(&self, owner: u32, from: Option<usize>) -> Option<(usize, u32)> {
        self.owners.probe(owner, from).map(|b| (b, self.attached.keys[self.owners.slots[b] as usize]))
    }

    /// `FUN_00648DE0(index 1, dense)` + `FUN_00649530` on the row at index-1 bucket `b` (the destroy's erase,
    /// `0x674C7E` / `0x674C84`): answers the erased row's (owner, attached key).
    pub fn erase_row(&mut self, b: usize) -> Result<(u32, u32), String> {
        let dense = *self.owners.slots.get(b).filter(|&&d| d != EMPTY).ok_or_else(|| format!("0x00649530: bucket {b} holds no row"))? as usize;
        let at = self.owners.bucket_of(dense)?;
        let row = (self.owners.keys[dense], self.attached.keys[dense]);
        self.erase(at)?;
        Ok(row)
    }

    /// One round of `FUN_00677310(c, key)` (`jmp [0x245DEC8]` = `0x004E5300` in all five captures): a cursor on
    /// index 2 (`lea edi,[ebp+0x50]`, `0x4E5310`) for `attached` from its home bucket, its first row erased
    /// (`0x648DE0` on index 1, `0x649530`), then the cursor opened again (`jmp 0x4E5310`), until none is left
    /// (`0x4E53A8`). Answers the erased row's owner, `None` when `attached` is under no owner.
    pub fn erase_first_attached(&mut self, attached: u32) -> Result<Option<u32>, String> {
        let Some(b2) = self.attached.probe(attached, None) else { return Ok(None) };
        let dense = self.attached.slots[b2] as usize;
        let owner = self.owners.keys[dense];
        let at = self.owners.bucket_of(dense)?;
        self.erase(at)?;
        Ok(Some(owner))
    }

    /// The attached keys under `owner` in the exe cursor's order, as `Object.GetAttachedObjects`
    /// (`0x005D1520`) pushes them. The cursor's sub-key dedupe never skips here: insert keeps
    /// (owner, sub-key) unique.
    pub fn attached_under(&self, owner: u32) -> Vec<u32> {
        self.owner_buckets(owner).into_iter().map(|b| self.attached.keys[self.owners.slots[b] as usize]).collect()
    }

    /// The records under `owner` in the exe cursor's order (`FUN_006499F0(&0xDF9110, 0, 1)` + `FUN_00649A80`, as
    /// the dock pick `FUN_00526C70` walks them at `0x526D4A..0x526DAD`).
    pub fn records_under(&self, owner: u32) -> Vec<&R> {
        self.owner_buckets(owner).into_iter().map(|b| &self.records[self.owners.slots[b] as usize]).collect()
    }

    /// The owner of the first row index 2 finds for `attached` (`FUN_00648D80` on `+0x50`, then
    /// `[0xDF9154 + [0xDF9174 + b·4]·4]`, as `Object.Detach` / `Object.IsAttached` read it).
    pub fn owner_of(&self, attached: u32) -> Option<u32> {
        self.attached.probe(attached, None).map(|b| self.owners.keys[self.attached.slots[b] as usize])
    }

    /// The record of the first row index 2 finds for `attached`, the row [`Self::owner_of`] reads the owner of
    /// (`FUN_00648D80` on `+0x50`, then the record at `[0xDF9180 + (s >> [0xDF9136])·4] + (s & ([0xDF9130] − 1))
    /// · [0xDF9134]` with `s = [0xDF9174 + b·4]`, as the seat complete `FUN_0053A460` reads it at
    /// `0x53A5F1..0x53A632`).
    pub fn record_of(&self, attached: u32) -> Option<&R> {
        self.attached.probe(attached, None).map(|b| &self.records[self.attached.slots[b] as usize])
    }

    /// Every row as (owner, attached key, record), in dense order (`+0x44`, `+0x60` and the record pages by the dense
    /// index): what a reader that wants all of a relation's rows walks, as the views of who sits where do.
    pub fn rows(&self) -> impl Iterator<Item = (u32, u32, &R)> + '_ {
        self.owners.keys.iter().zip(&self.attached.keys).zip(&self.records).map(|((&o, &a), r)| (o, a, r))
    }

    /// The record of the (owner, sub-key) row.
    pub fn record(&self, owner: u32, sub_key: u32) -> Option<&R> {
        self.owner_buckets(owner)
            .into_iter()
            .map(|b| self.owners.slots[b] as usize)
            .find(|&d| self.sub_keys[d] == sub_key)
            .map(|d| &self.records[d])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(child: u32) -> LinkRecord {
        LinkRecord::attached_at(0, child)
    }

    /// Three owners whose home buckets coincide: `home(k) = (MULT · k) mod buckets`; adding the bucket
    /// count to a key keeps its home only when `MULT · buckets ≡ 0`, so the test finds collisions instead.
    fn colliding_keys(links: &RuntimePhysicalLinks, n: usize) -> Vec<u32> {
        let home = links.owners.home(1);
        (1u32..).filter(|&k| links.owners.home(k) == home).take(n).collect()
    }

    #[test]
    fn the_first_insert_grows_to_the_descriptor_capacity() {
        let mut l = RuntimePhysicalLinks::new();
        assert_eq!((l.capacity(), l.buckets()), (0, 0));
        l.insert(10, 500, 500, rec(500));
        // 0x5900 rows, (int)(22784 · 1.3333334f) = 30378 = 0x76AA buckets (NG / MM capture `+0x2C`).
        assert_eq!((l.capacity(), l.buckets()), (0x5900, 0x76AA));
    }

    #[test]
    fn a_full_container_grows_by_the_exe_formula() {
        let mut l = RuntimePhysicalLinks::new();
        for k in 1..=0x5900u32 {
            l.insert(k, k + 0x10_0000, 0, rec(k));
        }
        assert_eq!(l.capacity(), 0x5900);
        l.insert(0x7000_0000, 1, 0, rec(1));
        // ((int)(22784 · 1.15f + 64) − 1 + 256) >> 8 = 103 pages of 256.
        assert_eq!(l.capacity(), 103 * 256);
        assert_eq!(l.buckets(), (26368.0f32 * BUCKETS_PER_ROW) as usize);
        assert_eq!(l.len(), 0x5901);
        assert_eq!(l.owner_of(0x10_0005), Some(5));
    }

    #[test]
    fn insert_upserts_on_owner_and_sub_key_and_keeps_the_attached_key() {
        let mut l = RuntimePhysicalLinks::new();
        l.insert(10, 500, 7, rec(500));
        l.insert(10, 600, 7, LinkRecord::attached_at(0x1234, 600));
        assert_eq!(l.len(), 1);
        assert_eq!(l.attached_under(10), vec![500]);
        assert_eq!(l.record(10, 7).unwrap().hardpoint, 0x1234);
        assert_eq!(l.owner_of(600), None);
    }

    #[test]
    fn walk_order_is_the_cluster_order() {
        let mut l = RuntimePhysicalLinks::new();
        l.insert(1, 1, 1, rec(1));
        let ks = colliding_keys(&l, 3);
        // Owner ks[1] lands after ks[0]'s home bucket; its rows follow the cluster, not insertion.
        l.insert(ks[1], 100, 100, rec(100));
        l.insert(ks[2], 200, 200, rec(200));
        l.insert(ks[1], 101, 101, rec(101));
        assert_eq!(l.attached_under(ks[1]), vec![100, 101]);
        // Erasing the first row re-places the rest of the cluster from its home.
        assert!(l.remove(ks[1], 100).unwrap());
        assert_eq!(l.attached_under(ks[1]), vec![101]);
        assert_eq!(l.attached_under(ks[2]), vec![200]);
        assert_eq!(l.owner_of(101), Some(ks[1]));
        assert_eq!(l.owner_of(100), None);
    }

    fn hex(s: &str) -> u32 {
        u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s}: {e}"))
    }

    /// The relation as a capture holds it (G16, `weapons_damage/gates/gen_g16_physical_link.py`), with the
    /// walks and owner reads the exe's code gives on it. The capture holds no record the walks read, so each
    /// row gets the record `Object.Attach` would give it.
    fn g16(table: &str) {
        let mut l = RuntimePhysicalLinks::new();
        let (mut walks, mut reads) = (Vec::new(), Vec::new());
        for line in table.lines() {
            let f: Vec<&str> = line.split('\t').collect();
            match f[0] {
                "#" => {}
                s if s.starts_with('#') => {
                    let w: Vec<&str> = s.split(' ').collect();
                    if w[1] == "capture" {
                        l.capacity = w[6].parse().unwrap();
                        let buckets: usize = w[8].parse().unwrap();
                        l.owners.slots = vec![EMPTY; buckets];
                        l.attached.slots = vec![EMPTY; buckets];
                    }
                }
                "r" => {
                    let (o, a) = (hex(f[1]), hex(f[2]));
                    l.owners.keys.push(o);
                    l.attached.keys.push(a);
                    l.sub_keys.push(if f[3] == "=" { a } else { hex(f[3]) });
                    l.records.push(rec(a));
                }
                "1" => l.owners.slots[f[1].parse::<usize>().unwrap()] = f[2].parse().unwrap(),
                "2" => l.attached.slots[f[1].parse::<usize>().unwrap()] = f[2].parse().unwrap(),
                "w" => walks.push((hex(f[1]), f.get(2).map_or(Vec::new(), |d| d.split(',').map(|x| x.parse::<usize>().unwrap()).collect()))),
                "o" => reads.push((hex(f[1]), hex(f[2]))),
                k => panic!("G16: unknown row kind {k}"),
            }
        }
        assert!(l.len() > 10_000 && !walks.is_empty(), "G16 table holds {} rows", l.len());
        assert_eq!(l.buckets(), (l.capacity as f32 * BUCKETS_PER_ROW) as usize, "the capture's bucket count is the rehash rule's");
        for (owner, dense) in &walks {
            let want: Vec<u32> = dense.iter().map(|&d| l.attached.keys[d]).collect();
            assert_eq!(l.attached_under(*owner), want, "walk under 0x{owner:08X}");
            assert_eq!(l.owner_buckets(*owner).iter().map(|&b| l.owners.slots[b] as usize).collect::<Vec<_>>(), *dense, "rows under 0x{owner:08X}");
        }
        let several: std::collections::HashMap<u32, u32> = reads.into_iter().collect();
        for d in 0..l.len() {
            let a = l.attached.keys[d];
            let want = several.get(&a).copied().unwrap_or(l.owners.keys[d]);
            assert_eq!(l.owner_of(a), Some(want), "owner of 0x{a:08X}");
        }
    }

    #[test]
    fn g16_walks_and_owner_reads_match_the_exe_on_the_new_game_capture() {
        g16(include_str!("../gate_data/physical_link/g16_physical_link_NG.tsv"));
    }

    #[test]
    fn g16_walks_and_owner_reads_match_the_exe_on_the_mid_mission_capture() {
        g16(include_str!("../gate_data/physical_link/g16_physical_link_MM.tsv"));
    }

    /// A capture table's relation, its walks (owner, dense rows) and its row count.
    type CaptureTable<R> = (LinkRelation<R>, Vec<(u32, Vec<usize>)>, usize);

    /// A flags-`0x03` container as a capture holds it (`vehicle_bodies/gate/rider_seat_links.py`): its header line, the
    /// rows in dense order with their records (`rec` builds one from its words), both indexes' buckets, and the walks the
    /// exe's cursor (`FUN_006499F0(c, 0, 1)` + `FUN_00649A80`, no climb) yields under each owner.
    fn capture_table<R: LinkContainerRecord>(table: &str, rec: impl Fn(&[u32]) -> R) -> CaptureTable<R> {
        let mut l = LinkRelation::<R>::new();
        let mut walks = Vec::new();
        let mut header = None;
        for line in table.lines() {
            let f: Vec<&str> = line.split('\t').collect();
            match f[0] {
                s if s.starts_with("# capture") => {
                    let w: Vec<&str> = s.split(' ').collect();
                    assert_eq!(i16::from_str_radix(w[6], 16).unwrap(), R::ID, "{s}: the container's id");
                    assert_eq!(w[8], "3", "{s}: flags");
                    l.capacity = w[12].parse().unwrap();
                    assert_eq!(l.capacity, R::FIRST_CAPACITY, "{s}: never grown past its first capacity");
                    let buckets: usize = w[14].parse().unwrap();
                    l.owners.slots = vec![EMPTY; buckets];
                    l.attached.slots = vec![EMPTY; buckets];
                    header = Some(w[10].parse::<usize>().unwrap());
                }
                s if s.starts_with('#') => {}
                "r" => {
                    let (o, a) = (hex(f[1]), hex(f[2]));
                    l.owners.keys.push(o);
                    l.attached.keys.push(a);
                    l.sub_keys.push(if f[3] == "=" { a } else { hex(f[3]) });
                    let words: Vec<u32> = f[4].split(',').map(hex).collect();
                    l.records.push(rec(&words));
                }
                "1" => l.owners.slots[f[1].parse::<usize>().unwrap()] = f[2].parse().unwrap(),
                "2" => l.attached.slots[f[1].parse::<usize>().unwrap()] = f[2].parse().unwrap(),
                "w" => walks.push((hex(f[1]), f.get(2).map_or(Vec::new(), |d| d.split(',').map(|x| x.parse::<usize>().unwrap()).collect()))),
                k => panic!("capture table: unknown row kind {k}"),
            }
        }
        let count = header.expect("a capture header");
        assert_eq!(l.len(), count, "rows");
        assert_eq!(l.buckets(), (l.capacity as f32 * BUCKETS_PER_ROW) as usize, "the capture's bucket count is the rehash rule's");
        (l, walks, count)
    }

    /// The dense rows [`LinkRelation::open`] + [`LinkRelation::advance`] yield under `owner` with no climb.
    fn cursor_rows<R: LinkContainerRecord>(l: &LinkRelation<R>, owner: u32) -> Vec<usize> {
        let mut c = l.open(owner, false, &|_| None);
        let mut out = Vec::new();
        while let Some(b) = c.bucket() {
            out.push(l.owners.slots[b] as usize);
            l.advance(&mut c, &|_| None);
        }
        out
    }

    /// The RiderLink `0xDF8408` and SeatLink `0xDF8188` containers as the mid-mission and new-game captures hold them:
    /// the cursor yields, under every owner, the dense rows the exe's own cursor yields there, and every row is found
    /// again by its (owner, sub-key). Negative control: the rows in dense order (what an insertion-ordered store would
    /// walk) differ from the exe's walk under some owners (counts pinned).
    fn rider_seat_gate<R: LinkContainerRecord + PartialEq + std::fmt::Debug>(table: &str, rec: impl Fn(&[u32]) -> R, dense_order_misses: usize) {
        let (l, walks, count) = capture_table(table, rec);
        assert!(!walks.is_empty());
        let mut misses = 0;
        let mut walked = 0;
        for (owner, want) in &walks {
            assert_eq!(&cursor_rows(&l, *owner), want, "walk under 0x{owner:08X}");
            assert_eq!(l.owner_buckets(*owner).iter().map(|&b| l.owners.slots[b] as usize).collect::<Vec<_>>(), *want, "rows under 0x{owner:08X}");
            let dense: Vec<usize> = (0..l.len()).filter(|&d| l.owners.keys[d] == *owner).collect();
            misses += usize::from(dense != *want);
            walked += want.len();
        }
        assert_eq!(walked, count, "the walks cover every row");
        for d in 0..l.len() {
            let (o, s) = (l.owners.keys[d], l.sub_keys[d]);
            assert_eq!(l.record(o, s), Some(&l.records[d]), "row {d} by (owner, sub-key)");
        }
        assert_eq!(misses, dense_order_misses, "control: owners whose rows in dense order are not the exe's walk");
    }

    fn rider_record(w: &[u32]) -> RiderLinkRecord {
        RiderLinkRecord { words: [w[0], w[1], w[2]] }
    }

    fn seat_record(w: &[u32]) -> SeatLinkRecord {
        SeatLinkRecord { hardpoint: w[0], name: w[1] }
    }

    #[test]
    fn the_rider_link_container_walks_as_the_exe_on_the_mid_mission_capture() {
        rider_seat_gate(include_str!("../gate_data/rider_seat_link/rl_MM.tsv"), rider_record, 0);
    }

    #[test]
    fn the_rider_link_container_walks_as_the_exe_on_the_new_game_capture() {
        rider_seat_gate(include_str!("../gate_data/rider_seat_link/rl_NG.tsv"), rider_record, 0);
    }

    #[test]
    fn the_seat_link_container_walks_as_the_exe_on_the_mid_mission_capture() {
        rider_seat_gate(include_str!("../gate_data/rider_seat_link/sl_MM.tsv"), seat_record, 109);
    }

    #[test]
    fn the_seat_link_container_walks_as_the_exe_on_the_new_game_capture() {
        rider_seat_gate(include_str!("../gate_data/rider_seat_link/sl_NG.tsv"), seat_record, 0);
    }

    /// The template rows sit first in both containers (RiderLink 38, SeatLink 3422 rows, both captures alike), as the
    /// world load added them: re-inserted alone into an empty container in dense order, each lands in the index-1 and
    /// index-2 buckets the capture holds it in. Negative control: the same rows inserted in reverse order land
    /// elsewhere (counts pinned).
    fn template_prefix_gate<R: LinkContainerRecord + PartialEq + std::fmt::Debug>(table: &str, rec: impl Fn(&[u32]) -> R, templates: usize, reversed_misplaced: usize) {
        let (l, _, _) = capture_table(table, rec);
        let prefix = (0..l.len()).take_while(|&d| l.owners.keys[d] & 0x8000_0000 != 0).count();
        assert_eq!(prefix, templates, "template-owned rows first");
        let replay = |order: &[usize]| -> usize {
            let mut s = LinkRelation::<R>::new();
            for &d in order {
                assert!(s.insert(l.owners.keys[d], l.attached.keys[d], l.sub_keys[d], l.records[d].clone()));
            }
            order
                .iter()
                .enumerate()
                .filter(|&(sd, &d)| s.owners.bucket_of(sd).unwrap() != l.owners.bucket_of(d).unwrap() || s.attached.bucket_of(sd).unwrap() != l.attached.bucket_of(d).unwrap())
                .count()
        };
        let dense: Vec<usize> = (0..prefix).collect();
        assert_eq!(replay(&dense), 0, "every template row in its captured buckets");
        let reversed: Vec<usize> = dense.iter().rev().copied().collect();
        assert_eq!(replay(&reversed), reversed_misplaced, "control: reverse order");
    }

    #[test]
    fn the_template_rider_links_sit_where_the_world_load_put_them() {
        template_prefix_gate(include_str!("../gate_data/rider_seat_link/rl_MM.tsv"), rider_record, 38, 32);
        template_prefix_gate(include_str!("../gate_data/rider_seat_link/rl_NG.tsv"), rider_record, 38, 32);
    }

    #[test]
    fn the_template_seat_links_sit_where_the_world_load_put_them() {
        template_prefix_gate(include_str!("../gate_data/rider_seat_link/sl_MM.tsv"), seat_record, 3422, 3402);
        template_prefix_gate(include_str!("../gate_data/rider_seat_link/sl_NG.tsv"), seat_record, 3422, 3402);
    }

    /// The cursor's climb and its sub-key dedupe (`0x649AF5..0x649B7B`): a key's own rows, then (its own exhausted)
    /// its SceneObject template's, each sub-key once, so a template row whose sub-key an own row already took is passed
    /// over; a template key does not climb; a key with no template ends after its own rows. Control: without the climb
    /// byte only the own rows.
    #[test]
    fn the_cursor_climbs_to_the_template_and_yields_each_sub_key_once() {
        let mut l = SeatLinks::new();
        let (owner, template) = (0x4000_0010u32, 0x8000_1234u32);
        for (s, n) in [(0x8000_0001u32, 1u32), (0x8000_0002, 2), (0x8000_0003, 3)] {
            l.insert(template, s, n, SeatLinkRecord { hardpoint: 0, name: n });
        }
        l.insert(owner, 0x4000_0011, 2, SeatLinkRecord { hardpoint: 9, name: 2 });
        let walk = |l: &SeatLinks, key: u32, climb: bool, tmpl: Option<u32>| {
            let of = move |k: u32| if k == owner { tmpl } else { None };
            let mut c = l.open(key, climb, &of);
            let mut out = Vec::new();
            while let Some(b) = c.bucket() {
                out.push(l.row_at(b).map(|(a, s, _)| (a, s)).unwrap());
                l.advance(&mut c, &of);
            }
            out
        };
        let mut got = walk(&l, owner, true, Some(template));
        assert_eq!(got.remove(0), (0x4000_0011, 2), "the own row first");
        got.sort_unstable();
        assert_eq!(got, vec![(0x8000_0001, 1), (0x8000_0003, 3)], "then the template's, sub-key 2 passed over");
        assert_eq!(walk(&l, owner, false, Some(template)), vec![(0x4000_0011, 2)], "control: no climb");
        assert_eq!(walk(&l, owner, true, None), vec![(0x4000_0011, 2)], "no template: the own rows");
        assert_eq!(walk(&l, template, true, Some(owner)).len(), 3, "a template key does not climb");
        assert_eq!(l.first_attached_under(owner), Some(0x4000_0011));
        assert_eq!(l.first_attached_under(0x4000_0099), None);
    }

    /// A row a walk's own insert adds under the walked key is met by the walk when it lands ahead of the cursor, as the
    /// exe's lazy cursor meets it; the insert answers whether it added a row (an existing (owner, sub-key) is not).
    #[test]
    fn the_cursor_meets_rows_added_ahead_of_it() {
        let mut l = RiderLinks::new();
        assert!(l.insert(10, 100, 100, RiderLinkRecord::default()));
        assert!(!l.insert(10, 101, 100, RiderLinkRecord { words: [1, 2, 3] }), "the same (owner, sub-key) is no new row");
        let c = l.open(10, false, &|_| None);
        let b = c.bucket().unwrap();
        l.insert(10, 102, 102, RiderLinkRecord::default());
        let mut c2 = c.clone();
        l.advance(&mut c2, &|_| None);
        assert_eq!(c2.bucket().and_then(|b| l.row_at(b)).map(|r| r.0), Some(102));
        assert_eq!(l.row_at(b).map(|r| (r.0, *r.2)), Some((100, RiderLinkRecord { words: [1, 2, 3] })));
    }

    /// `record_of` reads the row `owner_of` reads: an attached key under two owners answers the first row index
    /// 2 finds, then, that row erased, the other.
    #[test]
    fn record_of_reads_the_row_owner_of_reads() {
        let mut l = RuntimePhysicalLinks::new();
        l.insert(10, 500, 7, LinkRecord::attached_at(0x11, 500));
        l.insert(11, 500, 8, LinkRecord::attached_at(0x22, 500));
        assert_eq!((l.owner_of(500), l.record_of(500).map(|r| r.hardpoint)), (Some(10), Some(0x11)));
        assert!(l.remove(10, 500).unwrap());
        assert_eq!((l.owner_of(500), l.record_of(500).map(|r| r.hardpoint)), (Some(11), Some(0x22)));
        assert!(l.record_of(600).is_none());
    }

    /// The destroy's walk-and-erase under one owner: probing again from the bucket it stood on after each erase
    /// (the cursor step 0, `0x674C8E`) takes every row of the owner, in cluster order, and none of another owner's.
    /// Negative control: stepping on to the next bucket after an erase (step 1) misses the row the erase moved
    /// into the bucket it stood on.
    #[test]
    fn the_destroy_walk_erases_every_row_under_the_owner() {
        let walk = |step: usize| {
            let mut l = RuntimePhysicalLinks::new();
            l.insert(1, 1, 1, rec(1));
            let ks = colliding_keys(&l, 3);
            l.insert(ks[1], 100, 100, rec(100));
            l.insert(ks[2], 200, 200, rec(200));
            l.insert(ks[1], 101, 101, rec(101));
            l.insert(ks[1], 102, 102, rec(102));
            let mut seen = Vec::new();
            let mut at = None;
            while let Some((b, a)) = l.row_under_from(ks[1], at) {
                seen.push(a);
                assert_eq!(l.erase_row(b).unwrap(), (ks[1], a));
                at = Some(if step == 0 { b } else { l.owners.next(b) });
            }
            (seen, l.attached_under(ks[1]), l.attached_under(ks[2]))
        };
        let (seen, left, other) = walk(0);
        assert_eq!((seen, left, other), (vec![100, 101, 102], vec![], vec![200]));
        let (seen, left, _) = walk(1);
        assert_ne!(left, Vec::<u32>::new(), "step 1 leaves a row: {seen:?}");
    }

    /// `FUN_00677310`'s rounds take every row whose attached key is the key, under any owner, and no row the key
    /// owns.
    #[test]
    fn erasing_by_attached_key_leaves_the_keys_own_rows() {
        let mut l = RuntimePhysicalLinks::new();
        l.insert(10, 500, 7, LinkRecord::attached_at(0x11, 500));
        l.insert(11, 500, 8, LinkRecord::attached_at(0x22, 500));
        l.insert(500, 600, 600, rec(600));
        assert_eq!(l.erase_first_attached(500).unwrap(), Some(10));
        assert_eq!(l.erase_first_attached(500).unwrap(), Some(11));
        assert_eq!(l.erase_first_attached(500).unwrap(), None);
        assert_eq!((l.len(), l.attached_under(500)), (1, vec![600]));
        assert_eq!(l.erase_first_attached(600).unwrap(), Some(500));
        assert!(l.is_empty() && l.erase_first_attached(600).unwrap().is_none());
    }

    #[test]
    fn erase_moves_the_last_row_into_the_hole() {
        let mut l = RuntimePhysicalLinks::new();
        l.insert(10, 500, 500, rec(500));
        l.insert(11, 501, 501, rec(501));
        l.insert(12, 502, 502, rec(502));
        assert!(l.remove(10, 500).unwrap());
        assert_eq!(l.len(), 2);
        assert_eq!(l.owners.keys, vec![12, 11]);
        assert_eq!(l.attached.keys, vec![502, 501]);
        assert_eq!(l.records[0].child, 502);
        assert_eq!(l.owner_of(502), Some(12));
        assert_eq!(l.attached_under(12), vec![502]);
        assert!(!l.remove(10, 500).unwrap());
        assert!(!l.remove(12, 501).unwrap());
    }

    /// `0x006445C0(owner, sub_key)` erases the row under `owner` whose sub-key matches, not the one whose attached key
    /// does: a row attached 501 under sub-key 900 goes by 900; 501 as the sub-key, another owner's sub-key, and a
    /// second erase find nothing.
    #[test]
    fn the_vtable_erase_finds_its_row_by_sub_key() {
        let mut l = RuntimePhysicalLinks::new();
        l.insert(10, 500, 500, rec(500));
        l.insert(10, 501, 900, rec(501));
        l.insert(11, 502, 900, rec(502));
        assert_eq!(l.erase_sub_key(10, 501).unwrap(), None, "501 is an attached key, not a sub-key");
        assert_eq!(l.erase_sub_key(10, 900).unwrap(), Some(501));
        assert_eq!(l.attached_under(10), vec![500]);
        assert_eq!(l.attached_under(11), vec![502], "another owner's row with the sub-key stays");
        assert_eq!(l.erase_sub_key(10, 900).unwrap(), None);
    }
}
