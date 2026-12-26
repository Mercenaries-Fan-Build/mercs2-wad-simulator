//! The round spawn `FUN_00531850` (entered through the split thunk `0x004F2A36` at `0x0053185F`; the
//! fire path `FUN_0051E550` calls it at `0x0051E9F7`), the round pool it takes from and adds to (the
//! table `0x00ED9718`; take `FUN_00531480`, whose x86 body is `0x006BC2B0`; add `FUN_00531620`) and the
//! round's registration `FUN_00531BE0` with its record init `FUN_0052FB80`.
//!
//! A round is an entity spawned from its AmmoTemplate. The spawn reads three of the template's
//! components (PhysicalLink, `_PropPhysics`, ModelName). A bullet's template has neither of the first two, so with
//! spawn flag `0x2` it is *pooled*: a cached round of the same template is relaunched instead of a new
//! entity being spawned. The round's own components (ProjectilePhysics, HibernationControl, FlightNoise,
//! DamageKey) are not copied onto it. Each read of one resolves the round's own row and falls back to its
//! template's ([`resolve`], `FUN_00649C00`).
//!
//! Everything outside this crate goes through [`RoundHost`]. The record init that makes the round fly,
//! `FUN_00531CC0`, is [`init_round`], which the spawn calls through a closure.
//!
//! The pool's frame tick `FUN_005316B0` is [`RoundPool::tick`]; the round destroy `0x00532910` (the schedule's
//! callee) is [`destroy_round`], with the pool return `FUN_00531570` ([`RoundPool::release`]).
//!
//! Gate G22 (`docs/reverse_engineer/weapons_damage/gates/gen_g22_round_spawn.py` in the notes repository)
//! runs `FUN_00531850` from the exe's bytes on the mid-mission capture; gate G23
//! (`gen_g23_round_init.py`) runs `FUN_00531CC0` the same way, and gate G24 (`gen_g24_round_pool.py`) the tick
//! and the destroy; gate G27 (`gen_g27_delete_record.py`) the delete queue consumer's per-record action.

use std::collections::BTreeMap;

use hecs::World;

use mercs2_core::d3dx::{look_at, matrix_to_quaternion};
use mercs2_core::delete_queue::{DeleteQueue, DeleteRecord, DELETE_CONSUMER};
use mercs2_core::RuntimePhysicalLinks;

use crate::components::{RuntimeFlightNoise, RuntimeOwnerGuid, RuntimeProjectile, WeaponFrame, PF_DYING, PF_LAUNCHED, PF_TRACER};
use crate::projectile::{forward, inside_box, FlightState, ProjectileTable, ONE, UP};
use crate::stats::{ControllerVelocity, ProjectilePhysics};

/// `0x00531626`: the pool holds at most this many rounds.
pub const POOL_CAP: usize = 0x50;
/// `[0x00D1B28C]` = 75 (static `.data`, the same in both captures): the cap on [`RoundSpawn::pooled`].
pub const POOLED_CAP: i32 = 0x4B;
/// `[0x00D1BE1C]` = 30 (static `.data`, the same in both captures): the cap on [`RoundSpawn::unpooled`].
pub const UNPOOLED_CAP: i32 = 0x1E;

/// The VM fragment at `0x006BC350` (`call 0x01A53CE0` with the descriptor `0x02457E38`) yields the mask the take
/// ANDs into a reused round's pool flags, then ORs `0x4` in. Run from both captures' bytes (the wrapper's
/// `[0x021FA030]` → `0x02CF0000` → the interpreter `0x01E68C18`), it is `0x0000FFF7` for any register input: bit 3
/// cleared. The `or ecx,4` after it sets bit 2, so the stored word is the same as with `0xFFF3`, and no gate can
/// tell the two apart from the take's output.
const TAKE_MASK: u16 = 0xFFF7;
/// `0x005316B9`: with more than this many rounds in the pool, the tick evicts one long-idle round.
pub const EVICT_ABOVE: u32 = 0x32;
/// `0x00531707`: an idle round's age must be above this for the tick to evict it.
pub const EVICT_AGE: u16 = 0xC8;
/// `[0x017BED4C]`: RuntimeProjectile's id for `FUN_006656D0` (236 in both captures).
pub const RUNTIME_PROJECTILE_ID: i16 = 236;
/// `[0x017BED9C]`: RuntimeFakeProjectile's id (-1 in both captures).
pub const RUNTIME_FAKE_PROJECTILE_ID: i16 = -1;
/// `[0x017BF6FC]`: RuntimeHomingProjectile's id (-1 in both captures).
pub const RUNTIME_HOMING_PROJECTILE_ID: i16 = -1;

/// The spawn parameters, the 0x20-byte record `FUN_0051E550` builds at `[esp+0x48]` and passes as the second
/// argument. The spawn reads `+0x14` and `+0x1C` and writes `+0x18` and `+0x1C`; [`init_round`] reads the
/// rest.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RoundParams {
    /// `+0x00`: the fire delay's overshoot, seconds. Above 0, the round starts `speed × overshoot` ahead.
    pub overshoot: f32,
    /// `+0x04`: the speed, when above 0.
    pub speed: f32,
    /// `+0x08`: the shooter: the record's `+0x78`, its RuntimeOwnerGuid, and the body whose velocity a
    /// physical projectile adds.
    pub shooter: u32,
    /// `+0x0C`: the aim converge needs it equal to the shooter; the FlightNoise CrouchModifier reads its
    /// object's `+0x414`.
    pub owner: u32,
    /// `+0x10`: the weapon: the record's `+0x74`, and the RuntimeWeapon row the association comes from.
    pub weapon: u32,
    /// `+0x14`: the Players key of a hero-fired round, else 0. The caps are not applied when it is set
    /// (`0x00531925`); it sets the record's `0x1000`, HumanBoost applies, and the aim converge reads its
    /// Players record.
    pub player: u32,
    /// `+0x18`: the AmmoTemplate, written by the spawn (`0x00531A9D`).
    pub template: u32,
    /// `+0x1C`: the flags. In: `0x1` the aim converge, `0x2` poolable and counted, `0x4` with a model. Out:
    /// `0x8` the template has a PhysicalLink, `0x10` a `_PropPhysics`, `0x40` the round is in the pool,
    /// `0x80` the pool entry's model bit (`0x00531A55`–`0x00531AA0`).
    pub flags: u32,
}

/// A FlightNoise row (container `0x017BCBD8`, stride `0x18`). The names are the schema reader
/// `FUN_0065DD50`'s, placed by where it stores each value in its default record (`[esp+0x10]`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FlightNoise {
    /// `+0x00` Pitch, `+0x04` Yaw, `+0x08` Roll, degrees.
    pub angles: [f32; 3],
    /// `+0x0C` Damping.
    pub damping: f32,
    /// `+0x10` CrouchModifier.
    pub crouch_modifier: f32,
    /// `+0x14` SelfCorrecting.
    pub self_correcting: u32,
}

/// `[0x00DF57C4]` (`0x3C8EFA35`): degrees to radians.
const DEG_TO_RAD: f32 = f32::from_bits(0x3C8E_FA35);
/// `[0x00BBB99C]`.
const HALF: f32 = 0.5;
/// `[0x011766F0]`–`[0x011766F8]`: 0 in both captures. That nothing writes it is INFERRED: the readers the
/// corpus documents take it as the zero vector.
const ZERO: [f32; 3] = [0.0; 3];
/// `[0x017BEDEC]`: RuntimeFlightNoise's id for `FUN_00665590` (-1 in both captures, so the call does nothing).
pub const RUNTIME_FLIGHT_NOISE_ID: i16 = -1;
/// `[0x017BF15C]`: RuntimeOwnerGuid's id for `FUN_00665590` (217 in both captures).
pub const RUNTIME_OWNER_GUID_ID: i16 = 217;

/// One entry of the pool table `0x00ED9718` (stride `0x10`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PoolEntry {
    /// `+0x00`: the AmmoTemplate.
    pub template: u32,
    /// `+0x04`: the round's guid.
    pub key: u32,
    /// `+0x08`: the model instance an idle round with a model keeps ([`RoundHost::instance_acquire`]), the
    /// host's handle (the exe's pointer); 0 for none. The add writes 0.
    pub instance: u32,
    /// `+0x0C`: bit 0 in flight, bit 1 with a model, bit 2 relaunched with a model (the tick drops the
    /// instance), bit 3 back in the pool with a new instance (the tick parks it); bits 4–15 the add keeps
    /// from what the slot held.
    pub flags: u16,
    /// `+0x0E`: frames idle, counted by the pool tick. The add leaves it as the slot held it; the return
    /// zeroes it.
    pub age: u16,
}

/// The pool: the table `0x00ED9718`, its count `[0x01175DEC]` and `[0x01175DF0]`, which an added key above
/// it raises to that key + 1. The table is fixed and its slots keep what they last held, as the exe's static array does:
/// the add rewrites only some of an entry's bits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoundPool {
    pub entries: Vec<PoolEntry>,
    pub count: u32,
    pub next_key: u32,
}

impl Default for RoundPool {
    fn default() -> Self {
        RoundPool { entries: vec![PoolEntry::default(); POOL_CAP], count: 0, next_key: 0 }
    }
}

impl RoundPool {
    /// `FUN_00531480` (`jmp [0x0245F66C]`, the body `0x006BC2B0`): take an idle round of `template`.
    /// An entry whose model bit equals `model` is taken at once. Failing that, the first idle entry of
    /// the template is taken, and the reported flag is `model` (the round lacks the model it is asked
    /// for). Returns the round's key (0: none) and that flag. The flag is only reported when an entry is
    /// taken.
    pub fn take(&mut self, template: u32, model: bool) -> (u32, bool) {
        let mut best = None;
        let mut out = false;
        let mut budget = 10;
        for i in 0..self.count as usize {
            let w = self.entries[i].flags;
            if w & 1 != 0 || self.entries[i].template != template {
                continue;
            }
            let has = (w >> 1) & 1 != 0;
            if has == model {
                best = Some(i);
                out = false;
                break;
            }
            if budget > 1 {
                best = Some(i);
                out = model && !has;
                budget = 1;
            }
        }
        let Some(i) = best else { return (0, out) };
        let e = &mut self.entries[i];
        e.flags |= 1;
        if e.flags & 2 != 0 && model {
            e.flags = (e.flags & TAKE_MASK) | 4;
        }
        let keep = e.flags & 2 != 0 || out;
        e.flags = (e.flags & !2) | (u16::from(keep) << 1);
        (e.key, out)
    }

    /// `FUN_00531620(template, model)` with the key in `esi`: put a new round in the pool. False when
    /// the pool is full; true, changing nothing, when the key is already in it.
    pub fn add(&mut self, template: u32, model: bool, key: u32) -> bool {
        if self.count as usize >= POOL_CAP {
            return false;
        }
        if self.entries[..self.count as usize].iter().any(|e| e.key == key) {
            return true;
        }
        if key > self.next_key {
            self.next_key = key.wrapping_add(1);
        }
        let e = &mut self.entries[self.count as usize];
        self.count += 1;
        e.template = template;
        e.flags = (((e.flags & 0xFFFD) | (u16::from(model) << 1)) & 0xFFF3) | 1;
        e.key = key;
        e.instance = 0;
        true
    }

    /// `FUN_00531570` (`jmp [0x02459118]`; the mid-mission capture's slot holds the x86 body `0x0247A0C0`), the
    /// key in `eax`: a round in flight comes back to the pool. False for a key above [`RoundPool::next_key`]
    /// (unsigned), a key not in the pool, or a round not in flight (bit 0 clear). Otherwise the flags lose bits
    /// 0, 2 and 3 and the age is 0; a round with a model (bit 1) and no instance acquires one
    /// ([`RoundHost::instance_acquire`], `FUN_00649C60` and `0x00649DE0`) and takes bit 3, even when the answer
    /// is 0. The static guard `[0x0198E180]` (bit 0 set in both captures) is not held.
    pub fn release<H: RoundHost + ?Sized>(&mut self, host: &mut H, key: u32) -> Result<bool, String> {
        if key > self.next_key {
            return Ok(false);
        }
        let n = self.count as usize;
        let Some(e) = self.entries[..n].iter_mut().find(|e| e.key == key) else { return Ok(false) };
        if e.flags & 1 == 0 {
            return Ok(false);
        }
        e.flags &= 0xFFF2;
        e.age = 0;
        if e.flags & 2 != 0 && e.instance == 0 {
            e.instance = host.instance_acquire(key)?;
            e.flags = (e.flags & 0xFFFB) | 8;
        }
        Ok(true)
    }

    /// `FUN_005316B0`, once a frame (`FUN_004C9740` at `0x004C9C22`, after `FUN_0050EFA0`). It gives a relaunched round
    /// its render object back: without it no round of the pool is drawn a second time. Per entry, with its flags `w` read
    /// once:
    /// - an idle entry (`w` bit 0 clear) ages by 1 (16-bit wrap, then at most `0xFFFE`); with more than
    ///   [`EVICT_ABOVE`] entries at the tick's start and an age above [`EVICT_AGE`] it becomes the candidate (the
    ///   last such entry wins);
    /// - `w` bit 3: with an instance it is parked ([`RoundHost::instance_park`]), without one the entry loses
    ///   bit 1; else `w` bit 2: with an instance it is dropped ([`RoundHost::instance_drop`]) and the entry's
    ///   instance is 0, without one the entry loses bit 1;
    /// - bits 2 and 3 are cleared.
    ///
    /// Then a candidate other than entry 0 (`test ax,ax`: entry 0 is never evicted, retail defect catalog 36) is
    /// evicted: with bit 1 its
    /// instance (if any) goes to the free list ([`RoundHost::instance_free`]) and it loses bit 1 and the
    /// instance; the last entry moves into its slot (the last slot keeps its bytes) and its key goes on the
    /// deferred delete queue ([`RoundHost::queue_delete`]).
    pub fn tick(&mut self, host: &mut impl RoundHost) -> Result<(), String> {
        let crowded = self.count > EVICT_ABOVE;
        let mut candidate: u16 = 0;
        for i in 0..self.count as usize {
            let e = &mut self.entries[i];
            let w = e.flags;
            if w & 1 == 0 {
                e.age = e.age.wrapping_add(1).min(0xFFFE);
                if crowded && e.age > EVICT_AGE {
                    candidate = i as u16;
                }
            }
            if w & 8 != 0 {
                if e.instance == 0 {
                    e.flags = w & 0xFFFD;
                } else {
                    host.instance_park(e.instance)?;
                }
            } else if w & 4 != 0 {
                if e.instance == 0 {
                    e.flags = w & 0xFFFD;
                } else {
                    host.instance_drop(e.key, e.instance)?;
                    e.instance = 0;
                }
            }
            e.flags &= 0xFFF3;
        }
        if candidate == 0 {
            return Ok(());
        }
        let i = usize::from(candidate);
        let e = &mut self.entries[i];
        if e.flags & 2 != 0 {
            if e.instance != 0 {
                host.instance_free(e.instance)?;
            }
            e.flags &= 0xFFFD;
            e.instance = 0;
        }
        let key = e.key;
        self.count -= 1;
        let last = self.count as usize;
        if last != i {
            self.entries[i] = self.entries[last];
        }
        host.queue_delete(key);
        Ok(())
    }
}

/// The spawn's state across frames.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoundSpawn {
    pub pool: RoundPool,
    /// `[0x01175DF8]`: counted pooled spawns, capped by [`POOLED_CAP`]. The spawn raises it (`0x00531A3C`);
    /// [`destroy_round`] lowers it for every round the pool takes back, counted or not, and a VM fragment stores 0
    /// when that goes below 0 (`0x0047248B`). These are its only writers the exe's bytes name (the VM fragments
    /// carry addresses in their own encoding, so others are not excluded). 4 in the mid-mission capture, whose 37
    /// pooled rounds are all idle.
    pub pooled: i32,
    /// `[0x01175DFC]`: counted spawns outside the pool without a `_PropPhysics`, capped by
    /// [`UNPOOLED_CAP`]. The spawn raises it (`0x00531A49`); [`destroy_round`] lowers it for a round it deletes
    /// whose record has `0x2000` and not `0x10`, with the same store of 0 below 0 (`0x004724EB`).
    pub unpooled: i32,
    /// `[0x00CFC0F7]`: the spawn parity, the record's bit 0; [`init_round`] flips it after each round (0 in
    /// the mid-mission capture, 1 in the new-game one).
    pub parity: u8,
    /// The rounds [`destroy_round`] deleted whose other rows (RuntimeOwnerGuid) stay until the delete queue's
    /// consumer reaches their record ([`delete_record`]): the port's guid → entity link the table no longer
    /// holds. The exe keeps such rows in their containers by guid.
    pub deleted: BTreeMap<u32, hecs::Entity>,
}

/// A SceneObject row (container `0x017C02D8`) as the spawn reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SceneObjectRow {
    /// `+0x14`: the template.
    pub template: u32,
    /// `+0x18`: the state word. A relaunched round is activated unless `& 0x3000` is `0x2000`.
    pub state: u16,
}

/// A RuntimeSceneObject row (container `0x00DF9C90`, `FUN_004350E0` on the record's `+0x20` handle) as the
/// flight code reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneRecord {
    /// `+0x00`–`+0x1C`: position, counter, rotation.
    pub frame: WeaponFrame,
    /// `+0x34`: the model instance (the host's handle for the exe's pointer), 0 for none.
    pub instance: u32,
}

/// A round's SceneObject (container `0x017C02D8`) and RuntimeSceneObject (`0x00DF9C90`) rows as the flight
/// code reads and writes them. Both containers have `[+0x08]` = 8 (bit 3 set) in the mid-mission capture, so
/// every lookup (`FUN_005857E0`, `FUN_006496B0`) is the guid's own row, with no template.
pub trait SceneHost {
    /// `FUN_00434F80`: the SceneObject's frame as it writes it: position, the word at `+0x0C`, rotation.
    /// With no SceneObject row the exe reads through a null row at `0x00434F95` (retail defect catalog 41):
    /// the host must refuse that with an error naming it.
    fn scene_frame(&self, guid: u32) -> Result<WeaponFrame, String>;
    /// `FUN_006658B0(guid)` with `edi` = `frame`: SetTransform, the engine's transform write with its change
    /// listener. It reads the frame's position and rotation, not its counter.
    fn set_transform(&mut self, guid: u32, frame: &WeaponFrame) -> Result<(), String>;
    /// A raw write of `guid`'s SceneObject row, no change listener: `+0x00`–`+0x08` the position,
    /// `+0x0C`–`+0x12` the rotation as the i16s [`scene_object_quat`](mercs2_core::hibernation::scene_object_quat)
    /// makes (`FUN_0052FCF0` `0x0052FD0F`–`0x0052FD6E`, `FUN_00530200` `0x005302C3`–`0x0053031C`). False when
    /// `guid` has no row: the exe then writes through the null row `FUN_005857E0` gives.
    fn write_scene_row(&mut self, guid: u32, pos: [f32; 3], quat: [i16; 4]) -> Result<bool, String>;
    /// `guid`'s RuntimeSceneObject row.
    fn scene_record(&self, guid: u32) -> Result<Option<SceneRecord>, String>;
    /// Write the frame of `guid`'s RuntimeSceneObject row (one [`scene_record`](Self::scene_record) found).
    fn set_scene_record(&mut self, guid: u32, frame: &WeaponFrame) -> Result<(), String>;
    /// `instance`'s `+0x30` word minus 1 (`0x0052FDC5`, `0x005302B1`).
    fn instance_countdown(&mut self, instance: u32) -> Result<(), String>;
    /// `guid`'s RuntimeFakeProjectile row (container `0x017BED98`): the record's handle `+0x10`–`+0x1C`,
    /// refreshed through `FUN_005857E0` when the container's generation `+0x48` moved (`0x0052FDE2`,
    /// `0x00530005`, `0x0052FE8E`, `0x005300F8`).
    fn fake_row(&self, guid: u32) -> Result<Option<FakeProjectileRow>, String>;
    /// `FUN_0064A600` on RuntimeFakeProjectile (`edi` = `0x017BEDB0`): `guid`'s row takes `row`'s `0x44` bytes,
    /// a new row when it has none (true; the container's count `+0x1C` and generation `+0x48` go up). The
    /// frame writes through the record's cached row are the same copy into a row that exists (false).
    fn set_fake_row(&mut self, guid: u32, row: &FakeProjectileRow) -> Result<bool, String>;
    /// `0x005E0580` on RuntimeFakeProjectile `0x017BED98`: `guid`'s row goes; a row it does not have stays
    /// absent. The id it reports is [`RoundHost::row_removed`]'s.
    fn remove_fake_row(&mut self, guid: u32) -> Result<(), String>;
}

/// A RuntimeFakeProjectile row (container `0x017BED98`, stride `0x44`: `[0x017BEDBC]`, set by its ctor at
/// `0x0063DF63`): a tracer round's. [`init_round`] inserts it (`0x0053232E`); the flight code reads and writes its
/// two frames through the record's handle `+0x10`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FakeProjectileRow {
    /// `+0x00`: the aim converge's distance from the Players aim point to the SceneObject. The check
    /// compares the record's `+0x64` with it (`0x00531095`).
    pub range: f32,
    /// `+0x04`–`+0x23`: the frame [`place_flight`] (`FUN_0052FDD0`, `0x0052FDFE`) writes and
    /// [`pose_fetch`](crate::projectile::pose_fetch) (`0x0052FEAA`) reads.
    pub placed: WeaponFrame,
    /// `+0x24`–`+0x43`: the frame [`record_write`] (`FUN_0052FFF0`, `0x00530021`) writes and
    /// [`record_poses`](crate::projectile::record_poses) (`0x00530114`) reads.
    pub recorded: WeaponFrame,
}

/// `guid`'s RuntimeFakeProjectile row for a record with flag 8. The exe reads through the row its handle
/// gives without a check; with none that is a read through null at `at` (retail defect catalog): an error.
pub(crate) fn tracer_row<H: SceneHost + ?Sized>(host: &H, guid: u32, at: &str) -> Result<FakeProjectileRow, String> {
    host.fake_row(guid)?.ok_or_else(|| {
        format!("round 0x{guid:08X}: {at}: flag 8 with no RuntimeFakeProjectile row, which retail reads through null")
    })
}

/// A Players record's aim points ([`RoundHost::player_aim`]): `+0x124`..`+0x12C`, then `+0x130`..`+0x138`.
pub type PlayerAim = ([f32; 3], [f32; 3]);

