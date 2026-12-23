//! The co-op player roster: a singleton (vtable `0xBD010C`), the net entity table and the support-character messages
//! (Fiona, Copter, Mechanic, Pilot), exe `0x6CD070..0x6CEA60`.
//!
//! Every object here is the exe's own bytes: a [`Block`] holds `N` bytes and each method names the offsets it reads and
//! writes. What the exe reaches outside the object (the Lua stack, the allocator, the id bit sets, the delete queue)
//! goes through [`RosterHost`], one method per callee at the callee's address.
//!
//! Two functions of the list are not here: `0x6CD88A` and `0x6CD8C0` test a handle against the Players container
//! `0xDF9B90` (`mercs2_player::roster`), not against this singleton.
//!
//! The state-block group `0x6CE150..0x6CE3A0` (the bit set at `0x17C3C3C`, the 0x128-byte blocks) is placed by vtable
//! adjacency only (INFERRED).
//!
//! The support-character messages are [`SupportMessage`]s: [`send_support_message`] (`0x6CE410`) builds one of type 2 and
//! [`receive_support_message`] (`0x6CE690`) handles types 2 and 3 through [`SupportHost`].

use crate::game_session::x87_copy_f32;

/// `0x14CA1B0`: the roster singleton's address; the array of two 0x4C-byte player records sits at `+0x34`.
pub const ROSTER_ADDRESS: u32 = 0x014C_A1B0;
/// The size of the roster singleton: the vtable words, the id words and the two 0x4C-byte records at `+0x34`.
pub const ROSTER_SIZE: usize = 0xCC;
/// `0x6CD060`: the element constructor the roster's record array is built with.
pub const ROSTER_RECORD_CTOR: u32 = 0x006C_D060;
/// The size of a net entity table: `0x400` records of `0x4C` bytes, two words, then `0x800` words (`0x17008` bytes).
pub const ENTITY_TABLE_SIZE: usize = 0x17008;

/// `N` bytes laid out as the exe lays them out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block<const N: usize> {
    pub bytes: [u8; N],
}

impl<const N: usize> Block<N> {
    /// A block of zero bytes.
    pub fn zeroed() -> Self {
        Block { bytes: [0; N] }
    }

    /// The byte at `at`.
    pub fn u8_at(&self, at: usize) -> u8 {
        self.bytes[at]
    }

    /// The little-endian word at `at`.
    pub fn u32_at(&self, at: usize) -> u32 {
        u32::from_le_bytes([self.bytes[at], self.bytes[at + 1], self.bytes[at + 2], self.bytes[at + 3]])
    }

    /// Store the byte `v` at `at`.
    pub fn set_u8(&mut self, at: usize, v: u8) {
        self.bytes[at] = v;
    }

