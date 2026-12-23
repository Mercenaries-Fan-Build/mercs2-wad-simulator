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
//!
//! What is said: a chatter asset's `data` is the version and rows ([`ChatterAsset::read`], `0x45D3F0`). A row is a kind,
//! five conditions and lines. A queued message gets a priority and the sender's asset ([`Chatter::classify`]), the rows
//! that weigh above 0 for it are found ([`rows_for`]), one gives a line by weight ([`Chatter::pick_line`]) and the line
//! is started ([`Chatter::say_row`]) through [`LineOut`], which hands the sound and its speaker to the audio side.
//!
//! What ends a line: the sound player reports each voice it starts or ends on the manager's third event channel
//! ([`Chatter::line_reports`], `0x4F0AB0`); without a report a record lives its 15 s. The first channel's speakers are
//! cut off ([`Chatter::cut_off`], `0x4F07E0`), the second's too ([`Chatter::stop_speakers`], `0x4F09F0`). Lines that
//! name a mission are gated by the script's answer ([`Chatter::record_mission_states`], `0x4F0490`).

use std::sync::Once;

use mercs2_formats::shader_registry::pool_find;

use crate::mind::Known;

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
#[derive(Clone, Copy, Debug, Default, PartialEq)]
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

/// The two records the manager leaves on a speaker's mind.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RemarkBoxes {
    /// Mind `+0x1734`, 24 bytes; its `flag` (`+0x1744`) marks it full.
    pub cue: Cue,
    /// Mind `+0x17F4`, 48 bytes.
    pub urgent: Message,
    /// Mind `+0x1824` (byte).
    pub urgent_waiting: bool,
}

impl RemarkBoxes {
    /// `0x5733D0(eax = &cue, ecx = mind)`: unless a cue is still there (`+0x1744` not 0), stores this one; for the
    /// kinds `0xB00CF020` and `0x74DC4E1B` its seconds (`+0x1740`) are then 1.0 (`[0xB9B664]`).
    pub fn store_cue(&mut self, cue: &Cue) {
        if self.cue.flag != 0 {
            return;
        }
        self.cue = *cue;
        if cue.kind == 0xB00C_F020 || cue.kind == 0x74DC_4E1B {
            self.cue.seconds = 1.0;
        }
    }

    /// `0x5734C0(ecx = &message, eax = mind)`: stores the message over whatever was there and marks it waiting.
    pub fn store_urgent(&mut self, message: &Message) {
        self.urgent = *message;
        self.urgent_waiting = true;
    }
}

/// `0x575E10(edi = mind, ecx = subject; out)`, the mind's own attitude to a subject, from its record of it
/// (`known`, none when the mind has no record): the record's `+0xE4`, no higher than -38.0 (`[0xBEACA4]`) when bit 9 of
/// its `+0xE8` is set.
pub fn remembered_575e10(known: Option<&Known>) -> Option<f32> {
    let known = known?;
    let value = known.at_e4;
    // COMISS, JBE: an unordered value is kept.
    Some(if known.flags_e8 & 0x200 != 0 && value > -38.0 { -38.0 } else { value })
}

/// The manager's callees outside this module's data.
pub trait ChatterEngine {
    /// `0x5150D0([0x1175DBC], speaker, line)`: stops the line's sound.
    fn stop_line(&mut self, speaker: u32, line: u32);
    /// `0x58FB10(edi = [0x1175E54]; &cue)`: hands the cue to the mind of `cue.speaker` (the body `0x6072C0`), whose
    /// `0x5733D0` stores its words at mind `+0x1734` unless the byte `+0x1744` (the stored flag, 1) is still set, then
    /// writes 1.0 to `+0x1740` for the kinds `0xB00CF020` and `0x74DC4E1B`. A speaker with no mind here goes to
    /// `0x59AB80`.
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
    /// `0x4F0490` is due. [`PollScripts::mission_states`] is asked right after.
    fn poll_missions(&mut self);
    /// `MrxMissionFlow.GetMissionStates()` (module `0x1A266D2`, called at `0x4F0522`): the hashes of each pair's
    /// mission name and state name, in the list's order (the active mission is listed twice, `"active"` last). None
    /// while no script can be asked (byte `+0x63` of `[0x1175CDC]` is 0, the module is not loaded, or no table comes
    /// back).
    fn mission_states(&mut self) -> Option<Vec<(u32, u32)>> {
        None
    }
}

/// The state names `0x4F0490` knows (`0x4F0624`, `0x4F0637`, `0x4F0648`): `"incomplete"`, `"active"` and
/// `"complete"`, stored as 0, 1 and 2. Any other name is stored as 3.
pub const MISSION_INCOMPLETE: u32 = 0x7B85_5F9D;
pub const MISSION_ACTIVE: u32 = 0x591F_E2DF;
pub const MISSION_COMPLETE: u32 = 0xB674_1F78;

/// One record of the third event channel as `0x4F0AB0` reads it: the words `+0x00`, `+0x04` and `+0x0C` of its 20
/// bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineReport {
    /// `+0x00`: the speaker.
    pub speaker: u32,
    /// `+0x04`: the line's cue.
    pub cue: u32,
    /// `+0x0C`: [`REPORT_FAILED`], [`REPORT_ENDED`] or [`REPORT_STARTED`]; any other value does nothing.
    pub kind: u32,
}

/// The sound player could not start the line (`0x6033F9`, `0x603C37`, `0x28E404B`).
pub const REPORT_FAILED: u32 = 0;
/// The line's voice ended (`0x6037AF`).
pub const REPORT_ENDED: u32 = 1;
/// The line's voice started (`0x603CD9`).
pub const REPORT_STARTED: u32 = 2;

/// A [`Playing::row`] that names no line: the exe's null pointer at record `+0x14` (tested at `0x4F0B97`).
/// [`Chatter::say_row`] never stores it.
pub const NO_LINE: u32 = u32::MAX;

/// The seconds a line has once its voice started (`[0xB9851C]`).
pub const STARTED_SECONDS: f32 = 120.0;

