//! Session / player-slot state — the host/client role model and the recovered **max-2** slot table
//! (networking code map §5, AI code map §2.2).
//!
//! The player-count gate is `FUN_006cdac0` (Xbox `FUN_82590e28`): *"active slots, **max 2**"* (AI code
//! map §2.2 table). Mercenaries 2 co-op is a **two-player** title — the session holds at most two
//! occupied slots, one of which is the local player. Role (host vs client) is the `Net.IsServer` /
//! `Net.IsClient` gate every replicated op checks (§Appendix A). The transport that fills these slots
//! (the game's own endpoints of [`crate::transport`] over EA's DirtySock socket calls such as
//! `0x9CF970`/`0x9CFA10`, the FESL/Theater lobby) is a *replace* layer
//! (§8/§10); this is the deterministic in-memory session model the replication logic reads.

use crate::session_callbacks::{invoke, push_number, shell_movie};

/// The recovered active-slot ceiling — `FUN_006cdac0` returns active slots, **max 2** (co-op is a
/// two-player title). The player-count gate that decides whether there is a peer to replicate to.
pub const MAX_PLAYERS: usize = 2;

/// The session role — the `Net.IsServer` / `Net.IsClient` gate (§Appendix A). Every host-authoritative
/// op (`NetSafe*` senders) checks this before it emits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The host: authoritative simulator; the only role that replicates to clients (§2, §10).
    Host,
    /// A client: applies host pushes (`NetClient*`), never authoritative.
    Client,
}

/// The in-memory session — role plus the max-2 player-slot table. Slot 0 is the local player; when
/// hosting, the local player is the authoritative host in slot 0.
///
/// It also holds the network manager's own fields (the static object `0x14CF228`, `[0x1176170]`).
#[derive(Clone, Debug)]
pub struct Session {
    role: Role,
    /// Up to [`MAX_PLAYERS`] occupied slots, each holding a player id (guid). `None` = empty slot.
    slots: [Option<u32>; MAX_PLAYERS],
    /// `+0x158`: 1 after the reset `0x6C8A20` (`0x6C8A83`); `0x6C8DE0` clears it when `[0x17C0BC0]` is 0.
    pub enabled: bool,
    /// `+0xF0E5`: player 2's name, 64 bytes, cleared by the reset (`0x6C8BCD`) and by `0x6C8EC3`.
    pub player2_name: String,
    /// `+0x144`: the 0x7450-byte object (constructor `0x840E80`) that `0x6C8CD0` allocates when `[0x17C0BC8]` is 1; it
    /// holds two endpoints of [`crate::transport::Endpoint`]'s class (`+0x24`, `+0x28`). The port does not build it, so
    /// this stays `None`.
    pub connection: Option<Connection>,
    /// The net mode `[0x17C0BC8]`, a global and not a field of the manager, so the reset `0x6C8A20` leaves it: 1 in the
    /// image, and `0x6B3010` stores 1 (`0x6B30A2`). Every method that tests `[0x17C0BC8]` reads this.
    pub net_mode: u32,
    /// `+0xF189`, what `0x6C9700` answers once connected.
    pub server_online: bool,
    /// `+0x1C8`: the manager's records, [`RECORD_SIZE`] bytes each; the count at `+0x1C4` is the length (the reset
    /// `0x6C8ADC` zeroes it). Each starts with a NUL-terminated name (`0x6C95E0` looks a record up by it).
    pub records: Vec<[u8; RECORD_SIZE]>,
    /// The manager's lobby fields the methods `0x6C9750..0x6CC110` read and write.
    pub lobby: Lobby,
    /// The fields of the transport object (`+0x144`) and of the object at its `+0x3C` that those methods read and write.
    pub transport: TransportFields,
}

/// The manager's fields (offsets from the manager, `0x14CF228`) the lobby methods use, every one zero after the reset
/// `0x6C8A20` but `+0xF18A`, which it sets to 1. The interface methods of the vtable `0xBCFEB0` run with `this` = manager + `0x14`, those of `0xBCFFB0` with
/// manager + `0x18`, those of `0xBD0040` with manager + `0x1C`; every offset here is from the manager itself.
#[derive(Clone, Debug)]
pub struct Lobby {
    /// `+0x159`: a byte, 1 after `0x6C9B00` leaves the transport not in state 2, 0 after `0x6C9E00`.
    pub flag_159: u8,
    /// `+0x15A`: a byte, 0 after `0x6C9E00` when `[[0x1175C7C]+4]` is `0x51BFF7B1`.
    pub flag_15a: u8,
    /// `+0x15B`: a byte, 1 after `0x6C9DD0`.
    pub flag_15b: u8,
    /// `+0x15C`: a byte, 0 after `0x6C9B00`; `0x6CC080` tests it for 1.
    pub flag_15c: u8,
    /// `+0x160`: a float (as bits): `0x6C9B00` stores `[0x17C0DF4]` converted from int, the reset 0.
    pub field_160: u32,
    /// `+0x164`: a float (as bits): `0x6C9DD0` stores 0, `0x6C97B0` stores `[0xB977CC]`, the reset 0.
    pub field_164: u32,
    /// `+0x168`, `+0x16C`, `+0x170`, `+0x174`: dwords the reset zeroes. `+0x170` is 2 after `0x6CA470`, 0 after `0x6CA560` and 1
    /// after `0x6CA640`; `+0x174` is 1 after `0x6CA560` and `0x6CA640`.
    pub field_168: u32,
    pub field_16c: u32,
    pub field_170: u32,
    pub field_174: u32,
    /// `+0x178`: 64 bytes, the name `0x6CA470` copies (`strncpy`, 0x40 bytes); the reset zeroes it.
    pub name_178: [u8; 0x40],
    /// `+0x1B8`: a dword the reset and `0x6CA3F0`..`0x6CA640` zero.
    pub field_1b8: u32,
    /// `+0x1BC`: a byte the reset, `0x6CA3F0`..`0x6CA640` and `0x6CBE80` zero; `0x6CA880` sets it to 1.
    pub field_1bc: u8,
    /// `+0x1BD`: a byte the reset zeroes (`0x6C8ACE`). `0x6CCA30` stores it, `0x6CC920` sets it, `0x6CA9E0` tests it.
    pub field_1bd: u8,
    /// `+0xF18A`: a byte the reset sets to 1 (`0x6C8B42`), and `0x6CC520` sets to 1.
    pub field_f18a: u8,
    /// `+0xD9C8`: the `0x98` bytes the reset zeroes: at `+0x40` the name `0x6CAB90` copies, at `+0x80..+0x98` six dwords it
    /// and the hosting dialog fill.
    pub block_d9c8: [u8; 0x98],
    /// `+0xF139`: a byte the reset zeroes; `0x6CAC70` zeroes it too.
    pub field_f139: u8,
    /// `+0xF149`: the `0x40` bytes the reset zeroes, the source of the name `0x6CAB90` copies.
    pub name_f149: [u8; 0x40],
    /// `+0xDA64`: a byte, 1 after `0x6CBAA0`.
    pub field_da64: u8,
    /// `+0xDA65`: `0x1680` bytes the reset and `0x6CA3F0`..`0x6CA640` zero.
    pub block_da65: Vec<u8>,
    /// `+0xF125`: a byte, 1 after `0x6CA2A0`.
    pub field_f125: u8,
    /// `+0x78`: the `0xCC` bytes the reset zeroes (`0x6C8A6B`), the record `0x6C98B0` copies.
    pub record_78: [u8; 0xCC],
    /// `+0xF140`, `+0xF144`: two dwords the reset zeroes; `0x6CBEC0` stores the two words it is given.
    pub field_f140: u32,
    pub field_f144: u32,
    /// `+0x154`: a dword the reset zeroes (`0x6C8A8A`); `0x6CAF20` stores the failure's word.
    pub field_154: u32,
    /// `+0x1C0`: a float (as bits) the reset zeroes (`0x6C8AD4`); `0x6CAF20` stores 0 on success.
    pub field_1c0: u32,
}

impl Lobby {
    /// The state the reset `0x6C8A20` leaves.
    pub fn zeroed() -> Lobby {
        Lobby {
            flag_159: 0,
            flag_15a: 0,
            flag_15b: 0,
            flag_15c: 0,
            field_160: 0,
            field_164: 0,
            field_168: 0,
            field_16c: 0,
            field_170: 0,
            field_174: 0,
            name_178: [0; 0x40],
            field_1b8: 0,
            field_1bc: 0,
            field_1bd: 0,
            field_f18a: 1,
            block_d9c8: [0; 0x98],
            field_f139: 0,
            name_f149: [0; 0x40],
            field_da64: 0,
            block_da65: vec![0; 0x1680],
            field_f125: 0,
            record_78: [0; 0xCC],
            field_f140: 0,
            field_f144: 0,
            field_154: 0,
            field_1c0: 0,
        }
    }
}

/// What the lobby methods read and write of the transport (`[manager+0x144]`) and of the object at its `+0x3C` (the up flag at
/// `+9` and the state at `[+0x3C]+0x24` are [`Connection`]'s).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TransportFields {
    /// transport `+0x1C`: the phase `0x6C97B0` sets to 0xB, `0x6C9B00` to 2.
    pub phase: u32,
    /// `[transport+0x3C]+8`: a byte.
    pub inner_ready: u8,
    /// transport `+0x7448`: a byte `0x6CAB90` tests.
    pub field_7448: u8,
    /// `[transport+0x3C]+0xE8`: a byte `0x6CA1A0` clears.
    pub field_e8: u8,
    /// `[transport+0x3C]+0x140`: a dword `0x844060` stores and `0x6C9F50` reads after it.
    pub field_140: u32,
    /// `[transport+0x3C]+0x1C`: the code `0x6CAF20` picks its message by.
    pub field_1c: u32,
    /// transport `+0x24`: the address of the first endpoint, whose virtual `+0x20` `0x6CB1B0` calls.
    pub endpoint_24: u32,
    /// `[transport+0x28]+0x7C`, 0 when `+0x28` is null: the word `0x6CB1B0` hands to `0x841450`.
    pub peer_7c: u32,
}

/// The size of one record of the manager's array at `+0x1C8`, the stride of `0x6C95E0` (`add esi,0xD8`).
pub const RECORD_SIZE: usize = 0xD8;

/// What [`Session::connected`] reads of the transport: `+0x9` and `[+0x3C]+0x24`. The captures hold up, state 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Connection {
    pub up: bool,
    pub state: u32,
}

impl Default for Session {
    fn default() -> Session {
        Session::new()
    }
}

impl Session {
    fn with(role: Role, slots: [Option<u32>; MAX_PLAYERS]) -> Session {
        Session {
            role,
            slots,
            enabled: true,
            player2_name: String::new(),
            connection: None,
            net_mode: 1,
            server_online: false,
            records: Vec::new(),
            lobby: Lobby::zeroed(),
            transport: TransportFields::default(),
        }
    }

    /// The network manager as its static constructor `0x6C8C60` and reset `0x6C8A20` leave it, before any
    /// player joins: the host role, no slot taken.
    pub fn new() -> Session {
        Session::with(Role::Host, [None; MAX_PLAYERS])
    }

    /// Start a session as **host** with the local player id in slot 0 (a solo host — one active slot
    /// until a client joins). This is the `Net.StartServer` state.
    pub fn host(local_player: u32) -> Session {
        Session::with(Role::Host, [Some(local_player), None])
    }

