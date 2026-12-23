//! The network event queue: 512 entries (static `0x14FF4A0`, vtables `0xBCF9B8` / `0xBCF9E8`), its posts and pump
//! (`0x6C83D0`, `0x6C85C0`, `0x6C86B0`).
//!
//! The queue object is `0x11020` bytes: entries of [`ENTRY_BYTES`] from `+0x18`, the id word at `+0x11018`. Vtable words are
//! not modelled.

use crate::net_state::take_mask_id;

/// Entries in the queue: the loop count of `0x6C8230` / `0x6C8290`, `0x1FF` the last index `0x6C8330` walks to.
pub const ENTRIES: usize = 0x200;
/// The bytes of one entry (`imul ecx,ecx,0x88`).
pub const ENTRY_BYTES: usize = 0x88;
/// The entries' first byte in the object.
pub const ENTRIES_AT: usize = 0x18;

/// The bytes of one half of an entry's record: the outgoing half `+4..+0x44`, what the posts copy in, and the incoming
/// half `+0x44..+0x84` (`0x6FA550` clears `0x40` bytes at each).
pub const PAYLOAD_BYTES: usize = 0x40;

/// The bytes of the incoming half below its live bit: `+0x44..+0x80` of an entry.
pub const INCOMING_HEAD: usize = 0x3C;

/// One entry of the queue (`0x88` bytes; vtable `0xBB0A74` at `+0`, not modelled): a record of [`PAYLOAD_BYTES`] with
/// both halves and the pending bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EventEntry {
    /// `+4..+0x44`: the outgoing half. Its first word (`+4`) is the key `0x6C8330` compares with, its word at `+0x3C` the
    /// kind (low two bits: 0, 1 or 2; 3 never matches), its byte at `+0x40` (bit 0) the in-use flag.
    pub payload: [u8; PAYLOAD_BYTES],
    /// `+0x44..+0x80`: the incoming half, laid out as `payload`.
    pub incoming_head: [u8; INCOMING_HEAD],
    /// `+0x80`, the incoming half's byte at its `+0x3C`: bit 0 says the incoming half is live (`0x6FA807`).
    pub flags_80: u8,
    /// `+0x81..+0x84`: the rest of the incoming half.
    pub incoming_tail: [u8; 3],
    /// `+0x84`, the pending bits: bit 0 cleared by the element constructor `0x6C8200`; bit 1, a send is pending, set by
    /// `0x6C82D0`, `0x6C83D0` and `0x6C85C0`; bit 2, an incoming half is pending, cleared by `0x6FA5E0`.
    pub flags_84: u8,
}

impl Default for EventEntry {
    fn default() -> EventEntry {
        EventEntry {
            payload: [0; PAYLOAD_BYTES],
            incoming_head: [0; INCOMING_HEAD],
            flags_80: 0,
            incoming_tail: [0; 3],
            flags_84: 0,
        }
    }
}

impl EventEntry {
    /// The incoming half, `+0x44..+0x84`.
    pub fn incoming(&self) -> [u8; PAYLOAD_BYTES] {
        let mut half = [0; PAYLOAD_BYTES];
        half[..INCOMING_HEAD].copy_from_slice(&self.incoming_head);
        half[INCOMING_HEAD] = self.flags_80;
        half[INCOMING_HEAD + 1..].copy_from_slice(&self.incoming_tail);
        half
    }

    /// Stores the incoming half, `+0x44..+0x84`.
    pub fn set_incoming(&mut self, half: &[u8; PAYLOAD_BYTES]) {
        self.incoming_head.copy_from_slice(&half[..INCOMING_HEAD]);
        self.flags_80 = half[INCOMING_HEAD];
        self.incoming_tail.copy_from_slice(&half[INCOMING_HEAD + 1..]);
    }

    /// `+4`.
    pub fn key(&self) -> u32 {
        u32::from_le_bytes([self.payload[0], self.payload[1], self.payload[2], self.payload[3]])
    }

    /// `+0x3C`.
    pub fn kind(&self) -> u32 {
        u32::from_le_bytes([self.payload[0x38], self.payload[0x39], self.payload[0x3A], self.payload[0x3B]])
    }

    /// `+0x40`.
    pub fn flags_40(&self) -> u8 {
        self.payload[0x3C]
    }

