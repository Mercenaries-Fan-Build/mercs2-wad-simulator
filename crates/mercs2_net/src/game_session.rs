//! The game-session object (state at `+0xC`, send channels through `+0x40`) and the player-pose packing reached from
//! `0x707820` (exe `0x6D0000..0x6D1CB0`).
//!
//! The session object of `0x6D0150` has the game-session state at `+0xC` (1, 2 or 3: `0x6D06F0` switches on it), the player
//! count at `+0x10`, a pair of send channels behind `+0x40` (`+0x24` is the per-player channel, `+0x28` the primary one) and
//! a state machine at `+0x160` (the current state index, then one object per state, the state listener at `+0x404`).
//!
//! The pose record is the per-player replicated pose the packers fill: `+0..8` the packed position delta (`0x6D2DD0`),
//! `+8..+0xC` the packed velocity (`0x6D30F0`), `+0xC` flag bits, `+0x11..0x19` the packed zero delta of `0x6D1620`,
//! `+0x19/+0x1A/+0x1B` three angle bytes, `+0x1C` flag bits (u16). The functions here reach the two packers
//! ([`pack_position`], [`pack_velocity`]) through [`PoseHost`], whose [`PosePackers`] implementation runs them.

use mercs2_core::math::floor;

/// The size of one of the session's per-player records, two of which sit at session `+0x36D0` (`0x6CF9C0`); the record
/// `0x6D0000` copies. It is not the pose record of the packers.
pub const PLAYER_RECORD_LEN: usize = 0x74;

/// The offsets (words) of a [`PLAYER_RECORD_LEN`] record that `0x6D0000` moves as integers with `mov`; every other word
/// moves as an x87 `fld` / `fstp` of a single.
const PLAYER_RECORD_INT_WORDS: [usize; 8] = [0x00, 0x04, 0x14, 0x24, 0x34, 0x44, 0x54, 0x64];

/// A single through `fld m32` / `fstp m32`: a signalling NaN leaves quiet (the processor sets the top mantissa bit at the
/// load), every other value is unchanged.
pub(crate) fn x87_copy_f32(bits: u32) -> u32 {
    let is_nan = (bits & 0x7F80_0000) == 0x7F80_0000 && (bits & 0x007F_FFFF) != 0;
    if is_nan {
        bits | 0x0040_0000
    } else {
        bits
    }
}

/// `0x6D0000` (`eax` = destination, `ecx` = source): copies one per-player record of the session word by word, the integer
/// words (`+0`, `+4`, `+0x14`, `+0x24`, `+0x34`, `+0x44`, `+0x54`, `+0x64`) with `mov`, the other twenty-one with
/// `fld` / `fstp`.
pub fn copy_player_record(dst: &mut [u8; PLAYER_RECORD_LEN], src: &[u8; PLAYER_RECORD_LEN]) {
    for at in (0..PLAYER_RECORD_LEN).step_by(4) {
        let w = u32::from_le_bytes([src[at], src[at + 1], src[at + 2], src[at + 3]]);
        let w = if PLAYER_RECORD_INT_WORDS.contains(&at) { w } else { x87_copy_f32(w) };
        dst[at..at + 4].copy_from_slice(&w.to_le_bytes());
    }
}

/// One send channel of the session's `+0x40` pair, as the exe calls it through its vtable.
pub trait SessionChannel {
    /// Vtable slot `+4`: whether the channel can send.
    fn ready(&mut self) -> bool;
    /// Vtable slot `+8` (one pushed argument, popped by the callee): opens the channel for player `index`; false when it
    /// is refused.
    fn open(&mut self, index: i32) -> bool;
}

/// The pair `[session+0x40]` points to.
pub struct SessionLinks {
    /// `+0x24`: the per-player channel.
    pub per_player: Option<Box<dyn SessionChannel>>,
    /// `+0x28`: the primary channel.
    pub primary: Option<Box<dyn SessionChannel>>,
}

/// A state object of the session's state machine (`+0x164 + 4 * state`).
pub trait SessionState {
    /// Vtable slot `+0`, run when the machine enters the state.
    fn enter(&mut self);
    /// Vtable slot `+4`, run when the machine leaves the state.
    fn leave(&mut self);
}

/// The listener at `+0x404` of the state table; the exe passes it the table's address, the previous state and the new one.
pub trait StateListener {
    /// Vtable slot `+4`.
    fn changed(&mut self, from: i32, to: i32);
}

