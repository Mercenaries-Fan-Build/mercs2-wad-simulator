//! `mercs2_combat` — Weapons/combat: `wpn_*` gun stats, the projectile lifecycle, the homing/lock-on
//! FSM, and a damage/explosion applier.
//!
//! **Code map** [`docs/reverse_engineer/weapons_combat_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/weapons_combat_code_map.md). Owned Lua namespaces:
//! `Weapon`, `Airstrike` (+ `Human.Inventory`/`Object` ammo cfuncs). Hard edges: hit-tests consume
//! `mercs2_core::PhysicsQuery`; firing/damage post on the `mercs2_core` event bus (Keystone
//! B). Depends only on `mercs2_core` + `mercs2_formats` — no leaf→leaf edge (carve rule §4).
//!
//! # What is decoded-faithful vs. confirm-live (the exe is the oracle)
//! - **Faithful ports** (read first-hand in the code map): the weapon-system tick order
//!   (`FUN_0051cff0`, [`WeaponSystem::tick`]); the **homing/lock-on FSM** — lock `FUN_0052dce0`
//!   ([`homing::homing_lock_system`]); the rounds in flight — schedule `FUN_005329E0`, step
//!   `FUN_005310C0`, integrator `FUN_0052F450` ([`projectile::projectile_pass`]); the firing pipeline
//!   (`RateOfFire`/`iClipSize`/reload,
//!   [`firing::weapon_firing_system`]); the weapon and ammo template records
//!   ([`stats::WeaponTemplates`]); the `Weapon`/`Airstrike` Lua-cfunc bodies ([`lua_surface`]).
//! - **Recovered sibling-engine solver** ([`damage`]): the exe's own
//!   `ApplyDamage*`/`UpdateExplosions`/`PhysicsCreateExplosion` math is SecuROM-thunked/unread, but the
//!   **algorithm** is recovered first-hand from the fully-decompiled sibling WildStar solver (24 fns, 0
//!   bad instr) and **structurally confirmed for Mercs2** by the Jul-08 Xenon prototype's profiler
//!   scopes (`ApplyDamageToPrimaryHealth`/`ApplyDamageToNodeHealth`/`ApplyExplosionToBodies`/…). Here:
//!   the `health -= amount * damageScale` core, the two-tier hull/[`NodeHealth`] split, the linear
//!   box-nearest-point falloff, and the deferred + distance-staggered blast apply. Only the *numeric
//!   constants* (`1/30` stagger, `1.5 s`, force floor `200`) remain WildStar's and are marked
//!   `// CONFIRM-LIVE:` (the Mercs2 numeric bodies are VMX128/BSim-blocked). Its **outputs**
//!   (`DamageMsg`/`DestroyMsg` into the destruction FSM) are the exe's known outputs.
//! - **Weapon templates** (`stats`): every weapon's and ammo's authored records come from the resident
//!   `worldentity` templates by schema field name ([`stats::WeaponTemplates::read`]).
//!
//! # Module map
//! - [`components`] — the live ECS instances ([`WeaponStatsStandIn`], [`RuntimeProjectile`],
//!   [`RuntimeHomingWeapon`], [`RuntimeExplosion`], [`HomingState`], [`RuntimeInventory`]).
//! - [`stats`] — the weapon and ammo template records ([`WeaponTemplates`]) and the stat structs the
//!   firing / projectile / homing / damage passes read ([`WeaponStats`], [`ExplosiveStats`],
//!   [`HomingStats`], [`FireType`]).
//! - [`firing`] — trigger → shot: rate-of-fire, magazine/reload, hitscan-vs-projectile dispatch.
//! - [`homing`] — the lock-on FSM, missile launch, and guided-flight integration.
//! - [`projectile`] — rounds in flight (schedule, step, integrator, bounds, the round container, the
//!   frame's ray requests) + the explosion pass.
//! - [`damage`] — the confirm-live damage/explosion applier ([`DamageKey`], [`ExplosionSize`]).
//! - [`impact`] — the [`Impact`]/[`ImpactKind`] output channel feeding the decal + particle consumers.
//! - [`events`] — the verified combat event name-hashes posted on the bus.
//! - [`lua_surface`] — engine-side bodies for the `Weapon.*` / `Human.Inventory.*` /
//!   `Object.SetInfiniteAmmo` / `Airstrike.*` cfuncs (the bindings themselves live in `mercs2_script`).
//!
//! # Entry point
//! [`WeaponSystem`] is the whole crate's driver: construct it, call [`WeaponSystem::tick`] once per
//! fixed step, then [`WeaponSystem::take_impacts`] to hand the frame's hit-FX records to the decal /
//! particle consumers. [`WeaponSystem::update`] is the stateless variant that discards them.

