//! Combat ECS components — the live weapon/projectile/homing/explosion instances.
//!
//! These mirror the engine's `Runtime*` component pools (code map §6). The exe's `Runtime*` classes
//! are **runtime-state serializers** (ecs-01: no authored schema — they hold live spawn state), so the
//! reimpl models them as plain hot-path components carrying exactly the state the per-tick systems read
//! and write. Strides/hashes from the code map are recorded on each type for traceability; the Rust
//! layout is ours (the exe is the oracle for *behaviour*, not byte layout of a runtime instance).

use glam::Vec3;
use hecs::Entity;

use crate::stats::WeaponStats;

/// STAND-IN, no exe layout: the stats / clip / firing state the world.rs fire stand-in, the `Weapon.*` Lua
/// bodies and the HUD ammo producer read; replaced at the fire-path switch-on. It is not the exe's
/// `RuntimeWeapon` record (container `0x017BEC08`, stride `0x34`). The live weapon a character holds: its
/// equipped stats plus firing state (magazine, reload, fire-rate cooldown, trigger). One shot is produced by
/// the firing system when the trigger is down, the cooldown has elapsed, and the clip is non-empty.
#[derive(Clone, Debug)]
pub struct WeaponStatsStandIn {
    /// The owning actor (shooter). `RayHit`/`DamageMsg` attribute back to this entity.
    pub owner: Entity,
    /// The equipped gun's stats (from its `wpn_*` blob, or the exe defaults).
    pub stats: WeaponStats,
    /// Rounds currently in the magazine (`iClipAmmo`).
    pub clip_ammo: i32,
    /// Rounds in reserve (`MaxAmmoReserve` pool; consumed on reload).
    pub reserve_ammo: i32,
    /// Seconds until the next shot may fire (counts down; `<= 0` ⇒ ready). Seeded to `fire_interval`.
    pub fire_cooldown: f32,
    /// Trigger held this tick — the firing system's gate (set by input/AI, or Lua `Weapon`/fire).
    pub trigger_down: bool,
    /// A `SemiAutomatic`/`Burst` latch: the trigger must be released before it fires again.
    pub trigger_latched: bool,
    /// Homing lock state, if this is a lock-on launcher (`stats.homing.is_some()`).
    pub lock: HomingState,
    /// The muzzle in world space (where projectiles spawn / hitscans originate).
    pub muzzle: Vec3,
    /// Unit aim direction in world space.
    pub aim_dir: Vec3,
    /// Equipped as the character's primary (vs secondary) — backs `Weapon.IsPrimary` (code map §7).
    pub primary: bool,
}

/// Presence marker on a character: container `0x00DF9B10` (`CheatInfiniteAmmo`, 1-byte element, every
/// writer stores 1). It is keyed by the weapon's OWNER, not the weapon: the fire path tests presence on
/// `[weapon+0x18]` (`0x51A2D1`, `0x51AF0B`, `0x51DD4B`, `0x51E237`, `0x51F580`, `0x51F60D`, `0x52D8D5`,
/// `0x585878`) and a present owner skips the clip decrement (`0x51A2DC`–`0x51A2F4`). Added by
/// `Object.SetInfiniteAmmo`, by the possession path `FUN_006A4060`, and, with no cheat gate, by the Ai
/// listener's complete `FUN_0066B710` for every Ai human (`0x66B771`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CheatInfiniteAmmo;

impl WeaponStatsStandIn {
    /// A freshly-equipped weapon: full clip, full reserve, ready to fire.
    pub fn new(owner: Entity, stats: WeaponStats) -> Self {
        let clip = stats.clip_size.max(0);
        Self {
            owner,
            clip_ammo: clip,
            reserve_ammo: stats.max_ammo_reserve.max(0),
            fire_cooldown: 0.0,
            trigger_down: false,
            trigger_latched: false,
            lock: HomingState::None,
            muzzle: Vec3::ZERO,
            aim_dir: Vec3::Z, // +Z north, canonical game space
            primary: true,
            stats,
        }
    }
}

/// `RuntimeWeapon` (container `0x017BEC08`, stride `0x34`, hash `0xEC62E3A3`): the exe's per-weapon record, on
/// the weapon key's entity. Three activation listeners make it, each building the record on its stack and
/// inserting all `0x34` bytes (`FUN_0064A600` copies the stride, replacing a row the key has), and each one's
/// deactivate drops it ([`crate::inventory::WeaponListener`]). The container's `[+0x08]` bit 3 is set in both
/// captures, so `FUN_005857E0` answers the key's own row only. Every builder writes `+0x00` and `+0x0C` the
/// vector `[0x011766F0]` (0, 0, 0 in the new-game capture), `+0x18..+0x20` 0 and the `+0x24` word; each leaves
/// stack residue in some bytes (catalog 68: run from the bytes under two stack fills, notes
/// `weapons_damage/gates/run_weapon_owner.py`), which the port takes as 0. The fields held (the fire path's,
/// [`crate::firing::fire_tick`], from `+0x00` to `+0x32`):
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RuntimeWeapon {
    /// `+0x00`: the aim target, the vector `[0x011766F0]` from every builder; the aim-target write
    /// `FUN_0051FE70` sets it with `+0x26` bit `0x20`.
    pub aim_target: [f32; 3],
    /// `+0x0C`: the aim direction, `[0x011766F0]` from every builder; the fire tick writes it
    /// (`0x0051AAA4`).
    pub aim_dir: [f32; 3],
    /// `+0x18`: the owner character's key, written by `FUN_0051FEE0` (`0x0051FF52`; the chain's `0x005201F3`);
    /// 0 from the builders.
    pub owner: u32,
    /// `+0x1C`: the owner's player, the Players relation's owner of the character (`FUN_0051FEE0`,
    /// `0x0051FF55`); 0 from the builders.
    pub player: u32,
    /// `+0x20`: the key of the last round the round loop spawned (`0x0051EA16`); 0 from every builder
    /// and after a trigger release (`0x0051E130`).
    pub last_round: u32,
    /// `+0x24` (word): the reserve magazines the HUD ammo checker `FUN_005EE1E0` reads; 1 from WeaponTrigger's
    /// builder (`0x00667167`), 0 from the other two (`0x00666F91`, `0x00671D39`).
    pub reserve: u16,
    /// `+0x26`: WeaponTrigger `(stale & 0xC2) | 2` (`0x006670F6` / `0x00667163`); WeaponThrown `(stale & 0xC1) | 1`
    /// (`0x00666F17` / `0x00666F87`); WeaponProjectileBase `(stale & 0xC0) | (SpecialCaseType & 3) << 2`
    /// (`FUN_00671CB0`, `0x00671D08..0x00671D29`). The stale bits are taken as 0. `0x527DEC` clears bit 4.
    /// Bits 0–1 the type (0 gun, 1 thrown, 2 trigger), 2–3 the special case, `0x10` the trigger held,
    /// `0x20` the aim target changed.
    pub flags: u8,
    /// `+0x28`: a gun's linked (parent) weapon key; WeaponProjectileBase's builder writes 0 (`0x00671D26`),
    /// WeaponThrown's the float `[0x00DFDB5C]` (-1.0, `0x00666F8B`) as its bits, WeaponTrigger's builder
    /// leaves stack residue (taken as 0).
    pub parent: u32,
    /// `+0x2C`: a gun's fire delay, seconds; WeaponProjectileBase's builder writes 0.0 (`0x00671D2C`), the
    /// other two leave stack residue (taken as 0; WeaponThrown clears the low two bits, `0x00666F33`).
    pub fire_delay: f32,
    /// `+0x30` (word): the clip rounds the HUD ammo checker reads; WeaponProjectileBase's `iClipSize` (`+0x1C`,
    /// `0x00671D3D`); never written by the other two builders (stack residue, taken as 0).
    pub clip: u16,
    /// `+0x32`: `0x01` reloading, `0x02` waiting for aim, `0x04` trigger pressed this frame, `0x08` fire-single
    /// latch, `0x10` needs reload, `0x20` magazine dropped. WeaponProjectileBase's builder keeps only the stale
    /// bits 6–7 (`and 0xC0`, `0x00671D35`), the other two write nothing (taken as 0).
    pub state: u8,
}

