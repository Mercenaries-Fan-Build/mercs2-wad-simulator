//! The game's lobby and game-list handler classes (exe `0x843560..0x8445B0`): they pass each listed game's Mission,
//! Character, UseVoice, FriendlyFire, Money and Duration to the scripts ("Optimatch: %i games found").
//! The game's account and login callbacks around the stored account name and password (globals `0x1176460` /
//! `0x1176480`), exe `0x847E90..0x848D50`.
//!
//! Every function here works through EA's lobby SDK: the FESL core singleton `[0xE74EC0]` (getter `0x96DAC0`) and the
//! virtual methods of the objects it hands out. The port does not hold that SDK (`0x96BD60..0x9C9770`), so each call
//! into it is a method of [`SdkHost`]: `vcall(this, slot, args)` is one thiscall through the object's vtable
//! (`slot` is the byte offset into the vtable, `args` the stack words first to last, the callee pops them, the result
//! is `edx:eax`). Objects are named by the 32-bit value the exe holds for them. The port has no implementation of
//! [`SdkHost`]: its answers come from the SDK.

/// One argument word of a call into code the port does not have.
#[derive(Clone, Copy, Debug)]
pub enum Arg<'a> {
    /// A word the exe leaves as it was on the stack.
    Unset,
    /// The word itself.
    Word(u32),
    /// A pointer to these bytes (a local or a block the exe filled); a string goes without its NUL.
    Data(&'a [u8]),
}

