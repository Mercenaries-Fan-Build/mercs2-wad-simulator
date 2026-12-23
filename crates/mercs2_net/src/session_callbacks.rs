//! The network manager's lobby and FESL callback handlers: slots of its vtable `0xBCFE84` that post net events
//! `0x15..0x61` and pick the front end's message (exe `0x6CA880..0x6CB3C0`, `0x6CC140..0x6CCB00`), as methods of
//! [`crate::session::Session`].
//!
//! A handler builds its event in a stack buffer and hands it to one of two queue posts of another area:
//! `0x4BDDA0` copies `0x48` dwords ([`EventPost::Wide`]) and `0x4BDE40` copies `0x34` dwords ([`EventPost::Narrow`]).
//! Neither post is ported, so each handler here logs one `[unported]` line where the exe calls it and returns the event
//! it would have handed over. The exe leaves every word of the buffer it does not write as it was on the stack;
//! [`NetEvent`] keeps which bytes the handler wrote.

use crate::session::{NetArg, NetHost, NetHostFill, RECORD_SIZE, Session, c_str, strncpy_into};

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

/// The shell movie `0x609940([0x1175FB0])` answers, when it is not null and the dword at its `+0x1E8` is 3.
pub(crate) fn shell_movie(host: &mut dyn NetHost) -> Option<u32> {
    let shell = host.load(0x117_5FB0, 4);
    let movie = host.call(0x609940, &[NetArg::Word(shell)]);
    (movie != 0 && host.load(movie.wrapping_add(0x1E8), 4) == 3).then_some(movie)
}

/// `0x61C550` (`esi` = `movie`, `edi` = `method`; stack words: the argument list, its count, 0): invoke `method` on the movie.
/// With no arguments the list word is 0.
pub(crate) fn invoke(host: &mut dyn NetHost, movie: u32, method: u32, list: &[(u32, u8, u32)], count: u32) {
    let list = if count == 0 { NetArg::Word(0) } else { NetArg::Record(list) };
    host.call(0x61C550, &[list, NetArg::Word(count), NetArg::Word(0), NetArg::Word(movie), NetArg::Word(method)]);
}

