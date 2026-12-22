//! The population regions: the pool of 128 region slots a `PopulationDensity` component fills when its entity goes
//! live, the per-frame list pass that moves them between the pending and active lists, and the region select
//! `FUN_004D60E0` that writes each player's desired vehicles / people (`[0xED55C8 + 4p]` / `[0xED55B0 + 4p]`, read by
//! [`crate::density_update`]; which is which: [`crate::density::KIND_LISTS`]). Ported from the PC v1.0 bytes, gated by gate P2 (`tests/region_select_gate.rs`).
//!
//! Where regions come from: the `PopulationDensity` component's activate `0x66B3A0` (vtable entry `0xBCCAB4`) resolves
//! the entity's record (pool `0x17BDAD8`) and adds a region (`0x4D6730` -> `0x2478250`: a slot from the free list
//! `[0xDD0060]` / `[0xDD0264]`, the init `0x4D6300`, then the pending list `[0xDCFC40]` / `[0xDCFE44]`, or back to the
//! free list when the entity has no `LineRegion`); its deactivate `0x66B3C0` (`0xBCCAC4`) removes it (`0x4D6590` ->
//! `0x2465E50`). The rect is the bounds of the entity's `LineRegion` asset ([`LineShape`]), copied when the asset is
//! placed; the containment test is that asset's polygon (`0x28F1000` -> `0x45EBB0`).
//!
//! Each frame `0x4D60E0` (players `[0x1175D80]` > 0) runs the list pass `0x2460960` (through the SecuROM thunk
//! `0x4D5AF0`): a pending region whose padded rect holds a player's look-ahead point becomes active (acquiring its two
//! name references the first time), an active one no look-ahead point is inside goes back to pending (releasing them).
//! Then, per player, it keeps the active region of the highest priority whose rect and polygon hold the player's camera
//! eye (or its look-ahead point, by `[0xED5598 + 4p]`), the smaller edge margin breaking a tie, and writes its counts,
//! or 2 / 2 when none holds it (`0x4D62CD` / `0x4D62E2`). The eye and look-ahead arrays are the population anchors
//! (notes `population_spawner/anchors.md`: eye `0x1796530`, look-ahead `0x179650C` = eye + the flat forward × 15 or 5).
//!
//! The pass's tail `0x2460C77` is [`road_region_tail`]: when a region changed list it queues every key of the
//! `RtRoadIntersection` container (`0x17BFE28`) for a containing-region lookup (`0x4DEC10` -> [`RegionPool::region_at`]
//! = `0x4D5FB0`) and drains that queue `[[0x245FC2C]]` = `0xED2360` ten found intersections per frame, writing each
//! arm's region `+0x3C` ([`RoadArms::regions`]); gated by gate P6 (`tests/road_region_tail_gate.rs`).
//!
//! Not ported: the faction hash `0x4DEE00` behind region `+0x3C` ([`Region::mask`]). The population-list acquire /
//! release behind [`RegionOp`] is [`crate::lists::PopulationLists`].

use mercs2_core::d3dx;
use mercs2_formats::lineregion::LineShape;
use mercs2_physics::hkp::{sse, x87};

use crate::components::{PopulationDensity, TrafficControl};
use crate::density::{above, MAX_PLAYERS};
use crate::roads::{component_row, rotation, transform_point, x87_copy, RoadContainer, RoadSource};

/// Region slots, and the capacity of each of the three lists (`[0xDD0058]`, `[0xDCFE48]`, `[0xDD0268]` = 0x80; the
/// lists are 0x200-byte arrays).
pub const REGION_POOL: usize = 128;
/// The desired vehicles and people of a player no active region holds (`0x4D62CD` / `0x4D62E2`).
pub const DEFAULT_DESIRED: i32 = 2;
/// The margin around an unnamed region's rect (`[0xB984A8]`).
const PAD_UNNAMED: f32 = 200.0;
/// The margin around a named one (`[0xB92870]`).
const PAD_NAMED: f32 = 100.0;
/// The reference values that leave a region unnamed (`0x4D630F..0x4D6343`).
const NO_NAME: [u32; 4] = [0xFFFF_FFFF, 0, 0x8000_8387, 0x8000_8386];
/// Region states (`+0x34`): initialised, resolved (rect copied, not active), active.
pub const STATE_INIT: u32 = 1;
pub const STATE_RESOLVED: u32 = 2;
pub const STATE_ACTIVE: u32 = 3;

/// One region slot, the exe's 0x48 bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Region {
    /// `+0x00..+0x0C`: the rect widened by the margin (min X, min Z, max X, max Z); the list pass tests the look-ahead
    /// points in it.
    pub pad: [f32; 4],
    /// `+0x10..+0x1C`: the `LineRegion` asset's bounds (min X, min Z, max X, max Z).
    pub rect: [f32; 4],
    /// `+0x20`: the owning entity.
    pub owner: u32,
    /// `+0x24` / `+0x28`: the record's desired vehicles / people.
    pub vehicles: i32,
    pub people: i32,
    /// `+0x2C` / `+0x30`: the record's two name references.
    pub refs: [u32; 2],
    /// `+0x34`: [`STATE_INIT`], [`STATE_RESOLVED`] or [`STATE_ACTIVE`] (0 after a failed init).
    pub state: u32,
    /// `+0x38`: the record's priority.
    pub priority: i32,
    /// `+0x3C`: built by the init from the record's traffic control and faction. `None` where it needs the faction
    /// hash `0x4DEE00` (unported); [`road_region_tail`] reads it (an unknown one it needs is an error).
    pub mask: Option<u32>,
    /// `+0x40`: the `LineRegion` asset's name hash, written when the rect is resolved.
    pub line: u32,
    /// `+0x44`: the name references are held.
    pub referenced: u8,
    /// `+0x45`: unnamed (the 200 m margin).
    pub unnamed: u8,
    /// `+0x46..+0x47`: padding, kept as the slot holds it.
    pub tail: [u8; 2],
}

impl Region {
    /// A slot from its 18 words.
    pub fn from_words(w: &[u32; 18]) -> Region {
        let f = |i: usize| f32::from_bits(w[i]);
        let b = w[17].to_le_bytes();
        Region {
            pad: [f(0), f(1), f(2), f(3)],
            rect: [f(4), f(5), f(6), f(7)],
            owner: w[8],
            vehicles: w[9] as i32,
            people: w[10] as i32,
            refs: [w[11], w[12]],
            state: w[13],
            priority: w[14] as i32,
            mask: Some(w[15]),
            line: w[16],
            referenced: b[0],
            unnamed: b[1],
            tail: [b[2], b[3]],
        }
    }

