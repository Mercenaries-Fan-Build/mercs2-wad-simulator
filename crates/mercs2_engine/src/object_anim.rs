//! The clips `Object.PlayAnimation` plays on an entity: the game's `AnimationController`
//! ([`mercs2_anim::hka_control::GameAnimationController`], vtable `0xBCD358`) as a component of any entity, the four
//! calls that start and stop its clips, its step (slot 2) and its pose (slot 5), over what the lower-priority
//! controllers wrote and under what the higher ones write.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use mercs2_anim::graph::{AnimAsset, BonePose, BoneTable, ClipEventQueue, QueuedClipEvent};
use mercs2_anim::hka_control::{ClipStart, GameAnimationController, HkaSkeletalAnimation, HkaSkeletonRef};
use mercs2_anim::HkaPose;
use mercs2_core::{Entity, ModelRef, SkinPalette, World};
use mercs2_formats::anim::{AnimClip, QsTransform};
use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_script::bindings::ObjectAnimation;

use crate::mesh::BoneRig;
use crate::pose::{PoseLayer, Posed, ShownTurret, ShownTurrets, CLIP_PRIORITY};

/// The decoded clip as the animation object a binding samples (vtable `+0xC`). The port's clips hold no float track.
struct ClipAnimation(Arc<AnimClip>);

impl HkaSkeletalAnimation for ClipAnimation {
    fn duration(&self) -> f32 {
        self.0.duration
    }

    fn num_transform_tracks(&self) -> usize {
        self.0.num_tracks
    }

    fn num_float_tracks(&self) -> usize {
        0
    }

    fn sample_tracks(&self, time: f32, transforms: &mut [BonePose], _floats: &mut [f32]) {
        for (out, q) in transforms.iter_mut().zip(&self.0.sample_local(time)) {
            *out = crate::spawn::bone_pose_of_qs(q);
        }
    }

    /// The controller samples every track (`0x67B5C0`); the first `num_transforms` of the full sample.
    fn sample_partial_tracks(&self, time: f32, num_transforms: usize, transforms: &mut [BonePose], _num_floats: usize, floats: &mut [f32]) {
        let n = num_transforms.min(transforms.len());
        self.sample_tracks(time, &mut transforms[..n], floats);
    }
}

/// An entity's `AnimationController`.
pub struct ObjectAnimationController {
    controller: GameAnimationController,
    /// The model the controller's skeleton was made from.
    model: u32,
    /// The entity's pose was last written with a clip in it, so it is written once more when the last one goes.
    written: bool,
}

impl ObjectAnimationController {
    /// The game's controller: its clips in the skeleton's list.
    pub fn controller(&self) -> &GameAnimationController {
        &self.controller
    }

    fn playing(&self) -> bool {
        self.controller.skeleton.as_ref().is_some_and(|s| !s.controls.is_empty())
    }
}

/// A model's skeleton as a controller reads it.
struct ObjectSkeleton {
    hka: Arc<HkaSkeletonRef>,
    bones: BoneTable,
    rig: Vec<BoneRig>,
}

impl ObjectSkeleton {
    fn load(wad: &mut crate::wad::Wad, model: u32) -> Result<ObjectSkeleton, String> {
        let s = crate::game_world::civ_skeleton_of(wad, model)?;
        // The pose is indexed by skeleton bone; the port's rig lists the skeleton's bones first, in that order.
        if s.rig.len() < s.bone_hashes.len() || s.rig.iter().zip(&s.bone_hashes).any(|(r, &h)| r.name_hash != h) {
            return Err(format!("model 0x{model:08X}: the rig does not start with the skeleton's bones"));
        }
        let bones = BoneTable::of_skeleton(&s.bone_hashes)?;
        // The float slots of the model's skeleton are not read: no binding the builder makes maps a float track.
        let hka = HkaSkeletonRef { num_bones: s.bone_hashes.len(), reference_pose: s.reference, num_float_slots: 0 };
        Ok(ObjectSkeleton { hka: Arc::new(hka), bones, rig: s.rig })
    }
}

type Clip = (Arc<AnimAsset>, Arc<ClipAnimation>);

/// What the controllers of one streaming world read: the skeletons and clips already loaded, and what was said.
#[derive(Default)]
pub struct ObjectAnimations {
    skeletons: HashMap<u32, Option<Arc<ObjectSkeleton>>>,
    clips: HashMap<u32, Option<Clip>>,
    said: RefCell<HashSet<String>>,
}

impl ObjectAnimations {
    fn say_once(&self, line: String) {
        if self.said.borrow_mut().insert(line.clone()) {
            println!("{line}");
        }
    }

    fn skeleton(&mut self, wad: &mut crate::wad::Wad, model: u32) -> Option<Arc<ObjectSkeleton>> {
        self.skeletons
            .entry(model)
            .or_insert_with(|| match ObjectSkeleton::load(wad, model) {
                Ok(s) => Some(Arc::new(s)),
                Err(why) => {
                    println!("[anim] no skeleton for Object.PlayAnimation: {why}");
                    None
                }
            })
            .clone()
    }