/// What the third event channel's reader asks of the game, beside [`ChatterEngine`].
pub trait LineReports: ChatterEngine {
    /// `0x4F2280` with the record `{speaker, 0xD388246C, value, -1.0, 1}`: 1.0 as the speaker starts to talk, 0.0 as
    /// its line ends.
    fn talking(&mut self, speaker: u32, value: f32);
    /// `and byte ptr [line+0xB], 0xEF` (`0x4F0B9B`): the line `line` of row `row` of the chatter asset `voice` takes
    /// no part again (its flag `0x10` is cleared in the loaded asset).
    fn drop_line(&mut self, voice: u32, row: usize, line: usize);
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

/// The weight `0x4F1790(eax = a, edi = b)` gives, with `template_of` for `0x6654B0` (the template of a key) and
/// `template_named` for `0x672F60` (the template of a name hash): -1 for no `a`; 1 when they are the same; 2
/// (`[0xB92874]`) when `a`'s template (`a` itself when negative as a signed word, else `0x6654B0(a)`) is the non-zero
/// template named `b`; else -1.
pub fn weight_4f1790(
    a: u32,
    b: u32,
    template_of: impl FnOnce(u32) -> u32,
    template_named: impl FnOnce(u32) -> u32,
) -> f32 {
    if a == 0 {
        return -1.0;
    }
    if b == a {
        return 1.0;
    }
    let of_a = if (a as i32) < 0 { a } else { template_of(a) };
    let of_b = template_named(b);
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
                    self.poll_missions(scripts);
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
                    self.poll_missions(scripts);
                }
                self.unlocked = true;
            }
        }
    }

    /// `0x4F0490`: asks the script for the mission states and records them. With no answer nothing changes, and until
    /// the first one [`Chatter::pick_line`] leaves out every line that names a mission.
    fn poll_missions(&mut self, scripts: &mut impl PollScripts) {
        scripts.poll_missions();
        match scripts.mission_states() {
            Some(states) => self.record_mission_states(&states),
            None => {
                static NO_ANSWER: Once = Once::new();
                NO_ANSWER.call_once(|| println!("[unported] 0x004F0490: the host gives no mission states"));
            }
        }
    }

    /// `0x4F05D4..0x4F0675`, the walk of `0x4F0490` over the script's list: each pair whose name is in the missions'
    /// index sets that mission's state to 0, 1 or 2 by the state's name, else 3. A name no line gave is passed over.
    pub fn record_mission_states(&mut self, states: &[(u32, u32)]) {
        let keys = self.mission_slot_keys();
        for &(mission, name) in states {
            let Some(slot) = pool_find(mission, &keys) else {
                continue;
            };
            let state = match name {
                MISSION_INCOMPLETE => 0,
                MISSION_ACTIVE => 1,
                MISSION_COMPLETE => 2,
                _ => 3,
            };
            // `cmp dl,0x3F; ja`: an index above the states is left alone.
            if let Some(held) = self.mission_states.get_mut(usize::from(self.mission_rows[slot])) {
                *held = state;
            }
        }
        self.missions_answered = true;
    }

    /// `0x4F0AB0`, the third event channel, on the records it gives, in order. One counts when its speaker is saying a
    /// line and that line's `+0x10` is the record's cue. [`REPORT_STARTED`] gives the line 120 s and marks the speaker
    /// talking; [`REPORT_ENDED`] stops and releases it, then marks the speaker silent; [`REPORT_FAILED`] drops the line
    /// from its asset, then stops and releases it.
    pub fn line_reports(&mut self, reports: &[LineReport], engine: &mut impl LineReports) {
        for report in reports {
            let Some(record) = self.line_of(report.speaker) else {
                continue;
            };
            let line = self.playing[record];
            if line.a10 != report.cue {
                continue;
            }
            match report.kind {
                REPORT_FAILED => {
                    if line.row != NO_LINE {
                        engine.drop_line(line.voice, (line.row >> 16) as usize, (line.row & 0xFFFF) as usize);
                    }
                    self.stop_speaker(report.speaker, report.cue, engine);
                }
                REPORT_ENDED => {
                    if self.stop_speaker(report.speaker, report.cue, engine) {
                        engine.talking(report.speaker, 0.0);
                    }
                }
                REPORT_STARTED => {
                    self.playing[record].seconds = STARTED_SECONDS;
                    engine.talking(report.speaker, 1.0);
                }
                _ => {}
            }
        }
    }

    /// `0x4F07E0(primary)`, the first event channel, on the speakers it gives (`0x4B2230`), in order: a speaker saying a
    /// line is stopped and released. Then, when `remark` (the argument, `[0x1175D28] == 0`) and the speaker has a
    /// chatter asset (`chatter_set`, the row of the table `0x17BD498`) that is there, `said` is called with that asset's
    /// hash and the speaker's [`KIND_NO_HEALTH`] message, which [`Chatter::say_remark`] says.
    pub fn cut_off<E: ChatterEngine>(
        &mut self,
        speakers: &[u32],
        remark: bool,
        engine: &mut E,
        chatter_set: impl Fn(u32) -> Option<u32>,
        mut said: impl FnMut(&mut Chatter, &mut E, u32, &Message),
    ) {
        for &guid in speakers {
            // `0x4F080D`: only a guid above 0 as a signed word is looked for; the remark is tried for any.
            if let Some(index) = self.speaking_index(guid) {
                let line = &mut self.playing[self.speaking[index]];
                line.seconds = 0.0;
                engine.stop_line(line.speaker, line.line);
                self.release(index as i32);
            }
            if !remark {
                continue;
            }
            if let Some(voice) = chatter_set(guid) {
                let mut message = Message::default();
                message.fill(guid, [KIND_NO_HEALTH, guid, 0, 0, 0, 0, 0], REMARK_RADIUS);
                said(self, engine, voice, &message);
            }
        }
    }

    /// The remark `0x4F07E0` makes for a speaker it cut off (`0x4F095A..0x4F09C0`): the rows of the asset `voice`
    /// (whatever its state) that weigh above 0 for `message`, given to `0x4F1230` with `here` 0, so the line's cue goes
    /// out through [`LineOut::send_line`].
    pub fn say_remark(
        &mut self,
        voice: u32,
        message: &Message,
        seed: &mut u32,
        world: &(impl ConditionWorld + ?Sized),
        game: &mut impl LineOut,
    ) {
        let ctx = RemarkContext::of(message);
        let Some(asset) = game.chatter_asset(voice).map(|(_, asset)| asset.clone()) else {
            return;
        };
        // No kind but 0xF4434ADE asks for [0xD0094A].
        let rows = rows_for(&asset, &ctx, false, world);
        self.say_row(message, false, &asset, &rows, seed, game);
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
        self.missions_answered = false;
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
    /// (`0x4F05CC`). `+0xF244` counts the missions named.
    pub mission_keys: Vec<u8>,
    /// `+0xEF81`: the mission index of each slot.
    pub mission_rows: Vec<u8>,
    /// `+0xF204`: the state of each mission, by index.
    pub mission_states: Vec<i8>,
    /// `+0xF244` (byte).
    pub at_f244: u8,
    /// The port's own: whether the script has given the mission states since the index was cleared. The exe asks and
    /// has its answer at once; a host that cannot give one leaves this false.
    pub missions_answered: bool,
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
            mission_rows: vec![0; MISSION_SLOTS],
            mission_states: vec![0; MISSIONS],
            at_f244: 0,
            missions_answered: false,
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

/// The message kinds, in the order of their indices (the hash table `[0xE8AE00]`, `0x1278F78`, as `0x45B390` builds
/// it): a row's `conditions[0]` is the index of its kind.
pub const KINDS: [u32; 50] = [
    0x065B_D62D, 0x5FB7_650A, 0x2B7B_4C64, 0x253C_FD09, 0x8908_67B8, 0x9761_2E0B, 0x8564_8F87, 0xDC95_4149, 0x6BE9_5BD5,
    0x14B4_4807, 0xBF0C_1F5D, 0xDC70_60F2, 0x7816_6819, 0x4525_637D, 0x00F8_A1AC, 0xCA1B_7457, 0x4872_AC15, 0x939E_5ED5,
    0x438C_974D, 0xBB42_7635, 0x29C1_0C91, 0xF443_4ADE, 0x982A_4F1E, 0x8AE3_D3BD, 0x5870_29A5, 0x5A87_0EB5, 0xB00C_F020,
    0x74DC_4E1B, 0xAC89_2801, 0x0D15_79B5, 0xB4DA_003B, 0xA9FC_5F87, 0x4997_B44A, 0x8602_E37D, 0x7962_CAF5, 0x50CF_4B79,
    0x4E1A_2D0D, 0x2E16_ACCD, 0xE887_67E7, 0xC48A_F6BE, 0xC1FC_72DA, 0x7E7D_B1E6, 0x0683_052C, 0x5BB1_2A5A, 0x1F22_DA4E,
    0x2E0D_7E3F, 0xE91C_1503, 0x3BDC_9DD4, 0xD697_2703, 0x9F3C_B6AA,
];

/// One condition a row may name: `(name hash, how it is judged, argument)`. How: 0 no weight, 1 nothing to judge, 2
/// `0x4F1790` against the argument, 3 the subject has the label the argument names, 4 [`condition_4f18b0`] by name.
pub type Condition = (u32, u8, u32);

/// The conditions of a row's `conditions[1]`, on the message's `+0x08` (`0x1277090`).
pub const CONDITIONS_A: [Condition; 61] = [
    (0xC12A7BD6, 3, 0xC12A7BD6), (0xBE65FDD0, 2, 0xBE65FDD0), (0xE64293B9, 2, 0x8387E850), (0x9CDBD62D, 4, 0),
    (0x320AE6D0, 3, 0x320AE6D0), (0xBBC34EF4, 3, 0xBBC34EF4), (0xC864E4A2, 4, 0), (0xED057225, 1, 0),
    (0x8B05E88E, 2, 0x8B05E88E), (0xD3949C08, 2, 0xD3949C08), (0x45847B03, 4, 0), (0xE6124E8D, 2, 0xE6124E8D),
    (0x3F93CEF7, 2, 0x3F93CEF7), (0xCE27C791, 4, 0), (0x41359CCE, 3, 0x41359CCE), (0x26EC3650, 4, 0),
    (0xD64BB122, 3, 0xD64BB122), (0xBA7E37D8, 3, 0xBA7E37D8), (0xD42952D1, 4, 0), (0x5DF8E416, 2, 0x5DF8E416),
    (0x33ED14DE, 3, 0x33ED14DE), (0xCAAE5A93, 4, 0), (0x1BBDB954, 3, 0x1BBDB954), (0x4B70A0E0, 4, 0),
    (0x6C42D8C8, 4, 0), (0xB6931109, 3, 0xB6931109), (0x83A0A580, 2, 0x83A0A580), (0x800DC82E, 4, 0),
    (0xB06FC6E8, 3, 0xF3144C8E), (0x2318B429, 2, 0x2318B429), (0xD3EFD673, 2, 0xD3EFD673), (0x0118204A, 2, 0x0118204A),
    (0xAB74E231, 3, 0x00208485), (0x030E6C38, 3, 0x030E6C38), (0xD681012A, 4, 0), (0xA14A4912, 4, 0),
    (0xFAC532DF, 3, 0xFAC532DF), (0xCC3B6AF6, 4, 0), (0xD98649F8, 3, 0xD98649F8), (0x1A323016, 3, 0xE947B797),
    (0xB6FD8360, 4, 0), (0x3E554AF8, 4, 0), (0x4D401679, 3, 0xC18215FE), (0xD48C7D34, 2, 0xD48C7D34),
    (0x60437246, 2, 0x60437246), (0xA5EA494B, 2, 0xA5EA494B), (0x858035CC, 2, 0x858035CC), (0x386E6475, 4, 0),
    (0x59409867, 4, 0), (0xFA8FBA6D, 2, 0xFA8FBA6D), (0x75E8C74D, 4, 0), (0x9C928E96, 3, 0x9C928E96),
    (0x34E88537, 4, 0), (0xEA4DEF62, 2, 0xEA4DEF62), (0xB5CCFA4C, 3, 0xB5CCFA4C), (0xC686AE99, 4, 0),
    (0xFA10EAC6, 4, 0), (0xB4420059, 3, 0xB4420059), (0x5FFB1CB3, 4, 0), (0x60193A2D, 2, 0x60193A2D),
    (0x27DE7135, 1, 0),
];

/// Of `conditions[2]`, on `+0x0C` (`0x1277460`).
pub const CONDITIONS_B: [Condition; 16] = [
    (0xBBC34EF4, 4, 0), (0x14A367C6, 4, 0), (0xD64BB122, 3, 0xD64BB122), (0x3D0A6213, 4, 0), (0x34DB53E5, 4, 0),
    (0xB10D73CE, 3, 0xB10D73CE), (0xB06FC6E8, 3, 0xF3144C8E), (0x030E6C38, 3, 0x030E6C38), (0xB0C1E2BF, 3, 0xF3144C8E),
    (0xF5DB72BE, 4, 0), (0xEF2385DE, 4, 0), (0x1A323016, 3, 0xE947B797), (0x4D401679, 3, 0xC18215FE),
    (0x59409867, 4, 0), (0xB4420059, 3, 0xB4420059), (0x27DE7135, 1, 0),
];

/// Of `conditions[3]`, on `+0x10` (`0x12775E0`).
pub const CONDITIONS_C: [Condition; 20] = [
    (0xC12A7BD6, 4, 0), (0x45847B03, 4, 0), (0x496D5A75, 4, 0), (0x60437246, 4, 0), (0x34E88537, 4, 0),
    (0xC686AE99, 4, 0), (0x2B8D1FDF, 4, 0), (0xE6124E8D, 3, 0xE6124E8D), (0xCE27C791, 3, 0xCE27C791),
    (0x83A0A580, 3, 0x83A0A580), (0x71246D6D, 3, 0x71246D6D), (0xA5EA494B, 3, 0xA5EA494B), (0x5DF8E416, 3, 0x5DF8E416),
    (0x8B05E88E, 3, 0x8B05E88E), (0xD3949C08, 3, 0xD3949C08), (0xD3EFD673, 3, 0xD3EFD673), (0xABF77BF9, 4, 0),
    (0x60193A2D, 3, 0x60193A2D), (0x27DE7135, 1, 0), (0xFA10EAC6, 4, 0),
];

/// Of `conditions[4]` (`0x1277720`). The fifth entry has no name, so no row names it.
pub const CONDITIONS_D: [Condition; 5] =
    [(0x27DE7135, 1, 0), (0x5A37E73C, 4, 0), (0x8C3674E5, 4, 0), (0xE2C0D9F5, 0, 0), (0, 0, 0)];

/// Of `conditions[5]` (`0x1277560`).
pub const CONDITIONS_E: [Condition; 8] = [
    (0x27DE7135, 1, 0), (0xB4420059, 3, 0xB4420059), (0x30E4A26F, 3, 0x30E4A26F), (0xBBC34EF4, 3, 0xBBC34EF4),
    (0x41359CCE, 3, 0x41359CCE), (0xC18215FE, 3, 0xC18215FE), (0xB10D73CE, 3, 0xB10D73CE), (0xE947B797, 3, 0xE947B797),
];

/// What a row's conditions ask of the game.
pub trait ConditionWorld {
    /// `0x4F17E0(eax = guid, edi = label)`: whether `guid` has the label.
    fn has_label(&self, guid: u32, label: u32) -> bool;
    /// `0x4F1ED0(eax = guid)`: whether `guid` has label `0xAD431BF0`.
    fn soldier_4f1ed0(&self, guid: u32) -> bool {
        self.has_label(guid, 0xAD43_1BF0)
    }
    /// `0x4F1FA0(eax = guid)`: a [`ConditionWorld::soldier_4f1ed0`] with label `0x30E4A26F` or `0x51728909`.
    fn soldier_4f1fa0(&self, guid: u32) -> bool {
        self.soldier_4f1ed0(guid) && (self.has_label(guid, 0x30E4_A26F) || self.has_label(guid, 0x5172_8909))
    }
    /// `0x4F20D0(eax = guid)`: the class of the vehicle.
    fn vehicle_class_4f20d0(&self, guid: u32) -> u32;
    /// What the object `0x432740` finds for `guid` answers to its method `+0x60`, when there is one.
    fn object_value_60(&self, guid: u32) -> Option<f32>;
    /// `0x4F2090(eax = guid)`: a vehicle of class 2 whose object's value is above 3000 (`[0xBEAAAC]`).
    fn heavy_4f2090(&self, guid: u32) -> bool {
        self.vehicle_class_4f20d0(guid) == 2 && self.object_value_60(guid).is_some_and(|v| v > 3000.0)
    }
    /// `0x4E1270(edi = guid)` (the body `0x50FA60`): whether `guid` is the unit (`+0x40`) of one of the window
    /// spawners (`0xDCCB00`, count `[0xDCCE24]`; `mercs2_population`'s `RuntimeSpawner::unit`); false for 0. None when
    /// the host cannot say.
    fn listed_4e1270(&self, guid: u32) -> Option<bool>;
    /// `0x588350(eax = guid)`.
    fn faction_588350(&self, guid: u32) -> u32;
    /// `0x5880D0(from, to)`: how `from` feels about `to`.
    fn relation_5880d0(&self, from: u32, to: u32) -> f32;
    /// `0x588730(speaker; esi = subject)`: how `speaker` takes `subject`. For a speaker with SeatLink rows
    /// (`0xDF8188`), the lowest answer among the seats' riders (each its own memory of the subject,
    /// [`remembered_575e10`], else `0x5880D0`), 0.0 when no seat counts; else its own memory, else `0x5880D0`. None
    /// when the host cannot say.
    fn attitude_588730(&self, speaker: u32, subject: u32) -> Option<f32>;
    /// The word `+0x00` of the row of `guid` in the table `0x17BCC78` (`TimerResponse`). The inner None: no row. The
    /// outer: the host cannot say.
    fn row_17bcc78(&self, guid: u32) -> Option<Option<u32>>;
    /// Whether the table `0x17BCAE8` (`Explosive`) has a row for `key`. None when the host cannot say.
    fn has_row_17bcae8(&self, key: u32) -> Option<bool>;
    /// Whether the table `0x17BCB88` has a row for `guid`.
    fn has_row_17bcb88(&self, guid: u32) -> bool;
    /// Whether the table `0x17BE168` has a row for `guid`.
    fn has_row_17be168(&self, guid: u32) -> bool;
    /// The word at `+0x08` of the row of `guid` in the table `0x17BC778`.
    fn row_17bc778(&self, guid: u32) -> Option<u32>;
    /// `0x6654B0(key)`: the template of a key.
    fn template_of_6654b0(&self, key: u32) -> u32;
    /// `0x672F60(name)`: the template of a name hash, 0 for none.
    fn template_named_672f60(&self, name: u32) -> u32;
    /// `0x4F1790(eax = a, edi = b)`: [`weight_4f1790`] over the two callees above.
    fn weight_4f1790(&self, a: u32, b: u32) -> f32 {
        weight_4f1790(a, b, |a| self.template_of_6654b0(a), |b| self.template_named_672f60(b))
    }
    /// `0x4F18B0`: [`condition_4f18b0`].
    fn judge_4f18b0(&self, condition: u32, subject: u32, speaker: u32, position: u32) -> Option<f32> {
        condition_4f18b0(condition, subject, speaker, position, self)
    }
    /// `0x4EFAC0(eax = guid)` with `label` in `edi`: [`score_4efac0`], whose `0x4F17E0` tests that label.
    fn score_4efac0(&self, guid: u32, label: u32) -> f32 {
        score_4efac0(guid, &Labelled { world: self, label })
    }
}

/// [`score_4efac0`]'s callees for a caller that has left `label` in `edi`, which `0x4F17E0` tests.
struct Labelled<'a, W: ?Sized> {
    world: &'a W,
    label: u32,
}