    /// Store the little-endian word `v` at `at`.
    pub fn set_u32(&mut self, at: usize, v: u32) {
        self.bytes[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// Clear `len` bytes from `at` (the exe's `memset(p, 0, len)` and its `rep stosd` fills).
    pub fn zero(&mut self, at: usize, len: usize) {
        self.bytes[at..at + len].fill(0);
    }
}

/// The roster singleton at [`ROSTER_ADDRESS`]: `+0` vtable, `+4` flag byte (bits 0..1 cleared by the constructor),
/// `+0x10` byte, `+0x14` the second vtable, `+0x18..+0x30` six words, `+0x34` two player records of `0x4C` bytes.
pub type Roster = Block<ROSTER_SIZE>;
/// The 0x128-byte state blocks `0x6CE270..0x6CE3A0` work on: `+0x18` and `+0x1C` words, `+0x20..+0x120` a 0x100-byte table,
/// `+0x120` and `+0x124` words.
pub type StateBlock = Block<0x128>;
/// The net entity table: [`ENTITY_TABLE_SIZE`] bytes.
pub type EntityTable = Block<ENTITY_TABLE_SIZE>;

/// What the roster code reaches outside its objects, each at the exe's address.
pub trait RosterHost {
    /// `0x401860(array, size, count, ctor)` (stdcall, a jump through `[0x244F59C]`): constructs `count` elements.
    fn array_construct(&mut self, array: u32, size: u32, count: u32, ctor: u32);
    /// `0x60CF90`: claims the lowest free bit of the set at `0x124AF14` and answers its complement, 0 when all are taken.
    fn claim_id_60cf90(&mut self) -> u32;
    /// `0x5ED360`: answers a value the roster keeps at `+0x1C`.
    fn acquire_5ed360(&mut self) -> u32;
    /// `0x60CFC0(slot)` (a jump through `[0x245DFA0]`): releases the id held in the word `slot` points at; `held` is that word.
    fn release_60cfc0(&mut self, held: u32);
    /// `0x6CE190(slot)` (a jump through `[0x245A2D8]` to `0x248E030`, ported as [`release_bit16`]): releases what the word
    /// `slot` points at; `held` is that word.
    fn release_6ce190(&mut self, held: u32);
    /// `0x84AC20(0x17008, 1)` with `ecx` = `[0x117640C]`: true when the allocator answered a block.
    fn alloc_84ac20(&mut self, size: u32, flag: u32) -> bool;
    /// `0x84ACD0` with `esi` = the block: frees it.
    fn free_84acd0(&mut self);
    /// `0x4F30D0` with `esi` = the record `{key, 0, 0, 0, 0}`: the deferred delete queue.
    fn queue_delete_4f30d0(&mut self, key: u32);
    /// `[0xDFBD78]`: the net server flag.
    fn is_server(&self) -> bool;
    /// The virtual method at `vtable_offset` of the vtable of the object at `this+0x18`, called with `ecx` = `this+0x18`.
    fn call_member_slot(&mut self, vtable_offset: u32);
    /// The virtual method at `+0x20` of the vtable of the object at `this+0x18`, called with `ecx` = `this+0x18` and a pointer to
    /// the message.
    fn call_member_message(&mut self, message: &ListenerMessage);
    /// `0x59DD70(&frame)`: opens a script event on `[[0x1175F30]+0x18]`.
    fn event_begin(&mut self);
    /// `0x85D5D0` with `eax` = 1: true when the Lua stack has room for one more value.
    fn lua_room(&mut self) -> bool;
    /// The inline push of a nil: `[[top]+4] = 0`, top += 8.
    fn lua_push_nil(&mut self);
    /// `0x5A0CC0(&frame, 0, 0, 0)` with `eax` = `hash` and `ecx` = `table`: marshals and posts the event.
    fn post_5a0cc0(&mut self, hash: u32, table: u32);
    /// `0x6CDAF0(index)` (cdecl): the player record of slot `index`, `None` when there is none.
    fn player_6cdaf0(&mut self, index: u32) -> Option<PlayerFlags>;
    /// The loop that pushes a nil for every free value slot up to the Lua stack's limit and sets the top to the limit.
    fn lua_fill_to_limit(&mut self);
    /// The inline push of a number: the float at the top, type word 3, top += 8.
    fn lua_push_number(&mut self, value: f32);
    /// `0x85D9F0(address)` (cdecl): pushes the NUL-terminated string at `address`.
    fn lua_push_string(&mut self, address: u32);
    /// The inline push of a boolean: the word at the top, type word 1, top += 8.
    fn lua_push_bool(&mut self, value: bool);
    /// `0x5A06B0(&frame, pair, 0, 0)` with `eax` = 3: calls the callback pair `(word0, word1)` with the pushed values.
    fn call_5a06b0(&mut self, pair: (u32, u32));
    /// `0x60CE20(buffer, 0x100, handle)` (stdcall): fills the 0x12000-byte buffer (`entries`, [`EVENT_ENTRIES`] of them) with
    /// entries for the event handle and answers how many it wrote, at most [`EVENT_ENTRIES`]; 0 ends the drain.
    fn drain_60ce20(&mut self, handle: u32, entries: &mut [EventEntry]) -> i32;
    /// `0x6B3CF0` with `ecx` = the roster + 0x14, `eax` = `entry` and `edi` = `remaining`, the number of entries still to
    /// dispatch including this one. It calls a slot of the listener vtable at `ecx` chosen by the entry's first word
    /// (`9..=0x61`), with the entry's bytes from `+8`.
    fn dispatch_6b3cf0(&mut self, entry: &EventEntry, remaining: u32);
    /// `0x5ED390` with `edi` = the address of the word `+0x1C` (`held` its value).
    fn release_5ed390(&mut self, held: u32);
    /// The text `0x6CD590` formats (`"[0x11c7a890:%s]"`, `_snprintf` through `[0xB05304]`) and hands to `0x60A120` when
    /// `[0x17C0BC8]` is zero; `name_address` is the `%s` argument.
    fn log_unbound_leave(&mut self, name_address: u32);
}

/// What `0x6CD6D0` reads of a player record `0x6CDAF0` finds: `joined` is `+0x30 != -1`, `local` is `+0x58 == 0` (`+0x58`
/// is the remote flag).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayerFlags {
    pub joined: bool,
    pub local: bool,
}

/// The size of one entry `0x60CE20` writes.
pub const EVENT_ENTRY_SIZE: usize = 0x120;
/// The number of entries `0x6CD120` asks `0x60CE20` for (its stack buffer is `0x12000` bytes).
pub const EVENT_ENTRIES: usize = 0x100;
/// One entry `0x60CE20` writes: the first word is its type, `+8` the payload `0x6B3CF0` hands on.
pub type EventEntry = [u8; EVENT_ENTRY_SIZE];
/// `0xBD00FC`: the format `0x6CD590` passes to `_snprintf` when `[0x17C0BC8]` is zero.
pub const UNBOUND_LEAVE_FORMAT_ADDRESS: u32 = 0x00BD_00FC;

/// `0xBAD434`: the string `"player"`.
pub const PLAYER_STRING_ADDRESS: u32 = 0x00BA_D434;
/// The per-slot position table `[0x1175DA0]` points at: `+0x10 + slot` a byte, `+0x14 + 12 * slot` three floats.
pub type PlayerPositions = Block<0x2C>;

impl Roster {
    /// `0x6CD6D0` (`ret 4`): for each roster slot `0` and `1`: with a player there that has joined and a non-zero callback pair at
    /// `+0x28/+0x2C`, the Lua stack is filled to its limit, the slot's number, the string `"player"` and whether the player is
    /// joined and local are pushed (each when the stack has room), and the pair is called (`0x5A06B0`). The byte `+0x30` is
    /// cleared first; a clear byte `+0x10` clears the first byte of the slot's record at `+0x34 + 0x4C * slot`.
    pub fn notify_players(&mut self, host: &mut impl RosterHost) {
        self.set_u8(0x30, 0);
        for slot in 0..2u32 {
            let first = host.player_6cdaf0(slot);
            if let Some(p) = first {
                if p.joined && (self.u32_at(0x28) != 0 || self.u32_at(0x2C) != 0) {
                    host.lua_fill_to_limit();
                    if host.lua_room() {
                        host.lua_push_number(slot as f32);
                    }
                    if host.lua_room() {
                        host.lua_push_string(PLAYER_STRING_ADDRESS);
                    }
                    let again = host.player_6cdaf0(slot);
                    let bit = matches!(again, Some(q) if q.joined && q.local);
                    if host.lua_room() {
                        host.lua_push_bool(bit);
                    }
                    host.call_5a06b0((self.u32_at(0x28), self.u32_at(0x2C)));
                }
            }
            if self.u8_at(0x10) == 0 {
                self.set_u8(0x34 + 0x4C * slot as usize, 0);
            }
        }
    }

