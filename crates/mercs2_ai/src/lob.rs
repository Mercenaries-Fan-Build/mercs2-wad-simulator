//! How a fighter throws a grenade: the choice (`0x55FDC0`, its body behind the jump slot `0x245552C`), the aim it is
//! thrown with (`0x564050`) and the same aim again while he holds it (`0x560170`). The state that goes with it is
//! [`crate::place`]'s. x360 twins in clear: `FUN_822C6B78`, `FUN_822CB3D0`, `FUN_822C6F30`.
//!
//! Checked against the original: scene `ai/soldier_throws`, run `1213_075702`, the aim record at `inner + 0x1F4`.

use mercs2_core::glam::Vec3;
use mercs2_core::sine::sine;

use crate::mind::{Known, MindWorld, Own};

/// How near and how far the enemy may be (`0xB9C174`, `0xB9B724`).
const NEAREST: f32 = 10.0;
const FARTHEST: f32 = 40.0;
/// The speed at the nearest, and what is added on the way to the farthest (`0xB977CC`, `0xB9B700` times `0xBEAB14`).
const SLOWEST: f32 = 15.0;
const FASTER: f32 = 5.0;
const PER_METRE: f32 = 0.033_333_335;
/// He throws from this far over his feet (`0xBB3B60`).
const SHOULDER: f32 = 1.34;
/// An enemy no more than this above it (`0xB97744`) is thrown short of, by this much (`0xB92874`).
const ABOVE: f32 = 4.0;
const SHORT_BY: f32 = 2.0;
/// At a person he throws this far below where he looks (`0xB9C650`).
const LOWER: f32 = 1.5;
/// How far off at most, to each side (`0xB92874`).
const OFF_BY: f32 = 2.0;
/// The high throw is taken when it is in the air no longer than this (`0xBA8990`).
const HIGH_FOR: f32 = 3.0;
/// Gravity (`0xB9B9F4`), and the solver's products of it (`0xBEAE80`, `0xBEAE84`, `0xBEAE7C`).
const GRAVITY: f32 = -9.8;
const SPEED_TERM: f32 = -4.0;
const HEIGHT_TERM: f32 = -39.2;
const GRAVITY_TERM: f32 = 384.16;

/// The throw he has decided on (`rec + 0xC4`, `+0xD0`, `+0xDC`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Lob {
    /// Which way, a unit vector.
    pub dir: Vec3,
    /// How far off his aim is.
    pub off: Vec3,
    pub speed: f32,
}

/// A way to hit a point: the direction and how long it takes.
type Way = (Vec3, f32);

/// `0x564050`: the directions in which a thing thrown from `from` at `speed` comes to `to`, the flat one first. The exe
/// counts the height twice (its distance is the one through the air); kept.
fn ways(from: Vec3, to: Vec3, speed: f32) -> [Option<Way>; 2] {
    let way = to - from;
    let distance = way.length();
    let a = speed * speed * SPEED_TERM - way.y * HEIGHT_TERM;
    let b = way.y * way.y * 4.0 + distance * distance * 4.0;
    let d = a * a - b * GRAVITY_TERM;
    if d <= 0.0 || b == 0.0 {
        return [None, None];
    }
    let root = d.sqrt();
    let half = 0.5 / b;
    [(root - a) * half, (-a - root) * half].map(|u| {
        if u <= 0.0 {
            return None;
        }
        let r = u.sqrt();
        let (rise, run) = ((u * way.y * 2.0 - GRAVITY) / r * 0.5, r * distance);
        let pitch = if rise == 0.0 && run == 0.0 { 0.0 } else { f64::from(rise).atan2(f64::from(run)) as f32 };
        // the exe's table of 8192 sines; the cosine is the sine a quarter turn on, with its sign turned
        let i = (8192.0 / std::f32::consts::TAU * pitch + 0.5) as i32;
        let (sin, cos) = (sine(i as u32 & 0x1FFF), -sine(i.wrapping_sub(0x800) as u32 & 0x1FFF));
        Some((way.with_y(distance * (sin / cos)).normalize_or_zero(), distance / (cos * speed)))
    })
}

