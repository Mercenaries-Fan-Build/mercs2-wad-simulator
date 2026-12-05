//! Rounds in flight: the RuntimeProjectile schedule `FUN_005329E0` (called at the head of the weapon
//! tick `FUN_0051CFF0`, `0x0051D037`), its step `FUN_005310C0`, the integrator `FUN_0052F450`, the
//! bounds test `FUN_00530340` and the container `0x017BED48` the schedule walks; then the explosion
//! pass.
//!
//! A step submits its swept segment as a world-ray request (`FUN_00409560`, mask `0x223F6FDA`); the
//! exe casts the frame's requests after the weapon tick (flush `0x00408AD0` at `0x004C9BCC`) and the
//! round reads the result on its next check frame (`FUN_00530FA0` → `FUN_005305E0`).
//! Notes: `docs/reverse_engineer/weapons_damage/evidence/notes_projectile.md` §1 and
//! `weapons_damage/frame_order_4c9740.md` in the notes repository.

use glam::Vec3;
use hecs::{Entity, World};

use mercs2_core::event::EventBus;
use mercs2_core::hibernation::{any_viewer_within, Viewer, MAX_VIEWERS};
use mercs2_core::{PhysicsQuery, RuntimePhysicalLinks, WorldRay, WorldRayHit, WorldRayQuery};

use crate::components::{
    RuntimeExplosion, RuntimeOwnerGuid, RuntimeProjectile, WeaponFrame, PF_DYING, PF_EVERY_FRAME, PF_FLIGHT_NOISE,
    PF_HALF_RATE, PF_LAUNCHED, PF_OUT, PF_PARITY, PF_REGISTERED, PF_SKIP, PF_TRACER, PF_WATER,
};
use crate::impact::Impact;

/// `[0x00DFDCCC]`: the longest sub-step of [`integrate`], `0x3DA3D70A`.
const SUB_STEP: f32 = f32::from_bits(0x3DA3_D70A);
/// `[0x00DFCB9C]`: the up axis of the gravity branch's look-at.
const UP: [f32; 3] = [0.0, 1.0, 0.0];
/// `[0x00B92874]`.
const TWO: f32 = 2.0;
/// `[0x00B9B664]`.
const ONE: f32 = 1.0;

/// `[0x00BB903C]` = `0x45800000`: the world's half extent. `0x00516607` loads it into all three inputs
/// of `FUN_005168B0`, which writes the world box `0x0179C7BC`–`0x0179C7D0` as ±that value rounded up to
/// a multiple of 256 (4096 already is).
pub const WORLD_EXTENT: f32 = f32::from_bits(0x4580_0000);
/// The world box minimum, `0x0179C7BC`.
pub const BOX_MIN: [f32; 3] = [-WORLD_EXTENT; 3];
/// The world box maximum, `0x0179C7C8`.
pub const BOX_MAX: [f32; 3] = [WORLD_EXTENT; 3];

/// The layer mask a round's ray passes (`0x00531320`).
pub const BULLET_MASK: u32 = 0x223F_6FDA;
/// The mask when `[[0x01176018]+0xCD]` is set (`0x00531327`): layer 20 dropped.
pub const BULLET_MASK_CD: u32 = 0x222F_6FDA;

/// What [`integrate`] reads from the world: the Havok world's gravity (`[[[0x0117504C]+0x23C]+0x10]`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlightWorld {
    pub gravity: [f32; 3],
}

/// What [`integrate`] hands back: the distance flown (the sum of speed·h over the sub-steps, `xmm0`) and
/// whether a sub-step left the world box (the caller's `rec+0x9C |= 2`, `0x0052FB60`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Flown {
    pub distance: f32,
    pub out_of_world: bool,
}

/// The forward axis of a quaternion as the exe writes it: `s = 2 / (((x² + y²) + z²) + w²)`,
/// `(y·(w·s) + x·(z·s), y·(z·s) − x·(w·s), (w·(w·s) + z·(z·s)) − 1)`.
fn forward(q: [f32; 4]) -> [f32; 3] {
    let [qx, qy, qz, qw] = q;
    let s = TWO / (((qx * qx + qy * qy) + qz * qz) + qw * qw);
    let (zs, ws) = (qz * s, qw * s);
    [qy * ws + qx * zs, qy * zs - qx * ws, (qw * ws + qz * zs) - ONE]
}

/// The world-box test of `FUN_0052F450` and `FUN_00530340`: `max >= p` then `p >= min` on each axis
/// (`comiss`, so a NaN is outside).
fn inside_box(p: [f32; 3]) -> bool {
    (0..3).all(|i| BOX_MAX[i] >= p[i]) && (0..3).all(|i| p[i] >= BOX_MIN[i])
}

/// `FUN_0052F450(rec, dt, pose)`: the projectile pose moved through `dt` in sub-steps `h = min(remaining,
/// 0.08)`, each adding `speed·h` to the distance flown.
///
/// - GravityScale 0 (`ucomiss`, so a NaN takes the other branch): the position moves along the
///   quaternion's [`forward`] axis, `p += fwd·(speed·h)` (`0x0052F7CF`–`0x0052F896`).
/// - Otherwise the velocity `v = (gravity·GravityScale)·h + fwd·speed` bends the heading: the target
///   `p + v·h` and the frame [`mercs2_core::d3dx::look_at`]`(v, up, target)` give the new position and,
///   through `FUN_008231D0`, the new quaternion; the frame counter goes `max(c, 1) + 1`
///   (`0x0052F89B`–`0x0052FAB4`).
/// - A sub-step ending outside the world box returns at once without writing the pose; otherwise the
///   pose takes the position and quaternion and its counter becomes `max(counter, c) + 1`, where `c`
///   starts at `max(counter, 1) + 1` (`0x0052FAB7`–`0x0052FB51`).
///
/// A record with FlightNoise (flag `0x20`) takes `0x0052F553`–`0x0052F791`, which is not ported: an
/// error at its first sub-step. A `dt` that is not above 0 flies nothing.
pub fn integrate(gravity_scale: f32, speed: f32, flight_noise: bool, dt: f32, pose: &mut WeaponFrame, world: &FlightWorld) -> Result<Flown, String> {
    let mut p = pose.pos;
    let mut q = pose.quat;
    let mut c = pose.stamp.max(1).wrapping_add(1);
    let mut flown = 0.0f32;
    let mut remaining = dt;
    if !(remaining > 0.0) {
        return Ok(Flown { distance: flown, out_of_world: false });
    }
    loop {
        let h = if SUB_STEP > remaining { remaining } else { SUB_STEP };
        let step = speed * h;
        flown = step + flown;
        if flight_noise {
            return Err("FUN_0052F450 0x0052F553-0x0052F791: the FlightNoise orientation is not ported".to_string());
        }
        let fwd = forward(q);
        let next = if gravity_scale == 0.0 {
            [fwd[0] * step + p[0], fwd[1] * step + p[1], fwd[2] * step + p[2]]
        } else {
            let v = [0, 1, 2].map(|i| (world.gravity[i] * gravity_scale) * h + fwd[i] * speed);
            let target = [v[0] * h + p[0], v[1] * h + p[1], v[2] * h + p[2]];
            let m = mercs2_core::d3dx::look_at(v, UP, target);
            q = mercs2_core::d3dx::matrix_to_quaternion(&m);
            c = c.max(1).wrapping_add(1);
            [m[12], m[13], m[14]]
        };
        if !inside_box(next) {
            return Ok(Flown { distance: flown, out_of_world: true });
        }
        p = next;
        pose.pos = p;
        pose.quat = q;
        pose.stamp = pose.stamp.max(c).wrapping_add(1);
        remaining = remaining - h;
        if !(remaining > 0.0) {
            return Ok(Flown { distance: flown, out_of_world: false });
        }
    }
}

/// `FUN_00530340` (`esi` = the record): whether the round is still in play. The record's own pose (the
/// second pose of `FUN_005300E0`, the record's even with a tracer) must be inside the world box, and,
/// when its HibernationControl distance `+0x88` is above 0 (`comiss; jbe`, so a NaN skips it), some
/// active viewer must be within that distance (`FUN_00517150`,
/// [`mercs2_core::hibernation::any_viewer_within`]). Flag `0x2` becomes "not in play"
/// (`0x005303DF`–`0x005303F1`); the result is "in play".
pub fn bounds(rec: &mut RuntimeProjectile, viewers: &[Option<Viewer>; MAX_VIEWERS]) -> bool {
    let p = rec.pose.pos;
    let mut inside = inside_box(p);
    if inside && rec.hibernation > 0.0 {
        inside = any_viewer_within(viewers, p, rec.hibernation);
    }
    rec.flags = (rec.flags & !PF_OUT) | if inside { 0 } else { PF_OUT };
    inside
}

/// One world-ray request as `FUN_00409560` builds it: `+0x00` from, `+0x0C` to, `+0x18` layer mask,
/// `+0x1C` the guid to ignore, `+0x29` the ignore flag (1 = the guid is expanded to the shooter's linked
/// set, 0 = that guid alone), and the job tag `FUN_00409640` stores at slot `+0x7C`. `FUN_00409560`
/// writes 0 to the second guid `+0x20`, its flag `+0x2A` and the any-hit byte `+0x28`, so those are not
/// carried.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayRequest {
    pub from: [f32; 3],
    pub to: [f32; 3],
    pub mask: u32,
    pub ignore: u32,
    pub ignore_flag: u8,
    pub tag: u32,
}

/// The world-ray job queue of the job system `[0x01175034]`: the requests submitted this generation and
/// the last flushed one's slots, each its request and its result. A handle is `(generation << 16) |
/// (slot + 1)` (`FUN_00409640`, generation word `[sys+0x5C860]`); the slot is the request's index in
/// submission order (INFERRED: the slot allocator `thunk_FUN_0291A000` is not read).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RayJobs {
    generation: u16,
    requests: Vec<RayRequest>,
    flushed: Vec<RayRequest>,
    results: Vec<Option<WorldRayHit>>,
}

impl RayJobs {
    /// Queue `request` (`FUN_00409640`) and return its handle.
    pub fn submit(&mut self, request: RayRequest) -> u32 {
        self.requests.push(request);
        (u32::from(self.generation) << 16) | self.requests.len() as u32
    }

    /// This generation's requests, in submission order.
    pub fn requests(&self) -> &[RayRequest] {
        &self.requests
    }

    /// The generation requests are submitted under now.
    pub fn generation(&self) -> u16 {
        self.generation
    }

    /// The last flushed generation's results, by slot: the hit, or `None` for a ray that hit nothing.
    pub fn results(&self) -> &[Option<WorldRayHit>] {
        &self.results
    }