    /// `0x6CD120`: the teardown. Drains the events of the handle at `+0x18` (`0x60CE20`, into one buffer of
    /// [`EVENT_ENTRIES`] entries) until it answers 0, dispatching the entries in order (`0x6B3CF0`), each with the number
    /// still to go (a negative count dispatches none and drains again); then releases the handle (`0x60CFC0(&+0x18)`) and
    /// `+0x1C` (`0x5ED390`), runs [`Roster::notify_players`], and clears `+0x1C`, `+0x18` and the words `+0x20..+0x30`.
    pub fn teardown(&mut self, host: &mut impl RosterHost) {
        let mut entries: Vec<EventEntry> = vec![[0; EVENT_ENTRY_SIZE]; EVENT_ENTRIES];
        let mut n = host.drain_60ce20(self.u32_at(0x18), &mut entries);
        while n != 0 {
            if n > 0 {
                for (index, entry) in entries.iter().take(n as usize).enumerate() {
                    host.dispatch_6b3cf0(entry, n as u32 - index as u32);
                }
            }
            n = host.drain_60ce20(self.u32_at(0x18), &mut entries);
        }
        host.release_60cfc0(self.u32_at(0x18));
        host.release_5ed390(self.u32_at(0x1C));
        self.notify_players(host);
        self.set_u32(0x1C, 0);
        self.set_u32(0x18, 0);
        self.zero(0x20, 0x10);
    }

    /// `0x6CD590` (`ecx` = the roster + 0x14, `ret 4`; `slot` = the leaving player's `+0x40`, `flag` its byte `+0x44`,
    /// `name_address` the record's address): with `[0x17C0BC8]` zero the text is formatted (`_snprintf`, at most `0x7F` bytes,
    /// format [`UNBOUND_LEAVE_FORMAT_ADDRESS`]) and handed to `0x60A120` ([`RosterHost::log_unbound_leave`]);
    /// with the callback pair at `+0x28/+0x2C` non-zero the slot, the record's own string and `flag` are pushed (each when the
    /// stack has room) and the pair is called. A clear byte `+0x10` clears the first byte of the slot's record; the slot's
    /// three floats and byte in `positions` are cleared. A `slot` outside `0..2` writes outside the exe's tables and is
    /// not written here.
    pub fn leave_player(
        &mut self,
        positions: &mut PlayerPositions,
        online: bool,
        name_address: u32,
        slot: i32,
        flag: bool,
        host: &mut impl RosterHost,
    ) {
        if !online {
            host.log_unbound_leave(name_address);
        }
        if self.u32_at(0x28) != 0 || self.u32_at(0x2C) != 0 {
            host.event_begin();
            if host.lua_room() {
                host.lua_push_number(slot as f32);
            }
            if host.lua_room() {
                host.lua_push_string(name_address);
            }
            if host.lua_room() {
                host.lua_push_bool(flag);
            }
            host.call_5a06b0((self.u32_at(0x28), self.u32_at(0x2C)));
        }
        if (0..2).contains(&slot) {
            let s = slot as usize;
            if self.u8_at(0x10) == 0 {
                self.set_u8(0x34 + 0x4C * s, 0);
            }
            positions.zero(0x14 + 12 * s, 12);
            positions.set_u8(0x10 + s, 0);
        }
    }
}

impl Roster {
    /// `0x6CD070`: the static constructor. Clears bits 0..1 of the flag byte `+4`, `+0x10` = 0, `+0` = `0xBD010C`,
    /// `+0x14` = `0xBD0138`, builds the two-record array at `+0x34` (`0x401860`), and clears the words `+0x18..+0x30`.
    /// Unwired: no port caller; the exe calls it from the static initialiser.
    pub fn construct(&mut self, host: &mut impl RosterHost) {
        let flag = self.u8_at(4) & 0xFC;
        self.set_u8(4, flag);
        self.set_u8(0x10, 0);
        self.set_u32(0, 0x00BD_010C);
        self.set_u32(0x14, 0x00BD_0138);
        host.array_construct(ROSTER_ADDRESS + 0x34, 0x4C, 2, ROSTER_RECORD_CTOR);
        self.clear_id_words();
    }

    /// `0x6CD0E0`: clears the six words `+0x18..+0x30`.
    pub fn clear_id_words(&mut self) {
        self.zero(0x18, 0x18);
    }

