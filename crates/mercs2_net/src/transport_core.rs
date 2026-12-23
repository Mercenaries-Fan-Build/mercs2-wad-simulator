//! The network manager's transport object at its `+0x144`: 0x7450 bytes, constructor `0x840E80`, vtables `0xBE26F8`
//! (`+0`) and `0xBE2718` (`+4`), 256 slots of 0x74 bytes from `+0x40`. It owns the two endpoints of
//! [`crate::transport`] at `+0x24` and `+0x28`, the packet ring at `+0x7444` and the object of the lobby layer at
//! `+0x3C` ([`Inner`]).
//!
//! `+0x24` is the endpoint of role 1 with 2 slots, `+0x28` the endpoint of role 0 with 1 slot (`0x8410D0`). A received
//! packet whose sender id is 1 goes to `+0x28`, any other to the slot of `+0x24` with that route word (`0x8414D0`).
//!
//! The methods of the vtable `0xBE26F8` run with `this` = the object; those of `0xBE2718` with `this` = the object
//! `+4`. Both sets mostly pass their arguments to the handler object at `[+0x34]`.
//!
//! What the exe reaches outside this object and the port's own items is a method of [`TransportHost`].

use crate::lobby::{connection_failure_8474a0, LobbySdk, FAILURE_BLOCK_SIZE};
use crate::transport::{Endpoint, ListenerSet, NodePool, PacketRing, SlotLink, StaleWords, Transport};

/// The size of the transport object (`push 0x7450` at `0x6C8D00`).
pub const OBJECT_SIZE: u32 = 0x7450;
/// The size of an endpoint (`push 0x745c` at `0x8410EA`).
pub const ENDPOINT_SIZE: u32 = 0x745C;
/// The size of the packet ring object (`push 0x34` at `0x84118A`).
pub const RING_SIZE: u32 = 0x34;
/// The slots of the object and of each endpoint (`push 0x100` at `0x840E8E` and `0x842239`).
pub const SLOT_COUNT: usize = 256;

/// The address of the empty string `0x841330` gives the session's close: `[0x0245AD98] + [0x00400160]`.
pub const EMPTY_REASON: u32 = 0x00BA_8B09;

/// The index of the endpoint at `+0x24` in [`TransportObject::endpoints`].
pub const EP24: usize = 0;
/// The index of the endpoint at `+0x28`.
pub const EP28: usize = 1;

/// What the transport object reads and writes of the object at its `+0x3C` (0x200 bytes, constructor `0x840E00`). The
/// lobby class of [`crate::lobby`] starts at its `+0x38`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Inner {
    /// The object's address.
    pub addr: u32,
    /// `+8`.
    pub up: u8,
    /// `+0xC..+0x28`, the block `0x8474A0` works on: `+0x18` is the byte `0x8412E0` clears, `+0x24` the state word.
    pub block: [u8; FAILURE_BLOCK_SIZE],
    /// `+0x28`: the transport object's address (`0x840FB0`).
    pub owner: u32,
}

impl Inner {
    /// The word at `+0x24`: 0, 1 or 2.
    pub fn state(&self) -> u32 {
        u32::from_le_bytes([self.block[0x18], self.block[0x19], self.block[0x1A], self.block[0x1B]])
    }
}

/// The globals the constructor and destructor write.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TransportGlobals {
    /// `[0x0198DC44]`: the live transport objects.
    pub live: u32,
    /// The byte `[0x011764A2]`, cleared by `0x840E80`.
    pub byte_11764a2: u8,
}

