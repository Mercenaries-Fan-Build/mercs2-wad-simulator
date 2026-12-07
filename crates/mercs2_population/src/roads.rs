//! The road lookup `FUN_004DF720` (`= [0x2459328]` = `0x247C5E0`), the placer's [`RoadLookup`], with the runtime road
//! table `0x1794908` it builds entries in (`FUN_00506220` / `FUN_005062D0`), the `Road` / `LaneData` /
//! `LaneZeroDirection` rows it reads through `FUN_005857E0`'s slow path `FUN_00649C00`, and the arc lengths of a road's
//! `path` asset (its loader `0x460F50` with the segment length `0x463896`), ported from the PC v1.0 bytes (gate P8).
//!
//! What the lookup reads outside the population (the containers' rows, a key's template and transform, the resident
//! `path` assets) comes through [`RoadSource`].
//!
//! A table entry goes back to the pool when its road deactivates ([`RoadTable::deactivate`], `0x67BB40`, gate P9): the
//! `Road` class handler (vtable `0xBCCE08` in the activation listener array `0xED3D20`, minted at `0x670AE0`) has
//! deactivate `+0x1C` = `0x66C400` → `0x5066B0` = `[0x245F3E8]` = `0x67BB40`, which releases the entry (`0x633100`)
//! and takes the road out of the active roads ([`ActiveRoads`], `0x602CD0`) the list fill walks. Its begin `0x66C470`
//! ends in the activation `0x506620` ([`RoadTable::activate`], gate P19), which adds the road to them (`0x56F060`) and
//! builds its entry.
//!
//! The lists' fill finds the road nearest each player with [`RoadTable::nearest`] (`0x4DF0C0`, the walk of the active
//! roads) and [`PathSpline::nearest`] (`0x461540`, the nearest point of a road's path), gate P12.
//!
//! Not ported here:
//! - the `PopulationDynamicRoad` deactivate (`0x66B600` → `0x5086C0` → `0x508720`), the other caller of `0x5066B0`.
//! - the SecuROM helper `0x1A53CE0` the lookup adds to `out+0x20` on the `LaneZeroDirection` path: it answers 1
//!   (the VM run cited at [`RoadView::word_20`]), so the port's `word_20` carries that value, not a call here.
//!
//! The counters `+0x40..+0x8B` of an entry are the `RtPopMembership` consumer's ([`crate::membership`], gate P16).

use mercs2_core::d3dx;
use mercs2_physics::hkp::{sse, x87};

use crate::placer::{RoadLookup, RoadView};

/// The slots of a [`KeyTable`]: the probe `0x8242B0` of `0x1794908` takes 0x400 (`push 0x400` in `0x506220` and the
/// release `0x633101`; the lookup pushes `[0x2460508]`, the remove `0x2487E30` `[0x2460718]` and the active roads'
/// remove `0x6A5500` `[0x2460110]`, 0x400 in both captures and 0 in the exe image, so set at run time); the inserts
/// `0x50B390` / `0x4CC4B0` and the removes mask with `0x3FF`.
pub const ROAD_TABLE_SLOTS: usize = 0x400;
/// The entries the pool holds: `0x176B900..0x1793900` in steps of 0xA0 (entry `i` at `0x176B900 + 0xA0 i`), pushed in
/// ascending order on the free list `0xDD0270` (count `[0xDD1274]`) by `0x501059..0x50108C`.
pub const ROAD_POOL: usize = 0x400;
/// `[0xDD1278]` = 0x400 (the exe image; only read, at `0x501066` and `0x633145`): the free list's cap; the release
/// `0x633143` pushes an entry back only below it.
pub const ROAD_FREE_CAP: usize = 0x400;
/// `[0xDCFC38]` = 0x300 (the exe image and both captures): the active roads list's cap (`0x56F0A3`).
pub const ACTIVE_ROADS_CAP: usize = 0x300;
/// `[0xB9B664]` = 1.0.
const ONE: f32 = 1.0;
/// The steps `0x460F50` passes the segment length `0x463896` (`push 8`, `0x4613DE`).
const ARC_STEPS: i32 = 8;

/// The containers the lookup and the junction build read (`0x5857E0` with `ecx` =).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RoadContainer {
    /// `Road` `0x17BD8F8`: 10 words; word 0 the road's `path` asset name, words 4..6 and 7..9 the two points
    /// `0x5062D0` bounds the road by.
    Road,
    /// `LaneData` `0x17BD998`: 16 words, 4 lanes of {type, offset word, width, centre}.
    LaneData,
    /// `LaneZeroDirection` `0x17BD9E8`: one word.
    LaneZeroDirection,
    /// `RoadIntersection` `0x17BE9D8`: 31 words (124 bytes); the `RtRoadIntersection` build `0x4DE3C0` answers false
    /// without one (`0x4DE3E6`). Its flags `[0x17BE9E0]` are 0 in the mid-mission capture: the template fallback.
    RoadIntersection,
    /// `Health` `0x17BBF58`: 2 words (stride 8); the build reads word 0 of a link child's row as a float
    /// (`0x4DEB8D`). Its flags `[0x17BBF60]` are 0 in both captures: the template fallback (inline at `0x4DEA7B`).
    Health,
    /// `PopulationDynamicRoad` `0x17BDB78`: 3 words (stride 12, the u16 `[0x17BDB9C]`); the road activation
    /// [`RoadTable::activate`] asks only whether a row exists (`0x50664F`). Its flags `[0x17BDB80]` are 0 in both
    /// captures: the template fallback.
    PopulationDynamicRoad,
}

impl RoadContainer {
    /// The words of a row.
    pub const fn words(self) -> usize {
        match self {
            RoadContainer::Road => 10,
            RoadContainer::LaneData => 16,
            RoadContainer::LaneZeroDirection => 1,
            RoadContainer::RoadIntersection => 31,
            RoadContainer::Health => 2,
            RoadContainer::PopulationDynamicRoad => 3,
        }
    }
}

/// What the lookup reads outside the population.
pub trait RoadSource {
    /// The container's own row for `key`, [`RoadContainer::words`] words (`0x5857E0`'s probe of the key itself).
    fn own_row(&self, c: RoadContainer, key: u32) -> Option<&[u32]>;
    /// `0x6654B0(key)`: the template the key was placed or spawned from (SceneObject `+0x14`), 0 for none (a template
    /// key answers 0).
    fn template_of(&self, key: u32) -> u32;
    /// `0x665AF0` (`edi` = key): the key's position and quaternion, `None` when it has no transform.
    fn transform(&self, key: u32) -> Option<([f32; 3], [f32; 4])>;
    /// `0x8732D0({name, 0xBCFE6314})` with `0x441810`: the resident `path` asset of that name when its state word
    /// `+0x14` is 2 or 4 (the ctor `0x460BA0` writes 0, the loader `0x460C50` 2 when it found the data, `0x460D07`).
    fn path(&self, name: u32) -> Option<&PathSpline>;
}

/// `0x5857E0` on a container whose flags `[+8]` have bit 3 clear (`Road`, `LaneData` and `LaneZeroDirection` in both
/// captures: `[0x17BD900]`, `[0x17BD9A0]`, `[0x17BD9F0]` = 0), the slow path `0x649C00`: the key's own row, else (no
/// row, `0x649C37`) the row of its template `0x6654B0`, one probe (`0x64A5C0`), when the template is not 0.
pub fn component_row(src: &dyn RoadSource, c: RoadContainer, key: u32) -> Option<&[u32]> {
    src.own_row(c, key).or_else(|| match src.template_of(key) {
        0 => None,
        t => src.own_row(c, t),
    })
}