    /// The 18 words; `None` at index 15 when [`Region::mask`] is unknown.
    pub fn to_words(&self) -> [Option<u32>; 18] {
        let f = |x: f32| Some(x.to_bits());
        [
            f(self.pad[0]),
            f(self.pad[1]),
            f(self.pad[2]),
            f(self.pad[3]),
            f(self.rect[0]),
            f(self.rect[1]),
            f(self.rect[2]),
            f(self.rect[3]),
            Some(self.owner),
            Some(self.vehicles as u32),
            Some(self.people as u32),
            Some(self.refs[0]),
            Some(self.refs[1]),
            Some(self.state),
            Some(self.priority as u32),
            self.mask,
            Some(self.line),
            Some(u32::from_le_bytes([self.referenced, self.unnamed, self.tail[0], self.tail[1]])),
        ]
    }
}

/// What the regions need from the world: the entity's `LineRegion` and the loaded `lineregion` assets.
pub trait LineRegions {
    /// `0x5857E0` on the `LineRegion` pool `0x17BDC68`: the asset name hash the entity's `LineRegion` names, `None`
    /// when the entity has none.
    fn owner_line(&self, owner: u32) -> Option<u32>;
    /// The loaded asset `{hash, 0x6310807F}` (`0x874150`, and `0x45F050` in the resolve), `None` when not loaded.
    fn shape(&self, hash: u32) -> Option<&LineShape>;
}

/// A population-list reference call the regions make, in the exe's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionOp {
    /// `0x4E90E0(hash, 0)`: a region became active for the first time (`0x24609D9`, `0x2460A06`).
    Acquire(u32),
    /// The release sequence on `hash`: `0x4E8510`'s lookup in the table `0x16E79F8` (loading the list through
    /// `0x4E83F0` when absent), then `0x4E9330(hash, 0)` when the table's word is non-zero. Started by the list pass
    /// (`0x2460AED`, `0x2460B9F`) and the remove (`0x4E8510` from `0x2465F2A` / `0x2465F72`).
    Release(u32),
}

/// What `0x4D60E0` reads besides the regions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RegionInputs {
    /// `[0x1175D80]`: the players.
    pub players: i32,
    /// `[0xED5598 + 4p]`: non-zero makes the select read the look-ahead point instead of the eye.
    pub use_look_ahead: [u32; MAX_PLAYERS],
    /// `0x179650C + 12p`: the look-ahead point (x, y, z). The list pass always tests this one.
    pub look_ahead: [[f32; 3]; MAX_PLAYERS],
    /// `0x1796530 + 12p`: the camera eye.
    pub eye: [[f32; 3]; MAX_PLAYERS],
}

/// What one `0x4D60E0` did besides writing the desired counts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RegionFrame {
    /// The list pass's flag at `0x2460C77`: a region changed list, so [`road_region_tail`] requeues every intersection.
    /// `None` when `0x4D60E0` ran nothing (no players).
    pub changed: Option<bool>,
    /// The reference calls, in order.
    pub ops: Vec<RegionOp>,
}

/// The region slots and the three lists, in the exe's order (index = list position; removal moves the last entry
/// into the hole).
#[derive(Clone, Debug, PartialEq)]
pub struct RegionPool {
    pub slots: Vec<Region>,
    /// `[0xDD0060]`, count `[0xDD0264]`: the slots not in use (taken from the end).
    pub free: Vec<usize>,
    /// `[0xDCFC40]`, count `[0xDCFE44]`.
    pub pending: Vec<usize>,
    /// `[0xDCFE50]`, count `[0xDD0054]`.
    pub active: Vec<usize>,
    /// `0x198D8B0` / `0x198D8B4` / `0x198D8B8`: the largest pending count before and after the pass and the largest
    /// active count; written by `0x4D60E0` only, read by nothing else in the exe.
    pub high_water: [i32; 3],
}

impl Default for RegionPool {
    fn default() -> Self {
        RegionPool::new()
    }
}

impl RegionPool {
    /// [`REGION_POOL`] zeroed slots, all free (in slot order; the order the exe's pool construction pushes them in was
    /// not read, and only which slot holds a region depends on it).
    pub fn new() -> RegionPool {
        RegionPool {
            slots: vec![Region::default(); REGION_POOL],
            free: (0..REGION_POOL).collect(),
            pending: Vec::new(),
            active: Vec::new(),
            high_water: [0; 3],
        }
    }

    /// The component's activate `0x66B3A0` -> region add `0x2478250`. `record` is the entity's `PopulationDensity`
    /// (`None`: no record, nothing happens, as for owner 0). A slot comes off the free list; the init `0x4D6300` fills it
    /// and it joins the pending list, or goes back to the free list when the entity has no `LineRegion`. An empty free
    /// list is an error: retail then initialises its fallback element `[0x246044C]` (`0x2478279`).
    pub fn add(&mut self, owner: u32, record: Option<&PopulationDensity>, lines: &dyn LineRegions) -> Result<(), String> {
        let Some(rec) = record else { return Ok(()) };
        if owner == 0 {
            return Ok(());
        }
        let slot = self.free.pop().ok_or("0x2478279: no free population region (128 in use); retail would initialise its fallback element [0x246044C]")?;
        let ok = init(&mut self.slots[slot], rec, owner, lines);
        let list = if ok { &mut self.pending } else { &mut self.free };
        // 0x4DDEE0: a full list refuses the entry (the slot is then in no list)
        if list.len() < REGION_POOL {
            list.push(slot);
        }
        Ok(())
    }

    /// The component's deactivate `0x66B3C0` -> region remove `0x2465E50` (only for an entity with a `record`): the
    /// last region of the active list, else of the pending list, whose owner is `owner` releases its references if it
    /// holds them, leaves its list and returns to the free list. No such region: nothing.
    pub fn remove(&mut self, owner: u32, has_record: bool) -> Vec<RegionOp> {
        let mut ops = Vec::new();
        if !has_record || owner == 0 {
            return ops;
        }
        let found = match self.active.iter().rposition(|&s| self.slots[s].owner == owner) {
            Some(i) => Some((true, i)),
            None => self.pending.iter().rposition(|&s| self.slots[s].owner == owner).map(|i| (false, i)),
        };
        let Some((in_active, i)) = found else { return ops };
        let list = if in_active { &mut self.active } else { &mut self.pending };
        let slot = list[i];
        let r = &mut self.slots[slot];
        if r.referenced != 0 {
            release(r, &mut ops);
        }
        list.swap_remove(i);
        if self.free.len() < REGION_POOL {
            self.free.push(slot);
        }
        ops
    }

