//! The AI stimulus reactor: the exe's system by which people near gunfire, a strong blow or a destroyed object react
//! (`0x59BE00`, called once a frame by `0x59AE40`, which `0x502510` calls from the master tick's `0x4C9970`).
//!
//! The reactor keeps a table of actors (`[0xED9C80 + 4i]`, count `[0x1175E7C]`), a pending list of 32 guids
//! (`[0x1175E80]`), the clock `[0x1175E6C]` and the panic cooldown `[0x1175E74]`. What it sets on a person is the
//! trigger byte of his behaviour named "Flee" (`+0x70` of the behaviour found under that name's hash in the table at
//! `[actor+0x68]+0x7C`), and, with the stamp, the cooldown (`clock + [0xB9C174]`). The behaviour's own update
//! (`0x593F50`) is not part of the reactor.
//!
//! Where the exe asks the world for a person's position (`0x665AF0`, which answers false and leaves the caller to use
//! zeros), the methods take a [`Positions`] and use zeros on `None`. Nothing calls the reactor: the game would feed it
//! once a frame at `0x4C9970` ([`Reactor::react`]).

use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_formats::shader_registry::pool_find;

/// What `0x665AF0` answers: the translation of the entity `guid`, `None` where it answers false.
pub type Positions<'a> = &'a dyn Fn(u32) -> Option<[f32; 3]>;

/// `[0xB9B700]`: a blow weaker than this (or equal to it) moves nobody (`0x59BF29`).
pub const BLOW_MIN: f32 = 5.0;
/// `[0xB92B58]`: the blow's amount times this is the radius (`0x59BF46`).
pub const BLOW_RADIUS_SCALE: f32 = 0.1;
/// `[0xBA8990]`: the smallest radius of a blow (`0x59BF4E`).
pub const BLOW_RADIUS_MIN: f32 = 3.0;
/// `[0xB977CC]`: the largest radius of a blow (`0x59BF5B`).
pub const BLOW_RADIUS_MAX: f32 = 15.0;
/// `[0xBA874C]`: the squared distance within which gunfire reaches a person (`0x59BCE2`), 20 m.
pub const GUNFIRE_REACH_SQ: f32 = 400.0;
/// `[0xBEAACC]`: the squared distance within which "WatchPanic" is woken (`0x59B351`), 30 m.
pub const WATCH_REACH_SQ: f32 = 900.0;
/// `[0xB97744]`: the squared distance within which [`Reactor::near`] lists a person (`0x59B0A7`), 2 m; also the delay
/// [`wake_delay`] adds (`0x599249`), 4.0, the same word.
pub const NEAR_SQ: f32 = 4.0;
/// `[0xBEAE6C]`: the squared distance within which [`gather`] lists an entity (`0x59B1A8`), 7 m.
pub const GATHER_SQ: f32 = 49.0;
/// `[0xB9C174]`: the stamp's cooldown (`0x59B534`), seconds.
pub const COOLDOWN: f32 = 10.0;
/// `[0xB984AC]`: the word the gunfire post carries at `+0x20` (`0x59BD93`).
pub const GUNFIRE_POST_VALUE: f32 = 50.0;
/// The kind the gunfire post carries at `+4` (`0x59BDA0`).
pub const GUNFIRE_POST_KIND: u32 = 0x937A_B3BB;
/// `[0xB92874]`: the spread of [`wake_delay`]'s draw (`0x599235`).
pub const WAKE_SPREAD: f32 = 2.0;
/// `[0xDFD67C]`: a struck actor's blow below this runs the attacker arm (`0x59C084`); the word is in the data section and nothing writes it.
pub const SOFT_BLOW: f32 = 2.0;

/// The weapon events that wake [`Reactor::gunfire`] (`0x59BEA7`, `0x59BEAE`).
pub const GUNFIRE_KINDS: [u32; 2] = [0x2C49_ADC9, 0x603E_7B14];
/// The destroy messages the root's fourth queue hands to the radius pass (`0x59C1F4`, `0x59C202`).
pub const DESTROY_KINDS: [u32; 2] = [0x1ED7_AD78, 0x3D0D_4C99];

