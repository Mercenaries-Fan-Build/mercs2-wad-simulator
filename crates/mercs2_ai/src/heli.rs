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
use mercs2_core::sine::sine;
use mercs2_core::x86::cvttss2si;

use crate::mind::{Command, Known, MindWorld, Outcome};

/// The control words (`0x4396C0`): climb `+0x28`, yaw `+0x2C`, forward `+0x30`, right `+0x34`, and all four to zero.
pub mod control {
    pub const CLIMB: u32 = 0xE6FA_6B1B;
    pub const YAW: u32 = 0x30FB_BF64;
    pub const FORWARD: u32 = 0x3308_50A1;
    pub const RIGHT: u32 = 0x11C7_8A3C;
    pub const CLEAR: u32 = 0x6C5F_1491;
}

/// `0x538C00`: one post `{vehicle, control, value, 0}` to the helicopter ring. Every post of the pilot goes here: the
/// steering's own (`0x56B8A0`, `0x56B9B0`, `0x56BA30`, `0x56BAE0`, `0x56BB60` call it directly) and the setters below.
fn ring(out: &mut Vec<Command>, vehicle: u32, control: u32, value: f32) {
    out.push(Command::Heli { vehicle, control, value });
}

/// `0x56B6D0` (its slot `0x24551F0`, body `0x45F06C`): the climb control.
pub fn set_climb(out: &mut Vec<Command>, vehicle: u32, value: f32) {
    ring(out, vehicle, control::CLIMB, value);
}

/// `0x56B700`: the yaw control.
pub fn set_yaw(out: &mut Vec<Command>, vehicle: u32, value: f32) {
    ring(out, vehicle, control::YAW, value);
}

/// `0x56B730`: the right control.
pub fn set_right(out: &mut Vec<Command>, vehicle: u32, value: f32) {
    ring(out, vehicle, control::RIGHT, value);
}

/// `0x56B760`: the forward control.
pub fn set_forward(out: &mut Vec<Command>, vehicle: u32, value: f32) {
    ring(out, vehicle, control::FORWARD, value);
}

/// `0x56B790`: the press `SecondarySwitch` (`0xB422F25E`) of 1.0 (`0xB9B664`) for the helicopter (its winch's handler
/// `0x445830`).
pub fn press_secondary(out: &mut Vec<Command>, vehicle: u32) {
    ring(out, vehicle, SECONDARY_SWITCH, 1.0);
}

/// `0x56B7D0(this = the agent, y, 0)`: the climb control that takes the helicopter to the height `y` (the attack run's,
/// `0x54A57E`). The exe tests `cmp byte ptr [esp+0x20], 0`, the low byte of the first stack word, which is `y`'s bits (the
/// call pushes `y` first and a 0 second): with that byte 0 and the least height over the ground (`+0x58`) over his own
/// (`+0x04`), the height is that least height over the larger of the ground (`+0x08`) and 10 m under it (`+0x0C`); otherwise
/// `y`. The climb is the height's error from his height now (`+0x10`) by a half, and the difference of the error from the
/// frame before's (`+0x14`) by 25 (`[0xBD2154]`), clamped to ±1 and times the share of the controls when the record has a
/// winch cargo (flag bit 1, `+0xC4`).
pub fn climb_to(out: &mut Vec<Command>, f: &HeliFacts, p: &Pilot, y: f32) {
    let floor = p.tuning[FLOOR];
    let height = if y.to_bits() & 0xFF == 0 && floor > p.agl {
        floor + if p.ground > p.below { p.ground } else { p.below }
    } else {
        y
    };
    let (a, b) = (height - p.y, height - p.prev_y);
    let x = clamp1((a - b) * 25.0 + a * 0.5);
    ring(out, f.vehicle, control::CLIMB, if p.flags & 2 != 0 { p.scale * x } else { x });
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
    /// `inner + 0x2A0`..`+0x2B4`, `+0x2C0`: his box and his radius. A seated agent of a kind other than 0, 6 and 7 takes
    /// his vehicle's box (`0x555086`, `0x432740` -> `0x433EB0` at `0x55527F`), and the radius is half its larger flat
    /// side (`0x5552FD`..`0x555345`, `0xBBB99C`).
    pub box_min: Vec3,
    pub box_max: Vec3,
    pub radius: f32,
    /// `inner + 0x70D` bit 0, written by `0x5561F0` (`0x5564F2`..`0x55651E`): set unless the helicopter owner's actor
    /// (`+0x140`) has been on the ground over half a second (its `+0x4C` over 0.5, `0xBBB99C`).
    pub airborne: bool,
    /// The ground under him (`0x5851B0` from 1000 m down to -1000 m), when something was struck.
    pub ground: Option<f32>,
    /// The water's height at his place (`0x481710`, which `0x5851B0` asks through `0x566990` on a read strike while
    /// the water `[0xD6AF84]` is there), `None` where it is dry.
    pub water: Option<f32>,
    /// `_HelicopterPhysicsAi` words 0..2 (container `0x17BC368`): `MaxElevationSpeed`, `MaxFwdSpeed`, `MaxRightSpeed`.
    pub flight: Option<[f32; 3]>,
    /// The template's `AiHelicopter` record (container `0x17BC8B8`, 9 words).
    pub tuning: Option<[f32; 9]>,
    /// The helicopter's winch owner (pool `0x17BF8D8`, `0x5565C2`), `None` without one.
    pub winch: Option<WinchFacts>,
}

/// What `0x5561F0` reads of the winch owner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WinchFacts {
    /// `+0x140`
    pub state: u32,
    /// `+0x15C`: the record's `Length`.
    pub length: f32,
    /// `+0x1DC`: the winch bone in the world.
    pub point: Vec3,
    /// `0x443620`: where the cable ends, and how fast that moves (the owner's slots `+0x3C`, `+0x4C`).
    pub hook: Vec3,
    pub hook_velocity: Vec3,
    /// `+0x170`: the cargo, 0 for none.
    pub cargo: u32,
    /// The cargo's owner (`0x432740`), `None` when the cargo has none.
    pub load: Option<Load>,
}

