//! The game's lobby class: vtable `0xBE3030`, singleton `[0x117645C]`, constructor `0x8448C0` (exe
//! `0x8445D0..0x847760`). It starts the online services (`0x8445D0`, `0x8446C0`), fills the game record (Mission,
//! Character, AcceptType, FriendlyFire, IsDLC, Money, Duration), handles joins and leaves, and sends the stats and
//! entitlement requests, all through EA's lobby SDK.
//!
//! The object is `0x200` bytes (`0x840FB0` allocates it); [`Lobby`] holds those bytes and `addr`, the address the object
//! has in the process, which the exe stores into its own fields and passes as `&field` arguments. Every call the exe makes
//! into EA's SDK (a method through a vtable, or a plain function of `0x96BD60..0x9C9770`) goes through [`LobbySdk`]: the SDK
//! is not ported, so the port's work is which call is made, in which order, with which arguments.

/// Size of the lobby object (`0x840FB0`: `FUN_0084ac20(0x200, 1)`).
pub const LOBBY_SIZE: usize = 0x200;

/// An SDK object: its address in the process.
pub type Handle = u32;

/// `FUN_0096DAC0` / `FUN_0096DAD0`: the two accessors of the FESL core (`[0xE74EC0]`).
pub const SDK_CORE: u32 = 0x0096_DAC0;
pub const SDK_CORE_ALT: u32 = 0x0096_DAD0;

/// What the exe's lobby methods call into EA's lobby SDK for.
pub trait LobbySdk {
    /// `call [[object]+slot]` with `object` in `ecx` and `args` pushed (the first argument nearest the return address).
    /// Returns `eax`.
    fn vcall(&mut self, object: Handle, slot: u32, args: &[u32]) -> u32;
    /// A function of the exe the port does not have, called with `args` pushed in order (a `thiscall` puts the object first).
    /// Returns `eax`.
    fn ext(&mut self, address: u32, args: &[u32]) -> u32;
    /// As [`LobbySdk::vcall`], where the argument at `buf_at` is a pointer to `buf` (a block the caller built on its stack).
    fn vcall_buf(&mut self, object: Handle, slot: u32, args: &[u32], buf_at: usize, buf: &[u8]) -> u32;
    /// As [`LobbySdk::vcall_buf`], where the callee writes into `buf`. `None`: this SDK does not answer it.
    fn vcall_fill(&mut self, _object: Handle, _slot: u32, _args: &[u32], _buf_at: usize, _buf: &mut [u8]) -> Option<u32> {
        None
    }
}

/// The keys of the game record's attributes, the pointers at `[0xCE8E9C..0xCE8EC8]` (read only in the exe): `"Map"`,
/// `"Mission"`, `"Character"`, `"AcceptType"`, `"UseVoice"`, `"FriendlyFire"`, `"IsDLC"`, `"DlcMapId"`, `"Money"`, `"Oil"`,
/// `"Duration"`.
pub const ATTRIBUTE_KEYS: [u32; 11] = [
    0x00BE_2C58,
    0x00BE_2C50,
    0x00BE_2C44,
    0x00BE_2C38,
    0x00BE_2C2C,
    0x00BD_599C,
    0x00BE_2C24,
    0x00BE_2C18,
    0x00BE_2C10,
    0x00BD_1BE0,
    0x00BB_4BB8,
];

/// The extent of the object at `lobby+0x128` that the lobby writes (up to `+0x30C`).
pub const LOBBY_RECORD_SIZE: usize = 0x30C;

/// The object at `lobby+0x128`: the game record the lobby hands to the SDK.
pub struct LobbyRecord {
    pub addr: u32,
    pub bytes: [u8; LOBBY_RECORD_SIZE],
}