/// What the spawn reads and calls outside the crate. The row queries answer a guid's OWN row only. The
/// fallback to the template is the exe's, in [`resolve`] and its siblings. Every method answers `Err` when the
/// host does not hold the exe container it reads, naming that container; never a silent false or `None`.
pub trait RoundHost: SceneHost {
    /// Whether the PhysicalLink iterator (`FUN_006499F0` on container `0x00DF6D88`) yields a first row
    /// of `guid`'s own (`FUN_00648D80`, then the iterator's skip test `0x00649B29`–`0x00649B78`).
    fn physical_link_row(&self, guid: u32) -> Result<bool, String>;
    /// Whether `guid` has its own `_PropPhysics` row (container `0x017BC138`).
    fn prop_physics_row(&self, guid: u32) -> Result<bool, String>;
    /// `guid`'s own ModelName row (container `0x00DF6C08`): its word.
    fn model_name_row(&self, guid: u32) -> Result<Option<u32>, String>;
    /// `guid`'s own ProjectilePhysics row (`0x017BCB88`).
    fn projectile_physics_row(&self, guid: u32) -> Result<Option<ProjectilePhysics>, String>;
    /// `guid`'s own HibernationControl row (`0x017BD178`): its first u16, the Distance.
    fn hibernation_row(&self, guid: u32) -> Result<Option<u16>, String>;
    /// `guid`'s own FlightNoise row (`0x017BCBD8`).
    fn flight_noise_row(&self, guid: u32) -> Result<Option<FlightNoise>, String>;
    /// `guid`'s own ControllerVelocity row (`0x017BCB38`).
    fn controller_velocity_row(&self, guid: u32) -> Result<Option<ControllerVelocity>, String>;
    /// `guid`'s own DamageKey row (`0x017BDF38`): the `DamageKeyEnum` value hash.
    fn damage_key_row(&self, guid: u32) -> Result<Option<u32>, String>;
    /// `guid`'s own ModifierKey row 0 (container `0x00DF8690`, read by `0x00649440` with `ecx` = 0): the
    /// `ModifierKeyEnum` value hash, the struck object's surface key of a body hit (`0x00631FB0`, `0x00530B6B`).
    fn modifier_key_row(&self, guid: u32) -> Result<Option<u32>, String>;
    /// `guid`'s SceneObject.
    fn scene_object(&self, guid: u32) -> Result<Option<SceneObjectRow>, String>;
    /// The spawn worker `FUN_006746D0([0x01176108], template, xf, &key, 0, 0)` (`0x00531986`): the new
    /// entity's key, 0 when the spawn fails.
    fn spawn(&mut self, template: u32, xf: &WeaponFrame) -> Result<u32, String>;
    /// `0x00531B30`–`0x00531B5B` on a relaunched round: the SceneObject's transform (`FUN_00520ED0`
    /// (VM) → `FUN_004FD6E0`), then, when its RuntimeSceneObject (`0x00DF9C90`) resolves, that record's
    /// frame (`FUN_00824790`).
    fn place(&mut self, guid: u32, xf: &WeaponFrame) -> Result<(), String>;
    /// `FUN_004F8DA0(guid, 0, 1, 1)` (`0x00531B7E`).
    fn activate(&mut self, guid: u32) -> Result<(), String>;
    /// RuntimeSoundEffect (`0x017BF068`) of `guid`, when it has one: `+0x16 = 1` (`0x00531B9C`).
    fn mark_sound(&mut self, guid: u32) -> Result<(), String>;

    /// `0x00531CEE`: `guid`'s SceneObject `+0x1A |= 2`. The exe writes through the record's cached handle
    /// without a check; the spawn only reaches [`init_round`] for a round with a SceneObject.
    fn mark_scene(&mut self, guid: u32) -> Result<(), String>;
    /// `FUN_0052F390` (`jmp [0x0245F504]`, the capture's slot `0x02466DB0`): `guid`'s model test, its byte
    /// and its out byte. The body reads `guid`'s ModelName row (`FUN_006496B0` on `0x00DF6C08`, with a VM
    /// fragment `0x01A54030` in the row address), the MESH resource behind it (`FUN_004352B0`, type
    /// `0x5B724250`) and that resource's `+0x14` word: none, false; a word other than 2 and 4, true with the
    /// out byte 1; 2 or 4 go on through `0x0084AC20` / `0x00471FB0`, not read.
    fn model_test(&mut self, guid: u32) -> Result<(bool, bool), String>;
    /// `FUN_00432740(guid)` then its object's vtable `+0x4C` (`0x00531FA6`–`0x00531FBB`): the body velocity of
    /// `guid`, `None` when `FUN_00432740` gives no object.
    fn body_velocity(&mut self, guid: u32) -> Result<Option<[f32; 3]>, String>;
    /// `FUN_00432740(guid)` then its object's vtable `+0x90(&v)` (`0x00531FEF`–`0x00532006`): set the body's
    /// velocity. False when `FUN_00432740` gives no object (the exe dereferences it unchecked).
    fn set_body_velocity(&mut self, guid: u32, v: [f32; 3]) -> Result<bool, String>;
    /// `player`'s own Players row (`FUN_006496B0` on `0x00DF9B90`, whose `[+0x08]` is `0xB` in both captures:
    /// bit 3 set, so no template), else the default row `0x00DF9C0C`, holds a record pointer: its
    /// `+0x124`..`+0x12C` and `+0x130`..`+0x138` (`0x0053207D`–`0x005320FC`). `None` when that pointer is 0
    /// (`[0x00DF9C0C]` is 0 in both captures, so a key with no row is `None`).
    fn player_aim(&self, player: u32) -> Result<Option<PlayerAim>, String>;
    /// `FUN_00432740(guid)`'s object `+0x414` (`0x0053268E`–`0x005326A1`), `None` for no object.
    fn owner_stance(&mut self, guid: u32) -> Result<Option<u32>, String>;
    /// `0x005326E2`–`0x00532724`: a random vector, `FUN_006C2000` when `[0x01176154]` is set (both captures),
    /// else `FUN_0040DD70(0x00DFCBAC)`.
    fn random_vector(&mut self) -> Result<[f32; 3], String>;
    /// Changes the state the random vectors are drawn from with `state`. The exe's is the game's one word `0x00DFCBAC`, which
    /// the fire path draws its cones from too: its holder lends it for the length of a spawn or of the flight pass.
    fn lend_random(&mut self, _state: &mut mercs2_core::random::Lcg) {}
    /// `0x00532787`–`0x005327A8`: a row new to a container: `FUN_00665590(guid, id)` when `[0x00CFB58A]` is
    /// set (both captures). A negative id returns at once (`0x006655A1`).
    fn row_added(&mut self, guid: u32, id: i16) -> Result<(), String>;
    /// `weapon`'s own RuntimeWeapon row (`0x017BEC08`; its `[+0x08]` bit 3 is set in both captures, so the
    /// own-row index `FUN_0064A090`, no template): `+0x18` and `+0x1C`.
    fn weapon_row(&self, weapon: u32) -> Result<Option<(u32, u32)>, String>;
    /// `guid`'s own Association row (`0x00DF7F88`): its word. The template fallback of `FUN_006496B0` on
    /// that container (`[+0x08]` = 0 in both captures) is [`init_round`]'s.
    fn association_row(&self, guid: u32) -> Result<Option<u32>, String>;

    /// `0x0247A164`–`0x0247A1B8` in the pool return: `FUN_00649C60(key)` (`key`'s RuntimeSceneObject `0x00DF9C90`
    /// row's `+0x34`, 0 for no row), then `0x00649DE0` (`jmp [0x0245DF30]`, `0x004C2900` in the mid-mission
    /// capture) with that instance in `eax` and the key in `edi`: the instance the idle round keeps.
    fn instance_acquire(&mut self, key: u32) -> Result<u32, String>;
    /// `0x0053172A`–`0x00531737` in the pool tick: the instance's vtable `+0x30`, then its `+0x10 |= 1`.
    fn instance_park(&mut self, instance: u32) -> Result<(), String>;
    /// `0x0053174E`–`0x0053176D` in the pool tick: the instance's `+0x10 &= !1`, then `FUN_00649CB0(instance)` (VM,
    /// `jmp [0x0245DE44]`) with the key in `edi`.
    fn instance_drop(&mut self, key: u32, instance: u32) -> Result<(), String>;
    /// `0x005317B7`–`0x005317DC` in the pool tick: the instance onto the free list `[[0x00E7ADFC]+0x104]`
    /// (`+0x410 + [+0x40C] × 4`, linked through the instance's `+0x1BC`).
    fn instance_free(&mut self, instance: u32) -> Result<(), String>;
    /// `FUN_004F30D0` with the record `{guid, 0}`: the deferred delete queue `0x016E9778` (nothing is queued while
    /// `[0x01711778]` is set, 0 in both captures; the 0x4000th record and later are dropped). The pool tick's
    /// eviction pushes it directly (`0x00531837`); the destroy through `FUN_004F2A00(guid, 0)` (`jmp [0x0245F3D4]`,
    /// `0x00475460` in both captures), which builds the same record. The queue is the engine's (36 producers),
    /// [`RoundHost::delete_queue`]: this is its [`DeleteQueue::push`]. Its consumer `FUN_004F2BB0` (called once a
    /// frame at `0x004C9B7D`) is [`consume`].
    fn queue_delete(&mut self, guid: u32);
    /// The deferred delete queue `0x016E9778` [`RoundHost::queue_delete`] writes and [`consume`] drains.
    fn delete_queue(&mut self) -> &mut DeleteQueue;
    /// `guid`'s RuntimeProjectile row came (`Some`: its `+0x9C` bit `0x80`, a round of the pool) or went (`None`), for a host
    /// whose other containers' listeners read it (`0x00669462`). One that has none need not answer.
    fn round_row(&mut self, _guid: u32, _pooled: Option<bool>) -> Result<(), String> {
        Ok(())
    }
    /// `FUN_004F6AB0(guid)` in the destroy: the round leaves the world. With no SceneObject row (`0x017C02D8`)
    /// it returns at once (`0x004F6AD3`), sweeping nothing: no ids. Among what it does otherwise, its sweep
    /// (`0x004F6B92`–`0x004F6BF2`) removes `guid`'s row from each runtime container whose id in
    /// `[0x01176060]`.. + `[0x01176064]` (215..235 in both captures) has its bit set in `guid`'s `0x00DF6D08` row,
    /// through the table `0x00EDBAC8` (vtable `+0x1C`, `0x00645C80` = `0x005E0580`). Returns those ids; 217 is
    /// RuntimeOwnerGuid, whose row is this crate's. With no `0x00DF6D08` row the exe reads through a null row
    /// pointer (`0x004F6BC6`, retail defect catalog 37): the host must refuse that with an error naming it.
    fn deactivate(&mut self, world: &mut World, guid: u32) -> Result<Vec<i16>, String>;
    /// `FUN_006656D0(guid, id)` (`0x005E05BE`) when `[0x00CFB58A]` is set (both captures): a container's remove
    /// `0x005E0580` clears the id's bit in `guid`'s `0x00DF6D08` row whether or not a row went. A negative id
    /// returns at once (`0x006656E0`).
    fn row_removed(&mut self, guid: u32, id: i16) -> Result<(), String>;
    /// RuntimeSoundEffect (`0x017BF068`) of `guid`, when it has one: `+0x16 = 0` (`0x004724C9`).
    fn unmark_sound(&mut self, guid: u32) -> Result<(), String>;
    /// `FUN_004F2980` (`jmp [0x0245DC54]`, `0x00471D40` in both captures), `eax` = the guid, the record's bytes
    /// `+4`, `+6`, `+5` as its three words (cdecl): whether [`delete_record`] goes on.
    fn delete_check(&mut self, guid: u32, b4: u8, b6: u8, b5: u8) -> Result<bool, String>;
    /// Whether `guid` has an id bitset row: `FUN_006496B0` on `0x00DF6D08` gives an index and its row pointer
    /// is not null (`0x004F2AD3`–`0x004F2B14`).
    fn id_row(&self, guid: u32) -> Result<bool, String>;
    /// Each function of the delete listener table `0x00DCEB80` (count `[0x00DCEBC4]`: 4 in both captures,
    /// `0x006B7720`, `0x006C4EB0`, `0x00540460`, `0x00501ED0`), in order, with `guid` (cdecl).
    fn delete_listeners(&mut self, guid: u32) -> Result<(), String>;
    /// The byte `[0x01175D29]`, set around [`delete_record`]'s `FUN_004F6AB0` ([`RoundHost::deactivate`]). Its
    /// one reader, `0x0066AF34`, queues no delete (`FUN_004F2A00(guid, 0)`) for a row removal while it is set.
    fn set_deleting(&mut self, on: bool);
    /// `FUN_006748C0`, thiscall on `[0x01176108]` (`0x00D8A41C` in both captures), five words: the guid and the
    /// record's bytes `+7`, `+4`, `+6`, `+5` (`ret 0x14`). Among what it does, its second sweep
    /// (`0x0067588F`–`0x006758EE`) removes `guid`'s row from each runtime container whose id, from `[0x01176060]` + 21
    /// for `[0x01176068]` ids (236..250 in the mid-mission capture), has its bit set in `guid`'s `0x00DF6D08` row, through
    /// the table `0x00EDBAC8` (vtable `+0x1C`), each remove clearing its bit as [`RoundHost::row_removed`] does.
    /// Returns those ids; 236 is RuntimeProjectile (`0x017BED48`), whose row is this crate's. That the record's
    /// `+7 & 0xF == 0` path (`0x006748E5`) reaches the sweep is read from the bytes, not run. `world` is the ECS
    /// world the destroyed key's records live in (the destroy's link walks erase a holder's carry edges there).
    fn delete_notify(&mut self, world: &mut World, guid: u32, b7: u8, b4: u8, b6: u8, b5: u8) -> Result<Vec<i16>, String>;
    /// `FUN_004F2C70` (`jmp [0x0245F61C]`, `0x006B1C90` in both captures) with `esi` = the record: it appends the
    /// record to the queue `0x017117E0` (count `0x01711798`, tags `0x017317E0`), under the same tag scheme as
    /// `0x016E9778`.
    fn queue_freed(&mut self, record: &DeleteRecord) -> Result<(), String>;
}

/// `FUN_004F2BB0` (`jmp [0x0245A060]`, `0x0248ACC0` in both captures), once a frame at `0x004C9B7D`: while the drain
/// gives [`DELETE_CONSUMER`] a record ([`DeleteQueue::drain`] on [`RoundHost::delete_queue`]), [`delete_record`]
/// with it (its answer is not read). A record queued meanwhile, by [`delete_record`]'s callees, is taken in the same
/// call. Then the exe drains a second queue (`FUN_004F2D10`: guids only, counts `0x01739808`, CS `0x01751850`) into
/// `{guid, 0}` records for [`delete_record`]; that queue's producers are unread and none is ported, so it is empty
/// in the port (empty in both captures as well); it is listed in the support inventory.
pub fn consume<H: RoundHost>(world: &mut World, table: &mut ProjectileTable, spawn: &mut RoundSpawn, host: &mut H) -> Result<(), String> {
    drain_each(host, H::delete_queue, |host, record| delete_record(world, table, spawn, host, &record).map(|_| ()))
}

/// [`consume`]'s loop: `action` with each record the drain gives, until it gives none (`0x0248ACC8`–`0x0248AD0F`).
fn drain_each<T: ?Sized>(
    ctx: &mut T,
    queue: fn(&mut T) -> &mut DeleteQueue,
    mut action: impl FnMut(&mut T, DeleteRecord) -> Result<(), String>,
) -> Result<(), String> {
    while let Some(record) = queue(ctx).drain(DELETE_CONSUMER) {
        action(ctx, record)?;
    }
    Ok(())
}

/// `FUN_004F2A90` (`eax` = the record): what the delete queue's consumer `FUN_004F2BB0` does with each record it
/// drains. Returns its byte.
/// 1. [`RoundHost::delete_check`] false: false.
/// 2. No id bitset row ([`RoundHost::id_row`]): false.
/// 3. `+7 & 0xF == 0` (`0x004F2B16`): [`RoundHost::delete_listeners`].
/// 4. `+7 & 0x80 == 0` (`0x004F2B58`): [`RoundHost::set_deleting`] around [`RoundHost::deactivate`]
///    (`FUN_004F6AB0`); when its sweep reports id 217 the round's RuntimeOwnerGuid row goes, as in
///    [`destroy_round`].
/// 5. [`RoundHost::delete_notify`]; when its second sweep reports id 236 the round's RuntimeProjectile row goes
///    and with it its [`ProjectileTable`] entry (a pooled round the pool tick evicted still has both).
/// 6. `+7 & 0xF == 0` (`0x004F2B99`): [`RoundHost::queue_freed`].
/// 7. true.
///
/// The round is the one [`destroy_round`] deleted ([`RoundSpawn::deleted`]) or one still in `table` (the pool
/// tick's eviction). A round's entity holding no component once a row goes is despawned then (the exe has rows
/// only, no entity). A guid the crate holds no round for changes nothing in `world`.
pub fn delete_record(
    world: &mut World,
    table: &mut ProjectileTable,
    spawn: &mut RoundSpawn,
    host: &mut impl RoundHost,
    record: &DeleteRecord,
) -> Result<bool, String> {
    let guid = record.guid;
    let [b4, b5, b6, b7] = record.bytes;
    if !host.delete_check(guid, b4, b6, b5)? || !host.id_row(guid)? {
        return Ok(false);
    }
    if b7 & 0xF == 0 {
        host.delete_listeners(guid)?;
    }
    if b7 & 0x80 == 0 {
        host.set_deleting(true);
        let ids = host.deactivate(world, guid);
        host.set_deleting(false);
        if ids?.contains(&RUNTIME_OWNER_GUID_ID) {
            if let Some(e) = round_entity(table, spawn, guid) {
                remove_round_row::<RuntimeOwnerGuid>(world, spawn, guid, e)?;
            }
        }
    }
    if host.delete_notify(world, guid, b7, b4, b6, b5)?.contains(&RUNTIME_PROJECTILE_ID) {
        if let Some(e) = round_entity(table, spawn, guid) {
            if table.entity(guid) == Some(e) {
                table.remove(guid);
            }
            remove_round_row::<RuntimeProjectile>(world, spawn, guid, e)?;
        }
    }
    if b7 & 0xF == 0 {
        host.queue_freed(record)?;
    }
    Ok(true)
}

/// The round [`delete_record`] acts on: the one [`destroy_round`] deleted, else the one in `table`.
fn round_entity(table: &ProjectileTable, spawn: &RoundSpawn, guid: u32) -> Option<hecs::Entity> {
    spawn.deleted.get(&guid).copied().or_else(|| table.entity(guid))
}

/// A sweep's remove of `guid`'s row `T` (`0x005E0580`: a row it does not have stays absent) on its round's entity
/// `e`. An entity left with no component is despawned and its deleted link goes.
fn remove_round_row<T: hecs::Component>(world: &mut World, spawn: &mut RoundSpawn, guid: u32, e: hecs::Entity) -> Result<(), String> {
    let gone = || format!("round 0x{guid:08X}: its entity {e:?} is gone");
    match world.remove_one::<T>(e) {
        Ok(_) | Err(hecs::ComponentError::MissingComponent(_)) => {}
        Err(hecs::ComponentError::NoSuchEntity) => return Err(gone()),
    }
    if world.entity(e).map_err(|_| gone())?.component_types().next().is_none() {
        world.despawn(e).map_err(|_| gone())?;
        spawn.deleted.remove(&guid);
    }
    Ok(())
}

/// `FUN_006654B0`: `guid`'s SceneObject template, 0 for a guid that is not above 0 as a signed word (every
/// template key) or has no SceneObject.
fn scene_template<H: RoundHost + ?Sized>(host: &H, guid: u32) -> Result<u32, String> {
    if (guid as i32) <= 0 {
        return Ok(0);
    }
    Ok(host.scene_object(guid)?.map_or(0, |s| s.template))
}

/// `FUN_005857E0` on a container whose `[+0x08]` bit 3 is clear: the slow path `FUN_00649C00`. Own row,
/// else, when [`scene_template`] gives a template, the template's own row (`0x0064A5C0` →
/// `0x00533C20`, a plain probe: one hop). ProjectilePhysics, DamageKey, HibernationControl,
/// FlightNoise, `_PropPhysics` and ControllerVelocity all have the bit clear in both captures.
pub fn resolve<T, H: RoundHost + ?Sized>(host: &H, guid: u32, row: impl Fn(u32) -> Result<Option<T>, String>) -> Result<Option<T>, String> {
    if let Some(r) = row(guid)? {
        return Ok(Some(r));
    }
    match scene_template(host, guid)? {
        0 => Ok(None),
        t => row(t),
    }
}

/// `FUN_006496B0` on a container whose `[+0x08]` bit 3 is clear: own row, else for a guid not below 0 the
/// same lookup on its [`scene_template`] (recursive; a template key is below 0, so it stops there).
fn template_row<T, H: RoundHost + ?Sized>(host: &H, guid: u32, row: impl Fn(u32) -> Result<Option<T>, String>) -> Result<Option<T>, String> {
    let mut g = guid;
    loop {
        if let Some(r) = row(g)? {
            return Ok(Some(r));
        }
        if (g as i32) < 0 {
            return Ok(None);
        }
        match scene_template(host, g)? {
            0 => return Ok(None),
            t => g = t,
        }
    }
}

/// [`template_row`] on the ModelName container (`[+0x08]` = 0 in both captures). The spawn then reads
/// the row's word, or `[0x00DF6C84]` = 0 for no row (`0x005318F0`).
fn model_name(host: &(impl RoundHost + ?Sized), guid: u32) -> Result<u32, String> {
    Ok(template_row(host, guid, |g| host.model_name_row(g))?.unwrap_or(0))
}

/// `FUN_006499F0(it, 0x00DF6D88, 1, 1)` (`0x0053185B`–`0x00531876`): the PhysicalLink iterator, falling
/// back once to the template for a guid above 0 (`0x00649AE8`–`0x00649B20`).
fn physical_link(host: &(impl RoundHost + ?Sized), guid: u32) -> Result<bool, String> {
    if host.physical_link_row(guid)? {
        return Ok(true);
    }
    if (guid as i32) <= 0 {
        return Ok(false);
    }
    match host.scene_object(guid)?.map_or(0, |s| s.template) {
        0 => Ok(false),
        t => host.physical_link_row(t),
    }
}

/// `FUN_00824790`: copy a frame. The position goes through the x87 stack (`fld`/`fstp`), which quiets a
/// signalling NaN keeping its payload (the x87 load's defined behaviour with the invalid exception masked;
/// gated by G25's pose 5, both signs, through `FUN_0052FCF0`'s and `FUN_005300E0`'s copies run from the
/// bytes); the rotation is copied by `movq`; the counter becomes `max(dst, src) + 1`.
pub fn copy_frame(dst: &mut WeaponFrame, src: &WeaponFrame) {
    let stamp = dst.stamp.max(src.stamp).wrapping_add(1);
    dst.pos = src.pos.map(x87);
    dst.quat = src.quat;
    dst.stamp = stamp;
}