/// What the transport object's methods reach outside the port's items. Each method stands for the exe code its comment
/// names; an implementation gets the words that code gets.
pub trait TransportHost: LobbySdk {
    /// `0x84AC20` (`eax` = 0, stack: `size`, 1; heap `[0x0117640C]` in `ecx`): a block of `size` bytes, 0 for none.
    fn allocate(&mut self, size: u32) -> u32;
    /// `0x84ACD0` (`esi` = the block).
    fn free(&mut self, addr: u32);
    /// `0x840E00` (`edi` = a new block of 0x200 bytes from `0x84AC20`): the constructed object of `+0x3C`, or `None`
    /// when the allocation fails.
    fn construct_inner(&mut self) -> Option<Inner>;
    /// `0x8445D0` (`eax` = the object at `+0x3C`, stack: `version`, `flag`): starts the lobby; writes `inner`.
    fn start_lobby(&mut self, inner: &mut Inner, version: u32, flag: u32);
    /// `0x844A60` (`eax` = `inner + 0x38`): stops the lobby.
    fn stop_lobby(&mut self, lobby: u32);
    /// `0x979170` (no argument).
    fn shutdown_sdk(&mut self);
    /// `0x841070` (`eax` = the object at `+0x3C`): its deleting destructor.
    fn delete_inner(&mut self, inner: &Inner);
    /// `0x96DAD0` answers an object; its virtual `+0x30` (no argument).
    fn session_reset(&mut self);
    /// `0x96DAD0` answers an object; its virtual `+0x54` (stack: `reason`, `text`, the address of a string).
    fn session_close(&mut self, reason: u32, text: u32);
    /// `0x96DAC0` answers an object; whether its virtual `+0x40` answers non-zero.
    fn session_present(&mut self) -> bool;
    /// `0x844BF0` (`edi` = `inner + 0x38`, stack: `words`): creates the game.
    fn create_game(&mut self, lobby: u32, words: [u32; 8]);
    /// `0x844DF0` (`edi` = `accept_type`, stack: `words`): sets the game's attributes.
    fn set_game_attributes(&mut self, accept_type: u32, words: [u32; 8]);
    /// `0x8457D0` (stack: `arg`; its body is virtualised, so whether it also reads `eax` or `ecx` is not known).
    fn leave_game(&mut self, arg: u32);
    /// `0x846D00` (stack: `first`, `second`).
    fn accept_invite(&mut self, first: u32, second: u32);
    /// `0x840DB0` (`eax` = `inner + 0x38`, stack: `first`, `second`).
    fn send_pad_words(&mut self, lobby: u32, first: u32, second: u32);
    /// `[[0x1176054]+0xA884]`, the word `0x8474A0` tests before it posts its event.
    fn failure_owner(&mut self) -> u32;
    /// The byte `[0x01176458]`.
    fn socket_open(&mut self) -> bool;
    /// `0x846D80` (no argument), then `Sleep(1)` (`[0x00B0518C]`).
    fn pump_socket(&mut self);
    /// The virtual `+4` of a listener of the array `0x00FF34B0` that is neither of the object's endpoints.
    fn poll_listener(&mut self, handle: u32) -> bool;
    /// The byte `[0x01176347]`: whether an endpoint's destructor takes itself out of the listener array.
    fn listening(&mut self) -> bool;
    /// The virtual `slot` (`+4` opened, `+8` closed, `+0x10` silent) of the handler at the endpoint's `+0x7414`
    /// (stack: `context`, `endpoint`, `index`).
    fn endpoint_event(&mut self, slot: u32, context: u32, endpoint: u32, index: u32);
    /// `0x846010` (stack: the lobby, the send byte, the data, the length; `ret 0x10`): sends a packet.
    fn send(&mut self, lobby: u32, byte: u32, data: &[u8], len: i32);
    /// The virtual `slot` of the handler object `handler` (`[+0x34]`), with `args` as its stack words.
    fn handler(&mut self, handler: u32, slot: u32, args: &[u32]);
    /// The same, with a pointer to the two words of a peer address among the stack words: `before`, the pointer, `after`.
    fn handler_around_address(
        &mut self,
        handler: u32,
        slot: u32,
        before: &[u32],
        address: [u32; 2],
        after: &[u32],
    );
    /// The words `0x8416B0` stores at `lobby + 0xC0` and `lobby + 0x120`, fields of the lobby class.
    fn set_lobby_listeners(&mut self, lobby: u32, listener: u32);
}

/// `0x842230` (`edi` = the endpoint; stack: `context`, `role`, `count`; `ret 0xC`): constructs the endpoint of
/// [`crate::transport`] at `addr`. 256 slots are constructed (`0x843180`, with `slot_word`), the send queue is empty,
/// the clock and the silence limit are 0, peer and lobby 0, and `addr + 4` joins the listener array. The second answer
/// is the word the exe stores at `+0x7430`: two steps of the generator `[0x00DFCBAC]` (`seed`), mixed and xored with
/// `0xC71C2830`. [`Endpoint`] holds neither it nor the handler object at `+0x7418`.
pub fn construct_endpoint(
    addr: u32,
    context: u32,
    role: u32,
    count: u32,
    seed: &mut u32,
    slot_word: u32,
    listeners: &mut ListenerSet,
) -> (Endpoint, u32) {
    let first = seed.wrapping_mul(0x0019_660D).wrapping_add(0x3C6E_F35F);
    *seed = first.wrapping_mul(0x0019_660D).wrapping_add(0x3C6E_F35F);
    let id = ((*seed & 0xFFFF_0000) | (first >> 16)) ^ 0xC71C_2830;
    let mut ep = Endpoint { context, role, links: construct_links(slot_word), ..Endpoint::default() };
    // only slots below the count are in the table; `0x8410D0`, the one caller, passes 1 or 2
    ep.table = Transport { slots: vec![Default::default(); (count as usize).min(SLOT_COUNT)] };
    if let Ok(at) = usize::try_from(listeners.count) {
        if listeners.items.len() <= at {
            listeners.items.resize(at + 1, 0);
        }
        listeners.items[at] = addr.wrapping_add(4);
    }
    listeners.count = listeners.count.wrapping_add(1);
    (ep, id)
}

/// The vector constructor `0x401860` over 256 slots with `0x843180`.
fn construct_links(slot_word: u32) -> Vec<SlotLink> {
    (0..SLOT_COUNT).map(|_| SlotLink::construct(slot_word).1).collect()
}

/// `0x842510` (`ecx` = the endpoint, stack: the index; `ret 4`), the endpoint's virtual `+0x20`: the handler's virtual
/// `+8` (`closed(context, index)`), then `0x843200` on that slot, whether or not it is open.
pub fn close_endpoint_slot(
    ep: &mut Endpoint,
    index: u32,
    pool: &mut NodePool,
    words: StaleWords,
    closed: impl FnOnce(u32, u32),
) {
    closed(ep.context, index);
    ep.reset_slot(index as usize, pool, words);
}

