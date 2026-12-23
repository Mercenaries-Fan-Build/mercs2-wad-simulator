//! The replication tables of the network manager's band: the inventory replication cache (static `0x14A2824`, vtable
//! `0xBCF6F8`) and the 902-channel net state table (`[0x1176164]`, vtables `0xBCF724` / `0xBCF750`), exe
//! `0x6C6220..0x6C8330`.
//!
//! The cache replicates the `RuntimeInventory` container (`0x17BF3D8`, hash part at `+0x18` = `0x17BF3F0`, records of
//! `0x30` bytes): of each record the primary (`+0`), the secondary (`+4`), the last primary (`+0xC`), the last secondary
//! (`+0x10`) and the vehicle weapon (`+8`), in that order.
//!
//! Pointers into the exe's pools are indices here: a record handle is the record's index in [`InventoryCache::pool`], a
//! link is `index + 1` with `0` for none. Vtable words are not modelled.

/// Records in the inventory cache's pool: the loop count of `0x6C7000`.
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

/// One record of the pool at `+0x18` of the inventory cache (`0x28` bytes). While it is free, `inventory[0]` (`+4`) is the
/// link to the next free record (`index + 1`, `0` for none), as `0x6C7000` writes it; `0x6C66F0` overwrites `inventory` with
/// the caller's 20 bytes when it takes the record.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PoolRecord {
    /// `+0`: the key `0x6C66F0` stores from `edx`; `0x6C7000` clears it.
    pub key: u32,
    /// `+4..+0x18`: the replicated words: primary (`+4`), secondary (`+8`), last primary (`+0xC`), last secondary
    /// (`+0x10`), vehicle weapon (`+0x14`).
    pub inventory: [u32; 5],
    /// `+0x18`: cleared by `0x6C66F0`.
    pub flag_18: u8,
    /// `+0x1C`: the send priority, a float's bits, stored by `0x6C67B0` and the sweep of `0x6C6280` (`0x6C65DE`) and read by
    /// the sort `0x6C7030`. Neither `0x6C66F0` nor `0x6C7000` writes it, so it stays with the record.
    pub priority_bits: u32,
    /// `+0x20`: the cache's `+0x38` word at the time of the take.
    pub field_20: u32,
    /// `+0x24`: cleared by `0x6C66F0`.
    pub flag_24: u8,
    /// `+0x25`: the byte `0x6C67F0` hands `0x6C6D90`.
    pub tag_25: u8,
}

/// The object at `[+0x14]` of the inventory cache (`0x1008` bytes), a key to record map: a count word at `+0`, the value
/// of a key that is not there at `+4`, `0x200` values from `+8` and their `0x200` keys from `+0x808` (probed by
/// `0x8242B0`). `0x6C6EB0` clears `+0` and the keys. A value is a record handle: `index + 1`, `0` for none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexPool {
    /// `+0`.
    pub head: u32,
    /// `+4`: the value slot `0x6C6760` reads when the key is not there.
    pub absent: u32,
    /// `+8`: [`INDEX_SLOTS`] values.
    pub values: Vec<u32>,
    /// `+0x808`: [`INDEX_SLOTS`] keys, `0` empty.
    pub slots: Vec<u32>,
}

impl Default for IndexPool {
    fn default() -> IndexPool {
        IndexPool { head: 0, absent: 0, values: vec![0; INDEX_SLOTS], slots: vec![0; INDEX_SLOTS] }
    }
}

/// The calls the inventory cache's functions make into code outside this file: the SecuROM slot `0x6C6FB0` and the index
/// pool's insert `0x50B250`.
pub trait InventoryHost {
    /// `0x6C6FB0`, a jump through the SecuROM slot `[0x245977C]`, called with no argument by `0x6C6E70`.
    fn slot_6c6fb0(&mut self);
    /// `0x50B250` (`ecx` = the word at `+0x14`, one stack argument: the address of a local that holds the record):
    /// `0x6C66F0` calls it once per record it takes. `record` is the pool index.
    fn index_insert(&mut self, container: u32, record: u32);
    /// `0x6F9260`, called with the address of the received update at `+0x2C` + `i * 0x1C` by `0x6C6A50` (and with the one
    /// `0x6C6910` was handed): it applies the update to the `RuntimeInventory` record its id names, and true says the
    /// update is used up and is not kept (INFERRED from the branches of `0x6F9260`, not from its callees).
    fn apply_update(&mut self, update: &[u32; 7]) -> bool;
    /// `0x6CDAF0` (`0x6C6AD0`, id word with bit 31 set): the object for the low 30 bits, and its word at `+0x20`.
    fn object_key(&mut self, id: u32) -> Option<u32>;
}

/// `[0xB9B664]`: `1.0`.
pub const PRIORITY_ONE: f32 = 1.0;
/// Records `0x6C67F0` sends in one call (`mov [esp+0xc],5` at `0x6C6804`).
pub const SENDS_PER_DRAIN: usize = 5;

/// The calls `0x6C6640` makes into code outside this file.
pub trait PriorityHost {
    /// `0x648D80` on the table `0xDF9BE0` and the two array reads behind it (`[0xDF9BF4]`, `[0xDF9BD4]`): the object of
    /// `guid`'s row, `None` when there is no row or its pointer is 0.
    fn row_object(&mut self, guid: u32) -> Option<u32>;
    /// `0x6CDBF0` (a jump through the SecuROM slot `[0x245A3E4]`, `eax` = the object): the word at `+0x20` of what it
    /// returns, `None` when it returns 0.
    fn object_guid(&mut self, object: u32) -> Option<u32>;
    /// `0x665AF0` (`edi` = the guid): the position, `None` when it answers false.
    fn position(&mut self, guid: u32) -> Option<[f32; 3]>;
    /// `0x424770(viewers, point)`: the `xmm0` it leaves. `point` is the position and the radius of the local whose vtable
    /// word is `0xBA8FE4`.
    fn score(&mut self, viewers: u32, position: [f32; 3], radius: f32) -> f32;
}

