//! The game's buoyancy action (pc-v10 vtable `0xBAA4EC`, 0x2D8 bytes, an `hkpUnaryAction`): one per
//! link body of an owner whose class answers yes on owner slot `+0xA4`. It models the body as the box
//! that has the body's inertia, cut into 8 octants, and samples the water at the octant centres.
//!
//! Source: the notes repo's
//! [`havok_contact/n10/buoyancy_action_spec.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/buoyancy_action_spec.md)
//! (§2 the object, §3 construction, §4–§8 applyAction, §13 the arithmetic's width, §14 the
//! constants), with the listing `n10/disasm/d_4577a0_459a20.s`.
//!
//! | here | is |
//! |---|---|
//! | [`BuoyancyAction::new`] | the constructor `0x457740` |
//! | [`BuoyancyAction::init`] | `0x457800` (vtable slot 10) |
//! | [`BuoyancyAction::apply`] | applyAction `0x458AC0` with `0x459410`, `0x459380`, `0x459860`, `0x458DD0`, `0x458910`, `0x457E30`, `0x458D10`, `0x458FF0`, `0x459200`, `0x4591B0` and `0x417270` |
//!
//! The arithmetic is scalar SSE `f32` in the listing's order, with x87 at 53 bits where the listing
//! has x87 ([`super::x87`]). A NaN is the executable's: an invalid operation gives the x86 default
//! NaN `0xFFC00000`, and a NaN operand is passed on ([`super::sse`]); a fixed body's action is full of them
//! (mass 0, so 1/mass is infinite and 0·∞ is invalid) and is never stepped.
//!
//! What the action touches outside itself goes through [`ActionBody`] (its body: the motion, the
//! shape's box, the wake `FUN_008DDA50`, the motion slots `+0x54` and `+0x48`) and [`BuoyancyWater`]
//! (the two waterline queries). What it sends the game (the link's submerged fraction, the splash and
//! the sunk records) is returned ([`BuoyancyEffects`]).

use super::body::{d3dx_vec3_transform_coord, d3dx_vec3_transform_normal, Matrix, IDENTITY_TRANSFORM, RCPPS_ONE_CAPTURE_CPU};
use super::shape::{transform_position, Aabb, Transform};
use super::sse::{add, div, mul, sub};
use super::x87::{fdiv, fmul, fsqrt, ld, nan as x87, st};
use super::{HavokWorld, Motion, StepInfo};

/// The action's vtable.
pub const VTABLE: u32 = 0x00BA_A4EC;
/// The action's `userData` (`+0x10`, written at `0x431146`): the mark `0x4310F3` tests so that a link
/// gets one buoyancy action.
pub const USER_DATA: u32 = 1;
/// The sample records of one action.
pub const RECORDS: usize = 8;

/// `f32 [0xDFDDD8]` (`.data`): the drag scale the constructor copies to `+0x2AC`. 0.7 in the image and
/// in both captures.
const DRAG_SCALE: u32 = 0x3F33_3333;
/// `f32 [0xDFDB60]` and `[0xDFDB4C]` (`.data`): 6.0 and 12.0, the inertia-to-size factors of init.
const SIX: f32 = 6.0;
const TWELVE: f32 = 12.0;
/// `f32 [0xBEB414]`: 0.505, the box's half extent per full inertia size.
const HALF_EXTENT_PER_SIZE: u32 = 0x3F01_47AE;
/// `f32 [0xBEAE24]`: 0.0025.
const DENSITY: u32 = 0x3B23_D70A;
/// `f32 [0xBEB408]` and `[0xBEB410]`: 490.0 (drag) and 980.0 (buoyancy).
const DRAG: f32 = 490.0;
const LIFT: f32 = 980.0;
/// `f32 [0xBEB40C]`: 2.7777779, the speed the drag stops growing at.
const SPEED_CAP: u32 = 0x4031_C71D;
/// `f32 [0xBB3E44]`: 0.9, the flooding at which an octant has no buoyancy left.
const FLOODED: u32 = 0x3F66_6666;
/// `f32 [0xBEAF2C]`: −0.8, the share of a step's gravity the cheap pass takes back.
const CHEAP_GRAVITY: u32 = 0xBF4C_CCCD;
/// `f32 [0xB92B58]`: 0.1, the splash thresholds.
const TENTH: u32 = 0x3DCC_CCCD;
/// `f32 [0xB9854C]`: 0.2, in the flooding rate.
const FIFTH: u32 = 0x3E4C_CCCD;
/// `f32 [0xBEAAF4]`: −1000.0, the cached height of "no water" and the height the cull queries at.
const NO_WATER: f32 = -1000.0;
/// `f32 [0xBEAA2C]`: −0.0, the minuend of the listing's negation `−0.0 − x`.
const NEG_ZERO: f32 = -0.0;
/// `f32 [0xBBC7EC]`: 0.25; `[0xBAAFA4]`: 8.0, the depth past which a sunk vehicle is left alone.
const QUARTER: f32 = 0.25;
const EIGHT: f32 = 8.0;
/// `f32 [0xBBB99C]`: 0.5. `f32 [0xBEAA5C]`: −2.0, the factor of the lowest corner's height in the submerged share.
const HALF: f32 = 0.5;
const NEG_TWO: f32 = -2.0;

/// The `Buoyancy` component's five floats when the entity and its template have none (`0x457CB5`–
/// `0x457CEB`).
pub const DEFAULT_COMPONENT: [f32; 5] = [1.0, 1.0, 5.0, 2.0, 1.0];

/// The owner types whose action runs the full pass every step and latches "sunk": the immediates of
/// init (`0x457DEC`–`0x457E03`) and the set of `FUN_00417270` (2, `[0x2460310]` = 3 once SecuROM has
/// written it, 4, 8, 10).
pub const EVERY_STEP_TYPES: [i32; 5] = [2, 3, 4, 8, 10];

