//! The door command ring of the executable: 100 records of 16 bytes at `0x11C9E98`, written by the deferred post
//! `FUN_004E57D0` (MM slot body `0x4E57D7`), read by the consumers that each registered a category bit.
//!
//! The post (`0x4E57D7`): when `[0x11CA53C] != 0` the record is dropped; under the lock `0x11CA544` it copies the 16 bytes
//! to `0x11C9E98 + 16 * count` (`count` at `0x11C9E70`, at most 100), stores the global category mask `[0x11C9E74]` as that
//! entry's flag byte (`0x11CA4D8 + count`), adds one to each category counter `0x11C9E78[bit]` whose bit is set in the mask
//! and increments `count`. A full ring drops the record without a message.
//!
//! A drain (`0x5FE670`, with the category object's `[+0x34]` = `~k`): copies every entry whose flag has bit `k`, clears that
//! bit in those entries' flag, and answers the number copied. The category allocator `0x5FE780` hands out the lowest free
//! bit of `[0x11C9E74]` (its only caller is the constructor `0x693A20`); `0x5FE7B0` unregisters one.
//!
//! The record is `{u32 type, u32 entity, u32 name, u8 flag}`; the types are the door messages of
//! [`mercs2_anim::bone_controllers::door_message`]: 0 open, 1 close, 2 opening, 3 opened, 4 closing, 5 closed.
//!
//! Two drains read it (HANDOVER_ENTRANCE_14L section 1): the door controllers' (VM-wrapped, `0x693EC0` per record) take types 0
//! and 1 to the entity's door controller message handler (`0x683C40`), and the native one (`0x5FDA10` -> `0x5FEEA0`) takes
//! types 2 and 5 and posts the door's sound. Which object owns which bit is not read (14L OPEN); each record carries every
//! registered bit, so each drain sees every record whichever bits they hold.

use mercs2_anim::bone_controllers::DoorMessage;

/// The ring's capacity (`cmp [0x11C9E70], 100`).
pub const RING_SIZE: usize = 100;

/// One entry: the record and the category bits still to be drained.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    msg: DoorMessage,
    mask: u8,
}

/// The ring and its category registry.
#[derive(Debug, Default)]
pub struct DoorRing {
    entries: Vec<Entry>,
    /// `[0x11C9E74]`: the registered category bits.
    mask: u8,
    /// Records dropped by a full ring, said once.
    dropped: u32,
}

impl DoorRing {
    /// An empty ring with no category registered.
    pub fn new() -> DoorRing {
        DoorRing::default()
    }

    /// `0x5FE780`: the lowest free category bit, set in the registry. `None` with all eight taken.
    pub fn register(&mut self) -> Option<u8> {
        let k = (0..8u8).find(|k| self.mask & (1 << k) == 0)?;
        self.mask |= 1 << k;
        Some(k)
    }

    /// `0x5FE7B0`: drops category `k` from the registry and from every entry's flag.
    pub fn unregister(&mut self, k: u8) {
        self.mask &= !(1 << k);
        for e in &mut self.entries {
            e.mask &= !(1 << k);
        }
        self.entries.retain(|e| e.mask != 0);
    }

    /// `0x4E57D7`: appends the record tagged with every registered category. A full ring drops it (answers false).
    pub fn post(&mut self, msg: DoorMessage) -> bool {
        if self.entries.len() >= RING_SIZE {
            self.dropped += 1;
            if self.dropped == 1 {
                println!("[doors] the door command ring (0x11C9E98) is full ({RING_SIZE}); records are dropped as the exe drops them");
            }
            return false;
        }
        self.entries.push(Entry { msg, mask: self.mask });
        true
    }

    /// `0x5FE670` for category `k`: the records tagged with it in post order, the bit cleared on them. An entry no category
    /// holds any more is removed.
    pub fn drain(&mut self, k: u8) -> Vec<DoorMessage> {
        let bit = 1u8 << k;
        let mut out = Vec::new();
        for e in &mut self.entries {
            if e.mask & bit != 0 {
                out.push(e.msg);
                e.mask &= !bit;
            }
        }
        self.entries.retain(|e| e.mask != 0);
        out
    }

    /// The records on the ring.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the ring is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(kind: u32) -> DoorMessage {
        DoorMessage { kind, entity: 7, name: 0x1234, flag: 0 }
    }

    /// Each drain sees every record posted while its category was registered, once, in post order.
    #[test]
    fn each_category_drains_every_record_once() {
        let mut r = DoorRing::new();
        let (a, b) = (r.register().unwrap(), r.register().unwrap());
        assert_eq!((a, b), (0, 1));
        r.post(msg(0));
        r.post(msg(2));
        assert_eq!(r.drain(a), vec![msg(0), msg(2)]);
        assert!(r.drain(a).is_empty());
        assert_eq!(r.len(), 2, "category b still holds both");
        assert_eq!(r.drain(b), vec![msg(0), msg(2)]);
        assert!(r.is_empty());
    }

    /// A record posted before a category registered is not tagged with it.
    #[test]
    fn a_late_category_misses_earlier_records() {
        let mut r = DoorRing::new();
        let a = r.register().unwrap();
        r.post(msg(1));
        let b = r.register().unwrap();
        assert!(r.drain(b).is_empty());
        assert_eq!(r.drain(a), vec![msg(1)]);
    }

    /// 100 records fit and the 101st is dropped.
    #[test]
    fn a_full_ring_drops_the_record() {
        let mut r = DoorRing::new();
        r.register().unwrap();
        for _ in 0..RING_SIZE {
            assert!(r.post(msg(0)));
        }
        assert!(!r.post(msg(1)));
        assert_eq!(r.len(), RING_SIZE);
    }
}
