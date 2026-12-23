//! The aim and the trigger of everyone who fights (`0x5627B0` on the record at `inner + 0x5C`): HumanCombat, HumanTakeCover
//! and the attacks of cars, tanks, boats and guns all call it. How long a burst and the pause after it are is the weapon's
//! `WeaponHint` (`0x587BC0`).
//!
//! Here for someone on foot. Not run: the shot at what his enemy stands behind (`0x5879E0`, logged), a mounted gun's arc
//! (`0x5873E0`), the thrown and the lock-on weapons' branches.

use mercs2_core::d3dx::aim_matrix;
use mercs2_core::glam::{Vec2, Vec3};
use mercs2_core::sine::sine;
use mercs2_core::x86::cvttss2si;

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
            single_shot: w(0x20).to_bits() == 1,
        }
    }

    /// `0x587BC0` with the record in `eax`: the burst and the pause at a distance. The share `t` of the way from `min_range`
    /// to `range` (`0` below, `1` above, as `COMISS` leaves a NaN) takes each pair from its value at `min_range` (`-1`, `0xDFDB5C`,
    /// for none) to its value at `range`; a single shot has no burst (`0x587C7C`). `seen` is the answer of `0x591A60`: whether any of
    /// the AI manager's viewers (`[0x1175E54]`, count at `+0x4BC`) has the shooter's position (`own + 0x280`) in its cone; with none
    /// the pause is doubled (`0x587CCD`, by `0xB92874`).
    pub fn burst(&self, distance: f32, seen: bool) -> (f32, f32) {
        let t = ((distance - self.min_range) / (self.range - self.min_range)).clamp(0.0, 1.0);
        let between = |close: f32, far: f32| if close == -1.0 { far } else { (far - close) * t + close };
        let on = if self.single_shot { 0.0 } else { between(self.burst_on_close, self.burst_on) };
        let off = between(self.burst_off_close, self.burst_off);
        (on, if seen { off } else { off * 2.0 })
    }
}

/// One viewer as `0x58E3F0` keeps it for the AI (`[0x1175E54]+0x438`, 0x54 bytes each): the camera of one joined player, its
/// position (`+0x00`) and rotation (`+0x10`, x y z w).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewer {
    pub pos: Vec3,
    pub quat: [f32; 4],
}

/// The cone of a viewer (`0xBEAD40`), radians: its cosine in the sine table is zero, so it is all that lies ahead.
const VIEWER_CONE: f32 = f32::from_bits(0x3FC9_0624);

/// `0x591A60`: whether any viewer has `point` in its cone ([`crate::search::within_cone`], `0x583E90`), the way it looks
/// being its rotation applied to +Z, `(x·zs + y·ws, y·zs - x·ws, z·zs + w·ws - 1)` with `s = 2 / |q|²`, `|q|²` summed
/// x, z, y, w (`0x591AB3`..`0x591AC9`).
pub fn seen_by_a_viewer(viewers: &[Viewer], point: Vec3) -> bool {
    viewers.iter().any(|viewer| {
        let [x, y, z, w] = viewer.quat;
        let s = 2.0 / (((x * x + z * z) + y * y) + w * w);
        let (zs, ws) = (z * s, w * s);
        let way = Vec3::new(x * zs + y * ws, y * zs - x * ws, (z * zs + w * ws) - 1.0);
        crate::search::within_cone(point, viewer.pos, way, VIEWER_CONE)
    })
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
    /// `0x591A60` answers no for the one who holds it: no viewer's cone holds him ([`seen_by_a_viewer`] at his position,
    /// `inner + 0x280`), and the pause between his bursts is doubled ([`WeaponHint::burst`]).
    pub unseen: bool,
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
        let (on, off) = weapon.hint.burst(target.distance, !weapon.unseen);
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

/// The radius of the sphere `0x558F90` searches about the enemy (`0xB9C174`), and the square of how far the enemy may go
/// from where he was searched about before what was found is dropped (`0xBEADE4`).
const BESIDE_RADIUS: f32 = 10.0;
const BESIDE_MOVED_SQUARED: f32 = 64.0;

/// What a shooter keeps of the thing beside his enemy that he shoots at instead (`outer + 0x8FC`).
///
/// `0x559470` shoots at it, and makes no wandering point in that think, when all of these hold: the error of `0x559320` is
/// over 0.5 (`0x5594B5`); the enemy's record has bit `0x40` of `+0x04` (`0x5594C1`); the weapon in his hands holds one round
/// (`0x585FC0`: its `WeaponProjectileBase` is `Automatic` or `SemiAutomatic` with `iClipSize` 1); and [`Beside::about`] finds
/// one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Beside {
    /// `+0x00`: the thing's place.
    pub point: Vec3,
    /// `+0x0C`: where the enemy was when it was last looked for.
    pub searched_at: Vec3,
    /// `+0x18`
    pub found: bool,
}

