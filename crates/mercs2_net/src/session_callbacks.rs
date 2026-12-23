//! The network manager's lobby and FESL callback handlers: slots of its vtable `0xBCFE84` that post net events
//! `0x15..0x61` and pick the front end's message (exe `0x6CA880..0x6CB3C0`, `0x6CC140..0x6CCB00`), as methods of
//! [`crate::session::Session`].
//!
//! A handler builds its event in a stack buffer and hands it to one of two queue posts of another area:
//! `0x4BDDA0` copies `0x48` dwords ([`EventPost::Wide`]) and `0x4BDE40` copies `0x34` dwords ([`EventPost::Narrow`]).
//! Neither post is ported, so each handler here logs one `[unported]` line where the exe calls it and returns the event
//! it would have handed over. The exe leaves every word of the buffer it does not write as it was on the stack;
//! [`NetEvent`] keeps which bytes the handler wrote.

use crate::session::{NetArg, NetHost, RECORD_SIZE, Session, c_str, strncpy_into};

/// Bytes the wide post `0x4BDDA0` copies (`mov ecx,0x48; rep movsd`).
pub const WIDE_EVENT_SIZE: usize = 0x120;
/// Bytes the narrow post `0x4BDE40` copies (`mov ecx,0x34; rep movsd`).
pub const NARROW_EVENT_SIZE: usize = 0xD0;
/// The length every handler passes to `strncpy` for a name field.
pub const NAME_LEN: usize = 0x3F;

/// Which queue post an event goes through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventPost {
    /// `0x4BDDA0`: [`WIDE_EVENT_SIZE`] bytes.
    Wide,
    /// `0x4BDE40`: [`NARROW_EVENT_SIZE`] bytes.
    Narrow,
}

impl EventPost {
    /// The bytes the post copies.
    pub fn size(self) -> usize {
        match self {
            EventPost::Wide => WIDE_EVENT_SIZE,
            EventPost::Narrow => NARROW_EVENT_SIZE,
        }
    }

    /// The post's address in the exe.
    pub fn address(self) -> u32 {
        match self {
            EventPost::Wide => 0x004B_DDA0,
            EventPost::Narrow => 0x004B_DE40,
        }
    }
}

/// An event buffer as a handler hands it to a queue post: the bytes of its stack buffer that the handler wrote, and which
/// bytes those are (the rest is whatever was on the stack, so it is zero here and marked unwritten).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetEvent {
    post: EventPost,
    bytes: Vec<u8>,
    written: Vec<bool>,
}

impl NetEvent {
    fn new(post: EventPost, event_type: u32) -> NetEvent {
        let mut e = NetEvent { post, bytes: vec![0; WIDE_EVENT_SIZE], written: vec![false; WIDE_EVENT_SIZE] };
        e.put_u32(0, event_type);
        e
    }

    fn put_u8(&mut self, offset: usize, value: u8) {
        self.bytes[offset] = value;
        self.written[offset] = true;
    }

    fn put_u32(&mut self, offset: usize, value: u32) {
        for (i, b) in value.to_le_bytes().into_iter().enumerate() {
            self.put_u8(offset + i, b);
        }
    }

    /// `strncpy(buffer + offset, source, 0x3F)`: the bytes of `source` up to its NUL (or [`NAME_LEN`] of them), then NULs up to
    /// [`NAME_LEN`] bytes in all. A `source` that ends without a NUL ends the string there.
    fn put_name(&mut self, offset: usize, source: &[u8]) {
        let len = source.iter().take(NAME_LEN).take_while(|b| **b != 0).count();
        for i in 0..NAME_LEN {
            self.put_u8(offset + i, source.get(i).copied().filter(|_| i < len).unwrap_or(0));
        }
    }

    /// The same buffer handed to the other post (the exe posts one stack buffer twice with new words in it).
    fn repost(&self, post: EventPost) -> NetEvent {
        NetEvent { post, bytes: self.bytes.clone(), written: self.written.clone() }
    }

    /// The queue post the handler calls.
    pub fn post(&self) -> EventPost {
        self.post
    }

    /// The event type, the first word of the buffer.
    pub fn event_type(&self) -> u32 {
        self.word(0)
    }

