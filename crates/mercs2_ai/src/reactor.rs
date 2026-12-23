//! The AI stimulus reactor: the exe's system by which people near gunfire, a strong blow, a destroyed object or a
//! player's vehicle react (`0x59AE40`, which `0x502510` calls from the master tick's `0x4C9970`, once a frame:
//! [`Reactor::frame`]).
//!
//! The reactor keeps a table of actors (`[0xED9C80 + 4i]`, count `[0x1175E7C]`), a pending list of 32 guids
//! (`[0x1175E80]`), the clock `[0x1175E6C]` and the panic cooldown `[0x1175E74]`. An actor is a tree of behaviours
//! ([`CLASSES`]); each node's `+0x68` points to the actor itself, whose `+0x7C` table holds every node under its
//! name's hash. What the reactor sets on a person is the trigger byte of his behaviour named "Flee" (`+0x70`), and,
//! with the stamp, the cooldown (`clock + [0xB9C174]`). The behaviours' schedulers and what they run are
//! [`crate::behaviours`], which [`Reactor::frame`] does not call: it logs the actor's choice, the scheduler and each
//! body once.
//!
//! Where the exe asks the world for a person's position (`0x665AF0`, which answers false and leaves the caller to use
//! zeros), the methods take a [`Positions`] and use zeros on `None`. Nothing calls the reactor.

use std::collections::BTreeSet;

use mercs2_core::random::Lcg;
use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_formats::shader_registry::pool_find;

/// What `0x665AF0` answers: the translation of the entity `guid`, `None` where it answers false.
pub type Positions<'a> = &'a dyn Fn(u32) -> Option<[f32; 3]>;

/// What `0x593DD0` reads: the velocity of `guid`'s object (the pool `0x17BF888` row, vtable `+0x4C`), `None` without one.
pub type Velocities<'a> = &'a dyn Fn(u32) -> Option<[f32; 3]>;

/// A lookup of one word by guid; `None` where the exe finds no row.
pub type Lookup<'a> = &'a dyn Fn(u32) -> Option<u32>;

/// `[0xB9B700]`: a blow weaker than this (or equal to it) moves nobody (`0x59BF29`).
pub const BLOW_MIN: f32 = 5.0;
/// `[0xB92B58]`: the blow's amount times this is the radius (`0x59BF46`).
pub const BLOW_RADIUS_SCALE: f32 = 0.1;
/// `[0xBA8990]`: the smallest radius of a blow (`0x59BF4E`).
pub const BLOW_RADIUS_MIN: f32 = 3.0;
/// `[0xB977CC]`: the largest radius of a blow (`0x59BF5B`).
pub const BLOW_RADIUS_MAX: f32 = 15.0;
/// `[0xBA874C]`: the squared distance within which gunfire reaches a person (`0x59BCE2`) and a hit does (`0x59BB22`), 20 m.
pub const GUNFIRE_REACH_SQ: f32 = 400.0;
/// `[0xBEAACC]`: the squared distance within which "WatchPanic" is woken (`0x59B351`), 30 m.
pub const WATCH_REACH_SQ: f32 = 900.0;
/// `[0xB97744]`: the squared distance within which [`Reactor::near`] lists a person (`0x59B0A7`) and the dodge pass
/// takes a person to be in a vehicle's way (`0x59B8DA`), 2 m; also the delay [`wake_delay`] adds (`0x599249`), 4.0, the
/// same word.
pub const NEAR_SQ: f32 = 4.0;
/// `[0xBEAE6C]`: the squared distance within which [`gather`] lists an entity (`0x59B1A8`), 7 m.
pub const GATHER_SQ: f32 = 49.0;
/// `[0xB9C174]`: the stamp's cooldown (`0x59B534`), seconds.
pub const COOLDOWN: f32 = 10.0;
/// `[0xB984AC]`: the word the gunfire and hit posts carry at `+0x20` (`0x59BD93`, `0x59BBE1`).
pub const GUNFIRE_POST_VALUE: f32 = 50.0;
/// The kind the gunfire post carries at `+4` (`0x59BDA0`).
pub const GUNFIRE_POST_KIND: u32 = 0x937A_B3BB;
/// The kind the hit post carries at `+4` (`0x59BBEA`).
pub const HIT_POST_KIND: u32 = 0xA9FC_5F87;
/// `[0xB92874]`: the spread of [`wake_delay`]'s draw (`0x599235`).
pub const WAKE_SPREAD: f32 = 2.0;
/// `[0xDFD67C]`: a struck actor's blow below this runs the attacker arm (`0x59C084`); the word is in the data section and nothing writes it.
pub const SOFT_BLOW: f32 = 2.0;
/// `[0xBBB99C]`: the dodge pass runs when its timer `[0xDF5B30]` has run out and sets it to this (`0x59B5A8`); the image's
/// initial value of the timer is the same 0.5.
pub const DODGE_PERIOD: f32 = 0.5;
/// `[0xB92870]`: a vehicle slower than this (squared speed, `0x59B671`) moves nobody, 10 m/s.
pub const DODGE_SPEED_SQ: f32 = 100.0;
/// `[0xB92874]`: the seconds of the vehicle's path the dodge pass looks along (`0x59B782`).
pub const DODGE_AHEAD: f32 = 2.0;
/// `[0xBAAFA4]`: how long "Flee" bars "Cower" and "RunInPanic" for (`0x597C36`, `0x597BC5`), seconds. Each scores above
/// 0 only once the clock is past the time the node holds (`0x596F59`, `0x5971E9`).
pub const PANIC_SECONDS: f32 = 8.0;
/// `[0xDFDB5C]`: what "RunInDir"'s direction is multiplied by to turn it away from a threat (`0x597DAA`).
pub const TURN_OVER: f32 = -1.0;
/// `[0xB9B724]`: the least "health" [`Behaviour`] "FakeDead" starts with (`0x597E75`).
pub const FAKE_DEAD_MIN: f32 = 40.0;
/// `[0xB92874]`: how long after one crowd event the next may be sent (`0x596E70`), seconds.
pub const CROWD_EVENT_WAIT: f32 = 2.0;
/// `[0xBEA9AC]`: `FLT_MAX`, the word `+4` of a sent crowd record returns to (`0x596E7C`) and the score accumulator
/// (`+0x54`) a behaviour starts with (`0x592490`).
pub const FLT_MAX_WORD: f32 = f32::MAX;
/// The kinds of the two crowd records `0xD17A48` and `0xD17A64` (`0x59AF7D`, `0x59AF8F`).
pub const CROWD_EVENT_KINDS: [u32; 2] = [0x6F35_4990, 0x4D28_513F];
/// The capacity of the actor table (`0x59AC53`).
pub const ACTOR_CAPACITY: usize = 0x200;

/// The weapon events that wake [`Reactor::gunfire`] (`0x59BEA7`, `0x59BEAE`).
pub const GUNFIRE_KINDS: [u32; 2] = [0x2C49_ADC9, 0x603E_7B14];
/// The destroy messages the root's fourth queue hands to the radius pass (`0x59C1F4`, `0x59C202`).
pub const DESTROY_KINDS: [u32; 2] = [0x1ED7_AD78, 0x3D0D_4C99];

