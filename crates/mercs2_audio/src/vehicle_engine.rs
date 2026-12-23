//! What an engine does between its start and its stop: rpm, gear and load from the vehicle's speed and throttle, as the
//! parameters its cues' curves read.
//!
//! The exe has a model per actor class (`FUN_006044F0`): the car's (class 2, vtable `0xBBB954`), the tank's (3, vtable
//! `0xBBB984`), the helicopter's (4, vtable `0xBBB96C`) and the boat's (10, vtable `0xBBB93C`). The car, the tank and the
//! boat share the gear and rpm step (`FUN_00604F40`), the car and the tank the step of the wheels' springs
//! (`FUN_00605840`); the helicopter has neither.

use mercs2_core::d3dx::neg_zero_minus;
use mercs2_core::math::libm_sse2_asin;
use mercs2_core::random::Lcg;
use mercs2_formats::vehicle_engines::EngineRecord;

/// A vehicle slower than this share of its top speed may shut its engine down (`0xB98748`).
const STOP_SPEED: f32 = 0.05;
/// `+0x10` of the gear state at rest (`0xB9854C`).
const REST: f32 = 0.2;
/// The slow rpm's time when the table gives 0 (`0xB9B700`).
const DEFAULT_INERTIA_TIME: f32 = 5.0;
/// Over this share the wheels set the rpm, and the engine's own follows them (`0xBBB99C`).
const WHEELS_LEAD: f32 = 0.5;

/// The tables' actions the step posts. Their names are not known.
const ACTION_SHIFT: u32 = 0x54E7_88B1;
const ACTION_THROTTLE_OFF: u32 = 0x3C4E_6551;
const ACTION_THROTTLE_ON: u32 = 0xA99C_0571;

/// The car's: in the water, a wheel's spring pressed down, all off the ground and back, the wheels spinning at a
/// standstill, and the car going off from that.
const ACTION_IN_WATER: u32 = 0x5420_13FC;
const ACTION_COMPRESSED: u32 = 0x7817_A46C;
const ACTION_LANDED: u32 = 0x988B_0BBE;
const ACTION_SPINNING: u32 = 0x376D_E087;
const ACTION_SPUN: u32 = 0xD0A4_12B0;

/// The third key of an action that takes none.
pub const NO_PARAM: u32 = 0x27DE_7135;

/// Parameters of the cues' curves, by the names' hashes.
const PARAM_COMPRESSION: u32 = 0x8747_340D;
const PARAM_SURFACE: u32 = 0xB2BA_FFF9;
const PARAM_SUBMERGED: u32 = 0x4DFA_B0F8;
const PARAM_AIRBORNE: u32 = 0x04E8_F707;
const PARAM_SPIN: u32 = 0x62AB_37E2;

/// An action the model starts or stops on its vehicle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EngineSound {
    Start(u32),
    Stop(u32),
    /// Started with a value for one of the cue's parameters; `key` is the tables' third key.
    StartWith { action: u32, key: u32, param: u32, value: f32 },
}

/// How the vehicle moves, as one step reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Going {
    /// The speeds along and across it: the car's and the boat's without a sign; the tank gives its share of its top
    /// speed, with its sign, and nothing across.
    pub forward: f32,
    pub side: f32,
    pub throttle: f32,
    /// The gear is kept, as going astern does.
    pub held: bool,
}

/// The gear and rpm state (0x34 bytes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GearState {
    /// `+0x00`.
    pub rpm: f32,
    /// `+0x04`: the gear the engine is in.
    pub gear: usize,
    /// `+0x08`: a change is under way.
    pub shifting: bool,
    /// `+0x0C`: the gear it goes to; the same as `gear` when none is.
    pub target: usize,
    /// `+0x10`: the change's drawn length.
    pub delay: f32,
    /// `+0x14`: what is left of it.
    pub left: f32,
    /// `+0x18`: the rpm the change ends at.
    pub entry_rpm: f32,
    /// `+0x1C`: the last throttle.
    pub throttle: f32,
    /// `+0x20`: the rpm the engine runs at by the throttle alone.
    pub fast_rpm: f32,
    /// `+0x24`: seconds since the throttle last changed sides.
    pub age: f32,
    /// `+0x28`: the rpm that follows the throttle with the gear's inertia.
    pub slow_rpm: f32,
    /// `+0x2C`: 0 to 1.
    pub load: f32,
    /// `+0x30`: the throttle is heard going on and off.
    pub voiced: bool,
}

impl Default for GearState {
    fn default() -> Self {
        GearState {
            rpm: 0.0,
            gear: 0,
            shifting: false,
            target: 0,
            delay: REST,
            left: 0.0,
            entry_rpm: 0.0,
            throttle: 0.0,
            fast_rpm: 0.0,
            age: 0.0,
            slow_rpm: 0.0,
            load: 0.0,
            voiced: false,
        }
    }
}

