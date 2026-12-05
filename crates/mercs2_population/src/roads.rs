//! The road lookup `FUN_004DF720` (`= [0x2459328]` = `0x247C5E0`), the placer's [`RoadLookup`], with the runtime road
//! table `0x1794908` it builds entries in (`FUN_00506220` / `FUN_005062D0`), the `Road` / `LaneData` /
//! `LaneZeroDirection` rows it reads through `FUN_005857E0`'s slow path `FUN_00649C00`, and the arc lengths of a road's
//! `path` asset (its loader `0x460F50` with the segment length `0x463896`), ported from the PC v1.0 bytes (gate P8).
//!
//! What the lookup reads outside the population (the containers' rows, a key's template and transform, the resident
//! `path` assets) comes through [`RoadSource`].
//!
//! Not ported here:
//! - the release of a table entry (`0x633100` → `0x50B5E0`, SecuROM; its caller is not read). The port never releases
//!   an entry, so a pool the release would have refilled runs out: [`RoadTable::lookup`] then returns an error naming
//!   `0x633100` where retail answers false.
//! - the SecuROM helper `0x1A53CE0` the lookup adds to `out+0x20` on the `LaneZeroDirection` path
//!   ([`RoadView::word_20`] errors there).
//! - the lane counters `+0x40..+0x8B` of an entry (written by `0x506030` and its callers, the spawn's part); an entry
//!   is built with them 0.

use mercs2_core::d3dx;
use mercs2_physics::hkp::{sse, x87};

use crate::placer::{RoadLookup, RoadView};

/// The table's slots: the probe `0x8242B0` of `0x1794908` takes 0x400 (`push 0x400` in `0x506220` and the release
/// `0x633101`; the lookup pushes `[0x2460508]`, 0x400 in both captures and 0 in the exe image, so set at run time); the
/// insert `0x50B390` masks with `0x3FF`.
pub const ROAD_TABLE_SLOTS: usize = 0x400;
/// The entries the pool holds: `0x176B900..0x1793900` in steps of 0xA0, pushed on the free list `0xDD0270` (count
/// `[0xDD1274]`, cap `[0xDD1278]` = 0x400) by `0x501059..0x50108C`.
pub const ROAD_POOL: usize = 0x400;
/// `[0xB9B664]` = 1.0.
const ONE: f32 = 1.0;
/// The steps `0x460F50` passes the segment length `0x463896` (`push 8`, `0x4613DE`).
const ARC_STEPS: i32 = 8;

/// The containers the lookup reads (`0x5857E0` with `ecx` =).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RoadContainer {
    /// `Road` `0x17BD8F8`: 10 words; word 0 the road's `path` asset name, words 4..6 and 7..9 the two points
    /// `0x5062D0` bounds the road by.
    Road,
    /// `LaneData` `0x17BD998`: 16 words, 4 lanes of {type, offset word, width, centre}.
    LaneData,
    /// `LaneZeroDirection` `0x17BD9E8`: one word.
    LaneZeroDirection,
}