    /// `0x6CD100`: `+0x18` = `0x60CF90()`, then `+0x1C` = `0x5ED360()`.
    pub fn acquire_ids(&mut self, host: &mut impl RosterHost) {
        let a = host.claim_id_60cf90();
        self.set_u32(0x18, a);
        let b = host.acquire_5ed360();
        self.set_u32(0x1C, b);
    }
}

impl StateBlock {
    /// `0x6CE270`: `+0x18`, `+0x1C`, `+0x120`, `+0x124` = 0 and the table `+0x20..+0x120` cleared.
    pub fn clear_all(&mut self) {
        self.set_u32(0x1C, 0);
        self.set_u32(0x124, 0);
        self.set_u32(0x120, 0);
        self.set_u32(0x18, 0);
        self.zero(0x20, 0x100);
    }

    /// `0x6CE2A0`: `+0x18`, `+0x1C`, `+0x120`, `+0x124` = 0.
    pub fn clear_words(&mut self) {
        self.set_u32(0x1C, 0);
        self.set_u32(0x124, 0);
        self.set_u32(0x120, 0);
        self.set_u32(0x18, 0);
    }

    /// `0x6CE370`: the table `+0x20..+0x120` cleared, `+0x120` and `+0x124` = 0.
    pub fn clear_table(&mut self) {
        self.zero(0x20, 0x100);
        self.set_u32(0x124, 0);
        self.set_u32(0x120, 0);
    }

    /// `0x6CE2C0`: `+0x1C` = `0x60CF90()`, the table cleared, `+0x120` and `+0x124` = 0, `+0x18` = 0.
    pub fn init(&mut self, host: &mut impl RosterHost) {
        let id = host.claim_id_60cf90();
        self.set_u32(0x1C, id);
        self.zero(0x20, 0x100);
        self.set_u32(0x124, 0);
        self.set_u32(0x120, 0);
        self.set_u32(0x18, 0);
    }

    /// `0x6CE300`: a non-zero `+0x18` goes to the delete queue and is cleared; `0x60CFC0(&+0x1C)` releases the id, `+0x1C`
    /// = 0, the table cleared, `+0x120` and `+0x124` = 0.
    pub fn release(&mut self, host: &mut impl RosterHost) {
        let key = self.u32_at(0x18);
        if key != 0 {
            host.queue_delete_4f30d0(key);
            self.set_u32(0x18, 0);
        }
        host.release_60cfc0(self.u32_at(0x1C));
        self.set_u32(0x1C, 0);
        self.zero(0x20, 0x100);
        self.set_u32(0x124, 0);
        self.set_u32(0x120, 0);
    }
}

/// One player record of the roster (`0x4C` bytes at `+0x34 + 0x4C * slot`).
pub type RosterRecord = Block<0x4C>;

impl RosterRecord {
    /// `0x6CD060` (`ecx` = the record): the element constructor the roster's array is built with; the first byte = 0.
    pub fn construct(&mut self) {
        self.set_u8(0, 0);
    }
}

/// `0x6CE3A0` (`ret 4`; the argument is a player-side record whose word `+0x40` is a slot count): with the server flag set
/// and `slot_count > 0`, opens a script event, pushes a nil when the Lua stack has room, and posts event `0xDA4C2151` with
/// the table `0xBD02B4` and no arguments of its own.
pub fn post_slot_event(host: &mut impl RosterHost, slot_count: i32) {
    if host.is_server() && slot_count > 0 {
        host.event_begin();
        if host.lua_room() {
            host.lua_push_nil();
        }
        host.post_5a0cc0(0xDA4C_2151, 0x00BD_02B4);
    }
}

/// `0x6CE150`: claims the lowest clear bit among the low 16 bits of `*set` (the exe's `[0x17C3C3C]`): sets it and answers
/// its index complemented (`-1 - index`); 0 when all 16 are set.
pub fn claim_bit16(set: &mut u32) -> i32 {
    let mut mask = 1u32;
    for index in 0..16i32 {
        if (*set & mask) & 0xFFFF == 0 {
            *set |= mask & 0xFFFF;
            return !index;
        }
        mask = mask.wrapping_add(mask);
    }
    0
}

/// The two calls `0x248E030` makes out of the bit sets.
pub trait Bit16Host {
    /// `0x1A54030(0x245D140, esp)` (stdcall): answers the address of the array of 16-bit words, `[0x17C3C38]` of them.
    fn words_1a54030(&mut self) -> &mut [u16];
    /// `0x6CE210` (a jump through `[0x245E8F8]` to `0x2914000`), no arguments: drops every zero word of the word array
    /// `[0x245FDE8]`, moving the later words and their 8-byte records at `0x17C3C80` down, and stores the number kept in
    /// `[0x17C3C38]`.
    fn compact_6ce210(&mut self);
}

/// `0x248E030` (stdcall, `ret 4`; reached as `0x6CE190`): releases the bit [`claim_bit16`] claimed. With `*held` non-zero,
/// the index is `!*held` and the bit `1 << (index & 31)` is cleared from the low 16 bits of `*set` (the exe's
/// `[0x17C3C3C]`). A non-zero word `table[index]` (`0x17C3C40`) then has the bit cleared from the first `count`
/// (`[0x17C3C38]`, signed) words of the array `0x1A54030` answers, is zeroed, and `0x6CE210` runs when one of those words
/// became 0. `*held` ends 0. An index past the table's 16 words writes outside it in the exe and is not written here.
pub fn release_bit16(held: &mut u32, set: &mut u32, table: &mut [u32; 16], count: i32, host: &mut impl Bit16Host) {
    if *held == 0 {
        return;
    }
    let index = !*held;
    // [0x2460828] is 1 while the game runs (mid-mission dump).
    let mask = !(1u32 << (index & 31)) as u16;
    *set &= 0xFFFF_0000 | u32::from(mask);
    if let Some(entry) = table.get_mut(index as usize) {
        if *entry != 0 {
            let mut emptied = false;
            if count > 0 {
                for word in host.words_1a54030().iter_mut().take(count as usize) {
                    *word &= mask;
                    emptied |= *word == 0;
                }
            }
            *entry = 0;
            if emptied {
                host.compact_6ce210();
            }
        }
    }
    *held = 0;
}

/// The message `0x6CDDD0` builds on its stack: `+0x10` and `+0x14` the words it was given and the low two bits of the byte at
/// `+0x18`. The other bits of that byte and the rest of the 0x1C-byte frame are stack the exe never wrote.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListenerMessage {
    pub word10: u32,
    pub word14: u32,
    pub low2: u8,
}

