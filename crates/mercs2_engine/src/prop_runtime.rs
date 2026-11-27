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

use mercs2_anim::bone_controllers::{BoneController, BoneControllerRuntime};
use mercs2_formats::bone_controllers::{AnimationResponseRecord, EntityRecords, MESSAGE_DEFAULT};

use crate::pose::{clip_layer, pose_layers, PoseLayer, Posed};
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
        Ok(PropRuntime { controllers, clips })
    }

    /// The bone controllers.
    pub fn controllers(&self) -> &BoneControllerRuntime {
        &self.controllers
    }

    /// The clip controls, in record order.
    pub fn clips(&self) -> &[ClipControl] {
        &self.clips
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

    /// Advance every clip control by `dt` seconds; a looping control wraps at its clip's duration.
    /// An error names a clip `ma` does not hold.
    pub fn advance(&mut self, dt: f32, ma: &ModelAnim) -> Result<(), String> {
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

    /// Each controller's pose layer. The animation controller's is one clip layer per control, in
    /// record order (equal priority: the later record's bones win, INFERRED).
    pub fn layers(&self, ma: &ModelAnim) -> Result<Vec<PoseLayer>, String> {
        let mut layers = Vec::new();
        for c in &self.clips {
            let ca = ma.clips.get(&c.clip).ok_or_else(|| format!("clip 0x{:08X} is not loaded for its model", c.clip))?;
            let sample = ca.clip.sample_local(c.time);
            layers.push(clip_layer(ma.rig.len(), &sample, &ca.track_to_hier, ca.num_transform_tracks));
        }
        Ok(layers)
    }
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
