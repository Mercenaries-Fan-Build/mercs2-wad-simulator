//! The game's subscriber queues: one mechanism the exe instantiates per message type, of which the port meets two.
//! Each holds its slots, a flag word a slot holding the subscribers still to read it, the subscriber mask, each
//! subscriber's count of slots waiting for it and a gate byte; a subscriber's handle is the complement of its bit.
//! The two instances, read from their bytes step for step, differ only in the slot, its copy, the capacity and the
//! mask's width ([`Layout`]):
//!
//! - the damage queue `0x1194470` ([`Damage`]): 0x400 slots of 64 bytes (count `[0x1194448]`), flag bytes
//!   `0x11A4470[n]`, an eight-bit mask `[0x119444C]`, counts `0x1194450[k]`, gate byte `[0x11A4870]`. Its code, ported
//!   and gated (`gate_data/damage_queue/rows_MM.tsv`, notes `vehicle_bodies/gate/damage_queue.py`: the exe's bytes
//!   on the mid-mission capture):
//!   - subscribe `0x520270`: the lowest clear bit of the mask, set; the handle is its complement, 0 for a full mask;
//!   - post `0x406170` (SecuROM slot `[0x244FEA8]` → `0x4B6C01`, then `0x406179`);
//!   - pop `0x526680` (slot `[0x245F870]` → `0x2469560`);
//!   - unsubscribe `0x5202A0` (slot `[0x245F3BC]` → `0x5A0980`);
//!   - the compactor `0x520F30` (slot `[0x245F880]` → `0x59DFE0`), which the pop and the unsubscribe call;
//!   - the copy `0x4070C0` every move goes through: it leaves the destination's bytes `+0x16` / `+0x17` and bits
//!     6..31 of `+0x3C`, and copies the floats `+0x08`, `+0x24`..`+0x38` through the x87 (`fld` / `fstp` m32: a
//!     signalling NaN is quieted).
//!
//!   The five subscribers retail registers (PROVEN by the handle words in the mid-mission and new-game captures,
//!   mask `0x1F` in both): [`RETAIL_SUBSCRIBERS`].
//! - the link-event queue `0x11CA560` ([`Link`]): 0x64 slots of 0x24 bytes at `0x11CA5A8` (count `[0x11CA560]`), flag
//!   words `0x11CB3B8[n]`, a sixteen-bit mask `[0x11CA564]`, counts `0x11CA568[k]`, gate byte `[0x11CB480]`. Its
//!   code, ported and gated (`gate_data/link_queue/rows_MM.tsv`, notes `vehicle_bodies/gate/link_queue.py`):
//!   - subscribe `0x4066C0` (`jmp [0x2459684]` → `0x520AE0`, the same loop over 16 bits; it also counts down two
//!     SecuROM words, `[0x24F3743]` / `[0x24F3749]`, whose zero arms `0x606104` / `0x655DEA` reload them and come
//!     back: no queue state);
//!   - post `0x4239F0` (`push ecx; jmp [0x244F684]` → `0x4E908E`: the gate byte, then `0x4239F8`);
//!   - pop `0x406540` (`ecx` the most slots, args the buffer and the handle, `ret 8`);
//!   - unsubscribe `0x406700` (`jmp 0x506833`: the bit's 1 is `[0x245D81C]`, 1 in all five captures; back at
//!     `0x406715`);
//!   - the compactor `0x407270`;
//!   - each move copies the floats `+0x00`..`+0x08` through the x87, the words `+0x0C`..`+0x1C` and the bytes
//!     `+0x20` / `+0x21` (`0x423A28`–`0x423A6E`, `0x4065F9`–`0x406639`, `0x40729A`–`0x4072D3`), leaving the
//!     destination's `+0x22` / `+0x23`.
//!
//!   Its subscribers: [`LINK_SUBSCRIBERS`].
//! - the human-state transition queue `0x122ECE8` ([`Transition`]): 0x400 slots of 0x18 bytes (count `[0x122ECC0]`),
//!   flag bytes `0x1234CE8[n]`, an eight-bit mask `[0x122ECC4]`, counts `0x122ECC8[k]`, gate byte `[0x12350E8]`. Its
//!   code, ported and gated (`gate_data/transition_queue/rows_MM.tsv`, notes `npc_actors/gates/a14_transition_queue_emu.py`):
//!   - subscribe `0x4068D0` (the same loop over 8 bits);
//!   - post `0x68CF20` (`esi` the record; the HumanStateMachine setter's, `0x68CC00` → `0x31C00B9`);
//!   - pop `0x406780` (`eax` the handle, `ecx` the most slots, the buffer the argument, `ret 4`);
//!   - unsubscribe `0x57DDD0` (`edi` the handle's word; its body `0x57DDF3`..);
//!   - the compactor `0x407310`;
//!   - every move is three `movq` (`0x68CF55`–`0x68CF7B`, `0x406823`–`0x40683A`, `0x407332`–`0x407349`): the 0x18
//!     bytes bit for bit.
//!
//!   Its subscribers: [`TRANSITION_SUBSCRIBERS`].

/// How one instance of the queue differs from another.
pub trait Layout {
    /// One slot.
    type Slot: Clone;
    /// The queue's name and address, for errors and the log.
    const NAME: &'static str;
    /// The most slots; a post to a full queue is dropped.
    const CAPACITY: usize;
    /// The mask's bits: the most subscribers.
    const WIDTH: usize;
    /// The address of the subscribers' counts (`counts[k]` at `COUNTS + 4·k`), for the error of a bad handle.
    const COUNTS: u32;
    /// The pop's and the unsubscribe's addresses, for their errors.
    const POP: u32;
    const UNSUBSCRIBE: u32;
    /// A slot of the data section at load (zero).
    fn blank() -> Self::Slot;
    /// The copy every move of a slot goes through.
    fn copy(dst: &mut Self::Slot, src: &Self::Slot);
}

/// The damage queue `0x1194470`'s instance ([`DamageQueue`]).
#[derive(Clone, Copy, Debug)]
pub struct Damage;

impl Layout for Damage {
    type Slot = Slot;
    const NAME: &'static str = "the damage queue 0x1194470";
    /// `cmp eax, 0x400` at `0x40619A`: a post to a full queue is dropped (`jge 0x4061E7`).
    const CAPACITY: usize = CAPACITY;
    /// The subscribe `0x520270` walks eight bits; the mask `[0x119444C]` is a byte.
    const WIDTH: usize = 8;
    const COUNTS: u32 = 0x0119_4450;
    const POP: u32 = 0x0246_9560;
    const UNSUBSCRIBE: u32 = 0x005A_0980;
    fn blank() -> Slot {
        [0; 64]
    }
    fn copy(dst: &mut Slot, src: &Slot) {
        copy_4070c0(dst, src)
    }
}

/// The damage queue's capacity (`cmp eax, 0x400` at `0x40619A`): a post to a full queue is dropped (`jge 0x4061E7`).
pub const CAPACITY: usize = 0x400;

/// One damage queue slot's bytes.
pub type Slot = [u8; 64];

/// The damage queue `0x1194470`.
pub type DamageQueue = SubscriberQueue<Damage>;

/// One instance's state, as the exe keeps it in its data section (zero at load).
pub struct SubscriberQueue<L: Layout> {
    /// Every slot, those past the count included (a move leaves part of its destination).
    pub slots: Vec<L::Slot>,
    /// Each slot's subscribers still to read it (a byte in the damage queue, a word in the link-event queue).
    pub flags: Vec<u16>,
    /// The count, compared signed (`jge` at `0x40619F` / `0x423A22`, `jle` at `0x59DFEC` / `0x40727B`).
    pub count: i32,
    /// The subscriber mask, [`Layout::WIDTH`] bits.
    pub mask: u16,
    /// The slots waiting for each subscriber, [`Layout::WIDTH`] of them, compared signed (`jle` at `0x24695B7` /
    /// `0x40658F`).
    pub pending: Vec<i32>,
    /// The gate byte: set, a post and a pop do nothing (0 in every capture read).
    pub gate: bool,
}

impl<L: Layout> Clone for SubscriberQueue<L> {
    fn clone(&self) -> Self {
        SubscriberQueue { slots: self.slots.clone(), flags: self.flags.clone(), count: self.count, mask: self.mask, pending: self.pending.clone(), gate: self.gate }
    }
}

impl<L: Layout> Default for SubscriberQueue<L> {
    fn default() -> Self {
        SubscriberQueue { slots: vec![L::blank(); L::CAPACITY], flags: vec![0; L::CAPACITY], count: 0, mask: 0, pending: vec![0; L::WIDTH], gate: false }
    }
}

/// An m32 load and store through the x87 (`fld dword` / `fstp dword`, invalid masked): a signalling NaN comes back
/// quiet (its quiet bit `0x00400000` set, its payload kept); every other value, denormals included, unchanged.
fn x87_f32_copy(w: u32) -> u32 {
    if w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 {
        w | 0x0040_0000
    } else {
        w
    }
}

fn word(s: &Slot, o: usize) -> u32 {
    u32::from_le_bytes([s[o], s[o + 1], s[o + 2], s[o + 3]])
}

fn put(s: &mut Slot, o: usize, w: u32) {
    s[o..o + 4].copy_from_slice(&w.to_le_bytes());
}

/// `0x4070C0(eax = dst, ecx = src)`: `+0x00`, `+0x04`, `+0x0C`, `+0x10`, `+0x18`, `+0x1C`, `+0x20` moved; `+0x08` and
/// `+0x24`..`+0x38` through the x87 ([`x87_f32_copy`]); the word `+0x14` (`0x4070DC`); bits 0..5 of `+0x3C`, one field
/// at a time (`0x40711B`–`0x407160`). `+0x16`, `+0x17` and bits 6..31 of `+0x3C` keep the destination's.
pub fn copy_4070c0(dst: &mut Slot, src: &Slot) {
    for o in [0x00, 0x04, 0x0C, 0x10, 0x18, 0x1C, 0x20] {
        put(dst, o, word(src, o));
    }
    for o in [0x08, 0x24, 0x28, 0x2C, 0x30, 0x34, 0x38] {
        put(dst, o, x87_f32_copy(word(src, o)));
    }
    dst[0x14] = src[0x14];
    dst[0x15] = src[0x15];
    let bits = word(src, 0x3C) & 0x3F;
    put(dst, 0x3C, (word(dst, 0x3C) & !0x3F) | bits);
}

impl<L: Layout> SubscriberQueue<L> {
    /// Subscribe (`0x520270`; `0x520AE0`): the lowest bit clear in the mask is set and its complement answered; 0 when
    /// all [`Layout::WIDTH`] are taken (`0x52028E`; `0x520B1B`).
    pub fn subscribe(&mut self) -> u32 {
        for k in 0..L::WIDTH as u32 {
            let bit = 1u16 << k;
            if self.mask & bit == 0 {
                self.mask |= bit;
                return !k;
            }
        }
        0
    }

    /// Post (`0x406170`; `0x4239F0`): nothing while the gate byte is set (`0x4B6C01`; `0x4E908E`); with fewer than
    /// [`Layout::CAPACITY`] slots used, the message copied ([`Layout::copy`]) into the slot at the count
    /// (`0x4061A1`–`0x4061AD`; `0x423A28`–`0x423A6E`), its flag the mask (`0x4061BD`; `0x423A7D`), the count + 1, and
    /// each subscriber of the mask's count + 1 (`0x4061D3`–`0x4061E5`; `0x423AA5`–`0x423AB1`); a full queue drops the
    /// message (`0x40619F`; `0x423A22`). Answers whether it went in.
    pub fn post(&mut self, message: &L::Slot) -> bool {
        if self.gate || self.count >= L::CAPACITY as i32 {
            return false;
        }
        let n = self.count as usize;
        L::copy(&mut self.slots[n], message);
        self.flags[n] = self.mask;
        self.count += 1;
        for k in 0..L::WIDTH {
            if self.mask >> k & 1 != 0 {
                self.pending[k] += 1;
            }
        }
        true
    }

    /// The compactor (`0x59DFE0`; `0x407270`): the slots whose flag is not 0 moved down in order (each through
    /// [`Layout::copy`] with its flag, `0x59E005`–`0x59E029`; `0x40729A`–`0x4072D9`; a slot already in place is not
    /// copied), and the count the slots kept.
    pub fn compact(&mut self) {
        let mut j = 0usize;
        for i in 0..self.count.max(0) as usize {
            if self.flags[i] != 0 {
                if j != i {
                    let src = self.slots[i].clone();
                    L::copy(&mut self.slots[j], &src);
                    self.flags[j] = self.flags[i];
                }
                j += 1;
            }
        }
        self.count = j as i32;
    }

    /// Pop (`0x2469560`: args the buffer and the handle, `eax` the most slots, `ret 8`; `0x406540`: the same with `ecx`
    /// the most): 0 while the gate byte is set; 0 when the subscriber's count is not above 0 (`0x24695B7`;
    /// `0x40658F`). Else, in slot order while the buffer has room, each slot holding the subscriber's bit loses it and
    /// is copied ([`Layout::copy`]) into the buffer's next slot; a slot whose flag that left 0 makes the compactor run
    /// after the walk (`0x2469650`; `0x406654`). Then the subscriber's count less the slots copied, or 0 when none was
    /// (`0x2469672`–`0x246969D`; `0x406659`–`0x40668F`). Answers the slots copied.
    ///
    /// A handle no subscribe answers (its complement [`Layout::WIDTH`] or more; 0 among them) would read a count past
    /// the counts: an error here.
    /// The damage queue's walk base (`esi`) is the answer of a SecuROM VM call (`0x24695E5`–`0x24695FE`); that it is
    /// the first slot, `0x1194470`, is INFERRED from the walk's indexing (the gate hooks the call with the compactor's
    /// base word `[0x2460138]`, `0x1194470` in the capture). The link-event queue's is the immediate `0x11CA5B0`
    /// (`0x4065CA`, the slots' `+0x08`).
    pub fn pop(&mut self, handle: u32, buffer: &mut [L::Slot]) -> Result<usize, String> {
        if self.gate {
            return Ok(0);
        }
        let k = !handle;
        if k as usize >= L::WIDTH {
            return Err(format!("{}'s pop 0x{:X} with handle 0x{handle:08X}, no subscriber's (its count would be read at 0x{:08X})", L::NAME, L::POP, L::COUNTS.wrapping_add(k.wrapping_mul(4))));
        }
        let k = k as usize;
        if self.pending[k] <= 0 {
            return Ok(0);
        }
        let bit = 1u16 << k;
        let (mut out, mut emptied) = (0usize, false);
        for i in 0..self.count.max(0) as usize {
            if out >= buffer.len() {
                break;
            }
            if self.flags[i] & bit != 0 {
                self.flags[i] &= !bit;
                if self.flags[i] == 0 {
                    emptied = true;
                }
                L::copy(&mut buffer[out], &self.slots[i]);
                out += 1;
            }
        }
        if emptied {
            self.compact();
        }
        if out > 0 {
            self.pending[k] -= out as i32;
        } else {
            self.pending[k] = 0;
        }
        Ok(out)
    }

    /// Unsubscribe (`0x5A0980`, `edi` = the handle's word; `0x406700`, its address the argument): a handle of 0 does
    /// nothing (`0x5A0984`; `0x40670A`). Else its bit leaves the mask (`0x5A0997`; `0x40671D`); when its count is not 0
    /// (`0x5A09A5`; `0x40672C`), every slot's flag loses the bit (`0x5A09B4`; `0x406741`), its count becomes 0, and the
    /// compactor runs when a flag was left 0 (the damage queue's SecuROM call at `0x5A09EF`: `[0x245A820] − [0x4DC6B1]
    /// − 1` = `0x520F30`; `0x40676D`). The handle's word becomes 0 (`0x5A0A0F`; `0x406772`).
    ///
    /// A handle no subscribe answers (its complement [`Layout::WIDTH`] or more) would read a count past the counts: an
    /// error.
    pub fn unsubscribe(&mut self, handle: &mut u32) -> Result<(), String> {
        if *handle == 0 {
            return Ok(());
        }
        let k = !*handle;
        if k as usize >= L::WIDTH {
            return Err(format!("{}'s unsubscribe 0x{:X} with handle 0x{:08X}, no subscriber's (its count would be read at 0x{:08X})", L::NAME, L::UNSUBSCRIBE, *handle, L::COUNTS.wrapping_add(k.wrapping_mul(4))));
        }
        let k = k as usize;
        let bit = 1u16 << k;
        self.mask &= !bit;
        if self.pending[k] != 0 {
            let mut emptied = false;
            for f in self.flags.iter_mut().take(self.count.max(0) as usize) {
                *f &= !bit;
                if *f == 0 {
                    emptied = true;
                }
            }
            self.pending[k] = 0;
            if emptied {
                self.compact();
            }
        }
        *handle = 0;
        Ok(())
    }
}