/// A road's `path` asset as its loader `0x460F50` leaves it: the points (`+0x24`), each segment's chord (`+0x28`) and
/// arc length (`+0x2C`), the unit tangent at each point (`+0x30`), each segment's share of the length (`+0x34`) and the
/// length (`+0x38`).
#[derive(Clone, Debug, PartialEq)]
pub struct PathSpline {
    pub points: Vec<[f32; 3]>,
    /// One per point; the last 0 (`0x460FE1`).
    pub chords: Vec<f32>,
    /// One per segment (the loader does not write the slot of the last point).
    pub arcs: Vec<f32>,
    /// One per point (none for a single point).
    pub tangents: Vec<[f32; 3]>,
    /// One per segment: `arc × (1 / length)`.
    pub fractions: Vec<f32>,
    /// The sum of the arcs, in order (0 for fewer than two points).
    pub length: f32,
}

/// `(d.z² + d.y²) + d.x²`, the order every length in the loader sums in.
fn square(d: [f32; 3]) -> f32 {
    sse::add(sse::add(sse::mul(d[2], d[2]), sse::mul(d[1], d[1])), sse::mul(d[0], d[0]))
}

fn minus(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [sse::sub(a[0], b[0]), sse::sub(a[1], b[1]), sse::sub(a[2], b[2])]
}

/// The loader's normalise (`0x461040..0x46109B` and its three copies): the root `0x401740` stored as a float (`fst`),
/// zero when the root on the x87 stack equals 0 (`fucomip`; a NaN divides), else `d × (1 / length)` as
/// `(inv · x, y · inv, z · inv)`.
fn unit(d: [f32; 3]) -> [f32; 3] {
    let root = x87::fsqrt(square(d));
    if root == 0.0 {
        return [0.0; 3];
    }
    let inv = sse::div(ONE, x87::st(root));
    [sse::mul(inv, d[0]), sse::mul(d[1], inv), sse::mul(d[2], inv)]
}

/// The segment length `0x463896` (the SecuROM slot `[0x2455580]` = `0x50EC06`, whose `ror` stub jumps there): the
/// cubic Hermite curve from `p0` to `p1` with tangents `t0` and `t1` sampled at `steps` evenly spaced parameters, the
/// distances between successive samples summed on the x87 stack (`0x463BE6`: the root plus the float sum, stored).
fn hermite_length(p0: [f32; 3], p1: [f32; 3], t0: [f32; 3], t1: [f32; 3], steps: i32) -> f32 {
    let zero = 0.0f32;
    let step = sse::div(ONE, (steps - 1) as f32);
    let first = |i: usize| sse::add(sse::add(sse::add(p0[i], sse::mul(t0[i], zero)), sse::mul(p1[i], zero)), sse::mul(t1[i], zero));
    let mut slots = [[first(0), first(1), first(2)], [0.0; 3]];
    let mut slot = 0usize;
    let mut sum = 0.0f32;
    for i in 1..steps {
        let t = sse::mul(i as f32, step);
        let t2 = sse::mul(t, t);
        let h11 = sse::sub(sse::mul(t2, t), t2);
        let h01 = sse::sub(sse::sub(t2, h11), h11);
        let h10 = sse::sub(sse::add(h11, t), t2);
        let h00 = sse::sub(ONE, h01);
        let at = |k: usize| {
            sse::add(
                sse::add(sse::add(sse::mul(p0[k], h00), sse::mul(t0[k], h10)), sse::mul(p1[k], h01)),
                sse::mul(t1[k], h11),
            )
        };
        slot ^= 1;
        slots[slot] = [at(0), at(1), at(2)];
        let d = minus(slots[0], slots[1]);
        sum = x87::st(x87::fadd(x87::fsqrt(square(d)), x87::ld(sum)));
    }
    sum
}

impl PathSpline {
    /// `0x460F50` over the points `0x460E30` copied: the chords, the tangents (the first and last along their segment,
    /// each inner one the normalised sum of its two segments' directions), the arcs (`0x463896`, 8 steps), the
    /// length and the shares. Fewer than two points: the chord slot of the last point only, length 0 (`0x460FE7`); no
    /// points: nothing (the loader allocates nothing, `0x460CE4`).
    pub fn new(points: Vec<[f32; 3]>) -> PathSpline {
        let n = points.len();
        let mut s = PathSpline { points, chords: Vec::new(), arcs: Vec::new(), tangents: Vec::new(), fractions: Vec::new(), length: 0.0 };
        if n == 0 {
            return s;
        }
        let p = &s.points;
        s.chords = (0..n - 1).map(|i| x87::st(x87::fsqrt(square(minus(p[i + 1], p[i]))))).collect();
        s.chords.push(0.0);
        if n == 1 {
            return s;
        }
        let mut tangents = vec![unit(minus(p[1], p[0]))];
        for i in 1..n - 1 {
            let a = unit(minus(p[i], p[i - 1]));
            let b = unit(minus(p[i + 1], p[i]));
            tangents.push(unit([sse::add(b[0], a[0]), sse::add(b[1], a[1]), sse::add(b[2], a[2])]));
        }
        tangents.push(unit(minus(p[n - 1], p[n - 2])));
        let mut length = 0.0f32;
        let mut arcs = Vec::with_capacity(n - 1);
        for i in 0..n - 1 {
            let arc = hermite_length(p[i], p[i + 1], tangents[i], tangents[i + 1], ARC_STEPS);
            arcs.push(arc);
            length = sse::add(arc, length);
        }
        let inv = sse::div(ONE, length);
        s.fractions = arcs.iter().map(|&a| sse::mul(a, inv)).collect();
        s.arcs = arcs;
        s.tangents = tangents;
        s.length = length;
        s
    }

    /// `FUN_00461540` (stdcall path, point, &segment, matrix, &t; ret 0x14): the path's points through
    /// `D3DXVec3TransformCoord` (`0x96BC70`) with the matrix into a 0xC00-byte stack buffer, then the point nearest
    /// `p` by `(dz² + dy²) + dx²` (the first, and then each strictly nearer one, `comiss; jbe`, so a NaN distance is
    /// never taken past the first point), with `t` the sum of the shares (`+0x34`) of the segments before it.
    /// - No points: segment 0, `t` not written, 0.0 (`0x461B3B`).
    /// - The nearest within `[0xB9B700]` 5.0 (squared, `0x461901`), or the first point: that point's segment, `t` and
    ///   distance (`0x461906`, `0x461932`).
    /// - Else the first segment `j` from it with a chord (`+0x28`) not below `[0xB97EEC]` 0.01 (none before the last
    ///   point: as above, `0x461B21`); `p` projected on the unit direction (the loader's normalise, `0x461A17..`)
    ///   from the nearest point to point `j + 1`, unclamped: `f` = projection / chord `j`; segment `j`,
    ///   `t` = share `j` × `f` + the nearest point's `t`, and the squared distance to `nearest + u × (chord j × f)`.
    ///
    /// More than 0x100 points overrun the buffer into the return address in retail (`0x46159C`): the port stops.
    pub fn nearest(&self, matrix: &[f32; 16], p: [f32; 3]) -> Result<PathNearest, String> {
        let n = self.points.len();
        if n > NEAREST_POINTS {
            return Err(format!("0x46159C: a path of {n} points overruns 0x461540's 0x{NEAREST_POINTS:X}-point stack buffer (retail overwrites its return address)"));
        }
        let pts = self
            .points
            .iter()
            .map(|&v| d3dx::vec3_transform_coord(v, matrix, d3dx::RCPPS_ONE_CAPTURE_CPU).map_err(|e| format!("0x46159C: {e}")))
            .collect::<Result<Vec<_>, _>>()?;
        let mut best: Option<(usize, f32, f32)> = None;
        let mut s = 0.0f32;
        for (k, q) in pts.iter().enumerate() {
            let d = square(minus(p, *q));
            if best.is_none_or(|(_, b, _)| b > d) {
                best = Some((k, d, s));
            }
            if k + 1 < n {
                s = sse::add(self.fractions[k], s);
            }
        }
        let Some((i, d, t)) = best else { return Ok(PathNearest { segment: 0, t: None, distance_sq: 0.0 }) };
        let near = PathNearest { segment: i, t: Some(t), distance_sq: d };
        if EXACT_SQ > d || i == 0 {
            return Ok(near);
        }
        let mut j = i;
        while SHORT_CHORD > self.chords[j] {
            if j >= n - 1 {
                return Ok(near);
            }
            j += 1;
        }
        if j >= n - 1 {
            return Ok(near);
        }
        let from = pts[i];
        let q = minus(p, from);
        let u = unit(minus(pts[j + 1], from));
        let proj = sse::add(sse::add(sse::mul(u[2], q[2]), sse::mul(u[1], q[1])), sse::mul(u[0], q[0]));
        let f = sse::div(proj, self.chords[j]);
        let along = sse::mul(self.chords[j], f);
        let off = [0, 1, 2].map(|c| sse::sub(sse::add(sse::mul(u[c], along), from[c]), p[c]));
        Ok(PathNearest { segment: j, t: Some(sse::add(sse::mul(self.fractions[j], f), t)), distance_sq: square(off) })
    }