use hecs::World;

use mercs2_core::event::EventBus;
use mercs2_core::PhysicsQuery;

pub mod components;
pub mod damage;
pub mod events;
pub mod firing;
pub mod homing;
pub mod human_hit;
pub mod impact;
pub mod inventory;
pub mod lua_surface;
pub mod projectile;
pub mod reload;
pub mod switch;
pub mod round_spawn;
pub mod stats;

pub use components::{
    CarriedBy, CheatInfiniteAmmo, DamageKeyComponent, Equipment, EquipmentType, HomingState, InventoryFlags,
    RuntimeExplosion, RuntimeFlightNoise, RuntimeHomingWeapon, RuntimeInventory, RuntimeOwnerGuid, RuntimeProjectile,
    WeaponStatsStandIn, WeaponVisibility,
};
pub use projectile::{GameplayFrame, NoPhysicsActorRows, PhysicsActorRows};
pub use damage::{
    Bounds, DamageKey, DamageScale, ExplosionSize, Invulnerable, MaterialParams, ModifierMatrix, NodeHealth,
    PendingBlastVictim, UnportedTable,
};
pub use impact::{Impact, ImpactKind, ImpactTarget};
pub use stats::{
    ControllerVelocity, EquipmentRecord, ExplosiveStats, FireType, HomingStats, ProjectilePhysics, WeaponBarrel,
    WeaponProjectileBase, WeaponScatter, WeaponStats, WeaponTemplates,
};

/// What the round pass `FUN_005329E0` reads from the rest of the game in [`WeaponSystem::tick`]: the frame (the
/// Havok gravity, the hibernation viewers, the RuntimePhysicalLink relation), the waterline its water test reads,
/// and the [`round_spawn::RoundHost`] for everything else outside this crate.
pub struct RoundPass<'a> {
    pub frame: &'a projectile::GameplayFrame<'a>,
    pub water: &'a mercs2_water::Waterline<'a>,
    pub host: &'a mut dyn round_spawn::RoundHost,
}

/// The weapon-system per-frame driver — the reimpl of `FUN_0051cff0` (code map §2), an entry in the
/// layer-4 fixed-order gameplay-system list beside the vehicle pump and population update. Sequences
/// the combat passes in the exe's order: **homing lock FSM → firing → guided flight → projectiles →
/// explosions**. Runs at the fixed sim rate; gate it on world-present/not-paused at the call site (the
/// exe's `PTR_DAT_01175cdc[0x62]` gate, §1) — a paused world simply doesn't call this.
///
/// The system state across frames: the **impact-output buffer** — the [`Impact`] records produced by
/// resolved hits this frame, drained by the game layer to feed the decal/particle consumers — and the
/// projectile pass's [`projectile::FlightState`] (the RuntimeProjectile container, the frame parity, the
/// frame's ray requests). Construct with [`WeaponSystem::default`], call [`WeaponSystem::tick`] once per
/// fixed step, then [`WeaponSystem::take_impacts`] to hand the frame's impacts to the consumers.
#[derive(Default)]
pub struct WeaponSystem {
    /// Impacts accumulated since the last drain (drain-then-clear, like the event bus's post-then-drain
    /// cadence). Filled by [`WeaponSystem::tick`]; emptied by [`WeaponSystem::take_impacts`].
    impacts: Vec<impact::Impact>,
    /// The projectile pass's state.
    pub flight: projectile::FlightState,
    /// The `materialparam` tables, the ModifierKey matrix among them; empty until the level's assets load.
    pub material: damage::MaterialParams,
}

