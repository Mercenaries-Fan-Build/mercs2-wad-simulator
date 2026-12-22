//! The ambient placer `FUN_00508D90` (the [`AmbientPlacer`] seam `density_update` calls) with its route scan
//! `0x4DFF10`, the lane bounds `0x4DF3B0` (lane test `0x4DF360`), the lane pickers `0x500090` / `0x500100` and the
//! integer draw `0x45D910`, ported from the PC v1.0 bytes (gate P7).
//!
//! A route list (`0x17965B8 + slot * 0x1218`, [`RouteList`]) holds the roads ahead of a player as distance ranges along
//! the route. The placer takes the entries whose range holds the key (`xmm4`), turns each into a road and a place along
//! it ([`route_candidates`]), keeps those heading the way the flags ask, looks the road up ([`RoadLookup`], the
//! seam for `0x4DF720`, ported in [`crate::roads`]), and asks the spawn `0x50AEC0` ([`AmbientSpawner`], the seam) for a
//! vehicle on each lane of type 0 or a group of one or two people on the first lane of type 1. Which is which is read
//! from the mid-mission capture (test `kind_lists_capture`): the eleven ambient vehicles of kind list 1 sit on lanes of
//! type 0 and the five humans of kind list 0 on lanes of type 1; the vehicle calls are the
//! ones `density_update` makes for `[0xED55C8]`, the demand it nets against the vehicle count `[0x17610C4]`. The spawn
//! `0x50AEC0` is [`crate::spawn::spawn`] (gate P18); it works on the request frame [`AmbientSpawn`], which carries over from
//! one lane of a candidate to the next as the placer leaves it.
//!
//! State: the group cursor `[0x198D90C]` ([`RoutePlacer::cursor`]; only `0x5090D3` / `0x5090EE` address it, scan of
//! every section of the unpacked exe) and the game LCG `[0xDFCBAC]`; gate P7 checks that a call writes nothing else.

use mercs2_core::random::Lcg;
use mercs2_physics::hkp::sse;

use crate::density::{above, at_least, AmbientPlacer, PlaceRequest, LIST_SLOTS};

/// Candidates `0x4DFF10` keeps (`cmp eax, 0x80` at `0x4DFF54` / `0x4E002B`), and entries a list holds (`+0x10` to
/// `+0x810`, 16 bytes each).
pub const ROUTE_CAP: usize = 0x80;

/// `[0xB977F8]` = 1e-4: the shortest stretch of the route's first road `0x4DFF10` places on.
const MIN_STRETCH: f32 = f32::from_bits(0x38D1_B717);
/// `[0xD1E430]` = 45.0 and `[0xB9B714]` = 80.0: the float the vehicle spawn passes, by the flags (`0x508E0E..0x508E32`).
const NEAR: f32 = 45.0;
const FAR: f32 = 80.0;
/// `[0xB977CC]` = 15.0: the request word `+0x38` (`0x508E9C`).
const REQUEST_15: f32 = 15.0;
/// `[0xB92874]` = 2.0: the gate float's factor against the path length (`0x508F79`).
const GATE_FACTOR: f32 = 2.0;
/// `[0xBBB99C]` = 0.5: half a lane's width (`0x4DF3D5`) and the vehicle spread (`0x50902E`).
const HALF: f32 = 0.5;
/// `[0xBEAD10]` = 35.0: the float the people spawn passes (`0x509180`).
const PEOPLE_FLOAT: f32 = 35.0;

/// One entry of a route list (16 bytes at `+0x10 + 0x10 i`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RouteEntry {
    /// `+0` / `+4`: the stretch of the route this road covers, in metres from the route's start.
    pub from: f32,
    pub to: f32,
    /// `+8`: the road's key (the lookup's argument).
    pub road: u32,
    /// `+0xC`: not read by the placer.
    pub b12: u8,
    /// `+0xD`: `0xFF` when the route runs the road backwards (`0x4E00AD`); its sign-extension is the candidate's side.
    pub dir: u8,
    /// `+0xE` (i16): 0 for the road the route starts on (read through the list's head), else the heading.
    pub heading: i16,
}