    /// `0x6C8200` (`ecx` = the entry): `+0x84 &= 0xFE`.
    pub fn construct(&mut self) {
        self.flags_84 &= 0xFE;
    }
}

/// The calls the queue's functions make into code outside this file.
pub trait QueueHost {
    /// The entry's vtable `+4` (`0x6FA550`), called by `0x6C8230` once per entry.
    fn entry_init(&mut self, index: u32);
    /// The entry's vtable `+8` (`0x6FA550`), called by `0x6C8290` once per entry.
    fn entry_shutdown(&mut self, index: u32);
    /// `0x60CFC0` (one stack argument: the address of the id word at `+0x11018`): `id` is the word there.
    fn release_id(&mut self, id: i32);
    /// `0x6CDAC0`: the number of players.
    fn player_count(&mut self) -> i32;
    /// The entry's vtable `+0x18` (`0x6FA580`), called by `0x6C86B0` on the server.
    fn entry_serve(&mut self, index: u32);
    /// The entry's vtable `+0x1C` (`0x6FA5E0`), called by `0x6C86B0` on a client.
    fn entry_receive(&mut self, index: u32);
    /// `0x6D3A10` (`ecx` = `arg`, `esi` = `local`, read and written; returns a pointer, `esi` on every path of its own):
    /// the word the posts read through it. What it leaves in the local: for an `arg` of 0, 0 (`0x6D3A15`, `0x5650F7`); for
    /// another with both top bits clear, `(arg & 0x3FFFFFFF) | (*local & 0x80000000)` (`0x6D3A2B..0x6D3A3B`); with a top
    /// nibble of 4, what `0x6D3A70` (handed the local's address; a SecuROM slot jump, not read) makes of it; else `arg`.
    fn object_word(&mut self, arg: u32, local: &mut u32) -> u32;
}

/// The stack arguments of `0x6C83D0` (`ret 0x3C`), named by their offset from `ebp` after the prologue; the queue pointer at
/// `+8` is the `self` of [`EventQueue::post_kind0`]. Floats are kept as their bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Post0 {
    pub a0c: u32,
    pub a10: u32,
    pub a14: u32,
    pub a18: u8,
    pub a1c: u8,
    pub a20: u8,
    pub a24: u32,
    pub a28: u32,
    pub a2c: u32,
    pub a30: u8,
    pub a34: u8,
    pub a38: u8,
    pub a3c: u32,
    pub a40: u8,
    /// Not an argument: what the stack word below the record (`[esp+0xc]`) holds on entry. It is the local `0x6D3A10` is
    /// handed, which the exe never writes first, so its bit 31 goes into the word of a plain `a24`.
    pub residue: u32,
}

/// The stack arguments of `0x6C85C0` (`ret 0x34`), named by their offset from `ebp` after the prologue; the queue pointer at
/// `+8` is the `self` of [`EventQueue::post_kind1`]. Floats are kept as their bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Post1 {
    pub a0c: u32,
    pub a10: u8,
    pub a14: u8,
    pub a18: u8,
    pub a1c: u8,
    pub a20: u8,
    pub a24: u32,
    pub a28: u32,
    pub a2c: u8,
    pub a30: u32,
    pub a34: u32,
    pub a38: u32,
    /// Not an argument: what the stack word below the record (`[esp+0xc]`) holds on entry. It is the local `0x6D3A10` is
    /// handed, which the exe never writes first, so its bit 31 goes into the word of a plain `a0c`.
    pub residue: u32,
}

/// The event queue, the static `0x14FF4A0` (`0x11020` bytes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventQueue {
    /// `+4`: the byte `0x6C8190` masks with `0xFC`.
    pub flags: u8,
    /// `+0x10`.
    pub flag_10: u8,
    /// `+0x18`: [`ENTRIES`] entries.
    pub entries: Vec<EventEntry>,
    /// `+0x11018`: the id taken from the mask `[0x124AF14]` as `~index`, or 0.
    pub mask_id: i32,
}

impl Default for EventQueue {
    fn default() -> EventQueue {
        EventQueue { flags: 0, flag_10: 0, entries: vec![EventEntry::default(); ENTRIES], mask_id: 0 }
    }
}

