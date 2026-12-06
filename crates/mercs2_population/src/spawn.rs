//! New file (one reason): the ambient spawn `FUN_0050AEC0` is the placer's callee and the creator's caller, a
//! function of its own with eleven callees, not part of the route scan in [`crate::placer`].
//!
//! Ported from the PC v1.0 bytes (`mercs2_unpacked.exe`, `i686-w64-mingw32-objdump -d -M intel`), gate P18
//! (`tests/spawn_gate.rs`). The spawn works on the placer's request frame (`esp+0x28` of `0x508D90`, [`AmbientSpawn`]):
//! the placer writes part of it once per route candidate, and the spawn reads and writes the rest, which carries over
//! to the next lane of the same candidate.
//!
//! In order (`0x50AEC0`, five stack words, `ret 0x14`):
//! - lane 0 of a frame whose `+0x4B` is 0 takes its side from the road's `+0x20` word ([`crate::RoadView::word_20`]);
//! - the lane frame `0x50A170` ([`lane_frame`], with `0x462350` [`lane_points`]), the reach `+0x38` = arg 4, the
//!   transform `0x50A3D0` ([`frame_transform`]);
//! - the lane spacing `0x5518C0` ([`SpawnSource::members_near`]), then with `[0x1175D42]` the camera's distance;
//! - the placement `0x50A7A0` ([`place_ok`]: the players' distance `0x505B80`, the view test `0x4B3C10`, the view
//!   angle `0x50A910`), the initial velocity `0x50A9F0` / `0x508CE0` when arg 3 is 1;
//! - with `[0xD1E420]` the cell grid (`0x4E0650`, [`SpawnSource::cell_blocked`]); the anchors `0x501F20`
//!   ([`anchors_refuse`]); a `+0x4B` of 0 also the eyes' distance `0x505D20` ([`nearest_eye`]); the box `0x50A4A0`
//!   ([`box_corners`], [`SpawnSource::box_blocked`]); the unit choice (`0x50A350` → `[0x2459C20]` = `0x24858B0`:
//!   `+0x4B` = arg 2 == 1, the region at the point `0x4D5FB0`, its people (`+0x30`) or vehicle (`+0x2C`) list, the
//!   draw `0x4E86E0`, `+0x3C` = the unit);
//! - a count above 1 spawns a group around the point (`[0x198D9C4]` toggled, `0x40DF10` / `0x40DE80`), else the
//!   creator `0x50AC70` once ([`SpawnSource::create`]); `[0x1175D43]` set takes `0x50AA30` → `[0x245EEF4]` =
//!   `0x24F09F0` instead (a SecuROM VM stub; not read: an error).
//!
//! What the spawn reads outside the population, and the population's callees not ported yet, come through
//! [`SpawnSource`]; the creator `0x50AC70` (the spawn worker `0x674660` → `0x2485F30`, the `SceneObject` flags, the
//! label, the `InitialVelocity` row, the membership make `0x504680`, `0x501580`, the spawned list `[0x1175D7C]`) is its
//! `create`.

use mercs2_core::random::Lcg;
use mercs2_core::{d3dx, sine};
use mercs2_physics::hkp::sse;

use crate::density::{above, MAX_PLAYERS};
use crate::placer::AmbientSpawn;
use crate::roads::{PathSpline, RoadSource};

