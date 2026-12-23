//! The per-frame input record every control mapper reads, and the vehicle mappers that turn it into
//! command records ([`docs/reverse_engineer/controls/README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/controls/README.md) of the notes repo, §0 and §1).
//!
//! Each frame `FUN_004FB270` fills one record per player (`player+0x38`): the pad bytes `0..0x19`
//! (`[rec+8]`), indexed by the Lua `Joystick` enum, from the gamepad (`FUN_00829130`: a stick
//! direction through the 40/255 dead zone, rescaled; a button 0 or 255) and then the keyboard
//! (`FUN_004FA570`: a held ini action `k` sets `pad+0x58+k` and ORs 255 into its pad byte
//! `ACTION_PAD[k]`); the mouse's motion and sensitivity; and the held / pressed / released bits
//! (`FUN_004FB090`: bit `i` is byte `i` above `0x80`). The state mapper of the thing the player rides
//! reads it through [`InputRecord::axis`] (`FUN_005EDC40`) and the button queries, which answer only
//! for the bits of the record's mask, and posts command records to the ridden vehicle's ring. The
//! keyboard flags (`pad+0x58+k`) are read without the mask.

use crate::command::{cmd, CommandRecord};

/// The pad bytes the writer zeroes and fills each frame (`0..0x19`).
pub const PAD_LEN: usize = 0x1A;
/// The "no input" index: an axis read with it as the negative side is `pad[pos] / 255`
/// (`0x5EDC99`), and its mask bit always counts as set (`or esi, 0x4000000`, `0x5EDC82`).
pub const NO_AXIS: u8 = 0x1A;
/// The mask a vehicle state's mapper reads under (`FUN_006AA740`).
pub const VEHICLE_MASK: u64 = 0x007F_FFFE;
/// The gamepad's per-axis dead zone, of 255 (device `+0x344`).
pub const STICK_DEAD_ZONE: u8 = 0x28;
/// `0x00B9BCB0`: the pad byte each ini action `k` (`controls::ACTIONS` order) writes.
pub const ACTION_PAD: [u8; 25] = [11, 12, 9, 10, 20, 21, 7, 18, 3, 8, 5, 6, 17, 22, 24, 15, 16, 13, 14, 1, 2, 4, 25, 19, 23];

/// The ini actions, by their index `k` in `[Actions*]` (`0x00D1E440`).
pub mod action {
    pub const FORWARD: usize = 0;
    pub const BACKWARD: usize = 1;
    pub const MOVE_LEFT: usize = 2;
    pub const MOVE_RIGHT: usize = 3;
    pub const RELOAD: usize = 6;
    pub const JUMP: usize = 11;
    pub const CROUCH: usize = 12;
}

/// The pad bytes the vehicle mappers and the look records read (each is [`ACTION_PAD`] of an action).
pub mod pad {
    /// `SecondarySwitch`.
    pub const SECONDARY_SWITCH: u8 = 3;
    /// `Right`.
    pub const RIGHT: u8 = 4;
    /// `Jump`: a car's and a boat's throttle, a helicopter's climb.
    pub const JUMP: u8 = 6;
    /// `Reload`: a car's reverse.
    pub const RELOAD: u8 = 7;
    /// `MoveLeft` / `MoveRight` / `Forward` / `Backward`: the left stick.
    pub const MOVE_LEFT: u8 = 9;
    pub const MOVE_RIGHT: u8 = 10;
    pub const FORWARD: u8 = 11;
    pub const BACKWARD: u8 = 12;
    /// `LookLeft` / `LookRight` / `LookUp` / `LookDown`: the right stick.
    pub const LOOK_LEFT: u8 = 13;
    pub const LOOK_RIGHT: u8 = 14;
    pub const LOOK_UP: u8 = 15;
    pub const LOOK_DOWN: u8 = 16;
    /// `Crouch`: a car's and a boat's handbrake.
    pub const CROUCH: u8 = 17;
    /// `SecondaryAttack`.
    pub const SECONDARY_ATTACK: u8 = 18;
    /// `Binoculars`: the car camera's look-back.
    pub const BINOCULARS: u8 = 22;
}

/// A stick direction's byte as the gamepad writer stores it (`FUN_00829130`, `0x82919F`–`0x8291CF`):
/// the deflection's high byte `b` (of 255), 0 under the dead zone, else `(b − 40) / (255 − 40) · 255`
/// truncated. The writer then scales it by the device's `+0x33C` and clamps it to 255; what sets
/// `+0x33C` is not determined, and this applies no scale.
pub fn stick_byte(b: u8) -> u8 {
    if b < STICK_DEAD_ZONE {
        return 0;
    }
    let dz = STICK_DEAD_ZONE as i32;
    ((b as i32 - dz) as f32 / (255 - dz) as f32 * 255.0) as i32 as u8
}

/// A stick direction's byte after the pad record's sensitivity (`FUN_00829130`, `0x829225`..`0x829234`,
/// `0x8291D3`..`0x8291F5`, the same for all eight stick directions of an XInput pad): the dead-zoned
/// byte ([`stick_byte`]) times the record's `+0x33C` (`[Joystick] Sensitivity` n × 0.05 + 0.5,
/// `FUN_0082A960`), as single floats; above 255.0 it is 255, else truncated.
pub fn stick_byte_scaled(b: u8, scale: f32) -> u8 {
    let v = f32::from(stick_byte(b)) * scale;
    if v > 255.0 {
        255
    } else {
        v as i32 as u8
    }
}

/// One player's input record for a frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct InputRecord {
    /// The pad bytes, gamepad and keyboard combined.
    pub pad: [u8; PAD_LEN],
    /// `pad+0x58+k`: ini action `k` held on the keyboard or mouse.
    pub keys: [bool; 25],
    /// `pad+0x40`, `pad+0x44`: the mouse's motion this frame, x right and y up (the writer negates
    /// the device's y unless `[Mouse] InvertY` is set).
    pub mouse: [f32; 2],
    /// `pad+0x54`: `[Mouse] Sensitivity` × 0.02.
    pub mouse_scale: f32,
    /// `rec+0x10`: the bits the axis and button queries answer for.
    pub mask: u64,
    /// `rec+0x28`, `+0x20`, `+0x30`: the pad bytes above `0x80` now, newly, and no longer.
    pub held: u32,
    pub pressed: u32,
    pub released: u32,
}

