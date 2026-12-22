//! The person's ragdoll (PhysicsActorRagdoll `0x017BF928`, owner class `0xBA9E00`) on the bodies of
//! [`mercs2_physics::hkp::ragdoll`]: who gets one ([`Start`]), how it starts, how it poses him and where he then is.
//!
//! - **Start**, the mode setter `0x690F50` and the first run of `0x43F6D0` → `0x43E4F0`: the character's phantom leaves the
//!   world (the human actor's slot `+0x20`), the twelve bodies and eleven joints enter it limp (slot `+0x1C` `0x43EEB0`),
//!   each body put where the pose he is in puts it ([`mercs2_anim::ragdoll`]), with no velocity, or, for an animated
//!   death (`+0x324` bit 1), the velocity his bone had over the last frame (`0x43E350`, `0x43EBB0`..).
//! - **Every frame**, `0x43F6D0` (the controller's slot `+0x14` `0x691730`): his entity takes the transform of the hips' body,
//!   the bodies go through the second map onto his skeleton, and the bones without a body follow their parents with the
//!   controller's own pose.
//! - **Rest**, `0x43E150`: the seconds he has been still.
//!
//! Not run, each named where it is passed over: the powered ragdoll (`+0x324` bit 3: motors ramped by `0x43F4E0` to 100
//! towards the poses of animation `0xC3873D40`, `0x440540`), which `0x690F50` asks for with a vector (a rider thrown from a
//! vehicle: the link event kind 4 of `0x694000`, modes 0 and 1, whose reader's poster runs in the SecuROM VM) or when
//! `0x68B960` finds an amount above 0.01 in a record that is not read; a living man's ragdoll (`KnockDown`, the melee
//! falls) and the way back out of one (`0x6910A0`); the spin damper `0x43F060` for a person with the bone `0xFAEFB386` in
//! water or air (its gate `0x6886A0` is not read); the fall's damage `0x43F5F0`.

use std::collections::HashMap;
use std::sync::Arc;

use mercs2_anim::ragdoll::{local_pose, model_pose, MapSkeleton, Place, SkeletonMap, BONE_ROOT};
use mercs2_core::glam::{Quat, Vec3};
use mercs2_core::{Entity, Transform, World};
use mercs2_physics::hkp::body::ModelPhysics;
use mercs2_physics::hkp::buoyancy::LinkOwner;
use mercs2_physics::hkp::ragdoll::{RagdollInstance, RagdollTemplate};
use mercs2_physics::hkp::HavokWorld;

use crate::havok::{HavokGame, Link};
use crate::spawn::{CivSkeleton, HumanAnimationControllerNEW};

/// `0x63FEB0`: the class the ragdoll's owner answers (its vtable `+0xE0`).
pub const RAGDOLL_TYPE: i32 = 0xC;
/// `f32 [0xBA9050]`: the square of the distance that counts as moved.
const STILL_SQUARED: f32 = f32::from_bits(0x3C23_D70B);

/// Why a man's ragdoll starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    /// His action's ragdoll word is `FULL` (`Die`, `Dead`): `0x691CE0` → `0x690F50(0, 0, 0, 0)`, limp and at rest.
    Full,
    /// His action's clip is two frames from its end and the word is `ON_END` (`DieAnimatedRagdoll`): `0x68B8D0` →
    /// `0x690F50(1, 0, 0, 0)`, limp, his bodies going on as his bones went.
    AtEnd,
    /// A living man's: his action `Knockdown` (ragdoll word `FULL`, no clip) through `0x690F50`. He lies, then `Stand` ([`stand_posts`])
    /// and the way out `0x6910A0` ([`release`]).
    Living,
}

/// `Stand` (`0xAB3B572B`): the event `0x4FA30A` posts to a man lying (KnockedDown / Idle) once his Knockdown seconds are over.
pub const EVENT_STAND: u32 = 0xAB3B_572B;
const STANCE_KNOCKED_DOWN: u32 = 0x3536_5D24;
const ACTION_IDLE: u32 = 0xB4DA_003B;
/// `[0xBBB99C]` = 0.5 (dump): the seconds a ragdoll's `+0x300` must have counted (`0x4FA224`).
const SETTLED_SECONDS: f32 = 0.5;
/// `[0xBEAB28]` = 19.0 (dump): the ragdoll age (`+0x304`, capped at `[0xB9B980]` = 20.0 by `0x43E30C..0x43E31E`) that counts as settled (`0x4FA235`).
const SETTLED_AGE: f32 = 19.0;

/// The entity is posed and moved by its ragdoll.
#[derive(Clone, Copy, Debug)]
pub struct Ragdolled;

/// One man's.
struct Person {
    instance: RagdollInstance,
    to_person: SkeletonMap,
    /// `+0x2AC` the place he was last seen to have left, `+0x308` the seconds since.
    rest_point: Vec3,
    still: f32,
    /// Diagnostic: the widest a joint has opened (m), and whether his rest was reported.
    widest_gap: f32,
    reported: bool,
    /// The seconds since it started (the controller's timer `+0x28` / `+0x2C`).
    age: f32,
    /// Started by [`Start::Living`]: only his ragdoll is let go of by [`release`].
    living: bool,
    /// `+0x300` (`0x43E2AC..0x43E2C3`): the seconds counted while `+0x308` is above 0, else 0.
    settled: f32,
    /// The seconds he has been in KnockedDown / Idle (`0x4FA264`: ticks since the state's stamp `+0x10` times `[0xF800AC]`).
    lying: Option<f32>,
    /// The controller's `+0x30` and `+0xF0` lists: the knocks taken while his ragdoll is on, by link ([`Ragdolls::knock`]).
    link_impulses: Vec<Vec3>,
    link_impulses_f0: Vec<Vec3>,
}

