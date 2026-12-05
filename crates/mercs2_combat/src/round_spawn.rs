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
//! `FUN_00531CC0`, comes in as a closure ([`unported_init`] until it is ported).
//! Gate G22 (`docs/reverse_engineer/weapons_damage/gates/gen_g22_round_spawn.py` in the notes repository)
//! runs `FUN_00531850` from the exe's bytes on the mid-mission capture.

use hecs::World;

use crate::components::{RuntimeProjectile, WeaponFrame};
use crate::projectile::FlightState;
use crate::stats::ProjectilePhysics;

/// `0x00531626`: the pool holds at most this many rounds.
pub const POOL_CAP: usize = 0x50;
/// `[0x00D1B28C]` = 75 (static `.data`, the same in both captures): the cap on [`RoundSpawn::pooled`].
pub const POOLED_CAP: i32 = 0x4B;
/// `[0x00D1BE1C]` = 30 (static `.data`, the same in both captures): the cap on [`RoundSpawn::unpooled`].
pub const UNPOOLED_CAP: i32 = 0x1E;

/// The VM fragment at `0x006BC350` (`call 0x01A53CE0`) yields the mask the take ANDs into a reused
/// round's pool flags, then ORs `0x4` in. The X360 twin `FUN_82297730` writes `w & 0xCFFF | 0xA000` there:
/// in use, bit 2 set, bits 2 and 3 of the PC layout cleared first (its bitfields are the PC's bit-reversed).
/// The mask value is INFERRED from that twin; bits 2 and 3 are the only bits the two choices that agree with the
/// `or ecx,4` (`0xFFF3`, `0xFFF7`) differ on, and the OR sets bit 2 either way.
const TAKE_MASK: u16 = 0xFFF3;

/// The spawn parameters, the 0x20-byte record `FUN_0051E550` builds at `[esp+0x48]` and passes as the second
/// argument. The spawn reads `+0x14` and `+0x1C` and writes `+0x18` and `+0x1C`. The other fields are
/// `FUN_00531CC0`'s (`notes_projectile.md` §1.4).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RoundParams {
    /// `+0x00`: the fire delay's overshoot, seconds (the round is advanced by speed × this).
    pub overshoot: f32,
    /// `+0x04`: the speed, when above 0.
    pub speed: f32,
    /// `+0x08`: the shooter.
    pub shooter: u32,
    /// `+0x0C`: compared with the shooter by `FUN_00531CC0`.
    pub owner: u32,
    /// `+0x10`: the guid `FUN_00531CC0` stores at the record's `+0x74`.
    pub weapon: u32,
    /// `+0x14`: nonzero for a hero-fired round. The caps are not applied when it is set (`0x00531925`).
    pub player: u32,
    /// `+0x18`: the AmmoTemplate, written by the spawn (`0x00531A9D`).
    pub template: u32,
    /// `+0x1C`: the flags. In: `0x2` poolable and counted, `0x4` with a model. Out: `0x8` the template
    /// has a PhysicalLink, `0x10` a `_PropPhysics`, `0x40` the round is in the pool, `0x80` the pool
    /// entry's model bit (`0x00531A55`–`0x00531AA0`).
    pub flags: u32,
}

/// One entry of the pool table `0x00ED9718` (stride `0x10`). `+0x08` (a pointer the pool tick
/// `FUN_005316B0` links into a list; the add writes 0) is not held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PoolEntry {
    /// `+0x00`: the AmmoTemplate.
    pub template: u32,
    /// `+0x04`: the round's guid.
    pub key: u32,
    /// `+0x0C`: bit 0 in flight, bit 1 with a model, bit 2 relaunched with a model; bits 3–15 the add
    /// keeps from what the slot held.
    pub flags: u16,
    /// `+0x0E`: frames idle, counted by the pool tick. The add leaves it as the slot held it.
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
        true
    }
}

/// The spawn's state across frames.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoundSpawn {
    pub pool: RoundPool,
    /// `[0x01175DF8]`: counted pooled spawns, capped by [`POOLED_CAP`]. Nothing in `FUN_00531850` lowers
    /// it, and its other writers have not been read. 4 in the mid-mission capture, which holds 37 pooled rounds.
    pub pooled: i32,
    /// `[0x01175DFC]`: counted spawns outside the pool without a `_PropPhysics`, capped by
    /// [`UNPOOLED_CAP`].
    pub unpooled: i32,
}