impl Beside {
    /// `0x558F90`: the place of the thing with a `Target` component (`0x17BD3A8`) that is nearest to the enemy, and whether
    /// there is one. One already found is kept while the enemy is within 8 m of where he was then. `targets` answers the
    /// places of those things in the sphere of the given radius about a point, in the order the sphere query `0x4046E0` lists
    /// their owners (layers `0x6228651E`; a thing without a place is left out, `0x559092`).
    pub fn about(&mut self, enemy: Vec3, targets: &mut dyn FnMut(Vec3, f32) -> Vec<Vec3>) -> (Vec3, bool) {
        let square = |a: Vec3, b: Vec3| {
            let (x, y, z) = (a.x - b.x, a.y - b.y, a.z - b.z);
            (z * z + y * y) + x * x
        };
        let (x, y, z) = (self.searched_at.x - enemy.x, self.searched_at.y - enemy.y, self.searched_at.z - enemy.z);
        if (y * y + z * z) + x * x >= BESIDE_MOVED_SQUARED {
            self.found = false;
        }
        if !self.found {
            self.searched_at = enemy;
            for at in targets(enemy, BESIDE_RADIUS) {
                // `COMISS`, `JNC`: kept only when the new one is not nearer (a NaN takes it)
                if !(self.found && square(at, enemy) >= square(self.point, enemy)) {
                    (self.point, self.found) = (at, true);
                }
            }
        }
        (self.point, self.found)
    }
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
/// The pull to the place, the brake, the square of the most it moves a second and the length it is brought to
/// (`0xB9B688`, `0xB984AC`, `0xBD2154`, `0xB9B700`).
const PULL: f32 = 0.3;
const BRAKE: f32 = 50.0;
const FASTEST_SQUARED: f32 = 25.0;
const FASTEST: f32 = 5.0;
/// Added under the root of the speed's square before it is scaled to [`FASTEST`] (`0xB977F8`), and to the distance in
/// `0x5591A0`'s quotient.
const TINY: f32 = f32::from_bits(0x38D1_B717);
/// No error nearer than the first, all of it from the second on (`0xB92874`, `0xB9B724`, and 1 / 38 at `0xBEB2F8`).
const NO_ERROR_AT: f32 = 2.0;
const FULL_ERROR_AT: f32 = 40.0;
const ONE_OVER_38: f32 = f32::from_bits(0x3CD7_9436);
/// The place is reached when what is left is under `spread · 0.1 + 0.05` squared (`0xB92B58`, `0xB98748`).
const REACHED_PER_SPREAD: f32 = f32::from_bits(0x3DCC_CCCD);
const REACHED_AT_LEAST: f32 = f32::from_bits(0x3D4C_CCCD);
/// Someone who stands is aimed at this much lower than his hard point (`0xDFDCA0`).
const STANDING_LIFT: f32 = -0.75;
/// `0xD2D840` (0.6), `0xDF5828` (π / 2), `0xB9852C` (0.8), `0xBEAA84` (1.6): the angle and the width of a drawn place.
const ANGLE_SPREAD: f32 = f32::from_bits(0x3F19_999A);
const QUARTER_TURN: f32 = f32::from_bits(0x3FC9_0FDB);
const WIDTH_SLOPE: f32 = f32::from_bits(0x3F4C_CCCD);
const WIDTH_BASE: f32 = f32::from_bits(0x3FCC_CCCD);
/// `0xBEA9A8` and `0xD2FA5C`: the table `0xCF2900` holds 8192 sines to the turn of 2π.
const SINES: f32 = 8192.0;
const TURN: f32 = f32::from_bits(0x40C9_0FDB);

/// What `0x559570` is given: where the point is about (`base`), where he stands (`outer + 0x280`), the two widths of the
/// drawn place, the step and the enemy record's `+0x5C` distance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placing {
    pub base: Vec3,
    pub own_pos: Vec3,
    pub far: f32,
    pub spread: f32,
    pub dt: f32,
    pub distance: f32,
}

