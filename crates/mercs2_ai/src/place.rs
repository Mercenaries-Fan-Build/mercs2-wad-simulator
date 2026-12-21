//! Where and how a fighter stands: the states of the record at `inner + 0x130`, which the fights on foot tick after their
//! aim (`0x561490` with `0x5614A1`; HumanCombat `0x54CDEF`, HumanTakeCover `0x54D5E3`, HumanRadioIn `0x54DD54`). A state
//! says which place he wants to be at ([`Place::at`]), how fast he goes there, his posture, and whether he may fire.
//!
//! The exe keeps 18 states at `0xD17BF8` (stride 0x14: enter, leave, run, the id). Here: [`State::Choose`],
//! [`State::Stand`], [`State::Kneel`], [`State::Prone`], [`State::StepAside`] and the ones of a place behind something
//! ([`crate::cover`]): [`State::GoTo`] to [`State::Dive`], [`State::Lost`] and [`State::Popup`], and the throw of a grenade
//! ([`State::Throw`], [`crate::lob`]). Not here: the states 13 and 14 (ids 12 and 13), which only HumanTakeCover and
//! HumanRadioIn start.
//!
//! The x360 twins hold the same record in clear: `FUN_822C4BA8` (choose), `FUN_822C53F8` (stand), `FUN_822C6868` (kneel),
//! `FUN_822C6AA0` (prone), `FUN_822C7730` (the step aside), `FUN_822C57D8`, `FUN_822C5920`, `FUN_822C5C80`, `FUN_822C5E38`,
//! `FUN_822C6028`, `FUN_822C6208`, `FUN_822C6728` and `FUN_822C6398` (cover).

use mercs2_core::glam::Vec3;

use crate::cover::{self, Cover, Request, Way};
use crate::lob::{self, Lob};
use crate::mind::{Command, Known, MindWorld, Own};

/// The stances of the HumanStateMachine the mind asks about, by the hash of their names.
pub mod stance {
    pub const UPRIGHT: u32 = 0x12C0_7B18;
    pub const CROUCHED: u32 = 0xC888_6020;
    pub const PRONE: u32 = 0xFC8D_859D;
    pub const COWER: u32 = 0x1E5B_33F7;
    pub const CROUCH_COVER: u32 = 0x4039_91E8;
    pub const UPRIGHT_COVER_LEFT: u32 = 0xB983_2CE2;
    pub const UPRIGHT_COVER_RIGHT: u32 = 0x42C9_6259;
}

/// The events the mind posts to the HumanStateMachine (`0x423D10`), by the hash of their names. They are the ones the
/// player's mapper posts.
pub mod event {
    pub const STAND: u32 = 0xAB3B_572B;
    pub const CROUCH: u32 = 0xE861_BC73;
    pub const GO_PRONE: u32 = 0x5A86_B86B;
    pub const SIDESTEP_LEFT: u32 = 0x9424_7D15;
    pub const SIDESTEP_RIGHT: u32 = 0x0C69_7AF4;
    pub const EXIT_COVER_IN_PLACE: u32 = 0x3B81_1F2C;
    pub const EXIT_COVER: u32 = 0xE2BC_1DDE;
    /// AIGrabGrenade, which its `Complete` turns into AIThrowGrenade, and AIHoldGrenade between them when nobody lets go.
    pub const AI_GRAB_GRENADE: u32 = 0x5267_19DD;
    pub const AI_HOLD_GRENADE: u32 = 0x3F2B_1372;
    pub const AI_THROW_GRENADE: u32 = 0xDBBC_44E9;
    pub const SCAN_LEFT: u32 = 0x53AC_2C09;
    pub const SCAN_RIGHT: u32 = 0x3A05_4530;
    /// What he does when he has looked for someone and found nobody (`0x54E60B`); its name is not known.
    pub const SEEK_OVER: u32 = 0x16F1_77D2;
}

/// The actions a person is not disturbed in (`0x559C90` -> `0x592020`; the PC's one word in a data slot, `0x4809F990`, from
/// its twin `FUN_822C04A0`): the staggers, the dives, the ways into and out of cover.
const BUSY: [u32; 16] = [
    0x3B81_1F2C,
    0x3D37_E829,
    0x3EB6_2604,
    0x3F2B_1372,
    0x4809_F990,
    0x5267_19DD,
    0x5873_AF69,
    0x59C8_145D,
    0x658D_28E1,
    0x9BCB_D11C,
    0x9DFC_6A70,
    0xA20D_465B,
    0xA3C5_4951,
    0xD9CE_3342,
    0xDA88_2AB8,
    0xE2BC_1DDE,
];

/// `0x559C90`
pub fn busy(action: u32) -> bool {
    BUSY.contains(&action)
}

