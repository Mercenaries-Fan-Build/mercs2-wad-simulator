//! The aim and the trigger of everyone who fights (`0x5627B0` on the record at `inner + 0x5C`): HumanCombat, HumanTakeCover
//! and the attacks of cars, tanks, boats and guns all call it. How long a burst and the pause after it are is the weapon's
//! `WeaponHint` (`0x587BC0`).
//!
//! Here for someone on foot. Not run: the shot at what his enemy stands behind (`0x5879E0`, logged), a mounted gun's arc
//! (`0x5873E0`), the thrown and the lock-on weapons' branches.

use mercs2_core::glam::Vec3;

use crate::mind::{Command, Known, MindWorld, Own};
use crate::place::Shot;
use crate::search::Struck;

/// `WeaponHint` (PC container `0x017BE348`, 52 bytes): how the AI is to use a weapon.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeaponHint {
    /// `+0x0C`, `+0x10`
    pub min_range: f32,
    pub range: f32,
    /// `+0x18`, `+0x1C`: the length of a burst and of the pause after it, at [`Self::range`].
    pub burst_on: f32,
    pub burst_off: f32,
    /// `+0x28`: how long it is aimed before the trigger goes down.
    pub charge: f32,
    /// `+0x2C`, `+0x30`: the same two at [`Self::min_range`]; -1 for no difference.
    pub burst_on_close: f32,
    pub burst_off_close: f32,
    /// `+0x20` is 1: one shot, no burst.
    pub single_shot: bool,
}

impl WeaponHint {
    /// The record from its 52 stored bytes.
    pub fn from_le(b: &[u8; 52]) -> WeaponHint {
        let w = |i: usize| f32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        WeaponHint {
            min_range: w(0x0C),
            range: w(0x10),
            burst_on: w(0x18),
            burst_off: w(0x1C),
            charge: w(0x28),
            burst_on_close: w(0x2C),
            burst_off_close: w(0x30),
            single_shot: b[0x20] == 1,
        }
    }

    /// `0x587BC0`: the burst and the pause at a distance.
    pub fn burst(&self, distance: f32) -> (f32, f32) {
        let t = ((distance - self.min_range) / (self.range - self.min_range)).clamp(0.0, 1.0);
        let between = |close: f32, far: f32| if close == -1.0 { far } else { (far - close) * t + close };
        let on = if self.single_shot { 0.0 } else { between(self.burst_on_close, self.burst_on) };
        (on, between(self.burst_off_close, self.burst_off))
    }
}

/// The weapon in the agent's hands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeaponFacts {
    pub guid: u32,
    pub hint: WeaponHint,
    /// `RuntimeWeapon +0x26` bit 4: its trigger is down.
    pub held: bool,
    /// `RuntimeWeapon +0x30` is 0: the magazine is empty (bit 6 of the weapon record's `+0x34`, written at `0x5858CD`).
    pub empty: bool,
    /// Less than 0.15 of the magazine is left (bit 5 of the weapon record's `+0x34`, `0x585912`, `0xB9C328`).
    pub low: bool,
}

/// Where the trigger is (`rec + 0xCC` bits 8..11).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Trigger {
    /// 0
    #[default]
    Up,
    /// 1: the way is clear.
    Ready,
    /// 2: the weapon is being charged.
    Charging,
    /// 3
    Down,
}

/// The aim record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aim {
    trigger: Trigger,
    /// `+0x30`: the rest of the burst; below 0 the time since it ended. [`FRESH`] before the first aim. DEPARTURE: the
    /// exe's is an `f32` (`0x563620`). A burst of 0.8 s is six times the rifle's 0.1333 s, so the clock must be out in the
    /// step the seventh round is due. The exe's uneven frames never meet that tie; steps of exactly 1/60 s always do, and
    /// 48 of them taken off an `f32` leave a rest above 0: one step more, and a seventh round.
    clock: f64,
    /// `+0x34`: the rest of the charge.
    charge: f32,
    /// `+0x6C`: until the way is looked at again.
    look: f32,
    /// `+0x70` bit 0: nothing is in the way.
    clear: bool,
    /// `+0x58`: what stood in the way when he last looked, 0 for nothing.
    blocker: u32,
    /// `+0xCC` byte 0 is 4: he is out of reach.
    far: bool,
    /// `+0x88`: no new order to reload while this is not below 0.
    reload_wait: f32,
}

/// The clock before the first aim is below this (`0xBEB8B8`).
const FRESH_BELOW: f64 = -999.0;
const FRESH: f64 = -1000.0;
/// The first burst comes this long after the first aim (`0xB9C650`).
const FIRST_DELAY: f32 = 1.5;
/// How often the way to the target is looked at (`0xB9B664`).
const LOOK_EVERY: f32 = 1.0;
/// What is in the way stands by the enemy when it is this near to him (`0xBA8990` times `0xB9C650`). The exe takes the reach
/// of the weapon's blast for the first of the two when that is more (weapon record `+0x1C`); here only a log line hangs on it.
const BESIDE_HIM: f32 = 3.0 * 1.5;
/// On foot he holds his fire when the target has not been sensed for this long (`0xB92874`).
const LOST: f32 = 2.0;
/// The actions a magazine is changed in, standing and walking.
pub(crate) const RELOAD_IDLE: u32 = 0x86F6_E3D4;
pub(crate) const RELOAD_RUN: u32 = 0x93CD_36F9;
/// An order to reload is given again after this long (`0xBBB99C`).
const RELOAD_AGAIN: f32 = 0.5;
/// Someone on foot shoots a tenth farther than the weapon's range (`0xDFDDBC`).
const ON_FOOT_REACH: f32 = 1.1;

