//! The civilian stance-locomotion node `CivLandMovement` (`0xBD2ED0`, `0x344` bytes): the graph
//! `S0..S3 -> Blend "LooseMovementNodes" -> GlobalSRT Fixup -> Foot Placement -> Result` and the node's own
//! per-frame logic (`blend_graph.md` §1 of the NPC-actors notes,
//! <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/blend_graph.md>).
//!
//! Ported from the exe's bytes: constructor `0x738A60`, Init `0x738E00` (`tests/civ_init_gates.rs`), Update `0x739630`, lean `0x7392E0`, speed band `0x739C00`,
//! enter-move `0x739C40`, move update `0x739D50`, leave-move `0x73A000`, leave-idle `0x73A080`. Gated by
//! `tests/civ_gates.rs` against `0x739630` run in the notes emulator over the four live civilians of the
//! mid-mission capture (`gates/a1b_civ_update_emu.py`); Evaluate `0x738A10` by `tests/civ_evaluate_gates.rs` against the exe's
//! bytes on the same four civilians (`gates/a4_civ_evaluate_emu.py`).
//!
//! Arithmetic is the exe's: scalar `f32` SSE in its order of operations; the CRT calls are `floor`
//! (`0x407840`, via `0xA73A62`), `sqrt` (`0x401740`: `fld; fsqrt`), `fabs` (`0x401750`) and
//! `__libm_sse2_atan2` (`0xA74B6C`); the x87 parts run at 53-bit precision (control word `0x027F`), evaluated
//! in `f64`. The sampler Advance, the fades and the Blend update are [`crate::graph`]'s.

use std::rc::Rc;

use crate::foot_placement::{EntityTransform, FootPlacement};
use crate::graph::{
    AnimAsset, Blend, BonePose, BoneTable, ClipEventQueue, ClipLookup, GlobalSrt, PoseRef, Sampler, SamplerReference, ADVANCE_EVENTS,
    ADVANCE_LOOP, TRACK_FADING_IN,
};

pub(crate) const NEG_ZERO: f32 = -0.0;
pub(crate) const PI: f32 = f32::from_bits(0x4049_0FDB);
/// `[0x17D40B8]`: `1 / 2π` as a float.
const INV_TWO_PI: f32 = f32::from_bits(0x3E22_F983);
/// `[0xDFCB90]`: `2π` as a float.
const TWO_PI: f32 = f32::from_bits(0x40C9_0FDB);
/// `[0xBA9050]`: the squared-speed threshold of the mode switch.
pub(crate) const MOVING_SPEED_SQ: f32 = f32::from_bits(0x3C23_D70B);
/// `[0xB977F8]`.
pub(crate) const EPSILON: f32 = f32::from_bits(0x38D1_B717);
/// `[0xDFC128] * [0xBEB2C0]`: the heading's turn limit, radians per second (`0.0174533 * 720`).
pub(crate) const TURN_LIMIT: f32 = f32::from_bits(0x3C8E_FA35) * f32::from_bits(0x4434_0000);
/// `[0xBEAC00]`: the fade rate of the stance tracks.
pub(crate) const FADE_RATE: f32 = f32::from_bits(0x4055_5555);
/// `[0xB9B688]`: the fade time of a band change, seconds.
pub(crate) const BAND_FADE: f32 = f32::from_bits(0x3E99_999A);
/// `[0xBEAAB8]`: the root bone's Y offset.
pub(crate) const ROOT_OFFSET: f32 = -0.06;
const LEAN_MIN_SPEED: f32 = 1.5;
const LEAN_MIN_RATE: f32 = f32::from_bits(0x3DCC_CCCD);
const LEAN_HOLD: f32 = 0.25;
const LEAN_APPROACH_STILL: f32 = 2.0;
const LEAN_APPROACH_TURN: f32 = 4.0;
const LEAN_MAX: f32 = f32::from_bits(0x3D56_7750);
const DIR_MIN_SQ: f32 = 0.01;
/// The event `0x73A0C0` posts to the human state machine when the node leaves the stationary mode.
pub const EVENT_LEAVE_IDLE: u32 = 0xAADA_50DB;

/// `__libm_sse2_atan2(y, x)` of the exe's `cvtss2sd` / `cvtps2pd` operands, rounded to a float.
fn atan2(y: f32, x: f32) -> f32 {
    f64::from(y).atan2(f64::from(x)) as f32
}

/// The exe's guarded form: 0 when both arguments compare equal to zero (the `ucomiss` pairs at
/// `0x739660`, `0x739750`, `0x73936E`), else `atan2`.
pub(crate) fn atan2_zero_guard(y: f32, x: f32) -> f32 {
    if x == 0.0 && y == 0.0 {
        0.0
    } else {
        atan2(y, x)
    }
}

/// `x - floor((x + π) * (1/2π)) * 2π`: the x87 tail `fmul [2π]; fsubr x` at 53 bits, stored as a float.
pub(crate) fn wrap(x: f32) -> f32 {
    wrap64(x) as f32
}

