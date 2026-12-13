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
}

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
}

/// The process's ragdolls: the template `[0x1175070]` and every person's.
#[derive(Default)]
pub struct Ragdolls {
    template: Option<RagdollTemplate>,
    people: HashMap<u32, Person>,
}

impl Ragdolls {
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
        self.people.is_empty()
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
pub fn update(ecs: &mut World, game: &mut HavokGame, world: &mut HavokWorld, starts: &[(u32, Start)], dt: f32, reads: &mut Reads) {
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
    }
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
    game.ragdolls.people.insert(guid, Person { instance, to_person, rest_point: bodies[0].translation, still: 0.0, widest_gap: 0.0, reported: false });
    ecs.insert_one(entity, Ragdolled).map_err(|e| e.to_string())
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