/// `lo > x ? lo : x > hi ? hi : x`, the compares as the step has them.
fn within(x: f32, lo: f32, hi: f32) -> f32 {
    if lo > x {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

impl GearState {
    /// `FUN_00604F40`: one step of `dt`. `rng` is the global random state `0x00DFCBB8`, drawn once for each change of gear.
    pub fn step(&mut self, record: &EngineRecord, dt: f32, going: Going, rng: &mut Lcg, sounds: &mut Vec<EngineSound>) {
        let Going { throttle, held, .. } = going;
        let rpm = self.free_rpm(record, dt, going);
        if !self.shifting {
            let gear = &record.gears[self.target];
            if gear.down_exit_rpm >= rpm && self.target > 0 && !held {
                self.change(record, self.target - 1, rng, sounds);
            } else if rpm >= gear.up_exit_rpm && self.target + 1 < record.gears.len() && !held {
                self.change(record, self.target + 1, rng, sounds);
            }
        }
        self.throttle_side(throttle, sounds);
        if self.shifting {
            self.left -= dt;
            if 0.0 >= self.left {
                self.fast_rpm = self.entry_rpm;
                self.gear = self.target;
                self.shifting = false;
                self.delay = REST;
                self.left = 0.0;
                self.age = 0.0;
                self.slow_rpm = self.entry_rpm;
            }
        }
        let load = if self.shifting || 0.0 > throttle {
            0.0
        } else if throttle > 1.0 {
            1.0
        } else {
            throttle
        };
        let step = dt / record.load_transition_time;
        if load > self.load {
            self.load += step;
        } else if self.load > load {
            self.load -= step;
        }
        self.load = within(self.load, 0.0, 1.0);
        if self.shifting {
            self.rpm = within(rpm, 0.0, record.max_rpm);
        } else {
            let gear = &record.gears[self.gear];
            self.rpm = within(rpm, gear.down_exit_rpm, gear.up_exit_rpm);
            self.target = self.gear;
        }
    }

    /// `FUN_00605140`: the engine's own rpm, blended with the wheels' by how slow the vehicle is or how much it slides.
    fn free_rpm(&mut self, record: &EngineRecord, dt: f32, going: Going) -> f32 {
        let Going { forward, side, throttle, .. } = going;
        let gear = &record.gears[self.target];
        let (lo, hi) = (record.gears[0].down_exit_rpm, record.max_rpm);
        // `FUN_00605420`.
        let rate = if self.shifting {
            -gear.shift_rate
        } else if throttle == 0.0 {
            -gear.off_rate
        } else if 0.0 > throttle {
            -(gear.brake_rate * throttle.abs())
        } else {
            throttle.abs() * gear.on_rate
        };
        let fast = within(rate * dt + self.fast_rpm, lo, hi);
        self.fast_rpm = fast;
        self.slow_rpm = within((1.0 - gear.inertia) * rate * dt + self.slow_rpm, lo, hi);
        let time = if gear.inertia_time == 0.0 { DEFAULT_INERTIA_TIME } else { gear.inertia_time };
        self.age += dt;
        if self.age > time {
            self.age = time;
        }
        let caught_up = self.age / time;
        let caught_up = caught_up * caught_up;
        let engine = (1.0 - caught_up) * self.slow_rpm + fast * caught_up;

        let slow = record.blend_half_point / (record.blend_half_point + forward);
        let sliding = 1.0 - record.side_blend_half_point / (record.side_blend_half_point + side);
        let share = if slow > sliding { slow } else { sliding };
        let wheels = (forward - gear.min_velocity) / (gear.max_velocity - gear.min_velocity) * (gear.up_exit_rpm - gear.down_exit_rpm) + gear.down_exit_rpm;
        let wheels = share * within(wheels, lo, gear.up_exit_rpm);
        let rest = 1.0 - share;
        if share > WHEELS_LEAD {
            let led = rest * fast + wheels;
            (self.fast_rpm, self.age, self.slow_rpm) = (led, 0.0, led);
        }
        rest * engine + wheels
    }

    /// `FUN_00605310`: the change to `gear` begins.
    fn change(&mut self, record: &EngineRecord, gear: usize, rng: &mut Lcg, sounds: &mut Vec<EngineSound>) {
        let into = &record.gears[gear];
        self.delay = rng.next_unit() * (into.max_delay - into.min_delay) + into.min_delay;
        self.left = self.delay;
        self.shifting = true;
        sounds.push(EngineSound::Start(ACTION_SHIFT));
        self.target = gear;
        if self.gear < gear {
            self.entry_rpm = into.up_entry_rpm;
        } else {
            self.entry_rpm = into.down_entry_rpm;
            self.delay = 0.0;
        }
        self.slow_rpm = self.fast_rpm;
        self.age = 0.0;
    }

    /// `FUN_006054C0`: the throttle went on or off.
    fn throttle_side(&mut self, throttle: f32, sounds: &mut Vec<EngineSound>) {
        let (last, both) = (self.throttle, self.throttle * throttle);
        if 0.0 > both || (both == 0.0 && last != throttle) {
            if self.voiced && !self.shifting {
                if 0.0 >= last && throttle > 0.0 {
                    sounds.extend([EngineSound::Stop(ACTION_THROTTLE_OFF), EngineSound::Start(ACTION_THROTTLE_ON)]);
                } else if last > 0.0 && 0.0 >= throttle {
                    sounds.extend([EngineSound::Stop(ACTION_THROTTLE_ON), EngineSound::Start(ACTION_THROTTLE_OFF)]);
                }
            }
            self.age = 0.0;
            self.slow_rpm = self.fast_rpm;
        }
        self.throttle = throttle;
    }
}

/// What a boat's model reads from its physics actor (class 10, vtable `0xBA9200`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BoatMotion {
    /// Slots `+0xD4`, `+0x138`: the action's `+0xF8` and `+0xFC`.
    pub throttle: f32,
    pub brake: f32,
    /// Slots `+0x34`, `+0x38`: the speed along the entity's forward and its side ([`owner_forward`], [`owner_side`]).
    pub forward: f32,
    pub side: f32,
}

/// The vehicle owners' slot `+0x54` (`0x4309D0`): the forward axis of the entity's rotation `[x, y, z, w]` (slot `+0x40`,
/// `0x4303C0` -> `0x433C90`), by the rows of its matrix. Slot `+0x34` (`0x430950`) dots link 0's linear velocity with it.
pub fn owner_forward([x, y, z, w]: [f32; 4]) -> [f32; 3] {
    let s = 2.0 / (x * x + y * y + z * z + w * w);
    let (zs, ws) = (z * s, w * s);
    [x * zs + y * ws, y * zs - x * ws, z * zs + w * ws - 1.0]
}

/// The vehicle owners' slot `+0x58` (`0x430A80`): the side axis, `-0.0` (`0xBEAA2C`) less each word of the matrix's
/// column. Slot `+0x38` (`0x430990`) dots link 0's linear velocity with it.
pub fn owner_side([x, y, z, w]: [f32; 4]) -> [f32; 3] {
    let s = 2.0 / (x * x + y * y + z * z + w * w);
    let ws = w * s;
    [x * s * x + w * ws - 1.0, y * s * x + z * ws, z * s * x - y * ws].map(neg_zero_minus)
}

/// The wheels a car's model reads at most (`0x605710`).
pub const WHEELS: usize = 6;

/// What a car's model reads from its physics actor (class 2, vtable `0xBA94A0`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CarMotion {
    /// Slots `+0xD4`, `+0x140`: the action's `+0x2C` and `+0x30`; its `+0x34`.
    pub throttle: f32,
    pub brake: f32,
    pub handbrake: f32,
    /// Slots `+0x34`, `+0x38`, as the boat's.
    pub forward: f32,
    pub side: f32,
    /// Slot `+0x70`: the material under a wheel, 0 for none.
    pub surface: u32,
    /// The share of link 0 that is under water (`+0x50`).
    pub submerged: f32,
    /// The wheels' springs, the first [`WHEELS`] of them: the extension (`+0x08`) and the cast's length (`+0xF0`).
    pub springs: [(f32, f32); WHEELS],
    pub wheels: usize,
}

