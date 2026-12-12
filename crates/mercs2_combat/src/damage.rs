//! Damage / explosion applier — the **recovered sibling-engine solver** (code map §5).
//!
//! # Provenance & honesty boundary (read this)
//! The Mercs2 per-hit damage/explosion solver (`ApplyDamageToPrimaryHealth` / `ApplyDamageToNodeHealth`
//! / `ApplyExplosionToBodies` / `PhysicsCreateExplosion`) is SecuROM-thunked / string-only in retail, so
//! it was long the documented **wall**. The **algorithm** is now recovered first-hand from the
//! **fully-decompiled sibling engine** — The Saboteur / Pandemic "WildStar" 2008 Xbox-360 devkit, whose
//! `WSDamageable::ApplyDamage` / `WSExplosion::CreateExplosion` / `Update` / `AddVictim` /
//! `WSPhysicsObject::ApplyHitForce` decompile with **zero bad instructions** (24 fns;
//! [`docs/reverse_engineer/saboteur_damage_solver_symbol_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/saboteur_damage_solver_symbol_map.md)).
//!
//! The Mercs2 **Jul-08 Xenon prototype** (`Mercs2_Xenon_P`, un-DRM'd) **confirms this exact pipeline by
//! name** — its profiler-scope registration `@0x8237f400` enumerates
//! `GetExplosionCollector`/`ProcessExplosionCast`/`ProcessDamageShadowCast`/`ApplyExplosionToBodies`/
//! `ApplyExplosionToPrimary`/`AppendToForceList`/`PhysicsCreateExplosion` and, crucially,
//! **`ApplyDamageToPrimaryHealth` vs `ApplyDamageToNodeHealth` + `LookupNodeIdFromBodyId`** — the Mercs2
//! two-tier hull-vs-node health split (`RuntimeHealth` + `RuntimeNodeHealth`). So the *structure* here is
//! Mercs2-faithful; the *numeric constants* are the ones the WildStar `.rdata` yielded (`1/30` stagger,
//! `1.5 s` lifetime, force floor `200`, linear falloff, 32-victim cap). The Mercs2 numeric bodies
//! themselves are **not** statically readable (they are genuine VMX128 in the prototype, and a full BSim
//! cross-fork match was tried and fell below the noise floor — see the symbol map), so each such
//! constant is marked `// CONFIRM-LIVE:` and listed in this crate's report.
//!
//! `// WILDSTAR:` marks a shape or number taken from that recovery. Outputs are the ones the exe is
//! known to produce: it lowers health via the destruction bridge (`FUN_0066f220 → … → FUN_006696a0`,
//! `RuntimeHealth.cur` at `+0x04`, stride `0xc`) and posts `DamageMsg 0xC6507EE1` /
//! `DestroyMsg 0x1ED7AD78` into the destruction FSM (§5.3A).

use glam::Vec3;
use hecs::{Entity, World};

use mercs2_core::event::{Event, EventArg, EventBus};
use mercs2_core::PhysicsQuery;
use mercs2_core::Transform;

use crate::components::{RuntimeProjectile, PF_DYING};
use crate::events::{DAMAGE_MSG, DESTROY_MSG};
use crate::projectile::ProjectileTable;
use crate::round_spawn::{KillRecord, KILL_HEALTH};
use mercs2_core::Health;

/// The recovered damage taxonomy (`DamageKeyEnum`, code map §5.1 — the enum members are exact; the
/// per-key solver behaviour is confirm-live). Drives the destruction reaction a hit triggers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DamageKey {
    /// Standard blast.
    Explosion,
    /// Large-calibre bullet (rifles/MGs).
    BulletLarge,
    /// Anti-materiel round.
    BulletAM,
    /// Rocket warhead.
    RocketLarge,
    /// Large blast (heavy ordnance).
    ExplosionLarge,
    /// Vehicle wheel burnout (contact).
    WheelBurnout,
    /// Bunker-buster.
    BunkerBuster,
}

impl DamageKey {
    /// The raw enum ordinal, for posting on the event bus (the exe keys the destruction reaction on
    /// this). Order matches the code map §5.1 listing.
    pub fn ordinal(self) -> u32 {
        match self {
            DamageKey::Explosion => 0,
            DamageKey::BulletLarge => 1,
            DamageKey::BulletAM => 2,
            DamageKey::RocketLarge => 3,
            DamageKey::ExplosionLarge => 4,
            DamageKey::WheelBurnout => 5,
            DamageKey::BunkerBuster => 6,
        }
    }
}

/// Explosion size taxonomy (Xbox debug menu, code map §5.1) — a coarse size band for FX/audio, derived
/// from the blast radius. Names are exact; the radius thresholds are `// CONFIRM-LIVE:` bands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExplosionSize {
    Tiny,
    Small,
    Grenade,
    Vs,
    Large,
    Huge,
}

impl ExplosionSize {
    /// Classify by radius. `// CONFIRM-LIVE:` the exact band edges are the exe's, not captured.
    pub fn from_radius(radius: f32) -> Self {
        match radius {
            r if r < 1.0 => ExplosionSize::Tiny,
            r if r < 3.0 => ExplosionSize::Small,
            r if r < 6.0 => ExplosionSize::Grenade,
            r if r < 10.0 => ExplosionSize::Vs,
            r if r < 18.0 => ExplosionSize::Large,
            _ => ExplosionSize::Huge,
        }
    }
}

/// Recovered explosion timing / force constants (`// WILDSTAR:` from `WSExplosion::Update`/`AddVictim`/
/// `CreateExplosion`, resolved from `.rdata`; the Mercs2 numeric bodies are VMX128/BSim-blocked so these
/// are the sibling-engine values — `// CONFIRM-LIVE:` vs a Mercs2 live capture). Named here so the
/// deferred-staggered blast system and the ragdoll impulse consume one source of truth.
pub mod wildstar {
    /// Per-victim apply delay = `dist * STAGGER_SECS_PER_METER`: the blast "travels" at 30 u/s, so
    /// nearer victims are hit first (`WSExplosion::Update` counts this per-victim delay down to 0).
    /// `// CONFIRM-LIVE:` the `1/30` constant is WildStar's.
    pub const STAGGER_SECS_PER_METER: f32 = 1.0 / 30.0;
    /// Explosion lifetime / defer window — it processes its victim list for this long, then frees itself
    /// (`WSExplosion::Update` `timer@0x1c >= 1.5`). `// CONFIRM-LIVE:` WildStar's `1.5 s`.
    pub const LIFETIME_SECS: f32 = 1.5;
    /// Ragdoll impulse magnitude floor: `mag = max(damage_amount, FORCE_FLOOR)` before the 7-bone
    /// spread. `// CONFIRM-LIVE:` WildStar's `200`.
    pub const FORCE_FLOOR: f32 = 200.0;
    /// Max victims one explosion tracks at once (`WSExplosion` `victimCount@0x2c < 0x20 = MAX_VICTIM`).
    pub const MAX_VICTIMS: usize = 32;
}

// ---------------------------------------------------------------------------
// Per-target mitigation & the two-tier health split (recovered structure)
// ---------------------------------------------------------------------------

/// `WSDamageableBlueprint::damageScale@0x8` — the **per-target vulnerability multiplier** the recovered
/// core formula multiplies into every hit: `health -= amount * damageScale`. Carried on the victim; a
/// victim without one takes damage at scale `1.0`. `// WILDSTAR:` `WSDamageable::ApplyDamage`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DamageScale(pub f32);

impl Default for DamageScale {
    fn default() -> Self {
        DamageScale(1.0)
    }
}

/// `WSDamageable::flags@0xC & 0x80` — the invincible / not-`AcceptsDamageOfThisType` gate. A victim
/// carrying this marker takes **no** primary-health damage (the recovered applier's first guard). Modelled
/// as an opt-in marker; most entities don't carry it. `// WILDSTAR:` `ApplyDamage` gate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Invulnerable;

/// `RuntimeNodeHealth` — the **per-node health pool** of the Mercs2 two-tier split
/// (`ApplyDamageToNodeHealth`, `NodeHealth` ECS pool `11264`; confirmed by the Xenon prototype scope
/// names). A destructible object has a primary hull [`Health`] plus, optionally, this per-node pool for
/// parts that can be shot off independently (a turret, a wheel, a wing). `// WILDSTAR:` the recovered
/// solver splits `ApplyDamageToPrimaryHealth` (hull) from `ApplyDamageToNodeHealth` (parts, which
/// **tally** their hits rather than killing the whole object — `flags & 0x80` part nodes bump
/// `hits@0xE` instead of calling `Die`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NodeHealth {
    /// Current node HP.
    pub cur: f32,
    /// Max node HP.
    pub max: f32,
    /// Hit tally once the node reaches zero (part nodes tally instead of dying — `hits@0xE`).
    pub hits: u16,
}

impl NodeHealth {
    pub fn new(max: f32) -> Self {
        NodeHealth { cur: max, max, hits: 0 }
    }
    pub fn is_dead(&self) -> bool {
        self.cur <= 0.0
    }
}

