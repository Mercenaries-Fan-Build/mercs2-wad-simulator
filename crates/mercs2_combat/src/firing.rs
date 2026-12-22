//! Firing pipeline — the `WeaponStatsStandIn` per-tick leaf (code map §2/§9 step 2).
//!
//! A trigger-pull becomes a shot here: fire-rate cooldown, magazine/reload gating, and hitscan-vs-
//! projectile dispatch. This is the reimpl of the pooled RuntimeWeapon update inside `FUN_0051cff0`
//! (the exact SecuROM-virtualised leaf math is confirm-live, code map §8.1; the *structure* —
//! `RateOfFire` delay → `iBulletsPerShot` shots → magazine/`iClipSize`/reload — is faithful).
//!
//! Homing launchers defer the actual missile spawn to [`crate::homing`] (only when the lock FSM reports
//! `Locked`), mirroring the exe's split of firing (`FUN_0051cff0`) from launch (`FUN_0052d120`).

use glam::Vec3;
use hecs::{Entity, World};

use mercs2_core::event::{Event, EventArg, EventBus};
use mercs2_core::PhysicsQuery;

use mercs2_core::random::Lcg;

use mercs2_core::d3dx::{look_at, matrix_to_quaternion, normalize};
use mercs2_core::RtHuman;

use crate::components::{
    HomingState, RuntimeWeapon, RuntimeWeaponProjectile, WeaponFrame, WeaponStatsStandIn, RWP_AUTOMATIC, RWP_HIDE_MAGAZINE, RWP_HUMAN_HELD,
    RWP_SCENE_OBJECT,
};
use crate::projectile::forward;
use crate::round_spawn::{copy_frame, RoundParams};
use mercs2_core::Human;
use crate::events::WEAPON_EVENT;
use crate::impact::Impact;
use crate::stats::FireType;

/// Maximum hitscan range (m). `// CONFIRM-LIVE:` the exe derives this from the weapon/projectile range
/// fields; this is a conventional cap until pinned.
pub const HITSCAN_MAX_RANGE: f32 = 500.0;

/// `0x00B977F8`: the interval below which the scatter does not decay.
const C_1E4: f32 = f32::from_bits(0x38D1_B717);
/// `0x00BBB99C`.
const C_HALF: f32 = 0.5;
/// `0x00B92874`.
const C_TWO: f32 = 2.0;
/// `0x00B9B664`.
const C_ONE: f32 = 1.0;
/// `0x00BEAA2C`: the listings negate with `-0.0 - x`.
const C_NEG_ZERO: f32 = -0.0;
/// `0x00BEAB18`: the degrees-to-radians factor of the cone (`0x3C8EF34D`, not the exact `π/180`).
const C_CONE_DEG: f32 = f32::from_bits(0x3C8E_F34D);
/// `0x00DF5790`: 2π.
const C_TWO_PI: f32 = f32::from_bits(0x40C9_0FDB);

/// `FUN_0051A5C0` (`edi` = the RuntimeWeaponProjectile), every fire tick: the scatter decays by
/// `(ScatterPerShot / interval) · (held ? 0.5 : 2.0) · dt` when the interval is above `1e-4`, then is
/// clamped to `[ScatterMin, ScatterMax]`, or to the aim-mode bounds when the weapon is a player's and
/// `aim_mode` (the owner's RTHuman record `+0x3E` bit 0, looked up at `0x0051A6BA`) is set. No
/// WeaponScatter record: nothing changes (`0x0051A5EC`).
pub fn scatter_decay(rwp: &mut RuntimeWeaponProjectile, dt: f32, trigger_held: bool, is_player: bool, aim_mode: bool) {
    let Some(s) = rwp.scatter else { return };
    if rwp.interval > C_1E4 {
        let rate = if trigger_held { C_HALF } else { C_TWO };
        let x = s.per_shot / rwp.interval;
        let x = x * rate;
        let x = x * dt;
        rwp.scatter_cur = rwp.scatter_cur - x;
    }
    let (lo, hi) = if is_player && aim_mode { (s.aim_mode_min, s.aim_mode_max) } else { (s.min, s.max) };
    let cur = rwp.scatter_cur;
    // `comiss lo, cur; ja` then `comiss cur, hi; jbe` (`0x0051A6F0`–`0x0051A6FE`).
    rwp.scatter_cur = if lo > cur {
        lo
    } else if cur > hi {
        hi
    } else {
        cur
    };
}

/// `FUN_00423E60`: `fld dword; fsin` — the x87 sine of a float, stored by the caller as a float.
fn sin_x87(x: f32) -> f32 {
    (x as f64).sin() as f32
}

/// The CRT double cosine `0x00A74BB2` of a float (`cvtps2pd`, then `cvtsd2ss`).
fn cos_crt(x: f32) -> f32 {
    (x as f64).cos() as f32
}

/// A row-major 4×4 matrix as D3DX lays it out.
type Mat = [f32; 16];

/// `FUN_00822240`: rotation about X, rows (1,0,0,0) (0,c,s,0) (0,−s,c,0) (0,0,0,1).
fn rot_x(a: f32) -> Mat {
    let (s, c) = (sin_x87(a), cos_crt(a));
    [1.0, 0.0, 0.0, 0.0, 0.0, c, s, 0.0, 0.0, -s, c, 0.0, 0.0, 0.0, 0.0, 1.0]
}

/// `FUN_00822170`: the rotation about Y built from a literal 0.0 (`fldz`), rows (c,0,−0−s,0) (0,1,0,0)
/// (s,0,c,0) (0,0,0,1).
fn rot_y_zero() -> Mat {
    let (s, c) = (sin_x87(0.0), cos_crt(0.0));
    [c, 0.0, C_NEG_ZERO - s, 0.0, 0.0, 1.0, 0.0, 0.0, s, 0.0, c, 0.0, 0.0, 0.0, 0.0, 1.0]
}

/// `FUN_008220A0`: rotation about Z, rows (c,s,0,0) (−s,c,0,0) (0,0,1,0) (0,0,0,1).
fn rot_z(a: f32) -> Mat {
    let (s, c) = (sin_x87(a), cos_crt(a));
    [c, s, 0.0, 0.0, -s, c, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]
}

/// `FUN_00822310(tilt, theta)`: `(RotX(tilt) · RotY(0)) · RotZ(theta)` through `D3DXMatrixMultiply`
/// (`0x0096BC94`), then row 3 from `0x01176700` (four zeros in the image).
fn cone_matrix(tilt: f32, theta: f32) -> Mat {
    use mercs2_core::d3dx::matrix_multiply;
    let mut m = matrix_multiply(&matrix_multiply(&rot_x(tilt), &rot_y_zero()), &rot_z(theta));
    m[12..16].copy_from_slice(&[0.0; 4]);
    m
}

/// `FUN_00466010(x, y)`: the CRT wrapper of `pow`. Both floats widen to double (`cvtss2sd` at `0x466016` and
/// `0x46601A`), the double `pow` runs through the import thunk at `0x466020` (`call 0x00A74BA0`), and the result
/// narrows back to float (`cvtsd2ss` at `0x466023`).
#[doc(hidden)]
pub fn crt_pow(x: f32, y: f32) -> f32 {
    ((x as f64).powf(y as f64)) as f32
}

/// `FUN_0051E2B0(muzzle, out)` (`edi` = the RuntimeWeaponProjectile), once per round: two draws of the
/// game's random state `DAT_00DFCBAC` (four steps), `tilt = powf(u_a, CenterBias + 1) · (scatter ·
/// 0x3C8EF34D)`, `theta = u_b · 2π`, the cone's quaternion from [`cone_matrix`], then `out = {muzzle
/// position, out.stamp + 2, muzzle.quat ⊗ cone}` (the product written out at `0x0051E3F0`–`0x0051E4E0`)
/// and the bloom `scatter += ScatterPerShot`. `powf` is `FUN_00466010`: the CRT double `pow` of the two
/// floats, rounded to a float.
pub fn shot_cone(rwp: &mut RuntimeWeaponProjectile, rng: &mut Lcg, muzzle: &WeaponFrame, out: &mut WeaponFrame) {
    let center_bias = rwp.scatter.map_or(0.0, |s| s.center_bias);
    let u_a = rng.next_unit();
    let u_b = rng.next_unit();
    let k = rwp.scatter_cur * C_CONE_DEG;
    let theta = u_b * C_TWO_PI;
    let p = crt_pow(u_a, center_bias + C_ONE);
    let tilt = p * k;
    let [cx, cy, cz, cw] = mercs2_core::d3dx::matrix_to_quaternion(&cone_matrix(tilt, theta));
    let [mx, my, mz, mw] = muzzle.quat;
    out.pos = muzzle.pos;
    out.stamp = out.stamp.wrapping_add(2);
    let ow = ((cw * mw - cx * mx) - cy * my) - cz * mz;
    let ox = ((cx * mw + cw * mx) - cy * mz) + cz * my;
    let oy = ((cy * mw + cx * mz) + cw * my) - cz * mx;
    let oz = ((cw * mz - cx * my) + cz * mw) + cy * mx;
    out.quat = [ox, oy, oz, ow];
    if let Some(s) = rwp.scatter {
        rwp.scatter_cur = s.per_shot + rwp.scatter_cur;
    }
}

/// `FUN_00520D10`: claim the lowest clear bit of the channel byte `[0x0126A504]` (`mask`) and answer `!index` (`-(index + 1)`),
/// the handle `FUN_0051CE40` stores at `+0x1C` of the weapon event registry (`0x0051CE6B`). With the eight bits taken it
/// answers 0 and leaves the byte as it is (`0x00520D2E`).
pub fn claim_channel(mask: &mut u8) -> i32 {
    for index in 0..8 {
        let bit = 1u8 << index;
        if *mask & bit == 0 {
            *mask |= bit;
            return !index;
        }
    }
    0
}

/// `[0x00DFDB5C]` = -1.0: the aim distance the tick passes to TriggerRelease (`0x0051AED8`) and the fourth word
/// of its aim-wait post (`0x0051A970`).
pub const RELEASE_AIM: f32 = -1.0;
/// `0xBA8CA3A8` (`0x0051ABD9`): the owner's model node the tick measures the aim angle from.
pub const OWNER_AIM_NODE: u32 = 0xBA8C_A3A8;
/// The weapon event `FUN_0051E550` posts after a shot (`0x0051EA6C`): `{weapon, 0x2C49ADC9, AmmoTemplate, owner}`.
pub const EVENT_FIRED: u32 = 0x2C49_ADC9;
/// The weapon event TriggerRelease posts when the trigger was held (`0x0051E117`): `{weapon, 0x603E7B14, 0, owner}`.
pub const EVENT_TRIGGER_RELEASED: u32 = 0x603E_7B14;
/// `FUN_0051EEE0`'s post to the owner (`0x0051EF6C`): `{owner, 0xD3D137BC, 1.0, 2.0}` and the byte 1.
pub const EVENT_FIRE_STANCE: u32 = 0xD3D1_37BC;
/// TriggerRelease's post to the owner with the fire delay run out (`0x0051E0D3`): `{owner, 0x169D67C0, 0}`.
pub const EVENT_FIRE_STOPPED: u32 = 0x169D_67C0;
/// The camera message of a player's shot (`0x0051EB4C`), `FUN_004BDC60`.
pub const CAMERA_SHOT: u32 = 0xD2E2_00D7;
/// `[0x00DFCB9C]` = (0, 1, 0): the up the round loop's look-at frame takes (`0x0051E8A1`).
const UP: [f32; 3] = [0.0, 1.0, 0.0];
/// `[0x00BEB6AC]` = -π/4 and `[0x00BEACD8]` = π/4: the tick's clamp of the aim angle (`0x0051AC7C`–`0x0051AC96`).
const AIM_ANGLE_MIN: f32 = f32::from_bits(0xBF49_0FDB);
const AIM_ANGLE_MAX: f32 = f32::from_bits(0x3F49_0FDB);

/// The `RuntimeInventory` (`0x017BF3D8`) words of the weapon owner's record the fire path reads and writes, as
/// keys (0 = none). The caller looks the record up by the owner (`0x0051A7B7`, `0x0051DFD2`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InventoryWords {
    /// `+0x00`: the equipped primary.
    pub primary: u32,
    /// `+0x08`: the vehicle weapon.
    pub vehicle: u32,
    /// `+0x20`: the weapon whose trigger is held or whose reload runs (TriggerPress `0x00694248` sets it,
    /// TriggerRelease clears it).
    pub in_use: u32,
    /// `+0x24`: the pending equip action.
    pub equip_action: u32,
    /// `+0x2C`: the flags (`0x02` swap and `0x04` draw in flight, which stop the tick; `0x08` weapons disabled,
    /// which stops a release).
    pub flags: u32,
}

/// The weapon's RuntimeSceneObject record (`0x00DF9C90`) as the RuntimeWeaponProjectile's handle `+0x00`
/// finds it (`FUN_004350E0`; the record's key is the weapon's).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeaponRecord {
    /// `+0x20`: bit 0 gates the muzzle effects (`0x0051EB80`).
    pub byte_20: u8,
}

/// The records one weapon's fire path reads and writes: the weapon's [`RuntimeWeapon`] and
/// [`RuntimeWeaponProjectile`], and its owner's RuntimeInventory and RTHuman (`0x017BF9C8`) records. The caller
/// looks each up by key (`FUN_005857E0`); `None` is a lookup that found no row.
pub struct FireRecords<'a> {
    pub weapon: &'a mut RuntimeWeapon,
    pub rwp: Option<&'a mut RuntimeWeaponProjectile>,
    pub inventory: Option<&'a mut InventoryWords>,
    pub rt_human: Option<&'a mut RtHuman>,
}

/// The round spawn `FUN_00531850` as the round loop calls it (`0x0051E9F7`): the AmmoTemplate (`eax`), the shot
/// frame, the parameter record and the game's random state `0x00DFCBAC`; the round's key back (0: none). The engine passes
/// [`crate::round_spawn::spawn_round`].
pub type SpawnRound<'s> = dyn FnMut(u32, &WeaponFrame, &mut RoundParams, &mut Lcg) -> Result<u32, String> + 's;
/// [`SpawnRound`] given the world it spawns into ([`fire_pass`]).
pub type WorldSpawnRound<'s> = dyn FnMut(&mut World, u32, &WeaponFrame, &mut RoundParams, &mut Lcg) -> Result<u32, String> + 's;