/// The state table at session `+0x160`: `current` (`-1` before the first state), the state objects, the listener.
pub struct StateMachine {
    /// `+0x160`.
    pub current: i32,
    /// `+0x164 + 4 * i`.
    pub states: Vec<Box<dyn SessionState>>,
    /// `+0x404`.
    pub listener: Option<Box<dyn StateListener>>,
}

/// The game-session object.
pub struct GameSession {
    /// `+0xC`.
    pub state: i32,
    /// `+0x10`.
    pub player_count: i32,
    /// `[+0x40]`.
    pub links: Option<SessionLinks>,
    /// `+0x160`.
    pub machine: StateMachine,
}

/// The state index `0x6D0810` moves the machine to.
pub const SESSION_STATE_3: usize = 3;

impl GameSession {
    /// `0x6D06F0` (`edx` = the session, `ecx` = `index`): whether the channel for player `index` is ready and opens,
    /// by the session state (`+0xC`): 1: `index` 0 and the primary channel ready and opened for 0; 2: `index` 0: primary
    /// ready and opened for 0, then per-player ready and opened for 0; `index` above 0 (below the player count): the
    /// per-player channel opened for `index`; 3: the per-player channel opened for `index` (any `index` below the player
    /// count, 0 included); any other state: false.
    pub fn slot_open(&mut self, index: i32) -> bool {
        let player_count = self.player_count;
        let (per_player, primary) = match self.links.as_mut() {
            Some(l) => (l.per_player.as_mut(), l.primary.as_mut()),
            None => (None, None),
        };
        let indexed = |per_player: Option<&mut Box<dyn SessionChannel>>| -> bool {
            if index < 0 || index >= player_count {
                return false;
            }
            match per_player {
                Some(p) => p.open(index),
                None => false,
            }
        };
        match self.state {
            1 => {
                if index != 0 {
                    return false;
                }
                match primary {
                    Some(p) => p.ready() && p.open(0),
                    None => false,
                }
            }
            2 => {
                if index != 0 {
                    return indexed(per_player);
                }
                let Some(p) = primary else { return false };
                if !p.ready() || !p.open(0) {
                    return false;
                }
                match per_player {
                    Some(q) => q.ready() && q.open(0),
                    None => false,
                }
            }
            3 => indexed(per_player),
            _ => false,
        }
    }

    /// `0x6D07B0` (`esi` = the session): the primary channel ready and opened for player 0.
    pub fn primary_open(&mut self) -> bool {
        match self.links.as_mut().and_then(|l| l.primary.as_mut()) {
            Some(p) => p.ready() && p.open(0),
            None => false,
        }
    }

    /// `0x6D0860` (`esi` = the session, one stacked argument): the per-player channel ready and opened for `index`.
    pub fn per_player_open(&mut self, index: i32) -> bool {
        match self.links.as_mut().and_then(|l| l.per_player.as_mut()) {
            Some(p) => p.ready() && p.open(index),
            None => false,
        }
    }

    /// `0x6D0810` (`eax` = the session): sets the state machine's current state to [`SESSION_STATE_3`]; when there was a
    /// state before (not `-1`) its object is left, the new state's object is entered, then the listener is told (previous
    /// state, 3).
    pub fn enter_state_3(&mut self) {
        let from = self.machine.current;
        self.machine.current = SESSION_STATE_3 as i32;
        if from != -1 {
            if let Some(s) = usize::try_from(from).ok().and_then(|i| self.machine.states.get_mut(i)) {
                s.leave();
            }
        }
        if let Some(s) = self.machine.states.get_mut(SESSION_STATE_3) {
            s.enter();
        }
        if from != -1 {
            if let Some(l) = self.machine.listener.as_mut() {
                l.changed(from, SESSION_STATE_3 as i32);
            }
        }
    }
}