/// A winch's cargo as `0x5561F0` and `0x549650` read it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Load {
    /// Its slots `+0x3C` (place) and `+0x4C` (velocity).
    pub pos: Vec3,
    pub velocity: Vec3,
    /// Its slot `+0x60`.
    pub mass: f32,
    /// `0x4315F0`: the size of its box on each axis.
    pub size: Vec3,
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
    /// `+0x0C`: 10 m under that ground (`0x585287`, `0xB9C174`).
    pub below: f32,
    /// `+0x18`: the ground ray sent in the frame before (`0x5851B0`'s query handle), and what it struck: `None` before
    /// the first, `Some(None)` when it struck nothing.
    pub sent: Option<Option<f32>>,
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
    /// `+0xA0`: the serial of the drop-zone request `HeliLand` made (0 for none).
    pub drop_zone: u32,
    /// `+0xC4`: the share of the controls (1, a winch load lowers it).
    pub scale: f32,
    /// `+0xC8`: the heading to the point he flies to.
    pub to_heading: f32,
    /// `+0xCC`: the right control as last posted.
    pub right_held: f32,
    /// `+0xD0`
    pub flags: u8,
    /// `inner + 0x518`: his heading in the frame before (the yaw post `0x56B8A0` takes the turn since then off the error).
    pub last_heading: f32,
    /// The heading of `inner + 0x290` as the agent's update last read it, which becomes `+0x518` in the next frame.
    pub seen_heading: Option<f32>,
    /// The answer of the query `0x54A7D0` sent the frame before (`+0x30`): the point was not free.
    pub blocked_before: bool,
    /// `+0xA4`..`+0xAC`: where the winch's cable ends (his place without a winch).
    pub hook: Vec3,
    /// `+0xB0`..`+0xB8`: the winch bone in the world (his place without a winch).
    pub winch_point: Vec3,
    /// `+0xBC`: the winch's cargo, 0 for none.
    pub cargo: u32,
    /// `+0xC0`: the winch's `Length`, 0 without a winch.
    pub rope: f32,
    /// `+0x34`: the batch of eight rays `0x56C950` sent (`0x409FD0`, asynchronous through `[0x1175034]`), as what each
    /// struck (the part of the way, 1.0 for nothing): sent this frame, and read in the next (`0x56C890` takes a handle
    /// of the batch before only, `0x56C8B8`..`0x56C8D7`).
    pub fan_sent: Option<[f32; 8]>,
    pub fan: Option<[f32; 8]>,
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
            // `0x556105`: a word 7 below 0 (`comiss 0, [+0x78]; jbe` skips 0 and above) is raised to 1.5 and to what a
            // lookup (`0x6499F0`, `0xDF6E88`) finds
            if p.tuning[7] < 0.0 {
                p.tuning[7] = 1.5;
                world.unported("the pilot's lookup that raises AiHelicopter word 7 (0x6499F0, 0xDF6E88)", 0x55_6139);
            }
        }
        p
    }

    /// `0x5561F0`: what the record learns of the helicopter every frame, its winch's words included ([`Self::winch`]).
    /// The owner (pool `0x17BF888`) must answer 4 to its kind slot `+0xE0` (a helicopter: [`HeliFacts`] exist only for one
    /// in the Havok world). Not ported: the owner's speed slot `+0x64` (`+0x1C`, read only by `0x54A230`). The agent's
    /// update calls it before the think plans and runs its action (`0x5729CC` -> `0x571C80` -> `0x554E70`, the record at
    /// `0x555884`/`0x55588A`; the plan `0x571E70` at `0x572C2B`, the action `0x572140` at `0x572CDE`), and saves the
    /// heading of the agent's turn before it is read anew (`0x555184`, then `+0x290` at `0x5551CD`) as `inner + 0x518`.
    pub fn update(&mut self, f: &HeliFacts, dt: f32, out: &mut Vec<Command>, world: &mut dyn MindWorld) {
        // `0x555184`: INFERRED for the record's first frame: the agent's turn before he was seated is not read, the
        // helicopter's is taken
        let now = heading_of(f.rotation);
        self.last_heading = self.seen_heading.unwrap_or(now);
        self.seen_heading = Some(now);
        // the avoidance rays of the frame before are answered now; older ones are no longer read
        self.fan = self.fan_sent.take();
        let [x, y, z] = axes(f.rotation);
        self.speed = [f.velocity.dot(x), f.velocity.dot(y), f.velocity.dot(z)];
        // `0x5564CB`: bit 0 is the owner's word `+0x58`, which is not read
        world.unported("the owner's word +0x58, the pilot record's bit 0 (taken 0)", 0x55_62F0);
        self.flags &= 0xFE;
        world.unported("0x5564ED: the owner's speed slot +0x64 (record +0x1C)", 0x55_64ED);
        self.prev_y = self.y;
        self.flags &= 0xF1;
        self.rope = 0.0;
        self.y = f.pos.y;
        self.winch_point = f.pos;
        self.hook = f.pos;
        self.flags &= 0xDF;
        self.cargo = 0;
        self.scale = 1.0;
        if let Some(w) = f.winch {
            self.winch(f, &w, out);
        }
        let ground = self.ground_ray(f.ground, f.water);
        self.agl = (f.pos.y - ground).max(0.0) - (f.pos.y - self.y);
        for t in &mut self.timers {
            if *t > 0.0 {
                *t -= dt;
            }
        }
        // `0x556AAB`..`0x556B1B`: the height over the target is 0 for a goal target whose handle (`inner + 0x7F4`) is of
        // kind 4 with sub-kind 0x180 (inline) or 0x300 (`0x5442B0` -> `0x4D9630`, mask `[0x2460060]` = 0x1E), else the
        // template's word 2 again. Measured (hits_calls of 0x5442B0, runs/pilotsys): the handle of a place (copter
        // drop, {0, 0}) and of the hero (seat_taken, {0x16000002, 0x40}, kind 2) take the template's word; the port's
        // goal targets carry no handle kind, so a target of kind 4 is not told apart
        world.unported("0x556AB5: a goal target handle of kind 4 (sub-kind 0x180 or 0x300) puts the height over the target to 0; the port's targets carry no handle kind", 0x55_6AB5);
        if let Some(t) = f.tuning {
            self.tuning[HEIGHT] = t[2];
        }
    }

    /// `0x56C890`: which way the fan of the frame before is clearer: the mean of the first four rays against the mean of
    /// the last four (`0x56C750`), each above one half doubled; their difference doubled. 0 without a fan.
    fn fan_steer(&self) -> f32 {
        let Some(fan) = self.fan else { return 0.0 };
        let mean = |r: &[f32]| r.iter().sum::<f32>() / r.len() as f32;
        let side = |m: f32| {
            let x = m - 0.5;
            if x > 0.0 {
                x * 2.0
            } else {
                0.0
            }
        };
        (side(mean(&fan[..4])) - side(mean(&fan[4..]))) * 2.0
    }

    /// `0x55693B`..`0x5569C5` with `0x5851B0`'s asynchronous path (the record's handle `+0x18`, `inner + 0x70F` bit 3
    /// clear): the ray sent in the frame before is read now, and only a strike changes `+0x08` and `+0x0C` (10 m under
    /// the strike, or the water's height there: `0x566990` -> `0x481710`, which writes it only where it is wet); then
    /// the ray of this frame (from 1000 m down to -1000 m under him, past the helicopter and its winch cargo `+0xBC`) is
    /// sent. The answer is the higher of `+0x0C` and `+0x08` (`0x5854AF`). Measured: the original reads a strike every
    /// frame from the pilot's third (its `0x566990`, reached only on a read strike, runs from then on once a frame).
    fn ground_ray(&mut self, now: Option<f32>, water: Option<f32>) -> f32 {
        if let Some(Some(g)) = self.sent {
            self.ground = g;
            self.below = water.unwrap_or(g - 10.0);
        }
        self.sent = Some(now);
        if self.below > self.ground {
            self.below
        } else {
            self.ground
        }
    }

    /// `0x5565C2`–`0x556936`: the record's winch words. Bit 2 a cable out (deployed or deploying), bit 1 a cargo on it,
    /// bit 3 that cargo being taken in; with a cargo his height is its bottom's (the helicopter's less `Length` and three
    /// quarters of the cargo's largest size) and his share of the controls less by its mass; bit 5 the cargo (or the
    /// cable's end) hangs still under him.
    fn winch(&mut self, f: &HeliFacts, w: &WinchFacts, out: &mut Vec<Command>) {
        self.winch_point = w.point;
        self.rope = w.length;
        self.hook = w.hook;
        if w.state == 1 || w.state == 2 {
            self.flags |= 4;
        }
        if w.cargo != 0 {
            self.flags |= 2;
            if w.state == 3 {
                self.flags |= 8;
            }
            self.cargo = w.cargo;
            let Some(load) = w.load else {
                // `0x55684D`: a cargo whose owner is gone: the pilot presses `SecondarySwitch` twice (`0x556856`,
                // `0x556861`)
                press_secondary(out, f.vehicle);
                press_secondary(out, f.vehicle);
                return;
            };
            // `0x5566D6`: the share is the mass by 0.001 (`0xB929D8`), at most 1; 0.8 (`0xB9852C`) less it by
            // 0.19999999 (`0xBEB6F4`, 0x3E4CCCCC, one unit under 0.2f)
            let share = (load.mass * 0.001).min(1.0);
            self.scale = 0.8 - share * f32::from_bits(0x3E4C_CCCC);
            let largest = load.size.x.max(load.size.y).max(load.size.z);
            self.y = f.pos.y - w.length - largest * 0.75;
            let dv = load.velocity - f.velocity;
            let (dx, dz) = (load.pos.x - w.point.x, load.pos.z - w.point.z);
            if dv.length_squared() < 16.0 && dz * dz + dx * dx < 4.0 {
                self.flags |= 0x20;
            }
        } else if self.flags & 4 != 0 {
            self.y = f.pos.y - w.length;
            let dv = w.hook_velocity - f.velocity;
            let (dx, dz) = (w.hook.x - f.pos.x, w.hook.z - f.pos.z);
            if dv.length_squared() < 1.0 && dz * dz + dx * dx < 4.0 {
                self.flags |= 0x20;
            }
        }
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

/// The heading of a way `(dx, dz)` as the exe takes it: `-0 - atan2(-0 - dx, dz)`, -0 for none (`0x54AD3B`). The exe widens
/// both to double (`cvtss2sd` at `0x56C32D`, `cvtps2pd` at `0x56C331`), calls `__libm_sse2_atan2` (`0xA74B6C`, `0x56C334`),
/// rounds the result to f32 (`cvtsd2ss` at `0x56C34D`) and negates it in f32 (`subss` at `0x56C357`).
fn heading_to(dx: f32, dz: f32) -> f32 {
    let nx = -0.0 - dx;
    if dz == 0.0 && nx == 0.0 {
        -0.0
    } else {
        -0.0 - ((nx as f64).atan2(dz as f64) as f32)
    }
}

/// `x - floor((x + π) / 2π)·2π` (`0x407840`).
fn wrap(x: f32) -> f32 {
    x - ((x + PI) * (1.0 / TAU)).floor() * TAU
}

/// The clamp of the setters (`0x56B9C3`): below -1 is -1, above 1 is 1; NaN stays.
fn clamp1(x: f32) -> f32 {
    x.clamp(-1.0, 1.0)
}

/// The sine and cosine of an angle through the table: index `CVTTSS2SI(8192/2π · a + 0.5)` (`0x54A72F`..`0x54A74C`,
/// `0x54A767`..`0x54A771`; `0x56D018`). The sine is `[0xCF2900 + 4·(i & 0x1FFF)]` ([`sine`]), the cosine
/// `-0.0 - [0xCF2900 + 4·((i - 0x800) & 0x1FFF)]`.
fn sin_cos(a: f32) -> (f32, f32) {
    let i = cvttss2si(SINES / TAU * a + 0.5) as u32;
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
        ring(self.out, self.f.vehicle, control, value);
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

    /// `0x56CD30`: fly to `to` at `speed` of the most, lifted to the least height over the ground first (`0x56C410`) when
    /// `lift_over_ground` (its fourth argument, `0x56CD6F`: 0 skips the call to `0x56CE46`). `face` (its third argument) goes on to
    /// `0x56C270` (`0x56D43F`, `0x56D471`).
    fn fly_to(&mut self, to: Vec3, speed: f32, face: bool, lift_over_ground: bool) {
        let f = *self.f;
        let dt = if self.dt > 0.033_333_34 { 0.033_333_34 } else { self.dt };
        let size = f.radius * 2.0;
        let box_tall = f.box_max.y - f.box_min.y;
        let tall = (f.pos.y - self.p.y) + box_tall;
        let lift = tall * 0.5 - (tall - box_tall);
        let from = Vec3::new(f.pos.x, f.pos.y + lift, f.pos.z);
        let to = if lift_over_ground { self.lifted_over_ground(to) } else { to };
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
        let struck = self.probe(from, dir, probe, Vec3::new(size, tall, size));
        if struck >= 1.0 && self.p.timers[AVOID] <= 0.0 {
            // `0x56D453`: from his place (the fourth argument is 0)
            self.toward(ahead, speed, face, false);
            return;
        }
        // `0x56D462`: round what is ahead: the heading turns to the clearer side of the rays sent the frame before
        // (`0x56C890`, by π a second, `0xB9285C`) and the pitch up by how near the struck point is (2π a second,
        // `0xDF5988`); he flies on to the point ahead, and a new fan of rays goes out flat along the way, twice as far as
        // the strike and 20 m at least (`0xB9B980`), over 90° (`0xDF598C`)
        let steer = self.p.fan_steer();
        self.p.heading += (-0.0 - steer) * dt * PI;
        self.p.pitch += (1.0 - struck) * TAU * dt;
        // `0x56D4D0`: from his place (the fourth argument is 0)
        self.toward(ahead, speed, face, false);
        let twice = struck * probe * 2.0;
        let length = if twice > 20.0 { twice } else { 20.0 };
        let flat = (dir.x * dir.x + dir.z * dir.z).sqrt();
        let way = if flat == 0.0 { Vec3::ZERO } else { Vec3::new(dir.x * (1.0 / flat), 0.0, dir.z * (1.0 / flat)) };
        self.send_fan(way, length, std::f32::consts::FRAC_PI_2);
    }

    /// `0x56C590`: the part of the way `length` along `dir` that is free; nothing is 1.0, and so is a way of no length.
    /// A strike holds the avoidance for a second (`+0x9C`, `0x56C731`). The cast is the helicopter's box `size` (the
    /// caller's `+0x84`..`+0x8C`, `0x56D400`), turned as he is (`inner + 0x290`), past the helicopter and its winch cargo
    /// (`+0xBC`: `0x414E80` with both, else `0x414DE0`).
    fn probe(&mut self, from: Vec3, dir: Vec3, length: f32, size: Vec3) -> f32 {
        if 0.0 >= length {
            return 1.0;
        }
        let both = [self.f.vehicle, self.p.cargo];
        let ignore = if self.p.cargo != 0 { &both[..] } else { &both[..1] };
        match self.world.sweep_box(size, self.f.rotation, from, from + dir * length, RAY_LAYERS, ignore) {
            Some(s) => {
                self.p.timers[AVOID] = 1.0;
                s.fraction
            }
            None => 1.0,
        }
    }

    /// `0x56C950`: eight rays from his place (`inner + 0x280`) along `way` by `length`, turned round the up axis from
    /// -`angle`/2 by `angle`/7 each (the sine table's half angles, `0x56C9B8` by 1/4 `0xBBC7EC`, `0x56C9C0` by 1/14
    /// `0xBEB2E8`; `D3DXMatrixRotationQuaternion` `0x96BC82`), answered in the next frame ([`Pilot::fan`]). The exe's
    /// rays pass the helicopter only (`0x56CC4A`); DEPARTURE: the world's ray passes its winch cargo too. INFERRED: a ray
    /// that strikes nothing answers 1.0 (Havok's cast output starts at 1).
    fn send_fan(&mut self, way: Vec3, length: f32, angle: f32) {
        let a = SINES / TAU * angle;
        let half = |i: i32| {
            let i = i as u32;
            Quat::from_xyzw(0.0, sine(i), 0.0, -0.0 - sine(i.wrapping_sub(0x800))).normalize()
        };
        let first = half((0.5 - a * 0.25) as i32);
        let step = half((a * f32::from_bits(0x3D92_4925) + 0.5) as i32);
        let mut v = first * (way * length);
        let mut fan = [1.0; 8];
        for struck in &mut fan {
            let at = self.f.pos;
            *struck = self.world.ray(at, at + v, RAY_LAYERS, self.f.vehicle).map_or(1.0, |s| s.fraction);
            v = step * v;
        }
        self.p.fan_sent = Some(fan);
    }

    /// `0x56C410`: the point is at least `+0x58` over what is under it (a ray from 2 m above it).
    fn lifted_over_ground(&mut self, to: Vec3) -> Vec3 {
        let floor = self.p.tuning[FLOOR];
        match self.world.ray(to + Vec3::Y * 2.0, to - Vec3::Y * floor, RAY_LAYERS, self.f.vehicle) {
            Some(s) => s.point + Vec3::Y * floor,
            None => to,
        }
    }

    /// `0x56C270`: within half a metre he holds its height; within `MaxFwdSpeed` metres he slows in proportion. `from_winch`
    /// (its fourth argument, the low byte of `[ebp+0x14]`, `cmp byte ptr` at `0x56C29D`) takes the flat way from the record's
    /// winch point (`+0xB0`, `+0xB8`, `0x56C2E8`) where 0 takes it from his place (`+0x280`, `+0x288`, `0x56C2DA`). The height is
    /// `to.y` less his `+0x10` in both. The same way gives `to_heading` (`+0xC8`), the distance and the vector of `solve`.
    fn toward(&mut self, to: Vec3, speed: f32, face: bool, from_winch: bool) {
        let most = if self.p.flags & 2 != 0 { self.p.max_fwd / self.p.scale } else { self.p.max_fwd };
        let (ox, oz) = if from_winch { (self.p.winch_point.x, self.p.winch_point.z) } else { (self.f.pos.x, self.f.pos.z) };
        let d = Vec3::new(to.x - ox, to.y - self.p.y, to.z - oz);
        self.p.to_heading = heading_to(d.x, d.z);
        let far = (d.z * d.z + d.y * d.y + d.x * d.x).sqrt();
        if 0.5 > far {
            self.hold(to.y, false);
        } else if most > far {
            self.solve(d, far / most * speed, face);
        } else {
            self.solve(d, speed, face);
        }
    }

    /// `0x56C020` with `0x56BCD0`: with `face` (its fourth argument, `0x56C074`) face the point (`0x56C1EA`: the heading
    /// `+0xC8`; the turn to the way it moves when `inner + 0x360` bit 1 is set, `0x56C096`, is not ported), and want
    /// along each axis what the most speeds allow of the way. Measured (hits_calls, runs/pilotsys): HeliAttack's state 0
    /// passes no face (`0x56C270` from `0x56D458` with 0) and posts one yaw a frame, to the target (`0x54AD90`).
    fn solve(&mut self, d: Vec3, speed: f32, face: bool) {
        if face {
            self.world.unported("0x56C096: inner+0x360 bit 1 turns the pilot to the way he moves (not read: taken clear)", 0x56_C096);
            self.yaw_to(self.p.to_heading);
        }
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

    /// `0x54A690`: the point on the circle around the target, in the exe's own operations and their order. The base is the
    /// target's place when the height is 0 (`UCOMISS`, `JP` at `0x54A6AD`: a NaN height takes the lead), with `y` the target's
    /// height truncated to a multiple of 5 (`0xB9854C`, `0xB9B700`); otherwise the lead's `x` and `z` and the target's `y`.
    /// The point is `((cos·0 - sin)·R + base.x) + 0·h`, `((R·0) + base.y) + 1·h`, `((sin·0 + cos)·R + base.z) + 0·h`: the
    /// zero products keep the exe's signs and its NaN and infinity from a height or radius that is not finite.
    fn circle_point(&self, a: &Aim) -> Vec3 {
        let h = self.p.tuning[HEIGHT];
        let r = self.p.tuning[RADIUS];
        let (bx, by, bz) = if h == 0.0 { (a.at.x, cvttss2si(a.at.y * 0.2) as f32 * 5.0, a.at.z) } else { (a.lead.x, a.at.y, a.lead.z) };
        let (s, c) = sin_cos(self.p.angle);
        let x = ((c * 0.0 - s) * r + bx) + 0.0 * h;
        let y = (r * 0.0 + by) + 1.0 * h;
        let z = ((s * 0.0 + c) * r + bz) + 0.0 * h;
        Vec3::new(x, y, z)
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
            // `0x54AD09`: no face (its yaw is `0x54AD90`'s, to the target), lifted
            self.fly_to(at, 1.0, false, true);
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
        ring(out, f.vehicle, control::CLEAR, 0.0);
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
        // `0x55C0F0` (body `0x4D6B36`, then `0x55C0F7`): with a vehicle, `0x55BCB0(7)` when `inner + 0x1C` has 0x800, else
        // `0x55BCB0(1)` when `inner + 0x70E` has bit 2 and (bit 0, or the square of the target's distance `+0x5C` under `[0xBEAAD0]`); then it
        // answers `0x55BEA0`: whether the AI manager's list (`[0x1175E54] + 0x11400`) holds a record of kind 3 for his
        // vehicle (each one he is hostile to, `0x544380`, gets `+0x1C` 0.5 and `+0x0C` the clock + 2). A yes ends the
        // frame's attack. The list and `0x55BCB0` (slot `0x244FA48`) are not ported: no record, he goes on
        world.unported("0x55C0F0: 0x55BCB0 and the AI manager's kind-3 records of his vehicle (0x55BEA0, [0x1175E54]+0x11400): none, he goes on", 0x55_BEA0);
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

/// `0x5490F0`, `HeliTakeoff`: full climb (`0xB9B664`, posted to the ring at `0x54915E`) until he is 10 m over the ground
/// (`0xB9C174`) and in the air ([`HeliFacts::airborne`], `0x549111`), then the climb is put to 0 by the climb setter
/// (`0x549123`, `0x56B6D0`) and it is done.
pub fn takeoff(pilot: Option<&Pilot>, f: Option<&HeliFacts>, kind: u8, out: &mut Vec<Command>) -> Outcome {
    if kind != PILOT_KIND {
        return Outcome::Done;
    }
    let (Some(p), Some(f)) = (pilot, f) else { return Outcome::Done };
    if 10.0 > p.agl || !f.airborne {
        ring(out, f.vehicle, control::CLIMB, 1.0);
        return Outcome::Goes;
    }
    set_climb(out, f.vehicle, 0.0);
    Outcome::Done
}

/// `0x548F70`, the start of `HeliIdle`: the record's bit 7 (hold where he is, [`idle`]) is set when he is in the air and
/// over 0.2 m (`0xB9854C`) above the ground, and cleared otherwise.
pub fn idle_start(pilot: Option<&mut Pilot>, f: Option<&HeliFacts>, kind: u8) {
    if kind != PILOT_KIND {
        return;
    }
    let Some(p) = pilot else { return };
    let hold = f.is_some_and(|f| f.airborne) && p.agl > 0.2;
    p.flags = (p.flags & 0x7F) | if hold { 0x80 } else { 0 };
}

/// The goal `HeliDeliver` works for (the agent's `+0x7F4`): its place (`+0x08`) and the cargo's drop height (`+0x3C`,
/// 0.0 for a goal that gives none: a `MoveTo`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeliverGoal {
    pub at: Vec3,
    pub height: f32,
}

/// `0x549650`, `HeliDeliver` (the action of `Ai.Deliver`'s goal 0x1A and of a pilot's `MoveTo`): with a cargo on the winch
/// (record bit 1) he flies the cargo to the goal and lets it go (`SecondarySwitch` twice, `0x56B790`) where it will
/// land on the place; without one (`0x549560`) he flies on ahead. Always goes on (2).
/// The steering reads the agent's frame time (`inner + 0x508`, `0x56CD48`) whoever calls it: `dt`.
pub fn deliver(pilot: Option<&mut Pilot>, f: Option<&HeliFacts>, kind: u8, goal: Option<DeliverGoal>, dt: f32, out: &mut Vec<Command>, world: &mut dyn MindWorld) -> Outcome {
    if kind != PILOT_KIND {
        return Outcome::Done;
    }
    let (Some(p), Some(f)) = (pilot, f) else { return Outcome::Done };
    // `0x549675`: no goal is 4
    let Some(g) = goal else { return Outcome::Failed };
    if turns_in_place(p, world) {
        return Outcome::Goes;
    }
    let mut fly = Fly { p, f, dt, out, world };
    if fly.p.flags & 2 == 0 {
        // `0x549560`: straight ahead, 1000 m (`0xDFDDC8`) at his height
        fly.p.flags &= 0xBF;
        let (s, c) = sin_cos(heading_of(f.rotation));
        let ahead = Vec3::new(f.pos.x + s * 1000.0, f.pos.y, f.pos.z + c * 1000.0);
        // `0x549639`: face (`0x549612`), lifted (`0x5495EF`)
        fly.fly_to(ahead, 1.0, true, true);
        return Outcome::Goes;
    }
    // `0x549A3B`, `0x549A46` (and `0x549B1C`, `0x549B27`): the press setter twice
    let release = |fly: &mut Fly| {
        press_secondary(fly.out, fly.f.vehicle);
        press_secondary(fly.out, fly.f.vehicle);
    };
    if g.height == 0.0 {
        // `0x549A57`: to the place by the winch bone; there, steady and low enough, the cargo goes
        let (dx, dz) = (g.at.x - fly.p.winch_point.x, g.at.z - fly.p.winch_point.z);
        let far = (dz * dz + dx * dx).sqrt();
        if far > f.radius {
            fly.p.to_heading = heading_of(f.rotation);
            // `0x549AC6`: face (`0x549AB5`), not lifted (`0x549AB3`)
            fly.fly_to(g.at, 1.0, true, false);
            return Outcome::Goes;
        }
        // `0x549AF6`: the goal's own height (`+0xD8`, when its `+0xE8` bit 4 is set) is not read: taken 0
        if fly.p.flags & 0x20 != 0 && far <= 2.0 && fly.p.agl <= 0.0 {
            release(&mut fly);
            let floor = fly.p.tuning[FLOOR];
            fly.hold(floor, true);
            return Outcome::Goes;
        }
        // `0x549B58`: no face (`0x549B4F`), from the winch point (the fourth argument is 1)
        fly.toward(g.at, 1.0, false, true);
        return Outcome::Goes;
    }
    // `0x5496BD`: the cargo's place and velocity (his own without its owner)
    let (cargo, v) = match f.winch.and_then(|w| w.load) {
        Some(l) => (l.pos, Vec3::new(l.velocity.x, f.velocity.y, l.velocity.z)),
        None => (f.pos, f.velocity),
    };
    let (dx, dz) = (g.at.x - f.pos.x, g.at.z - f.pos.z);
    let way = Vec3::new(dx, 0.0, dz).normalize_or_zero();
    let flat2 = dx * dx + dz * dz;
    let flat = flat2.sqrt();
    let lead = (flat * 0.75).min(50.0);
    let base = Vec3::new(f.pos.x, g.at.y, f.pos.z);
    if flat > 10.0 {
        // `0x54989A`: face (measured: the copter drop's `0x56C270` calls from `0x56D4D5` carry 1), not lifted (`0x549859`)
        fly.fly_to(base + way * lead, 1.0, true, false);
    } else {
        // `0x5498B4`: no face (`0x5498AB`), from the winch point (the fourth argument is 1)
        fly.toward(g.at, 1.0, false, true);
    }
    // `0x5498BD`: where the cargo lands if let go now, falling `h` at 2/9 s² a metre (`0xBEB8D4`)
    let h = cargo.y - g.at.y;
    let t = (h * 0.222_222_22).sqrt();
    let lands = Vec3::new(f.pos.x + v.x * t, f.pos.y, f.pos.z + v.z * t);
    let slow = v.z * v.z + v.x * v.x < 1.0;
    let near = |a: Vec3| {
        let (x, z) = (a.x - g.at.x, a.z - g.at.z);
        z * z + x * x
    };
    let drop = if slow && near(cargo) < 25.0 {
        true
    } else {
        let toward = dz * v.z + dx * v.x > 0.0;
        let past = (g.at.z - lands.z) * v.z + (g.at.x - lands.x) * v.x + (g.at.y - lands.y) * 0.0 < 0.0;
        toward && past && h < 20.0 && flat2 < 900.0 && near(lands) < 225.0
    };
    if drop {
        release(&mut fly);
    }
    Outcome::Goes
}

/// The control `SecondarySwitch` that [`press_secondary`] (`0x56B790`) posts.
const SECONDARY_SWITCH: u32 = 0xB422_F25E;

/// `0x548FC0`, `HeliIdle`: no record is done (3, `0x548FD8`); with the record's bit 7 ([`idle_start`]) he holds his
/// height over the ground (`0x56BB60` from `0x549011`); otherwise forward, right and yaw 0 and the climb that keeps him up.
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
    // `0x549095`..`0x5490C2`: the four setters, forward, right and yaw 0, then the climb
    set_forward(out, f.vehicle, 0.0);
    set_right(out, f.vehicle, 0.0);
    set_yaw(out, f.vehicle, 0.0);
    set_climb(out, f.vehicle, -1.0);
    Outcome::Goes
}

/// `[0xB9B980]`: the search radius of `HeliLand`'s request, and how far its point may move before a new one.
const LAND_SEARCH: f32 = 20.0;
/// `[0xBEAE48]`, `[0xB9B688]`: the request's OuterRadius is the helicopter's flat diagonal times 0.375, its InnerRadius
/// that times 0.3.
const LAND_OUTER: f32 = 0.375;
const LAND_INNER: f32 = 0.3;
/// `[0xBA874C]`: farther from the point than this he flies to it while the search runs.
const LAND_NEAR: f32 = 400.0;
/// `[0xB9854C]`, `[0xB92B58]`, `[0xBB3E44]`, `[0xBBB99C]`, `[0xDFDB5C]`: the descent's climb (`0x56D5B0`).
const DESCEND_FLOOR: f32 = 0.2;
const DESCEND_RATE: f32 = 0.1;
const DESCEND_CAP: f32 = 0.9;
const DESCEND_MOST: f32 = 0.5;
const DESCEND_DOWN: f32 = -1.0;

/// What `HeliLand` works with: the goal's point (`inner + 0x7F4`, none without a Location) and the AI manager's
/// drop-zone queue.
pub struct LandGoal<'a> {
    pub point: Option<Vec3>,
    pub zones: &'a std::cell::RefCell<crate::drop_zone::DropZoneQueue>,
}

/// `0x549170`, `HeliLand`: a drop-zone request (`0x567740`) for a place to land around the goal's point (his own point on
/// the ground without one); while it runs he hovers at his least height within 400 m of the point and flies to it from
/// farther; a request that found nothing holds him where he is and the goal fails; one that found a place is kept alive
/// (`0x567850`) while he flies over it and comes down on it (`0x56D5B0`); on the ground he lets go of the controls with
/// the climb at -1 and it is done. A point moved more than 20 m from the request's asks again.
pub fn land(pilot: Option<&mut Pilot>, f: Option<&HeliFacts>, kind: u8, goal: LandGoal, dt: f32, out: &mut Vec<Command>, world: &mut dyn MindWorld) -> Outcome {
    if kind != PILOT_KIND {
        return Outcome::Done;
    }
    let (Some(p), Some(f)) = (pilot, f) else { return Outcome::Done };
    if turns_in_place(p, world) {
        return Outcome::Goes;
    }
    p.flags &= 0xBF;
    let zones = goal.zones;
    let point = goal.point.unwrap_or(Vec3::new(f.pos.x, f.pos.y - p.agl, f.pos.z));
    let found = (p.drop_zone != 0).then(|| zones.borrow().find(p.drop_zone).copied()).flatten();
    let mut fly = Fly { p, f, dt, out, world };
    if let Some(r) = found {
        let (dx, dz) = (r.ask.location[0] - point.x, r.ask.location[2] - point.z);
        // the root `0x401740` is x87, compared there (`fcomip`)
        if f64::from(dz * dz + dx * dx).sqrt() <= f64::from(LAND_SEARCH) {
            return land_on(&mut fly, &r, point, zones);
        }
        // `0x5492B5`: the point moved; the old request goes
        zones.borrow_mut().remove(fly.p.drop_zone);
    }
    // `0x5492C8`: the request: OuterRadius from his flat diagonal, the tolerances and the height from his `AiHelicopter`
    // words, the helicopter and its cargo passed over, no water, no height test
    let (bx, bz) = (f.box_max.x - f.box_min.x, f.box_max.z - f.box_min.z);
    let diagonal = f64::from(bz * bz + bx * bx).sqrt() * f64::from(LAND_OUTER);
    let ask = crate::drop_zone::DropZoneAsk {
        location: point.to_array(),
        search_radius: LAND_SEARCH,
        inner_radius: (diagonal * f64::from(LAND_INNER)) as f32,
        outer_radius: diagonal as f32,
        inner_tolerance: fly.p.tuning[6],
        outer_tolerance: fly.p.tuning[7],
        height_max: (f.box_max.y - f.box_min.y) + fly.p.tuning[FLOOR],
        key: f.vehicle,
        key2: fly.p.cargo,
        water: false,
        no_height_restriction: true,
    };
    let serial = zones.borrow_mut().add(&ask, (0, 0));
    if serial != 0 {
        fly.p.drop_zone = serial;
    }
    Outcome::Goes
}

/// `0x54939F`..`0x549552`: what `HeliLand` does with the request `r` it holds.
fn land_on(fly: &mut Fly, r: &crate::drop_zone::DropZoneRecord, point: Vec3, zones: &std::cell::RefCell<crate::drop_zone::DropZoneQueue>) -> Outcome {
    if r.state >= 6 {
        let agl = fly.p.agl;
        fly.hold(agl, true);
        zones.borrow_mut().remove(r.serial);
        return Outcome::Failed;
    }
    if r.state <= 4 {
        let (dx, dz) = (point.x - fly.f.pos.x, point.z - fly.f.pos.z);
        if f64::from(LAND_NEAR) > f64::from(dz * dz + dx * dx).sqrt() {
            let floor = fly.p.tuning[FLOOR];
            fly.hold(floor, true);
        } else {
            fly.fly_to(point, 1.0, true, true);
        }
        return Outcome::Goes;
    }
    zones.borrow_mut().keep_alive(r.serial);
    let at = Vec3::from(r.at);
    let (dx, dz) = (at.x - fly.f.pos.x, at.z - fly.f.pos.z);
    // `0x549491`: the x87 root against half the InnerRadius, its float against the OuterRadius
    let far = f64::from(dz * dz + dx * dx).sqrt();
    // `inner + 0x70D` bit 0 is [`HeliFacts::airborne`]: on the ground he is done
    if !fly.f.airborne {
        set_forward(fly.out, fly.f.vehicle, 0.0);
        set_right(fly.out, fly.f.vehicle, 0.0);
        set_climb(fly.out, fly.f.vehicle, DESCEND_DOWN);
        return Outcome::Done;
    }
    // `[0xBBB99C]` = 0.5
    if f64::from(r.ask.inner_radius) * 0.5 > far {
        fly.descend();
    } else if r.ask.outer_radius > far as f32 {
        // `0x549520`: no face, from his place (the fourth argument is 0)
        fly.toward(at, 1.0, false, false);
    } else {
        fly.fly_to(at, 1.0, true, false);
    }
    Outcome::Goes
}

impl Fly<'_> {
    /// `0x56D5B0`: he keeps his heading and stops, and comes down the slower the lower he is (at a metre a second once
    /// within 0.2 m of the ground).
    fn descend(&mut self) {
        self.yaw_to(heading_of(self.f.rotation));
        let smooth = self.p.flags >> 6 & 1 != 0;
        self.right(0.0, smooth);
        self.forward(0.0);
        let climb = if self.p.agl > DESCEND_FLOOR {
            let a = (self.p.agl - DESCEND_FLOOR) * DESCEND_RATE;
            let a = a * a;
            let a = if a > DESCEND_CAP { DESCEND_CAP } else { a } + DESCEND_RATE;
            -0.0 - if a > DESCEND_MOST { DESCEND_MOST } else { a }
        } else {
            DESCEND_DOWN
        };
        let climb = self.scaled(climb);
        self.post(control::CLIMB, climb);
    }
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

    /// `[0xCF2900 + 4·i]`, the exe's own table (`mercs2_core::sine`, read from the image): entries 0, 1 (`0xCF2904`,
    /// `da0f493a`), 1000, 2048 and 4096 (`0xCF6900`, `4dbdbbb3`, read this session with `ghidra_read_bytes`) are checked. Entry 4096 is
    /// `-8.7423e-8` in the exe, 31 ulps from the correctly rounded `sin` of the f32 angle `π` (`-8.742278e-8`), which is what
    /// the port's old `f64` reconstruction gave.
    #[test]
    fn the_sine_table_reads_as_the_exes() {
        assert_eq!(sine(0), 0.0);
        assert_eq!(sine(2048), 1.0);
        assert_eq!(sine(1).to_bits(), 0x3A49_0FDA);
        assert_eq!(sine(1000).to_bits(), 0x3F31_A81D);
        assert_eq!(sine(4096).to_bits(), 0xB3BB_BD4D);
    }

    pub(super) fn alouette() -> HeliFacts {
        HeliFacts {
            vehicle: 9,
            pos: Vec3::new(0.0, 0.5, 12.0),
            rotation: Quat::IDENTITY,
            velocity: Vec3::ZERO,
            box_min: Vec3::ZERO,
            box_max: Vec3::new(1.0, 2.0, 1.0),
            radius: 0.5,
            airborne: true,
            ground: Some(0.0),
            water: None,
            flight: Some([10.0, 30.0, 15.0]),
            tuning: Some([10.0, 80.0, 20.0, 30.0, 20.0, 5.0, 1.0, 0.0, 20.0]),
            winch: None,
        }
    }

    /// The first point is the far side of the circle (the angle turns by π before it is used), 20 m over the target;
    /// he climbs and flies to it while he turns to the target.
    #[test]
    fn the_first_point_is_behind_the_target() {
        let f = alouette();
        let mut world = crate::mind::tests::field();
        let mut p = Pilot::new(&f, &mut world);
        p.update(&f, 1.0 / 60.0, &mut Vec::new(), &mut world);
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
        // the original posts 5 a frame in state 0 (0x538C00 1330 calls = 224 x 5 + 210 x 1, run 1218_160526): the yaw
        // once, to the target (0x54AD90); the fly passes no face
        assert_eq!(posted(control::YAW).len(), 1, "to the target only");
        assert_eq!(out.len(), 5, "CLEAR, then climb, forward, right and yaw");
    }

    /// `0x5851B0`'s asynchronous path: the record's ground is what the ray of the frame before struck; a miss keeps it,
    /// and `+0x0C` is 10 m under it.
    #[test]
    fn the_ground_is_the_ray_of_the_frame_before() {
        let mut f = alouette();
        let mut world = crate::mind::tests::field();
        let mut p = Pilot::new(&f, &mut world);
        f.ground = Some(5.0);
        p.update(&f, 1.0 / 60.0, &mut Vec::new(), &mut world);
        assert_eq!((p.ground, p.below), (0.0, 0.0), "the first ray is only sent");
        f.ground = None;
        p.update(&f, 1.0 / 60.0, &mut Vec::new(), &mut world);
        assert_eq!((p.ground, p.below), (5.0, -5.0));
        f.ground = Some(7.0);
        p.update(&f, 1.0 / 60.0, &mut Vec::new(), &mut world);
        assert_eq!((p.ground, p.below), (5.0, -5.0), "the ray before struck nothing");
        p.update(&f, 1.0 / 60.0, &mut Vec::new(), &mut world);
        assert_eq!(p.ground, 7.0);
        assert_eq!(p.agl, 0.0, "a ground over him is no height under 0");
        f.water = Some(-2.0);
        p.update(&f, 1.0 / 60.0, &mut Vec::new(), &mut world);
        assert_eq!((p.ground, p.below), (7.0, -2.0), "the water's height takes the place of 10 m under the strike");
    }

    /// `0x548F70`: in the air and over 0.2 m up, HeliIdle holds (`0x56BB60`: climb, yaw, right, forward); on the ground
    /// it posts the four setters. `0x5490F0` climbs while he is on the ground, however high.
    #[test]
    fn idle_holds_only_in_the_air() {
        let mut f = alouette();
        let mut world = crate::mind::tests::field();
        let mut p = Pilot::new(&f, &mut world);
        p.agl = 0.5;
        let controls = |out: &[Command]| out.iter().filter_map(|c| if let Command::Heli { control, .. } = *c { Some(control) } else { None }).collect::<Vec<u32>>();
        for (airborne, posts) in [(true, [control::CLIMB, control::YAW, control::RIGHT, control::FORWARD]), (false, [control::FORWARD, control::RIGHT, control::YAW, control::CLIMB])] {
            f.airborne = airborne;
            idle_start(Some(&mut p), Some(&f), PILOT_KIND);
            let mut out = Vec::new();
            assert_eq!(idle(Some(&mut p), Some(&f), PILOT_KIND, &mut out, &mut world), Outcome::Goes);
            assert_eq!(controls(&out), posts, "airborne {airborne}");
        }
        p.agl = 30.0;
        let mut out = Vec::new();
        assert_eq!(takeoff(Some(&p), Some(&f), PILOT_KIND, &mut out), Outcome::Goes, "on the ground");
        f.airborne = true;
        assert_eq!(takeoff(Some(&p), Some(&f), PILOT_KIND, &mut out), Outcome::Done);
    }

    /// `0x549170`: the first think asks the queue (`0x549380`) for a place around the goal's point, with the helicopter and
    /// its cargo passed over and no height test; while it searches he hovers within 400 m; once found, in the air over it
    /// he comes down (`0x56D5B0`), on the ground he is done with the climb at -1; a place not found fails the goal.
    #[test]
    fn heliland_asks_the_queue_then_comes_down_on_its_answer() {
        let mut f = alouette();
        let mut world = crate::mind::tests::field();
        let mut p = Pilot::new(&f, &mut world);
        p.cargo = 77;
        p.agl = 5.0;
        let zones = std::cell::RefCell::new(crate::drop_zone::DropZoneQueue::default());
        let goal = Some(Vec3::new(0.0, 50.0, 12.0));
        let mut out = Vec::new();
        assert_eq!(land(Some(&mut p), Some(&f), PILOT_KIND, LandGoal { point: goal, zones: &zones }, 1.0 / 60.0, &mut out, &mut world), Outcome::Goes);
        assert_eq!((p.drop_zone, zones.borrow().count()), (1, 1));
        let r = *zones.borrow().find(1).unwrap();
        // the box is 1 x 1 flat: OR = √2·0.375, IR = that ·0.3; HM = 2 m tall + the floor word 10
        let d = 2f64.sqrt() * 0.375;
        assert_eq!((r.ask.outer_radius, r.ask.inner_radius), (d as f32, (d * f64::from(0.3f32)) as f32));
        assert_eq!((r.ask.search_radius, r.ask.height_max, r.ask.key, r.ask.key2), (20.0, 12.0, 9, 77));
        assert!(r.ask.no_height_restriction && !r.ask.water);
        // still searching, within 400 m: he holds his floor
        out.clear();
        assert_eq!(land(Some(&mut p), Some(&f), PILOT_KIND, LandGoal { point: goal, zones: &zones }, 1.0 / 60.0, &mut out, &mut world), Outcome::Goes);
        assert_eq!(zones.borrow().count(), 1, "the same request");
        // found right under him: he comes down, a climb only (the descent), and the request is kept alive
        zones.borrow_mut().settle(1, 5, [0.0, 0.0, 12.0]);
        out.clear();
        assert_eq!(land(Some(&mut p), Some(&f), PILOT_KIND, LandGoal { point: goal, zones: &zones }, 1.0 / 60.0, &mut out, &mut world), Outcome::Goes);
        let climb: Vec<f32> = out.iter().filter_map(|c| if let Command::Heli { control: control::CLIMB, value, .. } = *c { Some(value) } else { None }).collect();
        // (5 - 0.2)·0.1 squared, + 0.1, at most 0.5: -0.3304
        assert_eq!(climb, [-0.0 - (((5.0f32 - 0.2) * 0.1) * ((5.0f32 - 0.2) * 0.1) + 0.1)]);
        f.airborne = false;
        assert_eq!(land(Some(&mut p), Some(&f), PILOT_KIND, LandGoal { point: goal, zones: &zones }, 1.0 / 60.0, &mut Vec::new(), &mut world), Outcome::Done);
        // a place not found: the goal fails and the request goes
        zones.borrow_mut().settle(1, 6, [0.0, 0.0, 12.0]);
        assert_eq!(land(Some(&mut p), Some(&f), PILOT_KIND, LandGoal { point: goal, zones: &zones }, 1.0 / 60.0, &mut Vec::new(), &mut world), Outcome::Failed);
        assert_eq!(zones.borrow().count(), 0);
    }

    /// The open field with its ground at y 0: a ray down across it strikes there.
    struct Floor(crate::mind::tests::Field);

    impl MindWorld for Floor {
        fn throw_wait(&mut self) -> &mut f32 {
            self.0.throw_wait()
        }
        fn free(&mut self, own: u32, other: u32, from: Vec3, to: Vec3) -> bool {
            self.0.free(own, other, from, to)
        }
        fn sees(&mut self, own: u32, other: u32, from: Vec3, to: Vec3) -> bool {
            self.0.sees(own, other, from, to)
        }
        fn melee_sight(&mut self, target: u32, from: Vec3, to: Vec3) -> bool {
            self.0.melee_sight(target, from, to)
        }
        fn in_the_way(&mut self, own: u32, other: u32, from: Vec3, to: Vec3) -> Option<crate::search::Struck> {
            self.0.in_the_way(own, other, from, to)
        }
        fn claim(&mut self, own: u32, c: &crate::cover::Cover, t: f32) -> bool {
            self.0.claim(own, c, t)
        }
        fn claim_seat(&mut self, own: u32, seat: u32, a: f32, b: f32) -> bool {
            self.0.claim_seat(own, seat, a, b)
        }
        fn unit(&mut self) -> f32 {
            self.0.unit()
        }
        fn normal(&mut self, spare: &mut Option<f32>) -> f32 {
            self.0.normal(spare)
        }
        fn draw(&mut self) -> u32 {
            self.0.draw()
        }
        fn unported(&mut self, what: &'static str, at: u32) {
            self.0.unported(what, at)
        }
        fn drop_zones(&mut self) -> std::rc::Rc<std::cell::RefCell<crate::drop_zone::DropZoneQueue>> {
            self.0.drop_zones()
        }
        fn seat_arc_covers(&mut self, own: u32, target: &crate::mind::Known, scale: f32) -> bool {
            self.0.seat_arc_covers(own, target, scale)
        }
        fn ray(&mut self, from: Vec3, to: Vec3, _: u32, _: u32) -> Option<crate::search::Struck> {
            (from.y > 0.0 && 0.0 >= to.y).then(|| {
                let t = from.y / (from.y - to.y);
                crate::search::Struck { point: (from + (to - from) * t).with_y(0.0), fraction: t, owner: 1, kind: 0 }
            })
        }
        /// An unturned box strikes the ground where its bottom reaches y 0.
        fn sweep_box(&mut self, size: Vec3, _: Quat, from: Vec3, to: Vec3, layers: u32, ignore: &[u32]) -> Option<crate::search::Struck> {
            let half = Vec3::Y * (size.y * 0.5);
            self.ray(from - half, to - half, layers, ignore[0])
        }
    }

    /// `0x56CD30`'s fourth argument: lifted, he steers at the point raised to `+0x58` (10 m) over the ground the ray
    /// `0x56C410` strikes; not lifted (HeliDeliver's `0x54989A`, `0x549AC6`), at the point itself.
    #[test]
    fn the_point_is_lifted_over_the_ground_only_when_asked() {
        let f = HeliFacts { pos: Vec3::new(0.0, 15.0, 0.0), ..alouette() };
        let pitch = |lift: bool| {
            let mut world = Floor(crate::mind::tests::field());
            let mut p = Pilot::new(&f, &mut world);
            p.update(&f, 1.0 / 60.0, &mut Vec::new(), &mut world);
            Fly { p: &mut p, f: &f, dt: 1.0 / 60.0, out: &mut Vec::new(), world: &mut world }.fly_to(Vec3::new(0.0, 0.0, -30.0), 1.0, true, lift);
            p.pitch
        };
        let (low, high) = (pitch(false), pitch(true));
        assert!((low - (-15.0f32 / 30.0).atan()).abs() < 1e-6, "{low}");
        assert!((high - (-5.0f32 / 30.0).atan()).abs() < 1e-6, "{high}");
    }

    /// `0x56D462`: while the avoidance holds he still flies to the point ahead, turns his steering to the clearer side
    /// of the fan sent the frame before, and sends a new fan of eight rays.
    #[test]
    fn avoidance_steers_and_sends_a_fan() {
        let f = alouette();
        let mut world = crate::mind::tests::field();
        let mut p = Pilot::new(&f, &mut world);
        p.update(&f, 1.0 / 60.0, &mut Vec::new(), &mut world);
        p.timers[AVOID] = 1.0;
        p.timers[STEER_HELD] = 1.0;
        p.fan = Some([0.2, 0.2, 0.2, 0.2, 1.0, 1.0, 1.0, 1.0]);
        assert_eq!(p.fan_steer(), -2.0, "the last four are clear: (0 - 1) * 2");
        let heading = p.heading;
        let mut out = Vec::new();
        Fly { p: &mut p, f: &f, dt: 1.0 / 60.0, out: &mut out, world: &mut world }.fly_to(Vec3::new(0.0, 20.0, -80.0), 1.0, false, true);
        assert_eq!(out.len(), 3, "forward, right and climb to the point ahead: {out:?}");
        assert!(p.fan_sent.is_some_and(|f| f == [1.0; 8]), "nothing struck in the field");
        assert!(p.heading > heading - 1.0 && p.fan.is_some());
        p.update(&f, 1.0 / 60.0, &mut Vec::new(), &mut world);
        assert_eq!((p.fan, p.fan_sent), (Some([1.0; 8]), None), "read the frame after");
        assert_eq!(p.fan_steer(), 0.0);
    }

    /// `0x555184`: the yaw post reads the heading the agent's update saw in the frame before.
    #[test]
    fn the_last_heading_is_the_frame_befores() {
        let mut f = alouette();
        let mut world = crate::mind::tests::field();
        let mut p = Pilot::new(&f, &mut world);
        p.update(&f, 1.0 / 60.0, &mut Vec::new(), &mut world);
        assert_eq!(p.last_heading, 0.0);
        f.rotation = Quat::from_rotation_y(0.5);
        p.update(&f, 1.0 / 60.0, &mut Vec::new(), &mut world);
        assert_eq!(p.last_heading, 0.0);
        p.update(&f, 1.0 / 60.0, &mut Vec::new(), &mut world);
        assert!((p.last_heading - 0.5).abs() < 1e-6);
    }

    /// `0x556105`: only an `AiHelicopter` word 7 below 0 is raised to 1.5; 0 and above are kept.
    #[test]
    fn word_seven_is_raised_only_below_zero() {
        let mut f = alouette();
        let mut world = crate::mind::tests::field();
        for (w, kept) in [(2.0, 2.0), (0.0, 0.0), (-1.0, 1.5)] {
            let mut t = f.tuning.unwrap_or_default();
            t[7] = w;
            f.tuning = Some(t);
            assert_eq!(Pilot::new(&f, &mut world).tuning[7], kept, "word 7 {w}");
        }
    }

    /// `0x55684D`: a winch cargo without an owner makes the pilot press `SecondarySwitch` twice, through the press
    /// setter `0x56B790`; the share of the controls stays 1.
    #[test]
    fn a_cargo_without_an_owner_is_let_go() {
        let mut f = alouette();
        f.winch = Some(WinchFacts { state: 1, length: 5.0, point: f.pos, hook: f.pos, hook_velocity: Vec3::ZERO, cargo: 77, load: None });
        let mut world = crate::mind::tests::field();
        let mut p = Pilot::new(&f, &mut world);
        let mut out = Vec::new();
        p.update(&f, 1.0 / 60.0, &mut out, &mut world);
        let presses: Vec<_> = out.iter().map(|c| if let Command::Heli { vehicle, control, value } = *c { (vehicle, control, value) } else { (0, 0, 0.0) }).collect();
        assert_eq!(presses, [(9, SECONDARY_SWITCH, 1.0), (9, SECONDARY_SWITCH, 1.0)]);
        assert_eq!((p.flags & 6, p.cargo, p.scale), (6, 77, 1.0));
    }
}

