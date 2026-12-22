//! The soldier node's per-frame Update `0x73CC40(dt)` (vtable `0xBD2FE0` slot 16, `ret 4`) with every handler it reaches
//! for this class: the mode leaves `0x73E420` / `0x73ED70` / `0x73FE10`, the mode enters `0x73D9A0` / `0x73E6C0` /
//! `0x73EFB0`, the mode updates `0x73DD50` / `0x73E980` / `0x73F290`, the speed band `0x73D940` (vtable `+0x5C`), the lean
//! `0x73C850`, the fidget delays `0x73C760`, the aim entries and leaves `0x740560` / `0x7406F0` / `0x740750` / `0x740800`
//! / `0x7400B0` / `0x7405E0`, the aim pose `0x740130` (its noise `0x85BB40` / `0x85B860` and the aim bit's setter
//! `0x74054E`), the no-aim additive `0x740660`, and the node's own graph update (`0x736B30` / `0x736A80` on the Result:
//! each blend's `0x7386A0` and Foot Placement's `0x744FD0` once; the other sub-nodes' slot 16 is the no-op `0x848E30`).
//! Split from [`crate::soldier`] (the node's build, pool and Init) because the Update and its handlers are ~15 KB of x86
//! of their own.
//!
//! The node's own vtable `+0x58` is `0x848E30` (`ret 4`) for `0xBD2FE0`: the calls with `0xB4DA003B`, `0x5607E14E`,
//! `0x84FFBF2B`, `0x41332AA0` and `0xBCE34AED` do nothing for this class.
//!
//! Each `[esp+X]` of the Update is a slot of its frame (`and esp, -8; sub esp, 0x5C` and three pushes); the pushed float
//! arguments of `0x407840`, `0x401740` and `0x401750` (cdecl) shift the slots by 4 until their `add esp, 4`, and
//! `0x648D80` is `ret 4` (the guid pushed at `0x73CC51` is its argument), so the slot the relation row's hash goes to
//! (`[esp+0x1C]` after the call) is the one `0x73CC5A` zeroed (`[esp+0x20]` with the guid pushed). The slot map and the
//! handlers' reads are in `blend_graph.md` §2.2 of the NPC-actors notes
//! (<https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/blend_graph.md>).
//!
//! Gated by `tests/soldier_update_gates.rs` (gate A12: the exe's `0x73CC40` frame after frame in the notes emulator on the
//! on-foot hero of the clean-load and Mattias captures, sixteen constructed cases, bit for bit).

use crate::civ::{atan2_zero_guard, wrap, wrap64, Lean, StateEvent, BAND_FADE, EPSILON, FADE_RATE, MOVING_SPEED_SQ, NEG_ZERO, PI, ROOT_OFFSET, TURN_LIMIT};
use crate::foot_placement::EntityTransform;
use crate::graph::{ClipEventQueue, Sampler, ADVANCE_EVENTS, ADVANCE_LOOP, NO_CLIP, SAMPLER_WRAPPED};
use crate::soldier::{LandMovement, ENTER_IDLE, HAND_FIXUP, LEAVE_MOVE, SAMPLERS};
use mercs2_core::random::Lcg;
use mercs2_core::RtHuman;

/// `[0xDFC144]`: degrees to radians.
const DEG: f32 = f32::from_bits(0x3C8E_FA35);
/// `[0xB9B700]`: the aim tracks' fade rate, and the aim heading's threshold in degrees.
const AIM_RATE: f32 = 5.0;
/// `[0xB92B58]`: the turn-in-place tracks' fade time.
const TURN_FADE: f32 = f32::from_bits(0x3DCC_CCCD);
/// `[0xDFD62C]`: `-π/4`, the move heading's offset with RTHuman `+0x3E` bit 0 and stance 2.
const AIM_OFFSET: f32 = f32::from_bits(0xBF49_0FDB);
/// `[0xDFD628]`: `3π`, the rate `+0x1580` approaches its target at.
const APPROACH: f32 = f32::from_bits(0x4116_CBE4);
/// `[0xBEA9A8] / [0xD2FA5C]`: 8192 over 2π, the sine table's index per radian (`divss` at `0x73CF6F`).
const SINE_PER_RADIAN: f32 = 8192.0 / f32::from_bits(0x40C9_0FDB);
/// `[0xDFC150]`: π/4, the aim pitch's full sweep.
const QUARTER_PI: f32 = f32::from_bits(0x3F49_0FDB);
/// `[0x17CF618]`, `[0x17CF1FC]`: the aim yaw's sweep range (2.7052603 and -π/2; the exe's `.data` and the captures hold the
/// same words).
const SWEEP_HI: f32 = f32::from_bits(0x402D_22FC);
const SWEEP_LO: f32 = f32::from_bits(0xBFC9_0FDB);
/// `[0x17CF61C]` (π/2) and `[0x17CF608]` (110°): the turn-in-place clips' turns.
const TURN_RIGHT: f32 = f32::from_bits(0x3FC9_0FDB);
const TURN_LEFT: f32 = f32::from_bits(0x3FF5_BE0B);
/// `[0xDFDDD8]`: the no-aim additive's weight.
const NO_AIM_WEIGHT: f32 = f32::from_bits(0x3F33_3333);
/// `[0xBBC7EC]`, `[0xDFDDBC]`, `[0xBEAF2C]`: the turn-in-place rate's factors.
const TURN_QUARTER: f32 = 0.25;
const TURN_BOOST: f32 = f32::from_bits(0x3F8C_CCCD);
const TURN_REL: f32 = f32::from_bits(0xBF4C_CCCD);
/// The event the fidget sends its sampler (`0x736AE0` → the sampler's vtable `+0x44` = `0x7440C0`: a new clip draw).
pub const EVENT_FIDGET: u32 = 0x9E01_097A;
/// The event the stationary mode's leave `0x73FE10` and the aim entry `0x740750` post to the human state machine (`0x423D10`).
pub const EVENT_LEAVE_IDLE: u32 = 0xAADA_50DB;
/// The relation `0xDF9A44` row hashes (`[[row]+0x3C]+8`) that make the Update reset the node (`0x73D65D..0x73D78D`).
pub const RESET_HASHES: [u32; 2] = [0xADCE_D6B8, 0xC959_2BE4];

/// The physics actor the Update reads (the `0x17BF888` record's object, whose vtable `+0xE0` answers 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SoldierActor {
    /// Vtable `+0x4C` (`0x4244A0`): the character proxy's velocity.
    pub velocity: [f32; 3],
    /// `+0x3EC..+0x3F4`: the surface velocity.
    pub surface: [f32; 3],
    /// `+0x160..+0x168`: the heading vector.
    pub heading: [f32; 3],
    /// `+0x184` (compared with 1 at `0x73D13E`).
    pub w184: u32,
}

/// What the Update reads of the world beyond the node and the RTHuman record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SoldierFrame {
    /// The guid's row in the relation `0xDF9A44` (`0x648D80`), its `[[row]+0x3C]+8`; 0 without a row or with a null
    /// pointer on the way (`0x73CC69..0x73CCAB`).
    pub relation_hash: u32,
    /// The physics actor: `None` when the guid has no `0x17BF888` record, its object is null or its vtable `+0xE0` is not 1.
    pub actor: Option<SoldierActor>,
    /// GetTransform `0x665AF0` (`0x73D840`; only the orientation is read, through `0x823BC0`).
    pub transform: EntityTransform,
    /// The entity holds the foot-placement bit this frame (Foot Placement's `0x744FD0`).
    pub foot_selected: bool,
}

/// What one Update did beyond the node, the RTHuman record, the game LCG and the clip-event queue.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SoldierUpdate {
    /// The posts to the human state machine (`0x423D10`), in order.
    pub events: Vec<StateEvent>,
    /// The samplers (by node offset) the fidget sent [`EVENT_FIDGET`] (`0x7440C0`: `0x743E60` draws a clip, `0x745860` sets
    /// it, then SetRate). The draw is not ported: the sampler keeps its clip and rate.
    pub redraws: Vec<u32>,
}

/// `cvttss2si`: truncation, `i32::MIN` outside the range.
fn trunc(x: f32) -> i32 {
    if x.is_finite() && x > -2147483648.0 && x < 2147483648.0 {
        x as i32
    } else {
        i32::MIN
    }
}

