//! The full AI agent: the `0x1828`-byte object the AI manager's state record points at in state 1, built by
//! the constructor x360 `FUN_822D8580` (the PC body is SecuROM VM; offsets below are the PC ones, which the
//! captures show equal to the x360 ones, with the bitfields mirrored inside their byte or word). The object
//! has two parts: the outer object (`outer`, vtable `0x00BB3D98`) and the inner block at `outer + 0xC58` the
//! follower, the steer and the avoidance take as their `this` ([`crate::nav`], [`crate::avoidance`]).
//!
//! [`Agent`] holds the fields that have a reader in the port or a gate against the captures; the other
//! writes of the constructor are listed at [`Agent::construct`].
//!
//! Spec: [`ai_runtime`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/ai_runtime/README.md).

use mercs2_core::glam::Vec3;
use mercs2_core::random::Lcg;
use mercs2_core::sine::sine;
use mercs2_core::x86::cvttss2si;

use crate::avoidance::AvoidBlock;
use crate::nav::{
    append_path, clearance, pathmove_range, AgentBody, Avoidance, Cursor, EntityTransform, Follower, LookAheadCast, Route, SteerAgent, SteerRequest, Steering, DIRTY_TANGENT, FOLLOW_FOLLOWED,
    FOLLOW_UNGUARDED, RESET_CAST,
};
use crate::search::{self, Progress, Search, WayWorld};

/// The anchor distance the constructor writes before it reads an `Anchor` record (x360 `DAT_82DE896C`).
pub const ANCHOR_DIST_UNSET: f32 = -1.0;
/// The ten timers of `outer + 0x17A0` are `draw × 2.0 + 8.0` (x360 `DAT_820C77A4`, `DAT_820CA19C`) ...
pub const TIMER_SCALE: f32 = 2.0;
pub const TIMER_BASE: f32 = 8.0;
/// ... and the second is then halved (x360 `DAT_820D9EDC`).
pub const TIMER_ONE_SCALE: f32 = 0.5;
/// `inner + 0x528` is `draw × 10.0` (x360 `DAT_820BAEEC`).
pub const DRAW_528_SCALE: f32 = 10.0;

/// An `Anchor` record (PC container `0x017BD268`, stride 0x10; x360 `0x83653648`). Its fields in the order of
/// the schema loader `AnchorDist` (PC `0x0065B780`, x360 `0x823ED9D8`): `AnchorDist` and `AnchorResetDist`
/// (defaults −1.0), six flags in one word (`bCanScriptDisable`, `bPerceiveThreat`, `bThreatIsAware`,
/// `bEnemyShouts`, `bExplosion`, `bThreatWithinRange`; x360 bits 31..26, PC bits 0..5 INFERRED from the
/// bitfield order) and `ThreatRange` (default 0.0).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnchorRecord {
    pub dist: f32,
    pub reset_dist: f32,
    pub flags: u32,
    pub threat_range: f32,
}

impl AnchorRecord {
    /// The record from its 16 stored bytes.
    pub fn from_le(b: &[u8; 16]) -> AnchorRecord {
        let w = |i: usize| [b[i], b[i + 1], b[i + 2], b[i + 3]];
        AnchorRecord {
            dist: f32::from_le_bytes(w(0)),
            reset_dist: f32::from_le_bytes(w(4)),
            flags: u32::from_le_bytes(w(8)),
            threat_range: f32::from_le_bytes(w(12)),
        }
    }
}

/// The anchor block at `outer + 0x7A8`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnchorBlock {
    /// `+0x7A8`: the anchor point.
    pub pos: Vec3,
    /// `+0x7B4`: the anchor heading ([`yaw`]).
    pub yaw: f32,
    /// `+0x7B8`: a GUID `Ai.Anchor` (x360 `0x82310EB8`) writes; the record read writes 0.
    pub target: u32,
    /// `+0x7BC`: the anchor distance. The steer `FUN_0056A110` holds the agent in place while it is in
    /// `[0, 1e-4]` and [`ANCHOR_LOCK_LIFT`] is clear ([`crate::nav::SteerAgent::lock_timer`]).
    pub dist: f32,
    /// `+0x7C0`
    pub reset_dist: f32,
    /// `+0x7C4`, PC bit order: bit 0 the constructor leaves as it is, [`ANCHOR_LOCK_LIFT`], then the record's
    /// six flags in bits 2..7 (x360 `& 0xBF`, then bits 5..0 from the record's bits 31..26).
    pub flags: u8,
    /// `+0x7C8`
    pub threat_range: f32,
}

/// `+0x7C4` bit 1 (x360 `0x40`): lifts the steer's hold ([`crate::nav::SteerAgent::lock_flags`]); the record
/// read clears it.
pub const ANCHOR_LOCK_LIFT: u8 = 0x02;

/// `FUN_822D7428`'s heading: the forward axis of the quaternion (`FUN_82855FB8`, `2 / |q|²` with x360
/// `DAT_82003CF4`, minus 1.0 `_WORD_82002CD0` on z) through `FUN_82855048` = `−FUN_82853F88(−fx, fz)`, where
/// `FUN_82853F88(y, x)` is 0 for `(0, 0)` and the CRT `atan2` (`FUN_82861A68`) rounded to `f32` otherwise.
pub fn yaw(quat: [f32; 4]) -> f32 {
    let [qx, qy, qz, qw] = quat;
    let s = 2.0 / (qw * qw + qz * qz + qx * qx + qy * qy);
    let (ws, zs) = (qw * s, qz * s);
    let fx = qx * zs + qy * ws;
    let fz = (qz * zs + qw * ws) - 1.0;
    let (y, x) = (-f64::from(fx), f64::from(fz));
    let a = if y == 0.0 && x == 0.0 { 0.0 } else { y.atan2(x) as f32 };
    -a
}

impl AnchorBlock {
    /// `FUN_822D7310(block, key)`: with an `Anchor` record for the key AND the key's transform
    /// (`FUN_823F8370`), take the record's fields, clear `+0x7B8` and [`ANCHOR_LOCK_LIFT`], and place the block
    /// at the transform ([`Self::place`]). Otherwise nothing changes.
    pub fn read_record(&mut self, record: Option<&AnchorRecord>, at: Option<&EntityTransform>) {
        let (Some(r), Some(at)) = (record, at) else { return };
        self.target = 0;
        self.dist = r.dist;
        self.reset_dist = r.reset_dist;
        self.flags = (self.flags & 0x01) | (((r.flags & 0x3F) as u8) << 2);
        self.threat_range = r.threat_range;
        self.place(at);
    }

