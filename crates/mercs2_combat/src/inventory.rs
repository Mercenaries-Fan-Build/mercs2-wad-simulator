//! `Human.Inventory.*` — the loadout operations (`inventory_equipment_code_map.md`).
//!
//! **Ownership is settled here, not in `mercs2_player`.** The map's §10 states it on four independent
//! axes: the state lives on the *character* entity (`RuntimeInventory` is a component of the human, and
//! `RuntimeVehicleInventory` of the vehicle) and never on the player object, which `player_code_map.md`
//! §2.2 shows carries no weapon field at all; the taxonomy is `EquipmentTypeEnum` on the *item*; the
//! slot machinery sits in the same `0x0051–0x0052` module as the weapon-system driver `FUN_0051CFF0`,
//! not near the player cluster; and NPCs are eligible for the same components. It is weapon state
//! carried on a human.
//!
//! # The `bLocked` gate is 19 sites, not 6
//!
//! `RuntimeInventory+0x2C & 0x08` disables **nineteen** engine functions, and a reimpl that gates only
//! the obvious equip/give/apply six behaves differently in two places that matter. The table below maps
//! each retail gate to the function here that stands for it; rows with no reimpl counterpart are
//! recorded as unmapped rather than quietly dropped.
//!
//! | # | retail gate | reimpl site |
//! |--:|---|---|
//! | 2 | `FUN_0051C140` | [`weapon_visibility_tick`] |
//! | **3** | **`FUN_0051CFF0`** — the weapon-system tick; the lookup is **INLINED**, so a `mov ecx,imm` scan misses it | **`crate::WeaponSystem::tick`** ← a locked human's weapon system must not tick |
//! | 4 | `FUN_0051DFA0` | [`crate::firing::trigger_release`] |
//! | 5,6,7 | `FUN_00527540` / `670` / `730` | [`holster_primary`] / [`draw_primary`] |
//! | 9 | `FUN_00527950` | [`equip`] |
//! | 10 | `FUN_00527A90` | [`select_primary`] |
//! | 11 | `FUN_00527B50` | [`equip_primary`] |
//! | 12 | `FUN_00527C70` | [`cycle_secondary`] |
//! | 13 | `FUN_005283F0` | [`apply_loadout`] |
//! | 8 | `FUN_00527870` (`0x00527891`) | [`draw`] |
//! | 15 | `FUN_0052A3B0` | [`link_equipped`] |
//! | **18** | **`FUN_006F9260`** — the *second* native loadout-apply path | **the population/spawner loadout path** (`mercs2_engine::spawn`) |
//! | 1,14,16,17,19 | `0x004EAB30`, `FUN_00529DB8`, `0x005AD5C6`, `0x0061A8E0`, `.securom 0x02466BA0` | unattributed — recorded, not dropped |
//!
//! Rows 3 and 18 are the two a naive reading misses.
//!
//! **`SetAllWeapons` itself carries no gate** — the gate is one call deeper, on [`apply_loadout`]. That
//! asymmetry is what makes the shipped `SetAllWeapons` → `DisableWeapons` order work while the reverse
//! is a no-op, and all five PMC contract missions depend on it.

use hecs::Entity;
use mercs2_core::{HumanState, LinkRecord, World};

use crate::components::{
    CarriedBy, Equipment, EquipmentType, InventoryFlags, RuntimeInventory, RuntimeOwnerGuid, RuntimeWeapon,
};
use crate::stats::EquipmentDock;

/// The per-class cap `GetAllWeapons` reports.
///
/// **A deliberate divergence.** Retail's fill loop at `0x005BEED0` has no bound check, so a 7th primary
/// lands in `sec[0]` and a 13th carried weapon overwrites the live iterator struct — a latent stack
/// smash. We cap and drop the overflow. Recorded here so nobody "fixes" the cap back out to match.
pub const MAX_PER_CLASS: usize = 6;

/// The `+0x2C & 0x08` gate.
///
/// Every gated retail site early-outs to the epilogue returning false: a locked human silently rejects
/// every equip, stow, give and loadout write.
#[must_use]
pub fn gate(inv: &RuntimeInventory) -> bool {
    !inv.flags.locked()
}

/// Every weapon `holder` carries, in insertion order.
///
/// Walks the carry edges rather than a list on the human — retail consults the per-edge flag, which a
/// flat `Vec` has nowhere to store.
pub fn carried(world: &World, holder: Entity) -> Vec<(Entity, CarriedBy)> {
    let mut v: Vec<(Entity, CarriedBy)> = world
        .query::<(Entity, &CarriedBy)>()
        .iter()
        .filter(|(_, e)| e.holder == holder)
        .map(|(w, e)| (w, *e))
        .collect();
    v.sort_by_key(|(_, e)| e.seq);
    v
}

/// The carry edge for `weapon`, if it is held by `holder` — retail's `FUN_00649440` find-edge, O(1)
/// here because the edge is a component on the child.
pub fn find_edge(world: &World, weapon: Entity, holder: Entity) -> Option<CarriedBy> {
    world.get::<&CarriedBy>(weapon).ok().map(|e| *e).filter(|e| e.holder == holder)
}

/// The next insertion sequence for `holder`.
fn next_seq(world: &World, holder: Entity) -> u32 {
    carried(world, holder).last().map(|(_, e)| e.seq + 1).unwrap_or(0)
}

/// The slot class of a weapon, read from the **item** (`Equipment`), not from the holder.
pub fn class_of(world: &World, weapon: Entity) -> EquipmentType {
    world.get::<&Equipment>(weapon).map(|e| e.class).unwrap_or_default()
}

/// The `Equipment` row of `weapon` (`0x017BCDB8`), its `TYPE` (`+0x00`), or `None` without one. The loadout
/// functions below branch on the row's presence, so they read it through this, not [`class_of`].
pub(crate) fn equipment_type(world: &World, weapon: Entity) -> Option<EquipmentType> {
    world.get::<&Equipment>(weapon).ok().map(|e| e.class)
}

/// The weapon event `FUN_00527450` posts when it gives a weapon (`0x527482`).
pub const EVENT_GIVEN: u32 = 0x8602_E37D;
/// The weapon event the hand-ready `FUN_005272E0` posts (Xbox `0x8228DCF8`: `local_40[1] = 0x78B68F3B`).
pub const EVENT_READIED: u32 = 0x78B6_8F3B;
/// The weapon event the release `FUN_00527380` posts when a weapon leaves its carrier (`0x5273BA`).
pub const EVENT_RELEASED: u32 = 0xB59D_FC52;
/// The word the detach `0x0061A8E0`'s VM prelude (wrapper `0x01A53CE0`, descriptor `0x0245785D`) leaves in `eax` for
/// `FUN_00519C50`: run from the mid-mission and new-game captures' bytes (`handoff/parity/ws-vehicles39/da_*.txt`);
/// the Xbox twin `0x8228EEF8` passes the same word as `FUN_8227E8E0`'s second argument.
pub const REACTION_RELEASED: u32 = 0x08E6_C18E;

/// The two relations the weapon owner [`set_owner`] (`FUN_0051FEE0`) reads outside the ECS world.
pub trait OwnerHost {
    /// The Players relation `0x00DF9B90`'s owner of `character` (index 2 `0x00DF9BE0` through `FUN_00648D80`,
    /// the owner word `[0x00DF9BD4][dense]`, `0x0051FEFE..0x0051FF18`): the player whose row names the
    /// character, which the possession attach `FUN_006A4060` inserts (`0x006A42BA`: owner the player's key
    /// `+0x1C`, second key the character `+0x20`, the container's `[+0x08]` bit 1 set); 0 for none.
    fn player_of(&self, character: u32) -> Result<u32, String>;
    /// `key`'s RuntimePhysicalLink parent (index 2 `0x00DF9160`, owner word `[0x00DF9154]`,
    /// `0x0051FF59..0x0051FF83`), 0 for none.
    fn link_parent(&self, key: u32) -> Result<u32, String>;
}

/// A RuntimePhysicalLink record's transform from a weapon hardpoint's matrix (`0x4017A0`, `0x8231D0`): the position
/// and the quaternion `(x, y, z, w)`.
pub type HardpointFrame = ([f32; 3], [f32; 4]);

/// The calls the loadout functions make outside `RuntimeInventory`, `RuntimeWeapon` and the carry edges, each
/// named for the exe container it needs. The engine answers each from its source or with an error naming the
/// container; the state machine below never decides for it.
pub trait LoadoutHost: OwnerHost {
    /// The key an entity of the loadout calls is bound to.
    fn key_of(&self, e: Entity) -> Result<u32, String>;
    /// The mounted-weapon gate every gated loadout function runs when `+0x20` is set (`0x52841C..0x528465`,
    /// the same block in `FUN_00527A90` / `B50` / `C70` / `0052A3B0`): the RuntimeWeapon `0x017BEC08` row of
    /// `mounted` — none, `+0x26 & 3`, or `+0x32 & 1` clear answer false and the caller returns; `+0x26 & 0x10`
    /// calls `FUN_0051DFA0(mounted, [0xDFDB5C], 0)`; then `+0x32 &= !0x10` and true.
    fn leave_mounted_weapon(&mut self, world: &World, mounted: Entity) -> Result<bool, String>;
    /// `FUN_00520DB0`: the weapon event `{weapon, hash, 0, character}` into the queue `0x01271990`.
    fn weapon_event(&mut self, weapon: Entity, hash: u32, character: Entity) -> Result<(), String>;
    /// `0x5274A5`: `FUN_00432740(edi = weapon)`'s object and its vtable `+0x20`.
    fn physics_notify(&mut self, weapon: Entity) -> Result<(), String>;
    /// The dock pick's cursor over `weapon`'s `EquipmentDock` rows (container `0x00DF7988`, the split
    /// `0x4B2D96` → `FUN_006499F0(.., 1, 1)` at `0x526C8C`): its own rows, then its template's, in walk order.
    fn equipment_docks(&self, weapon: Entity) -> Result<Vec<EquipmentDock>, String>;
    /// The `+0x00` hardpoint of every RuntimePhysicalLink `0xDF9110` record under `character` (the dock pick's
    /// inner cursor, `0x526D4A..0x526DAD`, compares each with the dock row's `+0x08`).
    fn link_hardpoints(&self, character: Entity) -> Result<Vec<u32>, String>;
    /// `0x688770` (slot `[0x0245F684]` = `0x02467440`) on `character`'s RuntimeSceneObject `+0x30` model
    /// instance (inlined at `0x526E00..0x526E8C`): whether it answers > 0 for `hardpoint` (`0x526EB3`).
    fn character_has_hardpoint(&mut self, character: Entity, hardpoint: u32) -> Result<bool, String>;
    /// `0x688720` (slot `[0x0245E668]` = `0x004C0E30`, which reads the weapon's RuntimeSceneObject `+0x30` through
    /// `FUN_00649F00`) on `weapon`'s model for `hardpoint`, then `0x4017A0` and `0x8231D0` on its matrix
    /// (`0x5270E4..0x527128`): the record's position and quaternion `(x, y, z, w)`, or `None` when `0x688720`
    /// answers 0 (`0x5270F4`).
    fn weapon_hardpoint_frame(&mut self, weapon: Entity, hardpoint: u32) -> Result<Option<HardpointFrame>, String>;
    /// `FUN_00649180(&0xDF9110, character, weapon, weapon, &record)` (`0x5271ED`): the attached key and the
    /// sub-key are both the weapon's.
    fn link_insert(&mut self, character: Entity, weapon: Entity, record: LinkRecord) -> Result<(), String>;
    /// `FUN_00649C60(eax = weapon)`: its RuntimeSceneObject `0x00DF9C90` record's `+0x34` render object, `None`
    /// for 0 or no record (`0x52720A`).
    fn render_object(&self, weapon: Entity) -> Result<Option<u32>, String>;
    /// `or word [render_object + 0x10], 1` (`0x52721E`).
    fn mark_render_object(&mut self, render_object: u32) -> Result<(), String>;
    /// `FUN_00526F30(eax = character; a, b, c)`: a weapon the character can take (split to VM slot `0x245F860`).
    fn pick_weapon(&mut self, character: Entity, a: u32, b: u32, c: Option<Entity>) -> Result<Option<Entity>, String>;
    /// `FUN_00527670(character, weapon)`: the holster of the equipped primary.
    fn holster(&mut self, character: Entity, weapon: Entity) -> Result<(), String>;
    /// `FUN_00527230(eax = weapon; character)` (VM slot `0x245E3E0`): whether the outgoing secondary demotes.
    fn can_stow(&mut self, character: Entity, weapon: Entity) -> Result<bool, String>;
    /// `0x527D80`: `FUN_00649440(0xDF8108, 0xCAF30DA8, weapon)`, whether that relation has a record.
    fn detonator_link(&mut self, weapon: Option<Entity>) -> Result<bool, String>;
    /// `0x5BF374`: `FUN_0051DFA0(mounted, [0xDFDB5C], 0)` as `SetAllWeapons` calls it, ungated. The release reads and
    /// writes the weapon's and the owner's ECS rows, so the host gets the world the loadout runs over.
    fn dismount(&mut self, world: &mut World, mounted: Entity) -> Result<(), String>;
    /// `FUN_00519C50(eax = hash; character, 0, weapon, 0)` (cdecl, `0x0061A977`): the weapon-event dispatch the
    /// detach calls with [`REACTION_RELEASED`].
    fn weapon_reaction(&mut self, hash: u32, character: Entity, weapon: Entity) -> Result<(), String>;
    /// The RuntimePhysicalLink `0xDF9110` erase through the container's vtable `+0x70` (`0x006445C0(owner, sub_key)`,
    /// `0x00527424`): the row under `character` whose sub-key is `weapon`, with the container's remove listener.
    fn link_erase(&mut self, character: Entity, weapon: Entity) -> Result<(), String>;
    /// `FUN_004F30D0` with `{weapon, 0, 0, 0, 0}` (the destroy-all's `0x02487A2A..0x02487A4B`; the release's
    /// `FUN_004F2A00(weapon, 0)` at `0x0052742E` builds the same record): the deferred delete queue `0x016E9778`.
    fn queue_delete(&mut self, weapon: Entity) -> Result<(), String>;
}

/// The record of `holder` and the gate the gated loadout functions open with: none or locked (`+0x2C & 8`)
/// answer `None`, and so does the mounted-weapon gate ([`LoadoutHost::leave_mounted_weapon`]).
pub(crate) fn gated_record<H: LoadoutHost + ?Sized>(world: &World, host: &mut H, holder: Entity) -> Result<Option<RuntimeInventory>, String> {
    let Ok(inv) = world.get::<&RuntimeInventory>(holder).map(|i| (*i).clone()) else { return Ok(None) };
    if !gate(&inv) {
        return Ok(None);
    }
    if let Some(m) = inv.weapon_in_use {
        if !host.leave_mounted_weapon(world, m)? {
            return Ok(None);
        }
    }
    Ok(Some(inv))
}

/// Write `holder`'s record back.
pub(crate) fn store(world: &mut World, holder: Entity, inv: RuntimeInventory) -> Result<(), String> {
    *world.get::<&mut RuntimeInventory>(holder).map_err(|_| format!("{holder:?}: its RuntimeInventory went during a loadout call"))? = inv;
    Ok(())
}

/// `FUN_00527450(eax = weapon; character)`: give `weapon` to `holder`. No `RuntimeInventory` gate. Without
/// an Equipment row it returns false (`0x4B6B13` loads `0x017BCDB8`, `0x527476`); else the event
/// [`EVENT_GIVEN`] (`0x527496`), the owner (`0x52749D`), the physics notify (`0x5274A5`), and the carry edge
/// `{weapon, 0, flags 0}` (`FUN_00649180(0xDF9510, char, w, w, &rec)`, `0x5274E5`).
pub fn give<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, weapon: Entity) -> Result<bool, String> {
    if equipment_type(world, weapon).is_none() {
        return Ok(false);
    }
    host.weapon_event(weapon, EVENT_GIVEN, holder)?;
    set_owner(world, &*host, weapon, host.key_of(weapon)?, host.key_of(holder)?)?;
    host.physics_notify(weapon)?;
    let seq = next_seq(world, holder);
    world.insert_one(weapon, CarriedBy { holder, flags: 0, seq, hardpoint: 0 }).map_err(|_| format!("FUN_00527450: the weapon {weapon:?} is not in the world"))?;
    Ok(true)
}

/// `FUN_0051FEE0(weapon, character)`, the weapon's owner (keys as the exe passes them; `weapon` is the entity
/// `weapon_key` is bound to). In the exe's order:
/// - the character's player, [`OwnerHost::player_of`], 0 for character 0 (`0x0051FEEF..0x0051FF1E`);
/// - the weapon's [`RuntimeWeapon`]: `+0x18` = character, `+0x1C` = that player (`0x0051FF4E..0x0051FF55`);
///   without one, a weapon key other than 0 gets the pending owner [`RuntimeOwnerGuid`]`(character)`
///   (`FUN_00532DE0` on `0x017BF158`, `0x0051FF3D..0x0051FF47`), which the WeaponTrigger complete applies
///   ([`weapon_listener_complete`]). That insert also reports the new row to the id bitset `0x00DF6D08`
///   (`FUN_00665590` with RuntimeOwnerGuid's id `[0x017BF15C]` = 217, `0x00532E0F`), which the port does not
///   hold: not modelled (its readers, the delete sweeps, are not ported for weapons);
/// - the weapon's RuntimePhysicalLink parent, [`OwnerHost::link_parent`]: 0 or the character itself ends the call
///   (`0x0051FF89..0x0051FF93`). Any other parent walks the WeaponCoupling `0x00DF7E08` chain
///   (`0x0051FF99..0x005201FE`: the parent's coupled weapons by RuntimePhysicalLink sub-key, each given the same
///   owner), which is not ported (weapons stream): one stderr line naming it and its inputs, and the call returns as
///   the chain would when the parent has no WeaponCoupling row (`0x00520018`). The release (`FUN_00527380`) reaches it
///   with character 0 while the weapon still hangs under its carrier; run from both captures' bytes the release goes
///   on past it to its erases for every hero weapon (`handoff/parity/ws-vehicles39/da_*.txt`); what the chain writes
///   there is not read.
///
/// Gated from the bytes on the new-game capture (notes `weapons_damage/gates/run_weapon_owner.py`).
pub fn set_owner<H: OwnerHost + ?Sized>(world: &mut World, host: &H, weapon: Entity, weapon_key: u32, character: u32) -> Result<(), String> {
    let player = if character == 0 { 0 } else { host.player_of(character)? };
    let had_row = match world.get::<&mut RuntimeWeapon>(weapon) {
        Ok(mut r) => {
            r.owner = character;
            r.player = player;
            true
        }
        Err(_) => false,
    };
    if !had_row && weapon_key != 0 {
        world
            .insert_one(weapon, RuntimeOwnerGuid(character))
            .map_err(|_| format!("FUN_0051FEE0: the weapon 0x{weapon_key:08X}'s entity {weapon:?} is not in the world"))?;
    }
    let parent = host.link_parent(weapon_key)?;
    if parent == character || parent == 0 {
        return Ok(());
    }
    eprintln!(
        "[inventory] LOG: FUN_0051FEE0 0x0051FF99 WeaponCoupling 0x00DF7E08 chain (weapons stream, not ported): weapon 0x{weapon_key:08X} under 0x{parent:08X}, owner 0x{character:08X}; no coupled weapon given the owner"
    );
    Ok(())
}

