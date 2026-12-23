//! The game's own net transport under the network manager: an endpoint with connection slots of 0x74 bytes and a
//! timed send queue, the pool of packet buffers its queues link, a thread-safe packet ring and a listener array (exe
//! `0x840690..0x843540`; the pool's init `0x842E70` is called from `0x6CEBC0`).
//!
//! The endpoint ([`Endpoint`]) is the 0x745C-byte class with the constructor `0x842230` and the vtables `0xBE29D8` at
//! `+0` and `0xBE2A1C` at `+4` (`0x842CB0` is the adjustor that steps `ecx` back by 4 and jumps to the deleting
//! destructor `0x842350`). `0x8410D0` creates two of them and stores them at `+0x24` and `+0x28` of another object, the
//! 0x7450-byte one (constructor `0x840E80`) that the network manager holds at `+0x144`; that one is not modelled here.
//! The endpoint's layout: 256 slots of [`SLOT_STRIDE`] bytes from `+0x10`, the slot count at `+0x7410`, the handler
//! object's address at `+0x7414`, the loopback peer at `+0x7424`, the lobby at `+0x7428`, the silence limit at
//! `+0x742C`, the clock at `+0x743C` and the timed send queue at `+0x7440`.
//!
//! The queues hold indexes into the node pool ([`NodePool`]; the exe's globals `0x01176414..0x0117642C`), whose nodes
//! are [`PacketBuffer`]s. Several functions store a word of their own stack frame that nothing wrote, masked with
//! [`STALE_WORD_MASK`]; the port takes that word as an argument.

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

/// The thread-safe packet ring (the 0x7450-byte object holds one at `+0x7444`): nodes of a fixed block size, a singly
/// linked list of the filled ones, a critical section at `+0x1C` (the port is single-threaded here and takes no lock). Layout: `+0` head node, `+4` tail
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
    /// `0x843270` (`ecx` = the ring, `eax` = the node count, stack: the block size; `ret 4`): a ring of `count` nodes of
    /// `size` bytes each with no head and no tail, then the reset `0x843340`. A count of 0 or below gives no node. The
    /// exe leaves each node's id and length as the allocator's memory held them; they are 0 here, and
    /// [`PacketRing::store`] writes both before [`PacketRing::pop`] can hand the node out.
    pub fn new(count: i32, size: u32) -> PacketRing {
        let nodes = (0..count).map(|_| RingNode { data: vec![0; size as usize], ..RingNode::default() }).collect();
        let mut ring = PacketRing { head: None, tail: None, nodes, filled: 0 };
        ring.reset();
        ring
    }

    /// `0x843390` (`eax` = the ring; stack: the id, the bytes, the length; `ret 0xC`): appends a packet under the lock.
    /// With every node filled it overwrites the head node's bytes, length and id and rotates that node to the tail (the
    /// filled count stays; a full ring of one node ends with no head). Otherwise [`PacketRing::store`] fills a free node
    /// and the node is linked at the tail. Answers the node written. It answers `None` where the exe goes through a
    /// null or out-of-range node: a full ring with no head or no tail, and no free node.
    pub fn push(&mut self, id: u32, bytes: &[u8]) -> Option<usize> {
        if self.filled == self.nodes.len() as i32 {
            let node = self.head?;
            let tail = self.tail?;
            let n = self.nodes.get_mut(node)?;
            let take = bytes.len().min(n.data.len());
            n.data[..take].copy_from_slice(&bytes[..take]);
            n.len = bytes.len() as u32;
            n.id = id;
            self.head = n.next;
            self.nodes.get_mut(tail)?.next = Some(node);
            self.tail = Some(node);
            self.nodes.get_mut(node)?.next = None;
            return Some(node);
        }
        let node = self.store(id, bytes)?;
        if self.filled == 1 {
            self.head = Some(node);
        } else if let Some(t) = self.tail.and_then(|t| self.nodes.get_mut(t)) {
            t.next = Some(node);
        }
        self.tail = Some(node);
        self.nodes.get_mut(node)?.next = None;
        Some(node)
    }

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