    /// The clip asset of `name`'s hash with its animation; a clip that does not load (a `MANM` keyframe animation,
    /// one that does not decode) is said once and plays nothing.
    fn clip(&mut self, wad: &mut crate::wad::Wad, name: &str) -> Option<Clip> {
        let hash = pandemic_hash_m2(name);
        self.clips
            .entry(hash)
            .or_insert_with(|| match crate::game_world::load_clip(wad, hash) {
                Ok((asset, anim)) => Some((Arc::new(asset), Arc::new(ClipAnimation(anim)))),
                Err(why) => {
                    println!("[anim] Object.PlayAnimation {name:?}: nothing plays: {why}");
                    None
                }
            })
            .clone()
    }

    /// One script call on the entity `entity` of the key `key` (`None` for a key with no entity). `sim_dt` is the
    /// frame's sim time step `[0x1175A90]`, where a clip starts when the call asks for it.
    pub fn call(&mut self, wad: &mut crate::wad::Wad, world: &mut World, entity: Option<Entity>, key: u32, call: &ObjectAnimation, sim_dt: f32) {
        let Some(entity) = entity else { return };
        match call {
            ObjectAnimation::Play { clip, hold, token, blend, from_time, .. } => {
                let Ok(model) = world.get::<&ModelRef>(entity).map(|m| m.model) else {
                    // The exe's model lookup `0x649F00` answers none: nothing starts.
                    self.say_once(format!("[anim] Object.PlayAnimation {clip:?} on 0x{key:08X}: the entity has no model"));
                    return;
                };
                let Some(skeleton) = self.skeleton(wad, model) else { return };
                if world.get::<&ObjectAnimationController>(entity).map_or(true, |c| c.model != model) {
                    let added = ObjectAnimationController { controller: GameAnimationController::default(), model, written: false };
                    if world.insert_one(entity, added).is_err() {
                        return;
                    }
                }
                let asset = self.clip(wad, clip);
                let Ok(mut c) = world.get::<&mut ObjectAnimationController>(entity) else { return };
                let start = ClipStart { object: key, hold: *hold, token: pandemic_hash_m2(token), blend: *blend, start_time: from_time.then_some(sim_dt) };
                let asset = asset.map(|(a, n)| (a, n as Arc<dyn HkaSkeletalAnimation + Send + Sync>));
                if let Err(why) = c.controller.play(start, Some((&skeleton.hka, &skeleton.bones)), asset) {
                    self.say_once(format!("[anim] Object.PlayAnimation {clip:?} on 0x{key:08X}: {why}"));
                }
            }
            ObjectAnimation::Stop { clip, .. } => {
                if let Ok(mut c) = world.get::<&mut ObjectAnimationController>(entity) {
                    c.controller.remove_clips_named(pandemic_hash_m2(clip));
                }
            }
            ObjectAnimation::StopChannel { token, .. } => {
                if let Ok(mut c) = world.get::<&mut ObjectAnimationController>(entity) {
                    // `0x5D0EE0`: `0x67BC10` with no blend.
                    c.controller.end_clips_with_token(pandemic_hash_m2(token), 0.0);
                }
            }
            ObjectAnimation::StopAll { .. } => {
                if let Ok(mut c) = world.get::<&mut ObjectAnimationController>(entity) {
                    c.controller.remove_all_clips();
                }
            }
        }
    }

    /// Slot 2 of every controller (`0x67B5A0`), run before the pose so that a clip easing in is weighed by its step.
    /// Answers the clip events the step passed over, for the game's queue `0x1211B70`.
    pub fn step(&self, world: &mut World, sim_dt: f32) -> Vec<QueuedClipEvent> {
        let mut queue = ClipEventQueue::new();
        for (c,) in world.query::<(&mut ObjectAnimationController,)>().iter() {
            // The controls have no listener of the port's.
            if let Err(why) = c.controller.step(sim_dt, &mut queue, &mut |_, _| {}) {
                self.say_once(format!("[anim] a clip does not step: {why}"));
            }
        }
        queue.entries().to_vec()
    }