/// `0x85B860` (`xmm6` = x, `xmm3` = y): the smoothed lattice noise at (x, y): the centre, its four sides and its four
/// corners, each `1 - ((n(n²·15731 + 789221) - 0x2DF722F3) & 0x7FFFFFFF) / 2³⁰` of `n = i ^ (i << 13)`, `i` the truncation
/// of `y·57 + x` at the cell, weighted 1/4, 1/8 and 1/16 and summed in the exe's order.
fn lattice_noise(x: f32, y: f32) -> f32 {
    const K: f32 = 57.0;
    const S: f32 = f32::from_bits(0x3080_0000);
    fn g(i: i32) -> f32 {
        let n = i ^ i.wrapping_shl(13);
        let v = n.wrapping_mul(n).wrapping_mul(15731).wrapping_add(789_221).wrapping_mul(n).wrapping_sub(0x2DF7_22F3) & 0x7FFF_FFFF;
        1.0 - v as f32 * S
    }
    let a0 = (y - 1.0) * K;
    let xm1 = x - 1.0;
    let ll = trunc(xm1 + a0);
    let a1 = a0 + x;
    let rl = trunc(a1 + 1.0);
    let yk = y * K;
    let b0 = yk + xm1;
    let lu = trunc(b0 + K);
    let c = yk + x;
    let ru = trunc(c + 58.0);
    let l = trunc(b0);
    let r = trunc(c + 1.0);
    let d = trunc(a1);
    let u = trunc(c + K);
    let centre = trunc(c);
    let sides = (((g(u) + g(d)) + g(r)) + g(l)) * 0.125;
    let corners = (((g(ru) + g(lu)) + g(rl)) + g(ll)) * 0.0625;
    (sides + corners) + g(centre) * 0.25
}

/// `0x407840`: the float as a double, floored (the C runtime's `floor` on the widened value, the result in `st0`).
fn floor_wide(a: f32) -> f64 {
    f64::from(a).floor()
}

/// `0x85BB40(a, b)`: [`lattice_noise`] interpolated bilinearly between the four lattice points around (a, b) (`0x407840`
/// floors, stored as floats).
fn noise(a: f32, b: f32) -> f32 {
    let x0 = floor_wide(a) as f32;
    let fa = a - x0;
    let y0 = floor_wide(b) as f32;
    let fb = b - y0;
    let x1 = x0 + 1.0;
    let y1 = y0 + 1.0;
    let row0 = (lattice_noise(x1, y0) * fa + lattice_noise(x0, y0) * (1.0 - fa)) * (1.0 - fb);
    let row1 = (lattice_noise(x1, y1) * fa + lattice_noise(x0, y1) * (1.0 - fa)) * fb;
    row0 + row1
}

/// The heading of a vector's x and z as the exe takes it (`0x823D00` and its inline copies): `-0 - atan2(-0 - x, z)`, 0
/// for a zero vector.
fn heading(x: f32, z: f32) -> f32 {
    NEG_ZERO - atan2_zero_guard(NEG_ZERO - x, z)
}

/// `comiss` against 0 then 1 (`0x7401B6..0x7401C5` and its copies): below 0 is 0, above 1 is 1, anything else (NaN and -0
/// included) is kept, which is what `f32::clamp` does.
fn clamp01(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}

/// The move direction's three tracks of a band in the moving mode (`0x73DA06..0x73DADD`): band 3 shares the run tracks
/// of band 2 but has its own loose track.
const MOVE_BAND_TRACKS: [[u32; 3]; 4] = [[0x388, 0x6F0, 0x9BC], [0x384, 0x6EC, 0x9B8], [0x380, 0x6E8, 0x9B4], [0x380, 0x6E8, 0x9B0]];
/// The backwards mode's two tracks of a band (`0x73E71F..0x73E777`).
const BACK_BAND_TRACKS: [[u32; 2]; 4] = [[0x394, 0x6FC], [0x390, 0x6F8], [0x38C, 0x6F4], [0x38C, 0x6F4]];
/// The aim tracks both moving modes fade in at [`FADE_RATE`] (`0x73DAE8..0x73DBCA`, `0x73E77C..0x73E882`).
const MOVE_AIM_TRACKS: [u32; 6] = [0xB80, 0xD44, 0xF08, 0xB8C, 0xD50, 0xF14];
/// `0x73ED70`: the backwards mode's leave.
const LEAVE_BACK: [u32; 13] = [0x38C, 0x390, 0x394, 0x6F4, 0x6F8, 0x6FC, 0xB80, 0xD44, 0xF08, 0xB8C, 0xD50, 0xF14, 0x1198];
/// `0x73FE10`: the stationary mode's leave.
const LEAVE_IDLE: [u32; 16] = [0x398, 0x39C, 0x3A0, 0x700, 0x704, 0x708, 0x9C0, 0x9C4, 0x9C8, 0xB84, 0xB88, 0xD48, 0xD4C, 0xF0C, 0xF10, 0x1198];
/// The moving mode's phase-locked samplers (`0x73DBCD..0x73DCFD`, `0x73E288..0x73E3AA`).
const MOVE_SAMPLERS: [u32; 7] = [0x3C, 0x8C, 0xDC, 0x70C, 0x75C, 0x7AC, 0x7FC];
/// The backwards mode's phase-locked samplers at its entry (`0x73E885..0x73E964`) and per frame (`0x73EC00..0x73ECAA`).
const BACK_ENTER_SAMPLERS: [u32; 5] = [0x12C, 0x17C, 0x1CC, 0x70C, 0x75C];
const BACK_SAMPLERS: [u32; 4] = [0x12C, 0x17C, 0x1CC, 0x75C];
/// The samplers the reset (`0x73D673..0x73D768`) sets to time 0.
const RESET_SAMPLERS: [u32; 11] = [0x3C, 0x8C, 0xDC, 0x70C, 0x75C, 0x7AC, 0x7FC, 0x21C, 0x84C, 0x26C, 0x2BC];

impl LandMovement {
    fn sampler_at(&mut self, offset: u32) -> Result<&mut Sampler, String> {
        let i = SAMPLERS.iter().position(|&s| s == offset).ok_or_else(|| format!("soldier node has no sampler at +0x{offset:X}"))?;
        Ok(&mut self.samplers[i])
    }

    /// `[[sampler+0x28]+0x1C]+0xC`: the clip's duration; an error without a clip (the exe reads through a null pointer).
    fn clip_duration(&mut self, offset: u32, at: u32) -> Result<f32, String> {
        let guid = self.guid;
        let s = self.sampler_at(offset)?;
        s.clip
            .as_ref()
            .map(|c| c.duration)
            .ok_or_else(|| format!("0x{at:X}: soldier 0x{guid:08X}'s sampler +0x{offset:X} has no clip; the exe reads its duration through a null pointer"))
    }

    /// Vtable `+0x34` (`0x745600`) with `duration * phase`.
    fn set_phase(&mut self, offset: u32, phase: f32, at: u32) -> Result<(), String> {
        let d = self.clip_duration(offset, at)?;
        self.sampler_at(offset)?.set_local_time(d * phase)
    }

    fn fade_in(&mut self, word: u32, duration: f32) -> Result<(), String> {
        self.track(word)?.fade_in(duration);
        Ok(())
    }

    fn fade_out(&mut self, word: u32, duration: f32) -> Result<(), String> {
        self.track(word)?.fade_out(duration);
        Ok(())
    }

    fn start_in(&mut self, word: u32, rate: f32) -> Result<(), String> {
        self.track(word)?.start_fade_in(rate);
        Ok(())
    }

    fn start_out(&mut self, word: u32, rate: f32) -> Result<(), String> {
        self.track(word)?.start_fade_out(rate);
        Ok(())
    }

    /// Vtable `+0x5C` = `0x73D940(speed, crouched)`: the speed band. Upright: 0 below `+0x15AC`, 1 below `+0x15B0`, 2 below
    /// `+0x15B4`, else 3; crouched (RTHuman `+0x3C` bit 10, `0x73D9DD`): 0 below `+0x15B8`, else 1.
    fn speed_band(&self, speed: f32, crouched: bool) -> i32 {
        // The crouched class's slot `+0x5C` is `0x63FEA0`: `xor eax, eax; ret 8`.
        if self.class == crate::soldier::SoldierClass::Crouched {
            return 0;
        }
        if crouched {
            return if self.field(0x15B8) > speed { 0 } else { 1 };
        }
        if self.field(0x15AC) > speed {
            0
        } else if self.field(0x15B0) > speed {
            1
        } else if self.field(0x15B4) > speed {
            2
        } else {
            3
        }
    }

