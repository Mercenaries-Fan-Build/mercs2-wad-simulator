//! The `hkpRigidBody` (`hkpEntity`) fields the contact solve reads beside the motion at `+0xD0`: the
//! material at `+0x80`, the process-contact callback delay at `+0x96`, the uid at `+0xC0`, the contact
//! listeners at `+0x1F0` with their count at `+0x1F4`, and the deactivator switch `0x8D52D0`.
//!
//! Offsets are the entity's; the readers are named at each field (`contact_solve.md` §1.5, §2, §3;
//! the manager functions at `0x8D3DA0`–`0x8D4930` read in the asm).

use super::contact::{ContactPointAddedEvent, ContactPointConfirmedEvent, ContactPointRemovedEvent, ContactProcessEvent};
use super::motion::{Motion, MOTION_FIXED};
use super::world::SolverInfo;

/// `hkpMaterial` at entity `+0x80`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    /// `+0x80` responseType (byte). 1, RESPONSE_SIMPLE_CONTACT, on every entity of the winch capture;
    /// the contact path's functions do not read it (the manager factory `0x8D4740` does not either),
    /// so it is what selects this manager for a pair upstream of them, in the collision dispatcher.
    pub response_type: u8,
    /// `+0x84` friction: setupProperties `0x8D47FC` multiplies the two bodies'.
    pub friction: f32,
    /// `+0x88` restitution: setupProperties `0x8D4833`.
    pub restitution: f32,
}

/// hkpMaterial::RESPONSE_SIMPLE_CONTACT, the response type every captured entity carries and the one
/// whose manager (`hkpSimpleConstraintContactMgr`) this port covers.
pub const RESPONSE_SIMPLE_CONTACT: u8 = 1;

