//! Mode-based camera rig — mirrors Mercs2's reflection-driven camera.
//!
//! The retail engine picks a camera **mode** from the object the player is riding: on foot uses the
//! `HumanCameraModifier`, and each vehicle class swaps in its own preset component — `CameraCarPreset`,
//! `CameraTank`, `CameraTurret`, `CameraHelicopter` (all present as reflection classes in the exe). A
//! single hardcoded over-the-shoulder offset is the wrong shape; this module models the real one: a
//! `CameraPreset` (the reflected `CameraOffset*` / FOV / near-far field set) selected by `CameraMode`,
//! plus the collision every colliding class runs (`FUN_00713A40` / `FUN_007112E0`: [`CameraCollision`],
//! [`collision_cast`]) through the game's world ray.
//!
//! ## Every preset value is reverse-engineered, not invented
//! (see [`docs/reverse_engineer/camera_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/camera_code_map.md) + memory `camera-live-capture-and-mode-system`)
//!  - **On-foot offset + rest pitch:** live x32dbg capture of the *paused* PMC-interior on-foot camera —
//!    eye ≈ up +2.1, back −2.2, ~0 side; rest pitch ≈ −7.5° (from the owner-record quat @+0x54).
//!  - **near / far** are not a preset's: every camera's record holds the base ctor's far sentinel and
//!    the near `0x713A40` writes, through the camera owner's blends ([`crate::projection`]).
//!  - **On-foot blend + weights:** `HumanCameraModifier` reflection-schema defaults read from the exe
//!    `.rdata` (`FUN_0065eaf0`): blend `DAT_00bbb99c` = 0.5; weight scalars 0.6 / 0.75.
//!  - **Cars and boats** ride the car camera (`mercs2_vehicle::camera::CarCamera`), built per seat
//!    from the vehicle's `CameraCarPreset` record (`mercs2_formats::camera_car_preset`): chase distance
//!    `StickLength`, focus `FocusOffset`, rest pitch `DefaultPitch`, heading spring, and a horizontal
//!    FOV from `DefaultFov` to `MaxFov` with speed (`FovMaxSpeed`, km/h). [`car_view`] makes its view.
//!    The schema defaults (`FUN_0065e1d0`) are f0 = 7.5, f3 = 3.25, f4 = −0.25, f5 = 2.0, f6 = 1.0,
//!    f8/f10 = 0.1 (the in-vehicle view's pitches), f11 = 55 / f12 = 65 (FOV, degrees), f13 = 150
//!    (the speed of the top FOV, km/h).
//!  - **Tank / Turret / Helicopter** presets below are stand-ins: their booms are not recovered values,
//!    and their `blend_time` 0.1 is not a `CameraCarPreset` field of that meaning (0.1 is the
//!    in-vehicle pitch f8/f10). The tank and helicopter cameras (vtables `0xBD21A8`, `0xBD20B0`) are not
//!    read.

use mercs2_core::glam::{Mat4, Vec3};

/// One camera mode's reflected field set. Names mirror the engine reflection vocabulary found in the
/// exe string table (`CameraOffset`, `CameraPitchOffset`, `CameraBlendTime`, `CameraZoomOffset`, …).
#[derive(Clone, Copy, Debug)]
pub struct CameraPreset {
    /// `CameraOffset` — eye offset from the followed origin in the follow frame:
    /// `x` = lateral (shoulder, +right), `y` = up (focus height), `z` = back (boom, behind the subject).
    pub offset: Vec3,
    /// `CameraPitchOffset` — rest pitch bias added to the look pitch, radians (down is negative).
    pub pitch_offset: f32,
    /// `CameraBlendTime` — seconds to blend when this mode becomes active.
    pub blend_time: f32,
    /// Vertical FOV, degrees.
    pub fov: f32,
}

impl CameraPreset {
    /// On-foot (`HumanCameraModifier`). Offset + rest pitch from the live PMC capture; blend from the
    /// schema default `DAT_00bbb99c` = 0.5. Lateral offset is 0 as measured (the paused capture had ~0
    /// yaw; a shoulder offset, if any, awaits a yaw-varied capture — not invented here).
    pub const ON_FOOT: CameraPreset = CameraPreset {
        offset: Vec3::new(0.0, 2.1, 2.2),
        pitch_offset: -0.1309, // −7.5° rest pitch (live owner-record quat)
        blend_time: 0.5,       // HumanCameraModifier DAT_00bbb99c
        fov: 55.0,             // shared default FOV (CameraCarPreset f11 = 55)
    };

    /// The generic-vehicle preset. A car or a boat is framed by its `CameraCarPreset` instead
    /// ([`car_view`]); 0.1 is not a blend time but the in-vehicle pitch f8/f10.
    pub const CAR: CameraPreset = CameraPreset {
        offset: Vec3::new(0.0, 2.2, 6.0), // CONFIRM-LIVE boom (schema vec3 = 0,0,0)
        pitch_offset: -0.1309,
        blend_time: 0.1,
        fov: 55.0,
    };

    /// Tank chase preset: a stand-in boom (higher + further back for the hull) with the generic
    /// preset's scalars.
    pub const TANK: CameraPreset = CameraPreset {
        offset: Vec3::new(0.0, 3.5, 8.5), // CONFIRM-LIVE boom (schema vec3 = 0,0,0)
        pitch_offset: -0.15,
        blend_time: 0.1,
        fov: 55.0,
    };

    /// Turret preset — tight boom (CONFIRM-LIVE), the generic preset's scalars.
    pub const TURRET: CameraPreset = CameraPreset {
        offset: Vec3::new(0.0, 1.6, 3.5), // CONFIRM-LIVE boom (schema vec3 = 0,0,0)
        pitch_offset: -0.1309,
        blend_time: 0.1,
        fov: 55.0,
    };

    /// Helicopter preset — pulled further back (CONFIRM-LIVE), the generic preset's scalars.
    pub const HELICOPTER: CameraPreset = CameraPreset {
        offset: Vec3::new(0.0, 3.0, 10.0), // CONFIRM-LIVE boom (schema vec3 = 0,0,0)
        pitch_offset: -0.1,
        blend_time: 0.1,
        fov: 55.0,
    };
}

/// The camera mode, selected by the object the player is riding (on foot → `OnFoot`). Mirrors the
/// per-class reflection presets the engine swaps in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraMode {
    OnFoot,
    Car,
    Tank,
    Turret,
    Helicopter,
}

impl CameraMode {
    /// Select the mode from the reflection class name of the object the player is riding. `None`
    /// (nothing ridden) → on foot. Names match the exe camera-preset class strings.
    pub fn for_ridden(ridden_class: Option<&str>) -> CameraMode {
        match ridden_class {
            None => CameraMode::OnFoot,
            Some(c) if c.contains("Tank") => CameraMode::Tank,
            Some(c) if c.contains("Turret") => CameraMode::Turret,
            Some(c) if c.contains("Helicopter") || c.contains("Heli") => CameraMode::Helicopter,
            // Any other ridden vehicle uses the car preset (the generic CameraCarPreset).
            Some(_) => CameraMode::Car,
        }
    }

    /// The reflected preset for this mode. `OnFoot` is RE-pinned; the vehicle modes are stand-ins
    /// (see [`CameraPreset::CAR`]); a car or a boat is framed by its `CameraCarPreset` ([`car_view`]).
    pub fn preset(self) -> CameraPreset {
        match self {
            CameraMode::OnFoot => CameraPreset::ON_FOOT,
            CameraMode::Car => CameraPreset::CAR,
            CameraMode::Tank => CameraPreset::TANK,
            CameraMode::Turret => CameraPreset::TURRET,
            CameraMode::Helicopter => CameraPreset::HELICOPTER,
        }
    }
}

// --- The camera collision `FUN_00713A40` (vtable slot +0x3C of every camera class) ---
// The spec is `camera_collision/README.md` of the notes repo:
// https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/camera_collision/README.md

/// `[0xDFDDC0]`, `[0xDFDDC4]`: the pull's retention while it grows, and while it shrinks with nothing inside
/// the followed object's depth.
const PULL_IN_KEEP: f32 = 0.875;
const PULL_OUT_KEEP: f32 = 0.95;

/// The distance from `eye` to `focus` and the unit direction toward the focus, as `FUN_00713A40` forms them
/// (`0x713C87`–`0x713D0C`): `len` from `(dz² + dy²) + dx²`, the direction through `0x401630`, which
/// normalises `(dx² + dy²) + dz²` and gives zero for a zero length. Square roots are taken to double and
/// rounded to single, as the x87 `fsqrt` at 53 bits and the `fstp dword` do.
pub fn toward_focus(eye: Vec3, focus: Vec3) -> (f32, Vec3) {
    let (dx, dy, dz) = (focus.x - eye.x, focus.y - eye.y, focus.z - eye.z);
    let len = ((((dz * dz) + (dy * dy)) + (dx * dx)) as f64).sqrt() as f32;
    let norm = (((dx * dx) + (dy * dy)) + (dz * dz)) as f64;
    let dir = if norm.sqrt() != 0.0 {
        let inv = 1.0 / (norm.sqrt() as f32);
        Vec3::new(dx * inv, inv * dy, inv * dz)
    } else {
        Vec3::ZERO
    };
    (len, dir)
}

/// The tail of `FUN_00713A40` (`0x713D31`–`0x713DE6`): from the clear distance `clear` that the cast
/// found from the focus toward the eye, the pull `pull` (`+0x4D8`) moves toward `len − clear` through
/// [`mercs2_core::retention::smooth`] — retention 0.875 while the wanted pull is at least the current one,
/// else 0.95, or 0 (a snap) when `hit` (the cast's flag that the obstacle lies inside the followed object's
/// depth) — and the eye moves that far along `dir` toward the focus. The wanted pull is formed and compared
/// in double (the x87 `fsubr` and `fcomi` at 53 bits) and handed to the smoother as single; an unordered
/// compare takes the shrinking branch. Returns the new pull and the new eye.
pub fn pull_in(clear: f32, len: f32, pull: f32, hit: bool, dir: Vec3, eye: Vec3, dt: f32) -> (f32, Vec3) {
    let want = len as f64 - clear as f64;
    let keep = if want >= pull as f64 {
        PULL_IN_KEEP
    } else if hit {
        0.0
    } else {
        PULL_OUT_KEEP
    };
    let pull = mercs2_core::retention::smooth(pull, want as f32, keep, dt);
    (pull, Vec3::new(eye.x + dir.x * pull, eye.y + dir.y * pull, eye.z + dir.z * pull))
}

/// The near plane (`+0x5E0`) of a camera nothing pulls in.
pub const NEAR_PLANE: f32 = 1.0;

/// The layer mask a camera class's vtable slot `+0x40` writes for its rays (`mov [arg], imm32; ret 4`):
/// `0x715D00` in the car (`0xBD2060`, cars and boats), tank (`0xBD21A8`) and ragdoll (`0xBCE500`) vtables.
pub const MASK_VEHICLE: u32 = 0x2230_051A;
/// `0x69F260` in the human (`0xBD2100`), helicopter (`0xBD20B0`), binoculars (`0xBCE460`) and script
/// (`0xBD2158`) vtables.
pub const MASK_HUMAN: u32 = 0x2234_651A;

