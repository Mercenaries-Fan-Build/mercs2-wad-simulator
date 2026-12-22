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

/// One modifier atom of a constraint instance's `+0x10` chain (thread memory, 0x30 bytes each: `+0x00` u16 type,
/// `+0x10` u16 own size 0x30, `+0x12` u16 child size, `+0x14` child, `+0x20` factor A, `+0x24` factor B; the
/// installers write only `+0x00`, `+0x10`, `+0x20`, `+0x24` and `0x8E0F20` the child words, and no reader reads
/// another byte). Only the two types the game's contact listeners install are held; the chain's other types (0x19
/// from `0x8E1940`, 0x1A from `0x8E1740`, 0x1B from `0x8E1A20`) are not ported.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ConstraintModifier {
    /// Type 0x17 (the plant's soft contact, installed by `0x8E1630`): the Jacobian builder scales the query's
    /// virtMassFactor, tau and damping by `factor_a` and caps each point's dataA (`0xA1FFC4`–`0xA2020A`);
    /// callback flags 2 (`0x8FB190`).
    SoftContact { factor_a: f32, factor_b: f32 },
    /// Type 0x18 (the mass changer, installed by the car's `0x449130`): the builder scales the inverse inertia
    /// and mass of accumulator A by `factor_a` and of B by `factor_b` for the child's rows and restores them
    /// after (`0xA202AB`–`0xA20533`); callback flags 0, schema size +0x50 (`0x8FB190`).
    MassChanger { factor_a: f32, factor_b: f32 },
}

impl ConstraintModifier {
    /// `+0x00` of a soft-contact atom.
    pub const SOFT_CONTACT: u16 = 0x17;
    /// `+0x00` of a mass-changer atom.
    pub const MASS_CHANGER: u16 = 0x18;

    /// The atom's `+0x00` type.
    pub fn atom_type(&self) -> u16 {
        match self {
            ConstraintModifier::SoftContact { .. } => Self::SOFT_CONTACT,
            ConstraintModifier::MassChanger { .. } => Self::MASS_CHANGER,
        }
    }

    /// The callback request flags `0x8FB190` answers for the atom (its table `0x8FB1BC`: 0x17 → `0x8FB1A4`, 2;
    /// 0x18 → `0x8FB1AC`, 0).
    pub fn callback_flags(&self) -> u8 {
        match self {
            ConstraintModifier::SoftContact { .. } => 2,
            ConstraintModifier::MassChanger { .. } => 0,
        }
    }

    /// `+0x20` and `+0x24`.
    pub fn factors(&self) -> (f32, f32) {
        match *self {
            ConstraintModifier::SoftContact { factor_a, factor_b } | ConstraintModifier::MassChanger { factor_a, factor_b } => (factor_a, factor_b),
        }
    }
}

/// `0x8FB1D0(head, &info)`: the OR of `0x8FB190`'s flags over every chain atom from the head down to the first
/// below type 0x17. `FUN_008E1030` ORs it into a constraint's new record (`0x8E1140`–`0x8E1155`).
pub fn chain_callback_flags(chain: &[ConstraintModifier]) -> u8 {
    chain.iter().fold(0, |f, m| f | m.callback_flags())
}

/// A constraint instance's modifier chain and its record's callback request flags, as an installer reaches them
/// (`hkpConstraintInstance` `+0x10`, the internal record `+0x12`): `modifiers` outermost first, the contact atom
/// below the last; `in_island` whether the instance has an internal record (`+0x28`) at the time of the call;
/// `body_a`, `body_b` the instance's entities `+0x14`, `+0x18` (the manager's A and B, not the collidables'
/// order).
pub struct ConstraintAccess<'a> {
    pub modifiers: &'a mut Vec<ConstraintModifier>,
    pub callback_request_flags: &'a mut u8,
    pub in_island: bool,
    pub body_a: usize,
    pub body_b: usize,
}

