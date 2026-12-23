//! What a person gives others to see and to hear, and how often they look at him: the exe's stimulus records (0x98 bytes,
//! allocated at `0x589000`, brought up to date at `0x58B880`) and the four lists they are kept in (`0x17B6FB8`, `0x588ED0`). Its
//! own file, as it belongs to whoever is seen and not to a mind.
//!
//! The same system says who is to blame for a hit ([`Store::blame`], `0x589A50`): one of the `Suspect` container's guids,
//! by what each of them lately did and where each stands.

use std::collections::BTreeMap;
use std::sync::Once;

use mercs2_core::d3dx::neg_zero_minus;

use crate::search::ObjectBox;

/// Logs the line the first time this place is reached, and never again.
macro_rules! log_once {
    ($($line:tt)*) => {{
        static ONCE: Once = Once::new();
        ONCE.call_once(|| println!($($line)*));
    }};
}

/// `StimulusModifier` (PC container `0x17BD358`, 24 bytes): shares of the two distances of `Stimulus`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Modifier {
    /// `+0x00`, `+0x04`, `+0x08`: heard while he runs, stands still, and is not upright.
    heard: [f32; 3],
    /// `+0x0C`, `+0x10`, `+0x14`: the same, seen.
    seen: [f32; 3],
}

impl Modifier {
    /// The record from its 24 stored bytes.
    pub fn from_le(b: &[u8; 24]) -> Modifier {
        let w = |i: usize| f32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        Modifier { heard: [w(0), w(4), w(8)], seen: [w(12), w(16), w(20)] }
    }

    /// `0x58BAD7`..`0x58BB86`: from how far he is seen and heard. `gait` is `RTHuman +0x3C` bits 2 to 4; nobody's share
    /// changes when he walks (1). Not upright (his body's `+0x414` is not 0) comes on top.
    fn apply(&self, [mut seen, mut heard]: [f32; 2], gait: u8, upright: bool) -> [f32; 2] {
        let mut share = |i: usize| (seen, heard) = (seen * self.seen[i], heard * self.heard[i]);
        match gait {
            0 => share(1),
            2..=4 => share(0),
            _ => {}
        }
        if !upright {
            share(2);
        }
        [seen, heard]
    }
}

/// Someone as he is this step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shows {
    pub guid: u32,
    /// `Stimulus` `+0x00`, `+0x04`
    pub sight: [f32; 2],
    pub modifier: Option<Modifier>,
    pub gait: u8,
    pub upright: bool,
    /// The square of his speed.
    pub speed: f32,
    /// He is a player's (flags `+4` bit 6), or dead (flags `+0` bit 5).
    pub player: bool,
    pub dead: bool,
    /// He has a weapon in his hands (flags `+0` bit 28, `0x58C28E`).
    pub armed: bool,
}

/// Faster than these (the squares) he is in the list looked at more often (`0xB9C5D4`, `0xBEAE70`).
const MOVES: f32 = 2.25;
const RACES: f32 = 81.0;
/// So long someone new is looked at often (`0xB9B688`).
const NEW_FOR: f32 = 0.3;
/// How long until each list is looked through again (`0x573F95`..`0x573FC2`).
const EVERY: [f32; 4] = [0.0, 0.09, 1.8, 8.0];

impl Shows {
    /// `0x588ED0`: the list he belongs in.
    fn list(&self, age: f32) -> usize {
        if self.player || self.dead {
            return 0;
        }
        let list = match self.speed {
            s if s > RACES => 1,
            s if s > MOVES => 2,
            _ => 3,
        };
        let list = if self.armed && list > 1 { list - 1 } else { list };
        if age < NEW_FOR { list.min(1) } else { list }
    }
}

/// The record of one person.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stimulus {
    /// `+0x58`, `+0x5C`: from how far he is seen and heard.
    pub seen: f32,
    pub heard: f32,
    /// `+0x54`: his list.
    pub list: usize,
    /// `+0x60`
    age: f32,
    /// `+0x78`: until he is brought up to date.
    next: f32,
}

/// Everybody's.
#[derive(Clone, Debug, Default)]
pub struct Stimuli(BTreeMap<u32, Stimulus>);

impl Stimuli {
    /// `0x589310`: the records age, and those that are due follow their person: half a second to a second on the first list,
    /// up to 2.5 s on the last. A new one is made for who has none, and one nobody belongs to goes.
    pub fn tick(&mut self, people: &[Shows], dt: f32, unit: &mut dyn FnMut() -> f32) {
        self.0.retain(|guid, _| people.iter().any(|p| p.guid == *guid));
        for p in people {
            let s = self.0.entry(p.guid).or_insert(Stimulus { seen: 0.0, heard: 0.0, list: 0, age: -dt, next: 0.0 });
            s.age += dt;
            s.next -= dt;
            if s.next > 0.0 {
                continue;
            }
            [s.seen, s.heard] = p.modifier.map_or(p.sight, |m| m.apply(p.sight, p.gait, p.upright));
            s.list = p.list(s.age);
            s.next = (s.list as f32 + unit() + 1.0) * 0.5;
        }
    }

    pub fn of(&self, guid: u32) -> Option<&Stimulus> {
        self.0.get(&guid)
    }
}

/// `inner + 0xC48`: how long ago an agent looked through each of the lists (`0x573FC8`). His target he looks at in every
/// think (`0x573E86`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Looks([f32; 4]);

impl Looks {
    /// The lists he looks through in this think.
    pub fn due(&mut self, dt: f32) -> [bool; 4] {
        std::array::from_fn(|i| {
            self.0[i] += dt;
            let due = self.0[i] > EVERY[i];
            if due {
                self.0[i] = 0.0;
            }
            due
        })
    }
}

/// `0x822D40`: whether any of three floats is an infinity or a NaN (its exponent bits are all ones).
pub fn any_non_finite(v: &[f32; 3]) -> bool {
    v.iter().any(|x| x.to_bits() & 0x7F80_0000 == 0x7F80_0000)
}

/// The object at `[0x1175E4C]` (16 bytes) that `0x5F96B0` builds through the thunk `0x588980`: the pool of ids the stimulus
/// records are numbered from. 4096 entries of 2 bytes, each holding the index after its own; a record's id is `base` plus
/// the index taken from `first` (`0x589060`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdPool {
    /// `+0x00`: the entries, entry `i` holds `i + 1`.
    pub next: Vec<u16>,
    /// `+0x04`: `0xFFFFF000`, the id of index 0.
    pub base: i32,
    /// `+0x08`: the first free index.
    pub first: u32,
    /// `+0x0C`: the last free index.
    pub last: u32,
}

impl IdPool {
    /// `0x5F96B0`: 4096 entries, entry `i` holding `i + 1`; `base` -0x1000, `first` 0, `last` 0xFFF.
    pub fn new() -> IdPool {
        IdPool { next: (1..=0x1000u16).collect(), base: -0x1000, first: 0, last: 0xFFF }
    }
}

impl Default for IdPool {
    fn default() -> IdPool {
        IdPool::new()
    }
}

/// What `0x58B540` makes for each of its seven slots `[0xED9C60 + 4 * i]`, and the function that makes it.
const QUEUE_MAKERS: [u32; 7] = [0x4B2370, 0x4B6C50, 0x520270, 0x4F4190, 0x4066C0, 0x58C720, 0x58C8E0];
/// What `0x58B5D0` (its body at `0x246E940`) calls for each slot that is set, in this order: slot, function.
const QUEUE_DROPS: [(usize, u32); 7] =
    [(2, 0x5202A0), (1, 0x4B6C80), (0, 0x4B23A0), (3, 0x4F41D0), (4, 0x406700), (5, 0x58C750), (6, 0x58C910)];

/// The globals `0x58B410`, `0x58B450`, `0x58B4F0` and `0x58B5D0` work on: the system's switch, its id pool and the seven
/// handles `0x58B540` fills.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StimulusSystem {
    /// `[0x1175DD7]`: the system is running (set by the code that starts the world's AI, not here).
    pub running: bool,
    /// `[0x1175E48]`: how many stimulus records exist.
    pub records: i32,
    /// `[0x1175E4C]`: the id pool, or none.
    pub pool: Option<IdPool>,
    /// `[0xED9C60]`, `[0xED9C64]` .. `[0xED9C78]`: the seven objects `0x58B540` makes, 0 where none.
    pub queues: [u32; 7],
    /// `[0x1175E50]`: `0x58B540` has run and `0x58B5D0` has not.
    pub ready: bool,
}

impl StimulusSystem {
    /// `0x58B410`: makes the id pool when there is none, then `0x58B540`: each of the seven objects that is not there is
    /// made. The seven makers are not ported: each is logged and its slot stays 0. `[0x1175E50]` is set as the exe does.
    pub fn start(&mut self) {
        if self.pool.is_none() {
            self.pool = Some(IdPool::new());
        }
        static MAKERS: Once = Once::new();
        MAKERS.call_once(|| {
            for (i, maker) in QUEUE_MAKERS.iter().enumerate() {
                if self.queues[i] == 0 {
                    println!("[unported] 0x{maker:08X} makes the stimulus system's object for slot 0x{:08X}", 0xED9C60 + 4 * i);
                }
            }
        });
        self.ready = true;
    }

    /// `0x58B5D0`: every one of the seven objects that is set is let go (the seven functions are not ported: each is logged),
    /// every slot becomes 0, and `ready` is cleared.
    pub fn release(&mut self) {
        for (slot, drop_fn) in QUEUE_DROPS {
            if self.queues[slot] != 0 {
                log_once!("[unported] 0x{drop_fn:08X} and its like let go of the stimulus system's objects");
            }
        }
        self.queues = [0; 7];
        self.ready = false;
    }

    /// `0x58B450`: `0x58B5D0`, then the id pool is freed.
    pub fn stop(&mut self) {
        self.release();
        self.pool = None;
    }

    /// `0x58B4F0` (the body at `0x4F1700`): while running, with records left `0x58B340` goes first (not ported, logged),
    /// then `0x58B5D0`, the pool is freed, and the system stops running.
    pub fn shutdown(&mut self) {
        if !self.running {
            return;
        }
        if self.records > 0 {
            log_once!("[unported] 0x0058B340 clears the {} stimulus records", self.records);
        }
        self.stop();
        self.running = false;
    }
}

/// The audio listener at `[0x1175E3C]`, as `0x58AF00` asks it.
pub trait Listener {
    /// The virtual method at vtable `+0x4C`: where it is.
    fn position(&self) -> [f32; 3];
    /// `0x433EB0`: its box in its own frame, minimum then maximum.
    fn local_box(&self) -> [f32; 6];
}

/// The fields of a stimulus record `0x58AF00` reads and writes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Emitter {
    /// `+0x44`: whose record it is.
    pub owner: u32,
    /// `+0x28`, `+0x2C`, `+0x30`: where it sounds from.
    pub at: [f32; 3],
    /// `+0x68`, `+0x6C`, `+0x70`: the middle of the listener's box.
    pub centre: [f32; 3],
    /// `+0x74`: the middle has been taken.
    pub centred: bool,
}

/// `[0x11766F0]`, `+4`, `+8`: the position used when the listener's is not finite.
const NO_POSITION: [f32; 3] = [0.0; 3];

/// `0x58AF00`: where a stimulus record sounds from, into `at`. With a listener (`[0x1175E3C]` set) it is the listener's
/// position, or [`NO_POSITION`] when that is an infinity or a NaN; the middle of the listener's box is taken once; the
/// answer is false. Without one, the owner's row (`0x5857E0` on the table `0x17BCB38`; `row_scale` is the row's `+8`) turns
/// the third column of the frame's rotation (`rotation`, the frame's `+0x10..+0x1C`) into the position, scaled by it; the
/// answer is true, false when the owner has no row.
pub fn emitter_position(rotation: [f32; 4], e: &mut Emitter, listener: Option<&dyn Listener>, row_scale: &dyn Fn(u32) -> Option<f32>) -> bool {
    if let Some(l) = listener {
        let p = l.position();
        e.at = if any_non_finite(&p) { NO_POSITION } else { p };
        if !e.centred {
            let b = l.local_box();
            e.centre = [(b[3] + b[0]) * 0.5, (b[4] + b[1]) * 0.5, (b[5] + b[2]) * 0.5];
            e.centred = true;
        }
        return false;
    }
    let Some(scale) = row_scale(e.owner) else { return false };
    let [a, b, c, d] = rotation;
    let n = ((a * a + b * b) + c * c) + d * d;
    let s = 2.0f32 / n;
    let (cs, ds) = (c * s, d * s);
    let z = (c * cs + d * ds) - 1.0f32;
    let x = a * cs + b * ds;
    let y = b * cs - a * ds;
    e.at = [x * scale, y * scale, z * scale];
    true
}

/// What `0x665AF0` leaves in the 0x20-byte buffer its caller gives it: the place of a guid. `+0x00` the position, `+0x0C` the
/// counter (the larger of what the buffer held and the row's, plus one), `+0x10` the rotation quaternion.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Transform {
    pub pos: [f32; 3],
    pub stamp: u32,
    pub rot: [f32; 4],
}

/// What the makers ask of the world: a guid's place (`0x665AF0`) and its row of the `Stimulus` table (`0x5857E0` on `0x17BD308`:
/// how far it is seen and heard, `+0x00` and `+0x04`).
pub trait Places {
    /// `0x665AF0`: the place of `guid`, none when it has no transform.
    fn transform(&self, guid: u32) -> Option<Transform>;
    /// `0x5857E0` on `0x17BD308`: `[seen, heard]` of `guid`'s row.
    fn stimulus_row(&self, guid: u32) -> Option<[f32; 2]>;
}