/// A route list (`0x17965B8 + slot * 0x1218`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RouteList {
    /// `+4`: where on its first road the route starts (a fraction of the road).
    pub start: f32,
    /// `+8`: that road's length.
    pub length: f32,
    /// `+0xC`: non-zero when the route runs the first road forwards.
    pub forward: u32,
    /// `+0x10`: the entries (`+0` holds their count).
    pub entries: Vec<RouteEntry>,
    /// `+0x810`: the entries in route order (one index per entry); the scan walks them in this order and stops at the
    /// first that starts past the key.
    pub order: Vec<u32>,
}

/// One candidate `0x4DFF10` writes: four parallel arrays on the placer's stack.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Candidate {
    /// `esp+0xE8`: the side (1 / -1).
    pub side: i32,
    /// `esp+0x2E8`: the road.
    pub road: u32,
    /// `esp+0x6E8`: the place along the road, a fraction.
    pub t: f32,
    /// `esp+0x4E8`: the heading (the entry's i16; 1 / -1 for the first road).
    pub heading: i32,
}

/// `FUN_004DFF10`: the candidates of a route list for a key, at most [`ROUTE_CAP`]. Entries in route order: one that
/// starts past the key ends the scan, one that ends before it is passed. A road with a heading gives one candidate
/// (`0x4E00A7`): its side the entry's `+0xD` sign-extended, `t` = `(key - from) / (to - from)`, or one minus that when
/// `+0xD` is `0xFF`. The first road (heading 0) gives up to two, read through the list's head: ahead of the start in
/// the route's direction (heading 1) and behind it (heading -1), each when the stretch that way is at least 1e-4 and
/// at least the key, `t` = the start moved by `key / stretch`.
pub fn route_candidates(list: &RouteList, key: f32) -> Result<Vec<Candidate>, String> {
    if list.order.len() != list.entries.len() || list.entries.len() > ROUTE_CAP {
        return Err(format!(
            "route list: {} entries, {} order indices (the list holds at most {ROUTE_CAP}, one index each)",
            list.entries.len(),
            list.order.len()
        ));
    }
    let mut out = Vec::new();
    for &i in &list.order {
        if out.len() >= ROUTE_CAP {
            break;
        }
        let e = list.entries.get(i as usize).ok_or_else(|| {
            format!("0x4DFF6C: route order index {i} past the list's {} entries", list.entries.len())
        })?;
        if above(e.from, key) {
            break;
        }
        if above(key, e.to) {
            continue;
        }
        let span = sse::sub(e.to, e.from);
        let off = sse::sub(key, e.from);
        if e.heading != 0 {
            let f = sse::div(off, span);
            out.push(Candidate {
                side: e.dir as i8 as i32,
                road: e.road,
                t: if e.dir != 0xFF { f } else { sse::sub(1.0, f) },
                heading: e.heading as i32,
            });
            continue;
        }
        let fw = list.forward != 0;
        let (start, length) = (list.start, list.length);
        let ahead = sse::mul(length, if fw { sse::sub(1.0, start) } else { start });
        if !(above(MIN_STRETCH, ahead) || above(key, ahead)) {
            let q = sse::div(key, ahead);
            let t = if fw { sse::add(start, q) } else { sse::sub(start, q) };
            out.push(Candidate { side: if fw { 1 } else { -1 }, road: e.road, t, heading: 1 });
        }
        if out.len() >= ROUTE_CAP {
            continue;
        }
        let behind = sse::mul(length, if fw { start } else { sse::sub(1.0, start) });
        if above(MIN_STRETCH, behind) || above(key, behind) {
            continue;
        }
        let q = sse::div(key, behind);
        let t = if fw { sse::sub(start, q) } else { sse::add(start, q) };
        out.push(Candidate { side: if fw { -1 } else { 1 }, road: e.road, t, heading: -1 });
    }
    Ok(out)
}