/// The services of the SDK and of the allocator that the handler classes reach.
pub trait SdkHost {
    /// `0x96DAC0`: the FESL core singleton `[0xE74EC0]`.
    fn core(&mut self) -> u32;
    /// One thiscall through `this`'s vtable slot (byte offset `slot`) with the stack words `args`; `edx:eax` back.
    fn vcall(&mut self, this: u32, slot: u32, args: &[u32]) -> u64;
    /// `0x9B2CC0(obj)`: virtual release of an SDK object (vtable `+0xC0`, argument 1); nothing when `obj` is 0.
    fn release(&mut self, obj: u32);
    /// `0x9BD950(kind, name, flag)`: creates an SDK object; 0 when it fails.
    fn create(&mut self, kind: u32, name: u32, flag: u32) -> u32;
    /// `0x9884A0(kind, a, b)`: creates an SDK message object; 0 when it fails.
    fn message(&mut self, kind: u32, a: u32, b: u32) -> u32;
    /// `[0xE74EFC]` (getter `0x96DAD0`) slot `+0x44`(`name_global`, `password`, `mode`): the login service's request; the
    /// exe passes the address of a 32-byte stack copy of the password.
    fn auth_login(&mut self, name_global: u32, password: &[u8; 32], mode: u32);
    /// [`SdkHost::vcall`] where some argument words point at bytes.
    fn vcall_data(&mut self, this: u32, slot: u32, args: &[Arg<'_>]) -> u64;
    /// `0x96DAD0`: the login service `[0xE74EFC]`.
    fn login_service(&mut self) -> u32;
    /// `0x975650(storage, size)`: constructs an SDK string buffer over `size` bytes of the caller's stack.
    fn string_buffer(&mut self, size: u32) -> u32;
    /// `0x9756B0`: destroys a string buffer of [`SdkHost::string_buffer`].
    fn string_buffer_drop(&mut self, buffer: u32);
    /// `0x989E60(name, 0, 0, 0)`: constructs an SDK persona record on the caller's stack.
    fn persona(&mut self, name_global: u32) -> u32;
    /// `0x989EA0`: destroys a record of [`SdkHost::persona`].
    fn persona_drop(&mut self, persona: u32);
    /// `0x96F8A0`: whether an SDK result object reports an error (the answer is `al`).
    fn result_failed(&mut self, result: u32) -> bool;
    /// `0x96FA20(key, block, len)`: the SDK result's value for the key string at `key`, written into a block of `len`
    /// bytes; the block's bytes come back.
    fn result_value(&mut self, result: u32, key: u32, len: u32) -> Vec<u8>;
}

/// Length of the handler object's bytes: the fields the functions here touch end at `+0x58`.
pub const HANDLER_LEN: usize = 0x58;

/// A lobby handler object, the exe's `ecx` / `esi` for the methods below. `addr` is the value the exe holds for it
/// (the address handed to the SDK as `this + 0x14`); `bytes` are its contents: `+0` vtable, `+4` second vtable, `+8` the
/// game count of `0x843F60`, `+0xC` the listener object, `+0x10` the third vtable, `+0x14` the 64-byte server name,
/// `+0x54` the SDK object made by `0x844000`.
pub struct Handler {
    pub addr: u32,
    pub bytes: [u8; HANDLER_LEN],
}

impl Handler {
    pub fn word(&self, off: usize) -> u32 {
        u32::from_le_bytes([self.bytes[off], self.bytes[off + 1], self.bytes[off + 2], self.bytes[off + 3]])
    }

    pub fn set_word(&mut self, off: usize, value: u32) {
        self.bytes[off..off + 4].copy_from_slice(&value.to_le_bytes());
    }
}

/// Vtable of the base handler class, written by `0x843560` at `+0`.
pub const VTABLE_BE2A2C: u32 = 0x00BE_2A2C;
/// Vtable written at `+0` by `0x843590` and `0x8435F0`.
pub const VTABLE_BE2AE0: u32 = 0x00BE_2AE0;
/// Vtable written at `+0` by `0x8435B0` and at `+4` by `0x8435F0`.
pub const VTABLE_BE2B24: u32 = 0x00BE_2B24;
/// Vtable written at `+0` by `0x843620` and at `+0x10` by `0x8435F0`.
pub const VTABLE_BE2910: u32 = 0x00BE_2910;
/// Vtable that `0x8435F0` writes at `+4` before the final value.
pub const VTABLE_BE2BE4: u32 = 0x00BE_2BE4;

/// What a destructor of the handler classes leaves: the object's address (`eax`) and whether it called the
/// allocator's free `0x84ACD0` on it (bit 0 of its flag argument).
#[derive(Debug, PartialEq, Eq)]
pub struct Destroyed {
    pub this: u32,
    pub freed: bool,
}

/// `0x843560` (`ecx` = the object, `[esp+4]` = flags, `ret 4`): clears `+4`, sets the vtable `+0` to `0xBE2A2C`,
/// frees the object when bit 0 of the flag byte is set.
pub fn destroy_be2a2c(obj: &mut Handler, flags: u32) -> Destroyed {
    obj.set_word(4, 0);
    obj.set_word(0, VTABLE_BE2A2C);
    Destroyed { this: obj.addr, freed: flags & 1 != 0 }
}

/// `0x843590` (`ecx` = the object, `[esp+4]` = flags, `ret 4`): sets the vtable `+0` to `0xBE2AE0`, frees the object
/// when bit 0 of the flag byte is set.
pub fn destroy_be2ae0(obj: &mut Handler, flags: u32) -> Destroyed {
    obj.set_word(0, VTABLE_BE2AE0);
    Destroyed { this: obj.addr, freed: flags & 1 != 0 }
}

/// `0x8435B0` (`ecx` = the object, `[esp+4]` = flags, `ret 4`): sets the vtable `+0` to `0xBE2B24`, frees the object
/// when bit 0 of the flag byte is set.
pub fn destroy_be2b24(obj: &mut Handler, flags: u32) -> Destroyed {
    obj.set_word(0, VTABLE_BE2B24);
    Destroyed { this: obj.addr, freed: flags & 1 != 0 }
}

/// `0x8435F0` (`ecx` = the object, `[esp+4]` = flags, `ret 4`): the destructor of the three-vtable handler. Writes `+4`
/// `0xBE2BE4`, `+0x10` `0xBE2910`, `+4` `0xBE2B24`, `+0` `0xBE2AE0` in that order, frees the object when bit 0 of the
/// flag byte is set.
pub fn destroy_three_vtables(obj: &mut Handler, flags: u32) -> Destroyed {
    obj.set_word(4, VTABLE_BE2BE4);
    obj.set_word(0x10, VTABLE_BE2910);
    obj.set_word(4, VTABLE_BE2B24);
    obj.set_word(0, VTABLE_BE2AE0);
    Destroyed { this: obj.addr, freed: flags & 1 != 0 }
}

/// `0x843620` (`ecx` = the object, `[esp+4]` = flags, `ret 4`): sets the vtable `+0` to `0xBE2910`, frees the object
/// when bit 0 of the flag byte is set.
pub fn destroy_be2910(obj: &mut Handler, flags: u32) -> Destroyed {
    obj.set_word(0, VTABLE_BE2910);
    Destroyed { this: obj.addr, freed: flags & 1 != 0 }
}

/// The exe's table at `0xCE8E9C` of pointers to attribute-name strings (Mission, Character, AcceptType, UseVoice,
/// FriendlyFire, IsDLC, Money, Duration and their neighbours), indexed by the kind word of a filter entry; the
/// entries are the strings' exe addresses.
pub const ATTRIBUTE_NAMES: [u32; 11] =
    [0xBE2C58, 0xBE2C50, 0xBE2C44, 0xBE2C38, 0xBE2C2C, 0xBD599C, 0xBE2C24, 0xBE2C18, 0xBE2C10, 0xBD1BE0, 0xBB4BB8];

/// One entry of the filter table `0x8440F0` walks (20 bytes in the exe: `kind`, `w1`, `count`, `w3`, then the address
/// of an array of `count` words, here `values`).
pub struct FilterEntry<'a> {
    pub kind: u32,
    pub w1: u32,
    pub w3: u32,
    pub values: &'a [u32],
}

/// `0x8440F0` (`eax` = the table, `[esp+4]` = the handler, `[esp+8]` = the entry count, `ret 8`): for a positive count
/// and a table that is not NULL, asks the handler's SDK object `[+0x54]` (slot `+0x40`), then per entry opens a
/// filter on it (slot `+0x34`(name, `w3`, `w1`, name), name = [`ATTRIBUTE_NAMES`]`[kind]`) and adds each value to the
/// filter (the filter's slot `+0xC`). A filter that does not open ends it with `false`; otherwise it answers `true`.
/// A kind beyond the table's eleven known entries logs `[unported] 0x00CE8E9C` and passes 0 as the name.
pub fn apply_filters(host: &mut dyn SdkHost, handler: &Handler, table: Option<&[FilterEntry<'_>]>, count: i32) -> bool {
    let entries = match table {
        Some(entries) if count > 0 => entries,
        _ => return true,
    };
    let sdk = handler.word(0x54);
    host.vcall(sdk, 0x40, &[]);
    for entry in entries.iter().take(count as usize) {
        let name = match ATTRIBUTE_NAMES.get(entry.kind as usize) {
            Some(&name) => name,
            None => {
                println!("[unported] 0x00CE8E9C attribute name {} beyond the known table", entry.kind);
                0
            }
        };
        let filter = host.vcall(handler.word(0x54), 0x34, &[name, entry.w3, entry.w1, name]) as u32;
        if filter == 0 {
            return false;
        }
        for &value in entry.values {
            host.vcall(filter, 0xC, &[value]);
        }
    }
    true
}

/// `0x8444A0` (`[esp+4]` = `a`, `ret 12`): forwards `a` to the FESL core's sub-object: `core` slot `+0x40` gives an
/// object whose slot `+0x38` takes `a`.
pub fn forward_to_core_sub(host: &mut dyn SdkHost, a: u32) {
    let core = host.core();
    let sub = host.vcall(core, 0x40, &[]) as u32;
    host.vcall(sub, 0x38, &[a]);
}

/// `0x843F60` (`[esp+4]` = the handler, `ret 4`): reads the game count through the core (`core` slot `+0x3C`, its slot
/// `+0x20`) into `+8`, then for each game index `i` below it asks `core` slot `+0x3C` for the list and its slot `+0x24`
/// for game `i`; a game that is not NULL gets slot `+0x30` (twelve zeros, `0x40`, 0) and then slot `+0x24`. Finally
/// the list's slot `+0x14` runs when the list is not NULL.
pub fn clear_game_slots(host: &mut dyn SdkHost, handler: &mut Handler) {
    let core = host.core();
    let list = host.vcall(core, 0x3C, &[]) as u32;
    let count = host.vcall(list, 0x20, &[]) as u32;
    handler.set_word(8, count);
    let mut i: i32 = 0;
    while i < handler.word(8) as i32 {
        let core = host.core();
        let list = host.vcall(core, 0x3C, &[]) as u32;
        let game = host.vcall(list, 0x24, &[i as u32]) as u32;
        if game != 0 {
            host.vcall(game, 0x30, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x40, 0]);
            host.vcall(game, 0x24, &[]);
        }
        i += 1;
    }
    let core = host.core();
    let list = host.vcall(core, 0x3C, &[]) as u32;
    if list != 0 {
        host.vcall(list, 0x14, &[]);
    }
}

/// `0x844000` (`esi` = the handler, no stack argument): releases the handler's SDK object `[+0x54]` when there is
/// one, creates a new one (`0x9BD950(3, name = esi + 0x14, 1)`) into `+0x54`, and calls its slot `+0x84` (name), `+0x14`
/// (1), `+0x24` (0, 1), then jumps to its slot `+0xAC`; the answer is that slot's `eax`.
pub fn restart_sdk_object(host: &mut dyn SdkHost, handler: &mut Handler) -> u32 {
    let old = handler.word(0x54);
    if old != 0 {
        host.release(old);
    }
    let sdk = host.create(3, handler.addr + 0x14, 1);
    handler.set_word(0x54, sdk);
    host.vcall(sdk, 0x84, &[handler.addr + 0x14]);
    host.vcall(handler.word(0x54), 0x14, &[1]);
    host.vcall(handler.word(0x54), 0x24, &[0, 1]);
    host.vcall(handler.word(0x54), 0xAC, &[]) as u32
}

/// `0x844060` (`esi` = the handler, `[esp+4]` = `count`, `[esp+8]` = the filter table, `ret 8`): as [`restart_sdk_object`],
/// but answers 0 when the SDK object cannot be made, and with a positive `count` applies the filter table
/// ([`apply_filters`], `0x8440F0`) before the final slot `+0xAC`, whose `eax` it returns.
pub fn restart_sdk_object_with_filters(
    host: &mut dyn SdkHost,
    handler: &mut Handler,
    count: i32,
    table: Option<&[FilterEntry<'_>]>,
) -> u32 {
    let old = handler.word(0x54);
    if old != 0 {
        host.release(old);
    }
    let sdk = host.create(3, handler.addr + 0x14, 1);
    handler.set_word(0x54, sdk);
    if sdk == 0 {
        return 0;
    }
    host.vcall(sdk, 0x84, &[handler.addr + 0x14]);
    host.vcall(handler.word(0x54), 0x14, &[1]);
    host.vcall(handler.word(0x54), 0x24, &[0, 1]);
    if count > 0 {
        apply_filters(host, handler, table, count);
    }
    host.vcall(handler.word(0x54), 0xAC, &[]) as u32
}

/// `0x844540` (`ecx` = the handler's `+4` sub-object, whose vtable `0xBE2BE4` holds this function; `[esp+4]` = the
/// array of game objects, `[esp+8]` = their count, `[esp+12]` unused, `ret 12`): for each non-NULL game object in order,
/// asks it for its id (slot `+0x38`, `edx:eax`) and its name (slot `+0x34`, no stack argument), then hands the listener
/// (`ecx + 8`, the handler's `+0xC`) the name and the two id words through its slot `+0x1C`.
pub fn forward_game_ids(host: &mut dyn SdkHost, handler: &Handler, games: &[u32]) {
    for &game in games {
        if game != 0 {
            let id = host.vcall(game, 0x38, &[]);
            let name = host.vcall(game, 0x34, &[]) as u32;
            host.vcall(handler.word(0xC), 0x1C, &[name, id as u32, (id >> 32) as u32]);
        }
    }
}

/// The exe's string `"USERID"` (`0xBE2AD4`), the tag of the message `0x8444C0` builds.
pub const USERID_TAG: u32 = 0x00BE_2AD4;

/// `0x8444C0` (`[esp+4]` = `a1`, `[esp+8]` = `a2`, two more words popped and never read, `ret 0x10`): makes a message
/// (`0x9884A0(2, 0x80, 0x80)`), gives it the tag `USERID` and the id of the local user (the core's `+0x58` object, its
/// `+0x24` object, that one's `+0x38`: `edx:eax`) through the message's slot `+0x3C`, and sends it through the core's
/// `+0x40` object's slot `+0x2C` with `a1`, `a2`, the message and 0.
pub fn send_userid(host: &mut dyn SdkHost, a1: u32, a2: u32) {
    let message = host.message(2, 0x80, 0x80);
    let core = host.core();
    let users = host.vcall(core, 0x58, &[]) as u32;
    let user = host.vcall(users, 0x24, &[]) as u32;
    let id = host.vcall(user, 0x38, &[]);
    host.vcall(message, 0x3C, &[USERID_TAG, id as u32, (id >> 32) as u32]);
    let core = host.core();
    let peers = host.vcall(core, 0x40, &[]) as u32;
    host.vcall(peers, 0x2C, &[a1, a2, message, 0]);
}

/// `0x843640` (`eax` = the handler, `[esp+4]` = the server name, a NUL-terminated string, `ret 4`): tells the core's `+0x3C`
/// object (slot `+4`) about the handler, tells the core's `+0x58` object (slot `+4`) about the handler's second
/// vtable (`handler + 4`, or 0 for no handler), asks the `+0x3C` object's slot `+0x1C` (twelve words, the ninth the address of
/// a 4-byte stack local, here 0) and slot `+0x60`, clears the 64-byte name at `+0x14`, copies at most 63 bytes of the server
/// name into it, then runs [`restart_sdk_object`] (`0x844000`) and answers its `eax`.
pub fn start_lobby(host: &mut dyn SdkHost, handler: &mut Handler, server_name: &[u8]) -> u32 {
    let core = host.core();
    let lobby = host.vcall(core, 0x3C, &[]) as u32;
    host.vcall(lobby, 4, &[handler.addr]);
    let second = if handler.addr == 0 { 0 } else { handler.addr + 4 };
    let core = host.core();
    let peers = host.vcall(core, 0x58, &[]) as u32;
    host.vcall(peers, 4, &[second]);
    let core = host.core();
    let lobby = host.vcall(core, 0x3C, &[]) as u32;
    host.vcall(lobby, 0x1C, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    let core = host.core();
    let lobby = host.vcall(core, 0x3C, &[]) as u32;
    host.vcall(lobby, 0x60, &[]);
    handler.bytes[0x14..0x54].fill(0);
    let length = server_name.iter().position(|&b| b == 0).unwrap_or(server_name.len()).min(0x3F);
    handler.bytes[0x14..0x14 + length].copy_from_slice(&server_name[..length]);
    restart_sdk_object(host, handler)
}
