//! The session driver: a singleton (vtable `0xBD03A4`, init `0x6CEBC0`) that owns the 0x5EC8-byte session object
//! whose `+0x5EC4` is the send path the synced-state senders reach through `[0x1176184]+0x24` (exe
//! `0x6CEA60..0x6D7DA0`).
//!
//! Objects are the exe's own bytes ([`Block`]); what the exe reaches outside them goes through [`DriverHost`], one method
//! per callee at the callee's address.

use crate::roster::{Block, RosterHost};

/// `0x14CA280`: the session driver singleton's address.
pub const DRIVER_ADDRESS: u32 = 0x014C_A280;
/// `0x14CAC64`: the array of two slot tables (`0x22E0` bytes each) the driver's constructor builds.
pub const SLOT_TABLES_ADDRESS: u32 = 0x014C_AC64;
/// `0x6CEB30`: the slot element constructor (`0x90` bytes).
pub const SLOT_CTOR: u32 = 0x006C_EB30;
/// `0x6CEB10`: the constructor of one `0x22E0`-byte slot table (62 slots).
pub const SLOT_TABLE_CTOR: u32 = 0x006C_EB10;
/// The size of one slot: a `0x90`-byte record.
pub const SLOT_SIZE: usize = 0x90;
/// The size of the session object `0x6CEBC0` allocates.
pub const SESSION_OBJECT_SIZE: u32 = 0x5EC8;
/// `0x17C0BC0`: the net configuration block (`0x94` words) `0x6CEBC0` reads and writes back.
pub const NET_CONFIG_ADDRESS: u32 = 0x017C_0BC0;
/// The size of the net configuration block.
pub const NET_CONFIG_SIZE: usize = 0x250;
/// `0xBD0398`: the default string `0x6CEBC0` copies into the configuration at `+0xC` when the byte there is clear.
pub const NET_CONFIG_DEFAULT_ADDRESS: u32 = 0x00BD_0398;

/// The session driver singleton at [`DRIVER_ADDRESS`]: `+0` vtable, `+4` flag byte, `+0x10` byte, `+0x14` and `+0x18` the
/// other vtables, `+0x1C`, `+0x20`, `+0x24` words, `+0x28` and `+0x29` bytes.
pub type SessionDriver = Block<0x2A>;
/// A table of 31 slots of `0x90` bytes after a leading word (`0x6CE9A0`): `0x1174` bytes.
pub type SlotTable31 = Block<0x1174>;
/// One `0x90`-byte slot.
pub type Slot = Block<SLOT_SIZE>;
/// The pair of slots `0x6CEA10` resets: `0x12A` bytes.
pub type SlotPair = Block<0x12A>;
/// The session object `0x6CEBC0` allocates (`+0x5EC4` the send path, `+0x3C` a word, `+0x34` a pointer to `+0x38`).
pub type SessionObject = Block<{ SESSION_OBJECT_SIZE as usize }>;
/// The net configuration block.
pub type NetConfig = Block<NET_CONFIG_SIZE>;

/// What the driver code reaches outside its objects, each at the exe's address.
pub trait DriverHost: RosterHost {
    /// `0x6B4BB0`: answers the value `0x6CEBC0` keeps at `+0x1C`.
    fn session_6b4bb0(&mut self) -> u32;
    /// `0x842E70(a, b)` (cdecl): called with `[0x17C0DE0]` and `[0x17C0DE4]`.
    fn call_842e70(&mut self, a: u32, b: u32);
    /// The byte `[0x1176347]` = 1.
    fn mark_1176347(&mut self);
    /// `0x6D7740` with `esi` = the new session object (a jump through `[0x245EDB4]`): answers the value kept at `+0x24`.
    fn construct_session_6d7740(&mut self) -> u32;
    /// `0x6CCE70` with `edi` = the session object: the shutdown of its owned objects.
    fn shutdown_6cce70(&mut self);
    /// The virtual `[[obj]+0]` of the object at `+0x5EC4`, called with 1 (its scalar deleting destructor).
    fn destroy_send_path(&mut self);
    /// `0x6D8A80` with `ecx` = the session object `+0x94`: the destructor of that member.
    fn destroy_member_6d8a80(&mut self);
}

/// The bytes of the string at [`NET_CONFIG_DEFAULT_ADDRESS`] (`"hostname"`, read from the exe's data) up to its terminator.
pub const NET_CONFIG_DEFAULT_TEXT: &[u8] = b"hostname";