/// 0.0 > x ? 0.0 : (x > 1.0 ? 1.0 : x), by `comiss`: a NaN passes through.
#[inline]
fn clamp01(x: f32) -> f32 {
    if 0.0 > x {
        0.0
    } else if x > 1.0 {
        1.0
    } else {
        x
    }
}

/// One sample record (0x50 bytes; record i at `+0x28 + 0x50·i`): an octant of the box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Record {
    /// `+0x00`: the octant's centre in the body's frame.
    pub local: [f32; 3],
    /// `+0x0C`: the largest quarter extent.
    pub max_quarter: f32,
    /// `+0x10`: the octant's submerged fraction at the last full pass. The constructor and init leave
    /// the allocation's bytes here and in [`Self::world`]; here they start at zero.
    pub fraction: f32,
    /// `+0x14`, `+0x18`: the component's buoyancy and drag scales.
    pub buoyancy: f32,
    pub drag: f32,
    /// `+0x1C`: how flooded the octant is, 0..1.
    pub flood: f32,
    /// `+0x20`: the octant's centre in the world at the last full pass.
    pub world: [f32; 3],
    /// `+0x2C`: the box's quarter extents.
    pub quarter: [f32; 3],
    /// `+0x38`: the faces of one octant across x, y and z.
    pub area: [f32; 3],
    /// `+0x44`: the point's velocity at the last full pass.
    pub velocity: [f32; 3],
}

impl Record {
    const ZERO: Record = Record { local: [0.0; 3], max_quarter: 0.0, fraction: 0.0, buoyancy: 0.0, drag: 0.0, flood: 0.0, world: [0.0; 3], quarter: [0.0; 3], area: [0.0; 3], velocity: [0.0; 3] };
}

/// The owner a game link points at (`link + 0x40`): the placed entity's object of whichever owner
/// class (static, terrain, dynamic prop, boat, human, …), as the link's readers read it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkOwner {
    /// `owner + 0x10`: the entity's guid.
    pub guid: u32,
    /// What the owner's vtable slot `+0xE0` answers: its type id.
    pub type_id: i32,
    /// `u8 [owner + 0x15]`: a set byte keeps the sunk record from being sent (`0x4591B0`).
    pub flag_15: bool,
    /// Whether the `PhysicsPropertyUncrushable` lookup `0x5857E0(0x17BC098, owner + 0x10)` answers a row (the
    /// entity's own, else its template's), as the owner's vtable `+0xB4` (`0x433820`) asks it; read at the owner's
    /// build from the entity's components, which do not change in the owner's life. `None` for an owner whose
    /// lookup the port does not make (a human's phantom link, which the car's forward cast stops at before the
    /// owner's call).
    pub uncrushable: Option<bool>,
}

/// The game's link on the action's body, found through the body's property `0x2001`
/// (`FUN_00407BC0`): its owner, null on a link without one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuoyancyLink {
    pub owner: Option<LinkOwner>,
}

/// The two waterline queries the action makes.
pub trait BuoyancyWater {
    /// `FUN_00480440(point, &h, 1)`: the water's height over `point` when the point is at or under
    /// it.
    fn full(&self, point: [f32; 3]) -> Option<f32>;
    /// `FUN_004803A0(point, &h)`: the same with the first wave record only.
    fn first(&self, point: [f32; 3]) -> Option<f32>;
}

/// The body of a game action (`hkpUnaryAction` `+0x18`), as far as the buoyancy action and the
/// gravity scaler ([`super::gravity_scaler`]) read and drive it.
pub trait ActionBody {
    /// The body's motion (`body + 0xD0`).
    fn motion(&self) -> &Motion;
    /// Whether the body is in a world (`[body + 8] != 0`).
    fn in_world(&self) -> bool;
    /// The world's gravity (`[[body + 8] + 0x10]`, four floats).
    fn gravity(&self) -> [f32; 4];
    /// The shape's getAabb (vtable `+0x1C`) at the identity `0xBF65A0` with tolerance 0; `None` for a
    /// body without a shape.
    fn shape_aabb(&self) -> Option<Aabb>;
    /// The wake `FUN_008DDA50(body)`.
    fn wake(&mut self);
    /// The motion's slot `+0x54`, applyForce(dt, force, point).
    fn apply_force(&mut self, dt: f32, force: [f32; 4], point: [f32; 4]);
    /// The motion's slot `+0x48`, applyLinearImpulse.
    fn apply_linear_impulse(&mut self, impulse: [f32; 4]);
}

/// The body `body` of `world` as an action's target.
pub struct WorldTarget<'a> {
    pub world: &'a mut HavokWorld,
    pub body: usize,
}

impl ActionBody for WorldTarget<'_> {
    fn motion(&self) -> &Motion {
        self.world.motion(self.body)
    }
    fn in_world(&self) -> bool {
        self.world.entities.bodies[self.body].in_world()
    }
    fn gravity(&self) -> [f32; 4] {
        self.world.world.gravity
    }
    fn shape_aabb(&self) -> Option<Aabb> {
        self.world.narrowphase.body(self.body).shape.as_ref().map(|s| s.get_aabb(&IDENTITY_TRANSFORM, 0.0))
    }
    fn wake(&mut self) {
        self.world.activate(self.body);
    }
    fn apply_force(&mut self, dt: f32, force: [f32; 4], point: [f32; 4]) {
        self.world.motion_mut(self.body).apply_force_at(dt, force, point);
    }
    fn apply_linear_impulse(&mut self, impulse: [f32; 4]) {
        self.world.motion_mut(self.body).apply_linear_impulse(impulse);
    }
}

/// The record `FUN_00459200` hands the splash queue `FUN_004598F0` (0x2C bytes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplashRecord {
    /// `[owner + 0x10]`.
    pub owner: u32,
    /// The fastest wet point's velocity, world position and the box's quarter extents.
    pub velocity: [f32; 3],
    pub position: [f32; 3],
    pub quarter: [f32; 3],
    /// The body's mass.
    pub mass: f32,
}

/// The record `FUN_004591B0` hands the queue `FUN_00410DB0` (12 bytes: the owner's guid, 0, 0.0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SunkRecord {
    pub owner: u32,
}