    /// `FUN_004D60E0`: nothing when there are no players; else the list pass `0x2460960` and the select, writing
    /// `desired_people[p]` (`[0xED55B0 + 4p]`) / `desired_vehicles[p]` (`[0xED55C8 + 4p]`) for each player. More than
    /// three players is an error (the exe's per-player stack arrays are three wide).
    pub fn region_select(
        &mut self,
        inp: &RegionInputs,
        lines: &dyn LineRegions,
        desired_people: &mut [i32; MAX_PLAYERS],
        desired_vehicles: &mut [i32; MAX_PLAYERS],
    ) -> Result<RegionFrame, String> {
        if inp.players <= 0 {
            return Ok(RegionFrame::default());
        }
        let players = inp.players as usize;
        if players > MAX_PLAYERS {
            return Err(format!("0x4D6275: {players} players overrun 0x4D60E0's three-wide per-player arrays"));
        }
        self.high_water[0] = self.high_water[0].max(self.pending.len() as i32);
        let (changed, ops) = self.pass(inp, players, lines);
        let frame = RegionFrame { changed: Some(changed), ops };
        self.high_water[1] = self.high_water[1].max(self.pending.len() as i32);
        self.high_water[2] = self.high_water[2].max(self.active.len() as i32);

        // per player the same pick as 0x4D5FB0 (the exe inlines it with the players inner; each player's best is its own)
        for p in 0..players {
            let [x, _, z] = if inp.use_look_ahead[p] != 0 { inp.look_ahead[p] } else { inp.eye[p] };
            let (dv, dp) = match self.region_at(x, z, lines) {
                Some(s) => (self.slots[s].vehicles, self.slots[s].people),
                None => (DEFAULT_DESIRED, DEFAULT_DESIRED),
            };
            desired_vehicles[p] = dv;
            desired_people[p] = dp;
        }
        Ok(frame)
    }

    /// `FUN_004D5FB0` (the point on the stack): over the active list from the end, the region of the highest priority
    /// (from 0, so a negative priority never wins) whose rect (`comiss; ja`, bounds inclusive, a NaN passes) and polygon
    /// (`0x4D6520` -> `0x28F1000`) hold `(x, z)`; between equal priorities the strictly smaller margin to an edge wins.
    pub fn region_at(&self, x: f32, z: f32, lines: &dyn LineRegions) -> Option<usize> {
        let mut best: Option<usize> = None;
        let mut best_priority = 0i32;
        let mut best_margin = 0f32;
        for &slot in self.active.iter().rev() {
            let r = &self.slots[slot];
            if r.priority < best_priority {
                continue;
            }
            if r.rect[0] > x || x > r.rect[2] || r.rect[1] > z || z > r.rect[3] {
                continue;
            }
            // 0x28F1000: the asset by the region's +0x40; none, or a kind other than 2 / 4, holds nothing
            let holds = lines.shape(r.line).is_some_and(|s| s.kind_ok() && s.holds(x, z));
            if !holds {
                continue;
            }
            let (a, b) = (x - r.rect[0], r.rect[2] - x);
            let m1 = if b > a { a } else { b };
            let (c, d) = (z - r.rect[1], r.rect[3] - z);
            let m2 = if d > c { c } else { d };
            let m = if m2 > m1 { m1 } else { m2 };
            if best.is_none() || r.priority > best_priority || best_margin > m {
                best = Some(slot);
                best_priority = r.priority;
                best_margin = m;
            }
        }
        best
    }
}

impl RegionPool {
    /// The list pass `0x2460960` up to its tail `0x2460C77`: whether a region changed list, and the reference calls.
    fn pass(&mut self, inp: &RegionInputs, players: usize, lines: &dyn LineRegions) -> (bool, Vec<RegionOp>) {
        let mut ops = Vec::new();
        let mut changed = false;
        // pending, from the end: a region the activation test passes becomes active
        let mut i = self.pending.len();
        while i > 0 {
            i -= 1;
            let slot = self.pending[i];
            if !activation_test(&mut self.slots[slot], inp, players, lines) {
                continue;
            }
            let r = &mut self.slots[slot];
            if r.referenced == 0 {
                for h in [r.refs[1], r.refs[0]] {
                    if h != 0 {
                        ops.push(RegionOp::Acquire(h));
                    }
                }
                r.referenced = 1;
            }
            self.pending.swap_remove(i);
            if self.active.len() < REGION_POOL {
                self.active.push(slot);
            }
            changed = true;
        }
        // active, from the end: a region no look-ahead point is inside goes back to pending
        let mut j = self.active.len();
        while j > 0 {
            j -= 1;
            let slot = self.active[j];
            if any_inside(&mut self.slots[slot], inp, players) {
                continue;
            }
            let r = &mut self.slots[slot];
            if r.referenced != 0 {
                release(r, &mut ops);
            }
            self.active.swap_remove(j);
            if self.pending.len() < REGION_POOL {
                self.pending.push(slot);
            }
            changed = true;
        }
        (changed, ops)
    }
}

/// `0x4D6300` (`esi` = the slot, `edi` = the record, the owner on the stack): false leaves the slot at state 0.
fn init(r: &mut Region, rec: &PopulationDensity, owner: u32, lines: &dyn LineRegions) -> bool {
    r.state = 0;
    r.referenced = 0;
    r.unnamed = 0;
    if NO_NAME.contains(&rec.refs[0]) && NO_NAME.contains(&rec.refs[1]) {
        r.unnamed = 1;
    }
    if owner == 0 || lines.owner_line(owner).is_none() {
        return false;
    }
    r.owner = owner;
    r.priority = rec.priority;
    r.vehicles = rec.vehicles;
    r.people = rec.people;
    r.refs = rec.refs;
    // 0x4D6385..0x4D63DF: -1, then by the control 1 -> 0, 2 -> -5, 3 -> -3, 4 -> xor the faction hash; then, with a
    // faction and another control, xor the faction hash ^ 0x1FF8. The hash is 0x4DEE00 (a SecuROM thunk, unported).
    let base: u32 = match rec.traffic {
        TrafficControl::NoTraffic => 0,
        TrafficControl::NoVehicles => 0xFFFF_FFFB,
        TrafficControl::NoPeds => 0xFFFF_FFFD,
        _ => 0xFFFF_FFFF,
    };
    let hashed = rec.traffic == TrafficControl::BanFaction || rec.faction != 0;
    r.mask = if hashed { None } else { Some(base) };
    r.state = STATE_INIT;
    true
}