/// [`wrap`] before its store: the x87 result in `st0` (`0x822CB0` returns it there).
pub(crate) fn wrap64(x: f32) -> f64 {
    let t = (x + PI) * INV_TWO_PI;
    f64::from(x) - f64::from(t).floor() * f64::from(TWO_PI)
}

/// `0x739C00`: 0 below the first threshold, 1 below the second, else 2.
fn speed_band(thresholds: [f32; 2], speed: f32) -> i32 {
    if thresholds[0] > speed {
        0
    } else if thresholds[1] > speed {
        1
    } else {
        2
    }
}

/// What the node reads from the engine each frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CivFrame {
    /// The entity's RTHuman record `+0` and `+8` (`0x739641`).
    pub facing: [f32; 2],
    /// The physics actor's vtable `+0x4C` vector (`0x7396E8`).
    pub actor_velocity: [f32; 3],
    /// The actor's `+0x3EC` words.
    pub surface_velocity: [f32; 3],
    /// The actor's heading words `+0x160`, `+0x164`, `+0x168`.
    pub heading: [f32; 3],
    /// The entity holds the foot-placement bit this frame (the `BoneControllerRuntime` record's flags byte `& 4`).
    pub foot_selected: bool,
    /// `FUN_00665AF0` of the entity.
    pub transform: EntityTransform,
}

/// One post to the human state machine (`FUN_00423D10`): `{guid, event, argument}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StateEvent {
    pub guid: u32,
    pub event: u32,
    pub argument: u32,
}

/// The node: the four samplers `S0` run, `S1` jog, `S2` walk, `S3` idle, the blend over them (tracks `T0..T3`
/// in slots 0..3), the root fixup, the foot placement, and the node's own fields.
#[derive(Clone, Debug, PartialEq)]
pub struct CivLandMovement {
    /// `+0x2C`: the entity guid.
    pub guid: u32,
    /// `+0x30`: 0 moving, 2 stationary.
    pub mode: i32,
    /// `+0x34`: the speed band of the moving mode.
    pub band: i32,
    /// `+0x38 +0x88 +0xD8 +0x128`.
    pub samplers: [Sampler; 4],
    /// `+0x178`.
    pub blend: Blend,
    /// `+0x1FC`.
    pub global_srt: GlobalSrt,
    /// `+0x25C`.
    pub foot: FootPlacement,
    /// `+0x2FC`: the heading the node turns toward the move direction.
    pub heading: f32,
    /// `+0x300`: the move velocity.
    pub velocity: [f32; 3],
    /// `+0x30C`: the previous move direction.
    pub direction: [f32; 3],
    /// `+0x318`: the move heading relative to the facing.
    pub relative_heading: f32,
    /// `+0x31C`.
    pub move_heading: f32,
    /// `+0x320`, `+0x324`: the walk / jog and jog / run speed thresholds.
    pub thresholds: [f32; 2],
    /// `+0x328`: the phase shared by the three moving clips.
    pub phase: f32,
    /// `+0x32C`: the lean angle written to the root fixup.
    pub lean: f32,
    /// `+0x330`: the eased lean state in `[-1, 1]`.
    pub lean_state: f32,
    /// `+0x334`: the turn direction the hold timer counts.
    pub lean_target: f32,
    /// `+0x338`: how long the turn has held.
    pub lean_hold: f32,
    /// `+0x33C`.
    pub initial_heading: f32,
    /// `+0x340`: every sampler binding of Init found a clip other than the "no clip" one.
    pub bound: bool,
}

/// The facts Init `0x738E00` reads from the engine.
#[derive(Clone, Debug, PartialEq)]
pub struct CivInit<'a> {
    /// The entity guid (`+0x2C`; the owner of the samplers and the key of the foot placement).
    pub guid: u32,
    /// The skeleton's bone table (`GlobalSRT` and the leg chains).
    pub bones: &'a BoneTable,
    /// The four AnimationLookup handles the dispatcher passes (`0x689C83`): run, jog, walk and idle.
    pub handles: [u32; 4],
    /// `0x743CD0` for each handle, in that order (the picks draw the game's LCG in turn).
    pub lookups: [ClipLookup; 4],
    /// The entity's `_HumanPhysics` record (`0x5857E0` on `0x17BC228`) `+0x20`, `+0x24`, `+0x28`: the upright walk, jog and run speeds.
    pub speeds: [f32; 3],
    /// `FUN_00665AF0` of the entity.
    pub transform: EntityTransform,
}

/// `0x739030..0x7390FE` and `0x7390B1..0x739105`: the two vectors the orientation quaternion `q` gives,
/// `(y*(w*s) + x*(z*s), y*(z*s) - x*(w*s), (w*(w*s) + z*(z*s)) - 1)` with `s = 2 / |q|^2`, in the exe's order.
pub(crate) fn orientation_axis(q: [f32; 4]) -> [f32; 3] {
    let [x, y, z, w] = q;
    let n = ((x * x + y * y) + z * z) + w * w;
    let s = 2.0f32 / n;
    let zs = z * s;
    let ws = w * s;
    [y * ws + x * zs, y * zs - x * ws, (w * ws + z * zs) - 1.0]
}