/// One behaviour of a person: the two words the reactor writes (`+0x70`, `+0x74`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Behaviour {
    /// `+0x70`: the trigger byte of "Flee" is its low byte (`0x59B521`); "WatchPanic" keeps its wake time here as an f32
    /// (`0x599251`).
    pub at_70: u32,
    /// `+0x74`: what woke it (`0x599256`).
    pub at_74: u32,
}

/// The behaviours of one person, by the hash of their name: the container at `[actor+0x68]+0x7C`, whose probe is `0x8242B0`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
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
}

/// One actor: the 0x98-byte record `0x59AA10` builds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Actor {
    /// `+0x68`'s behaviours.
    pub behaviours: Behaviours,
    /// `+0x70`: the entity.
    pub guid: u32,
    /// `+0x74`: his class, 0..3 (`0x59AE40` counts them).
    pub class: u32,
}

/// What `0x59BC30` posts through `0x4F10D0`: the words it writes (`+0x14`, `+0x18` and the bytes past `+0x2C` are left as they were,
/// except bit 0 of the byte at `+0x2D`, which `0x59BD82` clears: `and byte [esp+0x55],0xFE`, and `0x4F10D9` tests first).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Post {
    /// `+0x2D` bit 0: clear (`0x59BD82`).
    pub at_2d_bit0: bool,
    /// `+0`: the actor.
    pub guid: u32,
    /// `+4`: [`GUNFIRE_POST_KIND`].
    pub kind: u32,
    /// `+8`, `+0xC`, `+0x10`, `+0x1C`: 0.
    pub zero: [u32; 4],
    /// `+0x20`: [`GUNFIRE_POST_VALUE`].
    pub value: f32,
    /// `+0x24`: 1.
    pub one: u32,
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

/// The reactor.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reactor {
    /// `[0xED9C80 + 4i]`, count `[0x1175E7C]`.
    pub actors: Vec<Actor>,
    /// `[0x1175E80 + 4i]`: the guids waiting to become actors; 0 is a free slot.
    pub pending: [u32; 32],
    /// `[0x1175E6C]`: the clock, seconds.
    pub clock: f32,
    /// `[0x1175E74]`: the cooldown's end ([`Reactor::alarm`]).
    pub cooldown: f32,
    /// `[0xDFBD77]`: nonzero on a client; the root does nothing then (`0x59BE0C`, `jnz 0x59C414`).
    pub client: bool,
    /// Which `[unported]` sites have been logged (bit per site): each logs once.
    pub logged: u32,
}

/// What one run of the root would hand to code that is not ported; the exe hands it on at once and keeps nothing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reacted {
    /// The posts through `0x4F10D0`, in order.
    pub posts: Vec<Post>,
    /// `(attacker, struck)` of each time the attacker arm reaches `0x432740` (`0x59C08F`: `2.0 > amount`, the struck an actor).
    pub attacker_arm: Vec<(u32, u32)>,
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