/// What `0x8427E0` adds to the endpoint's clocks on each call: the float 1.0 at `0x00B9B664`, which nothing writes. The
/// clocks and the silence limit therefore count calls.
pub const TICK_STEP: f32 = 1.0;

/// The bits of a stale stack word the exe keeps (`and …, 0xFFFE0000` in `0x843200`, `0x840690`, `0x842610`, `0x842900`
/// and `0x843060`).
pub const STALE_WORD_MASK: u32 = 0xFFFE_0000;

/// A queue of pool nodes, by index, `-1` for none (0x1C bytes): `+0` head, `+4` tail, `+8` count. A node's `id0` (`+0`)
/// is the next node and its `id1` (`+4`) the previous.
///
/// The same object is the transport's bit stream over the chain of its nodes (the methods in [`crate::packet_bits`]):
/// `+0xC` (`f0c`) is the node being read or written, whose address the exe holds and the port names by
/// [`NodeQueue::current`]; `+0x10` (`f10`) the bit position in the 32-bit word; `+0x14` (`f14`) that word; and `+0x18`
/// (`flag`) a byte that is 1 until the stream runs out of data or of pool nodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodeQueue {
    pub head: i32,
    pub tail: i32,
    pub count: i32,
    pub f0c: u32,
    pub f10: u32,
    pub f14: u32,
    pub flag: u8,
}

impl Default for NodeQueue {
    /// The empty queue `0x842E70`, `0x842610` and `0x843180` set up.
    fn default() -> Self {
        NodeQueue { head: -1, tail: -1, count: 0, f0c: 0, f10: 0, f14: 0, flag: 1 }
    }
}

/// The pool node `index` names, or `None` for `-1` and for an index outside the pool.
fn node_at(nodes: &mut [PacketBuffer], index: i32) -> Option<&mut PacketBuffer> {
    usize::try_from(index).ok().and_then(|i| nodes.get_mut(i))
}

impl NodeQueue {
    /// The node at `+0xC`: `f0c` holds its pool index plus 1, and 0 for none (the exe's null pointer).
    pub fn current(&self) -> Option<usize> {
        (self.f0c as usize).checked_sub(1)
    }

    /// Sets the node at `+0xC`.
    pub fn set_current(&mut self, node: Option<usize>) {
        self.f0c = node.map_or(0, |n| n as u32 + 1);
    }

    /// `0x840730` (`eax` = the first node, `edi` = the queue header; plain `ret`): makes the header the queue of the
    /// chain that starts at node `first`: `head` is its index, `count` the number of nodes reached through `id0` and
    /// `tail` the index of the last one. Only `+0`, `+4` and `+8` are written. An index outside the pool is `-1` and
    /// ends the walk (the exe reads that node's next from whatever lies there, and faults on a null `first`). A chain
    /// that loops does not end, in the exe or here.
    pub fn from_chain(&mut self, nodes: &[PacketBuffer], first: usize) {
        let index = |i: usize| if i < nodes.len() { i as i32 } else { -1 };
        let mut at = first;
        self.count = 1;
        self.head = index(at);
        self.tail = self.head;
        while let Some(n) = nodes.get(at) {
            if n.id0 == 0xFFFF_FFFF {
                break;
            }
            self.count = self.count.wrapping_add(1);
            at = n.id0 as usize;
            self.tail = index(at);
        }
    }

    /// `0x840970` (`eax` = the queue; plain `ret`): the head node, which stays in the queue; `None` when the count is 0
    /// or the head is `-1`. The exe answers the node's address.
    pub fn front(&self) -> Option<usize> {
        if self.count == 0 {
            return None;
        }
        usize::try_from(self.head).ok()
    }

