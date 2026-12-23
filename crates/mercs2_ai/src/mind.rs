//! The mind of one agent: what he senses, his goals, his plan and the action he is in (`0x572780`, called per agent by the
//! AI update `0x58E9C0`, which the frame `0x4C9740` runs before its weapon and character passes).
//!
//! One think: the known people are looked at and weighed ([`Mind::sense`]: `0x576500`, `0x578600`, `0x578870`, `0x571830`),
//! the standing goal is laid under the others (`0x568DA0`), a changed first goal is planned for ([`crate::planner`],
//! `0x571E70`), the first step of the plan runs (`0x572140`, `0x581D60`), and the goals lose weight (`0x568F70`).
//! What comes out is a list of [`Command`]s for the person's body and weapon, the ones a player's pad gives his.
//!
//! The x360 twins of moved or stubbed PC code: `FUN_822D8890` (`0x571830`), `FUN_822E0D68` (`0x578870`),
//! `FUN_822E0988` (`0x578600`), `FUN_822C0318` (`0x5599C0`), `FUN_8230F920` (the verbs of `Ai.Goal`).

use mercs2_core::glam::Vec3;

use crate::actions::Action;
use crate::components::AiBehavior;
use crate::fight::{Aim, WeaponFacts};
use crate::heli;
use crate::place::{self, Anchor, Place, Speeds};
use crate::planner::{self, kind, StartFacts};
use crate::stimulus::{log_once, Looks, Record, Store};

/// The goals an agent holds at most (`0x5684BB`).
pub const GOAL_CAP: usize = 4;
/// How much more a goal must weigh to pass the first one (`0xB9B890`).
const FIRST_HOLDS: f32 = 1.05;
/// A goal that weighs no more than this is gone (`0xB977F8`).
const GOAL_GONE: f32 = 1.0e-4;
/// The standing goal of everyone: idle with this weight, kept (`mind + 0x754`, the agents of the mid-mission dump).
const STANDING_GOAL: Goal = Goal { weight: 0.05, ..Goal::of(kind::IDLE, 0) };
/// What a script's goal weighs without a priority (`0xBEB540`).
pub const SCRIPT_WEIGHT: f32 = 4.5;

/// The goal kind of a verb of `Ai.Goal`, by the hash of its name (`FUN_8230F920`); `None` for a verb whose kind is not
/// read (`Face`, `Follow` and the rest), which is refused.
pub fn verb_kind(verb: u32) -> Option<u32> {
    Some(match verb {
        0xB4DA_003B => kind::IDLE,
        0x61B1_FA75 => kind::ATTACK,
        0x6934_296B => kind::PATH,
        0x39F0_DE55 | 0x1148_CC88 | 0xAD29_45F1 => kind::MOVE,
        0x9DA9_7065 => kind::USE,
        0xDB41_017D => kind::EXIT,
        0xE2EC_63DD => kind::STOP,
        0xD70A_4682 => kind::LAND,
        0x202D_02BB => kind::TAKE_OFF,
        0x8602_E37D => 0x1B,
        0x65F8_BE99 => kind::CONVERSE,
        0x5F22_2BAF => 0x0E,
        _ => return None,
    })
}

/// The weight of a named priority (`0x5A4860`).
pub fn priority_weight(name: u32) -> Option<f32> {
    match name {
        0x719E_3347 => Some(14.0),
        0x6B2B_B854 => Some(3.0),
        0x0F4E_2651 => Some(0.25),
        _ => None,
    }
}

/// A goal (a record of 0x38 bytes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Goal {
    /// `+0x00`: [`planner::kind`].
    pub kind: u32,
    /// `+0x04`: whom or what it is about, 0 for nothing.
    pub target: u32,
    /// `+0x08`
    pub weight: f32,
    /// `+0x0C`: the weight is multiplied by this every think.
    pub keep: f32,
    /// `+0x10`: the place it is about.
    pub at: Option<Vec3>,
    /// `+0x1C`: which seats will do, for [`kind::USE`] ([`role_seats`]).
    pub seats: i32,
    /// `+0x20..+0x28`: how he goes along the path that is its target.
    pub along: Option<Along>,
    /// `+0x34`: the plan being run is for this goal.
    pub running: bool,
    /// `+0x35`: the mark `0x5693C0` puts on the goal that rules (`mov byte [esi+0x35], 1`) once the plan has been replaced; it
    /// clears every goal's and order's mark first. `0x568580` removes the first goal that has it. Every goal the exe makes
    /// starts without it (`0x567A94`..`0x567AAC`, `0x567AD7`..`0x567AE0`, `0x568100`).
    pub marked: bool,
    /// The cargo's drop height `Ai.Deliver` gives (`0x5A9117`); 0.0 for any other goal, which `HeliDeliver` (`0x549650`)
    /// reads as "none".
    pub drop_height: f32,
}

impl Goal {
    /// A goal as the exe makes one before it fills it in (`0x5A6183`): any seat will do.
    pub const fn of(kind: u32, target: u32) -> Goal {
        Goal { kind, target, weight: 0.0, keep: 1.0, at: None, seats: ANY_SEAT, along: None, running: false, marked: false, drop_height: 0.0 }
    }
}

/// Every seat will do, the better one first.
pub const ANY_SEAT: i32 = -1;

/// The seats a `Role` of "Enter" names (`0x5A48E0` -> `0x24746A0`), the bits a seat is worth ([`seat_worth`]). "driver",
/// "gunner" and "passenger" ask for that one; the other three take one of them out (their words are not known, no shipped
/// script says them); anything else is any seat.
pub fn role_seats(role: u32) -> i32 {
    match role {
        0xF864_DCAF => 4,
        0xBD19_5A80 => 2,
        0xD124_7BFB => 1,
        0x0651_F7BD => !2,
        0x1F7D_2B60 => !1,
        0x5C37_CE6A => !4,
        _ => ANY_SEAT,
    }
}

/// `0x536FF0`: what a seat is worth to someone who wants `seats`, by its `SeatParameters` word: the driver's 4, a gunner's
/// 2, a plain one 1; 0 for one he does not want.
pub fn seat_worth(word: u32, seats: i32) -> f32 {
    let mut worth = if word & 1 != 0 { 4 } else { 0 };
    if word & 2 != 0 {
        worth |= 2;
    } else if word & 4 == 0 && worth == 0 {
        worth = 1;
    }
    (worth & seats) as f32
}

/// `0x536E5C`..`0x536F94`: how good an entrance of a vehicle is for someone `far` (the square) from it: the nearer the
/// better, and a tenth of that for one in the `middle` of the vehicle (the square of 0.6 of its width) he is not at.
pub fn entrance_worth(far: f32, from_middle: f32, middle: f32) -> f32 {
    let worth = 1.0 / (far + 1.0);
    if far > middle && middle > from_middle { worth * 0.1 } else { worth }
}

/// A way into a vehicle (`0x537160`): the seat, its entrance, and where they are now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WayIn {
    pub vehicle: u32,
    pub seat: u32,
    pub entrance: u32,
    /// Where the entrance is, and which way one faces there.
    pub at: Vec3,
    pub facing: Vec3,
    /// `EntranceParameters +0x00`: from how far it is used.
    pub reach: f32,
    /// Nobody else sits there (`0x54BEE0`), and the vehicle stands on its wheels (`0x584FB0`).
    pub open: bool,
    /// How fast the vehicle moves.
    pub speed: f32,
}

/// What a script says with "PathMove" (`0x5A62E0`..`0x5A6692`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Along {
    /// The low word of `+0x20`: the point of the path he begins at.
    pub start: i32,
    /// Bits 16 and 17: what he does at the end.
    pub after: PathEnd,
    /// Bit 18: from the last point to the first.
    pub reverse: bool,
    /// `+0x24`: his speed, a share of the stick; 0 or less leaves the one he has.
    pub haste: f32,
    /// `+0x28`: he gives up when he has been off his way for longer, seconds; 0 for never.
    pub timeout: f32,
}

/// What comes after the end of a path: `Mode`, "OneWay", "Loop" or "Bounce" (`0x5A65CA`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PathEnd {
    #[default]
    Stop,
    /// From its beginning again.
    Loop,
    /// Back the other way.
    Bounce,
}

/// How long a finished goal is remembered (`[0xB9C174]` = 10.0, `0x567F00`, `0x567E60`).
const TIMER_LENGTH: f32 = 10.0;
/// The finished goals one agent remembers at most (`0x567F19`).
pub const TIMER_CAP: usize = 16;

/// A finished goal and the seconds left until it is forgotten: an entry of the timer list at `+0xE0` of the goal stack (`0x10`
/// bytes each, the count a dword at `+0x1E0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GoalTimer {
    /// `+0x00`: the goal's kind.
    pub kind: u32,
    /// `+0x04`: the goal's target.
    pub target: u32,
    /// `+0x08`: the goal's running byte (`+0x34` of the goal's record).
    pub running: bool,
    /// `+0x0C`: the seconds left.
    pub remaining: f32,
}

/// The goal stack (`outer + 0x10`), heaviest first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Goals {
    list: Vec<Goal>,
    /// `+0x1E6`: the first goal is not the one that was planned for.
    changed: bool,
    /// `+0xE0`, count at `+0x1E0`: the goals that were finished lately, each for [`TIMER_LENGTH`] seconds.
    timers: Vec<GoalTimer>,
}

/// The goals `0x5682B0` and `0x567E60` take for the same: the same kind and target, or both running (whatever the kinds), or
/// the same kind for an investigation or a scan (`0x17`, `0x23`).
fn same_goal_key(a: (u32, u32, bool), b: (u32, u32, bool)) -> bool {
    (a.0 == b.0 && a.1 == b.1) || (a.2 && b.2) || (a.0 == b.0 && matches!(b.0, kind::INVESTIGATE | kind::SCAN))
}

impl Goals {
    /// `0x567E60(list, goal, renew)`: whether the timer list has an entry the same as the goal (see `same_goal_key`); with
    /// `renew` an entry that is found has [`TIMER_LENGTH`] seconds left again.
    fn find_timer(&mut self, goal: (u32, u32, bool), renew: bool) -> bool {
        let Some(i) = self.timers.iter().position(|t| same_goal_key((t.kind, t.target, t.running), goal)) else { return false };
        if renew {
            self.timers[i].remaining = TIMER_LENGTH;
        }
        true
    }

    /// `0x568000`: the place of the entry with the fewest seconds left, the first of them; 0 for an empty list.
    fn lightest_timer(&self) -> usize {
        let mut best = 0;
        for (i, t) in self.timers.iter().enumerate() {
            if self.timers[best].remaining > t.remaining {
                best = i;
            }
        }
        best
    }

    /// `0x567F00`: a finished goal is remembered for [`TIMER_LENGTH`] seconds: one the same as an entry renews it, another
    /// goes in at the end, or in the place of the lightest entry when there are [`TIMER_CAP`].
    pub fn note_finished(&mut self, goal: &Goal) {
        let key = (goal.kind, goal.target, goal.running);
        if self.find_timer(key, true) {
            return;
        }
        let new = GoalTimer { kind: key.0, target: key.1, running: key.2, remaining: TIMER_LENGTH };
        if self.timers.len() >= TIMER_CAP {
            let at = self.lightest_timer();
            self.timers[at] = new;
        } else {
            self.timers.push(new);
        }
    }

    /// `0x567F80(dt)`: every entry has `dt` fewer seconds left, and one with less than 0 goes. The entry that moves up into
    /// its place is not looked at in this call.
    pub fn tick_timers(&mut self, dt: f32) {
        let mut i = 0;
        while i < self.timers.len() {
            self.timers[i].remaining -= dt;
            if 0.0 > self.timers[i].remaining {
                self.timers.remove(i);
            }
            i += 1;
        }
    }

    /// The goals that were finished lately.
    pub fn finished(&self) -> &[GoalTimer] {
        &self.timers
    }

    /// `0x568890`: the weight of the first goal. With no goal the exe answers a float read from outside the stack (`[list -
    /// 0x30] - [0xB929D8]` held between 0 and `[0xB97EEC]`), a value the port has no source for: `None`.
    pub fn first_weight(&self) -> Option<f32> {
        self.list.first().map(|g| g.weight)
    }

    pub fn first(&self) -> Option<&Goal> {
        self.list.first()
    }

    pub fn all(&self) -> &[Goal] {
        &self.list
    }

    /// `0x5682B0`: a goal the same as one in the list (see `same` below) replaces it where it is, and the answer is false;
    /// another goes in before the first that weighs less, or last while there is room. True when it went in as a new one.
    pub fn push(&mut self, new: Goal) -> bool {
        // `0x5682F1..0x56831C`: the same goal is one with the kind and the target, or one whose plan runs too (both running
        // bytes set, whatever the kinds), or one of the same kind for an investigation or a scan (`0x17`, `0x23`).
        let same = |g: &Goal| same_goal_key((g.kind, g.target, g.running), (new.kind, new.target, new.running));
        if let Some(i) = self.list.iter().position(same) {
            // `0x5683AE..0x568406`: the entry is the new goal, its running byte too. `0x5683A3..0x5683A7`: the flag goes up
            // when the first entry's plan was running, and the new goal's is, and the kinds differ.
            let old = self.list[i];
            if i == 0 && old.running && new.running && old.kind != new.kind {
                self.changed = true;
            }
            self.list[i] = new;
            self.sort();
            return false;
        }
        let room = (self.list.len() < GOAL_CAP).then_some(self.list.len());
        let Some(at) = self.list.iter().position(|g| g.weight * FIRST_HOLDS < new.weight).or(room) else { return false };
        self.list.truncate(GOAL_CAP - 1);
        let at = at.min(self.list.len());
        self.list.insert(at, new);
        if at == 0 {
            self.changed = true;
        }
        true
    }

    /// `0x568580`: the first goal that has the mark (`+0x35`) goes, the ones after it move up; the flags and the timers stay
    /// as they are. True when one went.
    pub fn remove_marked(&mut self) -> bool {
        let Some(i) = self.list.iter().position(|g| g.marked) else { return false };
        self.list.remove(i);
        true
    }

    /// `0x5689E0` with `edi` = `at` < the count: goal `at` goes, the ones after it move up. With `at` 0 the exe jumps through
    /// the slot `[0x244F7C8]` to a virtual-machine stub (`0x24B84F0`, the same in all 36 dumps; its body is not read): the
    /// port leaves the list as it is and logs it. An `at` past the end changes nothing.
    pub fn remove_at(&mut self, at: usize, world: &mut dyn MindWorld) {
        if at == 0 {
            world.unported("0x005689E0 with edi == 0: SecuROM VM stub in every dump; needs a live read", 0x56_89E0);
        } else if at < self.list.len() {
            self.list.remove(at);
        }
    }

    /// `0x568DA0`: the standing goal lies under the others; an idle goal a script made heavier stays as it is.
    fn push_standing(&mut self) {
        if !self.list.iter().any(|g| g.kind == kind::IDLE) {
            self.push(STANDING_GOAL);
        }
    }

    /// `0x568640`: heaviest first; the first keeps its place against one that is hardly heavier.
    fn sort(&mut self) {
        for _ in 1..self.list.len() {
            let mut still = true;
            for i in 0..self.list.len() - 1 {
                let hold = if i == 0 { FIRST_HOLDS } else { 1.0 };
                if self.list[i].weight * hold < self.list[i + 1].weight {
                    self.list.swap(i, i + 1);
                    self.changed |= i == 0;
                    still = false;
                }
            }
            if still {
                break;
            }
        }
    }

    /// `0x568F70` with `0x568840`: every goal loses weight by its own rate, and goes when nothing is left of it.
    fn fade(&mut self) {
        let first = self.list.first().map(|g| (g.kind, g.target));
        self.list.retain_mut(|g| {
            g.weight *= g.keep;
            g.weight > GOAL_GONE
        });
        if first != self.list.first().map(|g| (g.kind, g.target)) {
            self.changed = true;
        }
        self.sort();
    }

    /// `0x568FE0` (`done` is its flag) / `0x569260` (no flag, as `done` false): the first goal is over. A lone idle goal
    /// stays and is planned for anew.
    fn pop(&mut self, done: bool) {
        // `0x569282`, `0x569041`: a goal given up is noted as finished (`0x567F00`) before it goes, a lone idle goal too; one
        // finished with the flag (`0x569103`) is not. With no goal the exe notes whatever the first record holds, which the
        // port has no value for: nothing is noted.
        if let (false, Some(first)) = (done, self.list.first().copied()) {
            self.note_finished(&first);
        }
        let lone_idle = self.list.len() == 1 && self.list[0].kind == kind::IDLE;
        if !lone_idle && !self.list.is_empty() {
            self.list.remove(0);
        }
        if !self.list.is_empty() {
            self.changed = true;
        }
    }
}

/// The goals the scripts gave (`outer + 0x2A0`): a queue, done one after the other. While its first weighs at least as
/// much as the agent's own first goal, it rules (`FUN_822B1780`).
#[derive(Clone, Debug, PartialEq)]
pub struct Orders {
    list: Vec<(u32, Goal)>,
    /// `+0x484`: the handle the next order gets. The exe's reset (`0x568B70`) and the order push both use it as "next", so
    /// it starts at 1 and the push takes it and counts it up.
    given: u32,
    /// `+0x488`: the first order is not the one that was planned for.
    changed: bool,
}

impl Default for Orders {
    /// The orders' block as `0x568B70` leaves it: no order, the next handle 1, the flag down.
    fn default() -> Self {
        Orders { list: Vec::new(), given: 1, changed: false }
    }
}

/// The orders an agent holds at most (`FUN_822CEF18`).
pub const ORDER_CAP: usize = 16;

impl Orders {
    pub fn first(&self) -> Option<&Goal> {
        self.list.first().map(|o| &o.1)
    }

    /// The order push (PC `0x03330000`, reached through `0x567BE0`; the Xbox 360 twin `FUN_822CEF18` reads the same way): the
    /// goal goes last, with the next handle, which then counts up; `None` when there are 16. The flag goes up when it is the
    /// only order.
    pub fn push(&mut self, goal: Goal) -> Option<u32> {
        if self.list.len() >= ORDER_CAP {
            return None;
        }
        let handle = self.given;
        self.given += 1;
        self.list.push((handle, goal));
        self.changed |= self.list.len() == 1;
        Some(handle)
    }

    /// `0x567C60`: the order of a handle goes, and the ones after it move up; handle 0 is the exe's clear (`0x567B70`), which
    /// empties the list, puts the handle counter back at 1 and the flag down, and answers true whether or not there were any.
    /// True when the handle was there.
    pub fn remove(&mut self, handle: u32) -> bool {
        if handle == 0 {
            self.list.clear();
            self.given = 1;
            self.changed = false;
            return true;
        }
        let Some(i) = self.list.iter().position(|o| o.0 == handle) else { return false };
        self.list.remove(i);
        self.changed |= i == 0 && !self.list.is_empty();
        true
    }
}

/// The relation bands of an agent's table (`outer + 0x17F0`: limits at `+0x320`, flags at `+0x35C`), as the agents of the
/// mid-mission dump have it: what he may do to someone he feels so about.
const RELATION_BANDS: [(f32, f32, u32); 4] = [(-100.0, -33.0, 0x07), (-33.0, 0.0, 0x04), (0.0, 33.0, 0x28), (33.0, 100.1, 0x38)];
/// The flag of a band that makes someone an enemy to attack (`0x5788D6`).
pub const MAY_ATTACK: u32 = 0x02;

/// `0x544380` (`eax` = the agent, its kind `+0x14`'s low byte): a driver's or a pilot's seat, a kind other than 0, 6 and 7.
pub fn is_driver_seat(kind: u8) -> bool {
    !matches!(kind, 0 | 6 | 7)
}

/// `0x57B8A0(front, own, place)` for `way = place - own` and `facing = front - own`: the place is to the left of the way he
/// faces. The exe answers `0 > (way.z * facing.x - way.x * facing.z)`; this is its negation (`a - b` against `b - a` are exact
/// negatives), `> 0`, and a NaN is on neither side.
pub fn is_left_of(way: Vec3, facing: Vec3) -> bool {
    way.x * facing.z - way.z * facing.x > 0.0
}

/// `0x412850`: the flags of the band a relation is in.
pub fn relation_flags(relation: f32) -> u32 {
    RELATION_BANDS.iter().find(|b| b.0 <= relation && relation < b.1).map_or(0, |b| b.2)
}

/// Someone who could be noticed this think, as the world has him.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Person {
    pub guid: u32,
    /// The point of him that is looked at and aimed at.
    pub pos: Vec3,
    pub velocity: Vec3,
    /// Which way he looks, and whether he stands upright.
    pub facing: Vec3,
    pub upright: bool,
    /// How the agent feels about him (`0x5880D0`).
    pub relation: f32,
    /// From how far he is seen and heard ([`crate::stimulus::Stimulus`]).
    pub visibility: f32,
    pub audibility: f32,
    /// The agent looks at him in this think ([`crate::stimulus::Looks`]).
    pub looked_at: bool,
    /// Nothing solid stands between the agent's eyes and the point.
    pub in_view: bool,
    pub dead: bool,
}

/// An entry of the agent's list of what he knows (`outer + 0xC28`): people, and the noises, hits and deaths he noticed.
/// Its head up to `+0x4C` is that of the stimulus record it was made from ([`crate::stimulus::Record`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Known {
    /// `+0x00`: flags. Bit 0 picks the memory `0x56E050` gives the entry ([`Known::reset`]); bit 26 makes `0x56E4C0` move his
    /// place on by `1 - 1 / (unseen + 1)` of his velocity rather than by `unseen` of it. `0x5773B0` reads the low three bits
    /// (3 for something that happened) and bits 3..8 (which kind).
    pub flags: u32,
    /// `+0x04`: the record's second flags word; bit 6 is a player's (`0x5441D0`).
    pub flags2: u32,
    /// `+0x08`: where he was last, moved on by his speed while he is out of sight.
    pub pos: Vec3,
    /// `+0x14`: how many times his place has been written (`0x56E460`, `0x56E4C0`; `0x56DE80` makes it one more than the
    /// larger of the two entries').
    pub thinks: u32,
    /// `+0x18..+0x28`: four words `0x56DE80` copies, which nothing the port ports reads.
    pub block_18: [u32; 4],
    /// `+0x28`: a person's velocity; for something that happened, the way it sounded from.
    pub velocity: Vec3,
    /// `+0x34`: the amount of a hit.
    pub amount: f32,
    /// `+0x38`: who is blamed for a hit or a death.
    pub blamed: u32,
    /// `+0x3C`
    pub word_3c: f32,
    /// `+0x40`: the record's id; for a person his guid.
    pub guid: u32,
    /// `+0x44`: whose it is.
    pub owner: u32,
    /// `+0x48`: who caused it.
    pub source: u32,
    /// `+0x4C`: flags; `0x56DE80` copies bits 0 and 1.
    pub flags_4c: u32,
    /// `+0x50` (INFERRED: the three words `0x56E460` copies from his body's record): [`Person::facing`] and
    /// [`Person::upright`] when he was sensed last. The exe asks his body in every think (`0x559201`, `0x5633BB`), also
    /// while he is out of sight.
    pub facing: Vec3,
    pub upright: bool,
    /// `+0x5C`
    pub distance: f32,
    /// `+0x60`: the same on the ground plane, √(dz² + dx²) (`0x580640`).
    pub flat: f32,
    /// `+0x64`: how much of him is sensed now.
    pub sensed: f32,
    /// `+0x68`
    pub clearness: f32,
    /// `+0x6C`, `+0x70`: what of him is heard and seen now; `0x574170` zeroes them when he is not sensed.
    pub heard: f32,
    pub seen: f32,
    /// `+0x80`: where he was seen last.
    pub seen_at: Vec3,
    /// `+0x8C`: since he was sensed last, seconds.
    pub unseen: f32,
    /// `+0x90`, and the value `+0x94` gives it again when he is sensed (`0x56E4C0`).
    pub memory_left: f32,
    /// `+0x94`: [`Known::reset`] makes it 3.0 for an entry with bit 0 of its flags, else 30.0.
    pub memory: f32,
    /// `+0x98`, `+0x9C`: written 0 by `0x56E050`.
    pub at_98: f32,
    pub at_9c: f32,
    /// `+0xA0`
    pub relation: f32,
    /// `+0xA8`: the side of whom it is about (INFERRED: `0x5770A0` compares it with the agent's own, `outer + 0x17E0`).
    pub side: u32,
    /// `+0xA4`, `+0xAC`: written 0 by `0x56E050`.
    pub at_a4: f32,
    pub at_ac: f32,
    /// `+0xB0`: written 0 by `0x56E050`.
    pub at_b0: u32,
    /// `+0xB4`: 2.0 (`[0xB92874]`) from `0x56E050`; `+0xB8`: 0.1 (`[0xB92B58]`); `+0xBC`: 30.0 (`[0xB977D0]`).
    pub at_b4: f32,
    pub at_b8: f32,
    pub at_bc: f32,
    /// `+0xC0`: written 0 by `0x56E050`.
    pub at_c0: f32,
    /// `+0xC4`: how much of a threat he is.
    pub threat: f32,
    /// `+0xC8`, `+0xCC`, `+0xD0`, `+0xD4`, `+0xE4`: written 0 by `0x56E050`.
    pub at_c8: f32,
    pub at_cc: f32,
    pub at_d0: f32,
    pub at_d4: f32,
    pub at_e4: f32,
    /// `+0xE8`: flags; `0x56E050` clears all but bits 10 and up, `0x56E4C0` reads bit 1 (his place at the moment he was seen
    /// is kept in `seen_at` while it is set).
    pub flags_e8: u32,
}

/// The memory of an entry with bit 0 of its flags (`[0xBA8990]`).
const MEMORY_SHORT: f32 = 3.0;

impl Known {
    /// `0x56DE80(dst = eax, src = ecx)`: the entry takes the other's flags, its words at `+0x04`, its place, `+0x18..+0x28`,
    /// its velocity and `+0x34..+0x4C`, and bits 0 and 1 of its `+0x4C`. Its count of writes (`+0x14`) becomes one more than
    /// the larger of the two.
    pub fn copy_assign(&mut self, src: &Known) {
        self.flags = src.flags;
        self.flags2 = src.flags2;
        self.pos = src.pos;
        self.block_18 = src.block_18;
        self.thinks = self.thinks.max(src.thinks).wrapping_add(1);
        self.velocity = src.velocity;
        self.amount = src.amount;
        self.blamed = src.blamed;
        self.word_3c = src.word_3c;
        self.guid = src.guid;
        self.owner = src.owner;
        self.source = src.source;
        self.flags_4c = (self.flags_4c & !3) | (src.flags_4c & 3);
    }

    /// `0x56E460(dst = eax, src = ecx)`: the entry takes the place, the three words at `+0x50`, and the two distances (`+0x5C`,
    /// `+0x60`) of the record of his body; its count of writes goes up by one.
    pub fn renew_from(&mut self, src: &Known) {
        self.pos = src.pos;
        self.thinks = self.thinks.wrapping_add(1);
        self.facing = src.facing;
        self.distance = src.distance;
        self.flat = src.flat;
    }

