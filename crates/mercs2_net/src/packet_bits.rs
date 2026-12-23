//! The bit stream of the game's net transport (exe `0x840990..0x840D45`): methods of
//! [`crate::transport::NodeQueue`], which is the stream and the chain of pool buffers it runs over.
//!
//! Bits go into 32-bit words, the first written in the lowest bit, and each word goes into a buffer little-endian. The
//! word being built or taken apart is in the stream (`+0x14`) with its bit position (`+0x10`): a writer starts at
//! position 0, a reader at 32. Whole bytes go straight to and from the buffers, on a word boundary. A stream that runs
//! out of data or of pool nodes clears its byte at `+0x18`. Shift counts and the signed compares are the exe's.

use crate::transport::{NodePool, NodeQueue, Reclaim};

/// The low `count` bits set, all of them for 32 (`shl` takes the count modulo 32).
fn mask(count: i32) -> u32 {
    if count == 32 {
        0xFFFF_FFFF
    } else {
        1u32.wrapping_shl(count as u32).wrapping_sub(1)
    }
}

/// The index in a slice of `offset + k`, when it is one.
fn at(offset: i32, k: i32) -> Option<usize> {
    usize::try_from(offset.wrapping_add(k)).ok()
}

impl NodeQueue {
    /// Takes a node from the pool, makes it the current one and appends it, empty, with the pool's data size (`[0x01176420]`,
    /// its low 16 bits) as capacity. With no node the current one is none and the stream's `+0x18` is cleared. The
    /// instructions stand inline in `0x840990` (twice) and `0x840B80` (twice).
    fn open_node(&mut self, pool: &mut NodePool, reclaim: &mut Reclaim<'_>) -> bool {
        let node = pool.acquire(reclaim);
        self.set_current(node);
        let Some(node) = node else {
            self.flag = 0;
            return false;
        };
        self.push_back(&mut pool.nodes, node);
        let cap = pool.size as u16;
        if let Some(n) = pool.nodes.get_mut(node) {
            n.cap = cap;
            n.pos = 0;
            n.error = false;
        }
        true
    }

    /// `0x840990` (`eax` = the stream; plain `ret`): stores the stream's word in the current buffer. It does nothing on
    /// a stream whose `+0x18` is clear, and takes a first node when there is none. A word that does not fit (`0x842D20`,
    /// which sets that buffer's error byte) trims the buffer's capacity to its cursor and goes into a new node.
    pub fn store_word(&mut self, pool: &mut NodePool, reclaim: &mut Reclaim<'_>) {
        if self.flag == 0 {
            return;
        }
        if self.current().is_none() && !self.open_node(pool, reclaim) {
            return;
        }
        let word = self.f14;
        let Some(n) = self.current().and_then(|i| pool.nodes.get_mut(i)) else { return };
        if n.write_u32(word) {
            return;
        }
        n.cap = n.pos;
        if !self.open_node(pool, reclaim) {
            return;
        }
        if let Some(n) = self.current().and_then(|i| pool.nodes.get_mut(i)) {
            n.write_u32(word);
        }
    }

    /// `0x840A20` (`esi` = the stream; plain `ret`): takes the stream's next word from its buffers. A buffer without
    /// four more bytes (`0x842D90`, which sets its error byte) hands on to its next node, rewound and with the error
    /// byte clear. The last node gives what it has left (`0x842DE0`) and clears `+0x18`; after that the word is 0. The
    /// exe faults on a stream without a current node; here that clears `+0x18` and the word. A next node outside the
    /// pool ends the chain.
    pub fn next_word(&mut self, pool: &mut NodePool) {
        if self.flag != 0 {
            while let Some(node) = self.current() {
                let count = pool.nodes.len();
                let Some(n) = pool.nodes.get_mut(node) else { break };
                if let Some(word) = n.read_u32() {
                    self.f14 = word;
                    return;
                }
                let next = n.id0 as usize;
                if n.id0 == 0xFFFF_FFFF || next >= count {
                    self.f14 = n.read_u32_clamped().0;
                    self.flag = 0;
                    return;
                }
                self.set_current(Some(next));
                if let Some(m) = pool.nodes.get_mut(next) {
                    m.pos = 0;
                    m.error = false;
                }
            }
            self.flag = 0;
        }
        self.f14 = 0;
    }

    /// `0x840A80` (`edi` = the stream; stack: the value, the width; `ret 8`): appends the low `width` bits of `value`.
    /// Each time the position reaches 32 the word is stored ([`NodeQueue::store_word`]) and both restart at 0.
    pub fn write_bits(&mut self, pool: &mut NodePool, reclaim: &mut Reclaim<'_>, value: u32, width: i32) {
        let (mut value, mut left) = (value, width);
        loop {
            let take = 32i32.wrapping_sub(self.f10 as i32).min(left);
            self.f14 |= (value & mask(take)).wrapping_shl(self.f10);
            self.f10 = self.f10.wrapping_add(take as u32);
            if self.f10 == 32 {
                self.store_word(pool, reclaim);
                self.f10 = 0;
                self.f14 = 0;
            }
            left = left.wrapping_sub(take);
            if left == 0 {
                return;
            }
            value = value.wrapping_shr(take as u32);
        }
    }

