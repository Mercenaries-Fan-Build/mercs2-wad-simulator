# mercs2_combat

Weapons and combat for the Mercenaries 2 reimplementation: `wpn_*` gun stats, the projectile lifecycle, the homing/lock-on FSM, and a damage/explosion applier.

## What it is

A leaf simulation crate holding the whole per-frame combat pipeline as ECS components plus systems over a `hecs::World`:

* `WeaponSystem` — the per-frame driver. One `tick` runs the rounds in flight first (`FUN_005329E0` at the head of `FUN_0051CFF0`), then **homing lock FSM → firing**.
* Firing: fire-rate cooldown, `iClipSize` magazine / reload gating, `iBulletsPerShot`, the hitscan stand-in; a projectile round from a stand-in `WeaponStats` is an error (no template, and the fire path does not call the round spawn yet).
* The fire path of a human-held gun (`firing`, G3): the fire tick `FUN_0051A740` (`fire_tick`), `FUN_0051EEE0` (`fire`), the round loop `FUN_0051E550` (`fire_rounds`, which hands the round spawn its AmmoTemplate, shot frame and `RoundParams`), the muzzle `FUN_0051A4A0` (`muzzle_frame`) and TriggerRelease `FUN_0051DFA0` (`trigger_release`), over the weapon's `RuntimeWeapon` / `RuntimeWeaponProjectile` and the owner's inventory and RTHuman records (`FireRecords`). What it reads or posts outside the crate is the `FireHost` trait. `WeaponSystem::tick` runs the fire ticks first (`fire_pass`, the head `FUN_0051CF40` at `0x0051D009`, over the caller's `FirePass`), their rounds spawned through `round_spawn::spawn_round` on the round pass's host, then the round pass. The mapper's calls are here too: TriggerPress `0x00694080` (`trigger_press`), CanFire `0x0051E190` (`can_fire`), the aim target `0x0051FE70` (`set_aim_target`; G31), CanReload `0x0051F520` (`can_reload`) and the dry-fire test `0x0051DD00` (`dry_fire_test`). Hand-offs to unported code are answered as `FireUnported` (the tick ends; the caller reports): a weapon not human-held, one whose owner has no RTHuman or PhysicsActor answering 1, and a weapon with no player (the AI's aim `FUN_004E0BD0`). The branches no captured gun runs (laser, flare, linked weapons' aim copy, barrel cycle, the muzzle from the record or GetTransform, muzzle effects, magazine hide, thrown and trigger weapons) are errors by name.
* The round spawn `FUN_00531850` (`round_spawn::spawn_round`, G22). It covers:
  * the round pool `0x00ED9718`: take `0x006BC2B0`, add `FUN_00531620`;
  * the caps, the parameter flags, and the register `FUN_00531BE0`, whose insert `FUN_00532DE0` reports a new row with the RuntimeProjectile id 236 (`RoundHost::row_added`; the tracer's insert reports RuntimeFakeProjectile's id −1, which is dropped);
  * the own-else-template component read `FUN_00649C00` (`resolve`). A round owns no ProjectilePhysics, HibernationControl or FlightNoise row; each read reaches its AmmoTemplate's.

  Everything outside the crate (template rows, the spawn worker, the SceneObject) is the `RoundHost` trait, which the engine does not implement yet.
* The round record init `FUN_00531CC0` (`round_spawn::init_round`, G23): the shooter, weapon and association, the hero bit, the spawn parity `0x00CFC0F7`, the links `+0x8C`–`+0x98`, the model test's `0x800` / `0x400`, the speed (ControllerVelocity × HumanBoost), the physical projectile's launch velocity, the aim converge, the overshoot pre-advance, the `RuntimeFlightNoise` and `RuntimeOwnerGuid` rows, and the below-water kill. A tracer round gets its RuntimeFakeProjectile row (`FUN_00532DE0` at `0x0053232E`, `round_spawn::FakeProjectileRow`: the aim distance and the look-at matrix's elements 1..15, held by the host through `SceneHost::fake_row` / `set_fake_row`), then flag 8; its place gives the row's frame A the aimed frame and the SceneObject its own pose (`0x0052FDE2`), and the record write `FUN_0052FFF0` (`round_spawn::record_write`, `0x00530005`) gives frame B the aimed frame and the record the SceneObject's pose. Retail's three null dereferences are errors by name (`0x00531FF7`, `0x005320C6`, `0x005325F0`). The model test `FUN_0052F390`, the bodies, Players, RuntimeWeapon and Association rows and the random vector are `RoundHost` methods; the place `FUN_0052FDD0` is the crate's `round_spawn::place_flight` (below).
* The round pool's frame tick `FUN_005316B0` (`RoundPool::tick`: ageing, the model instances parked or dropped, the eviction of one long-idle round above 50, never entry 0) and the round destroy `0x00532910` → `0x004723C0` (`round_spawn::destroy_round`, with the pool return `FUN_00531570` → `0x0247A0C0`, `RoundPool::release`): a returned round keeps its record and loses its RuntimeFlightNoise and, through the world-leave sweep, its RuntimeOwnerGuid row; any other round is deleted. The counters' decrements store 0 below 0. Gated by G24. A deleted round's guid goes on the engine's delete queue `0x016E9778`, whose consumer `FUN_004F2BB0` (once a frame, `0x004C9B7D`, after the schedule's `FUN_0051CFF0` at `0x004C9A1D`) hands each record to `FUN_004F2A90` (`round_spawn::delete_record`, G27): the check `FUN_004F2980`, the id bitset row, the delete listeners, the world-leave sweep `FUN_004F6AB0` (the round's RuntimeOwnerGuid goes when it reports id 217, and the emptied entity with it; `RoundSpawn::deleted` holds the entity until then), `FUN_006748C0` (whose second sweep reports ids 236..250: on 236 the round's RuntimeProjectile row and table entry go, which is how a pooled round the tick evicts leaves) and the freed queue `FUN_004F2C70`. The queue is the engine's, `mercs2_core::delete_queue::DeleteQueue` (the producer `FUN_004F30D0` with its silent `0x4000` drop, the drain `0x02461AF0`: one record a call, the walk from the first record, the compaction `0x006C74B0` when a tag empties) and the consumer as `round_spawn::consume`, which takes every record queued, those queued during the loop included (G29, run from the bytes). The engine holds the queue and lends it to its host (`RoundHost::delete_queue`); `mercs2_engine` runs `consume` after the weapon tick. The consumer's second queue `FUN_004F2D10` is not ported. The model instances, the world-leave `FUN_004F6AB0`, the deferred delete queue `FUN_004F30D0` and the row-bit clear `FUN_006656D0` are `RoundHost` methods; the schedule's destroy calls `destroy_round` with the pass's host (`projectile_pass` takes a `&mut dyn RoundHost`, `WeaponSystem::tick` a `RoundPass`); the tick is not called yet. Every `RoundHost` method returns `Result`, so a host that does not hold a container answers a named error. The hit check reads the round's DamageKey and ProjectilePhysics rows through `resolve` (own row, else its SceneObject template's). The kill handler `FUN_005234F0` (pass E of `FUN_0051CFF0`) is `round_spawn::kill` (G28, run from the bytes): it marks a round dying (`0x200`) and calls `destroy_round` at `0x00524847`; its other stretches (health, light/flare instance, SpawnOnDeath, OnDeath, KilledByPlayer, the human and other tails) are `KillHost` methods; the engine's host answers each with a named error. G10's walk runs delete rounds through the destroy from the bytes during the schedule's walk: the container's backward-shift remove holds on PC, so a cluster entry moved to or before the walk's slot waits a frame and one moved across the wrap behind it is reached twice.
* Homing: the lock-on FSM over `WeaponStatsStandIn` (acquire / hold / lose, a form of the code map's `FUN_0052DCE0`); a launch from it is an error (`homing::launch_missile`). The exe's lock-on pass `FUN_0052E730` is `homing::lock_pass`, over `RuntimeHomingWeapon` rows and the missiles in flight, which look for their targets again (`homing::seek_targets`); its weapon state machine `FUN_0052DCE0` is the host's `LockHost::lock_machine`. `homing::launch_row` (`FUN_0052D120`) is the row of a missile just fired, and `homing::step_missile` (`FUN_0052CBB0`) turns the round's own frame toward its aim point. `lock_pass` and `launch_row` are not called by `WeaponSystem`.
* Rounds in flight: the RuntimeProjectile record (`0xA0`), the container `0x017BED48` (`ProjectileTable`), the schedule `FUN_005329E0`, the step `FUN_005310C0` with the integrator `FUN_0052F450`, the bounds test `FUN_00530340`, and the frame's world-ray requests (`RayJobs`). The hit check `FUN_00530FA0` and the head of its resolve `FUN_005305E0` (the slot read, the water branch `0x00530762`–`0x005309ED`, the miss) are ported (G19, G20), and so is a water hit's continuation `0x00530BC5`–`0x00530F8C` (`water_hit`: the round's `DamageKeyComponent` and `ProjectilePhysics`, the matrix cells, the dropoff, the 0x5C `HitMessage` of `FUN_00526860` queued on `FlightState::hits` as the post `0x00532D60` does, the stop cell; G21). A body hit and the hit consumer `FUN_00525CE0` (`hit_pass`, pass C of `FUN_0051CFF0`) are errors by name. The step and the hit check take the round's pose from its SceneObject through the pose fetch `FUN_0052FE70` (`pose_fetch`, run from the bytes in G15 and G20; the record init's pre-advance uses it too). The check's render-transform write `FUN_0052FCA0` (`projectile::render`; its slot `0x028F6000`, plain x86) is ported (G25): the record's two poses `FUN_005300E0` (`record_poses`), then with flag `0x2000` the place `FUN_0052FDD0` (`round_spawn::place_flight`: the SceneObject row's raw write `FUN_0052FCF0` with the rotation as i16s, the RuntimeSceneObject frame and its instance countdown, the linked objects `FUN_00530200`), else SetTransform `FUN_006658B0`. G26 runs steps and checks in sequence from the bytes and shows each step starting where the check before it left the SceneObject. For a tracer round the pose fetch reads the RuntimeFakeProjectile row's frame A (`0x0052FE8E`, G23, G15) and the record's two poses its frame B (`0x005300F8`, G25); its step moves the second pose straight by the distance flown and `FUN_0052FFF0` (`0x005312C4`) gives frame B the integrated pose and the record the moved one (G15); on a miss the check's tracer cut (`0x0053107F`) removes the row and clears flag 8 once `+0x64` reaches the row's range (G20). G26's tracer runs fly a tracer round end to end from the bytes (step, render with the real body `0x028F6000`, cut) and on without the tracer after the cut. The byte the check returns is the resolve's stop byte, written into the check's own argument slot (G20 and G26 assert it). Everything outside the crate is `round_spawn::SceneHost` (the SceneObject frame `FUN_00434F80`, SetTransform, the row writes, the RuntimeFakeProjectile row), a supertrait of `RoundHost`; in the game pass each of its methods is an error by name until the engine implements `RoundHost`.
* `MaterialParams` (`WeaponSystem::material`): every `materialparam` asset loaded through the exe's `FUN_00631C90` dispatch. Type 1 is the ModifierKey matrix; types 2–6 are held as shipped, with no reader, because their loaders are not ported.
* Damage: radius falloff, the `DamageKey` taxonomy, and `DamageMsg` / `DestroyMsg` posts into the destruction state machine.
* Impacts: an output channel of resolved-hit records (bullet hole / blood splatter / explosion mark) for the decal and particle consumers to spawn FX from.
* `wpn_*` stat loading and the engine-side bodies for the `Weapon` / inventory Lua cfuncs.

Hit tests go through `mercs2_core::PhysicsQuery`; events go on the `mercs2_core` event bus. It depends only on `mercs2_core` + `mercs2_formats` — no leaf→leaf edge.

## Where it comes from

Derived from [`docs/reverse_engineer/weapons_combat_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/weapons_combat_code_map.md) and the ecs-01 component schemas. Faithful ports, read first-hand in the code map:

| Reimpl | Exe |
| --- | --- |
| `WeaponSystem::tick` — layer-4 gameplay-system tick order | `FUN_0051cff0` |
| `homing::homing_lock_system` — lock FSM (states 1/2/3) | `FUN_0052dce0` |
| `homing::lock_pass` / `homing::launch_row` / `homing::step_missile` | `FUN_0052E730` / `FUN_0052D120` / `FUN_0052CBB0` |
| `projectile::schedule` (G10) / `projectile::step` (G15) / `projectile::integrate` (G9) / `projectile::bounds` (G14) | `FUN_005329E0` / `FUN_005310C0` / `FUN_0052F450` / `FUN_00530340` |
| `projectile::ProjectileTable` (G13) | container `0x017BED48`, probe `FUN_0064A090`, insert `FUN_0064A600`; remove and grow from the PS3 twins |

Weapon stats live in the resident `worldentity` templates ("Carbine" `0x80007212` and its ammo "Carbine Bullet" `0x8000AF92`, …), not in Lua and not in the `wpn_*` blocks. `stats::WeaponTemplates::read` reads every `WeaponProjectileBase`, `WeaponScatter`, `WeaponBarrel`, `Equipment`, `ProjectilePhysics`, `ControllerVelocity` and `DamageKey` record by template key and schema field name; `stats::round_interval` is the exe's per-round interval from `RateOfFire`.

Event identities (`HomingLockStart/Update/Clear`, `HomingLaunched`, `WeaponEvent`, `DamageMsg 0xC6507EE1`, `DestroyMsg 0x1ED7AD78`) are the verified hashes; a test asserts each equals `mercs2_formats::hash::pandemic_hash_m2(name)`.

**The damage/explosion solver — recovered (sibling-engine), constants confirm-live:** the exe's own `ApplyDamage*` / `PhysicsCreateExplosion` math is SecuROM-thunked/unread, but the *algorithm* is recovered first-hand from the fully-decompiled sibling WildStar solver (24 fns, 0 bad instr) and structurally confirmed for Mercs2 by the Jul-08 Xenon prototype's profiler scopes (`ApplyDamageToPrimaryHealth`/`ApplyDamageToNodeHealth`/`ApplyExplosionToBodies`/…). `damage` implements the `health -= amount × damageScale` core, the two-tier hull/`NodeHealth` split, the linear box-nearest-point falloff, and the deferred + distance-staggered blast apply; its outputs (`DamageMsg`/`DestroyMsg`) are the exe's known outputs. Only the *numeric constants* (`1/30` stagger, `1.5 s`, force floor `200`) remain WildStar's — each marked `// CONFIRM-LIVE:` (the Mercs2 numeric bodies are VMX128/BSim-blocked). See `DEFERRED.md`.

## Usage

Library crate. Equip a weapon, drive the system, drain the frame's impact FX records:

```rust
use glam::Vec3;
use hecs::World;
use mercs2_combat::{GameplayFrame, RuntimeWeapon, WeaponStats, WeaponSystem};
use mercs2_core::event::EventBus;
use mercs2_core::hibernation::MAX_VIEWERS;

let mut world = World::new();
let mut bus = EventBus::new();

let shooter = world.spawn(());
// WeaponStats::default() gives the recovered exe schema defaults (a hitscan stand-in).
let mut w = RuntimeWeapon::new(shooter, WeaponStats::default());
w.aim_dir = Vec3::Z;
w.trigger_down = true;
world.spawn((w,));

// What the tick reads from the rest of the game: the Havok world's gravity, the hibernation viewers,
// the RuntimePhysicalLink relation, the PhysicsActor rows the rays' ignore lists keep attached objects by,
// and the waterline the rounds' water test reads.
let links = mercs2_core::RuntimePhysicalLinks::new();
let frame = GameplayFrame { gravity: [0.0, -9.0, 0.0], viewers: [None; MAX_VIEWERS], links: &links, actors: &mercs2_combat::NoPhysicsActorRows };
let water = mercs2_water::WaterWorld::new();
let mut sys = WeaponSystem::default();
for _ in 0..600 {
    // `physics` is the PhysicsQuery seam of the hitscan stand-in and the explosion pass.
    sys.tick(&mut world, 1.0 / 60.0, &mut bus, None, &frame, &water.waterline())?;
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

## Modules

| Module | Owns |
| --- | --- |
| `components` | The live ECS instances: `RuntimeWeapon`, `RuntimeProjectile` (the exe's `0xA0` record and its `PF_*` flags), `RuntimeOwnerGuid`, `RuntimeHomingProjectile`, `RuntimeExplosion`, `HomingState`, `RuntimeInventory`. (`Health` is `mercs2_core::Health`.) |
| `stats` | The weapon and ammo template records (`WeaponTemplates`, `WeaponProjectileBase`, `WeaponScatter`, `WeaponBarrel`, `EquipmentRecord`, `ProjectilePhysics`, `ControllerVelocity`), `round_interval`, and the stat structs the firing / projectile / homing / damage passes read (`WeaponStats`, `ExplosiveStats`, `HomingStats`, `FireType`). |
| `firing` | Trigger → shot: rate-of-fire, magazine/reload, the hitscan stand-in; defers homing launches. |
| `homing` | The lock-on FSM, the guided launch (an error), the missile's step and aim point, the launcher's aim, and the exe's lock-on pass records. |
| `projectile` | Rounds in flight (record container, schedule, step, integrator, bounds, the frame's ray requests, `GameplayFrame`) and the explosion aging pass. |
| `damage` | The confirm-live damage/explosion applier: `DamageKey`, `ExplosionSize`, `apply_hit`, `radius_falloff`, `detonate_explosion`. |
| `impact` | The `Impact`/`ImpactKind` output channel for decal + particle consumers. |
| `events` | The verified combat event name-hashes posted on the event bus. |
| `lua_surface` | Engine-side bodies for the `Weapon.*` and `Object.SetInfiniteAmmo` cfuncs (`Airstrike.*` ordnance has no body: the binding records the request). |

## Notes / gotchas

* **`damage` is the recovered sibling-engine algorithm, WildStar's numbers.** The falloff curve, mitigation, two-tier split, and stagger *shape* are recovered (and Mercs2-confirmed by the Xenon prototype's scope names); the *constants* marked `// CONFIRM-LIVE:` are WildStar's, awaiting a Mercs2 live capture. The taxonomy and emitted messages are Mercs2-exact.
* Passing `physics: None` is legal: hitscans miss and explosions still damage by ECS overlap. Rounds in flight do not use `PhysicsQuery`; their rays are requests for the world ray.
* Explosion `Impact` normals are a fixed world-up (`+Y`, canonical game space) FX convention, not a measured surface; degenerate `RayHit` normals fall back to the negated travel direction.
* The Lua *bindings* live in `mercs2_script`; this crate only supplies the bodies they call, because a leaf sim crate may not depend on the script host.
* `Health` is `mercs2_core::Health`, the shared `RuntimeHealth {cur,max}` analog damage and destruction both read; this crate defines no health type of its own.
* Equip/weapon-visibility, skill-weighted scatter sampling, and the full airstrike flight path are explicitly out of scope (`DEFERRED.md`, all non-blockers).
