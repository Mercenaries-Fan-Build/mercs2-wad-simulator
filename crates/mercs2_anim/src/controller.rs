//! Per-entity animation runtime — the ECS components + the fixed-tick system.
//!
//! `HumanAnimationSet` names WHAT should play (the character + its current gameplay [`StateKey`]);
//! `AnimController` is the playback state (current clip, time, speed).
//! [`animation_system`] runs each fixed tick: resolve the state to a clip via the data-driven
//! [`ClipPicker`], switch to it, advance time, sample the pose, and write the [`SkinPalette`] the
//! render system consumes. A human whose graph is not driven here (no picker, no clip) keeps the rest
//! palette its entity was made with.

use crate::pose::{havok_palette, havok_palette_in_place, BoneRig};
use crate::select::{ClipPicker, StateKey};
use mercs2_core::{Entity, ModelRef, SkinPalette, World};
use mercs2_formats::anim::QsTransform;

/// The per-entity animation set: which character's clips to select and the current gameplay state.
/// One code path for every character (mercs, NPCs, DLC costumes) — only `character` + the loaded
/// animgroup differ, exactly as the retail engine does it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HumanAnimationSet {
    /// The template's `HumanAnimationSet` `Gender` — the AnimationLookup `Gender` key; 0 = unset.
    pub gender: u32,
    /// `pandemic_hash_m2(merc)` — the AnimationLookup `CharacterName` key; 0 = unset.
    pub character: u32,
    /// Current gameplay state (Stance/Action/AimState/ActionDirection/…) driving selection.
    pub state: StateKey,
    /// Gameplay speed multiplier (locomotion speed-scale): 1.0 = authored rate.
    pub speed: f32,
    /// Foot-lock: strip baked root locomotion so the clip plays in place and the entity `Transform`
    /// carries the ground motion (the locomotion default). Set `false` for authored root motion.
    pub foot_lock: bool,
}

impl Default for HumanAnimationSet {
    fn default() -> Self {
        HumanAnimationSet {
            gender: 0,
            character: 0,
            state: StateKey::idle(),
            speed: 1.0,
            foot_lock: true,
        }
    }
}

impl HumanAnimationSet {
    pub fn new(gender: u32, character: u32) -> Self {
        HumanAnimationSet { gender, character, ..Self::default() }
    }
}

/// Playback state for one entity's animation: its clip and the clip's playback time. Advanced by
/// [`AnimController::advance`] on the fixed tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnimController {
    /// Currently-playing (target) clip name-hash.
    pub clip: u32,
    /// Playback time within `clip`, seconds.
    pub time: f32,
    /// Playback-rate scalar applied on top of `HumanAnimationSet::speed` (the clip's clamped
    /// time-scale). 1.0 = authored rate.
    pub time_scale: f32,
    /// Whether `clip` loops (from the ActionTable `Looping` flag).
    pub looping: bool,
    pub playing: bool,
}

impl Default for AnimController {
    fn default() -> Self {
        AnimController { clip: 0, time: 0.0, time_scale: 1.0, looping: true, playing: false }
    }
}

impl AnimController {
    /// A controller already playing `clip` from t=0.
    pub fn playing(clip: u32) -> Self {
        AnimController { clip, playing: true, ..Self::default() }
    }

    /// Switch to `new_clip` from t=0. No-op if `new_clip` is already playing.
    pub fn set_clip(&mut self, new_clip: u32) {
        if new_clip == self.clip && self.playing {
            return;
        }
        self.clip = new_clip;
        self.time = 0.0;
        self.playing = true;
    }

    /// Advance playback by `dt` seconds. `speed` is the gameplay speed-scale, `dur` the clip duration
    /// (0 = unknown → no wrap). Wraps looping clips, clamps one-shots.
    pub fn advance(&mut self, dt: f32, speed: f32, dur: f32) {
        if !self.playing {
            return;
        }
        let step = dt * speed * self.time_scale;
        self.time = advance_time(self.time, step, dur, self.looping);
    }
}

