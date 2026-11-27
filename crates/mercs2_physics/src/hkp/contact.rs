//! `hkpSimpleConstraintContactMgr` (vtable `0xB589D4`, 0x80 bytes) and the contact atom it owns,
//! `hkpSimpleContactConstraintAtom` (type 0x16): the contact points, their per-point properties,
//! the point ids the narrowphase holds, and how they persist across steps.
//!
//! The manager's methods that need the bodies (add, remove, process) are on
//! [`super::entities::Entities`]; this module holds the data, the atom's storage functions and the id
//! allocator. Source: `contact_solve.md` §1.1–§1.5 and §2, with the storage functions read in the asm
//! (`0x8DCE10`, `0x8D4070`, `0x8D4930`, `0x8D47C0`, `0x8DD460`, `0x8F5040`, `0x8F51E0`, `0x8F5280`,
//! `0x8DD3C0`).
//!
//! The atom's memory layout (points at `+0x30`, properties after the reserved points) is kept as two
//! vectors; numReservedContactPoints is kept as the capacity the exe grows and shrinks. The
//! solver-memory accounting alloc and remove post to the island (`0x6AF380` and its inline inverse at
//! `0x8D410C`: hkpConstraintInfo sizes of the schema, result and elem-temp buffers) only sizes the
//! exe's buffers, which here are vectors, and is not kept.

use super::entity::RigidBody;
use super::x87::{ld, st};

/// The per-point properties stride with no user datas: `4·(udA + udB) + 0x14` (`0x8F5098`).
pub const PROPERTIES_STRIDE: u16 = 0x14;

/// The byte budget the data constructor divides by the stride for maxNumContactPoints
/// (`0x1400 / S`, `0x8DD40E`): 256 for the stride 0x14.
const MAX_CONTACT_POINT_BYTES: u16 = 0x1400;

/// properties flags bit 0: the point is new; only the deferred new-point pass clears it (`0x8DD377`).
pub const FLAG_NEW: u8 = 1;
/// properties flags bit 1: the point pairs with the one before it (`0x8DCE79`).
pub const FLAG_PAIRED: u8 = 2;

/// atom info.flags bit 2: the rolling radius must be computed again (alloc `0x8DCE1A`, remove
/// `0x8D4161`; cleared by the Jacobian builder `0xA21F4A`).
pub const INFO_RADIUS_DIRTY: u16 = 4;

/// The 32-byte `hkContactPoint`: position (xyz, w as the narrowphase left it) and the separating
/// normal (xyz) with the distance in its w.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContactPoint {
    pub position: [f32; 4],
    pub separating_normal: [f32; 4],
}

impl ContactPoint {
    /// `+0x1C` distance.
    pub fn distance(&self) -> f32 {
        self.separating_normal[3]
    }
}

/// `hkpContactPointProperties` with no user datas (stride 0x14).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContactPointProperties {
    /// `+0x00` impulseApplied: the normal impulse summed over the last solve, or the seed of a new
    /// point.
    pub impulse: f32,
    /// `+0x04` solverData: the position-error memory the next step's right-hand side reads.
    pub solver_data: f32,
    /// `+0x08` userData, written 0 by addContactPoint (`0x8D3ED4`).
    pub user_data: u32,
    /// `+0x0C` friction as an `hkUFloat8` index ([`super::ufloat8`]).
    pub friction: u8,
    /// `+0x0D` restitution · 128.
    pub restitution: u8,
    /// `+0x0E` maxImpulse as an `hkUFloat8` index, 0 for unlimited.
    pub max_impulse: u8,
    /// `+0x0F` flags: [`FLAG_NEW`], [`FLAG_PAIRED`].
    pub flags: u8,
    /// `+0x10` dataA: the penetration memory, clamped to at most −FLT_EPSILON by the right-hand side.
    pub data_a: f32,
}

impl ContactPointProperties {
    /// The record grow `0x8F51E0` zeroes (`rep stosd` at `0x8F5266`) for a new point.
    fn zeroed() -> ContactPointProperties {
        ContactPointProperties { impulse: 0.0, solver_data: 0.0, user_data: 0, friction: 0, restitution: 0, max_impulse: 0, flags: 0, data_a: 0.0 }
    }
}

