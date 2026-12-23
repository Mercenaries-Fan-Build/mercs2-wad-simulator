//! Scripted human animations: `Human.Emote` and `Human.PlayRawAnimation` (`0x5BD450`), and the action's source on the top
//! Blend, which for the ActionTable rows of handle [`mercs2_anim::graph::EMOTE_HANDLE`] is the composite
//! [`mercs2_anim::graph::EmoteNode`] (`0x68ACE6` → `0x7437B0`).
//!
//! The call writes the human's `RuntimeAnimationParams` ([`crate::spawn::AnimationParams`]) and posts the action `Emote` or
//! `EmoteFullBody` to its HumanStateMachine; the animation's name is in the params (`+0x1C`), not in the action.

use std::sync::Arc;

use mercs2_anim::graph::{AnimAsset, BonePose, BoneTable, ClipEventQueue, EmoteNode, EmoteRow, PoseRef, Sampler, SamplerClip, SamplerReference, SAMPLER_WRAPPED};
use mercs2_core::{Entity, World};
use mercs2_formats::anim::AnimClip;

use crate::spawn::{ActionClip, AnimationParams, CivSkeleton, ControllerWorld, HumanAnimationControllerNEW};

/// `pandemic_hash_m2("Emote")`: the action of a `Human.Emote` not asked over the full body (`0x5BD6FA`).
pub const ACTION_EMOTE: u32 = 0xDE9D_82CB;
/// `pandemic_hash_m2("EmoteFullBody")`: the action of a `Human.PlayRawAnimation` and of a full-body `Human.Emote`
/// (`0x5BD6F4..0x5BD6FA`: `0x253FF8AD` added to [`ACTION_EMOTE`]).
pub const ACTION_EMOTE_FULL_BODY: u32 = 0x03DD_7B78;

/// The arguments of `0x5BD450` after the guid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EmoteCall {
    /// The name's hash (`0x59FB00`); 0 for an absent name.
    pub name: u32,
    /// The entry's flag: `Human.PlayRawAnimation` (`0x5BD750`, 1), which binds the asset the name hashes to; else
    /// `Human.Emote` (`0x5BD740`, 0), which draws the name from the AnimationLookup.
    pub raw: bool,
    /// `Human.Emote`'s first option (`0x5BD51B..0x5BD535`, false when absent). `PlayRawAnimation` has none: it is always
    /// full body (`bl` stays 1).
    pub full_body: bool,
    /// Row `+0x20`: the node loops and never finishes (false when absent).
    pub looping: bool,
    /// Row `+0x21` (true when absent): with it false a negative blend time is 0 (`0x5BD6B0..0x5BD6CB`).
    pub keep_blend: bool,
    /// Row `+0x0C`, the fade of the switch; `[0xDFDB5C]` = -1.0 when absent, which leaves the action's own fade.
    pub blend: f32,
    /// Row `+0x24` (false when absent): the action is driven, its clip's root moves the body, whatever its row says
    /// (`0x68ABB1..0x68ABBE` into `+0xC1`, `0x417660`).
    pub driven: bool,
}

impl EmoteCall {
    /// `Human.Emote(guid, name)` with no option.
    pub fn emote(name: u32) -> EmoteCall {
        EmoteCall { name, raw: false, full_body: false, looping: false, keep_blend: true, blend: -1.0, driven: false }
    }

    /// `Human.PlayRawAnimation(guid, name)` with no option.
    pub fn raw_animation(name: u32) -> EmoteCall {
        EmoteCall { raw: true, ..EmoteCall::emote(name) }
    }

    /// `0x5BD612..0x5BD700`: the row the call leaves, over `previous` when the human has one (the other fields keep their
    /// values), and the action it posts.
    pub fn row(&self, previous: Option<AnimationParams>) -> (AnimationParams, u32) {
        let mut p = previous.unwrap_or_default();
        p.handle = self.name;
        p.looping = self.looping;
        p.by_lookup = !self.raw;
        p.restart = self.raw;
        // `comiss 0, blend; jbe`: a NaN is kept.
        p.fade = if 0.0 > self.blend && !self.keep_blend { 0.0 } else { self.blend };
        p.driven = self.driven;
        (p, if self.raw || self.full_body { ACTION_EMOTE_FULL_BODY } else { ACTION_EMOTE })
    }
}