/// What one applyAction sends the game.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BuoyancyEffects {
    /// The body's submerged fraction, which the action writes to `link + 0x50` (`0x458C06`) on every
    /// step that passes its `n ≥ 1` test, when the body has a link.
    pub fraction: Option<f32>,
    pub splash: Option<SplashRecord>,
    pub sunk: Option<SunkRecord>,
}

/// What `FUN_00457E30` takes besides its record, body and matrix.
struct PointInput {
    /// The action's `+0x2AC`.
    drag_scale: f32,
    /// The body's mass.
    mass: f32,
    /// `stepInfo + 0xC`.
    inv_dt: f32,
    /// The lowest corner of one octant under its centre (`FUN_00458910`).
    min_y: f32,
    /// One octant's volume.
    volume: f32,
    /// What `rcpps` gives for 1.0 ([`RCPPS_ONE_CAPTURE_CPU`]).
    rcpps_one: u32,
}

/// The buoyancy action's own fields (`+0x28`..`+0x2D4`).
#[derive(Clone, Debug, PartialEq)]
pub struct BuoyancyAction {
    /// `+0x28`: the sample records.
    pub records: [Record; RECORDS],
    /// `+0x2A8`: 0 from the constructor, 8 from init, −1 from init on a body without a shape.
    pub n: i32,
    /// `+0x2AC`.
    pub drag_scale: f32,
    /// `+0x2B0`: the mean submerged fraction of the records at the last full pass.
    pub fraction_average: f32,
    /// `+0x2B4`: the timer value at which flooding starts.
    pub sink_time: f32,
    /// `+0x2B8`: the dt of the steps that reached the force pass, summed.
    pub timer: f32,
    /// `+0x2BC`, `+0x2C0`.
    pub flood_rate: f32,
    pub flood_falloff: f32,
    /// `+0x2C4`: the step counter, which init starts at the owner's guid.
    pub counter: u32,
    /// `+0x2C8`: the full pass runs on even counters only, the cheap pass on odd ones.
    pub alternate: bool,
    /// `+0x2C9`: the sunk latch.
    pub sunk: bool,
    /// `+0x2CC`: half the diagonal of the shape's box, 0 until the first step.
    pub radius: f32,
    /// `+0x2D0`: the cached water height under the centre of mass.
    pub cache_height: f32,
    /// `+0x2D4`: the cache is refreshed at the next cull.
    pub cache_dirty: bool,
}

impl Default for BuoyancyAction {
    fn default() -> Self {
        Self::new()
    }
}

impl BuoyancyAction {
    /// The constructor `0x457740` after the base constructor `0x8E83A0(body, 0)`: `+0x2AC` =
    /// `[0xDFDDD8]`, `+0x2A8` = 0, `+0x2B0` = 0, `+0x2C4` = 0, `+0x2C8` = 1, `+0x2C9` = 0, `+0x2CC` = 0,
    /// `+0x2D4` = 1, `+0x2D0` = −1000. It writes neither the records nor `+0x2B4`..`+0x2C0`.
    pub fn new() -> BuoyancyAction {
        BuoyancyAction {
            records: [Record::ZERO; RECORDS],
            n: 0,
            drag_scale: f32::from_bits(DRAG_SCALE),
            fraction_average: 0.0,
            sink_time: 0.0,
            timer: 0.0,
            flood_rate: 0.0,
            flood_falloff: 0.0,
            counter: 0,
            alternate: true,
            sunk: false,
            radius: 0.0,
            cache_height: NO_WATER,
            cache_dirty: true,
        }
    }

    /// init `0x457800(guid)`: the counter starts at `guid`; a body without a shape (`shape_aabb`
    /// `None`) gets n = −1 and nothing else. Otherwise the box that has the body's inertia
    /// (`inertia_local` is the motion's getInertiaLocal, slot `+0x14`; `mass` its getMass
    /// `FUN_008DF470`) about the centre of the shape's own box (`shape_aabb`: getAabb at the identity
    /// with tolerance 0), its 8 octant centres, quarter extents and face areas; the `Buoyancy`
    /// component's five floats (`component`, in stream order: `Buoyancy`, `Drag`, `LeakBeginTime`,
    /// `LeakRate`, `TitanicEffect`; [`DEFAULT_COMPONENT`] without one); and `+0x2C8` = 0 when the
    /// body's link has an owner whose type (`owner_type`) is one of [`EVERY_STEP_TYPES`], else 1.
    pub fn init(&mut self, guid: u32, shape_aabb: Option<&Aabb>, inertia_local: &[[f32; 4]; 3], mass: f32, component: Option<[f32; 5]>, owner_type: Option<i32>) {
        self.counter = guid;
        let Some(aabb) = shape_aabb else {
            self.n = -1;
            return;
        };
        self.n = RECORDS as i32;
        let (mn, mx) = (aabb.min, aabb.max);
        let (ixx, iyy, izz) = (inertia_local[0][0], inertia_local[1][1], inertia_local[2][2]);
        let invm = div(1.0, mass);
        let size = |v: f32| if 0.0 > v { 0.0 } else { st(fsqrt(v)) };
        let y2 = mul(mul(add(sub(ixx, iyy), izz), invm), SIX);
        let dy = size(y2);
        let z2 = sub(mul(mul(invm, ixx), TWELVE), y2);
        let dz = size(z2);
        let x2 = sub(mul(mul(invm, izz), TWELVE), y2);
        let dx = size(x2);
        let k = f32::from_bits(HALF_EXTENT_PER_SIZE);
        let h = [mul(dx, k), mul(dy, k), mul(dz, k)];
        let mut q = [0.0f32; 3];
        let mut plus = [0.0f32; 3];
        let mut minus = [0.0f32; 3];
        for a in 0..3 {
            let c = mul(add(mx[a], mn[a]), 0.5);
            let (lo, hi) = (sub(c, h[a]), add(c, h[a]));
            q[a] = mul(sub(hi, lo), QUARTER);
            let c2 = mul(add(hi, lo), 0.5);
            plus[a] = add(c2, q[a]);
            minus[a] = add(sub(NEG_ZERO, q[a]), c2);
        }
        let b = component.unwrap_or(DEFAULT_COMPONENT);
        let area = [mul(mul(q[2], q[1]), 4.0), mul(mul(q[2], q[0]), 4.0), mul(mul(q[1], q[0]), 4.0)];
        let mut max_quarter = if q[0] > q[1] { q[0] } else { q[1] };
        if !(max_quarter > q[2]) {
            max_quarter = q[2];
        }
        for (i, r) in self.records.iter_mut().enumerate() {
            // (+,+,+) (−,+,+) (+,+,−) (−,+,−) (+,−,+) (−,−,+) (+,−,−) (−,−,−): `0x457ACF`–`0x457CA4`.
            let pick = |a: usize, negative: bool| if negative { minus[a] } else { plus[a] };
            r.local = [pick(0, i & 1 != 0), pick(1, i & 4 != 0), pick(2, i & 2 != 0)];
            r.quarter = q;
            r.area = area;
            r.max_quarter = max_quarter;
            r.buoyancy = b[0];
            r.drag = b[1];
            r.flood = 0.0;
            r.velocity = [0.0; 3];
        }
        self.flood_rate = b[3];
        self.sink_time = b[2];
        self.flood_falloff = b[4];
        self.timer = 0.0;
        self.alternate = !owner_type.is_some_and(|t| EVERY_STEP_TYPES.contains(&t));
    }

