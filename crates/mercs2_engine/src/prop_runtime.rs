//! The per-entity runtime of a placed prop's bone controllers and the clips its `AnimationResponse`
//! records start: the `BoneControllerRuntime` of the exe (built at activation complete,
//! `FUN_006682F0` → `FUN_00683D70`) and the animation controller's clip controls (`FUN_00693BB0`,
//! vtable `0xBCD358`), with the pose they give.
//!
//! The pose follows `FUN_00695D10`: the skeleton's reference pose, then each controller's pose in
//! ascending priority, then model space ([`crate::pose::pose_layers`]). The clip layer has priority 8.
//!
//! Spec: the notes repo's
//! [`prop_behaviours/README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/prop_behaviours/README.md)
//! §2.3.

use mercs2_anim::bone_controllers::{door_message, BoneController, BoneControllerRuntime, DoorController, DoorMessage};
use mercs2_formats::anim::QsTransform;
use mercs2_formats::bone_controllers::{AnimationResponseRecord, EntityRecords, MESSAGE_DEFAULT};

use crate::mesh::BoneRig;
use crate::pose::{clip_layer, mat_to_qs, pose_layers, PoseLayer, Posed};
use crate::scene::ModelAnim;

/// `AnimationResponse` `+0x10` (`Loop`) on every record of the five retail captures' layers: the clip
/// wraps. The enum's other values are not read.
const LOOP_WRAPS: u32 = 1;

/// One clip the animation controller plays: `hkaDefaultAnimationControl`, local time from 0
/// (`FUN_0067B320(controller, entity, anim, 0, 0, 0.0, 0)`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClipControl {
    /// The clip's name hash (the record's `animation`).
    pub clip: u32,
    /// The local time in seconds.
    pub time: f32,
}

/// A placed prop's controllers and clip controls (an ECS component).
#[derive(Clone, Debug)]
pub struct PropRuntime {
    controllers: BoneControllerRuntime,
    clips: Vec<ClipControl>,
    /// The door notifications (types 2 to 5: opening, opened, closing, closed) the doors posted, which
    /// the event bus has no consumer of yet (plan part 2).
    notifications: Vec<DoorMessage>,
}

impl PropRuntime {
    /// The runtime of `entity` built from `records` as the activation completes: its controllers
    /// ([`BoneControllerRuntime::build`]) and one clip control per `"default"` `AnimationResponse`,
    /// at local time 0.
    ///
    /// An `AnimationResponse` record that is not an immediate `MessageType` 0, or whose `Message` is
    /// not `"default"` (a clip started by a state change or by weapon fire, `FUN_004D2E20`,
    /// `FUN_00693D80`), or whose `Loop` is not [`LOOP_WRAPS`], is an error: those starts are not
    /// ported.
    pub fn build(entity: u32, records: &EntityRecords) -> Result<PropRuntime, String> {
        for r in &records.animation_responses {
            check_response(entity, r)?;
        }
        let controllers = BoneControllerRuntime::build(entity, records)?;
        let mut clips = Vec::new();
        for c in controllers.controllers() {
            if let BoneController::Animation(a) = c {
                clips.extend(a.default_responses.iter().map(|r| ClipControl { clip: r.animation, time: 0.0 }));
            }
        }
        Ok(PropRuntime { controllers, clips, notifications: Vec::new() })
    }

    /// The door notifications posted so far.
    pub fn notifications(&self) -> &[DoorMessage] {
        &self.notifications
    }

    /// The door notifications posted since the last call: the records the doors put on the door ring
    /// (`FUN_004E57D0`, [`crate::door_ring`]).
    pub fn take_notifications(&mut self) -> Vec<DoorMessage> {
        std::mem::take(&mut self.notifications)
    }

    /// Whether the entity has a door controller.
    pub fn has_doors(&self) -> bool {
        self.controllers.controllers().iter().any(|c| matches!(c, BoneController::Door(_)))
    }

    /// The bone controllers.
    pub fn controllers(&self) -> &BoneControllerRuntime {
        &self.controllers
    }

