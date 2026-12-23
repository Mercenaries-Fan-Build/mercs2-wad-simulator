//! Homing / lock-on FSM — the cleanest first-hand recovery in the code map (§4), ported faithfully.
//!
//! Pipeline (exe → reimpl):
//! - **Lock FSM** `FUN_0052dce0` → [`homing_lock_system`]: per homing weapon × candidate target,
//!   evaluate lock geometry (angle/distance), advance the per-weapon lock timer, and emit
//!   `HomingLockStart` (acquire, state 2) / `HomingLockUpdate` (hold, state 3) / `HomingLockClear`
//!   (lost, state 1) — the exact `local_44 ∈ {1,2,3}` selector.
//! - **Launch** `FUN_0052d120` → [`launch_missile`]: an error. The guided missile's spawn path and its
//!   speed are unread (see the function).
//! - **The missile in flight** `FUN_0052cbb0` → [`step_missile`], on a [`RuntimeHomingProjectile`] row
//!   (`0x017BF6F8`): it turns the round's own frame toward the aim point ([`aim_point`], `FUN_0052eab0`).
//!   The round's flight is the projectile pass's; the step has no velocity operand.
//! - **The launcher's aim** `FUN_0052ed00` → [`aim_source`].
//!
//! The lock-on weapon row `RuntimeHomingWeapon` (`0x017BF6A8`) is updated by `FUN_0052e1f0`.

use glam::Vec3;
use hecs::{Entity, World};

use mercs2_core::d3dx::{matrix_rotation_quaternion, matrix_to_quaternion, quaternion_normalize, vec3_transform_normal};
use mercs2_core::event::{Event, EventArg, EventBus};
use mercs2_core::Transform;

use crate::components::{
    HomingState, RuntimeHomingProjectile, WeaponFrame, WeaponStatsStandIn, HOMING_AT_WEAPON_POINT, HOMING_NO_DELAY,
};
use mercs2_core::Health;
use crate::events::{HOMING_LOCK_CLEAR, HOMING_LOCK_START, HOMING_LOCK_UPDATE};
use crate::projectile::forward;
use crate::round_spawn::{copy_frame, KillRecord};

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

/// Launch a guided missile from a homing [`WeaponStatsStandIn`] that is `Locked` — the `FUN_0052d120` path:
/// an error, because what the exe launches is unread. `FUN_0052D120` inserts a record into pool
/// `0x017BF710` through `FUN_0064A600` and writes no speed; the missile's spawn path is not found, and
/// its speed is INFERRED to be a RuntimeProjectile `+0x84` from ControllerVelocity (`FUN_0052CB50` walks
/// the RuntimeProjectile container `0x017BED48`). Called from [`crate::firing::weapon_firing_system`].
pub fn launch_missile(_world: &mut World, _bus: &mut EventBus, weapon: Entity) -> Result<(), String> {
    Err(format!(
        "weapon {weapon:?}: the guided launch FUN_0052D120 is not ported (its spawn path, the pool 0x017BF710 insert \
         via FUN_0064A600, and the missile's speed, INFERRED RuntimeProjectile +0x84 from ControllerVelocity, are unread)"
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

/// `v` turned by `q` (`0x008234C0`, and the rotation of `0x00824D90`): `D3DXQuaternionNormalize`,
/// `D3DXMatrixRotationQuaternion`, `D3DXVec3TransformNormal`.
fn turned(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let m = matrix_rotation_quaternion(quaternion_normalize(q));
    vec3_transform_normal(
        v,
        &[m[0][0], m[0][1], m[0][2], 0.0, m[1][0], m[1][1], m[1][2], 0.0, m[2][0], m[2][1], m[2][2], 0.0, 0.0, 0.0, 0.0, 1.0],
    )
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
            let r = turned(frame.quat, centre);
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
            turned(mercs2_core::sine::axis_angle(axis.map(|x| x * inverse), turn), nose)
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
