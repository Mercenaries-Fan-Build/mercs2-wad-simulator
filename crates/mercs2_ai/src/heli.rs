//! The helicopter pilot (`PgAiActHeli.cpp`): the record the agent of a helicopter seat keeps (`inner + 0x960`, 0xD4 bytes,
//! made by `0x556080` and brought up to date every frame by `0x5561F0`, both from the agent's update `0x555858`), and the
//! actions `HeliIdle` (`0x548FC0`) and `HeliAttack` (`0x54AEB0`, its start `0x54B110`). They fly the helicopter by
//! posting the four control words of the player's pad (`0x4396C0`) to the helicopter ring (`0x538C00`): what a pilot
//! posts is [`Command::Heli`].
//!
//! `HeliAttack` keeps the helicopter on a circle around its target (state 0, `0x54ABD0`): a point on the circle
//! (`0x54A690`), flown to by the steering of `0x56CD30` (turn-rate limited heading and pitch, a look-ahead probe) and
//! `0x56C270`/`0x56C020` (the speeds wanted along the helicopter's own axes, `0x56BCD0`, held by `0x56B9B0`, `0x56BA30`,
//! `0x56BAE0`), while it turns to face the target (`0x56B8A0`). States 1 and 2 (the attack run, `0x54A560`, `0x55BBC0`)
//! begin only after the ray query of `0x54A230`, which the port does not run: it logs, and the pilot stays in state 0.

use mercs2_core::glam::{Quat, Vec3};

use crate::mind::{Command, Known, MindWorld, Outcome};

/// The control words (`0x4396C0`): climb `+0x28`, yaw `+0x2C`, forward `+0x30`, right `+0x34`, and all four to zero.
pub mod control {
    pub const CLIMB: u32 = 0xE6FA_6B1B;
    pub const YAW: u32 = 0x30FB_BF64;
    pub const FORWARD: u32 = 0x3308_50A1;
    pub const RIGHT: u32 = 0x11C7_8A3C;
    pub const CLEAR: u32 = 0x6C5F_1491;
}

/// The seat kind of a helicopter's pilot (`inner + 0x14`).
pub const PILOT_KIND: u8 = 3;
/// The layers of the pilot's rays (`0x6008651E`, `0x54A7D0`, `0x56C410`).
pub const RAY_LAYERS: u32 = 0x6008_651E;

const PI: f32 = std::f32::consts::PI;
/// `0xDFCB90`, `0xDF5808`, `0xD2FA5C`
const TAU: f32 = std::f32::consts::TAU;
/// `0xBEA9A8`: the entries of the sine table `0xCF2900`.
const SINES: f32 = 8192.0;

/// What the pilot reads of himself and his helicopter in a think.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeliFacts {
    /// `inner + 0x39C`: the helicopter, the target of every post.
    pub vehicle: u32,
    /// `inner + 0x280`, `+0x290`: where the agent is and how he is turned.
    pub pos: Vec3,
    pub rotation: Quat,
    /// The owner's velocity (its slot `+0x4C`, `0x556250`).
    pub velocity: Vec3,
    /// `inner + 0x2A0`..`+0x2B4`, `+0x2C0`: his box and his radius.
    pub box_min: Vec3,
    pub box_max: Vec3,
    pub radius: f32,
    /// The ground under him (`0x5851B0` from 1000 m down to -1000 m), when something was struck.
    pub ground: Option<f32>,
    /// `_HelicopterPhysicsAi` words 0..2 (container `0x17BC368`): `MaxElevationSpeed`, `MaxFwdSpeed`, `MaxRightSpeed`.
    pub flight: Option<[f32; 3]>,
    /// The template's `AiHelicopter` record (container `0x17BC8B8`, 9 words).
    pub tuning: Option<[f32; 9]>,
}