    /// `FUN_822D7428`: the block's point and heading from a transform.
    pub fn place(&mut self, at: &EntityTransform) {
        self.pos = at.pos;
        self.yaw = yaw(at.quat);
    }
}

/// The controller a rider's seat link has (`FUN_822BB608`'s record tests, in its order), which gives the kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeatController {
    /// `ControllerCar` (PC container `0x017BCF98`): kind 1.
    Car,
    /// `ControllerTank` (`0x017BD038`): kind 2.
    Tank,
    /// `ControllerHelicopter` (`0x017BD0D8`): kind 3.
    Helicopter,
    /// `ControllerBoat` (`0x017BCFE8`): kind 4.
    Boat,
    /// None of those, and a `ControllerWeapon` record (`0x00DF7D88`) of the link whose word 1 is word 0 of a
    /// `Turret` record (`0x00DF7508`) of the vehicle: kind 7.
    Weapon,
    /// None of those: kind 6.
    Other,
}

impl SeatController {
    /// The kind byte `inner + 0x14` the seat gives.
    pub fn kind(self) -> u8 {
        match self {
            SeatController::Car => KIND_CAR,
            SeatController::Tank => 2,
            SeatController::Helicopter => 3,
            SeatController::Boat => 4,
            SeatController::Other => 6,
            SeatController::Weapon => 7,
        }
    }
}

/// The heading of the pool row's `+0x20` becomes an index into the sine table at `0xCF2900`: `8192 / 2π · heading + 0.5`
/// (`0xBEA9A8`, `0xD2FA5C`, `0xBBB99C`).
const FACING_STEPS: f32 = 8192.0;
const FACING_TURN: f32 = std::f32::consts::TAU;
/// The square of how far the facing's sine and cosine must have moved between two looks to count as a turn (`0xBEAC84`).
const TURN_SQUARE: f32 = 0.64;
/// A turn is forgotten after this long without another (`0xB9B664`), and this many of them is spinning.
const TURN_FORGOTTEN: f32 = 1.0;
const TURNS_SPINNING: i32 = 10;

/// What `0x558B70` keeps of how his facing changes (its one caller is `0x54CF42`, in `0x54CD80`): the facing he had
/// at the last look as the table's sine and cosine, how many looks found it changed by more than 0.8, and whether that was
/// ten times within a second of each other.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FacingWatch {
    /// `+0x00`, `+0x04`, `+0x08`: the sine, 0 and the negated table cosine of his heading.
    pub facing: Vec3,
    /// `+0x0C`
    pub turns: i32,
    /// `+0x10`: set when `turns` reaches ten; nothing here clears it.
    pub spinning: bool,
    /// `+0x14`: the time of the last look that found a turn.
    pub at: f32,
}

impl FacingWatch {
    /// `0x558B70`: one look. `heading` is the `+0x20` of his row in the pool at `0x17BF9C8` (`0x5857E0`; `None`: the pool has
    /// no row for his guid and the look does nothing), `now` the game's time (`[0x1175E6C]`).
    pub fn look(&mut self, heading: Option<f32>, now: f32) {
        let Some(heading) = heading else { return };
        let i = cvttss2si(FACING_STEPS / FACING_TURN * heading + 0.5) as u32;
        let (sin, cos) = (sine(i), -0.0 - sine(i.wrapping_sub(0x800)));
        let (dy, dz, dx) = (-0.0 - self.facing.y, cos - self.facing.z, sin - self.facing.x);
        self.facing = Vec3::new(sin, 0.0, cos);
        if dz * dz + dx * dx + dy * dy > TURN_SQUARE {
            self.turns = self.turns.wrapping_add(1);
            self.at = now;
        }
        if now > self.at + TURN_FORGOTTEN {
            self.turns = 0;
        }
        if self.turns >= TURNS_SPINNING {
            self.spinning = true;
        }
    }
}

/// Where his way stands, the bits 21 to 24 of `inner + 0x14`; 0: he has none.
pub const PATH_MASK: u32 = 0x1E0_0000;
/// A way to the destination is wanted (`0x558B04`).
pub const PATH_WANTED: u32 = 0x40_0000;
/// The bits `0x558A50` clears of them.
const PATH_RESTART: u32 = 0x1A0_0000;
/// A destination that moved (the square, along the ground) by more than this share of the square of the way that was left,
/// and this, is a new one (`0xB9854C`, `0xBA8724`).
const NEW_SHARE: f32 = 0.2;
const NEW_LEAST: f32 = 0.4;
/// A smaller move than this (the square) is none (`0xB977F8`).
const MOVED: f32 = 1.0e-4;

/// He is on a way that was found (`0x5589AF`), and the bits cleared with it.
pub const PATH_FOUND: u32 = 0x20_0000;
const PATH_FOUND_CLEARS: u32 = 0x1C0_0000;
/// Without a way and still this close (the square) to where he asked for one, he asks again after this time
/// (`0xBEAE70`, `0xB97744`).
const RETRY_NEAR: f32 = 9.0;
const RETRY_AFTER: f32 = 4.0;

/// [`Agent::near`] of someone on foot who is under way: 0.40 and 0.25, read live of a VZ soldier (scene
/// `ai/soldier_sent`). Who writes them is not read.
const NEAR_ON_FOOT: f32 = 0.65;

/// The look-ahead cast of the follower over the world the search asks.
struct Ahead<'a>(&'a mut dyn WayWorld);

impl LookAheadCast for Ahead<'_> {
    fn cast(&mut self, from: Vec3, to: Vec3, box_size: Vec3, ignore: u32) -> u32 {
        self.0.sweep(box_size, search::facing(to - from), from, to, ignore).map_or(0, |h| h.owner)
    }
}

/// The avoidance stage (`0x55D860`) with its bit clear: the move stays as it is. STAND-IN for the stage itself
/// ([`crate::avoidance`]): what it asks of the world has no answerer in the port.
struct NoAvoidance;