/// One of retail's subscribers: its bit, its reader, how many slots one of its pops asks for, and the stream that
/// owns its port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Subscriber {
    pub bit: u8,
    /// The function that pops the subscriber's slots.
    pub reader: u32,
    pub name: &'static str,
    /// The stream whose port the reader waits for.
    pub stream: &'static str,
    /// The slots one pop of the reader asks for (`eax` before its `0x526680`; `ecx` before its `0x406540`).
    pub per_pop: usize,
}

/// Retail's subscribers, in bit order (PROVEN: the handle words `[[0x14A5DBC]+0x98]` = `~0`, `[0x1175F20]` = `~1`,
/// `[0x14B7E40]` = `~2`, `[0x1532FC8]` = `~3`, `[0xED9C68]` = `~4` in both captures, mask `0x1F`). Each takes the
/// lowest free bit when it subscribes, so this is also their order of registration.
/// - bit 0: the event system's listeners `0x5EB560` (registered inline in `0x5EAD50` at `0x5EAEC1`; at most 0x20 a
///   pop, `0x5EB5A0`; each listener's vtable `+8` tests a slot, `+0xC` takes it);
/// - bit 1: the AI stimulus reactor `0x59BE00` (registered at `0x501103` / through `0x520270` at `0x5FD3F5`; one a
///   pop; amount above `[0xB9B700]` 5.0 → `0x665AF0`, `0x59B3F0`);
/// - bit 2: the object `0x14B7E20` (vtable `0xBCDBE4`, its slot `+0x14` `0x693A20` subscribes at `0x693AA8`); its
///   reader is moved code (`0x2463690`, one a pop) handing each slot to `0x696C90`, which looks the guid up in the
///   container at `0x17C0110` (INFERRED: BoneControllerRuntime) and calls each controller's vtable `+0x38`;
/// - bit 3: the damage applier `0x5228A0` (the object `0x1532FB0`, `0x51CE40` subscribes at `0x51CE4B`; all its
///   pending slots a pop): the struck guid's RuntimeHealth row (`0x17BEF80`) at or above `[0xB97EEC]` 0.01 → the
///   damage arms `0x522060` / `0x522490`, `0x521B10`;
/// - bit 4: `0x58A610` (`0x58B540` subscribes at `0x58B56F`; one a pop): its argument byte 0 and the slot's `+0x0C`
///   not above 0 → `0x58A3E0`.
pub const RETAIL_SUBSCRIBERS: [Subscriber; 5] = [
    Subscriber { bit: 0, reader: 0x5E_B560, name: "the event system's listeners", stream: "vehicles", per_pop: 0x20 },
    Subscriber { bit: 1, reader: 0x59_BE00, name: "the AI stimulus reactor", stream: "ai", per_pop: 1 },
    Subscriber { bit: 2, reader: 0x69_6C90, name: "the controllers' +0x38", stream: "anim", per_pop: 1 },
    Subscriber { bit: 3, reader: 0x52_28A0, name: "the damage applier", stream: "vehicles", per_pop: CAPACITY },
    Subscriber { bit: 4, reader: 0x58_A610, name: "0x58A3E0's reader", stream: "vehicles", per_pop: 1 },
];

/// The queue with retail's subscribers, registered in their order ([`RETAIL_SUBSCRIBERS`]), their handles, and how
/// many slots each has taken since the game began.
pub struct DamageQueueGame {
    pub queue: DamageQueue,
    pub handles: [u32; 5],
    pub taken: [usize; 5],
    /// The logging readers that have reported their first slot.
    reported: [bool; 5],
    /// The slots bit 2 ([`DAMAGE_CONTROLLERS`]) took since the last [`Self::take_controllers`], at most [`CAPACITY`].
    controllers: Vec<Slot>,
    /// The slots bit 1 ([`DAMAGE_REACTOR`]) took since the last [`Self::take_reactor`], at most [`CAPACITY`].
    reactor: Vec<Slot>,
}

/// The index of the AI stimulus reactor's reader `0x59BE00` in [`RETAIL_SUBSCRIBERS`]: it is read at its place in the
/// frame and its slots are kept for the reactor's frame ([`DamageQueueGame::take_reactor`]).
pub const DAMAGE_REACTOR: usize = 1;

/// The index of the controllers' reader `0x696C90` in [`RETAIL_SUBSCRIBERS`]: it runs at its place in the frame and keeps its
/// slots for the controller pass ([`DamageQueueGame::take_controllers`]).
pub const DAMAGE_CONTROLLERS: usize = 2;

///The index of the damage applier `0x5228A0` in [`RETAIL_SUBSCRIBERS`]: the weapon pass reads it
/// ([`DamageQueueGame::take_applier`]), not a logging drain.
pub const DAMAGE_APPLIER: usize = 3;

impl Default for DamageQueueGame {
    fn default() -> Self {
        let mut queue = DamageQueue::default();
        let handles = RETAIL_SUBSCRIBERS.map(|_| queue.subscribe());
        DamageQueueGame { queue, handles, taken: [0; 5], reported: [false; 5], controllers: Vec::new(), reactor: Vec::new() }
    }
}

impl DamageQueueGame {
    /// The damage messages the reactor's reader (bit 1, [`DAMAGE_REACTOR`]) has taken, in order (`0x59BE00`'s third queue).
    pub fn take_reactor(&mut self) -> Vec<Slot> {
        std::mem::take(&mut self.reactor)
    }

    /// The damage messages the controllers' reader `0x696C90` (bit 2, [`DAMAGE_CONTROLLERS`]) has taken, in order, each for the
    /// controller of its guid (vtable `+0x38` = `0x68A450`, [`crate::spawn::controllers_struck`]).
    pub fn take_controllers(&mut self) -> Vec<Slot> {
        std::mem::take(&mut self.controllers)
    }

    /// The damage applier's slots ([`DAMAGE_APPLIER`]), popped until a pop answers 0 as `0x5228AC` loops: its bit is taken
    /// off each, and a slot another subscriber has still to read stays in the queue. The weapon pass calls it at
    /// `0x51D1FF`'s place in `0x51CFF0`.
    pub fn take_applier(&mut self) -> Result<Vec<Slot>, String> {
        let mut buffer = vec![[0u8; 64]; RETAIL_SUBSCRIBERS[DAMAGE_APPLIER].per_pop];
        let mut all = Vec::new();
        loop {
            let n = self.queue.pop(self.handles[DAMAGE_APPLIER], &mut buffer)?;
            if n == 0 {
                self.taken[DAMAGE_APPLIER] += all.len();
                return Ok(all);
            }
            all.extend_from_slice(&buffer[..n]);
        }
    }

    /// Subscriber `sub`'s reader (an index of [`RETAIL_SUBSCRIBERS`]; the ported [`DAMAGE_APPLIER`] is an error), popping
    /// its slots until a pop answers 0, as the readers loop. **LOG**: the reader is not ported; the first slot it ever
    /// pops is reported on one stderr line naming the subscriber, its reader, the stream that owns it and the slot's
    /// guid, amount, `+0x04` and `+0x0C` words and `+0x3C` bits, and nothing else follows from any; the queue itself
    /// drains as retail's does. The reader's own conditions on running are not modelled (they are its unported code).
    /// Its place in the frame: [`FRAME_READERS`]. Answers the slots it popped. Two bits keep their slots instead of
    /// logging them: [`DAMAGE_CONTROLLERS`] and [`DAMAGE_REACTOR`].
    pub fn drain_reader(&mut self, sub: usize) -> Result<usize, String> {
        let s = RETAIL_SUBSCRIBERS.get(sub).ok_or_else(|| format!("the damage queue 0x1194470 has no subscriber {sub}"))?;
        if sub == DAMAGE_APPLIER {
            return Err(format!("the damage queue's subscriber bit {} ({}) is ported: its reader is not a logging drain", s.bit, s.name));
        }
        let mut buffer = vec![[0u8; 64]; s.per_pop];
        let mut taken = 0;
        loop {
            let n = self.queue.pop(self.handles[sub], &mut buffer)?;
            if n == 0 {
                break;
            }
            if sub == DAMAGE_CONTROLLERS {
                let room = CAPACITY - self.controllers.len();
                self.controllers.extend_from_slice(&buffer[..n.min(room)]);
            } else if sub == DAMAGE_REACTOR {
                let room = CAPACITY - self.reactor.len();
                self.reactor.extend_from_slice(&buffer[..n.min(room)]);
            } else if !std::mem::replace(&mut self.reported[sub], true) {
                let slot = &buffer[0];
                eprintln!(
                    "[damage-queue] LOG (once): subscriber bit {} ({}, reader 0x{:06X}, {} stream, not ported) takes guid 0x{:08X} amount {} word4 0x{:08X} link {} bits 0x{:02X}",
                    s.bit,
                    s.name,
                    s.reader,
                    s.stream,
                    word(slot, 0),
                    f32::from_bits(word(slot, 8)),
                    word(slot, 4),
                    word(slot, 0x0C),
                    word(slot, 0x3C) & 0x3F
                );
            }
            taken += n;
        }
        self.taken[sub] += taken;
        Ok(taken)
    }
}

/// The link-event queue `0x11CA560`'s instance ([`LinkQueue`]).
#[derive(Clone, Copy, Debug)]
pub struct Link;

/// The link-event queue's capacity (`cmp eax, 0x64` at `0x423A1F`): a post to a full queue is dropped (`jge 0x423AB3`).
pub const LINK_CAPACITY: usize = 0x64;

impl Layout for Link {
    type Slot = LinkEvent;
    const NAME: &'static str = "the link-event queue 0x11CA560";
    const CAPACITY: usize = LINK_CAPACITY;
    /// The subscribe `0x520AE0` walks sixteen bits (`cmp eax, 0x10` at `0x520B16`); the mask `[0x11CA564]` and the
    /// flags `0x11CB3B8[n]` are words.
    const WIDTH: usize = 16;
    const COUNTS: u32 = 0x011C_A568;
    const POP: u32 = 0x0040_6540;
    const UNSUBSCRIBE: u32 = 0x0040_6700;
    fn blank() -> LinkEvent {
        LinkEvent::default()
    }
    /// Every move of the queue's (the post `0x423A28`–`0x423A6E`, the pop `0x4065F9`–`0x406639`, the compactor
    /// `0x40729A`–`0x4072D3`): `+0x00`, `+0x04`, `+0x08` through the x87 ([`x87_f32_copy`]); `+0x0C`..`+0x1C` moved;
    /// the bytes `+0x20`, `+0x21`; `+0x22` / `+0x23` keep the destination's.
    fn copy(dst: &mut LinkEvent, src: &LinkEvent) {
        for (d, s) in dst.position.iter_mut().zip(src.position) {
            *d = x87_f32_copy(s);
        }
        dst.kind = src.kind;
        dst.object = src.object;
        dst.target = src.target;
        dst.seat = src.seat;
        dst.word_1c = src.word_1c;
        dst.bytes_20[0] = src.bytes_20[0];
        dst.bytes_20[1] = src.bytes_20[1];
    }
}

/// The link-event queue `0x11CA560`.
pub type LinkQueue = SubscriberQueue<Link>;

/// One 0x24-byte event of the link-event queue `0x11CA560`, as its posters write it (`0x4239F0`'s argument `esi`)
/// and its readers read it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinkEvent {
    /// `+0x00`..`+0x08`: a position's three floats, as bits (the posters read so far write `[0x11766F0..F8]` there,
    /// 0 in every capture).
    pub position: [u32; 3],
    /// `+0x0C`: the kind (the seat pump's table `0x53F288`, the slot `0x433430`'s 3 / 7 / 0xB).
    pub kind: u32,
    /// `+0x10`: the object (the rider, the hero).
    pub object: u32,
    /// `+0x14`: the use's target (kind 0: the entrance, `0x69D24D`).
    pub target: u32,
    /// `+0x18`: the seat (kinds 3 / 7 / 0xB; 0 on kind 0).
    pub seat: u32,
    /// `+0x1C` (kind 7: the seat again; kind 0xB: the old seat).
    pub word_1c: u32,
    /// `+0x20`..`+0x23`: the bytes `+0x20` and `+0x21` (read by kind 4's arm, `0x53F193`); the queue's moves never
    /// write `+0x22` / `+0x23`.
    pub bytes_20: [u8; 4],
}

impl LinkEvent {
    /// The event of `bytes` (the gate's 0x24-byte form).
    pub fn from_bytes(bytes: &[u8; 0x24]) -> LinkEvent {
        let w = |o: usize| u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
        LinkEvent {
            position: [w(0), w(4), w(8)],
            kind: w(0x0C),
            object: w(0x10),
            target: w(0x14),
            seat: w(0x18),
            word_1c: w(0x1C),
            bytes_20: [bytes[0x20], bytes[0x21], bytes[0x22], bytes[0x23]],
        }
    }

    /// The event's 0x24 bytes.
    pub fn to_bytes(&self) -> [u8; 0x24] {
        let mut b = [0u8; 0x24];
        for (k, v) in [self.position[0], self.position[1], self.position[2], self.kind, self.object, self.target, self.seat, self.word_1c].iter().enumerate() {
            b[4 * k..4 * k + 4].copy_from_slice(&v.to_le_bytes());
        }
        b[0x20..0x24].copy_from_slice(&self.bytes_20);
        b
    }
}

/// The link-event queue's subscribers the port registers, in its order of registration ([`LinkQueueGame`]); `bit`
/// is the bit each holds in retail. PROVEN by the handle words in the mid-mission and new-game captures (mask
/// `0x07FF` in all five; `handoff/parity/ws-vehicles33/handles_scan.txt`, `ai_h.txt`, `bit4.txt`):
/// - bit 0: the physics pump `0x404930`'s link-event arm (`0x4052BA`; handle `[[0x117504C]+0x23F0]`, subscribed at
///   `0x40490E`), ported: [`crate::havok::HavokGame::pump_link_events`];
/// - bit 1: the event system (handle `[[0x14A5DBC]+0xA4]`, subscribed inline in `0x5EAD50` at `0x5EAF4A`; its
///   reader `0x5EB560` pops at most 0x38, `0x5EBAAD`);
/// - bit 2: the seat pump `0x532F80` (handle `[0xD6CB70]`, the object `0xD6CB60`'s `+0x10`, vtable `0xBB3A74`,
///   subscribed by its slot `+0xC` `0x532E20`; 0x10 a pop), ported for its first loop:
///   [`crate::riding::seat_pump`];
/// - bit 3: the object `0x14B7E20` (vtable `0xBCDBE4`, the damage queue's bit 2; handle `+0x34` `[0x14B7E54]`,
///   subscribed at `0x693AD0`); its reader is moved code (`0x2463480`, one a pop);
/// - bit 4: the object `0x1453884` (`[0x117614C]`, vtable `0xBCF180`; handle `+0x28` `[0x14538AC]`, subscribed by its
///   slot `+0x28` `0x6C0F60`); its reader `0x6C0B30` pops 0x100;
/// - bit 5: handle `[0x1175D74]` (stored at `0x2487B74` in moved code); its readers `0x5017B0` / `0x501ADA` pop one;
/// - bit 6: the object `0x1532FB0` (the damage queue's bit 3, the damage applier's; handle `+0x38` `[0x1532FE8]`,
///   subscribed at `0x51CE8B`); its reader `0x51D2EF` pops 0x80;
/// - bit 7: the sound translator's handle block `[0x15386D0]` (`0x2005F500` in both captures) `+0x1C`; its reader
///   `0x5FDA10` (called at `0x5FAADC`) pops one at a time until none is left, ported: [`crate::sound_events`];
/// - bit 8: the object `0xD8A430` (vtable `0xBB3724`; handle `+0x18` `[0xD8A448]`, subscribed by its slot `+0x14`
///   `0x513880` at `0x5138A8`); its reader is moved code (`0x2479FA8`, 0x100 a pop) handing each event to `0x514470`;
/// - bit 9: the player's current state. In both captures it is the vehicle state (vtable `0xBCE838`, handle `+0xC`,
///   subscribed by its slot `+0x10` `0x6AABC0`, unsubscribed by `+0x14` `0x6AAC10`; its reader, slot `+0xC`
///   `0x6AAD10`, pops one: `mov ecx, 1` at `0x6AAD2D`). The on-foot state (vtable `0xBCE788`) holds its handle at
///   `+0x1C` (`0x6AA5B0` subscribes, `0x6AA690` unsubscribes; its reader `0x6AA7C0` pops `ebx + 1` at `0x6AA7F5`).
///   That the states swap the bit as the hero gets in and out is INFERRED from those slots; the port has no player
///   states, so it holds the bit as one subscriber for whichever state retail would hold;
/// - bit 10: handle `[0xED9C70]` (subscribed at `0x58B595` when 0; the damage queue's bit 4's object block); its
///   reader `0x58AACA` pops one.
///
/// Registered in bit order, the port's mask is retail's `0x07FF` and each subscriber sits at its retail bit.
pub const LINK_SUBSCRIBERS: [Subscriber; 11] = [
    Subscriber { bit: 0, reader: 0x40_4930, name: "the physics pump's link-event arm", stream: "vehicles", per_pop: 1 },
    Subscriber { bit: 1, reader: 0x5E_B560, name: "the event system's listeners", stream: "vehicles", per_pop: 0x38 },
    Subscriber { bit: 2, reader: 0x53_2F80, name: "the seat pump", stream: "vehicles", per_pop: 0x10 },
    Subscriber { bit: 3, reader: 0x246_3480, name: "the object 0x14B7E20's reader", stream: "anim", per_pop: 1 },
    Subscriber { bit: 4, reader: 0x6C_0B30, name: "the object 0x1453884's reader", stream: "unassigned", per_pop: 0x100 },
    Subscriber { bit: 5, reader: 0x50_17B0, name: "[0x1175D74]'s reader", stream: "unassigned", per_pop: 1 },
    Subscriber { bit: 6, reader: 0x51_D2EF, name: "the object 0x1532FB0's reader", stream: "vehicles", per_pop: 0x80 },
    Subscriber { bit: 7, reader: 0x5F_DA10, name: "the sound translator", stream: "audio", per_pop: 1 },
    Subscriber { bit: 8, reader: 0x51_4470, name: "the object 0xD8A430's reader", stream: "unassigned", per_pop: 0x100 },
    Subscriber { bit: 9, reader: 0x6A_AD10, name: "the player's current state (vehicle state 0x6AAD10, on foot 0x6AA7C0)", stream: "vehicles", per_pop: 1 },
    Subscriber { bit: 10, reader: 0x58_AACA, name: "[0xED9C70]'s reader", stream: "vehicles", per_pop: 1 },
];

