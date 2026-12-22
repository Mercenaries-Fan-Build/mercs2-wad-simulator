//! The game's own net transport under the network manager: connection slots of 0x74 bytes, a timed send queue, a
//! thread-safe packet ring and a packet read/write buffer (exe `0x842350..0x843540`; its init `0x842E70` is called
//! from `0x6CEBC0`). The network manager holds it at `+0x144` (0x7450 bytes, allocated by `0x6C8CD0`, which runs the
//! constructor `0x840E80` on it); see [`crate::session::Connection`].
//!
//! The object has two vtables, `0xBE29D8` at `+0` and `0xBE2A1C` at `+4` (`0x842370` stores both; `0x842CB0` is the
//! adjustor that steps `ecx` back by 4 and jumps to the deleting destructor `0x842350`). Its layout as far as the ported
//! methods read it: 256 slots of [`SLOT_STRIDE`] bytes from `+0x10`, the slot count at `+0x7410`, the list head at
//! `+0x7414`, the timed send queue at `+0x7440`. The queue's own helpers (`0x840690`, `0x840840`, `0x8407C0`,
//! `0x8408B0`, `0x840910`) lie outside this module's range and are not ported here.

/// The size of one connection slot (`imul eax,eax,0x74` in `0x842410`, `0x8427A0`, `0x842580`; `add edx,0x74` in
/// `0x8429C0`).
pub const SLOT_STRIDE: usize = 0x74;

/// Where the first slot starts inside the transport (`lea edi,[esi+0x10]` in `0x8424B0`).
pub const SLOTS_OFFSET: usize = 0x10;

/// One connection slot of the transport, the fields the ported methods read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Slot {
    /// Slot `+0x70`, transport `+0x80` for slot 0: non-zero once the slot is taken (`0x8429C0` looks for it set).
    pub taken: u8,
    /// Slot `+0x71`, transport `+0x81` for slot 0: `0x843200` clears it, `0x8424B0` sets it to 1; `0x842C80` counts
    /// the slots that have it set and `0x842410` answers it.
    pub open: u8,
    /// Slot `+0x5C`, transport `+0x6C` for slot 0: `0x8424B0` sets it to 3; `0x842430` answers 1 for any value but 0 and 3.
    pub state: u32,
    /// Slot `+0x60`, transport `+0x70` for slot 0: `0x8424B0` sets it to 0; `0x842430` maps 1 to 3 and 2 to 4.
    pub substate: u32,
}

/// The transport object's slot table: the slot count at `+0x7410` is `slots.len()`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Transport {
    pub slots: Vec<Slot>,
}

impl Transport {
    /// `0x842410` (thiscall, `ret 4`): the byte at slot `index`'s `+0x71`. The exe computes the address from the index
    /// without a bound; an index past the table answers 0 here. Only `al` is the answer: the rest of `eax` holds
    /// `index * 0x74`.
    pub fn slot_open_flag(&self, index: u32) -> u8 {
        self.slots.get(index as usize).map_or(0, |s| s.open)
    }

    /// `0x8429C0` (`edx` = the transport): the index of the first slot with `taken` set and `open` clear, or
    /// `0xFFFF_FFFF` when there is none or the table is empty.
    pub fn first_claimable_slot(&self) -> u32 {
        self.slots
            .iter()
            .position(|s| s.open == 0 && s.taken != 0)
            .map_or(0xFFFF_FFFF, |i| i as u32)
    }

    /// `0x842430` (thiscall, `ret 4`): the status of slot `index`. `ready()` stands for the virtual call `[[this]+4]`
    /// and `busy(index)` for `[[this]+8]`; the answers are 0 when `ready` is false, 2 when `busy` is true, 1 when the
    /// slot's `state` is neither 0 nor 3, else 3 or 4 for `substate` 1 or 2, else 0. A slot past the table reads as
    /// all zeros here (the exe reads whatever lies there).
    pub fn slot_status(&self, index: u32, ready: impl FnOnce() -> bool, busy: impl FnOnce(u32) -> bool) -> u32 {
        if !ready() {
            return 0;
        }
        if busy(index) {
            return 2;
        }
        let slot = self.slots.get(index as usize).copied().unwrap_or_default();
        if slot.state != 3 && slot.state != 0 {
            return 1;
        }
        match slot.substate {
            1 => 3,
            2 => 4,
            _ => 0,
        }
    }

    /// `0x842C80` (`ecx` = the transport): how many slots have `open` set.
    pub fn open_slot_count(&self) -> u32 {
        self.slots.iter().filter(|s| s.open != 0).count() as u32
    }
}