    /// The flush `0x00408AD0` (at `0x004C9BCC`, after the weapon tick) and the worker `0x004093E0` it runs
    /// for each request, in slot order: the request's ignore list ([`ignore_list`]), then the game's world
    /// ray `0x004157C0` from `+0x00` to `+0x0C` with the mask `+0x18` and the any-hit byte `+0x28`, which
    /// `FUN_00409560` writes 0. The results replace the last generation's, the requests are emptied and the
    /// generation advances. The builder shares one list between equal consecutive requests (`0x0040B210`:
    /// `+0x1C`, `+0x20`, `+0x29`, `+0x2A` equal), which gives every request the list it would build itself.
    pub fn flush(&mut self, rays: &dyn WorldRayQuery, links: &RuntimePhysicalLinks) -> Result<(), String> {
        let mut results = Vec::with_capacity(self.requests.len());
        for (slot, r) in self.requests.iter().enumerate() {
            let ignore = ignore_list(r, links)?;
            let ray = WorldRay { from: Vec3::from(r.from), to: Vec3::from(r.to), layer_mask: r.mask, ignore: &ignore, any_hit: false };
            results.push(rays.cast_ray(&ray).map_err(|e| format!("0x004093E0: ray slot {slot} of generation {}: {e}", self.generation))?);
        }
        self.results = results;
        self.flushed = std::mem::take(&mut self.requests);
        self.generation = self.generation.wrapping_add(1);
        Ok(())
    }

    /// `FUN_005305E0` `0x00530643`–`0x0053072A`: the slot `handle` names, or `None` when its generation
    /// plus one (`and 0x8000FFFF`, so the u16 sum) is not the generation word. The closed byte
    /// `[sys+0x5C89C]` the same lines test is 0 while the weapon tick runs: the flush `0x004C9BCC` sets it
    /// after the tick and the frame's rays complete before the next one (INFERRED: its clear is not read).
    /// The slot copy `FUN_004097B0` / `FUN_004096C0` moves the floats through x87 `fld`/`fstp`, which
    /// leaves every non-NaN value as it is; the port reads the slot in place. A handle naming a slot the
    /// generation did not fill would read that slot's stale bytes: an error.
    pub fn slot(&self, handle: u32) -> Result<Option<(&RayRequest, Option<&WorldRayHit>)>, String> {
        if ((handle >> 16) as u16).wrapping_add(1) != self.generation {
            return Ok(None);
        }
        let slot = (handle & 0xFFFF) as usize;
        match (slot.checked_sub(1).and_then(|s| self.flushed.get(s)), slot.checked_sub(1).and_then(|s| self.results.get(s))) {
            (Some(r), Some(hit)) => Ok(Some((r, hit.as_ref()))),
            _ => Err(format!("0x0053071D: handle 0x{handle:08X} names a slot generation {} did not fill", self.generation.wrapping_sub(1))),
        }
    }
}

/// A request's ignore list as the builder `0x0040AA80` (pc-v11 `0x024E6480`) fills it: empty, then the guid
/// `+0x1C` when it is not 0, alone when the flag `+0x29` is 0. With the flag set the guid is expanded by
/// `0x0062E540` (PS3 `FUN_001BC448` → `FUN_001BC298`): itself, then each object attached under it in
/// RuntimePhysicalLink `0x00DF9110` (in its walk order, [`RuntimePhysicalLinks::attached_under`]) that has a
/// PhysicsActor `0x017BF888` row, at most 64. An object with nothing attached under it is the list alone.
/// The port has no PhysicsActor container (a game link is not the same set: G17 finds 400 low-res terrain
/// objects, vtable `0x00BA99B8`, with a row and no link in the new-game capture), so an attached object is
/// an error.
fn ignore_list(r: &RayRequest, links: &RuntimePhysicalLinks) -> Result<Vec<u32>, String> {
    if r.ignore == 0 {
        return Ok(Vec::new());
    }
    if r.ignore_flag == 0 {
        return Ok(vec![r.ignore]);
    }
    match links.attached_under(r.ignore).first() {
        None => Ok(vec![r.ignore]),
        Some(child) => Err(format!(
            "0x0062E540: 0x{child:08X} is attached under 0x{:08X} in RuntimePhysicalLink 0x00DF9110; whether it has a PhysicsActor 0x017BF888 row (FUN_0010B408) is not known to the port",
            r.ignore
        )),
    }
}

/// `0x017BED48` record slots hold a guid or this.
const EMPTY: u32 = u32::MAX;
/// `[desc+0x2C]` = `0x9E3779B9`: the slot hash multiplier (`FUN_0064A090`).
const SLOT_HASH: u32 = 0x9E37_79B9;
/// `[desc+0x40]`: the container's first capacity.
const FIRST_CAPACITY: u32 = 512;
/// `[desc+0x28]` = 128: the capacity a grow adds (INFERRED: the PC grow `0x0064A1D0` is VM; the PS3
/// twin `FUN_0031F428` adds the field in the same place).
const GROW_BY: u32 = 128;
/// `[0x00BEB510]` = 0.8 (double): an insert grows the table when the count reaches `(int)(cap · 0.8)`.
const LOAD: f64 = 0.8;

/// The RuntimeProjectile container `0x017BED48`: an open-addressing table of guids. A guid's home slot
/// is `(0x9E3779B9 · guid) mod capacity`, probed forward one slot at a time with wrap to the guid or an
/// empty slot (`FUN_0064A090`); the schedule walks the slots in ascending order. The records stay on
/// their entities; the table orders the walk and maps guid → entity.
///
/// Insert (`FUN_0064A600`): a guid already in the table keeps its slot; otherwise, when the count equals
/// `(int)(capacity · 0.8)`, the table grows by 128 first. Remove and grow are VM on PC; their rules are
/// the PS3 twins' (`FUN_0031FDF8`: empty the slot, then take out and re-insert each following entry up
/// to the first empty slot, in chain order; `FUN_0031F428`: re-insert the old slots in ascending order).
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectileTable {
    slots: Vec<u32>,
    entities: Vec<Option<Entity>>,
    count: u32,
}

impl Default for ProjectileTable {
    fn default() -> Self {
        ProjectileTable { slots: vec![EMPTY; FIRST_CAPACITY as usize], entities: vec![None; FIRST_CAPACITY as usize], count: 0 }
    }
}