    /// Start a session as **client** — slot 0 is the remote host, slot 1 the local player. This is the
    /// post-join `Net.ConnectToServer` state (a client is never alone; the host it joined fills slot 0).
    pub fn client(host_player: u32, local_player: u32) -> Session {
        Session::with(Role::Client, [Some(host_player), Some(local_player)])
    }

    /// `0x6C8A20` (`eax` = the manager): `+0x158` back to 1, the transport pointer `+0x144` to 0 (`0x6C8A4A`), the server-online
    /// byte `+0xF189` to 0 (`0x6C8B30`), player 2's name cleared, the record count (`+0x1C4`) back to 0 and the [`Lobby`] fields
    /// to zero (`+0xF18A` to 1). The exe's other stores of the reset are to fields the port does not model.
    /// [`TransportFields`] go back to their defaults: in the exe they are behind the pointer the reset nulls.
    pub fn reset(&mut self) {
        self.enabled = true;
        self.connection = None;
        self.server_online = false;
        self.player2_name.clear();
        self.records.clear();
        self.lobby = Lobby::zeroed();
        self.transport = TransportFields::default();
    }

    /// `strncpy(manager + 0xF0E5, name, 0x3F)`, the copy `0x6C97B0` and `0x6CCA60` make: the bytes of `name` up to its NUL,
    /// at most `0x3F` of them.
    pub(crate) fn set_player2_name(&mut self, name: &[u8]) {
        self.player2_name = name.iter().take(0x3F).take_while(|b| **b != 0).map(|b| *b as char).collect();
    }

    /// `0x6C95E0` (`edx` = the manager, the name's address on the stack, `ret 4`): the index of the **last** record whose
    /// NUL-terminated name equals `name` (compared byte by byte up to and including the NUL), or `None`: the exe returns the
    /// record's address, or 0 for none, and for a count of 0 or less. `name` is the bytes before the NUL; the exe reads on
    /// into the next record when a record has no NUL within its [`RECORD_SIZE`] bytes, and a record that runs past the
    /// last one counts as different.
    pub fn find_record(&self, name: &[u8]) -> Option<usize> {
        let name = name.split(|b| *b == 0).next().unwrap_or(&[]);
        let flat = |i: usize| self.records.get(i / RECORD_SIZE).map(|r| r[i % RECORD_SIZE]);
        let mut found = None;
        for r in 0..self.records.len() {
            let start = r * RECORD_SIZE;
            let mut k = 0;
            let same = loop {
                let (a, b) = (flat(start + k), name.get(k).copied().unwrap_or(0));
                match a {
                    Some(a) if a == b && b == 0 => break true,
                    Some(a) if a == b => k += 1,
                    _ => break false,
                }
            };
            if same {
                found = Some(r);
            }
        }
        found
    }

    /// `0x6C8DE0` (vtable `+0x14` of the manager, `ecx` = the manager): `+0x158` is set to 1, then back to 0 when
    /// `net_flag` (`[0x17C0BC0]`) is 0. When it is not 0 and [`net_mode`](Self::net_mode) is 1 the exe goes on to
    /// `0x6C8EE0` and posts the event with type `0x44` through `0x4BDE40`; neither is ported, each is one
    /// `[unported]` line here, and the return value says whether the exe makes those calls.
    pub fn refresh_enabled(&mut self, net_flag: u32) -> bool {
        self.enabled = net_flag != 0;
        let goes_on = net_flag != 0 && self.net_mode == 1;
        if goes_on {
            println!("[unported] 0x006C8EE0 network manager hook run by 0x6C8DE0");
            println!("[unported] 0x004BDE40 post of event 0x44 by 0x6C8DE0");
        }
        goes_on
    }

    /// `0x6C96C0`: `[0xDFBD74]` (`net_enabled`), `+0x158`, and a transport in mode 1 that is up in state 2.
    pub fn connected(&self, net_enabled: bool) -> bool {
        net_enabled && self.net_mode == 1 && self.enabled && self.connection.is_some_and(|c| c.up && c.state == 2)
    }

    /// `0x6C9700`: `+0xF189` when [`connected`](Self::connected), else false.
    pub fn online(&self, net_enabled: bool) -> bool {
        self.connected(net_enabled) && self.server_online
    }

    /// The session role (`Net.IsServer`/`Net.IsClient`).
    pub fn role(&self) -> Role {
        self.role
    }

    /// Whether this peer is the host (`Net.IsServer`).
    pub fn is_host(&self) -> bool {
        self.role == Role::Host
    }

    /// Whether this peer is a client (`Net.IsClient`).
    pub fn is_client(&self) -> bool {
        self.role == Role::Client
    }

    /// The number of active slots — the `FUN_006cdac0` player count (0..[`MAX_PLAYERS`]).
    pub fn player_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }

    /// The player id in each occupied slot, in slot order.
    pub fn players(&self) -> impl Iterator<Item = u32> + '_ {
        self.slots.iter().filter_map(|s| *s)
    }

    /// A client joins — occupy the first free slot with `player`. Returns the slot index, or `None` if
    /// the session is already at the max-2 cap or the player is already present (the gate never seats a
    /// third peer). Faithful to the max-2 active-slot ceiling.
    pub fn join(&mut self, player: u32) -> Option<usize> {
        if self.slots.contains(&Some(player)) {
            return None;
        }
        let idx = self.slots.iter().position(|s| s.is_none())?;
        self.slots[idx] = Some(player);
        Some(idx)
    }

    /// A player leaves — free its slot. Returns whether the player was present.
    pub fn leave(&mut self, player: u32) -> bool {
        if let Some(slot) = self.slots.iter_mut().find(|s| **s == Some(player)) {
            *slot = None;
            true
        } else {
            false
        }
    }
}

