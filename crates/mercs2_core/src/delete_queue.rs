//! The deferred delete queue `0x016E9778` (`FUN_004F30D0` its producer, `FUN_004F2BB0` its frame consumer): the
//! engine's, written by 36 producers, so it lives here and not with any one of them. The consumer's per-record action
//! `FUN_004F2A90` is `mercs2_combat::round_spawn::delete_record`.

/// The 8-byte record of the delete queue `0x016E9778` (`FUN_004F30D0`): the guid, then the bytes `+4`..`+7`.
/// The round destroy and the pool tick's eviction queue `{guid, 0}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeleteRecord {
    pub guid: u32,
    pub bytes: [u8; 4],
}

/// `0x004F30FF`: the delete queue holds at most this many records; the producer drops the rest.
pub const DELETE_QUEUE_CAP: usize = 0x4000;
/// The delete queue's one registered consumer (`[0x01175D2C]` = `~0` in both captures; `FUN_004F2910` registers it
/// through `0x004F3170`): bit 0 of the tags.
pub const DELETE_CONSUMER: usize = 0;
/// `[0x00BEB54C]` = `0xC5000000`: `FUN_004F3230` queues an object below this height.
pub const DELETE_Y_MIN: f32 = f32::from_bits(0xC500_0000);
/// `[0x00BEB548]` = `0x45000000`: `FUN_004F3230` queues an object above this height.
pub const DELETE_Y_MAX: f32 = f32::from_bits(0x4500_0000);

/// The deferred delete queue `0x016E9778`: the records with their u16 tags (`0x01709778`), the count `[0x016E9730]`
/// being their number. The engine's: 36 producers write it through `FUN_004F30D0` ([`DeleteQueue::push`]); the
/// frame's consumer `FUN_004F2BB0` drains it ([`DeleteQueue::drain`]). Gate G29 (`gen_g29_delete_queue.py`) runs the
/// producer, the drain, the compaction and the consumer from the mid-mission capture's bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeleteQueue {
    /// The records in order, each with its tag: the consumer bits that have yet to take it.
    pub records: Vec<(DeleteRecord, u16)>,
    /// `[0x016E9734]`: the registered consumers' bits, a new record's tag.
    pub mask: u16,
    /// `[0x016E9738 + 4i]`: consumer `i`'s count of records to take (signed: the drain's `jle`).
    pub pending: [i32; 16],
    /// The byte `[0x01711778]`: while set nothing is queued (`0x00477221`, `FUN_004F30D0`'s head in both captures'
    /// slot `[0x02450014]`) and the drain gives nothing (`0x02461AF3`). 0 in both captures.
    pub disabled: bool,
    /// `[0x01175D2C]`: the consumer's registration handle, `!index` (`~0` for [`DELETE_CONSUMER`], as both captures
    /// hold it), 0 while none is registered ([`DeleteQueue::unregister`] clears it).
    pub consumer: u32,
}

impl Default for DeleteQueue {
    /// The queue both captures hold before anything is queued: [`DELETE_CONSUMER`] registered (mask `0x0001`), no
    /// records. What calls the registration `FUN_004F2910` (the dword `0x00BB145C`, a table entry beside its
    /// unregister `0x004F2970`) is unread; the new-game capture already has it.
    fn default() -> Self {
        DeleteQueue { records: Vec::new(), mask: 1 << DELETE_CONSUMER, pending: [0; 16], disabled: false, consumer: !(DELETE_CONSUMER as u32) }
    }
}

impl DeleteQueue {
    /// `FUN_004F30D0` (`esi` = the record): unless [`DeleteQueue::disabled`] or the queue holds
    /// [`DELETE_QUEUE_CAP`] records (both silent drops), append the record with [`DeleteQueue::mask`] as its tag and
    /// raise the pending count of each consumer in the mask (`0x004F30DE`–`0x004F315F`).
    pub fn push(&mut self, record: DeleteRecord) {
        if self.disabled || self.records.len() >= DELETE_QUEUE_CAP {
            return;
        }
        self.records.push((record, self.mask));
        for (i, p) in self.pending.iter_mut().enumerate() {
            if self.mask >> i & 1 != 0 {
                *p = p.wrapping_add(1);
            }
        }
    }

