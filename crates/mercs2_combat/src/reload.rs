//! The reload as the exe runs it: the body `0x0247CC20` (reached through `0x0051F830`), the refill `0x0051F760` /
//! `0x0051F5C0`, the clip-event handler that ends it (`FUN_0051B1E0`, `ReloadWeapon` `0x68C8D46E`) and the action's end
//! (`FUN_0051C200`, ReloadIdle / ReloadRun). Evidence: `handoff/parity/HANDOVER_READS_3W.md` §2, §3 and
//! `HANDOVER_READS_5W.md`. There is no reload timer: the animated path leaves the refill to the clip's `reloadweapon`
//! event.
//!
//! Steps with no port, each a [`ReloadUnported`] the caller reports once: the player's cell write `[cell] = 0` and
//! `0x0247CE21` VM call, `0xEDB244 = 0x64` / `0xEDB248`, the obfuscated call at `0x0247CECD`, the message object
//! `0x0069D5F7..0x0069D675`, the linked-weapon recursion `RWP+0x64`.

use crate::components::{RuntimeWeapon, RuntimeWeaponProjectile, RWP_HUMAN_HELD, RWP_LINKED, RWP_NO_ROUNDS_PER_RELOAD};
use crate::firing::{FireHost, FireRecords, FireUnported};

/// `ReloadBegin`, posted to the weapon event ring by the body (`0x247CE5F`).
pub const EVENT_RELOAD_BEGIN: u32 = 0xE8B7_2721;
/// `ReloadComplete`, posted by `0x51F760` (`0x51F7E5`).
pub const EVENT_RELOAD_COMPLETE: u32 = 0x2509_2A0B;
/// The HSM actions the body posts for the owner: `pandemic_hash_m2("ReloadIdle")` / `("ReloadRun")`.
pub const ACTION_RELOAD_IDLE: u32 = 0x86F6_E3D4;
pub const ACTION_RELOAD_RUN: u32 = 0x93CD_36F9;
/// The clip event `reloadweapon` (`0x51B1F4`).
pub const CLIP_RELOADWEAPON: u32 = 0x68C8_D46E;
/// The clip events that move the magazine (`0x519CA8..0x519CDF`): `weaponejectmag` (dropped, sets `+0x32 & 0x20`),
/// `weaponcreatemag` (placement), `weapondestroymag` (the hook `0x51C4B4` passes), `weaponshowmag` (shown, clears `0x20`).
pub const CLIP_EJECT_MAG: u32 = 0x23A0_D739;
pub const CLIP_CREATE_MAG: u32 = 0x8226_29D6;
pub const CLIP_DESTROY_MAG: u32 = 0x08E6_C18E;
pub const CLIP_SHOW_MAG: u32 = 0x019F_E797;

pub const RW_RELOADING: u8 = 0x01;
pub const RW_NEEDS_RELOAD: u8 = 0x10;
pub const RW_MAG_DROPPED: u8 = 0x20;
const RESERVE_INFINITE: u16 = 0xFFFF;

/// What the reload hands to the rest of the port, collected for the caller.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReloadPorts {
    /// `0x51DB20(owner)`'s answer ([`owner_runs`]). Picks ReloadRun over ReloadIdle.
    pub owner_running: bool,
    /// `0x4E0BD0(owner)` non-null: the owner is an active player entry (INFERRED).
    pub owner_is_player_entry: bool,
    /// The 3-word posts to the owner's state machine (`0x423D10`): `{owner, action, 0}`.
    pub posts: Vec<[u32; 3]>,
    /// The magazine events the weapon's model must show (`0x4D51E0` queue `0x123B040`): `(weapon, clip event hash)`.
    pub magazine: Vec<(u32, u32)>,
    /// Hand-offs that did nothing.
    pub unported: Vec<FireUnported>,
}

fn unported(ports: &mut ReloadPorts, address: u32, what: &'static str) {
    ports.unported.push(FireUnported { address, what });
}

/// The type word `0xC8886020` the owner's state-machine cell is tested for at `0x6347BC`.
pub const CELL_TYPE_C888_6020: u32 = 0xC888_6020;

/// `0x51DB20(owner)` (body `0x634720`): ReloadRun over ReloadIdle. `gait` is the byte `(RTHuman+0x3C >> 2) & 7`
/// (`0x63474A..0x634752`) and `cell_type` the type word of the cell `0x6496B0` finds for `gait` as a key in the
/// HumanStateMachine pool `0xDF9990` (the default cell `[0xDF9A0C]` when there is none; `None` for a null cell). With a cell of
/// type [`CELL_TYPE_C888_6020`] any gait but 0 answers true (`0x6347C8`); otherwise only a gait of 2 or more (`0x6347DF`).
/// The mid-mission capture holds `[0xDF9A0C] = 0` and no row with a key below 8, so the cell is null there. An owner
/// without an RTHuman record answers false (`0x63473B`); the caller handles that.
pub fn owner_runs(gait: u8, cell_type: Option<u32>) -> bool {
    if cell_type == Some(CELL_TYPE_C888_6020) {
        gait != 0
    } else {
        gait > 1
    }
}