impl InputRecord {
    /// The record of a frame: the gamepad's pad bytes `device`, the keyboard's held actions `keys`
    /// (each ORs 255 into its pad byte), the mouse, and `previous_held`, the last frame's
    /// [`held`](Self::held).
    pub fn new(device: [u8; PAD_LEN], keys: [bool; 25], mouse: [f32; 2], mouse_scale: f32, mask: u64, previous_held: u32) -> Self {
        let mut pad = device;
        for (k, &down) in keys.iter().enumerate() {
            if down {
                pad[ACTION_PAD[k] as usize] |= 0xFF;
            }
        }
        let held = pad.iter().enumerate().filter(|(_, &b)| b > 0x80).fold(0u32, |bits, (i, _)| bits | 1 << i);
        InputRecord {
            pad,
            keys,
            mouse,
            mouse_scale,
            mask,
            held,
            pressed: held & !previous_held,
            released: previous_held & !held,
        }
    }

    fn masked(&self, i: u8) -> bool {
        (self.mask | 1 << NO_AXIS) & (1u64 << i) != 0
    }

    /// `FUN_005EDC40(rec, pos, neg)`: `(pad[pos] − pad[neg]) / 255`, `pad[pos] / 255` when `neg` is
    /// [`NO_AXIS`]; 0 unless both bits are in the mask.
    pub fn axis(&self, pos: u8, neg: u8) -> f32 {
        if !self.masked(pos) || !self.masked(neg) {
            return 0.0;
        }
        let p = self.pad[pos as usize] as i32 as f32;
        if neg == NO_AXIS {
            return p * (1.0 / 255.0);
        }
        (p - self.pad[neg as usize] as i32 as f32) * (1.0 / 255.0)
    }

    /// `0x4BDFB0`: pad byte `i` held, within the mask.
    pub fn held(&self, i: u8) -> bool {
        self.masked(i) && self.held & 1 << i != 0
    }

    /// `FUN_004B85E0`: pad byte `i` newly held. The exe tests the mask bit alone (`mask & 1 << i`, `0x4B85F0`), without
    /// [`NO_AXIS`] that [`masked`](Self::masked) adds.
    pub fn pressed(&self, i: u8) -> bool {
        self.mask & (1u64 << i) != 0 && self.pressed & 1 << i != 0
    }

    /// `FUN_004B8620`: pad byte `i` no longer held.
    pub fn released(&self, i: u8) -> bool {
        self.masked(i) && self.released & 1 << i != 0
    }

    /// `pad+0x58+k` as the mappers read it: 1.0 while ini action `k` is held on the keyboard.
    fn key(&self, k: usize) -> f32 {
        if self.keys[k] {
            1.0
        } else {
            0.0
        }
    }
}

/// A record for the look ring `0x011C2B68` (`0x4BDC60`): `{h0, h1, id, value}`. The car camera takes
/// a record only when `h1` is its owner (`0x717B00`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraRecord {
    pub h0: u32,
    pub h1: u32,
    pub id: u32,
    pub value: f32,
}

/// The look ring's ids.
pub mod look {
    /// Look yaw, positive right.
    pub const YAW: u32 = 0x4BD465C7;
    /// Look pitch, positive up (the ring's drain negates it under `[Joystick] Invert`).
    pub const PITCH: u32 = 0x574220AC;
    /// The mouse's x and y motion × its sensitivity.
    pub const MOUSE_X: u32 = 0x418C4926;
    pub const MOUSE_Y: u32 = 0x81DBD775;
    /// The car camera's chase / in-vehicle view toggle.
    pub const VIEW_TOGGLE: u32 = 0xA4DF446D;
    /// The car camera's look-back, posted while held.
    pub const LOOK_BACK: u32 = 0xAA535A9F;
    /// The car camera's recentre, posted on the look-back's release.
    pub const RECENTRE: u32 = 0x5D4C76BF;
    /// A car's or a tank's drive value (throttle − reverse), with the vehicle as `h0`.
    pub const DRIVE: u32 = 0x35924710;
}

/// What a mapper posts in a frame: its vehicle ring's records and its look ring's, in order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mapped {
    pub commands: Vec<CommandRecord>,
    pub camera: Vec<CameraRecord>,
}

/// `2π` (`[0xD69AC0]`, `[0xD69BA4]`), `8192` (`[0xBEA9A8]`) and `√2` (`[0xBEAC50]`) as the gate reads
/// them.
const TWO_PI: f32 = f32::from_bits(0x40C9_0FDB);
const SINE_STEPS: f32 = 8192.0;
const SQRT_2: f32 = f32::from_bits(0x3FB5_04F3);

/// `DAT_00CF2900[i & 0x1FFF]` (`mercs2_core::sine`).
fn sine(i: i32) -> f32 {
    mercs2_core::sine::sine(i as u32)
}

/// The stick gate (`FUN_00697000`, and inline in `FUN_006988A0` and `FUN_00699B40`): with
/// `m = √(x² + y²)` and `θ = atan2(y, x)` (0 when both are 0), `gx = (1 − m)·x + √2·m·cos θ` and
/// `gy = (1 − m)·y + √2·m·sin θ`, each clamped to [−1, 1]. The cosine is the sine table at the angle's
/// index less a quarter turn, negated (`0x698CCB`). Algebraically `gx = x·(1 + √2 − m)`.
pub fn gate(x: f32, y: f32) -> (f32, f32) {
    let m = (y * y + x * x).sqrt();
    let theta = if x != 0.0 || y != 0.0 { (y as f64).atan2(x as f64) as f32 } else { 0.0 };
    let index = (SINE_STEPS / TWO_PI * theta + 0.5) as i32;
    let gx = (1.0 - m) * x - sine(index - 0x800) * m * SQRT_2;
    let gy = sine(index) * m * SQRT_2 + (1.0 - m) * y;
    (gx.clamp(-1.0, 1.0), gy.clamp(-1.0, 1.0))
}

/// The left stick: `x = ax(9, 10)` positive left, `y = ax(12, 11)` positive back.
fn left_stick(rec: &InputRecord) -> (f32, f32) {
    (rec.axis(pad::MOVE_LEFT, pad::MOVE_RIGHT), rec.axis(pad::BACKWARD, pad::FORWARD))
}

