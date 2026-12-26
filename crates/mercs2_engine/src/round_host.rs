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
use std::collections::{BTreeMap, BTreeSet};

use mercs2_core::delete_queue::{DeleteQueue, DeleteRecord};
use mercs2_core::guidmap::SCENE_1A_SPAWNED;
use mercs2_core::GuidMap;

use crate::combat::components::WeaponFrame;
use crate::combat::damage::{DamageHost, PlayerDamage};
use crate::combat::firing::{FireHost, FireUnported, MuzzleFlash, WeaponRecord};
use crate::combat::round_spawn::{FakeProjectileRow, FlightNoise, KillHost, KillRecord, RoundHost, SceneHost, SceneObjectRow, SceneRecord};
use crate::combat::projectile::HitHost;
use crate::combat::{ControllerVelocity, ProjectilePhysics, WeaponTemplates};
use crate::game_world::StreamingWorld;

/// A round the fire pass asked for: its template (the AmmoTemplate), its key (minted when it was asked, as the spawn worker
/// mints it, `[mgr+0x10]++`) and the shot frame. The engine runs the spawn worker with them after the step's tick
/// ([`StreamingWorld::execute_round_spawns`]), then builds the round's rows ([`crate::combat::WeaponSystem::finish_rounds`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoundRequest {
    pub key: u32,
    pub template: u32,
    pub xf: WeaponFrame,
}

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
    pub reported: &'a RefCell<BTreeSet<u32>>,
    /// The rounds the fire pass asked for this step ([`RoundRequest`]); [`RoundHost::spawn`] appends to it.
    pub requests: &'a mut Vec<RoundRequest>,
    /// The RuntimeFakeProjectile container `0x017BED98` (the tracer rows), kept across steps by its owner.
    pub fakes: &'a mut BTreeMap<u32, FakeProjectileRow>,
    /// The RuntimeWeapon rows (`0x017BEC08`) as the step's fire pass sees them: key → (owner, player) keys.
    pub weapons: &'a BTreeMap<u32, (u32, u32)>,
    /// The delete listener table's population entry `FUN_00501ED0` (the game's `mercs2_population::unit_deleted` over its
    /// ambient population), which [`RoundHost::delete_listeners`] calls with the record's key; `None` where no consumer
    /// runs (the weapon tick's host), where the call is an error.
    pub listener: Option<&'a mut dyn FnMut(u32) -> Result<(), String>>,
    /// The objects pass E kills in this step ([`KillSide`]); `None` where no kill runs, where the kill handler's reads are
    /// errors.
    pub kill: Option<&'a mut KillSide>,
    /// What a wandering round takes.
    pub noise: NoiseReads,
}

/// What a round with FlightNoise takes from outside the rounds' own rows.
#[derive(Clone, Copy, Debug)]
pub struct NoiseReads {
    /// The random vectors' state: the game's one state `0x00DFCBAC`, lent by its holder for the length of a spawn or of the
    /// flight pass ([`RoundHost::lend_random`]).
    pub random: mercs2_core::random::Lcg,
    /// The key of the player character whose capsule is the crouched one (`+0x414` = 1), if any.
    pub crouched: Option<u32>,
}

impl Default for NoiseReads {
    fn default() -> Self {
        NoiseReads { random: mercs2_core::random::Lcg::game(), crouched: None }
    }
}

/// What the kill handler reads and leaves of the objects it kills, beside the world it is handed
/// ([`crate::gameplay::GameplaySystems`] fills it before pass E and applies it after).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KillSide {
    /// The queue's guids with a HumanStateMachine ([`mercs2_core::HumanState`]).
    pub humans: BTreeSet<u32>,
    /// Their RuntimeHealth rows `[max, cur]`.
    pub lives: BTreeMap<u32, [f32; 2]>,
    /// The humans the handler gave to its human tail `FUN_00521700`, in order.
    pub dead_humans: Vec<u32>,
    /// The records the handler's last call `FUN_004D5140` posted to the object-death queue, in order: `{guid, word4, word8}`.
    pub deaths: Vec<[u32; 3]>,
    /// The guids the handler reached the OnDeath script call for (`0x5246E9`), in order; the streaming world holds their
    /// ObjectScript records, so the caller resolves them.
    pub script_deaths: Vec<u32>,
    /// What the SpawnOnDeath block spawns, in order.
    pub spawns: Vec<DeathSpawn>,
    /// The RuntimeNodeHealth rows of the queue's guids that have one.
    pub parts: BTreeMap<u32, crate::combat::damage::RuntimeNodeHealth>,
    /// The messages posted to the parts' queue `0x0123B040`, in order: `{guid, node, DestroyMsg}` (`0x0052366A`).
    pub messages: Vec<[u32; 3]>,
    /// The objects that reached the tail of neither round nor human (`0x00524864`), in order.
    pub others: Vec<u32>,
}

/// One spawn of the kill handler's SpawnOnDeath block: the template and where.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeathSpawn {
    /// The object whose death spawns it (the blast row's `+0x28`).
    pub owner: u32,
    pub template: u32,
    pub pos: [f32; 3],
    pub quat: [f32; 4],
}

/// The most objects a death spawns at the object's own place (`cmp 0x20`).
const DEATH_SPAWNS: usize = 0x20;
/// `[0x00BEAD2C]`, `[0x00BBB99C]`: where several stand from the object's place.
const DEATH_RING: [f32; 3] = [f32::from_bits(0x3F26_6666), 0.5, 0.0];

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

    /// The streaming world, to read `what` for `guid` from the templates it holds.
    fn stream_read(&self, guid: u32, what: &str) -> Result<Ref<'_, StreamingWorld>, String> {
        let s = self.stream.ok_or_else(|| unheld(guid, &format!("{what} (no streaming world is attached)")))?;
        s.try_borrow().map_err(|_| format!("0x{guid:08X}: {what}: the streaming world is mutably borrowed"))
    }

    /// One `[unported]` line for the round spawn reaching `what` at `address`, once per address (user rule 2026-12-05).
    fn report(&self, address: u32, what: &str) {
        if self.reported.borrow_mut().insert(address) {
            println!("[unported] 0x{address:08X} FUN_00531850: {what}: the engine answers nothing");
        }
    }
    /// [`DamageHost::unported`] through a shared borrow.
    fn unported_once(&self, address: u32, guid: u32, what: &str) {
        if self.reported.borrow_mut().insert(address) {
            println!("[unported] 0x{address:08X} hit path: {what} (first met on 0x{guid:08X}): it does nothing");
        }
    }
    fn kill_side(&mut self, guid: u32, what: &str) -> Result<&mut KillSide, String> {
        self.kill.as_deref_mut().ok_or_else(|| unheld(guid, what))
    }
}

