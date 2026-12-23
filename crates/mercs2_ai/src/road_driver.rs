//! The road driver: the record an AI driver follows a road with, and the speed it asks for from one think to the next.
//!
//! The record is refreshed by `0x554240` (`eax` = record, `edi` = agent), which the handlers of the actions
//! "CarDriveRoads" (`0x545D10`, call `0x545DD4`) and, through the shared step `0x552B30`, "TankDriveRoads" (`0x550DA0`)
//! run on. It is not [`crate`]'s road path (`road_graph`), nor the population's ambient spawner (`0x503020`): it is the
//! state of one driver on one road. [`RoadDriver::drive`] (`0x552B30`) answers the speed to hold: a speed, or one of
//! the [`speed`] codes, with the [`Reason`] it was lowered for.
//!
//! What the functions ask of the rest of the game is [`RoadWorld`].

use mercs2_core::d3dx::{matrix_multiply, matrix_rotation_quaternion, quaternion_normalize};
use mercs2_core::random::Lcg;

/// The values [`RoadDriver::drive`] answers in place of a speed.
pub mod speed {
    /// `0xBEACBC`: nearer the vehicle ahead than twice the closing speed and 8 m.
    pub const AHEAD_CLOSING: f32 = -101.0;
    /// `0xBEACB8`: nearer the vehicle ahead than 8 m.
    pub const AHEAD_NEAR: f32 = -102.0;
    /// `0xBEAE90`: held at a junction of kind 2.
    pub const JUNCTION_HELD: f32 = -103.0;
    /// `0xBEAE88`: a junction of kind 3 or 4 does not let the vehicle through.
    pub const SIGNAL_STOP: f32 = -104.0;
    /// `0xBEB664`: something stands in the box before (or behind) the vehicle.
    pub const BLOCKED: f32 = -105.0;
    /// `0xBEB660`: the far end of the road has no way on.
    pub const NO_WAY: f32 = -106.0;
    /// `0xBEAAF4`: flags bits 4 and 5.
    pub const FLAGGED_BACK: f32 = -1000.0;
    /// `0xD2D820`: flags bit 4 without bit 5.
    pub const FLAGGED_ON: f32 = 500.0;
}

/// The bits of [`RoadDriver::flags`] (`+0x1B8`) these functions read or write.
pub mod flag {
    /// Bit 2: the road ahead ends in a junction the driver heeds (`0x552900`).
    pub const JUNCTION: u8 = 0x04;
    /// Bit 4: [`super::RoadDriver::drive`] answers a fixed value.
    pub const FIXED: u8 = 0x10;
    /// Bit 5: the fixed value is [`super::speed::FLAGGED_BACK`].
    pub const FIXED_BACK: u8 = 0x20;
    /// Bit 6: the last probe found the way blocked.
    pub const BLOCKED: u8 = 0x40;
}

/// Why [`RoadDriver::drive`] answers what it answers: the word it writes through its last argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// 0: nothing lowered it.
    None = 0,
    /// 1: no way on at the road's end.
    NoWay = 1,
    /// 2: a junction lowered it.
    Junction = 2,
    /// 3: the way is blocked.
    Blocked = 3,
    /// 4: there is a vehicle ahead on the lane.
    Ahead = 4,
}

/// The box `0x552200` hands the query `0x57ADA0`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProbeBox {
    /// The box's frame (`ecx`), a row-major 4×4: the vehicle's, turned about its own Y by the probe's angle.
    pub frame: [f32; 16],
    /// Its least corner (`eax + 0`).
    pub min: [f32; 3],
    /// Its greatest corner (`eax + 0xC`).
    pub max: [f32; 3],
    /// The vehicle asking (the stack argument).
    pub vehicle: u32,
}

/// What `0x552B30` asks `0x551C60` (the population's vehicle-ahead query, `PopMembership::vehicle_ahead`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AheadAsk {
    pub point: [f32; 3],
    pub skip: u32,
    pub lane: i32,
    pub direction: i32,
    pub t: f32,
    pub road: u32,
    /// Always 2: either direction.
    pub mode: i32,
}