/// A shove a person's RagdollController holds (`+0x1BC` the impulse, `+0x1C8` the point, `+0x1D8` the frames it still keeps).
#[derive(Clone, Copy, Debug)]
struct Shove {
    impulse: Vec3,
    point: Vec3,
    frames: u32,
}

/// `[0x00B9B724]`: the size of the shove a round's hit posts (`0x00525CE0`).
pub const ROUND_SHOVE: f32 = 40.0;
/// `[0x00DF9EF8]`, `[0x00DF9F00]`: a shove's factor and its most.
const SHOVE_FACTOR: f32 = 1.5;
const SHOVE_MOST: f32 = 120.0;
/// `[0x00DF9EFC]` · `[0x00B97EEC]`: the least a shove points his way up.
const SHOVE_UP: f32 = 50.0 * 0.01;
/// `[0x00DF9F04]`: the share of the body nearest the point.
const NEAREST_SHARE: f32 = 3.0;
/// `[0x00B92B58]`: a shove's part a body takes for each kilogram; `[0x00BCDB94]`: the most it takes.
const SHOVE_PER_MASS: f32 = 0.1;
const SHOVE_MOST_PER_MASS: f32 = 150.0;
/// `[0x00DF9F10]`, `[0x00DF9F08]`, `[0x00DF9F0C]`: in its first 0.8 s a ragdoll falls with 0.2 rising to 3 times the gravity more.
const HEAVY_SECONDS: f32 = 0.8;
const HEAVY_FROM: f32 = 0.2;
const HEAVY_TO: f32 = 3.0;

/// The process's ragdolls: the template `[0x1175070]` and every person's.
#[derive(Default)]
pub struct Ragdolls {
    template: Option<RagdollTemplate>,
    people: HashMap<u32, Person>,
    shoves: HashMap<u32, Shove>,
    /// Men who left their ragdoll and turn back to the heading their hips lay with, once standing: guid, yaw.
    turning: HashMap<u32, f32>,
}

impl Ragdolls {
    /// Where `guid`'s ragdoll is: its hips' body.
    pub fn position(&self, world: &HavokWorld, guid: u32) -> Option<Vec3> {
        self.people.get(&guid).map(|p| world.motion(p.instance.bodies[0]).transform().0)
    }

    /// The up of `guid`'s entity while his ragdoll places it.
    pub fn up(&self, world: &HavokWorld, guid: u32) -> Option<Vec3> {
        self.people.get(&guid).map(|p| world.motion(p.instance.bodies[0]).transform().1 * Vec3::Y)
    }

    /// The bodies of `guid`'s ragdoll owner (`0xBA9E00`) in its link order, while it is in the world: the owner the knock
    /// arm takes in place of his human actor ([`crate::havok::HavokGame::pump_knocks`]).
    pub fn owner_bodies(&self, guid: u32) -> Option<Vec<usize>> {
        self.people.get(&guid).filter(|p| p.instance.in_world()).map(|p| p.instance.bodies.clone())
    }

    /// `0x6919A0` (RagdollController slot `+0x3C`) on knock record `r`, `up` the up of his transform (`0x665AF0`, the
    /// rotation's second column). Size = min(force · 1.5, 120) (`0x6919A9`..`0x6919D0`). With his ragdoll on (`+0x24`,
    /// set by `0x690F50`, cleared by `0x6910A0`), D · force is added to link `+0x20`'s entry of the controller's
    /// `+0x30` list (`+0xF0` for a record whose `+0x24` is set), which the update `0x691390` hands to `0x692C10` /
    /// `0x6929B0` (`0x691C6A`..`0x691CC5`). Else a record with `+0x24` set, or a point all `FLT_MAX`, is passed over
    /// (`0x6919DD`..`0x691A17`), and any other is kept as his shove ([`Self::hit`]).
    pub fn knock(&mut self, r: &crate::subscriber_queue::KnockRecord, up: Vec3) {
        let on = self.people.get(&r.guid).is_some_and(|p| p.instance.in_world());
        let d = Vec3::from(r.dir);
        if on {
            let p = self.people.get_mut(&r.guid).expect("read above");
            let list = if r.word_24 == 0 { &mut p.link_impulses } else { &mut p.link_impulses_f0 };
            let Ok(at) = usize::try_from(r.link) else { return };
            if list.len() <= at {
                list.resize(at + 1, Vec3::ZERO);
            }
            list[at] += d * r.force;
            return;
        }
        if r.word_24 != 0 || r.point.iter().all(|&c| c == f32::MAX) {
            return;
        }
        self.hit(r.guid, r.force, d, Vec3::from(r.point), up);
    }

    /// `0x006919A0` (RagdollController slot `+0x3C`): `guid` is shoved by `size` along `dir` at `point`. The controller keeps
    /// the last shove for four frames, in which his ragdoll must be in the world. One that points too little along `up` is
    /// turned towards it.
    pub fn hit(&mut self, guid: u32, size: f32, dir: Vec3, point: Vec3, up: Vec3) {
        let mut impulse = dir * (size * SHOVE_FACTOR).min(SHOVE_MOST);
        let way = impulse.normalize_or_zero();
        let along = way.dot(up);
        if along < SHOVE_UP {
            impulse = (way + up * (SHOVE_UP - along)).normalize_or_zero() * impulse.length();
        }
        self.shoves.insert(guid, Shove { impulse, point, frames: 4 });
    }