    /// Update `0x73CC40(dt)` on the entity's RTHuman record `rt` (`0x5857E0` on `0x17BF9C8`, read with no null check at
    /// `0x73CCC5`: the caller answers the record or the retail crash). In the exe's order:
    ///
    /// 1. the facing F of RTHuman `+0x00`/`+0x08`; the actor (none, or vtable `+0xE0` not 1, is a null actor whose
    ///    `+0x3F4` the exe reads at `0x73CD9F`: an error); with `+0x15F0` set the node takes RTHuman `+0x00` as its
    ///    directions and F as its headings and clears it;
    /// 2. the heading `+0x1564` turns toward the displacement's heading (F when its square is under 1e-4) at 4π/s;
    /// 3. the move direction: the sine table's for an aiming non-player, else the actor's heading; with its square under
    ///    0.01 the last one, else (not aiming) once `+0x15C8` passes 0.5 s the facing; the velocity = direction × the
    ///    displacement's speed;
    /// 4. the lean `0x73C850` (non-players: [`Lean::step`]), GlobalSRT `+0x30` = `+0x15CC`;
    /// 5. the mode: moving when the speed² passes 0.01, the actor's `+0x184` is not 1 and RTHuman `+0x3E` bit 1 is clear
    ///    (`+0x1584` the move heading, `+0x1580` it against F; aiming picks mode 1 by the bands of `0x73D29D..0x73D322`),
    ///    else stationary; a change runs the old mode's leave and the new mode's enter;
    /// 6. the aim state `0x73D4A5..0x73D5E1`: aiming = RTHuman `+0x3C` bits 0–1 non-zero, or (stationary, not aim state 2)
    ///    turning in place, or (moving, not a player) the heading 5° off F; aim state 2 = bits 0–1 equal 2; the
    ///    transitions `0x740560` / `0x7406F0` / `0x740800` / `0x740750` / `0x7400B0` / `0x7405E0`; `+0x15EC` / `+0x15ED`;
    /// 7. `+0x1574..` = the direction; the mode's update; the reset for [`RESET_HASHES`]; `+0x15E8` = F and `+0x1580`
    ///    approaching its target at 3π/s;
    /// 8. `0x740130` (the aim pose and the aim bit `0x20`: set when the aim track `+0x11A8` weighs exactly 1.0 while
    ///    aiming, before this frame's fades run) and `0x740660`;
    /// 9. GlobalSRT `+0x2C` = F − the transform's heading + `+0x1580`, `+0x34` = -0.06; the graph's update;
    /// 10. RTHuman `+0x20` = `+0x1584` (π more in mode 1) and `+0x3C |= 0x8000`.
    pub fn update(&mut self, dt: f32, frame: &SoldierFrame, rt: &mut RtHuman, rng: &mut Lcg, queue: &mut ClipEventQueue) -> Result<SoldierUpdate, String> {
        let mut out = SoldierUpdate::default();
        let guid = self.guid;
        let facing = heading(rt.facing.x, rt.facing.z);
        let actor = frame.actor.ok_or_else(|| {
            format!("0x73CD9F: soldier 0x{guid:08X} has no human physics actor (0x17BF888 record answering vtable +0xE0 == 1); the exe reads [0x3F4] (retail-defect catalog #94)")
        })?;
        if self.b[4] != 0 {
            let r = [rt.facing.x, rt.facing.y, rt.facing.z];
            for (k, v) in r.into_iter().enumerate() {
                self.set_field(0x1568 + 4 * k as u32, v);
                self.set_field(0x1574 + 4 * k as u32, v);
            }
            self.set_field(0x1584, facing);
            self.set_field(0x1580, 0.0);
            self.set_field(0x15E8, facing);
            self.b[4] = 0;
        }
        let old_1580 = self.field(0x1580);

        // 0x73CDD3..0x73CF5C: the heading +0x1564
        let dx = actor.velocity[0] - actor.surface[0];
        let dz = actor.velocity[2] - actor.surface[2];
        let d2 = dx * dx + dz * dz;
        let target = if EPSILON > d2 { facing } else { heading(dx, dz) };
        let h = self.field(0x1564);
        let w = wrap(target - h);
        let hi = TURN_LIMIT * dt;
        let lo = NEG_ZERO - hi;
        let step = if lo > w {
            lo
        } else if w > hi {
            hi
        } else {
            w
        };
        let new_heading = wrap(h + step);
        self.set_field(0x1564, new_heading);

        // 0x73CF47..0x73D034: the move direction
        let aiming = self.b[0] != 0;
        let player = self.b[5] != 0;
        let (mut dir_x, mut dir_z) = if aiming && !player {
            let i = trunc(SINE_PER_RADIAN * new_heading + 0.5);
            (mercs2_core::sine::sine(i as u32), NEG_ZERO - mercs2_core::sine::sine(i.wrapping_sub(0x800) as u32))
        } else {
            (actor.heading[0], actor.heading[2])
        };
        if MOVING_SPEED_SQ > dir_z * dir_z + dir_x * dir_x {
            dir_x = self.field(0x1574);
            dir_z = self.field(0x157C);
        } else if !aiming {
            let t = self.field(0x15C8) + dt;
            self.set_field(0x15C8, t);
            if t > 0.5 {
                dir_x = rt.facing.x;
                dir_z = rt.facing.z;
            }
        }
        let speed = f64::from(d2).sqrt() as f32;
        let len = f64::from(dir_z * dir_z + dir_x * dir_x).sqrt() as f32;
        let (ux, uy, uz) = if len == 0.0 {
            (0.0, 0.0, 0.0)
        } else {
            let inv = 1.0 / len;
            (inv * dir_x, inv * 0.0, dir_z * inv)
        };
        let (vx, vy, vz) = (ux * speed, uy * speed, uz * speed);
        let mode = self.mode;
        if !player {
            let prev = [self.field(0x1574), self.field(0x157C)];
            let mut lean = Lean { lean: self.field(0x15CC), state: self.field(0x15D0), target: self.field(0x15D4), hold: self.field(0x15D8) };
            lean.step(!aiming && speed >= 1.5, [dir_x, dir_z], prev, dt);
            self.set_field(0x15CC, lean.lean);
            self.set_field(0x15D0, lean.state);
            self.set_field(0x15D4, lean.target);
            self.set_field(0x15D8, lean.hold);
            self.global_srt.lean = lean.lean;
        }

        // 0x73D13E..0x73D437: the mode
        let held = actor.w184 == 1 || rt.flags_3e & 2 != 0;
        let offset_aim = rt.flags_3e & 1 != 0 && rt.flags_3c & 3 == 2;
        let new_mode = if vz * vz + vx * vx > MOVING_SPEED_SQ && !held {
            let move_heading = if offset_aim { wrap(AIM_OFFSET + facing) } else { heading(vx, vz) };
            self.set_field(0x1584, move_heading);
            let rel = wrap(move_heading - facing);
            self.set_field(0x1580, rel);
            self.set_field(0x1568, vx);
            self.set_field(0x156C, vy);
            self.set_field(0x1570, vz);
            if !aiming {
                0
            } else {
                match mode {
                    0 => i32::from(rel > DEG * 90.0 || DEG * -155.0 > rel),
                    1 => i32::from(!(DEG * 80.0 > rel && rel > DEG * -145.0)),
                    _ => i32::from(rel > DEG * 90.0 || DEG * -150.0 > rel),
                }
            }
        } else {
            if offset_aim {
                self.set_field(0x1584, wrap(AIM_OFFSET + facing));
            } else if mode != 2 {
                let hd = heading(self.field(0x1568), self.field(0x1570));
                self.set_field(0x1584, hd);
                if mode == 1 {
                    self.set_field(0x1584, wrap(hd + PI));
                }
            }
            self.set_field(0x1580, wrap(self.field(0x1584) - facing));
            2
        };
        if new_mode != mode {
            match mode {
                0 => self.leave_move()?,
                1 => self.leave_back()?,
                2 => self.leave_idle(rt, &mut out)?,
                _ => {}
            }
            self.mode = new_mode;
            match new_mode {
                0 => self.enter_move(rt)?,
                1 => self.enter_back(rt)?,
                2 => self.enter_idle(Some(&*rt), rng)?,
                _ => {}
            }
        }

        // 0x73D4A5..0x73D5E1: the aim state
        let bits = rt.flags_3c & 3;
        let mut aim = bits != 0;
        let state2 = bits == 2;
        if self.mode == 2 {
            if !state2 && (self.idle_state == 1 || self.idle_state == self.mode) {
                aim = true;
            }
        } else if !aim && !player {
            let off = wrap(facing - self.field(0x1564));
            if f64::from(off).abs() > f64::from(DEG) * f64::from(AIM_RATE) {
                aim = true;
            }
        }
        let was = self.b[0] != 0;
        if !(aim == was && (!aim || u8::from(state2) == self.b[1])) {
            if was {
                if self.b[1] != 0 {
                    self.aim_leave_state2(&mut rt.flags_3c)?;
                } else {
                    self.aim_leave_state1()?;
                }
                if !aim {
                    self.aim_off()?;
                    self.set_field(0x15C8, 0.0);
                }
            }
            if aim {
                if !was {
                    self.aim_on(&mut out)?;
                }
                if state2 {
                    self.aim_enter_state2()?;
                } else {
                    self.aim_enter_state1()?;
                }
            }
            self.b[0] = u8::from(aim);
            self.b[1] = u8::from(state2);
        }

        // 0x73D5E7..0x73D78D
        self.set_field(0x1574, dir_x);
        self.set_field(0x1578, 0.0);
        self.set_field(0x157C, dir_z);
        match self.mode {
            0 => self.update_move(dt, rt, queue)?,
            1 => self.update_back(dt, rt, queue)?,
            2 => self.update_idle(dt, rt, rng, queue, &mut out)?,
            _ => {}
        }
        if RESET_HASHES.contains(&frame.relation_hash) {
            for s in RESET_SAMPLERS {
                self.sampler_at(s)?.set_local_time(0.0)?;
            }
            self.set_field(0x15C4, 0.0);
            self.idle_state = 0;
            self.set_field(0x15A8, 0.0);
            self.b[4] = 1;
            self.fidget_delays(rng);
        }

        // 0x73D792..0x73D827
        let turned = facing - self.field(0x15E8);
        self.set_field(0x15E8, facing);
        let a = wrap(old_1580 - turned);
        let t = self.field(0x1580);
        let step = APPROACH * dt;
        let v = if t > a {
            let a2 = a + step;
            if a2 > t {
                t
            } else {
                a2
            }
        } else if a > t {
            let a2 = a - step;
            if t > a2 {
                t
            } else {
                a2
            }
        } else {
            a
        };
        self.set_field(0x1580, v);

        self.aim_pose(dt, rt)?;
        self.no_aim_pose(rt)?;

        let th = crate::civ::orientation_heading(frame.transform.orientation);
        self.global_srt.yaw = wrap((facing - th) + self.field(0x1580));
        self.global_srt.y_offset = ROOT_OFFSET;
        for b in &mut self.blends {
            if let Some(source) = b.update(dt).first() {
                return Err(format!("0x7386A0: soldier 0x{guid:08X}'s blend released its track fed by +0x{source:X}; no soldier track carries the release flag"));
            }
        }
        self.foot.update(dt, frame.foot_selected, &frame.transform);

        rt.words_18[2] = self.field(0x1584);
        if self.mode == 1 {
            rt.words_18[2] = wrap(self.field(0x1584) + PI);
        }
        rt.flags_3c |= 0x8000;
        Ok(out)
    }