/// The pilot's record (`inner + 0x960`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pilot {
    /// `+0x00`: the state of `HeliAttack`.
    pub state: u32,
    /// `+0x04`: how high he is over the ground.
    pub agl: f32,
    /// `+0x08`: the ground under him.
    pub ground: f32,
    /// `+0x10`, `+0x14`: his height now and in the frame before.
    pub y: f32,
    pub prev_y: f32,
    /// `+0x38`, `+0x3C`, `+0x40`: the helicopter's speed along its right, up and forward axes, in the order the setters
    /// read them: `[0]` is `+0x3C` (right), `[1]` `+0x40` (up), `[2]` `+0x38` (forward).
    pub speed: [f32; 3],
    /// `+0x44`, `+0x48`, `+0x4C`: `MaxFwdSpeed`, `MaxRightSpeed`, `MaxElevationSpeed`.
    pub max_fwd: f32,
    pub max_right: f32,
    pub max_elev: f32,
    /// `+0x50`, `+0x54`: the heading and pitch of the way he steers along.
    pub heading: f32,
    pub pitch: f32,
    /// `+0x58`, `+0x5C`, `+0x60`, `+0x68`..`+0x7C`: the `AiHelicopter` words (the least height over the ground at the point
    /// he flies to, the radius of the circle, the height over the target, five not read here, the time of a half turn).
    pub tuning: [f32; 9],
    /// `+0x64`: where on the circle he flies to, radians.
    pub angle: f32,
    /// `+0x80`: the time left until the other side of the circle.
    pub turn: f32,
    /// `+0x84`..`+0x9C`: seven timers that run down to 0 (`0x5569E0`).
    pub timers: [f32; 7],
    /// `+0xC4`: the share of the controls (1, a winch load lowers it).
    pub scale: f32,
    /// `+0xC8`: the heading to the point he flies to.
    pub to_heading: f32,
    /// `+0xCC`: the right control as last posted.
    pub right_held: f32,
    /// `+0xD0`
    pub flags: u8,
    /// `inner + 0x518`: his heading in the frame before (INFERRED: the yaw post `0x56B8A0` takes the turn since then off
    /// the error).
    pub last_heading: f32,
    /// The answer of the query `0x54A7D0` sent the frame before (`+0x30`): the point was not free.
    pub blocked_before: bool,
}

/// `+0x58`, `+0x5C`, `+0x60` and `+0x7C` in [`Pilot::tuning`].
const FLOOR: usize = 0;
const RADIUS: usize = 1;
const HEIGHT: usize = 2;
const PERIOD: usize = 8;
/// `+0x98`, `+0x9C` in [`Pilot::timers`].
const STEER_HELD: usize = 5;
const AVOID: usize = 6;

impl Pilot {
    /// `0x556080`: a cleared record with the helicopter's AI flight words and the template's `AiHelicopter` words.
    pub fn new(f: &HeliFacts, world: &mut dyn MindWorld) -> Pilot {
        let mut p = Pilot::default();
        if let Some([elev, fwd, right]) = f.flight {
            (p.max_fwd, p.max_right, p.max_elev) = (fwd, right, elev);
        }
        if let Some(t) = f.tuning {
            p.tuning = t;
            // `0x556105`: a positive word 7 is raised to 1.5 and to what a lookup (`0x6499F0`, `0xDF6E88`) finds
            if p.tuning[7] > 0.0 {
                p.tuning[7] = 1.5;
                world.unported("the pilot's lookup that raises AiHelicopter word 7 (0x6499F0, 0xDF6E88)", 0x55_6139);
            }
        }
        p
    }

    /// `0x5561F0`: what the record learns of the helicopter every frame. Not ported: the winch (the owner's `+0x140`,
    /// `+0x170`) and the owner's speed slot `+0x64` (`+0x1C`, read only by `0x54A230`).
    pub fn update(&mut self, f: &HeliFacts, dt: f32, world: &mut dyn MindWorld) {
        let [x, y, z] = axes(f.rotation);
        self.speed = [f.velocity.dot(x), f.velocity.dot(y), f.velocity.dot(z)];
        // `0x5562F0`: bit 0 is the owner's word `+0x58`, which is not read
        world.unported("the owner's word +0x58, the pilot record's bit 0 (taken 0)", 0x55_62F0);
        self.flags &= 0xFE;
        self.prev_y = self.y;
        self.flags &= 0xF1;
        self.y = f.pos.y;
        self.flags &= 0xDF;
        self.scale = 1.0;
        if let Some(g) = f.ground {
            self.ground = g;
        }
        self.agl = (f.pos.y - self.ground).max(0.0) - (f.pos.y - self.y);
        for t in &mut self.timers {
            if *t > 0.0 {
                *t -= dt;
            }
        }
        // `0x556B04`: the height over the target is the template's again (for a target whose handle is not a person's,
        // `0x556AB5`; INFERRED for the hero, whom the original's helicopter circles at the template's height)
        if let Some(t) = f.tuning {
            self.tuning[HEIGHT] = t[2];
        }
        self.last_heading = heading_of(f.rotation);
    }
}