#[cfg(test)]
mod fn_vectors {
    use super::*;
    use crate::fn_vectors_support::{load, returned, same_f32, word};

    /// `0x54AB70`: one draw of `[0xDFCBAC]`, minus 1.0, times `[0xDF5808]`, stored at `+0x64` of the pilot block. The port's
    /// `Fly::circle` reaches it when the point is not free (`free_at` false: the block of the frame before): it draws once
    /// from `world.unit()` and stores it times `TAU` in `p.angle`. The test drives `circle` with a world whose `unit` is the
    /// game's generator seeded from the row, and compares the stored angle and the generator's state after. Before the draw
    /// `circle` makes none (`turn` is kept positive so its half-turn branch is not taken); after it come `hold` and the
    /// yaw, which draw none, so the one draw and the state after are the exe function's.
    #[test]
    fn fn_0054ab70_circle_angle_draw() {
        let v = load(include_str!("../tests/fn_vectors/0054ab70.vec"), "0x0054ab70");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (154, 0));
        let f = tests::alouette();
        let k = crate::mind::tests::known();
        for c in ok {
            let mut world = crate::mind::tests::field();
            world.lcg = Some(mercs2_core::random::Lcg::new(c.input_u32(1)));
            let mut p = Pilot::new(&f, &mut world);
            p.turn = 20.0;
            p.blocked_before = true;
            let a = aim_at(&f, &k);
            Fly { p: &mut p, f: &f, dt: 1.0 / 60.0, out: &mut Vec::new(), world: &mut world }.circle(&a);
            assert_eq!(p.angle.to_bits(), word(&c.outputs[0], 0x64), "case {} angle", c.index);
            assert_eq!(world.lcg.map(|l| l.state), Some(c.output_u32(1)), "case {} [0xDFCBAC]", c.index);
        }
    }

    /// `0x54A690`: the point on the circle round the target. The vectors run the exe's code on the aim (input 2: the target
    /// at `+0..+8`, the lead's `x` at `+0xC` and `z` at `+0x14`), the pilot record (input 3: the radius `+0x5C`, the height
    /// `+0x60`, the angle `+0x64`), and capture the point the exe writes at `edx` (output 2: three words; the fourth is not
    /// written). Input 1 is `edx`, an output, and has no bytes.
    #[test]
    fn fn_0054a690_circle_point() {
        let v = load(include_str!("../tests/fn_vectors/0054a690.vec"), "0x0054a690");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (78, 0));
        let f = tests::alouette();
        for c in ok {
            let (aim, pilot) = (&c.inputs[2], &c.inputs[3]);
            let fl = |b: &[u8], o: usize| f32::from_bits(word(b, o));
            let mut p = Pilot::default();
            (p.tuning[RADIUS], p.tuning[HEIGHT], p.angle) = (fl(pilot, 0x5C), fl(pilot, 0x60), fl(pilot, 0x64));
            let a = Aim { at: Vec3::new(fl(aim, 0), fl(aim, 4), fl(aim, 8)), lead: Vec3::new(fl(aim, 12), 0.0, fl(aim, 20)), unseen: 0.0, off: 0.0 };
            let mut world = crate::mind::tests::field();
            let got = Fly { p: &mut p, f: &f, dt: 1.0 / 60.0, out: &mut Vec::new(), world: &mut world }.circle_point(&a);
            let want = [0, 4, 8].map(|o| word(&c.outputs[2], o));
            let agrees = same_f32(want[0], got.x) && same_f32(want[1], got.y) && same_f32(want[2], got.z);
            assert!(agrees, "case {}: exe {:x?} port {:?}", c.index, want, [got.x, got.y, got.z]);
        }
    }
}