impl Avoidance for NoAvoidance {
    fn apply(&mut self, _: &mut Vec3) -> Result<(), String> {
        Ok(())
    }
}

/// `inner + 0x14` on foot.
pub const KIND_ON_FOOT: u8 = 0;
pub const KIND_CAR: u8 = 1;

/// What `FUN_822BB608` reads of a seated rider: the vehicle (`inner + 0x39C`, the `SeatLink` getter on the rider's
/// `RiderLink` link), its controller, and the vehicle's `Anchor` record and transform for the anchor read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RiderSeat {
    pub vehicle: u32,
    pub controller: SeatController,
    pub vehicle_anchor: Option<AnchorRecord>,
    pub vehicle_transform: Option<EntityTransform>,
}

/// What the constructor reads of the world for the agent's GUID: its transform (`FUN_823F8370`), its `Anchor`
/// record (own else template, `FUN_823DAF68`), its seat, and the `Perception` records `0x5709F0` reads.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AgentInputs {
    pub transform: Option<EntityTransform>,
    pub anchor: Option<AnchorRecord>,
    pub seat: Option<RiderSeat>,
    /// The GUID's `Perception` record (`0x5857E0`, `0x570AAA`): `Vision`, `Hearing`, `VisionFOV` (degrees).
    pub perception: Option<[f32; 3]>,
    /// The GUID's RuntimePhysicalLink owner (`0x648D80` on index 2 `0xDF9160`, `0x570A89`; owner keys `[0xDF9154]`),
    /// 0 without a row: a seated rider's vehicle (the immediate seat's seat link writes the row, `0x534B81`).
    pub carrier: u32,
    /// The carrier's `Perception` record (`0x570B54`), read when [`Self::carrier`] is not 0.
    pub carrier_perception: Option<[f32; 3]>,
}

/// The seven kinds of infraction an agent keeps, in the order of the record at `outer + 0x1624` (`0x56A540(record, kind)`
/// adds to slot `kind`; `0x575BD0` records kind 6). Each slot is two dwords, a float sum (even) and an int count (odd).
pub const INFRACTION_KINDS: usize = 7;
/// `Report.GetInfractions` (`0x5E0720`, leaf `0x59F470`) puts the slots in the table under these keys, in this order, as
/// `{ [1] = (float)(int) count, [2] = sum }`: the key, and the slot of the record it reads.
pub const INFRACTION_KEYS: [(&str, usize); INFRACTION_KINDS] = [
    ("DamagePerson", 0),
    ("DestroyPerson", 2),
    ("DamageObject", 1),
    ("DestroyObject", 3),
    ("Hijack", 4),
    ("Trespassing", 5),
    ("SpecialEvent", 6),
];

/// What an agent holds of the infractions he has witnessed: `outer + 0x1624`, seven `{ float sum, int count }`. The
/// record is read by `Report.GetInfractions` through the manager's agent of the guid (`0x58DBB0`, x360 `FUN_822F8900`)
/// and zeroed for every agent of a faction by `0x58DC00` when a report of that faction completes. The constructor's own
/// write of it is not read: it starts at zero, as `0x58DC00` leaves it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Infractions(pub [(f32, i32); INFRACTION_KINDS]);

impl Infractions {
    /// `0x56A540` after its gate `0x56A590`: the sum takes the amount, and the count goes up by one unless it is at
    /// `i32::MAX` (`0x56A574`). The gate, which of the offender's records `+0xA8` the table `[0xED9C58]` lets through, is not
    /// ported: the witness path `0x575BD0` that calls it is not either.
    pub fn record(&mut self, kind: usize, amount: f32) {
        let slot = &mut self.0[kind];
        slot.0 += amount;
        slot.1 = slot.1.saturating_add(1);
    }

    /// `0x58DC00`: every sum and count zero.
    pub fn clear(&mut self) {
        *self = Infractions::default();
    }

    /// `0x5E0720`: the table the script gets, as `(key, [count, sum])` in the exe's order.
    pub fn table(&self) -> [(&'static str, [f32; 2]); INFRACTION_KINDS] {
        INFRACTION_KEYS.map(|(key, slot)| (key, [self.0[slot].1 as f32, self.0[slot].0]))
    }
}

/// The full agent.
#[derive(Clone, Debug, PartialEq)]
pub struct Agent {
    /// `outer + 0x08` and `inner + 0x27C`.
    pub guid: u32,
    /// `inner + 0x14` (PC u32): the kind in the low byte ([`Agent::kind`]); the steer reads its bits under
    /// [`crate::nav::STEER_EVENT_MASK`].
    pub mode: u32,
    /// `inner + 0x39C`: the vehicle ridden, 0 on foot.
    pub vehicle: u32,
    /// `inner + 0x280..+0x2B7` and the velocity `+0x37C`.
    pub body: AgentBody,
    /// `inner + 0x370`
    pub destination: Vec3,
    /// `inner + 0x70F` bit 1: he is on his way to the destination (`0x558AF4`), and not along a path (`0x55AC6B`).
    pub sent: bool,
    /// `inner + 0x388`
    pub normal: Vec3,
    /// `inner + 0x508` ([`crate::avoidance::AvoidAgent::dt`]).
    pub turn_dt: f32,
    /// `inner + 0x528`: [`DRAW_528_SCALE`] × the constructor's last draw. Its readers are not read.
    pub draw_528: f32,
    /// `outer + 0x17A0..+0x17C7`: the ten timers of `FUN_822D7118`. Their readers are not read.
    pub timers: [f32; 10],
    /// `outer + 0x7A8`
    pub anchor: AnchorBlock,
    /// `inner + 0x2C4`
    pub route: Route,
    /// `inner + 0x364`: the search for a way that is running.
    pub search: Option<Box<Search>>,
    /// `inner + 0x3A8`: no new search before this has run down.
    pub retry: f32,
    /// `inner + 0x51C`: how close to the destination is close enough, 0 for right there.
    pub arrive: f32,
    /// `inner + 0x2BC` and `+0x2C0` together: how near the end of his way he has arrived.
    pub near: f32,
    /// `inner + 0x2C4..+0x363`
    pub follower: Follower,
    /// `inner + 0x918`
    pub avoid: AvoidBlock,
    /// What he knows, wants and does.
    pub mind: crate::mind::Mind,
    /// `inner + 0xC48`: when he looks at whom.
    pub looks: crate::stimulus::Looks,
    /// `outer + 0x7FC`, `+0x7F8` and the field of view `+0x800` is made from: the `Perception` record `0x5709F0` takes
    /// ([`Agent::construct`]), `None` when neither record it reads exists (the fields keep the constructor's values).
    pub perception: Option<[f32; 3]>,
    /// `outer + 0x810`: whose `Perception` he senses with, his own GUID or his RuntimePhysicalLink owner's.
    pub senses_from: u32,
    /// `outer + 0x1624`: what he has witnessed ([`Infractions`]).
    pub infractions: Infractions,
    /// The name of the action last reported for him (the log's, not the exe's).
    pub doing: &'static str,
}

impl Agent {
    /// The kind byte: [`KIND_ON_FOOT`] or a [`SeatController::kind`].
    pub fn kind(&self) -> u8 {
        self.mode as u8
    }