/// The helicopter's right, up and forward axes from its rotation, as the exe builds them (`2 / |q|²`, `0x5561F0`,
/// `0x56BCD0`).
fn axes(q: Quat) -> [Vec3; 3] {
    let (x, y, z, w) = (q.x, q.y, q.z, q.w);
    let s = 2.0 / (x * x + y * y + z * z + w * w);
    [
        Vec3::new((x * x + w * w) * s - 1.0, (x * y + z * w) * s, (x * z - y * w) * s),
        Vec3::new((x * y - z * w) * s, (y * y + w * w) * s - 1.0, (y * z + x * w) * s),
        Vec3::new((x * z + y * w) * s, (y * z - x * w) * s, (z * z + w * w) * s - 1.0),
    ]
}

/// `0x823BC0`: the heading of a rotation, the angle of its forward axis from +Z towards +X.
pub fn heading_of(q: Quat) -> f32 {
    let s = 2.0 / (q.x * q.x + q.y * q.y + q.z * q.z + q.w * q.w);
    let a = q.x * (q.z * s) + q.y * (q.w * s);
    let b = q.z * (q.z * s) + q.w * (q.w * s) - 1.0;
    if a == 0.0 && b == 0.0 {
        0.0
    } else {
        a.atan2(b)
    }
}

/// The heading of a way `(dx, dz)` as the exe takes it: `-0 - atan2(-0 - dx, dz)`, -0 for none (`0x54AD3B`).
fn heading_to(dx: f32, dz: f32) -> f32 {
    let nx = -0.0 - dx;
    if dz == 0.0 && nx == 0.0 {
        -0.0
    } else {
        -0.0 - nx.atan2(dz)
    }
}

/// `x - floor((x + π) / 2π)·2π` (`0x407840`).
fn wrap(x: f32) -> f32 {
    x - ((x + PI) * (1.0 / TAU)).floor() * TAU
}

/// The clamp of the setters (`0x56B9C3`): below -1 is -1, above 1 is 1; NaN stays.
fn clamp1(x: f32) -> f32 {
    if -1.0 > x {
        -1.0
    } else if x > 1.0 {
        1.0
    } else {
        x
    }
}

/// An entry of the sine table `0xCF2900`: the double sine of the f32 angle `i·(2π/8192)`, as f32 (entries 0, 1, 1000,
/// 2048 and 4096 are the exe's bits).
fn sine(i: u32) -> f32 {
    f64::from((i & 0x1FFF) as f32 * (TAU / SINES)).sin() as f32
}

/// The sine and cosine of an angle through the table: index `(int)(a·8192/2π + 0.5)` (`0x54A690`, `0x56D018`).
fn sin_cos(a: f32) -> (f32, f32) {
    let i = (SINES / TAU * a + 0.5) as i32 as u32;
    (sine(i), -0.0 - sine(i.wrapping_sub(0x800)))
}

/// What `0x549E80` works out about the target.
#[derive(Clone, Copy, Debug)]
struct Aim {
    /// `[0..3]`: the target, 1 m up (`0xB9B664`).
    at: Vec3,
    /// `[3..6]`: where he will be (his speed for 1.5 s, `0xB9C650`).
    lead: Vec3,
    /// `[6]`: since he was seen (`Known +0x8C`).
    unseen: f32,
    /// `[7]`: how far the helicopter is turned from facing him (`[8]`, the same for the lead point, is read by the
    /// attack run only).
    off: f32,
}