/// `f32 [0x17D40B8]`: the runtime's 1/(2π), `0x3E22F983` in all five captures.
pub const INV_TAU_CAPTURED: f32 = f32::from_bits(0x3E22_F983);

const NEG0: f32 = f32::from_bits(0x8000_0000); // [0xBEAA2C]
const FLT_MAX: f32 = f32::from_bits(0x7F7F_FFFF); // [0xBEA9AC]
const NEG_FLT_MAX: f32 = f32::from_bits(0xFF7F_FFFF); // [0xBEAA50]
const HALF: f32 = f32::from_bits(0x3F00_0000); // [0xBBB99C]
const PI: f32 = f32::from_bits(0x4049_0FDB); // [0xB9285C]
const TAU: f32 = f32::from_bits(0x40C9_0FDB); // [0xDFCB90]
const DEPTH_PAD: f32 = f32::from_bits(0x3E4C_CCCD); // [0xB9854C] 0.2
const PITCH0: f32 = f32::from_bits(0xBF28_F5C3); // [0xDFDDB8] −0.66
const PITCH_K: f32 = f32::from_bits(0x3F8C_A8CA); // [0xBEB5F8] 1.098901
const SCALE_LO: f32 = f32::from_bits(0x3CA3_D70A); // [0xBBB9D0] 0.02
/// The owner kind (vtable `+0xE0`) a hit must not have to become the remembered occluder: the terrain's.
const KIND_NOT_CACHED: i32 = 0xD;
/// The followed actor kind whose depth grid shrinks with the view's pitch: the human's.
const KIND_HUMAN: i32 = 1;

/// The values `FUN_007112E0` reads from globals: the focus-side corner sizes `[0x198DAB0]` / `[0x198DAB4]`
/// (0.0 in all five captures; the image holds no other reference to them than these reads) and the
/// runtime's 1/(2π) `[0x17D40B8]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CastGlobals {
    pub corner_a: f32,
    pub corner_b: f32,
    pub inv_tau: f32,
}

impl CastGlobals {
    /// The values every capture holds.
    pub const CAPTURED: CastGlobals = CastGlobals { corner_a: 0.0, corner_b: 0.0, inv_tau: INV_TAU_CAPTURED };
}

/// What `FUN_007112E0` reads of the camera for one frame: the class's eye (`+0x24`), the focus, the
/// quaternion (`+0x34..+0x40`, x, y, z, w) and the near rectangle's diagonal and height (`+0x4D0`, `+0x4D4`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CastFrame {
    pub eye: Vec3,
    pub focus: Vec3,
    pub rotation: [f32; 4],
    pub near_diagonal: f32,
    pub near_height: f32,
}

/// The remembered static occluder: `+0x4DC` and the point `+0x4E0..+0x4E8`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Occluder {
    pub cached: bool,
    pub point: Vec3,
}

/// The followed actor as the cast reads it: its kind (vtable `+0xE0`) and the union of its links' boxes in
/// their own frames (`FUN_00431370(actor, &box, 0)`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FollowedActor {
    pub kind: i32,
    pub box_min: Vec3,
    pub box_max: Vec3,
}

/// What the cast reads of a world-ray hit's link (record `+0x18`): the mass `FUN_008DF470` gives of the
/// body at `+0x38` (`None`: the link has no body, a phantom's) and the kind of the owner at `+0x40`
/// (`None`: no owner).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayLink {
    pub mass: Option<f32>,
    pub owner_kind: Option<i32>,
}

/// One world-ray hit as the cast reads the record: the point (`+0x0C..+0x14`) and the link (`+0x18`;
/// `None` for a null link).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraRayHit {
    pub point: Vec3,
    pub link: Option<RayLink>,
}

/// The two casts `FUN_007112E0` makes.
pub trait CameraCasts {
    /// `FUN_004157C0` with the class's mask and the camera's ignore list, from `from` (the focus side,
    /// ECX) to `to` (the eye side, EAX), over the AABB cache of `aabb` (`FUN_00413030`, built before the
    /// first ray).
    fn world(&mut self, aabb: (Vec3, Vec3), from: Vec3, to: Vec3) -> Result<Option<CameraRayHit>, String>;
    /// `FUN_00432C70(&from, &to, buf, 1)` on the followed actor: the hit's fraction along from → to
    /// (`buf + 0x1C`).
    fn followed(&mut self, from: Vec3, to: Vec3) -> Result<Option<f32>, String>;
}

/// What `FUN_007112E0` answers and the points it cast between.
#[derive(Clone, Debug, PartialEq)]
pub struct CastResult {
    /// xmm0: the clear distance from the focus toward the eye.
    pub clear: f32,
    /// `*hit`: the followed actor's depth reaches past the obstacle.
    pub inside: bool,
    /// `*out`: the obstacle's distance beyond the actor's depth.
    pub out: f32,
    /// The nine rays' eye-side (EAX) and focus-side (ECX) points, in call order.
    pub eye_side: [Vec3; 9],
    pub focus_side: [Vec3; 9],
    /// The box handed to `FUN_00413030`.
    pub aabb: (Vec3, Vec3),
    /// The followed-actor casts' (from, to), in call order.
    pub followed_rays: Vec<(Vec3, Vec3)>,
}

fn v3(p: [f32; 3]) -> Vec3 {
    Vec3::new(p[0], p[1], p[2])
}

fn a3(v: Vec3) -> [f32; 3] {
    [v.x, v.y, v.z]
}

/// `FUN_00401740`: `fld dword; fsqrt` at 53 bits, the x87 value unrounded; `None` for a negative or NaN
/// argument.
fn sqrt53(s: f32) -> Option<f64> {
    if s < 0.0 || s.is_nan() {
        return None;
    }
    Some((s as f64).sqrt())
}

/// `FUN_00401740`'s value stored as a float.
fn len53(s: f32) -> f32 {
    sqrt53(s).map_or(f32::NAN, |v| v as f32)
}

/// `a − ⌊(a + π)·inv⌋·2π`: SSE add and multiply, the floor of the float (`0x407840`), the x87 product by
/// the float 2π and difference with `a` at 53 bits, stored as a float.
fn wrap(a: f32, inv: f32) -> f32 {
    let fl = ((a + PI) * inv).floor() as f64;
    (a as f64 - fl * TAU as f64) as f32
}

/// The CRT `atan2` (`0xA74B6C`, MSVCR80's `__libm_sse2_atan2`: [`mercs2_core::math::libm_sse2_atan2`]) on the floats as
/// doubles, the result stored as a float.
fn atan2f(y: f32, x: f32) -> f32 {
    mercs2_core::math::libm_sse2_atan2(f64::from(y), f64::from(x)) as f32
}

/// The CRT `asin` (`0xA74BA6`, the import `[0xB052C0]` of MSVCR80's `__libm_sse2_asin`:
/// [`mercs2_core::math::libm_sse2_asin`]) on the float as a double, the result stored as a float.
fn asinf(v: f32) -> f32 {
    mercs2_core::math::libm_sse2_asin(f64::from(v)) as f32
}

/// `−0 − atan2(P.x − F.x, F.z − P.z)`, the atan2 skipped (0) when both its arguments are 0.
fn yaw_of(p: [f32; 3], f: [f32; 3]) -> f32 {
    let x = f[2] - p[2];
    let y = NEG0 - (f[0] - p[0]);
    let a = if x == 0.0 && y == 0.0 { 0.0 } else { atan2f(y, x) };
    NEG0 - a
}

/// The sine of the pitch from the focus to `p`: `(F − p).y · (1/|F − p|)`, 0 for a zero length.
fn pitch_sine(p: [f32; 3], f: [f32; 3]) -> f32 {
    let d = [f[0] - p[0], f[1] - p[1], f[2] - p[2]];
    match sqrt53(((d[2] * d[2]) + (d[1] * d[1])) + (d[0] * d[0])) {
        Some(l) if l != 0.0 => d[1] * (1.0 / (l as f32)),
        _ => 0.0,
    }
}

