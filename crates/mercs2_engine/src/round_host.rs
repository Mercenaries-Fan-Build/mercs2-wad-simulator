//! The engine's [`RoundHost`] / [`SceneHost`] / [`KillHost`]: what the rounds' code reads and writes outside
//! `mercs2_combat`, answered from the engine's real containers: the [`GuidMap`]'s SceneObject rows and
//! RuntimeSceneObject records, the deferred delete queue `0x016E9778` and the weapon templates. A method whose
//! exe container the engine does not hold answers an `Err` naming that container; none answers a silent false
//! or `None`.
//!
//! [`GameplaySystems`](crate::gameplay::GameplaySystems) builds one each fixed step from the borrows it holds.
//!
//! The engine's [`FireHost`] ([`EngineFireHost`], the fire path's calls outside `mercs2_combat`) lives here too: the
//! weapons' second host, used by the on-foot mapper's weapon section and the weapon driver's fire ticks.

use std::cell::{Ref, RefCell, RefMut};
use std::collections::BTreeSet;

use mercs2_core::delete_queue::{DeleteQueue, DeleteRecord};
use mercs2_core::GuidMap;

use crate::combat::components::WeaponFrame;
use crate::combat::firing::{FireHost, WeaponRecord};
use crate::combat::round_spawn::{FakeProjectileRow, FlightNoise, KillHost, KillRecord, RoundHost, SceneHost, SceneObjectRow, SceneRecord};
use crate::combat::{ControllerVelocity, ProjectilePhysics, WeaponTemplates};
use crate::game_world::StreamingWorld;

/// The engine's rounds host for one step.
pub struct EngineRoundHost<'a> {
    /// The SceneObject rows `0x017C02D8` and RuntimeSceneObject records `0x00DF9C90`, borrowed per call: the delete
    /// queue's consumer destroys streamed keys through [`Self::stream`], which shares the map (the fire host's
    /// hardpoint lookups borrow the same map between the round spawn's calls).
    pub guids: &'a RefCell<GuidMap>,
    /// The deferred delete queue `0x016E9778`, kept across steps by its owner.
    pub queue: &'a mut DeleteQueue,
    /// The worldentity's weapon and ammo template rows; `None` until the level's templates load.
    pub templates: Option<&'a WeaponTemplates>,
    /// The byte `[0x01175D29]` ([`RoundHost::set_deleting`]).
    pub deleting: bool,
    /// The streaming world the delete consumer (`FUN_004F2A90`) checks, deactivates and destroys keys through; `None`
    /// without one, where those calls answer an error naming what they need.
    pub stream: Option<&'a RefCell<StreamingWorld>>,
    /// The player roster (the Players container `0x00DF9B90` and relation `0x00DF9BE0`) the delete check reads: the
    /// fixed step's player world; `None` without one, where the check answers an error.
    pub players: Option<&'a mercs2_player::PlayerWorld>,
    /// The unheld containers the round spawn has reported, by address (one `[unported]` line each).
    pub reported: &'a mut BTreeSet<u32>,
}

/// An `Err` for a read or write of `what`, whose exe container the engine does not hold.
fn unheld(guid: u32, what: &str) -> String {
    format!("0x{guid:08X}: {what} is not held by the engine")
}

impl EngineRoundHost<'_> {
    fn templates(&self, guid: u32, what: &str) -> Result<&WeaponTemplates, String> {
        self.templates.ok_or_else(|| format!("0x{guid:08X}: {what}: the weapon templates are not loaded"))
    }
    fn gm(&self) -> Result<Ref<'_, GuidMap>, String> {
        self.guids.try_borrow().map_err(|_| "the rounds' host: the GuidMap is mutably borrowed".to_string())
    }
    fn gm_mut(&self) -> Result<RefMut<'_, GuidMap>, String> {
        self.guids.try_borrow_mut().map_err(|_| "the rounds' host: the GuidMap is borrowed".to_string())
    }
    /// The streaming world for the delete consumer's call `what` on `guid`.
    fn stream(&self, guid: u32, what: &str) -> Result<RefMut<'_, StreamingWorld>, String> {
        let s = self.stream.ok_or_else(|| unheld(guid, &format!("{what} (no streaming world is attached)")))?;
        s.try_borrow_mut().map_err(|_| format!("0x{guid:08X}: {what}: the streaming world is borrowed"))
    }

    /// One `[unported]` line for the round spawn reaching `what` at `address` (user rule 2026-12-05).
    fn report(&mut self, address: u32, template: u32, what: &str) {
        if self.reported.insert(address) {
            println!("[unported] FUN_00531850 0x{address:08X}: {what} (template 0x{template:08X}; weapons stream) is not held by the engine: it answers nothing");
        }
    }
}

