//! The engine's side of the explosions: what [`mercs2_combat::explosion`] asks of the world ([`BlastWorld`]), and the push
//! a blast gives ([`Pushes`]): the object `0x0040B750` (vtable `0x00BA8994`) the world's slot `+0x14` (`0x00405B70`) makes.
//!
//! The objects that join a push in its first second because they were built or rebuilt in it (`0x0040B8B0`, the world's
//! list `+0x3090`) are [`Push::join`].
//!
//! Not ported: the loose things of the list `0x0117CF88` (`0x0040BF00`), and the table of the blasts' wind spheres
//! (`0x004B0C10`, [`WindSpheres`]). The push's side of that table ([`add_wind`], [`fade_wind`], [`destroy_wind`]) is here
//! and nothing in the runtime calls it.

use std::collections::BTreeSet;

use mercs2_core::glam::{Mat4, Quat, Vec3};
use mercs2_core::GuidMap;
use mercs2_physics::hkp::broadphase::BroadphaseHandle;
use mercs2_physics::hkp::HavokWorld;

use crate::combat::explosion::{BlastHost, ModelBox, RuntimeExplosion, Victim, KIND_PERSON, KIND_RAGDOLL};
use crate::combat::projectile::RayRequest;
use crate::combat::{Explosive, WeaponTemplates};
use crate::game_world::{HardpointLookup, StreamingWorld};
use crate::havok::HavokGame;

/// `+0x238`: how long a push goes on looking for those it has not pushed (a man whose ragdoll has not started).
const PUSH_SECONDS: f32 = 1.0;
/// `[0x00B92874]`: the least a box's largest side counts for in the join of `0x0040B8B0`.
const JOIN_MIN_SIDE: f32 = 2.0;
/// The victims a push holds (`0x005892B7`).
const PUSH_CAPACITY: usize = 0x40;
/// `[0x00BCDB94]`, `[0x00BEB4CC]`: the factors on MaxForce for a ragdoll and for a body.
const RAGDOLL_FORCE: f32 = 150.0;
const BODY_FORCE: f32 = f32::from_bits(0x3B83_126E);
/// The table `0x00DFDAE0`: a body's share of the push by the volume of its box, `(below, share)`.
const VOLUME_SHARE: [(f32, f32); 12] = [(0.02, 1.0), (0.05, 1.0), (0.5, 1.0), (1.5, 1.0), (2.0, 1.0), (5.0, 0.5), (10.0, 0.5), (25.0, 0.5), (40.0, 0.5), (60.0, 0.5), (200.0, 0.3), (f32::MAX, 0.1)];
/// `[0x00BBC7EC]`: the step from one of a body's five impulses to the next, of the height and of the force.
const STEP: f32 = 0.25;

/// One blast's push.
#[derive(Clone, Debug)]
struct Push {
    age: f32,
    centre: Vec3,
    radius: f32,
    max_force: f32,
    min_falloff: f32,
    /// The guids, each with whether it has been pushed.
    victims: Vec<(u32, bool)>,
}

impl Push {
    /// The share of the force at distance `d`.
    fn share(&self, d: f32) -> f32 {
        (1.0 - d / self.radius).max(self.min_falloff)
    }

    /// `0x0040B8B0`, in the push's first second (`0x0040BBD0`): every owner on the world's list of those built or rebuilt
    /// since the step's end ([`HavokGame::built`]) that is not yet a victim and has a body whose place is nearer than the
    /// radius, measured as the squared distance less the square of the box's largest side (at least `[0x00B92874]` = 2),
    /// becomes one (`0x0040CA70`: a guid already among the victims is not added again, and the victims hold 0x40).
    fn join(&mut self, world: &HavokWorld, game: &HavokGame) {
        if self.age >= PUSH_SECONDS {
            return;
        }
        for &guid in game.built() {
            if self.victims.len() >= PUSH_CAPACITY {
                break;
            }
            if self.victims.iter().any(|v| v.0 == guid) {
                continue;
            }
            let links = game.links.owner_links(guid);
            let size = if links.is_empty() { Vec3::ZERO } else { let b = world.object_box(links, false); Vec3::new(b[3] - b[0], b[4] - b[1], b[5] - b[2]) };
            let side = size.x.max(size.y).max(size.z).max(JOIN_MIN_SIDE);
            let near = links.iter().any(|h| match h {
                BroadphaseHandle::Entity(b) => (world.motion(*b).transform().0 - self.centre).length_squared() - side * side < self.radius * self.radius,
                BroadphaseHandle::Phantom(_) => false,
            });
            if near {
                self.victims.push((guid, false));
            }
        }
    }
}