/// An axis-aligned half-extent bound on a victim, so the explosion falloff can measure to the
/// **nearest point of the target's box** (the recovered curve) rather than centre-to-centre. Optional:
/// a victim without one is treated as a point. `// WILDSTAR:` `WSExplosion::CreateExplosion` box test.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    /// Half-extents (metres) around the [`Transform`] translation.
    pub half_extents: Vec3,
}

// ---------------------------------------------------------------------------
// Event posting (the destruction-FSM outputs — the exe's known outputs)
// ---------------------------------------------------------------------------

/// Post `DamageMsg`/`DestroyMsg` for a health change on `victim`. Args: victim handle, instigator
/// handle, damage amount, damage-key ordinal — the shape the destruction FSM consumes (§5.3A). Emits
/// `DestroyMsg` additionally when the hit takes the target to zero.
fn post_damage_events(
    bus: &mut EventBus,
    victim: Entity,
    instigator: Option<Entity>,
    amount: f32,
    key: DamageKey,
    now_dead: bool,
) {
    let victim_h = victim.to_bits().get() as u32;
    let inst_h = instigator.map(|e| e.to_bits().get() as u32).unwrap_or(0);
    let mut dmg = Event::new(DAMAGE_MSG);
    let _ = dmg.try_push(EventArg::Handle(victim_h));
    let _ = dmg.try_push(EventArg::Handle(inst_h));
    let _ = dmg.try_push(EventArg::Float(amount as f64));
    let _ = dmg.try_push(EventArg::Int(key.ordinal() as i64));
    bus.emit(dmg);

    if now_dead {
        let mut des = Event::new(DESTROY_MSG);
        let _ = des.try_push(EventArg::Handle(victim_h));
        let _ = des.try_push(EventArg::Handle(inst_h));
        bus.emit(des);
    }
}

// ---------------------------------------------------------------------------
// The core applier — WSDamageable::ApplyDamage
// ---------------------------------------------------------------------------

/// Apply a single direct hit of **base** `amount` to `victim`, following the recovered core formula:
///
/// ```text
/// if (!invulnerable && health > 0):                 // WSDamageable::ApplyDamage guards
///     health -= amount * damageScale                // ← THE damage line (blueprint.damageScale@0x8)
///     OnDamaged()                                    // post DamageMsg
///     if health <= 0: Die()                          // post DestroyMsg
/// ```
///
/// `amount` is the weapon/blast base; the victim's [`DamageScale`] (default `1.0`) is the per-target
/// vulnerability multiplier the formula applies here (so callers pass the *base*, not a pre-scaled
/// value). A victim carrying [`Invulnerable`] takes nothing. Returns the damage actually applied (0 if
/// no [`Health`], already dead, or invulnerable).
///
/// This is `ApplyDamageToPrimaryHealth` (the hull). Per-node parts go through [`apply_node_hit`].
pub fn apply_hit(
    world: &mut World,
    bus: &mut EventBus,
    victim: Entity,
    instigator: Option<Entity>,
    amount: f32,
    key: DamageKey,
) -> f32 {
    // Gate: the `flags & 0x80` invincible / not-accepted guard.
    if world.get::<&Invulnerable>(victim).is_ok() {
        return 0.0;
    }
    // The per-target vulnerability multiplier (blueprint.damageScale), default 1.0.
    let scale = world.get::<&DamageScale>(victim).map(|d| d.0).unwrap_or(1.0);
    let scaled = amount * scale;

    let (applied, now_dead) = {
        let Ok(mut h) = world.get::<&mut Health>(victim) else {
            return 0.0;
        };
        if h.is_dead() {
            return 0.0;
        }
        let before = h.cur;
        h.cur = (h.cur - scaled).max(0.0);
        (before - h.cur, h.cur <= 0.0)
    };
    if applied > 0.0 {
        post_damage_events(bus, victim, instigator, applied, key, now_dead);
    }
    applied
}

/// Apply a hit to a victim's **per-node** health pool ([`NodeHealth`]) — the recovered
/// `ApplyDamageToNodeHealth` half of the two-tier split. Base `amount` is scaled by the victim's
/// [`DamageScale`] exactly as [`apply_hit`]. When the node reaches zero it **tallies a hit** and posts a
/// `DamageMsg` (parts don't call `Die` on the whole object — `flags & 0x80` nodes bump `hits@0xE`); it
/// posts `DestroyMsg` only if `also_destroys` (a node whose loss is authored to kill the object). Returns
/// the damage applied (0 if the victim has no [`NodeHealth`] or the node is already gone).
pub fn apply_node_hit(
    world: &mut World,
    bus: &mut EventBus,
    victim: Entity,
    instigator: Option<Entity>,
    amount: f32,
    key: DamageKey,
    also_destroys: bool,
) -> f32 {
    if world.get::<&Invulnerable>(victim).is_ok() {
        return 0.0;
    }
    let scale = world.get::<&DamageScale>(victim).map(|d| d.0).unwrap_or(1.0);
    let scaled = amount * scale;

    let (applied, node_dead) = {
        let Ok(mut n) = world.get::<&mut NodeHealth>(victim) else {
            return 0.0;
        };
        if n.is_dead() {
            return 0.0;
        }
        let before = n.cur;
        n.cur = (n.cur - scaled).max(0.0);
        if n.cur <= 0.0 {
            n.hits = n.hits.saturating_add(1); // part node tallies, does not kill the hull
        }
        (before - n.cur, n.cur <= 0.0)
    };
    if applied > 0.0 {
        // A node death is a DestroyMsg only when authored to cascade to the object.
        post_damage_events(bus, victim, instigator, applied, key, node_dead && also_destroys);
    }
    applied
}

// ---------------------------------------------------------------------------
// The falloff curve — WSExplosion::CreateExplosion
// ---------------------------------------------------------------------------

/// Distance falloff for a blast — the **recovered linear curve** `(radius - dist) / radius`, full
/// (`1.0`) at/inside the target, zero at the edge (`WSExplosion::CreateExplosion`, `// WILDSTAR:`).
/// `min_falloff` biases toward the edge; `0` (the `ExplosiveStats` default) is the exact recovered
/// linear curve. `dist` is centre-to-target; use [`radius_falloff_box`] to measure to the nearest box
/// point (the recovered behaviour when the victim has [`Bounds`]).
pub fn radius_falloff(dist: f32, radius: f32, damage: f32, min_falloff: f32) -> f32 {
    if radius <= 0.0 || dist >= radius {
        return 0.0;
    }
    let t = 1.0 - (dist / radius); // 1 at centre, 0 at edge
    let shaped = min_falloff + (1.0 - min_falloff) * t;
    damage * shaped.clamp(0.0, 1.0)
}

/// The recovered box-aware falloff: measures `dist` to the **nearest point of the victim's AABB** (from
/// `center` to `[victim_pos ± half_extents]`), returning `1.0 × damage` when the blast centre is inside
/// the box (`box.Contains(center)`), then the linear curve. `// WILDSTAR:` `WSExplosion::CreateExplosion`
/// — point-blank/inside is full, else linear to the nearest box point.
pub fn radius_falloff_box(
    center: Vec3,
    victim_pos: Vec3,
    half_extents: Vec3,
    radius: f32,
    damage: f32,
    min_falloff: f32,
) -> f32 {
    // Nearest point on the AABB to the blast centre.
    let lo = victim_pos - half_extents;
    let hi = victim_pos + half_extents;
    let nearest = center.clamp(lo, hi);
    let inside = nearest == center; // box.Contains(center)
    if inside {
        // Point-blank / inside → full damage (curve = 1.0), still gated by min_falloff bias.
        return damage * (min_falloff + (1.0 - min_falloff)).clamp(0.0, 1.0);
    }
    let dist = (nearest - center).length();
    radius_falloff(dist, radius, damage, min_falloff)
}

// ---------------------------------------------------------------------------
// The explosion — CreateExplosion (gather) → Update (staggered apply)
// ---------------------------------------------------------------------------

/// One victim caught by a blast, enqueued at [`gather_explosion_victims`] time and applied by
/// [`update_explosion`] when its distance-staggered `countdown` reaches zero — the recovered
/// deferred/staggered apply (`WSExplosion` `UVictim{+0x4 force,+0x28 damage,+0x6c countdown}`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PendingBlastVictim {
    /// The struck entity.
    pub entity: Entity,
    /// Its world position at gather time (for the ragdoll blast direction).
    pub pos: Vec3,
    /// The falloff-scaled base damage to apply (`baseDamage * falloff`).
    pub damage: f32,
    /// Per-victim delay = `dist * STAGGER_SECS_PER_METER`; counts down, near victims fire first.
    pub countdown: f32,
    /// Set once this victim has been applied.
    pub applied: bool,
}