    /// `0x00691EE0` and `0x006920B0`, the part of the controllers' update `0x00691390` that moves the bodies: the added
    /// gravity of a fresh ragdoll, then the kept shove. Every body takes a share of it by its distance from the body
    /// nearest the point, that one the most, each at the middle between the two.
    pub fn impulses(&mut self, world: &mut HavokWorld, dt: f32) {
        let g = world.world.gravity;
        let mut guids: Vec<u32> = self.people.keys().copied().collect();
        guids.sort_unstable();
        for guid in guids {
            let pending = self.shoves.get(&guid).is_some_and(|s| s.frames > 0);
            let Some(p) = self.people.get_mut(&guid) else { continue };
            // `0x6913AC`..`0x691535`: with his ragdoll on and no shove kept (`+0x1D8` ≤ 0), the knocks of the `+0x30` list,
            // spread by `0x692C10`, each to its link (`0x41C410`); the `+0xF0` list's (`0x6929B0`, `0x41C4E0`) are not
            // ported, and nothing posts a record that fills it. Both lists are emptied every update.
            if p.instance.in_world() && !pending {
                if p.link_impulses_f0.iter().any(|v| *v != Vec3::ZERO) {
                    println!("[unported] 0x006929B0 human 0x{guid:08X}: the RagdollController's +0xF0 list (knock records whose +0x24 is set) is not ported; dropped");
                }
                let mut list = std::mem::take(&mut p.link_impulses);
                list.resize(p.instance.bodies.len(), Vec3::ZERO);
                if spread_link_impulses(&mut list, &p.instance.bodies, world) {
                    for (k, &b) in p.instance.bodies.iter().enumerate() {
                        let j = list[k];
                        let len = (j.x * j.x + j.y * j.y + j.z * j.z).sqrt();
                        if len != 0.0 && !world.is_fixed(b) {
                            world.activate(b);
                            world.motion_mut(b).apply_linear_impulse([j.x, j.y, j.z, 0.0]);
                        }
                    }
                }
            }
            p.link_impulses.clear();
            p.link_impulses_f0.clear();
        }
        for p in self.people.values_mut().filter(|p| p.instance.in_world()) {
            if dt < SHOVE_PER_MASS && p.age < HEAVY_SECONDS {
                let t = p.age / HEAVY_SECONDS;
                let more = ((1.0 - t * t) * HEAVY_FROM + HEAVY_TO * t * t) * dt;
                for &b in &p.instance.bodies {
                    let m = world.motion_mut(b);
                    let f = more * m.mass();
                    m.apply_linear_impulse([g[0] * f, g[1] * f, g[2] * f, 0.0]);
                }
            }
            p.age += dt;
        }
        self.shoves.retain(|guid, s| {
            let Some(p) = self.people.get(guid).filter(|p| p.instance.in_world()) else {
                s.frames -= 1;
                return s.frames > 0;
            };
            let at: Vec<Vec3> = p.instance.bodies.iter().map(|&b| world.motion(b).center_of_mass()).collect();
            let Some(near) = (0..at.len()).min_by(|&a, &b| at[a].distance_squared(s.point).total_cmp(&at[b].distance_squared(s.point))) else { return false };
            for (k, &b) in p.instance.bodies.iter().enumerate() {
                let share = if k == near { NEAREST_SHARE } else { (0.5 * (2.0 - at[k].distance(at[near]))).clamp(0.25, 1.0).powi(2) };
                world.activate(b);
                let m = world.motion_mut(b);
                let mass = m.mass();
                let j = (s.impulse * share * SHOVE_PER_MASS * mass).clamp_length_max(SHOVE_MOST_PER_MASS * mass);
                let point = (at[k] + at[near]) * 0.5;
                m.apply_point_impulse([j.x, j.y, j.z, 0.0], [point.x, point.y, point.z, 0.0]);
            }
            println!("[ragdoll] human 0x{guid:08X}: shoved by {:.1} along ({:.2}, {:.2}, {:.2}), hips now at {:.1} m/s", s.impulse.length(), s.impulse.x, s.impulse.y, s.impulse.z, world.motion(p.instance.bodies[0]).linear_velocity().length());
            false
        });
    }

    /// Build the template from the shipped model ([`mercs2_physics::hkp::ragdoll::RAGDOLL_MODEL`]).
    pub fn load(&mut self, model: &ModelPhysics) -> Result<(), String> {
        self.template = Some(RagdollTemplate::build(model)?);
        Ok(())
    }

    pub fn loaded(&self) -> bool {
        self.template.is_some()
    }

    pub fn active(&self, guid: u32) -> bool {
        self.people.contains_key(&guid)
    }

    /// The linear velocity of body 0 (the hips) of `guid`'s ragdoll: the owner's `+0x4C`.
    pub fn velocity(&self, world: &HavokWorld, guid: u32) -> Option<[f32; 3]> {
        let p = self.people.get(&guid)?;
        Some(world.motion(p.instance.bodies[0]).linear_velocity().to_array())
    }

    /// The seconds `guid`'s ragdoll has been still (`+0x308`).
    pub fn still(&self, guid: u32) -> Option<f32> {
        self.people.get(&guid).map(|p| p.still)
    }

    pub fn len(&self) -> usize {
        self.people.len()
    }

    pub fn is_empty(&self) -> bool {
        self.people.is_empty() && self.turning.is_empty()
    }
}

fn place_of(t: &Transform) -> Place {
    Place::new(t.rotation, t.translation)
}

fn locals_of(pose: &[mercs2_anim::graph::BonePose]) -> Vec<Place> {
    pose.iter().map(|b| Place::new(Quat::from_array(b.rotation).normalize(), Vec3::new(b.translation[0], b.translation[1], b.translation[2]))).collect()
}

/// The person's skeleton for the maps. Two of its bones keep their reference translation, the first and [`BONE_ROOT`] (the
/// lock bytes of the captured skeleton; what sets them is not read).
fn person_skeleton(sk: &CivSkeleton) -> MapSkeleton {
    MapSkeleton {
        names: sk.bone_hashes.clone(),
        parents: sk.parents.clone(),
        reference: locals_of(&sk.reference),
        locked: sk.bone_hashes.iter().enumerate().map(|(b, n)| b == 0 || *n == BONE_ROOT).collect(),
    }
}

