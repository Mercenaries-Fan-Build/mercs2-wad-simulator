//! The boat actor (pc-v10 vtable `0xBA9340`, 0x244 bytes): what a `_BoatPhysics` record does to a
//! floating rigid body each physics step.
//!
//! `applyAction` (`FUN_00447260`) runs thrust (`FUN_00447350`), steering (`FUN_00447F00`), the
//! flotation springs (`FUN_004477A0`) and drag (`FUN_00448210`), in that order, on the step's `dt`,
//! and does nothing for a `dt` under 1e-4. The pre-step (`FUN_00446BD0`) runs before it. Every
//! impulse carries `dt`; the smoothed states advance in 1/60 s steps ([`smooth`]).
//!
//! The body is Havok's ([`mercs2_physics::hkp`]): built from the model's `PHY2` by CreatePhysics
//! (`mercs2_physics::hkp::body::create_physics`) and set up by the hull setup `FUN_00446930`
//! ([`Boat::from_body`]); it is an entity of the Havok world (`mercs2_physics::hkp::HavokWorld`), which
//! holds its motion, and the actor is the world's action on it ([`crate::boat_havok`]). The action's
//! impulses go through the motion's virtuals as the executable's
//! do (slot `+0x48` applyLinearImpulse, `+0x4C` applyPointImpulse for the four springs, `+0x50`
//! applyAngularImpulse, `+0x44` setAngularVelocity, `+0x40` setLinearVelocity), each after the wake
//! `FUN_008DDA50` ([`BoatBody`]), and the island's step gives the body gravity, damping, its limits,
//! its contacts and its move.
//!
//! Every function here is its listing's operation order and width: scalar SSE `f32`
//! ([`mercs2_physics::hkp::sse`]) where the listing has `addss` / `mulss`, x87 at 53 bits
//! ([`mercs2_physics::hkp::x87`]) rounded to a float only where the listing stores one, and each
//! comparison in the direction of its `comiss` and jump, so a NaN goes where the executable's goes.
//! The gate `boat_gate` runs each against the executable's own bytes.
//!
//! The body's forward is its local +Z, its side +X, its up +Y: the three columns of the motion's
//! rotation (`body + 0x100`, `+0xE0`, `+0xF0`). Speeds the record gives are km/h: the body's m/s are
//! multiplied by 3.6 (`0xBA8734`) before they meet one.

use glam::{Quat, Vec3};
use mercs2_formats::boat_physics::BoatPhysics;
use mercs2_physics::hkp::body::{d3dx_vec3_transform_coord, BuiltBody, Matrix, WorldBody, IDENTITY_TRANSFORM, RCPPS_ONE_CAPTURE_CPU};
pub use mercs2_physics::hkp::ground::GroundAnswer;
use mercs2_physics::hkp::sse::{add, div, mul, sub};
use mercs2_physics::hkp::x87::{fadd, fdiv, fmul, fsqrt, fsub, ld, st};
use mercs2_physics::hkp::{self, Motion};

/// m/s to km/h (`0xBA8734`).
pub const KMH: f32 = 3.6;
/// A tank's or a boat's thrust is its engine-curve value times its torque times this (`0xB984A8`).
pub const THRUST_SCALE: f32 = 200.0;
/// The steering impulse's scale (`0xB9C174`).
pub const STEER_SCALE: f32 = 10.0;
/// `applyAction` skips a step shorter than this (`0xB977F8`); the steering reads a turn input whose
/// square is under it as let go.
pub const EPSILON: f32 = 1e-4;
/// Seconds after a contact during which `EngineTorqueMultiAtCollision` scales the thrust (`0xBA904C`).
pub const COLLISION_WINDOW: f32 = 0.125;
/// The share of `AirCtrlSteering` the steering keeps out of the water with nothing touching the hull
/// (`0xB92B58`).
pub const AIR_STEER: f32 = 0.1;

/// The smoother every inertia field feeds (`FUN_00714D90`): each whole 1/60 s of `dt` moves `x` to
/// `target` keeping `k` of the error, and what is left of `dt` blends in that share of one more
/// step. A `dt` over 16.67 s jumps to the target, or stays for a `k` over 0.9999.
pub fn smooth(x: f32, target: f32, k: f32, dt: f32) -> f32 {
    mercs2_core::retention::smooth(x, target, k, dt)
}

/// A vector the hull setup hands the motion: its three lanes and w = 0.
fn v4(v: Vec3) -> [f32; 4] {
    v.extend(0.0).to_array()
}

/// `1.0 > x ? x : 1.0` (`comiss` with 1.0, then `jbe` to the 1.0): a NaN gives 1.0.
fn under_one(x: f32) -> f32 {
    if 1.0 > x {
        x
    } else {
        1.0
    }
}

/// `0.0 > x ? 0.0 : (x > 1.0 ? 1.0 : x)` (two `comiss`): a NaN passes through.
fn clamp01(x: f32) -> f32 {
    if 0.0 > x {
        0.0
    } else if x > 1.0 {
        1.0
    } else {
        x
    }
}

/// The body of the boat's action (`hkpUnaryAction` `+0x18`) as the action reads and drives it.
pub trait BoatBody {
    /// The body's motion (`body + 0xD0`).
    fn motion(&self) -> &Motion;
    /// The wake `FUN_008DDA50(body)`, which the action calls before each of the calls below.
    fn wake(&mut self);
    /// The motion's slot `+0x40`, setLinearVelocity.
    fn set_linear_velocity(&mut self, v: [f32; 4]);
    /// The motion's slot `+0x44`, setAngularVelocity.
    fn set_angular_velocity(&mut self, w: [f32; 4]);
    /// The motion's slot `+0x48`, applyLinearImpulse.
    fn apply_linear_impulse(&mut self, impulse: [f32; 4]);
    /// The motion's slot `+0x4C`, applyPointImpulse(impulse, point).
    fn apply_point_impulse(&mut self, impulse: [f32; 4], point: [f32; 4]);
    /// The motion's slot `+0x50`, applyAngularImpulse.
    fn apply_angular_impulse(&mut self, impulse: [f32; 4]);
}

/// What a boat's pre-step reads of the world around it.
pub trait BoatWorld {
    /// The waterline query `FUN_00480440(point, &height, 1)` on `point` (x, y, z), as the pre-step
    /// calls it (`0x446EA5`) and its patch sampler does (`0x447729`): the height it wrote when it
    /// answers true, which it does for a point at or under the surface (`0x48055E`). `None` is its
    /// false: no water over the point, or the point above the surface; neither call site reads the
    /// height then.
    fn water(&self, point: [f32; 3]) -> Option<f32>;
    /// The ground query `FUN_004423A0(x, z, &h, &n)` as the pre-step calls it (`0x446E43`, with the
    /// body's x and z): its AL, the h and the normal it wrote (`mercs2_physics::hkp::ground`: a ray
    /// cast straight down, from 1000 over the cell's origin to 1000 under it, through the collision
    /// shape of the 400 m terrain cell the place is in, and of up to three neighbours when that
    /// misses). An error is a cast the port does not cover.
    fn ground(&self, x: f32, z: f32) -> Result<GroundAnswer, String>;
}

/// The height both queries stand in for when they find nothing (`0xBEAA50`).
const NO_HEIGHT: f32 = f32::MIN;
/// How far under a place the pre-step puts its water query's point (`0xB92870`): the body's place
/// (`0x446E7F`) and each spring's patch (`0x447207`).
const QUERY_DROP: f32 = 100.0;
/// A spring's water height before its patch has found water (`0xBEAAE8`).
const NO_WATER: f32 = -100.0;
/// The gravity the boat's out-of-water factors scale (`0xBEB438`).
pub const EXTRA_GRAVITY: f32 = 9.8;
/// The share of its error the in-water factor gives up each 1/60 s (`0xBEAE30`, `D0 CC 4C 3D`).
const IN_WATER_GAIN: f32 = f32::from_bits(0x3D4C_CCD0);
/// The squared error under which the in-water factor takes its target (`0xBEB440`, `3B 76 C6 2E`).
const IN_WATER_SNAP: f32 = f32::from_bits(0x2EC6_763B);
/// The smoother's sub-step (`0xBCD278`), the steps in a second (`0xBEAA70`) and the `dt` past which it
/// jumps (`0xBEAA78`), which the in-water factor's inlined copy reads too (`0x447D2F`–`0x447DBB`).
const SMOOTH_STEP: f32 = f32::from_bits(0x3C88_8889);
const SMOOTH_RATE: f32 = f32::from_bits(0x426F_FFFF);
const SMOOTH_JUMP: f32 = f32::from_bits(0x4185_5556);
/// The reciprocal of the seconds over which the stabilisation fades once nothing has touched the hull
/// for 1.5 s (`0xBEB43C`, `AB AA AA 3E`).
const AIRBORNE_FADE: f32 = f32::from_bits(0x3EAA_AAAB);
/// The seconds of contact, or without one, that end the collision stabilisation (`0xB9854C`).
const STABILISE_AFTER: f32 = 0.2;
/// What the stabilisation keeps of its share each 1/60 s once it ends (`0xBB3E44`).
const STABILISE_INERTIA: f32 = 0.9;
/// The time self-righting is worked out over, whatever the step (`0xBBC7EC`).
const RIGHTING_OVER: f32 = 0.25;

/// The executable's sine table (`0xCF2900`, 8192 entries a turn) at an angle, as the hull setup reads
/// it (`0x446A91`–`0x446B0B`): the entry `cvttss2si(angle·(8192 / 2π) + 0.5) & 0x1FFF`, with 8192.0 at
/// `0xBEA9A8` and 2π at `0xD69BA4`. A sum `cvttss2si` cannot hold gives its `0x80000000`, entry 0.
fn table_sin(angle: f32) -> f32 {
    let x = add(mul(angle, div(8192.0, std::f32::consts::TAU)), 0.5);
    let i = if (-2_147_483_648.0..2_147_483_648.0).contains(&x) { x as i32 as u32 } else { 0x8000_0000 };
    mercs2_core::sine::sine(i)
}

/// One of the four flotation springs (actor `+0x16C`, 0x34 bytes each): a corner of the hull's box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    /// `+0x00`: the smoothed water height.
    pub water: f32,
    /// `+0x04`: the patch found water.
    pub found: bool,
    /// `+0x08`: the highest water over the patch.
    pub raw: f32,
    /// `+0x0C`, `+0x10`: how far the roll and pitch states lift this corner's water.
    pub roll: f32,
    pub pitch: f32,
    /// `+0x14`, `+0x20`: where the spring starts in the body, at rest and at `MaxSpeed`.
    pub lo: Vec3,
    pub hi: Vec3,
    /// `+0x2C`, `+0x30`: the way from the corner to the hull's middle along X and Z.
    pub inward: (f32, f32),
}

/// A boat: its record and the actor's state. The rigid body is the Havok world's ([`BoatHavok`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Boat {
    pub physics: BoatPhysics,
    /// The collision shape's box in the body's frame: its getAabb at the identity with tolerance 0
    /// (`0x446944`–`0x446955`).
    pub box_min: Vec3,
    pub box_max: Vec3,
    /// The centre of mass in the body's frame: the box's centre moved by `CenterOfMassOffset`
    /// (`0x446B74`).
    pub com: Vec3,
    pub drive: DriveState,
    /// `+0x110`, `+0x114`: the roll and pitch states.
    pub roll: f32,
    pub pitch: f32,
    /// `+0x118`: the share of its roll rate the hull gives up each step.
    pub stabilise: f32,
    /// `+0x15C`, `+0x160`: the terrain and water heights under the body.
    pub ground: f32,
    pub water: f32,
    /// `+0x240`: seconds of self-righting left.
    pub righting: f32,
    /// The contact listener's `+0x14`: seconds something has been touching the hull.
    pub in_contact: f32,
    pub springs: [Spring; 4],
}

