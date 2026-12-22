//! The camera's near and far planes, its record and its projection, as pc-v10 builds them
//! ([`distance_spec.md` §A](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/render_distance/distance_spec.md)).
//!
//! - **Far.** Every camera's record starts with the sentinel far 2400 (`[0xBEAEF8]`, base ctor
//!   `0x70FAE0`) and no camera writes it again; `FUN_007140B0` replaces the sentinel with
//!   `((ViewDistance · 0.01) · 2000) + 400`, `[Render] ViewDistance` of `Mercs2.ini` (default 100):
//!   [`view_distance_far`].
//! - **Near.** `0x713A40`: [`near_plane`].
//! - **Blends.** Three channels per camera owner (`p+0x1F0` params, `p+0x350` fov, `p+0x4B0`
//!   near/far) blend the camera's record toward script overrides (`Graphics.Camera.SetNearFar` /
//!   `RestoreNearFar`): [`BlendChannel`], [`CameraOwner`].
//! - **Projection.** `FUN_00858F30` (native body `0x858F3C`): the field of view quantised through the
//!   8192-entry sine table at `0xCF2900`, X mirrored (`_11 < 0`), D3D depth `[0, 1]`: [`build`].

use mercs2_core::glam::Mat4;

use crate::water_sim::waterline::sine;

/// `[0xBEAEF8]`: the far plane a camera's record starts with, the value `FUN_007140B0` replaces.
pub const FAR_SENTINEL: f32 = 2400.0;
/// `[0xB9854C]`: the near plane a camera's record starts with (base ctor `0x70FAE0`).
pub const NEAR_START: f32 = 0.2;
/// `[0xBEAE2C]`: the field of view a camera's record starts with, radians.
pub const FOV_START: f32 = f32::from_bits(0x3F75_B22C);
/// `[0xBEB458]`: the LOD distance factor a slot built from a camera record gets (`S+0xE70`, `0x8590B6`).
pub const RECORD_LOD_K: f32 = f32::from_bits(0x3F2C_092D);
/// `[0x3C23D70A]` = 0.01, the ViewDistance scale `FUN_007140B0` multiplies by.
const VD_SCALE: f32 = f32::from_bits(0x3C23_D70A);
/// `[0xB977F8]` = 1e−4: a blend whose duration is at most this is instant.
const BLEND_EPS: f32 = f32::from_bits(0x38D1_B717);
/// `[0xBEAA2C]`: the listing negates with `−0.0 − x`.
const NEG_ZERO: f32 = -0.0;
/// `[0xD2FA5C]`: 2π.
const TWO_PI: f32 = f32::from_bits(0x40C9_0FDB);
/// The builder's constants: `[0xBEA9A8]` 8192, `[0xB9776C]` 0.75, `[0xBBB99C]` 0.5, `[0xB9B664]` 1,
/// `[0xB984A8]` 200 (the far of a slot with no record).
const TABLE_STEPS: f32 = 8192.0;
const FOV_SCALE: f32 = 0.75;
const HALF: f32 = 0.5;
const ONE: f32 = 1.0;
const NO_RECORD_FAR: f32 = 200.0;

/// `FUN_007140B0`'s far: `far` itself unless it is exactly the sentinel 2400 (`ucomiss`, so a NaN
/// passes through too), else `f32(((fild ViewDistance) · 0.01f) · 2000f + 400f)`, evaluated on the
/// main thread at x87 precision PC53 (FCW `0x027F`): each step rounds to a double, the store to a
/// float. `fild` reads the value signed and adds 2³² when it is negative (`0x7141F0`–`0x714210`).
pub fn view_distance_far(view_distance: i32, far: f32) -> f32 {
    // `jp`/`jne` on the `ucomiss`: anything but an ordered equal passes through.
    if far.partial_cmp(&FAR_SENTINEL) != Some(std::cmp::Ordering::Equal) {
        return far;
    }
    let mut v = f64::from(view_distance);
    if view_distance < 0 {
        v += 4_294_967_296.0;
    }
    let v = v * f64::from(VD_SCALE);
    let v = v * 2000.0;
    let v = v + 400.0;
    v as f32
}