/// `[0x2460510]`: the list of a record that is in none.
const NOT_LISTED: i32 = -1;
/// `[0x246017C]`: the lowest id the pool gives (`0xFFFFF000`).
const POOL_FIRST_ID: i32 = -0x1000;
/// Slots of the table of records by id (`0x17B8450` keys, `0x17B7000` values; the probe is `0x58C980` / `0x58CBE0`).
const TABLE_SLOTS: usize = 0x514;
/// `0x589000` makes no record once the table holds this many (`cmp [0x17B6FF8], 0x3CF`).
const MAX_RECORDS: i32 = 0x3CF;
/// `[0x24605CC]`: the bits of the flags word `0x579830` tests.
const KIND_MASK: u32 = 6;
/// The key of an id in the table (`imul ecx, 0x9E3779B9`, `0x606C72`, `0x2918035`).
const KEY_MUL: u32 = 0x9E37_79B9;
/// How many ids of dead records `0x58B1B0` keeps (`0x17B6BB0`, `cmp [0x17B6FB0], 0x100`).
const EXPIRED_CAPACITY: usize = 0x100;
/// `[0xB9B688]`, `[0xB9B68C]`, `[0xDF5B1C]`: the shortest life of a record, the longest (`86400.0`), and the range that means "no end".
const SHORTEST_LIFE: f32 = 0.3;
const LONGEST_LIFE: f32 = 86400.0;
const FOREVER: f32 = 86401.0;
/// `[0xBEA9AC]`: the value `+0x80` is run down from while it is below it (`FLT_MAX`).
const NEVER_FADES: f32 = f32::MAX;

/// A stimulus record: what one thing that can be seen or heard tells the soldiers (0x98 bytes, `0x589000`). The offsets are
/// those the exe's `0x589060`, `0x588D90`, `0x58A3E0`, `0x589310` and `0x588ED0` write and read; bytes none of them touch
/// (`+0x85..+0x87`, `+0x94..+0x97`) are not kept. The list node at `+0x88..+0x93` is the position in [`Store`]'s lists.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Record {
    /// `+0x00`: the makers push 0x7, 0xB, 0x13, 0x23, 0x2B, 0x3B (all with bit 0 set). Bits the exe tests: 0 (`0x588EF0`,
    /// `0x58B266`, `0x589349`), 5 (`0x588F81`), 25 (set `0x589199`, masked `0x5893A7`), 27 and 28 (`0x588F6A`), 31 (`0x588F10`);
    /// what each means is not proven.
    pub flags: u32,
    /// `+0x04`: bits the exe tests: 4 (`0x588F8A`, `0x58935F`), 5 (masked `0x5893AD`), 6 (`0x588F01`); meanings not proven.
    pub flags2: u32,
    /// `+0x08`, `+0x0C`, `+0x10`: where its owner stood (`0x665AF0`).
    pub at: [f32; 3],
    /// `+0x14`: the transform's counter.
    pub stamp: u32,
    /// `+0x18`..`+0x27`: the owner's rotation.
    pub rot: [f32; 4],
    /// `+0x28`, `+0x2C`, `+0x30`: where it sounds from; the list rule reads its square as a speed.
    pub sound: [f32; 3],
    /// `+0x34`, `+0x38`, `+0x3C`: `0x589060` sets all three from the origin `[0x11766F0..]`. The record of a hit has its amount
    /// at `+0x34` and who is blamed for it at `+0x38` (`0x58A3E0`); the record of a death has a queue word there (`0x58AC3B`).
    pub amount: f32,
    pub blamed: u32,
    pub word_3c: f32,
    /// `+0x40`: its id, from [`IdPool`].
    pub id: i32,
    /// `+0x44`: whose it is.
    pub owner: u32,
    /// `+0x48`: who caused it.
    pub source: u32,
    /// `+0x4C`: bit 1 is set on every record.
    pub bits: u32,
    /// `+0x50`: 0 no range, 1 a range, 2 forever.
    pub kind: u32,
    /// `+0x54`: its list, -1 in none.
    pub list: i32,
    /// `+0x58`, `+0x5C`: from how far it is seen and heard.
    pub seen: f32,
    pub heard: f32,
    /// `+0x60`: its age.
    pub age: f32,
    /// `+0x64`: how long it lives.
    pub life: f32,
    /// `+0x68`, `+0x6C`, `+0x70`: the middle of the listener's box (`0x58AF00`).
    pub centre: [f32; 3],
    /// `+0x74`
    pub centred: u8,
    /// `+0x78`, `+0x7C`: until its owner's record is brought up to date; `+0x80`: a fade that is run down by the age step.
    pub timers: [f32; 3],
    /// `+0x84`: 1 from the start.
    pub live: u8,
}

impl Record {
    /// Its size, the allocation of `0x589000`.
    pub const SIZE: usize = 0x98;

    /// The record as its 0x98 bytes lie in the exe, little endian; the list node (`+0x88..+0x93`) and the bytes no function
    /// touches are 0.
    pub fn to_bytes(&self) -> [u8; Record::SIZE] {
        let mut b = [0u8; Record::SIZE];
        let mut put = |o: usize, w: u32| b[o..o + 4].copy_from_slice(&w.to_le_bytes());
        put(0x00, self.flags);
        put(0x04, self.flags2);
        for i in 0..3 {
            put(0x08 + 4 * i, self.at[i].to_bits());
            put(0x28 + 4 * i, self.sound[i].to_bits());
            put(0x68 + 4 * i, self.centre[i].to_bits());
            put(0x78 + 4 * i, self.timers[i].to_bits());
        }
        put(0x14, self.stamp);
        put(0x34, self.amount.to_bits());
        put(0x38, self.blamed);
        put(0x3C, self.word_3c.to_bits());
        for i in 0..4 {
            put(0x18 + 4 * i, self.rot[i].to_bits());
        }
        put(0x40, self.id as u32);
        put(0x44, self.owner);
        put(0x48, self.source);
        put(0x4C, self.bits);
        put(0x50, self.kind);
        put(0x54, self.list as u32);
        put(0x58, self.seen.to_bits());
        put(0x5C, self.heard.to_bits());
        put(0x60, self.age.to_bits());
        put(0x64, self.life.to_bits());
        b[0x74] = self.centred;
        b[0x84] = self.live;
        b
    }

    /// `0x589060` (`ecx` = the record; `flags`, `flags2` the stack words, `count` = `edx`, `range` = `xmm1`; `ret 8`): the
    /// fields a new record starts with. The ranges and the age are 0, owner and source 0, the timers 0, `+0x4C |= 2`, the
    /// centre not taken, live. `+0x50` is 0 for no range, 2 for [`FOREVER`], else 1; `+0x64` the range kept between
    /// [`SHORTEST_LIFE`] and [`LONGEST_LIFE`], else the shortest. Both positions are the origin `[0x11766F0]`. With `count`
    /// 0 the id is taken from the pool (`IdPool::take`); a positive `count` is the id, with bit 25 of the flags set and
    /// `+0x44` = the id (`0x58B880` then runs: not ported); a negative one is the id only.
    pub fn init(&mut self, flags: u32, flags2: u32, count: i32, range: f32, pool: &mut IdPool) {
        self.flags = flags;
        self.flags2 = flags2;
        self.seen = 0.0;
        self.heard = 0.0;
        self.age = 0.0;
        self.owner = 0;
        self.source = 0;
        self.timers = [0.0; 3];
        self.centre = [0.0; 3];
        self.bits |= 2;
        self.centred = 0;
        self.live = 1;
        self.set_life(range);
        self.sound = NO_POSITION;
        [self.amount, self.word_3c] = [NO_POSITION[0], NO_POSITION[2]];
        self.blamed = NO_POSITION[1].to_bits();
        if count == 0 {
            self.id = pool.take();
            return;
        }
        self.id = count;
        if count > 0 {
            self.flags |= 0x200_0000;
            self.owner = count as u32;
            log_once!("[unported] 0x0058B880 brings the record of {count:#x} up to date");
        }
    }

    /// `0x588C20` (`ecx` = the record, `xmm0` = `range`): `+0x50` is 0 for a range of 0, 2 for [`FOREVER`], else 1, and
    /// `+0x64`, how long it lives, is the range kept between [`SHORTEST_LIFE`] and [`LONGEST_LIFE`] (a NaN stays).
    /// `0x589060` sets the two so for a new record; `0x58A800` and `0x574470` set them again.
    pub fn set_life(&mut self, range: f32) {
        self.kind = if range == 0.0 {
            0
        } else if range == FOREVER {
            2
        } else {
            1
        };
        // `0x588C53..0x588C70` (and `0x5890E4..0x589101`): below the shortest life the shortest, above the longest
        // (`JBE` not taken) the longest.
        self.life = match (SHORTEST_LIFE.partial_cmp(&range), range.partial_cmp(&LONGEST_LIFE)) {
            (Some(std::cmp::Ordering::Greater), _) => SHORTEST_LIFE,
            (_, Some(std::cmp::Ordering::Greater)) => LONGEST_LIFE,
            _ => range,
        };
    }

    /// `0x579830` (body `0x4E5640`): whether the flags word has bit 0 and bit 1 but not bit 2 (`and eax, [0x24605CC]` = 6, then 2).
    fn is_call(flags: u32) -> bool {
        flags & 1 != 0 && flags & KIND_MASK == 2
    }

    /// `0x588ED0` (the record and a byte on the stack, `ret 8`; every caller passes `[0x245FE00]` = 1 as `armed_counts`): the
    /// list the record belongs in, which `0x5892A0` then puts it in. `+0x50` = 0: list 0. Flags bit 0 set: list 0 when
    /// [`Record::is_call`], else 1, and nothing more. Otherwise `+4` bit 6 or flags bit 31 gives list 0; the
    /// rest by the square of `+0x28..+0x30`: above 81 list 1, above 2.25 list 2, else 3. With `armed_counts` or flags bits 27, 28
    /// the list is one lower but not below 1, and flags bit 5 with `armed_counts` makes it 0; `+4` bit 4 makes it 0; a
    /// record younger than [`SHORTEST_LIFE`] is in list 1 at most.
    pub fn list_for(&self, armed_counts: bool) -> usize {
        if self.kind == 0 {
            return 0;
        }
        let (f, f2) = (self.flags, self.flags2);
        if f & 1 != 0 {
            return if Record::is_call(f) { 0 } else { 1 };
        }
        if f2 & 0x40 != 0 || f & 0x8000_0000 != 0 {
            return 0;
        }
        let [x, y, z] = self.sound;
        let speed = (x * x + y * y) + z * z;
        let mut list = 3usize;
        if speed > 2.25 {
            list = if speed > 81.0 { 1 } else { 2 };
        }
        if armed_counts || f & 0x1800_0000 != 0 {
            if list > 1 {
                list -= 1;
            }
            if armed_counts && f & 0x20 != 0 {
                list = 0;
            }
        }
        if f2 & 0x10 != 0 {
            list = 0;
        }
        if SHORTEST_LIFE > self.age && list > 1 {
            list = 1;
        }
        list
    }
}

impl IdPool {
    /// `0x589060` `0x589168`..`0x589186`: the id is `base + first`; the first free index moves on to the entry it holds, unless it
    /// is the last one (then the same id is given again).
    pub fn take(&mut self) -> i32 {
        let first = self.first;
        let id = self.base.wrapping_add(first as i32);
        if first != self.last {
            self.first = self.next.get(first as usize).copied().map_or(0, u32::from);
        }
        id
    }

    /// `0x606C10`, its start: a negative id not below [`POOL_FIRST_ID`] is given back: its index is put after the last free one.
    pub fn give_back(&mut self, id: i32) {
        if (POOL_FIRST_ID..0).contains(&id) {
            let index = id.wrapping_sub(self.base) as u32;
            if let Some(e) = self.next.get_mut(self.last as usize) {
                *e = index as u16;
            }
            self.last = index;
        }
    }
}

/// A handle of a record in the [`Store`] (the exe's pointer to the 0x98 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RecId(usize);

/// `0x8242B0` over a table of `keys`: the slot of `key` (from `key % size`, to the end, then from the front, stopping at the key
/// or at an empty slot), none for a key of 0 or a miss.
fn probe(keys: &[u32], key: u32) -> Option<usize> {
    let size = keys.len();
    if key == 0 || size == 0 {
        return None;
    }
    let start = key as usize % size;
    for slot in (start..size).chain(0..start) {
        match keys[slot] {
            k if k == key => return Some(slot),
            0 => return None,
            _ => {}
        }
    }
    None
}

/// What `0x588D90` is asked for: `eax` = `guid`; the stack's `flags`, `flags2`, `range` and `row` (the caller's ranges
/// `[seen, heard]`, or none).
#[derive(Clone, Copy, Debug)]
pub struct Making {
    pub guid: u32,
    pub flags: u32,
    pub flags2: u32,
    pub range: f32,
    pub row: Option<[f32; 2]>,
}

/// A float copied by `fld` and `fstp`: a signalling NaN comes out quiet, every other value as it was.
fn fld_fstp(x: f32) -> f32 {
    if x.is_nan() {
        f32::from_bits(x.to_bits() | 0x0040_0000)
    } else {
        x
    }
}

/// What `0x588D10` is asked for, beside the transform: the two flags words, how far it is heard and seen, the range that
/// sets its life, and the id's `count` (0: one from the pool).
#[derive(Clone, Copy, Debug)]
pub struct MakingAt {
    pub flags: u32,
    pub flags2: u32,
    pub heard: f32,
    pub seen: f32,
    pub range: f32,
    pub count: i32,
}

/// The exe's store of stimulus records: the four lists (`0x17B6FB8`, 16 bytes each, a record's node at `+0x88`), the table of
/// records by id (`0x17B8450` keys, `0x17B7000` values, count `[0x17B6FF8]`), the ids of the made records that ran out
/// (`0x17B6BB0`, count `[0x17B6FB0]`), the frame counter `[0x17BA4A0]`, and the system's own globals ([`StimulusSystem`]).
#[derive(Clone, Debug)]
pub struct Store {
    /// `[0x1175DD7]`, `[0x1175E48]`, `[0x1175E4C]`, `[0x1175E50]` and the seven objects.
    pub system: StimulusSystem,
    slab: Vec<Option<Record>>,
    /// `0x17B6FB8 + 16 * i`: the records of each list in the order of the node chain (first to last).
    lists: [Vec<RecId>; 4],
    /// `0x17B8450`: the keys of the table, 0 where empty.
    keys: [u32; TABLE_SLOTS],
    /// `0x17B7000`: the value of each slot.
    vals: [Option<RecId>; TABLE_SLOTS],
    /// `[0x17B6FF8]`: how many keys the table holds.
    pub table_count: i32,
    /// `0x17B6BB0`: the ids of the records that ran out and were not made ones (bit 0 clear), up to 0x100.
    pub expired: Vec<i32>,
    /// `[0x17BA4A0]`: counts 0x100 more in every frame, and 1 more for every answer kept in `blamed`.
    pub frames: u32,
    /// Who was blamed, by the hit's instigator (`0x589A50`).
    pub blamed: BlameMemo,
}