/// `0x5BD450` on the world: writes `guid`'s `RuntimeAnimationParams` (`0x532DE0`) and answers the message
/// `{guid, action, 0}` for the ring `0x423D10`. `None`, writing nothing, for an absent name (`0x5BD4DB`) or a guid with no
/// HumanStateMachine (`0x5BD5C6` on `0xDF9990`).
pub fn human_emote(ecs: &mut World, guid: u32, call: &EmoteCall) -> Option<crate::subscriber_queue::AiMessage> {
    if call.name == 0 {
        return None;
    }
    let entity = ecs.query::<(Entity, &HumanAnimationControllerNEW, &mercs2_core::HumanState)>().iter().find(|(_, c, _)| c.guid == guid).map(|(e, _, _)| e)?;
    let previous = ecs.get::<&AnimationParams>(entity).ok().map(|p| *p);
    let (params, action) = call.row(previous);
    ecs.insert_one(entity, params).ok()?;
    Some([guid, action, 0])
}

/// What feeds the action's track (controller `+0xA0`): the one-clip sampler `0x743F20` builds, or the composite.
#[derive(Clone, Debug)]
pub enum ActionSource {
    /// The `0x50`-byte sampler and its clip's decoded animation.
    Clip { sampler: Sampler, anim: Arc<AnimClip> },
    /// The composite of `EMOTE_HANDLE`; `anim` is the decoded animation of its sampler's clip, `None` when it bound none.
    Emote { node: Box<EmoteNode>, anim: Option<Arc<AnimClip>> },
}

impl ActionSource {
    /// The sampler that plays the clip.
    pub fn sampler(&self) -> Option<&Sampler> {
        match self {
            ActionSource::Clip { sampler, .. } => Some(sampler),
            ActionSource::Emote { node, .. } => node.child.as_ref().map(|c| &c.sampler),
        }
    }

    /// The clip it plays.
    pub fn clip(&self) -> Option<&SamplerClip> {
        self.sampler().and_then(|s| s.clip.as_ref())
    }

    /// The driver's vtable `+0x24` call on `+0xA0` (`0x68B1FD`): a sampler advances; the composite's slot does nothing.
    pub fn advance(&mut self, dt: f32, flags: u8, guid: u32, queue: &mut ClipEventQueue) -> Result<(), String> {
        match self {
            ActionSource::Clip { sampler, .. } => sampler.advance(dt, flags, guid, queue),
            ActionSource::Emote { .. } => Ok(()),
        }
    }

    /// The node's Update in the graph walk (vtable `+0x40`): a sampler's does nothing (`0x848E30`); the composite
    /// advances its sampler (`0x743900`).
    pub fn update(&mut self, dt: f32, queue: &mut ClipEventQueue) -> Result<(), String> {
        match self {
            ActionSource::Clip { .. } => Ok(()),
            ActionSource::Emote { node, .. } => node.update(dt, queue),
        }
    }

    /// Vtable `+0x28`, what posts `Complete` (`0x68B210`).
    pub fn finished(&self) -> bool {
        match self {
            ActionSource::Clip { sampler, .. } => sampler.flags & SAMPLER_WRAPPED != 0,
            ActionSource::Emote { node, .. } => node.finished(),
        }
    }

    /// Vtable `+0x2C` (`0x68B8FB`): whether a step of `x` seconds reaches the end.
    pub fn ends_within(&self, x: f32) -> Result<bool, String> {
        match self {
            ActionSource::Clip { sampler, .. } => Ok(sampler.rate * x + sampler.time >= sampler.clip.as_ref().map_or(0.0, |c| c.duration)),
            ActionSource::Emote { node, .. } => node.finishes_within(x),
        }
    }

    /// The graph's walk before a pose pass (`0x736E60`): the composite samples again.
    pub fn reset_evaluated(&mut self) {
        if let ActionSource::Emote { node, .. } = self {
            node.reset_evaluated();
        }
    }

    /// The node's pose; `sample_tracks(animation, time)` is Havok `sampleTracks`.
    pub fn evaluate<F>(&mut self, reference: &SamplerReference, sample_tracks: F) -> Result<PoseRef, String>
    where
        F: FnOnce(&AnimClip, f32) -> Vec<BonePose>,
    {
        match self {
            ActionSource::Clip { sampler, anim } => sampler.evaluate(reference, |time| Ok(sample_tracks(anim, time))),
            ActionSource::Emote { node, anim } => {
                let pose = node.evaluate(Some(reference), |hash, time| {
                    let anim = anim.as_deref().ok_or_else(|| format!("clip 0x{hash:08X} has no decoded animation"))?;
                    Ok(sample_tracks(anim, time))
                })?;
                pose.ok_or_else(|| "0x7436F0: no pose with a skeleton given".to_string())
            }
        }
    }
}