/// **`WSExplosion::CreateExplosion`** — gather stage. Sweep every [`Health`]-bearing entity with a
/// [`Transform`] inside `radius`, compute box-aware linear falloff, gate on line-of-sight (the recovered
/// `IsVictimShieldedFromExplosion` / `ProcessDamageShadowCast`), and enqueue each surviving victim with
/// its distance-staggered countdown (`dist * `[`STAGGER_SECS_PER_METER`](wildstar::STAGGER_SECS_PER_METER)).
/// Bounded to [`MAX_VICTIMS`](wildstar::MAX_VICTIMS). `// WILDSTAR:` faithful to the recovered gather.
pub fn gather_explosion_victims(
    world: &World,
    physics: Option<&dyn PhysicsQuery>,
    center: Vec3,
    stats: &crate::stats::ExplosiveStats,
    _key: DamageKey,
) -> Vec<PendingBlastVictim> {
    let mut victims: Vec<PendingBlastVictim> = Vec::new();
    for (e, tf, h) in world.query::<(Entity, &Transform, &Health)>().iter() {
        if victims.len() >= wildstar::MAX_VICTIMS {
            break; // MAX_VICTIM cap
        }
        if h.is_dead() {
            continue;
        }
        // Box-aware distance/falloff if the victim has Bounds, else point.
        let (dist, dmg) = if let Ok(b) = world.get::<&Bounds>(e) {
            let lo = tf.translation - b.half_extents;
            let hi = tf.translation + b.half_extents;
            let nearest = center.clamp(lo, hi);
            let d = (nearest - center).length();
            (
                d,
                radius_falloff_box(
                    center,
                    tf.translation,
                    b.half_extents,
                    stats.radius,
                    stats.damage,
                    stats.min_force_falloff,
                ),
            )
        } else {
            let d = (tf.translation - center).length();
            (d, radius_falloff(d, stats.radius, stats.damage, stats.min_force_falloff))
        };
        if dist >= stats.radius || dmg <= 0.0 {
            continue;
        }
        // Line-of-sight / damage-shadow: a solid surface strictly before the target absorbs the blast.
        if let Some(pq) = physics {
            if dist > 1e-3 {
                let dir = (tf.translation - center) / (tf.translation - center).length().max(1e-6);
                if let Some(hit) = pq.raycast(center, dir, dist) {
                    if hit.entity != Some(e) && hit.distance < dist - 0.05 {
                        continue; // shielded
                    }
                }
            }
        }
        victims.push(PendingBlastVictim {
            entity: e,
            pos: tf.translation,
            damage: dmg,
            countdown: dist * wildstar::STAGGER_SECS_PER_METER,
            applied: false,
        });
    }
    victims
}

/// Apply one ready blast victim: the recovered `WSExplosion::Update` per-victim body — force first (a
/// ragdoll blast-impulse spread on a `Ragdollable` that this hit kills, floored at
/// [`FORCE_FLOOR`](wildstar::FORCE_FLOOR)), then the health damage via [`apply_hit`]. Returns the damage
/// applied.
fn apply_blast_victim(
    world: &mut World,
    bus: &mut EventBus,
    instigator: Option<Entity>,
    center: Vec3,
    v: &PendingBlastVictim,
    key: DamageKey,
) -> f32 {
    let got = apply_hit(world, bus, v.entity, instigator, v.damage, key);
    if got > 0.0 {
        let now_dead = world.get::<&Health>(v.entity).map(|h| h.is_dead()).unwrap_or(false);
        if now_dead {
            // Force: the 7-bone ragdoll impulse spread (floor 200) — WSExplosion applies it on the
            // lethal frame. `blast_impulse` carries the recovered magnitude/loft.
            let impulse = crate::ragdoll::blast_impulse(center, v.pos, got);
            crate::ragdoll::trigger_ragdoll(world, v.entity, impulse);
        }
    }
    got
}

/// Detonate an explosion at `center` **immediately** (gather + apply all victims now). This is the
/// all-at-once convenience/path used by simple callers and tests — the *total* damage is identical to
/// the staggered path; only the timing differs. Returns `(victim, damage_applied)` for each hit.
///
/// For the faithful **deferred + distance-staggered** blast (the recovered `CreateExplosion` → `Update`
/// cadence, near victims first, over [`LIFETIME_SECS`](wildstar::LIFETIME_SECS)), a
/// [`crate::components::RuntimeExplosion`] gathers victims once and [`update_explosion`] applies them as
/// their countdowns expire — driven by [`crate::projectile::explosion_system`].
pub fn detonate_explosion(
    world: &mut World,
    bus: &mut EventBus,
    physics: Option<&dyn PhysicsQuery>,
    instigator: Option<Entity>,
    center: Vec3,
    stats: &crate::stats::ExplosiveStats,
    key: DamageKey,
) -> Vec<(Entity, f32)> {
    let victims = gather_explosion_victims(world, physics, center, stats, key);
    let mut applied = Vec::with_capacity(victims.len());
    for v in victims {
        let got = apply_blast_victim(world, bus, instigator, center, &v, key);
        if got > 0.0 {
            applied.push((v.entity, got));
        }
    }
    applied
}

/// **`WSExplosion::Update`** — advance a gathered blast one tick: age its `timer`, count each victim's
/// stagger `countdown` down, and apply (force + damage) every victim whose countdown has reached zero.
/// Returns the damage applied to each victim that fired **this** tick. Drive it from a
/// [`crate::components::RuntimeExplosion`] once `gather_explosion_victims` has filled its list; the blast
/// is done when every victim is applied or `timer >= `[`LIFETIME_SECS`](wildstar::LIFETIME_SECS).
pub fn update_explosion(
    world: &mut World,
    bus: &mut EventBus,
    instigator: Option<Entity>,
    center: Vec3,
    victims: &mut [PendingBlastVictim],
    key: DamageKey,
    dt: f32,
) -> Vec<(Entity, f32)> {
    let mut applied = Vec::new();
    for i in 0..victims.len() {
        if victims[i].applied {
            continue;
        }
        victims[i].countdown -= dt;
        if victims[i].countdown > 0.0 {
            continue; // near victims (small dist*K) fire first
        }
        let v = victims[i];
        let got = apply_blast_victim(world, bus, instigator, center, &v, key);
        victims[i].applied = true;
        if got > 0.0 {
            applied.push((v.entity, got));
        }
    }
    applied
}

/// Whether every victim of a gathered blast has been applied (the `Update` list-empty completion test).
pub fn blast_fully_applied(victims: &[PendingBlastVictim]) -> bool {
    victims.iter().all(|v| v.applied)
}

// ---------------------------------------------------------------------------
// The ModifierKey × DamageKey matrix — record 0x017BBD30
// ---------------------------------------------------------------------------

/// The `materialparam` table type the dispatcher `FUN_00631C90` sends to the matrix loader.
const MATERIALPARAM_TYPE_MODIFIER_KEY: u32 = 1;

/// The exe's array counts are `i16` (`movsx` at `0x0063241F`, `0x006324E7`, `0x0063261E`).
const MATRIX_ARRAY_MAX: usize = i16::MAX as usize;

/// The ModifierKey × DamageKey vulnerability matrix, the exe's record `0x017BBD30`:
/// `{u32 nRows, u32 nCols, {ptr, i16 n, i16 cap} × 3}` with the row keys at `0x017BBD38`, the column
/// keys at `0x017BBD40` and the f32 cells at `0x017BBD48`. A row is a target's ModifierKey, a column a
/// hit's DamageKey, a cell the damage multiplier. The shipped table is the `materialparam` asset
/// `ModifierKey` (`0x99C2B81F`, type `0xDE982D61`), 34 rows × 37 columns; the mid-mission capture holds
/// counts 34 / 37 and array lengths 34 / 37 / 1258 (`mercs2_probe dump-read … 0x17BBD30 32`).
///
/// The counts and the arrays are separate, as in the exe: a load overwrites the counts and appends to
/// the arrays, and the lookup searches only the first `n_rows` / `n_cols` keys. Empty until a load,
/// as the zeroed record is before the asset loads.
#[derive(Clone, Debug, Default)]
pub struct ModifierMatrix {
    n_rows: u32,
    n_cols: u32,
    row_keys: Vec<u32>,
    col_keys: Vec<u32>,
    cells: Vec<f32>,
}

/// A `materialparam` table the port does not interpret: the type `FUN_00631C90` dispatches it on, the
/// exe loader it goes to, its counts and its `DATA` body as shipped.
#[derive(Clone, Debug, PartialEq)]
pub struct UnportedTable {
    pub table_type: u32,
    /// The exe loader `FUN_00631C90` calls for this type.
    pub loader: &'static str,
    pub n_rows: u32,
    pub n_cols: u32,
    body: Vec<u8>,
}

impl UnportedTable {
    /// The `DATA` body's length in bytes.
    pub fn len(&self) -> usize {
        self.body.len()
    }

    pub fn is_empty(&self) -> bool {
        self.body.is_empty()
    }

    /// The `DATA` body as shipped.
    pub fn body(&self) -> &[u8] {
        &self.body
    }
}

/// `FUN_00631C90`'s loader for table types 2–6 (jump table `0x00631CE8`). None is ported.
fn unported_loader(table_type: u32) -> Option<&'static str> {
    match table_type {
        2 => Some("FUN_006328E0"),
        3 => Some("FUN_00632E00"),
        4 => Some("FUN_00633230"),
        5 => Some("FUN_00633710 on 0x00DF6B20"),
        6 => Some("FUN_00633710 on 0x00DF6B44"),
        _ => None,
    }
}