/// The word of the `Ai` record at `solo` (`+0x1720`, `+0x1728`) or, in a game of more than one player (the byte `[0x1175E51]`)
/// whose own word at `joined` (`+0x1724`, `+0x172C`) is not -1 (`0xDFDB5C`; a NaN counts as not), that one (`0x5592C7`..`0x5592F3`,
/// `0x559329`..`0x559355`).
pub fn skill_word(solo: f32, joined: f32, more_than_one_player: bool) -> f32 {
    if more_than_one_player && joined != -1.0 {
        joined
    } else {
        solo
    }
}

/// `0x5591A0` after it has the enemy's forward `face`, the vector `to_him` at `rec + 0x50` (from the agent's eyes to his enemy),
/// its length `distance` at `rec + 0x5C` and the skill's word `unfair`: how much the enemy looks away from him, from 0 (at him)
/// to `unfair` (straight away). A negative share is 0. The exe leaves with 0 before this when the record has no body or is not
/// a person in the way that the word `+0x04` bit `0x40` says, and takes `face` from the enemy's body (`0x538E00`, `0x6A38C0`,
/// `0x824960`).
pub fn look_away(face: Vec3, to_him: Vec3, distance: f32, unfair: f32) -> f32 {
    let dot = (to_him.y * face.y + to_him.z * face.z) + face.x * to_him.x;
    let share = (dot / (distance + TINY) + 1.0) * 0.5;
    if 0.0 > share {
        return 0.0;
    }
    unfair * share
}

/// `0x559320`: the error and the width of the wandering point from `away` (`0x5591A0`) and the skill's `steady` word: the least
/// error is `(1 - steady) · 0.7`, the error is that and `away` of the rest, the width is `(0.25 - (error - 0.5)²) · 2`.
pub fn error_and_spread(away: f32, steady: f32) -> (f32, f32) {
    let least = (1.0 - steady) * ERROR_AT_LEAST;
    let error = (1.0 - least) * away + least;
    let off = error - 0.5;
    (error, (0.25 - off * off) * 2.0)
}

/// `0x5593B0`: the place the wandering point is drawn to. `a` and `b` are the first and the second normal draw (`0x825190`). The
/// angle is `(a · 0.6 + 1) · π/2` and goes through the sine table `0xCF2900` as the exe's index `trunc(8192 / 2π · angle + 0.5)`
/// does; the distance is `(b · spread + far) / (sin · 0.8 + 1.6)`; the place is `(cos · distance, distance · sin)`.
pub fn draw_place(far: f32, spread: f32, a: f32, b: f32) -> Vec2 {
    let angle = (a * ANGLE_SPREAD + 1.0) * QUARTER_TURN;
    let index = cvttss2si(SINES / TURN * angle + 0.5) as u32;
    let sin = sine(index);
    let cos = -0.0 - sine(index.wrapping_sub(0x800));
    let reach = (b * spread + far) / (sin * WIDTH_SLOPE + WIDTH_BASE);
    Vec2::new(cos * reach, reach * sin)
}

