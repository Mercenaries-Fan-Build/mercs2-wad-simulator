# mercs2_combat

Weapons and combat for the Mercenaries 2 reimplementation: `wpn_*` gun stats, the projectile lifecycle, the homing/lock-on FSM, and a damage/explosion applier.

## What it is

A leaf simulation crate holding the whole per-frame combat pipeline as ECS components plus systems over a `hecs::World`:

* `WeaponSystem` — the per-frame driver. One `tick` sequences the combat passes in the exe's order: **homing lock FSM → firing → guided flight → projectiles → explosions**.
* Firing: fire-rate cooldown, `iClipSize` magazine / reload gating, `iBulletsPerShot`, hitscan-vs-projectile dispatch.
* Homing: the lock-on FSM (acquire / hold / lose), missile launch, and guided flight (cross-product steering + gravity bias + detonation timer).
* Projectiles: gravity → movement → swept raycast, direct hits, lifetime expiry, explosive fuzes.
* Damage: radius falloff, the `DamageKey` taxonomy, and `DamageMsg` / `DestroyMsg` posts into the destruction state machine.
* Impacts: an output channel of resolved-hit records (bullet hole / blood splatter / explosion mark) for the decal and particle consumers to spawn FX from.
* `wpn_*` stat loading and the engine-side bodies for the `Weapon` / `Airstrike` / inventory Lua cfuncs.

Hit tests go through `mercs2_core::PhysicsQuery`; events go on the `mercs2_core` event bus. It depends only on `mercs2_core` + `mercs2_formats` — no leaf→leaf edge.

## Where it comes from