/// `FUN_007112E0` (`thiscall(ecx = &eye; cam, &focus, actor, &hit, &out)`, 0x7112E0–0x71363D): the nine
/// world rays from the eye's near rectangle toward the focus, the remembered occluder, and the followed
/// actor's depth (notes `camera_collision/README.md` §3). SSE scalar floats and x87 at 53 bits in the
/// listing's operation order (the transcription `transcriptions/cam_cast.py`, gate G3).
pub fn collision_cast(frame: &CastFrame, occluder: &mut Occluder, actor: Option<&FollowedActor>, globals: &CastGlobals, casts: &mut dyn CameraCasts) -> Result<CastResult, String> {
    let e = a3(frame.eye);
    let f = a3(frame.focus);
    // 0x7112F6–0x711425: the distance from the focus to the eye and the unit direction toward the eye.
    let (dx, dy, dz) = (e[0] - f[0], e[1] - f[1], e[2] - f[2]);
    let len1 = len53(((dx * dx) + (dz * dz)) + (dy * dy));
    let n = match sqrt53(((dx * dx) + (dy * dy)) + (dz * dz)) {
        Some(l) if l != 0.0 => {
            let inv = 1.0 / (l as f32);
            [inv * dx, inv * dy, inv * dz]
        }
        _ => [0.0; 3],
    };
    let mut inside = false;
    let mut out = len1;
    // 0x711443–0x711661: the camera's axes from its quaternion, s = 2/|q|² each time.
    let [x, y, z, w] = frame.rotation;
    let s_of = || 2.0 / ((((x * x) + (y * y)) + (z * z)) + (w * w));
    let s = s_of();
    let (sy, sw, sz) = (s * y, s * w, s * z);
    let up = [(sy * x) - (sw * z), ((sy * y) + (sw * w)) - 1.0, (sz * y) + (sw * x)];
    let s = s_of();
    let (sw, sz, syy) = (s * w, s * z, s * y);
    let right = [(((s * x) * x) + (sw * w)) - 1.0, (syy * x) + (sw * z), (sz * x) - (sw * y)];
    let s = s_of();
    let (sz, sw) = (s * z, s * w);
    let fwd = [(sz * x) + (sw * y), (sz * y) - (sw * x), ((sz * z) + (sw * w)) - 1.0];
    let (wd, ht) = (frame.near_diagonal, frame.near_height);
    let hu = up.map(|u| u * ht);
    let wx = right.map(|r| r * wd);
    let p1: [f32; 3] = std::array::from_fn(|i| ((HALF * (wx[i] + hu[i])) + e[i]) + fwd[i]);
    let p2: [f32; 3] = std::array::from_fn(|i| (((wx[i] - hu[i]) * HALF) + e[i]) + fwd[i]);
    let p3: [f32; 3] = std::array::from_fn(|i| (e[i] - ((wx[i] + hu[i]) * HALF)) + fwd[i]);
    let p4: [f32; 3] = std::array::from_fn(|i| (e[i] - ((wx[i] - hu[i]) * HALF)) + fwd[i]);
    let ax = right.map(|r| r * globals.corner_a);
    let bu = up.map(|u| u * globals.corner_b);
    let q1: [f32; 3] = std::array::from_fn(|i| ((ax[i] * HALF) + f[i]) + (bu[i] * HALF));
    let q2: [f32; 3] = std::array::from_fn(|i| ((ax[i] * HALF) + f[i]) - (bu[i] * HALF));
    let q3: [f32; 3] = std::array::from_fn(|i| (f[i] - (ax[i] * HALF)) + (bu[i] * HALF));
    let q4: [f32; 3] = std::array::from_fn(|i| (f[i] - (ax[i] * HALF)) - (bu[i] * HALF));
    let eye_side = [e, p1, p2, p3, p4, e, e, e, e];
    let focus_side = [f, q1, q2, q3, q4, p1, p2, p3, p4];
    // 0x7120F1–0x7121E1: the box over the 18 points, strict compares.
    let (mut mn, mut mx) = ([FLT_MAX; 3], [NEG_FLT_MAX; 3]);
    for i in 0..9 {
        for p in [eye_side[i], focus_side[i]] {
            for c in 0..3 {
                if p[c] > mx[c] {
                    mx[c] = p[c];
                }
            }
            for c in 0..3 {
                if mn[c] > p[c] {
                    mn[c] = p[c];
                }
            }
        }
    }
    let aabb = (v3(mn), v3(mx));
    // 0x712330–0x712413: the rays, the smallest distance of a hit from the focus along n.
    let (mut best, mut closest) = (len1, None::<usize>);
    let mut hits = [None::<CameraRayHit>; 9];
    for i in 0..9 {
        let Some(hit) = casts.world(aabb, v3(focus_side[i]), v3(eye_side[i]))? else { continue };
        hits[i] = Some(hit);
        let h = a3(hit.point);
        let mut d = (((h[2] - f[2]) * n[2]) + ((h[1] - f[1]) * n[1])) + ((h[0] - f[0]) * n[0]);
        if !(d > 0.0) {
            d = 0.0;
        }
        if best > d {
            best = d;
            closest = Some(i);
        }
    }
    // 0x712419–0x71297B: the remembered occluder, kept while it lies in the angular window from the focus
    // through the near rectangle.
    let mut candidate = FLT_MAX;
    if occluder.cached {
        let c = a3(occluder.point);
        let fc = [f[0] - c[0], f[1] - c[1], f[2] - c[2]];
        let inv = globals.inv_tau;
        let y2 = wrap(yaw_of(p2, f), inv);
        let y3 = wrap(yaw_of(p3, f), inv);
        let wp4 = wrap(asinf(pitch_sine(p4, f)), inv);
        let pitch2 = asinf(pitch_sine(p2, f));
        let yaw_span = wrap(y3 - y2, inv);
        // x87: wrap(pitch2) unrounded, less wp4, stored as a float and kept for the next wrap.
        let wp2 = pitch2 as f64 - ((pitch2 + PI) * inv).floor() as f64 * TAU as f64;
        let dp = wp2 - wp4 as f64;
        let arg = ((dp + PI as f64) * inv as f64) as f32;
        let pitch_span = (dp as f32 as f64 - arg.floor() as f64 * TAU as f64) as f32;
        let yaw_c = wrap(yaw_of(c, f) - y2, inv);
        let lc = sqrt53(((fc[0] * fc[0]) + (fc[2] * fc[2])) + (fc[1] * fc[1]));
        let sc = match lc {
            Some(l) if l != 0.0 => fc[1] * (1.0 / (l as f32)),
            _ => 0.0,
        };
        let pitch_c = wrap(asinf(sc) - wp4, inv);
        if yaw_span > yaw_c && yaw_c > 0.0 && pitch_span > pitch_c && pitch_c > 0.0 {
            let d = ((n[0] * (NEG0 - fc[0])) + ((NEG0 - fc[2]) * n[2])) + ((NEG0 - fc[1]) * n[1]);
            candidate = if d > 0.0 { d } else { 0.0 };
        } else {
            occluder.cached = false;
        }
    }
    let mut clear = best;
    if clear > candidate {
        clear = candidate;
    } else if candidate > clear {
        if let Some(i) = closest {
            let hit = hits[i].expect("the closest ray hit");
            // 0x7129B4–0x712A17: a dynamic body (mass > 0) or a terrain owner is not remembered.
            let dynamic = hit.link.and_then(|l| l.mass).is_some_and(|m| m > 0.0);
            let terrain = hit.link.and_then(|l| l.owner_kind) == Some(KIND_NOT_CACHED);
            if !dynamic && !terrain {
                *occluder = Occluder { cached: true, point: hit.point };
            }
        }
    }
    // 0x712A4F–0x7135F0: the followed actor's depth along n from a 3×3 grid around the focus.
    let mut followed_rays = Vec::new();
    if let Some(actor) = actor {
        let (bn, bx) = (a3(actor.box_min), a3(actor.box_max));
        let mut ext = bx[0] - bn[0];
        let e1 = bx[1] - bn[1];
        if e1 > ext {
            ext = e1;
        }
        let e2 = bx[2] - bn[2];
        if e2 > ext {
            ext = e2;
        }
        let mut sc = HALF;
        if actor.kind == KIND_HUMAN {
            let yy = match sqrt53(((n[0] * n[0]) + (n[2] * n[2])) + (n[1] * n[1])) {
                Some(l) if l != 0.0 => n[1] * (1.0 / (l as f32)),
                _ => 0.0,
            };
            let mut t = (asinf(yy) - PITCH0) * PITCH_K;
            if 0.0 > t {
                t = 0.0;
            } else if t > 1.0 {
                t = 1.0;
            }
            sc = ((1.0 - t) * SCALE_LO) + (t * HALF);
        }
        let su = up.map(|u| u * sc);
        let sx = right.map(|r| r * sc);
        let zx = right.map(|r| r * 0.0);
        let zu = up.map(|u| u * 0.0);
        let hsu = su.map(|u| u * ht);
        let hzu = zu.map(|u| u * ht);
        let wsx = sx.map(|r| r * wd);
        let wzx = zx.map(|r| r * wd);
        let grid: [[f32; 3]; 9] = [
            f,
            std::array::from_fn(|i| (wsx[i] + f[i]) + hsu[i]),
            std::array::from_fn(|i| (wzx[i] + f[i]) + hsu[i]),
            std::array::from_fn(|i| (f[i] - wsx[i]) + hsu[i]),
            std::array::from_fn(|i| (wsx[i] + f[i]) + hzu[i]),
            std::array::from_fn(|i| (f[i] - wsx[i]) + hzu[i]),
            std::array::from_fn(|i| (wsx[i] + f[i]) - hsu[i]),
            std::array::from_fn(|i| (wzx[i] + f[i]) - hsu[i]),
            std::array::from_fn(|i| (f[i] - wsx[i]) - hsu[i]),
        ];
        let ne = n.map(|v| v * ext);
        let mut depth = DEPTH_PAD;
        for g in grid {
            let from: [f32; 3] = std::array::from_fn(|i| ne[i] + g[i]);
            followed_rays.push((v3(from), v3(g)));
            let Some(frac) = casts.followed(v3(from), v3(g))? else { continue };
            let d = [from[0] - g[0], from[1] - g[1], from[2] - g[2]];
            let ln = sqrt53(((d[2] * d[2]) + (d[1] * d[1])) + (d[0] * d[0])).unwrap_or(f64::NAN);
            let m = (1.0 - frac as f64) * ln + DEPTH_PAD as f64;
            if !(depth as f64 > m) {
                depth = m as f32;
            }
        }
        if depth > clear {
            inside = true;
            clear = depth;
        }
        out = clear - depth;
    }
    Ok(CastResult { clear, inside, out, eye_side: eye_side.map(v3), focus_side: focus_side.map(v3), aabb, followed_rays })
}

/// `f32 [0xB977F8]` = 1e−4: the near rectangle's sizes after the reset.
const NEAR_SIZE_RESET: f32 = f32::from_bits(0x38D1_B717);

/// `FUN_00401740` of `(dz² + dy²) + dx²` of `a − b`, stored as a float.
fn distance_401740(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    len53(((d[2] * d[2]) + (d[1] * d[1])) + (d[0] * d[0]))
}

/// One camera's collision state: the pull `+0x4D8`, the near rectangle's running sizes `+0x4D0` /
/// `+0x4D4` and the remembered occluder `+0x4DC..+0x4E8`, and the water timers `+0x508` (under) / `+0x50C`
/// (above) its vtable `+0x4C` keeps, with the values the reset (vtable `+4`, `0x70FC40`–`0x70FD1E`) gives
/// them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraCollision {
    pub pull: f32,
    pub near_diagonal: f32,
    pub near_height: f32,
    pub occluder: Occluder,
    pub under_water: f32,
    pub above_water: f32,
}

/// `f32 [0xDFDDC8]` = 1000: the above-water timer with no water under the eye (and after the reset).
const NO_WATER: f32 = 1000.0;
/// `[0xB92870]` = 100: how far under the eye the water is asked for; `[0xB98748]` = 0.05 and
/// `[0xBBB99C]` = 0.5: the band around the surface in which both timers are 0.
const WATER_DEPTH: f32 = 100.0;
const WATER_ABOVE: f32 = f32::from_bits(0x3D4C_CCCD);
const WATER_UNDER: f32 = HALF;

impl Default for CameraCollision {
    fn default() -> Self {
        CameraCollision {
            pull: 0.0,
            near_diagonal: NEAR_SIZE_RESET,
            near_height: NEAR_SIZE_RESET,
            occluder: Occluder { cached: false, point: Vec3::ZERO },
            under_water: 0.0,
            above_water: NO_WATER,
        }
    }
}

/// What `FUN_00713A40` gives for a frame: the eye pulled toward the focus and the near plane (`+0x5E0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Collided {
    pub eye: Vec3,
    pub near: f32,
}

impl CameraCollision {
    /// `FUN_007106B0`: the running maxima of the near rectangle's diagonal `|c2 − c0|` and height
    /// `|c1 − c0|` from render slot 1's near corners (`slot + 0x44`, `+0x50`, `+0x5C`; the frustum
    /// [`crate::projection::view_frustum`] builds, of the frame the render last built); each keeps its old
    /// value only when that is larger (`comiss; ja`), so a NaN is taken.
    pub fn grow_near_rectangle(&mut self, near_corners: &[[f32; 3]]) {
        let diagonal = distance_401740(near_corners[2], near_corners[0]);
        let height = distance_401740(near_corners[1], near_corners[0]);
        if !(self.near_diagonal > diagonal) {
            self.near_diagonal = diagonal;
        }
        if !(self.near_height > height) {
            self.near_height = height;
        }
    }

    /// `FUN_00713A40` from its step 5 (notes `camera_collision/README.md` §2): the distance and direction
    /// from the class's `eye` to `focus`, the cast ([`collision_cast`] with the camera's quaternion
    /// `rotation`, the followed actor and `casts`), then the pull ([`pull_in`]) and the near plane
    /// ([`crate::projection::near_plane`] of the cast's out and the new pull).
    pub fn collide(&mut self, eye: Vec3, focus: Vec3, rotation: [f32; 4], actor: Option<&FollowedActor>, casts: &mut dyn CameraCasts, dt: f32) -> Result<Collided, String> {
        let (len, n) = toward_focus(eye, focus);
        let frame = CastFrame { eye, focus, rotation, near_diagonal: self.near_diagonal, near_height: self.near_height };
        let cast = collision_cast(&frame, &mut self.occluder, actor, &CastGlobals::CAPTURED, casts)?;
        let (pull, eye) = pull_in(cast.clear, len, self.pull, cast.inside, n, eye, dt);
        self.pull = pull;
        Ok(Collided { eye, near: crate::projection::near_plane(cast.out, pull) })
    }