/// `0x5991F0`: wakes the behaviour `b` for `param` after a random delay (`[0xDFCBAC]`'s draw) in `+0x70`, and keeps `param` in `+0x74`.
pub fn wake_delay(b: &mut Behaviour, param: u32, clock: f32, rng: &mut mercs2_core::random::Lcg) {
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

    /// `0x59B4E0` (`eax` the actor's index, the flag on the stack): sets the trigger byte of the actor's "Flee" behaviour, and with
    /// `stamp` the cooldown to the clock plus [`COOLDOWN`].
    pub fn alarm(&mut self, index: usize, stamp: bool) {
        if let Some(a) = self.actors.get_mut(index) {
            if let Some(b) = a.behaviours.of(pandemic_hash_m2("Flee")) {
                if let Some(b) = a.behaviours.all.get_mut(b) {
                    b.at_70 = (b.at_70 & !0xFF) | 1;
                }
            }
        }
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
    /// cooldown, and a post through `0x4F10D0` (not ported: logged once, the posts handed back).
    pub fn gunfire(&mut self, event: &WeaponEvent, positions: Positions) -> Vec<Post> {
        let mut posts = Vec::new();
        let weapon = positions(event.weapon).unwrap_or([0.0; 3]);
        for i in 0..self.actors.len() {
            let p = positions(self.actors[i].guid).unwrap_or([0.0; 3]);
            if GUNFIRE_REACH_SQ > ground_sq(weapon, p) {
                let guid = self.actors[i].guid;
                if let Some(b) = self.actors[i].behaviours.of(pandemic_hash_m2("Flee")) {
                    if let Some(b) = self.actors[i].behaviours.all.get_mut(b) {
                        b.at_70 = (b.at_70 & !0xFF) | 1;
                    }
                }
                self.cooldown = self.clock + COOLDOWN;
                self.unported_once(1, "[unported] 0x004F10D0 the AI post of the gunfire message");
                posts.push(Post { at_2d_bit0: false, guid, kind: GUNFIRE_POST_KIND, zero: [0; 4], value: GUNFIRE_POST_VALUE, one: 1, tail: [0; 2] });
            }
        }
        posts
    }

    /// Logs `text` the first time site `bit` is reached.
    fn unported_once(&mut self, bit: u32, text: &str) {
        if self.logged & (1 << bit) == 0 {
            self.logged |= 1 << bit;
            println!("{text}");
        }
    }

    /// `0x59B2A0` (`param`, a guid; `at` its position): every actor within [`WATCH_REACH_SQ`] of `at` on the ground whose "WatchPanic"
    /// behaviour exists gets [`wake_delay`] with `param`.
    pub fn watch_panic(&mut self, param: u32, positions: Positions, rng: &mut mercs2_core::random::Lcg) {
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
    /// Ported: the weapon events (gunfire hashes to [`Reactor::gunfire`]); the damage queue's strong blows (an amount above
    /// [`BLOW_MIN`]: radius = amount * [`BLOW_RADIUS_SCALE`] clamped to [`BLOW_RADIUS_MIN`]..[`BLOW_RADIUS_MAX`], from the struck
    /// entity's position, to [`Reactor::flee_within`] with `force`). Logged and not run: `0x59BA60` for each hit, the struck actor's
    /// "FakeDead" arm (`0x5981A0`, and the attacker's object `0x432740` with the "RunInDir" / "Flee" orders it leads to), and the
    /// destroy messages' box (`0x649C00`, `0x431480`).
    pub fn react(&mut self, drained: &Drained, positions: Positions) -> Reacted {
        let mut out = Reacted::default();
        if self.client {
            return out;
        }
        if !drained.hits.is_empty() {
            self.unported_once(0, "[unported] 0x0059BA60 the hit ring's radius pass");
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
                    self.unported_once(2, "[unported] 0x005981A0 the struck actor's FakeDead behaviour");
                }
                // `0x59C084..0x59C08F`: `comiss [0xDFD67C], amount; jbe skip`, the amount (`+8`) on both paths: the three pushes of
                // `0x59B3F0` are still on the stack at the reload `0x59BFC1` (`movss xmm0,[esp+0xB4]`), removed at `0x59BFCA`.
                if SOFT_BLOW > amount {
                    let attacker = u32::from_le_bytes([slot[0x18], slot[0x19], slot[0x1A], slot[0x1B]]);
                    out.attacker_arm.push((attacker, struck));
                    self.unported_once(3, "[unported] 0x00432740 the attacker's object: the order to flee from a slow attacker is left out");
                }
            }
        }
        for &(_, kind) in drained.destroyed {
            if kind == DESTROY_KINDS[0] || kind == DESTROY_KINDS[1] {
                self.unported_once(4, "[unported] 0x00431480 the destroyed object's box: the radius pass over it is left out");
            }
        }
        out
    }
}