/// `hkpSimpleContactConstraintAtom` without user datas.
#[derive(Clone, Debug, PartialEq)]
pub struct ContactAtom {
    /// `+0x06` numReservedContactPoints: the capacity, 1 at creation, doubled by grow and halved by
    /// shrink.
    pub num_reserved_contact_points: u16,
    /// `+0x0C` maxNumContactPoints = 0x1400 / stride.
    pub max_num_contact_points: u16,
    /// `+0x10` info.flags ([`INFO_RADIUS_DIRTY`]; bit 0 is also set by remove, no reader found).
    pub info_flags: u16,
    /// `+0x12` info.index: the friction axis, an index into the identity rows at `0xBF65A0`; 3 at
    /// creation (no axis yet).
    pub info_index: u16,
    /// `+0x14`..`+0x2C` info.data: [0] the rolling radius; [1..7] the friction solver results the
    /// export writes, (λt0, rhs0, λt1, rhs1, λroll, rhsRoll).
    pub info_data: [f32; 7],
    /// `+0x30`: the points.
    pub points: Vec<ContactPoint>,
    /// The properties, one a point.
    pub properties: Vec<ContactPointProperties>,
}

impl ContactAtom {
    /// The data constructor's atom (`0x8DD3C0` → create `0x8F5040` with capacity 1): no points,
    /// flags 0, axis index 3, data 0.
    fn new() -> ContactAtom {
        ContactAtom {
            num_reserved_contact_points: 1,
            max_num_contact_points: MAX_CONTACT_POINT_BYTES / PROPERTIES_STRIDE,
            info_flags: 0,
            info_index: 3,
            info_data: [0.0; 7],
            points: Vec::new(),
            properties: Vec::new(),
        }
    }

    /// `+0x04` numContactPoints.
    pub fn num_contact_points(&self) -> usize {
        self.points.len()
    }

    /// grow `0x8F51E0`: past the capacity it becomes min(2·max(n, 2), maxNum); the new point's
    /// properties are zeroed.
    fn grow(&mut self, point: ContactPoint) {
        let n = self.points.len() as u16;
        if n >= self.num_reserved_contact_points {
            let cap = 2 * n.max(2);
            self.num_reserved_contact_points = if cap >= self.max_num_contact_points { self.max_num_contact_points } else { cap };
        }
        self.points.push(point);
        self.properties.push(ContactPointProperties::zeroed());
    }

    /// shrink `0x8F5280` with k = 1: the capacity halves when 2·(n + 1) ≤ it.
    fn shrink(&mut self) {
        let n = self.points.len() as i32;
        if 2 * (n + 1) <= i32::from(self.num_reserved_contact_points) {
            self.num_reserved_contact_points >>= 1;
        }
    }
}

/// One contact manager: the pair of bodies, the atom, the id table and the island bookkeeping.
#[derive(Clone, Debug, PartialEq)]
pub struct ContactManager {
    /// `+0x58`, `+0x5C` the constraint instance's entities A and B (handles of the world's
    /// entities).
    pub body_a: usize,
    pub body_b: usize,
    /// `+0x10` reservedContactPoints.
    pub reserved_contact_points: u16,
    /// `+0x12` skipProcessCallbacks: the steps left before processContact fires its callbacks again.
    pub skip_process_callbacks: u16,
    /// `+0x20` the id manager's table: id → point index, 0xFF for a free id. It never shrinks.
    pub id_table: Vec<u8>,
    /// `+0x3C` the atom.
    pub atom: ContactAtom,
    /// `+0x60` the instance's priority. The ctor computes it from the dispatcher's quality tables
    /// (`u16[disp + 0x1C58 + 0x40·s8[disp + 0x1BB0 + 10·qA + qB]]` with qA, qB the entities' u16
    /// `+0x2A`, `0x8D46A0`–`0x8D46C6`); those tables are the collision stages', so the caller passes
    /// it. Below 3 the island step builds the constraint in its walk, otherwise after it.
    pub priority: u8,
    /// The constraint instance's `+0x08` owner: the handle of the island the constraint is in, its
    /// master's (`FUN_008E1030` `0x8E10DD`; cleared by `FUN_008E0BF0`, the stolen store at `0x4B6586`).
    /// The owner's `+0x0C` adds the constraint on the first point and its `+0x10` removes it on the
    /// last.
    pub island: Option<usize>,
    /// The internal record's `+0x1A`: whether the master is the instance's entity B (A's motion type
    /// is 7, `0x8E1099`–`0x8E10D2`).
    pub master_is_b: bool,
    /// The internal record's `+0x22`: the instance's place in the slave entity's constraintsSlave
    /// (`0x8E1391`).
    pub slave_index: u16,
    /// The constraint-internal record's `+0x12` callback request flags: bit 0 asks the island step for
    /// the deferred new-point pass (addContactPoint `0x8D403F`, the owner's `+0x14` with 1).
    pub callback_request_flags: u8,
}