/// A frame as the fire path passes it (`FUN_0051A4A0` writes one, `FUN_0051E2B0` reads and writes
/// one): `+0x00` position, `+0x0C` a counter the writers bump (`add [out+0xC], 1` at `0x0051A56A`,
/// `add [out+0xC], 2` at `0x0051E497`), `+0x10` quaternion x, y, z, w.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WeaponFrame {
    pub pos: [f32; 3],
    pub stamp: u32,
    pub quat: [f32; 4],
}

/// `RuntimeWeaponProjectile` (container `0x017BEC58`, stride `0x6C`): the per-weapon firing state,
/// default-built by `FUN_00519250` and filled by `FUN_00666220` from the weapon's template records.
/// Offsets are the exe record's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RuntimeWeaponProjectile {
    /// `+0x04` the handle key: the RuntimeSceneObject record, model and frame the fire path reads are those of this key,
    /// not of the weapon (`FUN_004350E0` on `+0x00`, `0x0051A4A0`, `0x00688770`). It is the weapon's own key when flag `0x10`
    /// is set (human-held, or a ModelName row: `0x00666370`, `0x006663A9`); else the key of the RuntimePhysicalLink owner
    /// the weapon is attached under (`0x006663A5`, [`Self::shooter`]), `0` with no link row (`0x006663A5`–`0x006663B4`).
    /// PROVEN from the listing `0x006662DB..0x006663CF` (`handoff/parity/ws-vehiclestops3v/v3j_rwp_mid.txt`); the owner
    /// word is read by `owner_of` (`FUN_00648D80`, then `[0xDF9154]`).
    pub handle: u32,
    /// `+0x10` the cached `WeaponScatter` handle (container `0x017BC7C8`), resolved to its record;
    /// `None` where the template has none (the fire path then skips decay and bloom, `0x0051A5EC`,
    /// `0x0051E519`, and uses CenterBias 0, `0x0051E300`).
    pub scatter: Option<crate::stats::WeaponScatter>,
    /// `+0x30` AmmoTemplate (WeaponProjectileBase `+0x08`): the round's template key.
    pub ammo_template: u32,
    /// `+0x34` the muzzle hardpoint (WeaponBarrel `HardPoint`, `0x006664A4`).
    pub hard_point: u32,
    /// `+0x3C` seconds between rounds ([`crate::stats::round_interval`]).
    pub interval: f32,
    /// `+0x40` the player's aim cone cosine (from MaxAimAngle).
    pub cone_player: f32,
    /// `+0x44` the AI's aim cone cosine (from MaxAimAngleAi).
    pub cone_ai: f32,
    /// `+0x48` the current scatter, degrees (initialised to ScatterMin).
    pub scatter_cur: f32,
    /// `+0x4C` the key of the weapon's linked magazine prop (0 = none).
    pub magazine: u32,
    /// `+0x50` flags: see the `RWP_*` constants.
    pub flags: u16,
    /// `+0x52` rounds fired in this trigger hold.
    pub rounds_this_hold: u8,
    /// `+0x53` iTracerRound.
    pub tracer_round: u8,
    /// `+0x54` iBulletsPerShot.
    pub bullets_per_shot: u8,
    /// `+0x55` the barrel-cycle index (`0xFF` = no cycle).
    pub barrel_cycle: u8,
    /// `+0x56` the barrel-cycle's last index.
    pub barrel_count: u8,
    /// `+0x57` FirstMagazine.
    pub first_magazine: u8,
    /// `+0x58` PhysicalRecoil (non-human-held weapons).
    pub physical_recoil: f32,
    /// `+0x5C` MaxAimAngle in radians (the player's aim-correction cap; 0 when human-held).
    pub aim_cap_player: f32,
    /// `+0x60` MaxAimAngleAi in radians (the AI's aim-correction cap; 0 when human-held).
    pub aim_cap_ai: f32,
    /// `+0x68` the shooter handle a not-human-held weapon's rounds carry (`FUN_00666220` `0x006664D5..0x006664E9`:
    /// the lookup in container `0x00DF9160` keyed by the weapon, `0` when human-held).
    pub shooter: u32,
}

impl Default for RuntimeWeaponProjectile {
    /// `FUN_00519250`: the scatter handle unresolved, every field from `+0x30` to `+0x57` zero (the
    /// flags word keeps only bits it does not own, here zero). `+0x58`–`+0x60` are not written by it.
    fn default() -> Self {
        Self {
            handle: 0,
            scatter: None,
            ammo_template: 0,
            hard_point: 0,
            interval: 0.0,
            cone_player: 0.0,
            cone_ai: 0.0,
            scatter_cur: 0.0,
            magazine: 0,
            flags: 0,
            rounds_this_hold: 0,
            tracer_round: 0,
            bullets_per_shot: 0,
            barrel_cycle: 0,
            barrel_count: 0,
            first_magazine: 0,
            physical_recoil: 0.0,
            aim_cap_player: 0.0,
            aim_cap_ai: 0.0,
            shooter: 0,
        }
    }
}

