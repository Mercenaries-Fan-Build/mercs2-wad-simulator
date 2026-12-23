//! The world's rigid bodies and contact managers by handle, the world's contact listeners (`hkpWorld`
//! `+0x174`), and the contact manager's three calls that need the bodies: addContactPoint `0x8D3DA0`,
//! removeContactPoint `0x8D4180` and processContact `0x8D42F0` (`contact_solve.md` §2).
//!
//! A manager tells its constraint owner when its first point arrives (the owner's slot `+0x0C`), when
//! its last point leaves (`+0x10`) and when it wants the island step's deferred new-point pass
//! (`+0x14`). The owner is the island (vtable `0xB59BB8`: `0x8EB4C0`, `0x8EB4E0`, `0x8EB500`, each at
//! once) or the narrowphase job's counting owner (vtable `0xB5A058`: `0x8FD9F0`, `0x8FDA00`,
//! `0x8FDA10`, whose net count becomes one command per agent entry). Both need the islands, which the
//! world holds, so the calls are recorded here in order ([`Entities::owner_calls`]) and the world
//! plays them as the owner in charge ([`super::havok_world::HavokWorld`]).

use super::contact::{ConstraintAccess, ContactManager, ContactPoint, ContactPointAddedEvent, ContactPointRemovedEvent, ContactProcessEvent, ProcessEntry};
use super::entity::{ConstraintRef, ContactListener, RigidBody, RESPONSE_SIMPLE_CONTACT};
use super::chain::{BallSocketChain, ChainInstance};
use super::joint::{Joint, JointData, PositionMotor, IDENTITY};
use super::slab::Slab;
use super::x87::{ld, st};

/// `qword 0xB58938`: 1/128, the restitution byte's scale in addContactPoint (`0x8D3FBB`).
const RESTITUTION_SCALE: f64 = 0.007_812_5;
/// `qword 0xB58958` = `0xBFC99999A0000000`, f32(−0.2) widened (`0x8D4015`).
pub(crate) const SEED_FACTOR: f64 = -0.200_000_002_980_232_24;
/// `qword 0xB58960` = `0x3DDB7CDFE0000000`, f32(1e-10) widened (`0x8D4003`).
pub(crate) const SEED_EPS: f64 = 1.000_000_013_351_432e-10;

/// One call a contact manager made on its constraint owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerCall {
    /// Slot `+0x0C` with the manager's constraint instance: its first point arrived (`0x8D3DA0`).
    Add(usize),
    /// Slot `+0x10`: its last point left (`0x8D4180`).
    Remove(usize),
    /// Slot `+0x14` with the instance and the callback request flags (`0x8D4049`–`0x8D4052`: 1, the
    /// deferred new-point pass).
    RequestCallback(usize, u8),
}

/// What the world's constraint lists read of an instance and its internal record, whatever its kind.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ConstraintLink {
    /// The instance's `+0x14`, `+0x18`, `+0x1C` and its owner `+0x08`.
    pub body_a: usize,
    pub body_b: usize,
    pub priority: u8,
    pub island: Option<usize>,
    /// The record's `+0x1A`, `+0x22`.
    pub master_is_b: bool,
    pub slave_index: u16,
}

/// The bodies, the contact managers, the joints with their motors, and the world's contact listeners.
#[derive(Default)]
pub struct Entities {
    pub bodies: Slab<RigidBody>,
    pub managers: Slab<ContactManager>,
    /// The joints, in a world or out of one ([`Self::create_joint`]).
    pub joints: Slab<Joint>,
    /// The ball-and-socket chains, in a world or out of one ([`Self::create_chain`]).
    pub chains: Slab<ChainInstance>,
    /// The joints' motors, each living as long as a joint or its maker refers to it ([`Self::create_motor`]).
    pub motors: Slab<PositionMotor>,
    /// `hkpWorld` `+0x174`: fired before the bodies' listeners on every contact event.
    pub world_contact_listeners: Vec<Box<dyn ContactListener>>,
    /// The constraint owner calls of the manager calls made since the world last played them.
    pub(crate) owner_calls: Vec<OwnerCall>,
    /// Whether the owner in charge is the narrowphase job's counting owner (vtable `0xB5A058`), which defers the
    /// constraint's add to the commands after its walk, rather than the island (vtable `0xB59BB8`), which adds it
    /// at once (`0x8EB4C0`), before addContactPoint's listeners run.
    pub(crate) counting_owner: bool,
}

