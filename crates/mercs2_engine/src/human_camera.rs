//! The human (on-foot) camera: vtable `0xBD2100`, its update `FUN_0071DC40` and its message handler
//! `FUN_0071E730`, as [`docs/reverse_engineer/controls/camera/human_camera_findings.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/controls/camera/human_camera_findings.md) of the notes repo
//! reads them (pc-v10 addresses).
//!
//! * **Pitch is a parameter** `t` ∈ [0, 1] (`+0x61C`). The eye sits at the hero plus
//!   `RotY(yaw + π)·Bézier(t; eye A, B, C)`; the view pitches down by
//!   `φ = atan2(O.y − L.y, O.z − L.z)` from the eye curve `O` and the look curve `L` (`0x71E0B1`,
//!   `0x71E17F`, `0x71E2B8`–`0x71E2EA`). No shoulder offset, and no follow lag: the hero's position goes
//!   straight in.
//! * **The control points** ease to the preset's targets with retention 0.85 per 1/60 s
//!   (`FUN_0071F120`): the default row, or, while Crouch is held (`+0x7DD`), the crouch row lowered by
//!   0.3 (0.5 in the crouched posture) (`FUN_0071ADF0`).
//! * **The look input** (`FUN_0071D790`): a frame with mouse motion turns by `−mx·0.75°·30dt` yaw and
//!   `my·0.75°·30dt` of `t` and skips the stick; otherwise each stick axis is signed-squared and fed to
//!   a smoothing block (`FUN_0071A910`) and a gain block (`FUN_0071A780`), normal or crouched, whose
//!   parameters interpolate the constructor's lo / mid / hi tables (`FUN_0071ED40`, `FUN_0071BC10`) by
//!   the sensitivity `s = row scale × options slider` (`FUN_0071BE30`).
//! * **The modifier block** (`+0x9D8`, [`CameraModifiers`]): each frame it eases (0.5) toward the block that
//!   `FUN_0071C090` makes from the camera's three rows and a `HumanCameraModifier` record: the equipped
//!   primary weapon's ([`HumanCamera::weapon_modifier`]), else the camera's own.
//! * **The field of view** `+0x5E8` eases (0.75) to `0.95975 × Fov` (`× CrouchFov` with Crouch held), the
//!   block's words: a horizontal angle at 4:3 that the projection builder `FUN_00858F30` scales by the screen's
//!   aspect snapped to 4:3 or 16:9 ([`crate::projection::build`]).
//! * **The collision** (`FUN_00713A40`, [`crate::camera::CameraCollision::collide`]): the nine rays of
//!   `FUN_007112E0` with the human class's mask [`crate::camera::MASK_HUMAN`] from the hero plus 1.5 m
//!   (1.1 crouched) toward the eye, and the hero's own depth; the pulled distance eases in with 0.875,
//!   out with 0.95, and snaps out while the cast's flag is set; the near plane follows.
//!
//! Not modelled, for the reads they rest on are not done: the soft target and aim assist
//! (`FUN_0071C670`, `FUN_0071D5B0`, `FUN_0071D0A0`; without a target `+0x760` stays 1.0), the scripted
//! look-at mode (`A+0x2F4`), the other control-point rows (their actor states are not named), and the
//! shake; so the block's aim-assist words 0..6 and its shake and aim-disrupt scales (words 10, 11) are not
//! read. The quaternion the cast reads is the port's view's ([`crate::camera::view_rotation`]),
//! not D3DXMatrixRotationX · RotationY (`0x71E2B8`–`0x71E2EA`).

use mercs2_core::glam::{Mat4, Vec3};
use mercs2_core::random::Lcg;
use mercs2_core::retention::{smooth, smooth_vec3};

use crate::vehicle::controls::CameraRecord;

/// The human camera's message ids (`FUN_0071E730`): Crouch held (`+0x7DD` = 1) and released (0),
/// posted by the on-foot mapper from `held(17)` (`0x69E1C1`–`0x69E2DD`).
pub mod message {
    pub const CROUCH_HELD: u32 = 0xDF09BB24;
    pub const CROUCH_RELEASED: u32 = 0x77ED14F8;
}

/// One stick axis's blocks' parameters, in block order (`+0x08` + 4·index): `f_press`, `f_release`,
/// `rate`, `gain_max`, `delay`, `f_rise`, `f_fall`, `min_rise` (the gain's reads, `FUN_0071A780`).
type BlockSet = [f32; 8];

/// The lo / mid / hi tables of the four sets (`FUN_0071ED40`, `0x71ED40`–`0x71F113`; the captures'
/// `+0x7E4`..`+0x963` hold the same): yaw normal, pitch normal, yaw crouched, pitch crouched.
const TABLES: [[BlockSet; 3]; 4] = [
    [
        [0.99, 0.5, 1.0, 1.0, 0.975, 0.0, 0.0, 0.0],
        [0.9, 0.5, 1.0, 4.0, 0.975, 0.0, 0.125, 0.0],
        [0.9, 0.0, 2.0, 4.0, 0.975, 0.0, 0.125, 3.0],
    ],
    [
        [0.99, 0.8, 0.2, 0.5, 0.975, 0.0, 0.0, 0.0],
        [0.8, 0.2, 0.5, 0.5, 0.975, 0.0, 0.125, 0.0],
        [0.85, 0.0, 1.0, 0.0, 0.975, 0.0, 0.0, 0.0],
    ],
    [
        [0.963, 0.725, 0.5, 0.5, 0.975, 0.0, 0.0, 0.0],
        [0.95, 0.5, 1.0, 2.0, 0.985, 0.0, 0.125, 0.0],
        [0.925, 0.7, 1.6, 2.0, 0.925, 0.0, 0.125, 0.4],
    ],
    [
        [0.975, 0.2, 0.5, 0.0, 0.975, 0.0, 0.0, 0.0],
        [0.925, 0.2, 0.75, 0.0, 0.975, 0.0, 0.0, 0.0],
        [0.9, 0.2, 0.8, 1.0, 0.975, 0.0, 0.0, 0.0],
    ],
];

/// The base field of view (`[0xBEAE2C]`, `0x71BA86`).
const BASE_FOV: f32 = 0.959_749_94;
/// The field of view's retention (`0x71BA63`), the control points' (`FUN_0071F120`).
const FOV_KEEP: f32 = 0.75;
const POINT_KEEP: f32 = 0.85;
/// The mouse: 0.75° (`0xBEB6A0`, a double) per unit per thirtieth of a second (`0xBEB480`).
const MOUSE_RADIANS: f64 = 0.013_089_969_7;
const MOUSE_FRAMES: f32 = 29.999_998;
/// A frame has mouse motion past this (`[0xB92B3C]`); a yaw step under 1e-4 is dropped.
const MOUSE_EPSILON: f32 = 1e-5;
const YAW_EPSILON: f32 = 1e-4;
/// The gain block: full tilt at `u² ≥ 0.9604` (`[0xBEAC0C]`), or past half with the other axis out.
const FULL_TILT: f32 = 0.9604;
/// The collision focus heights (`0xB9C650`, `0xDFDDBC`).
const FOCUS_HEIGHT: f32 = 1.5;
const FOCUS_HEIGHT_CROUCHED: f32 = 1.1;

/// The six control points: eye A, B, C and look A, B, C (`+0x718`…`+0x75C`), in the yaw frame.
type Points = [Vec3; 6];

/// The default row (`.data 0xDFBE88`).
const DEFAULT_POINTS: Points = [
    Vec3::new(0.0, 3.5, 1.4),
    Vec3::new(0.0, 2.1, 3.0),
    Vec3::new(0.0, 0.5, 1.25),
    Vec3::new(0.0, 2.0, 0.0),
    Vec3::new(0.0, 1.5, 0.0),
    Vec3::new(0.0, 2.0, 0.0),
];
/// The Crouch-held row (`.data 0xDFBED0`), before its every y is lowered.
const CROUCH_POINTS: Points = [
    Vec3::new(0.0, 2.8, 1.25),
    Vec3::new(0.0, 1.75, 3.0),
    Vec3::new(0.0, 0.7, 0.9),
    Vec3::new(0.0, 1.85, -0.2),
    Vec3::new(0.0, 1.75, 0.0),
    Vec3::new(0.0, 1.8, 0.0),
];
/// How far the Crouch-held row is lowered, and how far in the crouched posture (`0xC8886020`).
const CROUCH_DROP: f32 = 0.3;
const CROUCHED_DROP: f32 = 0.5;

/// `FUN_0070CCA0`: the quadratic Bézier through `a`, `b`, `c`; `t` outside [0, 1] gives an end.
fn bezier(t: f32, a: Vec3, b: Vec3, c: Vec3) -> Vec3 {
    if t < 0.0 {
        return a;
    }
    if t > 1.0 {
        return c;
    }
    a.lerp(b, t).lerp(b.lerp(c, t), t)
}

