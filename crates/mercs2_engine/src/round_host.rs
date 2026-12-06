//! The engine's [`RoundHost`] / [`SceneHost`] / [`KillHost`]: what the rounds' code reads and writes outside
//! `mercs2_combat`, answered from the engine's real containers: the [`GuidMap`]'s SceneObject rows and
//! RuntimeSceneObject records, the deferred delete queue `0x016E9778` and the weapon templates. A method whose
//! exe container the engine does not hold answers an `Err` naming that container; none answers a silent false
//! or `None`.
//!
//! [`GameplaySystems`](crate::gameplay::GameplaySystems) builds one each fixed step from the borrows it holds.

use mercs2_core::delete_queue::{DeleteQueue, DeleteRecord};
use mercs2_core::GuidMap;

use crate::combat::components::WeaponFrame;
use crate::combat::round_spawn::{FakeProjectileRow, FlightNoise, KillHost, KillRecord, RoundHost, SceneHost, SceneObjectRow, SceneRecord};
use crate::combat::{ControllerVelocity, ProjectilePhysics, WeaponTemplates};

/// The engine's rounds host for one step.
pub struct EngineRoundHost<'a> {
    /// The SceneObject rows `0x017C02D8` and RuntimeSceneObject records `0x00DF9C90`.
    pub guids: &'a mut GuidMap,
    /// The deferred delete queue `0x016E9778`, kept across steps by its owner.
    pub queue: &'a mut DeleteQueue,
    /// The worldentity's weapon and ammo template rows; `None` until the level's templates load.
    pub templates: Option<&'a WeaponTemplates>,
    /// The byte `[0x01175D29]` ([`RoundHost::set_deleting`]).
    pub deleting: bool,
}

/// An `Err` for a read or write of `what`, whose exe container the engine does not hold.
fn unheld(guid: u32, what: &str) -> String {
    format!("0x{guid:08X}: {what} is not held by the engine")
}

impl EngineRoundHost<'_> {
    fn templates(&self, guid: u32, what: &str) -> Result<&WeaponTemplates, String> {
        self.templates.ok_or_else(|| format!("0x{guid:08X}: {what}: the weapon templates are not loaded"))
    }
}

