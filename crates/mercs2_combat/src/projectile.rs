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

use mercs2_core::hibernation::{any_viewer_within, Viewer, MAX_VIEWERS};
use mercs2_core::{RuntimePhysicalLinks, WorldRay, WorldRayHit, WorldRayQuery};

use crate::components::{
    DamageKeyComponent, RuntimeFlightNoise, RuntimeOwnerGuid, RuntimeProjectile, WeaponFrame, DEFAULT_DAMAGE_KEY, PF_DYING,
    PF_EVERY_FRAME, PF_FLIGHT_NOISE, PF_HALF_RATE, PF_HERO, PF_LAUNCHED, PF_OUT, PF_PARITY, PF_REGISTERED, PF_SKIP,
    PF_TRACER, PF_WATER,
};
use crate::damage::{DamageHost, DamageMessage, ModifierMatrix};
use crate::impact::Impact;
use crate::round_spawn::{resolve as resolve_row, RoundHost, SceneHost};
use crate::stats::ProjectilePhysics;

/// `[0x00DFDCCC]`: the longest sub-step of [`integrate`], `0x3DA3D70A`.
const SUB_STEP: f32 = f32::from_bits(0x3DA3_D70A);
/// `[0x00DFCB9C]`: the up axis of the gravity branch's look-at.
pub(crate) const UP: [f32; 3] = [0.0, 1.0, 0.0];
/// `[0x00B92874]`.
const TWO: f32 = 2.0;
/// `[0x00B9B664]`.
pub(crate) const ONE: f32 = 1.0;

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

/// What [`integrate`] and [`step`] read from the world: the Havok world's gravity
/// (`[[[0x0117504C]+0x23C]+0x10]`) and the step's ray mask ([`BULLET_MASK`], or [`BULLET_MASK_CD`] when
/// `[[0x01176018]+0xCD]` is set, `0x00531313`–`0x00531327`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlightWorld {
    pub gravity: [f32; 3],
    pub mask: u32,
}

/// What [`integrate`] hands back: the distance flown (the sum of speed·h over the sub-steps, `xmm0`) and
/// whether a sub-step left the world box (the caller's `rec+0x9C |= 2`, `0x0052FB60`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Flown {
    pub distance: f32,
    pub out_of_world: bool,
}

/// A round's flight noise for one step: its RuntimeFlightNoise row, which the sub-steps write, and the random vectors they
/// take (`FUN_006C2000`, each component in [-1, 1)), drawn by the caller, one per sub-step ([`Noise::sub_steps`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Noise {
    pub row: RuntimeFlightNoise,
    pub vectors: std::collections::VecDeque<[f32; 3]>,
}

impl Noise {
    /// How many sub-steps [`integrate`] makes of `dt`, unless the round leaves the world box in one.
    pub fn sub_steps(dt: f32) -> usize {
        let (mut n, mut remaining) = (0, dt);
        while remaining > 0.0 {
            remaining -= if SUB_STEP > remaining { remaining } else { SUB_STEP };
            n += 1;
        }
        n
    }

    /// `0x0052F553`–`0x0052F791`: the rotation `q` after a sub-step of `h` seconds, turned in its own axes
    /// (`FUN_00824C00`) by the angles ([`mercs2_core::sine::euler`], `FUN_00823370`):
    /// - mode 0 (not SelfCorrecting): the row's offset, the same each sub-step, whatever `h`;
    /// - else `d = random · amplitude · (h · 0.5)`, `k = clamp(rate · h, −1, 1)`, and the turn `d − (offset − d) · k`, which
    ///   the offset then takes up.
    fn turn(&mut self, q: [f32; 4], h: f32) -> Result<[f32; 4], String> {
        let row = &mut self.row;
        let angles = if row.mode == 0 {
            row.offset
        } else {
            let r = self.vectors.pop_front().ok_or("FUN_0052F450 0x0052F5DC: a sub-step of flight noise has no random vector drawn for it")?;
            let half = h * 0.5;
            let d = [r[0] * row.amplitude[0] * half, r[1] * row.amplitude[1] * half, r[2] * row.amplitude[2] * half];
            let rate = row.rate * h;
            let k = if -1.0 > rate {
                -1.0
            } else if rate > ONE {
                ONE
            } else {
                rate
            };
            let turn = [0, 1, 2].map(|i| d[i] - (row.offset[i] - d[i]) * k);
            row.offset = [0, 1, 2].map(|i| row.offset[i] + turn[i]);
            turn
        };
        let [ax, ay, az, aw] = mercs2_core::sine::euler(angles);
        let [x, y, z, w] = q;
        Ok([
            ax * w + x * aw - z * ay + az * y,
            z * ax + ay * w + y * aw - az * x,
            z * aw - y * ax + ay * x + az * w,
            w * aw - x * ax - y * ay - z * az,
        ])
    }
}

/// The forward axis of a quaternion as the exe writes it: `s = 2 / (((x² + y²) + z²) + w²)`,
/// `(y·(w·s) + x·(z·s), y·(z·s) − x·(w·s), (w·(w·s) + z·(z·s)) − 1)`.
pub fn forward(q: [f32; 4]) -> [f32; 3] {
    let [qx, qy, qz, qw] = q;
    let s = TWO / (((qx * qx + qy * qy) + qz * qz) + qw * qw);
    let (zs, ws) = (qz * s, qw * s);
    [qy * ws + qx * zs, qy * zs - qx * ws, (qw * ws + qz * zs) - ONE]
}

