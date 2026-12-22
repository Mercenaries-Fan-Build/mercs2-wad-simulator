//! Vehicle / on-foot camera modes (`camera_code_map.md` §4).
//!
//! Camera **modes are data, not code branches**: each controlled object carries a mode-specific ECS
//! component (`CameraCarPreset` `FUN_006401b0` / `CameraTank` / `CameraTurret` / `CameraHelicopter`
//! + `HumanCameraModifier`). At runtime the engine selects the mode by the currently-ridden object
//! (`(*(owner+0x2c))()` returns 4 = a vehicle chase mode, 3 = on-foot — the same "which vehicle am I
//! in" resolution the seat/ride rings produce). We reproduce: the ridden vehicle's [`VehicleClass`]
//! picks the mode; the mode's preset + the look axis yield a chase pose.
//!
//! [`CameraPreset`] and [`chase_pose`] are structural placeholders. The car camera, which cars and
//! boats ride, is [`CarCamera`]: the executable's chase update over the vehicle's `CameraCarPreset`
//! record.

use glam::{Quat, Vec3};

use crate::components::VehicleClass;

/// The per-vehicle camera mode selected by the ridden object (`camera_code_map.md` §4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraMode {
    /// `(*(owner+0x2c))() == 3` — on-foot (`HumanCameraModifier`).
    OnFoot,
    /// `CameraCarPreset` chase cam (cars, bikes).
    Car,
    /// `CameraTank` (pitch/yaw readouts, `Tank Camera`).
    Tank,
    /// `CameraTurret` (`CamOffset`, pitch/yaw clamp).
    Turret,
    /// `CameraHelicopter` (`CamDistToHeli`).
    Helicopter,
    /// Boat chase (shares the car-style preset shape).
    Boat,
}

impl CameraMode {
    /// The mode a vehicle of `class` selects when it is the ridden object (`== 4` vehicle-chase
    /// branch of `FUN_0060f6d0`); the on-foot `== 3` branch is [`CameraMode::OnFoot`].
    pub fn for_class(class: VehicleClass) -> Self {
        match class {
            VehicleClass::Car | VehicleClass::Bike | VehicleClass::Jet => CameraMode::Car,
            VehicleClass::Tank => CameraMode::Tank,
            VehicleClass::Helicopter => CameraMode::Helicopter,
            VehicleClass::Boat => CameraMode::Boat,
        }
    }
}

/// A chase-cam preset — the bag of tunables `camera.md` lists (`CameraOffset`, `CameraPitchOffset`,
/// `CameraYawOffset`, `CameraZoomOffset`, `CameraBlendTime`, `DefaultFov`/`MaxFov`/`FovMaxSpeed`).
/// One ECS component per mode (`CameraCarPreset` `0x50`, `CameraTank` `0xc0`, …). Values CONFIRM-LIVE.
#[derive(Clone, Copy, Debug)]
pub struct CameraPreset {
    /// `CameraOffset` — chase offset in the vehicle's local frame (behind + above).
    pub offset: Vec3,
    /// `CameraPitchOffset` — base downward tilt (radians).
    pub pitch_offset: f32,
    /// `CameraYawOffset` — base yaw bias (radians).
    pub yaw_offset: f32,
    /// `CameraZoomOffset` — extra pull-back along the view axis.
    pub zoom_offset: f32,
    /// `CameraBlendTime` — seconds to blend into this preset (`CameraBlendTime @825109e0`).
    pub blend_time: f32,
    /// `DefaultFov` (radians).
    pub default_fov: f32,
    /// `MaxFov` (radians) — the speed-widened cap.
    pub max_fov: f32,
    /// `FovMaxSpeed` — speed at which FOV reaches `max_fov`.
    pub fov_max_speed: f32,
    /// Look-height above the vehicle origin the camera aims at.
    pub look_height: f32,
}

impl CameraPreset {
    /// Placeholder car chase preset. CONFIRM-LIVE.
    pub fn car() -> Self {
        Self {
            offset: Vec3::new(0.0, 2.2, -6.0),
            pitch_offset: 0.15,
            yaw_offset: 0.0,
            zoom_offset: 0.0,
            blend_time: 0.4,
            default_fov: std::f32::consts::FRAC_PI_3, // 60°
            max_fov: 1.2217,          // 70°
            fov_max_speed: 30.0,
            look_height: 1.2,
        }
    }
    /// Placeholder tank preset — higher, further back, wider. CONFIRM-LIVE.
    pub fn tank() -> Self {
        Self {
            offset: Vec3::new(0.0, 3.5, -8.5),
            pitch_offset: 0.22,
            look_height: 1.8,
            ..Self::car()
        }
    }
    /// Placeholder helicopter preset. CONFIRM-LIVE.
    pub fn helicopter() -> Self {
        Self {
            offset: Vec3::new(0.0, 3.0, -10.0),
            pitch_offset: 0.1,
            look_height: 0.0,
            ..Self::car()
        }
    }
    /// Placeholder turret preset (`CamOffset`, tight). CONFIRM-LIVE.
    pub fn turret() -> Self {
        Self {
            offset: Vec3::new(0.0, 1.5, -3.5),
            look_height: 1.4,
            ..Self::car()
        }
    }

    pub fn for_mode(mode: CameraMode) -> Self {
        match mode {
            CameraMode::Tank => Self::tank(),
            CameraMode::Helicopter => Self::helicopter(),
            CameraMode::Turret => Self::turret(),
            _ => Self::car(),
        }
    }
}

/// The resolved camera pose a mode produces this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraPose {
    /// World-space eye position.
    pub position: Vec3,
    /// World-space point the camera looks at.
    pub target: Vec3,
    /// Vertical field of view (radians).
    pub fov: f32,
}

/// Compute the chase pose for a vehicle at `vehicle_pos`/`vehicle_rot`, given the player's look
/// axis (`look_yaw`/`look_pitch`, radians — right-stick / mouse delta accumulated by the input
/// layer) and the vehicle's forward `speed` (for the FOV widening).
///
/// Mirrors the mode-cluster apply (§4/§5): orbit the preset offset by (vehicle yaw + look yaw),
/// tilt by (preset pitch + look pitch, clamped), pull back by the zoom, aim at the vehicle + look
/// height, widen FOV with speed. The exact per-axis math is `CONFIRM-LIVE` (string-stripped).
pub fn chase_pose(
    preset: &CameraPreset,
    vehicle_pos: Vec3,
    vehicle_rot: Quat,
    look_yaw: f32,
    look_pitch: f32,
    speed: f32,
) -> CameraPose {
    // Orbit basis: vehicle yaw composed with the look yaw/pitch, about world up / camera right.
    let yaw = preset.yaw_offset + look_yaw;
    // CONFIRM-LIVE: pitch clamp band (Xbox `WARNING [PitchMin > PitchMax]`); placeholder ±80°.
    let pitch = (preset.pitch_offset + look_pitch).clamp(-1.4, 1.4);

    let orbit = vehicle_rot * Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch);
    let mut eye_offset = orbit * preset.offset;
    // Extra pull-back along the offset direction.
    if preset.zoom_offset != 0.0 {
        eye_offset += eye_offset.normalize_or_zero() * preset.zoom_offset;
    }
    let position = vehicle_pos + eye_offset;
    let target = vehicle_pos + Vec3::Y * preset.look_height;

    // Speed-tied FOV widening (`FovMaxSpeed` → `MaxFov`).
    let t = (speed.abs() / preset.fov_max_speed.max(1e-3)).clamp(0.0, 1.0);
    let fov = preset.default_fov + (preset.max_fov - preset.default_fov) * t;

    CameraPose { position, target, fov }
}