    /// `0x56E050(entry = eax)`: the entry as it is when it is made: nothing unseen yet, its memory 3.0 with bit 0 of its flags
    /// and 30.0 without, its weights and threats off, the place he was seen at his place, and the flags above bit 9 kept.
    pub fn reset(&mut self) {
        let memory = if self.flags & 1 != 0 { MEMORY_SHORT } else { FORGET };
        self.unseen = 0.0;
        self.memory = memory;
        self.memory_left = memory;
        self.flags_e8 &= 0xFFFF_FC00;
        self.at_b4 = AT_HAND;
        self.at_ac = 0.0;
        self.relation = 0.0;
        self.at_a4 = 0.0;
        self.at_b8 = DANGER_ADDED;
        self.at_bc = FORGET;
        self.at_c0 = 0.0;
        self.at_b0 = 0;
        self.at_98 = 0.0;
        self.at_9c = 0.0;
        self.threat = 0.0;
        self.at_c8 = 0.0;
        self.at_cc = 0.0;
        self.at_d0 = 0.0;
        self.at_d4 = 0.0;
        self.at_e4 = 0.0;
        self.seen_at = self.pos;
    }

    /// `0x56E830(eax = entry)`: how the agent feels about it, `+0xE4`; with bit 9 of `+0xE8` set no better than -38
    /// (`[0xBEACA4]`).
    pub fn feeling(&self) -> f32 {
        if self.flags_e8 & 0x200 != 0 && self.at_e4 > FEELING_HELD {
            FEELING_HELD
        } else {
            self.at_e4
        }
    }

    /// `0x588B20(entry)` (slot body `0x5855C0`, `ret 4`): the vehicle or the man behind it, `+0x48`; 0 for something that
    /// happened (bit 0 of the flags) and for the flag patterns 4 and 0xC under `0x1E`.
    pub fn linked(&self) -> u32 {
        if self.flags & 1 != 0 || matches!(self.flags & 0x1E, 0x4 | 0xC) {
            0
        } else {
            self.source
        }
    }
}

/// One of the two players' records in the AI manager (`[0x1175E54] + 0x414 + 0x54·i`, their count at `+0x4BC`), as far as
/// `0x591950` reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlayerSlot {
    /// `+0x00`, `+0x48`: the two guids it is found by.
    pub guid: u32,
    pub second: u32,
    /// `+0x50`
    pub flags: u32,
}

/// `0x591950(esi = [0x1175E54], edi = guid)`: bit 0 of `+0x50` of the first player's record with that guid; false when
/// none has it.
pub fn player_flag(players: &[PlayerSlot], guid: u32) -> bool {
    players.iter().find(|p| p.guid == guid || p.second == guid).is_some_and(|p| p.flags & 1 != 0)
}

/// `[0xD2D838]`, `[0xB97EEC]`: from this much in `+0xAC` an entry counts, with and without bit 0 of `+0xE8`.
const COUNTS_FROM: f32 = 0.99;
const COUNTS_FROM_HINTED: f32 = 0.01;
/// `[0xBEAADC]`, `[0xBEAAD8]`: the limits of the three standings `0x56B1E0` tells apart.
const STANDING_LOW: f32 = -33.0;
const STANDING_HIGH: f32 = 33.0;
/// `[0xBEAAE8]`, `[0xB92870]`: what `0x56E260` holds a feeling between.
const FEELING_LEAST: f32 = -100.0;
const FEELING_MOST: f32 = 100.0;

/// `0x56B1E0(who, new; xmm0 = old)`: `0x56DDF0` is given `who` when a feeling passes from one standing to another: below
/// -33, above 33, between. `quiet` is `[0xDFBD77]` not 0: then nobody is told.
pub fn tell_standing(who: u32, old: f32, new: f32, quiet: bool, post: impl FnOnce(u32)) {
    // a NaN stands between
    let standing = |x: f32| {
        if STANDING_LOW > x {
            0
        } else if x > STANDING_HIGH {
            2
        } else {
            1
        }
    };
    if !quiet && standing(old) != standing(new) {
        post(who);
    }
}

impl Known {
    /// `0x56E340(entry)` (`ret 4`): whether what he feels about it counts. True from 0.99 in `+0xAC`, or from 0.01 with
    /// bit 0 of `+0xE8`; true as well for a player `0x591950` does not flag whose entry has `flags & 0x1F` equal to 2 (or 0x22
    /// and the like: bit 0 clear, `flags & 0x1E` equal to 2) and something behind it. `flagged` is `0x591950`.
    pub fn counts(&self, flagged: impl FnOnce(u32) -> bool) -> bool {
        let followed = is_players(self.flags2) && !flagged(self.guid) && self.flags & 1 == 0 && self.flags & 0x1E == 2 && self.source != 0;
        followed || self.at_ac >= COUNTS_FROM || (self.flags_e8 & 1 != 0 && self.at_ac >= COUNTS_FROM_HINTED)
    }

    /// `0x5679F0(entry)` (`ret 4`): how he feels about what an entry stands for: 0 while it does not count
    /// ([`Known::counts`]), `+0xA4` for a player `0x591950` flags, else [`Known::feeling`].
    pub fn felt(&self, mut flagged: impl FnMut(u32) -> bool) -> f32 {
        if !self.counts(&mut flagged) {
            0.0
        } else if self.is_flagged_player(flagged) {
            self.at_a4
        } else {
            self.feeling()
        }
    }

    /// `0x589430(edx = entry)`: a player's entry that `0x591950` flags.
    pub fn is_flagged_player(&self, flagged: impl FnOnce(u32) -> bool) -> bool {
        is_players(self.flags2) && flagged(self.guid)
    }

    /// `0x56EBB0(esi = entry; who, value)` (`ret 8`): his feeling about it (`+0xE4`) becomes `value`; for a player whose
    /// value changes, [`tell_standing`] hears of it first.
    pub fn set_feeling(&mut self, value: f32, who: u32, quiet: bool, post: impl FnOnce(u32)) {
        // `0x56EBCD`: a NaN is unequal to everything
        if is_players(self.flags2) && self.at_e4 != value {
            tell_standing(who, self.at_e4, value, quiet, post);
        }
        self.at_e4 = value;
    }

    /// `0x56E7D0(esi = entry; who, value)` (`ret 8`): how the two sides stand (`+0xA0`) and his feeling (`+0xE4`,
    /// [`Known::set_feeling`]) both become `value`.
    pub fn set_relation(&mut self, value: f32, who: u32, quiet: bool, post: impl FnOnce(u32)) {
        self.relation = value;
        self.set_feeling(value, who, quiet, post);
    }

    /// `0x56E260(entry, who, delta)` (`ret 0xC`): for a player's entry that `0x591950` does not flag, `delta` is added to
    /// his feeling, held between -100 and 100. Any other entry is left alone.
    pub fn change_feeling(&mut self, delta: f32, who: u32, flagged: impl FnOnce(u32) -> bool, quiet: bool, post: impl FnOnce(u32)) {
        if !is_players(self.flags2) || flagged(self.guid) {
            return;
        }
        let sum = self.at_e4 + delta;
        // a NaN passes both limits
        self.set_feeling(sum.clamp(FEELING_LEAST, FEELING_MOST), who, quiet, post);
    }
}

impl Known {
    /// `0x580490(eax = eyes, esi = entry)`: the way from the eyes to the entry's place (`+0x50`), how far it is (`+0x5C`)
    /// and how far on the ground (`+0x60`).
    pub fn stand_from(&mut self, eyes: [f32; 3]) {
        let (way, flat, all) = way_to(eyes, self.pos.to_array());
        self.facing = Vec3::from_array(way);
        self.distance = all.sqrt();
        self.flat = flat.sqrt();
    }

    /// `0x56E4C0(edi = entry; list)` (`ret 4`): its place for a think in which he may not have sensed it. While it is sensed
    /// and nothing has passed since, the place is only noted (`+0x80`). Otherwise the place where it was last is moved on by
    /// its velocity: by the seconds unseen, or with bit 26 of the flags by `1 - 1/(unseen + 1)`. When what stands behind it
    /// ([`Known::linked`]) is known, the entry is renewed from that instead. True when the velocity moved it.
    pub fn move_on(&mut self, behind: impl FnOnce(u32) -> Option<Known>) -> bool {
        // `0x56E4C3`: a NaN in `+0x64` needs a time unseen above 0, as a value above 0 does
        if !(0.0 >= self.sensed || self.unseen > 0.0) {
            self.seen_at = self.pos;
            self.flags_e8 &= !2;
            return false;
        }
        if self.flags_e8 & 2 == 0 {
            self.seen_at = self.pos;
            self.flags_e8 |= 2;
        }
        let linked = self.linked();
        if linked != 0 && self.flags_4c & 1 == 0 {
            if let Some(other) = behind(linked) {
                self.memory_left = self.memory;
                self.unseen = 0.0;
                self.renew_from(&other);
                return false;
            }
        }
        let k = if self.flags & 0x0400_0000 != 0 { 1.0 - 1.0 / (self.unseen + 1.0) } else { self.unseen };
        let (v, from) = (self.velocity, self.seen_at);
        self.pos = Vec3::new(v.x * k + from.x, from.y + v.y * k, from.z + v.z * k);
        self.thinks = self.thinks.wrapping_add(1);
        true
    }
}

/// The way from `from` to `to`, its square on the ground (`dz² + dx²`) and its square (`dy² + ` that), in SSE.
fn way_to(from: [f32; 3], to: [f32; 3]) -> ([f32; 3], f32, f32) {
    let way = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let flat = way[2] * way[2] + way[0] * way[0];
    (way, flat, way[1] * way[1] + flat)
}

/// What `0x580560` reads of the one who senses (`esi`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Senser {
    /// `+0x00`
    pub eyes: [f32; 3],
    /// `+0x0C`
    pub facing: [f32; 3],
    /// `+0x18`, `+0x1C`: how well he hears and sees.
    pub hearing: f32,
    pub vision: f32,
    /// `+0x20`: the cosine of half his field of view.
    pub view_cos: f32,
    /// `+0x24`
    pub gain: f32,
    /// `+0x28`: what is heard and seen together must be above this.
    pub least: f32,
}

/// `[0xB9C650]`: how much further a close look and ear reach.
const CLOSE_LOOK: f32 = 1.5;

/// `0x580560(ecx = record, edx = first, esi = senser; sense, close)` (`ret 8`): what his eyes and ears have of a record.
/// `sense` is the `0x78` bytes of a sense: the head of an entry, then the way to it, the distances, `+0x68` clearness,
/// `+0x6C` heard, `+0x70` seen, and `marks` (`+0x74`: bit 0 a ray is to say whether the way is free). True when there is
/// enough of it; then the sense has the record's head as well ([`Known::copy_assign`]).
pub fn measure(sense: &mut Known, marks: &mut u32, record: &Record, senser: &Senser, close: bool, first: bool) -> bool {
    *marks &= !5;
    (sense.sensed, sense.clearness, sense.heard, sense.seen) = (0.0, 0.0, 0.0, 0.0);
    let reach = if close { CLOSE_LOOK } else { 1.0 };
    sense.flags_4c = (sense.flags_4c & !2) | (record.bits & 2);
    let (way, flat, all) = way_to(senser.eyes, record.at);
    sense.facing = Vec3::from_array(way);
    sense.flat = flat.sqrt();
    sense.distance = all.sqrt();
    let distance = sense.distance;
    let sight = senser.vision * senser.gain;
    let ray = u32::from(first);
    if record.heard > 0.0 {
        let range = senser.hearing * senser.gain * reach * record.heard;
        if range > distance {
            *marks = (*marks & !1) | ray;
            sense.heard = 1.0 - distance / range;
        }
    }
    if record.seen > 0.0 {
        let range = sight * reach * record.seen;
        let clear = range * 0.75;
        let clear = clear * clear;
        sense.clearness = clear / (clear + all);
        // `0x5806E5`: within 2 m whatever way he looks and however short his sight
        let f = senser.facing;
        if 2.0 > distance || ((f[2] * way[2] + f[1] * way[1]) + f[0] * way[0] > senser.view_cos * distance && range > distance) {
            *marks = (*marks & !1) | ray;
            sense.seen = 1.0 - distance / range;
        }
    }
    // what happened needs no ray
    if record.flags & 1 != 0 {
        *marks &= !1;
    }
    // `0x58079D`: above the least; a NaN is not
    let enough = sense.heard + sense.seen > senser.least;
    if record.flags2 & 0x10 != 0 {
        *marks &= !1;
        (sense.heard, sense.seen) = (1.0, 1.0);
    } else if !enough {
        return false;
    }
    sense.copy_assign(&head_of(record));
    true
}

/// The head of an entry as its record has it, `+0x00..+0x4C`.
fn head_of(record: &Record) -> Known {
    Known {
        flags: record.flags,
        flags2: record.flags2,
        pos: Vec3::from_array(record.at),
        thinks: record.stamp,
        block_18: record.rot.map(f32::to_bits),
        velocity: Vec3::from_array(record.sound),
        amount: record.amount,
        blamed: record.blamed,
        word_3c: record.word_3c,
        guid: record.id as u32,
        owner: record.owner,
        source: record.source,
        flags_4c: record.bits,
        ..Known::default()
    }
}

/// An entry of the list at `outer + 0x1190` (0x18 bytes, the count at `+0x180` of the list).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Direction {
    /// `+0x00`
    pub source: u32,
    /// `+0x04`
    pub way: [f32; 3],
    /// `+0x10`
    pub kind: u32,
}

/// `[0xDFDCB4]`, `[0xBEACB0]`: how near the same two ways of kind 1 must be, of another source and of the same.
const SAME_WAY: f32 = 0.98;
const SAME_WAY_OF_ONE: f32 = f32::from_bits(0x3F7F_06F7);

/// `0x5548B0(ecx = list, edi = way; source, kind)` (`ret 8`): the first entry of that kind that stands for `way`. Kind 2 by
/// the source alone, kind 1 by the dot product of the ways; no other kind is ever found.
pub fn direction_known(list: &[Direction], way: [f32; 3], source: u32, kind: u32) -> Option<usize> {
    list.iter().position(|d| {
        if d.kind != kind {
            return false;
        }
        if kind == 2 && d.source == source {
            return true;
        }
        let within = if d.source == source { SAME_WAY_OF_ONE } else { SAME_WAY };
        kind == 1 && (d.way[2] * way[2] + way[1] * d.way[1]) + d.way[0] * way[0] > within
    })
}

/// `0x5441D0`: bit 6 of an entry's second flags word, a player's.
pub fn is_players(flags2: u32) -> bool {
    flags2 & 0x40 != 0
}

/// `[0xBEACA4]`
const FEELING_HELD: f32 = -38.0;
/// `0x5773B0` leaves this in `+0x98` of what it reacted to (`[0xBEB654]`), and `0x574170` then does not sense it again.
const REACTED: f32 = f32::from_bits(0x4479_F99A);

/// What the walk over the stimulus records reads of the agent himself.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Heeding {
    /// `outer + 8`
    pub own: u32,
    /// `outer + 0x7D0`: a record with any of these bits in its two flags words is passed over.
    pub reject: [u32; 2],
    /// `outer + 0x7D8`: a record without all of these is passed over.
    pub require: [u32; 2],
    /// `outer + 0x17DC` bit 7: of what he does not know yet, only records with bit 27 or any of bits 0..2 are looked at.
    pub wary: bool,
    /// `outer + 0x144C`: seven entries he asks about in every think, as places in his list.
    pub slots: [Option<usize>; 7],
}

/// What the walk calls on the agent. Places are those of his list of what he knows; as the exe's pointers do, a place
/// must keep naming the same entry, readable, until [`walk`] returns, also after [`Notices::lose`].
pub trait Notices {
    /// The entry he has for `guid` (`0x8242B0` on the table at `outer + 0xA28`).
    fn known(&mut self, guid: u32) -> Option<usize>;
    /// The entry at a place.
    fn entry(&mut self, at: usize) -> &mut Known;
    /// `0x559B10`, `0x56F390`, `0x56EC10`: the entry goes.
    fn lose(&mut self, at: usize);
    /// `0x56E4C0`: its place is brought up to date.
    fn moved(&mut self, at: usize);
    /// `0x580490`
    fn told(&mut self, at: usize);
    /// `0x589430`
    fn suspected(&mut self, at: usize) -> bool;
    /// `0x5808E0`: what his eyes and ears have of the record. The `+0x74` word of the sense it made, or `None` when nothing
    /// is made. `close` is the byte `0x574170` hands on, `first` whether the record is that of the first slot.
    fn sense(&mut self, record: &Record, close: bool, first: bool) -> Option<&mut u32>;
    /// `[[0x01175E2C] + 0x41014]`: how many senses all agents have made.
    fn senses_made(&mut self) -> u32;
    /// `0x574170`, as [`walk`] and [`walk_list`] call it: [`consider`].
    fn consider(&mut self, heed: &Heeding, record: &Record, known: Option<usize>, close: bool, found: &mut u32) -> bool {
        consider(heed, self, record, known, close, found)
    }
}

/// `0x574170(eax = entry; outer, record, byte)` (`ret 0xC`): one record, with the entry he has for it. Counts in `found`
/// (`outer + 0x81C`) the senses made. False when the record is gone for him.
pub fn consider<W: Notices + ?Sized>(heed: &Heeding, world: &mut W, record: &Record, known: Option<usize>, close: bool, found: &mut u32) -> bool {
    // `0x47B33E`: the walk of the slots has asked about it in this think
    if known.is_some_and(|at| world.entry(at).flags_e8 & 0x40 != 0) {
        return true;
    }
    if record.flags2 & 0x10 != 0 {
        if let Some(at) = known {
            world.lose(at);
        }
        return false;
    }
    if record.flags2 & 0x20 != 0 {
        let Some(at) = known else { return false };
        world.moved(at);
        world.told(at);
    }
    let mut close = close;
    if let Some(at) = known {
        if close {
            close = world.entry(at).feeling() < SUSPECT || world.suspected(at);
        }
        if !close && !heed.wary && is_players(world.entry(at).flags2) {
            close = true;
        }
        if world.entry(at).at_98 > 0.0 {
            return true;
        }
    }
    let first = heed.slots[0].is_some_and(|at| world.entry(at).guid == record.id as u32);
    if let Some(mark) = world.sense(record, close, first) {
        *mark = (*mark & !2) | if known.is_some() { 2 } else { 0 };
        *found = found.wrapping_add(1);
    } else if let Some(at) = known {
        let k = world.entry(at);
        (k.sensed, k.heard, k.seen) = (0.0, 0.0, 0.0);
    }
    true
}

/// `0x574030(eax = list, edi = outer; byte)` (`ret 4`): every record of one of the four lists that is the agent's to notice
/// goes to [`consider`].
pub fn walk_list<W: Notices + ?Sized>(heed: &Heeding, world: &mut W, store: &Store, list: usize, close: bool, found: &mut u32) {
    for &id in store.list(list) {
        let Some(r) = store.record(id) else { continue };
        if r.id as u32 == heed.own || r.bits & 2 == 0 {
            continue;
        }
        // of his own, only a hit
        if r.owner == heed.own && r.flags & 0x1FF != 0x23 {
            continue;
        }
        if r.flags == 0x0200_0000 && r.flags2 == 0 {
            continue;
        }
        if r.flags & heed.reject[0] | r.flags2 & heed.reject[1] != 0 {
            continue;
        }
        if r.flags & heed.require[0] != heed.require[0] || r.flags2 & heed.require[1] != heed.require[1] {
            continue;
        }
        let known = world.known(r.id as u32);
        if heed.wary && known.is_none() && r.flags & 0x0800_0000 == 0 && r.flags & 7 == 0 {
            continue;
        }
        world.consider(heed, r, known, close, found);
    }
}

/// What one walk leaves at `outer + 0x818` and `+0x81C`: the first of the senses it made, and how many.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Walked {
    pub first: u32,
    pub found: u32,
}

/// `0x573E70(eax = outer; dt, byte)` (`ret 8`): the think's walk. First the seven slots, each with what stands behind it,
/// then every list whose time has come ([`Looks::due`]). `close` is what `0x572780` passes: fewer than 0x30 rays wait.
pub fn walk<W: Notices + ?Sized>(heed: &Heeding, world: &mut W, store: &Store, looks: &mut Looks, dt: f32, close: bool) -> Walked {
    let first = world.senses_made();
    let mut found = 0;
    let mut asked = Vec::new();
    for at in heed.slots.into_iter().flatten() {
        if world.entry(at).flags_e8 & 0x40 != 0 {
            continue;
        }
        if let Some(r) = store.find(world.entry(at).guid as i32).and_then(|id| store.record(id)) {
            if world.consider(heed, r, Some(at), close, &mut found) {
                world.entry(at).flags_e8 |= 0x40;
                asked.push(at);
            }
        }
        let behind = world.entry(at).linked();
        if behind == 0 {
            continue;
        }
        let Some(other) = world.known(behind) else { continue };
        if world.entry(other).flags_e8 & 0x40 != 0 {
            continue;
        }
        let Some(r) = store.find(behind as i32).and_then(|id| store.record(id)) else { continue };
        if world.consider(heed, r, Some(other), close, &mut found) {
            world.entry(other).flags_e8 |= 0x40;
            asked.push(other);
        }
    }
    for (list, due) in looks.due(dt).into_iter().enumerate() {
        if due {
            walk_list(heed, world, store, list, close, &mut found);
        }
    }
    for at in asked {
        world.entry(at).flags_e8 &= !0x40;
    }
    Walked { first, found }
}

/// What a reaction reads and writes of the agent.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Thinker {
    /// `outer + 8`
    pub own: u32,
    /// `outer + 0x1010`: while it is not 0 a death is no threat to him.
    pub at_1010: u32,
    /// `outer + 0xC6C`: with 3 a hit is not kept in mind.
    pub at_c6c: u8,
    /// `outer + 0x17DC`
    pub bits_17dc: u32,
}

/// What a reaction calls.
pub trait Reacts {
    /// `0x5548B0(outer + 0x1190, way, source, 1) >= 0`: something from there is known already.
    fn direction_known(&mut self, way: [f32; 3], source: u32) -> bool;
    /// `0x56EDE0` on `outer + 0x820`: the entry he has for `guid`.
    fn known(&mut self, guid: u32) -> Option<Known>;
    /// `0x5679F0`: how he feels about what an entry stands for.
    fn feels(&mut self, of: &Known) -> f32;
    /// `0x573940(ecx = outer, eax = entry; at)`: he minds what is at `at`. `killer` is the guid of the entry it is handed
    /// (`0x57776A..0x5777AB`, `eax`), which it writes to; `None` where nobody is blamed or he does not know who is.
    fn suspect(&mut self, at: Vec3, killer: Option<u32>);
    /// `0x6CDB70`, `0x6AC740`: the man who fired has a human object, and his disguise is told that he did.
    fn shooter_shows(&mut self, owner: u32) -> bool;
    /// `0x537340(owner, 16)`: who rides what fired.
    fn riders(&mut self, owner: u32) -> Vec<u32>;
    /// `0x6CDB70`, `0x6ABCA0`: the disguise of a rider.
    fn rider_shows(&mut self, rider: u32);
    /// `0x56AF60` posts the event through `0x4F10D0`, which the port does not have.
    fn post(&mut self, _event: MindEvent) {
        log_once!("[unported] 0x004F10D0 takes the call of an agent who noticed a noise");
    }
    /// `0x5770A0(outer, by, whom, kind, weight)`: how the sides feel about what was done ([`weigh_deed`]).
    fn sides(&mut self, by: u32, whom: u32, kind: u32, weight: f32);
}

/// The hash of the event `0x56AF60` is given for a noise (`0x57749D`, `0x5775B7`).
const HEARD_SOMETHING: u32 = 0xA9FC_5F87;

/// `0x5773B0(ecx = outer; entry)` (`ret 4`, slot 3 of the table at `0xD17AD8`): what he makes of something that happened.
/// An entry that is not one (low bits of the flags other than 3) is left alone.
pub fn react(me: &mut Thinker, world: &mut dyn Reacts, k: &mut Known) {
    if k.flags & 7 != 3 {
        return;
    }
    let near = |most: f32, spread: f32, d: f32| most / (d * d + spread);
    let call = |me: &Thinker, world: &mut dyn Reacts, k: &Known| {
        // `[0xBBC7EC]`: only while it is new
        if 0.25 > k.unseen {
            world.post(mind_event(me.own, HEARD_SOMETHING, [0, k.owner, 0], 200.0, [0, 0], 0));
        }
    };
    match k.flags & 0x1F8 {
        // a noise
        0x08 => {
            let way = mercs2_core::d3dx::normalize(k.velocity.to_array());
            if !world.direction_known(way, k.source) {
                k.flags_e8 &= !0x20;
                k.threat = near(32.0, 16.0, k.distance);
                call(me, world, k);
            }
            k.memory_left = k.unseen + 0.6;
        }
        // a gun's noise
        0x10 => {
            if k.owner != me.own {
                if k.owner != 0 && world.shooter_shows(k.owner) {
                    for rider in world.riders(k.owner) {
                        world.rider_shows(rider);
                    }
                }
                if let Some(shooter) = world.known(k.owner) {
                    let may = relation_flags(world.feels(&shooter)) & MAY_ATTACK != 0;
                    k.flags_e8 = (k.flags_e8 & !0x20) | if may { 0 } else { 0x20 };
                    k.threat = near(200.0, 100.0, k.distance);
                    call(me, world, k);
                }
            }
            k.memory_left = k.unseen + 1.0;
        }
        0x18 => {
            k.flags_e8 &= !0x20;
            k.threat = near(400.0, 400.0, k.distance);
            k.memory_left = k.unseen + 5.0;
        }
        // a hit
        0x20 => {
            if !world.direction_known(k.velocity.to_array(), k.source) {
                let closeness = near(16.0, 16.0, k.distance);
                // `0x577660`: of his own the closeness alone counts
                let threat = if k.owner == me.own {
                    Some(closeness)
                } else {
                    let felt = world.feels(k) * 0.01 + 0.1;
                    // `0x57769E`: below 0 nothing; a NaN goes on and fails the test after
                    if 0.0 > felt { None } else { Some(felt * closeness) }
                };
                if let Some(x) = threat.filter(|&x| x > 0.0) {
                    k.flags_e8 &= !0x20;
                    k.threat = x;
                }
                let part = k.amount * 0.01;
                world.sides(k.blamed, k.owner, 0, if 1.0 > part { part } else { 1.0 });
                if me.at_c6c == 3 {
                    finish(me, k);
                    return;
                }
            }
            k.memory_left = k.unseen + 1.0;
        }
        // a death
        0x28 => {
            if me.at_1010 == 0 {
                k.flags_e8 &= !0x20;
                k.threat = near(192.0, 256.0, k.distance);
            }
            if let Some(dead) = world.known(k.owner) {
                let killer = if k.blamed != 0 { world.known(k.blamed) } else { None };
                world.suspect(killer.map_or(dead.pos, |b| b.pos), killer.map(|_| k.blamed));
            }
            world.sides(k.blamed, k.owner, 1, 1.0);
            k.memory_left = k.unseen + 4.0;
        }
        0x38 => {
            let kind = if k.flags & 0x0800_0000 != 0 { 3 } else { 2 };
            world.sides(k.owner, k.source, kind, 1.0);
        }
        _ => {}
    }
    finish(me, k);
}

/// The end every reaction runs through (slot body `0x4F3445`, `0x577810`).
fn finish(me: &mut Thinker, k: &mut Known) {
    me.bits_17dc |= 0x20;
    k.at_98 = REACTED;
}

/// The record at `outer + 0x1660` that `0x56F7A0` fills: what he has to tell of whom.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Report {
    /// `+0x00`, `+0x04`, `+0x08`, `+0x0C`
    pub at_0: f32,
    pub at_4: f32,
    pub weight: f32,
    pub at_c: f32,
    /// `+0x10`, `+0x11`: the second is set while there is one.
    pub at_10: u8,
    pub taken: u8,
    /// `+0x13`
    pub at_13: u8,
    /// `+0x14`, `+0x18`: who tells, and of whom.
    pub by: u32,
    pub of: u32,
}

