//! The route list fill `FUN_004DFCC0` (`jmp [0x244FCC8]` = `0x50B346`: `sub esp, 0x234` and a `rol` stub back to
//! `0x4DFCC6`) with its entry add `FUN_004DF820`, the junction walk `FUN_004DF8F0` (its ring `0x4E0810` / `0x4E0860`)
//! and the order sort `FUN_004E08F0` (`jmp 0x51E15B` → `0x4E08F5`; runs below 8 by `FUN_004E0A20`), ported from the
//! PC v1.0 bytes (gate P10).
//!
//! The fill writes a [`RouteList`] (`0x17965B8 + slot * 0x1218`) for a road, a place `t` along it, a range and a
//! side: the road itself (from 0), then the roads reached through the junctions at each end, breadth first, each as
//! the stretch `[from, to]` of route metres it covers, while the route is shorter than the range. The placer
//! ([`crate::placer`]) reads the list. Callers: `0x503ADA` in `FUN_00503020` (list `p`, range `[0xB984A8]` = 200.0) and
//! `0x504BF7` in `FUN_005049B0` (list `p + 2`, range `[0xB984AC]` = 50.0, side 1); neither is ported.
//!
//! What the fill reads outside the population: the road lookup `0x4DF720` ([`RoadLookup`], [`crate::roads`]) and the
//! `RtRoadIntersection` rows of the junctions ([`Junctions`]).

use mercs2_physics::hkp::sse;

use crate::density::above;
use crate::placer::{RoadLookup, RouteEntry, RouteList, ROUTE_CAP};
use crate::regions::{build_intersection, IntersectionLinks, LineRegions, RegionPool, RoadIntersections, NO_KEY};
use crate::roads::{x87_copy, KeyTable, RoadSource};

/// `[0xB977F8]` = 1e-4: the shortest stretch an entry takes (`0x4DF849`) and the shortest road the fill starts on
/// (`0x4DFD7C`).
const MIN_STRETCH: f32 = f32::from_bits(0x38D1_B717);
/// `[0xB9B664]` = 1.0.
const ONE: f32 = 1.0;
/// `[0xBBB99C]` = 0.5.
const HALF: f32 = 0.5;
/// `[0xB977CC]` = 15.0: what a junction adds to the route (`0x4DFBFE` / `0x4DFC50`).
const JUNCTION_GAP: f32 = 15.0;
/// The junction walk's ring (`0x4E0810`: `push 0x80`, 12-byte slots; the index wraps with `and 0x8000007F`).
pub const RING_SLOTS: usize = 0x80;
/// The visited table at a list's `+0xA10` (`push 0x100` at `0x4DF859`, insert `0x632250` from `key & 0xFF`).
pub const VISITED_SLOTS: usize = 0x100;
/// The roads an `RtRoadIntersection` row names (`+0x4C..+0x60`; `0x4DFAE0..0x4DFAFB`).
pub const JUNCTION_ROADS: usize = 6;
/// Runs shorter than this go to the insertion sort `0x4E0A20` (`cmp eax, 8` at `0x4E0936`).
const SHORT_RUN: i64 = 8;

/// The `RtRoadIntersection` container (`0x17BFE28`, 196-byte rows) the junction walk reads.
pub trait Junctions {
    /// The row of `key`, its roads `+0x4C..+0x60`. The walk reads it through `0x64A090`, the container's fast path
    /// (its flags `[0x17BFE30]` bit 3): the slot of the key or of the first empty slot, then `cmp [keys + 4 slot], -1`.
    fn roads(&self, key: u32) -> Result<Option<[u32; JUNCTION_ROADS]>, String>;
    /// `FUN_004DE3C0(out, key)` into a stack element, then the container's insert `0x64A600` (with its count
    /// `[0x17BFE70]` and, when `[0xCFB58A]` is set, `0x665590`): `Ok(false)` when `0x4DE3C0` answers false. The walk
    /// reads the row again after it (`0x5857E0`).
    fn build(&mut self, key: u32) -> Result<bool, String>;
}