    /// `0x588B20`, in every think: the vehicle he belongs to and the kind its seat gives him, 0 and [`KIND_ON_FOOT`] for none.
    pub fn sits(&mut self, vehicle: u32, kind: u8) {
        self.vehicle = vehicle;
        self.mode = self.mode & !0xFF | u32::from(kind);
    }

    /// `0x558DD0` -> `0x558C60`: where he is to go. A new destination starts the follower anew and asks for a way; one
    /// that moved a little moves the end of the way he is on. Whether a way is asked for.
    pub fn set_destination(&mut self, to: Vec3) -> bool {
        if !to.is_finite() {
            return false;
        }
        let flat = |v: Vec3| v.x * v.x + v.z * v.z;
        let moved = self.destination - to;
        let far = flat(self.destination - self.body.pos) * NEW_SHARE + NEW_LEAST;
        if self.mode & PATH_MASK == 0 || flat(moved) > far {
            self.follower.restart(&self.body, self.guid, self.vehicle);
            self.route = Route::new();
            self.search = None;
            self.destination = to;
            self.sent = true;
            self.mode = self.mode & !PATH_RESTART | PATH_WANTED;
            return true;
        }
        if moved.length_squared() > MOVED {
            self.destination = to;
            if let Some(i) = self.route.last() {
                let end = self.route.node_mut(i);
                end.pos = to;
                end.dirty |= DIRTY_TANGENT & 3;
            }
            self.follower.flags |= FOLLOW_UNGUARDED;
        }
        false
    }

    /// `0x5584D0` (x360 `0x822BECB0`): no search is running, and no more than [`Agent::near`] of his way is left; when he
    /// was sent to a place, being that near to it along the ground does too.
    pub fn arrived(&self) -> bool {
        let there = self.destination - self.body.pos;
        let at_it = self.sent && there.x * there.x + there.z * there.z <= self.near * self.near;
        self.search.is_none() && (at_it || !self.follower.farther_than(&self.route, self.near))
    }

    /// `0x55AB50`: the points of a path, in the world through `at`, are his way: from `start` to the last, or, `reverse`, to
    /// the first. `on`: they come after what is left of the way he has.
    pub fn lay_path(&mut self, points: &[[f32; 3]], at: &EntityTransform, start: i32, reverse: bool, on: bool) -> Result<(), String> {
        if !on {
            self.leave_way();
        }
        let (start, end) = pathmove_range(start, reverse);
        append_path(&mut self.route, points, at, clearance(self.body.box_min.x, self.body.box_max.x), start, end)?;
        self.follower.flags &= !FOLLOW_FOLLOWED;
        self.sent = false;
        self.follower.setup(&self.body, self.guid, self.vehicle);
        Ok(())
    }

    /// `0x558450`: the step that used his way is over, and there is none any more.
    pub fn leave_way(&mut self) {
        self.follower.leave();
        self.route = Route::new();
        self.mode &= !PATH_MASK;
    }

    /// One frame on the way (`0x5579D3`..`0x5579DF`): a search for the way that is wanted (`0x558270`), the way one has
    /// found (`0x5588F0`), and a step along it (`0x558570`); then `steps` of the search (`0x57FD90`, later in the exe's
    /// frame). Whether the way ahead is blocked and the exe would repair it (`0x5585D9`); that is not ported.
    pub fn follow_way(&mut self, dt: f32, steps: u32, rng: &mut Lcg, world: &mut dyn WayWorld) -> bool {
        self.retry -= dt;
        if self.mode & PATH_MASK == PATH_WANTED && self.search.is_none() && self.retry <= 0.0 {
            let ignore = if self.vehicle == 0 { self.guid } else { self.vehicle };
            self.search = Some(Box::new(Search::new(world, &self.body, self.destination, ignore, self.kind() == KIND_ON_FOOT, self.follower.goal_entity, self.arrive)));
        }
        match self.search.as_ref().map(|s| s.progress()) {
            Some(Progress::Found) => {
                self.route = self.search.take().map_or_else(Route::new, |s| Route::of_way(s.way()));
                self.follower.cursor.node = self.route.first();
                self.follower.cast_timer = RESET_CAST;
                self.mode = self.mode & !PATH_FOUND_CLEARS | PATH_FOUND;
            }
            Some(Progress::Failed) => {
                if self.search.take().is_some_and(|s| (s.start - self.body.pos).length_squared() < RETRY_NEAR) {
                    self.retry = RETRY_AFTER;
                }
            }
            _ => {}
        }
        if self.search.is_none() && self.route.last().is_some() {
            let on_foot = self.kind() == KIND_ON_FOOT;
            self.follower.step(&mut self.route, &self.body, on_foot, dt, 0.0, rng, &mut Ahead(world));
        }
        if let Some(s) = &mut self.search {
            for _ in 0..steps {
                if s.progress() != Progress::Goes {
                    break;
                }
                s.step(world);
            }
        }
        self.follower.blocked != 0 && self.follower.repair_timer <= 0.0
    }