/// What the fire path calls outside this crate: lookups of other records and the posts it makes, each the exe's
/// call named on its method.
pub trait FireHost {
    /// `FUN_004350E0` on the RuntimeWeaponProjectile's handle `+0x00`: the RuntimeSceneObject record of `weapon`, the
    /// handle key the fire path passes ([`RuntimeWeaponProjectile::handle`], `+0x04`), which is the weapon's own key
    /// except for a mounted gun with neither Equipment nor ModelName (its link owner's).
    fn weapon_record(&self, weapon: u32) -> Result<Option<WeaponRecord>, String>;
    /// The weapon's own frame: its RuntimeSceneObject record's, else its SceneObject row's (`FUN_00665AF0`).
    fn weapon_frame(&self, weapon: u32) -> Result<WeaponFrame, String> {
        Err(format!("weapon 0x{weapon:08X}: FUN_0051A4A0 0x0051A547: this host holds no frame of it"))
    }
    /// `0x00688770` on the model instance of the RuntimeSceneObject record of `weapon` (the handle key, as
    /// [`Self::weapon_record`]; `+0x30`): the node `hash`'s
    /// matrix, D3D row-major, when the lookup answers above 0.
    fn weapon_node(&mut self, weapon: u32, hash: u32) -> Result<Option<[f32; 16]>, String>;
    /// The owner's PhysicsActor row (`0x017BF888`, `0x0051A8D0`): whether it holds an object whose vtable `+0xE0`
    /// answers 1 (`0x0051A8EE`).
    fn owner_actor(&mut self, owner: u32) -> Result<bool, String>;
    /// `FUN_004E0BD0(owner)` not 0: the owner rides in a seat (his RiderLink row, `[0xDF846C]` → `[0xDF844C]`).
    fn owner_seated(&mut self, owner: u32) -> Result<bool, String>;
    /// `0x00521350` on that object, then `0x00688770` on what it answers (`0x0051ABC0`–`0x0051ABDE`): the owner's
    /// node `hash`'s matrix, when the lookup answers above 0.
    fn owner_node(&mut self, owner: u32, hash: u32) -> Result<Option<[f32; 16]>, String>;
    /// `[0x00D1475C]`, which CanFireNow `FUN_0051A710` needs to be 1 (`0x0051A731`).
    fn ordnance_guard(&self) -> u32;
    /// `FUN_006CDAC0`: the count of joined players (`0x0051E6C4`).
    fn current_players(&self) -> Result<u32, String>;
    /// The DamageKey row (`0x017BDF38`) of `template` (`0x0051EFB4`).
    fn damage_key(&self, template: u32) -> Result<Option<u32>, String>;
    /// `FUN_00520DB0`: the weapon event queue `0x01271990`.
    fn post_weapon_event(&mut self, record: [u32; 4]) -> Result<(), String>;
    /// `FUN_00423D10`: the 3-word post (`0x0051E0DF`).
    fn post_owner(&mut self, record: [u32; 3]) -> Result<(), String>;
    /// `FUN_004F2280`: the 4-word post and its byte (`0x0051EF7F`).
    fn post_fire_stance(&mut self, record: [u32; 4], byte: u8) -> Result<(), String>;
    /// `FUN_00520C70`: the ring `0x0126A528` (`0x0051A9A8`).
    fn post_aim_wait(&mut self, record: [u32; 7]) -> Result<(), String>;
    /// `FUN_004BDC60`: the camera message ring (`0x0051EB77`).
    fn post_camera(&mut self, record: [u32; 9]) -> Result<(), String>;
    /// `FUN_00589560` (`eax` = the ammo class, the owner): the owner's fire animation select (`0x0051EFF3`).
    fn fire_animation(&mut self, class: u32, owner: u32) -> Result<(), String>;
    /// `FUN_0052D120(owner, weapon, round)`: HomingLaunched (`0x0051EA0E`).
    fn homing_launched(&mut self, owner: u32, weapon: u32, round: u32) -> Result<(), String>;
    /// The weapon's RuntimeAlternatingFire row (`[0x0245D748]` = `0x017BECA8` in both captures, CanFire `0x0051E1A7`):
    /// its words `+0x04` and `+0x08`, none without a row.
    fn alternating_fire(&self, weapon: u32) -> Result<Option<[u32; 2]>, String>;
    /// `FUN_00520EF0` on CheatInfiniteAmmo `0x00DF9B10` (`0x0051AF0F`, `0x0051DD4F`, `0x0051F584`): whether `owner` has a row.
    fn infinite_ammo(&self, owner: u32) -> Result<bool, String>;
    /// The weapon's WeaponProjectileBase row (`0x017BC778`, own else its template; `[0x0245D774]` = `0x017BC778` in both
    /// captures at `0x004E5C06`): `(iClipSize +0x1C, MaxAmmoReserve +0x1E)`, none without a row.
    fn projectile_base(&self, weapon: u32) -> Result<Option<(u16, u16)>, String>;
    /// `0x00520ED0` (a thunk to the VM slot `0x024E8E80`, `0x0051EBB4`): the weapon template's WeaponEffects record,
    /// none without a row.
    fn weapon_effects(&self, weapon: u32) -> Result<Option<crate::stats::WeaponEffects>, String>;
    /// The muzzle spawn `FUN_006746D0(PTR_01176108, MuzzleFlashTemplate, frame, &handle, 0, 0)` and its link to the
    /// weapon's hardpoint `FUN_00649180(0x00DF9110, ..)` (`0x0051EC1C`–`0x0051EC5F`).
    fn muzzle_flash(&mut self, flash: MuzzleFlash) -> Result<(), String>;
    /// The shell ejection (`0x0051EC64`–`0x0051ED01`): when a view has the weapon nearer than 20 m (`[0x00B9B980]`, the
    /// record's `+0x28` per view), WeaponEffects' shell template is spawned at the frame of its shell hardpoint
    /// (`FUN_006746D0`) and left there: no link follows.
    fn shell_eject(&mut self, weapon: u32, template: u32, frame: [f32; 16]) -> Result<(), String>;
    /// A hand-off to code no stream has ported: one line for it, then the fire path goes on as the caller would see
    /// that code doing nothing.
    fn unported(&mut self, unported: FireUnported, weapon: u32);
}

/// One muzzle flash of a shot (`0x0051EB99`–`0x0051EC5F`): the template spawned at the flash hardpoint's frame and
/// linked to that hardpoint of the weapon.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MuzzleFlash {
    /// The weapon's owner (the link's owner `0x0051EC53`).
    pub owner: u32,
    /// The weapon's key.
    pub weapon: u32,
    /// WeaponEffects `+0x04`, the template spawned.
    pub template: u32,
    /// WeaponEffects `+0x00`, the weapon's node the flash is linked to.
    pub hardpoint: u32,
    /// The hardpoint's matrix when the shot was fired ([`FireHost::weapon_node`]).
    pub frame: [f32; 16],
}

/// A hand-off of the fire path to code no stream has ported (user rule 2026-12-05: an unported system reached at run
/// time is reported, not halted on): the call ends there, as its caller would see that code doing nothing. The caller
/// prints one line for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FireUnported {
    /// The exe address the unported code starts at.
    pub address: u32,
    /// What it is and its owning stream.
    pub what: &'static str,
}

/// `[0x00B9B690]` = 0.0: the most fire delay CanReload accepts (`0x0051F54D`).
const RELOAD_DELAY_MAX: f32 = 0.0;
/// MaxAmmoReserve `0xFFFF`: an infinite reserve (`0x0051DD40`, `0x0051F575`).
const RESERVE_INFINITE: u16 = 0xFFFF;

/// CanReload `0x0051F520(eax = guid)`: guid 0, no RuntimeWeapon row, a weapon that is not a gun, one reloading (`+0x32 & 1`)
/// or one whose fire delay is above 0.0 (`comiss; jbe`: a NaN passes) answers false. Then the WeaponProjectileBase row
/// ([`FireHost::projectile_base`]; none: false): with no reserve (`+0x24` 0), a reserve that is not infinite and an owner
/// without CheatInfiniteAmmo answers false; a clip not below iClipSize or a held trigger (`+0x26 & 0x10`) answers false;
/// an owner inventory with `+0x2C & 0x0C` answers false. True.
pub fn can_reload<H: FireHost + ?Sized>(guid: u32, rw: Option<&RuntimeWeapon>, inventory: Option<&InventoryWords>, host: &H) -> Result<bool, String> {
    if guid == 0 {
        return Ok(false);
    }
    let Some(rw) = rw else { return Ok(false) };
    if rw.flags & 3 != 0 || rw.state & 1 != 0 || rw.fire_delay > RELOAD_DELAY_MAX {
        return Ok(false);
    }
    let Some((clip_size, max_reserve)) = host.projectile_base(guid)? else { return Ok(false) };
    if rw.reserve == 0 && max_reserve != RESERVE_INFINITE && !host.infinite_ammo(rw.owner)? {
        return Ok(false);
    }
    if rw.clip >= clip_size || rw.flags & 0x10 != 0 {
        return Ok(false);
    }
    Ok(!inventory.is_some_and(|i| i.flags & 0x0C != 0))
}

/// `0x0051DD00(eax = guid)`, the on-foot mapper's dry-fire test (`0x0069D9C3`): no WeaponProjectileBase row
/// ([`FireHost::projectile_base`]) or no RuntimeWeapon row answers false; true for an empty clip and reserve, a reserve
/// that is not infinite, an owner without CheatInfiniteAmmo, a fire delay not above 0 (`comiss 0, delay; jb`: a NaN
/// answers false) and no reload in progress (`+0x32 & 1`).
pub fn dry_fire_test<H: FireHost + ?Sized>(guid: u32, rw: Option<&RuntimeWeapon>, host: &H) -> Result<bool, String> {
    if host.projectile_base(guid)?.is_none_or(|(_, r)| r == RESERVE_INFINITE) {
        return Ok(false);
    }
    let Some(rw) = rw else { return Ok(false) };
    if rw.clip > 0 || rw.reserve > 0 || host.infinite_ammo(rw.owner)? {
        return Ok(false);
    }
    Ok(!(0.0 < rw.fire_delay || rw.fire_delay.is_nan()) && rw.state & 1 == 0)
}

/// The dry-fire event's name hash, the second word of the record the body `0x00499680` posts (the hash is stored at
/// `0x0049968E`, the post is pushed and returned from at `0x0049969E`–`0x004996A8`). Not cracked:
/// `docs/data/hash_candidates_by_consumer.tsv` lists it among the uncracked values.
pub const EVENT_DRY_FIRE: u32 = 0x12EB_CA98;

/// `0x0051F4F0(eax = guid)`, the dry fire the on-foot mapper makes on the press (`0x0069D9EC`, result ignored there). It
/// is `jmp [0x0245F5B4]`, which the mid-mission capture resolves to the body `0x00499680`. The body keeps the guid, then
/// posts `{weapon, 0x12EBCA98, 0, 0}` through `0x00520DB0` ([`FireHost::post_weapon_event`]) and returns 1. The body
/// reads no other record: the RuntimeWeapon row is not asked for. Gate G34.
pub fn dry_fire<H: FireHost + ?Sized>(guid: u32, host: &mut H) -> Result<(), String> {
    host.post_weapon_event([guid, EVENT_DRY_FIRE, 0, 0])
}

/// TriggerPress's post when the owner's fire lock is on (`0x006940EF`): `{weapon, 0x1958AD94, 0, owner}`.
pub const EVENT_FIRE_LOCKED: u32 = 0x1958_AD94;
/// TriggerPress's post when the trigger goes down (`0x0069425E`): `{weapon, 0x3A0AB2EF, 0, owner}`.
pub const EVENT_TRIGGER_PRESSED: u32 = 0x3A0A_B2EF;

/// TriggerPress `0x0051DE30(guid, flag)` (`jmp [0x0245E6FC]`, which the mid-mission capture resolves to the body
/// `0x00694080`), on a weapon whose RuntimeWeapon row the caller found (no row answers false, `0x006940A6`):
/// 1. A trigger already held (`+0x26 & 0x10`) answers false.
/// 2. With an owner inventory (`[0x0245FD74]` = `0x017BF3D8`, looked up by `+0x18`): a weapon in use (`+0x20`), a draw in
///    flight (`+0x2C & 4`) or weapons disabled (`& 8`) answer false; the fire lock (`& 0x10`) posts
///    `{weapon, 0x1958AD94, 0, owner}` and answers false.
/// 3. A gun with the fire-single latch (`+0x32 & 8`) answers false; otherwise it sets pressed-this-frame (`+0x32 |= 4`)
///    and, unless its RuntimeWeaponProjectile has flag `0x40` (iRoundsPerReload 0), clears needs-reload (`&= 0xEF`,
///    `0x0069423E`; the row is found through a SecuROM VM fragment and read with no null test: a gun without one is
///    retail's null read, an error here, retail defect catalog 95).
/// 4. The trigger is held (`+0x26 |= 0x10`), the inventory's weapon in use is this one, and
///    `{weapon, 0x3A0AB2EF, 0, owner}` is posted ([`FireHost::post_weapon_event`]). True.
///
/// A thrown weapon (`0x0069416F`): the caller posts the action to its owner, `flag` picks AIGrabGrenade over GrabGrenade
/// (x360 `FUN_82283070`). The trigger weapon's branch (`0x0069413C`) is an error by name, not ported. Type 3 answers false
/// (`0x0069413A`). Gate G31.
pub fn trigger_press<H: FireHost + ?Sized>(rec: FireRecords<'_>, guid: u32, flag: bool, host: &mut H) -> Result<bool, String> {
    let FireRecords { weapon: rw, rwp, inventory, .. } = rec;
    if rw.flags & 0x10 != 0 {
        return Ok(false);
    }
    if let Some(inv) = inventory.as_deref() {
        if inv.in_use != 0 || inv.flags & 4 != 0 || inv.flags & 8 != 0 {
            return Ok(false);
        }
        if inv.flags & 0x10 != 0 {
            host.post_weapon_event([guid, EVENT_FIRE_LOCKED, 0, rw.owner])?;
            return Ok(false);
        }
    }
    match rw.flags & 3 {
        0 => {
            if rw.state & 8 != 0 {
                return Ok(false);
            }
            rw.state |= 4;
            let rwp = rwp.ok_or_else(|| {
                format!("weapon 0x{guid:08X}: TriggerPress 0x0069423E reads the RuntimeWeaponProjectile +0x50 of a gun that has none, which retail reads through null")
            })?;
            if rwp.flags & 0x40 == 0 {
                rw.state &= 0xEF;
            }
        }
        // a person without an owner's key, or one whose throw is on its way (`+0x2C` bit 0), does not press
        1 if rw.owner == 0 || rw.fire_delay.to_bits() & 1 != 0 => return Ok(false),
        1 => {}
        2 => return Err(format!("weapon 0x{guid:08X}: TriggerPress(flag {flag}) 0x0069413C: the trigger weapon's press is not ported")),
        _ => return Ok(false),
    }
    rw.flags |= 0x10;
    if let Some(inv) = inventory {
        inv.in_use = guid;
    }
    host.post_weapon_event([guid, EVENT_TRIGGER_PRESSED, 0, rw.owner])?;
    Ok(true)
}

