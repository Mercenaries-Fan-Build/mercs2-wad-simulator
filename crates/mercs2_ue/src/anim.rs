//! Animation: which clip a character stands in, and a clip posed on a model's skeleton.
//!
//! The game picks a clip by a logical handle and who is asking
//! (`mercs2_engine::game_world::HumanAnimData`): the handle and the template's animation identity
//! (`HumanAnimationSet`) and equipment select an `AnimationLookup` row, and the row names the clip.
//! A clip is a Havok animation whose tracks are bound to skeleton nodes by name hash, so one clip
//! poses any model that has those nodes.
//!
//! [`Clip`] is a clip already posed on one model's skeleton: a driven bone takes the clip's rotation,
//! scale and offset from its parent, the root stays where it rests, and a bone the clip does not
//! drive keeps its reference local.
//!
//! The offsets matter for one bone above all, the hips (the root's child): Mattias's clips move it
//! 3 cm up and down in a walk, 10 cm in a jog and 12 cm in a sprint, and several centimetres from
//! side to side. The root's own track is the stride, metres forward over the clip, which is why the
//! root is left at rest and a caller moves the character itself ([`crate::human::Gait::root_speed`]).
//! (`mercs2_engine::pose::animate_locals`, which gives the rotations, keeps every bone at its rest
//! offset.)

use crate::data::Game;
use crate::space;
use mercs2_engine::game_world::{load_clips_for_rig, HumanAnimData};
use mercs2_engine::model::Model;
use mercs2_engine::pose::animate_locals;
use mercs2_formats::anim_select::{LookupKey, EQUIPMENT_BARE};

/// A clip posed on a model's skeleton, one key per frame.
#[derive(Debug)]
pub struct Clip {
    /// Seconds from the first key to the last.
    pub duration: f32,
    /// Keys. They are evenly spaced over `duration`: key `i` is at `i · duration / (frames - 1)`.
    pub frames: u32,
    /// Bones of the model's skeleton ([`crate::data::Mesh::bones`]), in its order.
    pub bones: u32,
    /// How many of them the clip drives; the rest keep their reference local in every key.
    pub driven: u32,
    /// `frames × bones` matrices, frame by frame: each bone relative to its parent, in the layout of
    /// [`crate::data::Bone::reference`].
    pub locals: Vec<[f32; 16]>,
}

impl Game {
    fn humans(&mut self) -> Result<&HumanAnimData, String> {
        if self.humans.is_none() {
            self.humans = Some(HumanAnimData::load(&mut self.assets)?);
        }
        Ok(self.humans.as_ref().expect("loaded above"))
    }

    /// The clip a character of the template `template` stands in with nothing in its hands: the
    /// game's Upright idle handle for the template's animation identity and no equipment
    /// (`HumanAnimData::clip`). An error when the template has no animation identity, or the lookup
    /// gives no one clip for it.
    pub fn idle_clip(&mut self, template: u32) -> Result<u32, String> {
        let humans = self.humans()?;
        let identity = humans.identity_of_key(template)?;
        humans.clip(mercs2_engine::anim::select::UPRIGHT_IDLE_HANDLE, &LookupKey::new(identity, EQUIPMENT_BARE))
    }

    /// The clip `clip` posed on the skeleton of the model `model`, one key per frame of the clip.
    /// An error when no animation group that binds to the model holds the clip.
    pub fn clip(&mut self, model: u32, clip: u32) -> Result<Clip, String> {
        let what = |e: String| format!("clip 0x{clip:08X} on model 0x{model:08X}: {e}");
        let loaded = Model::load(self.assets.base_mut(), model).map_err(what)?;
        let (_, _, _, stats) = loaded.flatten();
        let rig = stats.skin_data().rig;
        if rig.is_empty() {
            return Err(what("the model has no skeleton".into()));
        }
        let nodes: Vec<u32> = rig.iter().map(|b| b.name_hash).collect();
        let anim = load_clips_for_rig(self.assets.base_mut(), &nodes, &[clip])
            .into_iter()
            .next()
            .flatten()
            .ok_or_else(|| what("no animation group that binds to the model holds a decodable clip of that hash".into()))?;
        let frames = anim.clip.num_frames;
        if frames == 0 {
            return Err(what("the clip has no key".into()));
        }
        let driven = anim.track_to_hier.iter().flatten().filter(|&&b| b < rig.len() && rig[b].parent >= 0).collect::<std::collections::BTreeSet<_>>().len();
        let mut locals = Vec::with_capacity(frames * rig.len());
        for frame in 0..frames {
            let time = if frames > 1 { anim.clip.duration * frame as f32 / (frames - 1) as f32 } else { 0.0 };
            let sample = anim.clip.sample_local(time);
            let mut posed = animate_locals(&rig, &sample, &anim.track_to_hier);
            // A driven bone below the root takes the clip's offset from its parent as well. The
            // engine's pose keeps the rest offset, which pins the hips: the clips move them (a
            // sprint's by 12 cm up and down each stride). The root's track is the stride itself,
            // metres forward over the clip, and the root stays where it rests.
            for (track, bone) in anim.track_to_hier.iter().enumerate().take(anim.num_transform_tracks) {
                if let (Some(&b), Some(qs)) = (bone.as_ref(), sample.get(track)) {
                    if b < rig.len() && rig[b].parent >= 0 {
                        posed[b][3][..3].copy_from_slice(&qs.translation);
                    }
                }
            }
            locals.extend(posed.into_iter().map(space::transform));
        }
        Ok(Clip { duration: anim.clip.duration, frames: frames as u32, bones: rig.len() as u32, driven: driven as u32, locals })
    }
}