/// The body `0x0247CC20(guid, flag)`. Answers the body's `al`.
pub fn reload<H: FireHost + ?Sized>(guid: u32, mut flag: bool, mut rec: FireRecords<'_>, host: &mut H, ports: &mut ReloadPorts) -> Result<bool, String> {
    if guid == 0 || rec.weapon.owner == 0 {
        return Ok(false);
    }
    let rwp = rec.rwp.ok_or_else(|| format!("reload 0x{guid:08X}: no RuntimeWeaponProjectile row (0x247CC8D reads +0x50)"))?;
    let rw = rec.weapon;
    let owner = rw.owner;
    if rwp.flags & RWP_NO_ROUNDS_PER_RELOAD == 0 {
        rw.state |= RW_NEEDS_RELOAD;
    }
    let Some((clip_size, max_reserve)) = host.projectile_base(guid)? else { return Ok(false) };
    if rw.clip >= clip_size {
        return Ok(true);
    }
    if rw.reserve == 0 && max_reserve != RESERVE_INFINITE && !host.infinite_ammo(owner)? {
        return Ok(true);
    }
    if rwp.flags & RWP_HUMAN_HELD == 0 {
        flag = true;
    } else if !flag {
        if ports.owner_is_player_entry && rw.player == 0 {
            flag = true;
        } else {
            let Some(inv) = rec.inventory.as_deref_mut() else { return Ok(false) };
            if inv.flags & 4 != 0 || (inv.in_use != 0 && inv.in_use != guid) {
                return Ok(false);
            }
            // `0x247CDB5`: ReloadRun when `0x51DB20` answers true, else ReloadIdle.
            let action = if ports.owner_running { ACTION_RELOAD_RUN } else { ACTION_RELOAD_IDLE };
            ports.posts.push([owner, action, 0]);
        }
    }
    rw.state |= RW_RELOADING;
    if let Some(inv) = rec.inventory.as_deref_mut() {
        // INFERRED: the cell's `+0x20` is the owner's RuntimeInventory `+0x20` (the Xbox body writes it there, and
        // `FUN_0051B1E0` reads `INV+0x20` at `reloadweapon`).
        inv.in_use = guid;
    }
    unported(ports, 0x0247_CE21, "reload body: the player cell's [cell]=0, the VM call 0x245C3D1, 0xEDB244/0xEDB248 and the obfuscated call at 0x247CECD are not built");
    host.post_weapon_event([guid, EVENT_RELOAD_BEGIN, 0, owner])?;
    if flag {
        refill_complete(guid, true, rw, Some(rwp), rec.inventory.as_deref_mut(), host, ports)?;
    }
    Ok(true)
}

/// `0x51F760(weapon, RW, show)`: the refill `0x51F5C0` and the ReloadComplete post. `show` is the third argument; a
/// human-held weapon shows its magazine only when it is non-zero (`0x51F77D..0x51F7B7`).
pub fn refill_complete<H: FireHost + ?Sized>(
    guid: u32,
    show: bool,
    rw: &mut RuntimeWeapon,
    rwp: Option<&mut RuntimeWeaponProjectile>,
    _inventory: Option<&mut crate::firing::InventoryWords>,
    host: &mut H,
    ports: &mut ReloadPorts,
) -> Result<(), String> {
    let rwp = rwp.ok_or_else(|| format!("refill 0x{guid:08X}: no RuntimeWeaponProjectile row"))?;
    let human = rwp.flags & RWP_HUMAN_HELD != 0;
    let show = if human { show } else { true };
    // `0x51F5C0`: only with a reserve (or an infinite one) and a clip below iClipSize.
    if let Some((clip_size, max_reserve)) = host.projectile_base(guid)? {
        let infinite = max_reserve == RESERVE_INFINITE || host.infinite_ammo(rw.owner)?;
        if (rw.reserve > 0 || infinite) && rw.clip < clip_size {
            rw.clip = clip_size;
            if !infinite {
                rw.reserve -= 1;
            }
            rw.state &= 0xEE;
            if show {
                ports.magazine.push((guid, CLIP_SHOW_MAG));
                rw.state &= !RW_MAG_DROPPED;
            }
        }
    }
    if !human && rwp.flags & RWP_LINKED != 0 {
        unported(ports, 0x0051_F7C6, "refill: the linked weapon RWP+0x64 is not refilled");
    }
    if rw.parent == 0 {
        host.post_weapon_event([guid, EVENT_RELOAD_COMPLETE, 0, rw.owner])?;
    }
    Ok(())
}