    /// The drain `FUN_004F2FA0` (`jmp [0x0245EA28]`, `0x02461AF0` in both captures) for `consumer`: at most one record
    /// (the end bound `arg + 8`, `0x02461BAB`). Nothing while [`DeleteQueue::disabled`] or the consumer's pending
    /// count is not above 0. Otherwise the walk starts at the first record every call and takes the first whose tag
    /// has the consumer's bit (`[0x0245FE2C]` = 1 shifted by the consumer), clearing the bit; a tag that became 0
    /// runs the compaction [`DeleteQueue::compact`] (`0x02461C0B`); then the pending count goes down by one, or to 0
    /// when nothing was taken (`0x02461C24`–`0x02461C5B`).
    pub fn drain(&mut self, consumer: usize) -> Option<DeleteRecord> {
        if self.disabled || self.pending[consumer] <= 0 {
            return None;
        }
        let bit = 1u16 << consumer;
        let mut taken = None;
        let mut emptied = false;
        for (record, tag) in &mut self.records {
            if *tag & bit != 0 {
                *tag &= !bit;
                emptied = *tag == 0;
                taken = Some(*record);
                break;
            }
        }
        if emptied {
            self.compact();
        }
        match taken {
            Some(_) => self.pending[consumer] -= 1,
            None => self.pending[consumer] = 0,
        }
        taken
    }

    /// The compaction `0x004F3310` (`jmp [0x0245A174]`, `0x006C74B0` in both captures): the records whose tag is not 0
    /// stay, in order.
    pub fn compact(&mut self) {
        self.records.retain(|&(_, tag)| tag != 0);
    }

    /// `FUN_004F3230(guid, _, _, scene)` (an entry of the table at `0x00BB1458`, `0xBB146C`): an object whose height
    /// `y` is under [`DELETE_Y_MIN`] or over [`DELETE_Y_MAX`] (an unordered compare is neither) is queued as `{guid, 0}`
    /// ([`DeleteQueue::push`]) unless `exempt(guid)` (`FUN_0069FD30`, the slot `0x0245F380`) answers true. `y` is
    /// `FUN_00434F10`'s frame of the `scene` argument (the port's `GuidMap::scene_frame`), read by the caller.
    pub fn push_out_of_bounds(&mut self, guid: u32, y: f32, exempt: impl FnOnce(u32) -> bool) {
        if !(DELETE_Y_MIN > y || y > DELETE_Y_MAX) || exempt(guid) {
            return;
        }
        self.push(DeleteRecord { guid, bytes: [0; 4] });
    }

    /// `FUN_004F31B0` (called by `FUN_004F2970`): drop the registered consumer ([`DeleteQueue::consumer`]), then compact
    /// ([`DeleteQueue::compact`]) when [`DeleteQueue::clear_consumer`] says a tag emptied.
    pub fn unregister(&mut self) {
        if self.clear_consumer() {
            self.compact();
        }
    }

    /// `FUN_004F31B0` up to the call of the compaction `0x004F3310`; true when the exe makes that call. With no
    /// registration (0) nothing happens. Otherwise its bit leaves [`DeleteQueue::mask`] at once; when its pending count
    /// is not 0 (`jz`, not the drain's `<= 0`) the bit leaves every record's tag, the pending count becomes 0, and the
    /// compaction is due if any tag is now 0 (`0x004F31DB`–`0x004F321C`). The handle is cleared last. Registration
    /// (`0x4F3170`, body `0x5006B0`) gives `!index` for an index under 16, or 0 when the 16 are taken, so a handle
    /// outside those ends the call without touching the queue.
    pub fn clear_consumer(&mut self) -> bool {
        if self.consumer == 0 {
            return false;
        }
        let index = (!self.consumer) as usize;
        if index >= self.pending.len() {
            println!("[unported] 0x004F31B0 a consumer handle {:#010X} names no entry of the 16-entry table", self.consumer);
            return false;
        }
        let keep = !(1u16 << index);
        self.mask &= keep;
        let mut emptied = false;
        if self.pending[index] != 0 {
            for (_, tag) in &mut self.records {
                *tag &= keep;
                emptied |= *tag == 0;
            }
            self.pending[index] = 0;
        }
        self.consumer = 0;
        emptied
    }
}