/// `[0xB92874]` = 2.0 and `[0xB9BA6C]` = 16.0: the lane spacing `0x5518C0` keeps, for a frame whose `+0x4B` is set
/// or not (`0x50AF16..0x50AF2E`); 2.0 is also the group's spread factor (`0x50B16D`) and `0x501F20`'s sphere.
const TWO: f32 = 2.0;
const SPACING: f32 = 16.0;
/// `[0xBEA9B0]` = 10000.0: the camera's least squared distance (`0x50AFCC`) and `0x501F20`'s first band.
const CAMERA_CLEAR: f32 = 10000.0;
/// `[0xBEAAA8]` = 160000.0: `0x50A7A0`'s farthest squared distance, and `0x501F20`'s band behind a turned player.
const FAR: f32 = 160000.0;
/// `[0xBAAFA4]` = 8.0: `0x50A7A0`'s highest rise over the nearest eye; the initial speed without a vehicle ahead.
const RISE: f32 = 8.0;
/// `[0xB9B700]` = 5.0: the view test's sphere radius in `0x50A7A0`.
const VIEW_RADIUS: f32 = 5.0;
/// `[0xBA874C]` = 400.0: the least squared distance to an eye (`0x50B05B`).
const EYE_CLEAR: f32 = 400.0;
/// `[0xB9B664]` = 1.0.
const ONE: f32 = 1.0;
/// `[0xBBC7EC]` = 0.25: the group's least radius (`0x50B0FB`).
const GROUP_RADIUS: f32 = 0.25;
/// `[0xB9C650]` = 1.5: the group's spread base (`0x50B175`).
const SPREAD_BASE: f32 = 1.5;
/// `[0xB9C328]` = 0.15: the point's lift above the lane (`0x50A22F`, `0x50A302`).
const LIFT: f32 = 0.15;
/// `[0xBBB99C]` = 0.5.
const HALF: f32 = 0.5;
/// `[0xBEAA2C]` = -0.0.
const NEG_ZERO: f32 = -0.0;
/// `[0xB9B690]` = 0.0.
const ZERO: f32 = 0.0;
/// `[0xB9854C]` = 0.2 and `[0xBA8990]` = 3.0: the box's corners' lift and its top (`0x50A635`, `0x50A729`).
const BOX_LIFT: f32 = 0.2;
const BOX_TOP: f32 = 3.0;
/// `[0xB9C174]` = 10.0: the least gap to the vehicle ahead (`0x508D41`).
const LEAST_GAP: f32 = 10.0;
/// `0x501F20`'s squared bands: `[0xBEAB3C]` 2500, `[0xBEAEB0]` 62500, `[0xBEAEB4]` 40000, `[0xD1E408]` 19600,
/// `[0xD1E40C]` 6400, `[0xD1E410]` 25600, `[0xD1E414]` 22500 (the last four `.data`, the exe image's values; no writer
/// found).
const BAND_2500: f32 = 2500.0;
const BAND_62500: f32 = 62500.0;
const BAND_40000: f32 = 40000.0;
const BAND_19600: f32 = 19600.0;
const BAND_6400: f32 = 6400.0;
const BAND_25600: f32 = 25600.0;
const BAND_22500: f32 = 22500.0;
/// `[0xBEA9A8]` = 8192.0 and `[0xD2FA5C]` = 2π (`0x40C90FDB`): `0x40DE80`'s table steps per radian.
const TABLE_STEPS: f32 = 8192.0;
const TWO_PI: f32 = f32::from_bits(0x40C9_0FDB);

/// What the spawn reads of the population's per-frame words (`0x503E20`'s anchors and the density's flag).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpawnInputs {
    /// `[0x1175D80]`: the joined players.
    pub views: usize,
    /// `0x1796530 + 12n` (array A): the eyes.
    pub eyes: [[f32; 3]; MAX_PLAYERS],
    /// `0x179650C + 12n`: the look-ahead points, and `[0xED5598 + 4n]` (set by `0x504C10`).
    pub look_ahead: [[f32; 3]; MAX_PLAYERS],
    pub turned: [u32; MAX_PLAYERS],
    /// `[0xED5614 + 4n]`: the per-view angle (written by `0x503E20` at `0x504320..0x5043EC`, not ported).
    pub view_angle: [f32; MAX_PLAYERS],
    /// `[0x1175D70]`: the density's flag ([`crate::DensityState`]).
    pub flag: u32,
    /// `[0x1175D42]`: the camera test runs, against `0x11766D8` (0 in the image and every capture; writers not read).
    pub camera_test: bool,
    pub camera: [f32; 3],
    /// `[0xD1E420]`: the cell grid test runs (1 in the image and every capture).
    pub grid: bool,
    /// `[0x1175D43]`: the group-less creator goes through `0x24F09F0` (0 in the image and every capture).
    pub alternate_create: bool,
}

/// The spawn's own word across calls: `[0x198D9C4]`, toggled before each group (0 in the image; only `0x50B0A3` /
/// `0x50B0D6` / `0x50B14B` address it, the `.text` scan of `[0x198D9C4]`'s immediate).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpawnState {
    pub group_toggle: u32,
}

/// The five stack words of `0x50AEC0`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpawnArgs {
    /// Word 0: the placement kind `0x50A7A0` switches on (5, 3, 0 or 1 from the placer's flags).
    pub kind: u32,
    /// Word 1: 1 takes the people list (and sets `+0x4B`).
    pub people: u32,
    /// Word 2: 1 runs the initial velocity `0x50A9F0`.
    pub velocity: u32,
    /// Word 3: the reach, into `+0x38`.
    pub reach: f32,
    /// Word 4: the count; above 1 a group.
    pub count: i32,
}

impl SpawnArgs {
    /// The words as the placer pushes them ([`AmbientSpawn::args`] carries words 1..4).
    pub fn of(s: &AmbientSpawn) -> SpawnArgs {
        SpawnArgs { kind: s.kind, people: s.args[0], velocity: s.args[1], reach: f32::from_bits(s.args[2]), count: s.args[3] as i32 }
    }
}

