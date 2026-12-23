//! Homing / lock-on FSM — the cleanest first-hand recovery in the code map (§4), ported faithfully.
//!
//! Pipeline (exe → reimpl):
//! - **Lock FSM** `FUN_0052dce0` → [`run_lock_machine`], on the weapons' [`RuntimeHomingWeapon`] rows: it emits
//!   `HomingLockStart` (state 2) / `HomingLockUpdate` (state 3) / `HomingLockClear` (state 1) and
//!   `StingerReticleUpdate`.
//! - [`homing_lock_system`] is a stand-in of its own over [`WeaponStatsStandIn`], with the same three event names.
//! - **Launch** from a [`WeaponStatsStandIn`] → [`launch_missile`]: an error. The row the exe adds for the
//!   spawned round is [`launch_row`]'s.
//! - **The missile in flight** `FUN_0052cbb0` → [`step_missile`], on a [`RuntimeHomingProjectile`] row
//!   (`0x017BF6F8`): it turns the round's own frame toward the aim point ([`aim_point`], `FUN_0052eab0`).
//!   The round's flight is the projectile pass's; the step has no velocity operand.
//! - **The launcher's aim** `FUN_0052ed00` → [`aim_source`].
//!
//! - **The exe's lock-on pass** `FUN_0052e730` → [`lock_pass`], over the weapons' [`RuntimeHomingWeapon`] rows
//!   (`0x017BF6A8`, [`lock_weapons`]) and the missiles in flight, which look for their targets again
//!   (`FUN_0052e1f0` → [`seek_targets`]). Its weapon state machine is [`run_lock_machine`].
//! - **The row of a missile just fired** `FUN_0052d120` → [`launch_row`].

use std::sync::Once;

use glam::Vec3;
use hecs::{Entity, World};

use mercs2_core::d3dx::{matrix_to_quaternion, neg_zero_minus, rotate_by};
use mercs2_core::event::{Event, EventArg, EventBus};
use mercs2_core::sine::sine;
use mercs2_core::x86::cvttss2si;
use mercs2_core::Transform;

use crate::components::{
    HomingSeek, HomingState, RuntimeHomingProjectile, RuntimeHomingWeapon, WeaponFrame, WeaponStatsStandIn,
    HOMING_AT_WEAPON_POINT, HOMING_NO_DELAY,
};
use mercs2_core::Health;
use crate::events::{HOMING_LAUNCHED, HOMING_LOCK_CLEAR, HOMING_LOCK_START, HOMING_LOCK_UPDATE, STINGER_RETICLE_UPDATE};
use crate::projectile::{forward, RayJobs, RayRequest, RaySlotExtra};
use crate::round_spawn::{copy_frame, KillRecord};
use crate::stats::{HomingProjectileRecord, HomingTarget};

/// Emit a homing lock event (`Start`/`Update`/`Clear`) carrying the weapon + target handles — the
/// `FUN_0052f0d0(pcVar6, weaponGuid, targetGuid, …)` emit (code map §4.2).
fn emit_lock(bus: &mut EventBus, name_hash: u32, weapon: Entity, target: Option<Entity>) {
    let mut ev = Event::new(name_hash);
    let _ = ev.try_push(EventArg::Handle(weapon.to_bits().get() as u32));
    let _ = ev.try_push(EventArg::Handle(target.map(|t| t.to_bits().get() as u32).unwrap_or(0)));
    bus.emit(ev);
}

/// The best lock candidate for a weapon: the [`Health`]-bearing entity nearest the aim axis that is
/// within `LockOnMaxAngle` and `LockOnMaxDistance` of the muzzle (and not the shooter). Returns
/// `(entity, angle_rad)`.
fn best_target(
    world: &World,
    shooter: Entity,
    muzzle: Vec3,
    aim: Vec3,
    max_angle_deg: f32,
    max_dist: f32,
) -> Option<(Entity, f32)> {
    let aim = aim.normalize_or_zero();
    let max_angle = max_angle_deg.to_radians();
    let mut best: Option<(Entity, f32)> = None;
    for (e, tf, _h) in world.query::<(Entity, &Transform, &Health)>().iter() {
        if e == shooter {
            continue;
        }
        let to = tf.translation - muzzle;
        let dist = to.length();
        if dist < 1e-3 || dist > max_dist {
            continue;
        }
        let cos = (to / dist).dot(aim).clamp(-1.0, 1.0);
        let angle = cos.acos();
        if angle > max_angle {
            continue;
        }
        if best.is_none_or(|(_, a)| angle < a) {
            best = Some((e, angle));
        }
    }
    best
}

/// Advance the lock FSM for every homing [`WeaponStatsStandIn`] one fixed step. Emits the
/// `HomingLockStart/Update/Clear` events and advances each weapon's [`HomingState`]. A weapon becomes
/// `Locked` once its target is held continuously for `LockOnTime`.
pub fn homing_lock_system(world: &mut World, dt: f32, bus: &mut EventBus) {
    // Collect the per-weapon FSM decisions (immutable target scan), then apply (mutable), so the
    // world isn't borrowed twice.
    struct Decision {
        weapon: Entity,
        new_state: HomingState,
        emit: Option<(u32, Option<Entity>)>, // (event hash, target)
    }
    let mut decisions = Vec::new();

    for (we, w) in world.query::<(Entity, &WeaponStatsStandIn)>().iter() {
        let Some(h) = w.stats.homing else { continue };
        let cand = best_target(world, w.owner, w.muzzle, w.aim_dir, h.lock_on_max_angle, h.lock_on_max_distance);

        let (new_state, emit) = match (w.lock, cand) {
            // No candidate now.
            (HomingState::None, None) => (HomingState::None, None),
            (_, None) => (HomingState::None, Some((HOMING_LOCK_CLEAR, w.lock.target()))),
            // Candidate available.
            (HomingState::None, Some((t, _))) => (
                HomingState::Acquiring { target: t, timer: h.lock_on_time },
                Some((HOMING_LOCK_START, Some(t))),
            ),
            (HomingState::Acquiring { target, timer }, Some((t, _))) => {
                if target == t {
                    let nt = timer - dt;
                    if nt <= 0.0 {
                        (HomingState::Locked { target: t }, Some((HOMING_LOCK_UPDATE, Some(t))))
                    } else {
                        (HomingState::Acquiring { target: t, timer: nt }, Some((HOMING_LOCK_UPDATE, Some(t))))
                    }
                } else {
                    // Target switched: clear the old, restart acquisition on the new.
                    (HomingState::Acquiring { target: t, timer: h.lock_on_time }, Some((HOMING_LOCK_START, Some(t))))
                }
            }
            (HomingState::Locked { target }, Some((t, _))) => {
                if target == t {
                    (HomingState::Locked { target: t }, Some((HOMING_LOCK_UPDATE, Some(t))))
                } else {
                    (HomingState::Acquiring { target: t, timer: h.lock_on_time }, Some((HOMING_LOCK_START, Some(t))))
                }
            }
        };
        decisions.push(Decision { weapon: we, new_state, emit });
    }

    for d in decisions {
        if let Ok(mut w) = world.get::<&mut WeaponStatsStandIn>(d.weapon) {
            w.lock = d.new_state;
        }
        if let Some((hash, target)) = d.emit {
            emit_lock(bus, hash, d.weapon, target);
        }
    }
}

/// Launch a guided missile from a homing [`WeaponStatsStandIn`] that is `Locked`: an error. In the exe the fire
/// path `FUN_0051E550` spawns an ordinary round and then calls `FUN_0052D120(owner, weapon, round)`
/// (`0x0051EA0E`), which builds the round's [`RuntimeHomingProjectile`] row: `FUN_0052CB50` default-builds it
/// (it only sets the two handles), `FUN_0052D120` fills it and inserts it into pool `0x017BF710` ([`launch_row`],
/// which needs the weapon's [`RuntimeHomingWeapon`] row; this weapon has none). Called from
/// [`crate::firing::weapon_firing_system`].
pub fn launch_missile(_world: &mut World, _bus: &mut EventBus, weapon: Entity) -> Result<(), String> {
    Err(format!(
        "weapon {weapon:?}: no guided launch here; the exe's FUN_0052D120 adds the spawned round's \
         RuntimeHomingProjectile row to pool 0x017BF710"
    ))
}

/// `[0x00B92B58]`: the flight time before which a row without [`HOMING_NO_DELAY`] is not stepped.
const ARM_DELAY: f32 = f32::from_bits(0x3DCC_CCCD);
/// `[0x00B977F8]`: the squared distance to the aim point, and the length of the turn's axis, below which there
/// is nothing to turn to.
const LEAST: f32 = f32::from_bits(0x38D1_B717);
/// `[0x00BBB99C]`: the middle of a box.
const HALF: f32 = 0.5;
/// `[0x00DFCB9C]`: the offset of the aim point of a target without a box.
const ABOVE: [f32; 3] = [0.0, 1.0, 0.0];