/// The car camera's view for a frame: where it looks from and toward, and its field of view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CarView {
    /// The point looked at: the vehicle's origin plus its preset's `FocusOffset`.
    pub target: Vec3,
    /// Yaw, radians: 0 looks along +Z, positive turns toward +X (`D3DXMatrixRotationY`).
    pub yaw: f32,
    /// Elevation, radians, positive up (the `RotX` argument negated).
    pub pitch: f32,
    /// The eye's distance back from `target` along the view.
    pub distance: f32,
    /// Field of view, degrees.
    pub fov: f32,
}

impl CarView {
    /// The direction the camera looks.
    pub fn forward(&self) -> Vec3 {
        Vec3::new(self.pitch.cos() * self.yaw.sin(), self.pitch.sin(), self.pitch.cos() * self.yaw.cos())
    }

    /// The eye: `target − forward · distance`.
    pub fn eye(&self) -> Vec3 {
        self.target - self.forward() * self.distance
    }
}

/// What the car camera reads of the vehicle it rides each frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CarCameraVehicle {
    pub position: Vec3,
    pub rotation: Quat,
    /// World velocity, m/s.
    pub velocity: Vec3,
    /// The vehicle's steering as its drive holds it (a car's `+0x28`), which holds the camera's
    /// reverse timer at 0 while its square is above 0.1 (`FUN_00716580`).
    pub steer: f32,
    /// What the vehicle-pitch filter's call condition reads of the vehicle's physics actor.
    pub actor: PitchSource,
}

/// The vehicle's physics actor as the car camera reads it for its vehicle-pitch filter: the type its
/// vt+0xE0 returns and, for a car, its drive's wheel count (`[actor+0x158]+0x208`).
///
/// `FUN_00716E30` hands the actor of `0x432740(cam+0x20)` to the look update `0x717130` only when its
/// type is 2, else none (`0x716E45`–`0x716E69`); with none the filter `FUN_007179C0` is not called
/// (`0x71731D`), and the filter skips itself when the actor's drive has 2 wheels (`0x7179D0`–`0x7179E2`).
/// Executed on the captures: the new-game boat's actor (`0x1F0AD280`) has type 10, so the filter is not
/// called; the mid-mission car's (`0x1CECB1E0`) type 2 and its drive 4 wheels, so it runs
/// (`camera_collision/gates/gate_pitch_filter.py` of the notes repo).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PitchSource {
    /// The physics actor's type (vt+0xE0).
    pub actor_type: u32,
    /// The drive's wheel count (`+0x208` of the object at actor `+0x158`), when there is a drive.
    pub wheels: Option<u32>,
}

/// The physics actor type of a `_CarPhysicsV2` vehicle (`PgPhysicsActorCar`, vtable `0xBA94A0`).
pub const ACTOR_TYPE_CAR: u32 = 2;
/// The physics actor type of a `_BoatPhysics` vehicle (vtable `0xBA9200`).
pub const ACTOR_TYPE_BOAT: u32 = 10;

impl PitchSource {
    /// The actor a vehicle of `class` has, its class being the template's physics component
    /// (`_CarPhysicsV2` → [`VehicleClass::Car`], `_BoatPhysics` → [`VehicleClass::Boat`], the
    /// engine's `unit_archetype`), with `wheels` its car drive's wheel set. A 2-wheeled car (a
    /// [`VehicleClass::Bike`]) is a `_CarPhysicsV2` actor too (`numWheels == 2`, the notes repo's
    /// [vehicle code map](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_code_map.md)
    /// §3, row C). The actor types of the other classes are not read: an error names the class.
    pub fn of(class: VehicleClass, wheels: Option<usize>) -> Result<Self, String> {
        match class {
            VehicleClass::Car | VehicleClass::Bike => {
                let wheels = wheels.ok_or_else(|| format!("a {class:?} vehicle without a wheel set"))?;
                let wheels = u32::try_from(wheels).map_err(|e| format!("{wheels} wheels: {e}"))?;
                Ok(PitchSource { actor_type: ACTOR_TYPE_CAR, wheels: Some(wheels) })
            }
            VehicleClass::Boat => Ok(PitchSource { actor_type: ACTOR_TYPE_BOAT, wheels: None }),
            other => Err(format!("the physics actor type of a {other:?} vehicle is not read")),
        }
    }

    /// Whether the car camera runs its vehicle-pitch filter: only for a type-2 actor whose drive has
    /// not 2 wheels.
    pub fn filters_pitch(&self) -> bool {
        self.actor_type == ACTOR_TYPE_CAR && self.wheels != Some(2)
    }
}

/// `[0xB977F8]`: a `FovMaxSpeed` (`+0x6B8`) at or under this makes the speed share 1.
const FOV_SPEED_MIN: f32 = f32::from_bits(0x38D1_B717);
/// `[0xBA8734]`: m/s to km/h.
const KMH: f32 = f32::from_bits(0x4066_6666);

/// `FUN_00717040`: the car camera's chase distance, `+0x648` (the decaying extra) plus the stick length blended by the
/// speed share. `near`, `far`, `fov_max_speed` and `extra` are the camera's `+0x670`, `+0x674`, `+0x6B8` and `+0x648`;
/// `actor` is the physics actor `0x432740(cam+0x20)` answers, as the closure of its vtable `+0x4C` call (a pointer to its
/// velocity, called whatever `fov_max_speed` is), and `suppressed` the byte at `0xDFBD75`. With no actor, or with `suppressed`, the share stays 0 and the
/// result is `extra + near`, and the closure is not called. Otherwise, with `fov_max_speed` over 1e-4 (`[0xB977F8]`), the
/// share is the velocity's length (SSE sums `x²+y²`, then `+z²`, rooted by `0x401740`, an `fsqrt`) over `fov_max_speed`
/// times 3.6 (`[0xBA8734]`) on the x87 stack, stored as a float: under 0 (compared at full precision) it is 0, over 1 it
/// is 1 (a NaN stays); with `fov_max_speed` at 1e-4 or under (or NaN) it is 1. The result is `extra + ((1 − t)·near +
/// far·t)`. The camera's own update (`CarCamera::update`) blends by its own formula and does not call this.
pub fn chase_distance(near: f32, far: f32, fov_max_speed: f32, extra: f32, suppressed: bool, actor: Option<&mut dyn FnMut() -> [f32; 3]>) -> f32 {
    use mercs2_physics::hkp::sse::{add, mul, sub};
    use mercs2_physics::hkp::x87::{fdiv, fmul, fsqrt, ld, st};
    let mut share = near;
    if let (Some(velocity), false) = (actor, suppressed) {
        let [x, y, z] = velocity();
        let t = if fov_max_speed > FOV_SPEED_MIN {
            let squares = add(add(mul(x, x), mul(y, y)), mul(z, z));
            let full = fmul(fdiv(fsqrt(squares), ld(fov_max_speed)), ld(KMH));
            let stored = st(full);
            if 0.0 > full {
                0.0
            } else if stored > 1.0 {
                1.0
            } else {
                stored
            }
        } else {
            1.0
        };
        share = add(mul(sub(1.0, t), near), mul(far, t));
    }
    add(extra, share)
}