/// `0x561260`: the event that takes him out of a stance that is none to fight or walk in. Whether one was needed.
pub fn leave_cover(own: &Own, out: &mut Vec<Command>) -> bool {
    let event = match own.stance {
        stance::COWER => event::STAND,
        s if in_cover(s) => event::EXIT_COVER_IN_PLACE,
        _ => return false,
    };
    out.push(Command::Act(event));
    true
}

/// The weapon record's `+0x35` bit 0: a new magazine goes in. INFERRED from his action; the bit's writer is not read.
fn reloads(own: &Own) -> bool {
    matches!(own.action, crate::fight::RELOAD_IDLE | crate::fight::RELOAD_RUN)
}

/// `0x584F70`: he is in a stance of cover.
pub fn in_cover(stance: u32) -> bool {
    matches!(stance, stance::CROUCH_COVER | stance::UPRIGHT_COVER_LEFT | stance::UPRIGHT_COVER_RIGHT)
}

/// The states, with their ids in the exe's table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    /// 0: none.
    #[default]
    None,
    /// 1 (`0x55E850`, `0x55E8F0`, `0x55E920`): a moment's wait, then one of the next.
    Choose,
    /// 2 (`0x55EE20`, `0x55EE50`, `0x55EE80`): he stands where he sees his enemy, and goes after him when he does not.
    Stand,
    /// 3 (`0x55F070`, `0x55FCE0`, `0x55F0C0`): to his place behind something; he shoots on the way.
    GoTo,
    /// 4 (`0x55F120`, `0x55FCE0`, `0x55F150`): he is behind it.
    Behind,
    /// 5 (`0x55F390`, `0x55FCE0`, `0x55F3C0`): he steps out.
    StepOut,
    /// 6 (`0x55F480`, `0x55FCE0`, `0x55F4B0`): outside, for one burst.
    Outside,
    /// 7 (`0x55F5C0`, `0x55FCE0`, `0x55F5F0`): he steps back in.
    StepIn,
    /// 8 (`0x55F6B0`, `0x55F700`, `0x55F730`): he throws himself out of it, and has it no more.
    Dive,
    /// 9 (`0x55FCE0`, `0x55FCE0`, `0x55FAD0`): it is no cover any more.
    Lost,
    /// id 0x11 (`0x55F7C0`, `0x55F7F0`, `0x55F830`): he kneels behind it and gets up for each burst.
    Popup,
    /// 10 (`0x55FB20`, `0x55EE50`, `0x55FB60`): the same, on one knee.
    Kneel,
    /// 11 (`0x55FCB0`, `0x55FCE0`, `0x55FD10`): he lies down.
    Prone,
    /// id 14 (`0x560400`, `0x5604D0`, `0x560550`): he throws a grenade.
    Throw,
    /// 15 (`0x560880`, none, `0x5608B0`): a step to the side.
    StepAside,
}

/// The step aside (`+0xA4`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Side {
    /// 0
    #[default]
    Open,
    /// 1
    Left,
    /// 2
    Right,
}

/// How far [`State::Popup`] is (`+0xA4`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Up {
    /// 0: down, behind it.
    #[default]
    Down,
    /// 1: he is down, and waits.
    Waits,
    /// 2: up.
    Rises,
    /// 3: he is up, for one burst.
    Stands,
}

/// How far [`State::Throw`] is (`+0xA4`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Throwing {
    /// 0: out of cover first.
    #[default]
    Begins,
    /// 1: he reaches for it.
    Grabs,
    /// 2: he has it in his hand.
    Has,
    /// 3: he holds it until the throw.
    Holds,
    /// 4: it is thrown, or nothing came of it.
    Over,
}

/// The search for a place behind something (`+0x124` bit 4).
#[derive(Clone, Debug, Default, PartialEq)]
enum Search {
    #[default]
    None,
    /// Asked for: what [`Place::search`] answers until it is done.
    Asked(Box<Request>),
    /// Done, and what it found.
    Done(Option<Cover>),
}