/// A SceneObject row (container `0x017C02D8`) as the spawn reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SceneObjectRow {
    /// `+0x14`: the template.
    pub template: u32,
    /// `+0x18`: the state word. A relaunched round is activated unless `& 0x3000` is `0x2000`.
    pub state: u16,
}

/// What the spawn reads and calls outside the crate. The row queries answer a guid's OWN row only. The
/// fallback to the template is the exe's, in [`resolve`] and its siblings.
pub trait RoundHost {
    /// Whether the PhysicalLink iterator (`FUN_006499F0` on container `0x00DF6D88`) yields a first row
    /// of `guid`'s own (`FUN_00648D80`, then the iterator's skip test `0x00649B29`–`0x00649B78`).
    fn physical_link_row(&self, guid: u32) -> bool;
    /// Whether `guid` has its own `_PropPhysics` row (container `0x017BC138`).
    fn prop_physics_row(&self, guid: u32) -> bool;
    /// `guid`'s own ModelName row (container `0x00DF6C08`): its word.
    fn model_name_row(&self, guid: u32) -> Option<u32>;
    /// `guid`'s own ProjectilePhysics row (`0x017BCB88`).
    fn projectile_physics_row(&self, guid: u32) -> Option<ProjectilePhysics>;
    /// `guid`'s own HibernationControl row (`0x017BD178`): its first u16, the Distance.
    fn hibernation_row(&self, guid: u32) -> Option<u16>;
    /// Whether `guid` has its own FlightNoise row (`0x017BCBD8`).
    fn flight_noise_row(&self, guid: u32) -> bool;
    /// `guid`'s SceneObject.
    fn scene_object(&self, guid: u32) -> Option<SceneObjectRow>;
    /// `FUN_00434F80`: the SceneObject's frame as it writes it: position, the word at `+0x0C`, rotation.
    fn scene_frame(&self, guid: u32) -> Result<WeaponFrame, String>;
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
    fn mark_sound(&mut self, guid: u32);
}

/// `FUN_006654B0`: `guid`'s SceneObject template, 0 for a guid that is not above 0 as a signed word (every
/// template key) or has no SceneObject.
fn scene_template(host: &impl RoundHost, guid: u32) -> u32 {
    if (guid as i32) <= 0 {
        return 0;
    }
    host.scene_object(guid).map_or(0, |s| s.template)
}

/// `FUN_005857E0` on a container whose `[+0x08]` bit 3 is clear: the slow path `FUN_00649C00`. Own row,
/// else, when [`scene_template`] gives a template, the template's own row (`0x0064A5C0` →
/// `0x00533C20`, a plain probe: one hop). ProjectilePhysics, DamageKey, HibernationControl,
/// FlightNoise, `_PropPhysics` and ControllerVelocity all have the bit clear in both captures.
pub fn resolve<T>(host: &impl RoundHost, guid: u32, row: impl Fn(u32) -> Option<T>) -> Option<T> {
    if let Some(r) = row(guid) {
        return Some(r);
    }
    match scene_template(host, guid) {
        0 => None,
        t => row(t),
    }
}

/// `FUN_006496B0` on the ModelName container (`[+0x08]` bit 3 clear): own row, else for a guid not below
/// 0 the same lookup on its [`scene_template`] (recursive; a template key is below 0, so it stops
/// there). The spawn then reads the row's word, or `[0x00DF6C84]` = 0 for no row (`0x005318F0`).
fn model_name(host: &impl RoundHost, guid: u32) -> u32 {
    let mut g = guid;
    loop {
        if let Some(w) = host.model_name_row(g) {
            return w;
        }
        if (g as i32) < 0 {
            return 0;
        }
        match scene_template(host, g) {
            0 => return 0,
            t => g = t,
        }
    }
}

/// `FUN_006499F0(it, 0x00DF6D88, 1, 1)` (`0x0053185B`–`0x00531876`): the PhysicalLink iterator, falling
/// back once to the template for a guid above 0 (`0x00649AE8`–`0x00649B20`).
fn physical_link(host: &impl RoundHost, guid: u32) -> bool {
    if host.physical_link_row(guid) {
        return true;
    }
    if (guid as i32) <= 0 {
        return false;
    }
    match host.scene_object(guid).map_or(0, |s| s.template) {
        0 => false,
        t => host.physical_link_row(t),
    }
}