/// The car camera (vtable `0xBD2060`, mode 8; boats ride it too): its message handler `0x717B00`
/// and its chase update `FUN_00716E30`, built from a [`CameraCarPreset`] (`FUN_00715D20`).
///
/// [`CameraCarPreset`]: mercs2_formats::camera_car_preset::CameraCarPreset
#[derive(Clone, Debug)]
pub struct CarCamera {
    preset: mercs2_formats::camera_car_preset::CameraCarPreset,
    /// `+0x6BC`: the handle whose look records the camera takes (its constructor's owner).
    owner: u32,
    /// `+0x614`, `+0x610`: the look stick's yaw (positive right) and pitch (positive up).
    look: [f32; 2],
    /// `+0x10`, `+0x14`: the mouse's motion × sensitivity.
    mouse: [f32; 2],
    /// `+0x6C8`: look-back held this frame.
    look_back: bool,
    /// `+0x6C9`: a recentre is running.
    recentring: bool,
    /// `+0x6CB`: the look pitch eases back to `DefaultPitch` (set by a recentre or a snap).
    pitch_recentre: bool,
    /// `+0x64C`: the free-look timer.
    timer: f32,
    /// `+0x640`, `+0x644`: the smoothed look stick.
    smoothed: [f32; 2],
    /// `+0x654`: the vehicle goes forward; `+0x6C0` the time it has gone backward.
    forward: bool,
    backward_time: f32,
    /// `+0x634`, `+0x630`: the heading spring's angle and rate.
    spring: f32,
    spring_rate: f32,
    /// `+0x620`: the look pitch; `+0x63C` the filtered vehicle pitch.
    pitch: f32,
    vehicle_pitch: f32,
    /// `+0x6C4`: how long look-back has been held; `+0x6CA` the snap back its release asks for, set
    /// by the free-look timer on the release and cleared by it the frame after.
    look_back_time: f32,
    snap: bool,
    /// `+0x658`: the target's height.
    height: Option<f32>,
    /// The yaw the camera last looked at (its quaternion `+0x34`).
    yaw: Option<f32>,
}

/// `+0x66C`: the blend back from a free look, seconds (the constructor's 0.5).
const BLEND_TIME: f32 = 0.5;
/// `+0x678`, `+0x67C`: the look stick's yaw and pitch rates, radians a second.
const STICK_YAW_RATE: f32 = 2.0;
const STICK_PITCH_RATE: f32 = 1.0;
/// `+0x680`: how long look-back is held before the camera turns round.
const LOOK_BACK_HOLD: f32 = 0.25;
/// The mouse look (`0x71721F`–`0x717273`): the value times `−π/180` (`[0xBEB484]`) for yaw and
/// `π/180` (`[0xBEB314]`) for pitch, times `dt · 29.999998` (`[0xBEB480]`), times 0.5 (`[0xBEA940]`)
/// for yaw and 0.25 (`[0xBEB478]`) for pitch, those last two products in double.
const MOUSE_YAW_RADIANS: f32 = f32::from_bits(0xBC8E_FA35);
const MOUSE_PITCH_RADIANS: f32 = f32::from_bits(0x3C8E_FA35);
const MOUSE_FRAMES: f32 = f32::from_bits(0x41EF_FFFF);
const MOUSE_YAW_SHARE: f64 = 0.5;
const MOUSE_PITCH_SHARE: f64 = 0.25;
/// A frame has mouse motion when either value's magnitude is past this (`[0xB92B3C]`).
const MOUSE_EPSILON: f32 = f32::from_bits(0x3727_C5AC);
/// `YawResetTime` × this is the hold `+0x668` (`[0xBEB5B4]`, at `0x6A6540`).
const YAW_RESET_SCALE: f32 = f32::from_bits(0x3DAA_AAAB);
/// The look pitch's range, radians.
const PITCH_MIN: f32 = -1.2;
const PITCH_MAX: f32 = 0.25;
/// The vehicle-pitch filter's share per frame (`FUN_007179C0`).
const VEHICLE_PITCH_SHARE: f32 = 0.05;
/// The target's fall smoothing (`FUN_00714D90`'s `f`).
const HEIGHT_KEEP: f32 = 0.8;