/// The transport object.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TransportObject {
    /// The object's address.
    pub addr: u32,
    /// `+8`: the copy of the inner object's `up` byte.
    pub up: u8,
    /// `+9`: the endpoints and the ring are made.
    pub started: u8,
    /// `+0xA`: set by `0x841490`, cleared by `0x8417F0` and `0x8418E0` as they hand it on.
    pub pad_sent: u8,
    /// `+0x10`, `+0x14`: the two words `0x841490` keeps while the state is not 2.
    pub pending_words: [u32; 2],
    /// `+0x18`: the two words wait.
    pub pending: u8,
    /// `+0x1C`: the phase word.
    pub phase: u32,
    /// `+0x20`: the result word, 6 after construction and close.
    pub result: u32,
    /// The endpoints at `+0x24` ([`EP24`]) and `+0x28` ([`EP28`]).
    pub endpoints: [Option<Endpoint>; 2],
    /// Their addresses, 0 for none.
    pub endpoint_addrs: [u32; 2],
    /// `+0x2C`: a handler object's address; the constructor points it at the object's own `+0x30`.
    pub listener: u32,
    /// `+0x34`: the handler object's address, 0 for none; the constructor points it at the object's own `+0x38`.
    pub handler: u32,
    /// `+0x3C`.
    pub inner: Option<Inner>,
    /// The object's own 256 slots from `+0x40`, of the endpoint's slot type. Only `table` and `links` are used.
    pub slots: Endpoint,
    /// `+0x7444`.
    pub ring: Option<PacketRing>,
    /// The ring object's address, 0 for none.
    pub ring_addr: u32,
    /// `+0x7448`.
    pub flag_7448: u8,
}

impl TransportObject {
    /// `0x840E80` (`esi` = the object): constructs the object: the own handler objects, 256 slots (`0x843180`, with
    /// `slot_word`), no endpoints, ring or pending words, `result` 6; adds 1 to `[0x0198DC44]` and clears
    /// `[0x011764A2]`. It does not write `+0x3C`.
    pub fn new(addr: u32, slot_word: u32, globals: &mut TransportGlobals) -> TransportObject {
        let slots = Endpoint {
            table: Transport { slots: vec![Default::default(); SLOT_COUNT] },
            links: construct_links(slot_word),
            ..Endpoint::default()
        };
        globals.live = globals.live.wrapping_add(1);
        globals.byte_11764a2 = 0;
        TransportObject {
            addr,
            result: 6,
            listener: addr.wrapping_add(0x30),
            handler: addr.wrapping_add(0x38),
            slots,
            ..TransportObject::default()
        }
    }

    /// `0x840F50` (`edi` = the object), the destructor's body: drops the ring pointer without freeing it, takes 1 off
    /// `[0x0198DC44]` and runs `0x8431E0` on the own slots from the last to the first. The endpoints are left alone.
    pub fn destroy(&mut self, pool: &mut NodePool, words: StaleWords, globals: &mut TransportGlobals) {
        self.ring = None;
        self.ring_addr = 0;
        globals.live = globals.live.wrapping_sub(1);
        for i in (0..self.slots.links.len()).rev() {
            self.slots.destroy_slot(i, pool, words);
        }
    }

    /// `0x840FB0` (`esi` = the object; stack: `version`, `flag`; `ret 8`): makes the object of `+0x3C`, starts the lobby
    /// on it, gives it this object's address, copies its `up` byte and sets `phase` to 1.
    pub fn open(&mut self, version: u32, flag: u32, host: &mut dyn TransportHost) {
        self.inner = host.construct_inner();
        // the exe goes on with a null pointer and faults
        let Some(inner) = self.inner.as_mut() else { return };
        host.start_lobby(inner, version, flag);
        inner.owner = self.addr;
        self.up = inner.up;
        self.phase = 1;
    }

    /// `0x841010` (`esi` = the object): when `up` is set, stops the lobby (`0x844A60`, `0x979170`), deletes the object of
    /// `+0x3C` and clears the object's words. The endpoints are forgotten, not destroyed; the ring and the slots stay.
    pub fn close(&mut self, host: &mut dyn TransportHost) {
        if self.up == 0 {
            return;
        }
        if let Some(inner) = self.inner.as_mut() {
            host.stop_lobby(inner.addr.wrapping_add(0x38));
            host.shutdown_sdk();
            inner.up = 0;
            host.delete_inner(inner);
        }
        self.inner = None;
        self.endpoints = [None, None];
        self.endpoint_addrs = [0; 2];
        self.started = 0;
        self.pad_sent = 0;
        self.result = 6;
        self.phase = 0;
        self.flag_7448 = 0;
        self.pending_words = [0; 2];
        self.pending = 0;
        self.listener = 0;
        self.handler = 0;
        self.up = 0;
    }

    /// `0x8410D0` (stack: the object; `ret 4`): when not started, makes the endpoint of `+0x28` (role 0, 1 slot) and then
    /// that of `+0x24` (role 1, 2 slots), gives both the lobby when the state is 2, replaces the ring by one of the
    /// pool's node count and size, and sets `started`.
    pub fn start(
        &mut self,
        pool: &NodePool,
        listeners: &mut ListenerSet,
        seed: &mut u32,
        slot_word: u32,
        host: &mut dyn TransportHost,
    ) {
        if self.started != 0 {
            return;
        }
        for (at, role, count) in [(EP28, 0, 1), (EP24, 1, 2)] {
            let block = host.allocate(ENDPOINT_SIZE);
            self.endpoint_addrs[at] = block;
            self.endpoints[at] =
                (block != 0).then(|| construct_endpoint(block, self.addr, role, count, seed, slot_word, listeners).0);
        }
        // the exe reads the object of `+0x3C` without a test
        if let Some(inner) = self.inner.as_ref().filter(|i| i.state() == 2) {
            let lobby = inner.addr.wrapping_add(0x38);
            for ep in self.endpoints.iter_mut().flatten() {
                ep.lobby = lobby;
            }
        }
        self.drop_ring(host);
        self.ring_addr = host.allocate(RING_SIZE);
        self.ring = (self.ring_addr != 0).then(|| PacketRing::new(pool.nodes.len() as i32, pool.size));
        self.started = 1;
    }