/// `cvttss2si r32, xmm`: truncation toward zero; a NaN or a value outside `i32` gives `0x80000000`.
fn cvttss2si(x: f32) -> i32 {
    if x.is_nan() || !(-2_147_483_648.0..2_147_483_648.0).contains(&x) {
        i32::MIN
    } else {
        x as i32
    }
}

/// One aim cone of `FUN_00666220` (`0x0066681B`–`0x006668CD`, all scalar SSE): `0.98` (`0x00DFDCB4`)
/// when the angle is 0 and the weapon is human-held; else, for an angle above `1e-4` (`0x00B977F8`),
/// `-0.0 − sine[(cvttss2si(((8192 / 2π) · angle) · 0x3C8EFA35 + 0.5) − 0x800) & 0x1FFF]` (the cosine
/// through the table `0xCF2900`); else the constructor's 0.0.
fn aim_cone(angle_deg: f32, human_held: bool) -> f32 {
    if angle_deg == 0.0 && human_held {
        return f32::from_bits(0x3F7A_E148);
    }
    if angle_deg > f32::from_bits(0x38D1_B717) {
        let x = 8192.0f32 / f32::from_bits(0x40C9_0FDB);
        let x = x * angle_deg;
        let x = x * f32::from_bits(0x3C8E_FA35);
        let x = x + 0.5;
        let i = cvttss2si(x).wrapping_sub(0x800) as u32;
        return -0.0 - mercs2_core::sine::sine(i);
    }
    0.0
}

impl RuntimeWeaponProjectile {
    /// The branch of `FUN_00666220` [`Self::build`] does not run for the template `key`, named by its exe range:
    /// no `Equipment` record (the vehicle / mounted path), a `WeaponRecoilVehicle.ControllerName`, SpecialCaseType 3.
    /// `None` when the build runs whole.
    pub fn unported_branch(t: &crate::stats::WeaponTemplates, key: u32) -> Option<String> {
        if let Some(r) = t.recoil_vehicle.get(&key).filter(|r| r.controller_name != 0) {
            return Some(format!(
                "template 0x{key:08X}: WeaponRecoilVehicle.ControllerName 0x{:08X}; FUN_00666220 0x0066665F-0x006666EE is not ported",
                r.controller_name
            ));
        }
        if t.projectile_base.get(&key).is_some_and(|w| w.special_case_type == 3) {
            return Some(format!("template 0x{key:08X}: SpecialCaseType 3 (laser); FUN_00666220's laser object (0x0066698D-) is not ported"));
        }
        None
    }

    /// `FUN_00666220`: the firing state of the weapon template `key`, for a weapon held by a human (the
    /// template has an `Equipment` record, flag `0x08` at `0x006662F3`, and with it flag `0x10`,
    /// `0x0066635C`). `magazine` is the `0x00DF9110` relation lookup at `0x006662C7`: the key of the
    /// weapon's child linked under the PhysicalLink name `0xC26AD8AB` (its magazine prop), stored at
    /// `+0x4C`. With one the multiple-magazine flag is cleared and `+0x57` is 0 (`0x00666484`); without
    /// one `+0x57` is FirstMagazine when iHideMagazineOnFire is set, else `0xFF` (`0x00666495`). With
    /// one the exe also writes the magazine's object (`FUN_00649C60`: container `0x00DF9C88`, record
    /// `+0x34`): `+0x10 |= 1`, `+0x19C = 1.0` (`0x00666466`–`0x0066647C`); that write is the caller's.
    ///
    /// Not ported, each an error naming the exe range: a template without an `Equipment` record (the
    /// vehicle / mounted path: parent lookup `0x00666318`–`0x006663B4`, PhysicalRecoil scaling
    /// `0x0066650B`–`0x00666560`, the linked-weapon walk `0x00666566`–`0x0066661A`), a
    /// `WeaponRecoilVehicle.ControllerName` (stored at `+0x38`, flag bits 10–12 from three relation
    /// lookups, `0x0066665F`–`0x006666EE`) and SpecialCaseType 3 (the laser object, `0x0066698D`-on).
    /// A RateOfFire ≤ 0 is an error. Bits `0x0800`–`0x8000` of `+0x50` are neither written by
    /// `FUN_00519250` (`and 0xD800`) nor by this function.
    pub fn build(t: &crate::stats::WeaponTemplates, weapon: u32, key: u32, magazine: u32) -> Result<Self, String> {
        if !t.equipment.contains_key(&key) {
            return Err(format!("template 0x{key:08X}: no Equipment record; this is the non-human-held path, Self::build_mounted"));
        }
        Self::build_with(t, weapon, key, magazine, None)
    }

    /// `FUN_00666220` for a template without an `Equipment` record (flag `0x08` clear, `0x00666316`): a roof gun or
    /// other mounted weapon. Differences from the human-held build, each from the exe:
    /// - flag `0x10` = `scene_object`, whether the weapon has its own ModelName row (`0x006496B0` on the container
    ///   `0x00DF6C08`, `0x00666318..0x00666358`); the caller answers it (`GameWorld` passes `model_name_row(key).is_some()`).
    ///   The same flag decides the handle key `+0x04`: the weapon's own key with it, else `shooter` (`0x006663A9..`);
    /// - the aim cones are the table cosine of MaxAimAngle / MaxAimAngleAi (the `0.98` default is human-held only,
    ///   `0x0066681B..`), and `+0x5C` / `+0x60` hold both angles in radians (`0x006667xx`, `· 0x3C8EFA35`);
    /// - `+0x58` PhysicalRecoil: the template's `WeaponRecoilVehicle` row (container `0x017BC6D8`), nonzero scaled
    ///   by `body_scale` (`0x0066652B..0x00666560`: `FUN_00432740`'s object's vtable `+0x60` result times the double
    ///   at `0x00BEB528`; `1.0` (`0x00B9B664`) when there is no such object, `None`);
    /// - `+0x68` = `shooter`, the `0x00DF9160` lookup keyed by the weapon (`0x006664D5..0x006664E9`).
    ///
    /// The linked-weapon walk (`0x00666566..0x0066661A`, flag `0x2000`) is the host's: it sets the flag when the
    /// relation `0x00DF9110` yields a linked weapon.
    pub fn build_mounted(t: &crate::stats::WeaponTemplates, weapon: u32, key: u32, magazine: u32, scene_object: bool, shooter: u32, body_scale: Option<f32>) -> Result<Self, String> {
        if t.equipment.contains_key(&key) {
            return Err(format!("template 0x{key:08X}: has an Equipment record; this is the human-held path, Self::build"));
        }
        Self::build_with(t, weapon, key, magazine, Some((scene_object, shooter, body_scale)))
    }