/// `0x56F7A0(ecx = record; xmm0 = weight, edx = by; a, of, b)` (`ret 0xC`): the record takes what is given unless it
/// holds something that weighs as much or more. True when it was taken.
pub fn report(r: &mut Report, weight: f32, by: u32, a: f32, of: u32, b: u8) -> bool {
    // `0x56F7AA`: above the weight held; a NaN is not
    if !(r.taken == 0 || weight > r.weight) {
        return false;
    }
    *r = Report { at_0: REPORT_FIRST, at_4: a, weight, at_c: REPORT_SECOND, at_10: 1, taken: 1, at_13: b, by, of };
    true
}

/// `[0xB9B664]`, `[0xB9B700]`
const REPORT_FIRST: f32 = 1.0;
const REPORT_SECOND: f32 = 5.0;

/// `0x570420(eax = outer)`: `+0x7BC` is from 0 to 0.0001 (`[0xB977F8]`) and bit 1 of `+0x7C4` is clear.
pub fn pushes_aside(at_7bc: f32, at_7c4: u8) -> bool {
    at_7bc >= 0.0 && at_7c4 & 2 == 0 && NO_TIME >= at_7bc
}

/// `[0xB977F8]`
const NO_TIME: f32 = 0.0001;

/// What `0x573940` reads and writes of the agent himself.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Minding {
    /// `outer + 8`
    pub own: u32,
    /// `outer + 0xC`: with bit 1 he minds nothing.
    pub flags_c: u32,
    /// `outer + 0x7BC`, `+0x7C4`: [`pushes_aside`].
    pub at_7bc: f32,
    pub at_7c4: u8,
    /// `outer + 0x7E0`
    pub eyes: [f32; 3],
    /// `outer + 0xC6C`: 0 where he goes to look himself.
    pub at_c6c: u8,
    /// `outer + 0x1660`
    pub report: Report,
    /// `outer + 0x1730`
    pub alert: f32,
}

/// What `0x573940` calls.
pub trait Minds {
    /// `0x56AF60`: an event of the mind.
    fn post(&mut self, event: MindEvent);
    /// `0x563C40(outer + 0xC58)`: whether he who has `+0xC6C` set may look round from where he is.
    fn may_look_round(&mut self) -> bool;
    /// The kind of the goal that rules (`0x54B370` on `outer + 0x10` picks the orders or the goals).
    fn ruling_kind(&mut self) -> u32;
    /// `0x568C30(outer + 0x10, goal; aside, 0, -1, -1)`: the goal is pushed.
    fn push(&mut self, goal: Goal, aside: bool);
}

/// `0x573940(ecx = outer, eax = killer; at)` (`ret 4`): he minds what is at `at`, or at the killer's place when he has an
/// entry for one, which then counts again as a threat. `mark` is the entry at `outer + 0x174C`, where he keeps that place;
/// without one, and with bit 1 of `+0xC`, nothing happens. Someone felt about no better than -10, and any place without an
/// entry, has him look (a goal to investigate, or to scan from where he is); anyone liked better only has him turn, unless
/// an attack rules, and he may note it for telling.
pub fn mind_at(me: &mut Minding, world: &mut dyn Minds, mark: Option<&mut Known>, killer: Option<&mut Known>, at: Vec3) {
    if me.flags_c & 2 != 0 {
        return;
    }
    let Some(mark) = mark else { return };
    let mut place = at;
    let mut felt = THREAT_BELOW;
    if let Some(k) = killer {
        k.at_d4 = KILLER_D4;
        // `0x5739A5`: a NaN stays
        if KILLER_THREAT > k.threat {
            k.flags_e8 &= !0x20;
            k.threat = KILLER_THREAT;
        }
        felt = k.feeling();
        place = k.pos;
    }
    mark.thinks = mark.thinks.wrapping_add(1);
    mark.pos = place;
    mark.stand_from(me.eyes);
    world.post(mind_event(me.own, SHOOTING, [0; 3], SHOOTING_HEARD, [1, 0], 0));
    // `0x573AED`: a NaN is liked
    if SUSPECT >= felt {
        let goal = if me.at_c6c == 0 {
            Some(Goal { weight: SHOT_WEIGHT, seats: 0, ..Goal::of(kind::INVESTIGATE, 0) })
        } else if world.may_look_round() {
            Some(Goal { weight: SCAN_WEIGHT, seats: 0, ..Goal::of(kind::SCAN, 0) })
        } else {
            None
        };
        if let Some(goal) = goal {
            let aside = pushes_aside(me.at_7bc, me.at_7c4);
            world.push(Goal { at: Some(place), ..goal }, aside);
        }
        me.alert = held_alert(me.alert + HOSTILE_ALERT);
        return;
    }
    me.alert = held_alert(me.alert + LIKED_ALERT);
    if me.at_c6c == 0 && world.ruling_kind() != kind::ATTACK {
        let goal = Goal { weight: SHOT_WEIGHT, keep: TURN_KEEP, at: Some(at), seats: 0, ..Goal::of(kind::TURN, 0) };
        let aside = pushes_aside(me.at_7bc, me.at_7c4);
        world.push(goal, aside);
    }
    // `0x573CBA`..`0x573CCD`
    if mark.at_b4 > NO_TIME && 0.0 >= mark.at_c0 {
        let d = mark.distance;
        let weight = mark.at_b4 / (d * d + REPORT_SPREAD) * REPORT_SPREAD * REPORT_SECOND;
        if report(&mut me.report, weight, me.own, SHOT_WEIGHT, mark.guid, 1) && me.report.taken != 0 {
            mark.at_c0 = REPORT_WAIT;
        }
    }
}

/// `0x573CB2`, `0xB92870`: the alert counter held between 0 and 100; a NaN stays.
fn held_alert(x: f32) -> f32 {
    x.clamp(0.0, SHOT_ALERT_MOST)
}

/// The event `0x573940` posts (`0x573AD8`) and how far it carries (`[0xB984A8]`).
const SHOOTING: u32 = 0x2B7B_4C64;
const SHOOTING_HEARD: f32 = 200.0;
/// `[0xB9B700]`, `[0xB9854C]`: what `0x573940` leaves in the killer's `+0xD4`, and the least threat it makes him.
const KILLER_D4: f32 = 5.0;
const KILLER_THREAT: f32 = 0.2;
/// `[0xBBC7EC]`, `[0xB92874]`: the weight of the goal to scan, and how much more watchful each kind of mind makes him.
const SCAN_WEIGHT: f32 = 0.25;
const LIKED_ALERT: f32 = 0.25;
const HOSTILE_ALERT: f32 = 2.0;
/// `[0xBD2154]`, `[0xB92874]`
const REPORT_SPREAD: f32 = 25.0;
const REPORT_WAIT: f32 = 2.0;

/// `0x577060(ecx = kind, al = set)`, the table at `0x577088`: which kind of infraction
/// ([`crate::agent::Infractions`]) a deed of a kind from 0 to 4 is. `set` is what `0x5441A0` answers for the one it was
/// done to ([`Record::is_own_call`]), or for his own that `+0xC6C` is 0.
pub fn deed_code(kind: u32, set: bool) -> u32 {
    match kind {
        0 => u32::from(!set),
        1 => {
            if set {
                2
            } else {
                3
            }
        }
        2 | 3 => 4,
        _ => 5,
    }
}

/// `0x588B90(entry, flag)` (`ret 8`): for a thing that can hold someone (bit 0 of the flags clear, `flags & 0x1E` 4 or
/// 0xC; the mask of bit 0 is `[0x2460450]` = 1) what is behind it, its `+0x48`, which may be nobody; `None` for any other.
pub fn held_by(flags: u32, source: u32) -> Option<u32> {
    (flags & 1 == 0 && matches!(flags & 0x1E, 0x4 | 0xC)).then_some(source)
}

/// `0x575B40(ecx = side, edx = code; weight)`: what a deed of a code is worth to a side. `rates` are the eight pairs at
/// `0x17A4898` (a side and its factor); a side not among them, and side 0, has factor 1.
pub fn deed_worth(rates: &[(u32, f32); 8], side: u32, code: u32, weight: f32) -> f32 {
    let factor = rates.iter().find(|r| side != 0 && r.0 == side).map_or(1.0, |r| r.1);
    // the table at `0x575BB4`
    let worth = match code {
        0 | 3 => DEED_WORTH,
        1 | 6 => weight * DEED_WORTH,
        2 => DEED_WORTH_DEATH,
        4 => DEED_WORTH_LEAST,
        _ => 0.0,
    };
    worth * factor
}

/// `[0xB9B714]`, `[0xB9B71C]`, `[0xB9B724]`
const DEED_WORTH: f32 = 80.0;
const DEED_WORTH_DEATH: f32 = 160.0;
const DEED_WORTH_LEAST: f32 = 40.0;
/// `[0xBB3B64]`: what `0x5770A0` makes of the worth of a deed against his own.
const AGAINST_OWN: f32 = -1.5;

/// `-0.0 - x` as `SUBSS` does it (`0x577321`, `[0xBEAA2C]`): a NaN keeps its sign.
fn neg_zero_minus(x: f32) -> f32 {
    if x.is_nan() {
        x
    } else {
        -x
    }
}

/// What `0x5770A0` reads of the agent himself.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Judging {
    /// `outer + 8`
    pub own: u32,
    /// `outer + 0xFF4`: a second guid whose deaths and hits count as his own.
    pub second: u32,
    /// `outer + 0x17E0`: his side.
    pub side: u32,
    /// `outer + 0xC6C`
    pub at_c6c: u8,
    /// `outer + 0x17DC`: with bit 7 nobody's feeling changes.
    pub bits_17dc: u32,
}

/// What `0x5770A0` calls and reads.
pub trait Judges {
    /// The entry he has for `guid` (`0x8242B0` on the table at `outer + 0xA28`, `0x56EDE0`).
    fn known(&mut self, guid: u32) -> Option<&mut Known>;
    /// `0x58C5D0(guid)`: the flags and `+0x48` of the record of someone he has no entry for.
    fn record(&mut self, guid: u32) -> Option<(u32, u32)>;
    /// The factor `guid` has in the pool at `0x17BD7B8` (`0x5857E0`).
    fn factor(&mut self, guid: u32) -> Option<f32>;
    /// `0x5880D0(own, guid)`: how he feels about him.
    fn feeling_for(&mut self, guid: u32) -> f32;
    /// `0x588350(guid)`: his side.
    fn side_of(&mut self, guid: u32) -> u32;
    /// `0x591950`
    fn flagged(&mut self, guid: u32) -> bool;
    /// `[0xDFBD77]`, and `0x56DDF0(who)`: [`tell_standing`].
    fn quiet(&mut self) -> bool;
    fn standing_changed(&mut self, who: u32);
    /// The pairs at `0x17A4898`.
    fn rates(&mut self) -> [(u32, f32); 8];
    /// `0x56A540(outer + 0x1624, code; esi = side, xmm0 = amount)`
    fn count(&mut self, code: u32, side: u32, amount: f32);
}

/// `0x5770A0(outer, by, whom, kind, weight)` (`ret 0x14`): what he makes, for the side of the one who did it, of a deed
/// `by` did to `whom`. Nothing is weighed where either is nobody (true). He has to know `by` (false), and for kind 2 not to
/// like him (flag 8 of the band: true). Against himself or his second, by someone of another side, `by` loses his liking
/// by one and a half times the deed's worth and the deed is counted. Otherwise, unless `by` and `whom` are of one side
/// (false), a deed against someone friendly costs the deed's worth, one against anyone at flag 4 earns a tenth of it, and
/// one against his own side is counted. True when the deed was weighed.
pub fn weigh_deed(me: &Judging, world: &mut dyn Judges, by: u32, whom: u32, kind: u32, weight: f32) -> bool {
    if by == 0 || whom == 0 {
        return true;
    }
    let Some(doer) = world.known(by).map(|k| *k) else { return false };
    if kind == 2 && relation_flags(doer.feeling()) & 8 != 0 {
        return true;
    }
    // `0x57712B`: a NaN stays
    let least = if DEED_LEAST > weight { DEED_LEAST } else { weight };
    let factor = world.factor(whom);
    let mut weight = factor.map_or(least, |f| f * least);
    if (whom == me.own || whom == me.second) && doer.side != me.side {
        let code = if kind <= 4 { deed_code(kind, me.at_c6c == 0) } else { DEED_OTHER };
        if me.bits_17dc & 0x80 == 0 {
            let rates = world.rates();
            let delta = deed_worth(&rates, me.side, code, weight) * AGAINST_OWN;
            change_liking(me, world, by, delta);
        }
        world.count(code, doer.side, weight);
        return true;
    }
    let (record, felt, side) = match world.known(whom) {
        Some(k) => {
            k.at_b0 = by;
            (Some((k.flags, k.source)), k.feeling(), k.side)
        }
        None => (world.record(whom), world.feeling_for(whom), world.side_of(whom)),
    };
    if doer.side == side {
        return false;
    }
    if factor.is_none() && record.and_then(|(flags, source)| held_by(flags, source)) == Some(0) {
        if kind != 1 {
            return false;
        }
        weight *= DEED_EMPTY;
    }
    // `0x5772A4`: above 0; a NaN is not
    if weight.is_nan() || weight <= 0.0 {
        return false;
    }
    let own_call = record.is_some_and(|(flags, _)| Record::is_own_call(flags));
    let code = if kind <= 4 { deed_code(kind, own_call) } else { DEED_OTHER };
    if me.bits_17dc & 0x80 == 0 {
        let flags = relation_flags(felt);
        if flags & 0x10 != 0 {
            let rates = world.rates();
            let delta = neg_zero_minus(deed_worth(&rates, me.side, code, weight));
            change_liking(me, world, by, delta);
        } else if flags & 4 != 0 {
            let rates = world.rates();
            let delta = deed_worth(&rates, me.side, code, weight) * DEED_LEAST;
            change_liking(me, world, by, delta);
        }
    }
    if side == me.side && weight > DEED_COUNTED {
        let doers = world.known(by).map_or(doer.side, |k| k.side);
        world.count(code, doers, weight);
    }
    true
}

/// `0x56E260(entry of by, own, delta)` on the entry he has for `by`.
fn change_liking(me: &Judging, world: &mut dyn Judges, by: u32, delta: f32) {
    let Some(mut entry) = world.known(by).map(|k| *k) else { return };
    let flagged = world.flagged(entry.guid);
    let quiet = world.quiet();
    let mut told = None;
    entry.change_feeling(delta, me.own, |_| flagged, quiet, |who| told = Some(who));
    if let Some(who) = told {
        world.standing_changed(who);
    }
    if let Some(k) = world.known(by) {
        *k = entry;
    }
}

/// `[0xB92B58]`: the least a deed weighs, and the share of its worth that is earned.
const DEED_LEAST: f32 = 0.1;
/// `[0xB9854C]`: the share of a hit on a thing nobody holds.
const DEED_EMPTY: f32 = 0.2;
/// `[0xB97EEC]`
const DEED_COUNTED: f32 = 0.01;
/// The code of a kind above 4.
const DEED_OTHER: u32 = 6;

/// An entry is forgotten after this long without being sensed (`0xB977D0`).
const FORGET: f32 = 30.0;
/// Someone nearer than this is noticed whatever way the agent looks (`0xB92874`).
const AT_HAND: f32 = 2.0;
/// The share of the sight that counts for how clearly someone is seen (`0xB9776C`).
const CLEAR_SHARE: f32 = 0.75;
/// What is heard counts half (`0xBBB99C`), and through something solid only this share of it (`0xBA8724`).
const HEARD_SHARE: f32 = 0.5;
const HEARD_THROUGH: f32 = 0.4;
/// The square of how many people he must know for the least that is noticed to be a half (`0xBEB8FC`).
const CROWD: f32 = 4900.0;
/// Only someone liked less than this is weighed as a threat (`0xBEAF30`).
const THREAT_BELOW: f32 = -20.0;
/// The danger a person is at least (`0xD2D840`, `0x56E77A`), and what is added to anyone's (`0xB92B58`).
const PERSON_DANGER: f32 = 0.6;
const DANGER_ADDED: f32 = 0.1;
/// Someone nearer than this counts twice: the one being fought, and anyone else (`0xB984AC`, `0xB977D0`).
const NEAR_TARGET: f32 = 50.0;
const NEAR_OTHER: f32 = 30.0;
/// The most one can weigh (`0xBB3E44`), and what the nearest has over the target (`0xB97EEC`).
const THREAT_MOST: f32 = 0.9;
const NEARER: f32 = 0.01;
/// A threat in the target slot, and the slot in the goal (`0xB9B700`, `0xB92874`).
const SLOT_WEIGHT: f32 = 5.0;
const GOAL_WEIGHT: f32 = 2.0;
/// `0xD2D838`: the goals a sensed target gives fade by this.
const SENSED_KEEP: f32 = 0.99;

/// What the think reads of the agent's own person.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Own {
    pub guid: u32,
    /// Where he stands, and where his eyes are.
    pub pos: Vec3,
    pub eyes: Vec3,
    pub facing: Vec3,
    /// `Perception`: how well he sees and hears, and the cosine of half his field of view.
    pub vision: f32,
    pub hearing: f32,
    pub view_cos: f32,
    pub start: StartFacts,
    /// He sits in a seat (`inner + 0x398`).
    pub seat_link: bool,
    /// The vehicle of that seat (`inner + 0x39C`), 0 for none.
    pub vehicle: u32,
    /// The way into what his goal says to use ([`Mind::way_wanted`]).
    pub way: Option<WayIn>,
    /// The weapon in his hands.
    pub weapon: Option<WeaponFacts>,
    /// What he has to throw (`inner + 0x4EC`).
    pub thrown: Option<ThrownFacts>,
    /// The action and the stance his HumanStateMachine is in (`inner + 0xC`, `+0x10`).
    pub action: u32,
    pub stance: u32,
    /// The middle of his body.
    pub middle: Vec3,
    /// `inner + 0x2C0`: half the larger flat side of his box (`0x5552FD`..`0x555345`).
    pub radius: f32,
    /// What he may not do (`AiBehavior`).
    pub behavior: AiBehavior,
    /// `inner + 0x70D` bit 1: his body moves.
    pub moving: bool,
    pub speeds: Speeds,
    /// Where he is bound to; `None` when nothing binds him (`outer + 0x7BC` below 0, or lifted).
    pub anchor: Option<Anchor>,
    /// `outer + 0x7A8`: the place of that record, also when it does not bind him: where he came into the world.
    pub bound_to: Vec3,
    /// The place his goal is about (`inner + 0x8D4`, its `+0x08`): the one it names, else where its target is.
    pub goal_at: Option<Vec3>,
    /// `0x5584D0`: he is where he was last sent.
    pub arrived: bool,
    /// `inner + 0x360` bit 1: he has a place on a way.
    pub on_way: bool,
    /// `inner + 0x328`: how long he has been off it, on a way of more than one point.
    pub off_way: f32,
    /// What a pilot reads of his helicopter; `None` out of a helicopter seat.
    pub heli: Option<heli::HeliFacts>,
}

/// The thrown weapon he carries.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThrownFacts {
    pub weapon: u32,
    /// `RuntimeWeapon +0x26` bit 4: its trigger is down.
    pub held: bool,
    /// Its trigger may go down: one is left, and no other weapon's trigger is down (`0x51E190`).
    pub free: bool,
    /// `RuntimeInventory +0x1C`: one is in his hand.
    pub in_hand: bool,
}

/// A round that left a weapon (the event `0x2C49ADC9`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shot {
    /// Whose weapon it is (`RuntimeWeapon +0x18`).
    pub by: u32,
    /// Where the weapon is (`0x665AF0`), and which way it is aimed (`RuntimeWeapon +0x0C`).
    pub from: Vec3,
    pub dir: Vec3,
}

impl Shot {
    /// `0x590A8E`..`0x590B76` with `0x5835C0`: how much of the shot someone has, by how near the line of fire passes him. The
    /// line has no ends: someone behind the weapon has as much of it.
    pub fn felt_at(&self, at: Vec3) -> f32 {
        let end = self.dir * ((at - self.from).length() * SHOT_REACH);
        let along = end.normalize_or_zero();
        let nearest = self.from + along * along.dot(at - self.from);
        let felt = SHOT_HALF / ((at - nearest).length() + SHOT_HALF);
        if felt <= SHOT_LEAST { 0.0 } else { felt }
    }
}

/// `0xBAAB38`; the distance at which half of a shot is felt (`0xB977D0`), and the share that counts as nothing (`0xB9854C`).
const SHOT_REACH: f32 = 1.2;
const SHOT_HALF: f32 = 30.0;
const SHOT_LEAST: f32 = 0.2;
/// Who shot is sensed that much (`0xB9854C`), and looked for when he is liked no more than this (`0xDFDDCC`).
const SHOT_SENSED: f32 = 0.2;
const SUSPECT: f32 = -10.0;
/// The weight of the goals a shot gives (`0xBBB99C`, `0xB9B688`), and how long the one to turn lasts (`0xDFDCB4`).
const SHOT_WEIGHT: f32 = 0.5;
const FAR_SHOT_WEIGHT: f32 = 0.3;
const TURN_KEEP: f32 = 0.98;
/// How watchful he is at most after a shot (`0xB92870`).
const SHOT_ALERT_MOST: f32 = 100.0;

/// What a mind asks of the world while it thinks.
pub trait MindWorld {
    /// `0x1175E0C`: nobody throws a grenade while this is above 0. It runs down by itself.
    fn throw_wait(&mut self) -> &mut f32;
    /// Whether a person may step from one point to the other: nothing solid is between them but `own` and `target`.
    fn free(&mut self, own: u32, target: u32, from: Vec3, to: Vec3) -> bool;
    /// Whether nothing solid but the two is between the points (the two rays of `0x560ED0`, layers `0x6008651E`).
    fn sees(&mut self, own: u32, target: u32, from: Vec3, to: Vec3) -> bool;
    /// `0x57B650` (`jmp [0x245FA78]` → `0x6BCF90`): the game's world ray `0x4157C0` from `from` to `to` with layers
    /// `0x223F6FDA`, no ignore keys and the closest hit; true when it meets nothing, or the owner `0x432740` gives `target`
    /// (`0x6BD04C`).
    fn melee_sight(&mut self, target: u32, from: Vec3, to: Vec3) -> bool;
    /// What a round from one point to the other would meet first but the two and what they ride in (the ray of `0x562E51`,
    /// layers `0x223F6FDA`).
    fn in_the_way(&mut self, own: u32, target: u32, from: Vec3, to: Vec3) -> Option<crate::search::Struck>;
    /// `own` claims a place behind something ([`crate::cover::Claims::claim`]). False when it is someone else's.
    fn claim(&mut self, own: u32, cover: &crate::cover::Cover, worth: f32) -> bool;
    /// `0x538B50`: he claims a seat for `time` seconds; false when someone who has less way to it did.
    fn claim_seat(&mut self, own: u32, seat: u32, worth: f32, time: f32) -> bool;
    /// A draw of the game's random numbers (`0xDFCBAC`), in [0, 1).
    fn unit(&mut self) -> f32;
    /// `0x825190`: a normal draw, made of two others. They give two; `spare` keeps the second for the next time.
    fn normal(&mut self, spare: &mut Option<f32>) -> f32 {
        if let Some(n) = spare.take() {
            return n;
        }
        loop {
            let (a, b) = (self.unit() * 2.0 - 1.0, self.unit() * 2.0 - 1.0);
            let s = a * a + b * b;
            if s < 1.0 && s != 0.0 {
                let scale = (s.ln() / s * -2.0).sqrt();
                *spare = Some(scale * a);
                return scale * b;
            }
        }
    }
    /// The same, as a whole number.
    fn draw(&mut self) -> u32;
    /// Something the exe does at `address` that the port does not.
    fn unported(&mut self, what: &'static str, address: u32);
    /// The AI manager's drop-zone queue (`[0x1175E54] + 0x40C8`), which `HeliLand` asks ([`crate::heli::land`]).
    fn drop_zones(&mut self) -> std::rc::Rc<std::cell::RefCell<crate::drop_zone::DropZoneQueue>>;
    /// The first thing a ray from one point to the other meets on `layers`, but `ignore` and what it is made of.
    fn ray(&mut self, from: Vec3, to: Vec3, layers: u32, ignore: u32) -> Option<crate::search::Struck>;
    /// `0x414E80` (two to pass) / `0x414DE0` (one): the first thing a box of `size`, turned by `quat`, meets on `layers`
    /// moved from one point to the other, but what `ignore` lists.
    fn sweep_box(&mut self, size: Vec3, quat: mercs2_core::glam::Quat, from: Vec3, to: Vec3, layers: u32, ignore: &[u32]) -> Option<crate::search::Struck>;
    /// `0x5873E0`: whether a mounted gun of `own`'s seat has `target` in its arc at `scale`. The world reads the seat's
    /// ControllerWeapon records and their turrets ([`crate::mount::arc_holds`] is the arc).
    fn seat_arc_covers(&mut self, own: u32, target: &Known, scale: f32) -> bool;
}

/// The shortest and the longest of the turret idle's waits are `[0xB9C174]` = 10.0 and that plus `[0xB9B980]` = 20.0.
const IDLE_WAIT_LEAST: f32 = 10.0;
const IDLE_WAIT_SPREAD: f32 = 20.0;

/// `0x551220`: how long the turret's idle waits, seconds: one draw of the game's random numbers (`0xDFCBAC`, two steps) times
/// [`IDLE_WAIT_SPREAD`] plus [`IDLE_WAIT_LEAST`]. The exe's caller `0x551280` keeps it at `inner + 0x720`.
pub fn turret_idle_wait(world: &mut dyn MindWorld) -> f32 {
    world.unit() * IDLE_WAIT_SPREAD + IDLE_WAIT_LEAST
}

/// One of the eight slots of the block at `agent + 0x167C` (`0x14` bytes; `0x56FC60` joins two such blocks): a direction, how
/// much of it there is, and whether it is set.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SenseSlot {
    /// `+0x00`
    pub direction: Vec3,
    /// `+0x0C`
    pub level: f32,
    /// `+0x10`: a byte; the three bytes after it are not copied.
    pub set: u8,
}

/// The block at `agent + 0x167C` (`0xA4` bytes): eight [`SenseSlot`]s and a float at `+0xA0`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SenseSlots {
    pub slots: [SenseSlot; 8],
    /// `+0xA0`
    pub peak: f32,
}

impl SenseSlots {
    /// `0x572F10(dst = eax, src = ecx)`: the block takes every field of `src`. The mind runner (`0x572780`) saves the block
    /// (`0x167C` of the agent, `0x29` words) in a local, clears it and lets `0x576500` fill it, joins it into the local
    /// (`0x56FC60`) and calls this at `0x572B57` with the agent's block as `dst` and the local as `src`.
    pub fn copy_from(&mut self, src: &SenseSlots) {
        *self = *src;
    }
}

/// The record `0x56AF60` builds on its stack (`0x30` bytes) and hands to `0x4F10D0`, the post of an event of the mind. Its
/// words `+0x14` and `+0x18`, the upper seven bits of the byte `+0x2D` and the bytes `+0x2E`, `+0x2F` are not written: they
/// hold whatever the stack held.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MindEvent {
    /// `+0x00`: `eax`.
    pub first: u32,
    /// `+0x04`: `ecx`.
    pub second: u32,
    /// `+0x08`, `+0x0C`, `+0x10`: the first three stack arguments.
    pub args: [u32; 3],
    /// `+0x1C`: 0.
    pub zero: u32,
    /// `+0x20`: `xmm0`.
    pub value: f32,
    /// `+0x24`, `+0x28`: the fourth and fifth stack arguments.
    pub more: [u32; 2],
    /// `+0x2C`: 0.
    pub zero_byte: u8,
    /// `+0x2D` bit 0: bit 0 of the sixth stack argument.
    pub flag: bool,
}

