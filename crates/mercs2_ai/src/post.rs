//! The chatter manager: the spoken remarks of the game, from the post of a message to the line being said.
//!
//! One object, `0x14BAF08` (`[0x1175D24]`, vtable `0xBB04B8`, constructor `0x4EFE40`), holds all of it; it requests the
//! 22 assets of type `0xFA0B8DBC` (chatter) named at `0xD28548` (`0x4F0D20`). Its members that this module has:
//!
//! - `+0x10`: one [`Queue`] per player (stride `0x5DC8`), filled by [`Chatter::post`] (`0x4F10D0`) and read by
//!   [`read_walk`] (`0x4F1520`, which reads queue 0; no reader of queue 1 is known);
//! - `+0xD758`: the seconds each message kind is still held back ([`Cooldowns`], `0x4F0E90`);
//! - `+0xBF34`: the same for each chatter line (`0x4F0F40`);
//! - `+0xBC64`: the 20 records of the lines being said ([`Playing`]), with their two lists.
//!
//! Its frame is [`update_walk`] (`0x4F06C0`). Beside it, in globals of their own, are the players' health records
//! ([`HealthLevels`]), which post remarks as health falls.

use std::sync::Once;

use mercs2_formats::shader_registry::pool_find;

/// The seconds from the manager's start during which queue 0 is emptied unread (`[0xBAAFA4]`).
pub const QUIET_SECONDS: f32 = 8.0;

/// The players whose queues the manager holds (`0x4F1129` clamps the count `[0x1175D8C]` to it).
pub const PLAYERS: usize = 2;

/// The messages one player's queue holds (`cmp esi,0x1F4` at `0x4F0FF1`).
pub const QUEUE_MESSAGES: usize = 500;

/// One message, the exe's `0x30` bytes. The words the builders never write (`+0x14`, `+0x18`, bits 1..7 of `+0x2D`,
/// `+0x2E`, `+0x2F`) hold whatever their stack held, and are copied with the rest.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Message {
    /// `+0x00`: the guid of who says it.
    pub sender: u32,
    /// `+0x04`: the kind, a name hash.
    pub kind: u32,
    /// `+0x08`: the second guid or value of the event.
    pub a08: u32,
    /// `+0x0C`.
    pub a0c: u32,
    /// `+0x10`.
    pub a10: u32,
    /// `+0x14`: not written by the builders.
    pub a14: u32,
    /// `+0x18`: not written by the builders.
    pub a18: u32,
    /// `+0x1C`: 0 when posted. `0x4F16F0` puts the speaker's chatter asset hash there, and `0x4F1490` loads that asset
    /// (type [`CHATTER_TYPE`]).
    pub voice: u32,
    /// `+0x20`: how far from a player's listening point the sender may be.
    pub radius: f32,
    /// `+0x24`.
    pub a24: u32,
    /// `+0x28`.
    pub a28: u32,
    /// `+0x2C`: the priority; 0 when posted, set by the queue's reader.
    pub priority: u8,
    /// `+0x2D`: bit 0 marks an urgent message, which no kind cooldown holds back.
    pub flags: u8,
    /// `+0x2E`, `+0x2F`: not written by the builders.
    pub tail: [u8; 2],
}

impl Message {
    /// The message of the exe's twelve words.
    pub fn from_words(w: [u32; 12]) -> Message {
        let [priority, flags, t0, t1] = w[11].to_le_bytes();
        Message {
            sender: w[0],
            kind: w[1],
            a08: w[2],
            a0c: w[3],
            a10: w[4],
            a14: w[5],
            a18: w[6],
            voice: w[7],
            radius: f32::from_bits(w[8]),
            a24: w[9],
            a28: w[10],
            priority,
            flags,
            tail: [t0, t1],
        }
    }

    /// The twelve words as the exe holds them.
    pub fn to_words(&self) -> [u32; 12] {
        [
            self.sender,
            self.kind,
            self.a08,
            self.a0c,
            self.a10,
            self.a14,
            self.a18,
            self.voice,
            self.radius.to_bits(),
            self.a24,
            self.a28,
            u32::from_le_bytes([self.priority, self.flags, self.tail[0], self.tail[1]]),
        ]
    }

    /// `0x4B7AB0(eax = the message, ecx = sender; seven stack words; xmm0 = radius)`: writes a message's words over
    /// `self`, leaving the bytes the builders never write. `args` are, in the exe's stack order, the words of `+0x04`
    /// (the kind), `+0x08`, `+0x0C`, `+0x10`, `+0x24`, `+0x28` and the urgent mark, of which only bit 0 is taken.
    pub fn fill(&mut self, sender: u32, args: [u32; 7], radius: f32) {
        let [kind, a08, a0c, a10, a24, a28, urgent] = args;
        self.sender = sender;
        self.kind = kind;
        self.a08 = a08;
        self.a0c = a0c;
        self.a10 = a10;
        self.voice = 0;
        self.radius = radius;
        self.a24 = a24;
        self.a28 = a28;
        self.priority = 0;
        self.flags = (self.flags & !1) | (urgent as u8 & 1);
    }
}

/// One player's queue (`0x5DC8` bytes): the player's index at `+0`, up to [`QUEUE_MESSAGES`] messages from `+4`, their
/// number at `+0x5DC4`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Queue {
    /// `+0x00`: the player's index.
    pub player: u32,
    /// `+0x04`, and `+0x5DC4` for the number of them.
    pub messages: Vec<Message>,
}

impl Queue {
    /// `0x4EFA80`: every byte 0, so player 0 and no message.
    pub fn new() -> Queue {
        Queue::default()
    }

    /// `0x4F0FE0(ecx = message, edx = queue; sender's place)`: appends the message when there is room and the sender is
    /// closer than the message's radius to the player's listening point (`0x1796554 + 12 * player`). Tells whether it
    /// was appended.
    pub fn offer(&mut self, message: &Message, listening: [f32; 3], sender: [f32; 3]) -> bool {
        if self.messages.len() >= QUEUE_MESSAGES {
            return false;
        }
        let dx = listening[0] - sender[0];
        let dy = listening[1] - sender[1];
        let dz = listening[2] - sender[2];
        // The exe's order of the sum (`0x4F105B`, `0x4F1062`): z and y first, then x.
        if message.radius * message.radius > (dz * dz + dy * dy) + dx * dx {
            self.messages.push(*message);
            return true;
        }
        false
    }
}

