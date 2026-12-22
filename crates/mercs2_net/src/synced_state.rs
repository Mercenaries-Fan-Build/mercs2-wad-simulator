//! The game's co-op synced-state manager (`0x700180`, vtable `0xBD1DB8`) and its record classes: each record keeps a
//! current copy of one piece of gameplay state and the copy last sent or applied, and a pair of virtual methods per
//! class sends the current copy to the peer (vtable slot `+0x18`) and applies a received one (slot `+0x1C`).
//!
//! A record is the exe's own bytes: [`Record`] holds `N` bytes and every method names the offsets it reads and writes.
//! The classes, by record size (`FUN_00401860(array, size, count, ctor)` in the constructor `0x700180`):
//!
//! | class vtable | record | count | send (`+0x18`) | apply (`+0x1C`) |
//! |---|---|---|---|---|
//! | `0xBB0794` | `0x1D8` | `0x80` | `0x6FEE70` | `0x6FEFE0` |
//! | `0xBB07B4` | `0x28` | `0x28` | `0x6FF290` | `0x6FF300` |
//! | `0xBB07D4` | `0x08` | `0xC` | `0x6FF6C0` | `0x6FF720` |
//! | `0xBB07F4` | `0x18` | `0x40` | `0x6FFBA0` | `0x6FFC00` |
//! | `0xBB0814` | singleton `0x14F7A98` | 1 | `0x6FFDD0` | `0x6FFE60` |
//! | `0xBB0834` | singleton `0x14F7AD4` | 1 | `0x6FF770` | `0x6FF7D0` |
//! | `0xBB0854` | singleton `0x14F7AE4` | 1 | `0x6FF850` | `0x6FF8E0` |
//! | `0xBB0874` | `0x78` | `0x40` | `0x6FF9E0` | `0x6FFA40` |
//!
//! Every sender builds a [`SyncMessage`] (a type word and `0x38` payload bytes) on the stack and hands it to `0x6BA020`
//! once `0x6CDAC0` counts more than one player; the record's dirty byte (`+4`) is cleared when the send is accepted.
//! The services the exe reaches through unported code are the methods of [`SyncHost`]; [`SessionHost`] answers the player
//! count from the port's [`Session`] and logs each unported one.

use crate::session::Session;

/// The size of a [`SyncMessage`]: a type word and `0x38` payload bytes (`memset(local + 4, 0, 0x38)` in every sender).
pub const MESSAGE_SIZE: usize = 0x3C;

/// The message `0x6BA020` is handed, on the sender's stack: `+0` the type word, `+4..+0x3C` the payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncMessage {
    pub bytes: [u8; MESSAGE_SIZE],
}

impl SyncMessage {
    /// The message a sender starts from: zero payload, `kind` at `+0`.
    pub fn new(kind: u32) -> SyncMessage {
        let mut bytes = [0u8; MESSAGE_SIZE];
        bytes[0..4].copy_from_slice(&kind.to_le_bytes());
        SyncMessage { bytes }
    }

    /// The type word at `+0`.
    pub fn kind(&self) -> u32 {
        u32::from_le_bytes([self.bytes[0], self.bytes[1], self.bytes[2], self.bytes[3]])
    }

    /// Set the type word at `+0`.
    fn set_kind(&mut self, kind: u32) {
        self.bytes[0..4].copy_from_slice(&kind.to_le_bytes());
    }

    /// Overwrite the payload from byte `at` (`0..0x38`), that is message offset `4 + at`.
    fn payload_mut(&mut self, at: usize, from: &[u8]) {
        self.bytes[4 + at..4 + at + from.len()].copy_from_slice(from);
    }
}

