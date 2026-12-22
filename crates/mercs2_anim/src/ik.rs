//! The exe's per-leg foot IK: the foot-placement solver `0x9EFD00` (vtable `0xB6B2AC`, constructor `0x9EF650`),
//! its input record `0x9EF840`, its ground probe `0x9EF870` and the two-joint leg solver `0x886240` it calls
//! (`blend_graph.md` §1.4 of the NPC-actors notes,
//! <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/blend_graph.md>).
//!
//! The Foot Placement node's Evaluate (`0x744560`, [`crate::foot_placement`]) calls [`FootPlacementIkSolver::solve`]
//! once per leg. Every routine here is the exe's, in its order of operations: x87 at 53-bit precision (control word
//! `0x027F`) evaluated in `f64`, each value rounded to `f32` exactly where the exe stores it (`fstp dword`). The CRT
//! `acos` (`_CIacos`, `0x9EE82C`) is taken as the double function rounded at the store that follows it at once; the
//! MSVCR80 routine run in the emulator gave the same float on a 2000-input sweep. The pose routines are
//! [`crate::pose`]'s `hkaPose` port. Gated by `tests/foot_ik_gates.rs`.

use crate::graph::BonePose;
use crate::pose::{
    inv_length, ld, qs_inverse, qs_transform_position, quat_axis_angle, quat_normalize, quat_set_mul,
    quat_shortest_rotation, quat_shortest_rotation_damped, rotate, st, HkaPose,
};

/// `[0xB11AD4]`: `acos` is called only for a cosine below 1 in magnitude.
const ACOS_LIMIT: f32 = 1.0;
/// `[0xB11F78]`: the float π, the angle of a cosine at or below -1.
const PI_F32: f32 = f32::from_bits(0x4049_0FDB);
/// `[0xB11C50]`: a blend weight below this becomes 0.
const WEIGHT_EPSILON: f32 = f32::from_bits(0x3C23_D70A);
/// `[0xBEAB40]`: the fraction a ray result starts from.
const RAY_FRACTION_START: f32 = f32::from_bits(0x7F7F_FFEE);
/// `[0xB126E0]`: the two probe origins count as one when no lane differs by more than this.
const PROBE_SAME: f32 = f32::from_bits(0x3A83_126F);

/// The ray interface the solver casts through (the input's `+0x64`, vtable slot `+4`, called as
/// `castRay(&ret, from, to, &fraction, &normal)`). On a hit it returns true and writes the hit fraction along
/// `from → to` and the surface normal; on a miss it returns false and need not write either.
pub trait FootRayCast {
    fn cast_ray(&mut self, from: [f32; 4], to: [f32; 4], fraction: &mut f32, normal: &mut [f32; 4]) -> bool;
}

/// `0x886240`'s setup record (the solver builds it on its stack at `0x9F0464` after `0x68F6B0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TwoJointsSetup {
    /// `+0`, `+2`, `+4`: the first joint (hip), the second joint (knee) and the end bone (ankle).
    pub first: usize,
    pub second: usize,
    pub end: usize,
    /// `+0x10`: the second joint's hinge axis in its local frame.
    pub hinge_axis: [f32; 4],
    /// `+0x20`: the lower clamp of the hinge cosine.
    pub cos_lower: f32,
    /// `+0x24`: the upper clamp of the hinge cosine.
    pub cos_upper: f32,
    /// `+0x28`: the first joint's gain.
    pub first_gain: f32,
    /// `+0x2C`: the second joint's gain.
    pub second_gain: f32,
    /// `+0x30`: where the end bone should go, model space.
    pub end_target: [f32; 4],
}

/// The angle of a clamped cosine as `0x886240` takes it (`0x88647D..0x8864DC`, `0x8865D0..0x886613`): `acos` for a
/// magnitude below 1 (or a NaN), else 0 for a positive cosine and π otherwise.
fn guarded_acos(c: f32) -> f32 {
    if !(c.abs() >= ACOS_LIMIT) {
        st(ld(c).acos())
    } else if c > 0.0 {
        0.0
    } else {
        PI_F32
    }
}