/// The world's list of them (`+0x38B4`).
#[derive(Clone, Debug, Default)]
pub struct Pushes(Vec<Push>);

impl Pushes {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// `0x00405B10` → `0x0040BB80`: one step of every push, each victim pushed once. `fudge` answers an object's
    /// `ExplosionFudge`, `unit` the game's random state.
    pub fn step(&mut self, dt: f32, world: &mut HavokWorld, game: &mut HavokGame, fudge: &dyn Fn(u32) -> f32, unit: &mut dyn FnMut() -> f32) {
        for p in &mut self.0 {
            p.join(world, game);
            let mut victims = std::mem::take(&mut p.victims);
            for (guid, done) in victims.iter_mut().filter(|v| !v.1) {
                if game.ragdolls.active(*guid) {
                    push_ragdoll(p, *guid, world, game, fudge(*guid), unit);
                } else if kind_of(game, *guid) == Some(KIND_PERSON) {
                    continue;
                } else {
                    push_bodies(p, *guid, world, game, fudge(*guid));
                }
                *done = true;
            }
            p.victims = victims;
            p.age += dt;
        }
        self.0.retain(|p| p.age < PUSH_SECONDS);
    }
}

/// The class of `guid`'s PhysicsActor: the owner of its first link.
fn kind_of(game: &HavokGame, guid: u32) -> Option<i32> {
    if game.ragdolls.active(guid) {
        return Some(KIND_RAGDOLL);
    }
    let h = *game.links.owner_links(guid).first()?;
    game.links.get_handle(h).map(|l| l.owner.type_id)
}

/// `0x0040C1C0`: outwards and up at 45 degrees, for the ragdoll's own code to spread over its bodies.
fn push_ragdoll(p: &Push, guid: u32, world: &HavokWorld, game: &mut HavokGame, fudge: f32, unit: &mut dyn FnMut() -> f32) {
    let Some(at) = game.ragdolls.position(world, guid) else { return };
    let away = at - p.centre;
    let out = Vec3::new(away.x, 0.0, away.z).normalize_or_zero();
    let size = p.max_force * fudge * p.share(away.length()) * RAGDOLL_FORCE;
    // 0x00691800: the point is drawn about him.
    let (y, x, z) = (unit() * 1.75, unit() - 0.5, unit() - 0.5);
    let up = game.ragdolls.up(world, guid).unwrap_or(Vec3::Y);
    game.ragdolls.hit(guid, size, (out + Vec3::Y).normalize(), at + Vec3::new(x, y, z), up);
}

