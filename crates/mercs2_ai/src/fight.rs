//! The aim and the trigger of everyone who fights (`0x5627B0` on the record at `inner + 0x5C`): HumanCombat, HumanTakeCover
//! and the attacks of cars, tanks, boats and guns all call it. How long a burst and the pause after it are is the weapon's
//! `WeaponHint` (`0x587BC0`).
//!
//! Here for someone on foot. Not run: the shot at what his enemy stands behind (`0x5879E0`, logged), a mounted gun's arc
//! (`0x5873E0`), the thrown and the lock-on weapons' branches.

use mercs2_core::glam::{Vec2, Vec3};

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
    /// `+0x60`: where the enemy was when he last looked.
    looked_at: Vec3,
    /// This think got as far as `0x5639E5`, where the wandering point is made.
    wanders: bool,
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
        Aim { trigger: Trigger::Up, clock: FRESH, charge: 0.0, look: 0.0, clear: false, looked_at: Vec3::ZERO, wanders: false, blocker: 0, far: false, reload_wait: 0.0 }
    }
}

impl Aim {
    /// One think of fighting `target`; `may_fire` is the fight's own word (`inner + 0x254` bit 0).
    pub fn run(&mut self, own: &Own, target: &Known, may_fire: bool, dt: f32, world: &mut dyn MindWorld, out: &mut Vec<Command>) -> Shot {
        let Some(weapon) = own.weapon else { return Shot::default() };
        (self.far, self.wanders) = (false, false);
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

    /// `rec + 0x18` (`0x5639A6`): the enemy, or with something in the way where he was when he was last looked at.
    pub fn base(&self, target: &Known) -> Vec3 {
        if self.clear { target.pos } else { self.looked_at }
    }

    /// Whether the last think made a wandering point.
    pub fn wanders(&self) -> bool {
        self.wanders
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
        (self.look, self.looked_at) = (LOOK_EVERY, target.pos);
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
            (self.trigger, self.wanders) = (Trigger::Up, true);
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
        self.wanders = true;
        if fire && may_fire && !reloading && !pausing && self.trigger != Trigger::Down {
            self.trigger = Trigger::Down;
            self.clock = f64::from(on);
            out.push(Command::Press { weapon: weapon.guid });
        }
    }
}

/// How well someone shoots, two words of his template's `Ai` record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Skill {
    /// Word 3 (`outer + 0x1720`): the more, the smaller his least error.
    pub steady: f32,
    /// Word 4 (`outer + 0x1728`): how much worse he shoots at someone who looks away from him.
    pub unfair: f32,
}

/// The point he aims at moves about his enemy (`0x559470`, `0x559570`): it is drawn to a place beside him, swings past it, and
/// then to the next one. Everybody who fights has one (`inner + 0x8D8`); it goes on from one fight to the next. Someone on foot
/// has his weapon turned back to the enemy himself in the same think while he aims (`0x54CEEE`): the original's `RuntimeWeapon`
/// reads the enemy's hard point to the millimetre through every burst, beside a wandering point 0.74 m under it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Wander {
    /// `+0x8D8`: how far to his right and up it is off now, for an enemy [`FULL_ERROR_AT`] away.
    off: Vec2,
    /// `+0x8E0`: what was missing to the place in the last think.
    missing: Vec2,
    /// `+0x8E8`
    speed: Vec2,
    /// `+0x8F0`, and bit 5 of `+0x70D`: the place it is drawn to.
    to: Option<Vec2>,
    /// The other one of the last two normal draws. DEPARTURE: the exe keeps it beside the state of the game's random numbers
    /// (`0xDFCBB0`), so there the next one who draws gets it.
    spare: Option<f32>,
    /// `rec + 0x44`: how much higher he aims.
    lift: f32,
}

/// The share of what the skill lacks that is error in any case (`0xDFDDD8`).
const ERROR_AT_LEAST: f32 = 0.7;
/// `0xBEB5C8`: how much wider it is for an enemy who looks away.
const UNFAIR_WIDER: f32 = 14.0;
/// The pull to the place, the brake, and the most it moves a second (`0xB9B688`, `0xB984AC`, `0xBD2154`).
const PULL: f32 = 0.3;
const BRAKE: f32 = 50.0;
const FASTEST: f32 = 5.0;
/// No error nearer than the first, all of it from the second on (`0xB92874`, `0xB9B724`, and 1 / 38 at `0xBEB2F8`).
const NO_ERROR_AT: f32 = 2.0;
const FULL_ERROR_AT: f32 = 40.0;
/// Someone who stands is aimed at this much lower than his hard point (`0xDFDCA0`).
const STANDING_LIFT: f32 = -0.75;

impl Wander {
    /// `0x54D066`: a fight begins with a new place to be drawn to.
    pub fn begin(&mut self) {
        self.to = None;
    }

