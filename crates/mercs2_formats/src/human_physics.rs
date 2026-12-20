//! The `_HumanPhysics` component — a character template's 33 locomotion and capsule fields — read by
//! field name through its `schm`.
//!
//! The executable names the class through `[vtable+0x34]` stub `0x63E8A0` (`_HumanPhysics`, hash
//! `0x73790892`); `HumanPhysics::Activate` (`FUN_004255C0`) builds the hero's physics actor from it:
//! the gait speeds and their thresholds (`FUN_0042BB50`), the ground state's walk speed (the larger of
//! `UprightRunSpeed` and `UprightSprintSpeed`), the air state's speed (`MaxAirSpeed`), the jump height
//! (`JumpHeight`, `0x4260CF`), the gravity (`0x42620F`) and the facing cap (`MaxRotationSpeed`, read at
//! `0x42A19C`) ([`docs/reverse_engineer/controls/onfoot_velocity_and_camera.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/controls/onfoot_velocity_and_camera.md) of the notes repo, §1.2).
//! The `ControllerPlayer` component holds the time the aim state lasts after a shot
//! (`TimeForAimState`, `0x69C95C`–`0x69C9AE`).

use std::collections::BTreeMap;

use crate::hash::pandemic_hash_m2;
use crate::schema::FieldValue;
use crate::worldentity::{Payload, WorldEntity};

/// The `_HumanPhysics` component class.
pub const CLASS: &str = "_HumanPhysics";
/// The `ControllerPlayer` component class.
pub const CONTROLLER_CLASS: &str = "ControllerPlayer";

/// One `_HumanPhysics` record. Each field is the schema field of the same name in CamelCase. Speeds
/// are metres a second, `MaxRotationSpeed` degrees a second, `Gravity` metres a second squared.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HumanPhysics {
    pub mass: f32,
    pub proxy_capsule_radius: f32,
    pub proxy_capsule_height: f32,
    pub proxy_capsule_crouch_height: f32,
    pub static_friction: f32,
    pub dynamic_friction: f32,
    pub character_strength: f32,
    pub jump_height: f32,
    pub upright_walk_speed: f32,
    pub upright_jog_speed: f32,
    pub upright_run_speed: f32,
    pub upright_sprint_speed: f32,
    pub swim_walk_speed: f32,
    pub swim_jog_speed: f32,
    pub swim_run_speed: f32,
    pub swim_sprint_speed: f32,
    pub carry_walk_speed: f32,
    pub carry_jog_speed: f32,
    pub crouch_walk_speed: f32,
    pub max_air_speed: f32,
    pub max_fall_speed: f32,
    pub max_rotation_speed: f32,
    pub gravity: f32,
    pub impassable_slope_angle: f32,
    pub fall_distance_light: f32,
    pub fall_distance_heavy: f32,
    pub fall_distance_death: f32,
    pub fall_damage_light: f32,
    pub fall_damage_heavy: f32,
    pub stagger_cooldown: f32,
    pub stagger_reset_seconds: f32,
    pub jump_grace_seconds: f32,
    pub toss_getup_seconds: f32,
}

/// One `ControllerPlayer` record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ControllerPlayer {
    /// Seconds the aim state outlasts the last shot.
    pub time_for_aim_state: f32,
    pub damage_jitter_modifier: f32,
    pub brawn_modifier: i32,
}

/// The fields of one record by name.
struct Named<'a> {
    class: &'static str,
    keys: &'a [u32],
    values: Vec<(u32, FieldValue)>,
}

impl Named<'_> {
    fn get(&self, name: &str) -> Result<FieldValue, String> {
        let hash = pandemic_hash_m2(name);
        self.values
            .iter()
            .find(|(k, _)| *k == hash)
            .map(|(_, v)| *v)
            .ok_or_else(|| format!("{}: keys {:08X?}: the schema has no field {name}", self.class, self.keys))
    }

    fn num(&self, name: &str) -> Result<f32, String> {
        match self.get(name)? {
            FieldValue::F32(v) => Ok(v),
            other => Err(format!("{}: keys {:08X?}: {name} is {other:?}, not a float", self.class, self.keys)),
        }
    }

    /// A schema `Int` field: the raw word as a signed integer.
    fn int(&self, name: &str) -> Result<i32, String> {
        match self.get(name)? {
            FieldValue::U32(v) => Ok(v as i32),
            other => Err(format!("{}: keys {:08X?}: {name} is {other:?}, not an integer", self.class, self.keys)),
        }
    }
}