/// `0x56AF60(eax, ecx, a, b, c, d, e, flag; xmm0)`: the record the mind posts to `0x4F10D0` (`0x56AFB9`). The post itself
/// is a SecuROM slot whose body is read in the dumps; `MindWorld` has no method for it, so the record is returned.
pub fn mind_event(first: u32, second: u32, args: [u32; 3], value: f32, more: [u32; 2], flag: u32) -> MindEvent {
    MindEvent { first, second, args, zero: 0, value, more, zero_byte: 0, flag: flag & 1 != 0 }
}

/// `0x56DC50(eax, ecx)`: the seven words the mind posts to `0x520C70` (`0x56DC88`), which `mercs2_combat`'s
/// `FireHost::post_aim_wait` takes: `eax`, 5, `ecx`, 3.0 (`[0xBA8990]`) and three zeros. `MindWorld` has no method for the
/// post.
pub fn aim_wait_record(first: u32, second: u32) -> [u32; 7] {
    [first, 5, second, MEMORY_SHORT.to_bits(), 0, 0, 0]
}

/// The state of a soldier's body that `0x555A52`..`0x555A80` writes into bits 17..20 of `inner + 0x14` as 1 (crouched
/// `0xC8886020`, crouched in cover `0x403991E8`) or 2 (swimming `0x614DB965`, prone `0xFC8D859D`); any other state clears them.
const STATE_SWIM: u32 = 0x614D_B965;

/// The 4-bit value `0x555A80` puts in bits 17..20 of `inner + 0x14` for a body in `state` (`inner + 0x10`): 1 for the two
/// crouched states, 2 for swimming and prone, else 0.
pub fn eye_stance(state: u32) -> u32 {
    match state {
        place::stance::CROUCHED | place::stance::CROUCH_COVER => 1,
        STATE_SWIM | place::stance::PRONE => 2,
        _ => 0,
    }
}

/// `0x54CE5E`..`0x54CE64`: the point the fight on foot (`0x54CD80`) looks from, `0x5578A0` of his body's position and the
/// stance bits of his state. The sight ray (`0x562C7C`) and the distances of `Known` use [`Own::eyes`], a fixed 1.3 in the exe.
fn look_from(own: &Own) -> Vec3 {
    eye_point(eye_stance(own.stance) << 17, own.pos)
}

/// `0x5578A0`: the point a soldier looks from: the body's position with the height raised by 0.6 (`[0xD2D840]`) when the
/// signed 4-bit value in bits 17..20 of the body's dword at `+0x14` is 1 or 2, else by 1.3 (`[0xBEAE28]`). `bits` is that
/// dword. Its exe caller is `0x54CD80` ([`Mind::fight`], by `look_from`).
pub fn eye_point(bits: u32, position: Vec3) -> Vec3 {
    let stance = ((bits << 11) as i32) >> 28;
    let raise = if stance == 1 || stance == 2 { 0.6 } else { 1.3 };
    Vec3::new(position.x, position.y + raise, position.z)
}

/// `0x573340`: the scale a soldier's `level` (the agent's dword at `+0xC38`) gives: 0.9, 0.8, 0.6, 0.4, 0.2 for levels 0 to 4
/// (`[0xBB3E44]`, `[0xB9852C]`, `[0xD2D840]`, `[0xBA8724]`, `[0xB9854C]`), else 0.5 (`[0xBBB99C]`). With the mode byte (`+0xC6C`)
/// 0, 6 or 7 that is the answer; with any other it is `(1.0 - c) * 0.4 + c`. Unwired: the exe caller is `0x573130`
/// (`0x5732B7`), which is not ported.
pub fn level_scale(level: u32, mode: u8) -> f32 {
    let c = match level {
        0 => 0.9,
        1 => 0.8,
        2 => 0.6,
        3 => 0.4,
        4 => 0.2,
        _ => 0.5,
    };
    if matches!(mode, 0 | 6 | 7) {
        c
    } else {
        (1.0 - c) * 0.4 + c
    }
}

/// An order to the person's body or weapon. The first three are the records `0x4BDEE0` queues, by their kind.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    /// Kind 1: the direction to move in, 0 to stand.
    Move(Vec3),
    /// `0x558DD0` and `0x56A0D0`: the way to a place, at a share of the stick. [`crate::agent::Agent::walk`] makes the
    /// step of it.
    Walk { to: Vec3, speed: f32 },
    /// `0x55AB50`: the points of a path are his way, from `start` (below 0: where it begins) to its end, or to its first
    /// point; `on`: they follow on the way he has. [`crate::agent::Agent::lay_path`].
    Lay { path: u32, start: i32, reverse: bool, on: bool },
    /// `0x56A0D0`: on along the way he has.
    Follow { speed: f32 },
    /// `0x558450`: his way is over ([`crate::agent::Agent::leave_way`]).
    Leave,
    /// Kind 2: the direction to look in.
    Look(Vec3),
    /// Kind 3: how the weapon is held: 0 down, 1 ready, 2 aimed.
    Hold(u32),
    /// The point the weapon is aimed at (`RuntimeWeapon +0x0C`).
    AimAt { weapon: u32, point: Vec3 },
    /// `0x51DE30`
    Press { weapon: u32 },
    /// `0x51DFA0`
    Release { weapon: u32 },
    /// `0x56AD60` (x360 `FUN_822D2728`): the press of a thrown weapon, his hand goes for it.
    Grab { weapon: u32 },
    /// `0x56AE00`: which way and how fast it is thrown, and its trigger goes up.
    Throw { weapon: u32, dir: Vec3, speed: f32 },
    /// `0x56DB50` -> `0x51F830`: a new magazine.
    Reload { weapon: u32 },
    /// An event for his HumanStateMachine ([`crate::place::event`]), posted at `0x423D10`.
    Act(u32),
    /// `0x56B300`: he uses an entrance, the link event (kind 0) of the player's Use.
    Enter { entrance: u32, seat: u32 },
    /// `0x56B390`: he gets out of his seat, the link event of kind 4.
    GetOut,
    /// `0x538C00`: a record `{vehicle, control, value, 0}` for the helicopter ring ([`heli::control`]).
    Heli { vehicle: u32, control: u32, value: f32 },
    /// `0x56A920`: the melee request `{guid, 0xBC11E4B7, target}` into the AI message ring (`0x423D10` at `0x56A938`), as the
    /// melee button posts it.
    Melee { target: u32 },
}

/// What the run of an action answers (`0x581D60`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// 1, 2: it goes on.
    Goes,
    /// 3: it has done its part.
    Done,
    /// 4: the goal is given up.
    Failed,
}

/// How far someone who looks along `facing` has to turn for `way`, radians (`0x54C541`..`0x54C569`).
fn angle_to(facing: Vec3, way: Vec3) -> f32 {
    let off = way.x.atan2(way.z) - facing.x.atan2(facing.z);
    ((off + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI).abs()
}

/// `0x580602`..`0x580640`: the ground-plane length of `away`, dz² + dx² in that order (SSE single), its root `sqrtss`.
fn flat_distance(away: Vec3) -> f32 {
    (away.z * away.z + away.x * away.x).sqrt()
}

/// `0x58069E`: how clearly someone is seen who is seen from `sight` away.
fn clearness(sight: f32, distance: f32) -> f32 {
    let share = (sight * CLEAR_SHARE).powi(2);
    if share > 0.0 { share / (share + distance * distance) } else { 0.0 }
}

/// The plan being run (`outer + 0xC30`).
#[derive(Clone, Debug, Default, PartialEq)]
struct Plan {
    steps: Vec<&'static Action>,
    at: usize,
    /// `+0x10`: the current step has not been started.
    fresh: bool,
}

/// The mind of one agent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mind {
    pub goals: Goals,
    pub orders: Orders,
    /// `outer + 0x7CC` is 0: he does nothing (`Ai.Enable`).
    pub off: bool,
    /// What he may not do: his template's `AiBehavior` with what the scripts said (`Ai.SetState`); `None` until either is
    /// asked for. `Pacifist`: he takes nobody for a target by himself, INFERRED from the name and the scripts' hostages;
    /// the exe's reader of that flag is not read.
    pub behavior: Option<AiBehavior>,
    known: Vec<Known>,
    /// Slot 2 of the targets (`outer + 0x1454`) and its weight (`+0x1470`): whom he fights.
    target: Option<(u32, f32)>,
    plan: Option<Plan>,
    /// `outer + 0x1730`: above 0 he has been in a fight a moment ago and is watchful.
    alert: f32,
    /// `inner + 0x5C`
    aim: Aim,
    /// `inner + 0x8D8`
    wander: crate::fight::Wander,
    /// `inner + 0x130`
    place: Place,
    /// `inner + 0x7EC`: how fast he goes along a path, [`WALK_SPEED`] until a script says something else. It stays for the
    /// next path.
    pace: Option<f32>,
    /// `inner + 0x70D` bit 6: he goes along the path from its end.
    backwards: bool,
    /// `outer + 0x174C`: where he last thought someone was who shot.
    shot_from: Option<Vec3>,
    /// `inner + 0x720`: how long he has been in the action, or in the part of it.
    acting: f32,
    /// `inner + 0x4F4`: the part of HumanInvestigate.
    part: Looking,
    /// `inner + 0x00`: the way he turns to, zero when he need not.
    turn_to: Vec3,
    /// `inner + 0x7F4`: the seat and the entrance he is on his way to.
    way: Option<(u32, u32)>,
    /// The orders that are over since they were last asked for, and whether he did what they said: what `0x567DB0` tells
    /// their `Callback`.
    over: Vec<(u32, bool)>,
    /// `inner + 0x960`: the record of a helicopter's pilot.
    pilot: Option<heli::Pilot>,
    /// `inner + 0x728`: the seconds since his last bash ([`MeleeTimer`]).
    melee_timer: MeleeTimer,
}

/// `inner + 0x728`: `[0xB9C174]` = 10.0 from the agent's setup `0x557350` (`0x5573EE`, `0x55741E`), `+= dt` (`+0x508`) in
/// each think with a plan (`0x557A87`, `0x5578F0` from `0x572C76`), 0 after a bash (`0x54CAA7`) and while his weapon's
/// trigger is down in a fight (`0x5635BC`), 4.0 at most where the melee clamps it (`0x54CA41`).
#[derive(Clone, Copy, Debug, PartialEq)]
struct MeleeTimer(f32);

impl Default for MeleeTimer {
    fn default() -> Self {
        MeleeTimer(10.0)
    }
}

/// `0x54D0A0`: the reach of a bash beyond the two radii (`[0xB9C650]`), and a person's radius as a target (`[0xBA8724]`,
/// `0x55794E`).
const MELEE_REACH: f32 = 1.5;
const PERSON_RADIUS: f32 = 0.4;
/// `0x54C960`: `[0xDFDB58]` = 3.5 and `[0xB97744]` = 4.0 (the timer past which, or the square distance beyond which, he goes
/// in at full speed and the timer is held at 4.0); `[0xBA8990]` = 3.0 and `[0xB9B664]` = 1.0 (the timer between which he backs
/// off at `[0xDFDB5C]` = -1.0 over 1 + the square distance); `[0xB92874]` = 2.0 (the timer past which he bashes within
/// 1.0² ); `[0xBBC7EC]` = 0.25 (the square distance within which he stands); `[0xB97EEC]` = 0.01 and `[0xB9B690]` = 0.0 (the
/// step's divisor and its height).
const MELEE_GO_IN: f32 = 3.5;
const MELEE_HELD: f32 = 4.0;
const MELEE_BACK_UNTIL: f32 = 3.0;
const MELEE_BACK_FROM: f32 = 1.0;
const MELEE_BASH_AFTER: f32 = 2.0;
const MELEE_STAND_WITHIN: f32 = 0.25;
const MELEE_STEP_DIVISOR: f32 = 0.01;
const MELEE_STEP_UP: f32 = 0.0;

/// How long and how much a seat is claimed (`0xB9B700`, `0xB9B724`: what is left of 40 m of way), and how far someone goes
/// to one without an order (`0xBD2154`).
const SEAT_HELD: f32 = 5.0;
const SEAT_WORTH: f32 = 40.0;
const SEAT_FAR: f32 = 25.0;
/// How long getting out may take (`0xB9B700`).
const EXIT_TIME: f32 = 5.0;

/// The parts of HumanInvestigate (`0x54E668`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Looking {
    /// He turns to where it came from.
    #[default]
    Turns,
    /// He looks around.
    Scans,
    /// He goes there.
    Goes,
    /// He takes cover.
    Hides,
}

/// Someone turns his body for more than this (`0xBEB494`), until this is left (`0xB98748`).
const TURN_FROM: f32 = 0.785_25;
const TURNED: f32 = 0.05;
/// How long he looks around (`0xB92874`), and goes to where a shot came from (`0xB9C174`), at most.
const SCAN_TIME: f32 = 2.0;
const SEEK_TIME: f32 = 10.0;
/// The share of the way he may go from his anchor that he uses for it (`0xD2D840`).
const SEEK_REACH: f32 = 0.6;
/// What a point of watchfulness takes off his courage (`0xB97EEC`).
const ALERT_WARY: f32 = 0.01;

/// The alert counter goes up by one while he has a target, to this at most, and down by a half a think without one
/// (`0x572D77`..`0x572DE7`, `0xB9C174`, `0xBBB99C`).
const ALERT_MOST: f32 = 10.0;
/// The speed of HumanWalk, and along a path without a word about it (`0x822BD478`), a share of the stick (`0xBA8724`).
const WALK_SPEED: f32 = 0.4;
const ALERT_LOSS: f32 = 0.5;
/// A watchful agent sees farther and weighs threats more (`0xB9C650`).
const ALERT_GAIN: f32 = 1.5;

