//! The primary weapon change as the exe runs it: `FUN_00527950` (PrimarySwitch, pad 21 / d-pad Right pad 4), the holster
//! `FUN_00527540` that posts the stow action, the commit `FUN_00527670` the clip event `stowweaponright` (and
//! `0x88B9740D`) calls (`FUN_0051B1E0`, `0x51B98D`), the equip `FUN_00527730` that posts the equip action, and the end of
//! the equip (`FUN_00527870` / `0x527882`, [`crate::inventory::draw`]) it calls itself. Evidence:
//! `handoff/parity/HANDOVER_READS_1W.md` §5, `HANDOVER_READS_3W.md` §6, §7, `HANDOVER_READS_5W.md` items 3 and 4, and the
//! listing (`0x527540..0x527A81`, `0x51B1E0`, `0x51C2B2..0x51C2DB`, `0x51DA3E..0x51DA60`).
//!
//! The actions are the `EquipmentDock` row's (`StowIdleHumanAction` / `StowRunHumanAction` of the dock the pick finds,
//! `EquipIdleHumanAction` / `EquipRunHumanAction` of the row at the picked weapon's hardpoint), Idle or Run by `0x51DB20`.
//!
//! Steps with no port, each reported in [`SwitchPorts::unported`] by name:
//! - `0x68CCC0(target, ..)` (VM slot `0x245F1FC`): the holster's check of the stow action; answered true (INFERRED).
//! - `0x527230(weapon; character)` (VM slot `0x245E3E0`): the stow the commit calls; its body is unread. [`stow`] hangs the
//!   weapon on its dock and clears its equipped bit (INFERRED from the caller's use of the result and from the loadout's
//!   holster attach; nothing in the bytes read proves the body).
//! - `0x52A170(char)` (VM slot `0x245F28C`): the draw's completion the clip events `equipweaponright` / `equipweaponleft`
//!   call, and `0x51C2B2` and `0x51DA3E` call when the pending equip action `INV+0x24` is left behind. [`finish_equip`]
//!   puts the equipped weapon in the hand (INFERRED: `0x527870` passes no hand attach when the action is queued, so
//!   something does it later; the body is unread).
//! - `0x6CD880(character)` (the player test of `0x5279F7`) and `[0xDF9990 cell] != 0` (`0x5277DC`, `0x5275D*`): taken from
//!   the caller ([`SwitchPorts::is_player`], [`SwitchPorts::has_cell`]), INFERRED.

use hecs::Entity;
use mercs2_core::World;

use crate::components::{CarriedBy, Equipment, EquipmentType, InventoryFlags, RuntimeInventory};
use crate::firing::FireUnported;
use crate::inventory::{self, LoadoutHost};

/// The clip event `stowweaponright` and the second hash `0x51B982` calls the commit for.
pub const CLIP_STOW_WEAPON_RIGHT: u32 = 0xADD6_64AC;
pub const CLIP_STOW_88B9740D: u32 = 0x88B9_740D;
/// The clip events `equipweaponright` / `equipweaponleft` (`0x51B22A`, `0x51B9A1`): `0x52A170`.
pub const CLIP_EQUIP_WEAPON_RIGHT: u32 = 0x16DE_3857;
pub const CLIP_EQUIP_WEAPON_LEFT: u32 = 0xC943_4CB0;

/// What the weapon change reads outside the world and hands on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SwitchPorts {
    /// `0x51DB20(character)`: Run over Idle (the reload's INFERRED rule, Xbox twin `FUN_82282CC8`).
    pub moving: bool,
    /// `0x6CD880(character)` (INFERRED: a player's character).
    pub is_player: bool,
    /// `[0x423DC0(character) in 0xDF9990] != 0`: the character has the state machine's action cell (INFERRED).
    pub has_cell: bool,
    /// The 3-word posts to the owner's state machine (`0x423D10`): `{owner, action, 0}`.
    pub posts: Vec<[u32; 3]>,
    /// Hand-offs that did nothing.
    pub unported: Vec<FireUnported>,
}

impl SwitchPorts {
    fn unported(&mut self, address: u32, what: &'static str) {
        self.unported.push(FireUnported { address, what });
    }
}

