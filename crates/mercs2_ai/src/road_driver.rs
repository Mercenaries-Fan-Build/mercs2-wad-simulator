//! The road driver: the record an AI driver follows a road with, and the speed it asks for from one think to the next.
//!
//! The record is refreshed by `0x554240` (`eax` = record, `edi` = agent), which the handlers of the actions
//! "CarDriveRoads" (`0x545D10`, call `0x545DD4`) and, through the shared step `0x552B30`, "TankDriveRoads" (`0x550DA0`)
//! run on. It is not [`crate`]'s road path (`road_graph`), nor the population's ambient spawner (`0x503020`): it is the
//! state of one driver on one road. [`RoadDriver::drive`] (`0x552B30`) answers the speed to hold: a speed, or one of
//! the [`speed`] codes, with the [`Reason`] it was lowered for.
//!
//! What the functions ask of the rest of the game is [`RoadWorld`].

use mercs2_core::d3dx::{matrix_multiply, matrix_rotation_quaternion, neg_zero_minus, normalize, quaternion_normalize, rotate_by};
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
    /// `0x504680`: the vehicle filed on its road.
    fn join_road(&mut self, join: &RoadJoin);
    /// The four words of `owner`'s row in the pool `0x17BFAB8` (`0x5857E0`): the next direction, word, road and lane.
    fn store_next(&mut self, owner: u32, next: [u32; 4]);
    /// The length of the road path at `path` (its `+0x38`).
    fn path_length(&self, path: u32) -> f32;
    /// `0x461470` then `0x41BED0` (the population's `PathSpline` locate and evaluate): the point and the direction at
    /// `t` of the path, in the road's own space.
    fn path_at(&mut self, path: u32, t: f32) -> ([f32; 3], [f32; 3]);
    /// `0x5518C0` (the population's `members_near`): how many members of `road`'s `lane` (`forward`: the driver's lane
    /// number is above 0) are within 15 m of `point` (the last argument, 8).
    fn members_near(&mut self, point: [f32; 3], lane: i32, forward: bool, road: u32) -> u32;
}

/// The membership `0x553390` files: the arguments of `0x504680`, the population's "add a road member"
/// (`mercs2_population`'s `Membership::Riding`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoadJoin {
    /// `eax`: the vehicle.
    pub vehicle: u32,
    pub road: u32,
    pub lane: i32,
    /// The lane it is leaving for (`+0x33C`).
    pub to_lane: i32,
    pub t: f32,
    /// How far across the road (`+0x340`).
    pub side: f32,
    /// `edi`.
    pub direction: i32,
}

/// `mulss` by the -1.0 at `0xDFDB5C` (`0x553F34`): a NaN keeps its sign, where the compiler turns `x * -1.0` into a
/// negation.
fn times_minus_one(x: f32) -> f32 {
    if x.is_nan() {
        x
    } else {
        -x
    }
}

/// The five values of the table `0xD17BE4`, one of which `0x554650` draws into `+0x334`.
const TABLE_D17BE4: [f32; 5] = [0.13, 0.14, 0.15, 0.16, 0.17];