impl Mind {
    /// The action he is in.
    pub fn action(&self) -> Option<&'static Action> {
        self.plan.as_ref().and_then(|p| p.steps.get(p.at).copied())
    }

    /// `FUN_822B1780`, PC `0x54B370` (a jump through the slot `0x244FC40`, its body at `0x416AB6`): whether a script's order
    /// rules. The exe answers false for a first order that weighs less than the first goal or is unordered with it; with no
    /// goal it compares the order with a float outside the goal stack (`0x568890`, `[list - 0x30] - 0.001` held to
    /// 0..0.01), which the port does not have: there the order rules.
    fn ordered(&self) -> bool {
        self.orders.first().is_some_and(|o| self.goals.first().is_none_or(|g| g.weight <= o.weight))
    }

    /// `0x569370` (the address of the record: the first order's, `agent + 0x294`, when the orders rule, else the first goal's):
    /// the goal that rules.
    pub fn goal(&self) -> Option<&Goal> {
        if self.ordered() {
            self.orders.first()
        } else {
            self.goals.first()
        }
    }

    /// The orders that are over since the last call, by handle, and whether they were carried out.
    pub fn take_over(&mut self) -> Vec<(u32, bool)> {
        std::mem::take(&mut self.over)
    }

    /// What he is told to use, which seats of it will do, and the seat and entrance he is on his way to.
    pub fn way_wanted(&self) -> Option<(u32, i32, Option<(u32, u32)>)> {
        let goal = [self.goal(), self.orders.first()].into_iter().flatten().find(|g| g.kind == kind::USE && g.target != 0)?;
        Some((goal.target, goal.seats, self.way.filter(|_| self.action().is_some_and(|a| a.name == "HumanUse"))))
    }

    /// `0x568FE0` / `0x569260`: the goal that rules is over, carried out (`done`) or given up.
    fn goal_over(&mut self, done: bool) {
        if self.ordered() {
            let handle = self.orders.list[0].0;
            self.over.push((handle, done));
            self.orders.remove(handle);
        } else {
            self.goals.pop(done);
        }
    }

    /// Whom he fights.
    pub fn target(&self) -> Option<u32> {
        self.target.map(|t| t.0)
    }

    /// What he knows of the people around him.
    pub fn known(&self) -> &[Known] {
        &self.known
    }

    /// Someone who is gone from the world is gone from his mind (`0x56DB10`).
    pub fn forget(&mut self, guid: u32) {
        self.known.retain(|k| k.guid != guid);
        if self.target() == Some(guid) {
            self.target = None;
        }
    }

    /// `0x572780`. An action whose body the port does not run, and a goal kind it has no state for, are handed to
    /// [`MindWorld::unported`]: he stands still through the one, and the other is refused.
    pub fn think(&mut self, own: &Own, people: &[Person], dt: f32, world: &mut dyn MindWorld) -> Vec<Command> {
        let mut out = Vec::new();
        if self.off {
            self.end_step(own, &mut out);
            *self = Mind { off: true, behavior: self.behavior, pace: self.pace, melee_timer: self.melee_timer, ..Mind::default() };
            return out;
        }
        // `0x5729CC` -> `0x571C80` -> `0x554E70`: the agent's update, before he senses, plans and acts, keeps the pilot's
        // record of a helicopter seat (`0x555858`: made by `0x556080`, then `0x5561F0`) and frees it in any other seat
        // (`0x55581A`)
        match own.heli.filter(|_| own.start.kind == heli::PILOT_KIND) {
            Some(f) => self.pilot.get_or_insert_with(|| heli::Pilot::new(&f, world)).update(&f, dt, &mut out, world),
            None => self.pilot = None,
        }
        self.sense(own, people, dt, world);
        self.goals.push_standing();
        self.replan(own, people, &mut out, world);
        // `0x572C30`..`0x572C76`: with a plan, `0x5578F0` before the step; its timer `+0x728`
        if self.plan.is_some() {
            self.melee_timer.0 += dt;
        }
        self.step(own, dt, &mut out, world);
        self.goals.fade();
        // `0x572D83`..`0x572DE7`: it does not fall while he looks for someone who shot
        if self.target.is_some() {
            if self.alert < ALERT_MOST {
                self.alert += 1.0;
            }
        } else if self.goal().is_none_or(|g| g.kind != kind::INVESTIGATE) {
            self.alert = (self.alert - ALERT_LOSS).max(0.0);
        }
        out
    }

    /// `0x590A60`..`0x590B8D`, `0x573D40`: a shot that was fired. He knows from then on who it was, and looks for him or turns
    /// round.
    pub fn shot(&mut self, own: &Own, people: &[Person], shot: &Shot, world: &mut dyn MindWorld) {
        if self.off || shot.by == 0 || shot.by == own.guid {
            return;
        }
        if shot.felt_at(own.pos) <= 0.0 {
            self.goals.push(Goal { weight: FAR_SHOT_WEIGHT, keep: TURN_KEEP, at: Some(shot.from), ..Goal::of(kind::TURN, 0) });
            self.alert = (self.alert + 1.0).min(SHOT_ALERT_MOST);
            return;
        }
        if !self.learn_of(own, people, shot.by) {
            return;
        }
        let gain = if self.alert > GOAL_GONE { ALERT_GAIN } else { 1.0 };
        let sight = people.iter().find(|p| p.guid == shot.by).map_or(0.0, |p| own.vision * gain * p.visibility);
        let Some(k) = self.known.iter_mut().find(|k| k.guid == shot.by) else { return };
        k.sensed = k.sensed.max(SHOT_SENSED);
        // INFERRED: how clearly he is seen is worked out whether or not he is before him (`0x5805A0`); the next think of the
        // original weighs him as someone in plain sight (4.48 in the target slot, scene `ai/soldier_shot_from_behind`)
        if k.clearness <= 0.0 {
            k.clearness = clearness(sight, k.distance);
        }
        let (at, relation) = (k.pos, k.relation);
        self.suspect(own, at, relation, shot.from, world);
    }

    /// `0x573940`: he minds someone he knows of, who is at `at`; `from` is where what he noticed came from.
    fn suspect(&mut self, own: &Own, at: Vec3, relation: f32, from: Vec3, world: &mut dyn MindWorld) {
        self.shot_from = Some(at);
        world.unported("his call that someone shoots", 0x57_3ADD);
        world.unported("what is told to the others of who shot", 0x57_3D0D);
        let on_foot = own.start.kind == 0;
        if relation <= SUSPECT {
            if on_foot {
                self.goals.push(Goal { weight: SHOT_WEIGHT, at: Some(at), ..Goal::of(kind::INVESTIGATE, 0) });
            } else {
                world.unported("looking round from a seat for who shot", 0x57_3B50);
            }
            self.alert = (self.alert + 2.0).min(SHOT_ALERT_MOST);
            return;
        }
        self.alert = (self.alert + 0.25).min(SHOT_ALERT_MOST);
        if on_foot && self.goal().is_none_or(|g| g.kind != kind::ATTACK) {
            self.goals.push(Goal { weight: SHOT_WEIGHT, keep: TURN_KEEP, at: Some(from), ..Goal::of(kind::TURN, 0) });
        }
    }

    /// The sense group: who is noticed (`0x580560`), where he is (`0x56E4C0`), what he weighs (`0x578600`), and the goal
    /// the heaviest enemy gives (`0x578870`, `0x571830`).
    fn sense(&mut self, own: &Own, people: &[Person], dt: f32, world: &mut dyn MindWorld) {
        let gain = if self.alert > GOAL_GONE { ALERT_GAIN } else { 1.0 };
        for k in &mut self.known {
            k.unseen += dt;
            k.sensed = 0.0;
        }
        for p in people {
            if p.dead {
                self.forget(p.guid);
                continue;
            }
            if p.looked_at {
                self.notice(own, p, gain);
            }
        }
        for k in &mut self.known {
            if k.sensed <= 0.0 {
                k.pos = k.seen_at + k.velocity * (1.0 - 1.0 / (k.unseen + 1.0));
                k.distance = (k.pos - own.eyes).length();
                k.flat = flat_distance(k.pos - own.eyes);
            }
        }
        self.known.retain(|k| k.unseen <= FORGET);
        self.weigh(gain);
        self.choose(own, world);
    }

    /// `0x580560`: what the agent's eyes and ears have of `p`.
    fn notice(&mut self, own: &Own, p: &Person, gain: f32) {
        let away = p.pos - own.eyes;
        let distance = away.length();
        let sight = own.vision * gain * p.visibility;
        let sound = own.hearing * gain * p.audibility;
        let before_him = own.view_cos * distance < own.facing.dot(away);
        let mut heard = if distance < sound { 1.0 - distance / sound } else { 0.0 };
        let mut seen = if distance < sight && (before_him || distance < AT_HAND) { 1.0 - distance / sight } else { 0.0 };
        // `0x572AA7`: the more people he knows, the more it takes
        let knows = (self.known.len() as f32).powi(2);
        if heard + seen <= 1.0 - CROWD / (knows + CROWD) {
            return;
        }
        // `0x57435E`..`0x574394`
        if !p.in_view {
            (heard, seen) = (heard * HEARD_THROUGH, 0.0);
        }
        let sensed = heard * HEARD_SHARE + seen;
        if sensed <= 0.0 {
            return;
        }
        let entry = Known {
            guid: p.guid,
            pos: p.pos,
            seen_at: p.pos,
            velocity: p.velocity,
            facing: p.facing,
            upright: p.upright,
            distance,
            flat: flat_distance(away),
            sensed: sensed.min(1.0),
            clearness: clearness(sight, distance),
            unseen: 0.0,
            relation: p.relation,
            // `0x56E7D0`: a new entry has both
            at_e4: p.relation,
            threat: 0.0,
            ..Known::default()
        };
        match self.known.iter_mut().find(|k| k.guid == p.guid) {
            Some(k) => *k = entry,
            None => self.known.push(entry),
        }
    }

    /// `0x578600`: how much of a threat each known person is.
    fn weigh(&mut self, gain: f32) {
        let target = self.target();
        let target_distance = self.known.iter().find(|k| Some(k.guid) == target).map(|k| k.distance);
        for k in &mut self.known {
            if k.relation >= THREAT_BELOW {
                k.threat = 0.0;
                continue;
            }
            let near = if Some(k.guid) == target { NEAR_TARGET } else { NEAR_OTHER };
            let twice = if k.distance < near { 2.0 } else { 1.0 };
            let nearer = if target_distance.is_some_and(|d| k.distance < d) { NEARER } else { 0.0 };
            k.threat = ((PERSON_DANGER + DANGER_ADDED) * gain * k.clearness * twice).min(THREAT_MOST) + nearer;
        }
    }

    /// `0x578870`: the heaviest enemy takes the target slot, one who is no enemy any more leaves it; `0x571830`: the slot
    /// gives the goal to attack him.
    fn choose(&mut self, own: &Own, world: &mut dyn MindWorld) {
        let enemy = |k: &Known| relation_flags(k.relation) & MAY_ATTACK != 0;
        if self.target().is_some_and(|guid| !self.known.iter().any(|k| k.guid == guid && enemy(k))) {
            self.target = None;
        }
        // `0x544380` (`0x578944`): a driver's or a pilot's seat (a kind other than 0, 6 and 7) weighs an enemy by his
        // threat alone; on foot, in a kind-6 seat and at a gun `0x587240` weighs him by the weapon (scene
        // `vehicles/heli_guns_hits`: the original's pilot never runs `0x587240` and attacks the hero)
        let weighs_weapon = !is_driver_seat(own.start.kind);
        if own.behavior.pacifist || (weighs_weapon && own.weapon.is_none()) {
            self.target = None;
            return;
        }
        // `0x587240` asks `0x5873E0` (a mounted gun's arc) for a seat that is neither on foot (0) nor kind 6
        let mounted = own.start.kind != 0 && own.start.kind != 6;
        for k in self.known.iter().filter(|k| enemy(k) && k.threat > 0.0) {
            let reach = match own.weapon.filter(|_| weighs_weapon) {
                None => 1.0,
                Some(_) if mounted && !world.seat_arc_covers(own.guid, k, 1.0) => continue,
                // `0x587240`: beyond the weapon's reach an enemy weighs half
                Some(weapon) if k.distance <= weapon.hint.range => 1.0,
                Some(_) => 0.5,
            };
            let weight = k.threat * reach * SLOT_WEIGHT;
            let holds = self.target.is_some_and(|(guid, held)| guid != k.guid && weight <= held);
            if !holds {
                self.target = Some((k.guid, weight));
            }
        }
        if let Some((guid, weight)) = self.target {
            self.goals.push(Goal { weight: weight * GOAL_WEIGHT, keep: SENSED_KEEP, ..Goal::of(kind::ATTACK, guid) });
        }
    }

    /// `0x571E70`: a changed first goal gets a new plan; one that has none is over.
    fn replan(&mut self, own: &Own, people: &[Person], out: &mut Vec<Command>, world: &mut dyn MindWorld) {
        let ordered = self.ordered();
        if !(if ordered { self.orders.changed } else { self.goals.changed }) {
            return;
        }
        let Some(goal) = self.goal().copied() else { return };
        if goal.kind == kind::ATTACK && !self.learn_of(own, people, goal.target) {
            self.goal_over(false);
            return;
        }
        // `0x574EB1`: no seat for him, no goal
        self.way = own.way.filter(|w| goal.kind == kind::USE && w.vehicle == goal.target).map(|w| (w.seat, w.entrance));
        if goal.kind == kind::USE && self.way.is_none() {
            self.goal_over(false);
            return;
        }
        let mut start = own.start;
        // the replan fills the slot the goal is about before it looks at the state (`0x571F72`)
        start.targets[0] = self.target.is_some() || goal.kind == kind::ATTACK;
        let state = planner::goal_state(goal.kind, start.kind == 0);
        if state.is_none() {
            world.unported("a goal kind with no state in the port", goal.kind);
        }
        let steps = state.and_then(|s| planner::plan_for(goal.kind, &s, &start, own.seat_link, ordered, planner::goal_chain(goal.kind)));
        let Some(steps) = steps else {
            self.goal_over(false);
            return;
        };
        self.end_step(own, out);
        // `0x5693C0`, `0x569390`: the other of the two is planned for anew when it rules again
        for (i, g) in self.goals.list.iter_mut().enumerate() {
            g.running = i == 0 && !ordered;
        }
        self.mark_changed(ordered);
        self.plan = Some(Plan { steps, at: 0, fresh: true });
    }

    /// `0x569390(!ordered)`: the other of the two lists is planned for anew. The exe's `+0x718` (the orders' flag) is only ever
    /// raised here, and only for a list that holds something: an empty list leaves it as it was.
    fn mark_changed(&mut self, ordered: bool) {
        if ordered {
            self.goals.changed = true;
            self.orders.changed = false;
        } else {
            self.goals.changed = false;
            if !self.orders.list.is_empty() {
                self.orders.changed = true;
            }
        }
    }

    /// `0x574BF0`: whoever a goal is about is known from then on. False when he is not in the world.
    fn learn_of(&mut self, own: &Own, people: &[Person], guid: u32) -> bool {
        if self.known.iter().any(|k| k.guid == guid) {
            return true;
        }
        let Some(p) = people.iter().find(|p| p.guid == guid && !p.dead) else { return false };
        self.known.push(Known {
            guid,
            pos: p.pos,
            seen_at: p.pos,
            velocity: p.velocity,
            facing: p.facing,
            upright: p.upright,
            distance: (p.pos - own.eyes).length(),
            flat: flat_distance(p.pos - own.eyes),
            sensed: 0.0,
            clearness: 0.0,
            unseen: 0.0,
            relation: p.relation,
            // `0x56E7D0`: a new entry has both
            at_e4: p.relation,
            threat: 0.0,
            ..Known::default()
        });
        true
    }

    /// `0x572140` with `0x581D60`: the current step starts when it is new, runs, and hands over to the next when it is
    /// done; after the last, or when it fails, the goal is over.
    fn step(&mut self, own: &Own, dt: f32, out: &mut Vec<Command>, world: &mut dyn MindWorld) {
        let Some(action) = self.action() else { return };
        // `0x581D30`, `0x54D1C0`: a fight on foot is given up when he is not on foot
        let outcome = if action.name == "HumanCombat" && own.start.kind != 0 {
            Outcome::Failed
        } else {
            let fresh = self.plan.as_mut().is_some_and(|p| std::mem::replace(&mut p.fresh, false));
            self.acting = if fresh { 0.0 } else { self.acting + dt };
            self.run(action, fresh, own, dt, out, world)
        };
        if outcome == Outcome::Goes {
            return;
        }
        self.end_step(own, out);
        out.push(Command::Leave);
        let more = outcome == Outcome::Done
            && self.plan.as_mut().is_some_and(|p| {
                p.at += 1;
                p.fresh = true;
                p.at < p.steps.len()
            });
        if !more {
            self.plan = None;
            self.goal_over(outcome == Outcome::Done);
        }
    }

    fn run(&mut self, action: &'static Action, fresh: bool, own: &Own, dt: f32, out: &mut Vec<Command>, world: &mut dyn MindWorld) -> Outcome {
        match action.name {
            // the helicopter pilot's ([`heli`]): the posts of the flight controls
            "HeliTakeoff" => heli::takeoff(self.pilot.as_ref(), own.heli.as_ref(), own.start.kind, out),
            "HeliIdle" => {
                if fresh {
                    heli::idle_start(self.pilot.as_mut(), own.heli.as_ref(), own.start.kind);
                }
                heli::idle(self.pilot.as_mut(), own.heli.as_ref(), own.start.kind, out, world)
            }
            "HeliDeliver" => {
                let goal = self.goal().and_then(|g| g.at.map(|at| heli::DeliverGoal { at, height: g.drop_height }));
                heli::deliver(self.pilot.as_mut(), own.heli.as_ref(), own.start.kind, goal, dt, out, world)
            }
            "HeliLand" => {
                // `0x5491BF`: the goal's point (`Ai.Goal`'s Location, `0x5A6742`); one given a Target (`0x5A66B7`) is not read
                let goal = self.goal().copied();
                if goal.is_some_and(|g| g.target != 0 && g.at.is_none()) {
                    world.unported("HeliLand's goal of a Target (0x5A66C0): where the goal record points the action is not read; it lands under him", 0x54_91BF);
                }
                let zones = world.drop_zones();
                let goal = heli::LandGoal { point: goal.and_then(|g| g.at), zones: &zones };
                heli::land(self.pilot.as_mut(), own.heli.as_ref(), own.start.kind, goal, dt, out, world)
            }
            "HeliAttack" => {
                if fresh {
                    heli::attack_start(self.pilot.as_mut(), own.start.kind, world);
                }
                let whom = self.goal().map_or(0, |g| g.target);
                let target = match self.known.iter().find(|k| k.guid == whom) {
                    _ if whom == 0 => heli::Target::None,
                    Some(k) => heli::Target::Known(k),
                    None => heli::Target::Unknown,
                };
                heli::attack(self.pilot.as_mut(), own.heli.as_ref(), own.start.kind, target, dt, out, world)
            }
            // `0x54B7B0`, `0x646200` and the vehicles' ones: he stands; what he does meanwhile is his animations'
            "HumanIdle" | "MindIdle" | "CarIdle" | "CarPassengerIdle" | "TankIdle" | "BoatIdle" => {
                if fresh && own.start.kind == 0 {
                    out.push(Command::Move(Vec3::ZERO));
                }
                Outcome::Goes
            }
            // `0x551280`: the trigger of the seat's gun goes up when it is in use (`0x51DFA0` on the weapon in the slot
            // `[edi+0x4E8]`). The idle's timer at `[edi+0x720]` and its two posts (`0x3A054530`, `+0x19A6E6D9`, `0x56AA70`)
            // wait on `0x563C40`, which is not ported: one log line says so.
            "TurretIdle" => {
                if let Some(w) = own.weapon.filter(|w| w.held) {
                    out.push(Command::Release { weapon: w.guid });
                }
                if fresh {
                    world.unported("TurretIdle's timer and posts (gate 0x563C40)", 0x55_1280);
                }
                Outcome::Goes
            }
            // `0x5511C0`: the aim and trigger as on foot (`0x5627B0`), then `0x55BEA0` (the others of the vehicle hear of
            // it: not ported) and the seat's own wait. He does not walk: the seat holds him.
            "TurretAttack" => {
                if fresh {
                    self.aim = Aim::default();
                    self.wander.begin();
                    world.unported("0x55BEA0: the others of the vehicle hear of the gun", 0x55_BEA0);
                }
                let whom = self.goal().map_or(0, |g| g.target);
                match self.known.iter().find(|k| k.guid == whom).copied() {
                    Some(k) => {
                        self.seated_fight(own, &k, dt, out, world);
                        Outcome::Goes
                    }
                    None => Outcome::Failed,
                }
            }
            "HumanCombat" => {
                if fresh {
                    self.aim = Aim::default();
                    self.place = Place::start(own);
                    self.wander.begin();
                }
                let whom = self.goal().map_or(0, |g| g.target);
                match self.known.iter().find(|k| k.guid == whom).copied() {
                    Some(k) => self.combat(own, &k, dt, out, world),
                    None => Outcome::Failed,
                }
            }
            // `0x54B620`, `0x54B5C0`: to the goal's place at full speed or at 0.4, until he is there; without a place the
            // goal is given up
            "HumanRun" | "HumanWalk" => {
                let Some(to) = own.goal_at else { return Outcome::Failed };
                if action.name == "HumanRun" && place::leave_cover(own, out) {
                    return Outcome::Goes;
                }
                if own.arrived && !fresh {
                    return Outcome::Done;
                }
                out.push(Command::Walk { to, speed: if action.name == "HumanRun" { 1.0 } else { WALK_SPEED } });
                Outcome::Goes
            }
            // `0x54E0B0` with its start `0x54E3C0`, on foot; a patrol's pauses (goal kind 0x0B, `0x54E0F2`) are not here, as
            // nothing gives that goal
            "MindPathMove" if own.start.kind == 0 => {
                let Some((path, along)) = self.goal().and_then(|g| Some((g.target, g.along?))) else { return Outcome::Failed };
                if fresh {
                    self.backwards = along.reverse;
                    if along.haste > 0.0 {
                        self.pace = Some(along.haste);
                    }
                    out.push(Command::Lay { path, start: along.start, reverse: along.reverse, on: false });
                    return Outcome::Goes;
                }
                if own.arrived {
                    if along.after == PathEnd::Stop {
                        return Outcome::Done;
                    }
                    self.backwards ^= along.after == PathEnd::Bounce;
                    out.push(Command::Lay { path, start: -1, reverse: self.backwards, on: true });
                    return Outcome::Goes;
                }
                if !own.on_way {
                    return Outcome::Goes;
                }
                out.push(Command::Follow { speed: self.pace.unwrap_or(WALK_SPEED) });
                if along.timeout > 0.0 && own.off_way > along.timeout {
                    return Outcome::Failed;
                }
                Outcome::Goes
            }
            // `0x54B680`: no more steps, until he stands
            "HumanStop" => {
                if f64::from(own.start.speed) < planner::STILL_SPEED {
                    return Outcome::Done;
                }
                out.push(Command::Move(Vec3::ZERO));
                Outcome::Goes
            }
            // `0x54C880`: up, when he is not
            "HumanStand" => {
                if own.stance == place::stance::UPRIGHT {
                    return Outcome::Done;
                }
                if !place::leave_cover(own, out) {
                    out.push(Command::Act(place::event::STAND));
                }
                Outcome::Goes
            }
            // `0x54C470`, `0x54C5A0`: to the goal's place
            "HumanTurn" | "HumanAlign" => {
                if fresh {
                    self.begin_turn(own, self.goal_at(own), world);
                }
                self.turn(own, out)
            }
            "HumanInvestigate" => self.investigate(own, fresh, dt, out, world),
            "HumanUse" => self.use_vehicle(own, out, world),
            // `0x54C8E0`, `0x54C930`: out of the seat, for five seconds at most
            "HumanExit" => {
                if fresh && own.seat_link {
                    out.push(Command::GetOut);
                }
                if own.start.kind == 0 {
                    Outcome::Done
                } else if self.acting > EXIT_TIME {
                    Outcome::Failed
                } else {
                    Outcome::Goes
                }
            }
            name => {
                if fresh {
                    world.unported(name, action.slots[0]);
                }
                Outcome::Goes
            }
        }
    }

    /// `0x54BA80`, with `0x54BEB0` before it: to the entrance, and in. He is done when he sits. While he climbs in the exe
    /// may post the use again, which `0x539022` refuses; here he waits.
    fn use_vehicle(&mut self, own: &Own, out: &mut Vec<Command>, world: &mut dyn MindWorld) -> Outcome {
        let Some(way) = own.way.filter(|w| self.way == Some((w.seat, w.entrance))) else { return Outcome::Failed };
        let to = way.at - own.pos;
        let far = to.length();
        if !way.open || !world.claim_seat(own.guid, way.seat, SEAT_WORTH - far, SEAT_HELD) {
            return Outcome::Failed;
        }
        if place::leave_cover(own, out) {
            return Outcome::Goes;
        }
        if own.vehicle == way.vehicle {
            return Outcome::Done;
        }
        if own.seat_link {
            return Outcome::Goes;
        }
        if !self.ordered() && far > SEAT_FAR {
            return Outcome::Failed;
        }
        if far > way.reach {
            let speed = if own.moving && way.speed > own.start.speed { own.speeds.hurries } else { own.speeds.after };
            out.push(Command::Walk { to: way.at, speed });
            return Outcome::Goes;
        }
        out.push(Command::Move(Vec3::ZERO));
        out.push(Command::Look(way.facing));
        if !world.claim_seat(own.guid, way.seat, SEAT_WORTH, SEAT_HELD) {
            return Outcome::Failed;
        }
        out.push(Command::Enter { entrance: way.entrance, seat: way.seat });
        Outcome::Goes
    }

    /// `0x558EA0`, `0x558EC0`: the place the goal that rules is about, also in the think that chose it.
    fn goal_at(&self, own: &Own) -> Option<Vec3> {
        self.goal().and_then(|g| g.at).or(own.goal_at)
    }

    /// `0x54C260`: which way he has to turn for a place. For less than an eighth of a circle only his head does.
    fn begin_turn(&mut self, own: &Own, to: Option<Vec3>, world: &mut dyn MindWorld) {
        let way = to.map_or(Vec3::ZERO, |to| (to - own.pos).normalize_or_zero());
        if way != Vec3::ZERO {
            world.unported("his head turns to what he notices", 0x54_EC50);
        }
        self.turn_to = if way != Vec3::ZERO && angle_to(own.facing, way) >= TURN_FROM { way } else { Vec3::ZERO };
    }

    /// `0x54C4A0`
    fn turn(&self, own: &Own, out: &mut Vec<Command>) -> Outcome {
        if self.turn_to.x * self.turn_to.x + self.turn_to.z * self.turn_to.z <= GOAL_GONE || angle_to(own.facing, self.turn_to) <= TURNED {
            return Outcome::Done;
        }
        out.push(Command::Look(self.turn_to));
        Outcome::Goes
    }

    /// `0x54C110`: he looks around, beginning on the side where the goal's place is; without one he stands as he is.
    fn scan(&self, own: &Own, out: &mut Vec<Command>) {
        let Some(to) = self.goal_at(own) else { return };
        let left = is_left_of(to - own.pos, own.facing);
        out.push(Command::Act(if left { place::event::SCAN_LEFT } else { place::event::SCAN_RIGHT }));
    }

    /// `0x54E680`, `0x54E480`: where did it come from? He turns there, looks around, goes to the place or takes cover, and
    /// gives it up after [`SEEK_TIME`] or too far from his post.
    fn investigate(&mut self, own: &Own, fresh: bool, dt: f32, out: &mut Vec<Command>, world: &mut dyn MindWorld) -> Outcome {
        if fresh {
            if f64::from(own.start.speed) >= planner::STILL_SPEED {
                out.push(Command::Move(Vec3::ZERO));
            }
            self.part = match self.shot_from {
                Some(at) => {
                    self.begin_turn(own, Some(at), world);
                    Looking::Turns
                }
                None => {
                    self.scan(own, out);
                    Looking::Scans
                }
            };
        }
        match self.part {
            Looking::Turns => {
                if self.turn(own, out) == Outcome::Done && self.acting >= SCAN_TIME {
                    self.acting = 0.0;
                    self.scan(own, out);
                    self.part = Looking::Scans;
                }
                Outcome::Goes
            }
            Looking::Scans => {
                if self.acting < SCAN_TIME {
                    return Outcome::Goes;
                }
                self.acting = 0.0;
                // `0x559E00`: he may not leave his post at all
                if own.anchor.is_some_and(|a| a.dist <= GOAL_GONE) {
                    return Outcome::Done;
                }
                if 1.0 - self.alert * ALERT_WARY >= own.speeds.wary {
                    self.part = Looking::Goes;
                    if let Some(to) = self.goal_at(own) {
                        out.push(Command::Walk { to, speed: 0.0 });
                    }
                } else {
                    world.unported("taking cover from who shot (HumanTakeCover)", 0x54_D5C0);
                    self.part = Looking::Hides;
                }
                Outcome::Goes
            }
            Looking::Goes => {
                let too_far = own.anchor.is_some_and(|a| (a.pos - own.pos).with_y(0.0).length() > a.dist * SEEK_REACH);
                if self.acting > SEEK_TIME || too_far {
                    out.push(Command::Act(place::event::SEEK_OVER));
                    world.unported("his call that nobody is there", 0x54_E634);
                    return Outcome::Done;
                }
                let Some(to) = self.goal_at(own) else { return Outcome::Failed };
                if own.arrived && self.acting > dt {
                    return Outcome::Done;
                }
                out.push(Command::Walk { to, speed: 1.0 });
                Outcome::Goes
            }
            Looking::Hides => Outcome::Goes,
        }
    }

    /// `0x54D0A0`, HumanCombat's update, on the known record `target` of his goal (`inner + 0x7F4` and `+0x8D4` as `0x5578F0`
    /// sets them; the port's known people are all persons, word 0 kind 2 and bit `0x20` clear, as the original's
    /// `0x16000002` in `melee/soldier_bash_hero`): within reach, R = his radius + 0.4 + 1.5 against the flat distance
    /// `+0x60`, and with his ray to him clear (`0x57B650` from 1.0 above his feet to `+0x08`), he leaves cover (`0x561260`)
    /// and the melee answers (`0x54C960`). The known record's `+0x48` must be 0: no writer is read, 0 in every think of
    /// the scene; the port holds none. Else with a weapon the fight (`0x54CD80`); without one, a stop and the goal given
    /// up (`0x54D16E`..`0x54D1A9`).
    fn combat(&mut self, own: &Own, target: &Known, dt: f32, out: &mut Vec<Command>, world: &mut dyn MindWorld) -> Outcome {
        let reach = (own.radius + PERSON_RADIUS) + MELEE_REACH;
        let d2 = target.flat * target.flat;
        if reach * reach > d2 && world.melee_sight(target.guid, Vec3::new(own.pos.x, own.pos.y + 1.0, own.pos.z), target.pos) {
            place::leave_cover(own, out);
            return self.melee(own, target, d2, out, world);
        }
        if own.weapon.is_some() {
            self.fight(own, target, dt, out, world);
            return Outcome::Goes;
        }
        out.push(Command::Move(Vec3::ZERO));
        Outcome::Failed
    }

    /// `0x54C960`: the melee of a fight on foot, `d2` the square flat distance (`inner + 0x2B8`). He gives up on someone not
    /// sensed for more than 0.5 s (`+0x8C`). The timer [`MeleeTimer`] says what he does:
    /// - over 3.5, or farther than 2 m: in at full speed, and the timer held at 4.0;
    /// - between 1.0 and 3.0: back off at -1 / (1 + d²); else stand.
    ///
    /// Within 1 m and past 2.0 he bashes (`0x56A920`, the event `0x56AF60`), the timer goes to 0, his weapon down: it goes
    /// on. Within 0.5 m before that he stops, weapon down: done. Else, bound to his post (`0x559E00`), weapon down: the goal
    /// is given up. Else he looks at him and steps at that speed, clamped to his fight speed (`+0x9A8`), over 0.01 + the flat
    /// way; his weapon down without a fifth target slot (`+0x804`, which the port does not hold: its writer `0x559A40`'s
    /// slots are not ported, 0 in the scene), ready with one.
    fn melee(&mut self, own: &Own, target: &Known, d2: f32, out: &mut Vec<Command>, world: &mut dyn MindWorld) -> Outcome {
        if target.unseen > 0.5 {
            return Outcome::Failed;
        }
        let t = self.melee_timer.0;
        let mut speed = 0.0;
        if t > MELEE_GO_IN || d2 > MELEE_HELD {
            speed = 1.0;
            self.melee_timer.0 = MELEE_HELD;
        } else if MELEE_BACK_UNTIL > t && t > MELEE_BACK_FROM {
            speed = -1.0 / (d2 + 1.0);
        }
        if 1.0 > d2 {
            if self.melee_timer.0 > MELEE_BASH_AFTER {
                out.push(Command::Melee { target: target.guid });
                world.unported("the bash's event 0x14B44807 (0x56AF60 -> 0x4F10D0, not read)", 0x56_AF60);
                self.melee_timer.0 = 0.0;
                out.push(Command::Hold(0));
                return Outcome::Goes;
            }
            if MELEE_STAND_WITHIN > d2 {
                out.push(Command::Move(Vec3::ZERO));
                out.push(Command::Hold(0));
                return Outcome::Done;
            }
        }
        if own.anchor.is_some_and(|a| a.dist <= GOAL_GONE) {
            out.push(Command::Hold(0));
            return Outcome::Failed;
        }
        // `0x558EA0`: `+0x8D4`'s `+0x08`, where he is
        let (dx, dz) = (target.pos.x - own.pos.x, target.pos.z - own.pos.z);
        let way = (dz * dz + dx * dx).sqrt();
        let cap = own.speeds.fight;
        let speed = if -0.0 - cap > speed {
            -0.0 - cap
        } else if speed > cap {
            cap
        } else {
            speed
        };
        let k = speed / (way + MELEE_STEP_DIVISOR);
        out.push(Command::Look(Vec3::new(dx, 0.0, dz)));
        out.push(Command::Move(Vec3::new(dx * k, k * MELEE_STEP_UP, dz * k)));
        out.push(Command::Hold(0));
        Outcome::Goes
    }

    /// `0x54CD80`: one think of the fight on foot: the aim and the trigger, then where he stands, then what his body is
    /// told. The weapon is aimed at the enemy while he stands or moves; it is ready while he wants to go and does not yet.
    fn fight(&mut self, own: &Own, target: &Known, dt: f32, out: &mut Vec<Command>, world: &mut dyn MindWorld) {
        let shot = self.aim.run(own, target, self.place.may_fire(), dt, world, out);
        // `0x5635A2`..`0x5635BC`: his weapon's trigger down (RuntimeWeapon `+0x26` bit 4) puts the melee timer to 0
        if own.weapon.is_some_and(|w| w.held) {
            self.melee_timer.0 = 0.0;
        }
        // `0x5639E5`: the weapon gets the wandering point first
        if let (true, Some(w)) = (self.aim.wanders(), own.weapon) {
            out.push(Command::AimAt { weapon: w.guid, point: self.wander.aim_at(own, target, self.aim.base(target), dt, world) });
        }
        self.place.others.clear();
        self.place.others.extend(self.known.iter().filter(|k| k.guid != target.guid).map(|k| k.seen_at).take(16));
        self.place.run(own, target, shot, dt, world, out);
        let aims = self.place.aims();
        out.push(Command::Hold(if aims { 2 } else { 1 }));
        // `0x54CE39`..`0x54CE70`: the point he looks at is `rec + 0x18` (`ebx + 0x74`) when bit 2 is set or bit 3 with no
        // way to go, else the place
        let to = if self.place.looks() { self.aim.base(target) } else { self.place.at };
        out.push(Command::Look((to - look_from(own)).normalize_or_zero()));
        // `0x54CEEE` (`0x56A870`): and then, while he aims, the enemy himself (`rec + 0x18`), so the wandering point is what
        // his weapon points at only in a think in which he does not
        if let (true, Some(w)) = (aims, own.weapon) {
            out.push(Command::AimAt { weapon: w.guid, point: to });
        }
        let there = self.place.there(own);
        out.push(if there { Command::Move(Vec3::ZERO) } else { Command::Walk { to: self.place.at, speed: self.place.speed } });
        self.place.away = if there || own.moving { 0.0 } else { self.place.away + dt };
    }

    /// `0x5511C0` in a gun seat: the same aim as on foot (the rifle's `fight`, `0x5627B0`) with the seat's weapon, the
    /// wandering point first, then the enemy himself as his weapon's point. No place, no walk: the seat holds him.
    fn seated_fight(&mut self, own: &Own, target: &Known, dt: f32, out: &mut Vec<Command>, world: &mut dyn MindWorld) {
        let _ = self.aim.run(own, target, true, dt, world, out);
        if let (true, Some(w)) = (self.aim.wanders(), own.weapon) {
            out.push(Command::AimAt { weapon: w.guid, point: self.wander.aim_at(own, target, self.aim.base(target), dt, world) });
        }
        let to = self.aim.base(target);
        out.push(Command::Hold(2));
        out.push(Command::Look((to - own.eyes).normalize_or_zero()));
        if let Some(w) = own.weapon {
            out.push(Command::AimAt { weapon: w.guid, point: to });
        }
    }

    /// The search for a place behind something his fight waits for, and its answer.
    pub fn cover_search(&self) -> Option<&crate::cover::Request> {
        self.place.search()
    }

    pub fn cover_found(&mut self, cover: Option<crate::cover::Cover>) {
        self.place.found(cover);
    }

    /// The end of the current step (slot 3): the fight lets go of the trigger and takes the weapon down (`0x54CFE0`).
    fn end_step(&mut self, own: &Own, out: &mut Vec<Command>) {
        if self.action().is_some_and(|a| a.name == "HumanCombat") {
            if let Some(w) = own.weapon {
                out.push(Command::Release { weapon: w.guid });
            }
            out.push(Command::Hold(0));
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::fight::WeaponHint;
    use crate::place::{event, stance};

    const DT: f32 = 1.0 / 60.0;
    const HERO: u32 = 0x4000_0001;
    /// "Assault Rifle (VZ)" `0x80006B64`.
    const RIFLE: WeaponHint = WeaponHint { min_range: 1.0, range: 70.0, burst_on: 0.8, burst_off: 10.8, charge: 0.0, burst_on_close: 0.8, burst_off_close: 1.8, single_shot: false };

    pub(crate) fn soldier(held: bool) -> Own {
        Own {
            guid: 0x4000_0002,
            pos: Vec3::ZERO,
            eyes: Vec3::new(0.0, 1.3, 0.0),
            facing: Vec3::Z,
            vision: 1.0,
            hearing: 1.0,
            view_cos: 0.0,
            start: StartFacts { weapon_ready: true, ..StartFacts::default() },
            seat_link: false,
            vehicle: 0,
            way: None,
            weapon: Some(WeaponFacts { guid: 7, hint: RIFLE, held, empty: false, low: false, unseen: false }),
            thrown: None,
            action: 0xB4DA_003B,
            stance: stance::UPRIGHT,
            middle: Vec3::Y,
            radius: 0.25,
            behavior: AiBehavior { no_grenades: true, ..AiBehavior::default() },
            moving: false,
            speeds: Speeds { after: 0.6, fight: 0.3, hurries: 1.0, wary: 0.5, skill: crate::fight::Skill { steady: 0.4, unfair: 0.8 } },
            anchor: None,
            bound_to: Vec3::ZERO,
            goal_at: None,
            arrived: false,
            on_way: false,
            off_way: 0.0,
            heli: None,
        }
    }

    pub(crate) fn own() -> Own {
        soldier(false)
    }

    /// An enemy in plain sight, 20 m away.
    pub(crate) fn known() -> Known {
        let at = Vec3::new(0.0, 1.0, 20.0);
        Known { guid: HERO, pos: at, seen_at: at, velocity: Vec3::ZERO, facing: Vec3::NEG_Z, upright: true, distance: 20.0, flat: 20.0, sensed: 1.0, clearness: 1.0, unseen: 0.0, relation: -100.0, threat: 1.0, ..Known::default() }
    }

    /// He throws a grenade at an enemy 20 m away as the original does (scene `ai/soldier_throws`): his hand goes for it, the
    /// trigger goes up with the speed for 20 m, and the aim is given once more when the throw begins, 1.44 s later. The
    /// draws are all 0: the next one 15 s after that.
    #[test]
    fn he_throws_a_grenade_and_waits() {
        let mut m = Mind::default();
        let behavior = AiBehavior { no_crouch: true, no_prone: true, ..AiBehavior::default() };
        let mut thrown = ThrownFacts { weapon: 9, held: false, free: true, in_hand: false };
        let mut own = Own { behavior, ..soldier(false) };
        let mut field = Field { free: [false; 2], draws: vec![5000], wait: 0.0, lcg: None };
        let (mut began, mut log) = (f32::MAX, Vec::new());
        for i in 0..(25.0 / DT) as u32 {
            let now = i as f32 * DT;
            field.wait -= DT;
            (own.action, thrown.in_hand) = match now - began {
                t if (0.0..1.44).contains(&t) => (event::AI_GRAB_GRENADE, t > 0.02),
                t if (1.44..2.5).contains(&t) => (event::AI_THROW_GRENADE, t < 2.1),
                _ => (0xB4DA_003B, false),
            };
            own.thrown = Some(thrown);
            if m.cover_search().is_some() {
                m.cover_found(None);
            }
            for c in m.think(&own, &[hero(-100.0, 20.0)], DT, &mut field) {
                match c {
                    Command::Grab { weapon } => {
                        assert_eq!(weapon, 9);
                        thrown.held = true;
                        began = now + DT;
                        log.push((now, 0.0));
                    }
                    Command::Throw { speed, dir, .. } => {
                        thrown.held = false;
                        assert!((dir.length() - 1.0).abs() < 1e-3 && dir.y > 0.1 && dir.z > 0.9, "{dir}");
                        log.push((now, speed));
                    }
                    _ => {}
                }
            }
        }
        let grabs: Vec<f32> = log.iter().filter(|l| l.1 == 0.0).map(|l| l.0).collect();
        let last = log.iter().filter(|l| l.1 > 0.0 && l.0 < grabs[0] + 5.0).map(|l| l.0).fold(0.0, f32::max);
        assert!(log.iter().all(|l| l.1 == 0.0 || (l.1 - 16.667).abs() < 0.05), "{log:?}");
        assert_eq!(grabs.len(), 2, "{log:?}");
        assert!((last - grabs[0] - 1.46).abs() < 0.05, "{log:?}");
        assert!((15.0..16.2).contains(&(grabs[1] - last)), "{log:?}");
    }

    /// An enemy 88 m away, farther than the rifle reaches (77 m): he goes after him at 0.6 until it does. Anchored within
    /// 50 m he stops the moment he has his shot, as the original does (77.0 m, `ai/soldier_walks_up`); free, half a
    /// second later.
    #[test]
    fn he_walks_up_until_his_rifle_reaches() {
        let behavior = AiBehavior { no_grenades: true, no_crouch: true, no_prone: true, ..AiBehavior::default() };
        for (anchor, stops) in [(Some(Anchor { pos: Vec3::ZERO, dist: 50.0 }), 77.0), (None, 74.5)] {
            let (mut m, mut own) = (Mind::default(), Own { behavior, anchor, ..soldier(false) });
            let mut field = Field { free: [false; 2], draws: vec![5000], wait: 0.0, lcg: None };
            let mut fastest = 0.0f32;
            for _ in 0..(10.0 / DT) as u32 {
                own.moving = false;
                if m.cover_search().is_some() {
                    m.cover_found(None);
                }
                for c in m.think(&own, &[hero(-100.0, 88.0)], DT, &mut field) {
                    if let Command::Walk { to, speed } = c {
                        assert_eq!(to.z, 88.0);
                        fastest = fastest.max(speed);
                        own.moving = true;
                        own.pos.z += 5.0 * DT;
                        own.eyes.z = own.pos.z;
                    }
                }
            }
            assert!((88.0 - own.pos.z - stops).abs() < 0.3 && fastest == 0.6, "{anchor:?}: {} m, {fastest}", 88.0 - own.pos.z);
        }
    }

    /// A world where each side is free or not, and the draws are given.
    pub(crate) struct Field {
        free: [bool; 2],
        draws: Vec<u32>,
        wait: f32,
        /// The game's generator, when a test wants the draws of `unit` to be the exe's.
        pub(crate) lcg: Option<mercs2_core::random::Lcg>,
    }

    thread_local! {
        /// The addresses `Field::unported` was told of, in this test's thread.
        pub(crate) static UNPORTED: std::cell::RefCell<Vec<u32>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    /// An open field: both sides free, every draw 0, no ray meets anything.
    pub(crate) fn field() -> Field {
        Field { free: [true; 2], draws: vec![0], wait: 0.0, lcg: None }
    }

    impl MindWorld for Field {
        fn throw_wait(&mut self) -> &mut f32 {
            &mut self.wait
        }
        fn free(&mut self, _: u32, _: u32, from: Vec3, to: Vec3) -> bool {
            self.free[usize::from(to.x < from.x)]
        }
        /// He is seen from the front of z = 2 on.
        fn sees(&mut self, _: u32, _: u32, from: Vec3, _: Vec3) -> bool {
            from.z > 2.0
        }
        /// Nothing stands between two people within reach.
        fn melee_sight(&mut self, _: u32, _: Vec3, _: Vec3) -> bool {
            true
        }
        /// A man stands at z = 10, on the way to an enemy at z = 22 and to nobody else.
        fn in_the_way(&mut self, _: u32, _: u32, from: Vec3, to: Vec3) -> Option<crate::search::Struck> {
            (from.z < 10.0 && to.z == 22.0).then(|| crate::search::Struck { point: from.with_z(10.0), fraction: 0.5, owner: 9, kind: 5 })
        }
        fn claim(&mut self, _: u32, _: &crate::cover::Cover, _: f32) -> bool {
            true
        }
        fn claim_seat(&mut self, _: u32, _: u32, _: f32, _: f32) -> bool {
            true
        }
        fn unit(&mut self) -> f32 {
            self.lcg.as_mut().map_or(0.0, mercs2_core::random::Lcg::next_unit)
        }
        /// The middle of all normal draws: units that are all the same never make one.
        fn normal(&mut self, _: &mut Option<f32>) -> f32 {
            0.0
        }
        fn draw(&mut self) -> u32 {
            if self.draws.len() > 1 { self.draws.remove(0) } else { self.draws[0] }
        }
        fn unported(&mut self, _: &'static str, address: u32) {
            UNPORTED.with(|log| log.borrow_mut().push(address));
        }
        fn drop_zones(&mut self) -> std::rc::Rc<std::cell::RefCell<crate::drop_zone::DropZoneQueue>> {
            Default::default()
        }
        /// No mounted gun is asked of the open field: nothing blocks.
        fn seat_arc_covers(&mut self, _: u32, _: &Known, _: f32) -> bool {
            true
        }
        /// The ground is below everything.
        fn ray(&mut self, _: Vec3, _: Vec3, _: u32, _: u32) -> Option<crate::search::Struck> {
            None
        }
        fn sweep_box(&mut self, _: Vec3, _: mercs2_core::glam::Quat, _: Vec3, _: Vec3, _: u32, _: &[u32]) -> Option<crate::search::Struck> {
            None
        }
    }

    /// Fights an enemy at `z` for some seconds with a body that does what it is told; the events it was told, with the time.
    fn fight(field: &mut Field, z: f32, seconds: f32, behavior: AiBehavior) -> Vec<(f32, u32)> {
        let mut m = Mind::default();
        let mut own = Own { behavior, ..soldier(false) };
        let (mut log, mut acts_until) = (Vec::new(), 0.0);
        for i in 0..(seconds / DT) as u32 {
            let now = i as f32 * DT;
            if own.action != 0xB4DA_003B && now > acts_until {
                own.action = 0xB4DA_003B;
            }
            if m.cover_search().is_some() {
                m.cover_found(None);
            }
            for c in m.think(&own, &[hero(-100.0, z)], DT, field) {
                let Command::Act(e) = c else { continue };
                match e {
                    event::CROUCH => own.stance = stance::CROUCHED,
                    event::STAND => own.stance = stance::UPRIGHT,
                    event::GO_PRONE => own.stance = stance::PRONE,
                    _ => (own.action, acts_until) = (e, now + 0.46),
                }
                log.push((now, e));
            }
        }
        log
    }

    /// He has a place behind something: after two seconds he stands against it, steps out, fires one burst and steps back, and
    /// so again, as in the original (`ai/soldier_takes_cover`: out 3.5 s after he came, then every 8.5 s).
    #[test]
    fn he_steps_out_for_one_burst_at_a_time() {
        use crate::cover::{Cover, Way};
        let (behind, out, back) = (0xD9CE_3342, event::EXIT_COVER, 0x4809_F990);
        let place = Vec3::new(0.0, 1.3, 1.5);
        let cover = Cover { at: place, out_at: place + Vec3::Z * 1.5, object: 9, step_in: back, behind, step_out: out, faces: None, way: Way::SideStep };
        let (mut m, mut field) = (Mind::default(), Field { free: [false; 2], draws: vec![5000], wait: 0.0, lcg: None });
        let mut own = Own { pos: place.with_y(0.0), ..soldier(false) };
        let (mut log, mut acts_until) = (Vec::new(), 0.0);
        for i in 0..(20.0 / DT) as u32 {
            let now = i as f32 * DT;
            if own.action != 0xB4DA_003B && now > acts_until {
                own.stance = if own.action == out { stance::UPRIGHT } else { stance::UPRIGHT_COVER_RIGHT };
                own.action = 0xB4DA_003B;
            }
            if m.cover_search().is_some() {
                m.cover_found(Some(cover));
            }
            for c in m.think(&own, &[hero(-100.0, 12.0)], DT, &mut field) {
                let mut hold = |on: bool| own.weapon = own.weapon.map(|w| WeaponFacts { held: on, ..w });
                match c {
                    // his state machine has no way to stand against it from that stance
                    Command::Act(e) if e == behind && place::in_cover(own.stance) => {}
                    Command::Act(e) if own.action != e => {
                        (own.action, acts_until) = (e, now + 0.8);
                        log.push(e);
                    }
                    Command::Press { .. } => {
                        hold(true);
                        log.push(1);
                    }
                    Command::Release { .. } => hold(false),
                    _ => {}
                }
            }
        }
        let first = log.iter().position(|e| *e == behind).expect("he stands against it");
        assert_eq!(log[first..first + 7], [behind, out, 1, back, out, 1, back], "{log:08X?}");
    }

    /// With both sides free he steps aside about 5.5 s after his first aim (the original: 5.7 s, `ai/soldier_fights`), to
    /// the side the draw says, and not again for the 10 s his draw gives; with one side free to that one; with none never.
    #[test]
    fn he_steps_aside_where_there_is_room() {
        let free = AiBehavior { no_grenades: true, ..AiBehavior::default() };
        let steps = |sides: [bool; 2], draw: u32| fight(&mut Field { free: sides, draws: vec![5000, draw], wait: 0.0, lcg: None }, 12.0, 14.0, free);
        for (sides, draw, step) in [([true, true], 5000, event::SIDESTEP_LEFT), ([true, true], 5001, event::SIDESTEP_RIGHT), ([true, false], 5001, event::SIDESTEP_LEFT), ([false, true], 5000, event::SIDESTEP_RIGHT)] {
            let log = steps(sides, draw);
            assert!(log.iter().all(|l| l.1 == step) && (log[0].0 - 5.55).abs() < 0.1 && log[log.len() - 1].0 < log[0].0 + 0.1, "{sides:?} {draw}: {log:X?}");
        }
        assert!(steps([false, false], 5000).is_empty());
    }

    /// One of his own men stands between him and the enemy he sees: he neither shoots nor throws a grenade, and goes to him;
    /// past his man he stays and shoots (the original: scene `ai/soldier_own_side`).
    #[test]
    fn he_goes_past_his_own_man() {
        let mut field = Field { free: [true; 2], draws: vec![5000], wait: 0.0, lcg: None };
        let (mut m, mut own) = (Mind::default(), soldier(false));
        own.behavior.no_grenades = false;
        own.thrown = Some(ThrownFacts { weapon: 8, held: false, free: true, in_hand: false });
        let mut think = |own: &Own, seconds: f32| {
            let mut log = Vec::new();
            for _ in 0..(seconds / DT) as u32 {
                if m.cover_search().is_some() {
                    m.cover_found(None);
                }
                log.extend(m.think(own, &[hero(-100.0, 22.0)], DT, &mut field));
            }
            log
        };
        let shoots = |log: &[Command]| log.iter().any(|c| matches!(c, Command::Press { .. } | Command::Grab { .. }));
        let walks = |c: &Command| matches!(c, Command::Walk { to, .. } if to.z == 22.0);
        let before = think(&own, 8.0);
        assert!(!shoots(&before) && before.iter().rev().take(6).any(walks));
        (own.pos.z, own.eyes.z) = (12.0, 12.0);
        let past = think(&own, 8.0);
        assert!(shoots(&past) && !past.iter().rev().take(6).any(walks));
    }

    /// One draw in six makes him kneel against someone 10 m away or more, half as many lie down from 20 m on; the scripts
    /// can forbid both.
    #[test]
    fn he_kneels_or_lies_down_by_the_draw() {
        let free = AiBehavior { no_grenades: true, ..AiBehavior::default() };
        let first = |draw: u32, z: f32, b: AiBehavior| fight(&mut Field { free: [true; 2], draws: vec![draw], wait: 0.0, lcg: None }, z, 3.0, b).first().map(|l| l.1);
        assert_eq!(first(999, 12.0, free), Some(event::CROUCH));
        assert_eq!(first(999, 9.0, free), None);
        assert_eq!(first(1000, 12.0, free), None);
        assert_eq!(first(1499, 25.0, free), Some(event::GO_PRONE));
        assert_eq!(first(1500, 25.0, free), None);
        assert_eq!(first(999, 12.0, AiBehavior { no_crouch: true, ..free }), None);
        assert_eq!(first(1499, 25.0, AiBehavior { no_prone: true, ..free }), None);
    }

    /// A whole burst of the rifle is 48 steps of 1/60 s, so that its seventh round, due in the 48th, stays in: the original
    /// fires six in every burst (scene `ai/soldier_aimpoint`).
    #[test]
    fn a_burst_ends_before_the_seventh_round() {
        let log = run(&mut Mind::default(), &[hero(-100.0, 12.0)], 12.0);
        let ends: Vec<f32> = log.windows(2).filter(|w| matches!(w[0].1, Command::Press { .. })).map(|w| w[1].0 - w[0].0).collect();
        assert!(ends.len() >= 2 && ends.iter().all(|s| (s / DT).round() as u32 == 48), "{ends:?}");
    }

    /// While he aims, the last thing his weapon is told in a think is the enemy himself, after the wandering point under him
    /// (the original's `RuntimeWeapon +0x00` in every row of a burst, scene `ai/soldier_burst`).
    #[test]
    fn his_weapon_ends_up_on_the_enemy_himself() {
        let mut m = Mind::default();
        let mut field = Field { free: [false; 2], draws: vec![5000], wait: 0.0, lcg: None };
        let mut thinks = 0;
        for _ in 0..(6.0 / DT) as u32 {
            let points: Vec<Vec3> = m.think(&soldier(false), &[hero(-100.0, 20.0)], DT, &mut field).iter().filter_map(|c| if let Command::AimAt { point, .. } = c { Some(*point) } else { None }).collect();
            if let [wandering, last] = points[..] {
                assert_eq!(last, Vec3::new(0.0, 1.0, 20.0));
                assert!(wandering.y < last.y, "{wandering}");
                thinks += 1;
            }
        }
        assert!(thinks > 200, "{thinks}");
    }

    fn hero(relation: f32, z: f32) -> Person {
        Person { guid: HERO, pos: Vec3::new(0.0, 1.0, z), velocity: Vec3::ZERO, facing: Vec3::NEG_Z, upright: true, relation, visibility: 90.0, audibility: 5.0, looked_at: true, in_view: true, dead: false }
    }

    fn run(mind: &mut Mind, people: &[Person], seconds: f32) -> Vec<(f32, Command)> {
        let mut held = false;
        let mut log = Vec::new();
        let mut field = Field { free: [false; 2], draws: vec![5000], wait: 0.0, lcg: None };
        for i in 0..(seconds / DT) as u32 {
            for c in mind.think(&soldier(held), people, DT, &mut field) {
                match c {
                    Command::Press { .. } => held = true,
                    Command::Release { .. } => held = false,
                    _ => continue,
                }
                log.push((i as f32 * DT, c));
            }
        }
        log
    }

    /// A hostile soldier fights whom he sees, in bursts of 0.8 s with about 4 s from one to the next at 12 m
    /// (the original's `ai/fire_cadence`: 4.07, 3.97, 4.19 s).
    #[test]
    fn an_enemy_in_sight_is_fought_in_bursts() {
        let mut m = Mind::default();
        let log = run(&mut m, &[hero(-100.0, 12.0)], 12.0);
        assert_eq!(m.action().map(|a| a.name), Some("HumanCombat"));
        assert_eq!(m.target(), Some(HERO));
        let presses: Vec<f32> = log.iter().filter(|c| matches!(c.1, Command::Press { .. })).map(|c| c.0).collect();
        assert!(presses.len() >= 3, "{presses:?}");
        for w in presses.windows(2) {
            assert!((w[1] - w[0] - 4.03).abs() < 0.1, "{presses:?}");
        }
    }

    /// An empty magazine: he lets go, reloads, does not ask again while he does, and goes on firing.
    #[test]
    fn an_empty_magazine_is_changed() {
        let mut m = Mind::default();
        let mut field = Field { free: [false; 2], draws: vec![5000], wait: 0.0, lcg: None };
        let mut own = soldier(false);
        let gun = WeaponFacts { guid: 7, hint: RIFLE, held: false, empty: false, low: false, unseen: false };
        let (mut asked, mut pressed, mut reload_until) = (Vec::new(), Vec::new(), 0.0);
        for i in 0..(12.0 / DT) as u32 {
            let now = i as f32 * DT;
            let mut w = own.weapon.unwrap_or(gun);
            // the magazine lasts half of the first burst
            w.empty = w.empty || (asked.is_empty() && pressed.first().is_some_and(|p| now > p + 0.4));
            if own.action != 0xB4DA_003B && now > reload_until {
                (own.action, w.empty) = (0xB4DA_003B, false);
            }
            own.weapon = Some(w);
            for c in m.think(&own, &[hero(-100.0, 12.0)], DT, &mut field) {
                let mut hold = |on: bool| own.weapon = own.weapon.map(|w| WeaponFacts { held: on, ..w });
                match c {
                    Command::Press { .. } => {
                        hold(true);
                        pressed.push(now);
                    }
                    Command::Release { .. } => hold(false),
                    Command::Reload { .. } => {
                        asked.push(now);
                        (own.action, reload_until) = (0x86F6_E3D4, now + 1.1);
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert!((asked[0] - pressed[0] - 0.4).abs() < 0.05 && pressed.len() >= 3, "{asked:?} {pressed:?}");
    }

    /// `0x54D0A0` → `0x54C960` with the hero 0.9 m ahead (`melee/soldier_bash_hero`): he bashes in his first think (the
    /// timer's 10.0 held at 4.0), stands while the timer is under 1.0, backs off at -1 / (1 + d²) at the fight speed's most
    /// between 1.0 and 2.0, and bashes again in the first think past 2.0. Farther than 2.15 m he fights with his rifle.
    #[test]
    fn a_soldier_within_reach_bashes_the_hero() {
        let mut m = Mind::default();
        let mut field = Field { free: [false; 2], draws: vec![5000], wait: 0.0, lcg: None };
        let own = soldier(false);
        let (mut bashes, mut backs) = (Vec::new(), Vec::new());
        for i in 0..(3.0 / DT) as u32 {
            for c in m.think(&own, &[hero(-100.0, 0.9)], DT, &mut field) {
                match c {
                    Command::Melee { target } => bashes.push((i, target)),
                    Command::Move(v) if v.z < 0.0 => backs.push(i),
                    Command::Press { .. } => panic!("no shot within reach"),
                    _ => {}
                }
            }
        }
        let t = |i: u32| i as f32 * DT;
        assert_eq!(bashes.first(), Some(&(0, HERO)), "{bashes:?}");
        assert_eq!(bashes.len(), 2, "{bashes:?}");
        assert!(t(bashes[1].0) > 2.0 && t(bashes[1].0) <= 2.0 + 2.0 * DT, "the second at {}", t(bashes[1].0));
        assert!(backs.first().is_some_and(|&i| t(i) > 1.0 && t(i) <= 1.0 + 2.0 * DT) && backs.iter().all(|&i| i < bashes[1].0), "{backs:?}");
        let mut m = Mind::default();
        let mut field = Field { free: [false; 2], draws: vec![5000], wait: 0.0, lcg: None };
        let far = (0..(1.0 / DT) as u32).flat_map(|_| m.think(&own, &[hero(-100.0, 2.4)], DT, &mut field)).collect::<Vec<_>>();
        assert!(!far.iter().any(|c| matches!(c, Command::Melee { .. })));
    }

    /// Who is no enemy is left alone: a friend, a neutral, one disliked less than -33; behind a wall or behind his back
    /// nobody is noticed.
    #[test]
    fn nobody_else_is_fought() {
        for relation in [100.0, 34.0, 0.0, -32.0] {
            let mut m = Mind::default();
            assert!(run(&mut m, &[hero(relation, 12.0)], 3.0).is_empty());
            assert_eq!(m.action().map(|a| a.name), Some("HumanIdle"), "relation {relation}");
        }
        for person in [Person { in_view: false, ..hero(-100.0, 12.0) }, hero(-100.0, -12.0), hero(-100.0, 95.0)] {
            let mut m = Mind::default();
            assert!(run(&mut m, &[person], 3.0).is_empty());
            assert_eq!(m.target(), None);
        }
    }

    /// `Ai.Goal` Idle with "hiPri" (14) outweighs the fight: he lets go of the trigger and stands.
    #[test]
    fn a_scripts_idle_ends_the_fight() {
        let mut m = Mind::default();
        run(&mut m, &[hero(-100.0, 12.0)], 3.0);
        assert_eq!(m.action().map(|a| a.name), Some("HumanCombat"));
        let order = |kind, target, weight| Goal { weight, ..Goal::of(kind, target) };
        assert_eq!(m.orders.push(order(kind::IDLE, 0, 14.0)), Some(1));
        let log = run(&mut m, &[hero(-100.0, 12.0)], 5.0);
        assert_eq!(m.action().map(|a| a.name), Some("HumanIdle"));
        assert!(log.iter().all(|c| matches!(c.1, Command::Release { .. })), "{log:?}");
        assert_eq!(m.goals.first().map(|g| g.kind), Some(kind::ATTACK), "his own goal waits underneath");
        // `Ai.RemoveGoal`: the fight goes on
        assert!(m.orders.remove(1) && !m.orders.remove(1));
        run(&mut m, &[hero(-100.0, 12.0)], 1.0);
        assert_eq!(m.action().map(|a| a.name), Some("HumanCombat"));
    }

    /// A script's order to attack holds against someone he likes; a light one does not stop his own fight.
    #[test]
    fn an_order_weighs_against_his_own_goals() {
        let order = |kind, target, weight| Goal { weight, ..Goal::of(kind, target) };
        let mut m = Mind::default();
        m.orders.push(order(kind::ATTACK, HERO, 4.5));
        assert!(run(&mut m, &[hero(100.0, 12.0)], 3.0).iter().any(|c| matches!(c.1, Command::Press { .. })));
        let mut m = Mind::default();
        run(&mut m, &[hero(-100.0, 12.0)], 1.0);
        m.orders.push(order(kind::IDLE, 0, 0.25));
        run(&mut m, &[hero(-100.0, 12.0)], 1.0);
        assert_eq!(m.action().map(|a| a.name), Some("HumanCombat"));
        // sixteen orders, handles from 1, handle 0 for all
        let mut o = Orders::default();
        assert_eq!((0..17).map(|_| o.push(order(kind::IDLE, 0, 1.0))).collect::<Vec<_>>()[14..], [Some(15), Some(16), None]);
        assert!(o.remove(0) && o.first().is_none());
    }

    /// `0x54E0B0`: along a path at the speed the script said, which stays for the next one; at its end he is done, or goes
    /// from its beginning again, or back; and he gives up when he has been off the way too long.
    #[test]
    fn a_path_is_followed_as_the_script_says() {
        let along = |after, haste, timeout| Along { start: 2, after, reverse: true, haste, timeout };
        let goal = |a| Goal { weight: 14.0, at: Some(Vec3::ZERO), along: Some(a), ..Goal::of(kind::PATH, 9) };
        let mut field = Field { free: [false; 2], draws: vec![1], wait: 0.0, lcg: None };
        let mut own = Own { on_way: true, goal_at: Some(Vec3::ZERO), ..soldier(false) };
        let mut m = Mind::default();
        m.orders.push(goal(along(PathEnd::Bounce, 0.25, 2.0)));
        m.orders.push(goal(along(PathEnd::Stop, 0.0, 0.0)));
        let runs = m.think(&own, &[], DT, &mut field);
        assert!(runs.contains(&Command::Walk { to: Vec3::ZERO, speed: 1.0 }), "{runs:?}");
        own.arrived = true;
        assert_eq!(m.think(&own, &[], DT, &mut field), [Command::Leave]);
        own.arrived = false;
        assert_eq!(m.think(&own, &[], DT, &mut field), [Command::Lay { path: 9, start: 2, reverse: true, on: false }]);
        assert_eq!(m.think(&own, &[], DT, &mut field), [Command::Follow { speed: 0.25 }]);
        own.arrived = true;
        assert_eq!(m.think(&own, &[], DT, &mut field), [Command::Lay { path: 9, start: -1, reverse: false, on: true }]);
        (own.arrived, own.off_way) = (false, 2.5);
        assert_eq!(m.think(&own, &[], DT, &mut field), [Command::Follow { speed: 0.25 }, Command::Leave]);
        // the second order, without a word about speed or time
        m.think(&own, &[], DT, &mut field);
        own.arrived = true;
        m.think(&own, &[], DT, &mut field);
        own.arrived = false;
        m.think(&own, &[], DT, &mut field);
        assert_eq!(m.think(&own, &[], DT, &mut field), [Command::Follow { speed: 0.25 }]);
        own.arrived = true;
        assert_eq!(m.think(&own, &[], DT, &mut field), [Command::Leave]);
        m.think(&own, &[], DT, &mut field);
        assert_eq!(m.action().map(|a| a.name), Some("HumanIdle"));
    }

    /// A shot from behind is felt by how near its line passes; who fired it is an enemy and is fought in the next think, though
    /// nobody saw him (scene `ai/soldier_shot_from_behind`).
    #[test]
    fn he_fights_who_shoots_at_him_from_behind() {
        let shot = |x| Shot { by: HERO, from: Vec3::new(x, 1.4, -20.0), dir: Vec3::Z };
        assert!((shot(0.0).felt_at(Vec3::ZERO) - 30.0 / 31.4).abs() < 1e-4);
        assert_eq!((shot(120.1).felt_at(Vec3::ZERO), shot(30.0).felt_at(Vec3::new(0.0, 1.4, -40.0))), (0.0, 0.5), "the line has no ends");
        let mut m = Mind::default();
        let mut field = Field { free: [false; 2], draws: vec![5000], wait: 0.0, lcg: None };
        let people = [hero(-100.0, -20.0)];
        m.think(&soldier(false), &people, DT, &mut field);
        assert_eq!(m.target(), None);
        m.shot(&soldier(false), &people, &shot(0.0), &mut field);
        assert_eq!(m.goal().map(|g| (g.kind, g.weight)), Some((kind::INVESTIGATE, 0.5)));
        m.think(&soldier(false), &people, DT, &mut field);
        assert_eq!((m.target(), m.action().map(|a| a.name)), (Some(HERO), Some("HumanCombat")));
    }

    /// Someone who is no enemy is looked for when he is not liked, and only turned to when he is (scene
    /// `ai/soldier_shot_nearby`: round by 4.9 s, the scan at 6.87, off at 8.94).
    #[test]
    fn he_looks_for_who_shot_or_turns_to_him() {
        let shot = Shot { by: HERO, from: Vec3::new(0.0, 1.4, -20.0), dir: Vec3::X };
        let play = |relation| {
            let people = [hero(relation, -20.0)];
            let mut m = Mind::default();
            let mut field = Field { free: [false; 2], draws: vec![5000], wait: 0.0, lcg: None };
            let mut own = Own { goal_at: Some(Vec3::new(0.0, 1.0, -20.0)), ..soldier(false) };
            m.shot(&own, &people, &shot, &mut field);
            let mut log = Vec::new();
            for i in 0..600 {
                for c in m.think(&own, &people, DT, &mut field) {
                    let name = match c {
                        Command::Look(way) => {
                            own.facing = way.with_y(0.0).normalize();
                            "turns"
                        }
                        Command::Act(place::event::SCAN_LEFT | place::event::SCAN_RIGHT) => "scans",
                        Command::Walk { speed: 1.0, .. } => "goes",
                        Command::Act(place::event::SEEK_OVER) => "gives up",
                        _ => continue,
                    };
                    if log.last().is_none_or(|l: &(&str, f32)| l.0 != name) {
                        log.push((name, i as f32 * DT));
                    }
                }
            }
            log
        };
        let wary = play(-20.0);
        assert_eq!(wary.iter().map(|l| l.0).collect::<Vec<_>>(), ["turns", "scans", "goes"]);
        assert!((wary[1].1 - 2.0).abs() < 0.1 && (wary[2].1 - 4.0).abs() < 0.1, "{wary:?}");
        assert_eq!(play(0.0).iter().map(|l| l.0).collect::<Vec<_>>(), ["turns"]);
    }

    /// Someone dead is forgotten, and the fight with him is over.
    #[test]
    fn a_dead_enemy_is_forgotten() {
        let mut m = Mind::default();
        run(&mut m, &[hero(-100.0, 12.0)], 3.0);
        run(&mut m, &[Person { dead: true, ..hero(-100.0, 12.0) }], 0.5);
        assert_eq!((m.target(), m.known().len()), (None, 0));
    }

    /// The gunner of the missions ("Enter", `Role` "gunner"): to the entrance, in, and his order is over; then out again.
    /// Nothing of it when the seat is taken from under him.
    #[test]
    fn he_gets_into_the_seat_he_is_told_to() {
        let car = 0x4000_0010;
        let way = WayIn { vehicle: car, seat: 3, entrance: 4, at: Vec3::new(0.0, 0.0, 10.0), facing: Vec3::X, reach: 2.0, open: true, speed: 0.0 };
        let mut field = Field { free: [false; 2], draws: vec![1], wait: 0.0, lcg: None };
        let mut own = Own { way: Some(way), ..soldier(false) };
        let mut m = Mind::default();
        let order = |kind, target| Goal { weight: 14.0, seats: role_seats(0xBD19_5A80), ..Goal::of(kind, target) };
        m.orders.push(order(kind::USE, car));
        assert_eq!(m.way_wanted(), Some((car, 2, None)));
        let out = m.think(&own, &[], DT, &mut field);
        assert!(out.contains(&Command::Walk { to: way.at, speed: own.speeds.after }));
        assert_eq!(m.way_wanted(), Some((car, 2, Some((3, 4)))));
        own.pos = Vec3::new(0.0, 0.0, 8.5);
        let out = m.think(&own, &[], DT, &mut field);
        assert!(out.contains(&Command::Enter { entrance: 4, seat: 3 }) && out.contains(&Command::Look(Vec3::X)));
        own.seat_link = true;
        assert!(m.think(&own, &[], DT, &mut field).is_empty(), "he climbs in");
        assert!(m.take_over().is_empty());
        (own.vehicle, own.seat_link, own.start.kind, own.start.in_vehicle) = (car, true, 7, true);
        m.think(&own, &[], DT, &mut field);
        assert_eq!(m.take_over(), [(1, true)]);
        m.orders.push(order(kind::EXIT, 0));
        assert!(m.think(&own, &[], DT, &mut field).contains(&Command::GetOut));
        (own.vehicle, own.seat_link, own.start.kind, own.start.in_vehicle) = (0, false, 0, false);
        m.think(&own, &[], DT, &mut field);
        assert_eq!(m.take_over(), [(2, true)]);
        m.orders.push(order(kind::USE, car));
        m.think(&own, &[], DT, &mut field);
        own.way = Some(WayIn { open: false, ..way });
        m.think(&own, &[], DT, &mut field);
        assert_eq!(m.take_over(), [(3, false)]);
    }

    /// `0x536FF0` and `0x24746A0`: the driver's seat is worth 4, a gunner's 2, a plain one 1, any of them without a role.
    #[test]
    fn a_role_picks_the_seat() {
        let worth = |role| [1, 2, 0, 4].map(|word| seat_worth(word, role_seats(role)));
        assert_eq!(worth(0xF864_DCAF), [4.0, 0.0, 0.0, 0.0]);
        assert_eq!(worth(0xBD19_5A80), [0.0, 2.0, 0.0, 0.0]);
        assert_eq!(worth(0xD124_7BFB), [0.0, 0.0, 1.0, 0.0]);
        assert_eq!(worth(0), [4.0, 2.0, 1.0, 0.0]);
        assert_eq!(worth(0x5C37_CE6A), [0.0, 2.0, 1.0, 0.0]);
    }

    /// A gunner in a gun seat (kind 7, `TurretAttack`) with an enemy 20 m away in view: he aims the seat's gun at him,
    /// presses in bursts, and never walks, the seat holds him (`0x5511C0`). The original's gunner fires at 12.7 s, 5 hits
    /// a second (`ws-aimind12q/gf_orig_changes.txt`); here only the presses are asked for.
    #[test]
    fn a_gunner_fires_the_seats_gun_and_does_not_walk() {
        let mut m = Mind::default();
        let seat = StartFacts { kind: 7, in_vehicle: true, targets: [true, false, false, false], weapon_ready: true, ..StartFacts::default() };
        let mut held = false;
        let mut field = Field { free: [false; 2], draws: vec![5000], wait: 0.0, lcg: None };
        let (mut presses, mut walks) = (Vec::new(), 0);
        for i in 0..(12.0 / DT) as u32 {
            let own = Own { start: seat, seat_link: true, vehicle: 0x1234, ..soldier(held) };
            for c in m.think(&own, &[hero(-100.0, 20.0)], DT, &mut field) {
                match c {
                    Command::Press { weapon } => {
                        assert_eq!(weapon, 7);
                        held = true;
                        presses.push(i as f32 * DT);
                    }
                    Command::Release { .. } => held = false,
                    Command::Walk { .. } => walks += 1,
                    Command::Move(v) => assert_eq!(v, Vec3::ZERO, "{v}"),
                    _ => {}
                }
            }
        }
        assert_eq!(m.action().map(|a| a.name), Some("TurretAttack"));
        assert_eq!(walks, 0);
        assert!(presses.len() >= 2, "{presses:?}");
    }

    /// The driver of the same car (kind 1, `CarAttack`) with the same enemy in view never presses: `CarAttack` is not
    /// ported, so the mind gives him no fire at all (the original's driver never fires: `ai/soldier_gunner_fires`).
    #[test]
    fn a_driver_is_given_no_trigger() {
        let mut m = Mind::default();
        let driver = StartFacts { kind: 1, in_vehicle: true, targets: [true, false, false, false], weapon_ready: true, ..StartFacts::default() };
        let mut field = Field { free: [false; 2], draws: vec![5000], wait: 0.0, lcg: None };
        let mut presses = 0;
        for _ in 0..(12.0 / DT) as u32 {
            let own = Own { start: driver, seat_link: true, vehicle: 0x1234, ..soldier(false) };
            presses += m.think(&own, &[hero(-100.0, 20.0)], DT, &mut field).iter().filter(|c| matches!(c, Command::Press { .. })).count();
        }
        assert_eq!(m.action().map(|a| a.name), Some("CarAttack"));
        assert_eq!(presses, 0);
    }

    /// `0x544380` in `0x578870`: a driver's seat (kind 1) weighs the enemy by his threat alone, so a driver with no weapon
    /// still takes him (the original's helicopter pilot never runs `0x587240` and attacks the hero, scene
    /// `vehicles/heli_guns_hits`); on foot `0x587240` weighs by the weapon, and without one nobody is taken.
    #[test]
    fn a_driver_takes_the_enemy_without_a_weapon_and_a_soldier_does_not() {
        let driver = StartFacts { kind: 1, in_vehicle: true, targets: [true, false, false, false], ..StartFacts::default() };
        let mut field = Field { free: [false; 2], draws: vec![5000], wait: 0.0, lcg: None };
        let mut m = Mind::default();
        let own = Own { start: driver, seat_link: true, vehicle: 0x1234, weapon: None, ..soldier(false) };
        m.think(&own, &[hero(-100.0, 20.0)], DT, &mut field);
        assert_eq!(m.target(), Some(hero(-100.0, 20.0).guid));
        let mut m = Mind::default();
        let own = Own { weapon: None, ..soldier(false) };
        m.think(&own, &[hero(-100.0, 20.0)], DT, &mut field);
        assert_eq!(m.target(), None);
    }

    /// `0x5682B0`: four goals at most, heaviest first, the same one replaced in place.
    #[test]
    fn the_goal_stack_holds_four_by_weight() {
        let goal = |target, weight| Goal { weight, ..Goal::of(kind::MOVE, target) };
        let mut g = Goals::default();
        for (t, w) in [(1, 1.0), (2, 3.0), (3, 2.0), (4, 0.5)] {
            assert!(g.push(goal(t, w)));
        }
        assert!(!g.push(goal(5, 0.4)), "no room for a lighter one");
        assert!(g.push(goal(6, 5.0)));
        assert!(!g.push(goal(6, 6.0)), "the same goal");
        assert_eq!(g.all().iter().map(|x| x.target).collect::<Vec<_>>(), [6, 2, 3, 1]);
    }

    /// The bands of the dump's table: an enemy is whoever is liked less than -33.
    #[test]
    fn an_enemy_is_below_minus_33() {
        assert_eq!([-100.0, -34.0, -32.0, 0.0, 34.0, 100.0].map(|r| relation_flags(r) & MAY_ATTACK != 0), [true, true, false, false, false, false]);
    }
}

/// The exe's own bytes against the mind's small functions (`tests/fn_vectors/*.vec`, made by `mercs2_probe fn-vectors`).
#[cfg(test)]
mod fn_vectors {
    use super::*;
    use crate::fn_vectors_support::{goal_at, load, returned, same_goal, word};

    /// `0x569390(flag)` on the agent: the goals' flag `+0x1E6` and the orders' `+0x718` (with the orders' count `+0x710`).
    /// The exe's argument is 0 for the orders' plan (`ordered`). The orders' flag is raised for a list with something in it,
    /// and an empty list leaves it as it was.
    #[test]
    fn fn_00569390_mark_changed() {
        let v = load(include_str!("../tests/fn_vectors/00569390.vec"), "0x00569390");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (57, 0));
        let mut kept = 0;
        for c in ok {
            let b = &c.inputs[0];
            let mut m = Mind::default();
            m.goals.changed = b[0x1E6] != 0;
            m.orders.changed = b[0x718] != 0;
            let n = word(b, 0x710) as i32;
            // `mark_changed` reads only whether the list is empty, so one order stands for any count above 0. The rows
            // hold counts up to 0x7FFFFFFF: a list of that many orders is 128 GiB, and took the machine down.
            m.orders.list = if n > 0 { vec![(1, Goal::of(kind::MOVE, 1))] } else { Vec::new() };
            // the exe compares the argument's low byte
            let ordered = c.input_u32(1) as u8 == 0;
            m.mark_changed(ordered);
            let out = &c.outputs[0];
            // the exe's flags are bytes (one it leaves keeps any value), the port's are bools
            assert_eq!((m.goals.changed, m.orders.changed), (out[0x1E6] != 0, out[0x718] != 0), "case {} flag {}", c.index, !ordered);
            kept += usize::from(!ordered && n <= 0 && b[0x718] != 0);
        }
        assert!(kept > 0, "no row where an empty list keeps a raised flag");
    }

    /// `0x567C60(handle)` on the orders list (`eax` = the list at agent `+0x290`, `edx` = the handle): the order with that
    /// handle goes and the ones after it shift down; `+0x718` (the orders' flag, list `+0x488`) is raised when the first
    /// order went and one is left. Handle 0 takes the exe's clear path through two SecuROM stubs whose bodies are native in
    /// the dumps (`0x567B70`, `0x5A0870`). `al` is the answer; the rest of `eax` is the list's address. Not covered: the pool
    /// writes and the free through `0x5A0870` (the pool is outside the block; the test compares the block only).
    #[test]
    fn fn_00567c60_order_remove_no_pool() {
        let v = load(include_str!("../tests/fn_vectors/00567c60.vec"), "0x00567c60");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (24, 0));
        let (mut raised, mut kept, mut cleared) = (0, 0, 0);
        for c in ok {
            let b = &c.inputs[0];
            let n = word(b, 0x480) as usize;
            assert!(n <= ORDER_CAP, "case {} count {n}", c.index);
            let hs: Vec<u32> = (0..n).map(|j| word(b, 0x48 * j)).collect();
            assert!((0..n).all(|j| word(b, 0x48 * j + 0x24) >> 16 == 0), "case {} path bits of an order", c.index);
            let mut orders = Orders { list: Vec::new(), given: word(b, 0x484), changed: b[0x488] != 0 };
            for j in 0..n {
                orders.list.push((word(b, 0x48 * j), goal_at(b, 0x48 * j + 4)));
            }
            let handle = c.input_u32(1);
            let exe_found = c.output_u32(0) as u8 != 0;
            let flag_before = orders.changed;
            let got = orders.remove(handle);
            assert_eq!(got, exe_found, "case {} handle {handle}: the answer", c.index);
            let out = &c.outputs[1];
            assert_eq!(word(out, 0x480) as usize, orders.list.len(), "case {} count", c.index);
            assert_eq!(word(out, 0x484), orders.given, "case {} given", c.index);
            assert_eq!(out[0x488] != 0, orders.changed, "case {} +0x718", c.index);
            assert!((0..orders.list.len()).all(|j| word(out, 0x48 * j + 0x24) >> 16 == 0), "case {} path bits out", c.index);
            // the exe's move: the entries that stay are copied whole (0x48 bytes), in order, the removed one's place closed
            let kept_from: Vec<usize> = match (handle, hs.iter().position(|&h| h == handle)) {
                (0, _) => Vec::new(),
                (_, Some(p)) => (0..n).filter(|&j| j != p).collect(),
                (_, None) => (0..n).collect(),
            };
            assert_eq!(kept_from.len(), orders.list.len(), "case {} kept", c.index);
            for (j, &src) in kept_from.iter().enumerate() {
                assert_eq!(out[0x48 * j..0x48 * j + 0x48], b[0x48 * src..0x48 * src + 0x48], "case {} order {j} bytes", c.index);
            }
            for (j, (h, g)) in orders.list.iter().enumerate() {
                assert_eq!(word(out, 0x48 * j), *h, "case {} order {j} handle", c.index);
                assert!(same_goal(&goal_at(out, 0x48 * j + 4), g), "case {} order {j} goal", c.index);
            }
            if handle == 0 {
                cleared += usize::from(orders.list.is_empty());
            } else if flag_before != orders.changed {
                raised += 1;
            } else if n > 0 && exe_found {
                kept += 1;
            }
        }
        assert!(raised > 0 && kept > 0 && cleared > 0, "raised {raised} kept {kept} cleared {cleared}");
    }

    /// `0x5682B0(goal, flag)` on the goal list (`eax` = the list, the goal and the flag on the stack, `RET 8`): the replace of
    /// a goal it matches, the sort after it, and the refusal of a goal that weighs less than a full list. The insert is not
    /// among the rows: its shift (`0x5681C0`) calls the CRT memset. Not compared: `+0x1E8` (the sort's accumulator, not in
    /// `Goal`), the timer list at `+0x1E0` (0 in every row, so its tick does nothing), and the per-kind object at
    /// `+0x1EC + kind*4` (0 in every row, so the flag does nothing).
    #[test]
    fn fn_005682b0_goal_push_replace_refuse_only() {
        let v = load(include_str!("../tests/fn_vectors/005682b0.vec"), "0x005682b0");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (7, 0));
        let (mut replaced, mut raised) = (0, 0);
        for c in ok {
            let b = &c.inputs[0];
            let n = u16::from_le_bytes([b[0x1E4], b[0x1E5]]) as usize;
            assert!(n <= GOAL_CAP, "case {} count {n}", c.index);
            assert!((0..n).all(|j| word(b, 0x38 * j + 0x20) >> 16 == 0), "case {} path bits of a goal", c.index);
            let list: Vec<Goal> = (0..n).map(|j| goal_at(b, 0x38 * j)).collect();
            let mut goals = Goals { list, changed: b[0x1E6] != 0, ..Goals::default() };
            let flag_before = goals.changed;
            let new = goal_at(&c.inputs[1], 0);
            let answer = goals.push(new);
            assert_eq!(answer, c.output_u32(0) as u8 != 0, "case {} the answer", c.index);
            let out = &c.outputs[1];
            let m = u16::from_le_bytes([out[0x1E4], out[0x1E5]]) as usize;
            assert_eq!(m, goals.all().len(), "case {} count", c.index);
            assert_eq!(out[0x1E6] != 0, goals.changed, "case {} +0x1E6", c.index);
            for (j, g) in goals.all().iter().enumerate() {
                assert!(same_goal(&goal_at(out, 0x38 * j), g), "case {} entry {j}", c.index);
            }
            if goals.changed && !flag_before {
                raised += 1;
            }
            if out[..0x38 * n] != b[..0x38 * n] {
                replaced += 1;
            }
        }
        assert!(raised > 0 && replaced > 0, "raised {raised} replaced {replaced}");
    }

    /// `0x568640(list, dt)` on the goal list (stdcall, `RET 8`): the bubble sort by weight, heaviest first, with the first
    /// entry kept against the next by a 1.05 margin. Every row has `dt` 0, so the fade is skipped (`[0xB9B690]` is 0.0 in the
    /// dump). Not compared: `+0x1E8` (the accumulator, not in `Goal`), and the timer list at `+0x1E0` (0 in every row, so its
    /// tick does nothing).
    #[test]
    fn fn_00568640_goal_sort_dt0() {
        let v = load(include_str!("../tests/fn_vectors/00568640.vec"), "0x00568640");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (7, 0));
        let mut swapped = 0;
        for c in ok {
            let b = &c.inputs[0];
            let n = u16::from_le_bytes([b[0x1E4], b[0x1E5]]) as usize;
            assert!(n <= GOAL_CAP, "case {} count {n}", c.index);
            assert!((0..n).all(|j| word(b, 0x38 * j + 0x20) >> 16 == 0), "case {} path bits of a goal", c.index);
            let list: Vec<Goal> = (0..n).map(|j| goal_at(b, 0x38 * j)).collect();
            let before = list.clone();
            let mut goals = Goals { list, changed: b[0x1E6] != 0, ..Goals::default() };
            goals.sort();
            let out = &c.outputs[0];
            let m = u16::from_le_bytes([out[0x1E4], out[0x1E5]]) as usize;
            assert_eq!(m, goals.all().len(), "case {} count", c.index);
            assert_eq!(out[0x1E6] != 0, goals.changed, "case {} +0x1E6", c.index);
            for (j, g) in goals.all().iter().enumerate() {
                assert!(same_goal(&goal_at(out, 0x38 * j), g), "case {} entry {j}", c.index);
            }
            if goals.all().iter().zip(&before).any(|(a, b)| a != b) {
                swapped += 1;
            }
        }
        assert!(swapped > 0, "no row swapped entries");
    }
}

/// The exe's own bytes against the functions the infill lane `i1_ai_mind` ported (`tests/fn_vectors/*.vec`).
#[cfg(test)]
mod fn_vectors_i1_ai_mind {
    use super::*;
    use crate::fn_vectors_support::{load, returned, same_f32, word};

    /// The timer list of a captured block: the count at `+0x100`, entries of 0x10 bytes.
    fn timers_of(b: &[u8]) -> Vec<GoalTimer> {
        (0..word(b, 0x100) as usize)
            .map(|i| GoalTimer {
                kind: word(b, 0x10 * i),
                target: word(b, 0x10 * i + 4),
                running: b[0x10 * i + 8] != 0,
                remaining: f32::from_bits(word(b, 0x10 * i + 0xC)),
            })
            .collect()
    }

    /// The port's timers against the captured block `out`: the count, and every entry in it. The flag is compared as the
    /// low byte, the only byte the exe reads (the new entry of `0x567F00` keeps stack bytes in the other three).
    fn assert_timers(out: &[u8], port: &[GoalTimer], what: &str) {
        assert_eq!(word(out, 0x100) as usize, port.len(), "{what}: count");
        for (i, t) in port.iter().enumerate() {
            assert_eq!(word(out, 0x10 * i), t.kind, "{what}: entry {i} kind");
            assert_eq!(word(out, 0x10 * i + 4), t.target, "{what}: entry {i} target");
            assert_eq!(out[0x10 * i + 8] != 0, t.running, "{what}: entry {i} flag");
            assert!(same_f32(word(out, 0x10 * i + 0xC), t.remaining), "{what}: entry {i} seconds {:#x} against {:#x}", word(out, 0x10 * i + 0xC), t.remaining.to_bits());
        }
    }

    fn goal_of(b: &[u8]) -> (u32, u32, bool) {
        (word(b, 0), word(b, 4), b[0x34] != 0)
    }

    /// `0x567F80(list, dt)`: every timer loses `dt` seconds and one below 0 goes, the one that moves up into its place not
    /// looked at in the call. The rows cover an empty list, a full one, a removal with entries after it and as the last
    /// entry, two removals in a row, exactly 0 left, and a NaN.
    #[test]
    fn fn_00567f80_timer_tick() {
        let v = load(include_str!("../tests/fn_vectors/00567f80.vec"), "0x00567f80");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (479, 0));
        let (mut removed, mut kept_after, mut empty, mut nan) = (0, 0, 0, 0);
        for c in ok {
            let b = &c.inputs[0];
            let mut g = Goals { timers: timers_of(b), ..Goals::default() };
            let before = g.timers.len();
            g.tick_timers(c.input_f32(1));
            assert_timers(&c.outputs[0], &g.timers, &format!("case {}", c.index));
            removed += usize::from(g.timers.len() < before);
            kept_after += usize::from(g.timers.len() < before && g.timers.len() > 1);
            empty += usize::from(before == 0);
            nan += usize::from(g.timers.iter().any(|t| t.remaining.is_nan()));
        }
        assert!(removed > 0 && kept_after > 0 && empty > 0 && nan > 0, "removed {removed} with others {kept_after} empty {empty} nan {nan}");
    }

    /// `0x567E60(list, goal, renew)`: whether the list holds the goal (the same kind and target, both running, or the
    /// same kind of an investigation or a scan), and with `renew` the found entry's seconds set to 10.0. The exe reads the
    /// low byte of `renew`.
    #[test]
    fn fn_00567e60_timer_find() {
        let v = load(include_str!("../tests/fn_vectors/00567e60.vec"), "0x00567e60");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (325, 0));
        let (mut hits, mut renewed, mut misses, mut by_running, mut by_kind) = (0, 0, 0, 0, 0);
        for c in ok {
            let mut g = Goals { timers: timers_of(&c.inputs[0]), ..Goals::default() };
            let goal = goal_of(&c.inputs[1]);
            let renew = c.input_u32(2) as u8 != 0;
            let before = g.timers.clone();
            let found = g.find_timer(goal, renew);
            assert_eq!(found, c.output_u32(0) as u8 != 0, "case {}: the answer", c.index);
            assert_timers(&c.outputs[1], &g.timers, &format!("case {}", c.index));
            hits += usize::from(found);
            misses += usize::from(!found);
            renewed += usize::from(found && g.timers != before);
            by_running += usize::from(found && goal.2 && before.iter().any(|t| t.running));
            by_kind += usize::from(found && matches!(goal.0, kind::INVESTIGATE | kind::SCAN));
        }
        assert!(hits > 0 && misses > 0 && renewed > 0 && by_running > 0 && by_kind > 0, "{hits} {misses} {renewed} {by_running} {by_kind}");
    }

    /// `0x568000(list)` (`edi`): the place of the timer with the fewest seconds, the first of equals, 0 for none; a NaN
    /// never replaces the best and is never replaced.
    #[test]
    fn fn_00568000_lightest_timer() {
        let v = load(include_str!("../tests/fn_vectors/00568000.vec"), "0x00568000");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (656, 0));
        let (mut late, mut nan) = (0, 0);
        for c in ok {
            let g = Goals { timers: timers_of(&c.inputs[0]), ..Goals::default() };
            assert_eq!(g.lightest_timer() as u32, c.output_u32(0), "case {}", c.index);
            late += usize::from(g.lightest_timer() >= 4);
            nan += usize::from(g.timers.iter().any(|t| t.remaining.is_nan()));
        }
        assert!(late > 0 && nan > 0, "late {late} nan {nan}");
    }

    /// `0x569370(agent)` (`esi`): the record of the goal that rules, the first order's (`agent + 0x294`) when the orders
    /// rule, else the first goal's (`agent + 0`). Every row has a goal: with none the exe compares with a float outside the
    /// stack. The self-pointer at `+0x718` of the input is the agent's address (the harness cannot capture `esi`).
    #[test]
    fn fn_00569370_goal_that_rules() {
        let v = load(include_str!("../tests/fn_vectors/00569370.vec"), "0x00569370");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (154, 0));
        let (mut by_order, mut by_goal, mut nan) = (0, 0, 0);
        for c in ok {
            let b = &c.inputs[0];
            let goals = u16::from_le_bytes([b[0x1E4], b[0x1E5]]) as usize;
            let orders = word(b, 0x710) as usize;
            assert!(goals <= GOAL_CAP && orders <= ORDER_CAP, "case {}: {goals} goals, {orders} orders", c.index);
            let mut m = Mind::default();
            m.goals.list = (0..goals).map(|i| Goal { weight: if i == 0 { f32::from_bits(word(b, 8)) } else { 0.0 }, ..Goal::of(kind::IDLE, i as u32) }).collect();
            m.orders.list = (0..orders).map(|i| (i as u32 + 1, Goal { weight: if i == 0 { f32::from_bits(word(b, 0x29C)) } else { 0.0 }, ..Goal::of(kind::MOVE, i as u32) })).collect();
            let at = c.output_u32(0).wrapping_sub(word(b, 0x718));
            let by_orders = match m.goal() {
                Some(g) if m.orders.first().is_some_and(|o| std::ptr::eq(o, g)) => true,
                Some(g) if m.goals.first().is_some_and(|f| std::ptr::eq(f, g)) => false,
                other => panic!("case {}: the goal that rules is neither the first order nor the first goal: {other:?}", c.index),
            };
            assert_eq!(at, if by_orders { 0x294 } else { 0 }, "case {}: the record the exe answers", c.index);
            by_order += usize::from(by_orders);
            by_goal += usize::from(!by_orders && orders > 0);
            nan += usize::from(f32::from_bits(word(b, 8)).is_nan() || f32::from_bits(word(b, 0x29C)).is_nan());
        }
        assert!(by_order > 0 && by_goal > 0 && nan > 0, "orders {by_order} goals-with-orders {by_goal} nan {nan}");
    }

    /// `0x568890(list)` (`ecx`): the first goal's weight, bit for bit. Every row has a goal; with none the exe answers a float
    /// from outside the stack and the port answers `None`.
    #[test]
    fn fn_00568890_first_weight_with_a_goal() {
        let v = load(include_str!("../tests/fn_vectors/00568890.vec"), "0x00568890");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (93, 0));
        for c in ok {
            let b = &c.inputs[0];
            let n = u16::from_le_bytes([b[0x1E4], b[0x1E5]]) as usize;
            let list = (0..n).map(|i| Goal { weight: f32::from_bits(word(b, 0x38 * i + 8)), ..Goal::of(kind::IDLE, i as u32) }).collect();
            let g = Goals { list, ..Goals::default() };
            assert!(g.first_weight().is_some_and(|w| w.to_bits() == c.output_u32(0)), "case {}", c.index);
        }
        assert_eq!(Goals::default().first_weight(), None);
    }

    /// `0x551220()`: the turret idle's wait, one draw of `[0xDFCBAC]` (stepped twice) times 20.0 plus 10.0, and the state after.
    #[test]
    fn fn_00551220_turret_idle_wait() {
        let v = load(include_str!("../tests/fn_vectors/00551220.vec"), "0x00551220");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (302, 0));
        for c in ok {
            let mut world = super::tests::field();
            world.lcg = Some(mercs2_core::random::Lcg::new(word(&c.inputs[0], 0)));
            let wait = turret_idle_wait(&mut world);
            assert!(same_f32(c.output_u32(0), wait), "case {}: {:#x} against {:#x}", c.index, c.output_u32(0), wait.to_bits());
            assert_eq!(world.lcg.map(|l| l.state), Some(word(&c.outputs[1], 0)), "case {} [0xDFCBAC]", c.index);
        }
    }

    /// `0x5578A0(inner)` (`edx`) -> `eax`: the eye point, the position with 0.6 or 1.3 added to the height by the stance.
    #[test]
    fn fn_005578a0_eye_point() {
        let v = load(include_str!("../tests/fn_vectors/005578a0.vec"), "0x005578a0");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (265, 0));
        for c in ok {
            let b = &c.inputs[0];
            let p = Vec3::new(f32::from_bits(word(b, 0x280)), f32::from_bits(word(b, 0x284)), f32::from_bits(word(b, 0x288)));
            let e = eye_point(word(b, 0x14), p);
            for (i, f) in [e.x, e.y, e.z].into_iter().enumerate() {
                assert!(same_f32(word(&c.outputs[0], 4 * i), f), "case {} lane {i}", c.index);
            }
        }
    }

    /// `0x573340(agent)` (`ecx`) -> `xmm0`: the scale from the level and mode.
    #[test]
    fn fn_00573340_level_scale() {
        let v = load(include_str!("../tests/fn_vectors/00573340.vec"), "0x00573340");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (45, 0));
        for c in ok {
            let b = &c.inputs[0];
            let s = level_scale(word(b, 0xC38), b[0xC6C]);
            assert!(same_f32(c.output_u32(0), s), "case {}: {:#x} against {:#x}", c.index, c.output_u32(0), s.to_bits());
        }
    }

    /// `0x567F00(list, goal)` (`eax`, `esi`): a goal noted as finished renews the timer that is the same, or goes in at
    /// the end, or takes the place of the lightest when there are 16.
    #[test]
    fn fn_00567f00_timer_note() {
        let v = load(include_str!("../tests/fn_vectors/00567f00.vec"), "0x00567f00");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (410, 0));
        let (mut renewed, mut appended, mut replaced) = (0, 0, 0);
        for c in ok {
            let mut g = Goals { timers: timers_of(&c.inputs[0]), ..Goals::default() };
            let (k, t, running) = goal_of(&c.inputs[1]);
            let before = g.timers.clone();
            g.note_finished(&Goal { running, ..Goal::of(k, t) });
            assert_timers(&c.outputs[0], &g.timers, &format!("case {}", c.index));
            if g.timers.len() > before.len() {
                appended += 1;
            } else if before.len() == TIMER_CAP && g.timers.iter().zip(&before).any(|(a, b)| a.kind != b.kind || a.target != b.target) {
                replaced += 1;
            } else if g.timers != before {
                renewed += 1;
            }
        }
        assert!(renewed > 0 && appended > 0 && replaced > 0, "renewed {renewed} appended {appended} replaced {replaced}");
    }
}