/// Every table the `materialparam` assets load: the ModifierKey matrix (type 1, record `0x017BBD30`)
/// and, held as shipped, the sibling tables of types 2–6, whose loaders are not ported. The port has no
/// reader for a sibling table: code that needs one has to port its loader first.
#[derive(Clone, Debug, Default)]
pub struct MaterialParams {
    pub matrix: ModifierMatrix,
    unported: Vec<UnportedTable>,
}

impl MaterialParams {
    pub fn new() -> Self {
        Self::default()
    }

    /// The sibling tables loaded so far, in load order.
    pub fn unported(&self) -> &[UnportedTable] {
        &self.unported
    }

    /// Load a `materialparam` container as `FUN_0045F0C0` (vtable `0x00BAA940` slot 4) does. An `INFO`
    /// row sets the table type (word 2), the row count (word 3) and the column count (word 4), skipping
    /// words 0 and 1; a `DATA` row dispatches its body through `FUN_00631C90` with the current values,
    /// which are 0 before any `INFO`. Type 1 is the matrix ([`ModifierMatrix`], `FUN_006323E0`). Types
    /// 2–6 are the sibling tables (`FUN_006328E0`, `FUN_00632E00`, `FUN_00633230`, and `FUN_00633710`
    /// on `0x00DF6B20` / `0x00DF6B44`), kept as [`UnportedTable`]s. Any other type loads nothing (`ja` at
    /// `0x00631C9F`).
    ///
    /// INFERRED: the exe walks a row view built by `FUN_00464730` (not read), stepping from row to row
    /// by `x3 + 1` while `x2` is non-zero. Here that walk runs over the container's own top-level rows,
    /// which reproduces the shipped asset's load (the retail test).
    pub fn load_materialparam(&mut self, container: &[u8]) -> Result<(), String> {
        let rows = mercs2_formats::ucfx::read_ucfx_rows(container)?;
        let data_area = u32::from_le_bytes([container[4], container[5], container[6], container[7]]) as usize;
        let (mut table_type, mut n_rows, mut n_cols) = (0u32, 0u32, 0u32);
        let mut i = 0usize;
        while i < rows.len() {
            let r = rows[i];
            if &r.tag == b"INFO" || &r.tag == b"DATA" {
                let start = data_area
                    .checked_add(r.rel_off as usize)
                    .filter(|_| r.rel_off != mercs2_formats::ucfx::UCFX_MARKER_OFFSET)
                    .ok_or_else(|| format!("materialparam row {i} '{}' has no body", String::from_utf8_lossy(&r.tag)))?;
                let body = start
                    .checked_add(r.size as usize)
                    .and_then(|end| container.get(start..end))
                    .ok_or_else(|| {
                        format!(
                            "materialparam row {i} '{}' body +{start}..+{} exceeds the {}-byte container",
                            String::from_utf8_lossy(&r.tag),
                            r.size,
                            container.len()
                        )
                    })?;
                if &r.tag == b"INFO" {
                    let word = |k: usize| {
                        body.get(4 * k..4 * k + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok_or_else(|| {
                            format!("materialparam INFO is {} bytes; FUN_0045F0C0 reads 5 words (it reads past the body)", body.len())
                        })
                    };
                    table_type = word(2)?;
                    n_rows = word(3)?;
                    n_cols = word(4)?;
                } else if table_type == MATERIALPARAM_TYPE_MODIFIER_KEY {
                    self.matrix.load(n_rows, n_cols, body)?;
                } else if let Some(loader) = unported_loader(table_type) {
                    self.unported.push(UnportedTable { table_type, loader, n_rows, n_cols, body: body.to_vec() });
                }
            }
            if r.x2 == 0 {
                break;
            }
            i += r.x3 as usize + 1;
        }
        Ok(())
    }
}

impl ModifierMatrix {
    /// An empty matrix: every [`cell`](Self::cell) read leaves its output unwritten.
    pub fn new() -> Self {
        Self::default()
    }

    /// `FUN_006323E0`: store the counts, then append `n_rows` row keys, `n_cols` column keys and
    /// `n_rows · n_cols` f32 cells (row-major), read in order from `data`. Each run is skipped when its
    /// signed count is ≤ 0 (`jle` at `0x006323FB`, `0x006324C8`, `0x006325F9`). The exe reads past a
    /// short body, lets a negative count reach the unsigned lookup and wraps an `i16` array count; the
    /// port fails on each. Trailing bytes are left unread, as the exe leaves them.
    fn load(&mut self, n_rows: u32, n_cols: u32, data: &[u8]) -> Result<(), String> {
        if (n_rows as i32) < 0 || (n_cols as i32) < 0 {
            return Err(format!(
                "FUN_006323E0: counts {n_rows} × {n_cols} are negative; the lookup 0x02FB0000 would search past its key arrays"
            ));
        }
        let cells = n_rows as usize * n_cols as usize;
        for (what, have, add) in [
            ("row keys", self.row_keys.len(), n_rows as usize),
            ("column keys", self.col_keys.len(), n_cols as usize),
            ("cells", self.cells.len(), cells),
        ] {
            if have + add > MATRIX_ARRAY_MAX {
                return Err(format!("FUN_006323E0: {have} + {add} {what} overflow the exe's i16 array count"));
            }
        }
        let need = 4 * (n_rows as usize + n_cols as usize + cells);
        if data.len() < need {
            return Err(format!(
                "FUN_006323E0: DATA is {} bytes, {n_rows} × {n_cols} needs {need} (the exe reads past the body)",
                data.len()
            ));
        }
        self.n_rows = n_rows;
        self.n_cols = n_cols;
        let mut words = data.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b));
        self.row_keys.extend(words.by_ref().take(n_rows as usize));
        self.col_keys.extend(words.by_ref().take(n_cols as usize));
        self.cells.extend(words.take(cells).map(f32::from_bits));
        Ok(())
    }

    /// `FUN_00631D40` (moved body `0x028D6000`): the cell for (`row_key`, `col_key`), or `None` when
    /// either count is 0, where the exe returns without writing `*out` (`jbe` at `0x028D6008`,
    /// `0x028D6010`). Otherwise `FUN_00632360` (body `0x02FB0000`): a first-match linear search of the
    /// first `n_rows` row keys and the first `n_cols` column keys, an unknown key resolving to index 0,
    /// and the cell `n_cols · row + col`.
    pub fn cell(&self, row_key: u32, col_key: u32) -> Option<f32> {
        if self.n_cols == 0 || self.n_rows == 0 {
            return None;
        }
        let row = self.row_keys[..self.n_rows as usize].iter().position(|&k| k == row_key).unwrap_or(0);
        let col = self.col_keys[..self.n_cols as usize].iter().position(|&k| k == col_key).unwrap_or(0);
        Some(self.cells[self.n_cols as usize * row + col])
    }
}

// ---------------------------------------------------------------------------
// The damage message and its applier — FUN_005228A0 / FUN_00522060
// ---------------------------------------------------------------------------

/// The 0x40-byte damage message `FUN_00407B20` builds (`ret 0x24`: nine stack words, `xmm0` the amount, `edi` the impulse,
/// `cl` the node-only bit) and `0x406170` posts into the damage queue `0x1194470`, as far as the queue's copy `0x4070C0`
/// carries it: every word but `+0x16`/`+0x17` and the bits 6..31 of `+0x3C`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DamageMessage {
    /// `+0x00`: the struck object's guid.
    pub guid: u32,
    /// `+0x04`: 0 (`0x407B5E`).
    pub word_04: u32,
    /// `+0x08`: the amount (`xmm0`, `0x407B59`).
    pub amount: f32,
    /// `+0x0C`: the struck link's index in its owner's list (`link + 0x54`); below 0 the whole object.
    pub link_index: u32,
    /// `+0x10`: the cast record's `+0x24`, the hit's shape key.
    pub record_24: u32,
    /// `+0x14`: the cast record's `+0x28` word. A crash message's high byte is an uninitialised stack byte of `0x414610`
    /// (`mov cx, [esp+0x14]` after writing only `[esp+0x14]`, `0x41464B`; retail-defect catalog #89), 0 here.
    pub record_28: u16,
    /// `+0x18` the instigator, `+0x1C` the instigator's `FUN_006654B0` (its SceneObject's template), `+0x20` 0.
    pub words_18: [u32; 3],
    /// `+0x24`..`+0x2C`: the impulse direction (`edi`).
    pub vector_24: [f32; 3],
    /// `+0x30`..`+0x38`: the hit position (the last stack word).
    pub vector_30: [f32; 3],
    /// `+0x3C` bits 0..5: bit 0 the pushed flag, bit 1 other builders', bit 2 `cl` (the node only), bits 3..5 the damage
    /// class (`0x407B7C`–`0x407BB0`).
    pub bits: u8,
}