    /// `0x8411E0` (`edi` = the object): when started, closes and deletes the endpoint of `+0x28`, then that of `+0x24`,
    /// then the ring. When slot 0 of an endpoint is open, its slots are closed first (`0x842510`): every slot below the
    /// count on `+0x28`, only the open ones on `+0x24`. The deleting destructor is `0x842350`.
    pub fn stop(
        &mut self,
        pool: &mut NodePool,
        listeners: &mut ListenerSet,
        words: StaleWords,
        host: &mut dyn TransportHost,
    ) {
        if self.started == 0 {
            return;
        }
        for at in [EP28, EP24] {
            if let Some(mut ep) = self.endpoints[at].take() {
                let addr = self.endpoint_addrs[at];
                if ep.table.slot_open_flag(0) != 0 {
                    for i in 0..ep.table.slots.len() {
                        if at == EP28 || ep.table.slot_open_flag(i as u32) != 0 {
                            close_endpoint_slot(&mut ep, i as u32, pool, words, |context, index| {
                                host.endpoint_event(8, context, addr, index)
                            });
                        }
                    }
                }
                let handle = host.listening().then(|| addr.wrapping_add(4));
                ep.teardown(pool, listeners, handle, words, |context, index| {
                    host.endpoint_event(8, context, addr, index)
                });
                host.free(addr);
            }
            self.endpoint_addrs[at] = 0;
        }
        self.drop_ring(host);
        self.started = 0;
    }

    /// `0x843300` then `0x84ACD0` on the ring of `+0x7444`, when there is one. `0x843300` releases the ring's blocks and
    /// lock; the port's ring owns its bytes.
    fn drop_ring(&mut self, host: &mut dyn TransportHost) {
        self.ring = None;
        if self.ring_addr != 0 {
            host.free(self.ring_addr);
            self.ring_addr = 0;
        }
    }

    /// `0x8412E0` (`edi` = the object): with the inner object up and `phase` not 1, sets `phase` to 1; when the state is 1
    /// it first resets the session (`0x96DAD0`, virtual `+0x30`), clears the inner byte `+0x18` and answers `true`. A
    /// state of 2 or more than that sets the phase and answers `false`, as does state 0.
    pub fn leave_session(&mut self, host: &mut dyn TransportHost) -> bool {
        let Some(inner) = self.inner.as_mut() else { return false };
        if inner.up == 0 || self.phase == 1 {
            return false;
        }
        let answer = inner.state() == 1;
        if answer {
            host.session_reset();
            inner.block[0x0C] = 0;
        }
        self.phase = 1;
        answer
    }

    /// `0x841330` (`esi` = the object): with the inner object up, closes the session with reason 5 and the empty string at
    /// [`EMPTY_REASON`] (`0x96DAD0`, virtual `+0x54`) when the state is 1 or 2, then sets `phase` to 1. The string is
    /// pushed by the splice hop at `0x4F15E6`, which returns to the tail at `0x841352`.
    pub fn close_session(&mut self, host: &mut dyn TransportHost) {
        let Some(inner) = self.inner.as_ref() else { return };
        if inner.up == 0 {
            return;
        }
        if matches!(inner.state(), 1 | 2) {
            host.session_close(5, EMPTY_REASON);
        }
        self.phase = 1;
    }

    /// `0x841370` (`esi` = the object, `edx`, `ecx`, stack: six words; `ret 0x18`): hands the game's words to `0x844BF0`
    /// as `args[0..5]`, `edx`, `ecx`, `args[5]`, sets `phase` to 6 and answers `true`.
    pub fn create_game(&mut self, args: [u32; 6], edx: u32, ecx: u32, host: &mut dyn TransportHost) -> bool {
        // the exe tests `inner + 0x38` against 0, which holds for no real object
        let Some(inner) = self.inner.as_ref() else { return false };
        let [a1, a2, a3, a4, a5, a6] = args;
        host.create_game(inner.addr.wrapping_add(0x38), [a1, a2, a3, a4, a5, edx, ecx, a6]);
        self.phase = 6;
        true
    }

    /// `0x8413C0` (`eax` = the object, `edi` = `accept_type`, stack: eight words; `ret 0x20`): when the session object is
    /// present, hands the words to `0x844DF0`. Answers `true`.
    pub fn set_game_attributes(&mut self, accept_type: u32, args: [u32; 8], host: &mut dyn TransportHost) -> bool {
        // the exe tests `inner + 0x38` against 0, which holds for no real object
        if self.inner.is_none() {
            return false;
        }
        if host.session_present() {
            host.set_game_attributes(accept_type, args);
        }
        true
    }

    /// `0x841420` (`ecx` = the object, stack: one word; `ret 4`): with the inner object up in state 2, sets `phase` to 4,
    /// calls `0x8457D0` with the word and answers `true`.
    pub fn leave_game(&mut self, arg: u32, host: &mut dyn TransportHost) -> bool {
        if !self.inner.as_ref().is_some_and(|i| i.up != 0 && i.state() == 2) {
            return false;
        }
        self.phase = 4;
        host.leave_game(arg);
        true
    }

    /// `0x841450` (`eax` = the object, stack: one word; `ret 4`): with the inner object up in state 2 answers `true`, and
    /// calls `0x846D00` with the word and 0 when the session object is present.
    pub fn accept_invite(&mut self, arg: u32, host: &mut dyn TransportHost) -> bool {
        if !self.inner.as_ref().is_some_and(|i| i.up != 0 && i.state() == 2) {
            return false;
        }
        if host.session_present() {
            host.accept_invite(arg, 0);
        }
        true
    }