/// `0x7437B0` for `guid`: the composite over its `RuntimeAnimationParams` row, with the bone table of its model. A row
/// read by lookup draws the clip from the AnimationLookup (`0x743F20`); else the asset the handle names is bound
/// (`0x43D200`). Without a row or an asset the node has no sampler and hands on the reference pose. `None` when the lookup
/// gives no clip (the exe then samples its "no clip" asset, `0x743CE5`).
pub fn emote_source(
    world: &mut dyn ControllerWorld,
    ecs: &World,
    entity: Entity,
    guid: u32,
    params: Option<AnimationParams>,
    skeleton: &CivSkeleton,
    rng: &mut mercs2_core::random::Lcg,
) -> Result<Option<(ActionSource, Arc<BoneTable>)>, String> {
    let row = params.map(|p| EmoteRow { handle: p.handle, looping: u8::from(p.looping), by_lookup: u8::from(p.by_lookup) });
    let bound: Option<ActionClip> = match row {
        Some(r) if r.handle != 0 && r.by_lookup != 0 => match world.action_clip(ecs, entity, guid, r.handle, rng)? {
            Some(clip) => Some(clip),
            None => return Ok(None),
        },
        Some(r) if r.handle != 0 => world.asset_clip(guid, r.handle)?,
        _ => None,
    };
    let (asset, rate, anim, bones) = match bound {
        Some((sampler, anim, bones)) => (sampler.clip.map(|clip| AnimAsset { kind: 2, clip }), sampler.rate, Some(anim), bones),
        None => (None, 1.0, None, Arc::new(BoneTable::of_skeleton(&skeleton.bone_hashes)?)),
    };
    // The node's holds on the clip asset (`0x745860`) have no counterpart: the port keeps every clip it has loaded. The
    // owner word `+0x24` is the controller's graph object, which the port does not have.
    let by_name = asset.clone();
    let node = EmoteNode::new(0, guid, row, |_, _| (asset, rate), |_| by_name, |_, _| {}, |_, _| {})?;
    Ok(Some((ActionSource::Emote { node: Box::new(node), anim }, bones)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mercs2_formats::hash::pandemic_hash_m2;

    /// The two actions are the names' hashes, and the flagged one is the sum `0x5BD6F4..0x5BD6FA` makes.
    #[test]
    fn the_posted_actions() {
        assert_eq!(ACTION_EMOTE, pandemic_hash_m2("Emote"));
        assert_eq!(ACTION_EMOTE_FULL_BODY, pandemic_hash_m2("EmoteFullBody"));
        assert_eq!(ACTION_EMOTE_FULL_BODY, ACTION_EMOTE.wrapping_add(0x253F_F8AD));
    }

    /// The row `0x5BD450` leaves: the shipped calls' arguments, and the fields of an earlier row it does not write.
    #[test]
    fn the_row_of_a_call() {
        // `mrxbriefing`'s idle: (guid, name, true, true, 0.5, false, true)
        let idle = EmoteCall { looping: true, blend: 0.5, ..EmoteCall::raw_animation(7) };
        let (p, action) = idle.row(None);
        assert_eq!(action, ACTION_EMOTE_FULL_BODY);
        assert_eq!((p.handle, p.looping, p.by_lookup, p.restart, p.fade, p.driven), (7, true, false, true, 0.5, false));
        // `mrxbriefing`'s cinematic frame: (guid, name, false, false, -1, true, true): a negative time with +0x21 clear is 0
        let gesture = EmoteCall { keep_blend: false, driven: true, ..EmoteCall::raw_animation(8) };
        let earlier = AnimationParams { action_direction: 3, damage_direction: 4, ..Default::default() };
        let (p, _) = gesture.row(Some(earlier));
        assert_eq!((p.fade, p.driven, p.action_direction, p.damage_direction), (0.0, true, 3, 4));
        // `Human.Emote`: the upper-body action unless asked over the full body, drawn by lookup, no restart
        let (p, action) = EmoteCall::emote(9).row(None);
        assert_eq!((action, p.by_lookup, p.restart, p.fade), (ACTION_EMOTE, true, false, -1.0));
        assert_eq!(EmoteCall { full_body: true, ..EmoteCall::emote(9) }.row(None).1, ACTION_EMOTE_FULL_BODY);
    }
}
