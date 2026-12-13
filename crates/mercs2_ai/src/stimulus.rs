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
