//! The game's account and login callbacks around the stored account name and password (globals `0x1176460` /
//! `0x1176480`), exe `0x847E90..0x848D50`: they keep the account strings in the globals, tell the front end (the Flash
//! movie behind `[[0x1176054] + 0xA884]`) which login state the account is in, and hand the stored password to the
//! login service. The front end's call `0x61C550` (a jump through a SecuROM slot into the movie's invoke) and the login
//! service `[0xE74EFC]` (getter `0x96DAD0`) are the methods of [`FrontEnd`] and of the SDK host: the port holds neither.

use crate::game_list::{Arg, SdkHost};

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
    /// One call of `0x61C550`: `args` are the words of the argument array the exe wrote before the call. An element of
    /// the array is four words: its type (3 a number, 4 a string, 0 none), a word the exe leaves as it was, and the
    /// value (a string's pointer in the first word, a number's `f64` in both).
    fn invoke(&mut self, movie: u32, name: u32, args: &[Arg<'_>], count: u32, flag: u32);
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
    front_end.invoke(movie, EVENT_BE31F8, &[Arg::Word(0)], 0, 0);
}

/// `0x848CA0` (`ecx` = the screen, no stack argument): posts `0xBCFCF4` (argument word 0, count 1, flag 0), clears the
/// connected flag, sets `+0x15`, then posts `0xBE32D4`: with an empty account name (count 0, flag 0, the same argument
/// array) or, otherwise, sets the connected flag and posts it with an array of type 4 and the address of the name
/// (`0x1176460`), count 1, flag 0.
pub fn account_changed(screen: &mut LoginScreen, globals: &mut AccountGlobals, front_end: &mut dyn FrontEnd) {
    let movie = front_end.movie();
    front_end.invoke(movie, EVENT_BCFCF4, &[Arg::Word(0)], 1, 0);
    globals.bytes[OFF_CONNECTED] = 0;
    let empty = globals.bytes[OFF_NAME] == 0;
    screen.bytes[0x15] = 1;
    let movie = front_end.movie();
    if empty {
        front_end.invoke(movie, EVENT_BE32D4, &[Arg::Word(0)], 0, 0);
    } else {
        globals.bytes[OFF_CONNECTED] = 1;
        front_end.invoke(movie, EVENT_BE32D4, &[Arg::Word(4), Arg::Unset, Arg::Word(NAME_ADDR)], 1, 0);
    }
}

/// Address of the password, `0x1176480`.
pub const PASSWORD_ADDR: u32 = REGION_BASE + OFF_PASSWORD as u32;

/// Event `"onlineLoginSuccessful"` (`0xBE31A4`).
pub const EVENT_LOGIN_SUCCESSFUL: u32 = 0x00BE_31A4;
/// Event `"onlineLoginAccountError"` (`0xBE318C`).
pub const EVENT_LOGIN_ACCOUNT_ERROR: u32 = 0x00BE_318C;
/// Event `"LTIRegisterBox"` (`0xBE3114`).
pub const EVENT_REGISTER_BOX: u32 = 0x00BE_3114;
/// Event `"LTIonlineMsgBox"` (`0xBB7158`).
pub const EVENT_MESSAGE_BOX: u32 = 0x00BB_7158;

/// The four words of a string element of an event's argument array (type 4).
fn text_element(value: Arg<'_>) -> [Arg<'_>; 4] {
    [Arg::Word(4), Arg::Unset, value, Arg::Unset]
}

/// The four words of a number element of an event's argument array (type 3, an `f64`).
fn number_element(value: f64) -> [Arg<'static>; 4] {
    let bits = value.to_bits();
    [Arg::Word(3), Arg::Unset, Arg::Word(bits as u32), Arg::Word((bits >> 32) as u32)]
}

/// The bytes of a C string up to its NUL.
fn c_string(text: &[u8]) -> &[u8] {
    &text[..text.iter().position(|&b| b == 0).unwrap_or(text.len())]
}

/// The message-box array of `0x848990` and `0x847FE0`: two text elements, the number 1, two text elements (`0xBB71EC`,
/// `0xBA8B09`) and a last number.
fn message_box_args<'a>(first: [Arg<'a>; 4], second: [Arg<'a>; 4], last: f64) -> Vec<Arg<'a>> {
    [
        first,
        second,
        number_element(1.0),
        text_element(Arg::Word(0x00BB_71EC)),
        text_element(Arg::Word(0x00BA_8B09)),
        number_element(last),
    ]
    .concat()
}

/// `0x848990` (`ecx` = the screen, `[esp+4]` = `state`, `[esp+8]` = a word tested for 0, `[esp+12]` = a pointer to the
/// pointer to a field name, read only when that word is not 0, `ret 12`): stores `state` at `+0x10`, empties the account
/// name and password, clears `+0xD` and posts `"LTIonlineMsgBox"` with six elements. The second element is a text chosen
/// by the state (`0xA0`, `0xA1`), else by `field` (`None` when the word is 0); a field name that is none of the four
/// known ones leaves that element with type 0 and no value. The third and sixth are the numbers 1 (`0xBEA990`) and 8
/// (`0xBEACF0`).
pub fn account_form_message(
    screen: &mut LoginScreen,
    globals: &mut AccountGlobals,
    front_end: &mut dyn FrontEnd,
    state: u32,
    field: Option<&[u8]>,
) {
    screen.set_word(0x10, state);
    globals.bytes[OFF_NAME] = 0;
    globals.bytes[OFF_PASSWORD] = 0;
    screen.bytes[0xD] = 0;
    let text = match (state, field.map(c_string)) {
        (0xA0, _) => Some(0x00BE_3214),
        (0xA1, _) => Some(0x00BE_3224),
        (_, None) => Some(0x00BE_32B4),
        (_, Some(b"Account.BirthDate")) => Some(0x00BE_3248),
        (_, Some(b"Account.EmailAddress")) => Some(0x00BE_3224),
        (_, Some(b"Account.ParentalEmailAddress")) => Some(0x00BE_30E4),
        (_, Some(b"Account.Address.Zip")) => Some(0x00BE_32A4),
        _ => None,
    };
    let second = match text {
        Some(address) => text_element(Arg::Word(address)),
        None => [Arg::Word(0), Arg::Unset, Arg::Unset, Arg::Unset],
    };
    let args = message_box_args(text_element(Arg::Word(0x00BE_30C4)), second, 8.0);
    let movie = front_end.movie();
    front_end.invoke(movie, EVENT_MESSAGE_BOX, &args, 6, 0);
}

/// The event of `0x848AE0` and `0x848BC0`: in the states `0x78` and `0x7B` `"LTIRegisterBox"` with the saved name
/// (`0xF7F1D0`) and the text at `0xBE32C4`, in every other state `"onlineLoginAccountError"` with no argument.
fn post_login_error(front_end: &mut dyn FrontEnd, state: u32, saved_name: &[u8]) {
    let movie = front_end.movie();
    if state != 0x78 && state != 0x7B {
        front_end.invoke(movie, EVENT_LOGIN_ACCOUNT_ERROR, &[Arg::Word(0)], 0, 0);
        return;
    }
    let args = [text_element(Arg::Data(c_string(saved_name))), text_element(Arg::Word(0x00BE_32C4))].concat();
    front_end.invoke(movie, EVENT_REGISTER_BOX, &args, 2, 0);
}

/// `0x848AE0` (`ecx` = the screen, `[esp+4]` = `state`, `ret 4`): clears `+0xD`, posts the login error for the state and
/// then stores `state` at `+0x10`. The exe copies the saved name into a 64-byte stack buffer without a bound; a name of 64
/// bytes or more overruns it, which is not modelled.
pub fn login_error(screen: &mut LoginScreen, front_end: &mut dyn FrontEnd, state: u32, saved_name: &[u8]) {
    screen.bytes[0xD] = 0;
    post_login_error(front_end, state, saved_name);
    screen.set_word(0x10, state);
}

/// `0x848BC0` (`ecx` = the screen, `[esp+4]` = `state`, two more words popped and never read, `ret 12`): as
/// [`login_error`], but stores `state` at `+0x10` before it posts the event.
pub fn login_error_after_state(screen: &mut LoginScreen, front_end: &mut dyn FrontEnd, state: u32, saved_name: &[u8]) {
    screen.set_word(0x10, state);
    screen.bytes[0xD] = 0;
    post_login_error(front_end, state, saved_name);
}

/// An SDK result object as the request callbacks read it: `addr` is the value the exe holds for it, `text` the string
/// its `+0x0C` points at, `status` the word at `+0x20` (the exe's getter `0x647010`).
pub struct SdkResult<'a> {
    pub addr: u32,
    pub text: &'a [u8],
    pub status: u32,
}