    /// `CtrlRotation` (`0x513C00`) for the `VehiclePart` row node `node`
    /// ([`BoneControllerRuntime::set_local_rotation`]); how many controllers it switched.
    pub fn set_local_rotation(&mut self, node: u32, on: bool) -> usize {
        self.controllers.set_local_rotation(node, on)
    }

    /// Send a door message to this entity (type 0 opens, 1 closes the door the message names): it is
    /// delivered at the next [`Self::advance`].
    pub fn post(&mut self, msg: DoorMessage) {
        self.controllers.post(msg);
    }

    /// The clip controls, in record order.
    pub fn clips(&self) -> &[ClipControl] {
        &self.clips
    }

    /// Take out of the clip controls those whose `animation` is a material animation (`is_material`):
    /// `FUN_00693BB0` starts such a resource (`resource+0x50` ≠ 0) in a `MaterialControllerRuntime`
    /// controller (`FUN_00693CC0`), not in the skeleton's animation controller. Returns their clips,
    /// once each; they pose nothing and are not loaded onto the rig.
    pub fn take_material_clips(&mut self, is_material: &dyn Fn(u32) -> bool) -> Vec<u32> {
        let mut taken: Vec<u32> = Vec::new();
        self.clips.retain(|c| {
            if !is_material(c.clip) {
                return true;
            }
            if !taken.contains(&c.clip) {
                taken.push(c.clip);
            }
            false
        });
        taken
    }

    /// The clips this runtime plays, once each.
    pub fn clip_hashes(&self) -> Vec<u32> {
        let mut out: Vec<u32> = Vec::new();
        for c in &self.clips {
            if !out.contains(&c.clip) {
                out.push(c.clip);
            }
        }
        out
    }

    /// Whether there is anything to pose.
    pub fn is_empty(&self) -> bool {
        self.controllers.controllers().is_empty()
    }

    /// One tick of `dt` seconds:
    /// - The door messages posted before this tick are delivered to the doors (slot 11, `0x683C40`):
    ///   types 0 and 1 reach every door of the entity, with `model_state(node)` as the entity's
    ///   `GetState` answer for the door's node (an error from it ends the tick); types 2 to 5 are kept
    ///   as [`Self::notifications`].
    /// - The controllers' update runs (`FUN_00695B00`, slot 2 with `dt`).
    /// - Every clip control advances by `dt`; a looping control wraps at its clip's duration.
    ///
    /// The order of delivery against the update inside one frame is not read (the exe posts through the
    /// deferred `FUN_004E57D0`): a message posted by the update is delivered at the next tick.
    pub fn advance(&mut self, dt: f32, ma: &ModelAnim, model_state: &dyn Fn(u32) -> Result<Option<u32>, String>) -> Result<(), String> {
        let failure: std::cell::RefCell<Option<String>> = std::cell::RefCell::new(None);
        for msg in self.controllers.take_posts() {
            if msg.kind > door_message::CLOSE {
                self.notifications.push(msg);
                continue;
            }
            self.controllers.deliver(&msg, |node| match model_state(node) {
                Ok(s) => s,
                Err(e) => {
                    failure.borrow_mut().get_or_insert(e);
                    None
                }
            });
        }
        if let Some(e) = failure.into_inner() {
            return Err(e);
        }
        self.controllers.update(dt);
        for c in &mut self.clips {
            let ca = ma.clips.get(&c.clip).ok_or_else(|| format!("clip 0x{:08X} is not loaded for its model", c.clip))?;
            c.time = (c.time + dt) % ca.clip.duration.max(1e-3);
        }
        Ok(())
    }

    /// The pose: the layers every controller writes ([`Self::layers`]) over the reference pose of
    /// `ma`'s rig.
    pub fn pose(&self, ma: &ModelAnim) -> Result<Posed, String> {
        Ok(pose_layers(&ma.rig, &self.layers(ma)?))
    }