/// One Scaleform number argument of an invoke list, as the exe builds it on the stack: the type word 3 at `at` and the
/// double at `at + 8`.
pub(crate) fn push_number(list: &mut Vec<(u32, u8, u32)>, at: u32, value: f64) {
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

    /// `0x6CC450` with both calls made through the host: `0x6B37C0` with `eax` = argument 0 and the stack words of
    /// [`post_built_event`](Self::post_built_event) after its buffer pointer, then the post `0x4BDDA0` with the pointer
    /// the builder returns.
    pub fn post_built_event_through(host: &mut dyn NetHost, args: &[u32; 12]) {
        let mut builder = [NetArg::Word(args[0]); 10];
        for (slot, arg) in builder[1..9].iter_mut().zip(&args[1..9]) {
            *slot = NetArg::Word(*arg);
        }
        builder[9] = NetArg::Word(args[11]);
        let event = host.call(0x6B37C0, &builder);
        host.call(EventPost::Wide.address(), &[NetArg::Word(event)]);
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

    /// `0x6CAF20` (`ret 4`, `ecx` = manager + `0x18`; the stack word points to the result: a byte `done` and the dword
    /// `reason` at `+4`).
    ///
    /// With `done` set: `+0x159` = 1; posts events `0x44` and `0x39` through `0x4BDE40`. With `+0x15A` 1 it calls
    /// `0x841370` (stack words: the addresses of the record `+0x78`, of `+0xB8` and of `+0xF8`, the bytes
    /// `[[0x1176054]+0x61]` and `+0xB5`, 0; `cl` = whether the bytes `[0x17C0DE8]` and `[0xDF67F4]` are both set, `dl` =
    /// the byte `[0xDFC365]`, `esi` = the transport) and sets `+0x15B`; otherwise it sets `+0x15A`. Posts event `0x48`
    /// with `strncpy(+4, 0x1175AB8, 0x3F)`. With the string `0x464230(0x4F51A22D)` answers and a shell movie from
    /// `0x609940([0x1175FB0])` whose `+0x1E8` is 3, invokes `connectingDisplay` (`0xBCFDBC`) with it. Sets `+0x1C0` to
    /// 0.0, and with the movie asked for again invokes `0xBBC688` with the boolean false.
    ///
    /// With `done` clear: `+0x154` = `reason`. With `[inner+8]` set, `[inner+0x1C]` picks a hash for `0xFFFFFF23`,
    /// `0xFFFFFF5B`, `0x65`, `0x66`, `0x67`, `0x78` and `0xFA`; otherwise the hash is `0xDE375957` and, with a shell
    /// movie, `0xBCFCF4` is invoked with no argument (the list pointer is on the stack, its first word 0). With
    /// `[0xDFBD8A]` clear the hash is queued as message `0xF` of the front end's queue ([`post_front_end_message_11`]'s).
    /// Then, with a shell movie, `0xBBC688` is invoked with the boolean true. The exe reads the transport without a test;
    /// the port stops after `+0x154` when there is none.
    ///
    /// [`post_front_end_message_11`]: Session::post_front_end_message_11
    pub fn session_result(&mut self, host: &mut dyn NetHost, done: u8, reason: u32) {
        if done != 0 {
            self.lobby.flag_159 = 1;
            let mut event = NetEvent::new(EventPost::Narrow, 0x44);
            send(host, &event);
            event.put_u32(0, 0x39);
            send(host, &event);
            if self.lobby.flag_15a == 1 {
                let flag = host.load(0x17C_0DE8, 1) & 0xFF != 0 && host.load(0xDF_67F4, 1) & 0xFF != 0;
                let game = host.load(0x117_6054, 4);
                let byte_b5 = host.load(game.wrapping_add(0xB5), 1) & 0xFF;
                let byte_61 = host.load(game.wrapping_add(0x61), 1) & 0xFF;
                let byte_c365 = host.load(0xDF_C365, 1) & 0xFF;
                if self.connection.is_some() {
                    let record = self.lobby.record_78;
                    host.call(
                        0x841370,
                        &[
                            NetArg::Bytes(&record),
                            NetArg::Bytes(c_str(&record[0x40..])),
                            NetArg::Bytes(c_str(&record[0x80..])),
                            NetArg::Word(byte_61),
                            NetArg::Word(byte_b5),
                            NetArg::Word(0),
                            NetArg::Word(u32::from(flag)),
                            NetArg::Word(byte_c365),
                            NetArg::Transport,
                        ],
                    );
                }
                self.lobby.flag_15b = 1;
            } else {
                self.lobby.flag_15a = 1;
            }
            event.put_u32(0, 0x48);
            let mut level = Vec::new();
            while level.len() < NAME_LEN {
                let byte = host.load(0x117_5AB8 + level.len() as u32, 1) as u8;
                if byte == 0 {
                    break;
                }
                level.push(byte);
            }
            event.put_name(4, &level);
            send(host, &event);
            let text = host.call(0x464230, &[NetArg::Word(0x4F51_A22D)]);
            if let Some(movie) = shell_movie(host) {
                if text != 0 {
                    invoke(host, movie, 0xBC_FDBC, &[(0, 4, 5), (8, 4, text)], 1);
                }
            }
            self.lobby.field_1c0 = 0;
            if let Some(movie) = shell_movie(host) {
                invoke(host, movie, 0xBB_C688, &[(0, 4, 2), (8, 1, 0)], 1);
            }
            return;
        }
        self.lobby.field_154 = reason;
        if self.connection.is_none() {
            return;
        }
        let code = (self.transport.inner_ready != 0).then_some(self.transport.field_1c);
        let hash = match code {
            Some(0xFFFF_FF23) => 0x0AD7_E491,
            Some(0xFFFF_FF5B) => 0xD6F8_D178,
            Some(0x65) => 0xDB23_598B,
            Some(0x66) => 0x2C18_D3CE,
            Some(0x67) => 0x2994_CA42,
            Some(0x78) => 0x2E0C_603A,
            Some(0xFA) => 0x0D1B_343C,
            _ => {
                if let Some(movie) = shell_movie(host) {
                    // the list pointer is the stack's, not 0 as for the other invokes with no argument
                    host.call(
                        0x61C550,
                        &[NetArg::Record(&[(0, 4, 0)]), NetArg::Word(0), NetArg::Word(0), NetArg::Word(movie), NetArg::Word(0xBC_FCF4)],
                    );
                }
                0xDE37_5957
            }
        };
        if host.load(0xDF_BD8A, 1) & 0xFF == 0 {
            Session::push_front_end_message(host, 0xF, hash);
        }
        if let Some(movie) = shell_movie(host) {
            invoke(host, movie, 0xBB_C688, &[(0, 4, 2), (8, 1, 1)], 1);
        }
    }

    /// `0x6CB1B0` (`ret 4`, the stack word unused, `ecx` = manager + `0x18`): the connection ended.
    ///
    /// With `[0xDFBD8A]` 1 clears the byte `[0x1175FFE]`; when the dword at `[0x1175C7C]+4` is `0x51BFF7B1`, `+0x15A` = 0.
    /// With a shell movie from `0x609940([0x1175FB0])` whose `+0x1E8` is 3, invokes `0xBBC688` with the boolean true.
    /// Calls `0x6C9640` (`eax` = the manager), then clears the bytes `[0xEDB198]`, `[0xEDB158]` and `[0x1175FBF]`.
    ///
    /// With `[0xDFBD8A]` and `[0xDFBD78]` set: logs `[0xea0d6da3]` (`0x60A120`; `*NULL*`, `0xBCFDF0`, when
    /// `0x464230(0xEA0D6DA3)` answers 0); with `[0xDFBD75]` set calls `0x841450` (`eax` = the transport; the stack word
    /// `[[transport+0x28]+0x7C]`, 0 when `+0x28` is null) and then the virtual `+0x20` of the object at transport `+0x24`
    /// with 1.
    ///
    /// Otherwise with `[0xDFBD77]` set: `+0xDA64` = 1 and, with an object at `[[0x1176184]+0x24]`, `0x6CCE70` (`edi` =
    /// the object). Otherwise, with `[0xDFBD8A]` clear: with a shell movie and the string `0x464230(0xEA0D6DA3)` answers,
    /// `connectingDisplay` (`0xBCFDBC`) is invoked with it; with the byte `[0x1175FBE]` set `0x6158C0` is called; and with
    /// the movie asked for again `0xBBC3B4` is invoked with no argument (the list pointer is on the stack, its first word
    /// 0). The exe reads the transport without a test; the port leaves out the two calls on it when there is none.
    pub fn connection_ended<H: NetHostFill>(&mut self, host: &mut H) {
        let logs = host.load(0xDF_BD8A, 1) & 0xFF;
        if logs == 1 {
            host.store_byte(0x117_5FFE, 0);
        }
        let screen = host.load(0x117_5C7C, 4);
        if screen != 0 && host.load(screen.wrapping_add(4), 4) == 0x51BF_F7B1 {
            self.lobby.flag_15a = 0;
        }
        if let Some(movie) = shell_movie(host) {
            invoke(host, movie, 0xBB_C688, &[(0, 4, 2), (8, 1, 1)], 1);
        }
        host.call_writing(0x6C9640, &[NetArg::Manager], &mut self.connection, &mut self.transport, &mut self.records);
        let logs = host.load(0xDF_BD8A, 1) & 0xFF != 0;
        for address in [0xED_B198, 0xED_B158, 0x117_5FBF] {
            host.store_byte(address, 0);
        }
        if logs && host.load(0xDF_BD78, 1) & 0xFF != 0 {
            let text: &[u8] = if host.call(0x464230, &[NetArg::Word(0xEA0D_6DA3)]) != 0 { b"[0xea0d6da3]" } else { b"*NULL*" };
            host.call(0x60A120, &[NetArg::Bytes(text)]);
            if host.load(0xDF_BD75, 1) & 0xFF == 0 || self.connection.is_none() {
                return;
            }
            host.call(0x841450, &[NetArg::Transport, NetArg::Word(self.transport.peer_7c)]);
            let endpoint = self.transport.endpoint_24;
            let vtable = host.load(endpoint, 4);
            let function = host.load(vtable.wrapping_add(0x20), 4);
            host.call(function, &[NetArg::Word(endpoint), NetArg::Word(1)]);
        } else if host.load(0xDF_BD77, 1) & 0xFF != 0 {
            self.lobby.field_da64 = 1;
            let holder = host.load(0x117_6184, 4);
            let object = host.load(holder.wrapping_add(0x24), 4);
            if object != 0 {
                host.call(0x6CCE70, &[NetArg::Word(object)]);
            }
        } else if !logs {
            let text = host.call(0x464230, &[NetArg::Word(0xEA0D_6DA3)]);
            if let Some(movie) = shell_movie(host) {
                if text != 0 {
                    invoke(host, movie, 0xBC_FDBC, &[(0, 4, 5), (8, 4, text)], 1);
                }
            }
            if host.load(0x117_5FBE, 1) & 0xFF != 0 {
                host.call(0x6158C0, &[]);
            }
            if let Some(movie) = shell_movie(host) {
                host.call(
                    0x61C550,
                    &[NetArg::Record(&[(0, 4, 0)]), NetArg::Word(0), NetArg::Word(0), NetArg::Word(movie), NetArg::Word(0xBB_C3B4)],
                );
            }
        }
    }

    /// Push `id` and `argument` on the front end's queue when it has room: `[0x1175FEC]` entries (tested signed against 8)
    /// of the pairs at `0xEDB118`.
    fn push_front_end_message(host: &mut dyn NetHost, id: u32, argument: u32) {
        let n = host.load(0x117_5FEC, 4);
        if (n as i32) < 8 {
            host.store(0xED_B118u32.wrapping_add(n.wrapping_mul(8)), id);
            host.store(0xED_B11Cu32.wrapping_add(n.wrapping_mul(8)), argument);
            host.store(0x117_5FEC, n.wrapping_add(1));
        }
    }

    /// `0x6CAEA0` (`ret 4`, `ecx` = manager + `0x18`, `record` = the stack word, at least `0x48` bytes): with
    /// `[0x17C0BC8]` == 1 sets `+0xF125` to 0; then [`ready`](Self::ready) and the byte `record+0x47` set post event `0x39`
    /// through the narrow post. The exe reads `record` only once the guard holds; `record_47` is that byte.
    pub fn report_member(&mut self, host: &mut dyn NetHost, record_47: u8) {
        if self.net_mode != 1 {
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
        if self.net_mode != 1 || host.load(0xDFBD74, 1) & 0xFF == 0 {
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

    /// `0x6CCA30` (`ret 8`, `ecx` = manager + `0x1C`): with `[0x17C0BC8]` == 1, `[0xDFBD74]` set and `arg0` 0, stores the low
    /// byte of `arg1` at `+0x1BD`.
    pub fn set_unlock_done(&mut self, host: &mut dyn NetHost, arg0: u32, arg1: u32) {
        if self.net_mode == 1 && host.load(0xDFBD74, 1) & 0xFF != 0 && arg0 == 0 {
            self.lobby.field_1bd = arg1 as u8;
        }
    }

    /// `0x6CCA80` (`ret 0xC`, the stack words unused, `ecx` = manager + `0x1C`): with `[0xDFBD78]` set, clears `+0xF125`,
    /// formats `"[0x%08x:%s]"` (`0xBCFE78`) with `0xE1E43206` when the byte was set (`0x11C7A890` when not) and the string at
    /// `0xEDB1D8` into a `0x80`-byte buffer (`_snprintf`, `[0xB05304]`, at most `0x7F` bytes, the last byte 0) and hands it
    /// to `0x60A120`. Then, always, `memset(+0xF0E5, 0, 0x40)`: player 2's name.
    pub fn drop_guest(&mut self, host: &mut dyn NetHost) {
        if host.load(0xDF_BD78, 1) & 0xFF != 0 {
            let was = std::mem::replace(&mut self.lobby.field_f125, 0);
            let hash: u32 = if was != 0 { 0xE1E4_3206 } else { 0x11C7_A890 };
            let mut text = format!("[0x{hash:08x}:").into_bytes();
            let mut at = 0xED_B1D8;
            while text.len() < 0x7F {
                let byte = host.load(at, 1) as u8;
                if byte == 0 {
                    break;
                }
                text.push(byte);
                at += 1;
            }
            text.push(b']');
            text.truncate(0x7F);
            host.call(0x60A120, &[NetArg::Bytes(&text)]);
        }
        self.player2_name.clear();
    }

    /// `0x6CC4D0` (`ret 8`, the stack words unused): when the byte `[[0x1175CDC]+0x61]` is set, pushes message `0x11` with
    /// argument 0 on the front end's queue (`[0x1175FEC]` entries of the 8 at `0xEDB118`, id then argument); otherwise clears
    /// the byte `[0xCFB58B]` and sets the byte `[0x1175FBF]`.
    pub fn post_front_end_message_11(host: &mut dyn NetHost) {
        let flags = host.load(0x117_5CDC, 4);
        if host.load(flags.wrapping_add(0x61), 1) & 0xFF != 0 {
            Session::push_front_end_message(host, 0x11, 0);
        } else {
            host.store_byte(0xCF_B58B, 0);
            host.store_byte(0x117_5FBF, 1);
        }
    }

    /// `0x6CAB40` (`ret 4`, the stack word unused, `ecx` = manager + `0x14`): with `[0x17C0BC8]` == 1, `[0xDFBD74]` set, a
    /// transport and [`connected`](Self::connected): asks `0x96DAD0` for its object and, when its virtual slot `+0xC` answers
    /// 5, calls `0x844810`.
    pub fn check_session_state(&self, host: &mut dyn NetHost) {
        if self.net_mode != 1 || host.load(0xDFBD74, 1) & 0xFF == 0 || !self.connected(true) {
            return;
        }
        let object = host.call(0x96DAD0, &[]);
        if Session::call_virtual(host, object, 0xC) == 5 {
            host.call(0x844810, &[]);
        }
    }

    /// `0x6CAB90` (`ret 4`, `ecx` = manager + `0x14`): with `[0x17C0BC8]` == 1, `[0xDFBD74]` set,
    /// [`connected`](Self::connected) and the transport's byte `+0x7448` set. `first` is the dword the stack word points to.
    /// Writes into [`Lobby::block_d9c8`](crate::session::Lobby::block_d9c8): `first` at `+0x84`, `[[0x1176054]+0x2C]`,
    /// `+0x30` and `+0x28` at `+0x8C`, `+0x90`, `+0x94`, and `strncpy(+0x40, +0xF149, 0x3F)`. Then calls `0x8413C0` with the
    /// pointers to the block and to the name, the dwords `+0x80`, the bytes `+0x88`, `+0x89`, the dwords `+0x8C`, `+0x90`,
    /// `+0x94`, then `eax` = the transport and `edi` = `+0x84`.
    pub fn publish_session(&mut self, host: &mut dyn NetHost, first: u32) {
        if self.net_mode != 1
            || host.load(0xDFBD74, 1) & 0xFF == 0
            || !self.connected(true)
            || self.transport.field_7448 == 0
        {
            return;
        }
        let game = host.load(0x117_6054, 4);
        for (at, value) in [
            (0x84, first),
            (0x8C, host.load(game.wrapping_add(0x2C), 4)),
            (0x90, host.load(game.wrapping_add(0x30), 4)),
            (0x94, host.load(game.wrapping_add(0x28), 4)),
        ] {
            self.lobby.block_d9c8[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        let source = self.lobby.name_f149;
        strncpy_into(&mut self.lobby.block_d9c8[0x40..0x40 + NAME_LEN], &source, NAME_LEN);
        let block = self.lobby.block_d9c8;
        let word = |at: usize| NetArg::Word(u32::from_le_bytes([block[at], block[at + 1], block[at + 2], block[at + 3]]));
        host.call(
            0x8413C0,
            &[
                NetArg::Bytes(&block),
                NetArg::Bytes(&block[0x40..0x80]),
                word(0x80),
                NetArg::Word(u32::from(block[0x88])),
                NetArg::Word(u32::from(block[0x89])),
                word(0x8C),
                word(0x90),
                word(0x94),
                NetArg::Transport,
                word(0x84),
            ],
        );
    }

    /// `0x6CAC70` (`ret 4`, `ecx` = manager + `0x14`): with `[0x17C0BC8]` == 1 calls `0x6158C0`, then by the byte the stack
    /// word points to (`signed_in`).
    ///
    /// Set: `+0x158` = 1; unless `[0xDFBD8A]` is set, `0x464230(0x6FD5272)` answers a string and, with a shell movie from
    /// `0x609940([0x1175FB0])` whose `+0x1E8` is 3 and the string not null, `connectingDisplay` (`0xBCFDBC`) is invoked with
    /// it. Then, with a transport: `+0xF139` = 0 and, when `[inner+8]` is set, `0x847760` (`eax` = 0) and the transport's
    /// `+0x1C` = 2.
    ///
    /// Clear: with a transport, `0x841330` (`esi`) and `+0x15C` = 0; then `+0x158` = 0, the question box `0xBBC4BC`, and on a
    /// non-zero answer `[0x1175FE4]` = `0x1C`.
    pub fn sign_in_result(&mut self, host: &mut dyn NetHost, signed_in: u8) {
        if self.net_mode != 1 {
            return;
        }
        host.call(0x6158C0, &[]);
        if signed_in == 0 {
            if self.connection.is_some() {
                host.call(0x841330, &[NetArg::Transport]);
                self.lobby.flag_15c = 0;
            }
            self.enabled = false;
            if Session::ask(host, 0x1A7C_4871, 0xAAFA_A9EA, 0xBB_C4BC, 0x4C75_712E) {
                host.store(0x117_5FE4, 0x1C);
            }
            return;
        }
        self.enabled = true;
        if host.load(0xDF_BD8A, 1) & 0xFF == 0 {
            let text = host.call(0x464230, &[NetArg::Word(0x06FD_5272)]);
            let shell = host.load(0x117_5FB0, 4);
            let movie = host.call(0x609940, &[NetArg::Word(shell)]);
            if movie != 0 && host.load(movie.wrapping_add(0x1E8), 4) == 3 && text != 0 {
                let list = [(0, 4, 5), (8, 4, text)];
                invoke(host, movie, 0xBC_FDBC, &list, 1);
            }
        }
        if self.connection.is_none() {
            return;
        }
        self.lobby.field_f139 = 0;
        if self.transport.inner_ready != 0 {
            host.call(0x847760, &[NetArg::Word(0)]);
            self.transport.phase = 2;
        }
    }

    /// `0x6CC1A0` (`ret 0xC`, the third stack word unused): with a shell movie from `0x609940([0x1175FB0])` whose `+0x1E8` is
    /// 3, invokes `pleaseWaitStop` (`0xBCFE38`). Then, when the low byte of `arg0` is set, the movie is asked for again and
    /// `ViewEATerms` (`0xBCFE48`) is invoked with the boolean true and the string `arg1` points to (`arg1` is the pointer,
    /// type word 4).
    pub fn view_terms(host: &mut dyn NetHost, arg0: u32, arg1: u32) {
        let movie = shell_movie(host);
        if let Some(movie) = movie {
            invoke(host, movie, 0xBC_FE38, &[], 0);
        }
        if arg0 as u8 == 0 {
            return;
        }
        if let Some(movie) = shell_movie(host) {
            invoke(host, movie, 0xBC_FE48, &[(0, 4, 2), (8, 1, 1), (0x10, 4, 4), (0x18, 4, arg1)], 2);
        }
    }

    /// `0x6CC920` (`ret 4`, `ecx` = manager + `0x1C`, `failed` = the stack word): for 0 sets `+0x1BD` and asks the question box
    /// with `0xBCFDAC` ("unlockSuccess"), otherwise with `0xBCFE68` ("unlockFailed"); either way a non-zero answer stores
    /// `0x24` in `[0x1175FE4]`. Then, with a shell movie from `0x609940([0x1175FB0])` whose `+0x1E8` is 3, invokes
    /// `LTIUnlockableResult` (`0xBCFE54`) with the boolean `failed == 0`.
    pub fn unlock_result(&mut self, host: &mut dyn NetHost, failed: u32) {
        let (b, text) = if failed == 0 {
            self.lobby.field_1bd = 1;
            (0xB725_572E, 0xBC_FDAC)
        } else {
            (0x80F0_EAFF, 0xBC_FE68)
        };
        if Session::ask(host, 0x1A7C_4871, b, text, 0x4C75_712E) {
            host.store(0x117_5FE4, 0x24);
        }
        if let Some(movie) = shell_movie(host) {
            invoke(host, movie, 0xBC_FE54, &[(0, 4, 2), (8, 1, u32::from(failed == 0))], 1);
        }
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