/// The packet buffer the transport reads and writes little-endian words through (`0x842CC0`, `0x842D00`, `0x842D20`,
/// `0x842D90`, `0x842DE0`): a window of `cap` bytes over `data` with a cursor `pos`; an access that does not fit sets
/// the error byte.
///
/// Layout in the exe (0x24 bytes): `+0` and `+4` the two ids, `+8` the cursor (u16), `+0xA` the capacity (u16), `+0xC`,
/// `+0x10` a word whose high 15 bits (`+0x10 & 0xFFFE_0000`) survive a reset, `+0x14` a byte, `+0x18` a word, `+0x1C`
/// the data pointer, `+0x20` the error byte. The exe's `+0x1C` points at memory another object owns; here `data` holds
/// the bytes and a reset empties it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PacketBuffer {
    pub id0: u32,
    pub id1: u32,
    pub pos: u16,
    pub cap: u16,
    pub f0c: u32,
    pub f10: u32,
    pub f14: u8,
    pub f18: u32,
    pub data: Vec<u8>,
    pub error: bool,
}

impl PacketBuffer {
    /// `0x842CC0` (`ecx` = the buffer): the full reset. `+0x10` loses its low 17 bits, `+0xC`, `+0x14`, `+0x18` and the
    /// data pointer are zeroed, both ids are `0xFFFF_FFFF`, cursor, capacity and the error byte are zero.
    pub fn reset(&mut self) {
        self.f10 &= 0xFFFE_0000;
        self.f0c = 0;
        self.f18 = 0;
        self.f14 = 0;
        self.data = Vec::new();
        self.id0 = 0xFFFF_FFFF;
        self.id1 = 0xFFFF_FFFF;
        self.pos = 0;
        self.cap = 0;
        self.error = false;
    }

    /// `0x842D00` (`ecx` = the buffer): the partial reset, `0x842CC0` without `+0xC`, `+0x10`, `+0x14`, `+0x18`.
    pub fn clear_window(&mut self) {
        self.data = Vec::new();
        self.id0 = 0xFFFF_FFFF;
        self.id1 = 0xFFFF_FFFF;
        self.pos = 0;
        self.cap = 0;
        self.error = false;
    }

    /// Whether four more bytes fit: `cap >= pos + 4` with the sum taken as a 32-bit word (`0x842D20`, `0x842D90`).
    fn fits_word(&self) -> bool {
        u32::from(self.cap) >= u32::from(self.pos) + 4
    }

    /// `0x842D20` (`ecx` = the word, `eax` = the buffer): writes `value` little-endian at the cursor and advances it by
    /// 4; when four bytes do not fit it sets the error byte, writes nothing and answers `false`. A byte past `data` is
    /// not written (the exe would write past the block).
    pub fn write_u32(&mut self, value: u32) -> bool {
        if !self.fits_word() {
            self.error = true;
            return false;
        }
        for (k, b) in value.to_le_bytes().iter().enumerate() {
            if let Some(slot) = self.data.get_mut(usize::from(self.pos) + k) {
                *slot = *b;
            }
        }
        self.pos = self.pos.wrapping_add(4);
        true
    }

    /// `0x842D90` (thiscall, `ret 4`, the stack argument is where the word goes): reads four bytes little-endian from
    /// the cursor and advances it by 4; when four bytes do not fit it sets the error byte and answers `None`.
    pub fn read_u32(&mut self) -> Option<u32> {
        if !self.fits_word() {
            self.error = true;
            return None;
        }
        let at = usize::from(self.pos);
        let mut w = [0u8; 4];
        for (k, b) in w.iter_mut().enumerate() {
            *b = self.data.get(at + k).copied().unwrap_or(0);
        }
        self.pos = self.pos.wrapping_add(4);
        Some(u32::from_le_bytes(w))
    }

    /// `0x842DE0` (`eax` = the buffer, `ret 4`, the stack argument is where the word goes): reads four bytes one at a
    /// time, each byte only while the cursor is below the capacity (a byte past it reads as 0 and the cursor stays),
    /// and answers how far the cursor moved. The error byte is set first when four bytes do not fit, and the read goes
    /// on. Returns `(word, moved)`.
    pub fn read_u32_clamped(&mut self) -> (u32, u32) {
        let start = self.pos;
        if u32::from(self.cap) < u32::from(self.pos) + 4 {
            self.error = true;
        }
        let mut w = [0u8; 4];
        for b in w.iter_mut() {
            if self.pos < self.cap {
                *b = self.data.get(usize::from(self.pos)).copied().unwrap_or(0);
                self.pos = self.pos.wrapping_add(1);
            }
        }
        (u32::from_le_bytes(w), u32::from(self.pos.wrapping_sub(start)))
    }
}

/// The transport's listener array (`0x00FF34B0`, the count at `0x01176424`, the poll cursor at `0x01176428`): handles
/// of the objects that `0x843120` polls through their vtable slot `+4`. `before` is the word at `0x00FF34AC`, the one
/// `0x8430C0` overwrites when the handle it removes is not in the array.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListenerSet {
    /// `[0x01176424]`.
    pub count: i32,
    /// `[0x01176428]`.
    pub cursor: i32,
    /// `[0x00FF34AC]`.
    pub before: u32,
    /// `[0x00FF34B0 + 4 * i]`.
    pub items: Vec<u32>,
}