/// `a` if `a > b`, else `b` (`comiss; jbe`).
fn larger(a: f32, b: f32) -> f32 {
    if a > b {
        a
    } else {
        b
    }
}

/// The car's mapper `FUN_006988A0` for the vehicle `vehicle` ridden by `hero`. `throttle_cap` is the
/// mapper's `+0x30` byte, which caps the throttle at 0.1 (`0x698A7D`; set at construction from
/// `0x017C6654`).
pub fn map_car(rec: &InputRecord, vehicle: u32, hero: u32, throttle_cap: bool) -> Mapped {
    let mut out = Mapped::default();
    // Look at half scale with h1 = 0 (`xor edi, edi`, `0x69896E`), which the car camera drops.
    out.camera.push(CameraRecord { h0: hero, h1: 0, id: look::YAW, value: rec.axis(pad::LOOK_RIGHT, pad::LOOK_LEFT) * 0.5 });
    out.camera.push(CameraRecord { h0: hero, h1: 0, id: look::PITCH, value: rec.axis(pad::LOOK_UP, pad::LOOK_DOWN) * 0.5 });
    let post = |out: &mut Mapped, id, payload| out.commands.push(CommandRecord::new(vehicle, id, payload));

    let jump = rec.keys[action::JUMP];
    let pedal = if jump { 0.0 } else { rec.axis(pad::JUMP, NO_AXIS) };
    let mut throttle = larger(pedal, rec.key(action::FORWARD));
    if throttle_cap && !(THROTTLE_CAP > throttle) {
        throttle = THROTTLE_CAP;
    }
    post(&mut out, cmd::ACCELERATE, throttle);

    let pedal = if rec.keys[action::RELOAD] { 0.0 } else { rec.axis(pad::RELOAD, NO_AXIS) };
    let reverse = larger(pedal, rec.key(action::BACKWARD));
    post(&mut out, cmd::REVERSE, reverse);

    let handbrake = if rec.held(pad::CROUCH) || jump { 1.0 } else { 0.0 };
    post(&mut out, cmd::HANDBRAKE, handbrake);

    let digital = rec.key(action::MOVE_LEFT) - rec.key(action::MOVE_RIGHT);
    let (x, y) = left_stick(rec);
    post(&mut out, cmd::TURN, gate(x, y).0 + digital);

    let (_, gy) = gate(x, y);
    let channel = gy + rec.key(action::FORWARD) - rec.key(action::BACKWARD) + rec.key(action::JUMP) - rec.key(action::CROUCH);
    post(&mut out, cmd::CAR_38, channel);

    out.camera.push(CameraRecord { h0: vehicle, h1: hero, id: look::DRIVE, value: throttle - reverse });
    out
}

/// The car mapper's throttle cap (`[0xB92B58]`).
const THROTTLE_CAP: f32 = f32::from_bits(0x3DCC_CCCD);

/// The boat's mapper `FUN_00699000`: the throttle as the car's, the reverse without the `Reload` key's
/// suppression, the raw left stick's x as the turn (positive left), and the handbrake from `Crouch`'s
/// pad byte alone.
pub fn map_boat(rec: &InputRecord, vehicle: u32) -> Mapped {
    let mut out = Mapped::default();
    let post = |out: &mut Mapped, id, payload| out.commands.push(CommandRecord::new(vehicle, id, payload));
    let pedal = if rec.keys[action::JUMP] { 0.0 } else { rec.axis(pad::JUMP, NO_AXIS) };
    post(&mut out, cmd::ACCELERATE, larger(pedal, rec.key(action::FORWARD)));
    post(&mut out, cmd::REVERSE, larger(rec.axis(pad::RELOAD, NO_AXIS), rec.key(action::BACKWARD)));
    post(&mut out, cmd::TURN, rec.axis(pad::MOVE_LEFT, pad::MOVE_RIGHT));
    post(&mut out, cmd::HANDBRAKE, if rec.held(pad::CROUCH) { 1.0 } else { 0.0 });
    out
}

/// The tank's mapper `FUN_00699B40`: one signed drive axis, negative forward — the gated stick's y
/// or the buttons' `−Jump + Reload`, whichever has the larger square — and the turn as the stick x's
/// signed square (positive left).
pub fn map_tank(rec: &InputRecord, vehicle: u32, hero: u32) -> Mapped {
    let mut out = Mapped::default();
    let (x, y) = left_stick(rec);
    let (_, g) = gate(x, y);
    let push = if rec.keys[action::JUMP] { 0.0 } else { rec.axis(pad::JUMP, NO_AXIS) };
    let pull = if rec.keys[action::RELOAD] { 0.0 } else { rec.axis(pad::RELOAD, NO_AXIS) };
    let buttons = -push + pull;
    let drive = if buttons * buttons > g * g { buttons } else { g };
    out.commands.push(CommandRecord::new(vehicle, cmd::ACCELERATE, drive));
    out.commands.push(CommandRecord::new(vehicle, cmd::TURN, if x < 0.0 { -(x * x) } else { x * x }));
    out.camera.push(CameraRecord { h0: vehicle, h1: hero, id: look::DRIVE, value: buttons });
    out
}

/// The helicopter's mapper `FUN_00699530` (it runs for a physics actor of type 4): the climb from
/// `Jump` up and `Reload` down, `SecondaryAttack` up and `Crouch` down, the `Crouch` key's flag as
/// −255 (`0x6995FD`); the gated left stick as forward (`−gy`) and right (`−gx`); the yaw from the
/// mouse (× sensitivity × 0.25, clamped) less the gated right stick's x; and `SecondarySwitch`'s press.
/// The branch that replaces forward and right while a `PhysicsActorWinch` is attached
/// (`0x6996FA`–`0x699843`) is not read.
pub fn map_helicopter(rec: &InputRecord, vehicle: u32) -> Mapped {
    let mut out = Mapped::default();
    let post = |out: &mut Mapped, id, payload| out.commands.push(CommandRecord::new(vehicle, id, payload));
    let crouch = if rec.keys[action::CROUCH] { -255.0 } else { 0.0 };
    let climb = rec.axis(pad::SECONDARY_ATTACK, pad::CROUCH) + (crouch + rec.axis(pad::JUMP, pad::RELOAD));
    post(&mut out, cmd::HELI_28, climb.clamp(-1.0, 1.0));
    let (x, y) = left_stick(rec);
    let (gx, gy) = gate(x, y);
    post(&mut out, cmd::HELI_30, -0.0 - gy);
    post(&mut out, cmd::HELI_34, -0.0 - gx);
    let (rx, ry) = (rec.axis(pad::LOOK_LEFT, pad::LOOK_RIGHT), rec.axis(pad::LOOK_DOWN, pad::LOOK_UP));
    let mouse = (rec.mouse[0] * rec.mouse_scale * MOUSE_YAW_SCALE).clamp(-1.0, 1.0);
    post(&mut out, cmd::SPIN_HELI, mouse + (-0.0 - gate(rx, ry).0));
    post(&mut out, cmd::HELI_SECONDARY_SWITCH, if rec.pressed(pad::SECONDARY_SWITCH) { 1.0 } else { 0.0 });
    out
}