/// The target's `0x017BF748` row as the step reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HomingTargetCache {
    /// `+0x04`: the key of the handle at `+0x00`, whose record gives the target's frame.
    pub frame_key: u32,
    /// `+0x14`: the key of the handle at `+0x10`, whose record gives the target's model and box.
    pub model_key: u32,
    /// `+0x20`.
    pub flags: u8,
}

/// What the guided missile's step and aim point read and call outside this crate.
pub trait HomingHost {
    /// The frame at `+0x40` of the round's record (`0x005857E0` on the row's handle).
    fn round_frame(&mut self, round: u32) -> Result<&mut WeaponFrame, String>;
    /// `+0x28` of the weapon's `RuntimeHomingWeapon` row (`0x017BF6A8`); `None` without a row.
    fn weapon_aim(&mut self, weapon: u32) -> Result<Option<[f32; 3]>, String>;
    /// `+0x34` of that row, less 1 (`0x0052CE82`).
    fn weapon_missile_lost(&mut self, weapon: u32) -> Result<(), String>;
    /// The target's `0x017BF748` row; `None` without one.
    fn target_cache(&mut self, target: u32) -> Result<Option<HomingTargetCache>, String>;
    /// The box (min, max) at `+0x94`–`+0xA8` of the block `+0x34` of `key`'s `0x00DF9C90` row; `None` without
    /// a row or a block.
    fn target_box(&mut self, key: u32) -> Result<Option<[[f32; 3]; 2]>, String>;
    /// The frame `FUN_00434F10` makes of `key`'s record (`0x017C02D8`); `None` without one.
    fn target_frame(&mut self, key: u32) -> Result<Option<WeaponFrame>, String>;
    /// `FUN_00688770`: the position of the part `name` of `key`'s model placed at `frame`; `None` when it
    /// answers 0.
    fn part_position(&mut self, key: u32, frame: &WeaponFrame, name: u32) -> Result<Option<[f32; 3]>, String>;
    /// `FUN_0042BE60`: a record onto the kill queue.
    fn kill(&mut self, record: KillRecord) -> Result<(), String>;
    /// `FUN_005E0580` on `0x017BF6F8`: the round's [`RuntimeHomingProjectile`] row is removed.
    fn release(&mut self, round: u32) -> Result<(), String>;
}

/// `FUN_008248B0`: the up axis of a frame of rotation `q` (`s = 2 / |q|²`).
fn up_axis(q: [f32; 4]) -> [f32; 3] {
    let [x, y, z, w] = q;
    let s = 2.0 / (((x * x + y * y) + z * z) + w * w);
    let (ys, zs, ws) = (y * s, z * s, w * s);
    [x * ys - z * ws, (y * ys + w * ws) - 1.0, y * zs + x * ws]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// `FUN_0052EAB0` (`ecx` = `target`, `eax` = its `0x017BF748` row, stack: the part name and the out point): the
/// point of a target a missile steers to; `None` (the exe answers 0 and leaves the point zero) without a target
/// or a frame for it.
/// 1. With a part name, the part's position (`0x00688770`) where it answers.
/// 2. Else the centre of the model's box, turned into the world by the target's frame (`0x00824D90`).
/// 3. Else 1 above the target's position.
pub fn aim_point<H: HomingHost + ?Sized>(
    host: &mut H,
    cache: Option<HomingTargetCache>,
    target: u32,
    part: u32,
) -> Result<Option<[f32; 3]>, String> {
    if target == 0 {
        return Ok(None);
    }
    let (frame_key, model_key) = cache.map_or((target, target), |c| (c.frame_key, c.model_key));
    let bounds = host.target_box(model_key)?;
    let Some(frame) = host.target_frame(frame_key)? else { return Ok(None) };
    if part != 0 {
        if let Some(p) = host.part_position(model_key, &frame, part)? {
            return Ok(Some(p));
        }
    }
    Ok(Some(match bounds {
        Some([min, max]) => {
            let centre = std::array::from_fn(|i| (max[i] + min[i]) * HALF);
            let r = rotate_by(frame.quat, centre);
            std::array::from_fn(|i| frame.pos[i] + r[i])
        }
        None => std::array::from_fn(|i| frame.pos[i] + ABOVE[i]),
    }))
}

/// `FUN_0052CBB0(row, key, dt)`, the guided missile's step, called for every row by `FUN_00675E50`
/// (`0x00675FE1`); `key` is the round's guid, the row's key.
/// 1. The age takes `dt`. Without [`HOMING_NO_DELAY`], nothing more below 0.1 s.
/// 2. The aim point: with [`HOMING_AT_WEAPON_POINT`], the launching weapon's row `+0x28` (no row: nothing more);
///    else with a target,
///    [`aim_point`] (none: the row is released). With [`HOMING_NO_DELAY`], a target whose `0x017BF748` row has
///    `+0x20` bit `0x2` ends the step. Without either the row's point stands.
/// 3. Within the radius of the point, the round is killed; the step goes on.
/// 4. At a squared distance below 0.0001, nothing more; nor when the point is dead ahead (the cosine not below 1).
/// 5. The point more than `lose_angle` off the round's forward: a row with [`HOMING_AT_WEAPON_POINT`] takes 1 off
///    its weapon's `+0x34`, and the row is released.
/// 6. The round's forward turns toward the point, by at most `turn_rate · dt`, and its frame is rebuilt on the
///    new forward and its old up axis.
///
/// The square roots are the x87's at the 53-bit control word of the main thread (INFERRED: the thread that runs
/// this pass, called from `0x004C997D`, has not been read).
pub fn step_missile<H: HomingHost + ?Sized>(
    row: &mut RuntimeHomingProjectile,
    key: u32,
    dt: f32,
    host: &mut H,
) -> Result<(), String> {
    row.age += dt;
    if row.flags & HOMING_NO_DELAY == 0 && ARM_DELAY > row.age {
        return Ok(());
    }
    if row.flags & HOMING_AT_WEAPON_POINT != 0 {
        let Some(aim) = host.weapon_aim(row.weapon)? else { return Ok(()) };
        row.aim = aim.map(crate::round_spawn::x87);
    } else if row.target as i32 > 0 {
        let cache = host.target_cache(row.target)?;
        if row.flags & HOMING_NO_DELAY != 0 && cache.is_some_and(|c| c.flags & 0x2 != 0) {
            return Ok(());
        }
        match aim_point(host, cache, row.target, row.part)? {
            Some(p) => row.aim = p,
            None => {
                row.aim = [0.0; 3];
                return host.release(key);
            }
        }
    }
    let turn = row.turn_rate * dt;
    let frame = *host.round_frame(row.round)?;
    let nose = forward(frame.quat);
    let d: [f32; 3] = std::array::from_fn(|i| row.aim[i] - frame.pos[i]);
    let far = (d[2] * d[2] + d[1] * d[1]) + d[0] * d[0];
    if row.radius * row.radius > far {
        host.kill(KillRecord { guid: key, word4: 0, word8: 0, byte_c: 0, byte_d: 0 })?;
    }
    if LEAST > far {
        return Ok(());
    }
    let inverse = (1.0 / f64::from(far).sqrt()) as f32;
    let to = d.map(|x| x * inverse);
    let cosine = (to[2] * nose[2] + to[1] * nose[1]) + to[0] * nose[0];
    if cosine.partial_cmp(&1.0) != Some(std::cmp::Ordering::Less) {
        return Ok(());
    }
    let angle = f64::from(cosine).acos() as f32;
    if angle > row.lose_angle {
        if row.flags & HOMING_AT_WEAPON_POINT != 0 {
            host.weapon_missile_lost(row.weapon)?;
        }
        return host.release(key);
    }
    let heading = if turn >= angle {
        to
    } else {
        let axis = cross(nose, to);
        let length = f64::from((axis[2] * axis[2] + axis[1] * axis[1]) + axis[0] * axis[0]).sqrt();
        // `0x0052CF5F` `fcomip`: only an axis no longer than the least (never a NaN) keeps the forward.
        if f64::from(LEAST) >= length {
            nose
        } else {
            let inverse = 1.0 / length as f32;
            rotate_by(mercs2_core::sine::axis_angle(axis.map(|x| x * inverse), turn), nose)
        }
    };
    let record = host.round_frame(row.round)?;
    let right = cross(up_axis(record.quat), heading);
    let top = cross(heading, right);
    let at = record.pos.map(crate::round_spawn::x87);
    let m = [
        right[0], right[1], right[2], 0.0, top[0], top[1], top[2], 0.0, heading[0], heading[1], heading[2], 0.0, at[0],
        at[1], at[2], 1.0,
    ];
    let built = WeaponFrame { pos: at, stamp: 1, quat: matrix_to_quaternion(&m) };
    copy_frame(record, &built);
    Ok(())
}

/// A position and a direction.
pub type Aim = ([f32; 3], [f32; 3]);
/// A position and a rotation quaternion.
pub type Placed = ([f32; 3], [f32; 4]);

/// What [`aim_source`] reads outside this crate.
pub trait AimSourceHost {
    /// Position (`+0x130`) and direction (`+0x13C`) of the object `key` names in the pool `0x00DF9B90` (its
    /// default entry `0x00DF9C0C` when the key has none); `None` when the entry is empty.
    fn view(&mut self, key: u32) -> Result<Option<Aim>, String>;
    /// The weapon's `RuntimeWeaponProjectile` `+0x04` handle key and `+0x34` hardpoint name.
    fn weapon_handle(&mut self, weapon: u32) -> Result<(u32, u32), String>;
    /// `FUN_00688770`: the matrix of the node `name` of `key`'s model; `None` when it answers 0.
    fn node_matrix(&mut self, key: u32, name: u32) -> Result<Option<[f32; 16]>, String>;
    /// `FUN_00665AF0`: the weapon's position and rotation; `None` without a transform.
    fn transform(&mut self, weapon: u32) -> Result<Option<Placed>, String>;
}

/// `FUN_0052ED00` (`eax` = the launcher's row, stack: `weapon`, out position, out direction): where a launcher
/// aims from and along, both zero when nothing answers. `view` is the word `+0x1C` of the record the row's handle
/// at `+0x10` names.
/// 1. With a `view` key, that object's position and direction.
/// 2. Else the weapon's hardpoint node: its position and its forward row.
/// 3. Else the weapon's transform: its position and its forward.
pub fn aim_source<H: AimSourceHost + ?Sized>(host: &mut H, view: u32, weapon: u32) -> Result<Aim, String> {
    const NONE: Aim = ([0.0; 3], [0.0; 3]);
    if view != 0 {
        let found = host.view(view)?;
        return Ok(found.map_or(NONE, |(p, d)| (p.map(crate::round_spawn::x87), d.map(crate::round_spawn::x87))));
    }
    let (handle, hard_point) = host.weapon_handle(weapon)?;
    if hard_point != 0 {
        if let Some(m) = host.node_matrix(handle, hard_point)? {
            return Ok(([m[12], m[13], m[14]], [m[8], m[9], m[10]]));
        }
    }
    Ok(host.transform(weapon)?.map_or(NONE, |(p, q)| (p, forward(q))))
}

// ---------------------------------------------------------------------------------------------------------------
// The exe's lock-on pass `FUN_0052E730` and the launch `FUN_0052D120`.
// ---------------------------------------------------------------------------------------------------------------

/// `[0x00DFDDC8]`: the least signature a seeker needs, before any weapon lowers it.
const NO_MINIMUM: f32 = 1000.0;
/// `[0x00BEA9AC]`: `FLT_MAX`.
const NO_TIME: f32 = f32::MAX;
/// `[0x00B97EEC]`: the health below which a weapon's owner locks on to nothing.
const LEAST_HEALTH: f32 = f32::from_bits(0x3C23_D70A);
/// The score's weights: `[0x00B9B700]` (nearness), `[0x00B92B58]` and `[0x00B984AC]` (signature), `[0x00D1E430]`
/// (how far ahead).
const NEARNESS_WEIGHT: f32 = 5.0;
const SIGNATURE_WEIGHT: [f32; 2] = [ARM_DELAY, 50.0];
const AHEAD_WEIGHT: f32 = 45.0;
/// The angle → sine-table index factor, `[0x00BEA9A8]` (8192) over `[0x00D2FA5C]` (2π).
const TURN: f32 = 8192.0;
const TAU: f32 = f32::from_bits(0x40C9_0FDB);
/// The layer mask of the lock-on ray, and the one while byte `+0xCD` of the object at `[0x01176018]` is set.
const LOCK_MASK: u32 = 0x223F_6FDA;
const LOCK_MASK_CD: u32 = 0x222F_6FDA;
/// The layer mask of the wire-guided aim's ray.
const AIM_MASK: u32 = 0x223F_6FD8;
/// The job tags of the two rays.
const LOCK_TAG: u32 = 0xF658_313D;
const AIM_TAG: u32 = 0x7B28_5A59;
/// The lock-on pass holds this many weapons, seekers and targets.
pub const MAX_LOCK_WEAPONS: usize = 50;
pub const MAX_SEEKERS: usize = 50;
pub const MAX_LOCK_TARGETS: usize = 100;

/// The `HomingWeapon` record a lock row's or a missile row's handle names (`0x00520ED0`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HomingWeaponRecord {
    /// `+0x00`: 1 reads a target's heat, 2 its radar, 3 is wire guided.
    pub kind: u32,
    /// `+0x04`: the least signature it locks on to.
    pub minimum: f32,
    /// `+0x08`: the angle of its lock cone, degrees.
    pub cone: f32,
    /// `+0x0C`: how far it reaches.
    pub range: f32,
    /// `+0x10`: the seconds a new target takes to acquire, before the signature divides it.
    pub lock_time: f32,
    /// `+0x14`: the name of the target's part to aim at.
    pub part: u32,
}