impl DamageMessage {
    /// The message's 64 bytes as `0x407B20` leaves them for the post; `+0x16`, `+0x17` and bits 6..31 of `+0x3C` are 0
    /// here, which the queue's copy `0x4070C0` does not carry.
    pub fn to_slot(&self) -> [u8; 64] {
        let mut s = [0u8; 64];
        let mut put = |o: usize, w: u32| s[o..o + 4].copy_from_slice(&w.to_le_bytes());
        put(0x00, self.guid);
        put(0x04, self.word_04);
        put(0x08, self.amount.to_bits());
        put(0x0C, self.link_index);
        put(0x10, self.record_24);
        put(0x14, u32::from(self.record_28));
        for (k, w) in self.words_18.iter().enumerate() {
            put(0x18 + 4 * k, *w);
        }
        for (k, v) in self.vector_24.iter().chain(&self.vector_30).enumerate() {
            put(0x24 + 4 * k, v.to_bits());
        }
        put(0x3C, u32::from(self.bits));
        s
    }

    /// A queue slot read back as the message's fields.
    pub fn from_slot(s: &[u8; 64]) -> DamageMessage {
        let w = |o: usize| u32::from_le_bytes([s[o], s[o + 1], s[o + 2], s[o + 3]]);
        DamageMessage {
            guid: w(0x00),
            word_04: w(0x04),
            amount: f32::from_bits(w(0x08)),
            link_index: w(0x0C),
            record_24: w(0x10),
            record_28: u16::from_le_bytes([s[0x14], s[0x15]]),
            words_18: [w(0x18), w(0x1C), w(0x20)],
            vector_24: [w(0x24), w(0x28), w(0x2C)].map(f32::from_bits),
            vector_30: [w(0x30), w(0x34), w(0x38)].map(f32::from_bits),
            bits: s[0x3C] & 0x3F,
        }
    }

    /// `+0x3C` bits 3..5: 0 a bullet or no class, 1 an area explosion, 2 fire, 3 melee.
    pub fn class(&self) -> u8 {
        self.bits >> 3 & 7
    }
}

/// `RtDamageFlags` (`0x017C0238`) `+0x00`: the object's health does not fall below 1 (`Object.SetUnkillable`); its
/// `+0x02`, no damage at all, is [`Invulnerable`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unkillable;

/// `RuntimeLastDamageApplied` (`0x017BF608`), written by the applier after a target's last message with an impulse and a
/// position (`0x00523383`–`0x005234A5`), read by the human's death (`0x00521810`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LastDamageApplied {
    /// `+0x00`: the impulse's unit direction.
    pub dir: [f32; 3],
    /// `+0x0C`: the hit position.
    pub pos: [f32; 3],
    /// `+0x18`: the damage class.
    pub class: u8,
}

/// What [`primary_health`] reads of the player whose character the target is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayerDamage {
    /// Player `+0x199` (`Player.SetHealthClamp`).
    pub health_clamp: bool,
    /// Player `+0x180` (survival mode).
    pub survival: bool,
    /// The character rides a seat whose SeatParameters word lacks `0x2000` (`0x00522101`–`0x0052212E`).
    pub sheltered: bool,
}

/// What the hit consumer, the damage applier and the kill handler's queue read and call outside this crate.
pub trait DamageHost {
    /// One line the first time the unported code at `address` is reached, for the object `guid`.
    fn unported(&mut self, address: u32, guid: u32, what: &str);
    /// The entity of `guid`, `None` when the port holds none.
    fn entity(&self, guid: u32) -> Result<Option<Entity>, String>;
    /// `FUN_006CD910(edi = guid)` (body `0x00617770`): a joined, remote (`+0x58`) player's character.
    fn remote_character(&self, guid: u32) -> Result<bool, String>;
    /// The player whose character `guid` is (the Players relation `0x00DF9BE0`).
    fn player(&self, guid: u32) -> Result<Option<PlayerDamage>, String>;
    /// `FUN_006CDAC0`: the joined players.
    fn joined_players(&self) -> u32;
}

/// `[0x00D1BE20]`: the factor on an area explosion's damage to a player whose HumanStateMachine type is `0xC8886020`.
const PLAYER_BLAST: f32 = 0.25;
/// The HumanStateMachine `+4` the factor needs (`0x00522FB6`). Its name is not cracked.
const PLAYER_BLAST_STANCE: u32 = 0xC888_6020;
/// `[0x00B92B58]`: the factor in survival mode.
const SURVIVAL: f32 = 0.1;
/// `[0x00BA8990]`: what the health clamp leaves a lone player.
const CLAMP_ALONE: f32 = 3.0;
/// The kill queue's capacity (`FUN_0042BE60`): a push past it is dropped.
pub const KILL_CAPACITY: usize = 0x400;

/// The kill queue's push `FUN_0042BE60`.
fn push_kill(kills: &mut Vec<KillRecord>, record: KillRecord) {
    if kills.len() < KILL_CAPACITY {
        kills.push(record);
    }
}

/// `FUN_00522060`: one message on the primary health `[max, cur]` of `target` (its `RuntimeHealth` row,
/// [`mercs2_core::Health`]). Answers whether the target died; the health is not written then (the kill handler writes it,
/// `0x005235C5`) and a kill record is queued. In order:
/// 1. a remote character (unless bit 1), an [`Invulnerable`] target: nothing;
/// 2. [`Unkillable`]: the amount is capped so that 1 is left;
/// 3. a player's character (unless bit 1): nothing while sheltered by its seat; an area explosion in the stance
///    [`PLAYER_BLAST_STANCE`] × 0.25; then the clamp to 1 (3 for a lone player's `SetHealthClamp`), or × 0.1 in survival;
/// 4. `cur` not above 0.01: nothing; `n = clamp(cur − amount, 0, max)`; below 0.01 the kill, else `cur = n`.
///
/// Not ported, each reported once when reached: the first-damage hook `FUN_00665BE0`, survival's start `FUN_006A2340`, the
/// kill statistics `FUN_00589A50`. A Crusher source (`0x017BE988`) skips the clamp in retail; the container is not held.
/// `mercs2_core::Health` has no threshold word (`+0x08`), so its DamageMsg is not posted: `mercs2_destruction` reads the
/// health itself. The helicopter's veto `FUN_00521D20` answers false for every other actor kind.
fn primary_health(
    world: &mut World,
    target: Entity,
    m: &DamageMessage,
    player: Option<PlayerDamage>,
    host: &mut dyn DamageHost,
    kills: &mut Vec<KillRecord>,
) -> Result<bool, String> {
    let bit_1 = m.bits & 2 != 0;
    if (!bit_1 && host.remote_character(m.guid)?) || world.get::<&Invulnerable>(target).is_ok() {
        return Ok(false);
    }
    let Ok(Health { cur, max }) = world.get::<&Health>(target).map(|h| *h) else { return Ok(false) };
    let no_death = world.get::<&Unkillable>(target).is_ok();
    let mut amount = m.amount;
    if no_death && cur - amount < 1.0 {
        amount = cur - 1.0;
    }
    if let Some(p) = player.filter(|_| !bit_1) {
        if p.sheltered {
            return Ok(false);
        }
        if m.class() == 1 && world.get::<&mercs2_core::HumanState>(target).is_ok_and(|s| s.stance == PLAYER_BLAST_STANCE) {
            amount *= PLAYER_BLAST;
        }
        if p.health_clamp || no_death {
            let least = if no_death || host.joined_players() > 1 { 1.0 } else { CLAMP_ALONE };
            if cur - amount < least {
                host.unported(0x006A_2340, m.guid, "the clamped player's survival mode start");
                amount = (cur - least).max(0.0);
            }
        } else if p.survival && m.words_18[1] != 0 {
            amount *= SURVIVAL;
        }
    }
    if max == cur && amount > 0.0 {
        host.unported(0x0066_5BE0, m.guid, "the first-damage hook");
    }
    if cur <= KILL_HEALTH {
        return Ok(false);
    }
    let left = cur - amount;
    let left = if 0.0 <= left { if max < left { max } else { left } } else { 0.0 };
    if left < KILL_HEALTH {
        if !bit_1 {
            host.unported(0x0058_9A50, m.guid, "the kill statistics record");
        }
        push_kill(kills, KillRecord { guid: m.guid, word4: m.words_18[1], word8: m.words_18[0], byte_c: u8::from(bit_1), byte_d: 0 });
        return Ok(true);
    }
    if let Ok(mut h) = world.get::<&mut Health>(target) {
        h.cur = left;
    }
    Ok(false)
}

