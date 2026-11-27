//! The engine's retention smoother `FUN_00714D90` (`0x714D90`–`0x714E3E`) and its vector form
//! `FUN_0070EE10` (`0x70EE10`–`0x70EF10`).
//!
//! Each whole 1/60 s of `dt` moves the value toward the target keeping `k` of the error; what is left
//! of `dt` blends in that share of one more step. A `dt` over 16.67 s jumps to the target, or stays
//! for a `k` over 0.9999; an error under `k·1e-5` snaps to the target. The vector form applies the
//! same rule to each component on its own ([`docs/reverse_engineer/controls/camera/human_camera_findings.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/controls/camera/human_camera_findings.md)
//! of the notes repo, §0).

use glam::Vec3;

/// One sub-step of the smoother (`[0xBCD278]`).
const STEP: f32 = 1.0 / 60.0;

/// `FUN_00714D90(x → target, k, dt)`.
pub fn smooth(x: f32, target: f32, k: f32, dt: f32) -> f32 {
    let eps = k * 1e-5;
    if dt > 16.666_668 {
        return if k > 0.9999 { x } else { target };
    }
    let (mut x, mut dt) = (x, dt);
    while dt > STEP {
        let d = target - x;
        if eps * eps > d * d {
            return target;
        }
        x += d * (1.0 - k);
        dt -= STEP;
    }
    let f = dt * 59.999_996;
    f * (x + (target - x) * (1.0 - k)) + (1.0 - f) * x
}

/// `FUN_0070EE10(x → target, k, dt)`: [`smooth`] on each component.
pub fn smooth_vec3(x: Vec3, target: Vec3, k: f32, dt: f32) -> Vec3 {
    Vec3::new(smooth(x.x, target.x, k, dt), smooth(x.y, target.y, k, dt), smooth(x.z, target.z, k, dt))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One whole step keeps `k` of the error; a half step blends half of the next step in.
    #[test]
    fn a_step_keeps_k_of_the_error() {
        assert!((smooth(0.0, 1.0, 0.75, 1.0 / 60.0) - 0.25).abs() < 1e-6);
        assert!((smooth(0.0, 1.0, 0.75, 2.0 / 60.0) - (1.0 - 0.75 * 0.75)).abs() < 1e-5);
        assert!((smooth(0.0, 1.0, 0.5, 0.5 / 60.0) - 0.25).abs() < 1e-5);
        assert_eq!(smooth(0.3, 1.0, 0.5, 20.0), 1.0);
        assert_eq!(smooth(0.3, 1.0, 0.99999, 20.0), 0.3);
        assert_eq!(smooth_vec3(Vec3::ZERO, Vec3::new(1.0, 2.0, 0.0), 0.0, 2.0 / 60.0), Vec3::new(1.0, 2.0, 0.0));
    }
}