/// `FUN_00526F30(eax = character; arg1 = class, arg2 = equipped bit, arg3 = excluded)`: the first weapon `holder` carries
/// (the carry edges in their walk order) that is not `exclude`, whose edge's bit 0 equals `equipped`, and whose `Equipment`
/// row's first dword (the class) equals `class` (`0x24693E0`, `HANDOVER_READS_3W.md` §7; the result is `edi`, the
/// candidate, `HANDOVER_READS_5W.md` item 3).
pub fn pick(world: &World, holder: Entity, class: EquipmentType, equipped: bool, exclude: Option<Entity>) -> Option<Entity> {
    inventory::carried(world, holder)
        .into_iter()
        .filter(|(w, e)| Some(*w) != exclude && e.is_equipped() == equipped)
        .find(|(w, _)| world.get::<&Equipment>(*w).is_ok_and(|q| q.class == class))
        .map(|(w, _)| w)
}

fn key<H: LoadoutHost + ?Sized>(host: &H, e: Entity) -> Result<u32, String> {
    host.key_of(e)
}

/// `FUN_00527950(character, wanted)`: PrimarySwitch.
pub fn primary_switch<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, wanted: Option<Entity>, ports: &mut SwitchPorts) -> Result<bool, String> {
    let Some(mut inv) = inventory::gated_record(world, host, holder)? else { return Ok(false) };
    if inv.flags.0 & (InventoryFlags::DRAWING | InventoryFlags::SWAPPING) != 0 || inv.current_equip_action != 0 {
        return Ok(false);
    }
    if wanted.is_some() && inv.equipped_primary == wanted {
        return Ok(true);
    }
    if ports.is_player && pick(world, holder, EquipmentType::Primary, false, inv.equipped_primary).is_none() {
        return Ok(false);
    }
    inv.flags.0 |= InventoryFlags::DRAWING;
    if wanted.is_some() {
        inv.last_primary = wanted;
    }
    if inv.equipped_primary.is_none() {
        if inv.last_primary.is_none() {
            inv.last_primary = pick(world, holder, EquipmentType::Primary, false, None);
            if inv.last_primary.is_none() {
                inv.flags.0 &= !InventoryFlags::DRAWING;
                inventory::store(world, holder, inv)?;
                return Ok(false);
            }
        }
        inventory::store(world, holder, inv)?;
        return equip(world, host, holder, ports);
    }
    inv.flags.0 |= InventoryFlags::SWAPPING;
    inventory::store(world, holder, inv)?;
    if holster(world, host, holder, ports)? {
        return Ok(true);
    }
    let mut inv = world.get::<&RuntimeInventory>(holder).map(|i| (*i).clone()).map_err(|_| format!("{holder:?}: its RuntimeInventory went during FUN_00527950"))?;
    inv.flags.clear_in_flight();
    inventory::store(world, holder, inv)?;
    Ok(false)
}

/// `FUN_00527540(character)`: holster the primary in hand. With the action cell and a weapon edge without the exclude bit,
/// the dock pick's stow action is posted and the weapon stays in `+0x00` until the commit; else the commit runs at once.
pub fn holster<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, ports: &mut SwitchPorts) -> Result<bool, String> {
    let Some(mut inv) = inventory::gated_record(world, host, holder)? else { return Ok(false) };
    let Some(primary) = inv.equipped_primary else { return Ok(false) };
    inv.flags.0 |= InventoryFlags::DRAWING;
    inventory::store(world, holder, inv)?;
    let edge = inventory::find_edge(world, primary, holder).ok_or_else(|| format!("0x00527595: FUN_00527540 reads the carry edge of {primary:?} on {holder:?}, which it does not have"))?;
    if edge.flags & CarriedBy::EXCLUDED == 0 && ports.has_cell {
        let Some(dock) = inventory::dock_pick(host, holder, primary)? else { return Ok(false) };
        let target = if ports.moving { dock.stow_run } else { dock.stow_idle };
        ports.unported(0x0068_CCC0, "the holster's check of the stow action (VM slot 0x245F1FC) is unread: taken as passed");
        ports.posts.push([key(host, holder)?, target, 0]);
        return Ok(true);
    }
    commit(world, host, holder, None, ports)?;
    Ok(true)
}