/// Every template's `_HumanPhysics` record, by template key. A key with two records, a record that is
/// not fixed-size, or a field the schema lacks or types otherwise, is an error.
pub fn template_human_physics(we: &WorldEntity) -> Result<BTreeMap<u32, HumanPhysics>, String> {
    let mut out = BTreeMap::new();
    for c in we.groups_of(CLASS) {
        for r in &c.records {
            let Payload::Fixed(b) = &r.payload else {
                return Err(format!("{CLASS}: a record of keys {:08X?} is not fixed-size", r.keys));
            };
            let human = human_physics(&Named { class: CLASS, keys: &r.keys, values: c.schema.read_payload(b) })?;
            for &k in &r.keys {
                if out.insert(k, human).is_some() {
                    return Err(format!("{CLASS}: template 0x{k:08X} has two records"));
                }
            }
        }
    }
    Ok(out)
}

/// Every placed entity's own `_HumanPhysics` record of a placement block, by entity key, under the rules of
/// [`template_human_physics`].
pub fn placed_human_physics(block: &[u8]) -> Result<BTreeMap<u32, HumanPhysics>, String> {
    let (containers, issues) = crate::ucfx::placement_containers(block, CLASS);
    if !issues.is_empty() {
        return Err(format!("{CLASS}: the UCFX walk reported {issues:?}"));
    }
    let mut out = BTreeMap::new();
    for c in &containers {
        for g in crate::schema::parse_comp_groups(c) {
            if g.name.as_deref() != Some(CLASS) {
                continue;
            }
            let schema = g.schema().ok_or_else(|| format!("{CLASS}: a COMP group has no readable schm"))?;
            let Some(data) = g.data.as_deref() else { continue };
            let recs = schema
                .deserialize_records(data)
                .ok_or_else(|| format!("{CLASS}: {} data bytes do not divide into {}-byte records", data.len(), schema.record_stride()))?;
            for r in recs {
                let keys = [r.entity_key];
                let human = human_physics(&Named { class: CLASS, keys: &keys, values: r.fields })?;
                if out.insert(r.entity_key, human).is_some() {
                    return Err(format!("{CLASS}: placed entity 0x{:08X} has two records", r.entity_key));
                }
            }
        }
    }
    Ok(out)
}

/// The `MeleeCombatant` component class (hash `0xBF438E92`, runtime pool `0x17BE168`, stride 0x28).
pub const MELEE_CLASS: &str = "MeleeCombatant";

/// One `MeleeCombatant` record, the attacker's melee tuning the melee knock `0x4CE590` reads (`+0x04`, `+0x08`, `+0x0C`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeleeCombatant {
    pub bash_range: f32,
    pub bash_knockdown_seconds: f32,
    pub bash_human_force_height_high: f32,
    pub bash_human_force_height_low: f32,
    pub bash_non_human_mass_min: f32,
    pub bash_non_human_mass_min_force_mult_lin: f32,
    pub bash_non_human_mass_min_force_mult_ang: f32,
    pub bash_non_human_mass_max: f32,
    pub bash_non_human_mass_max_force_mult_lin: f32,
    pub bash_non_human_mass_max_force_mult_ang: f32,
}

/// Every template's `MeleeCombatant` record, by template key, under the same rules as [`template_human_physics`].
pub fn template_melee_combatants(we: &WorldEntity) -> Result<BTreeMap<u32, MeleeCombatant>, String> {
    let mut out = BTreeMap::new();
    for c in we.groups_of(MELEE_CLASS) {
        for r in &c.records {
            let Payload::Fixed(b) = &r.payload else {
                return Err(format!("{MELEE_CLASS}: a record of keys {:08X?} is not fixed-size", r.keys));
            };
            let f = Named { class: MELEE_CLASS, keys: &r.keys, values: c.schema.read_payload(b) };
            let melee = MeleeCombatant {
                bash_range: f.num("BashRange")?,
                bash_knockdown_seconds: f.num("BashKnockdownSeconds")?,
                bash_human_force_height_high: f.num("BashHumanForceHeightHigh")?,
                bash_human_force_height_low: f.num("BashHumanForceHeightLow")?,
                bash_non_human_mass_min: f.num("BashNonHumanMassMin")?,
                bash_non_human_mass_min_force_mult_lin: f.num("BashNonHumanMassMinForceMultLin")?,
                bash_non_human_mass_min_force_mult_ang: f.num("BashNonHumanMassMinForceMultAng")?,
                bash_non_human_mass_max: f.num("BashNonHumanMassMax")?,
                bash_non_human_mass_max_force_mult_lin: f.num("BashNonHumanMassMaxForceMultLin")?,
                bash_non_human_mass_max_force_mult_ang: f.num("BashNonHumanMassMaxForceMultAng")?,
            };
            for &k in &r.keys {
                if out.insert(k, melee).is_some() {
                    return Err(format!("{MELEE_CLASS}: template 0x{k:08X} has two records"));
                }
            }
        }
    }
    Ok(out)
}