/// `0x6C6640` (`eax` = the guid, one stack argument): the send priority of the object. [`PRIORITY_ONE`] when the object
/// of the guid's row answers with the same guid; `0` when the guid has no position; otherwise `0x424770`'s score of the
/// viewer list against a point of radius [`PRIORITY_ONE`] at the position.
pub fn send_priority(guid: u32, viewers: u32, host: &mut dyn PriorityHost) -> f32 {
    if is_player_object(guid, host) {
        return PRIORITY_ONE;
    }
    match host.position(guid) {
        Some(position) => host.score(viewers, position, PRIORITY_ONE),
        None => 0.0,
    }
}

/// `0x6CD880` (`edi` = the guid), and the same test inline in `0x6C6280` and `0x6C6640`: the object of the guid's row
/// answers with the same guid.
pub fn is_player_object(guid: u32, host: &mut dyn PriorityHost) -> bool {
    match host.row_object(guid) {
        Some(object) => host.object_guid(object) == Some(guid),
        None => false,
    }
}

/// The calls `0x6C6D90` makes into code outside this file.
pub trait UpdateHost {
    /// `0x6C61C0` (a jump through the SecuROM slot `[0x245910C]`, `eax` = the guid, one stack argument: the 28-byte local):
    /// the local as the call leaves it, `None` when it answers false.
    fn build_update(&mut self, guid: u32) -> Option<[u32; 7]>;
    /// `0x6F8FD0` (`edi` = the local; `ecx`, `edx` and three stack arguments: the five words of `source` in the order
    /// words 1, 2, then 0, 3, 4): writes the five words into the local and `0` into its byte `+4` (`0x6F90D8`).
    fn fill_update(&mut self, source: &[u32; 5], update: &mut [u32; 7]);
    /// `0x6CDAC0`: the number of players.
    fn player_count(&mut self) -> i32;
    /// `[[[[0x1176184] + 0x24] + 0x5EC4] + 0x94]`: the word `0x6BC730` is handed, `None` when `[[0x1176184] + 0x24]` is 0.
    fn session_peer(&mut self) -> Option<u32>;
    /// `0x6BC730` (`eax` = 1 on the server, else 0; the peer and the local).
    fn queue_update(&mut self, server: bool, peer: u32, update: &[u32; 7]);
}

/// `0x6C6D90` (a jump through the SecuROM slot `[0x245EB18]`, body `0x35A0000` in the memory dumps; `esi` = the source
/// words or 0, two stack arguments: the guid and a byte): builds the update of `guid` (`0x6C61C0`), stores `tag` at `+5`,
/// fills it from `source` or else stores 1 at `+4`, and with more than one player and a session object queues it
/// (`0x6BC730`).
pub fn send_update(guid: u32, tag: u8, source: Option<&[u32; 5]>, server: bool, host: &mut dyn UpdateHost) {
    let Some(mut update) = host.build_update(guid) else {
        return;
    };
    update[1] = (update[1] & !0xFF00) | (u32::from(tag) << 8);
    match source {
        Some(words) => host.fill_update(words, &mut update),
        None => update[1] = (update[1] & !0xFF) | 1,
    }
    if host.player_count() <= 1 {
        return;
    }
    if let Some(peer) = host.session_peer() {
        host.queue_update(server, peer, &update);
    }
}

/// The calls `0x6C67F0` and what it calls make into code outside this file.
pub trait DrainHost: UpdateHost {
    /// `0x6654B0`: the engine word of a stored id.
    fn resolve_id(&mut self, id: u32) -> u32;
    /// `0x50B4B0` (`ecx` = the key, `edi` = the index pool): takes the key out of the map.
    fn index_remove(&mut self, key: u32);
}

/// `0x6C6170` (a jump through a SecuROM slot, body `0x2909000` in the memory dumps; `eax` = the address of the word), the
/// same code `0x6C6AD0` holds inline: the engine id a stored word stands for. With bit 31 set, the word at `+0x20` of
/// `0x6CDAF0(w & 0x3FFFFFFF)`'s object (0 with no object); with bit 30 set, `table[w & 0x3FFFFFFF]` when the table exists
/// and the index is at most `0x1FF`, else 0; otherwise `w & 0x3FFFFFFF`.
pub fn resolve_word(w: u32, table: Option<&[u32]>, host: &mut dyn InventoryHost) -> u32 {
    let low = w & 0x3FFF_FFFF;
    if w & 0x8000_0000 != 0 {
        host.object_key(low).unwrap_or(0)
    } else if w & 0x4000_0000 != 0 {
        match table {
            Some(t) if low <= 0x1FF => t.get(low as usize).copied().unwrap_or(0),
            _ => 0,
        }
    } else {
        low
    }
}

/// The calls `0x6C6910` makes into code outside this file, past those of [`InventoryHost`].
pub trait ReceiveHost: InventoryHost {
    /// `0x648D80` on the table `0xDF9160` and the two array reads behind it: the word of `guid`'s row, `0` with no row.
    fn row_word(&mut self, guid: u32) -> u32;
    /// `0x6C6BF0` (a jump through a SecuROM slot no memory dump resolves; `edi` = the record's `+4`, `esi` = a local): the
    /// five words behind the pointer it returns.
    fn expected_words(&mut self, payload: &[u32; 5]) -> [u32; 5];
    /// `0x6F90E0` (`ecx` = the update, `edx` = the row word, `esi` = a local): the five words it writes there.
    fn update_words(&mut self, update: &[u32; 7], row: u32) -> [u32; 5];
}