impl LobbyRecord {
    fn set_u32(&mut self, off: usize, v: u32) {
        self.bytes[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }
}

/// The arguments of `0x844BF0` in the exe's stack order.
#[derive(Clone, Copy, Debug)]
pub struct CreateGame {
    /// The first argument, handed to `0x9745C0`.
    pub a1: u32,
    pub map: u32,
    pub mission: u32,
    pub character: u32,
    /// 3 clears the record's byte `+0x302`.
    pub accept_type: u32,
    pub friendly_fire: u32,
    pub use_voice: u32,
    pub is_dlc: u32,
}

/// The arguments of `0x844DF0`: `edi` (`accept_type`) and the eight stack words.
#[derive(Clone, Copy, Debug)]
pub struct UpdateGame {
    pub map: u32,
    pub mission: u32,
    pub character: u32,
    pub accept_type: u32,
    pub friendly_fire: u32,
    pub is_dlc: u32,
    pub money: u32,
    pub oil: u32,
    pub duration: u32,
}

/// The core's slot `0x40` object's slot `0x44` object, taking the core anew.
fn current_game(sdk: &mut dyn LobbySdk) -> u32 {
    let core = sdk.ext(SDK_CORE, &[]);
    let a = sdk.vcall(core, 0x40, &[]);
    sdk.vcall(a, 0x44, &[])
}

/// `0x8445B0`, the callback `0x8445D0` registers with `0x97E4F0` (first argument).
pub const CALLBACK_8445B0: u32 = 0x0084_45B0;
/// `0x605F40`, the callback `0x8445D0` registers with `0x97E4F0` (second argument).
pub const CALLBACK_605F40: u32 = 0x0060_5F40;
/// `0xB927E8` `"15727"`, `0xB927F0` `"1.0"`, `0xB927F4` `"mercs2-pc"`: what `0x8446C0` hands `0x983460`, with the port `0x4916`.
pub const STR_B927E8: u32 = 0x00B9_27E8;
pub const STR_B927F0: u32 = 0x00B9_27F0;
pub const STR_B927F4: u32 = 0x00B9_27F4;
pub const FESL_PORT: u32 = 0x4916;
/// The component creators `0x8446C0` calls after the manager (`thiscall`, `ecx` = `[manager]` slot `0x30`): the first only
/// when its flag is set.
pub const COMPONENT_CREATORS: [u32; 7] = [0x0097_5470, 0x0097_54E0, 0x0097_5400, 0x0097_5550, 0x0097_5240, 0x0097_52B0, 0x0097_5340];
/// `0x9C3720`, the callback in the request block `0x847450` builds.
pub const REQUEST_CALLBACK: u32 = 0x009C_3720;

/// `0x847450` (`ecx` = the SDK object, `eax` = `user`, stack: `arg1`, `arg2`): sends a request through the object's slot 8
/// with a 0x18-byte block `{callback 0x9C3720, user, arg2, 0, 0, 0}`, the first stack argument, the block, 0 and the timeout
/// `0x2710` (ten seconds).
pub fn send_request(sdk: &mut dyn LobbySdk, object: Handle, user: u32, arg1: u32, arg2: u32) -> u32 {
    let mut block = [0u8; 0x18];
    block[0..4].copy_from_slice(&REQUEST_CALLBACK.to_le_bytes());
    block[4..8].copy_from_slice(&user.to_le_bytes());
    block[8..12].copy_from_slice(&arg2.to_le_bytes());
    sdk.vcall_buf(object, 8, &[arg1, 0, 0, 0x2710], 1, &block)
}

/// `0x845720` (stack: the object): formats the debug text `"You are number %i in a wait queue of %i\n"` from the object's
/// slot `0x08` and slot `0x0C` answers (`sprintf` into a local buffer that nothing reads) and returns it.
pub fn wait_queue_text(sdk: &mut dyn LobbySdk, object: Handle) -> String {
    let queue = sdk.vcall(object, 0x0C, &[]) as i32;
    let number = sdk.vcall(object, 0x08, &[]) as i32;
    format!("You are number {number} in a wait queue of {queue}\n")
}

/// The slots the eight peer-address getters `0x8460C0`, `0x846130`, `0x8461A0`, `0x846210`, `0x846280`, `0x8462F0`,
/// `0x846360`, `0x8463D0` (stack: `arg`) call on the peer's address object, in that order.
pub const PEER_ADDRESS_SLOTS: [u32; 8] = [0x04, 0x08, 0x0C, 0x10, 0x14, 0x18, 0x1C, 0x20];

/// The body the eight peer-address getters share (`0x8460C0..0x8463D0`, each differing in `slot` only): takes the FESL core,
/// its slot `0x40` object and that one's slot `0x40` object S (`0` when there is none); P = S slot `0x4C` (`arg`) and
/// R = S slot `0x38`; with P non-zero and different from R, N = P slot `0x38` and, when N is non-zero, the result of
/// N's slot `slot`. Every other path returns 0.
pub fn peer_address(sdk: &mut dyn LobbySdk, arg: u32, slot: u32) -> u32 {
    let core = sdk.ext(SDK_CORE, &[]);
    let a = sdk.vcall(core, 0x40, &[]);
    let s = sdk.vcall(a, 0x40, &[]);
    if s == 0 {
        return 0;
    }
    let p = sdk.vcall(s, 0x4C, &[arg]);
    if p == 0 {
        return 0;
    }
    let r = sdk.vcall(s, 0x38, &[]);
    if p == r {
        return 0;
    }
    let n = sdk.vcall(p, 0x38, &[]);
    if n == 0 {
        return 0;
    }
    sdk.vcall(n, slot, &[])
}

/// `0x8450D0`: when the FESL core's slot `0x40` object exists, takes the core again, its slot `0x40` object's slot `0x44`
/// object and calls that object's slot `0x84` with 4.
pub fn set_peer_state_4(sdk: &mut dyn LobbySdk) {
    let core = sdk.ext(SDK_CORE, &[]);
    if sdk.vcall(core, 0x40, &[]) == 0 {
        return;
    }
    let core = sdk.ext(SDK_CORE, &[]);
    let a = sdk.vcall(core, 0x40, &[]);
    let b = sdk.vcall(a, 0x44, &[]);
    sdk.vcall(b, 0x84, &[4]);
}

/// `0x846D00` (stack: `arg1`, `arg2`): when the core's slot `0x40` object's slot `0x44` object Q exists and its slot `0x3C`
/// count is above 1 (unsigned), takes S = (the core's slot `0x40` object's slot `0x40` object) slot `0x3C` (`arg1`) and, when S and
/// its slot 4 answer are non-zero, calls slot `0x1C` of S's slot 4 object with `arg2 + 4`.
pub fn forward_address(sdk: &mut dyn LobbySdk, arg1: u32, arg2: u32) {
    let core = sdk.ext(SDK_CORE, &[]);
    let a = sdk.vcall(core, 0x40, &[]);
    let q = sdk.vcall(a, 0x44, &[]);
    if q == 0 || sdk.vcall(q, 0x3C, &[]) <= 1 {
        return;
    }
    let core = sdk.ext(SDK_CORE, &[]);
    let a = sdk.vcall(core, 0x40, &[]);
    let a2 = sdk.vcall(a, 0x40, &[]);
    let s = sdk.vcall(a2, 0x3C, &[arg1]);
    if s == 0 || sdk.vcall(s, 4, &[]) == 0 {
        return;
    }
    let u = sdk.vcall(s, 4, &[]);
    sdk.vcall(u, 0x1C, &[arg2.wrapping_add(4)]);
}

/// `0x846010` (stack: `lobby` (reads its byte `+0x16C`), `a2`, `a3`, `a4`): when the core's slot `0x40` object exists, takes E = (the
/// core's slot `0x40` object's slot `0x40` object) and P = E slot `0x4C` (`a2`); with P non-zero and not E's slot `0x38` answer,
/// returns whether P's slot `0x2C` (`a3`, `a4`, 0, the byte) answered anything but `-1`. Every other path returns false.
pub fn send_to_peer(sdk: &mut dyn LobbySdk, lobby: &Lobby, a2: u32, a3: u32, a4: u32) -> bool {
    let core = sdk.ext(SDK_CORE, &[]);
    if sdk.vcall(core, 0x40, &[]) == 0 {
        return false;
    }
    let core = sdk.ext(SDK_CORE, &[]);
    let a = sdk.vcall(core, 0x40, &[]);
    let e = sdk.vcall(a, 0x40, &[]);
    if e == 0 {
        return false;
    }
    let p = sdk.vcall(e, 0x4C, &[a2]);
    if p == 0 || p == sdk.vcall(e, 0x38, &[]) {
        return false;
    }
    sdk.vcall(p, 0x2C, &[a3, a4, 0, u32::from(lobby.bytes[0x16C])]) != 0xFFFF_FFFF
}

/// `0x844810`: twice takes the FESL core (`0x96DAC0`), its slot `0x48` object and that one's slot `0x28` object; calls slot
/// `0x14` of the object with 6 the first time and slot `0x50` the second; returns `true`.
pub fn core_notify(sdk: &mut dyn LobbySdk) -> bool {
    for (slot, args) in [(0x14u32, &[6u32][..]), (0x50, &[][..])] {
        let core = sdk.ext(SDK_CORE, &[]);
        let a = sdk.vcall(core, 0x48, &[]);
        let b = sdk.vcall(a, 0x28, &[]);
        sdk.vcall(b, slot, args);
    }
    true
}

/// `0x96BCB8`: the import jump to `WS2_32` ordinal 3 (`closesocket`, `[0xB05564]`).
pub const CLOSE_SOCKET: u32 = 0x0096_BCB8;
/// `0x848EA0`: a SecuROM slot (`[0x244F870]`) the lobby calls after it closes the socket.
pub const AFTER_CLOSE_848EA0: u32 = 0x0084_8EA0;

/// The network globals `0x845910` / `0x845960` read and clear.
#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
pub struct SocketGlobals {
    /// `[0x1176458]`: non-zero while the socket is open.
    pub open_1176458: u8,
    /// `[0x1176459]`.
    pub byte_1176459: u8,
    /// `[0xFF44B0]`.
    pub word_ff44b0: u32,
    /// `[0xFF44B8]`.
    pub word_ff44b8: u32,
    /// `[0xCE8E98]`: the socket `closesocket` is given.
    pub socket_ce8e98: u32,
}

/// When `[0x1176458]` is set: clears it, `[0x1176459]`, `[0xFF44B8]` and `[0xFF44B0]`, closes the socket `[0xCE8E98]`
/// and calls `0x848EA0` (the shared head of `0x845910` and `0x845960`).
fn close_socket_if_open(sdk: &mut dyn LobbySdk, g: &mut SocketGlobals) {
    if g.open_1176458 == 0 {
        return;
    }
    g.open_1176458 = 0;
    g.byte_1176459 = 0;
    g.word_ff44b8 = 0;
    g.word_ff44b0 = 0;
    sdk.ext(CLOSE_SOCKET, &[g.socket_ce8e98]);
    sdk.ext(AFTER_CLOSE_848EA0, &[]);
}

/// The lobby object.
pub struct Lobby {
    pub addr: u32,
    pub bytes: [u8; LOBBY_SIZE],
}

/// The globals `0x8448C0` stores.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct LobbyGlobals {
    /// `[0x1176434]`: `this + 0xB4`.
    pub sub_b4: u32,
    /// `[0x117645C]`: `this`, the lobby singleton.
    pub instance: u32,
}