/// `0x6CDDD0` (`eax`, `edx` = two words, `a2` the byte argument at `[esp+8]`, the object at `[esp+4]`; `ret 8`): with
/// `[0xDFBD78]` set, builds the message and calls the virtual method at `+0x20` of the object at `this+0x18`.
pub fn send_listener_message(host: &mut impl RosterHost, eax: u32, edx: u32, a2: u8) {
    if host.is_server() {
        host.call_member_message(&ListenerMessage { word10: eax, word14: edx, low2: a2 & 3 });
    }
}

/// The 0x1C-byte object `0x6CDD20` destroys: `+0` and `+0x14` and `+0x18` hold vtable words.
pub type Listener = Block<0x1C>;

impl Listener {
    /// `0x6CDD20` (`ecx` = the object, `[esp+4]` = `flags`, `ret 4`): the scalar deleting destructor. `+0x18` = `0xBB0A94`, `+0x14` =
    /// `0xBB11E0`, `+0` = `0xBB13DC`; bit 0 of `flags` frees the object (`0x84ACD0`).
    pub fn destruct(&mut self, flags: u32, host: &mut impl RosterHost) {
        self.set_u32(0x18, 0x00BB_0A94);
        self.set_u32(0x14, 0x00BB_11E0);
        self.set_u32(0, 0x00BB_13DC);
        if flags & 1 != 0 {
            host.free_84acd0();
        }
    }
}

/// An object with a member at `+0x18` (its vtable's slots `+4` and `+8` open and close it) and an id word at `+0x58`.
pub type MemberHolder = Block<0x5C>;

impl MemberHolder {
    /// `0x6CDD70`: the member's virtual `+4`, then `+0x58` = `0x60CF90()`.
    pub fn open(&mut self, host: &mut impl RosterHost) {
        host.call_member_slot(4);
        let id = host.claim_id_60cf90();
        self.set_u32(0x58, id);
    }

    /// `0x6CDD90`: `0x60CFC0(&+0x58)` releases the id, `+0x58` = 0, then the member's virtual `+8` (a tail jump).
    pub fn close(&mut self, host: &mut impl RosterHost) {
        host.release_60cfc0(self.u32_at(0x58));
        self.set_u32(0x58, 0);
        host.call_member_slot(8);
    }
}

/// The holder of a net entity table: `+0x14` a word, `+0x18` a byte, `+0x1C` the table pointer (here `table`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntityTableHolder {
    pub word14: u32,
    pub byte18: u8,
    pub table: Option<Box<EntityTable>>,
}

impl EntityTable {
    /// `0x6CDE90` (`edx` = the table): `0x800` words from `+0x15008` cleared (twice, as the exe does), the words `+0x13000` and
    /// `+0x13004` = 0, and the first word of each of the `0x400` records of `0x4C` bytes = 0.
    pub fn init(&mut self) {
        self.zero(0x15008, 0x2000);
        self.set_u32(0x13004, 0);
        self.zero(0x15008, 0x2000);
        self.set_u32(0x13000, 0);
        for i in 0..0x400 {
            self.set_u32(i * 0x4C, 0);
        }
    }

    /// `0x6CDEE0` (`edx` = the table): each of the `0x400` records' first word that is not 0 is set to 0, the `0x800` words from
    /// `+0x15008` are cleared and `+0x13000` = 0.
    pub fn clear(&mut self) {
        for i in 0..0x400 {
            if self.u32_at(i * 0x4C) != 0 {
                self.set_u32(i * 0x4C, 0);
            }
        }
        self.zero(0x15008, 0x2000);
        self.set_u32(0x13000, 0);
    }
}

impl EntityTableHolder {
    /// `0x6CDF60`: allocates `0x17008` bytes (`0x84AC20(0x17008, 1)`); on success the block is initialised
    /// ([`EntityTable::init`]) and kept at `+0x1C`, else `+0x1C` = 0.
    pub fn allocate(&mut self, host: &mut impl RosterHost) {
        if host.alloc_84ac20(ENTITY_TABLE_SIZE as u32, 1) {
            let mut t = Box::new(EntityTable::zeroed());
            t.init();
            self.table = Some(t);
        } else {
            self.table = None;
        }
    }