impl DamageHost for EngineRoundHost<'_> {
    fn unported(&mut self, address: u32, guid: u32, what: &str) {
        self.unported_once(address, guid, what);
    }
    fn entity(&self, guid: u32) -> Result<Option<mercs2_core::Entity>, String> {
        Ok(self.gm()?.entity_of(guid))
    }
    /// `0x00617770`: the Players relation's row of `guid`, joined (`+0x30` not −1) and remote (`+0x58`).
    fn remote_character(&self, guid: u32) -> Result<bool, String> {
        Ok(self.players.is_some_and(|w| w.roster.iter().any(|p| p.character == u64::from(guid) && p.viewport != -1 && p.remote)))
    }
    /// A seated player is taken as not sheltered: the seat's SeatParameters bit `0x2000` is not read here (reported once).
    fn player(&self, guid: u32) -> Result<Option<PlayerDamage>, String> {
        let Some(p) = self.players.and_then(|w| w.roster.iter().find(|p| p.character != 0 && p.character == u64::from(guid))) else { return Ok(None) };
        if p.control_source != 0 {
            self.unported_once(0x0052_2101, guid, "the seat's SeatParameters bit 0x2000, which shelters a seated player from damage: he is taken as not sheltered");
        }
        Ok(Some(PlayerDamage { health_clamp: p.health_clamp, survival: p.survival.enabled, sheltered: false }))
    }
    fn joined_players(&self) -> u32 {
        self.players.map_or(0, |w| w.roster.iter().filter(|p| p.viewport != -1).count() as u32)
    }
}

impl HitHost for EngineRoundHost<'_> {
    /// The node of the object's model instance ([`StreamingWorld::instance_hardpoint`], as the fire path's `0x00688770`).
    fn node_position(&mut self, guid: u32, hash: u32) -> Result<Option<[f32; 3]>, String> {
        let m = self.stream(guid, "the node 0x00688970")?.instance_hardpoint(crate::game_world::HardpointLookup::FindTransforms, guid, hash)?;
        Ok(m.map(|m| [m[12], m[13], m[14]]))
    }
    /// The co-op friendly-fire option is not held: off.
    fn friendly_fire(&self) -> bool {
        false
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

    /// RuntimeFakeProjectile `0x017BED98` ([`Self::fakes`]): the row `guid` has, if any.
    fn fake_row(&self, guid: u32) -> Result<Option<FakeProjectileRow>, String> {
        Ok(self.fakes.get(&guid).copied())
    }
    /// `FUN_0064A600` on the container: a row new to `guid` is true, a row it has is overwritten.
    fn set_fake_row(&mut self, guid: u32, row: &FakeProjectileRow) -> Result<bool, String> {
        Ok(self.fakes.insert(guid, *row).is_none())
    }
    /// `0x005E0580`: `guid`'s row goes; none stays absent.
    fn remove_fake_row(&mut self, guid: u32) -> Result<(), String> {
        self.fakes.remove(&guid);
        Ok(())
    }
}