/// What the road lookup `0x4DF720` ([`crate::roads`]) answers for a road, its 0x28-byte struct by value: `+0` the
/// road's table entry, `+4` its `Road` row, `+0xC` its `path` asset (whose `+0x38` is [`Self::length`]), `+0x10` its
/// `LaneData` row (4 lanes × {type, offset word, width, centre}), `+0x14` the key, `+0x18` / `+0x1C` the path's name and
/// type `0xBCFE6314`, `+0x20` from [`Self::lane_zero`], `+0x24` the byte 1. `+8` is written by neither the lookup nor
/// the placer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoadView {
    pub key: u32,
    /// `[+0]`: the entry as the lookup found or built it.
    pub entry: crate::roads::RoadEntry,
    /// `[+4]`: the `Road` row.
    pub road: [u32; 10],
    /// `+0x18`: the `path` asset's name (the row's word 0).
    pub path: u32,
    /// `[+0xC] + 0x38`: the path's length.
    pub length: f32,
    /// `[+0x10]`: the `LaneData` row.
    pub lanes: [u32; 16],
    /// The `LaneZeroDirection` row's word when lane 0's type is 0 and lanes 1..3's are not and the key has a row
    /// (`0x247C725..0x247C77E`).
    pub lane_zero: Option<u32>,
}

impl RoadView {
    /// `+0x20`: 0 when the key has no `LaneZeroDirection` row, else `(word != 0) + 0x1A53CE0()`.
    ///
    /// The helper `0x1A53CE0` (descriptor `0x245C353`, the SecuROM VM wrapper) answers 1. PROVEN: the audit ran it
    /// through the SecuROM VM from the exe's bytes (`game-files/canonical/dumps/mercs2_unpacked.exe`) on the NG and
    /// MM captures, three context words each (`0`, `0x12345678`, `0x017BD9E8`): `eax = 1` in all six runs (log
    /// `vm_const.log`, script `vm_const.py`, kept with the audit's evidence). The exe's `0x247C75E..0x247C782` writes
    /// that sum to `+0x20`; the spawn `0x50AEC0` reads it as `0` keeps the side, `1` and any other value set it to
    /// +1, `2` to -1 (`cmp`/`je` chain at `0x50AED5..0x50AEEE`).
    pub fn word_20(&self) -> u32 {
        match self.lane_zero {
            None => 0,
            Some(w) => u32::from(w != 0) + 1,
        }
    }
}

/// What `0x4DF5D0` reads of an owner's model and health rows; each method is one callee of the exe function.
pub trait HardpointNodes {
    /// `0x649F00` (`eax` = the owner): the owner's scene-object row `p` (`RuntimeSceneObject` pool `0xDF9CC4`); `Some(head)`
    /// is `[p]`, `None` when there is no row or `[p]` is 0.
    fn scene_head(&mut self, owner: u32) -> Option<u32>;
    /// `[[head + 4] + 0x10]`: the number of posed nodes.
    fn posed_nodes(&mut self, head: u32) -> i32;
    /// `0x423DC0` (`esi` = the ModelName container `0xDF6C08`, `eax` = the owner) then `0x4352B0` (`eax` = its first word):
    /// the owner's model resource's `+0x14` word; `None` when the resource lookup answers 0.
    fn model_kind(&mut self, owner: u32) -> Option<u16>;
    /// `0x470520` (`ecx` = the model, `[esp]` = the hash): the index of the model's node named `hash`, -1 for none.
    fn find_node(&mut self, owner: u32, hash: u32) -> i32;
    /// The model's node `idx` (`[model + 0x60] + 0xB0 * idx`): the word at `+4` as an i16, its parent.
    fn node_parent(&mut self, owner: u32, idx: i32) -> i16;
    /// The word at `+0` of the model's node `idx`: its name hash.
    fn node_hash(&mut self, owner: u32, idx: i32) -> u32;
    /// `0x6657D0` (`eax` = the owner): the owner's `RuntimeNodeHealth` row's first word, `None` for 0 or no row.
    fn node_health(&mut self, owner: u32) -> Option<u32>;
    /// `0x435140` (`ecx` = the node hash, `eax` = `edi` = the row's word): the word its answer points to, `None` for 0.
    fn node_key(&mut self, row: u32, hash: u32) -> Option<u32>;
}

