//! The explosions of the weapon driver: the RuntimeExplosion rows (`0x017BEF40`, stride 0x40, made by `0x0052A680` from an
//! entity's `Explosive` row), their pass `0x0052C730`, who is hit (`0x0052AEC0`), who is covered (`0x0052BD60`) and the
//! damage each takes (`0x0052A830`).
//!
//! The pass runs after the rounds' flight and before the hit ring, the damage queue and the kill ring (`0x0051D064`), so a
//! blast a kill spawns is first seen by the next frame's pass. It posts area explosion messages (class 1) into the damage
//! queue, which the applier ([`crate::damage::damage_pass`]) takes in the same frame, and hands the victims to the push
//! (`0x00405B70`, the engine's).

use crate::damage::{DamageMessage, ModifierMatrix};
use crate::projectile::{RayJobs, RayRequest};
use crate::stats::Explosive;

/// The job tag of the blast's rays (`push 0x13E89AEB`).
pub const RAY_TAG: u32 = 0x13E8_9AEB;
/// `[0x00DF57B4]`: the layers that cover a victim from a blast.
pub const COVER_MASK: u32 = 0x2009_BFD8;
/// `[0x00DF57B0]`: the layers of the ray down to the ground.
pub const GROUND_MASK: u32 = 2;
/// The DamageKey of a blast without a `DamageKey` row (`0x0052A6FF`).
pub const DEFAULT_DAMAGE_KEY: u32 = 0xED05_7225;
/// `[0x00BBB99C]`: how far above the centre the second ray starts, and each of two rays' share of the damage.
const HALF: f32 = 0.5;
/// `[0x00BBC7EC]`: how far from the middle of a box its two rays end, of its height.
const QUARTER: f32 = 0.25;
/// `Explosive.Detail` / `rec+0x34`: no rays, everyone met is hit at once.
const DETAIL_NO_RAYS: u32 = 2;
/// More victims than this take one ray each (`0x0052B7A0`).
const MANY: usize = 8;

/// The hardpoints of a person the rays end at: two rays (`0x0052B9C7`, `0x0052BA16`, the second the head), one (`0x0052BA72`).
const PERSON_LOW: u32 = 0xA76C_9842;
const PERSON_HIGH: u32 = crate::projectile::BONE_HEAD;
const PERSON_ONE: u32 = 0x4C77_33ED;

/// The class an object's slot `+0xE0` answers: a person's actor, a person's ragdoll.
pub const KIND_PERSON: i32 = 1;
pub const KIND_RAGDOLL: i32 = 12;

/// The classes a blast looks at at all (`0x0052B55B`..`0x0052B58A`).
pub fn can_be_hit(kind: i32) -> bool {
    matches!(kind, 0..=4 | 6 | 8 | 10 | 12 | 14)
}

/// The classes a ray decides about (`0x0052B6A8`..`0x0052B6C8`); the others of [`can_be_hit`] are hit at once.
pub fn can_be_covered(kind: i32) -> bool {
    matches!(kind, 0..=4 | 8 | 10)
}

/// An object the blast's box met: the owner of a body or phantom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Victim {
    pub guid: u32,
    pub kind: i32,
}

/// An object's model box in its own frame (the instance's `+0x94`, the model's `+0x1C`) and where that frame is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelBox {
    pub min: glam::Vec3,
    pub max: glam::Vec3,
    pub position: glam::Vec3,
    pub rotation: glam::Quat,
}

impl ModelBox {
    /// The middle of the box in the world.
    pub fn middle(&self) -> glam::Vec3 {
        self.position + self.rotation * ((self.min + self.max) * HALF)
    }
    /// `0x0052A760` on the point taken into the box's frame: how far `p` is from the box, 0 inside.
    pub fn distance(&self, p: glam::Vec3) -> f32 {
        let local = self.rotation.conjugate() * (p - self.position);
        box_distance_squared(self.min, self.max, local).sqrt()
    }
}