impl<W: ConditionWorld + ?Sized> ScoreWorld for Labelled<'_, W> {
    fn row_17bc778(&self, guid: u32) -> Option<u32> {
        self.world.row_17bc778(guid)
    }

    fn test_4f17e0(&self, object: u32) -> bool {
        self.world.has_label(object, self.label)
    }
}

/// 1.0 (`[0xB9B664]`) or -1.0 (`[0xDFDB5C]`).
fn yes(is: bool) -> f32 {
    if is {
        1.0
    } else {
        -1.0
    }
}

/// Passes on a host's answer, and logs once, by the exe's address, that the host has none.
fn asked<T>(answer: Option<T>, logged: &Once, address: u32) -> Option<T> {
    if answer.is_none() {
        logged.call_once(|| println!("[unported] 0x{address:08X}: the host cannot say; rows that ask are left out"));
    }
    answer
}

/// `0x4F18B0(eax = condition, ecx = subject; speaker, position)`: how the named condition judges `subject` at a row's
/// `position` (0..4): 1 yes, -1 no, 0 for a name it does not know. None when the host cannot answer what the condition
/// asks. [`ConditionWorld::judge_4f18b0`] is how [`row_weight`] reaches it.
pub fn condition_4f18b0(
    condition: u32,
    subject: u32,
    speaker: u32,
    position: u32,
    world: &(impl ConditionWorld + ?Sized),
) -> Option<f32> {
    static ATTITUDE: Once = Once::new();
    static TIMER: Once = Once::new();
    static EXPLOSIVE: Once = Once::new();
    static SPAWNED: Once = Once::new();
    if position == 3 {
        let x = asked(world.attitude_588730(speaker, subject), &ATTITUDE, 0x0058_8730)?;
        // COMISS 0, x; an unordered x is not above 0.
        return Some(match condition {
            0x5A37_E73C => yes(0.0 <= x || x.is_nan()),
            0x8C36_74E5 => yes(0.0 > x),
            _ => 0.0,
        });
    }
    let labelled = |label: u32| world.has_label(subject, label);
    let soldier_with = |label: u32| world.soldier_4f1ed0(subject) && labelled(label);
    let class = || world.vehicle_class_4f20d0(subject);
    let scored = |label: u32| world.score_4efac0(subject, label);
    Some(match condition {
        0 | 0x27DE_7135 => 1.0,
        0x26EC_3650 => yes(soldier_with(0x4135_9CCE)),
        0x2B8D_1FDF => yes(class() != 0),
        0x34DB_53E5 => {
            if !labelled(0xAD43_1BF0) || subject == speaker {
                return Some(-1.0);
            }
            let x = world.relation_5880d0(speaker, subject);
            yes(x >= 0.0)
        }
        0x34E8_8537 => u8::from(subject == 0x34E8_8537).into(),
        0x386E_6475 => {
            let of_speaker = world.faction_588350(speaker);
            let of_subject = world.faction_588350(subject);
            yes(of_speaker != 0 && of_speaker == of_subject)
        }
        0x3D0A_6213 => yes(0.0 > world.relation_5880d0(speaker, subject)),
        0x3E55_4AF8 => yes(soldier_with(0xC182_15FE)),
        0x4584_7B03 => yes(class() == 6),
        0x496D_5A75 | 0x4B70_A0E0 => {
            let row = if subject == 0 { None } else { asked(world.row_17bcc78(subject), &TIMER, 0x017B_CC78)? };
            let both = match row {
                Some(key) => asked(world.has_row_17bcae8(key), &EXPLOSIVE, 0x017B_CAE8)?,
                None => false,
            };
            if both {
                1.0
            } else if position == 2 {
                scored(0x496D_5A75)
            } else {
                -1.0
            }
        }
        0x5172_8909 | 0xD681_012A | 0xF5DB_72BE => yes(world.soldier_4f1fa0(subject)),
        0x5940_9867 => yes(subject != 0 && speaker == subject),
        0x5FFB_1CB3 => yes(soldier_with(0xB442_0059)),
        0x6043_7246 => scored(0x6F93_77A7),
        0x655C_39E6 | 0xA14A_4912 => yes(class() == 4),
        0x6C42_D8C8 => yes(soldier_with(0xB10D_73CE)),
        0x74FD_1BA9 => yes(subject != 0 && world.has_row_17bcb88(subject)),
        0x75E8_C74D => yes(world.has_row_17be168(subject)),
        0x800D_C82E => yes(class() == 7),
        0x9CDB_D62D => yes(class() == 3),
        0xABF7_7BF9 => yes(labelled(0xABF7_7BF9)),
        0xB6FD_8360 => yes(soldier_with(0xE947_B797)),
        0xC0C3_F018 => yes(matches!(class(), 8 | 7)),
        0xC12A_7BD6 => scored(0xEEA5_E7F2),
        0xC686_AE99 => {
            if subject == 0xC686_AE99 || class() == 5 {
                1.0
            } else if position == 2 {
                scored(0x2C08_E48D)
            } else {
                -1.0
            }
        }
        0xC864_E4A2 => yes(soldier_with(0xBBC3_4EF4)),
        0xCAAE_5A93 => yes(asked(world.listed_4e1270(subject), &SPAWNED, 0x004E_1270)?),
        0xCC3B_6AF6 => {
            if speaker == 0 || subject == 0 {
                return Some(-1.0);
            }
            // [0xBBC7EC] = 0.25
            let x = world.relation_5880d0(speaker, subject);
            yes((0.0..0.25).contains(&x))
        }
        0xCE27_C791 => yes(class() == 2),
        0xD260_1C86 | 0xD429_52D1 => yes(soldier_with(0xDCC8_B14D)),
        0xE291_C7ED => yes(class() == 8),
        0xEF23_85DE => yes(labelled(0xD64B_B122) || labelled(0x030E_6C38)),
        0xFA10_EAC6 => yes(world.heavy_4f2090(subject)),
        _ => 0.0,
    })
}