impl SceneHost for EngineRoundHost<'_> {
    /// `FUN_00434F80` on `guid`'s SceneObject row ([`GuidMap::scene_frame`]): the position, the frame word 1
    /// (G26), the stored i16s read back. No row: the null read at `0x00434F95` (retail defect catalog 41).
    fn scene_frame(&self, guid: u32) -> Result<WeaponFrame, String> {
        let (pos, quat) = self
            .gm()?
            .scene_frame(guid)
            .ok_or_else(|| format!("0x{guid:08X}: FUN_00434F80 0x00434F95: no SceneObject row, which retail reads through null"))?;
        Ok(WeaponFrame { pos, stamp: 1, quat })
    }

    /// SetTransform `FUN_006658B0` ([`GuidMap::set_transform`]). No SceneObject row: an error.
    fn set_transform(&mut self, guid: u32, frame: &WeaponFrame) -> Result<(), String> {
        if !self.gm_mut()?.set_transform(guid, frame.pos, frame.quat) {
            return Err(format!("0x{guid:08X}: SetTransform FUN_006658B0 on a guid with no SceneObject row"));
        }
        Ok(())
    }

    fn write_scene_row(&mut self, guid: u32, pos: [f32; 3], quat: [i16; 4]) -> Result<bool, String> {
        Ok(self.gm_mut()?.write_scene_row(guid, pos, quat))
    }

    /// `guid`'s RuntimeSceneObject record ([`GuidMap::runtime_scene`]); none without one, as the exe's lookups
    /// answer it: the handle refresh `FUN_004350E0` leaves the handle's record 0 (`0x004350FA`), which the
    /// round's readers skip (`0x0052FD7A`, `0x0052FE4F`), and the getter `FUN_00649C60` answers 0 (`0x00649CA5`).
    fn scene_record(&self, guid: u32) -> Result<Option<SceneRecord>, String> {
        Ok(self
            .gm()?
            .runtime_scene(guid)
            .map(|r| SceneRecord { frame: WeaponFrame { pos: r.pos, stamp: r.stamp, quat: r.quat }, instance: r.render_object }))
    }

    /// The frame write through the record a [`scene_record`](SceneHost::scene_record) found (the exe writes through
    /// that record's pointer); the record gone in between is an error.
    fn set_scene_record(&mut self, guid: u32, frame: &WeaponFrame) -> Result<(), String> {
        let mut gm = self.gm_mut()?;
        let r = gm
            .runtime_scene_mut(guid)
            .ok_or_else(|| format!("0x{guid:08X}: the RuntimeSceneObject record the round's lookup found is gone before its frame write"))?;
        (r.pos, r.stamp, r.quat) = (frame.pos, frame.stamp, frame.quat);
        Ok(())
    }

    /// The render object's `+0x30` dword minus 1 (`0x0052FDC5`, `0x005302B1`), on the record that holds it. The
    /// exe decrements through the render object a found record's `+0x34` gave; no record holding it is an error.
    fn instance_countdown(&mut self, instance: u32) -> Result<(), String> {
        let mut gm = self.gm_mut()?;
        let r = gm
            .runtime_scene_of_render_object_mut(instance)
            .ok_or_else(|| format!("render object 0x{instance:08X}: no RuntimeSceneObject record holds it"))?;
        r.render_countdown = r.render_countdown.wrapping_sub(1);
        Ok(())
    }

    fn fake_row(&self, guid: u32) -> Result<Option<FakeProjectileRow>, String> {
        Err(unheld(guid, "the RuntimeFakeProjectile container 0x017BED98"))
    }
    fn set_fake_row(&mut self, guid: u32, _row: &FakeProjectileRow) -> Result<bool, String> {
        Err(unheld(guid, "the RuntimeFakeProjectile container 0x017BED98"))
    }
    fn remove_fake_row(&mut self, guid: u32) -> Result<(), String> {
        Err(unheld(guid, "the RuntimeFakeProjectile container 0x017BED98"))
    }
}