/// The 0x14-byte record `0x844880` initialises.
pub const RECORD14_SIZE: usize = 0x14;

/// `0x844880`: the 0x14-byte record: `+0 = 0`, `+4 = 1`, `+8 = 0`, `+0xC = 0.0f`, `+0x10 = 0`.
pub fn init_record14(r: &mut [u8; RECORD14_SIZE]) {
    r[0x00..0x04].copy_from_slice(&0u32.to_le_bytes());
    r[0x04..0x08].copy_from_slice(&1u32.to_le_bytes());
    r[0x08..0x0C].copy_from_slice(&0u32.to_le_bytes());
    r[0x0C..0x10].copy_from_slice(&0f32.to_le_bytes());
    r[0x10..0x14].copy_from_slice(&0u32.to_le_bytes());
}

/// The vtable `0x844860` stores.
pub const VTABLE_BE2FA0: u32 = 0x00BE_2FA0;
/// The vtable `0x8448A0` stores.
pub const VTABLE_BE2FB8: u32 = 0x00BE_2FB8;

/// `0x844860` / `0x8448A0`: the scalar deleting destructor of a one-word object: stores `vtable` at `+0` and reports
/// whether `flags & 1` asked for the object to be freed (`0x84ACD0`).
pub fn delete_one_word(word: &mut u32, vtable: u32, flags: u32) -> bool {
    *word = vtable;
    flags & 1 != 0
}