/// One class of behaviour node: what `0x59AA10` and the constructors under it set.
#[derive(Debug, PartialEq)]
pub struct BehaviourClass {
    /// `+4`: the name; `+0x24` is its hash.
    pub name: &'static str,
    /// The index in [`CLASSES`] of the node it hangs under, `None` for the actor.
    pub parent: Option<usize>,
    /// `+0`: the vtable. A node with children updates through `0x592B50`, a leaf through `0x592600`.
    pub vtable: u32,
    /// Vtable `+0x28`: the body the update runs each time the node's period is up.
    pub run: u32,
    /// `+0x30..+0x3C` (and again at `+0x44`): the four periods by level of detail, seconds.
    pub periods: [f32; 4],
    /// `+0x2C`: the flags the constructor sets.
    pub flags: u32,
}

const fn class(name: &'static str, parent: Option<usize>, vtable: u32, run: u32) -> BehaviourClass {
    BehaviourClass { name, parent, vtable, run, periods: [0.0; 4], flags: 0 }
}

/// The behaviours of a person, in the order `0x59AA10` builds them (a node, then its children, then its next sibling).
pub static CLASSES: [BehaviourClass; 18] = [
    class("AIPed", None, 0x00BB_4458, 0x0081_1D30),
    BehaviourClass { periods: [1.0, 0.5, 0.25, 0.2], ..class("HighLevel", Some(0), 0x00BB_43E0, 0x0059_A500) },
    class("FakeDead", Some(1), 0x00BB_41F0, 0x0059_8100),
    class("Flee", Some(1), 0x00BB_41B0, 0x0059_7930),
    class("Cower", Some(3), 0x00BB_4110, 0x0059_7010),
    class("RunInPanic", Some(3), 0x00BB_4144, 0x0059_7300),
    class("RunInDir", Some(3), 0x00BB_4178, 0x0059_7680),
    class("LivingWorldObject", Some(1), 0x00BB_4228, 0x0059_8990),
    class("GoThere", Some(7), 0x00BB_4268, 0x0059_8C30),
    class("DoIt", Some(7), 0x00BB_429C, 0x0059_8ED0),
    class("WatchPanic", Some(1), 0x00BB_42D0, 0x0059_9040),
    BehaviourClass { flags: 0x80, ..class("WalkTheSidewalks", Some(1), 0x00BB_43A0, 0x0059_A220) },
    class("JustWalk", Some(11), 0x00BB_4304, 0x0059_94A0),
    class("StopAndChat", Some(11), 0x00BB_4338, 0x0059_9920),
    class("StopAndIdle", Some(11), 0x00BB_436C, 0x0059_A000),
    BehaviourClass { periods: [0.3, 0.1, 0.0, 0.0], ..class("PathFollower", Some(0), 0x00BB_40DC, 0x0059_4AF0) },
    BehaviourClass { flags: 0x308, ..class("HeadLook", Some(0), 0x00BB_40A8, 0x0059_48E0) },
    class("UpdateLOD", Some(0), 0x00BB_4420, 0x0059_A970),
];

/// `[0xD17BE4 + 4k]`: the five values `+0x70` of "PathFollower" is drawn from (`0x594920`).
pub const PATH_FOLLOWER_70: [u32; 5] = [0x3E05_1EB8, 0x3E0F_5C29, 0x3E19_999A, 0x3E23_D70A, 0x3E2E_147B];

/// One behaviour node of a person: the base every constructor starts with (`0x592490`) and the words of its own that
/// the reactor's functions read or write.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Behaviour {
    /// Its class; `None` for a node built without one.
    pub class: Option<&'static BehaviourClass>,
    /// `+0x24`: the hash of its name.
    pub name: u32,
    /// The index of the node it hangs under (`+0x5C`).
    pub parent: Option<usize>,
    /// `+0x28`: the clock when it was made or last entered.
    pub since: f32,
    /// `+0x2C`.
    pub flags: u32,
    /// `+0x40`: the update's time accumulator; it starts at a random fraction of the first period.
    pub phase: f32,
    /// `+0x54`: the score's time accumulator, `FLT_MAX` at first.
    pub score_time: f32,
    /// `+0x70`: the trigger byte of "Flee" and "RunInDir" is its low byte (`0x59B521`, `0x597DDF`); "Cower" keeps here,
    /// as an f32, the time until which it is barred (`0x597C4D`), "WatchPanic" its wake time (`0x599251`), "FakeDead" its
    /// health (`0x597E8C`).
    pub at_70: u32,
    /// `+0x74`: what woke "WatchPanic" (`0x599256`); the first word of "RunInDir"'s direction (`0x597DE4`).
    pub at_74: u32,
    /// `+0x78`: the second word of "RunInDir"'s direction.
    pub at_78: u32,
    /// `+0x7C`: the third word of "RunInDir"'s direction.
    pub at_7c: u32,
    /// `+0x84`: the time until which "RunInPanic" is barred, f32 (`0x597C6F`).
    pub at_84: u32,
    /// `+0x80`, a byte: "Flee" has given its runner up (`0x597A50`).
    pub at_80: u8,
    /// `+0x30..+0x3C`: the periods of the node's update by level of detail, seconds (`0x592600`, `0x592B50`).
    pub periods: [f32; 4],
    /// `+0x44..+0x50`: the periods of the node's choice among its children (`0x5937A0`, `0x5928B0`, `0x593300`).
    pub score_periods: [f32; 4],
    /// `+0x58`: what the node's last choice answered, which it answers again until its period is up.
    pub answer: bool,
}

/// What "PathFollower" walks: the record at its `+0x78` (`0x348` bytes, the `0xD2` words `0x594170` copies:
/// `points`, `flags`, `count` and `cursor`; `0x595AD0` copies one into it) and the node's words after it that the
/// port's behaviours read or write.
#[derive(Clone, Debug, PartialEq)]
pub struct Path {
    /// `+0x78`: the points.
    pub points: [[f32; 3]; 64],
    /// `+0x378`: a byte per point; bit 0 says run (`0x594AF0`).
    pub flags: [u8; 64],
    /// `+0x3B8`: how many points.
    pub count: i32,
    /// `+0x3BC`: the point being walked to.
    pub cursor: u32,
    /// `+0x3C0`: the node scores above 0 only while this is 0 (`0x594A2A`).
    pub at_3c0: u32,
    /// `+0x4D0..+0x4D8`: the push away from neighbours (`0x594A60` zeroes it).
    pub push: [f32; 3],
    /// `+0x4DC`: the share of the speed (`0x594A60` sets 1).
    pub share: f32,
    /// `+0x3C4`: the entities around the point ahead of him (`0x595940`); [`Path::near_count`] of them count.
    pub near: [u32; 32],
    /// `+0x448`: the radius of each of [`Path::near`].
    pub near_radius: [f32; 32],
    /// `+0x444`: how many of [`Path::near`] count (`0x594920` sets 0).
    pub near_count: i32,
    /// `+0x4C8`: his own radius (`0x595940`).
    pub radius: f32,
    /// `+0x4CC`: the clock of the next look around (`0x594920` sets 0).
    pub next_look: f32,
}

impl Default for Path {
    fn default() -> Path {
        Path {
            points: [[0.0; 3]; 64],
            flags: [0; 64],
            count: 0,
            cursor: 0,
            at_3c0: 0,
            push: [0.0; 3],
            share: 0.0,
            near: [0; 32],
            near_radius: [0.0; 32],
            near_count: 0,
            radius: 0.0,
            next_look: 0.0,
        }
    }
}