/// CanFire `0x0051E190(guid)` on the weapon's RuntimeWeapon row (`None`: no row, false), for a gun:
/// 1. guid 0 answers false. A RuntimeAlternatingFire row whose `+0x04` and `+0x08` differ resolves the alternate
///    weapon (relation `0x00DF9160`, RuntimePhysicalLink `0x00DF9110`, `0x0051E1B8`): an error by name, not ported.
/// 2. A clip not above 0 (`cvtsi2ss`), a fire delay above 0 (`comiss`, so a NaN passes) or the magazine dropped
///    (`+0x32 & 0x20`) answers false.
/// 3. The owner's inventory, when it has one: weapons disabled (`+0x2C & 8`), a draw in flight (`& 4`) or another weapon in
///    use (`+0x20`) answer false. True.
///
/// The thrown (`0x0051E216`), trigger (`0x0051E244`) and type-3 (`0x0051E214`) weapons are errors by name (G31 runs guns
/// only).
pub fn can_fire<H: FireHost + ?Sized>(guid: u32, rw: Option<&RuntimeWeapon>, inventory: Option<&InventoryWords>, host: &H) -> Result<bool, String> {
    if guid == 0 {
        return Ok(false);
    }
    if let Some([a, b]) = host.alternating_fire(guid)? {
        if a != b {
            return Err(format!("weapon 0x{guid:08X}: CanFire 0x0051E1B8: the alternating weapon's resolve (relation 0x00DF9160, RuntimePhysicalLink 0x00DF9110) is not ported"));
        }
    }
    let Some(rw) = rw else { return Ok(false) };
    match rw.flags & 3 {
        0 => {
            if 0.0 >= f32::from(rw.clip) || rw.fire_delay > 0.0 || rw.state & 0x20 != 0 {
                return Ok(false);
            }
        }
        1 => return Err(format!("weapon 0x{guid:08X}: CanFire 0x0051E216: the thrown weapon's test is not ported")),
        2 => return Err(format!("weapon 0x{guid:08X}: CanFire 0x0051E244: the trigger weapon's test is not ported")),
        _ => return Err(format!("weapon 0x{guid:08X}: CanFire 0x0051E214: the type-3 weapon's test is not ported")),
    }
    if let Some(inv) = inventory {
        if inv.flags & 8 != 0 || inv.flags & 4 != 0 || (inv.in_use != 0 && inv.in_use != guid) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// `0x0051FE70` (eax = guid, esi = the point): the aim target. guid 0 or no RuntimeWeapon row answers false. The
/// aim-changed bit (`+0x26 & 0x20`) is set when it was set or when any word of the point is not equal (`ucomiss`: an
/// unordered compare counts as changed, `-0.0` equals `0.0`), else cleared; `+0x00..+0x08` take the point through x87
/// `fld` / `fstp` (a signalling NaN is stored quiet). True. Gate G31.
pub fn set_aim_target(guid: u32, rw: Option<&mut RuntimeWeapon>, point: [f32; 3]) -> bool {
    if guid == 0 {
        return false;
    }
    let Some(rw) = rw else { return false };
    let changed = rw.flags & 0x20 != 0 || (0..3).any(|k| rw.aim_target[k] != point[k]);
    rw.flags = (rw.flags & !0x20) | (u8::from(changed) << 5);
    // x87 `fld` of a signalling NaN sets its quiet bit and keeps the payload. Done on the bits: an f32 -> f64 -> f32
    // round trip is folded away by the optimiser (release builds kept the sNaN).
    rw.aim_target = point.map(|v| if v.is_nan() { f32::from_bits(v.to_bits() | 0x0040_0000) } else { v });
    true
}

/// CanFireNow `FUN_0051A710` (`eax` = the RuntimeWeapon): a clip above 0 (`cvtsi2ss` of the word), a fire delay
/// not above 0 (`comiss`, so a NaN passes) and `guard` ([`FireHost::ordnance_guard`]) 1.
pub fn can_fire_now(rw: &RuntimeWeapon, guard: u32) -> bool {
    f32::from(rw.clip) > 0.0 && rw.fire_delay.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) && guard == 1
}

/// `FUN_0051A4A0(out, guid, hash)` (`eax` = the RuntimeWeaponProjectile): the muzzle frame. `hash` 0 takes the
/// RWP's hard point (`+0x34`). The record, model and frame are those of the RWP's handle key (`rwp.handle`, `+0x04`),
/// not of `guid`: a mounted gun with no ModelName row fires through its link owner's model and frame, as retail does
/// by the same handle (`0x00666370`–`0x006663B4`). `guid` names the weapon in errors. With a hard point, the handle's
/// record's model answers the node ([`FireHost::weapon_node`]): its row 3 the position, counter 1, `FUN_008231D0` the
/// rotation, copied into `out` (`FUN_00824790`). A hard point or flag `0x10` on a handle without a record is retail's
/// null read (`0x0051A4E9`, `0x0051A551`; retail defect catalog 86), an error. A hard point the model does not have (the
/// Stinger's) leaves the handle's own frame: the record's under RWP flag `0x10` (`0x0051A547`), else GetTransform's
/// `FUN_00665AF0` with the counter one up (`0x0051A55F`–`0x0051A5AF`) ([`FireHost::weapon_frame`]).
pub fn muzzle_frame<H: FireHost + ?Sized>(rwp: &RuntimeWeaponProjectile, guid: u32, hash: u32, out: &mut WeaponFrame, host: &mut H) -> Result<(), String> {
    let handle = rwp.handle;
    let record = host.weapon_record(handle)?;
    let hash = if hash != 0 { hash } else { rwp.hard_point };
    if hash != 0 {
        if record.is_none() {
            return Err(format!("weapon 0x{guid:08X}: FUN_0051A4A0 0x0051A4E9 reads the model instance of the RuntimeSceneObject record of handle 0x{handle:08X}, which the weapon does not have; retail reads it through null"));
        }
        if let Some(m) = host.weapon_node(handle, hash)? {
            let node = WeaponFrame { pos: [m[12], m[13], m[14]], stamp: 1, quat: matrix_to_quaternion(&m) };
            copy_frame(out, &node);
            return Ok(());
        }
    }
    if rwp.flags & RWP_SCENE_OBJECT != 0 {
        if record.is_none() {
            return Err(format!("weapon 0x{guid:08X}: FUN_0051A4A0 0x0051A551 copies the frame of the RuntimeSceneObject record of handle 0x{handle:08X}, which the weapon does not have; retail reads it through null"));
        }
        copy_frame(out, &host.weapon_frame(handle)?);
        return Ok(());
    }
    let frame = host.weapon_frame(handle)?;
    *out = WeaponFrame { stamp: out.stamp.wrapping_add(1), ..frame };
    Ok(())
}

/// The per-frame fire tick `FUN_0051A740(rw, guid, dt)`, which the weapon driver's head `FUN_0051CF40` calls for
/// every RuntimeWeapon. For a gun (type 0) with an owner:
/// 1. The weapon wants to fire with the trigger held (`+0x26` bit `0x10`) or a wait-for-aim / fire-single latch
///    (`+0x32 & 0x0A`). The pressed-this-frame bit goes; the delay loses `dt`, and stops at 0 unless it wants to fire.
/// 2. The owner's inventory (when it has one) must have no equip pending and no swap or draw in flight, and its
///    weapon in use, else its vehicle weapon, else its primary, must be this weapon or its linked weapon.
/// 3. With no RWP: nothing. A linked weapon (`+0x28`) with an aim cone above 0 copies its parent's aim
///    (`0x0051A850`–`0x0051A8A4`): an error by name, not ported; with a cone not above 0 it does nothing.
/// 4. The human path: a human-held weapon (RWP flag `0x08`) whose owner has an RTHuman record and a PhysicsActor
///    answering 1. With the delay run out and `+0x32 & 0x30` and not reloading it posts the aim-wait record
///    `{weapon, 2, 0, -1.0, 0, 0, 0}` (`FUN_00520C70`), and it clears wait-for-aim.
/// 5. The scatter decays ([`scatter_decay`]).
/// 6. With the aim target changed (`+0x26` bit `0x20`) or wanting to fire, and the aim allowed (RTHuman `+0x3C & 3`
///    is 2, or the owner is no player and sits in a seat, `FUN_004E0BD0`), the change bit goes, the muzzle is taken ([`muzzle_frame`]) and the aim direction is the normalised
///    target − muzzle. The owner's node `0xBA8CA3A8` then gives RTHuman `+0x1C` the angle
///    `asin(normalise(target − node).y)`, clamped to ±π/4.
/// 7. Not wanting to fire: done. A shot needs the aim direction within the cone of the muzzle's forward and
///    RTHuman `+0x3C & 0x20` (not asked of a rider who is no player); else wait-for-aim takes `(+0x3C & 3) == 2`, a negative delay goes to 0 and the tick ends.
/// 8. CanFireNow ([`can_fire_now`]), then [`fire`] with the muzzle of step 6 when it was taken. A fire-single latch
///    is cleared and the trigger released ([`trigger_release`] with -1.0). An empty clip with reserve, or with none and
///    an owner with CheatInfiniteAmmo ([`FireHost::infinite_ammo`], `0x0051AF07`), sets needs-reload; else it is cleared.
///
/// The muzzle frame (`[esp+0x34]`) is written only by step 6. When step 6 does not run, step 7 reads the frame from
/// the stack where the call left nothing (`0x0051AD42`); the port takes it as zeros, which no forward of passes the
/// cone (retail defect catalog 83). A weapon not human-held (`0x0051A8B6`, the roof gun) runs [`mounted_tick`]. A hand-off
/// to unported code, answered as [`FireUnported`] (the tick of the weapon ends there): off the human path (`0x0051A906`).
/// Not ported (G3 runs only a player's human-held gun), each an error by name: the laser special case (type
/// bits `0x0C`), the flare (`0x08`) aim, the RTHuman `+0x28` / `+0x2C` aim offset (`0x0051AB74`) and RWP flag `0x400`
/// (`0x0051AE59`).
pub fn fire_tick<H: FireHost + ?Sized>(
    rec: FireRecords<'_>,
    guid: u32,
    dt: f32,
    rng: &mut Lcg,
    host: &mut H,
    spawn: &mut SpawnRound<'_>,
) -> Result<Option<FireUnported>, String> {
    let FireRecords { weapon: rw, rwp, inventory, rt_human } = rec;
    if rw.flags & 3 != 0 || rw.owner == 0 {
        return Ok(None);
    }
    let wants = rw.flags & 0x10 != 0 || rw.state & 0x0A != 0;
    rw.state &= 0xFB;
    rw.fire_delay -= dt;
    if !wants && 0.0 > rw.fire_delay {
        rw.fire_delay = 0.0;
    }
    if let Some(inv) = inventory.as_deref() {
        if inv.equip_action != 0 || inv.flags & 6 != 0 {
            return Ok(None);
        }
        let slot = if inv.in_use != 0 {
            inv.in_use
        } else if inv.vehicle != 0 {
            inv.vehicle
        } else if inv.primary != 0 && inv.primary == guid {
            inv.primary
        } else {
            return Ok(None);
        };
        if guid != slot && (rw.parent == 0 || rw.parent != slot) {
            return Ok(None);
        }
    }
    let Some(rwp) = rwp else { return Ok(None) };
    let cone = if rw.player != 0 { rwp.cone_player } else { rwp.cone_ai };
    if rw.parent != 0 {
        if cone > 0.0 {
            return Err(format!("weapon 0x{guid:08X}: FUN_0051A740 0x0051A850: the linked weapon 0x{:08X}'s aim copy is not ported", rw.parent));
        }
        return Ok(None);
    }
    if rwp.flags & RWP_HUMAN_HELD == 0 {
        let aim_mode = rt_human.as_deref().is_some_and(|r| r.flags_3e & 1 != 0);
        return mounted_tick(rw, rwp, inventory, MountedTick { guid, dt, wants, cone, aim_mode }, rng, host, spawn).map(|()| None);
    }
    let actor = host.owner_actor(rw.owner)?;
    if rt_human.is_none() || !actor {
        return Ok(Some(FireUnported {
            address: 0x0051_A906,
            what: "the tick of a human-held weapon whose owner has no RTHuman record or no PhysicsActor answering 1",
        }));
    }
    if rw.flags & 0x0C == 0x0C && rw.flags & 0x10 == 0 {
        return Err(format!("weapon 0x{guid:08X}: FUN_0051A740 0x0051A92C: the laser special case is not ported"));
    }
    if 0.0 >= rw.fire_delay && rw.state & 0x30 != 0 && rw.state & 1 == 0 {
        host.post_aim_wait([guid, 2, 0, RELEASE_AIM.to_bits(), 0, 0, 0])?;
    }
    rw.state &= 0xFD;
    let aim_mode = rt_human.as_deref().is_some_and(|r| r.flags_3e & 1 != 0);
    scatter_decay(rwp, dt, rw.flags & 0x10 != 0, rw.player != 0, aim_mode);
    let changed = rw.flags & 0x20 != 0 || wants;
    let rth3c = rt_human.as_deref().map_or(0, |r| r.flags_3c as u8);
    // `0x0051AA0B`..`0x0051AA2E`: the aim stance, or no player and a seat
    let seated = rw.player == 0 && (rth3c & 3 != 2 || wants) && host.owner_seated(rw.owner)?;
    let allowed = rth3c & 3 == 2 || seated;
    let mut muzzle = WeaponFrame { pos: [0.0; 3], stamp: 0, quat: [0.0; 4] };
    let mut have_muzzle = false;
    if changed && allowed {
        rw.flags &= 0xDF;
        muzzle_frame(rwp, guid, 0, &mut muzzle, host)?;
        let d = [rw.aim_target[0] - muzzle.pos[0], rw.aim_target[1] - muzzle.pos[1], rw.aim_target[2] - muzzle.pos[2]];
        rw.aim_dir = normalize(d);
        have_muzzle = true;
        if rw.flags & 0x0C == 0x08 {
            return Err(format!("weapon 0x{guid:08X}: FUN_0051A740 0x0051AAD0: the flare's aim is not ported"));
        }
        let rth = rt_human.ok_or_else(|| format!("weapon 0x{guid:08X}: the human path lost its RTHuman record"))?;
        if rth.words_18[4] != 0.0 || rth.words_18[5] != 0.0 {
            return Err(format!(
                "weapon 0x{guid:08X}: FUN_0051A740 0x0051AB74..0x0051ABB9: the owner's RTHuman +0x28 / +0x2C aim offset ({}, {}) is not ported",
                rth.words_18[4], rth.words_18[5]
            ));
        }
        if let Some(m) = host.owner_node(rw.owner, OWNER_AIM_NODE)? {
            let v = [rw.aim_target[0] - m[12], rw.aim_target[1] - m[13], rw.aim_target[2] - m[14]];
            let a = (f64::from(normalize(v)[1])).asin() as f32;
            // `comiss min, a; ja` then `comiss a, max; jbe`: a NaN stays.
            rth.words_18[1] = a.clamp(AIM_ANGLE_MIN, AIM_ANGLE_MAX);
        }
    }
    if !wants {
        return Ok(None);
    }
    if rw.flags & 0x0C == 0x0C {
        return Err(format!("weapon 0x{guid:08X}: FUN_0051A740 0x0051ACD8: the laser special case is not ported"));
    }
    let f = forward(muzzle.quat);
    let dot = (rw.aim_dir[2] * f[2] + rw.aim_dir[1] * f[1]) + rw.aim_dir[0] * f[0];
    let in_cone = dot > cone;
    // In the cone; and, but for a rider who is no player, RTHuman `+0x3C & 0x20` (`0x0051AD85`..`0x0051ADAD`).
    if !(in_cone && (seated || rth3c & 0x20 != 0)) {
        rw.state = (rw.state & 0xFD) | if rth3c & 3 == 2 { 2 } else { 0 };
        if 0.0 > rw.fire_delay {
            rw.fire_delay = 0.0;
        }
        return Ok(None);
    }
    if !can_fire_now(rw, host.ordnance_guard()) {
        return Ok(None);
    }
    if rwp.flags & 0x0400 != 0 {
        return Err(format!("weapon 0x{guid:08X}: FUN_0051A740 0x0051AE59: RWP flag 0x400 (the 0x772B0B2F lookup) is not ported"));
    }
    fire(rw, Some(&mut *rwp), guid, have_muzzle.then_some(muzzle), rng, host, spawn)?;
    if rw.state & 8 != 0 {
        rw.state &= 0xF7;
        let records = FireRecords { weapon: &mut *rw, rwp: Some(&mut *rwp), inventory, rt_human: None };
        trigger_release(records, guid, RELEASE_AIM, false, host)?;
    }
    // `0x0051AEF9`..`0x0051AF38`.
    let need = if rw.clip > 0 { false } else { rw.reserve > 0 || host.infinite_ammo(rw.owner)? };
    rw.state = (rw.state & 0xEF) | if need { 0x10 } else { 0 };
    Ok(None)
}

/// What [`fire_tick`] hands to [`mounted_tick`]: the weapon's key, the frame's dt, whether the trigger is wanted
/// (`[esp+0x11]`), the aim cone (`[esp+0x20]`) and the owner's aim-stance bit (RTHuman `+0x3E & 1`, false without
/// the record).
struct MountedTick {
    guid: u32,
    dt: f32,
    wants: bool,
    cone: f32,
    aim_mode: bool,
}

/// The rest of `FUN_0051A740` for a weapon whose RuntimeWeaponProjectile `+0x50` bit 3 is clear (a gun that is not
/// human-held: the roof gun of a seat), from the branch `0x0051A8B6` to `0x0051A9B1` on:
/// 1. the scatter decay `0x0051A5C0` (the held trigger, the owner's aim stance);
/// 2. no aim stance and no RTHuman are read: a shot may be aimed when the aim target changed or the trigger is
///    wanted (`0x0051A9DF`) and the cone for the player (`+0x40`) or the AI (`+0x44`) is above 0 (`0x0051AC1B`);
///    the aim-changed bit is cleared, the muzzle frame is taken and `+0x0C` is the unit vector from it to the aim
///    target (`0x0051AA40..0x0051AABD`); the owner's aim angle is not written;
/// 3. no trigger wanted: done (`0x0051ACA2`); the laser special case; no aim-cone test and no RTHuman `+0x3C` test
///    (`0x0051AD37` skips both for a gun that is not human-held);
/// 4. [`can_fire_now`], then [`fire`] with the muzzle of step 2 when it was taken, the fire-single latch released;
///    the tick ends with no needs-reload bookkeeping (`0x0051AEF2`).
///
/// Not ported, an error by name: RWP flag `0x2000` (the linked weapon's record walk, `0x0051ADFF`..`0x0051AE40`) and
/// flag `0x400` (`0x0051AE59`), as for the human path.
fn mounted_tick<H: FireHost + ?Sized>(
    rw: &mut RuntimeWeapon,
    rwp: &mut RuntimeWeaponProjectile,
    inventory: Option<&mut InventoryWords>,
    t: MountedTick,
    rng: &mut Lcg,
    host: &mut H,
    spawn: &mut SpawnRound<'_>,
) -> Result<(), String> {
    let MountedTick { guid, dt, wants, cone, aim_mode } = t;
    scatter_decay(rwp, dt, rw.flags & 0x10 != 0, rw.player != 0, aim_mode);
    let changed = rw.flags & 0x20 != 0 || wants;
    let mut muzzle = WeaponFrame { pos: [0.0; 3], stamp: 0, quat: [0.0; 4] };
    let mut have_muzzle = false;
    if changed && cone > 0.0 {
        rw.flags &= 0xDF;
        muzzle_frame(rwp, guid, 0, &mut muzzle, host)?;
        let d = [rw.aim_target[0] - muzzle.pos[0], rw.aim_target[1] - muzzle.pos[1], rw.aim_target[2] - muzzle.pos[2]];
        rw.aim_dir = normalize(d);
        have_muzzle = true;
        if rw.flags & 0x0C == 0x08 {
            return Err(format!("weapon 0x{guid:08X}: FUN_0051A740 0x0051AAD0: the flare's aim is not ported"));
        }
    }
    if !wants || rw.flags & 0x0C == 0x0C {
        return Ok(());
    }
    if rwp.flags & 0x2000 != 0 {
        return Err(format!("weapon 0x{guid:08X}: FUN_0051A740 0x0051ADFF: RWP flag 0x2000 (the linked weapon's record walk) is not ported"));
    }
    if !can_fire_now(rw, host.ordnance_guard()) {
        return Ok(());
    }
    if rwp.flags & 0x0400 != 0 {
        return Err(format!("weapon 0x{guid:08X}: FUN_0051A740 0x0051AE59: RWP flag 0x400 (the 0x772B0B2F lookup) is not ported"));
    }
    fire(rw, Some(&mut *rwp), guid, have_muzzle.then_some(muzzle), rng, host, spawn)?;
    if rw.state & 8 != 0 {
        rw.state &= 0xF7;
        let records = FireRecords { weapon: &mut *rw, rwp: Some(&mut *rwp), inventory, rt_human: None };
        trigger_release(records, guid, RELEASE_AIM, false, host)?;
    }
    Ok(())
}

/// What the weapon driver's head `FUN_0051CF40` (`0x0051D009`, at the head of `FUN_0051CFF0`) reads from the rest of the
/// game for its fire ticks.
pub struct FirePass<'a> {
    /// The RuntimeWeapon rows (`0x017BEC08`) the head walks, as (entity, key), in the order the caller holds them.
    pub weapons: &'a [(Entity, u32)],
    /// The entity of a key: the weapon owner's (`+0x18`) records.
    pub entity_of: &'a dyn Fn(u32) -> Option<Entity>,
    /// The key of an entity: the owner's RuntimeInventory slots as the exe's words.
    pub key_of: &'a dyn Fn(Entity) -> Option<u32>,
    /// Everything else the fire path calls.
    pub host: &'a mut dyn FireHost,
    /// The game's random state `DAT_00DFCBAC`.
    pub rng: &'a mut Lcg,
}