/// The slots of a cooldown table's key index (`push 0x200` at `0x4F0E9A`, `0x4F0F4A`).
pub const COOLDOWN_SLOTS: usize = 0x200;

/// One of the manager's two cooldown tables (`0x1824` bytes), as far as its readers go: `+0x4` the seconds left of
/// each row, `+0xC20` the row of a key that is not there, `+0xC22` the row of each slot, `+0x1024` the key of each slot.
#[derive(Clone, Debug, PartialEq)]
pub struct Cooldowns {
    /// `+0x1024`: [`COOLDOWN_SLOTS`] keys.
    pub keys: Vec<u32>,
    /// `+0xC22`: the row of each slot.
    pub rows: Vec<i16>,
    /// `+0xC20`: -1 as the table is built (`0x4CC36C`).
    pub miss: i16,
    /// `+0x4`: the seconds left of each row.
    pub seconds: Vec<f32>,
}

impl Default for Cooldowns {
    /// The table as `0x4F2500` leaves it: no key, -1 for a miss.
    fn default() -> Cooldowns {
        Cooldowns { keys: vec![0; COOLDOWN_SLOTS], rows: vec![0; COOLDOWN_SLOTS], miss: -1, seconds: Vec::new() }
    }
}

impl Cooldowns {
    /// The seconds left of `key`; 0 when it has no row.
    pub fn seconds_of(&self, key: u32) -> f32 {
        let row = match pool_find(key, &self.keys) {
            Some(slot) => self.rows.get(slot).copied().unwrap_or(self.miss),
            None => self.miss,
        };
        // A row past the seconds is no row: only the table's own insert makes rows, each with its seconds.
        match usize::try_from(row) {
            Ok(row) => self.seconds.get(row).copied().unwrap_or(0.0),
            Err(_) => 0.0,
        }
    }

    /// `0x4F2860(ecx = key, edi = the key index)` (slot body `0x247F8F0`): takes `key` out of the index, then puts each
    /// key of the run of filled slots after it in again, with its row. False for a key of 0 and a key not in the index.
    pub fn unkey(&mut self, book: &mut CooldownRows, key: u32) -> bool {
        let Some(slot) = pool_find(key, &self.keys) else {
            return false;
        };
        self.keys[slot] = 0;
        book.keys_held = book.keys_held.wrapping_sub(1);
        let mut next = (slot + 1) % COOLDOWN_SLOTS;
        // The exe runs on until an empty slot; the slot just emptied ends the run within one turn.
        for _ in 0..COOLDOWN_SLOTS {
            let moved = self.keys[next];
            if moved == 0 {
                break;
            }
            self.keys[next] = 0;
            book.keys_held = book.keys_held.wrapping_sub(1);
            let row = self.rows[next];
            self.put_key(book, moved, row);
            next = (next + 1) % COOLDOWN_SLOTS;
        }
        true
    }

    /// `0x4F2810(ecx = the key index, edx = key; row)`: puts the key in the first empty slot from `key & 0x1FF`, with its
    /// row. The exe probes for ever in a full index, which holds no more than [`COOLDOWN_ROWS`] keys; this stops after
    /// one turn.
    pub fn put_key(&mut self, book: &mut CooldownRows, key: u32, row: i16) {
        let home = key as usize & (COOLDOWN_SLOTS - 1);
        let Some(slot) = (0..COOLDOWN_SLOTS).map(|i| (home + i) & (COOLDOWN_SLOTS - 1)).find(|&s| self.keys[s] == 0)
        else {
            return;
        };
        self.keys[slot] = key;
        self.rows[slot] = row;
        book.keys_held = book.keys_held.wrapping_add(1);
    }

    /// `0x4F2710(eax = place, esi = table)`: ends the row at `place` of the list of rows in use: the list's last takes
    /// its place, its seconds become 0, its key leaves the index and the row goes back to the free list. A place outside
    /// the list leaves the list as it is and ends the row the word at `+0xA04` names.
    pub fn free_row(&mut self, book: &mut CooldownRows, place: i32) {
        let listed = usize::try_from(place).ok().filter(|&p| (p as i64) < i64::from(book.active_count));
        let row = listed.and_then(|p| book.active.get(p).copied()).unwrap_or(book.active_miss);
        if let Some(p) = listed {
            book.active_count -= 1;
            if i64::from(place) != i64::from(book.active_count) {
                if let Some(&last) = book.active.get(book.active_count as usize) {
                    if let Some(hole) = book.active.get_mut(p) {
                        *hole = last;
                    }
                }
            }
        }
        // The exe indexes with the word as a signed number; a row outside the table is the manager's other memory.
        let index = usize::try_from(row as i16).ok().filter(|&r| r < COOLDOWN_ROWS);
        if let Some(r) = index {
            let key = book.key_of_row[r];
            self.store_seconds(r, 0.0);
            if key != 0 {
                self.unkey(book, key);
                book.live = book.live.wrapping_sub(1);
            }
            book.key_of_row[r] = 0;
        }
        if book.free_count < COOLDOWN_ROWS as i32 {
            if let Some(free) = usize::try_from(book.free_count).ok().and_then(|n| book.free.get_mut(n)) {
                *free = row;
            }
            book.free_count += 1;
        }
    }

    /// `0x4F2560(eax = table; dt)`: takes `dt` off the seconds of every row in use and ends each one that reaches 0.
    pub fn age(&mut self, book: &mut CooldownRows, dt: f32) {
        let mut place = 0i32;
        while place < book.active_count {
            let row = usize::try_from(place).ok().and_then(|p| book.active.get(p).copied()).unwrap_or(book.active_miss);
            let Some(r) = usize::try_from(row as i16).ok().filter(|&r| r < COOLDOWN_ROWS) else {
                place += 1;
                continue;
            };
            let left = self.seconds.get(r).copied().unwrap_or(0.0) - dt;
            self.store_seconds(r, left);
            if 0.0 >= left {
                self.free_row(book, place);
            } else {
                place += 1;
            }
        }
    }