impl Entities {
    /// Adds a body; answers its handle.
    pub fn add_body(&mut self, body: RigidBody) -> usize {
        self.bodies.insert(body)
    }

    /// The contact manager the collision dispatcher creates for a pair (factory `0x8D4740`: A the
    /// entity of cdA, B of cdB; ctor `0x8D4640`) with the instance priority the dispatcher's quality
    /// tables give ([`ContactManager::priority`]). The port covers only bodies whose response type is
    /// RESPONSE_SIMPLE_CONTACT, the one this manager answers.
    pub fn create_contact_manager(&mut self, body_a: usize, body_b: usize, priority: u8) -> usize {
        for body in [body_a, body_b] {
            let t = self.bodies[body].material.response_type;
            if t != RESPONSE_SIMPLE_CONTACT {
                panic!("body {body} has response type {t}; the port covers only RESPONSE_SIMPLE_CONTACT ({RESPONSE_SIMPLE_CONTACT}), whose manager is hkpSimpleConstraintContactMgr");
            }
        }
        self.managers.insert(ContactManager::new(body_a, body_b, priority))
    }

    /// A motor, held by its maker's one reference.
    pub fn create_motor(&mut self, motor: PositionMotor) -> usize {
        self.motors.insert(PositionMotor { references: 1, ..motor })
    }

    /// removeReference on a motor; at 0 it is freed.
    pub fn release_motor(&mut self, motor: usize) {
        let m = &mut self.motors[motor];
        m.references -= 1;
        if m.references == 0 {
            self.motors.remove(motor);
        }
    }

    /// The instance constructor `0x8E4910(A, B, data, priority)`: a joint outside the world, which takes a reference
    /// on each body, and one on each motor its data names (as the data's slots hold them, `0x8DFB20`, `0x8E22A0`).
    pub fn create_joint(&mut self, body_a: usize, body_b: usize, data: JointData, priority: u8) -> usize {
        for b in [body_a, body_b] {
            self.bodies[b].references += 1;
        }
        for m in data.motors() {
            self.motors[m].references += 1;
        }
        self.joints.insert(Joint::new(body_a, body_b, data, priority))
    }

    /// removeReference on a joint; at 0 its destructor `0x8E49F0` drops its references on the bodies and the motors
    /// and it is freed. The bodies are answered for their owner to release.
    pub(crate) fn release_joint(&mut self, joint: usize) -> Option<[usize; 2]> {
        let j = &mut self.joints[joint];
        j.references -= 1;
        if j.references != 0 {
            return None;
        }
        let j = self.joints.remove(joint);
        for m in j.data.motors() {
            self.release_motor(m);
        }
        Some([j.body_a, j.body_b])
    }

    /// A chain instance over `entities`, outside the world, as the cable's rebuild `0x443FF0` makes one; it takes a
    /// reference on each entity (the instance holds them, as the captured cable's `+0x2C` list does).
    pub fn create_chain(&mut self, entities: Vec<usize>, data: BallSocketChain, priority: u8) -> usize {
        for &b in &entities {
            self.bodies[b].references += 1;
        }
        self.chains.insert(ChainInstance::new(entities, data, priority))
    }

    /// removeReference on a chain; at 0 it is freed and its entities and its action answered for their owner to
    /// release.
    pub(crate) fn release_chain(&mut self, chain: usize) -> Option<(Vec<usize>, Option<usize>)> {
        let c = &mut self.chains[chain];
        c.references -= 1;
        if c.references != 0 {
            return None;
        }
        let c = self.chains.remove(chain);
        Some((c.entities, c.action))
    }