/// The behaviours of one person: the nodes, and the table by the hash of their name at the actor's `+0x7C`, whose probe
/// is `0x8242B0`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Behaviours {
    /// `+0x88`: the keys; their count is the slot count `+0x7C` the probe divides by. 0 is an empty key.
    pub keys: Vec<u32>,
    /// `+0x84`: the value of each key, an index into [`Behaviours::all`] (the exe's pointer), `None` for a null.
    pub values: Vec<Option<usize>>,
    /// `+0x8C`: what a key that is not there answers.
    pub missing: Option<usize>,
    /// The behaviour records the values point to.
    pub all: Vec<Behaviour>,
}

impl Behaviours {
    /// The behaviour of the name whose hash is `hash` (`0x8242B0` over the keys; a key that is not there answers `+0x8C`).
    pub fn of(&self, hash: u32) -> Option<usize> {
        match pool_find(hash, &self.keys) {
            Some(slot) => self.values.get(slot).copied().flatten(),
            None => self.missing,
        }
    }

    /// `0x5927B0`: the first node under `node` whose name hash is `hash`, looking at each child and then below it.
    pub fn under(&self, node: usize, hash: u32) -> Option<usize> {
        for (i, b) in self.all.iter().enumerate() {
            if b.name != hash {
                continue;
            }
            let mut up = b.parent;
            // A node's parent comes before it, so the walk up ends.
            while let Some(p) = up {
                if p == node {
                    return Some(i);
                }
                up = self.all.get(p).and_then(|n| n.parent).filter(|&g| g < p);
            }
        }
        None
    }

    /// `0x6269C0` (slot `0x245EA88`, `0x593B90`): builds the table over every node, in the nodes' order. The table has
    /// `1 << bits(2n)` slots for `n` nodes, and a name that is already there is not put again (`0x593B00`).
    pub fn register(&mut self) {
        let n = self.all.len() as u32;
        let slots = 1usize << (u32::BITS - (2 * n).leading_zeros());
        self.keys = vec![0; slots];
        self.values = vec![None; slots];
        for (i, b) in self.all.iter().enumerate() {
            if b.name == 0 || pool_find(b.name, &self.keys).is_some() {
                continue;
            }
            let home = b.name as usize % slots;
            if let Some(s) = (0..slots).map(|k| (home + k) % slots).find(|&s| self.keys[s] == 0) {
                self.keys[s] = b.name;
                self.values[s] = Some(i);
            }
        }
    }
}

/// One actor: the 0x98-byte record `0x59AA10` builds, with the nodes under it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Actor {
    /// The nodes (index 0 is the actor's own) and the table at `+0x7C`.
    pub behaviours: Behaviours,
    /// `+0x70`: the entity.
    pub guid: u32,
    /// `+0x74`: the level of detail 0..3, 3 at first; `UpdateLOD` writes it (`0x59A970`).
    pub lod: u32,
    /// `+0x78`: the byte `UpdateLOD` writes beside it, 1 at first.
    pub near_view: u8,
    /// `+0x79`: the nodes' one-time setup has run (`0x593F83`).
    pub set_up: bool,
    /// The path of the actor's one "PathFollower" node.
    pub path: Path,
}

impl Actor {
    /// `0x59AA10` (`eax` the guid, `esi` the memory): the actor's node and the seventeen under it, at `clock`. Each node
    /// draws its phase from the game's generator as it is made (`0x592490`), and "PathFollower" draws once more
    /// (`0x594920`). The words no constructor writes are zero here (the game leaves what the allocator gave).
    pub fn new(guid: u32, clock: f32, rng: &mut Lcg) -> Actor {
        let mut all = Vec::with_capacity(CLASSES.len());
        for class in &CLASSES {
            let mut b = Behaviour {
                class: Some(class),
                name: pandemic_hash_m2(class.name),
                parent: class.parent,
                since: clock,
                flags: class.flags,
                phase: rng.next_unit() * class.periods[0],
                score_time: FLT_MAX_WORD,
                periods: class.periods,
                score_periods: class.periods,
                ..Behaviour::default()
            };
            match class.name {
                "PathFollower" => b.at_70 = PATH_FOLLOWER_70[(rng.next_draw() % 5) as usize],
                "HeadLook" => b.at_70 = (-10.0f32).to_bits(), // `[0xDFDDCC]` (`0x5947A0`)
                "WatchPanic" => b.at_70 = (-1.0f32).to_bits(), // `[0xDFDB5C]` (`0x598F00`)
                _ => {}
            }
            all.push(b);
        }
        Actor { behaviours: Behaviours { all, ..Behaviours::default() }, guid, lod: 3, near_view: 1, set_up: false, path: Path::default() }
    }

    fn node(&mut self, i: Option<usize>) -> Option<&mut Behaviour> {
        i.and_then(|i| self.behaviours.all.get_mut(i))
    }

    fn set_trigger(&mut self, i: Option<usize>) {
        if let Some(b) = self.node(i) {
            b.at_70 = (b.at_70 & !0xFF) | 1;
        }
    }

    /// `0x597BA0` (`esi` the "Flee" node): sets its trigger, bars "Cower" until at least [`PANIC_SECONDS`] ahead of
    /// `clock`, and lifts "RunInPanic"'s bar (`+0x84` = 0). The exe does not check the two children exist.
    pub fn flee_start(&mut self, flee: usize, clock: f32) {
        self.set_trigger(Some(flee));
        let cower = self.behaviours.under(flee, pandemic_hash_m2("Cower"));
        if let Some(b) = self.node(cower) {
            b.at_70 = later(f32::from_bits(b.at_70), clock + PANIC_SECONDS).to_bits();
        }
        let run = self.behaviours.under(flee, pandemic_hash_m2("RunInPanic"));
        if let Some(b) = self.node(run) {
            b.at_84 = 0;
        }
    }

    /// `0x597C00` (`eax` the threat's velocity, the "Flee" node and the threat's position on the stack): sets "Flee"'s
    /// trigger, bars "Cower" and "RunInPanic" until at least [`PANIC_SECONDS`] ahead of `clock`, and sets
    /// "RunInDir"'s trigger with the unit direction across the velocity in the ground plane, turned away from the
    /// threat (zero for a velocity with no ground part).
    pub fn flee_from(&mut self, flee: usize, velocity: [f32; 3], threat: [f32; 3], clock: f32, positions: Positions) {
        self.set_trigger(Some(flee));
        let end = clock + PANIC_SECONDS;
        let cower = self.behaviours.under(flee, pandemic_hash_m2("Cower"));
        if let Some(b) = self.node(cower) {
            b.at_70 = later(f32::from_bits(b.at_70), end).to_bits();
        }
        let run = self.behaviours.under(flee, pandemic_hash_m2("RunInPanic"));
        if let Some(b) = self.node(run) {
            b.at_84 = later(f32::from_bits(b.at_84), end).to_bits();
        }

        let [vx, _, vz] = velocity;
        let back = minus_from_neg_zero(vz);
        // `0x401740` is `fsqrt` stored as f32.
        let len = (vx * vx + back * back).sqrt();
        let mut n = [0.0f32; 3];
        if len != 0.0 {
            let inv = 1.0 / len;
            n = [inv * back, inv * 0.0, vx * inv];
        }
        let at = positions(self.guid).unwrap_or([0.0; 3]);
        let d = [threat[0] - at[0], threat[1] - at[1], threat[2] - at[2]];
        if d[2] * n[2] + d[1] * n[1] + d[0] * n[0] > 0.0 {
            n = n.map(|c| c * TURN_OVER);
        }
        let dir = self.behaviours.under(flee, pandemic_hash_m2("RunInDir"));
        self.set_trigger(dir);
        if let Some(b) = self.node(dir) {
            b.at_74 = n[0].to_bits();
            b.at_78 = n[1].to_bits();
            b.at_7c = n[2].to_bits();
        }
    }
}