/// `FUN_005228A0`, the damage queue's subscriber of bit 3 (`0x0051D1FF`), on the messages one pop gave it: grouped by
/// target in the order each is first met, each message of a group applied until the target dies, the rest of it dropped.
/// 1. An amount not above 0: passed over.
/// 2. `FUN_00522830`: a remote character (unless bit 1) takes no message; a round in `rounds` takes none either and is
///    queued to be killed (unless already [`PF_DYING`](crate::components::PF_DYING)): how a round that met something ends.
/// 3. No health row, or a health below 0.01: none.
/// 4. Each message with bit 2 clear through [`primary_health`]. A message naming a link (`+0x0C` not below 0) goes to the
///    link's own health `FUN_00522490` when the target has a RuntimeNodeHealth row (`0x017BEFC8`); the port holds none, so
///    it takes retail's way for a target without one, and a target that is no human is reported once (STAND-IN).
/// 5. After each, `FUN_00521B10`'s DAMAGE `0xF4434ADE` / DESTROY `0x8AE3D3BD` event (not ported, reported once).
/// 6. The target's last message with an impulse and a position becomes its [`LastDamageApplied`].
pub fn damage_pass(
    world: &mut World,
    rounds: &ProjectileTable,
    messages: &mut [DamageMessage],
    host: &mut dyn DamageHost,
    kills: &mut Vec<KillRecord>,
) -> Result<(), String> {
    for first in 0..messages.len() {
        let head = messages[first];
        if !(0.0 < head.amount) {
            continue;
        }
        let guid = head.guid;
        let bit_1 = head.bits & 2 != 0;
        let mut target = None;
        if bit_1 || !host.remote_character(guid)? {
            if let Some(round) = rounds.entity(guid) {
                let flags = world.get::<&RuntimeProjectile>(round).map_err(|_| format!("round 0x{guid:08X}: its entity {round:?} has no RuntimeProjectile"))?.flags;
                if flags & PF_DYING == 0 {
                    push_kill(kills, KillRecord { guid, word4: 0, word8: 0, byte_c: 0, byte_d: 0 });
                }
            } else {
                target = host.entity(guid)?.filter(|&e| world.get::<&Health>(e).is_ok_and(|h| h.cur >= KILL_HEALTH));
            }
        }
        let player = if target.is_some() { host.player(guid)? } else { None };
        let mut last = None;
        for m in messages[first..].iter_mut().filter(|m| m.guid == guid) {
            if let Some(e) = target.filter(|_| m.amount != 0.0) {
                if m.link_index as i32 >= 0 && world.get::<&mercs2_core::HumanState>(e).is_err() {
                    host.unported(0x0052_2490, guid, "a part's own health (RuntimeNodeHealth 0x017BEFC8 is not held): the whole object's health takes the damage (STAND-IN)");
                }
                let dead = m.bits & 4 == 0 && primary_health(world, e, m, player, host, kills)?;
                if m.bits & 4 == 0 && m.vector_24 != [0.0; 3] && m.vector_30 != [0.0; 3] {
                    last = Some(*m);
                }
                host.unported(0x0052_1B10, guid, "the DAMAGE / DESTROY event to the target, the attacker and its owner");
                if dead {
                    target = None;
                }
            }
            m.amount = 0.0;
        }
        if let (Some(m), Some(e)) = (last, host.entity(guid)?) {
            let v = m.vector_24;
            let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            if len > 1e-4 {
                let dir = v.map(|x| x * (1.0 / len));
                world
                    .insert_one(e, LastDamageApplied { dir, pos: m.vector_30, class: m.class() })
                    .map_err(|_| format!("0x{guid:08X}: its entity {e:?} is gone"))?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A damage host of one entity per guid, no remote player, that records what it was told is unported.
    #[derive(Default)]
    pub(crate) struct Host {
        pub entities: std::collections::BTreeMap<u32, Entity>,
        pub players: std::collections::BTreeMap<u32, PlayerDamage>,
        pub remote: Option<u32>,
        pub reported: std::collections::BTreeSet<u32>,
    }

    impl DamageHost for Host {
        fn unported(&mut self, address: u32, _guid: u32, _what: &str) {
            self.reported.insert(address);
        }
        fn entity(&self, guid: u32) -> Result<Option<Entity>, String> {
            Ok(self.entities.get(&guid).copied())
        }
        fn remote_character(&self, guid: u32) -> Result<bool, String> {
            Ok(self.remote == Some(guid))
        }
        fn player(&self, guid: u32) -> Result<Option<PlayerDamage>, String> {
            Ok(self.players.get(&guid).copied())
        }
        fn joined_players(&self) -> u32 {
            self.players.len() as u32
        }
    }

    const MAN: u32 = 0x4000_0100;

    fn hit(guid: u32, amount: f32) -> DamageMessage {
        DamageMessage {
            guid,
            word_04: 0,
            amount,
            link_index: 0,
            record_24: 0,
            record_28: 0,
            words_18: [0x4000_0001, 0x8000_0001, 0],
            vector_24: [0.0, 0.0, 2.0],
            vector_30: [1.0, 2.0, 3.0],
            bits: 1,
        }
    }

    /// A man with `health`, after `messages`: his health left, the kills queued and the host.
    fn struck(health: f32, with: impl FnOnce(&mut World, Entity, &mut Host), messages: &[DamageMessage]) -> (f32, Vec<KillRecord>, Option<LastDamageApplied>) {
        let mut world = World::new();
        let e = world.spawn((Health::new(health),));
        let mut host = Host::default();
        host.entities.insert(MAN, e);
        with(&mut world, e, &mut host);
        let mut kills = Vec::new();
        damage_pass(&mut world, &ProjectileTable::default(), &mut messages.to_vec(), &mut host, &mut kills).unwrap();
        let cur = world.get::<&Health>(e).unwrap().cur;
        let last = world.get::<&LastDamageApplied>(e).ok().map(|l| *l);
        (cur, kills, last)
    }

    /// The applier `0x005228A0` / `0x00522060` on a plain man: the amounts come off his health, he dies once at 0.01, and
    /// a message for another object, an invulnerable man and a remote character change nothing.
    #[test]
    fn damage_comes_off_the_health_and_the_last_of_it_kills_once() {
        let (cur, kills, last) = struck(100.0, |_, _, _| {}, &[hit(MAN, 18.0), hit(MAN, 18.0)]);
        assert_eq!((cur, kills.len()), (64.0, 0));
        assert_eq!(last, Some(LastDamageApplied { dir: [0.0, 0.0, 1.0], pos: [1.0, 2.0, 3.0], class: 0 }));
        let (cur, kills, _) = struck(30.0, |_, _, _| {}, &[hit(MAN, 18.0), hit(MAN, 18.0), hit(MAN, 18.0)]);
        assert_eq!(kills, [KillRecord { guid: MAN, word4: 0x8000_0001, word8: 0x4000_0001, byte_c: 0, byte_d: 0 }], "one kill, the third message dropped");
        assert_eq!(cur, 12.0, "the kill handler writes the 0, not the applier (0x00522372)");
        // controls
        assert_eq!(struck(100.0, |_, _, _| {}, &[hit(MAN + 1, 18.0)]).0, 100.0, "another object's message");
        assert_eq!(struck(100.0, |w, e, _| w.insert_one(e, Invulnerable).unwrap(), &[hit(MAN, 500.0)]).0, 100.0);
        assert_eq!(struck(100.0, |_, _, h| h.remote = Some(MAN), &[hit(MAN, 500.0)]).0, 100.0);
    }

    /// The floors of `0x00522060`: an unkillable object keeps 1, a lone player's health clamp 3; a player sheltered by his
    /// seat takes nothing and one in survival a tenth.
    #[test]
    fn the_clamps_leave_what_the_exe_leaves() {
        assert_eq!(struck(100.0, |w, e, _| w.insert_one(e, Unkillable).unwrap(), &[hit(MAN, 500.0)]), (1.0, vec![], struck(100.0, |_, _, _| {}, &[hit(MAN, 1.0)]).2));
        let player = |p: PlayerDamage| struck(100.0, |_, _, h| drop(h.players.insert(MAN, p)), &[hit(MAN, 500.0)]);
        assert_eq!(player(PlayerDamage { health_clamp: true, ..Default::default() }).0, 3.0);
        assert_eq!(player(PlayerDamage { sheltered: true, ..Default::default() }).0, 100.0);
        assert_eq!(player(PlayerDamage { survival: true, ..Default::default() }).0, 50.0);
        assert_eq!(player(PlayerDamage::default()).1.len(), 1, "an unprotected player dies");
    }

    #[test]
    fn falloff_is_full_at_center_zero_at_edge() {
        assert!((radius_falloff(0.0, 10.0, 100.0, 0.0) - 100.0).abs() < 1e-4);
        assert_eq!(radius_falloff(10.0, 10.0, 100.0, 0.0), 0.0);
        assert_eq!(radius_falloff(11.0, 10.0, 100.0, 0.0), 0.0);
        // Monotonic decrease with distance.
        let a = radius_falloff(2.0, 10.0, 100.0, 0.0);
        let b = radius_falloff(5.0, 10.0, 100.0, 0.0);
        assert!(a > b && b > 0.0);
    }

    /// The box-aware curve: full inside the AABB, linear to the nearest box point outside, matching the
    /// recovered `WSExplosion::CreateExplosion` box test against the plain centre curve.
    #[test]
    fn box_falloff_is_full_inside_and_linear_to_nearest_point() {
        let center = Vec3::new(0.0, 0.0, 0.0);
        // Victim box centred 5 m away, half-extent 2 m along Z → nearest face at 3 m.
        let vpos = Vec3::new(0.0, 0.0, 5.0);
        let half = Vec3::new(2.0, 2.0, 2.0);
        let box_dmg = radius_falloff_box(center, vpos, half, 10.0, 100.0, 0.0);
        // Nearest point at dist 3 → falloff (10-3)/10 = 0.7 → 70.
        assert!((box_dmg - 70.0).abs() < 1e-3);
        // Centre-to-centre (dist 5) would be only 50 — the box measure hits harder, as recovered.
        assert!((radius_falloff(5.0, 10.0, 100.0, 0.0) - 50.0).abs() < 1e-3);
        // Blast centre inside the box → full.
        let inside = radius_falloff_box(Vec3::new(0.0, 0.0, 5.0), vpos, half, 10.0, 100.0, 0.0);
        assert!((inside - 100.0).abs() < 1e-3);
    }

    #[test]
    fn explosion_size_bands() {
        assert_eq!(ExplosionSize::from_radius(0.5), ExplosionSize::Tiny);
        assert_eq!(ExplosionSize::from_radius(8.0), ExplosionSize::Vs);
        assert_eq!(ExplosionSize::from_radius(50.0), ExplosionSize::Huge);
    }

    #[test]
    fn apply_hit_lowers_health_and_kills() {
        let mut world = World::new();
        let mut bus = EventBus::new();
        let e = world.spawn((Health::new(50.0),));
        let dmg_seen = std::rc::Rc::new(std::cell::RefCell::new(0u32));
        let ds = dmg_seen.clone();
        bus.on(DAMAGE_MSG, move |_| *ds.borrow_mut() += 1);
        let dead_seen = std::rc::Rc::new(std::cell::RefCell::new(0u32));
        let dd = dead_seen.clone();
        bus.on(DESTROY_MSG, move |_| *dd.borrow_mut() += 1);

        assert_eq!(apply_hit(&mut world, &mut bus, e, None, 20.0, DamageKey::BulletLarge), 20.0);
        assert_eq!(world.get::<&Health>(e).unwrap().cur, 30.0);
        // Overkill clamps at 0 and fires DestroyMsg.
        let got = apply_hit(&mut world, &mut bus, e, None, 100.0, DamageKey::BulletLarge);
        assert_eq!(got, 30.0);
        assert!(world.get::<&Health>(e).unwrap().is_dead());
        assert_eq!(*dmg_seen.borrow(), 2);
        assert_eq!(*dead_seen.borrow(), 1);
        // A dead target takes no further damage.
        assert_eq!(apply_hit(&mut world, &mut bus, e, None, 10.0, DamageKey::BulletLarge), 0.0);
    }

    /// The recovered `amount * damageScale` line: a per-target [`DamageScale`] multiplies the base.
    #[test]
    fn damage_scale_multiplies_the_base() {
        let mut world = World::new();
        let mut bus = EventBus::new();
        // A frail target (scale 2.0) and a tough one (scale 0.25).
        let frail = world.spawn((Health::new(100.0), DamageScale(2.0)));
        let tough = world.spawn((Health::new(100.0), DamageScale(0.25)));
        assert_eq!(apply_hit(&mut world, &mut bus, frail, None, 10.0, DamageKey::BulletLarge), 20.0);
        assert_eq!(apply_hit(&mut world, &mut bus, tough, None, 10.0, DamageKey::BulletLarge), 2.5);
    }

    /// The `flags & 0x80` gate: an [`Invulnerable`] victim takes nothing and posts no events.
    #[test]
    fn invulnerable_takes_no_damage() {
        let mut world = World::new();
        let mut bus = EventBus::new();
        let e = world.spawn((Health::new(100.0), Invulnerable));
        let seen = std::rc::Rc::new(std::cell::RefCell::new(0u32));
        let s = seen.clone();
        bus.on(DAMAGE_MSG, move |_| *s.borrow_mut() += 1);
        assert_eq!(apply_hit(&mut world, &mut bus, e, None, 50.0, DamageKey::Explosion), 0.0);
        assert_eq!(world.get::<&Health>(e).unwrap().cur, 100.0);
        assert_eq!(*seen.borrow(), 0);
    }

    /// The two-tier split: [`apply_node_hit`] drains a part's [`NodeHealth`] and **tallies** rather than
    /// killing the hull; the primary [`Health`] is untouched by a node hit.
    #[test]
    fn node_health_tallies_and_leaves_hull_intact() {
        let mut world = World::new();
        let mut bus = EventBus::new();
        let e = world.spawn((Health::new(500.0), NodeHealth::new(40.0)));
        // Two node hits kill the node (tally 1) but not the object.
        assert_eq!(apply_node_hit(&mut world, &mut bus, e, None, 25.0, DamageKey::BulletLarge, false), 25.0);
        assert_eq!(apply_node_hit(&mut world, &mut bus, e, None, 25.0, DamageKey::BulletLarge, false), 15.0);
        let n = *world.get::<&NodeHealth>(e).unwrap();
        assert!(n.is_dead());
        assert_eq!(n.hits, 1, "part node tallies, does not kill the hull");
        // The hull (primary Health) is untouched by node damage.
        assert_eq!(world.get::<&Health>(e).unwrap().cur, 500.0);
    }

    /// Distance-staggered apply: two victims at different ranges from the same blast fire on different
    /// ticks — the nearer first — over the recovered stagger (`dist * 1/30`).
    #[test]
    fn blast_is_staggered_by_distance() {
        let mut world = World::new();
        let mut bus = EventBus::new();
        let center = Vec3::ZERO;
        // Near victim at 3 m (countdown 0.1 s), far victim at 15 m (countdown 0.5 s).
        let near = world.spawn((Transform::from_translation(Vec3::new(0.0, 0.0, 3.0)), Health::new(100.0)));
        let far = world.spawn((Transform::from_translation(Vec3::new(0.0, 0.0, 15.0)), Health::new(100.0)));
        let stats = crate::stats::ExplosiveStats { radius: 30.0, max_force: 1.0, damage: 60.0, min_force_falloff: 0.0 };
        let mut victims = gather_explosion_victims(&world, None, center, &stats, DamageKey::Explosion);
        assert_eq!(victims.len(), 2);
        // Tick 0.15 s: only the near victim's countdown (0.1) has elapsed.
        let hit = update_explosion(&mut world, &mut bus, None, center, &mut victims, DamageKey::Explosion, 0.15);
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].0, near);
        assert!(world.get::<&Health>(near).unwrap().cur < 100.0);
        assert_eq!(world.get::<&Health>(far).unwrap().cur, 100.0, "far victim not yet reached");
        // Another 0.4 s (0.55 total) reaches the far victim.
        let hit2 = update_explosion(&mut world, &mut bus, None, center, &mut victims, DamageKey::Explosion, 0.4);
        assert_eq!(hit2.len(), 1);
        assert_eq!(hit2[0].0, far);
        assert!(blast_fully_applied(&victims));
    }

    /// LOS/damage-shadow: a wall strictly between the blast and a victim shields them (no victim gathered).
    #[test]
    fn line_of_sight_shields_the_victim() {
        use mercs2_core::physics_query::{ClosestPoint, RayHit};
        struct Wall;
        impl PhysicsQuery for Wall {
            fn raycast(&self, origin: Vec3, dir: Vec3, _m: f32) -> Option<RayHit> {
                // A wall 1 m from the blast centre, before any victim.
                Some(RayHit { point: origin + dir * 1.0, normal: -dir, distance: 1.0, entity: None })
            }
            fn closest_point(&self, _p: Vec3, _m: f32) -> Option<ClosestPoint> {
                None
            }
            fn move_character(&self, pos: Vec3, delta: Vec3, _r: f32, _h: f32, _s: f32) -> Vec3 {
                pos + delta
            }
        }
        let mut world = World::new();
        let victim = world.spawn((Transform::from_translation(Vec3::new(0.0, 0.0, 8.0)), Health::new(100.0)));
        let stats = crate::stats::ExplosiveStats { radius: 20.0, max_force: 1.0, damage: 60.0, min_force_falloff: 0.0 };
        let victims = gather_explosion_victims(&world, Some(&Wall), Vec3::ZERO, &stats, DamageKey::Explosion);
        assert!(victims.is_empty(), "the wall shields the victim from the blast");
        let _ = victim;
    }

    /// The G18 table (`weapons_damage/gates/gen_g18_modifier_matrix.py`, the exe's `FUN_00631D40` run on
    /// the mid-mission capture): its `#` key arrays and its rows `(case, row, col, out bits)`, where an
    /// `out` of the seed `0xDEADBEEF` means the exe left `*out` unwritten.
    pub(crate) struct G18 {
        pub row_keys: Vec<u32>,
        pub col_keys: Vec<u32>,
        pub rows: Vec<(String, u32, u32, u32)>,
    }

    pub(crate) fn g18_table() -> G18 {
        let hex = |s: &str| u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("G18 {s}: {e}"));
        let keys = |l: &str, tag: &str| l.strip_prefix(tag).map(|r| r.split(' ').map(hex).collect::<Vec<_>>());
        let (mut row_keys, mut col_keys, mut rows) = (Vec::new(), Vec::new(), Vec::new());
        for l in include_str!("../gate_data/weapons/g18_modifier_matrix.tsv").lines() {
            if let Some(k) = keys(l, "# row_keys ") {
                row_keys = k;
            } else if let Some(k) = keys(l, "# col_keys ") {
                col_keys = k;
            } else if !l.starts_with('#') && !l.starts_with("case\t") {
                let f: Vec<&str> = l.split('\t').collect();
                assert_eq!(f.len(), 4, "G18 row {l:?}");
                rows.push((f[0].to_string(), hex(f[1]), hex(f[2]), hex(f[3])));
            }
        }
        assert_eq!((row_keys.len(), col_keys.len(), rows.len()), (34, 37, 3 * 36 * 39), "G18 table shape");
        G18 { row_keys, col_keys, rows }
    }

    /// Every G18 row against `m`: `full` on `m` itself, `no_rows` / `no_cols` on a copy with that count
    /// zeroed and the arrays kept (the generator zeroes `[0x017BBD30]` / `[0x017BBD34]` the same way).
    pub(super) fn g18_check(m: &ModifierMatrix, t: &G18) {
        let mut no_rows = m.clone();
        no_rows.n_rows = 0;
        let mut no_cols = m.clone();
        no_cols.n_cols = 0;
        for (case, row, col, out) in &t.rows {
            let mm = match case.as_str() {
                "full" => m,
                "no_rows" => &no_rows,
                "no_cols" => &no_cols,
                c => panic!("G18: unknown case {c}"),
            };
            let got = mm.cell(*row, *col).map_or(0xDEAD_BEEF, f32::to_bits);
            assert_eq!(got, *out, "G18 {case} row 0x{row:08X} col 0x{col:08X}");
        }
    }

    /// G18 on a matrix loaded from a `materialparam` container built from the table itself
    /// (`INFO {6, 0, 1, 34, 37}`, `DATA` = keys + the table's own known-key cells). The known-key cells
    /// therefore only round-trip the table; what this gates is the unknown-key → index 0 resolution
    /// (keys `0` and `0x12345678`) and the unwritten output on an empty axis. The shipped asset's
    /// cells are gated by `retail::g18_holds_on_the_shipped_modifier_key_asset`.
    #[test]
    fn g18_unknown_keys_and_empty_axes_match_the_exe() {
        let t = g18_table();
        assert_eq!(ModifierMatrix::new().cell(t.row_keys[0], t.col_keys[0]), None, "an unloaded matrix writes nothing");
        g18_check(&g18_matrix(&t), &t);
    }

    /// The mid-mission capture's matrix, loaded from a `materialparam` container built from G18.
    pub(crate) fn g18_matrix(t: &G18) -> ModifierMatrix {
        use mercs2_formats::ucfx::{write_ucfx_tree, UcfxNode};
        let mut data: Vec<u8> = t.row_keys.iter().chain(&t.col_keys).flat_map(|k| k.to_le_bytes()).collect();
        for &r in &t.row_keys {
            for &c in &t.col_keys {
                let out = t.rows.iter().find(|x| x.0 == "full" && x.1 == r && x.2 == c).map(|x| x.3);
                data.extend(out.unwrap_or_else(|| panic!("G18 has no full row 0x{r:08X} col 0x{c:08X}")).to_le_bytes());
            }
        }
        let info: Vec<u8> = [6u32, 0, 1, 34, 37].iter().flat_map(|w| w.to_le_bytes()).collect();
        let container = write_ucfx_tree(&[UcfxNode::leaf(*b"INFO", info), UcfxNode::leaf(*b"DATA", data)]);
        let mut p = MaterialParams::new();
        p.load_materialparam(&container).unwrap_or_else(|e| panic!("{e}"));
        p.matrix
    }

    /// `FUN_006323E0` stores the counts and appends the arrays; a body shorter than the counts need is an
    /// error; types 2–6 are kept as shipped under their exe loader's name; type 7 loads nothing.
    #[test]
    fn the_loader_appends_keeps_sibling_tables_and_rejects_short_bodies() {
        use mercs2_formats::ucfx::{write_ucfx_tree, UcfxNode};
        let words = |w: &[u32]| w.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        let one = |ty: u32, r: u32, c: u32, data: &[u32]| {
            write_ucfx_tree(&[UcfxNode::leaf(*b"INFO", words(&[6, 0, ty, r, c])), UcfxNode::leaf(*b"DATA", words(data))])
        };
        let mut p = MaterialParams::new();
        p.load_materialparam(&one(1, 1, 2, &[0xA, 0xB, 0xC, 1.5f32.to_bits(), 2.5f32.to_bits()])).unwrap();
        assert_eq!(p.matrix.cell(0xA, 0xC), Some(2.5));
        // A second load overwrites the counts and appends: the lookup still searches the first keys.
        p.load_materialparam(&one(1, 1, 1, &[0xD, 0xE, 9.0f32.to_bits()])).unwrap();
        let m = &p.matrix;
        assert_eq!((m.n_rows, m.n_cols, m.row_keys.len(), m.cells.len()), (1, 1, 2, 3));
        assert_eq!(m.cell(0xD, 0xE), Some(1.5), "row 0xA and column 0xB stay first");
        assert!(MaterialParams::new().load_materialparam(&one(1, 2, 2, &[1, 2, 3, 4])).is_err(), "short DATA");
        let mut sib = MaterialParams::new();
        sib.load_materialparam(&one(4, 1, 1, &[1, 2, 0])).unwrap();
        sib.load_materialparam(&one(6, 2, 3, &[7])).unwrap();
        let got: Vec<_> = sib.unported().iter().map(|t| (t.table_type, t.loader, t.n_rows, t.n_cols, t.len())).collect();
        assert_eq!(got, [(4, "FUN_00633230", 1, 1, 12), (6, "FUN_00633710 on 0x00DF6B44", 2, 3, 4)]);
        assert_eq!(sib.matrix.cell(1, 2), None, "a sibling table leaves the matrix empty");
        let mut skip = MaterialParams::new();
        skip.load_materialparam(&one(7, 1, 1, &[1, 2, 0])).unwrap();
        assert_eq!((skip.matrix.cell(1, 2), skip.unported().len()), (None, 0), "type 7 loads nothing");
    }
}