/// `FUN_00527670(character, weapon)`: the holster's commit. `weapon` 0 takes `INV+0`. The weapon is stowed
/// ([`stow`], `0x527230`), `INV+0x2C &= !4`; with a switch in flight the equip runs, else `INV+0` is emptied; `INV+0x0C`
/// takes the stowed weapon.
pub fn commit<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, weapon: Option<Entity>, ports: &mut SwitchPorts) -> Result<(), String> {
    let Some(inv) = inventory::gated_record(world, host, holder)? else { return Ok(()) };
    let Some(w) = weapon.or(inv.equipped_primary) else { return Ok(()) };
    let stowed = stow(world, host, holder, w, ports)?.then_some(w);
    let mut inv = world.get::<&RuntimeInventory>(holder).map(|i| (*i).clone()).map_err(|_| format!("{holder:?}: its RuntimeInventory went during FUN_00527670"))?;
    inv.flags.0 &= !InventoryFlags::DRAWING;
    if inv.flags.0 & InventoryFlags::SWAPPING != 0 {
        inv.flags.0 &= !InventoryFlags::SWAPPING;
        inventory::store(world, holder, inv)?;
        equip(world, host, holder, ports)?;
        let mut inv = world.get::<&RuntimeInventory>(holder).map(|i| (*i).clone()).map_err(|_| format!("{holder:?}: its RuntimeInventory went during FUN_00527670"))?;
        inv.last_primary = stowed;
        inventory::store(world, holder, inv)
    } else {
        inv.equipped_primary = None;
        inv.last_primary = stowed;
        inventory::store(world, holder, inv)
    }
}

/// `0x527230(weapon; character)` (VM, unread). INFERRED body: the weapon's equipped bit is cleared and it is hung on its
/// dock (`FUN_00527030` with the dock pick, the call the loadout makes after a give).
fn stow<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, weapon: Entity, ports: &mut SwitchPorts) -> Result<bool, String> {
    ports.unported(0x0052_7230, "the stow the holster commit calls (VM slot 0x245E3E0) is unread: the weapon's equipped bit is cleared and it is hung on its dock (INFERRED)");
    if let Ok(mut e) = world.get::<&mut CarriedBy>(weapon) {
        e.flags &= !CarriedBy::EQUIPPED;
    }
    inventory::attach(world, host, holder, weapon, true)?;
    Ok(true)
}

/// `FUN_00527730(character)`: equip. The pick is `INV+0x0C` or `0x526F30(primary, not equipped, not INV+0)`; with the action
/// cell and a dock row at the pick's hardpoint the equip action is posted and recorded in `INV+0x24`, and the draw ends
/// without the hand attach ([`finish_equip`] does it); else the draw ends at once with it.
pub fn equip<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, ports: &mut SwitchPorts) -> Result<bool, String> {
    let Some(mut inv) = inventory::gated_record(world, host, holder)? else { return Ok(false) };
    let picked = inv.last_primary.or_else(|| pick(world, holder, EquipmentType::Primary, false, inv.equipped_primary));
    let Some(picked) = picked else { return Ok(false) };
    inv.flags.0 |= InventoryFlags::DRAWING;
    let mut hand = true;
    if ports.has_cell {
        let edge = inventory::find_edge(world, picked, holder).ok_or_else(|| format!("0x005277E9: FUN_00527730 reads the carry edge of {picked:?} on {holder:?}, which it does not have"))?;
        if let Some(dock) = host.equipment_docks(picked)?.into_iter().find(|d| d.remote_hardpoint == edge.hardpoint) {
            let action = if ports.moving { dock.equip_run } else { dock.equip_idle };
            ports.posts.push([key(host, holder)?, action, 0]);
            inv.current_equip_action = action;
            inv.last_primary = Some(picked);
            hand = false;
        }
    }
    inventory::store(world, holder, inv)?;
    inventory::draw(world, host, holder, Some(picked), hand)?;
    Ok(true)
}