/// `0x6D08B0` (`ecx` = `count`, `esi` = the array): sorts `items[..count]` by `key` from the largest down, a quicksort
/// that takes the middle element's key as the pivot and keeps its ranges on an explicit stack; returns the number of
/// swaps made. `count` of 1 or less sorts nothing and returns 0. The exe's items are pointers to records whose float at
/// `+8` is the key (the per-player relevance of `0x6CF080`).
pub fn sort_by_key_descending<T>(items: &mut [T], count: i32, key: impl Fn(&T) -> f32) -> i32 {
    if count <= 1 {
        return 0;
    }
    let mut swaps = 0i32;
    let mut ranges: Vec<(i32, i32)> = vec![(0, count - 1)];
    while let Some((lo, hi)) = ranges.pop() {
        let mut i = lo;
        let mut j = hi;
        if lo <= hi {
            let pivot = key(&items[((lo + hi) >> 1) as usize]);
            loop {
                while key(&items[i as usize]) > pivot {
                    i += 1;
                }
                while pivot > key(&items[j as usize]) {
                    j -= 1;
                }
                if i > j {
                    break;
                }
                items.swap(i as usize, j as usize);
                swaps += 1;
                i += 1;
                j -= 1;
                if i > j {
                    break;
                }
            }
        }
        if lo < j {
            ranges.push((lo, j));
        }
        if i < hi {
            ranges.push((i, hi));
        }
    }
    swaps
}

/// The length of a pose record up to and including the flag word at `+0x1C`.
pub const POSE_RECORD_LEN: usize = 0x1E;

/// A pose record: the bytes `0x6D0B60`, `0x6D1620`, `0x6D1070` and `0x6D1CB0` touch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PoseRecord {
    pub bytes: [u8; POSE_RECORD_LEN],
}

/// The range each axis of a packed value is taken in: what a caller of the packers loads into `xmm1..xmm4` (x),
/// `xmm5`/`xmm2` (y) and `xmm7`/`xmm3` (z), lower ends in `lo`, upper ends in `hi`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PackRange {
    pub lo: [f32; 3],
    pub hi: [f32; 3],
}

/// The range edge `0x6D09E0` and `0x6D0B60` test and pack against: -500 (`0xBEAC34`) and 500 (`0xD2D820`).
pub const POSE_POSITION_LIMIT: f32 = 500.0;

/// The range `0x6D09E0`, `0x6D0B60` and `0x6D1620` give [`pack_position`].
pub const POSE_POSITION_RANGE: PackRange =
    PackRange { lo: [-POSE_POSITION_LIMIT; 3], hi: [POSE_POSITION_LIMIT; 3] };

/// The range `0x6D0AD0` and `0x6D0B60` give [`pack_velocity`]: -50 (`0xBEAC30`), -100 (`0xBEAAE8`) and 50 (`0xB984AC`).
pub const POSE_VELOCITY_RANGE: PackRange = PackRange { lo: [-50.0, -100.0, -50.0], hi: [50.0; 3] };

/// One axis of both packers: the value's place in its range as a fraction clamped to `0..1` (a NaN passes), times
/// `scale`, floored (`0x407840`) and converted to a 64-bit integer with truncation (a NaN gives the processor's integer
/// indefinite, `0x8000000000000000`).
fn pack_axis(value: f32, lo: f32, hi: f32, scale: f32) -> u64 {
    let fraction = ((value - lo) / (hi - lo)).clamp(0.0, 1.0);
    let floored = floor(f64::from(fraction * scale));
    if floored.is_nan() {
        i64::MIN as u64
    } else {
        floored as i64 as u64
    }
}

/// `0x6D2DD0` (`eax` = the three floats, `esi` = the destination, the range in [`PackRange`]'s registers): each axis
/// times 65535 (`0xBEA9BC`), packed as `x << 32 | y << 16 | z` in eight bytes (the integers are ORed in as they are, so
/// a NaN z sets bit 63 and a NaN x or y is shifted out).
pub fn pack_position(v: [f32; 3], range: PackRange) -> u64 {
    let axis = |i: usize| pack_axis(v[i], range.lo[i], range.hi[i], 65535.0);
    (((axis(0) << 16) | axis(1)) << 16) | axis(2)
}

/// `0x6D30F0` (`eax` = the three floats, one stacked destination, the range in [`PackRange`]'s registers): x and z times
/// 1023 (`0xB9C36C`), y times 4095 (`0xBEAC20`), the low 32 bits of each packed as `x << 22 | y << 10 | z` in four bytes.
pub fn pack_velocity(v: [f32; 3], range: PackRange) -> u32 {
    let axis = |i: usize, scale: f32| pack_axis(v[i], range.lo[i], range.hi[i], scale) as u32;
    (((axis(0, 1023.0) << 12) | axis(1, 4095.0)) << 10) | axis(2, 1023.0)
}