/// The words of the record a lock row's `+0x10` handle names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WeaponHold {
    /// `+0x18`: the weapon's owner; 0 for none.
    pub owner: u32,
    /// `+0x1C`: the view object the owner aims through ([`AimSourceHost::view`]); 0 for none.
    pub view: u32,
    /// `+0x26`: with bit `0x1` or `0x2` set the weapon locks on to nothing.
    pub flags: u8,
    /// `+0x28`: the word `FUN_00527FF0` takes with the weapon.
    pub word_28: u32,
    /// `+0x30`.
    pub word_30: u16,
}

/// A target's `0x017BF748` row, as the lock-on pass reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TargetRow {
    pub cache: HomingTargetCache,
    /// `+0x24`: the `HomingTarget` record's heat (`0x006692AF`), what a seeker of kind 1 reads.
    pub heat: f32,
    /// `+0x28`: the record's radar (`0x006692BF`), what a seeker of kind 2 reads.
    pub radar: f32,
    /// `+0x2C`: the `HomingTarget` record's `+0x08` (`Grapple`); the lock-on pass does not read it.
    pub grapple: f32,
}

/// What the builders of the lock-on rows read.
pub trait HomingRowHost {
    /// `+0x08` of the weapon's `WeaponProjectileBase` record (container `0x017BC778`): the key of its ammo. The exe
    /// reads it without a null check.
    fn weapon_ammo(&mut self, weapon: u32) -> Result<u32, String>;
    /// The `HomingProjectile` record of `ammo` (container `0x017BE668`).
    fn homing_projectile(&mut self, ammo: u32) -> Result<Option<HomingProjectileRecord>, String>;
    /// The `HomingTarget` record of `guid` (container `0x017BE6B8`).
    fn homing_target(&mut self, guid: u32) -> Result<Option<HomingTarget>, String>;
}

/// `FUN_00669190(weapon)`: the lock row of a weapon whose ammo is guided; `None` for any other. The row is
/// [`RuntimeHomingWeapon::built`] with the ammo's turn rate and lose angle, in radians, and its detonation radius.
/// The exe inserts it into pool `0x017BF6C0` under the weapon's guid; the caller does.
///
/// For a row new to the pool the exe also adds 1 to the container's change stamp `[0x017BF6F0]` (its `+0x48`,
/// which only makes cached row handles look again, and the port keeps none) and, with `[0x00CFB58A]` set, reports
/// the attach to `0x00665590` with the id `[0x017BF6AC]`; both are logged once, not done.
pub fn add_lock_row<H: HomingRowHost + ?Sized>(weapon: u32, host: &mut H) -> Result<Option<RuntimeHomingWeapon>, String> {
    let ammo = host.weapon_ammo(weapon)?;
    let Some(record) = host.homing_projectile(ammo)? else { return Ok(None) };
    let row = RuntimeHomingWeapon {
        turn_rate: record.turn_speed * DEGREE,
        radius: record.detonation_distance,
        lose_angle: record.max_angle * DEGREE,
        ..RuntimeHomingWeapon::built(weapon)
    };
    static COUNT: Once = Once::new();
    static REPORT: Once = Once::new();
    COUNT.call_once(|| println!("[unported] 0x017BF6F0 the RuntimeHomingWeapon change stamp is not kept"));
    REPORT.call_once(|| println!("[unported] 0x00665590 the RuntimeHomingWeapon attach reports are not made"));
    Ok(Some(row))
}

