//! The camera shake block every camera owner carries (`cam + 0x80`, [`Shake`]): sixteen timed shake entries,
//! fifteen one-axis oscillators and the pose offset they add to the camera's record each frame.
//!
//! Source: the shake functions of the base camera in the PC exe (pc-v10), read from the bytes and gated against
//! them on random state (`tests/camera_shake.rs`, tables in `gate_data/camera_shake/`, generators
//! [`gate_shake_*.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/camera_collision/gates/)),
//! spec in [camera collision §12](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/camera_collision/README.md):
//!
//! | here | exe |
//! |---|---|
//! | [`ShakeEntry::update`] | `FUN_0070B790` |
//! | [`Shake::add`] | `0x70C220` → `FUN_0070BBB0` (and `0x70B6A0`, the entry fill) |
//! | [`Shake::remove`] | `0x70BB60` |
//! | [`Shake::kick`] | `0x70BD20` |
//! | [`Shake::recoil`] | `0x70C160` |
//! | [`Shake::step`] | `FUN_0070C250` up to its call of `0x824FF0` |
//! | [`apply_pose`] | `FUN_00824FF0` and `0x70C973`–`0x70C9BF` |
//! | [`Shake::inherit`] | `0x70A530` (a camera switch) |
//! | [`Oscillator`] updates | `0x70B530` (A), `0x70B580` (B), `0x70B610` (C) |
//!
//! Every draw is the game's global generator (`DAT_00DFCBAC`, [`Lcg`]): a [`Shake::step`] takes four draws every
//! call, even with no entries, then one per B oscillator, then those of the entries that need them. The caller
//! passes the shared handle.
//!
//! x87 sections run at 53 bits as the captures' control word does: the square roots go through `f64`
//! (`FUN_00401740` is `fld; fsqrt`), and `__libm_sse2_exp` through `f64::exp` (the CRT's own is not executed).

use mercs2_core::random::Lcg;
use mercs2_core::sine::sine;

/// Entries in the list (`0x70F9D0` builds sixteen).
pub const ENTRY_COUNT: usize = 16;

/// `[0xB9B664]`.
const ONE: f32 = 1.0;
/// `[0xBBB99C]`.
const HALF: f32 = 0.5;
/// `[0xBEAA2C]`.
const NEG_ZERO: f32 = -0.0;
/// `[0xDFDB5C]`.
const NEG_ONE: f32 = -1.0;
/// `[0xB9BA6C]`: the distance at which an entry's first intensity starts to fall.
const NEAR_FALLOFF: f32 = 16.0;
/// `[0xBEA9C8]`.
const SIXTEENTH: f32 = 0.0625;
/// `[0xB92870]`: the range of the second and third intensities.
const RUMBLE_RANGE: f32 = 100.0;
/// `[0xBEAA5C]`.
const NEG_TWO: f32 = -2.0;
/// `[0xB9C174]`.
const TEN: f32 = 10.0;
/// `[0xB92B58]`, `[0xBA8990]`, `[0xB9852C]`: the second intensity's `1/(x·0.1·3 + 1) · env · 0.8`.
const TENTH: f32 = f32::from_bits(0x3DCC_CCCD);
const THREE: f32 = 3.0;
const EIGHT_TENTHS: f32 = f32::from_bits(0x3F4C_CCCD);
/// `[0xB9B700]`, `[0xDFDDD8]`: the third intensity's `1/(x·0.1·5 + 1) · env · 0.7`.
const FIVE: f32 = 5.0;
const SEVEN_TENTHS: f32 = f32::from_bits(0x3F33_3333);
/// `[0xBEAE3C]` (= 1/340): the fade-in time per metre.
const FADE_PER_METRE: f32 = f32::from_bits(0x3B40_C0C1);
/// `[0xBEAE40]` and `[0xBB3E44]`: the second duration of a timed entry, 0.275 of the first up to 0.9.
const SECOND_DURATION_RATIO: f32 = f32::from_bits(0x3E8C_CCCD);
const SECOND_DURATION_CAP: f32 = f32::from_bits(0x3F66_6666);
/// `[0xBEA9AC]`, `[0xBEAA50]`, `[0xBEAD54]`, `[0xBEAFB4]`: the eviction search's bounds.
const FLT_MAX: f32 = f32::MAX;
const NEG_FLT_MAX: f32 = f32::from_bits(0xFF7F_FFFF);
const EVICT_REMAINING_FLOOR: f32 = f32::from_bits(0xB8D1_B717);
const EVICT_FAR_SQUARED: f32 = f32::from_bits(0x47AF_E602);
/// `[0xBAD270]`, `[0xBB3E80]`: the spring constant and the damping of A.
const A_STIFFNESS: f32 = 300.0;
const DAMPING: f32 = 7.0;
/// `[0xB9854C]`: the noise amplitude of B.
const B_NOISE: f32 = f32::from_bits(0x3E4C_CCCD);
/// `[0xB9B690]` (0.0): an oscillator updates only for a step above it.
const ZERO: f32 = 0.0;
/// `[0xBAAFA4]`, `[0xBEAB08]`, `[0xBEAB04]`: C's return rate and the rational approximation of its decay.
const C_RATE: f32 = 8.0;
const C_COEF_A: f32 = f32::from_bits(0x3E70_A3D7);
const C_COEF_B: f32 = f32::from_bits(0x3EF5_C28F);
/// `[0xB9B980]`: the draw scale of the oscillator inputs.
const DRAW_SCALE: f32 = 20.0;
/// `[0xB984B8]` and `[0xB92B58]`: the angle limit; `[0xBEAC14]` and `[0xBBC7EC]`: the offset limit.
const ANGLE_LIMIT: f32 = f32::from_bits(0x3DCC_CCCD);
const OFFSET_LIMIT: f32 = 0.25;
/// `[0xBEA9A8]` / `[0xD2FA5C]`: sine-table steps per radian.
const TABLE_PER_RADIAN: f32 = 8192.0 / f32::from_bits(0x40C9_0FDB);
/// `[0xB984AC]`, `[0xBBB9D0]`: a kick's weight is `(50 − d)·0.02` up to 1.
const KICK_RANGE: f32 = 50.0;
const KICK_FALLOFF: f32 = f32::from_bits(0x3CA3_D70A);
/// `[0xB92874]` (2.0): the quaternion axis' `2/|q|²`.
const TWO: f32 = 2.0;
/// `[0xD2D87C]`: the extra gain of the two offset components of a kick.
const KICK_OFFSET_GAIN: f32 = 7.5;
/// `[0xB9B688]`, `[0xDFDDD4]`, `[0xBEAE38]`: a recoil's gains.
const RECOIL_KICK: f32 = f32::from_bits(0x3E99_999A);
const RECOIL_AIM_YAW: f32 = f32::from_bits(0x3CCC_CCCD);
const RECOIL_AIM_PITCH: f32 = f32::from_bits(0x3B75_C290);

