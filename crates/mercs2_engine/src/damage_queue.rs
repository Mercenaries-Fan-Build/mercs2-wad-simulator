//! The damage queue `0x1194470`: 0x400 slots of 64 bytes (count `[0x1194448]`), a flag byte a slot
//! (`0x11A4470[n]`) holding the subscribers still to read it, the subscriber mask `[0x119444C]` (eight bits), each
//! subscriber's count of slots waiting for it (`0x1194450[k]`) and the gate byte `[0x11A4870]`.
//!
//! Its own code, ported and gated (`gate_data/damage_queue/rows_MM.tsv`, notes `vehicle_bodies/gate/damage_queue.py`:
//! the exe's bytes on the mid-mission capture):
//! - subscribe `0x520270`: the lowest clear bit of the mask, set; the handle is its complement, 0 for a full mask;
//! - post `0x406170` (SecuROM slot `[0x244FEA8]` → `0x4B6C01`, then `0x406179`);
//! - pop `0x526680` (slot `[0x245F870]` → `0x2469560`);
//! - unsubscribe `0x5202A0` (slot `[0x245F3BC]` → `0x5A0980`);
//! - the compactor `0x520F30` (slot `[0x245F880]` → `0x59DFE0`), which the pop and the unsubscribe call;
//! - the copy `0x4070C0` every move goes through: it leaves the destination's bytes `+0x16` / `+0x17` and bits
//!   6..31 of `+0x3C`, and copies the floats `+0x08`, `+0x24`..`+0x38` through the x87 (`fld` / `fstp` m32: a
//!   signalling NaN is quieted).
//!
//! The five subscribers retail registers (PROVEN by the handle words in the mid-mission and new-game captures, mask
//! `0x1F` in both): [`RETAIL_SUBSCRIBERS`].

/// The queue's capacity (`cmp eax, 0x400` at `0x40619A`): a post to a full queue is dropped (`jge 0x4061E7`).
pub const CAPACITY: usize = 0x400;

/// One slot's bytes.
pub type Slot = [u8; 64];

/// The queue's state, as the exe keeps it in its data section (zero at load).
#[derive(Clone)]
pub struct DamageQueue {
    /// `0x1194470`: every slot's bytes, those past the count included (a move leaves part of its destination).
    pub slots: Vec<Slot>,
    /// `0x11A4470`: each slot's subscribers still to read it.
    pub flags: Vec<u8>,
    /// `[0x1194448]`, compared signed (`jge` at `0x40619F`, `jle` at `0x59DFEC`).
    pub count: i32,
    /// `[0x119444C]`.
    pub mask: u8,
    /// `0x1194450[k]`: the slots waiting for subscriber `k`, compared signed (`jle` at `0x24695B7`).
    pub pending: [i32; 8],
    /// `[0x11A4870]`: set, a post and a pop do nothing (0 in every capture read).
    pub gate: bool,
}