    /// `FUN_00714B80` (every class's vtable `+0x4C`, after the collision): the water under the eye,
    /// `water` answering `FUN_00480440((eye.x, eye.y − 100, eye.z), &h, 0)` (found, height). No water:
    /// under 0, above 1000. Else with the eye above `h + 0.05`: under 0, above += dt; below `h − 0.5`:
    /// under += dt, above 0; between (or a NaN): both 0. SSE floats, the listing's compares.
    pub fn time_water(&mut self, eye: Vec3, water: &dyn Fn([f32; 3]) -> (bool, Option<f32>), dt: f32) -> Result<(), String> {
        let (found, h) = water([eye.x, eye.y - WATER_DEPTH, eye.z]);
        if !found {
            (self.under_water, self.above_water) = (0.0, NO_WATER);
            return Ok(());
        }
        let h = h.ok_or("0x714BE3: the water query found water and gave no height")?;
        if eye.y > h + WATER_ABOVE {
            (self.under_water, self.above_water) = (0.0, dt + self.above_water);
        } else if h - WATER_UNDER > eye.y {
            (self.under_water, self.above_water) = (self.under_water + dt, 0.0);
        } else {
            (self.under_water, self.above_water) = (0.0, 0.0);
        }
        Ok(())
    }
}

/// `FUN_008DF470` on a motion (ECX = `body + 0xD0`): the mass, 0 for an inverse mass `[+0xCC]` of exactly 0
/// (`fucom`, equal), else `1/inverse` on the x87 stack stored as a float.
pub fn body_mass(inverse_mass: f32) -> f32 {
    if inverse_mass == 0.0 {
        0.0
    } else {
        (1.0 / inverse_mass as f64) as f32
    }
}

/// The camera's two casts over the runtime's Havok world: the game ray ([`crate::havok::HavokGame::game_ray`],
/// `FUN_004157C0`) with the class's `mask`, the camera's `ignore` list (`FUN_007107D0`: owner guids), no
/// any-hit, over the AABB cache of the 18 points (`FUN_00413030` → the broadphase's slot `+0x60`); and the
/// followed-object cast ([`HavokWorld::object_ray`], `0x4B9ED0`) on the followed actor's `followed` links.
pub struct HavokCameraCasts<'a> {
    pub world: &'a mut crate::physics::hkp::HavokWorld,
    pub game: &'a crate::havok::HavokGame,
    pub mask: u32,
    pub ignore: &'a [u32],
    pub followed: &'a [crate::physics::hkp::broadphase::BroadphaseHandle],
    cache: Option<((Vec3, Vec3), crate::physics::hkp::broadphase::AabbCache)>,
}

impl<'a> HavokCameraCasts<'a> {
    pub fn new(world: &'a mut crate::physics::hkp::HavokWorld, game: &'a crate::havok::HavokGame, mask: u32, ignore: &'a [u32], followed: &'a [crate::physics::hkp::broadphase::BroadphaseHandle]) -> Self {
        HavokCameraCasts { world, game, mask, ignore, followed, cache: None }
    }
}

impl CameraCasts for HavokCameraCasts<'_> {
    fn world(&mut self, aabb: (Vec3, Vec3), from: Vec3, to: Vec3) -> Result<Option<CameraRayHit>, String> {
        use crate::physics::hkp::broadphase::BroadphaseHandle;
        use crate::physics::hkp::raycast::GameRay;
        if self.cache.as_ref().is_none_or(|(b, _)| *b != aabb) {
            let (mn, mx) = aabb;
            self.cache = Some((aabb, self.world.broadphase().aabb_cache([mn.x, mn.y, mn.z, 0.0], [mx.x, mx.y, mx.z, 0.0])));
        }
        let cache = &self.cache.as_ref().expect("built above").1;
        let ray = GameRay { from: a3(from), to: a3(to), layer_mask: self.mask, ignore: self.ignore, any_hit: false, cache: Some(cache) };
        let Some((hit, owner)) = self.game.game_ray(self.world, &ray)? else { return Ok(None) };
        let mass = match hit.root {
            BroadphaseHandle::Entity(e) => Some(body_mass(self.world.motion(e).inertia_and_mass_inv[3])),
            BroadphaseHandle::Phantom(_) => None,
        };
        Ok(Some(CameraRayHit { point: v3(hit.point), link: Some(RayLink { mass, owner_kind: Some(owner.type_id) }) }))
    }

    fn followed(&mut self, from: Vec3, to: Vec3) -> Result<Option<f32>, String> {
        Ok(self.world.object_ray(self.followed, a3(from), a3(to))?.map(|(_, hit)| hit.fraction))
    }
}

/// The followed actor of the cast from its links: kind `kind` and `FUN_00431370(actor, &box, 0)`.
pub fn followed_actor(world: &crate::physics::hkp::HavokWorld, links: &[crate::physics::hkp::broadphase::BroadphaseHandle], kind: i32) -> FollowedActor {
    let b = world.object_box(links, false);
    FollowedActor { kind, box_min: Vec3::new(b[0], b[1], b[2]), box_max: Vec3::new(b[3], b[4], b[5]) }
}

/// The camera's quaternion (`+0x34`, x, y, z, w) from its view: `FUN_008231D0` of the camera-to-world
/// rotation (rows right, up, forward of `view`'s inverse, D3D row-major). The classes build their matrix
/// through D3DXMatrixRotationX / RotationY (human `0x71E2B8`–`0x71E2EA`), which the port does not hold:
/// the view the port's class code makes stands in for it (a few ulps).
pub fn view_rotation(view: &Mat4) -> [f32; 4] {
    let c2w = view.inverse().to_cols_array();
    let mut m = c2w;
    m[12] = 0.0;
    m[13] = 0.0;
    m[14] = 0.0;
    mercs2_core::d3dx::matrix_to_quaternion(&m)
}

/// The followed actor (`0x713990(0x432740(cam + 0x20))`) as its `links` (the owner's list `+0x4C`) make
/// it: the first link's owner kind and [`followed_actor`]; `None` for an object without links.
pub fn followed_of(havok: &crate::physics::hkp::HavokWorld, game: &crate::havok::HavokGame, links: &[crate::physics::hkp::broadphase::BroadphaseHandle]) -> Result<Option<FollowedActor>, String> {
    let Some(&first) = links.first() else { return Ok(None) };
    let link = game.links.get_handle(first).ok_or_else(|| format!("0x713990: the followed object's link {first:?} is not a game link"))?;
    Ok(Some(followed_actor(havok, links, link.owner.type_id)))
}

/// `FUN_00713650(edi = cam; &focus, actor)`, the focus of a camera whose followed actor is neither a human
/// nor of kind 4: the first point of the actor's body (vtable `+0xF4` = `0x42C040`: its first link)
/// seen from the eye. C is `0x41D910` of the link (its rigid body's centre of mass `+0x130`, the motion's
/// `com1`); L = 1.5·|C − E| (x87); S = E + Z·L with Z the camera's forward from `rotation`; for t = 0, 0.1, …
/// while 1 ≥ t (SSE, `[0xB92B58]`) the segment E → S·(1 − t) + C·t is cast against the body
/// (`0x41CCF0`, [`HavokWorld::body_ray`](crate::physics::hkp::HavokWorld::body_ray)) and the first
/// fraction below 1 gives E·(1 − f) + Q·f. No hit, or no link: the centre `(max + min)·0.5` of
/// `FUN_00431370(actor, &box, 1)`. A first link on a phantom is refused: its `0x41CCF0` is not ported.
pub fn body_focus(havok: &crate::physics::hkp::HavokWorld, links: &[crate::physics::hkp::broadphase::BroadphaseHandle], eye: Vec3, rotation: [f32; 4]) -> Result<Vec3, String> {
    use crate::physics::hkp::broadphase::BroadphaseHandle;
    const STEP: f32 = f32::from_bits(0x3DCC_CCCD); // [0xB92B58] 0.1
    const REACH: f32 = 1.5; // [0xB9C650]
    if let Some(&first) = links.first() {
        let BroadphaseHandle::Entity(body) = first else {
            return Err(format!("0x713650: the followed actor's first link is on phantom {first:?}; 0x41D910 / 0x41CCF0 on a phantom's link are not ported"));
        };
        let com = havok.motion(body).com1;
        let c = [com[0], com[1], com[2]];
        let e = a3(eye);
        let d = [c[0] - e[0], c[1] - e[1], c[2] - e[2]];
        let [x, y, z, w] = rotation;
        let s = 2.0 / ((((x * x) + (y * y)) + (z * z)) + (w * w));
        let (sz, sw) = (z * s, w * s);
        let fwd = [(x * sz) + (y * sw), (y * sz) - (x * sw), ((z * sz) + (w * sw)) - 1.0];
        let reach = (sqrt53(((d[2] * d[2]) + (d[1] * d[1])) + (d[0] * d[0])).unwrap_or(f64::NAN) * REACH as f64) as f32;
        let ahead: [f32; 3] = std::array::from_fn(|k| e[k] + fwd[k] * reach);
        let mut t = 0.0f32;
        loop {
            let u = 1.0 - t;
            let q: [f32; 3] = std::array::from_fn(|k| (ahead[k] * u) + (c[k] * t));
            let f = havok.body_ray(body, e, q)?;
            if 1.0 > f {
                let g = 1.0 - f;
                return Ok(Vec3::new((e[0] * g) + (q[0] * f), (e[1] * g) + (q[1] * f), (e[2] * g) + (q[2] * f)));
            }
            t += STEP;
            if !(1.0 >= t) {
                break;
            }
        }
    }
    let b = havok.object_box(links, true);
    Ok(Vec3::new((b[3] + b[0]) * HALF, (b[4] + b[1]) * HALF, (b[5] + b[2]) * HALF))
}

/// A camera class's pose before its collision: the class's eye (`+0x24`), the focus it pulls toward and the
/// direction it looks along (its quaternion's forward).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub eye: Vec3,
    pub focus: Vec3,
    pub forward: Vec3,
}

/// What a camera class's collision follows: its `mask`, its ignore list `ignore` (`FUN_007107D0`: the
/// followed object's guid first) and whether its focus is on the followed body (`body`, [`body_focus`]).
#[derive(Clone, Copy, Debug)]
pub struct Followed<'a> {
    pub mask: u32,
    pub ignore: &'a [u32],
    pub body: bool,
}