impl RoundHost for EngineRoundHost<'_> {
    /// The round spawn's PhysicalLink read (`0x0053185B`): the container `0x00DF6D88` the spawn reads is not held here;
    /// UNPORTED, answered as no row (the round spawn's own reads, reported by [`Self::spawn`]).
    fn physical_link_row(&self, _guid: u32) -> Result<bool, String> {
        Ok(false)
    }
    /// The round spawn's `_PropPhysics` read: the container `0x017BC138` is not held here; UNPORTED, no row.
    fn prop_physics_row(&self, _guid: u32) -> Result<bool, String> {
        Ok(false)
    }
    /// The round spawn's ModelName read: the container `0x00DF6C08` is not held here; UNPORTED, no row.
    fn model_name_row(&self, _guid: u32) -> Result<Option<u32>, String> {
        Ok(None)
    }
    /// The worldentity's ProjectilePhysics rows (`0x017BCB88`) by key ([`WeaponTemplates::projectile_physics`]).
    fn projectile_physics_row(&self, guid: u32) -> Result<Option<ProjectilePhysics>, String> {
        Ok(self.templates(guid, "the ProjectilePhysics container 0x017BCB88")?.projectile_physics.get(&guid).copied())
    }
    /// The worldentity's DamageKey rows (`0x017BDF38`) by key ([`WeaponTemplates::damage_key`]).
    fn damage_key_row(&self, guid: u32) -> Result<Option<u32>, String> {
        Ok(self.templates(guid, "the DamageKey container 0x017BDF38")?.damage_key.get(&guid).copied())
    }
    fn hibernation_row(&self, guid: u32) -> Result<Option<u16>, String> {
        Err(unheld(guid, "the HibernationControl container 0x017BD178"))
    }
    fn flight_noise_row(&self, guid: u32) -> Result<Option<FlightNoise>, String> {
        Err(unheld(guid, "the FlightNoise container 0x017BCBD8"))
    }
    /// The worldentity's ControllerVelocity rows (`0x017BCB38`) by key ([`WeaponTemplates::controller_velocity`]).
    fn controller_velocity_row(&self, guid: u32) -> Result<Option<ControllerVelocity>, String> {
        Ok(self.templates(guid, "the ControllerVelocity container 0x017BCB38")?.controller_velocity.get(&guid).copied())
    }
    /// `guid`'s SceneObject row: its template (`+0x14`) and its state word `+0x18`, of which the GuidMap holds
    /// bits 12..13 (the only bits the rounds' code reads, `& 0x3000` at `0x00531B64`); the rest read as 0.
    fn scene_object(&self, guid: u32) -> Result<Option<SceneObjectRow>, String> {
        Ok(self.gm()?.scene(guid).map(|r| SceneObjectRow { template: r.template, state: u16::from(r.state) << 12 }))
    }
    /// The spawn worker `FUN_006746D0` for a round (`0x00531986`): UNPORTED here (the engine's spawn worker lives on the
    /// streaming world, which the rounds' host does not reach), reported once with the round spawn's reads of
    /// PhysicalLink `0x00DF6D88`, `_PropPhysics` `0x017BC138` and ModelName `0x00DF6C08`, which answered no row; it makes
    /// no round (0), so the spawn answers 0.
    fn spawn(&mut self, template: u32, _xf: &WeaponFrame) -> Result<u32, String> {
        self.report(
            0x0053_1986,
            template,
            "the spawn worker FUN_006746D0 for a round, and the template's PhysicalLink 0x00DF6D88 / _PropPhysics 0x017BC138 / ModelName 0x00DF6C08 rows (read as none)",
        );
        Ok(0)
    }
    fn place(&mut self, guid: u32, _xf: &WeaponFrame) -> Result<(), String> {
        Err(unheld(guid, "a relaunched round's place (FUN_00520ED0 -> FUN_004FD6E0)"))
    }
    fn activate(&mut self, guid: u32) -> Result<(), String> {
        Err(unheld(guid, "a relaunched round's activation FUN_004F8DA0(guid, 0, 1, 1)"))
    }
    fn mark_sound(&mut self, guid: u32) -> Result<(), String> {
        Err(unheld(guid, "the RuntimeSoundEffect container 0x017BF068"))
    }
    fn mark_scene(&mut self, guid: u32) -> Result<(), String> {
        Err(unheld(guid, "the SceneObject +0x1A byte (0x00531CEE)"))
    }
    fn model_test(&mut self, guid: u32) -> Result<(bool, bool), String> {
        Err(unheld(guid, "the model test FUN_0052F390"))
    }
    fn body_velocity(&mut self, guid: u32) -> Result<Option<[f32; 3]>, String> {
        Err(unheld(guid, "the physics object FUN_00432740"))
    }
    fn set_body_velocity(&mut self, guid: u32, _v: [f32; 3]) -> Result<bool, String> {
        Err(unheld(guid, "the physics object FUN_00432740"))
    }
    fn player_aim(&self, player: u32) -> Result<Option<([f32; 3], [f32; 3])>, String> {
        Err(unheld(player, "the Players container 0x00DF9B90"))
    }
    fn owner_stance(&mut self, guid: u32) -> Result<Option<u32>, String> {
        Err(unheld(guid, "the physics object FUN_00432740 +0x414"))
    }
    fn random_vector(&mut self) -> Result<[f32; 3], String> {
        Err(unheld(0, "the random vector FUN_006C2000"))
    }
    /// `FUN_00665590`: a negative id returns at once (`0x006655A1`); any other sets its bit in `guid`'s `Flags` row
    /// `0x00DF6D08` ([`GuidMap::signature_add`]).
    fn row_added(&mut self, guid: u32, id: i16) -> Result<(), String> {
        self.gm_mut()?.signature_add(guid, id)
    }
    fn weapon_row(&self, weapon: u32) -> Result<Option<(u32, u32)>, String> {
        Err(unheld(weapon, "the RuntimeWeapon container 0x017BEC08"))
    }
    fn association_row(&self, guid: u32) -> Result<Option<u32>, String> {
        Err(unheld(guid, "the Association container 0x00DF7F88"))
    }
    fn instance_acquire(&mut self, key: u32) -> Result<u32, String> {
        Err(unheld(key, "the pool return's instance (FUN_00649C60, 0x00649DE0)"))
    }
    fn instance_park(&mut self, instance: u32) -> Result<(), String> {
        Err(unheld(instance, "the model instance's vtable +0x30 (0x0053172A)"))
    }
    fn instance_drop(&mut self, key: u32, _instance: u32) -> Result<(), String> {
        Err(unheld(key, "the instance drop FUN_00649CB0 (0x0053174E)"))
    }
    fn instance_free(&mut self, instance: u32) -> Result<(), String> {
        Err(unheld(instance, "the instance free list [[0x00E7ADFC]+0x104]"))
    }
    /// `FUN_004F30D0` with `{guid, 0}` ([`DeleteQueue::push`]).
    fn queue_delete(&mut self, guid: u32) {
        self.queue.push(DeleteRecord { guid, bytes: [0; 4] });
    }
    fn delete_queue(&mut self) -> &mut DeleteQueue {
        self.queue
    }
    /// `FUN_004F6AB0` on a streamed key ([`StreamingWorld::delete_deactivate`]).
    fn deactivate(&mut self, guid: u32) -> Result<Vec<i16>, String> {
        Ok(self.stream(guid, "the deactivation FUN_004F6AB0")?.delete_deactivate(guid))
    }
    /// `FUN_006656D0`: a negative id returns at once (`0x006656E0`); any other clears its bit in `guid`'s `Flags` row
    /// `0x00DF6D08` ([`GuidMap::signature_remove`]).
    fn row_removed(&mut self, guid: u32, id: i16) -> Result<(), String> {
        self.gm_mut()?.signature_remove(guid, id)
    }
    fn unmark_sound(&mut self, guid: u32) -> Result<(), String> {
        Err(unheld(guid, "the RuntimeSoundEffect container 0x017BF068"))
    }
    /// `FUN_004F2980` ([`StreamingWorld::delete_check`]) on the step's roster.
    fn delete_check(&mut self, guid: u32, b4: u8, b6: u8, b5: u8) -> Result<bool, String> {
        let players = self.players.ok_or_else(|| unheld(guid, "the delete check FUN_004F2980 (0x00471D40): the Players container 0x00DF9B90 (no roster)"))?;
        StreamingWorld::delete_check(players, guid, b4, b6, b5)
    }
    /// The id row test ([`StreamingWorld::delete_id_row`]).
    fn id_row(&self, guid: u32) -> Result<bool, String> {
        let s = self.stream.ok_or_else(|| unheld(guid, "the id bitset 0x00DF6D08 (no streaming world is attached)"))?;
        let s = s.try_borrow().map_err(|_| format!("0x{guid:08X}: the id bitset 0x00DF6D08: the streaming world is mutably borrowed"))?;
        Ok(s.delete_id_row(guid))
    }
    /// The delete listener table `0x00DCEB80` (`[0x00DCEBC4]` = 4 in both captures: `0x006B7720`, `0x006C4EB0`,
    /// `0x00540460`, `0x00501ED0`), none of them ported: one line naming them and the key, and the consumer goes on as
    /// it would after listeners that did nothing.
    fn delete_listeners(&mut self, guid: u32) -> Result<(), String> {
        eprintln!(
            "[delete] LOG: FUN_004F2A90 0x004F2B44 the delete listeners 0x00DCEB80 (0x006B7720, 0x006C4EB0, 0x00540460, 0x00501ED0; not ported, owner unassigned) of 0x{guid:08X}: none run"
        );
        Ok(())
    }
    fn set_deleting(&mut self, on: bool) {
        self.deleting = on;
    }
    /// `FUN_006748C0` on `[0x01176108]` ([`StreamingWorld::delete_notify`]).
    fn delete_notify(&mut self, world: &mut mercs2_core::World, guid: u32, b7: u8, _b4: u8, _b6: u8, b5: u8) -> Result<Vec<i16>, String> {
        self.stream(guid, "FUN_006748C0 on [0x01176108]")?.delete_notify(world, guid, b7, b5)
    }
    /// `FUN_004F2C70` (`0x006B1C90` in both captures): the second-stage queue `0x017117E0`, whose consumer is not read
    /// or ported: one line naming it and the record, and the consumer goes on as if the record were queued.
    fn queue_freed(&mut self, record: &DeleteRecord) -> Result<(), String> {
        eprintln!(
            "[delete] LOG: FUN_004F2A90 0x004F2B9F FUN_004F2C70 the second-stage queue 0x017117E0 (0x006B1C90; consumer not read, not ported, owner unassigned): record {{0x{:08X}, {:02X?}}} not queued",
            record.guid, record.bytes
        );
        Ok(())
    }
}