    /// `0x840840` (`edi` = the node, `esi` = the queue): appends `node`. An index outside the pool does nothing (the
    /// exe's callers only pass pool nodes or ones they took from a queue).
    pub fn push_back(&mut self, nodes: &mut [PacketBuffer], node: usize) {
        let tail = self.tail;
        let Some(n) = nodes.get_mut(node) else { return };
        n.id1 = tail as u32;
        if self.count == 0 {
            self.head = node as i32;
        } else if let Some(t) = node_at(nodes, tail) {
            t.id0 = node as u32;
        }
        self.tail = node as i32;
        if let Some(n) = nodes.get_mut(node) {
            n.id0 = 0xFFFF_FFFF;
        }
        self.count = self.count.wrapping_add(1);
    }

    /// `0x8407C0` (`edi` = the node; the queue is the pool's free queue `[0x01176418]`): puts `node` at the head. The
    /// function jumps through the SecuROM slot `0x0244F548`, whose native body `0x004B2876` loads the pool base and
    /// goes on at `0x008407C9`.
    pub fn push_front(&mut self, nodes: &mut [PacketBuffer], node: usize) {
        let head = self.head;
        let Some(n) = nodes.get_mut(node) else { return };
        n.id0 = head as u32;
        if self.count == 0 {
            self.tail = node as i32;
        } else if let Some(h) = node_at(nodes, head) {
            h.id1 = node as u32;
        }
        self.head = node as i32;
        if let Some(n) = nodes.get_mut(node) {
            n.id1 = 0xFFFF_FFFF;
        }
        self.count = self.count.wrapping_add(1);
    }

    /// `0x8408B0` (`ecx` = the queue): takes the head node. `None`, with nothing changed, when the count is 0 or the
    /// head names no node. When the count reaches 0 only the tail is set to `-1`: the head is the node's next.
    pub fn pop_front(&mut self, nodes: &mut [PacketBuffer]) -> Option<usize> {
        if self.count == 0 {
            return None;
        }
        let node = usize::try_from(self.head).ok()?;
        self.head = nodes.get(node)?.id0 as i32;
        self.count = self.count.wrapping_sub(1);
        if self.count == 0 {
            self.tail = -1;
        } else if let Some(h) = node_at(nodes, self.head) {
            h.id1 = 0xFFFF_FFFF;
        }
        let n = nodes.get_mut(node)?;
        n.id1 = 0xFFFF_FFFF;
        n.id0 = 0xFFFF_FFFF;
        Some(node)
    }

    /// `0x840910` (`ecx` = the queue): takes the tail node, the mirror of [`NodeQueue::pop_front`].
    pub fn pop_back(&mut self, nodes: &mut [PacketBuffer]) -> Option<usize> {
        if self.count == 0 {
            return None;
        }
        let node = usize::try_from(self.tail).ok()?;
        self.tail = nodes.get(node)?.id1 as i32;
        self.count = self.count.wrapping_sub(1);
        if self.count == 0 {
            self.head = -1;
        } else if let Some(t) = node_at(nodes, self.tail) {
            t.id0 = 0xFFFF_FFFF;
        }
        let n = nodes.get_mut(node)?;
        n.id1 = 0xFFFF_FFFF;
        n.id0 = 0xFFFF_FFFF;
        Some(node)
    }

    /// `0x840690` (`esi` = the queue): releases every node to the pool's free queue (head first) and resets the header.
    /// A queue whose count is 0 is left as it is. `node_word` is the stale stack word each released node gets (see
    /// [`PacketBuffer::recycle`]).
    pub fn clear(&mut self, pool: &mut NodePool, node_word: u32) {
        if self.count == 0 {
            return;
        }
        while let Some(node) = self.pop_front(&mut pool.nodes) {
            pool.release(node, node_word);
        }
        *self = NodeQueue::default();
    }
}

/// Whom [`NodePool::acquire`] asks when the free queue is empty: the listener array, and `poll(handle, pool)` for the
/// virtual call `[[handle]+4]` on a listener, which may release nodes into `pool`. An endpoint's handle is its `+4`,
/// whose slot `+4` is `0x842900` ([`Endpoint::drop_one`]).
pub struct Reclaim<'a> {
    pub listeners: &'a mut ListenerSet,
    pub poll: &'a mut dyn FnMut(u32, &mut NodePool) -> bool,
}