/// The record at `inner + 0x130`.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    /// `+0x00`: where he wants to stand.
    pub at: Vec3,
    /// `+0x0C`: how fast he goes there, as a share of the stick.
    pub speed: f32,
    state: State,
    /// `+0x78`: the state after this one, [`State::None`] for the state's own choice.
    then: State,
    /// `+0x7C..+0x8C`: the state asked for, with its `then`.
    next: Option<(State, State)>,
    /// `+0x90`: 0 upright, 1 on one knee, 2 lying.
    posture: u32,
    /// `+0x94`: how long he is in the state.
    in_state: f32,
    /// `+0x98`: how long he has wanted to go to [`Self::at`] and has not moved; 0 when he is there or moves.
    pub away: f32,
    /// `+0x9C`: how long he has had a clear shot, or since the last thing the state did.
    held: f32,
    /// `+0xA0`: how long he has had none.
    blind: f32,
    /// `+0xB8`: the wait of [`State::Choose`].
    wait: f32,
    /// `+0xC0`: no step aside while this is not below 0.
    aside: f32,
    side: Side,
    /// `+0xBC`: the two ways are being looked at.
    asked: bool,
    /// `+0x124` bit 9: the step has begun.
    stepped: bool,
    /// `+0x124` bits 1 to 3, which every change of state sets.
    set: bool,
    /// `+0x124` bit 0, which every change of state sets: the trigger may go down.
    fires: bool,
    /// `+0x10..+0x5C`: the place behind something he has.
    cover: Option<Cover>,
    search: Search,
    /// `+0xB0`: no new search while this is above 0.
    search_wait: f32,
    /// `+0xAC`: until the place is looked at again.
    look: f32,
    /// `+0x124` bits 5 to 8: the event of the state has been taken.
    acted: bool,
    /// `+0x124` bit 14: his trigger has been down outside.
    fired: bool,
    up: Up,
    /// `+0xB4`: no grenade while this is not below 0.
    throw_wait: f32,
    /// `+0xC4..+0xE0`: the throw he is at.
    lob: Lob,
    throwing: Throwing,
    /// `+0xE4..+0x124`: places he does not take again, and for how long.
    given_up: [(Vec3, f32); 4],
    /// `inner + 0x84C`, sixteen at most: where the others he knows were seen last. The fight puts them in.
    pub others: Vec<Vec3>,
    /// `inner + 0x50C`: where he was at his last think.
    was: Vec3,
}

/// The least the wait of [`State::Choose`] is, and what chance adds (`0xBBB99C`).
const CHOOSE_WAIT: f32 = 0.5;
/// Of 6000 the draws that make him kneel, and those that make him kneel or lie down (`0x55E9DD`, `0x55EA1D`).
const DRAWS: u32 = 6000;
const KNEEL_BELOW: u32 = 1000;
const PRONE_BELOW: u32 = 1500;
/// How far the enemy must be for the one and the other, along the ground (`0xB9C174`, `0xB9B980`).
const KNEEL_FROM: f32 = 10.0;
const PRONE_FROM: f32 = 20.0;
/// A clear shot counts after this long (`0xBBB99C`), and he goes after his enemy when he had none for that long
/// (`0xB92874`).
const SHOT_HELD: f32 = 0.5;
const BLIND_FOR: f32 = 2.0;
/// The time in [`State::Stand`] before a step aside (`0xB9B700`), and with a clear shot before he chooses anew
/// (`0xB9C174`).
const STAND_BEFORE_STEP: f32 = 5.0;
const STAND_FOR: f32 = 10.0;
/// How long he lies at most (`0xB977D0`), and with no shot (`0xB9B700`).
const PRONE_FOR: f32 = 30.0;
const PRONE_BLIND: f32 = 5.0;
/// The time from one step aside to the next: this and a share of that (`0xB9C174`, `0xB977CC`).
const ASIDE_LEAST: f32 = 10.0;
const ASIDE_MORE: f32 = 15.0;
/// How far to each side it must be free (`0xB92874`), and how long the step is given at least (`0xB9B664`).
const ASIDE_ROOM: f32 = 2.0;
const ASIDE_FOR: f32 = 1.0;
/// Nearer than this to the place (the square, `0xB92B58`) he is there.
const THERE: f32 = 0.1;
/// From one search for a place behind something to the next (`0xB9B700`).
const SEARCH_EVERY: f32 = 5.0;
/// How near (the square) he is to it when he gets there, and may be to stay, standing and kneeling (`0xB92B58`, `0xB9854C`,
/// x360 `0x820DABDC`, `0x820B8054`).
const ARRIVES: f32 = 0.1;
const STAYS: f32 = 0.25;
const STAYS_DOWN: f32 = 0.2;
/// How long he stays behind it (`0xB92874`), and down (`0xBA8990`).
const BEHIND_FOR: f32 = 2.0;
const DOWN_FOR: f32 = 3.0;
/// He gives a place up when he has not moved towards it for this long, and looks at it this often (`0xB92874`).
const STUCK_FOR: f32 = 2.0;
const LOOK_EVERY: f32 = 2.0;
/// How long a place given up is not taken again, and one he dived out of (x360 `0x820BAEEC`, `0x820BB204`); another this near
/// (the square, x360 `0x820B7B6C`) is the same.
const GIVEN_UP_FOR: f32 = 10.0;
const DIVED_FOR: f32 = 20.0;
const SAME_PLACE: f32 = 4.0;
/// From one grenade to his next (`0xB977CC`, `0xB9C174`), from his to anyone's (`0xB9B700`, `0xB9C174`), and to anyone's while
/// he is at it at most (`0xBB3E80`).
const THROW_LEAST: f32 = 15.0;
const ALL_LEAST: f32 = 5.0;
const THROW_MORE: f32 = 10.0;
const ALL_BEGUN: f32 = 7.0;
/// He gives it up when his hand does not go for it in this time (`0xB9B664`).
const GRABS_FOR: f32 = 1.0;
/// DEPARTURE: the port's clip events come in the step after the action they belong to, the exe's before the next think; so
/// long the grenade may be missing from the hand.
const CLIP_EVENT_FOR: f32 = 0.1;
/// What a claim is worth at the place itself (x360 `0x820D9F18`); the square of the way there is taken off.
const CLAIM_WORTH: f32 = 100.0;
/// The speeds of one without an `Ai` record (`0xDFDDD8`, written at `0x5577C9`). STAND-IN: the other words of such a one are
/// not read; he goes to look, and shoots straight. Every human template read has a record.
pub const PLAIN_SPEEDS: Speeds = Speeds { after: 0.7, fight: 0.7, hurries: 0.7, wary: 0.0, skill: crate::fight::Skill { steady: 1.0, unfair: 0.0 } };