/// Advance a time cursor by `step`, wrapping (loop) or clamping (one-shot) on `dur`.
fn advance_time(mut t: f32, step: f32, dur: f32, looping: bool) -> f32 {
    t += step;
    if dur > 1e-6 {
        if looping {
            t %= dur;
            if t < 0.0 {
                t += dur;
            }
        } else {
            t = t.clamp(0.0, dur);
        }
    }
    t
}

/// One clip sampled at a time — the seam between this crate and the loaded animgroup. The engine's
/// impl backs this with `mercs2_formats::anim::AnimClip::sample_local` + the clip's
/// `track_to_bone` binding.
pub struct SampledPose {
    /// Per-track local `hkQsTransform` at the requested time (length = clip's track count).
    pub locals: Vec<QsTransform>,
    /// Track index → rig bone index (`None` = unbound track), from the clip's `track_to_bone`.
    pub track_to_hier: Vec<Option<usize>>,
    /// Number of leading transform tracks (the rest are float tracks).
    pub num_transform_tracks: usize,
}

/// The asset seam the engine implements so this crate can drive an entity without depending on the
/// renderer/loader: fetch a model's bone rig, a clip's duration (for time-wrap), and a sampled pose.
pub trait AnimAssets {
    /// The bone rig (parent/inv_bind/local_bind per bone) for a model, or `None` if not resident.
    fn rig(&self, model: u32) -> Option<&[BoneRig]>;
    /// Clip length in seconds, or `None` if the clip isn't resolvable for this model.
    fn clip_duration(&self, model: u32, clip: u32) -> Option<f32>;
    /// Sample `clip` at `time` seconds into a per-track local pose, or `None` if unresolvable.
    fn sample(&self, model: u32, clip: u32, time: f32) -> Option<SampledPose>;
}

/// Sample a controller's pose into a skinning palette. Returns `None` if the clip can't be sampled.
/// Honors `foot_lock` (in-place) vs raw root motion.
pub fn sample_controller_palette(
    rig: &[BoneRig],
    ctrl: &AnimController,
    model: u32,
    assets: &dyn AnimAssets,
    foot_lock: bool,
) -> Option<Vec<[[f32; 4]; 4]>> {
    let cur = assets.sample(model, ctrl.clip, ctrl.time)?;
    Some(if foot_lock {
        havok_palette_in_place(rig, &cur.locals, &cur.track_to_hier, cur.num_transform_tracks)
    } else {
        havok_palette(rig, &cur.locals, &cur.track_to_hier, cur.num_transform_tracks)
    })
}

/// The fixed-tick animation system. For every entity carrying `(ModelRef, HumanAnimationSet,
/// AnimController)` it:
///   1. resolves the entity's `state` to a clip via the data-driven `picker` (skipped if `None`),
///      switching to it through `AnimController::set_clip` when the clip changes;
///   2. advances playback time on the fixed `dt`;
///   3. samples the pose and writes/updates the entity's [`SkinPalette`].
///
/// This is the single entry point the engine loop calls each tick (`schedule.add_system`). `picker`
/// is `&ClipPicker` (read-only) so precompute the merc characters in its constructor; entities whose
/// character wasn't precomputed keep their current clip (no lazy mutation on the hot path).
///
/// STAND-IN: the exe drives a human's pose through its animation graph (the civilian graph
/// `CivLandMovement`, the soldier graphs), which nothing here runs; with no picker an NPC's controller
/// holds no clip, so nothing is sampled and the entity keeps its rest palette. This is the one place
/// that choice is made.
pub fn animation_system(
    world: &mut World,
    picker: Option<&ClipPicker>,
    assets: &dyn AnimAssets,
    dt: f32,
) {
    // Collect palettes during the query, then insert after it releases the component borrows.
    let mut palettes: Vec<(Entity, Vec<[[f32; 4]; 4]>)> = Vec::new();

    for (entity, model, set, ctrl) in world
        .query::<(Entity, &ModelRef, &mut HumanAnimationSet, &mut AnimController)>()
        .iter()
    {
        // 1. Selection.
        if let Some(p) = picker {
            if let Some(res) = p.resolve_indexed(set.character, set.state) {
                if res.clip != ctrl.clip || !ctrl.playing {
                    ctrl.set_clip(res.clip);
                    ctrl.looping = res.looping;
                    ctrl.time_scale = clamp_time_scale(res.min_time_scale, res.max_time_scale);
                }
            }
        }

        // 2. Advance.
        let dur = assets.clip_duration(model.model, ctrl.clip).unwrap_or(0.0);
        ctrl.advance(dt, set.speed, dur);

        // 3. Sample → palette.
        if let Some(rig) = assets.rig(model.model) {
            if let Some(mats) = sample_controller_palette(rig, ctrl, model.model, assets, set.foot_lock) {
                palettes.push((entity, mats));
            }
        }
    }

    for (entity, mats) in palettes {
        // `insert_one` replaces the component if the entity already has one, else attaches it.
        let _ = world.insert_one(entity, SkinPalette { mats });
    }
}