/// `FUN_00401740`: `fld; fsqrt` of an f32, kept at 53 bits.
#[inline]
fn x87_sqrt(v: f32) -> f64 {
    f64::from(v).sqrt()
}

/// One draw as the exe's inline code takes it: `(raw − 1.0) − 0.5`, the value in `[−0.5, 0.5)`.
#[inline]
fn centred_draw(rng: &mut Lcg) -> f32 {
    rng.next_unit() - HALF
}

/// One shake entry (`S + 0x38·i`, README §12.2).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ShakeEntry {
    /// `+0x00..+0x08`: where the shake comes from.
    pub pos: [f32; 3],
    /// `+0x0C`: the first duration in seconds; below zero it lasts until removed by key.
    pub dur1: f32,
    /// `+0x10`: the second duration (the rumble's), −1 when `dur1` is below zero.
    pub dur2: f32,
    /// `+0x14`.
    pub amp: f32,
    /// `+0x18`: the handle a removal names (0 = none).
    pub key: u32,
    /// `+0x1C`: bit 0 the first intensity, bit 1 the rumble, bit 2 group B; only the low byte is written.
    pub flags: u32,
    /// `+0x20`, `+0x24`, `+0x28`: this frame's three intensities.
    pub out: [f32; 3],
    /// `+0x2C`: the fade timer.
    pub t: f32,
    /// `+0x30`: the fade-in time.
    pub fade_in: f32,
    /// `+0x34`.
    pub age: f32,
}