/// [`LINK_SUBSCRIBERS`]' index of the physics pump's link-event arm.
pub const LINK_PHYSICS_PUMP: usize = 0;
/// [`LINK_SUBSCRIBERS`]' index of the seat pump.
pub const LINK_SEAT_PUMP: usize = 2;
/// [`LINK_SUBSCRIBERS`]' index of the sound translator.
pub const LINK_SOUND: usize = 7;
/// [`LINK_SUBSCRIBERS`]' index of the player's current state (bit 9).
pub const LINK_PLAYER_STATE: usize = 9;
/// [`LINK_SUBSCRIBERS`]' index of the object `0xD8A430`'s reader (bit 8): each event goes to `0x514470`, which is
/// `jmp [0x2459D2C]` and that slot holds the front-light handler `0x24864C0` (`mercs2_vehicle::lamps::front_lamp_rule`).
pub const LINK_FRONT_LAMP: usize = 8;

/// The link-event queue with the subscribers the port registers ([`LINK_SUBSCRIBERS`], in that order), their
/// handles, and how many events each logging subscriber has taken since the game began.
pub struct LinkQueueGame {
    pub queue: LinkQueue,
    pub handles: [u32; 11],
    pub taken: [usize; 11],
    /// The events [`LINK_FRONT_LAMP`]'s reader took, in order, for the front-light handler `0x24864C0` until its
    /// consumer takes them ([`Self::take_front_lamp_events`]).
    pub front_lamp: Vec<LinkEvent>,
}

impl Default for LinkQueueGame {
    fn default() -> Self {
        let mut queue = LinkQueue::default();
        let handles = LINK_SUBSCRIBERS.map(|_| queue.subscribe());
        LinkQueueGame { queue, handles, taken: [0; 11], front_lamp: Vec::new() }
    }
}

impl LinkQueueGame {
    /// The post `0x4239F0` ([`SubscriberQueue::post`]): whether the event went in.
    pub fn post(&mut self, event: &LinkEvent) -> bool {
        self.queue.post(event)
    }

    /// One pop `0x406540` of at most `most` events for subscriber `sub` (an index of [`LINK_SUBSCRIBERS`]).
    pub fn pop(&mut self, sub: usize, most: usize) -> Result<Vec<LinkEvent>, String> {
        let mut buffer = vec![LinkEvent::default(); most];
        let n = self.queue.pop(self.handles[sub], &mut buffer)?;
        buffer.truncate(n);
        Ok(buffer)
    }

    /// The events waiting for subscriber `sub` (its count `0x11CA568[k]`).
    pub fn waiting(&self, sub: usize) -> i32 {
        self.queue.pending[!self.handles[sub] as usize]
    }

    /// The events in the queue, in order.
    pub fn events(&self) -> &[LinkEvent] {
        &self.queue.slots[..self.queue.count.max(0) as usize]
    }

    /// The events [`LINK_FRONT_LAMP`]'s reader took since the last call.
    pub fn take_front_lamp_events(&mut self) -> Vec<LinkEvent> {
        std::mem::take(&mut self.front_lamp)
    }

    /// Subscriber `sub`'s reader (an index of [`LINK_SUBSCRIBERS`], one of the eight unported ones: not
    /// [`LINK_PHYSICS_PUMP`], [`LINK_SEAT_PUMP`] or [`LINK_SOUND`], an error), popping its events until a pop answers 0, as the
    /// readers loop. **LOG**: each event is reported on one stderr line naming the subscriber, its retail bit, its
    /// reader, the stream that owns it and the event's kind, object, `+0x14` and `+0x18` words, and nothing else
    /// follows from it. The reader's own conditions on running are not modelled (they are its unported code). Its
    /// place in the frame: [`FRAME_READERS`], or the player tick for [`LINK_PLAYER_STATE`]. Answers the events it
    /// popped.
    pub fn drain_reader(&mut self, sub: usize) -> Result<usize, String> {
        let s = LINK_SUBSCRIBERS.get(sub).ok_or_else(|| format!("the link-event queue 0x11CA560 has no subscriber {sub}"))?;
        if [LINK_PHYSICS_PUMP, LINK_SEAT_PUMP, LINK_SOUND].contains(&sub) {
            return Err(format!("the link-event queue's subscriber bit {} ({}) is ported: its reader is not a logging drain", s.bit, s.name));
        }
        let mut taken = 0;
        loop {
            let events = self.pop(sub, s.per_pop)?;
            if events.is_empty() {
                break;
            }
            if sub == LINK_FRONT_LAMP {
                self.front_lamp.extend(events.iter().cloned());
            } else {
                for e in &events {
                    eprintln!(
                        "[link-queue] LOG: subscriber bit {} ({}, reader 0x{:06X}, {} stream, not ported) takes kind 0x{:X} object 0x{:08X} target 0x{:08X} seat 0x{:08X}",
                        s.bit, s.name, s.reader, s.stream, e.kind, e.object, e.target, e.seat
                    );
                }
            }
            taken += events.len();
        }
        self.taken[sub] += taken;
        Ok(taken)
    }
}

/// The human-state transition queue `0x122ECE8`'s instance ([`TransitionQueue`]).
#[derive(Clone, Copy, Debug)]
pub struct Transition;

/// The transition queue's capacity (`cmp eax, 0x400` at `0x68CF4E`): a post to a full queue is dropped (`jge 0x68CFB5`).
pub const TRANSITION_CAPACITY: usize = 0x400;

/// One 0x18-byte record of the transition queue, as the HumanStateMachine setter `0x68CC00` stages it on its stack
/// (`0x31C0089`..`0x31C00B1`, code map §2.2) and its readers read it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StateTransition {
    /// `+0x00`: the human's guid (the HumanStateMachine's `+0x00`; `0x696D00` looks the BoneControllerRuntime up by it).
    pub guid: u32,
    /// `+0x04` / `+0x08`: the stance and action set.
    pub stance: u32,
    pub action: u32,
    /// `+0x0C` / `+0x10`: the stance and action before (the HumanStateMachine's `+0x04` / `+0x08` when it ran).
    pub old_stance: u32,
    pub old_action: u32,
    /// `+0x14`: 0 from the setter.
    pub word_14: u32,
}

impl StateTransition {
    /// The record of `bytes` (the gate's 0x18-byte form).
    pub fn from_bytes(bytes: &[u8; 0x18]) -> StateTransition {
        let w = |o: usize| u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
        StateTransition { guid: w(0), stance: w(4), action: w(8), old_stance: w(0xC), old_action: w(0x10), word_14: w(0x14) }
    }

    /// The record's 0x18 bytes.
    pub fn to_bytes(&self) -> [u8; 0x18] {
        let mut b = [0u8; 0x18];
        for (k, v) in [self.guid, self.stance, self.action, self.old_stance, self.old_action, self.word_14].iter().enumerate() {
            b[4 * k..4 * k + 4].copy_from_slice(&v.to_le_bytes());
        }
        b
    }
}

impl Layout for Transition {
    type Slot = StateTransition;
    const NAME: &'static str = "the human-state transition queue 0x122ECE8";
    const CAPACITY: usize = TRANSITION_CAPACITY;
    /// The subscribe `0x4068D0` walks eight bits (`cmp eax, 8` at `0x4068E9`); the mask `[0x122ECC4]` and the flags
    /// `0x1234CE8[n]` are bytes.
    const WIDTH: usize = 8;
    const COUNTS: u32 = 0x0122_ECC8;
    const POP: u32 = 0x0040_6780;
    const UNSUBSCRIBE: u32 = 0x0057_DDD0;
    fn blank() -> StateTransition {
        StateTransition::default()
    }
    /// Every move of the queue's is three `movq` of the slot's qwords: all 0x18 bytes, bit for bit.
    fn copy(dst: &mut StateTransition, src: &StateTransition) {
        *dst = *src;
    }
}

/// The human-state transition queue `0x122ECE8`.
pub type TransitionQueue = SubscriberQueue<Transition>;

/// Retail's subscribers of the transition queue, in bit order (PROVEN: the mask `[0x122ECC4]` = `0xFF` and the
/// count 0 in all five `updated-chris-exports` captures; the handle words in the mid-mission and new-game captures,
/// `handoff/parity/ws-anim9/dr_queue_state.txt`, `dr_handles1.txt` .. `dr_handles3.txt`). Each takes the lowest free
/// bit when it subscribes, so this is also their order of registration:
/// - bit 0: the physics pump `0x404930` (handle `[[0x117504C]+0x23D4]`, subscribed at `0x4048CC`; pops one at
///   `0x404A13` / `0x404ABB`);
/// - bit 1: the event system's listeners `0x5EB560` (handle `[[0x14A5DBC]+0xC8]`, subscribed inline in `0x5EAD50`
///   (`0x5EB0A6`..`0x5EB1F9`); pops at most 0x55 at `0x5ECBE1`);
/// - bit 2: the seat pump `0x532F80` (handle `[0xD6CB84]`, the object `0xD6CB60`'s `+0x24`, subscribed at `0x532E75`;
///   0x10 a pop at `0x53313F`, each record to `0x53F2A0`);
/// - bit 3: the object `0xD6CBD4` (vtable `0xBB1288`, its slot `+0xC` `0x4CCCD0` subscribes at `0x4CCCDB`; handle `+0x14`
///   `[0xD6CBE8]`); its reader `0x677320` pops one;
/// - bit 4: handle `[0x1176008]` (subscribed at `0x4C0586`); its reader `0x62E990` pops one (`0x62EE44`);
/// - bit 5: the animation system `0x14B7E20` (handle `+0x24` `[0x14B7E44]`, subscribed by its slot `+0x14` `0x693A20` at
///   `0x693AB0`); its reader is moved code (`0x24636F2`, one a pop) handing each record to `0x696D00`, which walks the
///   guid's BoneControllerRuntime `+0x14` list calling each object's vtable `+0x34`: ported,
///   [`crate::spawn::drain_transitions`];
/// - bit 6: the object `0x1532FB0` (the damage applier's; handle `+0x30` `[0x1532FE0]`, subscribed at `0x51CE7B`); its
///   reader `0x51CFF0` pops 0x80 (`0x51D290`);
/// - bit 7: the AI's handle block `[0x15386D0]` `+0x18` (`0x2005F518` in both captures); its reader `0x5FDA10` pops one
///   (`0x5FDBF1`).
pub const TRANSITION_SUBSCRIBERS: [Subscriber; 8] = [
    Subscriber { bit: 0, reader: 0x40_4930, name: "the physics pump's transition arm", stream: "vehicles", per_pop: 1 },
    Subscriber { bit: 1, reader: 0x5E_B560, name: "the event system's listeners", stream: "vehicles", per_pop: 0x55 },
    Subscriber { bit: 2, reader: 0x53_F2A0, name: "the seat pump's transition loop", stream: "vehicles", per_pop: 0x10 },
    Subscriber { bit: 3, reader: 0x67_7320, name: "the object 0xD6CBD4's reader", stream: "unassigned", per_pop: 1 },
    Subscriber { bit: 4, reader: 0x62_E990, name: "[0x1176008]'s reader", stream: "unassigned", per_pop: 1 },
    Subscriber { bit: 5, reader: 0x69_6D00, name: "the bone controllers' +0x34", stream: "anim", per_pop: 1 },
    Subscriber { bit: 6, reader: 0x51_CFF0, name: "the object 0x1532FB0's reader", stream: "vehicles", per_pop: 0x80 },
    Subscriber { bit: 7, reader: 0x5F_DA10, name: "the AI's transition reader", stream: "ai", per_pop: 1 },
];

/// [`TRANSITION_SUBSCRIBERS`]' index of the animation system's reader (bit 5).
pub const TRANSITION_ANIM: usize = 5;

/// The transition queue with retail's subscribers, registered in their order ([`TRANSITION_SUBSCRIBERS`]), their
/// handles, and how many records each logging subscriber has taken since the game began. The game holds one, beside
/// the link and damage queues ([`crate::havok::HavokGame::transition_queue`]).
pub struct TransitionQueueGame {
    pub queue: TransitionQueue,
    pub handles: [u32; 8],
    pub taken: [usize; 8],
    /// The records bit 6's reader `0x51CFF0` took, which the weapon owner's action handler reads
    /// ([`Self::take_weapon_records`]). INFERRED: that `0x51CFF0` hands the hero's transitions to `FUN_0051C200`.
    weapon_records: Vec<StateTransition>,
    /// The records bit 1's reader `0x5EB560` took, which the `Event.HumanStateTransition` registrations test
    /// ([`Self::take_listener_records`]).
    listener_records: Vec<StateTransition>,
}

impl Default for TransitionQueueGame {
    fn default() -> Self {
        let mut queue = TransitionQueue::default();
        let handles = TRANSITION_SUBSCRIBERS.map(|_| queue.subscribe());
        TransitionQueueGame { queue, handles, taken: [0; 8], weapon_records: Vec::new(), listener_records: Vec::new() }
    }
}

/// [`TRANSITION_SUBSCRIBERS`]' index of the event system's listener reader (bit 1): its records go to the
/// `Event.HumanStateTransition` registrations ([`TransitionQueueGame::take_listener_records`]).
pub const TRANSITION_LISTENERS: usize = 1;

/// [`TRANSITION_SUBSCRIBERS`]' index of the object `0x1532FB0`'s reader `0x51CFF0` (bit 6): its records go to the weapon
/// owner's action handler ([`TransitionQueueGame::take_weapon_records`]).
pub const TRANSITION_WEAPON: usize = 6;

impl TransitionQueueGame {
    /// The records bit 6's reader took since the last call, in order.
    pub fn take_weapon_records(&mut self) -> Vec<StateTransition> {
        std::mem::take(&mut self.weapon_records)
    }

    /// The records bit 1's reader took since the last call, in order.
    pub fn take_listener_records(&mut self) -> Vec<StateTransition> {
        std::mem::take(&mut self.listener_records)
    }

    /// The post `0x68CF20` ([`SubscriberQueue::post`]): whether the record went in.
    pub fn post(&mut self, record: &StateTransition) -> bool {
        self.queue.post(record)
    }

    /// One pop `0x406780` of at most `most` records for subscriber `sub` (an index of [`TRANSITION_SUBSCRIBERS`]).
    pub fn pop(&mut self, sub: usize, most: usize) -> Result<Vec<StateTransition>, String> {
        let mut buffer = vec![StateTransition::default(); most];
        let n = self.queue.pop(self.handles[sub], &mut buffer)?;
        buffer.truncate(n);
        Ok(buffer)
    }