/// `FUN_00824790`: copy a frame. The position goes through the x87 stack (`fld`/`fstp`), which quiets a
/// signalling NaN (the x87 load's defined behaviour with the invalid exception masked; G22 feeds no NaN, so
/// this is INFERRED); the rotation is copied by `movq`; the counter becomes `max(dst, src) + 1`.
fn copy_frame(dst: &mut WeaponFrame, src: &WeaponFrame) {
    fn x87(v: f32) -> f32 {
        let b = v.to_bits();
        if b & 0x7F80_0000 == 0x7F80_0000 && b & 0x007F_FFFF != 0 {
            f32::from_bits(b | 0x0040_0000)
        } else {
            v
        }
    }
    let stamp = dst.stamp.max(src.stamp).wrapping_add(1);
    dst.pos = src.pos.map(x87);
    dst.quat = src.quat;
    dst.stamp = stamp;
}

/// `FUN_00531BE0(key, params)`: register a newly spawned round in the RuntimeProjectile container.
/// With no ProjectilePhysics or no HibernationControl (each [`resolve`]d) nothing is registered.
/// Otherwise the record is `FUN_0052FB80`'s and the round's components are read:
/// - `FUN_0052FB80` zeroes the record and reads the SceneObject's frame (`FUN_00434F10`: its counter is
///   the read word, or 1 for 0, plus 1). The flags become `(flags & 0xFFFFC140) | 0x140`.
/// - The record is built on the stack, so the bits that AND keeps are the stack's bytes. In the exe,
///   bits 14–31 of `+0x9C` carry them for the round's life (catalogued). The port holds 0 there.
/// - `0x2000` is the spawn flags' `0x2`; `+0x80` is GravityScale; `+0x88` is the Distance as a float;
///   `0x400` is set.
/// - `0x20` is set when the round has a FlightNoise; `0x80` is the spawn flags' `0x40`.
/// - Then the insert `FUN_00532DE0` (`FUN_0064A600`).
fn register(world: &mut World, state: &mut FlightState, host: &impl RoundHost, key: u32, params: &RoundParams) -> Result<(), String> {
    let pp = resolve(host, key, |g| host.projectile_physics_row(g));
    let hc = resolve(host, key, |g| host.hibernation_row(g));
    let (Some(pp), Some(hc)) = (pp, hc) else { return Ok(()) };
    let mut pose = host.scene_frame(key)?;
    pose.stamp = pose.stamp.max(1).wrapping_add(1);
    let mut flags = 0x140;
    flags = (flags & !0x2000) | ((params.flags << 12) & 0x2000);
    flags |= 0x400;
    let noise = resolve(host, key, |g| host.flight_noise_row(g).then_some(())).is_some();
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
        gravity_scale: pp.gravity_scale,
        speed: 0.0,
        hibernation: f32::from(hc),
        flags,
    };
    match state.table.entity(key) {
        Some(e) => {
            *world.get::<&mut RuntimeProjectile>(e).map_err(|_| format!("round 0x{key:08X}: its entity {e:?} has no RuntimeProjectile"))? = rec;
        }
        None => {
            let e = world.spawn((rec,));
            state.table.insert(key, e);
        }
    }
    Ok(())
}