/// The pool of packet buffers: the node array `[0x01176414]` (its length is `[0x0117641C]`), the free queue
/// `[0x01176418]` and each node's data size `[0x01176420]`. The data blocks are one allocation at `[0x0117642C]` in the
/// exe; here each node's `data` holds its own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NodePool {
    pub nodes: Vec<PacketBuffer>,
    pub free: NodeQueue,
    pub size: u32,
}

impl NodePool {
    /// `0x842E70` (stack: the node count, the data size): `count` reset buffers (`0x842CC0`), each with a block of
    /// `size` bytes, appended to the free queue in order. A count of 0 or below gives no node. The exe's blocks hold
    /// what the allocator's memory held, and so does the masked part of each node's `+0x10`; both are 0 here.
    pub fn new(count: i32, size: u32) -> NodePool {
        let mut pool = NodePool { nodes: Vec::new(), free: NodeQueue::default(), size };
        for i in 0..usize::try_from(count).unwrap_or(0) {
            let mut n = PacketBuffer::default();
            n.reset();
            n.data = vec![0; size as usize];
            pool.nodes.push(n);
            pool.free.push_back(&mut pool.nodes, i);
        }
        pool
    }

    /// `0x843020` (plain `ret`): takes a node from the free queue for a bit stream. With the queue empty it polls the
    /// listeners once (`0x843120`, whose answer it does not read) so that one of them releases a node, and takes again.
    /// A node taken has both links `-1` and cursor and capacity 0; its other fields stay. The function jumps through
    /// the SecuROM slot `0x0244F598`, whose native body `0x0051B126` loads the free queue and goes on at `0x00843026`.
    pub fn acquire(&mut self, reclaim: &mut Reclaim<'_>) -> Option<usize> {
        let node = match self.free.pop_front(&mut self.nodes) {
            Some(node) => node,
            None => {
                let Reclaim { listeners, poll } = reclaim;
                listeners.poll_next(|handle| poll(handle, self));
                self.free.pop_front(&mut self.nodes)?
            }
        };
        let n = self.nodes.get_mut(node)?;
        n.id0 = 0xFFFF_FFFF;
        n.id1 = 0xFFFF_FFFF;
        n.pos = 0;
        n.cap = 0;
        Some(node)
    }

    /// `0x842F90`: frees the blocks, the nodes and the free queue and zeroes the four globals.
    pub fn shutdown(&mut self) {
        self.nodes = Vec::new();
        self.free = NodeQueue::default();
        self.size = 0;
    }

    /// `0x843060` (`eax` = the node): recycles `node` and puts it at the head of the free queue. The same instructions
    /// stand inline in `0x840690`, `0x842610` and `0x842900`.
    pub fn release(&mut self, node: usize, node_word: u32) {
        if let Some(n) = self.nodes.get_mut(node) {
            n.recycle(node_word);
            self.free.push_front(&mut self.nodes, node);
        }
    }
}

impl PacketBuffer {
    /// The reset of a node on its way back to the pool (`0x8406AD..0x8406EF`, `0x843063..0x8430A8`): `+0xC` is zeroed,
    /// `+0x10` takes the masked stale word `node_word`, `+0x14` and `+0x18` are zeroed, both links are `-1`, cursor and
    /// capacity are zero. The data and the error byte stay. The exe also leaves stale bytes in `+0x15..+0x17`, which
    /// none of these functions reads.
    pub fn recycle(&mut self, node_word: u32) {
        self.f0c = 0;
        self.f10 = node_word & STALE_WORD_MASK;
        self.f14 = 0;
        self.f18 = 0;
        self.id0 = 0xFFFF_FFFF;
        self.id1 = 0xFFFF_FFFF;
        self.pos = 0;
        self.cap = 0;
    }
}

