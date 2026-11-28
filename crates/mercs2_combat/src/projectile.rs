//! Projectile lifecycle — the `RuntimeProjectile` per-tick integration (code map §3 / §9 step 3).
//!
//! Faithful to the Xbox sub-phase order `Update::Gravity` → `Update::Movement` → `Update::Raycast`
//! (code map §3): each tick applies gravity, moves by velocity, then raycasts the **swept segment**
//! for impact. On a direct hit the projectile applies its damage (and, if explosive, detonates a
//! [`crate::components::RuntimeExplosion`]); on lifetime expiry it despawns (an explosive projectile
//! detonates in place — a grenade/warhead fuze). The generic non-homing leaf's exact impact predicate
//! is confirm-live (SecuROM ring fetch, §3); the velocity+gravity+raycast structure is faithful.

use glam::Vec3;
use hecs::{Entity, World};

use mercs2_core::event::EventBus;
use mercs2_core::PhysicsQuery;

use crate::components::{RuntimeExplosion, RuntimeProjectile, WeaponFrame};
use mercs2_core::Human;
use crate::impact::Impact;

/// `[0x00DFDCCC]`: the longest sub-step of [`integrate`], `0x3DA3D70A`.
const SUB_STEP: f32 = f32::from_bits(0x3DA3_D70A);
/// `[0x00DFCB9C]`: the up axis of the gravity branch's look-at.
const UP: [f32; 3] = [0.0, 1.0, 0.0];
/// `[0x00B92874]`.
const TWO: f32 = 2.0;
/// `[0x00B9B664]`.
const ONE: f32 = 1.0;

/// What [`integrate`] reads from the world: the Havok world's gravity (`[[[0x0117504C]+0x23C]+0x10]`) and
/// the world box (min `0x0179C7BC`, max `0x0179C7C8`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlightWorld {
    pub gravity: [f32; 3],
    pub box_min: [f32; 3],
    pub box_max: [f32; 3],
}

/// What [`integrate`] hands back: the distance flown (the sum of speed·h over the sub-steps, `xmm0`) and
/// whether a sub-step left the world box (the caller's `rec+0x9C |= 2`, `0x0052FB60`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Flown {
    pub distance: f32,
    pub out_of_world: bool,
}