/// The ragdoll's skeleton `[0x117506C]` (`FUN_00888C50`): a bone a body, its reference the bodies' places in the template,
/// every translation but the root's locked.
fn ragdoll_skeleton(t: &RagdollTemplate) -> MapSkeleton {
    let model: Vec<Place> = t
        .bodies
        .iter()
        .map(|b| {
            let (p, q) = b.motion.transform();
            Place::new(q, p)
        })
        .collect();
    let parents: Vec<i16> = t.bodies.iter().map(|b| b.parent.map_or(-1, |p| p as i16)).collect();
    MapSkeleton { names: t.bodies.iter().map(|b| b.bone).collect(), reference: local_pose(&parents, &model), locked: parents.iter().map(|&p| p >= 0).collect(), parents }
}

/// What a frame of the ragdolls reads of the game.
pub struct Reads<'a> {
    pub entity_of: &'a dyn Fn(u32) -> Option<Entity>,
    pub skeleton: &'a mut dyn FnMut(u32) -> Result<Arc<CivSkeleton>, String>,
    /// [`crate::spawn::instance_pose_records`] of a guid.
    pub records: &'a dyn Fn(u32) -> Result<std::cell::RefMut<'a, Vec<mercs2_core::PoseRecord>>, String>,
}

/// One frame, after the world's step and the controllers' Update: the ragdolls `starts` ask for start, and every person
/// with one is posed and placed by it. A man whose ragdoll cannot be made keeps his pose; that is said once.
///
/// Returns the events the lying post to their state machines (`Stand`, [`EVENT_STAND`]).
pub fn update(ecs: &mut World, game: &mut HavokGame, world: &mut HavokWorld, starts: &[(u32, Start)], dt: f32, reads: &mut Reads) -> Vec<[u32; 3]> {
    let mut posts = Vec::new();
    for &(guid, why) in starts {
        if game.ragdolls.active(guid) {
            continue;
        }
        if let Err(e) = start(ecs, game, world, guid, why, reads) {
            game.note_unported(format!("0x690F50: the ragdoll of 0x{guid:08X} did not start: {e}"));
        }
    }
    let mut guids: Vec<u32> = game.ragdolls.people.keys().copied().collect();
    guids.sort_unstable();
    for guid in guids {
        let Some(entity) = (reads.entity_of)(guid).filter(|&e| ecs.contains(e)) else {
            remove(game, world, guid);
            continue;
        };
        if let Err(e) = pose(ecs, game, world, guid, entity, dt, reads) {
            game.note_unported(format!("0x43F6D0: the ragdoll of 0x{guid:08X} does not pose him: {e}"));
        }
        let Some(person) = game.ragdolls.people.get_mut(&guid).filter(|p| p.living) else { continue };
        let Ok(state) = ecs.get::<&mercs2_core::HumanState>(entity).map(|s| (s.stance, s.action)) else { continue };
        // 0x43E2AC: +0x300 counts while the body is still, else 0.
        person.settled = if person.still > 0.0 { person.settled + dt } else { 0.0 };
        if state == (STANCE_KNOCKED_DOWN, ACTION_IDLE) {
            let lying = person.lying.map_or(0.0, |t| t + dt);
            person.lying = Some(lying);
            let duration = ecs.get::<&mercs2_core::RtHuman>(entity).map_or(0.0, |r| r.words_18[8]);
            // 0x4FA271..0x4FA27D: the seconds in the state above RTHuman +0x38, and the ragdoll settled (0x4FA224, 0x4FA235).
            if lying > duration && (person.settled > SETTLED_SECONDS || person.age > SETTLED_AGE) {
                posts.push([guid, EVENT_STAND, 0]);
            }
            continue;
        }
        person.lying = None;
    }
    turn_back(ecs, game, dt, reads);
    posts
}

/// The ragdoll model `0xB9BAC8B5`'s template, built the first time it is needed (`[0x1175070]`, `0x43D800`).
pub fn load_template(game: &mut HavokGame, stream: &std::cell::RefCell<crate::game_world::StreamingWorld>) -> Result<(), String> {
    if game.ragdolls.loaded() {
        return Ok(());
    }
    let m = stream.borrow_mut().havok_model(mercs2_physics::hkp::ragdoll::RAGDOLL_MODEL)?;
    let m = m.ok_or("the ragdoll model 0xB9BAC8B5 has no PHY2 chunk")?;
    game.ragdolls.load(&m.physics)
}

/// The RagdollController's `+0x34`, `0x691CE0`, on a transition record of `guid` (from the transition reader, after his
/// controller's `+0x34`): his HumanStateMachine record (`0xDF9990`; none: nothing); its current action record `+0x1C` with the
/// ragdoll word `FULL` (`0x4294EBA2`, `0x691D44`) starts his ragdoll through `0x690F50` with the arguments of the
/// controller's mode `+0x20` (2 from the ctor `0x690D6F` and after every call, `0x691D8E`: `(0, 0, 0, 0)`), which does
/// nothing while it is on (`+0x24`, `0x690F6C`); any other action, or none, lets go of it (`0x6910A0`, which does
/// nothing while it is off, `0x6910B0`). A `KnockDown` ragdoll is a living man's ([`Start::Living`]).
pub fn transition(ecs: &mut World, game: &mut HavokGame, world: &mut HavokWorld, guid: u32, reads: &mut Reads) {
    let Some(entity) = (reads.entity_of)(guid).filter(|&e| ecs.contains(e)) else { return };
    let Ok(records) = ecs.get::<&mercs2_player::state_table::HsmRecords>(entity) else { return };
    let full = records.current_action().map(|a| a.ragdoll) == Some(crate::spawn::RAGDOLL_FULL);
    drop(records);
    if full {
        if game.ragdolls.active(guid) {
            return;
        }
        let action = ecs.get::<&mercs2_core::HumanState>(entity).map_or(0, |s| s.action);
        let why = if action == crate::spawn::ACTION_KNOCKDOWN { Start::Living } else { Start::Full };
        if let Err(e) = start(ecs, game, world, guid, why, reads) {
            game.note_unported(format!("0x690F50: the ragdoll of 0x{guid:08X} did not start: {e}"));
        }
    } else if game.ragdolls.active(guid) {
        if let Err(e) = release_one(ecs, game, world, guid, reads) {
            game.note_unported(format!("0x6910A0: the ragdoll of 0x{guid:08X} was not let go of: {e}"));
        }
    }
}