    /// setMotor (`0x8DFB20` of the hinge, whose one slot is 0; `0x8E22A0(slot, motor)` of the ragdoll; `0x8E0430` of
    /// the slider, one slot too): the new motor's reference taken, the old one's dropped.
    pub fn set_joint_motor(&mut self, joint: usize, slot: usize, motor: Option<usize>) {
        // The limits data has no motor slot (its vtable has no setMotor): nothing to set.
        if let JointData::RagdollLimits(_) = self.joints[joint].data {
            return;
        }
        if let Some(m) = motor {
            self.motors[m].references += 1;
        }
        let place = match &mut self.joints[joint].data {
            JointData::Prismatic(p) => &mut p.motor,
            JointData::LimitedHinge(h) => &mut h.motor,
            JointData::Ragdoll(r) => &mut r.motors[slot],
            JointData::RagdollLimits(_) => return,
        };
        if let Some(old) = std::mem::replace(place, motor) {
            self.release_motor(old);
        }
    }

    /// `0x88A630(ragdoll)`: a ragdoll's joints powered. Each joint's motors come on and its friction goes off
    /// ([`Joint::set_motors_active`]); a limited hinge's target angle becomes 0 (`0x88A6A9`), a ragdoll joint's target
    /// the orientation in which its two frames meet (`0x8E21F0` with the identity at `0xBF65A0`).
    ///
    /// The exe walks the skeleton's bones and takes joint k − 1 for a bone of body k > 0 (the ragdoll's `+0x20`,
    /// `+0x14`): with a body a bone and a joint a body but the root, as the captures' template is, every joint once.
    pub fn power_ragdoll(&mut self, joints: &[usize]) {
        for &j in joints {
            let joint = &mut self.joints[j];
            joint.set_motors_active(true);
            match &mut joint.data {
                JointData::LimitedHinge(h) => h.target_angle = 0.0,
                JointData::Ragdoll(r) => r.set_target_orientation(&IDENTITY),
                // Neither the limits nor a slider is a ragdoll's joint.
                JointData::RagdollLimits(_) | JointData::Prismatic(_) => {}
            }
        }
    }

    /// `0x88A6C0(ragdoll)`: a ragdoll's joints limp: motors off, friction on; the targets stay.
    pub fn limp_ragdoll(&mut self, joints: &[usize]) {
        for &j in joints {
            self.joints[j].set_motors_active(false);
        }
    }

    pub(crate) fn link(&self, c: ConstraintRef) -> ConstraintLink {
        match c {
            ConstraintRef::Contact(c) => {
                let m = &self.managers[c];
                ConstraintLink { body_a: m.body_a, body_b: m.body_b, priority: m.priority, island: m.island, master_is_b: m.master_is_b, slave_index: m.slave_index }
            }
            ConstraintRef::Joint(c) => {
                let j = &self.joints[c];
                ConstraintLink { body_a: j.body_a, body_b: j.body_b, priority: j.priority, island: j.island, master_is_b: j.master_is_b, slave_index: j.slave_index }
            }
            ConstraintRef::Chain(c) => {
                let j = &self.chains[c];
                ConstraintLink { body_a: j.entities[0], body_b: j.entities[1], priority: j.priority, island: j.island, master_is_b: j.master_is_b, slave_index: j.slave_index }
            }
        }
    }

    /// The owner, the record's master byte and slave index of a constraint.
    pub(crate) fn link_mut(&mut self, c: ConstraintRef) -> (&mut Option<usize>, &mut bool, &mut u16) {
        match c {
            ConstraintRef::Contact(c) => {
                let m = &mut self.managers[c];
                (&mut m.island, &mut m.master_is_b, &mut m.slave_index)
            }
            ConstraintRef::Joint(c) => {
                let j = &mut self.joints[c];
                (&mut j.island, &mut j.master_is_b, &mut j.slave_index)
            }
            ConstraintRef::Chain(c) => {
                let j = &mut self.chains[c];
                (&mut j.island, &mut j.master_is_b, &mut j.slave_index)
            }
        }
    }