impl KillHost for EngineRoundHost<'_> {
    fn kill_ignored(&mut self, guid: u32) -> Result<bool, String> {
        Err(unheld(guid, "FUN_006CD910"))
    }
    fn light_or_flare_row(&self, guid: u32) -> Result<bool, String> {
        Err(unheld(guid, "the LightObject 0x017BEB18 / FlareObject 0x017BE4D8 containers"))
    }
    fn human_state_row(&self, guid: u32) -> Result<bool, String> {
        Err(unheld(guid, "the HumanStateMachine container 0x00DF9990"))
    }
    fn mark_layer(&mut self, guid: u32) -> Result<(), String> {
        Err(unheld(guid, "the RuntimeLayerId mark (0x005235A6)"))
    }
    fn health_row(&self, guid: u32) -> Result<Option<[f32; 2]>, String> {
        Err(unheld(guid, "the RuntimeHealth container 0x017BEF78"))
    }
    fn set_health(&mut self, guid: u32, _cur: f32) -> Result<(), String> {
        Err(unheld(guid, "the RuntimeHealth container 0x017BEF78"))
    }
    fn kill_nodes(&mut self, guid: u32, _destroy_msgs: bool) -> Result<(), String> {
        Err(unheld(guid, "the RuntimeNodeHealth container 0x017BEFC8"))
    }
    fn instance_claim(&mut self, instance: u32) -> Result<bool, String> {
        Err(unheld(instance, "the model instance +0x10 (0x005236F7)"))
    }
    fn kill_rows(&mut self, guid: u32) -> Result<(), String> {
        Err(unheld(guid, "the RtTickDamage 0x017BFBF8 / RuntimeHomingTarget 0x017BF748 containers"))
    }
    fn kill_notify(&mut self, guid: u32) -> Result<(), String> {
        Err(unheld(guid, "FUN_0050F7E0"))
    }
    fn kill_links(&mut self, guid: u32) -> Result<(), String> {
        Err(unheld(guid, "the RuntimePhysicalLink weapon loop (0x00523755, FUN_005219A0)"))
    }
    fn spawn_on_death(&mut self, record: &KillRecord) -> Result<(), String> {
        Err(unheld(record.guid, "the SpawnOnDeath block (0x00523801)"))
    }
    fn on_death_script(&mut self, guid: u32) -> Result<(), String> {
        Err(unheld(guid, "the OnDeath Lua call (0x005246E9)"))
    }
    fn killed_by_player(&mut self, record: &KillRecord) -> Result<(), String> {
        Err(unheld(record.guid, "the KilledByPlayer Lua call (0x00524839)"))
    }
    /// The human tail `FUN_00521700`: the NPC stream's, not ported.
    fn kill_human(&mut self, guid: u32) -> Result<(), String> {
        Err(unheld(guid, "the human kill tail FUN_00521700 (not ported)"))
    }
    /// The "other" tail `0x00524864`–`0x005249DD`: not ported.
    fn kill_other(&mut self, guid: u32) -> Result<(), String> {
        Err(unheld(guid, "the kill tail of a guid neither round nor human, 0x00524864..0x005249DD (not ported)"))
    }
    fn kill_done(&mut self, record: &KillRecord) -> Result<(), String> {
        Err(unheld(record.guid, "FUN_004D5140"))
    }
}