/// `0x0040C3F0`: each body of an object with a mass takes five impulses, one above the other from the bottom of its box to
/// its top, the upper ones stronger, each outwards and as much upwards; what that adds is then cut back where the body
/// already moved that way (`0x0040B540`).
fn push_bodies(p: &Push, guid: u32, world: &mut HavokWorld, game: &HavokGame, fudge: f32) {
    for &h in game.links.owner_links(guid) {
        let BroadphaseHandle::Entity(b) = h else { continue };
        let m = world.motion(b);
        let mass = m.mass();
        if world.is_fixed(b) || mass == 0.0 {
            continue;
        }
        let ((position, rotation), com) = (m.transform(), m.center_of_mass());
        let (lin, ang) = (m.linear_velocity(), m.angular_velocity());
        let (own, placed) = (world.object_box(&[h], false), world.object_box(&[h], true));
        let shape = ModelBox { min: Vec3::new(own[0], own[1], own[2]), max: Vec3::new(own[3], own[4], own[5]), position, rotation };
        let size = shape.max - shape.min;
        let volume = size.x * size.y * size.z;
        let share = VOLUME_SHARE.iter().find(|(below, _)| volume < *below).map_or(0.0, |s| s.1);
        let force = p.max_force * share * p.share(box_distance(p.centre.to_array(), &Mat4::from_rotation_translation(rotation, position).to_cols_array(), &own)) * BODY_FORCE * fudge * mass;
        let out = Vec3::new(com.x - p.centre.x, 0.0, com.z - p.centre.z).normalize_or_zero();
        let height = placed[4] - placed[1];
        let low = com.y - 0.5 * height;
        println!("[explosion] pushes 0x{guid:08X} ({mass:.0} kg, centre of mass {com:.2}) from {:.2}: {:.1} m/s out and up", p.centre, force / mass * 7.5);
        world.activate(b);
        let m = world.motion_mut(b);
        for i in 0..5 {
            let k = STEP * i as f32;
            let j = (out + Vec3::Y) * force * (1.0 + k);
            m.apply_point_impulse([j.x, j.y, j.z, 0.0], [com.x, low + k * height, com.z, 0.0]);
        }
        let lin = lin + less(m.linear_velocity() - lin, lin);
        let ang = ang + less(m.angular_velocity() - ang, ang);
        m.set_linear_velocity([lin.x, lin.y, lin.z, 0.0]);
        m.set_angular_velocity([ang.x, ang.y, ang.z, 0.0]);
    }
}

/// `0x0040B540`: `added` with each axis that goes the way of `had` made smaller by it, down to nothing.
fn less(added: Vec3, had: Vec3) -> Vec3 {
    let axis = |a: f32, h: f32| if a * h > 0.0 { (a.abs() - h.abs()).max(0.0).copysign(a) } else { a };
    Vec3::new(axis(added.x, had.x), axis(added.y, had.y), axis(added.z, had.z))
}

/// `0x0040B610` (eax = the point, ecx = the model matrix, edi = the box; the only caller is `0x0040C3F0` at `0x0040C5C7`):
/// the distance from `point` to the oriented box `bx` (`min x, y, z, max x, y, z`) whose place and axes are the rows of
/// `model` (row-major, as `0x004017A0` reads it: the translation at `+0x30`). The point less the translation goes through the
/// transpose of the matrix's 3x3 (`0x004017A0` swaps `+4/+0x10`, `+8/+0x20`, `+0x18/+0x24` and the result goes through
/// `D3DXVec3TransformNormal`, `0x0096BC76`); each axis then takes its gap `(max(v, hi) - min(v, lo)) - (hi - lo)` (the
/// compares at `0x0040B683..0x0040B6E5` keep the box's edge when `v` is not beyond it, a NaN included), and the root of
/// `(z² + y²) + x²` (`0x00401740`) comes back. All three axes are treated alike.
pub fn box_distance(point: [f32; 3], model: &[f32; 16], bx: &[f32; 6]) -> f32 {
    box_distance_squared(point, model, bx).sqrt()
}

/// `0x0040B610` up to its call of `0x00401740`: the sum `(z² + y²) + x²` of the three axes' gaps (see [`box_distance`]).
/// The exe's root is an x87 `fsqrt` of this float under the main thread's 53-bit control word, whose `st0` the caller
/// (`0x0040C5CC`) stores as a float.
pub fn box_distance_squared(point: [f32; 3], model: &[f32; 16], bx: &[f32; 6]) -> f32 {
    let d = [point[0] - model[12], point[1] - model[13], point[2] - model[14]];
    let mut inverse = [0.0f32; 16];
    for r in 0..3 {
        for c in 0..3 {
            inverse[4 * r + c] = model[4 * c + r];
        }
    }
    let v = mercs2_core::d3dx::vec3_transform_normal(d, &inverse);
    let gap = |v: f32, lo: f32, hi: f32| {
        let top = if v > hi { v } else { hi };
        let bottom = if lo > v { v } else { lo };
        (top - bottom) - (hi - lo)
    };
    let (gx, gy, gz) = (gap(v[0], bx[0], bx[3]), gap(v[1], bx[1], bx[4]), gap(v[2], bx[2], bx[5]));
    (gz * gz + gy * gy) + gx * gx
}