/// `FUN_00713A40` on `pose` in the runtime's Havok world as `followed` says, the followed actor its guid's
/// links make ([`followed_of`]) and the focus `pose.focus` or [`body_focus`]; then the water timers
/// ([`CameraCollision::time_water`], `water` the waterline query). The view matrix from the collided eye
/// along the class's direction, and the near plane.
pub fn collide_pose(
    state: &mut CameraCollision,
    havok: &mut crate::physics::hkp::HavokWorld,
    game: &crate::havok::HavokGame,
    followed: Followed<'_>,
    pose: &Pose,
    water: &dyn Fn([f32; 3]) -> (bool, Option<f32>),
    dt: f32,
) -> Result<(Mat4, f32), String> {
    let rotation = view_rotation(&Mat4::look_to_lh(pose.eye, pose.forward, Vec3::Y));
    let links = followed.ignore.first().map_or(&[][..], |&g| game.links.owner_links(g));
    let actor = followed_of(havok, game, links)?;
    let focus = if followed.body { body_focus(havok, links, pose.eye, rotation)? } else { pose.focus };
    let mut casts = HavokCameraCasts::new(havok, game, followed.mask, followed.ignore, links);
    let c = state.collide(pose.eye, focus, rotation, actor.as_ref(), &mut casts, dt)?;
    state.time_water(c.eye, water, dt)?;
    Ok((Mat4::look_to_lh(c.eye, pose.forward, Vec3::Y), c.near))
}

/// What the render applies last to every view-projection: negate clip X. Retail's projection carries the
/// same mirror: `+0xB30` of the live viewport has `m00` = -1.92 with the camera's right vector at +X
/// (`23fe7f38` PMC capture), so looking along +Z, +X is on the left of the screen.
pub fn clip_mirror() -> Mat4 {
    Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0))
}

/// The world direction on the right of the screen for a camera looking along `forward`.
pub fn screen_right(forward: Vec3) -> Vec3 {
    forward.cross(Vec3::Y).normalize()
}

/// `yaw` after turning `right` radians towards the right of the screen (negative turns left).
pub fn turn_right(yaw: f32, right: f32) -> f32 {
    yaw - right
}

/// The stand-in pose of a follow camera whose class is not read (the tank, helicopter, turret and passenger
/// presets) at `player_pos` looking at (`yaw`, `pitch`) with `preset`'s offset and rest pitch: the eye a
/// boom behind and above the focus, looking at the focus. `yaw = 0` looks toward +Z with the eye on the −Z
/// side (behind a +Z player).
pub fn preset_pose(preset: &CameraPreset, player_pos: Vec3, yaw: f32, pitch: f32) -> Pose {
    let p = pitch + preset.pitch_offset;
    let dir = Vec3::new(p.cos() * yaw.sin(), p.sin(), p.cos() * yaw.cos()).normalize();
    let focus = player_pos + Vec3::Y * preset.offset.y;
    let eye = focus - dir * preset.offset.z + screen_right(dir) * preset.offset.x;
    Pose { eye, focus, forward: (focus - eye).normalize() }
}

/// The car camera's pose (`FUN_00716E30`): [`CarView::eye`](crate::vehicle::camera::CarView::eye) looking
/// along its forward. The focus is the view's target: a stand-in for `FUN_00713650` on the car's body until
/// cars have Havok bodies (a boat's camera uses [`body_focus`]).
pub fn car_pose(view: &crate::vehicle::camera::CarView) -> Pose {
    Pose { eye: view.eye(), focus: view.target, forward: view.forward() }
}

/// The pitch the turret camera's aim (`+0x61C`) holds when the gunner takes the gun, radians. STAND-IN: the
/// value of the original's EXT in the capture (`vehicles/gunner_camera`, 0.39661932); the exe makes it in
/// `FUN_00723140` as the clamp (`FUN_00723750`) of the aim's own pitch (`asin` of the turret direction from
/// `FUN_00401630`), and the turret direction is not read.
pub const REST_AIM_PITCH: f32 = 0.396_619_32;

/// The offset of the pitch clamp (`FUN_00723750`'s last argument, `asin` of the turret direction's y): STAND-IN,
/// the capture's `+0x61C` at the row's minimum, -0.16181274, less the row's -0.15.
pub const PITCH_CLAMP_OFFSET: f32 = -0.011_812_74;

/// The roof gun's pitch bone against the camera's aim pitch (`+0x61C`), settled values measured on the original's
/// `0x1FBC7690` instance record (the pitch bone `0x9894B62E`'s model rotation about X, radians, positive = the
/// barrel down; `vehicles/gunner_pitch_steps` run `1213_043045` and `vehicles/gunner_bones` run `1213_042749`,
/// plateaus of at least 0.7 s; the aim holds at its rest, its two limits and five points between). STAND-IN
/// for the turret object's aim-vector-to-angles conversion (`0x512660`, `0x511CC0`), which is not read: the
/// shape is `aim - 0.38` below the rest and flatter above it.
pub const GUN_PITCH_BY_AIM: [(f32, f32); 7] = [
    (-0.0872, -0.4679),
    (0.0534, -0.3267),
    (0.1590, -0.2209),
    (0.2928, -0.0874),
    (0.3966, 0.0107),
    (0.5354, 0.1250),
    (0.7882, 0.3513),
];

/// The first-order follow time of the gun's two bones behind the aim, seconds: the original's pitch bone closes
/// 0.78 to 0.88 of its gap per 0.3 s after a step (`gunner_pitch_steps`, aim 0.1653 at 5.58 s to its settled
/// -0.2209: gap 0.0568 to 0.0123 in 0.32 s). STAND-IN for the turret limiter's speed and acceleration
/// (`0x5116A0`, `0x511CC0`, `0x511610`, the last not read).
pub const GUN_FOLLOW_TIME: f32 = 0.17;

/// The pitch bone's settled angle for an aim pitch: [`GUN_PITCH_BY_AIM`] joined by straight lines, the end
/// segments carried on past the table (the caller holds the result to the row's limits).
pub fn gun_pitch_for(aim_pitch: f32) -> f32 {
    let t = &GUN_PITCH_BY_AIM;
    let i = t.iter().position(|p| aim_pitch < p.0).unwrap_or(t.len() - 1).clamp(1, t.len() - 1);
    let ((a0, b0), (a1, b1)) = (t[i - 1], t[i]);
    b0 + (b1 - b0) * (aim_pitch - a0) / (a1 - a0)
}

/// The turret camera's own state beside its aim ([`TurretAim`]): the collision every camera class keeps ([`CameraCollision`],
/// `+0x4D0..+0x50C`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TurretCamera {
    pub collision: CameraCollision,
}

impl TurretCamera {
    /// `FUN_007239A0` (`thiscall(ecx = camera; dt)`, `ret 4`; a vtable slot, the turret class's `+0x4C`, vtable
    /// `0xBD2200`): the fifth of the camera's record params (`+0x5FC`) = 0, then `FUN_00714B80`
    /// ([`CameraCollision::time_water`]) with `dt` through the x87 stack (a signalling NaN quieted). `params` is the
    /// camera's own `+0x5EC..+0x5FC`, as [`crate::projection::water_blend`] takes them.
    pub fn time_water(&mut self, params: &mut [f32; 5], eye: Vec3, water: &dyn Fn([f32; 3]) -> (bool, Option<f32>), dt: f32) -> Result<(), String> {
        params[4] = 0.0;
        self.collision.time_water(eye, water, x87_copy(dt))
    }
}

/// `[0xDFDDBC]` = 1.1: how much [`forward_clearance`] widens the near rectangle.
const SWEEP_WIDEN: f32 = f32::from_bits(0x3F8C_CCCD);
/// `[0xBB3E44]` = 0.9: the part of a hit's forward distance [`forward_clearance`] answers.
const SWEEP_KEEP: f32 = f32::from_bits(0x3F66_6666);

/// `FUN_00710840` (`eax` = camera, the float in `xmm0`): how clear the metre ahead of the eye is. The near rectangle of
/// diagonal size `near_diagonal` (`+0x4D0`, along the camera's right) and height `near_height` (`+0x4D4`, along its up),
/// widened 1.1 times, gives four corners; a ray goes from the `eye` (`+0x24`) to each corner one metre forward of it,
/// all four over one AABB cache of the eye and the four ends. The answer is 1, lowered to the smallest
/// `max(forward · (hit − eye), 0) · 0.9` of the hits. `rotation` is the quaternion `+0x34` (x, y, z, w). The rays' mask
/// (the class's vtable `+0x40`) and ignore list (`0x7107D0`) are the `casts`' own.
pub fn forward_clearance(eye: Vec3, rotation: [f32; 4], near_diagonal: f32, near_height: f32, casts: &mut dyn CameraCasts) -> Result<f32, String> {
    let [x, y, z, w] = rotation;
    // 0x710877..0x710A7F: the rotation's three columns, each with its own `2 / |q|²` (the same value three times).
    let k = 2.0 / ((((x * x) + (y * y)) + (z * z)) + (w * w));
    let (kx, ky, kz, kw) = (k * x, k * y, k * z, k * w);
    let up = [(ky * x) - (kw * z), ((ky * y) + (kw * w)) - 1.0, (kz * y) + (kw * x)];
    let right = [((kx * x) + (kw * w)) - 1.0, (ky * x) + (kw * z), (kz * x) - (kw * y)];
    let forward = [(kz * x) + (kw * y), (kz * y) - (kw * x), ((kz * z) + (kw * w)) - 1.0];
    let e = a3(eye);
    let half = |v: f32| (v * SWEEP_WIDEN) * HALF;
    let sum: [f32; 3] = std::array::from_fn(|i| half((right[i] * near_diagonal) + (up[i] * near_height)));
    let difference: [f32; 3] = std::array::from_fn(|i| half((right[i] * near_diagonal) - (up[i] * near_height)));
    let ends: [[f32; 3]; 4] = [
        std::array::from_fn(|i| (sum[i] + e[i]) + forward[i]),
        std::array::from_fn(|i| (difference[i] + e[i]) + forward[i]),
        std::array::from_fn(|i| (e[i] - sum[i]) + forward[i]),
        std::array::from_fn(|i| (e[i] - difference[i]) + forward[i]),
    ];
    // 0x71102E..0x71114C: the box of the four ends and the eye (`comiss; jbe`: a NaN never enters it).
    let mut min = [FLT_MAX; 3];
    let mut max = [NEG_FLT_MAX; 3];
    for end in ends {
        for i in 0..3 {
            for v in [end[i], e[i]] {
                if v > max[i] {
                    max[i] = v;
                }
                if min[i] > v {
                    min[i] = v;
                }
            }
        }
    }
    let aabb = (v3(min), v3(max));
    let mut clear = 1.0f32;
    for end in ends {
        if let Some(hit) = casts.world(aabb, eye, v3(end))? {
            let p = a3(hit.point);
            let along = (((p[2] - e[2]) * forward[2]) + ((p[1] - e[1]) * forward[1])) + ((p[0] - e[0]) * forward[0]);
            let part = if along > 0.0 { along } else { 0.0 } * SWEEP_KEEP;
            if clear > part {
                clear = part;
            }
        }
    }
    Ok(clear)
}

/// `[0xB97744]` = 4, `[0xBEB6A8]` = 0.4 and `[0xD2D840]` = 0.6: the binoculars' record params.
const FOCUS_REACH: f32 = 4.0;
const FOCUS_ZOOM_SPAN: f32 = f32::from_bits(0x3ECC_CCCC);
const FOCUS_ZOOM_BASE: f32 = f32::from_bits(0x3F19_999A);
/// `[0xB977F8]` = 1e-4: the zoom under which the binoculars leave the field of view as it is.
const ZOOM_MIN_FOR_FOV: f32 = f32::from_bits(0x38D1_B717);