    /// `0x841490` (`ecx` = the object, stack: two words; `ret 8`): with the inner object up in state 2, sets `pad_sent`
    /// and hands the words to `0x840DB0`; otherwise keeps them for [`update`](Self::update).
    pub fn post_pad_words(&mut self, first: u32, second: u32, host: &mut dyn TransportHost) {
        match self.inner.as_ref().filter(|i| i.up != 0 && i.state() == 2) {
            Some(inner) => {
                self.pad_sent = 1;
                host.send_pad_words(inner.addr.wrapping_add(0x38), first, second);
            }
            None => {
                self.pending_words = [first, second];
                self.pending = 1;
            }
        }
    }

    /// `0x8414D0` (stack: the object; `ret 4`), the per-frame step of a started transport: runs `0x8474A0` on the inner
    /// object's block, pumps the socket when it is open, posts the waiting words, moves every packet of the ring into a
    /// pool node on the pending queue of its slot, then steps the endpoint of `+0x24` and that of `+0x28` (`0x8427E0`).
    ///
    /// A packet from sender 1 goes to slot 0 of `+0x28`; any other to the slot of `+0x24` whose route word is the
    /// sender. With that slot closed or not found the node goes back to the pool. With no free node the listeners are
    /// polled once (`0x843120`, an endpoint's poll is [`Endpoint::drop_one`]); when that frees none the packet taken off
    /// the ring is lost and the loop ends.
    pub fn update(
        &mut self,
        pool: &mut NodePool,
        listeners: &mut ListenerSet,
        words: StaleWords,
        host: &mut dyn TransportHost,
    ) {
        if self.started == 0 {
            return;
        }
        // the exe reads the object of `+0x3C` without a test
        if let Some(inner) = self.inner.as_mut() {
            let owner = host.failure_owner();
            connection_failure_8474a0(as_sdk(host), &mut inner.block, owner);
        }
        if host.socket_open() {
            host.pump_socket();
        }
        if self.pending != 0 && self.inner.as_ref().is_some_and(|i| i.up != 0 && i.state() == 2) {
            let [first, second] = self.pending_words;
            self.pending_words = [0; 2];
            self.pending = 0;
            self.post_pad_words(first, second, host);
        }
        self.receive_packets(pool, listeners, words, host);
        for at in [EP24, EP28] {
            let addr = self.endpoint_addrs[at];
            // the exe steps both endpoints without a test
            let Some(ep) = self.endpoints[at].as_mut() else { continue };
            let mut silent = Vec::new();
            let mut sent = Vec::new();
            ep.tick(
                pool,
                words.node,
                |context, index| silent.push((context, index)),
                |lobby, byte, data, len| sent.push((lobby, byte, data.to_vec(), len)),
            );
            // `0x8427E0` calls the handler for every silent slot before its send pump runs
            for (context, index) in silent {
                host.endpoint_event(0x10, context, addr, index);
            }
            for (lobby, byte, data, len) in sent {
                host.send(lobby, byte, &data, len);
            }
        }
    }

    /// The loop of `0x8414D0` over the packet ring (`0x841537..0x841660`).
    fn receive_packets(
        &mut self,
        pool: &mut NodePool,
        listeners: &mut ListenerSet,
        words: StaleWords,
        host: &mut dyn TransportHost,
    ) {
        loop {
            // the exe reads the ring without a test
            let Some(ring) = self.ring.as_mut() else { return };
            let Some(packet) = ring.pop() else { return };
            let buffer = match pool.free.pop_front(&mut pool.nodes) {
                Some(n) => n,
                None => {
                    let addrs = self.endpoint_addrs;
                    let endpoints = &mut self.endpoints;
                    listeners.poll_next(|handle| {
                        match (0..2).find(|&at| addrs[at] != 0 && addrs[at].wrapping_add(4) == handle) {
                            Some(at) => endpoints[at].as_mut().is_some_and(|ep| ep.drop_one(pool, words.node)),
                            None => host.poll_listener(handle),
                        }
                    });
                    match pool.free.pop_front(&mut pool.nodes) {
                        Some(n) => n,
                        None => return,
                    }
                }
            };
            let Some(node) = self.ring.as_ref().and_then(|r| r.nodes.get(packet)) else { return };
            let Some(b) = pool.nodes.get_mut(buffer) else { return };
            let len = node.len as u16;
            // a length with the top bit set copies nothing (`movsx` at `0x8415AD`)
            let copy = usize::try_from(len as i16).unwrap_or(0).min(node.data.len()).min(b.data.len());
            b.id0 = 0xFFFF_FFFF;
            b.id1 = 0xFFFF_FFFF;
            b.data[..copy].copy_from_slice(&node.data[..copy]);
            b.cap = len;
            b.pos = len;
            let sender = node.id;
            let target = if sender == 1 {
                self.endpoints[EP28].as_mut().map(|ep| (ep, 0))
            } else {
                self.endpoints[EP24].as_mut().and_then(|ep| {
                    let slot = ep.links.iter().take(ep.table.slots.len()).position(|l| l.route == sender)?;
                    Some((ep, slot as u32))
                })
            };
            match target.filter(|(ep, slot)| ep.table.slot_open_flag(*slot) != 0) {
                // `0x842410` is the endpoint's virtual `+8`, asked twice
                Some((ep, slot)) => ep.hold(slot, buffer, pool, |_| true),
                None => pool.release(buffer, words.node),
            }
        }
    }