    /// `0x4F25C0(edi = table; key, seconds)`: holds `key` back for `seconds`. A key with a row has its seconds set, or,
    /// for seconds not above 0, is ended: the exe passes [`Cooldowns::free_row`] the row's number where it takes a place
    /// in the list of rows in use. A key without one takes a row, when the seconds are above 0 (or not a number) and a
    /// row is free. A key of 0 does nothing.
    pub fn set(&mut self, book: &mut CooldownRows, key: u32, seconds: f32) {
        if key == 0 {
            return;
        }
        let row = match pool_find(key, &self.keys) {
            Some(slot) => self.rows[slot],
            None => self.miss,
        };
        let row = if row >= 0 {
            if 0.0 >= seconds {
                self.free_row(book, i32::from(row));
                return;
            }
            row
        } else {
            if 0.0 >= seconds || book.free_count == 0 {
                return;
            }
            let row = book.take_row();
            self.put_key(book, key, row);
            book.live = book.live.wrapping_add(1);
            row
        };
        if let Some(r) = usize::try_from(row).ok().filter(|&r| r < COOLDOWN_ROWS) {
            self.store_seconds(r, seconds);
            book.key_of_row[r] = key;
        }
    }

    /// Writes the seconds of row `r`, below [`COOLDOWN_ROWS`].
    fn store_seconds(&mut self, r: usize, seconds: f32) {
        if self.seconds.len() < COOLDOWN_ROWS {
            self.seconds.resize(COOLDOWN_ROWS, 0.0);
        }
        self.seconds[r] = seconds;
    }
}

/// The rows of a cooldown table (`push 0x100` of its constructor `0x4F2500`).
pub const COOLDOWN_ROWS: usize = 0x100;

/// What one cooldown table's writers keep beside [`Cooldowns`]: the key of each row, the list of rows in use and the
/// list of free rows.
#[derive(Clone, Debug, PartialEq)]
pub struct CooldownRows {
    /// `+0x00`: the rows that hold a key.
    pub live: u32,
    /// `+0x404`: the key of each row, 0 for none.
    pub key_of_row: Vec<u32>,
    /// `+0x804`: the rows in use; the first `active_count`.
    pub active: Vec<u16>,
    /// `+0xA04`: the row read for a place outside the list.
    pub active_miss: u16,
    /// `+0xA08`.
    pub active_count: i32,
    /// `+0xA10`: the free rows, the last of the first `free_count` taken first.
    pub free: Vec<u16>,
    /// `+0xC14`.
    pub free_count: i32,
    /// `+0xC1C`: the keys in the index.
    pub keys_held: u32,
}

impl Default for CooldownRows {
    /// The table as `0x4F2500` and `0x4CC350` leave it: no row in use, every row free, row 0 the first to be taken.
    fn default() -> CooldownRows {
        CooldownRows {
            live: 0,
            key_of_row: vec![0; COOLDOWN_ROWS],
            active: vec![0; COOLDOWN_ROWS],
            active_miss: 0,
            active_count: 0,
            free: (0..COOLDOWN_ROWS as u16).rev().collect(),
            free_count: COOLDOWN_ROWS as i32,
            keys_held: 0,
        }
    }
}

impl CooldownRows {
    /// `0x4F27B0(eax = table)` (slot body `0x58D5A0`): takes the last free row into the list of rows in use and gives
    /// its number; -1 with none free.
    pub fn take_row(&mut self) -> i16 {
        if self.free_count == 0 {
            return -1;
        }
        // [0x24601A8] = -1
        self.free_count = self.free_count.wrapping_sub(1);
        let row = usize::try_from(self.free_count).ok().and_then(|n| self.free.get(n).copied()).unwrap_or(u16::MAX);
        if self.active_count < COOLDOWN_ROWS as i32 {
            if let Some(place) = usize::try_from(self.active_count).ok().and_then(|n| self.active.get_mut(n)) {
                *place = row;
            }
            self.active_count += 1;
        }
        row as i16
    }
}

/// What the manager asks of the game.
pub trait ChatterWorld {
    /// `0x665AF0`: the place of `guid`, or none.
    fn position(&self, guid: u32) -> Option<[f32; 3]>;
    /// `0x1796554 + 12 * player`: the point the player hears from.
    fn listening_point(&self, player: u32) -> [f32; 3];
    /// `[0x1175D8C]`.
    fn player_count(&self) -> i32;
}

/// The records of lines being said the manager holds (`push 0x14` at `0x4EFE7C`).
pub const PLAYING_LINES: usize = 20;

/// The health records the pool at `0xDCEB44` holds (the capacities `[0xDCEB5C]`, `[0xDCEB78]`).
pub const HEALTH_RECORDS: usize = 4;

/// The radius the manager's own messages carry (`[0xB984AC]`).
pub const REMARK_RADIUS: f32 = 50.0;

/// The kind posted when a level falls to 4, 3 or 2 (`0x4EFD57`).
pub const KIND_HURT: u32 = 0x982A_4F1E;
/// The kind posted when a level falls to 1 (`0x4EFD71`).
pub const KIND_BADLY_HURT: u32 = 0x29C1_0C91;
/// The kind posted when a level falls to 0 (`0x4EFD98`); also the kind of the line said for a speaker who stopped
/// (`0x4F0989`).
pub const KIND_NO_HEALTH: u32 = 0x8AE3_D3BD;
/// The kind posted while what the person is linked to takes tick damage (`0x4EFE05`).
pub const KIND_LINK_DAMAGED: u32 = 0x50CF_4B79;
/// The kind posted for a vehicle of class 3 or 5 (`0x4EFBDD`, `0x4EFC49`).
pub const KIND_VEHICLE: u32 = 0x7962_CAF5;

/// One health record (8 bytes): who, and the level last seen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HealthLevel {
    /// `+0x00`.
    pub guid: u32,
    /// `+0x04`: 0 (nothing left) to 6 (0.99 of the maximum or more); compared as a signed byte.
    pub level: i8,
    /// `+0x05`: 6 when the record is taken; no function here reads it.
    pub a05: u8,
}

/// The pool of health records at `0xDCEB44`: the records, those in use (`0xDCEB44`, count `0xDCEB58`) and those free
/// (`0xDCEB60`, count `0xDCEB74`), both lists as indices of `records`.
#[derive(Clone, Debug, PartialEq)]
pub struct HealthLevels {
    /// The records.
    pub records: [HealthLevel; HEALTH_RECORDS],
    /// In use: the first `in_use` entries.
    pub active: [usize; HEALTH_RECORDS],
    /// `[0xDCEB58]`, at most [`HEALTH_RECORDS`].
    pub in_use: usize,
    /// Free: the first `free_count` entries, the last of them taken first.
    pub free: [usize; HEALTH_RECORDS],
    /// `[0xDCEB74]`, at most [`HEALTH_RECORDS`].
    pub free_count: usize,
}

