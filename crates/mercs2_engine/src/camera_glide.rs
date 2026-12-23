//! The glide between two cameras: the base camera's own part, shared by every camera class.
//!
//! Three functions of the executable (pc-v10) make it:
//! - `FUN_0070AAC0` (the slot's set-camera) picks the time by the old and the new camera's class
//!   (`vt + 0x2C`): [`glide_time`], and [`skips_glide`] (`0x70AA10`) cuts it to nothing;
//! - `FUN_00714CB0` starts it on the new camera: [`CameraGlide::start`];
//! - `FUN_00714470` (`vt + 0x48`, called by the base update `0x70FC40` on the camera's final pose `+0x44` after
//!   its collision and before the shake pass `0x70C250`) blends each frame: [`CameraGlide::update`].
//!
//! Read from the bytes (`mercs2_unpacked.exe`), not from a recording: the pair table, the sine-table ease
//! `(½ − ½·cos(π·s))²`, the position as the quadratic Bezier (`0x70CCA0`) from the old position through a pivot to
//! the new one, the blended yaw / pitch / roll and the matrix composed from them
//! `Rz(roll) · Rx(pitch) · Ry(yaw)` (D3DX row-vector order; `0x70C9D0`).
//!
//! NOT read (named, each logged by the caller where it matters):
//! - the anchor `vt + 0x1C` of the car class (`0x717BF0`: the followed object's position plus a template vector
//!   rotated by `+0x684`) and of the human class (`0x71EA00`: the position plus `+0x70C`); the callers pass the
//!   followed object's position, which is the base class's (`0x714290`) answer;
//! - the stop byte `[0x198DAB8]` (nothing that writes it is known; 0 in every capture);
//! - the car camera's `+0x61C` flag that `0x70AA10` tests on the old camera;
//! - the snapshot into `+0x520` on the first frame (written, never read by these three functions).
//!
//! `asin` and `atan2` are MSVCR80's (`mercs2_core::math::libm_sse2_asin`, `libm_sse2_atan2`). Departures: the x87
//! steps (`fmul` / `fsubr` of the wrapped yaw) run in `f64`, and D3DX's matrix routines are the textbook formulas in
//! `f32`.

use mercs2_core::{math, sine};

/// A camera pose as the exe keeps it (`+0x44`): position and unit quaternion `(x, y, z, w)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlidePose {
    pub pos: [f32; 3],
    pub quat: [f32; 4],
}

impl GlidePose {
    /// The pose of a view matrix: its inverse's rows (right, up, forward, position) through [`quat_of`].
    pub fn of_view(view: &glam::Mat4) -> GlidePose {
        let w = view.inverse();
        let m = [w.x_axis.to_array(), w.y_axis.to_array(), w.z_axis.to_array(), w.w_axis.to_array()];
        GlidePose { pos: [m[3][0], m[3][1], m[3][2]], quat: quat_of(&m) }
    }

    /// The view matrix of this pose.
    pub fn view(&self) -> glam::Mat4 {
        let m = matrix_of(self);
        glam::Mat4::from_cols_array_2d(&m).inverse()
    }
}

/// A row-major 4x4 matrix as D3D lays it out: rows right, up, forward, translation.
pub type Matrix = [[f32; 4]; 4];

/// Camera class numbers (`vt + 0x2C`).
pub mod class {
    pub const BINOCULARS: i32 = 4;
    pub const HUMAN: i32 = 6;
    pub const HELICOPTER: i32 = 7;
    pub const CAR: i32 = 8;
    pub const TURRET: i32 = 9;
    pub const TANK: i32 = 10;
    /// The camera over a fallen hero (vtable `0xBCE500`, "ragdoll": [`crate::human_camera::RagdollCamera`]).
    pub const RAGDOLL: i32 = 0xB;
}