/// The three activation listeners that make a weapon's [`RuntimeWeapon`] (listeners 24..26 of the activation
/// array, in that order: each complete replaces the row the one before made).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WeaponListener {
    /// `WeaponProjectileBase` (signature bit 189): complete `0x00666220`, deactivate `0x00666BF0`. The template's
    /// row (`0x017BC778`, own else template, `0x00666239`) gives `SpecialCaseType` (`+0x04`) and `iClipSize`
    /// (`+0x1C`) to the builder `FUN_00671CB0`.
    ProjectileBase { special_case_type: u32, clip_size: u16 },
    /// `WeaponThrown` (bit 193): complete `0x00666F00`, deactivate `0x00667000`.
    Thrown,
    /// `WeaponTrigger` (bit 194, vtable `0xBCC4B0`): complete `0x006670E0`, deactivate `0x006671D0`.
    Trigger,
}

impl WeaponListener {
    /// The record the listener's complete inserts, its stack residue taken as 0 (catalog 68).
    pub fn record(self) -> RuntimeWeapon {
        let base = RuntimeWeapon::default();
        match self {
            WeaponListener::ProjectileBase { special_case_type, clip_size } => {
                RuntimeWeapon { flags: ((special_case_type & 3) << 2) as u8, clip: clip_size, ..base }
            }
            WeaponListener::Thrown => RuntimeWeapon { flags: 1, parent: (-1.0f32).to_bits(), ..base },
            WeaponListener::Trigger => RuntimeWeapon { reserve: 1, flags: 2, ..base },
        }
    }
}

/// A weapon listener's complete on the weapon `key`'s entity `e`: its [`WeaponListener::record`] (`FUN_0064A600`
/// into `0x017BEC20`: `0x0066625D`, `0x00666F96`, `0x0066716E`), replacing a row the key has. A new row is
/// reported to `FUN_00665590` with RuntimeWeapon's id `[0x017BEC0C]`, -1 in both captures, which returns at once
/// (`0x006655A1`). Then a pending owner [`RuntimeOwnerGuid`] is applied, [`set_owner`]`(key, owner)` (`0x0066629F`,
/// `0x00666FD7`, `0x006671B0`), and dropped (`0x005E0580` on `0x017BF158`). WeaponProjectileBase's complete goes
/// on to build the weapon's RuntimeWeaponProjectile (`0x006662B3..`), which is not this function's.
pub fn weapon_listener_complete<H: OwnerHost + ?Sized>(
    world: &mut World,
    host: &H,
    e: Entity,
    key: u32,
    listener: WeaponListener,
) -> Result<(), String> {
    world
        .insert_one(e, listener.record())
        .map_err(|_| format!("{listener:?} complete: the weapon 0x{key:08X}'s entity {e:?} is not in the world"))?;
    let Ok(pending) = world.get::<&RuntimeOwnerGuid>(e).map(|o| o.0) else { return Ok(()) };
    set_owner(world, host, e, key, pending)?;
    world
        .remove_one::<RuntimeOwnerGuid>(e)
        .map_err(|_| format!("{listener:?} complete: the weapon 0x{key:08X}'s pending owner went during FUN_0051FEE0"))?;
    Ok(())
}

/// A weapon listener's deactivate: the weapon's [`RuntimeWeapon`] and [`RuntimeOwnerGuid`] rows go (`0x005E0580`
/// on `0x017BEC08`, then on `0x017BF158`: `0x00666DDF..0x00666E0A`, `0x006670AC..0x006670BF`,
/// `0x006671D5..0x006671E8`), whether or not it has them; WeaponProjectileBase's also drops the
/// [`crate::components::RuntimeWeaponProjectile`] (`0x017BEC58`, `0x00666DEB`). Its other releases (the model
/// resources `0x00666C75..`, rows `0x017BECA8` / `0x017BF798`) are of records the port does not hold.
pub fn weapon_listener_deactivate(world: &mut World, e: Entity, listener: WeaponListener) {
    let _ = world.remove_one::<RuntimeWeapon>(e);
    if let WeaponListener::ProjectileBase { .. } = listener {
        let _ = world.remove_one::<crate::components::RuntimeWeaponProjectile>(e);
    }
    let _ = world.remove_one::<RuntimeOwnerGuid>(e);
}

/// `0x00527DDE..0x00527DEC` in `FUN_00527C70`: the [`RuntimeWeapon`] of `weapon`, when it has one, `+0x26 &= 0xEF`.
fn clear_weapon_flag(world: &mut World, weapon: Entity) {
    if let Ok(mut r) = world.get::<&mut RuntimeWeapon>(weapon) {
        r.flags &= 0xEF;
    }
}

/// The holster attach the loadout functions run right after [`give`] (`FUN_00527030(eax = 0; char, 0, 1,
/// 0)`): [`attach`] with the dock pick.
fn stow_attach<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, weapon: Entity) -> Result<(), String> {
    attach(world, host, holder, weapon, true)
}

/// `FUN_00526C70(eax = weapon; character)`, the dock pick: the first of `weapon`'s `EquipmentDock` rows
/// ([`LoadoutHost::equipment_docks`]) whose `RemoteHardpoint` no RuntimePhysicalLink record under `character`
/// already holds (`0x526D60..0x526DB1`, [`LoadoutHost::link_hardpoints`]) and that the character's model has
/// ([`LoadoutHost::character_has_hardpoint`], `0x526EAB`); none answers `None` (`0x526EF5`).
pub fn dock_pick<H: LoadoutHost + ?Sized>(host: &mut H, holder: Entity, weapon: Entity) -> Result<Option<EquipmentDock>, String> {
    let held = host.link_hardpoints(holder)?;
    for dock in host.equipment_docks(weapon)? {
        if held.contains(&dock.remote_hardpoint) {
            continue;
        }
        if host.character_has_hardpoint(holder, dock.remote_hardpoint)? {
            return Ok(Some(dock));
        }
    }
    Ok(None)
}

/// `0x00824790` inlined: a transform copied into another takes `max_u(dst, src) + 1` as its serial.
fn copy_serial(dst: u32, src: u32) -> u32 {
    dst.max(src).wrapping_add(1)
}

/// `FUN_00527030(eax = Equipment row or 0, edi = weapon; character, 0, dock, 0)`, the weapon hung on its carrier,
/// as both loadout callers run it: the holster attach (`dock`, after [`give`]) and the hand attach of
/// [`ready_in_hand`] (Xbox `0x8228DCF8` → `FUN_8228D998(char, w, equipment, edge, 0, 0)`). Both pass 0 as the
/// last argument, so the edge's bit 0 test (`0x527071`) changes nothing and `0x526990` (`0x527090`) is never
/// reached; it is not ported. Run from the bytes on the new-game capture
/// (notes `weapons_damage/gates/run_holster_attach.py`). In the exe's order:
/// 1. The carry edge (`FUN_00649440(0xDF9510, char, w)`, `0x527066`); none is retail's null read at `0x527071`.
/// 2. The two hardpoints: with `dock`, [`dock_pick`]'s row `+0x04` / `+0x08`, or 0 / 0 for none
///    (`0x5270CE..0x5270DC`); else the weapon's [`Equipment`] `+0x0C` / `+0x10` (`0x5270C2..0x5270C8`).
/// 3. A weapon hardpoint other than 0 that [`LoadoutHost::weapon_hardpoint_frame`] finds: the record takes its
///    position and quaternion, and its serial is `copy_serial(Y, copy_serial(Y, 1))` where `Y` is the stack word
///    `[esp+0x2C]`, which `0x8231D0` has just written as the quaternion's `y` (`0x52712D..0x527158`,
///    `0x5271AB..0x5271DA`). Otherwise the identity (`0x52715C..0x527198`), whose serial is
///    `copy_serial(R, R + 1)` with `R` the same stack word, never written on this path: uninitialised stack,
///    taken as 0 (retail defect catalog 74; FILL 0 / 0xA5A5A5A5 give 2 / 0xA5A5A5A7, and the capture's Carbine
///    row holds 0x006493FF): 2.
/// 4. The edge's `+0x04` = the carrier's hardpoint (`0x5271A4`), then the RuntimePhysicalLink record
///    `{hardpoint, weapon, transform}` ([`LoadoutHost::link_insert`], `0x5271ED`).
/// 5. The weapon's render object ([`LoadoutHost::render_object`], `0x527203`): none sets the edge's
///    [`CarriedBy::NO_RENDER_OBJECT`] (`0x52720F`); one is marked ([`LoadoutHost::mark_render_object`]) when the
///    carrier's hardpoint is 0 (`0x527213..0x52721E`).
///
/// `[0x0198E180]` bit 0 is set on the way (`0x5271F2..0x5271FB`) with nothing built under it: a static-init guard
/// with no behaviour, not ported.
pub fn attach<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, weapon: Entity, dock: bool) -> Result<(), String> {
    if find_edge(world, weapon, holder).is_none() {
        return Err(format!(
            "0x00527071: FUN_00527030 reads the carry edge of {weapon:?} on {holder:?}, which FUN_00527450 did not make (no Equipment row); retail dereferences null here"
        ));
    }
    let (local, remote) = if dock {
        dock_pick(host, holder, weapon)?.map_or((0, 0), |d| (d.local_hardpoint, d.remote_hardpoint))
    } else {
        let row = world.get::<&Equipment>(weapon).map(|e| *e).map_err(|_| {
            format!("0x005270C2: the hand attach of {weapon:?} reads its Equipment row, which it has none of; retail dereferences null here")
        })?;
        (row.local_hardpoint, row.remote_hardpoint)
    };
    hang(world, host, holder, weapon, local, remote, true)
}

/// Steps 3 to 5 of [`attach`] with the two hardpoints chosen: the record, the edge's hardpoint, the link insert and the
/// render object. `flag_missing` is [`attach`]'s `0x52720F` (the edge's [`CarriedBy::NO_RENDER_OBJECT`] for a weapon with
/// no render object), which `FUN_0052A1B0`'s tail (`0x52A32E`) does not have.
fn hang<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, weapon: Entity, local: u32, remote: u32, flag_missing: bool) -> Result<(), String> {
    let frame = if local != 0 { host.weapon_hardpoint_frame(weapon, local)? } else { None };
    let child = host.key_of(weapon)?;
    let record = match frame {
        Some((position, rotation)) => {
            let y = rotation[1].to_bits();
            LinkRecord { hardpoint: remote, child, position, serial: copy_serial(y, copy_serial(y, 1)), rotation }
        }
        None => {
            // Catalog 74: `[esp+0x2C]` read unwritten (`0x527164`, `0x5271AB`), taken as 0.
            let residue = 0u32;
            LinkRecord {
                hardpoint: remote,
                child,
                position: [0.0; 3],
                serial: copy_serial(residue, residue.wrapping_add(1)),
                rotation: [0.0, 0.0, 0.0, 1.0],
            }
        }
    };
    world
        .get::<&mut CarriedBy>(weapon)
        .map_err(|_| format!("FUN_00527030: the carry edge of {weapon:?} went before 0x5271A4"))?
        .hardpoint = remote;
    host.link_insert(holder, weapon, record)?;
    match host.render_object(weapon)? {
        None if flag_missing => {
            world
                .get::<&mut CarriedBy>(weapon)
                .map_err(|_| format!("FUN_00527030: the carry edge of {weapon:?} went before 0x52720F"))?
                .flags |= CarriedBy::NO_RENDER_OBJECT;
        }
        Some(ro) if remote == 0 => host.mark_render_object(ro)?,
        _ => {}
    }
    Ok(())
}

/// `FUN_0052A1B0(edi = weapon; holder, edge)` (`jmp [0x02455B54]` -> `0x4A0C27` -> `0x52A1C2`; PROVEN bytes of the
/// mid-mission capture, `handoff/parity/ws-fixes2/follow_0x52A1B0.txt`): the equipment walk's hang of an edge that is not
/// the equipped one, and the call [`link_equipped`] makes for the primary it displaces. In the exe's order:
/// 1. an edge with bit `0x02` and not bit `0x04` (`0x52A1C2..0x52A1CA`): the detach and queued deletion of
///    `0x528130` -> `0x5E5950` ([`detach`], then [`LoadoutHost::queue_delete`]); answer 1, nothing hung (`0x52A1D1`);
/// 2. an edge that already has a hardpoint (`+0x04`) first asks `0x526990(holder, weapon, hardpoint)` (`0x52A1DE..0x52A1EB`)
///    for its dock row (a search of the relation `0xDF7988`, unread: reported once, taken as not found);
/// 3. else, or when that finds none, the dock pick `0x526C70` ([`dock_pick`], `0x52A1FD`);
/// 4. a dock row gives the weapon's local hardpoint (`+0x04`) and the carrier's (`+0x08`); its frame is the record's
///    position and quaternion (`0x688720`, `0x52A221..0x52A296`); none, or no dock row, is the identity record, and with
///    no dock row the weapon's render object takes `+0x10 |= 1` (do not draw, `0x52A2F3..0x52A332`);
/// 5. the edge's `+0x04` = the carrier's hardpoint (`0x52A33E`), the RuntimePhysicalLink record (`0x649180` on `0xDF9110`,
///    `0x52A38A`), and the owner ([`set_owner`], `0x51FEE0`, `0x52A391`); answer 1.
pub fn hang_unequipped<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, weapon: Entity) -> Result<(), String> {
    let edge = find_edge(world, weapon, holder).ok_or_else(|| format!("0x0052A1B9: FUN_0052A1B0 reads the carry edge of {weapon:?} on {holder:?}, which it does not have"))?;
    if edge.flags & CarriedBy::EXCLUDED != 0 && edge.flags & CarriedBy::BIT_04 == 0 {
        if detach(world, host, holder, weapon)? {
            host.queue_delete(weapon)?;
        }
        return Ok(());
    }
    if edge.hardpoint != 0 {
        static ANNOUNCED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !ANNOUNCED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            eprintln!("[inventory] LOG: FUN_0052A1B0 0x52A1EB: 0x526990 (the dock row of an edge that already has a hardpoint, a search of the relation 0xDF7988) is not read; {weapon:?} of {holder:?} takes the dock pick");
        }
    }
    let (local, remote) = dock_pick(host, holder, weapon)?.map_or((0, 0), |d| (d.local_hardpoint, d.remote_hardpoint));
    hang(world, host, holder, weapon, local, remote, false)?;
    let (w, h) = (host.key_of(weapon)?, host.key_of(holder)?);
    set_owner(world, &*host, weapon, w, h)
}

/// Clear every slot on `holder`'s record that still points at `weapon` — so a detached weapon cannot
/// remain "equipped".
fn clear_slots_referencing(world: &mut World, holder: Entity, weapon: Entity) {
    let Ok(mut inv) = world.get::<&mut RuntimeInventory>(holder) else { return };
    let clear = |slot: &mut Option<Entity>| {
        if *slot == Some(weapon) {
            *slot = None;
        }
    };
    let i = &mut *inv;
    clear(&mut i.equipped_primary);
    clear(&mut i.equipped_secondary);
    clear(&mut i.equipped_vehicle);
    clear(&mut i.last_primary);
    clear(&mut i.last_secondary);
    clear(&mut i.last_last_secondary);
    clear(&mut i.pending_pickup);
    clear(&mut i.weapon_in_use);
}

/// `FUN_00527730` — draw a primary into the equipped slot, demoting the current one to
/// [`last_primary`](RuntimeInventory::last_primary). Gated.
pub fn draw_primary(world: &mut World, holder: Entity, weapon: Entity) -> bool {
    let Ok(mut inv) = world.get::<&mut RuntimeInventory>(holder) else { return false };
    if !gate(&inv) {
        return false;
    }
    if inv.equipped_primary != Some(weapon) {
        inv.last_primary = inv.equipped_primary;
        inv.equipped_primary = Some(weapon);
    }
    inv.current_equip_action = inv.current_equip_action.wrapping_add(1);
    true
}

/// `FUN_00527540`/`FUN_00527670` — holster the equipped primary. Gated.
pub fn holster_primary(world: &mut World, holder: Entity) -> bool {
    let Ok(mut inv) = world.get::<&mut RuntimeInventory>(holder) else { return false };
    if !gate(&inv) {
        return false;
    }
    if let Some(w) = inv.equipped_primary.take() {
        inv.last_primary = Some(w);
    }
    true
}

/// `FUN_00527C70(character, weapon)`, the three-rung secondary carousel `+0x04 ← +0x10 ← +0x14`, from the
/// bytes `0x527C70..0x527DF7` (Xbox twin `0x8228E860`). Gated ([`gated_record`]).
/// - `weapon` already equipped (`0x527CEE`): true, nothing changes.
/// - The outgoing `old = +0x04` keeps its place only when [`LoadoutHost::can_stow`] says so (`0x527D22`);
///   its edge's bit 2 is read first (`0x527D11..0x527D17`).
/// - A weapon: `+0x10 != weapon` swaps `+0x10` / `+0x14` (`0x527D35..0x527D43`), then an empty `+0x10`
///   takes the weapon (`0x527D4C`).
/// - None, edge bit 2 clear: an empty `+0x10` takes [`LoadoutHost::pick_weapon`]`(1, 0, +0x04)`
///   (`0x527D5F..0x527D70`); bit 2 set: without a [`LoadoutHost::detonator_link`] record `+0x10` / `+0x14`
///   swap (`0x527D75..0x527D92`).
/// - `+0x10` still empty (`0x527D95`): with `old`, `+0x04` and `+0x10` swap (`0x527DA0..0x527DA9`); false.
/// - Else promote: `+0x04 = +0x10`; `+0x10 = +0x14` and `+0x14 = old` when `+0x14` was set, else
///   `+0x10 = old` (`0x527DB4..0x527DC6`); [`ready_in_hand`]`(+0x04, 1)` (`0x527DD3`);
///   `+0x04`'s [`RuntimeWeapon`] bit 4 cleared (`0x527DEC`); true.
pub fn cycle_secondary<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, weapon: Option<Entity>) -> Result<bool, String> {
    let Some(mut inv) = gated_record(world, host, holder)? else { return Ok(false) };
    if inv.equipped_secondary == weapon {
        return Ok(true);
    }
    let mut bit2 = false;
    let mut old = None;
    if let Some(cur) = inv.equipped_secondary {
        if let Some(e) = find_edge(world, cur, holder) {
            bit2 = e.flags >> 2 & 1 != 0;
        }
        if host.can_stow(holder, cur)? {
            old = Some(cur);
        }
    }
    match weapon {
        Some(w) => {
            if inv.last_secondary != Some(w) {
                std::mem::swap(&mut inv.last_secondary, &mut inv.last_last_secondary);
            }
            if inv.last_secondary.is_none() {
                inv.last_secondary = Some(w);
            }
        }
        None if !bit2 => {
            if inv.last_secondary.is_none() {
                inv.last_secondary = host.pick_weapon(holder, 1, 0, inv.equipped_secondary)?;
            }
        }
        None => {
            if !host.detonator_link(inv.last_secondary)? {
                std::mem::swap(&mut inv.last_secondary, &mut inv.last_last_secondary);
            }
        }
    }
    let Some(next) = inv.last_secondary else {
        if old.is_some() {
            inv.last_secondary = inv.equipped_secondary;
            inv.equipped_secondary = None;
        }
        store(world, holder, inv)?;
        return Ok(false);
    };
    inv.equipped_secondary = Some(next);
    match inv.last_last_secondary {
        Some(third) => {
            inv.last_secondary = Some(third);
            inv.last_last_secondary = old;
        }
        None => inv.last_secondary = old,
    }
    store(world, holder, inv)?;
    ready_in_hand(world, host, holder, next, true)?;
    clear_weapon_flag(world, next);
    Ok(true)
}

