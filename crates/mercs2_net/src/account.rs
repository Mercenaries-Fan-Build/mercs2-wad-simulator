//! The game's account and login callbacks around the stored account name and password (globals `0x1176460` /
//! `0x1176480`), exe `0x847E90..0x848D50`: they keep the account strings in the globals, tell the front end (the Flash
//! movie behind `[[0x1176054] + 0xA884]`) which login state the account is in, and hand the stored password to the
//! login service. The front end's call `0x61C550` (a jump through a SecuROM slot into the movie's invoke) and the login
//! service `[0xE74EFC]` (getter `0x96DAD0`) are the methods of [`FrontEnd`] and of the SDK host: the port holds neither.

use crate::game_list::SdkHost;

/// Address of the first byte of the account region: the connected flag `[0x117645B]`.
pub const REGION_BASE: u32 = 0x0117_645B;
/// Offset of the connected flag `[0x117645B]` in the region.
pub const OFF_CONNECTED: usize = 0;
/// Offset of the account name (`0x1176460`, 32 bytes, NUL-terminated) in the region.
pub const OFF_NAME: usize = 5;
/// Offset of the password (`0x1176480`, 32 bytes, NUL-terminated) in the region.
pub const OFF_PASSWORD: usize = 0x25;
/// Offset of the first flag `[0x11764A0]` of `0x848430` in the region.
pub const OFF_FLAG_A0: usize = 0x45;
/// Offset of the second flag `[0x11764A1]` of `0x848430` in the region.
pub const OFF_FLAG_A1: usize = 0x46;
/// Length of the region `0x117645B..0x11764A2`.
pub const REGION_LEN: usize = 0x47;

/// Address of the account name, `0x1176460`.
pub const NAME_ADDR: u32 = REGION_BASE + OFF_NAME as u32;

/// The exe's string `"true"` (`0xBB45A4`) that `0x848430` compares both halves of its argument with (five bytes, the NUL
/// included).
pub const TRUE_TEXT: &[u8; 5] = b"true\0";

/// The account globals `0x117645B..0x11764A2` as the exe lays them out.
pub struct AccountGlobals {
    pub bytes: [u8; REGION_LEN],
}

/// The login screen object the callbacks work on (`ecx`): `+0xD` a byte the callbacks clear, `+0x10` the screen state
/// word, `+0x15` a byte `0x848CA0` sets.
pub struct LoginScreen {
    pub bytes: [u8; 0x18],
}

impl LoginScreen {
    pub fn word(&self, off: usize) -> u32 {
        u32::from_le_bytes([self.bytes[off], self.bytes[off + 1], self.bytes[off + 2], self.bytes[off + 3]])
    }

    pub fn set_word(&mut self, off: usize, value: u32) {
        self.bytes[off..off + 4].copy_from_slice(&value.to_le_bytes());
    }
}

/// The front end's invoke `0x61C550` (`esi` = the movie object `[[0x1176054] + 0xA884]`, `edi` = the event name's exe
/// address, stack: the argument array, a count, a flag; the callee pops 12).
pub trait FrontEnd {
    /// `[[0x1176054] + 0xA884]`: the movie object `esi` holds at the call.
    fn movie(&mut self) -> u32;
    /// One call of `0x61C550`: `args` are the words of the argument array the exe wrote before the call (a word the exe
    /// leaves as it was on the stack is `None`).
    fn invoke(&mut self, movie: u32, name: u32, args: &[Option<u32>], count: u32, flag: u32);
}

/// Event name `0xBE31F8` that `0x848900` posts.
pub const EVENT_BE31F8: u32 = 0x00BE_31F8;
/// Event name `0xBCFCF4` that `0x848CA0` posts first.
pub const EVENT_BCFCF4: u32 = 0x00BC_FCF4;
/// Event name `0xBE32D4` that `0x848CA0` posts second.
pub const EVENT_BE32D4: u32 = 0x00BE_32D4;

