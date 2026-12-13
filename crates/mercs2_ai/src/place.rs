//! Where and how a fighter stands: the states of the record at `inner + 0x130`, which the fights on foot tick after their
//! aim (`0x561490` with `0x5614A1`; HumanCombat `0x54CDEF`, HumanTakeCover `0x54D5E3`, HumanRadioIn `0x54DD54`). A state
//! says which place he wants to be at ([`Place::at`]), how fast he goes there, his posture, and whether he may fire.
//!
//! The exe keeps 18 states at `0xD17BF8` (stride 0x14: enter, leave, run, the id). Here: [`State::Choose`],
//! [`State::Stand`], [`State::Kneel`], [`State::Prone`] and [`State::StepAside`]. Not here, each logged once where its state
//! would be taken: the cover states (ids 3 to 9, 12 and 13, chosen at `0x55E2B0`) and the grenade throw (id 14, gate
//! `0x55FDC0`).
//!
//! The x360 twins hold the same record in clear: `FUN_822C4BA8` (choose), `FUN_822C53F8` (stand), `FUN_822C6868` (kneel),
//! `FUN_822C6AA0` (prone), `FUN_822C7730` (the step aside).

use mercs2_core::glam::Vec3;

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
    /// 10 (`0x55FB20`, `0x55EE50`, `0x55FB60`): the same, on one knee.
    Kneel,
    /// 11 (`0x55FCB0`, `0x55FCE0`, `0x55FD10`): he lies down.
    Prone,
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

/// The record at `inner + 0x130`.
#[derive(Clone, Copy, Debug, PartialEq)]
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
    /// `+0x124` bits 0 to 3, which every change of state sets.
    set: bool,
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
/// The speeds of one without an `Ai` record (`0xDFDDD8`, written at `0x5577C9`).
pub const PLAIN_SPEEDS: Speeds = Speeds { after: 0.7, fight: 0.7 };

/// How fast someone goes in a fight, as shares of the stick: his template's `Ai` record (its words 6 and 7, which the
/// agent's constructor copies, x360 `FUN_822D7D50`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Speeds {
    /// `inner + 0x9A4`: after an enemy he does not see or cannot reach.
    pub after: f32,
    /// `inner + 0x9A8`: everything else.
    pub fight: f32,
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
    fn forbids(&self, at: Vec3) -> bool {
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
}

impl Place {
    /// The start of a fight at `0x54D1D0`: the first state is [`State::Choose`].
    pub fn start(own: &Own) -> Place {
        Place { at: own.pos, speed: own.speeds.fight, next: Some((State::Choose, State::None)), ..Place::default() }
    }

    /// `inner + 0x254` bit 0: the trigger may go down.
    pub fn may_fire(&self) -> bool {
        self.set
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
        self.aside -= dt;
        if self.state != State::None {
            // the posture he is to have against the one he has (`inner + 0x14` bits 17 to 20)
            let has = match own.stance {
                stance::UPRIGHT => Some(0),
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
                State::Prone => self.prone(own, target, shot),
                State::StepAside => self.step_aside(own, target, world, out),
            }
        }
        let Some((state, then)) = self.next.take() else { return };
        // the leave of every state but the step aside
        if !matches!(self.state, State::None | State::StepAside) {
            self.at = own.pos;
        }
        (self.state, self.then) = (state, then);
        (self.in_state, self.away, self.held, self.blind) = (0.0, 0.0, 0.0, 0.0);
        self.set = true;
        self.side = Side::Open;
        match state {
            State::None => {}
            State::Choose => {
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
        // `0x55E2B0`: asks for a place behind cover first
        world.unported("the search for cover in a fight", 0x55_E2B0);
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

    /// `0x55EE80`, `0x55FB60`
    fn stand(&mut self, own: &Own, target: &Known, shot: Shot, world: &mut dyn MindWorld) {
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
        if !own.behavior.no_grenades {
            world.unported("the choice to throw a grenade", 0x55_FDC0);
        }
        if self.in_state > STAND_BEFORE_STEP && self.aside < 0.0 {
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