/// `FUN_00669280(guid)`: the target row of a thing with a `HomingTarget` record: `FUN_0052CA40` gives it the handles
/// of the thing's transform and model (both keyed by its guid) and zero signatures, and the record's heat, radar and
/// grapple go in, with `NeedsDriver` as bit `0x4` of the flags `+0x20`. Bits `0x1` and `0x2` are clear; the other
/// five are whatever the exe's stack held, so the caller says what that is. The exe inserts the row into pool
/// `0x017BF760`; the caller does. A thing without the record is an error, as the exe reads through it.
///
/// For a row new to the pool the exe also adds 1 to the container's change stamp `[0x017BF790]` and reports the
/// attach to `0x00665590` with the id `[0x017BF74C]`; both are logged once, not done.
pub fn add_target_row<H: HomingRowHost + ?Sized>(
    guid: u32,
    unwritten_flags: u8,
    host: &mut H,
) -> Result<TargetRow, String> {
    let record = host
        .homing_target(guid)?
        .ok_or_else(|| format!("0x006692A8: {guid:#010x} has no HomingTarget record"))?;
    let flags = (unwritten_flags & 0xF8) | (u8::from(record.needs_driver) << 2);
    static COUNT: Once = Once::new();
    static REPORT: Once = Once::new();
    COUNT.call_once(|| println!("[unported] 0x017BF790 the RuntimeHomingTarget change stamp is not kept"));
    REPORT.call_once(|| println!("[unported] 0x00665590 the RuntimeHomingTarget attach reports are not made"));
    Ok(TargetRow {
        cache: HomingTargetCache { frame_key: guid, model_key: guid, flags },
        heat: record.heat,
        radar: record.radar,
        grapple: record.grapple,
    })
}

/// The `0x00DF9C90` record of a target's model: its frame at `+0x00` and the box of its `+0x34` block
/// (`+0x94`–`+0xA8`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedBox {
    pub frame: WeaponFrame,
    /// `None` without a block.
    pub bounds: Option<[[f32; 3]; 2]>,
}

/// The `0x4C`-byte record of one lockable target.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TargetRecord {
    /// `+0x00`.
    pub guid: u32,
    /// `+0x04`: the frame that takes a world point into the target's own space.
    pub into_target: WeaponFrame,
    /// `+0x24`: half the box's size.
    pub half: [f32; 3],
    /// `+0x30`: the box's middle, in the target's space.
    pub local_centre: [f32; 3],
    /// `+0x3C`: the target's position plus [`local_centre`](Self::local_centre), not rotated.
    pub centre: [f32; 3],
    /// `+0x48`: the target's row; `None` for a record that has none.
    pub row: Option<TargetRow>,
}

/// The `0x2C`-byte record of one weapon the lock state machine `FUN_0052DCE0` takes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LockWeapon {
    /// `+0x00`.
    pub weapon: u32,
    /// `+0x04`.
    pub owner: u32,
    /// `+0x08`: the vehicle the owner is in (`0x00442820`); 0 for none.
    pub vehicle: u32,
    /// `+0x0C`.
    pub pos: [f32; 3],
    /// `+0x18`.
    pub dir: [f32; 3],
    /// `+0x24`: the weapon's lock row, here its index.
    pub row: usize,
    /// `+0x28`: the state machine has taken this record in an earlier weapon's group. [`lock_weapons`] writes 0
    /// (`0x0052D9E1`).
    pub handled: bool,
}

/// The events the pass and the launch raise through `FUN_0052F0D0`, each a Lua call by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockEventName {
    /// `HomingLockClear` (`0x00BB39C4`).
    Clear,
    /// `HomingLaunched` (`0x00BB39D4`).
    Launched,
    /// `HomingLockStart` (`0x00BB3A10`): a new target is seen.
    Start,
    /// `HomingLockUpdate` (`0x00BB39FC`): the held target is still seen.
    Update,
    /// `StingerReticleUpdate` (`0x00BB39E4`): where on screen the target of a weapon aimed through a view object is.
    Reticle,
}

impl LockEventName {
    /// The `pandemic_hash_m2` of the event's name.
    pub fn hash(self) -> u32 {
        match self {
            LockEventName::Clear => HOMING_LOCK_CLEAR,
            LockEventName::Launched => HOMING_LAUNCHED,
            LockEventName::Start => HOMING_LOCK_START,
            LockEventName::Update => HOMING_LOCK_UPDATE,
            LockEventName::Reticle => STINGER_RETICLE_UPDATE,
        }
    }
}

/// `[0x00DFDB5C]`: the percent of an event that has none.
pub const NO_PERCENT: f32 = -1.0;
/// The zero block at `0x01176710`: the screen point of an event that has none.
pub const NO_POINT: [f32; 2] = [0.0; 2];

/// The words `FUN_0052F0D0` takes. It passes each on to Lua under its name (`uPlayerGuid`, `uOwnerGuid`,
/// `uVehicleGuid`, `uWeaponGuid`, `uAmmoGuid`, `nPercent`, `nX`, `nY`), leaving out a guid that is −1, a percent
/// that is [`NO_PERCENT`] and a point both of whose words equal [`NO_POINT`]'s.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LockEvent {
    pub name: LockEventName,
    /// `eax`.
    pub player: u32,
    pub owner: u32,
    pub vehicle: u32,
    /// `0xFFFF_FFFF` where the exe passes −1.
    pub weapon: u32,
    pub ammo: u32,
    pub percent: f32,
    pub point: [f32; 2],
}

/// The words of a view object (the pool `0x00DF9B90`, found by `0x00423DC0`) that the state machine reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ViewObject {
    /// `+0x30`: the reticle is told only when this is not below 0 as a signed word.
    pub word_30: u32,
    /// `+0x58`: the reticle is told only when this is 0.
    pub byte_58: u8,
}

/// What the lock-on pass and the launch read and call outside this crate. Each method stands for the exe function
/// or container its doc names.
pub trait LockHost: AimSourceHost {
    /// The `HomingWeapon` record of the weapon `key` (a row's handle; `0x00520ED0`).
    fn weapon_record(&mut self, key: u32) -> Result<Option<HomingWeaponRecord>, String>;
    /// The record of the weapon `key` that holds its owner.
    fn weapon_hold(&mut self, key: u32) -> Result<Option<WeaponHold>, String>;
    /// `+0x04` of `owner`'s `0x017BEF78` row.
    fn health(&mut self, owner: u32) -> Result<Option<f32>, String>;
    /// `FUN_00520EF0` on `0x00DF9B10`.
    fn owner_answers_520ef0(&mut self, owner: u32) -> Result<bool, String>;
    /// `FUN_00442820`: the vehicle `owner` is in; 0 for none.
    fn vehicle_of(&mut self, owner: u32) -> Result<u32, String>;
    /// `FUN_00527E20`: whether the weapon may lock from a vehicle.
    fn vehicle_weapon_locks(&mut self, owner: u32, weapon: u32) -> Result<bool, String>;
    /// `FUN_00527FF0` (`eax` = the owner, `ecx` = the weapon record's `+0x28`, `edi` = the weapon): whether the
    /// weapon may lock on foot.
    fn foot_weapon_locks(&mut self, owner: u32, word_28: u32, weapon: u32) -> Result<bool, String>;
    /// Byte `+0x20` of the block `+0x1C` of `owner`'s `0x00DF9990` record (`0x00423DC0`) is not 0.
    fn owner_blocked(&mut self, owner: u32) -> Result<bool, String>;
    /// The target's `0x017BF748` row.
    fn target_row(&mut self, guid: u32) -> Result<Option<TargetRow>, String>;
    /// Whether the handle `+0x00` of a target row (`key`) finds its record (`0x005857E0`).
    fn target_frame_exists(&mut self, key: u32) -> Result<bool, String>;
    /// The `0x00DF9C90` record of `key` (`0x004350E0`).
    fn placed_box(&mut self, key: u32) -> Result<Option<PlacedBox>, String>;
    /// The box `FUN_00433EB0` makes for the object `FUN_00432740` finds for `guid`; `None` when it finds none.
    fn compound_box(&mut self, guid: u32) -> Result<Option<[[f32; 3]; 2]>, String>;
    /// The `HomingTarget` record of `guid` (container `0x017BE6B8`).
    fn signature(&mut self, guid: u32) -> Result<Option<HomingTarget>, String>;
    /// The frame `FUN_00434F10` makes of the scene record the round's `+0x30` handle names.
    fn round_scene_frame(&mut self, round: u32) -> Result<WeaponFrame, String>;
    /// The value the pool `0x00DF9BD4` holds for `key` (`0x00648D80` on `0x00DF9BE0`); 0 for none.
    fn player_link(&mut self, key: u32) -> Result<u32, String>;
    /// `FUN_005362E0`.
    fn other_key(&mut self, guid: u32) -> Result<u32, String>;
    /// The value the pool `0x00DF9154` holds for `key` (`0x00648D80` on `0x00DF9160`); 0 for none.
    fn ride(&mut self, key: u32) -> Result<u32, String>;
    /// Byte `+0xCD` of the object at `[0x01176018]` is not 0.
    fn world_byte_cd(&mut self) -> Result<bool, String>;
    fn lock_event(&mut self, event: LockEvent) -> Result<(), String>;
    /// The object `key` names in the pool `0x00DF9B90` (`0x00423DC0`); `None` when the entry is empty.
    fn view_object(&mut self, key: u32) -> Result<Option<ViewObject>, String>;
    /// `FUN_0046A730` with viewport 1: where the world point `point` is on that viewport's screen.
    fn screen_point(&mut self, point: [f32; 3]) -> Result<[f32; 2], String>;
    /// The state machine as [`lock_pass`] and [`keep_hold`] run it: [`run_lock_machine`]. A test host records the
    /// call in its place.
    fn lock_machine(
        &mut self,
        weapons: &mut [LockWeapon],
        rows: &mut [(u32, RuntimeHomingWeapon)],
        dt: f32,
        targets: &[TargetRecord],
        rays: &mut RayJobs,
    ) -> Result<(), String> {
        run_lock_machine(dt, weapons, rows, targets, rays, self)
    }
}