impl Boat {
    /// The boat of `physics` on the body CreatePhysics built for it (`built`, one body of the boat's
    /// model), with the hull setup `FUN_00446930` (`boat/float_spec.md` §B) and the actor
    /// constructor's body writes (`FUN_004465E0`):
    ///
    /// - the box: the body shape's getAabb at the identity `0xBF65A0` with tolerance 0;
    /// - the four spring records and their roll and pitch coefficients from it ([`Self::with_box`]);
    /// - the centre of mass: per axis `CenterOfMassOffset + (min + max)·0.5` (SSE, `0x446B74`–
    ///   `0x446BC3`), set through setCenterOfMassLocal `0x8D5290`;
    /// - the friction `HullFriction` (setFriction `0x8D4C30` from `0x446920`);
    /// - the contact listener `0x446460` with process-contact delay 0 ([`BoatHavok::new`]).
    ///
    /// The body's shape as its collidable root ([`BuiltBody::shape`]'s `to_root_shape`: a list or a bare
    /// convex shape). The body becomes an entity of a Havok world, and the actor its action, in
    /// [`BoatHavok::new`](crate::boat_havok::BoatHavok::new).
    pub fn from_body(physics: BoatPhysics, mut built: BuiltBody) -> Result<(Boat, WorldBody), String> {
        let shape = built.shape.as_ref().ok_or("the boat's body has no shape")?;
        let a = shape.get_aabb(&IDENTITY_TRANSFORM, 0.0)?;
        let (box_min, box_max) = (Vec3::new(a.min[0], a.min[1], a.min[2]), Vec3::new(a.max[0], a.max[1], a.max[2]));
        let com = (box_min + box_max) * 0.5 + Vec3::from(physics.center_of_mass_offset);
        built.set_center_of_mass_local(v4(com))?;
        built.body.material.friction = physics.hull_friction;
        let body = built.into_world_body()?.ok_or("the boat's body has no shape")?;
        Ok((Boat::with_box(physics, box_min, box_max), body))
    }

    /// The actor of `physics` on a body whose collision shape fills `box_min`..`box_max` (the spring
    /// records and coefficients of `FUN_00446930`, and the centre of mass in the body's frame, which
    /// the body's comLocal is). The actor constructor's initial states (`FUN_004465E0`).
    pub fn with_box(physics: BoatPhysics, box_min: Vec3, box_max: Vec3) -> Boat {
        let (lo_y, hi_y) = (physics.spring_lo_speed_start_offset, physics.spring_hi_speed_start_offset);
        let roll = 0.5 * (box_max.x - box_min.x) * table_sin(physics.roll_from_turning);
        let pitch = (box_max.z - box_min.z) * table_sin(physics.pitch_from_acceleration);
        let spring = |x: f32, z: f32, roll: f32, pitch: f32, inward: (f32, f32)| Spring {
            water: NO_WATER,
            found: false,
            raw: NO_WATER,
            roll,
            pitch,
            lo: Vec3::new(x, lo_y, z),
            hi: Vec3::new(x, hi_y, z),
            inward,
        };
        let com = (box_min + box_max) * 0.5 + Vec3::from(physics.center_of_mass_offset);
        Boat {
            physics,
            box_min,
            box_max,
            com,
            drive: DriveState::default(),
            roll: 0.0,
            pitch: 0.0,
            stabilise: 0.0,
            ground: NO_HEIGHT,
            water: NO_HEIGHT,
            righting: 0.0,
            in_contact: 0.0,
            springs: [
                spring(box_min.x, box_max.z, roll, pitch, (1.0, -1.0)),
                spring(box_max.x, box_max.z, -roll, pitch, (-1.0, -1.0)),
                spring(box_min.x, box_min.z, roll, 0.0, (1.0, 1.0)),
                spring(box_max.x, box_min.z, -roll, 0.0, (-1.0, 1.0)),
            ],
        }
    }

    /// The pre-step (`FUN_00446BD0(dt, full)`, the action's slot 9) with the D3DX import's reciprocal
    /// of 1.0 as [`RCPPS_ONE_CAPTURE_CPU`]. `body` is the body's motion.
    pub fn pre_step(&mut self, body: &Motion, input: &BoatInput, world: &dyn BoatWorld, dt: f32, full: bool) -> Result<(), String> {
        self.pre_step_with(body, input, world, dt, full, RCPPS_ONE_CAPTURE_CPU)
    }

    /// The pre-step (`FUN_00446BD0(dt, full)`): the pitch and roll states; then, when `full` is set,
    /// the terrain and water heights under the body and each spring's patch of water. The game's
    /// walker `FUN_00416AD0` passes `full` = (substep index == 0) (`0x416AD7`–`0x416B0C`): the queries
    /// run on a frame's first physics substep only. `rcpps_one` is what `rcpps` gives for 1.0 in the
    /// D3DX import ([`RCPPS_ONE_CAPTURE_CPU`]).
    ///
    /// The executable also writes the actor's `+0x164` here from the shape's box in the world
    /// (`0x446EBA`–`0x446F21`); nothing in the image reads that field, and it is not kept.
    pub fn pre_step_with(&mut self, body: &Motion, input: &BoatInput, world: &dyn BoatWorld, dt: f32, full: bool, rcpps_one: u32) -> Result<(), String> {
        let p = self.physics;
        let [c0, c1, c2] = body.rotation;
        let (pos, v) = (body.translation, body.linear_velocity);
        // `0x446CD1`–`0x446D20`: (vx² + vz²) + vy², the x87 root times 3.6, rounded once.
        let kmh = st(fmul(fsqrt(add(add(mul(v[0], v[0]), mul(v[2], v[2])), mul(v[1], v[1]))), ld(KMH)));
        let a = under_one(div(kmh, p.low_speed_limit));
        let at_cap = under_one(div(kmh, p.max_speed));

        // `0x446D59`–`0x446DD4`: the pitch state rises at `PitchUpSpeed` and falls with its inertia.
        // `comiss target, state; jb`: an unordered pair takes the smoother.
        let target = mul(sub(1.0, self.drive.handbrake), input.throttle);
        self.pitch = if target >= self.pitch {
            let limit = add(mul(p.pitch_up_speed, dt), self.pitch);
            if target > limit {
                limit
            } else {
                target
            }
        } else {
            smooth(self.pitch, target, p.pitch_down_inertia, dt)
        };
        // `0x446DC9`–`0x446E16`.
        self.roll = smooth(self.roll, mul(mul(sub(1.0, mul(p.high_speed_steer_loss, at_cap)), self.drive.steer), a), p.roll_inertia, dt);
        if !full {
            return Ok(());
        }

        // `0x446E24`–`0x446E65`: the terrain under the body. The h the query wrote is stored whatever
        // its AL (`0x446E53`) and replaced by `NO_HEIGHT` on AL = 0 (`0x446E5D`); the normal it wrote
        // (`[esp+0x90]`) is not read before `0x44712B` overwrites that slot.
        let ground = world.ground(pos[0], pos[2])?;
        self.ground = ground.h;
        if !ground.al {
            self.ground = NO_HEIGHT;
        }
        // `0x446E6D`–`0x446EB6`: the water under the body's place dropped by `QUERY_DROP`; `NO_HEIGHT`
        // on the query's false.
        self.water = world.water([pos[0], sub(pos[1], QUERY_DROP), pos[2]]).unwrap_or(NO_HEIGHT);

        // `0x446F29`–`0x446FDC`: the patch's width and length are the distances between the spring
        // records' rest points, (dx² + dz²) + dy² through the x87 root.
        let apart = |a: Vec3, b: Vec3| {
            let (dx, dy, dz) = (sub(a.x, b.x), sub(a.y, b.y), sub(a.z, b.z));
            st(fsqrt(add(add(mul(dx, dx), mul(dz, dz)), mul(dy, dy))))
        };
        let width = apart(self.springs[1].lo, self.springs[0].lo);
        let length = apart(self.springs[0].lo, self.springs[2].lo);
        let rest = sub(1.0, at_cap);
        // `0x446C00`–`0x446C91`: the rows the D3DX import multiplies by.
        let matrix: Matrix = [c0[0], c0[1], c0[2], 0.0, c1[0], c1[1], c1[2], 0.0, c2[0], c2[1], c2[2], 0.0, pos[0], pos[1], pos[2], 1.0];
        // `cmp`, `jle` on the signed counts.
        let (nx, nz) = (p.num_samples_per_spring_x as i32, p.num_samples_per_spring_z as i32);
        for s in &mut self.springs {
            // `0x44701C`–`0x447081`: lo·(1 − s) + hi·s, placed by `D3DXVec3TransformCoord`.
            let (lo, hi) = (s.lo.to_array(), s.hi.to_array());
            let local = [0, 1, 2].map(|c| add(mul(lo[c], rest), mul(hi[c], at_cap)));
            let at = d3dx_vec3_transform_coord(local, &matrix, rcpps_one)?;
            // `0x447086`–`0x4471CB`: a step is (((row · 0.5) · extent) · inward) · 1/(n − 1); with one
            // sample or none the sampler is handed the row itself.
            let step = |row: [f32; 4], extent: f32, inward: f32, n: i32| {
                if n > 1 {
                    let scale = div(1.0, (n - 1) as f32);
                    let t = [0, 1, 2].map(|c| mul(mul(mul(row[c], 0.5), extent), inward));
                    [mul(scale, t[0]), mul(t[1], scale), mul(t[2], scale)]
                } else {
                    [row[0], row[1], row[2]]
                }
            };
            let (step_x, step_z) = (step(c0, width, s.inward.0, nx), step(c2, length, s.inward.1, nz));
            let from = [at[0], sub(at[1], QUERY_DROP), at[2]];
            // `FUN_00447650`: the highest water over the grid, i over x outside j over z, each point
            // (from + step_x·i) + step_z·j.
            let mut highest = NO_HEIGHT;
            for i in 0..nx.max(0) {
                for j in 0..nz.max(0) {
                    let (fi, fj) = (i as f32, j as f32);
                    let q = [0, 1, 2].map(|c| add(add(from[c], mul(step_x[c], fi)), mul(step_z[c], fj)));
                    if let Some(h) = world.water(q) {
                        // `comiss`, `ja` (`0x447740`): the held height stays only when it is above.
                        highest = if highest > h { highest } else { h };
                    }
                }
            }
            // `0x447776`: found is the held height not being `NO_HEIGHT`.
            s.raw = highest;
            s.found = highest != NO_HEIGHT;
        }
        Ok(())
    }

    /// The flotation springs (`FUN_004477A0`): each corner in the water is pushed up by how deep it
    /// is and held back by how fast it rises, and the hull's in-water factor follows.
    pub fn springs(&mut self, body: &mut dyn BoatBody, dt: f32, rcpps_one: u32) -> Result<(), String> {
        let p = self.physics;
        let m = body.motion();
        let [c0, c1, c2] = m.rotation;
        let (pos, com, v, w, mass) = (m.translation, m.com1, m.linear_velocity, m.angular_velocity, m.mass());
        let matrix: Matrix = [c0[0], c0[1], c0[2], 0.0, c1[0], c1[1], c1[2], 0.0, c2[0], c2[1], c2[2], 0.0, pos[0], pos[1], pos[2], 1.0];
        // `0x4478FE`–`0x447937`: the forward speed's share of `MaxSpeed`, ((vx·fx + vz·fz) + vy·fy)·3.6.
        let t = if p.max_speed > EPSILON { clamp01(div(mul(add(add(mul(v[0], c2[0]), mul(v[2], c2[2])), mul(v[1], c2[1])), KMH), p.max_speed)) } else { 0.0 };
        let rest = sub(1.0, t);
        let strength = add(mul(p.spring_lo_speed_strength, rest), mul(p.spring_hi_speed_strength, t));
        let dampening = add(mul(p.spring_lo_speed_dampening, rest), mul(p.spring_hi_speed_dampening, t));
        let lo_length = above_zero(sub(p.spring_lo_speed_start_offset, p.spring_lo_speed_end_offset));
        let hi_length = above_zero(sub(p.spring_hi_speed_start_offset, p.spring_hi_speed_end_offset));
        let length = add(mul(rest, lo_length), mul(hi_length, t));

        // Each spring's impulse and the point it acts at.
        let mut pushes = [([0.0_f32; 3], [0.0_f32; 3]); 4];
        let mut in_water = 0.0_f32;
        for (s, push) in self.springs.iter_mut().zip(&mut pushes) {
            // `0x4479EE`–`0x447A53`.
            let (lo, hi) = (s.lo.to_array(), s.hi.to_array());
            let local = [0, 1, 2].map(|c| add(mul(lo[c], rest), mul(hi[c], t)));
            let placed = d3dx_vec3_transform_coord(local, &matrix, rcpps_one)?;
            // `0x447A5C`–`0x447AA4`: the spring's end is under its start by the length along the up.
            let end = sub(placed[1], mul(c1[1], length));
            // `0x447AA8`–`0x447B04`: the impulse acts at the corner's X and Z about the centre of mass.
            let at = [
                add(add(mul(local[0], c0[0]), com[0]), mul(c2[0], local[2])),
                add(add(mul(c0[1], local[0]), com[1]), mul(c2[1], local[2])),
                add(add(mul(c0[2], local[0]), com[2]), mul(c2[2], local[2])),
            ];
            if !s.found {
                s.water = NO_WATER;
                *push = ([0.0; 3], at);
                continue;
            }
            // `ucomiss`, `jp`: only a height equal to `NO_WATER` takes the raw height at once.
            s.water = if s.water == NO_WATER { s.raw } else { smooth(s.water, s.raw, p.spring_water_smoothing, dt) };
            // `0x447B72`–`0x447B98`.
            let depth = sub(add(add(mul(s.pitch, self.pitch), mul(s.roll, self.roll)), s.water), end);
            let share = if length > EPSILON { clamp01(div(above_zero(depth), length)) } else { 0.0 };
            // `0x447BD6`–`0x447C43`: the spring, the point's rise (ωz·rx − rz·ωx) + vy, the damper.
            let spring = mul(depth, strength);
            let rising = add(sub(mul(w[2], sub(at[0], com[0])), mul(sub(at[2], com[2]), w[0])), v[1]);
            let damper = mul(mul(rising, share), dampening);
            let spring = if 0.0 > spring { 0.0 } else { spring };
            // `0x447C51`–`0x447C77`: (mass·(spring − damper))·dt on the x87 stack, compared with 0
            // before it is rounded.
            let j = fmul(fmul(ld(mass), fsub(ld(spring), ld(damper))), ld(dt));
            let j = stored_unless_negative(j);
            let beside = mul(j, 0.0);
            *push = ([beside, j, beside], at);
            in_water = add(share, in_water);
        }

        // `0x447CF6`–`0x447DBB`: the in-water factor follows 1 while a spring is wet and the water is
        // over the terrain, else 0.
        let target = if mul(in_water, 0.25) > 0.0 && self.water > self.ground { 1.0 } else { 0.0 };
        self.drive.in_water = in_water_step(self.drive.in_water, target, dt);

        // `0x447DC3`–`0x447EEF`: the springs never change how fast the hull turns about the world's up.
        let yaw_rate = body.motion().angular_velocity[1];
        let wet = self.drive.in_water;
        for (j, at) in pushes {
            body.wake();
            body.apply_point_impulse([mul(j[0], wet), mul(j[1], wet), mul(j[2], wet), 0.0], [at[0], at[1], at[2], 0.0]);
        }
        let w = body.motion().angular_velocity;
        body.wake();
        body.set_angular_velocity([w[0], yaw_rate, w[2], w[3]]);
        Ok(())
    }