/// `[0x00D1475C]`: 1 in the static file and both captures (`Airstrike.SpawnOrdnance` clears it around its spawn; the port
/// does not port that clear).
const ORDNANCE_GUARD: u32 = 1;
/// The RuntimeSceneObject `+0x20` byte the round loop tests for the muzzle effects (`0x0051EB80`): `0x04` for both
/// captured weapons G3 runs (MM Assault Rifle, NG Carbine). STAND-IN (inventory row 26): the GuidMap does not hold the
/// byte and its writer is not read; the captures' value is answered for every weapon with a record.
const RECORD_BYTE_20: u8 = 0x04;

/// The engine's [`FireHost`]: the weapon's records and hardpoints from the GuidMap and the streaming world, the template
/// rows, snapshots of the ECS rows the fire path tests (taken by the caller before the pass), and the posts, which it
/// collects for the caller (the weapon event queue `0x01271990` and the camera message ring `0x011C2B68` are the
/// script host's). The posts no stream has ported are reported once each (user rule 2026-12-05) and do nothing.
pub struct EngineFireHost<'a> {
    pub guids: &'a RefCell<GuidMap>,
    /// The streaming world, whose model instances answer the hardpoints; `None` without one (a lookup is then an error).
    pub stream: Option<&'a RefCell<crate::game_world::StreamingWorld>>,
    pub templates: Option<&'a WeaponTemplates>,
    /// The keys whose PhysicsActor row (`0x017BF888`) holds a human character proxy, the object whose vtable `+0xE0`
    /// answers 1 (INFERRED from the on-foot mapper's same test on the hero, `0x0069C1C5`).
    pub actors: &'a BTreeSet<u32>,
    /// The keys with a CheatInfiniteAmmo row (`0x00DF9B10`).
    pub infinite: &'a BTreeSet<u32>,
    /// The weapons whose RuntimeWeaponProjectile `+0x50` has `0x2000` (linked / alternating).
    pub linked: &'a BTreeSet<u32>,
    /// `FUN_006CDAC0`: the joined players.
    pub players: u32,
    /// The weapon events posted (`FUN_00520DB0`), in order.
    pub events: &'a mut Vec<[u32; 4]>,
    /// The camera messages posted (`FUN_004BDC60`), in order.
    pub camera: &'a mut Vec<[u32; 9]>,
    /// The addresses already reported.
    pub reported: &'a RefCell<BTreeSet<u32>>,
}

impl EngineFireHost<'_> {
    fn report(&self, address: u32, what: &str) {
        if self.reported.borrow_mut().insert(address) {
            println!("[unported] fire path 0x{address:08X}: {what}: it does nothing");
        }
    }

    fn hardpoint(&self, key: u32, hash: u32, at: &str) -> Result<Option<[f32; 16]>, String> {
        let stream = self.stream.ok_or_else(|| format!("{at}: 0x{key:08X}'s hardpoint 0x{hash:08X}: no streaming world holds the model instances"))?;
        let mut s = stream.try_borrow_mut().map_err(|_| format!("{at}: the streaming world is borrowed during the fire path"))?;
        s.instance_hardpoint(crate::game_world::HardpointLookup::FindTransforms, key, hash).map_err(|e| format!("{at}: {e}"))
    }
}