    /// `0x6CDFA0`: a table at `+0x1C` is cleared ([`EntityTable::clear`]) and freed (`0x84ACD0`); then `+0x18` = 0, `+0x14` = 0,
    /// `+0x1C` = 0.
    pub fn free(&mut self, host: &mut impl RosterHost) {
        if let Some(mut t) = self.table.take() {
            t.clear();
            host.free_84acd0();
        }
        self.byte18 = 0;
        self.word14 = 0;
    }

    /// `0x6CDFF0`: `0x6CE190(&+0x14)` releases the word at `+0x14`, `+0x14` = 0, then the table is cleared
    /// ([`EntityTable::clear`], a tail jump). The exe dereferences `+0x1C` unchecked; with no table nothing is cleared here.
    pub fn release(&mut self, host: &mut impl RosterHost) {
        host.release_6ce190(self.word14);
        self.word14 = 0;
        if let Some(t) = self.table.as_mut() {
            t.clear();
        }
    }
}

/// The size of a support-character message: the `[0x2460674]` = 15 words `0x64A000` copies (mid-mission dump).
pub const SUPPORT_MESSAGE_SIZE: usize = 0x3C;
/// A support-character message. `+0` the type byte; `+4` a word: the event target's id in type 2, in type 3 one bit each
/// for Fiona, Copter, Mechanic and Pilot (bits 0..3); `+8`, `+0xC`, `+0x10` three floats; `+0x14`, `+0x18`, `+0x1C` words;
/// `+0x20`, `+0x24`, `+0x28` net references; `+0x2C` a position of three floats; `+0x38` flags: bits 0..1 the player
/// index, bit 2 set when the position is that of the player's character.
pub type SupportMessage = Block<SUPPORT_MESSAGE_SIZE>;

/// `0xBB81E4`: the string `"Fiona"`.
pub const FIONA_STRING_ADDRESS: u32 = 0x00BB_81E4;
/// `0xBB81EC`: the string `"Copter"`.
pub const COPTER_STRING_ADDRESS: u32 = 0x00BB_81EC;
/// `0xBB81F4`: the string `"Mechanic"`.
pub const MECHANIC_STRING_ADDRESS: u32 = 0x00BB_81F4;
/// `0xBB8200`: the string `"Pilot"`.
pub const PILOT_STRING_ADDRESS: u32 = 0x00BB_8200;

/// What the message code reads of a player record `0x6CDAF0` finds: the word `+0x1C` and the character handle `+0x20`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SupportPlayer {
    pub word1c: u32,
    pub character: u32,
}

/// The local `0x514F10` fills for `0x6CE690`: `ok` its first byte, `reference` the word at `+4`, the table's registry
/// reference (`0x59DBE0` releases it when it is positive and stores -2 there).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScriptTable {
    pub ok: bool,
    pub reference: i32,
}

/// What [`send_support_message`] and [`receive_support_message`] call, one method per callee at the callee's address.
pub trait SupportHost {
    /// `0x6FC4A0` (`eax` = a handle): the handle it belongs to, 0 when there is none.
    fn parent_6fc4a0(&mut self, object: u32) -> u32;
    /// `0x6B2E80` (`ecx` = a handle): a table lookup, -1 when the handle is not in it.
    fn listed_6b2e80(&mut self, object: u32) -> i32;
    /// `0x56A680` (`edi` = a handle, one stack argument the answer is written to): the handle's net reference.
    fn net_ref_56a680(&mut self, object: u32) -> u32;
    /// `0x6D3A10` (`ecx` = a word, `esi` = where the answer is written): the word's net reference.
    fn net_ref_6d3a10(&mut self, value: u32) -> u32;
    /// `0x6CD960(local)` (cdecl; `mercs2_player::roster::PlayerRoster::index_for_local`): the index of the `local`th local
    /// player, -1 without one.
    fn local_index_6cd960(&mut self, local: u32) -> i32;
    /// `0x6CDAF0(index)` (cdecl): the player record of slot `index`, `None` when there is none.
    fn player_6cdaf0(&mut self, index: u32) -> Option<SupportPlayer>;
    /// `0x5857E0` (`ecx` = the pool, `eax` = the key): the word at `+offset` of the key's row, `None` when there is no row.
    fn row_word_5857e0(&mut self, pool: u32, key: u32, offset: u32) -> Option<u32>;
    /// `0x665AF0` (`edi` = a handle, `esi` = the transform out): the handle's position, `None` when it answers false.
    fn position_665af0(&mut self, object: u32) -> Option<[f32; 3]>;
    /// `0x6CE940` (`eax` = the queue, `edx` = a zero word followed by the message; a jump to `0x64A000`, which pushes the
    /// message into the queue's ring).
    fn push_64a000(&mut self, queue: u32, message: &SupportMessage);
    /// `0x59D670` (`eax` = an id): the word `+0x40` of the id's record, `None` when there is no record.
    fn record_59d670(&mut self, id: u32) -> Option<i32>;
    /// `0x4F2A00(flag)` with `eax` = a handle: queues it on the delete queue.
    fn delete_4f2a00(&mut self, handle: u32, flag: u8);
    /// `0x628740(position)` (cdecl): makes an object at `position` and answers its handle.
    fn spawn_628740(&mut self, position: [f32; 3]) -> u32;
    /// `0x6C6170` (`eax` = a pointer to a net reference): the handle it refers to.
    fn resolve_6c6170(&mut self, reference: u32) -> u32;
    /// `0x6B4FA0` (`eax` = a pointer to a net reference): the handle it refers to.
    fn resolve_6b4fa0(&mut self, reference: u32) -> u32;
    /// `0x59DD70(&frame)`: opens a script event on `[[0x1175F30]+0x18]`.
    fn event_begin_59dd70(&mut self);
    /// `0x5A0290(&frame)` with `eax` = an id: pushes the event's target.
    fn event_target_5a0290(&mut self, id: u32);
    /// `0x4B1270` (`esi` = the frame, `edi` = the value): pushes a handle or word.
    fn push_value_4b1270(&mut self, value: u32);
    /// `0x4B2A50` (`esi` = the frame): pushes nil.
    fn push_nil_4b2a50(&mut self);
    /// `0x56A640(value)` (`esi` = the frame, `ret 4`): pushes a number.
    fn push_float_56a640(&mut self, value: f32);
    /// `0x514F10(&local, size)` (`ecx` = the frame, `eax` = 4): makes the event's table of `size` entries.
    fn table_new_514f10(&mut self, size: u32) -> ScriptTable;
    /// `0x59F300(key, value)` (`edi` = the table local): sets `table[key]` to the boolean `value`.
    fn table_set_bool_59f300(&mut self, table: &ScriptTable, key_address: u32, value: bool);
    /// `0x59DBE0` (`esi` = the local's reference, `eax` = the word after it, the Lua state): releases the reference.
    fn table_release_59dbe0(&mut self, table: &ScriptTable);
    /// `0x5A0CC0(&frame, count, 0, 0)` with `eax` = `hash` and `ecx` = `table`: posts the event with `count` pushed values.
    fn post_event_5a0cc0(&mut self, hash: u32, table: u32, count: u32);
}