/// The engine's [`Junctions`]: the [`RoadIntersections`] container and what the build reads.
pub struct JunctionRows<'a> {
    pub rows: &'a mut RoadIntersections,
    pub source: &'a dyn RoadSource,
    pub links: &'a dyn IntersectionLinks,
    /// The region pool and lineregions the build's `0x4DEC10` reads.
    pub pool: &'a RegionPool,
    pub lines: &'a dyn LineRegions,
    /// The keys a build added to the container, in order: for each the walk calls `0x665590(key, [0x17BFE2C])` (the
    /// component-change notify) when `[0xCFB58A]` is set (1 in both captures); the caller applies it.
    pub added: Vec<u32>,
}

impl Junctions for JunctionRows<'_> {
    /// [`RoadIntersections::find`] and the found slot's [`crate::regions::RoadArms::enabled`] words (`+0x4C`). The
    /// fast path needs the
    /// flags' bit 3 (the ctor `0x64707E` writes 0x18; both captures hold 0x18); with it clear `0x5857E0` takes the
    /// template path `0x649C00`, an error here.
    fn roads(&self, key: u32) -> Result<Option<[u32; JUNCTION_ROADS]>, String> {
        if self.rows.flags >> 3 & 1 == 0 {
            return Err(format!(
                "0x4DF9E0: RtRoadIntersection flags 0x{:X} (bit 3 clear) send 0x{key:08X} through 0x649C00 (unported)",
                self.rows.flags
            ));
        }
        if key == NO_KEY {
            return Ok(None);
        }
        Ok(self.rows.find(key)?.map(|s| self.rows.rows[s].enabled))
    }

    /// [`build_intersection`] (`0x4DE3C0`, false without a `RoadIntersection` row), then
    /// [`crate::ComponentMap::insert`] (`0x64A600`); when the insert added the key (`[0x17BFE44]` changed,
    /// `0x4DFA70`), [`crate::ComponentMap::revision`] (`[0x17BFE70]`) + 1 and the key goes on [`JunctionRows::added`].
    fn build(&mut self, key: u32) -> Result<bool, String> {
        let Some(el) = build_intersection(self.source, self.links, self.pool, self.lines, key)? else { return Ok(false) };
        if self.rows.insert(key, el)? {
            self.rows.revision = self.rows.revision.wrapping_add(1);
            self.added.push(key);
        }
        Ok(true)
    }
}

/// What a fill is asked for: the four stack words of `0x4DFCC0`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RouteRequest {
    /// The road the route starts on (0: false).
    pub road: u32,
    /// Where on it, a fraction of its length.
    pub t: f32,
    /// How far the walks go: a road is walked past when its end is short of this.
    pub range: f32,
    /// ≥ 0: the route runs the road towards its word 3 junction (`+0xC` = 1); < 0: towards word 2.
    pub side: i32,
}

/// One slot of the ring: the junction, its depth (the entries' `+0xC`) and the route metres at it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Queued {
    key: u32,
    depth: i32,
    dist: f32,
}

/// The junction walk's ring (`0x4E0810`): a full flag, a head and a tail.
struct Ring {
    slots: [Queued; RING_SLOTS],
    head: usize,
    tail: usize,
    full: bool,
}

impl Ring {
    /// `FUN_004E0810`: every slot zeroed, empty.
    fn new() -> Ring {
        Ring { slots: [Queued::default(); RING_SLOTS], head: 0, tail: 0, full: false }
    }

    /// `FUN_004E0860`: on a full ring the oldest slot is dropped first (the head moves on); the slot written at the tail;
    /// full again when the tail meets the head.
    fn push(&mut self, q: Queued) {
        if self.full {
            self.head = (self.head + 1) % RING_SLOTS;
        }
        self.slots[self.tail] = q;
        self.tail = (self.tail + 1) % RING_SLOTS;
        if self.tail == self.head {
            self.full = true;
        }
    }