/// What the senders and appliers reach outside their record, each at the exe's address.
pub trait SyncHost {
    /// `[0x00DFBD78]` (the server flag the net-role setter `0x6CECF0` publishes): the apply methods return at once when set.
    fn is_server(&self) -> bool;
    /// `0x6CDAC0`: the number of player slots in use (0..=2).
    fn player_count(&mut self) -> i32;
    /// `0x6BA020(message)` with `EDI` = 1: the net object accepts the message (`AL` != 0).
    fn send(&mut self, message: &SyncMessage) -> bool;
    /// `0x00700650(0)`, called by `0x6FFE40`: `AL` != 0 when the singleton `0x14F7A98`'s state is accepted.
    fn accept_700650(&mut self) -> bool;
    /// `0x0059DD70(&frame)`, `eax` = the address of a local holding `[[0x1175F30]+0x18]` (the script event stack): opens an event.
    fn event_begin(&mut self);
    /// `0x007002D0(hash)` (a jump through the SecuROM slot `0x244FB3C`, `ret 4`): `AL` != 0 when the event `hash` can be posted.
    fn event_known(&mut self, hash: u32) -> bool;
    /// `0x004B2A50`, `esi` = the event's argument frame: pushes a nil argument.
    fn push_nil(&mut self);
    /// `0x004B1270`, `esi` = the argument frame, `edi` = `key`: pushes the entity handle `key`.
    fn push_key(&mut self, key: u32);
    /// `0x005A0CC0(frame, count, 0, 0)` with `eax` = `hash` and `ecx` = `table`: marshals and posts the event.
    fn post_event(&mut self, hash: u32, table: u32, count: u32);
    /// `0x00432740(key)` (`edi` = `key`, a jump to `0x4B1131`): the PhysicsActor owner of `key`, non-zero when it has one.
    fn physics_owner_exists(&mut self, key: u32) -> bool;
}

/// A [`SyncHost`] over the port's [`Session`]: the server flag is the host role and the player count the occupied slots;
/// the net object `0x6BA020` and `0x700650` are not ported and answer 0, so no send is ever accepted.
pub struct SessionHost<'a> {
    pub session: &'a Session,
}

impl SyncHost for SessionHost<'_> {
    fn is_server(&self) -> bool {
        self.session.is_host()
    }

    fn player_count(&mut self) -> i32 {
        self.session.player_count() as i32
    }

    fn send(&mut self, _message: &SyncMessage) -> bool {
        println!("[unported] 0x006BA020 net object send of a synced-state message: not accepted");
        false
    }

    fn accept_700650(&mut self) -> bool {
        println!("[unported] 0x00700650 synced-state accept for 0x6FFE40: not accepted");
        false
    }

    fn event_begin(&mut self) {
        println!("[unported] 0x0059DD70 script event open");
    }

    fn event_known(&mut self, hash: u32) -> bool {
        println!("[unported] 0x007002D0 event 0x{hash:08X} known to the poster (SecuROM slot 0x244FB3C): not posted");
        false
    }

    fn push_nil(&mut self) {
        println!("[unported] 0x004B2A50 event argument nil");
    }

    fn push_key(&mut self, key: u32) {
        println!("[unported] 0x004B1270 event argument key 0x{key:08X}");
    }

    fn post_event(&mut self, hash: u32, _table: u32, _count: u32) {
        println!("[unported] 0x005A0CC0 post of event 0x{hash:08X}");
    }

    fn physics_owner_exists(&mut self, key: u32) -> bool {
        println!("[unported] 0x00432740 PhysicsActor owner of 0x{key:08X}: none");
        false
    }

}

/// `0x6FE900` (`eax` = `key`): true when `key` is not 0 and `0x432740(key)` finds its PhysicsActor owner.
pub fn has_physics_owner(host: &mut impl SyncHost, key: u32) -> bool {
    key != 0 && host.physics_owner_exists(key)
}

/// The send path every sender ends with: `0x6CDAC0() > 1` and `0x6BA020(message)` accepted (the exe sets `EDI` = 1 first).
pub fn send_to_peer(host: &mut impl SyncHost, message: &SyncMessage) -> bool {
    host.player_count() > 1 && host.send(message)
}

/// One record of the manager: `N` bytes laid out as the exe lays them out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record<const N: usize> {
    pub bytes: [u8; N],
}