    /// `FUN_00461470` (`edx` = the path, `edi` = &segment, stack &u, `xmm0` = t; ret 4): the segment `t` falls in and
    /// where in it. `t` is clamped with `comiss` (above 1.0: 1.0; below 0.0: 0.0; a NaN passes). The shares (`+0x34`)
    /// are summed in order; the first segment whose running sum is at least the clamped `t` (`comiss; jae`, so not for
    /// a NaN) is taken, with `u` = (t - the sum before it) / its share, or 0.0 when its share equals 0
    /// (`ucomiss` / `lahf` / `jnp`, -0.0 too). None taken (or fewer than two points): segment `max(n - 2, 0)`, `u` 1.0
    /// (`0x4614C6`).
    pub fn locate(&self, t: f32) -> (i32, f32) {
        // f32::clamp tests `t < min` then `t > max`: a NaN and -0.0 pass unchanged, as the two `comiss`.
        let tc = t.clamp(0.0, ONE);
        let last = self.points.len() as i32 - 1;
        let mut sum = 0.0f32;
        for i in 0..last.max(0) as usize {
            let before = sum;
            sum = sse::add(sum, self.fractions[i]);
            if sum >= tc {
                let share = self.fractions[i];
                let u = if share == 0.0 { 0.0 } else { sse::div(sse::sub(tc, before), share) };
                return (i as i32, u);
            }
        }
        (if last - 1 > 0 { last - 1 } else { 0 }, ONE)
    }

    /// `FUN_0041BED0` (`eax` = segment, `edx` = the path, `esi` = &point, `edi` = &tangent, stack u; ret 4): the cubic
    /// Hermite point and its derivative on segment `segment` at `u`, the two unit tangents (`+0x30`) scaled by the
    /// segment's chord (`+0x28`). Basis h11 = u²·u - u², h01 = (u² - h11) - h11, h10 = (h11 + u) - u², h00 = 1 - h01;
    /// derivative d11 = (u²·3.0 - u) - u, d01 = (u - u²) × `[0xDFDB60]` (6.0), d10 = ((d11 + 1) - u) - u,
    /// d00 = -0.0 - d01; each coordinate summed `((p0·b00 + t0·b10) + p1·b01) + t1·b11`.
    /// A segment below 0 or at least `n - 1` writes the point 0 and not the tangent (`0x41C175`): `None`.
    pub fn evaluate(&self, segment: i32, u: f32) -> Option<([f32; 3], [f32; 3])> {
        if segment < 0 || segment >= self.points.len() as i32 - 1 {
            return None;
        }
        let s = segment as usize;
        let c = self.chords[s];
        let (p0, p1) = (self.points[s], self.points[s + 1]);
        let (a, b) = (self.tangents[s], self.tangents[s + 1]);
        let t0 = [sse::mul(a[0], c), sse::mul(a[1], c), sse::mul(a[2], c)];
        let t1 = [sse::mul(b[0], c), sse::mul(b[1], c), sse::mul(b[2], c)];
        let u2 = sse::mul(u, u);
        let h11 = sse::sub(sse::mul(u2, u), u2);
        let h01 = sse::sub(sse::sub(u2, h11), h11);
        let h10 = sse::sub(sse::add(h11, u), u2);
        let h00 = sse::sub(ONE, h01);
        let point = [
            sse::add(sse::add(sse::add(sse::mul(p0[0], h00), sse::mul(h10, t0[0])), sse::mul(p1[0], h01)), sse::mul(h11, t1[0])),
            sse::add(sse::add(sse::add(sse::mul(p0[1], h00), sse::mul(h10, t0[1])), sse::mul(p1[1], h01)), sse::mul(h11, t1[1])),
            sse::add(sse::add(sse::add(sse::mul(p0[2], h00), sse::mul(h10, t0[2])), sse::mul(p1[2], h01)), sse::mul(t1[2], h11)),
        ];
        let d11 = sse::sub(sse::sub(sse::mul(u2, HERMITE_THREE), u), u);
        let d01 = sse::mul(sse::sub(u, u2), HERMITE_SIX);
        let d10 = sse::sub(sse::sub(sse::add(d11, ONE), u), u);
        let d00 = sse::sub(NEG_ZERO, d01);
        let tangent = [
            sse::add(sse::add(sse::add(sse::mul(d00, p0[0]), sse::mul(d10, t0[0])), sse::mul(p1[0], d01)), sse::mul(d11, t1[0])),
            sse::add(sse::add(sse::add(sse::mul(p0[1], d00), sse::mul(d10, t0[1])), sse::mul(p1[1], d01)), sse::mul(d11, t1[1])),
            sse::add(sse::add(sse::add(sse::mul(p0[2], d00), sse::mul(d10, t0[2])), sse::mul(p1[2], d01)), sse::mul(d11, t1[2])),
        ];
        Some((point, tangent))
    }

    /// `FUN_004DC990` (stdcall path, entry matrix, &point, &direction, &across, `xmm0` = t; ret 0x14): the road's frame
    /// at `t` in the world. [`PathSpline::locate`], then [`PathSpline::evaluate`] at `u` (through `fld` / `fstp`); the
    /// tangent normalised (`(z² + y²) + x²`, the root `0x401740` stored by `fst`; a root equal to 0 on the x87 stack
    /// gives 0, else `(inv·x, inv·y, z·inv)`); the point through `D3DXVec3TransformCoord` (`0x96BC70`) and the unit
    /// tangent through `D3DXVec3TransformNormal` (`0x96BC76`) with the matrix; then `across` = the direction turned
    /// flat, `(-0.0 - dir.z, 0, dir.x)` over the root of `dir.x² + (-0.0 - dir.z)²` (0 when that root is 0), as
    /// `(inv·a, inv·0.0, dir.x·inv)`.
    ///
    /// When `evaluate` writes no tangent (a path of fewer than two points), retail normalises the stack slot it left
    /// (`[esp+0x10..]` of `0x4DC990`'s frame, never written): the port reads 0 there (catalog #87).
    pub fn frame(&self, matrix: &[f32; 16], t: f32) -> Result<PathFrame, String> {
        let (segment, u) = self.locate(t);
        let (point, tangent) = self.evaluate(segment, x87_copy(u)).unwrap_or(([0.0; 3], [0.0; 3]));
        let root = x87::fsqrt(square(tangent));
        let unit = if root == 0.0 {
            [0.0; 3]
        } else {
            let inv = sse::div(ONE, x87::st(root));
            [sse::mul(inv, tangent[0]), sse::mul(inv, tangent[1]), sse::mul(tangent[2], inv)]
        };
        let point = d3dx::vec3_transform_coord(point, matrix, d3dx::RCPPS_ONE_CAPTURE_CPU).map_err(|e| format!("0x4DCA7B: {e}"))?;
        let direction = d3dx::vec3_transform_normal(unit, matrix);
        let a = sse::sub(NEG_ZERO, direction[2]);
        let root = x87::fsqrt(sse::add(sse::mul(direction[0], direction[0]), sse::mul(a, a)));
        let across = if root == 0.0 {
            [0.0; 3]
        } else {
            let inv = sse::div(ONE, x87::st(root));
            [sse::mul(inv, a), sse::mul(inv, 0.0), sse::mul(direction[0], inv)]
        };
        Ok(PathFrame { point, direction, across })
    }
}