/// `0x52A170(character)` (VM, unread), called by the clip events `equipweaponright` / `equipweaponleft` and when the
/// pending equip action is left behind. INFERRED body: the equipped primary is put in the hand (the hand attach
/// `0x527870` leaves out while the action is queued).
pub fn finish_equip<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, ports: &mut SwitchPorts) -> Result<(), String> {
    ports.unported(0x0052_A170, "the draw's completion (VM slot 0x245F28C) is unread: the equipped primary is hung from its hand (INFERRED)");
    let Some(inv) = inventory::gated_record(world, host, holder)? else { return Ok(()) };
    if let Some(w) = inv.equipped_primary {
        inventory::ready_in_hand(world, host, holder, w, true)?;
    }
    Ok(())
}

/// `0x51C2B2..0x51C2DB`: an action other than the pending equip action begins: the draw is finished and `INV+0x24` cleared.
pub fn on_action_begin<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, action: u32, ports: &mut SwitchPorts) -> Result<(), String> {
    let pending = world.get::<&RuntimeInventory>(holder).map(|i| i.current_equip_action).unwrap_or(0);
    if pending == 0 || pending == action {
        return Ok(());
    }
    finish_equip(world, host, holder, ports)?;
    if let Ok(mut inv) = world.get::<&mut RuntimeInventory>(holder) {
        inv.current_equip_action = 0;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::EquipmentDock;
    use mercs2_core::LinkRecord;

    #[derive(Default)]
    struct Host {
        links: Vec<(u32, u32)>,
    }
    impl inventory::OwnerHost for Host {
        fn player_of(&self, _: u32) -> Result<u32, String> { Ok(0) }
        fn link_parent(&self, _: u32) -> Result<u32, String> { Ok(0) }
    }
    impl LoadoutHost for Host {
        fn key_of(&self, e: Entity) -> Result<u32, String> { Ok(e.id()) }
        fn leave_mounted_weapon(&mut self, _: &World, _: Entity) -> Result<bool, String> { Ok(false) }
        fn weapon_event(&mut self, _: Entity, _: u32, _: Entity) -> Result<(), String> { Ok(()) }
        fn physics_notify(&mut self, _: Entity) -> Result<(), String> { Ok(()) }
        fn equipment_docks(&self, _: Entity) -> Result<Vec<EquipmentDock>, String> {
            Ok(vec![EquipmentDock { local_hardpoint: 0, remote_hardpoint: BACK, stow_idle: 0x11, stow_run: 0x12, equip_idle: 0x21, equip_run: 0x22 }])
        }
        fn link_hardpoints(&self, _: Entity) -> Result<Vec<u32>, String> { Ok(vec![]) }
        fn character_has_hardpoint(&mut self, _: Entity, _: u32) -> Result<bool, String> { Ok(true) }
        fn weapon_hardpoint_frame(&mut self, _: Entity, _: u32) -> Result<Option<inventory::HardpointFrame>, String> { Ok(None) }
        fn link_insert(&mut self, _: Entity, w: Entity, r: LinkRecord) -> Result<(), String> {
            self.links.push((w.id(), r.hardpoint));
            Ok(())
        }
        fn render_object(&self, _: Entity) -> Result<Option<u32>, String> { Ok(None) }
        fn mark_render_object(&mut self, _: u32) -> Result<(), String> { Ok(()) }
        fn pick_weapon(&mut self, _: Entity, _: u32, _: u32, _: Option<Entity>) -> Result<Option<Entity>, String> { Err("unused".into()) }
        fn holster(&mut self, _: Entity, _: Entity) -> Result<(), String> { Ok(()) }
        fn can_stow(&mut self, _: Entity, _: Entity) -> Result<bool, String> { Err("unused".into()) }
        fn detonator_link(&mut self, _: Option<Entity>) -> Result<bool, String> { Ok(false) }
        fn dismount(&mut self, _: &mut World, _: Entity) -> Result<(), String> { Ok(()) }
        fn weapon_reaction(&mut self, _: u32, _: Entity, _: Entity) -> Result<(), String> { Ok(()) }
        fn link_erase(&mut self, _: Entity, _: Entity) -> Result<(), String> { Ok(()) }
        fn queue_delete(&mut self, _: Entity) -> Result<(), String> { Ok(()) }
    }

    const HAND: u32 = 0xF450_ED0D;
    const BACK: u32 = 0xDF2D_0826;

    fn gun(w: &mut World, holder: Entity, seq: u32, equipped: bool) -> Entity {
        let flags = u32::from(equipped);
        w.spawn((
            Equipment { class: EquipmentType::Primary, equipment_class: 0, equipment_name: 0, local_hardpoint: 0, remote_hardpoint: HAND },
            CarriedBy { holder, flags, seq, hardpoint: if equipped { HAND } else { BACK } },
        ))
    }

    /// The rifle in hand and the launcher on the back: the switch posts the stow action, the commit swaps the slots and posts
    /// the equip action, the end of the equip leaves the launcher in `+0x00` with the rifle in `+0x0C`, and the pending
    /// action blocks a second switch until another action begins.
    #[test]
    fn the_switch_runs_stow_commit_equip_in_the_exes_order() {
        let mut w = World::new();
        let holder = w.spawn(());
        let (rifle, launcher) = (gun(&mut w, holder, 0, true), gun(&mut w, holder, 1, false));
        w.insert_one(holder, RuntimeInventory { equipped_primary: Some(rifle), ..Default::default() }).unwrap();
        let mut host = Host::default();
        let mut ports = SwitchPorts { has_cell: true, is_player: true, ..Default::default() };

        assert!(primary_switch(&mut w, &mut host, holder, None, &mut ports).unwrap());
        assert_eq!(ports.posts, [[holder.id(), 0x11, 0]], "the dock's StowIdle action");
        let inv: RuntimeInventory = (*w.get::<&RuntimeInventory>(holder).unwrap()).clone();
        assert_eq!(inv.equipped_primary, Some(rifle), "the weapon stays in hand until the clip's event");
        assert_eq!(inv.flags.0 & 6, 6);
        assert!(!primary_switch(&mut w, &mut host, holder, None, &mut ports).unwrap(), "a switch in flight refuses");

        ports.moving = true;
        commit(&mut w, &mut host, holder, None, &mut ports).unwrap();
        assert_eq!(ports.posts[1], [holder.id(), 0x22, 0], "the launcher's EquipRun action");
        let inv: RuntimeInventory = (*w.get::<&RuntimeInventory>(holder).unwrap()).clone();
        assert_eq!((inv.equipped_primary, inv.last_primary), (Some(launcher), Some(rifle)));
        assert_eq!((inv.flags.0 & 6, inv.current_equip_action), (0, 0x22));
        assert!(!w.get::<&CarriedBy>(rifle).unwrap().is_equipped());
        assert_eq!(host.links, [(rifle.id(), BACK)], "the rifle is hung on its dock; the launcher's hand attach waits");

        assert!(!primary_switch(&mut w, &mut host, holder, None, &mut ports).unwrap(), "the pending equip action refuses");
        finish_equip(&mut w, &mut host, holder, &mut ports).unwrap();
        assert_eq!(host.links[1], (launcher.id(), HAND));
        on_action_begin(&mut w, &mut host, holder, 0x99, &mut ports).unwrap();
        assert_eq!(w.get::<&RuntimeInventory>(holder).unwrap().current_equip_action, 0);
        assert!(primary_switch(&mut w, &mut host, holder, None, &mut ports).unwrap(), "and now back");
    }

    #[test]
    fn a_player_with_no_other_primary_cannot_switch() {
        let mut w = World::new();
        let holder = w.spawn(());
        let rifle = gun(&mut w, holder, 0, true);
        w.insert_one(holder, RuntimeInventory { equipped_primary: Some(rifle), ..Default::default() }).unwrap();
        let mut ports = SwitchPorts { has_cell: true, is_player: true, ..Default::default() };
        assert!(!primary_switch(&mut w, &mut Host::default(), holder, None, &mut ports).unwrap());
        assert!(ports.posts.is_empty());
    }
}