    /// `0x840AF0` (`eax` = the stream; stack: where the value goes, the width; `ret 8`): takes the next `width` bits and
    /// answers them. A position of 32 takes a new word first ([`NodeQueue::next_word`]), also for a width of 0.
    pub fn read_bits(&mut self, pool: &mut NodePool, width: i32) -> u32 {
        let (mut out, mut done, mut left) = (0u32, 0i32, width);
        loop {
            if self.f10 == 32 {
                self.next_word(pool);
                self.f10 = 0;
            }
            let position = self.f10;
            let take = 32i32.wrapping_sub(position as i32).min(left);
            self.f10 = position.wrapping_add(take as u32);
            out |= (self.f14.wrapping_shr(position) & mask(take)).wrapping_shl(done as u32);
            left = left.wrapping_sub(take);
            if left == 0 {
                return out;
            }
            done = done.wrapping_add(take);
        }
    }

    /// `0x840B80` (`eax` = the stream; stack: the bytes, their length; `ret 8`): appends whole bytes. It takes a first
    /// node when there is none, pads a started word with zero bits, and copies into the current buffer what fits. A
    /// buffer that takes less than the rest gets its error byte set and its capacity trimmed to its cursor, and the
    /// copy goes on in a new node. It does not test `+0x18` on entry. The exe faults when the padding finds no node;
    /// here the call ends. A buffer cursor above its capacity makes the exe step back and read in front of `src`; here
    /// nothing is copied from there.
    pub fn write_bytes(&mut self, pool: &mut NodePool, reclaim: &mut Reclaim<'_>, src: &[u8]) {
        if self.current().is_none() && !self.open_node(pool, reclaim) {
            return;
        }
        if self.f10 as i32 > 0 {
            let pad = 32u32.wrapping_sub(self.f10) as i32;
            self.write_bits(pool, reclaim, 0, pad);
        }
        let (mut from, mut left) = (0i32, src.len() as i32);
        loop {
            let Some(n) = self.current().and_then(|i| pool.nodes.get_mut(i)) else { return };
            let pos = i32::from(n.pos);
            let mut end = pos.wrapping_add(left);
            if end > i32::from(n.cap) {
                end = i32::from(n.cap);
                n.error = true;
            }
            let fit = end - pos;
            for k in 0..fit {
                if let (Some(to), Some(byte)) = (at(pos, k).and_then(|i| n.data.get_mut(i)), at(from, k)) {
                    *to = src.get(byte).copied().unwrap_or(*to);
                }
            }
            n.pos = n.pos.wrapping_add(fit as u16);
            if fit == left {
                return;
            }
            n.cap = n.pos;
            from = from.wrapping_add(fit);
            left = left.wrapping_sub(fit);
            if !self.open_node(pool, reclaim) {
                return;
            }
        }
    }

    /// `0x840CA0` (stack: the stream, where the bytes go, their length; `ret 0xC`): takes `out.len()` whole bytes. A
    /// started word is dropped (position 32, word 0). A buffer that gives less than the rest gets its error byte set and
    /// its cursor rewound to 0, and the copy goes on in its next node, rewound and with the error byte clear. Past the
    /// last node the current one is none, `+0x18` is cleared and the rest of `out` is left as it was. A buffer cursor
    /// above its capacity makes the exe step back and write in front of `out`; here nothing is written there.
    pub fn read_bytes(&mut self, pool: &mut NodePool, out: &mut [u8]) {
        if self.f10 as i32 > 0 {
            self.f10 = 32;
            self.f14 = 0;
        }
        let (mut to, mut left) = (0i32, out.len() as i32);
        while let Some(node) = self.current() {
            let count = pool.nodes.len();
            let Some(n) = pool.nodes.get_mut(node) else { break };
            let pos = i32::from(n.pos);
            let mut end = pos.wrapping_add(left);
            if end > i32::from(n.cap) {
                end = i32::from(n.cap);
                n.error = true;
            }
            let fit = end - pos;
            for k in 0..fit {
                if let (Some(byte), Some(slot)) = (at(pos, k).and_then(|i| n.data.get(i)), at(to, k)) {
                    if let Some(o) = out.get_mut(slot) {
                        *o = *byte;
                    }
                }
            }
            n.pos = n.pos.wrapping_add(fit as u16);
            if fit == left {
                return;
            }
            to = to.wrapping_add(fit);
            left = left.wrapping_sub(fit);
            n.pos = 0;
            let next = Some(n.id0 as usize).filter(|&i| n.id0 != 0xFFFF_FFFF && i < count);
            self.set_current(next);
            if let Some(m) = next.and_then(|i| pool.nodes.get_mut(i)) {
                m.pos = 0;
                m.error = false;
            }
        }
        self.flag = 0;
    }
}