    /// `0x73E420`: the moving mode's leave (its tracks fade out at [`FADE_RATE`]).
    pub(crate) fn leave_move(&mut self) -> Result<(), String> {
        for w in LEAVE_MOVE {
            self.start_out(w, FADE_RATE)?;
        }
        Ok(())
    }

    /// `0x73ED70`: the backwards mode's leave: its tracks fade out and the velocity `+0x1568..+0x1570` turns round.
    fn leave_back(&mut self) -> Result<(), String> {
        for w in LEAVE_BACK {
            self.start_out(w, FADE_RATE)?;
        }
        for off in [0x1568, 0x156C, 0x1570] {
            self.set_field(off, NEG_ZERO - self.field(off));
        }
        Ok(())
    }

    /// `0x73FE10` (`ecx` = the RTHuman record): the stationary mode's tracks fade out, RTHuman `+0x3C` loses bit 8, and the
    /// state machine is told [`EVENT_LEAVE_IDLE`].
    fn leave_idle(&mut self, rt: &mut RtHuman, out: &mut SoldierUpdate) -> Result<(), String> {
        for w in LEAVE_IDLE {
            self.start_out(w, FADE_RATE)?;
        }
        rt.flags_3c &= 0xFEFF;
        out.events.push(StateEvent { guid: self.guid, event: EVENT_LEAVE_IDLE, argument: 0 });
        Ok(())
    }

    /// `0x73D9A0`: the band of the speed `|(+0x1568, +0x1570)|`, its three tracks fade in over 0.3 s, the aim tracks at
    /// [`FADE_RATE`], the seven moving samplers take the phase `+0x15C4`, `+0x1198` fades in.
    fn enter_move(&mut self, rt: &RtHuman) -> Result<(), String> {
        let (x, z) = (self.field(0x1568), self.field(0x1570));
        let speed = f64::from(x * x + z * z).sqrt() as f32;
        self.band = self.speed_band(speed, rt.flags_3c & 0x400 != 0);
        if let Some(ws) = MOVE_BAND_TRACKS.get(self.band as usize) {
            for w in *ws {
                self.fade_in(w, BAND_FADE)?;
            }
        }
        for w in MOVE_AIM_TRACKS {
            self.start_in(w, FADE_RATE)?;
        }
        let phase = self.field(0x15C4);
        for s in MOVE_SAMPLERS {
            self.set_phase(s, phase, 0x73DBD3)?;
        }
        self.start_in(0x1198, FADE_RATE)
    }

    /// `0x73E6C0`: the backwards mode's enter: its band's two tracks over 0.3 s, the aim tracks and `+0x1198` at
    /// [`FADE_RATE`], five samplers take the phase `+0x15C4`.
    fn enter_back(&mut self, rt: &RtHuman) -> Result<(), String> {
        let (x, z) = (self.field(0x1568), self.field(0x1570));
        let speed = f64::from(x * x + z * z).sqrt() as f32;
        self.band = self.speed_band(speed, rt.flags_3c & 0x400 != 0);
        if let Some(ws) = BACK_BAND_TRACKS.get(self.band as usize) {
            for w in *ws {
                self.fade_in(w, BAND_FADE)?;
            }
        }
        for w in MOVE_AIM_TRACKS {
            self.start_in(w, FADE_RATE)?;
        }
        self.start_in(0x1198, FADE_RATE)?;
        let phase = self.field(0x15C4);
        for s in BACK_ENTER_SAMPLERS {
            self.set_phase(s, phase, 0x73E885)?;
        }
        Ok(())
    }

    /// `0x73EFB0` (`edi` = the RTHuman record from the Update, 0 from Init): the stationary mode's tracks fade in, the
    /// fidget delays (`0x73C760`), `+0x38` = 0, `+0x15A8` = 0; with a record `+0x15BC` / `+0x15C0` = the headings of
    /// RTHuman `+0x00` / `+0x0C` and, for a non-player, `+0x1584` = `+0x15BC` and `+0x1580` = 0; without one both =
    /// `+0x1584`.
    pub(crate) fn enter_idle(&mut self, rt: Option<&RtHuman>, rng: &mut Lcg) -> Result<(), String> {
        for w in ENTER_IDLE {
            self.start_in(w, FADE_RATE)?;
        }
        self.fidget_delays(rng);
        self.idle_state = 0;
        self.set_field(0x15A8, 0.0);
        match rt {
            Some(rt) => {
                let a = heading(rt.facing.x, rt.facing.z);
                self.set_field(0x15BC, a);
                self.set_field(0x15C0, heading(rt.facing_0c.x, rt.facing_0c.z));
                if self.b[5] == 0 {
                    self.set_field(0x1584, a);
                    self.set_field(0x1580, wrap(0.0));
                }
            }
            None => {
                let h = self.field(0x1584);
                self.set_field(0x15BC, h);
                self.set_field(0x15C0, h);
            }
        }
        Ok(())
    }

    /// `0x73DD50(dt, rt)`: the moving mode's update: a band change fades the old band's tracks out and the new one's in
    /// over 0.3 s; the band's sampler (aiming: `+0xDC` / `+0x8C` / `+0x3C`; else `+0x7FC` / `+0x7AC` / `+0x75C` / `+0x70C`)
    /// advances at speed / its root speed (1.0, 2.5, 5.0 when that is under 1e-4) with events, its phase goes to all seven
    /// moving samplers and `+0x15C4`; the aim sweep tracks weigh `+0x158C`.
    fn update_move(&mut self, dt: f32, rt: &RtHuman, queue: &mut ClipEventQueue) -> Result<(), String> {
        let (x, y, z) = (self.field(0x1568), self.field(0x156C), self.field(0x1570));
        let speed = f64::from(x * x + y * y + z * z).sqrt() as f32;
        let band = self.speed_band(speed, rt.flags_3c & 0x400 != 0);
        if band != self.band {
            if let Some(ws) = MOVE_BAND_TRACKS.get(self.band as usize) {
                for w in *ws {
                    self.fade_out(w, BAND_FADE)?;
                }
            }
            self.band = band;
            if let Some(ws) = MOVE_BAND_TRACKS.get(band as usize) {
                for w in *ws {
                    self.fade_in(w, BAND_FADE)?;
                }
            }
        }
        let aiming = self.b[0] != 0;
        let pick = match (self.band, aiming) {
            (0, true) => Some((0xDC, 1.0)),
            (0, false) => Some((0x7FC, 1.0)),
            (1, true) => Some((0x8C, 2.5)),
            (1, false) => Some((0x7AC, 2.5)),
            (2, true) | (3, true) => Some((0x3C, 5.0)),
            (2, false) => Some((0x75C, 5.0)),
            (3, false) => Some((0x70C, 5.0)),
            _ => None,
        };
        let phase = match pick {
            Some((s, fallback)) => self.advance_band(s, fallback, speed, dt, queue)?,
            None => 0.0,
        };
        for s in MOVE_SAMPLERS {
            self.set_phase(s, phase, 0x73E288)?;
        }
        let w = self.field(0x158C);
        for t in [0xB80, 0xD44, 0xF08] {
            self.track(t)?.weight = w;
        }
        self.set_field(0x15C4, phase);
        Ok(())
    }

