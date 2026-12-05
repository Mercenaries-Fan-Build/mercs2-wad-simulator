//! The population regions: the pool of 128 region slots a `PopulationDensity` component fills when its entity goes
//! live, the per-frame list pass that moves them between the pending and active lists, and the region select
//! `FUN_004D60E0` that writes each player's desired people / vehicles (`[0xED55C8 + 4p]` / `[0xED55B0 + 4p]`, read by
//! [`crate::density_update`]). Ported from the PC v1.0 bytes, gated by gate P2 (`tests/region_select_gate.rs`).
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

use mercs2_formats::lineregion::LineShape;

use crate::components::{PopulationDensity, TrafficControl};
use crate::density::MAX_PLAYERS;

/// Region slots, and the capacity of each of the three lists (`[0xDD0058]`, `[0xDCFE48]`, `[0xDD0268]` = 0x80; the
/// lists are 0x200-byte arrays).
pub const REGION_POOL: usize = 128;
/// The desired people and vehicles of a player no active region holds (`0x4D62CD` / `0x4D62E2`).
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
    /// `+0x24` / `+0x28`: the record's desired people / vehicles.
    pub people: i32,
    pub vehicles: i32,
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
            people: w[9] as i32,
            vehicles: w[10] as i32,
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
            Some(self.people as u32),
            Some(self.vehicles as u32),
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
    /// `desired_people[p]` / `desired_vehicles[p]` for each player. More than three players is an error (the exe's
    /// per-player stack arrays are three wide).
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
            let (dp, dv) = match self.region_at(x, z, lines) {
                Some(s) => (self.slots[s].people, self.slots[s].vehicles),
                None => (DEFAULT_DESIRED, DEFAULT_DESIRED),
            };
            desired_people[p] = dp;
            desired_vehicles[p] = dv;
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
    r.people = rec.people;
    r.vehicles = rec.vehicles;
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

/// The part of an `RtRoadIntersection` element (0xC4 bytes) that `0x4DEC10` reads and writes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RoadArms {
    /// `+0x00 + 12i`: each arm's point (x, y, z); the lookup reads x and z.
    pub points: [[f32; 3]; ROAD_ARMS],
    /// `+0x4C + 4i`: non-zero = the arm is looked up.
    pub enabled: [u32; ROAD_ARMS],
    /// `+0x94 + 4i`: the containing region's `+0x3C`, or `0xFFFFFFFF` when no active region holds the point.
    pub regions: [u32; ROAD_ARMS],
}

/// The `RtRoadIntersection` container `0x17BFE28` (ctor `0x647040`) as the tail reads it: an open-addressed key table
/// whose slot index also places the element (`0x2460CF1`: block `[0x17BFE60 + 4(i >> 6)]` + (i & 0x3F) × 0xC4).
#[derive(Clone, Debug, PartialEq)]
pub struct RoadIntersections {
    /// `[0x17BFE5C]`, `[0x17BFE48]` slots, [`NO_KEY`] when empty.
    pub keys: Vec<u32>,
    /// `[0x17BFE54]`: the probe's multiplier.
    pub multiplier: u32,
    /// `[0x17BFE30]`: bit 3 = look a key up only in this table.
    pub flags: u32,
    /// The element of each key slot (same length as `keys`).
    pub arms: Vec<RoadArms>,
}

impl Default for RoadIntersections {
    fn default() -> Self {
        RoadIntersections::new()
    }
}

impl RoadIntersections {
    /// The ctor `0x647040`'s state: no slots, multiplier `0x9E3779B9`, flags `0x18`.
    pub fn new() -> RoadIntersections {
        RoadIntersections { keys: Vec::new(), multiplier: 0x9E37_79B9, flags: 0x18, arms: Vec::new() }
    }

    /// The probe at `0x2460DC3` (`0x2460E48` is its twin): slot `(multiplier × key) mod slots` (`imul`, unsigned
    /// `div`), then the next slot, wrapping, until the key or an empty slot. `None` for no slots or an empty stop.
    /// A full table without the key makes retail spin forever; the port stops with an error.
    pub fn find(&self, key: u32) -> Result<Option<usize>, String> {
        let n = self.keys.len();
        if n == 0 {
            return Ok(None);
        }
        let mut i = (self.multiplier.wrapping_mul(key) % n as u32) as usize;
        for _ in 0..n {
            let k = self.keys[i];
            if k == key {
                return Ok(Some(i));
            }
            if k == NO_KEY {
                return Ok(None);
            }
            i = if i + 1 < n { i + 1 } else { 0 };
        }
        Err(format!("0x2460DD9: the RtRoadIntersection table is full and lacks key 0x{key:08X}; retail loops forever"))
    }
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
    if roads.arms.len() != roads.keys.len() {
        return Err(format!("RtRoadIntersection: {} elements for {} key slots", roads.arms.len(), roads.keys.len()));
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
                arm_regions(pool, lines, &mut roads.arms[s])?;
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
            arm_regions(pool, lines, &mut roads.arms[s])?;
            done.push(s);
            budget -= 1;
        }
    }
    Ok(done)
}
