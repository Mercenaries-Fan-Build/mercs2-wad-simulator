//! The engine's per-consumer-mask message queue: one fixed-capacity array of records, each delivered to every
//! consumer subscribed when it was posted, and freed once all of them have read it.
//!
//! One design in the exe, instantiated per record type:
//! - the AI message ring: post `FUN_00423D10`, consume `FUN_004CEBA0`, compact `FUN_004CEE70`; 12-byte records,
//!   u16 masks, the reads under the critical section `DAT_0124AEF8`;
//! - the entity command queue (movement and facing): post `FUN_004BDEE0`, consume `FUN_00406F20`, compact
//!   `FUN_00407510`, subscribe `FUN_00407040`; 24-byte records, u8 masks;
//! - the damage mailbox (post `FUN_00406170`, 64-byte records, u8 masks);
//! - the weapon event queue `0x01271990`: post `FUN_00520DB0`, consume `FUN_004F4050`, compact `FUN_004F42B0`,
//!   subscribe `FUN_004F4190`; 16-byte records, u16 masks, guard byte `0x01276190`.
//!
//! Each queue holds up to [`CAPACITY`] records, a mask per record (the subscribed set at post time), the
//! subscribed set, a pending count per consumer and a "closed" guard byte. The read semantics are gated against
//! the exe's own bodies run on a capture (`tests/broadcast_exe.rs`). Spec:
//! [`ai_runtime/reads_impl.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/ai_runtime/reads_impl.md) R2.
//!
//! Distinct from [`crate::event::EventBus`], which models the engine → Lua named-call path.
//!
//! The exe's lock (the AI ring's critical section) has no counterpart here: `&mut self` gives the same
//! exclusion.

/// Records a queue holds: `0x400` in the instantiations above (`count < 0x400` in each post); the clip-event queue
/// `0x1211B70` holds `0x100` ([`BroadcastQueue::with_capacity`], `cmp eax, 0x100` at `0x67BE9E`).
pub const CAPACITY: usize = 0x400;

/// A per-record consumer mask: u8 (8 consumers) or u16 (16 consumers).
pub trait ChannelMask: Copy + Eq + Default {
    /// Consumers the mask can name.
    const BITS: u32;
    fn bit(ch: u32) -> Self;
    fn has(self, ch: u32) -> bool;
    fn without(self, ch: u32) -> Self;
    fn with(self, ch: u32) -> Self;
    fn is_empty(self) -> bool;
}

macro_rules! channel_mask {
    ($t:ty) => {
        impl ChannelMask for $t {
            const BITS: u32 = <$t>::BITS;
            fn bit(ch: u32) -> Self {
                1 << ch
            }
            fn has(self, ch: u32) -> bool {
                self & (1 << ch) != 0
            }
            fn without(self, ch: u32) -> Self {
                self & !(1 << ch)
            }
            fn with(self, ch: u32) -> Self {
                self | (1 << ch)
            }
            fn is_empty(self) -> bool {
                self == 0
            }
        }
    };
}
channel_mask!(u8);
channel_mask!(u16);

/// A subscribed consumer: its bit index. The exe hands out `~index` (`FUN_00407040`) and its consumers take
/// `~handle` back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Channel(pub u32);

/// What [`BroadcastQueue::post`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Posted {
    Queued,
    /// The queue held [`CAPACITY`] records: the exe drops the record.
    Full,
    /// The guard byte is set: the exe drops the record.
    Closed,
}

/// One queue: records of type `R`, masks of type `M`.
pub struct BroadcastQueue<R, M: ChannelMask> {
    records: Vec<(R, M)>,
    subscribed: M,
    pending: Vec<i32>,
    closed: bool,
    capacity: usize,
}

impl<R: Clone, M: ChannelMask> Default for BroadcastQueue<R, M> {
    fn default() -> Self {
        Self::new()
    }
}

impl<R: Clone, M: ChannelMask> BroadcastQueue<R, M> {
    pub fn new() -> Self {
        Self::with_capacity(CAPACITY)
    }

    /// A queue of `capacity` records.
    pub fn with_capacity(capacity: usize) -> Self {
        BroadcastQueue { records: Vec::with_capacity(capacity), subscribed: M::default(), pending: vec![0; M::BITS as usize], closed: false, capacity }
    }

    /// A queue in a given state (a capture's): its records with their masks, the subscribed set and the
    /// pending counts.
    pub fn from_state(records: Vec<(R, M)>, subscribed: M, pending: Vec<i32>) -> Result<Self, String> {
        if records.len() > CAPACITY {
            return Err(format!("{} records in a queue of {CAPACITY}", records.len()));
        }
        if pending.len() != M::BITS as usize {
            return Err(format!("{} pending counts for {} channels", pending.len(), M::BITS));
        }
        Ok(BroadcastQueue { records, subscribed, pending, closed: false, capacity: CAPACITY })
    }