/// The arguments of [`send_support_message`], named by where `0x6CE410` takes them.
#[derive(Clone, Copy, Debug)]
pub struct SupportRequest {
    /// `eax`: the handle whose outermost owner is referred to at `+0x20`.
    pub object: u32,
    /// `ecx`: the word `+4`.
    pub id: u32,
    /// `xmm0`: the float `+8`.
    pub value8: f32,
    /// `[ebp+8]`: the queue the message is pushed to.
    pub queue: u32,
    /// `[ebp+0xC]` and `[ebp+0x10]`: the floats `+0xC` and `+0x10`.
    pub value_c: f32,
    pub value10: f32,
    /// `[ebp+0x14]`: the handle whose outermost owner is referred to at `+0x24`.
    pub other: u32,
    /// `[ebp+0x18]`, `[ebp+0x1C]`: the words `+0x14` and `+0x18`.
    pub word14: u32,
    pub word18: u32,
    /// `[ebp+0x20]`: the word `0x6D3A10` turns into the reference `+0x28`.
    pub source28: u32,
    /// `[ebp+0x24]`: the word `+0x1C`.
    pub word1c: u32,
}

/// The outermost owner of `object` (`0x6FC4A0` until it answers 0), or 0 when it cannot be referred to: a handle whose top
/// nibble is 4 has to be in the `0x6B2E80` table, any other must not be negative.
fn support_object(host: &mut impl SupportHost, object: u32) -> u32 {
    let mut top = object;
    let mut next = host.parent_6fc4a0(top);
    while next != 0 {
        top = next;
        next = host.parent_6fc4a0(top);
    }
    let kept = if top & 0xF000_0000 == 0x4000_0000 {
        host.listed_6b2e80(top) != -1
    } else {
        (top as i32) >= 0
    };
    if kept {
        top
    } else {
        0
    }
}

/// `0x6CE410` (`ret 0x20`; the registers and arguments are [`SupportRequest`]'s): builds the type-2 support message and
/// pushes it to the queue. The player is the first local one; with a character that has a row in the pool `0x17BF3D8`
/// whose word `+0` names a row of the pool `0x17BF798`, the message carries the position of the object at that row's `+8`
/// (zeros when `0x665AF0` answers false) and flag bit 2.
pub fn send_support_message(host: &mut impl SupportHost, request: &SupportRequest) {
    let mut message = SupportMessage::zeroed();
    message.set_u8(0, 2);
    message.set_u32(4, request.id);
    message.set_u32(8, request.value8.to_bits());
    message.set_u32(0xC, request.value_c.to_bits());
    message.set_u32(0x10, request.value10.to_bits());

    let first = support_object(host, request.object);
    let first_ref = host.net_ref_56a680(first);
    message.set_u32(0x20, first_ref);
    let second = support_object(host, request.other);
    let second_ref = host.net_ref_56a680(second);
    message.set_u32(0x24, second_ref);
    message.set_u32(0x14, request.word14);
    message.set_u32(0x18, request.word18);
    let source_ref = host.net_ref_6d3a10(request.source28);
    message.set_u32(0x28, source_ref);
    message.set_u32(0x1C, request.word1c);

    let mut flags = host.local_index_6cd960(0) as u8 & 3;
    message.set_u8(0x38, flags);
    if let Some(player) = host.player_6cdaf0(u32::from(flags & 3)) {
        if player.character != 0 {
            let seat = host.row_word_5857e0(SUPPORT_POOL_FIRST, player.character, 0).filter(|&w| w != 0);
            if let Some(object) = seat.and_then(|w| host.row_word_5857e0(SUPPORT_POOL_SECOND, w, 8)) {
                let position = host.position_665af0(object).unwrap_or([0.0; 3]);
                flags |= 4;
                for (i, v) in position.iter().enumerate() {
                    message.set_u32(0x2C + 4 * i, v.to_bits());
                }
                message.set_u8(0x38, flags);
            }
        }
    }
    host.push_64a000(request.queue, &message);
}