/// `FUN_0051B1E0` on the clip event `reloadweapon`: refill the owner's weapon in use with `0x51F760(INV+0x20, 0, 0)`.
/// Answers whether a refill ran.
pub fn on_reloadweapon<H: FireHost + ?Sized>(rec: FireRecords<'_>, in_use: u32, host: &mut H, ports: &mut ReloadPorts) -> Result<bool, String> {
    if in_use == 0 {
        return Ok(false);
    }
    refill_complete(in_use, false, rec.weapon, rec.rwp, rec.inventory, host, ports)?;
    Ok(true)
}

/// The magazine clip events as `0x519C50` takes them: eject sets the dropped bit, show clears it. The model's switch
/// nodes follow [`ReloadPorts::magazine`].
pub fn on_magazine_event(guid: u32, event: u32, rw: &mut RuntimeWeapon, ports: &mut ReloadPorts) {
    match event {
        CLIP_EJECT_MAG if rw.state & RW_MAG_DROPPED == 0 => {
            rw.state |= RW_MAG_DROPPED;
            ports.magazine.push((guid, event));
        }
        CLIP_SHOW_MAG => {
            rw.state &= !RW_MAG_DROPPED;
            ports.magazine.push((guid, event));
        }
        CLIP_CREATE_MAG | CLIP_DESTROY_MAG => ports.magazine.push((guid, event)),
        _ => {}
    }
}

/// `FUN_0051C200` on ReloadIdle / ReloadRun ending (INFERRED to be the action's end): clear reloading and the fire delay;
/// clear the owner's in-use weapon unless the trigger is held (`RW+0x26 & 0x10`).
pub fn on_action_end(guid: u32, rw: &mut RuntimeWeapon, inventory: Option<&mut crate::firing::InventoryWords>) {
    rw.state &= !RW_RELOADING;
    rw.fire_delay = 0.0;
    if let Some(inv) = inventory {
        if rw.flags & 0x10 == 0 && inv.in_use == guid {
            inv.in_use = 0;
        }
    }
}