/// `[0x00DF57BC]`: radians in a degree.
const DEGREE: f32 = f32::from_bits(0x3C8E_FA35);
/// `[0x00D2D898]`: the least lock cone, degrees, of a weapon aimed without a view object.
const LEAST_HIP_CONE: f32 = 60.0;

/// `FUN_0052DCE0` (`eax` = the weapon records, stack: `dt`, their count, the target records, their count): the lock
/// state machine. The records of one owner run as one group, and the group raises at most one of
/// `HomingLockClear`, `HomingLockStart` and `HomingLockUpdate`, the last of these that any of its weapons reached,
/// for the owner and vehicle of its first record. Each record, on its lock row:
/// 1. With `dt` not above 0 and no ray cast, nothing.
/// 2. It reads last tick's ray. Seeing no listed target ends the lock: no target, the timer `FLT_MAX`. A target other
///    than the held one is taken at once, with the timer the weapon's lock time, and its player is told the lock
///    started. The held one runs the timer down; the percent is how much of the lock time has passed, 1 once none
///    is left. With a view object the reticle is told where the target is on screen. The player is the one of the
///    target held before this ray.
/// 3. With `dt` not above 0 the ray handle is dropped. Else the next ray is cast ([`lock_ray`], ignoring the owner's
///    vehicle, else the owner) in a cone of the weapon's angle, at least 60° without a view object. A weapon that had
///    a ray and finds no candidate ends its lock, and its player is told it cleared.
pub fn run_lock_machine<H: LockHost + ?Sized>(
    dt: f32,
    weapons: &mut [LockWeapon],
    rows: &mut [(u32, RuntimeHomingWeapon)],
    targets: &[TargetRecord],
    rays: &mut RayJobs,
    host: &mut H,
) -> Result<(), String> {
    // `comiss 0, dt; jc`: a NaN `dt` casts as a positive one does.
    let casts = dt > 0.0 || dt.is_nan();
    for first in 0..weapons.len() {
        if weapons[first].handled {
            continue;
        }
        let owner = weapons[first].owner;
        // The group's event: how far it got (1 cleared, 2 started, 3 held), its percent and the player it is for.
        let mut state = -1i32;
        let mut percent = NO_PERCENT;
        let mut told = 0;
        // The player of the last target looked up in the group (`[esp+0x14]`).
        let mut player = 0;
        for record in &mut weapons[first..] {
            if record.owner != owner {
                continue;
            }
            record.handled = true;
            let weapon = *record;
            let (key, row) = rows
                .get_mut(weapon.row)
                .ok_or_else(|| format!("0x0052DD6A: {} is not a lock row", weapon.row))?;
            let key = *key;
            if !casts && row.ray == 0 {
                continue;
            }
            let record = host
                .weapon_record(row.record_key)?
                .ok_or_else(|| format!("0x0052DDE5: weapon {key} has no HomingWeapon record"))?;
            let mut cone = record.cone * DEGREE;
            let view = host.weapon_hold(row.weapon_key)?.map(|h| h.view);
            if view == Some(0) {
                let least = DEGREE * LEAST_HIP_CONE;
                // `comiss; ja`: a NaN cone takes the least one.
                if cone.partial_cmp(&least) != Some(std::cmp::Ordering::Greater) {
                    cone = least;
                }
            }
            if row.ray != 0 {
                let seen = clear_ray_word(rays, row.ray)?;
                if row.target != seen || seen != 0 {
                    player = player_of(row.target, host)?;
                }
                let listed = if seen as i32 > 0 { targets.iter().position(|t| t.guid == seen) } else { None };
                match listed {
                    None => {
                        row.target = 0;
                        row.timer = NO_TIME;
                    }
                    Some(_) if row.target != seen => {
                        row.timer = record.lock_time;
                        if record.minimum > 0.0 {
                            // `0x0052DF51`: the minimum over the record's minimum again, which is also the quality
                            // this iteration's ray takes (both are the `+0x04` loaded at `0x0052DDFA`).
                            let quality = record.minimum;
                            let scaled = (record.minimum / quality) * record.lock_time;
                            // `comiss; jbe`: a NaN stays.
                            row.timer = if record.lock_time > scaled { record.lock_time } else { scaled };
                        }
                        row.target = seen;
                        if player != 0 && state < 2 {
                            state = 2;
                            told = player;
                            row.notified = player;
                        }
                    }
                    Some(index) => {
                        row.timer -= dt;
                        // `comiss; jnc`: a NaN goes to the division.
                        let done = 0.0 >= row.timer || 0.0 >= record.lock_time;
                        let held = if done { 1.0 } else { 1.0 - row.timer / record.lock_time };
                        let view = view.ok_or_else(|| {
                            format!("0x0052E012: weapon {key} has no record to hold its owner, the exe reads through it")
                        })?;
                        if view != 0 {
                            if let Some(object) = host.view_object(view)? {
                                if object.byte_58 == 0 && object.word_30 as i32 >= 0 {
                                    let point = host.screen_point(targets[index].centre)?;
                                    host.lock_event(LockEvent {
                                        name: LockEventName::Reticle,
                                        player: view,
                                        owner: u32::MAX,
                                        vehicle: u32::MAX,
                                        weapon: u32::MAX,
                                        ammo: u32::MAX,
                                        percent: held,
                                        point,
                                    })?;
                                }
                            }
                        }
                        if player != 0 && state < 3 {
                            told = player;
                            if held > percent {
                                percent = held;
                            }
                            state = 3;
                            row.notified = player;
                        }
                    }
                }
            }
            if !casts {
                row.ray = 0;
                continue;
            }
            let ignore = if weapon.vehicle != 0 { weapon.vehicle } else { weapon.owner };
            let seek = SeekView {
                pos: weapon.pos,
                dir: weapon.dir,
                kind: record.kind,
                quality: record.minimum,
                range: record.range,
                angle: cone,
            };
            let old = row.ray;
            row.ray = lock_ray(&seek, targets, ignore, rays, host)?;
            if old != 0 && row.ray == 0 {
                if player != 0 && state < 1 {
                    state = 1;
                    told = player;
                    row.notified = 0;
                }
                row.target = 0;
                row.timer = NO_TIME;
            }
        }
        let name = match state {
            1 => LockEventName::Clear,
            2 => LockEventName::Start,
            3 => LockEventName::Update,
            _ => continue,
        };
        host.lock_event(LockEvent {
            name,
            player: told,
            owner,
            vehicle: weapons[first].vehicle,
            weapon: 0,
            ammo: u32::MAX,
            percent,
            point: NO_POINT,
        })?;
    }
    Ok(())
}

/// `FUN_0052E920`: the frame, box and centre of the record's target; `false` (the record unchanged) without a row,
/// a model record or its box block.
pub fn fill_target<H: LockHost + ?Sized>(record: &mut TargetRecord, host: &mut H) -> Result<bool, String> {
    let Some(row) = record.row else { return Ok(false) };
    let Some(placed) = host.placed_box(row.cache.model_key)? else { return Ok(false) };
    let Some(bounds) = placed.bounds else { return Ok(false) };
    // `0x00824A00`: the inverse of the model's frame; `0x00824790`: the record takes it.
    let q = placed.frame.quat;
    let conjugate = [neg_zero_minus(q[0]), neg_zero_minus(q[1]), neg_zero_minus(q[2]), q[3]];
    let back = rotate_by(conjugate, placed.frame.pos.map(crate::round_spawn::x87)).map(neg_zero_minus);
    let inverse = WeaponFrame { pos: back, stamp: placed.frame.stamp.max(1).wrapping_add(1), quat: conjugate };
    copy_frame(&mut record.into_target, &inverse);
    let [min, max] = host.compound_box(record.guid)?.unwrap_or(bounds);
    record.half = std::array::from_fn(|i| (max[i] - min[i]) * HALF);
    record.local_centre = std::array::from_fn(|i| (max[i] + min[i]) * HALF);
    record.centre = std::array::from_fn(|i| placed.frame.pos[i] + record.local_centre[i]);
    Ok(true)
}