/// `0x0052A760` (`eax` = box, `ecx` = point; the caller takes the root, `0x0052A9BD`): the squared distance, a gap per axis, 0 inside
/// the slab (`[0x11766F0..0x11766F8]` are zeros). In z, past the box's max (`0x0052A7F3`..`0x0052A7FC`) the gap goes into
/// the y term (`MOVAPS XMM2,XMM0`) and the z term is the zero constant (`0x0052A7FF`): the y gap is dropped. The sum is
/// `(y + z) + x` (`0x0052A816`, `0x0052A81E`).
fn box_distance_squared(min: glam::Vec3, max: glam::Vec3, p: glam::Vec3) -> f32 {
    let gap = |lo: f32, hi: f32, v: f32| if lo > v { lo - v } else if v > hi { v - hi } else { 0.0 };
    let x = gap(min.x, max.x, p.x);
    let mut y = gap(min.y, max.y, p.y);
    let z = if min.z > p.z {
        min.z - p.z
    } else {
        if p.z > max.z {
            y = p.z - max.z;
        }
        0.0
    };
    (y * y + z * z) + x * x
}

/// What the explosion pass asks of the world.
pub trait BlastHost {
    /// The entity's SceneObject position (`0x00434F10`), `None` when the entity is gone.
    fn centre(&self, guid: u32) -> Result<Option<glam::Vec3>, String>;
    /// The owners of everything in the box `lo`..`hi` (`0x00404160`), each once.
    fn in_box(&self, lo: glam::Vec3, hi: glam::Vec3) -> Result<Vec<Victim>, String>;
    /// What `guid`'s PhysicsActor is now: a person whose ragdoll is active is [`KIND_RAGDOLL`]; `None` without one.
    fn kind_now(&self, guid: u32) -> Option<i32>;
    /// The object's position (slot `+0x3C`).
    fn position(&self, guid: u32) -> Result<Option<glam::Vec3>, String>;
    /// The world position of the node `hash` of the object's model instance.
    fn node(&mut self, guid: u32, hash: u32) -> Result<Option<glam::Vec3>, String>;
    fn model_box(&mut self, guid: u32) -> Result<Option<ModelBox>, String>;
    /// `guid`'s ModifierKey row 0 (`0x00DF8690`), 0 without one.
    fn modifier_key(&self, guid: u32) -> Result<u32, String>;
    /// The world's slot `+0x14` (`0x00405B70`) with the blast's radius and force and the objects its box met.
    fn push(&mut self, centre: glam::Vec3, row: &Explosive, met: &[Victim]);
    /// `0x0052C320`: the ray down from the blast answered (job B).
    fn ground(&mut self, guid: u32, blast: &RuntimeExplosion, request: &RayRequest, hit: Option<&mercs2_core::WorldRayHit>);
    /// `0x004F30D0`: the entity goes.
    fn delete(&mut self, guid: u32);
    /// One line the first time the code at `address` finds something the port does not hold.
    fn unported(&mut self, address: u32, guid: u32, what: &str);
}

/// A victim waiting for its rays (job A).
#[derive(Clone, Debug, PartialEq)]
struct Covered {
    guid: u32,
    rays: Vec<u32>,
}

/// A `RuntimeExplosion` row.
#[derive(Clone, Debug, PartialEq)]
pub struct RuntimeExplosion {
    /// `+0x1C`: the entity's `Explosive` row.
    pub row: Explosive,
    /// `+0x2C`.
    pub damage_key: u32,
    /// `+0x30`: `FUN_006654B0` of the entity, its SceneObject's template.
    pub root: u32,
    /// `+0x28`: 0, or the object whose death spawned the blast (`0x00524445`..`0x0052444F`: `FUN_005234F0` writes the dead
    /// guid into the row of each object its SpawnOnDeath block spawned). Job A's rays ignore it (`0x0052B9D8`.., flag 1)
    /// and the damage message carries it at `+0x20` (`0x0052A830`).
    pub ignored: u32,
    /// `+0x34`: the row's Detail, lowered when the blast meets many.
    pub detail: u32,
    /// `+0x38`, seconds.
    pub age: f32,
    /// `+0x3C` bit 2.
    pub collected: bool,
    /// `+0x3C` bit 0: the entity goes with the row; clear when it has a RedEffectComponent, whose end takes it away.
    pub deletes_entity: bool,
    /// `+0x20`: job A.
    covered: Vec<Covered>,
    /// `+0x24`: job B.
    ground: Option<u32>,
}