/// What a tank's model reads from its physics actor (class 3, vtable `0xBA9F68`) and that actor's action (the object at
/// `+0x140`; with none, every word of it reads as 0).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TankMotion {
    /// The action's `+0x28` (forward is negative), `+0x2C` and `+0x364` (the speed over the top speed).
    pub throttle: f32,
    pub turn: f32,
    pub speed_ratio: f32,
    /// Slot `+0x34`: the speed along the entity's forward ([`owner_forward`]).
    pub forward: f32,
    /// Slot `+0x50` (`0x4304A0`): link 0's body's angular velocity (`+0x1B0`).
    pub angular_velocity: [f32; 3],
    /// Slot `+0x70`: the material under it, 0 for none. The tank's class answers 0 in retail.
    pub surface: u32,
    /// The share of link 0 that is under water (`+0x50`).
    pub submerged: f32,
    /// The action's six probes (`+0x30`, 0x80 bytes apart): each one's first word, its hit fraction.
    pub probes: [f32; WHEELS],
}

/// What a helicopter's model reads from its physics actor (class 4, vtable `0xBA9720`) and that actor's action (the
/// object at `+0x140`, the helicopter's actor `0xBA9858`; with none, every word of it reads as 0).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HeliMotion {
    /// Slot `+0x64`: the action's `+0x3C`, the rotor's speed.
    pub rotor: f32,
    /// Slot `+0x34`: the speed along the entity's forward ([`owner_forward`]).
    pub forward: f32,
    /// The rotation `[x, y, z, w]` of its transform (`FUN_00665AF0`), `None` when that answers no.
    pub rotation: Option<[f32; 4]>,
    /// The action's `+0x38` (the climb input as it follows), `+0x70` (the speed the parameter is a share of) and
    /// `+0x44` (0 off, 1 flying, 2 destroyed, 3 in water).
    pub climb: f32,
    pub top_speed: f32,
    pub state: u32,
    /// The share of link 0 that is under water (`+0x50`).
    pub submerged: f32,
}

/// The vehicle as its actor's class has it (slot `+0xE0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Motion {
    Boat(BoatMotion),
    Car(CarMotion),
    Tank(TankMotion),
    Heli(HeliMotion),
}

/// What one update of the model reads.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    /// The local player drives it.
    pub occupied: bool,
    /// `[cur] / [max]` of its RuntimeHealth row, when it has one.
    pub health: Option<f32>,
    /// `None` without an actor in the world.
    pub motion: Option<Motion>,
}

/// The model `FUN_006044F0` makes for the actor's class.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EngineModel {
    Boat(BoatEngine),
    Car(CarEngine),
    Tank(TankEngine),
    Heli(HeliEngine),
}

impl EngineModel {
    /// `FUN_006044F0`, after it has read the actor's class.
    pub fn new(motion: &Motion) -> EngineModel {
        match motion {
            Motion::Boat(_) => EngineModel::Boat(BoatEngine::default()),
            Motion::Car(_) => EngineModel::Car(CarEngine::default()),
            Motion::Tank(_) => EngineModel::Tank(TankEngine::default()),
            Motion::Heli(_) => EngineModel::Heli(HeliEngine::default()),
        }
    }

    /// Slot `+0xC`.
    pub fn update(&mut self, record: &EngineRecord, dt: f32, reading: Reading, rng: &mut Lcg, sounds: &mut Vec<EngineSound>) {
        match self {
            EngineModel::Boat(m) => m.update(record, dt, reading, rng, sounds),
            EngineModel::Car(m) => m.update(record, dt, reading, rng, sounds),
            EngineModel::Tank(m) => m.update(record, dt, reading, rng, sounds),
            EngineModel::Heli(m) => m.update(reading, sounds),
        }
    }

    /// Slot `+0x4`: with its driver gone, the engine may shut down.
    pub fn may_stop(&self) -> bool {
        match self {
            EngineModel::Boat(m) => m.may_stop(),
            EngineModel::Car(m) => m.may_stop(),
            EngineModel::Tank(m) => m.may_stop(),
            EngineModel::Heli(m) => m.may_stop(),
        }
    }

    /// Slot `+0x8`: the engine shuts down when this turns true. The boat's never does (`0x4F2900`).
    pub fn stalled(&self) -> bool {
        match self {
            EngineModel::Boat(_) => false,
            EngineModel::Car(m) => m.stalled(),
            EngineModel::Tank(m) => m.stalled(),
            EngineModel::Heli(m) => m.stalled(),
        }
    }

    /// Slot `+0x10`: what else stops with the engine. The boat, the tank and the helicopter have nothing (`0x9AB820`).
    pub fn stopped(&self) -> &'static [EngineSound] {
        match self {
            EngineModel::Boat(_) | EngineModel::Tank(_) | EngineModel::Heli(_) => &[],
            EngineModel::Car(_) => &CAR_STOPPED,
        }
    }

    /// Slot `+0x14`.
    pub fn params(&self) -> Vec<(u32, f32)> {
        match self {
            EngineModel::Boat(m) => m.params().to_vec(),
            EngineModel::Car(m) => m.params().to_vec(),
            EngineModel::Tank(m) => m.params().to_vec(),
            EngineModel::Heli(m) => m.params().to_vec(),
        }
    }
}

/// `FUN_005FBF50`: `FUN_00605650`, then `FUN_00604160`.
const CAR_STOPPED: [EngineSound; 3] = [EngineSound::Stop(ACTION_THROTTLE_OFF), EngineSound::Stop(ACTION_THROTTLE_ON), EngineSound::Stop(ACTION_SPINNING)];

/// `FUN_005FB6D0` (the compare tree is its body at `0x5FB6D5`, reached through the splice at `0x4B1126`): how much the
/// wheels make of a surface. The materials' names are not known.
pub fn surface_level(material: u32) -> f32 {
    surface_steps(material) * REST
}

/// The whole number the compare tree of `0x5FB6D5` leaves in `ecx` for a material (`0` when none of its hashes), which the
/// function turns to a float and multiplies by the scale at `[0x198E184]`.
pub fn surface_steps(material: u32) -> f32 {
    match material {
        0x01B7_74FC | 0x0EEC_28B8 | 0x171A_3B8E | 0x1C72_73B4 | 0x1D1B_F411 | 0x26FE_046C | 0x2861_15A2 | 0x30E6_DADE | 0x349E_446A | 0x409D_41CE
        | 0x44D6_AB50 | 0x4CDB_6B73 | 0x5497_915D | 0x63E1_1A24 | 0x6624_A04F | 0x6700_5058 | 0x75E2_BF9C | 0x8A39_4748 | 0xA44C_4ED1 | 0xA90C_7469
        | 0xB5C6_8379 | 0xBBE2_6F59 | 0xBCDA_2BE7 | 0xBE74_5C9D | 0xEC3C_DFEB | 0xF23A_A29B | 0xFF30_AFE5 => 1.0,
        0xBD92_3D99 => 2.0,
        0x1611_7A0B | 0x236D_008B | 0x2AB2_7544 | 0x3B60_032F | 0x4224_488A | 0x6674_BB3B | 0x6F4F_283E | 0x8BAD_EBCF | 0xB727_8F60 | 0xB3A7_E6C1
        | 0xC968_7379 | 0xE729_9BD8 | 0xFFCF_647E => 3.0,
        0xBFFD_E8F8 => 4.0,
        _ => 0.0,
    }
}