/// The table of the blasts' wind spheres, which a push's handle (`+0x234`, -1 for none) names: `[[[0x00E7ADFC] + 0x104] +
/// 0x178]` holds ten entries of 0x1C bytes from `+0x60`, each a place (`+0`), a strength (`+0xC`), a radius (`+0x10`), its
/// handle (`+0x14`) and a flag byte (`+0x18`). The particle wind (`0x0048A490`) walks those with a strength above 0
/// (`0x004B0D30`).
pub trait WindSpheres {
    /// `0x004B0C10` (eax = the entry, the stack = the table and the flag byte, 0 from a push): the sphere takes the unflagged
    /// entry of least strength, whatever its own strength is: the first at strength 0 (a free one), else it overwrites the
    /// weakest (the later of two equals). Its handle, from the counter `[0x01175A60]` (modulo 10000), comes back; -1 when all
    /// ten are flagged.
    fn add(&mut self, centre: [f32; 3], strength: f32, radius: f32) -> i32;
    /// `0x004B0CC0` (esi = handle, edx = the table): the entry that holds `handle` is freed (strength 0, handle -1, flag
    /// byte 0); none holding it, nothing happens.
    fn remove(&mut self, handle: i32);
    /// `0x004B0D00` (esi = the table, edx = handle) and, when it answers an entry, the store of `strength` at `entry + 0xC`
    /// (`0x0040BEF9`): false when `handle` is negative or no entry holds it.
    fn set_strength(&mut self, handle: i32, strength: f32) -> bool;
}

/// The strength of a push's wind sphere at `age` of `length` (`+0x23C`) seconds: `x = 1 - age / length` held to 0..1 (a NaN
/// stays), then `x² * 3` (`[0x00BA8990]`).
fn wind_strength(age: f32, length: f32) -> f32 {
    let x = (1.0 - age / length).clamp(0.0, 1.0);
    x * x * 3.0
}

/// `0x0040BD70` (esi = the push; the only caller is the push's constructor `0x0040B750` at `0x0040B84C`, with age 0 and
/// length 2): a push without a handle puts its wind sphere in the table, at its centre (`+0x21C`) with its radius
/// (`+0x228`), and keeps the handle that comes back. A strength that is not above `[0x00B977F8]` (1e-4; a NaN is not) adds
/// none.
pub fn add_wind(handle: &mut i32, age: f32, length: f32, centre: [f32; 3], radius: f32, spheres: &mut dyn WindSpheres) {
    if *handle != -1 {
        return;
    }
    let strength = wind_strength(age, length);
    if strength > 1.0e-4 {
        *handle = spheres.add(centre, strength, radius);
    }
}

/// `0x0040BE70` (edi = the push; called by `0x0040BB80` at `0x0040BB9F` while the age is below `+0x23C`): the push's wind
/// sphere weakens with the push's age. With the handle not -1, a strength below 1e-4 removes the sphere and forgets the
/// handle; otherwise the entry's strength is set, and the handle is forgotten when no entry holds it (without a removal).
pub fn fade_wind(handle: &mut i32, age: f32, length: f32, spheres: &mut dyn WindSpheres) {
    if *handle == -1 {
        return;
    }
    let strength = wind_strength(age, length);
    if 1.0e-4_f32 > strength {
        spheres.remove(*handle);
        *handle = -1;
    } else if !spheres.set_strength(*handle, strength) {
        *handle = -1;
    }
}

/// `0x0040B860` (ecx = the push, the stack's word = the delete flags; `ret 4`): the scalar deleting destructor. A handle
/// that is not -1 has its wind sphere removed (`0x004B0CC0`) and is forgotten; the base class's table is stored; with bit 0
/// of `flags` the memory is released (`0x0084ACD0`, which the caller's owner of the Rust value does by dropping it), and
/// that bit is what comes back.
pub fn destroy_wind(handle: &mut i32, flags: u32, spheres: &mut dyn WindSpheres) -> bool {
    if *handle != -1 {
        spheres.remove(*handle);
        *handle = -1;
    }
    flags & 1 != 0
}