/// `0x17BF3D8`: the pool whose row of a character names the row of [`SUPPORT_POOL_SECOND`].
pub const SUPPORT_POOL_FIRST: u32 = 0x017B_F3D8;
/// `0x17BF798`: the pool whose row holds an object handle at `+8`.
pub const SUPPORT_POOL_SECOND: u32 = 0x017B_F798;

/// `0x6CE690` (stdcall, `ret 4`; the argument is the message): handles the support messages of type 2 and 3 and answers
/// true for every type. `stand_in` is the word `[0xD6CD48]`, the handle of the object made at a message's position.
///
/// Type 3 makes a table of the four `+4` bits under the keys `"Fiona"`, `"Copter"`, `"Mechanic"` and `"Pilot"` and posts
/// event `0xDA4C2151` with it. Type 2, when the record of the id `+4` counts at least 1, posts event `0x762C8F61` with
/// twelve values; its object is the reference `+0x20`, or, with flag bit 2, the object of the player's character row, or
/// else a new object at the message's position (the previous one is deleted). With flag bit 2 and no player the exe reads
/// through a null pointer; here the message is dropped with a `[fault]` line.
pub fn receive_support_message(host: &mut impl SupportHost, stand_in: &mut u32, message: &SupportMessage) -> bool {
    match message.u8_at(0) {
        2 => receive_support_call(host, stand_in, message),
        3 => receive_support_roster(host, message),
        _ => {}
    }
    true
}

/// The type-3 half of `0x6CE690`.
fn receive_support_roster(host: &mut impl SupportHost, message: &SupportMessage) {
    host.event_begin_59dd70();
    let table = host.table_new_514f10(4);
    let bits = message.u32_at(4);
    let keys = [FIONA_STRING_ADDRESS, COPTER_STRING_ADDRESS, MECHANIC_STRING_ADDRESS, PILOT_STRING_ADDRESS];
    for (bit, key) in keys.into_iter().enumerate() {
        host.table_set_bool_59f300(&table, key, (bits >> bit) & 1 != 0);
    }
    host.post_event_5a0cc0(0xDA4C_2151, 0x00BD_02B4, 1);
    if table.ok && table.reference > 0 {
        host.table_release_59dbe0(&table);
    }
}

/// The type-2 half of `0x6CE690`.
fn receive_support_call(host: &mut impl SupportHost, stand_in: &mut u32, message: &SupportMessage) {
    let id = message.u32_at(4);
    match host.record_59d670(id) {
        Some(count) if count >= 1 => {}
        _ => return,
    }
    let flags = message.u8_at(0x38);
    let player = host.player_6cdaf0(u32::from(flags & 3));
    let word1c = player.map_or(0, |p| p.word1c);
    let object = if flags & 4 != 0 {
        let Some(player) = player else {
            println!("[fault] 0x006CE7CF: a support message names player slot {} and there is none", flags & 3);
            return;
        };
        let seat = host.row_word_5857e0(SUPPORT_POOL_FIRST, player.character, 0).filter(|&w| w != 0);
        let seated = seat.and_then(|w| host.row_word_5857e0(SUPPORT_POOL_SECOND, w, 8)).filter(|&o| o != 0);
        match seated {
            Some(object) => object,
            None => {
                if *stand_in != 0 {
                    host.delete_4f2a00(*stand_in, 0);
                }
                let at = [0x2C, 0x30, 0x34].map(|o| f32::from_bits(message.u32_at(o)));
                *stand_in = host.spawn_628740(at);
                *stand_in
            }
        }
    } else {
        host.resolve_6c6170(message.u32_at(0x20))
    };

    host.event_begin_59dd70();
    host.event_target_5a0290(id);
    host.push_value_4b1270(id);
    for at in [8, 0xC, 0x10] {
        host.push_float_56a640(f32::from_bits(x87_copy_f32(message.u32_at(at))));
    }
    host.push_value_4b1270(object);
    let second = host.resolve_6c6170(message.u32_at(0x24));
    host.push_value_4b1270(second);
    host.push_value_4b1270(word1c);
    push_value_or_nil(host, message.u32_at(0x18));
    let third = host.resolve_6b4fa0(message.u32_at(0x28));
    host.push_value_4b1270(third);
    push_value_or_nil(host, message.u32_at(0x14));
    push_value_or_nil(host, message.u32_at(0x1C));
    host.post_event_5a0cc0(0x762C_8F61, 0x00BD_02C8, 0xC);
}

/// A word of the message pushed when it is not 0, nil otherwise.
fn push_value_or_nil(host: &mut impl SupportHost, value: u32) {
    if value != 0 {
        host.push_value_4b1270(value);
    } else {
        host.push_nil_4b2a50();
    }
}