impl Default for Store {
    fn default() -> Store {
        Store {
            system: StimulusSystem::default(),
            slab: Vec::new(),
            lists: Default::default(),
            keys: [0; TABLE_SLOTS],
            vals: [None; TABLE_SLOTS],
            table_count: 0,
            expired: Vec::new(),
            frames: 0,
            blamed: BlameMemo::default(),
        }
    }
}

impl Store {
    pub fn record(&self, id: RecId) -> Option<&Record> {
        self.slab.get(id.0).and_then(Option::as_ref)
    }

    pub fn record_mut(&mut self, id: RecId) -> Option<&mut Record> {
        self.slab.get_mut(id.0).and_then(Option::as_mut)
    }

    /// The records of list `i`, first to last (the order `0x58B1B0` walks them in).
    pub fn list(&self, i: usize) -> &[RecId] {
        self.lists.get(i).map_or(&[], Vec::as_slice)
    }

    /// `0x58C5D0` (slot body `0x4EA8B0`; `ecx` = the id): the record the table holds for `id` (`0x8242B0` on `0x17B8450` with
    /// key `id * 0x9E3779B9`). A person's own record has his guid as its id.
    pub fn find(&self, id: i32) -> Option<RecId> {
        probe(&self.keys, (id as u32).wrapping_mul(KEY_MUL)).and_then(|s| self.vals[s])
    }

    /// `0x589000` (slot body `0x248E0E0`): a new record, none on a client (`[0xDFBD77]`), when the table holds 0x3CF keys, or
    /// when the exe's allocation fails (the port's does not). The record is zero; the exe's bytes are what its heap block held
    /// before, of which `0x589060`, `0x588D90` and `0x58A3E0` read only `+0x14` and `+0x4C`.
    pub fn alloc(&mut self, client: bool) -> Option<RecId> {
        if client || self.table_count >= MAX_RECORDS {
            return None;
        }
        let at = self.slab.iter().position(Option::is_none).unwrap_or(self.slab.len());
        if at == self.slab.len() {
            self.slab.push(None);
        }
        self.slab[at] = Some(Record::default());
        Some(RecId(at))
    }

    /// `0x58C980`: the key into the table at its first free slot from `key % 0x514` on, with the value.
    fn table_insert(&mut self, key: u32, value: Option<RecId>) {
        let mut slot = key as usize % TABLE_SLOTS;
        while self.keys[slot] != 0 {
            slot = (slot + 1) % TABLE_SLOTS;
        }
        self.keys[slot] = key;
        self.vals[slot] = value;
        self.table_count += 1;
    }

    /// `0x58CBE0`: the key leaves the table; the keys after it in the run are taken out and put in again.
    fn table_erase(&mut self, key: u32) -> bool {
        if key == 0 {
            return false;
        }
        let Some(slot) = probe(&self.keys, key) else { return false };
        self.keys[slot] = 0;
        self.table_count -= 1;
        let mut i = (slot + 1) % TABLE_SLOTS;
        while self.keys[i] != 0 {
            let (k, v) = (self.keys[i], self.vals[i]);
            self.keys[i] = 0;
            self.table_count -= 1;
            self.table_insert(k, v);
            i = (i + 1) % TABLE_SLOTS;
        }
        true
    }

    /// `0x5892A0` (slot body `0x697690`): the record goes to the tail of list `to`, out of the one it was in. No change when it is
    /// in that list already.
    pub fn move_to_list(&mut self, id: RecId, to: usize) {
        let Some(rec) = self.record(id) else { return };
        let from = rec.list;
        if from == to as i32 || to >= self.lists.len() {
            return;
        }
        if from != NOT_LISTED {
            if let Some(l) = self.lists.get_mut(from as usize) {
                l.retain(|r| *r != id);
            }
        }
        self.lists[to].push(id);
        if let Some(r) = self.record_mut(id) {
            r.list = to as i32;
        }
    }

    /// `0x5891C0` (slot body `0x2918000`; `esi` = the record, stack: `flags`, `flags2`, `edx` = `count`, `xmm1` = `range`): the
    /// system is marked not ready (`[0x1175E50] = 0`), the record has no list, `0x589060` fills it, it is put in the table under
    /// its id, in the list `0x588ED0` chooses (`[0x245FE00]` = 1), and the count of records goes up.
    pub fn insert(&mut self, id: RecId, flags: u32, flags2: u32, count: i32, range: f32) {
        self.system.ready = false;
        let Some(mut rec) = self.slab.get(id.0).copied().flatten() else { return };
        rec.list = NOT_LISTED;
        let Some(pool) = self.system.pool.as_mut() else {
            log_once!("[stimulus] 0x00589060 reads the id pool [0x1175E4C] before the system has made it: no record is made");
            self.slab[id.0] = None;
            return;
        };
        rec.init(flags, flags2, count, range, pool);
        let key = (rec.id as u32).wrapping_mul(KEY_MUL);
        self.slab[id.0] = Some(rec);
        self.table_insert(key, Some(id));
        if rec.list == NOT_LISTED {
            let list = rec.list_for(true);
            self.move_to_list(id, list);
        }
        self.system.records += 1;
    }

    /// `0x589220` (slot body `0x606C10`; `eax` = the record): its id goes back to the pool, it leaves its list and the table, and
    /// the count of records goes down. The record itself is let go (`0x84ACD0` in `0x58B1B0`).
    pub fn release(&mut self, id: RecId) {
        let Some(rec) = self.record(id).copied() else { return };
        if let Some(pool) = self.system.pool.as_mut() {
            pool.give_back(rec.id);
        }
        if rec.list >= 0 {
            if let Some(l) = self.lists.get_mut(rec.list as usize) {
                l.retain(|r| *r != id);
            }
        }
        self.table_erase((rec.id as u32).wrapping_mul(KEY_MUL));
        self.system.records -= 1;
        self.slab[id.0] = None;
    }

    /// `0x588D90` with its arguments in [`Making`]: a record at `guid`'s place, heard and seen from the
    /// ranges of `row` (the caller's, else the `Stimulus` row of `guid`; with none, `[heard, seen]` = `[0, range]`). None when
    /// the guid has no transform, when neither range is above 0, or when no record can be made. The record has the flags, the
    /// ranges at `+0x58` and `+0x5C`, the place and rotation of the guid, `+0x14` one above the larger of 0 (its heap's word)
    /// and the transform's counter, and `+0x28..+0x30` the origin.
    pub fn make(&mut self, places: &dyn Places, client: bool, want: Making) -> Option<RecId> {
        let tr = places.transform(want.guid)?;
        let row = want.row.or_else(|| places.stimulus_row(want.guid));
        let (seen, heard) = row.map_or((want.range, 0.0), |r| (r[0], r[1]));
        if !(seen > 0.0 || heard > 0.0) {
            return None;
        }
        let id = self.alloc(client)?;
        self.insert(id, want.flags, want.flags2, 0, 0.0);
        let rec = self.record_mut(id)?;
        rec.heard = heard;
        rec.seen = seen;
        rec.at = tr.pos;
        rec.rot = tr.rot;
        rec.stamp = rec.stamp.max(tr.stamp).wrapping_add(1);
        rec.sound = NO_POSITION;
        Some(id)
    }

    /// `0x588D10` (stack: the two flags words, the transform's address, `heard`, `seen`, `range`, `count`; the caller
    /// cleans) with its arguments but the transform in [`MakingAt`]: a new record ([`Store::alloc`], [`Store::insert`]
    /// with `count` and `range`), heard and seen from the two ranges as they are given, at the transform's place and
    /// rotation (`0x56F160`), `+0x14` one above the larger of 0 (its heap's word) and the transform's counter, and
    /// `+0x28..+0x30` the origin. None when no record can be made. `0x58A800` and `0x697790` make the records of type
    /// 0x13 with it.
    pub fn make_at(&mut self, client: bool, tr: &Transform, want: MakingAt) -> Option<RecId> {
        let MakingAt { flags, flags2, heard, seen, range, count } = want;
        let id = self.alloc(client)?;
        self.insert(id, flags, flags2, count, range);
        let rec = self.record_mut(id)?;
        rec.heard = heard;
        rec.seen = seen;
        // `0x56F160..0x56F171`: the place goes through `fld` and `fstp`
        rec.at = tr.pos.map(fld_fstp);
        rec.rot = tr.rot;
        rec.stamp = rec.stamp.max(tr.stamp).wrapping_add(1);
        rec.sound = NO_POSITION;
        Some(id)
    }

    /// `0x58A760` (`eax` = `guid`, 0 for `owner`; stack `owner`, `byte`; `edi` = `source`): a record with the flags `0x3B`
    /// (`0x800003B` when `byte` is set), no row, range 0, whose `+0x44` is `owner` and `+0x48` `source`; the message `0xAC892801`
    /// to the players (`0x4F10D0`) is not posted. Gives the record.
    pub fn make_call(&mut self, places: &dyn Places, client: bool, guid: u32, owner: u32, byte: bool, source: u32) -> Option<RecId> {
        let flags = if byte { 0x800_003B } else { 0x3B };
        let guid = if guid == 0 { owner } else { guid };
        let made = self.make(places, client, Making { guid, flags, flags2: 0, range: 0.0, row: None });
        if let Some(r) = made.and_then(|m| self.record_mut(m)) {
            r.owner = owner;
            r.source = source;
        }
        log_once!("[unported] 0x004F10D0 posts message 0xAC892801 of owner 0x{owner:08X} to the players");
        made
    }

    /// `0x589310` (`esi` = the record, `xmm2` = `dt`; `al` back): the record gets older by `dt`, its `+0x80` runs down while
    /// it is below [`NEVER_FADES`], and a record of a person (an owner, bit 0 and `+4` bit 4 clear) counts its two timers down
    /// and is brought up to date when the first is out (`0x58B0E0`, `0x58B880`: not ported). True when the record is alive:
    /// `+0x50` is 2 or its life is above its age.
    pub fn age(&mut self, id: RecId, dt: f32, unit: &mut dyn FnMut() -> f32) -> bool {
        let Some(r) = self.record_mut(id) else { return false };
        r.age += dt;
        if NEVER_FADES > r.timers[2] {
            r.timers[2] -= dt;
        }
        if r.owner != 0 && r.flags & 1 == 0 && r.flags2 & 0x10 == 0 {
            r.timers[0] -= dt;
            r.timers[1] -= dt;
            let (list, first, second) = (r.list, r.timers[0], r.timers[1]);
            // `0x58938F` COMISS 0, second; `0x589392` JC: taken when 0 < second and when second is NaN (unordered).
            let second_out = matches!(0.0f32.partial_cmp(&second), Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal));
            if !(list == 3 && !second_out) {
                if first > 0.0 {
                    log_once!("[unported] 0x0058B0E0 runs for the record {:#x}", r.id);
                } else {
                    r.flags &= 0x200_0000;
                    r.flags2 &= 0x20;
                    log_once!("[unported] 0x0058B880 brings the record {:#x} up to date", r.id);
                    // `0x5893BB`: the list is read again after 0x58B880, which may have moved the record.
                    r.timers[0] = (unit() + r.list as f32 + 1.0) * 0.5;
                }
                if r.list == 3 {
                    r.timers[1] = unit() * 0.2 + SHORTEST_LIFE;
                }
            }
        }
        r.kind == 2 || r.life > r.age
    }

    /// `0x58B1B0` (the argument is `dt` on the stack, `ret`): the system's frame. Nothing when it does not run
    /// (`[0x1175DD7]`). A system that is ready on a client is stopped (`0x58B450`) and nothing more; one that is not ready on a
    /// client is left; one that is not ready on a server is started (`0x58B410`). Then `0x589470` and `0x58D320` (not ported),
    /// the frame counter goes up by 0x100, `makers(store, dt == 0)` is `0x58A800`, and each list is walked from its first
    /// record: `0x589310` ages it, and a record that is not alive is let go (`0x589220`, `0x84ACD0`) after its id is put in
    /// [`Store::expired`] when it is not a made one (bit 0 clear) and there is room.
    pub fn frame(&mut self, dt: f32, client: bool, unit: &mut dyn FnMut() -> f32, makers: &mut dyn FnMut(&mut Store, bool)) {
        if !self.system.running {
            return;
        }
        if self.system.ready {
            if client {
                self.system.stop();
                return;
            }
        } else {
            if client {
                return;
            }
            self.system.start();
        }
        log_once!("[unported] 0x00589470 (`run_down_suspects`) is not called here; 0x0058D320 holds the budget of the lists");
        self.frames = self.frames.wrapping_add(0x100);
        makers(self, dt == 0.0);
        for list in 0..4 {
            let walk: Vec<RecId> = self.lists[list].clone();
            for id in walk {
                if self.age(id, dt, unit) {
                    continue;
                }
                let Some(r) = self.record(id).copied() else { continue };
                if r.flags & 1 == 0 && self.expired.len() < EXPIRED_CAPACITY {
                    self.expired.push(r.id);
                }
                self.release(id);
            }
        }
    }
}

// ─── who is blamed for a hit ────────────────────────────────────────────────────────────────────────────────────────────