/// The two packer calls the pose functions make, with the ranges their call sites load.
pub trait PoseHost {
    /// [`pack_position`] over [`POSE_POSITION_RANGE`] into `dest[..8]`.
    fn pack_position(&mut self, delta: [f32; 3], dest: &mut [u8]) {
        dest[..8].copy_from_slice(&pack_position(delta, POSE_POSITION_RANGE).to_le_bytes());
    }
    /// [`pack_velocity`] over [`POSE_VELOCITY_RANGE`] into `dest[..4]`.
    fn pack_velocity(&mut self, v: [f32; 3], dest: &mut [u8]) {
        dest[..4].copy_from_slice(&pack_velocity(v, POSE_VELOCITY_RANGE).to_le_bytes());
    }
}

/// The host that runs the packers.
pub struct PosePackers;

impl PoseHost for PosePackers {}

/// `0x6D09E0` (`eax` = `a`, `ecx` = `b`, `esi` = `dest`): the offset `a - b` per axis; false when any axis lies outside
/// -500..500 (a NaN passes: the exe tests `-500 > d` and `d > 500` with `comiss`); otherwise packs the offset into `dest`
/// through [`PoseHost::pack_position`] and returns true.
pub fn pose_position_pack(host: &mut dyn PoseHost, a: &[f32; 3], b: &[f32; 3], dest: &mut [u8]) -> bool {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    for v in d {
        if -POSE_POSITION_LIMIT > v || v > POSE_POSITION_LIMIT {
            return false;
        }
    }
    host.pack_position(d, dest);
    true
}

/// `0x6D0AD0` (`eax` = `dest`, one stacked pointer to the three floats `v`): packs `v` through
/// [`PoseHost::pack_velocity`].
pub fn pose_velocity_pack(host: &mut dyn PoseHost, v: &[f32; 3], dest: &mut [u8]) {
    host.pack_velocity(*v, dest);
}

/// `0x6D0B60` (`eax` = the record): packs a zero position into `+0` and a zero velocity into `+8`, then sets bit 0 of
/// the flag byte at `+0xC` and keeps bits 0 and 7 only (`(b & 0x81) | 1`).
pub fn pose_reset(host: &mut dyn PoseHost, rec: &mut PoseRecord) {
    host.pack_position([0.0; 3], &mut rec.bytes[0..8]);
    host.pack_velocity([0.0; 3], &mut rec.bytes[8..]);
    rec.bytes[0xC] = (rec.bytes[0xC] & 0x81) | 1;
}

/// What `0x6D1070` reads of the object in `eax`: the byte `+4` and the word `+0x84`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoseSource {
    pub byte4: u8,
    pub word84: u32,
}

/// What `0x6D1070` reads of the actor its row names: the word `+0x1E0`, the bytes `+0x224` and `+0x2F4`, and the float
/// `+0x17C`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActorState {
    pub word1e0: u32,
    pub byte224: u8,
    pub byte2f4: u8,
    pub float17c: f32,
}

/// What `0x6D1070` calls besides the packers, one method per callee at the callee's address.
pub trait PoseActorHost: PoseHost {
    /// `0x5857E0` on the pool `0x17BF9C8`: the u16 `+0x3C` of the handle's row, `None` without one.
    fn row_17bf9c8(&mut self, handle: u32) -> Option<u16>;
    /// `0x5857E0` on the pool `0x17BF888`: the word `+0` of the handle's row (the actor, 0 for none), `None` without a row.
    fn row_17bf888(&mut self, handle: u32) -> Option<u32>;
    /// The actor's vtable slot `+0xE0`: its kind.
    fn actor_kind(&mut self, actor: u32) -> i32;
    /// The fields of the actor [`ActorState`] names.
    fn actor_state(&mut self, actor: u32) -> ActorState;
    /// The actor's vtable slot `+0x3C`: its position.
    fn actor_position(&mut self, actor: u32) -> [f32; 3];
    /// The actor's vtable slot `+0x4C`: its velocity.
    fn actor_velocity(&mut self, actor: u32) -> [f32; 3];
    /// The fields of the actor [`ActorMotion`] names, which `0x6D1CB0` reads.
    fn actor_motion(&mut self, actor: u32) -> ActorMotion;
    /// `0x6CD880` (`edi` = the handle): whether it is a player's character.
    fn is_player_character_6cd880(&mut self, handle: u32) -> bool;
    /// `0x665AF0` (`edi` = the handle, `esi` = the transform out): the handle's position, `None` when it answers false.
    fn position_665af0(&mut self, handle: u32) -> Option<[f32; 3]>;
    /// `0x423DC0` (`eax` = the handle, `esi` = the table `0xDF9990`): the word `+4` of the row the table names for the
    /// handle, `None` when the table's word is 0.
    fn name_hash_423dc0(&mut self, handle: u32) -> Option<u32>;
}