    /// `0x4DF949..0x4DF9C9`: none when the ring is not full and the head is at the tail.
    fn pop(&mut self) -> Option<Queued> {
        if !self.full && self.head == self.tail {
            return None;
        }
        let q = self.slots[self.head];
        self.head = (self.head + 1) % RING_SLOTS;
        self.full = false;
        Some(q)
    }
}

/// `FUN_004DF820` (`edi` = the list; road, from, to, depth byte, heading word, direction byte; ret 0x18): false when
/// `|from - to|` is below 1e-4 (`andps` with `0x7FFFFFFF`; a NaN goes on). A road the list holds is written again in
/// its slot when `from` is not past its `from` (`comiss; jbe`, a NaN overwrites), else false; a new road takes the next
/// slot (false at [`ROUTE_CAP`], `0x4DF885`) and goes into the visited table.
#[doc(hidden)]
pub fn add_entry(list: &mut RouteList, visited: &mut KeyTable<usize>, entry: RouteEntry) -> Result<bool, String> {
    let gap = f32::from_bits(sse::sub(entry.from, entry.to).to_bits() & 0x7FFF_FFFF);
    if above(MIN_STRETCH, gap) {
        return Ok(false);
    }
    match visited.get(entry.road) {
        Some(i) => {
            let held = list.entries.get(i).ok_or_else(|| format!("0x4DF870: visited slot {i} past the list's {} entries", list.entries.len()))?;
            if above(entry.from, held.from) {
                return Ok(false);
            }
            list.entries[i] = entry;
        }
        None => {
            if list.entries.len() >= ROUTE_CAP {
                return Ok(false);
            }
            visited.insert(entry.road, list.entries.len())?;
            list.entries.push(entry);
        }
    }
    Ok(true)
}

/// The state one fill shares between the road's head and its two walks.
struct Fill<'a> {
    list: &'a mut RouteList,
    visited: KeyTable<usize>,
    lookup: &'a mut dyn RoadLookup,
    junctions: &'a mut dyn Junctions,
    is_client: bool,
}

impl Fill<'_> {
    /// `FUN_004DF8F0` (`edi` = the list; junction, route metres at it, range, heading; ret 0x14): breadth first from the
    /// junction through the ring. Per junction taken off the ring: its `RtRoadIntersection` row; none: skipped on a
    /// network client (`[0xDFBD77]`, `0x4DFA34`), else built ([`Junctions::build`]; false or still none: skipped). Its
    /// non-zero roads that the lookup answers, in order; each added ([`add_entry`]) from the junction's metres to
    /// those plus the road's length (both x87 copies), its direction 1 unless the road's word 3 is this junction; then
    /// each road added with its end short of the range queues its word 3 and word 2 junctions (other than this one) at
    /// that end plus 15.0, one deeper.
    fn walk(&mut self, start: u32, dist: f32, range: f32, heading: i16) -> Result<(), String> {
        let mut ring = Ring::new();
        ring.push(Queued { key: start, depth: 1, dist });
        while let Some(q) = ring.pop() {
            let roads = match self.junctions.roads(q.key)? {
                Some(r) => r,
                None => {
                    if self.is_client || !self.junctions.build(q.key)? {
                        continue;
                    }
                    match self.junctions.roads(q.key)? {
                        Some(r) => r,
                        None => continue,
                    }
                }
            };
            let mut views = Vec::with_capacity(JUNCTION_ROADS);
            for &r in roads.iter().filter(|&&r| r != 0) {
                if let Some(v) = self.lookup.lookup(r)? {
                    views.push(v);
                }
            }
            let mut ends = Vec::with_capacity(views.len());
            for v in &views {
                let dir: i8 = if v.road[3] != q.key { 1 } else { -1 };
                let to = sse::add(v.length, q.dist);
                let entry = RouteEntry { from: x87_copy(q.dist), to: x87_copy(to), road: v.key, b12: q.depth as u8, dir: dir as u8, heading };
                let added = add_entry(self.list, &mut self.visited, entry)?;
                ends.push((added && above(range, to), to));
            }
            for (v, (go, to)) in views.iter().zip(ends) {
                if !go {
                    continue;
                }
                let next = sse::add(to, JUNCTION_GAP);
                for end in [v.road[3], v.road[2]] {
                    if end != q.key {
                        ring.push(Queued { key: end, depth: q.depth.wrapping_add(1), dist: next });
                    }
                }
            }
        }
        Ok(())
    }
}