    /// Slot 5 (`0x67B5C0`) on `local`, the local array the controllers below the clips wrote on `rig`, the rig of
    /// `model`: the bones the clips animate take their blend, every other bone keeps its local. The controllers
    /// above the clips (slot 7 above 8: the wheels answer 10, `0x68EAE0`) write after this.
    ///
    /// The roof guns are below the clips (`BoneCtrlPhysicsActor` `0xBCD520`, slot 7 `0x685EC0`, its record's 1), so
    /// under a clip `turrets` are turned here, first. Answers the local array and the roof guns the caller has still
    /// to turn: all of them when no clip is playing, none otherwise.
    pub fn overlay<'a>(&self, c: &mut ObjectAnimationController, model: u32, rig: &[BoneRig], mut local: Vec<QsTransform>, turrets: &'a [ShownTurret]) -> (Vec<QsTransform>, &'a [ShownTurret]) {
        let playing = c.playing() && c.model == model;
        c.written = playing;
        if !playing {
            return (local, turrets);
        }
        turn(rig, &mut local, turrets);
        match overlaid(&mut c.controller, rig, &local) {
            Ok(posed) => (posed, &[]),
            Err(why) => {
                self.say_once(format!("[anim] model 0x{model:08X}: a clip does not pose: {why}"));
                (local, &[])
            }
        }
    }

    /// [`Self::overlay`] for an entity with bone controllers, in `FUN_00695D10`'s order: the reference pose, the
    /// `layers` of priority up to the clips' ([`CLIP_PRIORITY`], slot 7 of `0xBCD358`, `0x69F790`) and the roof
    /// guns, the clips, then the layers above it.
    pub fn layered<'a>(&self, clips: Option<&mut ObjectAnimationController>, model: u32, rig: &[BoneRig], layers: &[PoseLayer], turrets: &'a [ShownTurret]) -> (Vec<QsTransform>, &'a [ShownTurret]) {
        let Some(c) = clips else { return (crate::pose::layered_locals(rig, layers), turrets) };
        let (below, mut above): (Vec<PoseLayer>, Vec<PoseLayer>) = layers.iter().cloned().partition(|l| l.priority <= CLIP_PRIORITY);
        let (mut local, left) = self.overlay(c, model, rig, crate::pose::layered_locals(rig, &below), turrets);
        above.sort_by_key(|l| l.priority);
        for (bone, qs) in above.into_iter().flat_map(|l| l.locals) {
            local[bone] = qs;
        }
        (local, left)
    }

    /// The poses of the entities that have a controller and no other pose pass (no bone controllers, no car wheels):
    /// the reference pose, the roof guns, then the clips. An entity whose last clip went is answered once more,
    /// at the pose without it. A human's palette is its human controller's, which the clip is not laid over.
    pub fn standing(&self, world: &mut World) -> Vec<(Entity, u32, Posed)> {
        let mut out = Vec::new();
        for (entity, c, model, turrets, human) in world
            .query::<(Entity, &mut ObjectAnimationController, &ModelRef, Option<&ShownTurrets>, Option<&crate::spawn::HumanAnimationControllerNEW>)>()
            .with::<&SkinPalette>()
            .without::<&crate::prop_runtime::PropRuntime>()
            .without::<&crate::havok::ShownWheels>()
            .iter()
        {
            if !c.playing() && !c.written {
                continue;
            }
            if human.is_some() {
                self.say_once("[unported] 0x00695D10 Object.PlayAnimation on a human: the clip is not laid over the human controllers' pose".to_string());
                continue;
            }
            let Some(skeleton) = self.skeletons.get(&c.model).and_then(Option::as_ref).filter(|_| c.model == model.model) else { continue };
            let turrets = turrets.map_or(&[][..], |t| t.0.as_slice());
            let (local, turrets) = self.overlay(c, model.model, &skeleton.rig, crate::pose::bind_qs(&skeleton.rig), turrets);
            let posed = crate::pose::pose_wheels_and_turrets(&skeleton.rig, &local, &[], turrets);
            out.push((entity, c.model, posed));
        }
        out
    }

    /// The rig [`Self::standing`] posed `model` on.
    pub fn rig(&self, model: u32) -> Option<&[BoneRig]> {
        self.skeletons.get(&model).and_then(Option::as_ref).map(|s| s.rig.as_slice())
    }
}

/// The roof guns' bones turned on the local array. A turn is about the bone's own axis, so it is the one
/// [`crate::pose::pose_wheels_and_turrets`] gives the bone as a root of its own.
fn turn(rig: &[BoneRig], local: &mut [QsTransform], turrets: &[ShownTurret]) {
    for (bone, qs) in rig.iter().zip(local) {
        if turrets.iter().any(|t| t.yaw_bone == bone.name_hash || t.pitch_bone == bone.name_hash) {
            let mut alone = bone.clone();
            alone.parent = -1;
            // A turn whose node this one-bone rig does not hold is passed over.
            *qs = crate::pose::pose_wheels_and_turrets(&[alone], &[*qs], &[], turrets).model[0];
        }
    }
}

/// `0x67B5C0` on an hkaPose that holds `base` as its local records.
fn overlaid(controller: &mut GameAnimationController, rig: &[BoneRig], base: &[QsTransform]) -> Result<Vec<QsTransform>, String> {
    let parents = rig.iter().map(|b| i16::try_from(b.parent).map_err(|_| format!("bone parent {}", b.parent))).collect::<Result<Vec<_>, _>>()?;
    let records: Vec<BonePose> = base.iter().map(crate::spawn::bone_pose_of_qs).collect();
    let mut pose = HkaPose::from_local(parents, &records)?;
    controller.apply_pose(&mut pose)?;
    let xyz = |v: [f32; 4]| [v[0], v[1], v[2]];
    Ok(pose.local.iter().map(|l| QsTransform { translation: xyz(l.translation), rotation: l.rotation, scale: xyz(l.scale) }).collect())
}