/// How fast someone goes in a fight, as shares of the stick: his template's `Ai` record (its words 6 and 7, which the
/// agent's constructor copies, x360 `FUN_822D7D50`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Speeds {
    /// `inner + 0x9A4`: after an enemy he does not see or cannot reach, and to a vehicle he gets into (`0x54BD82`).
    pub after: f32,
    /// `inner + 0x9A8`: everything else.
    pub fight: f32,
    /// `inner + 0x9AC`: to a vehicle that goes faster than he does (`0x54BDE4`). INFERRED to be word 8 of the record, after
    /// the other two.
    pub hurries: f32,
    /// `outer + 0x1774`, word 2 of the record: someone who looks for who shot goes there while this is no more than 1 less a
    /// hundredth of how watchful he is, and takes cover above it (`0x54E54D`).
    pub wary: f32,
    /// Words 3 and 4.
    pub skill: crate::fight::Skill,
}

/// The spot someone is bound to (`outer + 0x7A8`, his `Anchor` record).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    pub pos: Vec3,
    /// How far from it he may go.
    pub dist: f32,
}

impl Anchor {
    /// `0x559EF0`: a place is out of bounds.
    pub fn forbids(&self, at: Vec3) -> bool {
        self.dist <= MOVES_AT_ALL || (self.pos - at).with_y(0.0).length_squared() > self.dist * self.dist
    }
}

/// Someone whose distance is no more than this stays where he is (`0xB977F8`).
const MOVES_AT_ALL: f32 = 1.0e-4;

impl Default for Place {
    /// `0x55DE60`
    fn default() -> Place {
        Place {
            at: Vec3::ZERO,
            speed: 0.0,
            state: State::None,
            then: State::None,
            next: None,
            posture: 0,
            in_state: 0.0,
            away: 0.0,
            held: 0.0,
            blind: 0.0,
            wait: 0.0,
            aside: 0.0,
            side: Side::Open,
            asked: false,
            stepped: false,
            set: false,
            fires: false,
            cover: None,
            search: Search::None,
            search_wait: 0.0,
            look: 0.0,
            acted: false,
            fired: false,
            up: Up::Down,
            throw_wait: 0.0,
            lob: Lob::default(),
            throwing: Throwing::Begins,
            given_up: [(Vec3::ZERO, 0.0); 4],
            others: Vec::new(),
            was: Vec3::ZERO,
        }
    }
}

/// What the aim found this think.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Shot {
    /// `inner + 0xCC` bit 0: nothing is in the way.
    pub clear: bool,
    /// `inner + 0x128` is 4: he is too far away.
    pub far: bool,
    /// `inner + 0x128` bits 8 to 11 are 3: the trigger is down.
    pub down: bool,
    /// `inner + 0x8C` is not above 0: the burst is over.
    pub over: bool,
}

impl Place {
    /// The start of a fight at `0x54D1D0`: the first state is [`State::Choose`].
    pub fn start(own: &Own) -> Place {
        Place { at: own.pos, was: own.pos, speed: own.speeds.fight, next: Some((State::Choose, State::None)), ..Place::default() }
    }

    /// `inner + 0x254` bit 0: the trigger may go down.
    pub fn may_fire(&self) -> bool {
        self.fires
    }

    /// The search he waits for: what the cover manager works on (`0x55E759`).
    pub fn search(&self) -> Option<&Request> {
        match &self.search {
            Search::Asked(request) => Some(request),
            _ => None,
        }
    }

    /// The manager's answer.
    pub fn found(&mut self, cover: Option<Cover>) {
        self.search = Search::Done(cover);
    }

    /// The weapon is aimed, and he looks at his enemy: he stands at his place or moves (`0x54CE0A`..`0x54CE59`).
    pub fn aims(&self) -> bool {
        self.set && self.away == 0.0
    }

    /// `0x564000`: he is there.
    pub fn there(&self, own: &Own) -> bool {
        (self.at - own.pos).with_y(0.0).length_squared() <= THERE
    }