Derived from [`docs/reverse_engineer/weapons_combat_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/weapons_combat_code_map.md) and the ecs-01 component schemas. Faithful ports, read first-hand in the code map:

| Reimpl | Exe |
| --- | --- |
| `WeaponSystem::update` — layer-4 gameplay-system tick order | `FUN_0051cff0` |
| `homing::homing_lock_system` — lock FSM (states 1/2/3) | `FUN_0052dce0` |
| `homing::launch_missile` | `FUN_0052d120` |
| `homing::homing_flight_system` — guided-flight integration | `FUN_0052e1f0` |
| `projectile::projectile_system` | Xbox `Update::Gravity` → `Movement` → `Raycast` |

Weapon stats live in the resident `worldentity` templates ("Carbine" `0x80007212` and its ammo "Carbine Bullet" `0x8000AF92`, …), not in Lua and not in the `wpn_*` blocks. `stats::WeaponTemplates::read` reads every `WeaponProjectileBase`, `WeaponScatter`, `WeaponBarrel`, `Equipment`, `ProjectilePhysics`, `ControllerVelocity` and `DamageKey` record by template key and schema field name; `stats::round_interval` is the exe's per-round interval from `RateOfFire`.

Event identities (`HomingLockStart/Update/Clear`, `HomingLaunched`, `WeaponEvent`, `DamageMsg 0xC6507EE1`, `DestroyMsg 0x1ED7AD78`) are the verified hashes; a test asserts each equals `mercs2_formats::hash::pandemic_hash_m2(name)`.

**The damage/explosion solver — recovered (sibling-engine), constants confirm-live:** the exe's own `ApplyDamage*` / `PhysicsCreateExplosion` math is SecuROM-thunked/unread, but the *algorithm* is recovered first-hand from the fully-decompiled sibling WildStar solver (24 fns, 0 bad instr) and structurally confirmed for Mercs2 by the Jul-08 Xenon prototype's profiler scopes (`ApplyDamageToPrimaryHealth`/`ApplyDamageToNodeHealth`/`ApplyExplosionToBodies`/…). `damage` implements the `health -= amount × damageScale` core, the two-tier hull/`NodeHealth` split, the linear box-nearest-point falloff, and the deferred + distance-staggered blast apply; its outputs (`DamageMsg`/`DestroyMsg`) are the exe's known outputs. Only the *numeric constants* (`1/30` stagger, `1.5 s`, force floor `200`) remain WildStar's — each marked `// CONFIRM-LIVE:` (the Mercs2 numeric bodies are VMX128/BSim-blocked). See `DEFERRED.md`.

## Usage

Library crate. Equip a weapon, drive the system, drain the frame's impact FX records:

```rust
use glam::Vec3;
use hecs::World;
use mercs2_combat::{RuntimeWeapon, WeaponStats, WeaponSystem};
use mercs2_core::event::EventBus;
use mercs2_core::{Health, Transform};

let mut world = World::new();
let mut bus = EventBus::new();

let shooter = world.spawn(());
let _target = world.spawn((
    Transform::from_translation(Vec3::new(5.0, 0.0, 40.0)),
    Health::new(100.0),
));

// A lock-on launcher; WeaponStats::default() gives the recovered exe schema defaults.
let mut w = RuntimeWeapon::new(shooter, WeaponStats::rocket_launcher());
w.aim_dir = Vec3::new(5.0, 0.0, 40.0).normalize();
w.trigger_down = true;
world.spawn((w,));

let mut sys = WeaponSystem::default();
for _ in 0..600 {
    // `physics` is the PhysicsQuery seam; None ⇒ hitscans miss, projectiles fly to lifetime,
    // explosions still damage by ECS overlap.
    sys.tick(&mut world, 1.0 / 60.0, &mut bus, None);
    for impact in sys.take_impacts() {
        // feed the decal / particle consumers (impact.kind, impact.point, impact.normal)
        let _ = impact;
    }
}
```

Reading the weapon templates of a parsed `worldentity`:

```rust
use mercs2_combat::stats::WeaponTemplates;

// `we` = the resident worldentity (`mercs2_formats::worldentity::WorldEntity::parse`).
let t = WeaponTemplates::read(&we)?;
let carbine = t.projectile_base[&0x8000_7212];
let bullet = t.projectile_physics[&carbine.ammo_template];
```

`WeaponSystem::update(world, dt, bus, physics)` is the stateless entry point for callers that do not consume the impact channel.

## Modules

| Module | Owns |
| --- | --- |
| `components` | The live ECS instances: `RuntimeWeapon`, `RuntimeProjectile`, `RuntimeHomingWeapon`, `RuntimeExplosion`, `HomingState`, `RuntimeInventory`. (`Health` is `mercs2_core::Health`.) |
| `stats` | The weapon and ammo template records (`WeaponTemplates`, `WeaponProjectileBase`, `WeaponScatter`, `WeaponBarrel`, `EquipmentRecord`, `ProjectilePhysics`, `ControllerVelocity`), `round_interval`, and the stat structs the firing / projectile / homing / damage passes read (`WeaponStats`, `ExplosiveStats`, `HomingStats`, `FireType`). |
| `firing` | Trigger → shot: rate-of-fire, magazine/reload, hitscan vs projectile spawn; defers homing launches. |
| `homing` | The lock-on FSM, missile launch, and guided-flight integration. |
| `projectile` | Projectile integration (gravity/movement/raycast) and the explosion aging pass. |
| `damage` | The confirm-live damage/explosion applier: `DamageKey`, `ExplosionSize`, `apply_hit`, `radius_falloff`, `detonate_explosion`. |
| `impact` | The `Impact`/`ImpactKind` output channel for decal + particle consumers. |
| `events` | The verified combat event name-hashes posted on the event bus. |
| `lua_surface` | Engine-side bodies for the `Weapon.*`, `Human.Inventory.*`, `Object.SetInfiniteAmmo` and `Airstrike.*` cfuncs. |

## Notes / gotchas

* **`damage` is the recovered sibling-engine algorithm, WildStar's numbers.** The falloff curve, mitigation, two-tier split, and stagger *shape* are recovered (and Mercs2-confirmed by the Xenon prototype's scope names); the *constants* marked `// CONFIRM-LIVE:` are WildStar's, awaiting a Mercs2 live capture. The taxonomy and emitted messages are Mercs2-exact.
* Passing `physics: None` is legal and degrades predictably (hitscans miss; projectiles fly to lifetime; explosions still damage by ECS overlap) — it is how the crate ran before the physics system landed.
* Explosion `Impact` normals are a fixed world-up (`+Y`, canonical game space) FX convention, not a measured surface; degenerate `RayHit` normals fall back to the negated travel direction.
* The Lua *bindings* live in `mercs2_script`; this crate only supplies the bodies they call, because a leaf sim crate may not depend on the script host.
* `Health` is `mercs2_core::Health`, the shared `RuntimeHealth {cur,max}` analog damage and destruction both read; this crate defines no health type of its own.
* Equip/weapon-visibility, skill-weighted scatter sampling, and the full airstrike flight path are explicitly out of scope (`DEFERRED.md`, all non-blockers).
