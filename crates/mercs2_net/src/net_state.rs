//! The replication tables of the network manager's band: the entity-transform cache (static `0x14A2824`, vtable
//! `0xBCF6F8`) and the 902-channel net state table (`[0x1176164]`, vtables `0xBCF724` / `0xBCF750`), exe
//! `0x6C6220..0x6C8330`.
//!
//! Pointers into the exe's pools are indices here: a record handle is the record's index in [`TransformCache::pool`], a
//! link is `index + 1` with `0` for none. Vtable words are not modelled.

/// Records in the transform cache's pool: the loop count of `0x6C7000`.
pub const POOL_RECORDS: usize = 0x100;
/// The size of one pool record, the stride of `0x6C7000` (`add eax,0x28`).
pub const POOL_RECORD_SIZE: usize = 0x28;
/// Slots of the table at `+0x808` of the index pool (`0x6C6EB0` clears `0x200` dwords).
pub const INDEX_SLOTS: usize = 0x200;
/// Bytes of the index pool object: `0x6C6E20` adds `0x1008` for it.
pub const INDEX_POOL_SIZE: u32 = 0x1008;
/// Bytes `0x6C6E20` adds for the pool at `+0x18` (`0x2800`: [`POOL_RECORDS`] records of [`POOL_RECORD_SIZE`]).
pub const POOL_BYTES: u32 = 0x2800;
/// Bytes of one entry of the array at `+0x2C`, the stride of `0x6C6A50` and `0x6C6AD0` (`add esi,0x1c`).
pub const RECORD_BYTES: u32 = 0x1C;

/// One record of the pool at `+0x18` of the transform cache (`0x28` bytes). While it is free, `body[0]` (`+4`) is the link to
/// the next free record (`index + 1`, `0` for none), as `0x6C7000` writes it; `0x6C66F0` overwrites `body` with the caller's 20
/// bytes when it takes the record.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PoolRecord {
    /// `+0`: the key `0x6C66F0` stores from `edx`; `0x6C7000` clears it.
    pub key: u32,
    /// `+4..+0x18`: the payload (five words).
    pub body: [u32; 5],
    /// `+0x18`: cleared by `0x6C66F0`.
    pub flag_18: u8,
    /// `+0x20`: the cache's `+0x38` word at the time of the take.
    pub field_20: u32,
    /// `+0x24`: cleared by `0x6C66F0`.
    pub flag_24: u8,
}

/// The object at `[+0x14]` of the transform cache (`0x1008` bytes): a count word at `+0` and `0x200` dwords from `+0x808`
/// (`0x6C6EB0` clears both). The `0x804` bytes between them are not read by the functions of this file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexPool {
    /// `+0`.
    pub head: u32,
    /// `+0x808`: [`INDEX_SLOTS`] dwords.
    pub slots: Vec<u32>,
}

impl Default for IndexPool {
    fn default() -> IndexPool {
        IndexPool { head: 0, slots: vec![0; INDEX_SLOTS] }
    }
}

/// The calls the transform cache's functions make into code outside this file: the SecuROM slot `0x6C6FB0` and the index
/// pool's insert `0x50B250`.
pub trait TransformHost {
    /// `0x6C6FB0`, a jump through the SecuROM slot `[0x245977C]`, called with no argument by `0x6C6E70`.
    fn slot_6c6fb0(&mut self);
    /// `0x50B250` (`ecx` = the word at `+0x14`, one stack argument: the address of a local that holds the record):
    /// `0x6C66F0` calls it once per record it takes. `record` is the pool index.
    fn index_insert(&mut self, container: u32, record: u32);
    /// `0x6F9260`, called with the address of the entry at `+0x2C` + `i * 0x1C` by `0x6C6A50`; true removes the entry.
    fn entry_expired(&mut self, entry: &[u32; 7]) -> bool;
    /// `0x6CDAF0` (`0x6C6AD0`, id word with bit 31 set): the object for the low 30 bits, and its word at `+0x20`.
    fn object_key(&mut self, id: u32) -> Option<u32>;
}