    /// The posted buffer, [`EventPost::size`] bytes.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.post.size()]
    }

    /// Whether the handler wrote byte `offset` of the buffer.
    pub fn is_written(&self, offset: usize) -> bool {
        self.written.get(offset).copied().unwrap_or(false)
    }

    /// The little-endian word at byte `offset`.
    pub fn word(&self, offset: usize) -> u32 {
        u32::from_le_bytes([self.bytes[offset], self.bytes[offset + 1], self.bytes[offset + 2], self.bytes[offset + 3]])
    }

    fn log_post(&self, by: u32) {
        println!("[unported] 0x{:08X} post of event 0x{:X} by 0x{:X}", self.post.address(), self.event_type(), by);
    }
}

/// Hand `event` to its queue post through the host, as the bytes the handler wrote.
fn send(host: &mut dyn NetHost, event: &NetEvent) {
    let written: Vec<(u32, u8, u32)> =
        (0..event.post().size()).filter(|i| event.is_written(*i)).map(|i| (i as u32, 1, u32::from(event.bytes()[i]))).collect();
    host.call(event.post().address(), &[NetArg::Record(&written)]);
}

/// One Scaleform number argument of an invoke list, as the exe builds it on the stack: the type word 3 at `at` and the
/// double at `at + 8`.
fn push_number(list: &mut Vec<(u32, u8, u32)>, at: u32, value: f64) {
    let bits = value.to_bits();
    list.extend([(at, 4, 3), (at + 8, 4, bits as u32), (at + 12, 4, (bits >> 32) as u32)]);
}

fn posted(event: NetEvent, by: u32) -> NetEvent {
    event.log_post(by);
    event
}

/// What `0x6CC450` hands to the event builder `0x6B37C0` (not ported): `eax` and the nine stack words after the pointer to
/// the builder's 0x120-byte local buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuilderCall {
    /// `eax` at the call: the function's stack argument 0.
    pub eax: u32,
    /// The stack words after the buffer pointer, nearest first: stack arguments 1..=8 and 11.
    pub stack: [u32; 9],
}

impl Session {
    /// `0x6CC450` (`ret 0x3C`, 15 stack arguments; `args` holds arguments 0..=11, the ones it reads): calls the event builder
    /// `0x6B37C0` with `eax` = argument 0 and the stack words arguments 1..=8 and 11, then posts the event the builder returns
    /// through `0x4BDDA0`. The builder and the post are not ported, so the call is returned and the post is left out.
    pub fn post_built_event(args: &[u32; 12]) -> BuilderCall {
        println!("[unported] 0x006B37C0 event builder called by 0x6CC450");
        println!("[unported] 0x004BDDA0 post of the built event by 0x6CC450");
        let mut stack = [0; 9];
        stack[..8].copy_from_slice(&args[1..9]);
        stack[8] = args[11];
        BuilderCall { eax: args[0], stack }
    }

    /// `0x6CC140` (`ret 4`, the argument is not read): posts event `0x57` with no other word.
    pub fn post_event_57() -> NetEvent {
        posted(NetEvent::new(EventPost::Wide, 0x57), 0x6CC140)
    }

    /// `0x6CC4A0` (`ret 4`, the argument is not read): posts event `0x55` with the byte at `+0x4B` zero.
    pub fn post_event_55() -> NetEvent {
        let mut e = NetEvent::new(EventPost::Wide, 0x55);
        e.put_u8(0x4B, 0);
        posted(e, 0x6CC4A0)
    }

