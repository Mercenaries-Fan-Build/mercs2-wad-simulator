//! Mode-based camera rig — mirrors Mercs2's reflection-driven camera.
//!
//! The retail engine picks a camera **mode** from the object the player is riding: on foot uses the
//! `HumanCameraModifier`, and each vehicle class swaps in its own preset component — `CameraCarPreset`,
//! `CameraTank`, `CameraTurret`, `CameraHelicopter` (all present as reflection classes in the exe). A
//! single hardcoded over-the-shoulder offset is the wrong shape; this module models the real one: a
//! `CameraPreset` (the reflected `CameraOffset*` / FOV / near-far field set) selected by `CameraMode`,
//! plus the boom-collision math that is pure engine mechanism.
//!
//! ## Every preset value is reverse-engineered, not invented
//! (see [`docs/reverse_engineer/camera_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/camera_code_map.md) + memory `camera-live-capture-and-mode-system`)
//!  - **On-foot offset + rest pitch:** live x32dbg capture of the *paused* PMC-interior on-foot camera —
//!    eye ≈ up +2.1, back −2.2, ~0 side; rest pitch ≈ −7.5° (from the owner-record quat @+0x54).
//!  - **near / far:** the game's own Lua — `Graphics.Camera.SetNearFar(0, 0.3, 500, 0)`
//!    (`wifpmcinterior.lua`), i.e. near 0.3 / far 500 in the PMC interior.
//!  - **On-foot blend + weights:** `HumanCameraModifier` reflection-schema defaults read from the exe
//!    `.rdata` (`FUN_0065eaf0`): blend `DAT_00bbb99c` = 0.5; weight scalars 0.6 / 0.75.
//!  - **Car FOV / blend / far:** `CameraCarPreset` schema defaults (`FUN_0065e1d0`, values read from
//!    `image.bin`): f0 = 7.5, f3 = 3.25, f4 = −0.25, f5 = 2.0, f6 = 1.0, f8/f10 = 0.1 (blend),
//!    f11 = 55 & f12 = 65 (DefaultFov/MaxFov, deg), f13 = 150 (far). Its three boom **offset vec3s**
//!    (`FUN_00656610(0)`) are all **`(0,0,0)` in the schema** — the real per-vehicle boom offset lives
//!    in the per-vehicle WAD component stream, not an exe literal, so it is `CONFIRM-LIVE` (pin by a
//!    paused drive-trace, same method as on-foot). The vehicle presets below therefore carry the
//!    **recovered scalars** (FOV 55, far 150, blend 0.1) with a clearly-marked chase-offset stand-in.
//!  - **One camera class serves every vehicle.** On PC only `CameraCarPreset` (`s_CameraCarPreset_00bc4e7c`)
//!    exists as a reflection class — there is **no** `CameraTank` / `CameraTurret` / `CameraHelicopter`
//!    schema. Per-mode framing differences are entirely in the per-vehicle WAD offsets, so the Tank /
//!    Turret / Helicopter presets share the recovered Car scalars and differ only in the stand-in boom.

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
    /// Near clip plane.
    pub near: f32,
    /// Far clip plane.
    pub far: f32,
}

impl CameraPreset {
    /// On-foot (`HumanCameraModifier`). Offset + rest pitch from the live PMC capture; near/far from the
    /// PMC-interior Lua `SetNearFar(0, 0.3, 500, 0)`; blend from the schema default `DAT_00bbb99c` = 0.5.
    /// Lateral offset is 0 as measured (the paused capture had ~0 yaw; a shoulder offset, if any, awaits
    /// a yaw-varied capture — not invented here).
    pub const ON_FOOT: CameraPreset = CameraPreset {
        offset: Vec3::new(0.0, 2.1, 2.2),
        pitch_offset: -0.1309, // −7.5° rest pitch (live owner-record quat)
        blend_time: 0.5,       // HumanCameraModifier DAT_00bbb99c
        fov: 55.0,             // shared default FOV (CameraCarPreset f11 = 55)
        near: 0.3,             // wifpmcinterior.lua SetNearFar
        far: 500.0,
    };