/// `0x713A40`'s near plane: `max(min(0.5·d², 1 − min(v, 0.8)), 0.2)` (`0x713E1F`, `0x713E3C`); `d` is
/// the clearance `FUN_007112E0` writes through its last argument and `v` the pull-in distance
/// `cam+0x4D8`, in the listing's compare-and-branch order (`0x713DF6`–`0x713E39`): a NaN `v` reads as
/// 0.8, a NaN `d` leaves 0.2.
pub fn near_plane(d: f32, v: f32) -> f32 {
    const PULL_CAP: f32 = f32::from_bits(0x3F4C_CCCD); // [0xB9852C] 0.8
    // comiss 0.8, v; ja keeps v.
    let v = if PULL_CAP > v { v } else { PULL_CAP };
    let open = ONE - v;
    let near = (d * d) * HALF;
    // comiss near, open; jbe keeps near (an unordered compare keeps it too).
    let near = if near > open { open } else { near };
    // comiss near, 0.2; ja keeps near.
    if near > NEAR_START {
        near
    } else {
        NEAR_START
    }
}

/// `[Render] ViewDistance` of the install's `Mercs2.ini`, 100 when absent: the dword `[0xDFC348]`
/// that `0x7537FA` stores from the INI read with the default `push 0x64`.
pub fn view_distance(vz_wad: &str) -> Result<i32, String> {
    Ok(crate::ini::int(vz_wad, "Render", "ViewDistance")?.unwrap_or(100) as i32)
}

/// The ten blended parameters of a camera record (`+0x40..+0x64`): near, far, fov, the five
/// params `+0x4C..+0x5C`, `+0x60`, `+0x64`.
pub type RecordParams = [f32; 10];
/// Index of near, far and fov in [`RecordParams`].
pub const NEAR: usize = 0;
pub const FAR: usize = 1;
pub const FOV: usize = 2;

/// A camera's record parameters as the base ctor `0x70FAE0` seeds them: near 0.2, far the sentinel,
/// fov 0.95975, params (0, 0.1, 100, 300, 0.3), `+0x60` 1, `+0x64` 0.
pub const RECORD_START: RecordParams = [
    NEAR_START,
    FAR_SENTINEL,
    FOV_START,
    0.0,
    f32::from_bits(0x3DCC_CCCD),
    100.0,
    300.0,
    f32::from_bits(0x3E99_999A),
    1.0,
    0.0,
];

/// The record's five params `+0x4C..+0x5C` as `FUN_007140B0` writes them (`0x714105`–`0x7141C7`): the
/// camera's own `params` (`cam+0x5EC..+0x5FC`) moved toward (−0, 1000, 1000, 5000, 1) (`[0xBEAA2C]`,
/// `[0xDFDDC8]` twice, `[0xBEAB30]`, `[0xB9B664]`) by `k = 1 − min(max(under, above), 1)`, the camera's
/// water timers `+0x508` / `+0x50C` (`comiss` order: a NaN `under` takes `above`, a NaN max takes 1):
/// `((target − p)·k) + p` per param. So for the first second after the eye crosses the band around the
/// water surface the params move toward the targets.
pub fn water_blend(params: [f32; 5], under: f32, above: f32) -> [f32; 5] {
    const TARGETS: [f32; 5] = [NEG_ZERO, 1000.0, 1000.0, 5000.0, ONE];
    let m = if under > above { under } else { above };
    let m = if ONE > m { m } else { ONE };
    let k = ONE - m;
    std::array::from_fn(|i| ((TARGETS[i] - params[i]) * k) + params[i])
}

/// One of a camera owner's three blend channels (`0x160` bytes): the override record `C+0x00`, the
/// blend's start `C+0x70`, its output `C+0xE0`, elapsed `C+0x150`, duration `C+0x154` and the override
/// flag `C+0x158`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlendChannel {
    pub target: RecordParams,
    pub from: RecordParams,
    pub out: RecordParams,
    pub elapsed: f32,
    pub duration: f32,
    pub overridden: bool,
}

impl BlendChannel {
    /// A channel as the owner seed `0x70AEF6` leaves it: every record at the start values, no blend.
    pub fn new() -> BlendChannel {
        BlendChannel { target: RECORD_START, from: RECORD_START, out: RECORD_START, elapsed: 0.0, duration: 0.0, overridden: false }
    }

    /// `0x70B460` (ecx = channel, eax = the source record `src`, `[esp+4]` = `seconds`): a new blend over `seconds`
    /// from `src`. The exe copies `src`'s ten parameters into `from` (`0x70B480`–`0x70B4B9`) and into `out`
    /// (`0x70B4C6`–`0x70B4FF`); a copy onto the operand itself is skipped by its JZ, which the value copy equals.
    fn rebase(&mut self, src: RecordParams, seconds: f32) {
        self.elapsed = 0.0;
        self.duration = seconds;
        self.from = src;
        self.out = src;
    }