impl Default for Aim {
    fn default() -> Aim {
        Aim { trigger: Trigger::Up, clock: FRESH, charge: 0.0, look: 0.0, clear: false, blocker: 0, far: false, reload_wait: 0.0 }
    }
}

impl Aim {
    /// One think of fighting `target`; `may_fire` is the fight's own word (`inner + 0x254` bit 0).
    pub fn run(&mut self, own: &Own, target: &Known, may_fire: bool, dt: f32, world: &mut dyn MindWorld, out: &mut Vec<Command>) -> Shot {
        let Some(weapon) = own.weapon else { return Shot::default() };
        self.far = false;
        if target.unseen >= LOST {
            self.trigger = Trigger::Up;
            if weapon.held {
                out.push(Command::Release { weapon: weapon.guid });
            }
        } else {
            self.look(own, target, dt, world);
            self.trigger(own, weapon, target, may_fire, dt, out);
        }
        Shot { clear: self.clear, far: self.far, down: self.trigger == Trigger::Down, over: self.clock <= 0.0 }
    }

    /// `0x56309F`..`0x5632DB`: something stopped the ray to his enemy: a thing, or one of his own men.
    fn stopped(&mut self, own: &Own, target: &Known, hit: &Struck, world: &mut dyn MindWorld) {
        let beyond = (hit.point - target.pos).length();
        let nearer_him = (hit.point - own.eyes).length() > beyond;
        // `0x562720`: the same thing as a second ago
        if self.blocker == hit.owner && nearer_him {
            world.unported("his call that something stands in his way", 0x56_2797);
        }
        self.blocker = hit.owner;
        if nearer_him && beyond <= BESIDE_HIM {
            world.unported("shooting at what his enemy stands behind", 0x58_79E0);
        }
    }

    /// One ray from his eyes to where he aims, every second (`0x562C79`..`0x562ED8`). What he senses has no say in it.
    fn look(&mut self, own: &Own, target: &Known, dt: f32, world: &mut dyn MindWorld) {
        self.look -= dt;
        if self.look > 0.0 {
            return;
        }
        self.look = LOOK_EVERY;
        let hit = world.in_the_way(own.guid, target.guid, own.eyes, target.pos);
        self.clear = hit.is_none();
        match hit {
            Some(hit) => self.stopped(own, target, &hit, world),
            None => self.blocker = 0,
        }
    }

    fn trigger(&mut self, own: &Own, weapon: WeaponFacts, target: &Known, may_fire: bool, dt: f32, out: &mut Vec<Command>) {
        self.reload_wait -= dt;
        self.charge -= dt;
        let mut fire = false;
        match self.trigger {
            Trigger::Up if self.clear => self.trigger = Trigger::Ready,
            Trigger::Charging => fire = self.charge <= 0.0,
            Trigger::Down => fire = true,
            _ => {}
        }
        let flat = Vec3::new(target.pos.x - own.pos.x, 0.0, target.pos.z - own.pos.z).length();
        let (on, off) = weapon.hint.burst(target.distance);
        if self.clock < FRESH_BELOW {
            self.clock = f64::from((FIRST_DELAY - off).min(0.0));
        }
        self.clock -= f64::from(dt);
        if weapon.held && (self.clock <= 0.0 || !fire) {
            out.push(Command::Release { weapon: weapon.guid });
            self.trigger = Trigger::Up;
            return;
        }
        // `0x563591`: the weapon was let go of by something else (an action of his body in which nobody fires)
        if !weapon.held && self.trigger == Trigger::Down {
            self.trigger = Trigger::Up;
        }
        let pausing = f64::from(-off) < self.clock;
        self.far = flat >= weapon.hint.range * ON_FOOT_REACH;
        if flat <= weapon.hint.min_range || self.far {
            self.trigger = Trigger::Up;
            return;
        }
        if !pausing && self.trigger == Trigger::Ready && self.clear {
            if weapon.hint.charge > 0.0 {
                self.charge = weapon.hint.charge;
                self.trigger = Trigger::Charging;
            } else {
                fire = true;
            }
        }
        // `0x5638EB`: with an empty magazine he lets go and puts in a new one; nobody fires meanwhile
        let reloading = matches!(own.action, RELOAD_IDLE | RELOAD_RUN);
        if weapon.empty {
            if weapon.held {
                out.push(Command::Release { weapon: weapon.guid });
                self.trigger = Trigger::Up;
                self.clock = 0.0;
            }
            if !reloading && self.reload_wait < 0.0 {
                self.reload_wait = RELOAD_AGAIN;
                out.push(Command::Reload { weapon: weapon.guid });
                return;
            }
        }
        if fire && may_fire && !reloading && !pausing && self.trigger != Trigger::Down {
            self.trigger = Trigger::Down;
            self.clock = f64::from(on);
            out.push(Command::Press { weapon: weapon.guid });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The VZ rifle's hint (`we-template 0x80006B64`): 0.8 s on and 3.2 s off at 12 m, 10.8 s off at its full range.
    #[test]
    fn the_rifles_burst_by_distance() {
        let words: [u32; 13] = [3, 1, 7, 0x3F80_0000, 0x428C_0000, 2, 0x3F4C_CCCD, 0x412C_CCCD, 0, 0, 0, 0x3F4C_CCCD, 0x3FE6_6666];
        let mut b = [0u8; 52];
        for (i, w) in words.iter().enumerate() {
            b[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        let h = WeaponHint::from_le(&b);
        assert_eq!((h.min_range, h.range, h.single_shot), (1.0, 70.0, false));
        let (on, off) = h.burst(12.0);
        assert!((on - 0.8).abs() < 1e-6 && (off - 3.2348).abs() < 1e-3, "{on} {off}");
        assert_eq!(h.burst(100.0), (0.8, 10.8));
    }
}