    /// Subscriber `sub`'s reader (an index of [`TRANSITION_SUBSCRIBERS`], one of the seven unported ones: not
    /// [`TRANSITION_ANIM`], an error), popping its records until a pop answers 0, as the readers loop. **LOG**: each
    /// record is reported on one stderr line naming the subscriber, its retail bit, its reader, the stream that owns it
    /// and the record's words, and nothing else follows from it. The reader's own conditions on running are not modelled
    /// (they are its unported code). Answers the records it popped.
    pub fn drain_reader(&mut self, sub: usize) -> Result<usize, String> {
        let s = TRANSITION_SUBSCRIBERS.get(sub).ok_or_else(|| format!("the transition queue 0x122ECE8 has no subscriber {sub}"))?;
        if sub == TRANSITION_ANIM {
            return Err(format!("the transition queue's subscriber bit {} ({}) is ported: its reader is not a logging drain", s.bit, s.name));
        }
        let mut taken = 0;
        loop {
            let records = self.pop(sub, s.per_pop)?;
            if records.is_empty() {
                break;
            }
            if sub == TRANSITION_WEAPON {
                self.weapon_records.extend_from_slice(&records);
                taken += records.len();
                continue;
            }
            if sub == TRANSITION_LISTENERS {
                self.listener_records.extend_from_slice(&records);
                taken += records.len();
                continue;
            }
            for r in &records {
                eprintln!(
                    "[transition-queue] LOG: subscriber bit {} ({}, reader 0x{:06X}, {} stream, not ported) takes guid 0x{:08X} stance 0x{:08X} action 0x{:08X} from 0x{:08X} / 0x{:08X}",
                    s.bit, s.name, s.reader, s.stream, r.guid, r.stance, r.action, r.old_stance, r.old_action
                );
            }
            taken += records.len();
        }
        self.taken[sub] += taken;
        Ok(taken)
    }

    /// The seven logging readers ([`Self::drain_reader`]) in bit order.
    pub fn drain_logging_readers(&mut self) -> Result<(), String> {
        for sub in (0..TRANSITION_SUBSCRIBERS.len()).filter(|&s| s != TRANSITION_ANIM) {
            self.drain_reader(sub)?;
        }
        Ok(())
    }
}

/// One 12-byte message of the AI message ring `0x12476F0`: `{guid, event, arg}` (the posters' `esi` record, e.g. the
/// instant seat's at `0x53A24E`..`0x53A25A`; the HumanStateMachine reader takes `+0x00` as the guid and `+0x04` as the
/// event, `0x2475197`).
pub type AiMessage = [u32; 3];

/// The AI message ring's subscribers, in bit order (PROVEN: the mask `[0x12476AC]` = `0x3F` in the mid-mission and
/// new-game captures, and the handle words, each `~bit`, in both: `[[0x14A5DBC]+0xC4]` = `~0`, `[0xD6CB74]` = `~1`,
/// `[0xD6CBF0]` = `~2`, `[0xD6CC04]` = `~3`, `[0x14B7E48]` = `~4`, `[[0x15386D0]+0x04]` = `~5`;
/// `handoff/parity/ws-anim11/`). The subscribe is `0x45DF90` (the lowest clear bit of the sixteen-bit mask, `~bit`, 0
/// when all sixteen are taken), so this is also their order of registration:
/// - bit 0: the event system's listeners (pop at `0x5ECAF4`, at most 0xAA);
/// - bit 1: the seat pump `0x532F80`'s ring loop (pops at `0x532FEA` / `0x53301E`, 0x10, each to `0x53F400`);
/// - bit 2: the melee object `0xD6CBD4`'s reader `0x4CD2E0` (pops at `0x4CD2FF` / `0x4CD7CF`, one): ported,
///   [`crate::melee::Melee::requests`];
/// - bit 3: the HumanStateMachine's event reader, moved code `0x2474FD0` (`0x4F90C0`, `jmp [0x2458CE0]`, called by the
///   master tick at `0x4C9916`; 0x10 a pop): ported, [`crate::spawn::hsm_ring_reader`];
/// - bit 4: the animation system (moved `0x2463780`, one a pop, each to `0x696D70`);
/// - bit 5: the AI's handle block `[0x15386D0]` `+0x04` (pop at `0x5FDA7E`, one).
pub const AI_RING_SUBSCRIBERS: [Subscriber; 6] = [
    Subscriber { bit: 0, reader: 0x5E_CAF4, name: "the event system's listeners", stream: "vehicles", per_pop: 0xAA },
    Subscriber { bit: 1, reader: 0x53_F400, name: "the seat pump's ring loop", stream: "vehicles", per_pop: 0x10 },
    Subscriber { bit: 2, reader: 0x4C_D2E0, name: "the melee object's reader", stream: "melee", per_pop: 1 },
    Subscriber { bit: 3, reader: 0x0247_4FD0, name: "the HumanStateMachine's event reader", stream: "anim", per_pop: 0x10 },
    Subscriber { bit: 4, reader: 0x69_6D70, name: "the bone controllers' +0x30", stream: "anim", per_pop: 1 },
    Subscriber { bit: 5, reader: 0x5F_DA10, name: "the AI's message reader", stream: "ai", per_pop: 1 },
];

/// [`AI_RING_SUBSCRIBERS`]' index of the HumanStateMachine's event reader (bit 3).
pub const AI_RING_HSM: usize = 3;
/// [`AI_RING_SUBSCRIBERS`]' index of the melee object's reader (bit 2).
pub const AI_RING_MELEE: usize = 2;

/// The AI message ring (post `0x423D10`, pop `0x4CEBA0`; [`mercs2_core::broadcast`], gated against the exe there)
/// with retail's subscribers registered in their order ([`AI_RING_SUBSCRIBERS`]), their channels, and how many
/// messages each logging subscriber has taken since the game began. The game holds one, beside the transition queue
/// ([`crate::havok::HavokGame::ai_ring`]).
pub struct AiRingGame {
    pub ring: mercs2_core::broadcast::BroadcastQueue<AiMessage, u16>,
    pub channels: [mercs2_core::broadcast::Channel; 6],
    pub taken: [usize; 6],
    /// The messages the seat pump's ring loop `0x53F400` (subscriber bit 1) took, for the streaming world's RiderLink
    /// state machine ([`Self::take_seat_records`]).
    seat_records: Vec<AiMessage>,
    /// The messages the event system's listener reader (subscriber bit 0, `0x5ECAF4`) took, which the
    /// `Event.HumanActionComplete` registrations test ([`Self::take_listener_messages`]).
    listener_messages: Vec<AiMessage>,
}

impl Default for AiRingGame {
    fn default() -> Self {
        let mut ring = mercs2_core::broadcast::BroadcastQueue::new();
        let channels = AI_RING_SUBSCRIBERS.map(|_| ring.subscribe().expect("a fresh ring has sixteen free bits"));
        AiRingGame { ring, channels, taken: [0; 6], seat_records: Vec::new(), listener_messages: Vec::new() }
    }
}

/// [`AI_RING_SUBSCRIBERS`]' index of the event system's listener reader (bit 0): its messages go to the
/// `Event.HumanActionComplete` registrations ([`AiRingGame::take_listener_messages`]).
pub const AI_RING_LISTENERS: usize = 0;

/// [`AI_RING_SUBSCRIBERS`]' index of the seat pump's ring loop (bit 1), whose reader `0x53F400` is the RiderLink state machine
/// ([`crate::game_world::StreamingWorld::rider_ring_event`]).
pub const AI_RING_SEAT_PUMP: usize = 1;

impl AiRingGame {
    /// The messages bit 1's reader took since the last call, in order.
    pub fn take_seat_records(&mut self) -> Vec<AiMessage> {
        std::mem::take(&mut self.seat_records)
    }

    /// The messages bit 0's reader took since the last call, in order.
    pub fn take_listener_messages(&mut self) -> Vec<AiMessage> {
        std::mem::take(&mut self.listener_messages)
    }

    /// The post `0x423D10`: whether the message went in (a full ring or a set gate byte drops it).
    pub fn post(&mut self, message: AiMessage) -> bool {
        self.ring.post(message) == mercs2_core::broadcast::Posted::Queued
    }

    /// One pop `0x4CEBA0` of at most `most` messages for subscriber `sub` (an index of [`AI_RING_SUBSCRIBERS`]).
    pub fn pop(&mut self, sub: usize, most: usize) -> Result<Vec<AiMessage>, String> {
        let channel = *self.channels.get(sub).ok_or_else(|| format!("the AI message ring has no subscriber {sub}"))?;
        let mut buffer = vec![[0u32; 3]; most];
        let n = self.ring.consume(channel, &mut buffer);
        buffer.truncate(n);
        Ok(buffer)
    }

    /// Subscriber `sub`'s reader (an index of [`AI_RING_SUBSCRIBERS`], one of the five unported ones: not
    /// [`AI_RING_HSM`], an error), popping its messages until a pop answers 0. **LOG**: each message is reported on one
    /// stderr line naming the subscriber, its retail bit, its reader, the stream that owns it and the message's words,
    /// and nothing else follows from it. The reader's own conditions on running are not modelled. Answers the messages
    /// it popped.
    pub fn drain_reader(&mut self, sub: usize) -> Result<usize, String> {
        let s = AI_RING_SUBSCRIBERS.get(sub).ok_or_else(|| format!("the AI message ring has no subscriber {sub}"))?;
        if sub == AI_RING_HSM || sub == AI_RING_MELEE {
            return Err(format!("the AI message ring's subscriber bit {} ({}) is ported: its reader is not a logging drain", s.bit, s.name));
        }
        let mut taken = 0;
        loop {
            let messages = self.pop(sub, s.per_pop)?;
            if messages.is_empty() {
                break;
            }
            if sub == AI_RING_SEAT_PUMP {
                self.seat_records.extend_from_slice(&messages);
                taken += messages.len();
                continue;
            }
            if sub == AI_RING_LISTENERS {
                self.listener_messages.extend_from_slice(&messages);
                taken += messages.len();
                continue;
            }
            for m in &messages {
                eprintln!(
                    "[ai-ring] LOG: subscriber bit {} ({}, reader 0x{:06X}, {} stream, not ported) takes guid 0x{:08X} event 0x{:08X} arg 0x{:08X}",
                    s.bit, s.name, s.reader, s.stream, m[0], m[1], m[2]
                );
            }
            taken += messages.len();
        }
        self.taken[sub] += taken;
        Ok(taken)
    }

    /// The four logging readers ([`Self::drain_reader`]) in bit order.
    pub fn drain_logging_readers(&mut self) -> Result<(), String> {
        for sub in (0..AI_RING_SUBSCRIBERS.len()).filter(|&s| s != AI_RING_HSM && s != AI_RING_MELEE) {
            self.drain_reader(sub)?;
        }
        Ok(())
    }
}

/// The clip-event queue `0x1211B70` (push `0x67BE70`, pop `0x4CE810`): 0x100 records, the subscriber mask `0x1211B4C`
/// (`0x3F` in both captures) stamped on each record at `0x1212770 + i`, the unread counts at `0x1211B50`. Its
/// subscribers in bit order, from the handle words of the mid-mission and new-game captures
/// (`handoff/parity/ws-melee1/probe/clipq_*.txt`): bit 0 the event system (`[[0x14A5DBC]+0xBC]` = `~0`, pop `0x5EC914`),
/// bit 1 the melee object (`[0xD6CBE4]` = `~1`, pop in `0x3270000`), bit 2 the animation system (INFERRED: a `~2` word of
/// its handle block `0x14B7E30`, pop `0x6953EC`), bit 3 the camera (INFERRED: `[0x14A5D84]` = `~3`, pop `0x70F4C4`), bit 4
/// the damage applier's object (`[0x1532FD8]` = `~4`, pop `0x51D0C6`), bit 5 the sound translator (`[[0x15386D0]+8]` =
/// `~5`, pop `0x5FDAB4`).
pub const CLIP_SUBSCRIBERS: [Subscriber; 6] = [
    Subscriber { bit: 0, reader: 0x5E_C914, name: "the event system's clip events", stream: "vehicles", per_pop: 0xAA },
    Subscriber { bit: 1, reader: 0x0327_0000, name: "the melee object's clip events", stream: "melee", per_pop: 1 },
    Subscriber { bit: 2, reader: 0x69_53EC, name: "the animation system's clip events", stream: "anim", per_pop: 1 },
    Subscriber { bit: 3, reader: 0x70_F4C4, name: "the camera's clip events", stream: "camera", per_pop: 1 },
    Subscriber { bit: 4, reader: 0x51_D0C6, name: "the damage applier object's clip events", stream: "vehicles", per_pop: 0x80 },
    Subscriber { bit: 5, reader: 0x5F_DAB4, name: "the sound translator's clip events", stream: "audio", per_pop: 1 },
];

/// [`CLIP_SUBSCRIBERS`]' index of the melee object (bit 1).
pub const CLIP_MELEE: usize = 1;
/// [`CLIP_SUBSCRIBERS`]' index of the sound translator (bit 5).
pub const CLIP_SOUND: usize = 5;

/// The clip-event queue `0x1211B70` with retail's six subscribers ([`CLIP_SUBSCRIBERS`]). The samplers' events go in
/// ([`Self::post`]); the melee object and the sound translator each read every one; the other four take theirs and say
/// once that they are not ported.
pub struct ClipEventQueueGame {
    pub queue: mercs2_core::broadcast::BroadcastQueue<mercs2_anim::graph::QueuedClipEvent, u8>,
    pub channels: [mercs2_core::broadcast::Channel; 6],
    full_logged: bool,
    unported_logged: [bool; 6],
}

impl Default for ClipEventQueueGame {
    fn default() -> Self {
        let mut queue = mercs2_core::broadcast::BroadcastQueue::with_capacity(mercs2_anim::graph::CLIP_EVENT_QUEUE_CAPACITY);
        let channels = CLIP_SUBSCRIBERS.map(|_| queue.subscribe().expect("a fresh queue has eight free bits"));
        ClipEventQueueGame { queue, channels, full_logged: false, unported_logged: [false; 6] }
    }
}

impl ClipEventQueueGame {
    /// `0x67BE70` for each event in order; a full queue drops the push, as retail does, and the first drop is logged.
    pub fn post(&mut self, events: &[mercs2_anim::graph::QueuedClipEvent]) {
        for e in events {
            if self.queue.post(*e) == mercs2_core::broadcast::Posted::Full && !self.full_logged {
                self.full_logged = true;
                println!("[clip] clip-event queue 0x1211B70 full (0x100 records): dropped 0x{:08X} 0x{:08X}", e.a, e.b);
            }
        }
    }

    /// Every record waiting for subscriber `sub` (an index of [`CLIP_SUBSCRIBERS`]), in post order.
    pub fn take(&mut self, sub: usize) -> Vec<mercs2_anim::graph::QueuedClipEvent> {
        let mut out = Vec::new();
        let mut rec = [mercs2_anim::graph::QueuedClipEvent { a: 0, b: 0, guid: 0, mask: 0 }];
        while self.queue.consume(self.channels[sub], &mut rec) == 1 {
            out.push(rec[0]);
        }
        out
    }

    /// The four readers no stream has ported: their records are taken, and the first one each takes is logged.
    pub fn drain_unported(&mut self) {
        for sub in (0..CLIP_SUBSCRIBERS.len()).filter(|&s| s != CLIP_MELEE && s != CLIP_SOUND) {
            let taken = self.take(sub);
            if let Some(e) = taken.first().filter(|_| !self.unported_logged[sub]) {
                self.unported_logged[sub] = true;
                let s = &CLIP_SUBSCRIBERS[sub];
                println!(
                    "[unported] 0x{:08X} {} (clip-event queue bit {}, {} stream): first event 0x{:08X} 0x{:08X} of 0x{:08X} taken, nothing follows",
                    s.reader, s.name, s.bit, s.stream, e.a, e.b, e.guid
                );
            }
        }
    }
}

/// One 0x28-byte record of the knock queue: an impulse for an object's owner. The melee knock `0x4CE590` posts one at
/// `0x4CE61C`, the round's hit `0x525CE0` one at `0x525D61`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct KnockRecord {
    /// `+0x00` the object struck.
    pub guid: u32,
    /// `+0x04` the size.
    pub force: f32,
    /// `+0x08` the direction.
    pub dir: [f32; 3],
    /// `+0x14` the point; `x` = `FLT_MAX` (`[0xBEA9AC]`) for none.
    pub point: [f32; 3],
    /// `+0x20` the owner's link index.
    pub link: i32,
    /// `+0x24`: not 0 takes the owner's `+0x18` (`0x433370`) and makes the ragdoll controller pass it over (`0x6919DD`).
    pub word_24: u32,
}

/// The knock queue's subscribers in bit order (PROVEN: mask `[0x11A4894]` = 3 in the mid-mission capture,
/// `ws-melee1/knockq_mm.txt`; the animation system's handle `[0x14B7E3C]` = `~1`):
/// - bit 0: the physics pump `0x404930`'s arm `0x404C46` (handle `+0x23E0`), [`crate::havok::HavokGame::pump_knocks`];
/// - bit 1: the animation system's reader at `0x2463624` (the moved `0x694070`, at `0x4C9939`): each record to `0x696C20`,
///   the struck man's bone controllers' `+0x3C`, of which only the RagdollController's is not `ret 4` (`0x6919A0`,
///   [`crate::ragdoll::Ragdolls::knock`]).
pub const KNOCK_SUBSCRIBERS: [Subscriber; 2] = [
    Subscriber { bit: 0, reader: 0x40_4C46, name: "the physics pump's knock arm", stream: "physics", per_pop: 1 },
    Subscriber { bit: 1, reader: 0x0246_3624, name: "the animation system's knock reader", stream: "anim", per_pop: 1 },
];
/// [`KNOCK_SUBSCRIBERS`]' index of the physics pump's arm.
pub const KNOCK_PUMP: usize = 0;
/// [`KNOCK_SUBSCRIBERS`]' index of the animation system's reader.
pub const KNOCK_ANIM: usize = 1;