    fn go(&mut self, state: State, then: State) {
        self.posture = 0;
        self.next = Some((state, then));
    }

    /// [`Self::go`] to the state after this one, or to `otherwise`.
    fn go_on(&mut self, otherwise: State) {
        self.go(if self.then == State::None { otherwise } else { self.then }, State::None);
    }

    /// `0x561490`: one think in the fight with `target`.
    pub fn run(&mut self, own: &Own, target: &Known, shot: Shot, dt: f32, world: &mut dyn MindWorld, out: &mut Vec<Command>) {
        for left in [&mut self.aside, &mut self.throw_wait, &mut self.search_wait, &mut self.look].into_iter().chain(self.given_up.iter_mut().map(|g| &mut g.1)) {
            *left -= dt;
        }
        let was = std::mem::replace(&mut self.was, own.pos);
        if self.state != State::None {
            // the posture he is to have against the one he has (`inner + 0x14` bits 17 to 20)
            let has = match own.stance {
                // the cover stances count as upright: the original posts no Stand in them (run 1213_070140)
                stance::UPRIGHT | stance::UPRIGHT_COVER_LEFT | stance::UPRIGHT_COVER_RIGHT | stance::CROUCH_COVER => Some(0),
                stance::CROUCHED => Some(1),
                stance::PRONE => Some(2),
                _ => None,
            };
            if has != Some(self.posture) {
                out.push(Command::Act([event::STAND, event::CROUCH, event::GO_PRONE][self.posture as usize]));
            }
            self.in_state += dt;
            self.held += dt;
            self.blind += dt;
            match self.state {
                State::None => {}
                State::Choose => self.choose(own, target, dt, world, out),
                State::Stand | State::Kneel => self.stand(own, target, shot, world),
                State::GoTo => {
                    if !leave_cover(own, out) && !self.lost(own, target, world) && self.reached(own, was, ARRIVES) {
                        self.go_on(State::Behind);
                    }
                }
                State::Behind => self.behind(own, target, shot, was, world, out),
                State::StepOut => {
                    (self.at, self.away) = (own.pos, 0.0);
                    let event = self.cover.map_or(0, |c| c.step_out);
                    if !reloads(own) && self.act(event, own.action == event, out) && !busy(own.action) {
                        self.go(State::Outside, State::None);
                    }
                }
                State::Outside => self.outside(own, target, shot, world),
                State::StepIn => {
                    (self.at, self.away) = (own.pos, 0.0);
                    let event = self.cover.map_or(0, |c| c.step_in);
                    let was_in = self.acted;
                    if self.act(event, own.action == event || in_cover(own.stance), out) && was_in && !busy(own.action) {
                        self.go(State::Behind, State::None);
                    }
                }
                State::Dive => {
                    self.at = own.pos;
                    let event = self.cover.map_or(0, |c| c.step_out);
                    if self.act(event, own.action == event, out) && !busy(own.action) {
                        self.go_on(State::Stand);
                    }
                }
                State::Lost => {
                    self.search_wait = 0.0;
                    if !leave_cover(own, out) {
                        self.go(State::Choose, State::None);
                    }
                }
                State::Popup => self.popup(own, target, shot, was, world, out),
                State::Prone => self.prone(own, target, shot),
                State::Throw => self.throw(own, target, world, out),
                State::StepAside => self.step_aside(own, target, world, out),
            }
        }
        let Some((state, then)) = self.next.take() else { return };
        // the leave of every state but the step aside
        if !matches!(self.state, State::None | State::StepAside) {
            self.at = own.pos;
        }
        match self.state {
            State::Dive => self.cover = None,
            State::Popup => out.push(Command::Act(event::EXIT_COVER)),
            State::Throw => {
                if let Some(t) = own.thrown {
                    out.push(Command::Throw { weapon: t.weapon, dir: self.lob.dir, speed: self.lob.speed });
                }
                self.lob = Lob::default();
            }
            _ => {}
        }
        (self.state, self.then) = (state, then);
        (self.in_state, self.away, self.held, self.blind) = (0.0, 0.0, 0.0, 0.0);
        (self.set, self.fires, self.acted) = (true, true, false);
        self.side = Side::Open;
        match state {
            State::None => {}
            State::GoTo => {
                self.at = self.cover.map_or(own.pos, |c| c.at);
                self.speed = own.speeds.fight;
            }
            State::Behind | State::Lost => self.at = own.pos,
            State::StepOut | State::StepIn => (self.at, self.fires) = (own.pos, false),
            State::Outside => (self.at, self.fired) = (own.pos, false),
            State::Dive => {
                (self.at, self.fires) = (own.pos, false);
                if let Some(c) = self.cover {
                    self.give_up(c.at, DIVED_FOR);
                }
            }
            State::Popup => (self.at, self.up) = (own.pos, Up::Down),
            State::Choose => {
                self.search_wait = 0.0;
                self.search = Search::None;
                self.at = own.pos;
                self.wait = (world.unit() + 1.0) * CHOOSE_WAIT;
            }
            State::Stand | State::Kneel => {
                self.at = own.pos;
                self.speed = own.speeds.fight;
            }
            State::Prone => {
                self.at = own.pos;
                self.posture = 2;
            }
            State::Throw => {
                self.throwing = Throwing::Begins;
                *world.throw_wait() = world.unit() * ALL_BEGUN;
                world.unported("his call before a grenade", 0x56_0494);
            }
            State::StepAside => (self.asked, self.stepped) = (false, false),
        }
    }