    /// The band sampler's advance and phase (`0x73DFA0..0x73E283`): the root speed `0x7457C0` compared unrounded with 1e-4.
    fn advance_band(&mut self, offset: u32, fallback: f32, speed: f32, dt: f32, queue: &mut ClipEventQueue) -> Result<f32, String> {
        let guid = self.guid;
        let s = self.sampler_at(offset)?;
        let r = s.root_speed()?;
        let root = if f64::from(EPSILON) > r { fallback } else { r as f32 };
        s.advance(speed / root * dt, ADVANCE_LOOP | ADVANCE_EVENTS, guid, queue)?;
        let d = self.clip_duration(offset, 0x73E26C)?;
        Ok((self.sampler_at(offset)?.local_time() / f64::from(d)) as f32)
    }

    /// `0x73E980(dt, rt)`: the backwards mode's update (bands as [`Self::update_move`] on its own tracks; samplers `+0x1CC`
    /// / `+0x17C` / `+0x12C`; four phase-locked samplers), then `+0x1580` turns round by 180°.
    fn update_back(&mut self, dt: f32, rt: &RtHuman, queue: &mut ClipEventQueue) -> Result<(), String> {
        let (x, y, z) = (self.field(0x1568), self.field(0x156C), self.field(0x1570));
        let speed = f64::from(x * x + y * y + z * z).sqrt() as f32;
        let band = self.speed_band(speed, rt.flags_3c & 0x400 != 0);
        if band != self.band {
            if let Some(ws) = BACK_BAND_TRACKS.get(self.band as usize) {
                for w in *ws {
                    self.fade_out(w, BAND_FADE)?;
                }
            }
            self.band = band;
            if let Some(ws) = BACK_BAND_TRACKS.get(band as usize) {
                for w in *ws {
                    self.fade_in(w, BAND_FADE)?;
                }
            }
        }
        let pick = match self.band {
            0 => Some((0x1CC, 1.0)),
            1 => Some((0x17C, 2.5)),
            2 | 3 => Some((0x12C, 5.0)),
            _ => None,
        };
        let phase = match pick {
            Some((s, fallback)) => self.advance_band(s, fallback, speed, dt, queue)?,
            None => 0.0,
        };
        for s in BACK_SAMPLERS {
            self.set_phase(s, phase, 0x73EC00)?;
        }
        let w = self.field(0x158C);
        for t in [0xB80, 0xD44, 0xF08] {
            self.track(t)?.weight = w;
        }
        let rel = self.field(0x1580) - DEG * 180.0;
        self.set_field(0x15C4, phase);
        self.set_field(0x1580, wrap(rel));
        Ok(())
    }

    /// `0x73F290(dt, rt)`: the stationary mode's update over its sub-state `+0x38` (0 idle, 1 / 2 turning in place left /
    /// right, 3 the alternative idle, 4 the fidget), then `+0x15BC` / `+0x15C0` = the headings of RTHuman `+0x00` / `+0x0C`.
    fn update_idle(&mut self, dt: f32, rt: &mut RtHuman, rng: &mut Lcg, queue: &mut ClipEventQueue, out: &mut SoldierUpdate) -> Result<(), String> {
        let guid = self.guid;
        let aiming = self.b[0] != 0;
        let events_off = if aiming { 0 } else { ADVANCE_EVENTS };
        let alt = self.sampler_at(0x89C)?.clip.as_ref().map(|c| c.hash).ok_or_else(|| {
            format!("0x73F2BC: soldier 0x{guid:08X}'s sampler +0x89C has no clip; the exe reads its hash through a null pointer")
        })?;
        self.b[3] = u8::from(alt != NO_CLIP);
        match self.idle_state {
            0 => self.idle_rest(dt, rt, rng, queue, out)?,
            1 => self.idle_turn(dt, rt, queue, true)?,
            2 => self.idle_turn(dt, rt, queue, false)?,
            3 => {
                self.sampler_at(0x89C)?.advance(dt, events_off | ADVANCE_LOOP, guid, queue)?;
                // `comiss` / `ja` (0x73FBCA) and `fcomip` / `ja` (0x73FBF3): an unordered compare stays
                let delay_left = self.field(0x1594).partial_cmp(&0.0) == Some(std::cmp::Ordering::Greater);
                let turned = f64::from(self.field(0x1580)).abs().partial_cmp(&(f64::from(DEG) * 2.0)) == Some(std::cmp::Ordering::Greater);
                let stay = !aiming && !delay_left && !turned;
                if stay {
                    let t = self.field(0x1590) - dt;
                    self.set_field(0x1590, t);
                    if 0.0 >= t {
                        self.fade_out(0x9C4, BAND_FADE)?;
                        self.fade_in(0x9C8, BAND_FADE)?;
                        self.start_fidget(rt, out)?;
                    }
                } else {
                    self.fade_out(0x9C4, BAND_FADE)?;
                    self.fade_in(0x9C0, BAND_FADE)?;
                    self.fidget_delays(rng);
                    self.idle_state = 0;
                }
            }
            4 => {
                self.sampler_at(0x8EC)?.advance(dt, events_off, guid, queue)?;
                let done = aiming || self.sampler_at(0x8EC)?.flags & SAMPLER_WRAPPED != 0;
                if done {
                    rt.flags_3c &= 0xFEFF;
                    self.fade_out(0x9C8, BAND_FADE)?;
                    if self.b[3] != 0 {
                        self.fade_in(0x9C4, BAND_FADE)?;
                        self.fidget_delays(rng);
                        self.set_field(0x1594, 0.0);
                        self.idle_state = 3;
                    } else {
                        self.fade_in(0x9C0, BAND_FADE)?;
                        self.fidget_delays(rng);
                        self.idle_state = 0;
                    }
                }
            }
            _ => {}
        }
        self.set_field(0x15BC, heading(rt.facing.x, rt.facing.z));
        self.set_field(0x15C0, heading(rt.facing_0c.x, rt.facing_0c.z));
        Ok(())
    }

    /// The fidget's start (`0x73F3A4..0x73F3CD`, `0x73FC3E..0x73FC70`, after its two fades): the fidget sampler `+0x8EC`
    /// gets [`EVENT_FIDGET`] ([`SoldierUpdate::redraws`]) and time 0, `+0x38` = 4, RTHuman `+0x3C |= 0x100`.
    fn start_fidget(&mut self, rt: &mut RtHuman, out: &mut SoldierUpdate) -> Result<(), String> {
        out.redraws.push(0x8EC);
        self.sampler_at(0x8EC)?.set_local_time(0.0)?;
        self.idle_state = 4;
        rt.flags_3c |= 0x100;
        Ok(())
    }

