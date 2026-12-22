//! Where and how a fighter stands: the states of the record at `inner + 0x130`, which the fights on foot tick after their
//! aim (`0x561490` with `0x5614A1`; HumanCombat `0x54CDEF`, HumanTakeCover `0x54D5E3`, HumanRadioIn `0x54DD54`). A state
//! says which place he wants to be at ([`Place::at`]), how fast he goes there, his posture, and whether he may fire.
//!
//! The exe keeps 18 states at `0xD17BF8` (stride 0x14: enter, leave, run, the id). Here: [`State::Choose`],
//! [`State::Stand`], [`State::Kneel`], [`State::Prone`], [`State::StepAside`] and the ones of a place behind something
//! ([`crate::cover`]): [`State::GoTo`] to [`State::Dive`], [`State::Lost`] and [`State::Popup`], and the throw of a grenade
//! ([`State::Throw`], [`crate::lob`]), and the states with ids 12 and 13, which only HumanTakeCover and HumanRadioIn start
//! ([`State::TakeCover`], [`State::RadioIn`]; [`Place::start_take_cover`], [`Place::start_radio_in`]).
//!
//! # The record against the exe's block
//!
//! The record is the 0x130 bytes at `inner + 0x130`. Each row names the exe address that reads or writes the field (the
//! instruction, not the function); the enter and leave functions the port has an item for are named in the last column.
//! The tests of `fn_vectors` below run the exe's bytes of each item on a block and read the same rows.
//!
//! | `+` | width | in the port | proven at | items |
//! |---|---|---|---|---|
//! | `0x00` | 3 x f32 | [`Place::at`] | `0x55E86C` (every enter and leave copies the agent's `+0x280`, `+0x284`, `+0x288`); read `0x54CE73` | all but `0x55DE60`, `0x560880` |
//! | `0x0C` | f32 | [`Place::speed`] | `0x55EE6E` (the agent's `+0x9A8` at `0x55EE50` and `0x55FB20`); init `0x55DE8F` | `init`, `leave_stand`, `enter_kneel` |
//! | `0x10..0x5C` | 0x4C | `cover` (the [`Cover`] record) | `0x55F6E5` (the place of a dive is `+0x10`) | none writes it |
//! | `0x5C` bit 0 | 1 bit | `cover.is_some()` | `0x55DE86` and `0x55F71B` clear it; read `0x55E306`, `0x55E979` | `init`, `leave_dive` |
//! | `0x60` | ptr | not held: the record of the one he fights (the port's [`Known`], whose `+0x08` is its place and `+0x80` where it was seen: `0x55EB97` copies `+0x08..+0x14`, `0x55E3F3` reads `+0x80..+0x8C`); `0x561490` stores it at `0x561498` each think; the exe tests it at `0x55F0C3`, `0x55F156`, `0x55E2F5`, `0x55EB33`, `0x55ECF6` and Stand's run at `0x55EE86` | `0x55DE62` | `init` |
//! | `0x64` | ptr | not held: the weapon record `0x5614B7` sets each think; the port has `Own::weapon` | `0x55DEE9` | `init` |
//! | `0x68..0x78` | 4 words | [`Place::state`], as the row of the state's table entry (enter, leave, run, id) | `0x56165A`..`0x561673` | `init` (0: none) |
//! | `0x78` | id | `then` | `0x56167D`; `0x55F0FC` reads it (0 for the state's own choice) | `init` |
//! | `0x7C..0x8C` | row, id | `next`: the row of the state asked for and its `then` | `0x55DEB0`..`0x55DEBD`, `0x56165A` | `init` |
//! | `0x90` | u32 | `posture` | `0x55DECE`; `0x55FCB4` | `init`, `enter_prone` |
//! | `0x94`, `0x98`, `0x9C`, `0xA0` | f32 | `in_state`, `away`, `held`, `blind` | `0x561685`..`0x56169D` (zeroed at a change of state) | `init` (`away`) |
//! | `0xA4` | u32 | `side`, `up` or `throwing`, by the state | `0x55F7C4`, `0x560882`, `0x5616A5` | `enter_popup`, `enter_step_aside` |
//! | `0xA8` | u32 | not held: written `0x561029`, `0x561142`, `0x5611AA`, read `0x560FFE`, `0x56112D` (the claim of a place) | `0x55DED4` | `init` |
//! | `0xAC`, `0xB0` | f32 | `look`, `search_wait` | `0x55DF06`, `0x55DF0E`; `0x55E85E` | `init`, `enter_choose` |
//! | `0xB4`, `0xC0` | f32 | `throw_wait`, `aside` | `0x55DD60` (not `0x55DE60`) | none of the fifteen |
//! | `0xB8` | f32 | `wait` | `0x55E8D6` | `init`, `enter_choose` |
//! | `0xBC` | u32 | `asked` | `0x55DEE0`; `0x560888` | `init`, `enter_step_aside` |
//! | `0xC4..0xE0` | 0x1C | `lob` | | none writes it |
//! | `0xE0` | u32 | not held: written `0x56040B`, `0x5604DF`, `0x5605DB`, read `0x56071E` (the throw) | `0x55DEDA` | `init` |
//! | `0xE4..0x124` | 4 x 0x10 | `given_up` | `0x55DD60` | none writes it |
//! | `0x124` | bits | `flags`; the bits below | | |
//!
//! The bits of `+0x124` ([`flag`]): 0 [`flag::FIRES`], 1 and 3 [`flag::AIMS`] (read `0x54CE10`, `0x54CE14`), 2
//! [`flag::LOOKS`] (read `0x54CE39`, which takes `bit 2 or (bit 3 and away == 0)` to pick the look point: [`Place::looks`]), 4 [`Place::search`] being asked (`0x55E728` sets, `0x55E782`
//! clears; the port keeps it in `search`, never in `flags`), 5 to 8, 10 [`flag::BEHIND`], [`flag::STEP_OUT`], [`flag::STEP_IN`],
//! [`flag::DIVE`], [`flag::THROW`]: the state's event has been taken, 9 [`flag::STEPPED`], 14 [`flag::FIRED`], 11 to 13, 15
//! and 15: no reader in the port, 16 [`flag::CALLED`] is "his call was made" (read `0x55EF1B`, set `0x55EF3E`; `stand` holds
//! it as the exe does and logs the unported `0x56AF60` once).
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
    /// Posted as the state with id 13 ends on foot (`0x55ECC3`), and as it runs (`0x55ED6C`) the one below; neither name
    /// is known.
    pub const RADIO_OVER: u32 = 0x3FA8_873A;
    pub const RADIO_RUNS: u32 = 0x7F12_4A6E;
}

/// The bits of the record's flag word (`+0x124`, `inner + 0x254`); the module doc has the table.
pub mod flag {
    /// 0: the trigger may go down (`0x5639EA`).
    pub const FIRES: u32 = 1 << 0;
    /// 1 and 3: he aims at his enemy while both are set and he is not on his way (`0x54CE10`, `0x54CE14`).
    pub const AIMS: u32 = (1 << 1) | (1 << 3);
    /// 2: read at `0x54CE39`, by [`Place::looks`]: the look point is the enemy.
    pub const LOOKS: u32 = 1 << 2;
    /// 0 to 3: what every change of state sets (`0x561661`).
    pub const CHANGED: u32 = 0xF;
    /// 5, 6, 7, 8: the event of the state has been taken (`0x55F28A`, `0x55F404`, `0x55F624`, `0x55F759`).
    pub const BEHIND: u32 = 1 << 5;
    pub const STEP_OUT: u32 = 1 << 6;
    pub const STEP_IN: u32 = 1 << 7;
    pub const DIVE: u32 = 1 << 8;
    /// 9: the step aside has begun (`0x560D4E`).
    pub const STEPPED: u32 = 1 << 9;
    /// 10: the event of the throw has been taken (`0x560652`).
    pub const THROW: u32 = 1 << 10;
    /// 14: his trigger has been down outside (`0x55F9D6`).
    pub const FIRED: u32 = 1 << 14;
    /// 15: set when the record starts (`0x55DEF8`), cleared when he leaves [`super::State::Choose`] (`0x55E90B`).
    pub const CHOOSING: u32 = 1 << 15;
    /// 16: his call was made (`0x55EF1B`, `0x55EF3E`).
    pub const CALLED: u32 = 1 << 16;
    /// 12, 13 and 16, which the start clears (`0x55DEF2`).
    pub const START_CLEARS: u32 = (1 << 12) | (1 << 13) | CALLED;
    /// 0, 1, 2 and 15, which the start sets (`0x55DEF8`).
    pub const START_SETS: u32 = FIRES | (1 << 1) | LOOKS | CHOOSING;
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
    /// id 12 (`0x55EAB0`, `0x55FCE0`, `0x55EB30`): HumanTakeCover's state. He wants to be where he stands, looks at where his
    /// target was last (`+0x08` of its record), goes to a place behind something when he finds one and to the state after
    /// this one when he has no target.
    TakeCover,
    /// id 13 (`0x55EC30`, `0x55EC90`, `0x55ECF0`): HumanRadioIn's state, which follows [`State::TakeCover`] there.
    RadioIn,
    /// id 14 (`0x560400`, `0x5604D0`, `0x560550`): he throws a grenade.
    Throw,
    /// 15 (`0x560880`, none, `0x5608B0`): a step to the side.
    StepAside,
}

impl State {
    /// The id of the state's row in the table at `0xD17BF8` (the fourth word; `+0x78` holds one for `then`, 0 for none).
    #[cfg(test)]
    const fn id(self) -> u32 {
        match self {
            State::None => 0,
            State::Choose => 1,
            State::Stand => 2,
            State::GoTo => 3,
            State::Behind => 4,
            State::StepOut => 5,
            State::Outside => 6,
            State::StepIn => 7,
            State::Dive => 8,
            State::Lost => 9,
            State::Kneel => 0xA,
            State::Prone => 0xB,
            State::TakeCover => 0xC,
            State::RadioIn => 0xD,
            State::Throw => 0xE,
            State::StepAside => 0xF,
            State::Popup => 0x11,
        }
    }

