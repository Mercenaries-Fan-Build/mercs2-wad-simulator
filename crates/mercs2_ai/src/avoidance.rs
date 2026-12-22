//! Local obstacle avoidance: the agent's block at `+0x918` (0x48 bytes) and the stage the steer `FUN_0056A110`
//! runs its move vector through, `FUN_0055D860`, with the helpers it calls: `0x55D5E0` (turn the block's
//! direction toward the move), `0x55D310` (step along a found side), `0x55D090` / `0x55D0F0` (take a direction
//! or a point), `0x55D1F0` (place the side point), `0x55C450` (box the way ahead and pick a side around what is
//! in it) and `0x55CDD0` (sweep for a free heading). Every body is the PC pc-v10 bytes, ported in their
//! instruction order: SSE arithmetic in `f32`, the x87 stretches (main-thread FCW `0x027F`, 53-bit) in `f64`
//! rounded where the code stores a float. The x360 twins (`FUN_822C38C8`, `FUN_822C2908`, `FUN_822C30B0`,
//! `FUN_822C32E0`, `FUN_822C33B0`, `FUN_822C34B8`, `FUN_822C36E8`) are reading aids only; their flag bits sit
//! in other positions.
//!
//! Three callees are SecuROM VM entries in both PC builds (pc-v10 and pc-v11) and reach the world; they come
//! through [`AvoidanceWorld`]: the ledge test `0x57C2E0`, the probe `0x55AD10` and the box silhouette
//! `0x57A830`. The world box query `0x404630` is [`mercs2_core::WorldBoxQuery`].
//!
//! Spec: [`ai_runtime/steer_spec.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/ai_runtime/steer_spec.md).

use mercs2_core::d3dx::{matrix_rotation_quaternion, matrix_to_quaternion, quaternion_normalize, vec3_transform_normal};
use mercs2_core::glam::Vec3;
use mercs2_core::sine::{axis_angle, sine};
use mercs2_core::x86::{cvttsd2si, cvttss2si};
use mercs2_core::{BoxPenetrations, WorldBox};

use crate::nav::Avoidance;

/// `+0x44` bit 2: the stage runs (`0x55D860` returns at once when it is clear).
pub const AVOID_ENABLED: u8 = 0x04;
/// `+0x44` bit 1: set by `0x55D090` and `0x55D0F0`, cleared by `0x55CDD0` when its sweep passes 0.9π and with
/// `0xDC` by `0x55D860`; while set the stage scales the move by 0.6 and runs the side step.
pub const AVOID_DETOUR: u8 = 0x02;
/// `+0x44` bit 4: set by `0x55D0F0` (with `+0x10` a point) and `0x55CDD0`, cleared by `0x55D090` (with `+0x10` a
/// direction) and by `0x55D860` when the box finds nothing with bit 1 set, no turn taken and `+0x38` not above 0.
pub const AVOID_TARGET_POINT: u8 = 0x10;
/// `+0x44` bit 5: set by `0x55C450` when the ledge test answers below −2.0 and by `0x55CDD0` when its sweep passes
/// 0.9π; `0x55D860` clears it when `+0x34` is negative and zeroes the move while it stays set.
pub const AVOID_STOP: u8 = 0x20;
/// `+0x44` bit 3: no function of the stage sets it; while it is set `0x55D860` returns at once without bit 1, and
/// with bit 1 scales the move by 0 (unless the held point test at `0x55D943` sends it back first).
pub const AVOID_HOLD: u8 = 0x08;
/// `+0x44` bit 0: set by `0x55D310`, cleared by `0x55D1F0` when its probe misses and with `0xDC` by `0x55D860`.
pub const AVOID_SIDE_PLACED: u8 = 0x01;

/// The layer mask of the box `0x55C450` queries (`mov [esp+0x40], 0x6228651E` at `0x55C970`).
pub const AVOID_BOX_MASK: u32 = 0x6228_651E;

/// What `0x55D860` and its helpers read of the agent (`[block + 0]`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AvoidAgent {
    /// `+0x27C`
    pub entity: u32,
    /// `+0x39C`: the vehicle ridden (0 on foot); the box owner it names is skipped.
    pub vehicle: u32,
    /// `+0x280`
    pub pos: [f32; 3],
    /// `+0x290`: the orientation (x, y, z, w).
    pub quat: [f32; 4],
    /// `+0x2A0`
    pub box_min: [f32; 3],
    /// `+0x2AC`
    pub box_max: [f32; 3],
    /// `+0x388`: a unit vector (near +Y on every human of the mid-mission capture); `0x55C450` lifts the move to
    /// be perpendicular to it and hands it to the silhouette.
    pub normal: [f32; 3],
    /// `+0x508`: subtracted from `+0x38` (`0x55DA9B`); times 2π it is the turn angle `0x55D5E0` gets (`0x55DA74`).
    /// 0 on every human of the mid-mission capture.
    pub dt: f32,
}

/// The block at agent `+0x918`. `+0x00` is the agent pointer ([`AvoidAgent`]); the rest as the exe lays it out.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct AvoidBlock {
    /// `+0x04`: the held direction (a unit vector `0x55D090` / `0x55D0F0` / `0x55D5E0` write).
    pub dir: [f32; 3],
    /// `+0x10`: the held target: a point when [`AVOID_TARGET_POINT`] is set, else a direction.
    pub target: [f32; 3],
    /// `+0x1C`: the side point.
    pub side_point: [f32; 3],
    /// `+0x28`: the side point before the last step of `0x55D310`.
    pub prev_side_point: [f32; 3],
    /// `+0x34` (the name is the port's): −1, 0.2, 0.3, 1.5 or 3.0 when written here; no function of the stage
    /// counts it.
    pub hold: f32,
    /// `+0x38`: the turn budget `0x55D860` counts down by the frame time.
    pub turn: f32,
    /// `+0x3C` (the name is the port's): written 0 by `0x55D090` / `0x55D0F0`, read against 2.0 by `0x55C450`;
    /// no function of the stage counts it.
    pub age: f32,
    /// `+0x40`: bits 0..2 are the side (read sign-extended, `shl 0x1D; sar 0x1D`); the other bits are kept.
    pub word40: u32,
    /// `+0x44` (the byte; the u32's upper bytes are not touched here).
    pub flags: u8,
}