    fn build_with(t: &crate::stats::WeaponTemplates, weapon: u32, key: u32, magazine: u32, mounted: Option<(bool, u32, Option<f32>)>) -> Result<Self, String> {
        let human_held = mounted.is_none();
        let wpb = t.projectile_base.get(&key).ok_or_else(|| format!("template 0x{key:08X} has no WeaponProjectileBase"))?;
        if let Some(e) = Self::unported_branch(t, key) {
            return Err(e);
        }
        if !(wpb.rate_of_fire > 0.0) {
            return Err(format!("template 0x{key:08X}: RateOfFire {} is not above 0", wpb.rate_of_fire));
        }
        let scatter = t.scatter.get(&key).copied();
        let mut flags = match mounted {
            None => RWP_HUMAN_HELD | RWP_SCENE_OBJECT,
            Some((scene_object, _, _)) if scene_object => RWP_SCENE_OBJECT,
            Some(_) => 0,
        };
        if wpb.hide_magazine_on_fire & 1 != 0 {
            flags |= RWP_HIDE_MAGAZINE;
        }
        if wpb.multiple_magazines & 1 != 0 && magazine == 0 {
            flags |= RWP_MULTIPLE_MAGAZINES;
        }
        if wpb.fire_type == 0 {
            flags |= RWP_AUTOMATIC;
        }
        if wpb.rounds_per_reload == 0 {
            flags |= RWP_NO_ROUNDS_PER_RELOAD;
        }
        if wpb.fire_from_reticle & 1 != 0 {
            flags |= RWP_FIRE_FROM_RETICLE;
        }
        if let Some(e) = t.effects.get(&key) {
            if e.muzzle_flash_template != 0 && e.muzzle_flash_hardpoint != 0 {
                flags |= 0x0200;
            }
            if e.shell_eject_template != 0 && e.shell_eject_hardpoint != 0 {
                flags |= 0x0100;
            }
        }
        let first_magazine = if magazine != 0 {
            0
        } else if wpb.hide_magazine_on_fire & 1 != 0 {
            wpb.first_magazine
        } else {
            0xFF
        };
        let shooter = mounted.map_or(0, |(_, s, _)| s);
        let handle = if flags & RWP_SCENE_OBJECT != 0 { weapon } else { shooter };
        Ok(RuntimeWeaponProjectile {
            handle,
            scatter,
            ammo_template: wpb.ammo_template,
            hard_point: t.barrel.get(&key).map_or(0, |b| b.hard_point),
            interval: crate::stats::round_interval(wpb.rate_of_fire),
            cone_player: aim_cone(wpb.max_aim_angle, human_held),
            cone_ai: aim_cone(wpb.max_aim_angle_ai, human_held),
            scatter_cur: scatter.map_or(0.0, |s| s.min),
            magazine,
            flags,
            rounds_this_hold: 0,
            tracer_round: wpb.tracer_round,
            bullets_per_shot: wpb.bullets_per_shot,
            barrel_cycle: 0xFF,
            barrel_count: 0,
            first_magazine,
            physical_recoil: match mounted {
                None => 0.0,
                Some((_, _, body_scale)) => match t.recoil_vehicle.get(&key).map(|r| r.physical_recoil) {
                    Some(r) if r != 0.0 => body_scale.unwrap_or(1.0) * r,
                    _ => 0.0,
                },
            },
            aim_cap_player: if human_held { 0.0 } else { wpb.max_aim_angle * f32::from_bits(0x3C8E_FA35) },
            aim_cap_ai: if human_held { 0.0 } else { wpb.max_aim_angle_ai * f32::from_bits(0x3C8E_FA35) },
            shooter,
        })
    }
}

/// `RuntimeWeaponProjectile+0x50` bit `0x01`: iMultipleMagazines.
pub const RWP_MULTIPLE_MAGAZINES: u16 = 0x0001;
/// `+0x50` bit `0x04`: iHideMagazineOnFire.
pub const RWP_HIDE_MAGAZINE: u16 = 0x0004;
/// `+0x50` bit `0x08`: the weapon is held by a human (the Equipment record exists, `0x006662F3`).
pub const RWP_HUMAN_HELD: u16 = 0x0008;
/// `+0x50` bit `0x10`: the weapon has its own scene object (`FUN_0051A4A0` then falls back to it).
pub const RWP_SCENE_OBJECT: u16 = 0x0010;
/// `+0x50` bit `0x20`: FireType is Automatic (several rounds per frame, `0x0051EA3C`).
pub const RWP_AUTOMATIC: u16 = 0x0020;
/// `+0x50` bit `0x40`: iRoundsPerReload is 0.
pub const RWP_NO_ROUNDS_PER_RELOAD: u16 = 0x0040;
/// `+0x50` bit `0x80`: FireFromReticle.
pub const RWP_FIRE_FROM_RETICLE: u16 = 0x0080;
/// `+0x50` bit `0x2000`: an alternating / linked weapon (RuntimeAlternatingFire, `0x0051E573`).
pub const RWP_LINKED: u16 = 0x2000;

/// The homing lock state machine (code map §4.2 — `HomingLockStart→Update→Clear`). The FSM state codes
/// map to the exe's `local_44` lock-state selector: `Acquiring` emits `HomingLockStart` (2) on entry
/// and `HomingLockUpdate` (3) while holding; `None` after a `HomingLockClear` (1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HomingState {
    /// No target under the reticle.
    None,
    /// A target is held; `timer` counts down from `LockOnTime`. On reaching 0 → `Locked`.
    Acquiring { target: Entity, timer: f32 },
    /// Lock acquired; the launcher may fire a guided missile at `target`.
    Locked { target: Entity },
}

impl HomingState {
    /// The currently-held/locked target, if any.
    pub fn target(&self) -> Option<Entity> {
        match self {
            HomingState::None => None,
            HomingState::Acquiring { target, .. } | HomingState::Locked { target } => Some(*target),
        }
    }
}