/// The exe's own bytes against `climb_to` and `Fly::descend` (`tests/fn_vectors/0056b7d0.vec`, `0056d5b0.vec`, made by
/// `mercs2_probe fn-vectors`; the ring post `0x538C00` is a recording stub in both specs).
#[cfg(test)]
mod fn_vectors_i2_ai_01 {
    use super::*;
    use crate::fn_vectors_support::{load, returned, same_f32, word};

    /// The calls the stub `ring` recorded: `u32 count`, then per call `u32 stub index`, `u32 return address`, the register
    /// word `esi` and the 16 bytes behind it ({vehicle, control, value, 0}).
    fn ring_calls(b: &[u8]) -> Vec<[u32; 4]> {
        let n = word(b, 0) as usize;
        let mut at = 4;
        let mut calls = Vec::new();
        for _ in 0..n {
            at += 12;
            calls.push([word(b, at), word(b, at + 4), word(b, at + 8), word(b, at + 12)]);
            at += 16;
        }
        assert_eq!(at, b.len(), "the calls output is exactly its calls");
        calls
    }

    /// What the port posted, as the stub records it.
    fn posted(out: &[Command]) -> Vec<[u32; 4]> {
        out.iter()
            .map(|c| match c {
                Command::Heli { vehicle, control, value } => [*vehicle, *control, value.to_bits(), 0],
                other => panic!("not a helicopter post: {other:?}"),
            })
            .collect()
    }