/// `FUN_004FD6E0` (`ecx` = the row, `eax` = the frame): the frame a SceneObject row takes. The position goes through
/// [`x87`] per component (`0x4FD72C`–`0x4FD739`), the rotation is [`scene_object_quat`](mercs2_core::hibernation::scene_object_quat)
/// (`0x4FD6E0`–`0x4FD728`: × 32000, `cvttss2si`, the low 16 bits of each).
#[doc(hidden)]
pub fn scene_row_frame(pos: [f32; 3], quat: [f32; 4]) -> ([f32; 3], [i16; 4]) {
    (pos.map(x87), mercs2_core::hibernation::scene_object_quat(quat))
}

/// A single through `fld dword` / `fstp dword`: a signalling NaN comes out quiet.
pub fn x87(v: f32) -> f32 {
    let b = v.to_bits();
    if b & 0x7F80_0000 == 0x7F80_0000 && b & 0x007F_FFFF != 0 {
        f32::from_bits(b | 0x0040_0000)
    } else {
        v
    }
}

/// `FUN_0052FDD0(record, b)` with `eax` = `a` (the render-transform write's `0x2000` branch, and
/// [`init_round`]'s aim converge and pre-advance): place a round in flight.
/// 1. With a tracer (flag 8, `0x0052FDE2`): its RuntimeFakeProjectile row's frame at `+0x04` takes `a`
///    ([`copy_frame`], `0x0052FDFE`–`0x0052FE35`), and [`scene_place`] (`FUN_0052FCF0`) takes `b`.
/// 2. Without: [`scene_place`] with `a`.
/// 3. When the round has a RuntimeSceneObject row (`0x0052FE4B`), [`follow_links`] (`FUN_00530200`).
pub fn place_flight<H: SceneHost + ?Sized>(host: &mut H, guid: u32, flags: u32, linked: &[u32; 4], a: &WeaponFrame, b: &WeaponFrame) -> Result<(), String> {
    if flags & PF_TRACER != 0 {
        let mut row = tracer_row(&*host, guid, "FUN_0052FDD0 0x0052FE00")?;
        copy_frame(&mut row.placed, a);
        host.set_fake_row(guid, &row)?;
        scene_place(host, guid, b)?;
    } else {
        scene_place(host, guid, a)?;
    }
    if host.scene_record(guid)?.is_some() {
        follow_links(host, guid, flags, linked)?;
    }
    Ok(())
}

/// `FUN_0052FFF0(record, b)` with `eax` = `a` and `esi` = the record: the record's pose write.
/// - With a tracer (flag 8, `0x00530005`): the RuntimeFakeProjectile row's frame at `+0x24` takes `a`
///   (`0x00530021`–`0x00530058`) and the record's pose (`+0x40`) takes `b`.
/// - Without (`0x00530097`): the record's pose takes `a`.
///
/// Each the way [`copy_frame`] copies. Its callers: the aim converge in [`init_round`] (`0x00532354`) and the
/// step `FUN_005310C0` (`0x005312C4`).
pub(crate) fn record_write<H: SceneHost + ?Sized>(
    host: &mut H,
    guid: u32,
    flags: u32,
    pose: &mut WeaponFrame,
    a: &WeaponFrame,
    b: &WeaponFrame,
) -> Result<(), String> {
    if flags & PF_TRACER == 0 {
        copy_frame(pose, a);
        return Ok(());
    }
    let mut row = tracer_row(&*host, guid, "FUN_0052FFF0 0x00530023")?;
    copy_frame(&mut row.recorded, a);
    host.set_fake_row(guid, &row)?;
    copy_frame(pose, b);
    Ok(())
}

/// `FUN_0052FCF0` (`ecx` = the record, `eax` = the pose): the round's SceneObject row takes the pose's
/// position (x87) and rotation ([`scene_object_quat`](mercs2_core::hibernation::scene_object_quat):
/// × 32000, `cvttss2si`, the low 16 bits); with no row the exe writes through null at `0x0052FD27`
/// (retail defect catalog 43), an error here. Then, when the round has a RuntimeSceneObject row, its frame
/// takes the pose ([`copy_frame`]: counter `max(row, pose) + 1`) and the row's instance counts down; an
/// instance of 0 is written through at `0x0052FDC5` (catalog 43), an error after the frame is written.
fn scene_place<H: SceneHost + ?Sized>(host: &mut H, guid: u32, pose: &WeaponFrame) -> Result<(), String> {
    let (row_pos, row_quat) = scene_row_frame(pose.pos, pose.quat);
    if !host.write_scene_row(guid, row_pos, row_quat)? {
        return Err(format!("round 0x{guid:08X}: FUN_0052FCF0 0x0052FD27: no SceneObject row, which retail writes through"));
    }
    let Some(r) = host.scene_record(guid)? else { return Ok(()) };
    let mut frame = r.frame;
    copy_frame(&mut frame, pose);
    host.set_scene_record(guid, &frame)?;
    if r.instance == 0 {
        return Err(format!("round 0x{guid:08X}: FUN_0052FCF0 0x0052FDC5: its RuntimeSceneObject row has no instance, which retail writes through"));
    }
    host.instance_countdown(r.instance)
}

/// `FUN_00530200` (`eax` = the record, `esi` = the round's RuntimeSceneObject row): with flag `0x40`, each of
/// `+0x8C`–`+0x98` up to the first 0 follows the round's RuntimeSceneObject frame, read again for each. A
/// guid with a RuntimeSceneObject row takes it ([`copy_frame`]) and its instance counts down when it has
/// one (`0x005302AD`); else its SceneObject row takes the position (x87) and rotation (the i16s). A guid with
/// neither row is written through null at `0x005302D8` (retail defect catalog 43): an error.
fn follow_links<H: SceneHost + ?Sized>(host: &mut H, guid: u32, flags: u32, linked: &[u32; 4]) -> Result<(), String> {
    if flags & 0x40 == 0 {
        return Ok(());
    }
    for &g in linked.iter().take_while(|&&g| g != 0) {
        let src = host
            .scene_record(guid)?
            .ok_or_else(|| format!("round 0x{guid:08X}: FUN_00530200: its RuntimeSceneObject row went while its links followed it"))?
            .frame;
        match host.scene_record(g)? {
            Some(r) => {
                let mut frame = r.frame;
                copy_frame(&mut frame, &src);
                host.set_scene_record(g, &frame)?;
                if r.instance != 0 {
                    host.instance_countdown(r.instance)?;
                }
            }
            None => {
                let (row_pos, row_quat) = scene_row_frame(src.pos, src.quat);
                if !host.write_scene_row(g, row_pos, row_quat)? {
                    return Err(format!(
                        "round 0x{guid:08X}: FUN_00530200 0x005302D8: linked 0x{g:08X} has neither a RuntimeSceneObject nor a SceneObject row, which retail writes through"
                    ));
                }
            }
        }
    }
    Ok(())
}

/// `FUN_00531BE0(key, params)`: register a newly spawned round in the RuntimeProjectile container.
/// With no ProjectilePhysics or no HibernationControl (each [`resolve`]d) nothing is registered.
/// Otherwise the record is `FUN_0052FB80`'s and the round's components are read:
/// - `FUN_0052FB80` zeroes the record and reads the SceneObject's frame (`FUN_00434F10`: its counter is
///   the read word, or 1 for 0, plus 1). The flags become `(flags & 0xFFFFC140) | 0x140`.
/// - The record is built on the stack, so the bits that AND keeps are the stack's bytes. In the exe,
///   bits 14–31 of `+0x9C` carry them for the round's life (catalogued). The port holds 0 there. Nothing
///   writes `+0x7C` before [`init_round`] or `+0x8C`–`+0x98` without flag `0x40` either: stack bytes in
///   the exe, 0 in the port.
/// - `0x2000` is the spawn flags' `0x2`; `+0x80` is GravityScale; `+0x88` is the Distance as a float;
///   `0x400` is set.
/// - `0x20` is set when the round has a FlightNoise; `0x80` is the spawn flags' `0x40`.
/// - Then the insert `FUN_00532DE0` (`0x00531CAA`, `esi` = RuntimeProjectile `0x017BED48`): `FUN_0064A600`, and
///   when the container's row count `+0x1C` moved (`0x00532DFA`, a row new to the round) the container's
///   generation `+0x48` goes up by 1 (not held: the port's rows are hecs components) and, through the slot
///   `[0x0244FE40]` (`0x0055153E` in both captures: `cmp byte [0x00CFB58A], 0`, back to `0x00532E07`), the row
///   is reported with the container's own id `[+0x04]` = [`RUNTIME_PROJECTILE_ID`] ([`RoundHost::row_added`]).
fn register(world: &mut World, state: &mut FlightState, host: &mut (impl RoundHost + ?Sized), key: u32, params: &RoundParams) -> Result<(), String> {
    let pp = resolve(&*host, key, |g| host.projectile_physics_row(g))?;
    let hc = resolve(&*host, key, |g| host.hibernation_row(g))?;
    let (Some(pp), Some(hc)) = (pp, hc) else { return Ok(()) };
    let mut pose = host.scene_frame(key)?;
    pose.stamp = pose.stamp.max(1).wrapping_add(1);
    let mut flags = 0x140;
    flags = (flags & !0x2000) | ((params.flags << 12) & 0x2000);
    flags |= 0x400;
    let noise = resolve(&*host, key, |g| host.flight_noise_row(g))?.is_some();
    flags = (flags & 0xFFFF_FF5F) | (u32::from(noise) << 5) | ((params.flags & 0x40) << 1);
    let rec = RuntimeProjectile {
        pose,
        ray: 0,
        travelled: 0.0,
        dt_acc: 0.0,
        pull_back: 0.0,
        penetrated: 0,
        weapon: 0,
        ignore: 0,
        association: 0,
        gravity_scale: pp.gravity_scale,
        speed: 0.0,
        hibernation: f32::from(hc),
        linked: [0; 4],
        flags,
    };
    match state.table.entity(key) {
        Some(e) => {
            *world.get::<&mut RuntimeProjectile>(e).map_err(|_| format!("round 0x{key:08X}: its entity {e:?} has no RuntimeProjectile"))? = rec;
        }
        None => {
            let e = world.spawn((rec,));
            state.table.insert(key, e);
            host.row_added(key, RUNTIME_PROJECTILE_ID)?;
        }
    }
    host.round_row(key, Some(flags & 0x80 != 0))
}


/// `FUN_00434F10`: the SceneObject's frame (`FUN_00434F80`), its counter the read word, or 1 for 0, plus 1.
fn scene_pose(host: &(impl RoundHost + ?Sized), guid: u32) -> Result<WeaponFrame, String> {
    let mut f = host.scene_frame(guid)?;
    f.stamp = f.stamp.max(1).wrapping_add(1);
    Ok(f)
}

/// `FUN_00401630`: `len = sqrt((x² + y²) + z²)` (`fsqrt`, stored single); `(0, 0, 0)` when the root is 0
/// (`fucomip`, so a NaN divides), else each component × `1 / len`.
pub(crate) fn normalise(v: [f32; 3]) -> [f32; 3] {
    let len = ((v[0] * v[0] + v[1] * v[1]) + v[2] * v[2]).sqrt();
    if len == 0.0 {
        return [0.0; 3];
    }
    let inv = ONE / len;
    [v[0] * inv, v[1] * inv, v[2] * inv]
}

/// Insert `row` on the round's entity, as `FUN_0064A600` inserts into its container: a row the round did
/// not have is new, and a new row is reported ([`RoundHost::row_added`]). The container's `+0x30`
/// counter the exe raises with it (`0x00532787`, `0x005327D2`) is not held.
fn insert_row<T: hecs::Component>(world: &mut World, host: &mut (impl RoundHost + ?Sized), e: hecs::Entity, key: u32, id: i16, row: T) -> Result<(), String> {
    let new = world.get::<&T>(e).is_err();
    world.insert_one(e, row).map_err(|_| format!("round 0x{key:08X}: its entity {e:?} is gone"))?;
    if new {
        host.row_added(key, id)?;
    }
    Ok(())
}

/// `FUN_00531CC0(key, rec, params)`: finish a spawned round's record. In order:
/// 1. The SceneObject is marked ([`RoundHost::mark_scene`]). `+0x78` = the shooter, `+0x74` = the weapon,
///    `+0x7C` = 0, `+0x68` = 0.
/// 2. The flags: bit 0 = the spawn parity ([`RoundSpawn::parity`]), `0x1000` = a Players key, `0x800` =
///    spawn flag `0x4`, `0x40` = spawn flag `0x8`. With `0x40`, `+0x8C`–`+0x98` = the first four keys
///    attached under the round (`FUN_004FD600` on `0x00DF9110`, its body `0x0248F960`), the rest 0.
/// 3. A round outside the counted spawns (spawn flag `0x2` clear) gets `0x800`, and `0x400` is set when its
///    RuntimeSceneObject row ([`SceneHost::scene_record`]; the exe's `FUN_004350E0` on the record's `+0x20`
///    handle, `0x00531DBD`–`0x00531DDE`) exists with a non-zero instance (`+0x34`). A counted round with spawn flag `0x80` and no `0x10` takes
///    `0x800` from [`RoundHost::model_test`] and drops `0x400` when its out byte is set too.
/// 4. A physical projectile (spawn flag `0x10`) gets `0x810`; its body's velocity is the zero vector, plus
///    the SceneObject frame's [`forward`] × Velocity × (HumanBoost for a Players key, else 1) with a
///    ControllerVelocity, plus the shooter's body velocity. Any other round: `+0x84` = the spawn speed
///    when above 0, else Velocity (× HumanBoost for a Players key) with a ControllerVelocity, else kept.
/// 5. The aim converge, for a hero round whose owner is its shooter, with spawn flag `0x1`: the Players
///    record's `+0x124` point `a` and `+0x130` point `b`; `dist` = the SceneObject from `a`; the target
///    `t` = the SceneObject + its forward × `dist`; `n` = [`normalise`]`(t − b)`; the frame looking along `n`
///    from `t − n × dist`, counter 1, goes to [`place_flight`] with the SceneObject's pose, then to
///    [`record_write`] (`FUN_0052FFF0`) with it. With `0x800` the round first gets a tracer: `FUN_00532DE0`
///    into RuntimeFakeProjectile `0x017BED98` ([`SceneHost::set_fake_row`]), keyed by the round, the row
///    `dist` and the look-at matrix's elements 1..15 ([`FakeProjectileRow`]); a new row is reported with
///    that container's id [`RUNTIME_FAKE_PROJECTILE_ID`], −1, which `FUN_00665590` drops, so it sets no id
///    bit; then flag 8 (`0x00532333`). So a tracer round's row frames take the aimed frame and its
///    SceneObject and record pose keep the SceneObject's pose.
/// 6. The pre-advance, for an overshoot above 0 without `0x20` or spawn flag `0x10`: `d` = speed ×
///    overshoot = `+0x6C`; two poses from the SceneObject ([`pose_fetch`](crate::projectile::pose_fetch),
///    `FUN_0052FE70`), each moved `d` along its forward; both in the world box: they go to
///    [`place_flight`], else flag 2.
/// 7. With `0x20`: the RuntimeFlightNoise row (amplitude = the FlightNoise angles in radians, × the
///    CrouchModifier for a hero round whose owner's `+0x414` is 1 and a CrouchModifier not equal to 0; with
///    SelfCorrecting 0 the offset is a random vector × 0.5 × amplitude, else 0; rate = Damping).
/// 8. The RuntimeOwnerGuid row = the shooter. `+0x7C` = the Association ([`template_row`]) of the weapon's
///    RuntimeWeapon `+0x18`, or `0xFFFFFFFF` when its `+0x1C` is set.
/// 9. The below-water kill: `water(pos, 0)` (`FUN_00480440`) true with a level above the record's
///    position: flag 2 (`comiss; jbe`, so equal or a NaN does not kill). The parity flips.
pub fn init_round(
    world: &mut World,
    state: &mut FlightState,
    host: &mut (impl RoundHost + ?Sized),
    links: &std::cell::RefCell<RuntimePhysicalLinks>,
    water: &mut impl FnMut([f32; 3], u8) -> (bool, Option<f32>),
    key: u32,
    params: &RoundParams,
) -> Result<(), String> {
    let e = state.table.entity(key).ok_or_else(|| format!("round 0x{key:08X}: FUN_00531CC0 on a round with no record"))?;
    let mut record = *world.get::<&RuntimeProjectile>(e).map_err(|_| format!("round 0x{key:08X}: its entity {e:?} has no RuntimeProjectile"))?;
    let rec = &mut record;
    host.mark_scene(key)?;
    rec.ignore = params.shooter;
    rec.weapon = params.weapon;
    rec.association = 0;
    rec.dt_acc = 0.0;
    let mut f = (rec.flags & 0xFFFF_EFFE) | u32::from(state.spawn.parity & 1) | (u32::from(params.player != 0) << 12);
    f = (f & !0x800) | ((params.flags << 9) & 0x800);
    f = (f & !0x40) | ((params.flags << 3) & 0x40);
    if f & 0x40 != 0 {
        let under = links.borrow().attached_under(key);
        for (i, slot) in rec.linked.iter_mut().enumerate() {
            *slot = under.get(i).copied().unwrap_or(0);
        }
    }
    if params.flags & 2 == 0 {
        f |= 0x800;
        let active = host.scene_record(key)?.is_some_and(|r| r.instance != 0);
        f = (f & !0x400) | (u32::from(active) << 10);
    } else if params.flags & 0x80 != 0 && params.flags & 0x10 == 0 {
        let (tracer, out) = host.model_test(key)?;
        f = (f & !0x800) | (u32::from(tracer) << 11);
        if f & 0x800 != 0 && out {
            f &= !0x400;
        }
    }
    if params.flags & 0x10 != 0 {
        f |= 0x810;
        let frame = host.scene_frame(key)?;
        let fwd = forward(frame.quat);
        let mut v = ZERO;
        if let Some(cv) = resolve(&*host, key, |g| host.controller_velocity_row(g))? {
            let boost = if params.player != 0 { cv.human_boost } else { ONE };
            v = [0, 1, 2].map(|i| fwd[i] * cv.velocity * boost + v[i]);
        }
        if let Some(b) = host.body_velocity(params.shooter)? {
            v = [b[0] + v[0], b[1] + v[1], b[2] + v[2]];
        }
        if !host.set_body_velocity(key, v)? {
            return Err(format!(
                "round 0x{key:08X}: FUN_00531CC0 0x00531FF7: FUN_00432740 gives the round no object, which retail dereferences"
            ));
        }
    } else if params.speed > 0.0 {
        rec.speed = params.speed;
    } else if let Some(cv) = resolve(&*host, key, |g| host.controller_velocity_row(g))? {
        rec.speed = cv.velocity;
        if params.player != 0 {
            rec.speed = cv.human_boost * cv.velocity;
        }
    }
    // FUN_0052FE70 reads its two out-poses' counters before writing them: [esp+0x38] and [esp+0x58], which
    // only the aim converge writes (1 and the SceneObject pose's). Otherwise they are the stack's bytes, or
    // with 0x40 and four links the fourth link row's address; the port holds 0 (retail defect catalog).
    let (mut s38, mut s58) = (0u32, 0u32);
    if f & 0x1000 != 0 && params.owner == params.shooter && params.flags & 1 != 0 {
        let (a, b) = host.player_aim(params.player)?.ok_or_else(|| {
            format!("round 0x{key:08X}: FUN_00531CC0 0x005320C6: Players key 0x{:08X} has no record, which retail dereferences", params.player)
        })?;
        let s = scene_pose(&*host, key)?.pos;
        let d = [s[0] - a[0], s[1] - a[1], s[2] - a[2]];
        let dist = ((d[2] * d[2] + d[1] * d[1]) + d[0] * d[0]).sqrt();
        let fwd = forward(scene_pose(&*host, key)?.quat);
        let t = [fwd[0] * dist + s[0], fwd[1] * dist + s[1], fwd[2] * dist + s[2]];
        let n = normalise([t[0] - b[0], t[1] - b[1], t[2] - b[2]]);
        let from = [t[0] - n[0] * dist, t[1] - n[1] * dist, t[2] - n[2] * dist];
        let m = look_at(n, UP, from);
        let aimed = WeaponFrame { pos: [m[12], m[13], m[14]], stamp: 1, quat: matrix_to_quaternion(&m) };
        let scene = scene_pose(&*host, key)?;
        (s38, s58) = (aimed.stamp, scene.stamp);
        if f & 0x800 != 0 {
            // The insert's source is CC0's [esp+0x70] (0x0053231F): `dist` (0x00532328) over element 0 of the
            // look-at matrix FUN_005211A0 wrote there (0x005322B2), then elements 1..15, then the stack dword
            // after the matrix, which CC0 never writes (G23: the 0xA5 fill in every row). That dword is frame
            // B's rotation w, which record_write below overwrites before anything reads it; the port inserts 0.
            let w = |i: usize| m[i];
            let row = FakeProjectileRow {
                range: dist,
                placed: WeaponFrame { pos: [w(1), w(2), w(3)], stamp: w(4).to_bits(), quat: [w(5), w(6), w(7), w(8)] },
                recorded: WeaponFrame { pos: [w(9), w(10), w(11)], stamp: w(12).to_bits(), quat: [w(13), w(14), w(15), 0.0] },
            };
            if host.set_fake_row(key, &row)? {
                host.row_added(key, RUNTIME_FAKE_PROJECTILE_ID)?;
            }
            f |= PF_TRACER;
        }
        place_flight(host, key, f, &rec.linked, &aimed, &scene)?;
        record_write(host, key, f, &mut rec.pose, &aimed, &scene)?;
    }
    if params.overshoot > 0.0 && f & 0x20 == 0 && params.flags & 0x10 == 0 {
        let d = rec.speed * params.overshoot;
        rec.pull_back = d;
        let (mut p1, mut p2) = crate::projectile::pose_fetch(&*host, key, f, (s58, s38)).map_err(|e| format!("round 0x{key:08X}: {e}"))?;
        for p in [&mut p1, &mut p2] {
            let fwd = forward(p.quat);
            p.pos = [p.pos[0] + fwd[0] * d, p.pos[1] + fwd[1] * d, p.pos[2] + fwd[2] * d];
        }
        if inside_box(p1.pos) && inside_box(p2.pos) {
            place_flight(host, key, f, &rec.linked, &p1, &p2)?;
        } else {
            f |= 2;
        }
    }
    if f & 0x20 != 0 {
        let row = resolve(&*host, key, |g| host.flight_noise_row(g))?.ok_or_else(|| {
            format!("round 0x{key:08X}: FUN_00531CC0 0x005325F0: flag 0x20 with no FlightNoise row, which retail dereferences")
        })?;
        let mut amplitude = row.angles.map(|a| a * DEG_TO_RAD);
        if f & 0x1000 != 0 && !(row.crouch_modifier == 0.0) && host.owner_stance(params.owner)? == Some(1) {
            amplitude = amplitude.map(|a| row.crouch_modifier * a);
        }
        let mut offset = ZERO;
        if row.self_correcting == 0 {
            let r = host.random_vector()?;
            offset = [0, 1, 2].map(|i| r[i] * HALF * amplitude[i]);
        }
        let noise = RuntimeFlightNoise { offset, amplitude, rate: row.damping, mode: u8::from(row.self_correcting != 0) };
        insert_row(world, host, e, key, RUNTIME_FLIGHT_NOISE_ID, noise)?;
    }
    insert_row(world, host, e, key, RUNTIME_OWNER_GUID_ID, RuntimeOwnerGuid(params.shooter))?;
    if let Some((owner, player)) = host.weapon_row(params.weapon)? {
        if owner != 0 {
            if player != 0 {
                rec.association = u32::MAX;
            } else if let Some(a) = template_row(&*host, owner, |g| host.association_row(g))? {
                rec.association = a;
            }
        }
    }
    let p = rec.pose.pos;
    if let (true, out) = water(p, 0) {
        let h = out.ok_or_else(|| format!("round 0x{key:08X}: FUN_00531CC0 0x005328D4: the waterline query is wet with no level"))?;
        if h > p[1] {
            f |= 2;
        }
    }
    rec.flags = f;
    *world.get::<&mut RuntimeProjectile>(e).map_err(|_| format!("round 0x{key:08X}: its entity {e:?} has no RuntimeProjectile"))? = record;
    state.spawn.parity = u8::from(state.spawn.parity == 0);
    Ok(())
}