/// `RuntimeProjectile` (hash `0x9d2ab1a6`, container `0x017BED48`, stride `0xA0`; registrar
/// `FUN_0063dda0`; init `FUN_0052FB80`): a round in flight, stepped by `FUN_005329E0` / `FUN_005310C0`
/// ([`crate::projectile`]). The fields are the exe record's, at its offsets.
///
/// Offsets the port does not hold as fields: `+0x00` the RuntimeFlightNoise handle (container
/// `0x017BEDE8`) and `+0x10` the RuntimeFakeProjectile handle (`0x017BED98`, the tracer), which are
/// records of their own keyed by the round's guid; `+0x20` RuntimeSceneObject and `+0x30` SceneObject
/// handles (the entity's transform). The round's damage
/// (ProjectilePhysics `0x017BCB88`), its DamageKey (`0x017BDF38`) and what it spawns on death
/// (SpawnOnDeath `0x00DF7888` → Explosive) are components of the round's entity, as the exe keeps them
/// in their own containers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RuntimeProjectile {
    /// `+0x40`–`+0x5C`: position, frame counter, orientation.
    pub pose: WeaponFrame,
    /// `+0x60`: the pending world-ray job handle, `(generation << 16) | (slot + 1)` (`FUN_00409640`);
    /// 0 = none.
    pub ray: u32,
    /// `+0x64`: metres flown.
    pub travelled: f32,
    /// `+0x68`: seconds accumulated since the last step.
    pub dt_acc: f32,
    /// `+0x6C`: the pull-back the next step starts its ray behind the round by.
    pub pull_back: f32,
    /// `+0x70`: the guid the next ray ignores after a pass-through (0 = none).
    pub penetrated: u32,
    /// `+0x74`: a guid from the spawn parameters (`params[4]`, `FUN_00531CC0`), the shooter fallback.
    pub weapon: u32,
    /// `+0x78`: the shooter guid the ray ignores, set lazily from RuntimeOwnerGuid (`0x005312ED`).
    pub ignore: u32,
    /// `+0x7C`: the shooter's association (`FUN_00531CC0`: 0, then the Association value of the weapon's
    /// RuntimeWeapon `+0x18`, or `0xFFFFFFFF` when its `+0x1C` is set), read by the hit consumer `FUN_00525CE0`.
    pub association: u32,
    /// `+0x80`: ProjectilePhysics GravityScale.
    pub gravity_scale: f32,
    /// `+0x84`: speed, metres a second.
    pub speed: f32,
    /// `+0x88`: HibernationControl Distance as a float (`FUN_00531BE0`); above 0 adds the viewer test of
    /// `FUN_00530340`.
    pub hibernation: f32,
    /// `+0x8C`–`+0x98`: with flag `0x40`, the first four keys attached under the round in the
    /// RuntimePhysicalLink relation, the rest 0 (`FUN_00531CC0` `0x00531D7A`–`0x00531DAA`). Without it nothing
    /// writes them.
    pub linked: [u32; 4],
    /// `+0x9C`: the `PF_*` flags.
    pub flags: u32,
}

/// `RuntimeProjectile+0x9C` bit `0x1`: the frame parity the round was set up on (`0xCFC0F7`).
pub const PF_PARITY: u32 = 0x1;
/// Bit `0x2`: out of the world / to be destroyed.
pub const PF_OUT: u32 = 0x2;
/// Bit `0x4`: the round has hit water.
pub const PF_WATER: u32 = 0x4;
/// Bit `0x8`: the round has a tracer (RuntimeFakeProjectile).
pub const PF_TRACER: u32 = 0x8;
/// Bit `0x10`: the schedule skips the round.
pub const PF_SKIP: u32 = 0x10;
/// Bit `0x20`: the round has a RuntimeFlightNoise record.
pub const PF_FLIGHT_NOISE: u32 = 0x20;
/// Bit `0x100`: launched.
pub const PF_LAUNCHED: u32 = 0x100;
/// Bit `0x200`: dying (set by the kill handler `FUN_005234F0`).
pub const PF_DYING: u32 = 0x200;
/// Bit `0x400`: registered in the container (`FUN_00531BE0`).
pub const PF_REGISTERED: u32 = 0x400;
/// Bit `0x800`: stepped and checked every frame.
pub const PF_EVERY_FRAME: u32 = 0x800;
/// Bit `0x1000`: hero-fired.
pub const PF_HERO: u32 = 0x1000;
/// Bit `0x2000`: half-rate (check and step on alternate frames) unless `PF_EVERY_FRAME`.
pub const PF_HALF_RATE: u32 = 0x2000;

/// The `DamageKey` component (container `0x017BDF38`): the `DamageKeyEnum` value hash of the hits the
/// entity deals, the ModifierKey matrix key of a round's hit (`0x00530BCB`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DamageKeyComponent(pub u32);

/// `0xED057225`: the DamageKey of a round with no [`DamageKeyComponent`] (`0x00530BD6`), the
/// RuntimeExplosion default too (`FUN_0052A680`). Its name is not cracked.
pub const DEFAULT_DAMAGE_KEY: u32 = 0xED05_7225;

/// `RuntimeOwnerGuid` (container `0x017BF158`): the shooter of a round, keyed by the round's guid
/// (`FUN_00531CC0` writes `params[2]`); and a weapon's pending owner, which `FUN_0051FEE0` keeps here when the
/// weapon has no [`RuntimeWeapon`] yet (`0x0051FF47`) and the weapon listener's complete applies and drops
/// ([`crate::inventory::weapon_listener_complete`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuntimeOwnerGuid(pub u32);

/// `RuntimeFlightNoise` (container `0x017BEDE8`, stride `0x20`): a round's flight-noise state, keyed by the
/// round's guid, written by `FUN_00531CC0` (`0x005325DB`–`0x00532776`) and read by the integrator's
/// FlightNoise branch (`FUN_0052F450` `0x0052F553`–`0x0052F791`, [`crate::projectile::Noise`]). Bytes `+0x1D`–`+0x1F` are
/// stack bytes in the exe (retail defect catalog); the port does not hold them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RuntimeFlightNoise {
    /// `+0x00`: the current offset, radians.
    pub offset: [f32; 3],
    /// `+0x0C`: the amplitude, radians.
    pub amplitude: [f32; 3],
    /// `+0x18`: the rate.
    pub rate: f32,
    /// `+0x1C`: the mode byte (FlightNoise `+0x14` non-zero).
    pub mode: u8,
}

