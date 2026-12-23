//! Havok 5.5's animated skeleton and its animation controls, as the exe runs them: `hkaAnimatedSkeleton` (ctor
//! `0x884190`, vtables `0xB11FB0` / `0xB11FA4`), `hkaAnimationControl` (ctor `0x885DD0`, vtable `0xB12048`),
//! `hkaDefaultAnimationControl` (ctor `0x883460`, vtable `0xB11F58`) and the blend helpers
//! `sampleAndCombine` calls.
//!
//! In the game the object hangs off the `AnimationController` of vtable `0xBCD358` (`+0x14`, built by
//! `0x67B320`, which `Object.PlayAnimation` `0x5D0BD0` and the clip start `0x693BB0` call). The controller's slot 2
//! `0x67B5A0` steps it through slot 3 and its slot 5 `0x67B5C0` samples it through slot 4. The controls there are the
//! game's subclass (vtable `0xBCD3A0`), whose update `0x67B1E0` calls [`HkaDefaultAnimationControl::update`]'s
//! `0x883140`. The arithmetic is x87 at control word `0x027F`: every register operation in `f64`, rounded to `f32`
//! where the exe stores.

use std::sync::Arc;

use crate::graph::{event_window, AnimAsset, BonePose, BoneTable, ClipEventQueue};
use crate::pose::{ld, quat_normalize, quat_set_mul, st, HkaPose};

/// `[0xB11FF8]`: the double the byte track weights are scaled by, the float `1/255` widened.
const BYTE_WEIGHT: f64 = f32::from_bits(0x3B80_8081) as f64;
/// `[0xBEAAC0]`: `FLT_EPSILON`.
const FLT_EPSILON: f32 = f32::from_bits(0x3400_0000);
/// `[0xBEAB40]`: the period `0x883140` assumes for a control with no animation.
const NO_PERIOD: f32 = f32::from_bits(0x7F7F_FFEE);
/// `[0xB11F50]`: the ease's inverse duration the constructor `0x883460` sets (`+0x70`).
const EASE_INV_DURATION: f32 = 10.0;
/// `[0xB11FD8]`: `referencePoseWeightThreshold` as the constructor `0x884190` sets it (`+0x20`).
const REFERENCE_POSE_WEIGHT_THRESHOLD: f32 = 0.1;
/// `[0xBEA940]`: the double 0.5.
const HALF: f64 = 0.5;

const ZERO_POSE: BonePose = BonePose { translation: [0.0; 4], rotation: [0.0; 4], scale: [0.0; 4] };

/// What the control and the sampler read of an `hkaSkeletalAnimation`.
pub trait HkaSkeletalAnimation {
    /// `+0x0C`.
    fn duration(&self) -> f32;
    /// `+0x10`.
    fn num_transform_tracks(&self) -> usize;
    /// `+0x14`.
    fn num_float_tracks(&self) -> usize;
    /// vtable `+0x0C`: every track at `time`. The exe also passes its chunk cache, which changes no value.
    fn sample_tracks(&self, time: f32, transforms: &mut [BonePose], floats: &mut [f32]);
    /// vtable `+0x10`: the first `num_transforms` transform tracks and `num_floats` float tracks at `time`.
    fn sample_partial_tracks(&self, time: f32, num_transforms: usize, transforms: &mut [BonePose], num_floats: usize, floats: &mut [f32]);
}

/// `hkaAnimationBinding`.
#[derive(Clone)]
pub struct HkaAnimationBinding {
    /// `+0x00`.
    pub animation: Arc<dyn HkaSkeletalAnimation + Send + Sync>,
    /// `+0x04`: the bone of each transform track; `None` is the track's own index.
    pub transform_track_to_bone: Option<Vec<i16>>,
    /// `+0x0C`: the float slot of each float track; `None` is the track's own index.
    pub float_track_to_slot: Option<Vec<i16>>,
    /// `+0x14`: 0 blends by weight, 1 adds on top of the blended pose.
    pub blend_hint: i8,
}

/// `hkaAnimationControl`.
#[derive(Clone)]
pub struct HkaAnimationControl {
    /// `+0x04`: the allocation's size; 0 is an object no reference count applies to.
    pub mem_size: u16,
    /// `+0x06`.
    pub reference_count: i16,
    /// `+0x08`: seconds.
    pub local_time: f32,
    /// `+0x0C`.
    pub weight: f32,
    /// `+0x10`: one byte per transform track, 255 is whole.
    pub transform_track_weights: Vec<u8>,
    /// `+0x1C`: one byte per float track.
    pub float_track_weights: Vec<u8>,
    /// `+0x28`.
    pub binding: Option<HkaAnimationBinding>,
    /// `+0x2C`: the `hkaAnimationControlListener`s told of the control's end, by the caller's ids.
    pub listeners: Vec<u32>,
    /// `+0x38`.
    pub motion_track_weight: f32,
}

impl HkaAnimationControl {
    /// `0x885DD0`: one reference, time 0, weights whole, and a byte of 255 per track of the binding.
    pub fn new(binding: Option<HkaAnimationBinding>) -> Self {
        let (transforms, floats) = binding.as_ref().map_or((0, 0), |b| (b.animation.num_transform_tracks(), b.animation.num_float_tracks()));
        HkaAnimationControl {
            mem_size: 0,
            reference_count: 1,
            local_time: 0.0,
            weight: 1.0,
            transform_track_weights: vec![0xFF; transforms],
            float_track_weights: vec![0xFF; floats],
            binding,
            listeners: Vec::new(),
            motion_track_weight: 1.0,
        }
    }

    /// `0x885ED0`, the destructor's work that is not a free: tell every listener the control is going, by
    /// calling `on_deleted` with the control and the listener (listener slot 0). The exe reads the list
    /// again after each call, so a listener that takes itself out moves the last one into its place, and
    /// that one is skipped.
    pub fn destroy(&mut self, on_deleted: &mut dyn FnMut(&mut Self, u32)) {
        let mut i = 0;
        while i < self.listeners.len() {
            let listener = self.listeners[i];
            on_deleted(self, listener);
            i += 1;
        }
    }

    /// `0x885DA0`: append a listener.
    pub fn add_listener(&mut self, listener: u32) {
        self.listeners.push(listener);
    }