/// What the spawn reads outside its frame, and the callees not ported yet.
pub trait SpawnSource {
    /// `0x5518C0` (eax = out, cdecl point, lane, side, road, &out, &out, 0, max, 1): how many members of `road`'s
    /// `RtPathMember` rows sit on `lane` within `max` of `point` (at most 1).
    fn members_near(&mut self, point: [f32; 3], lane: i32, side: i32, road: u32, max: f32) -> Result<u32, String>;
    /// `0x4B3C10` → `[0x245F128]` = `0x53D550` (stack &sphere): true when the sphere is in no player's view (the frustum
    /// test `0x8575D0` over the per-view blocks).
    fn out_of_view(&mut self, sphere: [f32; 4]) -> Result<bool, String>;
    /// `0x551C60(point, 0, lane, direction, t, road, &, &gap, &speed, &, 0)` (`0x508D1A`): the vehicle ahead on the lane,
    /// `Some((speed, gap))` when it answers non-zero.
    fn vehicle_ahead(&mut self, point: [f32; 3], lane: i32, direction: i32, t: f32, road: u32) -> Result<Option<(f32, f32)>, String>;
    /// `0x4E0650` (eax = &point) and its byte `[0xDCEC30 + cell]` (`0x50B021`): the point's cell is taken.
    fn cell_blocked(&mut self, point: [f32; 3]) -> Result<bool, String>;
    /// `0x4042B0([0x117504C], eax = &max, edx = &min)` (`0x50A787`): the box meets the world.
    fn box_blocked(&mut self, min: [f32; 3], max: [f32; 3]) -> Result<bool, String>;
    /// `0x4D5FB0` on the point (`0x24858C4`): the region there, as its `+0x2C` / `+0x30` list keys.
    fn region_lists(&mut self, point: [f32; 3]) -> Result<Option<[u32; 2]>, String>;
    /// `0x4E86E0` (eax = the list key; `0x24858EC` / `0x248595B`, or 0 without a region at `0x2485938`): the unit drawn.
    fn draw_unit(&mut self, list: u32, rng: &mut Lcg) -> Result<u32, String>;
    /// The creator `0x50AC70` (stack &frame, `ret 4`): the new member's key, or 0.
    fn create(&mut self, s: &AmbientSpawn) -> Result<u32, String>;
}

/// `FUN_00462350` (ecx = &lane mask, edx = the path; stack the road's matrix, lane, segment, u, &lo, &hi, &out, &T;
/// `ret 0x20`) as `0x50A170` calls it with the frame's matrix (`+0x4C`'s entry), lane `+0xA0`, mask `+0x78` and bounds
/// `+0x7C` / `+0x8C`: the lane's two edges, its middle and the middle plus the unit direction, and for a lane other than
/// 0 the same on the mirrored side. `None` (eax 0) for a lane above 4 or one the mask lacks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LanePoints {
    /// `T`: `D3DXVec3TransformNormal(0x401630(tangent), M)`.
    pub direction: [f32; 3],
    /// `out+0x18`: the middle of the lane; `out+0x48` the middle of the mirrored lane (lanes other than 0).
    pub middle: [f32; 3],
    pub mirrored: Option<[f32; 3]>,
}

pub fn lane_points(path: &PathSpline, s: &AmbientSpawn, segment: i32, u: f32) -> Result<Option<LanePoints>, String> {
    let (matrix, lane, mask, lo, hi) = (&s.road_view.entry.matrix, s.lane_index, &s.mask, &s.lo, &s.hi);
    if !(0..=4).contains(&lane) {
        return Ok(None);
    }
    // lane 4 reads past the four-byte mask (`[eax+ecx]`); the placer only passes 0..3
    let l = usize::try_from(lane).map_err(|e| e.to_string())?;
    if l >= 4 {
        return Err(format!("0x462388: lane {lane} reads past the lane mask"));
    }
    if mask[l] == 0 {
        return Ok(None);
    }
    // 0x41BED0 with u through fld / fstp; a segment it rejects writes the point 0 and leaves the tangent unwritten
    // (catalog #87: the port reads 0 there)
    let (point, tangent) = path.evaluate(segment, crate::roads::x87_copy(u)).unwrap_or(([0.0; 3], [0.0; 3]));
    let p = d3dx::vec3_transform_coord(point, matrix, d3dx::RCPPS_ONE_CAPTURE_CPU).map_err(|e| format!("0x4623BA: {e}"))?;
    let t = d3dx::vec3_transform_normal(d3dx::normalize(tangent), matrix);
    let a = sse::sub(NEG_ZERO, t[2]);
    let edges = |w: f32| -> [f32; 3] { [sse::add(p[0], sse::mul(a, w)), sse::add(p[1], sse::mul(w, ZERO)), sse::add(p[2], sse::mul(t[0], w))] };
    let e0 = edges(lo[l]);
    let e1 = edges(hi[l]);
    let middle = [sse::mul(sse::add(e0[0], e1[0]), HALF), sse::mul(sse::add(e1[1], e0[1]), HALF), sse::mul(sse::add(e1[2], e0[2]), HALF)];
    if lane == 0 {
        return Ok(Some(LanePoints { direction: t, middle, mirrored: None }));
    }
    let m0 = edges(sse::sub(NEG_ZERO, lo[l]));
    let m1 = edges(sse::sub(NEG_ZERO, hi[l]));
    let mirrored = [sse::mul(sse::add(m1[0], m0[0]), HALF), sse::mul(sse::add(m0[1], m1[1]), HALF), sse::mul(sse::add(m0[2], m1[2]), HALF)];
    Ok(Some(LanePoints { direction: t, middle, mirrored: Some(mirrored) }))
}