/// `FUN_0051C200`'s default path (`0x51C81E`) on a reload that another action cuts off: a gun with the reloading bit loses
/// it, and the owner's in-use weapon is cleared (`INV+0x20 = 0`).
pub fn on_cancel(rw: &mut RuntimeWeapon, inventory: Option<&mut crate::firing::InventoryWords>) {
    if rw.flags & 3 != 0 || rw.state & RW_RELOADING == 0 {
        return;
    }
    rw.state &= !RW_RELOADING;
    if let Some(inv) = inventory {
        inv.in_use = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::firing::InventoryWords;

    struct H {
        events: Vec<[u32; 4]>,
    }
    impl FireHost for H {
        fn weapon_record(&self, _: u32) -> Result<Option<crate::firing::WeaponRecord>, String> { Ok(None) }
        fn weapon_node(&mut self, _: u32, _: u32) -> Result<Option<[f32; 16]>, String> { Ok(None) }
        fn owner_actor(&mut self, _: u32) -> Result<bool, String> { Ok(false) }
        fn owner_node(&mut self, _: u32, _: u32) -> Result<Option<[f32; 16]>, String> { Ok(None) }
        fn ordnance_guard(&self) -> u32 { 1 }
        fn current_players(&self) -> Result<u32, String> { Ok(1) }
        fn damage_key(&self, _: u32) -> Result<Option<u32>, String> { Ok(None) }
        fn post_weapon_event(&mut self, r: [u32; 4]) -> Result<(), String> { self.events.push(r); Ok(()) }
        fn post_owner(&mut self, _: [u32; 3]) -> Result<(), String> { Ok(()) }
        fn post_fire_stance(&mut self, _: [u32; 4], _: u8) -> Result<(), String> { Ok(()) }
        fn post_aim_wait(&mut self, _: [u32; 7]) -> Result<(), String> { Ok(()) }
        fn post_camera(&mut self, _: [u32; 9]) -> Result<(), String> { Ok(()) }
        fn fire_animation(&mut self, _: u32, _: u32) -> Result<(), String> { Ok(()) }
        fn homing_launched(&mut self, _: u32, _: u32, _: u32) -> Result<(), String> { Ok(()) }
        fn alternating_fire(&self, _: u32) -> Result<Option<[u32; 2]>, String> { Ok(None) }
        fn infinite_ammo(&self, _: u32) -> Result<bool, String> { Ok(false) }
        fn projectile_base(&self, _: u32) -> Result<Option<(u16, u16)>, String> { Ok(Some((30, 90))) }
        fn weapon_effects(&self, _: u32) -> Result<Option<crate::stats::WeaponEffects>, String> { Ok(None) }
        fn muzzle_flash(&mut self, _: crate::firing::MuzzleFlash) -> Result<(), String> { Ok(()) }
        fn unported(&mut self, _: FireUnported, _: u32) {}
    }

    fn weapon() -> (RuntimeWeapon, RuntimeWeaponProjectile, InventoryWords) {
        let rw = RuntimeWeapon { owner: 9, player: 5, clip: 12, reserve: 3, ..RuntimeWeapon::default() };
        let rwp = RuntimeWeaponProjectile { flags: RWP_HUMAN_HELD, ..RuntimeWeaponProjectile::default() };
        (rw, rwp, InventoryWords { primary: 7, ..InventoryWords::default() })
    }

    #[test]
    fn the_hero_reload_posts_the_action_and_waits_for_the_clip() {
        let (mut rw, mut rwp, mut inv) = weapon();
        let (mut h, mut ports) = (H { events: vec![] }, ReloadPorts::default());
        let rec = FireRecords { weapon: &mut rw, rwp: Some(&mut rwp), inventory: Some(&mut inv), rt_human: None };
        assert_eq!(reload(7, false, rec, &mut h, &mut ports), Ok(true));
        assert_eq!(ports.posts, [[9, ACTION_RELOAD_IDLE, 0]]);
        assert_eq!((rw.clip, rw.reserve, rw.state & 1, inv.in_use), (12, 3, 1, 7), "no rounds move at the start");
        assert_eq!(h.events, [[7, EVENT_RELOAD_BEGIN, 0, 9]]);
        // the clip's reloadweapon event
        let rec = FireRecords { weapon: &mut rw, rwp: Some(&mut rwp), inventory: Some(&mut inv), rt_human: None };
        assert_eq!(on_reloadweapon(rec, 7, &mut h, &mut ports), Ok(true));
        assert_eq!((rw.clip, rw.reserve, rw.state & 0x11), (30, 2, 0));
        assert_eq!(h.events.last(), Some(&[7, EVENT_RELOAD_COMPLETE, 0, 9]));
    }

    #[test]
    fn the_run_answer_is_the_gait_byte_and_the_cell_type() {
        assert!([0u8, 1].iter().all(|&g| !owner_runs(g, None)), "a null cell: Still and Walk idle");
        assert!([2u8, 3, 4].iter().all(|&g| owner_runs(g, None)), "a null cell: above Walk runs");
        assert!(!owner_runs(0, Some(CELL_TYPE_C888_6020)) && owner_runs(1, Some(CELL_TYPE_C888_6020)), "the typed cell: any gait but Still");
        assert!(!owner_runs(1, Some(0x1234)), "another cell type falls to the gait test");
    }

    #[test]
    fn a_moving_owner_gets_reload_run_and_a_full_clip_does_nothing() {
        let (mut rw, mut rwp, mut inv) = weapon();
        let (mut h, mut ports) = (H { events: vec![] }, ReloadPorts { owner_running: true, ..Default::default() });
        let rec = FireRecords { weapon: &mut rw, rwp: Some(&mut rwp), inventory: Some(&mut inv), rt_human: None };
        reload(7, false, rec, &mut h, &mut ports).unwrap();
        assert_eq!(ports.posts, [[9, ACTION_RELOAD_RUN, 0]]);
        let (mut rw, mut rwp, mut inv) = weapon();
        rw.clip = 30;
        let mut ports = ReloadPorts::default();
        let rec = FireRecords { weapon: &mut rw, rwp: Some(&mut rwp), inventory: Some(&mut inv), rt_human: None };
        assert_eq!(reload(7, false, rec, &mut h, &mut ports), Ok(true));
        assert!(ports.posts.is_empty() && rw.state & 1 == 0);
    }

    #[test]
    fn no_reserve_reloads_nothing() {
        let (mut rw, mut rwp, mut inv) = weapon();
        rw.reserve = 0;
        let (mut h, mut ports) = (H { events: vec![] }, ReloadPorts::default());
        let rec = FireRecords { weapon: &mut rw, rwp: Some(&mut rwp), inventory: Some(&mut inv), rt_human: None };
        assert_eq!(reload(7, false, rec, &mut h, &mut ports), Ok(true));
        assert!(ports.posts.is_empty() && h.events.is_empty() && rw.state & 1 == 0);
    }

    #[test]
    fn an_npc_weapon_refills_at_once() {
        let (mut rw, mut rwp, mut inv) = weapon();
        rwp.flags = 0;
        let (mut h, mut ports) = (H { events: vec![] }, ReloadPorts::default());
        let rec = FireRecords { weapon: &mut rw, rwp: Some(&mut rwp), inventory: Some(&mut inv), rt_human: None };
        assert_eq!(reload(7, false, rec, &mut h, &mut ports), Ok(true));
        assert_eq!((rw.clip, rw.reserve, rw.state & 0x11), (30, 2, 0));
    }
}