/// The 0x30 bytes `0x526930` builds of a hit, which the damage code (`0x522060`), the maker of a hit's stimulus record
/// (`0x58A3E0`) and the bystanders' FakeDead behaviour (`0x5981A0`) give `0x589A50`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Hit {
    /// `+0x00`: where it happened.
    pub at: [f32; 3],
    /// `+0x0C`: the way the blow went.
    pub way: [f32; 3],
    /// `+0x18`: what was hit.
    pub target: u32,
    /// `+0x1C`: the instigator the damage message names (its `+0x18`); the answer is kept under it.
    pub instigator: u32,
    /// `+0x20`: what hit it (the message's `+0x1C`, the instigator's template); its `DamageKey` row says what kind of thing
    /// that is.
    pub source: u32,
    /// `+0x24`: the message's `+0x20`; a class 1 hit takes the answer kept under it.
    pub parent: u32,
    /// `+0x28`
    pub amount: f32,
    /// `+0x2C`: the damage class.
    pub kind: u32,
}

/// What `0x589A50`, `0x58A140` and the three scorers ask of the world.
pub trait BlameWorld: Places {
    /// `0x5857E0` on `0x17BCB88`: whether `guid` has a `ProjectilePhysics` row.
    fn has_projectile_physics(&self, guid: u32) -> bool;
    /// `0x5857E0` on `0x17BDF38`: the value of `guid`'s `DamageKey` row.
    fn damage_key(&self, guid: u32) -> Option<u32>;
    /// `0x6499F0` on `0xDF8108`: whether one of `guid`'s labels is `label`.
    fn has_label(&self, guid: u32, label: u32) -> bool;
    /// The rows of the `Suspect` container (`0x17C05C0`) in its order: a guid and its eight countdowns, one for each kind of
    /// thing it did (a [`Deed`]; [`accuse`] sets one, [`run_down_suspects`] runs them down).
    fn suspects(&self) -> Vec<(u32, [f32; 8])>;
    /// `0x5880D0`: how `of` feels about `toward`, -100 to 100.
    fn relation(&self, of: u32, toward: u32) -> f32;
    /// The linear velocity of `guid`'s object (`0x432740`, then its vtable `+0x4C`), none when it has no object or its
    /// `+0x50` is not above 0.
    fn velocity(&self, guid: u32) -> Option<[f32; 3]>;
}

/// `0x17BA0A0` (256 keys), `0x17B98A0` (value and stamp of each) and `[0x17BA4A4]` (the slots filled): who was blamed, by
/// the hit's instigator. The stamps are of [`Store::frames`].
#[derive(Clone, Debug)]
pub struct BlameMemo {
    pub keys: [u32; BlameMemo::SLOTS],
    pub values: [u32; BlameMemo::SLOTS],
    pub stamps: [u32; BlameMemo::SLOTS],
    pub count: u32,
}

impl Default for BlameMemo {
    fn default() -> BlameMemo {
        BlameMemo { keys: [0; BlameMemo::SLOTS], values: [0; BlameMemo::SLOTS], stamps: [0; BlameMemo::SLOTS], count: 0 }
    }
}

impl BlameMemo {
    pub const SLOTS: usize = 0x100;

    /// `0x58C9E0` (slot body `0x59F510`; `edx` = the key, the out word on the stack): the value kept under `key`, whose
    /// stamp becomes `clock`. None for a key of 0 or one not met before an empty slot. A full table without the key hangs
    /// the exe; here it gives none after all 256 slots.
    pub fn get(&mut self, key: u32, clock: u32) -> Option<u32> {
        if key == 0 {
            return None;
        }
        let first = key as usize % Self::SLOTS;
        for slot in (first..first + Self::SLOTS).map(|s| s % Self::SLOTS) {
            match self.keys[slot] {
                0 => return None,
                k if k == key => {
                    self.stamps[slot] = clock;
                    return Some(self.values[slot]);
                }
                _ => {}
            }
        }
        None
    }

    /// `0x58CA40` (the key and a pointer to the value on the stack, `ret 8`): the value goes under `key` into the first slot
    /// from `key & 0xFF` on that is empty or holds the key. The search weighs each slot it passes by its age less 1, 2, 4,
    /// and so on, and ends when the best weight plus the next step is above 0x4000: the best slot is then taken over.
    /// `clock` goes up by 1.
    pub fn put(&mut self, key: u32, value: u32, clock: &mut u32) {
        let mut slot = (key & 0xFF) as usize;
        if self.keys[slot] == 0 {
            self.count = self.count.wrapping_add(1);
        } else {
            let (mut best, mut weight, mut step) = (slot, -2i32, 1i32);
            while self.keys[slot] != key {
                let age = (clock.wrapping_sub(self.stamps[slot]) as i32).wrapping_sub(step);
                if age > weight {
                    (best, weight) = (slot, age);
                }
                step = step.wrapping_add(step);
                slot = (slot + 1) % Self::SLOTS;
                if weight.wrapping_add(step) > 0x4000 {
                    slot = best;
                    break;
                }
                if self.keys[slot] == 0 {
                    self.count = self.count.wrapping_add(1);
                    break;
                }
            }
        }
        self.keys[slot] = key;
        self.values[slot] = value;
        self.stamps[slot] = *clock;
        *clock = clock.wrapping_add(1);
    }
}

/// `[0xB929D8]`: a suspect is blamed only with more than this.
const LEAST_BLAME: f32 = f32::from_bits(0x3A83_126F);
/// `[0xB9C650]`: the most a suspect's weights add up to.
const MOST_WEIGHT: f32 = 1.5;
/// `[0xB9854C]`
const FIFTH: f32 = f32::from_bits(0x3E4C_CCCD);
/// `[0xB92874]`
const TWO: f32 = 2.0;
/// `[0xDFDDD8]`
const FACING: f32 = f32::from_bits(0x3F33_3333);
/// `[0xBEAC00]`
const FACING_SCALE: f32 = f32::from_bits(0x4055_5555);
/// `[0xDFDDBC]`
const ONE_AND_A_TENTH: f32 = f32::from_bits(0x3F8C_CCCD);
/// `[0xB98748]`: one over the reach of [`Scorer::Behind`].
const PER_REACH: f32 = f32::from_bits(0x3D4C_CCCD);
/// `[0xDFDCD4]`
const RISE_WEIGHT: f32 = f32::from_bits(0xBE4C_CCCD);
/// `[0xB97EEC]`: a source slower than this along the way counts for nothing.
const LEAST_SPEED: f32 = f32::from_bits(0x3C23_D70A);
/// `[0xB92870]`, `[0xBEAB10]`: a relation as a share, `(r + 100) * 0.005`.
const RELATION_SHIFT: f32 = 100.0;
const RELATION_SCALE: f32 = f32::from_bits(0x3BA3_D70A);

/// The object `0x589A50` scores the places of the suspects with (a vtable and two floats at `+4`, `+8`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Scorer {
    /// vtable `0xBB3E68`, `0x589620`: a suspect back along the way the blow came, within the cone of cosine above `cone`,
    /// the more when it is turned down that way, the less the farther (`falloff / (falloff + d^2)`).
    UpTheLine { falloff: f32, cone: f32 },
    /// vtable `0xBB3E70`, `0x589820`: a suspect within 20 m behind the hit along its way, the more when the source moves
    /// that way. Its two floats are not read.
    Behind,
    /// vtable `0xBB3E78`, `0x5899C0`: `full / (full + d^2) - none / (d^2 + none)`.
    Near { full: f32, none: f32 },
}

impl Scorer {
    /// The vtable's `+4` (`ret 0x10`: the suspect's transform, the hit's source, the hit and the way back). The value is
    /// what the call leaves in `st0`: at 53 bits for [`Scorer::Near`], a single for the others.
    pub fn score(&self, world: &dyn BlameWorld, suspect: &Transform, hit: &Hit, back: [f32; 3]) -> f64 {
        let [bx, by, bz] = back;
        let s = suspect.pos;
        match *self {
            Scorer::Near { full, none } => {
                // `0x5899D4..0x589A09`
                let (dx, dy, dz) = (s[0] - hit.at[0], s[1] - hit.at[1], s[2] - hit.at[2]);
                let d = f64::from((dx * dx + dz * dz) + dy * dy);
                f64::from(full) / (f64::from(full) + d) - f64::from(none) / (d + f64::from(none))
            }
            Scorer::UpTheLine { falloff, cone } => {
                let (dx, dz) = (s[0] - hit.at[0], s[2] - hit.at[2]);
                let dy = (s[1] - hit.at[1]) + TWO;
                let d2 = (dz * dz + dx * dx) + dy * dy;
                // x87, `0x589698..0x5896C0`: the dot product is rounded to a single once
                let dot = ((f64::from(bx) * f64::from(dx) + f64::from(bz) * f64::from(dz)) + f64::from(by) * f64::from(dy)) as f32;
                let along = f64::from(dot) / f64::from(d2).sqrt() - f64::from(cone);
                if along.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
                    return 0.0;
                }
                let in_cone = along as f32 / (ONE - cone);
                let [qx, qy, qz, qw] = suspect.rot;
                let k = TWO / (((qx * qx + qy * qy) + qz * qz) + qw * qw);
                let (ws, zs) = (qw * k, qz * k);
                let ahead_x = qx * zs + qy * ws;
                let ahead_y = qy * zs - qx * ws;
                let ahead_z = (qz * zs + qw * ws) - ONE;
                let mut facing = neg_zero_minus((bx * ahead_x + by * ahead_y) + bz * ahead_z);
                facing = if facing > FACING { facing * FACING_SCALE } else { (facing + ONE_AND_A_TENTH) * FIFTH };
                f64::from(((falloff / (falloff + d2)) * facing) * in_cone)
            }
            Scorer::Behind => {
                let (dx, dy, dz) = (s[0] - hit.at[0], s[1] - hit.at[1], s[2] - hit.at[2]);
                let d = ((dz * dz + dx * dx) + dy * dy).sqrt();
                let close = ONE - d * PER_REACH;
                if close.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
                    return 0.0;
                }
                let facing = neg_zero_minus((bx * dx + dz * bz) / d) - FACING;
                if facing.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
                    return 0.0;
                }
                let value = (facing * FACING_SCALE) * close;
                let Some(v) = world.velocity(hit.source) else { return f64::from(value) };
                let speed = ((v[1] * by) * RISE_WEIGHT - (v[2] * bz) * FIFTH) - (bx * v[0]) * FIFTH;
                // `0x589973` COMISS; `0x589976` JC goes on for a speed above the least and for a NaN
                if speed <= LEAST_SPEED {
                    return 0.0;
                }
                let speed = if speed > ONE { ONE } else { speed };
                f64::from(speed * value)
            }
        }
    }
}

/// `[0xB9B664]`
const ONE: f32 = 1.0;

/// `0x58A140` (the hit, the scorer and the eight weights on the stack, `ret 0xC`): the suspect with the highest value above
/// [`LEAST_BLAME`], the first of equals, 0 for none. A suspect's weight is the sum of `weights[i]` over its countdowns above
/// 0, at most [`MOST_WEIGHT`]; times the scorer's value at its place (a fifth when it has none), times `1.1 - (3 - 2t)t^2`
/// with `t` the share of how the target feels about it.
pub fn pick_suspect(world: &dyn BlameWorld, hit: &Hit, scorer: &Scorer, weights: &[f32; 8]) -> u32 {
    // `0x58A15D..0x58A21F`: the way back, of length 1, or 0 when the way has no length
    let [x, y, z] = hit.way.map(neg_zero_minus);
    let d = ((z * z + y * y) + x * x).sqrt();
    let back = if d == 0.0 {
        [0.0; 3]
    } else {
        let k = ONE / d;
        [k * x, y * k, z * k]
    };
    let (mut best, mut who) = (LEAST_BLAME, 0);
    for (guid, timers) in world.suspects() {
        let mut sum = 0.0f32;
        for (t, w) in timers.iter().zip(weights) {
            if *t > 0.0 {
                sum += w;
                if sum > MOST_WEIGHT {
                    sum = MOST_WEIGHT;
                    break;
                }
            }
        }
        if sum.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
            continue;
        }
        let weight = match world.transform(guid) {
            Some(tr) => (scorer.score(world, &tr, hit, back) * f64::from(sum)) as f32,
            None => sum * FIFTH,
        };
        if weight.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
            continue;
        }
        let t = (world.relation(hit.target, guid) + RELATION_SHIFT) * RELATION_SCALE;
        let liking = ((t * -2.0 + 3.0) * t) * t;
        let value = (ONE_AND_A_TENTH - liking) * weight;
        if value > best {
            (best, who) = (value, guid);
        }
    }
    who
}

/// The `DamageKey` values `0x589A50` knows (the names of the hashes are not read).
const KEY_74FD: u32 = 0x74FD_1BA9;
const KEY_0CCE: u32 = 0x0CCE_918F;
const KEY_7F01: u32 = 0x7F01_0E06;
const KEY_2231: u32 = 0x2231_4309;
const KEY_E0B9: u32 = 0xE0B9_1B35;
const KEY_DC0A: u32 = 0xDC0A_895F;
const KEY_1693: u32 = 0x1693_0AFE;
const KEY_5434: u32 = 0x5434_C7ED;
const KEY_B7F0: u32 = 0xB7F0_83AA;
const KEY_CE27: u32 = 0xCE27_C791;
/// The label that stands in for a `DamageKey` row.
const LABEL_2B8D: u32 = 0x2B8D_1FDF;

/// How `0x589A50` scores one hit: the scorer, the weight of each of the eight countdowns, and whether the answer is kept
/// under the hit's instigator (`bl`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Judging {
    pub scorer: Scorer,
    pub weights: [f32; 8],
    pub keep: bool,
}