/// One argument of a call a manager method makes into code the port does not have. The values are what the exe passes: a
/// register or stack word, or a pointer described by what it points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetArg<'a> {
    /// A register or stack word.
    Word(u32),
    /// The manager's address.
    Manager,
    /// The transport object (`[manager+0x144]`).
    Transport,
    /// The address `offset` bytes into the object at `[transport+0x3C]`.
    Inner(u32),
    /// A pointer to bytes the callee reads (the bytes up to a NUL, or the record's length).
    Bytes(&'a [u8]),
    /// A pointer to a record the method builds on its stack: `(byte offset, width, value)`; the other bytes are not written.
    Record(&'a [(u32, u8, u32)]),
}

/// The game outside the manager: the globals and the code the lobby methods reach. The port has none of it, so a caller
/// supplies it; every call a method makes is one `[unported] 0x<target>` of the exe, in the exe's order.
pub trait NetHost {
    /// Read `size` (1 or 4) bytes at `addr`.
    fn load(&mut self, addr: u32, size: u8) -> u32;
    /// Store a dword at `addr`.
    fn store(&mut self, addr: u32, value: u32);
    /// Store a byte at `addr`. As written here it rewrites the dword holding it through [`load`](Self::load) and
    /// [`store`](Self::store).
    fn store_byte(&mut self, addr: u32, value: u8) {
        let base = addr & !3;
        let mut word = self.load(base, 4).to_le_bytes();
        word[(addr & 3) as usize] = value;
        self.store(base, u32::from_le_bytes(word));
    }
    /// Call the exe's function at `target` with `args`; the answer is `eax`. Each target has one list, and the order of
    /// `args` is fixed per target, not by one rule: stack words come in argument order (the last pushed first), and a
    /// register argument stands before them (`eax`/`ecx`: `0x844B60`, `0x846760`, `0x847550`) or after them
    /// (`esi`/`edi`: `0x61C550`, `0x74BA90`; `edi`: `0x8468F0`; `eax` = the transport, then `edi`: `0x8413C0`). Two differ by
    /// caller: `0x61C550` from `0x6CBC40` gets a sixth value, and the third of `0x841370` is the address `0x1175B38` from
    /// `0x6C98B0` and the string at manager `+0xF8` from `0x6CAF20`.
    fn call(&mut self, target: u32, args: &[NetArg]) -> u32;
}

/// The bytes of the buffer the virtual `+0x28` of the object at `[[0x1176184]+0x24]` fills: two strings, at `+0` and at
/// [`NAME_SECOND`].
pub const NAME_BUFFER_SIZE: usize = 0x30;

/// The offset of the second string in that buffer, the one `0x6C98B0` and `0x6CB3C0` hand to `0x4B8A90`.
pub const NAME_SECOND: usize = 0x20;

/// A [`NetHost`] that can also run a callee which writes into the caller's memory.
pub trait NetHostFill: NetHost {
    /// Call the exe's function at `target` with `ecx` = `object` and the address of `buffer` on the stack, leaving in
    /// `buffer` what the callee writes there. On entry the two strings' first bytes are NUL (`0x6C9A69`, `0x6C9A6E`,
    /// `0x6CB431`, `0x6CB436`). The function the dumps' object has there, `0x6D6B70`, copies `0x1F` bytes of the string at
    /// `0x17C0BCC` to `+0` and `0xF` bytes of the string at `0x1175AB8` to [`NAME_SECOND`] (`strncpy`), then stores a NUL
    /// at `+0x1F` and `+0x2F`.
    fn call_fill(&mut self, target: u32, object: u32, buffer: &mut [u8; NAME_BUFFER_SIZE]);

    /// Call the exe's function at `target` with `args`, a callee that writes state the method or a later one reads, and
    /// leave in the other arguments what it leaves: `connection` and `transport` for the pointer `[manager+0x144]`, its
    /// byte `+9` and dword `+0x1C` and the object at its `+0x3C` (`+8`, `+0x24`, `+0x140`); `records` for the manager's
    /// records (`+0x1C8`, their count at `+0x1C4`).
    ///
    /// The targets: `0x6C8EE0` (`esi` = the manager), which calls `0x8410D0`: that leaves `+9` = 1. `0x6C9640` (`eax` =
    /// the manager), virtualised in this image; its v1.1 counterpart `0x6C97F0` (body `0x29BE000`) zeroes the count and
    /// the `0x100` records. `0x844060`, which stores the dword `[inner+0x140]` (`0x84408B`).
    fn call_writing(
        &mut self,
        target: u32,
        args: &[NetArg],
        connection: &mut Option<Connection>,
        transport: &mut TransportFields,
        records: &mut Vec<[u8; RECORD_SIZE]>,
    );
}

/// The bytes of the buffer `0x636B60` writes a date into (`memset`, `0x6CBDCB`).
pub const DATE_TEXT_SIZE: usize = 0x80;

/// A [`NetHost`] that can also run the callees of `0x6CBC40` whose answers do not fit `eax`.
pub trait NetHostDate: NetHost {
    /// Call the exe's function at `target` with `args` and answer `edx:eax`: `0x96D3A0` (`ecx` = the address of the date
    /// object on the caller's stack that `0x96D1D0` constructed and `0x96D200` set).
    fn call_wide(&mut self, target: u32, args: &[NetArg]) -> u64;
    /// Call the exe's function at `target` with `args` and then the address of `buffer` on the stack, leaving in `buffer`
    /// what it writes there: `0x636B60` (the stack words: the low and the high dword of a time, the address of the
    /// buffer, zeroed before; the caller pops).
    fn call_format(&mut self, target: u32, args: &[NetArg], buffer: &mut [u8; DATE_TEXT_SIZE]);
}

/// `__ftol2` (`0x9EE7B6`): the value truncated to a 64-bit integer; a NaN or a value outside the range gives the integer
/// indefinite `0x8000000000000000`.
fn ftol2(x: f32) -> u64 {
    if x.is_nan() || x >= 9_223_372_036_854_775_808.0 || x < -9_223_372_036_854_775_808.0 {
        0x8000_0000_0000_0000
    } else {
        (x.trunc() as i64) as u64
    }
}

/// The words `fld dword [p]; fstp dword [q]` copy: a signalling NaN comes out quiet (bit 22 set).
fn x87_copy_f32(bits: u32) -> u32 {
    if bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 {
        bits | 0x0040_0000
    } else {
        bits
    }
}

/// `fld dword; fistp qword` with the control word's rounding set to truncation (`or eax,0xC00`): the low dword the exe stores.
/// A NaN or a value outside the 64-bit range gives the integer indefinite `0x8000000000000000`, whose low dword is 0.
fn fistp_trunc_low(x: f32) -> u32 {
    if x.is_nan() || x.abs() >= 9_223_372_036_854_775_808.0 {
        0
    } else {
        (x.trunc() as i64) as u32
    }
}

/// `cvttss2si`: truncation to a 32-bit integer; a NaN or a value outside the range gives `0x80000000`.
fn cvttss2si(x: f32) -> u32 {
    if x.is_nan() || x >= 2_147_483_648.0 || x < -2_147_483_648.0 {
        0x8000_0000
    } else {
        (x.trunc() as i32) as u32
    }
}

/// `strncpy(dst, src, dst.len())` for a byte field: copies up to the NUL (or `n` bytes) and pads with zeros.
pub(crate) fn strncpy_into(dst: &mut [u8], src: &[u8], n: usize) {
    let n = n.min(dst.len());
    let len = src.iter().take(n).take_while(|b| **b != 0).count();
    dst[..len].copy_from_slice(&src[..len]);
    dst[len..n].fill(0);
}

/// The bytes before the first NUL.
pub(crate) fn c_str(b: &[u8]) -> &[u8] {
    b.split(|c| *c == 0).next().unwrap_or(&[])
}

impl Session {
    /// [`connected`](Self::connected) with `[0xDFBD74]` from the host: `[0xDFBD74]` set, `+0x158` set, the transport present,
    /// up and in state 2, with [`net_mode`](Self::net_mode) 1: the guard of `0x6C9E00`, `0x6CA330` and
    /// their neighbours.
    pub(crate) fn ready(&self, host: &mut dyn NetHost) -> bool {
        let net_enabled = host.load(0xDFBD74, 1) & 0xFF != 0;
        self.connected(net_enabled)
    }

    /// The transport is present and its state is not 2, with `[0x17C0BC0]` == 1: the guard of `0x6C9BB0`..`0x6C9D00`.
    fn flagged_not_in_state_2(&self, host: &mut dyn NetHost) -> bool {
        host.load(0x17C0BC0, 4) == 1 && self.connection.is_some_and(|c| c.state != 2)
    }

    /// `0x6C9750` (vtable `0xBCFEB0`+`0x60`, `ret 4`, the stack word unused): with `[0x17C0BC8]` == 1 posts the event `0x50`
    /// through `0x4BDDA0`.
    pub fn post_event_50(&self, host: &mut dyn NetHost) {
        if self.net_mode == 1 {
            host.call(0x4BDDA0, &[NetArg::Record(&[(0, 4, 0x50)])]);
        }
    }

    /// `0x6C9780`: as [`post_event_50`](Self::post_event_50) with the event `0x51`.
    pub fn post_event_51(&self, host: &mut dyn NetHost) {
        if self.net_mode == 1 {
            host.call(0x4BDDA0, &[NetArg::Record(&[(0, 4, 0x51)])]);
        }
    }

    /// `0x6C9DD0` (`ret 4`, the stack word unused): with `[0x17C0BC8]` == 1 stores 0 in `+0x164` and 1 in `+0x15B`.
    pub fn clear_timer(&mut self) {
        if self.net_mode == 1 {
            self.lobby.field_164 = 0;
            self.lobby.flag_15b = 1;
        }
    }

    /// `0x6C9BB0` (`ret 4`; the stack word goes to the callee in `eax`): `[0x17C0BC0]` == 1 with a transport whose state is
    /// not 2: calls `0x848520`.
    pub fn forward_848520(&self, host: &mut dyn NetHost, arg: u32) {
        if self.flagged_not_in_state_2(host) {
            host.call(0x848520, &[NetArg::Word(arg)]);
        }
    }

    /// `0x6C9C10`: as [`forward_848520`](Self::forward_848520), calling `0x8484D0`.
    pub fn forward_8484d0(&self, host: &mut dyn NetHost, arg: u32) {
        if self.flagged_not_in_state_2(host) {
            host.call(0x8484D0, &[NetArg::Word(arg)]);
        }
    }

    /// `0x6C9C40`: as [`forward_848520`](Self::forward_848520), calling `0x847760`.
    pub fn forward_847760(&self, host: &mut dyn NetHost, arg: u32) {
        if self.flagged_not_in_state_2(host) {
            host.call(0x847760, &[NetArg::Word(arg)]);
        }
    }

    /// `0x6C9D00`: as [`forward_848520`](Self::forward_848520), calling `0x848430`.
    pub fn forward_848430(&self, host: &mut dyn NetHost, arg: u32) {
        if self.flagged_not_in_state_2(host) {
            host.call(0x848430, &[NetArg::Word(arg)]);
        }
    }

    /// `0x6C9C70` (`ret 4`, the stack word unused): `[0x17C0BC0]` == 1 and a transport: calls `0x8412E0` with `edi` = the transport.
    pub fn forward_8412e0(&self, host: &mut dyn NetHost) {
        if host.load(0x17C0BC0, 4) == 1 && self.connection.is_some() {
            host.call(0x8412E0, &[NetArg::Transport]);
        }
    }

    /// `0x6C9C90` (`ret 4`, the stack word unused): `[0x17C0BC0]` == 1, a transport in state 2: calls `0x74BA90` with the word
    /// `0xBB0030` on the stack, `esi` = `0x1176460` and `edi` = `0xBD596C`.
    pub fn forward_74ba90(&self, host: &mut dyn NetHost) {
        if host.load(0x17C0BC0, 4) == 1 && self.connection.is_some_and(|c| c.state == 2) {
            host.call(0x74BA90, &[NetArg::Word(0xBB_0030), NetArg::Word(0x117_6460), NetArg::Word(0xBD_596C)]);
        }
    }

    /// `0x6C9CD0` (`ret 4`; the stack word goes to the callee in `edi`): `[0x17C0BC0]` == 1 with a transport whose state is
    /// not 2: calls `0x8482F0` with the address `0xC` bytes into the inner object on the stack.
    pub fn forward_8482f0(&self, host: &mut dyn NetHost, arg: u32) {
        if self.flagged_not_in_state_2(host) {
            host.call(0x8482F0, &[NetArg::Inner(0xC), NetArg::Word(arg)]);
        }
    }

    /// `0x6C9B00` (`ret 4`, the stack word unused; `ecx` = manager + `0x14`): with `[0x17C0BC8]` == 1 and a transport that
    /// is not up, sets `+0x158` and calls `0x6C8EE0` with `esi` = the manager. Then, with the transport up and its state not 2,
    /// sets `+0x159`; when `[inner+8]` is set and the transport's `+0x1C` is not 2 it calls `0x847550` (`ecx` =
    /// `[0x1175A6C]`, `eax` = inner + `0xC`, the word at `0xCF281C + 4 * [[0x1176018]]` on the stack) and sets `+0x1C` to 2.
    /// Then `+0x15C` is 0 and `+0x160` is `[0x17C0DF4]` as a float. `0x6C8EE0` is not ported; what the exe reads of the
    /// transport after it comes back through [`NetHostFill::call_writing`].
    pub fn lobby_tick<H: NetHostFill>(&mut self, host: &mut H) {
        if self.net_mode != 1 {
            return;
        }
        if self.connection.is_some_and(|c| !c.up) {
            self.enabled = true;
            host.call_writing(0x6C8EE0, &[NetArg::Manager], &mut self.connection, &mut self.transport, &mut self.records);
        }
        let Some(c) = self.connection else { return };
        if !c.up || c.state == 2 {
            return;
        }
        self.lobby.flag_159 = 1;
        if self.transport.inner_ready != 0 && self.transport.phase != 2 {
            let table = host.load(0x117_6018, 4);
            let index = host.load(table, 4);
            let text = host.load(0xCF_281C + index.wrapping_mul(4), 4);
            let ecx = host.load(0x117_5A6C, 4);
            host.call(0x847550, &[NetArg::Word(ecx), NetArg::Inner(0xC), NetArg::Word(text)]);
            self.transport.phase = 2;
        }
        self.lobby.flag_15c = 0;
        self.lobby.field_160 = (host.load(0x17C_0DF4, 4) as i32 as f32).to_bits();
    }

    /// `0x6C9E00` (`ret 4`, the stack word unused; `ecx` = manager + `0x14`): [`ready`](Self::ready) (the exe tests the same
    /// chain, with `+0x158` as `+0x144` of its `this`): calls `0x841330` with `esi` = the transport, sets `+0x159` to 0 and,
    /// when `[0x1175C7C]` is not 0 and its `+4` is `0x51BFF7B1`, `+0x15A` to 0.
    pub fn after_sign_in(&mut self, host: &mut dyn NetHost) {
        if !self.ready(host) {
            return;
        }
        host.call(0x841330, &[NetArg::Transport]);
        let p = host.load(0x117_5C7C, 4);
        self.lobby.flag_159 = 0;
        if p != 0 && host.load(p.wrapping_add(4), 4) == 0x51BF_F7B1 {
            self.lobby.flag_15a = 0;
        }
    }

    /// `0x6C97B0` (`ret 4`, `ecx` = manager + `0x14`, `name` = the stack word): with `[0x17C0BC8]` == 1. When the net flag
    /// `[0xDFBD74]`, `+0x158`, the transport, its up flag and state 2 do not all hold, posts the event `{0x14, 2}` through
    /// `0x4BDDA0` and returns. Otherwise, when `[inner+8]` is set and the inner state is 2, sets the transport's `+0x1C` to 0xB and
    /// calls `0x844B60` (`eax` = inner + `0x38`, the name on the stack); then copies at most `0x3F` bytes of the name to
    /// `+0xF0E5` (`strncpy`), calls `0x615680` (nine stack words, the string `0xBCFCD0` = "connectingToGame") and, when it
    /// answers non-zero, stores 0 in `[0x1175FE4]`; `+0x164` is the constant at `0xB977CC` (`0x41700000`, 15.0).
    pub fn join_by_name(&mut self, host: &mut dyn NetHost, name: &[u8]) {
        if self.net_mode != 1 {
            return;
        }
        if !self.ready(host) {
            host.call(0x4BDDA0, &[NetArg::Record(&[(0, 4, 0x14), (8, 4, 2)])]);
            return;
        }
        if self.transport.inner_ready != 0 {
            self.transport.phase = 0xB;
            host.call(0x844B60, &[NetArg::Inner(0x38), NetArg::Bytes(c_str(name))]);
        }
        self.set_player2_name(name);
        let answer = host.call(
            0x615680,
            &[
                NetArg::Word(0x9631_E560),
                NetArg::Word(0x7960_550B),
                NetArg::Word(0),
                NetArg::Word(0),
                NetArg::Word(0),
                NetArg::Word(0xBC_FCD0),
                NetArg::Word(1),
                NetArg::Word(0),
                NetArg::Word(0),
            ],
        );
        if answer & 0xFF != 0 {
            host.store(0x117_5FE4, 0);
        }
        self.lobby.field_164 = 15.0_f32.to_bits();
    }

    /// `0x6C98B0` (`ret 4`, `ecx` = manager + `0x14`, `record` = the stack word, `0xCC` bytes: the host's name at `+0x40`,
    /// a second string at `+0x80`, a byte at `+0xC5`): with `[0x17C0BC8]` == 1 copies the record to `+0x78`.
    ///
    /// [`ready`](Self::ready): calls `0x841370` with the record, the record `+ 0x40`, `0x1175B38`, the bytes
    /// `[[0x1176054]+0x61]`, `[[0x1176054]+0xB5]` and `record+0xC5`, then `cl` = whether the bytes `[0x17C0DE8]` and
    /// `[0xDF67F4]` are both set, `dl` = the byte `[0xDFC365]` and `esi` = the transport. It copies the two strings into
    /// [`Lobby::block_d9c8`] (`strncpy`, `0x3F` bytes) at `+0` and `+0x40`, fills `+0x80..+0x98` from the same bytes and
    /// `[[0x1176054]+0x2C]`, `+0x30`, `+0x28`, asks `0x615680` with `0xBCFCE4` (storing `0x23` in `[0x1175FE4]` on a
    /// non-zero answer) and sets `+0x164` to the constant at `0xB977CC` (15.0).
    ///
    /// Otherwise, with no object at `[[0x1176184]+0x24]`, calls `0x4B8A90` with `eax` = `record+0x80`, `edx` =
    /// `record+0x40` and 2. With one: a transport that is not up gets `0x6C8EE0` (`esi` = the manager); then `0x6CCB00`
    /// (`eax` = the object, the transport, 2) and, when it answers non-zero, the object's virtual `+0x28`, which fills a
    /// buffer ([`NetHostFill::call_fill`]), and `0x4B8A90` with `eax` and `edx` both the buffer's second string and 2.
    pub fn host_game<H: NetHostFill>(&mut self, host: &mut H, record: &[u8; 0xCC]) {
        if self.net_mode != 1 {
            return;
        }
        self.lobby.record_78 = *record;
        if !self.ready(host) {
            let holder = host.load(0x117_6184, 4);
            let object = host.load(holder.wrapping_add(0x24), 4);
            if object != 0 {
                if self.connection.is_some_and(|c| !c.up) {
                    host.call_writing(0x6C8EE0, &[NetArg::Manager], &mut self.connection, &mut self.transport, &mut self.records);
                }
                let transport = if self.connection.is_some() { NetArg::Transport } else { NetArg::Word(0) };
                if host.call(0x6CCB00, &[NetArg::Word(object), transport, NetArg::Word(2)]) & 0xFF == 0 {
                    return;
                }
                let vtable = host.load(object, 4);
                let function = host.load(vtable.wrapping_add(0x28), 4);
                let mut names = [0; NAME_BUFFER_SIZE];
                host.call_fill(function, object, &mut names);
                let second = c_str(&names[NAME_SECOND..]);
                host.call(0x4B8A90, &[NetArg::Bytes(second), NetArg::Bytes(second), NetArg::Word(2)]);
            } else {
                host.call(0x4B8A90, &[NetArg::Bytes(c_str(&record[0x80..])), NetArg::Bytes(c_str(&record[0x40..])), NetArg::Word(2)]);
            }
            return;
        }
        let flag = host.load(0x17C_0DE8, 1) & 0xFF != 0 && host.load(0xDF_67F4, 1) & 0xFF != 0;
        let byte_c365 = host.load(0xDF_C365, 1) & 0xFF;
        let game = host.load(0x117_6054, 4);
        let byte_61 = host.load(game.wrapping_add(0x61), 1) & 0xFF;
        let byte_b5 = host.load(game.wrapping_add(0xB5), 1) & 0xFF;
        host.call(
            0x841370,
            &[
                NetArg::Bytes(record),
                NetArg::Bytes(c_str(&record[0x40..])),
                NetArg::Word(0x117_5B38),
                NetArg::Word(byte_61),
                NetArg::Word(byte_b5),
                NetArg::Word(u32::from(record[0xC5])),
                NetArg::Word(u32::from(flag)),
                NetArg::Word(byte_c365),
                NetArg::Transport,
            ],
        );
        strncpy_into(&mut self.lobby.block_d9c8[..0x3F], &record[0x40..], 0x3F);
        strncpy_into(&mut self.lobby.block_d9c8[0x40..0x7F], &record[0x80..], 0x3F);
        // the two bytes are read through the pointer of before the call (`esi`, `edi`), the three dwords through
        // `[0x1176054]` loaded again (`0x6C99B1`)
        let byte_61_after = host.load(game.wrapping_add(0x61), 1) & 0xFF;
        let byte_b5_after = host.load(game.wrapping_add(0xB5), 1) & 0xFF;
        let game_after = host.load(0x117_6054, 4);
        let words = [
            (0x80, byte_61_after),
            (0x84, byte_b5_after),
            (0x8C, host.load(game_after.wrapping_add(0x2C), 4)),
            (0x90, host.load(game_after.wrapping_add(0x30), 4)),
            (0x94, host.load(game_after.wrapping_add(0x28), 4)),
        ];
        for (at, value) in words {
            self.lobby.block_d9c8[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        self.lobby.block_d9c8[0x88] = byte_c365 as u8;
        self.lobby.block_d9c8[0x89] = record[0xC5];
        let answer = host.call(
            0x615680,
            &[
                NetArg::Word(0x9631_E560),
                NetArg::Word(0x9A4B_CEDE),
                NetArg::Word(0),
                NetArg::Word(0),
                NetArg::Word(0),
                NetArg::Word(0xBC_FCE4),
                NetArg::Word(1),
                NetArg::Word(0),
                NetArg::Word(0),
            ],
        );
        if answer & 0xFF != 0 {
            host.store(0x117_5FE4, 0x23);
        }
        self.lobby.field_164 = 15.0_f32.to_bits();
    }

    /// `0x6CA330` (`ret 4`, `ecx` = manager + `0x14`, `record` = the stack word, at least `0x44` bytes): [`ready`](Self::ready):
    /// calls `0x846440` with the inner object + `0x38`, the record and the float at `record+0x40` copied through the x87.
    /// `0x846440` reaches the rank service's UpdateStats: the leaderboard's statistics, not the game list.
    pub fn forward_846440(&self, host: &mut dyn NetHost, record: &[u8]) {
        if !self.ready(host) {
            return;
        }
        let bits = x87_copy_f32(u32::from_le_bytes([record[0x40], record[0x41], record[0x42], record[0x43]]));
        host.call(0x846440, &[NetArg::Inner(0x38), NetArg::Bytes(record), NetArg::Word(bits)]);
    }

    /// `0x6CA390` (`ret 4`, `ecx` = manager + `0x14`): [`ready`](Self::ready): calls `0x846590` with the inner object + `0x38` and `arg`.
    pub fn forward_846590(&self, host: &mut dyn NetHost, arg: u32) {
        if self.ready(host) {
            host.call(0x846590, &[NetArg::Inner(0x38), NetArg::Word(arg)]);
        }
    }

    /// `0x6CA3F0` (`ret 4`, `ecx` = manager + `0x14`): [`ready`](Self::ready): `+0x1BC` = 0, `+0xDA65` cleared (`0x1680` bytes),
    /// calls `0x846760` with the inner object + `0x38`, `arg` and 1.
    ///
    /// A method of the leaderboard screen, not of the game list: `0x846760` asks the rank service (GetRankedStats).
    pub fn leaderboard_ranked_stats(&mut self, host: &mut dyn NetHost, arg: u32) {
        if !self.ready(host) {
            return;
        }
        self.lobby.field_1bc = 0;
        self.lobby.block_da65.fill(0);
        host.call(0x846760, &[NetArg::Inner(0x38), NetArg::Word(arg), NetArg::Word(1)]);
    }

    /// `0x6CA470` (`ret 4`, `ecx` = manager + `0x14`, `name` = the stack word): [`ready`](Self::ready): `+0x1BC` = 0, `+0xDA65`
    /// cleared, `strncpy(+0x178, name, 0x40)`, `+0x1B8` = 0, `+0x170` = 2, calls `0x846760` with the inner object + `0x38`, the name
    /// and 0; then `0x609940([0x1175FB0])` and, when its answer is not 0 and its `+0x1E8` is 3, `0x61C550` (`esi` = the answer,
    /// `edi` = `0xBCFD80`, three zero words).
    ///
    /// A method of the leaderboard screen, not of the game list: `0x846760` asks the rank service (GetRankedStats).
    pub fn leaderboard_ranked_stats_by_name(&mut self, host: &mut dyn NetHost, name: &[u8]) {
        if !self.ready(host) {
            return;
        }
        self.lobby.field_1bc = 0;
        self.lobby.block_da65.fill(0);
        strncpy_into(&mut self.lobby.name_178, name, 0x40);
        self.lobby.field_1b8 = 0;
        self.lobby.field_170 = 2;
        host.call(0x846760, &[NetArg::Inner(0x38), NetArg::Bytes(c_str(name)), NetArg::Word(0)]);
        Session::shell_please_wait(host, 0xBC_FD80);
    }

    /// `0x609940([0x1175FB0])` and, when its answer is not 0 and the dword at its `+0x1E8` is 3, `0x61C550` (`esi` = the answer,
    /// `edi` = `method`, three zero stack words): invokes `pleaseWaitStart` (`0xBCFD80`, the tail of `0x6CA470`, `0x6CA560`
    /// and `0x6CA640`) or `pleaseWaitStop` (`0xBCFE38`, `0x6CBE80`) on the shell movie.
    fn shell_please_wait(host: &mut dyn NetHost, method: u32) {
        let world = host.load(0x117_5FB0, 4);
        let p = host.call(0x609940, &[NetArg::Word(world)]);
        if p != 0 && host.load(p.wrapping_add(0x1E8), 4) == 3 {
            host.call(0x61C550, &[NetArg::Word(0), NetArg::Word(0), NetArg::Word(0), NetArg::Word(p), NetArg::Word(method)]);
        }
    }

    /// `0x6CA560` (`ret 4`, `ecx` = manager + `0x14`, `arg` = the stack word): [`ready`](Self::ready): `+0x1BC` = 0, `+0xDA65`
    /// cleared, `+0x1B8` = 0, `+0x170` = 0, `+0x174` = 1, calls `0x8468F0` with the inner object + `0x38`, `arg`, `0x1E` and
    /// `edi` = 1; then as `0x6CA470` ends.
    ///
    /// A method of the leaderboard screen, not of the game list: `0x8468F0` asks the rank service (GetTopN).
    pub fn leaderboard_top(&mut self, host: &mut dyn NetHost, arg: u32) {
        if !self.ready(host) {
            return;
        }
        self.lobby.field_1bc = 0;
        self.lobby.block_da65.fill(0);
        self.lobby.field_1b8 = 0;
        self.lobby.field_170 = 0;
        self.lobby.field_174 = 1;
        host.call(0x8468F0, &[NetArg::Inner(0x38), NetArg::Word(arg), NetArg::Word(0x1E), NetArg::Word(1)]);
        Session::shell_please_wait(host, 0xBC_FD80);
    }

    /// `0x6CA640` (`ret 4`, `ecx` = manager + `0x14`, the stack word unused): [`ready`](Self::ready): `+0x1BC` = 0, `+0xDA65`
    /// cleared, `+0x1B8` = 0, `+0x170` = 1, `+0x174` = 1; then as `0x6CA470` ends.
    pub fn lobby_select_local(&mut self, host: &mut dyn NetHost) {
        if !self.ready(host) {
            return;
        }
        self.lobby.field_1bc = 0;
        self.lobby.block_da65.fill(0);
        self.lobby.field_1b8 = 0;
        self.lobby.field_170 = 1;
        self.lobby.field_174 = 1;
        Session::shell_please_wait(host, 0xBC_FD80);
    }

    /// The call of a virtual method of the object at `object`: its vtable word at `+0`, the function at `vtable + slot`, called with
    /// `ecx` = `object` and no stack word.
    pub(crate) fn call_virtual(host: &mut dyn NetHost, object: u32, slot: u32) -> u32 {
        let vtable = host.load(object, 4);
        let function = host.load(vtable.wrapping_add(slot), 4);
        host.call(function, &[NetArg::Word(object)])
    }

    /// `0x6C9BE0` (`ret 4`, the stack word unused, `ecx` = manager + `0x14`): `[0x17C0BC0]` == 1, a transport whose state is not 2:
    /// `0x96DAD0` answers an object whose vtable slot `+0x3C` is called with `ecx` = the object.
    pub fn call_sdk_slot_3c(&self, host: &mut dyn NetHost) {
        if self.flagged_not_in_state_2(host) {
            let object = host.call(0x96DAD0, &[]);
            Session::call_virtual(host, object, 0x3C);
        }
    }

    /// `0x6CA2A0` (`ret 4`, `ecx` = manager + `0x14`, `first` = the dword at the stack word's pointer): [`ready`](Self::ready); with
    /// `[inner+8]` set (and the inner state 2, which `ready` holds) `0x96DAC0` answers an object whose vtable slot `+0x40` is
    /// called and, when it answers non-zero, `0x846D00` gets (`first`, 1). `+0xF125` = 1 at the end.
    pub fn lobby_flag_sync(&mut self, host: &mut dyn NetHost, first: u32) {
        if !self.ready(host) {
            return;
        }
        if self.transport.inner_ready != 0 {
            let object = host.call(0x96DAC0, &[]);
            if Session::call_virtual(host, object, 0x40) != 0 {
                host.call(0x846D00, &[NetArg::Word(first), NetArg::Word(1)]);
            }
        }
        self.lobby.field_f125 = 1;
    }

    /// The question box `0x615680` with the nine stack words the quick-match and opti-match methods push (`text` is the address of
    /// the string); its answer is `AL`.
    pub(crate) fn ask(host: &mut dyn NetHost, a: u32, b: u32, text: u32, c: u32) -> bool {
        host.call(0x615680, &[NetArg::Word(a), NetArg::Word(b), NetArg::Word(1), NetArg::Word(c), NetArg::Word(0), NetArg::Word(text), NetArg::Word(1), NetArg::Word(0), NetArg::Word(0)])
            & 0xFF
            != 0
    }

    /// `0x6C9E70` (`ret 4`, the stack word unused, `ecx` = manager + `0x14`): with `[0x17C0BC8]` != 1 asks `0x615680` the question
    /// with the string `0xBCFD10` and, on a non-zero answer, stores `0x22` in `[0x1175FE4]`. With the mode 1 and the guard of
    /// `0x6C97B0` failing (`[0xDFBD74]`, `+0x158`, the transport, up, state 2) it asks with `0xBCFD2C` and stores `0x1A`. Otherwise
    /// it calls `0x6C9640` (`eax` = the manager) and, with `[inner+8]` set and the inner state 2, sets the transport's `+0x1C` to 8
    /// and calls `0x844F60` (`eax` = inner + `0x38`).
    pub fn quick_match<H: NetHostFill>(&mut self, host: &mut H) {
        if self.net_mode != 1 {
            if Session::ask(host, 0xBF65_8231, 0x8CB3_EF6B, 0xBC_FD10, 0x4C75_712E) {
                host.store(0x117_5FE4, 0x22);
            }
            return;
        }
        if !self.ready(host) {
            if Session::ask(host, 0x1A7C_4871, 0x62CD_398D, 0xBC_FD2C, 0x4C75_712E) {
                host.store(0x117_5FE4, 0x1A);
            }
            return;
        }
        host.call_writing(0x6C9640, &[NetArg::Manager], &mut self.connection, &mut self.transport, &mut self.records);
        // the exe reads the transport again after `0x6C9640` and tests the inner state (`0x6C9F37`)
        if self.transport.inner_ready != 0 && self.connection.is_some_and(|c| c.state == 2) {
            self.transport.phase = 8;
            host.call(0x844F60, &[NetArg::Inner(0x38)]);
        }
    }

    /// `0x6C9F50` (`ret 4`, `ecx` = manager + `0x14`; `params` = the bytes the stack word points to, at least `0x84`, and
    /// `params_at` that address: a contract's name at `+0x40`, a dword at `+0x80`): the opti-match request.
    ///
    /// With `[0x17C0BC8]` != 1 asks `0x615680` with `0xBCFD48` and stores `0x22` in `[0x1175FE4]` on a non-zero answer;
    /// with the guard of `0x6C97B0` failing, `0xBCFD64` and `0x1A`. Otherwise calls `0x6C9640` (`eax` = the manager) and
    /// builds up to two `0x14`-byte records `{key, value count, 1, values, selected}` on its stack:
    /// - when the name equals one of the `0x31` strings the table at `0xD02188` points to (8 bytes an entry), `{1, 0x31,
    ///   1, the 0x31 string pointers, the address of a word holding params_at + 0x40}`;
    /// - when the dword at `+0x80` is 1 or 2, `{5, 2, 1, 0xD02310, the address of a word holding 0xBB2B78 (for 1) or
    ///   0xBB1574 (for 2)}`.
    ///
    /// With `[inner+8]` set and the inner state 2 it sets the transport's `+0x1C` to 9 and `[inner+0xE8]` to 1, calls
    /// `0x844060` (`esi` = inner + `0xEC`; the stack words are the record count and the records' address), then the virtual
    /// `+0x54` of the object the virtual `+0x3C` of `0x96DAC0`'s object answers, with the dword `[inner+0x140]`.
    ///
    /// The host gets `0x844060`'s arguments as `Inner(0xEC)`, the count, and for each record a `Record` of its dwords
    /// (`+0xC` only when it is the table `0xD02310`), then `Bytes` of the name record's values, then the word `selected`
    /// points to. The exe also has `0x6B5560` clear `0x20D` bytes of its stack that nothing reads.
    pub fn optimatch_search<H: NetHostFill>(&mut self, host: &mut H, params_at: u32, params: &[u8]) {
        if self.net_mode != 1 {
            if Session::ask(host, 0xBF65_8231, 0x8CB3_EF6B, 0xBC_FD48, 0x4C75_712E) {
                host.store(0x117_5FE4, 0x22);
            }
            return;
        }
        if !self.ready(host) {
            if Session::ask(host, 0x1A7C_4871, 0x62CD_398D, 0xBC_FD64, 0x4C75_712E) {
                host.store(0x117_5FE4, 0x1A);
            }
            return;
        }
        host.call_writing(0x6C9640, &[NetArg::Manager], &mut self.connection, &mut self.transport, &mut self.records);
        let name = c_str(&params[0x40..]);
        let mut known = false;
        let mut values = Vec::with_capacity(0x31 * 4);
        for k in 0..0x31 {
            let text = host.load(0xD0_2188 + 8 * k, 4);
            values.extend_from_slice(&text.to_le_bytes());
            known |= Session::string_is(host, text, name);
        }
        let selected = match u32::from_le_bytes([params[0x80], params[0x81], params[0x82], params[0x83]]) {
            1 => Some(0xBB_2B78),
            2 => Some(0xBB_1574),
            _ => None,
        };
        // the exe reads the transport again after `0x6C9640` (`0x6CA13C`)
        if self.transport.inner_ready == 0 || !self.connection.is_some_and(|c| c.state == 2) {
            return;
        }
        self.transport.phase = 9;
        self.transport.field_e8 = 1;
        let named = [(0, 4, 1), (4, 4, 0x31), (8, 4, 1)];
        let moded = [(0, 4, 5), (4, 4, 2), (8, 4, 1), (0xC, 4, 0xD0_2310)];
        let count = u32::from(known) + u32::from(selected.is_some());
        let mut args = vec![NetArg::Inner(0xEC), NetArg::Word(count)];
        if known {
            args.extend([NetArg::Record(&named), NetArg::Bytes(&values), NetArg::Word(params_at.wrapping_add(0x40))]);
        }
        if let Some(selected) = selected {
            args.extend([NetArg::Record(&moded), NetArg::Word(selected)]);
        }
        host.call_writing(0x844060, &args, &mut self.connection, &mut self.transport, &mut self.records);
        let object = host.call(0x96DAC0, &[]);
        let next = Session::call_virtual(host, object, 0x3C);
        let vtable = host.load(next, 4);
        let function = host.load(vtable.wrapping_add(0x54), 4);
        host.call(function, &[NetArg::Word(next), NetArg::Word(self.transport.field_140)]);
    }

    /// Whether the NUL-terminated string at `at` equals `name`, read a byte at a time and only as far as the first
    /// difference, as the compare loops of `0x6C9F50` do.
    fn string_is(host: &mut dyn NetHost, at: u32, name: &[u8]) -> bool {
        let mut k = 0;
        loop {
            let a = host.load(at.wrapping_add(k as u32), 1) as u8;
            if a != name.get(k).copied().unwrap_or(0) {
                return false;
            }
            if a == 0 {
                return true;
            }
            k += 1;
        }
    }

    /// `0x6CA1A0` (`ret 4`, the stack word unused, `ecx` = manager + `0x14`): [`ready`](Self::ready) (the exe tests
    /// `[0xDFBD74]` and `[0x17C0BC8]` first). With `[inner+8]` set and the inner state 2: the transport's `+0x1C` = 4,
    /// `[inner+0xE8]` = 0, and the virtual slot `+0x58` of the object the virtual slot `+0x3C` of `0x96DAC0`'s object
    /// answers. Then: posts the event hash `0x51BFF7B1` through `0x4BDD10`, clears the byte `+0xD` and the dword `+0x10` of
    /// the object `[0x1175FB0]`, sets the flag byte of every player but the last (see `set_player_flags`), and copies the byte
    /// `[0x1175BFF]` to `[[0x117634C]+4]`.
    pub fn start_optimatch(&mut self, host: &mut dyn NetHost) {
        if !self.ready(host) {
            return;
        }
        if self.transport.inner_ready != 0 && self.connection.is_some_and(|c| c.state == 2) {
            self.transport.phase = 4;
            self.transport.field_e8 = 0;
            let object = host.call(0x96DAC0, &[]);
            let next = Session::call_virtual(host, object, 0x3C);
            Session::call_virtual(host, next, 0x58);
        }
        Session::post_hash_event(host, 0x51BF_F7B1);
        let ui = host.load(0x117_5FB0, 4);
        host.store_byte(ui.wrapping_add(0xD), 0);
        host.store(ui.wrapping_add(0x10), 0);
        Session::set_player_flags(host, 1);
        Session::copy_byte_to_117634c(host, 0x117_5BFF);
    }

    /// `0x4BDD10` (`esi` = the event): posts the event whose hash is `hash` and whose words at `+8` and `+0xC` are 0.
    fn post_hash_event(host: &mut dyn NetHost, hash: u32) {
        host.call(0x4BDD10, &[NetArg::Record(&[(0, 4, hash), (8, 4, 0), (0xC, 4, 0)])]);
    }

    /// The loop of `0x6CA1A0`, `0x6CB5E0` and `0x6CB800`: with `p` = `[0xDFC2F8]` and `n` the word at `p+0x2B90`, when `n` is
    /// more than 1, writes `value` to the byte `p + 0xEBC + 0xE80 * k` for `k` below `n - 1`.
    fn set_player_flags(host: &mut dyn NetHost, value: u8) {
        let players = host.load(0xDF_C2F8, 4);
        let count = host.load(players.wrapping_add(0x2B90), 4) & 0xFFFF;
        for k in 0..count.saturating_sub(1) {
            host.store_byte(players.wrapping_add(0xEBC + 0xE80 * k), value);
        }
    }

    /// `[[0x117634C]+4]` = the byte at `from`.
    fn copy_byte_to_117634c(host: &mut dyn NetHost, from: u32) {
        let value = host.load(from, 1) as u8;
        let object = host.load(0x117_634C, 4);
        host.store_byte(object.wrapping_add(4), value);
    }

    /// The shell event `{EventType = name}` of `0x6CB5E0` and `0x6CB800`: a 12-byte node from `0x84AC20` is zeroed and, unless
    /// the allocation fails, filled by `0x60D420(node, "EventType", name)` and handed to the UI object `[0x1175FB0]`. With
    /// its byte `+4` set it is queued by `0x60D570` (`esi` = the list `+0x5C`) when `open` is false and the byte `+0xC` is
    /// clear and the list's count `+8` is at most `0x40` (signed), or when `open` is true and `0x60EB20` (`esi` = `+0x64`)
    /// answers 0 (when it answers non-zero the node is left). Otherwise `0x60D530` empties it and `0x84ACD0` frees it.
    fn post_shell_event(host: &mut dyn NetHost, name: u32, open: bool) {
        let node = host.call(0x84AC20, &[NetArg::Word(0), NetArg::Word(0), NetArg::Word(0xC), NetArg::Word(1)]);
        if node == 0 {
            return;
        }
        for k in 0..3 {
            host.store(node.wrapping_add(4 * k), 0);
        }
        host.call(0x60D420, &[NetArg::Word(node), NetArg::Word(0xBA_D37C), NetArg::Word(name)]);
        let ui = host.load(0x117_5FB0, 4);
        if host.load(ui.wrapping_add(4), 1) & 0xFF != 0 {
            if open {
                let other = host.load(ui.wrapping_add(0x64), 4);
                if host.call(0x60EB20, &[NetArg::Word(other)]) & 0xFF == 0 {
                    let list = host.load(ui.wrapping_add(0x5C), 4);
                    host.call(0x60D570, &[NetArg::Word(node), NetArg::Word(list)]);
                }
                return;
            }
            if host.load(ui.wrapping_add(0xC), 1) & 0xFF == 0 {
                let list = host.load(ui.wrapping_add(0x5C), 4);
                if host.load(list.wrapping_add(8), 4) as i32 <= 0x40 {
                    host.call(0x60D570, &[NetArg::Word(node), NetArg::Word(list)]);
                    return;
                }
            }
        }
        host.call(0x60D530, &[NetArg::Word(node)]);
        host.call(0x84ACD0, &[NetArg::Word(node)]);
    }

    /// `0x6CB5E0` (`ret 4`, `ecx` = manager + `0x18`; the stack word points to the result: a byte `joined` and the dword
    /// `reason` at `+4`): calls `0x6158C0`.
    ///
    /// With `joined` set: the shell event `CloseShell`; `0x6CCB00` (`eax` = `[[0x1176184]+0x24]`, the transport, 1) and,
    /// when it answers 0, the event `{0x14, 2}`; then the event hash `0x38929BF7`.
    ///
    /// Otherwise: player 2's name cleared, the shell event `OpenShell`, the UI object's `+0xD` and `+0x10` cleared, the
    /// player flags set, `[0x1175BFF]` copied to `[[0x117634C]+4]`, and the question box `0xBBC38C`
    /// ("errorCouldNotJoinGame") with the text `reason` picks; a non-zero answer stores `0x1D` in `[0x1175FE4]`.
    pub fn join_finished(&mut self, host: &mut dyn NetHost, joined: u8, reason: u32) {
        host.call(0x6158C0, &[]);
        if joined != 0 {
            Session::post_shell_event(host, 0xBA_D410, false);
            let holder = host.load(0x117_6184, 4);
            let object = host.load(holder.wrapping_add(0x24), 4);
            let transport = if self.connection.is_some() { NetArg::Transport } else { NetArg::Word(0) };
            if host.call(0x6CCB00, &[NetArg::Word(object), transport, NetArg::Word(1)]) & 0xFF == 0 {
                host.call(0x4BDDA0, &[NetArg::Record(&[(0, 4, 0x14), (8, 4, 2)])]);
            }
            Session::post_hash_event(host, 0x3892_9BF7);
            return;
        }
        self.player2_name.clear();
        Session::post_shell_event(host, 0xBC_FCC4, true);
        let ui = host.load(0x117_5FB0, 4);
        host.store_byte(ui.wrapping_add(0xD), 0);
        host.store(ui.wrapping_add(0x10), 0);
        Session::set_player_flags(host, 1);
        Session::copy_byte_to_117634c(host, 0x117_5BFF);
        // the jump table at 0x6CB7DC
        let text = match reason {
            0 => 0x8FBD_C017,
            2 => 0xDCB5_6BC0,
            4 => 0x0F6B_9295,
            5 => 0x2683_CE19,
            _ => 0xE0F5_D1DC,
        };
        if Session::ask(host, 0x1A7C_4871, text, 0xBB_C38C, 0x4C75_712E) {
            host.store(0x117_5FE4, 0x1D);
        }
    }

    /// `0x6CB3C0` (`ret 4`, `ecx` = manager + `0x18`, `created` = the byte the stack word points to): the server creation
    /// result. With `+0x15B` == 1 it only clears `+0x15B` and stores `created != 0` in `+0xF189`.
    ///
    /// Created: `+0xF189` = 1; `0x6CCB00` (`eax` = `[[0x1176184]+0x24]`, the transport, 2), returning when it answers 0; the
    /// object's virtual `+0x28`, which fills a buffer ([`NetHostFill::call_fill`]); the UI object's `+0xD` = 1 and `+0x10`
    /// = 5; the player flags cleared; `[0x1175BFE]` copied to `[[0x117634C]+4]`; `0x4B8A90` with `eax` and `edx` both the
    /// buffer's second string and 2; `+0x15A` = 1.
    ///
    /// Not created: `+0xF189` = 0, the shell event `OpenShell`, the UI object's `+0xD` and `+0x10` cleared, the player flags
    /// set, `[0x1175BFF]` copied to `[[0x117634C]+4]`, and the question box `0xBCFDF8` ("serverCreationErrorPlayOffline");
    /// a non-zero answer stores `0x21` in `[0x1175FE4]`.
    ///
    /// Then, with `[0xDFBD8A]` set, `_snprintf`s `"[0x%08x]"` (`0xBB8734`) with `0x939E7E5D` (created) or `0xD3AED42A` (not)
    /// and hands the text to `0x60A120`.
    pub fn server_created<H: NetHostFill>(&mut self, host: &mut H, created: u8) {
        if self.lobby.flag_15b == 1 {
            self.lobby.flag_15b = 0;
            self.server_online = created != 0;
            return;
        }
        let id: u32 = if created != 0 {
            self.server_online = true;
            let holder = host.load(0x117_6184, 4);
            let object = host.load(holder.wrapping_add(0x24), 4);
            let transport = if self.connection.is_some() { NetArg::Transport } else { NetArg::Word(0) };
            if host.call(0x6CCB00, &[NetArg::Word(object), transport, NetArg::Word(2)]) & 0xFF == 0 {
                return;
            }
            let vtable = host.load(object, 4);
            let function = host.load(vtable.wrapping_add(0x28), 4);
            let mut names = [0; NAME_BUFFER_SIZE];
            host.call_fill(function, object, &mut names);
            let ui = host.load(0x117_5FB0, 4);
            host.store_byte(ui.wrapping_add(0xD), 1);
            host.store(ui.wrapping_add(0x10), 5);
            Session::set_player_flags(host, 0);
            Session::copy_byte_to_117634c(host, 0x117_5BFE);
            let second = c_str(&names[NAME_SECOND..]);
            host.call(0x4B8A90, &[NetArg::Bytes(second), NetArg::Bytes(second), NetArg::Word(2)]);
            self.lobby.flag_15a = 1;
            0x939E_7E5D
        } else {
            self.server_online = false;
            Session::post_shell_event(host, 0xBC_FCC4, true);
            let ui = host.load(0x117_5FB0, 4);
            host.store_byte(ui.wrapping_add(0xD), 0);
            host.store(ui.wrapping_add(0x10), 0);
            Session::set_player_flags(host, 1);
            Session::copy_byte_to_117634c(host, 0x117_5BFF);
            let answer = host.call(
                0x615680,
                &[
                    NetArg::Word(0x1A7C_4871),
                    NetArg::Word(0x64D5_A911),
                    NetArg::Word(2),
                    NetArg::Word(0x509C_9C59),
                    NetArg::Word(0x9B31_BCE0),
                    NetArg::Word(0xBC_FDF8),
                    NetArg::Word(1),
                    NetArg::Word(0),
                    NetArg::Word(0),
                ],
            );
            if answer & 0xFF != 0 {
                host.store(0x117_5FE4, 0x21);
            }
            0xD3AE_D42A
        };
        if host.load(0xDF_BD8A, 1) & 0xFF != 0 {
            host.call(0x60A120, &[NetArg::Bytes(format!("[0x{id:08x}]").as_bytes())]);
        }
    }

    /// `0x6CB800` (`ret 4`; the stack word points to the result: bytes `done` and `failed`): nothing without `done`. With
    /// `failed` the question box `0xBCFE18` ("optimatch"), storing `0x1F` in `[0x1175FE4]` on a non-zero answer. Otherwise
    /// the shell event `CloseShell`, the event hash `0x72558BE0`, the UI object's byte `+0xD` = 1 and `+0x10` = 5, the player
    /// flags cleared and `[0x1175BFE]` copied to `[[0x117634C]+4]`.
    pub fn optimatch_result(host: &mut dyn NetHost, done: u8, failed: u8) {
        if done == 0 {
            return;
        }
        if failed != 0 {
            Session::ask_optimatch(host);
            return;
        }
        Session::post_shell_event(host, 0xBA_D410, false);
        Session::post_hash_event(host, 0x7255_8BE0);
        let ui = host.load(0x117_5FB0, 4);
        host.store_byte(ui.wrapping_add(0xD), 1);
        host.store(ui.wrapping_add(0x10), 5);
        Session::set_player_flags(host, 0);
        Session::copy_byte_to_117634c(host, 0x117_5BFE);
    }

    /// The question box of `0x6CB800` and `0x6CB930`.
    fn ask_optimatch(host: &mut dyn NetHost) {
        if Session::ask(host, 0x5227_54D6, 0x14AB_1EB9, 0xBC_FE18, 0x4C75_712E) {
            host.store(0x117_5FE4, 0x1F);
        }
    }

    /// `0x6CB930` (`ret 4`; `row` = the stack word, the address `row_at` of at least `0x98` bytes): when the first byte is 0,
    /// the question box of [`optimatch_result`](Self::optimatch_result). Otherwise, with a shell movie from
    /// `0x609940([0x1175FB0])` whose `+0x1E8` is 3, invokes `AddOptimatchResult` (`0xBBC4F4`) with eight values: the string
    /// at `row`, the signed dwords at `+0x40`, `+0x44`, `+0x48`, `+0x8C`, `+0x90`, the string at `+0x4C`, the dword `+0x94`.
    pub fn add_optimatch_row(host: &mut dyn NetHost, row_at: u32, row: &[u8]) {
        if row[0] == 0 {
            Session::ask_optimatch(host);
            return;
        }
        let Some(movie) = shell_movie(host) else { return };
        let number = |at: usize| f64::from(i32::from_le_bytes([row[at], row[at + 1], row[at + 2], row[at + 3]]));
        let mut list = vec![(0, 4, 4), (8, 4, row_at)];
        for (i, at) in [0x40, 0x44, 0x48, 0x8C, 0x90].into_iter().enumerate() {
            push_number(&mut list, 0x10 * (i as u32 + 1), number(at));
        }
        list.extend([(0x60, 4, 4), (0x68, 4, row_at.wrapping_add(0x4C))]);
        push_number(&mut list, 0x70, number(0x94));
        invoke(host, movie, 0xBB_C4F4, &list, 8);
    }

    /// `0x6CA6F0` (`ret 4`, `ecx` = manager + `0x14`, `arg` = the stack word): the guard of
    /// [`request_leaderboard_page`](Self::request_leaderboard_page). The step is `0x1E` when `+0x174` is over `0x1E` (signed)
    /// and `+0x174 - 1` otherwise, and nothing happens when that is 0 or less. `+0x174` drops by the step. When `+0x1B8` is
    /// not less than `+0x174 + 0x5A` (signed), invokes `removeLeaderboardEntries` with `+0x174 + 0x5A` and
    /// `+0x1B8 - +0x174 - 0x59` and sets `+0x1B8` to `+0x174 + 0x59`. Then `+0x1BC` = 1, `0x8468F0` with the inner object
    /// + `0x38`, `arg`, the step and `edi` = `+0x174`, and `pleaseWaitStart`.
    pub fn request_leaderboard_previous(&mut self, host: &mut dyn NetHost, arg: u32) {
        if !self.ready(host) || !matches!(self.lobby.field_170, 0 | 2) {
            return;
        }
        let Some(movie) = shell_movie(host) else { return };
        if self.lobby.field_1bc != 0 {
            return;
        }
        let mut step = 0x1E_u32;
        if self.lobby.field_174 as i32 <= 0x1E {
            step = self.lobby.field_174.wrapping_sub(1);
            if step as i32 <= 0 {
                return;
            }
        }
        self.lobby.field_174 = self.lobby.field_174.wrapping_sub(step);
        let (first, last) = (self.lobby.field_174, self.lobby.field_1b8);
        if last as i32 >= first.wrapping_add(0x5A) as i32 {
            let numbers = [first.wrapping_add(0x5A) as i32, last.wrapping_sub(first).wrapping_sub(0x59) as i32];
            let mut list = Vec::new();
            for (i, n) in numbers.into_iter().enumerate() {
                push_number(&mut list, 0x10 * i as u32, f64::from(n));
            }
            invoke(host, movie, 0xBC_FD90, &list, 2);
            self.lobby.field_1b8 = self.lobby.field_174.wrapping_add(0x59);
        }
        self.lobby.field_1bc = 1;
        let edi = self.lobby.field_174;
        host.call(0x8468F0, &[NetArg::Inner(0x38), NetArg::Word(arg), NetArg::Word(step), NetArg::Word(edi)]);
        invoke(host, movie, 0xBC_FD80, &[], 0);
    }

    /// `0x6CBA70` (`ret 4`, `ecx` = manager + `0x18`): `+0xF189` = 0 and the event `{4}` posted through `0x4BDE40`.
    pub fn server_offline(&mut self, host: &mut dyn NetHost) {
        self.server_online = false;
        host.call(0x4BDE40, &[NetArg::Record(&[(0, 4, 4)])]);
    }

    /// `0x6CBAA0` (`ret 4`, `ecx` = manager + `0x18`, `kind` = the dword at the stack word's pointer): with `[0xDFBD77]` set,
    /// `+0xDA64` = 1 and `0x615580` is called with `esi` = 0 and `edi` = 1 for a kind of 5 or 6, else 2.
    pub fn lobby_result(&mut self, host: &mut dyn NetHost, kind: u32) {
        if host.load(0xDFBD77, 1) & 0xFF == 0 {
            return;
        }
        self.lobby.field_da64 = 1;
        let edi = if kind == 5 || kind == 6 { 1 } else { 2 };
        host.call(0x615580, &[NetArg::Word(0), NetArg::Word(edi)]);
    }

    /// `0x6CBAE0` (`ret 4`, `ecx` = manager + `0x18`, `row` = the stack word's pointer: a dword `a`, a float `b` at `+4`, three bytes
    /// at `+8`; at least 11 bytes): `+0x168` = `a`, `+0x16C` = `b` truncated (x87 `fistp`, low dword). With a name in `+0x178`
    /// (first byte not 0): `b` equal to `[0xB9B690]` (0.0) sets `+0x174` = 1 and calls `0x8468F0` (the rank service's GetTopN,
    /// for the leaderboard screen) with inner + `0x38`, the name, `0x1E` and `edi` = 1 (
    /// the exe reads the transport without a test, the port skips the call without one), otherwise `+0x174` = 1 for `a` < 0xF and
    /// `a` - 0xF otherwise; then the name is cleared (`memset`, 0x40). Without a name: the three bytes equal to "BC\0"
    /// (`0xBBD158`) and `b` not 0.0 give `[[0x1176054]+0x3594]` = 1000000000 and `[[0x1176054]+0x3590]` = `b`, or `[0xBEAA2C]` (-0.0) - `b` for a
    /// positive `b`, truncated (`cvttss2si`); any other row gives `[..+0x3590]` = 0xFFFFFFFF and `[..+0x3594]` = `b` truncated (`fistp`).
    pub fn leaderboard_player_row(&mut self, host: &mut dyn NetHost, row: &[u8]) {
        let a = u32::from_le_bytes([row[0], row[1], row[2], row[3]]);
        let b = f32::from_bits(u32::from_le_bytes([row[4], row[5], row[6], row[7]]));
        self.lobby.field_168 = a;
        self.lobby.field_16c = fistp_trunc_low(b);
        if self.lobby.name_178[0] != 0 {
            if b == 0.0 {
                self.lobby.field_174 = 1;
                if self.connection.is_some() {
                    let name = self.lobby.name_178;
                    host.call(0x8468F0, &[NetArg::Inner(0x38), NetArg::Bytes(c_str(&name)), NetArg::Word(0x1E), NetArg::Word(1)]);
                }
            } else {
                self.lobby.field_174 = if (a as i32) < 0xF { 1 } else { a.wrapping_sub(0xF) };
            }
            self.lobby.name_178 = [0; 0x40];
            return;
        }
        let globals = host.load(0x117_6054, 4);
        if row[8..11] == *b"BC\0" && b != 0.0 {
            host.store(globals.wrapping_add(0x3594), 1_000_000_000);
            let v = if b > 0.0 { -0.0_f32 - b } else { b };
            host.store(globals.wrapping_add(0x3590), cvttss2si(v));
        } else {
            host.store(globals.wrapping_add(0x3590), 0xFFFF_FFFF);
            host.store(globals.wrapping_add(0x3594), fistp_trunc_low(b));
        }
    }

    /// `0x6CBC40` (`ret 4`, `ecx` = manager + `0x18`; `row` = the bytes the stack word points to and `row_at` that address:
    /// a signed dword `index`, a signed dword `rank` at `+4`, a float at `+8`, the player's name at `+0xC`): a
    /// leaderboard row arrived.
    ///
    /// Nothing when the name is empty, or equals one of the `0x5A` names of `0x40` bytes at `+0xDA65`. Otherwise
    /// `strncpy(0x3F)` puts it in entry `index % 0x5A` (`idiv`; a negative remainder makes the exe write before the array,
    /// and the port leaves that copy out), and `+0x1B8` takes `rank` when `rank` is greater. Then, with a shell movie from
    /// `0x609940([0x1175FB0])` whose `+0x1E8` is 3, it invokes `0xBCFE24` with five values: the number `rank`, the string
    /// at `row_at + 0xC`, the number of the float, a boolean and a string. The boolean is true with `+0x1BC` 0 and
    /// `rank == +0x174` (when `+0x170` is 0) or `rank == +0x168` (when it is 2), else false; for another `+0x170` the
    /// value's type stays 0 (the array's constructor `0x6CEA50`) and it has no value.
    ///
    /// The last string is a date: with `t` the float, `-0.0 - t` when it is above 0, the time is `0x96D3A0`'s answer for
    /// the date object `0x96D1D0` constructs and `0x96D200` sets (stack words 6, `0x17`, `0x7D8`, 0, 0, 0), plus
    /// `__ftol2` of minus that; `0x636B60` writes it as text into the buffer. The host gets the invoke's list with the
    /// buffer's address left out, and the buffer's string as a sixth argument after the method.
    pub fn add_leaderboard_row<H: NetHostDate>(&mut self, host: &mut H, row_at: u32, row: &[u8]) {
        let name = &row[0xC..];
        if name.first().copied().unwrap_or(0) == 0 {
            return;
        }
        let name = c_str(name);
        let listed = (0..0x5A).any(|i| {
            let mut entry = self.lobby.block_da65[0x40 * i..].iter().copied();
            name.iter().copied().chain([0]).all(|b| entry.next() == Some(b))
        });
        if listed {
            return;
        }
        let number = |at: usize| i32::from_le_bytes([row[at], row[at + 1], row[at + 2], row[at + 3]]);
        let (index, rank) = (number(0), number(4));
        if let Ok(slot) = usize::try_from(index % 0x5A) {
            strncpy_into(&mut self.lobby.block_da65[0x40 * slot..0x40 * slot + 0x3F], name, 0x3F);
        }
        if rank > self.lobby.field_1b8 as i32 {
            self.lobby.field_1b8 = rank as u32;
        }
        let Some(movie) = shell_movie(host) else { return };
        let score = f32::from_bits(number(8) as u32);
        let mine = match self.lobby.field_170 {
            0 => Some(rank as u32 == self.lobby.field_174 && self.lobby.field_1bc == 0),
            2 => Some(rank as u32 == self.lobby.field_168 && self.lobby.field_1bc == 0),
            _ => None,
        };
        let time = if score > 0.0 { -0.0_f32 - score } else { score };
        host.call(0x96D1D0, &[]);
        host.call(0x96D200, &[NetArg::Word(6), NetArg::Word(0x17), NetArg::Word(0x7D8), NetArg::Word(0), NetArg::Word(0), NetArg::Word(0)]);
        let base = host.call_wide(0x96D3A0, &[]);
        let time = base.wrapping_add(ftol2(-time));
        let mut text = [0; DATE_TEXT_SIZE];
        host.call_format(0x636B60, &[NetArg::Word(time as u32), NetArg::Word((time >> 32) as u32)], &mut text);
        let mut list = Vec::new();
        push_number(&mut list, 0, f64::from(rank));
        list.extend([(0x10, 4, 4), (0x18, 4, row_at.wrapping_add(0xC))]);
        push_number(&mut list, 0x20, f64::from(score));
        match mine {
            Some(mine) => list.extend([(0x30, 4, 2), (0x38, 1, u32::from(mine))]),
            None => list.push((0x30, 4, 0)),
        }
        list.push((0x40, 4, 4));
        host.call(
            0x61C550,
            &[
                NetArg::Record(&list),
                NetArg::Word(5),
                NetArg::Word(0),
                NetArg::Word(movie),
                NetArg::Word(0xBC_FE24),
                NetArg::Bytes(c_str(&text)),
            ],
        );
    }

    /// `0x6CBE80` (`ret 4`, `ecx` = manager + `0x18`): `+0x1BC` = 0; `0x609940([0x1175FB0])` and, when the answer is not 0 and its
    /// `+0x1E8` is 3, `0x61C550` (`esi` = the answer, `edi` = `0xBCFE38`, three zero words).
    pub fn lobby_clear_selection(&mut self, host: &mut dyn NetHost) {
        self.lobby.field_1bc = 0;
        Session::shell_please_wait(host, 0xBC_FE38);
    }

    /// `0x6CBEC0` (`ret 8`, `ecx` = manager + `0x1C`; `pad` = the first stack word, `words` = the two dwords the second
    /// points to): with [`net_mode`](Self::net_mode) 1 and `pad` equal to `[0x1175A6C]`. With the byte `[0x17C0BBF]` clear
    /// asks `0x615680` with `0xBB81CC`, stores `0x18` in `[0x1175FE4]` on a non-zero answer and returns.
    ///
    /// Otherwise an inner state other than 2 posts the event `{0x14, 1}` through `0x4BDDA0`. Then, when the byte
    /// `[[0x1175CDC]+0x61]` is set and the byte `[0x1175FDC]` is not, or the dword at `[0x1175C7C]+4` is `0x7D0B162C`,
    /// hands the two words to `0x841490` (`ecx` = the transport) and returns. When that dword is `0xB8CB300C` it builds a
    /// shell event: a 12-byte node from `0x8445B0`, zeroed when there is one; `0x60D4C0(node, 0xBAD3D0)` answers an entry
    /// whose `+0x94` gets `[0xD1E50C]` as a float and `+0x30` 1; `0x60D420(node, 0xBAD37C, 0xBAD3B0)`; the node is queued
    /// by `0x60D570` when the UI object `[0x1175FB0]` has `+4` set, `+0xC` clear and at most `0x40` (signed) in the list
    /// at `+0x5C`, else emptied by `0x60D530` and freed by `0x84ACD0` when there is one.
    ///
    /// Last, `words` go to `+0xF140` and `+0xF144` and `0x615580` is called with `esi` = 0 and `edi` = 4. The exe reads
    /// the transport without a test; the port leaves out what needs it when there is none.
    pub fn controller_input(&mut self, host: &mut dyn NetHost, pad: u32, words: [u32; 2]) {
        if self.net_mode != 1 || host.load(0x117_5A6C, 4) != pad {
            return;
        }
        if host.load(0x17C_0BBF, 1) & 0xFF == 0 {
            if Session::ask(host, 0x1A7C_4871, 0x3F5F_875E, 0xBB_81CC, 0x4C75_712E) {
                host.store(0x117_5FE4, 0x18);
            }
            return;
        }
        if self.connection.is_some_and(|c| c.state != 2) {
            host.call(0x4BDDA0, &[NetArg::Record(&[(0, 4, 0x14), (8, 4, 1)])]);
        }
        let flags = host.load(0x117_5CDC, 4);
        let flagged = host.load(flags.wrapping_add(0x61), 1) & 0xFF != 0 && host.load(0x117_5FDC, 1) & 0xFF == 0;
        // `None`: the words go to the transport without the screen's hash being read
        let screen = if flagged {
            None
        } else {
            let screen = host.load(0x117_5C7C, 4);
            Some(if screen == 0 { 0 } else { host.load(screen.wrapping_add(4), 4) })
        };
        match screen {
            None | Some(0x7D0B_162C) => {
                if self.connection.is_some() {
                    host.call(0x841490, &[NetArg::Transport, NetArg::Word(words[0]), NetArg::Word(words[1])]);
                }
                return;
            }
            Some(0xB8CB_300C) => Session::post_pad_event(host),
            Some(_) => {}
        }
        self.lobby.field_f140 = words[0];
        self.lobby.field_f144 = words[1];
        host.call(0x615580, &[NetArg::Word(0), NetArg::Word(4)]);
    }

    /// The shell event of `0x6CBEC0` (`0x6CBFB3..0x6CC048`), see [`controller_input`](Self::controller_input).
    fn post_pad_event(host: &mut dyn NetHost) {
        let node = host.call(0x8445B0, &[NetArg::Word(0xC)]);
        if node != 0 {
            for k in 0..3 {
                host.store(node.wrapping_add(4 * k), 0);
            }
        }
        let number = host.load(0xD1_E50C, 4) as i32 as f32;
        let entry = host.call(0x60D4C0, &[NetArg::Word(node), NetArg::Word(0xBA_D3D0)]);
        host.store(entry.wrapping_add(0x94), number.to_bits());
        host.store(entry.wrapping_add(0x30), 1);
        host.call(0x60D420, &[NetArg::Word(node), NetArg::Word(0xBA_D37C), NetArg::Word(0xBA_D3B0)]);
        let ui = host.load(0x117_5FB0, 4);
        if host.load(ui.wrapping_add(4), 1) & 0xFF != 0 && host.load(ui.wrapping_add(0xC), 1) & 0xFF == 0 {
            let list = host.load(ui.wrapping_add(0x5C), 4);
            if host.load(list.wrapping_add(8), 4) as i32 <= 0x40 {
                host.call(0x60D570, &[NetArg::Word(node), NetArg::Word(list)]);
                return;
            }
        }
        if node != 0 {
            host.call(0x60D530, &[NetArg::Word(node)]);
            host.call(0x84ACD0, &[NetArg::Word(node)]);
        }
    }

    /// `0x6CC080` (`ret 4`, `ecx` = manager + `0x1C`): when `+0x15C` is not 1 posts the event `{0x56, byte 1 at +8, 0 at +0xC}`
    /// through `0x4BDDA0`; otherwise calls `0x841330` (`esi` = the transport) when there is one and sets `+0x15C` to 0.
    pub fn lobby_ack(&mut self, host: &mut dyn NetHost) {
        if self.lobby.flag_15c != 1 {
            host.call(0x4BDDA0, &[NetArg::Record(&[(0, 4, 0x56), (8, 1, 1), (0xC, 4, 0)])]);
            return;
        }
        if self.connection.is_some() {
            host.call(0x841330, &[NetArg::Transport]);
        }
        self.lobby.flag_15c = 0;
    }

    /// `0x6CC0E0` (`ret 0`, a plain function): posts the event `{0x58}` through `0x4BDDA0`.
    pub fn post_event_58(host: &mut dyn NetHost) {
        host.call(0x4BDDA0, &[NetArg::Record(&[(0, 4, 0x58)])]);
    }

    /// `0x6CC110` (`ret 4`, a plain function): posts the event `{0x56, byte 0 at +8, `arg` at +0xC}` through `0x4BDDA0`.
    pub fn post_event_56(host: &mut dyn NetHost, arg: u32) {
        host.call(0x4BDDA0, &[NetArg::Record(&[(0, 4, 0x56), (8, 1, 0), (0xC, 4, arg)])]);
    }
}

/// The **host gate** — the local-vs-wire replicate predicate, modeled faithfully (§2, AI code map
/// §2.2). A locally-posted action becomes a wire message **only** when this peer is the host *and*
/// there is a client to send to. `DirectAction` local-posts, then replicates *if hosting*
/// (`FUN_0056aa70`); the player-count gate (`FUN_006cdac0`, max 2) supplies the "is there a peer"
/// half — a solo host (player_count 1) has no client, so it does not marshal to the wire.
///
/// `is_host` = `Net.IsServer`; `player_count` = active slots (0..2). Replicate iff host with ≥ 2
/// active slots — the second slot being the client mirror.
pub fn should_replicate(is_host: bool, player_count: usize) -> bool {
    is_host && player_count > 1 && player_count <= MAX_PLAYERS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_starts_solo_then_seats_one_client() {
        let mut s = Session::host(0x1000);
        assert!(s.is_host());
        assert_eq!(s.player_count(), 1, "solo host = one active slot");
        assert_eq!(s.join(0x2000), Some(1));
        assert_eq!(s.player_count(), 2);
    }

    #[test]
    fn slot_table_caps_at_two() {
        let mut s = Session::host(1);
        assert_eq!(s.join(2), Some(1));
        assert_eq!(s.join(3), None, "no third slot — max 2");
        assert_eq!(s.player_count(), MAX_PLAYERS);
    }

    #[test]
    fn join_is_idempotent_per_player() {
        let mut s = Session::host(1);
        assert_eq!(s.join(2), Some(1));
        assert_eq!(s.join(2), None, "same player is not seated twice");
    }

    #[test]
    fn leave_frees_a_slot_for_a_new_join() {
        let mut s = Session::host(1);
        s.join(2);
        assert!(s.leave(2));
        assert!(!s.leave(2), "leaving twice reports absent");
        assert_eq!(s.player_count(), 1);
        assert_eq!(s.join(3), Some(1), "freed slot is reusable");
    }

    #[test]
    fn client_session_is_never_alone() {
        let s = Session::client(0x1000, 0x2000);
        assert!(s.is_client());
        assert_eq!(s.player_count(), 2);
        assert_eq!(s.players().collect::<Vec<_>>(), vec![0x1000, 0x2000]);
    }

    #[test]
    fn the_network_manager_is_enabled_with_no_player_two_and_is_online_only_through_a_transport_in_state_2() {
        let mut s = Session::new();
        assert!(s.enabled);
        assert_eq!(s.player2_name, "");
        assert_eq!(s.player_count(), 0);
        assert!(!s.online(true), "no transport");
        s.server_online = true;
        s.connection = Some(Connection { up: true, state: 0 });
        assert!(!s.online(true), "the captures' transport: up, state 0");
        s.connection = Some(Connection { up: true, state: 2 });
        assert!(s.online(true));
        assert!(!s.online(false));
        s.net_mode = 0;
        assert!(!s.online(true));
        s.net_mode = 1;
        s.enabled = false;
        s.player2_name = "x".into();
        assert!(!s.online(true));
        s.reset();
        assert!(s.enabled);
        assert_eq!(s.player2_name, "");
    }

    #[test]
    fn should_replicate_truth_table() {
        // host with a client → wire
        assert!(should_replicate(true, 2));
        // solo host → no peer → local only
        assert!(!should_replicate(true, 1));
        // client never replicates (never authoritative)
        assert!(!should_replicate(false, 2));
        assert!(!should_replicate(false, 1));
        // never beyond max-2
        assert!(!should_replicate(true, 3));
    }
}