/// The rest of one 0x74-byte connection slot: what [`Slot`] does not hold. The names of the five clocks say when
/// `0x8427E0` advances each.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SlotLink {
    /// `+0` and `+4`: the peer's address. Bit 16 of the second word marks a loopback slot (`0x842580`).
    pub address: [u32; 2],
    /// `+8`.
    pub f08: u32,
    /// `+0xC`: how many held nodes `0x8427A0` has taken.
    pub taken_count: u32,
    /// `+0x10`: advances while the slot is not open and its state is neither 0 nor 3.
    pub closed_busy: f32,
    /// `+0x14`: advances while the slot is open.
    pub open_time: f32,
    /// `+0x18`: advances while the slot is not open and its state is 0 or 3.
    pub closed_idle: f32,
    /// `+0x1C`: advances while the slot is open.
    pub open_time2: f32,
    /// `+0x20`: advances while the slot is open, zeroed by `0x8427A0`; `0x8427E0` times it against the silence limit.
    pub silence: f32,
    /// `+0x24`: the nodes `0x8428D0` holds for this slot.
    pub pending: NodeQueue,
    /// `+0x40`: the second node queue of the slot.
    pub held: NodeQueue,
    /// `+0x64`.
    pub f64: u32,
    /// `+0x68`: its low byte is the send byte a packet for this slot carries.
    pub route: u32,
    /// `+0x6C`.
    pub f6c: u32,
}

impl SlotLink {
    /// `0x843180` (`ecx` = the slot; the element constructor of the slot array): a fresh slot. Both queues are empty,
    /// `taken` is 0, and everything else is what `0x843200` leaves; `slot_word` is that function's stale word.
    pub fn construct(slot_word: u32) -> (Slot, SlotLink) {
        let link = SlotLink { address: [0, slot_word & STALE_WORD_MASK], ..SlotLink::default() };
        (Slot::default(), link)
    }
}

/// The stale stack words one call hands on: `slot` for the address word `0x843200` leaves, `node` for every node
/// released on the way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StaleWords {
    pub slot: u32,
    pub node: u32,
}

/// The `addss` of the exe: when an operand is a NaN the result is that NaN, quieted, the first operand's before the
/// second's (an arm64 addition picks a signalling second operand first).
fn addss(a: f32, b: f32) -> f32 {
    if a.is_nan() {
        quiet(a)
    } else if b.is_nan() {
        quiet(b)
    } else {
        a + b
    }
}

/// A NaN with its quiet bit set, as `addss` and `fld m32` give it; any other value as it is.
fn quiet(x: f32) -> f32 {
    if x.is_nan() {
        f32::from_bits(x.to_bits() | 0x0040_0000)
    } else {
        x
    }
}

/// The endpoint: the fields the ported methods read and write. `table.slots.len()` is the slot count at `+0x7410`;
/// `links` holds the rest of each slot and may be longer than the table, as the exe's 256 slots are all there whatever
/// the count. A function that writes a slot past the table writes its link only.
///
/// The handler object at `[+0x7414]` is reached through the closures the methods take; its virtual calls get `context`
/// (`+8`), the endpoint and a slot index.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Endpoint {
    pub table: Transport,
    pub links: Vec<SlotLink>,
    /// `+8`.
    pub context: u32,
    /// `+0xC`: 0 or 1; with 0 every packet is sent with send byte 1.
    pub role: u32,
    /// `+0x7424`: the other endpoint of the process, 0 for none.
    pub peer: u32,
    /// `+0x7428`: the lobby object `0x846010` sends through.
    pub lobby: u32,
    /// `+0x742C`: the silence limit of an open slot; 0 or below for none.
    pub silence_limit: f32,
    /// `+0x743C`: the clock.
    pub now: f32,
    /// `+0x7440`: the timed send queue.
    pub queue: NodeQueue,
}