impl Wander {
    /// `0x54D066`: a fight begins with a new place to be drawn to.
    pub fn begin(&mut self) {
        self.to = None;
    }

    /// `0x563BC0` (its test of the record's bit `0x10` and the weapon's turn to the point, `0x51FE70`, are the caller's): the
    /// wandering point about `base`, where `target` is (`rec + 0x24`): [`Wander::point`] with the record's lift added to its
    /// height (`0x563BF6`).
    pub fn aim_at(&mut self, own: &Own, target: &Known, base: Vec3, dt: f32, world: &mut dyn MindWorld) -> Vec3 {
        // `0x56338D`..`0x563401`; it stays as it was for one who does not stand, but for a shooter whose weapon is of the
        // equipment class `Rocket` (`0x5434C7ED`), who aims 0.5 low (`0x5633F9`, `0xDFDCA4`)
        if target.upright {
            self.lift = STANDING_LIFT;
        } else {
            world.unported("the lift of -0.5 of a rocket launcher at one who does not stand", 0x56_33F9);
        }
        let p = self.point(own, target, base, dt, world);
        Vec3::new(p.x, self.lift + p.y, p.z)
    }

    /// `0x559470` for an enemy he has: `0x559320` gives the error and the width from how far the enemy looks away
    /// (`0x5591A0`: his forward against the vector from the eyes to him, `target.pos - own.eyes`, and `target.distance`); the
    /// error is widened by `away · 14 + 1` (`0xBEB5C8`) and [`Wander::place`] draws, moves and places the point.
    pub fn point(&mut self, own: &Own, target: &Known, base: Vec3, dt: f32, world: &mut dyn MindWorld) -> Vec3 {
        let skill = own.speeds.skill;
        let away = look_away(target.facing, target.pos - own.eyes, target.distance, skill.unfair);
        let (error, spread) = error_and_spread(away, skill.steady);
        if error > 0.5 {
            world.unported("a miss on purpose, at what stands beside his enemy", 0x55_8F90);
        }
        let far = error * (away * UNFAIR_WIDER + 1.0);
        let mut spare = self.spare;
        let p = self.place(&Placing { base, own_pos: own.pos, far, spread, dt, distance: target.distance }, &mut || world.normal(&mut spare));
        self.spare = spare;
        p
    }

    /// `0x559570(out, base, far, spread)` with the enemy's record at `distance`: the place it is drawn to (`0x5593B0` through
    /// [`draw_place`], from two draws, when it has none), the pull to it with the brake (`+0x8E8` speed, `+0x8E0` what was missing),
    /// the speed brought to [`FASTEST`] when it is over, the step by `dt`, and the place let go when it is reached; then the
    /// point is `base` and the offset in his right and up (`0x825540`, [`aim_matrix`] at `own_pos` looking at `base`) for
    /// the share of the distance between 2 and 40 m (the exe multiplies by 1 / 38 `0xBEB2F8`).
    pub fn place(&mut self, at: &Placing, draw: &mut dyn FnMut() -> f32) -> Vec3 {
        let to = match self.to {
            Some(to) => to,
            None => {
                let a = draw();
                let b = draw();
                let to = draw_place(at.far, at.spread, a, b);
                self.to = Some(to);
                to
            }
        };
        let missing = to - self.off;
        let brake = (missing - self.missing) * BRAKE;
        self.missing = missing;
        let mut speed = Vec2::new(
            self.speed.x + (missing.x * PULL + brake.x) * at.dt,
            self.speed.y + (missing.y * PULL + brake.y) * at.dt,
        );
        let square = speed.x * speed.x + speed.y * speed.y;
        if square > FASTEST_SQUARED {
            let k = FASTEST / (square + TINY).sqrt();
            speed = Vec2::new(speed.x * k, speed.y * k);
        }
        self.speed = speed;
        self.off = Vec2::new(self.off.x + speed.x * at.dt, self.off.y + speed.y * at.dt);
        let left = to - self.off;
        if at.spread * REACHED_PER_SPREAD + REACHED_AT_LEAST > left.y * left.y + left.x * left.x {
            self.to = None;
        }
        let frame = aim_matrix(at.base.to_array(), at.own_pos.to_array());
        let (right, up) = (Vec3::new(frame[0], frame[1], frame[2]), Vec3::new(frame[4], frame[5], frame[6]));
        let share = if NO_ERROR_AT >= at.distance {
            0.0
        } else if at.distance >= FULL_ERROR_AT {
            1.0
        } else {
            (at.distance - NO_ERROR_AT) * ONE_OVER_38
        };
        let (ox, oy) = (self.off.x, self.off.y);
        let offset = Vec3::new(right.x * ox + up.x * oy, right.y * ox + up.y * oy, right.z * ox + up.z * oy);
        Vec3::new(at.base.x + offset.x * share, at.base.y + offset.y * share, at.base.z + offset.z * share)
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
        let own = Own { pos: Vec3::new(0.0, 1.66, 12.0), eyes: Vec3::new(0.0, 1.66, 12.0), ..crate::mind::tests::own() };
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
        let (on, off) = h.burst(12.0, true);
        assert!((on - 0.8).abs() < 1e-6 && (off - 3.2348).abs() < 1e-3, "{on} {off}");
        assert_eq!(h.burst(100.0, true), (0.8, 10.8));
    }