    /// Drag (`FUN_00448210`): the roll a collision leaves, shallow water and the ground, the
    /// water's drag along each of the hull's axes and about them, the extra gravity out of the
    /// water, and self-righting.
    pub fn drag(&mut self, body: &mut dyn BoatBody, dt: f32) -> Result<(), String> {
        let p = self.physics;
        let m = body.motion();
        let [c0, c1, c2] = m.rotation;
        let (v, w, mass) = (m.linear_velocity, m.angular_velocity, m.mass());
        // `0x4482F9`–`0x4483D5`: the x87 root of (vx² + vz²) + vy², over `LowSpeedLimit`, times 3.6;
        // compared with 1 before it is rounded.
        let a = fmul(fdiv(fsqrt(add(add(mul(v[0], v[0]), mul(v[2], v[2])), mul(v[1], v[1]))), ld(p.low_speed_limit)), ld(KMH));
        let a = if 1.0 > a { st(a) } else { 1.0 };
        // `0x4483FF`–`0x44850F`: the velocities along the hull's side, forward and up.
        let along_v = |c: [f32; 4]| add(add(mul(v[0], c[0]), mul(v[2], c[2])), mul(v[1], c[1]));
        let along_w = |c: [f32; 4]| add(add(mul(w[2], c[2]), mul(w[1], c[1])), mul(w[0], c[0]));
        let (v_side, v_forward, v_up) = (along_v(c0), along_v(c2), along_v(c1));
        let (w_side, w_up, w_forward) = (along_w(c0), along_w(c1), along_w(c2));
        let (in_water, handbrake, since_contact) = (self.drive.in_water, self.drive.handbrake, self.drive.since_contact);

        // `0x448513`–`0x44869C`: after a collision the hull gives up a share of its roll rate each
        // step; the share fades once it floats free or rests on something.
        let airborne = sub(1.0, clamp01(mul(sub(since_contact, 1.5), AIRBORNE_FADE)));
        self.stabilise = if (in_water > 0.5 && since_contact > STABILISE_AFTER) || self.in_contact > STABILISE_AFTER {
            smooth(self.stabilise, 0.0, STABILISE_INERTIA, dt)
        } else {
            under_one(mul(mul(p.collision_stabilization, airborne), a))
        };
        let steadied = [0, 1, 2].map(|c| sub(w[c], mul(mul(c2[c], w_forward), self.stabilise)));
        body.wake();
        body.set_angular_velocity([steadied[0], steadied[1], steadied[2], 0.0]);

        // `0x44869E`–`0x44887D`: shallow water and the ground slow it whichever way it goes, and
        // `fShallowAngDamp` (actor `+0xC4`) its turning.
        let shallow = if p.shallow_depth > EPSILON { sub(1.0, clamp01(div(sub(self.water, self.ground), p.shallow_depth))) } else { 0.0 };
        let slowed = mul(mul(p.shallow_lin_damp, shallow), a);
        let grounded = if self.drive.contacts > 0 && self.ground > self.water { mul(a, 0.25) } else { 0.0 };
        let turn = sub(-0.0, mul(mul(mul(mul(p.shallow_ang_damp, mass), shallow), a), dt));
        let turning = [mul(turn, steadied[0]), mul(steadied[1], turn), mul(steadied[2], turn)];
        let minus_mass_dt = st(-fmul(ld(mass), ld(dt)));
        let both = add(grounded, slowed);
        body.wake();
        body.apply_linear_impulse([mul(mul(minus_mass_dt, v[0]), both), mul(mul(v[1], minus_mass_dt), both), mul(mul(v[2], minus_mass_dt), both), 0.0]);
        body.wake();
        body.apply_angular_impulse([turning[0], turning[1], turning[2], 0.0]);

        // `0x44887F`–`0x4489F0`: the water's drag along the hull's three axes; the handbrake eases the
        // sideways part's x and z.
        let side_drag = mul(p.water_drag_side, v_side);
        let ease = mul(mul(p.hand_brake_anti_side_drag, handbrake), a);
        let (sx, sy, sz) = (mul(side_drag, c0[0]), mul(c0[1], side_drag), mul(c0[2], side_drag));
        let sideways = [sub(sx, mul(sx, ease)), sub(sy, mul(ease, 0.0)), sub(sz, mul(sz, ease))];
        let forward_drag = mul(p.water_drag_fwd, v_forward);
        let up_drag = mul(p.water_drag_up, v_up);
        let drag = [
            add(add(mul(forward_drag, c2[0]), sideways[0]), mul(up_drag, c1[0])),
            add(add(mul(c2[1], forward_drag), sideways[1]), mul(c1[1], up_drag)),
            add(add(mul(c2[2], forward_drag), sideways[2]), mul(c1[2], up_drag)),
        ];
        let minus_mass = st(-ld(mass));
        let wet_dt = mul(in_water, dt);
        body.wake();
        body.apply_linear_impulse([mul(mul(drag[0], minus_mass), wet_dt), mul(mul(drag[1], minus_mass), wet_dt), mul(mul(drag[2], minus_mass), wet_dt), 0.0]);

        // `0x4489F2`–`0x448AB5`: the handbrake turns a share of the sideways drag into a push along
        // the forward, on the x87 stack: the root of (sz² + sy²) + sx², times `HandBrakeMomentumKeep`,
        // the mass, the handbrake, dt and the in-water factor.
        let root = fsqrt(add(add(mul(sideways[2], sideways[2]), mul(sideways[1], sideways[1])), mul(sideways[0], sideways[0])));
        let keep = fmul(fmul(fmul(fmul(fmul(root, ld(p.hand_brake_momentum_keep)), ld(mass)), ld(handbrake)), ld(dt)), ld(in_water));
        let lift = mul(st(keep), 0.0);
        let lift = if 0.0 > lift { 0.0 } else { lift };
        body.wake();
        body.apply_linear_impulse([st(fmul(ld(c2[0]), keep)), lift, st(fmul(keep, ld(c2[2]))), 0.0]);

        // `0x448AB7`–`0x448BE4`: and about them: roll about the forward axis, pitch about the side,
        // yaw about the up.
        let (roll, pitch, yaw) = (mul(p.ang_damp_roll, w_forward), mul(p.ang_damp_pitch, w_side), mul(p.ang_damp_yaw, w_up));
        let damp = [
            add(add(mul(pitch, c0[0]), mul(roll, c2[0])), mul(yaw, c1[0])),
            add(add(mul(c0[1], pitch), mul(c2[1], roll)), mul(c1[1], yaw)),
            add(add(mul(c0[2], pitch), mul(c2[2], roll)), mul(c1[2], yaw)),
        ];
        body.wake();
        body.apply_angular_impulse([mul(mul(damp[0], minus_mass), wet_dt), mul(mul(damp[1], minus_mass), wet_dt), mul(mul(damp[2], minus_mass), wet_dt), 0.0]);

        // `0x448BE6`–`0x448C71`: out of the water gravity pulls harder, by one factor rising and
        // another falling: −((mass·((factor − 1)·(1 − W)))·dt)·9.8 on the x87 stack.
        let factor = if v[1] > 0.0 { p.out_of_water_gravity_factor_up } else { p.out_of_water_gravity_factor_down };
        let pull = -fmul(fmul(fmul(ld(mass), fmul(fsub(ld(factor), 1.0), fsub(1.0, ld(in_water)))), ld(dt)), ld(EXTRA_GRAVITY));
        body.wake();
        body.apply_linear_impulse([0.0, st(pull), 0.0, 0.0]);

        // `0x448C73`–`0x448CCE`: self-righting runs from the moment the hull's up leans past 60° and
        // for half a second after; anything touching the hull stops it unless the record has
        // `FlipOnLandEnable`.
        self.righting = if 0.5 > c1[1] { 0.5 } else { above_zero(sub(self.righting, dt)) };
        if (self.drive.contacts != 0 && !p.flip_on_land_enable) || !(self.righting > EPSILON) {
            return Ok(());
        }
        Self::right(body, [c0, c1, c2], w_side, w_up)
    }

    /// The entity's transform is the body's: each step writes the body's origin and rotation back to
    /// it. One that is not the body's (the spawn, a move from outside the physics) places the body
    /// there, as setPositionAndRotation (motion slot 14) does.
    pub fn place(body: &mut Motion, origin: Vec3, rotation: Quat) {
        let (at, turned) = body.transform();
        if at.to_array().map(f32::to_bits) != origin.to_array().map(f32::to_bits) || turned.to_array().map(f32::to_bits) != rotation.to_array().map(f32::to_bits) {
            body.set_position_and_rotation(v4(origin), rotation.to_array());
        }
    }

    /// The action's slot `+0x20` (`0x447300`), which the game's link asks when the body's island was
    /// put to sleep (`0x41C270`): the boat may sleep unless the water under it is above the terrain
    /// (`+0x160` > `+0x15C`, `comiss` / `jbe`: an unordered pair is not above) or the hull's contact
    /// time (the contact listener `+0x23C`'s `+0x14`) is under `f32 [0xB9B664]` = 1.0, which it is
    /// whenever nothing touches it (`0x447321`–`0x44732D`).
    pub fn may_sleep(&self) -> bool {
        let afloat = self.water > self.ground;
        let just_touched = 1.0 > self.in_contact;
        !afloat && !just_touched
    }

    /// `applyAction` (`FUN_00447260`) on the step `info`, on the body's motion `body`: nothing when
    /// the step is shorter than 1e-4 s (`0x44727A`), else the contact timers, thrust, steering, the
    /// springs and drag, each on the step's dt.
    pub fn apply_action(&mut self, body: &mut dyn BoatBody, input: &BoatInput, info: &hkp::StepInfo) -> Result<(), String> {
        self.apply_action_with(body, input, info, RCPPS_ONE_CAPTURE_CPU)
    }