    /// `0x55E920`
    fn choose(&mut self, own: &Own, target: &Known, dt: f32, world: &mut dyn MindWorld, out: &mut Vec<Command>) {
        if leave_cover(own, out) {
            return;
        }
        if self.wait > 0.0 {
            self.wait -= dt;
            return;
        }
        if self.seek(own, target) || self.cover.is_some() {
            self.go(State::GoTo, State::None);
            return;
        }
        if self.search != Search::None {
            return;
        }
        let draw = world.draw() % DRAWS;
        let distance = (target.pos - own.pos).with_y(0.0).length();
        let state = if draw < KNEEL_BELOW && distance >= KNEEL_FROM && !own.behavior.no_crouch {
            State::Kneel
        } else if draw < PRONE_BELOW && distance >= PRONE_FROM && !own.behavior.no_prone {
            State::Prone
        } else {
            State::Stand
        };
        self.go(state, State::None);
    }

    /// `0x55E2B0`: asks for a place behind something, one time in five seconds. True when one was found.
    fn seek(&mut self, own: &Own, target: &Known) -> bool {
        if own.anchor.is_some_and(|a| a.dist <= MOVES_AT_ALL) {
            return false;
        }
        match std::mem::take(&mut self.search) {
            Search::Done(found) => {
                self.search_wait = SEARCH_EVERY;
                self.cover = found.or(self.cover);
                return found.is_some();
            }
            Search::None if self.cover.is_none() && self.search_wait <= 0.0 && !own.behavior.no_cover => {
                let (center, radius) = own.anchor.map_or((own.bound_to, cover::FARTHEST), |a| (a.pos, a.dist.min(cover::FARTHEST)));
                let avoid = self.given_up.iter().filter(|g| g.1 > 0.0).map(|g| g.0).chain(self.others.iter().copied()).take(15).collect();
                self.search = Search::Asked(Box::new(Request { center, radius, enemy: target.seen_at, avoid }));
            }
            other => self.search = other,
        }
        false
    }

    /// `0x5611xx` (x360 `FUN_822C8370`): a place he does not take again for some time.
    fn give_up(&mut self, at: Vec3, time: f32) {
        let far = |g: &(Vec3, f32)| (g.0 - at).with_y(0.0).length_squared();
        let near = (0..4).filter(|&i| self.given_up[i].1 > 0.0).min_by(|&a, &b| far(&self.given_up[a]).total_cmp(&far(&self.given_up[b])));
        match near.filter(|&i| far(&self.given_up[i]) < SAME_PLACE) {
            Some(i) => self.given_up[i].1 = time,
            None => {
                if let Some(free) = self.given_up.iter_mut().find(|g| g.1 <= 0.0) {
                    *free = (at, time);
                }
            }
        }
    }

    /// `0x560ED0` (x360 `FUN_822C7CF0`): what he has is no cover any more; he goes on without.
    fn lost(&mut self, own: &Own, target: &Known, world: &mut dyn MindWorld) -> bool {
        let Some(cover) = self.cover else { return false };
        let worth = CLAIM_WORTH - (cover.at - own.pos).with_y(0.0).length_squared();
        let keeps = self.away <= STUCK_FOR && cover::covers_from(&cover, target.seen_at) && world.claim(own.guid, &cover, worth);
        if !keeps {
            self.give_up(cover.at, GIVEN_UP_FOR);
        } else {
            if self.look >= 0.0 {
                return false;
            }
            self.look = LOOK_EVERY;
            let mut sees = |from: Vec3| world.sees(own.guid, target.guid, from, target.seen_at);
            if !sees(cover.at) && sees(cover.out_at) {
                return false;
            }
        }
        self.cover = None;
        self.go(State::Lost, State::None);
        true
    }

    /// `0x563E50` and the square of a distance: he is at his place, or has just gone past it.
    fn reached(&self, own: &Own, was: Vec3, near: f32) -> bool {
        let Some(cover) = self.cover else { return false };
        let past = (cover.at - was).normalize_or_zero().dot((cover.at - own.pos).normalize_or_zero()) < 0.0;
        past || (cover.at - own.pos).with_y(0.0).length_squared() <= near
    }