    /// applyAction `0x458AC0(stepInfo)` on the action's body `target`, whose link is `link` (`None`
    /// for a body without property `0x2001`).
    ///
    /// Errors, each a case the executable faults on or that is not read: `n` other than 8 at a step
    /// (init writes 8 or −1); a `D3DXVec3TransformCoord` whose w is not 1; and a body without a link
    /// reaching `0x458CCD`, where the executable reads `[link + 0x40]` with no null test.
    pub fn apply(&mut self, target: &mut dyn ActionBody, link: Option<&BuoyancyLink>, water: &dyn BuoyancyWater, info: &StepInfo) -> Result<BuoyancyEffects, String> {
        self.apply_with(target, link, water, info, RCPPS_ONE_CAPTURE_CPU)
    }

    /// [`Self::apply`] with `rcpps_one` as what `rcpps` gives for 1.0 in `D3DXVec3TransformCoord`
    /// ([`RCPPS_ONE_CAPTURE_CPU`]).
    pub fn apply_with(&mut self, target: &mut dyn ActionBody, link: Option<&BuoyancyLink>, water: &dyn BuoyancyWater, info: &StepInfo, rcpps_one: u32) -> Result<BuoyancyEffects, String> {
        let mut effects = BuoyancyEffects::default();
        if self.n < 1 {
            return Ok(effects);
        }
        if self.n != RECORDS as i32 {
            return Err(format!("buoyancy applyAction 0x458AC0 with n = {} at +0x2A8: init 0x457800 writes 8 or -1", self.n));
        }
        self.counter = self.counter.wrapping_add(1);
        let m = body_matrix(target.motion());
        let previous = self.fraction_average;
        let (fraction, depth) = self.sample(target, water, &m, rcpps_one)?;
        if link.is_some() {
            effects.fraction = Some(fraction);
        }
        if QUARTER > fraction {
            return Ok(effects);
        }
        if depth > EIGHT && self.sunk {
            return Ok(effects);
        }
        if self.alternate && (self.counter as i32) % 2 != 0 {
            if target.in_world() {
                cheap(target, info.delta_time);
            }
        } else {
            self.full(target, water, &m, info, rcpps_one)?;
        }
        self.flood(info.delta_time);
        let tenth = f32::from_bits(TENTH);
        if tenth > previous && self.fraction_average > tenth {
            effects.splash = self.splash(target, link);
        }
        // `comiss timer, sinkTime; jb`: also returns when unordered.
        if !(self.timer >= self.sink_time) || self.sunk {
            return Ok(effects);
        }
        let link = link.ok_or("buoyancy applyAction reaches 0x458CCD on a body without property 0x2001: the executable reads [link + 0x40] there with no null test")?;
        let Some(owner) = link.owner else { return Ok(effects) };
        // `FUN_004599D0` (a split to `FUN_00417270`) on the owner's type.
        if EVERY_STEP_TYPES.contains(&owner.type_id) {
            self.sunk = true;
            // `FUN_004591B0(body)`: the record goes out unless `u8 [owner + 0x15]` is set.
            if !owner.flag_15 {
                effects.sunk = Some(SunkRecord { owner: owner.guid });
            }
        }
        Ok(effects)
    }

    /// `FUN_00459410`: the body's submerged fraction and, through the out pointer, how far the
    /// water stands over the body's top (`depth`, 0 on every early return before `0x45981D`).
    fn sample(&mut self, target: &dyn ActionBody, water: &dyn BuoyancyWater, m: &Matrix, rcpps_one: u32) -> Result<(f32, f32), String> {
        let motion = target.motion();
        if self.radius > 0.0 && !self.near(motion, water) {
            return Ok((0.0, 0.0));
        }
        let Some(aabb) = target.shape_aabb() else { return Ok((0.0, 0.0)) };
        let (mn, mx) = (aabb.min, aabb.max);
        let h = [0, 1, 2].map(|a| mul(sub(mx[a], mn[a]), 0.5));
        if self.radius == 0.0 {
            self.radius = st(fsqrt(add(add(mul(h[2], h[2]), mul(h[1], h[1])), mul(h[0], h[0]))));
        }
        // The largest single projection of a half extent on the world's up axis, and its negative.
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for a in 0..3 {
            let v = mul(motion.rotation[a][1], h[a]);
            let nv = sub(NEG_ZERO, v);
            let mnv = if nv > v { v } else { nv };
            let mxv = if v > nv { v } else { nv };
            if lo > mnv {
                lo = mnv;
            }
            if mxv > hi {
                hi = mxv;
            }
        }
        let c = [0, 1, 2].map(|a| mul(add(mx[a], mn[a]), 0.5));
        let cw = d3dx_vec3_transform_coord(c, m, rcpps_one)?;
        let qy = add(cw[1], lo);
        let Some(hw) = water.full([cw[0], qy, cw[2]]) else { return Ok((0.0, 0.0)) };
        let span = sub(hi, lo);
        let depth = sub(hw, add(motion.translation[1], hi));
        if !(span > 0.0) {
            return Ok((0.0, depth));
        }
        let t = div(sub(hw, qy), span);
        Ok((if 0.0 > t { 0.0 } else if t > 1.0 { 1.0 } else { t }, depth))
    }