/// `-0.0` (`[0xBEAA2C]`).
const NEG_ZERO: f32 = -0.0;
/// `[0xBA8990]` = 3.0: `0x41BED0`'s derivative.
const HERMITE_THREE: f32 = 3.0;
/// `[0xDFDB60]` = 6.0 (`.data`; read as a constant, no writer found: density_update.md): `0x41BED0`'s derivative.
const HERMITE_SIX: f32 = 6.0;

/// What `0x4DC990` writes: the point on the road, its unit direction and the flat direction across it, in the world.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathFrame {
    pub point: [f32; 3],
    pub direction: [f32; 3],
    pub across: [f32; 3],
}

/// `[0xB9B700]` = 5.0: `0x461540` answers the nearest point itself below this squared distance.
const EXACT_SQ: f32 = 5.0;
/// `[0xB97EEC]` = 0.01: `0x461540` projects past segments whose chord is below this.
const SHORT_CHORD: f32 = 0.01;
/// The points `0x461540`'s stack buffer holds: 0xC00 bytes of 12 (`sub esp, 0xC38`; the buffer `[esp+0x48]` runs to
/// the return address).
pub const NEAREST_POINTS: usize = 0x100;
/// `[0xDFDDC8]` = 1000.0 (`.data`; the exe image and both captures; no instruction in the image writes it by address):
/// `0x4DF0C0`'s best squared distance starts at the radius² plus this.
const NEAREST_SLACK: f32 = 1000.0;

/// What `0x461540` answers: the segment, `t` (`None`: not written, a path with no points) and the squared distance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathNearest {
    pub segment: usize,
    pub t: Option<f32>,
    pub distance_sq: f32,
}

/// What `0x4DF0C0` answers: the road (0 for none) and the `t` it writes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NearestRoad {
    pub key: u32,
    pub t: f32,
}

/// One entry of the table (0xA0 bytes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoadEntry {
    /// `+0..+0x3F`: the road's world matrix (D3D row-major, row 3 the position and 1.0; `0x835E80` copies it).
    pub matrix: [f32; 16],
    /// `+0x40..+0x8B`: the counters the `RtPopMembership` consumer keeps ([`crate::membership`]: `0x5060F0` adds,
    /// `0x506030` takes off): `+0x40` / `+0x44` the members on lanes of type 0 / 1 (`0x4DF280`), `+0x4C..+0x54` lanes
    /// -1..-3 (`+4(0x12 - lane)`, below -3 as -3), `+0x58..+0x64` lanes 0..3 (above 3 as 3); `+0x48` and
    /// `+0x68..+0x88` are not written by them. 0 when built (`memset` `0x50629F`).
    pub counters: [u32; 19],
    /// `+0x8C..+0x98`: the road's box on the ground, min x, min z, max x, max z.
    pub bounds: [f32; 4],
    /// `+0x9C`: 0 when built.
    pub w9c: u32,
}

impl RoadEntry {
    /// The entry's 40 words, as the table holds them.
    pub fn words(&self) -> [u32; 40] {
        let mut w = [0u32; 40];
        for (i, v) in self.matrix.iter().enumerate() {
            w[i] = v.to_bits();
        }
        w[16..35].copy_from_slice(&self.counters);
        for (i, v) in self.bounds.iter().enumerate() {
            w[35 + i] = v.to_bits();
        }
        w[39] = self.w9c;
        w
    }

    /// The entry of 40 words as the table holds them (the inverse of [`RoadEntry::words`]).
    pub fn from_words(w: &[u32; 40]) -> RoadEntry {
        let mut e = RoadEntry { matrix: [0.0; 16], counters: [0; 19], bounds: [0.0; 4], w9c: w[39] };
        for (i, v) in e.matrix.iter_mut().enumerate() {
            *v = f32::from_bits(w[i]);
        }
        e.counters.copy_from_slice(&w[16..35]);
        for (i, v) in e.bounds.iter_mut().enumerate() {
            *v = f32::from_bits(w[35 + i]);
        }
        e
    }
}

/// `fld dword` / `fstp dword` of a float (`0x835E80`'s copy): a signalling NaN comes out quiet.
pub(crate) fn x87_copy(v: f32) -> f32 {
    if v.is_nan() {
        f32::from_bits(v.to_bits() | 0x0040_0000)
    } else {
        v
    }
}

/// `0x824D90` (`edi` = the transform, `esi` = out): `pos + D3DXVec3TransformNormal(v, rotation(normalise(q)))`, the
/// sums `addss`.
pub(crate) fn transform_point(pos: [f32; 3], rot: &[f32; 16], v: [f32; 3]) -> [f32; 3] {
    let r = d3dx::vec3_transform_normal(v, rot);
    [sse::add(pos[0], r[0]), sse::add(pos[1], r[1]), sse::add(pos[2], r[2])]
}

/// The rotation `D3DXQuaternionNormalize` then `D3DXMatrixRotationQuaternion` (imports `0x96BC7C`, `0x96BC82`) make, as
/// the full 4×4 (column 3 and row 3 of the identity).
pub(crate) fn rotation(q: [f32; 4]) -> [f32; 16] {
    let m = d3dx::matrix_rotation_quaternion(d3dx::quaternion_normalize(q));
    [m[0][0], m[0][1], m[0][2], 0.0, m[1][0], m[1][1], m[1][2], 0.0, m[2][0], m[2][1], m[2][2], 0.0, 0.0, 0.0, 0.0, ONE]
}

/// `FUN_005062D0` (`eax` = the transform, args the entry and the key): the matrix of the transform, and the box of the
/// road's two points (`Road` words 7..9 then 4..6 through `0x824D90`; each axis ordered by `comiss; jbe`, so a NaN
/// keeps the order), or the position ± 1.0 when the key has no `Road` row (`0x506355`).
fn build_entry(src: &dyn RoadSource, key: u32, pos: [f32; 3], q: [f32; 4]) -> RoadEntry {
    let rot = rotation(q);
    let mut matrix = rot;
    matrix[12..16].copy_from_slice(&[pos[0], pos[1], pos[2], ONE]);
    let matrix = matrix.map(x87_copy);
    let bounds = match component_row(src, RoadContainer::Road, key) {
        None => [sse::sub(pos[0], ONE), sse::sub(pos[2], ONE), sse::add(pos[0], ONE), sse::add(pos[2], ONE)],
        Some(r) => {
            let f = |i: usize| f32::from_bits(r[i]);
            let a = transform_point(pos, &rot, [f(7), f(8), f(9)]);
            let b = transform_point(pos, &rot, [f(4), f(5), f(6)]);
            let (lx, hx) = if b[0] > a[0] { (a[0], b[0]) } else { (b[0], a[0]) };
            let (lz, hz) = if b[2] > a[2] { (a[2], b[2]) } else { (b[2], a[2]) };
            [lx, lz, hx, hz]
        }
    };
    RoadEntry { matrix, counters: [0; 19], bounds, w9c: 0 }
}

