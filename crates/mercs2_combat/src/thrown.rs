//! The thrown weapon's launch (`0x0069B9A0`, called from the mapper's release at `0x0069DD7C`) and the thrown body's
//! flight, measured on the original (`handoff/parity/ws-grenade4d/`, scenes `weapons/grenade_flight` and
//! `weapons/grenade_aims`, runs `1213_050617` and `1213_050904`).
//!
//! * Speed: smoothstep between `VelocityAt{Lowest,Middle,Highest}` over the aim pitch against `ReticlePitch*`
//!   (`0x69BB53`..`0x69BC3A`), times 1/7 when the owner's `+0` is not 1 (`0x69BC14`..`0x69BC4F`).
//! * Direction: the aim pitch plus `ThrowAngle` (degrees, `0x69BA91`), clamped to a quarter turn, on the horizontal
//!   heading of the aim vector. The exe's divisor `[esp+0xC]` at `0x69BAF8` is never stored in the function (OPEN in
//!   `HANDOVER_GRENADE_2N.md` 1.2): the direction here is the unit vector (heading * cos, sin), which the recording
//!   supports for a flat heading (|v| = 12.92 against the table's 12.97) and is not read from the exe.
//! * Flight, from the recording: gravity 9.0 m/s^2 (least-squares fit of the free flight, 9.006), bounce on the ground
//!   at the centre height 0.089 m with both the normal and the tangential velocity halved (apex 0.74 m after a 6.82 m/s
//!   impact gives 0.50; the horizontal speed 12.33 becomes 6.2), the fuse 3.0 s from the grab (`TriggerOnTimer`).

use glam::Vec3;

/// `WeaponThrown` fields read by `0x69B9A0`: `+0x10..+0x18` ReticlePitch, `+0x1C..+0x24` VelocityAt, `+0x28` ThrowAngle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThrownTable {
    pub reticle_pitch: [f32; 3],
    pub velocity_at: [f32; 3],
    pub throw_angle: f32,
}

impl ThrownTable {
    /// The shipped Grenade row (`HANDOVER_GRENADE_2N.md` 1.6): pitch -45 / 0 / 45, speed 9 / 13 / 16, ThrowAngle 20.
    pub const GRENADE: ThrownTable = ThrownTable { reticle_pitch: [-45.0, 0.0, 45.0], velocity_at: [9.0, 13.0, 16.0], throw_angle: 20.0 };
}

pub const GRAVITY: f32 = 9.0;
pub const RESTITUTION: f32 = 0.5;
pub const TANGENT_KEEP: f32 = 0.5;
pub const REST_HEIGHT: f32 = 0.089;
pub const FUSE: f32 = 3.0;

const RAD_TO_DEG: f32 = 57.295_78;
const DEG_TO_RAD: f32 = 0.017_453_3;

fn smooth(lo: f32, hi: f32, t: f32) -> f32 {
    lo + (hi - lo) * t * t * (3.0 - 2.0 * t)
}

/// `0x69B9A0`: the throw's speed and unit direction for the owner's aim vector `aim`. `owner_kind_one` is `[owner+0] == 1`.
pub fn throw_launch(table: &ThrownTable, aim: Vec3, owner_kind_one: bool) -> (f32, Vec3) {
    let h = (aim.x * aim.x + aim.z * aim.z).sqrt();
    let (a, heading) = if h > 1e-4 {
        let u = aim.normalize();
        (u.y.clamp(-1.0, 1.0).asin(), Vec3::new(aim.x / h, 0.0, aim.z / h))
    } else {
        (0.0, Vec3::ZERO)
    };
    let d = a * RAD_TO_DEG;
    let [r_l, r_m, r_h] = table.reticle_pitch;
    let [v_l, v_m, v_h] = table.velocity_at;
    let (lo, hi, t) = if a <= r_m {
        let t = if r_m - r_l > 1e-4 { ((d - r_l) / (r_m - r_l)).clamp(0.0, 1.0) } else { 1.0 };
        (v_l, v_m, t)
    } else {
        let t = if r_h - r_m > 1e-4 { ((d - r_m) / (r_h - r_m)).clamp(0.0, 1.0) } else { 0.0 };
        (v_m, v_h, t)
    };
    let mut speed = smooth(lo, hi, t);
    if !owner_kind_one {
        speed *= 0.142_857;
    }
    let m = (a + table.throw_angle * DEG_TO_RAD).clamp(-std::f32::consts::FRAC_PI_2, std::f32::consts::FRAC_PI_2);
    (speed, Vec3::new(heading.x * m.cos(), m.sin(), heading.z * m.cos()))
}