/// The calls `0x6C6280` makes into code outside this file, past those of the traits it is built on.
pub trait ScanHost: InventoryHost + PriorityHost + DrainHost {
    /// `0x70F640` (`esi` = a local it fills): the viewer list [`PriorityHost::score`] is handed.
    fn viewers(&mut self) -> u32;
    /// `0x6CD960(0)`: the player index of the first local player.
    fn local_slot(&mut self) -> i32;
    /// `0x6CDAF0(i)`: the player object's words, `None` when it returns 0.
    fn player_words(&mut self, i: i32) -> Option<PlayerWords>;
    /// The next row of the `RuntimeInventory` container at `0x17BF3F0` as `0x407610` walks its key table: the key and the
    /// first five words of its record (primary, secondary, vehicle weapon, last primary, last secondary), `None` past the
    /// last one.
    fn next_row(&mut self) -> Option<(u32, [u32; 5])>;
    /// `0x5857E0` (`eax` = the guid, `ecx` = `0x17C02D8`): the word at `+0x18` of the guid's row, `None` with no row.
    fn row_flags(&mut self, guid: u32) -> Option<u16>;
    /// `0x6B2E80` (`ecx` = the guid): the value the table behind `[0x1176140]` maps it to, `-1` when there is none.
    fn table_value(&mut self, guid: u32) -> i32;
    /// `0x6C6C30`, a jump through the SecuROM slot `[0x245A484]` that no memory dump resolves (`eax` = the guid, `edi` =
    /// the address of payload word 3, one stack argument: the address of payload word 2).
    fn fill_missing(&mut self, guid: u32, word_2: &mut u32, word_3: &mut u32);
}

/// The globals `0x6C6280` reads: it does nothing unless the first three are all set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScanFlags {
    /// `[0xDFBD74]`.
    pub net: bool,
    /// `[0xDFBD75]`.
    pub flag_75: bool,
    /// `[0xDFBD8B]` (written at `0xA7CBAD`).
    pub flag_8b: bool,
    /// `[0xDFBD77]`.
    pub client: bool,
    /// `[0xDFBD78]`.
    pub server: bool,
}

/// The inventory replication cache, the static object at `0x14A2824` (vtable `0xBCF6F8`), `0x3C` bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InventoryCache {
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
    /// `+0x20` / `+0x24`: the array of pending record handles and its count; `+0x28` is [`InventoryCache::pend_cap`].
    pub pend: Vec<u32>,
    /// `+0x28`: the capacity of the pending array.
    pub pend_cap: i32,
    /// `+0x2C`: the entry array's address (`0` none).
    pub entries_ptr: u32,
    /// `+0x2C` / `+0x30`: the array of received updates not yet used up (seven words each) and its count; `+0x34` is [`InventoryCache::entries_cap`].
    pub entries: Vec<[u32; 7]>,
    /// `+0x34`: the capacity of the entry array.
    pub entries_cap: i32,
    /// `+0x38`.
    pub field_38: u32,
}

impl InventoryCache {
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
    pub fn release(&mut self, host: &mut dyn InventoryHost) {
        host.slot_6c6fb0();
        self.clear_pointers();
    }

    /// `0x6C7000` (`edi` = the cache): links the [`POOL_RECORDS`] records of the pool into the free list. Record `i` gets key 0
    /// and a link to record `i + 1`, the last a link of 0; `+0x1C` = the first record.
    pub fn link_free_list(&mut self) {
        self.pool.resize(POOL_RECORDS, PoolRecord::default());
        for i in 0..POOL_RECORDS {
            self.pool[i].key = 0;
            self.pool[i].inventory[0] = if i + 1 < POOL_RECORDS { i as u32 + 2 } else { 0 };
        }
        self.free_head = 1;
    }

    /// `0x6C6EB0` (vtable slot 10, `ecx` = the cache, `index` = the object at `+0x14`): clears the index pool's `0x200` slots
    /// and its `+0` word, relinks the free list ([`InventoryCache::link_free_list`]), then `+0x24`, `+0x30` and `+0x38` = 0.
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
    pub fn take_record(&mut self, key: u32, payload: &[u32; 5], host: &mut dyn InventoryHost) -> Option<u32> {
        if self.free_head == 0 {
            return None;
        }
        let at = (self.free_head - 1) as usize;
        self.free_head = self.pool.get(at)?.inventory[0];
        let field_38 = self.field_38;
        let rec = self.pool.get_mut(at)?;
        rec.inventory = *payload;
        rec.key = key;
        rec.flag_18 = 0;
        rec.field_20 = field_38;
        rec.flag_24 = 0;
        host.index_insert(self.index_pool, at as u32);
        Some(at as u32)
    }

    /// `0x6C67B0` (`edx` = a record, `xmm0` = a float): stores the float at `edx + 0x1C`, looks `record` up in the pending
    /// array (`+0x20`, count `+0x24`) and appends it when it is absent and the count is below the capacity (`+0x28`, a
    /// signed compare).
    pub fn add_pending(&mut self, record: u32, priority: f32) {
        match self.pool.get_mut(record as usize) {
            Some(rec) => rec.priority_bits = priority.to_bits(),
            None => println!("net state: 0x6C67B0 record {record} is outside the pool: its priority is not stored"),
        }
        if self.pend.contains(&record) {
            return;
        }
        if (self.pend.len() as i32) < self.pend_cap {
            self.pend.push(record);
        }
    }