impl Judging {
    /// `0x589AAD..0x58A0EC`: by the damage class and the source's `DamageKey`; none when nothing scores such a hit. Class 1
    /// (`0x589B14`, the answer for the parent aside) has weights for every key and keeps nothing.
    pub fn of(world: &dyn BlameWorld, hit: &Hit) -> Option<Judging> {
        let f = f32::from_bits;
        let near = |full, none| Scorer::Near { full, none };
        let line = |falloff, cone| Scorer::UpTheLine { falloff, cone };
        let judge = |scorer, weights, keep| Some(Judging { scorer, weights, keep });
        let (tenth, two_fifths, three_fifths, half) = (f(0x3DCC_CCCD), f(0x3ECC_CCCD), f(0x3F19_999A), 0.5);
        match hit.kind {
            2 => None,
            3 => judge(near(4.0, f(0x3C23_D70B)), [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0], false),
            1 => {
                let mut radius = 40.0f32;
                let mut w = [FIFTH, two_fifths, 1.0, 1.0, two_fifths, three_fifths, 0.0, tenth];
                match world.damage_key(hit.source) {
                    Some(KEY_74FD | KEY_0CCE) => (w[0], w[1], w[2], w[7]) = (tenth, FIFTH, half, 0.0),
                    Some(KEY_DC0A) => {
                        radius = 60.0;
                        (w[0], w[1], w[2], w[3], w[4], w[5]) = (0.0, 0.0, 1.0, 0.0, 1.0, half);
                    }
                    Some(KEY_2231 | KEY_E0B9) => {
                        radius = 80.0;
                        (w[0], w[1], w[2], w[3], w[4], w[5]) = (tenth, tenth, tenth, tenth, tenth, 1.0);
                    }
                    Some(KEY_7F01) => (w[0], w[1], w[2], w[3], w[7]) = (0.0, FIFTH, FIFTH, half, 0.0),
                    _ => {}
                }
                let edge = radius * tenth;
                judge(near(radius * radius, edge * edge), w, false)
            }
            _ => {
                let mut w = [0.0f32; 8];
                let Some(key) = world.damage_key(hit.source) else {
                    w[7] = 1.0;
                    return world.has_label(hit.source, LABEL_2B8D).then_some(Judging { scorer: Scorer::Behind, weights: w, keep: true });
                };
                match key {
                    KEY_CE27 => {
                        w[7] = 1.0;
                        judge(Scorer::Behind, w, true)
                    }
                    KEY_DC0A => {
                        (w[2], w[4], w[5]) = (1.0, 1.0, half);
                        judge(near(3600.0, 36.0), w, false)
                    }
                    KEY_1693 => {
                        w = [FIFTH, two_fifths, 1.0, 1.0, two_fifths, three_fifths, 0.0, tenth];
                        judge(near(1600.0, 16.0), w, false)
                    }
                    KEY_B7F0 | KEY_5434 => {
                        w[2] = 1.0;
                        judge(line(25600.0, f(0x3F4C_CCCD)), w, true)
                    }
                    KEY_2231 | KEY_E0B9 => {
                        w[5] = 1.0;
                        judge(near(6400.0, 64.0), w, true)
                    }
                    KEY_74FD | KEY_0CCE => {
                        (w[0], w[1]) = (1.0, FIFTH);
                        judge(line(19600.0, f(0x3F75_C28F)), w, true)
                    }
                    KEY_7F01 => {
                        (w[0], w[1]) = (FIFTH, 1.0);
                        judge(line(19600.0, f(0x3F6B_851F)), w, true)
                    }
                    _ => None,
                }
            }
        }
    }
}

impl Store {
    /// `0x589A50` (the hit on the stack, `ret 4`): the suspect who is to blame for the hit, 0 for nobody. Nothing for a hit
    /// on a projectile or of damage class 2. A class 1 hit takes the answer kept for its parent when there is one. Else
    /// [`Judging::of`] says how [`pick_suspect`] chooses, and an answer other than 0 is kept under the hit's instigator when
    /// the judging keeps.
    pub fn blame(&mut self, world: &dyn BlameWorld, hit: &Hit) -> u32 {
        if world.has_projectile_physics(hit.target) || hit.kind == 2 {
            return 0;
        }
        if hit.kind == 1 {
            if let Some(who) = self.blamed.get(hit.parent, self.frames).filter(|w| *w != 0) {
                return who;
            }
        }
        let Some(j) = Judging::of(world, hit) else { return 0 };
        let who = pick_suspect(world, hit, &j.scorer, &j.weights);
        if hit.instigator != 0 && who != 0 && j.keep {
            self.blamed.put(hit.instigator, who, &mut self.frames);
        }
        who
    }
}

// ─── who has just done something hostile ────────────────────────────────────────────────────────────────────────────────

/// What a guid did: the countdown of its `Suspect` row that is set, by its index (`0x589560`'s `eax`, and the melee's own
/// write at `0x4CD746`). [`pick_suspect`] weighs the countdowns that still run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Deed {
    /// 0: fired a gun whose ammunition's `DamageKey` is none of the two below, or missing (`0x519705`, `0x51B3B3`,
    /// `0x51EEAC`, `0x51EFF3`, `0x69E96C`, `0x6F76E2`: the six ask the weapon's row alike).
    FiredGun = 0,
    /// 1: fired a gun of `DamageKey` `BulletLarge`.
    FiredLargeCalibre = 1,
    /// 2: fired a gun of `DamageKey` `Rocket` or `RocketLarge`.
    FiredRocket = 2,
    /// 3: used a weapon of type 1 (`RuntimeWeapon +0x26 & 3`), a thrown one.
    Threw = 3,
    /// 4: used a weapon of type 2, a trigger.
    Triggered = 4,
    /// 5: called in airstrike ordnance (`0x62945C`, in `0x6291A0`, when it has an owner).
    CalledAirstrike = 5,
    /// 6: struck in melee (`0x4CD746`, inline: 1 second).
    Melee = 6,
    /// 7: the source of a record with `flags & 0x1F == 4` that moves faster than 4 (`0x58C01F`, in `0x58B880`; a vehicle's
    /// source is taken from `0x5362E0` there).
    DroveFast = 7,
}

/// `0xB9B694`: the seconds a countdown is set to, by [`Deed`].
const DEED_SECONDS: [f32; 8] = [1.0, 2.0, 6.0, 6.0, 2.0, 15.0, 1.0, 3.0];

/// The `Suspect` container as `0x589560` and `0x589470` use it: a key table whose held slots each have a row of eight
/// countdowns (`0x17C05C0`, the generic component map of probe `0x64A090`, insert `0x64A600` and remove `0x64A0D0`).
pub trait SuspectRows {
    /// `[0x17C05C8]`: how many slots there are.
    fn slots(&self) -> usize;
    /// The guid and row of slot `i`, none for an empty slot.
    fn slot(&self, i: usize) -> Option<(u32, [f32; 8])>;
    /// `0x5857E0`: the row of `guid`.
    fn find(&self, guid: u32) -> Option<[f32; 8]>;
    /// `0x64A600`: a held guid's row is overwritten, else the guid is added with it.
    fn put(&mut self, guid: u32, row: [f32; 8]);
    /// `0x64A0D0` on the slot of `guid`: the slot is emptied and the keys of the run after it are placed again.
    fn remove(&mut self, guid: u32);
}

/// `0x589560` (`eax` = the deed, -1 for none; the guid on the stack): the guid's countdown for the deed is set to its
/// seconds. A guid without a row gets one, zero but for that; with no deed it gets a row of zeros, which the next run down
/// removes.
pub fn accuse(rows: &mut dyn SuspectRows, guid: u32, deed: Option<Deed>) {
    let set = |row: &mut [f32; 8], d: Deed| row[d as usize] = DEED_SECONDS[d as usize];
    match rows.find(guid) {
        Some(mut row) => {
            if let Some(d) = deed {
                set(&mut row, d);
                rows.put(guid, row);
            }
        }
        None => {
            let mut row = [0.0; 8];
            if let Some(d) = deed {
                set(&mut row, d);
            }
            rows.put(guid, row);
            log_once!("[unported] 0x00665590 is told of a new Suspect row (with [0x00CFB58A] set)");
        }
    }
}

/// `0x589470` (`dt` on the stack): every countdown above `dt` loses it and every other one, a NaN too, is 0; a row with no
/// countdown above `dt` is removed, and the same slot is looked at again, as the removal may have moved a row into it.
pub fn run_down_suspects(rows: &mut dyn SuspectRows, dt: f32) {
    let mut i = 0;
    while i < rows.slots() {
        let Some((guid, mut row)) = rows.slot(i) else {
            i += 1;
            continue;
        };
        let mut runs = false;
        for t in &mut row {
            if *t > dt {
                *t -= dt;
                runs = true;
            } else {
                *t = 0.0;
            }
        }
        rows.put(guid, row);
        if runs {
            i += 1;
        } else {
            rows.remove(guid);
        }
    }
}

// ─── the record a hit leaves ────────────────────────────────────────────────────────────────────────────────────────────

/// What the maker of a hit's record asks of the world, beside what the blame does.
pub trait HitWorld: BlameWorld {
    /// `0x432740`, `0x433EB0`: the object of `guid` and its box in its own axes.
    fn object_box(&self, guid: u32) -> Option<ObjectBox>;
}

/// `[0xB9C174]`, `[0xB97744]`, `[0xB92B58]`: a small hit is heard a share of its object's size.
const HEARD_LEAST: f32 = 10.0;
const RANGE_PER_SIZE: f32 = 4.0;
const SMALL_SHARE: f32 = f32::from_bits(0x3DCC_CCCD);
/// `[0xB984AC]`: no hit is heard farther than this.
const HEARD_MOST: f32 = 50.0;
/// `[0xB92870]`: the amount the record of a class 3 hit on [`Record::is_own_call`] has.
const BLOWN_AMOUNT: f32 = 100.0;

impl Hit {
    /// `0x58A6C5..0x58A724`: the hit a 64-byte slot of the damage queue tells of: at its `+0x30`, the way of its `+0x24`, the
    /// struck object, the words `+0x18`, `+0x1C`, `+0x20`, the amount, and the class of bits 3 to 5 of `+0x3C`, sign extended.
    pub fn of_damage_slot(slot: &[u8; 64]) -> Hit {
        let w = |o: usize| u32::from_le_bytes([slot[o], slot[o + 1], slot[o + 2], slot[o + 3]]);
        let v = |o: usize| [w(o), w(o + 4), w(o + 8)].map(f32::from_bits);
        Hit {
            at: v(0x30),
            way: v(0x24),
            target: w(0x00),
            instigator: w(0x18),
            source: w(0x1C),
            parent: w(0x20),
            amount: f32::from_bits(w(0x08)),
            kind: (((w(0x3C) << 26) as i32) >> 29) as u32,
        }
    }

    /// `0x58A406..0x58A52F`: what `0x588D90` is asked for: a record on the struck object with the flags 0x23 and the
    /// `Stimulus` row of the object. The range is 1 with a row or without an object; else four times the diagonal of its
    /// box, times a tenth of the root of the amount when that root is below 10, and at least 1.
    pub fn making(&self, world: &dyn HitWorld) -> Making {
        let root = self.amount.sqrt();
        let row = world.stimulus_row(self.target);
        let mut range = ONE;
        if row.is_none() {
            if let Some(b) = world.object_box(self.target) {
                let d = b.max - b.min;
                let squared = (d.z * d.z + d.y * d.y) + d.x * d.x;
                range = (f64::from(squared).sqrt() * f64::from(RANGE_PER_SIZE)) as f32;
                if HEARD_LEAST > root {
                    range = (range * root) * SMALL_SHARE;
                }
                if ONE > range {
                    range = ONE;
                }
            }
        }
        Making { guid: self.target, flags: 0x23, flags2: 0, range, row }
    }
}

impl Record {
    /// `0x5441A0` (slot body `0x4A42B0`): whether the flags word has bit 0 clear, bit 1 set and bits 2 to 4 clear
    /// (`[0x2460724]` = 0x1E).
    pub fn is_own_call(flags: u32) -> bool {
        flags & 1 == 0 && flags & 0x1E == 2
    }
}

impl Store {
    /// `0x58A3E0` (the hit on the stack, `ret`): the record of a hit for the soldiers to notice, none for a hit on a
    /// projectile. [`Hit::making`] is made, then [`Store::write_hit`] fills in what the hit says.
    pub fn hear_hit(&mut self, world: &dyn HitWorld, client: bool, hit: &Hit) -> Option<RecId> {
        if world.has_projectile_physics(hit.target) {
            return None;
        }
        let id = self.make(world, client, hit.making(world))?;
        self.write_hit(world, id, hit);
        Some(id)
    }

    /// `0x58A539..0x58A5FC`: the record is heard from twice the root of the amount plus 10, at most 50, when that is farther
    /// than it was; its `+0x80` is 2, its owner the struck object, its source the hit's; `+4` bit 3 when the source is a
    /// projectile; `+0x28` the way of the blow, `+0x34` the amount (100 for a class 3 hit on a person whose own record is
    /// [`Record::is_own_call`]), `+0x38` who is blamed ([`Store::blame`]).
    pub fn write_hit(&mut self, world: &dyn HitWorld, id: RecId, hit: &Hit) {
        let mut amount = hit.amount;
        if hit.kind == 3 {
            // `0x58A596`: the record of the struck object's own id (`0x58C5D0`)
            if self.find(hit.target as i32).and_then(|r| self.record(r)).is_some_and(|r| Record::is_own_call(r.flags)) {
                amount = BLOWN_AMOUNT;
            }
        }
        let projectile = world.has_projectile_physics(hit.source);
        let Some(r) = self.record_mut(id) else { return };
        let mut heard = hit.amount.sqrt() * TWO + HEARD_LEAST;
        // `0x58A55B` COMISS 50, heard: a heard distance that is not below 50, NaN too, is 50
        if HEARD_MOST.partial_cmp(&heard) != Some(std::cmp::Ordering::Greater) {
            heard = HEARD_MOST;
        }
        if heard > r.heard {
            r.heard = heard;
        }
        r.timers[2] = TWO;
        r.owner = hit.target;
        r.source = hit.source;
        if projectile {
            r.flags2 |= 8;
        }
        // `0x58A5D9..0x58A5EF`: the way goes through `fld` and `fstp`
        r.sound = hit.way.map(fld_fstp);
        r.amount = amount;
        let who = self.blame(world, hit);
        if let Some(r) = self.record_mut(id) {
            r.blamed = who;
        }
    }