/// The squared length `(x0² + x1²) + x2²` stored as a float.
fn length_sq3(v: [f32; 4]) -> f32 {
    st((ld(v[0]) * ld(v[0]) + ld(v[1]) * ld(v[1])) + ld(v[2]) * ld(v[2]))
}

/// `0x886240`: the two-joint leg solve. FIX LENGTH: the second joint turns about its hinge axis (taken to model
/// space through its rotation) by `second_gain` times the difference between the hinge angle that puts the end bone
/// at the target's distance (the law-of-cosines cosine, clamped) and the current one. FIX DIRECTION: the first joint
/// turns by the damped shortest rotation (`0x886040`, `first_gain`) from its direction to the end bone to its
/// direction to the target. Both rotations are written through `0x879E60` with propagation, so the joint's children
/// follow; the profiler markers it records do not touch the pose.
pub fn solve_two_joints(setup: &TwoJointsSetup, pose: &mut HkaPose) -> Result<(), String> {
    let a = pose.bone_model(setup.first)?.translation;
    let b = pose.bone_model(setup.second)?.translation;
    let c = pose.bone_model(setup.end)?.translation;
    let sub3 = |x: [f32; 4], y: [f32; 4]| [st(ld(x[0]) - ld(y[0])), st(ld(x[1]) - ld(y[1])), st(ld(x[2]) - ld(y[2])), 0.0];
    let hk = sub3(b, a);
    let ke = sub3(c, b);
    let ht = sub3(setup.end_target, a);
    let l1 = length_sq3(hk);
    let l2 = length_sq3(ke);
    let lt = length_sq3(ht);
    let num = (ld(lt) - ld(l1)) - ld(l2);
    let la = st(ld(l1).sqrt());
    let m = ld(la) * -2.0;
    let lb = st(ld(l2).sqrt());
    let cos_k = st(num / (ld(lb) * m));
    let v = if cos_k > setup.cos_upper { setup.cos_upper } else { cos_k };
    let v = if v < setup.cos_lower { setup.cos_lower } else { v };
    let desired = guarded_acos(v);

    let ia = ld(inv_length(l1));
    let u = [-st(ia * ld(hk[0])), -st(ld(hk[1]) * ia), -st(ia * ld(hk[2]))];
    let ib = ld(inv_length(l2));
    let kd = [st(ib * ld(ke[0])), st(ld(ke[1]) * ib), st(ib * ld(ke[2]))];
    let cc = st((ld(kd[1]) * ld(u[1]) + ld(u[0]) * ld(kd[0])) + ld(kd[2]) * ld(u[2]));
    let current = guarded_acos(cc);

    let knee = pose.access_bone_model_space(setup.second, true)?;
    let kq = knee.rotation;
    let axis = rotate(kq, setup.hinge_axis);
    let angle = st(ld(st(ld(desired) - ld(current))) * ld(setup.second_gain));
    knee.rotation = quat_normalize(quat_set_mul(quat_axis_angle(axis, angle), kq));

    let a = pose.bone_model(setup.first)?.translation;
    let c = pose.bone_model(setup.end)?.translation;
    let sub4 = |x: [f32; 4], y: [f32; 4]| {
        [st(ld(x[0]) - ld(y[0])), st(ld(x[1]) - ld(y[1])), st(ld(x[2]) - ld(y[2])), st(ld(x[3]) - ld(y[3]))]
    };
    let scale4 = |f: f32, x: [f32; 4]| {
        let f = ld(f);
        [st(f * ld(x[0])), st(f * ld(x[1])), st(f * ld(x[2])), st(f * ld(x[3]))]
    };
    let e = sub4(c, a);
    let e = scale4(inv_length(length_sq3(e)), e);
    let t = sub4(setup.end_target, a);
    let t = scale4(inv_length(length_sq3(t)), t);
    let dq = quat_shortest_rotation_damped(setup.first_gain, e, t);
    let hip = pose.access_bone_model_space(setup.first, true)?;
    hip.rotation = quat_normalize(quat_set_mul(dq, hip.rotation));
    Ok(())
}