/// One `_HumanPhysics` record by field name.
fn human_physics(f: &Named) -> Result<HumanPhysics, String> {
    Ok(HumanPhysics {
        mass: f.num("Mass")?,
        proxy_capsule_radius: f.num("ProxyCapsuleRadius")?,
        proxy_capsule_height: f.num("ProxyCapsuleHeight")?,
        proxy_capsule_crouch_height: f.num("ProxyCapsuleCrouchHeight")?,
        static_friction: f.num("StaticFriction")?,
        dynamic_friction: f.num("DynamicFriction")?,
        character_strength: f.num("CharacterStrength")?,
        jump_height: f.num("JumpHeight")?,
        upright_walk_speed: f.num("UprightWalkSpeed")?,
        upright_jog_speed: f.num("UprightJogSpeed")?,
        upright_run_speed: f.num("UprightRunSpeed")?,
        upright_sprint_speed: f.num("UprightSprintSpeed")?,
        swim_walk_speed: f.num("SwimWalkSpeed")?,
        swim_jog_speed: f.num("SwimJogSpeed")?,
        swim_run_speed: f.num("SwimRunSpeed")?,
        swim_sprint_speed: f.num("SwimSprintSpeed")?,
        carry_walk_speed: f.num("CarryWalkSpeed")?,
        carry_jog_speed: f.num("CarryJogSpeed")?,
        crouch_walk_speed: f.num("CrouchWalkSpeed")?,
        max_air_speed: f.num("MaxAirSpeed")?,
        max_fall_speed: f.num("MaxFallSpeed")?,
        max_rotation_speed: f.num("MaxRotationSpeed")?,
        gravity: f.num("Gravity")?,
        impassable_slope_angle: f.num("ImpassableSlopeAngle")?,
        fall_distance_light: f.num("FallDistanceLight")?,
        fall_distance_heavy: f.num("FallDistanceHeavy")?,
        fall_distance_death: f.num("FallDistanceDeath")?,
        fall_damage_light: f.num("FallDamageLight")?,
        fall_damage_heavy: f.num("FallDamageHeavy")?,
        stagger_cooldown: f.num("StaggerCooldown")?,
        stagger_reset_seconds: f.num("StaggerResetSeconds")?,
        jump_grace_seconds: f.num("JumpGraceSeconds")?,
        toss_getup_seconds: f.num("TossGetupSeconds")?,
    })
}

/// Every template's `ControllerPlayer` record, by template key, under the same rules as
/// [`template_human_physics`].
pub fn template_controller_players(we: &WorldEntity) -> Result<BTreeMap<u32, ControllerPlayer>, String> {
    let mut out = BTreeMap::new();
    for c in we.groups_of(CONTROLLER_CLASS) {
        for r in &c.records {
            let Payload::Fixed(b) = &r.payload else {
                return Err(format!("{CONTROLLER_CLASS}: a record of keys {:08X?} is not fixed-size", r.keys));
            };
            let f = Named { class: CONTROLLER_CLASS, keys: &r.keys, values: c.schema.read_payload(b) };
            let controller = ControllerPlayer {
                time_for_aim_state: f.num("TimeForAimState")?,
                damage_jitter_modifier: f.num("DamageJitterModifier")?,
                brawn_modifier: f.int("BrawnModifier")?,
            };
            for &k in &r.keys {
                if out.insert(k, controller).is_some() {
                    return Err(format!("{CONTROLLER_CLASS}: template 0x{k:08X} has two records"));
                }
            }
        }
    }
    Ok(out)
}