/// `0xBBC7EC`: the value the actor's float `+0x17C` has to exceed for its velocity to be packed.
pub const POSE_VELOCITY_THRESHOLD: f32 = 0.25;

/// The bits of the flag byte `+0xC` a handle's name hash sets: the hash, the bits cleared first and the bits set.
const POSE_NAME_FLAGS: [(u32, u8, u8); 8] = [
    (0x3536_5D24, 0x40, 0x38),
    (0x1E5B_33F7, 0x50, 0x28),
    (0x4039_91E8, 0x20, 0x58),
    (0x42C9_6259, 0x00, 0x78),
    (0x67EA_AA1B, 0x30, 0x48),
    (0xB983_2CE2, 0x10, 0x68),
    (0xC888_6020, 0x70, 0x08),
    (0xFC8D_859D, 0x60, 0x18),
];

/// `0x6D1070` (`eax` = `source`, `ecx` = `handle`, `ret 8`: the record and a player index, of which `anchor` is the index's
/// three floats at `0x179C800`): fills the pose record. After [`pose_reset`], a `source` with bit 4 of `+0x84` and bit 5 or
/// 7 of `+4` ends there. Bit 1 of the flag byte `+0xC` takes bit 7 of the `0x17BF9C8` row's `+0x3C`. An actor of kind 1
/// sets bit 0 when any of its three flags is set (and nothing more is written), else gives its position, sets bit 2 when its
/// float `+0x17C` exceeds [`POSE_VELOCITY_THRESHOLD`] and then has its velocity packed into `+8`. Without such an actor a
/// player's character gives the position `0x665AF0` answers (false here when it answers false) and clears bit 0; any other
/// handle sets bit 0. The position less `anchor` is packed into `+0` (out of range sets bit 0), and the handle's name hash
/// sets bits 3..6 of the flag byte. Returns false only when `0x665AF0` does.
pub fn pose_from_handle(
    host: &mut dyn PoseActorHost,
    record: &mut PoseRecord,
    source: PoseSource,
    handle: u32,
    anchor: &[f32; 3],
) -> bool {
    pose_reset(host, record);
    if source.word84 & 0x10 != 0 && source.byte4 & 0xA0 != 0 {
        return true;
    }
    if let Some(word) = host.row_17bf9c8(handle) {
        let bit = ((word >> 7) as u8 & 1) << 1;
        record.bytes[0xC] = (record.bytes[0xC] & !2) | bit;
    }
    let mut actor = None;
    if let Some(a) = host.row_17bf888(handle) {
        if a != 0 && host.actor_kind(a) == 1 {
            actor = Some(a);
        }
    }
    let position = if let Some(a) = actor {
        let state = host.actor_state(a);
        let flagged = state.word1e0 != 0 || state.byte224 != 0 || state.byte2f4 != 0;
        record.bytes[0xC] = (record.bytes[0xC] & !1) | u8::from(flagged);
        if flagged {
            return true;
        }
        let position = host.actor_position(a);
        let fast = state.float17c > POSE_VELOCITY_THRESHOLD;
        record.bytes[0xC] = (record.bytes[0xC] & !4) | (u8::from(fast) << 2);
        if fast {
            let velocity = host.actor_velocity(a);
            pose_velocity_pack(host, &velocity, &mut record.bytes[8..]);
        }
        position
    } else {
        if !host.is_player_character_6cd880(handle) {
            record.bytes[0xC] |= 1;
            return true;
        }
        let Some(position) = host.position_665af0(handle) else {
            return false;
        };
        record.bytes[0xC] &= !1;
        position
    };
    let delta_ok = pose_position_pack(host, &position, anchor, &mut record.bytes[0..8]);
    if !delta_ok {
        record.bytes[0xC] |= 1;
        return true;
    }
    if let Some(hash) = host.name_hash_423dc0(handle) {
        if let Some(&(_, clear, set)) = POSE_NAME_FLAGS.iter().find(|(h, _, _)| *h == hash) {
            record.bytes[0xC] = (record.bytes[0xC] & !clear) | set;
        }
    }
    true
}