/// The solver's setup (`0x9EF650` copies `0x20` words of it to `+0x10`; the skeleton pointer at `+0x10` is the
/// pose's here). Field roles are what `0x9EFD00` / `0x9EF870` do with them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FootIkSetup {
    /// `+0x14`, `+0x16`, `+0x18`: hip, knee and ankle bones.
    pub hip: usize,
    pub knee: usize,
    pub ankle: usize,
    /// `+0x20`: the knee's hinge axis, knee-local.
    pub knee_axis: [f32; 4],
    /// `+0x30`: the foot's end point in the ankle's frame.
    pub foot_end: [f32; 4],
    /// `+0x40`: up, world space.
    pub world_up: [f32; 4],
    /// `+0x50`: up, model space.
    pub model_up: [f32; 4],
    /// `+0x60`: the ground height the animation was authored on, model space.
    pub ground_height: f32,
    /// `+0x64`: the ankle height below which the foot counts as planted.
    pub planted_height: f32,
    /// `+0x68`: the ankle height at which the foot counts as raised.
    pub raised_height: f32,
    /// `+0x6C`: the highest model-space ankle height the target may have.
    pub max_height: f32,
    /// `+0x70`: below this model-space ankle height the solve gives up for the frame.
    pub min_height: f32,
    /// `+0x74`, `+0x78`: the knee cosine clamps handed to `0x886240` (`+0x20`, `+0x24` of its setup).
    pub knee_cos_lower: f32,
    pub knee_cos_upper: f32,
    /// `+0x7C`: how far above the ankle the probe starts.
    pub ray_up: f32,
    /// `+0x80`: how far below the ankle the probe ends.
    pub ray_down: f32,
    /// `+0x84`: foot locking.
    pub foot_locking: bool,
}

impl FootIkSetup {
    /// `0x9EF750` (`ecx` = the record, `0x78` bytes at the solver's `+0x10`; called by `0x744C20`): the three bones
    /// `0xFFFF` (words at record `+4`, `+6`, `+8`), the four vectors (`+0x10`, `+0x20`, `+0x30`, `+0x40`) the four words
    /// at `[0xB132F0]` (zero), the three heights at `+0x50..+0x58` zero, `max_height` `[0xB6B2BC]` = 0.7, `min_height`
    /// `[0xB6B2B8]` = -0.1, `knee_cos_lower` `[0xB12A50]` = -1.0, `knee_cos_upper` 1.0, `ray_up` `[0xB1499C]` = 0.5,
    /// `ray_down` `[0xB57FD8]` = 0.8, foot locking off. The word at `+0` is the skeleton pointer slot the pose stands in
    /// for here.
    pub fn exe_default() -> FootIkSetup {
        FootIkSetup {
            hip: usize::from(u16::MAX),
            knee: usize::from(u16::MAX),
            ankle: usize::from(u16::MAX),
            knee_axis: [0.0; 4],
            foot_end: [0.0; 4],
            world_up: [0.0; 4],
            model_up: [0.0; 4],
            ground_height: 0.0,
            planted_height: 0.0,
            raised_height: 0.0,
            max_height: f32::from_bits(0x3F33_3333),
            min_height: f32::from_bits(0xBDCC_CCCD),
            knee_cos_lower: f32::from_bits(0xBF80_0000),
            knee_cos_upper: 1.0,
            ray_up: 0.5,
            ray_down: f32::from_bits(0x3F4C_CCCD),
            foot_locking: false,
        }
    }
}