    /// The trigger's presses of a rifleman at 12 m over 20 s at 60 steps a second, the burst held until he lets go.
    fn presses(unseen: bool) -> Vec<f32> {
        let words: [u32; 13] = [3, 1, 7, 0x3F80_0000, 0x428C_0000, 2, 0x3F4C_CCCD, 0x412C_CCCD, 0, 0, 0, 0x3F4C_CCCD, 0x3FE6_6666];
        let mut b = [0u8; 52];
        for (i, w) in words.iter().enumerate() {
            b[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        let own = crate::mind::tests::own();
        let target = Known { distance: 12.0, ..crate::mind::tests::known() };
        let mut weapon = WeaponFacts { guid: 7, hint: WeaponHint::from_le(&b), held: false, empty: false, low: false, unseen };
        let (mut aim, mut at) = (Aim { clear: true, ..Aim::default() }, Vec::new());
        for i in 0..1200 {
            let mut out = Vec::new();
            aim.trigger(&own, weapon, &target, true, 1.0 / 60.0, &mut out);
            for c in out {
                match c {
                    Command::Press { .. } => (weapon.held, at) = (true, [at, vec![i as f32 / 60.0]].concat()),
                    Command::Release { .. } => weapon.held = false,
                    _ => {}
                }
            }
        }
        at
    }

    /// `0x587CCD`: the pause of a shooter no viewer's cone holds is doubled. The first burst comes no later.
    #[test]
    fn an_unseen_shooter_pauses_twice_as_long() {
        let (seen, unseen) = (presses(false), presses(true));
        assert!((seen[0] - unseen[0]).abs() < 0.02, "{seen:?} {unseen:?}");
        let pause = |at: &[f32]| at[1] - at[0] - 0.8;
        assert!((pause(&seen) - 3.2348).abs() < 0.05 && (pause(&unseen) - 6.4696).abs() < 0.05, "{seen:?} {unseen:?}");
    }
}

/// The wandering point's integrator (`0x559570`, private state) against the exe's bytes: `tests/fn_vectors/00559570.vec`, its
/// draws from `00825190.vec` (the same 48 seeds, in the same order).
#[cfg(test)]
mod fn_vectors_r2_shot_spread {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        v
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    /// An invalid operation gives `0xFFC00000` on any x86 processor and `0x7FC00000` on an arm64 one: the pair compares equal.
    fn same(exe: u32, port: u32) -> bool {
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    /// `0x559570`: every row returned; the point, the offset, what was missing, the speed and whether the place is kept are the
    /// exe's, bit for bit. The draws are the two normal numbers `0x825190` gives for the row's seed.
    #[test]
    fn fn_00559570_wandering_point_place_and_step() {
        let v = load(include_str!("../tests/fn_vectors/00559570.vec"), "0x00559570");
        let draws = load(include_str!("../tests/fn_vectors/00825190.vec"), "0x00825190");
        assert_eq!((v.cases.len(), v.cases.iter().filter(|c| c.end == End::Returned).count()), (48, 48));
        let (mut redrawn, mut kept, mut let_go, mut fast) = (0, 0, 0, 0);
        for c in &v.cases {
            let (outer, target, base, st) = (&c.inputs[0], &c.inputs[1], &c.inputs[3], &c.inputs[6]);
            let d = draws.cases.iter().find(|d| word(&d.inputs[0], 0) == word(st, 0)).expect("a draw row for the seed");
            let mut pending = [float(&d.outputs[0], 0), float(&d.outputs[1], 8)].into_iter();
            let had_place = outer[0x70D] & 0x20 != 0;
            let mut w = Wander {
                off: Vec2::new(float(outer, 0x8D8), float(outer, 0x8DC)),
                missing: Vec2::new(float(outer, 0x8E0), float(outer, 0x8E4)),
                speed: Vec2::new(float(outer, 0x8E8), float(outer, 0x8EC)),
                to: had_place.then(|| Vec2::new(float(outer, 0x8F0), float(outer, 0x8F4))),
                ..Wander::default()
            };
            let at = Placing {
                base: Vec3::new(float(base, 0), float(base, 4), float(base, 8)),
                own_pos: Vec3::new(float(outer, 0x280), float(outer, 0x284), float(outer, 0x288)),
                far: f32::from_bits(word(&c.inputs[4], 0)),
                spread: f32::from_bits(word(&c.inputs[5], 0)),
                dt: float(outer, 0xA4),
                distance: float(target, 0x5C),
            };
            let got = w.place(&at, &mut || pending.next().expect("two draws at most"));
            let (out_pt, after) = (&c.outputs[0], &c.outputs[1]);
            let want = [word(out_pt, 0), word(out_pt, 4), word(out_pt, 8)];
            assert!(
                [got.x, got.y, got.z].iter().zip(want).all(|(g, e)| same(e, g.to_bits())),
                "case {}: point {got:?} against {want:x?}",
                c.index
            );
            let state = [(w.off.x, 0x8D8), (w.off.y, 0x8DC), (w.missing.x, 0x8E0), (w.missing.y, 0x8E4), (w.speed.x, 0x8E8), (w.speed.y, 0x8EC)];
            for (g, o) in state {
                assert!(same(word(after, o), g.to_bits()), "case {}: state word {o:#x}: {g} against {:#x}", c.index, word(after, o));
            }
            let place_after = after[0x70D] & 0x20 != 0;
            assert_eq!(w.to.is_some(), place_after, "case {}: the place is kept", c.index);
            if let Some(to) = w.to {
                assert!(same(word(after, 0x8F0), to.x.to_bits()) && same(word(after, 0x8F4), to.y.to_bits()), "case {}: the place", c.index);
            }
            redrawn += usize::from(!had_place);
            kept += usize::from(place_after);
            let_go += usize::from(had_place && !place_after);
            fast += usize::from(w.speed.length() > 4.9);
        }
        assert!(redrawn > 10 && kept > 10 && let_go > 3 && fast > 3, "redrawn {redrawn} kept {kept} let go {let_go} fast {fast}");
    }

    /// A world whose normal draws are the two the exe's `0x825190` made for the row's seed.
    struct Fed(std::collections::VecDeque<f32>);

    impl MindWorld for Fed {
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
            unreachable!()
        }
        fn normal(&mut self, _: &mut Option<f32>) -> f32 {
            self.0.pop_front().expect("two draws at most")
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

    /// `0x559470` for an enemy he has, with `0x5591A0` run on every row (the enemy's forward is at `+0x30` of the bone block
    /// the stubbed `0x6A38C0` answers, the vector to him and its length at `+0x50` and `+0x5C` of the record at
    /// `[outer + 0x7F4]`): the point, the offset, what was missing, the speed and whether the place is kept, bit for bit. The
    /// port is given that vector as `target.pos - own.eyes` with the eyes at the origin.
    #[test]
    fn fn_00559470_wandering_point_about_the_enemy() {
        let v = load(include_str!("../tests/fn_vectors/00559470.vec"), "0x00559470");
        let draws = load(include_str!("../tests/fn_vectors/00825190.vec"), "0x00825190");
        assert_eq!((v.cases.len(), v.cases.iter().filter(|c| c.end == End::Returned).count()), (48, 48));
        let (mut wide, mut narrow, mut looked_away) = (0, 0, 0);
        for c in &v.cases {
            let (outer, target, look, skill, base, st, bone) =
                (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3], &c.inputs[5], &c.inputs[7], &c.inputs[8]);
            let v3 = |b: &[u8], o: usize| Vec3::new(float(b, o), float(b, o + 4), float(b, o + 8));
            let d = draws.cases.iter().find(|d| word(&d.inputs[0], 0) == word(st, 0)).expect("a draw row for the seed");
            let mut world = Fed([float(&d.outputs[0], 0), float(&d.outputs[1], 8)].into_iter().collect());
            let had_place = outer[0x70D] & 0x20 != 0;
            let mut w = Wander {
                off: Vec2::new(float(outer, 0x8D8), float(outer, 0x8DC)),
                missing: Vec2::new(float(outer, 0x8E0), float(outer, 0x8E4)),
                speed: Vec2::new(float(outer, 0x8E8), float(outer, 0x8EC)),
                to: had_place.then(|| Vec2::new(float(outer, 0x8F0), float(outer, 0x8F4))),
                ..Wander::default()
            };
            let pos = Vec3::new(float(outer, 0x280), float(outer, 0x284), float(outer, 0x288));
            let mut own = Own { pos, eyes: Vec3::ZERO, ..crate::mind::tests::own() };
            own.speeds.skill = Skill {
                steady: skill_word(float(skill, 0x1720), float(skill, 0x1724), false),
                unfair: skill_word(float(skill, 0x1728), float(skill, 0x172C), false),
            };
            // the port has one length for both records; the rows give the exe's two the same one
            assert_eq!(word(look, 0x5C), word(target, 0x5C), "case {}: one distance", c.index);
            let known = Known { pos: v3(look, 0x50), facing: v3(bone, 0x30), distance: float(look, 0x5C), ..crate::mind::tests::known() };
            let away = look_away(known.facing, known.pos, known.distance, own.speeds.skill.unfair);
            looked_away += usize::from(away != 0.0);
            let base = Vec3::new(float(base, 0), float(base, 4), float(base, 8));
            let got = w.point(&own, &known, base, float(outer, 0xA4), &mut world);
            let (out_pt, after) = (&c.outputs[0], &c.outputs[1]);
            let want = [word(out_pt, 0), word(out_pt, 4), word(out_pt, 8)];
            assert!([got.x, got.y, got.z].iter().zip(want).all(|(g, e)| same(e, g.to_bits())), "case {}: point {got:?} against {want:x?}", c.index);
            let state = [(w.off.x, 0x8D8), (w.off.y, 0x8DC), (w.missing.x, 0x8E0), (w.missing.y, 0x8E4), (w.speed.x, 0x8E8), (w.speed.y, 0x8EC)];
            for (g, o) in state {
                assert!(same(word(after, o), g.to_bits()), "case {}: state word {o:#x}: {g} against {:#x}", c.index, word(after, o));
            }
            assert_eq!(w.to.is_some(), after[0x70D] & 0x20 != 0, "case {}: the place is kept", c.index);
            let (error, _) = error_and_spread(away, own.speeds.skill.steady);
            if error > 0.5 {
                wide += 1;
            } else {
                narrow += 1;
            }
        }
        assert!(wide > 5 && narrow > 5 && looked_away > 25, "wide {wide} narrow {narrow} away {looked_away}");
    }

    /// `0x563BC0`, through its SecuROM slot's native body: with the record's bit `0x10` set the point `0x559470` makes is written
    /// at `rec + 0x24` with the lift (`rec + 0x44`) added to its height and the bit is cleared; with it clear the record is left as
    /// it was (the caller [`crate::mind`] makes the call only when the aim think set the bit, `0x5639E5`). The turn of the weapon
    /// (`0x51FE70`) is not in these rows ([outer + 0x4E8] = -1) and is the caller's `Command::AimAt`.
    #[test]
    fn fn_00563bc0_wandering_point_of_the_aim_record() {
        let v = load(include_str!("../tests/fn_vectors/00563bc0.vec"), "0x00563bc0");
        let draws = load(include_str!("../tests/fn_vectors/00825190.vec"), "0x00825190");
        assert_eq!((v.cases.len(), v.cases.iter().filter(|c| c.end == End::Returned).count()), (40, 40));
        let (mut made, mut left) = (0, 0);
        for c in &v.cases {
            let (rec, outer, target, skill, st) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3], &c.inputs[5]);
            let (rec_after, outer_after) = (&c.outputs[0], &c.outputs[1]);
            if rec[0xD0] & 0x10 == 0 {
                assert_eq!(rec_after[..], rec[..], "case {}: a record without the bit is left alone", c.index);
                assert_eq!(outer_after[..], outer[..], "case {}: and so is the agent", c.index);
                left += 1;
                continue;
            }
            let d = draws.cases.iter().find(|d| word(&d.inputs[0], 0) == word(st, 0)).expect("a draw row for the seed");
            let mut world = Fed([float(&d.outputs[0], 0), float(&d.outputs[1], 8)].into_iter().collect());
            let had_place = outer[0x70D] & 0x20 != 0;
            let mut w = Wander {
                off: Vec2::new(float(outer, 0x8D8), float(outer, 0x8DC)),
                missing: Vec2::new(float(outer, 0x8E0), float(outer, 0x8E4)),
                speed: Vec2::new(float(outer, 0x8E8), float(outer, 0x8EC)),
                to: had_place.then(|| Vec2::new(float(outer, 0x8F0), float(outer, 0x8F4))),
                lift: float(rec, 0x44),
                ..Wander::default()
            };
            let pos = Vec3::new(float(outer, 0x280), float(outer, 0x284), float(outer, 0x288));
            let mut own = Own { pos, eyes: pos, ..crate::mind::tests::own() };
            own.speeds.skill = Skill { steady: skill_word(float(skill, 0x1720), float(skill, 0x1724), false), unfair: 0.0 };
            let known = Known { pos: Vec3::new(0.0, 1.0, 0.0), facing: Vec3::Z, distance: float(target, 0x5C), upright: false, ..crate::mind::tests::known() };
            let base = Vec3::new(float(rec, 0x18), float(rec, 0x1C), float(rec, 0x20));
            let got = w.aim_at(&own, &known, base, float(outer, 0xA4), &mut world);
            let want = [word(rec_after, 0x24), word(rec_after, 0x28), word(rec_after, 0x2C)];
            assert!([got.x, got.y, got.z].iter().zip(want).all(|(g, e)| same(e, g.to_bits())), "case {}: point {got:?} against {want:x?}", c.index);
            assert_eq!(rec_after[0xD0], rec[0xD0] & 0xEF, "case {}: the bit is cleared", c.index);
            made += 1;
        }
        assert!(made > 25 && left > 5, "made {made} left {left}");
    }
}