    /// `0x56A0D0` -> `0x56A110`: the step of his way to the destination at `speed`, a share of the stick. `posture` is 0
    /// upright, 1 on one knee, 2 lying (the bits 17 to 20 of `inner + 0x14`).
    pub fn walk(&self, speed: f32, posture: u32) -> Result<Steering, String> {
        let steer = SteerAgent {
            entity: self.guid,
            pos: self.body.pos,
            destination: self.destination,
            lock_timer: self.anchor.dist,
            lock_flags: self.anchor.flags,
            mode: self.mode | posture << 17,
        };
        let request = SteerRequest { speed, look: false, near_slowdown: false, p4: Vec3::ZERO };
        self.follower.steering(&steer, &request, &self.route, &mut NoAvoidance)
    }

    /// `FUN_822D8580(mem, guid)`, in the exe's order, for the parts the port holds. `rng` is the game's random
    /// state (PC `0xDFCBAC`): x360 `FUN_8215E260(1)` steps `DAT_82B5E588`, the twin of the non-zero branch of PC
    /// `FUN_0040DF10`, and the constructor takes 12 draws from it.
    ///
    /// 1. `FUN_822D7778` (the lite base): the anchor block zeroed with [`ANCHOR_DIST_UNSET`], then
    ///    [`AnchorBlock::read_record`] for the agent's own record and transform.
    /// 2. The inner constructor `FUN_822BD478`: position 0, quaternion `(0, 0, 0, 1)` (`FUN_82855C60`),
    ///    destination and velocity 0, the normal `(0, 1.0, 0)`, `+0x508` 0, no route,
    ///    [`Follower::reset`], [`AvoidBlock::reset`], and its `FUN_822BDAD0(inner, 0)`: draw 1 into
    ///    [`Agent::draw_528`]; its `FUN_822BB608` finds no seat for GUID 0 (kind 0, no vehicle).
    /// 3. `FUN_822D7118(outer + 0x1778)`: draws 2..11 into [`Agent::timers`], the second halved.
    /// 4. `FUN_822D7D50`: its `FUN_822BDAD0(inner, outer)`: draw 12 into [`Agent::draw_528`], the GUID, and
    ///    `FUN_822BB608(inner, 1)` with the seat: the kind and the vehicle; then, when the outer byte `+0x17DD`
    ///    bit 0 (x360 `0x80`) is clear, the anchor read again for kinds 1..4 on the vehicle (the record of key 0
    ///    for kinds 6 and 7, which reads nothing). Last, with the agent's transform, the block's point and
    ///    heading from it (`FUN_822D7D50` `+0x7A8`..`+0x7B4`).
    ///
    /// `+0x17DD` bit 0 is written by `FUN_822D7D50` only after `FUN_822BB608` reads it (`(rec + 0x14 != 0)` of
    /// the record at x360 container `0x836535B0`), and the `& 0x87` at its entry keeps it: the read sees the
    /// allocator's memory (`FUN_82574E88` does not clear). The port takes it clear: the captured value on the
    /// three agents of the jacket-skin capture whose last draw is still intact (retail defect catalog).
    ///
    /// Unwritten by the constructor and 0 here: the body's box `+0x2A0..+0x2B7` (its writer is not read), the
    /// follower fields `FUN_822E2318` leaves (cursor `t`, target, tangents, points, dots, repair timer), the
    /// follower flags' bits [`crate::nav::FOLLOW_END`] and 4..7 (0 on the fresh captured agents), the avoidance
    /// points and `+0x40` bits 3..31, and `inner + 0x14` bit 31 (0 on the fresh captured agents).
    ///
    /// Written by the constructor with no reader in the port: the outer object's goal block `outer + 0x10`
    /// (`FUN_822D6560`, `FUN_822D0188`, `FUN_822D03D8`, `FUN_822D0AD0`), the perception and threat fields of
    /// `FUN_822D7D50`, the follower's `+0x348..+0x350` ([`Follower::reset`]), `inner + 0x7EC` (0.4).
    pub fn construct(guid: u32, inputs: &AgentInputs, rng: &mut Lcg) -> Agent {
        let mut anchor = AnchorBlock {
            pos: Vec3::ZERO,
            yaw: 0.0,
            target: 0,
            dist: ANCHOR_DIST_UNSET,
            reset_dist: 0.0,
            flags: 0,
            threat_range: 0.0,
        };
        anchor.read_record(inputs.anchor.as_ref(), inputs.transform.as_ref());

        let zero = Cursor { node: None, t: 0.0 };
        let mut follower = Follower {
            cursor: zero,
            ahead: zero,
            target: Vec3::ZERO,
            ahead_tangent: Vec3::ZERO,
            next_pos: Vec3::ZERO,
            cursor_tangent: Vec3::ZERO,
            cursor_point: Vec3::ZERO,
            lateral: 0.0,
            distance: 0.0,
            tangent_dot: 0.0,
            target_dot: 0.0,
            reject_time: 0.0,
            cast_distance: 0.0,
            cast_timer: 0.0,
            repair_timer: 0.0,
            blocked: 0,
            ignore: 0,
            goal_entity: 0,
            base: 0.0,
            offset: 0.0,
            tension: 0.0,
            width: 0.0,
            flags: 0,
        };
        follower.reset();
        let mut avoid = AvoidBlock::default();
        avoid.reset();
        let draw_528 = ((rng.next_unit() as f64) * DRAW_528_SCALE as f64) as f32;
        let mut agent = Agent {
            guid: 0,
            mode: u32::from(KIND_ON_FOOT),
            vehicle: 0,
            body: AgentBody { pos: Vec3::ZERO, quat: [0.0, 0.0, 0.0, 1.0], box_min: Vec3::ZERO, box_max: Vec3::ZERO, velocity: Vec3::ZERO },
            destination: Vec3::ZERO,
            sent: false,
            normal: Vec3::new(0.0, 1.0, 0.0),
            turn_dt: 0.0,
            draw_528,
            timers: [0.0; 10],
            anchor,
            route: Route::new(),
            search: None,
            retry: 0.0,
            arrive: 0.0,
            near: NEAR_ON_FOOT,
            follower,
            avoid,
            mind: crate::mind::Mind::default(),
            looks: Default::default(),
            doing: "nothing",
            perception: None,
            senses_from: 0,
            infractions: Infractions::default(),
        };

        for t in agent.timers.iter_mut() {
            *t = ((rng.next_unit() as f64) * TIMER_SCALE as f64 + TIMER_BASE as f64) as f32;
        }
        agent.timers[1] *= TIMER_ONE_SCALE;

        agent.draw_528 = ((rng.next_unit() as f64) * DRAW_528_SCALE as f64) as f32;
        agent.guid = guid;
        agent.sense_with(inputs);
        if let Some(seat) = inputs.seat {
            agent.mode = u32::from(seat.controller.kind());
            agent.vehicle = seat.vehicle;
            if FRESH_17DD_BIT0 == 0 {
                match seat.controller {
                    SeatController::Weapon | SeatController::Other => {}
                    _ if seat.vehicle == 0 => {}
                    _ => agent.anchor.read_record(seat.vehicle_anchor.as_ref(), seat.vehicle_transform.as_ref()),
                }
            }
        }
        if let Some(at) = inputs.transform.as_ref() {
            agent.anchor.place(at);
        }
        agent
    }
}

impl Agent {
    /// The `Perception` part of `0x5709F0` (the constructor's last call, `0x571758`; x360 `FUN_822D7D50`), once, at his
    /// making: his own record (`0x570AAA`) into `+0x7F8..+0x80C`, `+0x810` his GUID; then, with a RuntimePhysicalLink
    /// owner (`0x570A89`), the owner's record over the same fields when it has one (`0x570B54`) and `+0x810` the owner
    /// whether or not it has one. Measured in the original: the helicopter's pilot holds the helicopter's record
    /// (1.5, 1.0, 360°) and `+0x810` the helicopter (`handoff/parity/ws-heliguns4/mind_read.txt`).
    fn sense_with(&mut self, inputs: &AgentInputs) {
        self.perception = inputs.perception;
        self.senses_from = self.guid;
        if inputs.carrier != 0 {
            if inputs.carrier_perception.is_some() {
                self.perception = inputs.carrier_perception;
            }
            self.senses_from = inputs.carrier;
        }
    }
}

/// `outer + 0x17DD` bit 0 as `FUN_822BB608` reads it in the constructor ([`Agent::construct`]).
const FRESH_17DD_BIT0: u8 = 0;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::{ObjectBox, Struck};
    use mercs2_core::glam::Quat;