/// One weapon the fire pass ticked: its key, its owner's key, the owner's RTHuman `+0x3C` stance bits (none without
/// the record) and the hand-off it reached, if any.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FireTicked {
    pub weapon: u32,
    pub owner: u32,
    pub stance: Option<u16>,
    pub unported: Option<FireUnported>,
}

/// A RuntimeInventory slot as the exe's word: 0 when empty, and 0 when its object was deleted, since the delete
/// listeners that clear the slot (`0x6B7720`, `0x6C4EB0`, `0x540460`) are not ported.
pub fn slot_key(e: Option<Entity>, key_of: &dyn Fn(Entity) -> Option<u32>) -> u32 {
    e.map_or(0, |e| {
        key_of(e).unwrap_or_else(|| {
            static REPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                println!("[unported] 0x004F2B44 the delete listeners 0x6B7720, 0x6C4EB0, 0x540460: a RuntimeInventory slot {e:?} names a deleted object; it reads as empty");
            }
            0
        })
    })
}

/// The owner's RuntimeInventory (`0x017BF3D8`) as [`InventoryWords`], its slots as keys ([`slot_key`]).
pub fn inventory_words(inv: &crate::components::RuntimeInventory, key_of: &dyn Fn(Entity) -> Option<u32>) -> Result<InventoryWords, String> {
    let word = |e: Option<Entity>| -> Result<u32, String> { Ok(slot_key(e, key_of)) };
    Ok(InventoryWords {
        primary: word(inv.equipped_primary)?,
        vehicle: word(inv.equipped_vehicle)?,
        in_use: word(inv.weapon_in_use)?,
        equip_action: inv.current_equip_action,
        flags: inv.flags.0,
    })
}

/// Write back what the fire path writes of [`InventoryWords`]: the weapon in use `+0x20` (TriggerPress, TriggerRelease).
pub fn store_in_use(inv: &mut crate::components::RuntimeInventory, words: &InventoryWords, entity_of: &dyn Fn(u32) -> Option<Entity>) -> Result<(), String> {
    inv.weapon_in_use = match words.in_use {
        0 => None,
        k => Some(entity_of(k).ok_or_else(|| format!("the weapon in use 0x{k:08X} has no entity"))?),
    };
    Ok(())
}

/// `FUN_0051CF40`'s fire ticks: [`fire_tick`] for each weapon of `pass.weapons` with `dt`, on copies of its RuntimeWeapon
/// and RuntimeWeaponProjectile rows and of its owner's RuntimeInventory and RTHuman records, written back after it; a
/// row gone from the weapon's entity is skipped as the walk would not find it. Every weapon ticked is appended to
/// `ticked`. `spawn` is the round spawn as [`SpawnRound`], given the world.
pub fn fire_pass(world: &mut World, dt: f32, pass: &mut FirePass<'_>, spawn: &mut WorldSpawnRound<'_>, ticked: &mut Vec<FireTicked>) -> Result<(), String> {
    use crate::components::RuntimeInventory;
    for &(e, key) in pass.weapons {
        let Some(mut rw) = world.get::<&RuntimeWeapon>(e).ok().map(|r| *r) else { continue };
        let mut rwp = world.get::<&RuntimeWeaponProjectile>(e).ok().map(|r| *r);
        let owner = (rw.owner != 0).then(|| (pass.entity_of)(rw.owner)).flatten();
        let mut inv = match owner.and_then(|o| world.get::<&RuntimeInventory>(o).ok().map(|i| (*i).clone())) {
            Some(i) => Some(inventory_words(&i, pass.key_of)?),
            None => None,
        };
        let mut rth = owner.and_then(|o| world.get::<&RtHuman>(o).ok().map(|r| *r));
        let recs = FireRecords { weapon: &mut rw, rwp: rwp.as_mut(), inventory: inv.as_mut(), rt_human: rth.as_mut() };
        let unported = {
            let mut round = |t: u32, xf: &WeaponFrame, p: &mut RoundParams, rng: &mut Lcg| spawn(&mut *world, t, xf, p, rng);
            fire_tick(recs, key, dt, pass.rng, pass.host, &mut round)?
        };
        ticked.push(FireTicked { weapon: key, owner: rw.owner, stance: rth.map(|r| r.flags_3c & 3), unported });
        *world.get::<&mut RuntimeWeapon>(e).map_err(|_| format!("weapon 0x{key:08X}: its RuntimeWeapon went during its fire tick"))? = rw;
        if let Some(p) = rwp {
            *world.get::<&mut RuntimeWeaponProjectile>(e).map_err(|_| format!("weapon 0x{key:08X}: its RWP went during its fire tick"))? = p;
        }
        if let Some(o) = owner {
            if let (Some(words), Ok(mut i)) = (inv, world.get::<&mut RuntimeInventory>(o)) {
                store_in_use(&mut i, &words, pass.entity_of)?;
            }
            if let (Some(r), Ok(mut h)) = (rth, world.get::<&mut RtHuman>(o)) {
                *h = r;
            }
        }
    }
    Ok(())
}

/// `FUN_0051EEE0(guid, rw, rwp, muzzle)` (prologue `jmp [0x02455B5C]`, which the captures resolve to `0x004A0556`:
/// `sub esp, 0x94; jmp 0x0051EEEC`): a gun with no RWP, and the laser special case, answer false. A weapon with an
/// owner posts `{owner, 0xD3D137BC, 1.0, 2.0}` and 1 ([`FireHost::post_fire_stance`]) and selects the owner's fire
/// animation by its ammo class ([`FireHost::fire_animation`]: thrown 3, trigger 4, a gun by its AmmoTemplate's
/// DamageKey: `0x7F010E06` 1, `0xB7F083AA` / `0x5434C7ED` 2, anything else 0). A gun then fires its rounds
/// ([`fire_rounds`]). Thrown (`0x0051F087`) and trigger (`0x0051F019`) weapons are errors by name, not ported.
pub fn fire<H: FireHost + ?Sized>(
    rw: &mut RuntimeWeapon,
    rwp: Option<&mut RuntimeWeaponProjectile>,
    guid: u32,
    muzzle: Option<WeaponFrame>,
    rng: &mut Lcg,
    host: &mut H,
    spawn: &mut SpawnRound<'_>,
) -> Result<bool, String> {
    if guid == 0 || (rw.flags & 3 == 0 && rwp.is_none()) || rw.flags & 0x0C == 0x0C {
        return Ok(false);
    }
    if rw.owner != 0 {
        host.post_fire_stance([rw.owner, EVENT_FIRE_STANCE, 1.0f32.to_bits(), 2.0f32.to_bits()], 1)?;
        let class = match rw.flags & 3 {
            1 => 3,
            2 => 4,
            _ => match rwp.as_deref() {
                None => return Ok(false),
                Some(r) => match host.damage_key(r.ammo_template)? {
                    Some(0x7F01_0E06) => 1,
                    Some(0xB7F0_83AA | 0x5434_C7ED) => 2,
                    _ => 0,
                },
            },
        };
        host.fire_animation(class, rw.owner)?;
    }
    match rw.flags & 3 {
        0 => {
            let rwp = rwp.ok_or_else(|| format!("weapon 0x{guid:08X}: FUN_0051EEE0 lost its RWP"))?;
            fire_rounds(rw, rwp, guid, muzzle, rng, host, spawn)
        }
        1 => Err(format!("weapon 0x{guid:08X}: FUN_0051EEE0 0x0051F087: the thrown weapon's fire is not ported")),
        2 => Err(format!("weapon 0x{guid:08X}: FUN_0051EEE0 0x0051F019: the trigger weapon's fire is not ported")),
        _ => Ok(false),
    }
}

/// `FUN_0051E550(guid, rw, rwp, muzzle, 0)`, the round loop of a human-held gun (RWP flag `0x08`):
/// 1. A fire delay above 0, or a weapon without its RuntimeSceneObject record, answers false.
/// 2. The base frame is `muzzle` (copied, `FUN_00824790`) or [`muzzle_frame`].
/// 3. With an aim cone above 0 (the special case not the flare): the shot frame looks along the aim direction from the
///    base's position (`FUN_005211A0`, up (0, 1, 0)); the base becomes its row 3, counter 1 and its rotation
///    (`FUN_008244D0`), and the shot frame is the base copied over the look-at matrix's bytes (`FUN_00824790`, so its
///    counter is `max(bits of m[3], 1) + 1`).
/// 4. The parameter record ([`RoundParams`]): overshoot and speed 0, shooter and owner the weapon's owner, the weapon,
///    the player; flags bit 1 set and bit 0 FireFromReticle (RWP flag `0x80`).
/// 5. While CanFireNow ([`can_fire_now`]): the tracer bit (flags `0x4`) is set on the hold's first round and on every
///    `iTracerRound`-th; the first round of a hold zeroes the delay; the overshoot is `max(0, −0 − delay)`; the clip
///    loses one and the hold count gains one; then `iBulletsPerShot` times (at least once) the cone
///    ([`shot_cone`]) and the spawn, a round's key going to HomingLaunched and `+0x20`. The delay gains the interval.
///    A weapon that is not Automatic (RWP flag `0x20`) stops after one round. The record carries from round to round,
///    with what the spawn wrote into it.
/// 6. After a round: the weapon event `{weapon, 0x2C49ADC9, AmmoTemplate, owner}`, and a player's camera message
///    `{player, 0, 0xD2E200D7, 1.0, 0, 0, 0, 0, 0}`. True.
///
/// The record's `+0x18` and the flags' bits 8–31 are stack residue retail never writes (`0x0051E8E4`–`0x0051E8F8`);
/// the port takes them as 0 (retail defect catalog 84). A hold count at or above an `iTracerRound` of 0 divides by 0
/// (`idiv` at `0x0051E966`, a crash in retail, catalog 85): an error. Not ported, each an error by name: a weapon not human-held
/// (the linked / alternating head `0x0051E573`, the aim correction `0x0051E79E`, the recoil `0x0051EA87`), the barrel
/// cycle (`0x0051E678`), more than one joined player (`0x0051E6D5`), the copied shot frame of a cone not above 0
/// (`0x0051E8D1`). After the loop the muzzle flash goes to [`FireHost::muzzle_flash`] (`0x0051EB99`) and the shell
/// to [`FireHost::shell_eject`] (`0x0051EC64`); the magazine hide (`0x0051ED10`) is reported through
/// [`FireHost::unported`].
pub fn fire_rounds<H: FireHost + ?Sized>(
    rw: &mut RuntimeWeapon,
    rwp: &mut RuntimeWeaponProjectile,
    guid: u32,
    muzzle: Option<WeaponFrame>,
    rng: &mut Lcg,
    host: &mut H,
    spawn: &mut SpawnRound<'_>,
) -> Result<bool, String> {
    let human = rwp.flags & RWP_HUMAN_HELD != 0;
    if !human && rwp.flags & crate::components::RWP_LINKED != 0 {
        return Err(format!("weapon 0x{guid:08X}: FUN_0051E550 0x0051E573: the linked head of a weapon not human-held is not ported"));
    }
    if rw.fire_delay > 0.0 {
        return Ok(false);
    }
    let Some(record) = host.weapon_record(rwp.handle)? else { return Ok(false) };
    if rwp.barrel_cycle != 0xFF {
        return Err(format!("weapon 0x{guid:08X}: FUN_0051E550 0x0051E678: the barrel cycle is not ported"));
    }
    let mut base = WeaponFrame { pos: [0.0; 3], stamp: 0, quat: [0.0; 4] };
    match muzzle {
        Some(m) => copy_frame(&mut base, &m),
        None => muzzle_frame(rwp, guid, rwp.hard_point, &mut base, host)?,
    }
    let players = host.current_players()?;
    if players > 1 {
        return Err(format!("weapon 0x{guid:08X}: FUN_0051E550 0x0051E6D5: the shot with {players} joined players is not ported"));
    }
    let cone = if rw.player != 0 { rwp.cone_player } else { rwp.cone_ai };
    if 0.0 >= cone || rw.flags & 0x0C == 0x08 {
        return Err(format!("weapon 0x{guid:08X}: FUN_0051E550 0x0051E8D1: the shot frame copied from the muzzle is not ported"));
    }
    if !human {
        // 0x0051E79E..0x0051E88F: the aim stays inside the cone about the muzzle's forward (the quaternion rotating
        // (0, 0, 1), FUN_00824960): a dot below the cone cosine moves the aim toward the forward by cap / acos(dot).
        let [x, y, z, w] = base.quat;
        let s = 2.0f32 / (((x * x + y * y) + z * z) + w * w);
        let (a, b) = (z * s, w * s);
        let f = [x * a + y * b, y * a - x * b, (z * a + w * b) - 1.0f32];
        let aim = rw.aim_dir;
        let dot = (aim[1] * f[1] + aim[2] * f[2]) + f[0] * aim[0];
        if cone > dot {
            let cap = if rw.player != 0 { rwp.aim_cap_player } else { rwp.aim_cap_ai };
            let t = cap / ((f64::from(dot).acos()) as f32);
            let n = [(aim[0] - f[0]) * t + f[0], (aim[1] - f[1]) * t + f[1], (aim[2] - f[2]) * t + f[2]];
            rw.aim_dir = crate::round_spawn::normalise(n);
        }
    }
    let m = look_at(rw.aim_dir, UP, base.pos);
    base = WeaponFrame { pos: [m[12], m[13], m[14]], stamp: 1, quat: matrix_to_quaternion(&m) };
    let mut shot = WeaponFrame { pos: [0.0; 3], stamp: m[3].to_bits(), quat: [0.0; 4] };
    copy_frame(&mut shot, &base);
    let mut params = RoundParams {
        overshoot: 0.0,
        speed: 0.0,
        shooter: if human { rw.owner } else { rwp.shooter },
        owner: rw.owner,
        weapon: guid,
        player: rw.player,
        template: 0,
        flags: 2 | u32::from((rwp.flags >> 7) & 1),
    };
    let mut fired = false;
    while can_fire_now(rw, host.ordnance_guard()) {
        let held = rwp.rounds_this_hold;
        let tracer = if held == 0 {
            true
        } else if held < rwp.tracer_round {
            false
        } else if rwp.tracer_round == 0 {
            return Err(format!("weapon 0x{guid:08X}: FUN_0051E550 0x0051E966: the tracer test divides by an iTracerRound of 0, a crash in retail"));
        } else {
            held.is_multiple_of(rwp.tracer_round)
        };
        params.flags = (params.flags & !4) | (u32::from(tracer) << 2);
        if held == 0 {
            rw.fire_delay = 0.0;
        }
        let o = -0.0f32 - rw.fire_delay;
        params.overshoot = if 0.0 > o { 0.0 } else { o };
        rw.clip = rw.clip.wrapping_sub(1);
        rwp.rounds_this_hold = held.wrapping_add(1);
        let mut n = i32::from(rwp.bullets_per_shot);
        loop {
            shot_cone(rwp, rng, &shot, &mut base);
            let round = spawn(rwp.ammo_template, &base, &mut params, rng)?;
            if round != 0 {
                host.homing_launched(rw.owner, guid, round)?;
                rw.last_round = round;
                fired = true;
            }
            n -= 1;
            if n <= 0 {
                break;
            }
        }
        rw.fire_delay += rwp.interval;
        if rwp.flags & RWP_AUTOMATIC == 0 {
            break;
        }
    }
    if fired {
        if !human && rwp.physical_recoil > 0.0 {
            host.unported(FireUnported { address: 0x0051_EA87, what: "the physical recoil of a mounted gun on its body (FUN_0040DF90, VM 0x024B6650)" }, guid);
        }
        host.post_weapon_event([guid, EVENT_FIRED, rwp.ammo_template, rw.owner])?;
        if rw.player != 0 {
            host.post_camera([rw.player, 0, CAMERA_SHOT, 1.0f32.to_bits(), 0, 0, 0, 0, 0])?;
        }
        if record.byte_20 & 1 != 0 && rwp.flags & 0x0300 != 0 {
            let effects = host.weapon_effects(guid)?;
            if rwp.flags & 0x0200 != 0 {
                if let Some(fx) = effects {
                    if let Some(frame) = host.weapon_node(rwp.handle, fx.muzzle_flash_hardpoint)? {
                        host.muzzle_flash(MuzzleFlash {
                            owner: rw.owner,
                            weapon: guid,
                            template: fx.muzzle_flash_template,
                            hardpoint: fx.muzzle_flash_hardpoint,
                            frame,
                        })?;
                    }
                }
            }
            if rwp.flags & 0x0100 != 0 {
                if let Some(fx) = effects {
                    if let Some(frame) = host.weapon_node(rwp.handle, fx.shell_eject_hardpoint)? {
                        host.shell_eject(guid, fx.shell_eject_template, frame)?;
                    }
                }
            }
        }
        if rwp.flags & RWP_HIDE_MAGAZINE != 0 && rwp.first_magazine != 0xFF {
            host.unported(FireUnported { address: 0x0051_ED10, what: "the magazine hide on fire (the magazine object's visibility; weapons stream)" }, guid);
        }
    }
    Ok(true)
}