impl ContactManager {
    /// The manager ctor `0x8D4640` as the factory `0x8D4740` calls it (A from cdA, B from cdB): no
    /// reserved points, countdown 0, an empty id table, the data constructor's atom.
    pub(crate) fn new(body_a: usize, body_b: usize, priority: u8) -> ContactManager {
        ContactManager {
            body_a,
            body_b,
            reserved_contact_points: 0,
            skip_process_callbacks: 0,
            id_table: Vec::new(),
            atom: ContactAtom::new(),
            priority,
            island: None,
            master_is_b: false,
            slave_index: 0,
            callback_request_flags: 0,
        }
    }

    /// Whether the constraint is in an island (the instance's `+0x28` internal record is set).
    pub fn in_island(&self) -> bool {
        self.island.is_some()
    }

    /// The point index of a live id, or a hard error for a free or unknown one.
    pub fn point_index(&self, id: u16) -> usize {
        match self.id_table.get(usize::from(id)) {
            Some(&index) if index != 0xFF => usize::from(index),
            _ => panic!("contact point id {id} is not live in this manager (id table {:?})", self.id_table),
        }
    }

    /// getContactPoint `0x8D4260`.
    pub fn contact_point(&self, id: u16) -> &ContactPoint {
        &self.atom.points[self.point_index(id)]
    }

    /// getContactPointProperties `0x8D4280`.
    pub fn contact_point_properties(&self, id: u16) -> &ContactPointProperties {
        &self.atom.properties[self.point_index(id)]
    }

    /// reserveContactPoints `0x8D3A70`: refused (true) when n + k + reserved > maxNum − 2 (signed);
    /// otherwise reserved = u8(u8(reserved) + u8(k)).
    pub fn reserve_contact_points(&mut self, k: i32) -> bool {
        let n = self.atom.points.len() as i32;
        if n + k + i32::from(self.reserved_contact_points) > i32::from(self.atom.max_num_contact_points) - 2 {
            return true;
        }
        self.reserved_contact_points = u16::from((self.reserved_contact_points as u8).wrapping_add(k as u8));
        false
    }

    /// Whether addContactPoint refuses another point (`0x8D3DB1`–`0x8D3DC7`, signed).
    pub(crate) fn is_full(&self) -> bool {
        i32::from(self.reserved_contact_points) + self.atom.points.len() as i32 > i32::from(self.atom.max_num_contact_points) - 2
    }

    /// allocateContactPoint `0x8DCE10` with the point addContactPoint copies in right after it: the
    /// radius-dirty bit, grow, impulse and solverData +0.0, flags new, or new and paired when the
    /// previous point is neither paired nor impulse-limited; then newId for the new index. Answers
    /// the id.
    pub(crate) fn allocate_contact_point(&mut self, point: ContactPoint) -> u16 {
        self.atom.info_flags |= INFO_RADIUS_DIRTY;
        let n = self.atom.points.len();
        self.atom.grow(point);
        let props = &self.atom.properties;
        let flags = if n > 0 && props[n - 1].flags & FLAG_PAIRED == 0 && props[n - 1].max_impulse == 0 { FLAG_NEW | FLAG_PAIRED } else { FLAG_NEW };
        self.atom.properties[n].flags = flags;
        self.new_id(n as u8)
    }

    /// newId `0x8DD460`: the highest free id takes the index; with none free the table appends.
    fn new_id(&mut self, index: u8) -> u16 {
        if let Some(id) = self.id_table.iter().rposition(|&t| t == 0xFF) {
            self.id_table[id] = index;
            return id as u16;
        }
        self.id_table.push(index);
        (self.id_table.len() - 1) as u16
    }