/// `RuntimeHomingProjectile` (container `0x017BF6F8`, stride `0x58`; registrar `FUN_00645EF0`): a guided
/// missile in flight, one row per round. `FUN_0052D120` (a weapon's launch) and `FUN_00629470` (an airstrike's
/// targeted ordnance) insert it, and `FUN_0052CBB0` ([`crate::homing::step_missile`]) steps it. The fields are the
/// exe record's that the step reads or writes.
///
/// Offsets the step does not read: `+0x00`, `+0x08` and `+0x0C` (the container, generation and cached row of the
/// round's handle), the handle at `+0x10`–`+0x1F` (its key `+0x14` is the launching weapon, `FUN_0052D120`), and
/// `+0x44`, `+0x48`, which both builders write 0, and `+0x50`, which `FUN_00629470` writes 0 and `FUN_0052D120`
/// does not write.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RuntimeHomingProjectile {
    /// `+0x04`: the round whose record frame (`+0x40`) the step turns.
    pub round: u32,
    /// `+0x20`: how far the round turns in a second, radians.
    pub turn_rate: f32,
    /// `+0x24`: within this distance of the aim point the round is killed.
    pub radius: f32,
    /// `+0x28`: the row is released when the aim point is more than this angle off the round's forward,
    /// radians.
    pub lose_angle: f32,
    /// `+0x2C`: the launching weapon, the key of its `RuntimeHomingWeapon` row (`0x017BF6A8`).
    pub weapon: u32,
    /// `+0x30`: the target (read as a signed word: not above 0 is none).
    pub target: u32,
    /// `+0x34`: the name of the target's part to aim at, 0 for none.
    pub part: u32,
    /// `+0x38`: the point the round steers to.
    pub aim: [f32; 3],
    /// `+0x4C`: seconds in flight.
    pub age: f32,
    /// `+0x54`: [`HOMING_NO_DELAY`], [`HOMING_AT_WEAPON_POINT`].
    pub flags: u8,
}

/// The words of a `RuntimeHomingProjectile` row (`0x017BF6F8`, stride `0x58`) that the seeker pass `FUN_0052E1F0`
/// and the pool walk `FUN_0052DAA0` use and [`RuntimeHomingProjectile`] does not hold.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HomingSeek {
    /// `+0x14`: the key of the handle at `+0x10`, the launching weapon's `HomingWeapon` record.
    pub record_key: u32,
    /// `+0x44`: the guid of a target being acquired in flight; 0 for none.
    pub candidate: u32,
    /// `+0x48`: the seconds left before the candidate becomes the target.
    pub timer: f32,
    /// `+0x50`: the handle of the world ray submitted last tick; 0 for none.
    pub ray: u32,
}

/// The `RuntimeHomingWeapon` row (container `0x017BF6A8`, stride `0x54`, pool `0x017BF6C0`): the lock-on state of one
/// weapon, keyed by the weapon's guid. The lock pass `FUN_0052E730` reads and writes it. `Default` has every word 0;
/// the row `FUN_0052CAB0` builds also carries the weapon's guid in both handle keys ([`RuntimeHomingWeapon::built`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RuntimeHomingWeapon {
    /// `+0x04`: the key of the handle at `+0x00`, the weapon's `HomingWeapon` record.
    pub record_key: u32,
    /// `+0x14`: the key of the handle at `+0x10`, the record that holds the weapon's owner.
    pub weapon_key: u32,
    /// `+0x20`: the launch keeps [`target`](Self::target) only when this is not above 0.
    pub timer: f32,
    /// `+0x24`: the locked target's guid; 0 for none.
    pub target: u32,
    /// `+0x28`: the point a wire-guided missile steers to.
    pub aim: [f32; 3],
    /// `+0x34`: the wire-guided missiles of this weapon in flight.
    pub missiles: u32,
    /// `+0x38`: the handle of the world ray cast last tick: a wire-guided weapon's aim ray, a heat or radar
    /// weapon's lock ray; 0 for none.
    pub ray: u32,
    /// `+0x3C`: the turn rate a launched missile takes.
    pub turn_rate: f32,
    /// `+0x40`: the detonation radius a launched missile takes.
    pub radius: f32,
    /// `+0x44`: the lose angle a launched missile takes.
    pub lose_angle: f32,
    /// `+0x48`: a target held after the trigger; 0 for none. While set the weapon takes no new lock.
    pub hold_target: u32,
    /// `+0x4C`: the seconds [`hold_target`](Self::hold_target) is still held.
    pub hold_time: f32,
    /// `+0x50`: the player told of a lock and not yet told it cleared; 0 for none.
    pub notified: u32,
}

impl RuntimeHomingWeapon {
    /// `FUN_0052CAB0` (`eax` = the row, `edx` = the weapon): the row a weapon gets, both handle keys (`+0x04`,
    /// `+0x14`) the weapon's guid and every other word 0 (the aim is the zero vector at `0x011766F0`).
    pub fn built(weapon: u32) -> Self {
        RuntimeHomingWeapon { record_key: weapon, weapon_key: weapon, ..Self::default() }
    }
}

/// `RuntimeHomingProjectile+0x54` bit `0x1`: the step runs from the first tick (without it, nothing before 0.1 s
/// of flight), and a target whose `0x017BF748` row has `+0x20` bit `0x2` is not steered to.
pub const HOMING_NO_DELAY: u8 = 0x1;
/// Bit `0x2`: the aim point is the launching weapon's row `+0x28`, not the target.
pub const HOMING_AT_WEAPON_POINT: u8 = 0x2;

// `Health` is **not** defined here. It is the shared `RuntimeHealth {cur,max}` analog owned by
// `mercs2_core` (producer `FUN_004cfed0`) — damage, destruction and any health-bearing query must
// agree on one component type, so each site imports `mercs2_core::Health` directly rather than
// through a combat-local alias.