/// `FUN_00531850` (eax = `template`, the shot frame `xf`, `params`): spawn a round. Returns its key, 0
/// when none.
/// 1. The template's PhysicalLink, `_PropPhysics` and ModelName are read. With spawn flag `0x2` and
///    neither of the first two, the round is poolable. Without a ModelName word, flag `0x4` is cleared.
/// 2. With `0x2` and `params.player == 0`, a poolable round is refused at [`POOLED_CAP`]. Any other round
///    without a `_PropPhysics` is refused at [`UNPOOLED_CAP`] (signed compares, `0x0053193E`, `0x005319D8`).
/// 3. A poolable round is taken from the pool ([`RoundPool::take`]). Failing that, the spawn worker
///    makes a new one, and a poolable one is added to the pool ([`RoundPool::add`]).
/// 4. With `0x2`, a round in the pool counts toward `pooled`. Any other round counts toward `unpooled`
///    unless it has a `_PropPhysics`. The flags and template are written back to `params`.
/// 5. No SceneObject: 0. A new round is [`register`]ed. No RuntimeProjectile record: 0.
/// 6. A round taken from the pool is relaunched:
///    - its flags become `(f & 0xFFFFFDF1) | 0x100`, and `+0x64` and `+0x6C` become 0;
///    - its frame becomes `xf` ([`copy_frame`]) and the host places it;
///    - it is activated unless its SceneObject's `+0x18 & 0x3000` reads `0x2000` at `0x00531B64`;
///    - its sound effect is marked.
/// 7. `init` (`FUN_00531CC0`, [`init_round`]) finishes the record, and the key is returned.
pub fn spawn_round<H: RoundHost + ?Sized>(
    world: &mut World,
    state: &mut FlightState,
    host: &mut H,
    template: u32,
    xf: &WeaponFrame,
    params: &mut RoundParams,
    init: impl FnOnce(&mut World, &mut FlightState, &mut H, u32, &RoundParams) -> Result<(), String>,
) -> Result<u32, String> {
    let begun = begin_round(state, host, template, xf, params)?;
    if begun.key == 0 {
        return Ok(0);
    }
    finish_round(world, state, host, begun, xf, params, init)
}

/// What [`begin_round`] answers: the round's key (0: none), and whether the round is the pool's, taken back and relaunched
/// in place by [`finish_round`], rather than a new one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BegunRound {
    pub key: u32,
    pub reused: bool,
}

/// A new round whose spawn worker has been asked for: its key is minted, and [`finish_pending_rounds`] builds its rows once
/// the worker has run (the engine's timing departure: the fire pass answers the key in the step it is asked for).
#[derive(Clone, Debug, PartialEq)]
pub struct PendingRound {
    pub key: u32,
    pub xf: WeaponFrame,
    pub params: RoundParams,
}

/// `FUN_00531850` steps 1 to 4 (see [`spawn_round`]): the template's reads, the limits, the pool take or the spawn
/// worker's key ([`RoundHost::spawn`]), the counters and the flags write-back. No SceneObject row is read here: a new
/// round's row is the spawn worker's, which the caller runs before [`finish_round`].
pub fn begin_round<H: RoundHost + ?Sized>(state: &mut FlightState, host: &mut H, template: u32, xf: &WeaponFrame, params: &mut RoundParams) -> Result<BegunRound, String> {
    let none = BegunRound { key: 0, reused: false };
    let linked = physical_link(host, template)?;
    let prop = resolve(&*host, template, |g| host.prop_physics_row(g).map(|b| b.then_some(())))?.is_some();
    let pooled = !linked && !prop && params.flags & 2 != 0;
    if model_name(host, template)? == 0 {
        params.flags &= !4;
    }
    if params.flags & 2 != 0 && params.player == 0 {
        let full = if pooled { state.spawn.pooled >= POOLED_CAP } else { !prop && state.spawn.unpooled >= UNPOOLED_CAP };
        if full {
            return Ok(none);
        }
    }
    let model = params.flags & 4 != 0;
    let (mut key, mut reused, mut model_bit) = (0, false, model);
    if pooled {
        let (k, out) = state.spawn.pool.take(template, model);
        if k != 0 {
            (key, reused, model_bit) = (k, true, out);
        }
    }
    let in_pool = if reused {
        true
    } else {
        key = host.spawn(template, xf)?;
        if key == 0 {
            return Ok(none);
        }
        pooled && state.spawn.pool.add(template, model, key)
    };
    if params.flags & 2 != 0 {
        if in_pool {
            state.spawn.pooled = state.spawn.pooled.wrapping_add(1);
        } else if !prop {
            state.spawn.unpooled = state.spawn.unpooled.wrapping_add(1);
        }
    }
    params.flags = (params.flags & 0xFFFF_FF27)
        | (u32::from(model_bit) << 7)
        | (u32::from(in_pool) << 6)
        | (u32::from(prop) << 4)
        | (u32::from(linked) << 3);
    params.template = template;
    Ok(BegunRound { key, reused })
}

/// `FUN_00531850` steps 5 to 7 (see [`spawn_round`]) for the round `key` that [`begin_round`] answered: its SceneObject row
/// must exist (0: none, no round is registered); a new round is registered, a pooled one is relaunched at `xf`; then
/// [`init_round`]'s `init` finishes its record. Answers the key.
pub fn finish_round<H: RoundHost + ?Sized>(
    world: &mut World,
    state: &mut FlightState,
    host: &mut H,
    begun: BegunRound,
    xf: &WeaponFrame,
    params: &RoundParams,
    init: impl FnOnce(&mut World, &mut FlightState, &mut H, u32, &RoundParams) -> Result<(), String>,
) -> Result<u32, String> {
    let BegunRound { key, reused } = begun;
    if host.scene_object(key)?.is_none() {
        return Ok(0);
    }
    if !reused {
        register(world, state, host, key, params)?;
    }
    let Some(e) = state.table.entity(key) else { return Ok(0) };
    let mut rec = *world.get::<&RuntimeProjectile>(e).map_err(|_| format!("round 0x{key:08X}: its entity {e:?} has no RuntimeProjectile"))?;
    if reused {
        rec.flags = (rec.flags & 0xFFFF_FDF1) | 0x100;
        rec.travelled = 0.0;
        rec.pull_back = 0.0;
        copy_frame(&mut rec.pose, xf);
        host.place(key, xf)?;
        let state_word = host.scene_object(key)?.map_or(0, |s| s.state);
        if state_word & 0x3000 != 0x2000 {
            host.activate(key)?;
        }
        host.mark_sound(key)?;
        *world.get::<&mut RuntimeProjectile>(e).map_err(|_| format!("round 0x{key:08X}: its entity {e:?} has no RuntimeProjectile"))? = rec;
    }
    init(world, state, host, key, params)?;
    Ok(key)
}

/// [`finish_round`] (new rounds, `reused` false) for every round the fire pass left in [`FlightState::pending`], in the
/// order they were asked; the spawn workers have run by now. A round without its SceneObject row was removed by its
/// worker (the hibernation test, `FUN_006746D0`), whose answer is 0. The exe answers the fire pass with that 0 and skips
/// the round's owner link, its fired event and its camera shot (`0x0051E9F7`–`0x0051EA52`). Here the fire pass answered
/// its minted key before the worker ran (the timing departure, inventory row 26), so the event and shot already went out
/// and cannot be taken back: the round is dropped with one `[departure]` line and the game goes on.
pub fn finish_pending_rounds<H: RoundHost + ?Sized>(
    world: &mut World,
    state: &mut FlightState,
    host: &mut H,
    mut init: impl FnMut(&mut World, &mut FlightState, &mut H, u32, &RoundParams) -> Result<(), String>,
) -> Result<Vec<u32>, String> {
    let mut keys = Vec::new();
    for p in std::mem::take(&mut state.pending) {
        let key = finish_round(world, state, host, BegunRound { key: p.key, reused: false }, &p.xf, &p.params, |w, s, h, k, pr| init(w, s, h, k, pr))?;
        if key == 0 {
            println!(
                "[departure] round 0x{:08X}: removed by its spawn worker (FUN_006746D0 hibernation test) after the fire pass answered its key; retail answers 0 and posts no fired event or camera shot (0x0051E9F7-0x0051EA52); here the round is dropped",
                p.key
            );
            continue;
        }
        keys.push(key);
    }
    Ok(keys)
}

/// `0x00532910` (`jmp [0x0245DB7C]`; the mid-mission capture's slot holds the x86 body `0x004723C0`), the key in
/// `esi`: the schedule's destroy of a round.
/// 1. No RuntimeProjectile row: nothing.
/// 2. The round's rows go from RuntimeFakeProjectile `0x017BED98`, RuntimeFlightNoise `0x017BEDE8` and
///    RuntimeHomingProjectile `0x017BF6F8`, in that order (`0x005E0580` each, which reports the id to
///    [`RoundHost::row_removed`] whether or not a row went). This crate holds RuntimeFlightNoise; the host
///    holds RuntimeFakeProjectile ([`SceneHost::remove_fake_row`]); RuntimeHomingProjectile is not held.
/// 3. A round the pool takes back ([`RoundPool::release`]) leaves the world ([`RoundHost::deactivate`]; its
///    RuntimeOwnerGuid row goes when the sweep reports id 217), loses [`PF_LAUNCHED`], lowers
///    [`RoundSpawn::pooled`] (0 below 0) and has its sound mark cleared. Its RuntimeProjectile row stays.
/// 4. Any other round with record flag `0x80` (spawned into the pool) is left as it is.
/// 5. Otherwise a round with `0x2000` and not `0x10` lowers [`RoundSpawn::unpooled`] (0 below 0), its
///    RuntimeProjectile row goes, and its guid goes on the deferred delete queue ([`RoundHost::queue_delete`]).
///    Its other rows (RuntimeOwnerGuid) stay until that queue's consumer reaches the record
///    ([`delete_record`]); [`RoundSpawn::deleted`] keeps the guid's entity until then.
pub fn destroy_round<H: RoundHost + ?Sized>(
    world: &mut World,
    table: &mut ProjectileTable,
    spawn: &mut RoundSpawn,
    host: &mut H,
    guid: u32,
) -> Result<(), String> {
    /// `0x005E0580`'s remove on the round's entity: a row it does not have stays absent.
    fn remove_row<T: hecs::Component>(world: &mut World, e: hecs::Entity, guid: u32) -> Result<(), String> {
        match world.remove_one::<T>(e) {
            Ok(_) | Err(hecs::ComponentError::MissingComponent(_)) => Ok(()),
            Err(hecs::ComponentError::NoSuchEntity) => Err(format!("round 0x{guid:08X}: its entity {e:?} is gone")),
        }
    }
    let Some(e) = table.entity(guid) else { return Ok(()) };
    let flags = world.get::<&RuntimeProjectile>(e).map_err(|_| format!("round 0x{guid:08X}: its entity {e:?} has no RuntimeProjectile"))?.flags;
    host.remove_fake_row(guid)?;
    host.row_removed(guid, RUNTIME_FAKE_PROJECTILE_ID)?;
    remove_row::<RuntimeFlightNoise>(world, e, guid)?;
    host.row_removed(guid, RUNTIME_FLIGHT_NOISE_ID)?;
    host.row_removed(guid, RUNTIME_HOMING_PROJECTILE_ID)?;
    if spawn.pool.release(host, guid)? {
        if host.deactivate(world, guid)?.contains(&RUNTIME_OWNER_GUID_ID) {
            remove_row::<RuntimeOwnerGuid>(world, e, guid)?;
        }
        world.get::<&mut RuntimeProjectile>(e).map_err(|_| format!("round 0x{guid:08X}: its entity {e:?} has no RuntimeProjectile"))?.flags &= !PF_LAUNCHED;
        spawn.pooled = spawn.pooled.wrapping_sub(1).max(0);
        host.unmark_sound(guid)?;
        return Ok(());
    }
    if flags & 0x80 != 0 {
        return Ok(());
    }
    if flags & 0x2000 != 0 && flags & 0x10 == 0 {
        spawn.unpooled = spawn.unpooled.wrapping_sub(1).max(0);
    }
    table.remove(guid);
    remove_row::<RuntimeProjectile>(world, e, guid)?;
    host.row_removed(guid, RUNTIME_PROJECTILE_ID)?;
    host.round_row(guid, None)?;
    spawn.deleted.insert(guid, e);
    host.queue_delete(guid);
    Ok(())
}

/// `[0x00B97EEC]` = 0.01 (f32 `0x3C23D70A`): [`kill`] ends with 0 for a RuntimeHealth row whose current health is
/// below it.
pub const KILL_HEALTH: f32 = 0.01;

/// The record pass E of `FUN_0051CFF0` (`FUN_005203B0` on `0x01532FD4`, four words) hands the kill handler
/// `FUN_005234F0` (`0x0051D221`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KillRecord {
    /// `+0x00`: the guid killed.
    pub guid: u32,
    /// `+0x04`: copied into the tail's record ([`KillHost::kill_done`]).
    pub word4: u32,
    /// `+0x08`: copied into the tail's record; the KilledByPlayer block compares it with a player's `+0x20`
    /// (`0x0052471B`–`0x005247BD`).
    pub word8: u32,
    /// `+0x0C`: 0 asks [`KillHost::kill_ignored`] first (`0x00523501`).
    pub byte_c: u8,
    /// `+0x0D`: 0 lets the node loop post its DestroyMsgs and runs the SpawnOnDeath block (`0x0052364A`,
    /// `0x005237F7`).
    pub byte_d: u8,
}

/// What the kill handler `FUN_005234F0` reads and calls outside this crate beyond [`RoundHost`]: each method is
/// one stretch of the handler's bytes, called in the handler's order by [`kill`]. The handler itself is pass E's;
/// only the dispatch to [`destroy_round`] and the round's flag are this crate's.
pub trait KillHost: RoundHost {
    /// `FUN_006CD910` with `edi` = `guid` (`0x00523512`), asked when the record's `+0x0C` is 0: true ends the
    /// handler with 1 and nothing else.
    fn kill_ignored(&mut self, guid: u32) -> Result<bool, String>;
    /// Whether `guid` has a LightObject (`0x017BEB18`) or else a FlareObject (`0x017BE4D8`) row (`FUN_005857E0`,
    /// `0x0052352C`, `0x0052353C`).
    fn light_or_flare_row(&self, guid: u32) -> Result<bool, String>;
    /// Whether `guid` has a HumanStateMachine record: `FUN_006496B0` on `0x00DF9990` gives an index and the
    /// record's chunk address is not 0 (`0x0052354F`–`0x00523594`).
    fn human_state_row(&self, guid: u32) -> Result<bool, String>;
    /// `0x005235A6`–`0x005235C1`, run for a guid without bit `0x40000000`: `guid`'s RuntimeLayerId row
    /// (`0x017BF478`), `FUN_0045E3F0` on its word, and that object's `+0x18 |= 8`.
    fn mark_layer(&mut self, guid: u32) -> Result<(), String>;
    /// `guid`'s RuntimeHealth row (`0x017BEF78`): `[max +0x00, cur +0x04]`.
    fn health_row(&self, guid: u32) -> Result<Option<[f32; 2]>, String>;
    /// Write `+0x04` of `guid`'s RuntimeHealth row, one [`health_row`](Self::health_row) found (`0x00523605`).
    fn set_health(&mut self, guid: u32, cur: f32) -> Result<(), String>;
    /// `0x0052360A`–`0x00523697`: `guid`'s RuntimeNodeHealth row (`0x017BEFC8`) and the nodes of its object
    /// (`+0x588 & 0x7F` of them, stride `0xC`): each whose u16 `+0x06` is above 0.01 gets a DestroyMsg
    /// (`0x1ED7AD78`, `FUN_004D51E0`) when `destroy_msgs`, then each `FUN_004D5730(0.0)`.
    fn kill_nodes(&mut self, guid: u32, destroy_msgs: bool) -> Result<(), String>;
    /// `0x005236F7`–`0x00523701`: the model instance's `+0x10` bit 0. Set: false. Clear: it is set
    /// (`or word [eax+0x10], 1`) and true.
    fn instance_claim(&mut self, instance: u32) -> Result<bool, String>;
    /// `0x00523719`–`0x0052372C`: `0x005E0580` on RtTickDamage (`0x017BFBF8`), then on RuntimeHomingTarget
    /// (`0x017BF748`): `guid`'s rows go, each container's id reported to `FUN_006656D0`.
    fn kill_rows(&mut self, guid: u32) -> Result<(), String>;
    /// `FUN_0050F7E0` with `eax` = `guid` and the word `[0x00ED56F8]` (`0x0052373A`).
    fn kill_notify(&mut self, guid: u32) -> Result<(), String>;
    /// `0x00523755`–`0x005237EE`: each RuntimePhysicalLink row of `guid` (`FUN_006499F0` on `0x00DF9110`) whose
    /// linked object has a RuntimeWeapon row (`0x017BEC08`) goes through `FUN_005219A0` with that object.
    fn kill_links(&mut self, guid: u32) -> Result<(), String>;
    /// `0x00523801`–`0x00524496`: the SpawnOnDeath block, `FUN_006499F0` on `0x00DF7888` and what it spawns (its
    /// body is not read here).
    fn spawn_on_death(&mut self, record: &KillRecord) -> Result<(), String>;
    /// `0x0052449A`–`0x0052470B`: `guid`'s row in the container `0x017BDD60` (its own, else its SceneObject
    /// template's through `FUN_006654B0`); with one, the Lua call at `0x005246E9` (OnDeath).
    fn on_death_script(&mut self, guid: u32) -> Result<(), String>;
    /// `0x0052470E`–`0x00524839`: with `[0x00DFBD77]` set and the record's `+0x08` the first live player's
    /// `+0x20` (`FUN_006CDAF0`), and `guid` not of the `0x4xxxxxxx` class or `FUN_006B2E80` finding it, the Lua call
    /// `0x8D35CF13` (KilledByPlayer) at `0x00524839`.
    fn killed_by_player(&mut self, record: &KillRecord) -> Result<(), String>;
    /// `FUN_00521700` with `esi` = `guid` (`0x0052485A`): the kill of a guid with a HumanStateMachine record.
    fn kill_human(&mut self, guid: u32) -> Result<(), String>;
    /// `0x00524864`–`0x005249DD`: neither a round nor a human. With a row in `0x017BD8B0` whose `+0x08` is not 0,
    /// `FUN_005267A0` with it; else, unless `guid`'s RuntimeModelState (`0x00DF9310`) record is found,
    /// `FUN_004F30D0` with `{guid, 0}` (the deferred delete queue).
    fn kill_other(&mut self, guid: u32) -> Result<(), String>;
    /// `FUN_004D5140` with `esi` = `{guid, +0x04, +0x08}` (`0x005249FB`), the handler's last call.
    fn kill_done(&mut self, record: &KillRecord) -> Result<(), String>;
}