/// [`BlastHost`] over the runtime's worlds.
pub struct BlastWorld<'a> {
    pub guids: &'a std::cell::RefCell<GuidMap>,
    pub havok: &'a HavokWorld,
    pub game: &'a HavokGame,
    pub stream: &'a std::cell::RefCell<StreamingWorld>,
    pub templates: &'a WeaponTemplates,
    pub pushes: &'a mut Pushes,
    pub water: &'a crate::water_sim::Waterline<'a>,
    /// What the blasts mark under them.
    pub marks: &'a mut Vec<crate::combat::Impact>,
    /// The entities whose explosion is over.
    pub deleted: &'a mut Vec<u32>,
    pub reported: &'a mut BTreeSet<u32>,
}

impl BlastWorld<'_> {
    fn template(&self, guid: u32) -> Option<u32> {
        self.guids.borrow().scene(guid).map(|r| r.template)
    }
}

impl BlastHost for BlastWorld<'_> {
    fn centre(&self, guid: u32) -> Result<Option<Vec3>, String> {
        Ok(self.guids.borrow().scene_frame(guid).map(|(p, _)| Vec3::from(p)))
    }

    /// The owners of the links of every handle whose broadphase box overlaps, in the query's order.
    fn in_box(&self, lo: Vec3, hi: Vec3) -> Result<Vec<Victim>, String> {
        let mut met: Vec<Victim> = Vec::new();
        for h in self.havok.in_aabb(lo.to_array(), hi.to_array())? {
            let Some(l) = self.game.links.get_handle(h) else { continue };
            if !met.iter().any(|v| v.guid == l.owner.guid) {
                met.push(Victim { guid: l.owner.guid, kind: l.owner.type_id });
            }
        }
        Ok(met)
    }

    fn kind_now(&self, guid: u32) -> Option<i32> {
        kind_of(self.game, guid)
    }

    /// INFERRED: the SceneObject's place for the actor's own (slot `+0x3C`); only the direction of the hit reads it.
    fn position(&self, guid: u32) -> Result<Option<Vec3>, String> {
        self.centre(guid)
    }

    fn node(&mut self, guid: u32, hash: u32) -> Result<Option<Vec3>, String> {
        let m = self.stream.borrow_mut().instance_hardpoint(HardpointLookup::FindTransforms, guid, hash)?;
        Ok(m.map(|m| Mat4::from_cols_array(&m).w_axis.truncate()))
    }

    fn model_box(&mut self, guid: u32) -> Result<Option<ModelBox>, String> {
        let Some((min, max)) = self.stream.borrow_mut().instance_model_box(guid)? else { return Ok(None) };
        Ok(self.guids.borrow().runtime_scene(guid).map(|r| ModelBox { min: min.into(), max: max.into(), position: r.pos.into(), rotation: Quat::from_array(r.quat).normalize() }))
    }

    fn modifier_key(&self, guid: u32) -> Result<u32, String> {
        let t = &self.templates.modifier_key;
        Ok(t.get(&guid).or_else(|| t.get(&self.template(guid)?)).copied().unwrap_or(0))
    }

    /// `0x00405B70`: nothing without a radius and a force; else the people and the objects with a moving body.
    fn push(&mut self, centre: Vec3, row: &Explosive, met: &[Victim]) {
        if row.max_force <= 0.0 || row.radius <= 0.0 {
            return;
        }
        let moves = |guid: u32| self.game.links.owner_links(guid).iter().any(|h| matches!(h, BroadphaseHandle::Entity(b) if !self.havok.is_fixed(*b) && self.havok.motion(*b).mass() > 0.0));
        let victims = met.iter().filter(|v| matches!(v.kind, KIND_PERSON) || moves(v.guid)).take(PUSH_CAPACITY).map(|v| (v.guid, false)).collect();
        self.pushes.0.push(Push { age: 0.0, centre, radius: row.radius, max_force: row.max_force, min_falloff: row.min_force_falloff, victims });
    }

    /// Over water that is nearer than what is under it the blast disturbs the water; else it leaves the mark of its
    /// DamageKey on what is under it, read from matrix B (`0x00497180` with its sixth argument 0).
    fn ground(&mut self, guid: u32, blast: &RuntimeExplosion, request: &RayRequest, hit: Option<&mercs2_core::WorldRayHit>) {
        let above_water = match self.water.query_480440(request.from, 1) {
            (_, Some(level)) => request.from[1] - level,
            (_, None) => f32::MAX,
        };
        let under = hit.map_or(f32::MAX, |h| request.from[1] - h.point.y);
        match hit {
            Some(h) if above_water > 0.0 && above_water > under => {
                // The node of the struck link (`+0x60`) is not on the ray's answer: none is named, as for a terrain cell.
                let impact = crate::combat::Impact::from_hit(h.point, h.normal, -Vec3::Y, false)
                    .on(h.owner_guid, 0)
                    .keyed(blast.damage_key)
                    .struck(u32::from(h.surface[0]) | u32::from(h.surface[1]) << 16, h.link_index);
                self.marks.push(impact);
            }
            _ if above_water.abs() <= blast.row.radius => {
                self.unported(0x0048_0FB0, guid, "the waves and the column (matrix E, row Water) of an explosion over water (0x0052C543)");
            }
            _ => {}
        }
    }

    fn delete(&mut self, guid: u32) {
        self.deleted.push(guid);
    }

    fn unported(&mut self, address: u32, guid: u32, what: &str) {
        if self.reported.insert(address) {
            println!("[unported] 0x{address:08X} explosion: {what} (first met on 0x{guid:08X}): it does nothing");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `0x0040B540`: a body that stands takes all of it, one already going that way only what is above its speed.
    #[test]
    fn what_a_body_already_has_is_taken_off() {
        assert_eq!(less(Vec3::new(3.0, 5.0, -2.0), Vec3::ZERO), Vec3::new(3.0, 5.0, -2.0));
        assert_eq!(less(Vec3::new(3.0, 5.0, -2.0), Vec3::new(1.0, 7.0, 4.0)), Vec3::new(2.0, 0.0, -2.0));
    }

    #[test]
    fn the_share_does_not_fall_below_the_row() {
        let p = Push { age: 0.0, centre: Vec3::ZERO, radius: 15.0, max_force: 500.0, min_falloff: 0.3, victims: Vec::new() };
        assert_eq!([0.0, 7.5, 15.0, 30.0].map(|d| p.share(d)), [1.0, 0.5, 0.3, 0.3]);
    }
}

#[cfg(test)]
mod fn_vectors {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"))
    }

    fn float(b: &[u8], at: usize) -> f32 {
        f32::from_bits(word(b, at))
    }

    /// `0x0040B540`: `less` against the exe, over every case of `tests/fn_vectors/0040b540.yaml` (247 returned, no
    /// fault; five of them pair operands whose exact difference sits at or next to a float halfway point or needs more than 53
    /// bits: the exe's one 53-bit subtraction rounded to a float equals the port's float subtraction for every operand pair). The exe copies `added` to the output and then, on each axis where `added * had > 0`, sets the axis to the
    /// sign of `added` times the larger of `|added| - |had|` and 0. Every axis of every case is compared bit for bit
    /// (a signalling NaN in `added` is copied as it is). The count checks that both paths were reached.
    #[test]
    fn fn_0040b540_less() {
        let v = Vectors::parse(include_str!("../tests/fn_vectors/0040b540.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0040b540"));
        assert_eq!(v.header("image_sha256"), Some("8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba"));
        let mut paths = [0usize; 2];
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let added = &c.inputs[0];
            assert_eq!(added.len(), 12, "case {}: added is three floats", c.index);
            assert_eq!(c.outputs[0].len(), 12, "case {}: out is three floats", c.index);
            let a = Vec3::new(float(added, 0), float(added, 4), float(added, 8));
            let had = Vec3::new(float(&c.inputs[2], 0), float(&c.inputs[3], 0), float(&c.inputs[4], 0));
            let (av, hv) = (a.to_array(), had.to_array());
            let rust = less(a, had);
            for (i, r) in rust.to_array().into_iter().enumerate() {
                assert_eq!(word(&c.outputs[0], 4 * i), r.to_bits(), "case {}: axis {i}", c.index);
                paths[usize::from(av[i] * hv[i] > 0.0)] += 1;
            }
        }
        assert!(paths[0] > 0 && paths[1] > 0, "both paths reached (keep, cut): {paths:?}");
    }
}