impl Default for HealthLevels {
    /// Every record free, in the order of the captured game's free list.
    fn default() -> HealthLevels {
        HealthLevels {
            records: Default::default(),
            active: [0; HEALTH_RECORDS],
            in_use: 0,
            free: std::array::from_fn(|i| i),
            free_count: HEALTH_RECORDS,
        }
    }
}

impl HealthLevels {
    /// The record in use for `guid`.
    pub fn find(&self, guid: u32) -> Option<usize> {
        self.active.iter().take(self.in_use).copied().find(|&i| self.records[i].guid == guid)
    }

    /// `0x538F10` (through the slot `[0x245EA0C]` of `0x4EFFD0`; `(seen, count)`): frees, from the last down, every
    /// record in use whose guid is not in `seen`. The hole takes the list's last record.
    pub fn free_unseen(&mut self, seen: &[u32]) {
        for i in (0..self.in_use.min(HEALTH_RECORDS)).rev() {
            let record = self.active[i];
            if seen.contains(&self.records[record].guid) {
                continue;
            }
            self.in_use -= 1;
            if i != self.in_use {
                self.active[i] = self.active[self.in_use];
            }
            if self.free_count < HEALTH_RECORDS {
                self.free[self.free_count] = record;
                self.free_count += 1;
            }
        }
    }
}

/// The calls `0x4F0070` makes, in its order.
pub trait PassSteps {
    /// `0x4EFB60`.
    fn vehicle_remarks(&mut self, guid: u32, seat: u32, dt: f32);
    /// `0x4EFF40`.
    fn health_record(&mut self, guid: u32) -> Option<usize>;
    /// `0x4EFC90` on that record.
    fn health_level(&mut self, record: usize);
    /// `[0xDCEB58]`.
    fn records_in_use(&self) -> usize;
    /// `0x4EFFD0`.
    fn free_unseen(&mut self, seen: &[u32]);
}

/// `0x4F0070(dt)`: unless `dt <= 0`, for each player's character the vehicle remarks (when what controls it is of type 4
/// or 6..10) and its health level; then frees the records of those no longer seen, when more are in use than characters
/// were seen.
pub fn health_walk(players: &[PlayerCharacter], dt: f32, steps: &mut impl PassSteps) {
    if 0.0 >= dt {
        return;
    }
    let mut seen = Vec::new();
    for player in players {
        if player.guid == 0 {
            continue;
        }
        if player.control.is_some_and(|t| t == 4 || (6..=10).contains(&t)) {
            steps.vehicle_remarks(player.guid, player.seat, dt);
        }
        seen.push(player.guid);
        if let Some(record) = steps.health_record(player.guid) {
            steps.health_level(record);
        }
    }
    if steps.records_in_use() > seen.len() {
        steps.free_unseen(&seen);
    }
}

/// The 22 chatter assets the manager asks for (`0xD28548`), all of type [`CHATTER_TYPE`].
pub const CHATTER_ASSETS: [u32; 22] = [
    0x9C41_7637, 0x741C_A6B3, 0x7EB1_7B9E, 0x6D8A_40BB, 0x60B0_5133, 0xCD50_171A, 0x1AAF_8C7D, 0x7F94_810B, 0x974B_A750,
    0xA912_EDD6, 0x1E47_F13E, 0xD15A_33FE, 0x8423_A914, 0x62CA_3BDD, 0x905E_C065, 0xFDBB_0F5D, 0x0DE5_821B, 0xB92A_A32E,
    0xD397_9BDE, 0xC9B1_B953, 0x9CF2_6DD2, 0x8081_BC21,
];

/// The asset type `chatter` (`0x4F0D61`).
pub const CHATTER_TYPE: u32 = 0xFA0B_8DBC;

/// The slots of the duration table's key index (`push 0x80` at `0x4F0EEB`).
pub const DURATION_SLOTS: usize = 0x80;

/// The table of seconds each kind is held back once said (`0x16E930C`: the value of a miss, then the values from
/// `0x16E9310`, keys at `0x16E9510`). The miss is [`Chatter::duration_miss`].
#[derive(Clone, Debug, PartialEq)]
pub struct Durations {
    /// [`DURATION_SLOTS`] keys.
    pub keys: Vec<u32>,
    /// The seconds of each slot.
    pub seconds: Vec<f32>,
}

impl Default for Durations {
    fn default() -> Durations {
        Durations { keys: vec![0; DURATION_SLOTS], seconds: vec![0.0; DURATION_SLOTS] }
    }
}

/// What the manager sends to a speaker's object about a line (`0x58FB10`): the words of its stack record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cue {
    /// `+0x00`: the speaker.
    pub speaker: u32,
    /// `+0x04`: the message's kind.
    pub kind: u32,
    /// `+0x08`: the message's `+0x08`.
    pub a08: u32,
    /// `+0x0C`: 0.
    pub seconds: f32,
    /// `+0x10` (byte): 1.
    pub flag: u8,
    /// `+0x14`: the message's `+0x24`, or the record's `+0x18`.
    pub a14: u32,
}

impl Cue {
    /// The record `0x4F0F90(eax = message)` sends.
    pub fn of_message(m: &Message) -> Cue {
        Cue { speaker: m.sender, kind: m.kind, a08: m.a08, seconds: 0.0, flag: 1, a14: m.a24 }
    }
}

/// The manager's callees outside this module's data.
pub trait ChatterEngine {
    /// `0x5150D0([0x1175DBC], speaker, line)`: stops the line's sound.
    fn stop_line(&mut self, speaker: u32, line: u32);
    /// `0x58FB10`.
    fn cue(&mut self, cue: &Cue);
    /// `0x873F20`: asks for a chatter asset.
    fn request_asset(&mut self, hash: u32);
    /// `0x872FC0`: gives a chatter asset back.
    fn release_asset(&mut self, hash: u32);
    /// `0x4B2370`, `0x4B6E30`, `0x4F2460`: opens the three event channels the manager reads, giving their handles.
    fn open_channels(&mut self) -> [u32; 3];
    /// `0x4B23A0`, `0x4B6E70`, `0x4F2490`: closes them.
    fn close_channels(&mut self, channels: [u32; 3]);
}