    /// Each controller's pose layer. A Door's is the one bone its node names (priority 1); the
    /// animation controller's is one clip layer per control, in record order (equal priority: the later
    /// record's bones win, INFERRED).
    ///
    /// A door whose node is not a bone of the rig writes nothing: `0x683670` looks the node up in the
    /// skeleton (`FUN_008242B0`) and returns at once when it is absent (PROVEN, the decompile's first
    /// branch).
    pub fn layers(&self, ma: &ModelAnim) -> Result<Vec<PoseLayer>, String> {
        let mut layers = Vec::new();
        for c in self.controllers.controllers() {
            if let BoneController::Door(d) = c {
                if let Some(bone) = ma.rig.iter().position(|b| b.name_hash == d.node) {
                    layers.push(PoseLayer { priority: DoorController::PRIORITY, locals: vec![(bone, door_local(d, &ma.rig[bone]))] });
                }
            }
        }
        for c in self.controllers.controllers() {
            if let BoneController::LocalRotation(l) = c {
                if let Some(bone) = ma.rig.iter().position(|b| b.name_hash == l.bone) {
                    let r = mat_to_qs(&ma.rig[bone].local_bind);
                    let reference = [
                        r.translation[0], r.translation[1], r.translation[2], 0.0, r.rotation[0], r.rotation[1], r.rotation[2], r.rotation[3], r.scale[0], r.scale[1], r.scale[2], 0.0,
                    ];
                    let w = l.pose(&reference);
                    let local = QsTransform { translation: [w[0], w[1], w[2]], rotation: [w[4], w[5], w[6], w[7]], scale: [w[8], w[9], w[10]] };
                    layers.push(PoseLayer { priority: l.priority, locals: vec![(bone, local)] });
                }
            }
        }
        for c in &self.clips {
            let ca = ma.clips.get(&c.clip).ok_or_else(|| format!("clip 0x{:08X} is not loaded for its model", c.clip))?;
            let sample = ca.clip.sample_local(c.time);
            layers.push(clip_layer(ma.rig.len(), &sample, &ca.track_to_hier, ca.num_transform_tracks));
        }
        Ok(layers)
    }
}

/// The local `hkQsTransform` the Door `d` leaves at `bone` ([`DoorController::pose`]), from the bone's
/// reference local: the rig's bind local (the skeleton's reference pose, `0x878340`).
fn door_local(d: &DoorController, bone: &BoneRig) -> QsTransform {
    let r = mat_to_qs(&bone.local_bind);
    let reference = [
        r.translation[0], r.translation[1], r.translation[2], 0.0, r.rotation[0], r.rotation[1], r.rotation[2], r.rotation[3], r.scale[0], r.scale[1], r.scale[2], 0.0,
    ];
    let w = d.pose(&reference);
    QsTransform { translation: [w[0], w[1], w[2]], rotation: [w[4], w[5], w[6], w[7]], scale: [w[8], w[9], w[10]] }
}