impl WeaponSystem {
    /// Advance the whole weapon system one fixed step `dt`, **accumulating** the [`Impact`] records for
    /// every resolved hit (hitscan strikes, projectile direct hits, explosion detonations) into
    /// `self.impacts`. Drain them with [`WeaponSystem::take_impacts`] after the tick. `physics` is the
    /// [`PhysicsQuery`] seam for the hitscan stand-in and the explosion pass; `frame` is what the round
    /// pass reads from the rest of the game, the waterline its water test reads and its host ([`RoundPass`]).
    ///
    /// The fire ticks of `fire` ([`firing::fire_pass`], the head `FUN_0051CF40` at `0x0051D009`) run first, their rounds
    /// spawned through `rounds`' host ([`round_spawn::spawn_round`] with [`round_spawn::init_round`]); the weapons
    /// ticked are returned for the caller's report.
    pub fn tick(
        &mut self,
        world: &mut World,
        dt: f32,
        bus: &mut EventBus,
        physics: Option<&dyn PhysicsQuery>,
        rounds: RoundPass<'_>,
        mut fire: firing::FirePass<'_>,
    ) -> Result<Vec<firing::FireTicked>, String> {
        let mut ticked = Vec::new();
        {
            let (flight, host, links, water) = (&mut self.flight, &mut *rounds.host, rounds.frame.links, rounds.water);
            // A new round is asked of its spawn worker and its key answered now; its rows wait for [`Self::finish_rounds`]
            // (the worker runs after the step's tick). A pooled round taken back is relaunched here, its rows kept.
            let mut spawn = |w: &mut World, template: u32, xf: &components::WeaponFrame, p: &mut round_spawn::RoundParams| {
                let begun = round_spawn::begin_round(&mut *flight, &mut *host, template, xf, p)?;
                if begun.key == 0 {
                    return Ok(0);
                }
                if begun.reused {
                    return round_spawn::finish_round(w, &mut *flight, &mut *host, begun, xf, p, |w, s, h, k, p| {
                        round_spawn::init_round(w, s, h, links, &mut |pos, f| water.query_480440(pos, f), k, p)
                    });
                }
                flight.pending.push(round_spawn::PendingRound { key: begun.key, xf: *xf, params: *p });
                Ok(begun.key)
            };
            firing::fire_pass(world, dt, &mut fire, &mut spawn, &mut ticked)?;
        }
        // FUN_005329E0 runs at the head of FUN_0051CFF0 (0x0051D037), after the head's fire ticks (0x0051D009).
        projectile::projectile_pass(world, dt, rounds.frame, rounds.water, &self.material.matrix, &mut self.flight, rounds.host)?;
        Self::run(world, dt, bus, physics, &mut self.impacts)?;
        Ok(ticked)
    }

    /// Pass C of `FUN_0051CFF0` (`0x0051D144`, after the homing driver `0x0051D055` and `FUN_0052C730` `0x0051D064`): the hit
    /// ring's records for the damage consumer (`records`) through [`projectile::hit_pass`], the damage it makes handed to `post`. The caller runs it after
    /// [`Self::tick`], then the damage queue's bit 3 (`0x0051D1FF`, [`damage::damage_pass`]) and pass E
    /// ([`Self::kill_pass`]).
    pub fn hit_pass(
        &mut self,
        world: &mut World,
        records: Vec<projectile::HitMessage>,
        host: &mut dyn projectile::HitHost,
        post: &mut dyn FnMut(damage::DamageMessage),
    ) -> Result<(), String> {
        let f = &mut self.flight;
        projectile::hit_pass(world, &f.table, records, &self.material.matrix, host, &mut self.impacts, post)
    }

    /// Pass E (`0x0051D204`–`0x0051D240`): every record of the kill queue through the kill handler
    /// ([`round_spawn::kill`]), until none is left.
    pub fn kill_pass(&mut self, world: &mut World, host: &mut impl round_spawn::KillHost) -> Result<(), String> {
        let f = &mut self.flight;
        while !f.kills.is_empty() {
            for record in std::mem::take(&mut f.kills) {
                round_spawn::kill(world, &mut f.table, &mut f.spawn, host, &record)?;
            }
        }
        Ok(())
    }

    /// The rows of the rounds [`Self::tick`]'s fire pass asked for, once the caller has run their spawn workers: each is
    /// registered and initialised as [`round_spawn::spawn_round`] would have made it ([`round_spawn::finish_pending_rounds`]).
    /// Answers the keys finished. `rounds` is the frame's [`RoundPass`], as [`Self::tick`] took it.
    pub fn finish_rounds(&mut self, world: &mut World, rounds: RoundPass<'_>) -> Result<Vec<u32>, String> {
        let (links, water) = (rounds.frame.links, rounds.water);
        round_spawn::finish_pending_rounds(world, &mut self.flight, &mut *rounds.host, |w, s, h, k, p| {
            round_spawn::init_round(w, s, h, links, &mut |pos, f| water.query_480440(pos, f), k, p)
        })
    }