/// The scripts the manager's poll asks.
pub trait PollScripts {
    /// `MrxState.IsLocked()` (module `0x44568127`, through `0x5A0CC0`): whether it returned true. None when no script
    /// can be asked (byte `+0x63` of `[0x1175CDC]` is 0, or the module is not loaded).
    fn is_locked(&mut self) -> Option<bool>;
    /// `0x4F0490`: records the states `MrxMissionFlow.GetMissionStates()` gives.
    fn poll_missions(&mut self);
}

/// The calls `0x4F1520` makes, in its order.
pub trait ReadSteps {
    /// Whether the start-up silence still runs (`[+0xF24C] > [+0xF248]`).
    fn silent_start(&self) -> bool;
    /// The messages in queue 0.
    fn queued(&self) -> usize;
    /// `0x4F13F0` on queue 0: the urgent messages.
    fn say_urgent(&mut self);
    /// The lines being said (`+0xBC00`).
    fn speaking(&self) -> usize;
    /// `0x4F1440(queue 0, priority)`.
    fn say_priority(&mut self, priority: u8);
    /// Sets queue 0's count to 0.
    fn empty_queue(&mut self);
}

/// `0x4F1520`: during the start-up silence queue 0 is emptied unread. After it, when the queue holds something: the
/// urgent messages; then, while nothing is being said, priority 2, 1 and 0; then the queue is emptied.
pub fn read_walk(steps: &mut impl ReadSteps) {
    if !steps.silent_start() {
        if steps.queued() == 0 {
            return;
        }
        steps.say_urgent();
        for priority in [2, 1, 0] {
            if steps.speaking() > 0 {
                break;
            }
            steps.say_priority(priority);
        }
    }
    steps.empty_queue();
}

/// The calls `0x4F06C0` makes, in its order.
pub trait UpdateSteps {
    /// `0x4F07E0(primary)`: the first event channel.
    fn events_a(&mut self, primary: bool);
    /// `0x4F09F0`: the second.
    fn events_b(&mut self);
    /// `0x4F0AB0`: the third.
    fn events_c(&mut self);
    /// `0x4F1520`.
    fn read_queue(&mut self);
    /// `0x4F2560` on the lines' cooldowns (`+0xBF34`).
    fn age_lines(&mut self, dt: f32);
    /// `0x4F2560` on the kinds' cooldowns (`+0xD758`).
    fn age_kinds(&mut self, dt: f32);
    /// `0x4F1180(dt)`.
    fn age_playing(&mut self, dt: f32);
    /// `0x4F0070(dt)`.
    fn health_pass(&mut self, dt: f32);
}

/// `0x4F06C0(dt)`, the manager's frame: counts the start-up silence, reads the three event channels, and, for a `dt`
/// above 0.0001 (`[0xB977F8]`), reads the queue and ages the cooldowns and the lines; the health pass last. `primary` is
/// `[0x1175D28] == 0`.
pub fn update_walk(quiet: &mut f32, quiet_for: f32, dt: f32, primary: bool, steps: &mut impl UpdateSteps) {
    if quiet_for > *quiet {
        *quiet += dt;
    }
    steps.events_a(primary);
    steps.events_b();
    steps.events_c();
    if dt > 0.0001 {
        steps.read_queue();
        steps.age_lines(dt);
        steps.age_kinds(dt);
        steps.age_playing(dt);
    }
    steps.health_pass(dt);
}

/// The weight `0x4F1790(eax = a, edi = b)` gives, with `side_of` for `0x6654B0` and `vehicle_of` for `0x672F60`: -1 for
/// no `a`; 1 when they are the same; 2 (`[0xB92874]`) when what `a` stands for (itself when negative as a signed word,
/// else `0x6654B0(a)`) is the non-zero word `0x672F60` answers for `b`; else -1.
pub fn weight_4f1790(a: u32, b: u32, side_of: impl FnOnce(u32) -> u32, vehicle_of: impl FnOnce(u32) -> u32) -> f32 {
    if a == 0 {
        return -1.0;
    }
    if b == a {
        return 1.0;
    }
    let of_a = if (a as i32) < 0 { a } else { side_of(a) };
    let of_b = vehicle_of(b);
    if of_b != 0 && of_a == of_b {
        2.0
    } else {
        -1.0
    }
}

impl Chatter {
    /// `0x4F1590(edi = guid)`: the record of the line `guid` is saying; none for a guid not above 0 as a signed word.
    pub fn line_of(&self, guid: u32) -> Option<usize> {
        self.speaking_index(guid).map(|i| self.speaking[i])
    }

    /// `0x4F15E0(edi = guid)` (the slot body `0x593FC0`): where in the list of lines being said `guid`'s is.
    pub fn speaking_index(&self, guid: u32) -> Option<usize> {
        if guid as i32 <= 0 {
            return None;
        }
        self.speaking.iter().position(|&r| self.playing[r].speaker == guid)
    }

    /// `0x4F1670(eax = manager, ecx = index)` (its slot body `0x56F126`): ends the line at `index` of the list. Its
    /// record's speaker, seconds and `+0x10` are cleared, the list's last takes its place and the record goes to the
    /// free list. An index outside the list does nothing.
    pub fn release(&mut self, index: i32) {
        let Some(index) = usize::try_from(index).ok().filter(|&i| i < self.speaking.len()) else {
            return;
        };
        let record = self.speaking[index];
        let line = &mut self.playing[record];
        line.speaker = 0;
        line.seconds = 0.0;
        line.a10 = 0;
        self.speaking.swap_remove(index);
        if self.silent.len() < PLAYING_LINES {
            self.silent.push(record);
        }
    }

    /// `0x4F1180(dt)`: takes `dt` off every line being said; one that reaches 0 sends its cue when its `+0x18` is not 0,
    /// and is ended.
    pub fn age_playing(&mut self, dt: f32, engine: &mut impl ChatterEngine) {
        let mut i = 0;
        while i < self.speaking.len() {
            let line = &mut self.playing[self.speaking[i]];
            line.seconds -= dt;
            if 0.0 >= line.seconds {
                if line.a18 != 0 {
                    engine.cue(&Cue { speaker: line.speaker, kind: line.kind, a08: line.a1c, seconds: 0.0, flag: 1, a14: line.a18 });
                }
                self.release(i as i32);
            } else {
                i += 1;
            }
        }
    }