    /// `0x8416B0` (vtable `0xBE26F8` `+4`, `ret 4`): `phase` 4, gives the object `+4` to the lobby as both its listeners
    /// (`inner + 0x38 + 0xC0` and `+0x120`), gives both endpoints the lobby and passes the word to the handler's `+4`.
    pub fn on_logged_in(&mut self, arg: u32, host: &mut dyn TransportHost) {
        self.phase = 4;
        // the exe reads the object of `+0x3C` and both endpoints without a test
        if let Some(inner) = self.inner.as_ref() {
            let lobby = inner.addr.wrapping_add(0x38);
            host.set_lobby_listeners(lobby, self.addr.wrapping_add(4));
            // and `+0x7428` of `+0x28` then of `+0x24`
            for ep in self.endpoints.iter_mut().flatten() {
                ep.lobby = lobby;
            }
        }
        self.forward(4, &[arg], host);
    }

    /// The handler's virtual `slot`, when there is a handler.
    fn forward(&self, slot: u32, args: &[u32], host: &mut dyn TransportHost) {
        if self.handler != 0 {
            host.handler(self.handler, slot, args);
        }
    }

    /// Clears `+0x7448` and sets `phase` to 1: the head of `0x841700`, `0x841720` and `0x841740`.
    fn drop_to_phase_1(&mut self) {
        self.flag_7448 = 0;
        self.phase = 1;
    }

    /// `0x841700` (`0xBE26F8` `+8`, `ret 4`).
    pub fn on_event_08(&mut self, arg: u32, host: &mut dyn TransportHost) {
        self.drop_to_phase_1();
        self.forward(8, &[arg], host);
    }

    /// `0x841720` (`0xBE26F8` `+0xC`, plain `ret`).
    pub fn on_event_0c(&mut self, host: &mut dyn TransportHost) {
        self.drop_to_phase_1();
        self.forward(0xC, &[], host);
    }

    /// `0x841740` (`0xBE26F8` `+0x10`, `ret 4`).
    pub fn on_event_10(&mut self, arg: u32, host: &mut dyn TransportHost) {
        self.drop_to_phase_1();
        self.forward(0x10, &[arg], host);
    }

    /// `0x841760` (`0xBE26F8` `+0x14`, `ret 4`): with a handler, `phase` 3 and the handler's `+0x14`.
    pub fn on_event_14(&mut self, arg: u32, host: &mut dyn TransportHost) {
        if self.handler != 0 {
            self.phase = 3;
            self.forward(0x14, &[arg], host);
        }
    }

    /// `0x841780` (`0xBE26F8` `+0x18`, `ret 8`).
    pub fn on_event_18(&mut self, args: [u32; 2], host: &mut dyn TransportHost) {
        self.forward(0x18, &args, host);
    }

    /// `0x8417A0` (`0xBE26F8` `+0x1C`, `ret 0xC`).
    pub fn on_event_1c(&mut self, args: [u32; 3], host: &mut dyn TransportHost) {
        self.forward(0x1C, &args, host);
    }

    /// `0x8417C0` (`0xBE2718` `+4`; stack: the sender, the data, the length, a fourth word; `ret 0x10`): the receive
    /// callback. A packet of 1 to the pool's node size bytes goes into the ring (`0x843390`); any other is dropped.
    pub fn receive(&mut self, sender: u32, data: &[u8], node_size: u32) {
        let len = data.len() as i32;
        if len > node_size as i32 || len == 0 {
            return;
        }
        // the exe reads the ring pointer without a test
        if let Some(ring) = self.ring.as_mut() {
            ring.push(sender, data);
        }
    }

    /// Takes `pad_sent`, which `0x8417F0` and `0x8418E0` hand to the handler and clear.
    fn take_pad_sent(&mut self) -> u32 {
        u32::from(std::mem::take(&mut self.pad_sent))
    }

    /// `0x8417F0` (`0xBE2718` `+8`; fifteen words; `ret 0x3C`): with a handler, its `+0x20` with the words and `pad_sent`
    /// among them, and `pad_sent` cleared. The handler's stack is the first nine words, `pad_sent`, then the other six.
    /// The exe pushes a whole stack word for the byte; the port passes the byte alone.
    pub fn on_lobby_20(&mut self, args: [u32; 15], host: &mut dyn TransportHost) {
        if self.handler != 0 {
            let mut out = [0; 16];
            out[..9].copy_from_slice(&args[..9]);
            out[9] = self.take_pad_sent();
            out[10..].copy_from_slice(&args[9..]);
            self.forward(0x20, &out, host);
        }
    }

    /// `0x841860` (`0xBE2718` `+0xC`, `ret 0x3C`): the handler's `+0x24` with the fifteen words.
    pub fn on_lobby_24(&mut self, args: [u32; 15], host: &mut dyn TransportHost) {
        self.forward(0x24, &args, host);
    }

    /// `0x8418C0` (`0xBE2718` `+0x10`, `ret 4`).
    pub fn on_lobby_28(&mut self, arg: u32, host: &mut dyn TransportHost) {
        self.forward(0x28, &[arg], host);
    }

    /// `0x8418E0` (`0xBE2718` `+0x14`, `ret 4`): with a handler, its `+0x2C` with the word and `pad_sent`, which is
    /// cleared. The port passes the byte alone.
    pub fn on_lobby_2c(&mut self, arg: u32, host: &mut dyn TransportHost) {
        if self.handler != 0 {
            let pad = self.take_pad_sent();
            self.forward(0x2C, &[arg, pad], host);
        }
    }