    /// The row: enter, leave, run, id (`0xD17BF8` plus 0x14 a row). The state none is the four zeros of `+0x68`.
    #[cfg(test)]
    const fn row(self) -> [u32; 4] {
        let id = self.id();
        match self {
            State::None => [0; 4],
            State::Choose => [0x55E850, 0x55E8F0, 0x55E920, id],
            State::Stand => [0x55EE20, 0x55EE50, 0x55EE80, id],
            State::GoTo => [0x55F070, 0x55FCE0, 0x55F0C0, id],
            State::Behind => [0x55F120, 0x55FCE0, 0x55F150, id],
            State::StepOut => [0x55F390, 0x55FCE0, 0x55F3C0, id],
            State::Outside => [0x55F480, 0x55FCE0, 0x55F4B0, id],
            State::StepIn => [0x55F5C0, 0x55FCE0, 0x55F5F0, id],
            State::Dive => [0x55F6B0, 0x55F700, 0x55F730, id],
            State::Lost => [0x55FCE0, 0x55FCE0, 0x55FAD0, id],
            State::Kneel => [0x55FB20, 0x55EE50, 0x55FB60, id],
            State::Prone => [0x55FCB0, 0x55FCE0, 0x55FD10, id],
            State::TakeCover => [0x55EAB0, 0x55FCE0, 0x55EB30, id],
            State::RadioIn => [0x55EC30, 0x55EC90, 0x55ECF0, id],
            State::Throw => [0x560400, 0x5604D0, 0x560550, id],
            State::StepAside => [0x560880, 0x848E30, 0x5608B0, id],
            State::Popup => [0x55F7C0, 0x55F7F0, 0x55F830, id],
        }
    }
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
    /// `+0x124`: [`flag`], but for bit 4, which `search` holds.
    flags: u32,
    /// `+0x10..+0x5C` and `+0x5C` bit 0: the place behind something he has.
    cover: Option<Cover>,
    /// `+0x10`: the first vector of the cover record, which stays when the bit of `cover` is cleared (`0x55F71B` clears the
    /// bit only); GoTo's enter (`0x55F080`) and Dive's (`0x55F6E5`) read it. A search that finds a place writes it.
    cover_at: Vec3,
    /// `+0xE0`: what Throw's run finds for him to throw (`0x5605DB`; the lookup `0x5857E0` of his guid in the table
    /// `0x17BF3D8`, its `+0x1C`); 0 is none. Throw's enter and leave clear it.
    grenade: u32,
    search: Search,
    /// `+0xB0`: no new search while this is above 0.
    search_wait: f32,
    /// `+0xAC`: until the place is looked at again.
    look: f32,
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
    /// The low byte of `inner + 0x14`: [`crate::agent::KIND_ON_FOOT`] or the kind of the seat he sits in
    /// ([`crate::agent::Agent::kind`]); [`State::RadioIn`] reads it (`0x55ED3C`, `0x55ECC0`). The owner of the record sets it
    /// each think; it is on foot until it does.
    pub kind: u8,
    /// `inner + 0x74..+0x80`: the point the fight looks at and aims at, which a state of this record overwrites with the place
    /// of the target's record (`0x55EB9A`..`0x55EBA6`, `0x55EE07`..`0x55EE13`) in the think it runs; `None` in a think in which
    /// no state does.
    pub look_at: Option<Vec3>,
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
/// [`State::TakeCover`] has him crouch when he has been in it longer than this (`0xBA8990`) or has wanted to go and not gone for
/// longer than the next one (`0xB9B700`).
const TAKE_COVER_CROUCHES_AFTER: f32 = 3.0;
const TAKE_COVER_AWAY_CROUCHES_AFTER: f32 = 5.0;
/// The actions that end [`State::RadioIn`] when bit 11 of its flags is set (`0x55ED90`, `0x55ED98`, `0x55EDA0`), and the pair
/// that set the bit (`0x55ED49`, `0x55ED50`). Their names are not known.
const RADIO_ENDS_IN: [u32; 3] = [0x03CA_A640, 0x3EB6_2604, 0x9DFC_6A70];
const RADIO_SETS_BIT_11: [u32; 2] = [0xDF8B_B242, 0xF996_F684];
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
    /// A record as the agent's constructor leaves it (`0x556B78` calls `0x55DD60`): `0x55DE60`, and the waits and the places
    /// given up at zero (`0x55DD60` itself, from `0x55DD7F`).
    fn default() -> Place {
        let mut place = Place {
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
            flags: 0,
            cover: None,
            cover_at: Vec3::ZERO,
            grenade: 0,
            search: Search::None,
            search_wait: 0.0,
            look: 0.0,
            up: Up::Down,
            throw_wait: 0.0,
            lob: Lob::default(),
            throwing: Throwing::Begins,
            given_up: [(START_AT, 0.0); 4],
            others: Vec::new(),
            was: Vec3::ZERO,
            kind: crate::agent::KIND_ON_FOOT,
            look_at: None,
        };
        place.init();
        place
    }
}