/// `0x549E80`. INFERRED: the target's place is the known entry's (the exe asks the entity, `0x432740`, slot `+0x3C`);
/// the lead is the one of a seat without a weapon slot (`inner + 0x4E8` = -1; a slot's projectile time `0x56E660` is not
/// read).
fn aim_at(f: &HeliFacts, k: &Known) -> Aim {
    let at = k.pos + Vec3::Y;
    let lead = at + k.velocity * 1.5;
    let off = wrap(heading_to(at.x - f.pos.x, at.z - f.pos.z) - heading_of(f.rotation)).abs();
    Aim { at, lead, unseen: k.unseen, off }
}

/// One frame of a pilot's posts.
struct Fly<'a> {
    p: &'a mut Pilot,
    f: &'a HeliFacts,
    dt: f32,
    out: &'a mut Vec<Command>,
    world: &'a mut dyn MindWorld,
}

impl Fly<'_> {
    fn post(&mut self, control: u32, value: f32) {
        self.out.push(Command::Heli { vehicle: self.f.vehicle, control, value });
    }

    fn scaled(&self, x: f32) -> f32 {
        if self.p.flags & 2 != 0 {
            self.p.scale * x
        } else {
            x
        }
    }

    /// `0x56B9B0`
    fn forward(&mut self, v: f32) {
        let x = self.scaled(clamp1((v - self.p.speed[2]) * 2.0));
        self.post(control::FORWARD, x);
    }

    /// `0x56BA30` (`* -5`, `0xDFDB50`): with `smooth`, the new value is reached by `dt` of the way.
    fn right(&mut self, v: f32, smooth: bool) {
        let mut x = self.scaled(clamp1((v - self.p.speed[0]) * -5.0));
        if smooth {
            x = (x - self.p.right_held) * self.dt + self.p.right_held;
        }
        self.p.right_held = x;
        self.post(control::RIGHT, x);
    }

    /// `0x56BAE0`
    fn climb(&mut self, v: f32) {
        let x = self.scaled(clamp1((v - self.p.speed[1]) * 2.0));
        self.post(control::CLIMB, x);
    }

    /// `0x56B8A0`: the yaw that turns him to `heading`, less the turn he made since the frame before (`* 10`, `0xB9C174`).
    fn yaw_to(&mut self, heading: f32) {
        let off = wrap(heading - heading_of(self.f.rotation));
        let turned = wrap(off - (heading - self.p.last_heading));
        let v = clamp1(turned * 10.0 + off * 10.0);
        self.post(control::YAW, -0.0 - v);
    }

    /// `0x56BB60`: hold the height `h` (over the ground when `over_ground`), keep the heading, stop (`* 25`, `0xBD2154`).
    fn hold(&mut self, h: f32, over_ground: bool) {
        let base = if over_ground { self.p.ground + h } else { h };
        let (a, b) = (base - self.p.y, base - self.p.prev_y);
        let c = self.scaled(clamp1((a - b) * 25.0 + a * 0.5));
        self.post(control::CLIMB, c);
        self.yaw_to(heading_of(self.f.rotation));
        // `0x56BCA5`: the smoothing of the right control is the global byte `[0x198D9D3]`, not read (taken 0)
        self.world.unported("the byte [0x198D9D3] that smooths a pilot's right control (taken 0)", 0x56_BCA5);
        self.right(0.0, false);
        self.forward(0.0);
    }

    /// `0x56CD30`: fly to `to` at `speed` of the most, lifted to the least height over the ground first (`0x56C410`).
    fn fly_to(&mut self, to: Vec3, speed: f32) {
        let f = *self.f;
        let dt = if self.dt > 0.033_333_34 { 0.033_333_34 } else { self.dt };
        let size = f.radius * 2.0;
        let box_tall = f.box_max.y - f.box_min.y;
        let tall = (f.pos.y - self.p.y) + box_tall;
        let lift = tall * 0.5 - (tall - box_tall);
        let from = Vec3::new(f.pos.x, f.pos.y + lift, f.pos.z);
        let to = self.lifted_over_ground(to);
        let to = Vec3::new(to.x, to.y + lift, to.z);
        let d = to - from;
        let flat2 = d.x * d.x + d.z * d.z;
        let far = (flat2 + d.y * d.y).sqrt();
        let dir = if self.p.timers[STEER_HELD] <= 0.0 {
            // `0x56CF68`: straight at it
            self.p.heading = heading_to(d.x, d.z);
            self.p.pitch = (d.y / flat2.sqrt()).atan();
            d * (1.0 / far)
        } else {
            // `0x56CFF2`: along the way steered last, which turns to it by 90° a second at most (`0xDF598C`); the turn of
            // the heading by the pitch (`0x96BC7C`, `0x96BC82`, `0x96BC76`) is INFERRED to be the quaternion's rotation
            let (s, c) = sin_cos(self.p.heading);
            let (half_s, half_c) = sin_cos(self.p.pitch * 0.5);
            let axis = Vec3::new(-c, 0.0, s).normalize_or_zero();
            let dir = Quat::from_xyzw(axis.x * half_s, axis.y * half_s, axis.z * half_s, half_c) * Vec3::new(s, 0.0, c);
            let most = std::f32::consts::FRAC_PI_2 * dt;
            let turn = |now: f32, want: f32| {
                let off = wrap(want - now);
                let step = off.abs().min(most);
                if off > 0.0 {
                    now + step
                } else {
                    now - step
                }
            };
            self.p.heading = turn(self.p.heading, heading_to(d.x, d.z));
            self.p.pitch = turn(self.p.pitch, (d.y / flat2.sqrt()).atan());
            dir
        };
        self.p.timers[STEER_HELD] = 2.0;
        let ahead = from + dir * far;
        let reach = (tall * tall + size * size + size * size).sqrt() * 0.5;
        let probe = if 50.0 > far - reach { far - reach } else { 50.0 };
        // `0x56C590`: a probe along the way; the port casts a ray for the exe's shape, clear when nothing is struck
        let clear = self.world.ray(from, from + dir * probe, RAY_LAYERS, f.vehicle).is_none_or(|s| s.fraction >= 1.0);
        if clear && self.p.timers[AVOID] <= 0.0 {
            self.toward(ahead, speed);
        } else {
            self.world.unported("the pilot's way around what is ahead (0x56C890, 0x56C950)", 0x56_D462);
        }
    }

    /// `0x56C410`: the point is at least `+0x58` over what is under it (a ray from 2 m above it).
    fn lifted_over_ground(&mut self, to: Vec3) -> Vec3 {
        let floor = self.p.tuning[FLOOR];
        match self.world.ray(to + Vec3::Y * 2.0, to - Vec3::Y * floor, RAY_LAYERS, self.f.vehicle) {
            Some(s) => s.point + Vec3::Y * floor,
            None => to,
        }
    }

    /// `0x56C270`: within half a metre he holds its height; within `MaxFwdSpeed` metres he slows in proportion.
    fn toward(&mut self, to: Vec3, speed: f32) {
        let most = if self.p.flags & 2 != 0 { self.p.max_fwd / self.p.scale } else { self.p.max_fwd };
        let d = Vec3::new(to.x - self.f.pos.x, to.y - self.p.y, to.z - self.f.pos.z);
        self.p.to_heading = heading_to(d.x, d.z);
        let far = (d.z * d.z + d.y * d.y + d.x * d.x).sqrt();
        if 0.5 > far {
            self.hold(to.y, false);
        } else if most > far {
            self.solve(d, far / most * speed);
        } else {
            self.solve(d, speed);
        }
    }

    /// `0x56C020` with `0x56BCD0`: face the point, and want along each axis what the most speeds allow of the way.
    fn solve(&mut self, d: Vec3, speed: f32) {
        self.yaw_to(self.p.to_heading);
        let n = d.normalize_or_zero();
        let [x, y, z] = axes(self.f.rotation);
        let (right, up, fwd) = (n.dot(x), n.dot(y), n.dot(z));
        let side = (self.p.max_right / self.p.max_fwd / right).abs();
        let lift = (self.p.max_elev / self.p.max_fwd / up).abs();
        let m = if speed > side {
            if side > lift {
                lift
            } else {
                side
            }
        } else if speed > lift {
            lift
        } else {
            speed
        };
        let v = self.p.max_fwd * m;
        self.forward(v * fwd);
        self.right(v * right, (self.p.flags >> 6) & 1 != 0);
        self.climb(v * up);
    }

    /// `0x54A690`: the point on the circle around the target.
    fn circle_point(&self, a: &Aim) -> Vec3 {
        let height = self.p.tuning[HEIGHT];
        let base = if height == 0.0 { Vec3::new(a.at.x, (a.at.y * 0.2) as i32 as f32 * 5.0, a.at.z) } else { Vec3::new(a.lead.x, a.at.y, a.lead.z) };
        let (s, c) = sin_cos(self.p.angle);
        let r = self.p.tuning[RADIUS];
        Vec3::new(-s * r + base.x, base.y + height, c * r + base.z)
    }

    /// `0x54A7D0`: whether the point is free for the helicopter (a ray up through it for the exe's shape query, this
    /// frame's and the one sent the frame before).
    fn free_at(&mut self, at: Vec3) -> bool {
        let size = self.f.radius * 2.0;
        let mut blocked = false;
        if size > 0.0 {
            let low = at.y + self.f.radius * 0.5 - size * 0.5;
            let hit = self.world.ray(Vec3::new(at.x, low, at.z), Vec3::new(at.x, low + size, at.z), RAY_LAYERS, self.f.vehicle);
            blocked = hit.is_some_and(|s| s.fraction < 1.0);
        }
        let before = std::mem::replace(&mut self.p.blocked_before, blocked);
        !before && !blocked
    }

    /// `0x54ABD0`: state 0, round the target. True when he is at the point.
    fn circle(&mut self, a: &Aim) -> bool {
        self.p.turn -= self.dt;
        if 0.0 > self.p.turn {
            self.p.angle += PI;
            if self.p.angle > TAU {
                self.p.angle -= TAU;
            }
            self.p.turn = self.p.tuning[PERIOD];
        }
        let at = self.circle_point(a);
        let mut there = false;
        if self.free_at(at) {
            let (dx, dz) = (at.x - self.f.pos.x, at.z - self.f.pos.z);
            if self.p.max_right > (dz * dz + dx * dx).sqrt() {
                there = true;
                if self.p.speed[0] > 0.0 {
                    self.p.angle += 0.01;
                    if self.p.angle > TAU {
                        self.p.angle -= TAU;
                    }
                } else {
                    self.p.angle -= 0.01;
                    if 0.0 > self.p.angle {
                        self.p.angle += TAU;
                    }
                }
            }
            self.fly_to(at, 1.0);
        } else {
            // `0x54AB70`: another point of the circle, drawn
            self.p.angle = self.world.unit() * TAU;
            self.hold(self.p.agl, true);
        }
        self.yaw_to(heading_to(a.at.x - self.f.pos.x, a.at.z - self.f.pos.z));
        if a.off < 0.3 && a.unseen < 1.0 {
            self.world.unported("the seat gun's burst at the lead point (0x54A110: 0x587BC0, then 0x5484F0)", 0x54_A110);
        } else {
            self.world.unported("the seat gun's aim at the lead point, trigger up (0x5484F0 mode 3)", 0x54_84F0);
        }
        there
    }
}