impl Lobby {
    pub fn new(addr: u32) -> Lobby {
        Lobby { addr, bytes: [0; LOBBY_SIZE] }
    }

    pub fn u32_at(&self, off: usize) -> u32 {
        u32::from_le_bytes([self.bytes[off], self.bytes[off + 1], self.bytes[off + 2], self.bytes[off + 3]])
    }

    pub fn set_u32(&mut self, off: usize, v: u32) {
        self.bytes[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// `0x8448C0` (`esi` = this): the constructor. Sets the vtable `0xBE3030`, the embedded sub-objects at `+0xB4` and
    /// `+0x124` (vtables `0xBE2BA0`, `0xBE2BE4`, `0xBE2B30`), clears `+0xC8..+0x108` and `+0x12C..+0x16C`, and stores
    /// the two globals.
    pub fn construct(&mut self) -> LobbyGlobals {
        let this = self.addr;
        let sub = this.wrapping_add(0xB4);
        self.set_u32(0, 0x00BE_3030);
        self.set_u32(0xB8, 0x00BE_2B24);
        self.set_u32(0xB4, 0x00BE_2BA0);
        self.set_u32(0xB8, 0x00BE_2BE4);
        self.set_u32(0xC4, 0x00BE_2B30);
        self.set_u32(0xC0, sub.wrapping_add(0x10));
        self.set_u32(0x108, 0);
        self.set_u32(0x110, 0xFFFF_FFFF);
        self.set_u32(0x114, 0);
        self.bytes[0x118] = 0;
        self.bytes[0xC8..0xC8 + 0x40].fill(0);
        self.set_u32(0x124, 0x00BE_2B30);
        self.bytes[0xB0] = 0;
        self.set_u32(4, 0);
        self.bytes[8] = 0;
        self.set_u32(0x10, 0);
        self.set_u32(0x14, 0);
        self.set_u32(0x98, 0);
        self.bytes[0x9C..0xA4].fill(0);
        self.set_u32(0x120, this.wrapping_add(0x124));
        self.set_u32(0xA4, 0);
        self.bytes[0x12C..0x12C + 0x40].fill(0);
        self.bytes[0x16C] = 1;
        self.set_u32(0x170, 0);
        self.set_u32(0x174, 0);
        self.set_u32(0x178, 0);
        self.set_u32(0x17C, 0);
        self.set_u32(0x128, 0);
        LobbyGlobals { sub_b4: sub, instance: this }
    }

    /// `0x8449A0` (`ecx` = this, stack: flags): the scalar deleting destructor. Restores the base vtables
    /// (`+0x124`, `+0xC4` = `0xBE2910`; `+0xB8` = `0xBE2B24`; `+0xB4` = `0xBE2AE0`; `+0` = `0xBE2FB8`) and reports whether
    /// `flags & 1` asked for the object to be freed (`0x84ACD0`).
    pub fn destroy(&mut self, flags: u32) -> bool {
        self.set_u32(0x124, 0x00BE_2910);
        self.set_u32(0xB8, 0x00BE_2BE4);
        self.set_u32(0xC4, 0x00BE_2910);
        self.set_u32(0xB8, 0x00BE_2B24);
        self.set_u32(0xB4, 0x00BE_2AE0);
        self.set_u32(0, 0x00BE_2FB8);
        flags & 1 != 0
    }

    /// `0x8446C0` (`esi` = this, stack: `flag`): starts the FESL service manager: `0x983460("15727", "1.0", "mercs2-pc",
    /// 0x4916, 1)` is stored at `+0`; each component creator of [`COMPONENT_CREATORS`] is called with the manager's slot
    /// `0x30` object (the first only when `flag` is non-zero); ends by calling slot 0 of the manager's slot `0x14` object with 0.
    pub fn start_services(&mut self, sdk: &mut dyn LobbySdk, flag: bool) -> u32 {
        let manager = sdk.ext(0x0098_3460, &[STR_B927E8, STR_B927F0, STR_B927F4, FESL_PORT, 1]);
        self.set_u32(0, manager);
        for (i, creator) in COMPONENT_CREATORS.iter().enumerate() {
            if i == 0 && !flag {
                continue;
            }
            let manager = self.u32_at(0);
            let component = sdk.vcall(manager, 0x30, &[]);
            sdk.ext(*creator, &[component]);
        }
        let manager = self.u32_at(0);
        let last = sdk.vcall(manager, 0x14, &[]);
        sdk.vcall(last, 0, &[0])
    }

    /// `0x8445D0` (`eax` = this, stack: `version`, `flag`): starts the lobby: marks `+0x1BD = 1`, `+0x1BE = 0`, registers the
    /// callbacks `0x8445B0` / `0x605F40` (`0x97E4F0`), `0x97E690`, takes the `0x96D770` object's slot 4 (0, 0), runs
    /// [`Lobby::start_services`] and [`Lobby::setup_sub`], asks `0x984A70([+0])` and, when that answers 0, slot 4 of the
    /// `0x96DAD0` object with `&+0xC`; stores the `0x96DAC0` core at `+0x1B8` (`+8 = 1` when it is non-zero), calls slot `0x18`
    /// of the `0x96DAD0` object, sets the player-name bytes `+0x1BF..+0x1C8` to `"PCPlayer\0"`, writes `"mercs2-pc_ver_<version>"`
    /// (`_snprintf(+0x164, 0x3F, "%s_ver_%d", "mercs2-pc", version)` over a cleared `+0x164..+0x1A4`), sets `+0x1A4 = 1` and returns `+8`.
    pub fn start(&mut self, sdk: &mut dyn LobbySdk, version: u32, flag: bool) -> u8 {
        self.bytes[0x1BD] = 1;
        self.bytes[0x1BE] = 0;
        sdk.ext(0x0097_E4F0, &[CALLBACK_8445B0, CALLBACK_605F40]);
        sdk.ext(0x0097_E690, &[]);
        let o = sdk.ext(0x0096_D770, &[]);
        sdk.vcall(o, 4, &[0, 0]);
        self.start_services(sdk, flag);
        self.setup_sub(sdk);
        let ok = sdk.ext(0x0098_4A70, &[self.u32_at(0)]);
        if ok == 0 {
            let alt = sdk.ext(SDK_CORE_ALT, &[]);
            sdk.vcall(alt, 4, &[self.addr.wrapping_add(0xC)]);
        }
        let core = sdk.ext(SDK_CORE, &[]);
        self.set_u32(0x1B8, core);
        if core != 0 {
            self.bytes[8] = 1;
        }
        let alt = sdk.ext(SDK_CORE_ALT, &[]);
        sdk.vcall(alt, 0x18, &[]);
        self.bytes[0x1BF..0x1C7].copy_from_slice(b"PCPlayer");
        self.bytes[0x1C7] = 0;
        self.bytes[0x164..0x164 + 0x40].fill(0);
        let name = format!("mercs2-pc_ver_{}", version as i32);
        let n = name.len().min(0x3F);
        self.bytes[0x164..0x164 + n].copy_from_slice(&name.as_bytes()[..n]);
        self.bytes[0x1A4] = 1;
        self.bytes[8]
    }

    /// `0x844F60` (`eax` = this): sets `+0xB0 = 1`, calls `0x844000` and calls slot `0x54` of the FESL core's slot `0x3C`
    /// object with the word at `+0x108`.
    pub fn flag_b0_and_notify(&mut self, sdk: &mut dyn LobbySdk) {
        self.bytes[0xB0] = 1;
        sdk.ext(0x0084_4000, &[]);
        let core = sdk.ext(SDK_CORE, &[]);
        let o = sdk.vcall(core, 0x3C, &[]);
        sdk.vcall(o, 0x54, &[self.u32_at(0x108)]);
    }

    /// `0x8459E0` (stack: this): when the core's slot `0x40` object exists: with the second such object, its slot `0x44`
    /// object B and B's slot `0xC4` object D all present, takes D's slot 8 answer (the own id) and, for each non-zero id
    /// at `+0x9C` and `+0xA0` that differs from it, calls D's slot `0xC` with the id; then clears `+0x9C..+0xA8`. A null
    /// first core object returns without clearing.
    pub fn drop_players(&mut self, sdk: &mut dyn LobbySdk) {
        let core = sdk.ext(SDK_CORE, &[]);
        if sdk.vcall(core, 0x40, &[]) == 0 {
            return;
        }
        let core = sdk.ext(SDK_CORE, &[]);
        if sdk.vcall(core, 0x40, &[]) != 0 {
            let core = sdk.ext(SDK_CORE, &[]);
            let a = sdk.vcall(core, 0x40, &[]);
            if sdk.vcall(a, 0x44, &[]) != 0 {
                let d = Self::player_manager(sdk);
                if d != 0 {
                    let d = Self::player_manager(sdk);
                    let own = sdk.vcall(d, 8, &[]);
                    for off in [0x9C, 0xA0] {
                        let id = self.u32_at(off);
                        if id == 0 || id == own {
                            continue;
                        }
                        let d = Self::player_manager(sdk);
                        sdk.vcall(d, 0x0C, &[self.u32_at(off)]);
                    }
                }
            }
        }
        self.bytes[0x9C..0xA8].fill(0);
    }

    /// The chain `0x8459E0` repeats: the core's slot `0x40` object's slot `0x44` object's slot `0xC4` object.
    fn player_manager(sdk: &mut dyn LobbySdk) -> u32 {
        let core = sdk.ext(SDK_CORE, &[]);
        let a = sdk.vcall(core, 0x40, &[]);
        let b = sdk.vcall(a, 0x44, &[]);
        sdk.vcall(b, 0xC4, &[])
    }

    /// `0x845910` (`ecx` = this): slot `0x3C` of the object at `[+0x120]`, the socket close, then [`Lobby::drop_players`].
    pub fn leave(&mut self, sdk: &mut dyn LobbySdk, g: &mut SocketGlobals) {
        sdk.vcall(self.u32_at(0x120), 0x3C, &[]);
        close_socket_if_open(sdk, g);
        self.drop_players(sdk);
    }

    /// `0x845960` (`ecx` = this, stack: one unread word): the socket close, then [`Lobby::drop_players`].
    pub fn leave_after_close(&mut self, sdk: &mut dyn LobbySdk, g: &mut SocketGlobals) {
        close_socket_if_open(sdk, g);
        self.drop_players(sdk);
    }

    /// `0x8459C0` (`ecx` = this, stack: `arg`): slot `0x30` of the object at `[+0x120]` with `arg`, then
    /// [`Lobby::drop_players`].
    pub fn leave_with(&mut self, sdk: &mut dyn LobbySdk, arg: u32) {
        sdk.vcall(self.u32_at(0x120), 0x30, &[arg]);
        self.drop_players(sdk);
    }

    /// `0x844F90` (`eax` = this, `esi` = the record): hands the record `this+0x12C` (`0x9745A0`), calls its `0x96E320`
    /// with `(0, 2)` and `(1, 0)`, sets `+0x2F8 = 4`, `+0x2F4 = 1`, `+0x300 = 0`, `+0x301 = 1`, `+0x304 = 1`, `+0x308 = 0`,
    /// and calls `0x96E450(0)` and `0x96E460(0)`.
    pub fn init_record(&self, sdk: &mut dyn LobbySdk, record: &mut LobbyRecord) {
        let r = record.addr;
        sdk.ext(0x0097_45A0, &[r, self.addr.wrapping_add(0x12C)]);
        sdk.ext(0x0096_E320, &[r, 0, 2]);
        sdk.ext(0x0096_E320, &[r, 1, 0]);
        record.set_u32(0x2F8, 4);
        record.set_u32(0x2F4, 1);
        record.bytes[0x300] = 0;
        record.bytes[0x301] = 1;
        record.set_u32(0x304, 1);
        record.set_u32(0x308, 0);
        sdk.ext(0x0096_E450, &[r, 0]);
        sdk.ext(0x0096_E460, &[r, 0]);
    }

    /// `0x844BF0` (`edi` = this, stack: [`CreateGame`]): marks `+0x11C = 1`, `+0xB0 = 1`, runs [`Lobby::init_record`],
    /// hands the first argument to `0x9745C0`, sets the record's `+0x300 = 0` and `+0x302 = (accept_type != 3)`, sets the
    /// eleven attributes of [`ATTRIBUTE_KEYS`] on the record's `0x96E340` object (the last four zero), clears `+0x308` and,
    /// when the core's slot `0x40` object exists, calls its slot `0x34` with the record.
    pub fn create_game(&mut self, sdk: &mut dyn LobbySdk, record: &mut LobbyRecord, game: CreateGame) {
        self.set_u32(0x11C, 1);
        self.bytes[0xB0] = 1;
        self.init_record(sdk, record);
        let r = record.addr;
        sdk.ext(0x0097_45C0, &[r, game.a1]);
        record.bytes[0x300] = 0;
        record.bytes[0x302] = u8::from(game.accept_type != 3);
        // (key index, vtable slot, value)
        let attributes = [
            (0, 0x24, game.map),
            (1, 0x24, game.mission),
            (2, 0x34, game.character),
            (3, 0x34, game.accept_type),
            (4, 0x2C, game.use_voice),
            (5, 0x2C, game.friendly_fire),
            (6, 0x2C, game.is_dlc),
            (7, 0x34, 0),
            (8, 0x34, 0),
            (9, 0x34, 0),
            (10, 0x34, 0),
        ];
        for (key, slot, value) in attributes {
            let o = sdk.ext(0x0096_E340, &[r]);
            sdk.vcall(o, slot, &[ATTRIBUTE_KEYS[key], value]);
        }
        record.set_u32(0x308, 0);
        let core = sdk.ext(SDK_CORE, &[]);
        if sdk.vcall(core, 0x40, &[]) != 0 {
            let core = sdk.ext(SDK_CORE, &[]);
            let a = sdk.vcall(core, 0x40, &[]);
            sdk.vcall(a, 0x34, &[r]);
        }
    }

    /// `0x844DF0` (`edi` = the accept type, stack: eight words): when there is a current game, sets ten attributes (all
    /// but `"UseVoice"`, `"DlcMapId"` zero) on its slot `0x74` object, if it has one; then calls the game's slot `0x24`
    /// with `accept_type != 3` and its slot `0x9C`.
    pub fn update_game(sdk: &mut dyn LobbySdk, game: UpdateGame) {
        if current_game(sdk) == 0 {
            return;
        }
        let q = current_game(sdk);
        let o = sdk.vcall(q, 0x74, &[]);
        if o != 0 {
            let attributes = [
                (0, 0x24, game.map),
                (1, 0x24, game.mission),
                (2, 0x34, game.character),
                (3, 0x34, game.accept_type),
                (5, 0x2C, game.friendly_fire),
                (6, 0x2C, game.is_dlc),
                (7, 0x34, 0),
                (8, 0x34, game.money),
                (9, 0x34, game.oil),
                (10, 0x34, game.duration),
            ];
            for (key, slot, value) in attributes {
                sdk.vcall(o, slot, &[ATTRIBUTE_KEYS[key], value]);
            }
        }
        let q = current_game(sdk);
        sdk.vcall(q, 0x24, &[u32::from(game.accept_type != 3)]);
        let q = current_game(sdk);
        sdk.vcall(q, 0x9C, &[]);
    }

    /// `0x845000` (stack: `source`, four unread words): when the core's slot `0x40` object exists, calls the current
    /// game's slot `0x84` with 4; for each key of [`ATTRIBUTE_KEYS`], asks `source`'s slot `0x20` for the value into a
    /// `0x80`-byte buffer and, when the answer's low byte is non-zero, hands it to the game's slot `0x6C`; then, when the
    /// core's object still exists, calls the current game's slot `0xA0`. `source`'s slot `0x20` writes the buffer, so an
    /// SDK that does not answer [`LobbySdk::vcall_fill`] copies no attribute.
    pub fn copy_attributes(sdk: &mut dyn LobbySdk, source: u32) {
        let core = sdk.ext(SDK_CORE, &[]);
        if sdk.vcall(core, 0x40, &[]) == 0 {
            return;
        }
        let game = current_game(sdk);
        sdk.vcall(game, 0x84, &[4]);
        let mut value = [0u8; 0x80];
        for key in ATTRIBUTE_KEYS {
            let Some(found) = sdk.vcall_fill(source, 0x20, &[key, 0, 0x80], 1, &mut value) else {
                println!("[unported] 0x{source:08X} slot 0x20, the attribute read of 0x845000");
                break;
            };
            if found as u8 != 0 {
                sdk.vcall_buf(game, 0x6C, &[key, 0], 1, &value);
            }
        }
        let core = sdk.ext(SDK_CORE, &[]);
        if sdk.vcall(core, 0x40, &[]) != 0 {
            let game = current_game(sdk);
            sdk.vcall(game, 0xA0, &[]);
        }
    }

    /// `0x844770` (`esi` = this): gets the lobby SDK's sub-object from the service manager `[+0]` (slot `0x2C`), stores it
    /// at `+4` and sets it up: slot 0 (0), 8 (`[+0x1BE]`), `0x10` and `0x20` (`0x2710`), `0x28` (`0x270F`), `0x30` (`0x3C`),
    /// `0x38` (2), `0x48` (`0x40`, `0x40`), `0x18` (`[+0x1BD] == 0`).
    pub fn setup_sub(&mut self, sdk: &mut dyn LobbySdk) {
        let manager = self.u32_at(0);
        let sub = sdk.vcall(manager, 0x2C, &[]);
        self.set_u32(4, sub);
        let sub = self.u32_at(4);
        sdk.vcall(sub, 0, &[0]);
        let b = u32::from(self.bytes[0x1BE]);
        let sub = self.u32_at(4);
        sdk.vcall(sub, 8, &[b]);
        for (slot, arg) in [(0x10, 0x2710), (0x20, 0x2710), (0x28, 0x270F), (0x30, 0x3C), (0x38, 2)] {
            let sub = self.u32_at(4);
            sdk.vcall(sub, slot, &[arg]);
        }
        let sub = self.u32_at(4);
        sdk.vcall(sub, 0x48, &[0x40, 0x40]);
        let off = u32::from(self.bytes[0x1BD] == 0);
        let sub = self.u32_at(4);
        sdk.vcall(sub, 0x18, &[off]);
    }
}