/// `0x847FE0` (`[esp+4]` = the result, a second word popped and never read, `ret 8`; `ecx` is overwritten): the callback
/// of [`request_login`]. A result that reports no error (`0x96F8A0`) posts `"LTIonlineMsgBox"` (the texts at `0xBE3154`
/// and `0xBE3164`, last number 0) and asks the login service's slot `+0x44` with the account name, the password and 0.
/// Otherwise it posts `"LTIRegisterBox"` with the saved name and a message id chosen by the result's status: `0xB4` and
/// `0xBBC`, `0xB6`, `0xBBA`, and every other value. The saved name's 64-byte stack copy has no bound in the exe.
pub fn login_result(host: &mut dyn SdkHost, front_end: &mut dyn FrontEnd, result: &SdkResult<'_>, saved_name: &[u8]) {
    if !host.result_failed(result.addr) {
        let first = text_element(Arg::Word(0x00BE_3154));
        let second = text_element(Arg::Word(0x00BE_3164));
        let args = message_box_args(first, second, 0.0);
        let movie = front_end.movie();
        front_end.invoke(movie, EVENT_MESSAGE_BOX, &args, 6, 0);
        let service = host.login_service();
        host.vcall(service, 0x44, &[NAME_ADDR, PASSWORD_ADDR, 0]);
        return;
    }
    // The message ids at 0xBE3104, 0xBE3134, 0xBE3124 and 0xBE3144, which the exe copies to the stack.
    let id: &[u8] = match result.status {
        0xB4 | 0xBBC => b"[0x9f804e15]",
        0xB6 => b"[0x79e9594d]",
        0xBBA => b"[0x17700aba]",
        _ => b"[0x3f50aeed]",
    };
    let args = [text_element(Arg::Data(c_string(saved_name))), text_element(Arg::Data(id))].concat();
    let movie = front_end.movie();
    front_end.invoke(movie, EVENT_REGISTER_BOX, &args, 2, 0);
}