impl ProjectileTable {
    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    pub fn len(&self) -> usize {
        self.count as usize
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// `FUN_0064A090`: the slot holding `guid`, or the empty slot its probe stops at.
    fn probe(&self, guid: u32) -> usize {
        let cap = self.slots.len();
        let mut s = (SLOT_HASH.wrapping_mul(guid) % cap as u32) as usize;
        while self.slots[s] != guid && self.slots[s] != EMPTY {
            s = if s + 1 == cap { 0 } else { s + 1 };
        }
        s
    }

    /// `FUN_0064A600`: put `guid` → `entity` in the table.
    pub fn insert(&mut self, guid: u32, entity: Entity) {
        let mut s = self.probe(guid);
        if self.slots[s] != guid {
            if self.count as i64 == (self.slots.len() as f64 * LOAD) as i64 {
                self.grow(self.slots.len() + GROW_BY as usize);
                s = self.probe(guid);
            }
            self.slots[s] = guid;
            self.count += 1;
        }
        self.entities[s] = Some(entity);
    }

    /// The table's remove (PS3 `FUN_0031FDF8`): a guid not in the table is left alone.
    pub fn remove(&mut self, guid: u32) {
        let cap = self.slots.len();
        let s = self.probe(guid);
        if self.slots[s] != guid {
            return;
        }
        self.slots[s] = EMPTY;
        self.entities[s] = None;
        self.count -= 1;
        let mut i = if s + 1 == cap { 0 } else { s + 1 };
        while self.slots[i] != EMPTY {
            let (g, e) = (self.slots[i], self.entities[i]);
            self.slots[i] = EMPTY;
            self.entities[i] = None;
            let j = self.probe(g);
            self.slots[j] = g;
            self.entities[j] = e;
            i = if i + 1 == cap { 0 } else { i + 1 };
        }
    }

    /// The table's grow (PS3 `FUN_0031F428`): the old slots re-inserted in ascending order.
    fn grow(&mut self, cap: usize) {
        let old = std::mem::replace(&mut self.slots, vec![EMPTY; cap]);
        let old_e = std::mem::replace(&mut self.entities, vec![None; cap]);
        for (g, e) in old.into_iter().zip(old_e) {
            if g != EMPTY {
                let j = self.probe(g);
                self.slots[j] = g;
                self.entities[j] = e;
            }
        }
    }

    /// The first occupied slot at or after `from` (`FUN_00407610` and the walk's advance
    /// `0x00532B98`–`0x00532BCD`).
    fn next_from(&self, from: usize) -> Option<usize> {
        (from..self.slots.len()).find(|&s| self.slots[s] != EMPTY)
    }

    /// Slot `s`'s guid and entity, if occupied.
    pub fn slot(&self, s: usize) -> Option<(u32, Entity)> {
        match (self.slots.get(s), self.entities.get(s)) {
            (Some(&g), Some(&Some(e))) if g != EMPTY => Some((g, e)),
            _ => None,
        }
    }
}

/// The four callees of the schedule, so a gate can record them: the check `FUN_00530FA0` (true = the
/// round is finished), the bounds test `FUN_00530340`, the step `FUN_005310C0` and the destroy
/// `0x00532910`.
pub trait FlightCalls {
    fn check(&mut self, world: &mut World, entity: Entity, guid: u32) -> Result<bool, String>;
    fn bounds(&mut self, world: &mut World, entity: Entity, guid: u32) -> Result<(), String>;
    fn step(&mut self, world: &mut World, entity: Entity, guid: u32, dt: f32) -> Result<(), String>;
    fn destroy(&mut self, world: &mut World, entity: Entity, guid: u32) -> Result<(), String>;
}

fn record(world: &World, e: Entity, guid: u32) -> Result<RuntimeProjectile, String> {
    world.get::<&RuntimeProjectile>(e).map(|r| *r).map_err(|_| format!("projectile 0x{guid:08X}: its entity {e:?} has no RuntimeProjectile"))
}

fn set_record(world: &mut World, e: Entity, guid: u32, f: impl FnOnce(&mut RuntimeProjectile)) -> Result<(), String> {
    let mut r = world.get::<&mut RuntimeProjectile>(e).map_err(|_| format!("projectile 0x{guid:08X}: its entity {e:?} has no RuntimeProjectile"))?;
    f(&mut r);
    Ok(())
}

/// `FUN_005329E0(dt)`: one frame of every round in `table`, in ascending slot order. `parity` is the
/// byte `0x00CFBC1B`, toggled first (`bl = (byte == 0)`). Per record (flags read once, `0x00532A9C`):
///
/// - skipped unless `!(f & 0x10) && (f & 0x100) && (f & 0x400)`; else `+0x68 += dt`;
/// - `A = (f & 0x800) || !(f & 0x2000)`, `D = (f & 2) || (f & 0x200)`, `p = f & 1`;
///   check iff `(p != bl || A) && !D`, step iff `(p == bl || A) && !D`;
/// - `dt <= 0` (`comiss`; a NaN takes the step path): bounds, then destroy if not finished and flag 2;
/// - otherwise, not finished: step with `+0x68` then `+0x68 = 0` when stepping, then destroy if flag 2.
///
/// A destroy takes the round out of `table` at once (PS3 twin `FUN_004418C8`), and the walk goes on
/// from the next slot. Returns the count `[0x01175DF4]` of rounds that were processed and kept.
pub fn schedule(world: &mut World, table: &mut ProjectileTable, parity: &mut u8, dt: f32, calls: &mut impl FlightCalls) -> Result<u32, String> {
    let bl = u8::from(*parity == 0);
    *parity = bl;
    let mut count = 0u32;
    let mut at = 0usize;
    while let Some(s) = table.next_from(at) {
        at = s + 1;
        let (guid, e) = table.slot(s).expect("next_from returns an occupied slot");
        let f = record(world, e, guid)?.flags;
        if f & PF_SKIP != 0 || f & PF_LAUNCHED == 0 || f & PF_REGISTERED == 0 {
            continue;
        }
        set_record(world, e, guid, |r| r.dt_acc = dt + r.dt_acc)?;
        let every = f & PF_EVERY_FRAME != 0 || f & PF_HALF_RATE == 0;
        let dead = f & PF_OUT != 0 || f & PF_DYING != 0;
        let p = (f & PF_PARITY) as u8;
        let do_check = (p != bl || every) && !dead;
        let do_step = (p == bl || every) && !dead;
        let finished = if do_check { calls.check(world, e, guid)? } else { false };
        if !(0.0 < dt || dt.is_nan()) {
            calls.bounds(world, e, guid)?;
        } else if !finished && do_step {
            let acc = record(world, e, guid)?.dt_acc;
            calls.step(world, e, guid, acc)?;
            set_record(world, e, guid, |r| r.dt_acc = 0.0)?;
        }
        if !finished && record(world, e, guid)?.flags & PF_OUT != 0 {
            calls.destroy(world, e, guid)?;
            table.remove(guid);
            continue;
        }
        count += 1;
    }
    Ok(count)
}

/// `FUN_005310C0(guid, dt)` (`eax` = the record): one step of a round, submitting its next ray.
///
/// 1. The start pose: the record's (`FUN_0052FE70`, VM; its readable twin `FUN_005300E0` copies the pose
///    and sets the copy's counter to `max(copy's, record's) + 1`, the copy being uninitialised stack in
///    `FUN_005310C0`: the port takes the record's counter + 1, INFERRED). A tracer (flag 8, a
///    RuntimeFakeProjectile pose) is an error: not ported.
/// 2. `from` = the start position, pulled back along [`forward`] by `+0x6C` when that is above 0
///    (`comiss; jbe`), then `+0x6C = 0` (`0x005310E6`–`0x005311CC`).
/// 3. [`integrate`] the pose through `dt` (flag 2 when it leaves the world box); the record takes the
///    new position and orientation and its counter becomes `max(record's, pose's) + 1` (`FUN_0052FFF0`).
/// 4. `+0x64 += distance`.
/// 5. The ignore guid: `+0x70` with flag 0 after a pass-through, else `+0x78` with flag 1, `+0x78`
///    first set from the round's RuntimeOwnerGuid when that is non-zero, else from `+0x74`
///    (`0x005312E7`–`0x00531308`).
/// 6. A ray request from `from` to the new position with `mask` (`FUN_00409560`, tag 0); `+0x60` = the
///    handle, `+0x70 = 0`.
pub fn step(
    rec: &mut RuntimeProjectile,
    owner: Option<RuntimeOwnerGuid>,
    dt: f32,
    world: &FlightWorld,
    mask: u32,
    jobs: &mut RayJobs,
) -> Result<(), String> {
    if rec.flags & PF_TRACER != 0 {
        return Err("FUN_005310C0: a round with a tracer (flag 8, RuntimeFakeProjectile, FUN_0052FE70 / FUN_0052FFF0) is not ported".to_string());
    }
    let mut p1 = WeaponFrame { stamp: rec.pose.stamp.wrapping_add(1), ..rec.pose };
    let mut from = p1.pos;
    if rec.pull_back > 0.0 {
        let fwd = forward(p1.quat);
        let d = rec.pull_back;
        from = [p1.pos[0] - fwd[0] * d, p1.pos[1] - fwd[1] * d, p1.pos[2] - fwd[2] * d];
        rec.pull_back = 0.0;
    }
    let flown = integrate(rec.gravity_scale, rec.speed, rec.flags & PF_FLIGHT_NOISE != 0, dt, &mut p1, world)?;
    if flown.out_of_world {
        rec.flags |= PF_OUT;
    }
    rec.pose.pos = p1.pos;
    rec.pose.quat = p1.quat;
    rec.pose.stamp = rec.pose.stamp.max(p1.stamp).wrapping_add(1);
    rec.travelled = rec.travelled + flown.distance;
    let (ignore, ignore_flag) = if rec.penetrated != 0 {
        (rec.penetrated, 0)
    } else {
        if rec.ignore == 0 {
            rec.ignore = match owner {
                Some(RuntimeOwnerGuid(g)) if g != 0 => g,
                _ => rec.weapon,
            };
        }
        (rec.ignore, 1)
    };
    rec.ray = jobs.submit(RayRequest { from, to: p1.pos, mask, ignore, ignore_flag, tag: 0 });
    rec.penetrated = 0;
    Ok(())
}

/// What the weapon tick reads from the rest of the game each frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GameplayFrame<'a> {
    /// The Havok world's gravity, `[[[0x0117504C]+0x23C]+0x10]`.
    pub gravity: [f32; 3],
    /// The hibernation viewers, the table at `0x0179C800` with its active bytes at `0x0179C830`.
    pub viewers: [Option<Viewer>; MAX_VIEWERS],
    /// The RuntimePhysicalLink relation `0x00DF9110` the rays' ignore lists expand through.
    pub links: &'a RuntimePhysicalLinks,
}

/// The projectile pass's own state across frames.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FlightState {
    /// The RuntimeProjectile container `0x017BED48`.
    pub table: ProjectileTable,
    /// The parity byte `0x00CFBC1B`.
    pub parity: u8,
    /// The world-ray requests of this frame.
    pub jobs: RayJobs,
    /// `[[0x01176018]+0xCD]`, which selects [`BULLET_MASK_CD`]. `FUN_00630B20` zeroes it; its one writer,
    /// `FUN_004C2C20`, takes it from config key `0xAD831DC7`, which no key of the shipped `Mercs2.ini`
    /// hashes to (INFERRED: a development setting, 0 in the shipped game; 0 in the mid-mission capture).
    pub mask_flag_cd: bool,
    /// `[0x00ED56FC]`: this frame's water level, [`water_level`] at the head of `FUN_005329E0`.
    pub water_level: f32,
}

/// `[0x00BEB658]`: the water level with no watermap.
pub const NO_WATER_LEVEL: f32 = -10000.0;

/// `FUN_005329E0` `0x005329E9`–`0x00532A30`: the frame's water level `[0x00ED56FC]`. `[0x01175A00] == 0`
/// gives `[0x00BEB658]` ([`NO_WATER_LEVEL`]); else `[0x00D6AF84] == 0` gives `[0x00D6AF10]` (the wave
/// amplitude sum, [`WaveTable::offset`](mercs2_water::WaveTable::offset)); else the watermap's `+0x5C`
/// (its highest height, [`WatrTail::highest`](mercs2_water::watermap::WatrTail::highest)) `+ [0x00D6AF10]`.
/// Both pointers are the watermap: equal in every capture and cleared together at level teardown
/// (`0x004BBCD6`), so the port has the one [`Waterline::watermap`](mercs2_water::Waterline::watermap)
/// and the middle case does not occur. A watermap built in code has no `watr` tail to read `+0x5C` from:
/// an error.
pub fn water_level(water: &mercs2_water::Waterline) -> Result<f32, String> {
    let Some(map) = water.watermap else { return Ok(NO_WATER_LEVEL) };
    let tail = map.tail().ok_or("FUN_005329E0: the watermap was not read from a watr chunk, so it has no +0x5C highest height")?;
    Ok(tail.highest + water.waves.offset)
}

/// `[0x00BEAD54]` = `0xB8D1B717` (−1e-4): a ray meets the water only when its unit direction's y is
/// below this (`0x0053084A`).
const WATER_DIR_Y: f32 = f32::from_bits(0xB8D1_B717);

/// A round's ray that ends at the water surface, as `FUN_005305E0` `0x00530949`–`0x005309ED` rewrites
/// the slot's result: the normal `[0x00DFCB9C]` = (0, 1, 0), the position [`point`](Self::point), the
/// fraction slot `+0x60` holding [`distance`](Self::distance) in metres (where a body hit holds its 0..1
/// fraction), the shape key `+0x64` = [`SHAPE_KEY`](Self::SHAPE_KEY), the low byte of `+0x68` 0 (its
/// high byte is the caller's stack, carried by nothing the port reads), guid `+0x6C` 0, and `ebx` =
/// [`SURFACE_KEY`](Self::SURFACE_KEY).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WaterHit {
    pub point: [f32; 3],
    pub distance: f32,
}

impl WaterHit {
    pub const NORMAL: [f32; 3] = UP;
    pub const SHAPE_KEY: u32 = 0xFFFF_FFFF;
    /// `pandemic_hash_m2("water")` (`0x005309ED`).
    pub const SURFACE_KEY: u32 = 0x5DA4_C94E;
}

/// The water branch of `FUN_005305E0`, `0x00530762`–`0x005309ED` (`UpdateRay::CheckWater`), on the slot's
/// request (`from`, `to`) and result. `query(point, flag)` is the waterline query `FUN_00480440` (point in
/// `esi`, `&h` in `edi`, flag 1): its byte and what it left in `*out` (`None`: not written).
///
/// 1. The record's flag 4 (water already hit), then `!(level >= to.y)` (`comiss; jb`, so a NaN) refuse.
/// 2. `h` = `[0x00BEB658]` (−10000), then the query at `to`: false, or `!(h >= to.y)`, refuses.
/// 3. `d = to − from`, `len = sqrt((dx² + dy²) + dz²)` (`0x00401740`, `fsqrt`), `dir = d · (1 / len)`;
///    `!(−1e-4 > dir.y)` refuses.
/// 4. `t = (h − from.y) / dir.y`; `0 > t` or `t > len` takes `to` and `t = len`, else the point is
///    `from + dir · t`.
/// 5. With a result guid (`+0x6C`, 0 for no hit): `!(fraction · len > t)` refuses, then the query at the
///    water point with the same `h` (not reset): false, or `!(h > point.y)`, refuses.
pub fn water_branch(
    flags: u32,
    level: f32,
    request: &RayRequest,
    hit: Option<&WorldRayHit>,
    query: &mut impl FnMut([f32; 3], u8) -> (bool, Option<f32>),
) -> Option<WaterHit> {
    let (from, to) = (request.from, request.to);
    if flags & PF_WATER != 0 || !(level >= to[1]) {
        return None;
    }
    let (wet, out) = query(to, 1);
    let mut h = out.unwrap_or(NO_WATER_LEVEL);
    if !wet || !(h >= to[1]) {
        return None;
    }
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let len = ((d[0] * d[0] + d[1] * d[1]) + d[2] * d[2]).sqrt();
    let inv = ONE / len;
    let dir = [d[0] * inv, d[1] * inv, d[2] * inv];
    if !(WATER_DIR_Y > dir[1]) {
        return None;
    }
    let t = (h - from[1]) / dir[1];
    let (point, t) = if 0.0 > t || t > len { (to, len) } else { ([from[0] + dir[0] * t, from[1] + dir[1] * t, from[2] + dir[2] * t], t) };
    if let Some(hit) = hit.filter(|h| h.owner_guid != 0) {
        if !(hit.fraction * len > t) {
            return None;
        }
        let (wet, out) = query(point, 1);
        if let Some(v) = out {
            h = v;
        }
        if !wet || !(h > point[1]) {
            return None;
        }
    }
    Some(WaterHit { point, distance: t })
}