/// `FUN_004E0A20` (keys, order, n; cdecl): insertion sort by key, the order carried along; a key moves below each
/// one greater than it (`comiss; jbe`: a NaN stops it).
fn insertion_sort(keys: &mut [f32], order: &mut [u32]) {
    for i in 1..keys.len() {
        let (x, o) = (keys[i], order[i]);
        let mut j = i;
        while j > 0 && above(keys[j - 1], x) {
            keys[j] = keys[j - 1];
            order[j] = order[j - 1];
            j -= 1;
        }
        keys[j] = x;
        order[j] = o;
    }
}

/// The key at `at` of a run the partition scans.
fn key_at(keys: &[f32], at: i64) -> Result<f32, String> {
    usize::try_from(at).ok().and_then(|a| keys.get(a).copied()).ok_or_else(|| format!("0x4E0970: the partition left the run at {at}"))
}

/// `FUN_004E08F0` (`esi` = keys, `edi` = order, n on the stack): a quicksort over an explicit stack of (lo, hi) runs,
/// the run `(0, n - 1)` first. A run shorter than 8 goes to [`insertion_sort`]; else the pivot is the key at
/// `(lo + hi) >> 1`, `i` moves up past keys the pivot is greater than, `j` down past keys greater than the pivot, and
/// while `i <= j` the two swap (the key `i` takes is an x87 copy, `fld` / `fstp`) and both move on. Then `(i, hi)` is
/// pushed when `i < hi` and `(lo, j)` when `lo < j`, so `(lo, j)` is taken next.
fn sort(keys: &mut [f32], order: &mut [u32]) -> Result<(), String> {
    let n = keys.len() as i64;
    if n <= 1 {
        return Ok(());
    }
    let mut runs: Vec<(i64, i64)> = vec![(0, n - 1)];
    while let Some((lo, hi)) = runs.pop() {
        if hi - lo + 1 < SHORT_RUN {
            insertion_sort(&mut keys[lo as usize..=hi as usize], &mut order[lo as usize..=hi as usize]);
            continue;
        }
        let pivot = keys[((hi + lo) >> 1) as usize];
        let (mut i, mut j) = (lo, hi);
        while i <= j {
            while above(pivot, key_at(keys, i)?) {
                i += 1;
            }
            while above(key_at(keys, j)?, pivot) {
                j -= 1;
            }
            if i > j {
                break;
            }
            let (a, b) = (i as usize, j as usize);
            let ki = keys[a];
            keys[a] = x87_copy(keys[b]);
            keys[b] = ki;
            order.swap(a, b);
            i += 1;
            j -= 1;
        }
        if i < hi {
            runs.push((i, hi));
        }
        if lo < j {
            runs.push((lo, j));
        }
    }
    Ok(())
}