    /// `0x885D60`: take a listener out, the last one moving into its place. For a listener that is not in
    /// the list the exe still shortens it by one (and writes the last entry in front of the array). On an
    /// empty list it leaves a count of -1, which has no counterpart here.
    pub fn remove_listener(&mut self, listener: u32) {
        match self.listeners.iter().position(|&l| l == listener) {
            Some(i) => {
                self.listeners.swap_remove(i);
            }
            None => {
                if self.listeners.pop().is_none() {
                    eprintln!("[unported] 0x885d80 removing listener {listener} from an empty list: the exe's count goes to -1");
                }
            }
        }
    }

    fn add_reference(&mut self) {
        if self.mem_size != 0 {
            self.reference_count = self.reference_count.wrapping_add(1);
        }
    }

    /// Whether this release was the last one (the exe then deletes the control).
    fn remove_reference(&mut self) -> bool {
        if self.mem_size == 0 {
            return false;
        }
        self.reference_count = self.reference_count.wrapping_sub(1);
        self.reference_count == 0
    }
}

/// `hkaDefaultAnimationControl`'s `+0x78`.
pub mod ease_status {
    pub const EASING_IN: u32 = 0;
    pub const EASED_IN: u32 = 1;
    pub const EASING_OUT: u32 = 2;
    pub const EASED_OUT: u32 = 3;
}

/// What `0x883140` tells each of a default control's own listeners, with the step's `dt`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HkaControlEvent {
    /// Listener slot 0: the time passed the end this many times.
    LoopOverflow { dt: f32, loops: i32 },
    /// Listener slot 1: the time passed the start this many times.
    LoopUnderflow { dt: f32, loops: i32 },
    /// Listener slot 2.
    EasedIn { dt: f32 },
    /// Listener slot 3.
    EasedOut { dt: f32 },
}

/// `hkaDefaultAnimationControl`: a control with a playback speed, a loop limit, an ease curve and a crop.
#[derive(Clone)]
pub struct HkaDefaultAnimationControl {
    pub base: HkaAnimationControl,
    /// `+0x3C`.
    pub master_weight: f32,
    /// `+0x40`.
    pub playback_speed: f32,
    /// `+0x44`.
    pub overflow_count: u32,
    /// `+0x48`.
    pub underflow_count: u32,
    /// `+0x4C`: the loops after which the control stops; 0 or less loops for ever.
    pub max_cycles: i32,
    /// `+0x50`: the four Bezier values of the ease in.
    pub ease_in_curve: [f32; 4],
    /// `+0x60`.
    pub ease_out_curve: [f32; 4],
    /// `+0x70`.
    pub ease_inv_duration: f32,
    /// `+0x74`: how far the ease is, 0 to 1.
    pub ease_t: f32,
    /// `+0x78`: see [`ease_status`].
    pub ease_status: u32,
    /// `+0x7C`.
    pub crop_start: f32,
    /// `+0x80`.
    pub crop_end: f32,
    /// `+0x84`: the default control's own listeners, by the caller's ids.
    pub default_listeners: Vec<u32>,
}

impl HkaDefaultAnimationControl {
    /// `0x883460`: eased in at weight 1, or eased out at weight 0.
    pub fn new(binding: Option<HkaAnimationBinding>, start_eased_in: bool, max_cycles: i32) -> Self {
        let mut base = HkaAnimationControl::new(binding);
        base.weight = if start_eased_in { 1.0 } else { 0.0 };
        HkaDefaultAnimationControl {
            base,
            master_weight: 1.0,
            playback_speed: 1.0,
            overflow_count: 0,
            underflow_count: 0,
            max_cycles,
            ease_in_curve: [0.0, 0.0, 1.0, 1.0],
            ease_out_curve: [1.0, 1.0, 0.0, 0.0],
            ease_inv_duration: EASE_INV_DURATION,
            ease_t: 1.0,
            ease_status: if start_eased_in { ease_status::EASED_IN } else { ease_status::EASED_OUT },
            crop_start: 0.0,
            crop_end: 0.0,
            default_listeners: Vec::new(),
        }
    }

    /// The animation's duration less both crops, stored as a float.
    fn cropped(&self, duration: f32) -> f32 {
        st(ld(duration) - ld(self.crop_end) - ld(self.crop_start))
    }

    /// `0x883000` (vtable `+0x10`): the local time `dt` seconds on and the loops passed on the way, without
    /// changing the control. A control with no animation, which the exe does not test for, reads as `None`.
    pub fn future_time_and_loops(&self, dt: f32) -> Option<(f32, i32)> {
        let period = self.cropped(self.base.binding.as_ref()?.animation.duration());
        if period <= 0.0 {
            return Some((self.base.local_time, 0));
        }
        let start = ld(self.crop_start);
        let mut time = st(ld(self.playback_speed) * ld(dt) + (ld(self.base.local_time) - start));
        let mut loops = 0i32;
        if time > period {
            loops = mercs2_core::x86::cvttsd2si(ld(time) / ld(period));
            if self.max_cycles > 0 && self.overflow_count.wrapping_add(loops as u32) >= self.max_cycles as u32 {
                time = period;
                loops = (self.max_cycles as u32).wrapping_sub(self.overflow_count).wrapping_sub(1) as i32;
            } else {
                time = st(ld(time) - ld(period) * f64::from(loops));
            }
        } else if time < 0.0 {
            loops = mercs2_core::x86::cvttsd2si(ld(time) / ld(period)).wrapping_add(-1);
            // 0x8830E8..0x8830F2: `underflow - loops >= max_cycles + 1`, unsigned.
            if self.max_cycles > 0 && self.underflow_count.wrapping_sub(loops as u32) >= (self.max_cycles as u32).wrapping_add(1) {
                time = 0.0;
                loops = (self.max_cycles as u32).wrapping_sub(self.underflow_count) as i32;
            } else {
                time = st(ld(time) - ld(period) * f64::from(loops));
            }
        }
        Some((st(start + ld(time)), loops))
    }