/// What a row is judged for: the speaker and the message.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RemarkContext {
    /// `+0x00`: the speaker's guid.
    pub speaker: u32,
    /// `+0x04`: the message's kind.
    pub kind: u32,
    /// `+0x08`, `+0x0C`, `+0x10`: the message's words.
    pub a08: u32,
    pub a0c: u32,
    pub a10: u32,
}

impl RemarkContext {
    /// The words of `message` the judging reads: its first five.
    pub fn of(message: &Message) -> RemarkContext {
        RemarkContext {
            speaker: message.sender,
            kind: message.kind,
            a08: message.a08,
            a0c: message.a0c,
            a10: message.a10,
        }
    }
}

/// `0x45D130(eax = context; row)`: the weight of one row for a remark: 0 for another kind, else what the last condition
/// judged answered (1 when none judged). The first two conditions end the row at once with a weight not above 0.
/// A row with a condition the host cannot answer weighs 0, so it is left out.
/// `flag_d0094a` is the byte `[0xD0094A]`: at 0 nobody says `0xF4434ADE` of himself (-1).
pub fn row_weight(row: &ChatterRow, ctx: &RemarkContext, flag_d0094a: bool, world: &(impl ConditionWorld + ?Sized)) -> f32 {
    if row.kind != ctx.kind {
        return 0.0;
    }
    if !flag_d0094a && ctx.kind == 0xF443_4ADE && ctx.a08 == ctx.speaker {
        return -1.0;
    }
    let pair = |a: u32, b: u32| world.weight_4f1790(a, b);
    // A signed byte below 0 is past the table's end in the exe's unsigned compare.
    let named = |table: &'static [Condition], i: usize| table.get(usize::from(row.conditions[i])).copied();
    // Err: the host cannot answer, and the row is left out. Ok(None): nothing to judge.
    let judged = |(name, how, arg): Condition, subject: u32, position: u32| match how {
        2 => Ok(Some(pair(subject, arg))),
        3 => Ok(Some(yes(world.has_label(subject, arg)))),
        4 => world.judge_4f18b0(name, subject, ctx.speaker, position).map(Some).ok_or(()),
        _ => Ok(None),
    };
    let mut weight = 1.0;
    if let Some(c) = named(&CONDITIONS_A, 1) {
        if c.1 == 0 {
            return 0.0;
        }
        let Ok(answer) = judged(c, ctx.a08, 0) else {
            return 0.0;
        };
        if let Some(w) = answer {
            weight = w;
            if 0.0 >= weight {
                return weight;
            }
        }
    }
    if skips_second(row) {
        weight = 1.0;
    } else {
        if let Some(c) = named(&CONDITIONS_B, 2) {
            if c.1 == 0 {
                return 0.0;
            }
            let Ok(answer) = judged(c, ctx.a0c, 1) else {
                return 0.0;
            };
            weight = answer.unwrap_or(weight);
        }
        if 0.0 >= weight {
            return weight;
        }
    }
    if let Some(c) = named(&CONDITIONS_C, 3) {
        if c.1 == 0 {
            return 0.0;
        }
        let Ok(answer) = judged(c, ctx.a10, 2) else {
            return 0.0;
        };
        weight = answer.unwrap_or(weight);
    }
    if let Some((name, how, arg)) = named(&CONDITIONS_D, 4) {
        match how {
            0 => return 0.0,
            2 => weight = pair(ctx.a10, arg),
            4 => match world.judge_4f18b0(name, ctx.a08, ctx.speaker, 3) {
                Some(w) => weight = w,
                None => return 0.0,
            },
            _ => {}
        }
    }
    if let Some(c) = named(&CONDITIONS_E, 5) {
        if c.1 == 0 {
            return 0.0;
        }
        let subject = if c.1 == 4 { 0 } else { ctx.a08 };
        let Ok(answer) = judged(c, subject, 4) else {
            return 0.0;
        };
        weight = answer.unwrap_or(weight);
    }
    weight
}