/// TriggerRelease `FUN_0051DFA0(guid, aim, instant)` on a gun: false when the owner's inventory holds another weapon
/// in use or has weapons disabled (`+0x2C & 8`), or the fire-single latch is set. A trigger pressed this frame, or a
/// player's weapon waiting for aim and not reloading, latches fire-single (a tap still fires one round). Otherwise
/// the inventory's weapon in use goes (unless reloading), an owner with the delay run out gets `{owner, 0x169D67C0, 0}`
/// ([`FireHost::post_owner`]), the hold count is 0 and wait-for-aim goes. Then a held trigger posts
/// `{weapon, 0x603E7B14, 0, owner}`, the held bit goes, `+0x20` is 0, and true. `aim` and `instant` are read by the
/// thrown branch only (`0x0051E040`), `aim` is the speed it is thrown with. The trigger branch (`0x0051E00C`) is not ported:
/// it is reported ([`FireHost::unported`]) and the release goes on as if it did nothing; the laser's weapon in use is cleared as the bytes do (`0x0051E0AB`).
pub fn trigger_release<H: FireHost + ?Sized>(rec: FireRecords<'_>, guid: u32, aim: f32, instant: bool, host: &mut H) -> Result<bool, String> {
    let FireRecords { weapon: rw, rwp, mut inventory, .. } = rec;
    if let Some(inv) = inventory.as_deref() {
        if inv.in_use != guid || inv.flags & 8 != 0 {
            return Ok(false);
        }
    }
    match rw.flags & 3 {
        0 => {
            let s = rw.state;
            if s & 8 != 0 {
                return Ok(false);
            }
            let latch = s & 4 != 0 || (rw.player != 0 && s & 2 != 0 && s & 1 == 0);
            let mut stop = !latch;
            if latch {
                match inventory.as_deref_mut() {
                    Some(inv) if rw.flags & 0x0C == 0x0C => {
                        inv.in_use = 0;
                        stop = true;
                    }
                    _ => rw.state = s | 8,
                }
            }
            if stop {
                if rw.state & 1 == 0 {
                    if let Some(inv) = inventory {
                        inv.in_use = 0;
                    }
                }
                if rw.owner != 0 && 0.0 >= rw.fire_delay {
                    host.post_owner([rw.owner, EVENT_FIRE_STOPPED, 0])?;
                }
                if let Some(r) = rwp {
                    r.rounds_this_hold = 0;
                }
                rw.state &= 0xFD;
            }
        }
        // `0x51E040`: the speed goes into `+0x28`.
        1 => {
            if rw.owner == 0 {
                return Ok(false);
            }
            rw.parent = aim.to_bits();
            // he holds it already: the player's way to throw, which goes through his mapper in the port
            if rw.fire_delay.to_bits() & 2 != 0 {
                let what = if instant { "the throw of a thing held, at once (weapons stream)" } else { "the throw of a thing held (weapons stream)" };
                host.unported(FireUnported { address: 0x0051_92F0, what }, guid);
            }
            if let (Some(inv), 0) = (inventory, rw.fire_delay.to_bits() & 1) {
                inv.in_use = 0;
            }
        }
        2 => host.unported(FireUnported { address: 0x0051_E00C, what: "the trigger weapon's release (weapons stream)" }, guid),
        _ => {}
    }
    if rw.flags & 0x10 != 0 {
        host.post_weapon_event([guid, EVENT_TRIGGER_RELEASED, 0, rw.owner])?;
    }
    rw.flags &= 0xEF;
    rw.last_round = 0;
    Ok(true)
}

/// Advance every [`WeaponStatsStandIn`] one fixed step: cool down the fire timer, run reloads, and — when
/// the trigger is down, the cooldown has elapsed, and the magazine is non-empty — fire. Hitscan shots
/// raycast through `physics` and damage the struck entity. A projectile weapon (`muzzle_velocity > 0`)
/// is an error: its stand-in [`crate::stats::WeaponStats`] names no template, so there is no
/// ProjectilePhysics to build a [`crate::components::RuntimeProjectile`] from, and this stand-in fire path
/// does not call the round spawn `FUN_00531850` ([`crate::round_spawn::spawn_round`]), which the engine has
/// no [`crate::round_spawn::RoundHost`] for yet. Homing launchers only launch when their lock FSM is `Locked`
/// ([`crate::homing::launch_missile`], an error).
///
/// Emits `WeaponEvent` per shot. Returns the number of shots fired this tick (for tests/telemetry).
/// Legacy entry point that **discards** the impact FX channel; call [`weapon_firing_system_impacts`]
/// to capture it.
pub fn weapon_firing_system(
    world: &mut World,
    dt: f32,
    bus: &mut EventBus,
    physics: Option<&dyn PhysicsQuery>,
) -> Result<u32, String> {
    let mut sink = Vec::new();
    weapon_firing_system_impacts(world, dt, bus, physics, &mut sink)
}

/// As [`weapon_firing_system`], but appends a bullet/blood [`Impact`] for each resolved **hitscan**
/// strike (world surface or body) to `impacts`. Projectile and homing shots resolve their impacts in
/// their own flight systems, so nothing is emitted here for them.
pub fn weapon_firing_system_impacts(
    world: &mut World,
    dt: f32,
    bus: &mut EventBus,
    physics: Option<&dyn PhysicsQuery>,
    impacts: &mut Vec<Impact>,
) -> Result<u32, String> {
    let mut hitscans: Vec<(Entity, Vec3, Vec3, f32, crate::damage::DamageKey)> = Vec::new();
    let mut launches: Vec<Entity> = Vec::new(); // homing weapons that fired this tick
    let mut shots_fired = 0u32;

    let infinite_owners: Vec<Entity> =
        world.query::<(Entity, &crate::components::CheatInfiniteAmmo)>().iter().map(|(e, _)| e).collect();
    for (we, w) in world.query::<(Entity, &mut WeaponStatsStandIn)>().iter() {
        // --- fire-rate cooldown ---
        if w.fire_cooldown > 0.0 {
            w.fire_cooldown -= dt;
        }
        // --- trigger release resets the semi/burst latch ---
        if !w.trigger_down {
            w.trigger_latched = false;
            continue;
        }
        // --- empty magazine: no shot (a reload starts only from the Reload key or the held trigger, `reload::reload`) ---
        if w.clip_ammo <= 0 {
            continue;
        }
        // --- fire-mode gating ---
        let ready = w.fire_cooldown <= 0.0;
        let mode_ok = match w.stats.fire_type {
            FireType::Automatic => true,
            FireType::SemiAutomatic | FireType::Burst => !w.trigger_latched,
        };
        if !(ready && mode_ok) {
            continue;
        }

        // --- FIRE ---
        // Homing launcher: only launch when the lock FSM has acquired.
        if w.stats.homing.is_some() {
            if matches!(w.lock, HomingState::Locked { .. }) {
                launches.push(we);
                if !infinite_owners.contains(&w.owner) {
                    w.clip_ammo -= 1;
                }
                w.fire_cooldown = w.stats.fire_interval();
                w.trigger_latched = true;
                shots_fired += 1;
                emit_weapon_event(bus, w.owner);
            }
            continue;
        }

        // Conventional gun: fire `iBulletsPerShot` shots.
        let pellets = w.stats.bullets_per_shot.max(1);
        for p in 0..pellets {
            let dir = spread_dir(w.aim_dir, w.stats.scatter_min, p, pellets);
            if w.stats.muzzle_velocity > 0.0 {
                return Err(format!(
                    "weapon {we:?}: a projectile round from a stand-in WeaponStats has no template (no ProjectilePhysics \
                     GravityScale or ControllerVelocity), and this stand-in fire path does not call the round spawn \
                     FUN_00531850 (the engine has no RoundHost yet)"
                ));
            } else {
                // Hitscan.
                hitscans.push((w.owner, w.muzzle, dir, w.stats.damage, w.stats.damage_key));
            }
        }
        if !infinite_owners.contains(&w.owner) {
            w.clip_ammo -= 1;
        }
        w.fire_cooldown = w.stats.fire_interval();
        w.trigger_latched = true;
        shots_fired += 1;
        emit_weapon_event(bus, w.owner);
    }

    // --- apply deferred effects ---
    for (owner, origin, dir, damage, key) in hitscans {
        if let Some(pq) = physics {
            if let Some(hit) = pq.raycast(origin, dir, HITSCAN_MAX_RANGE) {
                if let Some(victim) = hit.entity {
                    crate::damage::apply_hit(world, bus, victim, Some(owner), damage, key);
                }
                // Impact FX at the strike point: blood on a person (`Human`-bearing), a bullet hole
                // on world geometry / non-human bodies. Emitted for world hits too (entity == None).
                let is_character = hit.entity.map(|v| world.get::<&Human>(v).is_ok()).unwrap_or(false);
                impacts.push(Impact::from_hit(hit.point, hit.normal, dir, is_character));
            }
        }
    }
    // Homing launches (spawns the guided missile via the homing module).
    for we in launches {
        crate::homing::launch_missile(world, bus, we)?;
    }

    Ok(shots_fired)
}

/// Deterministic pellet spread: a symmetric fan of half-angle `scatter_deg` across `count` pellets.
/// For `count == 1` this is the aim direction unchanged (no jitter — the skill-weighted RNG spread is a
/// refinement, `DEFERRED.md`).
fn spread_dir(aim: Vec3, scatter_deg: f32, index: i32, count: i32) -> Vec3 {
    if count <= 1 || scatter_deg <= 0.0 {
        return aim.normalize_or_zero();
    }
    // Fan the pellets in the plane spanned by aim × up.
    let up = if aim.normalize_or_zero().dot(Vec3::Y).abs() > 0.99 {
        Vec3::X
    } else {
        Vec3::Y
    };
    let side = aim.cross(up).normalize_or_zero();
    let frac = (index as f32) / ((count - 1) as f32) - 0.5; // -0.5..0.5
    let ang = frac * 2.0 * scatter_deg.to_radians();
    (aim.normalize_or_zero() + side * ang.tan()).normalize_or_zero()
}

fn emit_weapon_event(bus: &mut EventBus, owner: Entity) {
    let mut ev = Event::new(WEAPON_EVENT);
    let _ = ev.try_push(EventArg::Handle(owner.to_bits().get() as u32));
    bus.emit(ev);
}

#[cfg(test)]
mod tests {
    use super::*;
    use mercs2_core::{Health, Human};
    use crate::stats::WeaponStats;
    use mercs2_core::physics_query::RayHit;

    fn hex(s: &str, line: &str) -> u32 {
        u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{line}: {s}: {e}"))
    }

    fn hexf(s: &str, line: &str) -> f32 {
        f32::from_bits(hex(s, line))
    }

    /// A slot whose object was deleted (no key) reads as empty, beside a live slot and an empty one.
    #[test]
    fn a_deleted_slot_object_reads_as_empty() {
        let mut world = World::new();
        let live = world.spawn(());
        let deleted = world.spawn(());
        let inv = crate::components::RuntimeInventory {
            equipped_primary: Some(live),
            equipped_vehicle: Some(deleted),
            ..Default::default()
        };
        let words = inventory_words(&inv, &|e| (e == live).then_some(0x4000_0010)).expect("words");
        assert_eq!((words.primary, words.vehicle, words.in_use), (0x4000_0010, 0, 0));
    }

    /// The weapons the gate tables were generated from: the `#` lines of `g1_scatter_decay.tsv` (name,
    /// interval, the WeaponScatter record in field order), read from the capture's
    /// RuntimeWeaponProjectile and its WeaponScatter record.
    fn gate_weapons() -> Vec<(String, RuntimeWeaponProjectile)> {
        let table = include_str!("../gate_data/weapons/g1_scatter_decay.tsv");
        let mut out = Vec::new();
        for line in table.lines().filter(|l| l.starts_with('#')) {
            let w: Vec<&str> = line.split_whitespace().collect();
            let field = |key: &str| {
                w.iter().find_map(|t| t.strip_prefix(key)).unwrap_or_else(|| panic!("{line}: no {key}"))
            };
            let s: Vec<f32> = field("scatter=").split(',').map(|v| hexf(v, line)).collect();
            assert_eq!(s.len(), 7, "{line}: WeaponScatter has 7 fields");
            let scatter = crate::stats::WeaponScatter {
                low_skill_scatter: s[0],
                center_bias: s[1],
                aim_mode_min: s[2],
                aim_mode_max: s[3],
                min: s[4],
                max: s[5],
                per_shot: s[6],
            };
            let rwp = RuntimeWeaponProjectile { scatter: Some(scatter), interval: hexf(field("interval="), line), ..Default::default() };
            out.push((w[1].to_string(), rwp));
        }
        assert_eq!(out.len(), 2, "two weapons (MM Assault Rifle, NG Carbine)");
        out
    }

    fn gate_weapon(weapons: &[(String, RuntimeWeaponProjectile)], name: &str, line: &str) -> RuntimeWeaponProjectile {
        weapons.iter().find(|(n, _)| n == name).map(|(_, r)| *r).unwrap_or_else(|| panic!("{line}: unknown weapon {name}"))
    }

    /// Gate G1: [`scatter_decay`] against `FUN_0051A5C0` executed from the exe's bytes on the two
    /// captures' RuntimeWeaponProjectile records (generator `weapons_damage/gates/gen_g1_scatter_decay.py`
    /// in the notes repo), over dt × trigger × aim mode × player × start scatter, bit for bit.
    #[test]
    fn scatter_decay_matches_fun_0051a5c0() {
        let weapons = gate_weapons();
        let table = include_str!("../gate_data/weapons/g1_scatter_decay.tsv");
        let mut rows = 0;
        for line in table.lines().skip(1).filter(|l| !l.starts_with('#')) {
            let c: Vec<&str> = line.split('\t').collect();
            assert_eq!(c.len(), 7, "{line}");
            let mut rwp = gate_weapon(&weapons, c[0], line);
            rwp.scatter_cur = hexf(c[5], line);
            scatter_decay(&mut rwp, hexf(c[1], line), c[2] == "1", c[4] == "1", c[3] == "1");
            assert_eq!(rwp.scatter_cur.to_bits(), hex(c[6], line), "{line}");
            rows += 1;
        }
        assert_eq!(rows, 520, "G1 rows");
    }

    /// Gate G2: [`shot_cone`] against `FUN_0051E2B0` executed from the exe's bytes (generator
    /// `weapons_damage/gates/gen_g2_shot_cone.py`): 256 random states × 3 scatters × 3 muzzle quaternions
    /// per weapon; the out frame, the random state after and the scatter after, bit for bit. The muzzle
    /// position is the generator's `(12.5, -3.25, 2048)` and its counter 0; out starts zeroed. Both
    /// weapons author CenterBias 0, so the table covers `powf(u, 1)` only.
    #[test]
    fn shot_cone_matches_fun_0051e2b0() {
        let weapons = gate_weapons();
        let table = include_str!("../gate_data/weapons/g2_shot_cone.tsv");
        let mut rows = 0;
        for line in table.lines().skip(1) {
            let c: Vec<&str> = line.split('\t').collect();
            assert_eq!(c.len(), 17, "{line}");
            let mut rwp = gate_weapon(&weapons, c[0], line);
            rwp.scatter_cur = hexf(c[2], line);
            let mut rng = Lcg::new(hex(c[1], line));
            let muzzle = WeaponFrame {
                pos: [12.5, -3.25, 2048.0],
                stamp: 0,
                quat: [hexf(c[3], line), hexf(c[4], line), hexf(c[5], line), hexf(c[6], line)],
            };
            let mut out = WeaponFrame { pos: [0.0; 3], stamp: 0, quat: [0.0; 4] };
            shot_cone(&mut rwp, &mut rng, &muzzle, &mut out);
            let got: Vec<u32> = out.pos.iter().map(|v| v.to_bits()).chain([out.stamp]).chain(out.quat.iter().map(|v| v.to_bits())).collect();
            let want: Vec<u32> = (7..15).map(|i| if i == 10 { c[i].parse().unwrap_or_else(|e| panic!("{line}: {e}")) } else { hex(c[i], line) }).collect();
            assert_eq!(got, want, "{line}");
            assert_eq!(rng.state, hex(c[15], line), "{line}: the random state after");
            assert_eq!(rwp.scatter_cur.to_bits(), hex(c[16], line), "{line}: the scatter after");
            rows += 1;
        }
        assert_eq!(rows, 4608, "G2 rows");
    }