    /// Sub-state 0 of `0x73F290` (`0x73F2E1..0x73F76A`): both idle samplers advance (events on `+0x21C` while aiming, on
    /// `+0x84C` otherwise); the fidget delays count down (not aiming, RTHuman `+0x3C` bit 10 clear) or restart; the fidget
    /// or the alternative idle start when theirs reaches 0; else a turn in place starts when the body is 60° off.
    fn idle_rest(&mut self, dt: f32, rt: &mut RtHuman, rng: &mut Lcg, queue: &mut ClipEventQueue, out: &mut SoldierUpdate) -> Result<(), String> {
        let guid = self.guid;
        let aiming = self.b[0] != 0;
        let (events_on, events_off) = if aiming { (ADVANCE_EVENTS, 0) } else { (0, ADVANCE_EVENTS) };
        self.sampler_at(0x21C)?.advance(dt, events_on | ADVANCE_LOOP, guid, queue)?;
        self.sampler_at(0x84C)?.advance(dt, events_off | ADVANCE_LOOP, guid, queue)?;
        if !aiming && rt.flags_3c & 0x400 == 0 {
            self.set_field(0x1590, self.field(0x1590) - dt);
            self.set_field(0x1594, self.field(0x1594) - dt);
        } else {
            self.fidget_delays(rng);
        }
        if 0.0 >= self.field(0x1590) {
            self.fade_out(0x9C0, BAND_FADE)?;
            self.fade_in(0x9C8, BAND_FADE)?;
            return self.start_fidget(rt, out);
        }
        if self.b[3] != 0 && 0.0 >= self.field(0x1594) {
            self.fade_out(0x9C0, BAND_FADE)?;
            self.fade_in(0x9C4, BAND_FADE)?;
            self.sampler_at(0x89C)?.set_local_time(0.0)?;
            self.idle_state = 3;
            return Ok(());
        }
        let lo = DEG * -60.0;
        let hi = DEG * 60.0;
        let mut left = false;
        let mut right = false;
        let mut hold = true;
        if aiming {
            let rel = self.field(0x1580);
            let outside = self.field(0x1598) > rel || rel > self.field(0x159C);
            let delay = self.field(0x15A0);
            if outside && delay >= 0.0 {
                let t = self.field(0x15A8) + dt;
                self.set_field(0x15A8, t);
                if t > delay {
                    if rel >= 0.0 {
                        right = true;
                    } else {
                        left = true;
                    }
                }
            } else {
                self.set_field(0x15A8, 0.0);
            }
        } else {
            self.set_field(0x15A8, 0.0);
            if self.b[5] != 0 {
                // 0x73F4E4..0x73F57C: the player's body follows the facing at the maximum rotation speed `+0x15A4`; the
                // new heading's difference to the facing is taken before the heading is rounded to a float
                let a = heading(rt.facing.x, rt.facing.z);
                let d = wrap(self.field(0x1584) - a);
                let step = self.field(0x15A4) * dt;
                let mut v = d;
                if 0.0 > d {
                    v = d + step;
                    if v > 0.0 {
                        v = 0.0;
                    }
                } else if d > 0.0 {
                    v = d - step;
                    if 0.0 > v {
                        v = 0.0;
                    }
                }
                let h = wrap64(v + a);
                self.set_field(0x1584, h as f32);
                self.set_field(0x1580, wrap((h - f64::from(a)) as f32));
                return Ok(());
            }
            let rel = self.field(0x1580);
            if f64::from(rel).abs() > f64::from(DEG * AIM_RATE) {
                if rel >= 0.0 {
                    right = true;
                } else {
                    left = true;
                }
                hold = false;
            }
        }
        // 0x73F5E2..0x73F6ED: the turn in place
        let c = heading(rt.facing_0c.x, rt.facing_0c.z);
        let f = heading(rt.facing.x, rt.facing.z);
        let d2 = wrap(c - f);
        let rel = self.field(0x1580);
        if lo > rel || d2 > NEG_ZERO - lo || left {
            self.fade_out(0x398, TURN_FADE)?;
            self.fade_out(0x700, TURN_FADE)?;
            self.fade_in(0x39C, TURN_FADE)?;
            self.fade_in(0x704, TURN_FADE)?;
            self.sampler_at(0x26C)?.set_local_time(0.0)?;
            self.sampler_at(0x5D4)?.set_local_time(0.0)?;
            self.idle_state = 1;
            self.b[2] = u8::from(hold);
        } else if rel > hi || NEG_ZERO - hi > d2 || right {
            self.fade_out(0x398, TURN_FADE)?;
            self.fade_out(0x700, TURN_FADE)?;
            self.fade_in(0x3A0, TURN_FADE)?;
            self.fade_in(0x708, TURN_FADE)?;
            self.sampler_at(0x2BC)?.set_local_time(0.0)?;
            self.sampler_at(0x624)?.set_local_time(0.0)?;
            self.idle_state = 2;
            self.b[2] = u8::from(hold);
        }
        Ok(())
    }

    /// Sub-states 1 (`left`, `0x73F98C`: sampler `+0x26C`, reference `+0x5D4`, 110° per clip) and 2 (`0x73F76F`: `+0x2BC`,
    /// `+0x624`, -90° per clip) of `0x73F290`: the heading `+0x1584` turns at the clip's rate (1.1 times the facing's turn
    /// rate when that runs ahead), the samplers advance by the turn done, and the turn ends at the clip's end, or when not
    /// held (`+0x15EE`) and `+0x1580` crossed 0.
    fn idle_turn(&mut self, dt: f32, rt: &RtHuman, queue: &mut ClipEventQueue, left: bool) -> Result<(), String> {
        let guid = self.guid;
        let (s, reference, clip_turn, back_rel) = if left { (0x26C, 0x5D4, TURN_LEFT, SWEEP_HI) } else { (0x2BC, 0x624, TURN_RIGHT, SWEEP_LO) };
        let dur = self.sampler_at(s)?.local_duration()?;
        let q = f64::from(clip_turn) / dur;
        let turn_rate = if left { q as f32 } else { (-q) as f32 };
        let dt1 = if dt > 0.0 { dt } else { EPSILON };
        let f = heading(rt.facing.x, rt.facing.z);
        let inv = 1.0 / dt1;
        let facing_rate = (f - self.field(0x15BC)) * inv;
        let ahead = if left { facing_rate > turn_rate } else { turn_rate > facing_rate };
        let mut rate = turn_rate;
        if ahead {
            let c = heading(rt.facing_0c.x, rt.facing_0c.z);
            let c_rate = (c - self.field(0x15C0)) * inv;
            let quarter = turn_rate * TURN_QUARTER;
            let c_ahead = if left { c_rate > quarter } else { quarter > c_rate };
            let limit = back_rel * TURN_REL;
            let rel_beyond = if left { limit > self.field(0x1580) } else { self.field(0x1580) > limit };
            if c_ahead || rel_beyond {
                rate = facing_rate * TURN_BOOST;
            }
        }
        let h = wrap(rate * dt + self.field(0x1584));
        self.set_field(0x1584, h);
        self.set_field(0x1580, wrap(h - f));
        let flags = if self.b[0] != 0 { ADVANCE_EVENTS } else { 0 };
        let step = ((f64::from(rate) / f64::from(turn_rate)) * f64::from(dt)) as f32;
        self.sampler_at(s)?.advance(step, flags, guid, queue)?;
        self.sampler_at(reference)?.advance(step, 0, 0, queue)?;
        let finished = self.sampler_at(s)?.flags & SAMPLER_WRAPPED != 0;
        let rel = self.field(0x1580);
        let crossed = if left { rel >= 0.0 } else { 0.0 >= rel };
        if finished || (self.b[2] == 0 && crossed) {
            let (t0, t1) = if left { (0x39C, 0x704) } else { (0x3A0, 0x708) };
            self.fade_in(0x398, BAND_FADE)?;
            self.fade_in(0x700, BAND_FADE)?;
            self.fade_out(t0, BAND_FADE)?;
            self.fade_out(t1, BAND_FADE)?;
            self.set_field(0x15A8, 0.0);
            self.idle_state = 0;
        }
        Ok(())
    }

    /// `0x740560`: the aim state 2's leave: `+0x11A8` and `+0x11B0` fade out at [`AIM_RATE`], RTHuman `+0x3C` loses bit
    /// 0x20 (`0x7405C2`), `+0x158C` = 1.0. Init runs it too.
    pub(crate) fn aim_leave_state2(&mut self, flags_3c: &mut u16) -> Result<(), String> {
        self.start_out(0x11A8, AIM_RATE)?;
        self.start_out(0x11B0, AIM_RATE)?;
        *flags_3c &= 0xFFDF;
        self.set_field(0x158C, 1.0);
        Ok(())
    }

    /// `0x7406F0`: the aim state 1's leave: `+0x11AC` and `+0x11B0` fade out. The aim bit is not touched.
    fn aim_leave_state1(&mut self) -> Result<(), String> {
        self.start_out(0x11AC, AIM_RATE)?;
        self.start_out(0x11B0, AIM_RATE)
    }

    /// `0x740800`: aim off: `+0x11A0` fades out, `+0x11A4` and `+0x11B4` in. Init runs it too.
    pub(crate) fn aim_off(&mut self) -> Result<(), String> {
        self.start_out(0x11A0, AIM_RATE)?;
        self.start_in(0x11A4, AIM_RATE)?;
        self.start_in(0x11B4, AIM_RATE)
    }

    /// `0x740750`: aim on: the state machine is told [`EVENT_LEAVE_IDLE`]; `+0x11A0` fades in, `+0x11A4` and `+0x11B4` out.
    fn aim_on(&mut self, out: &mut SoldierUpdate) -> Result<(), String> {
        out.events.push(StateEvent { guid: self.guid, event: EVENT_LEAVE_IDLE, argument: 0 });
        self.start_in(0x11A0, AIM_RATE)?;
        self.start_out(0x11A4, AIM_RATE)?;
        self.start_out(0x11B4, AIM_RATE)
    }

    /// `0x7400B0`: the aim state 2's enter: `+0x11A8` and `+0x11B0` fade in, Hand Fixup's input 1 takes the mid sweep
    /// (`0x7369E0` on its port 1, vtable `+0x10` = `0x7460F0`).
    fn aim_enter_state2(&mut self) -> Result<(), String> {
        self.start_in(0x11A8, AIM_RATE)?;
        self.start_in(0x11B0, AIM_RATE)?;
        self.hand_fixup.in1 = HAND_FIXUP.1[1];
        Ok(())
    }