/// The population's key tables: open addressing over u32 keys (0 empty) with linear probing modulo the slot count, a
/// value per slot and a count. The runtime road table (keys `0x1794908`, values `0x1793908`, count `[0x1793900]`) and
/// the active roads' index (the struct `0x175B8A8`: count `+0`, values `+8`, keys `+0x1008`) take 0x400 slots: probe
/// `0x8242B0`, insert `0x50B390` / `0x4CC4B0`, remove `0x2487E30` / `0x6A5500`, which step with `& 0x3FF`. The four
/// `RtPopMembership` kind lists' tables (count `+0`, values `+8`, keys `+0x1408`) take 0x500 slots (probe size
/// `[0x245FFD4]` = 0x500): insert `0x50B2F0` = `0x5FD4A0` (slot `key % 0x500`, `mul 0xCCCCCCCD; shr 0xA`, then
/// `(s + 1) % 0x500`, `div`), remove `0x50B550` = `0x62E630` (from `(slot + 1) % 0x500`, `idiv` of a non-negative
/// slot). `% n` equals `& (n - 1)` for the power-of-two tables, so one stepping serves all of them. A probe that misses
/// reads the table's miss value (`[0x1793904]`, `[0x175B8AC]`: 0 in the exe image and never written).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyTable<V> {
    keys: Vec<u32>,
    values: Vec<V>,
    count: usize,
}

impl<V: Copy + Default> Default for KeyTable<V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<V: Copy + Default> KeyTable<V> {
    /// Every slot 0, count 0 (the population's reset: `rep stosd` over the keys at `0x50152E`, the counts at
    /// `0x501088` / `0x501551`).
    pub fn new() -> KeyTable<V> {
        KeyTable { keys: vec![0; ROAD_TABLE_SLOTS], values: vec![V::default(); ROAD_TABLE_SLOTS], count: 0 }
    }

    /// An empty table of `slots` slots: the route list fill's visited table (`+0xA10` of a list: count `+0`, values
    /// `+8`, keys `+0x408`) probes with 0x100 (`push 0x100` at `0x4DF859`) and inserts from `key & 0xFF`
    /// (`0x632250`); a kind list's table takes 0x500 (`crate::membership::KIND_TABLE_SLOTS`).
    pub fn with_slots(slots: usize) -> Result<KeyTable<V>, String> {
        if slots == 0 {
            return Err("a key table has at least one slot".to_string());
        }
        Ok(KeyTable { keys: vec![0; slots], values: vec![V::default(); slots], count: 0 })
    }

    /// A table as a capture holds it: its slots (key, value) and its count word.
    pub fn from_slots(slots: &[(u32, V)], count: usize) -> Result<KeyTable<V>, String> {
        if slots.is_empty() {
            return Err("a key table has at least one slot".to_string());
        }
        Ok(KeyTable { keys: slots.iter().map(|s| s.0).collect(), values: slots.iter().map(|s| s.1).collect(), count })
    }

    /// The slots.
    pub fn slots(&self) -> usize {
        self.keys.len()
    }

    /// The count word: incremented by each insert, decremented by each slot a remove clears.
    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Slot `i`: its key (0 empty) and value.
    pub fn slot(&self, i: usize) -> (u32, V) {
        (self.keys[i], self.values[i])
    }

    /// `FUN_008242B0` with the table's slots (0x400, 0x500 or 0x100; `ecx` = key, `esi` = the keys): key 0 misses
    /// (`0x8242B9`); else linear from `key % slots` (unsigned `div`, `0x8242C3`) to the end, then from 0
    /// (`0x82435F..0x824390`), a 0 slot ends it.
    pub fn probe(&self, key: u32) -> Option<usize> {
        if key == 0 {
            return None;
        }
        let n = self.keys.len();
        let start = key as usize % n;
        (0..n).map(|i| (start + i) % n).take_while(|&s| self.keys[s] != 0).find(|&s| self.keys[s] == key)
    }

    /// The value of `key`, if the table holds it.
    pub fn get(&self, key: u32) -> Option<V> {
        self.probe(key).map(|s| self.values[s])
    }

    /// `FUN_0050B390` / `FUN_004CC4B0` (`ecx` / `edx` = key, the value by pointer), `FUN_00632250` for a 0x100-slot
    /// table and `0x5FD4A0` (`ecx` = the table, `esi` = key) for a 0x500-slot one: the first 0 slot from
    /// `key % slots` (unsigned), stepping `(s + 1) % slots`, key and value written, the count incremented. Retail loops
    /// for ever on a table with no 0 slot; the port stops.
    pub fn insert(&mut self, key: u32, value: V) -> Result<(), String> {
        if self.keys.iter().all(|&k| k != 0) {
            return Err(format!(
                "0x50B390 / 0x4CC4B0 / 0x632250 / 0x5FD4A0: inserting 0x{key:08X} into a key table with no free slot (retail loops for ever)"
            ));
        }
        let n = self.keys.len();
        let mut s = key as usize % n;
        while self.keys[s] != 0 {
            s = (s + 1) % n;
        }
        self.keys[s] = key;
        self.values[s] = value;
        self.count += 1;
        Ok(())
    }

    /// `0x2487E30` (`= [0x2459E1C]`, behind `0x50B5E0`) / `FUN_006A5500` (`= [0x245F7F4]`, behind `0x592010`) and, for
    /// a kind list's table, `0x62E630` (`= [0x245F270]`, behind `0x50B550`; `edi` = the table), `ecx` = key: false for
    /// key 0 or a miss; else the key's slot cleared and the count decremented, then each key of the run that follows it
    /// (from `(slot + 1) % slots` to the next 0 slot) cleared, the count decremented, and inserted again with its value
    /// (`0x50B390` / `0x4CC4B0` / `0x50B2F0`); true.
    pub fn remove(&mut self, key: u32) -> Result<bool, String> {
        let Some(s) = self.probe(key) else { return Ok(false) };
        let n = self.keys.len();
        self.keys[s] = 0;
        self.count -= 1;
        let mut i = (s + 1) % n;
        while self.keys[i] != 0 {
            let (k, v) = (self.keys[i], self.values[i]);
            self.keys[i] = 0;
            self.count -= 1;
            self.insert(k, v)?;
            i = (i + 1) % n;
        }
        Ok(true)
    }
}

/// The roads the list fill walks: the list `0xDCF030` (count `[0xDCFC34]`, cap [`ACTIVE_ROADS_CAP`]) and its index, the
/// key table `0x175B8A8` (each value 1). A road's activation adds it (`0x506620` → `0x50A0D0` = `0x56F060`), its
/// deactivate takes it out ([`RoadTable::deactivate`] → `0x50A130` = `0x602CD0`); `0x4DF0C0` (called from `0x503633` in
/// the list fill) walks the list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActiveRoads {
    list: Vec<u32>,
    index: KeyTable<u32>,
}

impl ActiveRoads {
    /// A list and an index as a capture holds them.
    pub fn from_parts(list: Vec<u32>, index: KeyTable<u32>) -> ActiveRoads {
        ActiveRoads { list, index }
    }

    /// The list, in order.
    pub fn list(&self) -> &[u32] {
        &self.list
    }

    /// The index.
    pub fn index(&self) -> &KeyTable<u32> {
        &self.index
    }

    /// `FUN_0056F060` (`ecx` = key): nothing when the index holds the key with a value other than 0; else the key is
    /// appended to the list when it is below the cap (`0x56F0A3`), and inserted in the index with value 1 either way
    /// (`0x4CC4B0`, the call `[0x245A77C] - [0x61A9C1]` at `0x56F0E2`).
    pub fn add(&mut self, key: u32) -> Result<(), String> {
        if self.index.get(key).unwrap_or(0) != 0 {
            return Ok(());
        }
        if self.list.len() < ACTIVE_ROADS_CAP {
            self.list.push(key);
        }
        self.index.insert(key, 1)
    }