    /// `0x6CC520` (`ret 0x30`, 12 stack arguments): when the byte `arg9` is not 0, posts event `0x43` through the narrow
    /// post with `+4` = `strncpy(name, 0x3F)` (`name` is the string `arg7` points to). Then, in the same buffer, sets
    /// `+8` = the low byte of `arg3`, `+0xC` = `arg4`, `+0x10` = `arg10`, `+0x14` = `arg11` and posts event `0x5A` through
    /// the wide post. The exe's store between the two posts is made by [`connect_events`](Self::connect_events), which
    /// is the whole method.
    pub fn post_events_43_5a(arg3: u32, arg4: u32, name: &[u8], arg9: u32, arg10: u32, arg11: u32) -> Vec<NetEvent> {
        let mut events = Vec::new();
        let mut e = NetEvent::new(EventPost::Narrow, 0x43);
        if arg9 as u8 != 0 {
            e.put_name(4, name);
            events.push(posted(e.clone(), 0x6CC520));
        }
        let mut e = e.repost(EventPost::Wide);
        e.put_u32(0, 0x5A);
        e.put_u8(8, arg3 as u8);
        e.put_u32(0xC, arg4);
        e.put_u32(0x10, arg10);
        e.put_u32(0x14, arg11);
        events.push(posted(e, 0x6CC520));
        events
    }

    /// `0x6CC520` (`ecx` = manager + `0x1C`): [`post_events_43_5a`](Self::post_events_43_5a) with its store of 1 in
    /// `+0xF18A`. The posts are left to the caller as events.
    pub fn connect_events(&mut self, arg3: u32, arg4: u32, name: &[u8], arg9: u32, arg10: u32, arg11: u32) -> Vec<NetEvent> {
        self.lobby.field_f18a = 1;
        Session::post_events_43_5a(arg3, arg4, name, arg9, arg10, arg11)
    }

    /// `0x6CCA60` (`ret 0x10`, `ecx` = manager + `0x1C`): `strncpy(+0xF0E5, name, 0x3F)`, player 2's name.
    pub fn set_guest_name(&mut self, name: &[u8]) {
        self.set_player2_name(name);
    }

    /// `0x6CC170` (`ret 4`, the stack word unused, `ecx` = manager + `0x1C`): with `+0x15C` == 1 calls `0x841330` (`esi` =
    /// the transport) when there is one, then sets `+0x15C` to 0.
    pub fn end_pending(&mut self, host: &mut dyn NetHost) {
        if self.lobby.flag_15c != 1 {
            return;
        }
        if self.connection.is_some() {
            host.call(0x841330, &[NetArg::Transport]);
        }
        self.lobby.flag_15c = 0;
    }

    /// `0x6CAEA0` (`ret 4`, `ecx` = manager + `0x18`, `record` = the stack word, at least `0x48` bytes): with
    /// `[0x17C0BC8]` == 1 sets `+0xF125` to 0; then [`ready`](Self::ready) and the byte `record+0x47` set post event `0x39`
    /// through the narrow post. The exe reads `record` only once the guard holds; `record_47` is that byte.
    pub fn report_member(&mut self, host: &mut dyn NetHost, record_47: u8) {
        if host.load(0x17C0BC8, 4) != 1 {
            return;
        }
        self.lobby.field_f125 = 0;
        if self.ready(host) && record_47 != 0 {
            send(host, &NetEvent::new(EventPost::Narrow, 0x39));
        }
    }

    /// `0x6CADD0` (`ret 4`, the stack word unused, `ecx` = manager + `0x18`): posts event `0x52` through the wide post.
    /// Then, when [`ready`](Self::ready) does not hold, asks `0x615680` with `0xBCFDD0` ("onlineLobbyNotSignedInToLive")
    /// and stores `0x1A` in `[0x1175FE4]` on a non-zero answer; otherwise, unless `[0x17C0DE9]` is set, calls `0x843F60` with
    /// the inner object + `0xEC` on the stack.
    pub fn open_online_lobby(&self, host: &mut dyn NetHost) {
        send(host, &NetEvent::new(EventPost::Wide, 0x52));
        if !self.ready(host) {
            if Session::ask(host, 0x1A7C_4871, 0x62CD_398D, 0xBC_FDD0, 0x4C75_712E) {
                host.store(0x117_5FE4, 0x1A);
            }
            return;
        }
        if host.load(0x17C_0DE9, 1) & 0xFF == 0 {
            host.call(0x843F60, &[NetArg::Inner(0xEC)]);
        }
    }