    /// `0x70B0A0` (`SetNearFar` through `0x70A960`): blend to `target` over `seconds`. The set passes the channel's
    /// own output as the source (`LEA EAX,[EDX+0xE0]` before its `CALL 0x70B460`).
    pub fn set(&mut self, target: RecordParams, seconds: f32) {
        self.overridden = true;
        self.target = target;
        let out = self.out;
        self.rebase(out, seconds);
    }

    /// `RestoreNearFar` (`0x5B06F0`): blend back to the camera's own record over `seconds`.
    pub fn restore(&mut self, seconds: f32) {
        self.overridden = false;
        let out = self.out;
        self.rebase(out, seconds);
    }

    /// `0x70B100` (ecx = channel, edx = `input`, xmm0 = `dt`): advance the blend and write the output,
    /// all scalar f32: `el = min(dur, el + dt)`; `s = el/dur`, or 1 when `dur ≤ 1e−4`;
    /// `w = 1 − (1 − s)²`; `out = from + w·(target − from)` toward the override when the flag is set,
    /// else toward `input`.
    pub fn tick(&mut self, input: &RecordParams, dt: f32) {
        let t = dt + self.elapsed;
        // `comiss dur, t; ja`: t when the duration is above it, else the duration.
        self.elapsed = if self.duration > t { t } else { self.duration };
        let s = if self.duration > BLEND_EPS { self.elapsed / self.duration } else { ONE };
        let one_minus = ONE - s;
        let w = ONE - one_minus * one_minus;
        let target = if self.overridden { self.target } else { *input };
        for k in 0..self.out.len() {
            let d = target[k] - self.from[k];
            self.out[k] = self.from[k] + d * w;
        }
    }
}

impl Default for BlendChannel {
    fn default() -> Self {
        BlendChannel::new()
    }
}

/// A camera's pose as the exe's camera record holds it: `FUN_0042EE10` copies the camera object's position
/// (`+0x44..+0x4C`) and rotation quaternion (`+0x54..+0x63`) out of the object that owner `i`'s record points at
/// (`[0x11761B0] + i·0x620 + 0x200`, PROVEN `0x5D6010`/`0x5D68E0` read it, `handoff/parity/ws-drop2/ledger.md`).
/// The port publishes the gameplay view's camera-to-world pose here each frame (`mercs2_game::world`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraPose {
    /// World position of the eye.
    pub pos: [f32; 3],
    /// World rotation of the camera (x, y, z, w), the inverse of its view matrix's rotation.
    pub quat: [f32; 4],
}

impl CameraPose {
    /// The camera-to-world pose of a view matrix (world to view): the view's inverse gives the eye's position and the
    /// camera's rotation, the quantity `FUN_0042EE10` reads from the camera object.
    pub fn of_view(view: Mat4) -> Self {
        let world = view.inverse();
        let q = mercs2_core::glam::Quat::from_mat4(&world).normalize();
        CameraPose { pos: world.w_axis.truncate().to_array(), quat: q.to_array() }
    }
}

/// A camera owner (`[0x11761B0] + 0x20 + i·0x620`) as the main thread ticks it (`FUN_0070AE10`):
/// its camera's record through `FUN_007140B0`, its three channels, and the per-view record
/// `FUN_004665E0` assembles from them.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct CameraOwner {
    pub params: BlendChannel,
    pub fov: BlendChannel,
    pub near_far: BlendChannel,
    /// `p+0x618`, added to the fov channel's output; 0 in all five captures, its writer not read.
    pub fov_add: f32,
}

/// The per-view record the projection builder reads (`rec+0x50` near, `+0x54` far, `+0x58` fov,
/// `+0x5C..+0x6C` params, `+0x74`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewRecord {
    pub near: f32,
    pub far: f32,
    pub fov: f32,
    pub params: [f32; 5],
    /// `rec+0x74`, written by `Graphics.SetLodParams` only (no shipped Lua calls it).
    pub e74: f32,
}