/// `FUN_0050A170` (esi = the frame): the side offset `+0x30` = `(hi - lo) · 0.5 + lo` of the lane, the direction
/// `+0xA4` and the point `+0xB0`. On the negative side of a lane other than 0 the direction is reversed and the point
/// is the mirrored lane's middle lifted by 0.15; else the direction (reversed on the negative side) and the lane's
/// middle moved across by the spread `+0x34` and lifted by 0.15 (`+ spread · 0.0`).
pub fn lane_frame(s: &mut AmbientSpawn, src: &dyn RoadSource) -> Result<(), String> {
    let path = src.path(s.road_view.path).ok_or_else(|| format!("0x50A18F: road 0x{:08X}'s path 0x{:08X} is not resident", s.road, s.road_view.path))?;
    let (segment, u) = path.locate(s.t);
    let l = s.lane_index;
    let pts = lane_points(path, s, segment, u)?
        .ok_or_else(|| format!("0x50A1C0: 0x462350 answers 0 for lane {l} of road 0x{:08X}; 0x50A170 reads its unwritten outputs", s.road))?;
    let li = usize::try_from(l).map_err(|e| e.to_string())?;
    s.w58 = sse::add(sse::mul(sse::sub(s.hi[li], s.lo[li]), HALF), s.lo[li]);
    let t = pts.direction;
    if s.side < 0 {
        if let Some(m) = pts.mirrored {
            s.forward = [sse::sub(NEG_ZERO, t[0]), sse::sub(NEG_ZERO, t[1]), sse::sub(NEG_ZERO, t[2])];
            s.point = [m[0], sse::add(m[1], LIFT), m[2]];
            return Ok(());
        }
        s.forward = [sse::sub(NEG_ZERO, t[0]), sse::sub(NEG_ZERO, t[1]), sse::sub(NEG_ZERO, t[2])];
    } else {
        s.forward = t;
    }
    let w = s.spread;
    let across = sse::mul(sse::sub(NEG_ZERO, s.forward[2]), w);
    s.point = [
        sse::add(pts.middle[0], across),
        sse::add(sse::add(pts.middle[1], LIFT), sse::mul(w, ZERO)),
        sse::add(pts.middle[2], sse::mul(s.forward[0], w)),
    ];
    Ok(())
}

/// `FUN_0050A3D0` (edi = the frame): the transform at the point facing the direction. `0x8257C0` builds rows
/// (up × forward, up, forward, point) from `0x401630(forward)` and the up `(0, 1.0, 0)` normalised, `0x8231D0` its
/// quaternion; `+0..+8` the point, `+0x10..+0x1C` the quaternion, and the counter `+0xC` = `max(+0xC, 1) + 1`
/// (unsigned).
pub fn frame_transform(s: &mut AmbientSpawn) {
    let n1 = d3dx::normalize(s.forward);
    let n2 = d3dx::normalize([ZERO, ONE, ZERO]);
    let r0 = [
        sse::sub(sse::mul(n2[1], n1[2]), sse::mul(n2[2], n1[1])),
        sse::sub(sse::mul(n2[2], n1[0]), sse::mul(n1[2], n2[0])),
        sse::sub(sse::mul(n1[1], n2[0]), sse::mul(n2[1], n1[0])),
    ];
    let p = [crate::roads::x87_copy(s.point[0]), crate::roads::x87_copy(s.point[1]), crate::roads::x87_copy(s.point[2])];
    let m = [r0[0], r0[1], r0[2], 0.0, n2[0], n2[1], n2[2], 0.0, n1[0], n1[1], n1[2], 0.0, p[0], p[1], p[2], ONE];
    s.quat = d3dx::matrix_to_quaternion(&m);
    s.pos = p;
    s.counter = s.counter.max(1) + 1;
}

