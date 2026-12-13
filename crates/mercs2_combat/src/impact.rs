//! Impact-output channel — the **producer side** of the hit-FX pipeline.
//!
//! Every resolved combat hit (a hitscan bullet striking a surface, a projectile's direct impact, an
//! explosion detonating) emits an [`Impact`] record. Downstream presentation systems — the **decal**
//! table (`decaltable 0x3B0AABF8`: bullet holes / explosion marks / blood splatter) and the **PgFX
//! particle** system (impact sprays / scorch puffs) — consume these to spawn their world FX. This crate
//! only *produces* the records; the decal/particle consumers are wired in the game layer (no
//! leaf→leaf edge, carve rule §4).
//!
//! The three [`ImpactKind`] variants are exactly the combat-produced entries the `decaltable`
//! definition enumerates (`docs/type_hash_registry.md` §`0x3B0AABF8`): bullet holes, explosion marks,
//! and blood splatter. Tyre-track / burnout decals exist in the same table but are produced by the
//! vehicle system, not combat, so they are intentionally out of scope here.
//!
//! # Surface-normal derivation (honesty boundary)
//! The combat system does not know a struck surface's material, and only the physics `RayHit` carries a
//! true geometric normal. So:
//! - **Hitscan / projectile surface & body hits** use the physics `RayHit.normal` when it is a valid
//!   unit-ish vector; if the query returns a degenerate (zero) normal, we fall back to the **negated
//!   shot/projectile travel direction** (a face pointing back at the shooter — the conventional
//!   bullet-decal orientation).
//! - **Explosions** have no single surface (a radial blast), so the normal is a fixed **world-up**
//!   (`+Y`, canonical game space) — an FX-orientation convention, not a measured surface.
//! `// CONFIRM-LIVE:` the exe's decal/particle placement reads the actual struck triangle's normal and
//! material id from the physics contact; that contact data lands with the physics system (`DEFERRED.md`).

use glam::Vec3;

/// What kind of impact FX a resolved hit should produce — the combat-produced subset of the
/// `decaltable` (`0x3B0AABF8`) categories. A consumer maps each variant to its decal/particle template.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImpactKind {
    /// A round struck world geometry or a non-character body — a **bullet hole** decal + spark/dust.
    Bullet,
    /// A blast detonated — an **explosion mark** (scorch) decal + fireball/smoke.
    Explosion,
    /// A round struck a person (a [`mercs2_core::Human`]-bearing entity) — a **blood
    /// splatter** decal + blood spray. A damageable non-human (vehicle, destructible prop) is a
    /// `Bullet`, not blood: carrying `Health` is not what makes a target bleed.
    Blood,
}

/// One resolved-hit impact event: where the FX goes, how it is oriented, and which template to use.
/// Accumulated on the combat system and drained each frame by the game layer (see
/// [`crate::WeaponSystem::take_impacts`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Impact {
    /// World-space contact point where the FX is spawned.
    pub position: Vec3,
    /// Unit surface normal at the contact (FX facing). See the module docs for how it is derived.
    pub normal: Vec3,
    /// Which decal/particle family to spawn.
    pub kind: ImpactKind,
    /// The object and model node the round hit, whose frame the mark is kept in (`FUN_00499810` stores the mark's
    /// corners in the struck node's own frame): `None` for what has no object (ground, a blast).
    pub target: Option<ImpactTarget>,
    /// The round's DamageKey, the column of the decal matrix the hit reads (`FUN_0049718B`'s `[ebp+0x14]`); 0 where the hit has none.
    pub damage_key: u32,
    /// Which decal matrix the hit reads (`FUN_005305E0` `0x00530BC5`..`0x00530C49`): `FUN_00497180`'s sixth argument is 1 when
    /// the round's damage cell for the struck surface is above 0 (matrix A, `0x00DF6B20`), 0 otherwise (matrix B,
    /// `0x00DF6B44`). A round's hit that has no such cell is a B hit.
    pub hurts: bool,
    /// The ray record's surface of the hit (`WorldRayHit::surface`: two u16, the shape key the hit message carries), and the
    /// struck link's place in its owner's list: what names a terrain cell's collider subpart.
    pub shape_key: u32,
    pub link_index: u32,
    /// The hit ring's serial of the record that made this impact ([`crate::projectile::HitMessage::serial`]); 0 for none.
    /// The mark that starts a puff for it clears that record's `+0x58` through it.
    pub hit_serial: u32,
}

/// The struck object's guid and the model node of the hit (`HitMessage` `+0x04`, `+0x20`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImpactTarget {
    pub guid: u32,
    pub node: u32,
}

impl Impact {
    /// This impact, tied to the object and node it struck.
    pub fn on(mut self, guid: u32, node: u32) -> Self {
        self.target = Some(ImpactTarget { guid, node });
        self
    }

    /// This impact, with the DamageKey of the round that made it.
    pub fn keyed(mut self, damage_key: u32) -> Self {
        self.damage_key = damage_key;
        self
    }