/// `0x6D3800` (`xmm0` = `value`, `xmm1` = `lo`, `xmm2` = `hi`, one stacked destination byte, `ret 4`): the offset of `value`
/// in `lo..hi` as a fraction of the range, clamped to `0..1` (a NaN passes the clamp), times 255 (`0xBEA9C0`), floored and
/// converted with truncation; the low byte (0 for a NaN).
pub fn pack_fraction_byte(value: f32, lo: f32, hi: f32) -> u8 {
    let fraction = ((value - lo) / (hi - lo)).clamp(0.0, 1.0);
    floor(f64::from(fraction * 255.0)) as i32 as u8
}

/// The floats `0x6D1CB0` reads of an actor: `+0x140`, `+0x148`, `+0x14C` and `+0x154`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActorMotion {
    pub float140: f32,
    pub float148: f32,
    pub float14c: f32,
    pub float154: f32,
}

/// The row of pool `0x17BEC08` `0x6D1CB0` reads: a position at `+0` and the byte `+0x26`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SeatRow {
    pub position: [f32; 3],
    pub byte26: u8,
}

/// What `0x6D1CB0` calls besides [`PoseActorHost`]'s callees, one method per callee at the callee's address. The names say
/// only how the answer is used: the callees are not read.
pub trait PoseSeatHost: PoseActorHost {
    /// The row `0x423DC0` names for the handle (`esi` = the table `0xDF9990`): `None` when the table's word is 0, else
    /// whether the object at its `+0x1C` exists and has a non-zero byte `+0x1C`.
    fn row_flag_423dc0(&mut self, handle: u32) -> Option<bool>;
    /// `0x4E0BD0` (`eax` = the handle).
    fn call_4e0bd0(&mut self, handle: u32) -> u32;
    /// `0x58FCC0` (`ecx` = the handle, `edi` = the global `[0x1175E54]`, which the host reads itself).
    fn call_58fcc0(&mut self, handle: u32) -> u32;
    /// `0x649440(second)` (`eax` = `0xDF7D88`, `ecx` = `first`): the words `+0` and `+4` of the row found, `None` without
    /// one.
    fn row_649440(&mut self, first: u32, second: u32) -> Option<(u32, u32)>;
    /// `0x42BF80` (`eax` = the word, `edi` = `0xDF8188`).
    fn call_42bf80(&mut self, word: u32) -> u32;
    /// `0x527500` (`esi` = the handle).
    fn call_527500(&mut self, handle: u32) -> u32;
    /// `0x538E40(word)` (`eax` = `0xDF9110`, `edi` = `key`): the table's entries are compared with `key`, the word `+0`
    /// of the [`row_649440`](PoseSeatHost::row_649440) row.
    fn call_538e40(&mut self, word: u32, key: u32) -> u32;
    /// `0x6D2CF0(second)` (`eax` = `first`, cdecl): an index, -1 for none.
    fn index_6d2cf0(&mut self, first: u32, second: u32) -> i32;
    /// `0x5857E0` on the pool `0x17BEC08`.
    fn row_17bec08(&mut self, handle: u32) -> Option<SeatRow>;
    /// `0x6886A0(hash)` (`eax` = the handle, `edi` = a matrix out): the matrix's translation row (`+0x30`), `None` when it
    /// answers false.
    fn translation_6886a0(&mut self, handle: u32, hash: u32) -> Option<[f32; 3]>;
    /// `0x6D26E0(record)` (`eax` = the handle).
    fn call_6d26e0(&mut self, handle: u32, record: &mut PoseRecord) -> bool;
}

/// MSVCR80 `__libm_sse2_atan2` through `0xA74B6C` (both operands widened from singles, the result narrowed): a NaN operand
/// gives that NaN quieted, `y`'s first (the rule `mercs2_ai::avoidance` reads from the exe's vectors).
fn atan2_a74b6c(y: f32, x: f32) -> f32 {
    if y.is_nan() {
        return f32::from_bits(y.to_bits() | 0x0040_0000);
    }
    if x.is_nan() {
        return f32::from_bits(x.to_bits() | 0x0040_0000);
    }
    f64::from(y).atan2(f64::from(x)) as f32
}

