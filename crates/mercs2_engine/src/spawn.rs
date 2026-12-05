//! The ECS entity shapes a template becomes: a plain rendered **prop**, a drivable **vehicle** or an
//! AI **character**. A template's [`Archetype`] is the physics component it carries
//! (`game_world::unit_archetype`); the streaming executor's runtime-spawn activation (every
//! population and `Pg.Spawn` unit) builds the entity with [`spawn_default_vehicle`] /
//! [`spawn_character`].

use mercs2_core::glam::Vec3;
use mercs2_core::{Entity, Transform, World};
use crate::vehicle::components::{
    ChassisBody, Vehicle, VehicleClass, VehicleControls, VehicleRuntime, VehicleTuning, Wheel, WheelSet,
};
use crate::vehicle::lua_surface::{default_car_seating, spawn_vehicle};

/// The ECS entity shape a template resolves to. Extends as more fleet archetypes land (Weapon, …);
/// today: a rendered prop, a drivable vehicle, or a full AI character.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Archetype {
    /// A static/rendered prop — the render loop attaches Transform + ModelRef.
    Prop,
    /// A drivable vehicle of the given class — a full fleet bundle the drive system moves.
    Vehicle(VehicleClass),
    /// A human: a template carrying `_HumanPhysics` (listener idx16). Its activation builds what the
    /// human listeners build ([`spawn_character`]).
    Character,
}

/// Spawn a default drivable vehicle of `class` — the faithful component set `drive_step_system`
/// queries (a standard 4-wheel car layout; tank mass for `Tank`). Tuning defaults (MaxSpeed/suspension)
/// are confirm-live placeholders (the retail field names are stripped, per the vehicle code map).
pub fn spawn_default_vehicle(
    world: &mut World,
    class: VehicleClass,
    handle: u32,
    transform: Transform,
) -> Entity {
    let mass = if class == VehicleClass::Tank { 30_000.0 } else { 1200.0 };
    spawn_vehicle(
        world,
        transform,
        Vehicle::new(class, handle),
        ChassisBody::new(mass),
        VehicleControls::default(),
        car_wheels(),
        VehicleTuning::default(),
        VehicleRuntime::new(),
        default_car_seating(),
    )
}

/// What a human template gives the human its activation builds, read once from the template catalog
/// ([`crate::worldutil::TemplateRecords`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HumanTemplate {
    pub template: u32,
    /// `Health` word 0: RuntimeHealth's max (and cur) at the ModelName listener's complete.
    pub health: f32,
    /// `HumanAnimationSet` `{Gender, CharacterName}`; `{0, 0}` without a record — the AnimationLookup
    /// key builder skips the record when absent, as it skips zero fields (`0x743C06..0x743C2C`).
    pub identity: mercs2_formats::anim_select::AnimIdentity,
    /// `Association`, the faction template key, raw (its id space is `ws-ai`'s relation part's); `None`
    /// without a record.
    pub association: Option<u32>,
}

impl HumanTemplate {
    /// The records of `template`. An error for a template without a `Health` record.
    pub fn of(templates: &crate::worldutil::TemplateRecords, template: u32) -> Result<HumanTemplate, String> {
        let health = *templates
            .health
            .get(&template)
            .ok_or_else(|| format!("human template 0x{template:08X}: no Health record"))?;
        Ok(HumanTemplate {
            template,
            health,
            identity: templates
                .animation_sets
                .get(&template)
                .copied()
                .unwrap_or(mercs2_formats::anim_select::AnimIdentity { gender: 0, character: 0 }),
            association: templates.factions.get(&template).copied(),
        })
    }
}

/// The `(Stance, Action)` a human's HumanStateMachine is created in when no record exists
/// (`FUN_00667CB0`): `Upright` (`mov [esp+0x14], 0x12C07B18` at `0x667E26`) and `Idle`
/// (`mov edi, 0xB4DA003B` at `0x667E18`).
pub const DEFAULT_STANCE: u32 = 0x12C0_7B18;
/// See [`DEFAULT_STANCE`].
pub const DEFAULT_ACTION: u32 = 0xB4DA_003B;