    /// Posts the event of the state until it `took`; whether it has. A place without the event never does.
    fn act(&mut self, event: u32, took: bool, out: &mut Vec<Command>) -> bool {
        if !self.acted && event != 0 {
            out.push(Command::Act(event));
            self.acted = took;
        }
        self.acted
    }

    /// `0x55F150`
    fn behind(&mut self, own: &Own, target: &Known, shot: Shot, was: Vec3, world: &mut dyn MindWorld, out: &mut Vec<Command>) {
        if self.lost(own, target, world) {
            return;
        }
        if !self.reached(own, was, STAYS) {
            self.go(State::Choose, State::None);
        }
        let Some(cover) = self.cover else { return };
        if self.in_state < BEHIND_FOR || busy(own.action) || reloads(own) {
            return;
        }
        if cover.behind != 0 {
            self.fires = false;
            if !self.act(cover.behind, own.action == cover.behind || in_cover(own.stance), out) {
                return;
            }
        }
        let Some(weapon) = own.weapon else { return };
        if weapon.low {
            out.push(Command::Reload { weapon: weapon.guid });
        } else if !shot.far {
            match cover.way {
                Way::SideStep => self.go(State::StepOut, State::None),
                Way::Dive => self.go(State::Dive, State::None),
                Way::Popup => self.go(State::Popup, State::None),
                Way::None => {}
            }
        }
    }

    /// `0x55F4B0`
    fn outside(&mut self, own: &Own, target: &Known, shot: Shot, world: &mut dyn MindWorld) {
        if self.lost(own, target, world) {
            return;
        }
        self.at = own.pos;
        if self.fired {
            if shot.over {
                if self.grenade(own, target, shot, world) {
                    self.go(State::Throw, State::StepIn);
                } else {
                    self.go(State::StepIn, State::None);
                }
            }
        } else {
            self.fired = shot.down;
        }
    }

    /// `0x55F830`
    fn popup(&mut self, own: &Own, target: &Known, shot: Shot, was: Vec3, world: &mut dyn MindWorld, out: &mut Vec<Command>) {
        if self.lost(own, target, world) {
            return;
        }
        if !self.reached(own, was, STAYS_DOWN) {
            self.go(State::Lost, State::None);
            return;
        }
        self.at = own.pos;
        let down = own.stance == stance::CROUCH_COVER;
        let hit = own.weapon.is_some_and(|w| w.empty) || reloads(own);
        match self.up {
            Up::Down => {
                self.fires = true;
                if !down {
                    out.extend(self.cover.map(|c| Command::Act(c.behind)));
                    self.held = 0.0;
                } else if !busy(own.action) {
                    (self.up, self.held) = (Up::Waits, 0.0);
                }
            }
            Up::Waits => {
                self.fires = false;
                if self.held > DOWN_FOR && !hit {
                    self.up = Up::Rises;
                }
            }
            Up::Rises => {
                self.fires = false;
                if down {
                    out.push(Command::Act(event::EXIT_COVER));
                    self.held = 0.0;
                } else if !busy(own.action) {
                    (self.up, self.held, self.fired) = (Up::Stands, 0.0, false);
                    if self.grenade(own, target, shot, world) {
                        self.go(State::Throw, State::Popup);
                    }
                }
            }
            Up::Stands => {
                self.fires = true;
                let over = self.fired && shot.over;
                self.fired |= shot.down;
                if over || hit {
                    self.up = Up::Down;
                }
            }
        }
    }

    /// `0x55FDC0`: he throws a grenade now.
    fn grenade(&mut self, own: &Own, target: &Known, shot: Shot, world: &mut dyn MindWorld) -> bool {
        let hit = own.weapon.is_some_and(|w| w.empty) || reloads(own);
        match lob::choose(own, target, self.throw_wait, shot.clear, hit, world) {
            Some(lob) => {
                self.lob = lob;
                true
            }
            None => false,
        }
    }

    /// `0x560550` (x360 `FUN_822C7348`): out of cover, his hand goes for it (AIGrabGrenade), which ends in the throw. The
    /// aim follows the enemy until then.
    fn throw(&mut self, own: &Own, target: &Known, world: &mut dyn MindWorld, out: &mut Vec<Command>) {
        self.at = own.pos;
        if in_cover(own.stance) {
            out.push(Command::Act(event::EXIT_COVER_IN_PLACE));
            return;
        }
        let Some(thrown) = own.thrown else {
            self.throwing = Throwing::Over;
            return self.thrown(own, world, out);
        };
        if self.throwing == Throwing::Begins {
            if !leave_cover(own, out) {
                self.throwing = Throwing::Grabs;
            }
            return;
        }
        if self.throwing == Throwing::Grabs {
            out.push(Command::Look(self.lob.dir));
            if !self.acted {
                // `0x56AD60` until it takes, then `0x56AE00`: the trigger of the grenade goes down and up again
                if thrown.held {
                    out.push(Command::Throw { weapon: thrown.weapon, dir: self.lob.dir, speed: self.lob.speed });
                } else if thrown.free {
                    out.push(Command::Grab { weapon: thrown.weapon });
                } else if self.held > GRABS_FOR {
                    self.go_on(State::Choose);
                }
                if own.action != event::AI_GRAB_GRENADE {
                    return;
                }
                self.acted = true;
            }
            (self.throwing, self.held) = (Throwing::Has, 0.0);
        }
        if matches!(self.throwing, Throwing::Has | Throwing::Holds) {
            self.lob.aim(own, target);
            out.push(Command::Look(self.lob.dir));
            if !thrown.in_hand {
                if own.action == event::AI_GRAB_GRENADE && self.held < CLIP_EVENT_FOR {
                    return;
                }
                self.throwing = Throwing::Over;
                return;
            }
            self.throwing = Throwing::Holds;
            if own.action != event::AI_THROW_GRENADE {
                return;
            }
            self.throwing = Throwing::Over;
        }
        self.thrown(own, world, out);
    }

