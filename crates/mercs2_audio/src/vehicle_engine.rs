//! What an engine does between its start and its stop: rpm, gear and load from the vehicle's speed and throttle, as the
//! parameters its cues' curves read.
//!
//! The exe has a model per actor class (`FUN_006044F0`). Ported: the boat's (class 10, vtable `0xBBB93C`), with the gear
//! and rpm step the car's uses too (`FUN_00604F40`), which the gate `the_gear_step_is_the_exes` holds against the
//! executable's own bytes. The car's (class 2), the tank's (3) and the helicopter's (4) are not.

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

/// An action the model starts or stops on its vehicle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineSound {
    Start(u32),
    Stop(u32),
}

/// How the vehicle moves, as one step reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Going {
    /// The speeds along and across it, without a sign.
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
    /// Slots `+0x34`, `+0x38`: the body's speed along its forward and its side.
    pub forward: f32,
    pub side: f32,
}

/// What one update of the model reads.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    /// The local player drives it.
    pub occupied: bool,
    /// `[cur] / [max]` of its RuntimeHealth row, when it has one.
    pub health: Option<f32>,
    /// `None` without a boat's actor.
    pub motion: Option<BoatMotion>,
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
        let Some(BoatMotion { throttle, brake, forward, side }) = reading.motion else { return };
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
            let reading = Reading { occupied: true, health: Some(1.0), motion: Some(BoatMotion { forward, side, ..BoatMotion::default() }) };
            boat.update(&record, 1.0 / 60.0, reading, &mut Lcg::new(1), &mut Vec::new());
            assert!(boat.may_stop());
            got.push((boat.gears.rpm.to_bits(), boat.params().map(|(_, v)| v.to_bits())));
        }
        let want = [0x38C7_7C25, 0, speed, side, 0, 0, 0x3F80_0000, 0, 0x3F80_0000, 0, 0, 0];
        assert!(got.contains(&(0x3F73_830B, want)), "{got:08X?}");
    }
}