    /// `0x6C6760` (a jump through the SecuROM slot `[0x245DD44]`, body `0x2F40000` in the memory dumps; `ecx` = the key):
    /// looks `key` up in the index pool; when the value is a record, clears the record's key, puts it at the head of the
    /// free list and takes `key` out of the pool (`0x50B4B0`).
    pub fn release_record(&mut self, key: u32, index: &IndexPool, host: &mut dyn DrainHost) {
        let value = match mercs2_formats::shader_registry::pool_find(key, &index.slots) {
            Some(slot) => index.values.get(slot).copied().unwrap_or(0),
            None => index.absent,
        };
        if value == 0 {
            return;
        }
        let Some(rec) = self.pool.get_mut((value - 1) as usize) else {
            println!("net state: 0x6C6760 record handle {value} of key 0x{key:08X} is outside the pool: left alone");
            return;
        };
        rec.key = 0;
        rec.inventory[0] = self.free_head;
        self.free_head = value;
        host.index_remove(key);
    }

    /// `0x6C67F0`: sorts the pending records by priority ([`sort_by_priority`]) and sends the first
    /// [`SENDS_PER_DRAIN`] of them or all, if fewer. A record with `+0x18` set is sent without source words and released
    /// ([`InventoryCache::release_record`]); otherwise the words are its `+4..+0x10` through `0x6654B0` and its `+0x14`.
    /// After each send the last pending handle is copied over the sent one and the count drops by one; the loop's index
    /// still advances over the array as it then stands, past the count when it has fallen below it.
    pub fn drain_pending(&mut self, index: &IndexPool, server: bool, host: &mut dyn DrainHost) {
        if self.pend.is_empty() {
            return;
        }
        // a handle past the pool orders as 0 and is refused below before anything of it is sent
        let pool = &self.pool;
        let priority = |h: u32| pool.get(h as usize).map_or(0.0, |r| f32::from_bits(r.priority_bits));
        sort_by_priority(&mut self.pend, &priority);
        let sends = self.pend.len().min(SENDS_PER_DRAIN);
        let mut count = self.pend.len();
        for i in 0..sends {
            let handle = self.pend[i];
            let Some(rec) = self.pool.get(handle as usize).copied() else {
                println!("net state: 0x6C67F0 pending handle {handle} is outside the pool: not sent");
                return;
            };
            let source = (rec.flag_18 == 0).then(|| {
                let [a, b, c, d, e] = rec.inventory;
                [host.resolve_id(a), host.resolve_id(b), host.resolve_id(c), host.resolve_id(d), e]
            });
            send_update(rec.key, rec.tag_25, source.as_ref(), server, host);
            if rec.flag_18 != 0 {
                self.release_record(rec.key, index, host);
            }
            count -= 1;
            self.pend[i] = self.pend[count];
        }
        self.pend.truncate(count);
    }

    /// `0x6C6910` (`eax` = the cache, one stack argument: a 28-byte update). With the byte at `+5` not 0, the entry of the
    /// update's id is removed ([`InventoryCache::remove_by_id`]), and unless `0x6F9260` answers true for the update it is
    /// appended while the count is below the capacity (a signed compare). With the byte 0, the record the index pool maps
    /// the id to gets `+0x24` = 1 when the words `0x6C6BF0` gives for its payload differ from those `0x6F90E0` reads of the
    /// update.
    pub fn receive_update(&mut self, update: &[u32; 7], table: Option<&[u32]>, index: &IndexPool, host: &mut dyn ReceiveHost) {
        let id = resolve_word(update[0], table, host);
        if update[1] & 0xFF00 != 0 {
            self.remove_by_id(id, table, host);
            if !host.apply_update(update) &&(self.entries.len() as i32) < self.entries_cap {
                self.entries.push(*update);
            }
            return;
        }
        let value = match mercs2_formats::shader_registry::pool_find(id, &index.slots) {
            Some(slot) => index.values.get(slot).copied().unwrap_or(0),
            None => index.absent,
        };
        if value == 0 {
            return;
        }
        let row = host.row_word(id);
        let Some(rec) = self.pool.get_mut((value - 1) as usize) else {
            println!("net state: 0x6C6910 record handle {value} of id 0x{id:08X} is outside the pool: left alone");
            return;
        };
        let expected = host.expected_words(&rec.inventory);
        if expected != host.update_words(update, row) {
            rec.flag_24 = 1;
        }
    }

    /// `0x6C6AD0` (`edi` = the cache, `id` one stack argument, `table` the array behind `[0x1176140]`: element `k` is the word at
    /// `[[ptr + 0x20] + k * 4 + 4]`, `None` when `[0x1176140]` is 0): removes the first entry whose first word resolves to `id`,
    /// by copying the last entry over it. The word resolves, with bit 31 set, to `0x6CDAF0(w & 0x3FFFFFFF)`'s object word at
    /// `+0x20` (0 when there is no object); with bit 30 set (bit 31 clear), to `table[w & 0x3FFFFFFF]` when the table exists and the
    /// index is at most `0x1FF` (else 0); otherwise to `w & 0x3FFFFFFF`.
    pub fn remove_by_id(&mut self, id: u32, table: Option<&[u32]>, host: &mut dyn InventoryHost) {
        for i in 0..self.entries.len() {
            if resolve_word(self.entries[i][0], table, host) == id {
                let last = self.entries.len() - 1;
                self.entries[i] = self.entries[last];
                self.entries.pop();
                return;
            }
        }
    }