    /// `0x883140` (vtable `+0x0C`): step the time by `dt` at the playback speed, wrap it within the crop,
    /// stop after `max_cycles` loops, advance the ease and set the weight from its curve. `on_event` is each
    /// call the exe makes on the control's own listeners.
    pub fn update(&mut self, dt: f32, on_event: &mut dyn FnMut(u32, HkaControlEvent)) {
        let mut period = NO_PERIOD;
        if let Some(b) = &self.base.binding {
            period = self.cropped(b.animation.duration());
            if period < 0.0 {
                period = 0.0;
            }
        }
        let mut time = st(ld(self.base.local_time) - ld(self.crop_start));
        if time < 0.0 {
            time = 0.0;
        }
        self.base.local_time = time;
        if period == 0.0 {
            self.base.local_time = st(ld(self.crop_start) + ld(self.base.local_time));
            return;
        }
        time = st(ld(dt) * ld(self.playback_speed) + ld(self.base.local_time));
        self.base.local_time = time;

        let mut loops = 0i32;
        if time > period {
            let n = mercs2_core::x86::cvttsd2si(ld(time) / ld(period));
            let rest = st(ld(time) - f64::from(n) * ld(period));
            self.overflow_count = self.overflow_count.wrapping_add(n as u32);
            self.base.local_time = if rest > 0.0 { rest } else { 0.0 };
            loops = n;
        } else if time < 0.0 {
            let n = mercs2_core::x86::cvttsd2si(ld(-time) / ld(period));
            let back = st(f64::from(n.wrapping_add(1)) * ld(period) + ld(self.base.local_time));
            self.base.local_time = if back < period { back } else { period };
            self.underflow_count = self.underflow_count.wrapping_add(n.wrapping_add(1) as u32);
            loops = (-1i32).wrapping_sub(n);
        }

        if self.max_cycles > 0 {
            if self.overflow_count >= self.max_cycles as u32 {
                self.base.local_time = period;
                self.playback_speed = 0.0;
            } else if self.underflow_count >= (self.max_cycles as u32).wrapping_add(1) {
                self.base.local_time = 0.0;
                self.playback_speed = 0.0;
            }
        }

        let mut eased = false;
        if self.ease_t < 1.0 {
            let t = st(ld(dt.abs()) * ld(self.ease_inv_duration) + ld(self.ease_t));
            self.ease_t = t;
            if t >= 1.0 {
                self.ease_t = 1.0;
                self.ease_status = if self.ease_status == ease_status::EASING_IN { ease_status::EASED_IN } else { ease_status::EASED_OUT };
                eased = true;
            }
        }
        let easing_in = self.ease_status == ease_status::EASED_IN || self.ease_status == ease_status::EASING_IN;
        let curve = if easing_in { self.ease_in_curve } else { self.ease_out_curve };
        self.base.weight = st(ld(ease_curve_value(curve, self.ease_t)) * ld(self.master_weight));

        if loops != 0 {
            for &l in &self.default_listeners {
                let event = if loops > 0 { HkaControlEvent::LoopOverflow { dt, loops } } else { HkaControlEvent::LoopUnderflow { dt, loops: loops.wrapping_neg() } };
                on_event(l, event);
            }
        }
        if eased {
            for &l in &self.default_listeners {
                let event = if easing_in { HkaControlEvent::EasedIn { dt } } else { HkaControlEvent::EasedOut { dt } };
                on_event(l, event);
            }
        }
        self.base.local_time = st(ld(self.crop_start) + ld(self.base.local_time));
    }
}

/// The cubic Bezier of `0x883331..0x88337A` at `t`, stored as a float.
fn ease_curve_value(c: [f32; 4], t: f32) -> f32 {
    let [c0, c1, c2, c3] = c.map(ld);
    let t = ld(t);
    let t2 = t * t;
    let cubic = ((c1 * 3.0 - c0) - c2 * 3.0 + c3) * (t * t2);
    let square = t2 * ((c0 * 3.0 - c1 * 6.0) + c2 * 3.0);
    let linear = (c1 * 3.0 - c0 * 3.0) * t;
    st(cubic + square + linear + c0)
}

/// `[0xB977F8]`, the float 0.0001: a blend time at or below it is no blend, and a bone, or a control fading
/// out, counts for nothing at or below it as a weight.
const CONTROL_SMALL: f32 = f32::from_bits(0x38D1_B717);
/// The allocation size `0x67B320` puts in a control's `+0x04` (`0x67B4C3`).
const GAME_CONTROL_SIZE: u16 = 0xB0;

/// The game's subclass of the default control (vtable `0xBCD3A0`, `0xB0` bytes): one clip playing on one
/// object. `+0x90` is the binding, which is `base.base.binding` here.
#[derive(Clone)]
pub struct GameAnimationControl {
    pub base: HkaDefaultAnimationControl,
    /// `+0x94`: the clip asset (class `0xBCD310`), for its events (`+0x24`, `+0x28`) and duration.
    pub asset: Arc<AnimAsset>,
    /// `+0x98`: the object, queued with each clip event.
    pub object: u32,
    /// `+0x9C`: stop on the last frame instead of looping.
    pub hold: bool,
    /// `+0x9D`: the time passed the end in the last update.
    pub finished: bool,
    /// `+0x9E`: drop the control once its weight has faded out ([`GameAnimationController::apply_pose`]).
    pub remove_when_faded: bool,
    /// `+0xA0`: the token a later clip ends this one by; 0 is none.
    pub token: u32,
}

impl HkaControl for GameAnimationControl {
    fn default_control(&self) -> &HkaDefaultAnimationControl {
        &self.base
    }

    fn default_control_mut(&mut self) -> &mut HkaDefaultAnimationControl {
        &mut self.base
    }
}

impl GameAnimationControl {
    /// `0x67B0F0` (native at `0x515860`): a default control, eased in, that loops for ever
    /// (`0x883460` with `-1` cycles), neither held, finished nor fading. The exe leaves `+0xA0` to the
    /// builder; it is 0 here.
    pub fn new(asset: Arc<AnimAsset>, binding: HkaAnimationBinding, object: u32) -> Self {
        GameAnimationControl {
            base: HkaDefaultAnimationControl::new(Some(binding), true, -1),
            asset,
            object,
            hold: false,
            finished: false,
            remove_when_faded: false,
            token: 0,
        }
    }

    /// `0x67B1E0` (vtable `+0x0C`): queue the clip events the step passes over ([`event_window`],
    /// `0x67AF20`, with `dt` itself, not scaled by the playback speed), then the default update; a held
    /// clip that has passed its end is put back on the last frame. An error where the exe's event scan
    /// never ends (a clip with events and no positive duration).
    pub fn update(&mut self, dt: f32, queue: &mut ClipEventQueue, on_event: &mut dyn FnMut(u32, HkaControlEvent)) -> Result<(), String> {
        self.finished = false;
        let clip = &self.asset.clip;
        for event in event_window(&clip.events, clip.duration, self.base.base.local_time, dt, !self.hold)? {
            queue.push(event.a, event.b, self.object);
        }
        let before = self.base.overflow_count as i32;
        self.base.update(dt, on_event);
        if self.hold && self.base.overflow_count != 0 {
            if let Some(binding) = &self.base.base.binding {
                self.base.base.local_time = st(ld(binding.animation.duration()));
            }
        }
        if self.base.overflow_count as i32 > before {
            self.finished = true;
        }
        Ok(())
    }
}