    /// The end of it (`0x5607BD`): the waits until the next, his and everybody's.
    fn thrown(&mut self, own: &Own, world: &mut dyn MindWorld, out: &mut Vec<Command>) {
        if own.action == event::AI_HOLD_GRENADE {
            out.push(Command::Act(event::AI_THROW_GRENADE));
        } else if !busy(own.action) {
            self.throw_wait = world.unit() * THROW_MORE + THROW_LEAST;
            *world.throw_wait() = world.unit() * THROW_MORE + ALL_LEAST;
            self.go_on(State::Choose);
        }
    }

    /// `0x55EE80`, `0x55FB60`
    fn stand(&mut self, own: &Own, target: &Known, shot: Shot, world: &mut dyn MindWorld) {
        if self.state == State::Stand && self.seek(own, target) {
            self.go(State::GoTo, State::None);
            return;
        }
        if shot.far || !shot.clear {
            // with his place out of his anchor's bounds he changes nothing: one under way goes on, and stops the moment he
            // has his shot, as `held` runs meanwhile
            if !own.anchor.is_some_and(|a| a.forbids(self.at)) && self.blind > BLIND_FOR {
                self.held = 0.0;
                self.at = target.seen_at;
                self.speed = own.speeds.after;
            }
            return;
        }
        self.blind = 0.0;
        if self.held < SHOT_HELD {
            return;
        }
        self.speed = own.speeds.fight;
        self.at = own.pos;
        if self.state == State::Kneel {
            self.posture = 1;
            if self.held > STAND_FOR {
                self.go_on(State::Choose);
            }
            return;
        }
        if self.grenade(own, target, shot, world) {
            self.go(State::Throw, State::Stand);
        } else if self.in_state > STAND_BEFORE_STEP && self.aside < 0.0 {
            self.go(State::StepAside, State::Stand);
        } else if self.held > STAND_FOR {
            self.go(State::Choose, State::None);
        }
    }

    /// `0x55FD10`
    fn prone(&mut self, own: &Own, target: &Known, shot: Shot) {
        if self.in_state > PRONE_FOR || (target.pos - own.pos).with_y(0.0).length() < KNEEL_FROM {
            self.go(State::Choose, State::None);
        }
        if !shot.far && shot.clear {
            self.held = 0.0;
        } else if self.held > PRONE_BLIND {
            self.go_on(State::Choose);
        }
    }

    /// `0x5608B0`: both sides are looked at; where it is free he steps, by chance when both are. Nowhere: he chooses anew.
    fn step_aside(&mut self, own: &Own, target: &Known, world: &mut dyn MindWorld, out: &mut Vec<Command>) {
        if self.side == Side::Open {
            // the answers are there a think after the question
            if !std::mem::replace(&mut self.asked, true) {
                return;
            }
            // the person's own x axis is the way of the step called left
            let left = Vec3::new(own.facing.z, 0.0, -own.facing.x) * ASIDE_ROOM;
            let mut free = |way: Vec3| world.free(own.guid, target.guid, own.middle, own.middle + way);
            self.side = match (free(left), free(-left)) {
                (true, false) => Side::Left,
                (false, true) => Side::Right,
                (true, true) if (world.draw() & 1) == 0 => Side::Left,
                (true, true) => Side::Right,
                (false, false) => {
                    self.go(State::Choose, State::None);
                    Side::Open
                }
            };
            return;
        }
        self.at = own.pos;
        if !self.stepped {
            let step = if self.side == Side::Left { event::SIDESTEP_LEFT } else { event::SIDESTEP_RIGHT };
            out.push(Command::Act(step));
            if own.action == step || in_cover(own.stance) {
                self.stepped = true;
                self.aside = world.unit() * ASIDE_MORE + ASIDE_LEAST;
                self.held = 0.0;
                return;
            }
        }
        if !busy(own.action) && self.held >= ASIDE_FOR {
            self.go_on(State::Prone);
        }
    }
}