/// A row of the vehicle remark whose second condition is number 13, which the exe does not judge (`0x45D1D8`).
fn skips_second(row: &ChatterRow) -> bool {
    row.kind == KIND_VEHICLE && row.conditions[2] == 0x0D
}

/// `0x45CEA0(esi = asset; context, out)`: the rows of the asset whose weight for the remark is above 0, in their order.
pub fn rows_for(asset: &ChatterAsset, ctx: &RemarkContext, flag_d0094a: bool, world: &(impl ConditionWorld + ?Sized)) -> Vec<usize> {
    let weighed = asset.rows.iter().enumerate();
    weighed.filter(|(_, row)| row_weight(row, ctx, flag_d0094a, world) > 0.0).map(|(i, _)| i).collect()
}

/// One line of a row, 12 bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChatterLine {
    /// `+0x00`: the sound cue's name hash.
    pub sound: u32,
    /// `+0x04`: the file's last number rounded up, 100 where the file has none: the seconds the line is held back
    /// once said (`0x4F12BE`).
    pub at_4: i16,
    /// `+0x06`: the line's weight among its row's: the file's first number times 100, rounded up.
    pub weight: i16,
    /// `+0x08`: up to three mission indices, `0xFF` for none ([`Chatter::missions_allow`]).
    pub missions: [u8; 3],
    /// `+0x0B`: the file's flags, with `0x20` when a mission is named.
    pub flags: u8,
}