/// `0x715B58`..`0x715B72`: the binoculars' near plane from [`forward_clearance`], held to `[0.2, 1]` (`[0xB9854C]`,
/// `[0xB9B664]`; `comiss; ja` then `comiss; jbe`, so a NaN stays).
pub fn binoculars_near(clearance: f32) -> f32 {
    clearance.clamp(crate::projection::NEAR_START, 1.0)
}

/// The binoculars camera's own words (vtable `0xBCE460`, constructor `0x69F3A0`) beside the collision every camera
/// class keeps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BinocularsCamera {
    pub collision: CameraCollision,
    /// `+0x5E0`: the record's near plane.
    pub near: f32,
    /// `+0x5E8`: the record's field of view, radians.
    pub fov: f32,
    /// `+0x610`: the zoom factor, 2 from the constructor (`[0xB92874]`).
    pub zoom: f32,
    /// `+0x648` and `+0x64C`: the zoom's limits, 1 and 7 from the constructor (`[0xB9B664]`, `[0xBB3E80]`).
    pub zoom_min: f32,
    pub zoom_max: f32,
}

impl Default for BinocularsCamera {
    fn default() -> Self {
        BinocularsCamera {
            collision: CameraCollision::default(),
            near: crate::projection::NEAR_START,
            fov: crate::projection::FOV_START,
            zoom: 2.0,
            zoom_min: 1.0,
            zoom_max: 7.0,
        }
    }
}

/// What [`BinocularsCamera::water_slot`] reads of one frame.
#[derive(Clone, Copy, Debug)]
pub struct BinocularsFrame<'a> {
    /// `+0x24`: the eye.
    pub eye: Vec3,
    /// `+0x34`: the camera's quaternion (x, y, z, w).
    pub rotation: [f32; 4],
    /// The position (`+0x124`) of the object the guid `+0x20` names, `None` when the lookups find none.
    pub followed: Option<[f32; 3]>,
    /// Render slot 1's near corners, as [`CameraCollision::grow_near_rectangle`] takes them.
    pub near_corners: &'a [[f32; 3]],
}

impl BinocularsCamera {
    /// `FUN_007159B0` (`thiscall(ecx = camera; dt)`, `ret 4`; the binoculars class's `+0x4C`). With the followed object
    /// at distance `d` from the eye: the record params `params` (`+0x5EC..+0x5FC`, as
    /// [`crate::projection::water_blend`] takes them) become `0, d − d/2, d/2 + d, 4·(d/2) + (d/2 + d)` and
    /// `(zoom − min)·0.4 / (max − min) + 0.6`, and a zoom above 1e-4 sets the field of view to the record's starting one
    /// (`[0xBEAE2C]`) over the zoom. Then, followed object or not: the near rectangle grows (`0x7106B0`), the near plane
    /// is [`binoculars_near`] of [`forward_clearance`], and the water timers run (`0x714B80`,
    /// [`CameraCollision::time_water`], with `dt` through the x87 stack).
    pub fn water_slot(
        &mut self,
        params: &mut [f32; 5],
        frame: BinocularsFrame<'_>,
        casts: &mut dyn CameraCasts,
        water: &dyn Fn([f32; 3]) -> (bool, Option<f32>),
        dt: f32,
    ) -> Result<(), String> {
        if let Some(p) = frame.followed {
            let delta = [p[0] - frame.eye.x, p[1] - frame.eye.y, p[2] - frame.eye.z];
            let d = fsqrt53(((delta[2] * delta[2]) + (delta[0] * delta[0])) + (delta[1] * delta[1])) as f32;
            let half = d * HALF;
            let past = half + d;
            let zoom = self.zoom;
            let sharp = (((zoom - self.zoom_min) * FOCUS_ZOOM_SPAN) / (self.zoom_max - self.zoom_min)) + FOCUS_ZOOM_BASE;
            *params = [0.0, d - half, past, (half * FOCUS_REACH) + past, sharp];
            if zoom > ZOOM_MIN_FOR_FOV {
                self.fov = crate::projection::FOV_START / zoom;
            }
        }
        self.collision.grow_near_rectangle(frame.near_corners);
        let clearance = forward_clearance(frame.eye, frame.rotation, self.collision.near_diagonal, self.collision.near_height, casts)?;
        self.near = binoculars_near(clearance);
        self.collision.time_water(frame.eye, water, x87_copy(dt))
    }
}

/// The turret camera's aim, `+0x618` (yaw) and `+0x61C` (pitch), and the angles the gun's two bones hold behind it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TurretAim {
    pub yaw: f32,
    pub pitch: f32,
    /// The yaw bone's turn about its own Y (the original's bone follows the aim yaw, same sign, a little behind).
    pub gun_yaw: f32,
    /// The pitch bone's turn about its own X.
    pub gun_pitch: f32,
}

impl TurretAim {
    /// A gunner takes the gun: yaw 0, pitch [`REST_AIM_PITCH`], the bones at the angles that aim gives.
    pub fn seated() -> TurretAim {
        TurretAim { yaw: 0.0, pitch: REST_AIM_PITCH, gun_yaw: 0.0, gun_pitch: gun_pitch_for(REST_AIM_PITCH) }
    }

    /// The bones follow the aim: each approaches its target by [`GUN_FOLLOW_TIME`], the targets held to the
    /// `Turret` row's limits (`MinYaw`..`MaxYaw`, `MinPitch`..`MaxPitch`, degrees; the original's pitch bone stops at
    /// -0.5231 against the row's -30 degrees = -0.5236).
    pub fn follow(&mut self, turret: &mercs2_formats::camera_turret::Turret, dt: f32) {
        let k = 1.0 - (-dt / GUN_FOLLOW_TIME).exp();
        let yaw = self.yaw.clamp(turret.min_yaw.to_radians(), turret.max_yaw.to_radians());
        let pitch = gun_pitch_for(self.pitch).clamp(turret.min_pitch.to_radians(), turret.max_pitch.to_radians());
        self.gun_yaw += (yaw - self.gun_yaw) * k;
        self.gun_pitch += (pitch - self.gun_pitch) * k;
    }

    /// `FUN_00723140`: `+0x618 += YawSpeed * yaw_in * dt`, `+0x61C += PitchSpeed * pitch_in * dt`, then each
    /// held to its row's limits (`FUN_00723750`, `0x723140` lines 92-113). `yaw_in` and `pitch_in` are
    /// `+0x648` and `+0x630`: STAND-IN, the look records as they come (stick right / up positive, the mouse x
    /// 0.25 held to +-1) with the sign the capture shows (`vehicles/gunner_turn`: LookRight holds the yaw at
    /// -0.75, LookUp takes the pitch down to its minimum); the exe's response curve (`FUN_0070D4C0` with the
    /// row's inertias, `FUN_007239C0`'s aim assist) is not ported. The pitch limits sit [`PITCH_CLAMP_OFFSET`]
    /// off the row's (the clamp's offset is the turret direction's asin, `FUN_00401630`, not read); the yaw's is 0.
    pub fn step(&mut self, gun: &crate::vehicle::GunMount, yaw_in: f32, pitch_in: f32, dt: f32) {
        let c = &gun.camera;
        self.yaw = (self.yaw - c.yaw_speed * yaw_in * dt).clamp(c.yaw_min, c.yaw_max);
        self.pitch = (self.pitch - c.pitch_speed * pitch_in * dt).clamp(c.pitch_min + PITCH_CLAMP_OFFSET, c.pitch_max + PITCH_CLAMP_OFFSET);
    }
}

/// `FUN_00723690` (`xmm0` = `a`; stack `lo`, `hi`, `center`; `esi` and `edi` point at the two flag bytes; `ret 0xC`): where the angle
/// `a` lies against the window from `lo` to `hi`, the turret camera's limits (`0x723750`). `d` is `a − center` wrapped by `0x407840`
/// ([`wrap`], with the runtime's 1/(2π) `inv_tau`, `[0x17D40B8]`) and `w = hi − lo`; a negative `w` gets 2π (`[0xDFBF88]`) added.
/// A `w` still negative or over 2π gives `(false, false)`. Otherwise the first flag is `lo > d − 1e-4` (`[0xB977F8]`) and the second
/// `d + 1e-4 > w + lo`, a NaN making either false.
pub fn window_flags(a: f32, lo: f32, hi: f32, center: f32, inv_tau: f32) -> (bool, bool) {
    let d = wrap(a - center, inv_tau);
    let mut w = hi - lo;
    if w < 0.0 {
        w += TAU;
        if 0.0 > w {
            return (false, false);
        }
    }
    if w > TAU {
        return (false, false);
    }
    (lo > d - NEAR_SIZE_RESET, d + NEAR_SIZE_RESET > w + lo)
}

/// One pose record of the base camera, the 0x20 bytes `FUN_00665AF0` copies out of a transform and `FUN_0070FD40` keeps
/// twice (`+0x24` the frame's, `+0x44` the previous): the position (`+0x00..+0x08`), a counter (`+0x0C`) and the
/// rotation as a quaternion `(x, y, z, w)` (`+0x10..+0x1C`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraState {
    pub position: [f32; 3],
    pub stamp: u32,
    pub rotation: [f32; 4],
}

/// The base camera's velocities, `+0x64..+0x78`: the per-second turn of the three angles `FUN_0070FDF0` takes from
/// the rotation (`+0x64` the first asin angle, `+0x68` the atan2 angle, `+0x6C` the second asin angle) and the
/// position's velocity (`+0x70`, `+0x74`, `+0x78`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CameraVelocity {
    pub turn: [f32; 3],
    pub linear: [f32; 3],
}

/// `FUN_00401740` (`fld dword; fsqrt` at 53 bits): the root of a float as a double. A NaN keeps its payload (`fld`
/// quiets it), a negative number gives the indefinite NaN.
fn fsqrt53(s: f32) -> f64 {
    if s.is_nan() {
        return f64::from(s);
    }
    if s < 0.0 {
        return f64::from_bits(0xFFF8_0000_0000_0000);
    }
    f64::from(s).sqrt()
}

/// `2 / (((x² + y²) + z²) + w²)` of a quaternion (`[0xB92874]` = 2): the factor every angle of `FUN_0070FDF0` scales by.
fn quat_scale(q: [f32; 4]) -> f32 {
    let [x, y, z, w] = q;
    2.0 / ((((x * x) + (y * y)) + (z * z)) + (w * w))
}

/// asin of `component / |(f, g, h)|` where `length = (st0) FUN_00401740(sum)` was stored as a float and the quotient
/// taken by its reciprocal (`0x70FF22`..`0x70FF42`): a length of exactly 0 gives asin 0. MSVCR80's `__libm_sse2_asin`
/// ([`mercs2_core::math::libm_sse2_asin`]) on the double, stored as a float.
fn asin_over_length(component: f32, sum: f32) -> f32 {
    let length = fsqrt53(sum);
    let ratio = if length == 0.0 { 0.0 } else { component * (1.0 / (length as f32)) };
    mercs2_core::math::libm_sse2_asin(f64::from(ratio)) as f32
}