    /// `FUN_00602CD0` (cdecl key): when the index holds the key, the list's first match swapped with its last entry and
    /// dropped (`0x50B340` = `[0x2459C14]` = `0x672DB0`: the count less `[0x24606C0]`, 1 in both captures and 0 in the
/// exe image, so set at run time), then the key removed from the
    /// index (`0x592010` = `0x6A5500`).
    pub fn remove(&mut self, key: u32) -> Result<(), String> {
        if self.index.probe(key).is_none() {
            return Ok(());
        }
        if let Some(i) = self.list.iter().position(|&k| k == key) {
            self.list.swap_remove(i);
        }
        self.index.remove(key)?;
        Ok(())
    }
}

/// The runtime road table `0x1794908` ([`KeyTable`], values the pool entries) over a pool of [`ROAD_POOL`] entries
/// handed out from the free list `0xDD0270`.
#[derive(Clone, Debug)]
pub struct RoadTable {
    table: KeyTable<usize>,
    pool: Vec<RoadEntry>,
    /// The free list, bottom first: pool indices (entry `i` is `0x176B900 + 0xA0 i`).
    free: Vec<usize>,
}

impl Default for RoadTable {
    fn default() -> Self {
        Self::new()
    }
}

const ZERO_ENTRY: RoadEntry = RoadEntry { matrix: [0.0; 16], counters: [0; 19], bounds: [0.0; 4], w9c: 0 };

impl RoadTable {
    /// The table as the population's reset leaves it: no key, every pool entry pushed on the free list in ascending
    /// order (`0x501059..0x50108C`), so the first build takes the last entry.
    pub fn new() -> RoadTable {
        RoadTable { table: KeyTable::new(), pool: vec![ZERO_ENTRY; ROAD_POOL], free: (0..ROAD_POOL).collect() }
    }

    /// A table as a capture holds it: the slots (key, pool index), the count, the pool's entries and the free list
    /// (pool indices, bottom first).
    pub fn from_state(slots: &[(u32, usize)], count: usize, pool: Vec<RoadEntry>, free: Vec<usize>) -> Result<RoadTable, String> {
        if pool.len() != ROAD_POOL {
            return Err(format!("the road pool has 0x{ROAD_POOL:X} entries, not 0x{:X}", pool.len()));
        }
        if let Some(i) = slots.iter().map(|s| s.1).chain(free.iter().copied()).find(|&i| i >= ROAD_POOL) {
            return Err(format!("pool index 0x{i:X} past the pool"));
        }
        if free.len() > ROAD_FREE_CAP {
            return Err(format!("{} free entries past the cap 0x{ROAD_FREE_CAP:X}", free.len()));
        }
        if slots.len() != ROAD_TABLE_SLOTS {
            return Err(format!("the road table has 0x{ROAD_TABLE_SLOTS:X} slots, not 0x{:X}", slots.len()));
        }
        Ok(RoadTable { table: KeyTable::from_slots(slots, count)?, pool, free })
    }

    /// `[0x1793900]`: the keys the table holds.
    pub fn len(&self) -> usize {
        self.table.len()
    }

    pub fn is_empty(&self) -> bool {
        self.table.is_empty()
    }

    /// `[0xDD1274]`: the free entries.
    pub fn free(&self) -> usize {
        self.free.len()
    }

    /// The free list, bottom first (`0xDD0270`), as pool indices.
    pub fn free_list(&self) -> &[usize] {
        &self.free
    }

    /// The key table (values: pool indices).
    pub fn keys(&self) -> &KeyTable<usize> {
        &self.table
    }

    /// The entry of `key`, if the table holds one.
    pub fn entry(&self, key: u32) -> Option<&RoadEntry> {
        self.table.get(key).map(|i| &self.pool[i])
    }

    /// `FUN_00506220` (`eax` = key): the key's entry, or a new one built from its transform (`0x665AF0`; none: no entry,
    /// `0x506266`) taken from the top of the free list and inserted (`0x50B390`). An empty free list answers
    /// `[0xDD1270]` (`0x506278`; 0 in the exe image, never written): no entry.
    fn entry_of(&mut self, src: &dyn RoadSource, key: u32) -> Result<Option<usize>, String> {
        if let Some(i) = self.table.get(key) {
            return Ok(Some(i));
        }
        let Some((pos, q)) = src.transform(key) else { return Ok(None) };
        let Some(i) = self.free.pop() else { return Ok(None) };
        self.pool[i] = build_entry(src, key, pos, q);
        self.table.insert(key, i)?;
        Ok(Some(i))
    }

    /// The entry of `key` for writing its counters, as `0x506030` finds it: the probe only (`0x506045`; a miss reads
    /// `[0x1793904]` = 0: none).
    pub fn entry_mut(&mut self, key: u32) -> Option<&mut RoadEntry> {
        self.table.get(key).map(|i| &mut self.pool[i])
    }

    /// The entry of `key` for writing its counters, as `0x5060F0` finds it: the probe, then `0x506220`'s build when
    /// it is missing (`0x247012E`); `None` when there is none built either.
    pub fn entry_built_mut(&mut self, src: &dyn RoadSource, key: u32) -> Result<Option<&mut RoadEntry>, String> {
        Ok(self.entry_of(src, key)?.map(|i| &mut self.pool[i]))
    }

    /// `FUN_00633100` (`= [0x2459A2C]`, behind `0x5061E0`; `ecx` = key): when the table holds the key, its entry is
    /// taken (`0x633120`), the key removed (`0x50B5E0` = `0x2487E30`; its answer is not read) and the entry pushed back
    /// on the free list when that is below [`ROAD_FREE_CAP`] (`0x633143`).
    pub fn release(&mut self, key: u32) -> Result<(), String> {
        let Some(i) = self.table.get(key) else { return Ok(()) };
        self.table.remove(key)?;
        if self.free.len() < ROAD_FREE_CAP {
            self.free.push(i);
        }
        Ok(())
    }

    /// `FUN_0067BB40` (`= [0x245F3E8]`, behind `0x5066B0`; `edi` = key), the `Road` handler's deactivate (`0x66C400`):
    /// nothing on a network client (`Net.IsClient`, `[0xDFBD77]`), for a key with no `Road` row (`0x5857E0`, through
    /// the template, the call `[0x245A830] - [0x247878A]` at `0x67BB68`), a key the table does not hold (the miss value
    /// `[0x1793904]` = 0), or an entry whose counters `+0x40` or `+0x44` are not 0 (`0x67BBCF`); else the entry is
    /// released ([`RoadTable::release`]) and the road taken out of the active roads (`0x50A130` = `0x602CD0`,
    /// [`ActiveRoads::remove`]).
    pub fn deactivate(&mut self, src: &dyn RoadSource, active: &mut ActiveRoads, key: u32, is_client: bool) -> Result<(), String> {
        if is_client || component_row(src, RoadContainer::Road, key).is_none() {
            return Ok(());
        }
        let Some(e) = self.entry(key) else { return Ok(()) };
        if e.counters[0] != 0 || e.counters[1] != 0 {
            return Ok(());
        }
        self.release(key)?;
        active.remove(key)
    }