    fn same_posts(exe: &[[u32; 4]], port: &[[u32; 4]]) -> bool {
        exe.len() == port.len() && exe.iter().zip(port).all(|(e, p)| e[0] == p[0] && e[1] == p[1] && same_f32(e[2], f32::from_bits(p[2])) && e[3] == p[3])
    }

    /// `0x56B7D0`: the climb post. Input 0 is the agent (`+0x39C` the vehicle), input 1 the height's bits, input 3 the
    /// pilot record (the words `climb_to` reads: `+4`, `+8`, `+0xC`, `+0x10`, `+0x14`, `+0x58`, `+0xC4`, `+0xD0`).
    #[test]
    fn fn_0056b7d0_climb_to() {
        let v = load(include_str!("../tests/fn_vectors/0056b7d0.vec"), "0x0056b7d0");
        let (ok, other) = returned(&v);
        assert_eq!(other, 0);
        let (mut floor_taken, mut scaled, mut clamped) = (0, 0, 0);
        for c in &ok {
            let (inner, rec) = (&c.inputs[0], &c.inputs[3]);
            let fl = |o: usize| f32::from_bits(word(rec, o));
            let f = HeliFacts { vehicle: word(inner, 0x39C), ..tests::alouette() };
            let mut p = Pilot::default();
            (p.agl, p.ground, p.below, p.y, p.prev_y) = (fl(0x04), fl(0x08), fl(0x0C), fl(0x10), fl(0x14));
            (p.tuning[FLOOR], p.scale, p.flags) = (fl(0x58), fl(0xC4), rec[0xD0]);
            let mut out = Vec::new();
            climb_to(&mut out, &f, &p, c.input_f32(1));
            let want = ring_calls(&c.outputs[0]);
            assert!(same_posts(&want, &posted(&out)), "case {}: exe {:x?} port {:x?}", c.index, want, posted(&out));
            floor_taken += usize::from(c.input_u32(1) & 0xFF == 0 && p.tuning[FLOOR] > p.agl);
            scaled += usize::from(p.flags & 2 != 0);
            clamped += usize::from(out.iter().any(|c| matches!(c, Command::Heli { value, .. } if value.abs() == 1.0 || value.abs() == p.scale)));
        }
        assert!(floor_taken > 3 && scaled > 10 && clamped > 10, "floor {floor_taken} scaled {scaled} clamped {clamped}");
    }

