//! The chatter manager's messages: what the exe posts when somebody may say a remark.
//!
//! One object, `0x14BAF08` (`[0x1175D24]`, vtable `0xBB04B8`, constructor `0x4EFE40`), holds all of it; it requests the
//! 22 assets of type `0xFA0B8DBC` (chatter) named at `0xD28548` (`0x4F0D20`). Its members that this module has:
//!
//! - `+0x10`: one [`Queue`] per player (stride `0x5DC8`), filled by [`Chatter::post`] (`0x4F10D0`);
//! - `+0xD758`: the seconds each message kind is still held back ([`Cooldowns`], `0x4F0E90`);
//! - `+0xBF34`: the same for each chatter line (`0x4F0F40`).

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
}

impl Default for Chatter {
    /// As the constructor `0x4EFE40` leaves these members: each queue knows its player's index and holds nothing.
    fn default() -> Chatter {
        let mut queues = [Queue::new(), Queue::new()];
        for (player, queue) in (0..).zip(queues.iter_mut()) {
            queue.player = player;
        }
        Chatter { queues, kinds: Cooldowns::default(), lines: Cooldowns::default(), kind_cooldowns_on: true }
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