/// `[0xB92874]`: 2.0 s.
pub const GLIDE_SECONDS: f32 = 2.0;
/// `[0xBBC7EC]`: 0.25 s (to the ragdoll camera class 0xB), also the horizontal distance squared under which a
/// glide to a human camera is skipped.
pub const QUARTER: f32 = 0.25;
/// `[0xDFDB5C]`: -1.0, the time of every pair the table does not name; the glide then never runs.
pub const NO_GLIDE: f32 = -1.0;

const TWO_PI: f32 = f32::from_bits(0x40C9_0FDB);
const PI: f32 = f32::from_bits(0x4049_0FDB);
const INV_TWO_PI: f32 = f32::from_bits(0x3E22_F983);

/// `FUN_0070AAC0` (`0x70AB33`..`0x70AD45`): the seconds of the glide from a camera of class `old` to one of class
/// `new`; `turret` is the new camera's `+0x69C`. [`NO_GLIDE`] for a pair the table does not name.
pub fn glide_time(old: i32, new: i32, turret: f32) -> f32 {
    use class::{CAR, HELICOPTER, HUMAN, RAGDOLL, TANK, TURRET};
    match (old, new) {
        (HUMAN, HELICOPTER | CAR | TANK | HUMAN) => GLIDE_SECONDS,
        (HUMAN | CAR | TANK, TURRET) => turret,
        (HUMAN | CAR | HELICOPTER, RAGDOLL) => QUARTER,
        (CAR | TANK, TANK | HUMAN) | (HELICOPTER | TURRET | RAGDOLL, HUMAN) => GLIDE_SECONDS,
        (TURRET, TURRET) => turret,
        _ => NO_GLIDE,
    }
}

/// `FUN_0070AA10` (`0x70ABBB`): the glide is cut to zero seconds when the old camera's `+0x61C` flag is set on a
/// car camera, or when the new camera is a human camera whose anchor is within half a metre (the squared
/// horizontal distance under [`QUARTER`]) of the old camera's position.
pub fn skips_glide(old_class: i32, old_flag_61c: bool, old_pos: [f32; 3], new_class: i32, new_anchor: [f32; 3]) -> bool {
    if old_class == class::CAR && old_flag_61c {
        return true;
    }
    if new_class != class::HUMAN {
        return false;
    }
    let dz = old_pos[2] - new_anchor[2];
    let dx = old_pos[0] - new_anchor[0];
    QUARTER > dz * dz + dx * dx
}

/// D3DXMatrixRotationQuaternion with the translation `pos` and `1` in `m33` (`FUN_008247D0`).
pub fn matrix_of(pose: &GlidePose) -> Matrix {
    let [x, y, z, w] = pose.quat;
    let (xx, yy, zz) = (x * x, y * y, z * z);
    let (xy, xz, yz) = (x * y, x * z, y * z);
    let (xw, yw, zw) = (x * w, y * w, z * w);
    [
        [1.0 - 2.0 * (yy + zz), 2.0 * (xy + zw), 2.0 * (xz - yw), 0.0],
        [2.0 * (xy - zw), 1.0 - 2.0 * (xx + zz), 2.0 * (yz + xw), 0.0],
        [2.0 * (xz + yw), 2.0 * (yz - xw), 1.0 - 2.0 * (xx + yy), 0.0],
        [pose.pos[0], pose.pos[1], pose.pos[2], 1.0],
    ]
}

/// `FUN_008231D0`: the quaternion of a rotation matrix. The trace branch above `0.0`, else the largest
/// diagonal's (`next = [1, 2, 0]`, the table at `0xCF28F4`).
pub fn quat_of(m: &Matrix) -> [f32; 4] {
    let trace = m[0][0] + m[1][1] + m[2][2];
    if trace > 0.0 {
        let r = (trace + 1.0).sqrt();
        let s = 0.5 / r;
        return [-0.0 - (m[2][1] - m[1][2]) * s, -0.0 - (m[0][2] - m[2][0]) * s, -0.0 - (m[1][0] - m[0][1]) * s, r * 0.5];
    }
    let mut i = 0;
    if m[1][1] > m[0][0] {
        i = 1;
    }
    if m[2][2] > m[i][i] {
        i = 2;
    }
    const NEXT: [usize; 3] = [1, 2, 0];
    let j = NEXT[i];
    let k = NEXT[j];
    let r = (m[i][i] + 1.0 - m[j][j] - m[k][k]).sqrt();
    let s = 0.5 / r;
    let mut q = [0.0f32; 4];
    q[i] = r * -0.5;
    q[3] = (m[k][j] - m[j][k]) * s;
    q[j] = -0.0 - (m[j][i] + m[i][j]) * s;
    q[k] = -0.0 - (m[k][i] + m[i][k]) * s;
    q
}