/// `0x823BC0`: the heading of the orientation, `atan2(x*(z*s) + y*(w*s), (z*(z*s) + w*(w*s)) - 1)`, 0 when both are zero
/// (`[0x1176710]` and `[0x1176714]` hold zero in the exe's data).
pub(crate) fn orientation_heading(q: [f32; 4]) -> f32 {
    let [x, y, z, w] = q;
    let n = ((x * x + y * y) + z * z) + w * w;
    let s = 2.0f32 / n;
    let zs = z * s;
    let ws = w * s;
    let p = x * zs + y * ws;
    let c = (z * zs + w * ws) - 1.0;
    atan2_zero_guard(p, c)
}

impl CivLandMovement {
    /// `0x7391D0` (the node's destructor, vtable `0xBD2ED0`): each sampler gives back its hold on its clip asset
    /// ([`Sampler::destruct`], `0x745800`), `+0x128, +0xD8, +0x88, +0x38` (the array reversed). The rest of the teardown (the
    /// embedded nodes' links `0x736950`, the blend's track array `0x407a20`, Foot Placement `0x744F40`) is the memory the
    /// node's Rust fields free.
    pub fn destruct<R: FnMut(u32, usize)>(&mut self, mut release: R) {
        for sampler in self.samplers.iter_mut().rev() {
            sampler.destruct(&mut release);
        }
    }

    /// The constructor `0x738A60(owner)` on zeroed node memory: four samplers, a four-track blend with every track
    /// allocated at weight 1.0 (`0x7385A0`) and track `Ti` fed by sampler `Si` (the connects `0x7369E0` into the
    /// tracks `+0x1EC..+0x1F8`; a track's source here is its sampler's index), the root fixup and the foot placement in
    /// their constructed state.
    pub fn new(owner: u32) -> Result<CivLandMovement, String> {
        let mut blend = Blend::new(4, owner);
        for i in 0..4u32 {
            let slot = blend.add_track(1.0)?;
            blend.slots_mut()[slot].source = Some(i);
        }
        Ok(CivLandMovement {
            guid: 0,
            mode: 0,
            band: 0,
            samplers: [Sampler::new(), Sampler::new(), Sampler::new(), Sampler::new()],
            blend,
            global_srt: GlobalSrt::new(0),
            foot: FootPlacement::constructed(),
            heading: 0.0,
            velocity: [0.0; 3],
            direction: [0.0; 3],
            relative_heading: 0.0,
            move_heading: 0.0,
            thresholds: [0.0; 2],
            phase: 0.0,
            lean: 0.0,
            lean_state: 0.0,
            lean_target: 0.0,
            lean_hold: 0.0,
            initial_heading: 0.0,
            bound: false,
        })
    }

    /// `0x738E00`: bind the four samplers, resolve the root and leg bones, put the node in the stationary mode with the
    /// orientation's axes and heading, set the speed thresholds from the entity's walk, jog and run speeds, and fade the
    /// moving tracks out and the idle track in. `find` is `FUN_00874150`, the resource find.
    pub fn init<F>(&mut self, input: &CivInit, mut find: F)
    where
        F: FnMut(u32) -> Option<AnimAsset>,
    {
        self.guid = input.guid;
        self.heading = 0.0;
        self.phase = 0.0;
        self.lean = 0.0;
        self.lean_state = 0.0;
        self.lean_target = 0.0;
        self.lean_hold = 0.0;
        self.bound = true;
        for i in 0..4 {
            let ok = self.samplers[i].bind(input.guid, input.handles[i], &input.lookups[i], &mut find);
            self.bound &= ok;
        }
        self.global_srt.init(input.bones);
        self.foot.init(input.bones, input.guid);
        for slot in 0..3 {
            let t = &mut self.blend.slots_mut()[slot];
            t.flags &= !TRACK_FADING_IN;
            t.rate = 0.0;
            t.progress = 1.0;
            t.eased = 0.0;
        }
        let q = input.transform.orientation;
        self.mode = 2;
        self.velocity = orientation_axis(q);
        self.direction = orientation_axis(q);
        let heading = orientation_heading(q);
        self.move_heading = heading;
        self.initial_heading = heading;
        self.relative_heading = 0.0;
        let [walk, jog, run] = input.speeds;
        self.thresholds = [(walk + jog) * 0.5, (run + jog) * 0.5];
        self.leave_move();
        self.blend.slots_mut()[3].start_fade_in(FADE_RATE);
    }

    /// The track of a speed band (`0x739C99`, `0x739DC3`): band 0 walks on `T2`, band 1 jogs on `T1`, band 2
    /// runs on `T0`.
    fn band_slot(band: i32) -> Option<usize> {
        match band {
            0 => Some(2),
            1 => Some(1),
            2 => Some(0),
            _ => None,
        }
    }