/// The length of the two values as `0x6D1CB0` takes it: squares and sum in singles, the x87 root of `0x401740`.
fn length2(a: f32, b: f32) -> f32 {
    f64::from(a * a + b * b).sqrt() as f32
}

/// The range `0x6D1CB0` packs headings in: `0xBEACDC` = -pi, `0xB9285C` = pi.
const HEADING_RANGE: (f32, f32) = (-std::f32::consts::PI, std::f32::consts::PI);
/// `0xBEB6AC` = -pi/4, `0xBEACD8` = pi/4.
const PITCH_RANGE: (f32, f32) = (-std::f32::consts::FRAC_PI_4, std::f32::consts::FRAC_PI_4);
/// `0xB929D8`: the speed above which the direction byte `+0x11` is written.
const MOTION_THRESHOLD: f32 = 0.001;

fn record_word(record: &PoseRecord) -> u16 {
    u16::from_le_bytes([record.bytes[0x1C], record.bytes[0x1D]])
}

fn set_record_word(record: &mut PoseRecord, word: u16) {
    record.bytes[0x1C..0x1E].copy_from_slice(&word.to_le_bytes());
}

/// `0x6D1CB0` (`ret 0x10`: the record, the player index whose three floats at `0x179C800` are `anchor`, the handle, and the
/// object `0x6D1070` reads, `source`; `server` is the byte `[0xDFBD77]`): [`pose_defaults`]; with `server` set nothing
/// more; else [`pose_from_handle`] (false ends here). With bit 0 of the flag byte clear an actor of kind 1 gives the bytes
/// `+0x1B` (its heading), `+0x12` (the length of its `+0x140`/`+0x148`) and `+0x11` (that pair's direction), and the word
/// `+0x1C` takes two bits of the `0x17BF9C8` row. With bit 0 set the handle's seat is looked up, giving the word's bits
/// `6..10` and the packed offset at `+0x11`. The row of pool `0x17BEC08` for the object found then gives bit 2 of the word
/// and, with the flag bit clear, the two angle bytes `+0x19`, `+0x1A` toward it. A set flag bit ends with `0x6D26E0`,
/// whose false is the answer.
pub fn pose_for_handle(
    host: &mut dyn PoseSeatHost,
    record: &mut PoseRecord,
    server: bool,
    anchor: &[f32; 3],
    handle: u32,
    source: PoseSource,
) -> bool {
    pose_defaults(host, record);
    if server {
        return true;
    }
    if !pose_from_handle(host, record, source, handle, anchor) {
        return false;
    }
    let found = if record.bytes[0xC] & 1 == 0 {
        Some(pose_actor_motion(host, record, handle))
    } else {
        pose_seat(host, record, handle, anchor)
    };
    if let Some(object) = found {
        pose_toward_row(host, record, handle, object);
    }
    if record.bytes[0xC] & 1 != 0 && !host.call_6d26e0(handle, record) {
        return false;
    }
    true
}

/// The half of `0x6D1CB0` with flag bit 0 clear; answers the object `0x527500` gives.
fn pose_actor_motion(host: &mut dyn PoseSeatHost, record: &mut PoseRecord, handle: u32) -> u32 {
    if let Some(word) = host.row_17bf9c8(handle) {
        let flags = (record_word(record) & 0xFFFC) | u16::from(word as u8 & 3);
        set_record_word(record, flags);
    }
    let actor = match host.row_17bf888(handle) {
        Some(a) if a != 0 && host.actor_kind(a) == 1 => Some(a),
        _ => None,
    };
    if let Some(a) = actor {
        let motion = host.actor_motion(a);
        let heading = if motion.float14c != 0.0 || motion.float154 != 0.0 {
            atan2_a74b6c(motion.float154, motion.float14c)
        } else {
            0.0
        };
        record.bytes[0x1B] = pack_fraction_byte(heading, HEADING_RANGE.0, HEADING_RANGE.1);
        let (mut x, mut z) = (motion.float140, motion.float148);
        if host.row_flag_423dc0(handle) == Some(false) {
            (x, z) = (0.0, 0.0);
        }
        let length = length2(z, x);
        record.bytes[0x12] = pack_fraction_byte(length, 0.0, 1.0);
        if length > MOTION_THRESHOLD {
            let direction = if x != 0.0 || z != 0.0 { atan2_a74b6c(z, x) } else { 0.0 };
            record.bytes[0x11] = pack_fraction_byte(direction, HEADING_RANGE.0, HEADING_RANGE.1);
        }
    }
    host.call_527500(handle)
}