/// The road driver's record, the fields these functions read and write, each with its offset.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RoadDriver {
    /// `+0x00`: the driver's own key.
    pub owner: u32,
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
    /// `+0x48`: the pose's stamp.
    pub stamp: u32,
    /// `+0x4C`: its rotation.
    pub rotation: [f32; 4],
    /// `+0x5C`: the road's position.
    pub road_position: [f32; 3],
    /// `+0x6C`: the road's rotation.
    pub road_rotation: [f32; 4],
    /// `+0x7C`: the `t` the driver steers for.
    pub target_t: f32,
    /// `+0x80`: the road's path; 0 for none.
    pub path: u32,
    /// `+0x84`: cleared by [`Self::reset`].
    pub word_84: u32,
    /// `+0x88`: the velocity.
    pub velocity: [f32; 3],
    /// `+0x94`: the velocity's direction, the forward when it hardly moves.
    pub heading: [f32; 3],
    /// `+0xA0`: the position the sensing uses.
    pub point: [f32; 3],
    /// `+0xAC`: the vehicle's forward.
    pub forward: [f32; 3],
    /// `+0xB8`: the vehicle's +X axis.
    pub side: [f32; 3],
    /// `+0xC4`: the middle of the lane, abreast of the road point the driver heads for.
    pub lane_point: [f32; 3],
    /// `+0xD0`: from the vehicle to it.
    pub to_lane_point: [f32; 3],
    /// `+0xDC`: the step along the path, in metres.
    pub step: f32,
    /// `+0xE0`, `+0xE4`: the `t` one step ahead and one step behind.
    pub t_ahead: f32,
    pub t_behind: f32,
    /// `+0xE8`, `+0xF4`: the path's points there, in the road's space.
    pub path_ahead: [f32; 3],
    pub path_behind: [f32; 3],
    /// `+0x100`, `+0x10C`: the same in the world.
    pub road_ahead: [f32; 3],
    pub road_behind: [f32; 3],
    /// `+0x118`: from the point behind to the point ahead.
    pub span: [f32; 3],
    /// `+0x124`: from the vehicle to the road point ahead of it.
    pub to_ahead: [f32; 3],
    /// `+0x130`: from the vehicle to the road point behind it.
    pub to_behind: [f32; 3],
    /// `+0x13C`, `+0x148`: the road's direction ahead and behind.
    pub tangent_ahead: [f32; 3],
    pub tangent_behind: [f32; 3],
    /// `+0x154`: the `t` the membership is filed with.
    pub member_t: f32,
    /// `+0x158`, `+0x15C`, `+0x16C`: the lane, road and direction the membership is filed with.
    pub member_lane: i32,
    pub member_road: u32,
    pub member_direction: i32,
    /// `+0x160`, `+0x164`, `+0x168`, `+0x170`: the road to go on to (0: none), a word filed with it, its lane and
    /// its direction.
    pub next_road: u32,
    pub next_word: u32,
    pub next_lane: i32,
    pub next_direction: i32,
    /// `+0x174`: which of four lanes there are.
    pub lane_there: [u8; 4],
    /// `+0x178`, `+0x188`: each lane's least and greatest distance across the road.
    pub lane_min: [f32; 4],
    pub lane_max: [f32; 4],
    /// `+0x198`: a word per lane; a neighbouring lane may be changed to when its word equals the driver's lane's.
    pub lane_group: [u32; 4],
    /// `+0x1B8`: the bits of [`flag`].
    pub flags: u8,
    /// `+0x1B9`: bit 0, set when the vehicle ahead stands and passes `0x6CD880`.
    pub flags2: u8,
    /// `+0x1BA`, `+0x1BC`: cleared by [`Self::reset`].
    pub byte_1ba: u8,
    pub byte_1bc: u8,
    /// `+0x1BB`: where the vehicle is across the road: 1 in its lane, 2 at an end of the road, 3 on the other side,
    /// 4 short of the lane, 5 past it.
    pub across: u8,
    /// `+0x1C0`: cleared by [`Self::reset`].
    pub word_1c0: u32,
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
    /// `+0x32C`: a draw of 0 to 99.
    pub draw_100: u32,
    /// `+0x330`: cleared by [`Self::reset`].
    pub word_330: u32,
    /// `+0x334`: one of five values drawn by [`Self::reset`].
    pub draw_table: f32,
    /// `+0x338`: a draw from 1.125 down to -1.125.
    pub draw_338: f32,
    /// `+0x33C`: the lane the vehicle is in.
    pub lane_at: i32,
    /// `+0x340`: how far across the road it is, in the direction of travel.
    pub across_distance: f32,
}