/// What `FUN_005305E0` made of a round's ray: [`Stale`](Self::Stale) when it returns 0 (the handle's
/// generation is not the last flushed one), else the water branch's [`WaterHit`] (the record has flag 4
/// set), no body ([`Miss`](Self::Miss): `FUN_00407CD0` finds no entity, `0x00530A22`), or the body hit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RayResult {
    Stale,
    Miss,
    Water(WaterHit),
    Object(WorldRayHit),
}

/// The head of `FUN_005305E0` up to `0x00530A22`: `+0x60` cleared (`0x00530640`, before the generation
/// test), the slot ([`RayJobs::slot`]), then [`water_branch`] with the level `[0x00ED56FC]`, setting flag 4
/// on a water hit (`0x005309B7`).
pub fn resolve(
    rec: &mut RuntimeProjectile,
    jobs: &RayJobs,
    level: f32,
    query: &mut impl FnMut([f32; 3], u8) -> (bool, Option<f32>),
) -> Result<RayResult, String> {
    let handle = rec.ray;
    rec.ray = 0;
    let Some((request, hit)) = jobs.slot(handle)? else { return Ok(RayResult::Stale) };
    if let Some(w) = water_branch(rec.flags, level, request, hit, query) {
        rec.flags |= PF_WATER;
        return Ok(RayResult::Water(w));
    }
    Ok(match hit {
        None => RayResult::Miss,
        Some(h) => RayResult::Object(*h),
    })
}

/// What `FUN_005305E0` hands `FUN_00530FA0` (its out bytes `*hit` and `*stop`, the hit guid and position
/// it writes only for a hit that does not stop).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HitOutcome {
    Miss,
    Stop,
    PassThrough { guid: u32, pos: [f32; 3] },
}

/// `FUN_00530FA0(guid)` (`edi` = the record): whether the round is finished.
///
/// - `+0x60 == 0`: false. Else `resolve` (`FUN_005305E0`); `None` (it returned 0): false.
/// - [`bounds`] (`FUN_00530340`) false: true.
/// - `render` (`FUN_0052FCA0`, VM: the round's render-transform write).
/// - A hit that stops: true. A pass-through: `+0x6C` = `sqrt((dz² + dy²) + dx²)` from the hit position
///   to the round's pose (`FUN_0052FE70`, VM: the record's own pose, the rule [`step`] takes; a tracer is
///   an error), `+0x70` = the hit guid; false. A miss: the tracer cut with flag 8 (`0x0053107F`, not
///   ported: an error); false.
pub fn check(
    rec: &mut RuntimeProjectile,
    viewers: &[Option<Viewer>; MAX_VIEWERS],
    resolve: impl FnOnce(&mut RuntimeProjectile) -> Result<Option<HitOutcome>, String>,
    render: impl FnOnce(&RuntimeProjectile) -> Result<(), String>,
) -> Result<bool, String> {
    if rec.ray == 0 {
        return Ok(false);
    }
    let Some(outcome) = resolve(rec)? else { return Ok(false) };
    if !bounds(rec, viewers) {
        return Ok(true);
    }
    render(rec)?;
    match outcome {
        HitOutcome::Stop => Ok(true),
        HitOutcome::PassThrough { guid, pos } => {
            if rec.flags & PF_TRACER != 0 {
                return Err("FUN_00530FA0 0x00531012: a tracer round's pose (FUN_0052FE70, RuntimeFakeProjectile) is not ported".to_string());
            }
            let p = rec.pose.pos;
            let d = [p[0] - pos[0], p[1] - pos[1], p[2] - pos[2]];
            rec.pull_back = ((d[2] * d[2] + d[1] * d[1]) + d[0] * d[0]).sqrt();
            rec.penetrated = guid;
            Ok(false)
        }
        HitOutcome::Miss => {
            if rec.flags & PF_TRACER != 0 {
                return Err("FUN_00530FA0 0x00531088: the tracer cut (FUN_00520ED0, RuntimeFakeProjectile removal FUN_005E0580) is not ported".to_string());
            }
            Ok(false)
        }
    }
}

/// The schedule's callees as the game runs them.
struct Flight<'a> {
    frame: &'a GameplayFrame<'a>,
    jobs: &'a mut RayJobs,
    mask: u32,
    /// The waterline `FUN_00480440` answers from.
    water: &'a mercs2_water::Waterline<'a>,
    /// `[0x00ED56FC]`, the frame's [`water_level`].
    level: f32,
}

impl FlightCalls for Flight<'_> {
    /// [`check`] with [`resolve`] on the frame's rays and waterline. A body hit (`0x00530A03` on:
    /// `FUN_00407CD0`, `FUN_00530410`, `0x0051DA70`, the surface key `0x00631FB0`, the cells, the hit
    /// message) and a water hit's continuation (`0x00530BC5` on: the DamageKey, the cells, the dropoff,
    /// the hit message `0x00526860` and its post `0x00532D60`, the stop cell `0x00530F28`) are not
    /// ported, nor the render-transform write `FUN_0052FCA0`: each an error.
    fn check(&mut self, world: &mut World, e: Entity, guid: u32) -> Result<bool, String> {
        let viewers = self.frame.viewers;
        let (jobs, level, water) = (&*self.jobs, self.level, self.water);
        let mut r = world.get::<&mut RuntimeProjectile>(e).map_err(|_| format!("projectile 0x{guid:08X}: its entity {e:?} has no RuntimeProjectile"))?;
        check(
            &mut r,
            &viewers,
            |rec| match resolve(rec, jobs, level, &mut |p, flag| water.query_480440(p, flag))? {
                RayResult::Stale => Ok(None),
                RayResult::Miss => Ok(Some(HitOutcome::Miss)),
                RayResult::Water(_) => Err(format!(
                    "projectile 0x{guid:08X}: FUN_005305E0 0x00530BC5: the water hit's DamageKey, cells, dropoff, hit message 0x00526860 / post 0x00532D60 and stop cell 0x00530F28 are not ported"
                )),
                RayResult::Object(h) => Err(format!(
                    "projectile 0x{guid:08X}: FUN_005305E0 0x00530A03: the hit on 0x{:08X} (FUN_00407CD0, FUN_00530410, 0x0051DA70, surface key 0x00631FB0, the cells, the hit message) is not ported",
                    h.owner_guid
                )),
            },
            |_| Err(format!("projectile 0x{guid:08X}: FUN_00530FA0 0x00530FF0: the render-transform write FUN_0052FCA0 (VM) is not ported")),
        )
    }

    fn bounds(&mut self, world: &mut World, e: Entity, guid: u32) -> Result<(), String> {
        let mut r = world.get::<&mut RuntimeProjectile>(e).map_err(|_| format!("projectile 0x{guid:08X}: its entity {e:?} has no RuntimeProjectile"))?;
        bounds(&mut r, &self.frame.viewers);
        Ok(())
    }

    fn step(&mut self, world: &mut World, e: Entity, guid: u32, dt: f32) -> Result<(), String> {
        let owner = world.get::<&RuntimeOwnerGuid>(e).ok().map(|o| *o);
        let flight = FlightWorld { gravity: self.frame.gravity };
        let mut r = world.get::<&mut RuntimeProjectile>(e).map_err(|_| format!("projectile 0x{guid:08X}: its entity {e:?} has no RuntimeProjectile"))?;
        step(&mut r, owner, dt, &flight, self.mask, self.jobs)
    }

    /// `0x00532910` (VM; PS3 twin `FUN_004418C8`): the round leaves the container and its entity goes.
    /// The exe queues the despawn (`FUN_003CD338`); its consumer is not read, and the destroy triggers no
    /// SpawnOnDeath in the twin's body.
    fn destroy(&mut self, world: &mut World, e: Entity, guid: u32) -> Result<(), String> {
        world.despawn(e).map_err(|_| format!("projectile 0x{guid:08X}: its entity {e:?} is already gone"))
    }
}

/// One frame of every round: the frame's [`water_level`], then [`schedule`] with the game's callees.
/// Returns `[0x01175DF4]`.
pub fn projectile_pass(
    world: &mut World,
    dt: f32,
    frame: &GameplayFrame,
    water: &mercs2_water::Waterline,
    state: &mut FlightState,
) -> Result<u32, String> {
    state.water_level = water_level(water)?;
    let mask = if state.mask_flag_cd { BULLET_MASK_CD } else { BULLET_MASK };
    let mut calls = Flight { frame, jobs: &mut state.jobs, mask, water, level: state.water_level };
    schedule(world, &mut state.table, &mut state.parity, dt, &mut calls)
}

/// Advance every [`RuntimeExplosion`]: apply its radial damage once (on its first tick) via the
/// confirm-live applier, then age it out. Returns the number of blasts that applied damage this tick.
/// Legacy entry point that **discards** the impact FX channel; call [`explosion_system_impacts`] to
/// capture it.
pub fn explosion_system(
    world: &mut World,
    dt: f32,
    bus: &mut EventBus,
    physics: Option<&dyn PhysicsQuery>,
) -> u32 {
    let mut sink = Vec::new();
    explosion_system_impacts(world, dt, bus, physics, &mut sink)
}