/// The helicopter mapper's mouse yaw scale (`[0xBBC7EC]`).
const MOUSE_YAW_SCALE: f32 = 0.25;

/// The look records every vehicle mapper's tail `FUN_00697790` posts for the camera of `hero`: the
/// right stick at full scale, the mouse × its sensitivity (read without the mask), the view toggle on
/// `Right`'s press, the look-back while `Binoculars` is held and the recentre on its release.
pub fn map_look(rec: &InputRecord, hero: u32) -> Vec<CameraRecord> {
    let at = |id, value| CameraRecord { h0: 0, h1: hero, id, value };
    let mut out = vec![
        at(look::YAW, rec.axis(pad::LOOK_RIGHT, pad::LOOK_LEFT)),
        at(look::PITCH, rec.axis(pad::LOOK_UP, pad::LOOK_DOWN)),
        at(look::MOUSE_X, rec.mouse[0] * rec.mouse_scale),
        at(look::MOUSE_Y, rec.mouse[1] * rec.mouse_scale),
    ];
    if rec.pressed(pad::RIGHT) {
        out.push(at(look::VIEW_TOGGLE, 1.0));
    }
    if rec.held(pad::BINOCULARS) {
        out.push(at(look::LOOK_BACK, 1.0));
    }
    if rec.released(pad::BINOCULARS) {
        out.push(at(look::RECENTRE, 1.0));
    }
    out
}

/// The car handler's steering curve `FUN_00436030`: `0.5·v` under `|v| = 0.6`, else
/// `sign(v)·(0.3 + 0.7·(|v| − 0.6)·2.5)` (`[0xBEAD7C]` 0.36 = 0.6², `[0xD2D840]` 0.6, `[0xBEAD78]`
/// 2.5, `[0xDFDDD8]` 0.7, `[0xB9B688]` 0.3). The handler applies it to the stored Turn only while the
/// car actor's `vt[0x30]()` is true; what that tests is not determined.
pub fn steering_curve(v: f32) -> f32 {
    if f32::from_bits(0x3EB8_51EC) > v * v {
        return v * 0.5;
    }
    let a = (v.abs() - f32::from_bits(0x3F19_999A)) * f32::from_bits(0x4020_0001);
    let sign = if 0.0 > v { -1.0 } else { 1.0 };
    (a * f32::from_bits(0x3F33_3333) + f32::from_bits(0x3E99_999A)) * sign
}

/// `[0xB9B664]`: 1.0, the scale of the records the mapper posts through `0x53C7F0`.
const RECORD_SCALE: f32 = 1.0;

/// The 24-byte record the mapper hands `0x53C7F0` (a thunk through `[0x2455BDC]`, `ecx` = the record, no stack
/// arguments): `{target +0, key +4, kind +8, scale +0xC, 0.0 +0x10, 0.0 +0x14}`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MapperRecord {
    /// `+0`: the mapper's `+0x14`.
    pub target: u32,
    /// `+4`: the mapper's `+0x18` (kind 4) or the new value (kind 3).
    pub key: u32,
    /// `+8`: 3 sets a key, 4 clears it.
    pub kind: u32,
    /// `+0xC`: [`RECORD_SCALE`].
    pub scale: f32,
    /// `+0x10`, `+0x14`: both 0.0.
    pub zero: [f32; 2],
}

/// A `ControllerWeapon` record (container `0xDF7D88`, keyed by the mapper's `+4` and the weapon's name): the words the
/// mapper reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ControllerWeaponRow {
    /// `+4`: the key announced to the mapper's entity while this weapon is held (`0x697443`); 0 announces none.
    pub key: u32,
    /// `+8`: the order [`InputMapper::next_weapon`] steps through, compared signed.
    pub priority: i32,
}

/// The words of a rider's `RuntimeInventory` record (container `0x17BF3D8`) the mapper reads and writes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RiderInventory {
    /// `+0x20`: the weapon in use, 0 for none.
    pub in_use: u32,
    /// `+0x08`: the seat's weapon the rider holds, 0 for none.
    pub seat_weapon: u32,
}

/// The record the attach and the detach put on the door ring `0x4E57D0`: `{kind, vehicle, name, byte 0}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DoorCommand {
    /// `+0`: [`DOOR_ON_ATTACH`] or [`DOOR_ON_DETACH`].
    pub kind: u32,
    /// `+4`: the mapper's `+0x14`.
    pub vehicle: u32,
    /// `+8`: the weapon's name, which is the door's.
    pub name: u32,
}

/// The kind the attach posts (`0x697476`).
pub const DOOR_ON_ATTACH: u32 = 0;
/// The kind the detach posts (`0x697341`).
pub const DOOR_ON_DETACH: u32 = 1;