/// The first asin angle of a rotation (`0x70FE73`..`0x70FF42` for the frame's, `0x70FF5E`..`0x710007` for the
/// previous): `g / sqrt(f² + g² + h²)` of the rotation's matrix entries, the sum taken `(f² + g²) + h²` for the frame's
/// rotation and `(g² + h²) + f²` for the previous.
fn pitch_angle(q: [f32; 4], frame: bool) -> f32 {
    let [x, y, z, w] = q;
    let k = quat_scale(q);
    let (zk, wk) = (z * k, w * k);
    let g = (y * zk) - (x * wk);
    let f = ((z * zk) + (w * wk)) - 1.0;
    let h = (x * zk) + (y * wk);
    let sum = if frame { ((f * f) + (g * g)) + (h * h) } else { ((g * g) + (h * h)) + (f * f) };
    asin_over_length(g, sum)
}

/// The atan2 angle of a rotation (`0x7100A6`..`0x710146` for the frame's, `0x71014B`..`0x7101F7` for the previous): the
/// angle `atan2(−0 − h, f)` of the rotation's matrix entries, 0 when both are exactly zero (`ucomiss`, a NaN is not).
/// The result is the angle as a float, MSVCR80's `__libm_sse2_atan2` on the doubles
/// ([`mercs2_core::math::libm_sse2_atan2`]).
fn yaw_angle(q: [f32; 4]) -> f32 {
    let [x, y, z, w] = q;
    let k = quat_scale(q);
    let (zk, wk) = (z * k, w * k);
    let a = ((z * zk) + (w * wk)) - 1.0;
    let h = (x * zk) + (y * wk);
    let u = mercs2_core::d3dx::neg_zero_minus(h);
    if a != 0.0 || u != 0.0 {
        mercs2_core::math::libm_sse2_atan2(f64::from(u), f64::from(a)) as f32
    } else {
        0.0
    }
}

/// The second asin angle of a rotation (`0x71023A`..`0x71032F` / `0x710334`..`0x710437`, the same for both): `r / sqrt(p²
/// + q² + r²)` of the rotation's matrix entries.
fn roll_angle(q: [f32; 4]) -> f32 {
    let [x, y, z, w] = q;
    let k = quat_scale(q);
    let kw = k * w;
    let p = (((k * x) * x) + (kw * w)) - 1.0;
    let q1 = ((k * z) * x) - (kw * y);
    let r = ((k * y) * x) + (kw * z);
    asin_over_length(r, ((p * p) + (q1 * q1)) + (r * r))
}

/// `(d − ⌊(d + π)·inv_tau⌋·2π) · inv_dt` of an angle difference, as the x87 does it after `0x407840`'s floor (a double):
/// the wrapped difference stays a double (`fmul`, `fsubr` at 53 bits) until the product with `inv_dt` is stored as a float.
fn turn_per_second(d: f32, inv_tau: f32, inv_dt: f32) -> f32 {
    let floor = mercs2_core::math::floor(f64::from((d + PI) * inv_tau));
    ((f64::from(d) - floor * f64::from(TAU)) * f64::from(inv_dt)) as f32
}

/// `FUN_0070FDF0` (`esi` = the frame's pose, `edi` = the previous pose, `xmm4` = `dt`, `[esp+4]` = the camera; `ret 4`):
/// the base camera's velocities from the pose it had and has. Nothing is written for a `dt` of exactly 0. Else
/// `linear` is the position's difference over `dt` (times `1 / dt`) and `turn` the three angles' differences
/// ([`pitch_angle`], [`yaw_angle`] as `(−0 − new) − (−0 − old)`, [`roll_angle`]) wrapped to ±π ([`turn_per_second`], with
/// the runtime's `1/(2π)`, `[0x17D40B8]`) times `1 / dt`.
pub fn camera_velocity(velocity: &mut CameraVelocity, frame: &CameraState, previous: &CameraState, dt: f32, inv_tau: f32) {
    if dt == 0.0 {
        return;
    }
    let (fp, pp) = (frame.position, previous.position);
    let (dx, dy, dz) = (fp[0] - pp[0], fp[1] - pp[1], fp[2] - pp[2]);
    let inv = 1.0 / dt;
    velocity.linear = [dx * inv, dy * inv, dz * inv];
    let pitch_new = pitch_angle(frame.rotation, true);
    let pitch_old = pitch_angle(previous.rotation, false);
    velocity.turn[0] = turn_per_second(pitch_new - pitch_old, inv_tau, inv);
    let yaw_new = yaw_angle(frame.rotation);
    let yaw_old = yaw_angle(previous.rotation);
    let (neg_new, neg_old) = (mercs2_core::d3dx::neg_zero_minus(yaw_new), mercs2_core::d3dx::neg_zero_minus(yaw_old));
    velocity.turn[1] = turn_per_second(neg_new - neg_old, inv_tau, inv);
    let roll_new = roll_angle(frame.rotation);
    let roll_old = roll_angle(previous.rotation);
    velocity.turn[2] = turn_per_second(roll_new - roll_old, inv_tau, inv);
}

/// The base camera object as `FUN_0070FD40` reads and writes it: the frame's pose `+0x24` and the previous pose `+0x44`
/// (the pose the camera's shake and glide work on and the views are built from), the velocities `+0x64..+0x78` and the byte
/// `+0x4FC` that keeps the collision slot called.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BaseCamera {
    pub frame: CameraState,
    pub previous: CameraState,
    pub velocity: CameraVelocity,
    pub collides: bool,
}

/// The class virtuals and the shake pass the base update tail `FUN_0070FD40` calls, each with `dt`.
pub trait BaseCameraCalls {
    /// Vtable `+0x3C`, the collision (`FUN_00713A40`), called only while [`BaseCamera::collides`].
    fn collision(&mut self, camera: &mut BaseCamera, dt: f32);
    /// Vtable `+0x4C`, the water timers (`FUN_00714B80`).
    fn water(&mut self, camera: &mut BaseCamera, dt: f32);
    /// Vtable `+0x48`, the glide (`FUN_00714470`), after the pose is kept in `previous`.
    fn glide(&mut self, camera: &mut BaseCamera, dt: f32);
    /// `FUN_0070C250(shake = camera + 0x80, dt, record = camera + 0x44)`, last.
    fn shake(&mut self, camera: &mut BaseCamera, dt: f32);
}

/// An x87 `fld` / `fstp` of a float: a signalling NaN comes back quiet, anything else unchanged.
fn x87_copy(f: f32) -> f32 {
    if f.is_nan() {
        f32::from_bits(f.to_bits() | 0x0040_0000)
    } else {
        f
    }
}

/// `FUN_0070FD40` (`thiscall(ecx = camera; dt)`, `ret 4`; the tail of every camera class's update): the collision slot
/// while `+0x4FC` is set, the water slot, [`camera_velocity`] on the frame's and the previous pose, the frame's pose
/// kept in the previous (`+0x00..+0x08` through the x87 stack, `+0x10..+0x1F` as quadwords; the counter `+0x0C` becomes
/// `max(previous, frame) + 1`), then the glide slot and the shake pass. Each call but the velocity takes `dt` through
/// the x87 stack (a signalling NaN quieted). `inv_tau` is the runtime's 1/(2π), `[0x17D40B8]`.
pub fn base_camera_tail(camera: &mut BaseCamera, dt: f32, inv_tau: f32, calls: &mut dyn BaseCameraCalls) {
    let slot_dt = x87_copy(dt);
    if camera.collides {
        calls.collision(camera, slot_dt);
    }
    calls.water(camera, slot_dt);
    let (frame, previous) = (camera.frame, camera.previous);
    camera_velocity(&mut camera.velocity, &frame, &previous, dt, inv_tau);
    let counter = previous.stamp.max(frame.stamp).wrapping_add(1);
    camera.previous = CameraState { position: frame.position.map(x87_copy), stamp: counter, rotation: frame.rotation };
    calls.glide(camera, slot_dt);
    calls.shake(camera, slot_dt);
}

/// `FUN_00710490` (`thiscall(ecx = camera; out)`, `ret 4`; the slot every camera class's vtable holds at the same place,
/// `0xBCE3B4`, `0xBD20A4`, ...): the point the camera's previous pose `previous` (`+0x44`: position, `+0x54`: quaternion)
/// aims at on the followed object, whose transform `FUN_00665AF0` (`followed`, the position of its record; `None` when
/// the lookup fails) gives. The result starts as the camera's own position. With a followed position it is that position when
/// the length of the quaternion's first two matrix entries `(a, b)` is not above 0 (a NaN too), else the camera's position plus
/// the quaternion's third matrix column `(x3, y3, z3)` times the ratio of the horizontal distance from the camera to the
/// followed position (`FUN_00401740`, x87, `fdiv` by the length stored as a float) to that length, the ratio stored as a float.
pub fn followed_anchor(previous: &CameraState, followed: Option<[f32; 3]>) -> [f32; 3] {
    let mut out = previous.position;
    let Some(p) = followed else { return out };
    let [x, y, z, w] = previous.rotation;
    let k = 2.0 / ((((y * y) + (z * z)) + (w * w)) + (x * x));
    let (zk, wk) = (z * k, w * k);
    let a = ((z * zk) + (w * wk)) - 1.0;
    let b = (x * zk) + (y * wk);
    let length = fsqrt53((b * b) + (a * a));
    if length.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        return p;
    }
    let (dz, dx) = (p[2] - out[2], p[0] - out[0]);
    let horizontal = fsqrt53((dz * dz) + (dx * dx));
    let ratio = (horizontal / f64::from(length as f32)) as f32;
    let k = 2.0 / ((((x * x) + (y * y)) + (z * z)) + (w * w));
    let (wk, zk) = (w * k, z * k);
    let z3 = ((z * zk) + (w * wk)) - 1.0;
    let y3 = (y * zk) - (x * wk);
    let x3 = (x * zk) + (y * wk);
    out[0] += x3 * ratio;
    out[1] += y3 * ratio;
    out[2] += z3 * ratio;
    out
}

/// The turret camera's place and look (class 9, `FUN_00723140` with `FUN_00723840`): the base look runs
/// from `CameraOffset` to `FocusOffset` (`d`, its length `L`); the camera looks `aim_pitch - asin(d.y / L)`
/// down (`0x723413`: the aim pitch plus `-asin(d.y / L)`, which the base returns with `[0xDFDB5C]` = -1),
/// and sits `L` behind the focus (`0x7234ae`..`0x72356a`: the focus point minus the look's forward times
/// `L`). `pivot_local` is the pitch node in the entity's model, `yaw` the aim's `+0x618`.
pub fn turret_camera_pose(gun: &crate::vehicle::GunMount, pivot_local: Vec3, entity_pos: Vec3, entity_rot: mercs2_core::glam::Quat, yaw: f32, aim_pitch: f32) -> (Vec3, Vec3) {
    use mercs2_core::glam::Quat;
    let pivot = entity_pos + entity_rot * pivot_local;
    let aim = entity_rot * Quat::from_rotation_y(yaw);
    let c = Vec3::from(gun.camera.camera_offset);
    let f = Vec3::from(gun.camera.focus_offset);
    let d = f - c;
    let length = d.length();
    let base_pitch = if length > 0.0 { -(d.y / length).asin() } else { 0.0 };
    let pitch = aim_pitch + base_pitch;
    let forward = aim * Vec3::new(0.0, -pitch.sin(), pitch.cos());
    // The focus is `FocusOffset` from the pivot, turned by the yaw; the camera sits `L` back along the look from it
    // (`0x723140` lines 120-136: the focus less the look's forward times `L`). PROVEN against the capture
    // `vehicles/gunner_turn`: the eye's height falls 0.96 m between the aim pitch 0.3966 and -0.1618, L times the
    // change of the look's y.
    let eye = pivot + aim * f - forward * length;
    (eye, forward)
}