impl Endpoint {
    /// `0x843200` (`edi` = slot `index`): resets the slot. The address becomes `(0, words.slot & 0xFFFE_0000)`: the
    /// exe reads the second word from its own frame before anything wrote it. `+8`, `+0xC`, the five clocks, `open`,
    /// `state`, `substate` and `+0x64..+0x6C` are zeroed and both queues cleared (`pending` first). `taken` stays.
    pub fn reset_slot(&mut self, index: usize, pool: &mut NodePool, words: StaleWords) {
        if let Some(s) = self.table.slots.get_mut(index) {
            s.open = 0;
            s.state = 0;
            s.substate = 0;
        }
        let Some(l) = self.links.get_mut(index) else { return };
        l.address = [0, words.slot & STALE_WORD_MASK];
        l.f08 = 0;
        l.taken_count = 0;
        l.closed_busy = 0.0;
        l.open_time = 0.0;
        l.closed_idle = 0.0;
        l.open_time2 = 0.0;
        l.silence = 0.0;
        l.pending.clear(pool, words.node);
        l.held.clear(pool, words.node);
        l.f64 = 0;
        l.route = 0;
        l.f6c = 0;
    }

    /// `0x8431E0` (`ecx` = slot `index`; the element destructor of the slot array): `0x843200`, then clears `held` and
    /// `pending` again.
    pub fn destroy_slot(&mut self, index: usize, pool: &mut NodePool, words: StaleWords) {
        self.reset_slot(index, pool, words);
        let Some(l) = self.links.get_mut(index) else { return };
        l.held.clear(pool, words.node);
        l.pending.clear(pool, words.node);
    }

    /// `0x842510` (the vtable `0xBE29D8` slot `+0x20`; `ecx` = the endpoint, stack: the index; `ret 4`): closes slot
    /// `index`: the handler's virtual `+8` (`closed(context, index)`) and then `0x843200`, whether the slot is open or
    /// not.
    pub fn close_slot(
        &mut self,
        index: u32,
        pool: &mut NodePool,
        words: StaleWords,
        closed: impl FnOnce(u32, u32),
    ) {
        closed(self.context, index);
        self.reset_slot(index as usize, pool, words);
    }

    /// `0x842540` (`esi` = the endpoint): for every open slot of the table, in order, the handler's virtual `+8`
    /// (`closed(context, index)`) and then `0x843200`. The function jumps through the SecuROM slot `0x02450148`, whose
    /// native body `0x005347A1` goes on at `0x0084254A`.
    pub fn close_open_slots(&mut self, pool: &mut NodePool, words: StaleWords, mut closed: impl FnMut(u32, u32)) {
        for i in 0..self.table.slots.len() {
            if self.table.slots[i].open != 0 {
                closed(self.context, i as u32);
                self.reset_slot(i, pool, words);
            }
        }
    }

    /// `0x842370` (`edi` = the endpoint): the destructor's body. Closes the open slots (`0x842540`), clears the send
    /// queue, removes `listener` (the endpoint's `+4`) from the listener array when `listening` (the byte
    /// `[0x01176347]`), zeroes `context`, the slot count, `peer` and `lobby`, clears the send queue again, then runs
    /// `0x8431E0` on every slot from the last to the first. The exe also points `+0x7414` back at its own handler at
    /// `+0x7418` and stores the base vtables; the port holds neither.
    pub fn teardown(
        &mut self,
        pool: &mut NodePool,
        listeners: &mut ListenerSet,
        listener: Option<u32>,
        words: StaleWords,
        closed: impl FnMut(u32, u32),
    ) {
        self.close_open_slots(pool, words, closed);
        self.queue.clear(pool, words.node);
        if let Some(handle) = listener {
            listeners.remove(handle);
        }
        self.context = 0;
        self.table.slots.clear();
        self.peer = 0;
        self.lobby = 0;
        self.queue.clear(pool, words.node);
        for i in (0..self.links.len()).rev() {
            self.destroy_slot(i, pool, words);
        }
    }

    /// Writes the fields `0x8424B0` and `0x842A00` give a slot they open, after `0x843200`.
    fn set_open(&mut self, index: usize, address: [u32; 2], route: u32, f6c: u32) {
        if let Some(s) = self.table.slots.get_mut(index) {
            s.open = 1;
            s.state = 3;
            s.substate = 0;
        }
        if let Some(l) = self.links.get_mut(index) {
            l.address = address;
            l.route = route;
            l.f6c = f6c;
        }
    }