fn check_response(entity: u32, r: &AnimationResponseRecord) -> Result<(), String> {
    if r.message_type != 0 {
        return Err(format!(
            "entity 0x{entity:08X}: AnimationResponse 0x{:08X} has MessageType {}: clips started by a message are not ported (plan part 3)",
            r.name, r.message_type
        ));
    }
    if r.message != MESSAGE_DEFAULT {
        return Err(format!(
            "entity 0x{entity:08X}: AnimationResponse 0x{:08X} starts on Message 0x{:08X}, not \"default\": clips started by a state change or weapon fire are not ported (plan part 3)",
            r.name, r.message
        ));
    }
    if r.looped != LOOP_WRAPS {
        return Err(format!("entity 0x{entity:08X}: AnimationResponse 0x{:08X} has Loop {}: only 1 is read", r.name, r.looped));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mercs2_formats::bone_controllers::{class_mask, ANIMATION_RESPONSE};

    fn records(r: AnimationResponseRecord) -> EntityRecords {
        EntityRecords { classes: class_mask(std::iter::once(ANIMATION_RESPONSE)), animation_responses: vec![r], ..Default::default() }
    }

    fn swivel() -> AnimationResponseRecord {
        AnimationResponseRecord { name: 0xF762_18DD, message_type: 0, message: MESSAGE_DEFAULT, animation: 0x68C0_FEB2, looped: 1 }
    }

    /// A default response starts one clip control at local time 0.
    #[test]
    fn a_default_response_starts_its_clip_at_zero() {
        let rt = PropRuntime::build(1, &records(swivel())).unwrap();
        assert_eq!(rt.clips(), &[ClipControl { clip: 0x68C0_FEB2, time: 0.0 }]);
        assert_eq!(rt.clip_hashes(), vec![0x68C0_FEB2]);
    }

    /// A default response whose animation is a material animation starts no skeleton clip: the clip
    /// control is taken out, the other responses' stay, and the clip is returned once.
    #[test]
    fn a_material_animation_is_taken_out_of_the_clip_controls() {
        let mut rt = PropRuntime::build(1, &records(swivel())).unwrap();
        assert!(rt.take_material_clips(&|_| false).is_empty());
        assert_eq!(rt.clips().len(), 1);
        assert_eq!(rt.take_material_clips(&|h| h == 0x68C0_FEB2), vec![0x68C0_FEB2]);
        assert!(rt.clips().is_empty());
        assert!(rt.clip_hashes().is_empty());
    }

    /// A door built with its start-open word opens: the build's open message reaches the door at the first
    /// tick (`GetState` 0: the post is made, the door is opening), the door is open once its open time is
    /// out, and opening and opened are kept as notifications.
    #[test]
    fn a_start_open_door_opens_in_its_open_time() {
        use mercs2_anim::bone_controllers::{door_state, BoneController};
        use mercs2_formats::bone_controllers::{class_mask, DoorRecord, DOOR};
        let records = EntityRecords {
            classes: class_mask(std::iter::once(DOOR)),
            doors: vec![DoorRecord { kind: 0, name: 0x1BC8_ADC4, node: 0x5E99_F424, axis: [1.0, 0.0, 0.0], open_angle: 45.0, time_to_open: 1.5, time_to_close: 1.5, start_open: 1 }],
            ..Default::default()
        };
        let mut rt = PropRuntime::build(0x000C_C784, &records).unwrap();
        let ma = ModelAnim { rig: Vec::new(), clips: Default::default() };
        let state = |_: u32| Ok(Some(0));
        let door = |rt: &PropRuntime| match &rt.controllers().controllers()[0] {
            BoneController::Door(d) => *d,
            c => panic!("{c:?}"),
        };
        assert_eq!(door(&rt).state(), door_state::CLOSED);
        for _ in 0..89 {
            rt.advance(1.0 / 60.0, &ma, &state).unwrap();
        }
        assert_eq!(door(&rt).state(), door_state::OPENING, "1.483 s of 1.5");
        for _ in 0..2 {
            rt.advance(1.0 / 60.0, &ma, &state).unwrap();
        }
        assert_eq!(door(&rt).state(), door_state::OPEN);
        rt.advance(1.0 / 60.0, &ma, &state).unwrap();
        let kinds: Vec<u32> = rt.notifications().iter().map(|m| m.kind).collect();
        assert_eq!(kinds, vec![mercs2_anim::bone_controllers::door_message::OPENING, mercs2_anim::bone_controllers::door_message::OPENED]);
        let e = rt.advance(1.0, &ma, &|_| Err("unknown".to_string()));
        assert!(e.is_ok(), "no message waits, so the state is not asked: {e:?}");
    }

    /// A response that is not an immediate default start is an error naming the entity.
    #[test]
    fn a_response_started_by_a_message_is_an_error() {
        let e = PropRuntime::build(0x000C_C784, &records(AnimationResponseRecord { message_type: 1, ..swivel() })).unwrap_err();
        assert!(e.contains("0x000CC784") && e.contains("MessageType 1"), "{e}");
        let e = PropRuntime::build(2, &records(AnimationResponseRecord { message: 0x1234, ..swivel() })).unwrap_err();
        assert!(e.contains("0x00001234"), "{e}");
        let e = PropRuntime::build(2, &records(AnimationResponseRecord { looped: 0, ..swivel() })).unwrap_err();
        assert!(e.contains("Loop 0"), "{e}");
    }
}