    /// `0x6C6280` (no arguments; the cache is the static object), the per-frame scan. With `[0xDFBD74]`, `[0xDFBD75]`
    /// and `[0xDFBD8B]` set: applies the received updates and drops the used-up ones, builds the viewer list, inverts `+0x38` and walks the rows of
    /// `0x17BF3F0` (`+0x18` of the RuntimeInventory container `0x17BF3D8`), five words each. A row is taken when its key is a player's character whose row has a bit of `0x3000` set, or is not
    /// a player's character and is either outside the `0x4` range of the top nibble or in the `0x6B2E80` table. The
    /// payload is the row's words `0, 1, 3, 4, 2`; when word 2 or 3 of it is 0, `0x6C6C30` is called to write them.
    ///
    /// A record the key already has is stamped with `+0x38` and, when `+0x24` is set or a payload word differs, takes the
    /// payload, is scored ([`send_priority`]) and queued. A new key takes a record from the free list; its `+0x25` is 0 on a
    /// client for another's key and on a server for another player's character, else 1.
    ///
    /// Then every record of the pool with a key and an old stamp gets `+0x18` = 1 and is queued when `+0x25` is set,
    /// else released; last [`InventoryCache::drain_pending`].
    /// `index` is the index pool as the frame starts: its inserts and removals go to the host, and no lookup here reads a
    /// key this call inserted or removed (a container holds a key once).
    pub fn scan(&mut self, flags: ScanFlags, index: &IndexPool, host: &mut dyn ScanHost) {
        if !(flags.net && flags.flag_75 && flags.flag_8b) {
            return;
        }
        self.apply_updates(host);
        let viewers = host.viewers();
        self.field_38 = !self.field_38;
        let slot = host.local_slot();
        let own = host.player_words(slot).map_or(0, |p| p.character);
        while let Some((guid, row)) = host.next_row() {
            let taken = if is_player_object(guid, host) {
                host.row_flags(guid).is_some_and(|f| f & 0x3000 != 0)
            } else {
                guid & 0xF000_0000 != 0x4000_0000 || host.table_value(guid) != -1
            };
            if !taken {
                continue;
            }
            let [w0, w1, w2, w3, w4] = row;
            // primary, secondary, last primary, last secondary, vehicle weapon
            let mut inventory = [w0, w1, w3, w4, w2];
            if inventory[2] == 0 || inventory[3] == 0 {
                let (low, high) = inventory.split_at_mut(3);
                host.fill_missing(guid, &mut low[2], &mut high[0]);
            }
            let value = match mercs2_formats::shader_registry::pool_find(guid, &index.slots) {
                Some(at) => index.values.get(at).copied().unwrap_or(0),
                None => index.absent,
            };
            let handle = if value != 0 {
                let field_38 = self.field_38;
                let Some(rec) = self.pool.get_mut((value - 1) as usize) else {
                    println!("net state: 0x6C6280 record handle {value} of key 0x{guid:08X} is outside the pool: left alone");
                    continue;
                };
                rec.field_20 = field_38;
                if rec.flag_24 == 0 && rec.inventory == inventory {
                    continue;
                }
                rec.flag_24 = 0;
                rec.inventory = inventory;
                rec.key = guid;
                rec.flag_18 = 0;
                value - 1
            } else {
                let Some(handle) = self.take_record(guid, &inventory, host) else {
                    continue;
                };
                let withheld = (flags.client && guid != own)
                    || (flags.server && is_player_object(guid, host) && guid != own);
                if let Some(rec) = self.pool.get_mut(handle as usize) {
                    rec.tag_25 = u8::from(!withheld);
                }
                handle
            };
            let priority = send_priority(guid, viewers, host);
            self.add_pending(handle, priority);
        }
        for i in 0..self.pool.len().min(POOL_RECORDS) {
            let rec = &mut self.pool[i];
            if rec.key == 0 || rec.field_20 == self.field_38 {
                continue;
            }
            rec.flag_18 = 1;
            let (key, tag) = (rec.key, rec.tag_25);
            if tag != 0 {
                let priority = send_priority(key, viewers, host);
                self.add_pending(i as u32, priority);
            } else {
                self.release_record(key, index, host);
            }
        }
        self.drain_pending(index, flags.server, host);
    }

    /// `0x6C6A50`: walks the received updates, applies each (`0x6F9260`) and removes every one it answers true for, by
    /// copying the last one over it and shortening the array; the one copied in is applied next. `apply_update` is called
    /// once per look.
    pub fn apply_updates(&mut self, host: &mut dyn InventoryHost) {
        let mut i = 0usize;
        while (i as i32) < self.entries.len() as i32 {
            let entry = self.entries[i];
            if host.apply_update(&entry) {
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

/// One slot of the net state table (`0x18` bytes from `+0x20`; vtable `0xBB0A34` at `+0`, not modelled): a layer record
/// with its outgoing half `+4..+0xC` (key, id, flags), its incoming half `+0xC..+0x14` (the same three) and the pending
/// bits. `0x6F9D50` clears both halves, `0x6F9DF0` copies the incoming one over the outgoing one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChannelSlot {
    /// `+4`: the key `0x6C7880` searches for.
    pub key: u32,
    /// `+8`.
    pub id: u16,
    /// `+0xA`: bits 0..2 the kind, `0x8` in use.
    pub flags: u16,
    /// `+0xC`: the incoming key.
    pub incoming_key: u32,
    /// `+0x10`: the incoming id.
    pub incoming_id: u16,
    /// `+0x12`: the incoming flags, laid out as `flags`. `0x6C77B0` clears bit `0x20` after the slot took a message.
    pub flags_12: u16,
    /// `+0x14`, the pending bits: bit 0 cleared by the element constructor `0x6C71B0`; bit 1, a send is pending, set by
    /// `0x6C7320` and `0x6C7390`; bit 2, an incoming half is pending, cleared by `0x6F9DF0`.
    pub flags_14: u8,
}

/// The words `0x6C77B0` reads of a message.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SlotMessage {
    /// `+4`: the slot's index.
    pub id: u16,
    /// `+6`: bits 0..2 the kind, bit 6 the restart flag of a kind-6 message.
    pub flags: u16,
}

/// The words `0x6C75B0` reads of a player object (`0x6CDAF0`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayerWords {
    /// `+0x20`: the character, `0` for none.
    pub character: u32,
    /// `+0x30`: `0xFFFFFFFF` skips the player.
    pub word_30: u32,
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
    /// `0x6CDAF0(i)`: the player object's words, `None` when it returns 0.
    fn player(&mut self, i: i32) -> Option<PlayerWords>;
    /// `0x6C7620` (`eax` = the character): revive at full health.
    fn revive(&mut self, character: u32);
    /// The slot's vtable `+0x14`, `ecx` = the slot, called by `0x6C77B0` with the message.
    fn slot_receive(&mut self, index: u32, message: &mut SlotMessage);
    /// The script event `0x6C77B0` posts after a restart: `0x59DD70` on `[[0x1175F30]+0x18]`, `0x4B29C0(value)`, then the
    /// core `0x5A0CC0` under `hash` with one argument.
    fn post_event(&mut self, hash: u32, value: u32);
}

/// Words of `+0x54B0` the pump walks, each with one byte at `+0x5530` that says it was sent.
pub const QUEUED_WORDS: usize = 32;
/// The slot the pump serves or applies before the others (`0x14FF3C8` = the table + `0x20` + `0x384 * 0x18`).
pub const PUMP_FIRST_SLOT: usize = 0x384;
/// The slot after it (`0x14FF3E0`): served last on a server, applied instead of [`PUMP_FIRST_SLOT`] on a client with
/// `[0x1176190]` set.
pub const PUMP_LAST_SLOT: usize = 0x385;
/// The event the pump posts when a restart has been applied (`0x6C7C59`).
pub const RESTART_EVENT: u32 = 0x4456_8127;

/// The message of eight bytes the pump builds on its stack.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PumpMessage {
    /// `+0`: the word `0x6D3A10` makes of a queued word, else 0.
    pub word_0: u32,
    /// `+4`: the slot id, 0.
    pub id: u16,
    /// `+6`: the kind in bits 0..2, the restart flag in bit 6.
    pub flags: u16,
}