/// What a caller of `0x67B320` passes besides the object's model and the clip.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClipStart {
    /// The object the clip plays on (the guid queued with its events).
    pub object: u32,
    /// Stop on the last frame (`Object.PlayAnimation`'s third argument false).
    pub hold: bool,
    /// The hash of the token (`"hijack"`); earlier clips with it are ended. 0 is none.
    pub token: u32,
    /// The seconds the clip eases in over, and the ended ones ease out over. At `0.0001` or below there is
    /// no easing: the new clip is at full weight and the ended ones are removed at once.
    pub blend: f32,
    /// The local time to start at, when not 0: the exe passes a flag and reads the float at `0x1175A90`
    /// (which `0x4C16E0` writes each frame).
    pub start_time: Option<f32>,
}

/// The game's `AnimationController` (vtable `0xBCD358`, `0x18` bytes): the animated skeleton that plays
/// the clips of one object.
#[derive(Clone, Default)]
pub struct GameAnimationController {
    /// `+0x14`, made by the first clip.
    pub skeleton: Option<HkaAnimatedSkeleton<GameAnimationControl>>,
    /// The id the next control gets (the exe tells controls apart by address).
    pub next_id: u32,
}

impl GameAnimationController {
    /// `0x67B320`: start a clip. `model` is the object's skeleton and its bone table (`None` when the
    /// object has no model, `0x649F00`); `clip` is the asset the anim hash names (`None` when there is
    /// none, `0x43D200`) with its animation. Returns whether the clip started: it needs a model and an
    /// asset of type 2. The animated skeleton is made, with its reference pose threshold at 0, even when
    /// the clip then fails. An error for an asset with fewer bone hashes than its animation has tracks,
    /// which the exe reads past.
    pub fn play(
        &mut self,
        start: ClipStart,
        model: Option<(&Arc<HkaSkeletonRef>, &BoneTable)>,
        clip: Option<(Arc<AnimAsset>, Arc<dyn HkaSkeletalAnimation + Send + Sync>)>,
    ) -> Result<bool, String> {
        let Some((skeleton, bones)) = model else { return Ok(false) };
        // Unordered (a NaN) is kept.
        let blend = if 0.0 > start.blend { 0.0 } else { start.blend };
        self.skeleton.get_or_insert_with(|| HkaAnimatedSkeleton {
            reference_count: 1,
            listener_id: 0,
            controls: Vec::new(),
            skeleton: skeleton.clone(),
            reference_pose_weight_threshold: 0.0,
        });
        let Some((asset, animation)) = clip else { return Ok(false) };
        if asset.kind != 2 {
            return Ok(false);
        }
        if start.token != 0 {
            self.end_clips_with_token(start.token, blend);
        }
        let tracks = animation.num_transform_tracks();
        let Some(hashes) = asset.clip.track_bones.get(..tracks) else {
            return Err(format!("0x67b320: clip 0x{:08X} has {} bone hashes for {tracks} tracks", asset.clip.hash, asset.clip.track_bones.len()));
        };
        // 0x67B48B: the low word of the table's value, a miss included.
        let map = hashes.iter().map(|&h| bones.lookup(h) as u16 as i16).collect();
        let binding = HkaAnimationBinding { animation, transform_track_to_bone: Some(map), float_track_to_slot: None, blend_hint: 0 };
        let mut control = GameAnimationControl::new(asset, binding, start.object);
        control.base.base.mem_size = GAME_CONTROL_SIZE;
        control.hold = start.hold;
        control.token = start.token;
        // The exe then tests the time against `FLT_EPSILON` as well, which it has already passed.
        if blend > CONTROL_SMALL {
            control.base.ease_inv_duration = 1.0 / blend;
            control.base.ease_status = ease_status::EASING_IN;
            control.base.ease_t = 0.0;
        }
        if let Some(time) = start.start_time {
            control.base.base.local_time = time;
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        if let Some(skeleton) = &mut self.skeleton {
            skeleton.add_animation_control(id, control);
            // The builder gives up its own reference; the skeleton's stays (`0x67B55B..0x67B578`).
            if let Some((_, control)) = skeleton.controls.last_mut() {
                control.base.base.remove_reference();
            }
        }
        Ok(true)
    }

    /// `0x67BC10`: end every clip started with `token`. With a blend above `0.0001` each eases out over it, from
    /// where its ease in had got to, and is dropped once faded; otherwise it is removed at once.
    pub fn end_clips_with_token(&mut self, token: u32, blend: f32) {
        let Some(skeleton) = &mut self.skeleton else { return };
        let ids: Vec<u32> = skeleton.controls.iter().filter(|(_, c)| c.token == token).map(|(id, _)| *id).collect();
        for id in ids {
            if blend > CONTROL_SMALL {
                if let Some((_, c)) = skeleton.controls.iter_mut().find(|(i, _)| *i == id) {
                    let t = c.base.ease_t;
                    c.base.ease_t = if c.base.ease_status == ease_status::EASING_IN && t != 0.0 { 1.0 - t } else { 0.0 };
                    c.base.ease_inv_duration = 1.0 / blend;
                    c.base.ease_status = ease_status::EASING_OUT;
                    c.remove_when_faded = true;
                    c.token = 0;
                }
            } else {
                skeleton.remove_animation_control(id);
            }
        }
    }

    /// `0x67BB30` (its body is at `0x2FD0000`, behind slot `0x245DE18`), which `Object.StopAnimation` `0x5D0DF0`
    /// calls: remove at once every clip whose asset has the name hash `hash` (`+0x94`, `+4`). The matching controls
    /// are collected first, then removed in that order (`0x883D00`).
    pub fn remove_clips_named(&mut self, hash: u32) {
        let Some(skeleton) = &mut self.skeleton else { return };
        let ids: Vec<u32> = skeleton.controls.iter().filter(|(_, c)| c.asset.clip.hash == hash).map(|(id, _)| *id).collect();
        for id in ids {
            skeleton.remove_animation_control(id);
        }
    }

    /// `0x67BD90`, which `Object.StopAllAnimation` `0x5D0FD0` calls: remove every clip at once, all controls
    /// collected first. INFERRED from its PS3 counterpart `0x1FD1A8` (`ps3-v100`): the PC body is behind a slot
    /// that holds the SecuROM stub in every dump.
    pub fn remove_all_clips(&mut self) {
        let Some(skeleton) = &mut self.skeleton else { return };
        let ids: Vec<u32> = skeleton.controls.iter().map(|(id, _)| *id).collect();
        for id in ids {
            skeleton.remove_animation_control(id);
        }
    }

    /// `0x67B5A0` (vtable slot 2): step every clip by `dt`, in order ([`GameAnimationControl::update`]).
    pub fn step(&mut self, dt: f32, queue: &mut ClipEventQueue, on_event: &mut dyn FnMut(u32, HkaControlEvent)) -> Result<(), String> {
        let Some(skeleton) = &mut self.skeleton else { return Ok(()) };
        for (_, control) in &mut skeleton.controls {
            control.update(dt, queue, on_event)?;
        }
        Ok(())
    }

    /// `0x67B5C0` (vtable slot 5): write the clips' blended pose onto the object's pose.
    ///
    /// The whole skeleton is sampled and combined; a bone is written only when the tracks mapped to it,
    /// each its byte weight times its control's weight, add up to more than `0.0001`, so the bones no
    /// clip animates keep what `pose` holds (their sampled values are not numbers). A control that is
    /// fading out and has reached that weight is then removed. An error without a clip ever started (the
    /// exe reads through a null pointer), for a track map that names a bone outside the skeleton, and for
    /// a pose smaller than the skeleton.
    pub fn apply_pose(&mut self, pose: &mut HkaPose) -> Result<(), String> {
        let skeleton = self.skeleton.as_mut().ok_or("0x67b5c0: no animated skeleton")?;
        let (bones, slots) = (skeleton.skeleton.num_bones, skeleton.skeleton.num_float_slots);
        let mut sampled = vec![ZERO_POSE; bones];
        let mut floats = vec![0.0f32; slots];
        skeleton.sample_and_combine_animations(&mut sampled, &mut floats)?;

        let mut weights = vec![0.0f32; bones];
        let mut faded = Vec::new();
        for (id, control) in &skeleton.controls {
            let base = &control.base.base;
            let Some(map) = base.binding.as_ref().and_then(|b| b.transform_track_to_bone.as_ref()) else {
                return Err(format!("0x67b5c0: control {id} has no track map"));
            };
            for (&bone, &byte) in map.iter().zip(&base.transform_track_weights) {
                if bone < 0 {
                    continue;
                }
                let Some(sum) = weights.get_mut(bone as usize) else {
                    return Err(format!("0x67b5c0: control {id} maps a track to bone {bone} of {bones}"));
                };
                // SSE: `cvtsi2ss; mulss; addss` (`0x67B7E5..0x67B7F2`); the byte is not divided by 255.
                *sum += f32::from(byte) * base.weight;
            }
            if control.remove_when_faded && CONTROL_SMALL > base.weight {
                faded.push(*id);
            }
        }
        for (bone, (record, &weight)) in sampled.iter().zip(&weights).enumerate() {
            if weight > CONTROL_SMALL {
                write_bone_local(pose, bone, record)?;
            }
        }
        for id in faded {
            skeleton.remove_animation_control(id);
        }
        Ok(())
    }
}

/// The write of one bone's local record, inline in `0x67B5C0` (`0x67B8A9..0x67BA48`): the bones below it
/// keep their local records (a stale one is composed first, with the SSE compose `0x440B50`) and become
/// MODEL_DIRTY; the bone takes `record` and becomes MODEL_DIRTY.
fn write_bone_local(pose: &mut HkaPose, bone: usize, record: &BonePose) -> Result<(), String> {
    /// Flag bit 2, the walk's own mark.
    const MARK: u32 = 4;
    let n = pose.flags.len();
    if bone >= n || pose.parents.len() != n || pose.local.len() != n {
        return Err(format!("0x67b5c0: bone {bone} of a {n}-bone pose"));
    }
    pose.flags[bone] |= MARK;
    for below in bone + 1..n {
        let parent = pose.parents[below];
        if parent < 0 {
            return Err(format!("0x67b5c0: root bone {below} after bone {bone}; the exe reads the flags word at index -1"));
        }
        if pose.flags[parent as usize] & MARK == 0 {
            continue;
        }
        pose.bring_local_up_to_date(below)?;
        pose.flags[below] |= MARK;
        pose.model_in_sync = false;
    }
    for flags in &mut pose.flags[bone + 1..] {
        if *flags & MARK != 0 {
            *flags = (*flags & !MARK) | HkaPose::MODEL_DIRTY;
        }
    }
    // The record is copied through the x87 stack.
    let copy = |v: [f32; 4]| v.map(|x| st(ld(x)));
    pose.local[bone] = BonePose { translation: copy(record.translation), rotation: copy(record.rotation), scale: copy(record.scale) };
    pose.flags[bone] = HkaPose::MODEL_DIRTY;
    pose.model_in_sync = false;
    Ok(())
}

/// `0x887680`: the highest transform (or float) track that blends into one of `num_slots`: without a map, the
/// lower of the two counts less one; with one, the last track mapped inside the slots with a weight above 0,
/// or -1. `map` and `weights` hold `num_tracks` entries.
pub fn max_blended_track(map: Option<&[i16]>, weights: Option<&[u8]>, num_slots: i32, num_tracks: i32) -> i32 {
    let Some(map) = map else {
        let slots = num_slots.wrapping_sub(1);
        let tracks = num_tracks.wrapping_sub(1);
        return if tracks < slots { tracks } else { slots };
    };
    let mut track = num_tracks.wrapping_sub(1);
    while track >= 0 {
        let slot = map[track as usize];
        if slot >= 0 && (slot as u32) < num_slots as u32 && weights.is_none_or(|w| w[track as usize] > 0) {
            return track;
        }
        track -= 1;
    }
    -1
}

/// The block the blend helpers take (`0x8853D0` builds it on its stack).
#[derive(Clone, Copy)]
pub struct HkaTrackBlend<'a> {
    /// `+0x04`: the last track blended; negative blends none.
    pub max_track: i32,
    /// `+0x08`: the bones (or float slots) a mapped track may name.
    pub num_slots: i32,
    /// `+0x0C`: the control's weight.
    pub weight: f32,
    /// `+0x10`: the control's byte per track.
    pub track_weights: Option<&'a [u8]>,
    /// `+0x14`: the binding's map.
    pub track_to_slot: Option<&'a [i16]>,
}

