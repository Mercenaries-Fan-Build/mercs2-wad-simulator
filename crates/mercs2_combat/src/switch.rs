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
//! The four bodies the slots hide are read (`handoff/parity/HANDOVER_READS_10V.md` §1, bytes `ws-reads10v/follow_*.txt`):
//! - `0x68CCC0(K; C)` -> `0x4FAD50`: [`holster_check`], the event lookup `0x68D1E0` (the same find the HumanStateMachine
//!   event handler uses) of `K` in the TRNS records of the character's current action record (`C+0x1C`, table `C+0x0C`).
//! - `0x527230(W; C)` -> `0x51DE40`: [`stow`].
//! - `0x52A170(C)` -> `0x540510`: [`finish_equip`], the hand attach of `INV+0` and nothing else.
//! - `0x6CD880(character)` (the player test of `0x5279F7`): a row of the player table whose `+0x20` is the character
//!   (`ws-fixes2/follow_0x6CD880.txt`; `0x6CDBF0` unread): taken from the caller ([`SwitchPorts::is_player`]).
//! - `[0xDF9990 cell] != 0` (`0x5277DC`, `0x5275D*`): the character has a HumanStateMachine row
//!   ([`SwitchPorts::has_cell`]); the pool `0xDF9990` is the HumanStateMachine pool (`dump-pool`).
//!
//! Steps with no port, each reported in [`SwitchPorts::unported`] by name:
//! - `0x526990`, the detach `0x527030` runs when the edge already has a hardpoint and the SecuROM value `bl` of the stow
//!   (`0x51DF31`, `call 0x1A53CE0`) is non-zero (OPEN: `bl` is read only in a live process).
//! - The binary search miss of `0x24726B0` after more than four entries ORs a SecuROM value into the last probe index
//!   (`0x2472727`, OPEN): a miss answers "not found" here.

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
    /// `0x51DB20(character)`: Run over Idle ([`crate::reload::owner_runs`]).
    pub moving: bool,
    /// `0x6CD880(character)`: a player's character.
    pub is_player: bool,
    /// `[0x423DC0(character) in 0xDF9990] != 0`: the character has a HumanStateMachine row.
    pub has_cell: bool,
    /// What `0x68CCC0` reads: the event names of the TRNS records of the character's current action record
    /// (`C+0x1C`); `None` when the machine holds no table (`C+0x0C == 0`, `0x4FAD50`).
    pub hsm_events: Option<Vec<u32>>,
    /// The 3-word posts to the owner's state machine (`0x423D10`): `{owner, action, 0}`.
    pub posts: Vec<[u32; 3]>,
    /// Hand-offs that did nothing.
    pub unported: Vec<FireUnported>,
}

impl SwitchPorts {
    fn unported(&mut self, address: u32, what: &'static str) {
        self.unported.push(FireUnported { address, what });
    }

    /// `0x68CCC0(K; C)` -> `0x4FAD50`: no table (`C+0x0C == 0`) answers false; else the event lookup of `K` in the current
    /// action record's TRNS records ([`holster_check`] on the list).
    fn holster_check(&self, k: u32) -> bool {
        self.hsm_events.as_deref().is_some_and(|events| holster_check(events, k))
    }
}