impl ConstraintAccess<'_> {
    /// `0x8E0EC0(instance, type)`: the first chain atom of `atom_type`, from the head down.
    pub fn find_modifier(&mut self, atom_type: u16) -> Option<&mut ConstraintModifier> {
        self.modifiers.iter_mut().find(|m| m.atom_type() == atom_type)
    }

    /// `0x8E0EF0(instance)`: the innermost modifier of the chain, the last atom whose child is not a modifier (type
    /// below 0x17) and the one `0x8E0F20` links a type 0x1A atom under (`0x8E0F55`–`0x8E0F63`); its index in the
    /// chain. `None` is the exe's null answer (no chain head) and also a chain of no held modifier, whose head is the
    /// contact atom itself, a node the port's chain does not hold and whose child word the exe's walk would read as
    /// a pointer.
    pub fn innermost_modifier(&self) -> Option<usize> {
        self.modifiers.len().checked_sub(1)
    }

    /// `0x8E0F20(instance, owner, atom)` for the two held types (neither 0x1A, which goes innermost, and with no
    /// 0x1B head, after which it would go, since neither is held): the owner's `+0x18` (`0x6C8210` for the island
    /// and `0xB5A058`'s counting owner alike, a bare `ret`); the atom becomes the head (`0x8E0FDE`).
    /// - In an island (`0x8E0FE3`–`0x8E0FFC`): its child is the record's atoms (`+0xC`), the old head, so the chain
    ///   is kept; then `0x8FB190`'s flags are ORed into the record's `+0x12` (`0x8E0FA4`). The record's buffer sizes
    ///   `0x6AF380` (`+0x14`/`+0x16`/`+0x18` and the owner's `+0x08`..`+0x14`) size the exe's solver buffers, which
    ///   here are vectors, and are not kept.
    /// - Not in an island (`0x8E1001`–`0x8E101D`): its child is what the data's `+0x2C` (`getConstraintInfo`)
    ///   answers, the data's own contact atom, not the old head: every modifier already on the chain is cut off
    ///   (unreachable to `0x8E0EC0`, `0x8FB1D0` and the destructor `0x8E49F0`, so retail leaks it; catalog #69),
    ///   and the chain is the new atom alone. No flag is ORed (there is no record).
    pub fn add_modifier(&mut self, m: ConstraintModifier) {
        if self.in_island {
            self.modifiers.insert(0, m);
            *self.callback_request_flags |= m.callback_flags();
        } else {
            self.modifiers.clear();
            self.modifiers.push(m);
        }
    }

    /// `0x8E1630(manager, entity A, entity B, owner, a, b)`, the soft-contact install (the plant listener's
    /// `0x41B6F0` calls it): a 0x17 already on the chain takes `a` and `b` (`fld`/`fstp`, `0x8E1696`–`0x8E16A1`);
    /// otherwise a new 0x17 (its allocation defaults 0.1 `[0xB11FD8]` and 20.0 `[0xB595D4]` overwritten by `a`
    /// and `b` before the add) goes through [`ConstraintAccess::add_modifier`]. Entity A and B are not read. The
    /// monitor stream's timer markers (`[0xDFE754]`, `rdtsc`) have no effect on the physics and are not kept; the
    /// allocation's null arm (`0x8E16EC`, a write through null when the thread memory is exhausted) has no
    /// counterpart.
    pub fn soft_contact(&mut self, factor_a: f32, factor_b: f32) {
        if let Some(ConstraintModifier::SoftContact { factor_a: a, factor_b: b }) = self.find_modifier(ConstraintModifier::SOFT_CONTACT) {
            (*a, *b) = (factor_a, factor_b);
            return;
        }
        self.add_modifier(ConstraintModifier::SoftContact { factor_a, factor_b });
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
    /// the deferred new-point pass (addContactPoint `0x8D403F`, the owner's `+0x14` with 1); bit 1 a soft
    /// contact on the chain (`0x8FB190`; no reader on the single-CPU path).
    pub callback_request_flags: u8,
    /// The instance's `+0x10` modifier chain, outermost (the head) first; empty when `+0x10` is null. It lives
    /// as long as the manager (the destructor `0x8E49F0` frees it), across the constraint leaving and
    /// re-entering islands.
    pub modifiers: Vec<ConstraintModifier>,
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
            modifiers: Vec::new(),
        }
    }

    /// Whether the constraint is in an island (the instance's `+0x28` internal record is set).
    pub fn in_island(&self) -> bool {
        self.island.is_some()
    }

    /// The manager's constraint as an installer reaches it, in or out of an island as the manager is now.
    pub fn constraint(&mut self) -> ConstraintAccess<'_> {
        let in_island = self.in_island();
        ConstraintAccess { modifiers: &mut self.modifiers, callback_request_flags: &mut self.callback_request_flags, in_island, body_a: self.body_a, body_b: self.body_b }
    }

    /// `0x8E0EC0(instance, type)` on the manager's constraint ([`ConstraintAccess::find_modifier`]).
    pub fn find_modifier(&self, atom_type: u16) -> Option<&ConstraintModifier> {
        self.modifiers.iter().find(|m| m.atom_type() == atom_type)
    }

    /// `0x8E0F20` on the manager's constraint ([`ConstraintAccess::add_modifier`]).
    pub fn add_modifier(&mut self, m: ConstraintModifier) {
        self.constraint().add_modifier(m);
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
        if n.wrapping_add(k).wrapping_add(i32::from(self.reserved_contact_points)) > i32::from(self.atom.max_num_contact_points) - 2 {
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
/// (v(cdA) − v(cdB))·n, the status a listener sets to reject the point, the process delay a
/// listener may set (it becomes the manager's countdown), and the manager's constraint (the event's `+0x24`
/// manager, whose vtable `+0x40` answers the instance, and `+0x2C`'s owner): what a listener's modifier install
/// (`0x8E0EC0` / `0x8E0F20`) reaches.
pub struct ContactPointAddedEvent<'a> {
    pub body_a: usize,
    pub body_b: usize,
    /// The linear velocity (`+0x1A0`) and the motion type (`+0xD8`) of `body_a` and `body_b`, in that
    /// order, as the listeners find them: what the car's added slot `0x448FE0` reads of its own body and
    /// of the other.
    pub linear_velocities: [[f32; 4]; 2],
    pub motion_types: [u8; 2],
    /// The translation (`+0x110`) of `body_a` and `body_b`: what the car's pit test `0x4491F0` reads of the other.
    pub translations: [[f32; 4]; 2],
    pub id: u16,
    pub point: ContactPoint,
    pub properties: &'a mut ContactPointProperties,
    pub projected_velocity: f32,
    pub reject: bool,
    pub delay: u16,
    pub constraint: ConstraintAccess<'a>,
}

/// The confirmed event of the deferred new-point pass (`E` at its `S+0x8C`): the seed reads the
/// projected velocity back from it after the listeners (`0x8DD1D4`).
pub struct ContactPointConfirmedEvent<'a> {
    pub body_a: usize,
    pub body_b: usize,
    /// The point's id as `0x8D3AF0(event)` answers it: the last id-table entry naming the point's index.
    pub id: u16,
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

/// The exe's own bytes for the functions this file's items are named by (`tests/fn_vectors/<va>.yaml`, run by
/// `mercs2_probe fn-vectors`): each test feeds the same inputs to the port's item and compares every captured output.
#[cfg(test)]
mod fn_vectors {
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The little-endian word at `off` of a captured buffer.
    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// `0x8D4260` (`getContactPoint`, `contact_point`): for a live id the exe returns `points + index * 32 + 0x30`,
    /// where `index` is the id table byte at the id. The vectors give the table, the points base (`this + 0x3C`) and
    /// the exe's return; the port's [`ContactManager::contact_point`] must return the point at that same index.
    /// The rows whose index is 0xFF (a free id) are not checked against the port: the exe returns the address past the
    /// points array (index 255), which a Rust reference cannot be, and the port panics there (`point_index`). This test
    /// covers the live ids only; the free-id rows are counted and their exe index asserted to be 255.
    #[test]
    fn fn_008d4260_live_id() {
        let v = load(include_str!("../../tests/fn_vectors/008d4260.vec"), "0x008d4260");
        assert_eq!(std::mem::size_of::<ContactPoint>(), 32, "the exe's points stride is 32");
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every row returned");
        let (mut live, mut free) = (0, 0);
        for c in ok {
            let (this_in, this_out) = (&c.inputs[0], &c.outputs[1]);
            let table = c.inputs[2].clone();
            let id = c.input_u32(1) as u16;
            let index = table[usize::from(id)];
            let points_base = word(this_in, 0x3C);
            let exe_ret = c.output_u32(0);
            assert_eq!(this_out, this_in, "case {} the exe writes nothing of the manager", c.index);
            assert_eq!(exe_ret.wrapping_sub(points_base).wrapping_sub(0x30) % 32, 0, "case {} the return is on the point grid", c.index);
            let exe_index = exe_ret.wrapping_sub(points_base).wrapping_sub(0x30) / 32;
            if index == 0xFF {
                free += 1;
                assert_eq!(exe_index, 255, "case {} a free id returns index 255", c.index);
                continue;
            }
            live += 1;
            let mut m = ContactManager::new(0, 0, 0);
            m.id_table = table;
            m.atom.points = vec![ContactPoint { position: [0.0; 4], separating_normal: [0.0; 4] }; 256];
            let base = m.atom.points.as_ptr() as usize;
            let r = m.contact_point(id);
            let port_index = (std::ptr::from_ref(r) as usize - base) / std::mem::size_of::<ContactPoint>();
            assert_eq!(port_index as u32, exe_index, "case {} id {id} index {index}", c.index);
        }
        assert!(live > 0 && free > 0, "the cases hit live and free ids ({live} live, {free} free)");
        println!("fn_008d4260_live_id: {live} live ids checked, {free} free-id rows (port panics there)");
    }

    /// `0x8D4280` (`getContactPointProperties`, `contact_point_properties`): a live id answers
    /// `atom + 0x30 + reserved * 32 + index * stride`, the properties slot of the id's index (`reserved` the atom's word
    /// `+6`, `stride` its byte `+0xA`); a free id (table byte 0xFF) answers NULL. The port returns `properties[index]`:
    /// the test checks the exe's slot is that index's and the port picks the same index. The free-id rows have no
    /// port answer (a Rust reference is never null), so the test asserts the exe's NULL for them and nothing else.
    #[test]
    fn fn_008d4280_live_id() {
        let v = load(include_str!("../../tests/fn_vectors/008d4280.vec"), "0x008d4280");
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every row returned");
        let (mut live, mut free) = (0, 0);
        for c in ok {
            let (this_in, this_out) = (&c.inputs[0], &c.outputs[1]);
            let table = c.inputs[2].clone();
            let atom_in = &c.inputs[3];
            let id = c.input_u32(1) as u16;
            let index = table[usize::from(id)];
            let exe_ret = c.output_u32(0);
            assert_eq!(this_out, this_in, "case {} the exe writes nothing of the manager", c.index);
            if index == 0xFF {
                free += 1;
                assert_eq!(exe_ret, 0, "case {} a free id answers NULL", c.index);
                continue;
            }
            live += 1;
            let reserved = u32::from(u16::from_le_bytes([atom_in[6], atom_in[7]]));
            let stride = u32::from(atom_in[0xA]);
            let atom = word(this_in, 0x3C);
            assert_eq!(exe_ret, atom + 0x30 + reserved * 32 + u32::from(index) * stride, "case {} the properties slot of index {index}", c.index);
            let mut m = ContactManager::new(0, 0, 0);
            m.id_table = table;
            m.atom.properties = vec![ContactPointProperties::zeroed(); 256];
            let base = m.atom.properties.as_ptr() as usize;
            let r = m.contact_point_properties(id);
            let port_index = (std::ptr::from_ref(r) as usize - base) / std::mem::size_of::<ContactPointProperties>();
            assert_eq!(port_index as u32, u32::from(index), "case {} id {id}", c.index);
        }
        assert!(live > 0 && free > 0, "the cases hit live and free ids ({live} live, {free} free)");
    }

    /// `0x8E0EC0` (`find_modifier`, the walk of an instance's modifier chain; `ContactManager::find_modifier` is the
    /// port's). The walk: the head `[inst+0x10]` is compared with the type whatever its type; each child `+0x14` below
    /// type 0x17 ends the walk with null (the contact atom, 0x16, is the chain's end and the port does not hold it);
    /// a child of the type answers the child. The vectors' chain is a1 -> a2 -> a3 -> a4, a4 the terminator.
    /// The test rebuilds the port's chain from the exe's atoms up to the terminator, and asserts the answer's index
    /// in it is the exe's. Two limits, both asserted rather than skipped: the port holds only types 0x17 and 0x18 (a
    /// row with any other type before the terminator panics), and its type is a u16, so a query above 0xFFFF (which the
    /// exe compares as a dword and never matches) is asserted null without a port call. The rows reach the four answers:
    /// head null, head matches, a child matches, no match.
    #[test]
    fn fn_008e0ec0_find_modifier() {
        let v = load(include_str!("../../tests/fn_vectors/008e0ec0.vec"), "0x008e0ec0");
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every row returned");
        let (mut head_null, mut head_match, mut child_match, mut none, mut wide) = (0, 0, 0, 0, 0);
        for c in ok {
            let inst = &c.inputs[0];
            let q = c.input_u32(1);
            let atoms = [&c.inputs[2], &c.inputs[3], &c.inputs[4], &c.inputs[5]];
            let addr = [word(inst, 0x10), word(atoms[0], 0x14), word(atoms[1], 0x14), word(atoms[2], 0x14)];
            let exe_found = c.output_u32(0);
            let exe_index = if exe_found == 0 { None } else { Some(addr.iter().position(|&a| a == exe_found).expect("the answer is a chain atom")) };
            match (addr[0] == 0, exe_index) {
                (true, _) => head_null += 1,
                (false, Some(0)) => head_match += 1,
                (false, Some(_)) => child_match += 1,
                (false, None) => none += 1,
            }
            if q > 0xFFFF {
                wide += 1;
                assert_eq!(exe_found, 0, "case {} a query above 0xFFFF matches no word", c.index);
                continue;
            }
            let mut chain = Vec::new();
            if addr[0] != 0 {
                for (k, atom) in atoms.iter().take(3).enumerate() {
                    let t = u16::from_le_bytes([atom[0], atom[1]]);
                    if k > 0 && t < 0x17 {
                        break;
                    }
                    chain.push(match t {
                        ConstraintModifier::SOFT_CONTACT => ConstraintModifier::SoftContact { factor_a: 0.0, factor_b: 0.0 },
                        ConstraintModifier::MASS_CHANGER => ConstraintModifier::MassChanger { factor_a: 0.0, factor_b: 0.0 },
                        other => panic!("case {}: atom {k} type {other:#x} is outside the port's chain", c.index),
                    });
                }
            }
            let mut m = ContactManager::new(0, 0, 0);
            m.modifiers = chain;
            let base = m.modifiers.as_ptr() as usize;
            let got = m.find_modifier(q as u16).map(|r| (std::ptr::from_ref(r) as usize - base) / std::mem::size_of::<ConstraintModifier>());
            assert_eq!(got, exe_index, "case {} query {q:#x}", c.index);
        }
        assert!(head_null > 0 && head_match > 0 && child_match > 0 && none > 0 && wide > 0, "the rows reach every answer: {head_null} {head_match} {child_match} {none} {wide}");
    }

    /// `0x8DD460` (`newId`), the rows below the table's capacity: the highest free slot (table byte 0xFF) takes the
    /// index and its position is the id; with no free slot the index is appended and the id is the old count. The exe
    /// answers the id in eax, writes the table byte, and adds one to the count only on the append. The port's table is a
    /// Vec of the count's bytes, so its length after the call is the exe's count. The grow path (the exe's call
    /// `0x88CF20` at count == capacity, an import in the harness) has no row and is open.
    #[test]
    fn fn_008dd460_new_id_below_capacity() {
        let v = load(include_str!("../../tests/fn_vectors/008dd460.vec"), "0x008dd460");
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every row returned");
        let (mut reused, mut appended) = (0, 0);
        for c in ok {
            let n = word(&c.inputs[0], 4) as usize;
            let cap = word(&c.inputs[0], 8) & 0x3FFF_FFFF;
            assert!((n as u32) < cap, "case {} count below capacity", c.index);
            let index = c.input_u32(1) as u8;
            let table_in = c.inputs[2].clone();
            let mut m = ContactManager::new(0, 0, 0);
            m.id_table = table_in[..n].to_vec();
            let had_free = m.id_table.contains(&0xFF);
            let id = m.new_id(index);
            let count_after = word(&c.outputs[1], 4) as usize;
            assert_eq!(u32::from(id), c.output_u32(0), "case {} the id", c.index);
            assert_eq!(m.id_table.len(), count_after, "case {} the count after", c.index);
            assert_eq!(m.id_table[..], c.outputs[2][..count_after], "case {} the table after", c.index);
            assert_eq!(c.outputs[2][count_after..], table_in[count_after..], "case {} bytes past the count", c.index);
            if had_free { reused += 1 } else { appended += 1 }
        }
        assert!(reused > 0 && appended > 0, "the rows reach the free slot and the append ({reused} reused, {appended} appended)");
    }

    /// `0x8D3A70` (`reserveContactPoints`): refused (eax 1, nothing written) when `n + k + reserved > maxNum − 2` in 32-bit
    /// signed arithmetic, where n is the atom's word `+4`; otherwise the manager's reserved word becomes the low byte of
    /// `reserved + k` (stored as a word). The port keeps n as the points' length and maxNum as the atom's field. The
    /// rows include k at both i32 extremes, where the exe's sum wraps; the port wraps the same way (`wrapping_add`).
    #[test]
    fn fn_008d3a70_reserve() {
        let v = load(include_str!("../../tests/fn_vectors/008d3a70.vec"), "0x008d3a70");
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every row returned");
        let (mut refused, mut accepted) = (0, 0);
        for c in ok {
            let (this_in, atom_in) = (&c.inputs[0], &c.inputs[2]);
            let k = c.input_u32(1) as i32;
            let n = usize::from(u16::from_le_bytes([atom_in[4], atom_in[5]]));
            let reserved = u16::from_le_bytes([this_in[0x10], this_in[0x11]]);
            let max = u16::from_le_bytes([atom_in[0xC], atom_in[0xD]]);
            let mut m = ContactManager::new(0, 0, 0);
            m.reserved_contact_points = reserved;
            m.atom.points = vec![ContactPoint { position: [0.0; 4], separating_normal: [0.0; 4] }; n];
            m.atom.max_num_contact_points = max;
            let got = m.reserve_contact_points(k);
            assert_eq!(u32::from(got), c.output_u32(0), "case {} k {k} n {n} reserved {reserved} max {max}", c.index);
            assert_eq!(m.reserved_contact_points, u16::from_le_bytes([c.outputs[1][0x10], c.outputs[1][0x11]]), "case {} reserved", c.index);
            assert_eq!(c.outputs[2], c.inputs[2], "case {} the atom is not written", c.index);
            if got { refused += 1 } else { accepted += 1 }
        }
        assert!(refused > 0 && accepted > 0, "the rows reach both answers ({refused} refused, {accepted} accepted)");
    }

    /// `0x8FB190` (the callback flags of one chain atom, `ConstraintModifier::callback_flags`), the part the port holds:
    /// the flags of the atoms the port has, 0x17 (soft contact, 2) and 0x18 (mass changer, 0), are compared bit for bit
    /// with the port's `callback_flags`. The exe's other answers are checked as the exe's own facts with no port call,
    /// because the port has no atom of those types: 0x19 answers 2 like 0x17, 0x1A answers 0 like 0x18, the others 0
    /// (0x1B walks the chain and has no row). The exe also adds 0x50 to the info record's `+4` for 0x18 and 0x1A and
    /// writes nothing else; the port keeps no solver-size accounting, so that write has no port item and the function
    /// is open (`fn_008fb190_flags_0x17_0x18` covers the flags only).
    #[test]
    fn fn_008fb190_flags_0x17_0x18() {
        let v = load(include_str!("../../tests/fn_vectors/008fb190.vec"), "0x008fb190");
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every row returned");
        let (mut soft, mut mass, mut other) = (0, 0, 0);
        for c in ok {
            let (atom_in, info_in, info_out) = (&c.inputs[0], &c.inputs[1], &c.outputs[2]);
            let t = u16::from_le_bytes([atom_in[0], atom_in[1]]);
            let size_in = word(info_in, 4);
            let size_out = word(info_out, 4);
            let exe_flags = c.output_u32(0);
            match t {
                0x17 => {
                    soft += 1;
                    let port = ConstraintModifier::SoftContact { factor_a: 0.0, factor_b: 0.0 };
                    assert_eq!(u32::from(port.callback_flags()), exe_flags, "case {} soft contact flags", c.index);
                    assert_eq!(size_out, size_in, "case {} the 0x17 row writes no size", c.index);
                }
                0x18 => {
                    mass += 1;
                    let port = ConstraintModifier::MassChanger { factor_a: 0.0, factor_b: 0.0 };
                    assert_eq!(u32::from(port.callback_flags()), exe_flags, "case {} mass changer flags", c.index);
                    assert_eq!(size_out, size_in.wrapping_add(0x50), "case {} the 0x18 row adds 0x50", c.index);
                }
                _ => {
                    other += 1;
                    let want = if t == 0x19 { 2 } else { 0 };
                    assert_eq!(exe_flags, want, "case {} type {t:#x} (no port atom)", c.index);
                    let grows = t == 0x1A;
                    assert_eq!(size_out, size_in.wrapping_add(if grows { 0x50 } else { 0 }), "case {} type {t:#x} size write", c.index);
                }
            }
        }
        assert!(soft > 0 && mass > 0 && other > 0, "the rows hit 0x17, 0x18 and the rest ({soft} {mass} {other})");
    }
}

/// Review repair of p2_physics_3: the header the data constructor's create `0x8F5040` writes, against [`ContactAtom::new`].
#[cfg(test)]
mod fn_vectors_p2_physics_3 {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn u16_at(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([b[off], b[off + 1]])
    }

    fn u32_at(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// `0x008F5040`, cdecl: `create(capacity, udA, udB, maxPoints)`, run with the TLS arena allocator `0x88CB70` replaced by
    /// the harness's bump allocator (its `this`, the `TlsGetValue` result, is not read by the create). The block's header
    /// words `+4` (points), `+0x10` (flags), `+0x12` (axis index) and the seven data dwords `+0x14..+0x2C` do not depend on
    /// the arguments and are compared with [`ContactAtom::new`] on every row. The words that do depend on them (`+6`
    /// reserved = capacity, `+0xA` the stride, `+0xC` maxNumContactPoints) are compared on the row the port models: capacity 1,
    /// no user datas, max 0x1400 / stride (the call `0x8DD3C0` makes for a pair without user datas). The port keeps no type
    /// word (`+0`), block size (`+2`) or user-data count bytes (`+8`, `+9`): those are asserted on the exe's side only
    /// (type 0x16, size = ((stride + 0x20) * capacity + 0x3F) & ~0xF), so the row count of the compared words is partial.
    #[test]
    fn fn_008f5040_create_header_words_the_port_models() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/008f5040.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x008f5040"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert_eq!(v.cases.len(), 76);
        let port = ContactAtom::new();
        let mut modeled = 0usize;
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let (capacity, ud_a, ud_b, max_points) = (c.input_u32(0), c.input_u32(1), c.input_u32(2), c.input_u32(3));
            assert_eq!(c.output_u32(0), 0x0C00_0000, "case {}: the block is the allocator's first", c.index);
            let b = &c.outputs[1];
            // The exe's own words that follow from the arguments.
            let stride = (ud_a.wrapping_add(ud_b)).wrapping_mul(4).wrapping_add(0x14);
            assert_eq!(u16_at(b, 0), 0x16, "case {}: type", c.index);
            assert_eq!(u32::from(u16_at(b, 2)), (stride.wrapping_add(0x20).wrapping_mul(capacity).wrapping_add(0x3F) & !0xF) & 0xFFFF, "case {}: size", c.index);
            assert_eq!(u32::from(b[0xA]), stride & 0xFF, "case {}: stride byte", c.index);
            // The words the port holds, independent of the arguments.
            assert_eq!(usize::from(u16_at(b, 4)), port.num_contact_points(), "case {}: +4", c.index);
            assert_eq!(u16_at(b, 0x10), port.info_flags, "case {}: +0x10", c.index);
            assert_eq!(u16_at(b, 0x12), port.info_index, "case {}: +0x12", c.index);
            for k in 0..7 {
                assert_eq!(u32_at(b, 0x14 + 4 * k), port.info_data[k].to_bits(), "case {}: data {k}", c.index);
            }
            if capacity == 1 && ud_a == 0 && ud_b == 0 && max_points == u32::from(MAX_CONTACT_POINT_BYTES / PROPERTIES_STRIDE) {
                modeled += 1;
                assert_eq!(u16_at(b, 6), port.num_reserved_contact_points, "case {}: +6", c.index);
                assert_eq!(u16_at(b, 0xC), port.max_num_contact_points, "case {}: +0xC", c.index);
                assert_eq!(u16::from(b[0xA]), PROPERTIES_STRIDE, "case {}: stride", c.index);
            }
        }
        assert!(modeled >= 1, "the row the port models is in the vectors");
    }
}