/// RECORDED, not read from the exe: the original's men (`scenes/people/knockdown_heading`, two men) stand up facing the way of the release
/// (`0x6910A0`), then turn back to the yaw their hips lay with at 360 degrees a second (4 steps of 36.0 degrees in 0.100 s) by the shortest way, and stop on it
/// (the lying yaws -109.48 and -73.82 .. -72.67, the end yaws -109.42 and -72.64). The exe code that turns an upright man to a heading
/// (`0x42A2F0`, the human's heading `+0x160`) is not ported for people other than the player.
const TURN_BACK_RATE: f32 = std::f32::consts::TAU;

fn turn_back(ecs: &mut World, game: &mut HavokGame, dt: f32, reads: &mut Reads) {
    let mut guids: Vec<u32> = game.ragdolls.turning.keys().copied().collect();
    guids.sort_unstable();
    for guid in guids {
        let target = game.ragdolls.turning[&guid];
        let entity = (reads.entity_of)(guid).filter(|&e| ecs.contains(e));
        let stance = entity.and_then(|e| ecs.get::<&mercs2_core::HumanState>(e).ok().map(|s| s.stance));
        let (Some(entity), Some(stance)) = (entity, stance) else {
            game.ragdolls.turning.remove(&guid);
            continue;
        };
        if game.ragdolls.active(guid) {
            game.ragdolls.turning.remove(&guid);
            continue;
        }
        if stance == STANCE_KNOCKED_DOWN {
            continue;
        }
        let Ok(mut t) = ecs.get::<&mut Transform>(entity) else { continue };
        let now = t.rotation.to_euler(mercs2_core::glam::EulerRot::YXZ).0;
        let tau = std::f32::consts::TAU;
        let gap = (target - now + std::f32::consts::PI).rem_euclid(tau) - std::f32::consts::PI;
        let step = TURN_BACK_RATE * dt;
        if gap.abs() <= step {
            t.rotation = Quat::from_rotation_y(target);
            game.ragdolls.turning.remove(&guid);
        } else {
            t.rotation = Quat::from_rotation_y(now + step * gap.signum());
        }
    }
}

/// `0x6910A0`, the way out: the bodies leave the world, his phantom returns where he lies (his entity already is at the hips) and the controller
/// poses him again with the heading of [`way_out_heading`] (`0x823980`, `0x6658B0`).
fn release_one(ecs: &mut World, game: &mut HavokGame, world: &mut HavokWorld, guid: u32, reads: &mut Reads) -> Result<(), String> {
    let entity = (reads.entity_of)(guid).ok_or("he has no entity")?;
    let yaw = way_out_heading(game, world, guid);
    remove(game, world, guid);
    let _ = ecs.remove_one::<Ragdolled>(entity);
    let at = ecs.get::<&Transform>(entity).map(|t| *t).map_err(|e| e.to_string())?;
    game.ragdolls.turning.insert(guid, at.rotation.to_euler(mercs2_core::glam::EulerRot::YXZ).0);
    if let Ok(mut t) = ecs.get::<&mut Transform>(entity) {
        t.rotation = Quat::from_rotation_y(yaw);
    }
    let actor = ecs.get::<&mercs2_physics::hkp::character::HumanPhysicsActor>(entity).map(|a| (a.phantom(), a.clone())).ok();
    if let Some((p, actor)) = actor {
        game.move_human(world, &actor, at.translation);
        game.phantom_physics_on(world, p)?;
    }
    Ok(())
}

const BONE_HIPS: u32 = 0x24C5009C;
const BONE_CHEST: u32 = 0x4C7733ED;

/// `0x6910A0` `0x69113D..0x6912FA`: the heading he gets up with. With his up axis (`+0x5C`) above 0.5 (`[0xBBB99C]`) it is his forward axis (`+0x54`) on
/// the ground plane; lying, it is the way from the hips to the chest (the other way round while his forward axis points above -0.6, `[0xBEB65C]`).
/// Normalised, then `-atan2(-x, z)` (`0xBEAA2C` is -0.0; no angle when x and z are both 0) goes to `0x823980` as the turn about the up axis.
fn way_out_heading(game: &HavokGame, world: &HavokWorld, guid: u32) -> f32 {
    let (Some(person), Some(template)) = (game.ragdolls.people.get(&guid), game.ragdolls.template.as_ref()) else { return 0.0 };
    let place = |bone: u32| {
        template.bodies.iter().position(|b| b.bone == bone).and_then(|k| person.instance.bodies.get(k)).map(|&b| {
            let (p, q) = world.motion(b).transform();
            Place::new(q, p)
        })
    };
    let (Some(hips), Some(chest)) = (place(BONE_HIPS), place(BONE_CHEST)) else { return 0.0 };
    let (forward, up) = (hips.rotation * Vec3::Z, hips.rotation * Vec3::Y);
    let (x, z) = if up.y > 0.5 {
        (forward.x, forward.z)
    } else {
        let d = chest.translation - hips.translation;
        if -0.6 < forward.y { (-d.x, -d.z) } else { (d.x, d.z) }
    };
    let n = (x * x + z * z).sqrt();
    println!("[ragdoll] human 0x{guid:08X}: way out, up.y {:.3}, forward.y {:.3}, direction ({x:.3}, {z:.3})", up.y, forward.y);
    if n == 0.0 {
        return 0.0;
    }
    let (x, z) = (x / n, z / n);
    if x == 0.0 && z == 0.0 { 0.0 } else { x.atan2(z) }
}