impl HkaTrackBlend<'_> {
    fn tracks(&self) -> usize {
        usize::try_from(self.max_track.saturating_add(1)).unwrap_or(0)
    }

    /// The bone or slot track `i` blends into, if any.
    fn slot(&self, map: &[i16], i: usize) -> Option<usize> {
        let slot = map[i];
        (slot >= 0 && i32::from(slot) < self.num_slots).then_some(slot as usize)
    }

    /// The control's weight times the track's byte over 255, stored as a float.
    fn weight_of(&self, i: usize) -> f32 {
        let byte = self.track_weights.map_or(1.0, |w| f64::from(w[i]) * BYTE_WEIGHT);
        st(byte * ld(self.weight))
    }
}

/// `sum + value * k`, stored as a float.
fn accumulate(value: f32, k: f32, sum: f32) -> f32 {
    st(ld(value) * ld(k) + ld(sum))
}

/// `0x8873B0`: add each sampled transform, times its track's weight, into `pose` and that weight into
/// `accumulated` (both by bone). A rotation in the other hemisphere from the sum so far is added negated.
/// `accumulated` may be absent only without a map (`0x88761A`).
pub fn blend_transform_tracks(params: &HkaTrackBlend<'_>, source: &[BonePose], pose: &mut [BonePose], mut accumulated: Option<&mut [f32]>) {
    for (i, s) in source.iter().enumerate().take(params.tracks()) {
        let bone = match params.track_to_slot {
            Some(map) => match params.slot(map, i) {
                Some(bone) => bone,
                None => continue,
            },
            None => i,
        };
        let k = params.weight_of(i);
        let d = &mut pose[bone];
        for lane in 0..4 {
            d.translation[lane] = accumulate(s.translation[lane], k, d.translation[lane]);
            d.scale[lane] = accumulate(s.scale[lane], k, d.scale[lane]);
        }
        let (q, r) = (s.rotation.map(ld), d.rotation.map(ld));
        let dot = st(q[1] * r[1] + r[0] * q[0] + q[2] * r[2] + q[3] * r[3]);
        let signed = if dot < 0.0 { -k } else { k };
        for lane in 0..4 {
            d.rotation[lane] = accumulate(s.rotation[lane], signed, d.rotation[lane]);
        }
        if let Some(sum) = accumulated.as_deref_mut() {
            sum[bone] = st(ld(k) + ld(sum[bone]));
        }
    }
}