/// The knock queue `0x11A4890`'s instance of the mechanism ([`KnockQueue`]): 0x400 slots of 0x28 bytes at `0x11A48B8`,
/// flag bytes `0x11AE8B8[n]`, an eight-bit mask `[0x11A4894]`, counts `0x11A4898[k]`, gate byte `[0x11AECB8]`. The exe
/// has no unsubscribe for it (nothing but the subscribe `0x406350` and the reset `0x45A170` writes the mask).
#[derive(Clone, Copy, Debug)]
pub struct Knock;

/// One knock queue slot's bytes ([`KnockRecord`]'s 0x28).
pub type KnockSlot = [u8; 0x28];

impl Layout for Knock {
    type Slot = KnockSlot;
    const NAME: &'static str = "the knock queue 0x11A4890";
    const CAPACITY: usize = 0x400;
    /// The subscribe `0x406350` walks eight bits (`cmp eax, 8` at `0x406369`).
    const WIDTH: usize = 8;
    const COUNTS: u32 = 0x011A_4898;
    const POP: u32 = 0x0040_6200;
    /// The exe has no unsubscribe for this queue.
    const UNSUBSCRIBE: u32 = 0;
    fn blank() -> KnockSlot {
        [0; 0x28]
    }
    /// The move of the compactor `0x407170` (`0x407192`–`0x4071C6`): the words `+0x00`, `+0x20`, `+0x24`, and the floats
    /// `+0x04`..`+0x1C` through the x87 (`fld` / `fstp` m32: a signalling NaN is quieted).
    fn copy(dst: &mut KnockSlot, src: &KnockSlot) {
        let word = |s: &KnockSlot, o: usize| u32::from_le_bytes([s[o], s[o + 1], s[o + 2], s[o + 3]]);
        for o in [0x00, 0x20, 0x24] {
            dst[o..o + 4].copy_from_slice(&word(src, o).to_le_bytes());
        }
        for o in [0x04, 0x08, 0x0C, 0x10, 0x14, 0x18, 0x1C] {
            dst[o..o + 4].copy_from_slice(&x87_f32_copy(word(src, o)).to_le_bytes());
        }
    }
}

/// The knock queue `0x11A4890`: subscribe `0x406350`, compactor `0x407170` (the pop `0x406200` is
/// [`KnockQueueGame::pop`]'s).
pub type KnockQueue = SubscriberQueue<Knock>;

/// The queue of 0x18-byte records at `0x11AED00` that the physics pump object `0x404930` subscribes to at `0x4048F8`
/// (its handle at `+0x23E4`, [`PumpQueue`]): count `[0x11AECD8]`, flag bytes `0x11B4D00[n]`, an eight-bit mask
/// `[0x11AECDC]`, counts `0x11AECE0[k]`, gate byte `[0x11B5100]`. The exe has no unsubscribe for it.
#[derive(Clone, Copy, Debug)]
pub struct Pump;

/// One slot of the [`PumpQueue`]: 0x18 bytes.
pub type PumpSlot = [u8; 0x18];

impl Layout for Pump {
    type Slot = PumpSlot;
    const NAME: &'static str = "the physics pump's queue 0x11AECD8";
    /// The slots (`0x11AED00`) and the flags (`0x11B4D00`) are 0x6000 bytes apart: 0x400 slots of 0x18.
    const CAPACITY: usize = 0x400;
    /// The subscribe `0x406510` walks eight bits (`cmp eax, 8` at `0x406529`).
    const WIDTH: usize = 8;
    const COUNTS: u32 = 0x011A_ECE0;
    const POP: u32 = 0x0040_63F0;
    /// The exe has no unsubscribe for this queue.
    const UNSUBSCRIBE: u32 = 0;
    fn blank() -> PumpSlot {
        [0; 0x18]
    }
    /// The move of the compactor `0x407200` (`0x407222`–`0x407241`) and of the pop `0x4063F0` (`0x406475`–`0x40649E`):
    /// the words `+0x00` and `+0x14`, the floats `+0x04`..`+0x10` through the x87.
    fn copy(dst: &mut PumpSlot, src: &PumpSlot) {
        let word = |s: &PumpSlot, o: usize| u32::from_le_bytes([s[o], s[o + 1], s[o + 2], s[o + 3]]);
        for o in [0x00, 0x14] {
            dst[o..o + 4].copy_from_slice(&word(src, o).to_le_bytes());
        }
        for o in [0x04, 0x08, 0x0C, 0x10] {
            dst[o..o + 4].copy_from_slice(&x87_f32_copy(word(src, o)).to_le_bytes());
        }
    }
}

/// The physics pump's queue `0x11AECD8`: subscribe `0x406510`, compactor `0x407200`, pop `0x4063F0`.
pub type PumpQueue = SubscriberQueue<Pump>;

impl PumpQueue {
    /// The pop `0x4063F0` (`eax` the handle, the buffer on the stack, `ret 4`): it takes one slot at most (the loop stops
    /// when the buffer's one slot is full, `0x406451`–`0x406456`), the walk of [`SubscriberQueue::pop`] with a buffer of
    /// one. Answers the slot taken, or `None` for 0. The exe also stores `fs:[0x2C]`'s first word's `+8` at `[0x11B5104]`
    /// (`0x406406`–`0x406416`, once the gate byte is clear): a word of the thread's TLS block, which the port has no
    /// counterpart for and which no instruction reads by its address (xrefs: this store and the reset `0x459A50`), so it is left out.
    pub fn pop_one(&mut self, handle: u32) -> Result<Option<PumpSlot>, String> {
        let mut buffer = [Pump::blank()];
        let n = self.pop(handle, &mut buffer)?;
        Ok((n == 1).then_some(buffer[0]))
    }
}

/// The knock queue (post `0x42BD90` → `0x42BD96`, pop `0x406200`, compact `0x407170`, subscribe `0x406350`): count
/// `[0x11A4890]`, mask `[0x11A4894]` (a byte), counts `0x11A4898`, 0x400 records of 0x28 bytes at `0x11A48B8`, flag
/// bytes `0x11AE8B8`, gate byte `[0x11AECB8]`. A post to a full queue is dropped (`0x42BDC3`); each pop takes one record.
pub struct KnockQueueGame {
    pub queue: mercs2_core::broadcast::BroadcastQueue<KnockRecord, u8>,
    pub channels: [mercs2_core::broadcast::Channel; 2],
    full_logged: bool,
}

impl Default for KnockQueueGame {
    fn default() -> Self {
        let mut queue = mercs2_core::broadcast::BroadcastQueue::new();
        let channels = KNOCK_SUBSCRIBERS.map(|_| queue.subscribe().expect("a fresh queue has eight free bits"));
        KnockQueueGame { queue, channels, full_logged: false }
    }
}

impl KnockQueueGame {
    /// The post `0x42BD90`; a full queue drops it, the first drop is logged.
    pub fn post(&mut self, r: KnockRecord) {
        if self.queue.post(r) == mercs2_core::broadcast::Posted::Full && !self.full_logged {
            self.full_logged = true;
            println!("[knock] the knock queue 0x11A4890 is full (0x400 records): dropped the record of 0x{:08X}", r.guid);
        }
    }

    /// One pop `0x406200` for subscriber `sub` (an index of [`KNOCK_SUBSCRIBERS`]).
    pub fn pop(&mut self, sub: usize) -> Option<KnockRecord> {
        let mut out = [KnockRecord::default()];
        (self.queue.consume(self.channels[sub], &mut out) == 1).then_some(out[0])
    }
}

/// The queue a logging reader pops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Queue {
    /// The damage queue `0x1194470` ([`RETAIL_SUBSCRIBERS`]).
    Damage,
    /// The link-event queue `0x11CA560` ([`LINK_SUBSCRIBERS`]).
    Link,
}

/// A logging reader's place in retail's frame: the master tick `0x4C9740`'s call that reaches it, and the
/// subscriber (its queue and its index in that queue's table).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FramePlace {
    pub call: u32,
    pub queue: Queue,
    pub sub: usize,
}

/// The logging readers the master tick `0x4C9740` reaches after the seat pump (`0x4C990C`) and before the physics
/// pump's second call (`0x4C9C5B`), in frame order. PROVEN by the bytes (`handoff/parity/ws-vehicles34/`
/// `master_tick.txt`, `reader_calls.txt`, `pop_calls.txt`, `containment.txt`): none of these master-tick calls is
/// skipped by a jump of the tick (`master_tick_jumps.txt`), and within one callee the readers run in the order of
/// their call sites (no `ret` between them, except `0x502510`'s, below). The callees' own conditions on reaching a
/// reader are not read, except `0x502510`'s and `0x694D80`'s:
/// - `0x4C9939` → `0x6955D0` → `0x694D80` (`0x69561B`) → `0x694070` (`0x694DC3`, unconditional) → `jmp [0x245EFE8]` =
///   `0x2463480` in the mid-mission and new-game captures (`slots34.txt`): the link queue's bit 3 (pop of
///   `[0x14B7E54]` at `0x2463499`), then the damage queue's bit 2 (pop of `[0x14B7E40]` at `0x246369A` → `0x696C90`);
/// - `0x4C9970` → `0x502510`: the damage queue's bit 1 (`0x502591` → `0x59AE40` → `0x59BE00`), then the link queue's
///   bit 5 (`0x5025D1` → `0x5017B0`, pops at `0x5017CC` / `0x501AFB`; reached only when `[0xDFBD77]` is 0,
///   `0x502599`; the whole of `0x502510`'s work needs `[[0x1175CDC]+0x63]` set, `0x502527`);
/// - `0x4C99A9` → `0x5A1890` → `0x5EB560` (`0x5A19AC`): the damage queue's bit 0 (pop `0x5EB5B3`), then the link
///   queue's bit 1 (pop `0x5EBAB2`);
/// - `0x4C9A1D` → `0x51CFF0`: the damage queue's bit 3 (`0x51D1FF` → `0x5228A0`), then the link queue's bit 6 (pop
///   `0x51D311`);
/// - `0x4C9B26` → `0x6CD1E0` → `0x6C0B30` (`0x6CD28B`): the link queue's bit 4;
/// - `0x4C9B78` → `0x5FA950` → `0x5FDA10` (`0x5FAADC`): the link queue's bit 7, ported and read in its own place
///   ([`crate::script_host::GameScriptHost::update_sound_events`]), so not listed;
/// - `0x4C9C10` → `0x58A800`: the damage queue's bit 4 (`0x58AB03` → `0x58A610`), then the link queue's bit 10 (pop
///   `0x58AC8D`);
/// - `0x4C9C18` → `0x513900` (`jmp [0x2459104]` = `0x2479EE0` in both captures): the link queue's bit 8 (pop of
///   `[0xD8A448]` at `0x2479FBF`, each event to `0x514470`).
///
/// The link queue's bit 9 (the player's current state) is read earlier, by the player tick (`0x4C9861` →
/// `0x62E810` → `0x6A0770` (`0x62E856`), whose state walk calls each state's slot `+0xC` at `0x6A0933`), before
/// the physics (`0x4C987B` / `0x4C988F`).
///
/// The damage queue's bit 3 (`0x4C9A1D` → `0x51CFF0` → `0x51D1FF`) is ported and read by the weapon pass
/// ([`crate::gameplay::GameplaySystems::tick`]), so not listed. DEPARTURE: the port's weapon pass runs before the physics
/// step, where retail's (`0x4C9A1D`) runs after it (`0x4C988F`, `0x4C98AA`), so damage the step posts reaches bit 3 in the
/// next frame's weapon pass, not in the same frame.
pub const FRAME_READERS: [FramePlace; 11] = [
    FramePlace { call: 0x4C_9939, queue: Queue::Link, sub: 3 },
    FramePlace { call: 0x4C_9939, queue: Queue::Damage, sub: 2 },
    FramePlace { call: 0x4C_9970, queue: Queue::Damage, sub: 1 },
    FramePlace { call: 0x4C_9970, queue: Queue::Link, sub: 5 },
    FramePlace { call: 0x4C_99A9, queue: Queue::Damage, sub: 0 },
    FramePlace { call: 0x4C_99A9, queue: Queue::Link, sub: 1 },
    FramePlace { call: 0x4C_9A1D, queue: Queue::Link, sub: 6 },
    FramePlace { call: 0x4C_9B26, queue: Queue::Link, sub: 4 },
    FramePlace { call: 0x4C_9C10, queue: Queue::Damage, sub: 4 },
    FramePlace { call: 0x4C_9C10, queue: Queue::Link, sub: 10 },
    FramePlace { call: 0x4C_9C18, queue: Queue::Link, sub: 8 },
];

/// The logging readers of [`FRAME_READERS`], in that order (each [`DamageQueueGame::drain_reader`] /
/// [`LinkQueueGame::drain_reader`]).
pub fn drain_frame_readers(damage: &mut DamageQueueGame, link: &mut LinkQueueGame) -> Result<(), String> {
    for p in FRAME_READERS {
        match p.queue {
            Queue::Damage => damage.drain_reader(p.sub)?,
            Queue::Link => link.drain_reader(p.sub)?,
        };
    }
    Ok(())
}

/// The hit ring `0x117D028`'s instance ([`HitRing`]): the hit messages every round's hit posts (`0x532D60` = `jmp
/// [0x245F668]` → `0x5F8A60`), six readers each taking its own copy.
#[derive(Clone, Copy, Debug)]
pub struct Hit;

/// The hit ring's capacity (`[0x24600B8]` = 0x400 in the mid-mission capture, the check at `0x5F8A8D`): a post to a full
/// ring is dropped.
pub const HIT_CAPACITY: usize = 0x400;

/// One slot of the hit ring: the record's 0x5C bytes ([`mercs2_combat::projectile::HitMessage::bytes`]; every move is the copy `0x4B6FA0`, the
/// last store `+0x58`), and the port's serial of the slot ([`mercs2_combat::projectile::HitMessage::serial`]), which moves with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HitSlot {
    pub bytes: [u8; 0x5C],
    pub serial: u32,
}

impl Layout for Hit {
    type Slot = HitSlot;
    const NAME: &'static str = "the hit ring 0x117D028";
    const CAPACITY: usize = HIT_CAPACITY;
    /// The mask `[0x117D004]` is a byte: the bit allocator `0x4B6C60` walks eight bits (16Q section 2.3).
    const WIDTH: usize = 8;
    const COUNTS: u32 = 0x0117_D008;
    const POP: u32 = 0x0051_8B30;
    const UNSUBSCRIBE: u32 = 0x0059_E1A0;
    fn blank() -> HitSlot {
        HitSlot { bytes: [0; 0x5C], serial: 0 }
    }
    fn copy(dst: &mut HitSlot, src: &HitSlot) {
        *dst = *src;
    }
}

/// The hit ring `0x117D028`.
pub type HitRing = SubscriberQueue<Hit>;

/// Retail's six subscribers of the hit ring, in bit order (the mask `[0x117D004]` = `0x3F` in the mid-mission capture,
/// HANDOVER_IMPACT_16Q section 2.2). The handle words of five of them are PROVEN by `mercs2_probe dump-read` of that capture
/// (HANDOVER_IMPACT_20): `[0x1175F18]` = `~0`, `[0x1176010]` = `~1`, `[0x1532FC0]` = `~2`, `[0xD6CF18]` = `~3`,
/// `[0xED9C64]` = `~5`. The sixth, the sound translator's `[obj+0x10]` (reader 5), is bit 4 by elimination (INFERRED: its object's
/// word was not read). The readers are those of HANDOVER_IMPACT_15.
/// - bit 0: reader 4 `0x59BA60` (`0x59BE46` / `0x59BE74`): a radius pass over the actors near the hit;
/// - bit 1: reader 6 `0x62E990`: the effect of a hit that left no puff;
/// - bit 2: reader 2 `0x51CFF0` pass C → `0x525CE0`: the damage;
/// - bit 3: reader 1 `0x4B45A0`..`0x4B4AE0`: its matrix value is only a gate; it picks random points on a box and fills the lists
///   `0xDF9410` / `0xD6B6F0` (pieces or chips, consumers unread, HANDOVER_IMPACT_21U);
/// - bit 4: reader 5 `0x5FDA10` → `0x5FCE10`: the hit sound;
/// - bit 5: reader 3 `0x58A800` (`0x58A85B` / `0x58A9AC`).
pub const HIT_SUBSCRIBERS: [Subscriber; 6] = [
    Subscriber { bit: 0, reader: 0x59_BA60, name: "reader 4, the radius pass over the actors near the hit", stream: "unassigned", per_pop: HIT_CAPACITY },
    Subscriber { bit: 1, reader: 0x62_E990, name: "reader 6, the effect of a hit that left no puff", stream: "unassigned", per_pop: HIT_CAPACITY },
    Subscriber { bit: 2, reader: 0x51_CFF0, name: "reader 2, the damage consumer", stream: "vehicles", per_pop: HIT_CAPACITY },
    Subscriber { bit: 3, reader: 0x4B_45A0, name: "reader 1, what a bullet does to push or chip the hit thing (not read)", stream: "unassigned", per_pop: HIT_CAPACITY },
    Subscriber { bit: 4, reader: 0x5F_DA10, name: "reader 5, the hit sound", stream: "ai", per_pop: HIT_CAPACITY },
    Subscriber { bit: 5, reader: 0x58_A800, name: "reader 3", stream: "unassigned", per_pop: HIT_CAPACITY },
];