/// Under this speed a car with its throttle open spins its wheels, and the ramps of its model run at this rate
/// (`0xB92874`).
const TWO: f32 = 2.0;
/// The speed across a car counts for this much more (`0xBBB7B4`).
const CAR_SIDE: f32 = 2.5;
/// A spring at more than this is off the ground (`0xBEAE58`).
const OFF_GROUND: f32 = 0.998;
/// A spring's share runs from this to 1 (`0xDFDCA4`), and is heard from 0 to 1 (`0xBBB99C`, `0xBEAAC4`).
const SPRING_LOW: f32 = -0.5;
const SPRING_SHIFT: f32 = 0.5;
const SPRING_SCALE: f32 = f32::from_bits(0x3F2A_AAAB);

/// The car's engine (vtable `0xBBB954`, 0xA0 bytes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CarEngine {
    /// `+0x04`: a share of the record's highest.
    pub rpm: f32,
    /// `+0x08`, `+0x0C`: shares of the top speed.
    pub speed: f32,
    pub side_speed: f32,
    /// `+0x10`.
    pub load: f32,
    /// `+0x14`: 0 or 1.
    pub reverse: f32,
    /// `+0x18`: how far the brake is on, else the handbrake; 0 without the player.
    pub braking: f32,
    /// `+0x1C`: 0 or 1.
    pub occupied: f32,
    /// `+0x20`: [`surface_level`].
    pub surface: f32,
    /// `+0x24`.
    pub health: f32,
    /// `+0x28`: the gear, as a share of their number.
    pub gear: f32,
    /// `+0x2C`.
    pub submerged: f32,
    /// `+0x34`, `+0x4C`: each wheel's spring from pressed down (0) to hanging (1), and its last change.
    pub springs: [f32; WHEELS],
    pub changes: [f32; WHEELS],
    /// `+0x64`: goes to 1 while the last wheel is off the ground.
    pub airborne: f32,
    /// `+0x68`.
    pub gears: GearState,
    /// `+0x9C`: goes to 1 while the wheels spin at a standstill.
    pub spin: f32,
}

impl Default for CarEngine {
    /// `FUN_006041F0`.
    fn default() -> Self {
        CarEngine {
            rpm: 0.0,
            speed: 0.0,
            side_speed: 0.0,
            load: 0.0,
            reverse: 0.0,
            braking: 0.0,
            occupied: 0.0,
            surface: 0.0,
            health: 1.0,
            gear: 0.0,
            submerged: 0.0,
            springs: [0.0; WHEELS],
            changes: [0.0; WHEELS],
            airborne: 0.0,
            gears: GearState::default(),
            spin: 0.0,
        }
    }
}

impl CarEngine {
    /// Slot `+0xC`, `FUN_005FBBB0`. Without the local player at the wheel only the speeds, the surface, the water and the
    /// springs are heard.
    pub fn update(&mut self, record: &EngineRecord, dt: f32, reading: Reading, rng: &mut Lcg, sounds: &mut Vec<EngineSound>) {
        self.occupied = if reading.occupied { 1.0 } else { 0.0 };
        if let Some(share) = reading.health {
            self.health = share;
        }
        let Some(Motion::Car(car)) = reading.motion else { return };
        let brake = if car.brake == 0.0 { car.handbrake } else { car.brake };
        let (ahead, across) = (car.forward.abs(), car.side.abs() * CAR_SIDE);
        let backwards = 0.0 > car.forward;
        self.speed = ahead / record.top_speed();
        self.reverse = if backwards { 1.0 } else { 0.0 };
        let brake = if reading.occupied { brake } else { 0.0 };
        self.braking = brake;
        self.side_speed = across / record.top_speed();
        self.surface = surface_level(car.surface);
        enter_water(&mut self.submerged, car.submerged, sounds);
        self.springs(record, dt, &car, sounds);
        if !reading.occupied {
            return;
        }
        self.wheelspin(dt, car.throttle, ahead, sounds);
        let off = self.airborne == 1.0;
        self.gears.voiced = !(self.stalled() && backwards && off);
        let throttle = if brake > 0.0 { -0.0 - brake } else { car.throttle };
        self.gears.step(record, dt, Going { forward: ahead, side: across, throttle, held: backwards || off }, rng, sounds);
        self.load = self.gears.load;
        self.rpm = self.gears.rpm / record.max_rpm;
        self.gear = self.gears.gear as f32 / record.gears.len() as f32;
    }

    /// `FUN_006056F0` (each wheel's spring as a share), then [`land`].
    fn springs(&mut self, record: &EngineRecord, dt: f32, car: &CarMotion, sounds: &mut Vec<EngineSound>) {
        let mut shares = [0.0; WHEELS];
        let wheels = car.wheels.min(WHEELS);
        for (share, &(extension, cast)) in shares.iter_mut().zip(&car.springs).take(wheels) {
            *share = (within(cast * extension / cast, SPRING_LOW, 1.0) + SPRING_SHIFT) * SPRING_SCALE;
        }
        let state = SpringState { springs: &mut self.springs, changes: &mut self.changes, airborne: &mut self.airborne };
        land(state, &shares[..wheels], record.min_compress, dt, sounds);
    }

    /// `FUN_00603F80`: the throttle open at under 2 m/s.
    fn wheelspin(&mut self, dt: f32, throttle: f32, speed: f32, sounds: &mut Vec<EngineSound>) {
        let last = self.spin;
        if throttle > 0.0 && TWO > speed {
            if 1.0 > last {
                self.spin += dt;
            } else if last > 1.0 {
                self.spin -= dt;
            }
        } else if 0.0 > last {
            self.spin += dt;
        } else if last > 0.0 {
            self.spin -= dt;
        }
        self.spin = within(self.spin, 0.0, 1.0);
        let with_surface = |action| EngineSound::StartWith { action, key: NO_PARAM, param: PARAM_SURFACE, value: self.surface };
        if last == 0.0 && self.spin > 0.0 {
            sounds.push(with_surface(ACTION_SPINNING));
        } else if last > 0.0 && self.spin == 0.0 {
            sounds.push(EngineSound::Stop(ACTION_SPINNING));
        }
        if last == 1.0 && 1.0 > self.spin && throttle > 0.0 {
            sounds.push(with_surface(ACTION_SPUN));
        }
    }

    /// Slot `+0x4`, `FUN_006041B0`, the boat's too.
    pub fn may_stop(&self) -> bool {
        STOP_SPEED > self.speed
    }