    /// addContactPoint `0x8D3DA0` (manager slot 3): `cd_a` is the body whose collidable the
    /// narrowphase passed first (X), the other of the pair is Y; the normal of `point` separates
    /// when (v(X) − v(Y))·n > 0. Answers the point's id, or `None` (0xFFFF) when the atom is full or a
    /// listener rejects the point.
    ///
    /// The point is copied in; its properties come from setupProperties `0x8D47F0`; projVel =
    /// f32((n.y·d.y + n.x·d.x) + n.z·d.z) with d = f32(v(X) − v(Y)) at the point (`FUN_00412710`);
    /// impulse = 0; the added callbacks fire (world, X, Y). Then, with restitution 0 and no listener on
    /// either body, the impulse is seeded at once: f32((k·−0.2)·projVel), k = f32(1/(f32(invMassY +
    /// invMassX) + 1e-10)), solverData +0.0, dataA = distance (and the new bit is never cleared);
    /// otherwise the owner is asked for the deferred new-point pass (`0x8D403F`).
    pub fn add_contact_point(&mut self, manager: usize, cd_a: usize, point: ContactPoint) -> Option<u16> {
        let m = &self.managers[manager];
        let (a, b) = (m.body_a, m.body_b);
        let (x, y) = if cd_a == a {
            (a, b)
        } else if cd_a == b {
            (b, a)
        } else {
            panic!("addContactPoint: body {cd_a} is neither body of manager {manager} ({a}, {b})");
        };
        if m.is_full() {
            return None;
        }
        if m.atom.points.is_empty() {
            self.owner_calls.push(OwnerCall::Add(manager));
        }
        let in_island = self.listener_in_island(manager);
        let Entities { bodies, managers, world_contact_listeners, .. } = &mut *self;
        let m = &mut managers[manager];
        let id = m.allocate_contact_point(point);
        let index = m.point_index(id);
        super::contact::setup_properties(&mut m.atom.properties[index], &bodies[m.body_a], &bodies[m.body_b]);
        let vx = bodies[x].motion.point_velocity(point.position);
        let vy = bodies[y].motion.point_velocity(point.position);
        let d = [0, 1, 2].map(|k| ld(st(ld(vx[k]) - ld(vy[k]))));
        let n = point.separating_normal.map(ld);
        let projected = st((n[1] * d[1] + n[0] * d[0]) + n[2] * d[2]);
        let linear_velocities = [bodies[x].motion.linear_velocity, bodies[y].motion.linear_velocity];
        let motion_types = [bodies[x].motion.motion_type, bodies[y].motion.motion_type];
        let translations = [bodies[x].motion.translation, bodies[y].motion.translation];
        let ContactManager { atom, modifiers, callback_request_flags, body_a, body_b, .. } = m;
        let props = &mut atom.properties[index];
        props.impulse = 0.0;
        props.user_data = 0;
        let constraint = ConstraintAccess { modifiers, callback_request_flags, in_island, body_a: *body_a, body_b: *body_b };
        let mut event = ContactPointAddedEvent { body_a: x, body_b: y, linear_velocities, motion_types, translations, id, point, properties: props, projected_velocity: projected, reject: false, delay: 0, constraint };
        for l in world_contact_listeners.iter_mut().rev() {
            l.contact_point_added(&mut event);
        }
        for body in [x, y] {
            for l in bodies[body].contact_listeners.iter_mut().rev() {
                l.contact_point_added(&mut event);
            }
        }
        // The seed below multiplies by the local projVel (`fmul dword [esp+0x1c]` at `0x8D401F`), not
        // the event's copy, so a listener does not change it.
        let (reject, delay) = (event.reject, event.delay);
        if reject {
            self.remove_contact_point(manager, id);
            return None;
        }
        let Entities { bodies, managers, owner_calls, .. } = &mut *self;
        let m = &mut managers[manager];
        m.skip_process_callbacks = delay;
        let props = &mut m.atom.properties[index];
        let e = st(f64::from(props.restitution) * RESTITUTION_SCALE);
        if e == 0.0 && bodies[x].contact_listener_count() == 0 && bodies[y].contact_listener_count() == 0 {
            let s = st(ld(bodies[y].motion.inertia_and_mass_inv[3]) + ld(bodies[x].motion.inertia_and_mass_inv[3]));
            let k = st(1.0 / (ld(s) + SEED_EPS));
            props.impulse = st((ld(k) * SEED_FACTOR) * ld(projected));
            props.solver_data = 0.0;
            props.data_a = point.distance();
        } else {
            owner_calls.push(OwnerCall::RequestCallback(manager, 1));
        }
        Some(id)
    }