/// `FUN_005272E0(eax = weapon; character, hand)`, the weapon readied in the hand (slot `0x245F3E0` -> `0x6B8690`, PROVEN bytes,
/// `ws-fixes2/follow_0x6B8690.txt`): no Equipment row → false; the event [`EVENT_READIED`] (`0x6B86DE`), the owner (`0x51FEE0`),
/// the carry edge's bit 0 set (`0x6B8743`), and with `hand` the hand attach for a type other than 1 (`0x527030(wrec; char, edge,
/// 0, bl)`, `bl` a SecuROM value, OPEN: it only decides the detach `0x526990`); true.
pub fn ready_in_hand<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, weapon: Entity, hand: bool) -> Result<bool, String> {
    let Some(class) = equipment_type(world, weapon) else { return Ok(false) };
    host.weapon_event(weapon, EVENT_READIED, holder)?;
    set_owner(world, &*host, weapon, host.key_of(weapon)?, host.key_of(holder)?)?;
    if let Ok(mut e) = world.get::<&mut CarriedBy>(weapon) {
        if e.holder == holder {
            e.flags |= CarriedBy::EQUIPPED;
        }
    }
    if class != EquipmentType::Secondary && hand {
        attach(world, host, holder, weapon, false)?;
    }
    Ok(true)
}

/// The five keys `FUN_006F8FA0` answers for.
pub const RECONCILE_KEYS: [u32; 5] = [0x8000_52F2, 0x8000_63E7, 0x8000_52F3, 0x8000_7CCE, 0x8000_7CCC];

/// `FUN_006F8FA0(eax = key)`: whether `key` is one of [`RECONCILE_KEYS`]. The client's loadout reconcile `0x006F9260`
/// asks it of the primary it holds and of the one the host names, and treats those five apart.
#[must_use]
pub fn is_reconcile_key(key: u32) -> bool {
    RECONCILE_KEYS.contains(&key)
}

/// `FUN_00527C30(esi = character)`: the secondary weapon the character holds. A `RuntimeInventory` record (`0x5857E0` on
/// `0x017BF3D8`, `0x00527C33`) with `+0x04` set answers that weapon (`0x00527C43`–`0x00527C4D`). Otherwise
/// [`crate::switch::pick`] of class 1 ([`EquipmentType::Secondary`]), equipped, excluding the record's `+0x10` (nothing without
/// a record): `FUN_00526F30(class 1, equipped 1, excluded)` (`0x00527C51`–`0x00527C58`), the secondary counterpart of
/// [`crate::switch::held_weapon`].
pub fn held_secondary(world: &World, holder: Entity) -> Option<Entity> {
    let inv = world.get::<&RuntimeInventory>(holder).ok();
    match inv.as_ref().and_then(|i| i.equipped_secondary) {
        Some(w) => Some(w),
        None => crate::switch::pick(world, holder, EquipmentType::Secondary, true, inv.as_ref().and_then(|i| i.last_secondary)),
    }
}

/// `FUN_00527870(eax = weapon; character, hand)`, the primary drawn (`0x527870..0x527948`). Gated (the
/// record read through the split at `0x50CCDC`, `ecx = 0x017BF3D8`). No weapon: `+0x00`, else
/// [`LoadoutHost::pick_weapon`]`(0, 1, +0x0C)`, else `+0x0C`, else `pick_weapon(0, 0, +0x00)`, else return
/// (`0x5278E7..0x527922`). Then [`ready_in_hand`] (`0x52792C`); a new `+0x00` demotes the old one to
/// `+0x0C` (`0x527936..0x52793D`); `+0x2C &= !4` (`0x52793F`).
pub fn draw<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, weapon: Option<Entity>, hand: bool) -> Result<(), String> {
    let Some(inv) = gated_record(world, host, holder)? else { return Ok(()) };
    let w = match weapon.or(inv.equipped_primary) {
        Some(w) => w,
        None => match host.pick_weapon(holder, 0, 1, inv.last_primary)?.or(inv.last_primary) {
            Some(w) => w,
            None => match host.pick_weapon(holder, 0, 0, inv.equipped_primary)? {
                Some(w) => w,
                None => return Ok(()),
            },
        },
    };
    ready_in_hand(world, host, holder, w, hand)?;
    let mut inv = world.get::<&RuntimeInventory>(holder).map(|i| (*i).clone()).map_err(|_| format!("{holder:?}: its RuntimeInventory went during FUN_00527870"))?;
    if inv.equipped_primary != Some(w) {
        inv.last_primary = inv.equipped_primary;
        inv.equipped_primary = Some(w);
    }
    inv.flags.0 &= !InventoryFlags::DRAWING;
    store(world, holder, inv)
}

/// `FUN_00527A90(character, weapon)`, the primary selected (`0x527A90..0x527B49`). Gated. `weapon` already
/// in `+0x00`: nothing (`0x527B01`). No weapon: `+0x0C`, else [`LoadoutHost::pick_weapon`]`(0, 0, +0x00)`
/// (`0x527B09..0x527B1F`). An occupied `+0x00` is holstered (`FUN_00527670`, `0x527B29`); the weapon is
/// drawn (`FUN_00527870(w, char, 1)`, `0x527B3A`); `+0x00` = the weapon (`0x527B42`).
pub fn select_primary<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, weapon: Option<Entity>) -> Result<(), String> {
    let Some(inv) = gated_record(world, host, holder)? else { return Ok(()) };
    if inv.equipped_primary == weapon {
        return Ok(());
    }
    let w = match weapon {
        Some(w) => Some(w),
        None => match inv.last_primary {
            Some(w) => Some(w),
            None => host.pick_weapon(holder, 0, 0, inv.equipped_primary)?,
        },
    };
    if let Some(cur) = inv.equipped_primary {
        host.holster(holder, cur)?;
    }
    if let Some(w) = w {
        draw(world, host, holder, Some(w), true)?;
    }
    let mut inv = world.get::<&RuntimeInventory>(holder).map(|i| (*i).clone()).map_err(|_| format!("{holder:?}: its RuntimeInventory went during FUN_00527A90"))?;
    inv.equipped_primary = w;
    store(world, holder, inv)
}

/// `FUN_00527B50(esi = character; weapon, equip)`, a primary given and maybe selected (`0x527B50..0x527C20`).
/// Gated. No carry edge: [`give`], the holster attach, and with `equip` [`select_primary`]`(weapon)`
/// (`0x527BCC..0x527BF3`). An edge whose bit 0 equals `equip`: nothing (`0x527C09`); else `equip` selects the
/// weapon, and not `equip` selects none (`0x527C14..0x527C20`).
pub fn equip_primary<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, weapon: Entity, equip: bool) -> Result<(), String> {
    if gated_record(world, host, holder)?.is_none() {
        return Ok(());
    }
    match find_edge(world, weapon, holder) {
        None => {
            give(world, host, holder, weapon)?;
            stow_attach(world, host, holder, weapon)?;
            if equip {
                select_primary(world, host, holder, Some(weapon))?;
            }
            Ok(())
        }
        Some(e) if e.is_equipped() == equip => Ok(()),
        Some(_) => select_primary(world, host, holder, equip.then_some(weapon)),
    }
}

/// Not `FUN_0052A3B0` (that is [`link_equipped`]): a push of a new secondary down the carousel, `[+0x14] = [+0x04];
/// [+0x04] = new`, gated. No exe function is attributed to it.
pub fn push_down_secondary(world: &mut World, holder: Entity, weapon: Entity) -> bool {
    let Ok(mut inv) = world.get::<&mut RuntimeInventory>(holder) else { return false };
    if !gate(&inv) {
        return false;
    }
    inv.last_last_secondary = inv.equipped_secondary;
    inv.equipped_secondary = Some(weapon);
    true
}

/// `FUN_0052A3B0(holder, weapon, edge)` (called by the equipment walk `0x667357`, and `0x529ECF` / `0x529F58`): the weapon
/// an edge with bit 0 carries is put in the slot its [`Equipment`] type names and hung from the carrier. Gated
/// ([`gated_record`], the block `0x52A3C0..0x52A40F`); no Equipment row is retail's null read at `0x52A41C`.
/// - Primary (type 0, `0x52A41F`): an occupied `+0x00` other than `weapon` has its edge's bit 0 and `+0x04` cleared, the
///   call `FUN_0052A1B0(holder, edge)` (not read: logged once) and `+0x0C` = `+0x00`; an occupied `+0x00` with no edge is
///   cleared; `+0x00` = `weapon`.
/// - Secondary (type 1, `0x52A4A0`): the edge of an occupied `+0x04` other than `weapon` loses bit 0; with the new edge's
///   bit 1 clear `+0x10` = `+0x04`, else `+0x14` = `+0x04`; `+0x04` = `weapon`.
/// - The edge's bit 0 is set (`0x52A4DB`).
/// - The hang (`0x52A4E4..0x52A5AA`, the tail of [`attach`]'s shape): the Equipment row's `+0x10` remote hardpoint 0 marks
///   the weapon's render object (`or word [obj+0x10], 1`, no flag on the edge); else its `+0x0C` local hardpoint's frame
///   ([`LoadoutHost::weapon_hardpoint_frame`]) is the record's position and quaternion. Then the physics notify, the
///   edge's `+0x04` = the remote hardpoint, the RuntimePhysicalLink record ([`LoadoutHost::link_insert`]), the owner
///   ([`set_owner`]) and the weapon event [`EVENT_READIED`] (`0x78B68F3B`). The record's serial follows [`attach`] (INFERRED
///   equal: both tails read the stack word `[esp+..]` the same way, catalog 74). True.
pub fn link_equipped<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, weapon: Entity) -> Result<bool, String> {
    let Some(mut inv) = gated_record(world, host, holder)? else { return Ok(false) };
    let eq = world
        .get::<&Equipment>(weapon)
        .map(|e| *e)
        .map_err(|_| format!("0x0052A41C: FUN_0052A3B0 reads the Equipment row of {weapon:?}, which it has none of; retail dereferences null here"))?;
    let edge = find_edge(world, weapon, holder).ok_or_else(|| format!("0x0052A4DB: FUN_0052A3B0 reads the carry edge of {weapon:?} on {holder:?}, which it does not have"))?;
    let set_edge = |world: &mut World, w: Entity, f: &dyn Fn(&mut CarriedBy)| {
        if let Ok(mut e) = world.get::<&mut CarriedBy>(w) {
            f(&mut e);
        }
    };
    match eq.class {
        EquipmentType::Primary => {
            if let Some(old) = inv.equipped_primary.filter(|&o| o != weapon) {
                if find_edge(world, old, holder).is_none() {
                    inv.equipped_primary = None;
                } else {
                    set_edge(world, old, &|e| {
                        e.flags &= !CarriedBy::EQUIPPED;
                        e.hardpoint = 0;
                    });
                    // The call reads the record's slots (its flagged path detaches): the record as it stands goes in first.
                    store(world, holder, inv)?;
                    hang_unequipped(world, host, holder, old)?;
                    inv = world.get::<&RuntimeInventory>(holder).map(|i| (*i).clone()).map_err(|_| format!("{holder:?}: its RuntimeInventory went during FUN_0052A3B0"))?;
                    inv.last_primary = inv.equipped_primary;
                }
            }
            inv.equipped_primary = Some(weapon);
        }
        EquipmentType::Secondary => {
            if let Some(cur) = inv.equipped_secondary.filter(|&c| c != weapon) {
                if find_edge(world, cur, holder).is_some() {
                    set_edge(world, cur, &|e| e.flags &= !CarriedBy::EQUIPPED);
                }
            }
            if edge.flags & CarriedBy::EXCLUDED == 0 {
                inv.last_secondary = inv.equipped_secondary;
            } else {
                inv.last_last_secondary = inv.equipped_secondary;
            }
            inv.equipped_secondary = Some(weapon);
        }
    }
    store(world, holder, inv)?;
    set_edge(world, weapon, &|e| e.flags |= CarriedBy::EQUIPPED);
    let remote = eq.remote_hardpoint;
    let frame = if remote == 0 {
        if let Some(ro) = host.render_object(weapon)? {
            host.mark_render_object(ro)?;
        }
        None
    } else {
        host.weapon_hardpoint_frame(weapon, eq.local_hardpoint)?
    };
    let child = host.key_of(weapon)?;
    let record = match frame {
        Some((position, rotation)) => {
            let y = rotation[1].to_bits();
            LinkRecord { hardpoint: remote, child, position, serial: copy_serial(y, copy_serial(y, 1)), rotation }
        }
        None => {
            let residue = 0u32;
            LinkRecord { hardpoint: remote, child, position: [0.0; 3], serial: copy_serial(residue, residue.wrapping_add(1)), rotation: [0.0, 0.0, 0.0, 1.0] }
        }
    };
    host.physics_notify(weapon)?;
    set_edge(world, weapon, &|e| e.hardpoint = remote);
    host.link_insert(holder, weapon, record)?;
    set_owner(world, &*host, weapon, child, host.key_of(holder)?)?;
    host.weapon_event(weapon, EVENT_READIED, holder)?;
    Ok(true)
}

/// `Human.Inventory.EquipWeapon(uChar, uWeapon)` `0x005BF4E0` — equip a carried weapon into the slot its
/// **own** `Equipment` class selects. Gated. Pushes a boolean to Lua.
/// ⚠ The secondary path is **`FUN_00527C70`** (the rotation), not `FUN_0052A3B0` (the push-down) —
/// §4.7. They differ: the rotation carries the outgoing weapon into `+0x10`, while the push-down only
/// touches `+0x04`/`+0x14` and so drops the current `last_secondary` on the floor. An earlier revision
/// routed here to the push-down, and its own test comment recorded the symptom ("`a` fell out of the
/// carousel") without recognising it as the bug.
pub fn equip<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, weapon: Entity) -> Result<bool, String> {
    if find_edge(world, weapon, holder).is_none() {
        return Ok(false);
    }
    match class_of(world, weapon) {
        EquipmentType::Primary => Ok(draw_primary(world, holder, weapon)),
        EquipmentType::Secondary => cycle_secondary(world, host, holder, Some(weapon)),
    }
}

/// `Human.Inventory.DropWeapon(uChar, uWeapon)` `0x005BF420` — detach and clear any slot holding it.
/// Pushes a boolean.
///
/// The `mrxshootinggallery` sequence `GetPrimaryWeapon → Drop → GetPrimaryWeapon` still yields a
/// weapon — but **not because `Drop` promotes anything**. §4.6/§8.3 explain it by `GetPrimaryWeapon`'s
/// own fallback to `+0x0C`: the drop clears `+0x00`, and the *getter* reads `+0x0C`.
///
/// An earlier revision here wrote the promotion explicitly, which additionally **consumed** `+0x0C`.
/// Retail leaves it, so a second drop behaved differently. Clearing the slots is all this does.
pub fn drop_weapon(world: &mut World, holder: Entity, weapon: Entity) -> bool {
    if find_edge(world, weapon, holder).is_none() {
        return false;
    }
    {
        let Ok(inv) = world.get::<&RuntimeInventory>(holder) else { return false };
        if !gate(&inv) {
            return false;
        }
    }
    let _ = world.remove_one::<CarriedBy>(weapon);
    clear_slots_referencing(world, holder, weapon);
    true
}

/// `Human.Inventory.GetPrimaryWeapon(uChar)` `0x005BE9B0` — equipped primary, falling back to
/// `+0x0C`.
pub fn primary_weapon(world: &World, holder: Entity) -> Option<Entity> {
    let inv = world.get::<&RuntimeInventory>(holder).ok()?;
    inv.equipped_primary.or(inv.last_primary)
}

/// `Human.Inventory.GetSecondaryWeapon(uChar)` `0x005BEB30` — equipped secondary, falling back to
/// `+0x10`.
pub fn secondary_weapon(world: &World, holder: Entity) -> Option<Entity> {
    let inv = world.get::<&RuntimeInventory>(holder).ok()?;
    inv.equipped_secondary.or(inv.last_secondary)
}

/// `Human.Inventory.GetVehicleWeapon(uChar)` `0x005BECB0` — `+0x08`, **no fallback**. Retail also
/// returns nil when it is 0.
pub fn vehicle_weapon(world: &World, holder: Entity) -> Option<Entity> {
    world.get::<&RuntimeInventory>(holder).ok()?.equipped_vehicle
}

/// `Human.Inventory.GetAllWeapons(uChar [, bExcludeFlagged])` `0x005BED60` — **one** array table:
/// primaries (equipped first), then secondaries (equipped first). Capped at [`MAX_PER_CLASS`] per class.
///
/// ⚠ **One table, not two.** An earlier revision of this function returned `(primaries, secondaries)`
/// as two Lua values, and its comment asserted that was required. That is the opposite of the oracle:
/// §4.4 reads the epilogue as `FUN_005A1270(N, &L)` = `lua_createtable` + N × `rawseti` counting down,
/// then **`return 1`** (`mov eax,1` at `0x005BF14E`) — a single array. §7.3 says the same from the Lua
/// side (`local tEquipment = Human.Inventory.GetAllWeapons(uCharGuid, true)`, a single-value
/// assignment, iterated with `pairs`). Returning two values made every shipped consumer — `mrxplayer`'s
/// save/restore and all five PMC `tP1Weapons = GetAllWeapons(...)` → `SetAllWeapons(...)` round
/// trips — silently drop the secondaries.
///
/// §10 item 6's "pairs the two result tables positionally" refers to the tables from the **two calls**
/// (`mrxplayer.lua:666` and `:702`), not to two returns from one call.
///
/// Ordering is still load-bearing: push order becomes array order, so equipped-first is what makes the
/// positional save/restore line up.
///
/// `exclude_flagged` drops edges carrying the **exclude** bit `0x02`
/// ([`CarriedBy::EXCLUDED`], `0x005BEE8F`) — *not* the equipped bit, which an earlier revision had
/// confused it with.
pub fn get_all(world: &World, holder: Entity, exclude_flagged: bool) -> Vec<Entity> {
    let equipped_primary = world.get::<&RuntimeInventory>(holder).ok().and_then(|i| i.equipped_primary);
    let equipped_secondary =
        world.get::<&RuntimeInventory>(holder).ok().and_then(|i| i.equipped_secondary);

    let (mut prim, mut sec) = (Vec::new(), Vec::new());
    for (w, edge) in carried(world, holder) {
        if exclude_flagged && edge.is_excluded() {
            continue;
        }
        match class_of(world, w) {
            EquipmentType::Primary => prim.push(w),
            EquipmentType::Secondary => sec.push(w),
        }
    }
    // Equipped first, order otherwise preserved.
    let hoist = |v: &mut Vec<Entity>, first: Option<Entity>| {
        if let Some(f) = first {
            if let Some(i) = v.iter().position(|&w| w == f) {
                let w = v.remove(i);
                v.insert(0, w);
            }
        }
    };
    hoist(&mut prim, equipped_primary);
    hoist(&mut sec, equipped_secondary);
    prim.truncate(MAX_PER_CLASS);
    sec.truncate(MAX_PER_CLASS);
    prim.extend(sec);
    prim
}