    /// `0x739C00` through the node's thresholds.
    pub fn speed_band(&self, speed: f32) -> i32 {
        speed_band(self.thresholds, speed)
    }

    /// `0x739630`: the node's per-frame update. Events posted to the state machine are appended to `events`.
    pub fn update(&mut self, dt: f32, frame: &CivFrame, queue: &mut ClipEventQueue, events: &mut Vec<StateEvent>) -> Result<(), String> {
        // facing angle F from the RTHuman record (0x739641..0x739698)
        let fy = NEG_ZERO - frame.facing[0];
        let facing = NEG_ZERO - atan2_zero_guard(fy, frame.facing[1]);

        // the actor's displacement since the surface moved (0x7396C4..0x739721)
        let dx = frame.actor_velocity[0] - frame.surface_velocity[0];
        let dz = frame.actor_velocity[2] - frame.surface_velocity[2];
        let d2 = dz * dz + dx * dx;
        let mut vdir = [frame.heading[0], 0.0, frame.heading[2]];

        // the heading the node turns toward (0x73972D..0x739785): the displacement's heading, or the facing
        let target = if EPSILON > d2 { facing } else { NEG_ZERO - atan2_zero_guard(NEG_ZERO - dx, dz) };
        let diff = target - self.heading;
        let w = wrap(diff);
        let hi = TURN_LIMIT * dt;
        let lo = NEG_ZERO - hi;
        let step = if lo > w {
            lo
        } else if w > hi {
            hi
        } else {
            w
        };
        self.heading = wrap(self.heading + step);

        // the move direction (0x739881..0x739943)
        let v2 = vdir[0] * vdir[0] + vdir[2] * vdir[2];
        if DIR_MIN_SQ > v2 {
            vdir = [self.direction[0], 0.0, self.direction[2]];
        }
        let speed = (f64::from(d2).sqrt()) as f32;
        let len = (f64::from(vdir[2] * vdir[2] + vdir[0] * vdir[0]).sqrt()) as f32;
        let velocity = if len == 0.0 {
            [0.0, 0.0, 0.0]
        } else {
            let inv = 1.0 / len;
            [inv * vdir[0] * speed, inv * 0.0 * speed, vdir[2] * inv * speed]
        };
        self.lean_update(speed, &vdir, dt);
        self.global_srt.lean = self.lean;

        // the mode (0x73998D..0x739B10)
        let new_mode;
        let speed_sq = velocity[2] * velocity[2] + velocity[0] * velocity[0];
        if speed_sq > MOVING_SPEED_SQ {
            self.move_heading = NEG_ZERO - atan2_zero_guard(NEG_ZERO - velocity[0], velocity[2]);
            self.relative_heading = wrap(self.move_heading - facing);
            self.velocity = velocity;
            new_mode = 0;
        } else {
            new_mode = 2;
            if self.mode != 2 {
                self.move_heading = NEG_ZERO - atan2_zero_guard(NEG_ZERO - self.velocity[0], self.velocity[2]);
            }
            self.relative_heading = wrap(self.move_heading - facing);
        }
        if self.mode != new_mode {
            match self.mode {
                0 => self.leave_move(),
                2 => self.leave_idle(events),
                _ => {}
            }
            self.mode = new_mode;
            if new_mode == 0 {
                self.enter_move()?;
            } else {
                self.blend.slots_mut()[3].start_fade_in(FADE_RATE);
            }
        }
        self.direction = [vdir[0], 0.0, vdir[2]];
        match self.mode {
            0 => self.move_update(dt, queue)?,
            2 => self.samplers[3].advance(dt, ADVANCE_LOOP | ADVANCE_EVENTS, self.guid, queue)?,
            _ => {}
        }
        self.global_srt.y_offset = ROOT_OFFSET;

        // Result.Update: the inner graph, children first (0x739BDC..0x739BF2)
        self.blend.update(dt);
        self.foot.update(dt, frame.foot_selected, &frame.transform);
        Ok(())
    }

    /// Evaluate `0x738A10`: the node's pose, pulled through its inner graph once (`blend_graph.md` §0.2, §1.4):
    /// Result `0x738980` hands on the Foot Placement's pose (`0x744560`); its input 0 and its input 1 ("Reference")
    /// are both the GlobalSRT Fixup (`0x744120`), evaluated once; that fixes the root bone of the blend's pose
    /// (`0x736EC0`, the skeleton's reference pose for a bone with no weight); the blend pulls the sampler of each
    /// weighted track (`0x745200`). `sample_tracks(sampler, time)` is Havok `sampleTracks` of that sampler's clip at
    /// its time.
    pub fn evaluate<F>(&mut self, reference: &SamplerReference, mut sample_tracks: F) -> Result<PoseRef, String>
    where
        F: FnMut(usize, f32) -> Result<Vec<BonePose>, String>,
    {
        let samplers = &mut self.samplers;
        let blended = self.blend.evaluate(reference.pose, |source| {
            let i = source as usize;
            let s = samplers.get_mut(i).ok_or_else(|| format!("civ blend track fed by node {source}: the node has four samplers"))?;
            s.evaluate(reference, |t| sample_tracks(i, t))
        })?;
        let fixed = self.global_srt.apply(&blended)?;
        self.foot.evaluate(&fixed, || Ok(Rc::clone(&fixed)))
    }