/// `FUN_00505B80` (eax = &point, edi = &rise; returns `xmm0`): the smallest squared ground distance `dz² + dx²` from
/// the point to an eye (`comiss best, d; ja`: the first of equal ones), and that eye's rise `y - eye.y`; 0 / 0 with no
/// players.
pub fn nearest_eye_rise(inp: &SpawnInputs, p: [f32; 3]) -> (f32, f32) {
    if inp.views == 0 {
        return (ZERO, ZERO);
    }
    let sq = |e: [f32; 3]| {
        let dx = sse::sub(e[0], p[0]);
        let dz = sse::sub(e[2], p[2]);
        sse::add(sse::mul(dz, dz), sse::mul(dx, dx))
    };
    let mut best = sq(inp.eyes[0]);
    let mut rise = sse::sub(p[1], inp.eyes[0][1]);
    for e in inp.eyes.iter().take(inp.views).skip(1) {
        let d = sq(*e);
        if above(best, d) {
            best = d;
            rise = sse::sub(p[1], e[1]);
        }
    }
    (best, rise)
}

/// `FUN_00505D20` (eax = &point; returns `xmm0`): the smallest squared ground distance from the point to an eye, the
/// first as `dx² + dz²`, the others `dz² + dx²`; 0.0 with no players.
pub fn nearest_eye(inp: &SpawnInputs, p: [f32; 3]) -> f32 {
    if inp.views == 0 {
        return ZERO;
    }
    let sq = |e: [f32; 3]| {
        let dx = sse::sub(e[0], p[0]);
        let dz = sse::sub(e[2], p[2]);
        sse::add(sse::mul(dz, dz), sse::mul(dx, dx))
    };
    let first = inp.eyes[0];
    let (dx, dz) = (sse::sub(first[0], p[0]), sse::sub(first[2], p[2]));
    let mut best = sse::add(sse::mul(dx, dx), sse::mul(dz, dz));
    for e in inp.eyes.iter().take(inp.views).skip(1) {
        let d = sq(*e);
        if above(best, d) {
            best = d;
        }
    }
    best
}

/// `FUN_0050A910` (eax = &point): true when the heading from some eye to the point, `-0.0 - atan2(-0.0 - dx, dz)`
/// (0 when both are 0), is within `[0xDCEC14]` (π/2) of that player's view angle `[0xED5614 + 4n]`.
pub fn faces_point(inp: &SpawnInputs, p: [f32; 3]) -> bool {
    for i in 0..inp.views.min(MAX_PLAYERS) {
        let e = inp.eyes[i];
        let dz = sse::sub(p[2], e[2]);
        let y = sse::sub(NEG_ZERO, sse::sub(p[0], e[0]));
        let a = if dz == 0.0 && y == 0.0 { ZERO } else { crate::regions::atan2(y, dz) };
        let off = f32::from_bits(sse::sub(sse::sub(NEG_ZERO, a), inp.view_angle[i]).to_bits() & 0x7FFF_FFFF);
        if above(std::f32::consts::FRAC_PI_2, off) {
            return true;
        }
    }
    false
}

/// `FUN_0050A7A0` (stack &frame, kind; `ret 8`): the point is no nearer an eye than the reach `+0x38` (`comiss r², d;
/// ja` refuses), within 400 m (squared 160000), at most 8.0 above that eye; then by kind: 1 needs the point (radius
/// 5.0) out of view, 3 in view, 5 out of view and [`faces_point`]; others pass.
pub fn place_ok(s: &AmbientSpawn, kind: u32, inp: &SpawnInputs, src: &mut dyn SpawnSource) -> Result<bool, String> {
    let (d, rise) = nearest_eye_rise(inp, s.point);
    if above(sse::mul(s.w60, s.w60), d) || above(d, FAR) || above(rise, RISE) {
        return Ok(false);
    }
    let sphere = [s.point[0], s.point[1], s.point[2], VIEW_RADIUS];
    match kind {
        1 => src.out_of_view(sphere),
        3 => Ok(!src.out_of_view(sphere)?),
        5 => Ok(src.out_of_view(sphere)? && faces_point(inp, s.point)),
        _ => Ok(true),
    }
}