/// Build the human an activation completes, the human listeners' completes in listener-index order
/// ([`docs/reverse_engineer/npc_actors/activation.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/activation.md) §1.4):
/// - idx4 ModelName `0x6696A0`: the model (`ModelRef`), and RuntimeHealth with max = cur = the
///   template's `Health` word 0;
/// - idx42 HumanAnimationSystem `0x6686C0` → `FUN_00667CB0`: the HumanStateMachine in
///   `(Upright, Idle)` ([`DEFAULT_STANCE`], [`DEFAULT_ACTION`]), the RTHuman record
///   ([`mercs2_core::RtHuman::at_creation`] from the spawn rotation) and the animation controller
///   (`HumanAnimationSet` with the template's `{Gender, CharacterName}`, `AnimController`).
///
/// Not built here: idx16 `_HumanPhysics` (the body, `ws-ground`'s actor), idx21 Ai / idx29 Stimulus
/// (the template's AI records, `ws-ai`'s decode), idx81 EquipmentLink / idx85 SoundEffect / idx89
/// ObjectScript; the HumanStateMachine's RiderLink / Carryable / dead-latch overrides (`0x667E03..`)
/// need the link children the spawn worker makes, which no spawn makes yet. The `Association` goes on
/// raw as `AiFaction`. Deliberately **not** `PlayerControlled`: retail possession is applied on
/// *attach* (`FUN_006A4060` writes the character GUID to `player+0x20` at `0x006A422E`), never here.
pub fn spawn_character(world: &mut World, human: &HumanTemplate, model: u32, transform: Transform) -> Entity {
    use crate::anim::{AnimController, HumanAnimationSet};
    use mercs2_core::{Health, Human, HumanState, RtHuman};

    // The Carryable lookup `FUN_00667CB0` makes (`0x667D83`, own-else-template) finds nothing for a
    // human built here: no worldentity template carries the class (`mercs2_probe we-template --class
    // Carryable`: "no component class"), and its one creator is the HumanAnimationSystem deactivate
    // saving a carried object (`0x668206`), which runs on a human that already existed.
    let carried = false;
    let e = world.spawn((
        transform,
        mercs2_core::ModelRef { model },
        Health::new(human.health),
        Human,
        HumanState { stance: DEFAULT_STANCE, action: DEFAULT_ACTION, ..HumanState::default() },
        RtHuman::at_creation(Some(transform.rotation), carried),
        HumanAnimationSet::new(human.identity.gender, human.identity.character),
        AnimController::default(),
    ));
    if let Some(a) = human.association {
        let _ = world.insert_one(e, crate::ai::AiFaction(a));
    }
    e
}