impl ShakeEntry {
    /// `FUN_00070B790` (ESI = the entry, EAX = the record's eye, XMM0 = dt): ages the entry and sets its
    /// intensities; false when the entry is over. The operations keep the listing's order.
    pub fn update(&mut self, dt: f32, eye: [f32; 3], rng: &mut Lcg) -> bool {
        let fade = self.fade_in;
        let age = dt + self.age;
        let t = dt + self.t;
        self.age = age;
        self.t = t;
        // 0x70B7C9: r = t / T clamped to [0, 1]; 1 when T is not above 0
        let r = if fade > 0.0 {
            let q = t / fade;
            if 0.0 > q {
                0.0
            } else if q > ONE {
                ONE
            } else {
                q
            }
        } else {
            ONE
        };
        let one_minus = ONE - r;
        let ease = ONE - one_minus * one_minus;
        let dz = eye[2] - self.pos[2];
        let dy = eye[1] - self.pos[1];
        let dx = eye[0] - self.pos[0];
        let d = x87_sqrt((dz * dz + dy * dy) + dx * dx) as f32;
        let flags = (self.flags & 0xFF) as u8;
        let mut alive = false;
        if flags & 1 != 0 {
            let dur1 = self.dur1;
            // jb: 0 < dur1 or unordered
            let life = if !(0.0 >= dur1) {
                let q = age / dur1;
                let q = if 0.0 > q {
                    0.0
                } else if q > ONE {
                    ONE
                } else {
                    q
                };
                ONE - q
            } else {
                ONE
            };
            let far = d - NEAR_FALLOFF;
            let far = if far > 0.0 { far } else { 0.0 };
            let falloff = ONE / (far * SIXTEENTH + ONE);
            self.out[0] = falloff * self.amp * life * ease;
            alive = dur1 > age || 0.0 > dur1;
        }
        if flags & 2 != 0 && RUMBLE_RANGE >= d {
            let dur2 = self.dur2;
            if dur2 > age || 0.0 > dur2 {
                let e = ((age / dur2) * NEG_TWO) as f64;
                let e = e.exp() as f32;
                let e = if 0.0 > e {
                    0.0
                } else if e > ONE {
                    ONE
                } else {
                    e
                };
                let env = e * ease;
                let x = d - TEN;
                let x = if 0.0 > x { 0.0 } else { x };
                self.out[1] = ONE / (x * TENTH * THREE + ONE) * env * EIGHT_TENTHS;
                let x = d - TEN;
                let x = if 0.0 > x { 0.0 } else { x };
                self.out[2] = ONE / (x * TENTH * FIVE + ONE) * env * SEVEN_TENTHS;
                if 0.0 > dur2 {
                    let a = rng.next_unit();
                    self.out[1] = (a + ONE) * self.out[1] * HALF;
                    let b = rng.next_unit();
                    self.out[2] = b * self.out[2];
                }
                alive |= dur2 > age || 0.0 > dur2;
            }
        }
        0.0 > self.dur1 || alive
    }

    /// `0x70A730` (EAX = the destination, ESI = the source): every field, but of the flags byte only bits 0 to 2.
    pub fn copy_from(&mut self, src: &ShakeEntry) {
        let keep = self.flags & !7;
        *self = ShakeEntry { flags: keep | (src.flags & 7), ..*src };
    }
}

/// One oscillator object of the block (`{vtable, input u, value x}`, stride 0xC).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Oscillator {
    /// `+4`: the input (the velocity of A, the amplitude of B, the velocity of C).
    pub u: f32,
    /// `+8`: the output value.
    pub x: f32,
}

impl Oscillator {
    /// `0x70B530`, a damped spring: `u −= x·dt·300; u −= u·dt·7; x += u·dt`.
    pub fn step_a(&mut self, dt: f32) {
        let x = self.x;
        let u = self.u - x * dt * A_STIFFNESS;
        let u = u - u * dt * DAMPING;
        self.u = u;
        self.x = u * dt + x;
    }

    /// `0x70B580`, noise whose amplitude decays: for `dt > 0`, `u −= u·dt·7` and `x = (draw − 0.5)·u·0.2`.
    pub fn step_b(&mut self, dt: f32, rng: &mut Lcg) {
        if dt > ZERO {
            let u = self.u - self.u * dt * DAMPING;
            self.u = u;
            self.x = centred_draw(rng) * u * B_NOISE;
        }
    }

    /// `0x70B610`, a critically damped return to 0: for `dt > 0`, k = dt·8, e = 1/(((k·0.235 + 0.48)·k + 1)·k + 1),
    /// T = (x·8 + u)·dt, `u = (u − T·8)·e`, `x = (T + x)·e`.
    pub fn step_c(&mut self, dt: f32) {
        if dt > ZERO {
            let k = dt * C_RATE;
            let denominator = ((k * C_COEF_A + C_COEF_B) * k + ONE) * k + ONE;
            let e = ONE / denominator;
            let (u, x) = (self.u, self.x);
            let t = (x * C_RATE + u) * dt;
            self.u = (u - t * C_RATE) * e;
            self.x = (t + x) * e;
        }
    }
}

/// The camera record the shake moves (`cam + 0x44`): position `+0x00`, change counter `+0x0C`, quaternion
/// `+0x10` (x, y, z, w).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ShakeRecord {
    pub pos: [f32; 3],
    pub counter: u32,
    pub quat: [f32; 4],
}

/// What [`Shake::step`] leaves for [`apply_pose`]: the position offset (in the record's own axes) and the local
/// rotation to multiply onto the record's quaternion.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShakePose {
    pub offset: [f32; 3],
    pub local: [f32; 4],
}

/// The shake block `cam + 0x80`.
#[derive(Clone, Debug, PartialEq)]
pub struct Shake {
    pub entries: [ShakeEntry; ENTRY_COUNT],
    /// `+0x380`.
    pub count: i32,
    /// `+0x384`, `+0x388`: the largest second and third intensity of the last step.
    pub max_out2: f32,
    pub max_out3: f32,
    /// `+0x38C`, `+0x390`: aim offsets a recoil adds (yaw, pitch); the human and binoculars look branches
    /// consume them.
    pub aim_yaw: f32,
    pub aim_pitch: f32,
    /// `+0x394`: the scale of the oscillators' output; only the human camera writes it.
    pub scale: f32,
    /// `+0x398`.
    pub scale2: f32,
    /// `+0x39C`, `+0x3D8`, `+0x414`: the three groups of five oscillators.
    pub a: [Oscillator; 5],
    pub b: [Oscillator; 5],
    pub c: [Oscillator; 5],
}