/// `FUN_0052DBF0`: a record for each target row, in pool order, that some seeker's `least` signature (heat, radar)
/// reaches, up to the length of `out` and 100. A row with `+0x20` bit `0x4` and not bit `0x1` is passed over, and so
/// is one without its two records or box. Answers how many it wrote.
pub fn collect_targets<H: LockHost + ?Sized>(
    rows: &[(u32, TargetRow)],
    least: [f32; 2],
    out: &mut [TargetRecord],
    host: &mut H,
) -> Result<usize, String> {
    let cap = out.len().min(MAX_LOCK_TARGETS);
    let mut count = 0;
    for &(guid, row) in rows {
        if count >= cap {
            break;
        }
        if least[0] > row.heat && least[1] > row.radar {
            continue;
        }
        if row.cache.flags & 0x4 != 0 && row.cache.flags & 0x1 == 0 {
            continue;
        }
        if !host.target_frame_exists(row.cache.frame_key)? {
            continue;
        }
        if host.placed_box(row.cache.model_key)?.and_then(|p| p.bounds).is_none() {
            continue;
        }
        out[count].guid = guid;
        out[count].row = Some(row);
        fill_target(&mut out[count], host)?;
        count += 1;
    }
    Ok(count)
}

/// A missile's row in pool order: its key (the round's guid) and the row's words.
pub type MissileRow = (u32, RuntimeHomingProjectile, HomingSeek);

/// The least signature of the seeker's kind lowered to its minimum (`comiss; jbe`: a NaN minimum is stored).
fn lower_minimum(least: &mut [f32; 2], record: &HomingWeaponRecord) {
    let slot = match record.kind {
        1 => &mut least[0],
        2 => &mut least[1],
        _ => return,
    };
    if record.minimum.partial_cmp(slot) != Some(std::cmp::Ordering::Greater) {
        *slot = record.minimum;
    }
}

/// `FUN_0052DAA0`: the missiles in flight that seek (a target, a weapon and its `HomingWeapon` record), in pool
/// order, up to 50, as indices into `missiles`; `least` takes their records' minima.
pub fn collect_seekers<H: LockHost + ?Sized>(
    missiles: &[MissileRow],
    least: &mut [f32; 2],
    host: &mut H,
) -> Result<Vec<usize>, String> {
    let mut seekers = Vec::new();
    for (i, (_, row, seek)) in missiles.iter().enumerate() {
        if seekers.len() >= MAX_SEEKERS {
            break;
        }
        if row.target == 0 || seek.record_key == 0 {
            continue;
        }
        let Some(record) = host.weapon_record(seek.record_key)? else { continue };
        seekers.push(i);
        lower_minimum(least, &record);
    }
    Ok(seekers)
}

/// `FUN_0052EFC0` (`edx` = the handle): the word of the ray's slot (`+0x78`) when its `+0x60`, the fraction of the
/// ray that was travelled, is at least 1: nothing stood in the way. 0 otherwise, and for a handle of another
/// generation. A ray that hit nothing has fraction 1 (INFERRED: the collector starts at 1, `0x00416C90`).
pub fn clear_ray_word(rays: &RayJobs, handle: u32) -> Result<u32, String> {
    let Some((_, hit)) = rays.slot(handle)? else { return Ok(0) };
    Ok(if hit.map_or(1.0, |h| h.fraction) >= 1.0 { rays.extra(handle).word } else { 0 })
}

/// Where a seeker looks from and what it takes: the first six arguments of `FUN_0052D350`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SeekView {
    pub pos: [f32; 3],
    pub dir: [f32; 3],
    /// The `HomingWeapon` record's kind: 1 heat, 2 radar.
    pub kind: u32,
    /// The least signature it takes, read only when above 0.
    pub quality: f32,
    pub range: f32,
    /// Half the cone's angle, radians.
    pub angle: f32,
}

/// What [`best_target_record`] found: the record and, for it, its signature, its distance and the cosine of its
/// bearing, which the exe writes back through its `quality`, `range` and `angle` pointers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scored {
    pub index: usize,
    pub signature: f32,
    pub distance: f32,
    pub cosine: f32,
}

/// The scoring half of `FUN_0052D350`. A record is a candidate when its guid is not `ignore`, its signature reaches
/// `quality` (when that is above 0), it is ahead (the cosine not below 0), its depth along the view is no more than
/// `range`, and the point the view reaches at that depth is within `depth · tan(angle)` of its box (the view's angle
/// until a record is the best, then that record's cosine, taken as radians). The best has the
/// highest `5 · (1 − distance / range) + 0.1 · 50 · signature + 45 · cosine`, above 0.
pub fn best_target_record(view: &SeekView, records: &[TargetRecord], ignore: u32) -> Result<Option<Scored>, String> {
    let mut best: Option<Scored> = None;
    let mut best_score = 0.0f32;
    // The exe reads the angle through its pointer for every record (`0x0052D500`) and writes each new best's cosine
    // through that pointer (`0x0052D695`): after a best, its cosine is the half angle.
    let mut angle = view.angle;
    for (index, record) in records.iter().enumerate() {
        if record.guid == ignore {
            continue;
        }
        let Some(row) = record.row else {
            return Err(format!("0x0052D3CB: target record {} has no row, the exe reads through +0x48", record.guid));
        };
        let signature = match view.kind {
            1 => row.heat,
            2 => row.radar,
            _ => 0.0,
        };
        if view.quality > 0.0 && view.quality > signature {
            continue;
        }
        let d: [f32; 3] = std::array::from_fn(|i| record.centre[i] - view.pos[i]);
        let distance = f64::from((d[2] * d[2] + d[1] * d[1]) + d[0] * d[0]).sqrt() as f32;
        let inverse = 1.0 / distance;
        let n = d.map(|x| x * inverse);
        let cosine = (view.dir[1] * n[1] + view.dir[2] * n[2]) + view.dir[0] * n[0];
        if 0.0 > cosine {
            continue;
        }
        let depth = distance / cosine;
        if depth > view.range {
            continue;
        }
        let index_of_angle = cvttss2si(TURN / TAU * angle + HALF) as u32;
        let tangent = sine(index_of_angle) / neg_zero_minus(sine(index_of_angle.wrapping_sub(0x800)));
        let radius = tangent * depth;
        let reached = std::array::from_fn(|i| view.pos[i] + view.dir[i] * depth);
        let turned = rotate_by(record.into_target.quat, reached);
        let mut outside = 0.0f32;
        for ((at, turn), half) in record.into_target.pos.iter().zip(turned).zip(record.half) {
            let beyond = (at + turn).abs() - half;
            if beyond > 0.0 {
                outside += beyond * beyond;
            }
        }
        if outside > radius * radius {
            continue;
        }
        let score = ((1.0 - distance / view.range) * NEARNESS_WEIGHT
            + (signature * SIGNATURE_WEIGHT[0]) * SIGNATURE_WEIGHT[1])
            + cosine * AHEAD_WEIGHT;
        if score > best_score {
            best_score = score;
            best = Some(Scored { index, signature, distance, cosine });
            angle = cosine;
        }
    }
    Ok(best)
}

/// `FUN_0052D350`: [`best_target_record`], then a world ray from the view to the best record's centre that ignores
/// `ignore` and the target itself and carries the target's guid ([`clear_ray_word`] reads it back). Answers the
/// ray's handle, 0 with no candidate.
pub fn lock_ray<H: LockHost + ?Sized>(
    view: &SeekView,
    records: &[TargetRecord],
    ignore: u32,
    rays: &mut RayJobs,
    host: &mut H,
) -> Result<u32, String> {
    let Some(best) = best_target_record(view, records, ignore)? else { return Ok(0) };
    let record = &records[best.index];
    let mask = if host.world_byte_cd()? { LOCK_MASK_CD } else { LOCK_MASK };
    Ok(rays.submit_with(
        RayRequest { from: view.pos, to: record.centre, mask, ignore, ignore_flag: 1, tag: LOCK_TAG },
        RaySlotExtra { word: record.guid, second_ignore: record.guid },
    ))
}