    /// [`Self::apply_action`] with `rcpps_one` as what `rcpps` gives for 1.0 in the D3DX import the
    /// springs place their corners with ([`RCPPS_ONE_CAPTURE_CPU`]).
    pub fn apply_action_with(&mut self, body: &mut dyn BoatBody, input: &BoatInput, info: &hkp::StepInfo, rcpps_one: u32) -> Result<(), String> {
        let dt = info.delta_time;
        if EPSILON > dt {
            return Ok(());
        }
        self.contact_timers(dt);
        self.thrust(body, input, dt);
        self.steer(body, input, dt);
        self.springs(body, dt, rcpps_one)?;
        self.drag(body, dt)
    }

    /// The contact listener's two timers (`0x44727F`–`0x4472B4`): seconds in contact while its count
    /// is above 0, else seconds since the last contact.
    pub fn contact_timers(&mut self, dt: f32) {
        if self.drive.contacts > 0 {
            self.in_contact = add(self.in_contact, dt);
            self.drive.since_contact = 0.0;
        } else {
            self.in_contact = 0.0;
            self.drive.since_contact = add(self.drive.since_contact, dt);
        }
    }

    /// Self-righting (`0x448CD4`–`0x448FD3`): the body's velocities are pulled, as a soft keyframe
    /// (`FUN_00405D00`, `FUN_00944AB0`), toward the level frame that keeps the hull's heading
    /// (`FUN_00825370`, as the quaternion of `FUN_008231D0`), with the turning the hull has about its
    /// side and its up (`w_side`, `w_up`, taken at drag's entry) and the linear velocity it has now.
    /// `columns` are the body's rotation columns.
    fn right(body: &mut dyn BoatBody, columns: [[f32; 4]; 3], w_side: f32, w_up: f32) -> Result<(), String> {
        let [c0, c1, c2] = columns;
        let level = level_frame([c2[0], c2[1], c2[2]]);
        let wanted = [0, 1, 2].map(|c| add(mul(c0[c], w_side), mul(c1[c], w_up)));
        let m = body.motion();
        let keyframe = Keyframe { position: [0.0; 4], rotation: quaternion_of(&level), linear_velocity: m.linear_velocity, angular_velocity: [wanted[0], wanted[1], wanted[2], 0.0] };
        // `0x448EE0`–`0x448FC5`: the gains the action writes over the constructor `0x944920`'s.
        let mut gains = Gains { linear_position: [1.0, 1.0, 1.0, 0.0], angular_position: [5.0, 5.0, 5.0, 0.0], linear_velocity: [1.0, 1.0, 1.0, 0.0], angular_velocity: [5.0, 5.0, 5.0, 0.0], max_linear: 0.0, max_angular: 10.0, max_distance: f32::MAX };
        // `FUN_00405D00(keyframe, 0.25, body)`: each angular gain is brought to unit length (x87: its
        // lanes times 1/root) and scaled, the position gain by its own length or `1/T − 1e-4`,
        // whichever is less, the velocity gain by `1/T − 1e-4`; neither under 0.
        let most = sub(div(1.0, RIGHTING_OVER), EPSILON);
        let most = if 0.0 > most { 0.0 } else { most };
        let length = st(fsqrt(add(add(mul(gains.angular_position[0], gains.angular_position[0]), mul(gains.angular_position[1], gains.angular_position[1])), mul(gains.angular_position[2], gains.angular_position[2]))));
        let position_scale = if most > length { length } else { most };
        let scaled = |g: [f32; 4], scale: f32| {
            let square = add(add(mul(g[0], g[0]), mul(g[1], g[1])), mul(g[2], g[2]));
            let g = if square != 0.0 {
                let r = fdiv(1.0, fsqrt(square));
                [st(fmul(ld(g[0]), r)), st(fmul(ld(g[1]), r)), st(fmul(ld(g[2]), r)), st(fmul(r, ld(g[3])))]
            } else {
                g
            };
            g.map(|x| mul(x, scale))
        };
        gains.angular_position = scaled(gains.angular_position, position_scale);
        gains.angular_velocity = scaled(gains.angular_velocity, most);
        soft_keyframe(&keyframe, &gains, RIGHTING_OVER, body)
    }
}

/// `x > 0.0 ? x : 0.0` (`comiss x, 0`; `ja`): a NaN gives 0.
fn above_zero(x: f32) -> f32 {
    if x > 0.0 {
        x
    } else {
        0.0
    }
}

/// `fst dword; fldz; fcompi; jbe` (`0x447C66`–`0x447C77`): 0.0 when 0 is above the x87 value, else the
/// value stored as a float, so −0.0 stays −0.0. The comparison reads the value through
/// [`std::hint::black_box`]: written plainly, rustc 1.98.1 on aarch64 merges the comparison and the
/// rounding into one float maximum, which gives +0.0 for −0.0 (the boat gate's rows with an inverse
/// mass of 0 show it).
fn stored_unless_negative(x: f64) -> f32 {
    if 0.0 > std::hint::black_box(x) {
        0.0
    } else {
        st(x)
    }
}

/// The in-water factor's step (`0x447D2F`–`0x447DBB`): the smoother `FUN_00714D90` inlined with its
/// gain and its snap as constants ([`IN_WATER_GAIN`], [`IN_WATER_SNAP`]).
fn in_water_step(x: f32, target: f32, dt: f32) -> f32 {
    if dt > SMOOTH_JUMP {
        return target;
    }
    let (mut x, mut dt) = (x, dt);
    if dt > SMOOTH_STEP {
        loop {
            let d = sub(target, x);
            if IN_WATER_SNAP > mul(d, d) {
                return target;
            }
            dt = sub(dt, SMOOTH_STEP);
            x = add(mul(d, IN_WATER_GAIN), x);
            if !(dt > SMOOTH_STEP) {
                break;
            }
        }
    }
    let f = mul(dt, SMOOTH_RATE);
    add(mul(add(mul(sub(target, x), IN_WATER_GAIN), x), f), mul(sub(1.0, f), x))
}

/// `FUN_00401630`: `v` over its length, the length the x87 root of (x² + y²) + z² stored as a float;
/// zero for a length equal to 0.
fn normalize(v: [f32; 3]) -> [f32; 3] {
    let root = fsqrt(add(add(mul(v[0], v[0]), mul(v[1], v[1])), mul(v[2], v[2])));
    if root == 0.0 {
        return [0.0; 3];
    }
    let inverse = div(1.0, st(root));
    [mul(v[0], inverse), mul(inverse, v[1]), mul(inverse, v[2])]
}

/// `FUN_00825370(out, forward)`: the rows right, up, forward of the level frame that looks along
/// `forward`. right = reference × forward over its length, the reference the world's up, or
/// (−forward.y, 0, 0) for a forward with neither x nor z; up = −(right × forward).
fn level_frame(forward: [f32; 3]) -> [[f32; 3]; 3] {
    let n = normalize(forward);
    // The reference's (x, y, z): `0x82538C`–`0x8253BD`.
    let (rx, ry, rz) = if forward[0] != 0.0 || forward[2] != 0.0 { (0.0, 1.0, 0.0) } else { (sub(-0.0, forward[1]), 0.0, 0.0) };
    let x = sub(mul(n[2], ry), mul(n[1], rz));
    let z = sub(mul(n[1], rx), mul(ry, n[0]));
    let y = sub(mul(n[0], rz), mul(n[2], rx));
    let root = fsqrt(add(add(mul(z, z), mul(y, y)), mul(x, x)));
    let right = if root == 0.0 {
        [0.0; 3]
    } else {
        let inverse = div(1.0, st(root));
        [mul(inverse, x), mul(y, inverse), mul(z, inverse)]
    };
    let cross = [sub(mul(right[1], n[2]), mul(right[2], n[1])), sub(mul(right[2], n[0]), mul(n[2], right[0])), sub(mul(n[1], right[0]), mul(right[1], n[0]))];
    [right, cross.map(|c| sub(-0.0, c)), n]
}

/// `FUN_008231D0`: the quaternion (x, y, z, w) of the rotation whose rows are `m`.
fn quaternion_of(m: &[[f32; 3]; 3]) -> [f32; 4] {
    /// `f32 [0xDFDCA4]` (`.data`): −0.5 in the image and in both captures.
    const MINUS_HALF: f32 = -0.5;
    let trace = add(add(m[0][0], m[1][1]), m[2][2]);
    if trace > 0.0 {
        let root = fsqrt(add(trace, 1.0));
        let k = div(0.5, st(root));
        let w = st(fmul(root, ld(0.5)));
        return [sub(-0.0, mul(sub(m[2][1], m[1][2]), k)), sub(-0.0, mul(sub(m[0][2], m[2][0]), k)), sub(-0.0, mul(sub(m[1][0], m[0][1]), k)), w];
    }
    let mut i = 0;
    if m[1][1] > m[0][0] {
        i = 1;
    }
    if m[2][2] > m[i][i] {
        i = 2;
    }
    let (j, k) = ((i + 1) % 3, (i + 2) % 3);
    let root = fsqrt(sub(sub(add(m[i][i], 1.0), m[j][j]), m[k][k]));
    let r = div(0.5, st(root));
    let mut q = [0.0; 4];
    q[i] = st(fmul(root, ld(MINUS_HALF)));
    q[3] = mul(sub(m[k][j], m[j][k]), r);
    q[j] = sub(-0.0, mul(add(m[j][i], m[i][j]), r));
    q[k] = sub(-0.0, mul(add(m[k][i], m[i][k]), r));
    q
}

/// The keyframe `FUN_00944AB0` pulls a body toward (0x40 bytes).
struct Keyframe {
    position: [f32; 4],
    rotation: [f32; 4],
    linear_velocity: [f32; 4],
    angular_velocity: [f32; 4],
}

/// The gains of `FUN_00944AB0` (0x4C bytes, built by `0x944920`).
struct Gains {
    linear_position: [f32; 4],
    angular_position: [f32; 4],
    linear_velocity: [f32; 4],
    angular_velocity: [f32; 4],
    /// `+0x40`, `+0x44`: the most the velocities may change, per second.
    max_linear: f32,
    max_angular: f32,
    /// `+0x48`: the distance past which the body is placed at the keyframe.
    max_distance: f32,
}

/// `FUN_0088A860(out, a, b)`: a times the conjugate of b, on the x87 stack with each store a float.
fn times_conjugate(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let (m, s, p) = (|x: f32, y: f32| fmul(ld(x), ld(y)), |x: f64, y: f64| st(fsub(x, y)), |x: f64, y: f64| st(fadd(x, y)));
    let t = [s(m(a[2], b[1]), m(a[1], b[2])), s(m(a[0], b[2]), m(b[0], a[2])), s(m(a[1], b[0]), m(a[0], b[1]))];
    let t = [s(ld(t[0]), m(b[0], a[3])), s(ld(t[1]), m(a[3], b[1])), s(ld(t[2]), m(b[2], a[3]))];
    [
        p(m(a[0], b[3]), ld(t[0])),
        p(m(a[1], b[3]), ld(t[1])),
        p(m(b[3], a[2]), ld(t[2])),
        st(fadd(fadd(fadd(m(a[0], b[0]), m(a[1], b[1])), m(b[2], a[2])), m(a[3], b[3]))),
    ]
}