/// `FUN_004DF5D0` (cdecl `owner`, `hash`): the node-health key for the hardpoint node named `hash` of the owner's model
/// (hardpoint family, `docs/reverse_engineer/population_spawner/hardpoint_family.md` section C). 0 when the owner has no
/// scene-object row or model, or the model's `+0x14` word is not 2 or 4; -1 when the model has no such node, the owner
/// has no node-health row, or no ancestor holds a key. The node's parents are followed up while the parent index is at
/// least the posed-node count; then each ancestor's name hash is asked of the node-health row and the first answer's
/// word is returned. The hardpoint node itself is never asked. The exe also sets bit 0 of the static-init byte
/// `[0x198E17C]` on entry, which nothing reads back. A parent index below 0 reached from a negative posed-node count is
/// an error: the exe reads the node record before the array.
pub fn hardpoint_node_key(world: &mut impl HardpointNodes, owner: u32, hash: u32) -> Result<u32, String> {
    let Some(head) = world.scene_head(owner) else { return Ok(0) };
    let Some(kind) = world.model_kind(owner) else { return Ok(0) };
    if kind != 2 && kind != 4 {
        return Ok(0);
    }
    let idx = world.find_node(owner, hash);
    if idx < 0 {
        return Ok(u32::MAX);
    }
    let posed = world.posed_nodes(head);
    let mut idx = idx;
    let mut parent = i32::from(world.node_parent(owner, idx));
    while parent >= posed {
        idx = parent;
        if idx < 0 {
            return Err(format!("0x4DF686: posed-node count {posed} is negative; the exe reads node {idx}'s record before the node array"));
        }
        parent = i32::from(world.node_parent(owner, idx));
    }
    let Some(row) = world.node_health(owner) else { return Ok(u32::MAX) };
    while parent >= 0 {
        let name = world.node_hash(owner, parent);
        if let Some(key) = world.node_key(row, name) {
            return Ok(key);
        }
        parent = i32::from(world.node_parent(owner, parent));
    }
    Ok(u32::MAX)
}

/// The road lookup `0x4DF720` (`= [0x2459328]` = `0x247C5E0`): `None` when it returns false.
pub trait RoadLookup {
    fn lookup(&mut self, road: u32) -> Result<Option<RoadView>, String>;
}

/// `FUN_004DF3B0` with the lane test `0x4DF360` (a lane is there when its type is not 3): per lane, whether it is
/// there and its two bounds across the road. Lane 0 spans its centre ± half its width; each later lane starts at its
/// `+0xC`, plus the previous present lane's outer bound when its offset word (`+4`) is 0, and ends its width further.
/// Lane 3 tests lane 2's offset word, not its own (`0x4DF48A`: `cmp [ecx+0x24]`). A missing lane's bounds are 0 and
/// it does not move the running bound.
pub fn lane_bounds(lanes: &[u32; 16]) -> ([u8; 4], [f32; 4], [f32; 4]) {
    let f = |i: usize| f32::from_bits(lanes[i]);
    let (mut mask, mut lo, mut hi) = ([0u8; 4], [0f32; 4], [0f32; 4]);
    let mut outer = 0f32;
    for i in 0..4 {
        if lanes[4 * i] == 3 {
            continue;
        }
        mask[i] = 1;
        if i == 0 {
            lo[0] = sse::sub(f(3), sse::mul(f(2), HALF));
            hi[0] = sse::add(sse::mul(f(2), HALF), f(3));
        } else {
            let offset_word = if i == 3 { lanes[9] } else { lanes[4 * i + 1] };
            let mut a = f(4 * i + 3);
            if offset_word == 0 {
                a = sse::add(a, outer);
            }
            lo[i] = a;
            hi[i] = sse::add(f(4 * i + 2), a);
        }
        outer = hi[i];
    }
    (mask, lo, hi)
}