/// `0x4D6410` (`eax` = the slot): an active region fails; the entity must still have its `LineRegion`; a region at
/// [`STATE_INIT`] copies its asset's bounds once the asset is loaded, of kind 2 / 4 and placed, and widens them by its
/// margin; a region at [`STATE_RESOLVED`] then passes when a player's look-ahead point is inside the widened rect
/// (`0x4D6790`).
fn activation_test(r: &mut Region, inp: &RegionInputs, players: usize, lines: &dyn LineRegions) -> bool {
    if r.state == STATE_ACTIVE {
        return false;
    }
    let pad = if r.unnamed != 0 { PAD_UNNAMED } else { PAD_NAMED };
    let Some(hash) = lines.owner_line(r.owner) else { return false };
    if r.state == STATE_INIT {
        let Some(s) = lines.shape(hash) else { return false };
        if !s.kind_ok() || !s.placed {
            return false;
        }
        r.state = STATE_RESOLVED;
        // fld / fstp copies (bit-exact for every non-signalling value), then the margin by addss / subss
        r.rect[2] = s.max_x;
        r.rect[3] = s.max_z;
        r.pad[2] = pad + r.rect[2];
        r.pad[3] = r.rect[3] + pad;
        r.rect[0] = s.min_x;
        r.rect[1] = s.min_z;
        r.pad[0] = r.rect[0] - pad;
        r.pad[1] = r.rect[1] - pad;
        r.line = hash;
    }
    r.state == STATE_RESOLVED && any_inside(r, inp, players)
}

/// `0x4D6790` (`esi` = the slot): a player whose look-ahead point is inside the widened rect (bounds inclusive, a NaN
/// fails) makes the region [`STATE_ACTIVE`]; none makes it [`STATE_RESOLVED`].
fn any_inside(r: &mut Region, inp: &RegionInputs, players: usize) -> bool {
    for a in inp.look_ahead.iter().take(players) {
        let (x, z) = (a[0], a[2]);
        if x >= r.pad[0] && r.pad[2] >= x && z >= r.pad[1] && r.pad[3] >= z {
            r.state = STATE_ACTIVE;
            return true;
        }
    }
    r.state = STATE_RESOLVED;
    false
}

/// The release of a held region's references, `+0x30` then `+0x2C` (each when non-zero), then `+0x44` cleared.
fn release(r: &mut Region, ops: &mut Vec<RegionOp>) {
    for h in [r.refs[1], r.refs[0]] {
        if h != 0 {
            ops.push(RegionOp::Release(h));
        }
    }
    r.referenced = 0;
}

/// The requeue's queue capacity (`0x2460CD4`: `cmp ecx, 0x100`); past it the requeue updates the intersection at once.
pub const ROAD_QUEUE: usize = 256;
/// Found intersections the drain updates per frame (`[esp+0x18]` = 10 at `0x2460D6F` / `0x2460D81`).
pub const ROAD_DRAIN: i32 = 10;
/// An empty key slot of the container (`cmp [edi + 4i], -1`).
pub const NO_KEY: u32 = 0xFFFF_FFFF;
/// The arms `0x4DEC10` walks (`cmp edi, 6`).
pub const ROAD_ARMS: usize = 6;

/// The words of an `RtRoadIntersection` element (0xC4 bytes, `[0x17BFE4C]`).
pub const ROAD_ARMS_WORDS: usize = 0xC4 / 4;
/// The arm names the build matches a `RoadIntersection` row's words 25..30 against: `.data` `0xDFDC80`, six words,
/// read only at `0x4DE6A8` / `0x4DE6CE`; the same in the exe image and both captures.
pub const ARM_NAMES: [u32; ROAD_ARMS] = [0x3083_3E3B, 0x1685_53E4, 0x3087_BB69, 0x968A_9A92, 0xB88D_0EAF, 0xAE8F_3D88];
/// `[0xDFDB5C]` = -1.0 (`.data`, the image and both captures): every arm's angle before the build sets it.
const NO_ANGLE: f32 = -1.0;
/// `[0xBEAA2C]` = -0.0: the angle is `-0.0 - atan2(-0.0 - x, z)`.
const NEG_ZERO: f32 = -0.0;
/// `[0xB9B664]` = 1.0.
const ONE: f32 = 1.0;
/// `[0xB92874]` = 2.0: an arm within this height of the highest is marked by the link pass (`0x4DE39B`).
const LEVEL_SPAN: f32 = 2.0;
/// `[0xBEB510]` = 0.8 (a double): the insert grows the table when the count before it reaches slots × 0.8.
const LOAD: f64 = 0.8;

/// An `RtRoadIntersection` element (0xC4 bytes) as the build `0x4DE3C0` writes it; `0x4DEC10` rewrites `+0x94..`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RoadArms {
    /// `+0x00 + 12i`: each arm's point (x, y, z); the lookup reads x and z.
    pub points: [[f32; 3]; ROAD_ARMS],
    /// `+0x48`: the arms the build matched (0..6).
    pub count: u32,
    /// `+0x4C + 4i`: the road of the arm (the `RoadIntersection` row's word `n` for the `n`th matched arm); non-zero =
    /// the arm is looked up.
    pub enabled: [u32; ROAD_ARMS],
    /// `+0x64 + 4i` (by match order, not by arm): bit `a` set when the `RoadIntersectionHint` rows let match `i` turn
    /// into match `a`; 1 for a lone arm, and 1 where no match wrote one.
    pub masks: [u32; ROAD_ARMS],
    /// `+0x7C + 4i` (by match order): 1 for an arm within 2.0 of the highest when a link pass ran with its flag clear.
    pub levels: [u32; ROAD_ARMS],
    /// `+0x94 + 4i`: the containing region's `+0x3C`, or `0xFFFFFFFF` when no active region holds the point.
    pub regions: [u32; ROAD_ARMS],
    /// `+0xAC + 4i`: the arm's heading, `-0.0 - atan2(-0.0 - x, z)` of its unit direction in the row; -1.0 for none.
    pub angles: [f32; ROAD_ARMS],
}