    /// `0x8424B0` (`esi` = the endpoint; stack: the address, the route word; `ret 8`): resets slot 0 and opens it for
    /// `address` (state 3, substate 0, `+0x68` and `+0x6C` both `route`), then calls the handler's virtual `+4`
    /// (`opened(context, 0)`).
    pub fn open_first(
        &mut self,
        address: [u32; 2],
        route: u32,
        pool: &mut NodePool,
        words: StaleWords,
        opened: impl FnOnce(u32, u32),
    ) {
        self.reset_slot(0, pool, words);
        self.set_open(0, address, route, route);
        opened(self.context, 0);
    }

    /// `0x842A00` (`esi` = the endpoint; stack: the address, the route word; `ret 8`): opens the first claimable slot
    /// (`0x8429C0`) the same way, with its index at `+0x6C`, and answers `true`; `false` when there is none.
    pub fn claim(
        &mut self,
        address: [u32; 2],
        route: u32,
        pool: &mut NodePool,
        words: StaleWords,
        opened: impl FnOnce(u32, u32),
    ) -> bool {
        let index = self.table.first_claimable_slot();
        if index == 0xFFFF_FFFF {
            return false;
        }
        self.reset_slot(index as usize, pool, words);
        self.set_open(index as usize, address, route, index);
        opened(self.context, index);
        true
    }

    /// `0x8427A0` (`ecx` = the endpoint, stack: the index; `ret 4`): when slot `index` is open, takes the head node of
    /// its `pending` queue; a node taken raises `taken_count` and zeroes `silence`. Answers the node.
    pub fn take_pending(&mut self, index: u32, pool: &mut NodePool) -> Option<usize> {
        let i = index as usize;
        if self.table.slots.get(i).is_none_or(|s| s.open == 0) {
            return None;
        }
        let l = self.links.get_mut(i)?;
        let node = l.pending.pop_front(&mut pool.nodes)?;
        l.taken_count = l.taken_count.wrapping_add(1);
        l.silence = 0.0;
        Some(node)
    }

    /// `0x8428D0` (`ecx` = the endpoint, `eax` = the index, stack: the node; `ret 4`): when the endpoint's own virtual
    /// `+8` (`ask(index)`) answers true, appends `node` to slot `index`'s `pending` queue. Otherwise the node stays
    /// where it is: in no queue.
    pub fn hold(&mut self, index: u32, node: usize, pool: &mut NodePool, ask: impl FnOnce(u32) -> bool) {
        if !ask(index) {
            return;
        }
        if let Some(l) = self.links.get_mut(index as usize) {
            l.pending.push_back(&mut pool.nodes, node);
        }
    }

    /// `0x842580` (`ecx` = the endpoint; stack: the node, the slot index; `ret 8`): when the slot is open, stamps the
    /// node with the slot's address, send byte (`+0x68`) and the clock, queues it and runs the send pump `0x842610`.
    /// A loopback slot (bit 16 of the address's second word) of an endpoint with a peer hands the node to the peer in
    /// place of this send queue: `to_peer(self.peer, index, node, pool)` stands for the peer's `0x8428D0`
    /// ([`Endpoint::hold`]). A closed slot leaves the node untouched.
    pub fn submit(
        &mut self,
        node: usize,
        index: u32,
        pool: &mut NodePool,
        node_word: u32,
        to_peer: impl FnOnce(u32, u32, usize, &mut NodePool),
        send: impl FnMut(u32, u32, &[u8], i32),
    ) {
        let i = index as usize;
        if self.table.slots.get(i).is_none_or(|s| s.open == 0) {
            return;
        }
        let Some(l) = self.links.get(i) else { return };
        let (address, route) = (l.address, l.route);
        let now = quiet(self.now);
        let Some(n) = pool.nodes.get_mut(node) else { return };
        n.f18 = now.to_bits();
        n.f0c = address[0];
        n.f10 = address[1];
        n.f14 = route as u8;
        if (address[1] >> 16) & 1 != 0 && self.peer != 0 {
            to_peer(self.peer, index, node, pool);
        } else {
            self.queue.push_back(&mut pool.nodes, node);
        }
        self.flush(pool, node_word, send);
    }