/// `FUN_00944AB0(keyframe, gains, T, 1/T, body)`, Havok's soft keyframe, all of it x87 with each
/// store a float: the changes of the two velocities are
/// gain_velocity·T·(keyframe's − body's) + gain_position·(position error | twice the vector of
/// keyframe.rotation × conj(body's), negated for a negative w), each cut to its most per second
/// times T, then added to the body's through setAngularVelocity and setLinearVelocity.
fn soft_keyframe(keyframe: &Keyframe, gains: &Gains, over: f32, body: &mut dyn BoatBody) -> Result<(), String> {
    let (m2, a2, s2) = (|x: f32, y: f32| st(fmul(ld(x), ld(y))), |x: f32, y: f32| st(fadd(ld(x), ld(y))), |x: f32, y: f32| st(fsub(ld(x), ld(y))));
    let length_squared = |d: [f32; 4]| st(fadd(fadd(fmul(ld(d[1]), ld(d[1])), fmul(ld(d[0]), ld(d[0]))), fmul(ld(d[2]), ld(d[2]))));
    let m = body.motion();
    let (v, w) = (m.linear_velocity, m.angular_velocity);
    let apart = [0, 1, 2, 3].map(|c| s2(keyframe.position[c], m.translation[c]));
    // `0x944AF8`–`0x944B2E`: past the gains' distance the body is placed at the keyframe.
    if ld(length_squared(apart)) > fmul(ld(gains.max_distance), ld(gains.max_distance)) {
        return Err(format!("the boat's self-righting (FUN_00944AB0, 0x944B30) places the body at its keyframe: the body is {apart:?} from it, past the gains' distance {}; setPositionAndRotation 0x8D5BD0 from an action is not ported", gains.max_distance));
    }
    let turn = times_conjugate(keyframe.rotation, m.rot1);
    let mut error = [st(fmul(ld(turn[0]), 2.0)), st(fmul(ld(turn[1]), 2.0)), st(fmul(ld(turn[2]), 2.0)), st(fmul(2.0, ld(turn[3])))];
    if 0.0 > turn[3] {
        error = error.map(|x| -x);
    }
    let from_position = [0, 1, 2, 3].map(|c| m2(gains.linear_position[c], apart[c]));
    let from_error = [0, 1, 2, 3].map(|c| m2(error[c], gains.angular_position[c]));
    let dv = [0, 1, 2, 3].map(|c| a2(m2(s2(keyframe.linear_velocity[c], v[c]), m2(gains.linear_velocity[c], over)), from_position[c]));
    let dw = [0, 1, 2, 3].map(|c| a2(m2(s2(keyframe.angular_velocity[c], w[c]), m2(gains.angular_velocity[c], over)), from_error[c]));
    // `0x944DD1`–`0x944EF2`: a change longer than its most is scaled to it, by f32(f32(1/root)·most).
    let cut = |d: [f32; 4], most: f32| {
        let square = length_squared(d);
        if ld(square) > fmul(ld(most), ld(most)) {
            let scale = m2(st(fdiv(1.0, ld(st(fsqrt(square))))), most);
            d.map(|x| m2(x, scale))
        } else {
            d
        }
    };
    let dv = cut(dv, m2(gains.max_linear, over));
    let dw = cut(dw, m2(over, gains.max_angular));
    body.wake();
    body.set_angular_velocity([0, 1, 2, 3].map(|c| a2(dw[c], w[c])));
    body.wake();
    body.set_linear_velocity([0, 1, 2, 3].map(|c| a2(v[c], dv[c])));
    Ok(())
}

/// The four inputs the boat owner's command handler writes (actor `+0xF8`–`+0x104`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BoatInput {
    pub throttle: f32,
    /// Brake, and reverse.
    pub brake: f32,
    pub turn: f32,
    pub handbrake: f32,
}

/// The drive states a boat actor keeps between steps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DriveState {
    /// `+0x108`: the smoothed turn.
    pub steer: f32,
    /// `+0x10C`: the smoothed handbrake.
    pub handbrake: f32,
    /// `+0x11C`: the smoothed engine, −1 to 1.
    pub engine: f32,
    /// `+0x120`: the engine's push at the last step that ran it, which thrust reads back (`0x4475DA`).
    pub thrust: f32,
    /// `+0x124`: the speed ratio the engine curve was read at.
    pub ratio: f32,
    /// `+0x154`: how far the hull is in the water, 0 to 1. A new actor's is 1.
    pub in_water: f32,
    /// `+0x158`: the rudder's angle.
    pub rudder: f32,
    /// `+0x168`: going astern faster than the reversing threshold. Thrust sets it each step.
    pub reversing: bool,
    /// The contact listener's `+0x10`: seconds since anything last touched the hull. A new
    /// listener's is 1000.
    pub since_contact: f32,
    /// The contact listener's `+0x18`: contact points on the hull now, as the listener counted them in
    /// the last step's collide (copied before each action, [`BoatHavok::step`]).
    pub contacts: u32,
}

impl Default for DriveState {
    fn default() -> Self {
        DriveState { steer: 0.0, handbrake: 0.0, engine: 0.0, thrust: 0.0, ratio: 0.0, in_water: 1.0, rudder: 0.0, reversing: false, since_contact: 1000.0, contacts: 0 }
    }
}

/// The speed in km/h under which a boat counts as stopped, and past which astern it is reversing: a
/// quarter of `MaxSpeedReverse`, or 10 when that is above 10 (`0x4473CB`–`0x4473ED`, `0x447F06`–
/// `0x447F2D`).
pub fn reverse_threshold(p: &BoatPhysics) -> f32 {
    let quarter = mul(p.max_speed_reverse, 0.25);
    if quarter > 10.0 {
        10.0
    } else {
        quarter
    }
}

impl Boat {
    /// Thrust (`FUN_00447350`): the reversing flag, the brake, the handbrake and engine states, and
    /// the engine's push along the hull's forward.
    pub fn thrust(&mut self, body: &mut dyn BoatBody, input: &BoatInput, dt: f32) {
        let p = self.physics;
        let s = &mut self.drive;
        let m = body.motion();
        let (up_y, forward, v, mass) = (m.rotation[1][1], m.rotation[2], m.linear_velocity, m.mass());
        // `0x44739C`–`0x4473B5`: ((vz·fz + vy·fy) + vx·fx)·3.6.
        let forward_kmh = mul(add(add(mul(v[2], forward[2]), mul(v[1], forward[1])), mul(v[0], forward[0])), KMH);
        s.reversing = sub(-0.0, reverse_threshold(&p)) > forward_kmh;
        let top = if s.reversing { sub(-0.0, p.max_speed_reverse) } else { p.max_speed };
        let ratio = under_one(div(forward_kmh, top));

        // `0x44744E`–`0x4474F9`: the brake, (mass·(BrakeDrag·W))·dt on the x87 stack. Astern the
        // throttle slows the boat, ahead the brake does; faster than 2 km/h only.
        let brake = st(fmul(fmul(ld(mass), fmul(ld(p.brake_drag), ld(s.in_water))), ld(dt)));
        if mul(forward_kmh, forward_kmh) > 4.0 {
            let j = if s.reversing { mul(input.throttle, brake) } else { sub(-0.0, mul(input.brake, brake)) };
            body.wake();
            body.apply_linear_impulse([mul(forward[0], j), mul(forward[1], j), mul(forward[2], j), 0.0]);
        }

        // `0x4474FB`–`0x447543`: the handbrake comes on at once and lets go with its inertia.
        s.handbrake = if input.handbrake > s.handbrake { input.handbrake } else { smooth(s.handbrake, input.handbrake, p.hand_brake_inertia, dt) };

        // `0x44754B`: capsized, no engine and no thrust.
        if 0.0 > up_y {
            return;
        }

        // `0x447559`–`0x447582`: throttle − brake on the x87 stack, stored as a float.
        let u = st(fsub(ld(input.throttle), ld(input.brake)));
        // The engine `FUN_004464F0`: its state follows `u` with `EngineInertia`, held to −1..1; its
        // push is |state| times the curve at `ratio` times the torque of the state's sign times 200.
        // The curve is straight lines through (0, `Ratio0`), (`Pos1`, `Ratio1`), (`Pos2`, `Ratio2`),
        // (1, `Ratio3`), in the segment that ends at the first of the two middle knots above `ratio`,
        // else the last; nothing holds `ratio` inside a segment.
        let e = smooth(s.engine, u, p.engine_inertia, dt);
        let e = if -1.0 > e {
            -1.0
        } else if e > 1.0 {
            1.0
        } else {
            e
        };
        s.engine = e;
        let position = [0.0, p.engine_torque_pos[0], p.engine_torque_pos[1], 1.0];
        let value = p.engine_torque_ratio;
        let i = if position[1] > ratio {
            1
        } else if position[2] > ratio {
            2
        } else {
            3
        };
        let t = div(sub(ratio, position[i - 1]), sub(position[i], position[i - 1]));
        let torque = if e > 0.0 { p.engine_torque } else { p.engine_reverse_torque };
        let curve = add(mul(sub(1.0, t), value[i - 1]), mul(value[i], t));
        s.thrust = mul(mul(mul(e.abs(), curve), torque), THRUST_SCALE);
        s.ratio = ratio;

        // `0x447587`–`0x4475AB`: at the speed cap the engine stops pushing the way the boat already
        // goes.
        if !(1.0 > ratio) && !(0.0 > mul(u, forward_kmh)) {
            return;
        }
        // `0x4475B1`–`0x44763A`: along the forward with its height dropped and its length kept.
        let collision = if COLLISION_WINDOW > s.since_contact { p.engine_torque_multi_at_collision } else { 1.0 };
        let push = mul(mul(mul(mul(mul(s.thrust, collision), sub(1.0, s.handbrake)), s.in_water), u), dt);
        body.wake();
        body.apply_linear_impulse([mul(forward[0], push), 0.0, mul(forward[2], push), 0.0]);
    }