/// [`HIT_SUBSCRIBERS`]' indexes of the readers, which are also their bits.
pub const HIT_READER_ALERT: usize = 0;
pub const HIT_READER_EFFECT: usize = 1;
pub const HIT_READER_DAMAGE: usize = 2;
pub const HIT_READER_PUSH: usize = 3;
pub const HIT_READER_SOUND: usize = 4;
pub const HIT_READER_THREE: usize = 5;

/// The hit ring with retail's subscribers registered in their bit order ([`HIT_SUBSCRIBERS`]), their handles, how many
/// records each has taken, and the serial of the next post.
pub struct HitRingGame {
    pub queue: HitRing,
    pub handles: [u32; 6],
    pub taken: [usize; 6],
    reported: [bool; 6],
    next_serial: u32,
}

impl Default for HitRingGame {
    fn default() -> Self {
        let mut queue = HitRing::default();
        let handles = HIT_SUBSCRIBERS.map(|_| queue.subscribe());
        HitRingGame { queue, handles, taken: [0; 6], reported: [false; 6], next_serial: 1 }
    }
}

impl HitRingGame {
    /// The post `0x5F8A60`: the record on the ring, given the next serial. Whether it went in; a full ring drops it.
    pub fn post(&mut self, message: &mercs2_combat::projectile::HitMessage) -> bool {
        let serial = self.next_serial;
        let posted = self.queue.post(&HitSlot { bytes: message.bytes(), serial });
        if posted {
            self.next_serial = self.next_serial.wrapping_add(1).max(1);
        }
        posted
    }

    /// The serial the last successful [`Self::post`] gave.
    pub fn last_serial(&self) -> u32 {
        self.next_serial.wrapping_sub(1).max(1)
    }

    /// One pop of at most `most` records for subscriber `sub` (an index of [`HIT_SUBSCRIBERS`]).
    pub fn pop(&mut self, sub: usize, most: usize) -> Result<Vec<mercs2_combat::projectile::HitMessage>, String> {
        let mut buffer = vec![Hit::blank(); most];
        let n = self.queue.pop(self.handles[sub], &mut buffer)?;
        self.taken[sub] += n;
        Ok(buffer[..n].iter().map(|s| mercs2_combat::projectile::HitMessage::from_bytes(&s.bytes, s.serial)).collect())
    }

    /// The mark that started a puff for the record of `serial` (`FUN_00497180` through its last argument, which `0x5305E0`
    /// stores at `+0x58` as "no puff", `0x530D13`..`0x530D23`): the byte is 0. In the exe the mark runs before the post; the
    /// port's runs after it, so the ring's copy is changed in its slot. False when the record has left the ring.
    pub fn set_puffed(&mut self, serial: u32) -> bool {
        let n = self.queue.count.max(0) as usize;
        match self.queue.slots[..n].iter_mut().find(|s| s.serial == serial) {
            Some(s) => {
                s.bytes[0x58] = 0;
                true
            }
            None => false,
        }
    }

    /// Subscriber `sub`'s reader, not ported: popping its records until a pop answers 0, as the readers loop. **LOG**: the
    /// first record it ever pops is reported on one stderr line naming the subscriber, its reader and the record's
    /// words, and nothing else follows from it; the ring itself drains as retail's does. Answers the records popped.
    pub fn drain_unported(&mut self, sub: usize) -> Result<usize, String> {
        let s = HIT_SUBSCRIBERS.get(sub).ok_or_else(|| format!("the hit ring 0x117D028 has no subscriber {sub}"))?;
        let mut taken = 0;
        loop {
            let records = self.pop(sub, s.per_pop)?;
            if records.is_empty() {
                return Ok(taken);
            }
            if !std::mem::replace(&mut self.reported[sub], true) {
                let r = &records[0];
                eprintln!(
                    "[hit-ring] LOG (once): subscriber bit {} ({}, reader 0x{:06X}, not ported) takes round 0x{:08X} hit 0x{:08X} body {} damage {} key 0x{:08X} surface 0x{:08X}",
                    s.bit, s.name, s.reader, r.round, r.hit, r.body, r.amount, r.damage_key, r.surface_key
                );
            }
            taken += records.len();
        }
    }
}

/// The sound system's two queues, of 0x80 slots and eight subscribers each, which the source music posts to and reads
/// (`mercs2_audio::music`):
/// - the command queue ([`sound::Commands`]): 0x1C-byte slots at `0x122CF20` (count `[0x122CEF8]`), flag bytes
///   `0x122DD20[n]`, mask `[0x122CEFC]`, counts `0x122CF00[k]`, gate byte `[0x122DDA0]`; subscribe `0x58C8E0`, post
///   `0x446340` (body `0x544226`), pop `0x58C7C0` (a buffer of one slot), unsubscribe `0x58C910` (body `0x3100000`),
///   compactor `0x58CB70`;
/// - the cue report queue ([`sound::Reports`]): 0x14-byte slots at `0x122DDE8` (count `[0x122DDC0]`), flag bytes
///   `0x122E7E8[n]`, mask `[0x122DDC4]`, counts `0x122DDC8[k]`, gate byte `[0x122E868]`; subscribe `0x4F2460`, post
///   `0x5FADF0`, pop `0x4F2320`, unsubscribe `0x4F2490` (body `0x248DDAC`), compactor `0x4F26A0`.
///
/// Every move of a slot copies its bytes bit for bit (`movq`).
pub mod sound {
    use super::{Layout, SubscriberQueue};
    use mercs2_audio::music::{CueReport, EngineEvent, SoundQueues, SourceMusicBlock};

    /// The command queue's instance.
    #[derive(Clone, Copy, Debug)]
    pub struct Commands;

    impl Layout for Commands {
        type Slot = [u8; 0x1C];
        const NAME: &'static str = "the sound command queue 0x122CEF8";
        /// `cmp eax, 0x80` (`0x446362`).
        const CAPACITY: usize = 0x80;
        const WIDTH: usize = 8;
        const COUNTS: u32 = 0x0122_CF00;
        const POP: u32 = 0x0058_C7C0;
        const UNSUBSCRIBE: u32 = 0x0058_C910;
        fn blank() -> Self::Slot {
            [0; 0x1C]
        }
        fn copy(dst: &mut Self::Slot, src: &Self::Slot) {
            *dst = *src;
        }
    }

    /// The cue report queue's instance.
    #[derive(Clone, Copy, Debug)]
    pub struct Reports;

    impl Layout for Reports {
        type Slot = [u8; 0x14];
        const NAME: &'static str = "the cue report queue 0x122DDC0";
        /// `cmp eax, 0x80` (`0x5FAE1E`).
        const CAPACITY: usize = 0x80;
        const WIDTH: usize = 8;
        const COUNTS: u32 = 0x0122_DDC8;
        const POP: u32 = 0x004F_2320;
        const UNSUBSCRIBE: u32 = 0x004F_2490;
        fn blank() -> Self::Slot {
            [0; 0x14]
        }
        fn copy(dst: &mut Self::Slot, src: &Self::Slot) {
            *dst = *src;
        }
    }

    pub type CommandQueue = SubscriberQueue<Commands>;
    pub type ReportQueue = SubscriberQueue<Reports>;

    /// One slot popped, as `0x58C7C0` and `0x4F2320` answer a caller that asks for one. With the handle 0 (no
    /// subscribe) both index the word before the subscribers' counts, which is the mask: a mask above 0 passes the
    /// count test, no flag holds the bit (`1 << 31` in a byte), nothing is copied, and the word is zeroed
    /// (`0x58C898`; `0x4F240C`). So the pop takes nothing and clears the mask.
    fn pop_one<L: Layout>(queue: &mut SubscriberQueue<L>, handle: u32) -> Result<Option<L::Slot>, String> {
        if handle == 0 {
            if !queue.gate {
                queue.mask = 0;
            }
            return Ok(None);
        }
        let mut buffer = [L::blank()];
        let taken = queue.pop(handle, &mut buffer)?;
        let [slot] = buffer;
        Ok((taken > 0).then_some(slot))
    }

    /// Both queues, with the handle of the command performer `0x005FD5F0` (`[[0x15386CC]+4]`).
    #[derive(Clone, Default)]
    pub struct SoundQueuesState {
        pub commands: CommandQueue,
        pub reports: ReportQueue,
        /// 0 before the subscribe.
        pub command_reader: u32,
    }

    impl SoundQueuesState {
        /// `0x005FA280`, the sound system's start with the sound-enabled byte `[0x00DF67F4]` set, for these two
        /// queues: the source block's report reader (`+0x84`) and the performer's command reader (`+4`) each
        /// subscribe when they hold 0. The function's other subscribes and calls are not these queues' and are left
        /// out.
        pub fn start(&mut self, block: &mut SourceMusicBlock) {
            if block.report_reader == 0 {
                block.report_reader = self.reports.subscribe();
            }
            if self.command_reader == 0 {
                self.command_reader = self.commands.subscribe();
            }
        }

        /// `0x005FA320`, the sound system's teardown with `[0x00DF67F4]` set, for these two queues: the block's report
        /// reader unsubscribes (`0x005FA34B`), then the performer's command reader (`0x005FA36D`); each handle becomes
        /// 0. The rest of the function is left out.
        pub fn stop(&mut self, block: &mut SourceMusicBlock) -> Result<(), String> {
            self.reports.unsubscribe(&mut block.report_reader)?;
            self.commands.unsubscribe(&mut self.command_reader)
        }
    }

    impl SoundQueues for SoundQueuesState {
        fn post(&mut self, command: EngineEvent) {
            self.commands.post(&command.record());
        }

        fn take_command(&mut self, reader: u32) -> Result<Option<EngineEvent>, String> {
            Ok(pop_one(&mut self.commands, reader)?.map(|slot| EngineEvent::from_record(&slot)))
        }

        fn post_report(&mut self, report: CueReport) {
            self.reports.post(&report.record());
        }

        fn take_report(&mut self, reader: u32) -> Result<Option<CueReport>, String> {
            Ok(pop_one(&mut self.reports, reader)?.map(|slot| CueReport::from_record(&slot)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The slots' starting bytes the gate writes: slot `i`, byte `j` = `(0x40 + 7·i + 13·j) & 0xFF`.
    fn patterned() -> DamageQueue {
        let mut q = DamageQueue::default();
        for (i, s) in q.slots.iter_mut().enumerate() {
            for (j, b) in s.iter_mut().enumerate() {
                *b = ((0x40 + 7 * i + 13 * j) & 0xFF) as u8;
            }
        }
        q
    }

    fn message(name: &str) -> Slot {
        let w: [u32; 16] = match name {
            "A" => [0x4004B3DA, 0, 0x7F800001, 7, 0xEEEEFFFF, 0xBEEF5A00, 1, 2, 3, 0x7F812345, 0x3F800000, 0xFF800001, 0x40000000, 0x7FC00001, 0x00000001, 0xFFFFFFC5],
            "B" => [0x00070001, 0, 0x49742400, 0, 0xEEEEFFFF, 0x12345600, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00000001],
            "C" => [0xDEADBEEF, 0xFFFFFFFF, 0xC2C80000, 0x80000000, 1, 0xA5A5A5A5, 0x11111111, 0x22222222, 0x33333333, 0xBF800000, 0x80000000, 0x7F7FFFFF, 0xFFBFFFFF, 0x00800000, 0x807FFFFF, 0x0000003F],
            "D" => [0x40049FBC, 3, 0x447A0000, 2, 0xEEEEFFFF, 0x00FF00FF, 0, 0, 0, 0x7FA00000, 0, 0, 0, 0, 0, 0xAAAAAAAA],
            "E" => [0x000B378F, 0, 0x7FBFFFFF, 1, 0, 0x0000FFFF, 9, 8, 7, 1, 2, 3, 4, 5, 6, 0x55555555],
            "F" => [0x12345678; 16],
            "G" => [0x0BADF00D, 1, 0x3F000000, 5, 6, 0x5A5A0000, 0, 0, 0, 0xFFC00000, 0, 0, 0, 0, 0, 0x00000002],
            "H" => [0x0BADBEEF, 2, 0x3E800000, 6, 7, 0x0000A5A5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00000004],
            other => panic!("no message {other}"),
        };
        let mut s = [0u8; 64];
        for (k, v) in w.iter().enumerate() {
            put(&mut s, 4 * k, *v);
        }
        s
    }

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02X}")).collect()
    }

    const RECORDED: [usize; 11] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 0x3FF];

    /// What the gate records after a step.
    fn state(q: &DamageQueue) -> [String; 6] {
        [
            format!("{:08X}", q.count as u32),
            format!("{:02X}", q.mask),
            format!("{:02X}", u8::from(q.gate)),
            q.pending.iter().map(|p| format!("{:08X}", *p as u32)).collect::<Vec<_>>().join(","),
            RECORDED.iter().map(|&i| format!("{:02X}", q.flags[i])).collect::<Vec<_>>().join(","),
            RECORDED.iter().map(|&i| hex(&q.slots[i])).collect::<Vec<_>>().join(","),
        ]
    }

    /// How a port under test differs from [`DamageQueue`] (the negative controls).
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Variant {
        Port,
        /// Moves copy all 64 bytes and the floats as bits (no 0x4070C0).
        WholeCopy,
        /// A full queue overwrites its oldest slot (a ring).
        Ring,
        /// The pop leaves the subscriber's count alone when it copies nothing.
        KeepCount,
        /// The pop does not compact.
        NoCompact,
    }

    /// Runs the gate's sequence on `variant`, answering the rows it disagrees with the table on.
    fn run(variant: Variant) -> Vec<usize> {
        let table = include_str!("../gate_data/damage_queue/rows_MM.tsv");
        let mut q = patterned();
        let mut handles = std::collections::HashMap::new();
        let mut bad = Vec::new();
        let mut rows = 0;
        for line in table.lines().filter(|l| !l.starts_with('#') && !l.starts_with("step\t")) {
            rows += 1;
            let f: Vec<&str> = line.split('\t').collect();
            assert_eq!(f.len(), 12, "a row of 12 columns: {line}");
            let step: usize = f[0].parse().expect("the step");
            let hex_arg = |s: &str| usize::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s}: {e}"));
            let (mut ret, mut buf) = ("-".to_string(), "-".to_string());
            match f[1] {
                "sub" => {
                    let h = q.subscribe();
                    handles.insert(step, h);
                    ret = format!("{h:08X}");
                }
                "post" => {
                    let m = message(f[2]);
                    if variant == Variant::Ring && !q.gate && q.count >= CAPACITY as i32 {
                        q.slots.rotate_left(1);
                        q.flags.rotate_left(1);
                        q.count -= 1;
                    }
                    if variant == Variant::WholeCopy && !q.gate && q.count < CAPACITY as i32 {
                        let n = q.count as usize;
                        q.slots[n] = m;
                        q.flags[n] = q.mask;
                        q.count += 1;
                        for k in 0..8 {
                            if q.mask >> k & 1 != 0 {
                                q.pending[k] += 1;
                            }
                        }
                    } else {
                        q.post(&m);
                    }
                }
                "pop" => {
                    let h = handles[&hex_arg(f[2])];
                    let mut b = vec![[0xCCu8; 64]; hex_arg(f[3]) + 1];
                    let max = hex_arg(f[3]);
                    let before = q.clone();
                    let n = q.pop(h, &mut b[..max]).unwrap_or_else(|e| panic!("{e}"));
                    match variant {
                        Variant::KeepCount if n == 0 && !before.gate => q.pending = before.pending,
                        Variant::NoCompact if n > 0 => {
                            q.slots = before.slots.clone();
                            q.flags = before.flags.clone();
                            q.count = before.count;
                            let bit = 1u16 << (!h & 7);
                            let mut taken = 0;
                            for f in q.flags.iter_mut().take(q.count as usize) {
                                if taken < n && *f & bit != 0 {
                                    *f &= !bit;
                                    taken += 1;
                                }
                            }
                        }
                        _ => {}
                    }
                    ret = format!("{n:08X}");
                    buf = b.iter().map(|s| hex(s)).collect();
                }
                "unsub" => {
                    let mut h = if f[2] == "0" { 0 } else { handles[&hex_arg(f[2])] };
                    q.unsubscribe(&mut h).unwrap_or_else(|e| panic!("{e}"));
                    assert_eq!(h, 0, "step {step}: the handle's word after the unsubscribe");
                }
                "gate" => q.gate = f[2] == "1",
                "setcount" => q.count = hex_arg(f[2]) as i32,
                op => panic!("op {op}"),
            }
            let s = state(&q);
            let got = [ret.as_str(), &s[0], &s[1], &s[2], &s[3], &s[4], &s[5], buf.as_str()];
            if got.iter().zip(&f[4..]).any(|(a, b)| a != b) {
                if variant == Variant::Port {
                    for (k, (a, b)) in got.iter().zip(&f[4..]).enumerate() {
                        if a != b {
                            eprintln!("step {step} column {}: port {a}\n  exe {b}", k + 4);
                        }
                    }
                }
                bad.push(step);
            }
        }
        assert_eq!(rows, 37, "the table's rows");
        bad
    }