/// The entity-transform replication cache, the static object at `0x14A2824` (vtable `0xBCF6F8`), `0x3C` bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TransformCache {
    /// `+4`: the byte `0x6C6220` masks with `0xFC`.
    pub flags: u8,
    /// `+0x10`: cleared by `0x6C6220`.
    pub flag_10: u8,
    /// `+0x14`: the index pool object's address (`0` none); `0x6C6E20` adds [`INDEX_POOL_SIZE`] when it is set.
    pub index_pool: u32,
    /// `+0x18`: the pool's address (`0` none); `0x6C6E20` adds [`POOL_BYTES`] when it is set.
    pub pool_ptr: u32,
    /// The pool the word at `+0x18` points at.
    pub pool: Vec<PoolRecord>,
    /// `+0x1C`: the head of the free list (`index + 1`, `0` none).
    pub free_head: u32,
    /// `+0x20`: the pending array's address (`0` none).
    pub pend_ptr: u32,
    /// `+0x20` / `+0x24`: the array of pending record handles and its count; `+0x28` is [`TransformCache::pend_cap`].
    pub pend: Vec<u32>,
    /// `+0x28`: the capacity of the pending array.
    pub pend_cap: i32,
    /// `+0x2C`: the entry array's address (`0` none).
    pub entries_ptr: u32,
    /// `+0x2C` / `+0x30`: the entry array (seven words each) and its count; `+0x34` is [`TransformCache::entries_cap`].
    pub entries: Vec<[u32; 7]>,
    /// `+0x34`: the capacity of the entry array.
    pub entries_cap: i32,
    /// `+0x38`.
    pub field_38: u32,
}

impl TransformCache {
    /// `0x6C6220` (the constructor of the static object): `+4 &= 0xFC`, `+0x10` = 0, every word from `+0x14` to `+0x38`
    /// = 0.
    pub fn construct(&mut self) {
        self.flags &= 0xFC;
        self.flag_10 = 0;
        self.clear_pointers();
    }

    /// The ten stores `0x6C6220` and `0x6C6E70` share: `+0x14..+0x38` = 0.
    fn clear_pointers(&mut self) {
        self.index_pool = 0;
        self.pool_ptr = 0;
        self.pool.clear();
        self.free_head = 0;
        self.pend_ptr = 0;
        self.pend.clear();
        self.pend_cap = 0;
        self.entries_ptr = 0;
        self.entries.clear();
        self.entries_cap = 0;
        self.field_38 = 0;
    }

    /// `0x6C6E20` (vtable slot 8, `ecx` = the cache, `ret 4`): the bytes the cache's allocations take: [`INDEX_POOL_SIZE`]
    /// with `+0x14`, [`POOL_BYTES`] with `+0x18`, `+0x28` * 4 with `+0x20` and `+0x34` * 28 with `+0x2C`. Arithmetic in 32 bits.
    pub fn required_bytes(&self) -> u32 {
        let mut n = 0u32;
        if self.index_pool != 0 {
            n = INDEX_POOL_SIZE;
        }
        if self.pool_ptr != 0 {
            n = n.wrapping_add(POOL_BYTES);
        }
        if self.pend_ptr != 0 {
            n = n.wrapping_add((self.pend_cap as u32).wrapping_mul(4));
        }
        if self.entries_ptr != 0 {
            n = n.wrapping_add((self.entries_cap as u32).wrapping_mul(RECORD_BYTES));
        }
        n
    }

    /// `0x6C6E70` (vtable slot 4, `ecx` = the cache): calls the slot `0x6C6FB0`, then every word from `+0x14` to `+0x38` = 0.
    pub fn release(&mut self, host: &mut dyn TransformHost) {
        host.slot_6c6fb0();
        self.clear_pointers();
    }

    /// `0x6C7000` (`edi` = the cache): links the [`POOL_RECORDS`] records of the pool into the free list. Record `i` gets key 0
    /// and a link to record `i + 1`, the last a link of 0; `+0x1C` = the first record.
    pub fn link_free_list(&mut self) {
        self.pool.resize(POOL_RECORDS, PoolRecord::default());
        for i in 0..POOL_RECORDS {
            self.pool[i].key = 0;
            self.pool[i].body[0] = if i + 1 < POOL_RECORDS { i as u32 + 2 } else { 0 };
        }
        self.free_head = 1;
    }

    /// `0x6C6EB0` (vtable slot 10, `ecx` = the cache, `index` = the object at `+0x14`): clears the index pool's `0x200` slots
    /// and its `+0` word, relinks the free list ([`TransformCache::link_free_list`]), then `+0x24`, `+0x30` and `+0x38` = 0.
    pub fn reset(&mut self, index: &mut IndexPool) {
        index.slots.clear();
        index.slots.resize(INDEX_SLOTS, 0);
        index.head = 0;
        self.link_free_list();
        self.pend.clear();
        self.entries.clear();
        self.field_38 = 0;
    }