/// `FUN_00501F20` (stack &point, mode; returns `al`, the spawn refusing on true; it passes mode `+0x4B == 0`): per
/// player its squared ground distance `dz² + dx²` to the look-ahead, or to the eye when nearer and the player has not
/// turned. A distance inside the near band answers false (the spawn goes on); none inside the far band answers true;
/// else the answer is whether the point (radius 2.0) is out of view. Bands: mode 0 → 2500 / 10000; mode 3 → 40000 / 62500; else players
/// 0..2 → 6400 / 22500 untouched (not turned and the flag clear) or 19600 / 25600, a fourth player 0 / 0; a turned
/// player 2500 / 160000.
pub fn anchors_refuse(inp: &SpawnInputs, p: [f32; 3], mode: u32, src: &mut dyn SpawnSource) -> Result<bool, String> {
    let mut far_band = false;
    for i in 0..inp.views {
        let turned = inp.turned.get(i).copied().ok_or_else(|| format!("0x501F20: player {i} past the anchor arrays"))?;
        let (mut near, mut far) = match mode {
            0 => (BAND_2500, CAMERA_CLEAR),
            3 => (BAND_40000, BAND_62500),
            _ => {
                let untouched = turned == 0 && inp.flag == 0;
                let near = if i > 2 { ZERO } else if untouched { BAND_6400 } else { BAND_19600 };
                let far = if i > 2 { ZERO } else if untouched { BAND_22500 } else { BAND_25600 };
                (near, far)
            }
        };
        let la = inp.look_ahead[i];
        let dx = sse::sub(p[0], la[0]);
        let dz = sse::sub(p[2], la[2]);
        let mut d = sse::add(sse::mul(dz, dz), sse::mul(dx, dx));
        if turned != 0 {
            far = FAR;
            near = BAND_2500;
        } else {
            let e = inp.eyes[i];
            let ex = sse::sub(p[0], e[0]);
            let ez = sse::sub(p[2], e[2]);
            let de = sse::add(sse::mul(ez, ez), sse::mul(ex, ex));
            if above(d, de) {
                d = de;
            }
        }
        if above(near, d) {
            return Ok(false);
        }
        if above(far, d) {
            far_band = true;
        }
    }
    if far_band {
        return src.out_of_view([p[0], p[1], p[2], TWO]);
    }
    Ok(true)
}

/// `FUN_0050A4A0`'s box (eax = the frame): the quaternion `+0x10..+0x1C` turned into the half axes and the four bottom
/// corners lifted by 0.2 around the point, with the point raised by 3.0 as the fifth; `0x49DE10` takes their bounds.
pub fn box_corners(s: &AmbientSpawn) -> [[f32; 3]; 5] {
    let [q0, q1, q2, q3] = s.quat;
    let norm = |q0: f32, q1: f32, q2: f32, q3: f32| sse::add(sse::add(sse::add(sse::mul(q0, q0), sse::mul(q1, q1)), sse::mul(q2, q2)), sse::mul(q3, q3));
    let k = sse::div(TWO, norm(q0, q1, q2, q3));
    let s2 = sse::mul(q2, k);
    let s3 = sse::mul(q3, k);
    let c = sse::mul(sse::add(sse::mul(q0, s2), sse::mul(q1, s3)), TWO);
    let a = sse::mul(sse::sub(sse::add(sse::mul(q2, s2), sse::mul(q3, s3)), ONE), TWO);
    let b = sse::mul(sse::sub(sse::mul(q1, s2), sse::mul(q0, s3)), TWO);
    let r = sse::div(TWO, norm(q0, q1, q2, q3));
    let t3 = sse::mul(q3, r);
    let d = sse::sub(sse::add(sse::mul(sse::mul(q0, r), q0), sse::mul(q3, t3)), ONE);
    let e = sse::sub(sse::mul(sse::mul(q2, r), q0), sse::mul(q1, t3));
    let f = sse::add(sse::mul(sse::mul(q1, r), q0), sse::mul(q2, t3));
    let [px, py, pz] = s.point;
    let corner = |sc: f32, sb: f32, sd: f32| -> [f32; 3] {
        let x = if sc > 0.0 { sse::add(px, c) } else { sse::sub(px, c) };
        let y = if sb > 0.0 { sse::add(py, b) } else { sse::sub(py, b) };
        let z = if sc > 0.0 { sse::add(pz, a) } else { sse::sub(pz, a) };
        if sd > 0.0 {
            [sse::add(x, d), sse::add(sse::add(y, f), BOX_LIFT), sse::add(z, e)]
        } else {
            [sse::sub(x, d), sse::add(sse::sub(y, f), BOX_LIFT), sse::sub(z, e)]
        }
    };
    [corner(1.0, 1.0, 1.0), corner(1.0, 1.0, -1.0), corner(-1.0, -1.0, 1.0), corner(-1.0, -1.0, -1.0), [px, sse::add(py, BOX_TOP), pz]]
}