impl RoundHost for EngineRoundHost<'_> {
    /// The round spawn's PhysicalLink read (`0x0053186A`, `FUN_006499F0` on `0x00DF6D88`): `guid`'s own rows, as the templates
    /// hold them ([`crate::worldutil::TemplateRecords::physical_links`]).
    fn physical_link_row(&self, guid: u32) -> Result<bool, String> {
        Ok(self.stream_read(guid, "the PhysicalLink container 0x00DF6D88")?.has_physical_links(guid))
    }
    /// The round spawn's `_PropPhysics` read (`0x00531882`, container `0x017BC138`): `guid`'s own row, as the templates hold
    /// it. One round has it, the Riot Gun's.
    fn prop_physics_row(&self, guid: u32) -> Result<bool, String> {
        Ok(self.stream_read(guid, "the _PropPhysics container 0x017BC138")?.has_prop_physics(guid))
    }
    /// The round spawn's ModelName read (`0x005318B5`, container `0x00DF6C08`): `guid`'s own row, as the templates hold them
    /// ([`crate::worldutil::TemplateRecords::models`]); the caller's template climb answers a key's template's.
    fn model_name_row(&self, guid: u32) -> Result<Option<u32>, String> {
        Ok(self.stream_read(guid, "the ModelName container 0x00DF6C08")?.model_name_row(guid))
    }
    /// The worldentity's ProjectilePhysics rows (`0x017BCB88`) by key ([`WeaponTemplates::projectile_physics`]).
    fn projectile_physics_row(&self, guid: u32) -> Result<Option<ProjectilePhysics>, String> {
        Ok(self.templates(guid, "the ProjectilePhysics container 0x017BCB88")?.projectile_physics.get(&guid).copied())
    }
    /// The worldentity's DamageKey rows (`0x017BDF38`) by key ([`WeaponTemplates::damage_key`]).
    fn damage_key_row(&self, guid: u32) -> Result<Option<u32>, String> {
        Ok(self.templates(guid, "the DamageKey container 0x017BDF38")?.damage_key.get(&guid).copied())
    }
    /// The worldentity's ModifierKey row 0 (`0x00DF8690`) by key ([`WeaponTemplates::modifier_key`]).
    fn modifier_key_row(&self, guid: u32) -> Result<Option<u32>, String> {
        Ok(self.templates(guid, "the ModifierKey container 0x00DF8690")?.modifier_key.get(&guid).copied())
    }
    /// `guid`'s HibernationControl row (`0x017BD178`), its Distance: the templates' rows by key ([`StreamingWorld::hibernation_control`]);
    /// a runtime key has none, so the round's read goes on to its template (`resolve`).
    fn hibernation_row(&self, guid: u32) -> Result<Option<u16>, String> {
        Ok(self.stream_read(guid, "the HibernationControl container 0x017BD178")?.hibernation_control(guid).map(|h| h.distance))
    }
    /// The worldentity's FlightNoise rows (`0x017BCBD8`) by key ([`WeaponTemplates::flight_noise`]).
    fn flight_noise_row(&self, guid: u32) -> Result<Option<FlightNoise>, String> {
        Ok(self.templates(guid, "the FlightNoise container 0x017BCBD8")?.flight_noise.get(&guid).copied())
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
    /// The spawn worker `FUN_006746D0([0x01176108], template, xf, &key, 0, 0)` (`0x00531986`): the key is minted now the way
    /// the worker takes it (`[mgr+0x10]++`, `0x006746F6`) and the request recorded; the engine runs the worker with it after
    /// the step's tick, and then the round's rows are built ([`StreamingWorld::execute_round_spawns`]). The timing departure
    /// is inventory row 26's.
    fn spawn(&mut self, template: u32, xf: &WeaponFrame) -> Result<u32, String> {
        let key = self.gm_mut()?.mint_runtime();
        self.requests.push(RoundRequest { key, template, xf: *xf });
        Ok(key)
    }
    /// The relaunch's place (`0x00531B30`–`0x00531B5B`): the SceneObject's transform (`FUN_004FD6E0`, the row's position x87-
    /// quiet and its rotation as the row holds it, [`mercs2_core::hibernation::scene_object_quat`]), then the RuntimeSceneObject
    /// record's frame (`FUN_00824790`, [`copy_frame`]) when its handle resolves.
    fn place(&mut self, guid: u32, xf: &WeaponFrame) -> Result<(), String> {
        let pos = xf.pos.map(crate::combat::round_spawn::x87);
        if !self.gm_mut()?.write_scene_row(guid, pos, mercs2_core::hibernation::scene_object_quat(xf.quat)) {
            return Err(format!("0x{guid:08X}: a relaunched round's place on a guid with no SceneObject row"));
        }
        if let Some(record) = self.scene_record(guid)? {
            let mut frame = record.frame;
            crate::combat::round_spawn::copy_frame(&mut frame, xf);
            self.set_scene_record(guid, &frame)?;
        }
        Ok(())
    }
    /// `FUN_004F8DA0(guid, 0, 1, 1)` (`0x00531B7E`): [`StreamingWorld::activate_round`].
    fn activate(&mut self, guid: u32) -> Result<(), String> {
        self.stream(guid, "a relaunched round's activation FUN_004F8DA0(guid, 0, 1, 1)")?.activate_round(guid)
    }
    /// RuntimeSoundEffect `0x017BF068` is not loaded by the engine (STAND-IN, inventory row 26): the captured pool keys have no
    /// row (`round_spawn`'s G24 reads), so the mark is answered as no row, reported once.
    fn mark_sound(&mut self, _guid: u32) -> Result<(), String> {
        self.report(0x0053_1B9C, "the RuntimeSoundEffect mark (container 0x017BF068, not loaded: no row answered)");
        Ok(())
    }
    /// `0x00531CEE`: SceneObject `+0x1A |= 2` ([`SCENE_1A_SPAWNED`]); the spawn has made the row.
    fn mark_scene(&mut self, guid: u32) -> Result<(), String> {
        if !self.gm_mut()?.or_scene_bits(guid, SCENE_1A_SPAWNED, 0)? {
            return Err(format!("0x{guid:08X}: the SceneObject +0x1A |= 2 (0x00531CEE) on a guid with no row"));
        }
        Ok(())
    }
    /// The model test `FUN_0052F390` ([`StreamingWorld::round_model_test`]). An error the test meets (a model the port cannot
    /// build an object from) is logged once and the round goes on as one with no model.
    fn model_test(&mut self, guid: u32) -> Result<(bool, bool), String> {
        match self.stream(guid, "the model test FUN_0052F390")?.round_model_test(guid) {
            Ok(answer) => Ok(answer),
            Err(e) => {
                self.report(0x0052_F390, &format!("the round's model test failed ({e}): answered no model"));
                Ok((false, false))
            }
        }
    }
    /// The shooter's body velocity a physical round adds: NOT PORTED, answered as no body, reported once.
    fn body_velocity(&mut self, guid: u32) -> Result<Option<[f32; 3]>, String> {
        self.unported_once(0x0053_1FA6, guid, "the shooter's body velocity (FUN_00432740, slot +0x4C) a physical round adds");
        Ok(None)
    }
    /// A physical round's body takes its speed: NOT PORTED (the Riot Gun's round lies where it was fired), reported once.
    fn set_body_velocity(&mut self, guid: u32, _v: [f32; 3]) -> Result<bool, String> {
        self.unported_once(0x0053_1FEF, guid, "a physical round's body (FUN_00432740, slot +0x90) takes its speed");
        Ok(true)
    }
    /// The Players record's aim (`+0x124`) and origin (`+0x130`): the roster's object for `player` ([`ReticleState`]).
    fn player_aim(&self, player: u32) -> Result<Option<([f32; 3], [f32; 3])>, String> {
        let p = self.players.ok_or_else(|| unheld(player, "the Players container 0x00DF9B90 (no roster)"))?;
        Ok(p.roster.by_guid(u64::from(player)).map(|o| (o.reticle.aim, o.reticle.origin)))
    }
    /// The player character's capsule ([`NoiseReads::crouched`]); only a hero round asks (`0x00532669`).
    fn owner_stance(&mut self, guid: u32) -> Result<Option<u32>, String> {
        Ok(Some(u32::from(self.noise.crouched == Some(guid))))
    }
    /// `FUN_006C2000` outside a net game (`[0x00DFBD75]` = 0): `FUN_0040DD70`, three draws, the last component's first, each
    /// taken from [0, 1) to [-1, 1).
    fn random_vector(&mut self) -> Result<[f32; 3], String> {
        let mut v = [0.0; 3];
        for c in v.iter_mut().rev() {
            *c = (self.noise.random.next_unit() - 0.5) * 2.0;
        }
        Ok(v)
    }
    fn lend_random(&mut self, state: &mut mercs2_core::random::Lcg) {
        std::mem::swap(&mut self.noise.random, state);
    }
    /// `FUN_00665590`: a negative id returns at once (`0x006655A1`); any other sets its bit in `guid`'s `Flags` row
    /// `0x00DF6D08` ([`GuidMap::signature_add`]).
    fn row_added(&mut self, guid: u32, id: i16) -> Result<(), String> {
        self.gm_mut()?.signature_add(guid, id)
    }
    /// The RuntimeWeapon row's owner and player ([`Self::weapons`], the rows of this step's fire pass).
    fn weapon_row(&self, weapon: u32) -> Result<Option<(u32, u32)>, String> {
        Ok(self.weapons.get(&weapon).copied())
    }
    fn association_row(&self, guid: u32) -> Result<Option<u32>, String> {
        Ok(Some(self.stream_read(guid, "its Association (0x00DF7F88)")?.faction_of(guid)).filter(|&side| side != 0))
    }
    /// The pool return's render object ([`StreamingWorld::round_instance_acquire`], `FUN_00649C60` and `0x00649DE0`).
    fn instance_acquire(&mut self, key: u32) -> Result<u32, String> {
        self.stream(key, "the pool return's instance (FUN_00649C60, 0x00649DE0)")?.round_instance_acquire(key)
    }
    /// The parked render object's vtable `+0x30` (`0x0053172A`): the object is off its record and not drawn
    /// ([`StreamingWorld::step_round_visuals`]); the port holds no other state of it.
    fn instance_park(&mut self, _instance: u32) -> Result<(), String> {
        Ok(())
    }
    /// `FUN_00649CB0` (`0x0053174E`): [`StreamingWorld::round_instance_drop`].
    fn instance_drop(&mut self, key: u32, instance: u32) -> Result<(), String> {
        self.stream(key, "the instance drop FUN_00649CB0 (0x0053174E)")?.round_instance_drop(key, instance)
    }
    /// The eviction's free list (`[[0x00E7ADFC]+0x104]`): [`StreamingWorld::round_instance_free`].
    fn instance_free(&mut self, instance: u32) -> Result<(), String> {
        self.stream(instance, "the instance free list [[0x00E7ADFC]+0x104]")?.round_instance_free(instance);
        Ok(())
    }
    /// `FUN_004F30D0` with `{guid, 0}` ([`DeleteQueue::push`]).
    fn queue_delete(&mut self, guid: u32) {
        self.queue.push(DeleteRecord { guid, bytes: [0; 4] });
    }
    fn delete_queue(&mut self) -> &mut DeleteQueue {
        self.queue
    }
    /// Kept for the ModelName deactivate ([`StreamingWorld::round_row`]).
    fn round_row(&mut self, guid: u32, pooled: Option<bool>) -> Result<(), String> {
        if self.stream.is_some() {
            self.stream(guid, "the RuntimeProjectile row")?.round_row(guid, pooled);
        }
        Ok(())
    }
    /// `FUN_004F6AB0` on a streamed key ([`StreamingWorld::delete_deactivate`]).
    fn deactivate(&mut self, world: &mut mercs2_core::World, guid: u32) -> Result<Vec<i16>, String> {
        self.stream(guid, "the deactivation FUN_004F6AB0")?.delete_deactivate(world, guid)
    }
    /// `FUN_006656D0`: a negative id returns at once (`0x006656E0`); any other clears its bit in `guid`'s `Flags` row
    /// `0x00DF6D08` ([`GuidMap::signature_remove`]).
    fn row_removed(&mut self, guid: u32, id: i16) -> Result<(), String> {
        self.gm_mut()?.signature_remove(guid, id)
    }
    /// RuntimeSoundEffect's clear (`0x004724C9`): none held, as [`Self::mark_sound`] (reported once).
    fn unmark_sound(&mut self, _guid: u32) -> Result<(), String> {
        self.report(0x0047_24C9, "the RuntimeSoundEffect clear (container 0x017BF068, not loaded: no row answered)");
        Ok(())
    }
    /// `FUN_004F2980` ([`StreamingWorld::delete_check`]) on the step's roster. A placed key (positive, bits 30..31 clear)
    /// reads its `0x006B2EC0` answer from the streamed catalog ([`StreamingWorld::placed_nibble`]).
    fn delete_check(&mut self, guid: u32, b4: u8, b6: u8, b5: u8) -> Result<bool, String> {
        let players = self.players.ok_or_else(|| unheld(guid, "the delete check FUN_004F2980 (0x00471D40): the Players container 0x00DF9B90 (no roster)"))?;
        let placed = guid as i32 > 0 && guid & 0xC000_0000 == 0;
        let nibble = if placed {
            let s = self.stream.ok_or_else(|| unheld(guid, "the placed-key test 0x006B2EC0 (0x00471D57): no streaming world is attached"))?;
            let s = s.try_borrow().map_err(|_| format!("0x{guid:08X}: the placed-key test 0x006B2EC0: the streaming world is mutably borrowed"))?;
            s.placed_nibble(guid)
        } else {
            false
        };
        StreamingWorld::delete_check(players, nibble, guid, b4, b6, b5)
    }
    /// The id row test ([`StreamingWorld::delete_id_row`]).
    fn id_row(&self, guid: u32) -> Result<bool, String> {
        let s = self.stream.ok_or_else(|| unheld(guid, "the id bitset 0x00DF6D08 (no streaming world is attached)"))?;
        let s = s.try_borrow().map_err(|_| format!("0x{guid:08X}: the id bitset 0x00DF6D08: the streaming world is mutably borrowed"))?;
        Ok(s.delete_id_row(guid))
    }
    /// The delete listener table `0x00DCEB80` (`[0x00DCEBC4]` = 4 in both captures: `0x006B7720`, `0x006C4EB0`,
    /// `0x00540460`, `0x00501ED0`), called in that order: the first three are not ported (one line naming them and the
    /// key, the consumer going on as it would after listeners that did nothing); the fourth, the population's
    /// `0x00501ED0`, is [`Self::listener`].
    fn delete_listeners(&mut self, guid: u32) -> Result<(), String> {
        eprintln!(
            "[delete] LOG: FUN_004F2A90 0x004F2B44 the delete listeners 0x00DCEB80 0x006B7720, 0x006C4EB0, 0x00540460 (not ported, owner unassigned) of 0x{guid:08X}: none run"
        );
        let listener = self
            .listener
            .as_mut()
            .ok_or_else(|| format!("0x{guid:08X}: the delete listener 0x00501ED0 (the population's) is not attached to this host"))?;
        listener(guid).map_err(|e| format!("0x00501ED0 (0x{guid:08X}): {e}"))
    }
    fn set_deleting(&mut self, on: bool) {
        self.deleting = on;
    }
    /// `FUN_006748C0` on `[0x01176108]` ([`StreamingWorld::delete_notify`]).
    fn delete_notify(&mut self, world: &mut mercs2_core::World, guid: u32, b7: u8, b4: u8, b6: u8, b5: u8) -> Result<Vec<i16>, String> {
        self.stream(guid, "FUN_006748C0 on [0x01176108]")?.delete_notify(world, guid, b7, b4, b6, b5)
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
        self.remote_character(guid)
    }
    fn light_or_flare_row(&self, guid: u32) -> Result<bool, String> {
        self.unported_once(0x0052_352C, guid, "the LightObject 0x017BEB18 / FlareObject 0x017BE4D8 containers: no row is answered");
        Ok(false)
    }
    fn human_state_row(&self, guid: u32) -> Result<bool, String> {
        self.kill.as_ref().map(|k| k.humans.contains(&guid)).ok_or_else(|| unheld(guid, "the HumanStateMachine container 0x00DF9990"))
    }
    fn mark_layer(&mut self, guid: u32) -> Result<(), String> {
        self.unported_once(0x0052_35A6, guid, "the killed object's layer mark");
        Ok(())
    }
    fn health_row(&self, guid: u32) -> Result<Option<[f32; 2]>, String> {
        self.kill.as_ref().map(|k| k.lives.get(&guid).copied()).ok_or_else(|| unheld(guid, "the RuntimeHealth container 0x017BEF78"))
    }
    fn set_health(&mut self, guid: u32, cur: f32) -> Result<(), String> {
        if let Some(row) = self.kill_side(guid, "the RuntimeHealth container 0x017BEF78")?.lives.get_mut(&guid) {
            row[1] = cur;
        }
        Ok(())
    }
    fn kill_nodes(&mut self, guid: u32, destroy_msgs: bool) -> Result<(), String> {
        let side = self.kill_side(guid, "the RuntimeNodeHealth container 0x017BEFC8")?;
        let Some(parts) = side.parts.get_mut(&guid) else { return Ok(()) };
        let alive = parts.kill();
        if destroy_msgs {
            side.messages.extend(alive.into_iter().map(|node| [guid, node, mercs2_destruction::DESTROY_MSG]));
        }
        Ok(())
    }
    fn instance_claim(&mut self, instance: u32) -> Result<bool, String> {
        Err(unheld(instance, "the model instance +0x10 (0x005236F7)"))
    }
    fn kill_rows(&mut self, guid: u32) -> Result<(), String> {
        self.unported_once(0x0052_3719, guid, "the RtTickDamage 0x017BFBF8 / RuntimeHomingTarget 0x017BF748 rows' removal");
        Ok(())
    }
    fn kill_notify(&mut self, guid: u32) -> Result<(), String> {
        self.unported_once(0x0050_F7E0, guid, "the kill's notice FUN_0050F7E0");
        Ok(())
    }
    fn kill_links(&mut self, guid: u32) -> Result<(), String> {
        self.unported_once(0x0052_3755, guid, "the killed object's linked weapons (FUN_005219A0)");
        Ok(())
    }
    /// The SpawnOnDeath block (`0x00523801`..): a row with a HardPoint on an object with a model spawns at that node, with
    /// ALIGN 1 unturned, else turned as the node is; the others together: one alone at the object's own transform, several
    /// 0.65 m beside and 0.5 m above its place, each turned a share of a full turn further (INFERRED: `0x00823A00` turns
    /// about up). Not ported: the spawned objects' bodies taking the dead one's velocity (the block's tail).
    fn spawn_on_death(&mut self, record: &KillRecord) -> Result<(), String> {
        use mercs2_core::glam::{Mat4, Quat, Vec3};
        let guid = record.guid;
        let Some((pos, quat)) = self.gm()?.scene_frame(guid) else { return Ok(()) };
        let template = self.gm()?.scene(guid).map_or(0, |r| r.template);
        let t = self.templates(guid, "the SpawnOnDeath container 0x00DF7888")?;
        let Some(rows) = t.spawn_on_death.get(&guid).or_else(|| t.spawn_on_death.get(&template)).cloned() else { return Ok(()) };
        let turn = Quat::from_array(quat);
        let (mut own, mut align, mut spawns) = (Vec::new(), 1, Vec::new());
        for row in rows.iter().filter(|r| r.template != 0) {
            let node = if row.hardpoint == 0 { None } else { self.stream(guid, "a SpawnOnDeath HardPoint 0x00688970")?.instance_hardpoint_local(crate::game_world::HardpointLookup::FindTransforms, guid, row.hardpoint)? };
            if let Some(m) = node {
                let (_, r, at) = Mat4::from_cols_array(&m).to_scale_rotation_translation();
                let (at, q) = if row.align == 1 { (Vec3::from(pos) + at, Quat::IDENTITY) } else { (Vec3::from(pos) + turn * at, turn * r) };
                spawns.push(DeathSpawn { owner: guid, template: row.template, pos: at.to_array(), quat: q.to_array() });
            } else if own.len() < DEATH_SPAWNS {
                own.push(row.template);
                align = row.align;
            }
        }
        if let [one] = own[..] {
            spawns.push(DeathSpawn { owner: guid, template: one, pos, quat });
        } else {
            let base = if align == 1 { Quat::IDENTITY } else { turn };
            let share = std::f32::consts::TAU / own.len() as f32;
            let at = (Vec3::from(pos) + Vec3::from(DEATH_RING)).to_array();
            spawns.extend(own.iter().enumerate().map(|(i, &template)| DeathSpawn { owner: guid, template, pos: at, quat: (Quat::from_rotation_y(share * (i + 1) as f32) * base).to_array() }));
        }
        println!("[death] 0x{guid:08X} of 0x{template:08X} leaves {:08X?} at {pos:.2?}", spawns.iter().map(|s| s.template).collect::<Vec<_>>());
        self.kill_side(guid, "the SpawnOnDeath container 0x00DF7888")?.spawns.extend(spawns);
        Ok(())
    }
    fn on_death_script(&mut self, guid: u32) -> Result<(), String> {
        self.kill_side(guid, "the ObjectScript container 0x017BDD58")?.script_deaths.push(guid);
        Ok(())
    }
    fn killed_by_player(&mut self, record: &KillRecord) -> Result<(), String> {
        self.unported_once(0x0052_4839, record.guid, "the co-op KilledByPlayer Lua call");
        Ok(())
    }
    /// The human tail `FUN_00521700` (body `0x00608750`): the guid is kept for the caller, which posts the human's `Die`
    /// message ([`crate::gameplay::GameplaySystems::take_human_deaths`]).
    fn kill_human(&mut self, guid: u32) -> Result<(), String> {
        self.kill_side(guid, "the human kill tail FUN_00521700")?.dead_humans.push(guid);
        Ok(())
    }
    /// The "other" tail `0x00524864`–`0x005249DD`: the guid is kept for the caller, which knows whether the object has a
    /// RuntimeModelState row (`0x00DF9310`): with one it stays, its machine having been told by [`Self::kill_nodes`];
    /// without one it is deleted ([`crate::gameplay::GameplaySystems`]). Not ported: the post `0x005267A0` for an object
    /// with a row in `0x017BD8B0` whose `+0x08` is not 0 (its name and its reader are not read).
    fn kill_other(&mut self, guid: u32) -> Result<(), String> {
        self.kill_side(guid, "the kill tail 0x00524864")?.others.push(guid);
        Ok(())
    }
    /// `FUN_004D5140`: the post to the object-death queue, which the event manager's walk takes ([`crate::gameplay::GameplaySystems::take_object_deaths`]).
    /// Not ported: the queue's other subscribers (the ones the corpse manager would be among, not read).
    fn kill_done(&mut self, record: &KillRecord) -> Result<(), String> {
        self.kill_side(record.guid, "the object-death queue 0x011BA250")?.deaths.push([record.guid, record.word4, record.word8]);
        Ok(())
    }
}