    /// Take the lowest free channel (`FUN_00407040`); `None` when every bit is taken (the exe returns 0).
    pub fn subscribe(&mut self) -> Option<Channel> {
        let ch = (0..M::BITS).find(|&ch| !self.subscribed.has(ch))?;
        self.subscribed = self.subscribed.with(ch);
        Some(Channel(ch))
    }

    /// Queue `rec` for every subscribed channel (`FUN_00423D10` / `FUN_004BDEE0`): the record keeps the
    /// subscribed set as its mask and each subscribed channel's pending count goes up by one.
    pub fn post(&mut self, rec: R) -> Posted {
        if self.closed {
            return Posted::Closed;
        }
        if self.records.len() >= self.capacity {
            return Posted::Full;
        }
        let mask = self.subscribed;
        self.records.push((rec, mask));
        for ch in 0..M::BITS {
            if mask.has(ch) {
                self.pending[ch as usize] += 1;
            }
        }
        Posted::Queued
    }

    /// Copy into `out`, in post order and up to `out.len()`, the records that still carry `ch`'s bit, clearing it
    /// (`FUN_004CEBA0` / `FUN_00406F20`). Records no consumer still has to read are removed in order
    /// (`FUN_004CEE70` / `FUN_00407510`). Returns the number copied. Nothing happens while the channel has
    /// nothing pending; a channel with pending records of which none was copied has its count cleared.
    pub fn consume(&mut self, ch: Channel, out: &mut [R]) -> usize {
        if self.closed {
            return 0;
        }
        let c = ch.0 as usize;
        if self.pending[c] <= 0 {
            return 0;
        }
        let mut copied = 0;
        let mut emptied = false;
        for (rec, mask) in self.records.iter_mut() {
            if copied >= out.len() {
                break;
            }
            if mask.has(ch.0) {
                *mask = mask.without(ch.0);
                emptied |= mask.is_empty();
                out[copied] = rec.clone();
                copied += 1;
            }
        }
        if emptied {
            self.records.retain(|(_, m)| !m.is_empty());
        }
        if copied > 0 {
            self.pending[c] -= copied as i32;
        } else {
            self.pending[c] = 0;
        }
        copied
    }

    /// Set the guard byte: posts and reads do nothing until [`open`](Self::open).
    pub fn close(&mut self) {
        self.closed = true;
    }

    pub fn open(&mut self) {
        self.closed = false;
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// The queued records with their masks, in order.
    pub fn records(&self) -> &[(R, M)] {
        &self.records
    }

    pub fn subscribed(&self) -> M {
        self.subscribed
    }

    pub fn pending(&self) -> &[i32] {
        &self.pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_queue_drops_and_a_closed_one_refuses() {
        let mut q = BroadcastQueue::<u32, u8>::new();
        q.subscribe().unwrap();
        for i in 0..CAPACITY as u32 {
            assert_eq!(q.post(i), Posted::Queued);
        }
        assert_eq!(q.post(9), Posted::Full);
        q.close();
        let mut out = [0u32; 4];
        assert_eq!(q.consume(Channel(0), &mut out), 0);
        q.open();
        assert_eq!(q.consume(Channel(0), &mut out), 4);
        assert_eq!(out, [0, 1, 2, 3]);
    }

    /// With no channel subscribed a post still stores its record, with an empty mask (`FUN_00520DB0`
    /// 0x520DE6..0x520E1B stores and counts whatever the mask); only a read that empties a mask compacts, so
    /// nothing frees them and the queue fills.
    #[test]
    fn with_no_channel_the_queue_keeps_its_records_and_fills() {
        let mut q = BroadcastQueue::<[u32; 4], u16>::new();
        for i in 0..CAPACITY as u32 {
            assert_eq!(q.post([i, 0, 0, 0]), Posted::Queued);
        }
        assert_eq!(q.post([0; 4]), Posted::Full);
        assert_eq!(q.len(), CAPACITY);
        assert!(q.records().iter().all(|(_, m)| *m == 0));
        assert!(q.pending().iter().all(|&p| p == 0));
    }

    #[test]
    fn every_bit_taken_leaves_no_channel() {
        let mut q = BroadcastQueue::<u32, u8>::new();
        for ch in 0..8 {
            assert_eq!(q.subscribe(), Some(Channel(ch)));
        }
        assert_eq!(q.subscribe(), None);
    }
}