/// What `FUN_00502650` answers: the lane `x` lies in and the direction, or none with the last distance it wrote.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LaneSelect {
    /// `*lane` and `*direction` (cdecl args 3 and 4) when the answer is true.
    pub hit: Option<(i32, i32)>,
    /// `*outside` (arg 5): `x - hi` of the last lane present that did not hold `x`, `None` when none was written.
    pub outside: Option<f32>,
}

/// `FUN_00502650` (cdecl side byte, along, &lo, &lane, &direction, &outside; `eax` = &hi, `edi` = the `LaneData` row,
/// `xmm0` = x): per lane 0..3 present (type not 3), in order: `x` below its low bound (`comiss; jb`, so a NaN too) or
/// above its high bound writes `*outside` = x - high and goes on; else it is the lane: `*lane` = the index, negated
/// when the side byte is set, `*direction` = 1 when `along` is at least 0.0, else -1 (`jb`, so a NaN gives -1); true.
/// No lane: false.
pub fn lane_select(lanes: &[u32; 16], lo: &[f32; 4], hi: &[f32; 4], x: f32, negative: bool, along: f32) -> LaneSelect {
    let mut outside = None;
    for i in 0..4 {
        if lanes[4 * i] == 3 {
            continue;
        }
        if x >= lo[i] && hi[i] >= x {
            let lane = if negative { -(i as i32) } else { i as i32 };
            let direction = if along >= 0.0 { 1 } else { -1 };
            return LaneSelect { hit: Some((lane, direction)), outside };
        }
        outside = Some(sse::sub(x, hi[i]));
    }
    LaneSelect { hit: None, outside }
}

/// `FUN_00500090` (`eax` = the first lane to try): the first lane from there whose type is 0 (the lanes the capture's
/// ambient vehicles sit on), or -1.
pub fn vehicle_lane(lanes: &[u32; 16], from: i32) -> i32 {
    (from.max(0)..4).find(|&i| lanes[4 * i as usize] == 0).unwrap_or(-1)
}

/// `FUN_00500100`: the first lane whose type is 1 (the lanes the capture's ambient humans sit on), or -1.
pub fn people_lane(lanes: &[u32; 16]) -> i32 {
    (0..4).find(|&i| lanes[4 * i as usize] == 1).unwrap_or(-1)
}

/// The request `0x508D90` hands the spawn `0x50AEC0` (`eax` = its frame at `esp+0x28`, five stack words): the frame the
/// placer writes once per candidate (`0x508EA4..0x508EE6`, then the lookup and the bounds) and the spawn
/// ([`crate::spawn::spawn`]) reads and writes, carried over to the candidate's next lane. The road struct's `+8` is written by
/// nobody.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AmbientSpawn {
    /// Stack word 0: 5 (flag `0x10`), 3 (flag 8), 0 (flag 1), else 1.
    pub kind: u32,
    /// Stack words 1..4: vehicles `(0, 1, 45 or 80, 1)`, people `(1, 0, 35, n)` (floats as bits).
    pub args: [u32; 4],
    /// `esp+0x28..+0x30` (frame `+0..+8`): the transform's point the spawn writes (`0x50A3D0`, the group).
    pub pos: [f32; 3],
    /// `esp+0x34` (`+0xC`): the transform's counter. The placer never writes it: retail's first read is of stack its
    /// frame left (catalog #93); the port starts it at 0 for each placer call ([`place`]). Nothing outside the spawn
    /// reads it (the spawn worker's `0x673070` reads `+0..+8` and `+0x10..+0x1C` of the frame).
    pub counter: u32,
    /// `esp+0x38..+0x44` (`+0x10..+0x1C`): the transform's quaternion (`0x50A3D0`).
    pub quat: [f32; 4],
    /// `esp+0x48..+0x50` (`+0x20..+0x28`): the initial velocity (`0x508CE0`).
    pub velocity: [f32; 3],
    /// `esp+0x54`: the place along the road, clamped into `[gate / length, 1 - gate / length]`.
    pub t: f32,
    /// `esp+0x58` (`+0x30`): 0.0; the spawn's lane frame writes the lane's middle across the road (`0x50A1F4`).
    pub w58: f32,
    /// `esp+0x5C`: vehicles `(0.5 - u) * 0.5`, people `u` (`u` a unit draw).
    pub spread: f32,
    /// `esp+0x60` (`+0x38`): 15.0; the spawn writes its reach (stack word 3).
    pub w60: f32,
    /// `esp+0x64` (`+0x3C`): 0; the spawn's unit choice writes the unit.
    pub w64: u32,
    /// `esp+0x68`: the road.
    pub road: u32,
    /// `esp+0x6C`: the lane, negated on the side below 0.
    pub lane: i32,
    /// `esp+0x70..0x73` (`+0x48..+0x4B`): 0, 1, the group cursor's bit 0 (vehicles 0), 0; the spawn writes `+0x48` (the
    /// initial velocity ran) and `+0x4B` (the people list was chosen).
    pub bytes: [u8; 4],
    /// `esp+0x74`: the lookup's struct.
    pub road_view: RoadView,
    /// `esp+0x9C`: the path asset's `+0x38`.
    pub length: f32,
    /// `esp+0xA0..0xC3`: [`lane_bounds`].
    pub mask: [u8; 4],
    pub lo: [f32; 4],
    pub hi: [f32; 4],
    /// `esp+0xC4` (`+0x9C`): the side (vehicles: the candidate's, negated by flag 2; people: from the cursor's bit 1);
    /// the spawn may rewrite it for lane 0 (`0x50AEF9`), and the candidate's next lane takes its sign from it
    /// (`0x5090C7`).
    pub side: i32,
    /// `esp+0xC8`: the lane index.
    pub lane_index: i32,
    /// `esp+0xCC..+0xD4` (`+0xA4..+0xAC`): the direction the spawn's lane frame writes.
    pub forward: [f32; 3],
    /// `esp+0xD8..+0xE0` (`+0xB0..+0xB8`): the point the spawn's lane frame writes.
    pub point: [f32; 3],
}