impl RoadArms {
    /// The element's 49 words as the container holds them.
    pub fn words(&self) -> [u32; ROAD_ARMS_WORDS] {
        let mut w = [0u32; ROAD_ARMS_WORDS];
        for (i, p) in self.points.iter().enumerate() {
            for (j, v) in p.iter().enumerate() {
                w[3 * i + j] = v.to_bits();
            }
        }
        w[18] = self.count;
        w[19..25].copy_from_slice(&self.enabled);
        w[25..31].copy_from_slice(&self.masks);
        w[31..37].copy_from_slice(&self.levels);
        w[37..43].copy_from_slice(&self.regions);
        for (i, a) in self.angles.iter().enumerate() {
            w[43 + i] = a.to_bits();
        }
        w
    }

    /// The element of 49 words (the inverse of [`RoadArms::words`]).
    pub fn from_words(w: &[u32; ROAD_ARMS_WORDS]) -> RoadArms {
        let f = |i: usize| f32::from_bits(w[i]);
        RoadArms {
            points: std::array::from_fn(|i| [f(3 * i), f(3 * i + 1), f(3 * i + 2)]),
            count: w[18],
            enabled: std::array::from_fn(|i| w[19 + i]),
            masks: std::array::from_fn(|i| w[25 + i]),
            levels: std::array::from_fn(|i| w[31 + i]),
            regions: std::array::from_fn(|i| w[37 + i]),
            angles: std::array::from_fn(|i| f(43 + i)),
        }
    }
}

/// A component container's key map: the `RtRoadIntersection` map `0x17BFE40` (container `0x17BFE28`) and the
/// `RtPopMembership` map `0x17BFA80` (container `0x17BFA68`) share the layout and the code (probe `0x64A090`, insert
/// `0x64A600`, grow `0x64A1D0`, remove `0x64A0D0`): an open-addressed key table whose slot index also places the row
/// (`0x2460CF1`: block `[pages + 4(i >> shift)]` + (i & (page - 1)) × stride).
#[derive(Clone, Debug, PartialEq)]
pub struct ComponentMap<V> {
    /// `[+0x1C]`, `[+0x8]` slots, [`NO_KEY`] when empty.
    pub keys: Vec<u32>,
    /// `[+0x14]`: the probe's multiplier.
    pub multiplier: u32,
    /// The container's flags `[map - 0x10]` (`[0x17BFE30]`, `[0x17BFA70]`): bit 3 = look a key up only in this table.
    pub flags: u32,
    /// The row of each key slot (same length as `keys`).
    pub rows: Vec<V>,
    /// `[+0x4]`: the keys held.
    pub count: usize,
    /// `[+0x18]`: incremented by every insert of a key the table lacks (`0x64A667`).
    pub changes: u32,
    /// `[+0x10]`: the rows per page; a grow adds this many slots. The `RtRoadIntersection` ctor writes 0x100;
    /// `cdbsizes.ini` `[presize]` `RtRoadIntersection 320 64` makes it 0x40 (both captures).
    pub page: usize,
    /// `[+0x28]`: the slots of the first grow of an empty table (`RtRoadIntersection`: ctor 0x100; 0x140 in both
    /// captures).
    pub initial: usize,
    /// `[+0x30]`: the change counter its owners bump: the junction walk after a build that added a key (`[0x17BFE70]`,
    /// `0x4DFA78`); the membership make after an add (`[0x17BFAB0]`, `0x5047D7`) and every removal (`0x5E0580` adds 1
    /// to `[container + 0x48]`).
    pub revision: u32,
}

/// The `RtRoadIntersection` container's map (ctor `0x647040`), rows of [`RoadArms`] (0xC4 bytes).
pub type RoadIntersections = ComponentMap<RoadArms>;

impl<V: Copy + Default> Default for ComponentMap<V> {
    fn default() -> Self {
        ComponentMap::new()
    }
}

impl<V: Copy + Default> ComponentMap<V> {
    /// The `RtRoadIntersection` ctor `0x647040`'s state: no slots, multiplier `0x9E3779B9`, flags `0x18`, pages of
    /// 0x100, a first grow to 0x100 slots.
    pub fn new() -> ComponentMap<V> {
        ComponentMap {
            keys: Vec::new(),
            multiplier: 0x9E37_79B9,
            flags: 0x18,
            rows: Vec::new(),
            count: 0,
            changes: 0,
            page: 0x100,
            initial: 0x100,
            revision: 0,
        }
    }

    /// The slot the probe `0x64A090` stops at: from `(multiplier × key) mod slots` (`imul`, unsigned `div`), the next
    /// slot, wrapping, until the key or an empty slot. `None` for no slots. A full table without the key makes retail
    /// spin forever; the port stops with an error naming `at`.
    fn probe(&self, key: u32, at: &str) -> Result<Option<usize>, String> {
        let n = self.keys.len();
        if n == 0 {
            return Ok(None);
        }
        let mut i = (self.multiplier.wrapping_mul(key) % n as u32) as usize;
        for _ in 0..n {
            let k = self.keys[i];
            if k == key || k == NO_KEY {
                return Ok(Some(i));
            }
            i = if i + 1 < n { i + 1 } else { 0 };
        }
        Err(format!("{at}: the component map is full and lacks key 0x{key:08X}; retail loops forever"))
    }

    /// The probe at `0x2460DC3` (`0x2460E48` is its twin; `0x64A090` with the walk's `cmp [keys + 4 slot], -1`): the
    /// slot of the key, `None` for no slots or an empty stop.
    pub fn find(&self, key: u32) -> Result<Option<usize>, String> {
        Ok(self.probe(key, "0x2460DD9")?.filter(|&s| self.keys[s] == key))
    }

    /// `FUN_0064A600` (`edi` = the map; key, row; ret 8): a held key's row is overwritten (`0x64A645`); else one more
    /// `changes`, the table grows when the count equals `trunc(f32(slots) × 0.8)` (`cvtsi2ss`, `mulsd [0xBEB510]`,
    /// `cvttsd2si`, `0x64A69C`) to slots + `page`, or to `initial` when it has none (`0x64A6AD`), then the key and row
    /// go in the slot the probe finds and the count + 1. `Ok(true)` when the key was added.
    pub fn insert(&mut self, key: u32, row: V) -> Result<bool, String> {
        if let Some(s) = self.probe(key, "0x64A60D")? {
            if self.keys[s] != NO_KEY {
                self.rows[s] = row;
                return Ok(false);
            }
        }
        self.changes = self.changes.wrapping_add(1);
        let n = self.keys.len();
        let limit = (f64::from(n as i32 as f32) * LOAD) as i32;
        if self.count as i64 == i64::from(limit) {
            self.grow(if n != 0 { n + self.page } else { self.initial })?;
        }
        let s = self.probe(key, "0x64A6BD")?.ok_or_else(|| format!("0x64A6BD: no slot for 0x{key:08X} after the grow"))?;
        self.keys[s] = key;
        self.rows[s] = row;
        self.count += 1;
        Ok(true)
    }