    /// Drain and return this frame's accumulated impacts (drain-then-clear); the buffer is left empty
    /// for the next tick.
    pub fn take_impacts(&mut self) -> Vec<impact::Impact> {
        std::mem::take(&mut self.impacts)
    }

    /// Borrow the currently-accumulated impacts without draining (telemetry/inspection).
    pub fn impacts(&self) -> &[impact::Impact] {
        &self.impacts
    }

    /// The passes after the round pass: lock FSM, firing, guided flight, explosions; appends every
    /// resolved hit's [`Impact`] to `impacts`.
    fn run(
        world: &mut World,
        dt: f32,
        bus: &mut EventBus,
        physics: Option<&dyn PhysicsQuery>,
        impacts: &mut Vec<impact::Impact>,
    ) -> Result<(), String> {
        // §4 homing sub-update (lock FSM) runs first (exe: FUN_0052e730 before the pooled passes).
        homing::homing_lock_system(world, dt, bus);
        // Pooled WeaponStatsStandIn leaf: trigger → shot / reload / rate-of-fire (a homing launch is an error).
        firing::weapon_firing_system_impacts(world, dt, bus, physics, impacts)?;
        // Guided-missile flight (the code map's reading of FUN_0052e1f0, a stand-in) — detonations spawn
        // RuntimeExplosions whose impacts are emitted by the explosion pass below.
        homing::homing_flight_system(world, dt, bus, physics);
        // Live blasts apply their radial damage, emit an explosion impact, and age out.
        projectile::explosion_system_impacts(world, dt, bus, physics, impacts);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;
    use mercs2_core::physics_query::{ClosestPoint, RayHit};
    use mercs2_core::{Health, Transform};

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

    /// A fire host no test here asks: these worlds hold no RuntimeWeapon row.
    struct Unasked;

    impl firing::FireHost for Unasked {
        fn weapon_record(&self, w: u32) -> Result<Option<firing::WeaponRecord>, String> {
            Err(format!("0x{w:08X}: unasked"))
        }
        fn weapon_node(&mut self, w: u32, _h: u32) -> Result<Option<[f32; 16]>, String> {
            Err(format!("0x{w:08X}: unasked"))
        }
        fn owner_actor(&mut self, o: u32) -> Result<bool, String> {
            Err(format!("0x{o:08X}: unasked"))
        }
        fn owner_node(&mut self, o: u32, _h: u32) -> Result<Option<[f32; 16]>, String> {
            Err(format!("0x{o:08X}: unasked"))
        }
        fn ordnance_guard(&self) -> u32 {
            panic!("unasked")
        }
        fn current_players(&self) -> Result<u32, String> {
            Err("unasked".to_string())
        }
        fn damage_key(&self, t: u32) -> Result<Option<u32>, String> {
            Err(format!("0x{t:08X}: unasked"))
        }
        fn post_weapon_event(&mut self, _r: [u32; 4]) -> Result<(), String> {
            Err("unasked".to_string())
        }
        fn post_owner(&mut self, _r: [u32; 3]) -> Result<(), String> {
            Err("unasked".to_string())
        }
        fn post_fire_stance(&mut self, _r: [u32; 4], _b: u8) -> Result<(), String> {
            Err("unasked".to_string())
        }
        fn post_aim_wait(&mut self, _r: [u32; 7]) -> Result<(), String> {
            Err("unasked".to_string())
        }
        fn post_camera(&mut self, _r: [u32; 9]) -> Result<(), String> {
            Err("unasked".to_string())
        }
        fn fire_animation(&mut self, _c: u32, _o: u32) -> Result<(), String> {
            Err("unasked".to_string())
        }
        fn homing_launched(&mut self, _o: u32, _w: u32, _r: u32) -> Result<(), String> {
            Err("unasked".to_string())
        }
        fn alternating_fire(&self, w: u32) -> Result<Option<[u32; 2]>, String> {
            Err(format!("0x{w:08X}: unasked"))
        }
        fn infinite_ammo(&self, o: u32) -> Result<bool, String> {
            Err(format!("0x{o:08X}: unasked"))
        }
        fn projectile_base(&self, w: u32) -> Result<Option<(u16, u16)>, String> {
            Err(format!("0x{w:08X}: unasked"))
        }
        fn weapon_effects(&self, w: u32) -> Result<Option<stats::WeaponEffects>, String> {
            Err(format!("0x{w:08X}: unasked"))
        }
        fn muzzle_flash(&mut self, flash: firing::MuzzleFlash) -> Result<(), String> {
            Err(format!("0x{:08X}: unasked", flash.weapon))
        }
        fn unported(&mut self, _u: firing::FireUnported, _weapon: u32) {}
    }

    /// [`WeaponSystem::tick`] with no watermap, no round in the table and no RuntimeWeapon row, so neither the round
    /// pass's host nor the fire host is asked.
    fn tick(sys: &mut WeaponSystem, world: &mut World, bus: &mut EventBus, phys: &dyn PhysicsQuery) -> Result<(), String> {
        let water = mercs2_water::WaterWorld::new();
        let (f, wl) = (frame(), water.waterline());
        let mut scenes = crate::projectile::tests::Scenes::default();
        let host = &mut crate::projectile::tests::SceneOnly::new(&mut scenes);
        let mut rng = mercs2_core::random::Lcg::game();
        let fire = firing::FirePass { weapons: &[], entity_of: &|_| None, key_of: &|_| None, host: &mut Unasked, rng: &mut rng };
        sys.tick(world, 1.0 / 60.0, bus, Some(phys), RoundPass { frame: &f, water: &wl, host }, fire).map(|t| assert!(t.is_empty()))
    }

    fn frame() -> GameplayFrame<'static> {
        let links: &'static _ = Box::leak(Box::new(std::cell::RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
        GameplayFrame { gravity: [0.0, -9.0, 0.0], viewers: [None; mercs2_core::hibernation::MAX_VIEWERS], links, actors: &NoPhysicsActorRows }
    }