impl RoadDriver {
    /// `0x554650` (`ecx` = record; answers it): a new record. Flags keep bits 3 and 6 only; the timers and counts are
    /// cleared; three draws.
    pub fn reset(&mut self, rng: &mut Lcg) {
        self.flags &= 0xC8;
        self.probe_timer = 0.0;
        self.blocked_time = 0.0;
        self.word_1c0 = 0;
        self.path = 0;
        self.word_84 = 0;
        self.draw_table = TABLE_D17BE4[(rng.next_draw() % 5) as usize];
        self.draw_338 = (0.5 - rng.next_unit()) * 2.25;
        let draw = rng.next_draw() % 100;
        self.flags &= 0x7F;
        self.draw_100 = draw;
        self.word_330 = 0;
        self.byte_1ba = 0;
        self.byte_1bc = 0;
    }

    /// `0x553420` (stack record; `ret 4`) after its read of the vehicle's transform (`0x665AF0`): the pose taken, the
    /// stamp past both the old one and the transform's, and from the rotation the forward and +X axes.
    pub fn take_pose(&mut self, position: [f32; 3], rotation: [f32; 4], stamp: u32) {
        self.position = position;
        self.rotation = rotation;
        self.stamp = self.stamp.max(stamp).wrapping_add(1);
        self.point = position;
        let [x, y, z, w] = rotation;
        let s = 2.0 / (((x * x + y * y) + z * z) + w * w);
        let (xs, ys, zs, ws) = (x * s, y * s, z * s, w * s);
        self.forward = [x * zs + y * ws, y * zs - x * ws, (z * zs + w * ws) - 1.0];
        self.side = [(xs * x + w * ws) - 1.0, ys * x + z * ws, zs * x - y * ws];
    }

    /// `0x5535F0` (`esi` = record, stack agent; `ret 4`) after it has chosen whose velocity to take: the vehicle's
    /// physics object's (`body`, when the vehicle's row in the pool `0x17BF888` has one of type 2), else the agent's
    /// (`+0x37C`). Above 0.0001 m/s the heading is its direction and `+0x1C` the speed, signed by how the heading lies
    /// to the forward; else the heading is the forward and the speed 0.
    pub fn take_velocity(&mut self, body: Option<[f32; 3]>, agent: [f32; 3]) {
        let v = body.unwrap_or(agent);
        self.velocity = v;
        let root = f64::from((v[0] * v[0] + v[1] * v[1]) + v[2] * v[2]).sqrt();
        if root > f64::from(0.0001f32) {
            let inverse = 1.0 / root as f32;
            self.heading = [v[0] * inverse, v[1] * inverse, v[2] * inverse];
            let h = self.heading.map(f64::from);
            let f = self.forward.map(f64::from);
            self.speed = (((h[2] * f[2] + h[1] * f[1]) + h[0] * f[0]) * root) as f32;
        } else {
            self.speed = 0.0;
            self.heading = self.forward;
        }
    }

    /// `0x553830` (`edx` = record): the lane whose stretch across the road holds the distance at `+0x340`, into
    /// `+0x33C`: its number from 0, negated for a negative direction, and negated again for a negative distance.
    /// None holds it: the driver's lane `+0x0C`.
    pub fn find_lane(&mut self) {
        let d = self.across_distance;
        let magnitude = if 0.0 > d { neg_zero_minus(d) } else { d };
        self.lane_at = self.lane;
        for i in 0..4 {
            if self.lane_there[i] != 0 && magnitude > self.lane_min[i] && self.lane_max[i] > magnitude {
                let mut lane = i as i32;
                if self.direction < 0 {
                    lane = -lane;
                }
                if 0.0 > d {
                    lane = -lane;
                }
                self.lane_at = lane;
                return;
            }
        }
    }