impl FireHost for EngineFireHost<'_> {
    /// The weapon's RuntimeSceneObject record ([`GuidMap::runtime_scene`]), its `+0x20` the captures' `0x04` (`RECORD_BYTE_20`).
    fn weapon_record(&self, weapon: u32) -> Result<Option<WeaponRecord>, String> {
        let guids = self.guids.try_borrow().map_err(|_| "the fire host: the GuidMap is borrowed mutably".to_string())?;
        Ok(guids.runtime_scene(weapon).map(|_| WeaponRecord { byte_20: RECORD_BYTE_20 }))
    }
    /// `0x00688770` on the weapon's model instance: [`crate::game_world::StreamingWorld::instance_hardpoint`].
    fn weapon_node(&mut self, weapon: u32, hash: u32) -> Result<Option<[f32; 16]>, String> {
        self.hardpoint(weapon, hash, "FUN_0051A4A0")
    }
    fn owner_actor(&mut self, owner: u32) -> Result<bool, String> {
        Ok(self.actors.contains(&owner))
    }
    /// `0x00521350` then `0x00688770`: the owner's model instance's hardpoint (INFERRED: `0x00521350` answers the
    /// PhysicsActor object's model instance, the owner's own).
    fn owner_node(&mut self, owner: u32, hash: u32) -> Result<Option<[f32; 16]>, String> {
        self.hardpoint(owner, hash, "FUN_0051A740 0x0051ABDE")
    }
    fn ordnance_guard(&self) -> u32 {
        ORDNANCE_GUARD
    }
    fn current_players(&self) -> Result<u32, String> {
        Ok(self.players)
    }
    fn damage_key(&self, template: u32) -> Result<Option<u32>, String> {
        let t = self.templates.ok_or_else(|| format!("0x{template:08X}: the DamageKey rows: the weapon templates are not loaded"))?;
        Ok(t.damage_key.get(&template).copied())
    }
    fn post_weapon_event(&mut self, record: [u32; 4]) -> Result<(), String> {
        self.events.push(record);
        Ok(())
    }
    fn post_owner(&mut self, record: [u32; 3]) -> Result<(), String> {
        self.report(0x0042_3D10, &format!("the 3-word owner post FUN_00423D10 (id 0x{:08X}; its queue's readers not ported, no stream assigned)", record[1]));
        Ok(())
    }
    fn post_fire_stance(&mut self, _record: [u32; 4], _byte: u8) -> Result<(), String> {
        self.report(0x004F_2280, "the owner's fire-stance post FUN_004F2280 (anim stream)");
        Ok(())
    }
    fn post_aim_wait(&mut self, _record: [u32; 7]) -> Result<(), String> {
        self.report(0x0052_0C70, "the aim-wait ring FUN_00520C70 (0x0126A528; its reader not ported, anim stream)");
        Ok(())
    }
    fn post_camera(&mut self, record: [u32; 9]) -> Result<(), String> {
        self.camera.push(record);
        Ok(())
    }
    fn fire_animation(&mut self, _class: u32, _owner: u32) -> Result<(), String> {
        self.report(0x0058_9560, "the owner's fire animation select FUN_00589560 (anim stream)");
        Ok(())
    }
    fn homing_launched(&mut self, _owner: u32, _weapon: u32, _round: u32) -> Result<(), String> {
        self.report(0x0052_D120, "HomingLaunched FUN_0052D120 (weapons stream, homing)");
        Ok(())
    }
    /// RuntimeAlternatingFire (`0x017BECA8`): none of the 53 human-held RuntimeWeaponProjectile rows of the five captures
    /// has a row, and every row (3) is a weapon whose `+0x50` has `0x2000` (PROVEN, `handoff/parity/ws-weapons48/
    /// census.txt`); the container's builder is not read. A weapon without `0x2000` has no row; one with it reaching
    /// this read is reported and answered as no row (the unread builder; vehicle / linked guns).
    fn alternating_fire(&self, weapon: u32) -> Result<Option<[u32; 2]>, String> {
        if self.linked.contains(&weapon) {
            self.report(0x0051_E1A7, "CanFire's RuntimeAlternatingFire 0x017BECA8 read of a linked weapon (RWP +0x50 & 0x2000; the container's builder not read; vehicles stream): no row");
        }
        Ok(None)
    }
    fn infinite_ammo(&self, owner: u32) -> Result<bool, String> {
        Ok(self.infinite.contains(&owner))
    }
    /// WeaponProjectileBase (`0x017BC778`): the weapon's own row, else its SceneObject template's.
    fn projectile_base(&self, weapon: u32) -> Result<Option<(u16, u16)>, String> {
        let t = self.templates.ok_or_else(|| format!("0x{weapon:08X}: WeaponProjectileBase: the weapon templates are not loaded"))?;
        let row = match t.projectile_base.get(&weapon) {
            Some(r) => Some(r),
            None => {
                let template = self.guids.try_borrow().map_err(|_| "the fire host: the GuidMap is borrowed mutably".to_string())?.scene(weapon).map_or(0, |r| r.template);
                t.projectile_base.get(&template)
            }
        };
        Ok(row.map(|r| (r.clip_size, r.max_ammo_reserve)))
    }
}