impl EventQueue {
    /// `0x6C8190`: `+4 &= 0xFC`, `+0x10` = 0, the element constructor `0x6C8200` over the entries (through the array
    /// constructor `0x401860`), `+0x11018` = 0.
    pub fn construct(&mut self) {
        self.flags &= 0xFC;
        self.flag_10 = 0;
        for entry in self.entries.iter_mut() {
            entry.construct();
        }
        self.mask_id = 0;
    }

    /// `0x6C8230` (`ecx` = the queue): calls each entry's init, then takes an id from `mask` into `+0x11018`.
    pub fn init(&mut self, mask: &mut u32, host: &mut dyn QueueHost) {
        for i in 0..ENTRIES {
            host.entry_init(i as u32);
        }
        self.mask_id = take_mask_id(mask);
    }

    /// `0x6C8290` (`ecx` = the queue): `0x60CFC0` is called with the id word, which is then 0; each entry's shutdown.
    pub fn shutdown(&mut self, host: &mut dyn QueueHost) {
        host.release_id(self.mask_id);
        self.mask_id = 0;
        for i in 0..ENTRIES {
            host.entry_shutdown(i as u32);
        }
    }

    /// `0x6C82D0` (vtable `0xBCF9E8` slot 13, `ecx` = the queue + `0x14`, one unused stack argument): with `server`
    /// (`[0xDFBD78]` non-zero) every entry in use (`+0x40` bit 0) gets bit 1 of `+0x84` set.
    pub fn mark_resend(&mut self, server: bool) {
        if !server {
            return;
        }
        for entry in self.entries.iter_mut() {
            if entry.flags_40() & 1 != 0 {
                entry.flags_84 |= 2;
            }
        }
    }

    /// `0x6C8330` (`edi` = the queue, `esi` = the key, one stack byte `kind`, `[0x1176198]` the cursor): the first entry in use
    /// whose kind (`+0x3C & 3`) is `kind` (0, 1 or 2) and whose key is `key`; otherwise the first entry from the cursor on
    /// (`0x1FF` wraps to 0) that is not in use, stored as the new cursor; 0 when the walk returns to the cursor (the cursor is
    /// then left).
    pub fn claim(&self, key: u32, kind: u8, cursor: &mut u16) -> u16 {
        for (i, e) in self.entries.iter().enumerate() {
            if e.flags_40() & 1 != 0 && (e.kind() & 3) == u32::from(kind) && kind <= 2 && e.key() == key {
                return i as u16;
            }
        }
        let start = *cursor;
        let in_use = |at: u16| self.entries.get(at as usize).is_some_and(|e| e.flags_40() & 1 != 0);
        let mut at = start;
        while in_use(at) {
            at = if at == 0x1FF { 0 } else { at.wrapping_add(1) };
            if at == start {
                return 0;
            }
        }
        *cursor = at;
        at
    }

    /// What both posts end with (`0x6C8494..0x6C84C6`, `0x6C8672..0x6C86A3`): the entry `0x6C8330` claims (`kind` 0 or 1) gets
    /// `+0x84 |= 2`, the word `idx` is written at `local + 0x34`, and the record `local` is copied over the entry's
    /// `+4..+0x44`. A claim that finds nothing answers 0, so entry 0 takes the record.
    fn post_tail(&mut self, key: u32, kind: u8, local: &mut [u8; PAYLOAD_BYTES], cursor: &mut u16) -> u16 {
        let idx = self.claim(key, kind, cursor);
        if let Some(entry) = self.entries.get_mut(idx as usize) {
            entry.flags_84 |= 2;
            local[0x34..0x36].copy_from_slice(&idx.to_le_bytes());
            entry.payload = *local;
        }
        idx
    }