/// What a contact listener is told. The four entry points are slots 0–3 of the entity contact
/// listener vtable (the boat's is `0xBAA310`) and of the world's (`world+0x174`): added
/// (`FUN_008F4D80` / `FUN_008EA570`), confirmed (`FUN_008F4E30` / `FUN_008EA620`), removed
/// (`FUN_008F4EE0` / `FUN_008EA6D0`) and process (`FUN_008F4F90` / `FUN_008EA780`).
///
/// `Send + Sync` so a body and its island can live in an ECS component.
pub trait ContactListener: Send + Sync {
    /// A point was added (addContactPoint `0x8D3DA0`); setting the event's `reject` removes it again.
    fn contact_point_added(&mut self, event: &mut ContactPointAddedEvent<'_>);
    /// A new point is confirmed by the deferred new-point pass `FUN_008DCF30`, before its seed.
    fn contact_point_confirmed(&mut self, event: &mut ContactPointConfirmedEvent<'_>);
    /// A point is being removed (removeContactPoint `0x8D4180`).
    fn contact_point_removed(&mut self, event: &ContactPointRemovedEvent<'_>);
    /// The manager's per-step process call (processContact `0x8D42F0`) when its countdown is 0.
    fn contact_process(&mut self, event: &ContactProcessEvent<'_>);
}

/// The boat's entity contact listener (vtable `0xBAA310`): added `0x4464D0` counts the point
/// (`+0x18` += 1), removed `0x4464E0` uncounts it, confirmed and process are `0x848E30` (`ret 4`).
/// It changes no contact number; its presence alone sends the boat's seed to the deferred pass.
///
/// The count is shared: the body holds the listener, and the actor that owns it reads the count
/// through a clone ([`Self::count`]).
#[derive(Clone, Debug, Default)]
pub struct ContactPointCounter {
    /// `+0x18`: the points on the body now.
    count: std::sync::Arc<std::sync::atomic::AtomicI32>,
}

impl ContactPointCounter {
    /// `+0x18`.
    pub fn count(&self) -> i32 {
        self.count.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl ContactListener for ContactPointCounter {
    fn contact_point_added(&mut self, _event: &mut ContactPointAddedEvent<'_>) {
        self.count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    fn contact_point_confirmed(&mut self, _event: &mut ContactPointConfirmedEvent<'_>) {}
    fn contact_point_removed(&mut self, _event: &ContactPointRemovedEvent<'_>) {
        self.count.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
    fn contact_process(&mut self, _event: &ContactProcessEvent<'_>) {}
}

/// `hkpEntity::DeactivatorType` as `0x8D52D0` switches on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Deactivator {
    /// 1, DEACTIVATOR_NEVER: counter 0xFF, both inactive counts 0 (`0x8D533D`–`0x8D534D`).
    Never,
    /// 2, DEACTIVATOR_SPATIAL: sampling on (`0x8D52E0`–`0x8D5315`).
    Spatial,
}

/// A rigid body: its motion, material, uid, process-contact delay and contact listeners.
pub struct RigidBody {
    /// `+0xD0` the motion (type 4 box inertia or 2 sphere inertia for a dynamic body, 7 for a fixed
    /// one).
    pub motion: Motion,
    /// `+0x80`.
    pub material: Material,
    /// `+0xC0` uid: deactivation sampling starts its counter at the low four bits (`0x8D5305`).
    pub uid: u32,
    /// `+0x96` processContactCallbackDelay: processContact fires its callbacks this many steps apart
    /// (the smaller of the two bodies', `0x8D4344`). 0 for the boat, 0xFFFF for the terrain.
    pub process_contact_callback_delay: u16,
    /// `+0x1F0` the contact listeners; their number (`+0x1F4`) decides whether a new point's impulse
    /// is seeded at once (none on either body) or by the deferred pass.
    pub contact_listeners: Vec<Box<dyn ContactListener>>,
    /// `+0x98` constraintsMaster: the constraints this body owns in its island, sorted by
    /// `FUN_008E1030`'s key (the island step walks them in this order, `FUN_008FD040` 0x8FD338).
    pub(crate) constraints_master: Vec<ConstraintRef>,
    /// `+0xA0` constraintsSlave: the constraints whose master is the other body, appended by
    /// `FUN_008E1030` (`0x8E1391`–`0x8E13C2`) and swap-removed by `FUN_008E0BF0` (`0x8E0C43`–`0x8E0C77`).
    pub(crate) constraints_slave: Vec<ConstraintRef>,
    /// `+0x1F8` the actions on this body (u16 count `+0x1FC`): appended by addAction `FUN_008DAE30`,
    /// swap-removed by removeAction `FUN_008DAFB0` (`0x8DB010`).
    pub(crate) actions: Vec<usize>,
    /// `+0x08` the world: set by the add-to-island `0x6AF9A0` (`0x247EF74`) and the batch add
    /// (`0x8DA640`..), cleared by the removal (`0x6AFD4E`).
    pub(crate) in_world: bool,
    /// `+0xB8` simulationIsland: the handle of the island the body is in (`0x8EB610`, `0x8EB530`).
    pub(crate) island: Option<usize>,
    /// `+0x94` storageIndex: the body's place in its island's entity array, 0xFFFF outside one
    /// (`0x8EB56F`).
    pub(crate) storage_index: u16,
    /// `+0x06` the reference count: the owner's, the world's while the body is in it
    /// (`FUN_008DC740` in both adds) and one per queued operation that names it (`0x8F8530`).
    pub(crate) references: u16,
    /// `+0x74` the world object's properties (count `+0x78`, capacity `+0x7C`), in array order: written by
    /// addProperty `0x8DC7A0` ([`Self::add_property`]) and setProperty `0x8DC8B0` ([`Self::set_property`]),
    /// taken out by removeProperty `0x8DC800` ([`Self::remove_property`]), read by `0x407BC0` ([`Self::property`]) and `0x40E910` ([`Self::has_property`]). The game's link
    /// (key `0x2001`) is not held here: the engine keeps the links by body.
    pub properties: Vec<EntityProperty>,
}

/// One entry of a world object's property array (16 bytes: the key at `+0`, the value at `+8`; `+4` is not
/// written by addProperty).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntityProperty {
    pub key: u32,
    /// `+8` low dword, `+0xC` high dword.
    pub value: u64,
}

/// A constraint in a body's lists, by the object whose instance it is. The exe keeps instances of every kind in the
/// same lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConstraintRef {
    /// A contact manager's (a handle of [`super::Entities::managers`]).
    Contact(usize),
    /// A joint (a handle of [`super::Entities::joints`]).
    Joint(usize),
    /// A ball-and-socket chain (a handle of [`super::Entities::chains`]); its entity A and B are its first two.
    Chain(usize),
}

/// `+0x94` of a body outside an island (`0x8EB56F`).
pub const NO_STORAGE_INDEX: u16 = 0xFFFF;

impl std::fmt::Debug for RigidBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RigidBody")
            .field("motion", &self.motion)
            .field("material", &self.material)
            .field("uid", &self.uid)
            .field("process_contact_callback_delay", &self.process_contact_callback_delay)
            .field("contact_listeners", &self.contact_listeners.len())
            .field("constraints_master", &self.constraints_master)
            .field("constraints_slave", &self.constraints_slave)
            .field("actions", &self.actions)
            .field("in_world", &self.in_world)
            .field("island", &self.island)
            .field("storage_index", &self.storage_index)
            .field("references", &self.references)
            .field("properties", &self.properties)
            .finish()
    }
}

impl RigidBody {
    /// A body over `motion` with no listeners and no constraints, in no world, held by its maker's one
    /// reference.
    pub fn new(motion: Motion, material: Material, uid: u32, process_contact_callback_delay: u16) -> RigidBody {
        RigidBody {
            motion,
            material,
            uid,
            process_contact_callback_delay,
            contact_listeners: Vec::new(),
            constraints_master: Vec::new(),
            constraints_slave: Vec::new(),
            actions: Vec::new(),
            in_world: false,
            island: None,
            storage_index: NO_STORAGE_INDEX,
            references: 1,
            properties: Vec::new(),
        }
    }

    /// hkpWorldObject::addProperty `0x8DC7A0(key, lo, hi)`: nothing when an entry of `key` is there already
    /// (`0x8DC7B4`); else the entry at the array's end (grown by `0x88CF20` when full).
    pub fn add_property(&mut self, key: u32, value: u64) {
        if self.properties.iter().any(|p| p.key == key) {
            return;
        }
        self.properties.push(EntityProperty { key, value });
    }

    /// hkpWorldObject::setProperty `0x8DC8B0(key, lo, hi)`: the first entry of `key` takes the value; nothing
    /// without one (`0x8DC8D2`).
    pub fn set_property(&mut self, key: u32, value: u64) {
        if let Some(p) = self.properties.iter_mut().find(|p| p.key == key) {
            p.value = value;
        }
    }

    /// hkpWorldObject::removeProperty `0x8DC800(out, key)` (`ret 8`): the first entry of `key` taken out and its
    /// value answered, the entries after it moved down one in their order (`0x8DC870`–`0x8DC896`); without one
    /// the array is left alone and the answer is 0 (`0x8DC826`).
    pub fn remove_property(&mut self, key: u32) -> u64 {
        match self.properties.iter().position(|p| p.key == key) {
            Some(i) => self.properties.remove(i).value,
            None => 0,
        }
    }

    /// `0x407BC0`: the value of the first entry of `key`, 0 without one.
    pub fn property(&self, key: u32) -> u64 {
        self.properties.iter().find(|p| p.key == key).map_or(0, |p| p.value)
    }

    /// `0x407660` (SecuROM slot `[0x245DBC8]` → `0x40E910` in all five captures): whether an entry of `key` is
    /// there.
    pub fn has_property(&self, key: u32) -> bool {
        self.properties.iter().any(|p| p.key == key)
    }

    /// `+0x08`: whether the body is in the world.
    pub fn in_world(&self) -> bool {
        self.in_world
    }

    /// `+0xB8`: the handle of the island the body is in.
    pub fn island(&self) -> Option<usize> {
        self.island
    }

    /// `+0x94`: the body's place in its island's entity array.
    pub fn storage_index(&self) -> u16 {
        self.storage_index
    }

    /// `+0x98`: the constraints the body is the master of, in their sorted order.
    pub fn constraints_master(&self) -> &[ConstraintRef] {
        &self.constraints_master
    }

    /// `+0xA0`: the constraints the body is the slave of.
    pub fn constraints_slave(&self) -> &[ConstraintRef] {
        &self.constraints_slave
    }

    /// Whether the motion is fixed (type 7): such a body is no island member and shares the fixed
    /// accumulator 0 in the solve (its `+0x90` stays 0).
    pub fn is_fixed(&self) -> bool {
        self.motion.motion_type == MOTION_FIXED
    }

    /// The listener count at `+0x1F4`.
    pub fn contact_listener_count(&self) -> usize {
        self.contact_listeners.len()
    }

    /// setDeactivator `0x8D52D0` (thiscall on the entity). `world` is the solver info of the world
    /// the body is in (entity `+0x08`), or `None` outside one.
    ///
    /// - Never: counter `+0x09` = 0xFF, counts `+0x0A`, `+0x0C` = 0.
    /// - Spatial: counter = u8(uid) & 0xF, then `0x6AF2D0(sel0, sel1, frame)` with the world's select
    ///   flags and frame counter (solver info `+0x125`, `+0x126`, `+0x127`), all three 0 without a
    ///   world (`0x8D5323`–`0x8D5330`). `0x6AF2D0` sets bits 14–15 of each count: count 0 takes
    ///   ~sel0 when (frame & 3) < (counter & 3) (unsigned) else sel0; count 1 takes ~sel1 when
    ///   frame < counter (signed) else sel1; each shifted left 14 into the u16, low 14 bits kept.
    pub fn set_deactivator(&mut self, deactivator: Deactivator, world: Option<&SolverInfo>) {
        let m = &mut self.motion;
        match deactivator {
            Deactivator::Never => {
                m.deactivation_integrate_counter = 0xFF;
                m.deactivation_num_inactive_frames = [0, 0];
            }
            Deactivator::Spatial => {
                let counter = (self.uid as u8) & 0xF;
                m.deactivation_integrate_counter = counter;
                let (sel0, sel1, frame) = match world {
                    Some(si) => (
                        u32::from(si.deactivation_select_flags[0]),
                        u32::from(si.deactivation_select_flags[1]),
                        u32::from(si.deactivation_integrate_counter),
                    ),
                    None => (0, 0, 0),
                };
                stamp_select_flags(m, sel0, sel1, frame);
            }
        }
    }
}

/// `FUN_006AF2D0(this = motion; sel0, sel1, frame)` (83 bytes): with c the motion's counter `+0x09`,
/// count 0 takes ~sel0 when (frame & 3) < (c & 3) (unsigned) else sel0; count 1 takes ~sel1 when
/// frame < c (signed, dword frame against the zero-extended c) else sel1; each shifted left 14 into
/// its u16, the low 14 bits kept. The three arguments are dwords on the stack (`[esp+4]`, `[esp+8]`,
/// `[esp+0xC]` at entry); only the low two bits of the selects reach the words, but the signed
/// compare reads all 32 bits of the frame. Its callers pass the world's select flags and frame
/// counter (world `+0x2C5`, `+0x2C6`, `+0x2C7`): the single add (`0x8D6677`), `FUN_008DDA50`,
/// setDeactivator; the batch add (`0x8DA69D`–`0x8DA704`) and the activation `0x6B1D80` hold it inline.
pub fn stamp_select_flags(m: &mut Motion, sel0: u32, sel1: u32, frame: u32) {
    let counter = u32::from(m.deactivation_integrate_counter);
    let e0 = if (frame & 3) < (counter & 3) { !sel0 } else { sel0 };
    let e1 = if (frame as i32) < (counter as i32) { !sel1 } else { sel1 };
    let frames = &mut m.deactivation_num_inactive_frames;
    frames[0] = (frames[0] & 0x3FFF) | ((e0 << 14) as u16);
    frames[1] = (frames[1] & 0x3FFF) | ((e1 << 14) as u16);
}

/// [`stamp_select_flags`] with a world's select flags and frame counter (solver info `+0x125`,
/// `+0x126`, `+0x127`).
pub fn stamp_world_select_flags(m: &mut Motion, si: &SolverInfo) {
    stamp_select_flags(
        m,
        u32::from(si.deactivation_select_flags[0]),
        u32::from(si.deactivation_select_flags[1]),
        u32::from(si.deactivation_integrate_counter),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hkp::World;

    fn body(uid: u32) -> RigidBody {
        let motion = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
        RigidBody::new(motion, Material { response_type: RESPONSE_SIMPLE_CONTACT, friction: 0.3, restitution: 0.0 }, uid, 0)
    }

    /// The property array as `0x8DC7A0` / `0x8DC8B0` / `0x407BC0` / `0x40E910` / `0x8DC800` keep it: addProperty
    /// appends a key once and leaves a present key's value alone; setProperty changes a present key and adds none; a
    /// missing key reads 0 and is not there; removeProperty takes the key out and keeps the others' order.
    #[test]
    fn properties_add_once_and_set_only_what_is_there() {
        let mut b = body(1);
        assert_eq!((b.property(0x2003), b.has_property(0x2003)), (0, false));
        b.set_property(0x2003, 5);
        assert!(b.properties.is_empty(), "setProperty adds nothing");
        b.add_property(0x2003, 7);
        b.add_property(0x2007, 9);
        b.add_property(0x2003, 8);
        assert_eq!(b.properties, vec![EntityProperty { key: 0x2003, value: 7 }, EntityProperty { key: 0x2007, value: 9 }], "addProperty keeps the first value");
        b.set_property(0x2003, 0x1_0000_0002);
        assert_eq!((b.property(0x2003), b.property(0x2007), b.has_property(0x2007), b.property(0x2001)), (0x1_0000_0002, 9, true, 0));
        b.add_property(0x200A, 3);
        assert_eq!(b.remove_property(0x2001), 0, "removeProperty of a missing key answers 0");
        assert_eq!(b.properties.len(), 3, "and leaves the array alone");
        assert_eq!(b.remove_property(0x2003), 0x1_0000_0002);
        assert_eq!(b.properties, vec![EntityProperty { key: 0x2007, value: 9 }, EntityProperty { key: 0x200A, value: 3 }], "the later entries move down in their order");
    }

    /// The motion constructor leaves a body that never samples; switching spatial deactivation on
    /// starts the counter at the uid's low four bits, and the select bits follow `0x6AF2D0`'s rule.
    #[test]
    fn spatial_deactivation_starts_at_the_uid() {
        let mut b = body(0xEB1D);
        assert_eq!(b.motion.deactivation_integrate_counter, 0xFF);
        let mut world = World::default();
        world.solver_info.deactivation_select_flags = [2, 1];
        world.solver_info.deactivation_integrate_counter = 9;
        b.set_deactivator(Deactivator::Spatial, Some(&world.solver_info));
        assert_eq!(b.motion.deactivation_integrate_counter, 0xD);
        // counter 13: (9 & 3) = 1 < (13 & 3) = 1 is false, so count 0 takes sel0 = 2 (bit 15);
        // 9 < 13, so count 1 takes ~1, whose low two bits are 2 (bit 15).
        assert_eq!(b.motion.deactivation_num_inactive_frames, [0x8000, 0x8000]);
        b.set_deactivator(Deactivator::Spatial, None);
        // Without a world: frame 0 < counter 13 for count 1 gives ~0 (bits 14 and 15); (0 & 3) < 1 for
        // count 0 gives ~0 too.
        assert_eq!(b.motion.deactivation_num_inactive_frames, [0xC000, 0xC000]);
        b.set_deactivator(Deactivator::Never, None);
        assert_eq!((b.motion.deactivation_integrate_counter, b.motion.deactivation_num_inactive_frames), (0xFF, [0, 0]));
    }
}