    /// `FUN_00506620` (`esi` = key), the activation the `Road` handler's begin `0x66C470` ends with (`0x66C4DE`, on
    /// every path after the `Road` row test, whether or not the `path` asset came back): the `Road` row (`0x5857E0` on
    /// `[0x245D96C]` = `0x17BD8F8`, through the template; none: nothing); when its words 2 and 3 (the end keys) are
    /// each 0 or -1 (`0x506633..0x506646`), a `PopulationDynamicRoad` row is needed (`0x50664F`; none: nothing); the
    /// `LaneData` row (none: nothing); when all four lanes' types are 2 or 3 (`0x506668..0x506699`), nothing; else
    /// the road joins the active roads (`0x50A0D0` = `0x56F060`, [`ActiveRoads::add`]) and its table entry is built
    /// (the tail jump to `0x506220`).
    pub fn activate(&mut self, src: &dyn RoadSource, active: &mut ActiveRoads, key: u32) -> Result<(), String> {
        let Some(road) = component_row(src, RoadContainer::Road, key) else { return Ok(()) };
        let road: [u32; 10] = road.try_into().map_err(|_| format!("0x506630: the Road row of 0x{key:08X} has {} words, not 10", road.len()))?;
        let no_end = |w: u32| w == 0 || w == u32::MAX;
        if no_end(road[2]) && no_end(road[3]) && component_row(src, RoadContainer::PopulationDynamicRoad, key).is_none() {
            return Ok(());
        }
        let Some(lanes) = component_row(src, RoadContainer::LaneData, key) else { return Ok(()) };
        let lanes: [u32; 16] = lanes.try_into().map_err(|_| format!("0x506668: the LaneData row of 0x{key:08X} has {} words, not 16", lanes.len()))?;
        if [0, 4, 8, 12].iter().all(|&w| lanes[w] == 2 || lanes[w] == 3) {
            return Ok(());
        }
        active.add(key)?;
        self.entry_of(src, key)?;
        Ok(())
    }

    /// `FUN_004DF720` (`= 0x247C5E0`; stdcall out, key): `None` when it answers false. Key 0: false at once
    /// (`0x247C5FA`). Then the table entry (`0x506220`; built even when the answer is false), the `Road` row
    /// (none, or no entry: false), the `path` asset the row's word 0 names ([`RoadSource::path`]; none or not loaded:
    /// false), the `LaneData` row (none: false). When lane 0's type is 0 and lanes 1..3's are not (`0x247C725..`), the
    /// `LaneZeroDirection` row's word, if there is a row ([`RoadView::lane_zero`]).
    pub fn lookup(&mut self, src: &dyn RoadSource, key: u32) -> Result<Option<RoadView>, String> {
        if key == 0 {
            return Ok(None);
        }
        let entry = self.entry_of(src, key)?;
        let Some(road) = component_row(src, RoadContainer::Road, key) else { return Ok(None) };
        let Some(entry) = entry else { return Ok(None) };
        let road: [u32; 10] = road.try_into().map_err(|_| format!("Road row of 0x{key:08X}: {} words, not 10", road.len()))?;
        let Some(path) = src.path(road[0]) else { return Ok(None) };
        let Some(lanes) = component_row(src, RoadContainer::LaneData, key) else { return Ok(None) };
        let lanes: [u32; 16] = lanes.try_into().map_err(|_| format!("LaneData row of 0x{key:08X}: {} words, not 16", lanes.len()))?;
        let lane_zero = if lanes[0] == 0 && lanes[4] != 0 && lanes[8] != 0 && lanes[12] != 0 {
            component_row(src, RoadContainer::LaneZeroDirection, key).map(|w| w[0])
        } else {
            None
        };
        Ok(Some(RoadView { key, entry: self.pool[entry], road, path: road[0], length: path.length, lanes, lane_zero }))
    }

    /// `FUN_004DF0C0` (cdecl point, radius, lane type, &t; `eax` = the road), the road nearest `point` among the
    /// active roads (gate P12). The best squared distance starts at `radius² + [0xDFDDC8]` (1000.0), the
    /// road at 0 and `t` at 0.0. Per road of the list, in order:
    /// - its table entry, built when missing (`0x4DF14E`, `0x506220`; none: next);
    /// - the entry's box grown by the radius must hold `point` in x and z (`comiss; jb`, so a NaN is outside);
    /// - the lookup `0x4DF720` true, and one of its four lanes of `lane type` (`0x4DF1EA..`);
    /// - `0x461540` ([`PathSpline::nearest`]) on its path with the entry's matrix, `t` zeroed first (`0x4DF219`);
    ///   taken when the best is greater (`comiss; jbe`).
    ///
    /// The lists' fill calls it at `0x503633` with the copy of `0x1796554 + 12p` made at `0x5030D8`, the radius
    /// `[0xB9B980]` = 20.0 and lane type 0.
    pub fn nearest(
        &mut self,
        src: &dyn RoadSource,
        active: &ActiveRoads,
        point: [f32; 3],
        radius: f32,
        lane_type: u32,
    ) -> Result<NearestRoad, String> {
        let mut best = sse::add(sse::mul(radius, radius), NEAREST_SLACK);
        let mut out = NearestRoad { key: 0, t: 0.0 };
        for &key in active.list() {
            let Some(i) = self.entry_of(src, key)? else { continue };
            let b = self.pool[i].bounds;
            let (lx, lz) = (sse::sub(b[0], radius), sse::sub(b[1], radius));
            let (hx, hz) = (sse::add(b[2], radius), sse::add(b[3], radius));
            if !(point[0] >= lx && hx >= point[0] && point[2] >= lz && hz >= point[2]) {
                continue;
            }
            let Some(view) = self.lookup(src, key)? else { continue };
            if ![0, 4, 8, 12].iter().any(|&w| view.lanes[w] == lane_type) {
                continue;
            }
            let path = src.path(view.path).ok_or_else(|| format!("0x4DF21F: road 0x{key:08X}'s path 0x{:08X} is gone after its lookup", view.path))?;
            let r = path.nearest(&view.entry.matrix, point)?;
            if best > r.distance_sq {
                best = r.distance_sq;
                out = NearestRoad { key, t: r.t.unwrap_or(0.0) };
            }
        }
        Ok(out)
    }
}

/// The table and a source, as the placer's [`RoadLookup`].
pub struct TableLookup<'a> {
    pub table: &'a mut RoadTable,
    pub source: &'a dyn RoadSource,
}

