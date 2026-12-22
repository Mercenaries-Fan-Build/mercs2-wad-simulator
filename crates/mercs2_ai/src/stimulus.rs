//! What a person gives others to see and to hear, and how often they look at him: the exe's stimulus records (0x88 bytes,
//! made at `0x588C80`, brought up to date at `0x58B880`) and the four lists they are kept in (`0x17B6FB8`, `0x588ED0`). Its
//! own file, as it belongs to whoever is seen and not to a mind.

use std::collections::BTreeMap;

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
        for (i, maker) in QUEUE_MAKERS.iter().enumerate() {
            if self.queues[i] == 0 {
                println!("[unported] 0x{maker:08X} makes the stimulus system's object for slot 0x{:08X}", 0xED9C60 + 4 * i);
            }
        }
        self.ready = true;
    }

    /// `0x58B5D0`: every one of the seven objects that is set is let go (the seven functions are not ported: each is logged),
    /// every slot becomes 0, and `ready` is cleared.
    pub fn release(&mut self) {
        for (slot, drop_fn) in QUEUE_DROPS {
            if self.queues[slot] != 0 {
                println!("[unported] 0x{drop_fn:08X} lets go of the stimulus system's object 0x{:08X}", self.queues[slot]);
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
            println!("[unported] 0x0058B340 clears the {} stimulus records", self.records);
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