    /// `0x842610` (stack: the endpoint; `ret 4`): the send pump. Takes the send queue's nodes from the head. A node
    /// whose time (`+0x18`) is above the clock is set aside (an unordered compare counts as due); any other is sent
    /// through `0x846010` (`send(lobby, send byte, data, length)`: the send byte is 1 when `role` is 0, else the node's
    /// `+0x14`, and 0 sends nothing; the length is the i16 at `+0xA`) and released. The nodes set aside go back in
    /// their order.
    pub fn flush(&mut self, pool: &mut NodePool, node_word: u32, mut send: impl FnMut(u32, u32, &[u8], i32)) {
        let mut later = NodeQueue::default();
        while let Some(node) = self.queue.pop_front(&mut pool.nodes) {
            let Some(n) = pool.nodes.get(node) else { break };
            if f32::from_bits(n.f18) > self.now {
                later.push_back(&mut pool.nodes, node);
                continue;
            }
            let byte = if self.role == 0 { 1 } else { u32::from(n.f14) };
            if byte != 0 {
                send(self.lobby, byte, &n.data, i32::from(n.cap as i16));
            }
            pool.release(node, node_word);
        }
        while let Some(node) = later.pop_front(&mut pool.nodes) {
            self.queue.push_back(&mut pool.nodes, node);
        }
        later.clear(pool, node_word);
    }

    /// `0x8427E0` (`edi` = the endpoint): one step. Adds [`TICK_STEP`] to the clock, then to the clocks [`SlotLink`]
    /// names on each slot of the table; an open, taken slot whose `silence` is above a positive limit gets the handler's
    /// virtual `+0x10` (`silent(context, index)`) and `substate` 2. Ends with the send pump.
    pub fn tick(
        &mut self,
        pool: &mut NodePool,
        node_word: u32,
        mut silent: impl FnMut(u32, u32),
        send: impl FnMut(u32, u32, &[u8], i32),
    ) {
        self.now = addss(self.now, TICK_STEP);
        for (i, (s, l)) in self.table.slots.iter_mut().zip(self.links.iter_mut()).enumerate() {
            if s.open != 0 {
                l.open_time = addss(l.open_time, TICK_STEP);
                l.open_time2 = addss(l.open_time2, TICK_STEP);
                l.silence = addss(l.silence, TICK_STEP);
            } else if s.state == 3 || s.state == 0 {
                l.closed_idle = addss(l.closed_idle, TICK_STEP);
            } else {
                l.closed_busy = addss(l.closed_busy, TICK_STEP);
            }
            if s.taken != 0 && s.open != 0 && self.silence_limit > 0.0 && l.silence > self.silence_limit {
                silent(self.context, i as u32);
                s.substate = 2;
            }
        }
        self.flush(pool, node_word, send);
    }

    /// `0x842900` (`ecx` = the endpoint's `+4`): releases one waiting node: of the first open slot that has one, the
    /// head of `pending` or else the tail of `held`; with none, the tail of the send queue. Answers whether it did.
    pub fn drop_one(&mut self, pool: &mut NodePool, node_word: u32) -> bool {
        for (s, l) in self.table.slots.iter().zip(self.links.iter_mut()) {
            if s.open == 0 {
                continue;
            }
            let node = l.pending.pop_front(&mut pool.nodes).or_else(|| l.held.pop_back(&mut pool.nodes));
            if let Some(node) = node {
                pool.release(node, node_word);
                return true;
            }
        }
        match self.queue.pop_back(&mut pool.nodes) {
            Some(node) => {
                pool.release(node, node_word);
                true
            }
            None => false,
        }
    }
}