/// The vehicle `0x551C60` found: its key and what the query wrote for it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VehicleAhead {
    pub key: u32,
    pub position: [f32; 3],
    pub distance: f32,
    pub speed: f32,
}

/// What the road driver asks of the rest of the game.
pub trait RoadWorld {
    /// The frame time `[0x1175E34]`.
    fn frame_time(&self) -> f32;
    /// The player count `[0x17C0DD0]`.
    fn players(&self) -> i32;
    /// The character of player `i`; 0 when `0x6CDAF0` gives no player, it has not joined (`+0x30` = -1) or has no
    /// character (`+0x20`).
    fn player_character(&self, i: i32) -> u32;
    /// The vehicle `character` is in (`0x648D80` on the map `0xDF9160`); 0 for none.
    fn vehicle_of(&self, character: u32) -> u32;
    /// The position of `key` (`0x665AF0`), `None` when it has no transform.
    fn position(&self, key: u32) -> Option<[f32; 3]>;
    /// `0x502900` (`edx` = road, `xmm0` = t): the driver is at `t` of `road`.
    fn note_road(&mut self, road: u32, t: f32);
    /// `0x57ADA0`: what stands in the box; 0 for nothing.
    fn box_query(&mut self, probe: &ProbeBox) -> u32;
    /// `0x551C60`: the vehicle ahead on the lane.
    fn vehicle_ahead(&mut self, ask: &AheadAsk) -> Option<VehicleAhead>;
    /// `0x6CD880` of the vehicle ahead.
    fn vehicle_test_6cd880(&mut self, vehicle: u32) -> bool;
    /// The row of `signal` in the pool `0x17BFD88` (`0x5857E0`); 0 for none.
    fn signal_row(&mut self, signal: u32) -> u32;
    /// `0x672140` on a signal's row: whether `vehicle` may pass, asked with the driver's words `+8` and `+0x34`.
    fn signal_allows(&mut self, row: u32, road: u32, way: u32, vehicle: u32) -> bool;
    /// The row of `node` in the pool `0x17BFE28` (`0x5857E0`); 0 for none.
    fn node_row(&mut self, node: u32) -> u32;
    /// `0x4DE0A0` on a node's row with the driver's word `+0x34`; -1: no way on.
    fn way_on(&mut self, row: u32, way: u32) -> i32;
}

/// The road driver's record, the fields these functions read and write, each with its offset.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RoadDriver {
    /// `+0x04`: the vehicle's key.
    pub vehicle: u32,
    /// `+0x08`: the road.
    pub road: u32,
    /// `+0x0C`: the lane.
    pub lane: i32,
    /// `+0x10`: the direction along the road; negative runs from its far end.
    pub direction: i32,
    /// `+0x18`: how far along the road, 0 to 1.
    pub t: f32,
    /// `+0x1C`: the signed speed forward.
    pub speed: f32,
    /// `+0x20`: one over the road's length.
    pub inverse_length: f32,
    /// `+0x30`: the node at the road's end.
    pub end_node: u32,
    /// `+0x34`: the word `0x4DE0A0` and `0x672140` are asked with.
    pub way: u32,
    /// `+0x3C`: the vehicle's position.
    pub position: [f32; 3],
    /// `+0x4C`: its rotation.
    pub rotation: [f32; 4],
    /// `+0x7C`: the `t` the driver steers for.
    pub target_t: f32,
    /// `+0xA0`: the position the sensing uses.
    pub point: [f32; 3],
    /// `+0xAC`: the vehicle's forward.
    pub forward: [f32; 3],
    /// `+0x124`: from the vehicle to the road point ahead of it.
    pub to_ahead: [f32; 3],
    /// `+0x130`: from the vehicle to the road point behind it.
    pub to_behind: [f32; 3],
    /// `+0x1B8`: the bits of [`flag`].
    pub flags: u8,
    /// `+0x1B9`: bit 0, set when the vehicle ahead stands and passes `0x6CD880`.
    pub flags2: u8,
    /// `+0x1C4`: the key of the signal in the pool `0x17BFD88`.
    pub signal: u32,
    /// `+0x1DC`: the kind of junction at the road's end.
    pub junction_kind: i32,
    /// `+0x1E4`: the state of a junction of kind 2.
    pub junction_state: i32,
    /// `+0x2EC`: what the last probe found; 0x104 for a player.
    pub blocker: u32,
    /// `+0x2F0`: the time left before the next probe.
    pub probe_timer: f32,
    /// `+0x2F4`: how long the way has been blocked.
    pub blocked_time: f32,
}