/// `0x5486E0`: when the owner's word `+0x58` (record bit 0) or `inner + 0x70C` bit 0 is set he only turns where he stands
/// (`0x56B8A0`, then `0x5484F0`) and the action goes on. Neither is read: the port takes them 0.
fn turns_in_place(p: &Pilot, world: &mut dyn MindWorld) -> bool {
    world.unported("the steer gate's inner +0x70C bit 0 (taken 0)", 0x54_86E0);
    p.flags & 1 != 0
}

/// What the goal of `HeliAttack` is about (`inner + 0x7F4`, `+0x8D4`).
#[derive(Clone, Copy, Debug)]
pub enum Target<'a> {
    /// No goal target (`+0x7F4` is 0): the action goes on and does nothing.
    None,
    /// It is gone from the world (`0x544170`, INFERRED): done.
    Gone,
    /// He has no known entry of it (`+0x8D4` is 0): the goal is given up.
    Unknown,
    Known(&'a Known),
}

/// `0x54B110`, the start of `HeliAttack`: state 0 from the first point, and the seat gun put away.
pub fn attack_start(pilot: Option<&mut Pilot>, kind: u8, world: &mut dyn MindWorld) {
    if kind == PILOT_KIND {
        if let Some(p) = pilot {
            p.state = 0;
            p.angle = 0.0;
            p.blocked_before = false;
        }
        world.unported("HeliAttack's start slot 0x54AE00 (body not read)", 0x54_AE00);
    }
    world.unported("HeliAttack's start: the seat gun's trigger up and its state (0x5620B0, 0x51DFA0, 0x5621B0)", 0x54_B110);
}