/// One row, `0x14` bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatterRow {
    /// `+0x00`: the kind's index in [`KINDS`], then the indices of five conditions; `0xFF` for a name in no table.
    pub conditions: [u8; 6],
    /// `+0x08`: the kind's name hash.
    pub kind: u32,
    /// `+0x0C` their number, `+0x10` the lines.
    pub lines: Vec<ChatterLine>,
}

/// A chatter asset's rows (`+0x18` their number, `+0x1C` the array).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatterAsset {
    pub rows: Vec<ChatterRow>,
}

/// Why [`ChatterAsset::read`] gives no asset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetError {
    /// The loader takes no asset of this version.
    Version(u32),
    /// The data ends before the rows it names do.
    Short,
}

impl std::fmt::Display for AssetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AssetError::Version(v) => write!(f, "chatter asset version {v}: the loader takes 1, 2 and 3"),
            AssetError::Short => write!(f, "chatter asset data ends inside its rows"),
        }
    }
}

/// `0x4EF4BD..0x4EF4CD`, in the loader of a chatter asset: whether it loads `version`. `second` is the word
/// `[0x245FB88]`, [`SECOND_VERSION`] in every capture read.
pub fn loads_version(version: u32, second: u32) -> bool {
    version == 1 || version == second || version == 3
}

/// The word `[0x245FB88]` as the captured game holds it.
pub const SECOND_VERSION: u32 = 2;

/// The 32-bit words of an asset's data, read in order.
pub struct Words<'a>(pub &'a [u8]);

impl Words<'_> {
    /// The next word, none past the end.
    pub fn take_word(&mut self) -> Option<u32> {
        let (word, rest) = self.0.split_first_chunk::<4>()?;
        self.0 = rest;
        Some(u32::from_le_bytes(*word))
    }
}

/// `0x45D4F1..0x45D52D`: `x` rounded up, as the low half of the integer: `floor` (`0xA73A62`) of its negation, negated,
/// then `0x9EE780`, which gives `0x80000000` for what no integer holds.
fn round_up(negated: f32) -> i16 {
    let up = -f64::from(negated).floor();
    let whole = if (-2_147_483_648.0..2_147_483_648.0).contains(&up) { up as i32 } else { i32::MIN };
    whole as i16
}

impl ChatterRow {
    /// `0x45D3F0(edi = stream; row, version)`: reads one row: the six names, the number of lines, then per line the cue,
    /// a weight, three mission names, flags and, from version 3, a second number. `mission` is `0x4F01E0` of the manager.
    /// A row with a count below 1 has no line. None when the data ends inside the row.
    pub fn read(words: &mut Words, version: u32, mission: &mut impl FnMut(u32) -> u8) -> Option<ChatterRow> {
        let mut row = ChatterRow::default();
        let tables: [&[Condition]; 5] = [&CONDITIONS_A, &CONDITIONS_B, &CONDITIONS_C, &CONDITIONS_D, &CONDITIONS_E];
        for i in 0..6 {
            let name = words.take_word()?;
            let index = if i == 0 {
                row.kind = name;
                KINDS.iter().position(|&k| k == name)
            } else {
                tables[i - 1].iter().position(|c| c.0 == name && name != 0)
            };
            row.conditions[i] = index.map_or(0xFF, |n| n as u8);
        }
        let count = words.take_word()? as i32;
        for _ in 0..count.max(0) {
            let sound = words.take_word()?;
            let weight = f32::from_bits(words.take_word()?);
            let mut missions = [0xFF; 3];
            let mut named = false;
            for m in &mut missions {
                let name = words.take_word()?;
                if name != 0 {
                    *m = mission(name);
                    named = true;
                }
            }
            let flags = words.take_word()? as u8 | if named { 0x20 } else { 0 };
            // [0xB92870] = 100.0
            let second = if version > 2 { f32::from_bits(words.take_word()?) } else { 100.0 };
            row.lines.push(ChatterLine {
                sound,
                at_4: round_up(-0.0 - second),
                // [0xBEAAE8] = -100.0
                weight: round_up(weight * -100.0),
                missions,
                flags,
            });
        }
        Some(row)
    }
}

impl ChatterAsset {
    /// The rows of a chatter asset's `data` chunk: the version, the number of rows, then each row as
    /// [`ChatterRow::read`] takes it. A version the loader does not take ([`loads_version`]) is an error.
    pub fn read(data: &[u8], mission: &mut impl FnMut(u32) -> u8) -> Result<ChatterAsset, AssetError> {
        let mut words = Words(data);
        let version = words.take_word().ok_or(AssetError::Short)?;
        if !loads_version(version, SECOND_VERSION) {
            return Err(AssetError::Version(version));
        }
        let count = words.take_word().ok_or(AssetError::Short)?;
        let mut asset = ChatterAsset::default();
        for _ in 0..count {
            asset.rows.push(ChatterRow::read(&mut words, version, mission).ok_or(AssetError::Short)?);
        }
        Ok(asset)
    }
}