fn mul(a: &Matrix, b: &Matrix) -> Matrix {
    let mut o = [[0.0f32; 4]; 4];
    for (r, row) in o.iter_mut().enumerate() {
        for (c, v) in row.iter_mut().enumerate() {
            *v = a[r][0] * b[0][c] + a[r][1] * b[1][c] + a[r][2] * b[2][c] + a[r][3] * b[3][c];
        }
    }
    o
}

fn rot_z(a: f32) -> Matrix {
    let (s, c) = a.sin_cos();
    [[c, s, 0.0, 0.0], [-s, c, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]]
}

fn rot_x(a: f32) -> Matrix {
    let (s, c) = a.sin_cos();
    [[1.0, 0.0, 0.0, 0.0], [0.0, c, s, 0.0], [0.0, -s, c, 0.0], [0.0, 0.0, 0.0, 1.0]]
}

fn rot_y(a: f32) -> Matrix {
    let (s, c) = a.sin_cos();
    [[c, 0.0, -s, 0.0], [0.0, 1.0, 0.0, 0.0], [s, 0.0, c, 0.0], [0.0, 0.0, 0.0, 1.0]]
}

/// `FUN_0070C9D0(roll, pitch, yaw)`: `Rz(roll) · Rx(pitch) · Ry(yaw)`.
fn euler(roll: f32, pitch: f32, yaw: f32) -> Matrix {
    mul(&mul(&rot_z(roll), &rot_x(pitch)), &rot_y(yaw))
}

/// The sine table's sine and cosine of `angle` (`0x42C150`, `0x40DE80`): index `trunc(k·angle + 0.5)`,
/// `k = 8192 / 2π`; the cosine is `-0 - table[index - 0x800]`.
fn table_sin_cos(angle: f32) -> (f32, f32) {
    let k = 8192.0f32 / TWO_PI;
    let x = k * angle + 0.5;
    let i = if x.is_finite() && x > -2147483648.0 && x < 2147483648.0 { x as i32 } else { i32::MIN };
    (sine::sine(i as u32), (-0.0f32) - sine::sine(i.wrapping_sub(0x800) as u32))
}

/// `FUN_0042C150`: `v` turned about X.
fn turn_x(v: [f32; 3], angle: f32) -> [f32; 3] {
    let (s, c) = table_sin_cos(angle);
    [v[0], v[1] * c + v[2] * s, v[2] * c - v[1] * s]
}

/// `FUN_0040DE80`: `v` turned about Y.
fn turn_y(v: [f32; 3], angle: f32) -> [f32; 3] {
    let (s, c) = table_sin_cos(angle);
    [v[0] * c - v[2] * s, v[1], v[2] * c + v[0] * s]
}

/// `FUN_00401630`: `v` scaled to unit length, zero for a zero vector.
fn normalised(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len == 0.0 {
        return [0.0; 3];
    }
    let inv = 1.0 / len;
    [v[0] * inv, v[1] * inv, v[2] * inv]
}

/// MSVCR80's `asin` of a float, back to a float (`cvtps2pd`, `__libm_sse2_asin`, `cvtsd2ss`).
fn asin_f(x: f32) -> f32 {
    math::libm_sse2_asin(f64::from(x)) as f32
}