/// `FUN_004DFCC0` (`eax` = the list; road, `t`, range, side; ret 0x10): the route list of `req.road` from `req.t`
/// along it.
///
/// The list's count and visited table are cleared first. Road 0: false. `+4` = `t` (before any clamp) and `+0xC` =
/// `side >= 0`; the lookup false: false. `t` equal to 0.0 or 1.0 (`ucomiss`): true with no entry. A length below 1e-4:
/// false. `+8` = the length. `t` is clamped into `[0, 1]` (a NaN stays) and the road itself added from 0 to its length
/// times `1 - t` when `t` is below 0.5, else times `t`. Ahead (side ≥ 0: towards the road's word 3 junction, the
/// stretch `(1 - t) × length`; else towards word 2, `length × t`) and behind (the other junction and stretch), each
/// walked (the junction walk `0x4DF8F0`, heading 1 / -1) when the range is past its stretch. Then the order `+0x810`
/// is the entries sorted by `from` (`0x4E08F0`). True.
///
/// Every field the exe leaves alone keeps its value: a false answer or the early true leaves the list's `+8` (and on
/// road 0 its `+4` / `+0xC`) as they were.
pub fn fill_route(
    list: &mut RouteList,
    lookup: &mut dyn RoadLookup,
    junctions: &mut dyn Junctions,
    is_client: bool,
    req: RouteRequest,
) -> Result<bool, String> {
    list.entries.clear();
    list.order.clear();
    let visited = KeyTable::with_slots(VISITED_SLOTS)?;
    let RouteRequest { road, t, range, side } = req;
    if road == 0 {
        return Ok(false);
    }
    list.start = t;
    list.forward = u32::from(side >= 0);
    let Some(head) = lookup.lookup(road)? else { return Ok(false) };
    if t == 0.0 || t == ONE {
        return Ok(true);
    }
    let length = head.length;
    if above(MIN_STRETCH, length) {
        return Ok(false);
    }
    list.length = length;
    let (t, share) = if above(0.0, t) {
        (0.0, sse::sub(ONE, 0.0))
    } else if above(t, ONE) {
        (ONE, ONE)
    } else if above(HALF, t) {
        (t, sse::sub(ONE, t))
    } else {
        (t, t)
    };
    let mut fill = Fill { list, visited, lookup, junctions, is_client };
    let first = RouteEntry { from: 0.0, to: sse::mul(share, length), road, b12: 0, dir: 0, heading: 0 };
    add_entry(fill.list, &mut fill.visited, first)?;
    let (ahead, behind) = if side >= 0 {
        (sse::mul(sse::sub(ONE, t), length), sse::mul(length, t))
    } else {
        (sse::mul(length, t), sse::mul(sse::sub(ONE, t), length))
    };
    let (front, back) = if side >= 0 { (head.road[3], head.road[2]) } else { (head.road[2], head.road[3]) };
    if above(range, ahead) {
        fill.walk(front, x87_copy(ahead), x87_copy(range), 1)?;
    }
    if above(range, behind) {
        fill.walk(back, x87_copy(behind), x87_copy(range), -1)?;
    }
    let list = fill.list;
    if !list.entries.is_empty() {
        let mut keys: Vec<f32> = list.entries.iter().map(|e| x87_copy(e.from)).collect();
        list.order = (0..list.entries.len() as u32).collect();
        sort(&mut keys, &mut list.order)?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ring drops its oldest slot when a push finds it full.
    #[test]
    fn a_full_ring_drops_its_oldest() {
        let mut r = Ring::new();
        for k in 0..RING_SLOTS as u32 + 2 {
            r.push(Queued { key: k, depth: 0, dist: 0.0 });
        }
        let got: Vec<u32> = std::iter::from_fn(|| r.pop()).map(|q| q.key).collect();
        assert_eq!(got, (2..RING_SLOTS as u32 + 2).collect::<Vec<_>>());
    }

    /// The sort orders the keys and carries each index along.
    #[test]
    fn the_sort_orders_by_key() {
        let mut keys = vec![3.0f32, 1.0, 2.0, 1.0, 0.0, 5.0, 4.0, 1.0, 2.0, 0.5];
        let start = keys.clone();
        let mut order: Vec<u32> = (0..keys.len() as u32).collect();
        sort(&mut keys, &mut order).unwrap();
        assert!(keys.windows(2).all(|w| w[0] <= w[1]));
        assert!(order.iter().zip(&keys).all(|(&o, &k)| start[o as usize] == k));
    }
}