/// The snapshots [`EngineFireHost`] answers from, taken from the ECS world: the keys whose entity has a human physics
/// actor, the keys with CheatInfiniteAmmo, and the linked weapons (RWP `+0x50 & 0x2000`).
pub fn fire_snapshots(world: &mercs2_core::World, guids: &GuidMap) -> (BTreeSet<u32>, BTreeSet<u32>, BTreeSet<u32>) {
    use crate::combat::components::{RuntimeWeaponProjectile, RWP_LINKED};
    let keys = |es: Vec<mercs2_core::Entity>| es.into_iter().filter_map(|e| guids.key_of(e)).collect::<BTreeSet<u32>>();
    let actors = keys(world.query::<(mercs2_core::Entity, &crate::physics::hkp::character::HumanPhysicsActor)>().iter().map(|(e, _)| e).collect());
    let infinite = keys(world.query::<(mercs2_core::Entity, &crate::combat::CheatInfiniteAmmo)>().iter().map(|(e, _)| e).collect());
    let linked = keys(world.query::<(mercs2_core::Entity, &RuntimeWeaponProjectile)>().iter().filter(|(_, p)| p.flags & RWP_LINKED != 0).map(|(e, _)| e).collect());
    (actors, infinite, linked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mercs2_core::{RuntimeSceneObject, SceneRow};

    fn host<'a>(guids: &'a RefCell<GuidMap>, queue: &'a mut DeleteQueue, reported: &'a mut BTreeSet<u32>) -> EngineRoundHost<'a> {
        EngineRoundHost { guids, queue, templates: None, deleting: false, stream: None, players: None, reported }
    }

    /// The scene reads answer from the GuidMap: the SceneObject frame (stored i16s, word 1), the state bits,
    /// and the RuntimeSceneObject record with its render object's countdown. A guid without a row is an error
    /// naming the null read; one without a record has none (`0x004350FA`, `0x00649CA5`), and a write or countdown
    /// through a record that is not there is an error.
    #[test]
    fn the_scene_reads_answer_from_the_guid_map() {
        let (gm, mut q, mut rep) = (RefCell::new(GuidMap::new()), DeleteQueue::default(), BTreeSet::new());
        gm.borrow_mut().set_scene(7, SceneRow { pos: [1.0, 2.0, 3.0], quat: [0.0, 0.0, 0.0, 1.0], template: 0x8000_0042, state: 2 });
        let mut h = host(&gm, &mut q, &mut rep);
        assert_eq!(h.scene_frame(7), Ok(WeaponFrame { pos: [1.0, 2.0, 3.0], stamp: 1, quat: [0.0, 0.0, 0.0, 1.0] }));
        assert_eq!(h.scene_object(7), Ok(Some(SceneObjectRow { template: 0x8000_0042, state: 0x2000 })));
        assert_eq!(h.scene_object(8), Ok(None));
        assert!(h.scene_frame(8).unwrap_err().contains("0x00434F95"));
        assert_eq!(h.scene_record(7), Ok(None), "no record: the exe's lookups answer 0");
        let f0 = WeaponFrame { pos: [5.0; 3], stamp: 9, quat: [0.0, 1.0, 0.0, 0.0] };
        assert!(h.set_scene_record(7, &f0).unwrap_err().contains("is gone"));
        assert!(h.write_scene_row(7, [4.0; 3], [0, 0, 0, 32000]).unwrap());
        h.guids.borrow_mut().insert_runtime_scene(
            7,
            RuntimeSceneObject {
                pos: [0.0; 3],
                stamp: 3,
                quat: [0.0, 0.0, 0.0, 1.0],
                wake_radius: 0,
                model_instance: 0,
                render_object: 0x55,
                render_countdown: 2,
            },
        );
        let f = WeaponFrame { pos: [5.0; 3], stamp: 9, quat: [0.0, 1.0, 0.0, 0.0] };
        h.set_scene_record(7, &f).unwrap();
        assert_eq!(h.scene_record(7), Ok(Some(SceneRecord { frame: f, instance: 0x55 })));
        h.instance_countdown(0x55).unwrap();
        assert_eq!(h.guids.borrow().runtime_scene(7).unwrap().render_countdown, 1);
        assert!(h.instance_countdown(0x56).unwrap_err().contains("no RuntimeSceneObject record holds it"));
    }

    /// The game's round pass through the engine host: a round whose SceneObject row the GuidMap lacks is refused
    /// at the step's pose fetch, naming the null read `0x00434F95`, before it submits a ray; with its row the
    /// step submits its ray.
    #[test]
    fn the_round_pass_reads_the_scene_frame_from_the_guid_map() {
        use crate::combat::components::{RuntimeProjectile, PF_EVERY_FRAME, PF_LAUNCHED, PF_REGISTERED};
        use crate::combat::projectile::{projectile_pass, FlightState};
        let run = |row: bool| {
            let (gm, mut q, mut rep) = (RefCell::new(GuidMap::new()), DeleteQueue::default(), BTreeSet::new());
            if row {
                gm.borrow_mut().set_scene(0x4000_0001, SceneRow { pos: [0.0; 3], quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 2 });
            }
            let mut world = mercs2_core::World::new();
            let rec = RuntimeProjectile {
                pose: WeaponFrame { pos: [0.0; 3], stamp: 0, quat: [0.0, 0.0, 0.0, 1.0] },
                ray: 0,
                travelled: 0.0,
                dt_acc: 0.0,
                pull_back: 0.0,
                penetrated: 0,
                weapon: 0,
                ignore: 0,
                association: 0,
                gravity_scale: 0.0,
                speed: 42.5,
                hibernation: 0.0,
                linked: [0; 4],
                flags: PF_LAUNCHED | PF_REGISTERED | PF_EVERY_FRAME,
            };
            let e = world.spawn((rec,));
            let mut state = FlightState::default();
            state.table.insert(0x4000_0001, e);
            let links = mercs2_core::RuntimePhysicalLinks::new();
            let frame = crate::combat::GameplayFrame { gravity: [0.0, -9.0, 0.0], viewers: [None; mercs2_core::hibernation::MAX_VIEWERS], links: &links, actors: &crate::combat::NoPhysicsActorRows };
            let water = crate::water_sim::WaterWorld::new();
            let matrix = crate::combat::ModifierMatrix::new();
            let templates = WeaponTemplates::default();
            let mut h = host(&gm, &mut q, &mut rep);
            h.templates = Some(&templates);
            let got = projectile_pass(&mut world, 1.0 / 60.0, &frame, &water.waterline(), &matrix, &mut state, &mut h);
            let ray = world.get::<&RuntimeProjectile>(e).unwrap().ray;
            (got, ray)
        };
        let (got, ray) = run(false);
        let err = got.unwrap_err();
        assert!(err.contains("0x00434F95") && err.contains("0x40000001"), "{err}");
        assert_eq!(ray, 0, "no ray submitted");
        let (got, ray) = run(true);
        assert_eq!(got, Ok(1));
        assert_ne!(ray, 0, "the step submitted its ray");
    }

    /// The queue the host lends is the one the producer and drain use; a negative id sets nothing, any other id sets
    /// its bit in the guid's `Flags` row (`FUN_00665590`) and `FUN_006656D0` clears it again; every unheld container is a
    /// named error; template rows wait for the templates.
    #[test]
    fn the_host_queues_and_names_what_it_does_not_hold() {
        let (gm, mut q, mut rep) = (RefCell::new(GuidMap::new()), DeleteQueue::default(), BTreeSet::new());
        let mut h = host(&gm, &mut q, &mut rep);
        h.queue_delete(0x4000_0001);
        assert_eq!(h.delete_queue().drain(0), Some(DeleteRecord { guid: 0x4000_0001, bytes: [0; 4] }));
        assert_eq!(h.row_added(1, -1), Ok(()));
        assert_eq!(h.guids.borrow().signature(1), None, "a negative id makes no row");
        assert_eq!(h.row_added(1, 236), Ok(()));
        assert_eq!(h.guids.borrow().signature_bits(1), vec![236]);
        assert_eq!(h.row_removed(1, 237), Ok(()));
        assert_eq!(h.guids.borrow().signature_bits(1), vec![236], "a clear bit: nothing (FUN_006656D0, 0x665756)");
        assert_eq!(h.row_removed(1, 236), Ok(()));
        assert_eq!(h.guids.borrow().signature_bits(1), Vec::<u16>::new(), "FUN_006656D0 clears the bit");
        assert!(h.delete_check(0x4000_0001, 0, 0, 0).unwrap_err().contains("no roster"));
        assert!(h.id_row(0x4000_0001).unwrap_err().contains("no streaming world"));
        assert!(h.fake_row(1).unwrap_err().contains("0x017BED98"));
        assert!(h.kill_human(1).unwrap_err().contains("FUN_00521700"));
        assert!(h.kill_other(1).unwrap_err().contains("0x00524864"));
        assert!(h.projectile_physics_row(1).unwrap_err().contains("not loaded"));
        let t = WeaponTemplates::default();
        h.templates = Some(&t);
        assert_eq!(h.projectile_physics_row(1), Ok(None));
        // the round spawn's unheld reads answer no row and its spawn worker no round; the spawn is reported once
        assert_eq!((h.physical_link_row(1), h.prop_physics_row(1), h.model_name_row(1)), (Ok(false), Ok(false), Ok(None)));
        assert_eq!(h.spawn(0x8000_0001, &WeaponFrame { pos: [0.0; 3], stamp: 0, quat: [0.0; 4] }), Ok(0));
        assert!(h.reported.contains(&0x0053_1986));
    }

    /// A player's round through the crate's round spawn `FUN_00531850` on the engine host, as the fire pass's closure calls
    /// it: the template's PhysicalLink / `_PropPhysics` / ModelName reads answer no row, the poolable round finds the pool
    /// empty, the spawn worker is reported and makes none, so the spawn answers 0 and leaves the pool and counters as
    /// they were, with no RuntimeProjectile registered.
    #[test]
    fn a_players_round_through_the_engine_host_is_reported_and_none() {
        use crate::combat::projectile::FlightState;
        use crate::combat::round_spawn::{init_round, spawn_round, RoundParams};
        let (gm, mut q, mut rep) = (RefCell::new(GuidMap::new()), DeleteQueue::default(), BTreeSet::new());
        let t = WeaponTemplates::default();
        let mut h = host(&gm, &mut q, &mut rep);
        h.templates = Some(&t);
        let (mut world, mut state) = (mercs2_core::World::new(), FlightState::default());
        let links = mercs2_core::RuntimePhysicalLinks::new();
        let mut params = RoundParams { shooter: 0x4000_4E98, owner: 0x4000_4E98, weapon: 0x4000_5256, player: 0x4000_0014, flags: 2, ..RoundParams::default() };
        let frame = WeaponFrame { pos: [1.0, 2.0, 3.0], stamp: 3, quat: [0.0, 0.0, 0.0, 1.0] };
        let got = spawn_round(&mut world, &mut state, &mut h, 0x8000_569F, &frame, &mut params, |w, s, h, k, p| init_round(w, s, h, &links, &mut |_, _| (false, None), k, p));
        assert_eq!(got, Ok(0));
        assert!(h.reported.contains(&0x0053_1986), "the spawn worker reported");
        assert_eq!((state.spawn.pooled, state.spawn.unpooled), (0, 0));
        assert_eq!(world.query::<&crate::combat::components::RuntimeProjectile>().iter().count(), 0, "no round registered");
    }
}
