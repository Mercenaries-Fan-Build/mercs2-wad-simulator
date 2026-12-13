//! The fall impact: `FUN_004B1ED0(character, height)`, the reader of the kind-7 records the human physics actor's landing
//! `0x42AD40` posts (`{guid, 7, fall height}` through `0x410DB0`; the pump `0x4B1330` hands them to `0x4B2040`, whose kind-7
//! arm is `0x4B206C`..`0x4B2076`).
//!
//! The third word is the FALL HEIGHT, not a speed: the actor keeps the height it left the ground at (`+0x180`, written at the
//! ground-to-air change `0x42AEC6`..`0x42AECC`) and the landing posts that minus its height now (`0x42AD79`..`0x42AD96`), unless
//! the actor's byte `+0x3D8` or `+0x224` is set (`+0x224` is the rider flag: `0x66A3A8`, `0x534BAD`, `0x4F97AB`; `+0x3D8` is
//! written 0 at its one write, `0x42589F`).
//!
//! In the exe's order, on the character's `_HumanPhysics` record `0x17BC228` (`+0x60` `FallDistanceLight`, `+0x64`
//! `FallDistanceHeavy`, `+0x68` `FallDistanceDeath`, `+0x6C` `FallDamageLight`, `+0x70` `FallDamageHeavy`):
//! 1. `FallDistanceLight` above the height: nothing (`0x4B1EEE`, `ja 0x4B202C`);
//! 2. a player record (`0x6CDB70`, a SecuROM stub: unread) whose `+0x5C` is 1 or 2: nothing (`0x4B1F06`..`0x4B1F15`);
//! 3. the height at or above `FallDistanceDeath`: the damage `[0xBEAF40]` = 1,000,000.0 and no event; at or above
//!    `FallDistanceHeavy`: `FallDamageHeavy` and the event `FallImpactHeavy`; else `FallDamageLight` and `FallImpactLight`;
//! 4. the damage message `0x407B20` (the struck guid, link index -1, the shape record `{0xFFFF, 0xFFFF, 0}`, no instigator,
//!    the pushed flag 1, class 0, zero impulse and position) through the post `0x406170`; and a record `{guid, 0, a, 1.0}`
//!    through `0x4B2600`, read by `0x4B2040`'s kind-0 arm, which acts only on actors whose kind is 2, 3, 4, 8 or 10 (vehicles:
//!    `0x4B2086`..`0x4B20A9`), so it does nothing for a human;
//! 5. the event, through `0x423D10` as `{guid, event, 0}`, unless the character's current action holds the ragdoll mode
//!    `0x4294EBA2` (`pandemic_hash_m2("Full")`, `0x4B2008`..`0x4B2011`: the action record's `+0x24`).

use mercs2_formats::human_physics::HumanPhysics;

/// `pandemic_hash_m2("FallImpactLight")` (`0x4B1FAF`).
pub const EVENT_FALL_IMPACT_LIGHT: u32 = 0x9E1B_18F4;
/// `pandemic_hash_m2("FallImpactHeavy")` (`0x4B1F82`).
pub const EVENT_FALL_IMPACT_HEAVY: u32 = 0x5648_2A61;
/// `[0xBEAF40]`: the damage of a fall at or above `FallDistanceDeath`.
pub const DEATH_DAMAGE: f32 = f32::from_bits(0x4974_2400);
/// `pandemic_hash_m2("Full")`: the ragdoll mode (`+0x24` of an action record) in which the event is not posted.
pub const RAGDOLL_FULL: u32 = 0x4294_EBA2;

/// What a fall does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FallImpact {
    /// The damage message's amount.
    pub damage: f32,
    /// The event posted to the character's state machine (none for a fall to death).
    pub event: Option<u32>,
}