impl Lob {
    /// `0x560170`: the aim for where the enemy is now, with the speed and the error he has. False when there is none; the
    /// old one stays.
    pub fn aim(&mut self, own: &Own, target: &Known) -> bool {
        let from = own.pos + Vec3::Y * SHOULDER;
        let mut to = target.seen_at;
        let above = to.y - from.y > ABOVE;
        if !above {
            to = from + (to - from).normalize_or_zero() * (target.distance - SHORT_BY);
        }
        to = (to + self.off) - Vec3::Y * LOWER;
        match ways(from, to, self.speed) {
            [_, Some((high, time))] if above && time <= HIGH_FOR => self.dir = high,
            [Some((flat, _)), _] | [None, Some((flat, _))] => self.dir = flat,
            [None, None] => return false,
        }
        true
    }
}

/// `0x55FDC0`: whether he throws one now, and how. `wait` is his own (`rec + 0xB4`), `clear` his aim's word, `hit` that his
/// weapon is empty or being reloaded.
pub fn choose(own: &Own, target: &Known, wait: f32, clear: bool, hit: bool, world: &mut dyn MindWorld) -> Option<Lob> {
    if own.behavior.no_grenades || wait >= 0.0 || own.thrown.is_none() || *world.throw_wait() > 0.0 {
        return None;
    }
    if !(NEAREST..=FARTHEST).contains(&target.distance) || hit || !clear || target.unseen > 0.0 || crate::place::busy(own.action) {
        return None;
    }
    // `0x40DD70`: three draws, the last one is x
    let mut side = || (world.unit() - 0.5) * 2.0;
    let (z, _, x) = (side(), side(), side());
    let off = Vec3::new(x, 0.0, z) * (world.unit() * OFF_BY);
    let mut lob = Lob { dir: Vec3::ZERO, off, speed: (target.distance - NEAREST) * PER_METRE * FASTER + SLOWEST };
    lob.aim(own, target).then_some(lob)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Four throws of the original (run `1213_075702`): where the two stood, the error drawn, the speed, the aim recorded.
    /// The height of the enemy's point is not recorded; 1.666 m fits three of them, 1.656 the fourth.
    #[test]
    fn the_originals_aims() {
        let throws = [
            ([-0.75, 0.06, 20.001], [0.0, 1.666, 0.0], [0.599_204_9, -0.143_595_19], 16.652_893, [0.067_694_04, 0.265_838_12, -0.961_638]),
            ([-1.499, 0.06, 20.031], [-1.544, 1.656, 0.287], [-0.519_678_83, -0.052_623_738], 16.607_292, [-0.030_546_684, 0.257_704_56, -0.965_740_74]),
            ([0.0, 0.06, 19.998], [-1.544, 1.666, 0.287], [0.769_264_9, 0.892_336_5], 16.612_04, [-0.035_469_09, 0.233_928, -0.971_606_8]),
            ([0.0, 0.06, 19.998], [-1.544, 1.666, 0.287], [0.262_871_15, -1.273_291_8], 16.613_46, [-0.056_520_466, 0.288_673_25, -0.955_757_9]),
        ];
        for (from, to, off, speed, aim) in throws {
            let own = Own { pos: from.into(), ..crate::mind::tests::own() };
            let distance = (speed - SLOWEST) / (PER_METRE * FASTER) + NEAREST;
            let target = Known { seen_at: to.into(), distance, ..crate::mind::tests::known() };
            let mut lob = Lob { dir: Vec3::ZERO, off: Vec3::new(off[0], 0.0, off[1]), speed };
            assert!(lob.aim(&own, &target));
            // a step of the table is 0.00077 of a turn's radius
            assert!((lob.dir - Vec3::from(aim)).length() < 0.0005, "{:?} for {aim:?}", lob.dir);
        }
    }

    /// Out of reach for the speed he throws with there is no aim.
    #[test]
    fn too_far_is_no_aim() {
        assert_eq!(ways(Vec3::ZERO, Vec3::new(0.0, 0.0, 60.0), 15.0), [None, None]);
        let [flat, high] = ways(Vec3::ZERO, Vec3::new(0.0, 0.0, 15.0), 15.0);
        assert!(flat.unwrap().1 < high.unwrap().1);
    }
}