impl Default for Shake {
    /// The reset `0x70BAC0`: no entries, scales 1.0.
    fn default() -> Shake {
        Shake {
            entries: [ShakeEntry::default(); ENTRY_COUNT],
            count: 0,
            max_out2: 0.0,
            max_out3: 0.0,
            aim_yaw: 0.0,
            aim_pitch: 0.0,
            scale: ONE,
            scale2: ONE,
            a: [Oscillator::default(); 5],
            b: [Oscillator::default(); 5],
            c: [Oscillator::default(); 5],
        }
    }
}

/// `trunc(((x·8192/2π) + 1)·0.5)` as `cvttss2si` gives it, and the sine and cosine the table gives for it
/// (`0x70C69E`–`0x70C6B9`): sin = T[n & 0x1FFF], cos = −0 − T[(n − 0x800) & 0x1FFF].
fn half_angle(x: f32) -> (f32, f32) {
    let v = ((x * TABLE_PER_RADIAN) + ONE) * HALF;
    let n = if v > -2_147_483_648.0 && v < 2_147_483_648.0 { v as i32 } else { i32::MIN };
    (sine(n as u32), NEG_ZERO - sine(n.wrapping_sub(0x800) as u32))
}

/// `a` clamped to `[lo, hi]` the way the listing does (`comiss lo, a` first, then `comiss a, hi`; a NaN passes).
#[inline]
fn clamp_listing(a: f32, lo: f32, hi: f32) -> f32 {
    if lo > a {
        lo
    } else if a > hi {
        hi
    } else {
        a
    }
}

impl Shake {
    /// The oscillator objects as `(group, index)` in the order of the block, for the switch copy.
    fn oscillators_mut(&mut self) -> impl Iterator<Item = &mut Oscillator> {
        self.a.iter_mut().chain(self.b.iter_mut()).chain(self.c.iter_mut())
    }

    /// `0x70B6A0` (ESI = the entry, EDI = the eye, AL = the group bit, DL = the type-1 bit): fills one entry.
    fn fill(entry: &mut ShakeEntry, key: u32, eye: [f32; 3], pos: [f32; 3], dur: f32, amp: f32, type1: bool, group_b: bool) {
        entry.amp = amp;
        entry.key = key;
        entry.fade_in = 0.0;
        entry.t = 0.0;
        entry.age = 0.0;
        entry.out = [0.0; 3];
        entry.pos = pos;
        entry.dur1 = dur;
        entry.dur2 = if 0.0 > dur {
            NEG_ONE
        } else {
            let scaled = dur * SECOND_DURATION_RATIO;
            if SECOND_DURATION_CAP > scaled {
                scaled
            } else {
                SECOND_DURATION_CAP
            }
        };
        let old = (entry.flags & 0xFF) as u8;
        let flags = ((u8::from(group_b)) << 2) | (old & 0xFA) | u8::from(type1) | 2;
        entry.flags = (entry.flags & !0xFF) | u32::from(flags);
        let x = pos[0] - eye[0];
        let y = pos[1] - eye[1];
        let z = pos[2] - eye[2];
        let d2 = (x * x + y * y) + z * z;
        entry.fade_in = (x87_sqrt(d2) * f64::from(FADE_PER_METRE)) as f32;
    }

    /// `0x70C220` → `FUN_0070BBB0`: adds an entry at `pos` for a viewer at `eye`. A shake with no key and a
    /// negative duration (it could never be stopped) is dropped; a full list first evicts one entry.
    pub fn add(&mut self, key: u32, eye: [f32; 3], pos: [f32; 3], dur: f32, amp: f32, type1: bool, group_b: bool) {
        if key == 0 && 0.0 > dur {
            return;
        }
        if self.count == ENTRY_COUNT as i32 {
            let count = self.count as usize;
            let mut max_d2 = NEG_FLT_MAX;
            let mut min_remaining = FLT_MAX;
            let mut chosen: i32 = -1;
            for (i, e) in self.entries.iter().take(count).enumerate() {
                let dx = eye[0] - e.pos[0];
                let dy = eye[1] - e.pos[1];
                let dz = eye[2] - e.pos[2];
                let d2 = (dx * dx + dy * dy) + dz * dz;
                let remaining = if 0.0 > e.dur1 { NEG_ONE } else { e.age - e.dur1 };
                if d2 > max_d2 {
                    max_d2 = d2;
                    chosen = i as i32;
                }
                if min_remaining > remaining && remaining > EVICT_REMAINING_FLOOR {
                    min_remaining = remaining;
                    chosen = i as i32;
                }
            }
            // jl / jb: no candidate, or the farthest is under 300.1 m: entry 0 goes
            let victim = if chosen < 0 || !(max_d2 >= EVICT_FAR_SQUARED) { 0 } else { chosen as usize };
            let last = self.entries[ENTRY_COUNT - 1];
            self.entries[victim].copy_from(&last);
            self.count -= 1;
        }
        if self.count < ENTRY_COUNT as i32 {
            let n = self.count as usize;
            Shake::fill(&mut self.entries[n], key, eye, pos, dur, amp, type1, group_b);
            self.count += 1;
        }
    }