/// `FUN_0052E1F0(dt, targets, count)` with the seekers of [`collect_seekers`]: the missiles in flight look for
/// their targets again. A seeker reads last tick's ray: a target seen other than the one it holds is its candidate,
/// and becomes its target once it has been seen for `lock_time / quality`; `quality` is the current target's
/// signature, at least twice the weapon's minimum. With `dt` above 0 it then casts this tick's ray.
pub fn seek_targets<H: LockHost + ?Sized>(
    dt: f32,
    missiles: &mut [MissileRow],
    seekers: &[usize],
    targets: &[TargetRecord],
    rays: &mut RayJobs,
    host: &mut H,
) -> Result<(), String> {
    for &i in seekers {
        let (_, row, seek) =
            missiles.get_mut(i).ok_or_else(|| format!("0x0052E20A: seeker {i} is not a missile row"))?;
        if 0.0 >= dt && seek.ray == 0 {
            continue;
        }
        let Some(weapon) = host.weapon_record(seek.record_key)? else { continue };
        let Some(signature) = host.signature(row.target)? else { continue };
        let frame = host.round_scene_frame(row.round)?;
        let read = match weapon.kind {
            1 => signature.heat,
            2 => signature.radar,
            _ => 0.0,
        };
        let floor = weapon.minimum * 2.0;
        let quality = if read > floor { read } else { floor };
        if seek.ray != 0 {
            let seen = clear_ray_word(rays, seek.ray)?;
            let listed = seen as i32 > 0 && targets.iter().any(|t| t.guid == seen);
            if listed {
                let settled = if row.target == seen {
                    true
                } else if seek.candidate != seen {
                    seek.candidate = seen;
                    // `ucomiss; lahf; jnp`: only a quality equal to 0 leaves the time undivided.
                    seek.timer = if quality == 0.0 { weapon.lock_time } else { weapon.lock_time / quality };
                    false
                } else {
                    seek.timer -= dt;
                    if 0.0 >= seek.timer {
                        row.target = seen;
                        true
                    } else {
                        false
                    }
                };
                if settled {
                    seek.candidate = 0;
                    seek.timer = NO_TIME;
                }
            }
        }
        if 0.0 >= dt {
            seek.ray = 0;
            continue;
        }
        let view = SeekView {
            pos: frame.pos,
            dir: forward(frame.quat),
            kind: weapon.kind,
            quality,
            range: weapon.range,
            angle: row.lose_angle,
        };
        seek.ray = lock_ray(&view, targets, 0, rays, host)?;
    }
    Ok(())
}

/// `FUN_0052E8C0` (`edi` = a guid): the player of `guid`, else of the object `FUN_005362E0` gives for it; 0 for
/// neither.
pub fn player_of<H: LockHost + ?Sized>(guid: u32, host: &mut H) -> Result<u32, String> {
    let direct = host.player_link(guid)?;
    if direct != 0 {
        return Ok(direct);
    }
    let other = host.other_key(guid)?;
    if other == 0 {
        return Ok(0);
    }
    host.player_link(other)
}

/// `FUN_0052E4B0(dt, weapon)`: a weapon that holds a target after the trigger. The hold's time runs down, and the
/// hold ends on the tick that finds none left. While it lasts, the player last told of a lock is told it cleared
/// when the held target's player is another, and the state machine runs on the held target alone.
pub fn keep_hold<H: LockHost + ?Sized>(
    dt: f32,
    weapon: &LockWeapon,
    rows: &mut [(u32, RuntimeHomingWeapon)],
    rays: &mut RayJobs,
    host: &mut H,
) -> Result<(), String> {
    let (_, row) =
        rows.get_mut(weapon.row).ok_or_else(|| format!("0x0052E4B9: {} is not a lock row", weapon.row))?;
    let held = row.hold_target;
    if held == 0 {
        return Ok(());
    }
    if 0.0 >= row.hold_time {
        row.hold_target = 0;
        return Ok(());
    }
    row.hold_time -= dt;
    let target_row = host.target_row(held)?;
    let player = player_of(held, host)?;
    if row.notified != 0 && row.notified != player {
        host.lock_event(LockEvent {
            name: LockEventName::Clear,
            player: row.notified,
            owner: weapon.owner,
            vehicle: weapon.vehicle,
            weapon: u32::MAX,
            ammo: u32::MAX,
            percent: NO_PERCENT,
            point: NO_POINT,
        })?;
        row.notified = 0;
    }
    let Some(target_row) = target_row else { return Ok(()) };
    let mut record = TargetRecord { guid: held, row: Some(target_row), ..TargetRecord::default() };
    if fill_target(&mut record, host)? {
        host.lock_machine(&mut [*weapon], rows, dt, std::slice::from_ref(&record), rays)?;
    }
    Ok(())
}

/// The view key of the weapon whose lock row holds `weapon_key`.
fn view_of<H: LockHost + ?Sized>(host: &mut H, weapon_key: u32) -> Result<u32, String> {
    Ok(host.weapon_hold(weapon_key)?.map_or(0, |h| h.view))
}

/// `FUN_0052E580(record, row)` (`eax` = the owner, `edx` = the weapon): the aim of a wire-guided weapon. The row's
/// point takes last tick's ray (where it met an object, else its far end), and a new ray is cast from 1 m ahead of
/// the launcher's aim for the weapon's range, ignoring the owner's vehicle, or the owner.
pub fn wire_aim<H: LockHost + ?Sized>(
    record: &HomingWeaponRecord,
    row: &mut RuntimeHomingWeapon,
    owner: u32,
    weapon: u32,
    rays: &mut RayJobs,
    host: &mut H,
) -> Result<(), String> {
    let view = view_of(host, row.weapon_key)?;
    let (pos, dir) = aim_source(host, view, weapon)?;
    let from: [f32; 3] = std::array::from_fn(|i| dir[i] + pos[i]);
    let to: [f32; 3] = std::array::from_fn(|i| dir[i] * record.range + from[i]);
    let ridden = host.ride(owner)?;
    let ignore = if ridden != 0 { ridden } else { owner };
    if row.ray != 0 {
        if let Some((request, hit)) = rays.slot(row.ray)? {
            row.aim = match hit.filter(|h| h.owner_guid != 0) {
                Some(h) => h.point.to_array(),
                None => request.to,
            };
        }
    }
    row.ray = rays.submit(RayRequest { from, to, mask: AIM_MASK, ignore, ignore_flag: 1, tag: AIM_TAG });
    Ok(())
}

/// `FUN_0052D7F0`: the weapons that can lock this tick, in pool order, up to 50, as the records the state machine
/// takes; `least` takes their minima. A weapon takes part when its owner is alive, neither it nor the owner is
/// blocked, and it has something to lock with. A wire-guided one runs [`wire_aim`] and a holding one [`keep_hold`];
/// neither is listed.
pub fn lock_weapons<H: LockHost + ?Sized>(
    dt: f32,
    rows: &mut [(u32, RuntimeHomingWeapon)],
    least: &mut [f32; 2],
    rays: &mut RayJobs,
    host: &mut H,
) -> Result<Vec<LockWeapon>, String> {
    *least = [NO_MINIMUM; 2];
    let mut listed: Vec<LockWeapon> = Vec::new();
    // The slot the next weapon is written to: the last one's words stay when it was not counted.
    let mut slot = LockWeapon::default();
    for index in 0..rows.len() {
        if listed.len() >= MAX_LOCK_WEAPONS {
            break;
        }
        let (key, row) = &mut rows[index];
        let key = *key;
        let Some(hold) = host.weapon_hold(row.weapon_key)? else { continue };
        if hold.owner == 0 {
            continue;
        }
        let Some(health) = host.health(hold.owner)? else { continue };
        if LEAST_HEALTH > health || hold.flags & 3 != 0 {
            continue;
        }
        if row.missiles as i32 <= 0 && hold.word_30 == 0 && hold.view != 0 && !host.owner_answers_520ef0(hold.owner)? {
            continue;
        }
        let vehicle = host.vehicle_of(hold.owner)?;
        if vehicle != 0 {
            if !host.vehicle_weapon_locks(hold.owner, key)? {
                continue;
            }
        } else if !host.foot_weapon_locks(hold.owner, hold.word_28, key)? || host.owner_blocked(hold.owner)? {
            continue;
        }
        let record = host
            .weapon_record(row.record_key)?
            .ok_or_else(|| format!("0x0052D954: weapon {key} has no HomingWeapon record"))?;
        if record.kind == 3 {
            wire_aim(&record, row, hold.owner, key, rays, host)?;
            continue;
        }
        // Weapons of one owner that aim through a view object share the first one's aim.
        let same = if hold.view != 0 { listed.iter().find(|w| w.owner == hold.owner).copied() } else { None };
        if let Some(first) = same {
            slot.vehicle = first.vehicle;
            slot.pos = first.pos.map(crate::round_spawn::x87);
            slot.dir = first.dir.map(crate::round_spawn::x87);
        }
        slot.weapon = key;
        slot.owner = hold.owner;
        slot.row = index;
        slot.handled = false;
        if same.is_none() {
            slot.vehicle = vehicle;
            (slot.pos, slot.dir) = aim_source(host, hold.view, key)?;
        }
        let record_key = row.record_key;
        if row.hold_target != 0 {
            keep_hold(dt, &slot, rows, rays, host)?;
            continue;
        }
        listed.push(slot);
        let record = host
            .weapon_record(record_key)?
            .ok_or_else(|| format!("0x0052DA1F: weapon {key} has no HomingWeapon record"))?;
        lower_minimum(least, &record);
    }
    Ok(listed)
}