impl RoadLookup for TableLookup<'_> {
    fn lookup(&mut self, road: u32) -> Result<Option<RoadView>, String> {
        self.table.lookup(self.source, road)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Src {
        rows: HashMap<(RoadContainer, u32), Vec<u32>>,
        templates: HashMap<u32, u32>,
        transforms: HashMap<u32, ([f32; 3], [f32; 4])>,
        paths: HashMap<u32, PathSpline>,
    }

    impl RoadSource for Src {
        fn own_row(&self, c: RoadContainer, key: u32) -> Option<&[u32]> {
            self.rows.get(&(c, key)).map(|v| v.as_slice())
        }
        fn template_of(&self, key: u32) -> u32 {
            self.templates.get(&key).copied().unwrap_or(0)
        }
        fn transform(&self, key: u32) -> Option<([f32; 3], [f32; 4])> {
            self.transforms.get(&key).copied()
        }
        fn path(&self, name: u32) -> Option<&PathSpline> {
            self.paths.get(&name)
        }
    }

    /// The pool runs out after [`ROAD_POOL`] keys: the next key builds no entry (`0x506278`), and a release refills it.
    #[test]
    fn an_empty_pool_builds_no_entry_until_a_release() {
        let mut src = Src::default();
        for k in 1..=ROAD_POOL as u32 + 1 {
            src.transforms.insert(k, ([0.0; 3], [0.0, 0.0, 0.0, 1.0]));
        }
        let mut t = RoadTable::new();
        for k in 1..=ROAD_POOL as u32 {
            assert_eq!(t.lookup(&src, k).unwrap(), None, "no Road row: false, the entry built");
        }
        assert_eq!((t.len(), t.free()), (ROAD_POOL, 0));
        let last = ROAD_POOL as u32 + 1;
        assert_eq!(t.lookup(&src, last).unwrap(), None);
        assert!(t.entry(last).is_none(), "an empty pool builds nothing");
        // a key the table holds still answers
        assert!(t.lookup(&src, 7).unwrap().is_none() && t.entry(7).is_some());
        // key 1 took the last pool entry (the top of the free list); its release puts it back on top
        t.release(1).unwrap();
        assert_eq!((t.len(), t.free_list()), (ROAD_POOL - 1, &[ROAD_POOL - 1][..]));
        assert_eq!(t.lookup(&src, last).unwrap(), None);
        assert!(t.entry(last).is_some() && t.free() == 0);
    }

    /// A remove reinserts the run that follows the cleared slot, so a key displaced past it is still found.
    #[test]
    fn a_remove_reinserts_the_run_after_it() {
        let mut t: KeyTable<u32> = KeyTable::new();
        // 0x401 and 0x801 both hash to slot 1; 0x002 to slot 2, taken by 0x801's displacement
        for (k, v) in [(0x401, 1), (0x801, 2), (0x002, 3)] {
            t.insert(k, v).unwrap();
        }
        assert_eq!((t.slot(1), t.slot(2), t.slot(3)), ((0x401, 1), (0x801, 2), (0x002, 3)));
        assert!(t.remove(0x401).unwrap());
        // a remove clears only the key word (`0x2487E68` / `0x2487EB0`); the value stays
        assert_eq!((t.slot(1), t.slot(2), t.slot(3), t.len()), ((0x801, 2), (0x002, 3), (0, 3), 2));
        assert_eq!((t.get(0x801), t.get(0x002)), (Some(2), Some(3)));
        assert!(!t.remove(0x401).unwrap() && !t.remove(0).unwrap());
    }

    /// A 0x500-slot table (a kind list's, `0x5FD4A0` / `0x62E630`) starts at `key % 0x500` and wraps from slot 0x4FF
    /// to 0 (`(s + 1) % 0x500`), where a mask of 0x4FF would land elsewhere.
    #[test]
    fn a_0x500_slot_table_steps_modulo() {
        let mut t: KeyTable<u32> = KeyTable::with_slots(0x500).unwrap();
        // 0x4FF and 0x13FF start at slot 0x4FF (0x13FF % 0x500), so 0x13FF wraps to slot 0; 0x9FE starts at 0x4FE
        for (k, v) in [(0x4FF, 1), (0x13FF, 2), (0x9FE, 3)] {
            t.insert(k, v).unwrap();
        }
        assert_eq!((t.slot(0x4FF), t.slot(0), t.slot(0x4FE)), ((0x4FF, 1), (0x13FF, 2), (0x9FE, 3)));
        assert_eq!(t.probe(0x13FF), Some(0));
        assert!(t.remove(0x4FF).unwrap());
        assert_eq!((t.slot(0x4FF), t.slot(0), t.len()), ((0x13FF, 2), (0, 2), 2));
        assert_eq!(t.get(0x13FF), Some(2));
    }

    /// The deactivate releases only a road with a `Road` row whose entry's first two counters are 0, and not on a
    /// network client; it takes the road out of the active list by swapping in the last one.
    #[test]
    fn the_deactivate_releases_an_idle_road() {
        let mut src = Src::default();
        for k in [5u32, 6, 7] {
            src.transforms.insert(k, ([0.0; 3], [0.0, 0.0, 0.0, 1.0]));
            src.rows.insert((RoadContainer::Road, k), vec![0; 10]);
            src.paths.insert(0, PathSpline::new(vec![]));
        }
        let mut t = RoadTable::new();
        let mut a = ActiveRoads::default();
        for k in [5u32, 6, 7] {
            t.lookup(&src, k).unwrap();
            a.add(k).unwrap();
        }
        a.add(6).unwrap();
        assert_eq!((a.list(), a.index().len()), (&[5u32, 6, 7][..], 3));
        t.deactivate(&src, &mut a, 5, true).unwrap();
        assert!(t.entry(5).is_some(), "a client releases nothing");
        t.deactivate(&src, &mut a, 5, false).unwrap();
        assert!(t.entry(5).is_none());
        assert_eq!((a.list(), a.index().get(5)), (&[7u32, 6][..], None));
        assert_eq!(t.free_list().last(), Some(&(ROAD_POOL - 1)), "key 5's entry is back on top");
        src.rows.remove(&(RoadContainer::Road, 6));
        t.deactivate(&src, &mut a, 6, false).unwrap();
        assert!(t.entry(6).is_some(), "no Road row: nothing");
    }

    /// A row of the template answers for a key without its own; a template key has no template.
    #[test]
    fn the_template_row_answers_for_a_key_without_one() {
        let mut src = Src::default();
        src.rows.insert((RoadContainer::LaneData, 0x8000_0001), vec![7; 16]);
        src.templates.insert(5, 0x8000_0001);
        assert_eq!(component_row(&src, RoadContainer::LaneData, 5), Some(&[7u32; 16][..]));
        src.rows.insert((RoadContainer::LaneData, 5), vec![9; 16]);
        assert_eq!(component_row(&src, RoadContainer::LaneData, 5), Some(&[9u32; 16][..]));
        assert_eq!(component_row(&src, RoadContainer::Road, 5), None);
    }

    /// `0x461951..0x461966` as read (no path in either capture has a chord below 0.01 but the last point's 0 slot, so
    /// gate P12 never skips one): from the nearest point, a segment shorter than 0.01 is skipped and the projection
    /// runs from the nearest point to the point after the first long enough segment, with that segment's chord and
    /// share; with none before the last point the nearest point is the answer.
    #[test]
    fn a_short_chord_is_skipped_from_the_nearest_point() {
        let m = d3dx::IDENTITY;
        let p = [9.5, 0.0, 3.0];
        let s = PathSpline::new(vec![[0.0; 3], [10.0, 0.0, 0.0], [10.005, 0.0, 0.0], [20.0, 0.0, 0.0]]);
        assert!(s.chords[1] < SHORT_CHORD && s.chords[2] >= SHORT_CHORD);
        let r = s.nearest(&m, p).unwrap();
        assert_eq!(r.segment, 2, "the short chord 1 skipped");
        assert!((r.distance_sq - 9.0).abs() < 1e-3, "{r:?}");
        // from the nearest point (10, 0, 0), not point 2: projection -0.5 over chord 2, added to point 1's t
        let want = s.fractions[0] + s.fractions[2] * (-0.5 / s.chords[2]);
        assert!((r.t.unwrap() - want).abs() < 1e-6, "{r:?} vs {want}");
        let end = PathSpline::new(vec![[0.0; 3], [10.0, 0.0, 0.0], [10.0, 0.0, 0.0]]);
        let p = [10.5, 0.0, 3.0];
        let r = end.nearest(&m, p).unwrap();
        assert_eq!((r.segment, r.t), (1, Some(end.fractions[0])), "no long chord before the last point: the nearest point");
        assert!((r.distance_sq - 9.25).abs() < 1e-3, "{r:?}");
    }

    /// `0x46159C`: more than 0x100 points overrun the 0xC00-byte stack buffer into the return address in retail.
    #[test]
    fn a_path_past_the_buffer_is_an_error() {
        let pts: Vec<[f32; 3]> = (0..=NEAREST_POINTS).map(|i| [i as f32, 0.0, 0.0]).collect();
        let err = PathSpline::new(pts).nearest(&d3dx::IDENTITY, [0.0; 3]).unwrap_err();
        assert!(err.contains("0x46159C"), "{err}");
        let pts: Vec<[f32; 3]> = (0..NEAREST_POINTS).map(|i| [i as f32, 0.0, 0.0]).collect();
        assert!(PathSpline::new(pts).nearest(&d3dx::IDENTITY, [0.0; 3]).is_ok());
    }
}