impl CameraOwner {
    /// One main-thread tick: the camera's record `camera` (its own near, far and fov, far still the
    /// sentinel when no class wrote it), `view_distance` from `[Render] ViewDistance`, `dt` seconds.
    /// `FUN_007140B0` replaces the sentinel far, `0x70B100` runs the three channels on that record,
    /// and `FUN_004665E0` stores near = `p+0x5D0`, far = `p+0x5D4`, fov = `p+0x618 + p+0x478`, params
    /// = `p+0x31C..+0x32C` (`0x70AE7D`–`0x70AED9`).
    pub fn tick(&mut self, camera: &RecordParams, view_distance: i32, dt: f32) -> ViewRecord {
        let mut input = *camera;
        input[FAR] = view_distance_far(view_distance, input[FAR]);
        self.params.tick(&input, dt);
        self.fov.tick(&input, dt);
        self.near_far.tick(&input, dt);
        let p = &self.params.out;
        ViewRecord {
            near: self.near_far.out[NEAR],
            far: self.near_far.out[FAR],
            fov: self.fov_add + self.fov.out[FOV],
            params: [p[3], p[4], p[5], p[6], p[7]],
            e74: 0.0,
        }
    }

    /// `SetNearFar(vp, near, far, t)` (`0x5B0600` → `0x70A960`): a record of the start values with
    /// this near and far, blended to over `seconds`.
    pub fn set_near_far(&mut self, near: f32, far: f32, seconds: f32) {
        let mut target = RECORD_START;
        target[NEAR] = near;
        target[FAR] = far;
        self.near_far.set(target, seconds);
    }

    /// `RestoreNearFar(vp, t)` (`0x5B06F0`).
    pub fn restore_near_far(&mut self, seconds: f32) {
        self.near_far.restore(seconds);
    }
}

/// What the builder reads of the render-view root and the slot: the slot's rect `S+0x10..+0x1C`,
/// the back buffer `R+0x2B98/+0x2B9C` (`[Render] ScrW`/`ScrH`), the resolution scale `R+0x2BD4` and the
/// aspect terms `R+0x2BC8/+0x2BCC`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub rect: [i32; 4],
    pub back_buffer: [i32; 2],
    pub scale: f32,
    pub aspect: [f32; 2],
}

impl Viewport {
    /// The full-screen gameplay slot of a back buffer `w`×`h` as retail sets it up: slot 1's rect
    /// is `(0, 0, W0, H0)` (`FUN_0085A740`), the scale 1.0 (ctor `0x85A635`), and both aspect terms the
    /// back buffer's ratio snapped to 16:9 or 4:3, whichever is nearer, 4:3 on a tie
    /// (`0x7491DC`–`0x74925D`).
    pub fn full_screen(w: u32, h: u32) -> Viewport {
        let (w, h) = (w as i32, h as i32);
        let x = w as f32 / h as f32;
        const WIDE: f32 = f32::from_bits(0x3FE3_8E39); // [0xB92680] 16/9
        const STANDARD: f32 = f32::from_bits(0x3FAA_AAAB); // [0xB9267C] 4/3
        let a = if (x - WIDE).abs() < (x - STANDARD).abs() { WIDE } else { STANDARD };
        Viewport { rect: [0, 0, w, h], back_buffer: [w, h], scale: 1.0, aspect: [a, a] }
    }
}

/// The slot `FUN_00858F30` builds (`S+0x30..+0x40`, `+0xE70`, `+0xE74`, the projection `+0xB20`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Projection {
    pub sx: f32,
    pub sy: f32,
    pub near: f32,
    pub far: f32,
    pub inv_near: f32,
    /// `S+0xE70`, the LOD distance factor k.
    pub lod_k: f32,
    pub e74: f32,
    /// The D3D projection, row-major `_11 … _44`.
    pub rows: [f32; 16],
}

impl Projection {
    /// The projection as a glam matrix: the D3D row-vector matrix's rows are glam's columns, so
    /// `matrix() * view_space_point` is the clip position.
    pub fn matrix(&self) -> Mat4 {
        Mat4::from_cols_array(&self.rows)
    }
}

/// `cvttss2si`.
fn trunc(x: f32) -> i32 {
    if x.is_nan() || x >= 2_147_483_648.0 || x < -2_147_483_648.0 {
        i32::MIN
    } else {
        x as i32
    }
}