    /// `0x64A160` = `[0x2459728]` = `0x2481420`: key and row into the first empty slot from
    /// `(multiplier × key) mod slots`, no key compare, the count untouched.
    fn place(&mut self, key: u32, row: V) -> Result<(), String> {
        let slots = self.keys.len();
        let mut i = (self.multiplier.wrapping_mul(key) % slots as u32) as usize;
        let mut left = slots;
        while self.keys[i] != NO_KEY {
            left -= 1;
            if left == 0 {
                return Err(format!("0x2481441: no empty slot for 0x{key:08X} in {slots}; retail loops forever"));
            }
            i = if i + 1 < slots { i + 1 } else { 0 };
        }
        self.keys[i] = key;
        self.rows[i] = row;
        Ok(())
    }

    /// The grow `0x64A1D0` = `[0x245DC3C]` (`0x2E90000` in both captures): the rows copied out, the key slots set to
    /// `slots` empty ones, then each held key of the old slots, in slot order, placed again with its row
    /// (`0x64A160`). The count and `changes` stay.
    fn grow(&mut self, slots: usize) -> Result<(), String> {
        let keys = std::mem::replace(&mut self.keys, vec![NO_KEY; slots]);
        let rows = std::mem::replace(&mut self.rows, vec![V::default(); slots]);
        for (k, r) in keys.into_iter().zip(rows) {
            if k != NO_KEY {
                self.place(k, r)?;
            }
        }
        Ok(())
    }

    /// The removal its callers make (`0x5E0580`, `0x503202..0x50321B`, `0x503B77..0x503B9E`): with slots, the probe
    /// `0x64A090` and, when it stops at the key, `0x64A0D0` = `[0x2458570]` = `0x621C40` (both captures; `ecx` = map,
    /// `eax` = slot): the slot emptied and the count - 1, then each key of the run after it (from slot + 1, wrapping,
    /// to the next empty slot) emptied and placed again with its row (`0x64A160`). `Ok(true)` when the key was held.
    /// The callers' change counter is theirs ([`ComponentMap::revision`]).
    pub fn remove(&mut self, key: u32) -> Result<bool, String> {
        let Some(s) = self.probe(key, "0x64A090")?.filter(|&s| self.keys[s] == key) else { return Ok(false) };
        let n = self.keys.len();
        self.keys[s] = NO_KEY;
        self.count -= 1;
        let mut j = if s + 1 < n { s + 1 } else { 0 };
        while self.keys[j] != NO_KEY {
            let (k, r) = (self.keys[j], self.rows[j]);
            self.keys[j] = NO_KEY;
            self.place(k, r)?;
            j = if j + 1 < n { j + 1 } else { 0 };
        }
        Ok(true)
    }
}

/// The rows the build reads from containers the population does not own: the `RoadIntersectionHint` rows (`0xDF8490`)
/// and the `RuntimePhysicalLink` children (`0xDF9110`) of a junction, each in the order the iterator `0x649A80` yields
/// them.
pub trait IntersectionLinks {
    /// The hint rows of `key` (7 words each), as `0x649A80` with its byte `+0x14` = 1 yields them: the key's own rows,
    /// then (a key that is positive as an i32, `0x649AF8`) its template's (SceneObject `+0x14`).
    fn hints(&self, key: u32) -> Vec<[u32; 7]>;
    /// The link children of `key`, as `0x649A80` with its byte `+0x14` = 0 yields them through the index `0xDF9144`
    /// (`+0x10` of the element the index names).
    fn links(&self, key: u32) -> Vec<u32>;
}

/// `atan2` as the build calls MSVCR80's `__libm_sse2_atan2` (`0xA74B6C`): y in `xmm0` (`cvtps2pd`), x in `xmm1`
/// (`cvtss2sd`), the answer stored as a float (`cvtsd2ss`). The ambient driver's `0x504A7C` / `0x504D74` call it too.
pub(crate) fn atan2(y: f32, x: f32) -> f32 {
    f64::from(y).atan2(f64::from(x)) as f32
}

/// `0x4DE704..0x4DE7F2`: an arm's unit direction from its row vector and its heading. The squared length
/// `(x² + y²) + z²` (`mulss` / `addss`), its root `0x401740` stored as a float (`fst`); a root equal to 0 on the x87
/// stack (`fucomip`, a NaN goes on) leaves x and z 0, else each is `(1 / root) × v`. The atan2 is skipped (0) when
/// z equals 0 and `-0.0 - x` equals 0 (`ucomiss`; a NaN calls it).
fn heading(v: [f32; 3]) -> f32 {
    let sq = sse::add(sse::add(sse::mul(v[0], v[0]), sse::mul(v[1], v[1])), sse::mul(v[2], v[2]));
    let root = x87::fsqrt(sq);
    let (x, z) = if root == 0.0 {
        (0.0, 0.0)
    } else {
        let inv = sse::div(ONE, x87::st(root));
        (sse::mul(inv, v[0]), sse::mul(inv, v[2]))
    };
    let y = sse::sub(NEG_ZERO, x);
    let a = if z == 0.0 && y == 0.0 { 0.0 } else { atan2(y, z) };
    sse::sub(NEG_ZERO, a)
}