impl RoadDriver {
    /// `0x5515F0` (`ecx` = record, stack `distance`; `ret 4`): whether the point steered for is within `distance`
    /// metres of the road's end in the direction of travel. A share of the road above `[0xBB3E44]` = 0.9 counts as 0.75.
    pub fn near_end(&self, distance: f32) -> bool {
        let mut share = self.inverse_length * distance;
        if share > 0.9 {
            share = 0.75;
        }
        if self.direction < 0 {
            share > self.target_t
        } else {
            self.target_t > 1.0 - share
        }
    }

    /// `0x552040` (stack record; `ret 4`): whether a player on foot, or in another vehicle, is in the way: within 2 m of
    /// the vehicle, or within `[0xDFDB60]` = 6 m and ahead (the direction to the player dotted with forward above 0.9, or
    /// above 0.8 within 7 m).
    pub fn player_in_way(&self, world: &dyn RoadWorld) -> bool {
        for i in 0..world.players() {
            let character = world.player_character(i);
            if character == 0 || world.vehicle_of(character) == self.vehicle {
                continue;
            }
            let Some(p) = world.position(character) else { continue };
            let (x, y, z) = (p[0] - self.point[0], p[1] - self.point[1], p[2] - self.point[2]);
            let root = f64::from((z * z + y * y) + x * x).sqrt();
            if root < 2.0 {
                return true;
            }
            let distance = root as f32;
            if distance < 6.0 {
                let inverse = 1.0 / distance;
                let dot = (self.forward[2] * (z * inverse) + self.forward[1] * (y * inverse)) + self.forward[0] * (x * inverse);
                if dot > 0.9 || (distance < 7.0 && dot > 0.8) {
                    return true;
                }
            }
        }
        false
    }

    /// The vehicle's frame as `0x8247D0` builds it from the position and rotation at `+0x3C`.
    fn frame(&self) -> [f32; 16] {
        let r = matrix_rotation_quaternion(quaternion_normalize(self.rotation));
        let p = self.position;
        [
            r[0][0], r[0][1], r[0][2], 0.0, //
            r[1][0], r[1][1], r[1][2], 0.0, //
            r[2][0], r[2][1], r[2][2], 0.0, //
            p[0], p[1], p[2], 1.0,
        ]
    }