    /// Whether the manager's constraint has its internal record when addContactPoint's listeners run in the exe.
    /// The island as owner adds a first point's constraint before them (`0x8D3DCD` → `0x8EB4C0` → `0x8E1030`)
    /// and takes a last point's out at once, where the port records the calls and the world plays them after
    /// ([`super::havok_world::HavokWorld`]): so the manager's state with the recorded calls for it applied in
    /// order. The counting owner defers both to its commands, so the manager's state as it is.
    fn listener_in_island(&self, manager: usize) -> bool {
        let mut in_island = self.managers[manager].in_island();
        if !self.counting_owner {
            for call in &self.owner_calls {
                match *call {
                    OwnerCall::Add(c) if c == manager => in_island = true,
                    OwnerCall::Remove(c) if c == manager => in_island = false,
                    _ => {}
                }
            }
        }
        in_island
    }

    /// removeContactPoint `0x8D4180` (manager slot 5): the removed callbacks (world, then the
    /// instance's A and B), the atom's removal (`0x8D4070`), and with no point left the owner's remove
    /// (`+0x10`).
    pub fn remove_contact_point(&mut self, manager: usize, id: u16) {
        let Entities { bodies, managers, world_contact_listeners, owner_calls, .. } = &mut *self;
        let m = &managers[manager];
        let (a, b) = (m.body_a, m.body_b);
        let index = m.point_index(id);
        let event = ContactPointRemovedEvent { id, properties: Some(&m.atom.properties[index]), body_a: a, body_b: b };
        for l in world_contact_listeners.iter_mut().rev() {
            l.contact_point_removed(&event);
        }
        for body in [a, b] {
            for l in bodies[body].contact_listeners.iter_mut().rev() {
                l.contact_point_removed(&event);
            }
        }
        if managers[manager].remove_point(id) == 0 {
            owner_calls.push(OwnerCall::Remove(manager));
        }
    }

    /// processContact `0x8D42F0` (manager slot 6), once a pair a step after its agents: when the
    /// countdown is 0 the process callbacks fire and the countdown restarts from the smaller of the
    /// two bodies' processContactCallbackDelay (unsigned, `0x8D4344`), otherwise it counts down; then
    /// every refreshed point is copied over its id's point. Properties are not touched, so impulse,
    /// solverData, dataA, the bytes, the flags and the atom info persist across steps.
    pub fn process_contact(&mut self, manager: usize, cd_a: usize, cd_b: usize, entries: &[ProcessEntry]) {
        let Entities { bodies, managers, world_contact_listeners, .. } = self;
        let m = &mut managers[manager];
        if m.skip_process_callbacks == 0 {
            let delay = bodies[cd_a].process_contact_callback_delay.min(bodies[cd_b].process_contact_callback_delay);
            let ids: Vec<u16> = entries.iter().map(|e| e.id).collect();
            let event = ContactProcessEvent { body_a: cd_a, body_b: cd_b, ids: &ids };
            for l in world_contact_listeners.iter_mut().rev() {
                l.contact_process(&event);
            }
            for body in [cd_a, cd_b] {
                for l in bodies[body].contact_listeners.iter_mut().rev() {
                    l.contact_process(&event);
                }
            }
            m.skip_process_callbacks = delay;
        } else {
            m.skip_process_callbacks -= 1;
        }
        for e in entries {
            let index = m.point_index(e.id);
            m.atom.points[index] = e.point;
        }
    }
}