    /// The full `WeaponSystem` tick drives the lock FSM to a lock on the target, and the locked shot is
    /// refused with the guided launch's error (FUN_0052D120 is not ported), not a missile on an invented
    /// speed. A blast placed at the target (an input that does not launch) then deals heavy damage and
    /// posts a DamageMsg through the same tick.
    #[test]
    fn full_system_locks_refuses_the_launch_and_a_blast_damages() {
        let mut world = World::new();
        let mut bus = EventBus::new();
        let shooter = world.spawn(());
        let target = world.spawn((
            Transform::from_translation(Vec3::new(5.0, 0.0, 40.0)),
            Health::new(100.0),
        ));
        let damaged = std::rc::Rc::new(std::cell::RefCell::new(0u32));
        let d = damaged.clone();
        bus.on(events::DAMAGE_MSG, move |_| *d.borrow_mut() += 1);

        let mut stats = WeaponStats::rocket_launcher();
        stats.homing.as_mut().unwrap().lock_on_time = 0.05;
        let mut w = WeaponStatsStandIn::new(shooter, stats);
        w.aim_dir = Vec3::new(5.0, 0.0, 40.0).normalize();
        w.trigger_down = true;
        let we = world.spawn((w,));

        let phys = NoPhysics;
        let mut sys = WeaponSystem::default();
        let mut refused = None;
        for _ in 0..60 {
            if let Err(e) = tick(&mut sys, &mut world, &mut bus, &phys) {
                refused = Some(e);
                break;
            }
        }
        let err = refused.expect("the locked shot reaches the guided launch");
        assert!(err.contains("FUN_0052D120"), "{err}");
        assert_eq!(world.get::<&WeaponStatsStandIn>(we).unwrap().lock.target(), Some(target), "locked on the target");

        let blast = WeaponStats::rocket_launcher().explosive.unwrap();
        world.spawn((RuntimeExplosion::new(Some(shooter), Vec3::new(5.0, 0.0, 40.0), blast, DamageKey::RocketLarge),));
        world.get::<&mut WeaponStatsStandIn>(we).unwrap().trigger_down = false;
        for _ in 0..16 {
            tick(&mut sys, &mut world, &mut bus, &phys).unwrap();
        }
        bus.dispatch_all();
        assert!(*damaged.borrow() >= 1, "a DamageMsg was posted");
        let hp = world.get::<&Health>(target).unwrap().cur;
        assert!(hp < 50.0, "the blast dealt heavy damage (hp {hp} < 50)");
    }