    /// `0x70BB60`: every entry holding `key` is replaced by the last one.
    pub fn remove(&mut self, key: u32) {
        let mut i = 0usize;
        while (i as i32) < self.count {
            if self.entries[i].key == key {
                let last = self.entries[(self.count - 1) as usize];
                self.entries[i].copy_from(&last);
                self.count -= 1;
            } else {
                i += 1;
            }
        }
    }

    /// `0x70BD20` (EAX = `pos`, stack: the block, `offsets`, the eye record, `amp`, the group): a one-off kick of
    /// the oscillators' inputs from a shake at `pos`. The direction from the eye (the camera's own axis from its
    /// quaternion when `pos` is the eye) is weighted by `(50 − d)·0.02` up to 1 and signed by its components on
    /// the camera's axes. With `offsets` the two offset oscillators of the group get a share as well.
    pub fn kick(&mut self, pos: [f32; 3], eye_pos: [f32; 3], eye_quat: [f32; 4], amp: f32, offsets: bool, group_b: bool) {
        let z = pos[2] - eye_pos[2];
        let y = pos[1] - eye_pos[1];
        let x = pos[0] - eye_pos[0];
        let d2 = (z * z + y * y) + x * x;
        let root = x87_sqrt(d2);
        let d = root as f32;
        let (qx, qy, qz, qw) = (eye_quat[0], eye_quat[1], eye_quat[2], eye_quat[3]);
        let u: [f32; 3] = if root != 0.0 {
            // 0x401630
            let n2 = (x * x + y * y) + z * z;
            let nroot = x87_sqrt(n2);
            let n = nroot as f32;
            if nroot == 0.0 {
                [0.0; 3]
            } else {
                let inv = ONE / n;
                [x * inv, inv * y, inv * z]
            }
        } else {
            // 0x70BDB6: the camera's own axis, 2/|q|² · (xz + yw, yz − xw, z² + w²) − (0, 0, 1)
            let n = ((qx * qx + qy * qy) + qz * qz) + qw * qw;
            let s = TWO / n;
            let zs = qz * s;
            let ws = qw * s;
            let a = qx * zs + qy * ws;
            let b = qy * zs - qx * ws;
            let c = (qz * zs + qw * ws) - ONE;
            [a, b, c]
        };
        let w = (KICK_RANGE - d) * KICK_FALLOFF;
        let w = if 0.0 > w {
            0.0
        } else if w > ONE {
            ONE
        } else {
            w
        };
        // the components of the direction on the camera's axes (0x70BEA2–0x70BFF9)
        let n = ((qx * qx + qy * qy) + qz * qz) + qw * qw;
        let s = TWO / n;
        let xs = qx * s;
        let ws = qw * s;
        let p = (xs * qx + qw * ws) - ONE;
        let q = (qz * s) * qx - qy * ws;
        let r = (qy * s) * qx + qz * ws;
        let c0 = (u[2] * q + u[1] * r) + p * u[0];
        let n = ((qy * qy + qx * qx) + qz * qz) + qw * qw;
        let s = TWO / n;
        let ws = qw * s;
        let zs = qz * s;
        let big_w = qw * ws + qz * zs;
        let c1 = ((qy * zs - qx * ws) * u[1] + (big_w - ONE) * u[2]) + (qy * ws + qx * zs) * u[0];
        let sign1 = if 0.0 > c1 { ONE } else { NEG_ONE };
        let sign0 = if 0.0 > c0 { ONE } else { NEG_ONE };
        let sign2 = if c1 * c0 > 0.0 { ONE } else { NEG_ONE };
        let first = w * sign1 * amp;
        let second = w * sign0 * amp;
        let third = w * sign2 * amp * HALF;
        let osc = if group_b { &mut self.b } else { &mut self.a };
        osc[0].u = third + osc[0].u;
        osc[2].u = osc[2].u + second;
        osc[1].u = first + osc[1].u;
        if offsets {
            osc[3].u = second * KICK_OFFSET_GAIN + osc[3].u;
            osc[4].u = first * KICK_OFFSET_GAIN + osc[4].u;
        }
    }