    /// `0x6C83D0` (`ecx` = `key`, `al` = `has`, `edi` = the queue, the arguments of [`Post0`]): builds the record in `local`
    /// (the stack's `0x40` bytes at `esp + 0x10`, whose other bytes are what the stack held), then claims an entry of kind 0 and
    /// copies the record in. `local + 0x38` loses its low two bits (the `and` at `0x6C83D9`) and `local + 0x3C` takes bit 0 of
    /// `has` whatever `has` is; with `has` non-zero the fields of `a` are stored, `0x6D3A10(a.a24)`'s word at `+0x30` and the flag byte at `+0x24` made
    /// from `a38`, the bits above bit 1 of its old value, and `a34`. Returns the entry's index.
    pub fn post_kind0(
        &mut self,
        key: u32,
        has: u8,
        a: &Post0,
        local: &mut [u8; PAYLOAD_BYTES],
        cursor: &mut u16,
        host: &mut dyn QueueHost,
    ) -> u16 {
        local[0x38] &= !3;
        local[0x3C] = (local[0x3C] & !1) | (has & 1);
        local[0..4].copy_from_slice(&key.to_le_bytes());
        if has != 0 {
            let mut word = a.residue;
            let object = host.object_word(a.a24, &mut word);
            local[0x04..0x08].copy_from_slice(&a.a0c.to_le_bytes());
            local[0x08..0x0C].copy_from_slice(&a.a10.to_le_bytes());
            local[0x0C..0x10].copy_from_slice(&a.a14.to_le_bytes());
            local[0x10] = a.a18;
            local[0x11] = a.a1c;
            local[0x12] = a.a20;
            local[0x14..0x18].copy_from_slice(&a.a28.to_le_bytes());
            local[0x18..0x1C].copy_from_slice(&a.a2c.to_le_bytes());
            local[0x1C] = a.a30;
            local[0x20..0x24].copy_from_slice(&a.a3c.to_le_bytes());
            local[0x24] = ((a.a38 & 1) << 1) | (local[0x24] & 0xFC) | (a.a34 & 1);
            local[0x25] = a.a40;
            local[0x30..0x34].copy_from_slice(&object.to_le_bytes());
        }
        self.post_tail(key, 0, local, cursor)
    }

    /// `0x6C85C0` (`ecx` = `key`, `al` = `has`, `ebx` = the queue, the arguments of [`Post1`]): as [`EventQueue::post_kind0`] for
    /// kind 1. `local + 0x38` becomes `(old & !2) | 1`; with `has` non-zero the fields of `a` are stored, the word of
    /// `0x6D3A10(a.a0c)` at `+0x30`, and bit 0 of `local + 0x18` is `a2c`'s.
    pub fn post_kind1(
        &mut self,
        key: u32,
        has: u8,
        a: &Post1,
        local: &mut [u8; PAYLOAD_BYTES],
        cursor: &mut u16,
        host: &mut dyn QueueHost,
    ) -> u16 {
        local[0x3C] = (local[0x3C] & !1) | (has & 1);
        let kind = (u32::from_le_bytes([local[0x38], local[0x39], local[0x3A], local[0x3B]]) & !2) | 1;
        local[0x38..0x3C].copy_from_slice(&kind.to_le_bytes());
        local[0..4].copy_from_slice(&key.to_le_bytes());
        if has != 0 {
            let mut word = a.residue;
            let object = host.object_word(a.a0c, &mut word);
            local[0x30..0x34].copy_from_slice(&object.to_le_bytes());
            local[0x08] = a.a10;
            local[0x09] = a.a14;
            local[0x0A] = a.a18;
            local[0x0B] = a.a1c;
            local[0x0C] = a.a20;
            local[0x10..0x14].copy_from_slice(&a.a24.to_le_bytes());
            local[0x14..0x18].copy_from_slice(&a.a28.to_le_bytes());
            local[0x18] = (local[0x18] & !1) | (a.a2c & 1);
            local[0x1C..0x20].copy_from_slice(&a.a30.to_le_bytes());
            local[0x20..0x24].copy_from_slice(&a.a34.to_le_bytes());
            local[0x24..0x28].copy_from_slice(&a.a38.to_le_bytes());
        }
        self.post_tail(key, 1, local, cursor)
    }

    /// `0x6C86B0`: with `net` (`[0xDFBD74]`) clear nothing happens. On the server (`[0xDFBD78]`), when `0x6CDAC0` counts more
    /// than one player, every entry's `+0x18` method is called; otherwise on a client (`[0xDFBD77]`) every entry with `+0x80`
    /// or `+0x40` bit 0 set has its `+0x1C` method called.
    pub fn pump(&self, net: bool, server: bool, client: bool, host: &mut dyn QueueHost) {
        if !net {
            return;
        }
        if server {
            if host.player_count() <= 1 {
                return;
            }
            for i in 0..ENTRIES {
                host.entry_serve(i as u32);
            }
        } else if client {
            for (i, e) in self.entries.iter().enumerate() {
                if e.flags_80 & 1 != 0 || e.flags_40() & 1 != 0 {
                    host.entry_receive(i as u32);
                }
            }
        }
    }
}