/// `0x9EFD00`'s input record (`[ebp+8]`), built by `0x744560` on its stack.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FootIkInput {
    /// `+0x00`: the ankle's animated model-space record.
    pub ankle: BonePose,
    /// `+0x30`: model to world.
    pub world_from_model: BonePose,
    /// `+0x60`: foot placement on.
    pub on: bool,
    /// `+0x68`: the blend weight's gain toward its target each call.
    pub on_off_gain: f32,
    /// `+0x6C`: the displacement gain when the new ground is not below the previous.
    pub ascending_gain: f32,
    /// `+0x70`: the displacement gain when the new ground is below the previous.
    pub descending_gain: f32,
    /// `+0x74`: the upper clamp of the plantedness factor.
    pub planted_gain: f32,
    /// `+0x78`: the lower clamp of the plantedness factor.
    pub raised_gain: f32,
    /// `+0x7C`: how much of the foot-lock offset is released each call.
    pub unlock_gain: f32,
}

impl FootIkInput {
    /// `0x9EF840`: on, the on/off gain `[0xB58FD8]` = 0.2, every other gain 1.0. It does not write the two
    /// transform records (`0x744560` fills them).
    pub fn new(ankle: BonePose, world_from_model: BonePose) -> FootIkInput {
        FootIkInput {
            ankle,
            world_from_model,
            on: true,
            on_off_gain: f32::from_bits(0x3E4C_CCCD),
            ascending_gain: 1.0,
            descending_gain: 1.0,
            planted_gain: 1.0,
            raised_gain: 1.0,
            unlock_gain: 1.0,
        }
    }
}

/// `0x9EFD00`'s output record (`[ebp+0xC]`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FootIkOutput {
    /// `+0`: the ground's height above the model's ground plane at the hit, 0 without a usable hit.
    pub vertical_error: f32,
    /// `+4`: the probe found usable ground.
    pub hit: bool,
}

/// One leg's foot-placement solver (`0xF0` bytes, vtable `0xB6B2AC`).
#[derive(Clone, Debug, PartialEq)]
pub struct FootPlacementIkSolver {
    /// `+0x10`.
    pub setup: FootIkSetup,
    /// `+0x90`: the blend weight.
    pub weight: f32,
    /// `+0x94`: the previous call's vertical displacement.
    pub previous_displacement: f32,
    /// `+0xA0`: the previous call's ground normal, world space.
    pub previous_normal: [f32; 4],
    /// `+0xB0`: the previous call's target height above the ankle, model space.
    pub previous_height: f32,
    /// `+0xB4`: the foot is locked.
    pub locked: bool,
    /// `+0xC0`: the locked ankle position, world space.
    pub locked_ankle: [f32; 4],
    /// `+0xD0`: the locked foot end, world space.
    pub locked_foot_end: [f32; 4],
    /// `+0xE0`: the decaying offset left by the last unlock.
    pub lock_offset: [f32; 4],
}

impl FootPlacementIkSolver {
    /// `0x9EF650(setup)`: weight and displacement 0, the previous normal the setup's world up (setup `+0x30`), the
    /// previous height 0, unlocked, the three lock vectors `[0xB132F0..0xB132FC]` (zero).
    pub fn new(setup: FootIkSetup) -> FootPlacementIkSolver {
        FootPlacementIkSolver {
            setup,
            weight: 0.0,
            previous_displacement: 0.0,
            previous_normal: setup.world_up,
            previous_height: 0.0,
            locked: false,
            locked_ankle: [0.0; 4],
            locked_foot_end: [0.0; 4],
            lock_offset: [0.0; 4],
        }
    }