/// The exe's own bytes against the functions the follow-on job `i1_mind_b` ported (`tests/fn_vectors/*.vec`).
#[cfg(test)]
mod fn_vectors_i1_mind_b {
    use super::tests::{field, soldier, UNPORTED};
    use super::*;
    use crate::fn_vectors_support::{goal_at, load, returned, same_goal, word};
    use crate::place::stance;

    fn f(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    fn v3(b: &[u8], off: usize) -> Vec3 {
        Vec3::new(f(b, off), f(b, off + 4), f(b, off + 8))
    }

    fn put_w(b: &mut [u8], off: usize, w: u32) {
        b[off..off + 4].copy_from_slice(&w.to_le_bytes());
    }

    fn put_f(b: &mut [u8], off: usize, x: f32) {
        put_w(b, off, x.to_bits());
    }

    fn put_v(b: &mut [u8], off: usize, v: Vec3) {
        put_f(b, off, v.x);
        put_f(b, off + 4, v.y);
        put_f(b, off + 8, v.z);
    }

    /// The record of 0xF0 bytes as the port's [`Known`] carries it, every field at the exe's offset.
    fn get(b: &[u8]) -> Known {
        Known {
            flags: word(b, 0),
            flags2: word(b, 4),
            pos: v3(b, 8),
            thinks: word(b, 0x14),
            block_18: [word(b, 0x18), word(b, 0x1C), word(b, 0x20), word(b, 0x24)],
            velocity: v3(b, 0x28),
            amount: f(b, 0x34),
            blamed: word(b, 0x38),
            word_3c: f(b, 0x3C),
            guid: word(b, 0x40),
            owner: word(b, 0x44),
            source: word(b, 0x48),
            flags_4c: word(b, 0x4C),
            facing: v3(b, 0x50),
            distance: f(b, 0x5C),
            flat: f(b, 0x60),
            sensed: f(b, 0x64),
            clearness: f(b, 0x68),
            seen_at: v3(b, 0x80),
            unseen: f(b, 0x8C),
            memory_left: f(b, 0x90),
            memory: f(b, 0x94),
            at_98: f(b, 0x98),
            at_9c: f(b, 0x9C),
            relation: f(b, 0xA0),
            at_a4: f(b, 0xA4),
            at_ac: f(b, 0xAC),
            at_b0: word(b, 0xB0),
            at_b4: f(b, 0xB4),
            at_b8: f(b, 0xB8),
            at_bc: f(b, 0xBC),
            at_c0: f(b, 0xC0),
            threat: f(b, 0xC4),
            at_c8: f(b, 0xC8),
            at_cc: f(b, 0xCC),
            at_d0: f(b, 0xD0),
            at_d4: f(b, 0xD4),
            at_e4: f(b, 0xE4),
            flags_e8: word(b, 0xE8),
            ..Known::default()
        }
    }

    /// The same, written back: every byte `get` reads, the others untouched.
    fn put(b: &mut [u8], k: &Known) {
        put_w(b, 0, k.flags);
        put_w(b, 4, k.flags2);
        put_v(b, 8, k.pos);
        put_w(b, 0x14, k.thinks);
        for (i, w) in k.block_18.iter().enumerate() {
            put_w(b, 0x18 + 4 * i, *w);
        }
        put_v(b, 0x28, k.velocity);
        put_f(b, 0x34, k.amount);
        put_w(b, 0x38, k.blamed);
        put_f(b, 0x3C, k.word_3c);
        put_w(b, 0x40, k.guid);
        put_w(b, 0x44, k.owner);
        put_w(b, 0x48, k.source);
        put_w(b, 0x4C, k.flags_4c);
        put_v(b, 0x50, k.facing);
        put_f(b, 0x5C, k.distance);
        put_f(b, 0x60, k.flat);
        put_f(b, 0x64, k.sensed);
        put_f(b, 0x68, k.clearness);
        put_v(b, 0x80, k.seen_at);
        put_f(b, 0x8C, k.unseen);
        put_f(b, 0x90, k.memory_left);
        put_f(b, 0x94, k.memory);
        put_f(b, 0x98, k.at_98);
        put_f(b, 0x9C, k.at_9c);
        put_f(b, 0xA0, k.relation);
        put_f(b, 0xA4, k.at_a4);
        put_f(b, 0xAC, k.at_ac);
        put_w(b, 0xB0, k.at_b0);
        put_f(b, 0xB4, k.at_b4);
        put_f(b, 0xB8, k.at_b8);
        put_f(b, 0xBC, k.at_bc);
        put_f(b, 0xC0, k.at_c0);
        put_f(b, 0xC4, k.threat);
        put_f(b, 0xC8, k.at_c8);
        put_f(b, 0xCC, k.at_cc);
        put_f(b, 0xD0, k.at_d0);
        put_f(b, 0xD4, k.at_d4);
        put_f(b, 0xE4, k.at_e4);
        put_w(b, 0xE8, k.flags_e8);
    }

    /// The first byte at which two buffers differ.
    fn differs(a: &[u8], b: &[u8]) -> Option<usize> {
        a.iter().zip(b).position(|(x, y)| x != y)
    }

    /// Runs `apply` on the record the exe was given (the destination, `inputs[0]`, and the source, `inputs[1]`, when there is one)
    /// and compares every byte of the record with the exe's. Returns the number of rows.
    fn known_rows(text: &str, function: &str, rows: usize, apply: impl Fn(&mut Known, &Known), mut seen: impl FnMut(&Known, &Known)) {
        let v = load(text, function);
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (rows, 0));
        for c in ok {
            let mut bytes = c.inputs[0].clone();
            let mut k = get(&bytes);
            let src = c.inputs.get(1).map_or_else(Known::default, |s| get(s));
            seen(&k, &src);
            apply(&mut k, &src);
            put(&mut bytes, &k);
            assert_eq!(differs(&bytes, &c.outputs[0]), None, "case {}: the record differs at the byte given", c.index);
        }
    }