    /// `0x58A610` (a byte on the stack, `ret`; `0x58A800` passes `dt == 0`): the damage queue's messages of this frame,
    /// `waiting` of them (`[0x1194450 + 4 * ~[0xED9C68]]`, 0 while `[0x11A4870]` is set). Each one that hit a whole object or
    /// its first link (`+0x0C` not above 0) goes to `hear` (`0x58A3E0`), unless the call only drains, or more than 20 wait
    /// and the struck object has no record.
    pub fn hear_hits(&mut self, waiting: i32, drain: bool, slots: &[[u8; 64]], hear: &mut dyn FnMut(&mut Store, &Hit)) {
        let crowded = waiting > 20;
        for slot in slots {
            let link = i32::from_le_bytes([slot[0x0C], slot[0x0D], slot[0x0E], slot[0x0F]]);
            let hit = Hit::of_damage_slot(slot);
            if drain || link > 0 || (crowded && self.find(hit.target as i32).is_none()) {
                continue;
            }
            hear(self, &hit);
        }
    }
}

#[cfg(test)]
mod fn_vectors_r4_killstats {
    use super::{RecId, Store, TABLE_SLOTS};
    use crate::fn_vectors_support::{load, returned, word};

    #[test]
    fn fn_0058c5d0_find() {
        let v = load(include_str!("../tests/fn_vectors/0058c5d0.vec"), "0x0058c5d0");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len() >= 8, other), (true, 0));
        for c in ok {
            let mut s = Store::default();
            // the spec gives slots 292 on of the table; a miss reads the word 0
            for i in 0..3 {
                let value = word(&c.inputs[2], 4 * i) as usize;
                let slot = 292 + i;
                assert!(slot < TABLE_SLOTS);
                s.keys[slot] = word(&c.inputs[1], 4 * i);
                s.vals[slot] = Some(RecId(value));
            }
            assert_eq!(c.output_u32(0), s.find(c.input_u32(0) as i32).map_or(0, |r| r.0 as u32), "case {}", c.index);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 60.0;

    /// The record of "VZ Soldier" as it is stored.
    fn soldier() -> Shows {
        let words = [0x4000_0000u32, 0, 0, 0x3F80_0000, 0x3F59_999A, 0x3F26_6666];
        let mut b = [0u8; 24];
        for (i, w) in words.iter().enumerate() {
            b[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        Shows { guid: 7, sight: [90.0, 2.5], modifier: Some(Modifier::from_le(&b)), gait: 0, upright: true, speed: 0.0, player: false, dead: false, armed: true }
    }

    /// A soldier who stands still is not heard and is seen from 76.5 m; armed he is on the third list (read live, scene
    /// `ai/soldier_aimpoint_snap` at 9 s: 76.50, 0.00, list 2). A player is on the first.
    #[test]
    fn a_standing_soldier_is_looked_at_seldom() {
        let mut all = Stimuli::default();
        for _ in 0..240 {
            all.tick(&[soldier(), Shows { guid: 8, player: true, ..soldier() }], DT, &mut || 0.5);
        }
        let s = all.of(7).copied().unwrap_or_else(|| unreachable!());
        assert_eq!((s.seen, s.heard, s.list), (76.5, 0.0, 2));
        assert_eq!(all.of(8).map(|s| s.list), Some(0));
        let runs = Shows { gait: 3, speed: 16.0, ..soldier() };
        assert_eq!((runs.list(9.0), runs.list(0.1)), (1, 1));
        assert_eq!(runs.modifier.map(|m| m.apply(runs.sight, 3, true)), Some([90.0, 5.0]));
        assert_eq!((Shows { armed: false, ..soldier() }).list(9.0), 3);
    }

    /// Whoever is new in the world sees him 1.8 s later (the original: 1.88 s, scene `ai/soldier_takes_cover`).
    #[test]
    fn the_third_list_waits_1_8_seconds() {
        let mut looks = Looks::default();
        let first = (1..600).find(|_| looks.due(DT)[2]);
        assert_eq!(first, Some(109));
        assert!(looks.due(DT)[0] && !looks.due(DT)[1]);
    }
}

/// The exe's own bytes against the store: each test reads the vectors file `mercs2_probe fn-vectors` wrote for a spec in
/// `tests/fn_vectors/`, builds the port's inputs from the case, calls the port's item and compares every captured word.
#[cfg(test)]
mod fn_vectors_stimulus3 {
    use super::*;
    use crate::fn_vectors_support::{load, returned, word};

    /// The allocator's first block (`0x0C000000`), which is every new record's address in a case.
    const BLOCK: u32 = 0x0C00_0000;
    /// `0x17B6FB8`: the head of list 0 in the exe.
    const HEADS: u32 = 0x017B_6FB8;

    fn f(b: &[u8], o: usize) -> f32 {
        f32::from_bits(word(b, o))
    }

    /// The world of spec `00588d90.yaml`: `0x665AF0` answers from the block at `0x017C9000` (its first byte, then the 0x20 bytes it
    /// leaves) and the Stimulus table at `0x17BD320` holds the keys `skeys` and the rows `srows` (four slots, a row of 8 bytes each).
    struct SpecPlaces<'a> {
        tr: &'a [u8],
        skeys: &'a [u8],
        srows: &'a [u8],
    }

    impl Places for SpecPlaces<'_> {
        fn transform(&self, _guid: u32) -> Option<Transform> {
            (self.tr[0] != 0).then(|| Transform { pos: [f(self.tr, 4), f(self.tr, 8), f(self.tr, 12)], stamp: word(self.tr, 16), rot: [f(self.tr, 20), f(self.tr, 24), f(self.tr, 28), f(self.tr, 32)] })
        }

        /// `0x5857E0`: the probe `0x64A090` (start `guid mod 4`, a slot of -1 ends it) and the row at `(slot & 3) * 8`.
        fn stimulus_row(&self, guid: u32) -> Option<[f32; 2]> {
            let mut slot = guid as usize % 4;
            for _ in 0..4 {
                match word(self.skeys, 4 * slot) {
                    k if k == guid => return Some([f(self.srows, 8 * slot), f(self.srows, 8 * slot + 4)]),
                    0xFFFF_FFFF => return None,
                    _ => slot = (slot + 1) % 4,
                }
            }
            None
        }
    }

    /// The store of a case before the call, from the case's inputs; `d` is how many arguments fewer the spec has before its globals
    /// than `00588d90.yaml` (five: guid, flags, flags2, range, row).
    fn store_of(c: &mercs2_formats::fn_vectors::Case, d: usize) -> Store {
        let (pool, nexts) = (&c.inputs[13 - d], &c.inputs[14 - d]);
        let mut s = Store::default();
        s.system.running = true;
        s.system.records = word(&c.inputs[15 - d], 0) as i32;
        s.system.ready = c.inputs[16 - d][0] != 0;
        s.table_count = word(&c.inputs[17 - d], 0) as i32;
        s.system.pool = Some(IdPool { next: (0..8).map(|i| u16::from_le_bytes([nexts[2 * i], nexts[2 * i + 1]])).collect(), base: word(pool, 4) as i32, first: word(pool, 8), last: word(pool, 12) });
        for i in 0..4 {
            s.keys[248 + i] = word(&c.inputs[18 - d], 4 * i);
        }
        s
    }

    /// The captures after the call, from output `o` (the record's 0x98 bytes; then `[0x1175E48]`, `[0x1175E50]`, `[0x17B6FF8]`, the
    /// list heads, the id table's keys and values at slots 248 and 705, the pool's address and the pool), against the store.
    fn compare_store(c: &mercs2_formats::fn_vectors::Case, s: &Store, got: Option<RecId>, o: usize) {
        assert_eq!(s.system.records as u32, word(&c.outputs[o + 1], 0), "case {} [0x1175E48]", c.index);
        assert_eq!(u8::from(s.system.ready), c.outputs[o + 2][0], "case {} [0x1175E50]", c.index);
        assert_eq!(s.table_count as u32, word(&c.outputs[o + 3], 0), "case {} [0x17B6FF8]", c.index);
        let heads = &c.outputs[o + 4];
        for l in 0..4 {
            let (mine, count) = (s.list(l).len() as u32, word(heads, 16 * l + 12));
            assert_eq!(mine, count, "case {} list {l} count", c.index);
        }
        for i in 0..8 {
            assert_eq!(s.keys[248 + i], word(&c.outputs[o + 5], 4 * i), "case {} key {}", c.index, 248 + i);
            assert_eq!(u32::from(s.vals[248 + i].is_some()) * BLOCK, word(&c.outputs[o + 6], 4 * i), "case {} value {}", c.index, 248 + i);
        }
        for i in 0..4 {
            assert_eq!(s.keys[705 + i], word(&c.outputs[o + 7], 4 * i), "case {} key {}", c.index, 705 + i);
            assert_eq!(u32::from(s.vals[705 + i].is_some()) * BLOCK, word(&c.outputs[o + 8], 4 * i), "case {} value {}", c.index, 705 + i);
        }
        let pool = s.system.pool.as_ref().expect("the pool stays");
        let exe_pool = &c.outputs[o + 10];
        assert_eq!((pool.first, pool.last, pool.base as u32), (word(exe_pool, 8), word(exe_pool, 12), word(exe_pool, 4)), "case {} the id pool", c.index);
        let Some(id) = got else { return };
        let rec = s.record(id).expect("the record is held");
        let want = &c.outputs[o];
        for (i, (g, w)) in rec.to_bytes().chunks(4).zip(want.chunks(4)).enumerate() {
            if (0x88..0x94).contains(&(4 * i)) {
                continue;
            }
            assert_eq!(word(g, 0), word(w, 0), "case {} record +{:#x}", c.index, 4 * i);
        }
        let list = rec.list as usize;
        let head = HEADS + 16 * list as u32;
        assert_eq!((word(want, 0x88), word(want, 0x8C), word(want, 0x90)), (head, head, BLOCK), "case {} the node", c.index);
        assert_eq!((word(heads, 16 * list), word(heads, 16 * list + 4), word(heads, 16 * list + 8)), (BLOCK + 0x88, BLOCK + 0x88, 0), "case {} the head", c.index);
        assert_eq!(s.list(list), [id]);
    }

    /// `0x588D90`, `0x589000`, `0x5891C0`, `0x589060`, `0x58C980`, `0x588ED0`, `0x579830`, `0x5892A0`, the record's 0x98 bytes (the
    /// list node's three words checked against the list head), the counters, the id table and the id pool, in every case.
    #[test]
    fn fn_00588d90_make() {
        let v = load(include_str!("../tests/fn_vectors/00588d90.vec"), "0x00588d90");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (v.cases.len(), 0));
        let (mut made, mut none, mut probed, mut from_row, mut from_range) = (0, 0, 0, 0, 0);
        for c in ok {
            let mut s = store_of(c, 0);
            let places = SpecPlaces { tr: &c.inputs[19], skeys: &c.inputs[9], srows: &c.inputs[11] };
            let row = (c.inputs[4].len() == 8).then(|| [f(&c.inputs[4], 0), f(&c.inputs[4], 4)]);
            let client = c.inputs[6][0] != 0;
            let want = Making { guid: word(&c.inputs[0], 0), flags: word(&c.inputs[1], 0), flags2: word(&c.inputs[2], 0), range: f(&c.inputs[3], 0), row };
            let got = s.make(&places, client, want);
            let exe = c.output_u32(0);
            assert_eq!(exe != 0, got.is_some(), "case {} the answer", c.index);
            if got.is_none() {
                none += 1;
            } else {
                made += 1;
                assert_eq!(exe, BLOCK);
            }
            compare_store(c, &s, got, 1);
            if got.is_some() && s.keys[248] != 0 && word(&c.inputs[18], 0) != 0 {
                probed += 1;
            }
            if got.is_some() && (row.is_some() || places.stimulus_row(word(&c.inputs[0], 0)).is_some()) {
                from_row += 1;
            } else if got.is_some() {
                from_range += 1;
            }
        }
        assert!(made > 40 && none > 30, "both answers are reached: {made} {none}");
        assert!(probed > 0 && from_row > 20 && from_range > 0, "the probe and both range sources are reached: {probed} {from_row} {from_range}");
    }

    /// `0x58A760` with `0x4F10D0` (the message to the players) replaced by `ret 4` in the spec: the record it makes, whole, and the
    /// store, in every case; the owner/guid choice and both flag words are reached.
    #[test]
    fn fn_0058a760_make_call() {
        let v = load(include_str!("../tests/fn_vectors/0058a760.vec"), "0x0058a760");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (v.cases.len(), 0));
        let (mut made, mut none, mut owner_used, mut byte_set) = (0, 0, 0, 0);
        for c in ok {
            let mut s = store_of(c, 1);
            let places = SpecPlaces { tr: &c.inputs[18], skeys: &c.inputs[8], srows: &c.inputs[10] };
            let (guid, owner, byte, source) = (word(&c.inputs[0], 0), word(&c.inputs[1], 0), word(&c.inputs[2], 0) as u8 != 0, word(&c.inputs[3], 0));
            let got = s.make_call(&places, c.inputs[5][0] != 0, guid, owner, byte, source);
            if got.is_some() {
                made += 1;
                owner_used += usize::from(guid == 0);
                byte_set += usize::from(byte);
            } else {
                none += 1;
            }
            compare_store(c, &s, got, 0);
        }
        assert!(made > 10 && none > 5 && owner_used > 0 && byte_set > 0, "{made} {none} {owner_used} {byte_set}");
    }
}

/// The review's tests of the four functions the first round left untested (`0x58CBE0`, `0x589310`, `0x589220`, `0x58B1B0`): the
/// vectors files `mercs2_probe fn-vectors` wrote for the specs beside them, against the port's own items.
#[cfg(test)]
mod fn_vectors_stimulus3_review {
    use super::*;
    use crate::fn_vectors_support::{load, returned, same_f32, word};
    use mercs2_core::random::Lcg;

    fn f(b: &[u8], o: usize) -> f32 {
        f32::from_bits(word(b, o))
    }