/// What the vehicle input mapper (`FUN_006AB040`'s product, constructor `0x6971E0`) calls out of itself.
pub trait MapperHost {
    /// `0x53C7F0`: the record sink.
    fn post_record(&mut self, record: MapperRecord);
    /// `0x649440` on the `ControllerWeapon` container `0xDF7D88`: the record `(owner, name)`, `None` without one.
    fn controller_weapon(&mut self, owner: u32, name: u32) -> Option<ControllerWeaponRow>;
    /// The walk `0x6499F0` / `0x649A80` of `owner`'s records in `0xDF7D88`: each name once with its record, in the
    /// cursor's order, the template parent's (`0x17C02D8`) after the owner's own.
    fn controller_weapons(&mut self, owner: u32) -> Vec<(u32, ControllerWeaponRow)>;
    /// `0x649440` on the `Door` container `0xDF7588`: whether `vehicle` has a door of this name.
    fn has_door(&mut self, vehicle: u32, name: u32) -> bool;
    /// `0x538E40` on RuntimePhysicalLink `0xDF9110`: the key linked under `parent` with `name`, 0 for none.
    fn linked_child(&mut self, parent: u32, name: u32) -> u32;
    /// `0x51FEE0(weapon, owner)`: the weapon's owner; 0 takes it away.
    fn set_weapon_owner(&mut self, weapon: u32, owner: u32);
    /// `0x5857E0` on the `RuntimeInventory` container `0x17BF3D8`: the rider's record, `None` without one.
    fn rider_inventory(&mut self, rider: u32) -> Option<RiderInventory>;
    /// The write of the rider's `RuntimeInventory` `+0x08`.
    fn set_seat_weapon(&mut self, rider: u32, weapon: u32);
    /// `0x51DFA0(weapon, [0xDFDB5C] = -1.0, 0)`: the trigger release.
    fn release_trigger(&mut self, weapon: u32);
    /// `0x4E57D0`: the door ring's post.
    fn post_door(&mut self, command: DoorCommand);
    /// `u8 [0xDFBD75]`: whether a network session is on.
    fn networked(&self) -> bool;
    /// A weapon's owner: `RuntimeWeapon` (`0x17BEC08`) `+0x18` when the weapon has a record, else
    /// `RuntimeOwnerGuid` (`0x17BF158`), else 0 (`0x2488774`..`0x2488824`).
    fn weapon_owner(&mut self, weapon: u32) -> u32;
    /// The `+0x20` character of the player that the Players relation `0xDF9BE0` names for `character` (`0x6CDBF0` on
    /// the relation's value), `None` when the relation or the player is missing.
    fn player_character(&mut self, character: u32) -> Option<u32>;
    /// `0x648D80` on the relation `0xDF9BE0` and its value array `[0xDF9BD4]`: the entity a hint key names, 0 for none.
    fn hint_entity(&mut self, key: u32) -> u32;
    /// `[0x00E90AFC]`: the context-action message object the prompt calls go through (0 before it exists).
    fn prompt_context(&self) -> u32;
    /// `0x4B2BA0(context, entity, kind)`: removes the context message of `kind` for `entity`.
    fn remove_prompt(&mut self, context: u32, entity: u32, kind: u32);
    /// `0x648D80` on the relation `0xDF81D8` and its value array `[0xDF81CC]`: the entity the constructor's `eax`
    /// argument names, 0 for none.
    fn owner_entity(&mut self, owner: u32) -> u32;
    /// The import `[0xB054D4]`, `USER32!SendMessageA`, the tank's Enter calls with the window `[0xEDBA5C]`, the message
    /// `[0xEDBA68]`, 0 and the record `0xEDB234` (`{+0x10 = 0x64, +0x14 = address of the mapper's +0x30}`): `offset` is
    /// that address's offset in the mapper, `0x30`.
    fn send_window_message(&mut self, mapper: &InputMapper, offset: u32);
}

/// The base mapper's vtable (`0xBCDCC8`).
pub const BASE_VTABLE: u32 = 0x00BC_DCC8;

/// `[0xB9B690]`: the hint timer's expiry (0.0).
const HINT_EXPIRY: f32 = 0.0;
/// The kind the hint's context message has (`push 0xF`, `0x6986CC`).
const HINT_PROMPT_KIND: u32 = 0xF;

/// The input mapper object: base vtable `0xBCDCC8`, size `0x30` (also the helicopter and boat variants; `0x34` for the
/// car, tank and light weapon, `0x54` for the ladder), built by `0x6971E0` and stored at the vehicle state's `+0x14` by
/// `0x6AABC0`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct InputMapper {
    /// `+0`: the vtable ([`BASE_VTABLE`] after the base constructor).
    pub vtable: u32,
    /// `+4`: the argument the constructor takes in `eax`.
    pub owner: u32,
    /// `+8`: the kind-`0xF` hint record's timer.
    pub hint_timer: f32,
    /// `+0xC`: the hint record's key.
    pub hint_key: u32,
    /// `+0x10`: the hint record's active byte.
    pub hint_active: bool,
    /// `+0x14`: the entity the constructor resolves `owner` to (0 when the table has none).
    pub entity: u32,
    /// `+0x18`: the key last announced to `entity` through a kind-3 record (0 when none).
    pub key: u32,
    /// `+0x1C`: the name of the seat weapon the attach `0x6973B0` took, 0 for none.
    pub weapon_name: u32,
    /// `+0x20`: that weapon's key, 0 for none.
    pub weapon: u32,
    /// `+0x24`: set when the attach posted the weapon's door, cleared when the detach posts it.
    pub byte_24: bool,
    /// `+0x25`..`+0x27`: bytes the constructor clears. `+0x25` is `0x697790`'s; `+0x26`, `+0x27` are `0x6985D0`'s.
    pub flags_25: [bool; 3],
    /// `+0x28`: float the constructor clears (`0x6985D0`'s).
    pub timer_28: f32,
    /// `+0x2C`: byte the constructor clears.
    pub byte_2c: bool,
}

impl InputMapper {
    /// `FUN_006971E0` (`edi` = the new object, `eax` = `owner`): the base mapper. Sets the vtable `0xBCDCC8`, `+4` =
    /// `owner`, zeroes `+0x10`, `+0x18`..`+0x2C` and leaves `+8`, `+0xC` untouched; `+0x14` is the entity the relation
    /// `0xDF81D8` has for `owner` (0 when it has none).
    pub fn new(owner: u32, host: &mut dyn MapperHost) -> InputMapper {
        InputMapper { vtable: BASE_VTABLE, owner, entity: host.owner_entity(owner), ..InputMapper::default() }
    }

    /// The tank's Enter (vtable `0xBCDC88` byte offset `+4`, `0x699AC0`, `ecx` = this, one stack argument): the shared
    /// Enter ([`slot4`](Self::slot4)), then the window message through the import `[0xB054D4]` naming the byte at
    /// `+0x30`.
    pub fn slot4_tank(&mut self, arg: u32, host: &mut dyn MapperHost) {
        self.slot4(arg, host);
        host.send_window_message(self, 0x30);
    }