/// `0x54AEB0`, `HeliAttack`: the controls are cleared, then state 0 rounds the target.
pub fn attack(pilot: Option<&mut Pilot>, f: Option<&HeliFacts>, kind: u8, target: Target, dt: f32, out: &mut Vec<Command>, world: &mut dyn MindWorld) -> Outcome {
    if let Some(f) = f {
        out.push(Command::Heli { vehicle: f.vehicle, control: control::CLEAR, value: 0.0 });
    }
    if kind != PILOT_KIND {
        return Outcome::Done;
    }
    let (Some(p), Some(f)) = (pilot, f) else { return Outcome::Done };
    if turns_in_place(p, world) {
        return Outcome::Goes;
    }
    let k = match target {
        Target::None => return Outcome::Goes,
        Target::Gone => return Outcome::Done,
        Target::Unknown => return Outcome::Failed,
        Target::Known(k) => k,
    };
    if 0.5 > p.agl {
        // `0x55C0F0` answers what `0x55BEA0` does (the others of the vehicle hear of the fight); not ported: no
        world.unported("0x55C0F0 -> 0x55BEA0: the others of the vehicle hear of the fight", 0x55_BEA0);
    }
    let a = aim_at(f, k);
    if a.unseen > 5.0 {
        world.unported("the known entry's +0x90 that HeliAttack raises for a target unseen for 5 s", 0x54_AF90);
    }
    let mut fly = Fly { p, f, dt, out, world };
    match fly.p.state {
        0 => {
            if fly.circle(&a) && a.unseen < 1.0 {
                fly.world.unported("the attack run's start: the ray query of 0x54A230 (0x409AE0), and 0x4D9630 / 0x417B30", 0x54_A230);
            }
        }
        1 => fly.world.unported("HeliAttack state 1, the run in (0x54A560)", 0x54_A560),
        2 => fly.world.unported("HeliAttack state 2, the run out (0x55BBC0, 0x55B730)", 0x54_AFCE),
        _ => {}
    }
    Outcome::Goes
}