/// `FUN_005283F0(eax = character; P0, P1, S0, S1)`, the loadout applied (`0x5283F0..0x528558`). **The gated
/// call**, one level below `SetAllWeapons`: no record, locked, or the mounted-weapon gate → false
/// (`0x528409..0x528465`).
/// - `P0` → [`equip_primary`]`(P0, 1)` (`0x528474`), `P1` → `equip_primary(P1, 0)` (`0x528487`).
/// - `S0`, with the record still there (`0x52849A`): no carry edge → [`give`], the holster attach and
///   [`cycle_secondary`]`(S0)` (`0x5284B7..0x5284D1`); an edge with bit 0 clear → `cycle_secondary(S0)`
///   (`0x5284EB`); bit 0 set → nothing.
/// - `S1`, with the record there (`0x528502`): no edge → `give` and the holster attach, and return true
///   (`0x52851F..0x528538`); an edge with bit 0 set → `cycle_secondary(None)` (`0x528549`).
/// - True.
pub fn apply_loadout<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, [p0, p1, s0, s1]: [Option<Entity>; 4]) -> Result<bool, String> {
    if gated_record(world, host, holder)?.is_none() {
        return Ok(false);
    }
    if let Some(w) = p0 {
        equip_primary(world, host, holder, w, true)?;
    }
    if let Some(w) = p1 {
        equip_primary(world, host, holder, w, false)?;
    }
    let has_record = |world: &World| world.get::<&RuntimeInventory>(holder).is_ok();
    if let Some(w) = s0.filter(|_| has_record(world)) {
        match find_edge(world, w, holder) {
            None => {
                give(world, host, holder, w)?;
                stow_attach(world, host, holder, w)?;
                cycle_secondary(world, host, holder, Some(w))?;
            }
            Some(e) if !e.is_equipped() => {
                cycle_secondary(world, host, holder, Some(w))?;
            }
            Some(_) => {}
        }
    }
    if let Some(w) = s1.filter(|_| has_record(world)) {
        match find_edge(world, w, holder) {
            None => {
                give(world, host, holder, w)?;
                stow_attach(world, host, holder, w)?;
                return Ok(true);
            }
            Some(e) if e.is_equipped() => {
                cycle_secondary(world, host, holder, None)?;
            }
            Some(_) => {}
        }
    }
    Ok(true)
}

/// `FUN_00527E70(character)`, the slots rebuilt from the carry edges. Its PC body is VM (slot `0x24590C0` →
/// `0x024E4B70` → `0x01AAFF10`); this follows the Xbox twin `0x8228EB50`: with a record (no lock gate, Xbox
/// `FUN_8228D3D8(char, 0, 0)`), `+0x00`, `+0x0C`, `+0x04`, `+0x10`, `+0x14` are zeroed, then for each carried
/// weapon with an Equipment row: type 0 with edge bit 0 → `+0x00`, else into an empty `+0x0C`; any other type
/// with bit 0 → `+0x04`, else into an empty `+0x10`, else an empty `+0x14`. A weapon without a row is passed
/// over. The edges are walked in carry order (INFERRED: the by-parent index order of `0xDF9510` is not read).
pub fn rebuild_slots(world: &mut World, holder: Entity) {
    let mut slots = [None::<Entity>; 5];
    let [p, s, lp, ls, lls] = &mut slots;
    for (w, edge) in carried(world, holder) {
        let Some(class) = equipment_type(world, w) else { continue };
        match (class, edge.is_equipped()) {
            (EquipmentType::Primary, true) => *p = Some(w),
            (EquipmentType::Primary, false) => {
                if lp.is_none() {
                    *lp = Some(w);
                }
            }
            (EquipmentType::Secondary, true) => *s = Some(w),
            (EquipmentType::Secondary, false) => {
                if ls.is_none() {
                    *ls = Some(w);
                } else if lls.is_none() {
                    *lls = Some(w);
                }
            }
        }
    }
    if let Ok(mut inv) = world.get::<&mut RuntimeInventory>(holder) {
        [inv.equipped_primary, inv.equipped_secondary, inv.last_primary, inv.last_secondary, inv.last_last_secondary] = slots;
    }
}

/// `Human.Inventory.SetAllWeapons(uChar, …)` `0x005BF160` after its argument buckets, given the four
/// instances `FUN_006F8EF0` hands `FUN_005283F0`: a record with `+0x20` dismounts it (`0x5BF374`,
/// [`LoadoutHost::dismount`]); every carried weapon is detached and queued for destruction ([`destroy_all_weapons`],
/// `FUN_00528170` at `0x5BF391`); the loadout is applied ([`apply_loadout`]); the slots are rebuilt ([`rebuild_slots`],
/// `0x5BF3B1`). Answers the apply's boolean, which the cfunc pushes (`0x5BF3AE`). `slots` is `None` when
/// `FUN_006F8EF0`'s GetTransform of the character fails (`0x6F8F1F`): it returns that `al` (0) without spawning or
/// applying, and the rebuild still runs.
///
/// The destroy is a **deferred queue push**: the old instances stay until the delete queue's consumer
/// (`FUN_004F2BB0`, `0x004C9B7D`) takes their records. A weapon the apply gives back meanwhile (the shipped
/// snapshot-then-restore, `GetAllWeapons` → `SetAllWeapons`) is still queued, and the consumer destroys it then.
/// Note `SetAllWeapons` itself is **not** gated — [`apply_loadout`] is, one call deeper.
pub fn set_all_weapons<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, slots: Option<[Option<Entity>; 4]>) -> Result<bool, String> {
    let mounted = world.get::<&RuntimeInventory>(holder).ok().and_then(|i| i.weapon_in_use);
    if let Some(m) = mounted {
        host.dismount(world, m)?;
    }
    destroy_all_weapons(world, host, holder)?;
    let applied = match slots {
        Some(slots) => apply_loadout(world, host, holder, slots)?,
        None => false,
    };
    rebuild_slots(world, holder);
    Ok(applied)
}

/// `FUN_00667210`, the complete (`+0x18`) of the `EquipmentLink` listener (vtable `0xBCC4D4`, registered at
/// `0x671411`): the `RuntimeInventory` record of `holder`. The listener's begin and deactivate are `ret 4`
/// (`0x848E30`), so the record outlives a deactivation and the next complete finds it.
/// 1. No record (`0x667233`): a new record, its eleven dwords `+0x00..+0x28` zero (`0x66724A..0x667272`).
///    Its flags dword `+0x2C` is the stack's: only `& 0xE0` on its low byte is written (`0x66723A`), so
///    bits 0..4 are 0 and bits 5..31 are uninitialised stack (the mid-mission capture holds `0x006686E0`
///    in 76 of its 78 records, the new-game capture's one record `0x1FFDC7C0`). The port writes 0 there.
/// 2. A record (`0x6672AD`): flags `&= !7` on the low byte, `+0x00..+0x24` zero, and `+0x28` = 1 when
///    the record is locked (`+0x2C & 8`), else 3 (`0x6672B1..0x6672E5`).
/// 3. Then the walk of the holder's `0xDF9510` children (`FUN_006499F0`, `0x6672F6..0x6673B8`) and `FUN_00527E70`
///    ([`rebuild_slots`], `0x6673E9`). Per edge the walk calls, for an edge with bit 0 (`0x66734B`),
///    `FUN_0052A3B0(holder, weapon, edge)` and, when that answers 0, clears bit 0 (`0x667366`) and calls
///    `FUN_0052A1B0(holder, edge)`; for an edge without it, `FUN_0052A1B0(holder, edge)` and, with the local byte
///    `[esp+0x13]`, the weapon's render object's `+0x10` mark (`0x6673A3`). **LOG**: `FUN_0052A3B0` /
///    `FUN_0052A1B0` are the weapons stream's and not ported, and the walk's branches follow their answers, so a
///    holder that carries anything gets one stderr line naming the walk and its children, and the edges stay as they
///    are; `FUN_00527E70` then runs. With nothing carried, `FUN_00527E70` writes zero over slots that are zero
///    already (`+0x00/+0x04/+0x0C/+0x10/+0x14`, the Xbox body `0x8228EB50`).
pub fn equipment_link_complete(world: &mut World, holder: Entity) -> Result<(), String> {
    reset_record(world, holder)?;
    let children = carried(world, holder);
    if !children.is_empty() {
        let edges: Vec<(Entity, u32)> = children.iter().map(|(w, e)| (*w, e.flags)).collect();
        eprintln!(
            "[inventory] LOG: FUN_00667210 0x6672F6 the walk of {holder:?}'s 0xDF9510 children (FUN_0052A3B0 / FUN_0052A1B0, \
             weapons stream, not ported): {} edges (weapon, flags) {edges:?} stay as they are",
            edges.len()
        );
    }
    rebuild_slots(world, holder);
    Ok(())
}

/// Steps 1 and 2 of [`equipment_link_complete`]: the holder's `RuntimeInventory` made or reset. Answers whether the
/// record it found had `+0x28` = 1 (`bVar5`, `0x66729F`), which the walk's edges without bit 0 read (`0x66736E`); a new
/// record answers false.
fn reset_record(world: &mut World, holder: Entity) -> Result<bool, String> {
    let mut was_locked_view = false;
    let reset = world.get::<&mut RuntimeInventory>(holder).map(|mut inv| {
        was_locked_view = inv.weapon_visibility.0 == 1;
        let flags = inv.flags.0 & !7;
        *inv = RuntimeInventory {
            weapon_visibility: crate::components::WeaponVisibility(if flags & InventoryFlags::LOCKED != 0 { 1 } else { 3 }),
            flags: InventoryFlags(flags),
            ..RuntimeInventory::default()
        };
    });
    if reset.is_err() {
        world
            .insert_one(holder, RuntimeInventory::default())
            .map_err(|_| format!("FUN_00667210: the holder {holder:?} is not in the world"))?;
    }
    Ok(was_locked_view)
}

/// [`equipment_link_complete`] with the walk run (`0x6672F6..0x6673B8`) over `host`: each `0xDF9510` child of `holder`, in
/// the carry order, reading its edge as the walk reaches it (an earlier child's [`link_equipped`] can clear a later
/// edge's bit 0). An edge with bit 0 (`0x66734B`): [`link_equipped`] (`FUN_0052A3B0`); when it answers false, bit 0 is
/// cleared (`0x667366`) and `FUN_0052A1B0(holder, edge)` is called ([`hang_unequipped`]). An edge
/// without it: `FUN_0052A1B0`, and, when the record it found had `+0x28` = 1, the weapon's render object's `+0x10`
/// bit 0 is set (`0x6673A3`; INFERRED: `FUN_00649C60` takes the child key the edge names, in a register the decomp
/// drops). Then [`rebuild_slots`] (`0x6673E9`).
pub fn equipment_link_complete_with<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity) -> Result<(), String> {
    let was_locked_view = reset_record(world, holder)?;
    for (weapon, _) in carried(world, holder) {
        let Some(edge) = find_edge(world, weapon, holder) else { continue };
        if edge.flags & CarriedBy::EQUIPPED == 0 {
            hang_unequipped(world, host, holder, weapon)?;
            if was_locked_view {
                if let Some(ro) = host.render_object(weapon)? {
                    host.mark_render_object(ro)?;
                }
            }
        } else if !link_equipped(world, host, holder, weapon)? {
            if let Ok(mut e) = world.get::<&mut CarriedBy>(weapon) {
                e.flags &= !CarriedBy::EQUIPPED;
            }
            hang_unequipped(world, host, holder, weapon)?;
        }
    }
    rebuild_slots(world, holder);
    Ok(())
}

/// `FUN_00649180(&0xDF9510, holder, weapon, weapon, &{weapon, hardpoint, flags})`: the carry edge
/// ([`CarriedBy`], the one store of `RuntimeEquipmentLink`). The container (flags `0x0B`, `+4` id `0xFFFF`, no listener:
/// its `+0x74` is 0 in the mid-mission and new-game captures) keeps one row per (owner, sub-key); the sub-key is the
/// weapon, so a weapon already under `holder` has its record (`hardpoint`, `flags`) rewritten and keeps its place in
/// the carry order; a new edge goes last. The store holds one holder per weapon: a weapon carried by another holder is
/// an error naming it (the container would hold both rows; no ported caller makes the second).
pub fn equipment_link_insert(world: &mut World, holder: Entity, weapon: Entity, hardpoint: u32, flags: u32) -> Result<(), String> {
    let seq = match world.get::<&CarriedBy>(weapon).ok().map(|e| *e) {
        Some(e) if e.holder == holder => e.seq,
        Some(e) => {
            return Err(format!(
                "FUN_00649180 (0xDF9510, {holder:?}, {weapon:?}): the weapon is carried by {:?} too; CarriedBy holds one holder per weapon",
                e.holder
            ))
        }
        None => next_seq(world, holder),
    };
    world
        .insert_one(weapon, CarriedBy { holder, flags, seq, hardpoint })
        .map_err(|_| format!("FUN_00649180 (0xDF9510, {holder:?}, {weapon:?}): the weapon is not in the world"))
}

/// `FUN_00528170(character)` (`jmp [0x02459DE8]`, the body `.securom 0x02487980` in both captures): the
/// destroy-all `Human.Inventory.DestroyAllWeapons` (`0x005BF630`) and `SetAllWeapons` (`0x005BF391`) call. A
/// snapshot of the weapons `holder` carries (the `0xDF9510` cursor `FUN_006499F0(.., 0, 1)`, `0x02487994..0x024879FA`),
/// then for each, in that order, the detach [`detach`] (`FUN_005280A0`, `0x02487A11`) and, when it answers true, the
/// record `{weapon, 0, 0, 0, 0}` into the delete queue ([`LoadoutHost::queue_delete`], `0x02487A4B`). Answers 1
/// (`0x02487AB0`), which neither caller reads.
///
/// Gate: `handoff/parity/ws-vehicles39/gen_destroy_all.py` runs it from the mid-mission and new-game captures'
/// bytes (`da_MM.txt`, `da_NG.txt`). Departure: the snapshot takes the carry order where the exe's cursor walks index
/// 1's buckets (step 38: equal on every new-game owner, differing on 156 of the mid-mission capture's owners after
/// erases); the order decides only the order of the queue's records.
pub fn destroy_all_weapons<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity) -> Result<(), String> {
    let held: Vec<Entity> = carried(world, holder).into_iter().map(|(w, _)| w).collect();
    for w in held {
        if detach(world, host, holder, w)? {
            host.queue_delete(w)?;
        }
    }
    Ok(())
}

/// `FUN_005280A0(eax = weapon; character)` (`jmp [0x0245F1C4]`, `0x0061A8E0` in both captures), the detach the
/// destroy-all and the drop `FUN_00528250` call per weapon:
/// 1. no `RuntimeInventory` record for `holder` (`0x5857E0` on `0x17BF3D8`, `0x0061A914`) or a locked one
///    (`+0x2C & 8`, `0x0061A918`): false, nothing changed;
/// 2. the first slot of `+0x00`, `+0x0C`, `+0x04`, `+0x10`, `+0x14` that holds `weapon` is cleared (`0x0061A91E..0x0061A949`),
///    and `+0x20` too when it holds it (`0x0061A94C`);
/// 3. [`LoadoutHost::weapon_reaction`] with [`REACTION_RELEASED`] (`0x0061A954..0x0061A977`);
/// 4. the release [`release`] (`FUN_00527380`, `0x0061A993`), whose answer is not read;
/// 5. true (`0x0061A9A9`).
pub fn detach<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, weapon: Entity) -> Result<bool, String> {
    let Ok(mut inv) = world.get::<&RuntimeInventory>(holder).map(|i| (*i).clone()) else { return Ok(false) };
    if !gate(&inv) {
        return Ok(false);
    }
    let w = Some(weapon);
    if inv.equipped_primary == w {
        inv.equipped_primary = None;
    } else if inv.last_primary == w {
        inv.last_primary = None;
    } else if inv.equipped_secondary == w {
        inv.equipped_secondary = None;
    } else if inv.last_secondary == w {
        inv.last_secondary = None;
    } else if inv.last_last_secondary == w {
        inv.last_last_secondary = None;
    }
    if inv.weapon_in_use == w {
        inv.weapon_in_use = None;
    }
    store(world, holder, inv)?;
    host.weapon_reaction(REACTION_RELEASED, holder, weapon)?;
    release(world, host, holder, weapon)?;
    Ok(true)
}

/// `FUN_00527380(character)` with `edi` = the weapon, the release:
/// 1. no Equipment row for `weapon` (`0x5857E0` on `0x17BCDB8`, `0x005273AC`): false;
/// 2. the weapon event `{weapon, `[`EVENT_RELEASED`]`, 0, character}` (`FUN_00520DB0`, `0x005273CE`);
/// 3. the owner [`set_owner`]`(weapon, 0)` (`FUN_0051FEE0`, `0x005273D6`);
/// 4. an Equipment TYPE of 1 (`0x005273E4`) with a carry edge (`FUN_00649440` on `0xDF9510`, `0x005273F1`) takes that
///    edge's flags bit 1 (`0x005273FA..0x005273FF`); TYPE 1 is [`EquipmentType::Secondary`], `EquipmentTypeEnum`'s
///    only other member (a modded TYPE above 1, which the exe's `== 1` test refuses, reads as Secondary here too);
/// 5. the carry edge (`0xDF9510`, no listener) and the RuntimePhysicalLink row ([`LoadoutHost::link_erase`]) under
///    `holder` are erased through each container's vtable `+0x70` (`0x006445C0`, `0x00527412` / `0x00527424`);
/// 6. with that bit, `FUN_004F2A00(weapon, 0)` ([`LoadoutHost::queue_delete`], `0x0052742E`);
/// 7. true.
pub fn release<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, weapon: Entity) -> Result<bool, String> {
    let Some(class) = equipment_type(world, weapon) else { return Ok(false) };
    host.weapon_event(weapon, EVENT_RELEASED, holder)?;
    let key = host.key_of(weapon)?;
    set_owner(world, &*host, weapon, key, 0)?;
    let edge = find_edge(world, weapon, holder);
    let queue = class == EquipmentType::Secondary && edge.is_some_and(|e| e.flags >> 1 & 1 != 0);
    if edge.is_some() {
        world.remove_one::<CarriedBy>(weapon).map_err(|e| format!("0x00527412 (0xDF9510, {holder:?}, {weapon:?}): {e}"))?;
    }
    host.link_erase(holder, weapon)?;
    if queue {
        host.queue_delete(weapon)?;
    }
    Ok(true)
}

/// `[0x00B92874]` = 2.0 (the mid-mission dump): the vertical speed a dropped weapon's body is given (`0x5282E9..0x5282FB`).
pub const DROP_KICK: f32 = 2.0;
/// `[0x00DFDCA4]` = -0.5 (the mid-mission dump): the factor of a dropped weapon's reserve (`0x528399`).
const DROP_RESERVE_FACTOR: f32 = -0.5;