/// `FUN_0052F450(rec, dt, pose)`: the projectile pose moved through `dt` in sub-steps `h = min(remaining,
/// 0.08)`, each adding `speed·h` to the distance flown.
///
/// - GravityScale 0 (`ucomiss`, so a NaN takes the other branch): the position moves along the
///   quaternion's forward axis, `s = 2 / (((x² + y²) + z²) + w²)`, `fwd = (y·(w·s) + x·(z·s),
///   y·(z·s) − x·(w·s), (w·(w·s) + z·(z·s)) − 1)`, `p += fwd·(speed·h)` (`0x0052F7CF`–`0x0052F896`).
/// - Otherwise the velocity `v = (gravity·GravityScale)·h + fwd·speed` bends the heading: the target
///   `p + v·h` and the frame [`mercs2_core::d3dx::look_at`]`(v, up, target)` give the new position and,
///   through `FUN_008231D0`, the new quaternion; the frame counter goes `max(c, 1) + 1`
///   (`0x0052F89B`–`0x0052FAB4`).
/// - A sub-step ending outside the world box (`comiss`, so a NaN is outside) returns at once without
///   writing the pose; otherwise the pose takes the position and quaternion and its counter becomes
///   `max(counter, c) + 1`, where `c` starts at `max(counter, 1) + 1` (`0x0052FAB7`–`0x0052FB51`).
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
        let [qx, qy, qz, qw] = q;
        let s = TWO / (((qx * qx + qy * qy) + qz * qz) + qw * qw);
        let (zs, ws) = (qz * s, qw * s);
        let fwd = [qy * ws + qx * zs, qy * zs - qx * ws, (qw * ws + qz * zs) - ONE];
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
        let inside = (0..3).all(|i| world.box_max[i] >= next[i] && next[i] >= world.box_min[i]);
        if !inside {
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

/// One resolved projectile outcome, applied after the (immutable) integration query is dropped.
enum Outcome {
    /// Direct hit on `victim` (if any) at `point`; despawn the projectile. `normal` is the physics
    /// contact normal (may be degenerate → the impact channel falls back to reverse-travel); `dir` is
    /// the projectile's unit travel direction at impact (the reverse-travel fallback source).
    Hit {
        proj: Entity,
        victim: Option<Entity>,
        point: Vec3,
        normal: Vec3,
        dir: Vec3,
    },
    /// Lifetime expired at `point`; despawn (detonate in place if explosive).
    Expired { proj: Entity, point: Vec3 },
}

/// Advance every [`RuntimeProjectile`] one fixed step. Returns the number despawned this tick
/// (impact + expiry) for tests/telemetry. This is the legacy entry point that **discards** the impact
/// FX channel; call [`projectile_system_impacts`] to capture it.
pub fn projectile_system(
    world: &mut World,
    dt: f32,
    bus: &mut EventBus,
    physics: Option<&dyn PhysicsQuery>,
) -> u32 {
    let mut sink = Vec::new();
    projectile_system_impacts(world, dt, bus, physics, &mut sink)
}

/// Advance every [`RuntimeProjectile`] one fixed step, appending a bullet/blood [`Impact`] for each
/// **non-explosive** direct hit to `impacts` (explosive rounds emit their impact through the
/// [`RuntimeExplosion`] they spawn, handled by [`explosion_system_impacts`]). Returns the number
/// despawned this tick.
pub fn projectile_system_impacts(
    world: &mut World,
    dt: f32,
    bus: &mut EventBus,
    physics: Option<&dyn PhysicsQuery>,
    impacts: &mut Vec<Impact>,
) -> u32 {
    let mut outcomes: Vec<Outcome> = Vec::new();

    for (pe, p) in world.query::<(Entity, &mut RuntimeProjectile)>().iter() {
        // Update::Gravity — +Y up, so gravity subtracts from vy.
        p.vel.y -= p.gravity * dt;
        // Update::Movement — integrate.
        let from = p.pos;
        let to = p.pos + p.vel * dt;
        // Update::Raycast — sweep the segment for an impact.
        let seg = to - from;
        let len = seg.length();
        let mut impacted = false;
        if len > 1e-6 {
            if let Some(pq) = physics {
                let dir = seg / len;
                if let Some(hit) = pq.raycast(from, dir, len) {
                    outcomes.push(Outcome::Hit {
                        proj: pe,
                        victim: hit.entity,
                        point: hit.point,
                        normal: hit.normal,
                        dir,
                    });
                    impacted = true;
                }
            }
        }
        if impacted {
            continue;
        }
        p.pos = to;
        // Lifetime.
        p.life -= dt;
        if p.life <= 0.0 {
            outcomes.push(Outcome::Expired { proj: pe, point: p.pos });
        }
    }

    let mut despawned = 0u32;
    for outcome in outcomes {
        let (proj, victim, point, hit_facing) = match outcome {
            Outcome::Hit { proj, victim, point, normal, dir } => (proj, victim, point, Some((normal, dir))),
            Outcome::Expired { proj, point } => (proj, None, point, None),
        };
        // Read the projectile's payload before despawning it.
        let payload = world.get::<&RuntimeProjectile>(proj).ok().map(|p| {
            (
                p.owner,
                p.damage,
                p.damage_key,
                p.explosive,
            )
        });
        let Some((owner, damage, key, explosive)) = payload else {
            continue;
        };
        // Direct hit damage.
        if let Some(v) = victim {
            crate::damage::apply_hit(world, bus, v, Some(owner), damage, key);
        }
        // Explosive round: spawn a blast at the impact/expiry point (its Explosion impact is emitted by
        // the explosion pass). A non-explosive direct hit emits a bullet/blood impact here.
        if let Some(exp) = explosive {
            world.spawn((RuntimeExplosion::new(Some(owner), point, exp, key),));
        } else if let Some((normal, dir)) = hit_facing {
            // A person hit sprays blood; a world/prop/vehicle hit leaves a bullet hole.
            let is_character = victim.map(|v| world.get::<&Human>(v).is_ok()).unwrap_or(false);
            impacts.push(Impact::from_hit(point, normal, dir, is_character));
        }
        let _ = world.despawn(proj);
        despawned += 1;
    }
    despawned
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
    use mercs2_core::{Health, Human};
    use crate::damage::DamageKey;
    use crate::stats::ExplosiveStats;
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
    /// repo), over GravityScale × speed × dt × pose, the world gravity and box the capture's (the `#` line):
    /// the pose after, the distance flown and the out-of-world flag, bit for bit.
    #[test]
    fn integrate_matches_fun_0052f450() {
        let table = include_str!("../gate_data/weapons/g9_integrator.tsv");
        let world_line = table.lines().next().expect("the # world line");
        let w: Vec<f32> = world_line.split_whitespace().filter(|t| t.starts_with("0x")).map(|t| hexf(t, world_line)).collect();
        assert_eq!(w.len(), 9, "{world_line}");
        let world = FlightWorld { gravity: [w[0], w[1], w[2]], box_min: [w[3], w[4], w[5]], box_max: [w[6], w[7], w[8]] };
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
        let world = FlightWorld { gravity: [0.0, -9.0, 0.0], box_min: [-4096.0; 3], box_max: [4096.0; 3] };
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

    #[test]
    fn projectile_falls_under_gravity_and_expires() {
        let mut world = World::new();
        let mut bus = EventBus::new();
        let owner = world.spawn(());
        let pe = world.spawn((RuntimeProjectile {
            owner,
            pos: Vec3::ZERO,
            vel: Vec3::new(0.0, 0.0, 20.0),
            gravity: 10.0,
            life: 0.05,
            damage: 5.0,
            damage_key: DamageKey::BulletLarge,
            explosive: None,
        },));
        // One 1/60 tick: gravity pulls vy negative, position advances +Z.
        projectile_system(&mut world, 1.0 / 60.0, &mut bus, Some(&NoPhysics));
        let p = world.get::<&RuntimeProjectile>(pe).unwrap();
        assert!(p.vel.y < 0.0, "gravity applied");
        assert!(p.pos.z > 0.0, "moved forward");
        drop(p);
        // Run past its short life → despawn.
        let n = projectile_system(&mut world, 0.05, &mut bus, Some(&NoPhysics));
        assert_eq!(n, 1);
        assert!(world.get::<&RuntimeProjectile>(pe).is_err());
    }

    #[test]
    fn explosive_projectile_detonates_on_expiry() {
        let mut world = World::new();
        let mut bus = EventBus::new();
        let owner = world.spawn(());
        // A victim sitting where the projectile expires.
        let victim = world.spawn((Transform::from_translation(Vec3::new(0.0, 0.0, 1.0)), Health::new(100.0)));
        world.spawn((RuntimeProjectile {
            owner,
            pos: Vec3::new(0.0, 0.0, 1.0),
            vel: Vec3::ZERO,
            gravity: 0.0,
            life: 0.01,
            damage: 0.0,
            damage_key: DamageKey::Explosion,
            explosive: Some(ExplosiveStats { radius: 5.0, max_force: 10.0, damage: 60.0, min_force_falloff: 0.0 }),
        },));
        // Expire the projectile → spawns a RuntimeExplosion.
        projectile_system(&mut world, 0.02, &mut bus, Some(&NoPhysics));
        // Run the explosion system → damages the nearby victim (centre → full damage).
        let applied = explosion_system(&mut world, 1.0 / 60.0, &mut bus, Some(&NoPhysics));
        assert_eq!(applied, 1);
        assert!(world.get::<&Health>(victim).unwrap().cur < 100.0);
    }

    /// A physics stub that reports a hit at a fixed distance ahead with an optional victim.
    struct HitAhead {
        victim: Option<Entity>,
        dist: f32,
    }
    impl PhysicsQuery for HitAhead {
        fn raycast(&self, origin: Vec3, dir: Vec3, max: f32) -> Option<RayHit> {
            if self.dist <= max {
                Some(RayHit {
                    point: origin + dir * self.dist,
                    normal: -dir,
                    distance: self.dist,
                    entity: self.victim,
                })
            } else {
                None
            }
        }
        fn closest_point(&self, _p: Vec3, _m: f32) -> Option<ClosestPoint> {
            None
        }
        fn move_character(&self, pos: Vec3, delta: Vec3, _r: f32, _h: f32, _s: f32) -> Vec3 {
            pos + delta
        }
    }

    #[test]
    fn non_explosive_projectile_hit_emits_bullet_or_blood() {
        use crate::impact::ImpactKind;
        // World hit (no victim) → Bullet.
        let mut world = World::new();
        let mut bus = EventBus::new();
        let owner = world.spawn(());
        world.spawn((RuntimeProjectile {
            owner,
            pos: Vec3::ZERO,
            vel: Vec3::new(0.0, 0.0, 30.0),
            gravity: 0.0,
            life: 5.0,
            damage: 10.0,
            damage_key: DamageKey::BulletLarge,
            explosive: None,
        },));
        let mut impacts = Vec::new();
        projectile_system_impacts(&mut world, 1.0 / 60.0, &mut bus, Some(&HitAhead { victim: None, dist: 0.1 }), &mut impacts);
        assert_eq!(impacts.len(), 1);
        assert_eq!(impacts[0].kind, ImpactKind::Bullet);

        // Person hit (`Human` victim) → Blood.
        let mut world = World::new();
        let mut bus = EventBus::new();
        let owner = world.spawn(());
        let victim = world.spawn((Human, Health::new(100.0)));
        world.spawn((RuntimeProjectile {
            owner,
            pos: Vec3::ZERO,
            vel: Vec3::new(0.0, 0.0, 30.0),
            gravity: 0.0,
            life: 5.0,
            damage: 10.0,
            damage_key: DamageKey::BulletLarge,
            explosive: None,
        },));
        let mut impacts = Vec::new();
        projectile_system_impacts(&mut world, 1.0 / 60.0, &mut bus, Some(&HitAhead { victim: Some(victim), dist: 0.1 }), &mut impacts);
        assert_eq!(impacts.len(), 1);
        assert_eq!(impacts[0].kind, ImpactKind::Blood);

        // Health-bearing non-human (a vehicle) → Bullet: the predicate is `Human`, not `Health`.
        let mut world = World::new();
        let mut bus = EventBus::new();
        let owner = world.spawn(());
        let car = world.spawn((Health::new(600.0),));
        world.spawn((RuntimeProjectile {
            owner,
            pos: Vec3::ZERO,
            vel: Vec3::new(0.0, 0.0, 30.0),
            gravity: 0.0,
            life: 5.0,
            damage: 10.0,
            damage_key: DamageKey::BulletLarge,
            explosive: None,
        },));
        let mut impacts = Vec::new();
        projectile_system_impacts(&mut world, 1.0 / 60.0, &mut bus, Some(&HitAhead { victim: Some(car), dist: 0.1 }), &mut impacts);
        assert_eq!(impacts.len(), 1);
        assert_eq!(impacts[0].kind, ImpactKind::Bullet, "a vehicle does not bleed");
    }

    #[test]
    fn explosive_projectile_emits_explosion_not_bullet() {
        use crate::impact::ImpactKind;
        let mut world = World::new();
        let mut bus = EventBus::new();
        let owner = world.spawn(());
        world.spawn((RuntimeProjectile {
            owner,
            pos: Vec3::ZERO,
            vel: Vec3::ZERO,
            gravity: 0.0,
            life: 0.01,
            damage: 0.0,
            damage_key: DamageKey::Explosion,
            explosive: Some(ExplosiveStats { radius: 5.0, max_force: 10.0, damage: 60.0, min_force_falloff: 0.0 }),
        },));
        let mut impacts = Vec::new();
        // Expiry spawns a RuntimeExplosion; the projectile pass itself emits NO impact for explosives.
        projectile_system_impacts(&mut world, 0.02, &mut bus, Some(&NoPhysics), &mut impacts);
        assert!(impacts.is_empty(), "explosive round defers its impact to the explosion pass");
        // The explosion pass emits exactly one Explosion impact (facing world-up).
        explosion_system_impacts(&mut world, 1.0 / 60.0, &mut bus, Some(&NoPhysics), &mut impacts);
        assert_eq!(impacts.len(), 1);
        assert_eq!(impacts[0].kind, ImpactKind::Explosion);
        assert_eq!(impacts[0].normal, Vec3::Y);
    }
}