impl Default for DamageQueue {
    fn default() -> Self {
        DamageQueue { slots: vec![[0; 64]; CAPACITY], flags: vec![0; CAPACITY], count: 0, mask: 0, pending: [0; 8], gate: false }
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

impl DamageQueue {
    /// Subscribe `0x520270`: the lowest bit clear in the mask is set and its complement answered; 0 when all eight are
    /// taken (`0x52028E`).
    pub fn subscribe(&mut self) -> u32 {
        for k in 0..8u32 {
            let bit = 1u8 << k;
            if self.mask & bit == 0 {
                self.mask |= bit;
                return !k;
            }
        }
        0
    }

    /// Post `0x406170`: nothing while the gate byte is set (`0x4B6C01`); with fewer than [`CAPACITY`] slots used, the
    /// message copied ([`copy_4070c0`]) into the slot at the count (`0x4061A1`–`0x4061AD`), its flag byte the mask
    /// (`0x4061BD`), the count + 1, and each subscriber of the mask's count + 1 (`0x4061D3`–`0x4061E5`); a full queue
    /// drops the message (`0x40619F`). Answers whether it went in.
    pub fn post(&mut self, message: &Slot) -> bool {
        if self.gate || self.count >= CAPACITY as i32 {
            return false;
        }
        let n = self.count as usize;
        copy_4070c0(&mut self.slots[n], message);
        self.flags[n] = self.mask;
        self.count += 1;
        for k in 0..8 {
            if self.mask >> k & 1 != 0 {
                self.pending[k] += 1;
            }
        }
        true
    }

    /// The compactor `0x59DFE0`: the slots whose flag byte is not 0 moved down in order (each through
    /// [`copy_4070c0`] with its flag byte, `0x59E005`–`0x59E029`; a slot already in place is not copied), and the
    /// count the slots kept.
    pub fn compact(&mut self) {
        let mut j = 0usize;
        for i in 0..self.count.max(0) as usize {
            if self.flags[i] != 0 {
                if j != i {
                    let src = self.slots[i];
                    copy_4070c0(&mut self.slots[j], &src);
                    self.flags[j] = self.flags[i];
                }
                j += 1;
            }
        }
        self.count = j as i32;
    }

    /// Pop `0x2469560` (args the buffer and the handle, `eax` the most slots, `ret 8`): 0 while the gate byte is set;
    /// 0 when the subscriber's count is not above 0 (`0x24695B7`). Else, in slot order while the buffer has room, each
    /// slot holding the subscriber's bit loses it and is copied ([`copy_4070c0`]) into the buffer's next slot; a slot
    /// whose flag byte that left 0 makes the compactor run after the walk (`0x2469650`). Then the subscriber's count
    /// less the slots copied, or 0 when none was (`0x2469672`–`0x246969D`). Answers the slots copied.
    ///
    /// A handle of 0 (no subscriber) would read the count at `0x1194450 − 4`, the mask's word: an error here.
    /// The walk's base (`esi`) is the answer of a SecuROM VM call (`0x24695E5`–`0x24695FE`); that it is the first
    /// slot, `0x1194470`, is INFERRED from the walk's indexing (the gate hooks the call with the compactor's base word
    /// `[0x2460138]`, `0x1194470` in the capture).
    pub fn pop(&mut self, handle: u32, buffer: &mut [Slot]) -> Result<usize, String> {
        if self.gate {
            return Ok(0);
        }
        let k = !handle;
        if k >= 8 {
            return Err(format!("the damage queue's pop 0x2469560 with handle 0x{handle:08X}, no subscriber's (its count would be read at 0x{:08X})", 0x0119_4450u32.wrapping_add(k.wrapping_mul(4))));
        }
        let k = k as usize;
        if self.pending[k] <= 0 {
            return Ok(0);
        }
        let bit = 1u8 << k;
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
                copy_4070c0(&mut buffer[out], &self.slots[i]);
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

    /// Unsubscribe `0x5A0980` (`edi` = the handle's word): a handle of 0 does nothing (`0x5A0984`). Else its bit
    /// leaves the mask (`0x5A0997`); when its count is not 0 (`0x5A09A5`), every slot's flag byte loses the bit
    /// (`0x5A09B4`), its count becomes 0, and the compactor runs when a flag byte was left 0 (the SecuROM call at
    /// `0x5A09EF`: `[0x245A820] − [0x4DC6B1] − 1` = `0x520F30`). The handle's word becomes 0 (`0x5A0A0F`).
    ///
    /// A handle no subscribe answers (its complement 8 or more) would read a count past `0x1194450[7]`: an error.
    pub fn unsubscribe(&mut self, handle: &mut u32) -> Result<(), String> {
        if *handle == 0 {
            return Ok(());
        }
        let k = !*handle;
        if k >= 8 {
            return Err(format!("the damage queue's unsubscribe 0x5A0980 with handle 0x{:08X}, no subscriber's (its count would be read at 0x{:08X})", *handle, 0x0119_4450u32.wrapping_add(k.wrapping_mul(4))));
        }
        let k = k as usize;
        let bit = 1u8 << k;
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
    /// The slots one pop of the reader asks for (`eax` before its `0x526680`).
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
}

impl Default for DamageQueueGame {
    fn default() -> Self {
        let mut queue = DamageQueue::default();
        let handles = RETAIL_SUBSCRIBERS.map(|_| queue.subscribe());
        DamageQueueGame { queue, handles, taken: [0; 5] }
    }
}

impl DamageQueueGame {
    /// Every subscriber's reader, in bit order, each popping its slots until a pop answers 0, as the readers loop.
    /// **LOG** for every subscriber whose reader is not ported (all five today, [`RETAIL_SUBSCRIBERS`]): each slot it
    /// pops is reported on one stderr line naming the subscriber, its reader, the stream that owns it and the slot's
    /// guid, amount, `+0x04` and `+0x0C` words and `+0x3C` bits, and nothing else follows from it. The queue itself
    /// drains as retail's does. The readers' places in the frame are not read; the port runs them after the Havok
    /// step's second pump (DEPARTURE, listed in the support inventory). Answers the slots each subscriber popped.
    pub fn drain_unported(&mut self) -> Result<[usize; 5], String> {
        let mut taken = [0usize; 5];
        for (i, s) in RETAIL_SUBSCRIBERS.iter().enumerate() {
            let mut buffer = vec![[0u8; 64]; s.per_pop];
            loop {
                let n = self.queue.pop(self.handles[i], &mut buffer)?;
                if n == 0 {
                    break;
                }
                for slot in &buffer[..n] {
                    eprintln!(
                        "[damage-queue] LOG: subscriber bit {} ({}, reader 0x{:06X}, {} stream, not ported) takes guid 0x{:08X} amount {} word4 0x{:08X} link {} bits 0x{:02X}",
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
                taken[i] += n;
            }
            self.taken[i] += taken[i];
        }
        Ok(taken)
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
                            let bit = 1u8 << (!h & 7);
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
        assert_eq!(g.drain_unported().unwrap_or_else(|e| panic!("{e}")), [3; 5]);
        assert_eq!((g.queue.count, g.queue.pending), (0, [0; 8]));
        // A full queue drops the newest, and draining empties it again.
        for _ in 0..CAPACITY + 1 {
            g.queue.post(&message("B"));
        }
        assert_eq!(g.queue.count, CAPACITY as i32);
        assert_eq!(g.queue.pending[3], CAPACITY as i32, "the 0x401st post was dropped");
        assert_eq!(g.drain_unported().unwrap_or_else(|e| panic!("{e}")), [CAPACITY; 5]);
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
}