    /// The cull `FUN_00459380` with `FUN_00459860`: whether the body may be in water. A body whose
    /// last full pass averaged other than 0 is not culled; else the cached height under the centre of
    /// mass, refreshed on every 6th counter and when dirty by the first-wave query at height −1000,
    /// against the centre's height less the radius.
    fn near(&mut self, motion: &Motion, water: &dyn BuoyancyWater) -> bool {
        // `ucomiss; jnp`: a NaN average is "not zero".
        if self.fraction_average != 0.0 {
            return true;
        }
        let refresh = (self.counter as i32) % 6 == 0;
        let com = motion.com1;
        let py = add(com[1], sub(NEG_ZERO, self.radius));
        if refresh || self.cache_dirty {
            self.cache_height = water.first([com[0], NO_WATER, com[2]]).unwrap_or(NO_WATER);
            self.cache_dirty = false;
        }
        self.cache_height > py
    }

    /// The full pass `FUN_00458DD0`: each record's force (`FUN_00457E30`), the mean fraction, then
    /// every force whose squared length is above 0 applied at its record's world point after a wake.
    fn full(&mut self, target: &mut dyn ActionBody, water: &dyn BuoyancyWater, m: &Matrix, info: &StepInfo, rcpps_one: u32) -> Result<(), String> {
        self.fraction_average = 0.0;
        let q = self.records[0].quarter;
        let min_y = min_corner_y(q, m);
        let volume = mul(mul(mul(q[1], q[2]), q[0]), EIGHT);
        let n = self.n as usize;
        let mut forces = [[0.0f32; 3]; RECORDS];
        for i in 0..n {
            let input = PointInput { drag_scale: self.drag_scale, mass: target.motion().mass(), inv_dt: info.inv_delta_time, min_y, volume, rcpps_one };
            forces[i] = point_force(&mut self.records[i], target.motion(), water, m, &input)?;
            self.fraction_average = add(self.fraction_average, self.records[i].fraction);
        }
        self.fraction_average = div(self.fraction_average, n as f32);
        for i in 0..n {
            let f = forces[i];
            if add(add(mul(f[0], f[0]), mul(f[1], f[1])), mul(f[2], f[2])) > 0.0 {
                let w = self.records[i].world;
                target.wake();
                target.apply_force(info.delta_time, [f[0], f[1], f[2], 0.0], [w[0], w[1], w[2], 0.0]);
            }
        }
        Ok(())
    }

    /// Flooding `FUN_00458FF0`: the timer takes `dt`; once it has reached the sink time, the records
    /// in the order of their world heights (a bubble sort of at most n − 2 passes), from the first
    /// that is not exactly full, flood at a rate that falls off from the lowest upward.
    fn flood(&mut self, dt: f32) {
        self.timer = add(dt, self.timer);
        if !(self.timer >= self.sink_time) {
            return;
        }
        let n = self.n as usize;
        let mut order = [0usize; RECORDS];
        for (i, o) in order.iter_mut().enumerate() {
            *o = i;
        }
        if n as i32 - 1 > 1 {
            let mut pass = 1;
            let mut clean = false;
            while !clean {
                clean = true;
                for j in 0..n - 1 {
                    if self.records[order[j]].world[1] > self.records[order[j + 1]].world[1] {
                        order.swap(j, j + 1);
                        clean = false;
                    }
                }
                pass += 1;
                if pass >= n as i32 - 1 {
                    break;
                }
            }
        }
        // `ucomiss flood, 1.0; jp`: the first record whose flooding is not 1.0, a NaN among them.
        let Some(first) = (0..n).find(|&k| self.records[order[k]].flood != 1.0) else { return };
        let falloff = div(1.0, add(mul(self.flood_falloff, 4.0), 1.0));
        let mut weight = 1.0f32;
        for &i in &order[first..n] {
            let r = &mut self.records[i];
            let rate = mul(mul(mul(add(mul(self.fraction_average, QUARTER), weight), self.flood_rate), dt), f32::from_bits(FIFTH));
            r.flood = clamp01(add(rate, r.flood));
            weight = mul(falloff, weight);
        }
    }