    /// Pass C takes every message off the hit ring `0x01532FC0` (`0x0051D177` copies them out and lowers the count): after a
    /// tick the ring is empty, and the next tick does not see the message again. The control tick has no message.
    #[test]
    fn a_hit_message_leaves_the_ring_once_consumed() {
        let (mut world, mut bus, mut sys) = (World::new(), EventBus::new(), WeaponSystem::default());
        tick(&mut sys, &mut world, &mut bus, &NoPhysics).unwrap();
        assert!(sys.flight.hits.is_empty(), "no message without a hit");
        sys.flight.hits.push(projectile::HitMessage {
            round: 0x4000_0001,
            hit: 0,
            body: 0,
            shape_key: projectile::WaterHit::SHAPE_KEY,
            shape_sub: 0,
            node: 0,
            pos: [1.0, 2.0, 3.0],
            dir: [0.0, -1.0, 0.0],
            normal: projectile::WaterHit::NORMAL,
            amount: 6.0,
            particle_key: 0,
            damage_key: components::DEFAULT_DAMAGE_KEY,
            surface_key: projectile::WaterHit::SURFACE_KEY,
            no_decal: true,
            serial: 0,
        });
        let mut scenes = crate::projectile::tests::Scenes::default();
        let mut host = crate::projectile::tests::SceneOnly::new(&mut scenes);
        tick(&mut sys, &mut world, &mut bus, &NoPhysics).unwrap();
        assert_eq!(sys.flight.hits.len(), 1, "pass C comes after the tick");
        let mut posted = 0;
        let records = std::mem::take(&mut sys.flight.hits);
        sys.hit_pass(&mut world, records, &mut host, &mut |_| posted += 1).unwrap();
        assert!(sys.flight.hits.is_empty(), "the message is taken off the ring");
        assert_eq!(posted, 0, "a message of a round that is gone does nothing (0x00525D7A)");
    }

    /// The owner's `CheatInfiniteAmmo` marker (container `0xDF9B10`, read at `0x51A2D1` through the weapon's
    /// owner) skips the clip decrement of its weapons; an owner without it pays one round per shot.
    #[test]
    fn a_marked_owner_does_not_spend_clip_rounds() {
        let mut world = World::new();
        let mut bus = EventBus::new();
        let marked = world.spawn((CheatInfiniteAmmo,));
        let plain = world.spawn(());
        let mut spawn_weapon = |owner| {
            let mut w = WeaponStatsStandIn::new(owner, WeaponStats::default());
            w.trigger_down = true;
            world.spawn((w,))
        };
        let (wm, wp) = (spawn_weapon(marked), spawn_weapon(plain));
        let (clip_m, clip_p) = (world.get::<&WeaponStatsStandIn>(wm).unwrap().clip_ammo, world.get::<&WeaponStatsStandIn>(wp).unwrap().clip_ammo);
        tick(&mut WeaponSystem::default(), &mut world, &mut bus, &NoPhysics).unwrap();
        assert_eq!(world.get::<&WeaponStatsStandIn>(wm).unwrap().clip_ammo, clip_m);
        assert_eq!(world.get::<&WeaponStatsStandIn>(wp).unwrap().clip_ammo, clip_p - 1);
    }

    /// The tick captures the impact channel: a blast flows through the explosion pass and lands one
    /// `Explosion` impact, drained by `take_impacts`, which leaves the buffer empty.
    #[test]
    fn tick_collects_and_drains_explosion_impact() {
        use crate::impact::ImpactKind;
        let mut world = World::new();
        let mut bus = EventBus::new();
        let blast = WeaponStats::rocket_launcher().explosive.unwrap();
        world.spawn((RuntimeExplosion::new(None, Vec3::new(5.0, 0.0, 40.0), blast, DamageKey::RocketLarge),));
        let mut sys = WeaponSystem::default();
        tick(&mut sys, &mut world, &mut bus, &NoPhysics).unwrap();
        let drained = sys.take_impacts();
        assert!(sys.impacts().is_empty());
        assert_eq!(drained.iter().filter(|i| i.kind == ImpactKind::Explosion).count(), 1);
    }
}