/// A standard 4-wheel car layout (front steered/unpowered, rear powered) — the hardpoints
/// `drive_step_system`'s per-axle raycasts use.
fn car_wheels() -> WheelSet {
    WheelSet(vec![
        Wheel::new(Vec3::new(-0.8, 0.0, 1.3), true, true, false),
        Wheel::new(Vec3::new(0.8, 0.0, 1.3), true, true, false),
        Wheel::new(Vec3::new(-0.8, 0.0, -1.3), false, false, true),
        Wheel::new(Vec3::new(0.8, 0.0, -1.3), false, false, true),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "OC Soldier" `0x800056E4`'s records as the template catalog reads them (`we-template`): Health
    /// 125, `HumanAnimationSet {0, 0}`, Association "OC" `0x800056C5`.
    fn oc_soldier() -> HumanTemplate {
        HumanTemplate {
            template: 0x8000_56E4,
            health: 125.0,
            identity: mercs2_formats::anim_select::AnimIdentity { gender: 0, character: 0 },
            association: Some(0x8000_56C5),
        }
    }

    /// A human template becomes what its activation's listeners build from its records: RuntimeHealth
    /// at the template's Health, the HumanStateMachine in `(Upright, Idle)`, the animation identity
    /// `{Gender, CharacterName}`, the model, and the raw `Association` as its faction — and nothing the
    /// records do not give (no AI component without its decode, no ragdoll at spawn).
    #[test]
    fn a_human_template_spawns_its_records() {
        use crate::ai::{AiFaction, Perception};
        use crate::anim::{AnimController, HumanAnimationSet};
        use mercs2_core::{Health, HumanState, ModelRef};

        let mut world = World::new();
        let npc = spawn_character(&mut world, &oc_soldier(), 0x0D0B_8CF5, Transform::from_translation(Vec3::new(3.0, 0.0, 4.0)));
        assert_eq!(*world.get::<&Health>(npc).unwrap(), Health { cur: 125.0, max: 125.0 });
        let st = *world.get::<&HumanState>(npc).unwrap();
        assert_eq!((st.stance, st.action), (DEFAULT_STANCE, DEFAULT_ACTION));
        let set = *world.get::<&HumanAnimationSet>(npc).unwrap();
        assert_eq!((set.gender, set.character), (0, 0));
        assert!(world.get::<&AnimController>(npc).is_ok());
        let rt = *world.get::<&mercs2_core::RtHuman>(npc).unwrap();
        assert_eq!(rt, mercs2_core::RtHuman::at_creation(Some(mercs2_core::glam::Quat::IDENTITY), false));
        assert_eq!(rt.facing, Vec3::Z, "an unrotated spawn faces +Z");
        assert_eq!(world.get::<&ModelRef>(npc).unwrap().model, 0x0D0B_8CF5);
        assert_eq!(world.get::<&AiFaction>(npc).unwrap().0, 0x8000_56C5, "the template's Association, raw");
        assert!(world.get::<&Perception>(npc).is_err(), "no AI component without the template's decoded records");
        assert!(world.get::<&crate::combat::Ragdollable>(npc).is_err(), "no ragdoll at spawn");
    }

    /// The default state's two hashes are the names the exe's constants carry.
    #[test]
    fn the_default_state_is_upright_idle() {
        use mercs2_formats::hash::pandemic_hash_m2;
        assert_eq!(DEFAULT_STANCE, pandemic_hash_m2("Upright"));
        assert_eq!(DEFAULT_ACTION, pandemic_hash_m2("Idle"));
    }

    /// A spawned character is a **person** but not possessed: retail possession is applied on attach
    /// (`FUN_006A4060` writes the character GUID to `player+0x20`), never at spawn.
    #[test]
    fn character_spawns_as_a_human_but_unpossessed() {
        use mercs2_core::{HumanState, PlayerControlled};

        let mut world = World::new();
        let npc = spawn_character(&mut world, &oc_soldier(), 1, Transform::IDENTITY);

        assert!(world.get::<&mercs2_core::Human>(npc).is_ok(), "a spawned character is a person");
        assert!(world.get::<&HumanState>(npc).unwrap().can_fire(), "spawns armed and unlocked");
        assert!(
            world.get::<&PlayerControlled>(npc).is_err(),
            "possession is applied on attach, not at spawn"
        );
    }

    /// Cross-system: a vehicle is damageable. Bullets lower its pool and a big enough hit destroys it —
    /// the combat applier finds it because `spawn_vehicle` now bundles `Health`.
    #[test]
    fn vehicle_takes_damage_and_dies() {
        use crate::combat::damage::apply_hit;
        use crate::combat::DamageKey;
        use crate::vehicle::DEFAULT_VEHICLE_HEALTH;
        use mercs2_core::event::EventBus;
        use mercs2_core::Health;

        let mut world = World::new();
        let mut bus = EventBus::new();
        let car = spawn_default_vehicle(&mut world, VehicleClass::Car, 0x3000, Transform::IDENTITY);

        // A rifle burst wounds it.
        let applied = apply_hit(&mut world, &mut bus, car, None, 50.0, DamageKey::BulletLarge);
        assert_eq!(applied, 50.0, "the applier must see the vehicle's Health");
        let h = *world.get::<&Health>(car).unwrap();
        assert_eq!(h.cur, DEFAULT_VEHICLE_HEALTH - 50.0);
        assert!(!h.is_dead());

        // A rocket finishes it: the pool floors at zero and the vehicle reads as destroyed. What
        // happens next (wreck FSM / part shedding) is the deferred destruction subsystem's job.
        apply_hit(&mut world, &mut bus, car, None, 10_000.0, DamageKey::RocketLarge);
        let h = *world.get::<&Health>(car).unwrap();
        assert_eq!(h.cur, 0.0);
        assert!(h.is_dead(), "vehicle destroyed");
        // Dead is dead: a further hit applies nothing.
        assert_eq!(apply_hit(&mut world, &mut bus, car, None, 25.0, DamageKey::BulletLarge), 0.0);
    }

    /// Cross-system FX predicate: shooting a **vehicle** sparks a bullet hole, shooting a **character**
    /// sprays blood. Both are `Health`-bearing, so this can only be right if the predicate is `Human`.
    #[test]
    fn shooting_a_vehicle_sparks_but_shooting_a_character_bleeds() {
        use crate::combat::firing::weapon_firing_system_impacts;
        use crate::combat::stats::WeaponStats;
        use crate::combat::{components::RuntimeWeapon, ImpactKind};
        use mercs2_core::event::EventBus;
        use mercs2_core::physics_query::{ClosestPoint, RayHit};
        use mercs2_core::PhysicsQuery;

        /// Reports a single entity straight ahead of the muzzle.
        struct HitStub(Entity);
        impl PhysicsQuery for HitStub {
            fn raycast(&self, origin: Vec3, dir: Vec3, _max: f32) -> Option<RayHit> {
                Some(RayHit { point: origin + dir * 8.0, normal: -dir, distance: 8.0, entity: Some(self.0) })
            }
            fn closest_point(&self, _p: Vec3, _m: f32) -> Option<ClosestPoint> {
                None
            }
            fn move_character(&self, pos: Vec3, delta: Vec3, _r: f32, _h: f32, _s: f32) -> Vec3 {
                pos + delta
            }
        }

        /// Fire one shot at `target` and return the impact kind it produced.
        fn shoot_at(world: &mut World, target: Entity) -> ImpactKind {
            let shooter = world.spawn(());
            let mut w = RuntimeWeapon::new(shooter, WeaponStats::default());
            w.trigger_down = true;
            w.muzzle = Vec3::ZERO;
            w.aim_dir = Vec3::Z;
            world.spawn((w,));
            let mut bus = EventBus::new();
            let mut impacts = Vec::new();
            weapon_firing_system_impacts(world, 1.0 / 60.0, &mut bus, Some(&HitStub(target)), &mut impacts).unwrap();
            assert_eq!(impacts.len(), 1);
            impacts[0].kind
        }

        let mut world = World::new();
        let car = spawn_default_vehicle(&mut world, VehicleClass::Car, 0x4000, Transform::IDENTITY);
        assert_eq!(shoot_at(&mut world, car), ImpactKind::Bullet, "a vehicle does not bleed");

        let mut world = World::new();
        let npc = spawn_character(&mut world, &oc_soldier(), 1, Transform::IDENTITY);
        assert_eq!(shoot_at(&mut world, npc), ImpactKind::Blood, "a person bleeds");
    }

    /// A default vehicle carries the drive system's components, and throttled it is driven forward by
    /// the wired `GameplaySystems::tick` — the entity a vehicle template's spawn activation builds.
    #[test]
    fn default_vehicle_drives_through_gameplay_tick() {
        use crate::gameplay::GameplaySystems;
        use std::cell::RefCell;
        use std::rc::Rc;

        let mut world = World::new();
        let car = spawn_default_vehicle(&mut world, VehicleClass::Car, 1, Transform::from_translation(Vec3::new(0.0, 0.85, 0.0)));
        assert!(world.get::<&Vehicle>(car).is_ok() && world.get::<&WheelSet>(car).is_ok(), "the drive system's components");
        world.get::<&mut VehicleControls>(car).unwrap().accel = 1.0; // throttle

        let audio = Rc::new(RefCell::new(crate::audio::AudioEngine::default()));
        let mut gp = GameplaySystems::new(audio);
        let mut tris = Vec::new(); // tiled ground (small triangles, as real geometry streams)
        for xi in -15..15 {
            for zi in -15..15 {
                let (x0, x1) = (xi as f32, xi as f32 + 1.0);
                let (z0, z1) = (zi as f32, zi as f32 + 1.0);
                tris.push([Vec3::new(x0, 0.0, z0), Vec3::new(x1, 0.0, z0), Vec3::new(x1, 0.0, z1)]);
                tris.push([Vec3::new(x0, 0.0, z0), Vec3::new(x1, 0.0, z1), Vec3::new(x0, 0.0, z1)]);
            }
        }
        gp.set_collision(tris);

        let z0 = world.get::<&Transform>(car).unwrap().translation.z;
        for _ in 0..240 {
            gp.tick(&mut world, &mut mercs2_player::PlayerWorld::new(), &crate::gameplay::test_frame(), &crate::water_sim::WaterWorld::new().waterline(), 1.0 / 60.0);
        }
        let z1 = world.get::<&Transform>(car).unwrap().translation.z;
        assert!((z1 - z0).abs() > 1.0, "throttled vehicle should drive; dz = {}", z1 - z0);
    }
}