    /// `0x56D5B0`: the four posts (yaw, right, forward, climb) and the right control the record keeps (`+0xCC`). Input 0 is
    /// the agent (`+0x290` the turn, `+0x39C` the vehicle, `+0x508` the frame time, `+0x518` the heading before), input 1 the
    /// pilot record (`+4`, `+0x38`, `+0x3C`, `+0xC4`, `+0xCC`, `+0xD0`); output 0 the recorded posts, output 1 the record.
    #[test]
    fn fn_0056d5b0_descend() {
        let v = load(include_str!("../tests/fn_vectors/0056d5b0.vec"), "0x0056d5b0");
        let (ok, other) = returned(&v);
        assert_eq!(other, 0);
        let (mut near, mut far, mut smooth, mut scaled) = (0, 0, 0, 0);
        for c in &ok {
            let (inner, rec) = (&c.inputs[0], &c.inputs[1]);
            let fl = |b: &[u8], o: usize| f32::from_bits(word(b, o));
            let rotation = Quat::from_xyzw(fl(inner, 0x290), fl(inner, 0x294), fl(inner, 0x298), fl(inner, 0x29C));
            let f = HeliFacts { vehicle: word(inner, 0x39C), rotation, ..tests::alouette() };
            let mut p = Pilot::default();
            (p.agl, p.speed, p.scale, p.right_held, p.flags) = (fl(rec, 4), [fl(rec, 0x3C), 0.0, fl(rec, 0x38)], fl(rec, 0xC4), fl(rec, 0xCC), rec[0xD0]);
            p.last_heading = fl(inner, 0x518);
            let mut world = crate::mind::tests::field();
            let mut out = Vec::new();
            Fly { p: &mut p, f: &f, dt: fl(inner, 0x508), out: &mut out, world: &mut world }.descend();
            let want = ring_calls(&c.outputs[0]);
            assert!(same_posts(&want, &posted(&out)), "case {}: exe {:x?} port {:x?}", c.index, want, posted(&out));
            assert!(same_f32(word(&c.outputs[1], 0xCC), p.right_held), "case {}: right held", c.index);
            near += usize::from(p.agl <= DESCEND_FLOOR);
            far += usize::from(p.agl > DESCEND_FLOOR);
            smooth += usize::from(p.flags >> 6 & 1 != 0);
            scaled += usize::from(p.flags & 2 != 0);
        }
        assert!(near > 3 && far > 3 && smooth > 3 && scaled > 3, "near {near} far {far} smooth {smooth} scaled {scaled}");
    }