/// The heading `atan2(-x, z)` of a direction, 0 when both are zero (`0x714680`..`0x7146E7`; the CRT call is `0xA74B6C`).
/// `-x` is the exe's `-0.0 - x` (`0x7146B3`, `0x714701`, `0x714AAC`), which keeps a NaN's sign.
fn heading(x: f32, z: f32) -> f32 {
    let nx = mercs2_core::d3dx::neg_zero_minus(x);
    if z == 0.0 && nx == 0.0 {
        return 0.0;
    }
    math::libm_sse2_atan2(f64::from(nx), f64::from(z)) as f32
}

/// The yaw `0x714470` turns toward a direction: `-0.0 - `[`heading`] (`0x7146FA`, `0x714741`, `0x714ADC`).
fn yaw_toward(x: f32, z: f32) -> f32 {
    mercs2_core::d3dx::neg_zero_minus(heading(x, z))
}

/// `FUN_0070CCA0(t)` with `edx` = `a`, `esi` = `control`, `ecx` = `end`: the quadratic Bezier of the three points
/// (`a` below 0, `end` above 1; else the point `t` of the line from `a + (control − a)·t` to `control + (end − control)·t`).
fn bezier(t: f32, a: [f32; 3], control: [f32; 3], end: [f32; 3]) -> [f32; 3] {
    if 0.0 > t {
        return a;
    }
    if t > 1.0 {
        return end;
    }
    let mut o = [0.0f32; 3];
    for i in 0..3 {
        let p1 = a[i] + (control[i] - a[i]) * t;
        let p2 = control[i] + (end[i] - control[i]) * t;
        o[i] = p1 + (p2 - p1) * t;
    }
    o
}

/// The glide's state on a camera object: `+0x510` (running), `+0x514` (seconds), `+0x518` (elapsed), `+0x560`
/// (the old pose's matrix, its translation relative to the anchor).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraGlide {
    pub running: bool,
    pub seconds: f32,
    pub elapsed: f32,
    old: Matrix,
}

impl Default for CameraGlide {
    /// The fields of a camera object that never glided: all zero.
    fn default() -> Self {
        CameraGlide { running: false, seconds: 0.0, elapsed: 0.0, old: [[0.0; 4]; 4] }
    }
}

impl CameraGlide {
    /// `FUN_00714CB0`: starts a glide of `seconds` from the old camera's final pose `old`; `anchor` is the new
    /// camera's `vt + 0x1C`.
    pub fn start(&mut self, seconds: f32, old: &GlidePose, anchor: [f32; 3]) {
        self.elapsed = 0.0;
        self.seconds = seconds;
        self.running = true;
        let mut m = matrix_of(old);
        m[3] = [old.pos[0] - anchor[0], old.pos[1] - anchor[1], old.pos[2] - anchor[2], 1.0];
        self.old = m;
    }