    /// `0x563BC0`: the wandering point about `base`, where `target` is (`rec + 0x24`).
    pub fn aim_at(&mut self, own: &Own, target: &Known, base: Vec3, dt: f32, world: &mut dyn MindWorld) -> Vec3 {
        // `0x56338D`..`0x563401`; it stays as it was for one who does not stand
        if target.upright {
            self.lift = STANDING_LIFT;
        }
        let way = base - own.pos;
        // `0x5591A0`: 1 for one who looks straight away from him
        let away = (target.facing.dot(way) / (way.length() + 1.0e-4) + 1.0) * 0.5 * own.speeds.skill.unfair;
        // `0x559320`
        let least = (1.0 - own.speeds.skill.steady) * ERROR_AT_LEAST;
        let error = (1.0 - least) * away + least;
        let spread = (0.25 - (error - 0.5).powi(2)) * 2.0;
        if error > 0.5 {
            world.unported("a miss on purpose, at what stands beside his enemy", 0x55_8F90);
        }
        let to = match self.to {
            Some(to) => to,
            None => {
                // `0x5593B0`
                let angle = (world.normal(&mut self.spare) * 0.6 + 1.0) * std::f32::consts::FRAC_PI_2;
                let far = (world.normal(&mut self.spare) * spread + error * (away * UNFAIR_WIDER + 1.0)) / (angle.sin() * 0.8 + 1.6);
                let to = Vec2::new(angle.cos(), angle.sin()) * far;
                self.to = Some(to);
                to
            }
        };
        let missing = to - self.off;
        self.speed += (missing * PULL + (missing - self.missing) * BRAKE) * dt;
        self.missing = missing;
        if self.speed.length_squared() > FASTEST * FASTEST {
            self.speed = self.speed.normalize() * FASTEST;
        }
        self.off += self.speed * dt;
        if (to - self.off).length_squared() < spread * 0.1 + 0.05 {
            self.to = None;
        }
        // `0x825540`: to his right and up, seen along the way to the enemy
        let ahead = way.normalize_or_zero();
        let right = Vec3::new(ahead.z, 0.0, -ahead.x).normalize_or_zero();
        let up = ahead.cross(right);
        let share = ((target.distance - NO_ERROR_AT) / (FULL_ERROR_AT - NO_ERROR_AT)).clamp(0.0, 1.0);
        base + (right * self.off.x + up * self.off.y) * share + Vec3::Y * self.lift
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The aim record in the original's memory (a dump of `ai/soldier_aimpoint_snap` at 9 s): off by (-0.1935, 0.0496), 12 m
    /// away, looking along -z, 0.75 m low; the point is 0.0505 m to the side of the base point and 0.737 m under it.
    #[test]
    fn the_point_he_aims_at_is_the_originals() {
        struct Still;
        impl MindWorld for Still {
            fn throw_wait(&mut self) -> &mut f32 {
                unreachable!()
            }
            fn free(&mut self, _: u32, _: u32, _: Vec3, _: Vec3) -> bool {
                true
            }
            fn sees(&mut self, _: u32, _: u32, _: Vec3, _: Vec3) -> bool {
                true
            }
            fn melee_sight(&mut self, _: u32, _: Vec3, _: Vec3) -> bool {
                true
            }
            fn in_the_way(&mut self, _: u32, _: u32, _: Vec3, _: Vec3) -> Option<Struck> {
                None
            }
            fn claim(&mut self, _: u32, _: &crate::cover::Cover, _: f32) -> bool {
                true
            }
            fn claim_seat(&mut self, _: u32, _: u32, _: f32, _: f32) -> bool {
                true
            }
            fn unit(&mut self) -> f32 {
                0.25
            }
            fn draw(&mut self) -> u32 {
                0
            }
            fn unported(&mut self, _: &'static str, _: u32) {}
            fn drop_zones(&mut self) -> std::rc::Rc<std::cell::RefCell<crate::drop_zone::DropZoneQueue>> {
                Default::default()
            }
            fn seat_arc_covers(&mut self, _: u32, _: &crate::mind::Known, _: f32) -> bool {
                true
            }
            fn ray(&mut self, _: Vec3, _: Vec3, _: u32, _: u32) -> Option<crate::search::Struck> {
                None
            }
            fn sweep_box(&mut self, _: Vec3, _: mercs2_core::glam::Quat, _: Vec3, _: Vec3, _: u32, _: &[u32]) -> Option<crate::search::Struck> {
                None
            }
        }
        let mut w = Wander { off: Vec2::new(-0.1935, 0.0496), to: Some(Vec2::new(0.0709, 0.5045)), ..Wander::default() };
        let own = Own { pos: Vec3::new(0.0, 1.66, 12.0), ..crate::mind::tests::own() };
        let target = Known { pos: Vec3::new(0.0, 1.66, 0.0), distance: 12.0, facing: Vec3::Z, upright: true, ..crate::mind::tests::known() };
        let p = w.aim_at(&own, &target, target.pos, 0.0, &mut Still) - target.pos;
        assert!((p - Vec3::new(0.0509, -0.737, 0.0)).length() < 1e-3, "{p}");
        // drawn to its place it gets there, and takes another
        for _ in 0..600 {
            w.aim_at(&own, &target, target.pos, 1.0 / 60.0, &mut Still);
        }
        assert!(w.off.length() < 1.0 && w.to != Some(Vec2::new(0.0709, 0.5045)), "{w:?}");
    }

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