/// Advance every [`RuntimeExplosion`], emitting one [`ImpactKind::Explosion`](crate::ImpactKind)
/// [`Impact`] per detonation (at the blast centre, facing world-up) into `impacts`. This is the single
/// choke point for explosion FX — grenade/mine blasts, explosive-projectile detonations, and homing
/// warheads all spawn a [`RuntimeExplosion`] that lands here. Returns the number of blasts that applied
/// damage this tick.
pub fn explosion_system_impacts(
    world: &mut World,
    dt: f32,
    bus: &mut EventBus,
    physics: Option<&dyn PhysicsQuery>,
    impacts: &mut Vec<Impact>,
) -> u32 {
    // 1) CreateExplosion pass: any blast not yet gathered gathers its distance-staggered victim list
    //    (once), emits its FX mark, and flips `applied`. Done as a read-only sweep first because the
    //    gather borrows the world immutably.
    let mut to_gather: Vec<(Entity, Option<Entity>, Vec3, crate::stats::ExplosiveStats, crate::damage::DamageKey)> =
        Vec::new();
    for (ee, ex) in world.query::<(Entity, &RuntimeExplosion)>().iter() {
        if !ex.applied {
            to_gather.push((ee, ex.owner, ex.pos, ex.stats, ex.damage_key));
        }
    }
    for (ee, _owner, pos, stats, key) in to_gather {
        // Emit the explosion-mark/scorch FX at the blast centre (once, on the detonation tick),
        // regardless of whether the blast happened to catch any bodies.
        impacts.push(Impact::explosion(pos));
        let victims = crate::damage::gather_explosion_victims(world, physics, pos, &stats, key);
        if let Ok(mut ex) = world.get::<&mut RuntimeExplosion>(ee) {
            ex.victims = victims;
            ex.applied = true;
        }
    }

    // 2) Update pass: age every gathered blast, apply victims whose distance-stagger countdown elapsed,
    //    and despawn a blast once every victim is applied or its lifetime is spent.
    let mut blasts: Vec<(Entity, Option<Entity>, Vec3, crate::damage::DamageKey)> = Vec::new();
    for (ee, ex) in world.query::<(Entity, &RuntimeExplosion)>().iter() {
        if ex.applied {
            blasts.push((ee, ex.owner, ex.pos, ex.damage_key));
        }
    }
    let mut applied_count = 0u32;
    let mut expired: Vec<Entity> = Vec::new();
    for (ee, owner, pos, key) in blasts {
        // Take the victim list out to avoid holding a borrow across the mutable apply.
        let (mut victims, life) = match world.get::<&mut RuntimeExplosion>(ee) {
            Ok(mut ex) => {
                ex.life += dt;
                (std::mem::take(&mut ex.victims), ex.life)
            }
            Err(_) => continue,
        };
        let hits = crate::damage::update_explosion(world, bus, owner, pos, &mut victims, key, dt);
        if !hits.is_empty() {
            applied_count += 1;
        }
        let done = crate::damage::blast_fully_applied(&victims) || life >= crate::damage::wildstar::LIFETIME_SECS;
        // Put the (partially-drained) list back for next tick unless we're done.
        if let Ok(mut ex) = world.get::<&mut RuntimeExplosion>(ee) {
            ex.victims = victims;
        }
        if done {
            expired.push(ee);
        }
    }
    for ee in expired {
        let _ = world.despawn(ee);
    }
    applied_count
}

#[cfg(test)]
mod tests {
    use super::*;
    use mercs2_core::Health;
    use crate::stats::ExplosiveStats;
    use crate::damage::DamageKey;
    use mercs2_core::physics_query::{ClosestPoint, RayHit};
    use mercs2_core::Transform;

    fn hex(s: &str, line: &str) -> u32 {
        u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{line}: {s}: {e}"))
    }

    fn hexf(s: &str, line: &str) -> f32 {
        f32::from_bits(hex(s, line))
    }

    /// Gate G9: [`integrate`] against `FUN_0052F450` executed from the exe's bytes on MM's cached
    /// RuntimeProjectile `0x20BC9130` (generator `weapons_damage/gates/gen_g9_integrator.py` in the notes
    /// repo), over GravityScale × speed × dt × pose, the world gravity and box the capture's (the `#` line;
    /// the box equals [`BOX_MIN`] / [`BOX_MAX`]): the pose after, the distance flown and the out-of-world
    /// flag, bit for bit.
    #[test]
    fn integrate_matches_fun_0052f450() {
        let table = include_str!("../gate_data/weapons/g9_integrator.tsv");
        let world_line = table.lines().next().expect("the # world line");
        let w: Vec<f32> = world_line.split_whitespace().filter(|t| t.starts_with("0x")).map(|t| hexf(t, world_line)).collect();
        assert_eq!(w.len(), 9, "{world_line}");
        assert_eq!(
            [w[3], w[4], w[5], w[6], w[7], w[8]].map(f32::to_bits),
            [BOX_MIN[0], BOX_MIN[1], BOX_MIN[2], BOX_MAX[0], BOX_MAX[1], BOX_MAX[2]].map(f32::to_bits),
            "the capture's world box is the constant one"
        );
        let world = FlightWorld { gravity: [w[0], w[1], w[2]] };
        let (mut rows, mut outside, mut bent) = (0, 0, 0);
        for line in table.lines().skip(2) {
            let c: Vec<&str> = line.split('\t').collect();
            assert_eq!(c.len(), 21, "{line}");
            let seq = |s: &str| s.parse::<u32>().unwrap_or_else(|e| panic!("{line}: {e}"));
            let mut pose = WeaponFrame {
                pos: [hexf(c[3], line), hexf(c[4], line), hexf(c[5], line)],
                stamp: seq(c[6]),
                quat: [hexf(c[7], line), hexf(c[8], line), hexf(c[9], line), hexf(c[10], line)],
            };
            let gs = hexf(c[0], line);
            let flown = integrate(gs, hexf(c[1], line), false, hexf(c[2], line), &mut pose, &world).unwrap_or_else(|e| panic!("{line}: {e}"));
            let got: Vec<u32> = pose.pos.iter().map(|v| v.to_bits()).chain([pose.stamp]).chain(pose.quat.iter().map(|v| v.to_bits())).collect();
            let want: Vec<u32> = (11..19).map(|i| if i == 14 { seq(c[i]) } else { hex(c[i], line) }).collect();
            assert_eq!(got, want, "{line}: the pose");
            assert_eq!(flown.distance.to_bits(), hex(c[19], line), "{line}: the distance");
            assert_eq!(flown.out_of_world, c[20] == "1", "{line}: out of the world");
            rows += 1;
            outside += usize::from(flown.out_of_world);
            bent += usize::from(gs != 0.0);
        }
        assert_eq!((rows, outside, bent), (1800, 490, 1440), "G9 rows, out-of-world rows, gravity rows");
    }

    /// FlightNoise records take a branch of `FUN_0052F450` the port does not have: an error, not a straight
    /// flight; a dt of 0 flies nothing and never reaches it.
    #[test]
    fn integrate_refuses_flight_noise() {
        let world = FlightWorld { gravity: [0.0, -9.0, 0.0] };
        let mut pose = WeaponFrame { pos: [0.0; 3], stamp: 0, quat: [0.0, 0.0, 0.0, 1.0] };
        assert!(integrate(0.0, 42.5, true, 1.0 / 60.0, &mut pose, &world).is_err());
        assert_eq!(integrate(0.0, 42.5, true, 0.0, &mut pose, &world), Ok(Flown { distance: 0.0, out_of_world: false }));
    }

    struct NoPhysics;
    impl PhysicsQuery for NoPhysics {
        fn raycast(&self, _o: Vec3, _d: Vec3, _m: f32) -> Option<RayHit> {
            None
        }
        fn closest_point(&self, _p: Vec3, _m: f32) -> Option<ClosestPoint> {
            None
        }
        fn move_character(&self, pos: Vec3, delta: Vec3, _r: f32, _h: f32, _s: f32) -> Vec3 {
            pos + delta
        }
    }

    fn entity_ids(world: &mut World, n: usize) -> Vec<Entity> {
        (0..n).map(|_| world.spawn(())).collect()
    }

    /// Gate G13: the RuntimeProjectile container of the mid-mission capture (generator
    /// `weapons_damage/gates/gen_g13_container.py`): inserting its 37 guids puts each in the slot the
    /// capture holds it in, at the capture's capacity and count.
    #[test]
    fn table_places_the_capture_guids_in_their_slots() {
        let table = include_str!("../gate_data/weapons/g13_container.tsv");
        let head: Vec<&str> = table.lines().next().expect("# line").split_whitespace().collect();
        assert_eq!(head, ["#", "capacity", "512", "count", "37", "multiplier", "0x9E3779B9"]);
        let rows: Vec<(usize, u32)> = table
            .lines()
            .skip(2)
            .map(|l| {
                let c: Vec<&str> = l.split('\t').collect();
                (c[0].parse().unwrap_or_else(|e| panic!("{l}: {e}")), hex(c[1], l))
            })
            .collect();
        let mut world = World::new();
        let es = entity_ids(&mut world, rows.len());
        let mut t = ProjectileTable::default();
        for (&(_, g), &e) in rows.iter().zip(&es) {
            t.insert(g, e);
        }
        assert_eq!((t.capacity(), t.len()), (512, 37));
        for (&(s, g), &e) in rows.iter().zip(&es) {
            assert_eq!(t.slot(s), Some((g, e)), "slot {s}");
        }
    }

    /// The remove rule of the PS3 twin `FUN_0031FDF8`: emptying a slot re-inserts the entries after it up
    /// to the first empty slot, so an entry displaced by a collision moves back towards its home.
    #[test]
    fn table_remove_reinserts_the_trailing_cluster() {
        let mut world = World::new();
        let es = entity_ids(&mut world, 3);
        // Three guids with the same home slot: `home(g) = (0x9E3779B9 · g) mod 512`; `g` and `g + 512`
        // and `g + 1024` share it because 512 divides `0x9E3779B9 · 512`.
        let (a, b, c) = (0x4000_0001u32, 0x4000_0201u32, 0x4000_0401u32);
        let home = (SLOT_HASH.wrapping_mul(a) % 512) as usize;
        let mut t = ProjectileTable::default();
        t.insert(a, es[0]);
        t.insert(b, es[1]);
        t.insert(c, es[2]);
        let at = |k: usize| (home + k) % 512;
        assert_eq!([t.slot(at(0)), t.slot(at(1)), t.slot(at(2))], [Some((a, es[0])), Some((b, es[1])), Some((c, es[2]))]);
        t.remove(a);
        assert_eq!([t.slot(at(0)), t.slot(at(1)), t.slot(at(2))], [Some((b, es[1])), Some((c, es[2])), None]);
        assert_eq!(t.len(), 2);
        t.remove(0x4000_0601);
        assert_eq!(t.len(), 2, "a guid not in the table changes nothing");
    }