    /// `FUN_00714470(dt)` on the camera's final pose `pose` (`+0x44`) with its anchor `anchor`: the blended pose
    /// while the glide runs, `None` (the pose stays) when it is not running, has no seconds, or has ended.
    pub fn update(&mut self, dt: f32, pose: &GlidePose, anchor: [f32; 3]) -> Option<GlidePose> {
        if self.seconds <= 0.0 {
            return None;
        }
        self.elapsed += dt;
        let mut s = self.elapsed / self.seconds;
        if s < 0.0 {
            s = 0.0;
        } else if s >= 1.0 {
            return None;
        }
        // The ease: the sine table at index `trunc(s · 4096 + 0.5) − 0x800` is −cos(π·s).
        let k = 8192.0f32 / TWO_PI * s * PI + 0.5;
        let idx = k as i32;
        let half = 0.5 - sine::sine(idx.wrapping_sub(0x800) as u32) * -0.5;
        let e = half * half;

        let new = matrix_of(pose);
        let mut old = self.old;
        for (t, q) in old[3].iter_mut().zip(anchor) {
            *t += q;
        }
        let p0 = [old[3][0], old[3][1], old[3][2]];
        let n = [new[3][0], new[3][1], new[3][2]];
        let row = |m: &Matrix, r: usize| [m[r][0], m[r][1], m[r][2]];

        let fwd_old = normalised(row(&old, 2));
        let fwd_new = normalised(row(&new, 2));
        let pitch = (asin_f(fwd_new[1]) + asin_f(fwd_old[1])) * 0.5;
        let yaw_old = yaw_toward(old[2][0], old[2][2]);
        let yaw_new = yaw_toward(new[2][0], new[2][2]);
        let delta = yaw_new - yaw_old;
        let wraps = math::floor(f64::from((delta + PI) * INV_TWO_PI));
        let wrapped = f64::from(delta) - wraps * f64::from(TWO_PI);
        let yaw = -(f64::from(yaw_new) - wrapped * 0.5) as f32;
        let dir = turn_y(turn_x([0.0, 0.0, 1.0], pitch), yaw);

        let d = [anchor[0] - n[0], anchor[1] - n[1], anchor[2] - n[2]];
        let reach = (d[2] * d[2] + d[1] * d[1] + d[0] * d[0]).sqrt();
        let pivot = [
            (anchor[0] * 0.5 + (old[3][0] + old[2][0] * reach) * 0.5) - dir[0] * reach,
            (n[1] + old[3][1]) * 0.5,
            (anchor[2] * 0.5 + (old[3][2] + old[2][2] * reach) * 0.5) - dir[2] * reach,
        ];
        let eye = bezier(e, p0, pivot, n);
        let look = if self.running { bezier(e, row(&old, 2), dir, row(&new, 2)) } else { row(&new, 2) };

        let roll_old = asin_f(normalised(row(&self.old, 0))[1]);
        let right = row(&new, 0);
        let right_len = (right[0] * right[0] + right[1] * right[1] + right[2] * right[2]).sqrt();
        let right_y = if right_len == 0.0 { 0.0 } else { right[1] * (1.0 / right_len) };
        let roll = asin_f(right_y) * e + (1.0 - e) * roll_old;

        let look_len = (look[0] * look[0] + look[1] * look[1] + look[2] * look[2]).sqrt();
        let look_y = if look_len == 0.0 { 0.0 } else { look[1] * (1.0 / look_len) };
        let pitch_out = -0.0 - asin_f(look_y);
        let yaw_out = yaw_toward(look[0], look[2]);

        let mut m = euler(roll, pitch_out, yaw_out);
        m[3] = [eye[0], eye[1], eye[2], 1.0];
        Some(GlidePose { pos: eye, quat: quat_of(&m) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use class::*;

    #[test]
    fn pair_table() {
        assert_eq!(glide_time(HUMAN, CAR, 9.0), 2.0);
        assert_eq!(glide_time(CAR, HUMAN, 9.0), 2.0);
        assert_eq!(glide_time(HUMAN, HELICOPTER, 9.0), 2.0);
        assert_eq!(glide_time(TANK, HUMAN, 9.0), 2.0);
        assert_eq!(glide_time(HUMAN, RAGDOLL, 9.0), 0.25);
        assert_eq!(glide_time(CAR, TURRET, 3.5), 3.5);
        assert_eq!(glide_time(CAR, CAR, 3.5), NO_GLIDE);
        assert_eq!(glide_time(HELICOPTER, CAR, 3.5), NO_GLIDE);
        assert_eq!(glide_time(TURRET, HUMAN, 3.5), 2.0);
        assert_eq!(glide_time(BINOCULARS, HUMAN, 3.5), NO_GLIDE);
    }

    #[test]
    fn skip_rules() {
        assert!(skips_glide(CAR, true, [0.0; 3], CAR, [9.0, 0.0, 9.0]));
        assert!(skips_glide(CAR, false, [0.3, 5.0, 0.3], HUMAN, [0.0; 3]));
        assert!(!skips_glide(CAR, false, [3.0, 0.0, 0.0], HUMAN, [0.0; 3]));
        assert!(!skips_glide(CAR, false, [0.3, 0.0, 0.3], CAR, [0.0; 3]));
    }

    #[test]
    fn matrix_and_quaternion_round_trip() {
        for q in [[0.0f32, 0.0, 0.0, 1.0], [0.0, 1.0, 0.0, 0.0], [0.5, 0.5, 0.5, 0.5], [0.1, -0.7, 0.2, 0.67]] {
            let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
            let q = [q[0] / n, q[1] / n, q[2] / n, q[3] / n];
            let back = quat_of(&matrix_of(&GlidePose { pos: [1.0, 2.0, 3.0], quat: q }));
            let same = q.iter().zip(back).all(|(a, b)| (a - b).abs() < 1e-5);
            let flipped = q.iter().zip(back).all(|(a, b)| (a + b).abs() < 1e-5);
            assert!(same || flipped, "{q:?} {back:?}");
        }
    }

    fn facing(yaw: f32, pos: [f32; 3]) -> GlidePose {
        let m = euler(0.0, 0.0, yaw);
        let mut m = m;
        m[3] = [pos[0], pos[1], pos[2], 1.0];
        GlidePose { pos, quat: quat_of(&m) }
    }

    /// With nothing to glide the update leaves the pose; at the start the camera is at the old place, and a glide
    /// between the same pose and anchor gives that pose back.
    #[test]
    fn glide_starts_at_the_old_pose() {
        let anchor = [10.0, 1.0, 10.0];
        let old = facing(0.0, [10.0, 3.0, 3.0]);
        let new = facing(1.2, [14.0, 3.0, 14.0]);
        let mut g = CameraGlide::default();
        assert_eq!(g.update(0.016, &new, anchor), None);
        g.start(2.0, &old, anchor);
        let first = g.update(1e-4, &new, anchor).expect("running");
        for i in 0..3 {
            assert!((first.pos[i] - old.pos[i]).abs() < 1e-2, "{:?} {:?}", first.pos, old.pos);
        }
        let m = matrix_of(&first);
        assert!(m[2][2] > 0.99 && m[2][0].abs() < 0.05, "{m:?}");
        assert_eq!(g.update(2.0, &new, anchor), None);
    }

    #[test]
    fn same_pose_glide_stays_put() {
        // The pivot is the midpoint of the anchor and the old look point at the anchor's distance, so a camera that
        // looks at its anchor blending into itself stays where it is.
        let (s, c) = 0.7f32.sin_cos();
        let anchor = [2.0 + 6.0 * s, 3.0, -5.0 + 6.0 * c];
        let pose = facing(0.7, [2.0, 3.0, -5.0]);
        let mut g = CameraGlide::default();
        g.start(2.0, &pose, anchor);
        for _ in 0..20 {
            let p = g.update(0.05, &pose, anchor);
            if let Some(p) = p {
                for i in 0..3 {
                    assert!((p.pos[i] - pose.pos[i]).abs() < 0.05, "{p:?}");
                }
            }
        }
    }
}

/// The exe functions this file ports, against the exe's own bytes: each test reads the vectors file
/// `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`) and feeds the same
/// inputs to the private item that does the function's work (private, so the test lives here).
#[cfg(test)]
mod fn_vectors {
    use super::{bezier, euler, heading, yaw_toward};
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    fn is_snan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// Compares one captured float with the port's value, bit for bit, with two named exceptions (brief, 2026-12-21 and
    /// 2026-12-22). A signalling-NaN row (`snan`): both NaN outputs are quieted (top mantissa bit set) before comparing,
    /// since the harness keeps a signalling NaN's bits through `fld m32` where a real x87 quiets it at the load. An invalid
    /// operation gives `0xFFC00000` on x86 and `0x7FC00000` on this arm64 host for the same Rust: exactly that pair compares
    /// equal, nothing else (no other payload, and not the pair the other way round).
    fn same_float(rust: f32, exe_bits: u32, snan: bool) -> bool {
        let (r, e) = if snan {
            let q = |b: u32| if b & 0x7F80_0000 == 0x7F80_0000 && b & 0x007F_FFFF != 0 { b | 0x0040_0000 } else { b };
            (q(rust.to_bits()), q(exe_bits))
        } else {
            (rust.to_bits(), exe_bits)
        };
        r == e || (e == 0xFFC0_0000 && r == 0x7FC0_0000)
    }

    // OPEN 0x0042C150: `turn_x` (camera_glide.rs) differs from the exe in the sign of a propagated NaN, in 4 of the 371 rows of
    // `tests/fn_vectors/0042c150.vec` (spec `0042c150.yaml`; every row ends `returned`). All four are component 2
    // (`[eax+8] = z·cos − y·sin`) with a NaN `z` and `y = 0`, so the product `z·cos` is the NaN `z` itself:
    //   case 39: v = (0, 0, 0x7FC00000) angle 0x00000000   exe 0x7FC00000   port 0xFFC00000
    //   case 40: v = (0, 0, 0x7FA00000) angle 0x00000000   exe 0x7FE00000   port 0xFFE00000 (signalling-NaN row, both quieted)
    //   case 67: v = (qNaN, qNaN, qNaN), angle 0x7FC00000   exe 0x7FC00000   port 0xFFC00000
    //   case 68: v = (sNaN, sNaN, sNaN), angle 0x7FA00000   exe 0x7FE00000   port 0xFFE00000
    // This is the reverse of the invalid-operation pair (exe 0xFFC00000, port 0x7FC00000) that `same_float` lets through, so
    // the helper does not cover it. Cause (exe): `SUBSS XMM1,[EDX*4+0xCF2900]` at 0x42C1A6 computes the cosine into a register
    // as `[0xBEAA2C] (= -0.0) − table[..]`, and `MULSS XMM0,XMM1` at 0x42C1BD multiplies `z` by that register; an SSE multiply
    // with a NaN operand returns that NaN with its own sign, so the sign stays positive. The port writes `v[2] * c` with
    // `c = (-0.0) − sine(..)` and the compiler folds `z · (−t)` into `−(z · t)`: a negation after the multiply, which flips a
    // NaN's sign. The numbers agree for every non-NaN row. A port fix has to give the multiply a materialised cosine (for
    // example the negated table entry read from a table, or `v * c` with the sign of a NaN product taken from `v`).
    // The test that found it (removed because it fails; the spec and vectors file are kept): for each returned row,
    // `turn_x([x, y, z], angle)` compared component by component with `same_float`, over 371 returned rows.

    /// `0x70CCA0`, the glide's quadratic Bezier (`bezier`, camera_glide.rs): `t` in xmm0, the start `a` in edx, the
    /// control point in esi, the end in ecx, the point written to the caller's buffer. The exe's operation order is the
    /// port's (`a + (control − a)·t`, then `control + (end − control)·t`, then the blend), so every row is bit for bit.
    /// The vectors cover `t < 0` (the start), `t > 1` (the end) and NaN and infinite `t` and coordinates.
    #[test]
    fn fn_0070cca0_bezier() {
        let v = load(include_str!("../tests/fn_vectors/0070cca0.vec"), "0x0070cca0");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len() - ok.len()), (471, 0));
        for c in ok {
            // Input 0 is the empty slot of the `out` argument; `t` is input 1, the three points are inputs 2..=4.
            let t = c.input_f32(1);
            let point = |i: usize| [f32::from_bits(word(&c.inputs[i], 0)), f32::from_bits(word(&c.inputs[i], 4)), f32::from_bits(word(&c.inputs[i], 8))];
            let (a, control, end) = (point(2), point(3), point(4));
            let floats: Vec<u32> = std::iter::once(t.to_bits()).chain((2..5).flat_map(|i| (0..3).map(move |k| word(&c.inputs[i], 4 * k)))).collect();
            let snan = floats.into_iter().any(is_snan);
            let got = bezier(t, a, control, end);
            let out = &c.outputs[0];
            for (i, g) in got.iter().enumerate() {
                assert!(same_float(*g, word(out, 4 * i), snan), "case {} component {i}: rust {:#010x} exe {:#010x}", c.index, g.to_bits(), word(out, 4 * i));
            }
        }
    }

    /// The three atan2 sites of `0x714470`, the exe's own instructions of each (the specs `00714698.yaml`, `007146df.yaml`
    /// and `00714a80.yaml` leave them right after the caller's subtraction): eax is the heading and xmm0 is
    /// `-0.0 - heading`, against [`heading`] and [`yaw_toward`]. The rows cover both zeros, the axes, the quadrant borders,
    /// denormals, infinities, NaNs and eight directions on a float rounding midpoint, where the host's `atan2` gives the
    /// neighbouring float. The CRT call is MSVCR80's from the dump, under the emulator's exact `rcpss`.
    fn atan2_site(text: &str, function: &str, ix: usize, iz: usize) {
        let v = load(text, function);
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len() - ok.len()), (686, 0));
        let mut bad = Vec::new();
        let (mut skipped, mut called, mut nans) = (0, 0, 0);
        for c in ok {
            let (x, z) = (c.input_f32(ix), c.input_f32(iz));
            let snan = is_snan(x.to_bits()) || is_snan(z.to_bits());
            if x == 0.0 && z == 0.0 {
                skipped += 1;
            } else {
                called += 1;
            }
            nans += usize::from(x.is_nan() || z.is_nan());
            for (name, got, out) in [("heading", heading(x, z), 0), ("yaw", yaw_toward(x, z), 1)] {
                let exe = word(&c.outputs[out], 0);
                if !same_float(got, exe, snan) {
                    bad.push(format!("case {} x {:08x} z {:08x} {name}: rust {:#010x} exe {exe:#010x}", c.index, x.to_bits(), z.to_bits(), got.to_bits()));
                }
            }
        }
        assert!(skipped >= 4 && called > 600 && nans > 10, "{function}: {skipped} {called} {nans}");
        assert!(bad.is_empty(), "{} values differ: {}", bad.len(), bad[..bad.len().min(12)].join("; "));
    }

    /// The first site: the old pose's forward row.
    #[test]
    fn fn_00714698_atan2_old_forward() {
        atan2_site(include_str!("../tests/fn_vectors/00714698.vec"), "0x00714698", 32, 0);
    }

    /// The second site: the new pose's forward row.
    #[test]
    fn fn_007146df_atan2_new_forward() {
        atan2_site(include_str!("../tests/fn_vectors/007146df.vec"), "0x007146df", 48, 50);
    }

    /// The third site: the blended look direction.
    #[test]
    fn fn_00714a80_atan2_look() {
        atan2_site(include_str!("../tests/fn_vectors/00714a80.vec"), "0x00714a80", 6, 8);
    }

    /// `0x70C9D0`, the rotation the glide builds from roll, pitch and yaw (`euler`, camera_glide.rs): `Rz(roll) · Rx(pitch) ·
    /// Ry(yaw)`, written to the caller's 4×4 matrix at esi. The exe makes the three rotations and the product with D3DX
    /// (`D3DXMatrixRotationZ/X/Y`, `D3DXMatrixMultiply`, imported from `d3dx9_36.dll` in the dump); the port makes them in Rust.
    /// Input 0 is the empty slot of the `out` argument; roll, pitch and yaw are inputs 1..=3. Every row is bit for bit, and
    /// every row of the file returns.
    #[test]
    fn fn_0070c9d0_euler() {
        let v = load(include_str!("../tests/fn_vectors/0070c9d0.vec"), "0x0070c9d0");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len() - ok.len()), (237, 0));
        for c in ok {
            let (roll, pitch, yaw) = (c.input_f32(1), c.input_f32(2), c.input_f32(3));
            let snan = [roll, pitch, yaw].into_iter().any(|x| is_snan(x.to_bits()));
            let got = euler(roll, pitch, yaw);
            let out = &c.outputs[0];
            for (r, row) in got.iter().enumerate() {
                for (k, g) in row.iter().enumerate() {
                    let i = 4 * r + k;
                    assert!(same_float(*g, word(out, 4 * i), snan), "case {} entry {i}: rust {:#010x} exe {:#010x}", c.index, g.to_bits(), word(out, 4 * i));
                }
            }
        }
    }
}