/// The half of `0x6D1CB0` with flag bit 0 set; answers the object whose pool row is read next, `None` when the exe skips
/// that.
fn pose_seat(host: &mut dyn PoseSeatHost, record: &mut PoseRecord, handle: u32, anchor: &[f32; 3]) -> Option<u32> {
    let flags = record_word(record) & 0xFFBF;
    set_record_word(record, flags);
    let first = host.call_4e0bd0(handle);
    if first == 0 {
        return None;
    }
    let second = host.call_58fcc0(handle);
    if second == 0 {
        return None;
    }
    let (word0, hash) = host.row_649440(second, first)?;
    let looked_up = host.call_42bf80(first);
    let object = if hash == 0x05AB_1098 {
        host.call_527500(handle)
    } else if word0 != 0 {
        host.call_538e40(looked_up, word0)
    } else {
        0
    };
    let index = host.index_6d2cf0(first, second);
    if index != -1 {
        let old = record_word(record);
        let merged = (((index << 7) as u16 ^ old) & 0x380) ^ old;
        set_record_word(record, merged | 0x40);
        if let Some(row) = host.row_17bec08(object) {
            pose_position_pack(host, &row.position, anchor, &mut record.bytes[0x11..]);
        }
    }
    Some(object)
}

/// The end of `0x6D1CB0`: what the pool `0x17BEC08` row of `object` adds to the record.
fn pose_toward_row(host: &mut dyn PoseSeatHost, record: &mut PoseRecord, handle: u32, object: u32) {
    if object == 0 {
        return;
    }
    let Some(row) = host.row_17bec08(object) else {
        return;
    };
    let bit = u16::from((row.byte26 >> 4) & 1) << 2;
    if record.bytes[0xC] & 1 != 0 {
        let flags = (record_word(record) & 0xFFFB) | bit;
        set_record_word(record, flags);
        return;
    }
    let Some(at) = host.translation_6886a0(handle, 0xBA8C_A3A8) else {
        return;
    };
    let flags = (record_word(record) & 0xFFFB) | bit;
    set_record_word(record, flags);
    if flags & 4 == 0 {
        return;
    }
    let d = [row.position[0] - at[0], row.position[1] - at[1], row.position[2] - at[2]];
    let heading = if d[0] != 0.0 || d[2] != 0.0 { atan2_a74b6c(d[2], d[0]) } else { 0.0 };
    let level = length2(d[0], d[2]);
    let pitch = if level != 0.0 || d[1] != 0.0 { atan2_a74b6c(d[1], level) } else { 0.0 };
    record.bytes[0x19] = pack_fraction_byte(heading, HEADING_RANGE.0, HEADING_RANGE.1);
    record.bytes[0x1A] = pack_fraction_byte(pitch, PITCH_RANGE.0, PITCH_RANGE.1);
}

/// `0x6D1620` (`eax` = the record): [`pose_reset`], clears the low four bits of the u16 at `+0x1C`, writes the byte
/// `trunc(floor(127.5))` (`0x7F`; `floor` = `0x407840`, `fistp` with the truncating control word) to `+0x19`, `+0x1A` and
/// `+0x1B`, and packs a zero position into `+0x11`.
pub fn pose_defaults(host: &mut dyn PoseHost, rec: &mut PoseRecord) {
    pose_reset(host, rec);
    let flags = u16::from_le_bytes([rec.bytes[0x1C], rec.bytes[0x1D]]) & 0xFFF0;
    rec.bytes[0x1C..0x1E].copy_from_slice(&flags.to_le_bytes());
    let angle = floor(f64::from(127.5f32)) as i32 as u8;
    rec.bytes[0x1B] = angle;
    rec.bytes[0x19] = angle;
    rec.bytes[0x1A] = angle;
    host.pack_position([0.0; 3], &mut rec.bytes[0x11..0x19]);
}