    /// `FUN_00697300`, resumed at `0x697317` past the splice `0x4F2E22` (`edi` = this, one stack argument `rider`,
    /// `ret 4`): the detach. With a weapon name (`+0x1C`): the key is cleared when it is that weapon's, the door posted
    /// by the attach is posted again with [`DOOR_ON_DETACH`], and the name is cleared. With a weapon (`+0x20`) that the
    /// rider's inventory holds at `+0x08`: its trigger is released, its owner and both words are cleared.
    pub fn detach(&mut self, rider: u32, host: &mut dyn MapperHost) {
        if self.weapon_name != 0 {
            if host.controller_weapon(self.owner, self.weapon_name).is_some_and(|row| row.key == self.key) {
                self.clear_key(host);
            }
            if self.byte_24 {
                self.byte_24 = false;
                host.post_door(DoorCommand { kind: DOOR_ON_DETACH, vehicle: self.entity, name: self.weapon_name });
            }
            self.weapon_name = 0;
        }
        if self.weapon != 0 && host.rider_inventory(rider).is_some_and(|i| i.seat_weapon == self.weapon) {
            host.release_trigger(self.weapon);
            host.set_weapon_owner(self.weapon, 0);
            self.weapon = 0;
            host.set_seat_weapon(rider, 0);
        }
    }

    /// `FUN_006973B0` (`eax` = this, stack `rider`, `name`, `ret 8`): the attach. Detaches when a name or a weapon is
    /// held, takes the weapon linked under the entity with `name`, makes the rider its owner, releases the trigger of
    /// the weapon the rider has in use, puts the seat weapon in the rider's inventory `+0x08` and announces the
    /// record's key. The door of that name is posted whether or not a weapon was found.
    pub fn attach(&mut self, rider: u32, name: u32, host: &mut dyn MapperHost) {
        if self.weapon_name != 0 || self.weapon != 0 {
            self.detach(rider, host);
        }
        self.weapon_name = name;
        self.weapon = host.linked_child(self.entity, name);
        if self.weapon != 0 {
            host.set_weapon_owner(self.weapon, rider);
            if let Some(inventory) = host.rider_inventory(rider) {
                if inventory.in_use != 0 {
                    host.release_trigger(inventory.in_use);
                }
                host.set_seat_weapon(rider, self.weapon);
            }
            if let Some(row) = host.controller_weapon(self.owner, self.weapon_name) {
                if row.key != 0 {
                    self.set_key(row.key, host);
                }
            }
        }
        if host.has_door(self.entity, self.weapon_name) {
            self.byte_24 = true;
            host.post_door(DoorCommand { kind: DOOR_ON_ATTACH, vehicle: self.entity, name: self.weapon_name });
        }
    }

    /// `FUN_006974A0` (slot body `0x2488650`; stack `this`, `rider`, `ret 8`): attaches the seat's next weapon. Over the
    /// owner's `ControllerWeapon` records, the first with the lowest priority above the held weapon's (0 with none) and
    /// below 10; else the first with the lowest priority of all; with no record, nothing changes. In a network session a
    /// record whose weapon is owned by a player's character is passed over.
    pub fn next_weapon(&mut self, rider: u32, host: &mut dyn MapperHost) {
        let current = match self.weapon_name {
            0 => 0,
            name => host.controller_weapon(self.owner, name).map_or(0, |row| row.priority),
        };
        let (mut next, mut next_priority) = (0, 10);
        let (mut lowest, mut lowest_priority) = (0, i32::MAX);
        for (name, row) in host.controller_weapons(self.owner) {
            let weapon = host.linked_child(self.entity, name);
            if host.networked() {
                let owner = host.weapon_owner(weapon);
                if host.player_character(owner) == Some(owner) {
                    continue;
                }
            }
            if lowest == 0 || row.priority < lowest_priority {
                (lowest, lowest_priority) = (name, row.priority);
            }
            if current < row.priority && row.priority < next_priority {
                (next, next_priority) = (name, row.priority);
            }
        }
        let chosen = if next != 0 { next } else { lowest };
        if chosen != 0 {
            self.attach(rider, chosen, host);
        }
    }

    /// `FUN_00697710` (`ecx` = this, one stack argument `rider`, `ret 4`): the leave. Expires the hint record, detaches,
    /// then clears the announced key (the kind-4 record, `0x697730`..`0x697772`).
    pub fn leave(&mut self, rider: u32, host: &mut dyn MapperHost) {
        self.expire_hint(host);
        self.detach(rider, host);
        self.clear_key(host);
    }

    /// `FUN_00697250` (`esi` = this): when `+0x18` is set, posts the kind-4 record `{+0x14, +0x18, 4, 1.0, 0, 0}` and
    /// clears `+0x18`.
    pub fn clear_key(&mut self, host: &mut dyn MapperHost) {
        if self.key != 0 {
            host.post_record(MapperRecord { target: self.entity, key: self.key, kind: 4, scale: RECORD_SCALE, zero: [0.0, 0.0] });
        }
        self.key = 0;
    }

    /// `FUN_006972A0` (`eax` = this, `edi` = `key`): clears the old key (`0x697250`) when one is set, stores `key` at
    /// `+0x18`, and when it is not 0 posts the kind-3 record `{+0x14, key, 3, 1.0, 0, 0}`.
    pub fn set_key(&mut self, key: u32, host: &mut dyn MapperHost) {
        if self.key != 0 {
            self.clear_key(host);
        }
        self.key = key;
        if key != 0 {
            host.post_record(MapperRecord { target: self.entity, key, kind: 3, scale: RECORD_SCALE, zero: [0.0, 0.0] });
        }
    }

    /// Removes the kind-`0xF` context message of the hint key's entity, when the message object and the entity exist
    /// (`0x6986BE`..`0x6986D0`, `0x698727`..`0x698739`).
    fn remove_hint_prompt(&self, host: &mut dyn MapperHost) {
        let entity = host.hint_entity(self.hint_key);
        let context = host.prompt_context();
        if context != 0 && entity != 0 {
            host.remove_prompt(context, entity, HINT_PROMPT_KIND);
        }
    }