    fn on_foot(anchor: Option<AnchorRecord>, transform: Option<EntityTransform>) -> AgentInputs {
        AgentInputs { transform, anchor, seat: None, perception: None, carrier: 0, carrier_perception: None }
    }

    /// `0x56A540` adds the amount to the slot's sum and one to its count, which stops at `i32::MAX` (`0x56A574`); `0x58DC00`
    /// zeroes all seven; `0x5E0720` reads count then sum under the keys in its order. Computed by hand from the listing.
    #[test]
    fn the_infraction_record_adds_clears_and_reads_in_the_exes_order() {
        let mut r = Infractions::default();
        assert!(r.table().iter().all(|(_, pair)| *pair == [0.0, 0.0]), "nothing witnessed: seven zero pairs");
        assert_eq!(r.table().map(|(key, _)| key), ["DamagePerson", "DestroyPerson", "DamageObject", "DestroyObject", "Hijack", "Trespassing", "SpecialEvent"]);
        r.record(6, 1.0);
        r.record(6, 2.5);
        r.record(2, 4.0);
        let table = r.table();
        assert_eq!(table[6], ("SpecialEvent", [2.0, 3.5]));
        assert_eq!(table[1], ("DestroyPerson", [1.0, 4.0]), "slot 2 of the record is the second key");
        assert_eq!(table[0].1, [0.0, 0.0]);
        let mut full = Infractions::default();
        full.0[6].1 = i32::MAX;
        full.record(6, 1.0);
        assert_eq!(full.0[6], (1.0, i32::MAX), "the count is not raised past i32::MAX, the sum is");
        r.clear();
        assert_eq!(r, Infractions::default());
    }

    /// A first destination asks for a way; a small move of it does not, a large one does again. Without a way he goes
    /// straight there at the speed given, on one knee only a short way, and not at all when he is anchored to the spot.
    #[test]
    fn he_walks_straight_to_where_he_is_to_go() {
        let mut a = Agent::construct(1, &on_foot(None, None), &mut Lcg::new(1));
        assert!(a.set_destination(Vec3::new(0.0, 1.66, -88.0)));
        assert!(!a.set_destination(Vec3::new(2.0, 1.66, -88.0)));
        assert_eq!(a.destination.x, 2.0);
        assert!(a.set_destination(Vec3::new(60.0, 1.66, -88.0)));
        a.set_destination(Vec3::new(0.0, 0.0, 10.0));
        let s = a.walk(0.6, 0).expect("a walk");
        assert!(s.moved && !s.rises && (s.velocity - Vec3::new(0.0, 0.0, 0.6)).length() < 1e-3, "{s:?}");
        assert!(a.walk(0.6, 1).expect("a walk").rises);
        a.anchor.dist = 0.0;
        assert_eq!(a.walk(0.6, 0).map(|s| (s.moved, s.velocity)), Ok((false, Vec3::ZERO)));
    }

    /// Once there is a way he follows it, not the line to where he is to go; a destination that moves a little moves its
    /// end; and a search that fails where he stands is not asked again at once.
    #[test]
    fn he_follows_the_way_that_was_found() {
        struct Open(Option<Struck>);
        impl WayWorld for Open {
            fn sweep(&mut self, _: Vec3, _: Quat, _: Vec3, _: Vec3, _: u32) -> Option<Struck> {
                self.0
            }
            fn ray(&mut self, from: Vec3, to: Vec3, _: u32, _: u32) -> Option<Struck> {
                Some(Struck { point: from.with_y(0.0), fraction: from.y / (from.y - to.y), owner: 1, kind: 13 })
            }
            fn object(&mut self, _: u32) -> Option<ObjectBox> {
                None
            }
            fn water(&mut self, _: Vec3) -> Option<f32> {
                None
            }
            fn hints(&mut self, _: u32) -> Vec<(u32, Vec3)> {
                Vec::new()
            }
        }
        let mut rng = Lcg::new(1);
        let mut a = Agent::construct(1, &on_foot(None, None), &mut rng);
        (a.body.box_min, a.body.box_max) = (Vec3::new(-0.25, 0.0, -0.25), Vec3::new(0.25, 1.8, 0.25));
        a.set_destination(Vec3::new(0.0, 0.0, 10.0));
        let mut open = Open(None);
        for _ in 0..3 {
            a.follow_way(0.016, 14, &mut rng, &mut open);
        }
        assert_eq!((a.mode & PATH_MASK, a.route.nodes().len()), (PATH_FOUND, 2));
        assert!(a.follower.target.z > 0.5 && a.follower.target.z < 3.0, "{}", a.follower.target);
        assert!(!a.set_destination(Vec3::new(0.5, 0.0, 10.0)));
        assert_eq!(a.route.nodes().last().map(|n| n.pos), Some(Vec3::new(0.5, 0.0, 10.0)));

        a.set_destination(Vec3::new(0.0, 0.0, -10.0));
        let mut shut = Open(Some(Struck { point: Vec3::ZERO, fraction: 0.5, owner: 9, kind: 6 }));
        for _ in 0..3 {
            a.follow_way(0.016, 14, &mut rng, &mut shut);
        }
        assert!(a.search.is_none() && a.route.first().is_none() && a.retry > 3.9, "{}", a.retry);
    }