/// `FUN_00531CC0` as an argument of [`spawn_round`] while it is unported: an error by name.
pub fn unported_init(key: u32, _rec: &mut RuntimeProjectile, _params: &RoundParams) -> Result<(), String> {
    Err(format!(
        "round 0x{key:08X}: FUN_00531850 0x00531BA3: the record init FUN_00531CC0 (speed, shooter, hero bit, FlightNoise, \
         physical projectile, below-water kill) is not ported"
    ))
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
/// 7. `init` (`FUN_00531CC0`) finishes the record, and the key is returned.
pub fn spawn_round(
    world: &mut World,
    state: &mut FlightState,
    host: &mut impl RoundHost,
    template: u32,
    xf: &WeaponFrame,
    params: &mut RoundParams,
    init: impl FnOnce(u32, &mut RuntimeProjectile, &RoundParams) -> Result<(), String>,
) -> Result<u32, String> {
    let linked = physical_link(host, template);
    let prop = resolve(&*host, template, |g| host.prop_physics_row(g).then_some(())).is_some();
    let pooled = !linked && !prop && params.flags & 2 != 0;
    if model_name(host, template) == 0 {
        params.flags &= !4;
    }
    if params.flags & 2 != 0 && params.player == 0 {
        let full = if pooled { state.spawn.pooled >= POOLED_CAP } else { !prop && state.spawn.unpooled >= UNPOOLED_CAP };
        if full {
            return Ok(0);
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
            return Ok(0);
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
    if host.scene_object(key).is_none() {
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
        let state_word = host.scene_object(key).map_or(0, |s| s.state);
        if state_word & 0x3000 != 0x2000 {
            host.activate(key)?;
        }
        host.mark_sound(key);
    }
    init(key, &mut rec, params)?;
    *world.get::<&mut RuntimeProjectile>(e).map_err(|_| format!("round 0x{key:08X}: its entity {e:?} has no RuntimeProjectile"))? = rec;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::{BTreeMap, BTreeSet};

    use super::*;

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
            gravity_scale: f(w[15]),
            speed: f(w[16]),
            hibernation: f(w[17]),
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

    impl RoundHost for Host {
        fn physical_link_row(&self, guid: u32) -> bool {
            guid == self.template && self.linked
        }
        fn prop_physics_row(&self, guid: u32) -> bool {
            guid == self.template && self.prop
        }
        fn model_name_row(&self, guid: u32) -> Option<u32> {
            (guid == self.template).then_some(self.model)
        }
        fn projectile_physics_row(&self, guid: u32) -> Option<ProjectilePhysics> {
            if guid == self.worker { self.pp } else { None }
        }
        fn hibernation_row(&self, guid: u32) -> Option<u16> {
            if guid == self.worker { self.hc } else { None }
        }
        fn flight_noise_row(&self, guid: u32) -> bool {
            guid == self.worker && self.noise
        }
        fn scene_object(&self, guid: u32) -> Option<SceneObjectRow> {
            self.scenes.get(&guid).copied()
        }
        fn scene_frame(&self, guid: u32) -> Result<WeaponFrame, String> {
            assert_eq!(guid, self.worker);
            let mut w = SCENE_FRAME;
            w[3] = self.frame_word;
            Ok(frame(&w))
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
        fn mark_sound(&mut self, guid: u32) {
            if self.sounds.contains(&guid) {
                self.marked.push(guid);
            }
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
            let got = resolve(&host, key, |g| owners.contains(&g).then_some(g));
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
                    pool0.entries[i] = PoolEntry { template: hex(c[2]), key: hex(c[3]), flags: hex(c[4]) as u16, age: hex(c[5]) as u16 };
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
            let got = spawn_round(&mut world, &mut state, &mut host, template, &frame(&XF), &mut params, |key, rec, _| {
                // a new round reaches the init only through the insert
                if !table_before.contains(&key) {
                    calls.borrow_mut().push(format!("I:0x{key:08X}"));
                }
                calls.borrow_mut().push(format!("C:0x{key:08X}"));
                *at_init.borrow_mut() = Some(*rec);
                Ok(())
            })
            .unwrap_or_else(|err| panic!("{line}: {err}"));
            // the exe's order: W, I (a new round) or T, A (a relaunched one), C; the generator appends R and S
            // after the run
            let mut ordered: Vec<String> = host.calls.borrow().iter().filter(|s| s.starts_with('W')).cloned().collect();
            ordered.extend(calls.borrow().iter().filter(|s| s.starts_with('I')).cloned());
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
                    PoolEntry { template: hex(f[1]), key: hex(f[2]), flags: hex(f[3]) as u16, age: hex(f[4]) as u16 };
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

    /// While `FUN_00531CC0` is unported, a spawn that reaches it is an error naming it.
    #[test]
    fn a_spawn_stops_at_the_unported_record_init() {
        let mut host = Host { template: 0x8000_569F, worker: 0x4004_B001, pp: Some(pp(0)), hc: Some(300), ..Host::default() };
        host.scenes.insert(0x4004_B001, SceneObjectRow { template: 0x8000_569F, state: 0 });
        let (mut world, mut state) = (World::new(), FlightState::default());
        let mut params = RoundParams { flags: 0x6, ..RoundParams::default() };
        let err = spawn_round(&mut world, &mut state, &mut host, 0x8000_569F, &frame(&XF), &mut params, unported_init).unwrap_err();
        assert!(err.contains("FUN_00531CC0"), "{err}");
    }
}