/// A dev / debug **free-fly** camera: eye position + yaw/pitch, driven by mouse-look + WASDQE fly
/// movement. This is the engine's fly-cam mechanism (the yaw/pitch trig, the pitch clamp, the movement
/// integration + view matrix); the game keeps only the input mapping. Yaw `0` looks toward `+Z`; pitch
/// is clamped to ±[`PITCH_LIMIT`](Self::PITCH_LIMIT). Relocated from the inline `update` math in
/// `mercs2_game::world`.
#[derive(Clone, Copy, Debug)]
pub struct FreeCamera {
    pub pos: Vec3,
    pub yaw: f32,
    pub pitch: f32,
}

impl FreeCamera {
    /// Pitch clamp (radians) — the fly-cam can look nearly straight up/down but not past it.
    pub const PITCH_LIMIT: f32 = 1.5;

    pub fn new(pos: Vec3, yaw: f32, pitch: f32) -> FreeCamera {
        FreeCamera { pos, yaw, pitch }
    }

    /// Apply a mouse-look delta (already scaled to radians by the caller's sensitivity/invert-Y):
    /// turn right by `dyaw`, pitch −= `dpitch` (clamped). Matches the mouse-look convention where a
    /// downward mouse move lowers the pitch.
    pub fn apply_mouse(&mut self, dyaw: f32, dpitch: f32) {
        self.yaw = turn_right(self.yaw, dyaw);
        self.pitch = (self.pitch - dpitch).clamp(-Self::PITCH_LIMIT, Self::PITCH_LIMIT);
    }

    /// Add a look delta from keys / gamepad (turn right by `dyaw`, pitch += `dpitch`), clamping pitch
    /// once at the end — equivalent to the game's per-key adjust followed by a single clamp.
    pub fn add_look(&mut self, dyaw: f32, dpitch: f32) {
        self.yaw = turn_right(self.yaw, dyaw);
        self.pitch = (self.pitch + dpitch).clamp(-Self::PITCH_LIMIT, Self::PITCH_LIMIT);
    }

    /// The forward unit vector for the current yaw/pitch (LH; yaw `0` → `+Z`).
    pub fn forward(&self) -> Vec3 {
        Vec3::new(
            self.pitch.cos() * self.yaw.sin(),
            self.pitch.sin(),
            self.pitch.cos() * self.yaw.cos(),
        )
        .normalize()
    }

    /// Integrate a movement request `mv` (already composed in world space from forward/right/up) at
    /// `speed` m/s over `dt`, clamped to unit length so diagonals don't move faster.
    pub fn translate(&mut self, mv: Vec3, speed: f32, dt: f32) {
        if mv.length_squared() > 1e-6 {
            self.pos += mv.clamp_length_max(1.0) * speed * dt;
        }
    }

    /// The view matrix looking along `forward()` from `pos`.
    pub fn view(&self) -> Mat4 {
        Mat4::look_to_lh(self.pos, self.forward(), Vec3::Y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ext_turret_row() -> mercs2_formats::camera_turret::Turret {
        mercs2_formats::camera_turret::Turret {
            name: 0, bone_yaw: 0, min_yaw: -50.0, max_yaw: 50.0, max_yaw_speed: 1000.0, max_yaw_accel: 10000.0,
            bone_pitch: 0, min_pitch: -30.0, max_pitch: 30.0, max_pitch_speed: 1000.0, max_pitch_accel: 10000.0,
        }
    }

    /// The gun's pitch bone settles at the original's measured angles for the aim's rest, both limits, and held to the row.
    #[test]
    fn the_gun_pitch_bone_settles_at_the_measured_angles() {
        let row = ext_turret_row();
        for (aim, bone) in [(REST_AIM_PITCH, 0.0107), (0.7882, 0.3513), (-0.1618, -std::f32::consts::FRAC_PI_6), (0.1590, -0.2209)] {
            let mut a = TurretAim { pitch: aim, ..TurretAim::seated() };
            for _ in 0..600 {
                a.follow(&row, 1.0 / 60.0);
            }
            assert!((a.gun_pitch - bone).abs() < 2e-3, "aim {aim}: bone {} want {bone}", a.gun_pitch);
        }
    }

    /// The yaw bone follows the aim yaw with its sign, a little behind.
    #[test]
    fn the_gun_yaw_bone_follows_the_aim_yaw() {
        let row = ext_turret_row();
        let mut a = TurretAim { yaw: -0.75, ..TurretAim::seated() };
        a.follow(&row, 1.0 / 60.0);
        assert!(a.gun_yaw < 0.0 && a.gun_yaw > -0.75);
        for _ in 0..600 {
            a.follow(&row, 1.0 / 60.0);
        }
        assert!((a.gun_yaw + 0.75).abs() < 1e-3);
    }

    /// Extract the eye position back out of a look-to-lh view matrix (inverse translation).
    fn eye_of(view: Mat4) -> Vec3 {
        view.inverse().transform_point3(Vec3::ZERO)
    }

    /// With no collision the eye sits behind (−Z, since yaw=0 looks +Z) and above the player — the
    /// over-the-shoulder framing from the on-foot preset.
    #[test]
    fn eye_sits_behind_and_above() {
        let pose = preset_pose(&CameraPreset::ON_FOOT, Vec3::ZERO, 0.0, 0.0);
        let eye = eye_of(Mat4::look_to_lh(pose.eye, pose.forward, Vec3::Y));
        assert!(eye.z < 0.0, "eye should be behind a +Z-facing player, z = {}", eye.z);
        assert!(eye.y > 0.0, "eye should be raised toward the focus height, y = {}", eye.y);
    }

    /// The on-foot preset carries the RE-sourced PMC values (blend from the schema default) — a guard
    /// so a future edit can't silently swap in invented numbers.
    #[test]
    fn on_foot_preset_is_re_sourced() {
        let p = CameraPreset::ON_FOOT;
        assert_eq!(p.blend_time, 0.5, "HumanCameraModifier DAT_00bbb99c");
        assert!((p.pitch_offset + 0.1309).abs() < 1e-3, "−7.5° live rest pitch");
    }

    /// A point on the right of the screen moves towards the centre when the camera turns right, through
    /// both of the camera's look inputs, under the render's own mirror.
    #[test]
    fn a_right_turn_goes_to_the_right_of_the_screen() {
        let proj = Mat4::perspective_lh(45f32.to_radians(), 1.0, 0.5, 1000.0);
        let screen_x = |cam: &FreeCamera, at: Vec3| {
            let clip = clip_mirror() * proj * cam.view() * at.extend(1.0);
            clip.x / clip.w
        };
        let start = FreeCamera::new(Vec3::ZERO, 0.4, 0.0);
        let target = start.forward() * 10.0 + screen_right(start.forward()) * 2.0;
        let before = screen_x(&start, target);
        assert!(before > 0.0, "screen_right is on the right of the screen: {before}");

        let mut mouse = start;
        mouse.apply_mouse(0.05, 0.0);
        assert!(screen_x(&mouse, target) < before, "mouse: {} from {before}", screen_x(&mouse, target));
        let mut keys = start;
        keys.add_look(0.05, 0.0);
        assert!(screen_x(&keys, target) < before, "keys: {} from {before}", screen_x(&keys, target));
    }

    /// Nothing ridden → on foot; a `Tank`-class ridden object selects the tank mode.
    #[test]
    fn mode_selection_by_ridden_class() {
        assert_eq!(CameraMode::for_ridden(None), CameraMode::OnFoot);
        assert_eq!(CameraMode::for_ridden(Some("CameraTank")), CameraMode::Tank);
        assert_eq!(CameraMode::for_ridden(Some("some_apc")), CameraMode::Car);
    }

    /// A fixed wall across z = −1 (a terrain owner's), for the collision's world rays.
    struct Wall;

    impl CameraCasts for Wall {
        fn world(&mut self, _aabb: (Vec3, Vec3), from: Vec3, to: Vec3) -> Result<Option<CameraRayHit>, String> {
            let t = (-1.0 - from.z) / (to.z - from.z);
            Ok((0.0..=1.0).contains(&t).then(|| CameraRayHit { point: from + (to - from) * t, link: Some(RayLink { mass: Some(0.0), owner_kind: Some(KIND_NOT_CACHED) }) }))
        }
        fn followed(&mut self, _from: Vec3, _to: Vec3) -> Result<Option<f32>, String> {
            Ok(None)
        }
    }

    /// A wall between the focus and the class's eye pulls the eye in over frames to the wall itself (the
    /// cast keeps no radius and no minimum boom), never past the focus; the wall, a terrain owner's, is not
    /// remembered.
    #[test]
    fn the_collision_pulls_the_eye_to_a_wall() {
        let pose = preset_pose(&CameraPreset::ON_FOOT, Vec3::ZERO, 0.0, 0.0);
        let free_dist = (pose.eye - pose.focus).length();
        let rotation = view_rotation(&Mat4::look_to_lh(pose.eye, pose.forward, Vec3::Y));
        let mut state = CameraCollision::default();
        let mut eye = pose.eye;
        for _ in 0..240 {
            eye = state.collide(pose.eye, pose.focus, rotation, None, &mut Wall, 1.0 / 60.0).expect("casts").eye;
        }
        let hit_dist = (eye - pose.focus).length();
        assert!(hit_dist < free_dist, "the eye must pull in against the wall: {hit_dist} vs free {free_dist}");
        assert!((eye.z + 1.0).abs() < 1e-4, "the eye comes to the wall: {eye:?}");
        assert!(!state.occluder.cached, "a terrain owner's hit is not remembered");
    }

    /// `FUN_008DF470`: a fixed body (inverse mass 0) has mass 0, else the reciprocal.
    #[test]
    fn the_mass_of_a_fixed_body_is_zero() {
        assert_eq!(body_mass(0.0), 0.0);
        assert_eq!(body_mass(-0.0), 0.0);
        assert_eq!(body_mass(0.25), 4.0);
        assert!(body_mass(f32::NAN).is_nan());
    }

    /// `FUN_007106B0` keeps the larger of each size, and takes a NaN.
    #[test]
    fn the_near_rectangle_only_grows() {
        let mut s = CameraCollision::default();
        assert_eq!((s.near_diagonal, s.near_height), (NEAR_SIZE_RESET, NEAR_SIZE_RESET));
        s.grow_near_rectangle(&[[0.0, 0.0, 0.0], [0.0, 4.0, 0.0], [3.0, 4.0, 0.0], [3.0, 0.0, 0.0]]);
        assert_eq!((s.near_diagonal, s.near_height), (5.0, 4.0));
        s.grow_near_rectangle(&[[0.0, 0.0, 0.0], [0.0, 0.2, 0.0], [0.3, 0.2, 0.0], [0.3, 0.0, 0.0]]);
        assert_eq!((s.near_diagonal, s.near_height), (5.0, 4.0));
        s.grow_near_rectangle(&[[f32::NAN, 0.0, 0.0], [0.0, 0.2, 0.0], [0.3, 0.2, 0.0], [0.3, 0.0, 0.0]]);
        assert!(s.near_diagonal.is_nan() && s.near_height.is_nan());
    }
}