/// `-0.0 - x` as `subss` gives it (`0x597C83`): a NaN keeps its sign (quietened).
fn minus_from_neg_zero(x: f32) -> f32 {
    if x.is_nan() {
        f32::from_bits(x.to_bits() | 0x0040_0000)
    } else {
        -0.0 - x
    }
}

/// The `comiss old, new; ja` of `0x597C3E` and `0x597BCD`: `old` when it is above `new`, else `new`.
pub(crate) fn later(old: f32, new: f32) -> f32 {
    if old > new {
        old
    } else {
        new
    }
}

/// The virtual calls `0x593F50` makes on an actor and its nodes.
pub trait BehaviourCalls {
    /// Vtable `+0x14`: the node's one-time setup.
    fn set_up(&mut self, actor: &mut Actor, node: usize);
    /// Vtable `+0xC` of the actor: which of its children may run.
    fn select(&mut self, actor: &mut Actor, node: usize, dt: f32);
    /// Vtable `+0x10` of the actor: the update.
    fn update(&mut self, actor: &mut Actor, node: usize, dt: f32);
}

/// `0x593F50` (`eax` the actor, `dt` on the stack): on the first call builds the table and sets up every node, then on
/// every call runs the actor's choice (`+0xC`) and its update (`+0x10`).
pub fn run_actor(actor: &mut Actor, dt: f32, calls: &mut dyn BehaviourCalls) {
    set_up_actor(actor, |actor, node| calls.set_up(actor, node));
    calls.select(actor, 0, dt);
    calls.update(actor, 0, dt);
}

/// The first-call half of `0x593F50`: once per actor, the name table and each node's setup, in the nodes' order.
pub fn set_up_actor(actor: &mut Actor, mut set_up: impl FnMut(&mut Actor, usize)) {
    if !actor.set_up {
        if actor.behaviours.keys.is_empty() {
            actor.behaviours.register();
        }
        for node in 0..actor.behaviours.all.len() {
            set_up(actor, node);
        }
        actor.set_up = true;
    }
}

/// The behaviours as far as they are ported: "FakeDead"'s setup (`0x597E60`); the schedulers and the frame bodies are
/// logged, each once.
struct Unported<'a> {
    logged: &'a mut BTreeSet<(u32, String)>,
    health: &'a dyn Fn(u32) -> Option<f32>,
}

/// Prints the `[unported]` line for `address` once per site: two sites of one address say different things.
pub(crate) fn log_once(logged: &mut BTreeSet<(u32, String)>, address: u32, what: &str) {
    if logged.insert((address, what.to_string())) {
        println!("[unported] 0x{address:08X} {what}");
    }
}

impl BehaviourCalls for Unported<'_> {
    fn set_up(&mut self, actor: &mut Actor, node: usize) {
        let guid = actor.guid;
        if let Some(b) = actor.node(Some(node)) {
            if b.class.map(|c| c.name) == Some("FakeDead") {
                b.at_70 = fake_dead_health((self.health)(guid)).to_bits();
            }
        }
    }

    fn select(&mut self, _actor: &mut Actor, _node: usize, _dt: f32) {
        log_once(self.logged, 0x0059_37A0, "the actor's choice of behaviours");
    }

    fn update(&mut self, actor: &mut Actor, _node: usize, _dt: f32) {
        log_once(self.logged, 0x0059_2B50, "the behaviours' scheduler");
        for c in actor.behaviours.all.iter().skip(1).filter_map(|b| b.class) {
            log_once(self.logged, c.run, c.name);
        }
    }
}

/// `0x597E60` ("FakeDead"'s setup): `health` is the `RuntimeHealth` (`0x17BEF78`) row's `+4`; without a row, or under
/// [`FAKE_DEAD_MIN`], it is [`FAKE_DEAD_MIN`].
pub fn fake_dead_health(health: Option<f32>) -> f32 {
    match health {
        Some(h) if FAKE_DEAD_MIN <= h => h,
        Some(h) if h.is_nan() => h,
        _ => FAKE_DEAD_MIN,
    }
}

/// `0x593CA0` (`edi` the guid): its position, zeros where it has none.
pub fn position_or_zero(guid: u32, positions: Positions) -> [f32; 3] {
    positions(guid).unwrap_or([0.0; 3])
}

/// `0x593CF0` (`edi` the guid): the forward axis of its rotation `[x, y, z, w]` (the quaternion `0x665AF0` gives, any
/// length); `(1, 0, 0)` where it has no transform.
pub fn forward(rotation: Option<[f32; 4]>) -> [f32; 3] {
    let Some([x, y, z, w]) = rotation else {
        return [1.0, 0.0, 0.0];
    };
    let s = WAKE_SPREAD / (x * x + z * z + y * y + w * w);
    let ws = s * w;
    let zs = z * s;
    [x * zs + y * ws, y * zs - x * ws, z * zs + ws * w - 1.0]
}

/// `0x593DD0` (`eax` the guid): its object's velocity, zeros where it has none.
pub fn velocity_or_zero(guid: u32, velocities: Velocities) -> [f32; 3] {
    velocities(guid).unwrap_or([0.0; 3])
}

/// One person the dodge pass moves: the arguments of its call of `0x597C00`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dodge {
    pub actor: usize,
    /// The actor's "Flee" node.
    pub flee: usize,
    /// The vehicle's velocity (`eax`).
    pub velocity: [f32; 3],
    /// The vehicle's position.
    pub threat: [f32; 3],
}

/// What `0x59BC30` and `0x59BA60` post through `0x4F10D0`: the words they write (`+0x14`, `+0x18` and the bytes past
/// `+0x2C` are left as they were, except bit 0 of the byte at `+0x2D`, which `0x59BD82` / `0x59BBC4` clear:
/// `and byte [..],0xFE`, and `0x4F10D9` tests first).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Post {
    /// `+0x2D` bit 0: clear.
    pub at_2d_bit0: bool,
    /// `+0`: the actor.
    pub guid: u32,
    /// `+4`: [`GUNFIRE_POST_KIND`] or [`HIT_POST_KIND`].
    pub kind: u32,
    /// `+8`: 0 for gunfire; for a hit, the word `+0x74` of the hit entity's `RuntimeProjectile` row.
    pub at_08: u32,
    /// `+0xC`: 0 for gunfire; for a hit, the word `+0x18` of the `RuntimeWeapon` row of `at_08`.
    pub at_0c: u32,
    /// `+0x10`, `+0x1C`: 0.
    pub at_10: [u32; 2],
    /// `+0x20`: [`GUNFIRE_POST_VALUE`].
    pub value: f32,
    /// `+0x24`: 1 for gunfire, 0 for a hit.
    pub at_24: u32,
    /// `+0x28`: 0; `+0x2C` (byte): 0.
    pub tail: [u32; 2],
}