/// The globals `0x6C78E0` reads besides `[0xDFBD78]` ([`PumpHost::is_server`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PumpFlags {
    /// `[0xDFBD74]`.
    pub net: bool,
    /// `[0xDFBD77]`.
    pub client: bool,
    /// `[0x1176190]` (written by `0x6F9BF0` and `0x6F9C90`).
    pub flag_1176190: bool,
}

/// The calls `0x6C78E0` makes into code outside this file.
pub trait PumpHost {
    /// `[0xDFBD78]`, read at the start and again at `0x6C7BEC` after the calls in between.
    fn is_server(&mut self) -> bool;
    /// `0x6CDAC0`: the number of players.
    fn player_count(&mut self) -> i32;
    /// `0x6BA070` (`edi` = `channel`, one stack argument: the message): whether it was sent.
    fn send(&mut self, channel: u32, message: &PumpMessage) -> bool;
    /// `0x6D3A10` (`ecx` = `arg`, `esi` = `local`, read and written; returns a pointer, `esi` on every path of its own):
    /// the word read through the pointer. What it leaves in the local: for an `arg` of 0, 0 (`0x6D3A15`, `0x5650F7`); for
    /// another with both top bits clear, `(arg & 0x3FFFFFFF) | (*local & 0x80000000)` (`0x6D3A2B..0x6D3A3B`); with a top
    /// nibble of 4, what `0x6D3A70` (handed the local's address; a SecuROM slot jump, not read) makes of it; else `arg`.
    fn object_word(&mut self, arg: u32, local: &mut u32) -> u32;
    /// The word at `[[0x1175F30]+0x18]` (the script state), which the pump reads at `0x6C7C0F` and stores in the local
    /// [`PumpHost::object_word`] is handed (`0x6C7C16`).
    fn script_state(&mut self) -> u32;
    /// The slot's vtable `+0x18` (`0x6F9D70` for the element vtable), `ecx` = the slot.
    fn slot_serve(&mut self, index: u32, slot: &mut ChannelSlot);
    /// The slot's vtable `+0x1C` (`0x6F9DF0`), `ecx` = the slot.
    fn slot_apply(&mut self, index: u32, slot: &mut ChannelSlot);
    /// `0x6CD960(0)`: the player index of the first local player.
    fn local_slot(&mut self) -> i32;
    /// `0x6CDAF0(i)`: the player object, `None` when it returns 0.
    fn player_object(&mut self, i: i32) -> Option<u32>;
    /// The player object's word `+0x30`, `0xFFFFFFFF` for a player that has not joined.
    fn player_word_30(&mut self, player: u32) -> u32;
    /// The player object's word `+0x450`.
    fn player_word_450(&mut self, player: u32) -> u32;
    /// The player object's byte `+0x461` = 1.
    fn set_player_461(&mut self, player: u32);
    /// The player object's byte `+0x462` = 1.
    fn set_player_462(&mut self, player: u32);
    /// `0x5A4440`, no argument.
    fn call_5a4440(&mut self);
    /// `0x700590(arg)`: its `al`.
    fn call_700590(&mut self, arg: u32) -> bool;
    /// `0x700650(arg)`: its `al`.
    fn call_700650(&mut self, arg: u32) -> bool;
    /// The script event: `0x59DD70` on `[[0x1175F30]+0x18]`, the number `value` pushed (`[0xB92874]` = 2.0, after
    /// `0x85D5D0` grants room), then `0x5A0CC0` under `hash` with one argument.
    fn post_event(&mut self, hash: u32, value: u32);
    /// `[[[[0x1176184]+0x24]+0x5EC4]+0x70]`, `None` when `[[0x1176184]+0x24]` is 0.
    fn peer(&mut self) -> Option<u32>;
    /// The peer's vtable `+0x1C` with one argument.
    fn peer_busy(&mut self, peer: u32, arg: u32) -> bool;
    /// `0x6BB730` (`eax` = `channel`; the peer and the message): whether it answered non-zero.
    fn transmit(&mut self, channel: u32, peer: u32, message: &PumpMessage) -> bool;
    /// `0x6C7740`, a jump through the SecuROM slot `[0x24598AC]` that no memory dump resolves (`eax` = the queued word,
    /// `esi` = the table). The inputs are INFERRED from the callers: the body is a SecuROM stub in every dump.
    fn delivered(&mut self, word: u32, table: &mut NetStateTable);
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