    /// Slot `+0x8`, `FUN_006042E0`: in the water, with no ground under the wheels.
    pub fn stalled(&self) -> bool {
        self.submerged > 0.0 && self.airborne == 1.0
    }

    /// Slot `+0x14`, `FUN_005FBF80`: the twelve of `FUN_005FB570`, then the car's two. Nothing writes the 0.0 one.
    pub fn params(&self) -> [(u32, f32); 14] {
        [
            (0x8834_A6B4, self.rpm),
            (0xE092_4DF9, self.load),
            (0x15BA_509E, self.speed),
            (0x79A9_E4CC, self.side_speed),
            (0xA09A_4DFD, self.reverse),
            (0xA922_B8EE, self.braking),
            (0x7CDA_ED86, self.occupied),
            (PARAM_SURFACE, self.surface),
            (0xF443_4ADE, self.health),
            (0xB003_734C, self.gear),
            (PARAM_SUBMERGED, self.submerged),
            (0xDD03_B572, 0.0),
            (PARAM_AIRBORNE, self.airborne),
            (PARAM_SPIN, self.spin),
        ]
    }
}

/// The car's and the tank's: the water coming over link 0 and going, told once each way.
fn enter_water(submerged: &mut f32, now: f32, sounds: &mut Vec<EngineSound>) {
    let last = std::mem::replace(submerged, now);
    if now > 0.0 && last == 0.0 {
        sounds.push(EngineSound::StartWith { action: ACTION_IN_WATER, key: NO_PARAM, param: PARAM_SUBMERGED, value: now });
    } else if now == 0.0 && last > 0.0 {
        sounds.push(EngineSound::Stop(ACTION_IN_WATER));
    }
}

/// The part of a car's or a tank's model that [`land`] moves.
pub struct SpringState<'a> {
    pub springs: &'a mut [f32; WHEELS],
    pub changes: &'a mut [f32; WHEELS],
    pub airborne: &'a mut f32,
}

/// `FUN_00605840`: the wheels' new shares (at most [`WHEELS`]), and the vehicle off the ground. A wheel going up again
/// after going down is heard when it was under `min_compress`. Only the last wheel decides whether the vehicle is off:
/// each overwrites the one before (`0x6058B5`).
pub fn land(state: SpringState<'_>, shares: &[f32], min_compress: f32, dt: f32, sounds: &mut Vec<EngineSound>) {
    let (mut lowest, mut off) = (1.0f32, false);
    for (i, &spring) in shares.iter().enumerate().take(WHEELS) {
        let last = std::mem::replace(&mut state.springs[i], spring);
        let change = spring - last;
        let before = std::mem::replace(&mut state.changes[i], change);
        // It goes up again: how far down it was.
        if 0.0 > before && change > 0.0 && (last <= lowest || last.is_nan()) {
            lowest = last;
        }
        off = spring > OFF_GROUND;
    }
    if min_compress > lowest {
        sounds.push(EngineSound::StartWith { action: ACTION_COMPRESSED, key: 0, param: PARAM_COMPRESSION, value: lowest });
    }
    let last = *state.airborne;
    let to = if off { 1.0 } else { 0.0 };
    if to > last {
        *state.airborne += dt * TWO;
    } else if last > to {
        *state.airborne -= dt * TWO;
    }
    *state.airborne = within(*state.airborne, 0.0, 1.0);
    if last == 1.0 && 1.0 > *state.airborne {
        sounds.push(EngineSound::Start(ACTION_LANDED));
    }
}

/// The twelve parameters of `FUN_005FB570` for a model's words, in its order: `[+0x4, +0x10, +0x8, +0xC, +0x14, +0x18,
/// +0x1C, +0x20, +0x24, +0x28, +0x2C, +0x30]`.
fn twelve(words: [f32; 12]) -> [(u32, f32); 12] {
    let names = [0x8834_A6B4, 0xE092_4DF9, 0x15BA_509E, 0x79A9_E4CC, 0xA09A_4DFD, 0xA922_B8EE, 0x7CDA_ED86, PARAM_SURFACE, 0xF443_4ADE, 0xB003_734C, PARAM_SUBMERGED, 0xDD03_B572];
    std::array::from_fn(|i| (names[i], words[i]))
}

/// A tank that is not braking counts as astern over this share of its top speed (`0xBBB7B8`).
const TANK_ASTERN: f32 = 0.003;
/// The tank's own parameter: how it turns about the upright.
const PARAM_TANK_TURNING: u32 = 0xB40E_4180;

/// The tank's engine (vtable `0xBBB984`, 0xA0 bytes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TankEngine {
    /// `+0x04`: the gears' rpm as a share of the record's highest, 0 to 1.
    pub rpm: f32,
    /// `+0x08`: the share of its top speed, without a sign.
    pub speed: f32,
    /// `+0x10`: the larger of the turn and, unless braking, the throttle.
    pub load: f32,
    /// `+0x14`: 0 or 1.
    pub reverse: f32,
    /// `+0x18`: the throttle's size while it is against the way the tank goes, else 0.
    pub braking: f32,
    /// `+0x1C`: 0 or 1.
    pub occupied: f32,
    /// `+0x20`: [`surface_level`].
    pub surface: f32,
    /// `+0x24`.
    pub health: f32,
    /// `+0x2C`.
    pub submerged: f32,
    /// `+0x34`: its angular velocity about the upright, -1 to 1 moved to 1..0; 0.5 when not turning.
    pub turning: f32,
    /// `+0x38`.
    pub gears: GearState,
    /// `+0x6C`, `+0x84`: each probe's hit fraction, and its last change.
    pub springs: [f32; WHEELS],
    pub changes: [f32; WHEELS],
    /// `+0x9C`: goes to 1 while the last probe is off the ground.
    pub airborne: f32,
}

impl Default for TankEngine {
    /// `FUN_00604350`.
    fn default() -> Self {
        TankEngine {
            rpm: 0.0,
            speed: 0.0,
            load: 0.0,
            reverse: 0.0,
            braking: 0.0,
            occupied: 0.0,
            surface: 0.0,
            health: 1.0,
            submerged: 0.0,
            turning: 0.0,
            gears: GearState::default(),
            springs: [0.0; WHEELS],
            changes: [0.0; WHEELS],
            airborne: 0.0,
        }
    }
}