    /// `0x56DE80(dst = eax, src = ecx)`: every byte of the destination.
    #[test]
    fn fn_0056de80_known_copy() {
        let (mut above, mut below) = (0, 0);
        known_rows(include_str!("../tests/fn_vectors/0056de80.vec"), "0x0056de80", 404, Known::copy_assign, |d, s| {
            above += usize::from(d.thinks > s.thinks);
            below += usize::from(d.thinks < s.thinks);
        });
        assert!(above > 0 && below > 0, "above {above} below {below}");
    }

    /// `0x56E460(dst = eax, src = ecx)`: every byte of the destination.
    #[test]
    fn fn_0056e460_known_renew() {
        known_rows(include_str!("../tests/fn_vectors/0056e460.vec"), "0x0056e460", 304, Known::renew_from, |_, _| {});
    }

    /// `0x56E050(entry = eax)`: every byte of the record, with the flags' bit 0 set and clear.
    #[test]
    fn fn_0056e050_known_reset() {
        let (mut short, mut long) = (0, 0);
        known_rows(include_str!("../tests/fn_vectors/0056e050.vec"), "0x0056e050", 302, |k, _| k.reset(), |d, _| {
            short += usize::from(d.flags & 1 != 0);
            long += usize::from(d.flags & 1 == 0);
        });
        assert!(short > 0 && long > 0, "short {short} long {long}");
    }