/// `0x886F40`: add each sampled float, times its track's weight, into `floats` and that weight into
/// `accumulated` (both by slot). `accumulated` may be absent only without a map (`0x887381`).
pub fn blend_float_tracks(params: &HkaTrackBlend<'_>, source: &[f32], floats: &mut [f32], mut accumulated: Option<&mut [f32]>) {
    for (i, &value) in source.iter().enumerate().take(params.tracks()) {
        let slot = match params.track_to_slot {
            Some(map) => match params.slot(map, i) {
                Some(slot) => slot,
                None => continue,
            },
            None => i,
        };
        let k = params.weight_of(i);
        floats[slot] = accumulate(value, k, floats[slot]);
        if let Some(sum) = accumulated.as_deref_mut() {
            sum[slot] = st(ld(k) + ld(sum[slot]));
        }
    }
}

/// `0x8876E0`: apply each sampled transform on top of its bone of `pose` (translation turned by the sample's
/// rotation and added to the sample's, rotations multiplied, scales multiplied), faded in by the track's
/// weight. The exe reads the map without testing it.
pub fn add_transform_tracks(params: &HkaTrackBlend<'_>, map: &[i16], source: &[BonePose], pose: &mut [BonePose]) {
    for (i, s) in source.iter().enumerate().take(params.tracks()) {
        let Some(bone) = params.slot(map, i) else { continue };
        let k = params.weight_of(i);
        let d = &mut pose[bone];
        let q = s.rotation.map(ld);
        let t = d.translation.map(ld);
        let qw = q[3];
        let c = ld(st(qw * qw - HALF));
        let mut r = d.translation.map(|v| st(ld(v) * c));
        let dot = ld(st(t[1] * q[1] + q[0] * t[0] + q[2] * t[2]));
        for (lane, factor) in [q[0], q[1], q[2], qw].into_iter().enumerate() {
            r[lane] = st(factor * dot + ld(r[lane]));
        }
        let cross = [st(q[1] * t[2] - t[1] * q[2]), st(t[0] * q[2] - q[0] * t[2]), st(q[0] * t[1] - t[0] * q[1])];
        for lane in 0..3 {
            r[lane] = st(ld(cross[lane]) * qw + ld(r[lane]));
        }
        // 0x88787A: the fourth lane's cross term is `qw * [0xBEA968]`, the double 0.
        r[3] = st(qw * 0.0 + ld(r[3]));
        let mut translation = [0.0f32; 4];
        let mut scale = [0.0f32; 4];
        for lane in 0..4 {
            let doubled = st(ld(r[lane]) + ld(r[lane]));
            translation[lane] = st(ld(s.translation[lane]) + ld(doubled));
            scale[lane] = st(ld(s.scale[lane]) * ld(d.scale[lane]));
        }
        let rotation = quat_set_mul(s.rotation, d.rotation);

        let u = st(1.0 - ld(k));
        for lane in 0..4 {
            d.scale[lane] = st(ld(scale[lane]) * ld(k) + ld(u) * ld(d.scale[lane]));
            d.translation[lane] = st(ld(d.translation[lane]) * ld(u) + ld(translation[lane]) * ld(k));
        }
        let (n, old) = (rotation.map(ld), d.rotation.map(ld));
        let dot = st(n[0] * old[0] + n[1] * old[1] + n[2] * old[2] + n[3] * old[3]);
        let signed = if dot < 0.0 { -k } else { k };
        let mut blended = [0.0f32; 4];
        for lane in 0..4 {
            blended[lane] = st(ld(d.rotation[lane]) * ld(u) + ld(st(n[lane] * ld(signed))));
        }
        d.rotation = quat_normalize(blended);
    }
}