/// What `FUN_00528250` reads and writes beyond the loadout: the weapon's physics actor, its scene and render records, the
/// holder's Ai record and the weapon's `WeaponProjectileBase`.
pub trait DropHost: LoadoutHost {
    /// `0x528289..0x5282FB`: the weapon's PhysicsActor (`FUN_00432740`) put back in the Havok world at the weapon's transform
    /// with the linear velocity `velocity` (`(0, `[`DROP_KICK`]`, 0)`); a weapon with no actor does nothing. When the holder
    /// has a live ragdoll the exe first calls `0x4336D0` with it (the weapon's bodies and the ragdoll's).
    fn physics_dropped(&mut self, world: &World, holder: Entity, weapon: Entity, velocity: [f32; 3]) -> Result<(), String>;
    /// `0x528315..0x528325`: `SceneObject` (`0x017C02D8`) of the weapon, `+0x1A |= 2`.
    fn scene_object_dropped(&mut self, weapon: Entity) -> Result<(), String>;
    /// `and word [render_object + 0x10], 0xFFFE` (`0x528359`) on the node the record `FUN_00649C60` found names.
    fn unmark_render_object(&mut self, render_object: u32) -> Result<(), String>;
    /// The primary branch's `[0x0198E180] |= 1` (`0x528347`).
    fn primary_dropped_latch(&mut self) -> Result<(), String>;
    /// `Ai` (`0x017BD1C8`) of the character has a record (`0x528373`).
    fn has_ai_record(&self, character: Entity) -> Result<bool, String>;
    /// `WeaponProjectileBase` (`0x017BC778`) of the weapon: `+0x1E` as the signed word `movsx` reads (`0x528391`); `None` for no record.
    fn max_ammo_reserve(&self, weapon: Entity) -> Result<Option<i16>, String>;
}

/// `FUN_00528250(character, weapon)`, the native `Human.Inventory.DropWeapon` and the dead man's drop of `FUN_0051C200`
/// (`0x51C7AB..0x51C7D1`): 1. the detach [`detach`] (`FUN_005280A0`; false ends it); 2. the weapon's body put back in the
/// world and kicked ([`DropHost::physics_dropped`]); 3. `FUN_0051DFA0(weapon, -1.0, 0)` ([`LoadoutHost::dismount`]);
/// 4. `SceneObject +0x1A |= 2`; 5. a primary (Equipment TYPE 0): the latch `[0x198E180]`, and its render object's
/// `+0x10` bit 0 cleared; 6. with a RuntimeWeapon row, an Ai record on the character and a `WeaponProjectileBase` row,
/// `RuntimeWeapon +0x24` (the reserve magazines) := `-floor(MaxAmmoReserve * -0.5)` truncated, as the exe computes it.
/// Answers whether the detach went through.
pub fn drop_native<H: DropHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, weapon: Entity) -> Result<bool, String> {
    if !detach(world, host, holder, weapon)? {
        return Ok(false);
    }
    host.physics_dropped(world, holder, weapon, [0.0, DROP_KICK, 0.0])?;
    host.dismount(world, weapon)?;
    host.scene_object_dropped(weapon)?;
    if equipment_type(world, weapon) == Some(EquipmentType::Primary) {
        host.primary_dropped_latch()?;
        if let Some(ro) = host.render_object(weapon)? {
            host.unmark_render_object(ro)?;
        }
    }
    if world.get::<&RuntimeWeapon>(weapon).is_ok() && host.has_ai_record(holder)? {
        if let Some(max) = host.max_ammo_reserve(weapon)? {
            let reserve = (-(f32::from(max) * DROP_RESERVE_FACTOR).floor()) as i32 as u16;
            if let Ok(mut rw) = world.get::<&mut RuntimeWeapon>(weapon) {
                rw.reserve = reserve;
            }
        }
    }
    Ok(true)
}

/// `Human.Inventory.ReloadAll(uChar, bSomething)` `0x005BF6B0`.
///
/// ⚠ **Argument 2 is required**: retail bails when it is absent, and the two shipped DLC call sites were
/// written against that. `None` here is that bail — the binding pushes `nil`.
pub fn reload_all(world: &mut World, holder: Entity, arg2: Option<bool>) -> Option<bool> {
    arg2?;
    let inv = world.get::<&RuntimeInventory>(holder).ok()?;
    if !gate(&inv) {
        return Some(false);
    }
    Some(true)
}

/// `Human.EnableWeapons` / `DisableWeapons` — `FUN_005BE050`.
///
/// Returns `None` (→ Lua nil) for a character with no `RuntimeInventory`, matching retail.
///
/// **`EnableWeapons` is not a pure flag clear.** It also zeroes
/// [`weapon_in_use`](RuntimeInventory::weapon_in_use) (`.securom 0x0246BF5A`) and re-equips the last
/// secondary when none is equipped (`0x0246BF8F`). `DisableWeapons` holsters.
///
/// `mercs2_core::HumanState::weapons_enabled` is kept as a **one-way mirror** of the LOCKED bit, so
/// `HumanState::can_fire()` cannot silently disagree with the authoritative state.
/// `RuntimeInventory.flags::LOCKED` is authoritative; never write the mirror directly.
///
/// ⚠ An earlier revision justified the mirror by claiming `mercs2_anim`/`mercs2_ai` consume
/// `can_fire()`. They do not: `grep -rn can_fire crates/` finds only `mercs2_core` (the definition and
/// its own tests), one assertion in `mercs2_engine::spawn`, and a *locally computed* `can_fire` in
/// `mercs2_game::world` that never reads `HumanState`. The mirror is maintained so the field is not
/// wrong, not because a named consumer depends on it.
pub fn set_weapons_enabled(world: &mut World, holder: Entity, on: bool) -> Option<bool> {
    // `FUN_005BE050` **owns** the flag, so its own state transition is not subject to the gate it
    // installs. Order matters: clearing the lock first would let a concurrent path act mid-transition,
    // and setting it first would make the disable path's holster refuse itself. So the transition runs
    // against the pre-existing lock state, and the flag write lands last.
    world.get::<&RuntimeInventory>(holder).ok()?; // nil for a character with no inventory

    if on {
        let mut inv = world.get::<&mut RuntimeInventory>(holder).ok()?;
        inv.weapon_in_use = None; // off the turret (`.securom 0x0246BF5A`)
        // Re-equip the last secondary when none is equipped (`0x0246BF8F`) — done inline rather than
        // through the gated `cycle_secondary`, for the reason above.
        if inv.equipped_secondary.is_none() {
            inv.equipped_secondary = inv.last_secondary.take();
            inv.last_secondary = inv.last_last_secondary.take();
        }
        inv.flags.set_locked(false);
    } else {
        let mut inv = world.get::<&mut RuntimeInventory>(holder).ok()?;
        // Holster: the equipped primary demotes to the fallback slot rather than being discarded.
        if let Some(w) = inv.equipped_primary.take() {
            inv.last_primary = Some(w);
        }
        inv.flags.set_locked(true);
    }

    if let Ok(mut hs) = world.get::<&mut HumanState>(holder) {
        hs.weapons_enabled = on; // MIRROR — authoritative state is the LOCKED bit above.
    }
    Some(true)
}

/// `Human.SetFireLock(uChar, bLock)` → `0x529D50`: when the fire-lock bit (`+0x2C & 0x10`) changes and the lock goes
/// on with a weapon in use (`+0x20`), `release` runs on that weapon first (`0x51DFA0(weapon, [0xDFDB5C], 0)`); then
/// the bit takes `on`. `None` for a character with no `RuntimeInventory`.
pub fn set_fire_lock(
    world: &mut World,
    holder: Entity,
    on: bool,
    release: impl FnOnce(&World, Entity) -> Result<(), String>,
) -> Option<Result<(), String>> {
    let (flags, in_use) = {
        let inv = world.get::<&RuntimeInventory>(holder).ok()?;
        (inv.flags.0, inv.weapon_in_use)
    };
    if (flags & InventoryFlags::FIRE_LOCKED != 0) == on {
        return Some(Ok(()));
    }
    if let (true, Some(weapon)) = (on, in_use) {
        if let Err(e) = release(world, weapon) {
            return Some(Err(e));
        }
    }
    let mut inv = world.get::<&mut RuntimeInventory>(holder).ok()?;
    if on {
        inv.flags.0 |= InventoryFlags::FIRE_LOCKED;
    } else {
        inv.flags.0 &= !InventoryFlags::FIRE_LOCKED;
    }
    Some(Ok(()))
}