/// One record of the weapon event queue `[0x1175F1C]` (`0x4F4050`): the weapon at `+0`, the event hash at `+4`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WeaponEvent {
    pub weapon: u32,
    pub hash: u32,
}

/// The four queues the root empties, in the order it does ([`Reactor::react`]).
#[derive(Clone, Copy, Debug)]
pub struct Drained<'a> {
    /// `[0x1175F18]`, the hit ring's bit 0 (`0x4B6B20`): each message goes to `0x59BA60`.
    pub hits: &'a [[u8; 0x5C]],
    /// `[0x1175F1C]`, the weapon event queue.
    pub weapon: &'a [WeaponEvent],
    /// `[0x1175F20]`, the damage queue's bit 1 (`0x526680`): the 0x40-byte slots.
    pub damage: &'a [[u8; 0x40]],
    /// `[0x1175F24]` (`0x4B2690`): the guid at `+0` and the kind at `+8` of each record.
    pub destroyed: &'a [(u32, u32)],
}

/// The pool rows `0x59BA60` reads for a hit's post.
#[derive(Clone, Copy)]
pub struct HitRows<'a> {
    /// The word `+0x74` of the `RuntimeProjectile` (`0x17BED48`) row of the hit record's guid.
    pub projectile_74: Lookup<'a>,
    /// The word `+0x18` of a `RuntimeWeapon` (`0x17BEC08`) row.
    pub weapon_18: Lookup<'a>,
}

/// The records one frame takes off the four queues.
#[derive(Clone, Debug, Default)]
pub struct Records {
    pub hits: Vec<[u8; 0x5C]>,
    pub weapon: Vec<WeaponEvent>,
    pub damage: Vec<[u8; 0x40]>,
    pub destroyed: Vec<(u32, u32)>,
}

/// The four queues the reactor subscribes to, by their handle words' order: the hit ring (`0x4B6C50`), the weapon event
/// queue (`0x4F4190`), the damage queue (`0x520270`) and the destroy queue (`0x4B27D0`).
pub trait ReactorQueues {
    /// Takes a channel of queue `queue` (0..4) and answers its handle.
    fn subscribe(&mut self, queue: usize) -> u32;
    /// Gives the handle back (`0x4B6C80`, `0x4F41D0`, `0x5202A0`, `0x4B2800`).
    fn unsubscribe(&mut self, queue: usize, handle: u32);
}

/// One of the two crowd event records `0xD17A48` / `0xD17A64` (`0x596DC0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CrowdRecord {
    /// `+0`: the clock before which nothing is sent.
    pub wait_until: f32,
    /// `+4`.
    pub at_04: f32,
    /// `+8`: the entity to send from; 0 sends nothing.
    pub source: u32,
    /// `+0xC..+0x18`: the words whose count sets the event's value.
    pub slots: [u32; 4],
}

impl Default for CrowdRecord {
    /// The image's initial bytes.
    fn default() -> CrowdRecord {
        CrowdRecord { wait_until: 0.0, at_04: FLT_MAX_WORD, source: 0, slots: [0; 4] }
    }
}

/// The event `0x596DC0` hands to the engine's event push `0x446340`: `{0, source, 6, 0xE6B1CC29, value, kind, 1}`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CrowdEvent {
    pub source: u32,
    pub value: f32,
    pub kind: u32,
}

/// `0x596DC0` (`esi` the record, `kind` on the stack): when the record names a source and the clock is not before its
/// wait, answers the event (value 0 for one filled slot or none, 0.2 for two or three, 0.4 for four) and empties the
/// record until [`CROWD_EVENT_WAIT`] later.
pub fn crowd_event(record: &mut CrowdRecord, kind: u32, clock: f32) -> Option<CrowdEvent> {
    if record.source == 0 || record.wait_until > clock {
        return None;
    }
    let value = match record.slots.iter().filter(|&&s| s != 0).count() {
        2 | 3 => 0.2, // `[0xB9854C]`
        4 => 0.4,     // `[0xBA8724]`
        _ => 0.0,
    };
    let event = CrowdEvent { source: record.source, value, kind };
    *record = CrowdRecord { wait_until: clock + CROWD_EVENT_WAIT, ..CrowdRecord::default() };
    Some(event)
}

/// What the frame (`0x59AE40`) asks of the game.
pub trait ReactorWorld: ReactorQueues {
    /// The word `+0x20` (the character) of each row of the player pool `0xDF9BA8`, in order.
    fn players(&self) -> Vec<u32>;
    /// Takes the records waiting on the four handles.
    fn drain(&mut self, handles: &[u32; 4]) -> Records;
    /// `0x665AF0`.
    fn position(&self, guid: u32) -> Option<[f32; 3]>;
    /// The velocity `0x593DD0` reads.
    fn velocity(&self, guid: u32) -> Option<[f32; 3]>;
    /// The `RuntimePhysicalLink` (`0xDF9110`) owner `guid` is attached to, on index 2.
    fn link_owner(&self, guid: u32) -> Option<u32>;
    /// The word `+0x74` of `guid`'s `RuntimeProjectile` row.
    fn projectile_74(&self, guid: u32) -> Option<u32>;
    /// The word `+0x18` of `guid`'s `RuntimeWeapon` row.
    fn weapon_18(&self, guid: u32) -> Option<u32>;
    /// The `+4` of `guid`'s `RuntimeHealth` row.
    fn health(&self, guid: u32) -> Option<f32>;
    /// `0x4F10D0`.
    fn post(&mut self, post: Post);
    /// `0x446340`.
    fn crowd(&mut self, event: CrowdEvent);
}

/// The reactor.
#[derive(Clone, Debug, PartialEq)]
pub struct Reactor {
    /// `[0xED9C80 + 4i]`, count `[0x1175E7C]`.
    pub actors: Vec<Actor>,
    /// `[0xEDA480 + 4i]`, count `[0x1175E78]`: a second table of guids, which a leaving entity is also taken out of.
    pub others: Vec<u32>,
    /// `[0x1175E80 + 4i]`: the guids waiting to become actors; 0 is a free slot.
    pub pending: [u32; 32],
    /// `[0x1175E6C]`: the clock, seconds.
    pub clock: f32,
    /// `[0x1175E70]`: a second clock the frame advances with it.
    pub elapsed: f32,
    /// `[0x1175E74]`: the cooldown's end ([`Reactor::alarm`]).
    pub cooldown: f32,
    /// `[0xDF5B30]`: the time left to the next dodge pass.
    pub dodge_timer: f32,
    /// `[0x1175F18..0x1175F24]`: the handles of the four queues, 0 while not subscribed.
    pub handles: [u32; 4],
    /// The crowd records `0xD17A48`, `0xD17A64`.
    pub crowd: [CrowdRecord; 2],
    /// `[0xDFBD77]`: nonzero on a client; the frame only unsubscribes then, and the root does nothing.
    pub client: bool,
    /// The `[unported]` sites already logged, by address and text: each logs once.
    pub logged: BTreeSet<(u32, String)>,
}