    /// `0x6C66F0` (`edx` = the key, `ecx` = the address of 20 payload bytes): takes the head of the free list, or returns
    /// `None` when it is empty. The record gets `key`, the payload in `+4..+0x18`, `+0x18` = 0, `+0x20` = `+0x38` of the cache,
    /// `+0x24` = 0; `0x50B250` is then called with the word at `+0x14`. Returns the record's index.
    pub fn take_record(&mut self, key: u32, payload: &[u32; 5], host: &mut dyn TransformHost) -> Option<u32> {
        if self.free_head == 0 {
            return None;
        }
        let at = (self.free_head - 1) as usize;
        self.free_head = self.pool.get(at)?.body[0];
        let field_38 = self.field_38;
        let rec = self.pool.get_mut(at)?;
        rec.body = *payload;
        rec.key = key;
        rec.flag_18 = 0;
        rec.field_20 = field_38;
        rec.flag_24 = 0;
        host.index_insert(self.index_pool, at as u32);
        Some(at as u32)
    }

    /// `0x6C67B0` (`edx` = a record, `xmm0` = a float): stores the float at `edx + 0x1C` (`stored_priority`), looks `record` up
    /// in the pending array (`+0x20`, count `+0x24`) and appends it when it is absent and the count is below the capacity
    /// (`+0x28`, a signed compare).
    pub fn add_pending(&mut self, record: u32, priority: f32, stored_priority: &mut f32) {
        *stored_priority = priority;
        if self.pend.contains(&record) {
            return;
        }
        if (self.pend.len() as i32) < self.pend_cap {
            self.pend.push(record);
        }
    }

    /// `0x6C6AD0` (`edi` = the cache, `id` one stack argument, `table` the array behind `[0x1176140]`: element `k` is the word at
    /// `[[ptr + 0x20] + k * 4 + 4]`, `None` when `[0x1176140]` is 0): removes the first entry whose first word resolves to `id`,
    /// by copying the last entry over it. The word resolves, with bit 31 set, to `0x6CDAF0(w & 0x3FFFFFFF)`'s object word at
    /// `+0x20` (0 when there is no object); with bit 30 set (bit 31 clear), to `table[w & 0x3FFFFFFF]` when the table exists and the
    /// index is at most `0x1FF` (else 0); otherwise to `w & 0x3FFFFFFF`.
    pub fn remove_by_id(&mut self, id: u32, table: Option<&[u32]>, host: &mut dyn TransformHost) {
        for i in 0..self.entries.len() {
            let w = self.entries[i][0];
            let low = w & 0x3FFF_FFFF;
            let resolved = if w & 0x8000_0000 != 0 {
                host.object_key(low).unwrap_or(0)
            } else if w & 0x4000_0000 != 0 {
                match table {
                    Some(t) if low <= 0x1FF => t.get(low as usize).copied().unwrap_or(0),
                    _ => 0,
                }
            } else {
                low
            };
            if resolved == id {
                let last = self.entries.len() - 1;
                self.entries[i] = self.entries[last];
                self.entries.pop();
                return;
            }
        }
    }

    /// `0x6C6A50`: walks the entry array and removes every entry `0x6F9260` answers true for, by copying the last entry over
    /// it and shortening the array; the entry copied in is asked about next. `entry_expired` is called once per look.
    pub fn drop_expired(&mut self, host: &mut dyn TransformHost) {
        let mut i = 0usize;
        while (i as i32) < self.entries.len() as i32 {
            let entry = self.entries[i];
            if host.entry_expired(&entry) {
                let last = self.entries.len() - 1;
                self.entries[i] = self.entries[last];
                self.entries.pop();
            } else {
                i += 1;
            }
        }
    }
}

/// `0x6C7030` (`ecx` = the count, `esi` = the array of record handles): sorts `handles` in place by the float at `+0x1C` of
/// each record (`priority`), largest first, with an explicit stack of `(lo, hi)` ranges: the middle element is the pivot; `i`
/// advances while `pivot > key[i]`, `j` retreats while `key[j] > pivot`; a pair out of place is swapped; the left range is
/// pushed before the right one. A compare with a NaN is false. Returns the number of swaps; a count of 1 or less returns 0.
pub fn sort_by_priority(handles: &mut [u32], priority: &dyn Fn(u32) -> f32) -> u32 {
    let mut swaps = 0u32;
    let n = handles.len() as i32;
    if n <= 1 {
        return 0;
    }
    let mut stack: Vec<(i32, i32)> = vec![(0, n - 1)];
    while let Some((l, r)) = stack.pop() {
        let mid = (l + r) >> 1;
        let pivot = priority(handles[mid as usize]);
        let mut i = l;
        let mut j = r;
        if l <= r {
            loop {
                while pivot > priority(handles[i as usize]) {
                    i += 1;
                }
                while priority(handles[j as usize]) > pivot {
                    j -= 1;
                }
                if i > j {
                    break;
                }
                handles.swap(i as usize, j as usize);
                swaps += 1;
                i += 1;
                j -= 1;
                if i > j {
                    break;
                }
            }
        }
        if l < j {
            stack.push((l, j));
        }
        if i < r {
            stack.push((i, r));
        }
    }
    swaps
}