/// `0x8948E0`: divide every bone's translation and scale by its accumulated weight and normalise its
/// rotation. The first `len & !3` rotations go through the C runtime's square root at x87 precision, with no
/// test for a zero length; the rest through `0x423EB0`.
pub fn normalize_blended_pose(pose: &mut [BonePose], weights: &[f32]) {
    let in_fours = pose.len() & !3;
    for (i, (bone, &weight)) in pose.iter_mut().zip(weights).enumerate() {
        let inverse = st(1.0 / ld(weight));
        bone.translation = bone.translation.map(|v| st(ld(v) * ld(inverse)));
        bone.scale = bone.scale.map(|v| st(ld(v) * ld(inverse)));
        if i < in_fours {
            let [x, y, z, w] = bone.rotation.map(ld);
            let square = st(y * y + x * x + z * z + w * w);
            let length = st(ld(square).sqrt());
            let factor = st(1.0 / ld(length));
            bone.rotation = bone.rotation.map(|v| st(ld(v) * ld(factor)));
        } else {
            bone.rotation = quat_normalize(bone.rotation);
        }
    }
}

/// What the animated skeleton reads of its `hkaSkeleton`.
#[derive(Clone, Default)]
pub struct HkaSkeletonRef {
    /// `+0x10`.
    pub num_bones: usize,
    /// `+0x14`.
    pub reference_pose: Vec<BonePose>,
    /// `+0x20`.
    pub num_float_slots: usize,
}

/// A control an animated skeleton can hold: a default control, or a subclass with one inside it.
pub trait HkaControl {
    fn default_control(&self) -> &HkaDefaultAnimationControl;
    fn default_control_mut(&mut self) -> &mut HkaDefaultAnimationControl;
}

impl HkaControl for HkaDefaultAnimationControl {
    fn default_control(&self) -> &HkaDefaultAnimationControl {
        self
    }

    fn default_control_mut(&mut self) -> &mut HkaDefaultAnimationControl {
        self
    }
}

/// `hkaAnimatedSkeleton`: the controls whose weighted samples make one pose of a skeleton. It owns its
/// controls here; the exe holds a counted reference to each.
#[derive(Clone)]
pub struct HkaAnimatedSkeleton<C: HkaControl = HkaDefaultAnimationControl> {
    /// `+0x06`.
    pub reference_count: i16,
    /// The id the skeleton registers on its controls (the exe's: its own `+0x08`).
    pub listener_id: u32,
    /// `+0x10`: in the exe's order, each with the caller's id for it.
    pub controls: Vec<(u32, C)>,
    /// `+0x1C`.
    pub skeleton: Arc<HkaSkeletonRef>,
    /// `+0x20`: a bone whose weights add up to no more than this is filled in from the reference pose.
    pub reference_pose_weight_threshold: f32,
}

impl HkaAnimatedSkeleton {
    /// `0x884190`. The game's own builder `0x67B320` then sets the threshold to 0.
    pub fn new(skeleton: Arc<HkaSkeletonRef>, listener_id: u32) -> Self {
        HkaAnimatedSkeleton {
            reference_count: 1,
            listener_id,
            controls: Vec::new(),
            skeleton,
            reference_pose_weight_threshold: REFERENCE_POSE_WEIGHT_THRESHOLD,
        }
    }

    /// `0x8836F0` (vtable slot 3): update every control by `dt`, in order. The exe calls each control's own
    /// update (vtable `+0x0C`); [`GameAnimationController::step`] does that for the game's controls.
    pub fn step_delta_time(&mut self, dt: f32, on_event: &mut dyn FnMut(u32, HkaControlEvent)) {
        for (_, control) in &mut self.controls {
            control.update(dt, on_event);
        }
    }
}

impl<C: HkaControl> HkaAnimatedSkeleton<C> {
    /// `0x884130`: take a reference to `control`, append it and listen to it.
    pub fn add_animation_control(&mut self, id: u32, mut control: C) {
        let base = &mut control.default_control_mut().base;
        base.add_reference();
        base.add_listener(self.listener_id);
        self.controls.push((id, control));
    }

    /// Take control `id` out of the list, the last one moving into its place, and stop listening to it.
    fn detach(&mut self, id: u32) -> Option<C> {
        let i = self.controls.iter().position(|(c, _)| *c == id)?;
        let (_, mut control) = self.controls.swap_remove(i);
        control.default_control_mut().base.remove_listener(self.listener_id);
        Some(control)
    }

    /// `0x883D00`: detach control `id` and release the reference. The flag says the release was the last one.
    pub fn remove_animation_control(&mut self, id: u32) -> Option<(C, bool)> {
        let mut control = self.detach(id)?;
        let last = control.default_control_mut().base.remove_reference();
        Some((control, last))
    }

    /// `0x883D80` (listener slot 0 of vtable `0xB11FA4`): a control that is going away is detached, with no
    /// reference released.
    pub fn control_deleted(&mut self, id: u32) -> Option<C> {
        self.detach(id)
    }

    /// The body of the destructor `0x8841D0`: stop listening to every control and release each, in order.
    /// The flags say which releases were the last.
    pub fn release_controls(&mut self) -> Vec<(u32, C, bool)> {
        std::mem::take(&mut self.controls)
            .into_iter()
            .map(|(id, mut control)| {
                let base = &mut control.default_control_mut().base;
                base.remove_listener(self.listener_id);
                let last = base.remove_reference();
                (id, control, last)
            })
            .collect()
    }

    /// `0x885C20` (vtable slot 4): sample and combine every track into the skeleton's own count of bones and
    /// float slots at the start of `pose` and `floats`.
    pub fn sample_and_combine_animations(&self, pose: &mut [BonePose], floats: &mut [f32]) -> Result<(), String> {
        let (bones, slots) = (self.skeleton.num_bones, self.skeleton.num_float_slots);
        let (given_bones, given_slots) = (pose.len(), floats.len());
        let (Some(pose), Some(floats)) = (pose.get_mut(..bones), floats.get_mut(..slots)) else {
            return Err(format!("0x885c20: {given_bones} bones and {given_slots} float slots for a skeleton of {bones} and {slots}"));
        };
        self.sample_and_combine(pose, floats, false)
    }

    /// `0x885C50` (vtable slot 5): the same into the first `pose.len()` bones and `floats.len()` slots,
    /// sampling each animation only up to its last track that blends into them.
    pub fn sample_and_combine_partial_animations(&self, pose: &mut [BonePose], floats: &mut [f32]) -> Result<(), String> {
        self.sample_and_combine(pose, floats, true)
    }