/// The ledge test, the probe and the box silhouette (SecuROM VM bodies on PC), the box query, and the two
/// questions `0x55C450` asks of each box owner.
pub trait AvoidanceWorld {
    /// `0x57C2E0` (ESI = `from`, cdecl `(&to, &out, 0)`): `Some(out)` when it returns true.
    fn ledge(&mut self, from: [f32; 3], to: [f32; 3]) -> Result<Option<f32>, String>;
    /// `0x55AD10` (EDI = the agent, stdcall `(heading, distance, &out)`): `Some(out[5])` when it returns true
    /// (word 5 of its record, `+0x14`, the only word the PC callers read).
    fn probe(&mut self, agent: &AvoidAgent, heading: f32, distance: f32) -> Result<Option<f32>, String>;
    /// `0x404630`.
    fn box_penetrations(&mut self, q: &WorldBox) -> Result<BoxPenetrations, String>;
    /// `0x665AF0` (EDI = guid): whether the guid has a transform record (its output is not read by `0x55C450`).
    fn has_transform(&mut self, guid: u32) -> Result<bool, String>;
    /// `0x57A830` (EAX = guid, cdecl `(&pos, &normal, margin, &a, &b, 0, 0)`): `Some((a, b))` when it returns 2;
    /// any other return sends `0x55C450` to the sweep `0x55CDD0`.
    fn silhouette(&mut self, guid: u32, pos: [f32; 3], normal: [f32; 3], margin: f32) -> Result<Option<([f32; 3], [f32; 3])>, String>;
}

/// `0xB977F8` = 1e-4
const EPS: f32 = f32::from_bits(0x38D1_B717);
/// `0xBEAA2C` = −0.0, the sign flip every helper subtracts from.
const NEG0: f32 = -0.0;
/// 2π (`0x40C90FDB` at `0xBEAB58`, `0xD69AC0`, `0xD2FA5C`, `0xDFCB90`).
const TWO_PI: f32 = f32::from_bits(0x40C9_0FDB);
/// π (`0xB9285C`), π/2 (`0xDF5828`), −π (`0xBEACDC`), 1/2π (`0x17D40B8`).
const PI: f32 = f32::from_bits(0x4049_0FDB);
const HALF_PI: f32 = f32::from_bits(0x3FC9_0FDB);
const NEG_PI: f32 = f32::from_bits(0xC049_0FDB);
const INV_TWO_PI: f32 = f32::from_bits(0x3E22_F983);
/// `0xBEA9A8` = 8192, the sine table's length as a float.
const TABLE: f32 = 8192.0;
const C_0_2: f32 = f32::from_bits(0x3E4C_CCCD);
const C_0_3: f32 = f32::from_bits(0x3E99_999A);
const C_0_4: f32 = f32::from_bits(0x3ECC_CCCD);
const C_0_6: f32 = f32::from_bits(0x3F19_999A);
const C_0_7: f32 = f32::from_bits(0x3F33_3333);
const C_0_9: f32 = f32::from_bits(0x3F66_6666);
const C_1_3: f32 = f32::from_bits(0x3FA6_6666);
const C_1_4: f32 = f32::from_bits(0x3FB3_3333);
const C_0_15: f32 = f32::from_bits(0x3E19_999A);
/// `0xBEAED8` = 0.942477882 (0.3π): the turn step toward the move after a missed side (`0x55DC44`).
const SIDE_TURN: f32 = f32::from_bits(0x3F71_463B);
/// `0xBEAED4` = 0.2π: the sweep's first step; `0xBEB71C` = 0.02π its smallest; `0xBEB720` = 0.9π its limit.
const SWEEP_STEP: f32 = f32::from_bits(0x3F20_D97C);
const SWEEP_MIN: f32 = f32::from_bits(0x3D80_ADFD);
const SWEEP_LIMIT: f32 = f32::from_bits(0x4034_F4AB);

/// `0x401740`: `fld dword; fsqrt` at 53 bits.
fn sqrt53(s: f32) -> f64 {
    f64::from(s).sqrt()
}

/// MSVCR80 `__libm_sse2_atan2` through `0xA74B6C` (y in xmm0, x in xmm1, both from `cvtps2pd`), stored with
/// `cvtsd2ss`. A NaN operand gives the NaN itself, quieted: y's when y is a NaN, else x's (`00823d00.vec`, the rows
/// with a NaN z or x: the exe's sign and payload are y's or x's, not the sign the host libm gives).
fn atan2(y: f32, x: f32) -> f32 {
    if y.is_nan() {
        return f32::from_bits(y.to_bits() | 0x0040_0000);
    }
    if x.is_nan() {
        return f32::from_bits(x.to_bits() | 0x0040_0000);
    }
    f64::from(y).atan2(f64::from(x)) as f32
}

/// `0x407840`: `fld dword; fstp qword; call floor` (MSVCR80), the result left in st0.
fn floor64(x: f32) -> f64 {
    f64::from(x).floor()
}

/// The angle wrap into [−π, π) as `0x822CB0` and the inline copies run it: `(x + π)·(1/2π)` in SSE, floored,
/// times 2π and subtracted from `x` on the x87 stack. The x87 value; the callers store it as they need.
fn wrap64(x: f32) -> f64 {
    f64::from(x) - floor64((x + PI) * INV_TWO_PI) * f64::from(TWO_PI)
}

/// `0x401630` (ESI = out, EDI = v): the unit vector, zero when the length is.
fn normalize(v: [f32; 3]) -> [f32; 3] {
    let s = (v[0] * v[0] + v[1] * v[1]) + v[2] * v[2];
    let r = sqrt53(s);
    if r == 0.0 {
        return [0.0; 3];
    }
    let inv = 1.0 / r as f32;
    [v[0] * inv, inv * v[1], inv * v[2]]
}

/// `0x40DFD0` (ESI = out, EDI = v): the unit vector of v's XZ part, zero when its length is.
fn normalize_xz(v: [f32; 3]) -> [f32; 3] {
    let s = v[0] * v[0] + v[2] * v[2];
    let r = sqrt53(s);
    if r == 0.0 {
        return [0.0; 3];
    }
    let inv = 1.0 / r as f32;
    [v[0] * inv, 0.0, inv * v[2]]
}

/// `−0 − a` as the exe's `subss` gives it: a NaN `a` is the result itself, quieted, with its sign. The port's `NEG0 - a` for
/// a NaN is LLVM's `-a`, which flips the sign, so the heading's two negations go through this (`00823d00.vec`, rows with
/// a NaN x or z: the exe's NaN keeps its sign through both).
use mercs2_core::d3dx::neg_zero_minus as neg0_minus;

/// `0x823D00` (EAX = v): the heading of v, `−0 − atan2(−0 − x, z)`, the atan2 skipped (0) when both are zero.
fn heading(v: [f32; 3]) -> f32 {
    let nx = neg0_minus(v[0]);
    let z = v[2];
    let r = if z == 0.0 && nx == 0.0 { 0.0 } else { atan2(nx, z) };
    neg0_minus(r)
}