/// `FUN_004DE3C0(out, key)` (ret 8): the `RtRoadIntersection` element of a junction. `None` (false, `0x4DE3E6`) when
/// the key has no `RoadIntersection` row ([`component_row`]: its own, else its template's).
///
/// - The key's transform (`0x665AF0`; its answer is not tested, so a key with none reads the stack: the port stops,
///   `0x4DE3FB`; no `Road` row names such a junction in either capture, gate P11).
/// - A 6×6 table of 1s; each hint row ([`IntersectionLinks::hints`]) with word 2 = 0 sets row `word 1`'s columns 0..3
///   to (words 3..6 ≠ 0) (`0x4DE5A3..0x4DE5E1`). Word 1 is not checked: outside 0..5 retail writes past the table
///   into its frame; the port stops (`0x4DE5BD`).
/// - The element: every arm's point the key's position, road 0, mask 1, level 0, region `0xFFFFFFFF`, angle -1.0.
/// - For each row arm `i` (0..5) whose name (word 25 + i) is non-zero and one of [`ARM_NAMES`] (`i` itself first,
///   then the first match): that slot `j` takes road = row word `n` (`n` = the arms matched so far), its heading
///   (`0x4DE704..0x4DE7F2` of row words 7 + 3i..), its point = `D3DXVec3TransformNormal(v, rotation)` + position (`addss`,
///   rotation `D3DXMatrixRotationQuaternion(D3DXQuaternionNormalize(q))`) and region `0xFFFFFFFF`.
/// - Masks: one match: mask 0 = 1 (`0x4DE902`); two or more: mask `c` = the bits `1 << a` of every other match `a`
///   with table row `c` column `a` set; none: the 1s stay. `+0x48` = the matches.
/// - For each link child ([`IntersectionLinks::links`]): [`link_levels`] with the flag set when the child has no
///   `Health` row (own, else its template's; `0x17BBF58`, flags 0) or its first float is above 0.0 (`comiss; jbe`).
/// - Then [`arm_regions`] (`0x4DEC10`). True.
pub fn build_intersection(
    src: &dyn RoadSource,
    links: &dyn IntersectionLinks,
    pool: &RegionPool,
    lines: &dyn LineRegions,
    key: u32,
) -> Result<Option<RoadArms>, String> {
    let Some(row) = component_row(src, RoadContainer::RoadIntersection, key) else { return Ok(None) };
    let (pos, q) = src
        .transform(key)
        .ok_or_else(|| format!("0x4DE3FB: junction 0x{key:08X} has no transform (0x665AF0 false); retail reads its stack"))?;
    let mut table = [[1u32; ROAD_ARMS]; ROAD_ARMS];
    for h in links.hints(key) {
        if h[2] != 0 {
            continue;
        }
        let r = h[1] as i32;
        let line = usize::try_from(r).ok().and_then(|r| table.get_mut(r)).ok_or_else(|| {
            format!("0x4DE5BD: hint row of 0x{key:08X} names arm {r}; retail writes past its 6x6 table into its frame")
        })?;
        for (cell, &w) in line.iter_mut().zip(&h[3..7]) {
            *cell = u32::from(w != 0);
        }
    }
    let mut el = RoadArms {
        points: [pos; ROAD_ARMS],
        count: 0,
        enabled: [0; ROAD_ARMS],
        masks: [1; ROAD_ARMS],
        levels: [0; ROAD_ARMS],
        regions: [NO_KEY; ROAD_ARMS],
        angles: [NO_ANGLE; ROAD_ARMS],
    };
    let rot = rotation(q);
    let mut matched = 0usize;
    for i in 0..ROAD_ARMS {
        let name = row[25 + i];
        if name == 0 {
            continue;
        }
        let j = if ARM_NAMES[i] == name {
            i
        } else {
            match ARM_NAMES.iter().position(|&n| n == name) {
                Some(j) => j,
                None => continue,
            }
        };
        let f = |w: usize| f32::from_bits(row[w]);
        let v = [f(7 + 3 * i), f(8 + 3 * i), f(9 + 3 * i)];
        el.enabled[j] = row[matched];
        el.angles[j] = heading(v);
        let r = d3dx::vec3_transform_normal(v, &rot);
        el.points[j] = [sse::add(r[0], pos[0]), sse::add(r[1], pos[1]), sse::add(r[2], pos[2])];
        el.regions[j] = NO_KEY;
        matched += 1;
    }
    if matched == 1 {
        el.masks[0] = 1;
    } else if matched > 1 {
        for (c, (mask, line)) in el.masks.iter_mut().zip(&table).take(matched).enumerate() {
            *mask = (0..matched).filter(|&a| a != c && line[a] != 0).fold(0, |m, a| m | 1 << a);
        }
    }
    el.count = matched as u32;
    for child in links.links(key) {
        let flag = match component_row(src, RoadContainer::Health, child) {
            None => true,
            Some(h) => above(f32::from_bits(h[0]), 0.0),
        };
        link_levels(src, &mut el, key, flag)?;
    }
    arm_regions(pool, lines, &mut el)?;
    Ok(Some(el))
}

/// `FUN_004DE270` (`eax` = the link child; element, junction, flag byte; ret 0xC). Flag set: levels `0..count` = 0.
/// Flag clear: for each match `i` (`0..count`) whose row name (word 25 + i) is non-zero, the height of its row vector
/// through the junction's transform (`0x824D90`: position + the rotated vector, kept through `fld` / `fstp`); the
/// highest starts at match 0's height (0.0 when its name is 0) and rises past a greater one (`comiss; jbe`); then
/// level `i` = 1 for each match within 2.0 of it (`|h - max|` by `andps`; `comiss; jb`: a NaN is not marked).
///
/// The heights are kept by match index while the names are read by row index, so a row whose names leave a gap
/// (a zero name before a non-zero one: 47 `RoadIntersection` rows in each capture) leaves a height that is
/// read but never written: retail reads its stack (`[esp + 0x2C + 12i]`); the port reads 0.0 there (retail-defect
/// catalog).
pub fn link_levels(src: &dyn RoadSource, el: &mut RoadArms, key: u32, flag: bool) -> Result<(), String> {
    let n = el.count as usize;
    if n > ROAD_ARMS {
        return Err(format!("0x4DE2B0: element of 0x{key:08X} counts {n} arms"));
    }
    if flag {
        el.levels[..n].fill(0);
        return Ok(());
    }
    let (pos, q) = src
        .transform(key)
        .ok_or_else(|| format!("0x4DE2D0: junction 0x{key:08X} has no transform (0x665AF0 false); retail reads its stack"))?;
    let row = component_row(src, RoadContainer::RoadIntersection, key)
        .ok_or_else(|| format!("0x4DE2F9: junction 0x{key:08X} has no RoadIntersection row; retail reads address 0x64"))?;
    let rot = rotation(q);
    // The uninitialised stack slots of rows with gaps: 0.0 (see the doc comment).
    let mut heights = [0.0f32; ROAD_ARMS];
    let mut top = 0.0f32;
    for i in 0..n {
        if row[25 + i] == 0 {
            continue;
        }
        let f = |w: usize| f32::from_bits(row[w]);
        let p = transform_point(pos, &rot, [f(7 + 3 * i), f(8 + 3 * i), f(9 + 3 * i)]);
        heights[i] = x87_copy(p[1]);
        if i == 0 || above(heights[i], top) {
            top = heights[i];
        }
    }
    for (level, &h) in el.levels.iter_mut().zip(&heights).take(n) {
        let d = f32::from_bits(sse::sub(h, top).to_bits() & 0x7FFF_FFFF);
        if d <= LEVEL_SPAN {
            *level = 1;
        }
    }
    Ok(())
}