    /// Vtable slot 11 of the action (`0x458270`, `ret 0x10`; ECX = the action, stack: the record `r`, the body, the
    /// out force, the step info): the force on one record's point. The point's world position (`0x88EA10` with the
    /// body's transform) goes to `r.world`, `r.fraction` to 0 and the force to 0; a point the water query
    /// (`FUN_00480440(point, &h, 1)`, `water`) does not report, or whose depth `(h − y) − minY` (`minY` the lowest
    /// corner of the record's quarter extents, `0x458910`) is not above 0, gets no force. Else the point's velocity
    /// (`0x412710`; to `r.velocity`) and its direction (`0x401630`); the share `t` of the octant under water is
    /// `depth / (minY · −2)` clamped to 0..1 (to `r.fraction`); drag on the flow-facing area by the speed capped at
    /// [`SPEED_CAP`], and buoyancy by `(1 − flood) · rho · t · volume · 980` times the record's scale (no flooding
    /// cut-off); the whole is scaled to length `f32(mass · invDt · 0.5)` when it is longer, with the root compared on the
    /// x87 stack.
    pub fn point_force_slot11(&self, r: &mut Record, motion: &Motion, water: &dyn BuoyancyWater, info: &StepInfo) -> [f32; 3] {
        let mut t: Transform = [0.0; 16];
        for k in 0..3 {
            t[4 * k..4 * k + 4].copy_from_slice(&motion.rotation[k]);
        }
        t[12..16].copy_from_slice(&motion.translation);
        let w = transform_position(&t, &[r.local[0], r.local[1], r.local[2], 0.0]);
        r.world = [w[0], w[1], w[2]];
        r.fraction = 0.0;
        let none = [0.0f32; 3];
        let Some(h) = water.full(r.world) else { return none };
        let m = body_matrix(motion);
        let min_y = min_corner_y(r.quarter, &m);
        let depth = sub(sub(h, w[1]), min_y);
        // `comiss depth, 0; jbe`: a NaN depth also returns.
        if depth.partial_cmp(&0.0) != Some(core::cmp::Ordering::Greater) {
            return none;
        }
        let v4 = motion.point_velocity([w[0], w[1], w[2], 0.0]);
        let v = [v4[0], v4[1], v4[2]];
        let n = normalise_401630(v);
        let speed = st(fsqrt(add(add(mul(v[2], v[2]), mul(v[1], v[1])), mul(v[0], v[0]))));
        r.velocity = v;
        let q = r.quarter;
        let volume = mul(mul(mul(q[2], q[1]), q[0]), EIGHT);
        let rot = &motion.rotation;
        let a0 = mul(abs_bits(add(add(mul(n[0], rot[0][0]), mul(n[2], rot[0][2])), mul(n[1], rot[0][1]))), r.area[0]);
        let a2 = mul(abs_bits(add(add(mul(rot[2][1], n[1]), mul(rot[2][2], n[2])), mul(rot[2][0], n[0]))), r.area[2]);
        let a1 = mul(abs_bits(add(add(mul(rot[1][1], n[1]), mul(rot[1][2], n[2])), mul(rot[1][0], n[0]))), r.area[1]);
        let area = add(add(a0, a2), a1);
        r.fraction = clamp01(div(depth, mul(min_y, NEG_TWO)));
        let submerged = mul(r.fraction, volume);
        let mass = motion.mass();
        let rho = st(fmul(fdiv(ld(mass), ld(volume)), ld(f32::from_bits(DENSITY))));
        let g1 = sub(1.0, r.flood);
        let up = mul(mul(mul(g1, rho), submerged), LIFT);
        let lateral = mul(up, 0.0);
        let x = fmul(ld(mass), ld(volume));
        let x = fmul(x, ld(HALF));
        let xf = st(x);
        let k1 = if x < 0.0 {
            0.0
        } else if xf > 1.0 {
            1.0
        } else {
            xf
        };
        let c5 = mul(mul(self.drag_scale, k1), HALF);
        let cap = f32::from_bits(SPEED_CAP);
        let sp = if 0.0 > speed {
            0.0
        } else if speed > cap {
            cap
        } else {
            speed
        };
        let drag = mul(mul(mul(mul(mul(sp, sp), c5), rho), area), DRAG);
        let nd = sub(NEG_ZERO, drag);
        let g = mul(g1, r.buoyancy);
        let mut f = [
            add(mul(g, lateral), mul(mul(n[0], nd), r.drag)),
            add(mul(up, g), mul(mul(n[1], nd), r.drag)),
            add(mul(lateral, g), mul(mul(n[2], nd), r.drag)),
        ];
        let limit = st(fmul(fmul(ld(mass), ld(info.inv_delta_time)), ld(HALF)));
        let mag2 = add(add(mul(f[0], f[0]), mul(f[1], f[1])), mul(f[2], f[2]));
        if fsqrt(mag2) > ld(limit) {
            let d = normalise_401630(f);
            f = [mul(limit, d[0]), mul(d[1], limit), mul(d[2], limit)];
        }
        f
    }

    /// The splash `FUN_00459200`: the fastest point among record 0 and the records more than a tenth
    /// under water; above 1 m/s, on a body whose link has an owner, the record for `FUN_004598F0`.
    fn splash(&self, target: &dyn ActionBody, link: Option<&BuoyancyLink>) -> Option<SplashRecord> {
        let v = self.records[0].velocity;
        let mut best = st(fsqrt(add(add(mul(v[0], v[0]), mul(v[1], v[1])), mul(v[2], v[2]))));
        let mut fastest = 0;
        for i in 1..self.n as usize {
            let r = &self.records[i];
            if r.fraction > f32::from_bits(TENTH) {
                let v = r.velocity;
                // The root stays on the x87 stack for the comparison (`0x4592B2`).
                let speed = fsqrt(add(add(mul(v[0], v[0]), mul(v[2], v[2])), mul(v[1], v[1])));
                if speed > ld(best) {
                    best = st(speed);
                    fastest = i;
                }
            }
        }
        if !(best > 1.0) {
            return None;
        }
        let owner = link?.owner?;
        let r = &self.records[fastest];
        Some(SplashRecord { owner: owner.guid, velocity: r.velocity, position: r.world, quarter: r.quarter, mass: target.motion().mass() })
    }
}

/// The matrix applyAction builds from its body: the rotation's three columns as rows with w = 0, then
/// the translation with w = 1.
fn body_matrix(motion: &Motion) -> Matrix {
    let (r, t) = (motion.rotation, motion.translation);
    [r[0][0], r[0][1], r[0][2], 0.0, r[1][0], r[1][1], r[1][2], 0.0, r[2][0], r[2][1], r[2][2], 0.0, t[0], t[1], t[2], 1.0]
}

/// `andps` with the mask `[0xBEAB80]` (0x7FFFFFFF): the sign bit cleared, a NaN's payload kept.
fn abs_bits(x: f32) -> f32 {
    f32::from_bits(x.to_bits() & 0x7FFF_FFFF)
}