impl SessionDriver {
    /// `0x6CEA60`: the static constructor. Clears bits 0..1 of the flag byte `+4`, `+0x10` = 0, `+0` = `0xBD03A4`, `+0x14` =
    /// `0xBD03D0`, `+0x18` = `0xBD04D0`, builds the two slot tables at [`SLOT_TABLES_ADDRESS`] (`0x401860`), and clears the words
    /// `+0x1C`, `+0x20`, `+0x24` and the bytes `+0x28`, `+0x29`. Unwired: the exe calls it from the static initialiser.
    pub fn construct(&mut self, host: &mut impl DriverHost) {
        let flag = self.u8_at(4) & 0xFC;
        self.set_u8(4, flag);
        self.set_u8(0x10, 0);
        self.set_u32(0, 0x00BD_03A4);
        self.set_u32(0x14, 0x00BD_03D0);
        self.set_u32(0x18, 0x00BD_04D0);
        host.array_construct(SLOT_TABLES_ADDRESS, 0x22E0, 2, SLOT_TABLE_CTOR);
        self.set_u32(0x1C, 0);
        self.set_u32(0x20, 0);
        self.set_u32(0x24, 0);
        self.set_u8(0x28, 0);
        self.set_u8(0x29, 0);
    }

    /// `0x6CEBC0`: the init. `+0x1C` = `0x6B4BB0()`, `+0x20` = `0x60CF90()`, the byte `[0x1176347]` = 1, `0x842E70(a, b)` with
    /// the configuration's words `+0x220` and `+0x224` (`[0x17C0DE0]`, `[0x17C0DE4]`); the configuration `config` (`0x17C0BC0`)
    /// is copied, [`NET_CONFIG_DEFAULT_TEXT`] is written at `+0xC` with a `strncpy` of `0xFF` (so `+0xC..+0x10B` is the text
    /// padded with zeros) and a zero at `+0x10B` when the byte `+0xC` is clear, and the copy is written back. A non-zero first word then allocates the session object
    /// (`0x84AC20(0x5EC8, 1)`) and `+0x24` is `0x6D7740()` on it, or 0 when the allocator gave nothing.
    pub fn init(&mut self, config: &mut NetConfig, host: &mut impl DriverHost) {
        let a = host.session_6b4bb0();
        self.set_u32(0x1C, a);
        let b = host.claim_id_60cf90();
        self.set_u32(0x20, b);
        host.mark_1176347();
        host.call_842e70(config.u32_at(0x220), config.u32_at(0x224));
        let mut copy = config.clone();
        if copy.u8_at(0xC) == 0 {
            let text = NET_CONFIG_DEFAULT_TEXT;
            copy.zero(0xC, 0xFF);
            copy.bytes[0xC..0xC + text.len()].copy_from_slice(text);
            copy.set_u8(0x10B, 0);
        }
        let first = copy.u32_at(0);
        *config = copy;
        if first != 0 {
            if host.alloc_84ac20(SESSION_OBJECT_SIZE, 1) {
                let o = host.construct_session_6d7740();
                self.set_u32(0x24, o);
            } else {
                self.set_u32(0x24, 0);
            }
        }
    }
}

impl SlotTable31 {
    /// `0x6CE9A0`: builds the 31 slots after the leading word (`0x401860(this + 4, 0x90, 0x1F, 0x6CEB30)`), then resets them
    /// ([`SlotTable31::reset`]).
    pub fn construct(&mut self, address: u32, host: &mut impl RosterHost) {
        host.array_construct(address + 4, SLOT_SIZE as u32, 0x1F, SLOT_CTOR);
        self.reset();
    }

    /// `0x6CE9D0` (`eax` = the table): the word `+0` = 0; for each of the 31 slots from `+4` (stride `0x90`) the bytes `+4` and
    /// `+5`, the word `+8` and the low ten bits of the word at `+0x8C` of the slot's own frame (`slot + 0x88`) are cleared.
    pub fn reset(&mut self) {
        self.set_u32(0, 0);
        for i in 0..0x1F {
            let at = 4 + i * SLOT_SIZE;
            self.set_u8(at, 0);
            self.set_u8(at + 1, 0);
            self.set_u32(at + 4, 0);
            let w = self.u32_at(at + 0x88);
            self.set_u32(at + 0x88, w & 0xFFFF_FC00);
        }
    }
}

/// `0x6CEB10` (`ecx` = the table at `table_address`): builds the 62 slots of a slot table (`0x401860(this, 0x90, 0x3E,
/// 0x6CEB30)`).
pub fn construct_slot_table(host: &mut impl RosterHost, table_address: u32) {
    host.array_construct(table_address, SLOT_SIZE as u32, 0x3E, SLOT_CTOR);
}