    /// `0x6C7390` (`eax` = the table, `esi` = the key, two stack bytes): `+0x1C` = 0; the exe then makes a `SendMessageA`
    /// call (`[0xB054D4]`, not made here). With `server` (`[0xDFBD78]`) the slot `0x6C7880` picks for `key` is filled,
    /// unless it already holds the key, is in use and is of kind 0: the key, its index as the id, flags of kind 0 with bit
    /// `0x8` set, bit `0x10` = `first != 0`, bit `0x80` = `second != 0` and the other bits of `residue` (the stack word the
    /// exe builds the flags from), and bit 1 of `+0x14`.
    pub fn claim_slot(&mut self, key: u32, first: u8, second: u8, server: bool, residue: u16, cursor: &mut u16) {
        self.word_1c = 0;
        println!("[unported] 0x01DDF610 SendMessageA of 0x6C7390 (window hook on [0xB054D4]): no message is sent");
        if !server {
            return;
        }
        let index = self.find_slot(key, cursor);
        let Some(slot) = self.slots.get_mut(usize::from(index)) else {
            println!("net state: 0x6C7390 cursor {index} is past the 902 slots: the exe writes beyond the table");
            return;
        };
        if slot.key == key && slot.flags & 0x7 == 0 && slot.flags & 0x8 != 0 {
            return;
        }
        slot.key = key;
        slot.id = index;
        slot.flags = (residue & 0xFF68) | 0x8 | (u16::from(first != 0) << 4) | (u16::from(second != 0) << 7);
        slot.flags_14 |= 0x2;
    }

    /// `0x6C75B0` (a jump through the SecuROM slot `[0x245EC08]`, body `0x538E50` in the memory dumps; `edi` = the table,
    /// `al` = `value`): stores `value` at `+0x5550` on a server, else at `+0x5551`. When it is not 0, every one of
    /// `players` (`[0x17C0DD0]`) whose `+0x30` is not `-1` has its character revived (`0x6C7620`). `+0x5552` = 0.
    pub fn set_restart(&mut self, value: u8, server: bool, players: i32, host: &mut dyn ChannelHost) {
        if server {
            self.flag_5550 = value;
        } else {
            self.flag_5551 = value;
        }
        if value != 0 {
            for i in 0..players.max(0) {
                if host.player(i).is_none_or(|p| p.word_30 == u32::MAX) {
                    continue;
                }
                if let Some(player) = host.player(i).filter(|p| p.character != 0) {
                    host.revive(player.character);
                }
            }
        }
        self.flag_5552 = 0;
    }

    /// `0x6C77B0` (`eax` = the table, one stack argument: the message). Kind 6: on a client (`[0xDFBD77]`) `+0x5550` = bit 6
    /// of the flags, and when it is set and `+0x5551` is 0, [`NetStateTable::set_restart`] with 1 and the event
    /// `0x44568127`; otherwise `+0x5551` = bit 6. Then the slot the id names takes the message and loses bit `0x20` of
    /// `+0x12`: a kind-3 message only for an id of `0x384` or more, another kind but 6 only below `0x384`.
    pub fn receive(&mut self, message: &mut SlotMessage, client: bool, server: bool, players: i32, host: &mut dyn ChannelHost) {
        let kind = message.flags & 0x7;
        if kind == 6 {
            let restart = ((message.flags >> 6) & 1) as u8;
            if client {
                self.flag_5550 = restart;
                if restart != 0 && self.flag_5551 == 0 {
                    self.set_restart(1, server, players, host);
                    host.post_event(0x4456_8127, 2);
                }
            } else {
                self.flag_5551 = restart;
            }
        } else if (kind == 3) != (message.id >= CHANNEL_SEARCH) {
            return;
        }
        if usize::from(message.id) >= self.slots.len() {
            println!("net state: 0x6C77B0 message id {} is past the 902 slots: the exe calls through what lies there", message.id);
            return;
        }
        host.slot_receive(u32::from(message.id), message);
        let Some(slot) = self.slots.get_mut(usize::from(message.id)) else {
            println!("net state: 0x6C77B0 message id {} is past the 902 slots after the call", message.id);
            return;
        };
        slot.flags_12 &= !0x20;
    }

    /// Word `i` of `+0x54B0`.
    fn queued_word(&self, i: usize) -> u32 {
        self.block
            .get(4 * i..4 * i + 4)
            .and_then(|b| b.try_into().ok())
            .map_or(0, u32::from_le_bytes)
    }

    /// Byte `i` of `+0x5530`.
    fn sent_byte(&self, i: usize) -> u8 {
        (self.quad[i / 8] >> (8 * (i % 8))) as u8
    }

    /// Byte `i` of `+0x5530` = `value`.
    fn set_sent_byte(&mut self, i: usize, value: u8) {
        let shift = 8 * (i % 8);
        self.quad[i / 8] = (self.quad[i / 8] & !(0xFF << shift)) | (u64::from(value) << shift);
    }

