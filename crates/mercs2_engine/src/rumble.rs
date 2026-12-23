//! The gamepad rumble manager (object `0x14CA158`, vtable `0xBB33C4`): requests become timed effects, each effect and
//! each camera's shake give a player a level for the low- and the high-frequency motor, and the levels go to the pads
//! every frame.
//!
//! | here | exe (pc-v10) |
//! |---|---|
//! | [`RumbleManager::construct`] | `0x50CD00` |
//! | [`RumbleManager::init`] | `0x50CD50` (vtable slot `+0xC`) |
//! | [`RumbleManager::update`] | `0x50CD80`, called each frame by `0x4C9740` at `0x4C999C` |
//! | [`RumbleManager::create`] | `0x50D320` |
//! | [`RequestQueue`] | post `0x4B2600`, subscribe `0x50D4E0`, pop `0x50D3D0`, compactor `0x50D5C0` |
//!
//! **Requests.** `{guid, kind, seconds, intensity}` posted through `0x4B2600`; the manager is the queue's one reader.
//! It reads the guid and the seconds: every effect has the same two curves, so the kind and the intensity (the third
//! argument of `Pg.Rumble`) change nothing. The posters: `Pg.Rumble` `0x5D8240` (seconds 0.25 when not given,
//! `[0xBBC7EC]`), the fall impact `0x4B1ED0` (0.15, 0.5 or 1.0), the melee `0x4CDE90` (0.15 to a struck player, 0.12
//! to a striking one), `0x4B7BB0` (0.5) and `0x525170` (0.15).
//!
//! **Camera shake.** The second source is each camera owner's shake block: the largest second and third intensity of
//! its last step (`cam + 0x404 / +0x408`, [`crate::camera_shake::Shake`]'s `max_out2` / `max_out3`).
//!
//! **Gates.** The player's bit of [`RumbleManager::lane_gate`]: all ones or none from `[Joystick] Rumble`
//! (`[0xCFE887]`) at [`RumbleManager::init`]; `0x636759`..`0x63678F` sets or clears one player's bit from the profile's
//! vibration byte `[0xDFC351]` and `[0xCFE887]` together. The camera-shake source also needs the shake's own setting
//! `[0xCFE8E7]`: with it clear no shake entry is made.

use crate::subscriber_queue::{Layout, SubscriberQueue};

/// `[0xF800AC]`: seconds per tick of the clock `[0xDCBAD4]` (1/3000).
pub const SECONDS_PER_TICK: f32 = f32::from_bits(0x39AE_C33E);
/// `[0xB977F8]`: a level must be above this for the motors to run.
pub const THRESHOLD: f32 = f32::from_bits(0x38D1_B717);
/// `[0xBEA9BC]`: a level of 1.0 as a motor speed (65535.0).
pub const FULL_SPEED: f32 = f32::from_bits(0x477F_FF00);
/// `[0xDFDB5C]`, in two of the curves' tangents.
const MINUS_ONE: f32 = -1.0;
/// The players the update keeps a level for (`cmp edx, 0x10`, `0x50CE84`; `cmp edi, 0x10`, `0x50D213`).
pub const PLAYERS: usize = 16;
/// The players that have a pad (`cmp edi, 3; ja`, `0x50D073`).
pub const PADS: usize = 4;

/// One request: `+0` the guid, `+4` the kind, `+8` the seconds (f32 bits), `+0xC` the intensity (f32 bits).
pub type Request = [u32; 4];

/// The request `Pg.Rumble(guid, seconds, intensity)` posts (`0x5D82FA`..`0x5D8320`).
pub fn script_request(guid: u32, seconds: Option<f32>, intensity: Option<f32>) -> Request {
    [guid, 0, seconds.unwrap_or(0.25).to_bits(), intensity.unwrap_or(1.0).to_bits()]
}

/// The request queue's instance of the subscriber queue: 0x400 slots of 16 bytes at `0x1236AA8` (count
/// `[0x1236A80]`), flag bytes `0x123AAA8`, an eight-bit mask `[0x1236A84]`, counts `0x1236A88`, gate byte
/// `[0x123AEA8]`. A move is two `movq`: bit for bit.
#[derive(Clone, Copy, Debug)]
pub struct Requests;

impl Layout for Requests {
    type Slot = Request;
    const NAME: &'static str = "the rumble request queue 0x1236A80";
    /// `cmp eax, 0x400` at `0x4B262E`.
    const CAPACITY: usize = 0x400;
    /// `0x50D4E0` walks eight bits.
    const WIDTH: usize = 8;
    const COUNTS: u32 = 0x0123_6A88;
    const POP: u32 = 0x0050_D3D0;
    /// `0x50D510`, which the manager's vtable slot `+0x10` (`0x50CD70`) calls with `edi` = the handle's address. That
    /// it is this queue's unsubscribe is INFERRED from that call: its body is a SecuROM VM call, unread.
    const UNSUBSCRIBE: u32 = 0x0050_D510;
    fn blank() -> Request {
        [0; 4]
    }
    fn copy(dst: &mut Request, src: &Request) {
        *dst = *src;
    }
}