/// Slots in the net state table: the loop count of `0x6C71D0` and `0x6C7280`, and the array count of the constructor.
pub const CHANNELS: usize = 0x386;
/// The bytes of one slot, the stride of `0x6C7880` (`ecx + ecx*2`, scaled by 8).
pub const CHANNEL_BYTES: usize = 0x18;
/// Slots `0x6C7880` searches by key (`cmp ax,0x384`).
pub const CHANNEL_SEARCH: u16 = 0x384;
/// The modulus of the cursor step in `0x6C7880` (`mov ecx,0x383`).
pub const CHANNEL_WRAP: i32 = 0x383;

/// One slot of the net state table (`0x18` bytes from `+0x20`; vtable `0xBB0A34` at `+0`, not modelled).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChannelSlot {
    /// `+4`: the key `0x6C7880` searches for.
    pub key: u32,
    /// `+8`.
    pub id: u16,
    /// `+0xA`: bits 0..2 the kind, `0x8` in use.
    pub flags: u16,
    /// `+0x14`: bit 0 cleared by the element constructor `0x6C71B0`; bit 1 set by `0x6C7320`.
    pub flags_14: u8,
}

impl ChannelSlot {
    /// `0x6C71B0` (`ecx` = the slot, the element constructor `0x6C7120` hands the array constructor): `+0x14 &= 0xFE`.
    pub fn construct(&mut self) {
        self.flags_14 &= 0xFE;
    }
}

/// The calls the net state table's functions make into code outside this file.
pub trait ChannelHost {
    /// The slot's vtable `+4` (`0x6F9D50` for the element vtable), called by `0x6C71D0` once per slot, `ecx` = the slot.
    fn slot_init(&mut self, index: u32);
    /// The slot's vtable `+8` (`0x6F9D50`), called by `0x6C7280` once per slot.
    fn slot_shutdown(&mut self, index: u32);
    /// `0x60CFC0` (one stack argument: the address of the id word at `+0x5554` / `+0x11018`): `id` is the word there.
    fn release_id(&mut self, id: i32);
    /// `0x700650` (one stack argument).
    fn call_700650(&mut self, arg: u32);
}

/// The 902-channel net state table, the static `0x14F9F48` that `[0x1176164]` holds (`0x5558` bytes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetStateTable {
    /// `+4`: the byte `0x6C7120` masks with `0xFC`.
    pub flags: u8,
    /// `+0x10`.
    pub flag_10: u8,
    /// `+0x18`.
    pub flag_18: u8,
    /// `+0x1C`.
    pub word_1c: u32,
    /// `+0x20`: [`CHANNELS`] slots.
    pub slots: Vec<ChannelSlot>,
    /// `+0x54B0`: `0x80` bytes cleared by the init and the shutdown.
    pub block: Vec<u8>,
    /// `+0x5530`: four qwords cleared by the init and the shutdown.
    pub quad: [u64; 4],
    /// `+0x5550`.
    pub flag_5550: u8,
    /// `+0x5551`.
    pub flag_5551: u8,
    /// `+0x5552`.
    pub flag_5552: u8,
    /// `+0x5553`.
    pub flag_5553: u8,
    /// `+0x5554`: the id taken from the mask `[0x124AF14]` as `~index`, or 0.
    pub mask_id: i32,
}

impl Default for NetStateTable {
    fn default() -> NetStateTable {
        NetStateTable {
            flags: 0,
            flag_10: 0,
            flag_18: 0,
            word_1c: 0,
            slots: vec![ChannelSlot::default(); CHANNELS],
            block: vec![0; 0x80],
            quad: [0; 4],
            flag_5550: 0,
            flag_5551: 0,
            flag_5552: 0,
            flag_5553: 0,
            mask_id: 0,
        }
    }
}

/// Takes the lowest clear bit of the id mask `[0x124AF14]` as `0x6C71D0` (`0x6C71F1..0x6C7276`) and `0x6C8230`
/// (`0x6C8254..0x6C8280`) do: the id stored is `~index` with the bit set in the mask, or `0` when all 32 bits are set.
pub fn take_mask_id(mask: &mut u32) -> i32 {
    let mut index = 0u32;
    while index < 0x20 {
        if *mask & (1u32 << index) == 0 {
            *mask |= 1u32 << index;
            return !(index as i32);
        }
        index += 1;
    }
    0
}