    /// Along a path he is where he is to be at its end only, though the last place he was sent to is right there; laid on once
    /// more, the path goes on from there; left, he has no way.
    #[test]
    fn he_follows_a_path_to_its_end() {
        struct Open;
        impl WayWorld for Open {
            fn sweep(&mut self, _: Vec3, _: Quat, _: Vec3, _: Vec3, _: u32) -> Option<Struck> {
                None
            }
            fn ray(&mut self, _: Vec3, _: Vec3, _: u32, _: u32) -> Option<Struck> {
                None
            }
            fn object(&mut self, _: u32) -> Option<ObjectBox> {
                None
            }
            fn water(&mut self, _: Vec3) -> Option<f32> {
                None
            }
            fn hints(&mut self, _: u32) -> Vec<(u32, Vec3)> {
                Vec::new()
            }
        }
        let mut rng = Lcg::new(1);
        let mut a = Agent::construct(1, &on_foot(None, None), &mut rng);
        (a.body.box_min, a.body.box_max) = (Vec3::new(-0.25, 0.0, -0.25), Vec3::new(0.25, 1.8, 0.25));
        a.set_destination(Vec3::ZERO);
        assert!(a.arrived());
        let at = EntityTransform { pos: Vec3::ZERO, quat: [0.0, 0.0, 0.0, 1.0] };
        let points = [[0.0, 0.0, 0.0], [0.0, 0.0, 5.0], [5.0, 0.0, 5.0]];
        a.lay_path(&points, &at, 0, false, false).expect("a path");
        let mut go = |a: &mut Agent| {
            let mut steps = 0;
            loop {
                // a step first, as in the frame: it measures the way that was laid
                a.follow_way(0.05, 0, &mut rng, &mut Open);
                if a.arrived() || steps == 600 {
                    break;
                }
                let v = a.walk(1.0, 0).expect("a walk").velocity;
                a.body.pos += v * 0.2;
                steps += 1;
            }
            steps
        };
        let steps = go(&mut a);
        assert!((30..70).contains(&steps), "{steps}, at {}", a.body.pos);
        assert!((a.body.pos - Vec3::new(5.0, 0.0, 5.0)).length() < 1.2, "{}", a.body.pos);
        a.lay_path(&points, &at, -1, true, true).expect("a path");
        let steps = go(&mut a);
        assert!((30..70).contains(&steps), "{steps}, at {}", a.body.pos);
        assert!(a.body.pos.length() < 1.2, "{}", a.body.pos);
        a.leave_way();
        assert!(a.route.first().is_none() && a.mode & PATH_MASK == 0);
    }

    /// The constructor takes 12 draws: one into `+0x528`, ten timers, one into `+0x528` again.
    #[test]
    fn the_constructor_takes_twelve_draws_in_order() {
        let mut rng = Lcg::new(0x1234_5678);
        let mut want = rng;
        let a = Agent::construct(0x4004_0001, &on_foot(None, None), &mut rng);
        want.next_unit();
        for (i, t) in a.timers.iter().enumerate() {
            let v = ((want.next_unit() as f64) * 2.0 + 8.0) as f32;
            assert_eq!(t.to_bits(), if i == 1 { (v * 0.5).to_bits() } else { v.to_bits() }, "timer {i}");
        }
        assert_eq!(a.draw_528.to_bits(), (((want.next_unit() as f64) * 10.0) as f32).to_bits());
        assert_eq!(rng, want);
    }

    /// Without a record the anchor distance stays unset; with a record and a transform the block takes the
    /// record and the transform's point.
    #[test]
    fn the_anchor_takes_the_record_only_with_a_transform() {
        let rec = AnchorRecord { dist: 50.0, reset_dist: 100.0, flags: 0, threat_range: 0.0 };
        let at = EntityTransform { pos: Vec3::new(1.0, 2.0, 3.0), quat: [0.0, 0.0, 0.0, 1.0] };
        let a = Agent::construct(1, &on_foot(Some(rec), None), &mut Lcg::new(1));
        assert_eq!((a.anchor.dist, a.anchor.reset_dist), (ANCHOR_DIST_UNSET, 0.0));
        let b = Agent::construct(1, &on_foot(Some(rec), Some(at)), &mut Lcg::new(1));
        assert_eq!((b.anchor.dist, b.anchor.reset_dist, b.anchor.pos), (50.0, 100.0, at.pos));
        let c = Agent::construct(1, &on_foot(None, Some(at)), &mut Lcg::new(1));
        assert_eq!((c.anchor.dist, c.anchor.pos), (ANCHOR_DIST_UNSET, at.pos));
    }