/// `[0x00D1475C]`: 1 in the static file and both captures (`Airstrike.SpawnOrdnance` clears it around its spawn; the port
/// does not port that clear).
const ORDNANCE_GUARD: u32 = 1;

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
    /// The keys the colour pass drew in the last frame ([`crate::gameplay::GameplaySystems::set_drawn_entities`]).
    pub drawn: &'a BTreeSet<u32>,
    /// The templates the fire path spawns (muzzle flashes, shells), in order; the engine runs the spawn worker with them
    /// after the step's fire pass ([`crate::game_world::StreamingWorld::execute_fire_spawns`]).
    pub fx: &'a mut Vec<FireSpawn>,
    /// Where the game's camera is; `None` without one.
    pub eye: Option<[f32; 3]>,
}

/// A template the fire path spawns at a weapon's node (`FUN_006746D0`, `0x0051EC1C` and `0x0051ED01`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FireSpawn {
    pub template: u32,
    /// The node's frame when the shot was fired (`FUN_008244D0` of its matrix).
    pub pos: [f32; 3],
    pub quat: [f32; 4],
    /// The weapon and the node of it the spawned object is linked to (`FUN_00649180`, `0x0051EC5F`); `None` for a shell,
    /// which stays where it was spawned.
    pub link: Option<(u32, u32)>,
}