impl Default for Reactor {
    fn default() -> Reactor {
        Reactor {
            actors: Vec::new(),
            others: Vec::new(),
            pending: [0; 32],
            clock: 0.0,
            elapsed: 0.0,
            cooldown: 0.0,
            dodge_timer: DODGE_PERIOD,
            handles: [0; 4],
            crowd: [CrowdRecord::default(); 2],
            client: false,
            logged: BTreeSet::new(),
        }
    }
}

/// What one run of the root would hand to code that is not ported; the exe hands it on at once and keeps nothing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reacted {
    /// The posts through `0x4F10D0`, in order.
    pub posts: Vec<Post>,
    /// `(attacker, struck)` of each time the attacker arm reaches `0x432740` (`0x59C08F`: `2.0 > amount`, the struck an actor).
    pub attacker_arm: Vec<(u32, u32)>,
}

/// What the leaving of an entity of class 1 posts through `0x42BEF0`: `{2, [obj+0x10], [+0x60], 0x15}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeaveMessage {
    pub at_00: u32,
    /// The object's `+0x10`.
    pub at_04: u32,
    /// The `+0x60` of what the object's vtable `+0xF4` answers.
    pub at_08: u32,
    pub at_0c: u32,
}

/// The squared distance in the ground plane (`0x59B3F0`, `0x59BC30`, `0x59B2A0`): `dx*dx + dz*dz` of the point minus the person.
fn ground_sq(at: [f32; 3], p: [f32; 3]) -> f32 {
    let dx = at[0] - p[0];
    let dz = at[2] - p[2];
    dx * dx + dz * dz
}

/// The squared distance in three dimensions (`0x59AFF0`, `0x59B0E0`): `dx*dx + dz*dz + dy*dy`, added in that order.
fn space_sq(at: [f32; 3], p: [f32; 3]) -> f32 {
    let dx = at[0] - p[0];
    let dy = at[1] - p[1];
    let dz = at[2] - p[2];
    dx * dx + dz * dz + dy * dy
}

/// The squared distance of `a` from the segment from `p` along `v` for [`DODGE_AHEAD`] seconds (`0x59B78A..0x59B8D6`).
fn path_sq(a: [f32; 3], p: [f32; 3], v: [f32; 3]) -> f32 {
    let end = [v[0] * DODGE_AHEAD + p[0], v[1] * DODGE_AHEAD + p[1], v[2] * DODGE_AHEAD + p[2]];
    let s = [end[0] - p[0], end[1] - p[1], end[2] - p[2]];
    let d = [a[0] - p[0], a[1] - p[1], a[2] - p[2]];
    let dot = s[2] * d[2] + s[1] * d[1] + s[0] * d[0];
    let from_start = d[2] * d[2] + d[1] * d[1] + d[0] * d[0];
    // `comiss 0, dot; jc`: a dot at or below zero is before the start.
    if 0.0 >= dot {
        return from_start;
    }
    let len = s[2] * s[2] + s[1] * s[1] + s[0] * s[0];
    if len > dot {
        return from_start - dot / len * dot;
    }
    let e = [a[0] - end[0], a[1] - end[1], a[2] - end[2]];
    e[2] * e[2] + e[1] * e[1] + e[0] * e[0]
}

/// `0x5991F0`: wakes the behaviour `b` for `param` after a random delay (`[0xDFCBAC]`'s draw) in `+0x70`, and keeps `param` in `+0x74`.
pub fn wake_delay(b: &mut Behaviour, param: u32, clock: f32, rng: &mut Lcg) {
    let draw = rng.next_unit();
    b.at_70 = (draw * WAKE_SPREAD + clock + NEAR_SQ).to_bits();
    b.at_74 = param;
}

/// The caller's two arrays and the count [`gather`] fills (`param_1`, `param_3`, `param_4` of `0x59B0E0`).
pub struct Gathered<'a> {
    /// `*param_1`: how many are in the arrays; [`gather`] continues from it.
    pub count: &'a mut usize,
    /// `param_3`: the guids.
    pub guids: &'a mut [u32],
    /// `param_4`: the float of each guid's row.
    pub values: &'a mut [f32],
}

/// `0x59B0E0` (`eax` the list, the rest on the stack): walks the entities of `list` (each a guid: the exe reads `+0x10` of the
/// list node's object) and, for each other than `skip` whose position (zeros when `None`) is within [`GATHER_SQ`] of `at` in space, appends its guid
/// and the float of its row in the pool `0x17BC228` (`row`, `0.0` for no row) to `out`, until its count reaches `most`.
pub fn gather(list: &[u32], at: [f32; 3], skip: u32, most: usize, out: &mut Gathered, positions: Positions, row: &dyn Fn(u32) -> Option<f32>) {
    for &guid in list {
        if *out.count >= most {
            break;
        }
        if guid == skip {
            continue;
        }
        let p = positions(guid).unwrap_or([0.0; 3]);
        if GATHER_SQ > space_sq(at, p) {
            let n = *out.count;
            out.guids[n] = guid;
            out.values[n] = row(guid).unwrap_or(0.0);
            *out.count = n + 1;
        }
    }
}

impl Reactor {
    /// `0x59B270` (`edx` the guid): the actor with that guid, `None` where the exe answers 0.
    pub fn find(&self, guid: u32) -> Option<usize> {
        self.actors.iter().position(|a| a.guid == guid)
    }

    /// `0x59B550` (the guid on the stack): puts it in the first free slot of the pending list; a full list drops it.
    pub fn pend(&mut self, guid: u32) {
        if let Some(slot) = self.pending.iter_mut().find(|s| **s == 0) {
            *slot = guid;
        }
    }

    /// `0x59AC20` (`eax` the guid): makes the actor of `guid` unless it has one or the table is full, runs it once with
    /// `dt` 0 ([`run_actor`]), and, when the guid was waiting in the pending list, starts its "Flee" ([`Actor::flee_start`])
    /// and frees the slot.
    pub fn enter(&mut self, guid: u32, rng: &mut Lcg, calls: &mut dyn BehaviourCalls) {
        if self.find(guid).is_some() || self.actors.len() >= ACTOR_CAPACITY {
            return;
        }
        let mut actor = Actor::new(guid, self.clock, rng);
        run_actor(&mut actor, 0.0, calls);
        if let Some(slot) = self.pending.iter().position(|&g| g == guid) {
            if let Some(flee) = actor.behaviours.of(pandemic_hash_m2("Flee")) {
                actor.flee_start(flee, self.clock);
            }
            self.pending[slot] = 0;
        }
        self.actors.push(actor);
    }

    /// `0x59AD20` (`edi` the guid): frees its actor and moves the last one into its place; for an entity of class 1
    /// (`object` answers its `+0x10` and the `+0x60` word, `None` for another class or none) answers the message the exe
    /// posts through `0x42BEF0`. Then takes the guid out of the second table in the same way.
    pub fn leave(&mut self, guid: u32, object: &dyn Fn(u32) -> Option<(u32, u32)>) -> Option<LeaveMessage> {
        let mut message = None;
        if let Some(i) = self.find(guid) {
            self.actors.swap_remove(i);
            message = object(guid).map(|(at_04, at_08)| LeaveMessage { at_00: 2, at_04, at_08, at_0c: 0x15 });
            if message.is_some() {
                self.unported_once(0x0042_BEF0, "the post of a leaving person's message: it is handed to the caller");
            }
        }
        if let Some(i) = self.others.iter().position(|&g| g == guid) {
            self.others.swap_remove(i);
        }
        message
    }