    /// The queue's code against the exe's bytes (`gate_data/damage_queue/rows_MM.tsv`; notes
    /// `vehicle_bodies/gate/damage_queue.py` on the mid-mission capture): every step's answer, count, mask, gate,
    /// subscriber counts, flag bytes, slot bytes and pop buffer bit for bit. Negative controls, each pinned to the
    /// first step it breaks: whole-slot moves (the first post: the slot's `+0x16`/`+0x17` and the quieted NaNs), a
    /// ring (the drop at 0x400), a pop that keeps the count when it copies nothing, a pop without the compactor.
    #[test]
    fn the_damage_queue_is_the_exes() {
        assert_eq!(run(Variant::Port), Vec::<usize>::new(), "the port differs from the exe at these steps");
        assert_eq!(run(Variant::WholeCopy).first(), Some(&4));
        assert_eq!(run(Variant::Ring).first(), Some(&32));
        assert_eq!(run(Variant::KeepCount).first(), Some(&37));
        assert_eq!(run(Variant::NoCompact).first(), Some(&11));
    }

    /// The five subscribers registered in their order take bits 0..4 (the captures' mask `0x1F`); a damage message
    /// posted reaches all five, and the logging drain takes it out of the queue, which ends empty, every count 0.
    #[test]
    fn the_logging_drain_empties_the_queue() {
        let mut g = DamageQueueGame::default();
        assert_eq!(g.queue.mask, 0x1F);
        assert_eq!(g.handles, [!0, !1, !2, !3, !4]);
        for _ in 0..3 {
            assert!(g.queue.post(&message("B")));
        }
        assert_eq!(g.queue.pending, [3, 3, 3, 3, 3, 0, 0, 0]);
        // The weapon pass takes the applier's bit first: the slots stay for the four others, and it does not see them twice.
        assert_eq!(g.take_applier().unwrap_or_else(|e| panic!("{e}")).len(), 3);
        assert_eq!((g.queue.count, g.queue.pending.clone()), (3, vec![3, 3, 3, 0, 3, 0, 0, 0]), "not freed while a subscriber has still to read it");
        assert_eq!(g.take_applier(), Ok(Vec::new()), "the applier does not read a message twice");
        assert!(g.drain_reader(DAMAGE_APPLIER).expect_err("the applier is ported").contains("bit 3"));
        let drained: [usize; 4] = [0, 1, 2, 4].map(|i| g.drain_reader(i).unwrap_or_else(|e| panic!("{e}")));
        assert_eq!(drained, [3; 4]);
        assert_eq!((g.queue.count, g.queue.pending.clone()), (0, vec![0; 8]), "freed once every subscriber took it");
        // The next frame: nothing is read again.
        assert_eq!((g.take_applier(), [0, 1, 2, 4].map(|i| g.drain_reader(i))), (Ok(Vec::new()), [Ok(0), Ok(0), Ok(0), Ok(0)]));
        // A full queue drops the newest, and draining empties it again.
        for _ in 0..CAPACITY + 1 {
            g.queue.post(&message("B"));
        }
        assert_eq!(g.queue.count, CAPACITY as i32);
        assert_eq!(g.queue.pending[3], CAPACITY as i32, "the 0x401st post was dropped");
        drain_frame_readers(&mut g, &mut LinkQueueGame::default()).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(g.queue.count, CAPACITY as i32, "what the step posts waits for the next frame's weapon pass");
        assert_eq!(g.take_applier().map(|s| s.len()), Ok(CAPACITY));
        assert_eq!(g.taken, [CAPACITY + 3; 5], "the frame's readers and the weapon pass take every damage subscriber's slots");
        assert_eq!(g.queue.count, 0);
        // A handle no subscribe answers is an error at the pop and the unsubscribe; the null handle's unsubscribe
        // does nothing.
        let mut bad = !8u32;
        assert!(g.queue.pop(bad, &mut [[0; 64]]).expect_err("no subscriber's handle").contains("0x2469560"));
        assert!(g.queue.unsubscribe(&mut bad).expect_err("no subscriber's handle").contains("0x5A0980"));
        let mut null = 0;
        g.queue.unsubscribe(&mut null).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(g.queue.mask, 0x1F);
    }

    /// The link-event queue's slots' starting bytes the gate writes: slot `i`, byte `j` = `(0x40 + 7·i + 13·j) & 0xFF`.
    fn link_patterned() -> LinkQueue {
        let mut q = LinkQueue::default();
        for (i, s) in q.slots.iter_mut().enumerate() {
            let b: [u8; 0x24] = std::array::from_fn(|j| ((0x40 + 7 * i + 13 * j) & 0xFF) as u8);
            *s = LinkEvent::from_bytes(&b);
        }
        q
    }

    /// The gate's events (`link_queue.py`'s `EVENTS`): nine words, the last `+0x20`..`+0x23`.
    fn link_event(name: &str) -> LinkEvent {
        let w: [u32; 9] = match name {
            "A" => [0x7F800001, 0x3F800000, 0xFF812345, 0, 0x40005398, 0x40049FBE, 0, 0, 0xA5A50102],
            "B" => [0, 0, 0, 3, 0x40005398, 0, 0x40049FC6, 0, 0x00000000],
            "C" => [0xC2C80000, 0x7FBFFFFF, 0x00000001, 7, 0x40004E98, 0x11111111, 0x400052AB, 0x400052AB, 0x5A5A0001],
            "D" => [0x447A0000, 0x7FA00000, 0x80000000, 0xB, 0xDEADBEEF, 0x22222222, 0x33333333, 0x44444444, 0xFFFFFFFF],
            "E" => [0x7FC00001, 0xFFBFFFFF, 0x807FFFFF, 0x10, 0x0BADF00D, 1, 2, 3, 0x12345678],
            "F" => [0x12345678; 9],
            "G" => [0x3F000000, 0x3E800000, 0x7F800001, 2, 0x0BADBEEF, 4, 5, 6, 0x00FF00FF],
            "H" => [0xFF800001, 0, 0x7F7FFFFF, 0xC, 0x01020304, 7, 8, 9, 0x0000AA55],
            other => panic!("no event {other}"),
        };
        let mut b = [0u8; 0x24];
        for (k, v) in w.iter().enumerate() {
            b[4 * k..4 * k + 4].copy_from_slice(&v.to_le_bytes());
        }
        LinkEvent::from_bytes(&b)
    }

    const LINK_RECORDED: [usize; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 0x62, 0x63];

    /// What the link gate records after a step.
    fn link_state(q: &LinkQueue) -> [String; 6] {
        [
            format!("{:08X}", q.count as u32),
            format!("{:04X}", q.mask),
            format!("{:02X}", u8::from(q.gate)),
            q.pending.iter().map(|p| format!("{:08X}", *p as u32)).collect::<Vec<_>>().join(","),
            LINK_RECORDED.iter().map(|&i| format!("{:04X}", q.flags[i])).collect::<Vec<_>>().join(","),
            LINK_RECORDED.iter().map(|&i| hex(&q.slots[i].to_bytes())).collect::<Vec<_>>().join(","),
        ]
    }

    /// How a link-queue port under test differs from [`LinkQueue`] (the negative controls).
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum LinkVariant {
        Port,
        /// The damage queue's eight-bit mask: a subscribe past bit 7 answers 0.
        Width8,
        /// Moves copy all 0x24 bytes and the floats as bits.
        WholeCopy,
        /// A full queue overwrites its oldest slot (a ring).
        Ring,
        /// The pop leaves the subscriber's count alone when it copies nothing.
        KeepCount,
        /// The pop does not compact.
        NoCompact,
    }