impl RoadContainer {
    /// The words of a row.
    pub const fn words(self) -> usize {
        match self {
            RoadContainer::Road => 10,
            RoadContainer::LaneData => 16,
            RoadContainer::LaneZeroDirection => 1,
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
}

/// One entry of the table (0xA0 bytes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoadEntry {
    /// `+0..+0x3F`: the road's world matrix (D3D row-major, row 3 the position and 1.0; `0x835E80` copies it).
    pub matrix: [f32; 16],
    /// `+0x40..+0x8B`: the lane counters `0x506030` adjusts (by lane: `+0x40` / `+0x44` for the two lane kinds
    /// `0x4DF280` answers, `+0x58 + 4 lane` for lanes 0..3, `+0x48 - 4 (lane + 3)`-wise below -3); 0 when built
    /// (`memset` `0x50629F`); their writers are the spawn's part.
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
}

/// `fld dword` / `fstp dword` of a float (`0x835E80`'s copy): a signalling NaN comes out quiet.
fn x87_copy(v: f32) -> f32 {
    if v.is_nan() {
        f32::from_bits(v.to_bits() | 0x0040_0000)
    } else {
        v
    }
}

/// `0x824D90` (`edi` = the transform, `esi` = out): `pos + D3DXVec3TransformNormal(v, rotation(normalise(q)))`, the
/// sums `addss`.
fn transform_point(pos: [f32; 3], rot: &[f32; 16], v: [f32; 3]) -> [f32; 3] {
    let r = d3dx::vec3_transform_normal(v, rot);
    [sse::add(pos[0], r[0]), sse::add(pos[1], r[1]), sse::add(pos[2], r[2])]
}

/// The rotation `D3DXQuaternionNormalize` then `D3DXMatrixRotationQuaternion` (imports `0x96BC7C`, `0x96BC82`) make, as
/// the full 4×4 (column 3 and row 3 of the identity).
fn rotation(q: [f32; 4]) -> [f32; 16] {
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

/// The runtime road table `0x1794908`: 0x400 key slots (0 empty; values `0x1793908`, count `[0x1793900]`) over a pool of
/// [`ROAD_POOL`] entries handed out from the free list `0xDD0270`.
#[derive(Clone, Debug)]
pub struct RoadTable {
    keys: [u32; ROAD_TABLE_SLOTS],
    values: [usize; ROAD_TABLE_SLOTS],
    entries: Vec<RoadEntry>,
    free: usize,
}

impl Default for RoadTable {
    fn default() -> Self {
        Self::new()
    }
}

impl RoadTable {
    /// The table as the population's reset leaves it: no key, every pool entry free (`0x501059..0x50108C`).
    pub fn new() -> RoadTable {
        RoadTable { keys: [0; ROAD_TABLE_SLOTS], values: [0; ROAD_TABLE_SLOTS], entries: Vec::new(), free: ROAD_POOL }
    }

    /// `[0x1793900]`: the keys the table holds.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// `[0xDD1274]`: the free entries.
    pub fn free(&self) -> usize {
        self.free
    }

    /// `FUN_008242B0` with 0x400 slots: linear probe from `key % 0x400`, a 0 slot ends it, at most one lap.
    fn slot(&self, key: u32) -> Option<usize> {
        let start = key as usize % ROAD_TABLE_SLOTS;
        (0..ROAD_TABLE_SLOTS).map(|i| (start + i) % ROAD_TABLE_SLOTS).take_while(|&s| self.keys[s] != 0).find(|&s| self.keys[s] == key)
    }

    /// The entry of `key`, if the table holds one.
    pub fn entry(&self, key: u32) -> Option<&RoadEntry> {
        self.slot(key).map(|s| &self.entries[self.values[s]])
    }

    /// `FUN_00506220` (`eax` = key): the key's entry, or a new one built from its transform (`0x665AF0`; none: no entry,
    /// `0x506266`) taken from the free list and inserted (`0x50B390`: the first 0 slot from `key & 0x3FF`). An empty
    /// free list is an error: retail answers 0 there (`0x506277`), but the port never releases an entry (`0x633100`
    /// is not ported), so the list would not be empty in retail.
    fn entry_of(&mut self, src: &dyn RoadSource, key: u32) -> Result<Option<usize>, String> {
        if let Some(s) = self.slot(key) {
            return Ok(Some(self.values[s]));
        }
        let Some((pos, q)) = src.transform(key) else { return Ok(None) };
        if self.free == 0 {
            return Err(format!(
                "0x506277: road table pool empty building road 0x{key:08X} (the release 0x633100 is not ported, so the port never returns entries)"
            ));
        }
        self.free -= 1;
        let e = build_entry(src, key, pos, q);
        let mut s = key as usize & (ROAD_TABLE_SLOTS - 1);
        while self.keys[s] != 0 {
            s = (s + 1) & (ROAD_TABLE_SLOTS - 1);
        }
        self.keys[s] = key;
        self.values[s] = self.entries.len();
        self.entries.push(e);
        Ok(Some(self.values[s]))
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
        Ok(Some(RoadView { key, entry: self.entries[entry], road, path: road[0], length: path.length, lanes, lane_zero }))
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

    /// The pool runs out after [`ROAD_POOL`] keys; the next build is an error naming the unported release.
    #[test]
    fn an_empty_pool_is_an_error() {
        let mut src = Src::default();
        for k in 1..=ROAD_POOL as u32 + 1 {
            src.transforms.insert(k, ([0.0; 3], [0.0, 0.0, 0.0, 1.0]));
        }
        let mut t = RoadTable::new();
        for k in 1..=ROAD_POOL as u32 {
            assert_eq!(t.lookup(&src, k).unwrap(), None, "no Road row: false, the entry built");
        }
        assert_eq!((t.len(), t.free()), (ROAD_POOL, 0));
        let e = t.lookup(&src, ROAD_POOL as u32 + 1).unwrap_err();
        assert!(e.contains("0x633100"), "{e}");
        // a key the table holds still answers
        assert!(t.lookup(&src, 7).unwrap().is_none() && t.entry(7).is_some());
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
}