/// `FUN_00858F30` for one slot: `record` is the per-view record it reads (`rec[[p]]`), `None` for a
/// slot with no camera owner (slot 0: near 1, far 200, T 0.5). Scalar SSE f32 throughout, in the
/// listing's order (`0x858F8A`–`0x8592D0`).
pub fn build(vp: &Viewport, record: Option<&ViewRecord>) -> Projection {
    let [_, _, w, h] = vp.rect;
    let k = vp.scale;
    // FUN_0085A570, the path the builder takes after clearing S+0x20.
    let wf = trunc(w as f32 * k) as f32;
    let hf = trunc(h as f32 * k) as f32;
    let q1 = wf / trunc(vp.back_buffer[0] as f32 * k) as f32;
    let q2 = hf / trunc(vp.back_buffer[1] as f32 * k) as f32;
    let r = q1 / q2;
    let a = vp.aspect[0] * r;
    let b = vp.aspect[1] * r;
    let (near, far, t, lod_k, e74) = match record {
        Some(rec) => {
            let mut x = rec.fov * FOV_SCALE;
            x *= a;
            x *= TABLE_STEPS / TWO_PI;
            x += ONE;
            x *= HALF;
            let i = trunc(x);
            let t = sine(i as u32) / (NEG_ZERO - sine(i.wrapping_sub(0x800) as u32));
            (rec.near, rec.far, t, RECORD_LOD_K, rec.e74)
        }
        None => (ONE, NO_RECORD_FAR, HALF, ONE, 0.0),
    };
    let inv_near = ONE / near;
    let mut sx = (hf * a) / wf;
    let ia = ONE / a;
    sx *= ia * b;
    sx *= t;
    let sy = ia * t;
    let mut rows = [0.0f32; 16];
    rows[0] = NEG_ZERO - ONE / sx;
    rows[5] = ONE / sy;
    rows[10] = far / (far - near);
    rows[11] = ONE;
    rows[14] = NEG_ZERO - near * rows[10];
    Projection { sx, sy, near, far, inv_near, lod_k, e74, rows }
}

/// The world-space frustum `FUN_00856ED0` builds into a view slot (`S+0x44..0x14B`): the eight corners
/// (four near, four far), six view-space plane normals, the plane distances and the world-space normals.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frustum {
    /// `S+0x44..0xA3`: near corners 0–3, then far corners 0–3.
    pub corners: [[f32; 3]; 8],
    /// `S+0xA4..0xEB`: four side normals, then `(0, 0, 1)` and `(0, 0, −1)` (`[0xDFD2A0]`).
    pub view_normals: [[f32; 3]; 6],
    /// `S+0xEC..0x103`: plane i is `w_i · x + d_i`; the near plane's d has the near distance taken off, the
    /// far plane's has the far added.
    pub plane_d: [f32; 6],
    /// `S+0x104..0x14B`.
    pub world_normals: [[f32; 3]; 6],
}

/// `FUN_00856ED0(this, M, p0, p1, p2, p3)` for `this` = near, far: the side normals are
/// `normalize(p_i × p_(i+1))`, the corners `p_i · (dist · (1/p_i.z))` through `D3DXVec3TransformCoord`
/// by `m` (the camera-to-world), the planes through `D3DXVec3TransformNormal`. An error is a corner
/// whose w has no reciprocal.
pub fn frustum(near: f32, far: f32, p: &[[f32; 3]; 4], m: &[f32; 16]) -> Result<Frustum, String> {
    use mercs2_core::d3dx::{rcpps_estimate, vec3_transform_coord_with, vec3_transform_normal};
    let cross = |a: [f32; 3], b: [f32; 3]| [b[2] * a[1] - b[1] * a[2], b[0] * a[2] - b[2] * a[0], b[1] * a[0] - b[0] * a[1]];
    let mut view_normals = [[0.0f32; 3], [0.0; 3], [0.0; 3], [0.0; 3], [0.0, 0.0, 1.0], [0.0, 0.0, -1.0]];
    for i in 0..4 {
        view_normals[i] = mercs2_core::d3dx::normalize(cross(p[i], p[(i + 1) % 4]));
    }
    let r = p.map(|q| ONE / q[2]);
    let mut corners = [[0.0f32; 3]; 8];
    for (j, dist) in [near, far].into_iter().enumerate() {
        for i in 0..4 {
            let k = dist * r[i];
            let q = [p[i][0] * k, p[i][1] * k, p[i][2] * k];
            corners[4 * j + i] = vec3_transform_coord_with(q, m, rcpps_estimate)?;
        }
    }
    let world_normals = view_normals.map(|n| vec3_transform_normal(n, m));
    let mut plane_d = world_normals.map(|o| NEG_ZERO - ((o[1] * m[13] + m[14] * o[2]) + o[0] * m[12]));
    plane_d[4] -= near;
    plane_d[5] += far;
    Ok(Frustum { corners, view_normals, plane_d, world_normals })
}