impl ListenerSet {
    /// `0x8430C0` (`esi` = the handle): removes the first array entry equal to `handle`: the last entry moves into its
    /// place (when the count is above 1), the count drops by one and the cursor goes to 0 when it is no longer below the
    /// count. A handle that is not in the array leaves the index at -1: the last entry is stored at `[0xFF34AC]`.
    /// Entries read past `items` are 0.
    pub fn remove(&mut self, handle: u32) {
        let at = |s: &ListenerSet, i: i64| -> u32 {
            if i < 0 {
                s.before
            } else {
                s.items.get(i as usize).copied().unwrap_or(0)
            }
        };
        let mut found: i64 = -1;
        let mut i: i32 = 0;
        while i < self.count {
            if at(self, i64::from(i)) == handle {
                found = i64::from(i);
                break;
            }
            i += 1;
        }
        if self.count > 1 {
            let last = at(self, i64::from(self.count) - 1);
            if found < 0 {
                self.before = last;
            } else if let Some(slot) = self.items.get_mut(found as usize) {
                *slot = last;
            }
        }
        self.count = self.count.wrapping_sub(1);
        if self.cursor >= self.count {
            self.cursor = 0;
        }
    }

    /// `0x843120`: polls the listeners from the cursor round the array: `poll(handle)` stands for the virtual call
    /// `[[handle]+4]` on the object. The first one that answers true moves the cursor to its index and the answer is
    /// true; when none does the answer is false and the cursor stays. Handles read past `items` are 0.
    pub fn poll_next(&mut self, mut poll: impl FnMut(u32) -> bool) -> bool {
        let mut k: i32 = 0;
        while k < self.count {
            let idx = i64::from(self.cursor) + i64::from(k);
            let idx = idx % i64::from(self.count);
            let handle = self.items.get(idx as usize).copied().unwrap_or(0);
            if poll(handle) {
                self.cursor = (self.cursor.wrapping_add(k)).wrapping_rem(self.count);
                return true;
            }
            k += 1;
        }
        false
    }
}

/// One node of the packet ring (0x14 bytes): `+0` the id, `+4` the data block, `+8` its length, `+0xC` the next node,
/// `+0x10` the free byte (1 = free).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RingNode {
    pub id: u32,
    pub data: Vec<u8>,
    pub len: u32,
    pub next: Option<usize>,
    pub free: bool,
}

/// The transport's thread-safe packet ring: nodes of a fixed block size, a singly linked list of the filled ones, a
/// critical section at `+0x1C` (the port is single-threaded here and takes no lock). Layout: `+0` head node, `+4` tail
/// node, `+8` the node array, `+0xC` the data blocks, `+0x10` the number of filled nodes, `+0x14` the block size,
/// `+0x18` the node count. Nodes are named by index here; the exe holds their addresses.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PacketRing {
    pub head: Option<usize>,
    pub tail: Option<usize>,
    pub nodes: Vec<RingNode>,
    pub filled: i32,
}

impl PacketRing {
    /// `0x843340` (`esi` = the ring): zeroes every data block, marks every node free with no next, and sets the filled
    /// count to 0. Head and tail stay as they are.
    pub fn reset(&mut self) {
        for n in self.nodes.iter_mut() {
            n.data.iter_mut().for_each(|b| *b = 0);
            n.next = None;
            n.free = true;
        }
        self.filled = 0;
    }

    /// `0x843440` (`esi` = the ring): takes the head node under the lock. Answers `None` when the filled count is 0 or
    /// there is no head. The node is marked free, the count drops, the head moves to the node's next (both ends clear
    /// when the count reaches 0) and the node's next is cleared; the answer is the node's index.
    pub fn pop(&mut self) -> Option<usize> {
        if self.filled == 0 {
            return None;
        }
        let node = self.head?;
        self.nodes.get_mut(node)?.free = true;
        self.filled = self.filled.wrapping_sub(1);
        if self.filled == 0 {
            self.head = None;
            self.tail = None;
            self.nodes.get_mut(node)?.next = None;
            return Some(node);
        }
        let next = self.nodes.get(node)?.next;
        self.head = next;
        self.nodes.get_mut(node)?.next = None;
        Some(node)
    }

    /// `0x8434B0` (`esi` = the ring; stack: the id, the bytes, the length): copies `bytes` into the first free node's
    /// block (the first node when the ring has no head), sets its length and id, marks it taken, raises the filled
    /// count and answers the node's index. It does not link the node. When no node is free the exe's index is -1: it
    /// writes in front of the node array and raises the count; here nothing changes and the answer is `None`.
    pub fn store(&mut self, id: u32, bytes: &[u8]) -> Option<usize> {
        let node = if self.head.is_some() { self.nodes.iter().position(|n| n.free)? } else { 0 };
        let n = self.nodes.get_mut(node)?;
        let take = bytes.len().min(n.data.len());
        n.data[..take].copy_from_slice(&bytes[..take]);
        n.len = bytes.len() as u32;
        n.id = id;
        n.free = false;
        self.filled = self.filled.wrapping_add(1);
        Some(node)
    }
}