/// A character's weapon loadout — the **`RuntimeInventory`** record
/// (`inventory_equipment_code_map.md` §2.1), carried on the *character* entity.
///
/// Eleven dwords `+0x00 … +0x28` plus a flags dword at `+0x2C`, closing exactly on the registrar's
/// static record size of `0x30` with no unaccounted offset.
///
/// # What this replaced, and why it could not stand
///
/// The previous model was `{ weapons: Vec<WeaponStats>, equipped: usize }`. Three things were wrong
/// with it, each load-bearing:
///
/// 1. **One `equipped` index cannot represent retail.** A human has an equipped primary **and** an
///    equipped secondary **and** possibly a vehicle weapon *simultaneously*, so `GetPrimaryWeapon` and
///    `GetSecondaryWeapon` were made mutually exclusive by construction.
/// 2. **Storing `WeaponStats` by value made the returned values non-entities.** Shipped Lua calls
///    `Object.GetParent(w)`, `Weapon.GetReserveAmmo(w)`, `Object.SetPosition(w, …)` and
///    `Object.HasLabel(w, "Grenade")` on whatever `GetAllWeapons` hands back — they must be real ECS
///    entities, and their ammo must live on the weapon, not be copied into the human's record.
/// 3. **The secondary carousel is three rungs deep, not two.** `FUN_00527C70` rotates
///    `+0x04 ← +0x10 ← +0x14`, so a two-field model gives the rotation the wrong third rung.
///
/// # Naming confidence
///
/// The offsets and the *semantics* are **H** (read on the PC side). Most of the field *names* are **M**:
/// they come from positionally joining the Xbox debug build's literal pool against the PC evidence.
/// The one place that join was previously wrong is recorded on [`last_last_secondary`](Self::last_last_secondary).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuntimeInventory {
    /// `+0x00` — equipped **primary** weapon (`GetPrimaryWeapon` `0x005BEA61`). `None` = empty slot.
    pub equipped_primary: Option<Entity>,
    /// `+0x04` — equipped **secondary** (`GetSecondaryWeapon` `0x005BEBE1`; rotated by `FUN_00527C70`).
    pub equipped_secondary: Option<Entity>,
    /// `+0x08` — equipped **vehicle/mounted** weapon (`GetVehicleWeapon` `0x005BED4D`, no fallback).
    pub equipped_vehicle: Option<Entity>,
    /// `+0x0C` — last-equipped primary, i.e. the *other* primary slot. `GetPrimaryWeapon` falls back to
    /// it at `0x005BEA67`.
    pub last_primary: Option<Entity>,
    /// `+0x10` — last-equipped secondary; `GetSecondaryWeapon`'s fallback at `0x005BEBE8`.
    pub last_secondary: Option<Entity>,
    /// `+0x14` — **last-*last*-equipped secondary**: the third rung of the secondary carousel.
    ///
    /// ⚠ Earlier revisions of the code map named this the pickup holding-pen. That is retracted, and the
    /// PC side settles it independently of the Xbox name join: a slot `FUN_00527C70` **rotates through
    /// on every secondary swap** cannot be a pickup pen. The pen is [`pending_pickup`](Self::pending_pickup)
    /// at `+0x18`.
    pub last_last_secondary: Option<Entity>,
    /// `+0x18` — equipment waiting to be picked up (`FUN_0051B1E0`, zeroed at `0x0051B972`).
    pub pending_pickup: Option<Entity>,
    /// `+0x1C` — ammo prop (`FUN_0051B1E0` `0x0051B45F`).
    pub ammo_prop: Option<Entity>,
    /// `+0x20` — the mounted/emplaced weapon currently in use. **Non-zero ⇒ the human is on a turret**,
    /// and every loadout mutator detaches first. `EnableWeapons` zeroes it.
    pub weapon_in_use: Option<Entity>,
    /// `+0x24` — pending equip action: set by the draw path, tested and cleared by the equip tick.
    pub current_equip_action: u32,
    /// `+0x28` — weapon visibility, enum-valued. A newtype rather than an enum because only one
    /// comparison (`cmp eax,2`) is recovered; inventing variant names would be a fabrication.
    pub weapon_visibility: WeaponVisibility,
    /// `+0x2C` — the flags dword. See [`InventoryFlags`].
    pub flags: InventoryFlags,
}

/// `RuntimeInventory+0x28`. Only the `== 2` comparison is recovered (`FUN_0051C140` `0x0051C1DB`), so
/// this stays a newtype over the raw value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WeaponVisibility(pub u32);

/// `RuntimeInventory+0x2C` — the flags dword.
///
/// Bit names are **M** (positional, from the Xbox pool's packed line); the bit *semantics* are **H**,
/// read from the 19 gate sites.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InventoryFlags(pub u32);

impl InventoryFlags {
    /// `& 0x08` — **locked**. Every loadout mutator returns false immediately. See
    /// `crate::inventory::gate`.
    pub const LOCKED: u32 = 0x08;
    /// `| 0x04` — a draw is in flight. Cleared on failure (`&= 0xF9`).
    pub const DRAWING: u32 = 0x04;
    /// `| 0x02` — a holster/swap is in flight. Also cleared by the `&= 0xF9` failure path.
    pub const SWAPPING: u32 = 0x02;
    /// `& 0x10` — fire-locked (`Human.SetFireLock` → `0x529D50`): a trigger press posts FireLock and is refused.
    pub const FIRE_LOCKED: u32 = 0x10;

    pub fn locked(self) -> bool {
        self.0 & Self::LOCKED != 0
    }

    pub fn set_locked(&mut self, on: bool) {
        if on {
            self.0 |= Self::LOCKED;
        } else {
            self.0 &= !Self::LOCKED;
        }
    }

    /// The `&= 0xF9` failure path: clear both in-flight bits, leaving `LOCKED` untouched.
    pub fn clear_in_flight(&mut self) {
        self.0 &= !(Self::DRAWING | Self::SWAPPING);
    }
}

/// The registrar's static record size for `RuntimeInventory` (`0x00645782`), agreeing with the live
/// descriptor. The eleven dwords plus the flags dword close exactly inside it.
pub const RUNTIME_INVENTORY_STRIDE: usize = 0x30;
/// The `RuntimeInventory` container global.
pub const RUNTIME_INVENTORY_CONTAINER: u32 = 0x017B_F3D8;

/// `Equipment` — the **slot-class tag, carried on the weapon**, not on the human
/// (`inventory_equipment_code_map.md` §3.1, container `0x017BCDB8`).
///
/// `Weapon.IsPrimary` must read this same field, or the `Weapon` and `Human.Inventory` namespaces
/// disagree about what a given weapon is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Equipment {
    pub class: EquipmentType,
    /// `+0x04` `EquipmentClass`: the animation class the AnimationLookup key builder (`0x743BAA`) and the soldier node's
    /// Init (`0x73BBED`) read off a held item (`rifle` `0xD0459A41`, …).
    pub equipment_class: u32,
    /// `+0x08` `EquipmentName`: the key builder's name cell (`0x743BB9`).
    pub equipment_name: u32,
    /// `+0x0C` `EquipLocalHardpoint`: the item's own node the hand attach (`FUN_00527030` without a dock,
    /// `0x5270C5`) looks up on the item's model; 0 gives the identity transform.
    pub local_hardpoint: u32,
    /// `+0x10` `EquipRemoteHardpoint`: the carrier's node the hand attach hangs the item from (`0x5270C2`).
    pub remote_hardpoint: u32,
}

/// The recovered `EquipmentTypeEnum` values. Only these two are used by the loadout paths; the
/// unlabeled remainder of the enum is deliberately not modelled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EquipmentType {
    #[default]
    Primary,
    Secondary,
}

/// The `Equipment` container global.
pub const EQUIPMENT_CONTAINER: u32 = 0x017B_CDB8;