/// The states `+0xF204` holds, one per mission the manager has named (`cmp al,0x40` of `0x4F01E0`).
pub const MISSIONS: usize = 0x40;

/// The slots of the missions' key index (`push 0x80` of `0x4F01E0`).
pub const MISSION_SLOTS: usize = 0x80;

/// One draw of the generator `[0xDFCBAC]`, as `0x45CEF0` makes it: two steps, the second's upper half over the first's.
pub fn draw(seed: &mut u32) -> u32 {
    let first = seed.wrapping_mul(0x0019_660D).wrapping_add(0x3C6E_F35F);
    *seed = first.wrapping_mul(0x0019_660D).wrapping_add(0x3C6E_F35F);
    (*seed & 0xFFFF_0000) | (first >> 16)
}

/// The most weighted lines a choice holds (`cmp edi,0x80` at `0x45CF84`).
pub const CHOICE_LINES: usize = 0x80;

impl Chatter {
    /// The keys of the missions' index.
    fn mission_slot_keys(&self) -> [u32; MISSION_SLOTS] {
        std::array::from_fn(|i| {
            self.mission_keys.get(4 * i..4 * i + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        })
    }

    /// `0x4F01E0(ecx = mission; manager)` (slot body `0x5A0F90`): the mission's index. A new name takes the next index,
    /// with state 3 (`0x57FD50` puts it in the index); `0xFF` for name 0 and when 64 are named.
    pub fn mission_index(&mut self, mission: u32) -> u8 {
        if mission == 0 {
            return 0xFF;
        }
        let keys = self.mission_slot_keys();
        if let Some(slot) = pool_find(mission, &keys) {
            return self.mission_rows[slot];
        }
        let index = self.at_f244;
        if index as i8 >= MISSIONS as i8 {
            return 0xFF;
        }
        self.at_f244 = index.wrapping_add(1);
        let home = mission as usize & (MISSION_SLOTS - 1);
        let empty = (0..MISSION_SLOTS).map(|i| (home + i) & (MISSION_SLOTS - 1)).find(|&s| keys[s] == 0);
        if let Some(slot) = empty {
            if let Some(key) = self.mission_keys.get_mut(4 * slot..4 * slot + 4) {
                key.copy_from_slice(&mission.to_le_bytes());
            }
            self.mission_rows[slot] = index;
            self.at_ef7c = self.at_ef7c.wrapping_add(1);
        }
        if let Some(state) = self.mission_states.get_mut(usize::from(index)) {
            *state = 3;
        }
        index
    }

    /// The state of mission `i`; an index past the states reads 0 (only [`Chatter::mission_index`] makes indices).
    fn mission_state(&self, i: i8) -> i8 {
        usize::try_from(i).ok().and_then(|i| self.mission_states.get(i).copied()).unwrap_or(0)
    }

    /// `0x4F0260(eax = a line's three mission bytes, esi = manager)` (slot body `0x6014B0`): `[done, running, barred]`.
    /// Allowed while `running` is in state 1 (`[0x246041C]`) when it is the only one named; else when `running` is in
    /// state 1, or `barred` is not in state 2 and `done` is in state 2 or above.
    pub fn missions_allow(&self, missions: [u8; 3]) -> bool {
        let [done, running, barred] = missions.map(|b| b as i8);
        if running >= 0 {
            if done < 0 && barred < 0 {
                return self.mission_state(running) == 1;
            }
            if self.mission_state(running) == 1 {
                return true;
            }
        }
        if barred >= 0 && self.mission_state(barred) == 2 {
            return false;
        }
        done < 0 || self.mission_state(done) >= 2
    }

    /// `0x45CEF0(row)`: one line of the row, by weight. A line takes part when a loaded string table has it
    /// (`has_string`, `0x464230`), its weight is not below 0, its missions allow it and its flag `0x10` is set. A line
    /// held back keeps its weight, and a draw of it gives none. One time in 200, a row with lines of weight 0 gives one
    /// of those. Until the mission states are answered, a line that names a mission takes no part.
    pub fn pick_line(&self, row: &ChatterRow, seed: &mut u32, mut has_string: impl FnMut(u32) -> bool) -> Option<usize> {
        let rare = draw(seed) % 1000 < 5;
        let mut rest = Vec::new();
        // (the running total of the weights, the line or none while it is held back)
        let mut choice: Vec<(i32, Option<usize>)> = Vec::new();
        let mut total = 0i32;
        for (i, line) in row.lines.iter().enumerate() {
            if !has_string(line.sound) || choice.len() >= CHOICE_LINES || line.weight < 0 {
                continue;
            }
            if line.flags & 0x20 != 0 {
                if !self.missions_answered {
                    static LEFT_OUT: Once = Once::new();
                    LEFT_OUT.call_once(|| println!("[unported] 0x004F0490: lines that name a mission are left out"));
                    continue;
                }
                if !self.missions_allow(line.missions) {
                    continue;
                }
            }
            if line.flags & 0x10 == 0 {
                continue;
            }
            if line.weight == 0 {
                rest.push(i);
                continue;
            }
            total = total.wrapping_add(i32::from(line.weight));
            let held = self.line_cooldown(line.sound) > 0.0;
            choice.push((total, (!held).then_some(i)));
        }
        if choice.is_empty() {
            return None;
        }
        if rare && !rest.is_empty() {
            return rest.get(draw(seed) as usize % rest.len()).copied();
        }
        let drawn = (draw(seed) % total as u32) as i32;
        choice.iter().find(|(upto, _)| drawn <= *upto).and_then(|(_, line)| *line)
    }
}

/// The priority of each kind's messages, by its index in [`KINDS`] (`0x1175084`, as `0x45B390` builds it).
pub const PRIORITIES: [u8; 50] = [
    1, 1, 1, 1, 1, 1, 2, 1, 1, 1, 1, 1, 2, 2, 1, 1, 2, 1, 1, 1, 1, 2, 2, 2, 1, 1, 1, 1, 1, 1, 0, 1, 1, 1, 1, 1, 1, 2,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2,
];

/// What saying a line asks of the text side.
pub trait LineText {
    /// `0x464230(line)`: whether a loaded string table (asset type `0x39E5E978`, `stringdb`) has the line's hash. The
    /// tables named at `0xE8AE58` are tried from `[0x11759B8]` down, then the current language's.
    fn has_string(&self, line: u32) -> bool;
}

/// What saying a line asks of the game: the sound and its speaker, for the audio side to play, and the chatter
/// assets.
pub trait LineOut: ChatterEngine + LineText {
    /// `0x515000([0x1175DBC]; speaker, line, 0, 0, at_1175d12)` with priority 5 in `eax` (`VO.PRIORITY_CHATTER`):
    /// starts the line in the speaker's voice, through the voice manager.
    fn play_line(&mut self, speaker: u32, line: u32, at_1175d12: u8);
    /// `0x446340` with the record `{0, speaker, 6, 0, -1.0, line, 1}`: a request on the sound system's own channel
    /// (`0x122CEF8`), which `0x5FD5F0` reads and hands to the sound player (`0x5FD760`, whose `0x607510` adds a play
    /// request), past the voice manager. The last byte asks for the line's reports.
    fn send_line(&mut self, speaker: u32, line: u32);
    /// `[0x1175D12]`.
    fn at_1175d12(&self) -> u8;
    /// `0x874150` on `(voice, 0xFA0B8DBC)`: the chatter asset and its state (`+0x14`; 2 and 4 are ready).
    fn chatter_asset(&self, voice: u32) -> Option<(u16, &ChatterAsset)>;
}

/// The byte `0x4F1490` hands `0x4F1230`, that the line is played here: `0x1A53CE0` on the expression `0x245C03B`, which
/// SecuROM's evaluator `0x1E68C18` works out from its own data to 1.
pub const PLAYED_HERE: bool = true;

/// The calls the walks `0x4F13F0` and `0x4F1440` make.
pub trait Saying {
    /// `0x4F16F0`: [`Chatter::classify`].
    fn classify(&mut self, message: &mut Message) -> bool;
    /// `[0x14C6B08]`: the lines being said.
    fn speaking(&self) -> usize;
    /// `0x4F1490`.
    fn say(&mut self, message: &Message);
    /// `0x58FB70(edi = [0x1175E54]; &message)`, what an urgent message does while something is said: the body
    /// `0x5F9B60` hands it to the mind of the message's sender, whose `0x5734C0` copies its 48 bytes to mind `+0x17F4`
    /// and sets the byte `+0x1824`. Nothing is done for a sender with no mind here.
    fn cue_urgent(&mut self, message: &Message);
}

/// `0x4F13F0(ecx = queue)` (slot body `0x4E5CF0`): every urgent message that has a voice is said when nothing is, else
/// handed to `0x58FB70`.
pub fn urgent_walk(messages: &mut [Message], steps: &mut impl Saying) {
    for message in messages {
        if steps.classify(message) && message.flags & 1 != 0 {
            if steps.speaking() == 0 {
                steps.say(message);
            } else {
                steps.cue_urgent(message);
            }
        }
    }
}

/// `0x4F1440(eax = queue; priority)` (slot body `0x561270`): says each message of `priority` that has a voice, in
/// order, until something is being said.
pub fn priority_walk(messages: &mut [Message], priority: i32, steps: &mut impl Saying) {
    for message in messages {
        if steps.speaking() != 0 {
            break;
        }
        if steps.classify(message) && i32::from(message.priority as i8) == priority {
            steps.say(message);
        }
    }
}

impl Chatter {
    /// `0x4F16F0(message)` (slot body `0x291C000`): gives a message its priority (3 when urgent, else its kind's; a
    /// kind in no table has index 0's) and the sender's chatter asset, `chatter_set` being the row of the sender in the
    /// table `0x17BD498`. A message that has its voice is left as it is. Tells whether there is a voice.
    pub fn classify(message: &mut Message, chatter_set: impl FnOnce(u32) -> Option<u32>) -> bool {
        if message.voice != 0 {
            return true;
        }
        message.priority = if message.flags & 1 != 0 {
            3
        } else {
            let index = KINDS.iter().position(|&k| k == message.kind && k != 0).unwrap_or(0);
            PRIORITIES[index]
        };
        message.voice = chatter_set(message.sender).unwrap_or(0);
        message.voice != 0
    }