/// The vector at `0x11766F0` that `0x55DE60` copies to `at` and `0x55DD60` to each place given up. Nothing writes it (the
/// cross-references of the address are all reads) and the image holds zeros there.
const START_AT: Vec3 = Vec3::ZERO;
/// How fast he goes before a fight has told him (`0xBA8724`, read at `0x55DE8F`).
const START_SPEED: f32 = 0.4;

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
        self.flags & flag::FIRES != 0
    }

    /// `0x55DE60`: the record as a fight finds it. It does not touch the times of the fight (`+0x94`, `+0x9C`, `+0xA0`), the
    /// throw and aside waits, the lob, the places given up or the weapon.
    fn init(&mut self) {
        self.cover = None;
        self.grenade = 0;
        self.at = START_AT;
        self.speed = START_SPEED;
        (self.state, self.then) = (State::None, State::None);
        self.next = Some((State::Choose, State::None));
        self.posture = 0;
        self.away = 0.0;
        self.look = 0.0;
        self.search_wait = 0.0;
        self.wait = 0.0;
        self.asked = false;
        self.flags = (self.flags & !flag::START_CLEARS) | flag::START_SETS;
    }

    /// `0x55E850`, the enter of [`State::Choose`]: no search is asked for, none is waited for, and the wait before he
    /// chooses is a draw of the game's generator, 1 to 2 times [`CHOOSE_WAIT`].
    fn enter_choose(&mut self, own: &Own, world: &mut dyn MindWorld) {
        self.search = Search::None;
        self.search_wait = 0.0;
        self.at = own.pos;
        self.wait = (world.unit() + 1.0) * CHOOSE_WAIT;
    }

    /// `0x55E8F0`, the leave of [`State::Choose`].
    fn leave_choose(&mut self, own: &Own) {
        self.at = own.pos;
        self.flags &= !flag::CHOOSING;
    }

    /// `0x55EE20`, the enter of [`State::Stand`].
    fn enter_stand(&mut self, own: &Own) {
        self.flags &= !flag::CALLED;
        self.at = own.pos;
    }

    /// `0x55EAB0`, the enter of the state with id 12 (the row `0x55EAB0`, `0x55FCE0`, `0x55EB30`): no search is asked for or
    /// waited for, he wants to be where he stands, goes at the speed after an enemy, bit 1 of the flags is cleared, and his
    /// call `0xA2097691` is made (`0x56AF60` with six zeros).
    pub fn enter_state_12(&mut self, own: &Own, world: &mut dyn MindWorld) {
        self.search = Search::None;
        self.search_wait = 0.0;
        self.at = own.pos;
        self.speed = own.speeds.after;
        self.flags &= !(1 << 1);
        world.unported("his call as the state begins", 0x55_EB17);
    }

    /// `0x55EC30`, the enter of the state with id 13 (the row `0x55EC30`, `0x55EC90`, `0x55ECF0`): no search is asked for or
    /// waited for, he wants to be where he stands, bits 1 and 11 of the flags are cleared and bit 12 set, and the manager at
    /// `[0x1175E54]` is told of him with 1 (`0x58D9B0`).
    pub fn enter_state_13(&mut self, own: &Own, world: &mut dyn MindWorld) {
        self.search = Search::None;
        self.search_wait = 0.0;
        self.at = own.pos;
        self.flags = (self.flags & !((1 << 1) | (1 << 11))) | (1 << 12);
        world.unported("what the manager is told as the state begins", 0x55_EC84);
    }

    /// `0x55EC90`, the leave of the state with id 13: he wants to be where he stands, the event [`event::RADIO_OVER`] is posted
    /// (`0x56AA70`, `0x55ECC3`) when his kind (`inner + 0x14`, [`Place::kind`]) is on foot, and, while bit 12 of the flags is
    /// clear, the manager is told of him with 2 (`0x58D9B0`).
    pub fn leave_state_13(&mut self, own: &Own, world: &mut dyn MindWorld, out: &mut Vec<Command>) {
        self.at = own.pos;
        if self.kind == crate::agent::KIND_ON_FOOT {
            out.push(Command::Act(event::RADIO_OVER));
        }
        if self.flags & (1 << 12) == 0 {
            world.unported("what the manager is told as the state ends", 0x55_ECE5);
        }
    }

    /// `0x55EE50`, the leave of [`State::Stand`] and [`State::Kneel`]: he goes at the speed of a fight.
    fn leave_stand(&mut self, own: &Own) {
        self.at = own.pos;
        self.speed = own.speeds.fight;
    }

    /// `0x55F120`, the enter of [`State::Behind`].
    fn enter_behind(&mut self, own: &Own) {
        self.at = own.pos;
        self.flags &= !flag::BEHIND;
    }

    /// `0x55F390`, the enter of [`State::StepOut`]: the trigger stays up until he is out.
    fn enter_step_out(&mut self, own: &Own) {
        self.at = own.pos;
        self.flags &= !(flag::FIRES | flag::STEP_OUT);
    }

    /// `0x55F480`, the enter of [`State::Outside`].
    fn enter_outside(&mut self, own: &Own) {
        self.flags &= !flag::FIRED;
        self.at = own.pos;
    }

    /// `0x55F5C0`, the enter of [`State::StepIn`].
    fn enter_step_in(&mut self, own: &Own) {
        self.at = own.pos;
        self.flags &= !(flag::FIRES | flag::STEP_IN);
    }

    /// `0x55F700`, the leave of [`State::Dive`]: the place is no more his.
    fn leave_dive(&mut self, own: &Own) {
        self.at = own.pos;
        self.cover = None;
    }

    /// `0x55F7C0`, the enter of [`State::Popup`].
    fn enter_popup(&mut self, own: &Own) {
        self.up = Up::Down;
        self.at = own.pos;
    }

    /// `0x55FB20`, the enter of [`State::Kneel`].
    fn enter_kneel(&mut self, own: &Own) {
        self.at = own.pos;
        self.speed = own.speeds.fight;
        self.flags &= !flag::CALLED;
    }

    /// `0x55FCB0`, the enter of [`State::Prone`]: he lies.
    fn enter_prone(&mut self, own: &Own) {
        self.posture = 2;
        self.at = own.pos;
    }

    /// `0x55FCE0`, the leave of every state that has no more to do, and the enter of [`State::Lost`].
    fn here(&mut self, own: &Own) {
        self.at = own.pos;
    }

    /// `0x55F070`, the enter of [`State::GoTo`]: he goes to the place the record's `+0x10` holds, at the speed of a fight,
    /// whether or not he has the place (the bit of `cover`); then the call `0x56AF60` (hash `0xA2097691`).
    fn enter_goto(&mut self, own: &Own, world: &mut dyn MindWorld) {
        self.at = self.cover_at;
        // `0x55F0A8`
        world.unported("his call as he goes to his place", 0x55_F0A8);
        self.speed = own.speeds.fight;
    }

    /// `0x55F6B0`, the enter of [`State::Dive`]: the place of the record's `+0x10` is given up whether or not he has it
    /// (`0x5612E0`, [`Self::give_up`], for [`DIVED_FOR`]).
    fn enter_dive(&mut self, own: &Own) {
        self.flags &= !flag::DIVE;
        self.at = own.pos;
        self.flags &= !flag::FIRES;
        self.give_up(self.cover_at, DIVED_FOR);
    }

    /// `0x55F7F0`, the leave of [`State::Popup`]: the event that takes him out of cover (`0x56AA70`, `0xE2BC1DDE`).
    fn leave_popup(&mut self, own: &Own, out: &mut Vec<Command>) {
        self.at = own.pos;
        out.push(Command::Act(event::EXIT_COVER));
    }

    /// `0x560400`, the enter of [`State::Throw`]: nothing thrown or found yet, the wait of everybody before the next (the
    /// game's generator, twice, into `0x1175E0C`), the call `0x56AF60` (`0xCA1B7457`, `0x560499`) and, with something to
    /// throw (`+0x4EC`), `0x51DFA0` (`0x5604B9`).
    fn enter_throw(&mut self, own: &Own, world: &mut dyn MindWorld) {
        self.flags &= !flag::THROW;
        self.grenade = 0;
        *world.throw_wait() = world.unit() * ALL_BEGUN;
        self.throwing = Throwing::Begins;
        world.unported("his call before a grenade", 0x56_0499);
        if own.thrown.is_some() {
            world.unported("what he does with the grenade he has", 0x56_04B9);
        }
    }

    /// `0x5604D0`, the leave of [`State::Throw`]: what he has found is let go, the throw is made (`0x56AE00` with the
    /// direction and the speed of the lob), and the lob's direction and speed are zeroed; it does not write `at`. It writes
    /// `+0xA4` as 1, which the change of state zeroes straight after.
    fn leave_throw(&mut self, own: &Own, out: &mut Vec<Command>) {
        self.grenade = 0;
        self.throwing = Throwing::Grabs;
        if let Some(t) = own.thrown {
            out.push(Command::Throw { weapon: t.weapon, dir: self.lob.dir, speed: self.lob.speed });
        }
        self.lob.speed = 0.0;
        self.lob.dir = START_AT;
    }

    /// `0x560880`, the enter of [`State::StepAside`].
    fn enter_step_aside(&mut self) {
        self.side = Side::Open;
        self.asked = false;
        self.flags = (self.flags & !flag::STEPPED) | (1 << 1);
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
        self.flags & flag::AIMS == flag::AIMS && self.away == 0.0
    }

    /// `0x54CE33`..`0x54CE59`: he looks at his enemy, not at his place: bit 2, or bit 3 and no way to go.
    pub fn looks(&self) -> bool {
        self.flags & flag::LOOKS != 0 || (self.flags & (1 << 3) != 0 && self.away == 0.0)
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
        self.tick(dt);
        self.look_at = None;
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
            self.pass(dt);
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
                State::StepOut => self.run_step_out(own, out),
                State::Outside => self.outside(own, target, shot, world),
                State::StepIn => self.run_step_in(own, out),
                State::Dive => self.run_dive(own, out),
                State::Lost => {
                    let left = leave_cover(own, out);
                    self.run_lost(left);
                }
                State::Popup => self.popup(own, target, shot, was, world, out),
                State::Prone => self.prone(own, target, shot),
                State::TakeCover => self.take_cover(own, Some(target), out),
                State::RadioIn => self.radio_in(own, Some(target), world, out),
                State::Throw => self.throw(own, target, world, out),
                State::StepAside => self.step_aside(own, target, world, out),
            }
        }
        let Some((state, then)) = self.next.take() else { return };
        self.change(state, then, own, world, out);
    }

    /// `0x55F3C0` (run of StepOut): he stays where he is and steps out until the event has been taken and he is done
    /// with it. The event is posted whether or not the cover has one (`0x55F40D`; the port's `act` leaves out the post for
    /// an event 0, which the exe does not).
    fn run_step_out(&mut self, own: &Own, out: &mut Vec<Command>) {
        (self.at, self.away) = (own.pos, 0.0);
        let event = self.cover.map_or(0, |c| c.step_out);
        if !reloads(own) && self.act(flag::STEP_OUT, event, own.action == event, out) && !busy(own.action) {
            self.go(State::Outside, State::None);
        }
    }

    /// `0x55F5F0` (run of StepIn): the same, back in.
    fn run_step_in(&mut self, own: &Own, out: &mut Vec<Command>) {
        (self.at, self.away) = (own.pos, 0.0);
        let event = self.cover.map_or(0, |c| c.step_in);
        let was_in = self.flags & flag::STEP_IN != 0;
        if self.act(flag::STEP_IN, event, own.action == event || in_cover(own.stance), out) && was_in && !busy(own.action) {
            self.go(State::Behind, State::None);
        }
    }

    /// `0x55F730` (run of Dive): the dive's event, then on to the state after (`+0x78`, else Stand) through the table's
    /// go (`0x55DF30`; its body is behind a SecuROM jump, and the vectors show it leaves `+0x90` at 0).
    fn run_dive(&mut self, own: &Own, out: &mut Vec<Command>) {
        self.at = own.pos;
        let event = self.cover.map_or(0, |c| c.step_out);
        if self.act(flag::DIVE, event, own.action == event, out) && !busy(own.action) {
            self.go_on(State::Stand);
        }
    }

    /// `0x55FAD0` (run of Lost): `left` is what `0x561260` answered (the exe's `al`).
    fn run_lost(&mut self, left: bool) {
        self.search_wait = 0.0;
        if !left {
            self.go(State::Choose, State::None);
        }
    }

    /// `0x55EB30` (run of [`State::TakeCover`]): with no target he goes on to the state after this one, else to Choose; with
    /// one, and no event needed to get him out of a stance of cover (`0x561260`), he goes to the place behind something he has
    /// or finds (`0x55E2B0`), and while he has none and none is being looked for, he keeps his eyes on where the target was
    /// last, crouches when this has gone on or he has not got where he wants to, and goes on to the state after this one.
    fn take_cover(&mut self, own: &Own, target: Option<&Known>, out: &mut Vec<Command>) {
        self.take_cover_with(own, target, out, leave_cover, Place::seek);
    }

    /// [`Self::take_cover`] with `leave` as `0x561260` and `seek` as `0x55E2B0`, which `0x55EB30` calls.
    fn take_cover_with(
        &mut self,
        own: &Own,
        target: Option<&Known>,
        out: &mut Vec<Command>,
        leave: impl FnOnce(&Own, &mut Vec<Command>) -> bool,
        seek: impl FnOnce(&mut Place, &Own, &Known) -> bool,
    ) {
        let Some(target) = target else {
            self.go_on(State::Choose);
            return;
        };
        if leave(own, out) {
            return;
        }
        if self.cover.is_none() && !seek(self, own, target) {
            if self.search != Search::None {
                return;
            }
            self.flags &= !((1 << 1) | (1 << 2));
            self.look_at = Some(target.pos);
            if self.in_state > TAKE_COVER_CROUCHES_AFTER || self.away > TAKE_COVER_AWAY_CROUCHES_AFTER {
                self.posture = 1;
            }
            if self.then != State::None {
                self.go(self.then, State::None);
            }
            return;
        }
        self.go(State::GoTo, if self.then == State::None { State::Choose } else { self.then });
    }

    /// `0x55ECF0` (run of [`State::RadioIn`]), which Ghidra has in no function: with a target, and no event needed to get him
    /// out of a stance of cover (`0x561260`), the call `0x56A830` is made with his guid and the words `+0x50..+0x5C` of the
    /// target's record, which the port's [`Known`] holds no field for; on foot, the action [`RADIO_SETS_BIT_11`] sets bit 11 of
    /// the flags and any other makes him crouch and posts [`event::RADIO_RUNS`]; with bit 11 set and one of [`RADIO_ENDS_IN`]
    /// he goes to no state, with bit 12 clear; else bit 1 of the flags is cleared, bit 2 set and he looks at where the target
    /// was last.
    fn radio_in(&mut self, own: &Own, target: Option<&Known>, world: &mut dyn MindWorld, out: &mut Vec<Command>) {
        self.radio_in_with(own, target, world, out, leave_cover);
    }

    /// [`Self::radio_in`] with `leave` as `0x561260`.
    fn radio_in_with(&mut self, own: &Own, target: Option<&Known>, world: &mut dyn MindWorld, out: &mut Vec<Command>, leave: impl FnOnce(&Own, &mut Vec<Command>) -> bool) {
        let Some(target) = target else { return };
        if leave(own, out) {
            return;
        }
        world.unported("his call at the target's record's +0x50", 0x55_ED37);
        if self.kind == crate::agent::KIND_ON_FOOT {
            if RADIO_SETS_BIT_11.contains(&own.action) {
                self.flags |= 1 << 11;
            } else {
                self.posture = 1;
                out.push(Command::Act(event::RADIO_RUNS));
            }
            if self.flags & (1 << 11) != 0 && RADIO_ENDS_IN.contains(&own.action) {
                self.flags &= !(1 << 12);
                self.go(State::None, State::None);
                return;
            }
        }
        self.flags = (self.flags & !(1 << 1)) | (1 << 2);
        self.look_at = Some(target.pos);
    }

    /// `0x54D510`, the start of HumanTakeCover's fight: the record is cleared (`0x55DE60`), the state asked for is
    /// [`State::TakeCover`] with none after it, the posture 0, and the record's place and speed the agent's.
    pub fn start_take_cover(own: &Own) -> Place {
        let mut place = Place { was: own.pos, ..Place::default() };
        place.begin(own, State::TakeCover, State::None);
        place
    }

    /// `0x54DFD0`, the start of HumanRadioIn's fight: as [`Self::start_take_cover`], with [`State::RadioIn`] after the first.
    pub fn start_radio_in(own: &Own) -> Place {
        let mut place = Place { was: own.pos, ..Place::default() };
        place.begin(own, State::TakeCover, State::RadioIn);
        place
    }

    /// The part of `0x54D510` and `0x54DFD0` that works on the record: [`Self::init`], then `state` asked for with `then`
    /// after it, the posture 0, the place and the speed of a fight.
    fn begin(&mut self, own: &Own, state: State, then: State) {
        self.init();
        self.next = Some((state, then));
        self.posture = 0;
        self.at = own.pos;
        self.speed = own.speeds.fight;
    }

    /// `0x5614BF`..`0x56157F`: the waits (`+0xC0`, `+0xB4`, `+0xB0`, `+0xAC` and the four times of the places given up,
    /// `+0xF0`, `+0x100`, `+0x110`, `+0x120`) run down by the time of the frame (`inner + 0x508`).
    fn tick(&mut self, dt: f32) {
        for left in [&mut self.aside, &mut self.throw_wait, &mut self.search_wait, &mut self.look].into_iter().chain(self.given_up.iter_mut().map(|g| &mut g.1)) {
            *left -= dt;
        }
    }

    /// `0x5615F2`..`0x56163F`: the times he has been in the state (`+0x94`), held (`+0x9C`) and blind (`+0xA0`), before
    /// the run of the state.
    fn pass(&mut self, dt: f32) {
        self.in_state += dt;
        self.held += dt;
        self.blind += dt;
    }

    /// `0x561490` (body `0x52FCD3`..`0x5614A1`, the part after the run): the leave of the state he is in (the table's
    /// second word, `0x561654`), the new row with the times at 0, `flags |= 0xF`, the whole word `+0xA4` zeroed (the
    /// step, the climb and the throw are all in it), and the enter of the new one (the first word, `0x5616B0`).
    fn change(&mut self, state: State, then: State, own: &Own, world: &mut dyn MindWorld, out: &mut Vec<Command>) {
        match self.state {
            State::None | State::StepAside => {}
            State::Choose => self.leave_choose(own),
            State::Stand | State::Kneel => self.leave_stand(own),
            State::Dive => self.leave_dive(own),
            State::Popup => self.leave_popup(own, out),
            State::Throw => self.leave_throw(own, out),
            State::GoTo | State::Behind | State::StepOut | State::Outside | State::StepIn | State::Lost | State::Prone | State::TakeCover => self.here(own),
            State::RadioIn => self.leave_state_13(own, world, out),
        }
        (self.state, self.then) = (state, then);
        (self.in_state, self.away, self.held, self.blind) = (0.0, 0.0, 0.0, 0.0);
        self.flags |= flag::CHANGED;
        (self.side, self.up, self.throwing) = (Side::Open, Up::Down, Throwing::Begins);
        match state {
            State::None => {}
            State::GoTo => self.enter_goto(own, world),
            State::Behind => self.enter_behind(own),
            State::Lost => self.here(own),
            State::StepOut => self.enter_step_out(own),
            State::StepIn => self.enter_step_in(own),
            State::Outside => self.enter_outside(own),
            State::Dive => self.enter_dive(own),
            State::Popup => self.enter_popup(own),
            State::Choose => self.enter_choose(own, world),
            State::Stand => self.enter_stand(own),
            State::Kneel => self.enter_kneel(own),
            State::Prone => self.enter_prone(own),
            State::TakeCover => self.enter_state_12(own, world),
            State::RadioIn => self.enter_state_13(own, world),
            State::Throw => self.enter_throw(own, world),
            State::StepAside => self.enter_step_aside(),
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
                if let Some(c) = found {
                    self.cover_at = c.at;
                }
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

    /// `0x5612E0` (x360 `FUN_822C8370`): a place he does not take again for some time. Of the four rows with a time left
    /// the nearest to `at` (x and z only) is found by `comiss`, which is false for a NaN, and a row of the first four whose
    /// time is not above 0 is the free one (`0x5612E0..0x56148D`).
    fn give_up(&mut self, at: Vec3, time: f32) {
        let mut best = 0.0f32;
        let mut near = None;
        let mut free = None;
        for (i, g) in self.given_up.iter().enumerate() {
            if g.1 > 0.0 {
                let (dx, dz) = (g.0.x - at.x, g.0.z - at.z);
                let far = dx * dx + dz * dz;
                if near.is_none() || best > far {
                    best = far;
                    near = Some(i);
                }
            }
            if free.is_none() && g.1 <= 0.0 {
                free = Some(i);
            }
        }
        match (near, free) {
            (Some(i), _) if SAME_PLACE > best => self.given_up[i].1 = time,
            (_, Some(i)) => self.given_up[i] = (at, time),
            _ => {}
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

    /// Posts the event of the state until it `took` (the state's own bit of the flags is then set); whether it has. A place
    /// without the event never does.
    fn act(&mut self, bit: u32, event: u32, took: bool, out: &mut Vec<Command>) -> bool {
        if self.flags & bit == 0 && event != 0 {
            out.push(Command::Act(event));
            if took {
                self.flags |= bit;
            }
        }
        self.flags & bit != 0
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
            self.flags &= !flag::FIRES;
            if !self.act(flag::BEHIND, cover.behind, own.action == cover.behind || in_cover(own.stance), out) {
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
        if self.flags & flag::FIRED != 0 {
            if shot.over {
                if self.grenade(own, target, shot, world) {
                    self.go(State::Throw, State::StepIn);
                } else {
                    self.go(State::StepIn, State::None);
                }
            }
        } else if shot.down {
            self.flags |= flag::FIRED;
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
                self.flags |= flag::FIRES;
                if !down {
                    out.extend(self.cover.map(|c| Command::Act(c.behind)));
                    self.held = 0.0;
                } else if !busy(own.action) {
                    (self.up, self.held) = (Up::Waits, 0.0);
                }
            }
            Up::Waits => {
                self.flags &= !flag::FIRES;
                if self.held > DOWN_FOR && !hit {
                    self.up = Up::Rises;
                }
            }
            Up::Rises => {
                self.flags &= !flag::FIRES;
                if down {
                    out.push(Command::Act(event::EXIT_COVER));
                    self.held = 0.0;
                } else if !busy(own.action) {
                    (self.up, self.held) = (Up::Stands, 0.0);
                    self.flags &= !flag::FIRED;
                    if self.grenade(own, target, shot, world) {
                        self.go(State::Throw, State::Popup);
                    }
                }
            }
            Up::Stands => {
                self.flags |= flag::FIRES;
                let over = self.flags & flag::FIRED != 0 && shot.over;
                if shot.down {
                    self.flags |= flag::FIRED;
                }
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
            if self.flags & flag::THROW == 0 {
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
                self.flags |= flag::THROW;
                // `0x5606BF`..`0x5606E8`: the bit is set as the grab is the action, and `0x56AF60` is called (hash `0x4872AC15`)
                world.unported("his call as the grenade is in his hand", 0x56_06E8);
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
                // `0x55EF1B`..`0x55EF57`: once a stay, the bit `CALLED` (cleared by the enter) is set and `0x56AF60` is
                // called with the hash `0xBF0C1F5D`
                if self.flags & flag::CALLED == 0 {
                    self.flags |= flag::CALLED;
                    // the same call in the run of the kneel, at `0x55FC1D`
                    world.unported("his call at the place he is sent to", if self.state == State::Kneel { 0x55_FC1D } else { 0x55_EF57 });
                }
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
        if self.flags & flag::STEPPED == 0 {
            let step = if self.side == Side::Left { event::SIDESTEP_LEFT } else { event::SIDESTEP_RIGHT };
            out.push(Command::Act(step));
            if own.action == step || in_cover(own.stance) {
                self.flags |= flag::STEPPED;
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

/// Each function of the record against the exe's own bytes (`tests/fn_vectors/<va>.yaml`, run by `mercs2_probe fn-vectors`
/// on the PC v1.0 image into `<va>.vec`). The rows of the block that `Place` holds are [`ROWS`], the table of the module
/// doc as code; every other word of the block must come out as it went in, but for the words in `missing`, which the exe
/// writes and the port holds no field for (and what it writes there).
#[cfg(test)]
mod fn_vectors {
    use super::*;
    use crate::fn_vectors_support::{load, returned, word};
    use crate::mind::tests::{field, own, Field};

    /// The offsets of the block, and the bits of each word the port holds: the table of the module doc as code.
    pub(super) fn rows() -> Vec<(usize, u32)> {
        let mut rows = vec![(0x00, !0), (0x04, !0), (0x08, !0), (0x0C, !0), (0x10, !0), (0x14, !0), (0x18, !0), (0x5C, 1)];
        rows.extend([0x90, 0x98, 0xAC, 0xB0, 0xB4, 0xB8, 0xBC, 0xC0].map(|o| (o, !0)));
        // the lob (`+0xC4..+0xE0`), `+0xE0`, and the four places given up (`+0xE4..+0x124`, four words each)
        rows.extend((0xC4..0x124).step_by(4).map(|o| (o, !0)));
        rows.push((0x124, !0));
        rows
    }

    /// Which field holds the dword at `+0xA4`, which three states share.
    #[derive(Clone, Copy, PartialEq)]
    pub(super) enum A4 {
        Nobody,
        Up,
        Side,
        Throwing,
    }

    fn bits(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    /// The port's value for the row at `off`; `+0xA4` is whether it is not 0, `+0x124` has bit 4 from the search.
    pub(super) fn project(p: &Place, off: usize, a4: A4) -> u32 {
        match off {
            0x00 => p.at.x.to_bits(),
            0x04 => p.at.y.to_bits(),
            0x08 => p.at.z.to_bits(),
            0x0C => p.speed.to_bits(),
            0x10 => p.cover_at.x.to_bits(),
            0x14 => p.cover_at.y.to_bits(),
            0x18 => p.cover_at.z.to_bits(),
            0x5C => u32::from(p.cover.is_some()),
            0x90 => p.posture,
            0x98 => p.away.to_bits(),
            0xA4 => u32::from(match a4 {
                A4::Up => p.up != Up::Down,
                A4::Side => p.side != Side::Open,
                A4::Throwing => p.throwing != Throwing::Begins,
                A4::Nobody => unreachable!("no owner of +0xA4"),
            }),
            0xAC => p.look.to_bits(),
            0xB0 => p.search_wait.to_bits(),
            0xB4 => p.throw_wait.to_bits(),
            0xB8 => p.wait.to_bits(),
            0xBC => u32::from(p.asked),
            0xC0 => p.aside.to_bits(),
            0xC4 => p.lob.dir.x.to_bits(),
            0xC8 => p.lob.dir.y.to_bits(),
            0xCC => p.lob.dir.z.to_bits(),
            0xD0 => p.lob.off.x.to_bits(),
            0xD4 => p.lob.off.y.to_bits(),
            0xD8 => p.lob.off.z.to_bits(),
            0xDC => p.lob.speed.to_bits(),
            0xE0 => p.grenade,
            0xE4..=0x120 => {
                let (g, k) = ((off - 0xE4) / 16, (off - 0xE4) % 16 / 4);
                [p.given_up[g].0.x.to_bits(), p.given_up[g].0.y.to_bits(), p.given_up[g].0.z.to_bits(), p.given_up[g].1.to_bits()][k]
            }
            0x124 => p.flags | (u32::from(p.search != Search::None) << 4),
            _ => unreachable!("no row at {off:#x}"),
        }
    }

    /// The exe's word for the row at `off`, in the same terms as [`project`].
    pub(super) fn exe(b: &[u8], off: usize) -> u32 {
        match off {
            0x5C => word(b, off) & 1,
            0xA4 => u32::from(word(b, off) != 0),
            0xBC => u32::from(word(b, off) != 0),
            _ => word(b, off),
        }
    }

    /// A place as the exe's block says it is (what the rows hold; the rest is how `Place::default` leaves it).
    pub(super) fn place_of(b: &[u8], a4: A4) -> Place {
        let cover = Cover {
            at: Vec3::ZERO,
            out_at: Vec3::ZERO,
            object: 0,
            step_in: word(b, 0x3C),
            behind: 0,
            step_out: word(b, 0x48),
            faces: None,
            way: Way::None,
        };
        let mut p = Place {
            at: Vec3::new(bits(b, 0x00), bits(b, 0x04), bits(b, 0x08)),
            speed: bits(b, 0x0C),
            cover: (b[0x5C] & 1 != 0).then_some(cover),
            cover_at: Vec3::new(bits(b, 0x10), bits(b, 0x14), bits(b, 0x18)),
            posture: word(b, 0x90),
            away: bits(b, 0x98),
            look: bits(b, 0xAC),
            search_wait: bits(b, 0xB0),
            throw_wait: bits(b, 0xB4),
            wait: bits(b, 0xB8),
            aside: bits(b, 0xC0),
            lob: Lob {
                dir: Vec3::new(bits(b, 0xC4), bits(b, 0xC8), bits(b, 0xCC)),
                off: Vec3::new(bits(b, 0xD0), bits(b, 0xD4), bits(b, 0xD8)),
                speed: bits(b, 0xDC),
            },
            grenade: word(b, 0xE0),
            given_up: std::array::from_fn(|g| {
                let o = 0xE4 + 16 * g;
                (Vec3::new(bits(b, o), bits(b, o + 4), bits(b, o + 8)), bits(b, o + 12))
            }),
            asked: word(b, 0xBC) != 0,
            flags: word(b, 0x124) & !(1 << 4),
            search: if word(b, 0x124) & (1 << 4) != 0 { Search::Done(None) } else { Search::None },
            ..Place::default()
        };
        let set = word(b, 0xA4) != 0;
        match a4 {
            A4::Up => p.up = if set { Up::Waits } else { Up::Down },
            A4::Side => p.side = if set { Side::Left } else { Side::Open },
            A4::Throwing => p.throwing = if set { Throwing::Grabs } else { Throwing::Begins },
            A4::Nobody => {}
        }
        p
    }

    /// The agent as `src` says (`+0x280..` his position, `+0x9A8` the speed of a fight).
    pub(super) fn own_of(src: Option<&Vec<u8>>) -> Own {
        let mut o = own();
        if let Some(s) = src {
            o.pos = Vec3::new(bits(s, 640), bits(s, 644), bits(s, 648));
            (o.action, o.stance) = (word(s, 0x0C), word(s, 0x10));
            // `+0x4EC`, what he has to throw: only whether it is set is read by the items tested
            o.thrown = (word(s, 0x4EC) != 0).then_some(crate::mind::ThrownFacts { weapon: 0, held: false, free: false, in_hand: false });
            if s.len() > 2472 {
                o.speeds.fight = bits(s, 2472);
            }
        }
        o
    }

    /// Run `act` on every case of the vectors in `text` and compare it with what the exe left in the block.
    fn check(va: &str, text: &str, cases: usize, a4: A4, missing: &[(usize, u32)], lcg: bool, act: impl Fn(&mut Place, &Own, &mut Field)) {
        check_with(va, text, cases, Opts { a4, missing, lcg, held: &[], post: &|_, _| {}, setup: &|_, _| {}, fields: &|_, _| {} }, act);
    }

    /// The state of a row of the table by its id (`+0x74`, `+0x78`, `+0x88`, `+0x8C`).
    fn state_of(id: u32) -> State {
        use State::*;
        [None, Choose, Stand, GoTo, Behind, StepOut, Outside, StepIn, Dive, Lost, Kneel, Prone, Throw, StepAside, Popup].into_iter().find(|s| s.id() == id).unwrap_or_default()
    }

    /// What a test says besides the rows: `held` are words of the block that the port holds as state and `post` compares
    /// with the exe's block after the call.
    struct Opts<'a> {
        a4: A4,
        missing: &'a [(usize, u32)],
        lcg: bool,
        held: &'a [usize],
        post: &'a dyn Fn(&Place, &[u8]),
        /// Sets the port's place from the block before the call, for what [`place_of`] leaves out.
        setup: &'a dyn Fn(&mut Place, &[u8]),
        /// Compares what the port holds outside the place (the field) with the case's captured outputs.
        fields: &'a dyn Fn(&mut Field, &[Vec<u8>]),
    }

    /// [`check`] with [`Opts`].
    fn check_with(va: &str, text: &str, cases: usize, opts: Opts, act: impl Fn(&mut Place, &Own, &mut Field)) {
        let Opts { a4, missing, lcg, held, post, setup, fields } = opts;
        let rows = rows();
        let v = load(text, &format!("0x{va}"));
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (cases, 0), "{va}: cases");
        for c in ok {
            let (before, after) = (&c.inputs[0], &c.outputs[0]);
            let own = own_of(c.inputs.get(1));
            let mut place = place_of(before, a4);
            setup(&mut place, before);
            let mut f = field();
            if lcg {
                f.lcg = Some(mercs2_core::random::Lcg::new(c.input_u32(2)));
            }
            act(&mut place, &own, &mut f);
            for &(off, mask) in &rows {
                assert_eq!(project(&place, off, a4), exe(after, off), "{va} case {}: +{off:#x}", c.index);
                assert_eq!((word(before, off) ^ word(after, off)) & !mask, 0, "{va} case {}: +{off:#x} outside the port's bits", c.index);
            }
            if a4 != A4::Nobody {
                assert_eq!(project(&place, 0xA4, a4), exe(after, 0xA4), "{va} case {}: +0xa4", c.index);
            }
            post(&place, after);
            fields(&mut f, &c.outputs);
            if lcg {
                let state = f.lcg.expect("the generator is kept").state;
                assert_eq!(state, word(&c.outputs[1], 0), "{va} case {}: generator", c.index);
            }
            for off in (0..0x130).step_by(4) {
                if rows.iter().any(|r| r.0 == off) || (off == 0xA4 && a4 != A4::Nobody) || held.contains(&off) {
                    continue;
                }
                match missing.iter().find(|m| m.0 == off) {
                    Some(&(_, value)) => assert_eq!(word(after, off), value, "{va} case {}: +{off:#x} is written as the exe does", c.index),
                    None => assert_eq!(word(before, off), word(after, off), "{va} case {}: +{off:#x} is not in the port and changed", c.index),
                }
            }
        }
    }

    #[test]
    fn fn_0055de60_init() {
        // `missing`: +0x60, +0x64, +0xA8 and +0xE0 are written 0 and the port holds no field for them (handover: missing
        // state). The port holds the state, `then` and `next`, so those words are compared with what `init` left in them:
        // the cleared state (enter, leave, run at `+0x68..+0x70`; `0x55DE60` leaves the id at `+0x74` as it was, which the
        // unchanged-words check proves), `then` at `+0x78`, and `next` (the row of Choose, its `then`) at `+0x7C..+0x8C`.
        let held = [0x68, 0x6C, 0x70, 0x78, 0x7C, 0x80, 0x84, 0x88, 0x8C];
        let post = |p: &Place, after: &[u8]| {
            let state = p.state.row();
            let (next, then) = p.next.map_or(([0; 4], State::None), |(s, t)| (s.row(), t));
            let expect = [
                (0x68, state[0]),
                (0x6C, state[1]),
                (0x70, state[2]),
                (0x78, p.then.id()),
                (0x7C, next[0]),
                (0x80, next[1]),
                (0x84, next[2]),
                (0x88, next[3]),
                (0x8C, then.id()),
            ];
            for (off, port) in expect {
                assert_eq!(port, word(after, off), "+{off:#x}");
            }
        };
        check_with(
            "0055de60",
            include_str!("../tests/fn_vectors/0055de60.vec"),
            302,
            Opts { a4: A4::Nobody, missing: &[(0x60, 0), (0x64, 0), (0xA8, 0)], lcg: false, held: &held, post: &post, setup: &|_, _| {}, fields: &|_, _| {} },
            |p, _, _| p.init(),
        );
    }

    /// Run `act` as a run function of a state: the block as the spec's fields (all zero but the ones set), the callee that
    /// posts an event stubbed to a return and `0x559C90` (busy) to "his action is `0x3B811F2C`", the first of [`BUSY`]. The
    /// words `+0x7C..+0x8C` are the next row the exe wrote, which the port holds in `next`.
    fn check_run(va: &str, text: &str, cases: usize, act: impl Fn(&mut Place, &Own, &mut Field, &mut Vec<Command>)) {
        let post = |p: &Place, after: &[u8]| {
            let next = p.next.map_or(([0; 4], State::None), |(s, t)| (s.row(), t));
            for (off, port) in [(0x7C, next.0[0]), (0x80, next.0[1]), (0x84, next.0[2]), (0x88, next.0[3]), (0x8C, next.1.id())] {
                assert_eq!(port, word(after, off), "+{off:#x}");
            }
        };
        let setup = |p: &mut Place, b: &[u8]| {
            p.next = None;
            p.then = state_of(word(b, 0x78));
        };
        check_with(
            va,
            text,
            cases,
            Opts { a4: A4::Nobody, missing: &[], lcg: false, held: &[0x7C, 0x80, 0x84, 0x88, 0x8C], post: &post, setup: &setup, fields: &|_, _| {} },
            |p, o, f| act(p, o, f, &mut Vec::new()),
        );
    }

    /// `0x55F3C0` with `0x56AA70` and `0x559C90` stubbed (the first returns, the second answers busy for the action
    /// `0x3B811F2C`). The vectors do not vary the event of the cover (it is non-zero), the cover (it is valid) or a reload
    /// action of the weapon, so what the run does for those is not compared.
    #[test]
    fn fn_0055f3c0_run_step_out_stubbed_callees() {
        check_run("0055f3c0", include_str!("../tests/fn_vectors/0055f3c0.vec"), 24, |p, o, _, out| p.run_step_out(o, out));
    }

    /// `0x55F5F0` with `0x56AA70` and `0x559C90` stubbed as for `0x55F3C0`. The vectors do not vary the event of the cover
    /// (non-zero), the cover (valid) or a reload action.
    #[test]
    fn fn_0055f5f0_run_step_in_stubbed_callees() {
        check_run("0055f5f0", include_str!("../tests/fn_vectors/0055f5f0.vec"), 24, |p, o, _, out| p.run_step_in(o, out));
    }

    /// `0x55F730` with `0x56AA70` and `0x559C90` stubbed as for `0x55F3C0`. The vectors do not vary the event of the cover
    /// (non-zero), the cover (valid) or a reload action.
    #[test]
    fn fn_0055f730_run_dive_stubbed_callees() {
        check_run("0055f730", include_str!("../tests/fn_vectors/0055f730.vec"), 24, |p, o, _, out| p.run_dive(o, out));
    }

    /// `0x55FAD0` with `0x56AA70`, `0x559C90` and `0x561260` stubbed: the last answers 0 in one set of vectors and 1 in the
    /// other (`_b`), which the port takes as `left`. The vectors do not vary the event of the cover (non-zero), the cover
    /// (valid) or a reload action.
    #[test]
    fn fn_0055fad0_run_lost_stubbed_callees() {
        check_run("0055fad0", include_str!("../tests/fn_vectors/0055fad0.vec"), 12, |p, _, _, _| p.run_lost(false));
        check_run("0055fad0", include_str!("../tests/fn_vectors/0055fad0_b.vec"), 12, |p, _, _, _| p.run_lost(true));
    }

    /// `0x54CE33`..`0x54CE59` read as code: `test al,4; jne yes; test al,8; je no; ucomiss [+0x98],0; jnp yes`, where `jnp`
    /// is taken when the compare says equal (the flags of `lahf; test ah,0x44` leave PF clear only for ZF = 1, PF = 0).
    #[test]
    fn looks_is_bit_2_or_bit_3_with_no_way_to_go() {
        for flags in 0..16u32 {
            for away in [0.0f32, -0.0, 0.5, f32::NAN] {
                let p = Place { flags, away, ..Place::default() };
                let (b2, b3) = (flags & 4 != 0, flags & 8 != 0);
                assert_eq!(p.looks(), b2 || (b3 && away == 0.0), "flags {flags:#x} away {away}");
            }
        }
    }

    /// `0x561490` with `+0x70` set to a bare return (patched in the spec) and the posture the agent's: the waits run
    /// down, the times of the state run up, and when a next row is set the state changes (its leave, the row, the times
    /// at 0, `flags |= 0xF`, `+0xA4` zeroed, its enter). The post `0x561490` leaves `+0x88` (the id of the next row) as it
    /// was, which the unchanged-words check proves.
    #[test]
    fn fn_00561490_think() {
        let held = [0x68, 0x6C, 0x70, 0x74, 0x78, 0x7C, 0x80, 0x84, 0x8C, 0x94, 0x9C, 0xA0];
        let post = |p: &Place, after: &[u8]| {
            let state = p.state.row();
            // the spec patches the run of the state he is in to a bare return at 0x5612D3 (no row of the table runs there)
            let run = if word(after, 0x70) == 0x5612D3 && p.state != State::None { 0x5612D3 } else { state[2] };
            for (off, port) in [(0x68, state[0]), (0x6C, state[1]), (0x70, run), (0x74, state[3]), (0x78, p.then.id()), (0x7C, 0), (0x80, 0), (0x84, 0), (0x8C, 0)] {
                assert_eq!(port, word(after, off), "+{off:#x}");
            }
            for (off, port) in [(0x94, p.in_state), (0x9C, p.held), (0xA0, p.blind)] {
                assert_eq!(port.to_bits(), word(after, off), "+{off:#x}");
            }
            // `+0xA4` is one word the step, the climb and the throw share: the three fields of the port are all set or all
            // clear as the word is
            let set = word(after, 0xA4) != 0;
            assert_eq!((p.side != Side::Open, p.up != Up::Down, p.throwing != Throwing::Begins), (set, set, set), "+0xa4 in the three fields");
        };
        let setup = |p: &mut Place, b: &[u8]| {
            if word(b, 0x70) != 0 {
                p.state = state_of(word(b, 0x74));
            }
            if word(b, 0xA4) != 0 {
                (p.side, p.up, p.throwing) = (Side::Left, Up::Waits, Throwing::Grabs);
            }
            p.then = state_of(word(b, 0x78));
            p.in_state = bits(b, 0x94);
            p.held = bits(b, 0x9C);
            p.blind = bits(b, 0xA0);
            p.next = (word(b, 0x84) != 0).then(|| (state_of(word(b, 0x88)), state_of(word(b, 0x8C))));
        };
        check_with(
            "00561490",
            include_str!("../tests/fn_vectors/00561490.vec"),
            435,
            Opts { a4: A4::Side, missing: &[(0x60, 0), (0x64, 0), (0xA8, 0)], lcg: true, held: &held, post: &post, setup: &setup, fields: &|_, _| {} },
            |p, o, f| {
                p.tick(0.25);
                if p.state != State::None {
                    p.pass(0.25);
                }
                if let Some((state, then)) = p.next.take() {
                    p.change(state, then, o, f, &mut Vec::new());
                }
            },
        );
    }

    #[test]
    fn fn_0055e850_enter_choose() {
        check("0055e850", include_str!("../tests/fn_vectors/0055e850.vec"), 359, A4::Nobody, &[], true, |p, o, f| p.enter_choose(o, f));
    }

    #[test]
    fn fn_0055e8f0_leave_choose() {
        check("0055e8f0", include_str!("../tests/fn_vectors/0055e8f0.vec"), 358, A4::Nobody, &[], false, |p, o, _| p.leave_choose(o));
    }

    #[test]
    fn fn_0055ee20_enter_stand() {
        check("0055ee20", include_str!("../tests/fn_vectors/0055ee20.vec"), 358, A4::Nobody, &[], false, |p, o, _| p.enter_stand(o));
    }

    #[test]
    fn fn_0055ee50_leave_stand() {
        check("0055ee50", include_str!("../tests/fn_vectors/0055ee50.vec"), 372, A4::Nobody, &[], false, |p, o, _| p.leave_stand(o));
    }

    #[test]
    fn fn_0055f120_enter_behind() {
        check("0055f120", include_str!("../tests/fn_vectors/0055f120.vec"), 358, A4::Nobody, &[], false, |p, o, _| p.enter_behind(o));
    }

    #[test]
    fn fn_0055f390_enter_step_out() {
        check("0055f390", include_str!("../tests/fn_vectors/0055f390.vec"), 358, A4::Nobody, &[], false, |p, o, _| p.enter_step_out(o));
    }

    #[test]
    fn fn_0055f480_enter_outside() {
        check("0055f480", include_str!("../tests/fn_vectors/0055f480.vec"), 358, A4::Nobody, &[], false, |p, o, _| p.enter_outside(o));
    }

    #[test]
    fn fn_0055f5c0_enter_step_in() {
        check("0055f5c0", include_str!("../tests/fn_vectors/0055f5c0.vec"), 358, A4::Nobody, &[], false, |p, o, _| p.enter_step_in(o));
    }

    #[test]
    fn fn_005604d0_leave_throw() {
        check("005604d0", include_str!("../tests/fn_vectors/005604d0.vec"), 375, A4::Throwing, &[], false, |p, o, _| {
            p.leave_throw(o, &mut Vec::new())
        });
    }

    #[test]
    fn fn_0055f7f0_leave_popup() {
        check("0055f7f0", include_str!("../tests/fn_vectors/0055f7f0.vec"), 375, A4::Nobody, &[], false, |p, o, _| {
            let mut out = Vec::new();
            p.leave_popup(o, &mut out);
            assert_eq!(out, vec![Command::Act(event::EXIT_COVER)]);
        });
    }

    #[test]
    fn fn_0055f6b0_enter_dive() {
        check("0055f6b0", include_str!("../tests/fn_vectors/0055f6b0.vec"), 375, A4::Nobody, &[], false, |p, o, _| p.enter_dive(o));
    }

    #[test]
    fn fn_0055f070_enter_goto() {
        check("0055f070", include_str!("../tests/fn_vectors/0055f070.vec"), 375, A4::Nobody, &[], false, |p, o, f| p.enter_goto(o, f));
    }

    /// The wait of everybody before the next throw (`0x1175E0C`) the exe left, against the port's `throw_wait`.
    fn same_wait(f: &mut Field, outputs: &[Vec<u8>]) {
        assert_eq!(f.throw_wait().to_bits(), word(&outputs[2], 0), "the wait before the next throw");
    }

    /// `+0x4EC` is 0 in these vectors, so `0x51DFA0` does not run.
    #[test]
    fn fn_00560400_enter_throw() {
        check_with(
            "00560400",
            include_str!("../tests/fn_vectors/00560400.vec"),
            376,
            Opts { a4: A4::Throwing, missing: &[], lcg: true, held: &[], post: &|_, _| {}, setup: &|_, _| {}, fields: &same_wait },
            |p, o, f| p.enter_throw(o, f),
        );
    }

    /// `+0x4EC` is 1 in these vectors: `0x51DFA0` runs in the exe, and the port logs it as unported (`0x5604B9`) and
    /// does what the caller does with nothing from it. The rows of the block, the wait and the generator agree, which
    /// shows `0x51DFA0` writes none of them; what it writes elsewhere (the thrown weapon's record) is not compared.
    #[test]
    fn fn_00560400_enter_throw_with_a_grenade() {
        check_with(
            "00560400",
            include_str!("../tests/fn_vectors/00560400_b.vec"),
            377,
            Opts { a4: A4::Throwing, missing: &[], lcg: true, held: &[], post: &|_, _| {}, setup: &|_, _| {}, fields: &same_wait },
            |p, o, f| p.enter_throw(o, f),
        );
    }

    #[test]
    fn fn_0055f700_leave_dive() {
        check("0055f700", include_str!("../tests/fn_vectors/0055f700.vec"), 358, A4::Nobody, &[], false, |p, o, _| p.leave_dive(o));
    }

    #[test]
    fn fn_0055f7c0_enter_popup() {
        check("0055f7c0", include_str!("../tests/fn_vectors/0055f7c0.vec"), 358, A4::Up, &[], false, |p, o, _| p.enter_popup(o));
    }

    #[test]
    fn fn_0055fb20_enter_kneel() {
        check("0055fb20", include_str!("../tests/fn_vectors/0055fb20.vec"), 372, A4::Nobody, &[], false, |p, o, _| p.enter_kneel(o));
    }

    #[test]
    fn fn_0055fcb0_enter_prone() {
        check("0055fcb0", include_str!("../tests/fn_vectors/0055fcb0.vec"), 358, A4::Nobody, &[], false, |p, o, _| p.enter_prone(o));
    }

    #[test]
    fn fn_0055fce0_leave_here() {
        check("0055fce0", include_str!("../tests/fn_vectors/0055fce0.vec"), 358, A4::Nobody, &[], false, |p, o, _| p.here(o));
    }

    #[test]
    fn fn_00560880_enter_step_aside() {
        check("00560880", include_str!("../tests/fn_vectors/00560880.vec"), 304, A4::Side, &[], false, |p, _, _| p.enter_step_aside());
    }
}

/// The functions of the states with ids 12 and 13 against the exe's own bytes (`tests/fn_vectors/<va>.yaml`). They use the
/// block mapping of [`fn_vectors`]; the calls the exe makes (stubbed in the specs) are decoded from the vectors and compared
/// with what the port logs as unported.
#[cfg(test)]
mod fn_vectors_i2_ai_02 {
    use super::fn_vectors::{exe, own_of, place_of, project, rows, A4};
    use super::*;
    use crate::fn_vectors_support::{load, returned, word};

    /// A world that answers nothing and records the addresses the port logs as unported.
    #[derive(Default)]
    pub(super) struct Recorder {
        pub(super) logged: Vec<u32>,
        wait: f32,
    }

    impl MindWorld for Recorder {
        fn throw_wait(&mut self) -> &mut f32 {
            &mut self.wait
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
        fn in_the_way(&mut self, _: u32, _: u32, _: Vec3, _: Vec3) -> Option<crate::search::Struck> {
            None
        }
        fn claim(&mut self, _: u32, _: &Cover, _: f32) -> bool {
            true
        }
        fn claim_seat(&mut self, _: u32, _: u32, _: f32, _: f32) -> bool {
            true
        }
        fn unit(&mut self) -> f32 {
            0.0
        }
        fn draw(&mut self) -> u32 {
            0
        }
        fn unported(&mut self, _: &'static str, address: u32) {
            self.logged.push(address);
        }
        fn drop_zones(&mut self) -> std::rc::Rc<std::cell::RefCell<crate::drop_zone::DropZoneQueue>> {
            Default::default()
        }
        fn ray(&mut self, _: Vec3, _: Vec3, _: u32, _: u32) -> Option<crate::search::Struck> {
            None
        }
        fn sweep_box(&mut self, _: Vec3, _: mercs2_core::glam::Quat, _: Vec3, _: Vec3, _: u32, _: &[u32]) -> Option<crate::search::Struck> {
            None
        }
        fn seat_arc_covers(&mut self, _: u32, _: &Known, _: f32) -> bool {
            true
        }
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    pub(super) fn signalling(w: u32) -> bool {
        w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 && w & 0x0040_0000 == 0
    }

    /// The x87 `fld m32` quiets a signalling NaN and the harness's emulator keeps its bits (BRIEF_LANE, "Signalling NaNs"): on
    /// a row whose copied floats include one, a NaN word of either side is compared with its top mantissa bit set.
    pub(super) fn same_float(snan_row: bool, exe: u32, port: u32) -> bool {
        let quiet = |w: u32| if snan_row && w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 { w | 0x0040_0000 } else { w };
        quiet(exe) == quiet(port)
    }

    /// The calls the exe's stubs recorded in one case: per call the stub's index, the return address, and `words[stub]` words.
    pub(super) fn calls(bytes: &[u8], words: &[usize]) -> Vec<(u32, Vec<u32>)> {
        let n = word(bytes, 0) as usize;
        let mut at = 4;
        let mut out = Vec::new();
        for _ in 0..n {
            let stub = word(bytes, at);
            let args = (0..words[stub as usize]).map(|i| word(bytes, at + 8 + 4 * i)).collect();
            at += 8 + 4 * words[stub as usize];
            out.push((stub, args));
        }
        assert_eq!(at, bytes.len(), "the calls output is read to its end");
        out
    }

    /// Run `act` on every case of the vectors; the block's rows are compared with the exe's, every other word must be as it
    /// was, and `with_calls` gets the exe's calls and what the port logged.
    fn check(va: &str, text: &str, cases: usize, act: impl Fn(&mut Place, &Own, &mut Recorder), mut with_calls: impl FnMut(&[u8], &[u8], &Own, &[u32])) {
        let rows = rows();
        let v = load(text, &format!("0x{va}"));
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (cases, 0), "{va}: cases");
        for c in ok {
            let (before, src, after) = (&c.inputs[0], &c.inputs[1], &c.outputs[0]);
            let mut own = own_of(Some(src));
            own.guid = word(src, 0x27C);
            own.speeds.after = f32::from_bits(word(src, 0x9A4));
            let mut place = place_of(before, A4::Nobody);
            let mut world = Recorder::default();
            act(&mut place, &own, &mut world);
            let copied = [word(src, 640), word(src, 644), word(src, 648), word(src, 0x9A4)];
            let snan_row = copied.iter().any(|w| signalling(*w));
            for &(off, _) in &rows {
                let (port, want) = (project(&place, off, A4::Nobody), exe(after, off));
                let floats = matches!(off, 0x00 | 0x04 | 0x08 | 0x0C);
                assert!(if floats { same_float(snan_row, want, port) } else { port == want }, "{va} case {}: +{off:#x} port {port:#x} exe {want:#x}", c.index);
            }
            for off in (0..0x130).step_by(4) {
                if !rows.iter().any(|r| r.0 == off) {
                    assert_eq!(word(before, off), word(after, off), "{va} case {}: +{off:#x} is not in the port and changed", c.index);
                }
            }
            with_calls(before, &c.outputs[1], &own, &world.logged);
        }
    }

    /// `0x55EAB0` with `0x56AF60` stubbed: one call, the hash `0xA2097691`, his guid and six zeros; the port logs it once.
    #[test]
    fn fn_0055eab0_enter_state_12_stubbed_call() {
        check(
            "0055eab0",
            include_str!("../tests/fn_vectors/0055eab0.vec"),
            106,
            |p, o, w| p.enter_state_12(o, w),
            |_, out, own, logged| {
                assert_eq!(calls(out, &[8]), vec![(0, vec![own.guid, 0xA209_7691, 0, 0, 0, 0, 0, 0])]);
                assert_eq!(logged, [0x55_EB17]);
            },
        );
    }

    /// `0x55EC30` with `0x58D9B0` stubbed: one call with the manager, his guid and 1; the port logs it once.
    #[test]
    fn fn_0055ec30_enter_state_13_stubbed_call() {
        check(
            "0055ec30",
            include_str!("../tests/fn_vectors/0055ec30.vec"),
            85,
            |p, o, w| p.enter_state_13(o, w),
            |_, out, own, logged| {
                let c = calls(out, &[3]);
                assert_eq!(c.len(), 1);
                assert_eq!(&c[0].1[1..], [own.guid, 1]);
                assert_eq!(logged, [0x55_EC84]);
            },
        );
    }
}

/// The states with ids 12 and 13 of the place record and the starts of the fights that use them, against the exe's own bytes
/// (`tests/fn_vectors/<va>*.yaml`). The callees the specs stub or poke (`0x561260` answers 0 or 1, `0x55E2B0` likewise, `0x56A830`
/// and `0x56AA70` record their calls) are given to the port's functions as what they answered.
#[cfg(test)]
mod fn_vectors_r2_place_cover {
    use super::fn_vectors::{exe, own_of, place_of, project, rows, A4};
    use super::fn_vectors_i2_ai_02::{calls, same_float, signalling, Recorder};
    use super::*;
    use crate::fn_vectors_support::{load, returned, word};
    use crate::mind::tests::{known, own};

    fn bits(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    /// The state of a row of the table by its id (`+0x74`, `+0x78`, `+0x88`, `+0x8C`); ids the port has no state for are none.
    fn state_of(id: u32) -> State {
        use State::*;
        [None, Choose, Stand, GoTo, Behind, StepOut, Outside, StepIn, Dive, Lost, Kneel, Prone, TakeCover, RadioIn, Throw, StepAside, Popup]
            .into_iter()
            .find(|s| s.id() == id)
            .unwrap_or_default()
    }

    /// The row the exe writes to `+0x7C..+0x8C` for a state asked for: the table's own first row for none.
    fn row_of(state: State) -> [u32; 4] {
        if state == State::None {
            [0x848E30, 0x848E30, 0x848E30, 0]
        } else {
            state.row()
        }
    }

    /// The words the port holds as `next`, `then` and the posture against the exe's `+0x7C..+0x8C` and `+0x90` after the call.
    fn same_next(p: &Place, after: &[u8], va: &str, case: u32) {
        let (state, then) = p.next.unwrap_or((State::None, State::None));
        let row = if p.next.is_some() { row_of(state) } else { [0; 4] };
        let then = if p.next.is_some() { then.id() } else { 0 };
        for (i, off) in [0x7C, 0x80, 0x84, 0x88].into_iter().enumerate() {
            assert_eq!(row[i], word(after, off), "{va} case {case}: +{off:#x}");
        }
        assert_eq!(then, word(after, 0x8C), "{va} case {case}: +0x8c");
    }

    /// Every row of the place block, the next row and the words nothing in the port holds: the block `after` is the exe's.
    fn same_block(p: &Place, before: &[u8], after: &[u8], va: &str, case: u32, snan_row: bool, moves: &[usize]) {
        for (off, _) in rows() {
            let (port, want) = (project(p, off, A4::Nobody), exe(after, off));
            let floats = matches!(off, 0x00 | 0x04 | 0x08 | 0x0C);
            assert!(if floats { same_float(snan_row, want, port) } else { port == want }, "{va} case {case}: +{off:#x} port {port:#x} exe {want:#x}");
        }
        same_next(p, after, va, case);
        for off in (0..0x130).step_by(4) {
            let held = rows().iter().any(|r| r.0 == off) || (0x7C..=0x8C).contains(&off) || moves.contains(&off);
            if !held {
                assert_eq!(word(before, off), word(after, off), "{va} case {case}: +{off:#x} is not in the port and changed");
            }
        }
    }

    /// The target's record the port gets for the three words the exe's spec set (`+0x08`, `+0x0C`, `+0x10`).
    fn target_of(b: &[u8]) -> crate::mind::Known {
        crate::mind::Known { pos: Vec3::new(bits(b, 8), bits(b, 0xC), bits(b, 0x10)), ..known() }
    }

    /// A place as the exe's block says it is, with what [`place_of`] leaves: `then`, the time in the state, no next row.
    fn place_from(b: &[u8]) -> Place {
        let mut p = place_of(b, A4::Nobody);
        p.then = state_of(word(b, 0x78));
        p.in_state = bits(b, 0x94);
        p.next = None;
        p
    }

    /// The agent's look point `+0x74..+0x80` against what the port says it wrote: unchanged when it says nothing.
    fn same_look(p: &Place, agent_in: &[u8], agent_out: &[u8], snan: bool, va: &str, case: u32) {
        for off in (0..agent_in.len()).step_by(4) {
            let k = (0x74..0x80).contains(&off).then(|| (off - 0x74) / 4);
            let (want, port) = match (k, p.look_at) {
                (Some(i), Some(v)) => (word(agent_out, off), v.to_array()[i].to_bits()),
                _ => (word(agent_out, off), word(agent_in, off)),
            };
            assert!(same_float(snan && k.is_some(), want, port), "{va} case {case}: the agent's +{off:#x} port {port:#x} exe {want:#x}");
        }
    }

    /// `0x55EB30` over one vectors file. `leave` and `seek` are what the poked `0x561260` and `0x55E2B0` answer (the
    /// port's functions are handed those answers), `has_target` whether the spec gives a target record.
    fn check_take_cover(text: &str, cases: usize, leave: bool, seek: bool, has_target: bool) -> [usize; 5] {
        let v = load(text, "0x0055eb30");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (cases, 0), "0055eb30: cases");
        // none, left, to the place, kept the eyes on the target, searching
        let mut reached = [0; 5];
        for c in ok {
            let (before, after) = (&c.inputs[0], &c.outputs[0]);
            let mut place = place_from(before);
            let target = has_target.then(|| target_of(&c.inputs[2]));
            let snan = target.is_some_and(|t| [t.pos.x, t.pos.y, t.pos.z].iter().any(|f| signalling(f.to_bits())));
            let mut out = Vec::new();
            let had_cover = place.cover.is_some();
            let looking = place.search != Search::None;
            place.take_cover_with(&own(), target.as_ref(), &mut out, |_, _| leave, |_, _, _| seek);
            assert!(out.is_empty(), "0055eb30 case {}: nothing is posted", c.index);
            same_block(&place, before, after, "0055eb30", c.index, false, &[]);
            same_look(&place, &c.inputs[1], &c.outputs[1], snan, "0055eb30", c.index);
            reached[match (&target, leave, had_cover || seek, looking) {
                (None, ..) => 0,
                (_, true, ..) => 1,
                (_, _, true, _) => 2,
                (_, _, _, true) => 4,
                _ => 3,
            }] += 1;
        }
        reached
    }

    /// `0x55EB30` with `0x561260` and `0x55E2B0` poked to answer: with no target, with leave cover 1, with both 0 and with
    /// seek 1 (which, with the cover held, is not called).
    #[test]
    fn fn_0055eb30_run_take_cover() {
        let none = check_take_cover(include_str!("../tests/fn_vectors/0055eb30_a.vec"), 91, false, false, false);
        let left = check_take_cover(include_str!("../tests/fn_vectors/0055eb30_b.vec"), 127, true, false, true);
        let both = check_take_cover(include_str!("../tests/fn_vectors/0055eb30_c.vec"), 168, false, false, true);
        let found = check_take_cover(include_str!("../tests/fn_vectors/0055eb30_d.vec"), 130, false, true, true);
        assert!(none[0] > 0 && left[1] > 0 && found[2] > 0, "to the place after a found one: {found:?}");
        assert!(both[2] > 0 && both[3] > 0 && both[4] > 0, "the cover held, the target watched, the search asked: {both:?}");
    }

    /// `0x55ECF0` over one vectors file; see [`check_take_cover`]. The calls the stubs recorded are the exe's: `0x56A830` (the
    /// call the port logs as unported, `0x55ED37`) and `0x56AA70` (the post the port returns).
    fn check_radio(text: &str, cases: usize, leave: bool, has_target: bool) -> [usize; 6] {
        let v = load(text, "0x0055ecf0");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (cases, 0), "0055ecf0: cases");
        // none, left, posted, bit 11 set only, to none, looks
        let mut reached = [0; 6];
        for c in ok {
            let (before, agent, after) = (&c.inputs[0], &c.inputs[1], &c.outputs[0]);
            let mut place = place_from(before);
            place.kind = agent[0x14];
            let mut o = own();
            (o.guid, o.action) = (word(agent, 0x27C), word(agent, 0xC));
            let target = has_target.then(|| target_of(&c.inputs[2]));
            let snan = target.is_some_and(|t| [t.pos.x, t.pos.y, t.pos.z].iter().any(|f| signalling(f.to_bits())));
            let (mut out, mut world) = (Vec::new(), Recorder::default());
            place.radio_in_with(&o, target.as_ref(), &mut world, &mut out, |_, _| leave);
            let made = calls(&c.outputs[2], &[5, 2]);
            let looked: Vec<_> = made.iter().filter(|m| m.0 == 0).collect();
            let posted: Vec<_> = made.iter().filter(|m| m.0 == 1).collect();
            // the call with the target's +0x50..+0x5C: made once with a target and no event needed, logged by the port
            let calls_it = target.is_some() && !leave;
            assert_eq!(looked.len(), usize::from(calls_it), "0055ecf0 case {}: the call 0x56A830", c.index);
            assert_eq!(world.logged, if calls_it { vec![0x55_ED37] } else { vec![] }, "0055ecf0 case {}: what is logged", c.index);
            if let Some(m) = looked.first() {
                assert_eq!(m.1[0], o.guid, "0055ecf0 case {}: its guid", c.index);
                let words: Vec<u32> = (0..3).map(|i| word(&c.inputs[2], 0x50 + 4 * i)).collect();
                assert_eq!(m.1[2..], words[..], "0055ecf0 case {}: the words it gets", c.index);
            }
            assert_eq!(posted.len(), out.len(), "0055ecf0 case {}: the post", c.index);
            for m in &posted {
                assert_eq!(m.1[..], [o.guid, event::RADIO_RUNS], "0055ecf0 case {}: its event", c.index);
                assert_eq!(out, vec![Command::Act(event::RADIO_RUNS)]);
            }
            same_block(&place, before, after, "0055ecf0", c.index, false, &[]);
            same_look(&place, agent, &c.outputs[1], snan, "0055ecf0", c.index);
            reached[match (&target, leave, !posted.is_empty(), place.next.is_some(), place.look_at.is_some()) {
                (None, ..) => 0,
                (_, true, ..) => 1,
                (_, _, _, true, _) => 4,
                (_, _, true, _, true) => 2,
                (_, _, false, _, true) if place.kind == 0 && RADIO_SETS_BIT_11.contains(&o.action) => 3,
                _ => 5,
            }] += 1;
        }
        reached
    }

    /// `0x55ECF0` with `0x561260` poked to answer 0 or 1 and the calls of `0x56A830` and `0x56AA70` recorded.
    #[test]
    fn fn_0055ecf0_run_radio_in() {
        let none = check_radio(include_str!("../tests/fn_vectors/0055ecf0_a.vec"), 41, false, false);
        let left = check_radio(include_str!("../tests/fn_vectors/0055ecf0_b.vec"), 59, true, true);
        let run = check_radio(include_str!("../tests/fn_vectors/0055ecf0_c.vec"), 169, false, true);
        assert!(none[0] > 0 && left[1] > 0, "{none:?} {left:?}");
        assert!(run[2] > 0 && run[3] > 0 && run[4] > 0 && run[5] > 0, "posted, bit 11, to none, plain: {run:?}");
    }

    /// `0x55EC90` over the vectors of its first lane (`0055ec90.vec`): the byte at `inner + 0x14` is the port's
    /// [`Place::kind`]; the exe posts `0x3FA8873A` exactly when it is 0, which the port returns, and tells the manager
    /// (`0x58D9B0`, logged by the port as `0x55ECE5`) exactly when bit 12 of the flags is clear.
    #[test]
    fn fn_0055ec90_leave_state_13_post_when_the_kind_is_on_foot() {
        let v = load(include_str!("../tests/fn_vectors/0055ec90.vec"), "0x0055ec90");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (102, 0), "0055ec90: cases");
        let (mut posted, mut not_posted, mut told) = (0, 0, 0);
        for c in ok {
            let (before, src, after) = (&c.inputs[0], &c.inputs[1], &c.outputs[0]);
            let mut o = own_of(Some(src));
            o.guid = word(src, 0x27C);
            let mut place = place_of(before, A4::Nobody);
            place.kind = src[0x14];
            let (mut out, mut world) = (Vec::new(), Recorder::default());
            place.leave_state_13(&o, &mut world, &mut out);
            let snan = [640, 644, 648].iter().any(|&i| signalling(word(src, i)));
            for (off, _) in rows() {
                let (port, want) = (project(&place, off, A4::Nobody), exe(after, off));
                assert!(if matches!(off, 0..=8) { same_float(snan, want, port) } else { port == want }, "case {}: +{off:#x}", c.index);
            }
            for off in (0..0x130).step_by(4) {
                if !rows().iter().any(|r| r.0 == off) {
                    assert_eq!(word(before, off), word(after, off), "case {}: +{off:#x} is not in the port and changed", c.index);
                }
            }
            let made = calls(&c.outputs[1], &[2, 3]);
            let exe_posts = made.iter().filter(|m| m.0 == 0).count();
            let exe_tells = made.iter().filter(|m| m.0 == 1).count();
            let bit_clear = word(before, 0x124) & 0x1000 == 0;
            assert_eq!((exe_posts, exe_tells), (usize::from(src[0x14] == 0), usize::from(bit_clear)), "case {}: the exe's calls", c.index);
            assert_eq!(out, if exe_posts == 1 { vec![Command::Act(0x3FA8_873A)] } else { vec![] }, "case {}: the post", c.index);
            for m in made.iter().filter(|m| m.0 == 0) {
                assert_eq!(m.1[..], [o.guid, 0x3FA8_873A], "case {}: the post's guid and event", c.index);
            }
            assert_eq!(world.logged.contains(&0x55_ECE5), bit_clear, "case {}: the manager", c.index);
            assert!(!world.logged.contains(&0x55_ECC3), "case {}: the post is not left out", c.index);
            posted += exe_posts;
            not_posted += usize::from(exe_posts == 0);
            told += exe_tells;
        }
        assert!(posted > 0 && not_posted > 0 && told > 0, "both branches of each: {posted} {not_posted} {told}");
    }

    /// `0x54D510` and `0x54DFD0` over their vectors: the block at `+0x130` of the agent after the start against the port's
    /// record after `begin`, and every other word of the agent as it was. The words `init` zeroes that the port holds no
    /// field for (`+0x60`, `+0x64`, `+0xA8`) are zero in the exe's block.
    fn check_start(text: &str, va: &str, start: fn(&Own) -> Place, then: State) {
        let v = load(text, va);
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (42, 0), "{va}: cases");
        for c in ok {
            let (before, after) = (&c.inputs[0], &c.outputs[0]);
            let o = own_of(Some(before));
            let (b, a) = (&before[0x130..0x260], &after[0x130..0x260]);
            let mut place = place_of(b, A4::Nobody);
            place.begin(&o, State::TakeCover, then);
            let snan = signalling(word(before, 640)) || signalling(word(before, 644)) || signalling(word(before, 648)) || signalling(word(before, 0x9A8));
            for (off, _) in rows() {
                let (port, want) = (project(&place, off, A4::Nobody), exe(a, off));
                let floats = matches!(off, 0x00 | 0x04 | 0x08 | 0x0C);
                assert!(if floats { same_float(snan, want, port) } else { port == want }, "{va} case {}: +{off:#x} port {port:#x} exe {want:#x}", c.index);
            }
            let (state, then_id) = place.next.map_or((State::None, 0), |(s, t)| (s, t.id()));
            for (i, off) in [0x7C, 0x80, 0x84, 0x88].into_iter().enumerate() {
                assert_eq!(row_of(state)[i], word(a, off), "{va} case {}: +{off:#x}", c.index);
            }
            assert_eq!(then_id, word(a, 0x8C), "{va} case {}: +0x8c", c.index);
            // the public start itself, which names the states: the words the start writes over what `init` leaves (the
            // place, the speed, the posture and the state asked for). Its other words are those of a new record.
            let fresh = start(&o);
            for off in [0x00, 0x04, 0x08, 0x0C, 0x90] {
                let (port, want) = (project(&fresh, off, A4::Nobody), exe(a, off));
                assert!(if off == 0x90 { port == want } else { same_float(snan, want, port) }, "{va} case {}: the start's +{off:#x} port {port:#x} exe {want:#x}", c.index);
            }
            let (state, then_id) = fresh.next.map_or((State::None, 0), |(s, t)| (s, t.id()));
            assert_eq!((row_of(state)[3], then_id), (word(a, 0x88), word(a, 0x8C)), "{va} case {}: the start's next state", c.index);
            for (off, want) in [(0x60, 0), (0x64, 0), (0xA8, 0), (0x68, 0), (0x6C, 0), (0x70, 0), (0x78, 0)] {
                assert_eq!(word(a, off), want, "{va} case {}: +{off:#x} is cleared", c.index);
            }
            assert_eq!(word(b, 0x74), word(a, 0x74), "{va} case {}: the id of the state is left as it was", c.index);
            for off in (0..0x9B0).step_by(4) {
                let in_block = (0x130..0x260).contains(&off);
                if !in_block {
                    assert_eq!(word(before, off), word(after, off), "{va} case {}: the agent's +{off:#x} changed", c.index);
                } else {
                    let r = off - 0x130;
                    let held = rows().iter().any(|x| x.0 == r) || (0x60..=0x8C).contains(&r) || r == 0xA8;
                    if !held {
                        assert_eq!(word(b, r), word(a, r), "{va} case {}: +{r:#x} is not in the port and changed", c.index);
                    }
                }
            }
        }
    }

    #[test]
    fn fn_0054d510_start_take_cover() {
        check_start(include_str!("../tests/fn_vectors/0054d510.vec"), "0x0054d510", Place::start_take_cover, State::None);
    }

    #[test]
    fn fn_0054dfd0_start_radio_in() {
        check_start(include_str!("../tests/fn_vectors/0054dfd0.vec"), "0x0054dfd0", Place::start_radio_in, State::RadioIn);
    }
}