impl TankEngine {
    /// Slot `+0xC`, `FUN_005FC4F0`. Without the local player at the wheel the rpm and the gears stand still.
    pub fn update(&mut self, record: &EngineRecord, dt: f32, reading: Reading, rng: &mut Lcg, sounds: &mut Vec<EngineSound>) {
        self.occupied = if reading.occupied { 1.0 } else { 0.0 };
        if let Some(share) = reading.health {
            self.health = share;
        }
        let Some(Motion::Tank(tank)) = reading.motion else { return };
        let TankMotion { throttle, turn, speed_ratio: ratio, forward, angular_velocity: [x, y, z], .. } = tank;
        let turn = within(turn, -1.0, 1.0).abs();
        self.speed = ratio.abs();
        self.turning = within((z + x) * 0.0 + y, -1.0, 1.0) * -0.5 + 0.5;
        // The throttle is negative going ahead, so one with the sign of the speed is against it.
        let braking = (0.0 > forward && 0.0 > throttle) || (forward >= 0.0 && throttle > 0.0);
        let pushed = if braking { 0.0 } else { throttle.abs() };
        self.load = if pushed > turn { pushed } else { turn };
        self.braking = if braking { throttle.abs() } else { 0.0 };
        let astern = 0.0 > ratio && self.speed > turn && self.speed > TANK_ASTERN;
        self.reverse = if astern { 1.0 } else { 0.0 };
        enter_water(&mut self.submerged, tank.submerged, sounds);
        self.surface = surface_level(tank.surface);
        let state = SpringState { springs: &mut self.springs, changes: &mut self.changes, airborne: &mut self.airborne };
        land(state, &tank.probes, record.min_compress, dt, sounds);
        if !reading.occupied {
            return;
        }
        self.gears.voiced = !(self.stalled() && astern && self.airborne == 1.0);
        self.gears.step(record, dt, Going { forward: ratio, side: 0.0, throttle, held: astern }, rng, sounds);
        self.rpm = within(self.gears.rpm / record.max_rpm, 0.0, 1.0);
    }

    /// Slot `+0x4`, `FUN_006041B0`, the car's and the boat's too.
    pub fn may_stop(&self) -> bool {
        STOP_SPEED > self.speed
    }

    /// Slot `+0x8`, `FUN_00604440`: in the water, with no ground under the last probe.
    pub fn stalled(&self) -> bool {
        self.submerged > 0.0 && self.airborne == 1.0
    }

    /// Slot `+0x14`, `FUN_005FC8D0`: the twelve of `FUN_005FB570`, then the tank's one. Nothing writes `+0xC`, `+0x28` or
    /// `+0x30`.
    pub fn params(&self) -> [(u32, f32); 13] {
        let base = twelve([self.rpm, self.load, self.speed, 0.0, self.reverse, self.braking, self.occupied, self.surface, self.health, 0.0, self.submerged, 0.0]);
        std::array::from_fn(|i| if i < 12 { base[i] } else { (PARAM_TANK_TURNING, self.turning) })
    }
}

/// A helicopter's engine stopping and starting: its action's state leaving 0 and coming back to it.
const ACTION_HELI_RUNNING: u32 = 0xA389_35F0;
/// The helicopter's own parameters: its nose's and its side's angle from level, and its climb.
const PARAM_HELI_PITCH: u32 = 0x712B_7201;
const PARAM_HELI_ROLL: u32 = 0x67CD_58DC;
const PARAM_HELI_CLIMB: u32 = 0xB2C8_23C2;

/// An axis' angle from level in radians, moved to sit on 0.5 and held to 0..1: the arc sine of `up / |axis|`, where an
/// axis of no length counts as level.
fn tilt(up: f32, length_squared: f32) -> f32 {
    // `FUN_00401740`: the root, which the callers keep as a float.
    let length = length_squared.sqrt();
    let sine = if length == 0.0 { 0.0 } else { up * (1.0 / length) };
    within(libm_sse2_asin(f64::from(sine)) as f32 + 0.5, 0.0, 1.0)
}

/// The helicopter's engine (vtable `0xBBB96C`, 0x44 bytes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeliEngine {
    /// `+0x04`: the rotor's speed.
    pub rpm: f32,
    /// `+0x08`: the speed along its forward as a share, -1 to 1 moved to 0..1.
    pub speed: f32,
    /// `+0x1C`: 0 or 1.
    pub occupied: f32,
    /// `+0x24`.
    pub health: f32,
    /// `+0x2C`.
    pub submerged: f32,
    /// `+0x34`, `+0x38`: the angles of its forward and its side axis, 0.5 level.
    pub pitch: f32,
    pub roll: f32,
    /// `+0x3C`: the climb input, -1 to 1 moved to 0..1.
    pub climb: f32,
    /// `+0x40`: the action's state as last read.
    pub state: u32,
}

impl Default for HeliEngine {
    /// `FUN_006044F0`'s class 4 arm (`0x6045D2`), which makes the model in place.
    fn default() -> Self {
        HeliEngine { rpm: 0.0, speed: 0.0, occupied: 0.0, health: 1.0, submerged: 0.0, pitch: 0.0, roll: 0.0, climb: 0.0, state: 0 }
    }
}

impl HeliEngine {
    /// Slot `+0xC`, `FUN_005FBFE0`. Whoever flies it, every word is read; the time step is not.
    pub fn update(&mut self, reading: Reading, sounds: &mut Vec<EngineSound>) {
        self.occupied = if reading.occupied { 1.0 } else { 0.0 };
        if let Some(share) = reading.health {
            self.health = share;
        }
        let Some(Motion::Heli(heli)) = reading.motion else { return };
        let Some([x, y, z, w]) = heli.rotation else { return };
        self.rpm = heli.rotor;
        // The rows of the rotation matrix the exe builds, in its order: the forward axis (`a`, `b` up, `c`) ...
        let s = 2.0 / (z * z + w * w + x * x + y * y);
        let (ws, zs) = (w * s, z * s);
        let a = w * ws + z * zs - 1.0;
        let b = y * zs - x * ws;
        let c = y * ws + x * zs;
        self.pitch = tilt(b, b * b + a * a + c * c);
        // ... and the side axis (`a`, `b`, `c` up).
        let a = x * s * x + w * ws - 1.0;
        let b = z * s * x - y * ws;
        let c = y * s * x + z * ws;
        self.roll = tilt(c, b * b + c * c + a * a);
        self.climb = heli.climb * 0.5 + 0.5;
        let share = if heli.top_speed > 0.0 { within(heli.forward / heli.top_speed, -1.0, 1.0) } else { 0.0 };
        self.speed = share * 0.5 + 0.5;
        enter_water(&mut self.submerged, heli.submerged, sounds);
        if self.state != heli.state {
            if heli.state == 0 {
                sounds.push(EngineSound::Stop(ACTION_HELI_RUNNING));
            } else if self.state == 0 {
                sounds.push(EngineSound::Start(ACTION_HELI_RUNNING));
            }
        }
        self.state = heli.state;
    }

    /// Slot `+0x4`, `FUN_00604310`: the rotor nearly still.
    pub fn may_stop(&self) -> bool {
        STOP_SPEED > self.rpm
    }