    /// `0x7392E0`: the lean angle from the move direction's turn rate, with a 0.25 s hold before it eases in.
    fn lean_update(&mut self, speed: f32, vdir: &[f32; 3], dt: f32) {
        let mut lean = Lean { lean: self.lean, state: self.lean_state, target: self.lean_target, hold: self.lean_hold };
        lean.step(speed >= LEAN_MIN_SPEED, [vdir[0], vdir[2]], [self.direction[0], self.direction[2]], dt);
        self.lean = lean.lean;
        self.lean_state = lean.state;
        self.lean_target = lean.target;
        self.lean_hold = lean.hold;
    }

    /// `0x73A000`: T0, T1 and T2 fade out.
    fn leave_move(&mut self) {
        for slot in 0..3 {
            self.blend.slots_mut()[slot].start_fade_out(FADE_RATE);
        }
    }

    /// `0x73A080`: T3 fades out and the human state machine is told.
    fn leave_idle(&mut self, events: &mut Vec<StateEvent>) {
        self.blend.slots_mut()[3].start_fade_out(FADE_RATE);
        events.push(StateEvent { guid: self.guid, event: EVENT_LEAVE_IDLE, argument: 0 });
    }

    /// `0x739C40`: the band of the planar speed fades in and the three moving clips take the shared phase.
    fn enter_move(&mut self) -> Result<(), String> {
        let sq = self.velocity[0] * self.velocity[0] + self.velocity[2] * self.velocity[2];
        let speed = f64::from(sq).sqrt() as f32;
        self.band = self.speed_band(speed);
        if let Some(slot) = Self::band_slot(self.band) {
            self.blend.slots_mut()[slot].start_fade_in(FADE_RATE);
        }
        self.sync_phase(self.phase)
    }


    /// `0x739D50`: change band with 0.3 s fades, advance the band's clip at `speed / root speed`, and
    /// phase-lock the three moving clips to it.
    fn move_update(&mut self, dt: f32, queue: &mut ClipEventQueue) -> Result<(), String> {
        let v = self.velocity;
        let speed = f64::from(v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt() as f32;
        let band = self.speed_band(speed);
        if band != self.band {
            if let Some(slot) = Self::band_slot(self.band) {
                self.blend.slots_mut()[slot].fade_out(BAND_FADE);
            }
            self.band = band;
            if let Some(slot) = Self::band_slot(band) {
                self.blend.slots_mut()[slot].fade_in(BAND_FADE);
            }
        }
        let mut phase = 0.0f32;
        if let Some(slot) = Self::band_slot(self.band) {
            // the sampler of the band: band 0 -> S2, band 1 -> S1, band 2 -> S0
            let default_root = [1.0f32, 2.5, 5.0][self.band as usize];
            let rs = self.samplers[slot].root_speed()?;
            let root = if !(f64::from(EPSILON) > rs) { rs as f32 } else { default_root };
            let step = speed / root * dt;
            self.samplers[slot].advance(step, ADVANCE_LOOP | ADVANCE_EVENTS, self.guid, queue)?;
            let dur = self.samplers[slot].clip.as_ref().ok_or("civ band sampler has no clip")?.duration;
            phase = (self.samplers[slot].local_time() / f64::from(dur)) as f32;
        }
        self.sync_phase(phase)?;
        self.phase = phase;
        Ok(())
    }

    /// `0x739CCC..0x739D4A` and `0x739F6A..0x739FE2`: `S0..S2` set to `duration * phase`.
    fn sync_phase(&mut self, phase: f32) -> Result<(), String> {
        for i in 0..3 {
            let dur = self.samplers[i].clip.as_ref().ok_or_else(|| format!("civ sampler S{i} has no clip"))?.duration;
            self.samplers[i].set_local_time(dur * phase)?;
        }
        Ok(())
    }
}

/// The lean of a stance node: the civilian's `0x7392E0` (`+0x32C..+0x338`) and the soldier's `0x73C850`
/// (`+0x15CC..+0x15D8`) run the same steps on their own four words.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Lean {
    /// The lean angle written to the root fixup.
    pub lean: f32,
    /// The eased lean state in `[-1, 1]`.
    pub state: f32,
    /// The turn direction the hold timer counts.
    pub target: f32,
    /// How long the turn has held.
    pub hold: f32,
}