    /// `0x9EF870(&ret, iface, ankle, foot_end, &point, &normal)`: probes the ground down `world_up` from `ray_up`
    /// above to `ray_down` below the ankle, and again from the foot end when it is more than `[0xB126E0]` away from
    /// the ankle in some lane. A hit of the second probe with the normal facing up is turned into the fraction along
    /// the first probe where its ground plane crosses; the smaller usable fraction wins. Returns the ground point
    /// below the ankle and the winning normal.
    pub fn ground_point(
        &self,
        ray: &mut dyn FootRayCast,
        ankle: [f32; 4],
        foot_end: [f32; 4],
    ) -> Result<Option<([f32; 4], [f32; 4])>, String> {
        let s = &self.setup;
        let up = s.world_up;
        let u = ld(s.ray_up);
        let len = st(ld(s.ray_down) + u);
        let nd = ld(-s.ray_down);
        let to1 = [
            st(ld(ankle[0]) + ld(up[0]) * nd),
            st(ld(up[1]) * nd + ld(ankle[1])),
            st(ld(up[2]) * nd + ld(ankle[2])),
            st(nd * ld(up[3]) + ld(ankle[3])),
        ];
        let from1 = [
            st(ld(up[0]) * u + ld(ankle[0])),
            st(ld(up[1]) * u + ld(ankle[1])),
            st(ld(up[2]) * u + ld(ankle[2])),
            st(u * ld(up[3]) + ld(ankle[3])),
        ];
        let mut f1 = RAY_FRACTION_START;
        let mut n1 = [0.0f32; 4];
        let hit1 = ray.cast_ray(from1, to1, &mut f1, &mut n1);

        let diff = [
            st(ld(foot_end[0]) - ld(ankle[0])).abs(),
            st(ld(foot_end[1]) - ld(ankle[1])).abs(),
            st(ld(foot_end[2]) - ld(ankle[2])).abs(),
        ];
        // 0x9EF9DC..0x9EFA44: a lane's mask bit clears when the threshold compares below it (or unordered).
        let near = |d: f32| PROBE_SAME >= d;
        let lane0_mask: u32 = if near(diff[0]) { 8 } else { 0 };
        let all_near = near(diff[0]) && near(diff[1]) && near(diff[2]);

        // (fraction, normal) of the second probe when its normal faces up; its normal alone when it hit facing
        // down (the fraction stays RAY_FRACTION_START).
        let mut second: Option<(f32, Option<[f32; 4]>)> = None;
        let mut f2_usable = false;
        if !all_near {
            let to2 = [
                st(nd * ld(up[0]) + ld(foot_end[0])),
                st(ld(up[1]) * nd + ld(foot_end[1])),
                st(ld(up[2]) * nd + ld(foot_end[2])),
                st(nd * ld(up[3]) + ld(foot_end[3])),
            ];
            let from2 = [
                st(ld(foot_end[0]) + ld(up[0]) * u),
                st(ld(up[1]) * u + ld(foot_end[1])),
                st(ld(up[2]) * u + ld(foot_end[2])),
                st(u * ld(up[3]) + ld(foot_end[3])),
            ];
            let mut f2 = f32::from_bits(lane0_mask);
            let mut n2 = [0.0f32; 4];
            if ray.cast_ray(from2, to2, &mut f2, &mut n2) {
                let dn = st((ld(up[1]) * ld(n2[1]) + ld(up[0]) * ld(n2[0])) + ld(up[2]) * ld(n2[2]));
                if !(0.0 >= dn) {
                    let f = ld(f2);
                    let r = [st(ld(to2[0]) - ld(from2[0])), st(ld(to2[1]) - ld(from2[1])), st(ld(to2[2]) - ld(from2[2]))];
                    let h = [st(ld(from2[0]) + ld(r[0]) * f), st(ld(from2[1]) + ld(r[1]) * f), st(f * ld(r[2]) + ld(from2[2]))];
                    let w = [st(ld(ankle[0]) + ld(up[0]) * u), st(ld(up[1]) * u + ld(ankle[1])), st(ld(up[2]) * u + ld(ankle[2]))];
                    let e = st((ld(h[1]) * ld(n2[1]) + ld(h[0]) * ld(n2[0])) + ld(h[2]) * ld(n2[2]));
                    let g = st((ld(w[1]) * ld(n2[1]) + ld(w[0]) * ld(n2[0])) + ld(w[2]) * ld(n2[2]));
                    let k = st(-(-ld(e) + ld(g)));
                    let m = st(-ld(len) * ld(dn));
                    second = Some((st(ld(k) / ld(m)), Some(n2)));
                    f2_usable = true;
                } else {
                    second = Some((RAY_FRACTION_START, Some(n2)));
                }
            }
        }
        let f2 = second.map_or(RAY_FRACTION_START, |(f, _)| f);
        let (fraction, normal) = if hit1 {
            if f1 > f2 {
                let n = second.and_then(|(_, n)| n).ok_or_else(|| {
                    format!("foot IK 0x9EF870: first probe fraction {f1} above the start value with no second normal")
                })?;
                (f2, n)
            } else {
                (f1, n1)
            }
        } else if f2_usable {
            let n = second.and_then(|(_, n)| n).ok_or("foot IK 0x9EF870: second probe normal missing")?;
            (f2, n)
        } else {
            return Ok(None);
        };
        let t = ld(-st(ld(fraction) * ld(len) - u));
        let point = [
            st(t * ld(up[0]) + ld(ankle[0])),
            st(t * ld(up[1]) + ld(ankle[1])),
            st(t * ld(up[2]) + ld(ankle[2])),
            st(t * ld(up[3]) + ld(ankle[3])),
        ];
        Ok(Some((point, normal)))
    }