fn start(ecs: &mut World, game: &mut HavokGame, world: &mut HavokWorld, guid: u32, why: Start, reads: &mut Reads) -> Result<(), String> {
    let entity = (reads.entity_of)(guid).ok_or("he has no entity")?;
    let template = game.ragdolls.template.as_ref().ok_or("the model 0xB9BAC8B5 was not loaded")?;
    let sk = (reads.skeleton)(guid)?;
    let (person, ragdoll) = (person_skeleton(&sk), ragdoll_skeleton(template));
    let (to_ragdoll, to_person) = (SkeletonMap::between(&person, &ragdoll, false)?, SkeletonMap::between(&ragdoll, &person, true)?);
    let (now, before) = {
        let c = ecs.get::<&HumanAnimationControllerNEW>(entity).map_err(|e| e.to_string())?;
        (c.shown[0].clone().ok_or("his controller has shown no pose yet")?, c.shown[1].clone())
    };
    let at = ecs.get::<&Transform>(entity).map(|t| *t).map_err(|e| e.to_string())?;
    let bones = model_pose(&sk.parents, &locals_of(&now.0));
    let here = place_of(&at);
    let bodies: Vec<Place> = to_ragdoll.map(&bones, &ragdoll.reference).iter().map(|b| here.then(b)).collect();
    // 0x43EBB0..0x43EDB5: the bone's place now less the last frame's, over the time between.
    let speeds: Option<Vec<Vec3>> = before.filter(|_| why == Start::AtEnd && dt_is_usable(now.2)).map(|(pose, then, _)| {
        let old = model_pose(&sk.parents, &locals_of(&pose));
        let (then, at) = (place_of(&then), place_of(&now.1));
        to_ragdoll.simple.iter().map(|e| (at.point(bones[e.from].translation) - then.point(old[e.from].translation)) / now.2).collect()
    });
    let instance = template.instance(world);
    for (k, &b) in instance.bodies.iter().enumerate() {
        let m = world.motion_mut(b);
        let (p, q) = (bodies[k].translation, bodies[k].rotation);
        m.set_position_and_rotation([p.x, p.y, p.z, 0.0], q.to_array());
        let v = speeds.as_ref().map_or(Vec3::ZERO, |s| s[k]);
        m.set_linear_velocity([v.x, v.y, v.z, 0.0]);
        m.set_angular_velocity([0.0; 4]);
        game.links.put_on_body(b, Link { owner: LinkOwner { guid, type_id: RAGDOLL_TYPE, flag_15: false, uncrushable: None }, actions: Vec::new(), wake_on_add: false, physics_on: true });
    }
    let phantom = ecs.get::<&mercs2_physics::hkp::character::HumanPhysicsActor>(entity).ok().map(|a| a.phantom());
    if let Some(p) = phantom {
        game.phantom_physics_off(world, p)?;
    }
    let mut instance = instance;
    instance.add(world, &mut game.links);
    println!(
        "[ragdoll] human 0x{guid:08X}: {} bodies and {} joints in the world ({why:?}), joints open {:.4} m, fastest body {:.2} m/s",
        instance.bodies.len(),
        instance.joints.len(),
        instance.largest_gap(world),
        speeds.iter().flatten().map(|v| v.length()).fold(0.0, f32::max)
    );
    game.ragdolls.people.insert(guid, Person { instance, to_person, rest_point: bodies[0].translation, still: 0.0, widest_gap: 0.0, reported: false, age: 0.0, living: why == Start::Living, settled: 0.0, lying: None, link_impulses: Vec::new(), link_impulses_f0: Vec::new() });
    ecs.insert_one(entity, Ragdolled).map_err(|e| e.to_string())
}

/// `[0xDFDB60]` = 6.0 (`.data`, the same in the mid-mission and new-game captures): the most a link's share is.
const LINK_SHARE_MOST: f32 = 6.0;

/// `0x692C10(list, ragdoll owner)`: spreads the knocks a ragdoll took over its links. With m_k = |L_k| and M_k its body's
/// mass (`0x8DF470`; 0 without a body), a = Σ(m_k / M_k) / n and S = ΣL_k; a = 0 answers false and leaves the list
/// (`0x692D3B`..`0x692D5B`). Else each L_k = M_k · min(0.5 · m_k / M_k + 0.5 · a, 6) · (0.5 · L_k/|L_k| + 0.5 · S/|S|) (a zero
/// vector normalises to 0), and true. SSE single products in the exe's order; the lengths through `0x401740`.
pub(crate) fn spread_link_impulses(list: &mut [Vec3], bodies: &[usize], world: &HavokWorld) -> bool {
    let n = bodies.len();
    let len = |v: Vec3| ((v.x * v.x + v.y * v.y) + v.z * v.z).sqrt();
    let unit = |v: Vec3| {
        let l = len(v);
        if l != 0.0 {
            let k = 1.0 / l;
            Vec3::new(v.x * k, v.y * k, v.z * k)
        } else {
            Vec3::ZERO
        }
    };
    let (mut share, mut sum) = (0.0f32, Vec3::ZERO);
    for (k, &b) in bodies.iter().enumerate() {
        share += len(list[k]) / world.motion(b).mass();
        sum = Vec3::new(list[k].x + sum.x, list[k].y + sum.y, list[k].z + sum.z);
    }
    let a = share / n as f32;
    if a == 0.0 {
        return false;
    }
    // `0x692D5E`: |S| sums z², y², x² in that order.
    let total = ((sum.z * sum.z + sum.y * sum.y) + sum.x * sum.x).sqrt();
    let s = if total != 0.0 {
        let k = 1.0 / total;
        Vec3::new(k * sum.x, sum.y * k, sum.z * k) * 0.5
    } else {
        Vec3::ZERO
    };
    let half_a = a * 0.5;
    for (k, &b) in bodies.iter().enumerate() {
        let mass = world.motion(b).mass();
        let f = (len(list[k]) / mass) * 0.5 + half_a;
        // `comiss; jbe`: a NaN is kept
        let f = if f > LINK_SHARE_MOST { LINK_SHARE_MOST } else { f };
        let u = unit(list[k]);
        let v = Vec3::new(u.x * 0.5 + s.x, u.y * 0.5 + s.y, u.z * 0.5 + s.z);
        let scale = mass * f;
        list[k] = Vec3::new(v.x * scale, v.y * scale, v.z * scale);
    }
    true
}