    /// `0x7405E0`: the aim state 1's enter: `+0x11AC` and `+0x11B0` fade in, Hand Fixup's input 1 takes the sampler `+0x104C`.
    fn aim_enter_state1(&mut self) -> Result<(), String> {
        self.start_in(0x11AC, AIM_RATE)?;
        self.start_in(0x11B0, AIM_RATE)?;
        self.hand_fixup.in1 = 0x104C;
        Ok(())
    }

    /// `0x740130` (`xmm0` = dt): the aim pose. The AimNodes track `+0x1048` weighs `noise(+0x15DC · t, 0.5) · +0x15E0 +
    /// +0x15E4` with `t = +0x1588 += dt`; the static sweep's three tracks split RTHuman `+0x18` / (π/4) between low/mid or
    /// mid/high; the twelve sweep samplers take the yaw phase `((+0x1580 + 2.7053) + RTHuman +0x24) / (2.7053 + π/2)` and
    /// the sweep tracks the pitch weight RTHuman `+0x30` (clamped to [0, 1]; `+0x158C` = 1 − it); then the aim bit:
    /// RTHuman `+0x3C |= 0x20` (`0x74054E`) when the MoveAim track `+0x11A8` weighs exactly 1.0 (`weight · eased`, `ucomiss`
    /// at `0x74053C`: NaN and anything else leave it) and the node is aiming (`+0x15EC`, `0x740545`). The RTHuman record
    /// is read again (`0x5857E0` at `0x74018D`) with no null check.
    fn aim_pose(&mut self, dt: f32, rt: &mut RtHuman) -> Result<(), String> {
        let t = dt + self.field(0x1588);
        self.set_field(0x1588, t);
        let v = noise(self.field(0x15DC) * t, 0.5);
        self.track(0x1048)?.weight = v * self.field(0x15E0) + self.field(0x15E4);
        let pitch = rt.words_18[0];
        let s = pitch / QUARTER_PI;
        if pitch > 0.0 {
            let s = clamp01(s);
            self.track(0xF8C)?.weight = 0.0;
            self.track(0xF90)?.weight = 1.0 - s;
            self.track(0xF94)?.weight = s;
        } else {
            let s = clamp01(NEG_ZERO - s);
            self.track(0xF8C)?.weight = s;
            self.track(0xF90)?.weight = 1.0 - s;
            self.track(0xF94)?.weight = 0.0;
        }
        let p = clamp01(((self.field(0x1580) + SWEEP_HI) + rt.words_18[3]) / (SWEEP_HI - SWEEP_LO));
        for s in [0xA1C, 0xBE0, 0xDA4, 0x9CC, 0xB90, 0xD54] {
            self.set_phase(s, p, 0x74027A)?;
        }
        let q = clamp01(rt.words_18[6]);
        for s in [0xA6C, 0xC30, 0xDF4, 0xABC, 0xC80, 0xE44] {
            self.set_phase(s, p, 0x7403AA)?;
        }
        for w in [0xB88, 0xB8C, 0xD4C, 0xD50, 0xF10, 0xF14] {
            self.track(w)?.weight = q;
        }
        for w in [0xB84, 0xD48, 0xF0C] {
            self.track(w)?.weight = 1.0 - q;
        }
        self.set_field(0x158C, 1.0 - q);
        let aim = self.track_of(0x11A8)?;
        if aim.weight * aim.eased == 1.0 && self.b[0] != 0 {
            rt.flags_3c |= 0x20;
        }
        Ok(())
    }