    /// The record of a case's 0x98 bytes as the port holds it (the inverse of [`Record::to_bytes`]; the list node is not kept).
    fn record_of(b: &[u8]) -> Record {
        let v3 = |o: usize| [f(b, o), f(b, o + 4), f(b, o + 8)];
        Record {
            flags: word(b, 0x00),
            flags2: word(b, 0x04),
            at: v3(0x08),
            stamp: word(b, 0x14),
            rot: [f(b, 0x18), f(b, 0x1C), f(b, 0x20), f(b, 0x24)],
            sound: v3(0x28),
            amount: f(b, 0x34),
            blamed: word(b, 0x38),
            word_3c: f(b, 0x3C),
            id: word(b, 0x40) as i32,
            owner: word(b, 0x44),
            source: word(b, 0x48),
            bits: word(b, 0x4C),
            kind: word(b, 0x50),
            list: word(b, 0x54) as i32,
            seen: f(b, 0x58),
            heard: f(b, 0x5C),
            age: f(b, 0x60),
            life: f(b, 0x64),
            centre: v3(0x68),
            centred: b[0x74],
            timers: v3(0x78),
            live: b[0x84],
        }
    }

    /// The calls a case's `calls` capture holds: per call the stub's index and its argument words (`nargs[stub]` of them; none of
    /// these stubs record bytes behind a pointer).
    fn calls_of(b: &[u8], nargs: &[usize]) -> Vec<(u32, Vec<u32>)> {
        let mut out = Vec::new();
        let mut at = 4;
        for _ in 0..word(b, 0) {
            let stub = word(b, at);
            let args: Vec<u32> = (0..nargs[stub as usize]).map(|i| word(b, at + 8 + 4 * i)).collect();
            at += 8 + 4 * args.len();
            out.push((stub, args));
        }
        assert_eq!(at, b.len(), "the calls capture is read to its end");
        out
    }

    /// The words of the record at the float offsets are the exe's up to the invalid-operation NaN pair (`same_f32`); every other
    /// word is bit for bit.
    fn compare_record(c: &mercs2_formats::fn_vectors::Case, got: &Record, exe: &[u8]) {
        for (i, (g, w)) in got.to_bytes().chunks(4).zip(exe.chunks(4)).enumerate() {
            let o = 4 * i;
            if (0x88..0x94).contains(&o) {
                continue;
            }
            let float = matches!(o, 0x08..=0x14 | 0x18..=0x24 | 0x28..=0x3C | 0x58..=0x70 | 0x78..=0x80);
            let ok = if float { same_f32(word(w, 0), f32::from_bits(word(g, 0))) } else { word(g, 0) == word(w, 0) };
            assert!(ok, "case {} record +{o:#x}: the port {:#010x}, the exe {:#010x}", c.index, word(g, 0), word(w, 0));
        }
    }

    /// `0x58CBE0`: the window of the id table's keys and values a case gives, in a port store; slots outside the windows hold 0.
    fn table_window(s: &mut Store, c: &mercs2_formats::fn_vectors::Case, (keys, vals): (usize, usize), (keys_hi, vals_hi): (usize, usize)) {
        for i in 0..14 {
            s.keys[i] = word(&c.inputs[keys], 4 * i);
            s.vals[i] = Some(RecId(word(&c.inputs[vals], 4 * i) as usize));
        }
        for i in 0..4 {
            s.keys[0x510 + i] = word(&c.inputs[keys_hi], 4 * i);
            s.vals[0x510 + i] = Some(RecId(word(&c.inputs[vals_hi], 4 * i) as usize));
        }
    }

    /// `0x58CBE0`, every case: the answer (`al`), the keys and values of both windows, the count; every word the function writes.
    #[test]
    fn fn_0058cbe0_table_erase() {
        let v = load(include_str!("../tests/fn_vectors/0058cbe0.vec"), "0x0058cbe0");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (v.cases.len(), 0));
        let (mut hit, mut miss, mut moved) = (0, 0, 0);
        for c in ok {
            let mut s = Store::default();
            table_window(&mut s, c, (1, 3), (2, 4));
            s.table_count = word(&c.inputs[5], 0) as i32;
            let before = s.keys;
            let got = s.table_erase(word(&c.inputs[0], 0));
            assert_eq!(u8::from(got), c.outputs[0][0], "case {} the answer", c.index);
            assert_eq!(s.table_count as u32, word(&c.outputs[5], 0), "case {} the count", c.index);
            for i in 0..14 {
                assert_eq!(s.keys[i], word(&c.outputs[1], 4 * i), "case {} key {i}", c.index);
                assert_eq!(s.vals[i].map_or(0, |r| r.0 as u32), word(&c.outputs[2], 4 * i), "case {} value {i}", c.index);
            }
            for i in 0..4 {
                assert_eq!(s.keys[0x510 + i], word(&c.outputs[3], 4 * i), "case {} key {}", c.index, 0x510 + i);
                assert_eq!(s.vals[0x510 + i].map_or(0, |r| r.0 as u32), word(&c.outputs[4], 4 * i), "case {} value {}", c.index, 0x510 + i);
            }
            if got {
                hit += 1;
                moved += usize::from(before.iter().zip(s.keys.iter()).filter(|(a, b)| a != b).count() > 1);
            } else {
                miss += 1;
            }
        }
        assert!(hit > 20 && miss > 20 && moved > 5, "{hit} {miss} {moved}");
    }

    /// `0x589310`, every case: the answer, the whole record, the game's random state; and the calls of 0x58B0E0 / 0x58B880 the exe
    /// made, against the branch the record's inputs take (`0x58935D..0x589394`, restated here as a check).
    fn age_case(c: &mercs2_formats::fn_vectors::Case) -> (bool, Record, u32, Vec<(u32, Vec<u32>)>) {
        let rec = record_of(&c.inputs[0]);
        let mut s = Store::default();
        s.slab.push(Some(rec));
        let mut lcg = Lcg::new(word(&c.inputs[2], 0));
        let alive = s.age(RecId(0), f(&c.inputs[1], 0), &mut || lcg.next_unit());
        (alive, s.slab[0].unwrap_or_default(), lcg.state, calls_of(&c.outputs[3], &[1, 3]))
    }

    fn compare_age(c: &mercs2_formats::fn_vectors::Case) {
        let (alive, rec, seed, calls) = age_case(c);
        assert_eq!(u8::from(alive), c.outputs[0][0], "case {} the answer", c.index);
        compare_record(c, &rec, &c.outputs[1]);
        assert_eq!(seed, word(&c.outputs[2], 0), "case {} the random state", c.index);
        let r = &c.inputs[0];
        let (flags, flags2, dt) = (word(r, 0), word(r, 4), f(&c.inputs[1], 0));
        let person = word(r, 0x44) != 0 && flags & 1 == 0 && flags2 & 0x10 == 0;
        let (first, second) = (f(r, 0x78) - dt, f(r, 0x7C) - dt);
        let skipped = word(r, 0x54) == 3 && !matches!(second.partial_cmp(&0.0), Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal));
        let want = if !person || skipped {
            vec![]
        } else if first > 0.0 {
            vec![(0, vec![calls.first().map_or(0, |c| c.1[0])])]
        } else {
            vec![(1, vec![calls.first().map_or(0, |c| c.1[0]), flags, flags2])]
        };
        assert_eq!(calls, want, "case {} the calls", c.index);
    }

    /// `0x589310` over every case, the list 3 rows with a NaN second timer included.
    #[test]
    fn fn_00589310_age() {
        let v = load(include_str!("../tests/fn_vectors/00589310.vec"), "0x00589310");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (v.cases.len(), 0));
        assert_eq!(ok.len(), 152);
        let (mut dead, mut alive, mut b0e0, mut b880, mut skipped) = (0, 0, 0, 0, 0);
        for c in ok {
            compare_age(c);
            dead += usize::from(c.outputs[0][0] == 0);
            alive += usize::from(c.outputs[0][0] != 0);
            let calls = calls_of(&c.outputs[3], &[1, 3]);
            b0e0 += calls.iter().filter(|x| x.0 == 0).count();
            b880 += calls.iter().filter(|x| x.0 == 1).count();
            skipped += usize::from(calls.is_empty());
        }
        assert!(dead > 10 && alive > 10 && b0e0 > 10 && b880 > 10 && skipped > 10, "{dead} {alive} {b0e0} {b880} {skipped}");
    }

    /// The nodes of the three records of `00589220.yaml` (record 0 at `0x17C9300`, 1 at `0x17C9400`, 2 at `0x17C9500`, each node at `+0x88`)
    /// and the list heads (`0x17B6FB8 + 16 * l`): list `l`'s records in the order the chain `{next, prev, record}` from the head gives.
    /// `next[i]` is the `+0x88` word of record `i` (the next node).
    fn chain(heads: &[u8], l: usize, next: [u32; 3]) -> Vec<RecId> {
        let head = 0x017B_6FB8 + 16 * l as u32;
        let mut order = Vec::new();
        let mut at = word(heads, 16 * l);
        while at != head {
            let i = match at {
                0x017C_9388 => 0,
                0x017C_9488 => 1,
                0x017C_9588 => 2,
                other => panic!("list {l}: the chain leaves the records at {other:#x}"),
            };
            order.push(RecId(i));
            assert!(order.len() <= 3, "list {l}: the chain does not end");
            at = next[i];
        }
        order
    }

    /// `0x589220` (the slot body `0x606C10`), every case: the table windows, the pool and its entries, both counts, the records'
    /// own words and every list as the exe's chain leaves it.
    #[test]
    fn fn_00589220_release() {
        let v = load(include_str!("../tests/fn_vectors/00589220.vec"), "0x00589220");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (v.cases.len(), 0));
        let (mut in_pool, mut out_of_pool, mut table_hit, mut middle, mut first_or_last) = (0, 0, 0, 0, 0);
        for c in ok {
            let mut s = Store::default();
            let rec = record_of(&c.inputs[1]);
            let mut recs = [rec, record_of(&c.inputs[2]), record_of(&c.inputs[3])];
            let next_in = [word(&c.inputs[1], 0x88), word(&c.inputs[2], 0x88), word(&c.inputs[3], 0x88)];
            for l in 0..4 {
                s.lists[l] = chain(&c.inputs[4], l, next_in);
            }
            for (i, r) in recs.iter_mut().enumerate() {
                r.list = (0..4).find(|l| s.lists[*l].contains(&RecId(i))).map_or(-1, |l| l as i32);
            }
            recs[0].list = rec.list;
            s.slab = recs.iter().map(|r| Some(*r)).collect();
            s.system.records = word(&c.inputs[8], 0) as i32;
            s.table_count = word(&c.inputs[9], 0) as i32;
            for i in 0..4 {
                s.keys[248 + i] = word(&c.inputs[10], 4 * i);
                s.vals[248 + i] = Some(RecId(word(&c.inputs[11], 4 * i) as usize));
                s.keys[705 + i] = word(&c.inputs[12], 4 * i);
                s.vals[705 + i] = Some(RecId(word(&c.inputs[13], 4 * i) as usize));
            }
            let pn = &c.inputs[7];
            s.system.pool = Some(IdPool {
                next: (0..16).map(|i| u16::from_le_bytes([pn[2 * i], pn[2 * i + 1]])).collect(),
                base: word(&c.inputs[6], 4) as i32,
                first: word(&c.inputs[6], 8),
                last: word(&c.inputs[6], 12),
            });
            let id = rec.id;
            let before = (s.table_count, s.lists.iter().map(Vec::len).collect::<Vec<_>>());
            s.release(RecId(0));
            let o = &c.outputs;
            assert_eq!(s.system.records as u32, word(&o[4], 0), "case {} [0x1175E48]", c.index);
            assert_eq!(s.table_count as u32, word(&o[5], 0), "case {} [0x17B6FF8]", c.index);
            for i in 0..4 {
                assert_eq!(s.keys[248 + i], word(&o[6], 4 * i), "case {} key {}", c.index, 248 + i);
                assert_eq!(s.vals[248 + i].map_or(0, |r| r.0 as u32), word(&o[7], 4 * i), "case {} value {}", c.index, 248 + i);
                assert_eq!(s.keys[705 + i], word(&o[8], 4 * i), "case {} key {}", c.index, 705 + i);
                assert_eq!(s.vals[705 + i].map_or(0, |r| r.0 as u32), word(&o[9], 4 * i), "case {} value {}", c.index, 705 + i);
            }
            let pool = s.system.pool.as_ref().expect("the pool stays");
            assert_eq!((pool.base as u32, pool.first, pool.last), (word(&o[10], 4), word(&o[10], 8), word(&o[10], 12)), "case {} the pool", c.index);
            let entries: Vec<u8> = pool.next.iter().flat_map(|e| e.to_le_bytes()).collect();
            assert_eq!(entries, o[11], "case {} the pool's entries", c.index);
            assert_eq!(c.inputs[1][..0x88], o[0][..0x88], "case {} the record's bytes before the node are unchanged", c.index);
            assert_eq!(word(&o[0], 0x90), 0, "case {} the record's node is cleared (+0x90)", c.index);
            let next_out = [word(&o[0], 0x88), word(&o[1], 0), word(&o[2], 0)];
            for l in 0..4 {
                let order = chain(&o[3], l, next_out);
                assert_eq!(order, s.list(l), "case {} list {l}", c.index);
                assert_eq!(word(&o[3], 16 * l + 12) as usize, s.list(l).len(), "case {} list {l} count", c.index);
            }
            if (-0x1000..0).contains(&id) {
                in_pool += 1;
            } else {
                out_of_pool += 1;
            }
            table_hit += usize::from(s.table_count < before.0);
            let in_list = rec.list as usize;
            middle += usize::from(before.1[in_list] == 3);
            first_or_last += usize::from(before.1[in_list] == 2);
        }
        assert!(in_pool > 10 && out_of_pool >= 3 && table_hit > 2 && middle > 0 && first_or_last > 1, "{in_pool} {out_of_pool} {table_hit} {middle} {first_or_last}");
    }

    /// The list `l` of `0058b1b0.yaml`'s four records (the node of record `i` at `0x17C9388 + 0x100 * i`) in the order of the chain
    /// `{next, prev, record}` from the head; `next[i]` is record `i`'s `+0x88` word.
    fn chain4(heads: &[u8], l: usize, next: [u32; 4]) -> Vec<RecId> {
        let head = 0x017B_6FB8 + 16 * l as u32;
        let mut order = Vec::new();
        let mut at = word(heads, 16 * l);
        while at != head {
            let i = ((at - 0x017C_9388) / 0x100) as usize;
            assert!(i < 4 && at == 0x017C_9388 + 0x100 * i as u32, "list {l}: the chain leaves the records at {at:#x}");
            order.push(RecId(i));
            assert!(order.len() <= 4, "list {l}: the chain does not end");
            at = next[i];
        }
        order
    }

    /// `0x58B1B0`, every case: the calls it makes (the stubs, in order, with their arguments), the frame counter, the expired ids, the
    /// four records (a released one by its flags, id, list and node), every list as the chain leaves it, the id table's four windows,
    /// the pool and both counts. Where the exe's stub for `0x58B450` / `0x58B410` stands in for the system's own stop or start, the pool
    /// and the ready byte are not compared (the stubs write nothing); the calls are.
    #[test]
    fn fn_0058b1b0_frame() {
        let v = load(include_str!("../tests/fn_vectors/0058b1b0.vec"), "0x0058b1b0");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (v.cases.len(), 0));
        let (mut stopped, mut started, mut idle, mut ran, mut released, mut kept_ids, mut full, mut zero) = (0, 0, 0, 0, 0, 0, 0, 0);
        for c in ok {
            let (dt, running, ready, client) = (f(&c.inputs[0], 0), c.inputs[1][0] != 0, c.inputs[2][0] != 0, c.inputs[3][0] != 0);
            let mut s = Store::default();
            s.system.running = running;
            s.system.ready = ready;
            s.frames = word(&c.inputs[4], 0);
            let exp_in = word(&c.inputs[5], 0) as usize;
            assert!(exp_in <= 4096, "case {}: {exp_in} expired ids would size the list", c.index);
            s.expired = vec![0; exp_in];
            let recs: Vec<Record> = (6..10).map(|i| record_of(&c.inputs[i])).collect();
            let next_in = [word(&c.inputs[6], 0x88), word(&c.inputs[7], 0x88), word(&c.inputs[8], 0x88), word(&c.inputs[9], 0x88)];
            for l in 0..4 {
                s.lists[l] = chain4(&c.inputs[10], l, next_in);
            }
            s.slab = recs.iter().map(|r| Some(*r)).collect();
            s.system.records = word(&c.inputs[14], 0) as i32;
            s.table_count = word(&c.inputs[15], 0) as i32;
            for (w, slot) in [248usize, 263, 278, 705].into_iter().enumerate() {
                for i in 0..4 {
                    s.keys[slot + i] = word(&c.inputs[16 + 2 * w], 4 * i);
                    s.vals[slot + i] = Some(RecId(word(&c.inputs[17 + 2 * w], 4 * i) as usize));
                }
            }
            let pn = &c.inputs[13];
            s.system.pool = Some(IdPool {
                next: (0..16).map(|i| u16::from_le_bytes([pn[2 * i], pn[2 * i + 1]])).collect(),
                base: word(&c.inputs[12], 4) as i32,
                first: word(&c.inputs[12], 8),
                last: word(&c.inputs[12], 12),
            });
            let mut lcg = Lcg::new(0);
            let mut made: Option<bool> = None;
            let order_before: Vec<RecId> = (0..4).flat_map(|l| s.lists[l].clone()).collect();
            s.frame(dt, client, &mut || lcg.next_unit(), &mut |_, z| made = Some(z));
            let o = &c.outputs;
            let stopped_now = ready && client && running;
            let started_now = running && !ready && !client;
            let mut want: Vec<(u32, Vec<u32>)> = Vec::new();
            if stopped_now {
                want.push((0, vec![]));
            }
            if started_now {
                want.push((1, vec![]));
            }
            if let Some(z) = made {
                want.push((2, vec![dt.to_bits()]));
                want.push((3, vec![]));
                want.push((4, vec![u32::from(z)]));
            }
            let gone: Vec<RecId> = order_before.iter().copied().filter(|r| s.slab[r.0].is_none()).collect();
            for r in &gone {
                want.push((5, vec![0x017C_9300 + 0x100 * r.0 as u32]));
            }
            let mut got = calls_of(&o[22], &[0, 0, 1, 0, 1, 1]);
            for g in got.iter_mut().filter(|g| g.0 == 4) {
                g.1[0] &= 0xFF;
            }
            assert_eq!(got, want, "case {} the calls", c.index);
            assert_eq!(made.is_some(), running && !(client), "case {} the system runs the frame", c.index);
            assert_eq!(s.frames, word(&o[20], 0), "case {} the frame counter", c.index);
            assert_eq!(s.expired.len() as u32, word(&o[17], 0), "case {} the expired count", c.index);
            let kept: Vec<u32> = (exp_in..s.expired.len()).map(|i| s.expired[i] as u32).collect();
            for (k, id) in kept.iter().enumerate() {
                let at = exp_in + k;
                let word_at = if at < 8 { word(&o[18], 4 * at) } else { word(&o[19], 4 * (at - 252)) };
                assert_eq!(*id, word_at, "case {} the expired id {at}", c.index);
            }
            for (i, r) in recs.iter().enumerate() {
                match s.record(RecId(i)) {
                    Some(now) => compare_record(c, now, &o[i]),
                    None => {
                        for w in (0..0x88).step_by(4).filter(|w| *w != 0x60 && *w != 0x80) {
                            assert_eq!(word(&o[i], w), word(&c.inputs[6 + i], w), "case {} released record {i} word {w:#x}", c.index);
                        }
                        assert_eq!(word(&o[i], 0x90), 0, "case {} released record {i} node cleared", c.index);
                        assert!(r.life <= r.age + dt || r.life.is_nan(), "case {} record {i} was due", c.index);
                    }
                }
            }
            let next_out = [word(&o[0], 0x88), word(&o[1], 0x88), word(&o[2], 0x88), word(&o[3], 0x88)];
            for l in 0..4 {
                assert_eq!(chain4(&o[4], l, next_out), s.list(l), "case {} list {l}", c.index);
                assert_eq!(word(&o[4], 16 * l + 12) as usize, s.list(l).len(), "case {} list {l} count", c.index);
            }
            assert_eq!(s.system.records as u32, word(&o[5], 0), "case {} [0x1175E48]", c.index);
            assert_eq!(s.table_count as u32, word(&o[6], 0), "case {} [0x17B6FF8]", c.index);
            for (w, slot) in [248usize, 263, 278, 705].into_iter().enumerate() {
                for i in 0..4 {
                    assert_eq!(s.keys[slot + i], word(&o[7 + 2 * w], 4 * i), "case {} key {}", c.index, slot + i);
                    assert_eq!(s.vals[slot + i].map_or(0, |r| r.0 as u32), word(&o[8 + 2 * w], 4 * i), "case {} value {}", c.index, slot + i);
                }
            }
            if !(stopped_now || started_now) {
                assert_eq!(u8::from(s.system.ready), o[21][0], "case {} the ready byte", c.index);
                let pool = s.system.pool.as_ref().expect("the pool stays");
                assert_eq!((pool.base as u32, pool.first, pool.last), (word(&o[15], 4), word(&o[15], 8), word(&o[15], 12)), "case {} the pool", c.index);
                let entries: Vec<u8> = pool.next.iter().flat_map(|e| e.to_le_bytes()).collect();
                assert_eq!(entries, o[16], "case {} the pool's entries", c.index);
            }
            stopped += usize::from(stopped_now);
            started += usize::from(started_now);
            idle += usize::from(made.is_none() && !stopped_now);
            ran += usize::from(made.is_some());
            released += gone.len();
            kept_ids += kept.len();
            full += usize::from(exp_in >= EXPIRED_CAPACITY && !gone.is_empty());
            zero += usize::from(dt == 0.0 && made.is_some());
        }
        assert!(stopped > 0 && started > 1 && idle > 2 && ran > 20 && released > 15 && kept_ids > 5 && full > 0 && zero > 1, "{stopped} {started} {idle} {ran} {released} {kept_ids} {full} {zero}");
    }

    /// `0x589060`, every case: the whole record, the id pool, and the call of 0x58B880 (stubbed) for a count above 0; ranges below
    /// 0.3, between, above 86400.0, 86401.0, NaN and the infinities are in the spec.
    #[test]
    fn fn_00589060_init() {
        let v = load(include_str!("../tests/fn_vectors/00589060.vec"), "0x00589060");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (v.cases.len(), 0));
        let (mut high, mut low, mut forever, mut counted, mut pooled, mut nan) = (0, 0, 0, 0, 0, 0);
        for c in ok {
            let mut rec = record_of(&c.inputs[0]);
            let (pool, nexts) = (&c.inputs[6], &c.inputs[7]);
            let mut ids = IdPool { next: (0..8).map(|i| u16::from_le_bytes([nexts[2 * i], nexts[2 * i + 1]])).collect(), base: word(pool, 4) as i32, first: word(pool, 8), last: word(pool, 12) };
            let (count, range) = (word(&c.inputs[3], 0) as i32, f(&c.inputs[4], 0));
            rec.init(word(&c.inputs[1], 0), word(&c.inputs[2], 0), count, range, &mut ids);
            compare_record(c, &rec, &c.outputs[0]);
            let exe_pool = &c.outputs[1];
            assert_eq!((ids.first, ids.last, ids.base as u32), (word(exe_pool, 8), word(exe_pool, 12), word(exe_pool, 4)), "case {} the id pool", c.index);
            let calls = calls_of(&c.outputs[2], &[3]);
            assert_eq!(calls.len(), usize::from(count > 0), "case {} the call of 0x58B880", c.index);
            if let Some(call) = calls.first() {
                assert_eq!(call.1[1..], [0, 0], "case {} the call's arguments", c.index);
            }
            high += usize::from(range > LONGEST_LIFE && range < FOREVER + 1.0e9);
            low += usize::from(range < SHORTEST_LIFE);
            forever += usize::from(range == FOREVER);
            counted += usize::from(count > 0);
            pooled += usize::from(count == 0 && ids.first != word(pool, 8));
            nan += usize::from(range.is_nan());
        }
        assert!(high > 4 && low > 4 && forever > 0 && counted > 4 && pooled > 4 && nan > 0, "{high} {low} {forever} {counted} {pooled} {nan}");
    }
}