/// `FUN_005234F0`, the kill handler pass E calls for each record: returns its byte. In order:
/// 1. `+0x0C` is 0 and [`KillHost::kill_ignored`]: true.
/// 2. [`KillHost::mark_layer`] for a guid without bit `0x40000000`.
/// 3. A RuntimeHealth row: current below [`KILL_HEALTH`] (`comiss`; a NaN goes on) → false; else current
///    becomes the max when the max is below 0, else 0, and [`KillHost::kill_nodes`] runs.
/// 4. A round (its RuntimeProjectile row, `FUN_005857E0` on `0x017BED48`) already [`PF_DYING`]: false. Else
///    the flag is set (`0x005236C0`).
/// 5. A LightObject or FlareObject row: `guid`'s model instance (`FUN_00649C60`: its RuntimeSceneObject row's
///    `+0x34`, [`SceneHost::scene_record`]) must exist and [`KillHost::instance_claim`] it, else false. A round
///    keeps the flag of 4 then without being destroyed here, and the schedule no longer checks or steps it. The
///    static guard `[0x0198E180] |= 1` before it is not held (1 in both captures).
/// 6. No health row, not a round and no light or flare row: false.
/// 7. [`KillHost::kill_rows`], [`KillHost::kill_notify`]; [`KillHost::kill_links`] unless human or a round;
///    [`KillHost::spawn_on_death`] when `+0x0D` is 0; [`KillHost::on_death_script`];
///    [`KillHost::killed_by_player`].
/// 8. A round: [`destroy_round`] (`0x00524847`); else a human: [`KillHost::kill_human`]; else
///    [`KillHost::kill_other`].
/// 9. [`KillHost::kill_done`]; true.
pub fn kill(
    world: &mut World,
    table: &mut ProjectileTable,
    spawn: &mut RoundSpawn,
    host: &mut impl KillHost,
    record: &KillRecord,
) -> Result<bool, String> {
    let guid = record.guid;
    if record.byte_c == 0 && host.kill_ignored(guid)? {
        return Ok(true);
    }
    let lit = host.light_or_flare_row(guid)?;
    let human = host.human_state_row(guid)?;
    if guid & 0x4000_0000 == 0 {
        host.mark_layer(guid)?;
    }
    let health = host.health_row(guid)?;
    if let Some([max, cur]) = health {
        if KILL_HEALTH > cur {
            return Ok(false);
        }
        host.set_health(guid, if 0.0 > max { max } else { 0.0 })?;
        host.kill_nodes(guid, record.byte_d == 0)?;
    }
    let round = match table.entity(guid) {
        Some(e) => {
            let mut r = world.get::<&mut RuntimeProjectile>(e).map_err(|_| format!("round 0x{guid:08X}: its entity {e:?} has no RuntimeProjectile"))?;
            if r.flags & PF_DYING != 0 {
                return Ok(false);
            }
            r.flags |= PF_DYING;
            true
        }
        None => false,
    };
    if lit {
        let instance = host.scene_record(guid)?.map_or(0, |r| r.instance);
        if instance == 0 || !host.instance_claim(instance)? {
            return Ok(false);
        }
    }
    if health.is_none() && !round && !lit {
        return Ok(false);
    }
    host.kill_rows(guid)?;
    host.kill_notify(guid)?;
    if !human && !round {
        host.kill_links(guid)?;
    }
    if record.byte_d == 0 {
        host.spawn_on_death(record)?;
    }
    host.on_death_script(guid)?;
    host.killed_by_player(record)?;
    if round {
        destroy_round(world, table, spawn, host, guid)?;
    } else if human {
        host.kill_human(guid)?;
    } else {
        host.kill_other(guid)?;
    }
    host.kill_done(record)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::{BTreeMap, BTreeSet};

    use super::*;
    use crate::components::PF_OUT;

    const TABLE: &str = include_str!("../gate_data/weapons/g22_round_spawn.tsv");
    /// The generator's shot frame and the SceneObject frame its `FUN_00434F80` hook writes (the word at
    /// `+0x0C` comes from the row).
    const XF: [u32; 8] = [0x4519_D800, 0x4269_0000, 0x44DA_F800, 0x10, 0x3E80_0000, 0xBF00_0000, 0x3E00_0000, 0x3F50_0000];
    const SCENE_FRAME: [u32; 8] = [0x3FC0_0000, 0x4020_0000, 0x4060_0000, 0, 0, 0x3F19_999A, 0, 0x3F4C_CCCD];

    fn hex(s: &str) -> u32 {
        u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|_| panic!("not hex: {s}"))
    }

    fn frame(w: &[u32]) -> WeaponFrame {
        WeaponFrame {
            pos: [f32::from_bits(w[0]), f32::from_bits(w[1]), f32::from_bits(w[2])],
            stamp: w[3],
            quat: [f32::from_bits(w[4]), f32::from_bits(w[5]), f32::from_bits(w[6]), f32::from_bits(w[7])],
        }
    }

    /// The generator's record columns: `+0x40`..`+0x5C`, `+0x60`..`+0x78`, `+0x80`, `+0x84`, `+0x88`, `+0x9C`.
    fn record(s: &str) -> RuntimeProjectile {
        let w: Vec<u32> = s.split(',').map(hex).collect();
        assert_eq!(w.len(), 19, "{s}");
        let f = f32::from_bits;
        RuntimeProjectile {
            pose: frame(&w[..8]),
            ray: w[8],
            travelled: f(w[9]),
            dt_acc: f(w[10]),
            pull_back: f(w[11]),
            penetrated: w[12],
            weapon: w[13],
            ignore: w[14],
            association: 0,
            gravity_scale: f(w[15]),
            speed: f(w[16]),
            hibernation: f(w[17]),
            linked: [0; 4],
            flags: w[18],
        }
    }

    fn words(r: &RuntimeProjectile) -> Vec<u32> {
        let p = &r.pose;
        vec![
            p.pos[0].to_bits(), p.pos[1].to_bits(), p.pos[2].to_bits(), p.stamp, p.quat[0].to_bits(), p.quat[1].to_bits(),
            p.quat[2].to_bits(), p.quat[3].to_bits(), r.ray, r.travelled.to_bits(), r.dt_acc.to_bits(), r.pull_back.to_bits(),
            r.penetrated, r.weapon, r.ignore, r.gravity_scale.to_bits(), r.speed.to_bits(), r.hibernation.to_bits(), r.flags,
        ]
    }

    /// One row's world, answering as the generator's hooks did, and logging the calls the generator logs.
    #[derive(Default)]
    struct Host {
        template: u32,
        linked: bool,
        prop: bool,
        model: u32,
        worker: u32,
        scenes: BTreeMap<u32, SceneObjectRow>,
        pp: Option<ProjectilePhysics>,
        hc: Option<u16>,
        noise: bool,
        frame_word: u32,
        sounds: BTreeSet<u32>,
        calls: RefCell<Vec<String>>,
        marked: Vec<u32>,
    }

    impl SceneHost for Host {
        fn scene_frame(&self, guid: u32) -> Result<WeaponFrame, String> {
            assert_eq!(guid, self.worker);
            let mut w = SCENE_FRAME;
            w[3] = self.frame_word;
            Ok(frame(&w))
        }
        fn set_transform(&mut self, _guid: u32, _frame: &WeaponFrame) -> Result<(), String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn write_scene_row(&mut self, _guid: u32, _pos: [f32; 3], _quat: [i16; 4]) -> Result<bool, String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn scene_record(&self, _guid: u32) -> Result<Option<SceneRecord>, String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn set_scene_record(&mut self, _guid: u32, _frame: &WeaponFrame) -> Result<(), String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn instance_countdown(&mut self, _instance: u32) -> Result<(), String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn fake_row(&self, _guid: u32) -> Result<Option<FakeProjectileRow>, String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn set_fake_row(&mut self, _guid: u32, _row: &FakeProjectileRow) -> Result<bool, String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn remove_fake_row(&mut self, _guid: u32) -> Result<(), String> {
            panic!("G22 runs FUN_00531850 only")
        }
    }

    impl RoundHost for Host {
        fn physical_link_row(&self, guid: u32) -> Result<bool, String> {
            Ok(guid == self.template && self.linked)
        }
        fn prop_physics_row(&self, guid: u32) -> Result<bool, String> {
            Ok(guid == self.template && self.prop)
        }
        fn model_name_row(&self, guid: u32) -> Result<Option<u32>, String> {
            Ok((guid == self.template).then_some(self.model))
        }
        fn projectile_physics_row(&self, guid: u32) -> Result<Option<ProjectilePhysics>, String> {
            Ok(if guid == self.worker { self.pp } else { None })
        }
        fn hibernation_row(&self, guid: u32) -> Result<Option<u16>, String> {
            Ok(if guid == self.worker { self.hc } else { None })
        }
        fn flight_noise_row(&self, guid: u32) -> Result<Option<FlightNoise>, String> {
            Ok((guid == self.worker && self.noise).then(FlightNoise::default))
        }
        fn controller_velocity_row(&self, _guid: u32) -> Result<Option<ControllerVelocity>, String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn damage_key_row(&self, _guid: u32) -> Result<Option<u32>, String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn modifier_key_row(&self, _guid: u32) -> Result<Option<u32>, String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn scene_object(&self, guid: u32) -> Result<Option<SceneObjectRow>, String> {
            Ok(self.scenes.get(&guid).copied())
        }
        fn spawn(&mut self, template: u32, xf: &WeaponFrame) -> Result<u32, String> {
            assert_eq!(*xf, frame(&XF));
            self.calls.borrow_mut().push(format!("W:0x{template:08X}:0:0"));
            Ok(self.worker)
        }
        fn place(&mut self, _guid: u32, xf: &WeaponFrame) -> Result<(), String> {
            assert_eq!(*xf, frame(&XF));
            self.calls.borrow_mut().push("T".into());
            Ok(())
        }
        fn activate(&mut self, guid: u32) -> Result<(), String> {
            self.calls.borrow_mut().push(format!("A:0x{guid:08X}:0:1:1"));
            Ok(())
        }
        fn mark_sound(&mut self, guid: u32) -> Result<(), String> {
            if self.sounds.contains(&guid) {
                self.marked.push(guid);
            }
            Ok(())
        }
        fn mark_scene(&mut self, _guid: u32) -> Result<(), String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn model_test(&mut self, _guid: u32) -> Result<(bool, bool), String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn body_velocity(&mut self, _guid: u32) -> Result<Option<[f32; 3]>, String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn set_body_velocity(&mut self, _guid: u32, _v: [f32; 3]) -> Result<bool, String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn player_aim(&self, _player: u32) -> Result<Option<([f32; 3], [f32; 3])>, String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn owner_stance(&mut self, _guid: u32) -> Result<Option<u32>, String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn random_vector(&mut self) -> Result<[f32; 3], String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn row_added(&mut self, guid: u32, id: i16) -> Result<(), String> {
            self.calls.borrow_mut().push(format!("X:0x{guid:08X}:{id}"));
            Ok(())
        }
        fn weapon_row(&self, _weapon: u32) -> Result<Option<(u32, u32)>, String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn association_row(&self, _guid: u32) -> Result<Option<u32>, String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn instance_acquire(&mut self, _key: u32) -> Result<u32, String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn instance_park(&mut self, _instance: u32) -> Result<(), String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn instance_drop(&mut self, _key: u32, _instance: u32) -> Result<(), String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn instance_free(&mut self, _instance: u32) -> Result<(), String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn queue_delete(&mut self, _guid: u32) {
            panic!("G22 runs FUN_00531850 only")
        }
        fn delete_queue(&mut self) -> &mut DeleteQueue {
            panic!("G22 runs FUN_00531850 only")
        }
        fn deactivate(&mut self, _world: &mut World, _guid: u32) -> Result<Vec<i16>, String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn row_removed(&mut self, _guid: u32, _id: i16) -> Result<(), String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn unmark_sound(&mut self, _guid: u32) -> Result<(), String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn delete_check(&mut self, _guid: u32, _b4: u8, _b6: u8, _b5: u8) -> Result<bool, String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn id_row(&self, _guid: u32) -> Result<bool, String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn delete_listeners(&mut self, _guid: u32) -> Result<(), String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn set_deleting(&mut self, _on: bool) {
            panic!("G22 runs FUN_00531850 only")
        }
        fn delete_notify(&mut self, _world: &mut World, _guid: u32, _b7: u8, _b4: u8, _b6: u8, _b5: u8) -> Result<Vec<i16>, String> {
            panic!("G22 runs FUN_00531850 only")
        }
        fn queue_freed(&mut self, _record: &DeleteRecord) -> Result<(), String> {
            panic!("G22 runs FUN_00531850 only")
        }
    }

    fn pp(gravity: u32) -> ProjectilePhysics {
        ProjectilePhysics {
            mass: 0.0,
            damage: 0.0,
            damage_dropoff: 0.0,
            damage_dropoff_start: 0.0,
            damage_dropoff_stop: 0.0,
            damage_minimum: 0.0,
            gravity_scale: f32::from_bits(gravity),
            hero_multiplier: 0.0,
            fired_from_weapon: 0,
        }
    }

    /// Gate G22 'r' rows: [`resolve`] against `FUN_005857E0` run from the bytes on the mid-mission capture
    /// (ProjectilePhysics, HibernationControl, FlightNoise, DamageKey; every pool key, its template, a key
    /// with no SceneObject, 0). A runtime round's row is its template's: the round owns none.
    #[test]
    fn resolve_matches_fun_005857e0() {
        let mut counts = BTreeMap::new();
        for line in TABLE.lines().filter(|l| l.starts_with("r\t")) {
            let c: Vec<&str> = line.split('\t').collect();
            let (key, own, scene) = (hex(c[2]), c[3] == "1", hex(c[4]));
            let mut host = Host::default();
            if scene != 0 {
                host.scenes.insert(key, SceneObjectRow { template: scene, state: 0 });
            }
            let owners: BTreeSet<u32> = TABLE
                .lines()
                .filter(|l| l.starts_with("r\t"))
                .map(|l| l.split('\t').collect::<Vec<_>>())
                .filter(|r| r[1] == c[1] && r[3] == "1")
                .map(|r| hex(r[2]))
                .collect();
            assert_eq!(owners.contains(&key), own, "{line}");
            let got = resolve(&host, key, |g| Ok(owners.contains(&g).then_some(g))).unwrap_or_else(|e| panic!("{e}"));
            let port = match got {
                None => "0",
                Some(g) if g == key => "own",
                Some(_) => "template",
            };
            assert_eq!(port, c[5], "{line}");
            *counts.entry(c[5]).or_insert(0) += 1;
        }
        assert_eq!(counts, BTreeMap::from([("0", 52), ("own", 21), ("template", 111)]), "G22 resolve rows");
    }

    /// A new round whose worker removed it after the fire pass answered its key (no SceneObject row once the worker has
    /// run): the round is dropped with its `[departure]` line, leaves no table entry or pending record behind, and the
    /// finish does not fail (retail answers 0 and the game goes on; the fire pass's answer stays a departure).
    #[test]
    fn a_round_its_worker_removed_is_dropped_not_fatal() {
        let mut host = Host { worker: 0x4000_0007, ..Host::default() };
        let mut state = FlightState::default();
        let mut params = RoundParams::default();
        let xf = frame(&XF);
        let begun = begin_round(&mut state, &mut host, 0x8000_0001, &xf, &mut params).unwrap();
        assert_eq!(begun, BegunRound { key: 0x4000_0007, reused: false }, "the fire pass answers the minted key");
        state.pending.push(PendingRound { key: begun.key, xf, params });
        let mut world = World::new();
        let keys = finish_pending_rounds(&mut world, &mut state, &mut host, |_, _, _, _, _| Ok(())).unwrap();
        assert!(keys.is_empty(), "the removed round is not registered");
        assert!(state.pending.is_empty() && state.table.entity(begun.key).is_none(), "nothing is left behind");
        assert_eq!(world.len(), 0, "no row is built for the removed round");
    }

    /// Gate G22 's' rows: [`spawn_round`] against `FUN_00531850` run from the exe's bytes from its entry to
    /// its return on the mid-mission capture: every ProjectilePhysics template with the capture's pool and
    /// with an emptied one, the flags, the hero word, the counters at, below and above the caps, a worker
    /// that fails, the new round's records, and a relaunched round's SceneObject word and sound effect. The
    /// return, the parameter record, the counters, the pool table, the calls and the record handed to
    /// `FUN_00531CC0` match. A new record's `+0x9C` bits 14–31 are the exe's stack bytes (catalogued); the
    /// port holds 0 there.
    #[test]
    fn spawn_round_matches_fun_00531850() {
        let mut pool0 = RoundPool::default();
        let mut recs: BTreeMap<u32, RuntimeProjectile> = BTreeMap::new();
        let mut scenes0: BTreeMap<u32, SceneObjectRow> = BTreeMap::new();
        for line in TABLE.lines() {
            let c: Vec<&str> = line.split('\t').collect();
            match c[0] {
                "#pool" => {
                    let i: usize = c[1].parse().unwrap();
                    pool0.entries[i] =
                        PoolEntry { template: hex(c[2]), key: hex(c[3]), instance: 0, flags: hex(c[4]) as u16, age: hex(c[5]) as u16 };
                }
                "#poolhead" => {
                    pool0.count = c[1].parse().unwrap();
                    pool0.next_key = hex(c[2]);
                }
                "#rec" => {
                    let key = hex(c[1]);
                    recs.insert(key, record(c[2]));
                    let s: Vec<u32> = c[3].split(',').map(hex).collect();
                    scenes0.insert(key, SceneObjectRow { template: s[0], state: s[1] as u16 });
                    assert_eq!(c[4], "0", "{line}: the capture's pool keys have no RuntimeSoundEffect");
                }
                _ => {}
            }
        }
        let (mut rows, mut spawned, mut reused) = (0, 0, 0);
        for line in TABLE.lines().filter(|l| l.starts_with("s\t")) {
            let c: Vec<&str> = line.split('\t').collect();
            let template = hex(c[1]);
            let mut scene_parts = c[8].split('/');
            let new_scene = scene_parts.next().unwrap();
            let mut pool_word = None;
            let mut sound = false;
            for p in scene_parts {
                if p == "sound" {
                    sound = true;
                } else {
                    pool_word = Some(hex(p) as u16);
                }
            }
            let worker = hex(c[7]);
            let mut host = Host {
                template,
                linked: c[14] == "1",
                prop: c[15] == "1",
                model: hex(c[16]),
                worker,
                pp: (c[9] != "-").then(|| pp(hex(c[9]))),
                hc: (c[10] != "-").then(|| hex(c[10]) as u16),
                noise: c[11] == "1",
                frame_word: c[12].parse::<u64>().unwrap() as u32,
                ..Host::default()
            };
            for (&k, s) in &scenes0 {
                host.scenes.insert(k, SceneObjectRow { template: s.template, state: pool_word.unwrap_or(s.state) });
                if sound {
                    host.sounds.insert(k);
                }
            }
            if new_scene != "-" && worker != 0 {
                host.scenes.insert(worker, SceneObjectRow { template, state: hex(new_scene) as u16 });
            }
            let mut world = World::new();
            let mut state = FlightState::default();
            state.spawn.pool = pool0.clone();
            if c[2] == "empty" {
                state.spawn.pool.count = 0;
            }
            state.spawn.pooled = c[5].parse().unwrap();
            state.spawn.unpooled = c[6].parse().unwrap();
            for (&k, r) in &recs {
                let e = world.spawn((*r,));
                state.table.insert(k, e);
            }
            let mut params = RoundParams { player: c[4].parse().unwrap(), flags: hex(c[3]), ..RoundParams::default() };
            let calls = RefCell::new(Vec::new());
            let at_init = RefCell::new(None);
            let table_before: BTreeSet<u32> = recs.keys().copied().collect();
            let got = spawn_round(&mut world, &mut state, &mut host, template, &frame(&XF), &mut params, |w, s, _, key, _| {
                // a new round reaches the init only through the insert
                if !table_before.contains(&key) {
                    calls.borrow_mut().push(format!("I:0x{key:08X}"));
                }
                calls.borrow_mut().push(format!("C:0x{key:08X}"));
                let e = s.table.entity(key).expect("the record FUN_00531CC0 gets");
                *at_init.borrow_mut() = Some(*w.get::<&RuntimeProjectile>(e).unwrap());
                Ok(())
            })
            .unwrap_or_else(|err| panic!("{line}: {err}"));
            // the exe's order: W, I and its row report X (a new round) or T, A (a relaunched one), C; the
            // generator appends R and S after the run
            let mut ordered: Vec<String> = host.calls.borrow().iter().filter(|s| s.starts_with('W')).cloned().collect();
            ordered.extend(calls.borrow().iter().filter(|s| s.starts_with('I')).cloned());
            ordered.extend(host.calls.borrow().iter().filter(|s| s.starts_with('X')).cloned());
            for s in host.calls.borrow().iter().filter(|s| *s == "T" || s.starts_with('A')) {
                ordered.push(s.clone());
            }
            ordered.extend(calls.borrow().iter().filter(|s| s.starts_with('C')).cloned());
            if c[13] == "1" && host.calls.borrow().iter().any(|s| s == "T") {
                ordered.push("R".into());
            }
            ordered.extend(host.marked.iter().map(|k| format!("S:0x{k:08X}")));
            let port_calls = if ordered.is_empty() { "-".to_string() } else { ordered.join("|") };
            assert_eq!(port_calls, c[23], "{line}: calls");
            assert_eq!(got, hex(c[17]), "{line}: eax");
            assert_eq!((params.flags, params.template), (hex(c[18]), hex(c[19])), "{line}: +0x1C, +0x18");
            assert_eq!((state.spawn.pooled, state.spawn.unpooled), (c[20].parse().unwrap(), c[21].parse().unwrap()), "{line}: counters");
            let mut pool_parts = c[22].split(',');
            let mut exe_pool = pool0.clone();
            if c[2] == "empty" {
                exe_pool.count = 0;
            }
            exe_pool.count = pool_parts.next().unwrap().parse().unwrap();
            exe_pool.next_key = hex(pool_parts.next().unwrap());
            for d in pool_parts.next().unwrap_or("").split(';').filter(|d| !d.is_empty()) {
                let f: Vec<&str> = d.split(':').collect();
                exe_pool.entries[f[0].parse::<usize>().unwrap()] =
                    PoolEntry { template: hex(f[1]), key: hex(f[2]), instance: 0, flags: hex(f[3]) as u16, age: hex(f[4]) as u16 };
            }
            assert_eq!(state.spawn.pool, exe_pool, "{line}: the pool");
            match (c[24], *at_init.borrow()) {
                ("-", None) => {}
                (exe, Some(port)) => {
                    let (mut p, e) = (words(&port), words(&record(exe)));
                    if got == worker {
                        assert_eq!(p[18] & !0x3FFF, 0, "{line}");
                        p[18] |= e[18] & !0x3FFF;
                        spawned += 1;
                    } else {
                        reused += 1;
                    }
                    assert_eq!(p, e, "{line}: the record at FUN_00531CC0");
                }
                (exe, port) => panic!("{line}: exe record {exe}, port {port:?}"),
            }
            rows += 1;
        }
        assert_eq!((rows, spawned, reused), (3040, 1151, 263), "G22 rows, new rounds, relaunched rounds");
    }

    const G23: &str = include_str!("../gate_data/weapons/g23_round_record.tsv");

    fn words_of(s: &str) -> Vec<u32> {
        s.split(',').map(hex).collect()
    }

    fn vec3(w: &[u32]) -> [f32; 3] {
        [f32::from_bits(w[0]), f32::from_bits(w[1]), f32::from_bits(w[2])]
    }

    /// G23's record columns: `+0x40`..`+0x78`, `+0x7C`, `+0x80`, `+0x84`, `+0x88`, `+0x8C`..`+0x98`, `+0x9C`.
    fn full_record(s: &str) -> RuntimeProjectile {
        let w = words_of(s);
        assert_eq!(w.len(), 24, "{s}");
        let f = f32::from_bits;
        RuntimeProjectile {
            pose: frame(&w[..8]),
            ray: w[8],
            travelled: f(w[9]),
            dt_acc: f(w[10]),
            pull_back: f(w[11]),
            penetrated: w[12],
            weapon: w[13],
            ignore: w[14],
            association: w[15],
            gravity_scale: f(w[16]),
            speed: f(w[17]),
            hibernation: f(w[18]),
            linked: [w[19], w[20], w[21], w[22]],
            flags: w[23],
        }
    }

    fn full_words(r: &RuntimeProjectile) -> Vec<u32> {
        let mut w = words(r);
        w.insert(15, r.association);
        w.splice(19..19, r.linked);
        w
    }

    fn pose_words(p: &WeaponFrame) -> String {
        [p.pos[0].to_bits(), p.pos[1].to_bits(), p.pos[2].to_bits(), p.stamp, p.quat[0].to_bits(), p.quat[1].to_bits(), p.quat[2].to_bits(), p.quat[3].to_bits()]
            .iter()
            .map(|w| format!("0x{w:08X}"))
            .collect::<Vec<_>>()
            .join(",")
    }

    /// One G23 row's world, answering as the generator's hooks did and logging the calls it logs.
    #[derive(Default)]
    struct InitHost {
        key: u32,
        scene: Vec<u32>,
        scene_1a: u8,
        rso: Option<u32>,
        model: (bool, bool),
        cv: Option<ControllerVelocity>,
        shooter: u32,
        shooter_body: Option<[f32; 3]>,
        key_body: bool,
        owner: u32,
        owner_word: Option<u32>,
        player: Option<([f32; 3], [f32; 3])>,
        noise: Option<FlightNoise>,
        random: [f32; 3],
        notify: bool,
        weapon: Option<(u32, u32)>,
        assoc_rows: BTreeMap<u32, u32>,
        templates: BTreeMap<u32, u32>,
        calls: Vec<String>,
        /// The RuntimeSceneObject scratch record's frame (`None`: the zeroes it holds before the run) and the
        /// instance's `+0x30`.
        rso_frame: Option<WeaponFrame>,
        inst_count: u32,
        /// The `calls` index of the last place's `D` entry, which its record frame and countdown complete.
        place: Option<usize>,
        /// The round's RuntimeFakeProjectile row (G23 runs the insert and the row's reads and writes from
        /// the bytes on MM's container, which holds no row before).
        fake: Option<FakeProjectileRow>,
        // the spawn's side, for the end-to-end test
        template: u32,
        pp: Option<ProjectilePhysics>,
        hc: Option<u16>,
    }

    impl InitHost {
        /// A place's `D` entry as G23 logs it at `FUN_0052FDD0`'s return: the SceneObject row `+0x00`–`+0x13`,
        /// the RuntimeSceneObject frame and the instance's `+0x30` (`-` with no record).
        fn place_entry(&self, so: &[u32; 5]) -> String {
            let so = so.iter().map(|w| format!("0x{w:08X}")).collect::<Vec<_>>().join(",");
            match self.rso {
                None => format!("D:{so}:-:-"),
                Some(_) => format!("D:{so}:{}:0x{:08X}", pose_words(&self.record_frame()), self.inst_count),
            }
        }
    }

    /// G23 runs `FUN_0052FDD0` from the bytes: the round's SceneObject row (scratch, zero before the run) and its
    /// RuntimeSceneObject scratch record (`rso` = its instance word) are modelled here. `FUN_00434F80` is hooked
    /// in the generator and answers the row's SceneObject frame, as `scene_frame` does.
    impl SceneHost for InitHost {
        fn scene_frame(&self, guid: u32) -> Result<WeaponFrame, String> {
            assert_eq!(guid, self.key);
            Ok(frame(&self.scene))
        }
        fn set_transform(&mut self, _guid: u32, _frame: &WeaponFrame) -> Result<(), String> {
            panic!("FUN_00531CC0 never reaches SetTransform")
        }
        fn write_scene_row(&mut self, guid: u32, pos: [f32; 3], quat: [i16; 4]) -> Result<bool, String> {
            if guid != self.key {
                // a tracer round's links (FUN_00530200): their SceneObject rows are the capture's, which G23
                // writes without logging; every such row in G23 has one (no crash at 0x005302D8)
                assert!(self.fake.is_some(), "G23's non-tracer rows place no links");
                return Ok(true);
            }
            let q =|a: i16, b: i16| u32::from(a as u16) | (u32::from(b as u16) << 16);
            let so = [pos[0].to_bits(), pos[1].to_bits(), pos[2].to_bits(), q(quat[0], quat[1]), q(quat[2], quat[3])];
            self.place = Some(self.calls.len());
            let entry = self.place_entry(&so);
            self.calls.push(entry);
            // G23 logs the tracer row after each place of a round with one (its frame A is written first)
            if let Some(row) = self.fake {
                self.calls.push(fake_entry(&row));
            }
            Ok(true)
        }
        fn scene_record(&self, guid: u32) -> Result<Option<SceneRecord>, String> {
            if guid != self.key {
                // the links' RuntimeSceneObject rows: FUN_006496B0 on the capture's 0x00DF9C90, where only the
                // hero 0x40005398 has one (ws-weapons15)
                assert!(self.fake.is_some(), "G23's non-tracer rows place no links");
                return Ok(None);
            }
            Ok(self.rso.map(|instance| SceneRecord { frame: self.record_frame(), instance }))
        }
        fn set_scene_record(&mut self, guid: u32, frame: &WeaponFrame) -> Result<(), String> {
            assert_eq!(guid, self.key);
            self.rso_frame = Some(*frame);
            self.refresh_place();
            Ok(())
        }
        fn instance_countdown(&mut self, instance: u32) -> Result<(), String> {
            assert_eq!(Some(instance), self.rso);
            self.inst_count = self.inst_count.wrapping_sub(1);
            self.refresh_place();
            Ok(())
        }
        fn fake_row(&self, guid: u32) -> Result<Option<FakeProjectileRow>, String> {
            assert_eq!(guid, self.key);
            Ok(self.fake)
        }
        /// The insert (no row yet) logs its row as G23's `F` does.
        fn set_fake_row(&mut self, guid: u32, row: &FakeProjectileRow) -> Result<bool, String> {
            assert_eq!(guid, self.key);
            let new = self.fake.is_none();
            if new {
                let bytes: String = fake_words(row).iter().flat_map(|w| w.to_le_bytes()).map(|b| format!("{b:02x}")).collect();
                self.calls.push(format!("F:{bytes}"));
            }
            self.fake = Some(*row);
            Ok(new)
        }
        fn remove_fake_row(&mut self, _guid: u32) -> Result<(), String> {
            panic!("FUN_00531CC0 removes no row")
        }
    }

    /// A RuntimeFakeProjectile row's 17 words in the exe's layout.
    fn fake_words(r: &FakeProjectileRow) -> Vec<u32> {
        let frame = |f: &WeaponFrame| [f.pos[0].to_bits(), f.pos[1].to_bits(), f.pos[2].to_bits(), f.stamp, f.quat[0].to_bits(), f.quat[1].to_bits(), f.quat[2].to_bits(), f.quat[3].to_bits()];
        let mut w = vec![r.range.to_bits()];
        w.extend(frame(&r.placed));
        w.extend(frame(&r.recorded));
        w
    }

    /// G23's `T` entry: the row's 17 words.
    fn fake_entry(r: &FakeProjectileRow) -> String {
        format!("T:{}", fake_words(r).iter().map(|w| format!("0x{w:08X}")).collect::<Vec<_>>().join(","))
    }

    impl InitHost {
        fn record_frame(&self) -> WeaponFrame {
            self.rso_frame.unwrap_or_else(|| frame(&[0; 8]))
        }

        fn refresh_place(&mut self) {
            let i = self.place.expect("a RuntimeSceneObject write before the SceneObject row's");
            let so: Vec<u32> = self.calls[i][2..].split(':').next().unwrap().split(',').map(hex).collect();
            self.calls[i] = self.place_entry(&so.try_into().unwrap());
        }
    }

    impl RoundHost for InitHost {
        fn physical_link_row(&self, _guid: u32) -> Result<bool, String> {
            Ok(false)
        }
        fn prop_physics_row(&self, _guid: u32) -> Result<bool, String> {
            Ok(false)
        }
        fn model_name_row(&self, guid: u32) -> Result<Option<u32>, String> {
            Ok((guid == self.template).then_some(1))
        }
        fn projectile_physics_row(&self, guid: u32) -> Result<Option<ProjectilePhysics>, String> {
            Ok(if guid == self.key { self.pp } else { None })
        }
        fn hibernation_row(&self, guid: u32) -> Result<Option<u16>, String> {
            Ok(if guid == self.key { self.hc } else { None })
        }
        fn flight_noise_row(&self, guid: u32) -> Result<Option<FlightNoise>, String> {
            Ok(if guid == self.key { self.noise } else { None })
        }
        fn controller_velocity_row(&self, guid: u32) -> Result<Option<ControllerVelocity>, String> {
            Ok(if guid == self.key { self.cv } else { None })
        }
        fn damage_key_row(&self, _guid: u32) -> Result<Option<u32>, String> {
            panic!("G23 runs FUN_00531CC0 only")
        }
        fn modifier_key_row(&self, _guid: u32) -> Result<Option<u32>, String> {
            panic!("G23 runs FUN_00531CC0 only")
        }
        fn scene_object(&self, guid: u32) -> Result<Option<SceneObjectRow>, String> {
            if let Some(&template) = self.templates.get(&guid) {
                return Ok(Some(SceneObjectRow { template, state: 0 }));
            }
            Ok((self.template != 0 && guid == self.key).then_some(SceneObjectRow { template: self.template, state: 0 }))
        }
        fn spawn(&mut self, _template: u32, _xf: &WeaponFrame) -> Result<u32, String> {
            Ok(self.key)
        }
        fn place(&mut self, _guid: u32, _xf: &WeaponFrame) -> Result<(), String> {
            panic!("a new round is not relaunched")
        }
        fn activate(&mut self, _guid: u32) -> Result<(), String> {
            panic!("a new round is not relaunched")
        }
        fn mark_sound(&mut self, _guid: u32) -> Result<(), String> {
            panic!("a new round is not relaunched")
        }
        fn mark_scene(&mut self, guid: u32) -> Result<(), String> {
            assert_eq!(guid, self.key);
            self.scene_1a |= 2;
            Ok(())
        }
        fn model_test(&mut self, guid: u32) -> Result<(bool, bool), String> {
            assert_eq!(guid, self.key);
            self.calls.push("Q".into());
            Ok(self.model)
        }
        fn body_velocity(&mut self, guid: u32) -> Result<Option<[f32; 3]>, String> {
            assert_eq!(guid, self.shooter);
            Ok(self.shooter_body)
        }
        fn set_body_velocity(&mut self, guid: u32, v: [f32; 3]) -> Result<bool, String> {
            assert_eq!(guid, self.key);
            if self.key_body {
                self.calls.push(format!("V:0x{:08X},0x{:08X},0x{:08X}", v[0].to_bits(), v[1].to_bits(), v[2].to_bits()));
            }
            Ok(self.key_body)
        }
        fn player_aim(&self, _player: u32) -> Result<Option<([f32; 3], [f32; 3])>, String> {
            Ok(self.player)
        }
        fn owner_stance(&mut self, guid: u32) -> Result<Option<u32>, String> {
            assert_eq!(guid, self.owner);
            Ok(self.owner_word)
        }
        fn random_vector(&mut self) -> Result<[f32; 3], String> {
            Ok(self.random)
        }
        fn row_added(&mut self, guid: u32, id: i16) -> Result<(), String> {
            if self.notify {
                self.calls.push(format!("X:0x{guid:08X}:{id}"));
            }
            Ok(())
        }
        fn weapon_row(&self, _weapon: u32) -> Result<Option<(u32, u32)>, String> {
            Ok(self.weapon)
        }
        fn association_row(&self, guid: u32) -> Result<Option<u32>, String> {
            Ok(self.assoc_rows.get(&guid).copied())
        }
        fn instance_acquire(&mut self, _key: u32) -> Result<u32, String> {
            panic!("G23 runs FUN_00531CC0 only")
        }
        fn instance_park(&mut self, _instance: u32) -> Result<(), String> {
            panic!("G23 runs FUN_00531CC0 only")
        }
        fn instance_drop(&mut self, _key: u32, _instance: u32) -> Result<(), String> {
            panic!("G23 runs FUN_00531CC0 only")
        }
        fn instance_free(&mut self, _instance: u32) -> Result<(), String> {
            panic!("G23 runs FUN_00531CC0 only")
        }
        fn queue_delete(&mut self, _guid: u32) {
            panic!("G23 runs FUN_00531CC0 only")
        }
        fn delete_queue(&mut self) -> &mut DeleteQueue {
            panic!("G23 runs FUN_00531CC0 only")
        }
        fn deactivate(&mut self, _world: &mut World, _guid: u32) -> Result<Vec<i16>, String> {
            panic!("G23 runs FUN_00531CC0 only")
        }
        fn row_removed(&mut self, _guid: u32, _id: i16) -> Result<(), String> {
            panic!("G23 runs FUN_00531CC0 only")
        }
        fn unmark_sound(&mut self, _guid: u32) -> Result<(), String> {
            panic!("G23 runs FUN_00531CC0 only")
        }
        fn delete_check(&mut self, _guid: u32, _b4: u8, _b6: u8, _b5: u8) -> Result<bool, String> {
            panic!("G23 runs FUN_00531CC0 only")
        }
        fn id_row(&self, _guid: u32) -> Result<bool, String> {
            panic!("G23 runs FUN_00531CC0 only")
        }
        fn delete_listeners(&mut self, _guid: u32) -> Result<(), String> {
            panic!("G23 runs FUN_00531CC0 only")
        }
        fn set_deleting(&mut self, _on: bool) {
            panic!("G23 runs FUN_00531CC0 only")
        }
        fn delete_notify(&mut self, _world: &mut World, _guid: u32, _b7: u8, _b4: u8, _b6: u8, _b5: u8) -> Result<Vec<i16>, String> {
            panic!("G23 runs FUN_00531CC0 only")
        }
        fn queue_freed(&mut self, _record: &DeleteRecord) -> Result<(), String> {
            panic!("G23 runs FUN_00531CC0 only")
        }
    }

    /// Gate G23: [`init_round`] against `FUN_00531CC0` run from the exe's bytes from its entry to its return
    /// on the mid-mission capture (`gen_g23_round_init.py`): the spawn flag bits, the hero word, the parity,
    /// the speed, the physical projectile, the aim converge, the pre-advance, the FlightNoise row, the
    /// association, the below-water kill and the links. The place `FUN_0052FDD0` runs from the bytes there and
    /// [`place_flight`] runs here, through the SceneHost methods: each place's `D` entry is the SceneObject row,
    /// the RuntimeSceneObject frame and the instance counter it leaves. The record, the parity, the SceneObject
    /// byte, the host calls in order, the RuntimeFlightNoise and RuntimeOwnerGuid rows and every crash match. A
    /// tracer round's RuntimeFakeProjectile row matches as inserted (`F`, `FUN_00532DE0` and `FUN_0064A600`
    /// run from the bytes on MM's container), after each place (`T`) and at the return (`T`): the place's
    /// tracer branch `0x0052FDE2`, `FUN_0052FFF0`'s `0x00530005` and the pre-advance's pose fetch `0x0052FE8E`.
    /// The row's `+0x40` at the insert and RuntimeFlightNoise `+0x1D`–`+0x1F` are the exe's stack bytes
    /// (catalogued) and are counted, not compared.
    #[test]
    fn init_round_matches_fun_00531cc0() {
        let mut links = RuntimePhysicalLinks::new();
        let (mut rec0, mut cv0, mut fn0, mut scenes) = ("", "", "", Vec::new());
        let (mut assoc_rows, mut templates) = (BTreeMap::new(), BTreeMap::new());
        let mut inst_count = None;
        for line in G23.lines().filter(|l| l.starts_with('#')) {
            let c: Vec<&str> = line.split('\t').collect();
            match c[0] {
                "#inst" => inst_count = Some(c[2].parse::<u32>().unwrap()),
                "#links" => {
                    for a in words_of(c[2]) {
                        links.insert(hex(c[1]), a, a, mercs2_core::LinkRecord::attached_at(0, a));
                    }
                }
                "#rec" => rec0 = c[1],
                "#cv" => cv0 = c[1],
                "#fn" => fn0 = c[1],
                "#scene" => scenes.push(words_of(c[2])),
                "#assoc" => {
                    if c[2] != "-" {
                        assoc_rows.insert(hex(c[1]), hex(c[2]));
                    }
                }
                "#tmpl" => {
                    templates.insert(hex(c[1]), hex(c[2]));
                }
                k => panic!("G23: unknown row kind {k}"),
            }
        }
        let or = |s: &'static str, d: &'static str| if s == "*" { d } else { s };
        let (mut rows, mut crashes, mut tracers, mut placed, mut stack_tails) = (0, 0, 0, 0, BTreeMap::new());
        let mut fake_tails = BTreeMap::new();
        for line in G23.lines().filter(|l| l.starts_with("c\t")) {
            let c: Vec<&str> = line.split('\t').collect();
            let key = hex(c[1]);
            let p = words_of(c[2]);
            let params = RoundParams {
                overshoot: f32::from_bits(p[0]),
                speed: f32::from_bits(p[1]),
                shooter: p[2],
                owner: p[3],
                weapon: p[4],
                player: p[5],
                template: p[6],
                flags: p[7],
            };
            let opt = |s: &str| (s != "-").then(|| words_of(s));
            let model: Vec<&str> = c[7].split(',').collect();
            let weapon: Vec<&str> = c[17].split(',').collect();
            let mut host = InitHost {
                key,
                scene: scenes[c[5].parse::<usize>().unwrap()].clone(),
                rso: (c[6] != "-").then(|| hex(c[6])),
                model: (model[0] == "1", model[1] == "1"),
                cv: opt(or(c[8], cv0)).map(|w| {
                    let f = |i: usize| f32::from_bits(w[i]);
                    ControllerVelocity { min_velocity: f(0), max_velocity: f(1), velocity: f(2), accel: f(3), accel_time: f(4), human_boost: f(5) }
                }),
                shooter: params.shooter,
                shooter_body: opt(c[9]).map(|w| vec3(&w)),
                key_body: c[10] == "1",
                owner: params.owner,
                owner_word: (c[11] != "-").then(|| hex(c[11])),
                player: opt(c[12]).map(|w| (vec3(&w[..3]), vec3(&w[3..]))),
                noise: opt(or(c[13], fn0)).map(|w| FlightNoise {
                    angles: vec3(&w),
                    damping: f32::from_bits(w[3]),
                    crouch_modifier: f32::from_bits(w[4]),
                    self_correcting: w[5],
                }),
                random: vec3(&words_of(c[14])),
                notify: c[16] == "1",
                weapon: (weapon[0] != "-").then(|| (hex(weapon[0]), hex(weapon[1]))),
                assoc_rows: assoc_rows.clone(),
                templates: templates.clone(),
                inst_count: inst_count.expect("G23 has an '#inst' row"),
                ..InitHost::default()
            };
            let mut world = World::new();
            let mut state = FlightState::default();
            state.spawn.parity = c[4].parse().unwrap();
            let rec_in = full_record(or(c[3], rec0));
            let e = world.spawn((rec_in,));
            state.table.insert(key, e);
            let exists: Vec<&str> = c[15].split(',').collect();
            if exists[0] == "1" {
                world.insert_one(e, RuntimeFlightNoise { offset: [9.0; 3], amplitude: [9.0; 3], rate: 9.0, mode: 9 }).unwrap();
            }
            if exists[1] == "1" {
                world.insert_one(e, RuntimeOwnerGuid(0x1234_5678)).unwrap();
            }
            let water = (c[18] != "-").then(|| f32::from_bits(hex(c[18])));
            let mut wlog = Vec::new();
            let got = init_round(&mut world, &mut state, &mut host, &std::cell::RefCell::new(links.clone()), &mut |pt: [f32; 3], flag: u8| {
                wlog.push(format!("W:0x{:08X},0x{:08X},0x{:08X}:{flag}", pt[0].to_bits(), pt[1].to_bits(), pt[2].to_bits()));
                (water.is_some(), water)
            }, key, &params);
            let rec = *world.get::<&RuntimeProjectile>(e).unwrap();
            let exe_calls: Vec<&str> = if c[23] == "-" { Vec::new() } else { c[23].split('|').collect() };
            rows += 1;
            tracers += usize::from(exe_calls.iter().any(|s| s.starts_with('F')));
            if let Some(at) = c[19].strip_prefix("crash:") {
                let err = got.expect_err(line);
                assert!(err.contains(at), "{line}: {err}");
                crashes += 1;
                continue;
            }
            assert_eq!(c[19], "ok", "{line}");
            got.unwrap_or_else(|err| panic!("{line}: {err}"));
            let mut exe_rec = full_words(&rec_in);
            for d in c[20].split(',').filter(|d| *d != "=") {
                let (i, w) = d.split_once(':').unwrap();
                exe_rec[i.parse::<usize>().unwrap()] = hex(w);
            }
            assert_eq!(full_words(&rec), exe_rec, "{line}: the record");
            assert_eq!(state.spawn.parity.to_string(), c[21], "{line}: the parity");
            assert_eq!(format!("0x{:02X}", host.scene_1a), c[22], "{line}: SceneObject +0x1A");
            // the waterline query is the last call; then G23's last T, the tracer row at the return
            let mut port = host.calls.clone();
            port.extend(wlog);
            port.extend(host.fake.as_ref().map(fake_entry));
            // the inserted tracer row's last word is CC0's stack dword after the look-at matrix (the 0xA5
            // fill): counted, not compared; record_write overwrites it before anything reads it
            // (frame B's rotation w), so the aim place's T (before record_write) carries it too
            let mut exe: Vec<String> = exe_calls.iter().filter(|s| !s.starts_with(['J', 'N', 'O'])).map(|s| s.to_string()).collect();
            let mut tail = None;
            for (s, p) in exe.iter_mut().zip(port.iter_mut()) {
                if s.starts_with('F') {
                    let t = s.split_off(s.len() - 8);
                    *fake_tails.entry(t.clone()).or_insert(0) += 1;
                    p.truncate(p.len().saturating_sub(8));
                    tail = Some(format!(",0x{}", t.to_uppercase()));
                } else if s.starts_with('T') {
                    if let Some(t) = tail.take() {
                        let cut = s.strip_suffix(t.as_str()).unwrap_or_else(|| panic!("{line}: the first T after the F keeps the stack dword")).len();
                        s.truncate(cut);
                        p.truncate(cut);
                    }
                }
            }
            assert_eq!(port, exe, "{line}: calls");
            placed += exe.iter().filter(|s| s.starts_with('D')).count();
            // the inserted rows
            let n: Vec<&str> = exe_calls.iter().filter(|s| s.starts_with('N')).copied().collect();
            match (n.as_slice(), world.get::<&RuntimeFlightNoise>(e).ok().map(|r| *r)) {
                ([], Some(r)) => assert_eq!(exists[0], "1", "{line}: {r:?}"),
                ([], None) => {}
                ([s], Some(r)) => {
                    let bytes = s.split(':').nth(2).unwrap();
                    let mut port = Vec::new();
                    for v in r.offset.iter().chain(&r.amplitude).chain([&r.rate]) {
                        port.extend(v.to_le_bytes());
                    }
                    port.push(r.mode);
                    let hexed: String = port.iter().map(|b| format!("{b:02x}")).collect();
                    assert_eq!(hexed, bytes[..58], "{line}: RuntimeFlightNoise");
                    *stack_tails.entry(bytes[58..].to_string()).or_insert(0) += 1;
                }
                (n, r) => panic!("{line}: exe {n:?}, port {r:?}"),
            }
            let o: Vec<&str> = exe_calls.iter().filter(|s| s.starts_with('O')).copied().collect();
            assert_eq!(o.len(), 1, "{line}");
            assert_eq!(o[0].split(':').nth(2).unwrap(), format!("0x{:08X}", world.get::<&RuntimeOwnerGuid>(e).unwrap().0), "{line}: RuntimeOwnerGuid");
        }
        assert_eq!((rows, crashes, tracers, placed), (1757, 149, 96, 296), "G23 rows, crashes, tracers, FUN_0052FDD0 calls");
        assert_eq!(fake_tails, [("a5a5a5a5".to_string(), 88)].into(), "RuntimeFakeProjectile +0x40 at the insert");
        // the 0xA5 fill, or the upper bytes of a quaternion w an earlier frame read left at [esp+0x48]
        // ("7f683f": the tracer rows' aimed frame, w 0x3F687F32)
        let tails = [("00003f", 8), ("00803f", 8), ("04353f", 16), ("7f683f", 8), ("a5a5a5", 538), ("cc4c3f", 82), ("cccc3e", 8)];
        assert_eq!(stack_tails, tails.map(|(t, n)| (t.to_string(), n)).into(), "RuntimeFlightNoise +0x1D..+0x1F");
    }

    /// A pooled spawn reaches [`init_round`] through the spawn: the record flies at ControllerVelocity ×
    /// HumanBoost for a hero round and carries its shooter.
    #[test]
    fn a_spawned_round_is_initialised() {
        let key = 0x4004_B001;
        let mut host = InitHost {
            key,
            template: 0x8000_569F,
            pp: Some(pp(0)),
            hc: Some(300),
            scene: XF.to_vec(),
            cv: Some(ControllerVelocity { min_velocity: 0.0, max_velocity: 300.0, velocity: 36.0, accel: 0.0, accel_time: 0.0, human_boost: 8.0 }),
            ..InitHost::default()
        };
        let (mut world, mut state) = (World::new(), FlightState::default());
        let links = std::cell::RefCell::new(RuntimePhysicalLinks::new());
        let mut params = RoundParams { shooter: 0x4000_5398, weapon: 0x4004_A8C0, player: 0x4000_0014, flags: 0x6, ..RoundParams::default() };
        let got = spawn_round(&mut world, &mut state, &mut host, 0x8000_569F, &frame(&XF), &mut params, |w, s, h, k, p| {
            init_round(w, s, h, &links, &mut |_, _| (false, None), k, p)
        })
        .unwrap();
        assert_eq!(got, key);
        let e = state.table.entity(key).unwrap();
        let rec = *world.get::<&RuntimeProjectile>(e).unwrap();
        assert_eq!((rec.speed, rec.ignore, rec.weapon, rec.flags & 0x1001), (288.0, 0x4000_5398, 0x4004_A8C0, 0x1000));
        assert_eq!(world.get::<&RuntimeOwnerGuid>(e).unwrap().0, 0x4000_5398);
        assert_eq!(state.spawn.parity, 1);
    }

    /// The pool tick's and the destroy's host as G24's hooks answer, logging the calls in the generator's form.
    /// The calls the generator reads from memory after the run come last: `F` (the free list's new head) and `W`
    /// (each instance whose `+0x10` word, 0x5A5A before, changed), in address order.
    #[derive(Default)]
    /// G27 uses it too: `check` answers `FUN_004F2980`, `id_rows` are the guids with an id bitset row,
    /// `deleting` is `[0x01175D29]`, and `g27` logs `V` with that byte and `N` with the `ecx` G27's header reads.
    struct PoolHost {
        calls: Vec<String>,
        words: BTreeMap<u32, u16>,
        freed: Option<u32>,
        acquire: u32,
        swept: Vec<i16>,
        sound: bool,
        check: bool,
        id_rows: BTreeSet<u32>,
        deleting: bool,
        g27: Option<u32>,
        /// G28 (the kill handler): the letters its hooks log, `D:` when [`destroy_round`] reaches the round
        /// (its first host call), and the answers its hooks give.
        kill_log: RefCell<Vec<String>>,
        ignore: bool,
        lit: bool,
        human: bool,
        health: Option<[f32; 2]>,
        scene_instance: u32,
        /// The queue [`RoundHost::queue_delete`] writes besides logging `Q`.
        queue: DeleteQueue,
        /// The ids [`RoundHost::delete_notify`]'s second sweep reports (G27 hooks it: none).
        notified: Vec<i16>,
    }

    impl PoolHost {
        fn word(&mut self, instance: u32) -> &mut u16 {
            self.words.entry(instance).or_insert(0x5A5A)
        }

        fn finish(&mut self) -> String {
            if let Some(f) = self.freed {
                self.calls.push(format!("F:0x{f:08X}"));
            }
            for (i, w) in &self.words {
                if *w != 0x5A5A {
                    self.calls.push(format!("W:0x{i:08X}:0x{w:04X}"));
                }
            }
            if self.calls.is_empty() { "-".into() } else { self.calls.join("|") }
        }
    }

    impl SceneHost for PoolHost {
        fn scene_frame(&self, _guid: u32) -> Result<WeaponFrame, String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn set_transform(&mut self, _guid: u32, _frame: &WeaponFrame) -> Result<(), String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn write_scene_row(&mut self, _guid: u32, _pos: [f32; 3], _quat: [i16; 4]) -> Result<bool, String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        /// G28's `FUN_00649C60` answer (logged `A`): the scripted instance, or no RuntimeSceneObject row.
        fn scene_record(&self, _guid: u32) -> Result<Option<SceneRecord>, String> {
            self.kill_log.borrow_mut().push("A".into());
            let frame = WeaponFrame { pos: [0.0; 3], stamp: 0, quat: [0.0; 4] };
            Ok((self.scene_instance != 0).then_some(SceneRecord { frame, instance: self.scene_instance }))
        }
        fn set_scene_record(&mut self, _guid: u32, _frame: &WeaponFrame) -> Result<(), String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn instance_countdown(&mut self, _instance: u32) -> Result<(), String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn fake_row(&self, _guid: u32) -> Result<Option<FakeProjectileRow>, String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn set_fake_row(&mut self, _guid: u32, _row: &FakeProjectileRow) -> Result<bool, String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        /// MM's RuntimeFakeProjectile container holds no row (`[0x017BEDB4]` = 0, ws-weapons17
        /// fake_container.log): the destroy's remove finds none. It is the destroy's first call on a round in
        /// the table, so G28's `D` is logged here.
        fn remove_fake_row(&mut self, guid: u32) -> Result<(), String> {
            self.kill_log.borrow_mut().push(format!("D:0x{guid:08X}"));
            Ok(())
        }
    }

    impl RoundHost for PoolHost {
        fn physical_link_row(&self, _guid: u32) -> Result<bool, String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn prop_physics_row(&self, _guid: u32) -> Result<bool, String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn model_name_row(&self, _guid: u32) -> Result<Option<u32>, String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn projectile_physics_row(&self, _guid: u32) -> Result<Option<ProjectilePhysics>, String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn hibernation_row(&self, _guid: u32) -> Result<Option<u16>, String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn flight_noise_row(&self, _guid: u32) -> Result<Option<FlightNoise>, String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn controller_velocity_row(&self, _guid: u32) -> Result<Option<ControllerVelocity>, String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn damage_key_row(&self, _guid: u32) -> Result<Option<u32>, String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn modifier_key_row(&self, _guid: u32) -> Result<Option<u32>, String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn scene_object(&self, _guid: u32) -> Result<Option<SceneObjectRow>, String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn spawn(&mut self, _template: u32, _xf: &WeaponFrame) -> Result<u32, String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn place(&mut self, _guid: u32, _xf: &WeaponFrame) -> Result<(), String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn activate(&mut self, _guid: u32) -> Result<(), String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn mark_sound(&mut self, _guid: u32) -> Result<(), String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn mark_scene(&mut self, _guid: u32) -> Result<(), String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn model_test(&mut self, _guid: u32) -> Result<(bool, bool), String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn body_velocity(&mut self, _guid: u32) -> Result<Option<[f32; 3]>, String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn set_body_velocity(&mut self, _guid: u32, _v: [f32; 3]) -> Result<bool, String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn player_aim(&self, _player: u32) -> Result<Option<([f32; 3], [f32; 3])>, String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn owner_stance(&mut self, _guid: u32) -> Result<Option<u32>, String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn random_vector(&mut self) -> Result<[f32; 3], String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn row_added(&mut self, _guid: u32, _id: i16) -> Result<(), String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn weapon_row(&self, _weapon: u32) -> Result<Option<(u32, u32)>, String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn association_row(&self, _guid: u32) -> Result<Option<u32>, String> {
            panic!("G24 runs the pool tick and the destroy only")
        }
        fn instance_acquire(&mut self, key: u32) -> Result<u32, String> {
            self.calls.push(format!("A:0x{key:08X}"));
            Ok(self.acquire)
        }
        fn instance_park(&mut self, instance: u32) -> Result<(), String> {
            self.calls.push(format!("P:0x{instance:08X}"));
            *self.word(instance) |= 1;
            Ok(())
        }
        fn instance_drop(&mut self, key: u32, instance: u32) -> Result<(), String> {
            *self.word(instance) &= !1;
            self.calls.push(format!("D:0x{key:08X}:0x{instance:08X}"));
            Ok(())
        }
        fn instance_free(&mut self, instance: u32) -> Result<(), String> {
            assert!(self.freed.replace(instance).is_none(), "one eviction a tick");
            Ok(())
        }
        fn queue_delete(&mut self, guid: u32) {
            self.calls.push(format!("Q:0x{guid:08X}:0x00000000"));
            self.queue.push(DeleteRecord { guid, bytes: [0; 4] });
        }
        fn delete_queue(&mut self) -> &mut DeleteQueue {
            &mut self.queue
        }
        fn deactivate(&mut self, _world: &mut World, guid: u32) -> Result<Vec<i16>, String> {
            match self.g27 {
                Some(_) => self.calls.push(format!("V:0x{guid:08X}:{}", u8::from(self.deleting))),
                None => self.calls.push(format!("V:0x{guid:08X}")),
            }
            Ok(self.swept.clone())
        }
        fn row_removed(&mut self, guid: u32, id: i16) -> Result<(), String> {
            self.calls.push(format!("X:0x{guid:08X}:{id}"));
            Ok(())
        }
        fn unmark_sound(&mut self, guid: u32) -> Result<(), String> {
            if self.sound {
                self.calls.push(format!("S:0x{guid:08X}"));
            }
            Ok(())
        }
        fn delete_check(&mut self, guid: u32, b4: u8, b6: u8, b5: u8) -> Result<bool, String> {
            self.calls.push(format!("C:0x{guid:08X}:{b4}:{b6}:{b5}"));
            Ok(self.check)
        }
        fn id_row(&self, guid: u32) -> Result<bool, String> {
            Ok(self.id_rows.contains(&guid))
        }
        /// The captured table's four listeners, logged `L<i>` as G27's hooks do.
        fn delete_listeners(&mut self, guid: u32) -> Result<(), String> {
            for i in 0..4 {
                self.calls.push(format!("L{i}:0x{guid:08X}"));
            }
            Ok(())
        }
        fn set_deleting(&mut self, on: bool) {
            self.deleting = on;
        }
        fn delete_notify(&mut self, _world: &mut World, guid: u32, b7: u8, b4: u8, b6: u8, b5: u8) -> Result<Vec<i16>, String> {
            let ecx = self.g27.expect("only G27 reaches FUN_006748C0");
            self.calls.push(format!("N:0x{ecx:08X}:0x{guid:08X}:0x{b7:08X}:0x{b4:08X}:0x{b6:08X}:0x{b5:08X}"));
            Ok(self.notified.clone())
        }
        fn queue_freed(&mut self, record: &DeleteRecord) -> Result<(), String> {
            self.calls.push(format!("Q:0x{:08X}:0x{:08X}", record.guid, u32::from_le_bytes(record.bytes)));
            Ok(())
        }
    }

    /// G28's hooks: each logs its letter and gives the row's answer.
    impl KillHost for PoolHost {
        fn kill_ignored(&mut self, _guid: u32) -> Result<bool, String> {
            self.kill_log.borrow_mut().push("I".into());
            Ok(self.ignore)
        }
        fn light_or_flare_row(&self, _guid: u32) -> Result<bool, String> {
            Ok(self.lit)
        }
        fn human_state_row(&self, _guid: u32) -> Result<bool, String> {
            Ok(self.human)
        }
        fn mark_layer(&mut self, _guid: u32) -> Result<(), String> {
            self.kill_log.borrow_mut().push("Y".into());
            Ok(())
        }
        fn health_row(&self, _guid: u32) -> Result<Option<[f32; 2]>, String> {
            Ok(self.health)
        }
        fn set_health(&mut self, _guid: u32, cur: f32) -> Result<(), String> {
            self.health.as_mut().expect("a RuntimeHealth row")[1] = cur;
            Ok(())
        }
        fn kill_nodes(&mut self, _guid: u32, destroy_msgs: bool) -> Result<(), String> {
            self.kill_log.borrow_mut().push(format!("N{}", u8::from(!destroy_msgs)));
            Ok(())
        }
        fn instance_claim(&mut self, instance: u32) -> Result<bool, String> {
            let w = self.word(instance);
            if *w & 1 != 0 {
                return Ok(false);
            }
            *w |= 1;
            Ok(true)
        }
        fn kill_rows(&mut self, _guid: u32) -> Result<(), String> {
            self.kill_log.borrow_mut().push("R".into());
            Ok(())
        }
        fn kill_notify(&mut self, _guid: u32) -> Result<(), String> {
            self.kill_log.borrow_mut().push("F".into());
            Ok(())
        }
        fn kill_links(&mut self, _guid: u32) -> Result<(), String> {
            self.kill_log.borrow_mut().push("L".into());
            Ok(())
        }
        fn spawn_on_death(&mut self, _record: &KillRecord) -> Result<(), String> {
            self.kill_log.borrow_mut().push("O".into());
            Ok(())
        }
        fn on_death_script(&mut self, _guid: u32) -> Result<(), String> {
            self.kill_log.borrow_mut().push("S".into());
            Ok(())
        }
        fn killed_by_player(&mut self, _record: &KillRecord) -> Result<(), String> {
            self.kill_log.borrow_mut().push("K".into());
            Ok(())
        }
        fn kill_human(&mut self, guid: u32) -> Result<(), String> {
            self.kill_log.borrow_mut().push(format!("H:0x{guid:08X}"));
            Ok(())
        }
        fn kill_other(&mut self, _guid: u32) -> Result<(), String> {
            self.kill_log.borrow_mut().push("T".into());
            Ok(())
        }
        fn kill_done(&mut self, r: &KillRecord) -> Result<(), String> {
            self.kill_log.borrow_mut().push(format!("E:0x{:08X}:0x{:08X}:0x{:08X}", r.guid, r.word4, r.word8));
            Ok(())
        }
    }

    /// Gate G28 (`gen_g28_kill.py`): [`kill`] against the kill handler `FUN_005234F0` run from the exe's bytes on
    /// the mid-mission capture, its stretches outside this crate answered or skipped by hooks that log them
    /// ([`KillHost`]'s methods), the round destroy `0x00532910` hooked (G24 runs it). A round (MM's first pool key,
    /// its RuntimeProjectile row from the capture) and a guid with no row, across the round's `0x200`, the
    /// record's `+0x0C` / `+0x0D`, the `FUN_006CD910` answer, no light or flare row / a light row / a flare row
    /// with no instance or its bit 0 clear or set, the HumanStateMachine byte, and seven RuntimeHealth rows around
    /// 0.01 (NaN, a max below 0). The byte, the calls in order (`D` = the round reaches [`destroy_round`]), the
    /// round's flags, the health written and the instance word match.
    #[test]
    fn kill_matches_fun_005234f0() {
        let table = include_str!("../gate_data/weapons/g28_kill.tsv");
        const INSTANCE: u32 = 0x7004_0400;
        let (mut rows, mut destroyed) = (0, 0);
        for line in table.lines().filter(|l| !l.starts_with('#') && !l.starts_with("guid")) {
            let c: Vec<&str> = line.split('\t').collect();
            assert_eq!(c.len(), 16, "{line}");
            let guid = hex(c[0]);
            let (mut world, mut t) = (World::new(), ProjectileTable::default());
            let ent = (c[1] != "-").then(|| {
                let mut r = record(&["0"; 19].join(","));
                r.flags = hex(c[1]);
                let e = world.spawn((r,));
                t.insert(guid, e);
                e
            });
            let mut host = PoolHost {
                ignore: c[4] == "1",
                lit: c[5] != "-",
                human: c[7] == "1",
                health: (c[8] != "-").then(|| [f32::from_bits(hex(c[8])), f32::from_bits(hex(c[9]))]),
                scene_instance: if c[6] == "-" { 0 } else { INSTANCE },
                ..PoolHost::default()
            };
            if c[6] != "-" {
                *host.word(INSTANCE) = 0x5A5A | c[6].parse::<u16>().unwrap();
            }
            let rec = KillRecord { guid, word4: 0x1111_1111, word8: 0x2222_2222, byte_c: c[2].parse().unwrap(), byte_d: c[3].parse().unwrap() };
            let got = kill(&mut world, &mut t, &mut RoundSpawn::default(), &mut host, &rec).unwrap();
            assert_eq!(u8::from(got).to_string(), c[10], "{line}: the byte");
            let calls = if host.kill_log.borrow().is_empty() { "-".to_string() } else { host.kill_log.borrow().join("|") };
            assert_eq!(calls, c[11], "{line}: the calls");
            let flags = ent.map(|e| format!("0x{:08X}", world.get::<&RuntimeProjectile>(e).unwrap().flags));
            assert_eq!(flags.as_deref().unwrap_or("-"), c[12], "{line}: the round's flags");
            let cur = host.health.map(|h| format!("0x{:08X}", h[1].to_bits()));
            assert_eq!(cur.as_deref().unwrap_or("-"), c[13], "{line}: the health written");
            let word = (c[6] != "-").then(|| format!("0x{:04X}", host.words[&INSTANCE]));
            assert_eq!(word.as_deref().unwrap_or("-"), c[14], "{line}: the instance word");
            rows += 1;
            destroyed += usize::from(calls.contains("|D:"));
        }
        assert_eq!((rows, destroyed), (1764, 120), "G28 rows, rounds destroyed");
    }

    /// G10's walk runs: the schedule's callees as the generator hooks them (the check answers 0, the step and the
    /// bounds change nothing), the destroy the port's [`destroy_round`] on `host`.
    struct WalkCalls {
        host: PoolHost,
        spawn: RoundSpawn,
    }

    impl crate::projectile::FlightCalls for WalkCalls {
        fn check(&mut self, _world: &mut World, _e: hecs::Entity, guid: u32) -> Result<bool, String> {
            self.host.calls.push(format!("0x{guid:08X}:C"));
            Ok(false)
        }
        fn bounds(&mut self, _world: &mut World, _e: hecs::Entity, guid: u32) -> Result<(), String> {
            self.host.calls.push(format!("0x{guid:08X}:B"));
            Ok(())
        }
        fn step(&mut self, world: &mut World, e: hecs::Entity, guid: u32, _dt: f32) -> Result<(), String> {
            self.host.calls.push(format!("0x{guid:08X}:S"));
            assert!(world.get::<&RuntimeProjectile>(e).is_ok());
            Ok(())
        }
        fn destroy(&mut self, world: &mut World, table: &mut ProjectileTable, _e: hecs::Entity, guid: u32) -> Result<(), String> {
            self.host.calls.push(format!("0x{guid:08X}:D"));
            destroy_round(world, table, &mut self.spawn, &mut self.host, guid)
        }
    }

    /// Gate G10's walk runs (`gen_g10_schedule.py`, the '#walk' section): [`crate::projectile::schedule`] with
    /// [`destroy_round`] against `FUN_005329E0` with the destroy `0x00532910` → `0x004723C0` run from the bytes
    /// (G24's hooks inside it), on MM's container plus six records inserted by `FUN_0064A600` from the bytes into a
    /// cluster across the wrap (slots 510, 511, 0, 1, 2 and, past MM's record in slot 3, 4). Ten runs destroy
    /// different subsets: the destroy's remove takes the round out of the container during the walk, the cluster's
    /// later entries move back (the walk does not reach one that lands at or before its cursor that frame) or across
    /// the wrap behind the cursor (visited again), with their records. The [`ProjectileTable`] built from the same
    /// inserts holds the same slots; the calls in order (the destroy's row removals and delete queue inside), the
    /// processed count, each inserted key's slot and its `+0x68` after match.
    #[test]
    fn schedule_with_the_destroy_matches_fun_005329e0() {
        let table = include_str!("../gate_data/weapons/g10_schedule.tsv");
        let lines: Vec<&str> = table.lines().collect();
        let mm: Vec<(usize, u32, u32)> = lines
            .iter()
            .filter(|l| l.starts_with("#mm\t"))
            .map(|l| {
                let c: Vec<&str> = l.split('\t').collect();
                (c[1].parse().unwrap(), hex(c[2]), hex(c[3]))
            })
            .collect();
        assert_eq!(mm.len(), 37, "MM's records");
        let ins: Vec<(u32, usize)> = lines
            .iter()
            .filter(|l| l.starts_with("#ins\t"))
            .map(|l| {
                let c: Vec<&str> = l.split('\t').collect();
                (hex(c[1]), c[3].parse().unwrap())
            })
            .collect();
        assert_eq!(ins.len(), 6, "the inserted keys");
        let slot_of = |t: &ProjectileTable, g: u32| (0..t.capacity()).find(|&s| t.slot(s).is_some_and(|(k, _)| k == g));
        let mut runs = 0;
        let mut i = lines.iter().position(|l| l.starts_with("#walk\t")).expect("the walk runs");
        while i < lines.len() && lines[i].starts_with("#walk\t") {
            let head: Vec<&str> = lines[i].split('\t').collect();
            let picked: Vec<u32> = if head[2] == "-" { Vec::new() } else { head[2].split(',').map(hex).collect() };
            let calls_want = lines[i + 2].strip_prefix("c\t").unwrap();
            let after: Vec<&str> = lines[i + 3].strip_prefix("s\t").unwrap().split(',').collect();
            let mut world = World::new();
            let mut t = ProjectileTable::default();
            for &(s, g, f) in &mm {
                let mut r = record(&["0"; 19].join(","));
                r.flags = f;
                let e = world.spawn((r,));
                t.insert(g, e);
                assert_eq!(slot_of(&t, g), Some(s), "MM's 0x{g:08X}");
            }
            for (j, &(g, s)) in ins.iter().enumerate() {
                let mut r = record(&["0"; 19].join(","));
                r.flags = 0xD00 | if picked.contains(&g) { PF_OUT } else { 0 };
                r.dt_acc = 0.25 * (j + 1) as f32;
                let e = world.spawn((r,));
                t.insert(g, e);
                assert_eq!(slot_of(&t, g), Some(s), "the insert of 0x{g:08X}");
            }
            let mut calls = WalkCalls { host: PoolHost::default(), spawn: RoundSpawn::default() };
            let mut parity = 0u8;
            let count = crate::projectile::schedule(&mut world, &mut t, &mut parity, 1.0 / 60.0, &mut calls).unwrap();
            assert_eq!(count.to_string(), head[3], "{}: the count", lines[i]);
            assert_eq!(calls.host.calls.join("|"), calls_want, "{}: the calls", lines[i]);
            for (a, &(g, _)) in after.iter().zip(&ins) {
                let got = match slot_of(&t, g) {
                    Some(s) => {
                        let e = t.slot(s).unwrap().1;
                        format!("0x{g:08X}:{s}:0x{:08X}", world.get::<&RuntimeProjectile>(e).unwrap().dt_acc.to_bits())
                    }
                    None => format!("0x{g:08X}:-:-"),
                };
                assert_eq!(&got, a, "{}: after", lines[i]);
            }
            runs += 1;
            i += 4;
        }
        assert_eq!(runs, 10, "G10 walk runs");
    }

    fn pool_entry(s: &str) -> PoolEntry {
        let f: Vec<&str> = s.split(':').collect();
        assert_eq!(f.len(), 5, "{s}");
        PoolEntry { template: hex(f[0]), key: hex(f[1]), instance: hex(f[2]), flags: hex(f[3]) as u16, age: hex(f[4]) as u16 }
    }

    fn pool_entry_text(e: &PoolEntry) -> String {
        format!("0x{:08X}:0x{:08X}:0x{:08X}:0x{:04X}:0x{:04X}", e.template, e.key, e.instance, e.flags, e.age)
    }

    /// Gate G24 (`gen_g24_round_pool.py`): the pool tick [`RoundPool::tick`] against `FUN_005316B0`, and
    /// [`destroy_round`] with [`RoundPool::release`] against `0x00532910` → `0x004723C0` and `0x00531570` →
    /// `0x0247A0C0`, each run from the exe's bytes on the mid-mission capture with its VM fragments (the counters'
    /// stores of 0) through the interpreter. The tick: every slot it changes, the count and the host calls (the
    /// instances parked, dropped and freed, the deferred delete), on MM's pool and on 108 seeded ones (counts
    /// around [`EVICT_ABOVE`], ages around [`EVICT_AGE`] and the 16-bit ends, every flag shape). The destroy, on
    /// four of MM's pool keys and a key with no record: the counters, the pool entry, the record's flags or its
    /// removal, the RuntimeFlightNoise row and the host calls, across in flight or idle, with or without an
    /// instance, the record flags `0x80`, `0x2000` and `0x10`, the counters at 0 and 1, the RuntimeOwnerGuid bit
    /// and a sound row. The port's RuntimeOwnerGuid goes exactly when the sweep reports id 217; the 'o' rows show
    /// that sweep's remove taking the row and its bit, run from the bytes.
    #[test]
    fn pool_tick_and_destroy_match_the_exe() {
        let table = include_str!("../gate_data/weapons/g24_round_pool.tsv");
        let mut mm = RoundPool::default();
        let mut recs: BTreeMap<u32, Option<u32>> = BTreeMap::new();
        let (mut ticks, mut evicted, mut destroys, mut kept, mut deleted, mut left, mut sweeps) = (0, 0, 0, 0, 0, 0, 0);
        for line in table.lines().skip(1) {
            let c: Vec<&str> = line.split('\t').collect();
            match c[0] {
                "#count" => {
                    mm.count = c[1].parse().unwrap();
                    mm.next_key = hex(c[2]);
                }
                "#pool" => {
                    mm.entries[c[1].parse::<usize>().unwrap()] = pool_entry(&c[2..7].join(":"));
                }
                "#rec" => {
                    recs.insert(hex(c[1]), (c[2] != "-").then(|| hex(c[2])));
                }
                "t" => {
                    ticks += 1;
                    let n: u32 = c[2].parse().unwrap();
                    let mut pool = RoundPool { count: n, ..RoundPool::default() };
                    if c[3] != "-" {
                        for (i, s) in c[3].split(';').enumerate() {
                            pool.entries[i] = pool_entry(s);
                        }
                    }
                    let before = pool.clone();
                    let mut host = PoolHost::default();
                    pool.tick(&mut host).unwrap();
                    let diffs: Vec<String> = (0..POOL_CAP)
                        .filter(|&i| pool.entries[i] != before.entries[i])
                        .map(|i| format!("{i}:{}", pool_entry_text(&pool.entries[i])))
                        .collect();
                    assert_eq!(pool.count.to_string(), c[4], "{line}: the count");
                    assert_eq!(if diffs.is_empty() { "-".into() } else { diffs.join(";") }, c[5], "{line}: the slots");
                    assert_eq!(host.finish(), c[6], "{line}: the calls");
                    evicted += usize::from(pool.count != n);
                }
                "d" => {
                    destroys += 1;
                    let key = hex(c[1]);
                    let mut pool = mm.clone();
                    pool.next_key = hex(c[12]);
                    if c[2] != "-" {
                        let e = &mut pool.entries[c[2].parse::<usize>().unwrap()];
                        e.flags = (e.flags & !1) | c[3].parse::<u16>().unwrap();
                        if c[4] == "0" {
                            e.instance = 0;
                        }
                    }
                    let mut spawn = RoundSpawn { pool, pooled: c[7].parse().unwrap(), unpooled: c[8].parse().unwrap(), parity: 0, deleted: BTreeMap::new() };
                    let (mut world, mut t) = (World::new(), ProjectileTable::default());
                    assert_eq!(recs[&key].is_some(), c[6] != "-", "{line}");
                    let ent = (c[6] != "-").then(|| {
                        let mut r = record(&["0"; 19].join(","));
                        r.flags = hex(c[6]);
                        let e = world.spawn((r, RuntimeOwnerGuid(0x4000_1234)));
                        if c[9] == "1" {
                            world.insert_one(e, RuntimeFlightNoise { offset: [1.0; 3], amplitude: [2.0; 3], rate: 3.0, mode: 1 }).unwrap();
                        }
                        t.insert(key, e);
                        e
                    });
                    let swept: Vec<i16> = if c[10] == "-" { Vec::new() } else { c[10].split(',').map(|s| s.parse().unwrap()).collect() };
                    let mut host = PoolHost { acquire: hex(c[5]), swept: swept.clone(), sound: c[11] == "1", ..PoolHost::default() };
                    destroy_round(&mut world, &mut t, &mut spawn, &mut host, key).unwrap();
                    let calls = host.finish();
                    assert_eq!((spawn.pooled.to_string(), spawn.unpooled.to_string()), (c[13].to_string(), c[14].to_string()), "{line}: the counters");
                    let entry = match c[2] {
                        "-" => "-".to_string(),
                        i => {
                            let e = spawn.pool.entries[i.parse::<usize>().unwrap()];
                            format!("0x{:04X}:0x{:04X}:0x{:08X}", e.flags, e.age, e.instance)
                        }
                    };
                    assert_eq!(entry, c[15], "{line}: the pool entry");
                    let rec = t.entity(key).map(|e| format!("0x{:08X}", world.get::<&RuntimeProjectile>(e).unwrap().flags));
                    assert_eq!(rec.as_deref().unwrap_or("-"), c[16], "{line}: the record");
                    let fn_after = ent.is_some_and(|e| world.get::<&RuntimeFlightNoise>(e).is_ok());
                    assert_eq!(u8::from(fn_after).to_string(), c[17], "{line}: RuntimeFlightNoise");
                    assert_eq!(calls, c[18], "{line}: the calls");
                    if let Some(e) = ent {
                        let returned = calls.contains("V:");
                        let owner_gone = world.get::<&RuntimeOwnerGuid>(e).is_err();
                        assert_eq!(owner_gone, returned && swept.contains(&RUNTIME_OWNER_GUID_ID), "{line}: RuntimeOwnerGuid");
                        assert_eq!(world.get::<&RuntimeProjectile>(e).is_ok(), rec.is_some(), "{line}: the record and the table");
                        let queued = calls.contains(&format!("Q:0x{key:08X}:0x00000000"));
                        assert_eq!(spawn.deleted.get(&key), queued.then_some(&e), "{line}: a deleted round waits for the delete queue's consumer");
                        sweeps += usize::from(owner_gone);
                        match (returned, rec.is_some()) {
                            (true, true) => kept += 1,
                            (false, false) => deleted += 1,
                            (false, true) => left += 1,
                            (true, false) => panic!("{line}: a returned round lost its record"),
                        }
                    }
                }
                "o" => {
                    assert_eq!(&c[2..6], &["1", "1", "0", "0"], "{line}: the sweep's remove takes the RuntimeOwnerGuid row and its bit");
                }
                k => panic!("unknown row kind {k}"),
            }
        }
        assert_eq!((ticks, evicted), (109, 58), "G24 tick rows, evictions");
        assert_eq!((destroys, kept, deleted, left, sweeps), (1553, 768, 392, 392, 384), "G24 destroy rows, returned, deleted, left, OwnerGuid sweeps");
    }

    /// Gate G27 (`gen_g27_delete_record.py`): [`delete_record`] against `FUN_004F2A90` run from the exe's bytes on
    /// the mid-mission capture with its id bitset lookup (`FUN_006496B0` on `0x00DF6D08`) from the bytes and its
    /// callees hooked and logged (`FUN_004F2980` answering the row's check, the four listeners, `FUN_004F6AB0`
    /// with the byte `[0x01175D29]` at the call, `FUN_006748C0`, `FUN_004F2C70`): three guids (MM's first pool key,
    /// the record MM's queue holds, a guid with no row), both answers, eight flag bytes `+7` (0, 4, 8, 0xF, 0x10,
    /// 0x80, 0x84, 0x90) and three byte triples. The result, the calls in order and the byte after match; each
    /// guid is a round [`destroy_round`] deleted, holding its RuntimeOwnerGuid, which goes (and the empty entity
    /// with it) exactly when `FUN_004F6AB0` runs and its sweep reports id 217.
    #[test]
    fn delete_record_matches_fun_004f2a90() {
        let table = include_str!("../gate_data/weapons/g27_delete_record.tsv");
        let head: Vec<&str> = table.lines().next().unwrap().split_whitespace().collect();
        assert_eq!((head[1], head[2]), ("listeners", "4"), "the captured listener count");
        let ecx = hex(head[5]);
        let id_rows: BTreeSet<u32> = table.lines().filter(|l| l.starts_with("#row\t")).filter(|l| l.ends_with("\t1")).map(|l| hex(l.split('\t').nth(1).unwrap())).collect();
        let (mut rows, mut acted, mut owner_gone) = (0, 0, 0);
        for line in table.lines().filter(|l| !l.starts_with('#') && !l.starts_with("guid")) {
            let c: Vec<&str> = line.split('\t').collect();
            assert_eq!(c.len(), 10, "{line}");
            let guid = hex(c[0]);
            let bytes = [c[1].parse().unwrap(), c[2].parse().unwrap(), c[3].parse().unwrap(), hex(c[4]) as u8];
            assert_eq!(id_rows.contains(&guid), c[6] == "1", "{line}: the id bitset row");
            let mut host = PoolHost { check: c[5] == "1", id_rows: id_rows.clone(), swept: vec![RUNTIME_OWNER_GUID_ID], g27: Some(ecx), ..PoolHost::default() };
            let mut world = World::new();
            let e = world.spawn((RuntimeOwnerGuid(0x4000_1234),));
            let mut spawn = RoundSpawn::default();
            spawn.deleted.insert(guid, e);
            let got = delete_record(&mut world, &mut ProjectileTable::default(), &mut spawn, &mut host, &DeleteRecord { guid, bytes }).unwrap();
            assert_eq!(u8::from(got).to_string(), c[7], "{line}: the result");
            assert_eq!(u8::from(host.deleting).to_string(), c[8], "{line}: [0x01175D29] after");
            let calls = host.finish();
            assert_eq!(calls, c[9], "{line}: the calls");
            let swept = calls.contains("|V:");
            assert_eq!(world.contains(e), !swept, "{line}: the round's entity goes with its last row");
            assert_eq!(spawn.deleted.contains_key(&guid), !swept, "{line}: the deleted round's link");
            rows += 1;
            acted += usize::from(got);
            owner_gone += usize::from(swept);
        }
        assert_eq!((rows, acted, owner_gone), (144, 48, 30), "G27 rows, records acted on, RuntimeOwnerGuid sweeps");
    }

    /// A deleted round whose sweep does not report id 217 keeps its RuntimeOwnerGuid and its link, as the exe
    /// keeps the row; one still in the table (the pool tick's eviction) loses only that row.
    #[test]
    fn delete_record_keeps_what_the_sweep_does_not_report() {
        let mut host = PoolHost { check: true, id_rows: [0x4000_0001, 0x4000_0002].into(), g27: Some(0), ..PoolHost::default() };
        let mut world = World::new();
        let e = world.spawn((RuntimeOwnerGuid(7),));
        let mut spawn = RoundSpawn::default();
        spawn.deleted.insert(0x4000_0001, e);
        let rec = DeleteRecord { guid: 0x4000_0001, bytes: [0; 4] };
        assert!(delete_record(&mut world, &mut ProjectileTable::default(), &mut spawn, &mut host, &rec).unwrap());
        assert!(world.get::<&RuntimeOwnerGuid>(e).is_ok() && spawn.deleted.contains_key(&0x4000_0001));
        let mut r = record(&["0"; 19].join(","));
        r.flags = PF_LAUNCHED;
        let pooled = world.spawn((r, RuntimeOwnerGuid(7)));
        let mut table = ProjectileTable::default();
        table.insert(0x4000_0002, pooled);
        host.swept = vec![RUNTIME_OWNER_GUID_ID];
        let rec = DeleteRecord { guid: 0x4000_0002, bytes: [0; 4] };
        assert!(delete_record(&mut world, &mut table, &mut spawn, &mut host, &rec).unwrap());
        assert!(world.get::<&RuntimeOwnerGuid>(pooled).is_err() && world.get::<&RuntimeProjectile>(pooled).is_ok());
        assert_eq!(table.entity(0x4000_0002), Some(pooled), "no id 236 reported: the table entry stays");
    }

    /// A pooled round the pool tick evicts still has its RuntimeProjectile row and table entry: they go when
    /// [`RoundHost::delete_notify`]'s second sweep reports id 236 (`FUN_006748C0` `0x0067588F`–`0x006758EE`), its
    /// RuntimeOwnerGuid when `FUN_004F6AB0`'s sweep reports 217, and the emptied entity with them.
    #[test]
    fn an_evicted_round_goes_when_the_second_sweep_reports_236() {
        let key = 0x4000_0003;
        let mut host = PoolHost {
            check: true,
            id_rows: [key].into(),
            swept: vec![RUNTIME_OWNER_GUID_ID],
            notified: vec![RUNTIME_PROJECTILE_ID],
            g27: Some(0),
            ..PoolHost::default()
        };
        let mut world = World::new();
        let e = world.spawn((record(&["0"; 19].join(",")), RuntimeOwnerGuid(7)));
        let mut table = ProjectileTable::default();
        table.insert(key, e);
        let mut spawn = RoundSpawn::default();
        spawn.pool.count = EVICT_ABOVE + 1;
        for (i, p) in spawn.pool.entries.iter_mut().enumerate().take(spawn.pool.count as usize) {
            *p = PoolEntry { template: 0x8000_0001, key: 0x4000_1000 + i as u32, instance: 0, flags: 0, age: 0 };
        }
        spawn.pool.entries[1] = PoolEntry { template: 0x8000_0001, key, instance: 0, flags: 0, age: EVICT_AGE };
        spawn.pool.tick(&mut host).unwrap();
        assert_eq!(host.queue.records, [(DeleteRecord { guid: key, bytes: [0; 4] }, 1)], "the eviction queues the key");
        consume(&mut world, &mut table, &mut spawn, &mut host).unwrap();
        assert!(!world.contains(e) && table.entity(key).is_none() && host.queue.records.is_empty());
        // Without 236 reported the row and the entry stay (the exe keeps the row).
        let e = world.spawn((record(&["0"; 19].join(",")), RuntimeOwnerGuid(7)));
        table.insert(key, e);
        host.notified.clear();
        host.queue_delete(key);
        consume(&mut world, &mut table, &mut spawn, &mut host).unwrap();
        assert!(world.get::<&RuntimeProjectile>(e).is_ok() && table.entity(key) == Some(e));
    }

    /// G29's queue state: the count, the mask, pending 0 and 1 (as the u32s the generator reads), then the records
    /// (guid:word2:tag) of indices 0..min(count, 8) and, past 8, the last three.
    fn g29_state(q: &DeleteQueue) -> String {
        let n = q.records.len();
        let mut idx: Vec<usize> = (0..n.min(8)).collect();
        if n > 8 {
            idx.extend(8.max(n - 3)..n);
        }
        let recs: Vec<String> = idx
            .iter()
            .map(|&i| {
                let (r, tag) = q.records[i];
                format!("{i}=0x{:08X}:0x{:08X}:0x{tag:04X}", r.guid, u32::from_le_bytes(r.bytes))
            })
            .collect();
        let recs = if recs.is_empty() { "-".to_string() } else { recs.join(",") };
        format!("{n}\t0x{:04X}\t{}\t{}\t{recs}", q.mask, q.pending[0] as u32, q.pending[1] as u32)
    }

    fn g29_record(guid: &str, word2: &str) -> DeleteRecord {
        DeleteRecord { guid: hex(guid), bytes: hex(word2).to_le_bytes() }
    }

    fn the_queue(q: &mut DeleteQueue) -> &mut DeleteQueue {
        q
    }

    /// Gate G29 (`gen_g29_delete_queue.py`): [`DeleteQueue::push`] against `FUN_004F30D0`, and [`consume`]'s loop
    /// with [`DeleteQueue::drain`] and [`DeleteQueue::compact`] against `FUN_004F2BB0`, all run from the exe's bytes
    /// on the mid-mission capture (the drain `0x02461AF0` with its VM-given record base, the compaction
    /// `0x006C74B0`, the second queue `FUN_004F2D10`), `FUN_004F2A90` hooked to log each record it is handed with
    /// the queue at that moment. Twelve scenarios from MM's queue (its one record `{0x4004B0C7, 0x04000000}`):
    /// FIFO order, a second consumer's bit keeping records, tags without the consumer's bit skipped from index 0,
    /// a tag-0 record dropped by another's compaction, the disable byte, pending counts at 0, above the records and
    /// below 0, a record queued during a delivery taken in the same call, and the `0x4000` cap.
    #[test]
    fn delete_queue_matches_fun_004f2bb0() {
        let table = include_str!("../gate_data/weapons/g29_delete_queue.tsv");
        let mut lines = table.lines();
        let init: Vec<&str> = lines.next().unwrap().split('\t').collect();
        assert_eq!(init[..5], ["init", "1", "0x0001", "1", "0"], "MM's queue");
        let mut mm = DeleteQueue::default();
        mm.pending[0] = 1;
        mm.records.push((g29_record("0x4004B0C7", "0x04000000"), 1));
        assert_eq!(g29_state(&mm), init[1..].join("\t"), "MM's queue");
        let mut q = mm.clone();
        let (mut scenarios, mut produced, mut consumed, mut delivered) = (0, 0, 0, 0);
        while let Some(line) = lines.next() {
            let c: Vec<&str> = line.split('\t').collect();
            match (c[0], c.get(1).copied()) {
                ("scenario", _) => {
                    q = mm.clone();
                    scenarios += 1;
                }
                ("op", Some("mask")) => q.mask = c[2].parse().unwrap(),
                ("op", Some("pending")) => q.pending[c[2].parse::<usize>().unwrap()] = c[3].parse::<u32>().unwrap() as i32,
                ("op", Some("disabled")) => q.disabled = c[2] == "1",
                ("op", Some("count")) => q.records.resize(c[2].parse().unwrap(), (DeleteRecord { guid: 0, bytes: [0; 4] }, 0)),
                ("op", Some("produce")) => {
                    q.push(g29_record(c[2], c[3]));
                    assert_eq!(lines.next().unwrap(), format!("state\t{}", g29_state(&q)), "{line}");
                    produced += 1;
                }
                ("op", Some("consume")) => {
                    let mut during = (c.len() > 2).then(|| g29_record(c[2], c[3]));
                    let mut got = Vec::new();
                    drain_each(&mut q, the_queue, |q, r| {
                        got.push("drain\t1".to_string());
                        got.push(format!("record\t0x{:08X}\t0x{:08X}\t{}", r.guid, u32::from_le_bytes(r.bytes), g29_state(q)));
                        if let Some(d) = during.take() {
                            q.push(d);
                        }
                        Ok(())
                    })
                    .unwrap();
                    assert!(during.is_none(), "{line}: the record to queue during a delivery was not queued");
                    // The second queue is not ported (none of its producers is): empty, as in MM.
                    got.extend(["drain\t0".to_string(), "second\t0".to_string(), format!("state\t{}", g29_state(&q))]);
                    for g in got {
                        delivered += usize::from(g.starts_with("record"));
                        assert_eq!(lines.next().unwrap(), g, "{line}");
                    }
                    consumed += 1;
                }
                _ => panic!("unknown line {line}"),
            }
        }
        assert_eq!((scenarios, produced, consumed, delivered), (12, 17, 16, 20), "G29 scenarios, produces, consumes, records delivered");
    }

    /// [`consume`] hands each queued record to [`delete_record`]: a round [`destroy_round`] deleted loses its
    /// RuntimeOwnerGuid (and the emptied entity goes) in the frame's consume, and the queue is empty after.
    #[test]
    fn consume_hands_each_record_to_delete_record() {
        let mut host = PoolHost { check: true, id_rows: [0x4000_0001, 0x4000_0002].into(), swept: vec![RUNTIME_OWNER_GUID_ID], g27: Some(0), ..PoolHost::default() };
        let mut world = World::new();
        let mut table = ProjectileTable::default();
        let mut spawn = RoundSpawn::default();
        let mut rounds = Vec::new();
        for guid in [0x4000_0001, 0x4000_0002] {
            let mut r = record(&["0"; 19].join(","));
            r.flags = PF_LAUNCHED;
            let e = world.spawn((r, RuntimeOwnerGuid(7)));
            table.insert(guid, e);
            destroy_round(&mut world, &mut table, &mut spawn, &mut host, guid).unwrap();
            rounds.push(e);
        }
        assert_eq!(host.queue.records.len(), 2);
        host.calls.clear();
        consume(&mut world, &mut table, &mut spawn, &mut host).unwrap();
        assert!(host.queue.records.is_empty() && host.queue.pending[DELETE_CONSUMER] == 0);
        assert!(rounds.iter().all(|&e| !world.contains(e)) && spawn.deleted.is_empty());
        let order: Vec<&String> = host.calls.iter().filter(|c| c.starts_with("C:")).collect();
        assert_eq!(order, ["C:0x40000001:0:0:0", "C:0x40000002:0:0:0"]);
    }
}
