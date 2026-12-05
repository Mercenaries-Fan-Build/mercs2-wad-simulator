//! Homing / lock-on FSM — the cleanest first-hand recovery in the code map (§4), ported faithfully.
//!
//! Pipeline (exe → reimpl):
//! - **Lock FSM** `FUN_0052dce0` → [`homing_lock_system`]: per homing weapon × candidate target,
//!   evaluate lock geometry (angle/distance), advance the per-weapon lock timer, and emit
//!   `HomingLockStart` (acquire, state 2) / `HomingLockUpdate` (hold, state 3) / `HomingLockClear`
//!   (lost, state 1) — the exact `local_44 ∈ {1,2,3}` selector.
//! - **Launch** `FUN_0052d120` → [`launch_missile`]: an error. The guided missile's spawn path and its
//!   speed are unread (see the function).
//! - **Guided flight** `FUN_0052e1f0` → [`homing_flight_system`]: per missile, steering of the
//!   velocity toward the target + a detonation/arm timer, then advance position and test impact. This
//!   body is the code map's reading of `FUN_0052e1f0` (cross-product velocity steering), which the asm
//!   does not support: `0x0052E2B8`–`0x0052E35F` builds a basis from the round's quaternion
//!   (`s = 2/|q|²`, `DAT_00b92874` = 2.0, `DAT_00b9b664` = 1.0), with no velocity operand and no gravity.
//!   It is a stand-in until the guided step is read (Part 9).

use glam::Vec3;
use hecs::{Entity, World};

use mercs2_core::event::{Event, EventArg, EventBus};
use mercs2_core::{PhysicsQuery, Transform};

use crate::components::{HomingState, RuntimeExplosion, RuntimeHomingWeapon, WeaponStatsStandIn};
use mercs2_core::Health;
use crate::events::{HOMING_LOCK_CLEAR, HOMING_LOCK_START, HOMING_LOCK_UPDATE};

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

/// Advance every guided [`RuntimeHomingWeapon`] one fixed step — the code map's reading of
/// `FUN_0052e1f0`, a stand-in (module doc): cross-product steering of the velocity toward the
/// (refreshed) target + the detonation/arm timer, then move and test impact. Detonates (spawns a [`RuntimeExplosion`]) on
/// proximity to the target, on the arm timer reaching zero, or on a swept-segment impact.
///
/// Returns the number of missiles that detonated this tick.
pub fn homing_flight_system(
    world: &mut World,
    dt: f32,
    _bus: &mut EventBus,
    physics: Option<&dyn PhysicsQuery>,
) -> u32 {
    // Pass 1 (immutable target reads + integration): decide each missile's new kinematics + whether it
    // detonates. Collect detonations to apply after.
    struct Step {
        missile: Entity,
        new_pos: Vec3,
        new_vel: Vec3,
        new_timer: f32,
        detonate_at: Option<Vec3>,
    }
    let mut steps = Vec::new();

    for (me, m) in world.query::<(Entity, &RuntimeHomingWeapon)>().iter() {
        // Refresh the target handle (it may have moved or died).
        let target_pos = world.get::<&Transform>(m.target).ok().map(|t| t.translation);

        let mut vel = m.vel;
        // Cross-product steering toward the target (the `FUN_0052e1f0` steering vector).
        if let Some(tp) = target_pos {
            let to = tp - m.pos;
            let to_len = to.length();
            let speed = vel.length();
            if to_len > 1e-3 && speed > 1e-3 {
                let dir = vel / speed;
                let tdir = to / to_len;
                // Rotation axis = dir × tdir; angle to rotate this tick = turn_speed (rad/s) * dt,
                // clamped to the remaining angle to the target.
                let axis = dir.cross(tdir);
                let axis_len = axis.length();
                if axis_len > 1e-6 {
                    let angle_to = dir.dot(tdir).clamp(-1.0, 1.0).acos();
                    let step = (m.turn_speed * dt).min(angle_to);
                    let q = glam::Quat::from_axis_angle(axis / axis_len, step);
                    vel = q * dir * speed;
                }
            }
        }
        // Detonation / arm timer.
        let new_timer = m.arm_timer - dt;
        let mut detonate_at: Option<Vec3> = None;
        if let Some(tp) = target_pos {
            if (tp - m.pos).length() <= m.detonation_distance {
                detonate_at = Some(m.pos);
            }
        }
        if detonate_at.is_none() && new_timer <= 0.0 {
            detonate_at = Some(m.pos);
        }

        // Swept-segment impact (terrain / other geometry).
        let to = m.pos + vel * dt;
        if detonate_at.is_none() {
            let seg = to - m.pos;
            let len = seg.length();
            if len > 1e-6 {
                if let Some(pq) = physics {
                    if let Some(hit) = pq.raycast(m.pos, seg / len, len) {
                        detonate_at = Some(hit.point);
                    }
                }
            }
        }

        steps.push(Step {
            missile: me,
            new_pos: to,
            new_vel: vel,
            new_timer,
            detonate_at,
        });
    }

    // Pass 2 (mutable): apply kinematics or detonate.
    let mut detonations: Vec<(Entity, Vec3)> = Vec::new();
    for s in &steps {
        if let Some(point) = s.detonate_at {
            detonations.push((s.missile, point));
        } else if let Ok(mut m) = world.get::<&mut RuntimeHomingWeapon>(s.missile) {
            m.pos = s.new_pos;
            m.vel = s.new_vel;
            m.arm_timer = s.new_timer;
        }
    }

    let mut n = 0u32;
    for (missile, point) in detonations {
        let payload = world
            .get::<&RuntimeHomingWeapon>(missile)
            .ok()
            .map(|m| (m.owner, m.explosive, m.damage_key));
        if let Some((owner, exp, key)) = payload {
            world.spawn((RuntimeExplosion::new(Some(owner), point, exp, key),));
            let _ = world.despawn(missile);
            n += 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::WeaponStats;

    #[test]
    fn lock_fsm_acquires_after_lock_on_time() {
        let mut world = World::new();
        let mut bus = EventBus::new();
        let shooter = world.spawn(());
        let _target = world.spawn((Transform::from_translation(Vec3::new(0.0, 0.0, 30.0)), Health::new(100.0)));
        let mut stats = WeaponStats::rocket_launcher();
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
        let mut w = WeaponStatsStandIn::new(shooter, WeaponStats::rocket_launcher());
        w.lock = HomingState::Locked { target };
        let we = world.spawn((w,));
        let err = launch_missile(&mut world, &mut bus, we).unwrap_err();
        assert!(err.contains("FUN_0052D120") && err.contains("0x017BF710"), "{err}");
        assert_eq!(world.query::<&RuntimeHomingWeapon>().iter().count(), 0, "no missile spawned");
    }
}