    /// Slot `+0x8`, `FUN_00604330`: in the water with the helicopter off.
    pub fn stalled(&self) -> bool {
        self.submerged > 0.0 && self.state == 0
    }

    /// Slot `+0x14`, `FUN_005FC480`: the twelve of `FUN_005FB570`, then the helicopter's three.
    pub fn params(&self) -> [(u32, f32); 15] {
        let base = twelve([self.rpm, 0.0, self.speed, 0.0, 0.0, 0.0, self.occupied, 0.0, self.health, 0.0, self.submerged, 0.0]);
        let own = [(PARAM_HELI_PITCH, self.pitch), (PARAM_HELI_ROLL, self.roll), (PARAM_HELI_CLIMB, self.climb)];
        std::array::from_fn(|i| if i < 12 { base[i] } else { own[i - 12] })
    }
}

/// The boat's engine (vtable `0xBBB93C`, 0x68 bytes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoatEngine {
    /// `+0x04`: a share of the record's highest.
    pub rpm: f32,
    /// `+0x08`, `+0x0C`: shares of the top speed.
    pub speed: f32,
    pub side_speed: f32,
    /// `+0x10`.
    pub load: f32,
    /// `+0x14`, `+0x18`, `+0x1C`: each 0 or 1.
    pub reverse: f32,
    pub braking: f32,
    pub occupied: f32,
    /// `+0x24`: the share of its health the vehicle has left.
    pub health: f32,
    /// `+0x34`.
    pub gears: GearState,
}

impl Default for BoatEngine {
    fn default() -> Self {
        BoatEngine { rpm: 0.0, speed: 0.0, side_speed: 0.0, load: 0.0, reverse: 0.0, braking: 0.0, occupied: 0.0, health: 1.0, gears: GearState::default() }
    }
}

impl BoatEngine {
    /// Slot `+0xC`, `FUN_005FB9D0`. The rpm and the load stand still unless the local player drives.
    pub fn update(&mut self, record: &EngineRecord, dt: f32, reading: Reading, rng: &mut Lcg, sounds: &mut Vec<EngineSound>) {
        self.occupied = if reading.occupied { 1.0 } else { 0.0 };
        if let Some(share) = reading.health {
            self.health = share;
        }
        let Some(Motion::Boat(BoatMotion { throttle, brake, forward, side })) = reading.motion else { return };
        let ahead = if 0.0 > forward { -forward } else { forward };
        let across = if 0.0 > side { -side } else { side };
        self.speed = ahead / record.top_speed();
        self.side_speed = across / record.top_speed();
        self.reverse = if 0.0 > forward { 1.0 } else { 0.0 };
        self.braking = if forward > 0.0 && brake > 0.0 { 1.0 } else { 0.0 };
        if reading.occupied {
            self.gears.voiced = self.reverse == 0.0;
            self.gears.step(record, dt, Going { forward: ahead, side: across, throttle, held: 0.0 > forward }, rng, sounds);
            self.load = self.gears.load;
            self.rpm = self.gears.rpm / record.max_rpm;
        }
    }

    /// Slot `+0x4`, `FUN_006041B0`.
    pub fn may_stop(&self) -> bool {
        STOP_SPEED > self.speed
    }