/// Resolve the clip's clamped playback rate from its `Min/Max` time-scale (`-1` = default/unclamped).
/// With no clamp we play at the authored rate (1.0); otherwise clamp 1.0 into `[min, max]`.
fn clamp_time_scale(min: f32, max: f32) -> f32 {
    let lo = if min > 0.0 { min } else { f32::MIN };
    let hi = if max > 0.0 { max } else { f32::MAX };
    1.0f32.clamp(lo.min(hi), lo.max(hi))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_clip_switches_from_the_start() {
        let mut c = AnimController::playing(0xAAAA);
        c.time = 0.5;
        c.set_clip(0xBBBB);
        assert_eq!((c.clip, c.time, c.playing), (0xBBBB, 0.0, true));
    }

    #[test]
    fn set_clip_same_target_is_noop() {
        let mut c = AnimController::playing(0xAAAA);
        c.time = 0.5;
        c.set_clip(0xAAAA);
        assert_eq!(c.time, 0.5, "re-selecting the playing clip must not restart it");
    }

    /// A mock asset store: one bone rig, and every clip samples to the neutral (identity) pose.
    struct MockAssets {
        rig: Vec<BoneRig>,
    }
    impl MockAssets {
        fn one_bone() -> Self {
            let id = [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ];
            MockAssets {
                rig: vec![BoneRig { parent: -1, name_hash: 1, world_bind: id, inv_bind: id, local_bind: id }],
            }
        }
    }
    impl AnimAssets for MockAssets {
        fn rig(&self, _model: u32) -> Option<&[BoneRig]> {
            Some(&self.rig)
        }
        fn clip_duration(&self, _model: u32, _clip: u32) -> Option<f32> {
            Some(1.0)
        }
        fn sample(&self, _model: u32, _clip: u32, _time: f32) -> Option<SampledPose> {
            Some(SampledPose {
                locals: vec![QsTransform::IDENTITY],
                track_to_hier: vec![Some(0)],
                num_transform_tracks: 1,
            })
        }
    }

    #[test]
    fn system_advances_and_writes_palette() {
        let mut world = World::new();
        let e = world.spawn((
            ModelRef { model: 0x1234 },
            HumanAnimationSet::new(0, 0xD64B_B122),
            AnimController::playing(0xAAAA),
        ));
        let assets = MockAssets::one_bone();

        // No picker: the controller keeps its preset clip; the system advances time + writes palette.
        animation_system(&mut world, None, &assets, 0.1);

        let ctrl = world.get::<&AnimController>(e).unwrap();
        assert!((ctrl.time - 0.1).abs() < 1e-6, "system advanced playback time");
        drop(ctrl);
        let pal = world.get::<&SkinPalette>(e).expect("system attached a SkinPalette");
        assert_eq!(pal.mats.len(), 1, "one bone → one palette matrix");
    }

    #[test]
    fn looping_time_wraps_oneshot_clamps() {
        let mut c = AnimController::playing(0xAAAA);
        c.looping = true;
        c.advance(0.75, 1.0, 1.0); // dur 1.0
        assert!((c.time - 0.75).abs() < 1e-6);
        c.advance(0.5, 1.0, 1.0);
        assert!((c.time - 0.25).abs() < 1e-5, "wrapped past 1.0");

        let mut o = AnimController::playing(0xCCCC);
        o.looping = false;
        o.advance(2.0, 1.0, 1.0);
        assert!((o.time - 1.0).abs() < 1e-6, "one-shot clamps at duration");
    }
}