    /// `0x553AF0` (stack record; `ret 4`): where the vehicle is across the road. Within 0.0001 of an end of the road:
    /// state 2, no distance, the membership's lane. Else the vehicle's offset from the road point, measured square to
    /// the road's direction (`0x401630`, `0x824EF0`), its lane ([`Self::find_lane`]), and the state at `+0x1BB`.
    pub fn measure_across(&mut self) {
        if 0.0001 > self.t || 0.0001 > 1.0 - self.t {
            self.across = 2;
            self.across_distance = 0.0;
            self.lane_at = self.member_lane;
            return;
        }
        let lane = self.lane.unsigned_abs() as usize;
        let (offset, tangent) = if self.direction < 0 { (self.to_behind, self.tangent_behind) } else { (self.to_ahead, self.tangent_ahead) };
        let across = rotate_by(self.road_rotation, normalize(tangent));
        // `subss` from -0.0 at `0x553B80`: a NaN keeps its sign, which a negation would not.
        let mut d = (offset[2] * neg_zero_minus(across[0]) + offset[1] * 0.0) + across[2] * offset[0];
        // A lane past the four has no stretch.
        let (min, max) = match self.lane_there.get(lane) {
            Some(&there) if there != 0 => (self.lane_min[lane], self.lane_max[lane]),
            _ => (0.0, 0.0),
        };
        self.across_distance = if self.direction < 0 { neg_zero_minus(d) } else { d };
        self.find_lane();
        let other_side = if self.lane < 0 { d > 0.0 } else { 0.0 > d };
        if other_side {
            self.across = 3;
            return;
        }
        if self.lane < 0 {
            d = neg_zero_minus(d);
        }
        self.across = if min > d {
            4
        } else if d > max {
            5
        } else {
            1
        };
    }

    /// `0x553C80` (stack record; `ret 4`): the road around the vehicle. A step of 1.5 m each way along the path gives
    /// `t` ahead and behind (held to 0..1), the path's points and directions there, the points in the world and the
    /// vectors to them from the vehicle; the `t` steered for is the one in the direction of travel. Then
    /// [`Self::measure_across`]. Answers false, and does nothing, without a path.
    pub fn sample_road(&mut self, world: &mut dyn RoadWorld) -> bool {
        if self.path == 0 {
            return false;
        }
        self.step = 1.5;
        let share = 1.5 / world.path_length(self.path);
        // `comiss` both ways: a NaN and -0.0 stay, as `clamp` leaves them.
        self.t_ahead = (self.t + share).clamp(0.0, 1.0);
        self.t_behind = (self.t - share).clamp(0.0, 1.0);
        (self.path_ahead, self.tangent_ahead) = world.path_at(self.path, self.t_ahead);
        (self.path_behind, self.tangent_behind) = world.path_at(self.path, self.t_behind);
        let in_world = |v: [f32; 3]| {
            let turned = rotate_by(self.road_rotation, v);
            std::array::from_fn(|a| self.road_position[a] + turned[a])
        };
        self.road_ahead = in_world(self.path_ahead);
        self.road_behind = in_world(self.path_behind);
        self.span = std::array::from_fn(|a| self.road_ahead[a] - self.road_behind[a]);
        self.to_ahead = std::array::from_fn(|a| self.road_ahead[a] - self.point[a]);
        self.to_behind = std::array::from_fn(|a| self.road_behind[a] - self.point[a]);
        self.target_t = if self.direction < 0 { self.t_behind } else { self.t_ahead };
        self.measure_across();
        true
    }

    /// `0x553EE0` (stack record; `ret 4`): the point of the driver's lane abreast of the road point ahead (behind, for
    /// a negative direction): the middle of the lane's stretch, negated for a negative lane, square to the road's
    /// direction there; and the vector to it from the vehicle.
    pub fn aim_at_lane(&mut self) {
        let lane = self.lane.unsigned_abs() as usize;
        let mut middle = match self.lane_there.get(lane) {
            Some(&there) if there != 0 => (self.lane_max[lane] + self.lane_min[lane]) * 0.5,
            _ => 0.0,
        };
        if self.lane < 0 {
            middle = times_minus_one(middle);
        }
        let (tangent, road) = if self.direction < 0 { (self.tangent_behind, self.road_behind) } else { (self.tangent_ahead, self.road_ahead) };
        let along = rotate_by(self.road_rotation, normalize(tangent));
        // `subss` from -0.0 at `0x553FC1`.
        self.lane_point = [road[0] + neg_zero_minus(along[2]) * middle,road[1] + middle * 0.0, road[2] + along[0] * middle];
        self.to_lane_point = std::array::from_fn(|a| self.lane_point[a] - self.point[a]);
    }