    /// `0x4F0770(manager, line filter; edi = guid)`: stops the line `guid` is saying, when there is one and, for a
    /// `filter` that is not 0, its `+0x10` is the filter. Tells whether it did.
    pub fn stop_speaker(&mut self, guid: u32, filter: u32, engine: &mut impl ChatterEngine) -> bool {
        let Some(index) = self.speaking_index(guid) else {
            return false;
        };
        let line = &mut self.playing[self.speaking[index]];
        if filter != 0 && line.a10 != filter {
            return false;
        }
        line.seconds = 0.0;
        engine.stop_line(line.speaker, line.line);
        self.release(index as i32);
        true
    }

    /// `0x4F09F0`: the second event channel's records, each naming a speaker whose line is stopped. `speakers` are the
    /// guids `0x4B6CF0` gives, in order.
    pub fn stop_speakers(&mut self, speakers: &[u32], engine: &mut impl ChatterEngine) {
        for &guid in speakers {
            self.stop_speaker(guid, 0, engine);
        }
    }

    /// `0x4F0F90(eax = message)`: sends the message's cue.
    pub fn cue_message(&self, message: &Message, engine: &mut impl ChatterEngine) {
        engine.cue(&Cue::of_message(message));
    }

    /// The seconds the duration table gives `kind`.
    pub fn duration_of(&self, kind: u32) -> f32 {
        pool_find(kind, &self.durations.keys)
            .and_then(|slot| self.durations.seconds.get(slot).copied())
            .unwrap_or(self.duration_miss)
    }

    /// The seconds `0x4F0EE0(ecx = kind)` holds `kind` back for now that a line of it starts: its duration, when the
    /// cooldowns are on and it is above 0.
    pub fn kind_cooldown_to_start(&self, kind: u32) -> Option<f32> {
        if !self.kind_cooldowns_on {
            return None;
        }
        Some(self.duration_of(kind)).filter(|&s| s > 0.0)
    }

    /// `0x4F0EE0(ecx = kind)`: puts `kind` in the kinds' table for [`Chatter::kind_cooldown_to_start`]'s seconds.
    pub fn hold_kind(&mut self, kind: u32) {
        if let Some(seconds) = self.kind_cooldown_to_start(kind) {
            self.kinds.set(&mut self.kind_rows, kind, seconds);
        }
    }

    /// `0x4F02C0(manager; xmm2 = dt)`: while unlocked, polls the missions every 3 s (`[0xBA8990]`) and asks
    /// `MrxState.IsLocked` again after 1 s (`[0xB9B664]`); while locked, asks every time. A true answer starts the
    /// silence again; the first false one after it polls the missions at once. With no script to ask, unlocked.
    pub fn poll_lock(&mut self, dt: f32, scripts: &mut impl PollScripts) {
        if self.unlocked {
            self.ask_age += dt;
            self.poll_age += dt;
            if 1.0 > self.ask_age {
                if self.poll_age > 3.0 {
                    self.poll_age = 0.0;
                    scripts.poll_missions();
                }
                return;
            }
        }
        self.ask_age = 0.0;
        match scripts.is_locked() {
            None => self.unlocked = true,
            Some(true) => {
                self.quiet = 0.0;
                self.unlocked = false;
            }
            Some(false) => {
                if !self.unlocked {
                    scripts.poll_missions();
                }
                self.unlocked = true;
            }
        }
    }

    /// `0x4F0BD0`, after it has reset its base: opens the three event channels, empties the list of lines being said and
    /// frees the 20 records, the first to be taken being record 0. Its calls of `0x4F0150` (the base's reset) and
    /// `0x4F0E30` are not ported.
    pub fn start(&mut self, engine: &mut impl ChatterEngine) {
        static RESET: Once = Once::new();
        RESET.call_once(|| println!("[unported] 0x004F0150 and 0x004F0E30 at the chatter manager's start"));
        self.channels = engine.open_channels();
        self.speaking.clear();
        self.silent = (0..PLAYING_LINES).rev().collect();
    }

    /// `0x4F0CF0`: closes the three event channels. Its last call, of `0x4F0E30`, is not ported.
    pub fn stop(&mut self, engine: &mut impl ChatterEngine) {
        engine.close_channels(self.channels);
        static CLEAR: Once = Once::new();
        CLEAR.call_once(|| println!("[unported] 0x004F0E30 at the chatter manager's stop"));
    }

    /// `0x4F0D20`: unless the byte `+0x60` of `[0x1175CDC]` is set (`skip_assets`), asks for the 22 chatter assets; then
    /// clears the mission poll and starts the silence again.
    pub fn load(&mut self, skip_assets: bool, engine: &mut impl ChatterEngine) {
        if !skip_assets {
            for hash in CHATTER_ASSETS {
                engine.request_asset(hash);
            }
        }
        self.clear_poll();
    }

    /// `0x4F0DC0`: gives the 22 chatter assets back and clears the same members.
    pub fn unload(&mut self, engine: &mut impl ChatterEngine) {
        for hash in CHATTER_ASSETS {
            engine.release_asset(hash);
        }
        self.clear_poll();
    }

    /// The members both `0x4F0D20` and `0x4F0DC0` end with.
    fn clear_poll(&mut self) {
        self.mission_keys.fill(0);
        self.at_ef7c = 0;
        self.at_f244 = 0;
        self.quiet = 0.0;
    }
}

/// The manager and the world as [`health_walk`]'s callees.
struct Pass<'a, W> {
    chatter: &'a mut Chatter,
    world: &'a W,
}

impl<W: HealthWorld> PassSteps for Pass<'_, W> {
    fn vehicle_remarks(&mut self, guid: u32, seat: u32, dt: f32) {
        self.chatter.vehicle_remarks(guid, seat, dt, self.world);
    }

    fn health_record(&mut self, guid: u32) -> Option<usize> {
        self.chatter.health_record(guid, self.world)
    }

    fn health_level(&mut self, record: usize) {
        self.chatter.pool_level(record, self.world);
    }

    fn records_in_use(&self) -> usize {
        self.chatter.levels.in_use
    }

    fn free_unseen(&mut self, seen: &[u32]) {
        self.chatter.levels.free_unseen(seen);
    }
}

/// One character of the players' table (`0x4F0085..0x4F011F`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayerCharacter {
    /// `+0x20` of the player's record: the character's guid, 0 for none.
    pub guid: u32,
    /// What the object at `+0x08` answers to its method `+0x2C`, when there is one.
    pub control: Option<u32>,
    /// `+0x11C`: the guid the vehicle remarks are about.
    pub seat: u32,
}