/// `FUN_004DEC10` (`eax` = the element): each enabled arm's [`RoadArms::regions`] word becomes the `+0x3C` of the
/// region [`RegionPool::region_at`] picks for its point, or `0xFFFFFFFF` when none.
pub fn arm_regions(pool: &RegionPool, lines: &dyn LineRegions, arms: &mut RoadArms) -> Result<(), String> {
    for i in 0..ROAD_ARMS {
        if arms.enabled[i] == 0 {
            continue;
        }
        let [x, _, z] = arms.points[i];
        arms.regions[i] = match pool.region_at(x, z, lines) {
            None => NO_KEY,
            Some(s) => pool.slots[s].mask.ok_or_else(|| {
                format!("0x4DEC62: region slot {s} (owner 0x{:08X}) +0x3C needs the faction hash 0x4DEE00 (unported)", pool.slots[s].owner)
            })?,
        };
    }
    Ok(())
}

/// The region pass's tail `0x2460C77`, after the list pass, with its changed flag `[esp+0x17]`.
///
/// Changed: the queue `0xED2368` (count `[0xED2360]`, cleared through the SecuROM-rotated pointer at `0x2460CA8`:
/// `ror([0x245A60C], [0x5D9C21] & 31)` = `0xED2360`) takes every occupied key in slot order; once it holds
/// [`ROAD_QUEUE`] the rest are updated at once ([`arm_regions`] on the slot's element, `0x2460CF1`). Then, changed or
/// not, the drain (`0x2460D91`): pop the last key, look it up ([`RoadIntersections::find`]) and update a found one, until
/// the queue is empty or [`ROAD_DRAIN`] were found (a missing key costs nothing, `0x2460F83`).
///
/// Returns the slots updated, in order. With bit 3 of the flags clear the exe looks a missing key up again through
/// `0x6654B0` (`0x2460EBF`); the ctor `0x64707E` is the container's only static writer of the flags (0x18, bit set) and
/// both captures hold 0x18, so that branch is an error here.
pub fn road_region_tail(
    changed: bool,
    queue: &mut Vec<u32>,
    roads: &mut RoadIntersections,
    pool: &RegionPool,
    lines: &dyn LineRegions,
) -> Result<Vec<usize>, String> {
    if roads.rows.len() != roads.keys.len() {
        return Err(format!("RtRoadIntersection: {} elements for {} key slots", roads.rows.len(), roads.keys.len()));
    }
    let mut done = Vec::new();
    if changed {
        queue.clear();
        for s in 0..roads.keys.len() {
            let k = roads.keys[s];
            if k == NO_KEY {
                continue;
            }
            if queue.len() < ROAD_QUEUE {
                queue.push(k);
            } else {
                arm_regions(pool, lines, &mut roads.rows[s])?;
                done.push(s);
            }
        }
    }
    let mut budget = ROAD_DRAIN;
    while budget > 0 {
        let Some(k) = queue.pop() else { break };
        let found = roads.find(k)?;
        if found.is_none() && roads.flags >> 3 & 1 == 0 {
            return Err(format!(
                "0x2460EBF: RtRoadIntersection flags 0x{:X} (bit 3 clear) send missing key 0x{k:08X} through 0x6654B0 (unported)",
                roads.flags
            ));
        }
        if let Some(s) = found {
            arm_regions(pool, lines, &mut roads.rows[s])?;
            done.push(s);
            budget -= 1;
        }
    }
    Ok(done)
}

/// Each function of this file against the exe's own bytes (`tests/fn_vectors/<va>.yaml`, run by `mercs2_probe fn-vectors`
/// on the PC v1.0 image into `<va>.vec`). The private items are reached from here; the public ones are in
/// `tests/fnv_w1_48_population.rs`.
#[cfg(test)]
mod fn_vectors {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    /// `FUN_004D6790`: `any_inside` on every row of `004d6790.vec`. The slot is the `this` block (72 bytes): the port holds
    /// its pad (+0x00..+0x10) and state (+0x34); the exe writes only the state and returns al. The exe's eax is not compared
    /// whole: its high bytes are the loop's player counter, and the function's answer is al (1 found, 0 not). The rest of the
    /// slot must come out as it went in. The players are the global `[0x1175D80]` and the look-ahead the global at
    /// `0x179650C` (9 floats); a NaN look-ahead fails the test, as COMISS does.
    #[test]
    fn fn_004d6790_any_inside() {
        let v = load(include_str!("../tests/fn_vectors/004d6790.vec"), "0x004d6790");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row of the exe run returned");
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            let slot = &c.inputs[0];
            let mut r = Region {
                pad: [float(slot, 0), float(slot, 4), float(slot, 8), float(slot, 12)],
                state: word(slot, 0x34),
                ..Region::default()
            };
            let players = word(&c.inputs[1], 0) as i32;
            assert!(players >= 0, "case {}: the count is 0..3 in the spec", c.index);
            let look = &c.inputs[2];
            let inp = RegionInputs {
                players,
                use_look_ahead: [0; MAX_PLAYERS],
                look_ahead: std::array::from_fn(|p| [float(look, 12 * p), float(look, 12 * p + 4), float(look, 12 * p + 8)]),
                eye: [[0.0; 3]; MAX_PLAYERS],
            };
            let found = any_inside(&mut r, &inp, players as usize);
            assert_eq!(u32::from(found), c.output_u32(0) & 0xFF, "case {}: al", c.index);
            assert_eq!(r.state, word(&c.outputs[1], 0x34), "case {}: the state", c.index);
            assert_eq!(&c.outputs[1][..0x34], &slot[..0x34], "case {}: the pad is not written", c.index);
            assert_eq!(&c.outputs[1][0x38..], &slot[0x38..], "case {}: the rest of the slot is not written", c.index);
        }
    }
}