/// `0x823BC0` (EAX = q): the yaw of a quaternion. k = 2 / |q|², a = x·(z·k) + y·(w·k), b = (z·(z·k) + w·(w·k)) − 1;
/// 0 when both equal the zero vector at `0x1176710` (zero in the image and the captures) or zero, else
/// atan2(a, b).
fn quat_yaw(q: [f32; 4]) -> f32 {
    let [x, y, z, w] = q;
    let s = ((x * x + y * y) + z * z) + w * w;
    let k = 2.0 / s;
    let (zk, wk) = (z * k, w * k);
    let a = x * zk + y * wk;
    let b = (z * zk + w * wk) - 1.0;
    if a == 0.0 && b == 0.0 {
        0.0
    } else {
        atan2(a, b)
    }
}

/// The table entry of a heading as `0x823C90`, `0x55D1F0`, `0x55D310` compute it: `cvttss2si((8192 / 2π)·h + 0.5)`.
fn heading_index(h: f32) -> i32 {
    cvttss2si((TABLE / TWO_PI) * h + 0.5)
}

/// `(sine(i), cosine(i))` of a table index: `sine[i]` and `−0 − sine[i − 0x800]`.
fn sin_cos(i: i32) -> (f32, f32) {
    (sine(i as u32), NEG0 - sine(i.wrapping_sub(0x800) as u32))
}

/// `0x823C90`: the unit XZ direction of a heading, `(sin, 0, cos)` from the table.
pub fn heading_dir(h: f32) -> [f32; 3] {
    let (s, c) = sin_cos(heading_index(h));
    [s, 0.0, c]
}

/// `pos + (s·d, d·0, c·d)`: the point at distance `d` along a table heading, as `0x55D1F0`, `0x55D310` and
/// `0x55CDD0` add it.
fn point_along(pos: [f32; 3], s: f32, c: f32, d: f32) -> [f32; 3] {
    [pos[0] + s * d, pos[1] + d * 0.0, pos[2] + c * d]
}