/// `0x6929B0(list, ragdoll owner)` (called at `0x6913DB` on the controller's `+0xF0` list, before `0x41C4E0` takes each entry
/// to its link): scatters the knocks of that list. With S = ΣL_k a zero |S| answers false and leaves the list
/// (`0x692A2F`). Else each L_k (|L_k| = `0x401740`, M_k the mass of its body, 0 without one) becomes
/// u_k · ((r − 1) · f_k), u_k = L_k · (1 / |L_k|) (0 for a zero vector), f_k = |L_k| cut to [0, 6 · M_k] (`0x692ADC`..`0x692B04`,
/// [`LINK_SHARE_MOST`]), r the game's random draw ([`mercs2_core::random::Lcg::next_unit`] adds the `1.0` back, `0x692B88`..`0x692BC6`): one draw per link
/// whether or not it is a zero vector. True at the end (`0x692C02`).
pub fn scatter_link_impulses(list: &mut [Vec3], bodies: &[usize], world: &HavokWorld, rng: &mut mercs2_core::random::Lcg) -> bool {
    let len = |v: Vec3| ((v.x * v.x + v.y * v.y) + v.z * v.z).sqrt();
    let (mut sx, mut sy, mut sz) = (0.0f32, 0.0f32, 0.0f32);
    for v in list.iter().take(bodies.len()) {
        sx = v.x + sx;
        sy = v.y + sy;
        sz = v.z + sz;
    }
    // `0x692A19`: the squares add z, y, x.
    if ((sz * sz + sy * sy) + sx * sx).sqrt() == 0.0 {
        return false;
    }
    for (v, &b) in list.iter_mut().zip(bodies) {
        let l = len(*v);
        let cap = world.motion(b).mass() * LINK_SHARE_MOST;
        // `comiss 0, len; jbe` then `comiss len, cap; jbe`: a NaN length is kept
        let f = if 0.0 > l {
            0.0
        } else if l > cap {
            cap
        } else {
            l
        };
        let unit = if l != 0.0 {
            let k = 1.0 / l;
            Vec3::new(v.x * k, v.y * k, k * v.z)
        } else {
            Vec3::ZERO
        };
        let factor = rng.next_unit() * f;
        *v = Vec3::new(factor * unit.x, unit.y * factor, unit.z * factor);
    }
    true
}

/// `0x43E350`: a frame without a length gives no velocity (`+0x2A8` = 0).
fn dt_is_usable(dt: f32) -> bool {
    dt > 0.0
}

fn pose(ecs: &mut World, game: &mut HavokGame, world: &HavokWorld, guid: u32, entity: Entity, dt: f32, reads: &mut Reads) -> Result<(), String> {
    let person = game.ragdolls.people.get_mut(&guid).ok_or("he has no ragdoll")?;
    let bodies: Vec<Place> = person
        .instance
        .bodies
        .iter()
        .map(|&b| {
            let (p, q) = world.motion(b).transform();
            Place::new(q, p)
        })
        .collect();
    let hips = bodies[0];
    // 0x43E150: the rest timer.
    if (hips.translation - person.rest_point).length_squared() >= STILL_SQUARED {
        person.rest_point = hips.translation;
        person.still = 0.0;
    } else {
        person.still += dt;
    }
    person.widest_gap = person.widest_gap.max(person.instance.largest_gap(world));
    if !person.reported && person.instance.asleep(world) {
        person.reported = true;
        let p = hips.translation;
        println!("[ragdoll] human 0x{guid:08X}: asleep at ({:.2}, {:.2}, {:.2}), still {:.1} s, widest joint gap {:.4} m", p.x, p.y, p.z, person.still, person.widest_gap);
    }
    let sk = (reads.skeleton)(guid)?;
    let shown = ecs.get::<&HumanAnimationControllerNEW>(entity).ok().and_then(|c| c.shown[0].clone()).ok_or("his controller has shown no pose")?;
    let mut locals = locals_of(&shown.0);
    if let Some(root) = sk.bone_hashes.iter().position(|n| *n == BONE_ROOT) {
        locals[root] = Place::IDENTITY;
    }
    let from_hips = hips.inverse();
    let source: Vec<Place> = bodies.iter().map(|b| from_hips.then(b)).collect();
    let model = person.to_person.map(&source, &locals);
    let local: Vec<mercs2_anim::graph::BonePose> = local_pose(&sk.parents, &model)
        .iter()
        .zip(shown.0.iter())
        .map(|(p, b)| mercs2_anim::graph::BonePose { translation: [p.translation.x, p.translation.y, p.translation.z, b.translation[3]], rotation: p.rotation.to_array(), scale: b.scale })
        .collect();
    let palette = crate::spawn::civ_palette_of(&sk, &mut (reads.records)(guid)?, &local)?;
    if let Ok(mut skin) = ecs.get::<&mut mercs2_core::SkinPalette>(entity) {
        skin.mats = palette;
    }
    if let Ok(mut t) = ecs.get::<&mut Transform>(entity) {
        t.translation = hips.translation;
        t.rotation = hips.rotation;
    }
    Ok(())
}

/// The bodies, joints and links of `guid`'s ragdoll gone from the world (his actor's teardown).
pub fn remove(game: &mut HavokGame, world: &mut HavokWorld, guid: u32) {
    let Some(mut p) = game.ragdolls.people.remove(&guid) else { return };
    p.instance.remove(world, &mut game.links);
    for &b in &p.instance.bodies {
        game.links.take_off_body(b);
    }
    p.instance.release(world);
}

