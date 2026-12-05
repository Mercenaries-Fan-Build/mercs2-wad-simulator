//! Engine-side bodies for the `Weapon` / `Airstrike` / inventory Lua surface (code map §7).
//!
//! # The binding seam
//! `mercs2_combat` deliberately does **not** depend on `mercs2_script` (the carve rule: a leaf sim
//! crate depends only on `mercs2_core` + `mercs2_formats`). So the *Lua bindings* live in
//! `mercs2_script` (`bindings/weapon.rs`, `bindings/airstrike.rs`), and this module provides the
//! **real engine-side bodies** those bindings call. The wiring, mirroring the original engine's
//! `Weapon.*` / `Airstrike.*` C-binding tables calling into the native weapon system:
//!
//! ```text
//!   game Lua ──calls──▶ Weapon.SetReserveAmmo(uWeapon, n)   [mercs2_script binding closure]
//!                          │  (closure holds the combat World via the EngineHost seam)
//!                          ▼
//!                       mercs2_combat::lua_surface::weapon_set_reserve_ammo(world, weapon, n)
//! ```
//!
//! These are the **real bodies** (no stubs): they read/write the `WeaponStatsStandIn` stand-in (§2.2/§2.3). The
//! `mercs2_script` side supplies a thin `EngineHost`-style trait method per cfunc that forwards here;
//! that trait method is the only seam, and it is named for its cfunc.
//!
//! ## Covered surface (code map §7)
//! - **`Weapon.*`**: `GetClipAmmo`, `SetClipAmmo`, `GetReserveAmmo`, `SetReserveAmmo`, `IsDesignator`,
//!   `IsPrimary`.
//! - **`Object.SetInfiniteAmmo`**. (`Human.Inventory.*` moved to [`crate::inventory`].)
//!
//! The `Airstrike.*` ordnance cfuncs (`SpawnOrdnance`, `ConeSpawn`, `Flyby`, `SpawnDirectedObject`) have
//! no body here: `mercs2_script`'s binding records the request only.

use hecs::{Entity, World};

use crate::components::{CheatInfiniteAmmo, WeaponStatsStandIn};

// ---------------------------------------------------------------------------
// Weapon.*  (WeaponStatsStandIn read/write — §2.2/§2.3)
// ---------------------------------------------------------------------------

/// `Weapon.GetClipAmmo` — rounds in the magazine (`nil`/None if the handle isn't a weapon).
pub fn weapon_get_clip_ammo(world: &World, weapon: Entity) -> Option<i32> {
    world.get::<&WeaponStatsStandIn>(weapon).ok().map(|w| w.clip_ammo)
}

/// `Weapon.SetClipAmmo` — set the magazine (clamped to `[0, iClipSize]`). Returns `true` on success.
pub fn weapon_set_clip_ammo(world: &mut World, weapon: Entity, n: i32) -> bool {
    if let Ok(mut w) = world.get::<&mut WeaponStatsStandIn>(weapon) {
        let cap = w.stats.clip_size.max(0);
        w.clip_ammo = n.clamp(0, cap);
        true
    } else {
        false
    }
}

/// `Weapon.GetReserveAmmo` — carried reserve rounds.
pub fn weapon_get_reserve_ammo(world: &World, weapon: Entity) -> Option<i32> {
    world.get::<&WeaponStatsStandIn>(weapon).ok().map(|w| w.reserve_ammo)
}

/// `Weapon.SetReserveAmmo` — set the reserve (clamped to `[0, MaxAmmoReserve]`). Returns `true` on
/// success. This is the real body of the note's `SetReserveAmmo`.
pub fn weapon_set_reserve_ammo(world: &mut World, weapon: Entity, n: i32) -> bool {
    if let Ok(mut w) = world.get::<&mut WeaponStatsStandIn>(weapon) {
        let cap = w.stats.max_ammo_reserve.max(0);
        w.reserve_ammo = n.clamp(0, cap);
        true
    } else {
        false
    }
}

/// `Weapon.IsDesignator` — is this a laser designator (paints airstrike targets, no direct damage)?
pub fn weapon_is_designator(world: &World, weapon: Entity) -> bool {
    world.get::<&WeaponStatsStandIn>(weapon).map(|w| w.stats.designator).unwrap_or(false)
}

/// `Weapon.IsPrimary` — is this equipped as the primary weapon?
pub fn weapon_is_primary(world: &World, weapon: Entity) -> bool {
    world.get::<&WeaponStatsStandIn>(weapon).map(|w| w.primary).unwrap_or(false)
}

/// `Object.SetInfiniteAmmo(uChar, bEnable)` — the native infinite-ammo toggle (code map §7). The plain-bool
/// path `0x5CE88F`: true adds the `CheatInfiniteAmmo` marker to the character (container `0xDF9B10`,
/// payload 1, `0x649180`), false erases it (vtable `+0x64`). Returns false when the character is not in
/// the world.
pub fn object_set_infinite_ammo(world: &mut World, character: Entity, enable: bool) -> bool {
    if !world.contains(character) {
        return false;
    }
    if enable {
        world.insert_one(character, CheatInfiniteAmmo).is_ok()
    } else {
        let _ = world.remove_one::<CheatInfiniteAmmo>(character);
        true
    }
}

// ---------------------------------------------------------------------------
// Human.Inventory.* (loadout)
// ---------------------------------------------------------------------------
//
// Moved to `crate::inventory`, which models the real `RuntimeInventory` record: seven GUID slots
// rather than one index, weapons as ECS **entities** rather than `WeaponStats` by value, and the carry
// relation as an edge component. See `inventory_equipment_code_map.md` §10 for why each of those was
// not a stylistic choice.

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::WeaponStats;

    #[test]
    fn weapon_ammo_get_set_clamps() {
        let mut world = World::new();
        let ch = world.spawn(());
        let stats = WeaponStats::default(); // clip 30 / reserve 60
        world.spawn((WeaponStatsStandIn::new(ch, stats),));
        let we = world.iter().find_map(|e| {
            let ent = e.entity();
            world.get::<&WeaponStatsStandIn>(ent).ok().map(|_| ent)
        }).unwrap();

        assert_eq!(weapon_get_clip_ammo(&world, we), Some(30));
        assert!(weapon_set_clip_ammo(&mut world, we, 999)); // clamps to 30
        assert_eq!(weapon_get_clip_ammo(&world, we), Some(30));
        assert!(weapon_set_reserve_ammo(&mut world, we, 5));
        assert_eq!(weapon_get_reserve_ammo(&world, we), Some(5));
    }

    /// The marker is on the character (the fire path keys it on the weapon's owner, `0x51A2D1`), so a
    /// weapon added later is covered, and false erases it.
    #[test]
    fn infinite_ammo_is_a_marker_on_the_character() {
        let mut world = World::new();
        let ch = world.spawn(());
        assert!(object_set_infinite_ammo(&mut world, ch, true));
        assert!(world.get::<&CheatInfiniteAmmo>(ch).is_ok());
        assert!(object_set_infinite_ammo(&mut world, ch, false));
        assert!(world.get::<&CheatInfiniteAmmo>(ch).is_err());
        world.despawn(ch).unwrap();
        assert!(!object_set_infinite_ammo(&mut world, ch, true));
    }

    // `set_all_weapons_equips_slot_zero` lived here and is gone with the functions it covered. Its
    // premise — that a loadout equips "slot zero" of a flat list — is exactly the model
    // `inventory_equipment_code_map.md` §10 rejects. The replacement coverage is in `crate::inventory`,
    // where the loadout fills the primary *and* secondary slots simultaneously.
}