    /// The box `0x552200` asks about, turned by `angle` about the vehicle's Y: 0.6 up and 2 m forward with 3 m of depth
    /// ahead of it when the road leads forward of the vehicle, the same backwards when not.
    fn probe_box(&self, angle: f32) -> ProbeBox {
        let along = if self.direction < 0 { self.to_behind } else { self.to_ahead };
        let dot = (along[2] * self.forward[2] + along[1] * self.forward[1]) + along[0] * self.forward[0];
        let ahead = dot > 0.1;
        let pose = self.frame();
        let (s, c) = (f64::from(angle).sin() as f32, f64::from(angle).cos() as f32);
        let rotation = [c, 0.0, -s, 0.0, 0.0, 1.0, 0.0, 0.0, s, 0.0, c, 0.0, 0.0, 0.0, 0.0, 1.0];
        let identity = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];
        let mut frame = matrix_multiply(&matrix_multiply(&identity, &rotation), &pose);
        let reach: f32 = if ahead { 2.0 } else { -2.0 };
        for axis in 0..3 {
            frame[12 + axis] += pose[4 + axis] * 0.6 + pose[8 + axis] * reach;
        }
        let (min, max) = if ahead { ([-0.3, 0.0, 0.0], [0.3, 1.0, 3.0]) } else { ([-0.3, 0.0, -3.0], [0.3, 1.0, 0.0]) };
        ProbeBox { frame, min, max, vehicle: self.vehicle }
    }

    /// `0x552200` (stack record, angle; `ret 8`): whether the way is blocked. It is asked again when the timer at
    /// `+0x2F0` has run out: after a random 0.15 to 0.4 s while `t` is inside the road, 0.15 s at its ends. A player in
    /// the way ([`Self::player_in_way`]) blocks; else what [`RoadWorld::box_query`] finds. The time blocked adds up at
    /// `+0x2F4` and is 0 while the way is free.
    pub fn probe(&mut self, angle: f32, world: &mut dyn RoadWorld, rng: &mut Lcg) -> bool {
        if 0.0 < self.probe_timer || self.probe_timer.is_nan() {
            self.probe_timer -= world.frame_time();
        } else {
            world.note_road(self.road, self.t);
            if self.player_in_way(world) {
                self.flags |= flag::BLOCKED;
                self.blocker = 0x104;
            } else {
                let found = world.box_query(&self.probe_box(angle));
                self.flags = (self.flags & !flag::BLOCKED) | if found != 0 { flag::BLOCKED } else { 0 };
                self.blocker = found;
            }
            self.probe_timer = if 0.0 >= self.t || self.t >= 1.0 { 0.15 } else { rng.next_unit() * 0.25 + 0.15 };
        }
        let blocked = self.flags & flag::BLOCKED != 0;
        self.blocked_time = if blocked { self.blocked_time + world.frame_time() } else { 0.0 };
        blocked
    }

    /// `0x552740` (`eax` = the other's position, `esi` = record, `edi` = speed out, `xmm0` = closing speed; stack
    /// distance, cruise; `ret 8`): the speed behind a vehicle ahead. Answers true, with `speed` set, when the driver
    /// takes that speed as it is: half the cruise speed when the other is not ahead (dot with forward below
    /// `[0xDFDDD8]` = 0.7), [`speed::AHEAD_CLOSING`] nearer than twice the closing speed and 8 m (at most 30 m),
    /// [`speed::AHEAD_NEAR`] nearer than 8 m. Else false; from 8 to 30 m `speed` is the cruise speed scaled by a smooth
    /// step, and beyond it is left as it is.
    pub fn follow(&self, other: [f32; 3], closing: f32, distance: f32, cruise: f32, speed: &mut f32) -> bool {
        let sum = closing * 2.0 + 8.0;
        let limit = if 30.0 > sum { sum } else { 30.0 };
        let (x, y, z) = (other[0] - self.point[0], other[1] - self.point[1], other[2] - self.point[2]);
        let length = f64::from((y * y + z * z) + x * x).sqrt() as f32;
        let (x, y, z) = if length == 0.0 {
            (0.0, 0.0, 0.0)
        } else {
            let inverse = 1.0 / length;
            (x * inverse, y * inverse, z * inverse)
        };
        let dot = (self.forward[1] * y + self.forward[2] * z) + self.forward[0] * x;
        if 0.7 > dot {
            *speed = cruise * 0.5;
        } else if limit > distance {
            *speed = speed::AHEAD_CLOSING;
        } else if 8.0 > distance {
            *speed = speed::AHEAD_NEAR;
        } else {
            if 30.0 > distance {
                let u = (distance - 8.0) * f32::from_bits(0x3D14_F209);
                *speed = (u * -2.0 + 3.0) * u * u * cruise;
            }
            return false;
        }
        true
    }

    /// `0x552900` (`esi` = record; stack speed, cruise; `ret 8`; answers in `xmm0`): the speed held to at the junction
    /// ahead. Without flags bit 2, `speed`. Kind 2: [`speed::JUNCTION_HELD`] in state 2, or in state 1 within 6 m of the
    /// end; in state 1 within 15 m at most 2, within 18 m at most a quarter of the cruise speed, within 20 m half.
    /// Kinds 3 and 4: within 6 m [`speed::SIGNAL_STOP`] unless the signal lets through; within 15 m at most a quarter of
    /// the cruise speed unless it does; else within 18 m at most half.
    pub fn junction_speed(&self, speed: f32, cruise: f32, world: &mut dyn RoadWorld) -> f32 {
        if self.flags & flag::JUNCTION == 0 {
            return speed;
        }
        let at_most = |v: f32| if v > speed { speed } else { v };
        match self.junction_kind {
            2 => {
                let state = self.junction_state;
                if (self.near_end(6.0) && state == 1) || state == 2 {
                    speed::JUNCTION_HELD
                } else if self.near_end(15.0) && state == 1 {
                    if speed > 2.0 {
                        2.0
                    } else {
                        speed
                    }
                } else if self.near_end(18.0) && state == 1 {
                    at_most(cruise * 0.25)
                } else if self.near_end(20.0) && state == 1 {
                    at_most(cruise * 0.5)
                } else {
                    speed
                }
            }
            3 | 4 => {
                let row = world.signal_row(self.signal);
                if self.near_end(6.0) && !world.signal_allows(row, self.road, self.way, self.vehicle) {
                    speed::SIGNAL_STOP
                } else if self.near_end(15.0) {
                    if world.signal_allows(row, self.road, self.way, self.vehicle) {
                        speed
                    } else {
                        at_most(cruise * 0.25)
                    }
                } else if self.near_end(18.0) {
                    at_most(cruise * 0.5)
                } else {
                    speed
                }
            }
            _ => speed,
        }
    }

    /// `0x552B30` (stack record, cruise, angle, reason out; `ret 0x10`; answers in `xmm0`): one step of road driving,
    /// the speed to hold. With flags bit 4, a fixed value. A blocked way ([`Self::probe`]) gives [`speed::BLOCKED`].
    /// A vehicle ahead on the lane that is no faster than the cruise speed is followed ([`Self::follow`]), and marks
    /// flags2 bit 0 when it stands (slower than 2) and passes `0x6CD880`. Within 10 m of an end with no way on,
    /// [`speed::NO_WAY`]. What is left goes through [`Self::junction_speed`].
    pub fn drive(&mut self, cruise: f32, angle: f32, world: &mut dyn RoadWorld, rng: &mut Lcg) -> (f32, Reason) {
        self.flags2 &= !1;
        if self.flags & flag::FIXED != 0 {
            let value = if self.flags & flag::FIXED_BACK != 0 { speed::FLAGGED_BACK } else { speed::FLAGGED_ON };
            return (value, Reason::None);
        }
        if self.probe(angle, world, rng) {
            return (speed::BLOCKED, Reason::Blocked);
        }
        let ask = AheadAsk { point: self.point, skip: self.vehicle, lane: self.lane, direction: self.direction, t: self.t, road: self.road, mode: 2 };
        let mut held = cruise;
        let mut reason = Reason::None;
        if let Some(ahead) = world.vehicle_ahead(&ask) {
            reason = Reason::Ahead;
            if cruise >= ahead.speed && self.follow(ahead.position, self.speed - ahead.speed, ahead.distance, cruise, &mut held) {
                if 2.0 > ahead.speed && world.vehicle_test_6cd880(ahead.key) {
                    self.flags2 |= 1;
                }
                return (held, reason);
            }
        }
        if self.near_end(10.0) {
            let row = world.node_row(self.end_node);
            if row != 0 && world.way_on(row, self.way) == -1 {
                return (speed::NO_WAY, Reason::NoWay);
            }
        }
        let answer = self.junction_speed(held, cruise, world);
        if held > answer {
            reason = Reason::Junction;
        }
        (answer, reason)
    }
}