/// The request queue `0x1236A80`.
pub type RequestQueue = SubscriberQueue<Requests>;

/// The requests one pop takes (`lea eax, [ebx + 0x100]`, `0x50D440`).
pub const REQUESTS_PER_POP: usize = 16;

/// One motor's curve over an effect's life: a cubic Hermite from `from` to `to`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Curve {
    pub from: f32,
    pub to: f32,
    pub from_tangent: f32,
    pub to_tangent: f32,
}

impl Curve {
    /// The curve at `u` (`0x50CEB1`..`0x50CF07` and `0x50CF07`..`0x50CF57`), each operation in the listing's order.
    pub fn at(&self, u: f32) -> f32 {
        let u2 = u * u;
        let h11 = u2 * u - u2;
        let h10 = (h11 + u) - u2;
        let h01 = (u2 - h11) - h11;
        ((h10 * self.from_tangent + (1.0 - h01) * self.from) + self.to * h01) + self.to_tangent * h11
    }
}

/// The low motor's curve of every effect `0x50D320` makes (`+0x14`..`+0x20`).
pub const LOW_CURVE: Curve = Curve { from: 0.0, to: 0.0, from_tangent: 1.0, to_tangent: MINUS_ONE };
/// The high motor's curve of every effect (`+0x24`..`+0x30`).
pub const HIGH_CURVE: Curve = Curve { from: 1.0, to: 1.0, from_tangent: MINUS_ONE, to_tangent: 1.0 };

/// One effect (0x44 bytes; its list node at `+0x34`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Effect {
    /// `+0x00`: the clock at its creation.
    pub start: u32,
    /// `+0x04`: the address of the clock it ages by, `&0xDCBAD4`; without one its age stays 0 (`0x50CE25`).
    pub clocked: bool,
    /// `+0x08`: the player.
    pub player: i32,
    /// `+0x0C`: how long it lasts, in seconds.
    pub seconds: f32,
    /// `+0x10`: 0.
    pub word_10: u32,
    pub low: Curve,
    pub high: Curve,
}

impl Effect {
    /// The seconds since its creation (`0x50CE22`..`0x50CE3B`): the tick difference as a signed word times 1/3000.
    fn age(&self, now: u32) -> f32 {
        if self.clocked {
            now.wrapping_sub(self.start) as i32 as f32 * SECONDS_PER_TICK
        } else {
            0.0
        }
    }
}

/// One camera owner as the update reads it (`[[0x11761B0] + 0x200 + i·0x620]`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CameraRumble {
    /// The camera's vtable `+0x2C` (`0x50CFBF`).
    pub active: bool,
    /// `+0x20`: the guid it follows.
    pub followed: u32,
    /// `+0x404`: the shake's low-motor level.
    pub low: f32,
    /// `+0x408`: the shake's high-motor level.
    pub high: f32,
}

/// One player's pad in the input config (`[0x00ED3B1C] + player·0x390`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pad {
    /// `+0x3B0`: the effect object of a pad that is not an XInput one; a DirectInput force-feedback effect, INFERRED
    /// from the slots called on it.
    pub effect: Option<u32>,
    /// `+0x3B4`: the XInput user index, negative for a pad that is not an XInput one.
    pub user: i32,
    /// `+0x3C8`: the low motor's level last sent.
    pub low: f32,
    /// `+0x3CC`: the high motor's level last sent.
    pub high: f32,
}

/// The input config's pads.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pads {
    /// `+0x58`: how many pads there are.
    pub count: i32,
    pub pads: [Pad; PADS],
}

/// What the manager asks of the rest of the game.
pub trait RumbleHost {
    /// `0x50D230(guid)` (`[0x2458A78]` → `0x2472220`): the index of the player behind `guid` (its Players record's
    /// `+0x30`; a vehicle answers for its driver), negative for none.
    fn player_of(&mut self, guid: u32) -> i32;
    /// Camera owner `owner` (0 or 1); None for an empty entry.
    fn camera(&mut self, owner: usize) -> Option<CameraRumble>;
    /// `XInputSetState(user, {low, high})` (`0xA64CDC`): `low` is the left, low-frequency motor.
    fn set_state(&mut self, user: u32, low: u16, high: u16);
    /// The effect's vtable `+0x1C` with `(1, 0)` (`0x50D09F`): `IDirectInputEffect::Start`, INFERRED from the slot and
    /// the arguments.
    fn start_effect(&mut self, effect: u32);
    /// The effect's vtable `+0x20` (`0x50D0AF`, `0x50D17C`): `IDirectInputEffect::Stop`, INFERRED likewise.
    fn stop_effect(&mut self, effect: u32);
}

/// `cvttss2si`, of which the pad takes the low word: truncated, `0x80000000` for a NaN or a value out of i32's range.
fn motor_speed(level: f32) -> u16 {
    let v = level * FULL_SPEED;
    let word = if (-2_147_483_648.0..2_147_483_648.0).contains(&v) { v as i32 } else { i32::MIN };
    word as u16
}