    /// `0x70C160` (ECX = the block, XMM1 = `k`): a recoil. C2.u gets `(draw − 0.5)·k·0.3`, C1.u loses `k`,
    /// and the aim offsets get `(draw − 0.5)·k·0.3·0.025` and `k·0.00375`.
    pub fn recoil(&mut self, k: f32, rng: &mut Lcg) {
        let jitter = centred_draw(rng) * k * RECOIL_KICK;
        self.c[2].u += jitter;
        let yaw = jitter * RECOIL_AIM_YAW;
        self.c[1].u -= k;
        let pitch = k * RECOIL_AIM_PITCH;
        self.aim_yaw = yaw + self.aim_yaw;
        self.aim_pitch = pitch + self.aim_pitch;
    }

    /// `0x70A530` (the new camera's block ← the old one's, at a camera switch): the entries (flags bits 0 to 2),
    /// the count, the six scalars and every oscillator's input and value.
    pub fn inherit(&mut self, old: &Shake) {
        for (dst, src) in self.entries.iter_mut().zip(old.entries.iter()) {
            dst.copy_from(src);
        }
        self.count = old.count;
        self.max_out2 = old.max_out2;
        self.max_out3 = old.max_out3;
        self.aim_yaw = old.aim_yaw;
        self.aim_pitch = old.aim_pitch;
        self.scale = old.scale;
        self.scale2 = old.scale2;
        let mut src = old.clone();
        for (dst, s) in self.oscillators_mut().zip(src.oscillators_mut()) {
            *dst = *s;
        }
    }

    /// `FUN_0070C250(dt, record)` up to its call of `0x824FF0`: ages every entry (an ended one is replaced by the
    /// last and the replacement is aged in the same pass), takes the maxima, four draws into the inputs of the
    /// two A and the two B oscillators of the groups' strengths, steps the 15 oscillators, builds the local
    /// rotation and the offset, and multiplies the third angle's rotation onto `record.quat`. [`apply_pose`] does
    /// the rest.
    pub fn step(&mut self, dt: f32, record: &mut ShakeRecord, rng: &mut Lcg) -> ShakePose {
        let eye = record.pos;
        let mut i: i32 = 0;
        while i < self.count {
            let idx = i as usize;
            let mut entry = self.entries[idx];
            let keep = entry.update(dt, eye, rng);
            self.entries[idx] = entry;
            if !keep {
                let last = self.entries[(self.count - 1) as usize];
                self.entries[idx].copy_from(&last);
                self.count -= 1;
                i -= 1;
            }
            i += 1;
        }
        self.max_out3 = 0.0;
        self.max_out2 = 0.0;
        let count = self.count.max(0) as usize;
        for e in self.entries.iter().take(count) {
            if e.out[1] > self.max_out2 {
                self.max_out2 = e.out[1];
            }
            if e.out[2] > self.max_out3 {
                self.max_out3 = e.out[2];
            }
        }
        let mut strength_a = 0.0f32;
        let mut strength_b = 0.0f32;
        for e in self.entries.iter().take(count) {
            if e.flags & 4 != 0 {
                if e.out[0] > strength_b {
                    strength_b = e.out[0];
                }
            } else if e.out[0] > strength_a {
                strength_a = e.out[0];
            }
        }
        // four draws, in the order the listing consumes them (0x70C3A8–0x70C53C)
        let d1 = centred_draw(rng);
        let d2 = centred_draw(rng);
        let d3 = centred_draw(rng);
        let d4 = centred_draw(rng);
        self.b[1].u = d1 * strength_b * dt * DRAW_SCALE + self.b[1].u;
        self.b[2].u = d2 * strength_b * dt * DRAW_SCALE + self.b[2].u;
        self.a[1].u = d3 * strength_a * dt * DRAW_SCALE * dt * DRAW_SCALE + self.a[1].u;
        self.a[2].u = d4 * strength_a * dt * DRAW_SCALE * dt * DRAW_SCALE + self.a[2].u;
        for o in self.b.iter_mut() {
            o.step_b(dt, rng);
        }
        for k in 0..5 {
            self.a[k].step_a(dt);
            self.c[k].step_c(dt);
        }
        let s = self.scale;
        let mut angle = [0.0f32; 3];
        for (k, ang) in angle.iter_mut().enumerate() {
            *ang = clamp_listing((self.b[k].x + self.a[k].x) * s, -ANGLE_LIMIT, ANGLE_LIMIT);
        }
        // the local rotation, from the identity (0x70C64E–0x70C7CF)
        let (lx, ly, lz, lw) = (0.0f32, 0.0f32, 0.0f32, ONE);
        let (s0, c0) = half_angle(self.c[0].x + angle[0]);
        let a = lw * c0 - lz * s0;
        let b = ly * s0 + lx * c0;
        let c = ly * c0 - lx * s0;
        let d = lw * s0 + lz * c0;
        let (s1, c1) = half_angle(self.c[1].x + angle[1]);
        let e = a * c1 - s1 * b;
        let f = c1 * b + a * s1;
        let g = d * s1 + c * c1;
        let h = d * c1 - c * s1;
        let local = [f, g, h, e];
        // the third angle onto the record's quaternion (0x70C7F1–0x70C89E)
        let (s2, c2) = half_angle(self.c[2].x + angle[2]);
        let q = record.quat;
        let (x, y, z, w) = (q[0], q[1], q[2], q[3]);
        record.quat = [c2 * x - s2 * z, c2 * y + s2 * w, c2 * z + s2 * x, c2 * w - s2 * y];
        // the offset (0x70C8A3–0x70C95A)
        let ox = clamp_listing(self.b[3].x * s + self.a[3].x * s, -OFFSET_LIMIT, OFFSET_LIMIT);
        let oy = clamp_listing(self.b[4].x * s + self.a[4].x * s, -OFFSET_LIMIT, OFFSET_LIMIT);
        let oz = clamp_listing(s * 0.0 + s * 0.0, -OFFSET_LIMIT, OFFSET_LIMIT);
        ShakePose { offset: [ox + 0.0, 0.0 + oy, 0.0 + oz], local }
    }