/// `[0x00B9B980]`: a weapon farther than this from every view ejects no shell (`0x0051EC95`).
const SHELL_DISTANCE: f32 = 20.0;

impl EngineFireHost<'_> {
    fn report(&self, address: u32, what: &str) {
        if self.reported.borrow_mut().insert(address) {
            println!("[unported] 0x{address:08X} fire path: {what}: it does nothing");
        }
    }

    fn hardpoint(&self, key: u32, hash: u32, at: &str) -> Result<Option<[f32; 16]>, String> {
        let stream = self.stream.ok_or_else(|| format!("{at}: 0x{key:08X}'s hardpoint 0x{hash:08X}: no streaming world holds the model instances"))?;
        let mut s = stream.try_borrow_mut().map_err(|_| format!("{at}: the streaming world is borrowed during the fire path"))?;
        s.instance_hardpoint(crate::game_world::HardpointLookup::FindTransforms, key, hash).map_err(|e| format!("{at}: {e}"))
    }
}

impl FireHost for EngineFireHost<'_> {
    /// The RuntimeSceneObject record of `weapon`, which the fire path passes as the RuntimeWeaponProjectile's handle key
    /// ([`mercs2_combat::components::RuntimeWeaponProjectile::handle`]; [`GuidMap::runtime_scene`]). Its `+0x20` bit 0 is the muzzle gate
    /// (`0x0051EB80`). In the exe the walk `FUN_00466A00` (`0x466A31`–`0x466A5D`) copies bit 3 of the render object's
    /// `+0x14` into it, and the render pass sets that bit after it draws the object (`0x467AAC`, `0x468C81`, `0x468E1A`).
    /// The port sets bit 0 when the colour pass drew the weapon in the last frame (INFERRED: the port's colour pass stands
    /// for the exe's draw that sets bit 3). The other bits of the byte are not modelled; the firing code reads bit 0 only.
    fn weapon_record(&self, weapon: u32) -> Result<Option<WeaponRecord>, String> {
        let guids = self.guids.try_borrow().map_err(|_| "the fire host: the GuidMap is borrowed mutably".to_string())?;
        Ok(guids.runtime_scene(weapon).map(|_| WeaponRecord { byte_20: if self.drawn.contains(&weapon) { 0x01 } else { 0x00 } }))
    }
    fn weapon_frame(&self, weapon: u32) -> Result<WeaponFrame, String> {
        let guids = self.guids.try_borrow().map_err(|_| "the fire host: the GuidMap is borrowed mutably".to_string())?;
        if let Some(r) = guids.runtime_scene(weapon) {
            return Ok(WeaponFrame { pos: r.pos, stamp: r.stamp, quat: r.quat });
        }
        let (pos, quat) = guids.scene_frame(weapon).ok_or_else(|| format!("weapon 0x{weapon:08X}: FUN_00665AF0 finds no frame of it"))?;
        Ok(WeaponFrame { pos, stamp: 0, quat })
    }
    /// `0x00688770` on the weapon's model instance: [`crate::game_world::StreamingWorld::instance_hardpoint`].
    fn weapon_node(&mut self, weapon: u32, hash: u32) -> Result<Option<[f32; 16]>, String> {
        self.hardpoint(weapon, hash, "FUN_0051A4A0")
    }
    fn owner_actor(&mut self, owner: u32) -> Result<bool, String> {
        Ok(self.actors.contains(&owner))
    }
    fn owner_seated(&mut self, owner: u32) -> Result<bool, String> {
        let stream = self.stream.ok_or_else(|| format!("0x004E0BD0: 0x{owner:08X}'s seat: no streaming world holds the seats"))?;
        let s = stream.try_borrow().map_err(|_| "0x004E0BD0: the streaming world is borrowed during the fire path".to_string())?;
        Ok(matches!(s.riding_of(owner), crate::locomotion::Riding::Seated(_)))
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
    /// The shooter's face: the ring `0x1213600` (100 records of `0x14` bytes) takes `{owner, 0xD3D137BC, 1.0, 2.0, 1}`, whose
    /// id is `pandemic_hash_m2("angry")`; its other posts are `blink` `0x416C2F99` (`0x689955`) and `scared` `0xF3F00055`
    /// (`0x68A026`).
    fn post_fire_stance(&mut self, _record: [u32; 4], _byte: u8) -> Result<(), String> {
        self.report(0x004F_2280, "the owner's facial expression post FUN_004F2280 (\"angry\", FaceFX; its readers not ported, anim stream)");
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
    /// `FUN_00589560(class, owner)`: the owner's `Suspect` record (`0x017C05A8`; added when there is none) takes
    /// `[0xB9B694 + 4 class]` (1, 2, 6, 6, 2, 15) in its float `class`. It starts no animation: it is what others suspect a
    /// shooter in disguise of.
    fn fire_animation(&mut self, _class: u32, _owner: u32) -> Result<(), String> {
        self.report(0x0058_9560, "the owner's Suspect record 0x017C05A8, FUN_00589560 (disguise; faction stream)");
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
    /// The WeaponEffects row of the weapon's SceneObject template.
    fn weapon_effects(&self, weapon: u32) -> Result<Option<mercs2_combat::stats::WeaponEffects>, String> {
        let t = self.templates.ok_or_else(|| format!("0x{weapon:08X}: WeaponEffects: the weapon templates are not loaded"))?;
        let template = self.guids.try_borrow().map_err(|_| "the fire host: the GuidMap is borrowed mutably".to_string())?.scene(weapon).map_or(0, |r| r.template);
        Ok(t.effects.get(&template).copied())
    }
    /// `FUN_006746D0` of the flash template and its link to the weapon (`0x0051EC1C`–`0x0051EC5F`): a request, run with the
    /// step's round spawns. The spawn brings the template's effect and its linked children (the light, a launcher's blast out
    /// of the back of the tube).
    fn muzzle_flash(&mut self, flash: MuzzleFlash) -> Result<(), String> {
        let m = flash.frame;
        self.fx.push(FireSpawn {
            template: flash.template,
            pos: [m[12], m[13], m[14]],
            quat: mercs2_core::d3dx::matrix_to_quaternion(&m),
            link: Some((flash.weapon, flash.hardpoint)),
        });
        Ok(())
    }
    /// The shell's spawn (`0x0051ED01`). Its distance gate reads the record's word per view at `+0x28`, taken as the distance
    /// from the camera (INFERRED; the record's writer of it is not read).
    fn shell_eject(&mut self, _weapon: u32, template: u32, frame: [f32; 16]) -> Result<(), String> {
        let at = [frame[12], frame[13], frame[14]];
        let near = self.eye.is_some_and(|e| mercs2_core::glam::Vec3::from(e).distance(mercs2_core::glam::Vec3::from(at)) < SHELL_DISTANCE);
        if !near || template == 0 {
            return Ok(());
        }
        self.fx.push(FireSpawn { template, pos: at, quat: mercs2_core::d3dx::matrix_to_quaternion(&frame), link: None });
        Ok(())
    }
    fn unported(&mut self, u: FireUnported, weapon: u32) {
        self.report(u.address, &format!("{} (weapon 0x{weapon:08X})", u.what));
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

    /// The muzzle gate's byte (bit 0 of the RuntimeSceneObject `+0x20`) follows the colour pass's last frame: set for a
    /// weapon it drew, clear for one it did not, and no byte for a key with no record.
    #[test]
    fn the_weapon_record_bit_follows_the_last_frame_draw() {
        let mut gm = GuidMap::new();
        gm.set_render_object(0x8000_7212, 0x77, || Ok(0)).unwrap();
        gm.set_render_object(0x8000_7213, 0x78, || Ok(0)).unwrap();
        let gm = RefCell::new(gm);
        let drawn: BTreeSet<u32> = [0x8000_7212].into_iter().collect();
        let reported = RefCell::new(BTreeSet::new());
        let (mut events, mut camera, mut fx) = (Vec::new(), Vec::new(), Vec::new());
        let (actors, infinite, linked) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
        let host = EngineFireHost {
            guids: &gm,
            stream: None,
            templates: None,
            actors: &actors,
            infinite: &infinite,
            linked: &linked,
            players: 1,
            events: &mut events,
            camera: &mut camera,
            fx: &mut fx,
            reported: &reported,
            drawn: &drawn,
            eye: None,
        };
        assert_eq!(host.weapon_record(0x8000_7212).unwrap().map(|r| r.byte_20), Some(0x01), "drawn last frame: bit 0 set");
        assert_eq!(host.weapon_record(0x8000_7213).unwrap().map(|r| r.byte_20), Some(0x00), "not drawn: bit 0 clear");
        assert!(host.weapon_record(0x8000_7214).unwrap().is_none(), "no record, no byte");
    }

    /// A flash of the carbine becomes one spawn of its template at the node's frame, linked to the weapon's node; a shell one
    /// at its node's frame with no link, and only with the camera nearer than 20 m.
    #[test]
    fn a_muzzle_flash_and_a_shell_become_spawns_at_the_weapons_nodes() {
        use mercs2_combat::stats::WeaponEffects;
        let mut gm = GuidMap::new();
        gm.set_scene(0x4000_5256, SceneRow { pos: [0.0; 3], quat: [0.0, 0.0, 0.0, 1.0], template: 0x8000_7212, state: 0 });
        let gm = RefCell::new(gm);
        let mut t = WeaponTemplates::default();
        t.effects.insert(0x8000_7212, WeaponEffects { muzzle_flash_hardpoint: 0xB148_6EF3, muzzle_flash_template: 0x8000_AED5, shell_eject_hardpoint: 0x3D10_6439, shell_eject_template: 0x9000_0081 });
        let (drawn, reported) = (BTreeSet::new(), RefCell::new(BTreeSet::new()));
        let (mut events, mut camera, mut fx) = (Vec::new(), Vec::new(), Vec::new());
        let (actors, infinite, linked) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
        let mut host = EngineFireHost { guids: &gm, stream: None, templates: Some(&t), actors: &actors, infinite: &infinite, linked: &linked, players: 1, events: &mut events, camera: &mut camera, fx: &mut fx, reported: &reported, drawn: &drawn, eye: Some([0.0, 2.0, 0.0]) };
        let fx_row = host.weapon_effects(0x4000_5256).unwrap().unwrap();
        assert_eq!((fx_row.muzzle_flash_hardpoint, fx_row.muzzle_flash_template), (0xB148_6EF3, 0x8000_AED5));
        // a quarter turn about up, 5 m ahead of the camera
        let frame = [0.0, 0.0, -1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 2.0, 5.0, 1.0f32];
        host.muzzle_flash(MuzzleFlash { owner: 0x4000_0001, weapon: 0x4000_5256, template: 0x8000_AED5, hardpoint: 0xB148_6EF3, frame }).unwrap();
        host.shell_eject(0x4000_5256, 0x9000_0081, frame).unwrap();
        host.eye = Some([0.0, 2.0, -16.0]);
        host.shell_eject(0x4000_5256, 0x9000_0081, frame).unwrap();
        host.eye = None;
        host.shell_eject(0x4000_5256, 0x9000_0081, frame).unwrap();
        let quat = mercs2_core::d3dx::matrix_to_quaternion(&frame);
        assert_eq!(
            fx,
            [
                FireSpawn { template: 0x8000_AED5, pos: [0.0, 2.0, 5.0], quat, link: Some((0x4000_5256, 0xB148_6EF3)) },
                FireSpawn { template: 0x9000_0081, pos: [0.0, 2.0, 5.0], quat, link: None },
            ],
            "the shell 21 m from the camera and the one with no camera are not spawned"
        );
        assert!((quat[1].abs() - 0.5f32.sqrt()).abs() < 1e-6, "turned about up: {quat:?}");
    }

    fn host<'a>(
        guids: &'a RefCell<GuidMap>,
        queue: &'a mut DeleteQueue,
        reported: &'a RefCell<BTreeSet<u32>>,
        requests: &'a mut Vec<RoundRequest>,
        fakes: &'a mut BTreeMap<u32, FakeProjectileRow>,
        weapons: &'a BTreeMap<u32, (u32, u32)>,
    ) -> EngineRoundHost<'a> {
        EngineRoundHost { guids, queue, templates: None, deleting: false, stream: None, players: None, reported, requests, fakes, weapons, listener: None, kill: None, noise: NoiseReads::default() }
    }

    /// The scene reads answer from the GuidMap: the SceneObject frame (stored i16s, word 1), the state bits,
    /// and the RuntimeSceneObject record with its render object's countdown. A guid without a row is an error
    /// naming the null read; one without a record has none (`0x004350FA`, `0x00649CA5`), and a write or countdown
    /// through a record that is not there is an error.
    #[test]
    fn the_scene_reads_answer_from_the_guid_map() {
        let (gm, mut q, rep, mut reqs, mut fakes, weapons) = (RefCell::new(GuidMap::new()), DeleteQueue::default(), RefCell::new(BTreeSet::new()), Vec::new(), BTreeMap::new(), BTreeMap::new());
        gm.borrow_mut().set_scene(7, SceneRow { pos: [1.0, 2.0, 3.0], quat: [0.0, 0.0, 0.0, 1.0], template: 0x8000_0042, state: 2 });
        let mut h = host(&gm, &mut q, &rep, &mut reqs, &mut fakes, &weapons);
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
            let (gm, mut q, rep, mut reqs, mut fakes, weapons) = (RefCell::new(GuidMap::new()), DeleteQueue::default(), RefCell::new(BTreeSet::new()), Vec::new(), BTreeMap::new(), BTreeMap::new());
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
            let links = std::cell::RefCell::new(mercs2_core::RuntimePhysicalLinks::new());
            let frame = crate::combat::GameplayFrame { gravity: [0.0, -9.0, 0.0], viewers: [None; mercs2_core::hibernation::MAX_VIEWERS], links: &links, actors: &crate::combat::NoPhysicsActorRows };
            let water = crate::water_sim::WaterWorld::new();
            let matrix = crate::combat::ModifierMatrix::new();
            let templates = WeaponTemplates::default();
            let mut h = host(&gm, &mut q, &rep, &mut reqs, &mut fakes, &weapons);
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
        let (gm, mut q, rep, mut reqs, mut fakes, weapons) = (RefCell::new(GuidMap::new()), DeleteQueue::default(), RefCell::new(BTreeSet::new()), Vec::new(), BTreeMap::new(), BTreeMap::new());
        let mut h = host(&gm, &mut q, &rep, &mut reqs, &mut fakes, &weapons);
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
        assert_eq!(h.fake_row(1), Ok(None), "the RuntimeFakeProjectile container holds no row for 1");
        assert!(h.kill_human(1).unwrap_err().contains("FUN_00521700"), "no kill runs on this host");
        assert!(h.health_row(1).unwrap_err().contains("0x017BEF78"));
        assert!(h.projectile_physics_row(1).unwrap_err().contains("not loaded"));
        let t = WeaponTemplates::default();
        h.templates = Some(&t);
        assert_eq!(h.projectile_physics_row(1), Ok(None));
        assert_eq!(h.flight_noise_row(1), Ok(None));
        // the round spawn's reads of the streaming world's rows wait for one; the spawn mints a key and records its request
        assert!(h.physical_link_row(1).unwrap_err().contains("no streaming world"));
        assert!(h.prop_physics_row(1).unwrap_err().contains("no streaming world"));
        assert!(h.model_name_row(1).unwrap_err().contains("no streaming world"), "the ModelName rows are the streaming world's templates");
        let xf = WeaponFrame { pos: [0.0; 3], stamp: 0, quat: [0.0; 4] };
        let key = h.spawn(0x8000_0001, &xf).unwrap();
        assert_ne!(key, 0, "the key is minted, not answered as none");
        assert_eq!(h.requests.as_slice(), &[RoundRequest { key, template: 0x8000_0001, xf }]);
    }

    /// The round containers the host holds now answer from their rows: RuntimeFakeProjectile (a new row is true, an overwrite
    /// false, a removal leaves none, `FUN_0064A600` / `0x005E0580`), the step's RuntimeWeapon owners (`0x017BEC08`), and the
    /// Players record's aim and origin (`+0x124`, `+0x130`) once a roster is attached.
    #[test]
    fn the_round_containers_the_host_holds_answer_from_their_rows() {
        let (gm, mut q, rep, mut reqs, mut fakes) = (RefCell::new(GuidMap::new()), DeleteQueue::default(), RefCell::new(BTreeSet::new()), Vec::new(), BTreeMap::new());
        let mut weapons = BTreeMap::new();
        weapons.insert(0x4000_0005, (0x4000_0004, 0x4000_0014));
        let frame = WeaponFrame { pos: [1.0; 3], stamp: 1, quat: [0.0, 0.0, 0.0, 1.0] };
        let row = FakeProjectileRow { range: 3.0, placed: frame, recorded: frame };
        let mut h = host(&gm, &mut q, &rep, &mut reqs, &mut fakes, &weapons);
        assert_eq!(h.set_fake_row(7, &row), Ok(true), "a new row");
        assert_eq!(h.set_fake_row(7, &row), Ok(false), "a row it has is overwritten");
        assert_eq!(h.fake_row(7), Ok(Some(row)));
        assert_eq!(h.remove_fake_row(7), Ok(()));
        assert_eq!(h.fake_row(7), Ok(None), "the removal leaves none");
        assert_eq!(h.weapon_row(0x4000_0005), Ok(Some((0x4000_0004, 0x4000_0014))));
        assert_eq!(h.weapon_row(0x4000_0006), Ok(None), "not a RuntimeWeapon of this step");
        assert!(h.player_aim(0x4000_0014).unwrap_err().contains("no roster"));
        assert!(h.hibernation_row(7).unwrap_err().contains("no streaming world"));
    }

    /// A player's round through the crate's round spawn `FUN_00531850` on the engine host, as the fire pass's closure calls
    /// it: its first read, the template's PhysicalLink rows, needs the streaming world, so with none the spawn stops there
    /// with an error naming it, no worker is asked and no RuntimeProjectile is registered.
    #[test]
    fn a_players_round_through_the_engine_host_waits_for_its_worker() {
        use crate::combat::projectile::FlightState;
        use crate::combat::round_spawn::{init_round, spawn_round, RoundParams};
        let (gm, mut q, rep, mut reqs, mut fakes, weapons) = (RefCell::new(GuidMap::new()), DeleteQueue::default(), RefCell::new(BTreeSet::new()), Vec::new(), BTreeMap::new(), BTreeMap::new());
        let t = WeaponTemplates::default();
        let mut h = host(&gm, &mut q, &rep, &mut reqs, &mut fakes, &weapons);
        h.templates = Some(&t);
        let (mut world, mut state) = (mercs2_core::World::new(), FlightState::default());
        let links = std::cell::RefCell::new(mercs2_core::RuntimePhysicalLinks::new());
        let mut params = RoundParams { shooter: 0x4000_4E98, owner: 0x4000_4E98, weapon: 0x4000_5256, player: 0x4000_0014, flags: 2, ..RoundParams::default() };
        let frame = WeaponFrame { pos: [1.0, 2.0, 3.0], stamp: 3, quat: [0.0, 0.0, 0.0, 1.0] };
        let got = spawn_round(&mut world, &mut state, &mut h, 0x8000_569F, &frame, &mut params, |w, s, h, k, p| init_round(w, s, h, &links, &mut |_, _| (false, None), k, p));
        assert!(got.unwrap_err().contains("PhysicalLink container"), "the round's PhysicalLink read needs the streaming world's templates");
        assert_eq!(h.requests.len(), 0, "the spawn stopped at that read, before it asked its worker for a round");
        assert_eq!(world.query::<&crate::combat::components::RuntimeProjectile>().iter().count(), 0, "no round registered");
    }
}