    /// The grow rule of `FUN_0064A600` (count == (int)(capacity · 0.8), `[0x00BEB510]`) with the PS3 twin's
    /// increment and ascending re-insert: the 410th distinct guid grows the table to 640 first, and every
    /// guid is still found.
    #[test]
    fn table_grows_at_four_fifths() {
        let mut world = World::new();
        let es = entity_ids(&mut world, 410);
        let mut t = ProjectileTable::default();
        for (k, &e) in es.iter().enumerate().take(409) {
            t.insert(0x4000_0000 + k as u32, e);
        }
        assert_eq!((t.capacity(), t.len()), (512, 409));
        t.insert(0x4000_0000 + 409, es[409]);
        assert_eq!((t.capacity(), t.len()), (640, 410));
        for (k, &e) in es.iter().enumerate() {
            let g = 0x4000_0000 + k as u32;
            assert_eq!(t.slot(t.probe(g)), Some((g, e)));
        }
    }

    /// Gate G14: [`bounds`] and [`mercs2_core::hibernation::any_viewer_within`] against `FUN_00530340` /
    /// `FUN_00517150` executed from the exe's bytes on MM's record `0x20BC9130` (generator
    /// `weapons_damage/gates/gen_g14_bounds.py`): position × distance × viewer set × flag 2, the result and
    /// the flags after, bit for bit.
    #[test]
    fn bounds_matches_fun_00530340() {
        let table = include_str!("../gate_data/weapons/g14_bounds.tsv");
        let mut sets: Vec<[Option<Viewer>; MAX_VIEWERS]> = Vec::new();
        for line in table.lines().filter(|l| l.starts_with("# set")) {
            let w: Vec<&str> = line.split_whitespace().skip(3).collect();
            assert_eq!(w.len(), MAX_VIEWERS, "{line}");
            let mut vs = [None; MAX_VIEWERS];
            for (j, t) in w.iter().enumerate() {
                let c: Vec<&str> = t.split(',').collect();
                if c[0] == "1" {
                    vs[j] = Some(Viewer { position: [hexf(c[1], line), hexf(c[2], line), hexf(c[3], line)], local: true });
                }
            }
            sets.push(vs);
        }
        assert_eq!(sets.len(), 4);
        let (mut rows, mut inside) = (0, 0);
        for line in table.lines().filter(|l| !l.starts_with('#')).skip(1) {
            let c: Vec<&str> = line.split('\t').collect();
            assert_eq!(c.len(), 8, "{line}");
            let set: usize = c[0].parse().unwrap();
            let mut rec = RuntimeProjectile {
                pose: WeaponFrame { pos: [hexf(c[1], line), hexf(c[2], line), hexf(c[3], line)], stamp: 0, quat: [0.0, 0.0, 0.0, 1.0] },
                ray: 0,
                travelled: 0.0,
                dt_acc: 0.0,
                pull_back: 0.0,
                penetrated: 0,
                weapon: 0,
                ignore: 0,
                gravity_scale: 0.0,
                speed: 0.0,
                hibernation: hexf(c[4], line),
                flags: hex(c[5], line),
            };
            let got = bounds(&mut rec, &sets[set]);
            assert_eq!(got, c[6] == "1", "{line}: in play");
            assert_eq!(rec.flags, hex(c[7], line), "{line}: flags");
            rows += 1;
            inside += usize::from(got);
        }
        assert_eq!((rows, inside), (504, 184), "G14 rows, rows in play");
    }

    /// The schedule's callees as the G10 generator hooks them: each logs and acts by the record's index.
    struct Hooks {
        run: usize,
        index: std::collections::HashMap<u32, usize>,
        log: Vec<(u32, char, Option<u32>)>,
    }

    impl Hooks {
        fn i(&self, guid: u32) -> usize {
            self.index[&guid]
        }
    }

    impl FlightCalls for Hooks {
        fn check(&mut self, _world: &mut World, _e: Entity, guid: u32) -> Result<bool, String> {
            self.log.push((guid, 'C', None));
            Ok((self.i(guid) + self.run) % 3 == 0)
        }
        fn bounds(&mut self, world: &mut World, e: Entity, guid: u32) -> Result<(), String> {
            let mut r = world.get::<&mut RuntimeProjectile>(e).unwrap();
            self.log.push((guid, 'B', None));
            if (self.i(guid) + self.run) % 5 == 0 {
                r.flags |= PF_OUT;
            } else {
                r.flags &= !PF_OUT;
            }
            Ok(())
        }
        fn step(&mut self, world: &mut World, e: Entity, guid: u32, dt: f32) -> Result<(), String> {
            self.log.push((guid, 'S', Some(dt.to_bits())));
            if (self.i(guid) + self.run) % 4 == 0 {
                world.get::<&mut RuntimeProjectile>(e).unwrap().flags |= PF_OUT;
            }
            Ok(())
        }
        fn destroy(&mut self, _world: &mut World, _e: Entity, guid: u32) -> Result<(), String> {
            self.log.push((guid, 'D', None));
            Ok(())
        }
    }

    /// Gate G10: [`schedule`] against `FUN_005329E0` executed from the exe's bytes on MM's container
    /// (generator `weapons_damage/gates/gen_g10_schedule.py`), its four callees hooked by the same rules on
    /// both sides: per dt × parity, which callees each record gets in what order, the step's dt, `+0x68`
    /// and the flags after, the parity byte after and the processed count, bit for bit. The walk runs over
    /// a [`ProjectileTable`] built from the capture's guids, so the order is the table's.
    #[test]
    fn schedule_matches_fun_005329e0() {
        let table = include_str!("../gate_data/weapons/g10_schedule.tsv");
        let mut runs: Vec<(Vec<&str>, Vec<Vec<&str>>)> = Vec::new();
        for line in table.lines().skip(1) {
            if line.starts_with('#') {
                runs.push((line.split_whitespace().collect(), Vec::new()));
            } else {
                runs.last_mut().expect("a # line first").1.push(line.split('\t').collect());
            }
        }
        assert_eq!(runs.len(), 8);
        let mut called = 0;
        for (r, (head, rows)) in runs.iter().enumerate() {
            let line = head.join(" ");
            assert_eq!(rows.len(), 37, "{line}");
            let dt = hexf(head[4], &line);
            let mut parity: u8 = head[6].parse().unwrap();
            let mut world = World::new();
            let mut t = ProjectileTable::default();
            let mut hooks = Hooks { run: r, index: Default::default(), log: Vec::new() };
            let mut ents = Vec::new();
            for c in rows {
                let guid = hex(c[1], &line);
                let i: usize = c[2].parse().unwrap();
                let rec = RuntimeProjectile {
                    pose: WeaponFrame { pos: [0.0; 3], stamp: 0, quat: [0.0, 0.0, 0.0, 1.0] },
                    ray: 0,
                    travelled: 0.0,
                    dt_acc: hexf(c[4], &line),
                    pull_back: 0.0,
                    penetrated: 0,
                    weapon: 0,
                    ignore: 0,
                    gravity_scale: 0.0,
                    speed: 0.0,
                    hibernation: 0.0,
                    flags: hex(c[3], &line),
                };
                let e = world.spawn((rec,));
                t.insert(guid, e);
                hooks.index.insert(guid, i);
                ents.push(e);
            }
            let count = schedule(&mut world, &mut t, &mut parity, dt, &mut hooks).unwrap();
            assert_eq!((u32::from(parity), count), (head[8].parse().unwrap(), head[10].parse().unwrap()), "{line}");
            let order: Vec<u32> = rows.iter().filter(|c| c[5] != "-").map(|c| hex(c[1], &line)).collect();
            let mut seen: Vec<u32> = hooks.log.iter().map(|l| l.0).collect();
            seen.dedup();
            assert_eq!(seen, order, "{line}: the walk order");
            for (c, &e) in rows.iter().zip(&ents) {
                let guid = hex(c[1], &line);
                let calls: Vec<String> = hooks.log.iter().filter(|l| l.0 == guid).map(|l| l.1.to_string()).collect();
                let calls = if calls.is_empty() { "-".to_string() } else { calls.join(",") };
                assert_eq!(calls, c[5], "{line}: 0x{guid:08X} calls");
                let step_dt = hooks.log.iter().find(|l| l.0 == guid && l.1 == 'S').map(|l| format!("0x{:08X}", l.2.unwrap()));
                assert_eq!(step_dt.as_deref().unwrap_or("-"), c[6], "{line}: 0x{guid:08X} step dt");
                let rec = *world.get::<&RuntimeProjectile>(e).unwrap();
                assert_eq!((rec.dt_acc.to_bits(), rec.flags), (hex(c[7], &line), hex(c[8], &line)), "{line}: 0x{guid:08X} after");
                called += usize::from(c[5] != "-");
            }
        }
        assert_eq!(called, 28, "G10 records that got a call");
    }

    /// Gate G15: [`step`] against `FUN_005310C0` executed from the exe's bytes on MM's record `0x20BC9130`
    /// (generator `weapons_damage/gates/gen_g15_step.py`; the VM pose fetch `FUN_0052FE70` hooked with the
    /// port's rule): GravityScale × speed × dt × pull-back × penetrated × ignore × position × counter; the
    /// record after and the ray request, bit for bit (the flag argument's low byte).
    #[test]
    fn step_matches_fun_005310c0() {
        let table = include_str!("../gate_data/weapons/g15_step.tsv");
        let head_line = table.lines().next().expect("# line");
        let h: Vec<&str> = head_line.split_whitespace().collect();
        let gravity = [hexf(h[2], head_line), hexf(h[3], head_line), hexf(h[4], head_line)];
        let owner = hex(h[6], head_line);
        let weapon = hex(h[8], head_line);
        assert_eq!(h[10], "0", "the mask byte of the capture");
        let travelled = hexf(h[12], head_line);
        let flags = hex(h[14], head_line);
        let quat = [hexf(h[16], head_line), hexf(h[17], head_line), hexf(h[18], head_line), hexf(h[19], head_line)];
        let world = FlightWorld { gravity };
        let mut rows = 0;
        for line in table.lines().skip(2) {
            let c: Vec<&str> = line.split('\t').collect();
            assert_eq!(c.len(), 35, "{line}");
            let mut rec = RuntimeProjectile {
                pose: WeaponFrame { pos: [hexf(c[6], line), hexf(c[7], line), hexf(c[8], line)], stamp: c[9].parse().unwrap(), quat },
                ray: 0,
                travelled,
                dt_acc: 0.0,
                pull_back: hexf(c[3], line),
                penetrated: hex(c[4], line),
                weapon,
                ignore: hex(c[5], line),
                gravity_scale: hexf(c[0], line),
                speed: hexf(c[1], line),
                hibernation: 0.0,
                flags,
            };
            let mut jobs = RayJobs { generation: 7, ..Default::default() };
            jobs.requests.extend(std::iter::repeat(RayRequest { from: [0.0; 3], to: [0.0; 3], mask: 0, ignore: 0, ignore_flag: 0, tag: 0 }).take(4));
            let own = (owner != 0).then_some(RuntimeOwnerGuid(owner));
            step(&mut rec, own, hexf(c[2], line), &world, BULLET_MASK, &mut jobs).unwrap_or_else(|e| panic!("{line}: {e}"));
            let got: Vec<u32> = rec.pose.pos.iter().map(|v| v.to_bits()).chain([rec.pose.stamp]).chain(rec.pose.quat.iter().map(|v| v.to_bits())).collect();
            let want: Vec<u32> = (10..18).map(|i| if i == 13 { c[i].parse().unwrap() } else { hex(c[i], line) }).collect();
            assert_eq!(got, want, "{line}: the pose");
            assert_eq!(
                [rec.travelled.to_bits(), rec.pull_back.to_bits(), rec.penetrated, rec.ignore, rec.ray, rec.flags],
                [18, 19, 20, 21, 22, 23].map(|i| hex(c[i], line)),
                "{line}: the record"
            );
            let q = jobs.requests.last().unwrap();
            let got: Vec<u32> = q.from.iter().chain(q.to.iter()).map(|v| v.to_bits()).chain([q.tag, q.mask, q.ignore, u32::from(q.ignore_flag)]).collect();
            let want: Vec<u32> = (24..34).map(|i| if i == 33 { hex(c[i], line) & 0xFF } else { hex(c[i], line) }).collect();
            assert_eq!(got, want, "{line}: the request");
            rows += 1;
        }
        assert_eq!(rows, 512, "G15 rows");
    }