    /// A physics stub that reports a single entity straight ahead at a fixed distance.
    struct HitStub {
        victim: Entity,
        dist: f32,
    }
    impl PhysicsQuery for HitStub {
        fn raycast(&self, origin: Vec3, dir: Vec3, max: f32) -> Option<RayHit> {
            if self.dist <= max {
                Some(RayHit {
                    point: origin + dir * self.dist,
                    normal: -dir,
                    distance: self.dist,
                    entity: Some(self.victim),
                })
            } else {
                None
            }
        }
        fn closest_point(&self, _p: Vec3, _m: f32) -> Option<mercs2_core::physics_query::ClosestPoint> {
            None
        }
        fn move_character(&self, pos: Vec3, delta: Vec3, _r: f32, _h: f32, _s: f32) -> Vec3 {
            pos + delta
        }
    }

    #[test]
    fn rate_of_fire_gates_shots() {
        let mut world = World::new();
        let mut bus = EventBus::new();
        let shooter = world.spawn(());
        let mut stats = WeaponStats::default(); // 120 rpm → 0.5s interval, hitscan
        stats.clip_size = 30;
        let mut w = WeaponStatsStandIn::new(shooter, stats);
        w.trigger_down = true;
        w.aim_dir = Vec3::Z;
        let we = world.spawn((w,));

        // First tick fires once (cooldown was 0); a small dt shouldn't allow a second within 0.5s.
        let n = weapon_firing_system(&mut world, 1.0 / 60.0, &mut bus, None).unwrap();
        assert_eq!(n, 1);
        assert_eq!(world.get::<&WeaponStatsStandIn>(we).unwrap().clip_ammo, 29);
        // Immediately again: cooldown not elapsed → no shot.
        let n2 = weapon_firing_system(&mut world, 1.0 / 60.0, &mut bus, None).unwrap();
        assert_eq!(n2, 0);
        // After 0.5s total the cooldown elapses → fires again.
        let n3 = weapon_firing_system(&mut world, 0.5, &mut bus, None).unwrap();
        assert_eq!(n3, 1);
        assert_eq!(world.get::<&WeaponStatsStandIn>(we).unwrap().clip_ammo, 28);
    }

    /// A projectile round from a stand-in WeaponStats has no template to build a RuntimeProjectile from:
    /// the shot is refused naming the round spawn, and no round appears.
    #[test]
    fn a_projectile_round_without_a_template_is_refused() {
        let mut world = World::new();
        let mut bus = EventBus::new();
        let shooter = world.spawn(());
        let mut stats = WeaponStats::default();
        stats.muzzle_velocity = 42.5;
        let mut w = WeaponStatsStandIn::new(shooter, stats);
        w.trigger_down = true;
        world.spawn((w,));
        let err = weapon_firing_system(&mut world, 1.0 / 60.0, &mut bus, None).unwrap_err();
        assert!(err.contains("FUN_00531850"), "{err}");
        assert_eq!(world.query::<&crate::components::RuntimeProjectile>().iter().count(), 0);
    }

    #[test]
    fn hitscan_damages_target_ahead() {
        let mut world = World::new();
        let mut bus = EventBus::new();
        let victim = world.spawn((Health::new(100.0),));
        let shooter = world.spawn(());
        let mut stats = WeaponStats::default();
        stats.damage = 25.0;
        let mut w = WeaponStatsStandIn::new(shooter, stats);
        w.trigger_down = true;
        w.muzzle = Vec3::ZERO;
        w.aim_dir = Vec3::Z;
        world.spawn((w,));

        let phys = HitStub { victim, dist: 10.0 };
        weapon_firing_system(&mut world, 1.0 / 60.0, &mut bus, Some(&phys)).unwrap();
        assert_eq!(world.get::<&Health>(victim).unwrap().cur, 75.0);
    }

    #[test]
    fn hitscan_emits_blood_impact_on_character() {
        use crate::impact::ImpactKind;
        let mut world = World::new();
        let mut bus = EventBus::new();
        let victim = world.spawn((Human, Health::new(100.0))); // `Human`-bearing ⇒ person ⇒ blood
        let shooter = world.spawn(());
        let mut w = WeaponStatsStandIn::new(shooter, WeaponStats::default());
        w.trigger_down = true;
        w.muzzle = Vec3::ZERO;
        w.aim_dir = Vec3::Z;
        world.spawn((w,));

        let phys = HitStub { victim, dist: 10.0 };
        let mut impacts = Vec::new();
        weapon_firing_system_impacts(&mut world, 1.0 / 60.0, &mut bus, Some(&phys), &mut impacts).unwrap();
        assert_eq!(impacts.len(), 1);
        assert_eq!(impacts[0].kind, ImpactKind::Blood);
        // HitStub reports the strike at origin + dir*dist along +Z.
        assert!((impacts[0].position - Vec3::new(0.0, 0.0, 10.0)).length() < 1e-4);
        // Its normal is -dir (facing back at the shooter).
        assert!((impacts[0].normal - Vec3::new(0.0, 0.0, -1.0)).length() < 1e-4);
    }

    /// A damageable **non-human** body (a vehicle: `Health` but no `Human`) sparks a bullet hole, not
    /// blood. The character predicate is `Human`, not "carries a `Health`" — vehicles are health-bearing
    /// since they take damage, and must not bleed.
    #[test]
    fn hitscan_on_a_health_bearing_non_human_is_bullet_not_blood() {
        use crate::impact::ImpactKind;
        let mut world = World::new();
        let mut bus = EventBus::new();
        let car = world.spawn((Health::new(600.0),)); // no `Human` ⇒ not a person
        let shooter = world.spawn(());
        let mut w = WeaponStatsStandIn::new(shooter, WeaponStats::default());
        w.trigger_down = true;
        w.muzzle = Vec3::ZERO;
        w.aim_dir = Vec3::Z;
        world.spawn((w,));

        let phys = HitStub { victim: car, dist: 10.0 };
        let mut impacts = Vec::new();
        weapon_firing_system_impacts(&mut world, 1.0 / 60.0, &mut bus, Some(&phys), &mut impacts).unwrap();
        assert_eq!(impacts.len(), 1);
        assert_eq!(impacts[0].kind, ImpactKind::Bullet, "a vehicle does not bleed");
        // It still takes the damage — being a non-human changes the FX, not the damage path.
        assert!(world.get::<&Health>(car).unwrap().cur < 600.0);
    }

    #[test]
    fn hitscan_emits_bullet_impact_on_world() {
        use crate::impact::ImpactKind;
        use mercs2_core::physics_query::ClosestPoint;
        // A physics stub that reports a world hit (entity == None).
        struct WorldWall;
        impl PhysicsQuery for WorldWall {
            fn raycast(&self, origin: Vec3, dir: Vec3, _max: f32) -> Option<RayHit> {
                Some(RayHit { point: origin + dir * 5.0, normal: -dir, distance: 5.0, entity: None })
            }
            fn closest_point(&self, _p: Vec3, _m: f32) -> Option<ClosestPoint> {
                None
            }
            fn move_character(&self, pos: Vec3, delta: Vec3, _r: f32, _h: f32, _s: f32) -> Vec3 {
                pos + delta
            }
        }
        let mut world = World::new();
        let mut bus = EventBus::new();
        let shooter = world.spawn(());
        let mut w = WeaponStatsStandIn::new(shooter, WeaponStats::default());
        w.trigger_down = true;
        w.aim_dir = Vec3::Z;
        world.spawn((w,));

        let mut impacts = Vec::new();
        weapon_firing_system_impacts(&mut world, 1.0 / 60.0, &mut bus, Some(&WorldWall), &mut impacts).unwrap();
        assert_eq!(impacts.len(), 1);
        assert_eq!(impacts[0].kind, ImpactKind::Bullet);
    }

    /// One weapon of the G3 table: its records as the capture holds them (the `#` line's bytes), the node stub's
    /// matrices and the aim targets.
    struct G3Weapon {
        guid: u32,
        rw: RuntimeWeapon,
        rwp: RuntimeWeaponProjectile,
        inv: InventoryWords,
        rth: RtHuman,
        lcg: u32,
        record_20: u8,
        damage_key: u32,
        nodes: Vec<u32>,
        targets: [[f32; 3]; 2],
    }