/// `FUN_0049DE10` (edx = 5, esi = the points, eax = out): the bounds, both from the first point, then each later
/// coordinate below the minimum or above the maximum replaces it (`comiss`: a NaN replaces neither).
pub fn bounds(points: &[[f32; 3]]) -> ([f32; 3], [f32; 3]) {
    let mut lo = points[0];
    let mut hi = points[0];
    for p in &points[1..] {
        for k in 0..3 {
            if above(lo[k], p[k]) {
                lo[k] = p[k];
            }
            if above(p[k], hi[k]) {
                hi[k] = p[k];
            }
        }
    }
    (lo, hi)
}

/// `FUN_0040DE80` (ecx = &v, eax = &out, stack angle): `v` turned about Y through the sine table: index
/// `cvtt(angle · (8192 / 2π) + 0.5)`, s = the sine there, c = `-0.0 - sine(index - 0x800)`; out = `(x·c - z·s, y,
/// z·c + x·s)`.
pub fn turn_about_y(v: [f32; 3], angle: f32) -> [f32; 3] {
    let k = sse::div(TABLE_STEPS, TWO_PI);
    let x = sse::add(sse::mul(k, angle), HALF);
    let i = if x.is_finite() && x > -2147483648.0 && x < 2147483648.0 { x as i32 } else { i32::MIN };
    let s = sine::sine(i as u32);
    let c = sse::sub(NEG_ZERO, sine::sine(i.wrapping_sub(0x800) as u32));
    [sse::sub(sse::mul(v[0], c), sse::mul(v[2], s)), crate::roads::x87_copy(v[1]), sse::add(sse::mul(v[2], c), sse::mul(v[0], s))]
}

/// `FUN_0050AEC0`: the spawn (module docs). Returns the created key, or 0.
pub fn spawn(s: &mut AmbientSpawn, args: &SpawnArgs, inp: &SpawnInputs, st: &mut SpawnState, roads: &dyn RoadSource, src: &mut dyn SpawnSource, rng: &mut Lcg) -> Result<u32, String> {
    if s.bytes[3] == 0 && s.lane == 0 {
        s.side = match s.road_view.word_20()? {
            0 => s.side,
            2 => -1,
            _ => 1,
        };
    }
    lane_frame(s, roads)?;
    s.w60 = args.reach;
    frame_transform(s);
    let reach = if s.bytes[3] != 0 { TWO } else { SPACING };
    if src.members_near(s.point, s.lane, s.side, s.road, reach)? != 0 {
        return Ok(0);
    }
    if inp.camera_test {
        let dy = sse::sub(s.point[1], inp.camera[1]);
        let dz = sse::sub(s.point[2], inp.camera[2]);
        let dx = sse::sub(s.point[0], inp.camera[0]);
        let d = sse::add(sse::add(sse::mul(dy, dy), sse::mul(dz, dz)), sse::mul(dx, dx));
        if !above(d, CAMERA_CLEAR) {
            return Ok(0);
        }
    }
    if !place_ok(s, args.kind, inp, src)? {
        return Ok(0);
    }
    s.bytes[0] = 0;
    if args.velocity == 1 && !initial_velocity(s, src)? {
        return Ok(0);
    }
    let here = s.pos;
    if inp.grid && src.cell_blocked(here)? {
        return Ok(0);
    }
    let people_frame = s.bytes[3] != 0;
    if anchors_refuse(inp, here, u32::from(!people_frame), src)? {
        return Ok(0);
    }
    if !people_frame && above(EYE_CLEAR, nearest_eye(inp, here)) {
        return Ok(0);
    }
    if !people_frame {
        let (lo, hi) = bounds(&box_corners(s));
        if src.box_blocked(lo, hi)? {
            return Ok(0);
        }
    }
    if !choose_unit(s, args.people, src, rng)? {
        return Ok(0);
    }
    if args.count > 1 {
        return group(s, args.count, st, src, rng);
    }
    if inp.alternate_create {
        return Err("0x50B223: [0x1175D43] set sends the spawn through 0x50AA30 -> [0x245EEF4] = 0x24F09F0 (a SecuROM VM stub, not read)".into());
    }
    src.create(s)
}