/// The exe's own bytes against [`spread_link_impulses`] (`0x692C10`) and [`scatter_link_impulses`] (`0x6929B0`): the vectors
/// `mercs2_probe fn-vectors` wrote for `tests/fn_vectors/00692c10.yaml` and `006929b0.yaml` (the exe's machine code in an
/// emulator, `0x401740` and `0x8DF470` included).
#[cfg(test)]
mod fn_vectors_i2_engine_05 {
    use super::*;
    use mercs2_core::random::Lcg;
    use mercs2_formats::fn_vectors::{End, Vectors};
    use mercs2_physics::hkp::{Material, Motion, RigidBody};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str, rows: usize) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        assert_eq!(v.cases.len(), rows);
        v
    }

    fn u32_at(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    fn is_snan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// One captured float against the port's, bit for bit, with the brief's two named exceptions. A signalling-NaN row
    /// (`snan`): both NaN values are quieted (top mantissa bit set) first, since the harness keeps a signalling NaN's bits
    /// through `fld m32` where a real x87 quiets it at the load. An invalid operation gives `0xFFC00000` on x86 and
    /// `0x7FC00000` on this arm64 host for the same Rust: exactly that pair compares equal, nothing else.
    fn same_float(port: u32, exe: u32, snan: bool) -> bool {
        let (p, e) = if snan {
            let q = |b: u32| if b & 0x7F80_0000 == 0x7F80_0000 && b & 0x007F_FFFF != 0 { b | 0x0040_0000 } else { b };
            (q(port), q(exe))
        } else {
            (port, exe)
        };
        p == e || (e == 0xFFC0_0000 && p == 0x7FC0_0000)
    }

    /// The world of a row: one body per link counted (`[owner + 0x50]`), each with the inverse mass the row's body buffer
    /// holds at `+0x19C` (`0x8DF470` reads it through `body + 0xD0 + 0xCC`).
    fn world_of(c: &mercs2_formats::fn_vectors::Case) -> (HavokWorld, Vec<usize>, usize) {
        let n = u32_at(&c.inputs[1], 0x50) as usize;
        let mut w = HavokWorld::default();
        let mut bodies = Vec::new();
        for k in 0..n {
            let material = Material { response_type: 1, friction: 0.5, restitution: 0.0 };
            let e = w.entities.add_body(RigidBody::new(Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material, u32::MAX, 0xFFFF));
            w.motion_mut(e).set_mass_inv(f32::from_bits(u32_at(&c.inputs[7 + k], 0x19C)));
            bodies.push(e);
        }
        (w, bodies, n)
    }

    fn list_of(c: &mercs2_formats::fn_vectors::Case) -> (Vec<Vec3>, bool) {
        let b = &c.inputs[0];
        let f = |i: usize| f32::from_bits(u32_at(b, 4 * i));
        let list = (0..4).map(|k| Vec3::new(f(3 * k), f(3 * k + 1), f(3 * k + 2))).collect();
        let snan = (0..12).any(|i| is_snan(u32_at(b, 4 * i))) || (0..4).any(|k| is_snan(u32_at(&c.inputs[7 + k], 0x19C)));
        (list, snan)
    }

    /// `0x692C10` on every row: the answer (`al`) and the 48 bytes of the list, the entries past the count untouched.
    #[test]
    fn fn_00692c10_spread_link_impulses() {
        let v = load(include_str!("../tests/fn_vectors/00692c10.vec"), "0x00692c10", 195);
        let (mut trues, mut falses) = (0, 0);
        for c in &v.cases {
            let (mut list, snan) = list_of(c);
            let (w, bodies, n) = world_of(c);
            let got = spread_link_impulses(&mut list[..n], &bodies, &w);
            assert_eq!(u32::from(got), c.output_u32(0) & 0xFF, "case {} answer", c.index);
            let out = &c.outputs[1];
            for (k, p) in list.iter().enumerate() {
                for (i, x) in [p.x, p.y, p.z].into_iter().enumerate() {
                    let e = u32_at(out, 4 * (3 * k + i));
                    assert!(same_float(x.to_bits(), e, snan), "case {} link {k} word {i}: port {:08x} exe {e:08x}", c.index, x.to_bits());
                }
            }
            if got {
                trues += 1;
            } else {
                falses += 1;
            }
        }
        assert!(trues > 0 && falses > 0, "both answers are reached: {trues} true, {falses} false");
    }

    /// `0x6929B0` on every row: the answer, the list and the random state it leaves at `0xDFCBAC`.
    #[test]
    fn fn_006929b0_scatter_link_impulses() {
        let v = load(include_str!("../tests/fn_vectors/006929b0.vec"), "0x006929b0", 190);
        let (mut trues, mut falses) = (0, 0);
        for c in &v.cases {
            let (mut list, snan) = list_of(c);
            let (w, bodies, n) = world_of(c);
            let mut rng = Lcg::new(u32_at(&c.inputs[11], 0));
            let got = scatter_link_impulses(&mut list[..n], &bodies, &w, &mut rng);
            assert_eq!(u32::from(got), c.output_u32(0) & 0xFF, "case {} answer", c.index);
            assert_eq!(rng.state, u32_at(&c.outputs[2], 0), "case {} random state", c.index);
            let out = &c.outputs[1];
            for (k, p) in list.iter().enumerate() {
                for (i, x) in [p.x, p.y, p.z].into_iter().enumerate() {
                    let e = u32_at(out, 4 * (3 * k + i));
                    assert!(same_float(x.to_bits(), e, snan), "case {} link {k} word {i}: port {:08x} exe {e:08x}", c.index, x.to_bits());
                }
            }
            if got {
                trues += 1;
            } else {
                falses += 1;
            }
        }
        assert!(trues > 0 && falses > 0, "both answers are reached: {trues} true, {falses} false");
    }
}