    /// `0x56C270`: the flight toward a point, from the helicopter's place (the fourth argument 0, `0x56C2DA`) or from the
    /// record's winch point (1, `0x56C2E8`). Input 0 is the agent (`+0x280` his place, `+0x290` his turn, `+0x39C` the vehicle,
    /// `+0x518` his heading in the frame before, `+0x960` the record); input 1 the pointer to the point, 2 the speed, 3 face, 4
    /// the fourth argument, 5 the point's three floats, 6 the record (`+0x10`, `+0x14`, `+0x38`..`+0x40`, `+0x44`..`+0x4C`,
    /// `+0xB0`, `+0xB8`, `+0xC4`, `+0xCC`, `+0xD0`). Output 0 the posts, output 1 the record: `+0xC8` (the heading to the point,
    /// `0x56C379`) and `+0xCC` (the right control `solve` keeps).
    #[test]
    fn fn_0056c270_toward() {
        let v = load(include_str!("../tests/fn_vectors/0056c270.vec"), "0x0056c270");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (47, 0));
        let fl = |b: &[u8], o: usize| f32::from_bits(word(b, o));
        let (mut winch_origin, mut place_origin, mut faced, mut scaled) = (0, 0, 0, 0);
        for c in ok {
            let (inner, rec) = (&c.inputs[0], &c.inputs[6]);
            let rotation = Quat::from_xyzw(fl(inner, 0x290), fl(inner, 0x294), fl(inner, 0x298), fl(inner, 0x29C));
            let f = HeliFacts { vehicle: word(inner, 0x39C), pos: Vec3::new(fl(inner, 0x280), fl(inner, 0x284), fl(inner, 0x288)), rotation, ..tests::alouette() };
            let mut p = Pilot {
                y: fl(rec, 0x10),
                prev_y: fl(rec, 0x14),
                speed: [fl(rec, 0x3C), fl(rec, 0x40), fl(rec, 0x38)],
                max_fwd: fl(rec, 0x44),
                max_right: fl(rec, 0x48),
                max_elev: fl(rec, 0x4C),
                winch_point: Vec3::new(fl(rec, 0xB0), fl(rec, 0xB4), fl(rec, 0xB8)),
                scale: fl(rec, 0xC4),
                right_held: fl(rec, 0xCC),
                flags: rec[0xD0],
                last_heading: fl(inner, 0x518),
                ..Pilot::default()
            };
            let to = Vec3::new(fl(&c.inputs[5], 0), fl(&c.inputs[5], 4), fl(&c.inputs[5], 8));
            let (speed, face, from_winch) = (c.input_f32(2), c.input_u32(3) != 0, c.input_u32(4) != 0);
            let mut world = crate::mind::tests::field();
            let mut out = Vec::new();
            // The smoothing of the right control reads the agent's frame time at `inner + 0x508` (`mulss 0x508(%ecx)`, `0x56BA8D`).
            Fly { p: &mut p, f: &f, dt: fl(inner, 0x508), out: &mut out, world: &mut world }.toward(to, speed, face, from_winch);
            let want = ring_calls(&c.outputs[0]);
            assert!(same_posts(&want, &posted(&out)), "case {}: exe {:x?} port {:x?}", c.index, want, posted(&out));
            assert!(same_f32(word(&c.outputs[1], 0xC8), p.to_heading), "case {}: to_heading exe {:08x} port {}", c.index, word(&c.outputs[1], 0xC8), p.to_heading);
            assert!(same_f32(word(&c.outputs[1], 0xCC), p.right_held), "case {}: right held", c.index);
            winch_origin += usize::from(from_winch);
            place_origin += usize::from(!from_winch);
            faced += usize::from(face);
            scaled += usize::from(p.flags & 2 != 0);
        }
        assert!(winch_origin > 3 && place_origin > 3 && faced > 3 && scaled > 3, "winch {winch_origin} place {place_origin} faced {faced} scaled {scaled}");
    }
}