impl RuntimeExplosion {
    /// `0x0052A680`.
    pub fn new(row: Explosive, damage_key: Option<u32>, root: u32, has_effect: bool) -> RuntimeExplosion {
        RuntimeExplosion {
            row,
            damage_key: damage_key.unwrap_or(DEFAULT_DAMAGE_KEY),
            root,
            ignored: 0,
            detail: row.detail,
            age: 0.0,
            collected: false,
            deletes_entity: !has_effect,
            covered: Vec::new(),
            ground: None,
        }
    }
}

/// `0x0052AA11`..`0x0052AA52`: the damage at distance `d` before the modifier matrix, `scale` the share of it that is
/// not covered.
pub fn amount(row: &Explosive, d: f32, scale: f32) -> f32 {
    let f = (1.0 - d / row.radius).clamp(0.0, 1.0);
    row.min_damage.max(row.damage * f) * scale
}

/// The RuntimeExplosion container, in the order the rows were made.
#[derive(Clone, Debug, Default)]
pub struct Explosions {
    rows: Vec<(u32, RuntimeExplosion)>,
}

impl Explosions {
    pub fn insert(&mut self, guid: u32, row: RuntimeExplosion) {
        match self.rows.iter_mut().find(|(g, _)| *g == guid) {
            Some((_, r)) => *r = row,
            None => self.rows.push((guid, row)),
        }
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// `0x0052C730`: one frame of every explosion. The rays go into `jobs`, flushed later in the frame, and are read in
    /// the next one; the damage goes to `post`.
    pub fn pass(&mut self, dt: f32, jobs: &mut RayJobs, matrix: &ModifierMatrix, host: &mut dyn BlastHost, post: &mut dyn FnMut(DamageMessage)) -> Result<(), String> {
        let mut rows = std::mem::take(&mut self.rows);
        let mut failed = None;
        rows.retain_mut(|(guid, rec)| match step(*guid, rec, dt, jobs, matrix, host, post) {
            Ok(stays) => stays,
            Err(e) => {
                failed.get_or_insert(format!("the explosion 0x{guid:08X}: {e}"));
                false
            }
        });
        self.rows = rows;
        failed.map_or(Ok(()), Err)
    }
}

/// One row's frame; false when the row goes.
fn step(guid: u32, rec: &mut RuntimeExplosion, dt: f32, jobs: &mut RayJobs, matrix: &ModifierMatrix, host: &mut dyn BlastHost, post: &mut dyn FnMut(DamageMessage)) -> Result<bool, String> {
    // Retail reads the position through the entity's SceneObject handle; a blast whose entity is gone has none.
    let Some(centre) = host.centre(guid)? else { return Ok(false) };
    if !rec.covered.is_empty() {
        uncovered(guid, rec, centre, jobs, matrix, host, post)?;
    }
    if let Some(job) = rec.ground.take() {
        if let Some((request, hit)) = jobs.slot(job)? {
            host.ground(guid, rec, request, hit);
        }
    }
    if !rec.collected {
        rec.collected = true;
        collect(guid, rec, centre, jobs, matrix, host, post)?;
    }
    let waiting = !rec.covered.is_empty();
    rec.age += dt;
    if dt < rec.age || dt <= 0.0 {
        if !waiting && rec.row.max_age <= rec.age {
            if rec.deletes_entity {
                host.delete(guid);
            }
            return Ok(false);
        }
    } else {
        let to = [centre.x, centre.y - rec.row.radius, centre.z];
        rec.ground = Some(jobs.submit(RayRequest { from: centre.to_array(), to, mask: GROUND_MASK, ignore: 0, ignore_flag: 0, tag: RAY_TAG }));
    }
    Ok(true)
}

/// `0x0052AEC0`: everything in the box, the push, then who is hit at once and who is asked about by rays.
fn collect(guid: u32, rec: &mut RuntimeExplosion, centre: glam::Vec3, jobs: &mut RayJobs, matrix: &ModifierMatrix, host: &mut dyn BlastHost, post: &mut dyn FnMut(DamageMessage)) -> Result<(), String> {
    let r = glam::Vec3::splat(rec.row.radius);
    let met = host.in_box(centre - r, centre + r)?;
    host.push(centre, &rec.row, &met);
    if rec.row.arc > 0.0 {
        host.unported(0x0052_B5E7, guid, "the cone of an explosion with an Arc: it hits all around");
    }
    let mut asked = Vec::new();
    for v in met.into_iter().filter(|v| can_be_hit(v.kind)) {
        if rec.detail != DETAIL_NO_RAYS && can_be_covered(v.kind) {
            asked.push(v);
        } else if let Some(at) = host.position(v.guid)? {
            hurt(guid, rec, centre, at - centre, v, 1.0, matrix, host, post)?;
        }
    }
    if asked.len() > MANY {
        rec.detail = rec.row.detail.saturating_sub(1).max(1);
    }
    let two = rec.detail == 0;
    let above = centre + glam::Vec3::new(0.0, HALF, 0.0);
    for v in asked {
        let ends: Vec<(glam::Vec3, glam::Vec3)> = if v.kind == KIND_PERSON {
            let nodes: &[(glam::Vec3, u32)] = if two { &[(centre, PERSON_LOW), (above, PERSON_HIGH)] } else { &[(centre, PERSON_ONE)] };
            let mut ends = Vec::with_capacity(2);
            for &(from, node) in nodes {
                match host.node(v.guid, node)? {
                    Some(to) => ends.push((from, to)),
                    // Retail's lookup leaves the matrix on its stack as it was.
                    None => host.unported(0x0068_8770, v.guid, "a person without the hardpoint a blast's ray ends at: that ray is not cast"),
                }
            }
            ends
        } else {
            let Some(b) = host.model_box(v.guid)? else { continue };
            let (mid, q) = (b.middle(), (b.max.y - b.min.y) * QUARTER);
            if two {
                vec![(centre, mid - glam::Vec3::new(0.0, q, 0.0)), (above, mid + glam::Vec3::new(0.0, q, 0.0))]
            } else {
                vec![(centre, mid)]
            }
        };
        let rays = ends.into_iter().map(|(from, to)| jobs.submit(RayRequest { from: from.to_array(), to: to.to_array(), mask: COVER_MASK, ignore: rec.ignored, ignore_flag: 1, tag: RAY_TAG })).collect();
        rec.covered.push(Covered { guid: v.guid, rays });
    }
    Ok(())
}

/// `0x0052BD60`: the rays' answers. One that struck nothing or the victim itself counts; the victim is hit with the mean
/// of the counting rays' vectors and their share.
fn uncovered(guid: u32, rec: &mut RuntimeExplosion, centre: glam::Vec3, jobs: &RayJobs, matrix: &ModifierMatrix, host: &mut dyn BlastHost, post: &mut dyn FnMut(DamageMessage)) -> Result<(), String> {
    let two = rec.detail == 0;
    for c in std::mem::take(&mut rec.covered) {
        let (mut sum, mut count) = (glam::Vec3::ZERO, 0.0f32);
        for &job in &c.rays {
            let Some((request, hit)) = jobs.slot(job)? else { continue };
            if hit.is_none_or(|h| h.owner_guid == 0 || h.owner_guid == c.guid) {
                sum += glam::Vec3::from(request.to) - glam::Vec3::from(request.from);
                count += 1.0;
            }
        }
        let Some(kind) = host.kind_now(c.guid) else { continue };
        if count > 0.0 {
            let share = if two { count * HALF } else { count };
            hurt(guid, rec, centre, sum / count, Victim { guid: c.guid, kind }, share, matrix, host, post)?;
        }
    }
    Ok(())
}

/// `0x0052A830` for an object without a RuntimeNodeHealth row (the port holds none): one message for the whole object.
fn hurt(guid: u32, rec: &RuntimeExplosion, centre: glam::Vec3, delta: glam::Vec3, v: Victim, scale: f32, matrix: &ModifierMatrix, host: &mut dyn BlastHost, post: &mut dyn FnMut(DamageMessage)) -> Result<(), String> {
    if matches!(v.kind, KIND_RAGDOLL | 14) {
        return Ok(());
    }
    let d = if v.kind == KIND_PERSON { delta.length() } else { host.model_box(v.guid)?.map_or(delta.length(), |b| b.distance(centre)) };
    let cell = matrix.cell(host.modifier_key(v.guid)?, rec.damage_key).unwrap_or(0.0);
    post(DamageMessage {
        guid: v.guid,
        word_04: 0,
        amount: cell * amount(&rec.row, d, scale),
        link_index: u32::MAX,
        record_24: u32::MAX,
        record_28: 0,
        words_18: [guid, rec.root, rec.ignored],
        vector_24: delta.normalize_or_zero().to_array(),
        vector_30: centre.to_array(),
        bits: 1 << 3,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;
    use mercs2_core::WorldRayHit;

    /// The shipped `Explosion (Handheld RPG)` `0x8000A5F2`, its frag `0x8000A5F3` and `Explosion (Hand Grenade)` `0x8000A5F0`.
    const RPG: Explosive = Explosive { radius: 5.0, max_age: 0.2, max_force: 0.0, min_force_falloff: 0.3, damage: 200.0, min_damage: 0.0, arc: 0.0, detail: 0 };
    const FRAG: Explosive = Explosive { radius: 15.0, max_force: 500.0, damage: 300.0, min_damage: 40.0, ..RPG };

    const HUMAN: u32 = 0xAD43_1BF0;
    const EXPLOSION: u32 = 0x1693_0AFE;

    #[derive(Default)]
    struct Place {
        victims: Vec<(Victim, Vec3)>,
        deleted: Vec<u32>,
        pushed: usize,
        ground: usize,
    }

    impl BlastHost for Place {
        fn centre(&self, _g: u32) -> Result<Option<Vec3>, String> {
            Ok(Some(Vec3::ZERO))
        }
        fn in_box(&self, lo: Vec3, hi: Vec3) -> Result<Vec<Victim>, String> {
            Ok(self.victims.iter().filter(|(_, p)| p.cmpge(lo).all() && p.cmple(hi).all()).map(|(v, _)| *v).collect())
        }
        fn kind_now(&self, guid: u32) -> Option<i32> {
            self.victims.iter().find(|(v, _)| v.guid == guid).map(|(v, _)| v.kind)
        }
        fn position(&self, guid: u32) -> Result<Option<Vec3>, String> {
            Ok(self.victims.iter().find(|(v, _)| v.guid == guid).map(|(_, p)| *p))
        }
        fn node(&mut self, guid: u32, _h: u32) -> Result<Option<Vec3>, String> {
            self.position(guid)
        }
        fn model_box(&mut self, guid: u32) -> Result<Option<ModelBox>, String> {
            Ok(self.position(guid)?.map(|position| ModelBox { min: Vec3::splat(-1.0), max: Vec3::splat(1.0), position, rotation: glam::Quat::IDENTITY }))
        }
        fn modifier_key(&self, _g: u32) -> Result<u32, String> {
            Ok(HUMAN)
        }
        fn push(&mut self, _c: Vec3, _r: &Explosive, _m: &[Victim]) {
            self.pushed += 1;
        }
        fn ground(&mut self, _g: u32, _b: &RuntimeExplosion, _r: &RayRequest, _h: Option<&WorldRayHit>) {
            self.ground += 1;
        }
        fn delete(&mut self, guid: u32) {
            self.deleted.push(guid);
        }
        fn unported(&mut self, address: u32, _g: u32, what: &str) {
            panic!("0x{address:08X}: {what}");
        }
    }

    /// Every ray from a start above the ground plane's 0.25 m mark hits `blocker`; the others hit nothing.
    #[derive(Debug)]
    struct Wall {
        low: Option<u32>,
        high: Option<u32>,
    }

    impl mercs2_core::WorldRayQuery for Wall {
        fn cast_ray(&self, ray: &mercs2_core::WorldRay) -> Result<Option<WorldRayHit>, String> {
            let by = if ray.from.y > 0.25 { self.high } else { self.low };
            Ok(by.map(|owner_guid| WorldRayHit { point: ray.to, normal: Vec3::Y, fraction: 1.0, owner_guid, owner_kind: 6, owner_flag_15: false, link_index: 0, surface: [0; 2], surface_flag: 0, shape_keys: [0; 8] }))
        }
    }

    /// The captured matrix; its cell (Human, Explosion) is 1.
    fn matrix() -> ModifierMatrix {
        crate::damage::tests::g18_matrix(&crate::damage::tests::g18_table())
    }

    /// Frames of 1/60 s until the rows are gone; the messages of each.
    fn run(row: Explosive, victims: Vec<(Victim, Vec3)>, wall: Wall) -> (Vec<Vec<DamageMessage>>, Place) {
        let (mut all, mut jobs, mut host) = (Explosions::default(), RayJobs::default(), Place { victims, ..Default::default() });
        all.insert(0x4000_0100, RuntimeExplosion::new(row, Some(EXPLOSION), 0x8000_A5F2, false));
        let links = mercs2_core::RuntimePhysicalLinks::new();
        let mut frames = Vec::new();
        while !all.is_empty() && frames.len() < 100 {
            let mut posted = Vec::new();
            all.pass(1.0 / 60.0, &mut jobs, &matrix(), &mut host, &mut |m| posted.push(m)).unwrap();
            jobs.flush(&wall, &links, &crate::projectile::NoPhysicsActorRows).unwrap();
            frames.push(posted);
        }
        (frames, host)
    }

    fn person(guid: u32, x: f32) -> (Victim, Vec3) {
        (Victim { guid, kind: KIND_PERSON }, Vec3::new(x, 0.0, 0.0))
    }

    /// The amounts of `0x0052A830` on the shipped rows: linear to the radius, never below MinDamage.
    #[test]
    fn the_amount_falls_to_the_radius_and_not_below_the_minimum() {
        assert_eq!([0.0, 2.5, 5.0, 6.0].map(|d| amount(&RPG, d, 1.0)), [200.0, 100.0, 0.0, 0.0]);
        assert_eq!([0.0, 7.5, 14.9, 20.0].map(|d| amount(&FRAG, d, 1.0)), [300.0, 150.0, 40.0, 40.0]);
        assert_eq!(amount(&FRAG, 20.0, 0.5), 20.0);
    }

    /// The rays are cast in the blast's first frame and read in the next; the row goes when it is MaxAge old, its entity
    /// with it.
    #[test]
    fn a_person_is_hit_a_frame_later_and_the_blast_lives_its_max_age() {
        let (frames, host) = run(RPG, vec![person(7, 2.0)], Wall { low: None, high: None });
        assert!(frames[0].is_empty());
        assert_eq!(frames[1].len(), 1);
        let m = frames[1][0];
        // Two rays to the same point, one from 0.5 m up: the mean vector is (2, -0.25, 0).
        assert!((m.amount - amount(&RPG, Vec3::new(2.0, -0.25, 0.0).length(), 1.0)).abs() < 1e-4, "{m:?}");
        assert_eq!((m.guid, m.class(), m.link_index, m.words_18), (7, 1, u32::MAX, [0x4000_0100, 0x8000_A5F2, 0]));
        assert!(frames[2..].iter().all(Vec::is_empty));
        assert_eq!(frames.len(), 12, "0.2 s of 1/60 s frames");
        assert_eq!((host.deleted.as_slice(), host.pushed, host.ground), (&[0x4000_0100][..], 1, 1));
    }

    /// A wall before one of the two rays halves the damage, one before both takes it all; the victim's own body is no wall.
    #[test]
    fn cover_takes_half_or_all_of_the_damage() {
        let total = |wall| run(RPG, vec![person(7, 2.0)], wall).0.iter().flatten().map(|m| m.amount).sum::<f32>();
        assert_eq!(total(Wall { low: Some(9), high: Some(9) }), 0.0);
        assert!((total(Wall { low: Some(9), high: None }) - amount(&RPG, Vec3::new(2.0, -0.5, 0.0).length(), 0.5)).abs() < 1e-4);
        assert!((total(Wall { low: None, high: Some(9) }) - amount(&RPG, 2.0, 0.5)).abs() < 1e-4);
        assert!(total(Wall { low: Some(7), high: Some(7) }) > 100.0);
    }

    /// A blast a death spawned (`+0x28` = the dead object, `FUN_005234F0` `0x00524445`..) casts its cover rays with that
    /// guid ignored and flag 1 (`0x0052B9D8`..), and its messages carry it at `+0x20`.
    #[test]
    fn a_death_blasts_rays_ignore_the_dead_object() {
        let (mut all, mut jobs, mut host) = (Explosions::default(), RayJobs::default(), Place { victims: vec![person(7, 2.0)], ..Default::default() });
        let mut rec = RuntimeExplosion::new(RPG, Some(EXPLOSION), 0x8000_A5F2, false);
        rec.ignored = 0x4000_0033;
        all.insert(0x4000_0100, rec);
        let mut posted = Vec::new();
        all.pass(1.0 / 60.0, &mut jobs, &matrix(), &mut host, &mut |m| posted.push(m)).unwrap();
        assert!(!jobs.requests().is_empty());
        assert!(jobs.requests().iter().filter(|q| q.tag == RAY_TAG).all(|q| (q.ignore, q.ignore_flag) == (0x4000_0033, 1) || q.mask == GROUND_MASK));
        let links = mercs2_core::RuntimePhysicalLinks::new();
        jobs.flush(&Wall { low: None, high: None }, &links, &crate::projectile::NoPhysicsActorRows).unwrap();
        all.pass(1.0 / 60.0, &mut jobs, &matrix(), &mut host, &mut |m| posted.push(m)).unwrap();
        assert_eq!(posted[0].words_18, [0x4000_0100, 0x8000_A5F2, 0x4000_0033]);
    }

    /// More than eight asked about: one ray each, from the centre, at full share. A ragdoll takes nothing. A building (6) is
    /// hit at once, by the distance to its box.
    #[test]
    fn many_victims_take_one_ray_a_ragdoll_none_and_a_building_no_wait() {
        let (frames, _) = run(RPG, (0..9).map(|i| person(i + 1, 1.0 + 0.1 * i as f32)).collect(), Wall { low: None, high: Some(99) });
        assert_eq!(frames[1].len(), 9);
        assert!((frames[1][0].amount - amount(&RPG, 1.0, 1.0)).abs() < 1e-4);
        let others = vec![(Victim { guid: 1, kind: KIND_RAGDOLL }, Vec3::X), (Victim { guid: 2, kind: 6 }, Vec3::new(3.0, 0.0, 0.0)), (Victim { guid: 3, kind: 5 }, Vec3::X)];
        let (frames, _) = run(RPG, others, Wall { low: None, high: None });
        assert_eq!(frames[0].iter().map(|m| (m.guid, m.amount)).collect::<Vec<_>>(), [(2, amount(&RPG, 2.0, 1.0))]);
        assert!(frames[1..].iter().all(Vec::is_empty));
    }
}

#[cfg(test)]
mod fn_vectors {
    use super::box_distance_squared;
    use glam::Vec3;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// An invalid operation gives `0xFFC00000` on any x86 processor; the arm64 machine the tests run on gives
    /// `0x7FC00000` for the same Rust (lane brief, 2026-12-22). Those two compare equal; nothing else is loosened.
    fn same_bits(exe: u32, port: u32) -> bool {
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    #[test]
    fn fn_0052a760_box_distance_squared() {
        let v = Vectors::parse(include_str!("../tests/fn_vectors/0052a760.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0052a760"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let at = |b: &[u8], i: usize| f32::from_bits(u32::from_le_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]));
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let (p, b) = (&c.inputs[0], &c.inputs[1]);
            let got = box_distance_squared(Vec3::new(at(b, 0), at(b, 1), at(b, 2)), Vec3::new(at(b, 3), at(b, 4), at(b, 5)), Vec3::new(at(p, 0), at(p, 1), at(p, 2)));
            assert!(same_bits(c.output_u32(1), got.to_bits()), "case {}: exe {:08x} port {:08x}", c.index, c.output_u32(1), got.to_bits());
        }
    }
}