impl<const N: usize> Record<N> {
    /// A record of zero bytes.
    pub fn zeroed() -> Self {
        Record { bytes: [0; N] }
    }

    fn u8_at(&self, at: usize) -> u8 {
        self.bytes[at]
    }

    fn u32_at(&self, at: usize) -> u32 {
        u32::from_le_bytes([self.bytes[at], self.bytes[at + 1], self.bytes[at + 2], self.bytes[at + 3]])
    }

    fn set_u8(&mut self, at: usize, v: u8) {
        self.bytes[at] = v;
    }

    fn set_u32(&mut self, at: usize, v: u32) {
        self.bytes[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// The dirty byte at `+4` every sender tests and clears.
    fn dirty(&self) -> bool {
        self.u8_at(4) != 0
    }

    /// The shared tail of a plain sender: build `message`, send it and clear `+4` when the send is accepted.
    fn send_and_clear(&mut self, host: &mut impl SyncHost, message: &SyncMessage) {
        if send_to_peer(host, message) {
            self.set_u8(4, 0);
        }
    }
}

/// The record of class `0xBB0794`: `+4` dirty, `+8..+0xF0` the current copy, `+0xF0..+0x1D8` the copy last sent (a
/// header `+0xF0..+0xF4`, four entries of `0x38` bytes from `+0xF4`, `+0x1D4` a word), `+0x1D6` enabled.
pub type Record1D8 = Record<0x1D8>;
/// The record of class `0xBB07B4`.
pub type Record28 = Record<0x28>;
/// The record of class `0xBB07D4`.
pub type Record08 = Record<0x08>;
/// The record of class `0xBB07F4`.
pub type Record18 = Record<0x18>;
/// The singleton of class `0xBB0814` at `0x14F7A98`.
pub type Record3C = Record<0x3C>;
/// The singleton of class `0xBB0834` at `0x14F7AD4`.
pub type Record10 = Record<0x10>;
/// The singleton of class `0xBB0854` at `0x14F7AE4`.
pub type Record60 = Record<0x60>;
/// The record of class `0xBB0874`.
pub type Record78 = Record<0x78>;

impl Record1D8 {
    /// `0x6FEDB0` (vtable `0xBB0794` slots `+4` and `+8`, `ecx` = the record): zero `+8..+0xF0` and `+0xF0..+0x1D8`, then
    /// `+0x1D6` and `+0xEE`, then the four `0x38`-byte entries' words, bytes and flags again, as the exe's loop does.
    pub fn reset(&mut self) {
        self.bytes[0x08..0x08 + 0xE8].fill(0);
        self.bytes[0xF0..0xF0 + 0xE8].fill(0);
        self.set_u8(0x1D6, 0);
        self.set_u8(0xEE, 0);
        let mut p = 0x108usize;
        for _ in 0..4 {
            self.set_u8(p + 0x1A, 0);
            for i in 0..3 {
                self.set_u32(p - 0xC + i * 4, 0);
                self.set_u8(p + i, 0);
            }
            self.set_u8(p + 3, 0);
            for i in 0..0xC {
                self.set_u8(p + 0xE + i, 0);
            }
            self.set_u8(p - 0xCE, 0);
            for i in 0..3 {
                self.set_u32(p - 0xF4 + i * 4, 0);
                self.set_u8(p - 0xE8 + i, 0);
            }
            self.set_u8(p - 0xE5, 0);
            for i in 0..0xC {
                self.set_u8(p - 0xDA + i, 0);
            }
            p += 0x38;
        }
    }

    /// `0x6FEE70` (vtable `0xBB0794` slot `+0x18`, `ecx` = the record): with `+0x1D6` and `+4` set, sends from one message
    /// buffer, zeroed once, whose type word and leading payload bytes each send rewrites, in this order and
    /// stops after the first send that is not yet done: type `0x10` with the word at `+0xF0` (until `+0xF2` bit 2 is set),
    /// type `0x11` with the `0x38` bytes of the first entry (`+0xF4 + 0x38 * i`, `i` below the count at `+0xF1`) whose flag
    /// byte `+0x129 + 0x38 * i` lacks bit 3 (sets that bit and returns), then type `0x12` with the half word at `+0x1D4`
    /// (sets `+0x1D5` bit 0 and clears `+4`).
    ///
    /// The exe indexes the entries without a bound; a count above 4 reads the next record's bytes, which one record does
    /// not hold, so the walk stops at the record's last entry.
    pub fn send(&mut self, host: &mut impl SyncHost) {
        if self.u8_at(0x1D6) == 0 || self.u8_at(4) == 0 {
            return;
        }
        let mut m = SyncMessage::new(0);
        if self.u8_at(0xF2) & 4 == 0 {
            m.set_kind(0x10);
            let word = self.bytes[0xF0..0xF4].to_vec();
            m.payload_mut(0, &word);
            if send_to_peer(host, &m) {
                self.bytes[0xF2] |= 4;
            }
            if self.u8_at(0xF2) & 4 == 0 {
                return;
            }
        }
        let count = self.u8_at(0xF1);
        let mut i = 0u8;
        while i < count {
            let base = 0xF4 + usize::from(i) * 0x38;
            if base + 0x38 > 0x1D4 {
                break;
            }
            if self.u8_at(base + 0x35) & 8 == 0 {
                m.set_kind(0x11);
                let entry = self.bytes[base..base + 0x38].to_vec();
                m.payload_mut(0, &entry);
                if send_to_peer(host, &m) {
                    self.bytes[base + 0x35] |= 8;
                }
                return;
            }
            i += 1;
        }
        if self.u8_at(0x1D5) & 1 == 0 {
            m.set_kind(0x12);
            let half = self.bytes[0x1D4..0x1D6].to_vec();
            m.payload_mut(0, &half);
            if send_to_peer(host, &m) {
                self.bytes[0x1D5] |= 1;
                self.set_u8(4, 0);
            }
        }
    }
}

impl Record28 {
    /// `0x6FF290` (vtable `0xBB07B4` slot `+0x18`): with `+4` set, sends type `0x13` carrying `+0x18..+0x28`.
    pub fn send(&mut self, host: &mut impl SyncHost) {
        if !self.dirty() {
            return;
        }
        let mut m = SyncMessage::new(0x13);
        let body = self.bytes[0x18..0x28].to_vec();
        m.payload_mut(0, &body);
        self.send_and_clear(host, &m);
    }
}

impl Record08 {
    /// `0x6FF6C0` (vtable `0xBB07D4` slot `+0x18`): with `+4` set, sends type `0x16` carrying the byte at `+6`.
    pub fn send(&mut self, host: &mut impl SyncHost) {
        if !self.dirty() {
            return;
        }
        let mut m = SyncMessage::new(0x16);
        let byte = [self.u8_at(6)];
        m.payload_mut(0, &byte);
        self.send_and_clear(host, &m);
    }

    /// `0x6FF720` (vtable `0xBB07D4` slot `+0x1C`): unless the server flag is set, a differing high nibble of `+5` and `+6`
    /// copies `+5` over `+6`; then, when the local player object (`[[0x1175F7C]+0x48]`, `owner`) holds in `+0xD8C8` the low
    /// nibble of `+6`, it takes in `+0xD90C` the sign-extended byte `(+6 >> 4) - 1`. `owner` is `(+0xD8C8, +0xD90C)`.
    pub fn apply(&mut self, host: &impl SyncHost, owner: Option<(u32, &mut i32)>) {
        if host.is_server() {
            return;
        }
        if (self.u8_at(6) ^ self.u8_at(5)) & 0xF0 != 0 {
            let b = self.u8_at(5);
            self.set_u8(6, b);
        }
        if let Some((slot_id, slot_value)) = owner {
            let b = self.u8_at(6);
            if u32::from(b & 0xF) == slot_id {
                *slot_value = i32::from((b >> 4).wrapping_sub(1) as i8);
            }
        }
    }
}

impl Record10 {
    /// `0x6FF7D0` (vtable `0xBB0834` slot `+0x1C`): unless the server flag is set, when the word at `+8` differs from the
    /// one at `+0xC`: opens an event (`0x59DD70`), and when `0x7002D0(0xAE9A259B)` accepts it pushes nil for a `+8` of 0 or
    /// the key `+8`, posts `0xAE9A259B` with table `0xBD1CE8` and one argument, then copies `+8` over `+0xC`.
    pub fn apply(&mut self, host: &mut impl SyncHost) {
        if host.is_server() || self.u32_at(0xC) == self.u32_at(8) {
            return;
        }
        host.event_begin();
        if !host.event_known(0xAE9A259B) {
            return;
        }
        let key = self.u32_at(8);
        if key == 0 {
            host.push_nil();
        } else {
            host.push_key(key);
        }
        host.post_event(0xAE9A259B, 0x00BD_1CE8, 1);
        self.set_u32(0xC, key);
    }

    /// `0x6FF770` (vtable `0xBB0834` slot `+0x18`): with `+4` set, sends type `0x27` carrying the word at `+0xC`.
    pub fn send(&mut self, host: &mut impl SyncHost) {
        if !self.dirty() {
            return;
        }
        let mut m = SyncMessage::new(0x27);
        let word = self.bytes[0xC..0x10].to_vec();
        m.payload_mut(0, &word);
        self.send_and_clear(host, &m);
    }
}

impl Record60 {
    /// `0x6FF850` (vtable `0xBB0854` slot `+0x18`): with `+4` set, sends type `0x28` carrying `+0x34..+0x60`.
    pub fn send(&mut self, host: &mut impl SyncHost) {
        if !self.dirty() {
            return;
        }
        let mut m = SyncMessage::new(0x28);
        let body = self.bytes[0x34..0x60].to_vec();
        m.payload_mut(0, &body);
        self.send_and_clear(host, &m);
    }
}

impl Record78 {
    /// `0x6FF9E0` (vtable `0xBB0874` slot `+0x18`): with `+4` set, sends type `2` carrying `+0x40..+0x78`.
    pub fn send(&mut self, host: &mut impl SyncHost) {
        if !self.dirty() {
            return;
        }
        let mut m = SyncMessage::new(2);
        let body = self.bytes[0x40..0x78].to_vec();
        m.payload_mut(0, &body);
        self.send_and_clear(host, &m);
    }
}

impl Record18 {
    /// `0x6FFBA0` (vtable `0xBB07F4` slot `+0x18`): with `+4` set, sends type `0xE` carrying `+0x10..+0x18`.
    pub fn send(&mut self, host: &mut impl SyncHost) {
        if !self.dirty() {
            return;
        }
        let mut m = SyncMessage::new(0xE);
        let body = self.bytes[0x10..0x18].to_vec();
        m.payload_mut(0, &body);
        self.send_and_clear(host, &m);
    }
}

impl Record3C {
    /// `0x6FFDD0` (vtable `0xBB0814` slot `+0x18`): with `+4` set, sends type `0x1A` carrying `+0x20..+0x38`.
    pub fn send(&mut self, host: &mut impl SyncHost) {
        if !self.dirty() {
            return;
        }
        let mut m = SyncMessage::new(0x1A);
        let body = self.bytes[0x20..0x38].to_vec();
        m.payload_mut(0, &body);
        self.send_and_clear(host, &m);
    }

    /// `0x6FFE40` (the shared tail of `0x6FFE60`, `esi` = the record): with `+0x38` set, `0x700650(0)` accepting clears it.
    pub fn clear_accepted(&mut self, host: &mut impl SyncHost) {
        if self.u8_at(0x38) != 0 && host.accept_700650() {
            self.set_u8(0x38, 0);
        }
    }
}