/// Steps 1 and 3 of `0x4B1ED0` for the fall `height`: `None` below `FallDistanceLight`.
pub fn fall_impact(physics: &HumanPhysics, height: f32) -> Option<FallImpact> {
    if physics.fall_distance_light > height {
        return None;
    }
    Some(if height >= physics.fall_distance_death {
        FallImpact { damage: DEATH_DAMAGE, event: None }
    } else if height >= physics.fall_distance_heavy {
        FallImpact { damage: physics.fall_damage_heavy, event: Some(EVENT_FALL_IMPACT_HEAVY) }
    } else {
        FallImpact { damage: physics.fall_damage_light, event: Some(EVENT_FALL_IMPACT_LIGHT) }
    })
}

/// Step 4's damage message `0x407B20` builds for `guid` (the stack words of `0x4B1FB4`..`0x4B1FE7`): link index -1 (the whole
/// object), the shape record `{0xFFFF, 0xFFFF, 0}`, no instigator, the pushed flag 1, class 0, the impulse and the position the
/// zero vector `[0x11766F0]`. The word `+0x14`'s high byte is an uninitialised stack byte in the exe (0 here, as the car's).
pub fn fall_message(guid: u32, impact: &FallImpact) -> crate::damage::DamageMessage {
    crate::damage::DamageMessage {
        guid,
        word_04: 0,
        amount: impact.damage,
        link_index: u32::MAX,
        record_24: u32::MAX,
        record_28: 0,
        words_18: [0; 3],
        vector_24: [0.0; 3],
        vector_30: [0.0; 3],
        bits: 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mercs2_formats::hash::pandemic_hash_m2;

    fn physics() -> HumanPhysics {
        HumanPhysics {
            mass: 0.0, proxy_capsule_radius: 0.0, proxy_capsule_height: 0.0, proxy_capsule_crouch_height: 0.0, static_friction: 0.0,
            dynamic_friction: 0.0, character_strength: 0.0, jump_height: 0.0, upright_walk_speed: 0.0, upright_jog_speed: 0.0,
            upright_run_speed: 0.0, upright_sprint_speed: 0.0, swim_walk_speed: 0.0, swim_jog_speed: 0.0, swim_run_speed: 0.0,
            swim_sprint_speed: 0.0, carry_walk_speed: 0.0, carry_jog_speed: 0.0, crouch_walk_speed: 0.0, max_air_speed: 0.0,
            max_fall_speed: 0.0, max_rotation_speed: 0.0, gravity: 0.0, impassable_slope_angle: 0.0, fall_distance_light: 5.0,
            fall_distance_heavy: 10.0, fall_distance_death: 20.0, fall_damage_light: 25.0, fall_damage_heavy: 60.0, stagger_cooldown: 0.0,
            stagger_reset_seconds: 0.0, jump_grace_seconds: 0.0, toss_getup_seconds: 0.0,
        }
    }

    /// The names and words are the exe's (`pandemic_hash_m2`, the constant at `[0xBEAF40]`).
    #[test]
    fn the_constants_are_the_exes() {
        assert_eq!(pandemic_hash_m2("FallImpactLight"), EVENT_FALL_IMPACT_LIGHT);
        assert_eq!(pandemic_hash_m2("FallImpactHeavy"), EVENT_FALL_IMPACT_HEAVY);
        assert_eq!(pandemic_hash_m2("Full"), RAGDOLL_FULL);
        assert_eq!(DEATH_DAMAGE, 1_000_000.0);
    }

    /// The three tiers by the record's thresholds; the limits belong to the higher tier, and below the light distance nothing.
    #[test]
    fn the_tiers_follow_the_records_distances() {
        let p = physics();
        assert_eq!(fall_impact(&p, 4.99), None);
        assert_eq!(fall_impact(&p, 5.0), Some(FallImpact { damage: 25.0, event: Some(EVENT_FALL_IMPACT_LIGHT) }));
        assert_eq!(fall_impact(&p, 9.99), Some(FallImpact { damage: 25.0, event: Some(EVENT_FALL_IMPACT_LIGHT) }));
        assert_eq!(fall_impact(&p, 10.0), Some(FallImpact { damage: 60.0, event: Some(EVENT_FALL_IMPACT_HEAVY) }));
        assert_eq!(fall_impact(&p, 20.0), Some(FallImpact { damage: DEATH_DAMAGE, event: None }));
    }
}