    /// `0x6CC690` (`ret 0x3C`, 15 stack arguments, `ecx` = manager + `0x1C`): appends a record to `+0x1C8` (count
    /// `+0x1C4`) and posts event `0x5C` through the wide post. `name`, `name_b` and `name_c` are the strings arguments 1, 3
    /// and 4 point to; `args` are the argument words.
    pub fn add_listed_game(&mut self, host: &mut dyn NetHost, args: &[u32; 15], name: &[u8], name_b: &[u8], name_c: &[u8]) {
        let words = [args[5], args[6], args[12], args[13], args[14]];
        self.push_record([name, name_b, name_c], words, [args[8] as u8, args[11] as u8]);
        let mut e = NetEvent::new(EventPost::Wide, 0x5C);
        e.put_name(8, name);
        e.put_u32(0x50, args[5]);
        e.put_name(0x54, name_c);
        e.put_u32(0x94, args[12]);
        e.put_u32(0x98, args[13]);
        e.put_u32(0x9C, args[14]);
        send(host, &e);
    }

    /// One record of `+0x1C8`: the three names (`strncpy`, `0x3F` bytes) at `+0`, `+0x40` and `+0x80`, the dwords `words` at
    /// `+0xC0`, `+0xC4`, `+0xCC`, `+0xD0`, `+0xD4` and the bytes `bytes` at `+0xC8`, `+0xC9`. The exe writes into the slot
    /// after the last record and leaves its other bytes (`+0x3F`, `+0x7F`, `+0xBF`, `+0xCA`, `+0xCB`) as they were; here the
    /// slot is new and they are zero, as the reset leaves them but for `+0xCA` and `+0xCB`. The exe does not test the 256
    /// records' room.
    fn push_record(&mut self, names: [&[u8]; 3], words: [u32; 5], bytes: [u8; 2]) {
        let mut record = [0u8; RECORD_SIZE];
        for (i, name) in names.into_iter().enumerate() {
            strncpy_into(&mut record[i * 0x40..i * 0x40 + NAME_LEN], name, NAME_LEN);
        }
        for (offset, word) in [0xC0, 0xC4, 0xCC, 0xD0, 0xD4].into_iter().zip(words) {
            record[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
        }
        record[0xC8..0xCA].copy_from_slice(&bytes);
        self.records.push(record);
    }

    /// `0x6CC240` (`ret 0x40`, 16 stack arguments, `ecx` = manager + `0x1C`). `first` is the byte argument 0 points to, or
    /// `None` when argument 0 is null; `names` are the strings arguments 1, 3 and 4 point to.
    ///
    /// With a null argument 0, or a zero byte there while `[[0x1175CDC]+0x61]` is set, asks `0x615680` with `0xBBC38C`
    /// ("errorCouldNotJoinGame") and stores `0x1D` in `[0x1175FE4]` on a non-zero answer. With a zero byte and that flag
    /// clear, builds an event with `0x6B3710` and posts the pointer it returns through `0x4BDDA0`. With a non-zero byte:
    /// when the low byte of argument 12 is 1 and `0x6B5840` (`eax` = `[0x117613C]`, argument 3) answers 0, nothing more;
    /// otherwise appends a record to `+0x1C8`, then builds and posts the same way. The builder gets `eax` = argument 0 and
    /// the stack words arguments 1..=9 and 12 after its buffer pointer.
    pub fn join_listed_game(&mut self, host: &mut dyn NetHost, args: &[u32; 16], first: Option<u8>, names: [&[u8]; 3]) {
        let refused = match first {
            None => true,
            Some(0) => {
                let flags = host.load(0x117_5CDC, 4);
                host.load(flags.wrapping_add(0x61), 1) & 0xFF != 0
            }
            Some(_) => false,
        };
        if refused {
            if Session::ask(host, 0x1A7C_4871, 0xE0F5_D1DC, 0xBB_C38C, 0x4C75_712E) {
                host.store(0x117_5FE4, 0x1D);
            }
            return;
        }
        if first != Some(0) {
            if args[12] as u8 == 1 {
                let eax = host.load(0x117_613C, 4);
                if host.call(0x6B5840, &[NetArg::Word(eax), NetArg::Word(args[3])]) & 0xFF == 0 {
                    return;
                }
            }
            let words = [args[5], args[6], args[13], args[14], args[15]];
            self.push_record(names, words, [args[8] as u8, args[12] as u8]);
        }
        let mut builder = [NetArg::Word(args[0]); 11];
        for (slot, arg) in builder[1..10].iter_mut().zip(&args[1..10]) {
            *slot = NetArg::Word(*arg);
        }
        builder[10] = NetArg::Word(args[12]);
        let event = host.call(0x6B3710, &builder);
        host.call(EventPost::Wide.address(), &[NetArg::Word(event)]);
    }

    /// `0x6CA9E0` (`ret 4`, `ecx` = manager + `0x14`, `name` = the stack word): with `[0x17C0BC8]` == 1 and `[0xDFBD74]`
    /// set. When `+0x1BD` is set asks `0x615680` with `0xBCFDAC` ("unlockSuccess") and stores `0x24` in `[0x1175FE4]` on a
    /// non-zero answer. Otherwise, [`connected`](Self::connected): keeps the bytes of `name` that the C runtime's `isalnum`
    /// (the import `[0xB053A8]`, "C" locale) accepts and calls `0x846990` with the inner object + `0x38` and that string.
    pub fn redeem_code(&self, host: &mut dyn NetHost, name: &[u8]) {
        if host.load(0x17C0BC8, 4) != 1 || host.load(0xDFBD74, 1) & 0xFF == 0 {
            return;
        }
        if self.lobby.field_1bd != 0 {
            if Session::ask(host, 0x1A7C_4871, 0xB725_572E, 0xBC_FDAC, 0x4C75_712E) {
                host.store(0x117_5FE4, 0x24);
            }
            return;
        }
        if self.connection.is_none() || !self.connected(true) {
            return;
        }
        let code: Vec<u8> = c_str(name).iter().copied().filter(u8::is_ascii_alphanumeric).collect();
        host.call(0x846990, &[NetArg::Inner(0x38), NetArg::Bytes(&code)]);
    }

    /// `0x6CA880` (`ret 4`, `ecx` = manager + `0x14`, `arg` = the stack word): with [`ready`](Self::ready), `+0x170` 0 or 2, a
    /// shell movie from `0x609940([0x1175FB0])` whose `+0x1E8` is 3, and `+0x1BC` clear. When `+0x1B8 + 0x1E` is not less than
    /// `+0x174 + 0x5A` (signed), invokes `removeLeaderboardEntries` (`0xBCFD90`) through `0x61C550` with the two numbers
    /// `+0x174` and `+0x1B8 - +0x174 - 0x3B`, and sets `+0x174` to `+0x1B8 - 0x3B`. Then sets `+0x1BC` to 1, calls `0x8468F0`
    /// with the inner object + `0x38`, `arg`, `0x1E` and `edi` = `+0x1B8 + 1`, and invokes `pleaseWaitStart` (`0xBCFD80`).
    pub fn request_leaderboard_page(&mut self, host: &mut dyn NetHost, arg: u32) {
        if !self.ready(host) || !matches!(self.lobby.field_170, 0 | 2) {
            return;
        }
        let shell = host.load(0x117_5FB0, 4);
        let movie = host.call(0x609940, &[NetArg::Word(shell)]);
        if movie == 0 || host.load(movie.wrapping_add(0x1E8), 4) != 3 || self.lobby.field_1bc != 0 {
            return;
        }
        let (first, last) = (self.lobby.field_174, self.lobby.field_1b8);
        if (last.wrapping_add(0x1E) as i32) >= (first.wrapping_add(0x5A) as i32) {
            let numbers = [first as i32, last.wrapping_sub(first).wrapping_sub(0x3B) as i32];
            let mut list = Vec::new();
            for (i, n) in numbers.into_iter().enumerate() {
                push_number(&mut list, 0x10 * i as u32, f64::from(n));
            }
            host.call(0x61C550, &[NetArg::Record(&list), NetArg::Word(2), NetArg::Word(0), NetArg::Word(movie), NetArg::Word(0xBC_FD90)]);
            self.lobby.field_174 = last.wrapping_sub(0x3B);
        }
        self.lobby.field_1bc = 1;
        let edi = self.lobby.field_1b8.wrapping_add(1);
        host.call(0x8468F0, &[NetArg::Inner(0x38), NetArg::Word(arg), NetArg::Word(0x1E), NetArg::Word(edi)]);
        host.call(0x61C550, &[NetArg::Word(0), NetArg::Word(0), NetArg::Word(0), NetArg::Word(movie), NetArg::Word(0xBC_FD80)]);
    }

    /// `0x6CC5A0` (`ret 0x14`; stack arguments 2 and 3 are read): posts event `0x59` with `+8` = the low byte of `arg2` and
    /// `+0xC` = `arg3`.
    pub fn post_event_59(arg2: u32, arg3: u32) -> NetEvent {
        let mut e = NetEvent::new(EventPost::Wide, 0x59);
        e.put_u8(8, arg2 as u8);
        e.put_u32(0xC, arg3);
        posted(e, 0x6CC5A0)
    }

    /// `0x6CC5E0` (no stack argument): posts event `0x5D` with no other word.
    pub fn post_event_5d() -> NetEvent {
        posted(NetEvent::new(EventPost::Wide, 0x5D), 0x6CC5E0)
    }

    /// `0x6CC610` (`ret 0x10`): `object_28` is the dword at `+0x28` of the object `arg0` points to. When it equals `arg1`,
    /// posts event `0x15` with `+8` = `arg3`; otherwise posts nothing.
    pub fn post_event_15(object_28: u32, arg1: u32, arg3: u32) -> Option<NetEvent> {
        if arg1 != object_28 {
            return None;
        }
        let mut e = NetEvent::new(EventPost::Wide, 0x15);
        e.put_u32(8, arg3);
        Some(posted(e, 0x6CC610))
    }

    /// `0x6CC650` (`ret 0xC`): posts event `0x5B` with `+8` = the low byte of `arg0`, `+9` = the low byte of `arg1` and
    /// `+0xC` = `arg2`.
    pub fn post_event_5b(arg0: u32, arg1: u32, arg2: u32) -> NetEvent {
        let mut e = NetEvent::new(EventPost::Wide, 0x5B);
        e.put_u8(8, arg0 as u8);
        e.put_u8(9, arg1 as u8);
        e.put_u32(0xC, arg2);
        posted(e, 0x6CC650)
    }

    /// `0x6CC800` (`ret 4`): the sample's multiplayer session code. Posts event `0x5E` with `+8` = `arg0`.
    pub fn post_event_5e(arg0: u32) -> NetEvent {
        let mut e = NetEvent::new(EventPost::Wide, 0x5E);
        e.put_u32(8, arg0);
        posted(e, 0x6CC800)
    }

    /// `0x6CC830` (`ret 0xC`): posts event `0x5F` with `+8` = `arg0`, `+0xC` = the float `arg1` (`movss`, bits kept) and
    /// `+0x10` = `strncpy(name, 0x3F)` where `name` is the string `arg2` points to.
    pub fn post_event_5f(arg0: u32, arg1: f32, name: &[u8]) -> NetEvent {
        let mut e = NetEvent::new(EventPost::Wide, 0x5F);
        e.put_u32(8, arg0);
        e.put_u32(0xC, arg1.to_bits());
        e.put_name(0x10, name);
        posted(e, 0x6CC830)
    }

    /// `0x6CC880` (`ret 0x14`): posts event `0x60` with `+8` = `arg0`, `+0xC` = `arg1`, `+0x10` = the float `arg2` (`movss`,
    /// bits kept), `+0x14` = `strncpy(name_a, 0x3F)` and `+0x54` = `strncpy(name_b, 0x3F)`.
    pub fn post_event_60(arg0: u32, arg1: u32, arg2: f32, name_a: &[u8], name_b: &[u8]) -> NetEvent {
        let mut e = NetEvent::new(EventPost::Wide, 0x60);
        e.put_u32(8, arg0);
        e.put_u32(0xC, arg1);
        e.put_u32(0x10, arg2.to_bits());
        e.put_name(0x14, name_a);
        e.put_name(0x54, name_b);
        posted(e, 0x6CC880)
    }

    /// `0x6CC8F0` (no stack argument): posts event `0x61` with no other word.
    pub fn post_event_61() -> NetEvent {
        posted(NetEvent::new(EventPost::Wide, 0x61), 0x6CC8F0)
    }
}