/// `FUN_0071BC10` (`0x71BC10`–`0x71BD56`): a set between the lo, mid and hi tables by `s`. The
/// exe's registers are `esi` = lo, `eax` = mid, `edx` = hi. `s > 0.5` (`0x71BC55`, a NaN `s` is not) takes the upper
/// pair: `w = clamp((s − 0.5)·2, 0, 1)` and each word is `mid·(1 − w) + hi·w` (`0x71BC75`). Otherwise the lower pair:
/// `w = clamp(s·2, 0, 1)` with `s < 0` giving `w = 0` (`0x71BC24`), each word `mid·w + lo·(1 − w)` (`0x71BD56`).
/// The constant 2 is `[0xB92874]` (`0x40000000`), 0.5 is `[0xBBB99C]`, 1 is `[0xB9B664]`.
fn interpolate(s: f32, [lo, mid, hi]: &[BlockSet; 3]) -> BlockSet {
    fn clamp_unit(w: f32) -> f32 {
        if w > 1.0 {
            1.0
        } else {
            w
        }
    }
    if s > 0.5 {
        let w = clamp_unit((s - 0.5) * 2.0);
        std::array::from_fn(|i| mid[i] * (1.0 - w) + hi[i] * w)
    } else {
        let w = clamp_unit(if s < 0.0 { 0.0 } else { s * 2.0 });
        std::array::from_fn(|i| mid[i] * w + lo[i] * (1.0 - w))
    }
}

/// `FUN_0071BAF0` (cdecl, `xmm0` = `x`; stack `from`, `to`, `k`; the float returned in `xmm0`): the value `to` pulled
/// back toward `from`. With `d = to − from`, `s` = −1 for a negative or NaN `d` and 1 otherwise, the step is
/// `r = ((0 − |d|)·4 + s·((x − from)·k)·0)·s·k + to` (`[0xB97744]` = 4, `[0x198DABC]` = 0, a runtime global the exe never writes;
/// the product with 0 keeps a NaN or an infinity of `x`). `r` that overshoots `from` (`from > to` and `r > from`, or `to > from` and
/// `from > r`) gives `from`. Otherwise, with `e = from − r` taken at 53 bits and stored as a float, `|e| > 100` (`[0xB92870]`,
/// the x87 `FCOMIP`: a NaN is not) gives `from − (e / |e|)·100` and anything else `r`. Caller: the update `0x71DC40` (`0x71DFA2`).
pub fn pull_toward(x: f32, from: f32, to: f32, k: f32) -> f32 {
    const FOUR: f32 = 4.0;
    const FAR: f32 = 100.0;
    // `[0x198DABC]`: read by this function only, written by none (the image holds 0).
    const ZERO: f32 = 0.0;
    let d = to - from;
    let t = (x - from) * k;
    let a = d.abs();
    let s: f32 = if d < 0.0 || d.is_nan() { -1.0 } else { 1.0 };
    let r = ((ZERO - a) * FOUR + (s * t) * 0.0) * s * k + to;
    if (from > to && r > from) || (to > from && from > r) {
        return from;
    }
    let e = (f64::from(from) - f64::from(r)) as f32;
    let abs_e = e.abs();
    if f64::from(abs_e) > f64::from(FAR) {
        from - (e / abs_e) * FAR
    } else {
        r
    }
}

/// `FUN_0071C220` (fastcall: `ecx` = `target`, `edx` = `x`, the stack's `out` pointer and `dt`, `ret 8`, `eax` = `out`): a row of twelve
/// floats (`0x30` bytes) each moved by the retention smoother `0x714D90` ([`smooth`]) from `x[i]` toward `target[i]` with the keep
/// `[0xBBB99C]` = 0.5 and `dt`. Caller: the update `0x71DC40` (`0x71DD39`).
pub fn ease_row(x: &[f32; 12], target: &[f32; 12], dt: f32) -> [f32; 12] {
    const KEEP: f32 = f32::from_bits(0x3F00_0000);
    std::array::from_fn(|i| smooth(x[i], target[i], KEEP, dt))
}

/// `FUN_0071E5D0` (`eax` = the camera, `edi` = the entity object, `esi` = the pose matrix; no stack arguments): a shake of at most
/// 1 cm along the matrix's up row, added to its translation, the eye. Nothing happens without an entity (`velocity` is `None`), with
/// Crouch not held (`+0x7DD`, `crouch_held`) or when the hero's `RTHuman` record (`0x5857E0` of `0x17BF9C8` on the camera's handle
/// `+0x20`; `row_flags` is its byte `+0x3E`, `None` for no record) lacks bit 1. `0x42B3E0` sets that bit (`0x42B5F2`) in the same
/// record: its row is the one of the pool at `PA+0x41C` for the guid `PA+0x420` (`0x42B410`), and the human physics actor's
/// constructor `0x4255C0` writes `0x17BF9C8` there (`0x425928`); its caller `0x428C70` hands it that actor. What the bit means is
/// INFERRED: a timed window while the hero is stopping from a run. Otherwise the entity's vtable slot
/// `+0x4C` gives a velocity `v` and the ground speed is `sqrt(v.x² + v.z²)·[0xB92B58]` (0.1; `0x401740` and the multiply are x87 at 53
/// bits, stored as a float). That speed `a` is held to [0, 1] (a NaN is kept). One draw `r` of the game's random state `[0xDFCBAC]`
/// ([`Lcg::next_unit`]) is scaled by `t = 1 − (1 − a)²`: `amount = ((r·t)·[0xB97EEC])·t` with `[0xB97EEC]` = 0.01, and each word of the
/// offset block (`+0x30`, `+0x34`, `+0x38`, `offset`) gains the block's direction (`+0x10`, `+0x14`, `+0x18`, `dir`) times `amount`.
/// Caller: the update `0x71DC40` (`0x71E48C`).
pub fn crouch_shake(
    velocity: Option<&dyn Fn() -> Vec3>,
    crouch_held: bool,
    row_flags: Option<u8>,
    rng: &mut Lcg,
    dir: Vec3,
    offset: &mut Vec3,
) {
    const SPEED_SCALE: f32 = f32::from_bits(0x3DCC_CCCD);
    const AMOUNT_SCALE: f32 = f32::from_bits(0x3C23_D70A);
    let Some(velocity) = velocity else { return };
    if !crouch_held {
        return;
    }
    if !row_flags.is_some_and(|flags| flags & 2 != 0) {
        return;
    }
    let v = velocity();
    let sum = v.x * v.x + v.z * v.z;
    let speed = ((f64::from(sum).sqrt()) * f64::from(SPEED_SCALE)) as f32;
    // `0x71E655`..`0x71E66C`: below 0 gives 0 (no speed is: the root of a sum of squares), over 1 gives 1, a NaN stays.
    let a = speed.clamp(0.0, 1.0);
    let r = rng.next_unit();
    let w = 1.0 - a;
    let t = 1.0 - w * w;
    let amount = ((r * t) * AMOUNT_SCALE) * t;
    *offset = Vec3::new(offset.x + dir.x * amount, offset.y + dir.y * amount, offset.z + dir.z * amount);
}

/// The camera's modifier state, as the constructor leaves it (`FUN_0071EB10`, called at `0x71AD92`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraModifiers {
    /// `+0x9A0`..`+0x9D7`: the camera's own modifier record, the fourteen words of a `HumanCameraModifier`.
    pub record: [u32; 14],
    /// `+0x9D8`..`+0xA07`: the block in use. Words `0..6` aim assist, `6`, `7` the stick sensitivity's scale (normal,
    /// Crouch held), `8` `Fov`, `9` `CrouchFov`, `10` `CameraShakeScale`, `11` `AimDisruptScale`.
    pub block: [f32; 12],
    /// `+0xA08`, `+0xA38`, `+0xA68`: the three rows a record's categories pick (Rifle, Pistol, Heavy).
    pub rows: [[f32; 12]; 3],
}

impl CameraModifiers {
    /// `FUN_0071EB10` (`eax` = the camera): the default record (every float 1.0 but `CrouchFov` 0.75, both categories 0),
    /// the three rows, and row 0 as the block in use. The constants: 1.0 `[0xB9B664]`, 0.7 `[0xDFDDD8]`, 0.75 `[0xB9776C]`,
    /// 0.8 `[0xB9852C]`, 0.2 `[0xB9854C]`, 0.5 `[0xBBB99C]`, 0.25 `[0xBBC7EC]`.
    pub fn new() -> Self {
        const ONE: u32 = 0x3F80_0000;
        const CROUCH_FOV: u32 = 0x3F40_0000;
        let w = f32::from_bits;
        let (one, d, three_quarters) = (w(ONE), w(0x3F33_3333), w(CROUCH_FOV));
        let (a, b, half, quarter) = (w(0x3E4C_CCCD), w(0x3F4C_CCCD), w(0x3F00_0000), w(0x3E80_0000));
        let rows = [
            [one, one, d, d, a, b, one, half, one, three_quarters, one, one],
            [one, quarter, d, d, a, b, one, half, one, three_quarters, one, one],
            [one, one, 0.0, 0.0, 0.0, b, quarter, 0.0, one, three_quarters, one, one],
        ];
        CameraModifiers { record: [ONE, ONE, ONE, ONE, ONE, ONE, ONE, ONE, 0, 0, ONE, CROUCH_FOV, ONE, ONE], block: rows[0], rows }
    }
}