    /// `0x9EFD00(input, output, pose)`: one leg's foot placement. Probes the ground under the animated ankle, blends
    /// its weight toward 1 on a usable hit and toward 0 otherwise, and, while the weight is above zero, moves the
    /// ankle target onto the ground (with foot locking when set up), solves the leg with `0x886240` and turns the
    /// ankle toward the ground normal by the weight.
    pub fn solve(&mut self, input: &FootIkInput, pose: &mut HkaPose, ray: &mut dyn FootRayCast) -> Result<FootIkOutput, String> {
        let s = self.setup;
        let wfm = input.world_from_model;
        let mfw = qs_inverse(&wfm);
        let up = s.world_up;
        let mu = s.model_up;
        let up_ms = rotate(mfw.rotation, up);
        let mut out = FootIkOutput { vertical_error: 0.0, hit: true };
        let o = input.ankle.translation;
        let h = st((ld(mu[1]) * ld(o[1]) + ld(o[0]) * ld(mu[0])) + ld(mu[2]) * ld(o[2]));
        let mut ank = pose.bone_model(s.ankle)?;
        let mut ankle_ws = qs_transform_position(&wfm, ank.translation);
        let dot_up_ws = |v: [f32; 4]| st((ld(up[1]) * ld(v[1]) + ld(v[0]) * ld(up[0])) + ld(up[2]) * ld(v[2]));
        let previous_height = ld(self.previous_height);
        let rest_target = |ank: &BonePose| {
            [
                st(previous_height * ld(up_ms[0]) + ld(ank.translation[0])),
                st(ld(up_ms[1]) * previous_height + ld(ank.translation[1])),
                st(previous_height * ld(up_ms[2]) + ld(ank.translation[2])),
                st(previous_height * ld(up_ms[3]) + ld(ank.translation[3])),
            ]
        };

        let target: [f32; 4];
        let normal: [f32; 4];
        let displacement: f32;
        let target_weight: f32;
        // The ground probe's result when foot placement is on: None for a miss.
        let probed = if input.on {
            let locked_before = self.locked;
            if s.foot_locking {
                self.locked = false;
                if s.planted_height > h {
                    if locked_before {
                        ankle_ws = self.locked_ankle;
                        ank.translation = qs_transform_position(&mfw, ankle_ws);
                    } else {
                        self.locked_ankle = ankle_ws;
                        let fe = qs_transform_position(&ank, s.foot_end);
                        self.locked_foot_end = qs_transform_position(&wfm, fe);
                    }
                    self.locked = true;
                }
            }
            let foot_end_ms = qs_transform_position(&ank, s.foot_end);
            let foot_end_ws =
                if s.foot_locking && self.locked { self.locked_foot_end } else { qs_transform_position(&wfm, foot_end_ms) };
            self.ground_point(ray, ankle_ws, foot_end_ws)?.map(|g| (g, locked_before))
        } else {
            None
        };

        match probed {
            None => {
                // 0x9F013F (off) / 0x9F0356 (miss), joined at 0x9F0402.
                out.hit = false;
                normal = self.previous_normal;
                target = rest_target(&ank);
                displacement = st((ld(dot_up_ws(ankle_ws)) + previous_height) - ld(h));
                out.vertical_error = 0.0;
                self.locked = false;
                target_weight = 0.0;
            }
            Some(((p, hit_normal), locked_before)) => {
                // 0x9F0889.
                if self.locked {
                    self.locked_ankle = p;
                    ankle_ws = p;
                    ank.translation = qs_transform_position(&mfw, p);
                    let fe = qs_transform_position(&ank, s.foot_end);
                    self.locked_foot_end = qs_transform_position(&wfm, fe);
                }
                out.hit = true;
                let hd = st((ld(up[1]) * ld(p[1]) + ld(p[0]) * ld(up[0])) + ld(up[2]) * ld(p[2]));
                let wt = wfm.translation;
                let ht = st((ld(up[1]) * ld(wt[1]) + ld(up[0]) * ld(wt[0])) + ld(up[2]) * ld(wt[2]));
                out.vertical_error = st(ld(hd) - (ld(ht) + ld(s.ground_height)));
                let mut n = hit_normal;
                n[3] = 0.0;
                let nh = ld(-hd);
                let mut f = [
                    st(ld(p[0]) + nh * ld(up[0])),
                    st(ld(p[1]) + ld(up[1]) * nh),
                    st(ld(p[2]) + ld(up[2]) * nh),
                    st(nh * ld(up[3]) + ld(p[3])),
                ];
                let mut lf = st(1.0 - (ld(h) - ld(s.planted_height)) / (ld(s.raised_height) - ld(s.planted_height)));
                if input.raised_gain > lf {
                    lf = input.raised_gain;
                }
                if input.planted_gain < lf {
                    lf = input.planted_gain;
                }
                let d = if self.weight == 0.0 {
                    ld(hd)
                } else {
                    let pv = ld(self.previous_displacement);
                    let g = if self.previous_displacement > hd { input.descending_gain } else { input.ascending_gain };
                    let gl = ld(st(ld(g) * ld(lf)));
                    (ld(hd) - pv) * gl + pv
                };
                let mut disp = st(d);
                if s.foot_locking {
                    if self.locked {
                        self.lock_offset = [0.0; 4];
                    } else {
                        if locked_before {
                            let c = self.locked_ankle;
                            let mut e = [
                                st(ld(c[0]) - ld(f[0])),
                                st(ld(c[1]) - ld(f[1])),
                                st(ld(c[2]) - ld(f[2])),
                                st(ld(c[3]) - ld(f[3])),
                            ];
                            let dd = ld(st((ld(up[1]) * ld(e[1]) + ld(up[0]) * ld(e[0])) + ld(up[2]) * ld(e[2])));
                            for i in 0..4 {
                                e[i] = st(ld(e[i]) - ld(up[i]) * dd);
                            }
                            self.lock_offset = e;
                        }
                        for i in 0..4 {
                            f[i] = st(ld(f[i]) + ld(self.lock_offset[i]));
                        }
                        let om = ld(st(1.0 - ld(input.unlock_gain)));
                        for i in 0..4 {
                            self.lock_offset[i] = st(om * ld(self.lock_offset[i]));
                        }
                    }
                }
                // 0x9F0BB3: the target ankle in model space, lifted by the ankle's authored height above the ground.
                let dv = ld(disp);
                let g = [
                    st(dv * ld(up[0]) + ld(f[0])),
                    st(ld(up[1]) * dv + ld(f[1])),
                    st(ld(up[2]) * dv + ld(f[2])),
                    st(dv * ld(up[3]) + ld(f[3])),
                ];
                let tms = qs_transform_position(&mfw, g);
                let dh = ld(st(ld(h) - ld(s.ground_height)));
                let mut q = [
                    st(ld(tms[0]) + dh * ld(up_ms[0])),
                    st(ld(up_ms[1]) * dh + ld(tms[1])),
                    st(ld(tms[2]) + dh * ld(up_ms[2])),
                    st(dh * ld(up_ms[3]) + ld(tms[3])),
                ];
                let hq = st((ld(mu[1]) * ld(q[1]) + ld(q[0]) * ld(mu[0])) + ld(mu[2]) * ld(q[2]));
                if s.max_height < hq {
                    let dm = ld(st(ld(s.max_height) - ld(hq)));
                    for i in 0..4 {
                        q[i] = st(ld(mu[i]) * dm + ld(q[i]));
                    }
                }
                if s.min_height > hq {
                    // 0x9F0D35: below the lowest ankle height the frame counts as a miss (the lock byte is kept).
                    out.hit = false;
                    normal = self.previous_normal;
                    let a = ank.translation;
                    target = [
                        st(ld(up_ms[0]) * previous_height + ld(a[0])),
                        st(ld(up_ms[1]) * previous_height + ld(a[1])),
                        st(ld(up_ms[2]) * previous_height + ld(a[2])),
                        st(ld(up_ms[3]) * previous_height + ld(a[3])),
                    ];
                    disp = st((ld(dot_up_ws(ankle_ws)) + previous_height) - ld(h));
                    out.vertical_error = 0.0;
                    target_weight = 0.0;
                } else {
                    normal = n;
                    target = q;
                    target_weight = 1.0;
                }
                displacement = disp;
                let a = ank.translation;
                let dlt = [st(ld(target[0]) - ld(a[0])), st(ld(target[1]) - ld(a[1])), st(ld(target[2]) - ld(a[2]))];
                self.previous_height = st((ld(mu[1]) * ld(dlt[1]) + ld(dlt[0]) * ld(mu[0])) + ld(mu[2]) * ld(dlt[2]));
            }
        }

        // 0x9F041F: the weight moves toward its target by the on/off gain.
        let w = st((ld(target_weight) - ld(self.weight)) * ld(input.on_off_gain) + ld(self.weight));
        self.weight = w;
        if w < WEIGHT_EPSILON {
            self.weight = 0.0;
        }
        if !(0.0 < self.weight) {
            out.vertical_error = 0.0;
        } else {
            // 0x9F0464: the leg, then the ankle's rotation.
            let legs = TwoJointsSetup {
                first: s.hip,
                second: s.knee,
                end: s.ankle,
                hinge_axis: s.knee_axis,
                cos_lower: s.knee_cos_lower,
                cos_upper: s.knee_cos_upper,
                first_gain: self.weight,
                second_gain: self.weight,
                end_target: target,
            };
            solve_two_joints(&legs, pose)?;
            let up_ms = rotate(mfw.rotation, up);
            let n_ms = rotate(mfw.rotation, normal);
            let r = quat_set_mul(quat_shortest_rotation(up_ms, n_ms), input.ankle.rotation);
            let wg = ld(self.weight);
            let om = ld(st(1.0 - wg));
            let i = input.ankle.rotation;
            let x = [
                st(om * ld(i[0]) + wg * ld(r[0])),
                st(ld(i[1]) * om + wg * ld(r[1])),
                st(ld(i[2]) * om + wg * ld(r[2])),
                st(om * ld(i[3]) + wg * ld(r[3])),
            ];
            pose.access_bone_model_space(s.ankle, true)?.rotation = quat_normalize(x);
        }
        self.previous_normal = normal;
        self.previous_displacement = displacement;
        Ok(out)
    }
}