    /// `0x4F1620` (slot body `0x67D670`): takes the last free record into the list of lines being said.
    pub fn take_record(&mut self) -> Option<usize> {
        let record = self.silent.pop()?;
        if self.speaking.len() < PLAYING_LINES {
            self.speaking.push(record);
        }
        Some(record)
    }

    /// `0x4F1230(message, here, count, rows)`: tries the rows from a drawn one on until one gives a line. A line played
    /// here is held back for its own seconds (5 when not above 0, `[0xB9B700]`), its kind for the kind's, takes a
    /// record for 15 s (`[0xB977CC]`), sends the message's cue when `+0x24` is not 0, and is played. Else it is held
    /// back 1.5 s (`[0xB9C650]`) and only [`LineOut::send_line`] is given it. Tells whether it was started here. `rows`
    /// are indices of
    /// `asset.rows`; the record's `+0x14` holds `row << 16 | line` where the exe holds the line's address.
    pub fn say_row(
        &mut self,
        message: &Message,
        here: bool,
        asset: &ChatterAsset,
        rows: &[usize],
        seed: &mut u32,
        game: &mut impl LineOut,
    ) -> bool {
        if rows.is_empty() {
            return false;
        }
        let first = draw(seed) as usize % rows.len();
        for i in 0..rows.len() {
            let row_index = rows[(first + i) % rows.len()];
            let Some(row) = asset.rows.get(row_index) else {
                continue;
            };
            let Some(line_index) = self.pick_line(row, seed, |sound| game.has_string(sound)) else {
                continue;
            };
            let line = row.lines[line_index];
            if line.sound == 0 {
                continue;
            }
            if !here {
                self.lines.set(&mut self.line_rows, line.sound, 1.5);
                game.send_line(message.sender, line.sound);
                return false;
            }
            let held = if line.at_4 > 0 { f32::from(line.at_4) } else { 5.0 };
            self.lines.set(&mut self.line_rows, line.sound, held);
            let Some(record) = self.take_record() else {
                return false;
            };
            self.hold_kind(row.kind);
            self.playing[record] = Playing {
                speaker: message.sender,
                seconds: 15.0,
                line: line.sound,
                voice: message.voice,
                a10: line.sound,
                row: (row_index as u32) << 16 | line_index as u32,
                a18: message.a28,
                a1c: message.a08,
                kind: message.kind,
            };
            if message.a24 != 0 {
                self.cue_message(message, game);
            }
            let at = game.at_1175d12();
            game.play_line(message.sender, line.sound, at);
            return true;
        }
        false
    }

    /// The rows `0x4F1490(message)` (slot body `0x2479C50`) hands `0x4F1230`, with [`PLAYED_HERE`]: those of the
    /// message's chatter asset that weigh above 0 for it. None for a voice whose asset is not loaded and ready.
    pub fn rows_to_say(
        message: &Message,
        flag_d0094a: bool,
        world: &(impl ConditionWorld + ?Sized),
        game: &impl LineOut,
    ) -> Option<Vec<usize>> {
        let ctx = RemarkContext::of(message);
        let Some((2 | 4, asset)) = game.chatter_asset(message.voice) else {
            return None;
        };
        Some(rows_for(asset, &ctx, flag_d0094a, world))
    }

    /// `0x4F1490(message)`: [`Chatter::rows_to_say`], said with [`Chatter::say_row`].
    pub fn say_message(
        &mut self,
        message: &Message,
        flag_d0094a: bool,
        seed: &mut u32,
        world: &(impl ConditionWorld + ?Sized),
        game: &mut impl LineOut,
    ) {
        let Some(rows) = Self::rows_to_say(message, flag_d0094a, world, game) else {
            return;
        };
        // The asset is borrowed from the game, which the say also calls.
        let Some(asset) = game.chatter_asset(message.voice).map(|(_, asset)| asset.clone()) else {
            return;
        };
        self.say_row(message, PLAYED_HERE, &asset, &rows, seed, game);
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
