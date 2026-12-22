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
    /// `0x6CE190(slot)` (a jump through `[0x245A2D8]`): releases what the word `slot` points at; `held` is that word.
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
    /// `0x60CE20(buffer, 0x100, handle)` (stdcall): fills the 0x12000-byte buffer with up to `0x100` entries of `0x120` bytes for
    /// the event handle and answers how many it wrote; 0 ends the drain.
    fn drain_60ce20(&mut self, handle: u32) -> i32;
    /// `0x6B3CF0` with `ecx` = the roster + 0x14, `eax` = the entry the drain wrote (`0x120` bytes, not modelled) and `edi` =
    /// `remaining`, the number of entries still to dispatch including this one.
    fn dispatch_6b3cf0(&mut self, remaining: u32);
    /// `0x5ED390` with `edi` = the address of the word `+0x1C` (`held` its value).
    fn release_5ed390(&mut self, held: u32);
    /// The text `0x6CD590` formats (`"[0x11c7a890:%s]"`, `_snprintf` through `[0xB05304]`) and hands to `0x60A120` when
    /// `[0x17C0BC8]` is zero; `name_address` is the `%s` argument.
    fn log_unbound_leave(&mut self, name_address: u32);
}

/// What `0x6CD6D0` reads of a player record `0x6CDAF0` finds: `joined` is `+0x30 != -1`, `active` is `+0x58 == 0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayerFlags {
    pub joined: bool,
    pub active: bool,
}

/// `0xBAD434`: the string `"player"`.
pub const PLAYER_STRING_ADDRESS: u32 = 0x00BA_D434;
/// The per-slot position table `[0x1175DA0]` points at: `+0x10 + slot` a byte, `+0x14 + 12 * slot` three floats.
pub type PlayerPositions = Block<0x2C>;

impl Roster {
    /// `0x6CD6D0` (`ret 4`): for each roster slot `0` and `1`: with a player there that has joined and a non-zero callback pair at
    /// `+0x28/+0x2C`, the Lua stack is filled to its limit, the slot's number, the string `"player"` and whether the player is
    /// joined and active are pushed (each when the stack has room), and the pair is called (`0x5A06B0`). The byte `+0x30` is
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
                    let bit = matches!(again, Some(q) if q.joined && q.active);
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

    /// `0x6CD120`: the teardown. Drains the events of the handle at `+0x18` (`0x60CE20`) until it answers 0, dispatching each
    /// entry (`0x6B3CF0`) from the count down to 1 (a negative count dispatches none and drains again); then releases the handle
    /// (`0x60CFC0(&+0x18)`) and `+0x1C` (`0x5ED390`), runs [`Roster::notify_players`], and clears `+0x1C`, `+0x18` and the
    /// words `+0x20..+0x30`.
    pub fn teardown(&mut self, host: &mut impl RosterHost) {
        let mut n = host.drain_60ce20(self.u32_at(0x18));
        while n != 0 {
            if n > 0 {
                for remaining in (1..=n as u32).rev() {
                    host.dispatch_6b3cf0(remaining);
                }
            }
            n = host.drain_60ce20(self.u32_at(0x18));
        }
        host.release_60cfc0(self.u32_at(0x18));
        host.release_5ed390(self.u32_at(0x1C));
        self.notify_players(host);
        self.set_u32(0x1C, 0);
        self.set_u32(0x18, 0);
        self.zero(0x20, 0x10);
    }

    /// `0x6CD590` (`ecx` = the roster + 0x14, `ret 4`; `slot` = the leaving player's `+0x40`, `flag` its byte `+0x44`,
    /// `name_address` the record's address): with `[0x17C0BC8]` zero the text is logged ([`RosterHost::log_unbound_leave`]);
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
