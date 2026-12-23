//! The game's face component: the bone controller (`vtable 0xBCD970`, 0x8C bytes, constructor `0x686a60`) that
//! gives an entity a moving face. It holds one FaceFX actor instance ([`FxActorInstance`]), the map from the
//! actor's master bones to the model's skeleton bones, and the face time.
//!
//! | Vtable slot | PC v1.0 | Here |
//! |---|---|---|
//! | 0, destructor | `0x686c20` | [`FaceComponent::destroy`] |
//! | 2, update | `0x686c60` | [`FaceComponent::tick`] |
//! | 5, pose | `0x686ce0` | [`FaceComponent::write_pose`] |
//! | 10, message | `0x687890` | [`FaceComponent::message`] |
//!
//! A message is the 12-byte record `{entity, id, word}` that `0x515e90` queues; the handler reads the id. Three
//! functions queue them: `Animation.PlayFaceAnim` (`0x5addb0`, id = the name's hash), and, while
//! `VO.SetCinematicMode` is on, the voice manager's line start (`0x5157b0`, id = the line's hash) and line stop
//! (`0x515943`, id = [`FACE_STOP`]). Which code takes the record from the queue to this handler is not read.
//!
//! Every component of one actor shares the actor's words ([`FaceActor`]), as the exe's components share its node
//! objects.

use crate::facefx::{player_state, FaceRig};
use crate::facefx_actor::{FxActorInstance, FxActorRuntime};
use crate::facefx_graph::FaceGraphState;
use crate::graph::{BonePose, BoneTable};
use crate::pose::{qs_set_mul_inverse_mul_sse, HkaPose};
use mercs2_formats::facefx::{Actor, AnimGroup};
use mercs2_formats::hash::pandemic_hash_m2_bytes;

/// `pandemic_hash_m2("stop")`, the message id the handler compares with (`0x687897`).
pub const FACE_STOP: u32 = 0xE2EC_63DD;

/// `+0x1C` flags bit 2 of an `hkaPose` bone while the pose write walks the bones below the one it changes.
const FOLLOWS: u32 = 4;

/// What all the face components of one actor share: the actor's runtime lists, its solver and the words its graph
/// holds between updates.
pub struct FaceActor<'a> {
    pub runtime: FxActorRuntime<'a>,
    pub rig: FaceRig,
    pub graph: FaceGraphState,
}

impl<'a> FaceActor<'a> {
    /// An error when the actor's graph cannot be solved ([`FaceRig::new`]).
    pub fn new(actor: &'a Actor) -> Result<FaceActor<'a>, String> {
        Ok(FaceActor { runtime: FxActorRuntime::new(actor), rig: FaceRig::new(actor)?, graph: FaceGraphState::new(actor) })
    }
}

/// One entity's face component. Its `+0x24` byte is the instance's [`FxActorInstance::active`] (`+0x18 + 0x0C`)
/// and its `+0x64` word the instance's player state.
pub struct FaceComponent<'a> {
    /// `+0x18`: the actor instance.
    pub instance: FxActorInstance<'a>,
    /// The anim sets bound to the actor, in bind order: the added list at `actor+0x68`, which the message handler
    /// and `FxPlayer::Start` search beside the actor's own groups.
    pub sets: Vec<&'a AnimGroup>,
    /// `+0x80`: for each master bone of the actor, in order, the model's skeleton bone of its name, negative for
    /// none.
    pub bone_map: Vec<i32>,
    /// `+0x84` (f32): the face time in seconds, the sum of the updates' dt since the last message but
    /// [`FACE_STOP`].
    pub time: f32,
    /// `+0x88`: the entity's model instance (`RuntimeSceneObject +0x30`, `0x649f00`) as the last update found it, 0
    /// for none. The constructor leaves 0; with 0 the component writes no pose.
    pub model: u32,
}