/// The frame words the placer never writes, carried from one candidate to the next within a call.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Unwritten {
    pos: [f32; 3],
    counter: u32,
    quat: [f32; 4],
    velocity: [f32; 3],
    forward: [f32; 3],
    point: [f32; 3],
}

impl Unwritten {
    fn of(s: &AmbientSpawn) -> Unwritten {
        Unwritten { pos: s.pos, counter: s.counter, quat: s.quat, velocity: s.velocity, forward: s.forward, point: s.point }
    }
}

/// The spawn `0x50AEC0` (ret `0x14`) on the frame, with the game LCG: true when it placed (a non-zero key).
pub trait AmbientSpawner {
    fn spawn(&mut self, s: &mut AmbientSpawn, rng: &mut Lcg) -> Result<bool, String>;
}

/// The placer over the route lists, with its two seams and the group cursor `[0x198D90C]`.
pub struct RoutePlacer<'a> {
    pub lists: &'a [RouteList; LIST_SLOTS],
    /// `[0x198D90C]`: 0 at load (zero fill past `.data`'s raw size), 4 in the mid-mission capture.
    pub cursor: &'a mut i32,
    pub roads: &'a mut dyn RoadLookup,
    pub spawner: &'a mut dyn AmbientSpawner,
}

impl AmbientPlacer for RoutePlacer<'_> {
    fn place(&mut self, req: &PlaceRequest, rng: &mut Lcg) -> Result<i32, String> {
        let list = self.lists.get(req.slot).ok_or_else(|| format!("placer: list slot {} past {LIST_SLOTS}", req.slot))?;
        place(list, req, rng, self.cursor, self.roads, self.spawner)
    }
}