    /// `0x740660`: the no-aim additive: `+0x119C` weighs 0.7; the sampler `+0x104C` takes the phase
    /// `((+0x1580 + RTHuman +0x24) + 2.7053) / (2.7053 + π/2)` clamped to [0, 1].
    fn no_aim_pose(&mut self, rt: &RtHuman) -> Result<(), String> {
        self.track(0x119C)?.weight = NO_AIM_WEIGHT;
        let p = clamp01(((self.field(0x1580) + rt.words_18[3]) + SWEEP_HI) / (SWEEP_HI - SWEEP_LO));
        self.set_phase(0x104C, p, 0x7406BD)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// At a lattice point the interpolation weights are (1, 0) and (1, 0): the noise is the lattice value there.
    #[test]
    fn the_noise_at_a_lattice_point_is_its_lattice_value() {
        for (a, b) in [(0.0f32, 0.0f32), (3.0, 1.0), (-2.0, 5.0)] {
            assert_eq!(noise(a, b).to_bits(), lattice_noise(a, b).to_bits(), "({a}, {b})");
        }
    }
}

#[cfg(test)]
mod fn_vectors {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// The exe's `0x73D940` vectors (`tests/fn_vectors/0073d940.yaml`, run with `mercs2_probe fn-vectors`).
    const VECTORS: &str = include_str!("../tests/fn_vectors/0073d940.vec");
    /// The exe the vectors were run on (the header's `image_sha256`).
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// `0x73D940` (the Upright stance node's `speed_band`, vtable `+0x5C`): every row returns, and the port's band on the
    /// same node fields, speed and crouched byte equals the exe's `eax`. The spec's comments name the row of each branch.
    #[test]
    fn fn_0073d940_speed_band_upright() {
        let v = Vectors::parse(VECTORS).expect("the vectors file parses");
        assert_eq!(v.header("function"), Some("0x0073d940"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let buf = &c.inputs[0];
            let at = |off: usize| f32::from_bits(u32::from_le_bytes(buf[off..off + 4].try_into().expect("4 bytes")));
            let mut node = LandMovement::new(0).expect("a stance node");
            for off in [0x15AC_u32, 0x15B0, 0x15B4, 0x15B8] {
                node.set_field(off, at(off as usize));
            }
            let band = node.speed_band(c.input_f32(1), (c.input_u32(2) as u8) != 0);
            assert_eq!(band as u32, c.output_u32(0), "case {}: speed {:?}", c.index, c.input_f32(1));
        }
    }

    /// The exe's `0x407840` vectors (`tests/fn_vectors/00407840.yaml`): the floor of a float as a double, returned in `st0`
    /// as an 80-bit extended value. Every row the exe returned is compared. Two rows (the quiet and the signalling NaN
    /// inputs) end `left` at `GetModuleHandleA`, which the harness has no model for: they are counted and not compared.
    #[test]
    fn fn_00407840_floor_wide() {
        const VECTORS_FLOOR: &str = include_str!("../tests/fn_vectors/00407840.vec");
        let v = Vectors::parse(VECTORS_FLOOR).expect("the vectors file parses");
        assert_eq!(v.header("function"), Some("0x00407840"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let (mut compared, mut left) = (0, 0);
        for c in &v.cases {
            if c.end != End::Returned {
                assert!(c.input_f32(0).is_nan(), "case {} ended {:?} on a finite input", c.index, c.end);
                left += 1;
                continue;
            }
            let x = c.input_f32(0);
            assert_eq!(f80_bytes(floor_wide(x)), c.outputs[0].as_slice(), "case {}: floor({x:?})", c.index);
            compared += 1;
        }
        assert_eq!((compared, left), (217, 2), "the returned rows compared, the NaN rows left at GetModuleHandleA");
    }

    /// The bytes of `v` as an x87 80-bit extended value (ten bytes, little-endian). Only zero, an infinity and a normal
    /// finite double are encoded: the floor of a float is one of these (a NaN row is not compared).
    fn f80_bytes(v: f64) -> Vec<u8> {
        let bits = v.to_bits();
        let sign = (bits >> 63) as u16;
        let biased = ((bits >> 52) & 0x7FF) as u16;
        let frac = bits & ((1u64 << 52) - 1);
        let (exp, mant) = if biased == 0 && frac == 0 {
            (0u16, 0u64)
        } else if biased == 0x7FF {
            (0x7FFF, 1u64 << 63)
        } else {
            assert!(biased != 0, "a subnormal double is not a floor result");
            (biased - 1023 + 16383, (1u64 << 63) | (frac << 11))
        };
        let mut out = mant.to_le_bytes().to_vec();
        out.extend_from_slice(&((sign << 15) | exp).to_le_bytes());
        out
    }

    /// The exe's `0x740800` vectors (`tests/fn_vectors/00740800.yaml`): the track objects the exe writes are
    /// `[0x11A0]`, `[0x11A4]` and `[0x11B4]` of the node, as captured after the call.
    const VECTORS_AIM_OFF: &str = include_str!("../tests/fn_vectors/00740800.vec");

    fn word_at(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(b[off..off + 4].try_into().expect("4 bytes"))
    }

    /// Every byte of the exe's buffer after the call, except the byte ranges `written` (the words the port models and
    /// compares), equals the buffer before it: the instructions write nothing else (each function's spec comment lists its
    /// stores). A captured byte the port does not model is thereby compared too.
    fn assert_only_written(before: &[u8], after: &[u8], written: &[std::ops::Range<usize>], what: &str, case: u32) {
        assert_eq!(before.len(), after.len(), "case {case} {what}: buffer length");
        for i in 0..before.len() {
            if !written.iter().any(|r| r.contains(&i)) {
                assert_eq!(before[i], after[i], "case {case} {what}: byte +0x{i:X} changed by the exe");
            }
        }
    }

    /// The track object's stores (`+0x08` progress, `+0x0C` rate, `+0x1E` flags).
    const TRACK_WRITTEN: [std::ops::Range<usize>; 2] = [8..16, 30..31];

    /// `0x740800` (`aim_off`): track `+0x11A0` fades out (`start_fade_out`), tracks `+0x11A4` and `+0x11B4` fade in
    /// (`start_fade_in`), each at [`AIM_RATE`]. Per row, the port's three tracks after the call hold the progress, rate and
    /// flags the exe's objects hold after its call (the object's `+0x08`, `+0x0C`, `+0x1E`); the port writes no other
    /// field of them (`eased` and `weight` are compared with their values before the call). Branches: each track's
    /// bit 0x08 set and clear (the spec's random rows cover both).
    #[test]
    fn fn_00740800_aim_off_fades_the_three_tracks() {
        let v = Vectors::parse(VECTORS_AIM_OFF).expect("the vectors file parses");
        assert_eq!(v.header("function"), Some("0x00740800"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let mut node = LandMovement::new(0).expect("a stance node");
            let words = [0x11A0_u32, 0x11A4, 0x11B4];
            for (k, &word) in words.iter().enumerate() {
                let obj = &c.inputs[k + 1];
                let t = node.track(word).expect("a track");
                t.progress = f32::from_bits(word_at(obj, 8));
                t.rate = f32::from_bits(word_at(obj, 12));
                t.flags = obj[30];
            }
            let before: Vec<_> = words.iter().map(|&w| node.track_of(w).expect("a track").clone()).collect();
            node.aim_off().expect("aim_off");
            for (k, &word) in words.iter().enumerate() {
                let out = &c.outputs[k];
                let t = node.track_of(word).expect("a track");
                assert_eq!(t.progress.to_bits(), word_at(out, 8), "case {} track +0x{word:X} progress", c.index);
                assert_eq!(t.rate.to_bits(), word_at(out, 12), "case {} track +0x{word:X} rate", c.index);
                assert_eq!(t.flags, out[30], "case {} track +0x{word:X} flags", c.index);
                assert_eq!(t.eased.to_bits(), before[k].eased.to_bits(), "case {} track +0x{word:X} eased", c.index);
                assert_eq!(t.weight.to_bits(), before[k].weight.to_bits(), "case {} track +0x{word:X} weight", c.index);
                assert_only_written(&c.inputs[k + 1], out, &TRACK_WRITTEN, &format!("track +0x{word:X}"), c.index);
            }
        }
    }

    /// The exe's `0x740660` vectors (`tests/fn_vectors/00740660.yaml`): the no-aim additive. The port's inputs are the
    /// record `rt` (its `+0x24` = `words_18[3]`; the exe's `0x5857E0` lookup of the same record is in the spec's table), the
    /// node's `+0x1580` and the sampler's rate (`+0x1080`), the clip's animation duration (`+0xC` of the object at the
    /// clip's `+0x1C`, which is what `clip.duration` holds). The exe's outputs: the track `+0x119C` weight (`+0x14` of the
    /// track object, `0.7`) and the sampler `time` (`+0x107C`).
    const VECTORS_NO_AIM: &str = include_str!("../tests/fn_vectors/00740660.vec");

    #[test]
    fn fn_00740660_no_aim_pose() {
        let v = Vectors::parse(VECTORS_NO_AIM).expect("the vectors file parses");
        assert_eq!(v.header("function"), Some("0x00740660"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let node_in = &c.inputs[0];
            let anim_in = &c.inputs[3];
            let rec_in = &c.inputs[7];
            let node_out = &c.outputs[0];
            let track_out = &c.outputs[1];
            // The harness placed the track at 0x0E001B20 (the capture's address); the exe output's `+0x119C` names it.
            assert_eq!(word_at(node_out, 0x119C), 0x0E00_1B20, "case {}: the track pointer", c.index);
            let rate = f32::from_bits(word_at(node_in, 0x1080));
            let mut node = LandMovement::new(0).expect("a stance node");
            node.set_field(0x1580, f32::from_bits(word_at(node_in, 0x1580)));
            let duration = f32::from_bits(word_at(anim_in, 0x0C));
            let s = node.sampler_at(0x104C).expect("the sampler");
            s.clip = Some(crate::graph::SamplerClip {
                hash: 0,
                duration,
                root_speed: 0.0,
                events: Vec::new(),
                track_bones: Vec::new(),
            });
            s.rate = rate;
            s.inv_rate = 1.0 / rate;
            s.time = 0.0;
            let mut rt = RtHuman::at_creation(None, false);
            rt.words_18[3] = f32::from_bits(word_at(rec_in, 0x24));
            node.no_aim_pose(&rt).expect("no_aim_pose");
            assert_eq!(node.track_of(0x119C).expect("a track").weight.to_bits(), word_at(track_out, 0x14), "case {} track weight", c.index);
            let time = node.sampler_at(0x104C).expect("the sampler").time;
            assert_eq!(time.to_bits(), word_at(node_out, 0x107C), "case {} sampler time", c.index);
            // The exe writes the track's `+0x14` (0x740666) and the sampler's `+0x30` (0x745600); nothing else of either.
            assert_only_written(node_in, node_out, &[0x107C..0x1080], "this", c.index);
            assert_only_written(&c.inputs[4], track_out, &[0x14..0x18], "track", c.index);
        }
    }

    const VECTORS_LEAVE_BACK: &str = include_str!("../tests/fn_vectors/0073ed70.vec");

    /// The exe's `0x73ED70` vectors (`tests/fn_vectors/0073ed70.yaml`): the backwards leave. The 13 track objects are
    /// `inputs[1..=13]` (the spec's order is [`LEAVE_BACK`]); per row the port's tracks after the call hold the progress,
    /// rate and flags the exe's objects hold (`outputs[1..=13]`), and the three velocity words equal `outputs[0]`'s.
    /// Branches: each track's flag bit 0x08 set and clear (the random rows cover both).
    #[test]
    fn fn_0073ed70_leave_back_fades_out_thirteen_tracks() {
        let v = Vectors::parse(VECTORS_LEAVE_BACK).expect("the vectors file parses");
        assert_eq!(v.header("function"), Some("0x0073ed70"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let mut node = LandMovement::new(0).expect("a stance node");
            for (k, &word) in LEAVE_BACK.iter().enumerate() {
                let obj = &c.inputs[k + 1];
                let t = node.track(word).expect("a track");
                t.progress = f32::from_bits(word_at(obj, 8));
                t.rate = f32::from_bits(word_at(obj, 12));
                t.flags = obj[30];
            }
            for off in [0x1568_u32, 0x156C, 0x1570] {
                node.set_field(off, f32::from_bits(word_at(&c.inputs[0], off as usize)));
            }
            node.leave_back().expect("leave_back");
            let out = &c.outputs[0];
            for (k, &word) in LEAVE_BACK.iter().enumerate() {
                let obj = &c.outputs[k + 1];
                let t = node.track_of(word).expect("a track");
                assert_eq!(t.progress.to_bits(), word_at(obj, 8), "case {} track +0x{word:X} progress", c.index);
                assert_eq!(t.rate.to_bits(), word_at(obj, 12), "case {} track +0x{word:X} rate", c.index);
                assert_eq!(t.flags, obj[30], "case {} track +0x{word:X} flags", c.index);
                assert_only_written(&c.inputs[k + 1], obj, &TRACK_WRITTEN, &format!("track +0x{word:X}"), c.index);
            }
            // OPEN 0x73ED70: a NaN velocity word. The exe's `subss` (0x73EF76, 0x73EF81, 0x73EF89) returns the quiet NaN
            // operand unchanged; the port's `NEG_ZERO - x` (soldier_update.rs `leave_back`) returns it with the sign bit
            // flipped (the compiler turns `-0.0 - x` into a negation). Case 1 (`+0x1570` = 0x7FC00000): the exe gives
            // 0x7FC00000, the port 0xFFC00000. Those words are not compared on a NaN input; every finite or infinite
            // velocity word, the 13 tracks and every other byte are compared on every row.
            for off in [0x1568_u32, 0x156C, 0x1570] {
                if !f32::from_bits(word_at(&c.inputs[0], off as usize)).is_nan() {
                    assert_eq!(node.field(off).to_bits(), word_at(out, off as usize), "case {} +0x{off:X}", c.index);
                }
            }
            assert_only_written(&c.inputs[0], out, &[0x1568..0x1574], "this", c.index);
        }
    }
}