impl Lean {
    /// One step. `active` is the civilian's `speed >= 1.5` and the soldier's "not aiming and speed >= 1.5" (`0x73C85F`,
    /// `0x73C871`); `dir` and `prev` are the move direction's x and z now and last frame.
    pub(crate) fn step(&mut self, active: bool, dir: [f32; 2], prev: [f32; 2], dt: f32) {
        let mut turning = false;
        let mut target = 0.0f32;
        let mut tail = true;
        if active {
            let a = atan2_zero_guard(NEG_ZERO - dir[0], dir[1]);
            let b = atan2_zero_guard(NEG_ZERO - prev[0], prev[1]);
            let delta = (NEG_ZERO - a) - (NEG_ZERO - b);
            let rate = if dt > 0.0 {
                let t = (delta + PI) * INV_TWO_PI;
                ((f64::from(delta) - f64::from(t).floor() * f64::from(TWO_PI)) / f64::from(dt)) as f32
            } else {
                0.0
            };
            if rate.abs() >= LEAN_MIN_RATE {
                turning = true;
                let sign = if 0.0 > rate { -1.0f32 } else { 1.0f32 };
                let wanted = NEG_ZERO - sign;
                if LEAN_HOLD > self.hold {
                    if self.hold == 0.0 {
                        self.target = wanted;
                    }
                    if wanted != self.target {
                        self.hold = 0.0;
                    } else {
                        self.hold += dt;
                    }
                }
                if self.hold >= LEAN_HOLD && wanted != 0.0 {
                    target = wanted;
                }
            }
        }
        if target == 0.0 {
            // 0x7394A9 / 0x73CA22: nothing to ease toward
            if self.lean == 0.0 {
                if !turning {
                    self.hold = 0.0;
                }
                tail = false;
            }
        }
        if !tail {
            return;
        }
        let approach = if target == 0.0 { LEAN_APPROACH_STILL } else { LEAN_APPROACH_TURN };
        let s = self.state;
        let step = approach * dt;
        let next = if target > s {
            let s2 = s + step;
            if s2 > target {
                target
            } else {
                s2
            }
        } else if s > target {
            let s2 = s - step;
            if target > s2 {
                target
            } else {
                s2
            }
        } else {
            s
        };
        self.state = next;
        let mag = next.abs();
        let sign = if 0.0 > next { -1.0f32 } else { 1.0f32 };
        self.lean = (((mag * -2.0 + 3.0) * sign) * mag) * mag * LEAN_MAX;
    }
}

#[cfg(test)]
mod fn_vectors {
    use super::{speed_band, CivLandMovement, StateEvent, EVENT_LEAVE_IDLE};
    use crate::graph::SamplerClip;
    use mercs2_formats::fn_vectors::{End, Vectors};

    const FN_739C00: &str = include_str!("../tests/fn_vectors/00739c00.vec");