/// What the health levels and the vehicle remarks ask of the game.
pub trait HealthWorld: ChatterWorld {
    /// The RuntimeHealth row of `guid` (`0x5857E0` on `0x17BEF78`): `(max at +0, current at +4)`.
    fn health(&self, guid: u32) -> Option<(f32, f32)>;
    /// The RuntimePhysicalLink owner of `guid` (the index `0xDF9160`, `0x648D80`), 0 for none.
    fn link_owner(&self, guid: u32) -> u32;
    /// Whether `guid` has a RtTickDamage row (`0x5857E0` on `0x17BFBF8`).
    fn tick_damaged(&self, guid: u32) -> bool;
    /// `0x4F20D0(eax = guid)`: the class of the vehicle.
    fn vehicle_class(&self, guid: u32) -> u32;
    /// The players' table in its dense order (`[0xDF9BA8]` rows).
    fn player_characters(&self) -> Vec<PlayerCharacter>;
}

/// What `0x4EFAC0` asks of the game.
pub trait ScoreWorld {
    /// The word at `+0x08` of the row of `guid` in the table `0x17BC778` (`[0x245D754]`), when there is a row.
    fn row_17bc778(&self, guid: u32) -> Option<u32>;
    /// `0x4F17E0(eax = object)`.
    fn test_4f17e0(&self, object: u32) -> bool;
}

/// `0x4EFAC0(eax = guid)`, which loads the table and runs on at `0x4EFAC6` through the hop `0x4E11D1`: 0.0 without a
/// row or with its word `+0x08` 0, else 1.0 (`[0xB9B664]`) when `0x4F17E0` accepts the word and -1.0 (`[0xDFDB5C]`)
/// when not.
pub fn score_4efac0(guid: u32, world: &impl ScoreWorld) -> f32 {
    match world.row_17bc778(guid) {
        Some(object) if object != 0 => {
            if world.test_4f17e0(object) {
                1.0
            } else {
                -1.0
            }
        }
        _ => 0.0,
    }
}

/// The chatter manager.
#[derive(Clone, Debug, PartialEq)]
pub struct Chatter {
    /// `+0x10`, `+0x5DD8`.
    pub queues: [Queue; PLAYERS],
    /// `+0xD758`: by message kind.
    pub kinds: Cooldowns,
    /// `+0xBF34`: by chatter line.
    pub lines: Cooldowns,
    /// The rows of `kinds` and of `lines`, as their writers keep them.
    pub kind_rows: CooldownRows,
    pub line_rows: CooldownRows,
    /// The byte `[0xCFDD19]` (1 in the image): 0 makes every kind's cooldown read 0.
    pub kind_cooldowns_on: bool,
    /// `+0x04`: bits 0 and 1 are cleared by the constructor.
    pub a04: u8,
    /// `+0xBC64`: the records of lines being said.
    pub playing: [Playing; PLAYING_LINES],
    /// `+0xBBAC`, count `+0xBC00`: the records in use, as indices of `playing`.
    pub speaking: Vec<usize>,
    /// `+0xBC08`, count `+0xBC5C`: the free records, the last taken first.
    pub silent: Vec<usize>,
    /// `+0xEF7C`: cleared with the mission keys.
    pub at_ef7c: u32,
    /// `+0xEF80` (byte).
    pub at_ef80: u8,
    /// `+0xF004`: the 0x200 bytes of the key index of the missions (0x80 keys), which the poll `0x4F0490` reads
    /// (`0x4F05CC`). It puts each mission's state byte at `+0xF204`, which the port does not hold.
    pub mission_keys: Vec<u8>,
    /// `+0xF244` (byte).
    pub at_f244: u8,
    /// `+0xF245`: 0 while `MrxState.IsLocked` answered true at the last asking, else 1.
    pub unlocked: bool,
    /// `0x198D8D8`: seconds since `MrxState.IsLocked` was asked.
    pub ask_age: f32,
    /// `0x198D8DC`: seconds since the missions were polled, counted while unlocked.
    pub poll_age: f32,
    /// `+0xF248`: seconds counted since the manager started, up to `quiet_for`.
    pub quiet: f32,
    /// `+0xF24C`: while `quiet` is below it, queue 0 is emptied unread (`[0xBAAFA4]`).
    pub quiet_for: f32,
    /// `0x16E930C`: the seconds of a kind that the duration table does not have.
    pub duration_miss: f32,
    /// The health records (`0xDCEB44`, a pool of its own beside the manager).
    pub levels: HealthLevels,
    /// `0x198D8D0`: seconds until the class-5 vehicle remark may be posted again.
    pub class5_wait: f32,
    /// `0x198D8D4`: the same for class 3.
    pub class3_wait: f32,
    /// `+0xBBA0`, `+0xBBA4`, `+0xBBA8`: the handles of the three event channels.
    pub channels: [u32; 3],
    /// The seconds each kind is held back once said (`0x16E930C`).
    pub durations: Durations,
}

impl Default for Chatter {
    /// The constructor `0x4EFE40`: each queue knows its player's index and holds nothing, the 20 records are
    /// constructed, both lists are empty, both cooldown tables are built.
    fn default() -> Chatter {
        let mut queues = [Queue::new(), Queue::new()];
        for (player, queue) in (0..).zip(queues.iter_mut()) {
            queue.player = player;
        }
        Chatter {
            queues,
            kinds: Cooldowns::default(),
            lines: Cooldowns::default(),
            kind_rows: CooldownRows::default(),
            line_rows: CooldownRows::default(),
            kind_cooldowns_on: true,
            a04: 0,
            playing: [Playing::default(); PLAYING_LINES],
            speaking: Vec::new(),
            silent: Vec::new(),
            at_ef7c: 0,
            at_ef80: 0,
            mission_keys: vec![0; 0x200],
            at_f244: 0,
            unlocked: true,
            ask_age: 0.0,
            poll_age: 0.0,
            quiet: 0.0,
            quiet_for: QUIET_SECONDS,
            duration_miss: 0.0,
            levels: HealthLevels::default(),
            class5_wait: 0.0,
            class3_wait: 0.0,
            channels: [0; 3],
            durations: Durations::default(),
        }
    }
}

impl Chatter {
    /// `0x4F0E90(ecx = kind, edi = manager)`: the seconds the kind is still held back.
    pub fn kind_cooldown(&self, kind: u32) -> f32 {
        if !self.kind_cooldowns_on {
            return 0.0;
        }
        self.kinds.seconds_of(kind)
    }

