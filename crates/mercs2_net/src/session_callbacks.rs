//! The network manager's lobby and FESL callback handlers: slots of its vtable `0xBCFE84` that post net events
//! `0x15..0x61` and pick the front end's message (exe `0x6CA880..0x6CB3C0`, `0x6CC140..0x6CCB00`), as methods of
//! [`crate::session::Session`].
//!
//! A handler builds its event in a stack buffer and hands it to one of two queue posts of another area:
//! `0x4BDDA0` copies `0x48` dwords ([`EventPost::Wide`]) and `0x4BDE40` copies `0x34` dwords ([`EventPost::Narrow`]).
//! Neither post is ported, so each handler here logs one `[unported]` line where the exe calls it and returns the event
//! it would have handed over. The exe leaves every word of the buffer it does not write as it was on the stack;
//! [`NetEvent`] keeps which bytes the handler wrote.

use crate::session::Session;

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
    /// the wide post. The exe also sets the byte at `this+0xF16E` to 1 between the two posts; [`Session`] has no such
    /// field, so that store is not made here.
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