    /// `0x6C78E0` (no arguments; the table is the static object), the per-frame pump. Nothing happens with
    /// `[0xDFBD74]` clear.
    ///
    /// On a server with two or more players: while `+0x5552` is 0 and `+0x5550` is set it sends a kind-6 message with
    /// the restart flag and goes on only once that is sent; sends each word of `+0x54B0` that is not 0 and not yet sent
    /// as a kind-4 message; serves [`PUMP_FIRST_SLOT`], the slots below it and [`PUMP_LAST_SLOT`]; then, with `+0x5552`
    /// and `+0x5550` both 0, sends a plain kind-6 message and stores the answer in `+0x5552`.
    ///
    /// On a client: applies [`PUMP_FIRST_SLOT`], or [`PUMP_LAST_SLOT`] with `[0x1176190]` set (and then marks the
    /// local player, `0x5A4440`); applies the slots below them; holds `0x700590` / `0x700650` (`+0x5553`) by whether a
    /// slot with `+0x14` bit 2 had `+0x12` bit 7; sends the kind-6 message with `+0x5551` as its flag while `+0x5552` is
    /// 0; with `+0x5551` set, `+0x5550` clear and no slot's `+0x14` bit 2 set it ends the restart and posts
    /// [`RESTART_EVENT`]; last sends each unsent word of `+0x54B0` as a kind-5 message and reports each one sent.
    ///
    /// `0x6D3A10` is handed one local, `[esp+0x10]`, for every queued word of the call, and keeps its bit 31 for a plain
    /// word. `residue` is what that stack word holds on entry: the exe never writes it before the first word, so the
    /// caller states it. A client that ends a restart stores the script state's address there before its words.
    pub fn pump(&mut self, flags: PumpFlags, residue: u32, host: &mut dyn PumpHost) {
        if !flags.net {
            return;
        }
        if host.is_server() {
            self.pump_server(residue, host);
        } else if flags.client {
            self.pump_client(flags.flag_1176190, residue, host);
        }
    }

    /// `0x6C7901..0x6C7A7E`.
    fn pump_server(&mut self, mut local: u32, host: &mut dyn PumpHost) {
        if host.player_count() <= 1 {
            return;
        }
        if self.flag_5552 == 0 && self.flag_5550 != 0 {
            let message = PumpMessage { word_0: 0, id: 0, flags: 0x46 };
            self.flag_5552 = u8::from(host.player_count() > 1 && host.send(1, &message));
            if self.flag_5552 == 0 {
                return;
            }
        }
        for i in 0..QUEUED_WORDS {
            let word = self.queued_word(i);
            if word == 0 || self.sent_byte(i) != 0 {
                continue;
            }
            let message = PumpMessage { word_0: host.object_word(word, &mut local), id: 0, flags: 4 };
            let sent = host.player_count() > 1 && host.send(1, &message);
            self.set_sent_byte(i, u8::from(sent));
        }
        for i in std::iter::once(PUMP_FIRST_SLOT).chain(0..PUMP_FIRST_SLOT).chain(std::iter::once(PUMP_LAST_SLOT)) {
            if let Some(slot) = self.slots.get_mut(i) {
                host.slot_serve(i as u32, slot);
            }
        }
        if self.flag_5552 != 0 || self.flag_5550 != 0 {
            return;
        }
        let message = PumpMessage { word_0: 0, id: 0, flags: 6 };
        self.flag_5552 = u8::from(host.player_count() > 1 && host.send(1, &message));
    }

    /// `0x6C7A8C..0x6C7D44`.
    fn pump_client(&mut self, flag_1176190: bool, mut local: u32, host: &mut dyn PumpHost) {
        let first = if flag_1176190 { PUMP_LAST_SLOT } else { PUMP_FIRST_SLOT };
        if let Some(slot) = self.slots.get_mut(first) {
            host.slot_apply(first as u32, slot);
        }
        if flag_1176190 {
            let local = host.local_slot();
            let player = host.player_object(local);
            if let Some(player) = player {
                host.set_player_461(player);
            }
            host.call_5a4440();
            if let Some(player) = player {
                if host.player_word_450(player) == 0x9B7A_D367 {
                    host.set_player_462(player);
                }
            }
        }
        let mut wanted = false;
        for (i, slot) in self.slots.iter_mut().take(PUMP_FIRST_SLOT).enumerate() {
            if slot.flags_14 & 0x4 != 0 {
                wanted |= slot.flags_12 & 0x80 != 0;
            }
            host.slot_apply(i as u32, slot);
        }
        if wanted {
            if self.flag_5553 == 0 && host.call_700590(1) {
                self.flag_5553 = 1;
            }
        } else if self.flag_5553 != 0 && host.call_700650(1) {
            self.flag_5553 = 0;
        }
        if self.flag_5552 == 0 {
            let restart = u16::from(self.flag_5551 != 0) << 6;
            let message = PumpMessage { word_0: 0, id: 0, flags: 6 | restart };
            self.flag_5552 = u8::from(host.player_count() > 1 && host.send(0, &message));
        }
        if self.flag_5551 != 0
            && self.flag_5550 == 0
            && !self.slots.iter().take(PUMP_FIRST_SLOT).any(|s| s.flags_14 & 0x4 != 0)
        {
            if host.is_server() {
                self.flag_5550 = 0;
            } else {
                self.flag_5551 = 0;
            }
            self.flag_5552 = 0;
            // `0x6C7C16`: the event's state local is the one `0x6D3A10` is handed below
            local = host.script_state();
            host.post_event(RESTART_EVENT, 2);
        }
        for i in 0..QUEUED_WORDS {
            let word = self.queued_word(i);
            if word == 0 || self.sent_byte(i) != 0 {
                continue;
            }
            let message = PumpMessage { word_0: host.object_word(word, &mut local), id: 0, flags: 5 };
            let mut players = 0;
            for k in 0..2 {
                if let Some(player) = host.player_object(k) {
                    if host.player_word_30(player) != u32::MAX {
                        players += 1;
                    }
                }
            }
            let sent = players > 1
                && match host.peer() {
                    None => true,
                    Some(peer) => !host.peer_busy(peer, 0) && host.transmit(0, peer, &message),
                };
            self.set_sent_byte(i, u8::from(sent));
            if sent {
                let word = self.queued_word(i);
                host.delivered(word, self);
            }
        }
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