/// `0x401630` (EDI = the vector, ESI = the result, EAX = ESI): the vector's direction. The root of
/// `(x² + y²) + z²` is `0x401740` (x87), a zero root gives the zero vector, else 1/f32(root) times each lane (x · inv for x,
/// inv · y and inv · z for the packed and scalar multiplies of the tail).
fn normalise_401630(v: [f32; 3]) -> [f32; 3] {
    let root = fsqrt(add(add(mul(v[0], v[0]), mul(v[1], v[1])), mul(v[2], v[2])));
    if root == 0.0 {
        return [0.0; 3];
    }
    let inv = div(1.0, st(root));
    [mul(v[0], inv), mul(inv, v[1]), mul(inv, v[2])]
}

/// `FUN_00458910(q, M)`: the lowest y of the 8 corners (±qx, ±qy, ±qz) through
/// `D3DXVec3TransformNormal`, in the order (+,+,+) (−,+,+) (+,−,+) (−,−,+) (+,+,−) (−,+,−) (+,−,−)
/// (−,−,−), from +FLT_MAX.
fn min_corner_y(q: [f32; 3], m: &Matrix) -> f32 {
    let n = q.map(|v| sub(NEG_ZERO, v));
    let mut lowest = f32::MAX;
    for i in 0..8 {
        let corner = [if i & 1 != 0 { n[0] } else { q[0] }, if i & 2 != 0 { n[1] } else { q[1] }, if i & 4 != 0 { n[2] } else { q[2] }];
        let y = d3dx_vec3_transform_normal(corner, m)[1];
        if lowest > y {
            lowest = y;
        }
    }
    lowest
}

/// `FUN_00457E30`: the force on one record's point. The point's world position and the record's
/// fraction are written first; a point over no water, or not under it, gets no force. Else drag
/// against the point's velocity, by the square of its speed up to [`SPEED_CAP`] and the octant's
/// area facing the flow, and buoyancy by the submerged share of the octant and what flooding leaves
/// of it; the whole capped at half the body's mass per step length.
fn point_force(r: &mut Record, motion: &Motion, water: &dyn BuoyancyWater, m: &Matrix, input: &PointInput) -> Result<[f32; 3], String> {
    let (mass, min_y, volume) = (input.mass, input.min_y, input.volume);
    let w = d3dx_vec3_transform_coord(r.local, m, input.rcpps_one)?;
    r.world = w;
    r.fraction = 0.0;
    let qy = add(w[1], min_y);
    let Some(hw) = water.full([w[0], qy, w[2]]) else { return Ok([0.0; 3]) };
    let depth = sub(hw, qy);
    if !(depth > 0.0) {
        return Ok([0.0; 3]);
    }
    let v = motion.point_velocity([w[0], w[1], w[2], 0.0]);
    let speed = st(fsqrt(add(add(mul(v[2], v[2]), mul(v[1], v[1])), mul(v[0], v[0]))));
    let inv = div(1.0, speed);
    r.velocity = [v[0], v[1], v[2]];
    let n = [mul(v[0], inv), mul(v[1], inv), mul(v[2], inv)];
    let d = [0, 1, 2].map(|k| add(add(mul(m[4 * k + 2], n[2]), mul(m[4 * k + 1], n[1])), mul(m[4 * k], n[0])).abs());
    let area = add(add(mul(d[1], r.area[1]), mul(d[0], r.area[0])), mul(d[2], r.area[2]));
    let t = clamp01(div(depth, mul(min_y, -2.0)));
    r.fraction = t;
    let submerged = mul(t, volume);
    let k1 = clamp01(mul(mul(mass, volume), 0.5));
    let rho = mul(div(mass, volume), f32::from_bits(DENSITY));
    let c5 = mul(mul(input.drag_scale, k1), 0.5);
    let cap = f32::from_bits(SPEED_CAP);
    let sp = if 0.0 > speed {
        0.0
    } else if speed > cap {
        cap
    } else {
        speed
    };
    let drag = mul(mul(mul(mul(mul(sp, sp), c5), rho), area), DRAG);
    let nd = sub(NEG_ZERO, drag);
    let mut f = [mul(mul(n[0], nd), r.drag), mul(mul(n[1], nd), r.drag), mul(mul(n[2], nd), r.drag)];
    if f32::from_bits(FLOODED) > r.flood {
        let g1 = sub(1.0, r.flood);
        let up = mul(mul(mul(g1, rho), submerged), LIFT);
        let z = mul(up, 0.0);
        let g = mul(r.buoyancy, g1);
        f = [add(mul(z, g), f[0]), add(mul(up, g), f[1]), add(mul(z, g), f[2])];
    }
    let mag2 = add(add(mul(f[2], f[2]), mul(f[1], f[1])), mul(f[0], f[0]));
    let limit = mul(mul(input.inv_dt, mass), 0.5);
    if mag2 > mul(limit, limit) {
        // `fdivr` at `0x45820E`: the quotient stays on the x87 stack for the three products.
        let root = fsqrt(mag2);
        let s = x87(ld(limit) / root, ld(limit), root);
        let scaled = |c: f32| st(x87(ld(c) * s, ld(c), s));
        f = [scaled(f[0]), scaled(f[1]), scaled(f[2])];
    }
    Ok(f)
}

/// The cheap pass `FUN_00458D10`: one linear impulse of f32(mass · dt · −0.8) (x87) times the
/// world's gravity on four lanes, after a wake.
fn cheap(target: &mut dyn ActionBody, dt: f32) {
    let g = target.gravity();
    let (mass, c) = (ld(target.motion().mass()), ld(f32::from_bits(CHEAP_GRAVITY)));
    let md = x87(mass * ld(dt), mass, ld(dt));
    let s = st(x87(md * c, md, c));
    let impulse = [mul(g[0], s), mul(g[1], s), mul(s, g[2]), mul(g[3], s)];
    target.wake();
    target.apply_linear_impulse(impulse);
}