/// `0x435030` (EDI = q, ESI = out): the exe's quaternion normalise: (0, 0, 0, 1) when |q|² < 1e-4, else each
/// component times `1 / sqrt(|q|²)` on the x87 stack.
fn quat_normalize_435030(q: [f32; 4]) -> [f32; 4] {
    let [x, y, z, w] = q;
    let s = ((x * x + y * y) + z * z) + w * w;
    if EPS > s {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let r = 1.0 / sqrt53(s);
    let m = |c: f32| (f64::from(c) * r) as f32;
    [m(x), m(y), m(z), m(w)]
}

/// A 3×3 rotation as the D3DX 4×4 row-major matrix `D3DXMatrixRotationQuaternion` writes (column 3 and row 3
/// of the rotation part zero, `_44` = 1).
fn rotation16(r: [[f32; 3]; 3]) -> [f32; 16] {
    [r[0][0], r[0][1], r[0][2], 0.0, r[1][0], r[1][1], r[1][2], 0.0, r[2][0], r[2][1], r[2][2], 0.0, 0.0, 0.0, 0.0, 1.0]
}

/// `0x8234C0` (EAX = q, ESI = out, arg = v): v rotated by q: `D3DXQuaternionNormalize`,
/// `D3DXMatrixRotationQuaternion`, row 3 set to (0, 0, 0, 1), `D3DXVec3TransformNormal`.
fn rotate_by(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let m = rotation16(matrix_rotation_quaternion(quaternion_normalize(q)));
    vec3_transform_normal(v, &m)
}

/// The side in `+0x40` bits 0..2, sign-extended (`shl 0x1D; sar 0x1D`).
fn side_of(word40: u32) -> i32 {
    ((word40 << 29) as i32) >> 29
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// The agent ctor's `+0x34` (x360 `DAT_82DE896C` = −1.0) and `+0x3C` (x360 `DAT_820BAEEC` = 10.0).
pub const RESET_HOLD: f32 = -1.0;
pub const RESET_AGE: f32 = 10.0;

impl AvoidBlock {
    /// The block's writes in the agent ctor (body from x360 `FUN_822BDAD0`; `+0x918` there is the agent pointer):
    /// `+0x34` [`RESET_HOLD`], `+0x38` 0, `+0x3C` [`RESET_AGE`], the side in `+0x40` bits 0..2 cleared (x360
    /// `& 0x1FFFFFFF`, bits mirrored), and in `+0x44` [`AVOID_SIDE_PLACED`], [`AVOID_DETOUR`] and [`AVOID_STOP`]
    /// cleared (x360 `& 0x3B`, the `0xDC` mask `0x55D860` also uses). The ctor leaves the points, the other bits of
    /// `+0x40` and [`AVOID_ENABLED`], [`AVOID_HOLD`] and [`AVOID_TARGET_POINT`] as they are.
    pub fn reset(&mut self) {
        self.hold = RESET_HOLD;
        self.turn = 0.0;
        self.age = RESET_AGE;
        self.word40 &= !0x7;
        self.flags &= 0xDC;
    }

    /// `FUN_0055D860` (block in the stack argument, the move vector in EAX): rewrite the move vector.
    pub fn update(&mut self, agent: &AvoidAgent, v: &mut [f32; 3], world: &mut dyn AvoidanceWorld) -> Result<(), String> {
        if self.flags & AVOID_ENABLED == 0 {
            return Ok(());
        }
        if self.flags & AVOID_STOP != 0 {
            if self.flags & AVOID_TARGET_POINT == 0 {
                let n = normalize(*v);
                let d = (self.target[2] * n[2] + self.target[1] * n[1]) + self.target[0] * n[0];
                if C_0_9 > d {
                    self.flags &= 0xDC;
                    self.word40 &= !7;
                    self.hold = -1.0;
                    self.turn = 0.0;
                }
            }
            if 0.0 > self.hold {
                self.flags &= 0xDF;
            }
            if self.flags & AVOID_STOP != 0 {
                // `[0x11766F0..0x11766F8]`: the global zero vector (zero in the image and the captures).
                *v = [0.0; 3];
            }
        }
        if self.flags & AVOID_HOLD != 0 {
            if self.flags & AVOID_DETOUR == 0 {
                return Ok(());
            }
            if self.flags & AVOID_TARGET_POINT != 0 {
                let a = self.dir[2] * (agent.pos[2] - self.target[2]) + self.dir[0] * (agent.pos[0] - self.target[0]);
                let b = (self.dir[2] * v[2] + v[0] * self.dir[0]) * -0.5;
                if !(a > b) {
                    return Ok(());
                }
            }
            *v = [v[0] * 0.0, v[1] * 0.0, v[2] * 0.0];
            return Ok(());
        }
        let mut side_out = 0i32;
        let mut ahead = self.flags & AVOID_DETOUR == 0 && 0.0 >= self.hold;
        let mut turned = false;
        let len = sqrt53((v[1] * v[1] + v[0] * v[0]) + v[2] * v[2]) as f32;
        let inv = 1.0 / (len + EPS);
        *v = [v[0] * inv, inv * v[1], v[2] * inv];
        if self.turn > 0.0 && self.turn_toward(v, agent.dt * TWO_PI) {
            self.turn -= agent.dt;
            if 0.0 >= self.turn {
                self.flags &= 0xDC;
                self.word40 &= !7;
                self.hold = -1.0;
                self.turn = 0.0;
            }
        }
        'tail: {
            if self.flags & AVOID_DETOUR == 0 {
                break 'tail;
            }
            if self.flags & AVOID_TARGET_POINT != 0 {
                let a = self.dir[2] * (self.target[2] - agent.pos[2]) + self.dir[0] * (self.target[0] - agent.pos[0]);
                if f32::from_bits(0xBE99_999A) > a {
                    ahead = true;
                    break 'tail;
                }
            }
            if self.hold > 0.0 {
                turned = true;
                *v = self.dir;
                break 'tail;
            }
            ahead = true;
            if !(0.0 >= self.turn) {
                break 'tail;
            }
            let side = side_of(self.word40);
            let mut h = if side == 0 {
                heading(*v)
            } else {
                let h0 = heading(self.dir);
                let k = if side == 1 { HALF_PI } else { NEG0 - HALF_PI };
                wrap64(k + h0) as f32
            };
            if self.step_side(agent, (agent.box_max[0] - agent.box_min[0]) * C_0_7 + C_0_3, &mut h, world)? {
                *v = heading_dir(h);
                self.take_direction(*v);
                turned = true;
            } else {
                self.side_point = agent.pos;
                if self.word40 & 7 != 0 {
                    self.turn_toward(v, SIDE_TURN);
                    *v = self.dir;
                }
            }
        }
        let scale = if self.flags & AVOID_DETOUR != 0 { len * C_0_6 } else { len };
        *v = [v[0] * scale, scale * v[1], v[2] * scale];
        if ahead {
            let q = [v[0] * 1.5, v[1] * 1.5, v[2] * 1.5];
            let found = self.box_ahead(agent, q, &mut side_out, world)?;
            if !found && !turned && self.flags & AVOID_DETOUR != 0 && 0.0 >= self.turn {
                self.flags &= 0xEF;
                self.turn = C_0_2;
            }
            self.hold = if self.flags & AVOID_DETOUR != 0 { C_0_2 } else { C_0_3 };
        }
        if self.word40 & 7 == 0 && side_out != 0 {
            self.place_side(agent, side_out, world)?;
        }
        Ok(())
    }

    /// `0x55D5E0` (block, angle; EAX = v): when the held direction is within `angle` of v (dot > cos angle,
    /// read from the table), take v's unit vector and return true; else rotate the held direction by `angle`
    /// toward it about their cross product (flipped when a side is set and its y is negative; +Y when they are
    /// parallel; the angle negated unless the side is 1) and return false.
    fn turn_toward(&mut self, v: &[f32; 3], angle: f32) -> bool {
        let n = normalize(*v);
        let d = (self.dir[2] * v[2] + self.dir[1] * v[1]) + self.dir[0] * v[0];
        let i = cvttss2si((TABLE / TWO_PI) * angle + 0.5).wrapping_sub(0x800);
        let c = NEG0 - sine(i as u32);
        if d > c {
            self.dir = n;
            return true;
        }
        let [dx, dy, dz] = self.dir;
        let cx = dz * n[1] - dy * n[2];
        let cy = dx * n[2] - dz * n[0];
        let cz = dy * n[0] - dx * n[1];
        let s2 = (cz * cz + cy * cy) + cx * cx;
        let axis = if s2 > 0.0 {
            let r = 1.0 / sqrt53(s2);
            let ax = (f64::from(cx) * r) as f32;
            let ay = (f64::from(cy) * r) as f32;
            let az = (r * f64::from(cz)) as f32;
            if self.word40 & 7 != 0 && 0.0 > ay {
                [NEG0 - ax, NEG0 - ay, NEG0 - az]
            } else {
                [ax, ay, az]
            }
        } else {
            [0.0, 1.0, 0.0]
        };
        let a = if self.word40 & 7 == 1 { angle } else { NEG0 - angle };
        self.dir = rotate_by(axis_angle(axis, a), self.dir);
        false
    }

    /// `0x55D090` (block; EAX = v): hold v as the target direction, clear the point bit, set the detour, zero
    /// `+0x3C` and `+0x38`, and hold v's unit vector.
    fn take_direction(&mut self, v: [f32; 3]) {
        self.target = v;
        self.flags = (self.flags & 0xEF) | AVOID_DETOUR;
        self.age = 0.0;
        self.turn = 0.0;
        self.dir = normalize(v);
    }

    /// `0x55D0F0` (ESI = block, EAX = p): hold p as the target point, set the point and detour bits, zero `+0x3C`
    /// and `+0x38`, and hold the unit vector from the agent to p.
    fn take_point(&mut self, agent: &AvoidAgent, p: [f32; 3]) {
        self.target = p;
        self.flags |= AVOID_TARGET_POINT | AVOID_DETOUR;
        self.age = 0.0;
        self.turn = 0.0;
        let dz = p[2] - agent.pos[2];
        let dx = p[0] - agent.pos[0];
        let dy = p[1] - agent.pos[1];
        let r = sqrt53((dz * dz + dx * dx) + dy * dy);
        self.dir = if r == 0.0 {
            [0.0; 3]
        } else {
            let inv = 1.0 / r as f32;
            [inv * dx, inv * dy, dz * inv]
        };
    }

    /// `0x55D1F0` (ESI = block, arg = side): probe 2 m along the agent's yaw; on a hit place the side point at the
    /// hit distance and keep the side, else clear the placed bit and the side.
    fn place_side(&mut self, agent: &AvoidAgent, side: i32, world: &mut dyn AvoidanceWorld) -> Result<(), String> {
        let h = quat_yaw(agent.quat);
        if let Some(d) = world.probe(agent, h, 2.0)? {
            let (s, c) = sin_cos(heading_index(h));
            self.side_point = point_along(agent.pos, s, c, d);
            self.word40 ^= (self.word40 ^ side as u32) & 7;
            return Ok(());
        }
        self.flags &= 0xFE;
        self.word40 ^= self.word40 & 7;
        Ok(())
    }

    /// `0x55D310` (block, width, &h): with a side set, probe `1.3·width` along `h`; on a hit move the side point
    /// to the hit, then aim `h` at the point `5·width` past the foot of the agent on the line through the old and
    /// new side points (offset `width` to the side's hand). False without a side or a hit.
    fn step_side(&mut self, agent: &AvoidAgent, width: f32, h: &mut f32, world: &mut dyn AvoidanceWorld) -> Result<bool, String> {
        if self.word40 & 7 == 0 {
            return Ok(false);
        }
        let Some(d) = world.probe(agent, *h, width * C_1_3)? else {
            return Ok(false);
        };
        let (s, c) = sin_cos(heading_index(*h));
        self.prev_side_point = self.side_point;
        self.side_point = point_along(agent.pos, s, c, d);
        let w5 = width * 5.0;
        self.flags |= AVOID_SIDE_PLACED;
        let n = normalize_xz(sub(self.side_point, self.prev_side_point));
        let mut a = NEG0 - n[2] * width;
        let mut b = n[0] * width;
        if self.word40 & 7 == 2 {
            a = NEG0 - a;
            b = NEG0 - b;
        }
        let ox = self.side_point[0] + a;
        let oz = self.side_point[2] + b;
        let s2 = (n[1] * n[1] + n[2] * n[2]) + n[0] * n[0];
        let ey = agent.pos[1] - self.side_point[1];
        let ez = agent.pos[2] - oz;
        let ex = agent.pos[0] - ox;
        let t = if s2 > 0.0 { ((ey * n[1] + ez * n[2]) + ex * n[0]) / s2 } else { 0.0 };
        let fx = t * n[0] + ox;
        let z = (n[2] * w5 + (n[2] * t + oz)) - agent.pos[2];
        let x = (n[0] * w5 + fx) - agent.pos[0];
        // `0x55D56E..0x55D5B4`: the same `−0 − x`, `atan2` unless z and −x are both zero, `−0 − r` as `0x823D00`.
        let nx = neg0_minus(x);
        let r = if z == 0.0 && nx == 0.0 { 0.0 } else { atan2(nx, z) };
        *h = neg0_minus(r);
        Ok(true)
    }

    /// `0x55C450` (block, &q, &side): the ledge test 2·q ahead; the box ahead along q and up to four of its owners'
    /// silhouettes, picking the corner on the side to take and holding it as the target point (true), or the
    /// sweep `0x55CDD0` when a fifth owner or a silhouette without two corners turns up. False when nothing is in
    /// the way.
    fn box_ahead(&mut self, agent: &AvoidAgent, q: [f32; 3], side_out: &mut i32, world: &mut dyn AvoidanceWorld) -> Result<bool, String> {
        let pos = agent.pos;
        let to = [q[0] * 2.0 + pos[0], pos[1] + q[1] * 2.0, pos[2] + q[2] * 2.0];
        if let Some(drop) = world.ledge(pos, to)? {
            if f32::from_bits(0xC000_0000) > drop {
                self.hold = 1.5;
                self.turn = 0.0;
                self.flags = (self.flags & 0xED) | AVOID_STOP;
                self.target = q;
                *side_out = 0;
                return Ok(true);
            }
        }
        let nrm = agent.normal;
        let qy = if nrm[1] > EPS { (nrm[0] * q[0] + nrm[2] * q[2]) * (-1.0 / nrm[1]) } else { 0.0 };
        let len = sqrt53((q[0] * q[0] + q[2] * q[2]) + qy * qy) as f32;
        let inv = 1.0 / (len + EPS);
        let nq = [inv * q[0], inv * qy, q[2] * inv];
        let yaw = quat_yaw(agent.quat);
        let w = agent.box_max[0] - agent.box_min[0];
        let hgt = agent.box_max[1] - agent.box_min[1];
        let dz = agent.box_max[2] - agent.box_min[2];
        let half_w = w * 0.5;
        let nqz = NEG0 - nq[2];
        let size = [w + C_0_3, hgt - C_0_4, len * C_1_4 + dz];
        let m = (len + 1.0) * 0.5;
        let cy = (((hgt - C_0_4) * 0.5) + (nq[1] * m + pos[1])) + C_0_4;
        let cx = m * nq[0] + pos[0];
        let cz = nq[2] * m + pos[2];
        let r0x = NEG0 - nqz;
        let mnx = NEG0 - nq[0];
        let r1x = mnx * nq[1] - nq[2] * NEG0;
        let r1y = nq[2] * r0x - mnx * nq[0];
        let r1z = nq[0] * NEG0 - nq[1] * r0x;
        let frame = [r0x, NEG0, mnx, 0.0, r1x, r1y, r1z, 0.0, nq[0], nq[1], nq[2], 0.0, cx, cy, cz, 1.0];
        let rot = matrix_rotation_quaternion(quaternion_normalize(quat_normalize_435030(matrix_to_quaternion(&frame))));
        let matrix = [
            [rot[0][0], rot[0][1], rot[0][2], 0.0],
            [rot[1][0], rot[1][1], rot[1][2], 0.0],
            [rot[2][0], rot[2][1], rot[2][2], 0.0],
            [cx, cy, cz, 1.0],
        ];
        let found = world.box_penetrations(&WorldBox { size: Vec3::from_array(size), matrix, layer_mask: AVOID_BOX_MASK })?;
        let mut budget = 4i32;
        // `[esp+0x24]` / `+0x34..`: the best right-hand corner and its point, which starts as the box size
        // (the slot the size was built in); `[esp+0x58]` / `+0x6C..`: the best left-hand corner, whose point slot
        // is not written before the loop.
        let (mut best_b, mut point_b) = (NEG_PI, size);
        let (mut best_a, mut point_a): (f32, Option<[f32; 3]>) = (NEG_PI, None);
        let vehicle = if agent.vehicle != 0 { agent.vehicle } else { agent.entity };
        for owner in &found.owners {
            if owner.guid == agent.entity || owner.guid == vehicle {
                continue;
            }
            if owner_is_terrain(owner.kind) {
                continue;
            }
            if !world.has_transform(owner.guid)? {
                continue;
            }
            let left = budget;
            budget -= 1;
            if left <= 0 {
                return self.sweep(agent, q, side_out, world);
            }
            let Some((a, b)) = world.silhouette(owner.guid, pos, nrm, half_w * 2.0)? else {
                return self.sweep(agent, q, side_out, world);
            };
            let ra = heading(sub(a, pos)) - yaw;
            let wa = wrap64(ra) as f32;
            let rb = yaw - heading(sub(b, pos));
            let wb = wrap64(rb);
            if wb > f64::from(best_b) {
                best_b = wb as f32;
                point_b = b;
            }
            if wa > best_a {
                best_a = wa;
                point_a = Some(a);
            }
        }
        if !(best_a >= 0.0) && !(best_b >= 0.0) {
            return Ok(false);
        }
        let need_a = || point_a.ok_or_else(|| "0x55C450: the left corner's point is read before the loop wrote it (the exe reads an unwritten stack slot)".to_string());
        let mut side = side_of(self.word40);
        *side_out = side;
        if side == 0 {
            let pa = need_a()?;
            let (px, pz) = (pos[0], pos[2]);
            let mut picked = false;
            if self.age > 2.0 {
                let az = pa[2] - pz;
                let ax = pa[0] - px;
                let da2 = az * az + ax * ax;
                let bx = point_b[0] - px;
                let bz = point_b[2] - pz;
                let db2 = bz * bz + bx * bx;
                if 16.0 > db2 && da2 > 100.0 {
                    side = 1;
                    picked = true;
                } else if 16.0 > da2 && db2 > 100.0 {
                    side = 2;
                    picked = true;
                }
            }
            if !picked {
                let sa = (pa[0] - px) * nq[0] + (pa[2] - pz) * nq[2];
                let sb = (point_b[0] - px) * nq[0] + (point_b[2] - pz) * nq[2];
                side = if sa > sb { 2 } else { 1 };
            }
            *side_out = side;
        }
        let p = if side == 1 { point_b } else { need_a()? };
        self.take_point(agent, p);
        Ok(true)
    }

    /// `0x55CDD0` (block, &side; EDX = q): probe along q; on a hit sweep headings to both hands, halving the step
    /// (from 0.2π down to 0.02π) and growing it while the probe keeps hitting, until a free heading is bracketed
    /// (or the offset passes 0.9π: the ledge stop for 3 s); hold the point at q's length along it and give the
    /// side (1 for a negative offset, else 2). False when the first probe misses.
    fn sweep(&mut self, agent: &AvoidAgent, q: [f32; 3], side_out: &mut i32, world: &mut dyn AvoidanceWorld) -> Result<bool, String> {
        let len = sqrt53((q[0] * q[0] + q[1] * q[1]) + q[2] * q[2]) as f32;
        let yaw = if q[2] == 0.0 && q[0] == 0.0 { 0.0 } else { atan2(q[0], q[2]) };
        if world.probe(agent, yaw, len)?.is_none() {
            return Ok(false);
        }
        let mut at = 0.0f32;
        let mut s = SWEEP_STEP;
        let mut d = SWEEP_STEP;
        let mut k = 1.0f32;
        let mut first = true;
        loop {
            let dist = ((1.0 - f64::from(s) * f64::from(C_0_15)) * f64::from(len)) as f32;
            let hit = world.probe(agent, s + yaw, dist)?.is_some();
            let mut halve = None;
            if first {
                let other = world.probe(agent, yaw - s, dist)?.is_some();
                if hit != other {
                    first = false;
                    halve = Some(if hit { (NEG0 - s, NEG0 - d) } else { (s, d) });
                }
            }
            let bracket = match halve {
                None if hit => None,
                None => Some((s, d)),
                Some(b) => Some(b),
            };
            let step = match bracket {
                None => {
                    d *= k;
                    s += d;
                    if s.abs() > SWEEP_LIMIT {
                        self.flags = (self.flags & 0xFD) | AVOID_STOP | AVOID_TARGET_POINT;
                        self.hold = 3.0;
                        self.turn = 0.0;
                        return Ok(true);
                    }
                    d
                }
                // `0x55CF60`: k = 0.5, the bracket's free end at `s1`, the step halved.
                Some((s1, d1)) => {
                    k = 0.5;
                    let half = d1 * 0.5;
                    at = s1;
                    s = s1 - half;
                    d = half;
                    half
                }
            };
            if !(step > SWEEP_MIN) {
                break;
            }
        }
        let h = at + yaw;
        let x = (f64::from(h) - floor64((h + PI) * INV_TWO_PI) * f64::from(TWO_PI)) * (f64::from(TABLE) / f64::from(TWO_PI)) + 0.5;
        // `_ftol2_sse` `0x9EE780` takes its `cvttsd2si` path: `[0x19F9000]` = 1 in the captures.
        let (si, co) = sin_cos(cvttsd2si(x));
        let p = point_along(agent.pos, si, co, len);
        self.take_point(agent, p);
        *side_out = if 0.0 > at { 1 } else { 2 };
        Ok(true)
    }
}

/// The box owner's vtable `+0xB8` in `0x55C450` (`0x55C9D6`; true skips the owner): `mov al,1; ret` (`0x772570`)
/// in `TerrainObject` (`0xBAA0A0`, kind 13) and `LowResTerrainObject` (`0xBA99B8`, kind 15), `xor al,al; ret`
/// (`0x4F2900`) in the other thirteen owner classes, whose kinds (`+0xE0`) are all distinct.
pub fn owner_is_terrain(kind: i32) -> bool {
    kind == 13 || kind == 15
}

/// The steer's stage: the block, the agent and the world it asks, as one [`Avoidance`].
pub struct AgentAvoidance<'a> {
    pub block: &'a mut AvoidBlock,
    pub agent: &'a AvoidAgent,
    pub world: &'a mut dyn AvoidanceWorld,
}