/// `a` wrapped to [−π, π).
fn wrap(a: f32) -> f32 {
    (a + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
}

/// The heading of a direction, as the camera's yaw (0 along +Z, positive toward +X).
fn heading(v: Vec3) -> f32 {
    v.x.atan2(v.z)
}

impl CarCamera {
    /// The car camera `owner` rides, from `preset`.
    pub fn new(preset: mercs2_formats::camera_car_preset::CameraCarPreset, owner: u32) -> Self {
        CarCamera {
            preset,
            owner,
            look: [0.0; 2],
            mouse: [0.0; 2],
            look_back: false,
            recentring: false,
            pitch_recentre: false,
            timer: 0.0,
            smoothed: [0.0; 2],
            forward: true,
            backward_time: 0.0,
            spring: 0.0,
            spring_rate: 0.0,
            pitch: preset.default_pitch,
            vehicle_pitch: 0.0,
            look_back_time: 0.0,
            snap: false,
            height: None,
            yaw: None,
        }
    }

    /// The preset the camera was built from.
    pub fn preset(&self) -> &mercs2_formats::camera_car_preset::CameraCarPreset {
        &self.preset
    }

    /// The message handler `0x717B00`: a record whose `h1` is not the camera's owner is dropped; the
    /// look records set the fields the next update reads. `invert` is the viewport's `[Joystick]
    /// Invert` (`slot+0x610`), under which the look ring's drain negates the pitch record
    /// (`0x70F3EE`). The view toggle (`+0x618`, the in-vehicle view) is taken and not acted on: the
    /// in-vehicle view (`FUN_00716360`) is not read.
    pub fn message(&mut self, rec: &crate::controls::CameraRecord, invert: bool) {
        use crate::controls::look;
        if rec.h1 != self.owner {
            return;
        }
        match rec.id {
            look::YAW => self.look[0] = rec.value,
            look::PITCH => self.look[1] = if invert { rec.value * -1.0 } else { rec.value },
            look::MOUSE_X => self.mouse[0] = rec.value,
            look::MOUSE_Y => self.mouse[1] = rec.value,
            look::LOOK_BACK => self.look_back = true,
            look::RECENTRE => {
                self.timer = BLEND_TIME;
                self.recentring = true;
            }
            _ => {}
        }
    }

    /// The chase update `FUN_00716E30` for a frame of `dt` seconds.
    ///
    /// 1. The free-look timer (`FUN_00717780`): a recentre (and the pitch's ease back) ends when the
    ///    timer is under 1e-4 or the look stick passes `0.1` on either axis (squared); a snap asked
    ///    for last frame zeroes the timer and eases the pitch back. While a recentre runs, the timer
    ///    runs down and the look stick and its smoothing read 0; the mouse still turns the view and
    ///    does not restart the timer. Otherwise a yaw stick past `x² = 0.1` or any mouse motion sets
    ///    the timer to `0.5 + YawResetTime·(1/12)`; else the yaw stick reads 0 and the timer runs
    ///    down, but only while the vehicle goes faster than 2 m/s or the timer is above 0.5: parked,
    ///    it stops within a frame under 0.5, where `w` (step 6) is just under 1, and with C the last
    ///    yaw the look then eases back by `1 − w` a frame rather than over 0.5 s. Look-back held with
    ///    the stick near centre counts up to 1 s; released after 0.25 s it asks for a snap: `w` is 0
    ///    that frame and the timer 0 the next.
    /// 2. The look stick smoothed per frame: `s = (1 − a)·x + a·s`, a = 0.75 near centre (|x| < 0.1),
    ///    else 0.825 for yaw and 0.85 for pitch.
    /// 3. The forward flag: set above 2 m/s forward; cleared after going backward faster than 2 m/s
    ///    for 1 s (0.25 s past 10 m/s), a timer the vehicle's steering past `0.1` holds at 0.
    /// 4. The look deltas: a frame with mouse motion turns by the mouse alone, `−m_x·0.5°·30dt` yaw
    ///    and `m_y·0.25°·30dt` pitch; any other frame by the smoothed stick, `−2·s_x·dt` yaw and
    ///    `s_y·dt` pitch.
    /// 5. The heading spring (`FUN_0070D360`) toward the vehicle's heading — its velocity's heading
    ///    while it is not going forward and moves faster than 1 m/s: `V = V − d·V + k·wrap(H − Y)`,
    ///    `Y += V·dt`, with `k = SpringStrength` and `d = SpringDampening`; Y snaps to H while the
    ///    timer runs or look-back is held.
    /// 6. The yaw: `Y + w·wrap(C + dyaw − Y)` with `w = clamp(timer / 0.5)` (0 on a snap) and C the
    ///    last yaw, so a free look fades back onto the spring over the last 0.5 s; looking back past
    ///    0.25 s, the heading + π.
    /// 7. The pitch: `clamp(P + dpitch, −1.2, 0.25)`, or while it eases back `w·P + (1 − w)·DefaultPitch`;
    ///    the vehicle's pitch filtered by 0.05 a frame is added (for a car: [`PitchSource::filters_pitch`];
    ///    a boat's stays where the camera was built), the sum clamped to ±(π/2 − 1e−4).
    /// 8. The target is the vehicle's origin plus `FocusOffset` turned by its heading (y as its
    ///    absolute value), its height rising at once and falling through `FUN_00714D90` (0.8); the
    ///    distance and the field of view go from `StickLength` and `DefaultFov` at rest to
    ///    `StickLengthAtMaxFovSpeed` and `MaxFov` at `FovMaxSpeed` km/h.
    ///
    /// Not modelled, for the reads they rest on are not done: the spring's stiffness easing by
    /// `[vehicle+0x158]+0x40` (`k·(1 − 0.15·min(t/2, 1))`), the velocity blend of the forward heading
    /// (`FUN_00716660`), the decaying extra distance `+0x648`, and the in-vehicle view.
    pub fn update(&mut self, vehicle: &CarCameraVehicle, dt: f32) -> CarView {
        let p = self.preset;
        let xz_speed = Vec3::new(vehicle.velocity.x, 0.0, vehicle.velocity.z).length();
        let fwd = vehicle.rotation * Vec3::Z;

        // 1. The free-look timer (`FUN_00717780`).
        let [mut x, mut y] = self.look;
        let mouse = self.mouse;
        let moved = mouse[0].abs() > MOUSE_EPSILON || mouse[1].abs() > MOUSE_EPSILON;
        // `0x71779C`–`0x7177D3`.
        if 1e-4 > self.timer || x * x > 0.1 || y * y > 0.1 {
            self.recentring = false;
            self.pitch_recentre = false;
        }
        // `0x7177D9`–`0x7177EC`.
        if self.snap {
            self.timer = 0.0;
            self.pitch_recentre = true;
        }
        if self.recentring {
            // `0x717800`–`0x71783B`.
            self.timer = (self.timer - dt).max(0.0);
            (x, y) = (0.0, 0.0);
            self.smoothed = [0.0; 2];
            self.pitch_recentre = true;
        } else if x * x > 0.1 || moved {
            self.timer = BLEND_TIME + p.yaw_reset_time * YAW_RESET_SCALE;
        } else {
            x = 0.0;
            if xz_speed > 2.0 || self.timer > BLEND_TIME {
                self.timer = (self.timer - dt).max(0.0);
            }
        }
        // `0x71793B`–`0x7179A8`: the look-back.
        self.snap = false;
        if self.look_back {
            if 0.01 > x * x {
                self.look_back_time = (self.look_back_time + dt).clamp(0.0, 1.0);
            }
        } else {
            if self.look_back_time > LOOK_BACK_HOLD {
                self.snap = true;
            }
            self.look_back_time = 0.0;
        }
        let looking_back = self.look_back_time > LOOK_BACK_HOLD;

        // 2. The look stick smoothed per frame.
        let share = |v: f32, far: f32| if v.abs() < 0.1 { 0.75 } else { far };
        let a = share(x, 0.825);
        self.smoothed[0] = (1.0 - a) * x + a * self.smoothed[0];
        let a = share(y, 0.85);
        self.smoothed[1] = (1.0 - a) * y + a * self.smoothed[1];

        // 3. The forward flag.
        let signed = vehicle.velocity.dot(fwd);
        if -2.0 > signed {
            if vehicle.steer * vehicle.steer > 0.1 {
                self.backward_time = 0.0;
            } else {
                let hold = if -10.0 > signed { 0.25 } else { 1.0 };
                self.backward_time += dt;
                if self.backward_time >= hold {
                    self.forward = false;
                }
                self.backward_time = self.backward_time.min(1.0);
            }
        } else if signed > 2.0 {
            self.forward = true;
            self.backward_time = 0.0;
        }

        // 4. The look deltas (`0x7171F2`–`0x7172B0`): the mouse, else the smoothed stick.
        let (dyaw, dpitch) = if moved {
            let frames = (dt * MOUSE_FRAMES) as f64;
            let dyaw = ((mouse[0] * MOUSE_YAW_RADIANS) as f64 * frames * MOUSE_YAW_SHARE) as f32;
            let dpitch = ((mouse[1] * MOUSE_PITCH_RADIANS) as f64 * frames * MOUSE_PITCH_SHARE) as f32;
            (dyaw, dpitch)
        } else {
            (-0.0 - STICK_YAW_RATE * self.smoothed[0] * dt, STICK_PITCH_RATE * self.smoothed[1] * dt)
        };

        // 5. The heading spring.
        let target_heading = if !self.forward && xz_speed > 1.0 { heading(vehicle.velocity) } else { heading(fwd) };
        if self.yaw.is_none() {
            self.spring = target_heading;
        }
        if self.timer > 1e-4 || looking_back {
            self.spring = target_heading;
            self.spring_rate = 0.0;
        } else {
            self.spring_rate = self.spring_rate - p.spring_dampening * self.spring_rate + p.spring_strength * wrap(target_heading - self.spring);
            self.spring = wrap(self.spring + self.spring_rate * dt);
        }

        // 6. The yaw.
        let w = if self.snap { 0.0 } else { (self.timer / BLEND_TIME).clamp(0.0, 1.0) };
        let last = self.yaw.unwrap_or(self.spring);
        let mut yaw = wrap(self.spring + w * wrap(last + dyaw - self.spring));
        self.yaw = Some(yaw);
        if looking_back {
            yaw = wrap(target_heading + std::f32::consts::PI);
        }

        // 7. The pitch.
        if self.pitch_recentre {
            self.pitch = w * self.pitch + (1.0 - w) * p.default_pitch;
        } else {
            self.pitch = (self.pitch + dpitch).clamp(PITCH_MIN, PITCH_MAX);
        }
        if vehicle.actor.filters_pitch() {
            let nose = fwd.y.clamp(-1.0, 1.0).asin();
            self.vehicle_pitch += VEHICLE_PITCH_SHARE * (nose - self.vehicle_pitch);
        }
        let limit = std::f32::consts::FRAC_PI_2 - 1e-4;
        let look_pitch = if looking_back { p.default_pitch } else { self.pitch };
        let pitch = (self.vehicle_pitch + look_pitch).clamp(-limit, limit);

        // 8. The target, the distance and the field of view.
        let vehicle_heading = Quat::from_rotation_y(heading(fwd));
        let [fx, fy, fz] = p.focus_offset;
        let mut target = vehicle.position + vehicle_heading * Vec3::new(fx, fy.abs(), fz);
        let height = match self.height {
            Some(h) if h > target.y => crate::boat::smooth(h, target.y, HEIGHT_KEEP, dt),
            _ => target.y,
        };
        self.height = Some(height);
        target.y = height;
        let t = (vehicle.velocity.length() * 3.6 / p.fov_max_speed).clamp(0.0, 1.0);
        let far = if p.stick_length_at_max_fov_speed < 0.0 { p.stick_length } else { p.stick_length_at_max_fov_speed };
        self.look = [0.0; 2];
        self.mouse = [0.0; 2];
        self.look_back = false;
        CarView {
            target,
            yaw,
            pitch,
            distance: p.stick_length + (far - p.stick_length) * t,
            fov: p.default_fov + (p.max_fov - p.default_fov) * t,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls::{look, CameraRecord};
    use mercs2_formats::camera_car_preset::CameraCarPreset;

    const HERO: u32 = 0x4000_4E98;
    const STEP: f32 = 1.0 / 60.0;

    /// `Cigarette_Driver` (`0x8000A410`), the Speed Boat's, as the retail record holds it.
    fn cigarette() -> CameraCarPreset {
        CameraCarPreset {
            stick_length: 14.0,
            stick_length_at_max_fov_speed: 13.5,
            focus_offset: [0.0, 1.8, -0.3],
            yaw_reset_time: 6.0,
            default_pitch: -0.25,
            spring_strength: 2.0,
            spring_dampening: 1.0,
            first_person_offset: [0.0, 2.0, -0.35],
            first_person_pitch: 0.1,
            first_person_reverse_offset: [0.0, 1.7, -1.5],
            first_person_reverse_pitch: 0.1,
            default_fov: 55.0,
            max_fov: 65.0,
            fov_max_speed: 100.0,
        }
    }

    /// The new-game boat's actor and the mid-mission car's, as `gate_pitch_filter.py` executed them:
    /// type 10, and type 2 with a 4-wheeled drive.
    const BOAT: PitchSource = PitchSource { actor_type: ACTOR_TYPE_BOAT, wheels: None };
    const CAR: PitchSource = PitchSource { actor_type: ACTOR_TYPE_CAR, wheels: Some(4) };

    /// The classes give those actors; a 2-wheeled car's drive skips the filter.
    #[test]
    fn the_pitch_filter_runs_for_the_captured_car_and_not_the_boat() {
        assert_eq!(PitchSource::of(VehicleClass::Boat, None), Ok(BOAT));
        assert_eq!(PitchSource::of(VehicleClass::Car, Some(4)), Ok(CAR));
        assert!(!BOAT.filters_pitch());
        assert!(CAR.filters_pitch());
        assert!(!PitchSource::of(VehicleClass::Bike, Some(2)).unwrap().filters_pitch());
        assert!(PitchSource::of(VehicleClass::Car, None).is_err());
        assert!(PitchSource::of(VehicleClass::Tank, Some(4)).is_err());
    }

    /// Nose-up for two seconds: the car camera's pitch follows the vehicle's through the filter, the
    /// boat camera's does not move.
    #[test]
    fn a_pitched_boat_leaves_the_view_pitch_and_a_pitched_car_moves_it() {
        let nose_up = Quat::from_rotation_x(-0.3);
        let run = |actor: PitchSource| {
            let mut cam = CarCamera::new(cigarette(), HERO);
            let vehicle = CarCameraVehicle { rotation: nose_up, actor, ..moving(0.0) };
            let mut view = cam.update(&vehicle, STEP);
            for _ in 0..120 {
                view = cam.update(&vehicle, STEP);
            }
            view.pitch
        };
        let boat = run(BOAT);
        let car = run(CAR);
        assert!((boat - -0.25).abs() < 1e-6, "the boat's view stays at the rest pitch: {boat}");
        assert!(car > -0.25 + 0.2, "the car's view follows its nose up: {car}");
    }

    fn moving(speed: f32) -> CarCameraVehicle {
        CarCameraVehicle { position: Vec3::ZERO, rotation: Quat::IDENTITY, velocity: Vec3::Z * speed, steer: 0.0, actor: BOAT }
    }

    fn look_right(cam: &mut CarCamera, value: f32) {
        cam.message(&CameraRecord { h0: 0, h1: HERO, id: look::YAW, value }, false);
    }

    /// The stick turns the view right at up to 2 rad/s; released, the view holds for
    /// `YawResetTime / 12` and then fades back onto the vehicle's heading.
    #[test]
    fn a_free_look_fades_back_onto_the_heading() {
        let mut cam = CarCamera::new(cigarette(), HERO);
        let vehicle = moving(10.0);
        let mut view = cam.update(&vehicle, STEP);
        for _ in 0..30 {
            look_right(&mut cam, 1.0);
            view = cam.update(&vehicle, STEP);
        }
        assert!(view.yaw < -0.5 && view.yaw > -1.0, "half a second at full right: {}", view.yaw);
        // The smoothing's tail, then the hold.
        for _ in 0..10 {
            view = cam.update(&vehicle, STEP);
        }
        let held = view.yaw;
        for _ in 0..15 {
            view = cam.update(&vehicle, STEP);
        }
        assert!((view.yaw - held).abs() < 0.01, "held through the reset time: {} from {held}", view.yaw);
        for _ in 0..120 {
            view = cam.update(&vehicle, STEP);
        }
        assert!(view.yaw.abs() < 1e-3, "back on the heading: {}", view.yaw);
    }

    /// Parked, the timer stops short of its end: the look stays out longer than it does moving.
    /// (It does not stay put: see [`CarCamera::update`] step 1.)
    #[test]
    fn a_parked_camera_keeps_its_look_longer() {
        let offset_after = |speed: f32| {
            let mut cam = CarCamera::new(cigarette(), HERO);
            let vehicle = moving(speed);
            for _ in 0..30 {
                look_right(&mut cam, 1.0);
                cam.update(&vehicle, STEP);
            }
            let mut view = cam.update(&vehicle, STEP);
            for _ in 0..60 {
                view = cam.update(&vehicle, STEP);
            }
            view.yaw.abs()
        };
        let (parked, moving) = (offset_after(0.0), offset_after(10.0));
        assert!(parked > moving + 0.1, "parked {parked}, moving {moving}");
    }

    /// The heading follows the vehicle through the spring: after a quarter turn the view lags, then
    /// arrives.
    #[test]
    fn the_heading_spring_lags_the_vehicle() {
        let mut cam = CarCamera::new(cigarette(), HERO);
        cam.update(&moving(10.0), STEP);
        let turned = CarCameraVehicle { rotation: Quat::from_rotation_y(1.0), velocity: Quat::from_rotation_y(1.0) * Vec3::Z * 10.0, ..moving(10.0) };
        let first = cam.update(&turned, STEP);
        assert!(first.yaw > 0.0 && first.yaw < 0.1, "one frame in: {}", first.yaw);
        let mut view = first;
        for _ in 0..30 {
            view = cam.update(&turned, STEP);
        }
        // A first-order lag of 0.5 s: about 1 − e^(−1) of the way after half a second.
        assert!(view.yaw > 0.5 && view.yaw < 0.75, "half a second in: {}", view.yaw);
        for _ in 0..300 {
            view = cam.update(&turned, STEP);
        }
        assert!((view.yaw - 1.0).abs() < 1e-3, "arrived: {}", view.yaw);
    }

    /// A record of another owner (the car mapper's half-scale look, h1 = 0) is dropped, and
    /// `[Joystick] Invert` negates the pitch record only.
    #[test]
    fn the_owner_and_the_invert_filter_the_records() {
        let mut cam = CarCamera::new(cigarette(), HERO);
        cam.message(&CameraRecord { h0: HERO, h1: 0, id: look::YAW, value: 1.0 }, false);
        assert_eq!(cam.look, [0.0, 0.0]);
        cam.message(&CameraRecord { h0: 0, h1: HERO, id: look::PITCH, value: 0.5 }, true);
        assert_eq!(cam.look, [0.0, -0.5]);
        cam.message(&CameraRecord { h0: 0, h1: HERO, id: look::YAW, value: 0.5 }, true);
        assert_eq!(cam.look, [0.5, -0.5]);
    }

    /// The look pitch rests at `DefaultPitch` and stops at 0.25 up.
    #[test]
    fn the_pitch_clamps_at_a_quarter_up() {
        let mut cam = CarCamera::new(cigarette(), HERO);
        let vehicle = moving(0.0);
        let view = cam.update(&vehicle, STEP);
        assert!((view.pitch - -0.25).abs() < 1e-6, "{}", view.pitch);
        let mut view = view;
        for _ in 0..300 {
            cam.message(&CameraRecord { h0: 0, h1: HERO, id: look::PITCH, value: 1.0 }, false);
            view = cam.update(&vehicle, STEP);
        }
        assert!((view.pitch - 0.25).abs() < 1e-6, "{}", view.pitch);
    }

    /// Holding look-back past 0.25 s turns the view round; letting go snaps it back.
    #[test]
    fn look_back_turns_round_and_snaps_back() {
        let mut cam = CarCamera::new(cigarette(), HERO);
        let vehicle = moving(10.0);
        let mut view = cam.update(&vehicle, STEP);
        for _ in 0..20 {
            cam.message(&CameraRecord { h0: 0, h1: HERO, id: look::LOOK_BACK, value: 1.0 }, false);
            view = cam.update(&vehicle, STEP);
        }
        assert!((view.yaw.abs() - std::f32::consts::PI).abs() < 1e-3, "looking back: {}", view.yaw);
        cam.message(&CameraRecord { h0: 0, h1: HERO, id: look::RECENTRE, value: 1.0 }, false);
        view = cam.update(&vehicle, STEP);
        assert!(view.yaw.abs() < 1e-3, "snapped back: {}", view.yaw);
    }

    /// The distance and the field of view go from the rest values to the top values at
    /// `FovMaxSpeed` km/h; the target is the focus offset above the vehicle.
    #[test]
    fn the_distance_and_fov_follow_the_speed() {
        let mut cam = CarCamera::new(cigarette(), HERO);
        let rest = cam.update(&moving(0.0), STEP);
        assert_eq!((rest.distance, rest.fov), (14.0, 55.0));
        assert!((rest.target - Vec3::new(0.0, 1.8, -0.3)).length() < 1e-6, "{:?}", rest.target);
        let top = cam.update(&moving(100.0 / 3.6), STEP);
        assert!((top.distance - 13.5).abs() < 1e-4 && (top.fov - 65.0).abs() < 1e-4, "{top:?}");
        assert!((rest.eye() - (rest.target - rest.forward() * 14.0)).length() < 1e-5);
    }

    /// One frame's input as the pad writer `FUN_004FA570` leaves it for the look mapper: the look
    /// stick's pad bytes (13–16), the mouse counts (`pad+0x40`, `pad+0x44`) and `Binoculars` (pad 22,
    /// the look-back) held.
    #[derive(Clone, Copy, Debug, Default)]
    struct Pad {
        look_right: u8,
        look_left: u8,
        look_up: u8,
        look_down: u8,
        mouse: [f32; 2],
        look_back: bool,
    }

    /// `pad+0x54` in the boat capture (`20261103_new-game-first-mission-start.dmp` `0x014A3894` = 0.18,
    /// `[Mouse] Sensitivity` 9 × 0.02).
    const SENSITIVITY: f32 = 0.18;

    /// The frame's input record, as [`crate::controls::InputRecord::new`] builds it from the pad.
    fn record(p: &Pad, previous_held: u32) -> crate::controls::InputRecord {
        use crate::controls::{pad as slot, InputRecord, PAD_LEN, VEHICLE_MASK};
        let mut device = [0u8; PAD_LEN];
        device[slot::LOOK_RIGHT as usize] = p.look_right;
        device[slot::LOOK_LEFT as usize] = p.look_left;
        device[slot::LOOK_UP as usize] = p.look_up;
        device[slot::LOOK_DOWN as usize] = p.look_down;
        if p.look_back {
            device[slot::BINOCULARS as usize] = 0xFF;
        }
        InputRecord::new(device, [false; 25], p.mouse, SENSITIVITY, VEHICLE_MASK, previous_held)
    }

    /// `[0xB9285C]`, `[0xDFCB90]` and the runtime `[0x017D40B8]` (capture `20261103_…` bytes
    /// `83 f9 22 3e`): π, 2π and 1/(2π) as the camera's angle wraps read them.
    const REF_PI: f32 = f32::from_bits(0x4049_0FDB);
    const REF_TAU: f32 = f32::from_bits(0x40C9_0FDB);
    const REF_INV_TAU: f32 = f32::from_bits(0x3E22_F983);

    /// An angle wrap as the camera's listings do it: `a − floor((a + π) · 1/(2π)) · 2π`.
    fn ref_wrap(a: f32) -> f32 {
        a - ((a + REF_PI) * REF_INV_TAU).floor() * REF_TAU
    }

    /// A transcription of the car camera's look update, written from the listings and independent of
    /// [`CarCamera`]: the look mapper's posts (`FUN_00697790` `0x697B8A`–`0x697C6A`, axes through
    /// `FUN_005EDC40` `0x5EDCAB`–`0x5EDCB8`), the message handler `0x717B00`, the free-look timer
    /// `FUN_00717780`, the smoothing `FUN_007176D0`, and the look deltas, spring, yaw and pitch of
    /// `FUN_00717130` (`0x717193`–`0x71746B`) with its spring `FUN_00716A80` → `FUN_0070D360`.
    /// Fields are named by their camera offsets.
    ///
    /// Taken as given rather than transcribed: the heading direction `0x716660` returns (the tests'
    /// vehicle moves along its forward, or not at all, and is level); the spring stiffness easing of
    /// `0x716A80` (its `+0x650` timer stays 0, so `k = SpringStrength`); the vehicle-pitch filter
    /// `FUN_007179C0` (0 for a level vehicle); and the camera's yaw read back from its quaternion
    /// (`0x717327`–`0x7173D8`), taken as the wrapped yaw the previous frame produced. The look-back
    /// turn `0x717475`–`0x7175AB` is not transcribed: a frame that reaches it panics.
    struct Reference {
        /// `+0x64C`, `+0x668`, `+0x664`, `+0x628`, `+0x62C`.
        t: f32,
        hold: f32,
        default_pitch: f32,
        k: f32,
        d: f32,
        /// `+0x6C9`, `+0x6CA`, `+0x6CB`, `+0x6C4`.
        recentring: bool,
        snap: bool,
        pitch_recentre: bool,
        look_back_time: f32,
        /// `+0x640`, `+0x644`.
        s: [f32; 2],
        /// `+0x630`, `+0x634`.
        v: f32,
        y: f32,
        /// `+0x620`.
        p: f32,
        /// The camera's yaw.
        c: f32,
        /// Pad 22 held last frame (the release edge `FUN_004B8620`).
        back_held: bool,
    }

    /// What a reference frame produced.
    #[derive(Clone, Copy, Debug)]
    struct RefFrame {
        t: f32,
        w: f32,
        yaw: f32,
        pitch: f32,
    }

    impl Reference {
        /// The camera as the port builds it on its first frame: the spring and the yaw on the heading.
        fn new(preset: &CameraCarPreset, heading: f32) -> Self {
            Reference {
                t: 0.0,
                hold: preset.yaw_reset_time * f32::from_bits(0x3DAA_AAAB),
                default_pitch: preset.default_pitch,
                k: preset.spring_strength,
                d: preset.spring_dampening,
                recentring: false,
                snap: false,
                pitch_recentre: false,
                look_back_time: 0.0,
                s: [0.0; 2],
                v: 0.0,
                y: heading,
                p: preset.default_pitch,
                c: heading,
                back_held: false,
            }
        }

        /// The heading `0x716A80` takes from the direction `(x, z)`: `−0.0 − atan2(−0.0 − x, z)`, the
        /// arctangent in double.
        fn heading(x: f32, z: f32) -> f32 {
            -0.0 - ((-0.0 - x) as f64).atan2(z as f64) as f32
        }

        fn step(&mut self, pad: &Pad, speed: f32, dir: (f32, f32), dt: f32) -> RefFrame {
            const BLEND: f32 = 0.5;
            const EPS_T: f32 = f32::from_bits(0x38D1_B717);
            const TENTH: f32 = f32::from_bits(0x3DCC_CCCD);
            const MOUSE: f32 = f32::from_bits(0x3727_C5AC);
            // `FUN_005EDC40`: (pos − neg) × [0xBAC8BC].
            let axis = |pos: u8, neg: u8| (pos as i32 as f32 - neg as i32 as f32) * f32::from_bits(0x3B80_8081);
            // `FUN_00697790`: yaw ax(14, 13), pitch ax(15, 16), the mouse × `pad+0x54`.
            let mut x = axis(pad.look_right, pad.look_left);
            let mut y = axis(pad.look_up, pad.look_down);
            let (mx, my) = (pad.mouse[0] * SENSITIVITY, pad.mouse[1] * SENSITIVITY);
            // `0x717B00`: the recentre on the look-back's release sets `+0x64C = +0x66C`, `+0x6C9 = 1`.
            let held = pad.look_back;
            if self.back_held && !held {
                self.t = BLEND;
                self.recentring = true;
            }
            self.back_held = held;

            // `FUN_00717780`.
            if EPS_T > self.t || x * x > TENTH || y * y > TENTH {
                self.recentring = false;
                self.pitch_recentre = false;
            }
            if self.snap {
                self.t = 0.0;
                self.pitch_recentre = true;
            }
            if self.recentring {
                let t = self.t - dt;
                self.t = if t > 0.0 { t } else { 0.0 };
                x = 0.0;
                y = 0.0;
                self.s = [0.0; 2];
                self.pitch_recentre = true;
            } else {
                let mouse = mx.abs() > MOUSE || my.abs() > MOUSE;
                if x * x > TENTH || mouse {
                    self.t = BLEND + self.hold;
                } else {
                    if speed > 2.0 || self.t > BLEND {
                        let t = self.t - dt;
                        self.t = if t > 0.0 { t } else { 0.0 };
                    }
                    x = 0.0;
                }
            }
            self.snap = false;
            if held {
                if f32::from_bits(0x3C23_D70A) > x * x {
                    let l = self.look_back_time + dt;
                    self.look_back_time = if 0.0 > l { 0.0 } else if l > 1.0 { 1.0 } else { l };
                }
            } else {
                if self.look_back_time > 0.25 {
                    self.snap = true;
                }
                self.look_back_time = 0.0;
            }

            // `FUN_007176D0`.
            let a = if TENTH > x.abs() { 0.75 } else { f32::from_bits(0x3F53_3333) };
            let b = if TENTH > y.abs() { 0.75 } else { f32::from_bits(0x3F59_999A) };
            self.s = [(1.0 - a) * x + self.s[0] * a, (1.0 - b) * y + self.s[1] * b];

            // `FUN_00717130`: the fade weight.
            let r = self.t / BLEND;
            let r = if 0.0 > r { 0.0 } else if r > 1.0 { 1.0 } else { r };
            let w = if self.snap { 0.0 } else { r };
            // `FUN_00716A80`: the spring snaps onto the heading while the timer runs.
            let h = Self::heading(dir.0, dir.1);
            if self.t > EPS_T || self.look_back_time > 0.25 {
                self.v = 0.0;
                self.y = h;
            }
            // `FUN_0070D360`, its wrap flag set (`0x716BCE`).
            assert!(dt > EPS_T, "the spring skips a step of {dt}");
            let e = ref_wrap(h - self.y);
            let n = (((-0.0 - self.d * self.v) + self.k * e) + self.v) * dt + self.y;
            self.v = (n - self.y) / dt;
            self.y = ref_wrap(n);

            // `0x7171F2`–`0x7172B0`: the mouse, else the smoothed stick.
            let (dyaw, dpitch) = if mx.abs() > MOUSE || my.abs() > MOUSE {
                let frames = (dt * f32::from_bits(0x41EF_FFFF)) as f64;
                let dyaw = ((mx * f32::from_bits(0xBC8E_FA35)) as f64 * frames * 0.5) as f32;
                let dpitch = ((my * f32::from_bits(0x3C8E_FA35)) as f64 * frames * 0.25) as f32;
                (dyaw, dpitch)
            } else {
                (-0.0 - 2.0 * self.s[0] * dt, 1.0 * self.s[1] * dt)
            };
            // `0x7172B4`–`0x717312`: the pitch.
            if self.pitch_recentre {
                self.p = (1.0 - w) * self.default_pitch + w * self.p;
            } else {
                let p = dpitch + self.p;
                self.p = if f32::from_bits(0xBF99_999A) > p { f32::from_bits(0xBF99_999A) } else if p > 0.25 { 0.25 } else { p };
            }
            // `0x7173DE`–`0x71746B`: the yaw, its x87 tail in double.
            let c_prime = -self.c;
            let d = (dyaw - c_prime) - ref_wrap(self.y);
            let turns = ((d + REF_PI) * REF_INV_TAU).floor() as f64 * REF_TAU as f64;
            let yaw = ((d as f64 - turns) * w as f64 + self.y as f64) as f32;
            assert!(self.look_back_time <= 0.25, "the look-back turn 0x717475–0x7175AB is not transcribed");
            self.c = ref_wrap(yaw);
            // The pitch `RotX` takes is `−(filter + P)`, the filter 0 for a level vehicle.
            let lim = f32::from_bits(0x3FC9_0FDB) - EPS_T;
            let arg = -0.0 - (0.0 + self.p);
            let arg = if -lim > arg { -lim } else if arg > lim { lim } else { arg };
            RefFrame { t: self.t, w, yaw: self.c, pitch: -arg }
        }
    }

    /// The yaw the port and the reference may differ by: the port's spring sums `V − d·V + k·e` and
    /// stores `V`, wraps with `rem_euclid`, and takes its last yaw directly, where `FUN_0070D360`
    /// sums `(−d·V + k·e) + V`, stores `(Y′ − Y)/dt`, wraps through floor, and the camera reads its
    /// yaw back from a quaternion; these round differently by single-precision ulps a frame. The
    /// largest difference over the six sequences below measures 2.15e-6 rad.
    const YAW_TOLERANCE: f32 = 1e-5;

    /// Steps the port's `map_look` → [`CarCamera`] and the [`Reference`] through `frames`, asserting
    /// each frame that the timer and the pitch are equal and the yaw within [`YAW_TOLERANCE`].
    fn compare(name: &str, frames: &[(Pad, f32)], speed: f32) -> Vec<RefFrame> {
        let rotation = Quat::from_rotation_y(0.7);
        let fwd = rotation * Vec3::Z;
        assert_eq!(fwd.y, 0.0, "{name}: the vehicle must be level");
        let vehicle = CarCameraVehicle { position: Vec3::ZERO, rotation, velocity: fwd * speed, steer: 0.0, actor: BOAT };
        let preset = cigarette();
        let mut cam = CarCamera::new(preset, HERO);
        let mut reference = Reference::new(&preset, Reference::heading(fwd.x, fwd.z));
        let mut held = 0;
        let mut out = Vec::new();
        for (i, (pad, dt)) in frames.iter().enumerate() {
            let rec = record(pad, held);
            held = rec.held;
            for r in crate::controls::map_look(&rec, HERO) {
                cam.message(&r, false);
            }
            let view = cam.update(&vehicle, *dt);
            let want = reference.step(pad, speed, (fwd.x, fwd.z), *dt);
            assert!(cam.timer == want.t, "{name} frame {i}: timer {} want {}", cam.timer, want.t);
            assert!(view.pitch == want.pitch, "{name} frame {i}: pitch {} want {}", view.pitch, want.pitch);
            let off = ref_wrap(view.yaw - want.yaw).abs();
            assert!(off <= YAW_TOLERANCE, "{name} frame {i}: yaw {} want {} (off {off})", view.yaw, want.yaw);
            out.push(want);
        }
        out
    }

    fn mouse(dx: f32, dy: f32) -> Pad {
        Pad { mouse: [dx, dy], ..Pad::default() }
    }

    /// A deterministic frame-time jitter around 1/60 s (a linear congruential sequence).
    fn jittered(n: usize) -> Vec<f32> {
        let mut state: u32 = 0x1234_5678;
        (0..n)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                STEP * (0.6 + 0.8 * (state >> 8) as f32 / (1u32 << 24) as f32)
            })
            .collect()
    }

    /// (a) The mouse moves for half a second and stops: the view holds for `YawResetTime / 12`, then
    /// fades back onto the heading, frame for frame as the listings do.
    #[test]
    fn mouse_then_still_matches_the_listing() {
        let mut frames = vec![(mouse(5.0, -3.0), STEP); 30];
        frames.extend(vec![(Pad::default(), STEP); 90]);
        let out = compare("a", &frames, 10.0);
        let hold = cigarette().yaw_reset_time * f32::from_bits(0x3DAA_AAAB);
        let held: f32 = out[30..].iter().take_while(|f| f.w == 1.0).map(|_| STEP).sum();
        assert!((held - hold).abs() <= STEP, "held {held} s for a hold of {hold}");
        assert!(out[119].w == 0.0, "faded out: {:?}", out[119]);
    }

    /// (b) The same with the frame time jittering.
    #[test]
    fn mouse_then_still_with_jittered_frames_matches_the_listing() {
        let dts = jittered(120);
        let frames: Vec<(Pad, f32)> =
            dts.iter().enumerate().map(|(i, &dt)| (if i < 30 { mouse(5.0, -3.0) } else { Pad::default() }, dt)).collect();
        compare("b", &frames, 10.0);
    }

    /// (c) Mouse motion every other frame never starts the fade.
    #[test]
    fn alternating_mouse_frames_keep_the_free_look() {
        let frames: Vec<(Pad, f32)> = (0..120).map(|i| (if i % 2 == 0 { mouse(5.0, 0.0) } else { Pad::default() }, STEP)).collect();
        let out = compare("c", &frames, 10.0);
        assert!(out.iter().all(|f| f.w == 1.0), "{:?}", out.iter().find(|f| f.w != 1.0));
    }

    /// (d) With the mouse and the look stick both moving, the mouse alone turns the view
    /// (`0x717210` → `0x71721F`).
    #[test]
    fn mouse_and_stick_together_turn_by_the_mouse() {
        let both = Pad { look_right: 0xFF, ..mouse(5.0, 0.0) };
        let mut frames = vec![(both, STEP); 30];
        frames.extend(vec![(Pad::default(), STEP); 60]);
        compare("d", &frames, 10.0);
    }

    /// (e) A look-back tap's release starts a recentre; the mouse keeps turning the view through it,
    /// faded by `w`, and does not restart the hold (`0x7177F3`–`0x71783B`).
    #[test]
    fn the_mouse_turns_through_a_recentre() {
        let mut frames = vec![(mouse(5.0, 0.0), STEP); 20];
        frames.extend(vec![(Pad { look_back: true, ..Pad::default() }, STEP); 10]);
        frames.extend(vec![(mouse(5.0, 2.0), STEP); 30]);
        frames.extend(vec![(Pad::default(), STEP); 60]);
        compare("e", &frames, 10.0);
    }

    /// (f) Parked, the timer stops at its blend time and the view stays out.
    #[test]
    fn parked_mouse_then_still_matches_the_listing() {
        let mut frames = vec![(mouse(5.0, -3.0), STEP); 30];
        frames.extend(vec![(Pad::default(), STEP); 120]);
        let out = compare("f", &frames, 0.0);
        assert!(out[149].t <= 0.5 && out[149].t > 0.5 - STEP, "{:?}", out[149]);
    }
}