    /// Runs the link gate's sequence on `variant`, answering the rows it disagrees with the table on.
    fn link_run(variant: LinkVariant) -> Vec<usize> {
        let table = include_str!("../gate_data/link_queue/rows_MM.tsv");
        let mut q = link_patterned();
        let mut handles = std::collections::HashMap::new();
        let mut bad = Vec::new();
        let mut rows = 0;
        for line in table.lines().filter(|l| !l.starts_with('#') && !l.starts_with("step\t")) {
            rows += 1;
            let f: Vec<&str> = line.split('\t').collect();
            assert_eq!(f.len(), 12, "a row of 12 columns: {line}");
            let step: usize = f[0].parse().expect("the step");
            let hex_arg = |s: &str| usize::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s}: {e}"));
            let (mut ret, mut buf) = ("-".to_string(), "-".to_string());
            match f[1] {
                "sub" => {
                    let before = q.mask;
                    let mut h = q.subscribe();
                    if variant == LinkVariant::Width8 && h != 0 && !h >= 8 {
                        q.mask = before;
                        h = 0;
                    }
                    handles.insert(step, h);
                    ret = format!("{h:08X}");
                }
                "post" => {
                    let m = link_event(f[2]);
                    if variant == LinkVariant::Ring && !q.gate && q.count >= LINK_CAPACITY as i32 {
                        q.slots.rotate_left(1);
                        q.flags.rotate_left(1);
                        q.count -= 1;
                    }
                    if variant == LinkVariant::WholeCopy && !q.gate && q.count < LINK_CAPACITY as i32 {
                        let n = q.count as usize;
                        q.slots[n] = m;
                        q.flags[n] = q.mask;
                        q.count += 1;
                        for k in 0..16 {
                            if q.mask >> k & 1 != 0 {
                                q.pending[k] += 1;
                            }
                        }
                    } else {
                        q.post(&m);
                    }
                }
                "pop" => {
                    let h = handles[&hex_arg(f[2])];
                    let max = hex_arg(f[3]);
                    let mut b = vec![LinkEvent::from_bytes(&[0xCC; 0x24]); max + 1];
                    let before = q.clone();
                    let n = match q.pop(h, &mut b[..max]) {
                        Ok(n) => n,
                        // A control that refused a subscribe pops with the null handle: a difference.
                        Err(_) if variant != LinkVariant::Port => {
                            bad.push(step);
                            continue;
                        }
                        Err(e) => panic!("{e}"),
                    };
                    match variant {
                        LinkVariant::KeepCount if n == 0 && !before.gate => q.pending = before.pending,
                        LinkVariant::NoCompact if n > 0 => {
                            q.slots = before.slots.clone();
                            q.flags = before.flags.clone();
                            q.count = before.count;
                            let bit = 1u16 << (!h & 15);
                            let mut taken = 0;
                            for f in q.flags.iter_mut().take(q.count as usize) {
                                if taken < n && *f & bit != 0 {
                                    *f &= !bit;
                                    taken += 1;
                                }
                            }
                        }
                        _ => {}
                    }
                    ret = format!("{n:08X}");
                    buf = b.iter().map(|s| hex(&s.to_bytes())).collect();
                }
                "unsub" => {
                    let mut h = if f[2] == "0" { 0 } else { handles[&hex_arg(f[2])] };
                    q.unsubscribe(&mut h).unwrap_or_else(|e| panic!("{e}"));
                    assert_eq!(h, 0, "step {step}: the handle's word after the unsubscribe");
                }
                "gate" => q.gate = f[2] == "1",
                "setcount" => q.count = hex_arg(f[2]) as i32,
                op => panic!("op {op}"),
            }
            let s = link_state(&q);
            let got = [ret.as_str(), &s[0], &s[1], &s[2], &s[3], &s[4], &s[5], buf.as_str()];
            if got.iter().zip(&f[4..]).any(|(a, b)| a != b) {
                if variant == LinkVariant::Port {
                    for (k, (a, b)) in got.iter().zip(&f[4..]).enumerate() {
                        if a != b {
                            eprintln!("step {step} column {}: port {a}\n  exe {b}", k + 4);
                        }
                    }
                }
                bad.push(step);
            }
        }
        assert_eq!(rows, 46, "the table's rows");
        bad
    }

    /// The link-event queue's code against the exe's bytes (`gate_data/link_queue/rows_MM.tsv`; notes
    /// `vehicle_bodies/gate/link_queue.py` on the mid-mission capture: subscribe `0x4066C0`, post `0x4239F0`, pop
    /// `0x406540`, unsubscribe `0x406700`, the compactor `0x407270`): every step's answer, count, mask, gate,
    /// subscriber counts, flag words, slot bytes and pop buffer bit for bit, through 16 subscribes, the drop at 0x64
    /// and counts the forced count drives below 0. Negative controls, each pinned to the first step it breaks: the
    /// damage queue's eight-bit width, whole-slot moves (the first post: `+0x22`/`+0x23` and the quieted NaNs), a
    /// ring (the drop), a pop that keeps the count when it copies nothing, a pop without the compactor.
    #[test]
    fn the_link_event_queue_is_the_exes() {
        assert_eq!(link_run(LinkVariant::Port), Vec::<usize>::new(), "the port differs from the exe at these steps");
        assert_eq!(link_run(LinkVariant::Width8).first(), Some(&29));
        assert_eq!(link_run(LinkVariant::WholeCopy).first(), Some(&4));
        assert_eq!(link_run(LinkVariant::Ring).first(), Some(&40));
        assert_eq!(link_run(LinkVariant::KeepCount).first(), Some(&46));
        assert_eq!(link_run(LinkVariant::NoCompact).first(), Some(&11));
    }

    /// The frame's readers: every damage subscriber but the applier the weapon pass reads, and every link subscriber but the
    /// two pumps, the player's state and the sound translator, once each, in the master tick's call order.
    #[test]
    fn the_frame_readers_are_each_logging_subscriber_once_in_call_order() {
        let mut damage: Vec<usize> = FRAME_READERS.iter().filter(|p| p.queue == Queue::Damage).map(|p| p.sub).collect();
        let mut link: Vec<usize> = FRAME_READERS.iter().filter(|p| p.queue == Queue::Link).map(|p| p.sub).collect();
        damage.sort_unstable();
        link.sort_unstable();
        assert_eq!(damage, [0, 1, 2, 4]);
        damage.push(DAMAGE_APPLIER);
        damage.sort_unstable();
        assert_eq!(damage, std::array::from_fn::<usize, { RETAIL_SUBSCRIBERS.len() }, _>(|i| i), "the applier is the only one missing");
        assert_eq!(link, [1, 3, 4, 5, 6, 8, 10]);
        assert!(FRAME_READERS.windows(2).all(|w| w[0].call <= w[1].call));
        assert!(FRAME_READERS.iter().all(|p| (0x4C_990C..0x4C_9C5B).contains(&p.call)), "between the seat pump and the second pump");
    }

    /// The front-light handler's reader (bit 8, `0x514470` -> `0x24864C0`) is fed from the frame: the frame's readers
    /// hand its events, in order, to the consumer and log nothing for them.
    #[test]
    fn the_frame_hands_the_front_lamp_reader_its_events() {
        let mut g = LinkQueueGame::default();
        let a = LinkEvent { kind: 3, object: 1, seat: 0x4000_52AB, ..LinkEvent::default() };
        let b = LinkEvent { kind: 6, object: 1, seat: 0x4000_52AB, ..LinkEvent::default() };
        assert!(g.post(&a) && g.post(&b));
        assert!(g.take_front_lamp_events().is_empty(), "before the frame's readers run");
        drain_frame_readers(&mut DamageQueueGame::default(), &mut g).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(g.take_front_lamp_events(), vec![a, b]);
        assert!(g.take_front_lamp_events().is_empty());
        assert_eq!(g.taken[LINK_FRONT_LAMP], 2);
    }

    /// The port's eleven link subscribers take bits 0..10, each its retail bit, so the mask is the `0x07FF` all five
    /// captures hold (`handoff/parity/ws-vehicles33/q_state.txt`); an event reaches all eleven; the logging drain
    /// takes it for the eight unported ones, and it stays for the three ported ones until each pops it. The seat words
    /// travel with the slot through a compaction. A full queue drops the newest event.
    #[test]
    fn the_link_queue_holds_an_event_until_every_subscriber_takes_it() {
        let mut g = LinkQueueGame::default();
        assert_eq!(g.queue.mask, 0x07FF);
        for (i, s) in LINK_SUBSCRIBERS.iter().enumerate() {
            assert_eq!(!g.handles[i], u32::from(s.bit), "{} holds its retail bit", s.name);
        }
        assert_eq!(LINK_SUBSCRIBERS[LINK_PLAYER_STATE].reader, 0x6A_AD10);
        let first = LinkEvent { kind: 7, object: 1, seat: 0x4000_52AB, word_1c: 0x4000_52AB, ..LinkEvent::default() };
        let second = LinkEvent { kind: 3, object: 2, seat: 0x4000_52AC, ..LinkEvent::default() };
        assert!(g.post(&first) && g.post(&second));
        assert_eq!(g.drain_reader(LINK_PLAYER_STATE).unwrap_or_else(|e| panic!("{e}")), 2, "the player tick's reader");
        drain_frame_readers(&mut DamageQueueGame::default(), &mut g).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(g.taken, [0, 2, 0, 2, 2, 2, 2, 0, 2, 2, 2], "the frame's readers take the other seven's");
        assert!(g.drain_reader(LINK_SEAT_PUMP).expect_err("a ported reader").contains("is ported"));
        assert_eq!(g.pop(LINK_SOUND, LINK_CAPACITY).unwrap_or_else(|e| panic!("{e}")), [first.clone(), second.clone()]);
        assert_eq!(g.queue.count, 2, "both still wait for the two pumps");
        assert_eq!(g.pop(LINK_PHYSICS_PUMP, 1).unwrap_or_else(|e| panic!("{e}")), vec![first.clone()]);
        assert_eq!(g.pop(LINK_SEAT_PUMP, 1).unwrap_or_else(|e| panic!("{e}")), vec![first]);
        assert_eq!(g.queue.count, 1, "the first slot emptied and the compactor moved the second down");
        assert_eq!(g.events(), std::slice::from_ref(&second), "its seat moved with it");
        assert_eq!(g.pop(LINK_SEAT_PUMP, 0x10).unwrap_or_else(|e| panic!("{e}")), vec![second.clone()]);
        assert_eq!((g.waiting(LINK_PHYSICS_PUMP), g.waiting(LINK_SEAT_PUMP)), (1, 0));
        assert_eq!(g.pop(LINK_PHYSICS_PUMP, 1).unwrap_or_else(|e| panic!("{e}")), vec![second.clone()]);
        assert_eq!(g.queue.count, 0);
        for _ in 0..=LINK_CAPACITY {
            g.post(&second);
        }
        assert_eq!((g.queue.count, g.waiting(LINK_PHYSICS_PUMP)), (LINK_CAPACITY as i32, LINK_CAPACITY as i32), "the 0x65th post was dropped");
        assert!(g.queue.pop(!16u32, &mut [LinkEvent::default()]).expect_err("no subscriber's handle").contains("0x406540"));
    }

    /// The transition gate's slots' starting bytes: slot `i`, byte `j` = `(0x40 + 7·i + 13·j) & 0xFF`.
    fn transition_patterned() -> TransitionQueue {
        let mut q = TransitionQueue::default();
        for (i, s) in q.slots.iter_mut().enumerate() {
            let b: [u8; 0x18] = std::array::from_fn(|j| ((0x40 + 7 * i + 13 * j) & 0xFF) as u8);
            *s = StateTransition::from_bytes(&b);
        }
        q
    }

    /// The gate's records (`a14_transition_queue_emu.py`'s `RECORDS`).
    fn transition_record(name: &str) -> StateTransition {
        let w: [u32; 6] = match name {
            "A" => [0x40004E98, 0x5E2CD838, 0xB4DA003B, 0x12C07B18, 0xB4DA003B, 0],
            "B" => [0x4004B097, 0x12C07B18, 0x9C9F3F13, 0x12C07B18, 0xB4DA003B, 0],
            "C" => [0x7F800001, 0xFF812345, 0x7FBFFFFF, 0x00000001, 0x807FFFFF, 0xFFFFFFFF],
            "D" => [0xDEADBEEF, 0x7FA00000, 0x80000000, 0x5E2CD838, 0x12C07B18, 0x12345678],
            "E" => [0x0BADF00D, 0xC8886020, 0xB4DA003B, 0xFC8D859D, 0x0C0A7FA6, 0],
            "F" => [0x12345678; 6],
            "G" => [0x40005398, 0x35365D24, 0xB4DA003B, 0x12C07B18, 0x9C9F3F13, 0],
            "H" => [0xFF800001, 0x7F7FFFFF, 0x7FC00001, 0x22948D2A, 0x67EAAA1B, 0xAA55AA55],
            other => panic!("no record {other}"),
        };
        StateTransition { guid: w[0], stance: w[1], action: w[2], old_stance: w[3], old_action: w[4], word_14: w[5] }
    }

    const TRANSITION_RECORDED: [usize; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 0x3FE, 0x3FF];

    /// What the transition gate records after a step.
    fn transition_state(q: &TransitionQueue) -> [String; 6] {
        [
            format!("{:08X}", q.count as u32),
            format!("{:02X}", q.mask),
            format!("{:02X}", u8::from(q.gate)),
            q.pending.iter().map(|p| format!("{:08X}", *p as u32)).collect::<Vec<_>>().join(","),
            TRANSITION_RECORDED.iter().map(|&i| format!("{:02X}", q.flags[i])).collect::<Vec<_>>().join(","),
            TRANSITION_RECORDED.iter().map(|&i| hex(&q.slots[i].to_bytes())).collect::<Vec<_>>().join(","),
        ]
    }

    /// How a transition-queue port under test differs from [`TransitionQueue`] (the negative controls).
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum TransitionVariant {
        Port,
        /// Moves through the x87 (the link queue's float words): every word a signalling NaN comes out quieted.
        X87Copy,
        /// The link queue's sixteen-bit mask: the ninth subscribe answers `~8`, not 0.
        Width16,
        /// A full queue overwrites its oldest slot (a ring).
        Ring,
        /// The pop leaves the subscriber's count alone when it copies nothing.
        KeepCount,
        /// The pop does not compact.
        NoCompact,
    }

    fn quiet(r: &StateTransition) -> StateTransition {
        let q = x87_f32_copy;
        StateTransition { guid: q(r.guid), stance: q(r.stance), action: q(r.action), old_stance: q(r.old_stance), old_action: q(r.old_action), word_14: q(r.word_14) }
    }

    /// Runs the transition gate's sequence on `variant`, answering the rows it disagrees with the table on.
    fn transition_run(variant: TransitionVariant) -> Vec<usize> {
        let table = include_str!("../gate_data/transition_queue/rows_MM.tsv");
        let mut q = transition_patterned();
        let mut handles = std::collections::HashMap::new();
        let mut bad = Vec::new();
        let mut rows = 0;
        for line in table.lines().filter(|l| !l.starts_with('#') && !l.starts_with("step\t")) {
            rows += 1;
            let f: Vec<&str> = line.split('\t').collect();
            assert_eq!(f.len(), 12, "a row of 12 columns: {line}");
            let step: usize = f[0].parse().expect("the step");
            let hex_arg = |s: &str| usize::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s}: {e}"));
            let (mut ret, mut buf) = ("-".to_string(), "-".to_string());
            match f[1] {
                "sub" => {
                    let full = q.mask == 0xFF;
                    let h = if variant == TransitionVariant::Width16 && full { !8u32 } else { q.subscribe() };
                    handles.insert(step, h);
                    ret = format!("{h:08X}");
                }
                "post" => {
                    let m = transition_record(f[2]);
                    if variant == TransitionVariant::Ring && !q.gate && q.count >= TRANSITION_CAPACITY as i32 {
                        q.slots.rotate_left(1);
                        q.flags.rotate_left(1);
                        q.count -= 1;
                    }
                    if variant == TransitionVariant::X87Copy && !q.gate && q.count < TRANSITION_CAPACITY as i32 {
                        let n = q.count as usize;
                        q.post(&m);
                        q.slots[n] = quiet(&m);
                    } else {
                        q.post(&m);
                    }
                }
                "pop" => {
                    let h = handles[&hex_arg(f[2])];
                    let max = hex_arg(f[3]);
                    let mut b = vec![StateTransition::from_bytes(&[0xCC; 0x18]); max + 1];
                    let before = q.clone();
                    let n = match q.pop(h, &mut b[..max]) {
                        Ok(n) => n,
                        // A control whose subscribe answered a bit past the width pops with a bad handle: a difference.
                        Err(_) if variant != TransitionVariant::Port => {
                            bad.push(step);
                            continue;
                        }
                        Err(e) => panic!("{e}"),
                    };
                    match variant {
                        TransitionVariant::KeepCount if n == 0 && !before.gate => q.pending = before.pending,
                        TransitionVariant::NoCompact if n > 0 => {
                            q.slots = before.slots.clone();
                            q.flags = before.flags.clone();
                            q.count = before.count;
                            let bit = 1u16 << (!h & 7);
                            let mut taken = 0;
                            for f in q.flags.iter_mut().take(q.count as usize) {
                                if taken < n && *f & bit != 0 {
                                    *f &= !bit;
                                    taken += 1;
                                }
                            }
                        }
                        _ => {}
                    }
                    ret = format!("{n:08X}");
                    buf = b.iter().map(|s| hex(&s.to_bytes())).collect();
                }
                "unsub" => {
                    let mut h = if f[2] == "0" { 0 } else { handles[&hex_arg(f[2])] };
                    q.unsubscribe(&mut h).unwrap_or_else(|e| panic!("{e}"));
                    assert_eq!(h, 0, "step {step}: the handle's word after the unsubscribe");
                }
                "gate" => q.gate = f[2] == "1",
                "setcount" => q.count = hex_arg(f[2]) as i32,
                op => panic!("op {op}"),
            }
            let s = transition_state(&q);
            let got = [ret.as_str(), &s[0], &s[1], &s[2], &s[3], &s[4], &s[5], buf.as_str()];
            if got.iter().zip(&f[4..]).any(|(a, b)| a != b) {
                if variant == TransitionVariant::Port {
                    for (k, (a, b)) in got.iter().zip(&f[4..]).enumerate() {
                        if a != b {
                            eprintln!("step {step} column {}: port {a}\n  exe {b}", k + 4);
                        }
                    }
                }
                bad.push(step);
            }
        }
        assert_eq!(rows, 39, "the table's rows");
        bad
    }

    /// The transition queue's code against the exe's bytes (`gate_data/transition_queue/rows_MM.tsv`, sha256
    /// `a646523a…89c4b638`; notes `npc_actors/gates/a14_transition_queue_emu.py` on the mid-mission capture: subscribe
    /// `0x4068D0`, post `0x68CF20`, pop `0x406780`, the unsubscribe's body `0x57DDF3`, the compactor `0x407310`): every
    /// step's answer, count, mask, gate, subscriber counts, flag bytes, slot bytes and pop buffer bit for bit, through
    /// nine subscribes, the drop at 0x400 and counts the forced count drives below 0. Negative controls, each pinned to
    /// the first step it breaks: x87 moves (the first post: record A holds no NaN, so record C's quieted words at step
    /// 6), the link queue's sixteen-bit width (the ninth subscribe), a ring (the drop), a pop that keeps the count when
    /// it copies nothing, a pop without the compactor.
    #[test]
    fn the_transition_queue_is_the_exes() {
        assert_eq!(transition_run(TransitionVariant::Port), Vec::<usize>::new(), "the port differs from the exe at these steps");
        assert_eq!(transition_run(TransitionVariant::X87Copy).first(), Some(&6));
        assert_eq!(transition_run(TransitionVariant::Width16).first(), Some(&29));
        assert_eq!(transition_run(TransitionVariant::Ring).first(), Some(&33));
        assert_eq!(transition_run(TransitionVariant::KeepCount).first(), Some(&39));
        assert_eq!(transition_run(TransitionVariant::NoCompact).first(), Some(&11));
    }

    /// The eight transition subscribers take bits 0..7, each its retail bit (the captures' mask `0xFF`, the animation
    /// system's handle `[0x14B7E44]` = `~5`); a record reaches all eight; the logging drains take it for the seven
    /// unported ones and it stays for the animation system until its pop. Without the logging drains the records pile
    /// up until the queue drops the 0x401st post: the negative control of why they drain.
    #[test]
    fn a_transition_record_waits_for_the_animation_system() {
        let mut g = TransitionQueueGame::default();
        assert_eq!(g.queue.mask, 0xFF);
        for (i, s) in TRANSITION_SUBSCRIBERS.iter().enumerate() {
            assert_eq!(!g.handles[i], u32::from(s.bit), "{} holds its retail bit", s.name);
        }
        assert_eq!(g.handles[TRANSITION_ANIM], 0xFFFF_FFFA, "[0x14B7E44] in every capture");
        let r = transition_record("A");
        assert!(g.post(&r));
        g.drain_logging_readers().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(g.taken, [1, 1, 1, 1, 1, 0, 1, 1]);
        assert!(g.drain_reader(TRANSITION_ANIM).expect_err("the ported reader").contains("is ported"));
        assert_eq!(g.queue.count, 1, "it waits for bit 5");
        assert_eq!(g.pop(TRANSITION_ANIM, 1).unwrap_or_else(|e| panic!("{e}")), vec![r]);
        assert_eq!(g.queue.count, 0);
        for _ in 0..TRANSITION_CAPACITY {
            assert!(g.post(&r));
            assert_eq!(g.pop(TRANSITION_ANIM, 1).unwrap_or_else(|e| panic!("{e}")).len(), 1, "the animation system takes each");
        }
        assert_eq!(g.queue.count, TRANSITION_CAPACITY as i32, "the other seven's bits keep every slot");
        assert!(!g.post(&r), "full: the post is dropped and the animation system would never see it");
        assert!(g.queue.pop(!8u32, &mut [StateTransition::default()]).expect_err("no subscriber's handle").contains("0x406780"));
    }

    fn hit(round: u32) -> mercs2_combat::projectile::HitMessage {
        mercs2_combat::projectile::HitMessage {
            round,
            hit: 0x4000_0002,
            body: 0,
            shape_key: 0,
            shape_sub: 0,
            node: 0,
            pos: [1.0, 2.0, 3.0],
            dir: [0.0, 0.0, 1.0],
            normal: [0.0, 1.0, 0.0],
            amount: 20.0,
            particle_key: 0x1A25_FA25,
            damage_key: 0x74FD_1BA9,
            surface_key: 0x0D97_CED0,
            no_decal: true,
            serial: 0,
        }
    }

    /// The hit ring has retail's six subscribers on bits 0..5 (mask `0x3F`, handles `~bit`); a record stays until the sixth
    /// has read it, each reader gets its own copy, a mark's puff clears `+0x58` for the readers after it, and a full ring
    /// drops the post.
    #[test]
    fn the_hit_ring_keeps_a_record_until_all_six_readers_took_it() {
        let mut g = HitRingGame::default();
        assert_eq!((g.queue.mask, g.handles), (0x3F, [!0u32, !1, !2, !3, !4, !5]));
        assert!(g.post(&hit(0x4000_0001)));
        assert!(g.post(&hit(0x4000_0002)));
        // the first record's mark started a puff
        assert!(g.set_puffed(1));
        assert!(!g.set_puffed(99), "no such record");
        for sub in 0..5 {
            let got = g.pop(sub, HIT_CAPACITY).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(got.iter().map(|m| (m.round, m.serial, m.no_decal)).collect::<Vec<_>>(), [(0x4000_0001, 1, false), (0x4000_0002, 2, true)], "reader {sub}");
            assert_eq!(g.queue.count, 2, "reader {sub}: the sixth has not read them");
            assert!(g.pop(sub, HIT_CAPACITY).unwrap_or_else(|e| panic!("{e}")).is_empty(), "a reader sees a record once");
        }
        assert_eq!(g.pop(HIT_READER_THREE, HIT_CAPACITY).unwrap_or_else(|e| panic!("{e}")).len(), 2);
        assert_eq!(g.queue.count, 0, "the last reader frees them");
        for _ in 0..HIT_CAPACITY {
            assert!(g.post(&hit(0x4000_0003)));
        }
        assert!(!g.post(&hit(0x4000_0003)), "a full ring drops the post (0x5F8A8D)");
        assert!(g.drain_unported(HIT_READER_ALERT).unwrap_or_else(|e| panic!("{e}")) == HIT_CAPACITY);
    }
}