    /// `0x8853D0`: blend the controls of hint 0 by weight, fill what stays under the threshold from the
    /// reference pose, normalise, then apply the controls of hint 1 on top. A control counts when its weight
    /// times its motion track weight is not below `FLT_EPSILON`; its samples are blended by its weight.
    fn sample_and_combine(&self, pose: &mut [BonePose], floats: &mut [f32], partial: bool) -> Result<(), String> {
        let (bones, slots) = (pose.len(), floats.len());
        let count = |n: usize| i32::try_from(n).map_err(|_| format!("0x8853d0: a count of {n}"));
        let (num_bones, num_slots) = (count(bones)?, count(slots)?);
        pose.fill(ZERO_POSE);
        floats.fill(0.0);
        let mut bone_weights = vec![0.0f32; bones];
        let mut slot_weights = vec![0.0f32; slots];

        for hint in 0..2i8 {
            for (id, control) in &self.controls {
                let base = &control.default_control().base;
                let importance = st(ld(base.motion_track_weight) * ld(base.weight));
                if importance < FLT_EPSILON {
                    continue;
                }
                let Some(binding) = &base.binding else { continue };
                if binding.blend_hint != hint {
                    continue;
                }
                let animation = &*binding.animation;
                let (tracks, float_tracks) = (animation.num_transform_tracks(), animation.num_float_tracks());
                let map = binding.transform_track_to_bone.as_deref();
                let float_map = binding.float_track_to_slot.as_deref();
                if base.transform_track_weights.len() < tracks
                    || base.float_track_weights.len() < float_tracks
                    || map.is_some_and(|m| m.len() < tracks)
                    || float_map.is_some_and(|m| m.len() < float_tracks)
                {
                    return Err(format!("0x8853d0: control {id}'s weights or maps are shorter than its animation's tracks"));
                }
                let mut transforms = vec![ZERO_POSE; tracks];
                let mut sampled = vec![0.0f32; float_tracks];
                let max_track = max_blended_track(map, Some(&base.transform_track_weights), num_bones, count(tracks)?);
                let max_float = max_blended_track(float_map, Some(&base.float_track_weights), num_slots, count(float_tracks)?);
                if partial {
                    animation.sample_partial_tracks(base.local_time, (max_track + 1) as usize, &mut transforms, (max_float + 1) as usize, &mut sampled);
                } else {
                    animation.sample_tracks(base.local_time, &mut transforms, &mut sampled);
                }

                let params = HkaTrackBlend { max_track, num_slots: num_bones, weight: base.weight, track_weights: Some(&base.transform_track_weights), track_to_slot: map };
                if hint == 0 {
                    blend_transform_tracks(&params, &transforms, pose, Some(&mut bone_weights));
                } else {
                    let Some(map) = map else {
                        return Err(format!("0x8853d0: additive control {id} has no track map, which 0x8876e0 reads at 0x88770e"));
                    };
                    add_transform_tracks(&params, map, &transforms, pose);
                }
                let params = HkaTrackBlend { max_track: max_float, num_slots, weight: base.weight, track_weights: Some(&base.float_track_weights), track_to_slot: float_map };
                blend_float_tracks(&params, &sampled, floats, Some(&mut slot_weights));
            }
            if hint == 0 {
                self.fill_from_reference(pose, &mut bone_weights)?;
                normalize_blended_pose(pose, &bone_weights);
                for (value, &weight) in floats.iter_mut().zip(&slot_weights) {
                    let divisor = if 0.0 < weight { weight } else { 1.0 };
                    *value = st(ld(*value) / ld(divisor));
                }
            }
        }
        Ok(())
    }

    /// `0x885882..0x8859C0`: with a threshold above 0, each bone whose weight does not pass it gets the
    /// reference pose for the rest, and the threshold as its weight.
    fn fill_from_reference(&self, pose: &mut [BonePose], weights: &mut [f32]) -> Result<(), String> {
        let threshold = self.reference_pose_weight_threshold;
        // Unordered (a NaN) fills nothing.
        if threshold.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
            return Ok(());
        }
        let Some(reference) = self.skeleton.reference_pose.get(..pose.len()) else {
            return Err(format!("0x8853d0: a reference pose of {} bones for {}", self.skeleton.reference_pose.len(), pose.len()));
        };
        for ((bone, weight), r) in pose.iter_mut().zip(weights).zip(reference) {
            if !matches!((*weight).partial_cmp(&threshold), Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)) {
                continue;
            }
            let rest = st(ld(threshold) - ld(*weight));
            for lane in 0..4 {
                bone.translation[lane] = accumulate(r.translation[lane], rest, bone.translation[lane]);
                bone.scale[lane] = accumulate(r.scale[lane], rest, bone.scale[lane]);
            }
            let (q, b) = (r.rotation.map(ld), bone.rotation.map(ld));
            let dot = st(q[1] * b[1] + b[0] * q[0] + q[2] * b[2] + q[3] * b[3]);
            let signed = if dot < 0.0 { -rest } else { rest };
            for lane in 0..4 {
                bone.rotation[lane] = accumulate(r.rotation[lane], signed, bone.rotation[lane]);
            }
            *weight = st(ld(rest) + ld(*weight));
        }
        Ok(())
    }

    /// `0x885C80` (vtable slot 6): one bone. `combine` is `0x884270`, which is not ported: it is handed the
    /// bone indices, their outputs, the float slot indices and theirs.
    pub fn sample_individual_bone<I>(&self, out: &mut BonePose, bone: I, combine: impl FnOnce(&[I], &mut [BonePose], &[I], &mut [f32])) {
        combine(&[bone], std::slice::from_mut(out), &[], &mut []);
    }

    /// `0x885CA0` (vtable slot 7): one float slot, through `0x884270` as [`Self::sample_individual_bone`].
    pub fn sample_individual_float_slot<I>(&self, out: &mut f32, slot: I, combine: impl FnOnce(&[I], &mut [BonePose], &[I], &mut [f32])) {
        combine(&[], &mut [], &[slot], std::slice::from_mut(out));
    }

    /// `0x885CC0` (vtable slot 8): the listed bones, through `0x884270`.
    pub fn sample_individual_bones<I>(&self, out: &mut [BonePose], bones: &[I], combine: impl FnOnce(&[I], &mut [BonePose], &[I], &mut [f32])) {
        combine(bones, out, &[], &mut []);
    }

    /// `0x885CF0` (vtable slot 9): the listed float slots, through `0x884270`.
    pub fn sample_individual_float_slots<I>(&self, out: &mut [f32], slots: &[I], combine: impl FnOnce(&[I], &mut [BonePose], &[I], &mut [f32])) {
        combine(&[], &mut [], slots, out);
    }
}
