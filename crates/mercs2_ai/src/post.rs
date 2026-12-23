//! The chatter manager's messages: what the exe posts when somebody may say a remark.
//!
//! One object, `0x14BAF08` (`[0x1175D24]`, vtable `0xBB04B8`, constructor `0x4EFE40`), holds all of it; it requests the
//! 22 assets of type `0xFA0B8DBC` (chatter) named at `0xD28548` (`0x4F0D20`). Its members that this module has:
//!
//! - `+0x10`: one [`Queue`] per player (stride `0x5DC8`), filled by [`Chatter::post`] (`0x4F10D0`);
//! - `+0xD758`: the seconds each message kind is still held back ([`Cooldowns`], `0x4F0E90`);
//! - `+0xBF34`: the same for each chatter line (`0x4F0F40`).

/// The seconds the manager waits between readings of the queues (`[0xBAAFA4]`).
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
    /// `+0x1C`: 0 when posted; the queue's reader puts the speaker's voice there.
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
        let row = match slot_of(&self.keys, key) {
            Some(slot) => self.rows.get(slot).copied().unwrap_or(self.miss),
            None => self.miss,
        };
        // A row past the seconds is no row: only the table's own insert makes rows, each with its seconds.
        match usize::try_from(row) {
            Ok(row) => self.seconds.get(row).copied().unwrap_or(0.0),
            Err(_) => 0.0,
        }
    }
}

/// `0x8242B0(ecx = key, esi = keys; slots)`: the slot of `key`, probing from `key % slots` to the end and then from the
/// front, stopping at an empty slot. A key of 0 is never found.
fn slot_of(keys: &[u32], key: u32) -> Option<usize> {
    if key == 0 || keys.is_empty() {
        return None;
    }
    let start = key as usize % keys.len();
    for slot in (start..keys.len()).chain(0..start) {
        match keys[slot] {
            k if k == key => return Some(slot),
            0 => return None,
            _ => {}
        }
    }
    None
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
    /// `+0xEF7C`.
    pub at_ef7c: u32,
    /// `+0xEF80` (byte).
    pub at_ef80: u8,
    /// `+0xF004`: 0x200 bytes the mission poll writes.
    pub missions: Vec<u8>,
    /// `+0xF244` (byte).
    pub at_f244: u8,
    /// `+0xF245`: set while `MrxState.IsLocked` answered true at the last poll.
    pub locked: bool,
    /// `+0xF248`: seconds since the queues may be read again.
    pub quiet: f32,
    /// `+0xF24C`: the seconds `quiet` counts to (`[0xBAAFA4]`).
    pub quiet_for: f32,
    /// `0x16E930C`: the seconds of a kind that the duration table does not have.
    pub duration_miss: f32,
    /// The health records (`0xDCEB44`, a pool of its own beside the manager).
    pub levels: HealthLevels,
    /// `0x198D8D0`: seconds until the class-5 vehicle remark may be posted again.
    pub class5_wait: f32,
    /// `0x198D8D4`: the same for class 3.
    pub class3_wait: f32,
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
            kind_cooldowns_on: true,
            a04: 0,
            playing: [Playing::default(); PLAYING_LINES],
            speaking: Vec::new(),
            silent: Vec::new(),
            at_ef7c: 0,
            at_ef80: 0,
            missions: vec![0; 0x200],
            at_f244: 0,
            locked: true,
            quiet: 0.0,
            quiet_for: QUIET_SECONDS,
            duration_miss: 0.0,
            levels: HealthLevels::default(),
            class5_wait: 0.0,
            class3_wait: 0.0,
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