    /// `FUN_00698680` (`edi` = `this + 8`): with the hint record active, a timer that is not below [`HINT_EXPIRY`]
    /// (`comiss; jc`, so a NaN is below) removes the hint's context message; the active byte is then cleared.
    pub fn expire_hint(&mut self, host: &mut dyn MapperHost) {
        if !self.hint_active {
            return;
        }
        if self.hint_timer >= HINT_EXPIRY {
            self.remove_hint_prompt(host);
        }
        self.hint_active = false;
    }

    /// `FUN_006986E0` (`eax` = `this + 8`, one stack argument `dt`, `ret 4`): a timer above 0.0 (or a NaN) loses `dt`;
    /// when the result is at most 0.0 the hint's context message is removed. The active byte is not touched.
    pub fn tick_hint(&mut self, dt: f32, host: &mut dyn MapperHost) {
        if self.hint_timer <= 0.0 {
            return;
        }
        self.hint_timer -= dt;
        if self.hint_timer <= 0.0 {
            self.remove_hint_prompt(host);
        }
    }

    /// The mapper's Enter, byte offset `+4` (index 1) of the vtables `0xBCDC68`, `0xBCDCA8`, `0xBCDCC8`, `0xBCDCE8` and
    /// `0xBCDD08` (`0x699A90`, `ecx` = this, one stack argument, the rider; the tank's `0xBCDC88` holds `0x699AC0`,
    /// which does this and then sends a window message): arms the hint record (`+8` timer 0.0, `+0xC` = `arg`) when its
    /// active byte (`+0x10`) is clear, sets the byte, then takes the seat's next weapon
    /// ([`next_weapon`](Self::next_weapon), `0x6974A0`).
    pub fn slot4(&mut self, arg: u32, host: &mut dyn MapperHost) {
        if !self.hint_active {
            self.hint_active = true;
            self.hint_timer = 0.0;
            self.hint_key = arg;
        }
        self.next_weapon(arg, host);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAR: u32 = 0x1234;
    const HERO: u32 = 0x4000_4E98;

    fn record(device: [u8; PAD_LEN], keys: &[usize]) -> InputRecord {
        let mut held = [false; 25];
        for &k in keys {
            held[k] = true;
        }
        InputRecord::new(device, held, [0.0, 0.0], 0.18, VEHICLE_MASK, 0)
    }

    fn payload(m: &Mapped, id: u32) -> f32 {
        let found: Vec<f32> = m.commands.iter().filter(|r| r.id == id).map(|r| r.payload).collect();
        assert_eq!(found.len(), 1, "one {id:#x} record in {:?}", m.commands);
        found[0]
    }

    /// The writer's dead zone: under 40 nothing, at 255 full, between rescaled and truncated.
    #[test]
    fn a_stick_byte_goes_through_the_rescaled_dead_zone() {
        assert_eq!(stick_byte(39), 0);
        assert_eq!(stick_byte(40), 0);
        assert_eq!(stick_byte(255), 255);
        assert_eq!(stick_byte(147), ((147 - 40) as f32 / 215.0 * 255.0) as u8);
        assert_eq!(stick_byte(147), 126);
    }

    /// A held key ORs 255 into its action's pad byte and sets its flag; the axis is the difference
    /// of the two bytes over 255, and nothing outside the mask.
    #[test]
    fn a_key_writes_its_pad_byte_at_full() {
        let r = record([0; PAD_LEN], &[action::MOVE_LEFT]);
        assert_eq!(r.pad[pad::MOVE_LEFT as usize], 255);
        assert_eq!(r.axis(pad::MOVE_LEFT, pad::MOVE_RIGHT), 1.0);
        assert!(r.held(pad::MOVE_LEFT));
        assert!(r.pressed(pad::MOVE_LEFT));
        let masked = InputRecord { mask: 0, ..r };
        assert_eq!(masked.axis(pad::MOVE_LEFT, pad::MOVE_RIGHT), 0.0);
        assert!(!masked.held(pad::MOVE_LEFT));
    }

    /// The gate's worked values: x = 0.5 gives 0.96, x = 0.25 gives 0.54, full stays full.
    #[test]
    fn the_gate_saturates_early() {
        assert!((gate(0.5, 0.0).0 - 0.957).abs() < 2e-3, "{}", gate(0.5, 0.0).0);
        assert!((gate(0.25, 0.0).0 - 0.541).abs() < 2e-3, "{}", gate(0.25, 0.0).0);
        assert_eq!(gate(1.0, 0.0).0, 1.0);
        assert_eq!(gate(-1.0, 0.0).0, -1.0);
        assert!((gate(0.0, 0.5).1 - 0.957).abs() < 2e-3, "{}", gate(0.0, 0.5).1);
        assert_eq!(gate(0.0, 0.0), (0.0, 0.0));
    }

    /// Keyboard A in a car: the pad byte gives a gated 1, the key's flag adds 1 after the clamp.
    #[test]
    fn keyboard_left_in_a_car_is_a_turn_of_two() {
        let m = map_car(&record([0; PAD_LEN], &[action::MOVE_LEFT]), CAR, HERO, false);
        assert_eq!(payload(&m, cmd::TURN), 2.0);
        let m = map_car(&record([0; PAD_LEN], &[action::MOVE_RIGHT]), CAR, HERO, false);
        assert_eq!(payload(&m, cmd::TURN), -2.0);
    }

    /// The car's records in the executable's order, and what W, Space and C make of them.
    #[test]
    fn the_car_maps_w_space_and_c() {
        let m = map_car(&record([0; PAD_LEN], &[action::FORWARD]), CAR, HERO, false);
        let ids: Vec<u32> = m.commands.iter().map(|r| r.id).collect();
        assert_eq!(ids, [cmd::ACCELERATE, cmd::REVERSE, cmd::HANDBRAKE, cmd::TURN, cmd::CAR_38]);
        assert!(m.commands.iter().all(|r| r.target == CAR));
        assert_eq!(payload(&m, cmd::ACCELERATE), 1.0);
        assert_eq!(payload(&m, cmd::REVERSE), 0.0);
        // W's pad byte makes y = −1, its flag adds 1: W does not move the +0x38 channel.
        assert_eq!(payload(&m, cmd::CAR_38), 0.0);
        let drive: Vec<_> = m.camera.iter().filter(|c| c.id == look::DRIVE).collect();
        assert_eq!(drive, [&CameraRecord { h0: CAR, h1: HERO, id: look::DRIVE, value: 1.0 }]);

        // Space: its flag suppresses the pedal, so it is the handbrake.
        let m = map_car(&record([0; PAD_LEN], &[action::JUMP]), CAR, HERO, false);
        assert_eq!(payload(&m, cmd::ACCELERATE), 0.0);
        assert_eq!(payload(&m, cmd::HANDBRAKE), 1.0);
        assert_eq!(payload(&m, cmd::CAR_38), 1.0);
        // C: the Crouch pad byte is held, so it is the handbrake too.
        let m = map_car(&record([0; PAD_LEN], &[action::CROUCH]), CAR, HERO, false);
        assert_eq!(payload(&m, cmd::HANDBRAKE), 1.0);
        assert_eq!(payload(&m, cmd::CAR_38), -1.0);
        // R: its flag suppresses the reverse pedal.
        let m = map_car(&record([0; PAD_LEN], &[action::RELOAD]), CAR, HERO, false);
        assert_eq!(payload(&m, cmd::REVERSE), 0.0);
    }

    /// The gamepad's A button (the Jump bind) is the throttle, half a stick left a turn of 0.96, and
    /// the stick's y drives nothing but the +0x38 channel; the throttle cap holds it at 0.1.
    #[test]
    fn the_car_takes_the_pad() {
        let mut device = [0u8; PAD_LEN];
        device[pad::JUMP as usize] = 255;
        device[pad::MOVE_LEFT as usize] = 128;
        let m = map_car(&record(device, &[]), CAR, HERO, false);
        assert_eq!(payload(&m, cmd::ACCELERATE), 1.0);
        let x = 128.0 / 255.0;
        assert!((payload(&m, cmd::TURN) - x * (1.0 + std::f32::consts::SQRT_2 - x)).abs() < 2e-3);
        let m = map_car(&record(device, &[]), CAR, HERO, true);
        assert_eq!(payload(&m, cmd::ACCELERATE), THROTTLE_CAP);

        let mut device = [0u8; PAD_LEN];
        device[pad::FORWARD as usize] = 255;
        let m = map_car(&record(device, &[]), CAR, HERO, false);
        assert_eq!(payload(&m, cmd::ACCELERATE), 0.0);
        assert_eq!(payload(&m, cmd::CAR_38), -1.0);
    }

    /// The car's own look records are half scale and carry no owner; the tail's are full scale and
    /// the hero's.
    #[test]
    fn the_car_mappers_look_is_half_scale_and_ownerless() {
        let mut device = [0u8; PAD_LEN];
        device[pad::LOOK_RIGHT as usize] = 255;
        let r = record(device, &[]);
        let car = map_car(&r, CAR, HERO, false);
        assert_eq!(car.camera[0], CameraRecord { h0: HERO, h1: 0, id: look::YAW, value: 0.5 });
        let tail = map_look(&r, HERO);
        assert_eq!(tail[0], CameraRecord { h0: 0, h1: HERO, id: look::YAW, value: 1.0 });
    }

    /// The boat: raw stick, no gate, no digital term; A reaches it only through its pad byte.
    #[test]
    fn the_boat_takes_the_raw_stick() {
        let m = map_boat(&record([0; PAD_LEN], &[action::MOVE_LEFT, action::FORWARD]), CAR);
        let ids: Vec<u32> = m.commands.iter().map(|r| r.id).collect();
        assert_eq!(ids, [cmd::ACCELERATE, cmd::REVERSE, cmd::TURN, cmd::HANDBRAKE]);
        assert_eq!(payload(&m, cmd::TURN), 1.0);
        assert_eq!(payload(&m, cmd::ACCELERATE), 1.0);
        let mut device = [0u8; PAD_LEN];
        device[pad::MOVE_RIGHT as usize] = 128;
        let m = map_boat(&record(device, &[]), CAR);
        assert_eq!(payload(&m, cmd::TURN), -128.0 / 255.0);
        // R reaches the boat's reverse: no suppression.
        let m = map_boat(&record([0; PAD_LEN], &[action::RELOAD]), CAR);
        assert_eq!(payload(&m, cmd::REVERSE), 1.0);
        // Space is not the boat's handbrake.
        let m = map_boat(&record([0; PAD_LEN], &[action::JUMP]), CAR);
        assert_eq!(payload(&m, cmd::HANDBRAKE), 0.0);
    }

    /// The tank: one signed axis (negative forward) and a squared turn.
    #[test]
    fn the_tank_drives_one_signed_axis() {
        let m = map_tank(&record([0; PAD_LEN], &[action::FORWARD]), CAR, HERO);
        assert_eq!(payload(&m, cmd::ACCELERATE), -1.0);
        let mut device = [0u8; PAD_LEN];
        device[pad::MOVE_LEFT as usize] = 128;
        let m = map_tank(&record(device, &[]), CAR, HERO);
        let x = 128.0 / 255.0;
        assert_eq!(payload(&m, cmd::TURN), x * x);
    }

    /// The helicopter: Space climbs, the Crouch key saturates down, W is forward and D right.
    #[test]
    fn the_helicopter_maps_climb_and_cyclic() {
        let m = map_helicopter(&record([0; PAD_LEN], &[action::JUMP, action::FORWARD, action::MOVE_RIGHT]), CAR);
        assert_eq!(payload(&m, cmd::HELI_28), 1.0);
        assert!(payload(&m, cmd::HELI_30) > 0.99);
        assert!(payload(&m, cmd::HELI_34) > 0.6);
        let m = map_helicopter(&record([0; PAD_LEN], &[action::CROUCH]), CAR);
        assert_eq!(payload(&m, cmd::HELI_28), -1.0);
    }

    /// The steering curve: half slope under 0.6, continuous there, full at 1.
    #[test]
    fn the_steering_curve_halves_the_centre() {
        assert_eq!(steering_curve(0.4), 0.2);
        assert!((steering_curve(0.6) - 0.3).abs() < 1e-6);
        assert!((steering_curve(1.0) - 1.0).abs() < 1e-6);
        assert!((steering_curve(-1.0) + 1.0).abs() < 1e-6);
        assert!((steering_curve(-0.8) + 0.65).abs() < 1e-6);
    }
}