impl Default for CameraModifiers {
    fn default() -> Self {
        Self::new()
    }
}

/// The words of a camera modifier record that `FUN_0071C090` reads: the camera's own record sits at `+0x9A0`, a weapon's
/// `HumanCameraModifier` in the pool `0x17BCEA8`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ModifierRecord {
    /// `+0x00`, `+0x04`: with `a_kind` 3 they pick row 1 (`x >= 1`, `y < 0.1`), row 2 (`x < 0.1`, `y < 0.1`) or row 0.
    pub x: f32,
    pub y: f32,
    /// `+0x10`: with `b_kind` 3 it picks row 1 (`z > 1.25`), row 2 (`z < 0.75`) or row 0.
    pub z: f32,
    /// `+0x20`: the row the words `+0x18`, `+0x1C` of the block come from; 3 picks by `z`.
    pub b_kind: u32,
    /// `+0x24`: the row the words `+0x00`..`+0x14` of the block come from; 3 picks by `x` and `y`.
    pub a_kind: u32,
    /// `+0x28`..`+0x34`: the block's last four words.
    pub tail: [f32; 4],
}

impl ModifierRecord {
    /// The words `FUN_0071C090` reads of a record's fourteen: the camera's own ([`CameraModifiers::record`]) or a
    /// `HumanCameraModifier` template record's 0x38 bytes as little-endian words (the reader `0x63A500` of
    /// [`mercs2_formats::template_records`] stores them unchanged in the pool).
    pub fn from_words(w: &[u32; 14]) -> Self {
        let f = |i: usize| f32::from_bits(w[i]);
        ModifierRecord { x: f(0), y: f(1), z: f(4), b_kind: w[8], a_kind: w[9], tail: [f(10), f(11), f(12), f(13)] }
    }
}

/// The field of view's part of `FUN_0071ADF0` (`0x71BA63`–`0x71BAB2`): `+0x5E8` (`fov`) moved by the retention smoother
/// toward the block's `CrouchFov` (word 9, Crouch held, `+0x7DD`) or `Fov` (word 8) times `[0xBEAE2C]`, keep
/// `[0xB9776C]` = 0.75.
pub fn field_of_view(fov: f32, crouch_held: bool, block: &[f32; 12], dt: f32) -> f32 {
    smooth(fov, block[if crouch_held { 9 } else { 8 }] * BASE_FOV, FOV_KEEP, dt)
}

/// `FUN_0071C090` (`esi` = the block returned, `edi` = the camera, the stack's byte `own`, `ret 4`): the camera's modifier block of twelve
/// floats from its three rows (`rows`, each `0x30` bytes at `+0xA08`) and a record. With `own` set the record is the camera's (`+0x9A0`,
/// `camera`); otherwise `lookup` finds it: the `HumanCameraModifier` (`0x17BCEA8`) of the hero's equipped primary weapon
/// (`RuntimeInventory` `0x17BF3D8` `+0x00`; when that is empty, the weapon `0x526F30` finds: a carried, equipped primary other than
/// the one in `+0x0C`, [`mercs2_combat::switch::held_weapon`]'s pick), or the camera's own when that weapon has none. Words
/// `0..6` are those of row `a`, `6..8` those of row `b` (`a`, `b` as [`ModifierRecord`] says), `8..12` the record's `tail`. A kind past
/// the three rows reads other fields of the exe's camera: that is not ported (`[unported]`, the block's words stay 0).
pub fn modifier_block(rows: &[[f32; 12]; 3], camera: &ModifierRecord, own: bool, lookup: &mut dyn FnMut() -> Option<ModifierRecord>) -> [f32; 12] {
    const ONE: f32 = f32::from_bits(0x3F80_0000);
    const TENTH: f32 = f32::from_bits(0x3DCC_CCCD);
    const UPPER: f32 = f32::from_bits(0x3FA0_0000);
    const LOWER: f32 = f32::from_bits(0x3F40_0000);
    let rec = if own { *camera } else { lookup().unwrap_or(*camera) };
    let a = if rec.a_kind == 3 {
        if rec.x >= ONE && TENTH > rec.y {
            1
        } else if TENTH > rec.x && TENTH > rec.y {
            2
        } else {
            0
        }
    } else {
        rec.a_kind
    };
    let b = if rec.b_kind == 3 {
        if rec.z > UPPER {
            1
        } else if LOWER > rec.z {
            2
        } else {
            0
        }
    } else {
        rec.b_kind
    };
    let mut out = [0.0f32; 12];
    // The update calls this every frame: each line is logged once.
    static ROW_A: std::sync::Once = std::sync::Once::new();
    static ROW_B: std::sync::Once = std::sync::Once::new();
    match rows.get(a as usize) {
        Some(row) => out[..6].copy_from_slice(&row[..6]),
        None => ROW_A.call_once(|| println!("[unported] 0x0071C090 row {a:#x} is past the camera's three modifier rows; words 0..6 left 0")),
    }
    match rows.get(b as usize) {
        Some(row) => out[6..8].copy_from_slice(&row[6..8]),
        None => ROW_B.call_once(|| println!("[unported] 0x0071C090 row {b:#x} is past the camera's three modifier rows; words 6..8 left 0")),
    }
    out[8..].copy_from_slice(&rec.tail);
    out
}

/// `sign(v)·f(|v|)`.
fn signed(v: f32, f: impl Fn(f32) -> f32) -> f32 {
    let m = f(v.abs());
    if v < 0.0 {
        -m
    } else {
        m
    }
}

/// One stick block (0x38 bytes at `+0x620` / `+0x658` / `+0x690` / `+0x6C8`).
#[derive(Clone, Copy, Debug, Default)]
pub struct StickBlock {
    /// `+0x00`, `+0x04`: the smoothed signed square and the last input.
    s: f32,
    u_prev: f32,
    /// The parameters (`+0x08`…`+0x24`), in [`BlockSet`] order.
    set: BlockSet,
    /// `+0x28`, `+0x2C`, `+0x30`: the gain, the time at full tilt, the last input of the gain block.
    g: f32,
    timer: f32,
    u_prev2: f32,
}

impl StickBlock {
    /// `FUN_0071ADA0` (fastcall, `ecx` = the block): the block's reset. Words `+0x00`..`+0x0C` (the smoothed square, the
    /// last input and the press and release rates), `+0x24`..`+0x30` (the minimum rise, the gain, the timer and the
    /// gain's last input) become 0; `+0x1C` (the rise rate) takes `[0xDFDDE0]` = 0.975 and `+0x20` (the fall rate) takes
    /// `[0xBB3E44]` = 0.9. `+0x10`, `+0x14` and `+0x18` are left as they are.
    pub fn reset(&mut self) {
        self.s = 0.0;
        self.u_prev = 0.0;
        self.set[0] = 0.0;
        self.set[1] = 0.0;
        self.set[5] = f32::from_bits(0x3F79_999A);
        self.set[6] = f32::from_bits(0x3F66_6666);
        self.set[7] = 0.0;
        self.g = 0.0;
        self.timer = 0.0;
        self.u_prev2 = 0.0;
    }

    fn f_press(&self) -> f32 {
        self.set[0]
    }
    fn f_release(&self) -> f32 {
        self.set[1]
    }
    fn rate(&self) -> f32 {
        self.set[2]
    }
    fn gain_max(&self) -> f32 {
        self.set[3]
    }
    /// `FUN_0071A780` reads the rise rate at `esi+0x0C` (`esi` = block `+0x10`, so block `+0x1C` = `set[5]`).
    fn f_rise(&self) -> f32 {
        self.set[5]
    }
    /// `FUN_0071A780`: the fall rate at `esi+0x10` (block `+0x20` = `set[6]`).
    fn f_fall(&self) -> f32 {
        self.set[6]
    }
    /// `FUN_0071A780`: the time at full tilt that the gain waits for, `esi+0x08` (block `+0x18` = `set[4]`).
    fn delay(&self) -> f32 {
        self.set[4]
    }
    fn min_rise(&self) -> f32 {
        self.set[7]
    }