/// A thrown grenade in flight.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThrownBody {
    pub pos: Vec3,
    pub vel: Vec3,
    /// Seconds since the grab; the blast is at [`FUSE`].
    pub age: f32,
}

impl ThrownBody {
    /// One step over ground at height `ground_y` (the body's centre rests at `ground_y + REST_HEIGHT`). Returns true
    /// on the step the fuse runs out.
    pub fn step(&mut self, dt: f32, ground_y: f32) -> bool {
        self.vel.y -= GRAVITY * dt;
        self.pos += self.vel * dt;
        let floor = ground_y + REST_HEIGHT;
        if self.pos.y < floor {
            self.pos.y = floor;
            if self.vel.y < 0.0 {
                self.vel.y = -self.vel.y * RESTITUTION;
            }
            self.vel.x *= TANGENT_KEEP;
            self.vel.z *= TANGENT_KEEP;
        }
        let before = self.age;
        self.age += dt;
        before < FUSE && self.age >= FUSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run `1213_050617`: flat aim (hero looks 2.6 degrees down), speed 12.92 against the table's 12.97, climb angle 17.4.
    #[test]
    fn flat_aim_speed_and_angle_match_the_recording() {
        let a = -2.6f32 * DEG_TO_RAD;
        let (speed, dir) = throw_launch(&ThrownTable::GRENADE, Vec3::new(0.0, a.sin(), a.cos()), true);
        assert!((speed - 12.97).abs() < 0.05, "speed {speed}");
        assert!((speed - 12.92).abs() < 0.1, "recorded 12.92");
        assert!((dir.y.atan2(dir.z).to_degrees() - 17.4).abs() < 0.2);
        assert!(dir.x == 0.0 && (dir.length() - 1.0).abs() < 1e-5);
    }

    /// Run `1213_050904`: the aim lowered to about -25 gives speed 9.3 and a descent of 23.6 degrees at the release.
    #[test]
    fn lowered_aim_is_slower_and_throws_down() {
        let a = -43.0f32 * DEG_TO_RAD;
        let (speed, dir) = throw_launch(&ThrownTable::GRENADE, Vec3::new(0.0, a.sin(), a.cos()), true);
        assert!(speed < 9.3 && speed >= 9.0, "speed {speed}");
        assert!(dir.y < 0.0);
    }

    #[test]
    fn a_non_hero_owner_scales_by_a_seventh() {
        let (s1, _) = throw_launch(&ThrownTable::GRENADE, Vec3::Z, true);
        let (s2, _) = throw_launch(&ThrownTable::GRENADE, Vec3::Z, false);
        assert!((s2 - s1 / 7.0).abs() < 1e-3);
    }

    /// Run `1213_050617`: released at (0.566, 1.848, 0.480) with velocity (0, 3.87, 12.33): first ground contact at
    /// t = 3.49 - 2.30 s and z = 15.2; then the horizontal speed halves; the blast 3.0 s after the grab.
    #[test]
    fn flight_matches_the_recording() {
        let a = -2.6f32 * DEG_TO_RAD;
        let (speed, dir) = throw_launch(&ThrownTable::GRENADE, Vec3::new(0.0, a.sin(), a.cos()), true);
        let mut b = ThrownBody { pos: Vec3::new(0.566, 1.848, 0.48), vel: dir * speed, age: 1.19 };
        let dt = 1.0 / 120.0;
        let mut t = 0.0;
        let mut hit = None;
        let mut blast = None;
        while t < 3.0 {
            let was_air = b.pos.y > REST_HEIGHT + 1e-3;
            let fused = b.step(dt, 0.0);
            t += dt;
            if hit.is_none() && was_air && b.pos.y <= REST_HEIGHT + 1e-3 {
                hit = Some((t, b.pos.z, b.vel.z));
            }
            if fused && blast.is_none() {
                blast = Some(t);
            }
        }
        let (th, zh, vz) = hit.unwrap();
        assert!((th - 1.19).abs() < 0.05, "ground at {th} s");
        assert!((zh - 15.2).abs() < 0.4, "ground at z {zh}");
        assert!((vz - 6.2).abs() < 0.3, "vz after {vz}");
        assert!((blast.unwrap() - 1.81).abs() < 0.02, "blast {blast:?}");
    }
}