/// The lookup of `0x4FAD50` on the event names `events` of the current action record's TRNS records: `k` present.
/// (The exe's find is a binary search over the sorted records, linear for four or fewer; both find an equal key.)
pub fn holster_check(events: &[u32], k: u32) -> bool {
    events.contains(&k)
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

/// `FUN_00527500(character)` (slot `0x024590D0` -> `0x518F40`; PROVEN bytes, `ws-reads10v/follow_0x527500.txt`): the weapon the
/// character holds. No `RuntimeInventory` record: [`pick`] of class 0, equipped, excluding nothing. A record with `+0x00` set:
/// that weapon. Else [`pick`] (`FUN_00526F30(class 0, equipped 1, excluded = +0x0C)`).
pub fn held_weapon(world: &World, holder: Entity) -> Option<Entity> {
    let inv = world.get::<&RuntimeInventory>(holder).ok();
    match inv.as_ref().and_then(|i| i.equipped_primary) {
        Some(w) => Some(w),
        None => pick(world, holder, EquipmentType::Primary, true, inv.as_ref().and_then(|i| i.last_primary)),
    }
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
        if !ports.holster_check(target) {
            return Ok(false);
        }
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

/// The weapon event `stow` (`0xD8DB0AFE`, the sound event of the same name) `0x51DE8A` posts.
pub const EVENT_STOW: u32 = 0xD8DB_0AFE;
/// `0x527230(weapon; character)` -> `0x51DE40`, the stow the commit calls (PROVEN bytes, `ws-reads10v/follow_0x51DE40.txt`):
/// 1. no `Equipment` row for the weapon: 0 (`0x51DE82`);
/// 2. the weapon event `{weapon, stow, 0, character}` (`0x520DB0`, `0x51DE8A..0x51DEB0`);
/// 3. the carry edge's bit 0 cleared (`0x51DEDB`);
/// 4. an edge with bit `0x02` and not `0x04`, or with `0x04` and `0x08`, is detached and the weapon queued for deletion
///    (`0x528130` -> `0x5E5950`: the detach `0x5280A0`, then `0x4F30D0` when it answered true): answer 0 (`0x51DF08`);
/// 5. an `Equipment` TYPE of 1 (Secondary): answer 1, nothing hung (`0x51DF15`);
/// 6. else the weapon is hung on its dock (`0x527030(wrec; character, edge, 1, bl)`): answer 1.
fn stow<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, weapon: Entity, ports: &mut SwitchPorts) -> Result<bool, String> {
    let Some(class) = inventory::equipment_type(world, weapon) else { return Ok(false) };
    host.weapon_event(weapon, EVENT_STOW, holder)?;
    let edge = inventory::find_edge(world, weapon, holder);
    if let Some(edge) = edge {
        let flags = edge.flags & !CarriedBy::EQUIPPED;
        world.get::<&mut CarriedBy>(weapon).map_err(|_| format!("0x0051DEDB: the carry edge of {weapon:?} went"))?.flags = flags;
        let two = flags & CarriedBy::EXCLUDED != 0;
        let (four, eight) = (flags & CarriedBy::BIT_04 != 0, flags & CarriedBy::BIT_08 != 0);
        if (two && !four) || (four && eight) {
            if inventory::detach(world, host, holder, weapon)? {
                host.queue_delete(weapon)?;
            }
            return Ok(false);
        }
        if class != EquipmentType::Secondary && edge.hardpoint != 0 {
            ports.unported(0x0052_6990, "the detach 0x526990 that 0x527030 runs first when the edge already has a hardpoint and the SecuROM value of 0x51DF31 is non-zero: the value is unread, the detach not run");
        }
    }
    if class == EquipmentType::Secondary {
        return Ok(true);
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

/// `0x52A170(character)` -> `0x540510` (PROVEN bytes, `ws-reads10v/follow_0x540510.txt`), called by the clip events
/// `equipweaponright` / `equipweaponleft` and when the pending equip action is left behind: no `RuntimeInventory` record or
/// an empty `INV+0` does nothing; else the hand attach `0x527030(0; character, 0, 0, 0)` of `INV+0`. The readied event, the
/// owner and the equipped bit are `0x5272E0`'s ([`inventory::ready_in_hand`]), which [`equip`]'s draw has run.
pub fn finish_equip<H: LoadoutHost + ?Sized>(world: &mut World, host: &mut H, holder: Entity, _ports: &mut SwitchPorts) -> Result<(), String> {
    let equipped = world.get::<&RuntimeInventory>(holder).ok().and_then(|inv| inv.equipped_primary);
    if let Some(w) = equipped {
        inventory::attach(world, host, holder, w, false)?;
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
        events: Vec<(u32, u32)>,
        deleted: Vec<u32>,
    }
    impl inventory::OwnerHost for Host {
        fn player_of(&self, _: u32) -> Result<u32, String> { Ok(0) }
        fn link_parent(&self, _: u32) -> Result<u32, String> { Ok(0) }
    }
    impl LoadoutHost for Host {
        fn key_of(&self, e: Entity) -> Result<u32, String> { Ok(e.id()) }
        fn leave_mounted_weapon(&mut self, _: &World, _: Entity) -> Result<bool, String> { Ok(false) }
        fn weapon_event(&mut self, w: Entity, h: u32, _: Entity) -> Result<(), String> {
            self.events.push((w.id(), h));
            Ok(())
        }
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
        fn queue_delete(&mut self, w: Entity) -> Result<(), String> {
            self.deleted.push(w.id());
            Ok(())
        }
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
        let mut ports = SwitchPorts { has_cell: true, is_player: true, hsm_events: Some(vec![0x11, 0x12, 0x21, 0x22]), ..Default::default() };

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

    /// `0x527500`: `INV+0`, else the equipped class-0 weapon that is not `INV+0x0C`.
    #[test]
    fn the_held_weapon_is_the_slot_else_the_equipped_pick() {
        let mut w = World::new();
        let holder = w.spawn(());
        let (a, b) = (gun(&mut w, holder, 0, true), gun(&mut w, holder, 1, false));
        assert_eq!(held_weapon(&w, holder), Some(a), "no record: the pick");
        w.insert_one(holder, RuntimeInventory { equipped_primary: Some(b), ..Default::default() }).unwrap();
        assert_eq!(held_weapon(&w, holder), Some(b), "+0x00 wins");
        w.get::<&mut RuntimeInventory>(holder).unwrap().equipped_primary = None;
        w.get::<&mut RuntimeInventory>(holder).unwrap().last_primary = Some(b);
        assert_eq!(held_weapon(&w, holder), Some(a), "the equipped edge that is not +0x0C");
        w.get::<&mut RuntimeInventory>(holder).unwrap().last_primary = Some(a);
        assert_eq!(held_weapon(&w, holder), None, "+0x0C is excluded");
    }

    /// `0x68CCC0`: the stow action must be an event the current action record has a TRNS record for; no table, or no such
    /// record, posts nothing and the holster answers false (`0x527613`).
    #[test]
    fn the_holster_check_is_a_lookup_in_the_current_action() {
        for events in [None, Some(vec![0x99])] {
            let mut w = World::new();
            let holder = w.spawn(());
            let (rifle, _) = (gun(&mut w, holder, 0, true), gun(&mut w, holder, 1, false));
            w.insert_one(holder, RuntimeInventory { equipped_primary: Some(rifle), ..Default::default() }).unwrap();
            let mut ports = SwitchPorts { has_cell: true, is_player: true, hsm_events: events, ..Default::default() };
            assert!(!primary_switch(&mut w, &mut Host::default(), holder, None, &mut ports).unwrap());
            assert!(ports.posts.is_empty());
        }
    }

    /// `0x527230`: the stow event, the edge's bit 0 cleared, a Secondary left unhung, a flagged edge detached and queued
    /// for deletion with the answer 0.
    #[test]
    fn the_stow_is_the_exes() {
        let mut w = World::new();
        let holder = w.spawn(());
        let rifle = gun(&mut w, holder, 0, true);
        w.insert_one(holder, RuntimeInventory { equipped_primary: Some(rifle), ..Default::default() }).unwrap();
        let (mut host, mut ports) = (Host::default(), SwitchPorts::default());
        assert!(stow(&mut w, &mut host, holder, rifle, &mut ports).unwrap());
        assert_eq!(host.events, [(rifle.id(), EVENT_STOW)]);
        assert_eq!(host.links, [(rifle.id(), BACK)]);
        assert!(!w.get::<&CarriedBy>(rifle).unwrap().is_equipped());

        let mut host = Host::default();
        w.get::<&mut Equipment>(rifle).unwrap().class = EquipmentType::Secondary;
        assert!(stow(&mut w, &mut host, holder, rifle, &mut ports).unwrap());
        assert!(host.links.is_empty(), "a Secondary is not hung");

        for (bits, flagged) in [(0x02, true), (0x06, false), (0x0C, true), (0x08, false), (0x00, false)] {
            let mut host = Host::default();
            w.get::<&mut Equipment>(rifle).unwrap().class = EquipmentType::Primary;
            w.get::<&mut CarriedBy>(rifle).unwrap().flags = bits | 1;
            let got = stow(&mut w, &mut host, holder, rifle, &mut ports).unwrap();
            assert_eq!(got, !flagged, "edge bits {bits:#x}");
            assert_eq!(host.deleted.len(), usize::from(flagged), "edge bits {bits:#x}");
            if flagged {
                assert!(w.get::<&CarriedBy>(rifle).is_err(), "the detach releases the edge");
                w.insert_one(rifle, CarriedBy { holder, flags: 0, seq: 0, hardpoint: BACK }).unwrap();
            }
        }
    }
}