    /// Steering (`FUN_00447F00`): the steer state, a turning impulse about the world's up, and the
    /// rudder. Astern the turn input is taken the other way round.
    ///
    /// The gain (`0x44802D`–`0x448158`) is the sum, in this order, of the handbrake's boost, the
    /// `Steering` term that grows to `LowSpeedLimit` and loses `HighSpeedSteerLoss` toward `MaxSpeed`,
    /// the `LowSpeedSteering` term the engine adds under `LowSpeedLimit`, and `NoSpeedSteering` while
    /// stopped. Where the listing wants the speed's share of `LowSpeedLimit` back it takes
    /// 1 − (1 − share).
    pub fn steer(&mut self, body: &mut dyn BoatBody, input: &BoatInput, dt: f32) {
        let p = self.physics;
        let s = &mut self.drive;
        let stop = reverse_threshold(&p);
        let m = body.motion();
        let (up_y, v, mass) = (m.rotation[1][1], m.linear_velocity, m.mass());
        // `0x447F4E`–`0x447F94`: (vz² + vy²) + vx², the x87 root times 3.6, rounded once.
        let kmh = st(fmul(fsqrt(add(add(mul(v[2], v[2]), mul(v[1], v[1])), mul(v[0], v[0]))), ld(KMH)));
        let direction = if s.reversing { -1.0 } else { 1.0 };
        if 0.0 > up_y {
            return;
        }
        let k = if EPSILON > mul(input.turn, input.turn) { p.steer_no_input_inertia } else { p.steer_inertia };
        s.steer = smooth(s.steer, mul(input.turn, direction), k, dt);

        let stopped = if stop > kmh { 1.0 } else { 0.0 };
        let share = under_one(div(kmh, p.low_speed_limit));
        let at_cap = under_one(div(kmh, p.max_speed));
        let slow = sub(1.0, share);
        let ahead = above_zero(s.engine);
        let none = mul(p.no_speed_steering, stopped);
        let low = mul(mul(mul(mul(ahead, input.throttle), sub(1.0, s.handbrake)), p.low_speed_steering), slow);
        let fast = sub(1.0, slow);
        let main = mul(mul(sub(1.0, mul(p.high_speed_steer_loss, at_cap)), p.steering), fast);
        let boost = mul(mul(mul(mul(p.hand_brake_steer_boost, s.engine), s.engine), fast), s.handbrake);
        // `0x448104`–`0x448137`: out of the water the steering fades to a share of `AirCtrlSteering`,
        // and to nothing aground.
        let air = if s.contacts == 0 { mul(p.air_ctrl_steering, AIR_STEER) } else { 0.0 };
        let mix = add(mul(sub(1.0, s.in_water), air), s.in_water);
        let gain = add(add(add(boost, main), low), none);
        let turn = mul(mul(mul(mul(mul(gain, s.steer), mass), mix), STEER_SCALE), dt);
        let beside = mul(dt, 0.0);
        body.wake();
        body.apply_angular_impulse([beside, turn, beside, 0.0]);

        // `0x4481BA`–`0x4481F7`.
        s.rudder = smooth(s.rudder, mul(mul(p.vis_rudder_max_angle, input.turn), direction), p.vis_rudder_inertia, dt);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boat_havok::{BoatHavok, LINK_WAKES_ON_ADD};
    use mercs2_physics::hkp::HavokWorld;
    use mercs2_physics::hkp::narrowphase::entry_bodies;
    use mercs2_physics::hkp::shape::{ChildShape, Convex, ConvexVerticesShape, ListChild, ListShape, MoppBvTreeShape, RootShape};
    use mercs2_physics::hkp::{EntityListener, NoListener, DO_NOT_ACTIVATE};

    const STEP: f32 = 1.0 / 60.0;

    /// The `Speed Boat` record (template `0x80006A22`; `mercs2_formats`'s retail test pins the same
    /// values against `vz.wad`).
    fn speed_boat() -> BoatPhysics {
        BoatPhysics {
            mass: 8000.0,
            max_speed: 120.0,
            max_speed_reverse: 40.0,
            steering: 1.4,
            water_drag_side: 2.0,
            water_drag_fwd: 0.2,
            water_drag_up: 2.0,
            ang_damp_yaw: 2.5,
            out_of_water_gravity_factor_up: 2.0,
            out_of_water_gravity_factor_down: 2.0,
            engine_torque_multi_at_collision: 1.0,
            hull_friction: 0.3,
            ang_damp_roll: 8.0,
            ang_damp_pitch: 20.0,
            brake_drag: 3.0,
            no_speed_steering: 0.2,
            low_speed_steering: 2.0,
            low_speed_limit: 60.0,
            high_speed_steer_loss: 0.27,
            steer_inertia: 0.87,
            steer_no_input_inertia: 0.75,
            air_ctrl_steering: 4.0,
            engine_torque: 1000.0,
            engine_reverse_torque: 500.0,
            engine_inertia: 0.975,
            engine_torque_ratio: [1.0, 0.7, 0.6, 0.5],
            engine_torque_pos: [0.25, 0.5],
            roll_from_turning: 0.3,
            roll_inertia: 0.8,
            pitch_from_acceleration: 0.1,
            pitch_up_speed: 0.5,
            pitch_down_inertia: 0.98,
            spring_lo_speed_start_offset: 0.6,
            spring_lo_speed_end_offset: -0.1,
            spring_hi_speed_start_offset: 1.0,
            spring_hi_speed_end_offset: -0.1,
            spring_lo_speed_strength: 7.0,
            spring_hi_speed_strength: 6.0,
            spring_lo_speed_dampening: 1.0,
            spring_hi_speed_dampening: 0.5,
            hand_brake_inertia: 0.98,
            hand_brake_steer_boost: 1.5,
            hand_brake_anti_side_drag: 0.0,
            hand_brake_momentum_keep: 0.2,
            shallow_depth: 5.0,
            shallow_lin_damp: 0.5,
            shallow_ang_damp: 0.0,
            spring_water_smoothing: 0.5,
            collision_stabilization: 0.5,
            center_of_mass_offset: [0.0; 3],
            vis_rudder_bone: 0,
            vis_rudder_max_angle: 0.0,
            vis_rudder_inertia: 0.0,
            wake_offset: [0.0, 0.0, 1.0],
            wake_rate: 0.09,
            wake_speed: 6.0,
            wake_life_time: 4.0,
            wake_size: 0.35,
            num_samples_per_spring_x: 1,
            num_samples_per_spring_z: 1,
            flip_on_land_enable: true,
        }
    }

    /// The opening boat's motion as the capture `20261103_new-game-first-mission-start` has body
    /// `0x1EBB8000`: mass 8000 through setMass, its inverse inertia `+0x190` through
    /// setInertiaInvLocal, maxLinearVelocity `0x79`, maxAngularVelocity `0x51`, deactivationClass 2,
    /// objectRadius `0x40CFEB04`, damping 0 and 0.8, and its comLocal (0, 0.82666, −0.0265), the box
    /// centre; at the origin.
    fn captured_motion() -> Motion {
        let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
        m.object_radius = f32::from_bits(0x40CF_EB04);
        m.linear_damping = 0.0;
        m.angular_damping = 0.8;
        m.set_mass(8000.0);
        m.set_inertia_inv_local([1.425_9e-5, 1.407_1e-5, 1.935_7e-4]);
        m.com_local = v4((CAPTURED_BOX.0 + CAPTURED_BOX.1) * 0.5);
        m.set_position_and_rotation([0.0; 4], [0.0, 0.0, 0.0, 1.0]);
        m
    }

    /// The box the capture's owner keeps (`0x1F0AD280` `+0xC8`).
    const CAPTURED_BOX: (Vec3, Vec3) = (Vec3::new(-1.378_57, -0.577_66, -6.218_77), Vec3::new(1.378_57, 2.230_99, 6.165_76));

    /// A convex vertices shape of the box `lo`..`hi` shrunk by its convex radius 0.05, so that its
    /// getAabb is the box: eight vertices in two blocks of four, its half extents and centre those of
    /// the vertices.
    fn box_hull(lo: Vec3, hi: Vec3) -> ConvexVerticesShape {
        const RADIUS: f32 = 0.05;
        let (a, b) = (lo + Vec3::splat(RADIUS), hi - Vec3::splat(RADIUS));
        let v: Vec<Vec3> = (0..8).map(|i| Vec3::new(if i & 1 == 0 { a.x } else { b.x }, if i & 2 == 0 { a.y } else { b.y }, if i & 4 == 0 { a.z } else { b.z })).collect();
        let block = |k: usize| [0, 1, 2].map(|c| [0, 1, 2, 3].map(|l| v[4 * k + l][c]));
        let he = (b - a) * 0.5;
        let c = (a + b) * 0.5;
        ConvexVerticesShape { radius: RADIUS, aabb_half_extents: [he.x, he.y, he.z, 0.0], aabb_center: [c.x, c.y, c.z, 0.0], rotated_vertices: vec![block(0), block(1)], num_vertices: 8, plane_equations: Vec::new() }
    }

    /// The captured boat's filter infos: body `0x00B70000`, the whole-hull child `0x00B7001C` (layer
    /// 28, the one that meets the terrain), quality 3.
    const BOAT_BODY_INFO: u32 = 0x00B7_0000;
    const BOAT_HULL_INFO: u32 = 0x00B7_001C;

    /// The opening boat as the capture has it, on a list of one box hull the size of its box (the
    /// model's own 13-piece list is the retail tests' to build), an entity of `physics` outside it.
    fn captured(physics: &mut HavokWorld) -> (Boat, BoatHavok) {
        captured_in_group(physics, 0)
    }

    /// The same boat with `group` added to its system group (the filter rejects two bodies of one
    /// nonzero group).
    fn captured_in_group(physics: &mut HavokWorld, group: u32) -> (Boat, BoatHavok) {
        let body = hkp::RigidBody::new(captured_motion(), hkp::Material { response_type: hkp::entity::RESPONSE_SIMPLE_CONTACT, friction: 0.3, restitution: 0.0 }, 0x55, 0);
        let g = group << 16;
        let shape = ListShape::new(vec![ListChild { shape: ChildShape::Convex(Convex::Vertices(box_hull(CAPTURED_BOX.0, CAPTURED_BOX.1))), collision_filter_info: BOAT_HULL_INFO + g }]);
        let havok = BoatHavok::new(physics, WorldBody { body, shape: RootShape::List(shape), collision_filter_info: BOAT_BODY_INFO + g, quality_type: 3 });
        (Boat::with_box(speed_boat(), CAPTURED_BOX.0, CAPTURED_BOX.1), havok)
    }

    /// The game's link on a boat's body as far as these scenes go (`0x41C190`, `0x41C270`): when the
    /// body is added the boat's action is added and the body woken ([`LINK_WAKES_ON_ADD`]); when its
    /// island is put to sleep the action is asked whether the boat may sleep, and a no wakes the body
    /// again. `may_sleep` is each boat's answer as of the step's begin.
    struct Links {
        /// (body, action, may sleep).
        boats: Vec<(usize, usize, bool)>,
    }

    impl EntityListener for Links {
        fn entity_added(&mut self, world: &mut HavokWorld, entity: usize) {
            if let Some(&(_, action, _)) = self.boats.iter().find(|b| b.0 == entity) {
                world.add_action(action, self);
                if LINK_WAKES_ON_ADD {
                    world.activate(entity);
                }
            }
        }
        fn entity_removed(&mut self, _world: &mut HavokWorld, _entity: usize) {}
        fn entity_activated(&mut self, _world: &mut HavokWorld, _entity: usize) {}
        fn entity_deactivated(&mut self, world: &mut HavokWorld, entity: usize) {
            if self.boats.iter().any(|b| b.0 == entity && !b.2) {
                world.activate(entity);
            }
        }
    }

    /// One physics step of the game's `dt` for the boats `boats` of `physics`, each with its entity's
    /// transform in `at`, as the game runs it: each body placed where its entity is; a body the world
    /// does not hold added asleep (the game's single add, whose link wakes it); each pre-step; the
    /// world's step with each boat's action; then each entity's transform is its body's.
    fn step_boats(boats: &mut [&mut (Boat, BoatHavok)], input: &BoatInput, sea: &Sea, physics: &mut HavokWorld, at: &mut [(Vec3, Quat)], dt: f32) {
        let mut links = Links { boats: boats.iter().map(|b| (b.1.body, b.1.action, true)).collect() };
        for (b, at) in boats.iter().zip(at.iter()) {
            Boat::place(physics.motion_mut(b.1.body), at.0, at.1);
        }
        for b in boats.iter() {
            if !physics.entities.bodies[b.1.body].in_world() {
                physics.add_entity(b.1.body, DO_NOT_ACTIVATE, &mut links);
            }
        }
        for (k, b) in boats.iter_mut().enumerate() {
            b.0.pre_step(physics.motion(b.1.body), input, sea, dt, true).unwrap_or_else(|e| panic!("{e}"));
            links.boats[k].2 = b.0.may_sleep();
        }
        physics.step(dt, &mut links, &mut |w, action, step| {
            let b = boats.iter_mut().find(|b| b.1.action == action).unwrap_or_else(|| panic!("action {action} is no boat's"));
            let (boat, havok) = &mut **b;
            havok.apply_action(boat, input, w, &step.info).unwrap_or_else(|e| panic!("{e}"));
        });
        for (b, at) in boats.iter().zip(at.iter_mut()) {
            *at = physics.motion(b.1.body).transform();
        }
    }

    /// [`step_boats`] for one boat.
    fn step(boat: &mut (Boat, BoatHavok), input: &BoatInput, sea: &Sea, physics: &mut HavokWorld, at: &mut (Vec3, Quat), dt: f32) {
        step_boats(&mut [boat], input, sea, physics, std::slice::from_mut(at), dt);
    }

    /// Water at one height everywhere, and terrain at another where the test wants any. The water
    /// query answers as `FUN_00480440` does on a level surface: false for a point above it
    /// (`0x48055E`).
    struct Sea {
        water: Option<f32>,
        ground: Option<f32>,
    }

    impl BoatWorld for Sea {
        fn water(&self, point: [f32; 3]) -> Option<f32> {
            self.water.filter(|&h| !(point[1] > h))
        }
        fn ground(&self, _: f32, _: f32) -> Result<GroundAnswer, String> {
            Ok(self.ground.map_or(GroundAnswer::MISS, |h| GroundAnswer { al: true, h, normal: [0.0, 1.0, 0.0] }))
        }
    }

    const OPEN_SEA: Sea = Sea { water: Some(0.0), ground: Some(-99.0) };

    /// A fixed body of triangles, as a terrain cell is one: a MOPP (`mercs2_formats::mopp::encode`)
    /// over a `WpMeshShape16` of one subpart whose frame is `origin` with unit steps, the triangles
    /// `tris` over the quantised vertices `verts`; triangle radius 0.01, the captured cell's; the
    /// captured cell's material (friction 1.0, restitution 0), filter infos (`0x00050001`, layer 1),
    /// quality 1 and process delay 0xFFFF.
    fn triangles(physics: &mut HavokWorld, origin: Vec3, verts: &[[u16; 3]], tris: &[[u16; 3]]) -> usize {
        use mercs2_formats::havok::{MeshShape, MeshSubpart, MeshTriangle};
        const TERRAIN_INFO: u32 = 0x0005_0001;
        let mesh = MeshShape {
            disable_welding: 0,
            radius: 0.01,
            subparts: vec![MeshSubpart {
                origin: [origin.x, origin.y, origin.z, 0.0],
                scale: [1.0, 1.0, 1.0, 1.0],
                triangles: tris.iter().map(|t| MeshTriangle { indices: *t, extrusion: 0 }).collect(),
                aabb_vertices: (0..verts.len() as u16).collect(),
            }],
            pool: verts.to_vec(),
        };
        let at: Vec<[f32; 3]> = verts.iter().map(|q| [origin.x + q[0] as f32, origin.y + q[1] as f32, origin.z + q[2] as f32]).collect();
        let (code, info) = mercs2_formats::mopp::encode(&tris.iter().map(|t| t.map(u32::from)).collect::<Vec<_>>(), &at);
        let shape = ListShape::new(vec![ListChild { shape: ChildShape::Mopp(MoppBvTreeShape { code, info, mesh }), collision_filter_info: TERRAIN_INFO }]);
        let motion = Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1);
        let material = hkp::Material { response_type: hkp::entity::RESPONSE_SIMPLE_CONTACT, friction: 1.0, restitution: 0.0 };
        physics.create_entity(hkp::RigidBody::new(motion, material, 0xFFFF_FFFF, 0xFFFF), RootShape::List(shape), TERRAIN_INFO, 1)
    }