    fn slots_of(b: &[u8]) -> SenseSlots {
        let mut s = SenseSlots { peak: f(b, 0xA0), ..SenseSlots::default() };
        for (i, slot) in s.slots.iter_mut().enumerate() {
            *slot = SenseSlot { direction: v3(b, 0x14 * i), level: f(b, 0x14 * i + 0xC), set: b[0x14 * i + 0x10] };
        }
        s
    }

    fn slots_into(b: &mut [u8], s: &SenseSlots) {
        put_f(b, 0xA0, s.peak);
        for (i, slot) in s.slots.iter().enumerate() {
            put_v(b, 0x14 * i, slot.direction);
            put_f(b, 0x14 * i + 0xC, slot.level);
            b[0x14 * i + 0x10] = slot.set;
        }
    }

    /// `0x572F10(dst = eax, src = ecx)`: eight slots and the float at `+0xA0`; the three bytes after each slot's byte stay.
    #[test]
    fn fn_00572f10_sense_copy() {
        let v = load(include_str!("../tests/fn_vectors/00572f10.vec"), "0x00572f10");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (204, 0));
        let mut padding_differs = 0;
        for c in ok {
            let (mut bytes, src) = (c.inputs[0].clone(), &c.inputs[1]);
            padding_differs += usize::from((0..8).any(|i| bytes[0x14 * i + 0x11..0x14 * i + 0x14] != src[0x14 * i + 0x11..0x14 * i + 0x14]));
            let mut s = slots_of(&bytes);
            s.copy_from(&slots_of(src));
            slots_into(&mut bytes, &s);
            assert_eq!(differs(&bytes, &c.outputs[0]), None, "case {}", c.index);
        }
        assert!(padding_differs > 0, "no row had padding that differs");
    }

    fn goals_of(b: &[u8]) -> Goals {
        let n = u16::from_le_bytes([b[0x1E4], b[0x1E5]]) as usize;
        Goals { list: (0..n).map(|i| goal_at(b, 0x38 * i)).collect(), ..Goals::default() }
    }

    /// The port's list against the exe's block: the count, and every goal in it in the fields the port maps, with its mark.
    fn assert_goals(out: &[u8], g: &Goals, what: &str) {
        assert_eq!(u16::from_le_bytes([out[0x1E4], out[0x1E5]]) as usize, g.list.len(), "{what}: count");
        for (i, goal) in g.list.iter().enumerate() {
            assert!(same_goal(goal, &goal_at(out, 0x38 * i)), "{what}: goal {i}");
            assert_eq!(goal.marked, out[0x38 * i + 0x35] != 0, "{what}: mark of goal {i}");
        }
    }

    /// `0x568580(list)` (`ecx`): the first goal with the mark goes; the flag stays as it was.
    #[test]
    fn fn_00568580_remove_marked() {
        let v = load(include_str!("../tests/fn_vectors/00568580.vec"), "0x00568580");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (161, 0));
        let (mut removed, mut kept) = (0, 0);
        for c in ok {
            let mut g = goals_of(&c.inputs[0]);
            let went = g.remove_marked();
            assert_goals(&c.outputs[0], &g, &format!("case {}", c.index));
            assert!(!g.changed && c.outputs[0][0x1E6] == c.inputs[0][0x1E6], "case {}: the flag", c.index);
            assert_eq!(went, word(&c.inputs[0], 0x1E4) as u16 != word(&c.outputs[0], 0x1E4) as u16, "case {}: the answer", c.index);
            removed += usize::from(went);
            kept += usize::from(!went);
        }
        assert!(removed > 0 && kept > 0, "removed {removed} kept {kept}");
    }

    /// `0x5689E0(list, i)` (`esi`, `edi`) with `i` from 1: goal `i` goes when it is below the count, the ones after it move up
    /// and the vacated record is cleared; with `i` at or past the count only a record outside the list is cleared. (With `i`
    /// 0 the exe jumps through a virtual-machine stub: [`edi_0_is_a_stub`].)
    #[test]
    fn fn_005689e0_remove_at() {
        let v = load(include_str!("../tests/fn_vectors/005689e0.vec"), "0x005689e0");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (166, 0));
        let (mut inside, mut outside) = (0, 0);
        for c in ok {
            let mut g = goals_of(&c.inputs[0]);
            let (count, at) = (g.list.len(), c.input_u32(1) as usize);
            UNPORTED.with(|log| log.borrow_mut().clear());
            g.remove_at(at, &mut field());
            assert_goals(&c.outputs[0], &g, &format!("case {}", c.index));
            assert!(UNPORTED.with(|log| log.borrow().is_empty()), "case {}: nothing is unported with i >= 1", c.index);
            if at < count {
                inside += 1;
                assert!(c.outputs[0][0x38 * (count - 1)..0x38 * count].iter().all(|b| *b == 0), "case {}: the vacated record", c.index);
            } else {
                outside += 1;
                assert_eq!(g.list.len(), count, "case {}", c.index);
            }
            assert!(!g.changed && c.outputs[0][0x1E6] == c.inputs[0][0x1E6], "case {}: the flag", c.index);
        }
        assert!(inside > 0 && outside > 0, "inside {inside} outside {outside}");
    }

    /// `0x5689E0` with `edi` 0 jumps through `[0x244F7C8]` to a virtual-machine stub: the port changes nothing and logs it.
    #[test]
    fn edi_0_is_a_stub() {
        let mut g = Goals { list: vec![Goal::of(kind::MOVE, 5), Goal::of(kind::IDLE, 0)], ..Goals::default() };
        let before = g.list.clone();
        UNPORTED.with(|log| log.borrow_mut().clear());
        g.remove_at(0, &mut field());
        assert_eq!(g.list, before);
        assert_eq!(UNPORTED.with(|log| log.borrow().clone()), vec![0x56_89E0]);
    }

    /// `0x568FE0(flag)` / `0x569260`: a goal given up is noted as finished, one finished with the flag is not (read from the
    /// instructions: the call of `0x567F00` is on the path with the flag clear only); a lone idle goal stays.
    #[test]
    fn a_goal_finished_with_the_flag_is_not_noted() {
        let two = || Goals { list: vec![Goal::of(kind::MOVE, 5), Goal::of(kind::IDLE, 0)], ..Goals::default() };
        let mut done = two();
        done.pop(true);
        assert!(done.timers.is_empty() && done.list.len() == 1 && done.changed);
        let mut given_up = two();
        given_up.pop(false);
        assert_eq!(given_up.timers.iter().map(|t| (t.kind, t.target)).collect::<Vec<_>>(), vec![(kind::MOVE, 5)]);
        assert!(given_up.list.len() == 1 && given_up.changed);
        let mut lone = Goals { list: vec![Goal::of(kind::IDLE, 0)], ..Goals::default() };
        lone.pop(true);
        assert!(lone.timers.is_empty() && lone.list.len() == 1 && lone.changed);
    }

    /// `0x555A52`..`0x555A80` (inside `0x554E70`, not runnable by the harness; read from its instructions): the state hash goes
    /// through `CMP 0xC8886020 / JZ 1`, `CMP 0x403991E8 / JZ 1`, `CMP 0x614DB965 / JZ 2`, `CMP 0xFC8D859D / JZ 2`, else 0. Every
    /// other state a soldier has (upright, the two upright covers, cower, in a vehicle, the wildcard, 0) is 0.
    #[test]
    fn eye_stance_is_the_exes_four_compares() {
        for (state, bits) in [(0xC888_6020, 1), (0x4039_91E8, 1), (0x614D_B965, 2), (0xFC8D_859D, 2)] {
            assert_eq!(eye_stance(state), bits, "state {state:#x}");
        }
        for state in [stance::UPRIGHT, stance::COWER, stance::UPRIGHT_COVER_LEFT, stance::UPRIGHT_COVER_RIGHT, 0x5E2C_D838, 0x27DE_7135, 0x4BE8_214B, 0xE7B6_4876, 0] {
            assert_eq!(eye_stance(state), 0, "state {state:#x}");
        }
    }

    /// `0x568FE0(flag)` run on the exe (`00568fe0.yaml`; the spec pokes `XOR EAX,EAX; RET` over the SecuROM slot `0x54B370`, so
    /// the goal is not an order's): the goals, the flag byte `+0x1E6` and the timer list (`+0xE0`, count `+0x1E0`) of the port's
    /// `Goals::pop(done)` against the exe's block, for the flag clear and set. Not run: the orders path, and a count of 0 (the
    /// exe notes the bytes of record 0, the port has no value for them: nothing is noted).
    #[test]
    fn fn_00568fe0_pop_on_the_exe() {
        let v = load(include_str!("../tests/fn_vectors/00568fe0.vec"), "0x00568fe0");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (321, 0));
        let (mut noted, mut unnoted, mut renewed, mut lone, mut replaced) = (0, 0, 0, 0, 0);
        for c in ok {
            let b = &c.inputs[0];
            let done = c.input_u32(1) as u8 != 0;
            let timers: Vec<GoalTimer> = (0..word(b, 0x1E0) as usize)
                .map(|i| GoalTimer {
                    kind: word(b, 0xE0 + 0x10 * i),
                    target: word(b, 0xE0 + 0x10 * i + 4),
                    running: b[0xE0 + 0x10 * i + 8] != 0,
                    remaining: f(b, 0xE0 + 0x10 * i + 0xC),
                })
                .collect();
            let mut g = goals_of(b);
            g.timers = timers.clone();
            g.changed = b[0x1E6] != 0;
            g.pop(done);
            let out = &c.outputs[0];
            assert_goals(out, &g, &format!("case {}", c.index));
            assert_eq!(out[0x1E6] != 0, g.changed, "case {}: the flag byte", c.index);
            assert_eq!(word(out, 0x1E0) as usize, g.timers.len(), "case {}: timer count", c.index);
            for (i, t) in g.timers.iter().enumerate() {
                let at = 0xE0 + 0x10 * i;
                assert_eq!((word(out, at), word(out, at + 4), out[at + 8] != 0), (t.kind, t.target, t.running), "case {} timer {i}", c.index);
                assert!(crate::fn_vectors_support::same_f32(word(out, at + 0xC), t.remaining), "case {} timer {i} seconds", c.index);
            }
            if done {
                unnoted += 1;
                assert_eq!(word(out, 0x1E0), word(b, 0x1E0), "case {}: a goal finished with the flag is not noted", c.index);
            } else if g.timers.len() != timers.len() {
                noted += 1;
            } else if g.timers != timers {
                if timers.len() == TIMER_CAP { replaced += 1 } else { renewed += 1 }
            }
            lone += usize::from(word(b, 0x1E4) as u16 == 1 && word(b, 0) == kind::IDLE);
        }
        assert!(noted > 0 && unnoted > 0 && renewed > 0 && lone > 0 && replaced > 0, "noted {noted} unnoted {unnoted} renewed {renewed} lone {lone} replaced {replaced}");
    }

    /// `0x54CD80` looks from `0x5578A0`'s point: the exe's own eye points of the rows of `005578a0.vec` for the stance values 0
    /// (standing), 1 (crouched) and 2 (prone), the look the port gives for that body position and stance. The sight ray and
    /// `Own::eyes` keep the 1.3: the look is the only thing that moves. `0x401630`'s normalisation is the port's own here.
    #[test]
    fn the_look_starts_at_the_eye_the_exe_gives() {
        let v = load(include_str!("../tests/fn_vectors/005578a0.vec"), "0x005578a0");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (265, 0));
        let mut seen = [0; 3];
        for c in ok {
            let b = &c.inputs[0];
            let value = (((word(b, 0x14) << 11) as i32) >> 28) as usize;
            let pos = v3(b, 0x280);
            if value > 2 || !pos.to_array().iter().all(|x| x.abs() < 1.0e6) {
                continue;
            }
            let state = [stance::UPRIGHT, stance::CROUCHED, stance::PRONE][value];
            let eye = v3(&c.outputs[0], 0);
            let own = Own { pos, eyes: pos + Vec3::new(0.0, 1.3, 0.0), stance: state, ..soldier(false) };
            let target = Known { guid: 0x4000_0001, pos: Vec3::new(0.0, 1.0, 20.0), ..Known::default() };
            let (mut m, mut out) = (Mind::default(), Vec::new());
            m.fight(&own, &target, 1.0 / 60.0, &mut out, &mut field());
            let to = if m.place.looks() { m.aim.base(&target) } else { m.place.at };
            let looks: Vec<Vec3> = out.iter().filter_map(|c| if let Command::Look(l) = c { Some(*l) } else { None }).collect();
            let want = (to - eye).normalize_or_zero();
            assert_eq!(looks.len(), 1, "case {}", c.index);
            assert_eq!(looks[0].to_array().map(f32::to_bits), want.to_array().map(f32::to_bits), "case {} stance {value}", c.index);
            seen[value] += 1;
        }
        assert!(seen.iter().all(|n| *n > 0), "rows per stance {seen:?}");
    }

    /// `0x56AF60`: the words of the record the exe hands `0x4F10D0`, bit for bit, without the bytes it never writes (`+0x14`,
    /// `+0x18`, bits 1..7 of `+0x2D`, `+0x2E`, `+0x2F`). The exe's `0x4F10D0` is a stub of the spec's that copies the record.
    #[test]
    fn fn_0056af60_mind_event() {
        let v = load(include_str!("../tests/fn_vectors/0056af60.vec"), "0x0056af60");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (211, 0));
        let (mut flag_set, mut flag_clear) = (0, 0);
        for c in ok {
            let e = mind_event(c.input_u32(0), c.input_u32(1), [c.input_u32(3), c.input_u32(4), c.input_u32(5)], c.input_f32(2), [c.input_u32(6), c.input_u32(7)], c.input_u32(8));
            let o = &c.outputs[0];
            let words = [(0, e.first), (4, e.second), (8, e.args[0]), (0xC, e.args[1]), (0x10, e.args[2]), (0x1C, e.zero), (0x20, e.value.to_bits()), (0x24, e.more[0]), (0x28, e.more[1])];
            for (off, w) in words {
                assert_eq!(word(o, off), w, "case {} +{off:#x}", c.index);
            }
            assert_eq!(o[0x2C], e.zero_byte, "case {}", c.index);
            assert_eq!(o[0x2D] & 1 != 0, e.flag, "case {}", c.index);
            flag_set += usize::from(e.flag);
            flag_clear += usize::from(!e.flag);
        }
        assert!(flag_set > 0 && flag_clear > 0, "set {flag_set} clear {flag_clear}");
    }

    /// `0x56DC50`: the seven words the exe hands `0x520C70`, bit for bit (the spec's stub of `0x520C70` copies them).
    #[test]
    fn fn_0056dc50_aim_wait_record() {
        let v = load(include_str!("../tests/fn_vectors/0056dc50.vec"), "0x0056dc50");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (114, 0));
        for c in ok {
            let r = aim_wait_record(c.input_u32(0), c.input_u32(1));
            for (i, w) in r.iter().enumerate() {
                assert_eq!(word(&c.outputs[0], 4 * i), *w, "case {} word {i}", c.index);
            }
        }
    }
}

#[cfg(test)]
mod fn_vectors_r7_react {
    use super::tests::own;
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// The entries of the game's own two makers of entries: given the value of a row of `0x56E7D0` (`0x56EF8F` calls it
    /// for a new entry), they have in `+0xA0` and `+0xE4` what the row leaves there.
    #[test]
    fn fn_0056e7d0_a_new_entry_has_the_feeling() {
        let v = Vectors::parse(include_str!("../tests/fn_vectors/0056e7d0.vec")).expect("vectors parse");
        assert_eq!(v.header("function"), Some("0x0056e7d0"));
        let at = |line: &str, name: &str| {
            v.header(line).and_then(|l| l.split(',').position(|c| c.split(':').next() == Some(name) || c == name)).expect("named in the header")
        };
        let (entry, value, out) = (at("args", "k"), at("args", "value"), at("captures", "out:k"));
        let own = own();
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let relation = c.input_f32(value);
            let person = Person { guid: 0x201, pos: Vec3::new(0.0, 1.0, 5.0), velocity: Vec3::ZERO, facing: Vec3::NEG_Z, upright: true, relation, visibility: 90.0, audibility: 5.0, looked_at: true, in_view: true, dead: false };
            let mut seen = Mind::default();
            seen.notice(&own, &person, 1.0);
            let mut told = Mind::default();
            assert!(told.learn_of(&own, &[person], person.guid));
            for mind in [&seen, &told] {
                let k = mind.known()[0];
                let mut want = c.inputs[entry].clone();
                want[0xA0..0xA4].copy_from_slice(&k.relation.to_le_bytes());
                want[0xE4..0xE8].copy_from_slice(&k.at_e4.to_le_bytes());
                assert_eq!(c.outputs[out], want, "case {}", c.index);
            }
        }
    }
}