    /// `FUN_0070C250`: [`Shake::step`] then [`apply_pose`].
    pub fn update(&mut self, dt: f32, record: &mut ShakeRecord, rng: &mut Lcg) {
        let pose = self.step(dt, record, rng);
        apply_pose(record, &pose);
    }
}

/// `FUN_00824FF0` and the copy-back `0x70C973`–`0x70C9BF`: the record's position moves by the offset rotated by
/// the normalised record quaternion (`D3DXQuaternionNormalize`, `D3DXMatrixRotationQuaternion`,
/// `D3DXVec3TransformNormal`: `mercs2_core::d3dx`), the quaternion becomes `record.quat ⊗ local`
/// (`0x825051`–`0x82515E`, explicit SSE), and the change counter is incremented.
pub fn apply_pose(record: &mut ShakeRecord, pose: &ShakePose) {
    use mercs2_core::d3dx::{matrix_rotation_quaternion, quaternion_normalize, vec3_transform_normal};
    let m3 = matrix_rotation_quaternion(quaternion_normalize(record.quat));
    let m = [
        m3[0][0], m3[0][1], m3[0][2], 0.0, m3[1][0], m3[1][1], m3[1][2], 0.0, m3[2][0], m3[2][1], m3[2][2], 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let moved = vec3_transform_normal(pose.offset, &m);
    let (p, q, r, s) = (record.quat[0], record.quat[1], record.quat[2], record.quat[3]);
    let (a, b, c, d) = (pose.local[0], pose.local[1], pose.local[2], pose.local[3]);
    let w = s * d - p * a - q * b - r * c;
    let x = a * s + p * d - r * b + c * q;
    let y = r * a + b * s + q * d - c * p;
    let z = r * d - q * a + b * p + c * s;
    record.pos = [record.pos[0] + moved[0], record.pos[1] + moved[1], record.pos[2] + moved[2]];
    record.quat = [x, y, z, w];
    record.counter = record.counter.wrapping_add(1);
}

/// The ring of camera messages (`0x11C2B68`) holds at most this many records; `0x4BDC60` drops a record posted
/// to a full ring (`0x4BDC82`).
pub const RING_CAP: usize = 100;

/// A camera message as `0x4BDC60` records it (0x24 bytes): the first 0x10 bytes are the look record
/// ([`CameraRecord`]: `h0`, `h1`, `id`, `f1`), then `f2` (+0x10), the position (+0x14) and the key (+0x20).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraPost {
    pub record: crate::vehicle::controls::CameraRecord,
    pub f2: f32,
    pub pos: [f32; 3],
    pub key: u32,
}

/// The shake ids the base handler `0x713E7E` answers (`pandemic_hash_m2` of the name equals the id).
pub mod id {
    /// `ShakeCameraMedium`.
    pub const MEDIUM: u32 = 0x206D_784D;
    /// `ShakeCameraHard`.
    pub const HARD: u32 = 0xB873_D37F;
    /// `ShakeCameraMediumRandom`.
    pub const MEDIUM_RANDOM: u32 = 0xCF06_7508;
    /// `ShakeCameraHardRandom`.
    pub const HARD_RANDOM: u32 = 0x381F_F87E;
    /// `ShakeCameraConstantly`.
    pub const CONSTANT: u32 = 0x59D3_6EFD;
    /// `ShakeCameraConstantlyRandom`.
    pub const CONSTANT_RANDOM: u32 = 0xDD4D_4018;
    /// `StopShakeCameraConstantly`.
    pub const STOP: u32 = 0xE140_E01D;
    /// Posted by the weapon fire path (`0x51EB4C`); a camera of type 4 (binoculars) answers it with a recoil.
    pub const RECOIL: u32 = 0xD2E2_00D7;
    /// Posted by the hit on a character (`0x530EF2`): a kick scaled by the victim's `ControllerPlayer`.
    pub const HIT: u32 = 0xEC12_EB61;
    /// The same in group B (no PC poster found).
    pub const HIT_RANDOM: u32 = 0xDB4B_1D8C;
}