/// `FUN_0050A9F0` → `FUN_00508CE0` (eax = the frame): `+0x48` = 1, then the vehicle ahead on the lane
/// ([`SpawnSource::vehicle_ahead`], the direction 1 for a lane ≥ 0 else -1): with one, the velocity `+0x20` = direction
/// `+0xA4` × its speed, refused when its gap is below 10.0 (`comiss 10.0, gap; jbe` passes a NaN); without, × 8.0.
pub fn initial_velocity(s: &mut AmbientSpawn, src: &mut dyn SpawnSource) -> Result<bool, String> {
    s.bytes[0] = 1;
    let direction = if s.lane >= 0 { 1 } else { -1 };
    let f = s.forward;
    match src.vehicle_ahead(s.point, s.lane, direction, crate::roads::x87_copy(s.t), s.road)? {
        Some((speed, gap)) => {
            s.velocity = [sse::mul(f[0], speed), sse::mul(f[1], speed), sse::mul(f[2], speed)];
            Ok(!above(LEAST_GAP, gap))
        }
        None => {
            s.velocity = [sse::mul(f[0], RISE), sse::mul(f[1], RISE), sse::mul(f[2], RISE)];
            Ok(true)
        }
    }
}

/// `0x50A350` → `[0x2459C20]` = `0x24858B0` (esi = the frame, stack the people word; `ret 4`), read by following its
/// pushed returns: `+0x4B` = (word == 1); the region at the point `0x4D5FB0`; its `+0x30` (people) or `+0x2C` list, or 0
/// without a region; `+0x3C` = `0x4E86E0` on it; true when that is not 0.
pub fn choose_unit(s: &mut AmbientSpawn, people: u32, src: &mut dyn SpawnSource, rng: &mut Lcg) -> Result<bool, String> {
    s.bytes[3] = u8::from(people == 1);
    let list = match src.region_lists(s.point)? {
        Some(l) => l[usize::from(people == 1)],
        None => 0,
    };
    s.w64 = src.draw_unit(list, rng)?;
    Ok(s.w64 != 0)
}

/// `0x50B09A..0x50B20A`: a group of `count` around the point. `[0x198D9C4]` toggles; for i in 0..count a radius
/// `u + 0.25` turned by `i / count` (`0x40DF10`, `0x40DE80`) about the transform's point `+0..+8`; with the toggle set,
/// a second draw spreads the member along the direction, `(i - 1) × (u · 2.0 + 1.5)`; the point and `+0..+8` take it,
/// `+0xC` + 1, the creator. Returns the last non-zero key.
fn group(s: &mut AmbientSpawn, count: i32, st: &mut SpawnState, src: &mut dyn SpawnSource, rng: &mut Lcg) -> Result<u32, String> {
    let base = s.pos;
    st.group_toggle = u32::from(st.group_toggle == 0);
    let step = sse::div(ONE, count as f32);
    let mut last = 0u32;
    let mut prev = -1i32;
    while prev + 1 < count {
        let i = prev + 1;
        let radius = sse::add(rng.next_unit(), GROUP_RADIUS);
        let r = turn_about_y([ZERO, ZERO, radius], sse::mul(i as f32, step));
        let mut p = [sse::add(r[0], base[0]), sse::add(r[1], base[1]), sse::add(r[2], base[2])];
        if st.group_toggle != 0 {
            let spread = sse::add(sse::mul(rng.next_unit(), TWO), SPREAD_BASE);
            let f = [sse::mul(s.forward[0], spread), sse::mul(s.forward[1], spread), sse::mul(s.forward[2], spread)];
            let k = prev as f32;
            p = [sse::add(sse::mul(k, f[0]), p[0]), sse::add(sse::mul(k, f[1]), p[1]), sse::add(sse::mul(k, f[2]), p[2])];
        }
        s.point = p;
        s.counter = s.counter.wrapping_add(1);
        s.pos = p;
        let key = src.create(s)?;
        if key != 0 {
            last = key;
        }
        prev = i;
    }
    Ok(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `0x40DE80` at angle 0 reads the table at 0 and at -0x800: the vector stays (up to the table's cosine).
    #[test]
    fn a_zero_turn_keeps_the_vector() {
        let v = turn_about_y([0.0, 0.0, 1.0], 0.0);
        assert_eq!(v[1], 0.0);
        assert_eq!(v[2], sse::sub(NEG_ZERO, sine::sine(0u32.wrapping_sub(0x800))));
    }

    /// `0x49DE10`: a NaN coordinate replaces neither bound.
    #[test]
    fn bounds_skip_a_nan() {
        let (lo, hi) = bounds(&[[1.0, 1.0, 1.0], [f32::NAN, 0.0, 2.0], [0.5, 3.0, 1.5]]);
        assert_eq!((lo, hi), ([0.5, 0.0, 1.0], [1.0, 3.0, 2.0]));
    }
}