/// `FUN_00508D90`: place up to `req.count` along `list` and return how many were placed; 0 when the list is empty
/// (`0x508DA6`), and 0 also when a people candidate's road has no lane of type 1 (`0x509162` → `0x508DA6`), whatever was
/// placed before it in this call (retail defect #62).
pub fn place(
    list: &RouteList,
    req: &PlaceRequest,
    rng: &mut Lcg,
    cursor: &mut i32,
    roads: &mut dyn RoadLookup,
    spawner: &mut dyn AmbientSpawner,
) -> Result<i32, String> {
    if list.entries.is_empty() {
        return Ok(0);
    }
    let fl = req.flags as u8;
    let (b11, b10, b12) = if fl & 0x10 != 0 {
        (true, false, false)
    } else if fl & 8 != 0 {
        (false, true, false)
    } else {
        (false, false, fl & 1 != 0)
    };
    let b13 = fl & 2 != 0;
    let b4 = fl & 4 != 0;
    let heading = if b4 { -1 } else { 1 };
    let float = if b11 || (b4 && !b12 && !b10) { NEAR } else { FAR };
    let kind = if b11 {
        5
    } else if b10 {
        3
    } else {
        u32::from(!b12)
    };
    let mut placed = 0i32;
    // the frame words the placer never writes (`esp+0x28..+0x53`, `+0xCC..+0xE3`): they carry from one candidate's
    // spawns to the next; 0 at the call (retail: its stack, read first by the spawn's counter only, catalog #93)
    let mut carry = Unwritten::default();
    for c in route_candidates(list, req.reach)? {
        if placed >= req.count {
            return Ok(placed);
        }
        if c.heading != heading {
            continue;
        }
        let Some(view) = roads.lookup(c.road)? else { continue };
        let length = view.length;
        let (mask, lo, hi) = lane_bounds(&view.lanes);
        let side = if b13 { c.side.wrapping_neg() } else { c.side };
        if at_least(sse::mul(req.gate, GATE_FACTOR), length) {
            continue;
        }
        let low = sse::div(req.gate, length);
        let high = sse::sub(1.0, low);
        let t = if above(low, c.t) {
            low
        } else if above(c.t, high) {
            high
        } else {
            c.t
        };
        let mut s = AmbientSpawn {
            kind,
            args: [0; 4],
            pos: carry.pos,
            counter: carry.counter,
            quat: carry.quat,
            velocity: carry.velocity,
            t,
            w58: 0.0,
            spread: 0.0,
            w60: REQUEST_15,
            w64: 0,
            road: c.road,
            lane: 0,
            bytes: [0, 1, 0, 0],
            road_view: view,
            length,
            mask,
            lo,
            hi,
            side,
            lane_index: 0,
            forward: carry.forward,
            point: carry.point,
        };
        if req.individual {
            let mut lane = vehicle_lane(&view.lanes, 0);
            while lane >= 0 {
                s.lane_index = lane;
                // the first lane's sign is the candidate's side (`0x509009`), a later one's `+0x9C` as the spawn left
                // it (`0x5090C7`); the frame starts with the candidate's side, so both read `s.side`
                s.lane = if s.side < 0 { lane.wrapping_neg() } else { lane };
                s.spread = sse::mul(sse::sub(HALF, rng.next_unit()), HALF);
                s.args = [0, 1, float.to_bits(), 1];
                let made = spawner.spawn(&mut s, rng)?;
                carry = Unwritten::of(&s);
                if made {
                    placed += 1;
                    if placed >= req.count {
                        return Ok(placed);
                    }
                }
                lane = vehicle_lane(&view.lanes, lane + 1);
            }
        } else {
            let cur = if *cursor >= 4 { 0 } else { *cursor };
            s.bytes[2] = u8::from(cur & 1 != 0);
            let gside = if cur & 2 != 0 { 1 } else { -1 };
            *cursor = cur.wrapping_add(1);
            s.spread = rng.next_unit();
            s.side = gside;
            let lane = people_lane(&view.lanes);
            if lane < 0 {
                return Ok(0);
            }
            s.lane_index = lane;
            s.lane = if gside < 0 { -lane } else { lane };
            let n = (rng.next_draw() % 2) as i32 + 1;
            s.args = [1, 0, PEOPLE_FLOAT.to_bits(), n as u32];
            let made = spawner.spawn(&mut s, rng)?;
            carry = Unwritten::of(&s);
            if made {
                placed += n;
                if placed >= req.count {
                    return Ok(placed);
                }
            }
        }
    }
    Ok(placed)
}