/// The world-box test of `FUN_0052F450` and `FUN_00530340`: `max >= p` then `p >= min` on each axis
/// (`comiss`, so a NaN is outside).
pub(crate) fn inside_box(p: [f32; 3]) -> bool {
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
/// A record with FlightNoise (flag `0x20`) is turned at the head of each sub-step ([`Noise::turn`], `0x0052F553`–
/// `0x0052F791`). A `dt` that is not above 0 flies nothing.
pub fn integrate(gravity_scale: f32, speed: f32, mut noise: Option<&mut Noise>, dt: f32, pose: &mut WeaponFrame, world: &FlightWorld) -> Result<Flown, String> {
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
        if let Some(noise) = noise.as_deref_mut() {
            q = noise.turn(q, h)?;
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

/// `FUN_0052F320` (`eax` = the point, stack: the radius): whether a point is inside the world box and, for a
/// radius above 0 (`comiss; jbe`, so a NaN skips it), some active viewer is within the radius (`0x00517150`).
/// The exe calls it from the flight-noise setup of `FUN_00531CC0` (`0x005325AA`).
pub fn point_in_play(p: [f32; 3], radius: f32, viewers: &[Option<Viewer>; MAX_VIEWERS]) -> bool {
    inside_box(p) && (radius.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) || any_viewer_within(viewers, p, radius))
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
    extras: Vec<(usize, RaySlotExtra)>,
    flushed_extras: Vec<(usize, RaySlotExtra)>,
}

/// The words of a job slot that a [`RayRequest`] does not carry. Both are 0 for a request submitted without them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RaySlotExtra {
    /// `+0x78`, the third argument of `FUN_00409640`: the submitter's own word, read back from the flushed slot.
    pub word: u32,
    /// `+0x20`: a second guid to ignore, with its flag `+0x2A` set (it is expanded as the first is). The lock-on ray of
    /// `FUN_0052D350` names its target here.
    pub second_ignore: u32,
}

impl RayJobs {
    /// Queue `request` (`FUN_00409640`) and return its handle.
    pub fn submit(&mut self, request: RayRequest) -> u32 {
        self.requests.push(request);
        (u32::from(self.generation) << 16) | self.requests.len() as u32
    }

    /// [`submit`](Self::submit) with the slot's other words.
    pub fn submit_with(&mut self, request: RayRequest, extra: RaySlotExtra) -> u32 {
        self.extras.push((self.requests.len(), extra));
        self.submit(request)
    }

    /// The other words of the flushed slot `handle` names (its low 16 bits less 1).
    pub fn extra(&self, handle: u32) -> RaySlotExtra {
        let slot = (handle & 0xFFFF) as usize;
        self.flushed_extras.iter().find(|(s, _)| s + 1 == slot).map_or_else(RaySlotExtra::default, |(_, e)| *e)
    }

    /// This generation's requests with their other words, in submission order.
    pub fn submitted(&self) -> impl Iterator<Item = (&RayRequest, RaySlotExtra)> {
        self.requests.iter().enumerate().map(|(slot, r)| {
            (r, self.extras.iter().find(|(s, _)| *s == slot).map_or_else(RaySlotExtra::default, |(_, e)| *e))
        })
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
    pub fn flush(&mut self, rays: &dyn WorldRayQuery, links: &RuntimePhysicalLinks, actors: &dyn PhysicsActorRows) -> Result<(), String> {
        let mut results = Vec::with_capacity(self.requests.len());
        for (slot, r) in self.requests.iter().enumerate() {
            let mut ignore = ignore_list(r, links, actors)?;
            // The builder's second guid (slot `+0x20`, the body at `0x0248CDA3`): appended to the list, expanded
            // as the first is when its flag `+0x2A` is set. A full list takes nothing (`0x0248CDAD`), and the
            // expansion stops where the list is full (`0x0248CDF7`).
            let second = self.extras.iter().find(|(s, _)| *s == slot).map_or(0, |(_, e)| e.second_ignore);
            if second != 0 && ignore.len() < IGNORE_CAP {
                ignore.extend(ignore_list(&RayRequest { ignore: second, ignore_flag: 1, ..*r }, links, actors)?);
                ignore.truncate(IGNORE_CAP);
            }
            let ray = WorldRay { from: Vec3::from(r.from), to: Vec3::from(r.to), layer_mask: r.mask, ignore: &ignore, any_hit: false };
            results.push(rays.cast_ray(&ray).map_err(|e| format!("0x004093E0: ray slot {slot} of generation {}: {e}", self.generation))?);
        }
        self.results = results;
        self.flushed = std::mem::take(&mut self.requests);
        self.flushed_extras = std::mem::take(&mut self.extras);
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

/// The size of one slot of the world-ray queue's job array (`0x74` bytes: the request `+0x00..+0x2C`, the result `+0x2C..+0x70`).
pub const RAY_SLOT_SIZE: usize = 0x74;

/// `FUN_00408A50(ecx = slot)`: the slot of the world-ray queue set to its empty state. The request half's guid words
/// `+0x18`, `+0x1C`, `+0x20`, `+0x24` and bytes `+0x28`, `+0x29`, `+0x2A` become 0; the result half becomes a ray that
/// found nothing: `+0x2C` = 0, `+0x30` = `-FLT_MAX` (`0xFF7FFFFF`, the dword at `0x00BEAA50`), `+0x34` = `+FLT_MAX`
/// (`0x7F7FFFFF`, at `0x00BEA9AC`), `+0x38`/`+0x3C`/`+0x40` = the zero vector at `0x011766F0..F8` (no code writes it),
/// the flag byte `+0x44` loses its low three bits (`and 0xFB` then `and 0xF8`), and `+0x64` and `+0x66` (words), `+0x68`
/// (byte) and `+0x70` (dword) become 0. Every other byte of the slot stays.
pub fn reset_ray_slot(slot: &mut [u8; RAY_SLOT_SIZE]) {
    const NEG_FLT_MAX: u32 = 0xFF7F_FFFF;
    const POS_FLT_MAX: u32 = 0x7F7F_FFFF;
    slot[0x18..0x28].fill(0);
    slot[0x28..0x2B].fill(0);
    slot[0x2C..0x30].fill(0);
    slot[0x30..0x34].copy_from_slice(&NEG_FLT_MAX.to_le_bytes());
    slot[0x34..0x38].copy_from_slice(&POS_FLT_MAX.to_le_bytes());
    slot[0x38..0x44].fill(0);
    slot[0x44] &= 0xF8;
    slot[0x64..0x69].fill(0);
    slot[0x70..0x74].fill(0);
}

/// The size of the world-ray record `FUN_00409510` copies (`0x30` bytes: the hit `+0x00..+0x2C` and the float at `+0x2C`).
pub const RAY_RECORD_SIZE: usize = 0x30;

/// `FUN_00409510(ecx = source, eax = destination)`: the world-ray record copied. The floats at `+0x00`, `+0x04`, `+0x08`,
/// `+0x0C`, `+0x10`, `+0x14`, `+0x18` and `+0x2C` go through x87 `fld` / `fstp` (`0x00409510`..`0x00409555`), which turns a
/// signalling NaN into the quiet NaN with the same payload; the dwords at `+0x1C`, `+0x24`, `+0x28` and the word at `+0x20`
/// are moved as they are, and the word at `+0x22` is not copied (the destination keeps its bytes there).
pub fn copy_ray_record(src: &[u8; RAY_RECORD_SIZE], dst: &mut [u8; RAY_RECORD_SIZE]) {
    const FLOATS: [usize; 8] = [0x00, 0x04, 0x08, 0x0C, 0x10, 0x14, 0x18, 0x2C];
    const QUIET: u32 = 0x0040_0000;
    for at in FLOATS {
        let bits = u32::from_le_bytes([src[at], src[at + 1], src[at + 2], src[at + 3]]);
        let is_nan = bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0;
        dst[at..at + 4].copy_from_slice(&(if is_nan { bits | QUIET } else { bits }).to_le_bytes());
    }
    dst[0x1C..0x20].copy_from_slice(&src[0x1C..0x20]);
    dst[0x20..0x22].copy_from_slice(&src[0x20..0x22]);
    dst[0x24..0x2C].copy_from_slice(&src[0x24..0x2C]);
}

/// A request's ignore list as the builder `0x0040AA80` (pc-v11 `0x024E6480`) fills it: empty, then the guid
/// `+0x1C` when it is not 0, alone when the flag `+0x29` is 0. With the flag set the guid is expanded by
/// `0x0062E540` (PS3 `FUN_001BC448` → `FUN_001BC298`): itself, then each object attached under it in
/// RuntimePhysicalLink `0x00DF9110` (in its walk order, [`RuntimePhysicalLinks::attached_under`]) that holds a
/// PhysicsActor `0x017BF888` row with an object (`FUN_0010B408`, [`PhysicsActorRows`]). The list holds at most 64
/// keys, itself counted: one more makes the expander (`0x024723A0`, slot `0x0062E620`) answer -1, and the builder
/// then sets the count to 64 (`0x0248CCF6`), so the first 64 stay. An object with nothing attached under it is the
/// list alone. The heroes of both captures carry their weapons attached under them, each with a row
/// (`handoff/parity/ws-weapons47/hero_links.txt`).
fn ignore_list(r: &RayRequest, links: &RuntimePhysicalLinks, actors: &dyn PhysicsActorRows) -> Result<Vec<u32>, String> {
    if r.ignore == 0 {
        return Ok(Vec::new());
    }
    if r.ignore_flag == 0 {
        return Ok(vec![r.ignore]);
    }
    let mut list = vec![r.ignore];
    for child in links.attached_under(r.ignore) {
        if child == 0 || !actors.holds_actor(child)? {
            continue;
        }
        if list.len() >= IGNORE_CAP {
            break;
        }
        list.push(child);
    }
    Ok(list)
}

/// The ignore list's capacity (`0x0040AA80`'s buffer as the expander is given it, 64 keys).
const IGNORE_CAP: usize = 64;

/// Whether a key holds a PhysicsActor (`0x017BF888`) row with an object (PS3 `FUN_0010B408`), which the ray ignore
/// list's expander asks of each attached object ([`ignore_list`]). An answer the port cannot give is an error.
pub trait PhysicsActorRows: std::fmt::Debug {
    fn holds_actor(&self, key: u32) -> Result<bool, String>;
}

/// The answer of a world with no PhysicsActor rows known to the port (no streaming world): every question is an error.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoPhysicsActorRows;

impl PhysicsActorRows for NoPhysicsActorRows {
    fn holds_actor(&self, key: u32) -> Result<bool, String> {
        Err(format!("0x0062E540: whether 0x{key:08X} holds a PhysicsActor 0x017BF888 row (FUN_0010B408): no world that knows the rows is attached"))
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
/// The remove's rule holds on PC: G10's walk runs remove rounds through the destroy `0x004723C0` from the bytes
/// (a cluster across the wrap and past another key) and the slots after match, records moving with their keys.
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

    /// `guid`'s entity, if it is in the table (`FUN_005857E0` on `0x017BED48`).
    pub fn entity(&self, guid: u32) -> Option<Entity> {
        let s = self.probe(guid);
        if self.slots[s] == guid {
            self.entities[s]
        } else {
            None
        }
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
/// `0x00532910`, which decides whether the round leaves the container.
pub trait FlightCalls {
    fn check(&mut self, world: &mut World, entity: Entity, guid: u32) -> Result<bool, String>;
    fn bounds(&mut self, world: &mut World, entity: Entity, guid: u32) -> Result<(), String>;
    fn step(&mut self, world: &mut World, entity: Entity, guid: u32, dt: f32) -> Result<(), String>;
    fn destroy(&mut self, world: &mut World, table: &mut ProjectileTable, entity: Entity, guid: u32) -> Result<(), String>;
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
/// A destroyed round is not counted, and the walk goes on from the next slot. The destroy takes a round out of
/// `table` only when it deletes it: a round the pool takes back keeps its record
/// ([`crate::round_spawn::destroy_round`]). The remove's backward shift then moves later entries of the round's
/// cluster: one that lands at or before the walk's slot is not reached this frame, one that crosses the wrap
/// behind it is reached again (G10's walk runs, the destroy run from the bytes). Returns the count `[0x01175DF4]`
/// of rounds that were processed and kept.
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
        // A finished round (a hit that stops, or a round out of the world) is not destroyed here: the exe's schedule
        // destroys only a round that is not finished and has PF_OUT (`0x00532B55`). A stopped round is stepped again
        // the next frame, its cast handle having been cleared by its resolve (`0x00530640`).
        if !finished && record(world, e, guid)?.flags & PF_OUT != 0 {
            calls.destroy(world, table, e, guid)?;
            continue;
        }
        count += 1;
    }
    Ok(count)
}

/// `FUN_0052FE70(rec, &p2)` with `eax` = `&p1`: a round's two poses. Its first instruction jumps through
/// `[0x02454F60]`: `0x00501E9D` in the mid-mission capture, plain x86 that tests the record's flag 8 and jumps
/// back to `0x0052FE7F`. The new-game capture (and the exe file) hold `0x024B9F50` there, a SecuROM first-call
/// stub (`push 0x024B9F5A; call 0x01AAFF10`, the VM entry `0x02A30000`): run from that capture's bytes it writes
/// `0x00501E9D` into the slot and enters it with every register, the flags, the x87 stack and the stack as the
/// jump left them, so both captures run the same path (doc-updates `weapons_damage/gates/probe_pose_slot.py`,
/// the same under three cpuid answers). `old` is what `p1` and `p2` hold at `+0x0C` before the call, which it reads (`0x0052FF75`,
/// `0x0052FFB1`); the frame is `FUN_00434F80` on `guid`'s SceneObject
/// ([`SceneHost::scene_frame`]): the record's handle `+0x30` is
/// the SceneObject container `0x017C02D8` with the round's own guid at `+0x34` (`0x0052FBFB`–`0x0052FC02`),
/// refreshed through `FUN_005857E0` when the container's generation moved. A round with no SceneObject
/// reads through a null row in `FUN_00434F80`: the host refuses it.
///
/// - Without a tracer (`0x0052FF4E`): the frame is `FUN_00434F10`'s (the word at `+0x0C`, or 1 for 0, plus
///   1); `p1` takes it and `p2` takes `p1`, each the way [`copy_frame`](crate::round_spawn::copy_frame) copies
///   (positions through the x87 stack, rotations by `movq`, counter `max(old, source) + 1`).
/// - With a tracer (flag 8, `0x0052FE8E`): `p1` takes the RuntimeFakeProjectile row's frame at `+0x04`
///   ([`FakeProjectileRow::placed`](crate::round_spawn::FakeProjectileRow::placed) through
///   [`SceneHost::fake_row`], read first; no row is the read through null at `0x0052FEAA`), and `p2` takes
///   `FUN_00434F10`'s frame, each the same way.
pub fn pose_fetch<H: SceneHost + ?Sized>(host: &H, guid: u32, flags: u32, old: (u32, u32)) -> Result<(WeaponFrame, WeaponFrame), String> {
    if flags & PF_TRACER != 0 {
        let a = crate::round_spawn::tracer_row(host, guid, "FUN_0052FE70 0x0052FEAA")?.placed;
        let mut p1 = WeaponFrame { stamp: old.0, ..a };
        crate::round_spawn::copy_frame(&mut p1, &a);
        let mut frame = host.scene_frame(guid)?;
        frame.stamp = frame.stamp.max(1).wrapping_add(1);
        let mut p2 = WeaponFrame { stamp: old.1, ..frame };
        crate::round_spawn::copy_frame(&mut p2, &frame);
        return Ok((p1, p2));
    }
    let mut frame = host.scene_frame(guid)?;
    frame.stamp = frame.stamp.max(1).wrapping_add(1);
    let mut p1 = WeaponFrame { stamp: old.0, ..frame };
    crate::round_spawn::copy_frame(&mut p1, &frame);
    let mut p2 = WeaponFrame { stamp: old.1, ..p1 };
    crate::round_spawn::copy_frame(&mut p2, &p1);
    Ok((p1, p2))
}

/// `FUN_005300E0(rec, &p2)` with `ecx` = the record and `eax` = `&p1`: the record's two poses. `old` is what
/// `p1` and `p2` hold at `+0x0C` before the call, which it reads (`0x0053018E`, `0x005301C9`).
///
/// - Without a tracer (`0x0053018B`): `p1` takes the record's pose (`+0x40`) and `p2` takes `p1`, each the way
///   [`copy_frame`](crate::round_spawn::copy_frame) copies (positions through the x87 stack, rotations by
///   `movq`, counter `max(old, source) + 1`).
/// - With a tracer (flag 8, `0x005300F8`): `p1` takes `guid`'s RuntimeFakeProjectile row's frame at `+0x24`
///   ([`FakeProjectileRow::recorded`](crate::round_spawn::FakeProjectileRow::recorded) through
///   [`SceneHost::fake_row`]; no row is the read through null at `0x00530114`), and `p2` the record's pose,
///   each the same way.
pub fn record_poses<H: SceneHost + ?Sized>(
    host: &H,
    guid: u32,
    rec: &RuntimeProjectile,
    old: (u32, u32),
) -> Result<(WeaponFrame, WeaponFrame), String> {
    if rec.flags & PF_TRACER != 0 {
        let b = crate::round_spawn::tracer_row(host, guid, "FUN_005300E0 0x00530114")?.recorded;
        let mut p1 = WeaponFrame { stamp: old.0, ..b };
        crate::round_spawn::copy_frame(&mut p1, &b);
        let mut p2 = WeaponFrame { stamp: old.1, ..rec.pose };
        crate::round_spawn::copy_frame(&mut p2, &rec.pose);
        return Ok((p1, p2));
    }
    let mut p1 = WeaponFrame { stamp: old.0, ..rec.pose };
    crate::round_spawn::copy_frame(&mut p1, &rec.pose);
    let mut p2 = WeaponFrame { stamp: old.1, ..p1 };
    crate::round_spawn::copy_frame(&mut p2, &p1);
    Ok((p1, p2))
}

/// `FUN_0052FCA0` (`esi` = the record): the round's render-transform write. Its first instruction jumps
/// through `[0x0245E4F0]`, `0x028F6000` in both captures: plain x86 in `.securom`.
///
/// 1. [`record_poses`]. Their old counters are that code's own stack (`[esp+0x14]` and `[esp+0x34]` after its
///    `push edi`), which it never writes: the port holds 0 (retail defect catalog 42).
/// 2. With flag `0x2000` (`0x028F601D`): the jump computed as `[0x0245A690] − [0x00649B90]` (`clc; sbb`), which
///    is `0x0052FDD0` in both captures: [`place_flight`](crate::round_spawn::place_flight) with `p1` and `p2`.
/// 3. Otherwise (`0x028F6067`): SetTransform `FUN_006658B0` on the round's SceneObject guid (`+0x34`, the
///    round's own) with `p1` ([`SceneHost::set_transform`]).
pub fn render<H: SceneHost + ?Sized>(rec: &RuntimeProjectile, guid: u32, host: &mut H) -> Result<(), String> {
    let (p1, p2) = record_poses(&*host, guid, rec, (0, 0))?;
    if rec.flags & PF_HALF_RATE != 0 {
        crate::round_spawn::place_flight(host, guid, rec.flags, &rec.linked, &p1, &p2)
    } else {
        host.set_transform(guid, &p1)
    }
}

/// `FUN_005310C0(guid, dt)` (`eax` = the record): one step of a round, submitting its next ray. `scene`
/// holds `guid`'s SceneObject frame [`pose_fetch`] reads.
///
/// 1. The two poses of [`pose_fetch`]: `p1` (`[esp+0x38]`, `eax`) and `p2` (`[esp+0x18]`, the stack
///    argument), from the round's SceneObject, or with a tracer `p1` from its RuntimeFakeProjectile row's
///    frame A. Their old counters are the step's own stack, `[esp+0x44]` and `[esp+0x24]`, which it never
///    writes: the port holds 0 there (retail defect catalog 40).
/// 2. `from` = `p1`'s position, pulled back along [`forward`] by `+0x6C` when that is above 0
///    (`comiss; jbe`), then `+0x6C = 0` (`0x005310E6`–`0x005311CC`).
/// 3. [`integrate`] `p1` through `dt` (flag 2 when it leaves the world box), then `p2` moved along the
///    [`forward`] of its own rotation by the distance flown (`0x00531202`–`0x005312BE`).
/// 4. `FUN_0052FFF0` with `eax` = `p1`, the stack `p2` ([`record_write`](crate::round_spawn::record_write),
///    `0x005312C4`): without a tracer the record's pose takes `p1`; with one, frame B of the row takes `p1`
///    and the record's pose `p2` (positions through the x87 stack, counters `max(dst, src) + 1`).
/// 5. `+0x64 += distance`.
/// 6. The ignore guid: `+0x70` with flag 0 after a pass-through, else `+0x78` with flag 1, `+0x78`
///    first set from the round's RuntimeOwnerGuid when that is non-zero, else from `+0x74`
///    (`0x005312E7`–`0x00531308`).
/// 7. A ray request from `from` to `p1`'s new position (`ecx` = `[esp+0x4C]` at `0x0053133D`) with the mask
///    (`FUN_00409560`, tag 0); `+0x60` = the handle, `+0x70 = 0`.
pub fn step<H: SceneHost + ?Sized>(
    rec: &mut RuntimeProjectile,
    guid: u32,
    owner: Option<RuntimeOwnerGuid>,
    noise: Option<&mut Noise>,
    dt: f32,
    world: &FlightWorld,
    jobs: &mut RayJobs,
    scene: &mut H,
) -> Result<(), String> {
    let (mut p1, mut p2) = pose_fetch(&*scene, guid, rec.flags, (0, 0)).map_err(|e| format!("FUN_005310C0 0x005310D1: {e}"))?;
    let mut from = p1.pos;
    if rec.pull_back > 0.0 {
        let fwd = forward(p1.quat);
        let d = rec.pull_back;
        from = [p1.pos[0] - fwd[0] * d, p1.pos[1] - fwd[1] * d, p1.pos[2] - fwd[2] * d];
        rec.pull_back = 0.0;
    }
    let flown = integrate(rec.gravity_scale, rec.speed, noise, dt, &mut p1, world)?;
    if flown.out_of_world {
        rec.flags |= PF_OUT;
    }
    let (fwd, d) = (forward(p2.quat), flown.distance);
    p2.pos = [p2.pos[0] + fwd[0] * d, p2.pos[1] + fwd[1] * d, p2.pos[2] + fwd[2] * d];
    crate::round_spawn::record_write(scene, guid, rec.flags, &mut rec.pose, &p1, &p2).map_err(|e| format!("FUN_005310C0 0x005312C4: {e}"))?;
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
    rec.ray = jobs.submit(RayRequest { from, to: p1.pos, mask: world.mask, ignore, ignore_flag, tag: 0 });
    rec.penetrated = 0;
    Ok(())
}

/// What the weapon tick reads from the rest of the game each frame.
#[derive(Clone, Copy, Debug)]
pub struct GameplayFrame<'a> {
    /// The Havok world's gravity, `[[[0x0117504C]+0x23C]+0x10]`.
    pub gravity: [f32; 3],
    /// The hibernation viewers, the table at `0x0179C800` with its active bytes at `0x0179C830`.
    pub viewers: [Option<Viewer>; MAX_VIEWERS],
    /// The RuntimePhysicalLink relation `0x00DF9110` the rays' ignore lists expand through.
    pub links: &'a std::cell::RefCell<RuntimePhysicalLinks>,
    /// The PhysicsActor rows the ignore lists' expansion keeps attached objects by ([`PhysicsActorRows`]).
    pub actors: &'a dyn PhysicsActorRows,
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
    /// The hit messages the rounds posted since the caller last took them (the post `0x00532D60`): the caller puts them on
    /// its hit ring (`0x0117D028`), whose damage consumer (bit 2, handle `[0x01532FC0]`) hands its records to [`hit_pass`].
    pub hits: Vec<HitMessage>,
    /// The kill queue `FUN_0042BE60` pushes to, drained by pass E (`0x0051D210`).
    pub kills: Vec<crate::round_spawn::KillRecord>,
    /// The round spawn's pool and counters ([`crate::round_spawn::spawn_round`]).
    pub spawn: crate::round_spawn::RoundSpawn,
    /// The new rounds the fire pass asked for this step, whose rows [`crate::round_spawn::finish_pending_rounds`] builds
    /// once their spawn workers have run.
    pub pending: Vec<crate::round_spawn::PendingRound>,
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
/// high byte is the caller's stack: see [`HitMessage::shape_sub`]), guid `+0x6C` 0, and `ebx` =
/// [`SURFACE_KEY`](Self::SURFACE_KEY). [`dir`](Self::dir) is the ray's unit direction the branch leaves
/// at `[esp+0x44]` (`0x00530858`–`0x00530864`), the hit message's shot direction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WaterHit {
    pub point: [f32; 3],
    pub distance: f32,
    pub dir: [f32; 3],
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
    Some(WaterHit { point, distance: t, dir })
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

/// The `ModifierKeyEnum` `Car` value (`pandemic_hash_m2("Car")`, gated by the stats test): the surface key the exe's
/// `0x00631FB0` returns for a car's guid (ws-weapons55, the VM run offline with `esi` = the car's guid).
pub const SURFACE_KEY_CAR: u32 = 0xCE27_C791;

/// What a round met, as the continuation `0x00530BC5`–`0x00530F8C` of `FUN_005305E0` reads it: the hit record's fields
/// with the round's direction and the surface key.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Met {
    /// The struck object's guid (`[esp+0x2C]`; 0 for water).
    pub guid: u32,
    /// The struck link's index (`[esp+0x30]`).
    pub body: u32,
    pub shape_key: u32,
    pub shape_sub: u16,
    pub pos: [f32; 3],
    /// The shot's unit direction (`[esp+0x44]`).
    pub dir: [f32; 3],
    pub normal: [f32; 3],
    /// The slot's `+0x60` (`[esp+0xB0]`): metres for water, the ray's fraction for a body.
    pub distance: f32,
    /// `ebx`: the ModifierKey of what was hit; 0 without one, which the matrix resolves to its first key.
    pub surface: u32,
}

impl Met {
    pub fn water(w: &WaterHit) -> Met {
        Met {
            guid: 0,
            body: 0,
            shape_key: WaterHit::SHAPE_KEY,
            shape_sub: 0,
            pos: w.point,
            dir: w.dir,
            normal: WaterHit::NORMAL,
            distance: w.distance,
            surface: WaterHit::SURFACE_KEY,
        }
    }

    /// A body hit on the ray `request` (`0x00530A3B`–`0x00530B78`): the direction `(to − from) · (1 / len)` (`0x00401630`).
    /// The copy of the hit record `FUN_00409510` makes at `0x00530A58` (0x2C bytes, the floats through x87 `fld`/`fstp`) is
    /// the read of `h` in place.
    pub fn body(h: &WorldRayHit, request: &RayRequest, surface: u32) -> Met {
        let (f, t) = (request.from, request.to);
        let d = [t[0] - f[0], t[1] - f[1], t[2] - f[2]];
        let inv = ONE / ((d[0] * d[0] + d[1] * d[1]) + d[2] * d[2]).sqrt();
        Met {
            guid: h.owner_guid,
            body: h.link_index,
            shape_key: u32::from(h.surface[0]) | u32::from(h.surface[1]) << 16,
            shape_sub: u16::from(h.surface_flag),
            pos: h.point.to_array(),
            dir: d.map(|x| x * inv),
            normal: h.normal.to_array(),
            distance: h.fraction,
            surface,
        }
    }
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
/// - [`render`] (`FUN_0052FCA0`, `0x00530FF0`): the round's render-transform write through `scene`.
/// - A hit that stops: true. A pass-through: `+0x6C` = `sqrt((dz² + dy²) + dx²)` from the hit position
///   to the first pose of [`pose_fetch`] on the round's SceneObject (`0x00531012`; the poses' old
///   counters are check's stack `[esp+0x2C]` / `[esp+0x4C]`, 0 here, and only the position is read),
///   `+0x70` = the hit guid; false. A miss: false, after the tracer cut with flag 8 (`0x0053107F`): when
///   `+0x64` (the distance flown) is not below the RuntimeFakeProjectile row's range (`comiss; jb`, so a NaN
///   on either side keeps it), the row goes ([`SceneHost::remove_fake_row`], `0x005E0580`; the id it
///   reports, −1, returns at once in `FUN_006656D0`) and flag 8 is cleared. With flag 8 and no row the exe
///   reads through null at `0x00531095`: an error. The row's handle refresh `FUN_00520ED0` jumps through
///   `[0x0245A294]`: `0x005FA630` in the mid-mission capture; the new-game capture (and the exe file) hold the
///   SecuROM stub `0x024E8E80`, which run from that capture's bytes writes `0x005FA630` into the slot and
///   enters it with the registers kept, under three cpuid answers (doc-updates
///   `weapons_damage/gates/probe_pose_slot.py`), so both captures run the same cut.
///
/// The byte the exe returns and tests at `0x00531000` / `0x0053107B` (`bl`, `[esp+0x64]` at `0x00530FFA`) is
/// the stop byte: `FUN_005305E0`'s third argument (`lea eax,[esp+0x70]` at `0x00530FCA`) is the check's own
/// argument slot, which it writes 0 at `0x00530741` and the stop verdict at `0x00530F4A` (G20's peeks).
/// A miss has it 0, so the cut always runs there.
pub fn check<H: SceneHost + ?Sized>(
    rec: &mut RuntimeProjectile,
    guid: u32,
    viewers: &[Option<Viewer>; MAX_VIEWERS],
    resolve: impl FnOnce(&mut RuntimeProjectile, &H) -> Result<Option<HitOutcome>, String>,
    scene: &mut H,
) -> Result<bool, String> {
    if rec.ray == 0 {
        return Ok(false);
    }
    let Some(outcome) = resolve(rec, &*scene)? else { return Ok(false) };
    if !bounds(rec, viewers) {
        return Ok(true);
    }
    render(rec, guid, scene).map_err(|e| format!("FUN_00530FA0 0x00530FF0 -> FUN_0052FCA0: {e}"))?;
    match outcome {
        HitOutcome::Stop => Ok(true),
        HitOutcome::PassThrough { guid: hit, pos } => {
            let (p1, _) = pose_fetch(&*scene, guid, rec.flags, (0, 0)).map_err(|e| format!("FUN_00530FA0 0x00531012: {e}"))?;
            let p = p1.pos;
            let d = [p[0] - pos[0], p[1] - pos[1], p[2] - pos[2]];
            rec.pull_back = ((d[2] * d[2] + d[1] * d[1]) + d[0] * d[0]).sqrt();
            rec.penetrated = hit;
            Ok(false)
        }
        HitOutcome::Miss => {
            if rec.flags & PF_TRACER != 0 {
                let row = crate::round_spawn::tracer_row(&*scene, guid, "FUN_00530FA0 0x00531095")?;
                if rec.travelled >= row.range {
                    scene.remove_fake_row(guid)?;
                    rec.flags &= !PF_TRACER;
                }
            }
            Ok(false)
        }
    }
}

/// `[0x00B92870]`: a hit's damage when the first matrix cell is not above 0 (`0x00530C53`).
const DAMAGE_NO_CELL: f32 = 100.0;

/// The 0x5C-byte hit message `FUN_00526860` builds (buffer in `esi`, 16 stack arguments, `ret 0x40`) and
/// the post `0x00532D60` (VM) queues to the ring `0x01532FC0`, which `FUN_0051CFF0` drains to
/// `FUN_00525CE0` at `0x0051D156`. The bytes are [`bytes`](Self::bytes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HitMessage {
    /// `+0x00`: the round's guid (`[ebp+0xC]` of `FUN_005305E0`).
    pub round: u32,
    /// `+0x04`: the hit object's guid (`[esp+0x2C]`; 0 for water).
    pub hit: u32,
    /// `+0x0C`: the hit body's id (`[esp+0x30]`; 0 for water).
    pub body: u32,
    /// `+0x16`: the slot's shape key (`+0x64`).
    pub shape_key: u32,
    /// `+0x1A`: the slot's `+0x68` u16. Only its low byte is set: for water it is 0 and the high byte is
    /// `[esp+0x29]`, stack `FUN_005305E0` never writes (`0x00530997`), here 0 (retail-defect catalog 28).
    pub shape_sub: u16,
    /// `+0x20`: the hit node id (`[esp+0x40]`; 0 for water).
    pub node: u32,
    /// `+0x24`: the hit position.
    pub pos: [f32; 3],
    /// `+0x30`: the shot's unit direction.
    pub dir: [f32; 3],
    /// `+0x3C`: the hit normal.
    pub normal: [f32; 3],
    /// `+0x48`: the damage.
    pub amount: f32,
    /// `+0x4C`: the hit thing's ParticleKey `[esp+0x20]` (HANDOVER_IMPACT_19T section 1.3): `FUN_006320A0(object, Bone_Head)` for
    /// a hero's round that passes the head test on a character (`0x530BB1`), else `FUN_00632050(object, shape key)`: the terrain
    /// key of a terrain cell, else the object's ParticleKey record of the struck part. The row of table E reader 6 takes. The
    /// port's producer leaves it 0; the engine fills it where it posts the record to its ring (the key needs the templates'
    /// ParticleKey rows).
    pub particle_key: u32,
    /// `+0x50`: the round's DamageKey.
    pub damage_key: u32,
    /// `+0x54`: the surface / ModifierKey of the hit.
    pub surface_key: u32,
    /// `+0x58`: the decal call `FUN_00497180` did not run for this hit (`[esp+0x16] == 0`, `0x00530D23`).
    pub no_decal: bool,
    /// Not in the 0x5C bytes: the serial the port's ring gives the slot (0 before it is posted), which ties a mark's
    /// puff to the slot whose `+0x58` it clears ([`crate::impact::Impact::hit_serial`]).
    pub serial: u32,
}

impl HitMessage {
    /// The message of a slot's 0x5C bytes ([`bytes`](Self::bytes) read back) and its `serial`.
    pub fn from_bytes(b: &[u8; 0x5C], serial: u32) -> HitMessage {
        let w = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        let f = |o: usize| f32::from_bits(w(o));
        HitMessage {
            round: w(0x00),
            hit: w(0x04),
            body: w(0x0C),
            shape_key: w(0x16),
            shape_sub: u16::from_le_bytes([b[0x1A], b[0x1B]]),
            node: w(0x20),
            pos: [f(0x24), f(0x28), f(0x2C)],
            dir: [f(0x30), f(0x34), f(0x38)],
            normal: [f(0x3C), f(0x40), f(0x44)],
            amount: f(0x48),
            particle_key: w(0x4C),
            damage_key: w(0x50),
            surface_key: w(0x54),
            no_decal: b[0x58] != 0,
            serial,
        }
    }

    /// The record: the fields at their offsets, `+0x08` −1, `+0x10` {−1 u16, −1 u16} and `+0x14` the low
    /// byte 0 (the call site's by-value `{0xFFFF, 0xFFFF, 0}`, `0x00530D79`–`0x00530D84`), `+0x1C` 0.
    /// Three kinds of byte the exe never writes are 0 here: `+0x15` (the by-value argument's padding,
    /// the caller's outgoing stack), `+0x1B` ([`shape_sub`](Self::shape_sub)'s high byte for water) and
    /// `+0x59`–`+0x5B` (the buffer `[esp+0x180]` past the `+0x58` byte); retail-defect catalog 28.
    pub fn bytes(&self) -> [u8; 0x5C] {
        let mut b = [0u8; 0x5C];
        let mut put = |o: usize, v: &[u8]| b[o..o + v.len()].copy_from_slice(v);
        put(0x00, &self.round.to_le_bytes());
        put(0x04, &self.hit.to_le_bytes());
        put(0x08, &u32::MAX.to_le_bytes());
        put(0x0C, &self.body.to_le_bytes());
        put(0x10, &u32::MAX.to_le_bytes());
        put(0x16, &self.shape_key.to_le_bytes());
        put(0x1A, &self.shape_sub.to_le_bytes());
        put(0x20, &self.node.to_le_bytes());
        for (o, v) in [(0x24, self.pos), (0x30, self.dir), (0x3C, self.normal)] {
            for (i, x) in v.iter().enumerate() {
                put(o + 4 * i, &x.to_bits().to_le_bytes());
            }
        }
        put(0x48, &self.amount.to_bits().to_le_bytes());
        put(0x4C, &self.particle_key.to_le_bytes());
        put(0x50, &self.damage_key.to_le_bytes());
        put(0x54, &self.surface_key.to_le_bytes());
        put(0x58, &[u8::from(self.no_decal)]);
        b
    }
}

/// The water hit's continuation of `FUN_005305E0`, `0x00530BC5`–`0x00530F8C`, for round `guid` with its
/// DamageKey and ProjectilePhysics components and the ModifierKey matrix:
///
/// 1. `key` = the DamageKey, else [`DEFAULT_DAMAGE_KEY`] (`0x00530BCB`).
/// 2. `m` = 0.0, then the cell (row [`WaterHit::SURFACE_KEY`], column `key`) when the matrix writes one
///    (`0x00530BF3`); the hit deals damage when `m > 0`. The decal call `FUN_00497180` is skipped: the
///    water branch set flag 4.
/// 3. The damage is 100.0. Dealing damage: no ProjectilePhysics returns finished with no hit
///    ([`HitOutcome::Miss`], `0x00530C78`, nothing posted). Else the damage is `+0x04`; when `+0x08` is
///    not 0.0 (a NaN counts) and `+0x64 > +0x0C`, `x = min((+0x64 + distance) − +0x0C, +0x10)` (`+0x10`
///    when not below) is written to `+0x64` and the damage is `max(+0x04 − x · +0x08, +0x14)` (`+0x14`
///    when not above); with flag `0x1000` it is `+0x1C · damage`.
/// 4. The [`HitMessage`] is posted (`0x00530D88`, `0x00530D8E`). The character-hit camera post is
///    skipped (`[esp+0xF]` is 0 for water).
/// 5. `m` = the cell (row `key`, column water) when written, else the first cell (`0x00530F28`); `m > 0`
///    stops the round ([`HitOutcome::Stop`]); else it passes through with guid 0 at the water point.
pub fn water_hit(
    rec: &mut RuntimeProjectile,
    guid: u32,
    w: &WaterHit,
    damage_key: Option<DamageKeyComponent>,
    physics: Option<&ProjectilePhysics>,
    matrix: &ModifierMatrix,
    hits: &mut Vec<HitMessage>,
) -> HitOutcome {
    met_hit(rec, guid, &Met::water(w), damage_key, physics, matrix, hits)
}

/// The continuation of [`water_hit`] for anything a round met: steps 1 to 5 with `met`'s surface, distance and fields. The
/// stop verdict (`0x00530F28`) is the cell (row DamageKey, column surface), not the damage cell (row surface, column
/// DamageKey): a round stops on an object its DamageKey does not hurt. The decal call `FUN_00497180` (`0x00530C49`) and the
/// multiplier at `+0x4C` (`0x00632050`, `0x006320A0`) are not ported: no decal, 0.
pub fn met_hit(
    rec: &mut RuntimeProjectile,
    guid: u32,
    met: &Met,
    damage_key: Option<DamageKeyComponent>,
    physics: Option<&ProjectilePhysics>,
    matrix: &ModifierMatrix,
    hits: &mut Vec<HitMessage>,
) -> HitOutcome {
    let key = damage_key.map_or(DEFAULT_DAMAGE_KEY, |k| k.0);
    let mut m = matrix.cell(met.surface, key).unwrap_or(0.0);
    let mut amount = DAMAGE_NO_CELL;
    if m > 0.0 {
        let Some(pp) = physics else { return HitOutcome::Miss };
        amount = pp.damage;
        if pp.damage_dropoff != 0.0 && rec.travelled > pp.damage_dropoff_start {
            let x = (rec.travelled + met.distance) - pp.damage_dropoff_start;
            let x = if pp.damage_dropoff_stop > x { x } else { pp.damage_dropoff_stop };
            rec.travelled = x;
            let a = pp.damage - x * pp.damage_dropoff;
            amount = if a > pp.damage_minimum { a } else { pp.damage_minimum };
        }
        if rec.flags & PF_HERO != 0 {
            amount *= pp.hero_multiplier;
        }
    }
    hits.push(HitMessage {
        round: guid,
        hit: met.guid,
        body: met.body,
        shape_key: met.shape_key,
        shape_sub: met.shape_sub,
        node: 0,
        pos: met.pos,
        dir: met.dir,
        normal: met.normal,
        amount,
        particle_key: 0,
        damage_key: key,
        surface_key: met.surface,
        no_decal: true,
        serial: 0,
    });
    if let Some(stop) = matrix.cell(key, met.surface) {
        m = stop;
    }
    if m > 0.0 {
        HitOutcome::Stop
    } else {
        HitOutcome::PassThrough { guid: met.guid, pos: met.pos }
    }
}

/// `pandemic_hash_m2("Bone_Head")`: the node of the head test (`0x00530BB2`, `0x0051A4A0`'s names).
pub const BONE_HEAD: u32 = 0x705C_4508;
/// `[0x00B98748]`: how far from the surface a stopped round is put.
const STOP_OFF: f32 = 0.05;
/// `[0x00DFDDC8]`: the factor of a hero's head shot.
const HEAD_SHOT: f32 = 1000.0;
/// `[0x00DFDDD4]`: the squared radius the head test's cone has at the head.
const HEAD_RADIUS_SQ: f32 = 0.025;
/// `[0x00B929D8]`: the damage a hit must exceed to be posted.
const LEAST_DAMAGE: f32 = 0.001;

/// What the hit consumer reads and calls outside this crate besides the rounds' rows and [`DamageHost`].
pub trait HitHost: RoundHost + DamageHost {
    /// The world position of `guid`'s node `hash` (`0x00688970`); `None` without one.
    fn node_position(&mut self, guid: u32, hash: u32) -> Result<Option<[f32; 3]>, String>;
    /// `[[0x01176158]+0x2A9]`: the players' rounds hurt players.
    fn friendly_fire(&self) -> bool;
}

/// `FUN_00525810(guid, &pos, &dir)` (body `0x00525824`) on the head's position: whether the shot's line passes the head
/// within [`HEAD_RADIUS_SQ`]. `p = head − pos`, `d = |p|`: not above 1e-4 is a head shot; else
/// `|p/d · dir| >= d / sqrt(d² + 0.025)`.
pub fn head_shot(head: [f32; 3], pos: [f32; 3], dir: [f32; 3]) -> bool {
    let p = [head[0] - pos[0], head[1] - pos[1], head[2] - pos[2]];
    let d = ((p[0] * p[0] + p[2] * p[2]) + p[1] * p[1]).sqrt();
    // 0x5258A2 FCOMIP ST0=1e-4, ST1=d; 0x5258A6 JBE: early true only when 1e-4 > d (NaN and d == 1e-4 go on)
    if d < 1e-4 {
        return true;
    }
    let u = p.map(|x| x * (ONE / d));
    let along = ((u[2] * dir[2] + u[1] * dir[1]) + u[0] * dir[0]).abs();
    along >= d / (d * d + HEAD_RADIUS_SQ).sqrt()
}

/// `FUN_00525930` (`ecx` = [`HitMessage::particle_key`], `edx` = [`HitMessage::damage_key`], `esi` = [`HitMessage::surface_key`], `al`
/// out): whether the hit consumer `FUN_00525CE0` (`0x005260E3`) runs the second hit on who sits in the car (`FUN_00525AE0`) for
/// this message. DamageKey `0x74FD1BA9` needs the surface [`SURFACE_KEY_CAR`] (`0x00525952`); DamageKey `0x7F010E06` is true on
/// [`SURFACE_KEY_CAR`] (`0x00525942`) and goes on to the particle test on surface `0xD9BC5BDA` (`0x0052594A`); the particle test
/// (`0x0052595A`–`0x0052596C`) holds for the key 0, `0x1BAC1BC7` and `0x3E748631`. Every other DamageKey is false.
pub fn hits_car_occupant(particle_key: u32, damage_key: u32, surface_key: u32) -> bool {
    let particle_ok = || particle_key == 0 || particle_key == 0x1BAC_1BC7 || particle_key == 0x3E74_8631;
    match damage_key {
        0x74FD_1BA9 => surface_key == SURFACE_KEY_CAR && particle_ok(),
        0x7F01_0E06 => surface_key == SURFACE_KEY_CAR || (surface_key == 0xD9BC_5BDA && particle_ok()),
        _ => false,
    }
}

/// `0x0068B280`: the struck man's hit record ([`crate::human_hit::HumanHit`]), written over his last one; nothing without a
/// transform (`0x0068B2A8`). His facing is his `Transform`'s: the port does not keep the RTHuman facing (`0x017BF9C8` `+0`,
/// `+8`) the exe reads here after a man has turned.
fn strike(world: &mut World, man: Entity, h: &HitMessage, head: bool) {
    let Ok(t) = world.get::<&mercs2_core::Transform>(man).map(|t| *t) else { return };
    let facing = t.rotation * glam::Vec3::Z;
    let hit = crate::human_hit::HumanHit {
        age: 0.0,
        at: t.translation.to_array(),
        yaw: crate::human_hit::heading(facing.x, facing.z),
        pos: h.pos,
        dir: h.dir,
        head,
    };
    // the man was just read: he is there
    let _ = world.insert_one(man, hit);
}

/// The pose the consumer puts a stopped round at (`0x00525E6D`–`0x0052602C`): `pos + normal · 0.05`, its axes x =
/// `normal × up`, y = the normal, z = `normal × x` (`0x00477C60`), the identity when the normal is the up axis.
fn stopped_pose(pos: [f32; 3], n: [f32; 3]) -> WeaponFrame {
    let at = [n[0] * STOP_OFF + pos[0], pos[1] + n[1] * STOP_OFF, pos[2] + n[2] * STOP_OFF];
    let quat = if n == UP {
        [0.0, 0.0, 0.0, ONE]
    } else {
        let a = [n[1] * UP[2] - n[2] * UP[1], n[2] * UP[0] - n[0] * UP[2], n[0] * UP[1] - n[1] * UP[0]];
        let b = [n[2] * a[1] - n[1] * a[2], a[2] * n[0] - n[2] * a[0], n[1] * a[0] - a[1] * n[0]];
        mercs2_core::d3dx::matrix_to_quaternion(&[a[0], a[1], a[2], 0.0, n[0], n[1], n[2], 0.0, b[0], b[1], b[2], 0.0, at[0], at[1], at[2], ONE])
    };
    WeaponFrame { pos: at, stamp: 1, quat }
}

/// `FUN_0051CFF0` pass C (`0x0051D144`–`0x0051D17E`): the hit ring's records for this consumer (`records`, popped from the
/// ring by the caller: bit 2, the handle `[0x01532FC0]`), every message through the hit consumer
/// `FUN_00525CE0` in order, which hands the damage it makes to `post` (the queue `0x1194470`'s post `0x406170`). Per message:
/// 1. A hit guid above 0 posts a knock record into the queue `0x42BD90` (`0x00525D61`; the engine's weapon pass posts it,
///    `mercs2_engine::gameplay`). No RuntimeProjectile row: nothing more.
/// 2. The round's stop cell (row DamageKey, column surface) above 0: the round goes to [`stopped_pose`] (`0x00525E50`), its
///    record's pose and its SceneObject.
/// 3. A hero's round that passes the struck object's head ([`head_shot`]): the amount × 1000.
/// 4. Not ported, reported once: the bullet's second hit inside a car (`FUN_00525AE0`), the struck man's hit record
///    (`FUN_0068B280`).
/// 5. A round of the same side as what it struck does it no damage (`0x0052611D`–`0x00526197`): a player's round
///    (association −1) on a player's character, unless friendly fire is on; another's on an object of its association.
/// 6. `FUN_00521530`: the stop cell × amount above 0.001 is posted on the **round** (its instigator the struck object):
///    this is what ends it, the applier killing a round that takes damage; the damage cell (row surface, column
///    DamageKey) × amount above 0.001 is posted on the struck object, unless 5.
///
/// The struck child shape's layer 19 (`0x00525E03`: no effect, no damage) is not read: no shape the port casts against is
/// known to carry it.
pub fn hit_pass(
    world: &mut World,
    table: &ProjectileTable,
    records: Vec<HitMessage>,
    matrix: &ModifierMatrix,
    host: &mut dyn HitHost,
    impacts: &mut Vec<Impact>,
    post: &mut dyn FnMut(DamageMessage),
) -> Result<(), String> {
    for h in records {
        let Some(e) = table.entity(h.round) else { continue };
        let no_row = |_| format!("round 0x{:08X}: its entity {e:?} has no RuntimeProjectile", h.round);
        let (flags, association) = world.get::<&RuntimeProjectile>(e).map(|r| (r.flags, r.association)).map_err(no_row)?;
        let stop = matrix.cell(h.damage_key, h.surface_key).unwrap_or(0.0);
        let hurt = matrix.cell(h.surface_key, h.damage_key).unwrap_or(0.0);
        if stop > 0.0 {
            let pose = stopped_pose(h.pos, h.normal);
            world.get::<&mut RuntimeProjectile>(e).map_err(no_row)?.pose = pose;
            host.set_transform(h.round, &pose)?;
        }
        let mut amount = h.amount;
        let person = match host.entity(h.hit)? {
            Some(t) => world.get::<&mercs2_core::HumanState>(t).is_ok(),
            None => false,
        };
        // STAND-IN for 0x00530C49's FUN_00497180 (the decal and effect by surface): the port's bullet mark and dust. Its blood
        // is a mark that stays in the air where a man was, so a man gets none.
        if h.surface_key != WaterHit::SURFACE_KEY {
            host.unported(0x0053_0C49, h.hit, "the hit's decal and effect FUN_00497180 on a person: nothing is shown (what a person shows is not proven, HANDOVER_READS_6I section 5)");
            if !person {
                let impact = Impact::from_hit(h.pos.into(), h.normal.into(), h.dir.into(), false).keyed(h.damage_key).hurting(hurt > 0.0).struck(h.shape_key, h.body).serial(h.serial);
                impacts.push(if h.hit != 0 { impact.on(h.hit, h.node) } else { impact });
            }
        }
        if person {
            let head = host.node_position(h.hit, BONE_HEAD)?.is_some_and(|head| head_shot(head, h.pos, h.dir));
            if flags & PF_HERO != 0 && head {
                amount *= HEAD_SHOT;
                host.unported(0x0052_60D5, h.hit, "the head shot's achievement");
            }
            if let Some(t) = host.entity(h.hit)? {
                strike(world, t, &h, head);
            }
        } else if h.surface_key == SURFACE_KEY_CAR {
            host.unported(0x0052_5AE0, h.hit, "the bullet's second hit, on who sits in the car");
        }
        let friend = match association {
            0 => false,
            u32::MAX => !host.friendly_fire() && host.player(h.hit)?.is_some(),
            // a vehicle has the side of who rides in it (`0x525CB0`, `0x537340`)
            _ if !person && h.surface_key == SURFACE_KEY_CAR => {
                host.unported(0x0053_7340, h.hit, "the side of who rides in a vehicle that was hit: a round hurts it whoever that is");
                false
            }
            a => host.association_row(h.hit)? == Some(a),
        };
        let template = |g: u32, host: &dyn HitHost| host.scene_object(g).map(|r| r.map_or(0, |r| r.template));
        let message = |guid, amount, link_index, shape: (u32, u16), by, source, dir| DamageMessage {
            guid,
            word_04: 0,
            amount,
            link_index,
            record_24: shape.0,
            record_28: shape.1,
            words_18: [by, source, 0],
            vector_24: dir,
            vector_30: h.pos,
            bits: 1,
        };
        if LEAST_DAMAGE < stop * amount {
            post(message(h.round, stop * amount, u32::MAX, (u32::MAX, 0), h.hit, template(h.hit, host)?, h.dir.map(|x| -0.0 - x)));
        }
        if !friend && h.hit != 0 && LEAST_DAMAGE < hurt * amount {
            post(message(h.hit, hurt * amount, h.body, (h.shape_key, h.shape_sub), h.round, template(h.round, host)?, h.dir));
        }
    }
    Ok(())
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
    /// The ModifierKey matrix `0x017BBD30`.
    matrix: &'a ModifierMatrix,
    /// The hit ring `0x01532FC0`.
    hits: &'a mut Vec<HitMessage>,
    /// The round spawn's pool and counters, which the destroy returns rounds to.
    spawn: &'a mut crate::round_spawn::RoundSpawn,
    /// Everything outside the crate: the rounds' SceneObject and RuntimeSceneObject rows ([`pose_fetch`] reads
    /// them, [`render`] writes them) and the rest of the destroy's world.
    host: &'a mut dyn RoundHost,
}

impl FlightCalls for Flight<'_> {
    /// [`check`] with [`resolve`] on the frame's rays and waterline, and a water hit's continuation
    /// [`water_hit`] on the round's DamageKey and ProjectilePhysics rows, read through the host
    /// ([`crate::round_spawn::resolve`]: own row, else the SceneObject template's). A body hit goes the same way
    /// ([`met_hit`]) with the struck object's surface. Not ported of `0x00530A03`–`0x00530B78`: the re-test of the struck
    /// object's parts `FUN_00530410` (a man is hit where his capsule is) and the node id `0x0051DA70` (0).
    fn check(&mut self, world: &mut World, e: Entity, guid: u32) -> Result<bool, String> {
        let viewers = self.frame.viewers;
        let (jobs, level, water, matrix) = (&*self.jobs, self.level, self.water, self.matrix);
        // The round's DamageKey and ProjectilePhysics rows, its own else its template's (`FUN_005857E0` on a
        // container with `[+0x08]` bit 3 clear, the slow path `FUN_00649C00`): the spawn copies neither onto the
        // round, so a spawned round reads its AmmoTemplate's. The exe reads them on a water hit only; here they
        // are read before the ray's answer (the reads change nothing, and the check's closure and its scene host
        // cannot both borrow the host).
        let host = &*self.host;
        let named = |e: String| format!("projectile 0x{guid:08X}: {e}");
        let key = resolve_row(host, guid, |g| host.damage_key_row(g)).map_err(named)?.map(DamageKeyComponent);
        let physics = resolve_row(host, guid, |g| host.projectile_physics_row(g)).map_err(named)?;
        let scene: &mut dyn RoundHost = &mut *self.host;
        let hits = &mut *self.hits;
        let mut r = world.get::<&mut RuntimeProjectile>(e).map_err(|_| format!("projectile 0x{guid:08X}: its entity {e:?} has no RuntimeProjectile"))?;
        check(
            &mut r,
            guid,
            &viewers,
            |rec, rh| {
                let request = jobs.slot(rec.ray)?.map(|(r, _)| *r);
                Ok(match (resolve(rec, jobs, level, &mut |p, flag| water.query_480440(p, flag))?, request) {
                    (RayResult::Stale, _) | (_, None) => None,
                    (RayResult::Miss, _) => Some(HitOutcome::Miss),
                    (RayResult::Water(w), _) => Some(water_hit(rec, guid, &w, key, physics.as_ref(), matrix, hits)),
                    (RayResult::Object(h), Some(r)) => {
                        // The struck object's surface: its ModifierKey row 0, own else its template's (`0x00649440`, then the
                        // surface key `0x00631FB0` the body path reads at `0x00530B6B`); without one the first key (INFERRED
                        // for the ground, whose surface `0x00631FB0` reads off its model).
                        let surface = resolve_row(rh, h.owner_guid, |g| rh.modifier_key_row(g)).map_err(|e| format!("projectile 0x{guid:08X}: {e}"))?;
                        Some(met_hit(rec, guid, &Met::body(&h, &r, surface.unwrap_or(0)), key, physics.as_ref(), matrix, hits))
                    }
                })
            },
            scene,
        )
        .map_err(|e| format!("projectile 0x{guid:08X}: {e}"))
    }

    fn bounds(&mut self, world: &mut World, e: Entity, guid: u32) -> Result<(), String> {
        let mut r = world.get::<&mut RuntimeProjectile>(e).map_err(|_| format!("projectile 0x{guid:08X}: its entity {e:?} has no RuntimeProjectile"))?;
        bounds(&mut r, &self.frame.viewers);
        Ok(())
    }

    fn step(&mut self, world: &mut World, e: Entity, guid: u32, dt: f32) -> Result<(), String> {
        let owner = world.get::<&RuntimeOwnerGuid>(e).ok().map(|o| *o);
        let flight = FlightWorld { gravity: self.frame.gravity, mask: self.mask };
        let mut r = world.get::<&mut RuntimeProjectile>(e).map_err(|_| format!("projectile 0x{guid:08X}: its entity {e:?} has no RuntimeProjectile"))?;
        if r.flags & PF_FLIGHT_NOISE == 0 {
            return step(&mut r, guid, owner, None, dt, &flight, self.jobs, &mut *self.host);
        }
        let mut row = world
            .get::<&mut RuntimeFlightNoise>(e)
            .map_err(|_| format!("projectile 0x{guid:08X}: FUN_0052F450 0x0052F4DF: flag 0x20 with no RuntimeFlightNoise row, which retail reads through null"))?;
        let mut noise = Noise { row: *row, vectors: Default::default() };
        if row.mode != 0 {
            for _ in 0..Noise::sub_steps(dt) {
                noise.vectors.push_back(self.host.random_vector()?);
            }
        }
        let done = step(&mut r, guid, owner, Some(&mut noise), dt, &flight, self.jobs, &mut *self.host);
        *row = noise.row;
        done
    }

    /// `0x00532910`: [`crate::round_spawn::destroy_round`] with the spawn's pool and the host.
    fn destroy(&mut self, world: &mut World, table: &mut ProjectileTable, _e: Entity, guid: u32) -> Result<(), String> {
        crate::round_spawn::destroy_round(world, table, self.spawn, &mut *self.host, guid).map_err(|e| format!("projectile 0x{guid:08X}: {e}"))
    }
}

/// One frame of every round: the frame's [`water_level`], then [`schedule`] with the game's callees,
/// which queue their hit messages on [`FlightState::hits`]. Returns `[0x01175DF4]`. `host` is everything
/// outside the crate the rounds read and write: the engine's [`RoundHost`].
pub fn projectile_pass(
    world: &mut World,
    dt: f32,
    frame: &GameplayFrame,
    water: &mercs2_water::Waterline,
    matrix: &ModifierMatrix,
    state: &mut FlightState,
    host: &mut dyn RoundHost,
) -> Result<u32, String> {
    state.water_level = water_level(water)?;
    let mask = if state.mask_flag_cd { BULLET_MASK_CD } else { BULLET_MASK };
    let mut calls =
        Flight { frame, jobs: &mut state.jobs, mask, water, level: state.water_level, matrix, hits: &mut state.hits, spawn: &mut state.spawn, host };
    schedule(world, &mut state.table, &mut state.parity, dt, &mut calls)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use mercs2_core::PhysicsQuery;
    use mercs2_core::physics_query::{ClosestPoint, RayHit};
    use mercs2_core::delete_queue::{DeleteQueue, DeleteRecord};
    use crate::round_spawn::{FakeProjectileRow, FlightNoise, SceneObjectRow, SceneRecord};
    use crate::stats::ControllerVelocity;

    /// READ (not run against the exe): `0x5258A2` `FCOMIP ST0=1e-4, ST1=d` then `0x5258A6` `JBE` takes the early true
    /// only when `1e-4 > d`; a NaN `d` and `d == 1e-4` go on to the long path (`0x5258B1`), where a NaN gives false
    /// (`0x52591B` `FCOMIP`, `0x52591F` `JNC`) and a shot across a head 1e-4 away does not pass it.
    #[test]
    fn head_shot_early_true_only_below_1e_4() {
        let across = [0.0, 1.0, 0.0];
        assert!(head_shot([0.0; 3], [0.0; 3], across), "d = 0 < 1e-4: the early true");
        assert!(head_shot([5e-5, 0.0, 0.0], [0.0; 3], across), "d = 5e-5 < 1e-4: the early true");
        assert!(!head_shot([1e-4, 0.0, 0.0], [0.0; 3], across), "d == 1e-4: the long path, along 0 is under the ratio");
        assert!(!head_shot([f32::NAN, 0.0, 0.0], [0.0; 3], [1.0, 0.0, 0.0]), "NaN d: the long path, false");
    }

    /// A test's [`SceneHost`] as the pass's [`RoundHost`]: the scene calls go to it, the SceneObject templates and
    /// the DamageKey and ProjectilePhysics rows are its maps; these tests reach no other round method, so one is a
    /// test failure.
    pub(crate) struct SceneOnly<'s, S: SceneHost> {
        pub(crate) scene: &'s mut S,
        /// Each guid's SceneObject `+0x14` template (a guid absent has no SceneObject).
        pub(crate) templates: std::collections::BTreeMap<u32, u32>,
        pub(crate) damage_key: std::collections::BTreeMap<u32, u32>,
        pub(crate) modifier_key: std::collections::BTreeMap<u32, u32>,
        pub(crate) physics: std::collections::BTreeMap<u32, ProjectilePhysics>,
        /// The guids the destroy queued (`queue_delete`), in order.
        pub(crate) queued: Vec<u32>,
        /// What the hit consumer reads of the struck objects, and each one's head.
        pub(crate) damage: crate::damage::tests::Host,
        pub(crate) heads: std::collections::BTreeMap<u32, [f32; 3]>,
    }

    impl<S: SceneHost> DamageHost for SceneOnly<'_, S> {
        fn unported(&mut self, address: u32, guid: u32, what: &str) {
            self.damage.unported(address, guid, what);
        }
        fn entity(&self, guid: u32) -> Result<Option<Entity>, String> {
            self.damage.entity(guid)
        }
        fn remote_character(&self, guid: u32) -> Result<bool, String> {
            self.damage.remote_character(guid)
        }
        fn player(&self, guid: u32) -> Result<Option<crate::damage::PlayerDamage>, String> {
            self.damage.player(guid)
        }
        fn joined_players(&self) -> u32 {
            self.damage.joined_players()
        }
    }

    impl<S: SceneHost> HitHost for SceneOnly<'_, S> {
        fn node_position(&mut self, guid: u32, hash: u32) -> Result<Option<[f32; 3]>, String> {
            assert_eq!(hash, BONE_HEAD);
            Ok(self.heads.get(&guid).copied())
        }
        fn friendly_fire(&self) -> bool {
            false
        }
    }

    /// A round `flags`, `association` of the DamageKey Bullet that met `surface` at (0, 1, 5) flying along +Z: the damage
    /// the hit consumer posts, the round's pose after it, and the impacts.
    fn consumed(surface: u32, flags: u32, association: u32, head: Option<[f32; 3]>, player: bool) -> (Vec<DamageMessage>, [f32; 3], Vec<Impact>) {
        const STRUCK: u32 = 0x4000_0007;
        let m = crate::damage::tests::g18_matrix(&crate::damage::tests::g18_table());
        let mut world = World::new();
        let mut rec = round(0);
        rec.flags = flags;
        rec.association = association;
        let e = world.spawn((rec,));
        let mut table = ProjectileTable::default();
        table.insert(0x4000_0001, e);
        let mut scenes = Scenes::default();
        let mut host = SceneOnly::new(&mut scenes);
        host.physics.insert(0x4000_0001, WATER_PP);
        host.damage.entities.insert(STRUCK, world.spawn((mercs2_core::HumanState::default(),)));
        if player {
            host.damage.players.insert(STRUCK, Default::default());
        }
        host.heads.extend(head.map(|h| (STRUCK, h)));
        let met = Met { guid: STRUCK, body: 0, shape_key: 0xFFFF_FFFF, shape_sub: 0, pos: [0.0, 1.0, 5.0], dir: [0.0, 0.0, 1.0], normal: [0.0, 0.0, -1.0], distance: 0.5, surface };
        let mut hits = Vec::new();
        met_hit(&mut rec, 0x4000_0001, &met, Some(DamageKeyComponent(0x74FD_1BA9)), Some(&WATER_PP), &m, &mut hits);
        let (mut posted, mut impacts) = (Vec::new(), Vec::new());
        hit_pass(&mut world, &table, std::mem::take(&mut hits), &m, &mut host, &mut impacts, &mut |d| posted.push(d)).unwrap();
        assert!(hits.is_empty(), "the ring is emptied");
        let pos = world.get::<&RuntimeProjectile>(e).unwrap().pose.pos;
        (posted, pos, impacts)
    }

    /// The hit consumer `0x00525CE0` / `0x00521530`: a bullet that meets a man posts its damage on him and on itself (what
    /// ends it) and is put 5 cm off the surface; a hero's through the head does 1000 times as much; one that meets what a
    /// bullet does not hurt posts on itself alone; a player's round does not hurt a player's character.
    #[test]
    fn a_hit_hurts_what_it_met_and_ends_the_round() {
        let human = mercs2_formats::hash::pandemic_hash_m2("Human");
        let (posted, pos, impacts) = consumed(human, 0, 0, None, false);
        assert_eq!(posted.iter().map(|d| (d.guid, d.amount, d.words_18[0])).collect::<Vec<_>>(), [(0x4000_0001, 9000.0, 0x4000_0007), (0x4000_0007, 9.0, 0x4000_0001)]);
        assert_eq!(posted[1].vector_24, [0.0, 0.0, 1.0], "the shot's direction");
        assert_eq!(pos, [0.0, 1.0, 5.0 - STOP_OFF]);
        assert!(impacts.is_empty(), "no stand-in mark on a man");
        let on_man = |r: &(Vec<DamageMessage>, [f32; 3], Vec<Impact>)| r.0.iter().find(|d| d.guid == 0x4000_0007).map(|d| d.amount);
        assert_eq!(on_man(&consumed(human, PF_HERO, 0, Some([0.0, 1.1, 5.2]), false)), Some(9.0 * WATER_PP.hero_multiplier * 1000.0), "through the head");
        assert_eq!(on_man(&consumed(human, PF_HERO, 0, Some([0.0, 1.7, 5.2]), false)), Some(9.0 * WATER_PP.hero_multiplier), "past it");
        // controls: no ModifierKey (the ground), and a player's round on a player
        let ground = consumed(0, 0, 0, None, false);
        assert_eq!(ground.0.iter().map(|d| d.guid).collect::<Vec<_>>(), [0x4000_0001], "the ground takes nothing, the round ends");
        assert_eq!((on_man(&consumed(human, 0, u32::MAX, None, true)), on_man(&consumed(human, 0, u32::MAX, None, false))), (None, Some(9.0)));
    }

    impl<'s, S: SceneHost> SceneOnly<'s, S> {
        pub(crate) fn new(scene: &'s mut S) -> Self {
            SceneOnly { scene, templates: Default::default(), damage_key: Default::default(), modifier_key: Default::default(), physics: Default::default(), queued: Vec::new(), damage: Default::default(), heads: Default::default() }
        }
    }

    impl<S: SceneHost> SceneHost for SceneOnly<'_, S> {
        fn scene_frame(&self, guid: u32) -> Result<WeaponFrame, String> {
            self.scene.scene_frame(guid)
        }
        fn set_transform(&mut self, guid: u32, frame: &WeaponFrame) -> Result<(), String> {
            self.scene.set_transform(guid, frame)
        }
        fn write_scene_row(&mut self, guid: u32, pos: [f32; 3], quat: [i16; 4]) -> Result<bool, String> {
            self.scene.write_scene_row(guid, pos, quat)
        }
        fn scene_record(&self, guid: u32) -> Result<Option<SceneRecord>, String> {
            self.scene.scene_record(guid)
        }
        fn set_scene_record(&mut self, guid: u32, frame: &WeaponFrame) -> Result<(), String> {
            self.scene.set_scene_record(guid, frame)
        }
        fn instance_countdown(&mut self, instance: u32) -> Result<(), String> {
            self.scene.instance_countdown(instance)
        }
        fn fake_row(&self, guid: u32) -> Result<Option<FakeProjectileRow>, String> {
            self.scene.fake_row(guid)
        }
        fn set_fake_row(&mut self, guid: u32, row: &FakeProjectileRow) -> Result<bool, String> {
            self.scene.set_fake_row(guid, row)
        }
        fn remove_fake_row(&mut self, guid: u32) -> Result<(), String> {
            self.scene.remove_fake_row(guid)
        }
    }

    const NO_ROUND_CALL: &str = "the pass's tests reach no other RoundHost method";

    impl<S: SceneHost> RoundHost for SceneOnly<'_, S> {
        fn damage_key_row(&self, guid: u32) -> Result<Option<u32>, String> {
            Ok(self.damage_key.get(&guid).copied())
        }
        fn modifier_key_row(&self, guid: u32) -> Result<Option<u32>, String> {
            Ok(self.modifier_key.get(&guid).copied())
        }
        fn physical_link_row(&self, _: u32) -> Result<bool, String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn prop_physics_row(&self, _: u32) -> Result<bool, String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn model_name_row(&self, _: u32) -> Result<Option<u32>, String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn projectile_physics_row(&self, guid: u32) -> Result<Option<ProjectilePhysics>, String> {
            Ok(self.physics.get(&guid).copied())
        }
        fn hibernation_row(&self, _: u32) -> Result<Option<u16>, String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn flight_noise_row(&self, _: u32) -> Result<Option<FlightNoise>, String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn controller_velocity_row(&self, _: u32) -> Result<Option<ControllerVelocity>, String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn scene_object(&self, guid: u32) -> Result<Option<SceneObjectRow>, String> {
            Ok(self.templates.get(&guid).map(|&template| SceneObjectRow { template, state: 0 }))
        }
        fn spawn(&mut self, _: u32, _: &WeaponFrame) -> Result<u32, String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn place(&mut self, _: u32, _: &WeaponFrame) -> Result<(), String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn activate(&mut self, _: u32) -> Result<(), String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn mark_sound(&mut self, _: u32) -> Result<(), String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn mark_scene(&mut self, _: u32) -> Result<(), String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn model_test(&mut self, _: u32) -> Result<(bool, bool), String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn body_velocity(&mut self, _: u32) -> Result<Option<[f32; 3]>, String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn set_body_velocity(&mut self, _: u32, _: [f32; 3]) -> Result<bool, String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn player_aim(&self, _: u32) -> Result<Option<([f32; 3], [f32; 3])>, String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn owner_stance(&mut self, _: u32) -> Result<Option<u32>, String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn random_vector(&mut self) -> Result<[f32; 3], String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn row_added(&mut self, _: u32, _: i16) -> Result<(), String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn weapon_row(&self, _: u32) -> Result<Option<(u32, u32)>, String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn association_row(&self, _: u32) -> Result<Option<u32>, String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn instance_acquire(&mut self, _: u32) -> Result<u32, String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn instance_park(&mut self, _: u32) -> Result<(), String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn instance_drop(&mut self, _: u32, _: u32) -> Result<(), String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn instance_free(&mut self, _: u32) -> Result<(), String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn queue_delete(&mut self, guid: u32) {
            self.queued.push(guid);
        }
        fn delete_queue(&mut self) -> &mut DeleteQueue {
            panic!("{NO_ROUND_CALL}")
        }
        fn deactivate(&mut self, _: &mut World, _: u32) -> Result<Vec<i16>, String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn row_removed(&mut self, _: u32, _: i16) -> Result<(), String> {
            Ok(())
        }
        fn unmark_sound(&mut self, _: u32) -> Result<(), String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn delete_check(&mut self, _: u32, _: u8, _: u8, _: u8) -> Result<bool, String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn id_row(&self, _: u32) -> Result<bool, String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn delete_listeners(&mut self, _: u32) -> Result<(), String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn set_deleting(&mut self, _: bool) {
            panic!("{NO_ROUND_CALL}")
        }
        fn delete_notify(&mut self, _: &mut hecs::World, _: u32, _: u8, _: u8, _: u8, _: u8) -> Result<Vec<i16>, String> {
            panic!("{NO_ROUND_CALL}")
        }
        fn queue_freed(&mut self, _: &DeleteRecord) -> Result<(), String> {
            panic!("{NO_ROUND_CALL}")
        }
    }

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
        let world = FlightWorld { gravity: [w[0], w[1], w[2]], mask: BULLET_MASK };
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
            let flown = integrate(gs, hexf(c[1], line), None, hexf(c[2], line), &mut pose, &world).unwrap_or_else(|e| panic!("{line}: {e}"));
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

    fn noise(offset: [f32; 3], amplitude: [f32; 3], rate: f32, mode: u8, vectors: &[[f32; 3]]) -> Noise {
        Noise { row: RuntimeFlightNoise { offset, amplitude, rate, mode }, vectors: vectors.iter().copied().collect() }
    }

    /// The RPG Rocket's noise (20 degrees an axis, Damping 0, SelfCorrecting): a sub-step turns the round by the random
    /// vector times the amplitude times half the time, and the offset is the sum of the turns. With Damping the turn pulls
    /// the offset back. A sub-step with no vector drawn is an error; a dt of 0 flies nothing and turns nothing.
    #[test]
    fn a_self_correcting_round_wanders_by_its_random_turns() {
        let world = FlightWorld { gravity: [0.0, -9.0, 0.0], mask: BULLET_MASK };
        let start = WeaponFrame { pos: [0.0; 3], stamp: 0, quat: [0.0, 0.0, 0.0, 1.0] };
        let (amp, dt) = (20f32.to_radians(), 1.0 / 60.0);
        let mut pose = start;
        let mut n = noise([0.0; 3], [amp; 3], 0.0, 1, &[[0.5, -1.0, 0.0], [0.5, 0.25, 0.0]]);
        integrate(0.0, 50.0, Some(&mut n), dt, &mut pose, &world).unwrap();
        let turn = amp * dt * 0.5;
        assert_eq!(n.row.offset, [0.5 * turn, -turn, 0.0]);
        let way = Vec3::from(forward(pose.quat));
        // A positive pitch lowers the nose, a negative yaw turns it to -X. The table holds whole steps of 1/4096 turn, taken
        // toward 0 after half a step is added: the pitch of 0.95 steps is 1, the yaw of -1.9 is -1. So the turns lean to the
        // positive side, and a round drifts more than a fair random walk would.
        let step = std::f32::consts::TAU / 4096.0;
        assert!((way.y + step).abs() < 2e-5 && (way.x + step).abs() < 2e-5, "{way:?}, turn {turn}, step {step}");
        assert!((Vec3::from(pose.pos).length() - 50.0 * dt).abs() < 1e-4, "the way flown is the speed's");
        integrate(0.0, 50.0, Some(&mut n), dt, &mut pose, &world).unwrap();
        assert_eq!(n.row.offset, [0.5 * turn + 0.5 * turn, 0.25f32.mul_add(turn, -turn), 0.0]);
        assert!(integrate(0.0, 50.0, Some(&mut n), dt, &mut pose, &world).is_err(), "no vector drawn");
        assert_eq!(integrate(0.0, 50.0, Some(&mut n), 0.0, &mut pose, &world), Ok(Flown { distance: 0.0, out_of_world: false }));

        // Damping 5, the offset 0.1 rad and no random part: a twelfth of it goes back.
        let mut damped = noise([0.1, 0.0, 0.0], [amp; 3], 5.0, 1, &[[0.0; 3]]);
        integrate(0.0, 50.0, Some(&mut damped), dt, &mut start.clone(), &world).unwrap();
        assert!((damped.row.offset[0] - 0.1 * (1.0 - 5.0 * dt)).abs() < 1e-6, "{:?}", damped.row.offset);
    }

    /// A round that does not correct itself is turned by its offset once a sub-step, whatever the sub-step's length, and the
    /// offset stays.
    #[test]
    fn a_round_that_does_not_correct_itself_turns_by_its_offset() {
        let world = FlightWorld { gravity: [0.0, -9.0, 0.0], mask: BULLET_MASK };
        let mut pose = WeaponFrame { pos: [0.0; 3], stamp: 0, quat: [0.0, 0.0, 0.0, 1.0] };
        let mut n = noise([0.0, 0.05, 0.0], [0.0; 3], 0.0, 0, &[]);
        assert_eq!(Noise::sub_steps(0.1), 2);
        integrate(0.0, 1.0, Some(&mut n), 0.1, &mut pose, &world).unwrap();
        assert_eq!(n.row.offset, [0.0, 0.05, 0.0]);
        let way = forward(pose.quat);
        assert!((way[0].atan2(way[2]) - 0.1).abs() < 2e-3, "two sub-steps of 0.05 rad: {way:?}");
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
                association: 0,
                gravity_scale: 0.0,
                speed: 0.0,
                hibernation: hexf(c[4], line),
                linked: [0; 4],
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
        fn destroy(&mut self, _world: &mut World, _table: &mut ProjectileTable, _e: Entity, guid: u32) -> Result<(), String> {
            self.log.push((guid, 'D', None));
            Ok(())
        }
    }

    /// Gate G10: [`schedule`] against `FUN_005329E0` executed from the exe's bytes on MM's container
    /// (generator `weapons_damage/gates/gen_g10_schedule.py`), its four callees hooked by the same rules on
    /// both sides: per dt × parity, which callees each record gets in what order, the step's dt, `+0x68`
    /// and the flags after, the parity byte after and the processed count, bit for bit. The walk runs over
    /// a [`ProjectileTable`] built from the capture's guids, so the order is the table's. The exe's destroy runs
    /// from the bytes and leaves each of MM's records as it is (an idle pool entry, flag `0x80`), as this test's
    /// hook does; the table's '#walk' section, where it deletes rounds during the walk, is
    /// `round_spawn`'s `schedule_with_the_destroy_matches_fun_005329e0`.
    #[test]
    fn schedule_matches_fun_005329e0() {
        let table = include_str!("../gate_data/weapons/g10_schedule.tsv");
        let mut runs: Vec<(Vec<&str>, Vec<Vec<&str>>)> = Vec::new();
        for line in table.lines().skip(1).take_while(|l| !l.starts_with("#mm\t")) {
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
                    association: 0,
                    gravity_scale: 0.0,
                    speed: 0.0,
                    hibernation: 0.0,
                    linked: [0; 4],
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

    /// The `#scene` rows of G15 / G20: index, then the frame `FUN_00434F80` writes (position, the word at
    /// `+0x0C`, rotation).
    fn scene_rows(table: &str) -> Vec<WeaponFrame> {
        let mut out = Vec::new();
        for line in table.lines().filter(|l| l.starts_with("#scene\t")) {
            let c: Vec<&str> = line.split('\t').collect();
            assert_eq!(c[1].parse::<usize>().unwrap(), out.len(), "{line}");
            let w: Vec<&str> = c[2].split(',').collect();
            assert_eq!(w.len(), 8, "{line}");
            out.push(WeaponFrame {
                pos: [hexf(w[0], line), hexf(w[1], line), hexf(w[2], line)],
                stamp: hex(w[3], line),
                quat: [hexf(w[4], line), hexf(w[5], line), hexf(w[6], line), hexf(w[7], line)],
            });
        }
        out
    }

    /// Gate G15: [`step`] against `FUN_005310C0` executed from the exe's bytes on MM's record `0x20BC9130`
    /// (generator `weapons_damage/gates/gen_g15_step.py`; the pose fetch `FUN_0052FE70`, its handle refresh
    /// and `FUN_00434F10` run from the bytes, `FUN_00434F80` answering the row's SceneObject frame on both
    /// sides, the poses' old counters 0): GravityScale × speed × dt × pull-back × penetrated × ignore ×
    /// counter × (record position, SceneObject frame); the record after and the ray request, bit for bit
    /// (the flag argument's low byte). Tracer rounds (flag 8, a RuntimeFakeProjectile row inserted into the
    /// capture's container from the bytes, two rows): `FUN_0052FE70`'s `0x0052FE8E`, the straight move of the
    /// second pose and `FUN_0052FFF0`'s `0x00530005` from the bytes; the row after matches too.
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
        let scenes = scene_rows(table);
        assert_eq!(scenes.len(), 5);
        let world = FlightWorld { gravity, mask: BULLET_MASK };
        let fakes: Vec<Vec<u32>> = table.lines().filter(|l| l.starts_with("#fake\t")).map(|l| words_of(l.split('\t').nth(2).unwrap(), l)).collect();
        assert_eq!(fakes.len(), 2);
        let (mut rows, mut tracers) = (0, 0);
        for line in table.lines().filter(|l| !l.starts_with('#')).skip(1) {
            let mut c: Vec<&str> = line.split('\t').collect();
            // a tracer round's row has 3 more columns: its '#fake' row, +0x9C in, the row after
            assert!(c.len() == 36 || c.len() == 39, "{line}");
            let scene = scenes[c.remove(10).parse::<usize>().unwrap()];
            let mut rec = RuntimeProjectile {
                pose: WeaponFrame { pos: [hexf(c[6], line), hexf(c[7], line), hexf(c[8], line)], stamp: c[9].parse().unwrap(), quat },
                ray: 0,
                travelled,
                dt_acc: 0.0,
                pull_back: hexf(c[3], line),
                penetrated: hex(c[4], line),
                weapon,
                ignore: hex(c[5], line),
                association: 0,
                gravity_scale: hexf(c[0], line),
                speed: hexf(c[1], line),
                hibernation: 0.0,
                linked: [0; 4],
                flags,
            };
            let mut jobs = RayJobs { generation: 7, ..Default::default() };
            jobs.requests.extend(std::iter::repeat(RayRequest { from: [0.0; 3], to: [0.0; 3], mask: 0, ignore: 0, ignore_flag: 0, tag: 0 }).take(4));
            let own = (owner != 0).then_some(RuntimeOwnerGuid(owner));
            let calls = std::cell::RefCell::new(Vec::new());
            let mut host = G20Host { scene, calls: &calls, fake: Default::default() };
            if c.len() == 38 {
                let w = &fakes[c[35].parse::<usize>().unwrap()];
                host.fake.insert(0x4004_9F9B, FakeProjectileRow { range: f32::from_bits(w[0]), placed: frame_of(&w[1..9]), recorded: frame_of(&w[9..17]) });
                rec.flags = hex(c[36], line);
            }
            step(&mut rec, 0x4004_9F9B, own, None, hexf(c[2], line), &world, &mut jobs, &mut host).unwrap_or_else(|e| panic!("{line}: {e}"));
            assert_eq!(*calls.borrow(), ["P"], "{line}: one SceneObject frame read");
            if c.len() == 38 {
                let r = host.fake[&0x4004_9F9B];
                let w: Vec<u32> = [r.range.to_bits()].into_iter().chain(frame_words(&r.placed)).chain(frame_words(&r.recorded)).collect();
                assert_eq!(w, words_of(c[37], line), "{line}: the RuntimeFakeProjectile row");
                tracers += 1;
            }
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
        assert_eq!((rows, tracers), (1600, 320), "G15 rows, tracer rows");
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
            association: 0,
            gravity_scale: 0.0,
            speed: 42.5,
            hibernation: 0.0,
            linked: [0; 4],
            flags: PF_LAUNCHED | PF_REGISTERED,
        };
        let world = FlightWorld { gravity: [0.0, -9.0, 0.0], mask: BULLET_MASK };
        let mut jobs = RayJobs::default();
        let calls = std::cell::RefCell::new(Vec::new());
        let mut scene = G20Host { scene: WeaponFrame { pos: [0.0; 3], stamp: 0, quat: [0.0, 0.0, 0.0, 1.0] }, calls: &calls, fake: Default::default() };
        step(&mut rec, 0x4000_0003, Some(RuntimeOwnerGuid(0x4000_0001)), None, 1.0 / 60.0, &world, &mut jobs, &mut scene).unwrap();
        assert_eq!((rec.ignore, jobs.requests()[0].ignore, jobs.requests()[0].ignore_flag), (0x4000_0001, 0x4000_0001, 1));
        assert_eq!(rec.ray, 1, "generation 0, slot 0");
        step(&mut rec, 0x4000_0003, Some(RuntimeOwnerGuid(0x4000_0009)), None, 1.0 / 60.0, &world, &mut jobs, &mut scene).unwrap();
        assert_eq!(rec.ignore, 0x4000_0001, "+0x78 is set once");
    }

    /// The 0x5C bytes of a hit message read back give the message: every field the record holds, the serial the slot's.
    #[test]
    fn a_hit_message_reads_back_from_its_bytes() {
        let m = HitMessage {
            round: 0x4000_0001,
            hit: 0x4000_0002,
            body: 3,
            shape_key: 0x0002_0000,
            shape_sub: 0x0100,
            node: 0x1234,
            pos: [1.0, 2.0, 3.0],
            dir: [0.0, 0.0, 1.0],
            normal: [0.0, 1.0, 0.0],
            amount: 20.0,
            particle_key: 0x1A25_FA25,
            damage_key: 0x74FD_1BA9,
            surface_key: 0x0D97_CED0,
            no_decal: true,
            serial: 0,
        };
        assert_eq!(HitMessage::from_bytes(&m.bytes(), 7), HitMessage { serial: 7, ..m });
        let mut b = m.bytes();
        b[0x58] = 0;
        assert!(!HitMessage::from_bytes(&b, 0).no_decal);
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
        jobs.flush(&world, &RuntimePhysicalLinks::new(), &NoPhysicsActorRows).unwrap();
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

    /// The PhysicsActor rows of a test world: the keys listed hold one.
    #[derive(Debug)]
    struct Actors(Vec<u32>);

    impl PhysicsActorRows for Actors {
        fn holds_actor(&self, key: u32) -> Result<bool, String> {
            Ok(self.0.contains(&key))
        }
    }

    /// An expanded guid (flag 1) with nothing attached under it is the list alone; the objects attached under it
    /// follow it, in walk order, when they hold a PhysicsActor row; a world that cannot answer refuses the flush and
    /// keeps the queue.
    #[test]
    fn flush_expands_through_the_relation() {
        let mut jobs = RayJobs::default();
        jobs.submit(request(1.0, 0x4000_0001, 1));
        let world = Recorded { asked: Default::default() };
        let mut links = RuntimePhysicalLinks::new();
        links.insert(0x4000_0009, 0x4000_000A, 0x4000_000A, mercs2_core::LinkRecord::attached_at(0, 0x4000_000A));
        links.insert(0x4000_0009, 0x4000_000B, 0x4000_000B, mercs2_core::LinkRecord::attached_at(0, 0x4000_000B));
        links.insert(0x4000_0009, 0x4000_000C, 0x4000_000C, mercs2_core::LinkRecord::attached_at(0, 0x4000_000C));
        jobs.flush(&world, &links, &NoPhysicsActorRows).unwrap();
        assert_eq!(world.asked.borrow()[0].3, vec![0x4000_0001]);

        jobs.submit(request(1.0, 0x4000_0009, 1));
        let world = Recorded { asked: Default::default() };
        jobs.flush(&world, &links, &Actors(vec![0x4000_000A, 0x4000_000C])).unwrap();
        let walk = links.attached_under(0x4000_0009);
        let kept: Vec<u32> = walk.iter().copied().filter(|k| *k != 0x4000_000B).collect();
        assert_eq!(world.asked.borrow()[0].3, [vec![0x4000_0009], kept].concat(), "itself, then the rows' holders in walk order");

        jobs.submit(request(1.0, 0x4000_0009, 1));
        let world = Recorded { asked: Default::default() };
        let err = jobs.flush(&world, &links, &NoPhysicsActorRows).unwrap_err();
        assert!(err.contains("0x0062E540") && err.contains("0x017BF888"), "{err}");
        assert!(world.asked.borrow().is_empty());
        assert_eq!((jobs.requests().len(), jobs.generation()), (1, 2));
    }

    /// 64 keys fit, itself counted; a 65th makes the expander answer -1 and the builder keep the first 64
    /// (`0x0248CCF6`). A second guid takes what is left of the list (`0x0248CDA3`).
    #[test]
    fn the_ignore_list_holds_64_keys() {
        let mut links = RuntimePhysicalLinks::new();
        for k in 0..64u32 {
            links.insert(0x4000_0009, 0x4100_0000 + k, 0x4100_0000 + k, mercs2_core::LinkRecord::attached_at(0, 0x4100_0000 + k));
        }
        let all = Actors((0..64u32).map(|k| 0x4100_0000 + k).collect());
        let some = Actors((0..63u32).map(|k| 0x4100_0000 + k).collect());
        let r = request(1.0, 0x4000_0009, 1);
        let fits = ignore_list(&r, &links, &some).unwrap();
        assert_eq!(fits.len(), 64);
        assert_eq!(ignore_list(&r, &links, &all).unwrap(), fits, "the 65th key is dropped");

        // A second guid after a short list: cut at 64. After a full one: nothing of it.
        let mut jobs = RayJobs::default();
        let world = Recorded { asked: Default::default() };
        let extra = RaySlotExtra { word: 0, second_ignore: 0x4000_0009 };
        jobs.submit_with(request(1.0, 0x4000_0001, 1), extra);
        jobs.submit_with(r, RaySlotExtra { word: 0, second_ignore: 0x4000_0001 });
        jobs.flush(&world, &links, &all).unwrap();
        let asked = world.asked.borrow();
        assert_eq!(asked[0].3, [vec![0x4000_0001], fits[..63].to_vec()].concat());
        assert_eq!(asked[1].3, fits);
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
            association: 0,
            gravity_scale: 0.0,
            speed: 42.5,
            hibernation: 0.0,
            linked: [0; 4],
            flags: PF_LAUNCHED | PF_REGISTERED | PF_EVERY_FRAME,
        }
    }

    /// `FUN_00434F80` on a SceneObject row's `+0x00`–`+0x13` (5 words), as the test hosts hold their rows: the
    /// position copied as is (`movq`, `mov`), the rotation by
    /// [`scene_object_rotation`](mercs2_core::hibernation::scene_object_rotation), the frame's word at `+0x0C`
    /// 1. G26 checks it against the exe's bytes.
    fn scene_object_frame(w: &[u32; 5]) -> WeaponFrame {
        let q = [w[3] as u16, (w[3] >> 16) as u16, w[4] as u16, (w[4] >> 16) as u16].map(|v| v as i16);
        let quat = mercs2_core::hibernation::scene_object_rotation(q);
        WeaponFrame { pos: [f32::from_bits(w[0]), f32::from_bits(w[1]), f32::from_bits(w[2])], stamp: 1, quat }
    }

    /// SceneObject rows as the exe stores them (5 words), RuntimeSceneObject rows (frame, instance), the
    /// instances' `+0x30` words and the SetTransform calls.
    #[derive(Default)]
    pub(crate) struct Scenes {
        so: std::collections::BTreeMap<u32, [u32; 5]>,
        rso: std::collections::BTreeMap<u32, SceneRecord>,
        inst: std::collections::BTreeMap<u32, u32>,
        sets: Vec<(u32, WeaponFrame)>,
        /// After the first countdown, this guid's RuntimeSceneObject row loses its instance (G25's `link0`
        /// peek at `0x00530200`).
        zero_after_countdown: Option<u32>,
        fake: std::collections::BTreeMap<u32, FakeProjectileRow>,
    }

    impl SceneHost for Scenes {
        fn scene_frame(&self, guid: u32) -> Result<WeaponFrame, String> {
            self.so.get(&guid).map(scene_object_frame).ok_or_else(|| format!("0x{guid:08X}: no SceneObject row (0x00434F95)"))
        }
        fn set_transform(&mut self, guid: u32, frame: &WeaponFrame) -> Result<(), String> {
            self.sets.push((guid, *frame));
            Ok(())
        }
        fn write_scene_row(&mut self, guid: u32, pos: [f32; 3], quat: [i16; 4]) -> Result<bool, String> {
            let Some(row) = self.so.get_mut(&guid) else { return Ok(false) };
            let q = quat.map(|v| u32::from(v as u16));
            *row = [pos[0].to_bits(), pos[1].to_bits(), pos[2].to_bits(), q[0] | (q[1] << 16), q[2] | (q[3] << 16)];
            Ok(true)
        }
        fn scene_record(&self, guid: u32) -> Result<Option<SceneRecord>, String> {
            Ok(self.rso.get(&guid).copied())
        }
        fn set_scene_record(&mut self, guid: u32, frame: &WeaponFrame) -> Result<(), String> {
            self.rso.get_mut(&guid).expect("a row scene_record found").frame = *frame;
            Ok(())
        }
        fn instance_countdown(&mut self, instance: u32) -> Result<(), String> {
            let w = self.inst.get_mut(&instance).expect("a known instance");
            *w = w.wrapping_sub(1);
            if let Some(g) = self.zero_after_countdown.take() {
                self.rso.get_mut(&g).expect("the zeroed row").instance = 0;
            }
            Ok(())
        }
        fn fake_row(&self, guid: u32) -> Result<Option<FakeProjectileRow>, String> {
            Ok(self.fake.get(&guid).copied())
        }
        fn set_fake_row(&mut self, guid: u32, row: &FakeProjectileRow) -> Result<bool, String> {
            Ok(self.fake.insert(guid, *row).is_none())
        }
        fn remove_fake_row(&mut self, guid: u32) -> Result<(), String> {
            self.fake.remove(&guid);
            Ok(())
        }
    }

    /// One frame of one round through [`projectile_pass`] on generation 7's two flushed slots (slot 1 no hit,
    /// slot 2 a body) and no watermap, its SceneObject at the origin. Also the SetTransform calls the test host
    /// saw.
    /// One pass over one round: the pass's answer, the round's record if it still exists, and the pose writes.
    type PassOne = (Result<u32, String>, Option<RuntimeProjectile>, Vec<(u32, WeaponFrame)>);

    fn pass_one(ray: u32) -> PassOne {
        pass_one_with(ray, None, None, &ModifierMatrix::new()).0
    }

    /// [`pass_one`] with the struck object's surface (its ModifierKey row, `0x40000007`) and the round's DamageKey
    /// (`0x40000001`) held by the host, and the matrix the body verdict reads. Also returns the last ray the frame
    /// submitted (the round's next ray, the step's request), so a test can read its ignore list.
    fn pass_one_with(ray: u32, struck: Option<u32>, damage: Option<u32>, matrix: &ModifierMatrix) -> (PassOne, Option<RayRequest>) {
        let mut state = FlightState::default();
        state.jobs.generation = 7;
        state.jobs.submit(request(1.0, 0, 0));
        state.jobs.submit(request(2.0, 0, 0));
        state.jobs.flush(&Recorded { asked: Default::default() }, &RuntimePhysicalLinks::new(), &NoPhysicsActorRows).unwrap();
        let mut world = World::new();
        let e = world.spawn((round(ray),));
        state.table.insert(0x4000_0001, e);
        let links = std::cell::RefCell::new(RuntimePhysicalLinks::new());
        let frame = GameplayFrame { gravity: [0.0, -9.0, 0.0], viewers: [None; MAX_VIEWERS], links: &links, actors: &NoPhysicsActorRows };
        let water = mercs2_water::WaterWorld::new();
        let mut scenes = Scenes::default();
        scenes.so.insert(0x4000_0001, [0, 0, 0, 0, 32000 << 16]);
        let got = {
            let mut host = SceneOnly::new(&mut scenes);
            if let Some(s) = struck {
                host.modifier_key.insert(0x4000_0007, s);
            }
            if let Some(d) = damage {
                host.damage_key.insert(0x4000_0001, d);
            }
            host.physics.insert(0x4000_0001, WATER_PP);
            projectile_pass(&mut world, 1.0 / 60.0, &frame, &water.waterline(), matrix, &mut state, &mut host)
        };
        let rec = world.get::<&RuntimeProjectile>(e).ok().map(|r| *r);
        let next = state.jobs.requests().last().copied();
        ((got, rec, scenes.sets), next)
    }

    /// A round's body hit on a car (`0x40000007`, the Car surface) by the Carbine bullet's DamageKey stops the round,
    /// by the car row's `Bullet` cell (G18, `0.025`); by the default DamageKey (`0xED057225`, cell `0`) it passes
    /// through with the struck guid. A human surface keeps the stand-in stop. The rows are read from the G18 table.
    ///
    /// The pass-through's record after its frame is the exe's (PROVEN from the bytes of `mercs2_unpacked.exe`, sha256
    /// `8c179a99…`, image `pc-v10`): `FUN_00530FA0` writes the struck guid to the round's `+0x70` at `0x0053106D`
    /// (`mov [edi+0x70], edx`, `edx` the body verdict's hit guid) and returns false. The schedule `FUN_005329E0` then
    /// runs the step in the same frame (`0x00532B82`, `call 0x005310C0`, since the flags give check and step the same
    /// frame, `0x00532B32` and `0x00532B82`). The step reads `+0x70` into the next ray's ignore list with flag byte 0
    /// (`0x005312CE` `mov eax,[esi+0x70]`, `0x005312E0` `mov byte [esp+0x64],0`), submits that ray (`0x00531345`), stores
    /// the handle in `+0x60` (`0x0053134B`), and clears `+0x70` (`0x0053134E` `mov dword [esi+0x70],0`). So after the frame
    /// the round holds the next handle with `+0x70 == 0`, and the struck guid is the next ray's ignore `(0x40000007, 0)`.
    #[test]
    fn a_round_hitting_a_car_stops_or_passes_by_the_matrix_cell() {
        let t = crate::damage::tests::g18_table();
        let m = crate::damage::tests::g18_matrix(&t);
        let bullet = 0x74FD_1BA9;
        let cell = |dk| m.cell(dk, SURFACE_KEY_CAR).expect("the matrix has the DamageKey's row");
        assert!(cell(bullet) > 0.0 && cell(DEFAULT_DAMAGE_KEY) <= 0.0, "the two cases differ by the matrix's stop cell");
        // The stop: the round is finished and kept, its cast handle cleared by the resolve, as the stand-in stop was.
        let ((got, rec, _), _) = pass_one_with(0x0007_0002, Some(SURFACE_KEY_CAR), Some(bullet), &m);
        assert_eq!(got, Ok(1), "a car stop: the round is finished and counted");
        assert_eq!(rec.map(|r| (r.ray, r.penetrated)), Some((0, 0)), "a car stop: the cast handle cleared, no pass-through guid");
        // The pass-through: the round is not finished, so the step runs after the check and submits the next ray (as
        // the no-hit frame does); the step consumes the struck guid into that ray's ignore list and clears it.
        let ((got, rec, _), next) = pass_one_with(0x0007_0002, Some(SURFACE_KEY_CAR), None, &m);
        assert_eq!(got, Ok(1), "the pass goes on");
        assert_eq!(rec.map(|r| (r.ray, r.penetrated)), Some((0x0008_0001, 0)), "a car pass-through: the next ray, +0x70 cleared by the step");
        assert_eq!(next.map(|q| (q.ignore, q.ignore_flag)), Some((0x4000_0007, 0)), "a car pass-through: the next ray ignores the struck guid");
        // A man is decided by the same cells.
        let human = mercs2_formats::hash::pandemic_hash_m2("Human");
        let ((got, rec, _), _) = pass_one_with(0x0007_0002, Some(human), Some(bullet), &m);
        assert_eq!((got, rec.map(|r| r.ray)), (Ok(1), Some(0)), "a bullet stops in a man");
    }

    /// A stale handle is not finished and the round steps on; a miss in play goes through the
    /// render-transform write (a round without `0x2000`: SetTransform with the record's pose, counter 1)
    /// and steps on; a body hit reaches the object path, not ported: one `[unported]` line, and the round stops and is
    /// removed. (The engine host's refusals of a round without its rows are `mercs2_engine::round_host`'s.)
    #[test]
    fn a_resolved_ray_reaches_the_render_write_and_stops_at_a_body_hit() {
        let (got, rec, sets) = pass_one(0x0006_0001);
        assert_eq!((got, sets.len()), (Ok(1), 0));
        assert_eq!(rec.map(|r| r.ray), Some(0x0008_0001), "the step submitted the next ray");
        let (got, rec, sets) = pass_one(0x0007_0001);
        assert_eq!(got, Ok(1));
        assert_eq!(sets, vec![(0x4000_0001, WeaponFrame { pos: [0.0; 3], stamp: 1, quat: [0.0, 0.0, 0.0, 1.0] })]);
        assert_eq!(rec.map(|r| r.ray), Some(0x0008_0001), "the step after the check submitted the next ray");
        // A body hit is one `[unported]` line and a stop: the round is finished, so the schedule counts it and does not
        // step it this frame; it is not destroyed (`0x00532B55`), and its cast handle is cleared by the resolve (`0x00530640`).
        let m = crate::damage::tests::g18_matrix(&crate::damage::tests::g18_table());
        let (got, rec, sets) = pass_one_with(0x0007_0002, Some(SURFACE_KEY_CAR), Some(0x74FD_1BA9), &m).0;
        assert_eq!(got, Ok(1), "the stopped round is finished and kept: counted, the pass goes on");
        assert_eq!(rec.map(|r| r.ray), Some(0), "the resolve cleared the cast handle; no step this frame");
        assert_eq!(sets.len(), 1, "the render write (0x00530FF0) runs before the stop verdict is read");
        assert!(rec.is_some(), "the stopped round is not removed");
    }

    /// G36's rule: how the callees answer a round that stops. `clear_handle`: the resolve zeroes the cast handle
    /// (`0x00530640`); `stop_every_resolve`: every resolve is a stop (else only the first); `destroy_on_stop`: a stop
    /// destroys the round (a rule the exe does not have; a negative control).
    #[derive(Clone, Copy)]
    struct StopRule {
        clear_handle: bool,
        stop_every_resolve: bool,
        destroy_on_stop: bool,
    }

    const FAITHFUL: StopRule = StopRule { clear_handle: true, stop_every_resolve: false, destroy_on_stop: false };
    const KEEP: StopRule = StopRule { clear_handle: false, stop_every_resolve: true, destroy_on_stop: false };
    const DESTROY_ON_STOP: StopRule = StopRule { clear_handle: true, stop_every_resolve: false, destroy_on_stop: true };
    const KEEP_ONCE: StopRule = StopRule { clear_handle: false, stop_every_resolve: false, destroy_on_stop: false };
    /// The cast the step submits (`0x0053134B`), as the G36 generator's hook writes it.
    const G36_NEXT_CAST: u32 = 0x0009_0001;
    /// The cast a G36 round starts with.
    const G36_FIRST_CAST: u32 = 0x0007_0001;

    /// The callees of [`schedule`] as G36's rule answers them: `check` is the resolve (empty handle: no resolve, false),
    /// then the bounds and the render of a stop (`B`, `W`), the step `S` submitting [`G36_NEXT_CAST`].
    struct StopReplay {
        rule: StopRule,
        resolves: u32,
        calls: Vec<String>,
    }

    impl FlightCalls for StopReplay {
        fn check(&mut self, world: &mut World, e: Entity, _guid: u32) -> Result<bool, String> {
            if world.get::<&RuntimeProjectile>(e).map_err(|_| "no RuntimeProjectile row".to_string())?.ray == 0 {
                return Ok(false);
            }
            self.calls.push("H".into());
            let stop = self.rule.stop_every_resolve || self.resolves == 0;
            self.resolves += 1;
            if self.rule.clear_handle {
                world.get::<&mut RuntimeProjectile>(e).map_err(|_| "no RuntimeProjectile row".to_string())?.ray = 0;
            }
            if !stop {
                return Ok(false);
            }
            self.calls.push("B".into());
            self.calls.push("W".into());
            if self.rule.destroy_on_stop {
                self.calls.push("D".into());
            }
            Ok(true)
        }
        fn bounds(&mut self, _world: &mut World, _e: Entity, _guid: u32) -> Result<(), String> {
            self.calls.push("B".into());
            Ok(())
        }
        fn step(&mut self, world: &mut World, e: Entity, _guid: u32, _dt: f32) -> Result<(), String> {
            self.calls.push("S".into());
            world.get::<&mut RuntimeProjectile>(e).map_err(|_| "no RuntimeProjectile row".to_string())?.ray = G36_NEXT_CAST;
            Ok(())
        }
        fn destroy(&mut self, _world: &mut World, _table: &mut ProjectileTable, _e: Entity, _guid: u32) -> Result<(), String> {
            self.calls.push("D".into());
            Ok(())
        }
    }

    /// One round of G36's seed (flags `flags`, cast handle pending) through `frames` schedule frames of `dt` = 1/60 under
    /// `rule`: per frame the calls (`-` for none), the count, the cast handle, the flags, `+0x68` as bits and the parity before.
    fn g36_replay(rule: StopRule, flags: u32, frames: usize) -> Vec<(String, u32, u32, u32, u32, u32)> {
        let mut world = World::new();
        let mut t = ProjectileTable::default();
        let rec = RuntimeProjectile {
            pose: WeaponFrame { pos: [0.0; 3], stamp: 0, quat: [0.0, 0.0, 0.0, 1.0] },
            ray: G36_FIRST_CAST,
            travelled: 0.0,
            dt_acc: 0.0,
            pull_back: 0.0,
            penetrated: 0,
            weapon: 0,
            ignore: 0,
            association: 0,
            gravity_scale: 0.0,
            speed: 0.0,
            hibernation: 0.0,
            linked: [0; 4],
            flags,
        };
        let e = world.spawn((rec,));
        t.insert(0x40AB_C123, e);
        let mut parity = 0u8;
        let mut replay = StopReplay { rule, resolves: 0, calls: Vec::new() };
        let mut out = Vec::new();
        for _ in 0..frames {
            replay.calls.clear();
            let before = u32::from(parity);
            let count = schedule(&mut world, &mut t, &mut parity, 1.0 / 60.0, &mut replay).unwrap();
            let r = *world.get::<&RuntimeProjectile>(e).unwrap();
            let calls = if replay.calls.is_empty() { "-".to_string() } else { replay.calls.join(",") };
            out.push((calls, count, r.ray, r.flags, r.dt_acc.to_bits(), before));
        }
        out
    }

    /// G36 (`gate_data/weapons/g36_stop_persist.tsv`, the exe's schedule and check run from its bytes by
    /// `docs/reverse_engineer/weapons_damage/gates/gen_g36_stop_persist.py`): a round that stops is finished and kept,
    /// the next frame's check finds its cast handle 0 and the step runs, and the handle is cleared by the stop's resolve.
    /// The two negative controls are rules the exe does not have; each must disagree with the rows.
    #[test]
    fn a_stopped_round_is_kept_and_stepped_the_next_frame_as_the_exe_does() {
        let table = include_str!("../gate_data/weapons/g36_stop_persist.tsv");
        let rows: Vec<Vec<&str>> = table.lines().skip(1).map(|l| l.split('\t').collect()).collect();
        assert_eq!(rows.len(), 24, "the generator writes 2 variants x 2 flag sets x 6 frames");
        let mut faithful_d00 = Vec::new();
        for group in rows.chunks_exact(6) {
            let (variant, flags) = (group[0][0], hex(group[0][1], "g36"));
            let rule = match variant {
                "faithful" => FAITHFUL,
                "keep" => KEEP,
                other => panic!("g36: unknown variant {other}"),
            };
            let got = g36_replay(rule, flags, 6);
            for (f, row) in group.iter().enumerate() {
                assert_eq!(row[2].parse::<usize>().unwrap(), f, "g36 frame order");
                let want = (
                    row[4].to_string(),
                    row[5].parse::<u32>().unwrap(),
                    hex(row[6], "g36"),
                    hex(row[7], "g36"),
                    hex(row[8], "g36"),
                    row[3].parse::<u32>().unwrap(),
                );
                assert_eq!(got[f], want, "g36 {variant} flags 0x{flags:08X} frame {f}");
            }
            if variant == "faithful" && flags == 0xD00 {
                faithful_d00 = got;
            }
        }
        assert_eq!(faithful_d00.len(), 6);
        assert_ne!(g36_replay(DESTROY_ON_STOP, 0xD00, 6), faithful_d00, "a destroy on stop disagrees with the exe's rows");
        assert_ne!(g36_replay(KEEP_ONCE, 0xD00, 6), faithful_d00, "a cast handle kept after the stop disagrees with the exe's rows");
    }

    /// [`pose_fetch`] without a tracer: both poses are the SceneObject frame, the first counter
    /// `max(old, max(word, 1) + 1) + 1`, the second `max(old, first) + 1`, a signalling NaN position quieted
    /// by the x87 copies; with a tracer the first is the row's frame A (`max(old, its counter) + 1`) and
    /// the second the SceneObject frame (`max(old, max(word, 1) + 1) + 1`), each read once.
    #[test]
    fn pose_fetch_reads_the_scene_object_frame() {
        let frame = WeaponFrame { pos: [f32::from_bits(0x7F80_0001), 2.0, 3.0], stamp: 0, quat: [0.0, 0.6, 0.0, 0.8] };
        let calls = std::cell::RefCell::new(Vec::new());
        let mut host = G20Host { scene: frame, calls: &calls, fake: Default::default() };
        let (p1, p2) = pose_fetch(&host, 0x4000_0001, PF_LAUNCHED, (0, 9)).unwrap();
        assert_eq!((p1.stamp, p2.stamp), (3, 10));
        assert_eq!((p1.pos[0].to_bits(), p1.pos[1], p1.quat, p2.pos[0].to_bits()), (0x7FC0_0001, 2.0, frame.quat, 0x7FC0_0001));
        assert_eq!(calls.borrow().join(","), "P", "no tracer: the SceneObject frame alone");
        let placed = WeaponFrame { pos: [5.0, 6.0, f32::from_bits(0xFF80_0002)], stamp: 7, quat: [0.5; 4] };
        calls.borrow_mut().clear();
        let err = pose_fetch(&host, 0x4000_0001, PF_TRACER, (9, 1)).unwrap_err();
        assert!(err.contains("0x0052FEAA") && err.contains("no RuntimeFakeProjectile row"), "{err}");
        assert!(calls.borrow().is_empty(), "the row is read before the SceneObject frame");
        host.fake.insert(0x4000_0001, FakeProjectileRow { range: 1.0, placed, recorded: frame });
        let (p1, p2) = pose_fetch(&host, 0x4000_0001, PF_TRACER, (9, 1)).unwrap();
        assert_eq!((p1.pos[0], p1.pos[2].to_bits(), p1.stamp, p1.quat), (5.0, 0xFFC0_0002, 10, placed.quat));
        assert_eq!((p2.pos[0].to_bits(), p2.stamp, p2.quat), (0x7FC0_0001, 3, frame.quat));
    }

    /// A water hit sets flag 4 and comes back as the water point, its distance and the ray's direction.
    #[test]
    fn a_water_hit_sets_flag_4() {
        let mut jobs = RayJobs { generation: 3, ..Default::default() };
        let r = RayRequest { from: [0.0, 4.0, 0.0], to: [0.0, -4.0, 0.0], mask: BULLET_MASK, ignore: 0, ignore_flag: 1, tag: 0 };
        let handle = jobs.submit(r);
        jobs.flush(&Recorded { asked: Default::default() }, &RuntimePhysicalLinks::new(), &NoPhysicsActorRows).unwrap();
        let mut rec = round(handle);
        let got = resolve(&mut rec, &jobs, 0.0, &mut |p, flag| {
            assert_eq!((p, flag), ([0.0, -4.0, 0.0], 1));
            (true, Some(-1.0))
        });
        assert_eq!(got, Ok(RayResult::Water(WaterHit { point: [0.0, -1.0, 0.0], distance: 5.0, dir: [0.0, -1.0, 0.0] })));
        assert_eq!((rec.ray, rec.flags & PF_WATER), (0, PF_WATER));
    }

    /// The game's check of round `0x40000001` on a water hit, with `rows` giving the host its SceneObject
    /// templates and DamageKey / ProjectilePhysics rows (G18's matrix, a uniform watermap at 0): the check's
    /// answer, the queued messages, the host's SetTransform count and the record's flags.
    fn water_check(rows: impl FnOnce(&mut SceneOnly<'_, Scenes>)) -> (Result<bool, String>, Vec<HitMessage>, usize, u32) {
        let mut jobs = RayJobs { generation: 3, ..Default::default() };
        let handle = jobs.submit(RayRequest { from: [8.0, 4.0, 8.0], to: [8.0, -4.0, 8.0], mask: BULLET_MASK, ignore: 0, ignore_flag: 1, tag: 0 });
        jobs.flush(&Recorded { asked: Default::default() }, &RuntimePhysicalLinks::new(), &NoPhysicsActorRows).unwrap();
        let mut ww = mercs2_water::WaterWorld::new();
        ww.set_watermap(mercs2_water::Watermap::uniform(4, 8.0, 0.0, true));
        let water = ww.waterline();
        let t = crate::damage::tests::g18_table();
        let matrix = crate::damage::tests::g18_matrix(&t);
        let mut world = World::new();
        let e = world.spawn((round(handle),));
        let links = std::cell::RefCell::new(RuntimePhysicalLinks::new());
        let frame = GameplayFrame { gravity: [0.0, -9.0, 0.0], viewers: [None; MAX_VIEWERS], links: &links, actors: &NoPhysicsActorRows };
        let mut hits = Vec::new();
        let (mut scenes, mut spawn) = (Scenes::default(), crate::round_spawn::RoundSpawn::default());
        scenes.so.insert(0x4000_0001, [0, 0, 0, 0, 32000 << 16]);
        let mut host = SceneOnly::new(&mut scenes);
        rows(&mut host);
        let mut flight =
            Flight { frame: &frame, jobs: &mut jobs, mask: BULLET_MASK, water: &water, level: 0.0, matrix: &matrix, hits: &mut hits, spawn: &mut spawn, host: &mut host };
        let got = flight.check(&mut world, e, 0x4000_0001);
        let flags = world.get::<&RuntimeProjectile>(e).unwrap().flags;
        (got, hits, scenes.sets.len(), flags)
    }

    /// The ProjectilePhysics row [`water_check`]'s rounds read.
    const WATER_PP: ProjectilePhysics = ProjectilePhysics {
        mass: 0.0,
        damage: 9.0,
        damage_dropoff: 0.15,
        damage_dropoff_start: 15.0,
        damage_dropoff_stop: 50.0,
        damage_minimum: 4.5,
        gravity_scale: 0.0,
        hero_multiplier: 3.0,
        fired_from_weapon: 0,
    };

    /// A spawned round has no DamageKey or ProjectilePhysics row of its own (the spawn copies none,
    /// `FUN_00531850`): its water hit reads its SceneObject template's rows (`FUN_005857E0` →
    /// `FUN_00649C00`, one hop through `+0x14`), the same message as a round holding those rows itself. With
    /// neither, the default key `0xED057225` and no ProjectilePhysics.
    #[test]
    fn a_water_hit_reads_the_rounds_template_rows() {
        let own = water_check(|h| {
            h.damage_key.insert(0x4000_0001, 0x19FC_10AC);
            h.physics.insert(0x4000_0001, WATER_PP);
        });
        let template = water_check(|h| {
            h.templates.insert(0x4000_0001, 0x8000_AF92);
            h.damage_key.insert(0x8000_AF92, 0x19FC_10AC);
            h.physics.insert(0x8000_AF92, WATER_PP);
        });
        assert!(own.0.is_ok() && template.0.is_ok(), "{:?} {:?}", own.0, template.0);
        assert_eq!(template.1, own.1, "the template's rows give the round's own rows' message");
        assert_eq!((template.1[0].damage_key, template.1[0].amount), (0x19FC_10AC, 9.0));
        let none = water_check(|h| {
            h.templates.insert(0x4000_0001, 0x8000_AF92);
        });
        assert_eq!(none.1[0].damage_key, DEFAULT_DAMAGE_KEY);
        assert_ne!(none.1, own.1);
    }

    /// The game's check on a water hit: the round's DamageKey and ProjectilePhysics rows feed
    /// [`water_hit`], its message is queued on the flight state, and the check then goes through the
    /// render-transform write (one SetTransform).
    #[test]
    fn a_water_hit_queues_its_message_for_the_consumer() {
        let (got, hits, sets, flags) = water_check(|h| {
            h.damage_key.insert(0x4000_0001, 0x19FC_10AC);
            h.physics.insert(0x4000_0001, WATER_PP);
        });
        assert!(got.is_ok(), "{got:?}");
        assert_eq!(sets, 1, "the render-transform write's SetTransform");
        assert_eq!(hits.len(), 1, "one message queued");
        let m = hits[0];
        assert_eq!((m.round, m.damage_key, m.surface_key, m.amount, m.no_decal), (0x4000_0001, 0x19FC_10AC, WaterHit::SURFACE_KEY, 9.0, true));
        assert_eq!(flags & PF_WATER, PF_WATER);
    }


    /// Gate G21: [`resolve`] then [`water_hit`] against `FUN_005305E0` run from the exe's bytes from its
    /// entry to its return on MM's record `0x20BC9130` (the notes repo's
    /// `weapons_damage/gates/gen_g21_water_hit.py`): two geometries (one clamped to `to`), the capture's
    /// matrix (G18's) and an empty one, no DamageKey and four keys, no ProjectilePhysics and six (a zero
    /// and a NaN dropoff, a NaN stop, a NaN minimum), five travelled values (one NaN) and the hero flag. The port asks the same queries, and returns the same
    /// verdict, hit guid and position, `+0x64`, `+0x9C`, and posts the same 0x5C bytes, except the five the
    /// exe never writes (`+0x15`, `+0x1B`, `+0x59`–`+0x5B`), which the generator's stack fill shows as
    /// `0xA5` and the port writes 0.
    #[test]
    fn water_hit_matches_fun_005305e0() {
        let table = include_str!("../gate_data/weapons/g21_water_hit.tsv");
        let head: Vec<&str> = table.lines().next().unwrap().split_whitespace().collect();
        let gen: u16 = head[2].parse().unwrap();
        let flags0 = hex(head[4], head[4]);
        let guid = hex(head[6], head[6]);
        let level = hexf(head[8], head[8]);
        let t = crate::damage::tests::g18_table();
        let (mm, empty) = (crate::damage::tests::g18_matrix(&t), ModifierMatrix::new());
        const UNWRITTEN: [usize; 5] = [0x15, 0x1B, 0x59, 0x5A, 0x5B];
        let (mut rows, mut posted, mut physics_read, mut stops, mut misses) = (0, 0, 0, 0, 0);
        for (line, c) in hit_rows(table) {
            assert_eq!(c.len(), 20, "{line}");
            let ft: Vec<f32> = c[2].split(',').map(|v| hexf(v, line)).collect();
            let request = RayRequest { from: [ft[0], ft[1], ft[2]], to: [ft[3], ft[4], ft[5]], mask: BULLET_MASK, ignore: 0, ignore_flag: 1, tag: 0 };
            let hit = WorldRayHit {
                point: Vec3::new(101.5, -2.0, 202.0),
                normal: Vec3::new(0.6, 0.8, 0.0),
                fraction: 0.25,
                owner_guid: 0,
                owner_kind: 0,
                owner_flag_15: false,
                link_index: 0,
                surface: [4, 3],
                surface_flag: 2,
                shape_keys: [0; 8],
            };
            let jobs = RayJobs { generation: gen, flushed: vec![request; 5], results: vec![Some(hit); 5], ..Default::default() };
            let mut rec = round((u32::from(gen.wrapping_sub(1)) << 16) | 5);
            rec.flags = flags0 | hex(c[7], line);
            rec.travelled = hexf(c[6], line);
            let matrix = match c[3] {
                "mm" => &mm,
                "empty" => &empty,
                m => panic!("{line}: matrix {m}"),
            };
            let key = (c[4] != "-").then(|| DamageKeyComponent(hex(c[4], line)));
            let pp = (c[5] != "-").then(|| {
                let w: Vec<f32> = c[5].split(',').map(|v| hexf(v, line)).collect();
                ProjectilePhysics {
                    mass: 0.0,
                    damage: w[0],
                    damage_dropoff: w[1],
                    damage_dropoff_start: w[2],
                    damage_dropoff_stop: w[3],
                    damage_minimum: w[4],
                    gravity_scale: 0.0,
                    hero_multiplier: w[5],
                    fired_from_weapon: 0,
                }
            });
            let queries: Vec<Vec<u32>> =
                c[18].split(';').map(|q| q.split(',').map(|v| if v.starts_with("0x") { hex(v, line) } else { v.parse().unwrap() }).collect()).collect();
            let mut asked = 0;
            let got = resolve(&mut rec, &jobs, level, &mut |p, flag| {
                let q = &queries[asked];
                asked += 1;
                assert_eq!((p.map(f32::to_bits), u32::from(flag)), ([q[0], q[1], q[2]], q[3]), "{line}: query {asked}");
                (q[4] == 1, (q[5] == 1).then_some(f32::from_bits(q[6])))
            })
            .unwrap_or_else(|e| panic!("{line}: {e}"));
            assert_eq!(asked, queries.len(), "{line}: the queries");
            let RayResult::Water(w) = got else { panic!("{line}: not a water hit: {got:?}") };
            let mut hits = Vec::new();
            let outcome = water_hit(&mut rec, guid, &w, key, pp.as_ref(), matrix, &mut hits);
            let seed = 0xDEAD_BEEF;
            let (stop, hit_b, hguid, hpos) = match outcome {
                HitOutcome::Miss => (0, 0, seed, [seed; 3]),
                HitOutcome::Stop => (1, 1, seed, [seed; 3]),
                HitOutcome::PassThrough { guid, pos } => (0, 1, guid, pos.map(f32::to_bits)),
            };
            let exe_out: Vec<u32> = (8..17).map(|i| if i < 11 { c[i].parse().unwrap() } else { hex(c[i], line) }).collect();
            let port_out = vec![1, stop, hit_b, hguid, hpos[0], hpos[1], hpos[2], rec.travelled.to_bits(), rec.flags];
            assert_eq!(port_out, exe_out, "{line}: al, stop, hit, guid, pos, +0x64, +0x9C");
            let calls: Vec<&str> = c[17].split(',').collect();
            assert_eq!(calls.contains(&"P"), matrix.cell(WaterHit::SURFACE_KEY, key.map_or(DEFAULT_DAMAGE_KEY, |k| k.0)).is_some_and(|m| m > 0.0), "{line}: the ProjectilePhysics read");
            match (c[19], hits.as_slice()) {
                ("-", []) => misses += 1,
                (exe, [m]) => {
                    let mut port = m.bytes().to_vec();
                    let exe: Vec<u8> = (0..exe.len()).step_by(2).map(|i| u8::from_str_radix(&exe[i..i + 2], 16).unwrap()).collect();
                    assert_eq!(exe.len(), 0x5C, "{line}");
                    for &o in &UNWRITTEN {
                        assert_eq!((exe[o], port[o]), (0xA5, 0), "{line}: message +0x{o:02X} is unwritten stack");
                        port[o] = 0xA5;
                    }
                    assert_eq!(port, exe, "{line}: the message");
                    posted += 1;
                }
                (exe, port) => panic!("{line}: exe posted {exe}, port {port:?}"),
            }
            physics_read += usize::from(calls.contains(&"P"));
            stops += stop as usize;
            rows += 1;
        }
        assert_eq!((rows, posted, misses, physics_read, stops), (1830, 1827, 3, 183, 549), "G21 rows, posts, no-physics returns, physics reads, stops");
    }

    /// The `#`-headed gate tables of the notes repo's `weapons_damage/gates/gen_g19_hit_check.py`.
    fn hit_rows(table: &str) -> impl Iterator<Item = (&str, Vec<&str>)> {
        table.lines().filter(|l| !l.starts_with('#')).skip(1).map(|l| (l, l.split('\t').collect()))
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
            let jobs = RayJobs { generation: gen, flushed: vec![request; 5], results: vec![Some(hit); 5], ..Default::default() };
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

    /// G20's scene: `FUN_00434F80` answers the row's frame (logged P); the render-transform write
    /// `FUN_0052FCA0`, which the generator hooks, is logged W where it reaches the host (the record has
    /// `0x2000` and no RuntimeSceneObject row, so its one write is the SceneObject row's). G25 gates the write.
    /// G15 and the unit tests use it too, the SceneObject frame fixed. `fake`: the RuntimeFakeProjectile rows.
    struct G20Host<'a> {
        scene: WeaponFrame,
        calls: &'a std::cell::RefCell<Vec<&'static str>>,
        fake: std::collections::BTreeMap<u32, FakeProjectileRow>,
    }

    impl SceneHost for G20Host<'_> {
        fn scene_frame(&self, _guid: u32) -> Result<WeaponFrame, String> {
            self.calls.borrow_mut().push("P");
            Ok(self.scene)
        }
        fn set_transform(&mut self, _guid: u32, _frame: &WeaponFrame) -> Result<(), String> {
            self.calls.borrow_mut().push("W");
            Ok(())
        }
        fn write_scene_row(&mut self, _guid: u32, _pos: [f32; 3], _quat: [i16; 4]) -> Result<bool, String> {
            self.calls.borrow_mut().push("W");
            Ok(true)
        }
        fn scene_record(&self, _guid: u32) -> Result<Option<SceneRecord>, String> {
            Ok(None)
        }
        fn set_scene_record(&mut self, _guid: u32, _frame: &WeaponFrame) -> Result<(), String> {
            panic!("G20's round has no RuntimeSceneObject row")
        }
        fn instance_countdown(&mut self, _instance: u32) -> Result<(), String> {
            panic!("G20's round has no RuntimeSceneObject row")
        }
        fn fake_row(&self, guid: u32) -> Result<Option<FakeProjectileRow>, String> {
            Ok(self.fake.get(&guid).copied())
        }
        fn set_fake_row(&mut self, guid: u32, row: &FakeProjectileRow) -> Result<bool, String> {
            Ok(self.fake.insert(guid, *row).is_none())
        }
        fn remove_fake_row(&mut self, guid: u32) -> Result<(), String> {
            self.fake.remove(&guid);
            Ok(())
        }
    }

    /// Gate G20: [`check`] against `FUN_00530FA0` run from the exe's bytes on MM's record `0x20BC9130` (+0x88
    /// 0, so the bounds are the world box), the resolve `FUN_005305E0` hooked by the row's outcome on both
    /// sides, the render write `FUN_0052FCA0` logged (W), the pose fetch `FUN_0052FE70` and `FUN_00434F10` run
    /// from the bytes with `FUN_00434F80` answering the row's SceneObject frame on both sides (logged P): the
    /// result, the callees reached, `+0x6C`, `+0x70`, `+0x60` and `+0x9C`, bit for bit. Tracer rounds (flag 8,
    /// `0x2000` clear): a RuntimeFakeProjectile row inserted into the capture's container from the bytes, its
    /// range 0, one ulp below / equal to / one ulp above `+0x64`, or a NaN, `+0x64` as captured or a NaN, each
    /// outcome; the cut `0x0053107F` from the bytes, and the row after (gone or as it was) matches. The
    /// generator's peeks assert the byte the check returns is the stop byte the resolve wrote.
    #[test]
    fn check_matches_fun_00530fa0() {
        let table = include_str!("../gate_data/weapons/g20_hit_check.tsv");
        let head: Vec<&str> = table.lines().next().unwrap().split_whitespace().collect();
        let flags0 = hex(head[2], head[2]);
        let quat = [hexf(head[6], head[6]), hexf(head[7], head[7]), hexf(head[8], head[8]), hexf(head[9], head[9])];
        let scenes = scene_rows(table);
        assert_eq!(scenes.len(), 2);
        let fakes: Vec<Vec<u32>> = table.lines().filter(|l| l.starts_with("#fake\t")).map(|l| words_of(l.split('\t').nth(2).unwrap(), l)).collect();
        assert_eq!(fakes.len(), 5);
        let fake_of = |w: &[u32]| FakeProjectileRow { range: f32::from_bits(w[0]), placed: frame_of(&w[1..9]), recorded: frame_of(&w[9..17]) };
        let (mut rows, mut tracers, mut cuts) = (0, 0, 0);
        for (line, mut c) in hit_rows(table) {
            // a tracer round's row has 4 more columns: +0x64 in, its '#fake' row, +0x9C in, the row after
            assert!(c.len() == 16 || c.len() == 20, "{line}");
            let scene = scenes[c.remove(9).parse::<usize>().unwrap()];
            let mut rec = round(hex(c[0], line));
            rec.flags = flags0;
            rec.pose = WeaponFrame { pos: [hexf(c[6], line), hexf(c[7], line), hexf(c[8], line)], stamp: head[4].parse().unwrap(), quat };
            let calls_cell = std::cell::RefCell::new(Vec::new());
            let mut host = G20Host { scene, calls: &calls_cell, fake: Default::default() };
            if c.len() == 19 {
                rec.travelled = hexf(c[15], line);
                host.fake.insert(0x4004_9F9B, fake_of(&fakes[c[16].parse::<usize>().unwrap()]));
                rec.flags = hex(c[17], line);
            }
            let outcome = match c[1] {
                "stale" => None,
                "miss" => Some(HitOutcome::Miss),
                "stop" => Some(HitOutcome::Stop),
                _ => Some(HitOutcome::PassThrough { guid: hex(c[2], line), pos: [hexf(c[3], line), hexf(c[4], line), hexf(c[5], line)] }),
            };
            let got = check(
                &mut rec,
                0x4004_9F9B,
                &[None; MAX_VIEWERS],
                |r, _| {
                    calls_cell.borrow_mut().push("R");
                    r.ray = 0;
                    Ok(outcome)
                },
                &mut host,
            )
            .unwrap_or_else(|e| panic!("{line}: {e}"));
            let calls = calls_cell.borrow().join(",");
            let calls = if calls.is_empty() { "-".to_string() } else { calls };
            assert_eq!((u8::from(got).to_string(), calls), (c[9].to_string(), c[10].to_string()), "{line}");
            assert_eq!([rec.pull_back.to_bits(), rec.penetrated, rec.ray, rec.flags], [11, 12, 13, 14].map(|i| hex(c[i], line)), "{line}: the record");
            if c.len() == 19 {
                let after = host.fake.get(&0x4004_9F9B).map_or("-".to_string(), |r| {
                    [r.range.to_bits()].into_iter().chain(frame_words(&r.placed)).chain(frame_words(&r.recorded)).map(|w| format!("0x{w:08X}")).collect::<Vec<_>>().join(",")
                });
                assert_eq!(after, c[18], "{line}: the RuntimeFakeProjectile row");
                tracers += 1;
                cuts += usize::from(after == "-");
            }
            rows += 1;
        }
        assert_eq!((rows, tracers, cuts), (125, 41, 3), "G20 rows, tracer rows, cuts");
    }

    fn words_of(s: &str, line: &str) -> Vec<u32> {
        s.split(',').map(|w| hex(w, line)).collect()
    }

    fn frame_of(w: &[u32]) -> WeaponFrame {
        WeaponFrame { pos: [w[0], w[1], w[2]].map(f32::from_bits), stamp: w[3], quat: [w[4], w[5], w[6], w[7]].map(f32::from_bits) }
    }

    fn frame_words(f: &WeaponFrame) -> Vec<u32> {
        f.pos.iter().map(|v| v.to_bits()).chain([f.stamp]).chain(f.quat.iter().map(|v| v.to_bits())).collect()
    }

    /// Gate G25: [`render`] (and so [`record_poses`] and [`place_flight`](crate::round_spawn::place_flight))
    /// against `FUN_0052FCA0` run from the exe's bytes on MM's record `0x20BC9130` (the notes repo's
    /// `weapons_damage/gates/gen_g25_render.py render`; its slot `0x028F6000`, the computed jump to
    /// `0x0052FDD0`, `FUN_005300E0`, `FUN_0052FCF0`, `FUN_00530200` and the row lookups from the bytes,
    /// SetTransform `FUN_006658B0` logged, the two poses' old counters 0): five seeds (the round with a
    /// SceneObject row only; the hero with a RuntimeSceneObject row, its counter as captured and 3, its
    /// instance 0; a guid with no row), flags with and without `0x2000` and `0x40`, four link lists, six
    /// poses (a quiet NaN position, i16 wraps, NaN and out-of-range rotations, counters 0 and `0xFFFFFFFF`;
    /// pose 5: signalling NaNs with payloads in the position, both signs, which the x87 copy quiets keeping the
    /// payload, and one in the rotation, which `movq` copies unchanged). After each call, every watched SceneObject row, the hero's RuntimeSceneObject frame, its
    /// instance's `+0x30` and the SetTransform calls match bit for bit, and each retail crash is the port's
    /// error naming its address. Tracer rounds (`<seed>+<n>`, flag 8, two RuntimeFakeProjectile rows: counters
    /// that wrap, signalling NaNs with payloads): `FUN_005300E0`'s `0x005300F8` (frame B and the record's pose)
    /// and `FUN_0052FDD0`'s `0x0052FDE2` (frame A takes `p1`, the SceneObject `p2`), and the row after matches.
    #[test]
    fn render_matches_fun_0052fca0() {
        let table = include_str!("../gate_data/weapons/g25_render.tsv");
        let head: Vec<&str> = table.lines().next().unwrap().split_whitespace().collect();
        let (guid, hero, noso, inst) = (hex(head[4], head[4]), hex(head[6], head[6]), hex(head[8], head[8]), hex(head[10], head[10]));
        let mut so = Vec::new();
        let mut rso = None;
        let mut poses = Vec::new();
        let mut fakes = Vec::new();
        let fake_of = |w: &[u32]| FakeProjectileRow { range: f32::from_bits(w[0]), placed: frame_of(&w[1..9]), recorded: frame_of(&w[9..17]) };
        for line in table.lines().filter(|l| ["#so\t", "#rso\t", "#pose\t", "#fake\t"].iter().any(|p| l.starts_with(p))) {
            let c: Vec<&str> = line.split('\t').collect();
            let w = words_of(c[2], line);
            match c[0] {
                "#so" => so.push((hex(c[1], line), <[u32; 5]>::try_from(w).unwrap())),
                "#rso" => rso = Some((hex(c[1], line), frame_of(&w), hex(c[3], line), hex(c[4], line))),
                "#fake" => fakes.push(fake_of(&w)),
                _ => poses.push(frame_of(&w)),
            }
        }
        let (rso_guid, rso_frame, rso_inst, inst30) = rso.expect("the #rso line");
        assert_eq!((rso_guid, rso_inst, so.len(), poses.len(), fakes.len()), (hero, inst, 7, 6, 2));
        let (mut rows, mut crashes, mut sets, mut linked, mut tracers) = (0, 0, 0, 0, 0);
        for line in table.lines().filter(|l| !l.starts_with('#')).skip(1) {
            let c: Vec<&str> = line.split('\t').collect();
            // a tracer round's row ("<seed>+<n>") has a 13th column: its RuntimeFakeProjectile row after
            let (seed, fake) = match c[0].split_once('+') {
                Some((s, n)) => (s, Some(fakes[n.parse::<usize>().unwrap()])),
                None => (c[0], None),
            };
            assert_eq!(c.len(), if fake.is_some() { 13 } else { 12 }, "{line}");
            let mut host = Scenes { so: so.iter().copied().collect(), ..Scenes::default() };
            let mut record = SceneRecord { frame: rso_frame, instance: rso_inst };
            let g = match seed {
                "round" => guid,
                "noso" => noso,
                "herolow" => {
                    record.frame.stamp = 3;
                    hero
                }
                "hero0" => {
                    record.instance = 0;
                    hero
                }
                "link0" => {
                    host.zero_after_countdown = Some(hero);
                    hero
                }
                "hero" => hero,
                s => panic!("{line}: seed {s}"),
            };
            host.rso.insert(hero, record);
            host.inst.insert(inst, inst30);
            if let Some(f) = fake {
                host.fake.insert(g, f);
            }
            let flags = hex(c[1], line);
            let rec = RuntimeProjectile {
                pose: poses[c[6].parse::<usize>().unwrap()],
                linked: [2, 3, 4, 5].map(|i| hex(c[i], line)),
                flags,
                ..round(0)
            };
            let got = render(&rec, g, &mut host);
            match c[7] {
                "-" => got.unwrap_or_else(|e| panic!("{line}: {e}")),
                at => {
                    let err = got.expect_err(line);
                    assert!(err.contains(at), "{line}: {err}");
                    crashes += 1;
                }
            }
            let so_after: Vec<String> = so.iter().map(|(k, _)| host.so[k].iter().map(|w| format!("0x{w:08X}")).collect::<Vec<_>>().join(",")).collect();
            assert_eq!(so_after.join(";"), c[8], "{line}: the SceneObject rows");
            assert_eq!(frame_words(&host.rso[&hero].frame), words_of(c[9], line), "{line}: the RuntimeSceneObject frame");
            assert_eq!(host.inst[&inst], hex(c[10], line), "{line}: the instance's +0x30");
            let port_sets: Vec<String> = host
                .sets
                .iter()
                .map(|(k, f)| format!("0x{k:08X}:{}", frame_words(f).iter().map(|w| format!("0x{w:08X}")).collect::<Vec<_>>().join(",")))
                .collect();
            assert_eq!(if port_sets.is_empty() { "-".to_string() } else { port_sets.join(";") }, c[11], "{line}: SetTransform");
            if fake.is_some() {
                let r = host.fake[&g];
                let w: Vec<u32> = [r.range.to_bits()].into_iter().chain(frame_words(&r.placed)).chain(frame_words(&r.recorded)).collect();
                assert_eq!(w, words_of(c[12], line), "{line}: the RuntimeFakeProjectile row");
                tracers += 1;
            }
            sets += host.sets.len();
            linked += usize::from(flags & 0x40 != 0);
            rows += 1;
        }
        assert_eq!((rows, crashes, sets, linked, tracers), (246, 42, 84, 90, 108), "G25 rows, crashes, SetTransform calls, rows with links, tracer rows");
    }

    /// A tracer round with no RuntimeFakeProjectile row: the render's pose read and the place's write go
    /// through the null row the handle gives in the exe, refused by name here.
    #[test]
    fn a_tracer_round_without_its_row_is_refused() {
        let rec = RuntimeProjectile { flags: PF_TRACER | PF_HALF_RATE, ..round(0) };
        let err = render(&rec, 0x4000_0001, &mut Scenes::default()).unwrap_err();
        assert!(err.contains("0x00530114") && err.contains("no RuntimeFakeProjectile row"), "{err}");
        let f = rec.pose;
        let err = crate::round_spawn::place_flight(&mut Scenes::default(), 0x4000_0001, PF_TRACER, &[0; 4], &f, &f).unwrap_err();
        assert!(err.contains("0x0052FE00") && err.contains("no RuntimeFakeProjectile row"), "{err}");
        let mut rec = RuntimeProjectile { flags: PF_TRACER | PF_HALF_RATE, ray: 1, ..round(0) };
        let mut host = Scenes::default();
        host.so.insert(0x4000_0001, [0; 5]);
        let err = check(&mut rec, 0x4000_0001, &[None; MAX_VIEWERS], |_, _| Ok(Some(HitOutcome::Miss)), &mut host).unwrap_err();
        assert!(err.contains("0x00530114") && err.contains("no RuntimeFakeProjectile row"), "the render reads the row first: {err}");
    }

    /// Gate G26: frames of a round, [`step`] and [`check`] in the exe's order on MM's record `0x20BC9130`
    /// (`gen_g25_render.py frames`): `FUN_005310C0` and `FUN_00530FA0` run from the bytes, the render
    /// `FUN_0052FCA0` → `FUN_0052FDD0` writing the round's SceneObject row and `FUN_00434F80` reading it back
    /// for the next step (both from the bytes; the port's host holds the row's words and reads them with
    /// [`scene_object_frame`]), the ray submit and the resolve hooked by the frame's outcome on both sides.
    /// After every frame the record's pose, `+0x60`, `+0x64`, `+0x6C`, `+0x70`, `+0x9C`, the SceneObject row,
    /// and the step's request or the check's result match bit for bit: each step starts from where the
    /// check before it left the SceneObject, and two steps with no check between start from the same frame.
    /// Tracer runs (flag 8 with `0x2000`, a RuntimeFakeProjectile row inserted into the capture's container
    /// from the bytes): the step reads frame A and writes frame B, the render reads frame B and writes frame
    /// A, a miss cuts the row once `+0x64` reaches its range (cap + 12 at the third miss, 0 after a pass that
    /// keeps it, a NaN never, the capture's `+0x64` at the first miss), and the round flies on without the
    /// tracer; the row after every frame matches too.
    #[test]
    fn flight_frames_match_the_exe() {
        let table = include_str!("../gate_data/weapons/g26_flight_frames.tsv");
        let head: Vec<&str> = table.lines().next().unwrap().split_whitespace().collect();
        let flags = hex(head[2], head[2]);
        let guid = hex(head[4], head[4]);
        let owner = hex(head[6], head[6]);
        let weapon = hex(head[8], head[8]);
        assert_eq!(head[10], "0", "the mask byte of the capture");
        let gravity = words_of(head[12], head[12]);
        let travelled = hexf(head[14], head[14]);
        let ignore = hex(head[16], head[16]);
        let so_line = table.lines().find(|l| l.starts_with("#so\t")).unwrap();
        let so0: [u32; 5] = words_of(so_line.split('\t').nth(2).unwrap(), so_line).try_into().unwrap();
        let pose_line = table.lines().find(|l| l.starts_with("#pose\t")).unwrap();
        let pose0 = frame_of(&words_of(pose_line.split('\t').nth(1).unwrap(), pose_line));
        let world = FlightWorld { gravity: [gravity[0], gravity[1], gravity[2]].map(f32::from_bits), mask: BULLET_MASK };
        let own = (owner != 0).then_some(RuntimeOwnerGuid(owner));
        let fakes: Vec<Vec<u32>> = table.lines().filter(|l| l.starts_with("#fake\t")).map(|l| words_of(l.split('\t').nth(2).unwrap(), l)).collect();
        assert_eq!(fakes.len(), 4);
        let fake_of = |w: &[u32]| FakeProjectileRow { range: f32::from_bits(w[0]), placed: frame_of(&w[1..9]), recorded: frame_of(&w[9..17]) };
        let fake_text = |host: &Scenes| {
            host.fake.get(&guid).map_or("-".to_string(), |r| {
                [r.range.to_bits()].into_iter().chain(frame_words(&r.placed)).chain(frame_words(&r.recorded)).map(|w| format!("0x{w:08X}")).collect::<Vec<_>>().join(",")
            })
        };
        let (mut frames, mut runs, mut moved, mut tracer_frames, mut cuts) = (0, 0, 0, 0, 0);
        // the host, the record, dt, and whether the run is a tracer run (its frame rows have the row after)
        let mut run: Option<(Scenes, RuntimeProjectile, f32, bool)> = None;
        for line in table.lines().skip(4) {
            let c: Vec<&str> = line.split('\t').collect();
            if c[0] == "#fake" {
                continue;
            }
            if c[0] == "#run" {
                // a tracer run (ws-weapons19) names its '#fake' row in a 7th column: flag 8, the row inserted
                assert!(c.len() == 6 || c.len() == 7, "{line}");
                let mut host = Scenes::default();
                host.so.insert(guid, so0);
                let tracer = c.len() == 7;
                if tracer {
                    host.fake.insert(guid, fake_of(&fakes[c[6].parse::<usize>().unwrap()]));
                }
                let rec = RuntimeProjectile {
                    pose: pose0,
                    travelled,
                    weapon,
                    ignore,
                    gravity_scale: hexf(c[2], line),
                    speed: hexf(c[3], line),
                    flags: if tracer { flags | PF_TRACER } else { flags },
                    ..round(0)
                };
                run = Some((host, rec, hexf(c[4], line), tracer));
                runs += 1;
                continue;
            }
            let (host, rec, dt, tracer) = run.as_mut().expect("a #run line first");
            assert_eq!(c.len(), if *tracer { 12 } else { 11 }, "{line}");
            let had_row = host.fake.contains_key(&guid);
            let before = host.so[&guid];
            let out = if c[2] == "S" {
                let mut jobs = RayJobs { generation: 7, ..Default::default() };
                jobs.requests.extend(std::iter::repeat_n(RayRequest { from: [0.0; 3], to: [0.0; 3], mask: 0, ignore: 0, ignore_flag: 0, tag: 0 }, 4));
                step(rec, guid, own, None, *dt, &world, &mut jobs, host).unwrap_or_else(|e| panic!("{line}: {e}"));
                let q = jobs.requests.last().unwrap();
                q.from.iter().chain(q.to.iter()).map(|v| format!("0x{:08X}", v.to_bits())).chain([q.mask, q.ignore, u32::from(q.ignore_flag)].map(|w| format!("0x{w:08X}"))).collect::<Vec<_>>().join(",")
            } else {
                let outcome = match c[2] {
                    "C:miss" => HitOutcome::Miss,
                    "C:pass" => HitOutcome::PassThrough { guid: 0x4000_ABCD, pos: [2461.0, 58.0, 1751.0] },
                    k => panic!("{line}: {k}"),
                };
                let got = check(
                    rec,
                    guid,
                    &[None; MAX_VIEWERS],
                    |r, _| {
                        r.ray = 0;
                        Ok(Some(outcome))
                    },
                    host,
                )
                .unwrap_or_else(|e| panic!("{line}: {e}"));
                u8::from(got).to_string()
            };
            assert_eq!(frame_words(&rec.pose), words_of(c[3], line), "{line}: the pose");
            assert_eq!([rec.ray, rec.travelled.to_bits(), rec.pull_back.to_bits(), rec.penetrated, rec.flags], [4, 5, 6, 7, 8].map(|i| hex(c[i], line)), "{line}: the record");
            assert_eq!(host.so[&guid].to_vec(), words_of(c[9], line), "{line}: the SceneObject row");
            assert_eq!(out, c[10], "{line}: the request / the result");
            if *tracer {
                assert_eq!(fake_text(host), c[11], "{line}: the RuntimeFakeProjectile row");
                tracer_frames += 1;
                cuts += usize::from(had_row && !host.fake.contains_key(&guid));
            }
            moved += usize::from(host.so[&guid] != before);
            frames += 1;
        }
        assert_eq!((runs, frames, moved), (8, 45, 17), "G26 runs, frames, frames that moved the SceneObject");
        assert_eq!((tracer_frames, cuts), (23, 3), "G26 tracer frames, cuts");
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

    /// The body verdict (`0x00530F28`) against the G18 matrix: for every DamageKey, its row's `full` cell for the Car above 0
    /// stops the round and the rest pass through with the struck guid and point. The expected values are read from the G18
    /// rows directly (the gate's own table, not `cell`), and both outcomes must occur.
    #[test]
    fn a_car_body_hit_stops_or_passes_by_the_damage_keys_row_of_the_matrix() {
        let t = crate::damage::tests::g18_table();
        let m = crate::damage::tests::g18_matrix(&t);
        let car = 0x4004_9FBC;
        let hit = WorldRayHit {
            point: Vec3::new(1.0, 2.0, 3.0),
            normal: Vec3::Y,
            fraction: 0.5,
            owner_guid: car,
            owner_kind: 2,
            owner_flag_15: false,
            link_index: 0,
            surface: [0, 0],
            surface_flag: 0,
            shape_keys: [0; 8],
        };
        let (mut stops, mut passes) = (0usize, 0usize);
        let verdict = |dk| {
            let mut hits = Vec::new();
            let got = met_hit(&mut round(0), 0x4000_0001, &Met::body(&hit, &request(1.0, 0, 0), SURFACE_KEY_CAR), Some(DamageKeyComponent(dk)), Some(&WATER_PP), &m, &mut hits);
            assert_eq!((hits.len(), hits[0].hit), (1, car), "one message on the car");
            got
        };
        for x in t.rows.iter().filter(|x| x.0 == "full" && x.2 == SURFACE_KEY_CAR) {
            let (dk, want) = (x.1, f32::from_bits(x.3));
            let got = verdict(dk);
            if want > 0.0 {
                stops += 1;
                assert_eq!(got, HitOutcome::Stop, "column 0x{dk:08X}: the Car cell {want} stops");
            } else {
                passes += 1;
                assert_eq!(got, HitOutcome::PassThrough { guid: car, pos: [1.0, 2.0, 3.0] }, "column 0x{dk:08X}: the Car cell {want} passes");
            }
        }
        assert!(stops > 0 && passes > 0, "the verdict must be decided both ways across the columns (stops {stops}, passes {passes})");
        let index_zero = f32::from_bits(t.rows.iter().find(|x| x.0 == "full" && x.1 == t.row_keys[0] && x.2 == SURFACE_KEY_CAR).map(|x| x.3).unwrap_or(0));
        assert_eq!(verdict(0x4000_0001) == HitOutcome::Stop, index_zero > 0.0, "an unknown DamageKey resolves to row 0 (the exe's first-match search)");
    }
}