/// `0x848D50` (`[esp+4]` = a list object, `ret 4`; `ecx` is not read): sets the connected flag `[0x117645B]` and asks the
/// list's slot `+4` for its count. A positive count gives the login service's slot `+0x4C` the list's first entry (the
/// list's slot `+8`(0)) and posts `"onlineLoginSuccessful"`; otherwise the service's slot `+0x48` gets a new persona
/// record of the account name.
pub fn login_personas(host: &mut dyn SdkHost, front_end: &mut dyn FrontEnd, globals: &mut AccountGlobals, list: u32) {
    globals.bytes[OFF_CONNECTED] = 1;
    if host.vcall(list, 4, &[]) as i32 > 0 {
        let service = host.login_service();
        let first = host.vcall(list, 8, &[0]) as u32;
        host.vcall(service, 0x4C, &[first]);
        let movie = front_end.movie();
        front_end.invoke(movie, EVENT_LOGIN_SUCCESSFUL, &[Arg::Word(0)], 0, 0);
    } else {
        let persona = host.persona(NAME_ADDR);
        let service = host.login_service();
        host.vcall(service, 0x48, &[persona]);
        host.persona_drop(persona);
    }
}

/// The key string `"tos"` (`0xBE30A8`) that [`terms_received`] asks the result for.
pub const KEY_TOS: u32 = 0x00BE_30A8;

/// The object a request callback is a method of (`ecx`): `+0x1C` the listener object.
pub struct RequestOwner {
    pub bytes: [u8; 0x20],
}

impl RequestOwner {
    fn listener(&self) -> u32 {
        u32::from_le_bytes([self.bytes[0x1C], self.bytes[0x1D], self.bytes[0x1E], self.bytes[0x1F]])
    }
}