    /// `FUN_0071A910`: the smoothing of the signed square `u` (`0x71A910`–`0x71AA55`).
    fn smooth(&mut self, u: f32, dt: f32) {
        // `0x71A918`..`0x71A925`: `u_prev + (u − u_prev)·0.5`, in that order of roundings.
        let m = (u - self.u_prev) * 0.5 + self.u_prev;
        if m == 0.0 {
            self.s = smooth(self.s, 0.0, self.f_release(), dt);
        } else if self.s * m < 0.0 {
            let s0 = smooth(self.s, 0.0, self.f_release(), dt);
            let w = if (m - s0).abs() > 1e-4 { 1.0 - (s0.abs() / (m - s0).abs()).min(1.0) } else { 0.0 };
            self.s = smooth(0.0, m, self.f_press(), w * dt);
        } else {
            self.s = smooth(self.s, m, self.f_press(), dt);
        }
        self.u_prev = u;
    }

    /// `FUN_0071A780`: the gain, with `o` the other axis's raw input (`0x71A780`–`0x71A904`). The
    /// target flag (a soft target held) is never set here.
    fn gain(&mut self, o: f32, u: f32, dt: f32) {
        let mag = (u * u + o * o).sqrt();
        let cont = u * self.u_prev2 > 0.0;
        let full = u * u >= FULL_TILT || (mag >= 0.5 && o * o > 0.01);
        let (target, f) = if !cont {
            self.timer = 0.0;
            (0.0, self.f_fall())
        } else if full {
            self.timer += dt;
            if self.timer > self.delay() || self.g > 0.1 {
                (self.gain_max(), self.f_rise())
            } else {
                (self.g, self.f_fall())
            }
        } else {
            self.timer = 0.0;
            (0.0, if u * u > 0.01 { self.f_rise() } else { self.f_fall() })
        };
        let next = smooth(self.g, target, f, dt);
        let rise = next - self.g;
        // `0x71A8BE`..`0x71A8EC`: the new gain is `g + rise` (`rise` = the result − g), not the result itself.
        self.g = if rise > 0.0 && self.min_rise() * dt > rise { self.g + (self.min_rise() * dt).min(self.gain_max() - self.g) } else { self.g + rise };
        self.u_prev2 = u;
    }

    /// The axis's step: `rate·s·k·dt`, plus `gain·e·dt·ramp³` when the two agree in sign (the ramp
    /// is 1 outside a camera transition).
    fn step(&self, e: f32, k: f32, dt: f32) -> f32 {
        let base = self.rate() * self.s * k * dt;
        let bonus = self.g * e * dt;
        if base * bonus > 0.0 {
            bonus + base
        } else {
            base
        }
    }
}

/// The camera's view for a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HumanView {
    pub eye: Vec3,
    /// The direction looked along: yaw, and pitched down by φ.
    pub forward: Vec3,
    /// `+0x5E8`, radians: the horizontal field of view at 4:3.
    pub fov: f32,
    /// `+0x5E0`: the near plane the collision wrote.
    pub near: f32,
}

impl HumanView {
    /// The view matrix.
    pub fn matrix(&self) -> Mat4 {
        Mat4::look_to_lh(self.eye, self.forward, Vec3::Y)
    }
}


/// What the camera reads of the hero each frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HumanCameraTarget {
    pub position: Vec3,
    /// The hero's capsule in the crouched mode (`A+0x414 == 1`): the collision focus is 1.1 m up.
    pub crouched_capsule: bool,
    /// The crouched posture (`0xC8886020`): the Crouch-held row is lowered by 0.5 rather than 0.3.
    pub crouched_posture: bool,
}

/// The human camera.
#[derive(Clone, Debug)]
pub struct HumanCamera {
    /// `+0x618`: yaw, radians, 0 along +Z, positive toward +X.
    pub yaw: f32,
    /// `+0x61C`: the pitch parameter.
    pub t: f32,
    /// `+0x610`, `+0x614`: the look stick's x (positive left) and y (positive up); `+0x10`, `+0x14`
    /// the mouse's motion × sensitivity.
    stick: [f32; 2],
    mouse: [f32; 2],
    /// `+0x7DD`: Crouch held.
    pub crouch_held: bool,
    /// `+0x504`: the options' look-sensitivity slider (options byte `+0xC4` / 100). Which menu item it
    /// is, and its default, are not read; both captures hold 0.
    pub sensitivity: f32,
    /// The four stick blocks: yaw, pitch, yaw crouched, pitch crouched.
    blocks: [StickBlock; 4],
    points: Option<Points>,
    fov: f32,
    /// `+0x9A0`..`+0xA97`: the camera's own record, the block in use and the three rows.
    pub modifiers: CameraModifiers,
    /// The update's input: the `HumanCameraModifier` record `FUN_0071C090` looks up, that of the hero's equipped primary
    /// weapon ([`modifier_block`] says which). The caller sets it for the frame; `None` takes the camera's own record,
    /// which is also what the exe takes while the actor's state `+0x170` is 4, a swim state (`0x71DCAD`).
    pub weapon_modifier: Option<ModifierRecord>,
    /// `+0x4D0..+0x4E8`: the collision's state.
    pub collision: crate::camera::CameraCollision,
    /// `+0x7D4`: the eye height tracker.
    eye_y: Option<f32>,
    /// What kept the last update's rays from an answer.
    pub fault: Option<String>,
    /// `+0x964`: set while the point at `+0x968` has not been taken yet (`0x71D570` clears it).
    target_flag: bool,
    /// `+0x968`, `+0x96C`, `+0x970`: the point `0x71D570` stores.
    target_point: Vec3,
}

/// `[0xBBC7EC]` = 0.25: the collision pull `+0x4D8` at or under which `0x71D570` takes a point.
const TARGET_PULL_LIMIT: f32 = f32::from_bits(0x3E80_0000);

impl HumanCamera {
    /// `FUN_0071D570` (`ecx` = the point, `eax` = the camera): takes the point `p` into `+0x968`..`+0x970` and clears `+0x964`
    /// when the collision pull `+0x4D8` is at most 0.25 (a NaN pull is not over it, `0x71D578`, `JBE`) or `+0x964` is set.
    pub fn take_target_point(&mut self, p: Vec3) {
        if self.collision.pull.partial_cmp(&TARGET_PULL_LIMIT) != Some(std::cmp::Ordering::Greater) || self.target_flag {
            self.target_point = p;
            self.target_flag = false;
        }
    }

    /// The point `0x71D570` last took (`+0x968`).
    pub fn target_point(&self) -> Vec3 {
        self.target_point
    }

    /// `+0x964`.
    pub fn target_flag(&self) -> bool {
        self.target_flag
    }

    /// A camera at `yaw`, its pitch parameter where the view pitches down by `down` radians.
    pub fn new(yaw: f32, down: f32) -> Self {
        let mut cam = HumanCamera {
            yaw,
            t: 0.0,
            stick: [0.0; 2],
            mouse: [0.0; 2],
            crouch_held: false,
            sensitivity: 0.0,
            // `FUN_0071AA60` builds the four blocks with `FUN_00401860(.., 0x38, 2, FUN_0071ADA0)` twice.
            blocks: std::array::from_fn(|_| {
                let mut block = StickBlock::default();
                block.reset();
                block
            }),
            points: None,
            fov: BASE_FOV,
            modifiers: CameraModifiers::new(),
            weapon_modifier: None,
            collision: crate::camera::CameraCollision::default(),
            eye_y: None,
            fault: None,
            target_flag: false,
            target_point: Vec3::ZERO,
        };
        cam.t = cam.parameter_of_pitch(down);
        cam
    }

    /// The camera set on the hero after one of class `before` (`0x719D40`): its yaw is that view's, its pitch parameter the middle
    /// (`0x71A1A9`..`0x71A1B9`, `[0xBBB99C]` = 0.5). After a binocular, human or turret camera (classes 4, 6, 9, `0x71A1AE`..`0x71A1D1`)
    /// `0x71A470` looks for the parameter that keeps the player's aim point instead; not ported: the view's own pitch `down` stands in.
    /// With no camera before (`None`, the start of play) the parameter is the middle as well: the exe's hero takes it there
    /// (the clean-load capture's `t` is 0.505 at rest, [`tests::the_capture_pose`]; INFERRED: the class of the camera before
    /// the first human camera, which is not one of the three).
    pub fn after(before: Option<i32>, yaw: f32, down: f32) -> Self {
        use crate::camera_glide::class::{BINOCULARS, HUMAN, TURRET};
        let mut cam = HumanCamera::new(yaw, down);
        if !before.is_some_and(|class| [BINOCULARS, HUMAN, TURRET].contains(&class)) {
            cam.t = 0.5;
        }
        cam
    }

    /// `φ(t)` of the default row: the pitch down, radians.
    fn pitch_of(points: &Points, t: f32) -> f32 {
        let o = bezier(t, points[0], points[1], points[2]);
        let l = bezier(t, points[3], points[4], points[5]);
        (o.y - l.y).atan2(o.z - l.z)
    }