/// The rows the lock-on pass walks, each pool in its order.
pub struct LockPools<'a> {
    /// `RuntimeHomingWeapon` (`0x017BF6C0`), keyed by weapon.
    pub weapons: &'a mut [(u32, RuntimeHomingWeapon)],
    /// `RuntimeHomingProjectile` (`0x017BF710`).
    pub missiles: &'a mut [MissileRow],
    /// The targets' pool `0x017BF760`.
    pub targets: &'a [(u32, TargetRow)],
}

/// `FUN_0052E730`, the lock-on pass: the weapons ([`lock_weapons`]) and the missiles in flight
/// ([`collect_seekers`]), then the targets their signatures reach ([`collect_targets`]), the state machine for the
/// weapons and [`seek_targets`] for the missiles. Nothing runs without a target row, or without a weapon or a
/// missile.
pub fn lock_pass<H: LockHost + ?Sized>(
    dt: f32,
    pools: LockPools<'_>,
    rays: &mut RayJobs,
    host: &mut H,
) -> Result<(), String> {
    if (pools.weapons.is_empty() && pools.missiles.is_empty()) || pools.targets.is_empty() {
        return Ok(());
    }
    let mut least = [NO_MINIMUM; 2];
    let mut weapons = lock_weapons(dt, pools.weapons, &mut least, rays, host)?;
    let seekers = collect_seekers(pools.missiles, &mut least, host)?;
    if weapons.is_empty() && seekers.is_empty() {
        return Ok(());
    }
    let mut records = [TargetRecord::default(); MAX_LOCK_TARGETS];
    let count = collect_targets(pools.targets, least, &mut records, host)?;
    if count == 0 {
        return Ok(());
    }
    host.lock_machine(&mut weapons, pools.weapons, dt, &records[..count], rays)?;
    seek_targets(dt, pools.missiles, &seekers, &records[..count], rays, host)
}

/// An event of the launch: no percent and no screen point.
fn launch_event(name: LockEventName, player: u32, owner: u32, vehicle: u32, weapon: u32, ammo: u32) -> LockEvent {
    LockEvent { name, player, owner, vehicle, weapon, ammo, percent: NO_PERCENT, point: NO_POINT }
}

/// The words of the new missile row that `FUN_0052D120` inserts without writing: they hold what its stack held, and
/// the caller says what that is, every one (there is no default: [`HOMING_NO_DELAY`] would read as clear).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnwrittenRowWords {
    /// `+0x54`: the launch sets or clears bit `0x2` only; the other bits, [`HOMING_NO_DELAY`] among them, are these.
    pub flags: u8,
    /// `+0x38`: the aim point of a missile that is not wire guided.
    pub aim: [f32; 3],
    /// `+0x50`.
    pub ray: u32,
}

/// `FUN_0052D120(owner, weapon, round)`: the row of the missile just fired, from the weapon's lock row; `None`
/// (no row) for a weapon that is neither wire guided nor holding a target whose [`timer`](RuntimeHomingWeapon::timer)
/// is not above 0. The lock row's target is used up, or its count of wire-guided missiles goes up. The target's
/// player is told the lock cleared and then, with the row, that a missile is launched. `FUN_0052CB50` builds the
/// row's two handles; the row is inserted under `round`.
///
/// The insert's two other effects are logged once each, not done: the container's change stamp
/// `++[0x017BF740]` (`0x0052D327`), which only makes cached row handles look again, and the port keeps none; and
/// the attach report `0x00665590(round, [0x017BF6FC])` (`0x0052D340`), whose id is -1 in both captures
/// ([`crate::round_spawn`]), which that function drops.
pub fn launch_row<H: LockHost + ?Sized>(
    owner: u32,
    weapon: u32,
    round: u32,
    lock: &mut RuntimeHomingWeapon,
    unwritten: UnwrittenRowWords,
    host: &mut H,
) -> Result<Option<(RuntimeHomingProjectile, HomingSeek)>, String> {
    let player = if lock.target != 0 { player_of(lock.target, host)? } else { 0 };
    let vehicle = if player != 0 { host.ride(owner)? } else { 0 };
    let record = host
        .weapon_record(lock.record_key)?
        .ok_or_else(|| format!("0x0052D1BC: weapon {weapon} has no HomingWeapon record"))?;
    let mut row = RuntimeHomingProjectile {
        round,
        turn_rate: lock.turn_rate,
        radius: lock.radius,
        lose_angle: lock.lose_angle,
        weapon,
        target: 0,
        part: 0,
        aim: unwritten.aim,
        age: 0.0,
        flags: unwritten.flags,
    };
    if record.kind == 3 {
        row.flags |= HOMING_AT_WEAPON_POINT;
        row.aim = lock.aim;
        lock.missiles = lock.missiles.wrapping_add(1);
    } else {
        if lock.target != 0 && lock.timer.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
            row.target = lock.target;
            row.part = record.part;
        }
        if player != 0 {
            host.lock_event(launch_event(LockEventName::Clear, player, owner, vehicle, weapon, u32::MAX))?;
        }
        lock.target = 0;
        lock.timer = NO_TIME;
        if row.target == 0 {
            return Ok(None);
        }
        row.flags &= !HOMING_AT_WEAPON_POINT;
    }
    if player != 0 {
        host.lock_event(launch_event(LockEventName::Launched, player, owner, vehicle, weapon, round))?;
    }
    let seek = HomingSeek { record_key: weapon, candidate: 0, timer: 0.0, ray: unwritten.ray };
    static STAMP: Once = Once::new();
    static REPORT: Once = Once::new();
    STAMP.call_once(|| println!("[unported] 0x017BF740 the RuntimeHomingProjectile change stamp is not kept"));
    REPORT.call_once(|| {
        println!("[unported] 0x00665590 the RuntimeHomingProjectile attach report (id [0x017BF6FC]) is not made")
    });
    Ok(Some((row, seek)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::{HomingStats, WeaponStats};

    fn launcher() -> WeaponStats {
        WeaponStats { homing: Some(HomingStats::default()), ..WeaponStats::default() }
    }

    #[test]
    fn lock_fsm_acquires_after_lock_on_time() {
        let mut world = World::new();
        let mut bus = EventBus::new();
        let shooter = world.spawn(());
        let _target = world.spawn((Transform::from_translation(Vec3::new(0.0, 0.0, 30.0)), Health::new(100.0)));
        let mut stats = launcher();
        stats.homing.as_mut().unwrap().lock_on_time = 0.1;
        let mut w = WeaponStatsStandIn::new(shooter, stats);
        w.muzzle = Vec3::ZERO;
        w.aim_dir = Vec3::Z; // pointing straight at the target
        let we = world.spawn((w,));

        // Tick 1: acquires (Start) → Acquiring.
        homing_lock_system(&mut world, 1.0 / 60.0, &mut bus);
        assert!(matches!(world.get::<&WeaponStatsStandIn>(we).unwrap().lock, HomingState::Acquiring { .. }));
        // Advance past lock_on_time → Locked.
        homing_lock_system(&mut world, 0.2, &mut bus);
        assert!(matches!(world.get::<&WeaponStatsStandIn>(we).unwrap().lock, HomingState::Locked { .. }));
    }

    /// The guided launch is refused with the unread items named, not a missile on an invented speed.
    #[test]
    fn launch_is_refused_until_the_guided_spawn_is_read() {
        let mut world = World::new();
        let mut bus = EventBus::new();
        let shooter = world.spawn(());
        let target = world.spawn((Transform::from_translation(Vec3::new(20.0, 0.0, 40.0)), Health::new(100.0)));
        let mut w = WeaponStatsStandIn::new(shooter, launcher());
        w.lock = HomingState::Locked { target };
        let we = world.spawn((w,));
        let err = launch_missile(&mut world, &mut bus, we).unwrap_err();
        assert!(err.contains("FUN_0052D120") && err.contains("0x017BF710"), "{err}");
        assert_eq!(world.query::<&RuntimeHomingProjectile>().iter().count(), 0, "no missile spawned");
    }
}