    /// A grid of `n` × `n` squares of side 1, two triangles each, in the plane the two axes `u` and
    /// `v` (indices into x, y, z) span, at `origin`: an entity of `physics`, outside it.
    fn grid(physics: &mut HavokWorld, origin: Vec3, n: u16, u: usize, v: usize) -> usize {
        let mut verts = Vec::new();
        for j in 0..=n {
            for i in 0..=n {
                let mut q = [0u16; 3];
                q[u] = i;
                q[v] = j;
                verts.push(q);
            }
        }
        let at = |i: u16, j: u16| j * (n + 1) + i;
        let mut tris = Vec::new();
        for j in 0..n {
            for i in 0..n {
                tris.push([at(i, j), at(i + 1, j), at(i + 1, j + 1)]);
                tris.push([at(i, j), at(i + 1, j + 1), at(i, j + 1)]);
            }
        }
        triangles(physics, origin, &verts, &tris)
    }

    /// A Havok world holding a fixed grid ([`grid`]), added as the game's single add adds it.
    fn world_of_grid(origin: Vec3, n: u16, u: usize, v: usize) -> (HavokWorld, usize) {
        let mut physics = HavokWorld::default();
        let g = grid(&mut physics, origin, n, u, v);
        physics.add_entity(g, DO_NOT_ACTIVATE, &mut NoListener);
        (physics, g)
    }

    fn run(boat: &mut (Boat, BoatHavok), input: BoatInput, world: &Sea, physics: &mut HavokWorld, at: &mut (Vec3, Quat), seconds: f32) {
        for _ in 0..(seconds * 60.0) as usize {
            step(boat, &input, world, physics, at, STEP);
        }
    }

    /// Driven at full throttle at a wall of triangles across the sea (z = 120, from 10 m under the
    /// water to 30 m over it), the hull stops at it: the bow never passes it by more than the step's
    /// penetration the solver works off, the boat loses its speed, and the wall's contact points are
    /// counted by the listener. No retail gate: no capture holds a boat against a wall.
    #[test]
    fn a_wall_of_triangles_stops_the_hull() {
        let (mut physics, _) = world_of_grid(Vec3::new(-20.0, -10.0, 120.0), 40, 0, 1);
        let mut boat = captured(&mut physics);
        let mut at = (Vec3::new(0.0, -0.2, 0.0), Quat::IDENTITY);
        let input = BoatInput { throttle: 1.0, ..BoatInput::default() };
        let mut fastest = 0.0f32;
        let mut touched = false;
        for _ in 0..(20.0 * 60.0) as usize {
            step(&mut boat, &input, &OPEN_SEA, &mut physics, &mut at, STEP);
            fastest = fastest.max(physics.motion(boat.1.body).linear_velocity().z);
            touched |= boat.1.contact_points() > 0;
            let bow = at.0 + at.1 * Vec3::new(0.0, 0.0, boat.0.box_max.z);
            assert!(bow.z < 120.0 + 0.6, "the bow at {} is through the wall", bow.z);
        }
        assert!(fastest * KMH > 60.0, "it reached the wall at speed: {} km/h", fastest * KMH);
        assert!(touched, "the wall's points reached the listener");
        let body = physics.motion(boat.1.body);
        assert!(body.linear_velocity().z.abs() < 1.0, "held against the wall it has no speed left: {}", body.linear_velocity().z);
        assert!(at.0.z > 100.0, "{:?}", at.0);
    }

    #[test]
    fn the_smoother_keeps_its_share_each_sixtieth() {
        assert_eq!(smooth(0.0, 1.0, 0.75, 0.0), 0.0);
        // One whole step is taken as the remainder: all of it.
        assert!((smooth(0.0, 1.0, 0.75, STEP) - 0.25).abs() < 1e-5);
        // Two steps: 1 − 0.75².
        assert!((smooth(0.0, 1.0, 0.75, 2.0 * STEP) - 0.4375).abs() < 1e-5);
        // Half a step blends in half of one.
        assert!((smooth(0.0, 1.0, 0.75, 0.5 * STEP) - 0.125).abs() < 1e-5);
        assert_eq!(smooth(0.0, 1.0, 0.75, 20.0), 1.0);
        assert_eq!(smooth(0.0, 1.0, 0.99995, 20.0), 0.0);
    }

    /// The spring records the capture's actor holds (`0x1F232400` `+0x16C`): each corner's place
    /// and its roll and pitch coefficients, which come through the sine table.
    #[test]
    fn the_springs_are_the_captured_actors() {
        let (boat, _) = captured(&mut HavokWorld::default());
        let s = &boat.springs;
        assert_eq!(s[0].lo, Vec3::new(-1.378_57, 0.6, 6.165_76));
        assert_eq!(s[0].hi, Vec3::new(-1.378_57, 1.0, 6.165_76));
        assert_eq!(s[3].lo, Vec3::new(1.378_57, 0.6, -6.218_77));
        assert_eq!([s[0].inward, s[1].inward, s[2].inward, s[3].inward], [(1.0, -1.0), (-1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]);
        for (spring, (roll, pitch)) in s.iter().zip([(0.407_25, 1.232_80), (-0.407_25, 1.232_80), (0.407_25, 0.0), (-0.407_25, 0.0)]) {
            assert!((spring.roll - roll).abs() < 1e-5 && (spring.pitch - pitch).abs() < 1e-5, "{spring:?}");
        }
        assert!((boat.com - Vec3::new(0.0, 0.826_66, -0.026_5)).length() < 1e-4, "{:?}", boat.com);
    }

    /// Left alone on flat water the boat settles where its four springs carry the world's gravity.
    /// The springs' push is in the velocity `WaterDragUp` then takes its share of, before gravity
    /// takes the rest, so at rest each spring is `9 / (4 × SpringLoSpeedStrength × (1 −
    /// WaterDragUp × dt))` deep: 0.3325 at 60 steps a second. The origin is 0.1 above the springs'
    /// ends.
    #[test]
    fn a_boat_floats_at_its_springs_rest_depth() {
        let mut physics = HavokWorld::default();
        let mut boat = captured(&mut physics);
        let mut at = (Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY);
        run(&mut boat, BoatInput::default(), &OPEN_SEA, &mut physics, &mut at, 30.0);
        let (boat, havok) = boat;
        let rest = 0.1 - 9.0 / (4.0 * 7.0 * (1.0 - 2.0 * STEP));
        assert!((at.0.y - rest).abs() < 0.01, "origin at {} against {rest}", at.0.y);
        let body = physics.motion(havok.body);
        assert!(body.linear_velocity().length() < 0.01 && body.angular_velocity().length() < 0.01, "{body:?}");
        assert!((at.1 * Vec3::Y).y > 0.999, "it sits level: {:?}", at.1);
        assert!((boat.drive.in_water - 1.0).abs() < 1e-3);
        assert_eq!(havok.contact_points(), 0);
    }

    /// Full throttle takes it to `MaxSpeed` and no further, along its forward.
    #[test]
    fn full_throttle_reaches_max_speed() {
        let mut physics = HavokWorld::default();
        let mut boat = captured(&mut physics);
        let mut at = (Vec3::new(0.0, -0.2, 0.0), Quat::IDENTITY);
        run(&mut boat, BoatInput { throttle: 1.0, ..BoatInput::default() }, &OPEN_SEA, &mut physics, &mut at, 40.0);
        let kmh = physics.motion(boat.1.body).linear_velocity().z * KMH;
        assert!((110.0..=121.0).contains(&kmh), "{kmh} km/h");
        assert!(at.0.z > 500.0 && at.0.x.abs() < 1.0, "{:?}", at.0);
        assert!(!boat.0.drive.reversing);
    }

    /// The brake input alone drives it astern, to `MaxSpeedReverse`.
    #[test]
    fn the_brake_input_reverses() {
        let mut physics = HavokWorld::default();
        let mut boat = captured(&mut physics);
        let mut at = (Vec3::new(0.0, -0.2, 0.0), Quat::IDENTITY);
        run(&mut boat, BoatInput { brake: 1.0, ..BoatInput::default() }, &OPEN_SEA, &mut physics, &mut at, 40.0);
        let kmh = physics.motion(boat.1.body).linear_velocity().z * KMH;
        assert!((-41.0..=-30.0).contains(&kmh), "{kmh} km/h");
        assert!(boat.0.drive.reversing);
    }

    /// A positive turn input yaws the boat toward +X: its left, the side of the Speed Boat's
    /// `hp_seat_fl` (0.65, 0, −2), and the turn the executable names `SteerLeft` (`FUN_00535590`).
    #[test]
    fn a_positive_turn_yaws_toward_plus_x() {
        let mut physics = HavokWorld::default();
        let mut boat = captured(&mut physics);
        let mut at = (Vec3::new(0.0, -0.2, 0.0), Quat::IDENTITY);
        run(&mut boat, BoatInput { throttle: 1.0, turn: 1.0, ..BoatInput::default() }, &OPEN_SEA, &mut physics, &mut at, 3.0);
        let forward = at.1 * Vec3::Z;
        assert!(forward.x > 0.2, "forward {forward:?}");
        assert!(physics.motion(boat.1.body).angular_velocity().y > 0.0);
    }

    /// The player's left, keyboard A with W, through the boat mapper, the boat ring and the boat's
    /// handler, yaws the boat toward +X; right toward −X.
    #[test]
    fn stick_left_steers_the_boat_left() {
        use crate::command::{handle_command, CommandRing};
        use crate::components::{VehicleClass, VehicleControls};
        use crate::controls::{action, map_boat, InputRecord, PAD_LEN, VEHICLE_MASK};
        let heading = |turn_key: usize| {
            let mut keys = [false; 25];
            keys[action::FORWARD] = true;
            keys[turn_key] = true;
            let rec = InputRecord::new([0; PAD_LEN], keys, [0.0, 0.0], 0.18, VEHICLE_MASK, 0);
            let mut ring = CommandRing::boat_heli();
            let channel = ring.subscribe().unwrap();
            for r in map_boat(&rec, 7).commands {
                assert!(ring.enqueue(r));
            }
            let mut c = VehicleControls::default();
            for r in ring.drain_channel(channel) {
                assert!(handle_command(VehicleClass::Boat, &mut c, false, &r));
            }
            let input = BoatInput { throttle: c.boat_throttle, brake: c.boat_brake, turn: c.boat_turn, handbrake: c.boat_handbrake };
            let mut physics = HavokWorld::default();
            let mut boat = captured(&mut physics);
            let mut at = (Vec3::new(0.0, -0.2, 0.0), Quat::IDENTITY);
            run(&mut boat, input, &OPEN_SEA, &mut physics, &mut at, 3.0);
            at.1 * Vec3::Z
        };
        let left = heading(action::MOVE_LEFT);
        assert!(left.x > 0.2, "left turns toward +X: {left:?}");
        let right = heading(action::MOVE_RIGHT);
        assert!(right.x < -0.2, "right turns toward -X: {right:?}");
    }

    /// Dropped onto a floor of triangles above the water (a beach: no water under it), the hull comes
    /// to rest on it: the hull's surface (the box's bottom, 0.57766 under the origin, which is the
    /// hull's vertices and its 0.05 convex radius) on the triangles' 0.01 radius, held there by contact
    /// points the listener counts, out of the water, at rest. No retail gate: no capture holds a
    /// beached boat.
    #[test]
    fn a_boat_on_a_floor_of_triangles_rests_on_it() {
        let beach = Sea { water: None, ground: Some(5.0) };
        let (mut physics, _) = world_of_grid(Vec3::new(-10.0, 5.0, -10.0), 20, 0, 2);
        let mut boat = captured(&mut physics);
        let mut at = (Vec3::new(0.0, 7.0, 0.0), Quat::IDENTITY);
        run(&mut boat, BoatInput::default(), &beach, &mut physics, &mut at, 10.0);
        let (boat, havok) = boat;
        let rest = 5.0 + 0.577_66 + 0.01;
        assert!((at.0.y - rest).abs() < 0.05, "origin at {} against {rest}", at.0.y);
        assert!(havok.contact_points() > 0 && boat.drive.contacts > 0, "{} points", havok.contact_points());
        assert!(boat.in_contact > 5.0, "in contact for {} s", boat.in_contact);
        assert!(boat.drive.in_water < 0.01);
        let body = physics.motion(havok.body);
        assert!(body.linear_velocity().length() < 0.2, "{:?}", body.linear_velocity());
        assert!((at.1 * Vec3::Y).y > 0.99, "it sits level: {:?}", at.1);
    }

    /// A boat added to the world: its link adds its action and wakes it in the add, so the first
    /// step's cleanup moves its island to the active array and the action runs from that step on; a
    /// floor under it gives its island an agent entry, the boat A of it (the single add reports the
    /// new body first). No retail gate: the captures hold no add.
    #[test]
    fn an_added_boat_is_awake_with_its_action_from_the_first_step() {
        let beach = Sea { water: None, ground: Some(5.0) };
        let (mut physics, floor) = world_of_grid(Vec3::new(-10.0, 5.0, -10.0), 20, 0, 2);
        let mut boat = captured(&mut physics);
        // The hull's bottom 0.58 under its origin, through the floor at y = 5.
        let mut at = (Vec3::new(0.0, 5.4, 0.0), Quat::IDENTITY);
        step(&mut boat, &BoatInput::default(), &beach, &mut physics, &mut at, STEP);
        let body = boat.1.body;
        let island = physics.entities.bodies[body].island().expect("the boat is in an island");
        assert_eq!([floor, body].map(|e| physics.entities.bodies[e].uid), [0, 1]);
        assert_eq!((physics.active_islands().to_vec(), physics.inactive_islands().is_empty()), (vec![island], true));
        assert_eq!((physics.action(boat.1.action).island(), physics.island(island).actions.clone()), (Some(island), vec![Some(boat.1.action)]));
        assert_eq!(entry_bodies(&physics.island(island).track), [(body, floor)]);
    }

    /// Two boats of different system groups whose boxes overlap when the world adds them: the second
    /// add's pair of two non-fixed bodies in different islands queues the merge (`FUN_006B1200`
    /// under the add's lock), which runs when the add unlocks: one island holds both boats and both
    /// actions, awake from the first step, and the two hulls push each other apart. No retail gate:
    /// no capture holds a contact between two non-fixed bodies.
    #[test]
    fn two_boats_that_meet_share_an_island() {
        let mut physics = HavokWorld::default();
        let (mut a, mut b) = (captured(&mut physics), captured_in_group(&mut physics, 1));
        let mut at = [(Vec3::new(0.0, -0.2, 0.0), Quat::IDENTITY), (Vec3::new(2.0, -0.2, 0.0), Quat::IDENTITY)];
        step_boats(&mut [&mut a, &mut b], &BoatInput::default(), &OPEN_SEA, &mut physics, &mut at, STEP);
        let island = physics.entities.bodies[a.1.body].island().expect("boat a is in an island");
        assert_eq!(physics.island(island).entities, [a.1.body, b.1.body]);
        assert_eq!(physics.island(island).actions, [Some(a.1.action), Some(b.1.action)]);
        assert_eq!(physics.active_islands(), [island]);
        assert_eq!(entry_bodies(&physics.island(island).track), [(b.1.body, a.1.body)]);
        for _ in 0..240 {
            step_boats(&mut [&mut a, &mut b], &BoatInput::default(), &OPEN_SEA, &mut physics, &mut at, STEP);
        }
        let gap = at[1].0.x - at[0].0.x;
        assert!(gap > 2.0 * CAPTURED_BOX.1.x - 0.1, "the hulls were pushed apart: {gap} m between the origins");
    }

    /// The boat's answer to its link when its island was put to sleep (`0x447300`): afloat it may
    /// not sleep, so its island is active after every step however still it lies; on a beach with
    /// its hull in contact for a second it may, and its island goes to the inactive array, the action
    /// no longer applied. The bodies here sample for deactivation as built bodies do (the rigid-body
    /// constructor's setDeactivator `0x8D52D0`). No retail gate for the course; the captures' boats
    /// are afloat, vetoed and active (`n9/game/gate_activation.py`).
    #[test]
    fn a_floating_boat_vetoes_its_sleep_and_a_beached_one_sleeps() {
        let mut physics = HavokWorld::default();
        let mut boat = captured(&mut physics);
        physics.entities.bodies[boat.1.body].set_deactivator(hkp::Deactivator::Spatial, None);
        let mut at = (Vec3::new(0.0, -0.2, 0.0), Quat::IDENTITY);
        for n in 0..(30.0 * 60.0) as usize {
            step(&mut boat, &BoatInput::default(), &OPEN_SEA, &mut physics, &mut at, STEP);
            assert_eq!(physics.active_islands().len(), 1, "step {n}: the floating boat's island is active");
        }
        assert!(!boat.0.may_sleep());
        assert!(physics.motion(boat.1.body).linear_velocity().length() < 0.01);

        let beach = Sea { water: None, ground: Some(5.0) };
        let (mut physics, _) = world_of_grid(Vec3::new(-10.0, 5.0, -10.0), 20, 0, 2);
        let mut boat = captured(&mut physics);
        physics.entities.bodies[boat.1.body].set_deactivator(hkp::Deactivator::Spatial, None);
        let mut at = (Vec3::new(0.0, 5.7, 0.0), Quat::IDENTITY);
        let mut slept_at = None;
        for n in 0..(60.0 * 60.0) as usize {
            step(&mut boat, &BoatInput::default(), &beach, &mut physics, &mut at, STEP);
            if physics.active_islands().is_empty() {
                slept_at = Some(n);
                break;
            }
        }
        let n = slept_at.expect("the beached boat never slept");
        assert!(boat.0.may_sleep() && boat.0.in_contact >= 1.0, "asleep at step {n}: in contact {} s", boat.0.in_contact);
        let m = physics.motion(boat.1.body);
        assert_eq!((m.linear_velocity, m.angular_velocity), ([0.0; 4], [0.0; 4]));
        let held = boat.0.in_contact;
        step(&mut boat, &BoatInput::default(), &beach, &mut physics, &mut at, STEP);
        assert_eq!(boat.0.in_contact, held, "a sleeping island's action is not applied");
    }

    /// The three boats of the captures `20261103_new-game-first-mission-start` and
    /// `20261021_chris-jacobs-flying-winch` (`capture_boats.txt` of `mercs2_physics`'
    /// `gate_data/n9_islands`, whose generator is
    /// <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n9/gate/islands/gate_tables_islands.py>):
    /// with each captured action's `+0x15C`, `+0x160` and listener `+0x14`, [`Boat::may_sleep`]
    /// answers no, each body's island is in the active array, and each link's `+0x5A` is
    /// [`LINK_WAKES_ON_ADD`]. This runs `0x447300`'s port on captured words and shows its answer
    /// consistent with the islands' state; no capture holds a boat whose action lets it sleep.
    #[test]
    fn the_captured_boats_veto_their_sleep() {
        let text = include_str!("../../mercs2_physics/src/hkp/gate_data/n9_islands/capture_boats.txt");
        let mut rows = 0;
        for line in text.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
            let w: Vec<u32> = line.split_whitespace().filter(|t| *t != "|").map(|t| u32::from_str_radix(t, 16).unwrap_or_else(|e| panic!("{t:?}: {e}"))).collect();
            let [capture, uid, ground, water, listener, in_contact, active, link_5a] = w[..] else { panic!("capture_boats.txt: {line:?}") };
            let mut boat = Boat::with_box(speed_boat(), CAPTURED_BOX.0, CAPTURED_BOX.1);
            (boat.ground, boat.water, boat.in_contact) = (f32::from_bits(ground), f32::from_bits(water), f32::from_bits(in_contact));
            assert_eq!(listener, 1, "capture {capture} uid 0x{uid:X}: the action has its listener");
            assert!(!boat.may_sleep(), "capture {capture} uid 0x{uid:X}");
            assert_eq!((active, link_5a == 1), (1, LINK_WAKES_ON_ADD), "capture {capture} uid 0x{uid:X}");
            rows += 1;
        }
        assert_eq!(rows, 3);
    }
}