impl NetStateTable {
    /// `0x6C7120`: `+4 &= 0xFC`, `+0x10` = 0, the element constructor `0x6C71B0` over the [`CHANNELS`] slots (through the
    /// array constructor `0x401860`), `+0x5554` = 0, `+0x5553` = 0, `+0x18` = 0, `+0x1C` = 1.
    pub fn construct(&mut self) {
        self.flags &= 0xFC;
        self.flag_10 = 0;
        for slot in self.slots.iter_mut() {
            slot.construct();
        }
        self.mask_id = 0;
        self.flag_5553 = 0;
        self.flag_18 = 0;
        self.word_1c = 1;
    }

    /// The tail both `0x6C71D0` and `0x6C7280` end with: `+0x54B0` `0x80` bytes and the four qwords at `+0x5530` cleared.
    fn clear_tail(&mut self) {
        self.block.clear();
        self.block.resize(0x80, 0);
        self.quad = [0; 4];
    }

    /// `0x6C71D0` (`ecx` = the table): calls each slot's init, takes an id from `mask`, sets `+0x5550` = 0, `+0x5551` = 0,
    /// `+0x5552` = 1, `+0x5553` = 0 and clears the tail.
    pub fn init(&mut self, mask: &mut u32, host: &mut dyn ChannelHost) {
        for i in 0..CHANNELS {
            host.slot_init(i as u32);
        }
        self.mask_id = take_mask_id(mask);
        self.flag_5550 = 0;
        self.flag_5551 = 0;
        self.flag_5552 = 1;
        self.flag_5553 = 0;
        self.clear_tail();
    }

    /// `0x6C7280` (`ecx` = the table): `0x60CFC0` is called with the id word, which is then 0; each slot's shutdown;
    /// `+0x5550` = 0, `+0x5551` = 0, `+0x5552` = 1; when `+0x5553` is set `0x700650(1)` is called and it is cleared; the tail is
    /// cleared.
    pub fn shutdown(&mut self, host: &mut dyn ChannelHost) {
        host.release_id(self.mask_id);
        self.mask_id = 0;
        for i in 0..CHANNELS {
            host.slot_shutdown(i as u32);
        }
        let pending = self.flag_5553 != 0;
        self.flag_5550 = 0;
        self.flag_5551 = 0;
        self.flag_5552 = 1;
        if pending {
            host.call_700650(1);
            self.flag_5553 = 0;
        }
        self.clear_tail();
    }

    /// `0x6C7320` (vtable `0xBCF750` slot 13, `ecx` = the table + `0x14`, one unused stack argument): with `server`
    /// (`[0xDFBD78]` non-zero) each slot of the first `0x386` with bit `0x8` of `+0xA` set gets bit 1 of `+0x14` set; then
    /// `+0x54B0` `0x80` bytes and the four qwords at `+0x5530` are cleared (the server flag is read once, at the start).
    pub fn mark_resend(&mut self, server: bool) {
        if server {
            for slot in self.slots.iter_mut() {
                if slot.flags & 0x8 != 0 {
                    slot.flags_14 |= 0x2;
                }
            }
        }
        self.clear_tail();
    }

    /// `0x6C7880` (`edi` = the table, `edx` = the key, `[0x1176194]` the cursor): the index of the first of the first `0x384`
    /// slots whose key is `key`; otherwise the first slot from the cursor onward (wrapping `index + 1` modulo `0x383`) whose
    /// `+0xA` bit `0x8` is clear, stored as the new cursor; `0` when the walk returns to the cursor with every slot in use
    /// (the cursor is then left). A cursor outside the table reads past it in the exe; here it reads as an unused slot.
    pub fn find_slot(&self, key: u32, cursor: &mut u16) -> u16 {
        let mut i: u16 = 0;
        loop {
            if self.slots.get(i as usize).map(|s| s.key) == Some(key) {
                return i;
            }
            i = i.wrapping_add(1);
            if i >= CHANNEL_SEARCH {
                break;
            }
        }
        let start = *cursor;
        let in_use = |at: u16| self.slots.get(at as usize).is_some_and(|s| s.flags & 0x8 != 0);
        if !in_use(start) {
            return start;
        }
        let mut at = start;
        loop {
            let next = (i32::from(at) + 1) % CHANNEL_WRAP;
            at = next as u16;
            if at == start {
                return 0;
            }
            if !in_use(at) {
                *cursor = at;
                return at;
            }
        }
    }
}