/// `0x5490F0`, `HeliTakeoff`: full climb (`0xB9B664`) until he is 10 m over the ground (`0xB9C174`) with `inner + 0x70D`
/// bit 0 set (no winch load, `0x5561F0`; the winch is not ported, so it is set), then the climb is put to 0 (`0x56B6D0`,
/// INFERRED the climb post of its siblings) and it is done.
pub fn takeoff(pilot: Option<&Pilot>, f: Option<&HeliFacts>, kind: u8, out: &mut Vec<Command>) -> Outcome {
    if kind != PILOT_KIND {
        return Outcome::Done;
    }
    let (Some(p), Some(f)) = (pilot, f) else { return Outcome::Done };
    let climb = if 10.0 > p.agl { 1.0 } else { 0.0 };
    out.push(Command::Heli { vehicle: f.vehicle, control: control::CLIMB, value: climb });
    if climb == 0.0 {
        Outcome::Done
    } else {
        Outcome::Goes
    }
}

/// `0x548FC0`, `HeliIdle`: no record yet (the agent's update makes it after the think) is done; otherwise he stays where
/// he is: forward, right and yaw 0 and the climb that keeps him up.
pub fn idle(pilot: Option<&mut Pilot>, f: Option<&HeliFacts>, kind: u8, out: &mut Vec<Command>, world: &mut dyn MindWorld) -> Outcome {
    if kind != PILOT_KIND {
        return Outcome::Done;
    }
    let (Some(p), Some(f)) = (pilot, f) else { return Outcome::Done };
    if turns_in_place(p, world) {
        return Outcome::Goes;
    }
    if p.flags & 0x80 != 0 {
        let agl = p.agl;
        Fly { p, f, dt: 0.0, out, world }.hold(agl, true);
        return Outcome::Goes;
    }
    world.unported("HeliIdle's choice of climb: the slot 0x55BFD0 (body 0x0248F8A0) and 0x54B370 (taken: no, climb -1)", 0x55_BFD0);
    for (control, value) in [(control::FORWARD, 0.0), (control::RIGHT, 0.0), (control::YAW, 0.0), (control::CLIMB, -1.0)] {
        out.push(Command::Heli { vehicle: f.vehicle, control, value });
    }
    Outcome::Goes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_heading_is_the_forward_axis_from_z_to_x() {
        let q = Quat::from_rotation_y(0.7);
        assert!((heading_of(q) - 0.7).abs() < 1e-6);
        assert!((heading_to(1.0, 1.0) - std::f32::consts::FRAC_PI_4).abs() < 1e-6);
        let [x, y, z] = axes(q);
        assert!((z - q * Vec3::Z).length() < 1e-6 && (x - q * Vec3::X).length() < 1e-6 && (y - q * Vec3::Y).length() < 1e-6);
    }

    #[test]
    fn the_sine_table_reads_as_the_exes() {
        assert_eq!(sine(0), 0.0);
        assert_eq!(sine(2048), 1.0);
        assert_eq!(sine(1).to_bits(), 0x3A49_0FDA);
        assert_eq!(sine(1000).to_bits(), 0x3F31_A81D);
        assert_eq!(sine(4096), -8.742_278e-8);
    }

    fn alouette() -> HeliFacts {
        HeliFacts {
            vehicle: 9,
            pos: Vec3::new(0.0, 0.5, 12.0),
            rotation: Quat::IDENTITY,
            velocity: Vec3::ZERO,
            box_min: Vec3::ZERO,
            box_max: Vec3::new(1.0, 2.0, 1.0),
            radius: 0.5,
            ground: Some(0.0),
            flight: Some([10.0, 30.0, 15.0]),
            tuning: Some([10.0, 80.0, 20.0, 30.0, 20.0, 5.0, 1.0, 0.0, 20.0]),
        }
    }

    /// The first point is the far side of the circle (the angle turns by π before it is used), 20 m over the target;
    /// he climbs and flies to it while he turns to the target.
    #[test]
    fn the_first_point_is_behind_the_target() {
        let f = alouette();
        let mut world = crate::mind::tests::field();
        let mut p = Pilot::new(&f, &mut world);
        p.update(&f, 1.0 / 60.0, &mut world);
        let k = Known { pos: Vec3::ZERO, ..crate::mind::tests::known() };
        let mut out = Vec::new();
        assert_eq!(attack(Some(&mut p), Some(&f), PILOT_KIND, Target::Known(&k), 1.0 / 60.0, &mut out, &mut world), Outcome::Goes);
        assert!((p.angle - PI).abs() < 1e-6 && p.turn == 20.0, "{p:?}");
        let fly = Fly { p: &mut p, f: &f, dt: 0.0, out: &mut Vec::new(), world: &mut world };
        let at = fly.circle_point(&aim_at(&f, &k));
        assert!((at - Vec3::new(0.0, 21.0, -80.0)).length() < 1e-3, "{at}");
        let posted = |id| out.iter().filter_map(|c| if let Command::Heli { control, value, .. } = c { (*control == id).then_some(*value) } else { None }).collect::<Vec<f32>>();
        assert_eq!(posted(control::CLEAR), [0.0]);
        assert_eq!(posted(control::CLIMB), [1.0], "full climb: the point is 20 m up");
        assert_eq!(posted(control::FORWARD), [-1.0], "the point is behind him");
        assert_eq!(posted(control::YAW).len(), 2, "to the point, then to the target");
    }
}