    /// The data's removePoint `0x8D4070`: the id freed; the points after it move down (shiftDown
    /// `0x8D4930`, order kept); the slot it left loses its pair bit (on the atom before shrink, so
    /// also when it was the last); shrink; ids above it move down (`0x8D47C0`); info.flags |= 5.
    /// Answers the points left.
    pub(crate) fn remove_point(&mut self, id: u16) -> usize {
        let index = self.point_index(id);
        self.id_table[usize::from(id)] = 0xFF;
        self.atom.points.remove(index);
        self.atom.properties.remove(index);
        if let Some(p) = self.atom.properties.get_mut(index) {
            p.flags &= !FLAG_PAIRED;
        }
        self.atom.shrink();
        for t in self.id_table.iter_mut().rev() {
            if *t != 0xFF && usize::from(*t) > index {
                *t -= 1;
            }
        }
        self.atom.info_flags |= 5;
        self.atom.points.len()
    }
}

/// setupProperties `0x8D47F0` for a pair without user datas:
/// friction byte = encode(f32(√f32(fB·fA))), restitution byte = fistp(f32(f32(√f32(rB·rA))·128)) (round
/// to nearest even), maxImpulse 0.
pub(crate) fn setup_properties(props: &mut ContactPointProperties, a: &RigidBody, b: &RigidBody) {
    let mu = st(ld(st(ld(b.material.friction) * ld(a.material.friction))).sqrt());
    props.friction = super::ufloat8::encode(mu);
    let r = st(ld(st(ld(b.material.restitution) * ld(a.material.restitution))).sqrt());
    let r128 = st(ld(r) * 128.0);
    props.restitution = (ld(r128).round_ties_even() as i32) as u8;
    props.max_impulse = 0;
}

/// The added event (addContactPoint's event at its `L+0x5C`): `body_a`/`body_b` the entities of the
/// collidables the narrowphase passed, the point as passed, the properties, the projected velocity
/// (v(cdA) − v(cdB))·n, the status a listener sets to reject the point, and the process delay a
/// listener may set (it becomes the manager's countdown).
pub struct ContactPointAddedEvent<'a> {
    pub body_a: usize,
    pub body_b: usize,
    pub id: u16,
    pub point: ContactPoint,
    pub properties: &'a mut ContactPointProperties,
    pub projected_velocity: f32,
    pub reject: bool,
    pub delay: u16,
}

/// The confirmed event of the deferred new-point pass (`E` at its `S+0x8C`): the seed reads the
/// projected velocity back from it after the listeners (`0x8DD1D4`).
pub struct ContactPointConfirmedEvent<'a> {
    pub body_a: usize,
    pub body_b: usize,
    pub point: ContactPoint,
    pub properties: &'a mut ContactPointProperties,
    pub projected_velocity: f32,
}

/// The removed event (`0x8D41C3`): the id, the properties (none for a free id), the instance's
/// entities.
pub struct ContactPointRemovedEvent<'a> {
    pub id: u16,
    pub properties: Option<&'a ContactPointProperties>,
    pub body_a: usize,
    pub body_b: usize,
}

/// The process event (`0x8D4322`–`0x8D43B7`): the entities of the collidables and the ids of the
/// refreshed points.
pub struct ContactProcessEvent<'a> {
    pub body_a: usize,
    pub body_b: usize,
    pub ids: &'a [u16],
}