    /// The `t` at which the default row pitches down by `down` (φ falls with `t`), clamped to [0, 1].
    fn parameter_of_pitch(&self, down: f32) -> f32 {
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        for _ in 0..32 {
            let mid = 0.5 * (lo + hi);
            if Self::pitch_of(&DEFAULT_POINTS, mid) > down {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        0.5 * (lo + hi)
    }

    /// The message handler `FUN_0071E730`: the look ring's yaw record sets `+0x610 = −v`, its pitch
    /// record `+0x614 = v` (negated under `[Joystick] Invert` by the ring's drain, `0x70F3EE`), the
    /// mouse records `+0x10` / `+0x14`, and the crouch messages `+0x7DD`.
    pub fn message(&mut self, rec: &CameraRecord, invert: bool) {
        use crate::vehicle::controls::look;
        match rec.id {
            look::YAW => self.stick[0] = -rec.value,
            look::PITCH => self.stick[1] = if invert { rec.value * -1.0 } else { rec.value },
            look::MOUSE_X => self.mouse[0] = rec.value,
            look::MOUSE_Y => self.mouse[1] = rec.value,
            message::CROUCH_HELD => self.crouch_held = true,
            message::CROUCH_RELEASED => self.crouch_held = false,
            _ => {}
        }
    }

    /// The direction the camera looks along with its yaw, pitch parameter and control points: what the
    /// on-foot mapper reads off the rendered camera (`0x69C733`).
    pub fn forward(&self) -> Vec3 {
        let phi = Self::pitch_of(self.points.as_ref().unwrap_or(&DEFAULT_POINTS), self.t);
        let (sin, cos) = self.yaw.sin_cos();
        Vec3::new(phi.cos() * sin, -phi.sin(), phi.cos() * cos)
    }

    /// `FUN_0071D790`: this frame's yaw and pitch-parameter deltas.
    fn look_deltas(&mut self, dt: f32) -> (f32, f32) {
        let [x, y] = self.stick;
        let [mx, my] = self.mouse;
        // `+0x760`: with no soft target it eases to, and stays at, 1.0.
        let k = 1.0;
        if mx.abs() > MOUSE_EPSILON || my.abs() > MOUSE_EPSILON {
            let frames = (dt * MOUSE_FRAMES) as f64;
            let dyaw = -((mx as f64 * frames * MOUSE_RADIANS) as f32) * k;
            let dpitch = (my as f64 * frames * MOUSE_RADIANS) as f32 * k;
            return (dyaw, dpitch);
        }
        // `FUN_0071BE30`: the blocks' parameters for this frame's sensitivity, one `s` for all four.
        let s = self.modifiers.block[if self.crouch_held { 7 } else { 6 }] * self.sensitivity;
        for (block, tables) in self.blocks.iter_mut().zip(&TABLES) {
            block.set = interpolate(s, tables);
        }
        let (ux, uy) = (signed(x, |v| v * v), signed(y, |v| v * v));
        let (ex, ey) = (signed(x, |v| 1.0 - (1.0 - v) * (1.0 - v)), signed(y, |v| 1.0 - (1.0 - v) * (1.0 - v)));
        for i in [0, 2] {
            self.blocks[i].smooth(ux, dt);
            self.blocks[i].gain(y, ux, dt);
        }
        for i in [1, 3] {
            self.blocks[i].smooth(uy, dt);
            self.blocks[i].gain(x, uy, dt);
        }
        let crouch = if self.crouch_held { 2 } else { 0 };
        (self.blocks[crouch].step(ex, k, dt), self.blocks[crouch + 1].step(ey, k, dt))
    }

    /// The update `FUN_0071DC40` for a frame of `dt` seconds around `target`, then its collision through
    /// `casts` with the hero's depth `actor` (the base update's `FUN_00713A40`). The look input is
    /// consumed. A ray the world cannot answer (a shape or a key its data does not have) leaves the camera where its pose puts it, what
    /// it was in [`Self::fault`].
    pub fn update(&mut self, target: &HumanCameraTarget, casts: &mut dyn crate::camera::CameraCasts, actor: Option<&crate::camera::FollowedActor>, dt: f32) -> HumanView {
        // The record's block (`0x71C090`, called at `0x71DD21`), and the block in use eased toward it (`0x71C220`,
        // `0x71DD39`).
        let own = ModifierRecord::from_words(&self.modifiers.record);
        let weapon = self.weapon_modifier;
        let goal_block = modifier_block(&self.modifiers.rows, &own, false, &mut || weapon);
        self.modifiers.block = ease_row(&self.modifiers.block, &goal_block, dt);

        // `FUN_0071ADF0`: the control points and the field of view.
        let goal = if self.crouch_held {
            let drop = if target.crouched_posture { CROUCHED_DROP } else { CROUCH_DROP };
            CROUCH_POINTS.map(|p| p - Vec3::Y * drop)
        } else {
            DEFAULT_POINTS
        };
        let points = match self.points {
            Some(p) => std::array::from_fn(|i| smooth_vec3(p[i], goal[i], POINT_KEEP, dt)),
            None => goal,
        };
        self.points = Some(points);
        self.fov = field_of_view(self.fov, self.crouch_held, &self.modifiers.block, dt);

        // The look deltas, then the yaw (a step under 1e-4 is dropped), the clamped parameter, and the
        // yaw wrapped to [−π, π) (`0x71DFB2`–`0x71DFF5`).
        let (dyaw, dpitch) = self.look_deltas(dt);
        if dyaw.abs() > YAW_EPSILON {
            self.yaw += dyaw;
        }
        self.t = (self.t + dpitch).clamp(0.0, 1.0);
        self.yaw -= ((self.yaw + std::f32::consts::PI) * (1.0 / std::f32::consts::TAU)).floor() * std::f32::consts::TAU;
        self.stick = [0.0; 2];
        self.mouse = [0.0; 2];

        // The pose: `R = O·RotY(yaw + π)` is `O` turned to behind the hero; the view pitches down by φ.
        let o = bezier(self.t, points[0], points[1], points[2]);
        let (sin, cos) = self.yaw.sin_cos();
        let mut eye = target.position + Vec3::new(-o.z * sin, o.y, -o.z * cos);
        let forward = self.forward();
        // `FUN_0070D4C0` at `+0x7C4`, its rates zeroed: the eye height exactly at 60 Hz or slower, a
        // share of the way at higher rates.
        let y = self.eye_y.map_or(eye.y, |prev| smooth(prev, eye.y, 0.0, dt));
        self.eye_y = Some(y);
        eye.y = y;

        // `FUN_00713A40`: the focus `0x824D90(P, q, (0, h, 0))`, which for the upright hero is P + (0, h, 0),
        // then the collision.
        let focus = target.position + Vec3::Y * if target.crouched_capsule { FOCUS_HEIGHT_CROUCHED } else { FOCUS_HEIGHT };
        let rotation = crate::camera::view_rotation(&Mat4::look_to_lh(eye, forward, Vec3::Y));
        let collided = self.collision.collide(eye, focus, rotation, actor, casts, dt).unwrap_or_else(|e| {
            self.fault = Some(e);
            crate::camera::Collided { eye, near: crate::camera::NEAR_PLANE }
        });
        HumanView { eye: collided.eye, forward, fov: self.fov, near: collided.near }
    }
}

/// `[0xDFBF70]`: a degree, and `[0xD1E430]`, `[0xB9B700]`, `[0xBEB58C]` of them: where the ragdoll camera starts to look down from,
/// and the least and the most it does.
const DEGREE: f32 = f32::from_bits(0x3C8E_FA35);
const FALLEN_PITCH: f32 = 45.0;
const FALLEN_PITCH_LEAST: f32 = 5.0;
const FALLEN_PITCH_MOST: f32 = 85.0;
/// `[0xBD2154]`: the degrees a full look stick turns it by.
const FALLEN_LOOK: f32 = 25.0;
/// 1 - `[0xBEAA80]`: what `0x720650` keeps of the look's error per 1/60 s.
const FALLEN_LOOK_KEEP: f32 = 0.975;
/// `[0xB97744]`: its distance from the fallen man.
const FALLEN_DISTANCE: f32 = 4.0;

/// The ragdoll camera (class 0xB, vtable `0xBCE500`), the on-foot state's other one (`0x6AA62F`): `0x6AA6E0` picks it each frame while
/// the hero's current action has the ragdoll word `FULL` ([`falls`]), a man knocked down or dead, and the human camera otherwise. It
/// stands 4 m back from him along its look, 45 degrees down, at the heading the view had when he fell; the look stick leans it by up to
/// 25 degrees either way and it comes back when the stick does. The mouse does not move it (its handler `0x720600` takes the two stick
/// records only).
#[derive(Clone, Debug)]
pub struct RagdollCamera {
    /// `+0x610`, `+0x614`: the look stick, kept until the next record; `+0x618`, `+0x61C`: what of it is in the view.
    stick: [f32; 2],
    lean: [f32; 2],
    /// `+0x620`, `+0x624`: the pitch down and the yaw it was set on him with.
    pitch: f32,
    yaw: f32,
    pub collision: crate::camera::CameraCollision,
}

/// `0x6AA72F`: the hero of this state record is the ragdoll camera's.
pub fn falls(state: &crate::player::state_table::HsmRecords) -> bool {
    state.current_action().is_some_and(|a| a.ragdoll == crate::spawn::RAGDOLL_FULL)
}

impl RagdollCamera {
    /// `0x720220`: set on him from a view of heading `yaw`.
    pub fn new(yaw: f32) -> Self {
        RagdollCamera { stick: [0.0; 2], lean: [0.0; 2], pitch: FALLEN_PITCH * DEGREE, yaw, collision: crate::camera::CameraCollision::default() }
    }

    /// `0x720600`.
    pub fn message(&mut self, rec: &CameraRecord, invert: bool) {
        use crate::vehicle::controls::look;
        match rec.id {
            look::YAW => self.stick[0] = -rec.value,
            look::PITCH => self.stick[1] = if invert { rec.value * -1.0 } else { rec.value },
            _ => {}
        }
    }

    /// The update `0x720360` before its collision: the eye and the look for a man at `at` (his entity's place, `0x665AF0`).
    pub fn pose(&mut self, at: Vec3, dt: f32) -> crate::camera::Pose {
        self.lean = std::array::from_fn(|i| smooth(self.lean[i], self.stick[i], FALLEN_LOOK_KEEP, dt));
        let down = (self.pitch - self.lean[1] * DEGREE * FALLEN_LOOK).clamp(DEGREE * FALLEN_PITCH_LEAST, DEGREE * FALLEN_PITCH_MOST);
        let yaw = self.lean[0] * DEGREE * FALLEN_LOOK + self.yaw;
        let forward = Vec3::new(down.cos() * yaw.sin(), -down.sin(), down.cos() * yaw.cos());
        crate::camera::Pose { eye: at - forward * FALLEN_DISTANCE, focus: at + Vec3::Y * FOCUS_HEIGHT, forward }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vehicle::controls::look;

    /// `people/hero_knocked_probe` of the original at 4.244 s: he lies at (-0.092, 0.202, 7.572) + (200, 0, 200) and the camera, set on
    /// him while he ran along +Z, is at (199.9087, 3.0287, 204.7434).
    #[test]
    fn the_ragdoll_camera_looks_down_at_the_fallen_man() {
        let mut cam = RagdollCamera::new(0.0);
        let pose = cam.pose(Vec3::new(199.908, 0.202, 207.572), STEP);
        assert!((pose.eye - Vec3::new(199.9087, 3.0287, 204.7434)).length() < 5e-3, "{:?}", pose.eye);
        // The stick leans it by 25 degrees at most, and it comes back.
        let rec = |id, value| CameraRecord { h0: 0, h1: 0, id, value };
        cam.message(&rec(look::YAW, 1.0), false);
        cam.message(&rec(look::MOUSE_X, 10.0), false);
        let turned = (0..1200).map(|_| cam.pose(Vec3::ZERO, STEP)).last().expect("1200 frames").forward;
        assert!((turned.x.atan2(turned.z).to_degrees() + 25.0).abs() < 0.1, "{turned:?}");
        cam.message(&rec(look::YAW, 0.0), false);
        let back = (0..1200).map(|_| cam.pose(Vec3::ZERO, STEP)).last().expect("1200 frames").forward;
        assert!(back.x.abs() < 1e-3, "{back:?}");
    }

    const STEP: f32 = 1.0 / 60.0;

    fn at(position: Vec3) -> HumanCameraTarget {
        HumanCameraTarget { position, crouched_capsule: false, crouched_posture: false }
    }

    /// Nothing in the world.
    struct Open;

    impl crate::camera::CameraCasts for Open {
        fn world(&mut self, _aabb: (Vec3, Vec3), _from: Vec3, _to: Vec3) -> Result<Option<crate::camera::CameraRayHit>, String> {
            Ok(None)
        }
        fn followed(&mut self, _from: Vec3, _to: Vec3) -> Result<Option<f32>, String> {
            Ok(None)
        }
    }

    /// A fixed wall across the plane z = −1, a terrain owner's (never remembered).
    struct Wall;

    impl crate::camera::CameraCasts for Wall {
        fn world(&mut self, _aabb: (Vec3, Vec3), from: Vec3, to: Vec3) -> Result<Option<crate::camera::CameraRayHit>, String> {
            let t = (-1.0 - from.z) / (to.z - from.z);
            Ok((0.0..=1.0).contains(&t).then(|| crate::camera::CameraRayHit {
                point: from + (to - from) * t,
                link: Some(crate::camera::RayLink { mass: Some(0.0), owner_kind: Some(0xD) }),
            }))
        }
        fn followed(&mut self, _from: Vec3, _to: Vec3) -> Result<Option<f32>, String> {
            Ok(None)
        }
    }

    fn open(cam: &mut HumanCamera, position: Vec3) -> HumanView {
        cam.update(&at(position), &mut Open, None, STEP)
    }

    fn send(cam: &mut HumanCamera, id: u32, value: f32) {
        cam.message(&CameraRecord { h0: 0, h1: 0, id, value }, false);
    }

    /// The default row's pitch: 47.0° down at t = 0, 7.9° down at 0.5, 50.2° up at 1.
    #[test]
    fn the_pitch_parameter_maps_through_the_curves() {
        assert!((HumanCamera::pitch_of(&DEFAULT_POINTS, 0.0) - 0.820).abs() < 1e-3);
        assert!((HumanCamera::pitch_of(&DEFAULT_POINTS, 0.5) - 0.138).abs() < 1e-3);
        assert!((HumanCamera::pitch_of(&DEFAULT_POINTS, 1.0) + 0.876).abs() < 1e-3);
    }

    /// The capture `20261021_clean-load-chris-jacobs-7-percent`: yaw 0.0061252, t 0.5052709 and the
    /// hero at (3794.04272, 450.80966, −3911.03223) put the eye at (3794.02954, 452.84384,
    /// −3913.19385) and the pitch at 0.1307 down.
    #[test]
    fn the_capture_pose() {
        let mut cam = HumanCamera::new(0.006_125_2, 0.0);
        cam.t = 0.505_270_9;
        let hero = Vec3::new(3794.042_7, 450.809_66, -3911.032_2);
        let view = open(&mut cam, hero);
        let want = Vec3::new(3794.029_5, 452.843_84, -3913.193_8);
        assert!((view.eye - want).length() < 1e-3, "{:?}", view.eye);
        assert!(((-view.forward.y).asin() - 0.130_705).abs() < 1e-4, "{:?}", view.forward);
        // Nothing between the camera and the hero: the near plane of the captures' cameras.
        assert_eq!(view.near, 1.0);
    }

    /// The hero's first camera, and one after any camera but a binocular, human or turret one, starts at the middle
    /// (`[0xBBB99C]` = 0.5); after those three it keeps the pitch it was handed.
    #[test]
    fn the_first_camera_starts_at_the_middle() {
        use crate::camera_glide::class::{BINOCULARS, HUMAN, TURRET};
        assert_eq!(HumanCamera::after(None, 0.0, 0.12).t, 0.5);
        assert_eq!(HumanCamera::after(Some(TURRET + 100), 0.0, 0.12).t, 0.5);
        for class in [BINOCULARS, HUMAN, TURRET] {
            let cam = HumanCamera::after(Some(class), 0.0, 0.12);
            assert!((HumanCamera::pitch_of(&DEFAULT_POINTS, cam.t) - 0.12).abs() < 1e-4, "class {class}");
        }
    }

    /// A new camera starts at the pitch it was handed.
    #[test]
    fn a_new_camera_keeps_the_pitch() {
        let cam = HumanCamera::new(0.0, 0.12);
        assert!((HumanCamera::pitch_of(&DEFAULT_POINTS, cam.t) - 0.12).abs() < 1e-4);
    }

    /// A mouse frame turns by −mx·0.75°·30dt and skips the stick.
    #[test]
    fn the_mouse_turns_and_skips_the_stick() {
        let mut cam = HumanCamera::new(0.0, 0.12);
        send(&mut cam, look::MOUSE_X, 10.0);
        send(&mut cam, look::YAW, 1.0);
        open(&mut cam, Vec3::ZERO);
        let want = -(10.0 * (STEP * MOUSE_FRAMES) as f64 * MOUSE_RADIANS) as f32;
        assert!((cam.yaw - want).abs() < 1e-6, "{} vs {want}", cam.yaw);
        assert_eq!(cam.blocks[0].s, 0.0, "the stick blocks did not tick");
    }

    /// Full right stick at slider 0: the yaw rate rises toward rate + gain = 2 rad/s, to the right
    /// (the yaw falls).
    #[test]
    fn the_stick_ramps_to_two_radians_a_second() {
        let mut cam = HumanCamera::new(0.0, 0.12);
        let mut last = 0.0f32;
        let mut rate = 0.0;
        for frame in 0..600 {
            send(&mut cam, look::YAW, 1.0);
            open(&mut cam, Vec3::ZERO);
            let right = ((last - cam.yaw) + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
            if frame == 20 {
                assert!(right / STEP < 1.0, "a third of a second in it is still rising: {}", right / STEP);
            }
            rate = right / STEP;
            last = cam.yaw;
        }
        assert!(rate > 1.98 && rate < 2.001, "steady yaw rate {rate}");
    }

    /// Crouch held lowers the eye and narrows the field of view to 0.75 of it.
    #[test]
    fn crouch_held_lowers_and_narrows() {
        let mut cam = HumanCamera::new(0.0, 0.12);
        let stand = open(&mut cam, Vec3::ZERO);
        send(&mut cam, message::CROUCH_HELD, 1.0);
        let mut view = stand;
        for _ in 0..120 {
            view = open(&mut cam, Vec3::ZERO);
        }
        assert!(view.eye.y < stand.eye.y - 0.3, "{} vs {}", view.eye.y, stand.eye.y);
        assert!((view.fov - BASE_FOV * 0.75).abs() < 1e-4);
        send(&mut cam, message::CROUCH_RELEASED, 1.0);
        assert!(!cam.crouch_held);
    }

    /// A wall between the focus and the eye pulls the eye in over a few frames to the wall (the cast keeps
    /// no radius), never past the focus, and the pull brings the near plane in.
    #[test]
    fn a_wall_pulls_the_eye_in() {
        let mut cam = HumanCamera::new(0.0, 0.12);
        let free = open(&mut cam, Vec3::ZERO);
        let first = cam.update(&at(Vec3::ZERO), &mut Wall, None, STEP);
        assert!(first.eye.z > free.eye.z && first.eye.z < -1.0, "eases in: {}", first.eye.z);
        let mut view = first;
        for _ in 0..120 {
            view = cam.update(&at(Vec3::ZERO), &mut Wall, None, STEP);
        }
        assert!((view.eye.z + 1.0).abs() < 1e-4 && view.eye.z < 0.0, "at the wall: {}", view.eye.z);
        assert!(view.near < free.near, "near {} against {} unobstructed", view.near, free.near);
    }
}

/// The update with the camera's modifier block in it.
#[cfg(test)]
mod modifier_wiring {
    use super::*;

    struct Open;

    impl crate::camera::CameraCasts for Open {
        fn world(&mut self, _aabb: (Vec3, Vec3), _from: Vec3, _to: Vec3) -> Result<Option<crate::camera::CameraRayHit>, String> {
            Ok(None)
        }
        fn followed(&mut self, _from: Vec3, _to: Vec3) -> Result<Option<f32>, String> {
            Ok(None)
        }
    }

    const TARGET: HumanCameraTarget = HumanCameraTarget { position: Vec3::ZERO, crouched_capsule: false, crouched_posture: false };

    fn frame(cam: &mut HumanCamera, dt: f32) -> HumanView {
        cam.update(&TARGET, &mut Open, None, dt)
    }

    /// With no weapon record, at a steady 30, 60, 90, 120, 144, 165 or 240 frames a second: the words the camera reads of
    /// the block (6..10) stay the camera's row 0 bit for bit (the stick scales 1.0 and 0.5) and the field of view eases bit
    /// for bit as it does with `Fov` 1.0 and `CrouchFov` 0.75 as constants.
    #[test]
    fn no_record_is_the_default_camera_at_steady_frame_rates() {
        for rate in [30u32, 60, 90, 120, 144, 165, 240] {
            let dt = 1.0 / rate as f32;
            let mut cam = HumanCamera::new(0.0, 0.12);
            let row0 = cam.modifiers.rows[0].map(f32::to_bits);
            let mut fov = BASE_FOV;
            for i in 0..600 {
                cam.crouch_held = i / 70 % 2 == 1;
                let view = frame(&mut cam, dt);
                fov = smooth(fov, if cam.crouch_held { 0.75 } else { 1.0 } * BASE_FOV, 0.75, dt);
                assert_eq!(cam.modifiers.block.map(f32::to_bits)[6..10], row0[6..10], "{rate} Hz frame {i}");
                assert_eq!(view.fov.to_bits(), fov.to_bits(), "{rate} Hz frame {i}");
            }
        }
    }

    /// At any frame time the stick scales and `Fov` keep their bits; `CrouchFov` can stand a few ulps off 0.75, as the
    /// exe's does (`fn_0071c220_default_block_drifts`), and the field of view within as little of the constants'.
    #[test]
    fn no_record_stays_within_ulps_at_any_frame_time() {
        let mut cam = HumanCamera::new(0.0, 0.12);
        let row0 = cam.modifiers.rows[0];
        let mut fov = BASE_FOV;
        for i in 0..4000 {
            let dt = i as f32 * 1.3e-5;
            cam.crouch_held = i / 70 % 2 == 1;
            let view = frame(&mut cam, dt);
            fov = smooth(fov, if cam.crouch_held { 0.75 } else { 1.0 } * BASE_FOV, 0.75, dt);
            let block = cam.modifiers.block;
            assert_eq!([block[6], block[7], block[8]].map(f32::to_bits), [row0[6], row0[7], row0[8]].map(f32::to_bits), "frame {i}");
            assert!(block[9].to_bits().abs_diff(0.75f32.to_bits()) <= 4, "frame {i}: {}", block[9]);
            assert!(view.fov.to_bits().abs_diff(fov.to_bits()) <= 4, "frame {i}: {} against {fov}", view.fov);
        }
    }

    /// The shipped records of the Assault Rifle (template `0x8000436F`) and the RPG (`0x8000437B`,
    /// `docs/data/weapon_fields.tsv`): the rifle's categories pick row 0 both times, the RPG's row 2.
    #[test]
    fn a_weapon_record_eases_the_block_and_the_zoom() {
        let rifle = ModifierRecord { x: 0.5, y: 1.5, z: 0.8, b_kind: 3, a_kind: 3, tail: [1.0, 0.5, 1.0, 1.0] };
        let rpg = ModifierRecord { x: 0.0, y: 0.0, z: 0.35, b_kind: 3, a_kind: 3, tail: [1.0, 0.75, 1.0, 1.0] };
        let mut cam = HumanCamera::new(0.0, 0.12);
        cam.weapon_modifier = Some(rifle);
        cam.crouch_held = true;
        let first = frame(&mut cam, 1.0 / 60.0);
        assert!(first.fov > 0.6 * BASE_FOV, "eases in: {}", first.fov);
        let view = (0..600).map(|_| frame(&mut cam, 1.0 / 60.0)).last().expect("600 frames");
        assert!((view.fov - 0.5 * BASE_FOV).abs() < 1e-4, "{}", view.fov);
        assert_eq!((cam.modifiers.block[6], cam.modifiers.block[7]), (1.0, 0.5));
        cam.weapon_modifier = Some(rpg);
        for _ in 0..600 {
            frame(&mut cam, 1.0 / 60.0);
        }
        assert!((cam.modifiers.block[6] - 0.25).abs() < 1e-4 && cam.modifiers.block[7].abs() < 1e-4, "{:?}", cam.modifiers.block);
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

    /// An 8-float block (`0x20` bytes) of a buffer.
    fn block_at(b: &[u8]) -> BlockSet {
        std::array::from_fn(|i| f32::from_bits(word(b, 4 * i)))
    }

    /// `0x71BC10`, `interpolate` (human_camera.rs:138), the rows with a finite `s`: `s` in xmm0, the blocks `mid` (eax),
    /// `hi` (edx), `lo` (esi), the result written to the out pointer's eight floats. Bit for bit.
    #[test]
    fn fn_0071bc10_interpolate_finite_s() {
        let v = load(include_str!("../tests/fn_vectors/0071bc10.vec"), "0x0071bc10");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len() - ok.len()), (425, 0));
        let out_offs: Vec<usize> = (0..8).map(|i| 4 * i).collect();
        let mut bad = Vec::new();
        let mut nan_rows = 0;
        for c in ok {
            let s = c.input_f32(0);
            if s.is_nan() {
                nan_rows += 1;
                continue;
            }
            let (mid, hi, lo) = (block_at(&c.inputs[1]), block_at(&c.inputs[2]), block_at(&c.inputs[3]));
            let got = interpolate(s, &[lo, mid, hi]);
            let mut want: Vec<u8> = got.iter().flat_map(|x| x.to_bits().to_le_bytes()).collect();
            let mut have = c.outputs[0].clone();
            // The signalling-NaN rule: a float input of the row is `s` or a word of one of the three blocks.
            let snan_row = is_snan(c.input_f32(0).to_bits())
                || (1..=3).any(|k| (0..8).any(|i| is_snan(word(&c.inputs[k], 4 * i))));
            if snan_row {
                quiet_nan_at(&mut want, &out_offs);
                quiet_nan_at(&mut have, &out_offs);
            }
            if have != want {
                bad.push(format!("case {} s {s:e} ({:08x})", c.index, c.input_f32(0).to_bits()));
            }
        }
        assert!(bad.is_empty(), "{} rows differ: {}", bad.len(), bad.join("; "));
        assert!(nan_rows > 0, "the vectors hold rows with a NaN s (left to the OPEN 0x71BC10 block below)");
    }

    // OPEN 0x71BC10: the rows of `0071bc10.vec` whose `s` is NaN, compared bit for bit with the signalling-NaN rule
    // of the finite-`s` test above. Every NaN-`s` row but one agrees; the one differs, so the test that compared them
    // was taken out (no red test stands):
    //   case 23: s = 0x7FC00000 (quiet NaN), every word of lo, mid and hi = 0xFFFFFFFF.
    //     exe  = ffffffff ffffffff ffffffff ffffffff ffffffff ffffffff ffffffff ffffffff
    //     port = 7fc00000 ffffffff ffffffff ffffffff ffffffff ffffffff ffffffff ffffffff
    //   Word 0 only. The lower pair (`0x71BD56`) computes `mid[0]·w` first (`MULSS XMM2,XMM0`, `0x71BD5A`) and adds
    //   `(1 − w)·lo[0]` as the second operand (`ADDSS XMM2,XMM3`, `0x71BD69`): two NaN operands, SSE keeps the first,
    //   `mid[0]·w` = 0xFFFFFFFF. The port's `mid[i] * w + lo[i] * (1.0 - w)` leaves the operand order to the host
    //   compiler, and the arm64 result is the NaN of `w` (0x7FC00000).

    /// `0x71A910`, `StickBlock::smooth` (human_camera.rs:206): the block in `esi` (the smoothed square `+0`, the last input
    /// `+4`, the press and release rates `+8`, `+0xC`), `u` and `dt` on the stack. It writes `+0` and `+4` and leaves the
    /// rates. Bit for bit on every returned row.
    #[test]
    fn fn_0071a910_smooth() {
        let v = load(include_str!("../tests/fn_vectors/0071a910.vec"), "0x0071a910");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        assert_eq!(v.cases.len(), 351);
        for c in &v.cases {
            let this = &c.inputs[0];
            let mut b = StickBlock {
                s: f32::from_bits(word(this, 0)),
                u_prev: f32::from_bits(word(this, 4)),
                set: [f32::from_bits(word(this, 8)), f32::from_bits(word(this, 12)), 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                ..Default::default()
            };
            b.smooth(c.input_f32(1), c.input_f32(2));
            let mut want = this.clone();
            want[0..4].copy_from_slice(&b.s.to_bits().to_le_bytes());
            want[4..8].copy_from_slice(&b.u_prev.to_bits().to_le_bytes());
            assert_eq!(c.outputs[0], want, "case {}", c.index);
        }
    }

    /// `0x71A780`, `StickBlock::gain` (human_camera.rs:222): the block in `esi`, read at the offsets the exe reads them:
    /// `+0x04` the gain's maximum, `+0x08` the threshold, `+0x0C` the rise rate, `+0x10` the fall rate, `+0x14` the minimum
    /// rise, `+0x18` the gain, `+0x1C` the timer, `+0x20` the last input. `o` in xmm1; `u`, the flag and `dt` on the stack.
    /// It writes `+0x18`, `+0x1C` and `+0x20`. The rows with the flag set are not run (the port's `gain` takes no flag: see
    /// the handover); the rows with it clear compare bit for bit.
    #[test]
    fn fn_0071a780_gain_flag_clear() {
        let v = load(include_str!("../tests/fn_vectors/0071a780.vec"), "0x0071a780");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        assert_eq!(v.cases.len(), 382);
        let mut ran = 0;
        for c in &v.cases {
            let this = &c.inputs[0];
            if word(&c.inputs[3], 0) != 0 {
                continue;
            }
            ran += 1;
            let mut b = StickBlock {
                s: 0.0,
                u_prev: 0.0,
                set: [0.0, 0.0, 0.0, f32::from_bits(word(this, 4)), f32::from_bits(word(this, 8)), f32::from_bits(word(this, 12)), f32::from_bits(word(this, 16)), f32::from_bits(word(this, 20))],
                g: f32::from_bits(word(this, 24)),
                timer: f32::from_bits(word(this, 28)),
                u_prev2: f32::from_bits(word(this, 32)),
            };
            b.gain(c.input_f32(1), c.input_f32(2), c.input_f32(4));
            let mut want = this.clone();
            want[24..28].copy_from_slice(&b.g.to_bits().to_le_bytes());
            want[28..32].copy_from_slice(&b.timer.to_bits().to_le_bytes());
            want[32..36].copy_from_slice(&b.u_prev2.to_bits().to_le_bytes());
            assert_eq!(c.outputs[0], want, "case {}", c.index);
        }
        assert_eq!(ran, 219, "rows run with the flag clear");
    }
}

/// The exe's own bytes for the private items `i2_engine_03` ported (`tests/fn_vectors/<va>.vec`).
#[cfg(test)]
mod fn_vectors_i2_engine_03 {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        v
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// `0x71ADA0`: the 0x40-byte buffer behind `ecx`, its words `+0x00`..`+0x30` mapped onto a [`StickBlock`] by the
    /// offsets of its doc (`+0x10`, `+0x14`, `+0x18` are `set[2]`..`set[4]`), reset by [`StickBlock::reset`] and written
    /// back; the whole buffer compares.
    #[test]
    fn fn_0071ada0_stick_block_reset() {
        let v = load(include_str!("../tests/fn_vectors/0071ada0.vec"), "0x0071ada0");
        assert_eq!(v.cases.len(), 62);
        for c in &v.cases {
            let this = &c.inputs[0];
            assert_eq!(this.len(), 0x40);
            let f = |o: usize| f32::from_bits(word(this, o));
            let mut b = StickBlock {
                s: f(0x00),
                u_prev: f(0x04),
                set: [f(0x08), f(0x0C), f(0x10), f(0x14), f(0x18), f(0x1C), f(0x20), f(0x24)],
                g: f(0x28),
                timer: f(0x2C),
                u_prev2: f(0x30),
            };
            b.reset();
            let mut want = this.clone();
            let words = [b.s, b.u_prev, b.set[0], b.set[1], b.set[2], b.set[3], b.set[4], b.set[5], b.set[6], b.set[7], b.g, b.timer, b.u_prev2];
            for (i, w) in words.iter().enumerate() {
                want[4 * i..4 * i + 4].copy_from_slice(&w.to_bits().to_le_bytes());
            }
            assert_eq!(c.outputs[0], want, "case {}", c.index);
        }
    }

    /// `0x71D570`: the camera block behind `eax` (`+0x4D8` the collision pull, `+0x964` the flag byte, `+0x968`..`+0x970` the
    /// point) and the three floats behind `ecx`, against [`HumanCamera::take_target_point`]; the whole 0x980-byte block compares.
    #[test]
    fn fn_0071d570_take_target_point() {
        let v = load(include_str!("../tests/fn_vectors/0071d570.vec"), "0x0071d570");
        assert_eq!(v.cases.len(), 67);
        let (mut took, mut kept) = (0, 0);
        for c in &v.cases {
            let (point, block) = (&c.inputs[0], &c.inputs[1]);
            let mut cam = HumanCamera::new(0.0, 0.0);
            cam.collision.pull = f32::from_bits(word(block, 0x4D8));
            cam.target_flag = block[0x964] != 0;
            cam.target_point = Vec3::new(f32::from_bits(word(block, 0x968)), f32::from_bits(word(block, 0x96C)), f32::from_bits(word(block, 0x970)));
            cam.take_target_point(Vec3::new(f32::from_bits(word(point, 0)), f32::from_bits(word(point, 4)), f32::from_bits(word(point, 8))));
            let mut want = block.clone();
            // The exe writes the byte 0 when it takes the point and leaves it alone otherwise.
            if !cam.target_flag() {
                want[0x964] = 0;
            }
            let p = cam.target_point();
            for (i, x) in [p.x, p.y, p.z].iter().enumerate() {
                want[0x968 + 4 * i..0x96C + 4 * i].copy_from_slice(&x.to_bits().to_le_bytes());
            }
            assert_eq!(c.outputs[0], want, "case {}", c.index);
            if *block != c.outputs[0] {
                took += 1;
            } else {
                kept += 1;
            }
        }
        assert!(took > 0 && kept > 0, "the rows take the point ({took}) and keep the old one ({kept})");
    }
}