/// An m32 load and store through the x87: a signalling NaN comes back quiet, every other value unchanged.
fn x87_copy(v: f32) -> f32 {
    if v.is_nan() {
        f32::from_bits(v.to_bits() | 0x0040_0000)
    } else {
        v
    }
}

/// The manager.
#[derive(Clone, Debug, Default)]
pub struct RumbleManager {
    /// `+0x04`: a flag byte whose two low bits the constructor clears.
    pub flags_04: u8,
    /// `+0x10`: its handle in the request queue.
    pub handle: u32,
    /// `+0x14` the list's head, `+0x24` its count: the live effects, the newest first.
    pub effects: Vec<Effect>,
    /// `+0x28`: the players whose motors are running.
    pub motors_on: u32,
    /// `+0x2C`: the players whose motors may run.
    pub lane_gate: u32,
}

impl RumbleManager {
    /// `0x50CD00`: the static object's constructor.
    pub fn construct(&mut self) {
        self.flags_04 &= 0xFC;
        self.handle = 0;
        self.effects.clear();
        self.motors_on = 0;
        self.lane_gate = 0xFFFF_FFFF;
    }

    /// `0x50CD50`: subscribes to the requests and opens or closes every player's gate by `[Joystick] Rumble`.
    pub fn init(&mut self, queue: &mut RequestQueue, joystick_rumble: bool) {
        self.handle = queue.subscribe();
        self.lane_gate = if joystick_rumble { 0xFFFF_FFFF } else { 0 };
    }

    /// `0x50D320`: the effect of one request, at the front of the list (the insert `0x4625E0` with key 0); none when
    /// the guid has no player. `now` is `[0xDCBAD4]`.
    pub fn create(&mut self, request: &Request, now: u32, host: &mut dyn RumbleHost) {
        let player = host.player_of(request[0]);
        if player < 0 {
            return;
        }
        self.effects.insert(0, Effect {
            start: now,
            clocked: true,
            player,
            seconds: x87_copy(f32::from_bits(request[2])),
            word_10: 0,
            low: LOW_CURVE,
            high: HIGH_CURVE,
        });
    }

    /// `0x50CD80(dt)`: takes every waiting request; with time passing, drops the effects that are over and gathers each
    /// player's two levels, the largest of its effects and its camera's shake; then runs or stops each player's
    /// motors. With `dt` not above 0 nothing is gathered, so every running motor stops.
    pub fn update(&mut self, dt: f32, now: u32, queue: &mut RequestQueue, pads: &mut Pads, host: &mut dyn RumbleHost) -> Result<(), String> {
        let mut requests = [[0u32; 4]; REQUESTS_PER_POP];
        loop {
            let n = queue.pop(self.handle, &mut requests)?;
            if n == 0 {
                break;
            }
            for request in &requests[..n] {
                self.create(request, now, host);
            }
        }
        let mut low = [0.0f32; PLAYERS];
        let mut high = [0.0f32; PLAYERS];
        if dt > 0.0 {
            self.effects.retain(|effect| {
                let age = effect.age(now);
                if age > effect.seconds {
                    return false;
                }
                if let Some(player) = usize::try_from(effect.player).ok().filter(|p| *p < PLAYERS) {
                    let u = age / effect.seconds;
                    // `0x50CF0B`..`0x50CF7C`: below 0 is 0, above 1 is 1, a NaN stays.
                    let l = effect.low.at(u).clamp(0.0, 1.0);
                    let h = effect.high.at(u).clamp(0.0, 1.0);
                    if l > low[player] {
                        low[player] = l;
                    }
                    if h > high[player] {
                        high[player] = h;
                    }
                }
                true
            });
            for owner in 0..2 {
                let Some(camera) = host.camera(owner) else { continue };
                if !camera.active {
                    continue;
                }
                let player = host.player_of(camera.followed) as u32 as usize;
                if player < PLAYERS {
                    if camera.low > low[player] {
                        low[player] = camera.low;
                    }
                    if camera.high > high[player] {
                        high[player] = camera.high;
                    }
                }
            }
        }
        for player in 0..PLAYERS {
            let bit = 1u32 << player;
            let run = self.lane_gate & bit != 0 && dt > 0.0 && (low[player] > THRESHOLD || high[player] > THRESHOLD);
            if !run && self.motors_on & bit == 0 {
                continue;
            }
            let has_pad = player < PADS && (player as i32) < pads.count;
            if has_pad {
                let pad = &mut pads.pads[player];
                if pad.user >= 0 {
                    pad.low = if run { low[player] } else { 0.0 };
                    pad.high = if run { x87_copy(high[player]) } else { 0.0 };
                    host.set_state(pad.user as u32, motor_speed(pad.low), motor_speed(pad.high));
                } else if let Some(effect) = pad.effect {
                    if run && low[player] > 0.0 {
                        host.start_effect(effect);
                    } else {
                        host.stop_effect(effect);
                    }
                }
            }
            if run {
                self.motors_on |= bit;
            } else {
                self.motors_on &= !bit;
            }
        }
        Ok(())
    }
}