/// One entry of the narrowphase's process output (`+0x10` on, 0x30 bytes each): the refreshed point
/// and its id (`+0x20`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProcessEntry {
    pub point: ContactPoint,
    pub id: u16,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(x: f32) -> ContactPoint {
        ContactPoint { position: [x, 0.0, 0.0, 0.0], separating_normal: [0.0, 1.0, 0.0, 0.0] }
    }

    fn flags(m: &ContactManager) -> Vec<u8> {
        m.atom.properties.iter().map(|p| p.flags).collect()
    }

    /// Manager `0x1C8ACF00` of the capture `20261021_chris-jacobs-flying-winch`: an inline id table
    /// `01 00 02 03` with four points, capacity 4, atom info.flags bit 0 set, the points paired
    /// 1/3/1/3 before the deferred pass cleared bit 0 (captured 0/2/0/2). Add, add, remove id 0, then
    /// three adds produce exactly that: the highest free id is taken first, and the removal halves the
    /// capacity before it grows back.
    #[test]
    fn the_id_allocator_reproduces_manager_1c8acf00() {
        let mut m = ContactManager::new(0, 1, 1);
        assert_eq!((m.allocate_contact_point(point(0.0)), m.allocate_contact_point(point(1.0))), (0, 1));
        assert_eq!(m.atom.num_reserved_contact_points, 4);
        assert_eq!(m.remove_point(0), 1);
        assert_eq!(m.atom.num_reserved_contact_points, 2);
        let ids = [2.0, 3.0, 4.0].map(|x| m.allocate_contact_point(point(x)));
        assert_eq!(ids, [0, 2, 3]);
        assert_eq!(m.id_table, [1, 0, 2, 3]);
        assert_eq!(m.atom.num_reserved_contact_points, 4);
        assert_eq!(flags(&m), [1, 3, 1, 3]);
        assert_eq!(m.atom.info_flags & 1, 1);
    }

    /// Manager `0x1C8AA800` of the winch capture: a heap table of 20 entries, ids 0–16 free and
    /// 17 → 2, 18 → 1, 19 → 0, capacity 4, flags 1/3/1. The table only grows when every id is live,
    /// so it once held 20 points; after they all left, three adds take ids 19, 18 and 17.
    #[test]
    fn the_id_allocator_reproduces_manager_1c8aa800() {
        let mut m = ContactManager::new(0, 1, 1);
        for i in 0..20 {
            assert_eq!(m.allocate_contact_point(point(i as f32)), i);
        }
        assert_eq!(m.atom.num_reserved_contact_points, 32);
        for id in 0..20 {
            m.remove_point(id);
        }
        assert_eq!(m.atom.num_reserved_contact_points, 1);
        let ids = [0.0, 1.0, 2.0].map(|x| m.allocate_contact_point(point(x)));
        assert_eq!(ids, [19, 18, 17]);
        let mut want = vec![0xFF; 17];
        want.extend([2, 1, 0]);
        assert_eq!(m.id_table, want);
        assert_eq!(m.atom.num_reserved_contact_points, 4);
        assert_eq!(flags(&m), [1, 3, 1]);
    }

    /// The gate of setupProperties `0x8D47F0` with the encoder `0x43D080`, from the materials of the
    /// winch capture's entities (`+0x84` friction, `+0x88` restitution) to the property bytes of their
    /// managers' points (`+0x0C`..`+0x0E`):
    /// - boat `0x1DF9D000` (0.3, `0x3E99999A`) on terrain `0x1E45C800` (1.0): manager `0x1C8A6C80`,
    ///   props `0x1C8A6250`: friction 38, restitution 0, maxImpulse 0; so too `0x1C8AA800` (body
    ///   `0x1D995600`, 0.3) and `0x1C9A1A00` (body `0x1E381E00`, 0.3);
    /// - terrain on `0x1E560000` (friction 0.0): manager `0x1C8ACF00`, props `0x1E6630B0`: friction 1.
    #[test]
    fn setup_properties_reproduces_the_captured_bytes() {
        use crate::hkp::entity::{Material, RESPONSE_SIMPLE_CONTACT};
        use crate::hkp::{Motion, RigidBody};
        let body = |friction: u32| {
            let material = Material { response_type: RESPONSE_SIMPLE_CONTACT, friction: f32::from_bits(friction), restitution: 0.0 };
            RigidBody::new(Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2), material, 0, 0)
        };
        let (boat, terrain, zero) = (body(0x3E99_999A), body(0x3F80_0000), body(0));
        let mut p = ContactPointProperties::zeroed();
        setup_properties(&mut p, &boat, &terrain);
        assert_eq!((p.friction, p.restitution, p.max_impulse), (38, 0, 0));
        setup_properties(&mut p, &terrain, &zero);
        assert_eq!((p.friction, p.restitution, p.max_impulse), (1, 0, 0));
    }

    /// A removed point's successor slides into its slot and loses its pair bit, so the pairing moves
    /// with the points; reserve refuses past maxNum − 2.
    #[test]
    fn removal_shifts_points_and_unpairs_the_slid_one() {
        let mut m = ContactManager::new(0, 1, 1);
        for x in 0..4 {
            m.allocate_contact_point(point(x as f32));
        }
        assert_eq!(flags(&m), [1, 3, 1, 3]);
        m.remove_point(1);
        assert_eq!(flags(&m), [1, 1, 3]);
        assert_eq!(m.atom.points.iter().map(|p| p.position[0]).collect::<Vec<_>>(), [0.0, 2.0, 3.0]);
        assert_eq!(m.id_table, [0, 0xFF, 1, 2]);
        assert_eq!(m.atom.max_num_contact_points, 256);
        assert!(!m.reserve_contact_points(251));
        assert!(m.reserve_contact_points(1));
    }
}