/// `0x848900` (`ecx` = the screen, `[esp+4]` = `state`, `ret 4`): stores `state` at `+0x10`, empties the account name and
/// the password (first byte 0), clears `+0xD` and posts `0xBE31F8` to the front end with one argument word 0, count 0,
/// flag 0.
pub fn clear_account(screen: &mut LoginScreen, globals: &mut AccountGlobals, front_end: &mut dyn FrontEnd, state: u32) {
    let movie = front_end.movie();
    screen.set_word(0x10, state);
    globals.bytes[OFF_NAME] = 0;
    globals.bytes[OFF_PASSWORD] = 0;
    screen.bytes[0xD] = 0;
    front_end.invoke(movie, EVENT_BE31F8, &[Some(0)], 0, 0);
}

/// `0x848CA0` (`ecx` = the screen, no stack argument): posts `0xBCFCF4` (argument word 0, count 1, flag 0), clears the
/// connected flag, sets `+0x15`, then posts `0xBE32D4`: with an empty account name (count 0, flag 0, the same argument
/// array) or, otherwise, sets the connected flag and posts it with an array of type 4 and the address of the name
/// (`0x1176460`), count 1, flag 0.
pub fn account_changed(screen: &mut LoginScreen, globals: &mut AccountGlobals, front_end: &mut dyn FrontEnd) {
    let movie = front_end.movie();
    front_end.invoke(movie, EVENT_BCFCF4, &[Some(0)], 1, 0);
    globals.bytes[OFF_CONNECTED] = 0;
    let empty = globals.bytes[OFF_NAME] == 0;
    screen.bytes[0x15] = 1;
    let movie = front_end.movie();
    if empty {
        front_end.invoke(movie, EVENT_BE32D4, &[Some(0)], 0, 0);
    } else {
        globals.bytes[OFF_CONNECTED] = 1;
        front_end.invoke(movie, EVENT_BE32D4, &[Some(4), None, Some(NAME_ADDR)], 1, 0);
    }
}

/// `0x848430` (`eax` = a NUL-terminated string of the form `A&B`, the answer 1 in `al`): copies the string, cuts it at the
/// first `&`, and stores whether `A` is exactly `"true"` in `[0x11764A0]` and whether `B` is in `[0x11764A1]`. The exe
/// copies the string into a 256-byte stack buffer without a bound, and writes through the result of the `&` search without
/// testing it: a string with no `&` is a write to address 0, which this returns as `None` (the exe faults), and a string of
/// 256 bytes or more overruns the buffer, which is not modelled.
pub fn parse_and_flags(globals: &mut AccountGlobals, text: &[u8]) -> Option<bool> {
    let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
    let text = &text[..end];
    let cut = text.iter().position(|&b| b == b'&')?;
    let (first, second) = (&text[..cut], &text[cut + 1..]);
    let is_true = |part: &[u8]| part == &TRUE_TEXT[..4];
    globals.bytes[OFF_FLAG_A0] = u8::from(is_true(first));
    globals.bytes[OFF_FLAG_A1] = u8::from(is_true(second));
    Some(true)
}

/// `0x8484D0` (`eax` = a NUL-terminated password of at most 31 bytes, the answer 1 in `al`): copies it into the local
/// 32-byte buffer and into the password global `0x1176480`, then asks the login service (`[0xE74EFC]`, getter
/// `0x96DAD0`) through its slot `+0x44` with the account name's address `0x1176460`, the local copy and 0. A longer
/// password overruns both buffers in the exe, which is not modelled: the port copies at most the 32 bytes of the buffer.
pub fn store_password(host: &mut dyn SdkHost, globals: &mut AccountGlobals, password: &[u8]) -> bool {
    let end = password.iter().position(|&b| b == 0).unwrap_or(password.len());
    let mut local = [0u8; 32];
    let take = end.min(31);
    local[..take].copy_from_slice(&password[..take]);
    globals.bytes[OFF_PASSWORD..OFF_PASSWORD + take].copy_from_slice(&password[..take]);
    globals.bytes[OFF_PASSWORD + take] = 0;
    host.auth_login(NAME_ADDR, &local, 0);
    true
}