/// Lane p2_physics_5: the exe's own bytes (`tests/fn_vectors/<va>.vec`) against the port's private `min_corner_y`.
#[cfg(test)]
mod fn_vectors_p2_physics_5 {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// `0x458910` (`FUN_00458910`), `min_corner_y`: the eight corners of the box (+-qx, +-qy, +-qz), each taken through
    /// `D3DXVec3TransformNormal` with the matrix, the lowest y from FLT_MAX. The exe's D3DX call runs the library's own
    /// code (`libraries: [d3dx9_36.dll]` from the mid-mission dump), and the port's transform is `d3dx_vec3_transform_normal`.
    /// The result (XMM0 as f32) is compared bit for bit.
    #[test]
    fn fn_00458910_min_corner_y() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/00458910.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00458910"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert_eq!(v.cases.len(), 310);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let q = [0, 4, 8].map(|o| f32::from_bits(word(&c.inputs[0], o)));
            let mut m: Matrix = [0.0; 16];
            for (i, e) in m.iter_mut().enumerate() {
                *e = f32::from_bits(word(&c.inputs[1], 4 * i));
            }
            let got = min_corner_y(q, &m);
            let exe = word(&c.outputs[0], 0);
            assert!(same_bits(exe, got.to_bits()), "case {} the lowest corner y (q {q:?}): exe {exe:#010x}, port {:#010x}", c.index, got.to_bits());
        }
    }

    /// The one allowance of BRIEF_LANE.md "The NaN an invalid operation gives": the exe's `0xFFC00000` (x86 gives it for an
    /// invalid operation) against the port's `0x7FC00000` (the arm64 test machine gives that for the same Rust) compare
    /// equal. Every other pair is a difference.
    fn same_bits(exe: u32, port: u32) -> bool {
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }
}

#[cfg(test)]
mod fn_vectors {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// The image the vectors were recorded from (`game-files/canonical/dumps/mercs2_unpacked.exe`).
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// `0x458FF0` (flood), tested-agrees. The exe (fastcall, the object in edx, `dt` in xmm6) adds dt to the timer at
    /// +0x2B8; when sink (+0x2B4) <= timer it sorts the records by their world y (+0x4C + 0x50 i) and floods them from the
    /// first whose flood (+0x44 + 0x50 i) is not 1.0. The port's `flood` runs on the same object (n in 1..8, the caller's
    /// gate; the records' flood and world y; the fraction average, sink, flood rate and falloff). Compared bit for bit on
    /// every returned row: the timer word, the eight record flood words, and every other object word against its input
    /// (the exe writes no other word). The sNaN rule applies on rows with a signalling input; the invalid-operation pair
    /// is the one the brief allows (exe 0xFFC00000, port 0x7FC00000).
    #[test]
    fn fn_00458ff0_flood() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/458ff0.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00458ff0"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len()), (201, 201), "every row returns");
        let word = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"));
        let is_nan = |x: u32| (x & 0x7F80_0000) == 0x7F80_0000 && (x & 0x007F_FFFF) != 0;
        let (mut flooding, mut waiting) = (0, 0);
        for c in ok {
            let (obj, dt_in) = (&c.inputs[0], &c.inputs[1]);
            let dt = f32::from_bits(word(dt_in, 0));
            let mut action = BuoyancyAction::new();
            action.n = word(obj, 0x2A8) as i32;
            for i in 0..RECORDS {
                let (flood, world_y) = (f32::from_bits(word(obj, 0x44 + 0x50 * i)), f32::from_bits(word(obj, 0x4C + 0x50 * i)));
                action.records[i] = Record { flood, world: [0.0, world_y, 0.0], ..Record::ZERO };
            }
            action.fraction_average = f32::from_bits(word(obj, 0x2B0));
            action.sink_time = f32::from_bits(word(obj, 0x2B4));
            action.timer = f32::from_bits(word(obj, 0x2B8));
            action.flood_rate = f32::from_bits(word(obj, 0x2BC));
            action.flood_falloff = f32::from_bits(word(obj, 0x2C0));
            // The floats the exe reads: dt, the timer, sink, the fraction average, the rate, falloff and the records' words.
            let mut float_words = vec![word(dt_in, 0), word(obj, 0x2B0), word(obj, 0x2B4), word(obj, 0x2B8), word(obj, 0x2BC), word(obj, 0x2C0)];
            float_words.extend((0..RECORDS).flat_map(|i| [word(obj, 0x44 + 0x50 * i), word(obj, 0x4C + 0x50 * i)]));
            let snan = float_words.iter().any(|&x| is_nan(x) && (x & 0x0040_0000) == 0);
            let norm = |x: u32| if snan && is_nan(x) { x | 0x0040_0000 } else { x };
            let same = |port: u32, exe: u32| norm(port) == norm(exe) || (norm(exe) == 0xFFC0_0000 && norm(port) == 0x7FC0_0000);

            let exe_out = &c.outputs[0];
            // The rows that reach the flood pass: sink <= timer after the add (the exe's `fcomp` at 0x458FF0 + 0x14).
            let fires = dt + action.timer >= action.sink_time;
            action.flood(dt);
            assert!(same(action.timer.to_bits(), word(exe_out, 0x2B8)), "case {}: the timer: port {:#010x}, exe {:#010x}", c.index, action.timer.to_bits(), word(exe_out, 0x2B8));
            for i in 0..RECORDS {
                let (port, exe) = (action.records[i].flood.to_bits(), word(exe_out, 0x44 + 0x50 * i));
                assert!(same(port, exe), "case {}: record {i} flood: port {port:#010x}, exe {exe:#010x}", c.index);
            }
            for at in (0..0x690).step_by(4) {
                if at == 0x2B8 || (0..RECORDS).any(|i| at == 0x44 + 0x50 * i) {
                    continue;
                }
                assert_eq!(word(exe_out, at), word(obj, at), "case {}: the word at +{at:#x} is not written by the exe", c.index);
            }
            if fires {
                flooding += 1;
            } else {
                waiting += 1;
            }
        }
        assert!(flooding > 0 && waiting > 0, "rows that flood ({flooding}) and rows that wait ({waiting}) both occur");
    }
}