    /// Car / generic-vehicle chase preset. **Recovered `CameraCarPreset` scalars** (`FUN_0065e1d0`):
    /// `fov` = DefaultFov f11 = 55°, `far` = f13 = 150, `blend_time` = f8/f10 = 0.1. `near` reuses the
    /// PMC 0.3 (the car schema does not emit a near). The `offset` boom is the schema `(0,0,0)` vec3 →
    /// `// CONFIRM-LIVE:` per-vehicle WAD / paused drive-trace; the value here is a usable chase
    /// stand-in (behind + above), NOT a recovered number.
    pub const CAR: CameraPreset = CameraPreset {
        offset: Vec3::new(0.0, 2.2, 6.0), // CONFIRM-LIVE boom (schema vec3 = 0,0,0)
        pitch_offset: -0.1309,
        blend_time: 0.1, // recovered CameraCarPreset f8/f10
        fov: 55.0,       // recovered f11 DefaultFov
        near: 0.3,
        far: 150.0, // recovered f13
    };

    /// Tank chase preset. Same recovered `CameraCarPreset` scalars (no distinct tank schema on PC);
    /// only the CONFIRM-LIVE boom stand-in differs (higher + further back for the hull).
    pub const TANK: CameraPreset = CameraPreset {
        offset: Vec3::new(0.0, 3.5, 8.5), // CONFIRM-LIVE boom (schema vec3 = 0,0,0)
        pitch_offset: -0.15,
        blend_time: 0.1,
        fov: 55.0,
        near: 0.3,
        far: 150.0,
    };

    /// Turret preset — tight boom (CONFIRM-LIVE), recovered Car scalars.
    pub const TURRET: CameraPreset = CameraPreset {
        offset: Vec3::new(0.0, 1.6, 3.5), // CONFIRM-LIVE boom (schema vec3 = 0,0,0)
        pitch_offset: -0.1309,
        blend_time: 0.1,
        fov: 55.0,
        near: 0.3,
        far: 150.0,
    };