/// The view slot's view matrix, camera-to-world and frustum as `FUN_00858F30` builds them for `projection`
/// (its `sx`, `sy`, near and far) from the record's camera-to-world matrix (the identity for a slot with no
/// record): `S+0xAA0` = `FUN_00822390(c2w)`, `S+0xAE0` = c2w, and the frustum of the corner directions
/// `(∓sx, ±sy, 1)` (`0x8591CB`–`0x8593F2`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewFrustum {
    pub view: [f32; 16],
    pub camera_to_world: [f32; 16],
    pub frustum: Frustum,
}

/// See [`ViewFrustum`].
pub fn view_frustum(projection: &Projection, camera_to_world: &[f32; 16]) -> Result<ViewFrustum, String> {
    let (nx, ny) = (NEG_ZERO - projection.sx, NEG_ZERO - projection.sy);
    let p = [[nx, projection.sy, ONE], [nx, ny, ONE], [projection.sx, ny, ONE], [projection.sx, projection.sy, ONE]];
    Ok(ViewFrustum {
        view: mercs2_core::d3dx::matrix_inverse(camera_to_world),
        camera_to_world: *camera_to_world,
        frustum: frustum(projection.near, projection.far, &p, camera_to_world)?,
    })
}

/// The slot's frustum record `S+0x38..+0x14B` as words, the block the population's `0x504400` copies (the
/// `0x856ED0` call at `0x8593F2` builds into `S+0x38`): near `S+0x38`, far `+0x3C`, `1 / near` `+0x40` (`0x85915D`), the
/// eight corners, the six view-space normals, the six plane distances and the six world-space normals.
pub fn slot_record(projection: &Projection, frustum: &Frustum) -> [u32; 0x45] {
    let mut w = Vec::with_capacity(0x45);
    w.extend([projection.near, projection.far, projection.inv_near]);
    w.extend(frustum.corners.iter().flatten());
    w.extend(frustum.view_normals.iter().flatten());
    w.extend(frustum.plane_d);
    w.extend(frustum.world_normals.iter().flatten());
    std::array::from_fn(|i| w[i].to_bits())
}

/// The billboard trees' far plane `c1` (render distance §D): the frustum record's far plane that
/// `0x856ED0` builds into the slot from its camera-to-world `S+0xAE0` (`camera_to_world`, D3D
/// row-major) and far `S+0x3C` — the normal −forward (the forward row's sign bits flipped) and
/// `d = f32(far + (−0 − ((n.y·eye.y + eye.z·n.z) + n.x·eye.x)))` (`0x857456`–`0x8574BD`) — with the far
/// bias `[0x1175C44]` taken off `d` (`0x4A08BF`), as `FUN_004A24A0` uploads it.
pub fn billboard_far_plane(camera_to_world: &[f32; 16], far: f32, bias: f32) -> [f32; 4] {
    let n = [-camera_to_world[8], -camera_to_world[9], -camera_to_world[10]];
    let eye = [camera_to_world[12], camera_to_world[13], camera_to_world[14]];
    let t = (n[1] * eye[1] + eye[2] * n[2]) + n[0] * eye[0];
    let d = (NEG_ZERO - t) + far;
    [n[0], n[1], n[2], d - bias]
}

/// `PgBillboardTreeVP_3`'s constant `c38.y` = 0.004 (`0x3B83126F`, shader3.bin blob `0x4770`): the
/// fade over the last 250 m before the far plane.
pub const BILLBOARD_FADE_SLOPE: f32 = f32::from_bits(0x3B83_126F);