impl SceneHost for EngineRoundHost<'_> {
    /// `FUN_00434F80` on `guid`'s SceneObject row ([`GuidMap::scene_frame`]): the position, the frame word 1
    /// (G26), the stored i16s read back. No row: the null read at `0x00434F95` (retail defect catalog 41).
    fn scene_frame(&self, guid: u32) -> Result<WeaponFrame, String> {
        let (pos, quat) = self
            .guids
            .scene_frame(guid)
            .ok_or_else(|| format!("0x{guid:08X}: FUN_00434F80 0x00434F95: no SceneObject row, which retail reads through null"))?;
        Ok(WeaponFrame { pos, stamp: 1, quat })
    }

    /// SetTransform `FUN_006658B0` ([`GuidMap::set_transform`]). No SceneObject row: an error.
    fn set_transform(&mut self, guid: u32, frame: &WeaponFrame) -> Result<(), String> {
        if !self.guids.set_transform(guid, frame.pos, frame.quat) {
            return Err(format!("0x{guid:08X}: SetTransform FUN_006658B0 on a guid with no SceneObject row"));
        }
        Ok(())
    }

    fn write_scene_row(&mut self, guid: u32, pos: [f32; 3], quat: [i16; 4]) -> Result<bool, String> {
        Ok(self.guids.write_scene_row(guid, pos, quat))
    }

    /// `guid`'s RuntimeSceneObject record ([`GuidMap::runtime_scene`]); none without one, as the exe's lookups
    /// answer it: the handle refresh `FUN_004350E0` leaves the handle's record 0 (`0x004350FA`), which the
    /// round's readers skip (`0x0052FD7A`, `0x0052FE4F`), and the getter `FUN_00649C60` answers 0 (`0x00649CA5`).
    fn scene_record(&self, guid: u32) -> Result<Option<SceneRecord>, String> {
        Ok(self
            .guids
            .runtime_scene(guid)
            .map(|r| SceneRecord { frame: WeaponFrame { pos: r.pos, stamp: r.stamp, quat: r.quat }, instance: r.render_object }))
    }

    /// The frame write through the record a [`scene_record`](SceneHost::scene_record) found (the exe writes through
    /// that record's pointer); the record gone in between is an error.
    fn set_scene_record(&mut self, guid: u32, frame: &WeaponFrame) -> Result<(), String> {
        let r = self
            .guids
            .runtime_scene_mut(guid)
            .ok_or_else(|| format!("0x{guid:08X}: the RuntimeSceneObject record the round's lookup found is gone before its frame write"))?;
        (r.pos, r.stamp, r.quat) = (frame.pos, frame.stamp, frame.quat);
        Ok(())
    }

    /// The render object's `+0x30` dword minus 1 (`0x0052FDC5`, `0x005302B1`), on the record that holds it. The
    /// exe decrements through the render object a found record's `+0x34` gave; no record holding it is an error.
    fn instance_countdown(&mut self, instance: u32) -> Result<(), String> {
        let r = self
            .guids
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
    fn physical_link_row(&self, guid: u32) -> Result<bool, String> {
        Err(unheld(guid, "the PhysicalLink container 0x00DF6D88"))
    }
    fn prop_physics_row(&self, guid: u32) -> Result<bool, String> {
        Err(unheld(guid, "the _PropPhysics container 0x017BC138"))
    }
    fn model_name_row(&self, guid: u32) -> Result<Option<u32>, String> {
        Err(unheld(guid, "the ModelName container 0x00DF6C08"))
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
        Ok(self.guids.scene(guid).map(|r| SceneObjectRow { template: r.template, state: u16::from(r.state) << 12 }))
    }
    fn spawn(&mut self, template: u32, _xf: &WeaponFrame) -> Result<u32, String> {
        Err(unheld(template, "the spawn worker FUN_006746D0 for a round"))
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
        self.guids.signature_add(guid, id)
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
    fn deactivate(&mut self, guid: u32) -> Result<Vec<i16>, String> {
        Err(unheld(guid, "the deactivation FUN_004F6AB0"))
    }
    /// `FUN_006656D0`: a negative id returns at once (`0x006656E0`); any other clears its bit in `guid`'s `Flags` row
    /// `0x00DF6D08` ([`GuidMap::signature_remove`]).
    fn row_removed(&mut self, guid: u32, id: i16) -> Result<(), String> {
        self.guids.signature_remove(guid, id)
    }
    fn unmark_sound(&mut self, guid: u32) -> Result<(), String> {
        Err(unheld(guid, "the RuntimeSoundEffect container 0x017BF068"))
    }
    fn delete_check(&mut self, guid: u32, _b4: u8, _b6: u8, _b5: u8) -> Result<bool, String> {
        Err(unheld(guid, "the delete check FUN_004F2980 (0x00471D40)"))
    }
    fn id_row(&self, guid: u32) -> Result<bool, String> {
        Err(unheld(guid, "the id bitset 0x00DF6D08"))
    }
    fn delete_listeners(&mut self, guid: u32) -> Result<(), String> {
        Err(unheld(guid, "the delete listener table 0x00DCEB80"))
    }
    fn set_deleting(&mut self, on: bool) {
        self.deleting = on;
    }
    fn delete_notify(&mut self, guid: u32, _b7: u8, _b4: u8, _b6: u8, _b5: u8) -> Result<Vec<i16>, String> {
        Err(unheld(guid, "FUN_006748C0 on [0x01176108]"))
    }
    fn queue_freed(&mut self, record: &DeleteRecord) -> Result<(), String> {
        Err(unheld(record.guid, "the second-stage queue 0x017117E0 (FUN_004F2C70)"))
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

#[cfg(test)]
mod tests {
    use super::*;
    use mercs2_core::{RuntimeSceneObject, SceneRow};

    fn host<'a>(guids: &'a mut GuidMap, queue: &'a mut DeleteQueue) -> EngineRoundHost<'a> {
        EngineRoundHost { guids, queue, templates: None, deleting: false }
    }

    /// The scene reads answer from the GuidMap: the SceneObject frame (stored i16s, word 1), the state bits,
    /// and the RuntimeSceneObject record with its render object's countdown. A guid without a row is an error
    /// naming the null read; one without a record has none (`0x004350FA`, `0x00649CA5`), and a write or countdown
    /// through a record that is not there is an error.
    #[test]
    fn the_scene_reads_answer_from_the_guid_map() {
        let (mut gm, mut q) = (GuidMap::new(), DeleteQueue::default());
        gm.set_scene(7, SceneRow { pos: [1.0, 2.0, 3.0], quat: [0.0, 0.0, 0.0, 1.0], template: 0x8000_0042, state: 2 });
        let mut h = host(&mut gm, &mut q);
        assert_eq!(h.scene_frame(7), Ok(WeaponFrame { pos: [1.0, 2.0, 3.0], stamp: 1, quat: [0.0, 0.0, 0.0, 1.0] }));
        assert_eq!(h.scene_object(7), Ok(Some(SceneObjectRow { template: 0x8000_0042, state: 0x2000 })));
        assert_eq!(h.scene_object(8), Ok(None));
        assert!(h.scene_frame(8).unwrap_err().contains("0x00434F95"));
        assert_eq!(h.scene_record(7), Ok(None), "no record: the exe's lookups answer 0");
        let f0 = WeaponFrame { pos: [5.0; 3], stamp: 9, quat: [0.0, 1.0, 0.0, 0.0] };
        assert!(h.set_scene_record(7, &f0).unwrap_err().contains("is gone"));
        assert!(h.write_scene_row(7, [4.0; 3], [0, 0, 0, 32000]).unwrap());
        h.guids.insert_runtime_scene(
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
        assert_eq!(h.guids.runtime_scene(7).unwrap().render_countdown, 1);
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
            let (mut gm, mut q) = (GuidMap::new(), DeleteQueue::default());
            if row {
                gm.set_scene(0x4000_0001, SceneRow { pos: [0.0; 3], quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 2 });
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
            let frame = crate::combat::GameplayFrame { gravity: [0.0, -9.0, 0.0], viewers: [None; mercs2_core::hibernation::MAX_VIEWERS], links: &links };
            let water = crate::water_sim::WaterWorld::new();
            let matrix = crate::combat::ModifierMatrix::new();
            let templates = WeaponTemplates::default();
            let mut h = host(&mut gm, &mut q);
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
        let (mut gm, mut q) = (GuidMap::new(), DeleteQueue::default());
        let mut h = host(&mut gm, &mut q);
        h.queue_delete(0x4000_0001);
        assert_eq!(h.delete_queue().drain(0), Some(DeleteRecord { guid: 0x4000_0001, bytes: [0; 4] }));
        assert_eq!(h.row_added(1, -1), Ok(()));
        assert_eq!(h.guids.signature(1), None, "a negative id makes no row");
        assert_eq!(h.row_added(1, 236), Ok(()));
        assert_eq!(h.guids.signature_bits(1), vec![236]);
        assert_eq!(h.row_removed(1, 237), Ok(()));
        assert_eq!(h.guids.signature_bits(1), vec![236], "a clear bit: nothing (FUN_006656D0, 0x665756)");
        assert_eq!(h.row_removed(1, 236), Ok(()));
        assert_eq!(h.guids.signature_bits(1), Vec::<u16>::new(), "FUN_006656D0 clears the bit");
        assert!(h.fake_row(1).unwrap_err().contains("0x017BED98"));
        assert!(h.kill_human(1).unwrap_err().contains("FUN_00521700"));
        assert!(h.kill_other(1).unwrap_err().contains("0x00524864"));
        assert!(h.projectile_physics_row(1).unwrap_err().contains("not loaded"));
        let t = WeaponTemplates::default();
        h.templates = Some(&t);
        assert_eq!(h.projectile_physics_row(1), Ok(None));
    }
}