    /// The step takes the shooter from RuntimeOwnerGuid when it has one (`0x005312FF`), and keeps `+0x78`
    /// once set.
    #[test]
    fn step_takes_the_shooter_from_runtime_owner_guid() {
        let mut rec = RuntimeProjectile {
            pose: WeaponFrame { pos: [0.0; 3], stamp: 0, quat: [0.0, 0.0, 0.0, 1.0] },
            ray: 0,
            travelled: 0.0,
            dt_acc: 0.0,
            pull_back: 0.0,
            penetrated: 0,
            weapon: 0x4000_0002,
            ignore: 0,
            gravity_scale: 0.0,
            speed: 42.5,
            hibernation: 0.0,
            flags: PF_LAUNCHED | PF_REGISTERED,
        };
        let world = FlightWorld { gravity: [0.0, -9.0, 0.0] };
        let mut jobs = RayJobs::default();
        step(&mut rec, Some(RuntimeOwnerGuid(0x4000_0001)), 1.0 / 60.0, &world, BULLET_MASK, &mut jobs).unwrap();
        assert_eq!((rec.ignore, jobs.requests()[0].ignore, jobs.requests()[0].ignore_flag), (0x4000_0001, 0x4000_0001, 1));
        assert_eq!(rec.ray, 1, "generation 0, slot 0");
        step(&mut rec, Some(RuntimeOwnerGuid(0x4000_0009)), 1.0 / 60.0, &world, BULLET_MASK, &mut jobs).unwrap();
        assert_eq!(rec.ignore, 0x4000_0001, "+0x78 is set once");
    }

    /// A world that records every ray it is asked and hits on the second one.
    struct Recorded {
        asked: std::cell::RefCell<Vec<(Vec3, Vec3, u32, Vec<u32>, bool)>>,
    }

    impl WorldRayQuery for Recorded {
        fn cast_ray(&self, ray: &WorldRay) -> Result<Option<WorldRayHit>, String> {
            let mut asked = self.asked.borrow_mut();
            asked.push((ray.from, ray.to, ray.layer_mask, ray.ignore.to_vec(), ray.any_hit));
            Ok((asked.len() == 2).then_some(WorldRayHit {
                point: ray.to,
                normal: Vec3::Y,
                fraction: 0.5,
                owner_guid: 0x4000_0007,
                owner_kind: 1,
                owner_flag_15: false,
                link_index: 0,
                surface: [3, 4],
                surface_flag: 0,
                shape_keys: [0; 8],
            }))
        }
    }

    fn request(from: f32, ignore: u32, ignore_flag: u8) -> RayRequest {
        RayRequest { from: [from, 0.0, 0.0], to: [from, -1.0, 0.0], mask: BULLET_MASK, ignore, ignore_flag, tag: 0 }
    }

    /// The flush casts each request in slot order with its mask, no any-hit and the guid alone for flag 0
    /// (none for guid 0), keeps the results by slot, empties the queue and advances the generation, so the
    /// next submission's handle carries the new generation.
    #[test]
    fn flush_casts_every_request_in_slot_order() {
        let mut jobs = RayJobs { generation: 7, ..Default::default() };
        assert_eq!(jobs.submit(request(1.0, 0x4000_0001, 0)), 0x0007_0001);
        assert_eq!(jobs.submit(request(2.0, 0, 0)), 0x0007_0002);
        let world = Recorded { asked: Default::default() };
        jobs.flush(&world, &RuntimePhysicalLinks::new()).unwrap();
        let asked = world.asked.borrow();
        assert_eq!(
            *asked,
            [
                (Vec3::new(1.0, 0.0, 0.0), Vec3::new(1.0, -1.0, 0.0), BULLET_MASK, vec![0x4000_0001], false),
                (Vec3::new(2.0, 0.0, 0.0), Vec3::new(2.0, -1.0, 0.0), BULLET_MASK, vec![], false),
            ]
        );
        assert_eq!(jobs.results().len(), 2);
        assert_eq!(jobs.results()[0], None);
        assert_eq!(jobs.results()[1].map(|h| h.owner_guid), Some(0x4000_0007));
        assert!(jobs.requests().is_empty());
        assert_eq!(jobs.generation(), 8);
        assert_eq!(jobs.submit(request(3.0, 0, 0)), 0x0008_0001);
        let (r, hit) = jobs.slot(0x0007_0002).unwrap().expect("generation 7 is the flushed one");
        assert_eq!((*r, hit.map(|h| h.owner_guid)), (request(2.0, 0, 0), Some(0x4000_0007)));
        assert_eq!(jobs.slot(0x0006_0001), Ok(None), "an older generation is stale");
        assert_eq!(jobs.slot(0x0008_0001), Ok(None), "this generation is not flushed yet");
        assert!(jobs.slot(0x0007_0003).is_err(), "slot 3 was not filled");
    }

    /// An expanded guid (flag 1) with nothing attached under it is the list alone; one with an attached
    /// object needs the PhysicsActor filter, which the port does not hold: the flush refuses it and keeps
    /// the queue.
    #[test]
    fn flush_expands_through_the_relation() {
        let mut jobs = RayJobs::default();
        jobs.submit(request(1.0, 0x4000_0001, 1));
        let world = Recorded { asked: Default::default() };
        let mut links = RuntimePhysicalLinks::new();
        links.insert(0x4000_0009, 0x4000_000A, 0x4000_000A, mercs2_core::LinkRecord::attached_at(0, 0x4000_000A));
        jobs.flush(&world, &links).unwrap();
        assert_eq!(world.asked.borrow()[0].3, vec![0x4000_0001]);

        jobs.submit(request(1.0, 0x4000_0009, 1));
        let world = Recorded { asked: Default::default() };
        let err = jobs.flush(&world, &links).unwrap_err();
        assert!(err.contains("0x0062E540") && err.contains("0x4000000A") && err.contains("0x017BF888"), "{err}");
        assert!(world.asked.borrow().is_empty());
        assert_eq!((jobs.requests().len(), jobs.generation()), (1, 1));
    }

    fn round(ray: u32) -> RuntimeProjectile {
        RuntimeProjectile {
            pose: WeaponFrame { pos: [0.0; 3], stamp: 0, quat: [0.0, 0.0, 0.0, 1.0] },
            ray,
            travelled: 0.0,
            dt_acc: 0.0,
            pull_back: 0.0,
            penetrated: 0,
            weapon: 0,
            ignore: 0,
            gravity_scale: 0.0,
            speed: 42.5,
            hibernation: 0.0,
            flags: PF_LAUNCHED | PF_REGISTERED | PF_EVERY_FRAME,
        }
    }

    /// One frame of one round through [`projectile_pass`] on generation 7's two flushed slots (slot 1 no
    /// hit, slot 2 a body) and no watermap.
    fn pass_one(ray: u32) -> (Result<u32, String>, RuntimeProjectile) {
        let mut state = FlightState::default();
        state.jobs.generation = 7;
        state.jobs.submit(request(1.0, 0, 0));
        state.jobs.submit(request(2.0, 0, 0));
        state.jobs.flush(&Recorded { asked: Default::default() }, &RuntimePhysicalLinks::new()).unwrap();
        let mut world = World::new();
        let e = world.spawn((round(ray),));
        state.table.insert(0x4000_0001, e);
        let links = RuntimePhysicalLinks::new();
        let frame = GameplayFrame { gravity: [0.0, -9.0, 0.0], viewers: [None; MAX_VIEWERS], links: &links };
        let water = mercs2_water::WaterWorld::new();
        let got = projectile_pass(&mut world, 1.0 / 60.0, &frame, &water.waterline(), &mut state);
        let rec = *world.get::<&RuntimeProjectile>(e).unwrap();
        (got, rec)
    }

    /// A stale handle is not finished and the round steps on; a miss in play reaches the render-transform
    /// write `FUN_0052FCA0` and a body hit the object path, neither ported: each refused by name, with
    /// `+0x60` already cleared.
    #[test]
    fn a_resolved_ray_stops_at_the_unported_callees() {
        let (got, rec) = pass_one(0x0006_0001);
        assert_eq!(got, Ok(1));
        assert_eq!(rec.ray, 0x0008_0001, "the step submitted the next ray");
        let (got, rec) = pass_one(0x0007_0001);
        assert!(got.as_ref().unwrap_err().contains("FUN_0052FCA0"), "{got:?}");
        assert_eq!(rec.ray, 0);
        let (got, rec) = pass_one(0x0007_0002);
        assert!(got.as_ref().unwrap_err().contains("0x00530A03") && got.as_ref().unwrap_err().contains("0x40000007"), "{got:?}");
        assert_eq!((rec.ray, rec.flags & PF_WATER), (0, 0));
    }

    /// A water hit sets flag 4 and comes back as the water point; the game's pass refuses its continuation.
    #[test]
    fn a_water_hit_sets_flag_4() {
        let mut jobs = RayJobs { generation: 3, ..Default::default() };
        let r = RayRequest { from: [0.0, 4.0, 0.0], to: [0.0, -4.0, 0.0], mask: BULLET_MASK, ignore: 0, ignore_flag: 1, tag: 0 };
        let handle = jobs.submit(r);
        jobs.flush(&Recorded { asked: Default::default() }, &RuntimePhysicalLinks::new()).unwrap();
        let mut rec = round(handle);
        let got = resolve(&mut rec, &jobs, 0.0, &mut |p, flag| {
            assert_eq!((p, flag), ([0.0, -4.0, 0.0], 1));
            (true, Some(-1.0))
        });
        assert_eq!(got, Ok(RayResult::Water(WaterHit { point: [0.0, -1.0, 0.0], distance: 5.0 })));
        assert_eq!((rec.ray, rec.flags & PF_WATER), (0, PF_WATER));
    }