/// Gate site 2 (`FUN_0051C140`) — the weapon-visibility tick. A locked human's visibility does not
/// advance.
pub fn weapon_visibility_tick(world: &mut World, holder: Entity) -> bool {
    let Ok(inv) = world.get::<&RuntimeInventory>(holder) else { return false };
    gate(&inv)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::WeaponVisibility;

    fn human(world: &mut World) -> Entity {
        world.spawn((RuntimeInventory::default(), HumanState::default()))
    }
    fn weapon(world: &mut World, class: EquipmentType) -> Entity {
        world.spawn((Equipment { class, equipment_class: 0, equipment_name: 0, local_hardpoint: 0, remote_hardpoint: 0 },))
    }

    /// A [`LoadoutHost`] for unit tests: the calls that only notify are recorded and answer `Ok`; the ones
    /// that answer the state machine take the values set here, and an unset one is an error, so a test
    /// cannot pass through a call it did not expect.
    #[derive(Default)]
    pub(crate) struct TestHost {
        pub calls: Vec<String>,
        pub can_stow: Option<bool>,
        pub pick: Option<Option<Entity>>,
        /// (character key, player key) rows of the Players relation.
        pub players: Vec<(u32, u32)>,
        /// (key, RuntimePhysicalLink parent key).
        pub parents: Vec<(u32, u32)>,
        /// Each weapon's EquipmentDock rows in walk order; a weapon not listed has none.
        pub docks: Vec<(Entity, Vec<EquipmentDock>)>,
        /// The hardpoints the character's model answers > 0 for (`0x688770`).
        pub character_hardpoints: Vec<u32>,
        /// (weapon hardpoint, the record's position and quaternion) `0x688720` finds; any other answers 0.
        pub frames: Vec<(u32, HardpointFrame)>,
        /// The RuntimePhysicalLink rows: (owner, weapon, record), one per (owner, weapon) as the insert keeps it.
        pub links: Vec<(Entity, Entity, LinkRecord)>,
        /// (weapon, render object); a weapon not listed has none.
        pub render: Vec<(Entity, u32)>,
    }

    /// The key a test entity stands for: its id + 1, so no entity is key 0.
    pub(crate) fn key(e: Entity) -> u32 {
        e.id() + 1
    }

    impl OwnerHost for TestHost {
        fn player_of(&self, character: u32) -> Result<u32, String> {
            Ok(self.players.iter().find(|(c, _)| *c == character).map_or(0, |(_, p)| *p))
        }
        fn link_parent(&self, k: u32) -> Result<u32, String> {
            Ok(self.parents.iter().find(|(c, _)| *c == k).map_or(0, |(_, p)| *p))
        }
    }

    impl LoadoutHost for TestHost {
        fn key_of(&self, e: Entity) -> Result<u32, String> {
            Ok(key(e))
        }
        fn leave_mounted_weapon(&mut self, _: &World, mounted: Entity) -> Result<bool, String> {
            Err(format!("unexpected leave_mounted_weapon({mounted:?})"))
        }
        fn weapon_event(&mut self, weapon: Entity, hash: u32, character: Entity) -> Result<(), String> {
            self.calls.push(format!("event {weapon:?} 0x{hash:08X} {character:?}"));
            Ok(())
        }
        fn physics_notify(&mut self, weapon: Entity) -> Result<(), String> {
            self.calls.push(format!("physics {weapon:?}"));
            Ok(())
        }
        fn equipment_docks(&self, weapon: Entity) -> Result<Vec<EquipmentDock>, String> {
            Ok(self.docks.iter().find(|(w, _)| *w == weapon).map(|(_, d)| d.clone()).unwrap_or_default())
        }
        fn link_hardpoints(&self, character: Entity) -> Result<Vec<u32>, String> {
            Ok(self.links.iter().filter(|(o, _, _)| *o == character).map(|(_, _, r)| r.hardpoint).collect())
        }
        fn character_has_hardpoint(&mut self, character: Entity, hardpoint: u32) -> Result<bool, String> {
            self.calls.push(format!("has {character:?} 0x{hardpoint:08X}"));
            Ok(self.character_hardpoints.contains(&hardpoint))
        }
        fn weapon_hardpoint_frame(&mut self, weapon: Entity, hardpoint: u32) -> Result<Option<HardpointFrame>, String> {
            self.calls.push(format!("frame {weapon:?} 0x{hardpoint:08X}"));
            Ok(self.frames.iter().find(|(h, _)| *h == hardpoint).map(|(_, f)| *f))
        }
        fn link_insert(&mut self, character: Entity, weapon: Entity, record: LinkRecord) -> Result<(), String> {
            self.calls.push(format!("link {character:?} {weapon:?} 0x{:08X}", record.hardpoint));
            match self.links.iter_mut().find(|(o, w, _)| *o == character && *w == weapon) {
                Some(row) => row.2 = record,
                None => self.links.push((character, weapon, record)),
            }
            Ok(())
        }
        fn render_object(&self, weapon: Entity) -> Result<Option<u32>, String> {
            Ok(self.render.iter().find(|(w, _)| *w == weapon).map(|(_, r)| *r))
        }
        fn mark_render_object(&mut self, render_object: u32) -> Result<(), String> {
            self.calls.push(format!("mark 0x{render_object:08X}"));
            Ok(())
        }
        fn pick_weapon(&mut self, character: Entity, a: u32, b: u32, c: Option<Entity>) -> Result<Option<Entity>, String> {
            self.calls.push(format!("pick {character:?} {a} {b} {c:?}"));
            self.pick.ok_or_else(|| format!("unexpected pick_weapon({a}, {b}, {c:?})"))
        }
        fn holster(&mut self, character: Entity, weapon: Entity) -> Result<(), String> {
            Err(format!("unexpected holster({character:?}, {weapon:?})"))
        }
        fn can_stow(&mut self, character: Entity, weapon: Entity) -> Result<bool, String> {
            self.calls.push(format!("can_stow {character:?} {weapon:?}"));
            self.can_stow.ok_or_else(|| format!("unexpected can_stow({weapon:?})"))
        }
        fn detonator_link(&mut self, weapon: Option<Entity>) -> Result<bool, String> {
            Err(format!("unexpected detonator_link({weapon:?})"))
        }
        fn dismount(&mut self, _world: &mut World, mounted: Entity) -> Result<(), String> {
            self.calls.push(format!("dismount {mounted:?}"));
            Ok(())
        }
        fn weapon_reaction(&mut self, hash: u32, character: Entity, weapon: Entity) -> Result<(), String> {
            self.calls.push(format!("reaction 0x{hash:08X} {character:?} {weapon:?}"));
            Ok(())
        }
        fn link_erase(&mut self, character: Entity, weapon: Entity) -> Result<(), String> {
            self.calls.push(format!("erase {character:?} {weapon:?}"));
            self.links.retain(|(o, w, _)| !(*o == character && *w == weapon));
            Ok(())
        }
        fn queue_delete(&mut self, weapon: Entity) -> Result<(), String> {
            self.calls.push(format!("queue {weapon:?}"));
            Ok(())
        }
    }

    impl DropHost for TestHost {
        fn physics_dropped(&mut self, _: &World, holder: Entity, weapon: Entity, velocity: [f32; 3]) -> Result<(), String> {
            self.calls.push(format!("physics_dropped {holder:?} {weapon:?} {velocity:?}"));
            Ok(())
        }
        fn scene_object_dropped(&mut self, weapon: Entity) -> Result<(), String> {
            self.calls.push(format!("scene {weapon:?}"));
            Ok(())
        }
        fn unmark_render_object(&mut self, render_object: u32) -> Result<(), String> {
            self.calls.push(format!("unmark 0x{render_object:08X}"));
            Ok(())
        }
        fn primary_dropped_latch(&mut self) -> Result<(), String> {
            self.calls.push("latch".to_string());
            Ok(())
        }
        fn has_ai_record(&self, _: Entity) -> Result<bool, String> {
            Ok(true)
        }
        fn max_ammo_reserve(&self, _: Entity) -> Result<Option<i16>, String> {
            Ok(Some(5))
        }
    }

    /// `FUN_00528250` (`0x51C7AB..0x51C7D1` for a dead man): the detach, the body kicked by `(0, 2.0, 0)`, the release of
    /// the trigger, the scene mark, the primary's latch and render bit, and the reserve `-floor(5 * -0.5)` = 3 in `RuntimeWeapon +0x24`.
    #[test]
    fn the_native_drop_runs_the_exes_steps_in_its_order() {
        let mut w = World::new();
        let h = human(&mut w);
        let g = weapon(&mut w, EquipmentType::Primary);
        w.insert_one(g, RuntimeWeapon { reserve: 1, ..RuntimeWeapon::default() }).unwrap();
        let mut host = TestHost { render: vec![(g, 0x77)], ..TestHost::default() };
        ok(set_all_weapons(&mut w, &mut host, h, Some([Some(g), None, None, None])));
        host.calls.clear();
        assert!(ok(drop_native(&mut w, &mut host, h, g)));
        let calls: Vec<&str> = host.calls.iter().map(String::as_str).collect();
        let at = |what: &str| calls.iter().position(|c| c.starts_with(what)).unwrap_or_else(|| panic!("no {what} in {calls:?}"));
        assert!(at("reaction") < at("physics_dropped") && at("physics_dropped") < at("dismount") && at("dismount") < at("scene") && at("scene") < at("latch") && at("latch") < at("unmark"), "{calls:?}");
        assert!(host.calls.iter().any(|c| c.ends_with("[0.0, 2.0, 0.0]")), "{calls:?}");
        assert_eq!(w.get::<&RuntimeWeapon>(g).unwrap().reserve, 3);
        assert_eq!(w.get::<&RuntimeInventory>(h).unwrap().equipped_primary, None);
        assert!(find_edge(&w, g, h).is_none(), "the carry edge is erased");
    }

    /// A locked holder's detach answers false and nothing else of the drop runs.
    #[test]
    fn a_locked_holders_native_drop_does_nothing() {
        let mut w = World::new();
        let h = human(&mut w);
        let g = weapon(&mut w, EquipmentType::Primary);
        let mut host = TestHost::default();
        ok(set_all_weapons(&mut w, &mut host, h, Some([Some(g), None, None, None])));
        w.get::<&mut RuntimeInventory>(h).unwrap().flags.set_locked(true);
        host.calls.clear();
        assert!(!ok(drop_native(&mut w, &mut host, h, g)));
        assert!(host.calls.is_empty(), "{:?}", host.calls);
    }

    fn ok<T>(r: Result<T, String>) -> T {
        r.unwrap_or_else(|e| panic!("{e}"))
    }

    /// The record dwords `+0x00..+0x24` as the exe lays them out, each weapon written as its index in
    /// `keys` (the instance key in a capture).
    fn record_dwords(inv: &RuntimeInventory, keys: &[(Entity, u32)]) -> [u32; 10] {
        let k = |e: Option<Entity>| e.map_or(0, |e| keys.iter().find(|(x, _)| *x == e).map(|(_, k)| *k).expect("a keyed weapon"));
        [
            k(inv.equipped_primary),
            k(inv.equipped_secondary),
            k(inv.equipped_vehicle),
            k(inv.last_primary),
            k(inv.last_secondary),
            k(inv.last_last_secondary),
            k(inv.pending_pickup),
            k(inv.ammo_prop),
            k(inv.weapon_in_use),
            inv.current_equip_action,
        ]
    }

    /// GATE (new-game capture `20261103_new-game-first-mission-start.dmp`): `SetStartupWeapons`'
    /// `SetAllWeapons(hero, {Carbine, Grenade, C4})` (vzacon001.lua:69/:226) leaves the hero's record and carry
    /// edges as the capture holds them. `mercs2_probe dump-pool <capture> RuntimeInventory` (ng_rinv.txt):
    /// `+0x00 = 0x40005256`, `+0x04 = 0x40005258`, `+0x10 = 0x40005259`, every other dword of `+0x00..+0x24`
    /// 0, flags low nibble 0 (`0x1FFDC7C0`); `dump-pool <capture> 0xDF9510` (ng_equiplink.txt:4369..4374): the
    /// hero's three edges carry flag bytes 1, 1, 0. The instances are the spawn worker's consecutive keys k,
    /// k+2, k+3 (k+1 = 0x40005257 is the Carbine's PhysicalLink child 0x8000844E); the port's keys differ (its
    /// hero is not 0x40004E98), so the weapons are keyed here by the capture's. `+0x28` (1 in the capture) is
    /// not gated: its writer is not read.
    ///
    /// The attaches (the holster after each give, the Carbine's hand attach after its draw) leave the edges'
    /// `+0x04` and the hero's RuntimePhysicalLink rows as the capture holds them
    /// (`handoff/parity/ws-weapons33/explore.txt`, `FUN_00649440` on `0xDF9510` / `0xDF9110`): edges `{0xF450ED0D,
    /// 1}`, `{0, 1}`, `{0, 0}`; records `{0xF450ED0D, Carbine}`, `{0, Grenade}`, `{0, C4}`, each the identity
    /// transform. The Carbine's holster record (its dock `0xDF2D0826`) is replaced by the hand attach's (the
    /// insert keeps one row per (owner, sub-key)). Each record's serial is the stack residue + 2 (catalog 74), 2
    /// here; the capture holds 0x006493FF (Carbine) and 0x1FF87442 (Grenade, C4), so it is not compared.
    /// The host answers the Carbine's docks, the hero's hardpoints and the dock frame as the bytes did
    /// ([`the_attach_is_the_exes`]).
    #[test]
    fn set_all_weapons_leaves_the_new_game_hero_record() {
        const CARBINE: u32 = 0x4000_5256;
        const GRENADE: u32 = 0x4000_5258;
        const C4: u32 = 0x4000_5259;
        let mut w = World::new();
        let h = w.spawn((RuntimeInventory::default(),));
        let carbine = w.spawn((Equipment { class: EquipmentType::Primary, equipment_class: 0, equipment_name: 0, local_hardpoint: 0, remote_hardpoint: RHAND },));
        let grenade = weapon(&mut w, EquipmentType::Secondary);
        let c4 = weapon(&mut w, EquipmentType::Secondary);
        let keys = [(carbine, CARBINE), (grenade, GRENADE), (c4, C4)];
        let mut host = ng_host(carbine);
        host.render = vec![(carbine, 0x100), (grenade, 0x200), (c4, 0x300)];
        // `SetAllWeapons`' buckets: P = {Carbine}, S = {Grenade, C4} (Equipment TYPE 0 / 1 / 1).
        assert!(ok(set_all_weapons(&mut w, &mut host, h, Some([Some(carbine), None, Some(grenade), Some(c4)]))));

        let inv = w.get::<&RuntimeInventory>(h).unwrap();
        assert_eq!(record_dwords(&inv, &keys), [CARBINE, GRENADE, 0, 0, C4, 0, 0, 0, 0, 0], "+0x00..+0x24");
        assert_eq!(inv.flags.0 & 0x0F, 0, "flags low nibble");
        drop(inv);
        let edge = |e: Entity| find_edge(&w, e, h).expect("carried");
        assert_eq!([edge(carbine).flags, edge(grenade).flags, edge(c4).flags], [1, 1, 0], "edge flag bytes");
        assert_eq!([edge(carbine).hardpoint, edge(grenade).hardpoint, edge(c4).hardpoint], [RHAND, 0, 0], "edge +0x04");
        let rows: Vec<(Entity, u32, u32)> = host.links.iter().map(|(o, _, r)| (*o, r.hardpoint, r.child)).collect();
        assert_eq!(rows, vec![(h, RHAND, key(carbine)), (h, 0, key(grenade)), (h, 0, key(c4))], "the hero's 0xDF9110 rows");
        for (_, _, r) in &host.links {
            assert_eq!((r.position, r.rotation, r.serial), ([0.0; 3], [0.0, 0.0, 0.0, 1.0], 2), "identity");
        }
    }

    /// `bone_attach_rhand`: the Carbine's Equipment `+0x10`.
    const RHAND: u32 = 0xF450_ED0D;
    /// The Carbine template's four EquipmentDock rows `{+0x04, +0x08}` in walk order (worldentity, `docs/data/
    /// weapon_fields.tsv` 8269..8296; the order the bytes walked them).
    const CARBINE_DOCKS: [EquipmentDock; 4] = [
        EquipmentDock { local_hardpoint: 0x8EE9_CC77, remote_hardpoint: 0x84FD_D93A, stow_idle: 0, stow_run: 0, equip_idle: 0, equip_run: 0 },
        EquipmentDock { local_hardpoint: 0x8EE9_CC77, remote_hardpoint: 0xDF2D_0826, stow_idle: 0, stow_run: 0, equip_idle: 0, equip_run: 0 },
        EquipmentDock { local_hardpoint: 0xE033_85F6, remote_hardpoint: 0x3846_CB35, stow_idle: 0, stow_run: 0, equip_idle: 0, equip_run: 0 },
        EquipmentDock { local_hardpoint: 0xE033_85F6, remote_hardpoint: 0x1627_E091, stow_idle: 0, stow_run: 0, equip_idle: 0, equip_run: 0 },
    ];

    fn f(bits: [u32; 4]) -> [f32; 4] {
        bits.map(f32::from_bits)
    }

    /// A host answering as the new-game capture's bytes did (`run_holster_attach.py`): the Carbine's docks;
    /// the hero's model answers `0x688770` > 0 for `bone_attach_backleft` and `bone_attach_backright` (and 0 for
    /// `0x84FDD93A`); `0x688720` finds `hp_dock_left` / `hp_dock_right` on the Carbine with these frames.
    fn ng_host(carbine: Entity) -> TestHost {
        let p = |b: [u32; 4]| [f32::from_bits(b[0]), f32::from_bits(b[1]), f32::from_bits(b[2])];
        TestHost {
            docks: vec![(carbine, CARBINE_DOCKS.to_vec())],
            character_hardpoints: vec![0xDF2D_0826, 0x3846_CB35],
            frames: vec![
                (0x8EE9_CC77, (p([0x3DA9_4023, 0xBE51_9C62, 0x3CF9_1004, 0]), f([0xBF01_8CF3, 0x3F02_6CE9, 0x3ED2_E51C, 0x3F0F_9B24]))),
                (0xE033_85F6, (p([0xBDA8_DE78, 0xBE53_6AED, 0x3CF8_B5C4, 0]), f([0xBEFE_137F, 0xBF06_6DBD, 0xBEDF_E4C9, 0x3F09_1780]))),
            ],
            ..TestHost::default()
        }
    }

    /// The record's ten dwords as the exe lays them out (`+0x00` hardpoint .. `+0x24` rotation w).
    fn record_words(r: &LinkRecord) -> [u32; 10] {
        let [x, y, z] = r.position.map(f32::to_bits);
        let [qx, qy, qz, qw] = r.rotation.map(f32::to_bits);
        [r.hardpoint, r.child, x, y, z, r.serial, qx, qy, qz, qw]
    }

    /// GATE (`weapons_damage/gates/run_holster_attach.py` on the new-game capture, FILL 0 and 0xA5A5A5A5, outputs
    /// `handoff/parity/ws-weapons33/emu_attach_*.txt`): `FUN_00527030` with `FUN_00526C70`, each run from the edge
    /// `{w, 0, 0}` the give leaves. Keys stand in for the capture's (the record's `+0x04` is the host's key).
    /// - hand_carbine: Equipment `+0x0C` 0 → identity, hardpoint `+0x10` 0xF450ED0D, serial 2 (FILL + 2);
    /// - holster_carbine: dock 0 (`0x84FDD93A`) answers 0, dock 1 (`0xDF2D0826`) > 0: the record takes
    ///   `hp_dock_left`'s frame, serial = the quaternion's y word + 2 (0x3F026CEB, under either FILL); no mark;
    /// - holster_grenade / holster_c4: no docks → identity, hardpoint 0, the render object marked;
    /// - occupied(0x84FDD93A): that dock passed over without a `0x688770` call, the same pick;
    ///   occupied(0xDF2D0826): dock 2 (`0x3846CB35`, `hp_dock_right`), serial 0xBF066DBF;
    /// - no_render_object: the Grenade without one → edge `+8` = 0x10;
    /// - no_model: no dock answers → identity, hardpoint 0, the render object marked.
    #[test]
    fn the_attach_is_the_exes() {
        #[derive(Clone, Copy)]
        struct Run {
            name: &'static str,
            dock: bool,
            carbine: bool,
            render: bool,
            occupied: Option<u32>,
            no_model: bool,
        }
        let base = Run { name: "", dock: true, carbine: true, render: true, occupied: None, no_model: false };
        let runs = [
            Run { name: "hand_carbine", dock: false, ..base },
            Run { name: "holster_carbine", ..base },
            Run { name: "holster_grenade", carbine: false, ..base },
            Run { name: "occupied(84FDD93A)", occupied: Some(0x84FD_D93A), ..base },
            Run { name: "occupied(DF2D0826)", occupied: Some(0xDF2D_0826), ..base },
            Run { name: "no_render_object", carbine: false, render: false, ..base },
            Run { name: "no_model", no_model: true, ..base },
        ];
        let identity = |hp: u32, child: u32| [hp, child, 0, 0, 0, 2, 0, 0, 0, 0x3F80_0000];
        for run in runs {
            let mut w = World::new();
            let h = w.spawn((RuntimeInventory::default(),));
            let e = if run.carbine {
                w.spawn((Equipment { class: EquipmentType::Primary, equipment_class: 0, equipment_name: 0, local_hardpoint: 0, remote_hardpoint: RHAND },))
            } else {
                weapon(&mut w, EquipmentType::Secondary)
            };
            let other = weapon(&mut w, EquipmentType::Secondary);
            w.insert_one(e, CarriedBy { holder: h, flags: 0, seq: 0, hardpoint: 0 }).unwrap();
            let mut host = ng_host(e);
            if !run.carbine {
                // the Grenade template has no EquipmentDock row
                host.docks.clear();
            }
            if run.render {
                host.render = vec![(e, 0x295)];
            }
            if let Some(hp) = run.occupied {
                host.links.push((h, other, LinkRecord { hardpoint: hp, ..LinkRecord::attached_at(0, key(other)) }));
            }
            if run.no_model {
                host.character_hardpoints.clear();
            }
            ok(attach(&mut w, &mut host, h, e, run.dock));
            let edge = find_edge(&w, e, h).unwrap();
            let rec = record_words(&host.links.iter().find(|(o, x, _)| *o == h && *x == e).expect(run.name).2);
            let k = key(e);
            let (want_edge, want_rec, want_calls): ((u32, u32), [u32; 10], Vec<String>) = match run.name {
                "hand_carbine" => ((RHAND, 0), identity(RHAND, k), vec![]),
                "holster_carbine" | "occupied(84FDD93A)" => (
                    (0xDF2D_0826, 0),
                    [0xDF2D_0826, k, 0x3DA9_4023, 0xBE51_9C62, 0x3CF9_1004, 0x3F02_6CEB, 0xBF01_8CF3, 0x3F02_6CE9, 0x3ED2_E51C, 0x3F0F_9B24],
                    if run.name == "holster_carbine" {
                        vec!["has 0x84FDD93A".into(), "has 0xDF2D0826".into(), "frame 0x8EE9CC77".into()]
                    } else {
                        vec!["has 0xDF2D0826".into(), "frame 0x8EE9CC77".into()]
                    },
                ),
                "occupied(DF2D0826)" => (
                    (0x3846_CB35, 0),
                    [0x3846_CB35, k, 0xBDA8_DE78, 0xBE53_6AED, 0x3CF8_B5C4, 0xBF06_6DBF, 0xBEFE_137F, 0xBF06_6DBD, 0xBEDF_E4C9, 0x3F09_1780],
                    vec!["has 0x84FDD93A".into(), "has 0x3846CB35".into(), "frame 0xE03385F6".into()],
                ),
                "holster_grenade" => ((0, 0), identity(0, k), vec!["mark 0x00000295".into()]),
                "no_render_object" => ((0, CarriedBy::NO_RENDER_OBJECT), identity(0, k), vec![]),
                "no_model" => (
                    (0, 0),
                    identity(0, k),
                    vec!["has 0x84FDD93A".into(), "has 0xDF2D0826".into(), "has 0x3846CB35".into(), "has 0x1627E091".into(), "mark 0x00000295".into()],
                ),
                _ => unreachable!(),
            };
            let h_ = format!("{h:?}");
            let calls: Vec<String> = host
                .calls
                .iter()
                .filter(|c| !c.starts_with("link "))
                .map(|c| c.replace(&format!(" {h_}"), "").replace(&format!(" {e:?}"), ""))
                .collect();
            assert_eq!((edge.hardpoint, edge.flags), want_edge, "{}: edge", run.name);
            assert_eq!(rec, want_rec, "{}: record", run.name);
            assert_eq!(calls, want_calls, "{}: calls", run.name);
        }
    }

    /// NEGATIVE CONTROL for the gate above: without `FUN_00527E70`'s rebuild the apply alone leaves `+0x10`
    /// empty, since `FUN_005283F0`'s `S1` branch only gives and stows (`0x52851F..0x528538`).
    #[test]
    fn without_the_rebuild_the_apply_leaves_the_c4_out_of_the_slots() {
        let mut w = World::new();
        let h = w.spawn((RuntimeInventory::default(),));
        let (carbine, grenade, c4) =
            (weapon(&mut w, EquipmentType::Primary), weapon(&mut w, EquipmentType::Secondary), weapon(&mut w, EquipmentType::Secondary));
        let mut host = TestHost::default();
        assert!(ok(apply_loadout(&mut w, &mut host, h, [Some(carbine), None, Some(grenade), Some(c4)])));
        let inv = w.get::<&RuntimeInventory>(h).unwrap();
        assert_eq!(record_dwords(&inv, &[(carbine, 1), (grenade, 2), (c4, 3)]), [1, 2, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    /// The calls the new-game apply makes outside the record, in the exe's order: per weapon the give
    /// (`0x527496` event, `0x52749D` owner, `0x5274A5` physics) and the holster attach; the Carbine's draw
    /// readies it (Xbox `0x8228DCF8`: event, owner, then the hand attach for a type-0 weapon); the Grenade's
    /// promotion readies it without the attach (type 1) and clears its RuntimeWeapon bit (`0x527DEC`). The owner
    /// and the bit are the world's own now ([`set_owner`]): each weapon here has its RuntimeWeapon, so it ends
    /// with the hero as `+0x18`, its player as `+0x1C`, and the Grenade alone without bit 4. A unit test of the
    /// control flow (the host answers), not a gate.
    #[test]
    fn the_new_game_apply_calls_out_in_the_exe_order() {
        let mut w = World::new();
        let h = w.spawn((RuntimeInventory::default(),));
        let (c, g, x) =
            (weapon(&mut w, EquipmentType::Primary), weapon(&mut w, EquipmentType::Secondary), weapon(&mut w, EquipmentType::Secondary));
        for e in [c, g, x] {
            w.insert_one(e, RuntimeWeapon { flags: 0x12, ..WeaponListener::Trigger.record() }).unwrap();
        }
        let mut host = TestHost { players: vec![(key(h), 0x77)], render: vec![(c, 1), (g, 2), (x, 3)], ..TestHost::default() };
        ok(apply_loadout(&mut w, &mut host, h, [Some(c), None, Some(g), Some(x)]));
        // The holster attach without docks hangs the weapon at hardpoint 0 and marks its render object.
        let give = |e: Entity, ro: u32| {
            [format!("event {e:?} 0x{EVENT_GIVEN:08X} {h:?}"), format!("physics {e:?}"), format!("link {h:?} {e:?} 0x00000000"), format!("mark 0x{ro:08X}")]
        };
        let mut want: Vec<String> = give(c, 1).into();
        want.extend([format!("event {c:?} 0x{EVENT_READIED:08X} {h:?}"), format!("link {h:?} {c:?} 0x00000000"), "mark 0x00000001".to_string()]);
        want.extend(give(g, 2));
        want.extend([format!("event {g:?} 0x{EVENT_READIED:08X} {h:?}")]);
        want.extend(give(x, 3));
        assert_eq!(host.calls, want);
        let row = |e: Entity| *w.get::<&RuntimeWeapon>(e).unwrap();
        for (e, flags) in [(c, 0x12), (g, 0x02), (x, 0x12)] {
            assert_eq!(row(e), RuntimeWeapon { owner: key(h), player: 0x77, reserve: 1, flags, ..RuntimeWeapon::default() }, "{e:?}");
            assert!(w.get::<&RuntimeOwnerGuid>(e).is_err(), "no pending owner on {e:?}");
        }
    }

    /// GATE (`weapons_damage/gates/run_weapon_owner.py` on the new-game capture, FILL 0 and 0xA5A5A5A5, outputs
    /// `handoff/parity/ws-weapons31/emu_owner_*.txt`): `FUN_0051FEE0` and the three listeners' completes /
    /// deactivates. Keys are the capture's (the hero 0x40004E98, its player 0x40000014, the Carbine 0x40005256
    /// and its link child 0x40005257, the Grenade 0x40005258, a key with no rows 0x4000FFF0); the entities stand
    /// for them through the host.
    /// - owner_row: the Carbine's row (+0x18 / +0x1C zeroed), owner the hero, its link parent: hero / player;
    /// - owner_unposs: owner 0x40005257 (no Players row): +0x18 = 0x40005257, +0x1C = 0, and the parent (the hero)
    ///   is another key, so the call enters the WeaponCoupling chain (0x00649440 called with the hero): the
    ///   port's report;
    /// - owner_stash / owner_zero: no row: the pending owner is the hero / 0, no row is made;
    /// - complete (WeaponTrigger 0x006670E0): a key with no rows gets `+0x18..+0x20` 0, `+0x24` word 1, `+0x26` 2
    ///   (FILL 0; 0x82 under 0xA5);
    /// - stash_then / row_then: either order ends with hero / player and no pending owner;
    /// - deactivate: neither row is left;
    /// - thrown_complete (0x00666F00 on the Grenade): `+0x24` 0, `+0x26` 1 (0x81 under 0xA5), `+0x30` stack residue;
    ///   thrown_deactivate: neither row is left;
    /// - wpb_complete (0x00666220 on the Carbine, SpecialCaseType 0, iClipSize 0x1E): `+0x24` 0, `+0x26` 0 (0x80
    ///   under 0xA5), `+0x30` 0x1E.
    #[test]
    fn the_weapon_owner_and_the_weapon_listener_rows_are_the_exes() {
        const HERO: u32 = 0x4000_4E98;
        const PLAYER: u32 = 0x4000_0014;
        let mut w = World::new();
        let (carbine, child, fresh, grenade) = (w.spawn(()), w.spawn(()), w.spawn(()), w.spawn(()));
        let k = |e: Entity| {
            [(carbine, 0x4000_5256), (child, 0x4000_5257), (fresh, 0x4000_FFF0), (grenade, 0x4000_5258)].iter().find(|(x, _)| *x == e).unwrap().1
        };
        let host = TestHost { players: vec![(HERO, PLAYER)], parents: vec![(0x4000_5256, HERO), (0x4000_5257, 0x4000_5256)], ..TestHost::default() };
        let row = |w: &World, e: Entity| w.get::<&RuntimeWeapon>(e).ok().map(|r| *r);
        let rw = |owner, player, reserve, flags, clip| Some(RuntimeWeapon { owner, player, reserve, flags, clip, ..RuntimeWeapon::default() });

        // owner_row
        w.insert_one(carbine, RuntimeWeapon { reserve: 0x0F, clip: 0x1E, ..RuntimeWeapon::default() }).unwrap();
        ok(set_owner(&mut w, &host, carbine, k(carbine), HERO));
        assert_eq!(row(&w, carbine), rw(HERO, PLAYER, 0x0F, 0, 0x1E));
        assert!(w.get::<&RuntimeOwnerGuid>(carbine).is_err());

        // owner_unposs: the row is written before the chain is met; the chain reports and the call returns
        ok(set_owner(&mut w, &host, carbine, k(carbine), 0x4000_5257));
        assert_eq!(row(&w, carbine), rw(0x4000_5257, 0, 0x0F, 0, 0x1E));

        // owner_stash, owner_zero
        ok(set_owner(&mut w, &host, fresh, k(fresh), HERO));
        assert_eq!(*w.get::<&RuntimeOwnerGuid>(fresh).unwrap(), RuntimeOwnerGuid(HERO));
        assert_eq!(row(&w, fresh), None);
        ok(set_owner(&mut w, &host, fresh, k(fresh), 0));
        assert_eq!(*w.get::<&RuntimeOwnerGuid>(fresh).unwrap(), RuntimeOwnerGuid(0));
        w.remove_one::<RuntimeOwnerGuid>(fresh).unwrap();

        // complete, then row_then
        ok(weapon_listener_complete(&mut w, &host, fresh, k(fresh), WeaponListener::Trigger));
        assert_eq!(row(&w, fresh), rw(0, 0, 1, 2, 0));
        ok(set_owner(&mut w, &host, fresh, k(fresh), HERO));
        assert_eq!(row(&w, fresh), rw(HERO, PLAYER, 1, 2, 0));
        assert!(w.get::<&RuntimeOwnerGuid>(fresh).is_err());

        // deactivate
        weapon_listener_deactivate(&mut w, fresh, WeaponListener::Trigger);
        assert!(row(&w, fresh).is_none() && w.get::<&RuntimeOwnerGuid>(fresh).is_err());

        // stash_then
        ok(set_owner(&mut w, &host, fresh, k(fresh), HERO));
        ok(weapon_listener_complete(&mut w, &host, fresh, k(fresh), WeaponListener::Trigger));
        assert_eq!(row(&w, fresh), rw(HERO, PLAYER, 1, 2, 0));
        assert!(w.get::<&RuntimeOwnerGuid>(fresh).is_err());

        // thrown_complete over the Grenade's row, thrown_deactivate
        w.insert_one(grenade, RuntimeWeapon { owner: HERO, player: PLAYER, flags: 0xC1, ..RuntimeWeapon::default() }).unwrap();
        ok(weapon_listener_complete(&mut w, &host, grenade, k(grenade), WeaponListener::Thrown));
        assert_eq!(row(&w, grenade), rw(0, 0, 0, 1, 0).map(|r| RuntimeWeapon { parent: (-1.0f32).to_bits(), ..r }), "+0x28 the float -1.0 (0x00666F8B)");
        weapon_listener_deactivate(&mut w, grenade, WeaponListener::Thrown);
        assert!(row(&w, grenade).is_none() && w.get::<&RuntimeOwnerGuid>(grenade).is_err());

        // wpb_complete over the Carbine's row
        ok(weapon_listener_complete(&mut w, &host, carbine, k(carbine), WeaponListener::ProjectileBase { special_case_type: 0, clip_size: 0x1E }));
        assert_eq!(row(&w, carbine), rw(0, 0, 0, 0, 0x1E));
    }

    /// `FUN_00527E70` (Xbox `0x8228EB50`): the slots come from the edges alone. Equipped primary → `+0x00`,
    /// the first other primary → `+0x0C`; equipped secondary → `+0x04`, the others into `+0x10` then `+0x14`;
    /// a weapon without an Equipment row is passed over; the old slot values do not survive.
    #[test]
    fn the_rebuild_takes_the_slots_from_the_edges() {
        let mut w = World::new();
        let h = human(&mut w);
        let stale = weapon(&mut w, EquipmentType::Primary);
        let p = [weapon(&mut w, EquipmentType::Primary), weapon(&mut w, EquipmentType::Primary), weapon(&mut w, EquipmentType::Primary)];
        let s = [weapon(&mut w, EquipmentType::Secondary), weapon(&mut w, EquipmentType::Secondary), weapon(&mut w, EquipmentType::Secondary), weapon(&mut w, EquipmentType::Secondary)];
        let bare = w.spawn(());
        {
            let mut inv = w.get::<&mut RuntimeInventory>(h).unwrap();
            inv.equipped_primary = Some(stale);
            inv.last_last_secondary = Some(stale);
        }
        let carry = [(bare, 1), (p[0], 0), (s[0], 0), (p[1], 1), (s[1], 0), (p[2], 0), (s[2], 1), (s[3], 0)];
        for (seq, (e, flags)) in carry.into_iter().enumerate() {
            w.insert_one(e, CarriedBy { holder: h, flags, seq: seq as u32, hardpoint: 0 }).unwrap();
        }
        rebuild_slots(&mut w, h);
        let inv = w.get::<&RuntimeInventory>(h).unwrap();
        assert_eq!(
            [inv.equipped_primary, inv.equipped_secondary, inv.last_primary, inv.last_secondary, inv.last_last_secondary],
            [Some(p[1]), Some(s[2]), Some(p[0]), Some(s[0]), Some(s[1])]
        );
    }

    /// A human carries an equipped primary **and** an equipped secondary **at the same time** — the
    /// single-`equipped`-index model could not express this, which made the two getters mutually
    /// exclusive.
    #[test]
    fn primary_and_secondary_are_simultaneously_equipped() {
        let mut w = World::new();
        let h = human(&mut w);
        let rifle = weapon(&mut w, EquipmentType::Primary);
        let pistol = weapon(&mut w, EquipmentType::Secondary);

        ok(apply_loadout(&mut w, &mut TestHost::default(), h, [Some(rifle), None, Some(pistol), None]));
        assert_eq!(primary_weapon(&w, h), Some(rifle));
        assert_eq!(secondary_weapon(&w, h), Some(pistol), "both slots are live at once");
    }

    /// `FUN_00527C70(char, 0)` from the bytes (`0x527C70..0x527DF7`): the carousel is three rungs deep.
    #[test]
    fn the_secondary_rotation_matches_the_bytes() {
        let mut w = World::new();
        let h = human(&mut w);
        let (a, b, c) = (
            weapon(&mut w, EquipmentType::Secondary),
            weapon(&mut w, EquipmentType::Secondary),
            weapon(&mut w, EquipmentType::Secondary),
        );
        let set = |w: &mut World, s: [Option<Entity>; 3]| {
            let mut inv = w.get::<&mut RuntimeInventory>(h).unwrap();
            [inv.equipped_secondary, inv.last_secondary, inv.last_last_secondary] = s;
        };
        let get = |w: &World| {
            let inv = w.get::<&RuntimeInventory>(h).unwrap();
            [inv.equipped_secondary, inv.last_secondary, inv.last_last_secondary]
        };

        // --- `+0x10` empty and nothing picked (`0x527D5F..0x527D70`): `+0x10` stays empty, so with a
        //     stowable `old` the exe swaps `+0x04` into `+0x10` and answers false (`0x527D95..0x527DAC`). ---
        set(&mut w, [Some(a), None, None]);
        let mut host = TestHost { can_stow: Some(true), pick: Some(None), ..TestHost::default() };
        assert!(!ok(cycle_secondary(&mut w, &mut host, h, None)));
        assert_eq!(get(&w), [None, Some(a), None], "0x527DA6 / 0x527DA9");
        // ...and with `old` not stowable (`0x527D2C`), nothing moves.
        set(&mut w, [Some(a), None, None]);
        let mut host = TestHost { can_stow: Some(false), pick: Some(None), ..TestHost::default() };
        assert!(!ok(cycle_secondary(&mut w, &mut host, h, None)));
        assert_eq!(get(&w), [Some(a), None, None]);

        // --- Two secondaries (`+0x14` empty): `old` demotes into `+0x10` and `+0x14` STAYS EMPTY
        //     (`0x527DC6`), so the next rotation promotes again. ---
        set(&mut w, [Some(a), Some(b), None]);
        let mut host = TestHost { can_stow: Some(true), ..TestHost::default() };
        assert!(ok(cycle_secondary(&mut w, &mut host, h, None)));
        assert_eq!(get(&w), [Some(b), Some(a), None]);
        assert!(ok(cycle_secondary(&mut w, &mut host, h, None)));
        assert_eq!(get(&w), [Some(a), Some(b), None]);

        // --- Three rungs (`0x527DBE..0x527DC1`): the full carousel. ---
        set(&mut w, [Some(a), Some(b), Some(c)]);
        assert!(ok(cycle_secondary(&mut w, &mut host, h, None)));
        assert_eq!(get(&w), [Some(b), Some(c), Some(a)], "old lands in +0x14 only when it was occupied");
    }

    /// **The gate asymmetry the PMC missions depend on**: `SetAllWeapons` is not gated, but
    /// `apply_loadout` is — so `SetAllWeapons` → `DisableWeapons` works while the reverse is a no-op.
    #[test]
    fn set_all_weapons_is_ungated_but_apply_loadout_is_not() {
        let mut w = World::new();
        let h = human(&mut w);
        let rifle = weapon(&mut w, EquipmentType::Primary);
        let mut host = TestHost::default();

        // Locked first, then apply: the loadout is rejected one call deeper.
        set_weapons_enabled(&mut w, h, false);
        assert!(!ok(set_all_weapons(&mut w, &mut host, h, Some([Some(rifle), None, None, None]))), "locked: apply_loadout refuses");
        assert_eq!(primary_weapon(&w, h), None);

        // Unlock, apply, then lock: the loadout stands.
        set_weapons_enabled(&mut w, h, true);
        assert!(ok(set_all_weapons(&mut w, &mut host, h, Some([Some(rifle), None, None, None]))));
        set_weapons_enabled(&mut w, h, false);
        assert_eq!(
            w.get::<&RuntimeInventory>(h).unwrap().last_primary,
            Some(rifle),
            "DisableWeapons holsters rather than discarding"
        );
    }

    /// GATE (`handoff/parity/ws-vehicles39/gen_destroy_all.py`, `FUN_00528170` run from the new-game capture's bytes,
    /// `da_NG.txt` sha256 f1c04255…; the mid-mission capture's hero `da_MM.txt` 9e5cfe2f… has the same shape over four
    /// weapons): the hero 0x40004E98 with the Carbine 0x40005256 in `+0x00`, the Grenade 0x40005258 in `+0x04` and
    /// the C4 0x40005259 in `+0x10`, edges in that order. Per weapon, in snapshot order: the detach's `FUN_00519C50`
    /// (`eax` 0x08E6C18E; hero, 0, weapon, 0), the release's event `{weapon, 0xB59DFC52, 0, hero}`, the owner
    /// `(weapon, 0)`, the erases `0xDF9510` then `0xDF9110` `(hero, weapon)`, the detach answering 1, then the record
    /// `{weapon, 0}` into `FUN_004F30D0`; after, `+0x00..+0x24` are all 0 and `+0x28` / `+0x2C` unchanged. Every weapon
    /// stays in the world (the delete queue's consumer destroys it), and nothing cancels its record: a weapon given back
    /// before the consumer runs is still queued (the shipped snapshot-then-restore).
    ///
    /// Negative controls (the exe's branches, same run): a holder with no record (the mid-mission soldiers 0x00133BE2,
    /// 0x400000BC) answers 0 for every weapon and queues nothing; a locked record (`+0x2C & 8`, `0x0061A918`) the same;
    /// a reversed snapshot order gives a different call list.
    #[test]
    fn destroy_all_detaches_and_queues_each_weapon_as_the_exe_does() {
        let mut w = World::new();
        let h = human(&mut w);
        let carbine = weapon(&mut w, EquipmentType::Primary);
        let grenade = weapon(&mut w, EquipmentType::Secondary);
        let c4 = weapon(&mut w, EquipmentType::Secondary);
        let weapons = [carbine, grenade, c4];
        let setup = |w: &mut World, locked: bool| {
            for (i, (&g, flags)) in weapons.iter().zip([1, 1, 0]).enumerate() {
                w.insert_one(g, CarriedBy { holder: h, flags, seq: i as u32, hardpoint: 0 }).unwrap();
            }
            let mut inv = w.get::<&mut RuntimeInventory>(h).unwrap();
            *inv = RuntimeInventory { equipped_primary: Some(carbine), equipped_secondary: Some(grenade), last_secondary: Some(c4), ..RuntimeInventory::default() };
            inv.weapon_visibility = WeaponVisibility(1);
            if locked {
                inv.flags.0 |= InventoryFlags::LOCKED;
            }
        };
        let expect = |order: &[Entity]| -> Vec<String> {
            order
                .iter()
                .flat_map(|&g| {
                    [
                        format!("reaction 0x08E6C18E {h:?} {g:?}"),
                        format!("event {g:?} 0xB59DFC52 {h:?}"),
                        format!("erase {h:?} {g:?}"),
                        format!("queue {g:?}"),
                    ]
                })
                .collect()
        };

        setup(&mut w, false);
        let mut host = TestHost::default();
        ok(destroy_all_weapons(&mut w, &mut host, h));
        assert_eq!(host.calls, expect(&weapons));
        assert_ne!(host.calls, expect(&[c4, grenade, carbine]), "control: the reversed snapshot");
        let inv = (*w.get::<&RuntimeInventory>(h).unwrap()).clone();
        assert_eq!(record_dwords(&inv, &[]), [0; 10]);
        assert_eq!(inv.weapon_visibility, WeaponVisibility(1));
        for g in weapons {
            assert!(w.contains(g), "the consumer destroys it, not the destroy-all");
            assert!(w.get::<&CarriedBy>(g).is_err(), "0x00527412 erased its edge");
            assert_eq!(w.get::<&RuntimeOwnerGuid>(g).map(|o| o.0).ok(), Some(0), "FUN_0051FEE0(weapon, 0) on a weapon without a row");
        }

        // The snapshot-then-restore: given back before the consumer, the Carbine's record stays queued.
        assert!(ok(give(&mut w, &mut host, h, carbine)));
        assert_eq!(host.calls.iter().filter(|c| **c == format!("queue {carbine:?}")).count(), 1, "nothing takes the record back");

        // Negative controls: a locked record and no record queue nothing.
        for g in weapons {
            let _ = w.remove_one::<CarriedBy>(g);
        }
        setup(&mut w, true);
        let mut host = TestHost::default();
        ok(destroy_all_weapons(&mut w, &mut host, h));
        assert!(host.calls.is_empty(), "locked: {:?}", host.calls);
        assert_eq!(primary_weapon(&w, h), Some(carbine), "a locked record keeps its slots");
        w.remove_one::<RuntimeInventory>(h).unwrap();
        ok(destroy_all_weapons(&mut w, &mut host, h));
        assert!(host.calls.is_empty(), "no record: {:?}", host.calls);
        assert_eq!(carried(&w, h).len(), 3, "no record: every edge stays");
    }

    /// The release `FUN_00527380` queues a TYPE-1 weapon whose edge has bit 1 itself (`0x005273E4..0x0052742E`), so
    /// the destroy-all's record follows a second one; a primary with that bit, or a secondary without it, is queued
    /// once. Each record's consumer pass finds the key's rows gone the second time (`FUN_004F2A90`'s id row test).
    #[test]
    fn the_release_queues_a_flagged_secondary_itself() {
        let mut w = World::new();
        let h = human(&mut w);
        let (flagged, plain, primary) = (weapon(&mut w, EquipmentType::Secondary), weapon(&mut w, EquipmentType::Secondary), weapon(&mut w, EquipmentType::Primary));
        for (i, (g, flags)) in [(flagged, 2), (plain, 1), (primary, 2)].into_iter().enumerate() {
            w.insert_one(g, CarriedBy { holder: h, flags, seq: i as u32, hardpoint: 0 }).unwrap();
        }
        let mut host = TestHost::default();
        ok(destroy_all_weapons(&mut w, &mut host, h));
        let queued: Vec<&String> = host.calls.iter().filter(|c| c.starts_with("queue")).collect();
        assert_eq!(
            queued,
            [format!("queue {flagged:?}"), format!("queue {flagged:?}"), format!("queue {plain:?}"), format!("queue {primary:?}")].iter().collect::<Vec<_>>()
        );
    }

    /// `GetAllWeapons` is **equipped-first** and capped per class. The ordering is what `mrxplayer`
    /// pairs positionally across a save/restore.
    #[test]
    fn get_all_is_equipped_first_and_capped() {
        let mut w = World::new();
        let h = human(&mut w);
        let guns: Vec<Entity> =
            (0..8).map(|_| weapon(&mut w, EquipmentType::Primary)).collect();
        let mut host = TestHost::default();
        for &g in &guns {
            assert!(ok(give(&mut w, &mut host, h, g)));
        }
        draw_primary(&mut w, h, guns[5]); // equip one from the middle

        let all = get_all(&w, h, false);
        assert_eq!(all[0], guns[5], "the equipped primary comes first");
        assert_eq!(all.len(), MAX_PER_CLASS, "capped — retail's unbounded loop is a stack smash");
    }

    /// **One array table**, primaries then secondaries — not two Lua values.
    ///
    /// §4.4 reads the epilogue as `lua_createtable` + N × `rawseti` then `return 1`, and §7.3 shows the
    /// Lua side taking it as a single value. Returning a pair made every shipped
    /// `GetAllWeapons` → `SetAllWeapons` round trip drop its secondaries.
    #[test]
    fn get_all_is_one_list_primaries_then_secondaries() {
        let mut w = World::new();
        let h = human(&mut w);
        let rifle = weapon(&mut w, EquipmentType::Primary);
        let pistol = weapon(&mut w, EquipmentType::Secondary);
        ok(apply_loadout(&mut w, &mut TestHost::default(), h, [Some(rifle), None, Some(pistol), None]));

        let all = get_all(&w, h, false);
        assert_eq!(all, vec![rifle, pistol], "one flat list, primaries first");
    }

    /// `bExcludeFlagged` filters on the **exclude** bit `0x02`, not the equipped bit `0x01`.
    #[test]
    fn exclude_flagged_filters_the_exclude_bit_not_the_equipped_bit() {
        let mut w = World::new();
        let h = human(&mut w);
        let a = weapon(&mut w, EquipmentType::Primary);
        let b = weapon(&mut w, EquipmentType::Primary);
        // `P0` is the one equipped (`0x528474`), `P1` given holstered (`0x528487`).
        ok(apply_loadout(&mut w, &mut TestHost::default(), h, [Some(b), Some(a), None, None]));

        // `b` is the equipped primary; excluding must NOT drop it.
        assert!(get_all(&w, h, true).contains(&b), "the equipped bit is not the exclude bit");

        // Now mark `a`'s edge excluded and it disappears from the filtered list.
        w.get::<&mut CarriedBy>(a).unwrap().flags |= CarriedBy::EXCLUDED;
        let filtered = get_all(&w, h, true);
        assert!(!filtered.contains(&a), "bit 0x02 excludes");
        assert!(get_all(&w, h, false).contains(&a), "and only when arg 2 is true");
    }

    /// `FUN_006F8EF0`'s GetTransform of the character fails (`0x6F8F1F`): no apply, `al` 0 pushed, no host call.
    #[test]
    fn without_the_characters_transform_set_all_weapons_applies_nothing() {
        let mut w = World::new();
        let h = human(&mut w);
        let mut host = TestHost::default();
        assert!(!ok(set_all_weapons(&mut w, &mut host, h, None)));
        assert_eq!(primary_weapon(&w, h), None);
        assert!(host.calls.is_empty(), "{:?}", host.calls);
    }

    /// Dropping the equipped primary still yields a weapon from `GetPrimaryWeapon` — via the **getter's
    /// fallback to `+0x0C`**, not via a promotion write in `Drop`. Retail leaves `+0x0C` intact.
    #[test]
    fn dropping_the_equipped_primary_falls_back_without_consuming_the_slot() {
        let mut w = World::new();
        let h = human(&mut w);
        let (a, b) = (weapon(&mut w, EquipmentType::Primary), weapon(&mut w, EquipmentType::Primary));
        // `P0` equipped, `P1` holstered; the rebuild (`0x5BF3B1`) puts the holstered one in `+0x0C`.
        ok(set_all_weapons(&mut w, &mut TestHost::default(), h, Some([Some(b), Some(a), None, None])));
        assert_eq!(primary_weapon(&w, h), Some(b), "the last drawn is equipped");

        assert!(drop_weapon(&mut w, h, b));
        assert_eq!(primary_weapon(&w, h), Some(a), "the previous primary takes over");
    }

    /// `EnableWeapons` is not a pure flag clear: it zeroes `weapon_in_use` and re-equips the last
    /// secondary. And the `HumanState` mirror tracks it, so `can_fire()` stays correct.
    #[test]
    fn enable_weapons_does_more_than_clear_the_flag() {
        let mut w = World::new();
        let h = human(&mut w);
        let pistol = weapon(&mut w, EquipmentType::Secondary);
        {
            let mut inv = w.get::<&mut RuntimeInventory>(h).unwrap();
            inv.weapon_in_use = Some(pistol);
            inv.last_secondary = Some(pistol);
            inv.weapon_visibility = WeaponVisibility(2);
        }
        set_weapons_enabled(&mut w, h, false);
        assert!(!w.get::<&HumanState>(h).unwrap().can_fire(), "the mirror follows the lock");

        set_weapons_enabled(&mut w, h, true);
        let inv = w.get::<&RuntimeInventory>(h).unwrap();
        assert_eq!(inv.weapon_in_use, None, "off the turret");
        assert_eq!(inv.equipped_secondary, Some(pistol), "the last secondary is re-equipped");
        drop(inv);
        assert!(w.get::<&HumanState>(h).unwrap().can_fire());
    }

    /// A character with no `RuntimeInventory` yields nil, not a panic or a false.
    #[test]
    fn a_character_without_an_inventory_yields_nil() {
        let mut w = World::new();
        let bare = w.spawn((HumanState::default(),));
        assert_eq!(set_weapons_enabled(&mut w, bare, true), None);
        assert_eq!(reload_all(&mut w, bare, Some(true)), None);
        assert_eq!(primary_weapon(&w, bare), None);
    }

    /// `ReloadAll` **requires** its second argument — retail bails without it, and the DLC call sites
    /// were written against that bail.
    #[test]
    fn reload_all_requires_its_second_argument() {
        let mut w = World::new();
        let h = human(&mut w);
        assert_eq!(reload_all(&mut w, h, None), None, "no arg 2 -> nil, no reload");
        assert_eq!(reload_all(&mut w, h, Some(false)), Some(true));
    }

    /// The gate really does disable the whole mutator set, not just the obvious few.
    #[test]
    fn the_lock_disables_every_mutator() {
        let mut w = World::new();
        let h = human(&mut w);
        let g = weapon(&mut w, EquipmentType::Primary);
        let mut host = TestHost::default();
        assert!(ok(give(&mut w, &mut host, h, g)));
        set_weapons_enabled(&mut w, h, false);

        assert!(!draw_primary(&mut w, h, g));
        assert!(!holster_primary(&mut w, h));
        assert!(!ok(cycle_secondary(&mut w, &mut host, h, None)));
        assert!(!push_down_secondary(&mut w, h, g));
        assert!(!ok(apply_loadout(&mut w, &mut host, h, [Some(g), None, None, None])));
        assert!(!ok(equip(&mut w, &mut host, h, g)));
        assert!(!drop_weapon(&mut w, h, g));
        assert!(!weapon_visibility_tick(&mut w, h), "gate site 2");
        let before = (*w.get::<&RuntimeInventory>(h).unwrap()).clone();
        ok(draw(&mut w, &mut host, h, Some(g), true));
        ok(select_primary(&mut w, &mut host, h, Some(g)));
        ok(equip_primary(&mut w, &mut host, h, g, true));
        assert_eq!(*w.get::<&RuntimeInventory>(h).unwrap(), before, "FUN_00527870 / A90 / B50 refuse at their gates");
    }

    /// `FUN_00527450` reads no `RuntimeInventory` (`0x527450..0x5274F2`): a locked human is still given a
    /// weapon, and a weapon without an Equipment row is not (`0x527476`).
    #[test]
    fn the_give_ignores_the_lock_and_needs_an_equipment_row() {
        let mut w = World::new();
        let h = human(&mut w);
        set_weapons_enabled(&mut w, h, false);
        let g = weapon(&mut w, EquipmentType::Primary);
        let mut host = TestHost::default();
        assert!(ok(give(&mut w, &mut host, h, g)));
        assert!(find_edge(&w, g, h).is_some_and(|e| e.flags == 0), "the edge {{w, 0, flags 0}}");
        let bare = w.spawn(());
        assert!(!ok(give(&mut w, &mut host, h, bare)));
        assert!(find_edge(&w, bare, h).is_none());
    }

    /// The holster attach after a give that made no edge is retail's null dereference at `0x527071`.
    #[test]
    fn a_primary_without_an_equipment_row_stops_at_the_null_edge() {
        let mut w = World::new();
        let h = human(&mut w);
        let bare = w.spawn(());
        let e = equip_primary(&mut w, &mut TestHost::default(), h, bare, true).expect_err("retail crashes here");
        assert!(e.contains("0x00527071"), "{e}");
    }

    /// `FUN_00667210` on a holder with no record: eleven zero dwords, flags 0 (bits 5..31 are the stack's
    /// in retail), `+0x28` 0.
    #[test]
    fn the_equipment_link_complete_makes_a_zeroed_record() {
        let mut w = World::new();
        let h = w.spawn(());
        equipment_link_complete(&mut w, h).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(*w.get::<&RuntimeInventory>(h).expect("made"), RuntimeInventory::default());
    }

    /// `FUN_00667210` on a holder with a record (`0x6672AD..0x6672E5`): the low flag bits 0..2 cleared, the
    /// rest kept, `+0x00..+0x24` zero, and `+0x28` 1 when locked, else 3.
    #[test]
    fn the_equipment_link_complete_resets_a_record() {
        let mut w = World::new();
        let g = weapon(&mut w, EquipmentType::Primary);
        for (flags, kept, visibility) in [(0x0000_00FFu32, 0x0000_00F8u32, 1u32), (0x1FFD_C7C7, 0x1FFD_C7C0, 3)] {
            let h = w.spawn((RuntimeInventory {
                equipped_primary: Some(g),
                equipped_secondary: Some(g),
                last_last_secondary: Some(g),
                weapon_in_use: Some(g),
                current_equip_action: 7,
                weapon_visibility: WeaponVisibility(2),
                flags: InventoryFlags(flags),
                ..RuntimeInventory::default()
            },));
            equipment_link_complete(&mut w, h).unwrap_or_else(|e| panic!("{e}"));
            let want = RuntimeInventory { weapon_visibility: WeaponVisibility(visibility), flags: InventoryFlags(kept), ..RuntimeInventory::default() };
            assert_eq!(*w.get::<&RuntimeInventory>(h).expect("kept"), want, "flags 0x{flags:08X}");
        }
    }

    /// A holder that carries weapons: the children walk is logged and changes no edge, then `FUN_00527E70` rebuilds the
    /// slots from the edges (the equipped primary from the edge with bit 0, the other primary into `+0x0C`).
    #[test]
    fn the_equipment_link_complete_logs_the_walk_and_rebuilds_the_slots() {
        let mut w = World::new();
        let h = human(&mut w);
        let (g, s) = (weapon(&mut w, EquipmentType::Primary), weapon(&mut w, EquipmentType::Primary));
        equipment_link_insert(&mut w, h, g, 0, CarriedBy::EQUIPPED).unwrap_or_else(|e| panic!("{e}"));
        equipment_link_insert(&mut w, h, s, 0, 0).unwrap_or_else(|e| panic!("{e}"));
        let before = carried(&w, h);
        equipment_link_complete(&mut w, h).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(carried(&w, h), before, "the edges stay");
        let inv = (*w.get::<&RuntimeInventory>(h).expect("the record")).clone();
        assert_eq!((inv.equipped_primary, inv.last_primary), (Some(g), Some(s)));
    }

    /// The carry insert: a new edge goes last; the same weapon under the same holder keeps its place and takes the new
    /// record; a weapon another holder carries is an error.
    #[test]
    fn the_carry_insert_keeps_one_row_per_weapon() {
        let mut w = World::new();
        let (h, other) = (human(&mut w), human(&mut w));
        let (a, b) = (weapon(&mut w, EquipmentType::Primary), weapon(&mut w, EquipmentType::Secondary));
        equipment_link_insert(&mut w, h, a, 7, 1).unwrap_or_else(|e| panic!("{e}"));
        equipment_link_insert(&mut w, h, b, 0, 0).unwrap_or_else(|e| panic!("{e}"));
        equipment_link_insert(&mut w, h, a, 9, 0).unwrap_or_else(|e| panic!("{e}"));
        let edges: Vec<(Entity, u32, u32)> = carried(&w, h).into_iter().map(|(x, e)| (x, e.hardpoint, e.flags)).collect();
        assert_eq!(edges, vec![(a, 9, 0), (b, 0, 0)]);
        assert!(equipment_link_insert(&mut w, other, a, 0, 0).unwrap_err().contains("0xDF9510"));
    }

    fn weapon_with(world: &mut World, class: EquipmentType, local: u32, remote: u32) -> Entity {
        world.spawn((Equipment { class, equipment_class: 0, equipment_name: 0, local_hardpoint: local, remote_hardpoint: remote },))
    }

    /// `FUN_0052A3B0` on a primary with a hand hardpoint: the slot, the edge's bit 0 and `+0x04`, the link record at the
    /// hardpoint's frame, and the events, in the exe's order. Control: with no hardpoint the weapon is not hung from a bone.
    #[test]
    fn the_walk_puts_a_primary_in_its_slot_and_hangs_it_from_the_hand() {
        const HAND: u32 = 0xAAAA_0001;
        const GRIP: u32 = 0xBBBB_0002;
        let mut w = World::new();
        let h = human(&mut w);
        let g = weapon_with(&mut w, EquipmentType::Primary, GRIP, HAND);
        equipment_link_insert(&mut w, h, g, 0, 0).unwrap_or_else(|e| panic!("{e}"));
        let mut host = TestHost { frames: vec![(GRIP, ([1.0, 2.0, 3.0], [0.0, 0.5, 0.0, 0.5]))], ..Default::default() };
        assert!(ok(link_equipped(&mut w, &mut host, h, g)));
        let inv = (*w.get::<&RuntimeInventory>(h).expect("the record")).clone();
        assert_eq!((inv.equipped_primary, inv.last_primary), (Some(g), None));
        let edge = find_edge(&w, g, h).expect("the edge");
        assert_eq!((edge.flags & CarriedBy::EQUIPPED, edge.hardpoint), (1, HAND));
        assert_eq!(host.links.len(), 1);
        let (owner, linked, record) = host.links[0];
        assert_eq!((owner, linked, record.hardpoint, record.position, record.rotation), (h, g, HAND, [1.0, 2.0, 3.0], [0.0, 0.5, 0.0, 0.5]));
        let events = host.calls.iter().filter(|c| c.starts_with("event")).collect::<Vec<_>>();
        assert_eq!(events, vec![&format!("event {g:?} 0x{EVENT_READIED:08X} {h:?}")]);

        let free = weapon_with(&mut w, EquipmentType::Primary, 0, 0);
        equipment_link_insert(&mut w, h, free, 0, 0).unwrap_or_else(|e| panic!("{e}"));
        let mut host = TestHost { render: vec![(free, 0x77)], ..Default::default() };
        assert!(ok(link_equipped(&mut w, &mut host, h, free)));
        assert!(host.calls.iter().any(|c| c == "mark 0x00000077"), "a hardpoint of 0 marks the render object");
        assert!(!host.calls.iter().any(|c| c.starts_with("frame")), "and looks up no frame");
        let inv = (*w.get::<&RuntimeInventory>(h).expect("the record")).clone();
        assert_eq!((inv.equipped_primary, inv.last_primary), (Some(free), Some(g)), "the displaced primary goes to +0x0C");
        let old = find_edge(&w, g, h).expect("the old edge");
        assert_eq!((old.flags & CarriedBy::EQUIPPED, old.hardpoint), (0, 0), "its bit 0 and +0x04 are cleared");
    }

    /// The complete's walk (`0x6672F6..0x6673B8`) over a human with an equipped gun: the gun has its link record with
    /// the hardpoint of its Equipment row and the edge carries it. Controls: the same man without a gun makes no
    /// record; an edge without bit 0 is hung by `FUN_0052A1B0` ([`hang_unequipped`]): on its dock row's carrier hardpoint, and
    /// with no dock row at hardpoint 0 with its render object marked (do not draw), as the captures' unequipped weapons are.
    #[test]
    fn the_complete_walk_links_the_equipped_gun_and_hangs_the_rest() {
        const HAND: u32 = 0xAAAA_0001;
        const GRIP: u32 = 0xBBBB_0002;
        let mut w = World::new();
        let h = human(&mut w);
        let g = weapon_with(&mut w, EquipmentType::Primary, GRIP, HAND);
        equipment_link_insert(&mut w, h, g, 0, CarriedBy::EQUIPPED).unwrap_or_else(|e| panic!("{e}"));
        let mut host = TestHost { frames: vec![(GRIP, ([1.0, 2.0, 3.0], [0.0, 0.5, 0.0, 0.5]))], ..Default::default() };
        equipment_link_complete_with(&mut w, &mut host, h).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(host.links.len(), 1, "the gun has its link record");
        let (owner, linked, record) = host.links[0];
        assert_eq!((owner, linked, record.hardpoint, record.position), (h, g, HAND, [1.0, 2.0, 3.0]));
        assert_eq!(find_edge(&w, g, h).expect("the edge").hardpoint, HAND);
        assert_eq!(w.get::<&RuntimeInventory>(h).expect("the record").equipped_primary, Some(g));

        let mut w = World::new();
        let bare = human(&mut w);
        let mut none = TestHost::default();
        equipment_link_complete_with(&mut w, &mut none, bare).unwrap_or_else(|e| panic!("{e}"));
        assert!(none.links.is_empty() && none.calls.is_empty(), "no gun, no record");

        let mut w = World::new();
        let h = human(&mut w);
        let spare = weapon_with(&mut w, EquipmentType::Primary, GRIP, HAND);
        equipment_link_insert(&mut w, h, spare, 0, 0).unwrap_or_else(|e| panic!("{e}"));
        const BACK: u32 = 0xDF2D_0826;
        let dock = EquipmentDock { local_hardpoint: 0, remote_hardpoint: BACK, stow_idle: 0, stow_run: 0, equip_idle: 0, equip_run: 0 };
        let mut host = TestHost { docks: vec![(spare, vec![dock])], character_hardpoints: vec![BACK], render: vec![(spare, 0x55)], ..Default::default() };
        equipment_link_complete_with(&mut w, &mut host, h).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(host.links.len(), 1, "the spare gun is hung");
        assert_eq!((host.links[0].1, host.links[0].2.hardpoint, host.links[0].2.rotation), (spare, BACK, [0.0, 0.0, 0.0, 1.0]));
        assert_eq!(find_edge(&w, spare, h).expect("the edge").hardpoint, BACK);
        assert!(!host.calls.iter().any(|c| c.starts_with("mark")), "a docked weapon is drawn");

        let mut w = World::new();
        let h = human(&mut w);
        let loose = weapon_with(&mut w, EquipmentType::Secondary, 0, 0);
        equipment_link_insert(&mut w, h, loose, 0, 0).unwrap_or_else(|e| panic!("{e}"));
        let mut host = TestHost { render: vec![(loose, 0x66)], ..Default::default() };
        equipment_link_complete_with(&mut w, &mut host, h).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((host.links.len(), host.links[0].2.hardpoint, host.links[0].2.position), (1, 0, [0.0; 3]), "no dock row: the identity record at hardpoint 0");
        assert!(host.calls.iter().any(|c| c == "mark 0x00000066"), "and its render object is not drawn");
        assert_eq!(find_edge(&w, loose, h).expect("the edge").flags & CarriedBy::NO_RENDER_OBJECT, 0);

        let mut w = World::new();
        let h = human(&mut w);
        let flagged = weapon_with(&mut w, EquipmentType::Primary, 0, 0);
        equipment_link_insert(&mut w, h, flagged, 0, CarriedBy::EXCLUDED).unwrap_or_else(|e| panic!("{e}"));
        let mut host = TestHost { render: vec![(flagged, 0x44)], ..Default::default() };
        equipment_link_complete_with(&mut w, &mut host, h).unwrap_or_else(|e| panic!("{e}"));
        assert!(host.links.is_empty() && host.calls.iter().any(|c| c == &format!("queue {flagged:?}")), "bit 0x02 without 0x04: detached and queued");
    }

    /// A secondary: `+0x10` takes the old `+0x04` (`+0x14` with the edge's bit 1); a locked holder answers false and does nothing.
    #[test]
    fn the_walk_routes_a_secondary_by_its_edge_and_stops_at_a_locked_holder() {
        let mut w = World::new();
        let h = human(&mut w);
        let (a, b) = (weapon_with(&mut w, EquipmentType::Secondary, 0, 5), weapon_with(&mut w, EquipmentType::Secondary, 0, 5));
        equipment_link_insert(&mut w, h, a, 0, 0).unwrap_or_else(|e| panic!("{e}"));
        equipment_link_insert(&mut w, h, b, 0, 2).unwrap_or_else(|e| panic!("{e}"));
        let mut host = TestHost::default();
        assert!(ok(link_equipped(&mut w, &mut host, h, a)));
        assert!(ok(link_equipped(&mut w, &mut host, h, b)));
        let inv = (*w.get::<&RuntimeInventory>(h).expect("the record")).clone();
        assert_eq!((inv.equipped_secondary, inv.last_secondary, inv.last_last_secondary), (Some(b), None, Some(a)), "bit 1 sends the old one to +0x14");
        assert_eq!(find_edge(&w, a, h).expect("edge").flags & CarriedBy::EQUIPPED, 0, "the displaced secondary loses bit 0");
        w.get::<&mut RuntimeInventory>(h).expect("the record").flags.set_locked(true);
        let mut quiet = TestHost::default();
        assert!(!ok(link_equipped(&mut w, &mut quiet, h, a)));
        assert!(quiet.calls.is_empty());
    }
}