    /// `0x59B990` (the native `0x5FD370`): on a server takes a handle of each queue whose handle word is 0.
    pub fn subscribe(&mut self, queues: &mut dyn ReactorQueues) {
        if self.client {
            return;
        }
        for (i, handle) in self.handles.iter_mut().enumerate() {
            if *handle == 0 {
                *handle = queues.subscribe(i);
            }
        }
    }

    /// `0x59B9F0`: gives back every handle that is held and zeroes its word.
    pub fn unsubscribe(&mut self, queues: &mut dyn ReactorQueues) {
        for (i, handle) in self.handles.iter_mut().enumerate() {
            if *handle != 0 {
                queues.unsubscribe(i, *handle);
                *handle = 0;
            }
        }
    }

    /// `0x59AFF0` (`at`, the list, `skip`): the guids of the actors other than `skip` within [`NEAR_SQ`] of `at` in space,
    /// at most 16 (the exe stops looking once it has 16). Fills `out` and answers how many.
    pub fn near(&self, at: [f32; 3], out: &mut [u32; 16], skip: u32, positions: Positions) -> usize {
        let mut n = 0;
        for a in &self.actors {
            if n >= 16 {
                break;
            }
            if a.guid != skip {
                let p = positions(a.guid).unwrap_or([0.0; 3]);
                if NEAR_SQ > space_sq(at, p) {
                    out[n] = a.guid;
                    n += 1;
                }
            }
        }
        n
    }

    /// Sets the trigger byte of actor `index`'s "Flee" behaviour, found in its table.
    fn trigger_flee(&mut self, index: usize) {
        if let Some(a) = self.actors.get_mut(index) {
            let flee = a.behaviours.of(pandemic_hash_m2("Flee"));
            a.set_trigger(flee);
        }
    }

    /// `0x59B4E0` (`eax` the actor's index, the flag on the stack): sets the trigger byte of the actor's "Flee" behaviour, and with
    /// `stamp` the cooldown to the clock plus [`COOLDOWN`].
    pub fn alarm(&mut self, index: usize, stamp: bool) {
        self.trigger_flee(index);
        if stamp {
            self.cooldown = self.clock + COOLDOWN;
        }
    }

    /// `0x59B3F0`: every actor within `radius` of `at` on the ground gets [`Reactor::alarm`]; without `force` nothing happens
    /// while the clock is past the cooldown.
    pub fn flee_within(&mut self, at: [f32; 3], radius: f32, force: bool, positions: Positions) {
        if !force && self.clock > self.cooldown {
            return;
        }
        let reach = radius * radius;
        for i in 0..self.actors.len() {
            let p = positions(self.actors[i].guid).unwrap_or([0.0; 3]);
            if reach > ground_sq(at, p) {
                self.alarm(i, force);
            }
        }
    }

    /// `0x59BC30` (a weapon event): every actor within [`GUNFIRE_REACH_SQ`] of the weapon on the ground gets his "Flee" trigger, the
    /// cooldown, and a post through `0x4F10D0` (the posts are handed back).
    pub fn gunfire(&mut self, event: &WeaponEvent, positions: Positions) -> Vec<Post> {
        let mut posts = Vec::new();
        let weapon = positions(event.weapon).unwrap_or([0.0; 3]);
        for i in 0..self.actors.len() {
            let p = positions(self.actors[i].guid).unwrap_or([0.0; 3]);
            if GUNFIRE_REACH_SQ > ground_sq(weapon, p) {
                self.alarm(i, true);
                posts.push(Post {
                    at_2d_bit0: false,
                    guid: self.actors[i].guid,
                    kind: GUNFIRE_POST_KIND,
                    at_08: 0,
                    at_0c: 0,
                    at_10: [0; 2],
                    value: GUNFIRE_POST_VALUE,
                    at_24: 1,
                    tail: [0; 2],
                });
            }
        }
        posts
    }

    /// `0x59BA60` (the hit record on the stack): every actor within [`GUNFIRE_REACH_SQ`] on the ground of the record's
    /// point (`+0x24`, `+0x2C`) gets his "Flee" trigger, the cooldown, and a post through `0x4F10D0` that names the
    /// weapon and its owner (the posts are handed back).
    pub fn hit(&mut self, record: &[u8; 0x5C], rows: HitRows, positions: Positions) -> Vec<Post> {
        let word = |o: usize| u32::from_le_bytes([record[o], record[o + 1], record[o + 2], record[o + 3]]);
        let weapon = (rows.projectile_74)(word(0)).unwrap_or(0);
        let owner = if weapon != 0 { (rows.weapon_18)(weapon).unwrap_or(0) } else { 0 };
        let (x, z) = (f32::from_bits(word(0x24)), f32::from_bits(word(0x2C)));
        let mut posts = Vec::new();
        for i in 0..self.actors.len() {
            let p = positions(self.actors[i].guid).unwrap_or([0.0; 3]);
            let dx = x - p[0];
            let dz = z - p[2];
            if GUNFIRE_REACH_SQ > dz * dz + dx * dx {
                self.alarm(i, true);
                posts.push(Post {
                    at_2d_bit0: false,
                    guid: self.actors[i].guid,
                    kind: HIT_POST_KIND,
                    at_08: weapon,
                    at_0c: owner,
                    at_10: [0; 2],
                    value: GUNFIRE_POST_VALUE,
                    at_24: 0,
                    tail: [0; 2],
                });
            }
        }
        posts
    }

    /// Logs `text` the first time `address` is reached.
    fn unported_once(&mut self, address: u32, text: &str) {
        log_once(&mut self.logged, address, text);
    }

    /// `0x59B2A0` (`param`, a guid; `at` its position): every actor within [`WATCH_REACH_SQ`] of `at` on the ground whose "WatchPanic"
    /// behaviour exists gets [`wake_delay`] with `param`.
    pub fn watch_panic(&mut self, param: u32, positions: Positions, rng: &mut Lcg) {
        let at = positions(param).unwrap_or([0.0; 3]);
        for i in 0..self.actors.len() {
            let p = positions(self.actors[i].guid).unwrap_or([0.0; 3]);
            if WATCH_REACH_SQ > ground_sq(at, p) {
                let clock = self.clock;
                if let Some(b) = self.actors[i].behaviours.of(pandemic_hash_m2("WatchPanic")) {
                    if let Some(b) = self.actors[i].behaviours.all.get_mut(b) {
                        wake_delay(b, param, clock, rng);
                    }
                }
            }
        }
    }