    /// The `#`-headed gate tables of the notes repo's `weapons_damage/gates/gen_g19_hit_check.py`.
    fn hit_rows(table: &str) -> impl Iterator<Item = (&str, Vec<&str>)> {
        table.lines().skip(2).map(|l| (l, l.split('\t').collect()))
    }

    /// Gate G19: [`resolve`] (and so [`RayJobs::slot`] and [`water_branch`]) against `FUN_005305E0` run
    /// from the exe's bytes from its entry to `0x005309F4` on MM's record `0x20BC9130` and job system (slot
    /// 4), the waterline query `FUN_00480440` hooked by the row's answers: stale generation, closed byte
    /// (the generator's only closed row; the port has no closed state inside the tick), flag 4, the level,
    /// 23 geometries (one with a NaN `to.y`), the first and second answers, result guid and fraction. The
    /// port makes the same queries with the same points and flags, gets the same answers, and returns the
    /// exe's verdict: return byte, water byte, `ebx`, the slot's rewritten result, `+0x60` and `+0x9C`.
    #[test]
    fn resolve_matches_fun_005305e0() {
        let table = include_str!("../gate_data/weapons/g19_hit_resolve.tsv");
        let head: Vec<&str> = table.lines().next().unwrap().split_whitespace().collect();
        let gen: u16 = head[2].parse().unwrap();
        let flags0 = hex(head[6], head[6]);
        let (mut rows, mut water, mut second) = (0, 0, 0);
        for (line, c) in hit_rows(table) {
            assert_eq!(c.len(), 27, "{line}");
            if c[0] == "closed" {
                assert_eq!(c[11], "0", "{line}");
                continue;
            }
            let f = |i: usize| hexf(c[i], line);
            let request = RayRequest { from: [f(3), f(4), f(5)], to: [f(6), f(7), f(8)], mask: BULLET_MASK, ignore: 0, ignore_flag: 1, tag: 0 };
            let hit = WorldRayHit {
                point: Vec3::new(101.5, -2.0, 202.0),
                normal: Vec3::new(0.6, 0.8, 0.0),
                fraction: f(10),
                owner_guid: hex(c[9], line),
                owner_kind: 0,
                owner_flag_15: false,
                link_index: 0,
                surface: [4, 3],
                surface_flag: 2,
                shape_keys: [0; 8],
            };
            let jobs = RayJobs { generation: gen, flushed: vec![request; 5], results: vec![Some(hit); 5], requests: Vec::new() };
            let mut rec = round(((u32::from(if c[0] == "stale-gen" { gen } else { gen.wrapping_sub(1) })) << 16) | 5);
            rec.flags = flags0 | hex(c[1], line);
            let calls: Vec<Vec<u32>> = if c[26] == "-" {
                Vec::new()
            } else {
                c[26].split(';').map(|q| q.split(',').map(|v| if v.starts_with("0x") { hex(v, line) } else { v.parse().unwrap() }).collect()).collect()
            };
            let mut asked = 0;
            let got = resolve(&mut rec, &jobs, f(2), &mut |p, flag| {
                let q = &calls[asked];
                asked += 1;
                assert_eq!((p.map(f32::to_bits), u32::from(flag)), ([q[0], q[1], q[2]], q[3]), "{line}: query {asked}");
                (q[4] == 1, (q[5] == 1).then_some(f32::from_bits(q[6])))
            })
            .unwrap_or_else(|e| panic!("{line}: {e}"));
            assert_eq!(asked, calls.len(), "{line}: the queries");
            assert_eq!([rec.ray, rec.flags], [hex(c[24], line), hex(c[25], line)], "{line}: the record");
            match got {
                RayResult::Stale => assert_eq!(c[11], "0", "{line}"),
                RayResult::Water(w) => {
                    // ebx, normal 3, pos 3, fraction, shape key, the u16's low byte, guid
                    let exe: Vec<u32> = (13..24).map(|i| if i == 22 { hex(c[i], line) & 0xFF } else { hex(c[i], line) }).collect();
                    let mut want: Vec<u32> = vec![WaterHit::SURFACE_KEY];
                    want.extend(WaterHit::NORMAL.iter().chain(w.point.iter()).chain([w.distance].iter()).map(|v| v.to_bits()));
                    want.extend([WaterHit::SHAPE_KEY, 0, 0]);
                    assert_eq!((c[11], c[12], exe), ("1", "1", want), "{line}: the water hit");
                    water += 1;
                    second += usize::from(calls.len() == 2);
                }
                RayResult::Miss => panic!("{line}: every gate slot holds a result"),
                RayResult::Object(h) => {
                    assert_eq!((c[11], c[12], hex(c[13], line)), ("1", "0", 0), "{line}: no water");
                    assert_eq!(h.owner_guid, hex(c[9], line));
                    let slot: Vec<u32> = (14..24).map(|i| hex(c[i], line)).collect();
                    let mut want: Vec<u32> = [0.6f32, 0.8, 0.0, 101.5, -2.0, 202.0].map(f32::to_bits).to_vec();
                    want.extend([hex(c[10], line), 0x0003_0004, 0x0102, hex(c[9], line)]);
                    assert_eq!(slot, want, "{line}: the slot is as written");
                }
            }
            rows += 1;
        }
        assert_eq!((rows, water, second), (1464, 63, 10), "G19 rows, water hits, water hits through the second query");
    }

    /// Gate G20: [`check`] against `FUN_00530FA0` run from the exe's bytes on MM's record `0x20BC9130` (+0x88
    /// 0, so the bounds are the world box), the resolve `FUN_005305E0` hooked by the row's outcome on both
    /// sides, the VM render write `FUN_0052FCA0` and pose fetch `FUN_0052FE70` logged: the result, the
    /// callees reached, `+0x6C`, `+0x70`, `+0x60` and `+0x9C`, bit for bit.
    #[test]
    fn check_matches_fun_00530fa0() {
        let table = include_str!("../gate_data/weapons/g20_hit_check.tsv");
        let head: Vec<&str> = table.lines().next().unwrap().split_whitespace().collect();
        let flags0 = hex(head[2], head[2]);
        let quat = [hexf(head[6], head[6]), hexf(head[7], head[7]), hexf(head[8], head[8]), hexf(head[9], head[9])];
        let mut rows = 0;
        for (line, c) in hit_rows(table) {
            assert_eq!(c.len(), 15, "{line}");
            let mut rec = round(hex(c[0], line));
            rec.flags = flags0;
            rec.pose = WeaponFrame { pos: [hexf(c[6], line), hexf(c[7], line), hexf(c[8], line)], stamp: head[4].parse().unwrap(), quat };
            let calls_cell = std::cell::RefCell::new(Vec::new());
            let outcome = match c[1] {
                "stale" => None,
                "miss" => Some(HitOutcome::Miss),
                "stop" => Some(HitOutcome::Stop),
                _ => Some(HitOutcome::PassThrough { guid: hex(c[2], line), pos: [hexf(c[3], line), hexf(c[4], line), hexf(c[5], line)] }),
            };
            let got = check(
                &mut rec,
                &[None; MAX_VIEWERS],
                |r| {
                    calls_cell.borrow_mut().push("R");
                    r.ray = 0;
                    Ok(outcome)
                },
                |_| {
                    calls_cell.borrow_mut().push("W");
                    Ok(())
                },
            )
            .unwrap_or_else(|e| panic!("{line}: {e}"));
            let mut calls = calls_cell.into_inner();
            if matches!(outcome, Some(HitOutcome::PassThrough { .. })) && calls.contains(&"W") {
                calls.push("P");
            }
            let calls = if calls.is_empty() { "-".to_string() } else { calls.join(",") };
            assert_eq!((u8::from(got).to_string(), calls), (c[9].to_string(), c[10].to_string()), "{line}");
            assert_eq!([rec.pull_back.to_bits(), rec.penetrated, rec.ray, rec.flags], [11, 12, 13, 14].map(|i| hex(c[i], line)), "{line}: the record");
            rows += 1;
        }
        assert_eq!(rows, 42, "G20 rows");
    }

    /// `[0x00ED56FC]` from `0x005329E9`–`0x00532A30`: with no watermap, `[0x00BEB658]` (`0xC61C4000` in
    /// the exe); with the mid-mission capture's watermap `+0x5C` (`0x43A2A0C7`) and `[0x00D6AF10]`
    /// (`0x3F4D5CF9`), the captured `0x43A30775` (`mercs2_probe dump-read`); a map with no `watr` tail fails.
    #[test]
    fn the_water_level_is_the_captured_one() {
        let none = mercs2_water::WaterWorld::new();
        assert_eq!(water_level(&none.waterline()).unwrap().to_bits(), 0xC61C_4000);
        assert_eq!(mercs2_water::WaveTable::shared().offset.to_bits(), 0x3F4D_5CF9);
        let words: [u32; 11] = [5, 1, 1, 32.0f32.to_bits(), 0, 0x43A2_A0C7, 64.0f32.to_bits(), 1, 1, 0, 0];
        let mut watr: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        watr.extend([0u8; 4 + 3 + 2]); // Layer 0 (one f32), Layers 1–3 (one byte each), the coarse u16
        let map = mercs2_water::Watermap::from_watr_bytes(&watr).unwrap_or_else(|e| panic!("watr: {e:?}"));
        let line = mercs2_water::Waterline { watermap: Some(&map), ..none.waterline() };
        assert_eq!(water_level(&line).unwrap().to_bits(), 0x43A3_0775);
        let built = mercs2_water::Watermap::uniform(5, 32.0, 0.0, true);
        assert!(water_level(&mercs2_water::Waterline { watermap: Some(&built), ..none.waterline() }).is_err());
    }

    /// A blast placed on a victim damages it through the explosion pass and emits one Explosion impact
    /// facing world-up.
    #[test]
    fn explosion_damages_and_emits_one_explosion_impact() {
        use crate::impact::ImpactKind;
        let mut world = World::new();
        let mut bus = EventBus::new();
        let owner = world.spawn(());
        let victim = world.spawn((Transform::from_translation(Vec3::new(0.0, 0.0, 1.0)), Health::new(100.0)));
        let stats = ExplosiveStats { radius: 5.0, max_force: 10.0, damage: 60.0, min_force_falloff: 0.0 };
        world.spawn((RuntimeExplosion::new(Some(owner), Vec3::new(0.0, 0.0, 1.0), stats, DamageKey::Explosion),));
        let mut impacts = Vec::new();
        let applied = explosion_system_impacts(&mut world, 1.0 / 60.0, &mut bus, Some(&NoPhysics), &mut impacts);
        assert_eq!(applied, 1);
        assert!(world.get::<&Health>(victim).unwrap().cur < 100.0);
        assert_eq!(impacts.len(), 1);
        assert_eq!(impacts[0].kind, ImpactKind::Explosion);
        assert_eq!(impacts[0].normal, Vec3::Y);
    }
}