/// `CarriedBy` — the **carry relation edge, carried on the weapon** (retail's `RuntimeEquipmentLink`
/// container `0x00DF9510`, §3.2).
///
/// # Why the edge lives on the child
///
/// `hecs` has no relation primitive, and three shapes were possible:
///
/// * a `Vec<Entity>` on the human — rejected: it has nowhere to put the **per-edge flag**, and both
///   `GetAllWeapons` and `FUN_005283F0` consult that flag rather than the human's record;
/// * a side-table resource — rejected: `hecs` has no resources, so it would live on the host, which is
///   exactly the shadow table this change removes;
/// * the edge as a component on the weapon — **chosen**. Find-edge is an O(1) component get, and
///   "at most one holder per weapon" becomes structural rather than an invariant to police.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CarriedBy {
    /// The human carrying this weapon.
    pub holder: Entity,
    /// The per-edge flags retail keeps on the link record. See [`CarriedBy::EQUIPPED`] and
    /// [`CarriedBy::EXCLUDED`].
    pub flags: u32,
    /// Insertion order, so `GetAllWeapons` can reproduce a stable sequence.
    pub seq: u32,
    /// `+0x04`: the carrier's node the weapon hangs from, written by the attach `FUN_00527030` (`0x5271A4`): the
    /// dock row's `RemoteHardpoint` or the Equipment row's `+0x10`; 0 from the give (`0x5274E5`).
    pub hardpoint: u32,
}

impl CarriedBy {
    /// Per-edge bit **`0x10`**: set by the attach `FUN_00527030` when the weapon has no render object
    /// (`FUN_00649C60` answered 0, `0x52720F`).
    pub const NO_RENDER_OBJECT: u32 = 0x10;

    /// Per-edge bit **`0x01`** — this edge is the equipped one. `GetAllWeapons` pushes it *first*
    /// (`0x005BEED8 test byte [esi+8], 1`), and `FUN_005283F0` uses it to decide equip-vs-stow for an
    /// already-attached weapon (`0x005284E3`/`0x00528540`). Written by `FUN_0052A3B0` (`&0xFE` at
    /// `0x0052A46E`/`0x0052A4B3`) and rebuilt by `FUN_00667210` (`&0xFE` at `0x00667366`).
    /// Confidence **H** (§3.2).
    pub const EQUIPPED: u32 = 0x01;

    /// Per-edge bit **`0x02`** — the **exclude** bit: edges carrying it are skipped when
    /// `GetAllWeapons`' second argument is true (`0x005BEE8F test byte [esi+8], 2`). It also
    /// short-circuits the holster path and gates `FUN_0052A3B0`'s push-down.
    ///
    /// ⚠ Confidence **H (behaviour) / OPEN (meaning)**. Its sole writer is `FUN_006FC280`
    /// (`or byte [edi+8],2` @`0x006FC2A5`) when a second object accessor returns, so it appears to
    /// track the presence of the edge's `+0x04` participant — but *what that object is* is the
    /// residual open item (§9.1). Do not name it for what it seems to mean.
    ///
    /// An earlier revision of this file called `0x02` "EQUIPPED" and attached bit `0x01`'s evidence
    /// to it — a wrong-bit attribution plus confidence inflation on a row the map marks open.
    pub const EXCLUDED: u32 = 0x02;

    /// Per-edge bit **`0x04`**, tested by `FUN_0052A1B0` (`0x52A1C8`) and `FUN_0051DE40` (`0x51DEE7`, `0x51DEEC`); its
    /// writer and meaning are not read.
    pub const BIT_04: u32 = 0x04;

    /// Per-edge bit **`0x08`**, tested by `FUN_0051DE40` (`0x51DEF1`); its writer and meaning are not read.
    pub const BIT_08: u32 = 0x08;

    pub fn is_equipped(&self) -> bool {
        self.flags & Self::EQUIPPED != 0
    }

    /// Whether `GetAllWeapons(uChar, true)` should skip this edge.
    pub fn is_excluded(&self) -> bool {
        self.flags & Self::EXCLUDED != 0
    }
}

/// The carry-relation container global.
pub const CARRY_RELATION_CONTAINER: u32 = 0x00DF_9510;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::{WeaponProjectileBase, WeaponTemplates};
    use mercs2_core::{LinkRecord, RuntimePhysicalLinks};

    /// A mounted gun's template: a RateOfFire and no Equipment record (`build_mounted`'s path).
    fn mounted_gun(gun: u32) -> WeaponTemplates {
        let mut t = WeaponTemplates::default();
        t.projectile_base.insert(
            gun,
            WeaponProjectileBase {
                fire_type: 0,
                special_case_type: 0,
                ammo_template: 0x8000_AF92,
                hide_magazine_on_fire: 0,
                tracer_round: 0,
                bullets_per_shot: 1,
                rounds_per_reload: 0,
                rate_of_fire: 450.0,
                max_aim_angle: 0.0,
                max_aim_angle_ai: 0.0,
                clip_size: 30,
                max_ammo_reserve: 0,
                fire_from_reticle: 0,
                first_magazine: 0,
                multiple_magazines: 0,
                fake_ui_multiplier: 0,
                max_ammo_reserve_modifier: 0,
            },
        );
        t
    }

    /// The handle key `+0x04` (`FUN_00666220` `0x006663A9..0x006663B4`): a gun with no ModelName row, linked under a
    /// vehicle as its RuntimePhysicalLink child, takes the vehicle's key; with a ModelName row it keeps its own.
    /// A gun with no link row takes 0 (`0x006663A5`, the `[esp+0x10]` the link probe leaves at 0).
    #[test]
    fn a_gun_without_a_model_name_takes_its_vehicles_key() {
        let (gun, vehicle) = (0x4000_91EAu32, 0x4000_FB01u32);
        let t = mounted_gun(gun);
        let mut links = RuntimePhysicalLinks::new();
        links.insert(vehicle, gun, gun, LinkRecord::attached_at(0xA60A_3BDB, gun));
        let owner = links.owner_of(gun);
        assert_eq!(owner, Some(vehicle), "the gun is attached under the vehicle");

        let no_model_name = RuntimeWeaponProjectile::build_mounted(&t, gun, gun, 0, false, owner.unwrap_or(0), None);
        assert_eq!(no_model_name.map(|r| r.handle), Ok(vehicle), "no ModelName: the handle is the vehicle's key");

        let with_model_name = RuntimeWeaponProjectile::build_mounted(&t, gun, gun, 0, true, owner.unwrap_or(0), None);
        assert_eq!(with_model_name.map(|r| r.handle), Ok(gun), "a ModelName row: the handle is the gun's own key");

        let unlinked = RuntimeWeaponProjectile::build_mounted(&t, gun, gun, 0, false, 0, None);
        assert_eq!(unlinked.map(|r| r.handle), Ok(0), "no link row: the handle is 0");
    }
}