    /// A driver takes the car's anchor record; a turret gunner keeps its own.
    #[test]
    fn a_seated_agent_reads_the_vehicle_anchor_for_kinds_one_to_four() {
        let own = AnchorRecord { dist: 50.0, reset_dist: 100.0, flags: 0, threat_range: 0.0 };
        let car = AnchorRecord { dist: -1.0, reset_dist: -1.0, flags: 0, threat_range: 0.0 };
        let at = EntityTransform { pos: Vec3::new(1.0, 2.0, 3.0), quat: [0.0, 0.0, 0.0, 1.0] };
        let seat = |controller| RiderSeat { vehicle: 0x4004_0002, controller, vehicle_anchor: Some(car), vehicle_transform: Some(at) };
        let driver = Agent::construct(
            1,
            &AgentInputs { transform: Some(at), anchor: Some(own), seat: Some(seat(SeatController::Car)), perception: None, carrier: 0, carrier_perception: None },
            &mut Lcg::new(1),
        );
        assert_eq!((driver.kind(), driver.vehicle, driver.anchor.dist), (1, 0x4004_0002, -1.0));
        let gunner = Agent::construct(
            1,
            &AgentInputs { transform: Some(at), anchor: Some(own), seat: Some(seat(SeatController::Weapon)), perception: None, carrier: 0, carrier_perception: None },
            &mut Lcg::new(1),
        );
        assert_eq!((gunner.kind(), gunner.anchor.dist), (7, 50.0));
    }

    /// `0x5709F0` at his making: his own `Perception` and `+0x810` himself; with a RuntimePhysicalLink owner the owner's
    /// record ("VZ Soldier" 1/1/180° under "Alouette3 Superiority" 1.5/1/360°, the captured pilot) and `+0x810` the owner,
    /// also when the owner has no record (then his own fields stay).
    #[test]
    fn a_rider_senses_with_his_carriers_perception_from_his_making() {
        let soldier = [1.0, 1.0, 180.0];
        let heli = [1.5, 1.0, 360.0];
        let make = |carrier, carrier_perception| {
            let inputs = AgentInputs { transform: None, anchor: None, seat: None, perception: Some(soldier), carrier, carrier_perception };
            Agent::construct(0x4000_0037, &inputs, &mut Lcg::new(1))
        };
        let on_foot = make(0, None);
        assert_eq!((on_foot.perception, on_foot.senses_from), (Some(soldier), 0x4000_0037));
        let pilot = make(0x4000_002A, Some(heli));
        assert_eq!((pilot.perception, pilot.senses_from), (Some(heli), 0x4000_002A));
        let carried = make(0x4000_002A, None);
        assert_eq!((carried.perception, carried.senses_from), (Some(soldier), 0x4000_002A));
    }

    /// The heading of the identity quaternion is 0, and a quarter turn about +Y reads ±π/2.
    #[test]
    fn yaw_of_a_quarter_turn() {
        assert_eq!(yaw([0.0, 0.0, 0.0, 1.0]), 0.0);
        let h = std::f32::consts::FRAC_1_SQRT_2;
        assert!((yaw([0.0, h, 0.0, h]).abs() - std::f32::consts::FRAC_PI_2).abs() < 1e-6);
    }
}

/// The exe's functions of this file against the exe's own bytes (`tests/fn_vectors/<va>.yaml`, run by `mercs2_probe
/// fn-vectors` on the PC v1.0 image into `<va>.vec`).
#[cfg(test)]
mod fn_vectors_i2_ai_02 {
    use super::*;
    use crate::fn_vectors_support::{load, returned, word};

    /// The calls the one stub of a case recorded: per call the stub's index, the return address and its two argument words.
    fn lookups(bytes: &[u8]) -> Vec<[u32; 2]> {
        let n = word(bytes, 0) as usize;
        assert_eq!(bytes.len(), 4 + 16 * n);
        (0..n).map(|i| [word(bytes, 4 + 16 * i + 8), word(bytes, 4 + 16 * i + 12)]).collect()
    }

    fn watch_of(b: &[u8]) -> FacingWatch {
        let f = |o: usize| f32::from_bits(word(b, o));
        FacingWatch { facing: Vec3::new(f(0), f(4), f(8)), turns: word(b, 12) as i32, spinning: b[16] != 0, at: f(20) }
    }

    /// `0x558B70` with the pool lookup `0x5857E0` stubbed: the stub answers the address of a row whose `+0x20` is the heading
    /// (`00558b70.vec`) or 0 (`00558b70_b.vec`, no row). The stub is called once, with the table `0x17BF9C8` and the guid.
    #[test]
    fn fn_00558b70_facing_watch_look_stubbed_lookup() {
        for (text, cases, row) in [(include_str!("../tests/fn_vectors/00558b70.vec"), 256, true), (include_str!("../tests/fn_vectors/00558b70_b.vec"), 104, false)] {
            let v = load(text, "0x00558b70");
            let (ok, other) = returned(&v);
            assert_eq!((ok.len(), other), (cases, 0));
            let (mut turned, mut quiet, mut forgot, mut spun) = (0, 0, 0, 0);
            for c in ok {
                let (agent, rec, now) = (&c.inputs[0], &c.inputs[1], f32::from_bits(word(&c.inputs[2], 0)));
                let heading = row.then(|| f32::from_bits(word(&c.inputs[3], 0x20)));
                let mut w = watch_of(rec);
                w.look(heading, now);
                let out = &c.outputs[0];
                let got = [w.facing.x.to_bits(), w.facing.y.to_bits(), w.facing.z.to_bits(), w.turns as u32, w.at.to_bits()];
                let want = [word(out, 0), word(out, 4), word(out, 8), word(out, 12), word(out, 20)];
                assert_eq!(got, want, "case {}", c.index);
                // the exe sets the byte to 1 or leaves it as it was
                assert_eq!(out[16] != 0, w.spinning, "case {}: flag", c.index);
                assert!(out[16] == rec[16] || out[16] == 1, "case {}: flag byte", c.index);
                assert_eq!(out[17..20], rec[17..20], "case {}: bytes after the flag", c.index);
                assert_eq!(lookups(&c.outputs[1]), [[0x17B_F9C8, word(agent, 0x27C)]], "case {}: the lookup", c.index);
                if row {
                    let (before, after) = (watch_of(rec), w);
                    turned += usize::from(after.turns != before.turns && after.at.to_bits() == now.to_bits());
                    quiet += usize::from(after.at.to_bits() == before.at.to_bits());
                    forgot += usize::from(after.turns == 0 && before.turns != 0);
                    spun += usize::from(after.spinning && !before.spinning);
                }
            }
            if row {
                assert!(turned > 0 && quiet > 0 && forgot > 0 && spun > 0, "the branches are reached: {turned} {quiet} {forgot} {spun}");
            }
        }
    }
}