#[cfg(test)]
mod fn_vectors_r5_suspect {
    use super::*;
    use crate::fn_vectors_support::{load, returned, word};

    /// A float word with the quiet bit of a NaN set: the harness's emulator keeps a signalling NaN's bits through `fld`,
    /// a processor quiets it, and the port follows the processor. Only for a row with a signalling NaN input.
    fn quieted(w: u32, snan: bool) -> u32 {
        if snan && f32::from_bits(w).is_nan() {
            w | 0x0040_0000
        } else {
            w
        }
    }

    /// `0x588D10` with `0x589000`, `0x5891C0` and `0x56F160` run as the exe has them: the record whole (the list node
    /// apart), the counters and the id pool.
    #[test]
    fn fn_00588d10_make_at() {
        let v = load(include_str!("../tests/fn_vectors/00588d10.vec"), "0x00588d10");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (v.cases.len(), 0));
        let (mut made, mut none) = (0, 0);
        for c in ok {
            let i = &c.inputs;
            let (tr, pool, nexts) = (&i[2], &i[10], &i[11]);
            let f = |b: &[u8], o: usize| f32::from_bits(word(b, o));
            let tr = Transform { pos: [f(tr, 0), f(tr, 4), f(tr, 8)], stamp: word(tr, 0x0C), rot: [f(tr, 0x10), f(tr, 0x14), f(tr, 0x18), f(tr, 0x1C)] };
            let snan = tr.pos.iter().any(|x| x.is_nan() && x.to_bits() & 0x0040_0000 == 0);
            let mut s = Store::default();
            s.system.running = true;
            s.system.records = word(&i[12], 0) as i32;
            s.system.ready = i[13][0] != 0;
            s.table_count = word(&i[14], 0) as i32;
            s.system.pool = Some(IdPool { next: (0..8).map(|k| u16::from_le_bytes([nexts[2 * k], nexts[2 * k + 1]])).collect(), base: word(pool, 4) as i32, first: word(pool, 8), last: word(pool, 12) });
            let want = MakingAt { flags: word(&i[0], 0), flags2: word(&i[1], 0), heard: f(&i[3], 0), seen: f(&i[4], 0), range: f(&i[5], 0), count: word(&i[6], 0) as i32 };
            let got = s.make_at(i[8][0] != 0, &tr, want);
            assert_eq!(c.output_u32(0) != 0, got.is_some(), "case {}: the answer", c.index);
            assert_eq!(s.system.records as u32, word(&c.outputs[2], 0), "case {} [0x1175E48]", c.index);
            assert_eq!(u8::from(s.system.ready), c.outputs[3][0], "case {} [0x1175E50]", c.index);
            assert_eq!(s.table_count as u32, word(&c.outputs[4], 0), "case {} [0x17B6FF8]", c.index);
            let ids = s.system.pool.as_ref().expect("the pool stays");
            let exe = &c.outputs[5];
            assert_eq!((ids.first, ids.last, ids.base as u32), (word(exe, 8), word(exe, 12), word(exe, 4)), "case {} the id pool", c.index);
            let Some(id) = got else {
                none += 1;
                continue;
            };
            made += 1;
            let port = s.record(id).expect("the record is held").to_bytes();
            for o in (0..Record::SIZE).step_by(4).filter(|o| !(0x88..0x94).contains(o)) {
                let loosened = snan && (0x08..=0x10).contains(&o);
                assert_eq!(quieted(word(&port, o), loosened), quieted(word(&c.outputs[1], o), loosened), "case {}: record +{o:#x}", c.index);
            }
        }
        assert!(made > 40 && none > 5, "{made} {none}");
    }
}