    /// `0x4F0F40(eax = &line)`: the seconds the chatter line is still held back.
    pub fn line_cooldown(&self, line: u32) -> f32 {
        self.lines.seconds_of(line)
    }

    /// Posts one of the manager's own remarks: [`REMARK_RADIUS`], not urgent.
    fn remark(&mut self, kind: u32, sender: u32, a08: u32, world: &impl ChatterWorld) {
        let mut message = Message::default();
        message.fill(sender, [kind, a08, 0, 0, 0, 0, 0], REMARK_RADIUS);
        self.post(&message, world);
    }

    /// `0x4EFC90(edi = record)`: sets the record's level from current over maximum health (6 without a row) and posts
    /// when the level falls below 5; a ratio that is not a number gives level 1. Then, whatever the level did, posts
    /// [`KIND_LINK_DAMAGED`] while what the person is linked to takes tick damage.
    pub fn health_level(&mut self, record: &mut HealthLevel, world: &impl HealthWorld) {
        let ratio = world.health(record.guid).map(|(max, current)| current / max);
        match ratio {
            None => record.level = 6,
            // [0xD2D838], [0xB9776C]
            Some(r) if r >= 0.99 => record.level = 6,
            Some(r) if r >= 0.75 => record.level = 5,
            Some(r) => {
                // [0xBBB99C], [0xBA8724], [0xB9C328]
                let (level, kind) = if r >= 0.5 {
                    (4, KIND_HURT)
                } else if r >= 0.4 {
                    (3, KIND_HURT)
                } else if r >= 0.15 {
                    (2, KIND_HURT)
                } else if 0.0 >= r {
                    (0, KIND_NO_HEALTH)
                } else {
                    (1, KIND_BADLY_HURT)
                };
                if record.level > level {
                    self.remark(kind, record.guid, record.guid, world);
                }
                record.level = level;
            }
        }
        let owner = world.link_owner(record.guid);
        if owner != 0 && world.tick_damaged(owner) {
            self.remark(KIND_LINK_DAMAGED, record.guid, 0, world);
        }
    }

    /// [`Chatter::health_level`] on the pool's record `i`.
    fn pool_level(&mut self, i: usize, world: &impl HealthWorld) {
        let mut record = self.levels.records[i];
        self.health_level(&mut record, world);
        self.levels.records[i] = record;
    }

    /// `0x4EFF40(guid)`: the record in use for `guid`; else a free one, put in use at level 6 and looked at once
    /// (`0x4EFC90`). With none free the exe writes through a null pointer; this answers none. Gives the record's index.
    pub fn health_record(&mut self, guid: u32, world: &impl HealthWorld) -> Option<usize> {
        if let Some(i) = self.levels.find(guid) {
            return Some(i);
        }
        self.levels.free_count = self.levels.free_count.checked_sub(1)?;
        let i = self.levels.free[self.levels.free_count];
        if self.levels.in_use < HEALTH_RECORDS {
            self.levels.active[self.levels.in_use] = i;
            self.levels.in_use += 1;
        }
        self.levels.records[i] = HealthLevel { guid, level: 6, a05: 6 };
        self.pool_level(i, world);
        Some(i)
    }

    /// `0x4EFB60(edi = guid, esi = vehicle; xmm2 = dt)`: ages the two waits, then posts [`KIND_VEHICLE`] for a vehicle
    /// of class 3 (then waits 50 s, `[0xB984AC]`) or of class 5 (35 s, `[0xBEAD10]`) whose wait is over.
    pub fn vehicle_remarks(&mut self, guid: u32, vehicle: u32, dt: f32, world: &impl HealthWorld) {
        let class5_ready = 0.0 >= self.class5_wait;
        if !class5_ready {
            self.class5_wait -= dt;
        }
        let class3_ready = 0.0 >= self.class3_wait;
        if !class3_ready {
            self.class3_wait -= dt;
        }
        if world.vehicle_class(vehicle) == 3 {
            if class3_ready {
                self.remark(KIND_VEHICLE, guid, vehicle, world);
                self.class3_wait = 50.0;
            }
        } else if world.vehicle_class(vehicle) == 5 && class5_ready {
            self.remark(KIND_VEHICLE, guid, vehicle, world);
            self.class5_wait = 35.0;
        }
    }

    /// `0x4F0070(dt)` over the world's players: [`health_walk`] on this manager.
    pub fn health_pass(&mut self, dt: f32, world: &impl HealthWorld) {
        let players = world.player_characters();
        health_walk(&players, dt, &mut Pass { chatter: self, world });
    }

    /// `0x4F10D0(message)`: unless the message is urgent, drops it while its kind is held back; else finds where the
    /// sender is and offers the message to every player's queue. Tells whether any queue took it. The entry ends in a
    /// jump through `[0x244FBFC]`, whose body `0x51F501` reloads the manager and returns to `0x4F10E5`.
    pub fn post(&mut self, message: &Message, world: &impl ChatterWorld) -> bool {
        if message.flags & 1 == 0 && self.kind_cooldown(message.kind) > 0.0 {
            return false;
        }
        let Some(sender) = world.position(message.sender) else {
            return false;
        };
        let players = world.player_count().clamp(0, PLAYERS as i32) as usize;
        let mut taken = false;
        for queue in self.queues.iter_mut().take(players) {
            let listening = world.listening_point(queue.player);
            taken |= queue.offer(message, listening, sender);
        }
        taken
    }
}

/// One record of a line being said now (`0x24` bytes; the manager holds 20 from `+0xBC64`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Playing {
    /// `+0x00`: the speaker's guid.
    pub speaker: u32,
    /// `+0x04`: the seconds left.
    pub seconds: f32,
    /// `+0x08`: the line.
    pub line: u32,
    /// `+0x0C`: the message's voice.
    pub voice: u32,
    /// `+0x10`.
    pub a10: u32,
    /// `+0x14`: the chatter row.
    pub row: u32,
    /// `+0x18`: the message's `+0x28`.
    pub a18: u32,
    /// `+0x1C`: the message's `+0x08`.
    pub a1c: u32,
    /// `+0x20`: the message's kind.
    pub kind: u32,
}

impl Playing {
    /// `0x4EFA60`: the constructor, which leaves `+0x08`, `+0x0C` and `+0x14` as they were.
    pub fn construct(&mut self) {
        self.speaker = 0;
        self.seconds = 0.0;
        self.a10 = 0;
        self.a18 = 0;
        self.a1c = 0;
        self.kind = 0;
    }
}