    /// `0x59BE00`: empties the four queues in the exe's order. Not run for a client (`[0xDFBD77]`).
    ///
    /// Ported: the hits ([`Reactor::hit`]); the weapon events (gunfire hashes to [`Reactor::gunfire`]); the damage queue's
    /// strong blows (an amount above [`BLOW_MIN`]: radius = amount * [`BLOW_RADIUS_SCALE`] clamped to
    /// [`BLOW_RADIUS_MIN`]..[`BLOW_RADIUS_MAX`], from the struck entity's position, to [`Reactor::flee_within`] with
    /// `force`). Logged and not run: the struck actor's "FakeDead" arm (`0x5981A0`, and the attacker's object `0x432740`
    /// with the "RunInDir" / "Flee" orders it leads to), and the destroy messages' box (`0x649C00`, `0x431480`).
    pub fn react(&mut self, drained: &Drained, rows: HitRows, positions: Positions) -> Reacted {
        let mut out = Reacted::default();
        if self.client {
            return out;
        }
        for record in drained.hits {
            let posts = self.hit(record, rows, positions);
            out.posts.extend(posts);
        }
        for e in drained.weapon {
            if e.hash == GUNFIRE_KINDS[0] || e.hash == GUNFIRE_KINDS[1] {
                let posts = self.gunfire(e, positions);
                out.posts.extend(posts);
            }
        }
        for slot in drained.damage {
            let struck = u32::from_le_bytes([slot[0], slot[1], slot[2], slot[3]]);
            let amount = f32::from_le_bytes([slot[8], slot[9], slot[10], slot[11]]);
            if amount > BLOW_MIN {
                let scaled = amount * BLOW_RADIUS_SCALE;
                let radius = scaled.clamp(BLOW_RADIUS_MIN, BLOW_RADIUS_MAX);
                let at = positions(struck).unwrap_or([0.0; 3]);
                self.flee_within(at, radius, true, positions);
            }
            if let Some(i) = self.find(struck) {
                if self.actors[i].behaviours.of(pandemic_hash_m2("FakeDead")).is_some() {
                    self.unported_once(0x0059_81A0, "the struck actor's FakeDead behaviour");
                }
                // `0x59C084..0x59C08F`: `comiss [0xDFD67C], amount; jbe skip`, the amount (`+8`) on both paths: the three pushes of
                // `0x59B3F0` are still on the stack at the reload `0x59BFC1` (`movss xmm0,[esp+0xB4]`), removed at `0x59BFCA`.
                if SOFT_BLOW > amount {
                    let attacker = u32::from_le_bytes([slot[0x18], slot[0x19], slot[0x1A], slot[0x1B]]);
                    out.attacker_arm.push((attacker, struck));
                    self.unported_once(0x0043_2740, "the attacker's object: the order to flee from a slow attacker is left out");
                }
            }
        }
        for &(_, kind) in drained.destroyed {
            if kind == DESTROY_KINDS[0] || kind == DESTROY_KINDS[1] {
                self.unported_once(0x0043_1480, "the destroyed object's box: the radius pass over it is left out");
            }
        }
        out
    }

    /// `0x59B580` (every [`DODGE_PERIOD`]): for each of the two players' characters in `players` that is attached to
    /// something (its `RuntimePhysicalLink` owner, INFERRED to be the vehicle the character is in: "vehicle" below) moving at
    /// [`DODGE_SPEED_SQ`] or more, every actor within
    /// [`NEAR_SQ`] of the vehicle's path of the next [`DODGE_AHEAD`] seconds, in three dimensions, is to flee from it
    /// ([`Actor::flee_from`]); the first such vehicle counts for each actor. Sets the timer, moves nobody, answers who.
    pub fn dodge_targets(&mut self, players: [u32; 2], link_owner: Lookup, velocities: Velocities, positions: Positions) -> Vec<Dodge> {
        self.dodge_timer = DODGE_PERIOD;
        let mut threats = Vec::new();
        for player in players.into_iter().filter(|&p| p != 0) {
            let Some(vehicle) = link_owner(player).filter(|&v| v != 0) else {
                continue;
            };
            let v = velocity_or_zero(vehicle, velocities);
            if DODGE_SPEED_SQ > v[1] * v[1] + v[2] * v[2] + v[0] * v[0] {
                continue;
            }
            threats.push((position_or_zero(vehicle, positions), v));
        }
        let mut out = Vec::new();
        if threats.is_empty() {
            return out;
        }
        for (actor, a) in self.actors.iter().enumerate() {
            let at = position_or_zero(a.guid, positions);
            if let Some(&(threat, velocity)) = threats.iter().find(|(p, v)| NEAR_SQ > path_sq(at, *p, *v)) {
                if let Some(flee) = a.behaviours.of(pandemic_hash_m2("Flee")) {
                    out.push(Dodge { actor, flee, velocity, threat });
                }
            }
        }
        out
    }

    /// `0x59B580`: [`Reactor::dodge_targets`], each told to flee.
    pub fn dodge(&mut self, players: [u32; 2], link_owner: Lookup, velocities: Velocities, positions: Positions) {
        for d in self.dodge_targets(players, link_owner, velocities, positions) {
            let clock = self.clock;
            if let Some(a) = self.actors.get_mut(d.actor) {
                a.flee_from(d.flee, d.velocity, d.threat, clock, positions);
            }
        }
    }

    /// The first two characters that are not 0, as `0x59AE40` copies them into `[0xEDAC80]`, `[0xEDAC84]`.
    pub fn player_words(characters: &[u32]) -> [u32; 2] {
        let mut words = [0; 2];
        for (w, &c) in words.iter_mut().zip(characters.iter().filter(|&&c| c != 0)) {
            *w = c;
        }
        words
    }

    /// `0x59AE40(dt)`, the reactor's frame. A client gives its queue handles back and does nothing else; otherwise, in
    /// order: subscribe, advance both clocks, list the players' characters, the root ([`Reactor::react`]), the dodge pass
    /// when its timer has run out, every actor's [`run_actor`], and the two crowd events.
    pub fn frame(&mut self, dt: f32, world: &mut dyn ReactorWorld) {
        if self.client {
            self.unsubscribe(world);
            return;
        }
        self.subscribe(world);
        self.elapsed += dt;
        self.clock += dt;
        let players = Reactor::player_words(&world.players());
        let records = world.drain(&self.handles);
        let drained = Drained { hits: &records.hits, weapon: &records.weapon, damage: &records.damage, destroyed: &records.destroyed };
        let reacted = {
            let w: &dyn ReactorWorld = world;
            let positions = |g| w.position(g);
            let projectile = |g| w.projectile_74(g);
            let weapon = |g| w.weapon_18(g);
            self.react(&drained, HitRows { projectile_74: &projectile, weapon_18: &weapon }, &positions)
        };
        for post in reacted.posts {
            self.unported_once(0x004F_10D0, "the post of a reaction: it is handed to the world");
            world.post(post);
        }
        {
            let w: &dyn ReactorWorld = world;
            let positions = |g| w.position(g);
            self.dodge_timer -= dt;
            // `comiss timer, 0; ja`: an unordered timer runs the pass.
            if self.dodge_timer <= 0.0 || self.dodge_timer.is_nan() {
                let owner = |g| w.link_owner(g);
                let velocity = |g| w.velocity(g);
                self.dodge(players, &owner, &velocity, &positions);
            }
            let health = |g| w.health(g);
            let mut calls = Unported { logged: &mut self.logged, health: &health };
            for actor in &mut self.actors {
                run_actor(actor, dt, &mut calls);
            }
        }
        for (record, kind) in self.crowd.iter_mut().zip(CROWD_EVENT_KINDS) {
            if let Some(event) = crowd_event(record, kind, self.clock) {
                log_once(&mut self.logged, 0x0044_6340, "the push of a crowd event: it is handed to the world");
                world.crowd(event);
            }
        }
    }
}