    /// `0x841910` (`0xBE2718` `+0x18`, plain `ret`).
    pub fn on_lobby_30(&mut self, host: &mut dyn TransportHost) {
        self.forward(0x30, &[], host);
    }

    /// `0x841930` (`0xBE2718` `+0x1C`, `ret 0xC`).
    pub fn on_lobby_34(&mut self, args: [u32; 3], host: &mut dyn TransportHost) {
        self.forward(0x34, &args, host);
    }

    /// `0x841960` (`0xBE2718` `+0x20`; stack: `a1`, `route`, `a3`, `loopback`, `address`, `port`; `ret 0x18`): a peer
    /// joins. Claims a slot of `+0x24` (`0x842A00`) for the address `(address, port | loopback << 16)` with the route
    /// word `route`, then, claimed or not, calls the handler's `+0x38` with `a1`, `route`, `a3` and a second copy of the
    /// address. Bits 17..31 of each copy's second word come from stale stack words: `words.slot` here for the claimed
    /// copy, `handler_word` for the handler's.
    pub fn on_peer_joined(
        &mut self,
        args: [u32; 6],
        pool: &mut NodePool,
        words: StaleWords,
        handler_word: u32,
        host: &mut dyn TransportHost,
    ) {
        let [a1, route, a3, loopback, address, port] = args;
        let addr = self.endpoint_addrs[EP24];
        // the exe reads the endpoint without a test
        if let Some(ep) = self.endpoints[EP24].as_mut() {
            let first = [address, peer_word(words.slot, port, loopback)];
            ep.claim(first, route, pool, words, |context, index| host.endpoint_event(4, context, addr, index));
        }
        if self.handler != 0 {
            let second = [address, peer_word(handler_word, port, loopback)];
            host.handler_around_address(self.handler, 0x38, &[a1, route, a3], second, &[]);
        }
    }

    /// `0x841A00` (`0xBE2718` `+0x24`; stack: `a1`, `route`, `a3`; `ret 0xC`): a peer leaves. With a handler and a slot of
    /// `+0x24` whose route word is `route`: closes that slot (`0x842510`) and calls the handler's `+0x3C` with the words.
    pub fn on_peer_left(
        &mut self,
        args: [u32; 3],
        pool: &mut NodePool,
        words: StaleWords,
        host: &mut dyn TransportHost,
    ) {
        if self.handler == 0 {
            return;
        }
        let addr = self.endpoint_addrs[EP24];
        // the exe reads the endpoint without a test
        let Some(ep) = self.endpoints[EP24].as_mut() else { return };
        let Some(index) = slot_of_route(ep, args[1]) else { return };
        close_endpoint_slot(ep, index, pool, words, |context, i| host.endpoint_event(8, context, addr, i));
        self.forward(0x3C, &args, host);
    }

    /// `0x841A60` (`0xBE2718` `+0x28`; thirteen words; `ret 0x34`): with a handler, sets `phase` to 12 when the low byte of
    /// the fourth word is set, else 4, and calls the handler's `+0x40` with words 1 to 6, the address (word 7, port word
    /// 8) by pointer and words 9 to 13. Bits 17..31 of the address's second word are stale; bit 16 is 0.
    pub fn on_lobby_40(&mut self, args: [u32; 13], stale: u32, host: &mut dyn TransportHost) {
        if self.handler == 0 {
            return;
        }
        self.phase = if args[3] & 0xFF != 0 { 12 } else { 4 };
        let address = [args[6], peer_word(stale, args[7], 0)];
        let mut head = [0; 6];
        head.copy_from_slice(&args[..6]);
        let mut tail = [0; 5];
        tail.copy_from_slice(&args[8..]);
        host.handler_around_address(self.handler, 0x40, &head, address, &tail);
    }

    /// `0x841AF0` (`0xBE2718` `+0x2C`, plain `ret`).
    pub fn on_lobby_44(&mut self, host: &mut dyn TransportHost) {
        self.forward(0x44, &[], host);
    }

    /// `0x841B10` (`0xBE2718` `+0x30`, `ret 4`): with a handler, finds in `+0x24` the slot whose route word is that of slot
    /// 1 of `+0x28` when that endpoint's role is 1, else of its slot 0, and calls the handler's `+0x48` with the object's
    /// address, the address of `+0x28`, the index (`0xFFFF_FFFF` for none) and the word.
    pub fn on_lobby_48(&mut self, arg: u32, host: &mut dyn TransportHost) {
        if self.handler == 0 {
            return;
        }
        // the exe reads both endpoints without a test
        let [Some(ep24), Some(ep28)] = &self.endpoints else { return };
        let at = usize::from(ep28.role == 1);
        let Some(route) = ep28.links.get(at).map(|l| l.route) else { return };
        let index = slot_of_route(ep24, route).unwrap_or(0xFFFF_FFFF);
        host.handler(self.handler, 0x48, &[self.addr, self.endpoint_addrs[EP28], index, arg]);
    }

    /// `0x841B80` (`0xBE2718` `+0x34`, plain `ret`).
    pub fn on_lobby_4c(&mut self, host: &mut dyn TransportHost) {
        self.forward(0x4C, &[], host);
    }