    /// Slot `+0x14`, `FUN_005FB570`: the twelve parameters, in its order. The boat's model writes none of the 0.0 ones.
    pub fn params(&self) -> [(u32, f32); 12] {
        [
            (0x8834_A6B4, self.rpm),
            (0xE092_4DF9, self.load),
            (0x15BA_509E, self.speed),
            (0x79A9_E4CC, self.side_speed),
            (0xA09A_4DFD, self.reverse),
            (0xA922_B8EE, self.braking),
            (0x7CDA_ED86, self.occupied),
            (0xB2BA_FFF9, 0.0),
            (0xF443_4ADE, self.health),
            (0xB003_734C, 0.0),
            (0x4DFA_B0F8, 0.0),
            (0xDD03_B572, 0.0),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mercs2_formats::vehicle_engines::Gear;

    fn words(line: &str) -> Vec<u32> {
        line.split_whitespace().map(|w| u32::from_str_radix(w, 16).expect("a hex word")).collect()
    }

    /// The record of 0x61 words the gate gave the exe.
    fn record(w: &[u32]) -> EngineRecord {
        let f = |i: usize| f32::from_bits(w[i]);
        let gear = |i: usize| Gear {
            down_exit_rpm: f(3 + i),
            down_entry_rpm: f(9 + i),
            up_entry_rpm: f(15 + i),
            up_exit_rpm: f(21 + i),
            min_velocity: f(27 + i),
            max_velocity: f(33 + i),
            min_delay: f(39 + i),
            max_delay: f(45 + i),
            on_rate: f(51 + i),
            off_rate: f(57 + i),
            brake_rate: f(63 + i),
            shift_rate: f(69 + i),
            inertia: f(75 + i),
            inertia_time: f(81 + i),
            inertia_power: f(87 + i),
        };
        EngineRecord {
            sound_set: w[0],
            max_rpm: f(2),
            gears: (0..w[1] as usize).map(gear).collect(),
            blend_half_point: f(0x5D),
            side_blend_half_point: f(0x5E),
            load_transition_time: f(0x5F),
            min_compress: f(0x60),
        }
    }

    /// `FUN_00604F40` run step by step on the executable's bytes (notes `audio_runtime/gates/engine_gears.py`): every
    /// word of the state, the random state and every message after each step, over three shipped records.
    #[test]
    fn the_gear_step_is_the_exes() {
        let mut steps = 0;
        let (mut ups, mut downs) = (0, 0);
        let (mut rec, mut state, mut rng) = (None, GearState::default(), Lcg::new(0));
        for line in include_str!("gate_data/engine_gears.tsv").lines() {
            match line.split_once(' ').expect("a kind and its words") {
                ("record", rest) => {
                    rec = Some(record(&words(rest)));
                    (state, rng) = (GearState { voiced: true, ..GearState::default() }, Lcg::new(0x1234_5678));
                }
                ("step", rest) => {
                    let (given, want) = rest.split_once('|').expect("what went in and what came out");
                    let (given, want) = (words(given), words(want));
                    let f = |i: usize| f32::from_bits(given[i]);
                    let going = Going { forward: f(1), side: f(2), throttle: f(3), held: given[4] != 0 };
                    let mut sounds = Vec::new();
                    let before = state.gear;
                    state.step(rec.as_ref().expect("a record first"), f(0), going, &mut rng, &mut sounds);
                    ups += usize::from(state.gear > before);
                    downs += usize::from(state.gear < before);
                    let s = state;
                    let bits = [s.delay, s.left, s.entry_rpm, s.throttle, s.fast_rpm, s.age, s.slow_rpm, s.load].map(f32::to_bits);
                    let mut got = vec![s.rpm.to_bits(), s.gear as u32, u32::from(s.shifting), s.target as u32];
                    got.extend(bits);
                    got.push(rng.state);
                    for sound in &sounds {
                        got.extend(match *sound {
                            EngineSound::Start(action) => [0, action],
                            EngineSound::Stop(action) => [1, action],
                            EngineSound::StartWith { .. } => unreachable!("the step gives no value with a start"),
                        });
                    }
                    assert_eq!(got, want, "step {steps}: {line}");
                    steps += 1;
                }
                other => unreachable!("{other:?}"),
            }
        }
        assert_eq!(steps, 1200);
        assert!(ups > 0 && downs > 0, "the gate changes gear both ways: {ups} up, {downs} down");
    }

    /// A message's five words: order, parameter, value, action, third key.
    fn message(sound: &EngineSound) -> [u32; 5] {
        let none = (-1.0f32).to_bits();
        match *sound {
            EngineSound::Start(action) => [0, 0, none, action, NO_PARAM],
            EngineSound::Stop(action) => [1, 0, none, action, NO_PARAM],
            EngineSound::StartWith { action, key, param, value } => [0, param, value.to_bits(), action, key],
        }
    }

    /// `FUN_005FBBB0` run update by update on the executable's bytes, on a car of the mid-mission capture (notes
    /// `audio_runtime/gates/engine_gears.py car`): every word of the model, the slots that let it stop, the random state and
    /// every message, over three shipped records and 2, 4 and 7 wheels; then what it stops, its parameters, and every
    /// surface `FUN_005FB6D0` knows.
    #[test]
    fn the_car_is_the_exes() {
        let (mut updates, mut surfaces, mut heard) = (0, 0, std::collections::BTreeSet::new());
        let (mut rec, mut car, mut rng) = (None, CarEngine::default(), Lcg::new(0));
        for line in include_str!("gate_data/engine_car.tsv").lines() {
            if let Some(rest) = line.strip_prefix("record ") {
                rec = Some(record(&words(rest)));
                (car, rng) = (CarEngine::default(), Lcg::new(0x1234_5678));
                continue;
            }
            let (given, want) = line.split_once('|').expect("what went in and what came out");
            let (kind, given) = given.split_once(' ').expect("a kind");
            let (given, want) = (words(given), words(want));
            match kind {
                "car" => {
                    let f = |i: usize| f32::from_bits(given[i]);
                    let mut springs = [(0.0, 0.0); WHEELS];
                    for (i, s) in springs.iter_mut().enumerate().take(given[11] as usize) {
                        *s = (f(12 + 2 * i), f(13 + 2 * i));
                    }
                    let motion = CarMotion {
                        throttle: f(4),
                        brake: f(5),
                        handbrake: f(6),
                        forward: f(7),
                        side: f(8),
                        surface: given[9],
                        submerged: f(10),
                        springs,
                        wheels: given[11] as usize,
                    };
                    let reading = Reading { occupied: given[1] != 0, health: Some(f(2) / f(3)), motion: Some(Motion::Car(motion)) };
                    let mut sounds = Vec::new();
                    car.update(rec.as_ref().expect("a record first"), f(0), reading, &mut rng, &mut sounds);
                    let (c, g) = (car, car.gears);
                    let mut got = [c.rpm, c.speed, c.side_speed, c.load, c.reverse, c.braking, c.occupied, c.surface, c.health, c.gear, c.submerged, 0.0].map(f32::to_bits).to_vec();
                    got.extend(c.springs.iter().chain(&c.changes).chain([&c.airborne, &g.rpm]).map(|x| x.to_bits()));
                    got.extend([g.gear as u32, u32::from(g.shifting), g.target as u32]);
                    got.extend([g.delay, g.left, g.entry_rpm, g.throttle, g.fast_rpm, g.age, g.slow_rpm, g.load].map(f32::to_bits));
                    got.extend([u32::from(g.voiced), c.spin.to_bits(), u32::from(c.may_stop()), u32::from(c.stalled()), rng.state]);
                    got.extend(sounds.iter().flat_map(message));
                    assert_eq!(got, want, "update {updates}: {line}");
                    heard.extend(sounds.iter().map(|s| (message(s)[0], message(s)[3])));
                    updates += 1;
                }
                "stop" => assert_eq!(EngineModel::Car(car).stopped().iter().flat_map(message).collect::<Vec<_>>(), want),
                "params" => assert_eq!(car.params().iter().flat_map(|&(p, v)| [p, v.to_bits()]).collect::<Vec<_>>(), want),
                "surface" => {
                    assert_eq!(surface_level(given[0]).to_bits(), want[0], "{line}");
                    surfaces += 1;
                }
                other => unreachable!("{other:?}"),
            }
        }
        assert_eq!((updates, surfaces), (1200, 44));
        assert_eq!(heard.len(), 12, "every message the car has: {heard:08X?}");
    }

    /// The Speed Boat in the new-game capture (model `0x1F480620`): the one step that gave its rpm, with the engine's own
    /// rpm at rest. The speeds are the floats whose shares of 33 are the capture's.
    #[test]
    fn the_speed_boat_is_the_captures() {
        let gear = Gear { up_exit_rpm: 10000.0, max_velocity: 33.0, off_rate: 1000.0, inertia: 0.8, inertia_time: 5.0, ..Gear::default() };
        let record = EngineRecord { sound_set: 0xF25B_4DE1, max_rpm: 10000.0, gears: vec![gear], blend_half_point: 1.0, side_blend_half_point: 8.0, load_transition_time: 0.25, min_compress: 0.2 };
        let (speed, side) = (0x38C8_1CF4u32, 0x3851_1C95u32);
        let near = |share: u32| {
            let at = (f32::from_bits(share) * 33.0).to_bits();
            (at - 4..at + 4).map(f32::from_bits).filter(move |x| (x / 33.0).to_bits() == share)
        };
        let mut got = Vec::new();
        for (forward, side) in near(speed).flat_map(|f| near(side).map(move |s| (f, s))) {
            let mut boat = BoatEngine::default();
            let reading = Reading { occupied: true, health: Some(1.0), motion: Some(Motion::Boat(BoatMotion { forward, side, ..BoatMotion::default() })) };
            boat.update(&record, 1.0 / 60.0, reading, &mut Lcg::new(1), &mut Vec::new());
            assert!(boat.may_stop());
            got.push((boat.gears.rpm.to_bits(), boat.params().map(|(_, v)| v.to_bits())));
        }
        let want = [0x38C7_7C25, 0, speed, side, 0, 0, 0x3F80_0000, 0, 0x3F80_0000, 0, 0, 0];
        assert!(got.contains(&(0x3F73_830B, want)), "{got:08X?}");
    }
}