    /// `0x739C00` against the port's `speed_band`: every case's `eax` compared. The thresholds are read from the
    /// node's buffer at `+0x320` and `+0x324` (the spec's `this` argument). Cases reach all three bands and the NaN rows.
    #[test]
    fn fn_00739c00_speed_band() {
        let v = Vectors::parse(FN_739C00).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00739c00"));
        assert_eq!(v.cases.len(), 255, "the spec's cases");
        let mut bands_seen = [false; 3];
        let mut nan_rows = 0;
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let node = &c.inputs[0];
            let th0 = f32::from_bits(u32::from_le_bytes([node[800], node[801], node[802], node[803]]));
            let th1 = f32::from_bits(u32::from_le_bytes([node[804], node[805], node[806], node[807]]));
            let speed = c.input_f32(1);
            if th0.is_nan() || th1.is_nan() || speed.is_nan() {
                nan_rows += 1;
            }
            let rust = speed_band([th0, th1], speed) as u32;
            assert_eq!(rust, c.output_u32(0), "case {}: th0 {th0:?} th1 {th1:?} speed {speed:?}", c.index);
            bands_seen[c.output_u32(0) as usize] = true;
        }
        assert!(bands_seen.iter().all(|&b| b), "every band is reached: {bands_seen:?}");
        assert!(nan_rows > 0, "the NaN rows are in the vectors");
    }

    const FN_73A080: &str = include_str!("../tests/fn_vectors/0073a080.vec");

    fn word_at(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The NaN rules of the vectors (main, 2026-12-21 and 2026-12-22). On a row where a float input is a signalling NaN
    /// both NaN sides are quieted (the processor quiets it at the load); the exe's invalid-operation NaN `0xFFC00000`
    /// against the arm64 port's `0x7FC00000` compares equal. Every other value compares bit for bit.
    fn same_f32_bits(what: &str, exe: u32, port: u32, snan_row: bool) {
        if exe == 0xFFC0_0000 && port == 0x7FC0_0000 {
            return;
        }
        let quiet = |b: u32| if f32::from_bits(b).is_nan() { b | 0x0040_0000 } else { b };
        if snan_row {
            assert_eq!(quiet(exe), quiet(port), "{what} (a signalling-NaN row)");
        } else {
            assert_eq!(exe, port, "{what}");
        }
    }

    /// `0x73A080`: T3 (slot 3) fades out and the state machine is told `{guid, EVENT_LEAVE_IDLE, 0}`. Every case: the port's
    /// `leave_idle` on a node with the spec's guid and T3 gives the exe's T3 progress, rate and flags, and its one event
    /// is the record the exe wrote at `0x12476F0` (count 0 before, 1 after). The exe's queue bookkeeping after the record
    /// (the 16-bit word at `0x12476AC`, the bit counters at `0x12476B0`) is not captured and not compared.
    #[test]
    fn fn_0073a080_leave_idle() {
        let v = Vectors::parse(FN_73A080).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0073a080"));
        assert_eq!(v.cases.len(), 147, "the spec's cases");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let guid = word_at(&c.inputs[0], 44);
            let t3_in = &c.inputs[1];
            let snan_row = [8usize, 12].iter().any(|&off| {
                let b = word_at(t3_in, off);
                (b & 0x7F80_0000) == 0x7F80_0000 && (b & 0x007F_FFFF) != 0 && (b & 0x0040_0000) == 0
            });
            let mut node = CivLandMovement::new(0).expect("a stance node");
            node.guid = guid;
            {
                let t3 = &mut node.blend.slots_mut()[3];
                t3.progress = f32::from_bits(word_at(t3_in, 8));
                t3.rate = f32::from_bits(word_at(t3_in, 12));
                t3.flags = t3_in[30];
            }
            let mut events = Vec::new();
            node.leave_idle(&mut events);
            let t3 = &node.blend.slots_mut()[3];
            let t3_out = &c.outputs[0];
            same_f32_bits("T3 progress", word_at(t3_out, 8), t3.progress.to_bits(), snan_row);
            same_f32_bits("T3 rate", word_at(t3_out, 12), t3.rate.to_bits(), snan_row);
            assert_eq!(t3_out[30], t3.flags, "case {}: T3 flags", c.index);
            // The event record and the count after the post.
            let rec = &c.outputs[1];
            assert_eq!(word_at(&c.outputs[2], 0), 1, "case {}: the count after one post", c.index);
            assert_eq!(events.len(), 1, "case {}: one event", c.index);
            assert_eq!(
                events[0],
                StateEvent { guid: word_at(rec, 0), event: word_at(rec, 4), argument: word_at(rec, 8) },
                "case {}: the posted record",
                c.index
            );
            assert_eq!(events[0].event, EVENT_LEAVE_IDLE, "case {}: the event code", c.index);
        }
    }

    const FN_73A000: &str = include_str!("../tests/fn_vectors/0073a000.vec");

    fn is_snan_bits(b: u32) -> bool {
        (b & 0x7F80_0000) == 0x7F80_0000 && (b & 0x007F_FFFF) != 0 && (b & 0x0040_0000) == 0
    }

    /// `0x73A000`: T0, T1 and T2 (slots 0..2) fade out at FADE_RATE. The port's `leave_move` on a node whose slots 0..2
    /// hold the spec's progress, rate and flags gives the exe's three track buffers after the call, bit for bit: progress,
    /// rate and the flags byte (bit 0x08 cleared). T3 is not touched by either side.
    #[test]
    fn fn_0073a000_leave_move() {
        let v = Vectors::parse(FN_73A000).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0073a000"));
        assert_eq!(v.cases.len(), 221, "the spec's cases");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let mut node = CivLandMovement::new(0).expect("a stance node");
            let mut snan_row = false;
            for slot in 0..3 {
                let t_in = &c.inputs[1 + slot];
                let (p, r) = (word_at(t_in, 8), word_at(t_in, 12));
                snan_row |= is_snan_bits(p) || is_snan_bits(r);
                let t = &mut node.blend.slots_mut()[slot];
                t.progress = f32::from_bits(p);
                t.rate = f32::from_bits(r);
                t.flags = t_in[30];
            }
            node.leave_move();
            for slot in 0..3 {
                let t = &node.blend.slots_mut()[slot];
                let out = &c.outputs[slot];
                same_f32_bits(&format!("case {} T{slot} progress", c.index), word_at(out, 8), t.progress.to_bits(), snan_row);
                same_f32_bits(&format!("case {} T{slot} rate", c.index), word_at(out, 12), t.rate.to_bits(), snan_row);
                assert_eq!(out[30], t.flags, "case {}: T{slot} flags", c.index);
                // The exe writes the track's progress (+8), rate (+0xC) and flags (+0x1E) and nothing else of it.
                let t_in = &c.inputs[1 + slot];
                for (i, (&o, &x)) in out.iter().zip(t_in.iter()).enumerate() {
                    if !(8..16).contains(&i) && i != 30 {
                        assert_eq!(o, x, "case {} T{slot}: byte 0x{i:X} is not written by the exe", c.index);
                    }
                }
            }
        }
    }

    const FN_739C40: &str = include_str!("../tests/fn_vectors/00739c40.vec");

    /// `0x739C40`: the band of the planar speed (the exe's `0x401740` root of `vx*vx + vz*vz`, then `0x739C00`), its track
    /// fades in at FADE_RATE, and the three moving samplers take `duration * phase` through `0x745600` (the vtable slots run
    /// as the exe's own code). Every case: the port's `enter_move` on a node with the spec's velocity, thresholds, phase,
    /// tracks, and samplers (clip duration, rate, time) gives the exe's band (`+0x34`), the three tracks' progress, rate and
    /// flags, and the three samplers' times (`+0x68`, `+0xB8`, `+0x108`); every other byte of the node and of the tracks
    /// is the exe's input.
    #[test]
    fn fn_00739c40_enter_move() {
        let v = Vectors::parse(FN_739C40).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00739c40"));
        assert_eq!(v.cases.len(), 116, "the spec's cases");
        let f = |b: &[u8], off: usize| f32::from_bits(word_at(b, off));
        let mut bands = [0usize; 3];
        let mut fading_in_before = [false, false];
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let node_in = &c.inputs[0];
            let node_out = &c.outputs[0];
            let mut node = CivLandMovement::new(0).expect("a stance node");
            let mut float_words = vec![word_at(node_in, 0x300), word_at(node_in, 0x308), word_at(node_in, 0x320), word_at(node_in, 0x324), word_at(node_in, 0x328)];
            node.velocity = [f(node_in, 0x300), 0.0, f(node_in, 0x308)];
            node.thresholds = [f(node_in, 0x320), f(node_in, 0x324)];
            node.phase = f(node_in, 0x328);
            for i in 0..3 {
                let (rate_at, time_at) = (0x6C + 0x50 * i, 0x68 + 0x50 * i);
                let duration = f(&c.inputs[6 + i], 12);
                float_words.extend([word_at(&c.inputs[6 + i], 12), word_at(node_in, rate_at), word_at(node_in, time_at)]);
                let s = &mut node.samplers[i];
                s.clip = Some(SamplerClip { hash: 0, duration, root_speed: 0.0, events: Vec::new(), track_bones: Vec::new() });
                s.rate = f(node_in, rate_at);
                s.time = f(node_in, time_at);
            }
            // The tracks the exe holds at +0x1EC, +0x1F0, +0x1F4 are T0, T1, T2 (inputs 9, 10, 11).
            for slot in 0..3 {
                let t_in = &c.inputs[9 + slot];
                float_words.extend([word_at(t_in, 8), word_at(t_in, 12)]);
                let t = &mut node.blend.slots_mut()[slot];
                t.progress = f(t_in, 8);
                t.rate = f(t_in, 12);
                t.flags = t_in[30];
            }
            let snan_row = float_words.iter().any(|&b| is_snan_bits(b));
            node.enter_move().expect("the three samplers have clips");
            let band = word_at(node_out, 0x34) as i32;
            assert_eq!(node.band, band, "case {}: the band", c.index);
            bands[band as usize] += 1;
            for i in 0..3 {
                let time_at = 0x68 + 0x50 * i;
                same_f32_bits(&format!("case {} sampler {i} time", c.index), word_at(node_out, time_at), node.samplers[i].time.to_bits(), snan_row);
            }
            for slot in 0..3 {
                let (t_in, t_out) = (&c.inputs[9 + slot], &c.outputs[1 + slot]);
                let t = &node.blend.slots_mut()[slot];
                same_f32_bits(&format!("case {} T{slot} progress", c.index), word_at(t_out, 8), t.progress.to_bits(), snan_row);
                same_f32_bits(&format!("case {} T{slot} rate", c.index), word_at(t_out, 12), t.rate.to_bits(), snan_row);
                assert_eq!(t_out[30], t.flags, "case {}: T{slot} flags", c.index);
                if t_in[30] & 8 == 0 {
                    fading_in_before[0] = true;
                } else {
                    fading_in_before[1] = true;
                }
                for (i, (&o, &x)) in t_out.iter().zip(t_in.iter()).enumerate() {
                    if !(8..16).contains(&i) && i != 30 {
                        assert_eq!(o, x, "case {} T{slot}: byte 0x{i:X} is not written by the exe", c.index);
                    }
                }
            }
            for (i, (&o, &x)) in node_out.iter().zip(node_in.iter()).enumerate() {
                let written = (0x34..0x38).contains(&i) || [0x68, 0xB8, 0x108].iter().any(|&t| (t..t + 4).contains(&i));
                if !written {
                    assert_eq!(o, x, "case {}: node byte 0x{i:X} is not written by the exe", c.index);
                }
            }
        }
        assert!(bands.iter().all(|&n| n > 0), "every band is reached: {bands:?}");
        assert!(fading_in_before.iter().all(|&b| b), "the fading bit is seen clear and set");
    }
}