    /// `0x554070` (stack record; `ret 4`): the `t` the membership is filed with: where the vehicle stands between the
    /// road points behind and ahead, by its projection on the line between them, held to 0..1. The path point the exe
    /// then reads there is not kept.
    pub fn place_between(&mut self) {
        let dot = |a: [f32; 3], b: [f32; 3]| (a[2] * b[2] + a[1] * b[1]) + a[0] * b[0];
        let behind = dot(self.to_behind, self.span);
        let share = behind / (behind - dot(self.to_ahead, self.span));
        let t = (1.0 - share) * self.t_behind + self.t_ahead * share;
        self.member_t = t.clamp(0.0, 1.0);
    }

    /// `0x5538B0` (stack out; `esi` = record; `ret 4`): which lanes beside the driver's are free to change into.
    /// None within 6 m of the road's end. Else the lane one up and one down, when it is there and of the same group as
    /// the driver's: free when nobody on it is near the point 8 m behind the vehicle, shifted 6 m along its X axis (to
    /// -X for one up, to +X for one down). Answers how many are free, and which.
    pub fn free_lanes(&self, world: &mut dyn RoadWorld) -> (u32, [bool; 4]) {
        let mut free = [false; 4];
        if self.near_end(6.0) {
            return (0, free);
        }
        let own = self.lane.unsigned_abs() as usize;
        let group = self.lane_group.get(own);
        let mut count = 0;
        for (i, lane_free) in free.iter_mut().enumerate() {
            if self.lane_there[i] == 0 || i == own {
                continue;
            }
            let shift: f32 = if i == own.wrapping_add(1) {
                -6.0
            } else if i.wrapping_add(1) == own {
                6.0
            } else {
                continue;
            };
            if group != Some(&self.lane_group[i]) {
                continue;
            }
            let point = std::array::from_fn(|a| (self.point[a] - self.forward[a] * 8.0) + self.side[a] * shift);
            let lane = if self.lane < 0 { -(i as i32) } else { i as i32 };
            if world.members_near(point, lane, self.lane > 0, self.member_road) == 0 {
                count += 1;
                *lane_free = true;
            }
        }
        (count, free)
    }

    /// `0x554190` (`ecx` = record): at the road's end (`t` one step on reads 1, or one step back reads 0 for a negative
    /// direction) with a road to go on to, the membership takes it over and the next one is cleared. The `t` filed is 1
    /// for a negative new direction, else 0. Answers whether it did.
    pub fn go_on(&mut self) -> bool {
        if self.next_road == 0 {
            return false;
        }
        let at_end = if self.direction < 0 { self.t_behind == 0.0 } else { self.t_ahead == 1.0 };
        if !at_end {
            return false;
        }
        let direction = self.next_direction;
        self.member_road = self.next_road;
        self.member_lane = self.next_lane;
        self.member_direction = direction;
        self.next_road = 0;
        self.next_word = 0;
        self.next_lane = 0;
        self.next_direction = 1;
        self.member_t = if direction < 0 { 1.0 } else { 0.0 };
        true
    }

    /// `0x553390` (`esi` = record; the body `0x50CCC5`, `0x553398`): with flags bit 3, the vehicle is filed on its road
    /// (`0x504680`) and the driver's row in the pool `0x17BFAB8` given what comes next.
    pub fn file_membership(&self, world: &mut dyn RoadWorld) {
        if self.flags & 0x08 == 0 {
            return;
        }
        world.join_road(&RoadJoin {
            vehicle: self.vehicle,
            road: self.member_road,
            lane: self.member_lane,
            to_lane: self.lane_at,
            t: self.member_t,
            side: self.across_distance,
            direction: self.member_direction,
        });
        world.store_next(self.owner, [self.next_direction as u32, self.next_word, self.next_road, self.next_lane as u32]);
    }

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