impl<'a> FaceComponent<'a> {
    /// The constructor (`0x686a60`) as it stands before it looks the entity's `FaceFXActor` up (the
    /// `HumanAnimationSystem` record's `+8`), and as it returns when the record names none: an instance with no
    /// actor, an empty map, time 0, no model.
    pub fn without_actor() -> FaceComponent<'a> {
        FaceComponent { instance: FxActorInstance::new(), sets: Vec::new(), bone_map: Vec::new(), time: 0.0, model: 0 }
    }

    /// The constructor (`0x686a60`) of an entity whose record names `face`'s actor: the instance takes the actor
    /// (`0x7274c0`), and each master bone's name, hashed (`pandemic_hash_m2`, 0 for an empty name), is looked up in
    /// `bones`, the table of the entity's model's skeleton (`[[0x649f00(entity)]]`). `id` is the index under which
    /// the caller's registry walks ([`FxActorRuntime`]) find this component.
    pub fn new(face: &mut FaceActor<'a>, id: usize, sets: Vec<&'a AnimGroup>, bones: &BoneTable) -> FaceComponent<'a> {
        let mut c = FaceComponent::without_actor();
        c.sets = sets;
        let actor = face.runtime.actor;
        c.instance.set_actor(id, actor, &mut face.runtime);
        c.bone_map =
            actor.master_bones.iter().map(|m| bones.lookup(pandemic_hash_m2_bytes(m.bone.name.as_bytes())) as i32).collect();
        c.instance.active = false;
        c
    }

    /// The message handler (`0x687890`, `thiscall(this, message)`, the id at `message+4`).
    ///
    /// [`FACE_STOP`] stops the player and leaves the time. Any other id sets the time to 0, then starts the first
    /// anim whose name hashes to the id, searching the default group, the actor's other groups and then the bound
    /// sets, each in order. The start is by the two names ([`crate::facefx::FxPlayer::start_in`]), which looks in
    /// the bound sets first. With no anim of the id the player goes on as it was, at time 0.
    pub fn message(&mut self, id: u32) {
        if id == FACE_STOP {
            self.instance.player.stop();
            return;
        }
        self.time = 0.0;
        let Some(actor) = self.instance.actor else { return };
        let found = actor.groups.iter().chain(self.sets.iter().copied()).find_map(|g| {
            g.anims.iter().find(|a| pandemic_hash_m2_bytes(a.name.as_bytes()) == id).map(|a| (a.name.as_str(), g.name.as_str()))
        });
        if let Some((anim, group)) = found {
            self.instance.player.start_in(anim, group, self.sets.iter().copied());
        }
    }

    /// The update (`0x686c60`, `thiscall(this, f32 dt, entity)`): the face time advances by `dt`; unless the player
    /// is stopped and the instance not active, the instance is updated (`0x7278f0`) with the time as both the anim
    /// time and the clock. `model` is the entity's model instance now (`0x649f00`), kept for the pose.
    ///
    /// `face` is the actor the component was made with.
    pub fn tick(&mut self, face: &mut FaceActor<'a>, dt: f32, model: u32) {
        self.time += dt;
        if self.instance.player.state != player_state::STOPPED || self.instance.active {
            self.instance.update(&mut face.graph, &face.rig, self.time, f64::from(self.time));
        }
        self.model = model;
    }

    /// The pose (`0x686ce0`, `thiscall(this, _, hkaPose*)`): nothing without a model, or while the player is stopped
    /// and the instance not active. Else the instance writes its registers to the nodes (`0x7276f0`), the face is
    /// solved from the actor's words ([`FaceRig::solve_state`]), each master bone the map gives a skeleton bone
    /// replaces that bone's local record, and the instance reads the nodes back (`0x727840`).
    ///
    /// The bones below a written one keep their place in model space until their parents' walk reaches them: their
    /// stale local records are first recomposed from the model records, then their model records become stale.
    ///
    /// `face` is the actor the component was made with. An error when the map names a bone the pose does not have,
    /// or when a later bone of the pose has no parent (the exe reads the word before the flags array).
    pub fn write_pose(&mut self, face: &mut FaceActor<'a>, pose: &mut HkaPose) -> Result<(), String> {
        if self.model == 0 || (self.instance.player.state == player_state::STOPPED && !self.instance.active) {
            return Ok(());
        }
        self.instance.write_node_words(&mut face.graph);
        let solved = face.rig.solve_state(&mut face.graph);
        for (bone, &to) in solved.iter().zip(&self.bone_map) {
            let Ok(to) = usize::try_from(to) else { continue };
            follow_face_bone(pose, to)?;
            let l = &bone.local;
            pose.local[to] = BonePose {
                translation: [l.translation[0], l.translation[1], l.translation[2], 0.0],
                rotation: l.rotation,
                scale: [l.scale[0], l.scale[1], l.scale[2], 0.0],
            };
            pose.flags[to] = HkaPose::MODEL_DIRTY;
            pose.model_in_sync = false;
        }
        self.instance.refresh_from_graph(&face.rig, &mut face.graph);
        Ok(())
    }

    /// The destructor's work (`0x686c20`): the instance leaves its actor's list and is emptied (`0x7273a0`), and the
    /// bone map is freed.
    pub fn destroy(&mut self, id: usize, face: Option<&mut FaceActor<'a>>) {
        self.instance.destroy(id, face.map(|f| &mut f.runtime));
        self.bone_map.clear();
    }
}

impl<'a> AsMut<FxActorInstance<'a>> for FaceComponent<'a> {
    fn as_mut(&mut self) -> &mut FxActorInstance<'a> {
        &mut self.instance
    }
}

/// The walk the pose write makes before it stores `bone` (`0x687694`-`0x6877de` and `0x6877c0`): flags bit 2 of
/// `bone` is set; every later bone, in order, whose parent has bit 2 gets its local record brought up to date when
/// stale (bit 0; a stale parent model record first: `0x8783b0`, then `0x440b50`), loses bit 0, gains bit 2, and
/// `+0x28` = 0. Every later bone with bit 2 then becomes model-stale.
fn follow_face_bone(pose: &mut HkaPose, bone: usize) -> Result<(), String> {
    let n = pose.flags.len();
    if bone >= n || pose.parents.len() != n || pose.local.len() != n || pose.model.len() != n {
        return Err(format!("face pose write: bone {bone} of a {n}-bone pose"));
    }
    pose.flags[bone] |= FOLLOWS;
    for c in bone + 1..n {
        let Some(p) = usize::try_from(pose.parents[c]).ok().filter(|&p| p < n) else {
            return Err(format!("face pose write: bone {c} after bone {bone} has no parent"));
        };
        if pose.flags[p] & FOLLOWS == 0 {
            continue;
        }
        if pose.flags[c] & HkaPose::LOCAL_DIRTY != 0 {
            if pose.flags[p] & HkaPose::MODEL_DIRTY != 0 {
                pose.calculate_bone_model_space(p)?;
            }
            pose.local[c] = qs_set_mul_inverse_mul_sse(&pose.model[p], &pose.model[c]);
            pose.flags[c] &= !HkaPose::LOCAL_DIRTY;
        }
        pose.flags[c] |= FOLLOWS;
        pose.model_in_sync = false;
    }
    for j in bone + 1..n {
        if pose.flags[j] & FOLLOWS != 0 {
            pose.flags[j] = (pose.flags[j] & !FOLLOWS) | HkaPose::MODEL_DIRTY;
        }
    }
    Ok(())
}