/// `PgBillboardTreeVP_3`'s fade of a tree at its base `v0`: `saturate((dot3(c1, v0) + c1.w) · 0.004)`
/// (`dp3`, `add`, `mul_sat`), the dot summed `(x + y) + z` in f32 (the GPU's order is not fixed by the
/// bytes).
pub fn billboard_fade(c1: [f32; 4], base: [f32; 3]) -> f32 {
    let pre = ((base[0] * c1[0] + base[1] * c1[1]) + base[2] * c1[2]) + c1[3];
    (pre * BILLBOARD_FADE_SLOPE).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// View distance 100, the default, gives back the sentinel: the far plane stays 2400.
    #[test]
    fn the_default_view_distance_gives_2400() {
        assert_eq!(view_distance_far(100, FAR_SENTINEL), 2400.0);
        assert_eq!(view_distance_far(50, FAR_SENTINEL), 1400.0);
        assert_eq!(view_distance_far(150, 500.0), 500.0);
    }

    /// Unobstructed (v = 0, d ≥ √2) the near plane is 1.0, the captured value.
    #[test]
    fn the_unobstructed_near_plane_is_one() {
        assert_eq!(near_plane(10.0, 0.0), 1.0);
        assert_eq!(near_plane(0.0, 0.0), 0.2);
        assert_eq!(near_plane(f32::NAN, 0.0), 0.2);
    }
}

/// The exe's own bytes for the private items of this file (`tests/fn_vectors/<va>.vec`, from `mercs2_probe fn-vectors`).
#[cfg(test)]
mod fn_vectors {
    use super::*;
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

    fn params_at(b: &[u8], off: usize) -> RecordParams {
        std::array::from_fn(|i| f32::from_bits(word(b, off + 4 * i)))
    }

    fn put_params(b: &mut [u8], off: usize, p: &RecordParams) {
        for (i, x) in p.iter().enumerate() {
            b[off + 4 * i..off + 4 * i + 4].copy_from_slice(&x.to_bits().to_le_bytes());
        }
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    fn is_snan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// The signalling-NaN rule (`handoff/parity/lanes/BRIEF_LANE.md`, "Signalling NaNs"): the harness keeps a
    /// signalling NaN's bits through `fld`, a real x87 quiets it at the load, and the port follows the processor. On a
    /// row with a signalling-NaN float input only, the top mantissa bit of every NaN float at `offsets` is set on both
    /// sides before comparing; every other row compares bit for bit.
    fn quiet_nan_at(b: &mut [u8], offsets: &[usize]) {
        for &o in offsets {
            let w = word(b, o);
            if w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 {
                b[o..o + 4].copy_from_slice(&(w | 0x0040_0000).to_le_bytes());
            }
        }
    }

    /// `0x70B460`, `BlendChannel::rebase` (projection.rs:145): `[C+0x150] = 0.0`, `[C+0x154] = seconds`, and the
    /// source's ten parameters into `C+0x70..` (from) and `C+0xE0..` (out). `[C+0x158]` is not written.
    #[test]
    fn fn_0070b460_rebase() {
        let v = load(include_str!("../tests/fn_vectors/0070b460.vec"), "0x0070b460");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len() - ok.len()), (224, 0));
        for c in ok {
            let (this, src) = (&c.inputs[0], &c.inputs[1]);
            let seconds = c.input_f32(2);
            let mut ch = BlendChannel {
                target: params_at(this, 0x40),
                from: params_at(this, 0x70 + 0x40),
                out: params_at(this, 0xE0 + 0x40),
                elapsed: f32::from_bits(word(this, 0x150)),
                duration: f32::from_bits(word(this, 0x154)),
                overridden: this[0x158] != 0,
            };
            ch.rebase(params_at(src, 0x40), seconds);
            let mut want = this.clone();
            put_params(&mut want, 0x70 + 0x40, &ch.from);
            put_params(&mut want, 0xE0 + 0x40, &ch.out);
            want[0x150..0x154].copy_from_slice(&ch.elapsed.to_bits().to_le_bytes());
            want[0x154..0x158].copy_from_slice(&ch.duration.to_bits().to_le_bytes());
            let mut got = c.outputs[0].clone();
            // The signalling-NaN rule: the float words of the channel, of the source and the seconds argument.
            let float_offs: Vec<usize> = [0x40, 0x70 + 0x40, 0xE0 + 0x40].iter().flat_map(|&o| (0..10).map(move |i| o + 4 * i)).chain([0x150, 0x154]).collect();
            let snan_row = float_offs.iter().any(|&o| is_snan(word(this, o)))
                || (0..10).any(|i| is_snan(word(src, 0x40 + 4 * i)))
                || is_snan(word(&c.inputs[2], 0));
            if snan_row {
                quiet_nan_at(&mut want, &float_offs);
                quiet_nan_at(&mut got, &float_offs);
            }
            assert_eq!(got, want, "case {} seconds {seconds}", c.index);
        }
    }
}