/// What the base handler reads of its camera: the eye record (`cam + 0x24`, quaternion at `+0x10`) and the
/// class type (`vt + 0x2C`: car 8, helicopter 7, human 6, binoculars 4, tank 10, ragdoll 11, script 13).
#[derive(Clone, Copy, Debug)]
pub struct HandlerCamera {
    pub eye: [f32; 3],
    pub quat: [f32; 4],
    pub class_type: u32,
}

/// The pump's filter (`0x70F330`): a record reaches a camera when its `h0` is 0 or names the object the camera
/// follows (`cam + 0x20`). The camera's `+0x1C`, the filter's other candidate, is not read.
pub fn post_reaches(h0: u32, followed: u32) -> bool {
    h0 == 0 || h0 == followed
}

/// `[0xB9854C]`: the hit kick's gain.
const HIT_GAIN: f32 = B_NOISE;

impl Shake {
    /// The base handler's shake ids (`0x713E7E`–`0x71409C`, past the forwarder `0x54B351`): `enabled` is the
    /// byte `[0xCFE8E7]` (the setting of key `0x3489AC75`, 1 in all five captures); with it clear no id is
    /// handled. `controller_player(h0)` is `[ControllerPlayer(h0) + 4]` (`0x5857E0` on the pool `0x17BCEF8`),
    /// `None` for an object without one; an error when the caller cannot answer.
    pub fn handle(
        &mut self,
        post: &CameraPost,
        cam: &HandlerCamera,
        enabled: bool,
        controller_player: &dyn Fn(u32) -> Result<Option<f32>, String>,
        rng: &mut Lcg,
    ) -> Result<(), String> {
        if !enabled {
            return Ok(());
        }
        let (f1, f2, pos, key) = (post.record.value, post.f2, post.pos, post.key);
        let timed = |s: &mut Shake, offsets: bool, group_b: bool| {
            s.kick(pos, cam.eye, cam.quat, f1, offsets, group_b);
            s.add(0, cam.eye, pos, ONE, f1, false, group_b);
        };
        match post.record.id {
            id::MEDIUM => timed(self, false, false),
            id::HARD => timed(self, true, false),
            id::MEDIUM_RANDOM => timed(self, false, true),
            id::HARD_RANDOM => timed(self, true, true),
            id::CONSTANT => self.add(key, cam.eye, pos, f2, f1, true, false),
            id::CONSTANT_RANDOM => self.add(key, cam.eye, pos, f2, f1, true, true),
            id::STOP => self.remove(key),
            id::RECOIL => {
                if cam.class_type == 4 {
                    self.recoil(f1, rng);
                }
            }
            id::HIT | id::HIT_RANDOM => {
                let scaled = match controller_player(post.record.h0)? {
                    Some(k) => k * f1,
                    None => f1,
                };
                self.kick(pos, cam.eye, cam.quat, scaled * HIT_GAIN, true, post.record.id == id::HIT_RANDOM);
            }
            _ => {}
        }
        Ok(())
    }
}

/// The view the camera record makes: the record's quaternion's rotation (`D3DXMatrixRotationQuaternion`) as the
/// camera-to-world basis (rows right, up, forward), the position as its translation, inverted.
pub fn view_from_record(rec: &ShakeRecord) -> mercs2_core::glam::Mat4 {
    let m = mercs2_core::d3dx::matrix_rotation_quaternion(rec.quat);
    let c2w = [
        m[0][0], m[0][1], m[0][2], 0.0, m[1][0], m[1][1], m[1][2], 0.0, m[2][0], m[2][1], m[2][2], 0.0, rec.pos[0], rec.pos[1], rec.pos[2], 1.0,
    ];
    mercs2_core::glam::Mat4::from_cols_array(&c2w).inverse()
}

/// `view` after the camera's shake pass (`FUN_0070C250` on the record `cam + 0x44`, which the view is built from):
/// the record is the collided eye and `view`'s rotation ([`crate::camera::view_rotation`]); the block moves it and
/// the view is rebuilt from it. The record's change counter has no reader in the port.
pub fn shaken_view(shake: &mut Shake, view: &mercs2_core::glam::Mat4, dt: f32, rng: &mut Lcg) -> mercs2_core::glam::Mat4 {
    let eye = view.inverse().w_axis;
    let mut rec = ShakeRecord { pos: [eye.x, eye.y, eye.z], counter: 0, quat: crate::camera::view_rotation(view) };
    shake.update(dt, &mut rec, rng);
    view_from_record(&rec)
}