impl Slot {
    /// `0x6CEB30` (`ecx` = the slot): the bytes `+0x8C` and `+0x8D` = 0, the word `+4` = 0 and the low ten bits of the word at
    /// `+0x88` cleared.
    pub fn construct(&mut self) {
        self.set_u8(0x8C, 0);
        self.set_u8(0x8D, 0);
        self.set_u32(4, 0);
        let w = self.u32_at(0x88);
        self.set_u32(0x88, w & 0xFFFF_FC00);
    }
}

impl SlotPair {
    /// `0x6CEA10` (`ecx` = the pair): the same clears as two slot constructors at `+0xC` and `+0x9C`, in the exe's order:
    /// bytes `+0x98`, `+0x99`, word `+0x10`, `+0x94` low ten bits, bytes `+0x128`, `+0x129`, word `+0xA0`, `+0x124` low ten
    /// bits, byte `+0`, byte `+0x9C`.
    pub fn reset(&mut self) {
        self.set_u8(0x98, 0);
        self.set_u8(0x99, 0);
        self.set_u32(0x10, 0);
        let a = self.u32_at(0x94);
        self.set_u32(0x94, a & 0xFFFF_FC00);
        self.set_u8(0x128, 0);
        self.set_u8(0x129, 0);
        self.set_u32(0xA0, 0);
        let b = self.u32_at(0x124);
        self.set_u32(0x124, b & 0xFFFF_FC00);
        self.set_u8(0, 0);
        self.set_u8(0x9C, 0);
    }
}

/// The five words `0x6CEBA0` clears: `+0x1C`, `+0x20`, `+0x24` words and `+0x28`, `+0x29` bytes of a driver-shaped object.
pub fn clear_driver_tail(object: &mut Block<0x2A>) {
    object.set_u32(0x1C, 0);
    object.set_u32(0x20, 0);
    object.set_u32(0x24, 0);
    object.set_u8(0x28, 0);
    object.set_u8(0x29, 0);
}

impl SessionObject {
    /// `0x6D77E0` (`eax` = the object): the destructor body. Writes the vtables `+0` = `0xBD0950`, `+4` = `0xBD09C0`, `+0x94` =
    /// `0xBD09D4`, `+0x98` = `0xBD09FC`; `0x6CCE70` runs; a non-zero `+0x5EC4` has its virtual destructor called with 1 and is
    /// cleared; `+0x3C` = 0; then [`SessionObject::destruct_base`].
    pub fn destruct(&mut self, address: u32, host: &mut impl DriverHost) {
        self.set_u32(0, 0x00BD_0950);
        self.set_u32(4, 0x00BD_09C0);
        self.set_u32(0x94, 0x00BD_09D4);
        self.set_u32(0x98, 0x00BD_09FC);
        host.shutdown_6cce70();
        if self.u32_at(0x5EC4) != 0 {
            host.destroy_send_path();
            self.set_u32(0x5EC4, 0);
        }
        self.set_u32(0x3C, 0);
        self.destruct_base(address, host);
    }

    /// `0x6D7DA0` (`ecx` = the object): the base destructor. `+0` = `0xBD0898`, `+4` = `0xBD0908`, `+0x94` = `0xBD091C`, `+0x98`
    /// = `0xBD0944`; `0x6CCE70`; `+0x34` = the address of `+0x38` (`object_address + 0x38`); `0x6D8A80` on `+0x94`; `+0` =
    /// `0xBD0A04`, `+4` = `0xBD0A24`; `0x6CCE70`; `+0x38` = `0xBD0744`, `+4` = `0xBD0850`, `+0` = `0xBD073C`.
    pub fn destruct_base(&mut self, address: u32, host: &mut impl DriverHost) {
        self.set_u32(0, 0x00BD_0898);
        self.set_u32(4, 0x00BD_0908);
        self.set_u32(0x94, 0x00BD_091C);
        self.set_u32(0x98, 0x00BD_0944);
        host.shutdown_6cce70();
        self.set_u32(0x34, address + 0x38);
        host.destroy_member_6d8a80();
        self.set_u32(0, 0x00BD_0A04);
        self.set_u32(4, 0x00BD_0A24);
        host.shutdown_6cce70();
        self.set_u32(0x38, 0x00BD_0744);
        self.set_u32(4, 0x00BD_0850);
        self.set_u32(0, 0x00BD_073C);
    }
}