/// Game-gated: built by the `retail` feature, reads the `vz.wad` named by the repo-root
/// `.mercs2-local.toml`, and fails if it is absent.
#[cfg(all(test, feature = "retail"))]
mod retail {
    use super::tests::{g18_check, g18_table};
    use super::*;
    use mercs2_formats::ffcs::load_ffcs_archive;
    use mercs2_formats::sges::decompress_block;
    use mercs2_formats::types::TYPE_HASH_MATERIAL_PARAMS;
    use mercs2_formats::ucfx::block_chunk_spans;

    /// `pandemic_hash_m2("ModifierKey")`.
    const MODIFIER_KEY_NAME_HASH: u32 = 0x99C2_B81F;

    /// The shipped `materialparam` `ModifierKey` container (5404 bytes).
    fn shipped_modifier_key() -> Vec<u8> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let wad = mercs2_formats::game_paths::local_config_vz_wad(root).unwrap_or_else(|e| panic!("{e}"));
        let mut f = std::fs::File::open(&wad).unwrap_or_else(|e| panic!("{}: {e}", wad.display()));
        let size = f.metadata().expect("stat vz.wad").len();
        let archive = load_ffcs_archive(&mut f, size).expect("read FFCS");
        let mut found = Vec::new();
        for a in archive.aset.iter().filter(|a| a.asset_hash == MODIFIER_KEY_NAME_HASH) {
            let dec = decompress_block(&mut f, &archive.indx, a.block_index()).expect("decompress");
            for (e, span) in block_chunk_spans(&dec).unwrap_or_else(|e| panic!("{e}")) {
                if e.name_hash == MODIFIER_KEY_NAME_HASH && e.type_hash == TYPE_HASH_MATERIAL_PARAMS {
                    found.push(dec[span].to_vec());
                }
            }
        }
        assert_eq!(found.len(), 1, "one materialparam ModifierKey chunk");
        found.remove(0)
    }

    /// G18 in full on the matrix the shipped asset loads: the key arrays in the exe's order and every
    /// cell, unknown-key and empty-axis row bit-exact.
    #[test]
    fn g18_holds_on_the_shipped_modifier_key_asset() {
        let t = g18_table();
        let c = shipped_modifier_key();
        assert_eq!(c.len(), 5404);
        let mut p = MaterialParams::new();
        p.load_materialparam(&c).unwrap_or_else(|e| panic!("{e}"));
        assert!(p.unported().is_empty(), "the ModifierKey asset carries only the matrix");
        let m = &p.matrix;
        assert_eq!((m.n_rows, m.n_cols, m.cells.len()), (34, 37, 1258));
        assert_eq!((&m.row_keys, &m.col_keys), (&t.row_keys, &t.col_keys));
        g18_check(&m, &t);
    }
}