    /// This impact, with the struck shape's key and link place ([`Self::shape_key`], [`Self::link_index`]).
    pub fn struck(mut self, shape_key: u32, link_index: u32) -> Self {
        self.shape_key = shape_key;
        self.link_index = link_index;
        self
    }

    /// This impact, with the serial of the hit record it was made from ([`Self::hit_serial`]).
    pub fn serial(mut self, serial: u32) -> Self {
        self.hit_serial = serial;
        self
    }

    /// This impact, with whether the round's damage cell for the struck surface is above 0 ([`Self::hurts`]).
    pub fn hurting(mut self, hurts: bool) -> Self {
        self.hurts = hurts;
        self
    }

    /// A surface/body hit (bullet hole or blood, depending on `is_character`). `surface_normal` is the
    /// physics contact normal if available; `travel_dir` is the shot/projectile unit heading, used to
    /// derive a facing when the contact normal is degenerate.
    pub fn from_hit(point: Vec3, surface_normal: Vec3, travel_dir: Vec3, is_character: bool) -> Self {
        let normal = normalize_or_back(surface_normal, travel_dir);
        Impact {
            position: point,
            normal,
            kind: if is_character { ImpactKind::Blood } else { ImpactKind::Bullet },
            target: None,
            damage_key: 0,
            hurts: false,
            shape_key: 0,
            link_index: 0,
            hit_serial: 0,
        }
    }

    /// An explosion detonation at `center`. A radial blast has no single surface, so the FX faces
    /// world-up (`+Y`, canonical game space) — see the module docs.
    pub fn explosion(center: Vec3) -> Self {
        Impact {
            position: center,
            normal: Vec3::Y,
            kind: ImpactKind::Explosion,
            target: None,
            damage_key: 0,
            hurts: false,
            shape_key: 0,
            link_index: 0,
            hit_serial: 0,
        }
    }
}

/// Return `surface_normal` normalized if it is a usable direction, else a unit facing back along the
/// travel direction (`-travel_dir`). Guarantees a finite, roughly-unit normal for the consumer.
fn normalize_or_back(surface_normal: Vec3, travel_dir: Vec3) -> Vec3 {
    if surface_normal.length_squared() > 1e-8 {
        surface_normal.normalize()
    } else {
        (-travel_dir).normalize_or_zero()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_hit_is_blood_surface_hit_is_bullet() {
        let b = Impact::from_hit(Vec3::new(1.0, 2.0, 3.0), Vec3::Y, Vec3::Z, true);
        assert_eq!(b.kind, ImpactKind::Blood);
        assert_eq!(b.position, Vec3::new(1.0, 2.0, 3.0));
        let s = Impact::from_hit(Vec3::ZERO, Vec3::Y, Vec3::Z, false);
        assert_eq!(s.kind, ImpactKind::Bullet);
    }

    #[test]
    fn degenerate_normal_falls_back_to_reverse_travel() {
        // Physics returned a zero normal → face back along the shot direction (+Z travel ⇒ -Z facing).
        let i = Impact::from_hit(Vec3::ZERO, Vec3::ZERO, Vec3::Z, false);
        assert!((i.normal - Vec3::new(0.0, 0.0, -1.0)).length() < 1e-6);
    }

    #[test]
    fn valid_normal_is_kept_and_normalized() {
        let i = Impact::from_hit(Vec3::ZERO, Vec3::new(0.0, 4.0, 0.0), Vec3::Z, false);
        assert!((i.normal - Vec3::Y).length() < 1e-6);
    }

    #[test]
    fn a_hit_keeps_the_object_and_node_it_struck() {
        let i = Impact::from_hit(Vec3::ZERO, Vec3::Y, Vec3::Z, false).on(0x4000_000E, 0x1234);
        assert_eq!(i.target, Some(ImpactTarget { guid: 0x4000_000E, node: 0x1234 }));
        assert_eq!(Impact::from_hit(Vec3::ZERO, Vec3::Y, Vec3::Z, false).target, None);
        assert_eq!(Impact::explosion(Vec3::ZERO).target, None);
    }

    #[test]
    fn an_impact_reads_matrix_b_until_its_round_hurts_the_surface() {
        let i = Impact::from_hit(Vec3::ZERO, Vec3::Y, Vec3::Z, false);
        assert!(!i.hurts, "no damage cell: matrix B");
        assert!(i.hurting(true).hurts);
        assert!(!i.hurting(true).hurting(false).hurts);
        assert!(!Impact::explosion(Vec3::ZERO).hurts);
    }

    #[test]
    fn explosion_faces_world_up() {
        let e = Impact::explosion(Vec3::new(5.0, 0.0, 5.0));
        assert_eq!(e.kind, ImpactKind::Explosion);
        assert_eq!(e.normal, Vec3::Y);
        assert_eq!(e.position, Vec3::new(5.0, 0.0, 5.0));
    }
}