    /// `0x841BA0` (`0xBE2718` `+0x38`; `a1`, `a2`, `flag`, `a4`, `address`, `port`; `ret 0x18`): with a handler, sets
    /// `phase` 7 and `+0x7448` 1 when the low byte of `flag` is set, else 4 and 0, and calls the handler's `+0x50` with
    /// `a1`, `a2`, `flag`, `a4` and the address by pointer (bit 16 of its second word 0, bits 17..31 stale).
    pub fn on_lobby_50(&mut self, args: [u32; 6], stale: u32, host: &mut dyn TransportHost) {
        if self.handler == 0 {
            return;
        }
        let [a1, a2, flag, a4, address, port] = args;
        let set = flag & 0xFF != 0;
        self.phase = if set { 7 } else { 4 };
        self.flag_7448 = u8::from(set);
        let address = [address, peer_word(stale, port, 0)];
        host.handler_around_address(self.handler, 0x50, &[a1, a2, flag, a4], address, &[]);
    }

    /// `0x841C20` (`0xBE2718` `+0x3C`, plain `ret`): clears `+0x7448`, then the handler's `+0x54`.
    pub fn on_lobby_54(&mut self, host: &mut dyn TransportHost) {
        self.flag_7448 = 0;
        self.forward(0x54, &[], host);
    }

    /// `0x841C40` (`0xBE2718` `+0x40`, `ret 4`).
    pub fn on_lobby_58(&mut self, arg: u32, host: &mut dyn TransportHost) {
        self.forward(0x58, &[arg], host);
    }

    /// `0x841C60` (`0xBE2718` `+0x44`, plain `ret`).
    pub fn on_lobby_5c(&mut self, host: &mut dyn TransportHost) {
        self.forward(0x5C, &[], host);
    }

    /// `0x841C80` (`0xBE2718` `+0x48`, `ret 4`).
    pub fn on_lobby_60(&mut self, arg: u32, host: &mut dyn TransportHost) {
        self.forward(0x60, &[arg], host);
    }

    /// `0x841CA0` (`0xBE2718` `+0x4C`; `ok`, `refused`, `code`; `ret 0xC`): with a handler, sets `result`: 0 when the low
    /// byte of `ok` is set and that of `refused` is not. Otherwise `phase` is 10 and `result` is `code + 1` for a code of
    /// 0..=4, else 6. Then the handler's `+0x64` with `ok`, `refused` and `result`.
    pub fn on_lobby_64(&mut self, ok: u32, refused: u32, code: u32, host: &mut dyn TransportHost) {
        if self.handler == 0 {
            return;
        }
        if ok & 0xFF != 0 && refused & 0xFF == 0 {
            self.result = 0;
        } else {
            self.phase = 10;
            self.result = if code <= 4 { code + 1 } else { 6 };
        }
        host.handler(self.handler, 0x64, &[ok, refused, self.result]);
    }

    /// `0x841DC0` (`0xBE2718` `+0x50`, `ret 0x3C`): the handler's `+0x68` with the fifteen words.
    pub fn on_lobby_68(&mut self, args: [u32; 15], host: &mut dyn TransportHost) {
        self.forward(0x68, &args, host);
    }

    /// `0x841E20` (`0xBE2718` `+0x54`, `ret 4`).
    pub fn on_lobby_6c(&mut self, arg: u32, host: &mut dyn TransportHost) {
        self.forward(0x6C, &[arg], host);
    }

    /// `0x841E40` (`0xBE2718` `+0x58`, `ret 0xC`): the second word is a float, passed through `fld` / `fstp`.
    pub fn on_lobby_70(&mut self, args: [u32; 3], host: &mut dyn TransportHost) {
        self.forward(0x70, &[args[0], x87_copy(args[1]), args[2]], host);
    }

    /// `0x841E70` (`0xBE2718` `+0x5C`, `ret 0x14`): the third word is a float, passed through `fld` / `fstp`.
    pub fn on_lobby_74(&mut self, args: [u32; 5], host: &mut dyn TransportHost) {
        self.forward(0x74, &[args[0], args[1], x87_copy(args[2]), args[3], args[4]], host);
    }

    /// `0x841EA0` (`0xBE2718` `+0x60`, plain `ret`).
    pub fn on_lobby_78(&mut self, host: &mut dyn TransportHost) {
        self.forward(0x78, &[], host);
    }

    /// `0x841EC0` (`0xBE2718` `+0x64`, `ret 4`).
    pub fn on_lobby_7c(&mut self, arg: u32, host: &mut dyn TransportHost) {
        self.forward(0x7C, &[arg], host);
    }

    /// `0x841EE0` (`0xBE2718` `+0x68`, `ret 8`).
    pub fn on_lobby_80(&mut self, args: [u32; 2], host: &mut dyn TransportHost) {
        self.forward(0x80, &args, host);
    }
}

/// `fld dword; fstp dword`: a signalling NaN comes out quiet.
fn x87_copy(bits: u32) -> u32 {
    if f32::from_bits(bits).is_nan() {
        bits | 0x0040_0000
    } else {
        bits
    }
}

/// The second word of a peer address the callbacks build: bits 17..31 of `stale`, the port, and bit 16 the loopback
/// flag's low bit.
fn peer_word(stale: u32, port: u32, loopback: u32) -> u32 {
    (stale & 0xFFFE_0000) | (port & 0xFFFF) | ((loopback & 1) << 16)
}

/// The first slot of the table whose route word is `route`.
fn slot_of_route(ep: &Endpoint, route: u32) -> Option<u32> {
    ep.links.iter().take(ep.table.slots.len()).position(|l| l.route == route).map(|i| i as u32)
}

/// A transport host as the lobby's SDK.
fn as_sdk(host: &mut dyn TransportHost) -> &mut dyn LobbySdk {
    host
}