impl Avoidance for AgentAvoidance<'_> {
    fn apply(&mut self, move_vector: &mut Vec3) -> Result<(), String> {
        let mut v = move_vector.to_array();
        self.block.update(self.agent, &mut v, self.world)?;
        *move_vector = Vec3::from_array(v);
        Ok(())
    }
}

/// `0x0055D090` and `0x0055D0F0` against the exe's own bytes: the vectors in `tests/fn_vectors/<va>.vec`, read by the
/// harness (`mercs2_probe fn-vectors`) from the spec beside them. Private items, so the tests live here.
#[cfg(test)]
mod fn_vectors {
    use super::{AvoidAgent, AvoidBlock};
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"))
    }

    fn float(b: &[u8], at: usize) -> f32 {
        f32::from_bits(word(b, at))
    }

    /// The port's block holding every field the exe's block bytes hold (the side points at +0x1C and +0x28, `hold` at +0x34,
    /// the turn, age, the word at +0x40 and the flags byte), so a field the port's item writes and the exe's does not shows.
    fn block_from_bytes(block: &[u8]) -> AvoidBlock {
        let v3 = |at: usize| [float(block, at), float(block, at + 4), float(block, at + 8)];
        AvoidBlock {
            side_point: v3(0x1C),
            prev_side_point: v3(0x28),
            hold: float(block, 0x34),
            turn: float(block, 0x38),
            age: float(block, 0x3c),
            word40: word(block, 0x40),
            flags: block[0x44],
            ..Default::default()
        }
    }

    /// The fields of the block neither function writes are still the exe's bytes, bit for bit.
    fn assert_untouched_fields(b: &AvoidBlock, out: &[u8], case: u32) {
        let bits = |a: [f32; 3]| a.map(f32::to_bits);
        let w3 = |at: usize| [word(out, at), word(out, at + 4), word(out, at + 8)];
        assert_eq!(bits(b.side_point), w3(0x1C), "case {case}: side_point");
        assert_eq!(bits(b.prev_side_point), w3(0x28), "case {case}: prev_side_point");
        assert_eq!(b.hold.to_bits(), word(out, 0x34), "case {case}: hold");
        assert_eq!(b.word40, word(out, 0x40), "case {case}: word40");
    }

    fn is_nan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear. The harness keeps its bits through
    /// `fld m32`, and a real x87 quiets it at the load (Intel's manual, INFERRED: nobody has run it on hardware), so on a
    /// row with one the NaN outputs are compared with the top mantissa bit set on both sides (main, 2026-12-21).
    fn signalling(bits: u32) -> bool {
        is_nan(bits) && bits & 0x0040_0000 == 0
    }

    /// Whether the exe's float output word `exe` and the port's `port` agree. Bit for bit, with two narrow allowances:
    /// on a signalling-NaN row both NaNs are quieted first, and the exe's `0xFFC00000` (the NaN an invalid operation gives
    /// on any x86 processor) equals the port's `0x7FC00000` (what the arm64 machine the tests run on gives for the same
    /// Rust). Nothing else is loosened (main, 2026-12-21 and 2026-12-22).
    fn same(exe: u32, port: u32, signalling_row: bool) -> bool {
        let quiet = |b: u32| if signalling_row && is_nan(b) { b | 0x0040_0000 } else { b };
        let (e, p) = (quiet(exe), quiet(port));
        e == p || (e == 0xFFC0_0000 && p == 0x7FC0_0000)
    }

    /// `0x0055D090`, `take_direction`: the block (its bytes as the exe had them) and the vector v give the held target,
    /// the flags, the age and turn zeroed, and the unit direction. Compared: every field the exe writes (dir at +4, target
    /// at +0x10, turn at +0x38, age at +0x3C, flags at +0x44), and the exe's other bytes are the input's.
    #[test]
    fn fn_0055d090_take_direction() {
        let v = Vectors::parse(include_str!("../tests/fn_vectors/0055d090.vec")).expect("the 0055d090 vectors parse");
        assert_eq!(v.header("function"), Some("0x0055d090"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(!v.cases.is_empty(), "the vectors hold cases");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}: the exe did not return", c.index);
            let block = &c.inputs[0];
            let vin = &c.inputs[1];
            let out = &c.outputs[0];
            let sig = (0..3).any(|k| signalling(word(vin, 4 * k)));
            let mut b = block_from_bytes(block);
            b.take_direction([float(vin, 0), float(vin, 4), float(vin, 8)]);
            for k in 0..3 {
                let dir = (word(out, 4 + 4 * k), b.dir[k].to_bits());
                assert!(same(dir.0, dir.1, sig), "case {}: dir[{k}] exe {:#010x} port {:#010x}", c.index, dir.0, dir.1);
                let tgt = (word(out, 0x10 + 4 * k), b.target[k].to_bits());
                assert!(same(tgt.0, tgt.1, sig), "case {}: target[{k}] exe {:#010x} port {:#010x}", c.index, tgt.0, tgt.1);
            }
            let turn = (word(out, 0x38), b.turn.to_bits());
            assert!(same(turn.0, turn.1, sig), "case {}: turn exe {:#010x} port {:#010x}", c.index, turn.0, turn.1);
            let age = (word(out, 0x3C), b.age.to_bits());
            assert!(same(age.0, age.1, sig), "case {}: age exe {:#010x} port {:#010x}", c.index, age.0, age.1);
            assert_eq!(out[0x44], b.flags, "case {}: flags exe {:#04x} port {:#04x}", c.index, out[0x44], b.flags);
            assert_untouched_fields(&b, out, c.index);
            for i in 0..0x48 {
                let written = (0x04..0x10).contains(&i) || (0x10..0x1C).contains(&i) || (0x38..0x40).contains(&i) || i == 0x44;
                if !written {
                    assert_eq!(out[i], block[i], "case {}: byte {i:#x} changed", c.index);
                }
            }
        }
    }

    /// The harness's buffer placement: argument buffer k sits at the k-th address, from `0x0E000100`, with
    /// `next = (next + size + 0x100 + 0xF) & !0xF` (mercs2_probe `fn_vectors.rs`).
    fn harness_addresses(sizes: &[u32]) -> Vec<u32> {
        let mut next = 0x0E00_0000 + 0x100;
        sizes
            .iter()
            .map(|&size| {
                let at = next;
                next = (next + size + 0x100 + 0xF) & !0xF;
                at
            })
            .collect()
    }

    /// `0x0055D0F0`, `take_point`: ESI is the block, whose +0 is the agent; EAX is the point p. The agent's position is the
    /// unit's origin. Compared: every field the exe writes (dir at +4, target at +0x10, turn at +0x38, age at +0x3C, flags at
    /// +0x44 with the target-point and detour bits set), and the exe's other bytes are the input's.
    #[test]
    fn fn_0055d0f0_take_point() {
        let v = Vectors::parse(include_str!("../tests/fn_vectors/0055d0f0.vec")).expect("the 0055d0f0 vectors parse");
        assert_eq!(v.header("function"), Some("0x0055d0f0"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(!v.cases.is_empty(), "the vectors hold cases");
        // Argument slots: block (ESI), p (EAX), and the agent the block's +0 names.
        let addrs = harness_addresses(&[0x48, 12, 0x290]);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}: the exe did not return", c.index);
            let block = &c.inputs[0];
            let p_in = &c.inputs[1];
            let agent_buf = &c.inputs[2];
            assert_eq!(word(block, 0), addrs[2], "case {}: block+0 is the agent buffer", c.index);
            let out = &c.outputs[1];
            let sig = (0..3).any(|k| signalling(word(p_in, 4 * k)))
                || (0..3).any(|k| signalling(word(agent_buf, 0x280 + 4 * k)));
            let agent = AvoidAgent {
                entity: 0,
                vehicle: 0,
                pos: [float(agent_buf, 0x280), float(agent_buf, 0x284), float(agent_buf, 0x288)],
                quat: [0.0; 4],
                box_min: [0.0; 3],
                box_max: [0.0; 3],
                normal: [0.0; 3],
                dt: 0.0,
            };
            let mut b = block_from_bytes(block);
            b.take_point(&agent, [float(p_in, 0), float(p_in, 4), float(p_in, 8)]);
            for k in 0..3 {
                let dir = (word(out, 4 + 4 * k), b.dir[k].to_bits());
                assert!(same(dir.0, dir.1, sig), "case {}: dir[{k}] exe {:#010x} port {:#010x}", c.index, dir.0, dir.1);
                let tgt = (word(out, 0x10 + 4 * k), b.target[k].to_bits());
                assert!(same(tgt.0, tgt.1, sig), "case {}: target[{k}] exe {:#010x} port {:#010x}", c.index, tgt.0, tgt.1);
            }
            let turn = (word(out, 0x38), b.turn.to_bits());
            assert!(same(turn.0, turn.1, sig), "case {}: turn exe {:#010x} port {:#010x}", c.index, turn.0, turn.1);
            let age = (word(out, 0x3C), b.age.to_bits());
            assert!(same(age.0, age.1, sig), "case {}: age exe {:#010x} port {:#010x}", c.index, age.0, age.1);
            assert_eq!(out[0x44], b.flags, "case {}: flags exe {:#04x} port {:#04x}", c.index, out[0x44], b.flags);
            assert_untouched_fields(&b, out, c.index);
            for i in 0..0x48 {
                let written = (0x04..0x10).contains(&i) || (0x10..0x1C).contains(&i) || (0x38..0x40).contains(&i) || i == 0x44;
                if !written {
                    assert_eq!(out[i], block[i], "case {}: byte {i:#x} changed", c.index);
                }
            }
        }
    }

    /// The x87 extended value the harness captured as st0 (ten bytes: a 64-bit significand, then sign and exponent), as the
    /// f64 it equals. The test asserts the value is exact in f64: a row the f64 cannot hold is a difference, not a rounding.
    fn ext80_to_f64(b: &[u8]) -> f64 {
        let mant = u64::from_le_bytes(b[0..8].try_into().expect("eight bytes"));
        let se = u16::from_le_bytes(b[8..10].try_into().expect("two bytes"));
        let neg = se & 0x8000 != 0;
        let e = i32::from(se & 0x7FFF);
        if mant == 0 && e == 0 {
            return if neg { -0.0 } else { 0.0 };
        }
        assert!(e != 0 && e != 0x7FFF, "st0 is {se:#06x}: a denormal, infinity or NaN is not in this vector set");
        let tz = mant.trailing_zeros();
        let m = mant >> tz;
        assert!(m < 1u64 << 53, "st0 {mant:#018x} x 2^{} is not exact in an f64", e - 16383 - 63);
        let v = m as f64 * 2f64.powi(e - 16383 - 63 + tz as i32);
        if neg {
            -v
        } else {
            v
        }
    }

    /// `0x00822CB0`, `wrap64` (cdecl, one f32 argument): the x87 value st0 holds on return, compared bit for bit with the
    /// port's `wrap64`. The vectors are the harness's own (210 rows; the π and 1/2π constants poked from the image).
    #[test]
    fn fn_00822cb0_wrap64() {
        let v = Vectors::parse(include_str!("../tests/fn_vectors/00822cb0.vec")).expect("the 00822cb0 vectors parse");
        assert_eq!(v.header("function"), Some("0x00822cb0"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(!v.cases.is_empty(), "the vectors hold cases");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}: the exe did not return", c.index);
            let x = float(&c.inputs[0], 0);
            let exe = ext80_to_f64(&c.outputs[0]);
            let port = super::wrap64(x);
            assert_eq!(port.to_bits(), exe.to_bits(), "case {}: x {:#010x}: exe {exe:e} port {port:e}", c.index, x.to_bits());
        }
    }

    /// `0x00823D00`, `heading` (cdecl, EAX = the vector: x at +0, z at +8; the middle word is not read): the f32 in xmm0
    /// on return, compared with the port's `heading` bit for bit (`same`: the NaN rules of the module).
    #[test]
    fn fn_00823d00_heading() {
        let v = Vectors::parse(include_str!("../tests/fn_vectors/00823d00.vec")).expect("the 00823d00 vectors parse");
        assert_eq!(v.header("function"), Some("0x00823d00"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(!v.cases.is_empty(), "the vectors hold cases");
        let mut bad = Vec::new();
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}: the exe did not return", c.index);
            let vin = &c.inputs[0];
            let sig = signalling(word(vin, 0)) || signalling(word(vin, 8));
            let exe = word(&c.outputs[0], 0);
            let port = super::heading([float(vin, 0), 0.0, float(vin, 8)]).to_bits();
            if !same(exe, port, sig) {
                bad.push(format!("case {}: x {:#010x} z {:#010x}: exe {exe:#010x} port {port:#010x}", c.index, word(vin, 0), word(vin, 8)));
            }
        }
        assert!(bad.is_empty(), "{} of {} rows differ:\n{}", bad.len(), v.cases.len(), bad.join("\n"));
    }

    /// `0x008234C0`, `rotate_by`: v turned by q through the library's D3DXQuaternionNormalize, D3DXMatrixRotationQuaternion
    /// and D3DXVec3TransformNormal, run from the dump. Every row the harness does not mark is compared bit for bit (the
    /// rules of `same`); a marked row (`# nan:` lines: two NaN operands in one SSE instruction, where the emulator is
    /// known to differ from the processor) is not evidence and is skipped by `Vectors::is_evidence` and nothing else.
    #[test]
    fn fn_008234c0_rotate_by() {
        let v = Vectors::parse(include_str!("../tests/fn_vectors/008234c0.vec")).expect("the 008234c0 vectors parse");
        assert_eq!(v.header("function"), Some("0x008234c0"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let (mut bad, mut compared, mut marked) = (Vec::new(), 0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}: the exe did not return", c.index);
            if !v.is_evidence(c.index) {
                marked += 1;
                continue;
            }
            let (vin, qin) = (&c.inputs[0], &c.inputs[1]);
            let sig = (0..3).any(|i| signalling(word(vin, 4 * i))) || (0..4).any(|i| signalling(word(qin, 4 * i)));
            let q = [0, 4, 8, 12].map(|o| float(qin, o));
            let got = super::rotate_by(q, [float(vin, 0), float(vin, 4), float(vin, 8)]);
            for (i, g) in got.iter().enumerate() {
                let exe = word(&c.outputs[0], 4 * i);
                if !same(exe, g.to_bits(), sig) {
                    bad.push(format!("case {} word {i}: q {q:?}: exe {exe:#010x} port {:#010x}", c.index, g.to_bits()));
                }
            }
            compared += 1;
        }
        assert!(bad.is_empty(), "{} words differ:\n{}", bad.len(), bad.join("\n"));
        assert_eq!(compared + marked, v.cases.len());
        assert!(marked > 0 && compared > 200, "{compared} rows compared, {marked} marked");
    }
}