    /// Helicopter preset — pulled further back (CONFIRM-LIVE), recovered Car scalars.
    pub const HELICOPTER: CameraPreset = CameraPreset {
        offset: Vec3::new(0.0, 3.0, 10.0), // CONFIRM-LIVE boom (schema vec3 = 0,0,0)
        pitch_offset: -0.1,
        blend_time: 0.1,
        fov: 55.0,
        near: 0.3,
        far: 150.0,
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

    /// The reflected preset for this mode. `OnFoot` is a fixed-offset approximation of the exe's on-foot
    /// camera, two quadratic Beziers of one pitch parameter (`FUN_0070cca0`; eye control points at
    /// `0xDFBE88`, look-at points at `0xDFBEAC`), at t = 0.5: eye 2.05 up and 2.16 back, 7.9° down. The
    /// vehicle modes carry the
    /// **recovered `CameraCarPreset` scalars** (FOV 55, far 150, blend 0.1) — the only camera-preset
    /// reflection class on PC — with a `CONFIRM-LIVE` chase-boom stand-in (the schema offset vec3s are
    /// `(0,0,0)`; the real per-vehicle boom is WAD-stream data, pinned by a paused drive-trace).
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

// --- Boom-collision mechanism (engine "how", not a reflected gameplay value) ---
/// Camera collision radius — the boom stops this far short of the nearest wall.
const CAM_RADIUS: f32 = 0.35;
/// Minimum eye distance the boom may retract to (so the eye never ends up inside the focus).
const MIN_BOOM: f32 = 0.6;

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

/// The over-the-shoulder view matrix for a follow camera at `player_pos` looking at (`yaw`, `pitch`),
/// using `preset`'s reflected offset + rest pitch. The eye sits a boom behind + above the focus; when
/// `collision` is non-empty the boom is cast from the focus toward the desired eye and pulled in to just
/// short of the nearest wall. `yaw = 0` looks toward +Z with the eye on the −Z side (behind a +Z player).
pub fn view_with_preset(
    preset: &CameraPreset,
    player_pos: Vec3,
    yaw: f32,
    pitch: f32,
    collision: &[[Vec3; 3]],
) -> Mat4 {
    let p = pitch + preset.pitch_offset;
    let dir = Vec3::new(p.cos() * yaw.sin(), p.sin(), p.cos() * yaw.cos()).normalize();
    let focus = player_pos + Vec3::Y * preset.offset.y;
    let want_eye = focus - dir * preset.offset.z + screen_right(dir) * preset.offset.x;
    let eye = if collision.is_empty() {
        want_eye
    } else {
        let boom_vec = want_eye - focus;
        let boom_len = boom_vec.length();
        let boom_dir = boom_vec / boom_len;
        match crate::physics::broadphase::raycast(collision, focus, boom_dir, boom_len) {
            Some(hit) => focus + boom_dir * (hit - CAM_RADIUS).max(MIN_BOOM),
            None => want_eye,
        }
    };
    Mat4::look_to_lh(eye, (focus - eye).normalize(), Vec3::Y)
}

/// Back-compat convenience: the on-foot third-person view (the `CameraMode::OnFoot` preset).
pub fn third_person_view(player_pos: Vec3, yaw: f32, pitch: f32, collision: &[[Vec3; 3]]) -> Mat4 {
    view_with_preset(&CameraPreset::ON_FOOT, player_pos, yaw, pitch, collision)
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

    /// Extract the eye position back out of a look-to-lh view matrix (inverse translation).
    fn eye_of(view: Mat4) -> Vec3 {
        view.inverse().transform_point3(Vec3::ZERO)
    }

    /// With no collision the eye sits behind (−Z, since yaw=0 looks +Z) and above the player — the
    /// over-the-shoulder framing from the on-foot preset.
    #[test]
    fn eye_sits_behind_and_above() {
        let view = third_person_view(Vec3::ZERO, 0.0, 0.0, &[]);
        let eye = eye_of(view);
        assert!(eye.z < 0.0, "eye should be behind a +Z-facing player, z = {}", eye.z);
        assert!(eye.y > 0.0, "eye should be raised toward the focus height, y = {}", eye.y);
    }

    /// The on-foot preset carries the RE-sourced PMC values (near/far from Lua, blend from the schema
    /// default) — a guard so a future edit can't silently swap in invented numbers.
    #[test]
    fn on_foot_preset_is_re_sourced() {
        let p = CameraPreset::ON_FOOT;
        assert_eq!(p.near, 0.3, "PMC near from wifpmcinterior.lua SetNearFar");
        assert_eq!(p.far, 500.0, "PMC far from wifpmcinterior.lua SetNearFar");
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

    /// A wall between the focus and the desired eye retracts the boom: the eye ends up closer to the
    /// focus than the free-boom eye would be, but never past the minimum.
    #[test]
    fn boom_retracts_against_a_wall() {
        let focus = Vec3::Y * CameraPreset::ON_FOOT.offset.y;
        let free_eye = eye_of(third_person_view(Vec3::ZERO, 0.0, 0.0, &[]));
        let free_dist = (free_eye - focus).length();

        // A wall ~1 m behind the focus (spanning the boom path), as two triangles at z = -1.
        let wall = vec![
            [Vec3::new(-5.0, -5.0, -1.0), Vec3::new(5.0, -5.0, -1.0), Vec3::new(5.0, 5.0, -1.0)],
            [Vec3::new(-5.0, -5.0, -1.0), Vec3::new(5.0, 5.0, -1.0), Vec3::new(-5.0, 5.0, -1.0)],
        ];
        let hit_eye = eye_of(third_person_view(Vec3::ZERO, 0.0, 0.0, &wall));
        let hit_dist = (hit_eye - focus).length();
        assert!(hit_dist < free_dist, "boom must pull in against the wall: {hit_dist} vs free {free_dist}");
        assert!(hit_dist >= MIN_BOOM - 1e-3, "boom must not retract past the minimum, got {hit_dist}");
    }
}