/// The vectors of the exe's own functions that this file's items port (`tests/fn_vectors/`).
#[cfg(test)]
mod fn_vectors {
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The little-endian word at `off` of a captured buffer.
    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    fn is_snan_bits(b: u32) -> bool {
        (b & 0x7F80_0000) == 0x7F80_0000 && (b & 0x007F_FFFF) != 0 && (b & 0x0040_0000) == 0
    }

    /// Whether a row has a signalling-NaN float input. The harness's `fld m32` keeps a signalling NaN's bits, where the real
    /// x87 quiets it at the load (main, 2026-12-21, the brief's signalling-NaN rule; INFERRED from Intel's manual, not run on
    /// hardware). On such a row, `same_f32` sets the top mantissa bit of every NaN on both sides before it compares.
    fn row_has_snan(input_bits: &[u32]) -> bool {
        input_bits.iter().any(|&b| is_snan_bits(b))
    }

    /// Bit-for-bit, with two allowances and no others. The first: on a signalling-NaN row (`snan_row`) the top mantissa bit is
    /// set on both sides first. The second: the x86 indefinite NaN `0xFFC00000` the exe's SSE and x87 make for an invalid
    /// operation, against `0x7FC00000`, which arm64 (this host) makes for the same Rust. IEEE 754 leaves that sign to the
    /// host; that exact pair is the only pair allowed, the other way round is a difference.
    fn same_f32(rust: f32, exe_bits: u32, snan_row: bool) -> bool {
        const QUIET: u32 = 0x0040_0000;
        let (mut r, mut e) = (rust.to_bits(), exe_bits);
        if snan_row {
            if rust.is_nan() {
                r |= QUIET;
            }
            if f32::from_bits(e).is_nan() {
                e |= QUIET;
            }
        }
        r == e || (e == 0xFFC0_0000 && r == 0x7FC0_0000)
    }

    /// `0x88A860`, `times_conjugate(a, b)`: the exe reads `a` and `b` through two stack pointers and writes four floats
    /// through the out pointer in `ecx`. The function has no branches; the edge values and the seeded rows reach every
    /// operation. All 427 returned rows are compared, bit for bit (with the rules above).
    #[test]
    fn fn_0088a860_times_conjugate() {
        let v = Vectors::parse(include_str!("../tests/fn_vectors/0088a860.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0088a860"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len() - ok.len()), (427, 0));
        for c in ok {
            let (a_in, b_in) = (&c.inputs[0], &c.inputs[1]);
            let a: [f32; 4] = std::array::from_fn(|i| f32::from_bits(word(a_in, 4 * i)));
            let b: [f32; 4] = std::array::from_fn(|i| f32::from_bits(word(b_in, 4 * i)));
            let got = times_conjugate(a, b);
            let inputs: Vec<u32> = (0..4).map(|i| word(a_in, 4 * i)).chain((0..4).map(|i| word(b_in, 4 * i))).collect();
            let snan = row_has_snan(&inputs);
            for (i, g) in got.into_iter().enumerate() {
                assert!(same_f32(g, word(&c.outputs[0], 4 * i), snan), "case {} component {i}: a {a:?} b {b:?} = {g:?}", c.index);
            }
        }
    }

    /// `0x825370`, `level_frame(forward)`: the exe reads the forward vector through `eax` and writes three vec4 rows through
    /// its out pointer (right, up, forward), each with a zero fourth lane. The test compares the port's nine values at the
    /// vec4 offsets and checks the exe's fourth lanes are zero. The reference branch (forward x and z zero, or not) and the
    /// zero vector are reached; all 362 returned rows are compared, bit for bit (with the rules above).
    #[test]
    fn fn_00825370_level_frame() {
        let v = Vectors::parse(include_str!("../tests/fn_vectors/00825370.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00825370"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len() - ok.len()), (362, 0));
        let mut reference_flat = 0usize;
        let mut reference_tilted = 0usize;
        for c in ok {
            let f = &c.inputs[0];
            let forward: [f32; 3] = std::array::from_fn(|i| f32::from_bits(word(f, 4 * i)));
            if forward[0] == 0.0 && forward[2] == 0.0 {
                reference_flat += 1;
            } else {
                reference_tilted += 1;
            }
            let got = level_frame(forward);
            let out = &c.outputs[0];
            let snan = row_has_snan(&(0..3).map(|i| word(f, 4 * i)).collect::<Vec<u32>>());
            for (r, row) in got.iter().enumerate() {
                for (k, g) in row.iter().enumerate() {
                    assert!(same_f32(*g, word(out, 16 * r + 4 * k), snan), "case {} row {r} lane {k}: forward {forward:?} = {g:?}", c.index);
                }
                assert_eq!(word(out, 16 * r + 12), 0, "case {} row {r}: the exe's fourth lane", c.index);
            }
        }
        assert!(reference_flat > 0 && reference_tilted > 0, "a reference branch is not reached: {reference_flat} flat, {reference_tilted} tilted");
    }
}