    fn bytes(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap_or_else(|e| panic!("{s}: {e}"))).collect()
    }
    fn le32(b: &[u8], o: usize) -> u32 {
        u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
    }
    fn lef(b: &[u8], o: usize) -> f32 {
        f32::from_bits(le32(b, o))
    }
    fn le16(b: &[u8], o: usize) -> u16 {
        u16::from_le_bytes([b[o], b[o + 1]])
    }
    fn hexes(s: &str, line: &str) -> Vec<u32> {
        s.split(',').map(|v| hex(v, line)).collect()
    }
    fn mat(words: &[u32]) -> [f32; 16] {
        std::array::from_fn(|i| f32::from_bits(words[i]))
    }

    fn g3_weapon(line: &str, scatter: &[(String, RuntimeWeaponProjectile)]) -> (String, G3Weapon) {
        let w: Vec<&str> = line.split_whitespace().collect();
        // The record addresses come first (`rw=0x…`), their bytes last (`rw=<hex>`): the last match is taken.
        let field = |key: &str| w.iter().rev().find_map(|t| t.strip_prefix(key)).unwrap_or_else(|| panic!("{line}: no {key}"));
        let rw = bytes(field("rw="));
        let p = bytes(field("rwp="));
        let h = bytes(field("rth="));
        let i = bytes(field("inv="));
        let v3 = |b: &[u8], o: usize| [lef(b, o), lef(b, o + 4), lef(b, o + 8)];
        let weapon = RuntimeWeapon {
            aim_target: v3(&rw, 0x00),
            aim_dir: v3(&rw, 0x0C),
            owner: le32(&rw, 0x18),
            player: le32(&rw, 0x1C),
            last_round: le32(&rw, 0x20),
            reserve: le16(&rw, 0x24),
            flags: rw[0x26],
            parent: le32(&rw, 0x28),
            fire_delay: lef(&rw, 0x2C),
            clip: le16(&rw, 0x30),
            state: rw[0x32],
        };
        let rwp = RuntimeWeaponProjectile {
            handle: le32(&p, 0x04),
            scatter: gate_weapon(scatter, w[1], line).scatter,
            ammo_template: le32(&p, 0x30),
            hard_point: le32(&p, 0x34),
            interval: lef(&p, 0x3C),
            cone_player: lef(&p, 0x40),
            cone_ai: lef(&p, 0x44),
            scatter_cur: lef(&p, 0x48),
            magazine: le32(&p, 0x4C),
            flags: le16(&p, 0x50),
            rounds_this_hold: p[0x52],
            tracer_round: p[0x53],
            bullets_per_shot: p[0x54],
            barrel_cycle: p[0x55],
            barrel_count: p[0x56],
            first_magazine: p[0x57],
            physical_recoil: lef(&p, 0x58),
            aim_cap_player: lef(&p, 0x5C),
            aim_cap_ai: lef(&p, 0x60),
            shooter: le32(&p, 0x68),
        };
        let rth = RtHuman {
            facing: Vec3::from(v3(&h, 0x00)),
            facing_0c: Vec3::from(v3(&h, 0x0C)),
            words_18: std::array::from_fn(|k| lef(&h, 0x18 + 4 * k)),
            flags_3c: le16(&h, 0x3C),
            flags_3e: le16(&h, 0x3E),
            words_40: [0; 2],
        };
        let inv = InventoryWords { primary: le32(&i, 0x00), vehicle: le32(&i, 0x08), in_use: le32(&i, 0x20), equip_action: le32(&i, 0x24), flags: le32(&i, 0x2C) };
        let t = |k: &str| {
            let v = hexes(field(k), line);
            [f32::from_bits(v[0]), f32::from_bits(v[1]), f32::from_bits(v[2])]
        };
        let g = G3Weapon {
            guid: hex(field("guid="), line),
            rw: weapon,
            rwp,
            inv,
            rth,
            lcg: hex(field("lcg="), line),
            record_20: hex(field("rso20="), line) as u8,
            damage_key: hex(field("dkey="), line),
            nodes: hexes(field("nodes="), line),
            targets: [t("target_in="), t("target_out=")],
        };
        (w[1].to_string(), g)
    }

    /// The G3 test host: the node stub's matrices, the capture's record byte and DamageKey, and every call recorded
    /// as the table's `c` columns print it, into the list the spawn records into too (one call order).
    struct G3Host<'a> {
        muzzle_nodes: Vec<u32>,
        muzzle: [f32; 16],
        owner: [f32; 16],
        record_20: u8,
        ammo: u32,
        damage_key: u32,
        calls: &'a std::cell::RefCell<Vec<String>>,
    }

    impl G3Host<'_> {
        fn rec(&mut self, addr: u32, words: &[u32]) {
            let w: Vec<String> = words.iter().map(|v| format!("0x{v:08X}")).collect();
            self.calls.borrow_mut().push(format!("c\t0x{addr:08X}\t{}", w.join("\t")));
        }
    }

    impl FireHost for G3Host<'_> {
        fn weapon_record(&self, _weapon: u32) -> Result<Option<WeaponRecord>, String> {
            Ok(Some(WeaponRecord { byte_20: self.record_20 }))
        }
        fn weapon_node(&mut self, _weapon: u32, hash: u32) -> Result<Option<[f32; 16]>, String> {
            if self.muzzle_nodes.contains(&hash) {
                Ok(Some(self.muzzle))
            } else {
                Err(format!("0x00688770: node 0x{hash:08X} is not one the gate answers"))
            }
        }
        fn owner_actor(&mut self, _owner: u32) -> Result<bool, String> {
            Ok(true)
        }
        fn owner_seated(&mut self, o: u32) -> Result<bool, String> {
            Err(format!("G3 runs a player's gun: 0x{o:08X}'s seat is not asked for"))
        }
        fn owner_node(&mut self, _owner: u32, hash: u32) -> Result<Option<[f32; 16]>, String> {
            if hash == OWNER_AIM_NODE {
                Ok(Some(self.owner))
            } else {
                Err(format!("0x00688770: owner node 0x{hash:08X} is not one the gate answers"))
            }
        }
        fn ordnance_guard(&self) -> u32 {
            1
        }
        fn current_players(&self) -> Result<u32, String> {
            Ok(1)
        }
        fn damage_key(&self, template: u32) -> Result<Option<u32>, String> {
            if template == self.ammo {
                Ok(Some(self.damage_key))
            } else {
                Err(format!("DamageKey of 0x{template:08X}: not the weapon's AmmoTemplate"))
            }
        }
        fn post_weapon_event(&mut self, r: [u32; 4]) -> Result<(), String> {
            self.rec(0x0052_0DB0, &r);
            Ok(())
        }
        fn post_owner(&mut self, r: [u32; 3]) -> Result<(), String> {
            self.rec(0x0042_3D10, &r);
            Ok(())
        }
        fn post_fire_stance(&mut self, r: [u32; 4], byte: u8) -> Result<(), String> {
            self.rec(0x004F_2280, &[r[0], r[1], r[2], r[3], u32::from(byte)]);
            Ok(())
        }
        fn post_aim_wait(&mut self, r: [u32; 7]) -> Result<(), String> {
            self.rec(0x0052_0C70, &r);
            Ok(())
        }
        fn post_camera(&mut self, r: [u32; 9]) -> Result<(), String> {
            self.rec(0x004B_DC60, &r);
            Ok(())
        }
        fn fire_animation(&mut self, class: u32, owner: u32) -> Result<(), String> {
            self.rec(0x0058_9560, &[class, owner]);
            Ok(())
        }
        fn homing_launched(&mut self, owner: u32, weapon: u32, round: u32) -> Result<(), String> {
            self.rec(0x0052_D120, &[owner, weapon, round]);
            Ok(())
        }
        fn alternating_fire(&self, weapon: u32) -> Result<Option<[u32; 2]>, String> {
            Err(format!("0x{weapon:08X}: the fire tick does not read RuntimeAlternatingFire"))
        }
        fn infinite_ammo(&self, owner: u32) -> Result<bool, String> {
            Err(format!("0x{owner:08X}: no G3 row empties a weapon with no reserve"))
        }
        fn projectile_base(&self, weapon: u32) -> Result<Option<(u16, u16)>, String> {
            Err(format!("0x{weapon:08X}: the fire tick does not read WeaponProjectileBase"))
        }
        fn weapon_effects(&self, weapon: u32) -> Result<Option<crate::stats::WeaponEffects>, String> {
            Err(format!("0x{weapon:08X}: no G3 row reads WeaponEffects"))
        }
        fn muzzle_flash(&mut self, flash: MuzzleFlash) -> Result<(), String> {
            Err(format!("0x{:08X}: no G3 row spawns a muzzle flash", flash.weapon))
        }
        fn shell_eject(&mut self, weapon: u32, _template: u32, _frame: [f32; 16]) -> Result<(), String> {
            Err(format!("0x{weapon:08X}: no G3 row ejects a shell"))
        }
        fn unported(&mut self, _u: FireUnported, _weapon: u32) {}
    }

    /// One frame of a G3 run: its `f` row's input and values, and its `s` / `c` rows in call order.
    #[derive(Default)]
    struct G3Frame {
        input: String,
        values: Vec<String>,
        calls: Vec<(usize, String)>,
    }

    /// Gate G3: the fire tick [`fire_tick`] (`FUN_0051A740`) with [`fire`] (`FUN_0051EEE0`), the round loop
    /// [`fire_rounds`] (`FUN_0051E550`), the muzzle [`muzzle_frame`] (`FUN_0051A4A0`) and [`trigger_release`]
    /// (`FUN_0051DFA0`), against the exe's bytes run on the MM Assault Rifle and the NG Carbine (generator
    /// `weapons_damage/gates/gen_g3_fire_schedule.py` in the notes repo) over dt × RTHuman `+0x3C` × aim in / out of the
    /// cone × hold / tap, frame by frame: the RuntimeWeapon, RWP, RTHuman and inventory words after each tick, every
    /// call to the round spawn (its AmmoTemplate, shot frame and parameter record) and every post, in order, bit for
    /// bit. A row's press is TriggerPress's writes for a gun (`+0x32 |= 4`, `+0x26 |= 0x10`, inventory `+0x20` = the
    /// weapon), as the generator makes them.
    #[test]
    fn the_fire_tick_matches_fun_0051a740() {
        let table = include_str!("../gate_data/weapons/g3_fire_schedule.tsv");
        let scatter = gate_weapons();
        let mut weapons: Vec<(String, G3Weapon)> = Vec::new();
        let (mut muzzle, mut owner) = (None, None);
        let mut groups: Vec<(String, Vec<G3Frame>)> = Vec::new();
        for line in table.lines().skip(1) {
            if let Some(rest) = line.strip_prefix("# node_muzzle ") {
                muzzle = Some(mat(&hexes(rest, line)));
                continue;
            }
            if let Some(rest) = line.strip_prefix("# node_owner ") {
                let (h, m) = rest.split_once(' ').unwrap_or_else(|| panic!("{line}"));
                assert_eq!(hex(h, line), OWNER_AIM_NODE, "{line}");
                owner = Some(mat(&hexes(m, line)));
                continue;
            }
            if line.starts_with("# AR ") || line.starts_with("# Carbine ") {
                weapons.push(g3_weapon(line, &scatter));
                continue;
            }
            if line.starts_with('#') {
                continue;
            }
            let c: Vec<&str> = line.split('\t').collect();
            let key = c[1..6].join("\t");
            if groups.last().is_none_or(|(k, _)| *k != key) {
                groups.push((key.clone(), Vec::new()));
            }
            let frames = &mut groups.last_mut().expect("pushed").1;
            let fr: usize = c[6].parse().unwrap_or_else(|e| panic!("{line}: {e}"));
            if frames.len() <= fr {
                frames.resize_with(fr + 1, G3Frame::default);
            }
            let f = &mut frames[fr];
            match c[0] {
                "f" => {
                    f.input = c[7].to_string();
                    f.values = c[8..].iter().map(|s| s.to_string()).collect();
                }
                "s" => f.calls.push((c[7].parse().unwrap_or_else(|e| panic!("{line}: {e}")), format!("s\t{}", c[8..].join("\t")))),
                "c" => f.calls.push((c[7].parse().unwrap_or_else(|e| panic!("{line}: {e}")), format!("c\t{}", c[8..].join("\t")))),
                other => panic!("{line}: row kind {other}"),
            }
        }
        let (muzzle, owner) = (muzzle.expect("# node_muzzle"), owner.expect("# node_owner"));
        assert_eq!(weapons.len(), 2, "two weapons");
        let (mut frames_run, mut spawns, mut posts) = (0, 0, 0);
        for (key, frames) in &groups {
            let k: Vec<&str> = key.split('\t').collect();
            let (_, w) = weapons.iter().find(|(n, _)| n == k[0]).unwrap_or_else(|| panic!("{key}: unknown weapon"));
            let dt = hexf(k[1], key);
            let r3c = hex(k[2], key) as u16;
            let mut rw = w.rw;
            let mut rwp = w.rwp;
            let mut inv = w.inv;
            let mut rth = w.rth;
            rth.flags_3c = (rth.flags_3c & 0xFF00) | r3c;
            rw.aim_target = w.targets[usize::from(k[3] == "out")];
            rw.flags |= 0x20;
            if k[4] == "tap" {
                rw.fire_delay = 0.75f32 * rwp.interval;
            }
            let mut rng = Lcg::new(w.lcg);
            let log = std::cell::RefCell::new(Vec::<String>::new());
            let mut host = G3Host {
                muzzle_nodes: w.nodes.iter().copied().filter(|&h| h != OWNER_AIM_NODE).collect(),
                muzzle,
                owner,
                record_20: w.record_20,
                ammo: rwp.ammo_template,
                damage_key: w.damage_key,
                calls: &log,
            };
            let mut nround = 0u32;
            for (fr, f) in frames.iter().enumerate() {
                let at = format!("{key} frame {fr}");
                assert!(!f.values.is_empty(), "{at}: no f row");
                if f.input.contains("press") {
                    assert!(rw.flags & 0x10 == 0 && inv.in_use == 0 && inv.flags & 0x1C == 0 && rw.state & 8 == 0, "{at}: the press's preconditions");
                    rw.state |= 4;
                    rw.flags |= 0x10;
                    inv.in_use = w.guid;
                }
                if f.input.contains("release") {
                    let recs = FireRecords { weapon: &mut rw, rwp: Some(&mut rwp), inventory: Some(&mut inv), rt_human: Some(&mut rth) };
                    trigger_release(recs, w.guid, RELEASE_AIM, false, &mut host).unwrap_or_else(|e| panic!("{at}: {e}"));
                }
                let mut spawn = |template: u32, frame: &WeaponFrame, p: &mut RoundParams, _: &mut Lcg| -> Result<u32, String> {
                    let words: Vec<u32> = [template]
                        .into_iter()
                        .chain(frame.pos.iter().map(|v| v.to_bits()))
                        .chain([frame.stamp])
                        .chain(frame.quat.iter().map(|v| v.to_bits()))
                        .chain([p.overshoot.to_bits(), p.speed.to_bits(), p.shooter, p.owner, p.weapon, p.player, p.template, p.flags])
                        .collect();
                    let w: Vec<String> = words.iter().map(|v| format!("0x{v:08X}")).collect();
                    log.borrow_mut().push(format!("s\t{}", w.join("\t")));
                    nround += 1;
                    Ok(0x7E00_0000 + nround)
                };
                let recs = FireRecords { weapon: &mut rw, rwp: Some(&mut rwp), inventory: Some(&mut inv), rt_human: Some(&mut rth) };
                let unported = fire_tick(recs, w.guid, dt, &mut rng, &mut host, &mut spawn).unwrap_or_else(|e| panic!("{at}: {e}"));
                assert_eq!(unported, None, "{at}: G3 runs a player's human-held gun, which reaches no unported hand-off");
                let got = std::mem::take(&mut *log.borrow_mut());
                let mut want = f.calls.clone();
                want.sort_by_key(|(k, _)| *k);
                let want: Vec<String> = want.into_iter().map(|(_, s)| s).collect();
                assert_eq!(got, want, "{at}: the spawn calls and posts, in order");
                spawns += got.iter().filter(|s| s.starts_with('s')).count();
                posts += got.iter().filter(|s| s.starts_with('c')).count();
                let values = [
                    format!("0x{:08X}", rw.fire_delay.to_bits()),
                    rw.clip.to_string(),
                    rw.reserve.to_string(),
                    format!("0x{:02X}", rw.flags),
                    format!("0x{:02X}", rw.state),
                    format!("0x{:08X}", rwp.scatter_cur.to_bits()),
                    rwp.rounds_this_hold.to_string(),
                    format!("0x{:08X}", rng.state),
                    format!("0x{:08X}", rth.words_18[1].to_bits()),
                    format!("0x{:08X}", inv.in_use),
                    format!("0x{:08X}", rw.last_round),
                    format!("0x{:08X}", rw.aim_dir[0].to_bits()),
                    format!("0x{:08X}", rw.aim_dir[1].to_bits()),
                    format!("0x{:08X}", rw.aim_dir[2].to_bits()),
                ];
                assert_eq!(values.to_vec(), f.values, "{at}: the records after the tick");
                frames_run += 1;
            }
        }
        assert_eq!((frames_run, spawns, posts), (2914, 177, 969), "G3 rows");
    }

    /// The G31 host: the weapon-event posts recorded as the table prints them; no RuntimeAlternatingFire row (the
    /// generator checks the two weapons have none); nothing else is asked.
    #[derive(Default)]
    struct G31Host {
        posts: Vec<String>,
        /// The WeaponProjectileBase and CheatInfiniteAmmo answers of the reload tests (`None`: not asked).
        base: Option<Option<(u16, u16)>>,
        infinite: Option<bool>,
    }

    impl FireHost for G31Host {
        fn weapon_record(&self, w: u32) -> Result<Option<WeaponRecord>, String> {
            Err(format!("G31 does not answer 0x{w:08X}'s record"))
        }
        fn weapon_node(&mut self, w: u32, _hash: u32) -> Result<Option<[f32; 16]>, String> {
            Err(format!("G31 does not answer 0x{w:08X}'s nodes"))
        }
        fn owner_actor(&mut self, o: u32) -> Result<bool, String> {
            Err(format!("G31 does not answer 0x{o:08X}'s actor"))
        }
        fn owner_seated(&mut self, o: u32) -> Result<bool, String> {
            Err(format!("G31 does not answer 0x{o:08X}'s seat"))
        }
        fn owner_node(&mut self, o: u32, _hash: u32) -> Result<Option<[f32; 16]>, String> {
            Err(format!("G31 does not answer 0x{o:08X}'s nodes"))
        }
        fn ordnance_guard(&self) -> u32 {
            panic!("G31 does not read the ordnance guard")
        }
        fn current_players(&self) -> Result<u32, String> {
            Err("G31 does not count players".to_string())
        }
        fn damage_key(&self, t: u32) -> Result<Option<u32>, String> {
            Err(format!("G31 does not answer 0x{t:08X}'s DamageKey"))
        }
        fn post_weapon_event(&mut self, r: [u32; 4]) -> Result<(), String> {
            let w: Vec<String> = r.iter().map(|v| format!("0x{v:08X}")).collect();
            self.posts.push(format!("0x00520DB0:{}", w.join(",")));
            Ok(())
        }
        fn post_owner(&mut self, _r: [u32; 3]) -> Result<(), String> {
            Err("G31 does not post to the owner".to_string())
        }
        fn post_fire_stance(&mut self, _r: [u32; 4], _b: u8) -> Result<(), String> {
            Err("G31 does not post the fire stance".to_string())
        }
        fn post_aim_wait(&mut self, _r: [u32; 7]) -> Result<(), String> {
            Err("G31 does not post the aim wait".to_string())
        }
        fn post_camera(&mut self, _r: [u32; 9]) -> Result<(), String> {
            Err("G31 does not post to the camera".to_string())
        }
        fn fire_animation(&mut self, _c: u32, _o: u32) -> Result<(), String> {
            Err("G31 does not select a fire animation".to_string())
        }
        fn homing_launched(&mut self, _o: u32, _w: u32, _r: u32) -> Result<(), String> {
            Err("G31 does not launch".to_string())
        }
        fn alternating_fire(&self, _weapon: u32) -> Result<Option<[u32; 2]>, String> {
            Ok(None)
        }
        fn infinite_ammo(&self, o: u32) -> Result<bool, String> {
            self.infinite.ok_or_else(|| format!("G31 does not answer 0x{o:08X}'s CheatInfiniteAmmo"))
        }
        fn projectile_base(&self, w: u32) -> Result<Option<(u16, u16)>, String> {
            self.base.ok_or_else(|| format!("G31 does not answer 0x{w:08X}'s WeaponProjectileBase"))
        }
        fn weapon_effects(&self, w: u32) -> Result<Option<crate::stats::WeaponEffects>, String> {
            Err(format!("G31 does not answer 0x{w:08X}'s WeaponEffects"))
        }
        fn muzzle_flash(&mut self, flash: MuzzleFlash) -> Result<(), String> {
            Err(format!("G31 does not spawn 0x{:08X}'s muzzle flash", flash.weapon))
        }
        fn shell_eject(&mut self, weapon: u32, _template: u32, _frame: [f32; 16]) -> Result<(), String> {
            Err(format!("G31 does not eject 0x{weapon:08X}'s shell"))
        }
        fn unported(&mut self, _u: FireUnported, _weapon: u32) {}
    }

    /// The host of the muzzle tests: the weapon record's byte, the WeaponEffects row and the hardpoint's answer, and the
    /// requests and hand-offs the shot made.
    struct FlashHost {
        byte_20: u8,
        effects: Option<crate::stats::WeaponEffects>,
        node: Option<[f32; 16]>,
        flashes: Vec<MuzzleFlash>,
        shells: Vec<(u32, u32, [f32; 16])>,
        unported: Vec<u32>,
    }

    impl FireHost for FlashHost {
        fn weapon_record(&self, _w: u32) -> Result<Option<WeaponRecord>, String> {
            Ok(Some(WeaponRecord { byte_20: self.byte_20 }))
        }
        fn weapon_frame(&self, _w: u32) -> Result<WeaponFrame, String> {
            Ok(WeaponFrame { pos: [1.0, 2.0, 3.0], stamp: 7, quat: [0.0, 1.0, 0.0, 0.0] })
        }
        fn weapon_node(&mut self, _w: u32, _hash: u32) -> Result<Option<[f32; 16]>, String> {
            Ok(self.node)
        }
        fn owner_actor(&mut self, _o: u32) -> Result<bool, String> {
            Ok(true)
        }
        fn owner_seated(&mut self, _o: u32) -> Result<bool, String> {
            Ok(false)
        }
        fn owner_node(&mut self, _o: u32, _hash: u32) -> Result<Option<[f32; 16]>, String> {
            Ok(None)
        }
        fn ordnance_guard(&self) -> u32 {
            1
        }
        fn current_players(&self) -> Result<u32, String> {
            Ok(1)
        }
        fn damage_key(&self, _t: u32) -> Result<Option<u32>, String> {
            Ok(None)
        }
        fn post_weapon_event(&mut self, _r: [u32; 4]) -> Result<(), String> {
            Ok(())
        }
        fn post_owner(&mut self, _r: [u32; 3]) -> Result<(), String> {
            Ok(())
        }
        fn post_fire_stance(&mut self, _r: [u32; 4], _b: u8) -> Result<(), String> {
            Ok(())
        }
        fn post_aim_wait(&mut self, _r: [u32; 7]) -> Result<(), String> {
            Ok(())
        }
        fn post_camera(&mut self, _r: [u32; 9]) -> Result<(), String> {
            Ok(())
        }
        fn fire_animation(&mut self, _c: u32, _o: u32) -> Result<(), String> {
            Ok(())
        }
        fn homing_launched(&mut self, _o: u32, _w: u32, _r: u32) -> Result<(), String> {
            Ok(())
        }
        fn alternating_fire(&self, _weapon: u32) -> Result<Option<[u32; 2]>, String> {
            Ok(None)
        }
        fn infinite_ammo(&self, _o: u32) -> Result<bool, String> {
            Ok(false)
        }
        fn projectile_base(&self, _w: u32) -> Result<Option<(u16, u16)>, String> {
            Ok(None)
        }
        fn weapon_effects(&self, _w: u32) -> Result<Option<crate::stats::WeaponEffects>, String> {
            Ok(self.effects)
        }
        fn muzzle_flash(&mut self, flash: MuzzleFlash) -> Result<(), String> {
            self.flashes.push(flash);
            Ok(())
        }
        fn shell_eject(&mut self, weapon: u32, template: u32, frame: [f32; 16]) -> Result<(), String> {
            self.shells.push((weapon, template, frame));
            Ok(())
        }
        fn unported(&mut self, u: FireUnported, _weapon: u32) {
            self.unported.push(u.address);
        }
    }

    /// One call of the round loop of a player's gun with `flags` and the host `host`; the shots it fired.
    fn shoot(flags: u16, host: &mut FlashHost) -> Result<bool, String> {
        let mut rw = RuntimeWeapon { owner: 0x4000_0001, player: 0x4000_0014, clip: 30, aim_dir: [0.0, 0.0, 1.0], ..RuntimeWeapon::default() };
        let mut rwp = RuntimeWeaponProjectile { flags: RWP_HUMAN_HELD | flags, cone_player: 0.98, cone_ai: 0.98, bullets_per_shot: 1, tracer_round: 1, interval: 0.1, ammo_template: 0x8000_AF92, barrel_cycle: 0xFF, ..Default::default() };
        let muzzle = Some(WeaponFrame { pos: [1.0, 2.0, 3.0], stamp: 1, quat: [0.0, 0.0, 0.0, 1.0] });
        let mut rng = Lcg::new(1);
        let mut spawn = |_t: u32, _f: &WeaponFrame, _p: &mut RoundParams, _: &mut Lcg| -> Result<u32, String> { Ok(0x7E00_0001) };
        fire_rounds(&mut rw, &mut rwp, 0x4000_5256, muzzle, &mut rng, host, &mut spawn)
    }

    const CARBINE_FLASH: crate::stats::WeaponEffects =
        crate::stats::WeaponEffects { muzzle_flash_hardpoint: 0xB148_6EF3, muzzle_flash_template: 0x8000_AED5, shell_eject_hardpoint: 0x3D10_6439, shell_eject_template: 0x9000_0081 };

    /// `0x0051A547`, `0x0051A55F`: a hard point the model does not answer (the Stinger's) leaves the weapon's own frame, by
    /// flag `0x10` as a copy, else as GetTransform writes it.
    #[test]
    fn a_weapon_without_its_hard_point_fires_from_its_own_frame() {
        let mut h = FlashHost { byte_20: 1, effects: None, node: None, flashes: Vec::new(), shells: Vec::new(), unported: Vec::new() };
        for (flags, stamp) in [(RWP_SCENE_OBJECT, 8), (0, 5)] {
            let rwp = RuntimeWeaponProjectile { flags, hard_point: 0xB148_6EF3, ..Default::default() };
            let mut out = WeaponFrame { pos: [0.0; 3], stamp: 4, quat: [0.0; 4] };
            muzzle_frame(&rwp, 1, 0, &mut out, &mut h).unwrap();
            assert_eq!(out, WeaponFrame { pos: [1.0, 2.0, 3.0], stamp, quat: [0.0, 1.0, 0.0, 0.0] });
        }
    }

    /// A drawn weapon whose RuntimeWeaponProjectile has flag `0x200` asks the host for one flash per shot, with the
    /// WeaponEffects' template and hardpoint and the hardpoint's frame, and with flag `0x100` for one shell; the magazine
    /// hide is reported and the shot goes on. Not drawn (bit 0 clear), or the flag clear, or no node: no flash, no shell.
    #[test]
    fn a_drawn_weapon_asks_for_one_muzzle_flash_per_shot() {
        let frame: [f32; 16] = std::array::from_fn(|i| i as f32 + 0.5);
        let host = |byte_20, effects, node| FlashHost { byte_20, effects, node, flashes: Vec::new(), shells: Vec::new(), unported: Vec::new() };

        let mut h = host(0x01, Some(CARBINE_FLASH), Some(frame));
        assert_eq!(shoot(0x0200 | 0x0100, &mut h), Ok(true));
        assert_eq!(h.flashes, [MuzzleFlash { owner: 0x4000_0001, weapon: 0x4000_5256, template: 0x8000_AED5, hardpoint: 0xB148_6EF3, frame }]);
        assert_eq!(h.shells, [(0x4000_5256, 0x9000_0081, frame)], "one shell, of the WeaponEffects' shell template");
        assert!(h.unported.is_empty());

        let mut h = host(0x01, Some(CARBINE_FLASH), Some(frame));
        assert_eq!(shoot(0x0200 | RWP_HIDE_MAGAZINE, &mut h), Ok(true));
        assert_eq!(h.flashes.len(), 1);
        assert_eq!(h.unported, [0x0051_ED10], "the magazine hide is reported, not stopped on");

        let mut h = host(0x04, Some(CARBINE_FLASH), Some(frame));
        assert_eq!(shoot(0x0200, &mut h), Ok(true));
        assert!(h.flashes.is_empty(), "the weapon was not drawn in the last frame: the gate (0x0051EB80) is closed");

        let mut h = host(0x01, Some(CARBINE_FLASH), Some(frame));
        assert_eq!(shoot(0x0000, &mut h), Ok(true));
        assert!(h.flashes.is_empty(), "flag 0x200 clear: no muzzle spawn (0x0051EBB9)");

        let mut h = host(0x01, Some(CARBINE_FLASH), None);
        assert_eq!(shoot(0x0200, &mut h), Ok(true));
        assert!(h.flashes.is_empty(), "the hardpoint lookup answered nothing: no spawn (0x0051EBF0)");
        let mut h = host(0x04, Some(CARBINE_FLASH), Some(frame));
        assert_eq!(shoot(0x0100, &mut h), Ok(true));
        assert!(h.shells.is_empty(), "the weapon was not drawn: no shell either");
    }

    /// CanReload `0x0051F520` and the dry-fire test `0x0051DD00` as their listings read (`ws-weapons48/d_51f520.asm`,
    /// `ws-weapons45/d_helpers.asm`): each condition flips the answer alone; a NaN delay passes CanReload (`jbe`) and
    /// fails the dry fire (`jb`).
    #[test]
    fn can_reload_and_the_dry_fire_test_read_as_listed() {
        let gun = RuntimeWeapon { owner: 0x4000_0001, clip: 10, reserve: 2, ..RuntimeWeapon::default() };
        let host = |base: Option<(u16, u16)>, infinite: bool| G31Host { base: Some(base), infinite: Some(infinite), ..G31Host::default() };
        let base = Some((30, 5));
        let reload = |rw: RuntimeWeapon, inv: Option<InventoryWords>, h: &G31Host| can_reload(7, Some(&rw), inv.as_ref(), h).unwrap();
        assert!(reload(gun, None, &host(base, false)));
        assert!(!can_reload(0, Some(&gun), None, &host(base, false)).unwrap(), "guid 0");
        assert!(!can_reload(7, None, None, &host(base, false)).unwrap(), "no RuntimeWeapon row");
        assert!(!reload(gun, None, &host(None, false)), "no WeaponProjectileBase row");
        assert!(!reload(RuntimeWeapon { flags: 0x10, ..gun }, None, &host(base, false)), "the trigger held");
        assert!(!reload(RuntimeWeapon { flags: 1, ..gun }, None, &host(base, false)), "thrown");
        assert!(!reload(RuntimeWeapon { state: 1, ..gun }, None, &host(base, false)), "reloading");
        assert!(!reload(RuntimeWeapon { clip: 30, ..gun }, None, &host(base, false)), "a full clip");
        assert!(!reload(RuntimeWeapon { fire_delay: 0.1, ..gun }, None, &host(base, false)), "a delay above 0");
        assert!(reload(RuntimeWeapon { fire_delay: f32::NAN, ..gun }, None, &host(base, false)), "a NaN delay passes");
        let dry = RuntimeWeapon { reserve: 0, ..gun };
        assert!(!reload(dry, None, &host(base, false)), "no reserve");
        assert!(reload(dry, None, &host(base, true)), "no reserve, CheatInfiniteAmmo");
        assert!(reload(dry, None, &host(Some((30, 0xFFFF)), false)), "no reserve, an infinite one");
        assert!(!reload(gun, Some(InventoryWords { flags: 4, ..InventoryWords::default() }), &host(base, false)), "a draw");
        assert!(reload(gun, Some(InventoryWords { flags: 0x10, ..InventoryWords::default() }), &host(base, false)), "the fire lock");

        let empty = RuntimeWeapon { clip: 0, reserve: 0, ..gun };
        let dry_fire = |rw: RuntimeWeapon, h: &G31Host| dry_fire_test(7, Some(&rw), h).unwrap();
        assert!(dry_fire(empty, &host(base, false)));
        assert!(dry_fire(RuntimeWeapon { fire_delay: -1.0, ..empty }, &host(base, false)));
        assert!(!dry_fire(RuntimeWeapon { fire_delay: f32::NAN, ..empty }, &host(base, false)), "a NaN delay");
        assert!(!dry_fire(RuntimeWeapon { fire_delay: 0.1, ..empty }, &host(base, false)));
        assert!(!dry_fire(RuntimeWeapon { clip: 1, ..empty }, &host(base, false)));
        assert!(!dry_fire(RuntimeWeapon { reserve: 1, ..empty }, &host(base, false)));
        assert!(!dry_fire(RuntimeWeapon { state: 1, ..empty }, &host(base, false)), "reloading");
        assert!(!dry_fire(empty, &host(base, true)), "CheatInfiniteAmmo");
        assert!(!dry_fire(empty, &host(Some((30, 0xFFFF)), false)), "an infinite reserve");
        assert!(!dry_fire(empty, &host(None, false)), "no WeaponProjectileBase row");
        assert!(!dry_fire_test(7, None, &host(base, false)).unwrap(), "no RuntimeWeapon row");
    }

    /// The key G31 moves a weapon's owner to for its rows without an inventory, and its weapon key with no
    /// RuntimeWeapon row (the generator checks both have none in either capture).
    const G31_NO_INV_OWNER: u32 = 0x7FFF_FF01;
    const G31_NO_RW: u32 = 0x7FFF_FF03;

    /// Gate G31: [`trigger_press`] (`0x0051DE30` → `0x00694080`), [`can_fire`] (`0x0051E190`) and [`set_aim_target`]
    /// (`0x0051FE70`) against the exe's bytes run on the MM Assault Rifle and the NG Carbine (generator
    /// `weapons_damage/gates/gen_g31_trigger_press.py` in the notes repo): every row's answer, the RuntimeWeapon bytes,
    /// the inventory's weapon in use and the posts, bit for bit.
    #[test]
    fn the_mapper_weapon_calls_match_the_bytes() {
        let table = include_str!("../gate_data/weapons/g31_trigger_press.tsv");
        let mut weapons: Vec<(String, u32, RuntimeWeapon, RuntimeWeaponProjectile, InventoryWords)> = Vec::new();
        let (mut np, mut nc, mut na) = (0, 0, 0);
        for line in table.lines().skip(1) {
            if line.starts_with("# AR ") || line.starts_with("# Carbine ") {
                let w: Vec<&str> = line.split_whitespace().collect();
                let field = |key: &str| w.iter().rev().find_map(|t| t.strip_prefix(key)).unwrap_or_else(|| panic!("{line}: no {key}"));
                let rw = bytes(field("rw="));
                let p = bytes(field("rwp="));
                let i = bytes(field("inv="));
                let v3 = |b: &[u8], o: usize| [lef(b, o), lef(b, o + 4), lef(b, o + 8)];
                let weapon = RuntimeWeapon {
                    aim_target: v3(&rw, 0x00),
                    aim_dir: v3(&rw, 0x0C),
                    owner: le32(&rw, 0x18),
                    player: le32(&rw, 0x1C),
                    last_round: le32(&rw, 0x20),
                    reserve: le16(&rw, 0x24),
                    flags: rw[0x26],
                    parent: le32(&rw, 0x28),
                    fire_delay: lef(&rw, 0x2C),
                    clip: le16(&rw, 0x30),
                    state: rw[0x32],
                };
                let rwp = RuntimeWeaponProjectile { flags: le16(&p, 0x50), ..Default::default() };
                let inv = InventoryWords { primary: le32(&i, 0x00), vehicle: le32(&i, 0x08), in_use: le32(&i, 0x20), equip_action: le32(&i, 0x24), flags: le32(&i, 0x2C) };
                weapons.push((w[1].to_string(), hex(field("guid="), line), weapon, rwp, inv));
                continue;
            }
            if line.starts_with('#') {
                continue;
            }
            let c: Vec<&str> = line.split('\t').collect();
            let (_, guid, base, base_rwp, base_inv) = weapons.iter().find(|(n, ..)| n == c[1]).unwrap_or_else(|| panic!("{line}: unknown weapon"));
            let (guid, mut rw, mut rwp, mut inv) = (*guid, *base, *base_rwp, *base_inv);
            match c[0] {
                "p" => {
                    rw.flags = hex(c[2], line) as u8;
                    rw.state = hex(c[3], line) as u8;
                    inv.in_use = hex(c[4], line);
                    inv.flags = hex(c[5], line);
                    rwp.flags = hex(c[6], line) as u16;
                    let has_inv = c[7] == "1";
                    if !has_inv {
                        rw.owner = G31_NO_INV_OWNER;
                    }
                    let mut host = G31Host::default();
                    let recs = FireRecords { weapon: &mut rw, rwp: Some(&mut rwp), inventory: has_inv.then_some(&mut inv), rt_human: None };
                    let al = trigger_press(recs, guid, c[8] == "1", &mut host).unwrap_or_else(|e| panic!("{line}: {e}"));
                    let posts = if host.posts.is_empty() { "-".to_string() } else { host.posts.join(";") };
                    let got = [u8::from(al).to_string(), format!("0x{:02X}", rw.flags), format!("0x{:02X}", rw.state), format!("0x{:08X}", inv.in_use), posts];
                    assert_eq!(got.to_vec(), c[9..14].to_vec(), "{line}");
                    np += 1;
                }
                "c" => {
                    let g = match c[2] {
                        "own" => guid,
                        "none" => G31_NO_RW,
                        "zero" => 0,
                        o => panic!("{line}: {o}"),
                    };
                    rw.clip = c[3].parse().unwrap_or_else(|e| panic!("{line}: {e}"));
                    rw.fire_delay = hexf(c[4], line);
                    rw.state = hex(c[5], line) as u8;
                    inv.in_use = hex(c[6], line);
                    inv.flags = hex(c[7], line);
                    let has_inv = c[8] == "1";
                    let row = (g == guid).then_some(&rw);
                    let al = can_fire(g, row, has_inv.then_some(&inv), &G31Host::default()).unwrap_or_else(|e| panic!("{line}: {e}"));
                    assert_eq!(u8::from(al).to_string(), c[9], "{line}");
                    nc += 1;
                }
                "a" => {
                    let g = match c[2] {
                        "own" => guid,
                        "none" => G31_NO_RW,
                        "zero" => 0,
                        o => panic!("{line}: {o}"),
                    };
                    rw.flags = hex(c[3], line) as u8;
                    rw.aim_target = [hexf(c[4], line), hexf(c[5], line), hexf(c[6], line)];
                    let point = [hexf(c[7], line), hexf(c[8], line), hexf(c[9], line)];
                    let al = set_aim_target(g, (g == guid).then_some(&mut rw), point);
                    let got = [u8::from(al).to_string(), format!("0x{:02X}", rw.flags)]
                        .into_iter()
                        .chain(rw.aim_target.iter().map(|v| format!("0x{:08X}", v.to_bits())))
                        .collect::<Vec<_>>();
                    assert_eq!(got, c[10..15].to_vec(), "{line}");
                    na += 1;
                }
                other => panic!("{line}: row kind {other}"),
            }
        }
        assert_eq!(weapons.len(), 2, "two weapons");
        assert_eq!((np, nc, na), (4608, 10800, 216), "G31 rows");
    }

    /// Gate G34: [`dry_fire`] (`0x0051F4F0` → the body `0x00499680`, as the mid-mission capture resolves its slot) posts
    /// `{guid, 0x12EBCA98, 0, 0}` through `0x00520DB0` and returns on every row. The body reads no record, so the weapon's
    /// state, the guid 0 and the guid with no RuntimeWeapon row make no difference. The rows and their generator are
    /// `weapons_damage/gates/gen_g34_dry_fire.py` (the notes repo); its `--ng-slot` control must stop.
    #[test]
    fn the_dry_fire_matches_the_exes_body() {
        let table = include_str!("../gate_data/weapons/g34_dry_fire.tsv");
        let hex = |s: &str| u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap();
        let mut rows = 0;
        for line in table.lines().filter(|l| l.starts_with("d\t")) {
            let c: Vec<&str> = line.split('\t').collect();
            assert_eq!(c.len(), 7, "{line}");
            assert_eq!((c[4], c[6]), ("1", "0"), "{line}: returns 1, writes nothing outside the stack");
            let mut host = G31Host::default();
            dry_fire(hex(c[2]), &mut host).unwrap_or_else(|e| panic!("{line}: {e}"));
            assert_eq!(host.posts.join(";"), c[5], "{line}");
            rows += 1;
        }
        assert_eq!(rows, 13, "G34 rows");
    }
}