/// `0x847F40` (`ecx` = the owner, `[esp+4]` = the result, a second word popped and never read, `ret 8`): the callback of
/// [`request_terms`]. A result with a status other than 0 gives the listener `+0x1C` its slot `+0x1C`(0, 0, 0). Otherwise
/// it takes a block as long as the result's text (`0x84AC20`), has the SDK write the result's `"tos"` value into it
/// (`0x96FA20`), gives the listener's slot `+0x1C` (1, block, length) and frees the block. The exe skips the write when
/// the block cannot be had; the port's allocation cannot answer that.
pub fn terms_received(host: &mut dyn SdkHost, owner: &RequestOwner, result: &SdkResult<'_>) {
    let listener = owner.listener();
    if result.status != 0 {
        host.vcall(listener, 0x1C, &[0, 0, 0]);
        return;
    }
    let length = c_string(result.text).len() as u32;
    let block = host.result_value(result.addr, KEY_TOS, length);
    host.vcall_data(listener, 0x1C, &[Arg::Word(1), Arg::Data(&block), Arg::Word(length)]);
}

/// The SDK's thunk (`0x9C3720`) that the callback structure of a request names first.
pub const CALLBACK_THUNK: u32 = 0x009C_3720;

/// The 24-byte callback structure a request hands the SDK: the thunk, the object the callback is a method of, the
/// callback's address and three zero words.
fn callback(owner: u32, function: u32) -> [u8; 24] {
    let mut bytes = [0u8; 24];
    bytes[0..4].copy_from_slice(&CALLBACK_THUNK.to_le_bytes());
    bytes[4..8].copy_from_slice(&owner.to_le_bytes());
    bytes[8..12].copy_from_slice(&function.to_le_bytes());
    bytes
}

/// `0x847E90` (`[esp+4]` = the object the callback is a method of, `ret 4`): builds a 1024-byte string buffer, gives it
/// to the core's slot `+4` object through its slot `+0x14`(buffer, 0), then sends it with the callback `0x847F40` through
/// slot `+8`(buffer, callback, 0, 15000) of the object the core's `+4` object's slot `+4` gives, and destroys the buffer.
pub fn request_terms(host: &mut dyn SdkHost, owner: u32) {
    let buffer = host.string_buffer(0x400);
    let core = host.core();
    let builder = host.vcall(core, 4, &[]) as u32;
    host.vcall(builder, 0x14, &[buffer, 0]);
    let sdk = host.vcall(core, 4, &[]) as u32;
    let sender = host.vcall(sdk, 4, &[]) as u32;
    let callback = callback(owner, 0x0084_7F40);
    host.vcall_data(sender, 8, &[Arg::Word(buffer), Arg::Data(&callback), Arg::Word(0), Arg::Word(0x3A98)]);
    host.string_buffer_drop(buffer);
}

/// `0x8482F0` (`edi` = a NUL-terminated name, `[esp+4]` = the object the callback is a method of, the answer 1 in `al`,
/// `ret 4`): keeps the name in the global `0xF7F1D0` (`saved_name`), then as [`request_terms`], with the builder's slot
/// `+0x18` given (buffer, name, `"GAME-MERCENARIES2-WIF"` in 32 bytes, `"PC"` in 8 bytes, the account name's address, the
/// password's address, 0), the callback `0x847FE0` and 10000. The exe's copy into the global has no bound.
pub fn request_login(host: &mut dyn SdkHost, saved_name: &mut Vec<u8>, name: &[u8], owner: u32) -> bool {
    let buffer = host.string_buffer(0x400);
    let name = c_string(name);
    saved_name.clear();
    saved_name.extend_from_slice(name);
    let mut product = [0u8; 32];
    product[..21].copy_from_slice(b"GAME-MERCENARIES2-WIF");
    let mut platform = [0u8; 8];
    platform[..2].copy_from_slice(b"PC");
    let core = host.core();
    let builder = host.vcall(core, 4, &[]) as u32;
    host.vcall_data(
        builder,
        0x18,
        &[
            Arg::Word(buffer),
            Arg::Data(name),
            Arg::Data(&product),
            Arg::Data(&platform),
            Arg::Word(NAME_ADDR),
            Arg::Word(PASSWORD_ADDR),
            Arg::Word(0),
        ],
    );
    let sdk = host.vcall(core, 4, &[]) as u32;
    let sender = host.vcall(sdk, 4, &[]) as u32;
    let callback = callback(owner, 0x0084_7FE0);
    host.vcall_data(sender, 8, &[Arg::Word(buffer), Arg::Data(&callback), Arg::Word(0), Arg::Word(0x2710)]);
    host.string_buffer_drop(buffer);
    true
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
