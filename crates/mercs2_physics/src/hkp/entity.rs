//! The `hkpRigidBody` (`hkpEntity`) fields the contact solve reads beside the motion at `+0xD0`: the
//! material at `+0x80`, the process-contact callback delay at `+0x96`, the uid at `+0xC0`, the contact
//! listeners at `+0x1F0` with their count at `+0x1F4`, and the deactivator switch `0x8D52D0`.
//!
//! Offsets are the entity's; the readers are named at each field (`contact_solve.md` §1.5, §2, §3;
//! the manager functions at `0x8D3DA0`–`0x8D4930` read in the asm).

use super::activation::collapse_motion_state;
use super::contact::{ContactPointAddedEvent, ContactPointConfirmedEvent, ContactPointRemovedEvent, ContactProcessEvent};
use super::motion::{Motion, MOTION_FIXED, MOTION_KEYFRAMED};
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
    /// The second array of the listener block at `+0xCC` (data `+8`, u16 count `+0xC`, u16 capacity word `+0xE`):
    /// the entity listeners, each named by the word the exe stores (the listener object's address; here the id its
    /// owner gives it), 0 an emptied slot. `None` until the first add or removal allocates the block. The port's
    /// registrants are the character proxies ([`super::HavokWorld::register_proxy`]); the block's first array (the
    /// activation listeners) and the game's link in this one are the engine's `EntityListener`.
    pub entity_listeners: Option<Vec<u32>>,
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
    /// `+0x1E8` the saved motion (the entity's `SavedMotion`, a heap `hkpMaxSizeMotion` of 0x120 bytes): the dynamic motion
    /// a body had when `0x6B2140` made it fixed or keyframed, which setMotionType to a dynamic type puts back.
    pub(crate) saved_motion: Option<Box<Motion>>,
    /// `+0x1EC` the quality type (`+0x2A`) the body had when its motion was saved.
    pub(crate) saved_quality: u16,
}

/// Whether motion type `t` is neither keyframed (6) nor fixed (7): the `0x6B15E0` tests `cmp t, 7` / `cmp t, 6` that make
/// the two flags it hands `0x6B2140`.
pub(crate) fn is_dynamic_type(t: u8) -> bool {
    t != MOTION_FIXED && t != MOTION_KEYFRAMED
}

/// What [`RigidBody::set_motion_type`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotionTypeChange {
    /// The motion is what it was: the type was the body's already, or a dynamic type was asked of a body with no saved motion.
    Unchanged,
    /// The motion was swapped.
    Changed,
    /// A dynamic body was asked for another dynamic type, which is not ported; only a restore of the saved motion happened.
    DynamicToDynamic,
    /// The world was locked: the call is queued ([`super::HavokWorld::set_motion_type`]).
    Queued,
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
            entity_listeners: None,
            constraints_master: Vec::new(),
            constraints_slave: Vec::new(),
            actions: Vec::new(),
            in_world: false,
            island: None,
            storage_index: NO_STORAGE_INDEX,
            references: 1,
            properties: Vec::new(),
            saved_motion: None,
            saved_quality: 0,
        }
    }

    /// addEntityListener `0x8DDDD0(listener)` (`thiscall`, `ret 4`), and `0x42CC60` (`eax` = the entity, a SecuROM
    /// slot to a copy of the same code): allocates the `+0xCC` block when there is none, then puts the listener in the
    /// first emptied slot, or appends it when there is none (the array grows through `0x894830`; the `Vec` grows
    /// itself).
    pub fn add_entity_listener(&mut self, listener: u32) {
        let array = self.entity_listeners.get_or_insert_with(Vec::new);
        match array.iter().position(|l| *l == 0) {
            Some(i) => array[i] = listener,
            None => array.push(listener),
        }
    }

    /// removeEntityListener `0x8DDEB0(listener)` (`thiscall`, `ret 4`, through the SecuROM slot `0x244F9F4`), and
    /// `0x42CD40` (`eax` = the entity, a slot to a copy of the same code): allocates the `+0xCC` block when there is
    /// none, then writes 0 over the first slot that holds the listener, the count unchanged. For a listener that is not
    /// there the exe writes 0 to the word before the array (`data[-1]`), which is outside the array and is left out.
    pub fn remove_entity_listener(&mut self, listener: u32) {
        let array = self.entity_listeners.get_or_insert_with(Vec::new);
        if let Some(slot) = array.iter_mut().find(|l| **l == listener) {
            *slot = 0;
        }
    }

    /// The walk the entity broadcasts share: `0x8F4930` (entity added, slot `+4`), `0x8F49E0` (removed, slot `+8`, at
    /// `0x8F49EF`), `0x8F4C20` (shape set, slot `+0xC`) and `0x8F4CD0` (deleted, slot `+0x10`, from the destructor
    /// `0x8DE450`): from the last entry to the first, each that is not 0 is a listener whose slot is called with the
    /// entity; `call` stands for that call.
    pub fn each_entity_listener(&self, mut call: impl FnMut(u32)) {
        for listener in self.entity_listeners.iter().flatten().rev() {
            if *listener != 0 {
                call(*listener);
            }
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

    /// setMotionType `0x6B15E0(this, type, activation, full_check)` for a body in no world (`[this+8]` = 0), the part that
    /// changes the body: the same type changes nothing (`0x6B15F3`); a dynamic type asked of a fixed or keyframed body
    /// that has no saved motion changes nothing (`0x6B1645`); else [`Self::swap_motion`] with no world. `quality_type`
    /// is the collidable's `+0x2A`.
    pub fn set_motion_type(&mut self, quality_type: &mut u16, new_type: u8) -> MotionTypeChange {
        if self.motion.motion_type == new_type {
            return MotionTypeChange::Unchanged;
        }
        if is_dynamic_type(new_type) && !is_dynamic_type(self.motion.motion_type) && self.saved_motion.is_none() {
            return MotionTypeChange::Unchanged;
        }
        self.swap_motion(quality_type, new_type, None)
    }

    /// The motion swap `0x6B2140(type, new_dynamic, old_dynamic, world)` (its `ESI` is the body), without the bounding-volume
    /// reset `0x8DD7D0` of a body in a world, which the caller makes ([`super::HavokWorld::set_motion_type`]). `world`
    /// is the world the exe's fourth argument names: its solver info (`world + 0x2C5`..`0x2C7`), whose select flags the
    /// new motion takes (`0x6AF2D0`, at `0x6B2556`), and its simulation's current time (`0x8D60F0`:
    /// `[[world+8]+0x14]`).
    ///
    /// - A fixed or keyframed target (`0x6B2140` with `new_dynamic` 0): the new motion is the constructor of the type
    ///   (`0x8EF470`, `0x8F4740`) at the old motion's translation (`+0x110`) and rotation (`+0x150`), over the old
    ///   motion's state ([`Motion::copy_state_from`], `0x6B2590`) and counter (`+0x09`); a keyframed one also takes the two
    ///   velocities (`0x8DF680`). A body that was dynamic keeps its old motion as the saved motion and its quality type
    ///   as the saved one, and its quality type becomes `(type != 7) + 1`: 1 fixed, 2 keyframed; one that was
    ///   fixed or keyframed keeps what it saved. A fixed motion whose copied state has stepped (`com1.w != 0`,
    ///   `0x6B23C1`) is collapsed (`0x8978E0`) at the world's current time, or without a world at
    ///   f32(f32(1.0 / com1.w) + com0.w) (`0x6B23E9`–`0x6B23FB`).
    /// - A dynamic target of a fixed or keyframed body: the saved motion is the motion again (the child boxes are the
    ///   caller's) and the saved quality type the quality type.
    /// - A dynamic target of a dynamic body, and a motion that is not the requested type after the restore, build the
    ///   new motion by the motion factory `0x8D4E90` from the old one's inertia (`0x6B2224`–`0x6B2317`): not made
    ///   here, since the factory's port (`body.rs`, `motion_factory`) is private to construction; it prints one
    ///   `[unported]` line and leaves the motion.
    pub(crate) fn swap_motion(&mut self, quality_type: &mut u16, new_type: u8, world: Option<(&SolverInfo, f32)>) -> MotionTypeChange {
        let old_dynamic = is_dynamic_type(self.motion.motion_type);
        let mut change = MotionTypeChange::Changed;
        if !is_dynamic_type(new_type) {
            let temp = self.motion.clone();
            let (position, rotation) = (temp.translation, temp.rot1);
            let mut new = if new_type == MOTION_FIXED {
                Motion::new_fixed(position, rotation, temp.max_linear_velocity, temp.max_angular_velocity, temp.deactivation_class)
            } else {
                Motion::new_keyframed(position, rotation, temp.max_linear_velocity, temp.max_angular_velocity, temp.deactivation_class)
            };
            new.copy_state_from(&temp);
            new.deactivation_integrate_counter = temp.deactivation_integrate_counter;
            if new_type == MOTION_FIXED {
                if temp.com1[3] != 0.0 {
                    let time = match world {
                        Some((_, now)) => now,
                        None => 1.0 / temp.com1[3] + temp.com0[3],
                    };
                    collapse_motion_state(time, &mut new);
                }
            } else {
                new.linear_velocity = temp.linear_velocity;
                new.angular_velocity = temp.angular_velocity;
            }
            if old_dynamic {
                self.saved_motion = Some(Box::new(temp));
                self.saved_quality = *quality_type;
            }
            *quality_type = u16::from(new_type != MOTION_FIXED) + 1;
            self.motion = new;
        } else {
            if !old_dynamic {
                if let Some(mut saved) = self.saved_motion.take() {
                    saved.copy_state_from(&self.motion);
                    saved.deactivation_num_inactive_frames = [0, 0];
                    self.motion = *saved;
                    *quality_type = self.saved_quality;
                }
            }
            if self.motion.motion_type != new_type && new_type != 1 {
                println!("[unported] 0x006B2140 dynamic motion type {} to {new_type}: the new motion is built by the motion factory 0x8D4E90 from the old one's inertia; the motion keeps its type", self.motion.motion_type);
                change = MotionTypeChange::DynamicToDynamic;
            }
        }
        if let Some((si, _)) = world {
            stamp_world_select_flags(&mut self.motion, si);
        }
        change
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

#[cfg(test)]
pub(crate) mod fn_vectors_world_ops {
    //! `0x6B2140` against [`RigidBody::swap_motion`], and the guards of `0x6B15E0` against [`RigidBody::set_motion_type`].
    //! The exe's motion is the 0x120-byte object at the entity's `+0xD0`; [`motion_at`] reads the port's [`Motion`] out of
    //! one, field by field, at the offsets the struct documents.

    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn half(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([b[off], b[off + 1]])
    }

    fn lane4(b: &[u8], off: usize) -> [f32; 4] {
        [0, 4, 8, 12].map(|k| f32::from_bits(word(b, off + k)))
    }

    /// The motion object at `off` of `b`: type `+0x08`, counter `+0x09`, the inactive counts `+0x0A`, `+0x0C`, the state from
    /// `+0x10`, the inertia and mass `+0xC0`, the velocities `+0xD0`, `+0xE0` and the deactivation reference `+0xF0`..`+0x114`.
    pub(crate) fn motion_at(b: &[u8], off: usize) -> Motion {
        Motion {
            motion_type: b[off + 8],
            deactivation_integrate_counter: b[off + 9],
            deactivation_num_inactive_frames: [half(b, off + 0xA), half(b, off + 0xC)],
            rotation: [lane4(b, off + 0x10), lane4(b, off + 0x20), lane4(b, off + 0x30)],
            translation: lane4(b, off + 0x40),
            com0: lane4(b, off + 0x50),
            com1: lane4(b, off + 0x60),
            rot0: lane4(b, off + 0x70),
            rot1: lane4(b, off + 0x80),
            com_local: lane4(b, off + 0x90),
            delta_angle: lane4(b, off + 0xA0),
            object_radius: f32::from_bits(word(b, off + 0xB0)),
            linear_damping: f32::from_bits(word(b, off + 0xB4)),
            angular_damping: f32::from_bits(word(b, off + 0xB8)),
            max_linear_velocity: b[off + 0xBC],
            max_angular_velocity: b[off + 0xBD],
            deactivation_class: b[off + 0xBE],
            inertia_and_mass_inv: lane4(b, off + 0xC0),
            linear_velocity: lane4(b, off + 0xD0),
            angular_velocity: lane4(b, off + 0xE0),
            deactivation_ref_position: [lane4(b, off + 0xF0), lane4(b, off + 0x100)],
            deactivation_ref_orientation: [word(b, off + 0x110), word(b, off + 0x114)],
        }
    }

    /// A body in no world whose motion has stepped, made fixed: the collapse at f32(f32(1.0 / com1.w) + com0.w).
    #[test]
    fn fn_006b2140_stepped_collapses() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/006b2140_stepped.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x006b2140"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let mut stepped = 0;
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}: {}", c.index, c.detail);
            let (e_in, e_out) = (&c.inputs[0], &c.outputs[0]);
            let mut body = RigidBody::new(motion_at(e_in, 0xD0), Material { response_type: 1, friction: 0.0, restitution: 0.0 }, 0, 0);
            let mut quality = half(e_in, 0x2A);
            body.swap_motion(&mut quality, c.input_u32(1) as u8, None);
            assert_eq!(word(e_out, 0), word(e_in, 0), "case {}: the entity's vtable is untouched", c.index);
            assert_eq!(body.motion, motion_at(e_out, 0xD0), "case {}: the motion", c.index);
            assert_eq!(quality, half(e_out, 0x2A), "case {}: the quality type", c.index);
            stepped += usize::from(word(e_in, 0x13C) != 0);
        }
        assert!(stepped > 25, "{stepped}");
    }

    #[test]
    fn fn_006b2140_swaps_the_motion_of_a_body_in_no_world() {
        let text = include_str!("../../tests/fn_vectors/006b2140.vec");
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x006b2140"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let mut kinds = [0usize; 3];
        for (i, c) in v.cases.iter().enumerate() {
            assert_eq!(c.end, End::Returned, "row {i} returned: {}", c.detail);
            let (e_in, e_out, mem) = (&c.inputs[0], &c.outputs[0], &c.outputs[1]);
            let (t, new_dyn, old_dyn) = (c.input_u32(1) as u8, c.input_u32(2), c.input_u32(3));
            assert_eq!(c.input_u32(4), 0, "row {i}: no world");
            let mut body = RigidBody::new(motion_at(e_in, 0xD0), Material { response_type: 1, friction: 0.0, restitution: 0.0 }, 0, 0);
            let mut quality = half(e_in, 0x2A);
            let had_saved = word(e_in, 0x1E8) != 0 && old_dyn == 0;
            if had_saved {
                body.saved_motion = Some(Box::new(motion_at(&c.inputs[5], 0)));
                body.saved_quality = half(e_in, 0x1EC);
            }
            assert_eq!(new_dyn == 0, !is_dynamic_type(t), "row {i}: the flag is the type's");
            assert_eq!(old_dyn != 0, is_dynamic_type(body.motion.motion_type), "row {i}: the flag is the old type's");
            body.swap_motion(&mut quality, t, None);
            assert_eq!(word(e_out, 0), word(e_in, 0), "row {i}: the entity's vtable is untouched");
            assert_eq!(body.motion, motion_at(e_out, 0xD0), "row {i}: the motion");
            assert_eq!(quality, half(e_out, 0x2A), "row {i}: the quality type");
            if new_dyn == 0 && old_dyn != 0 {
                kinds[0] += 1;
                assert_eq!(word(mem, 0), word(e_in, 0xD0), "row {i}: the saved block keeps the old motion's vtable");
                assert_eq!(body.saved_motion.as_deref(), Some(&motion_at(mem, 0)), "row {i}: the saved motion");
                assert_eq!(body.saved_quality, half(e_out, 0x1EC), "row {i}: the saved quality type");
            } else if new_dyn == 0 {
                kinds[1] += 1;
                assert_eq!(word(e_out, 0x1E8), word(e_in, 0x1E8), "row {i}: the exe keeps the saved motion");
                assert_eq!(body.saved_motion.as_deref(), Some(&motion_at(&c.inputs[5], 0)), "row {i}: and so does the port");
            } else {
                kinds[2] += 1;
                assert!(body.saved_motion.is_none(), "row {i}: the saved motion is put back");
            }
        }
        assert!(kinds.iter().all(|&k| k >= 1) && kinds[0] > 40, "{kinds:?}");
    }
}

/// The exe's runs of the entity's listener block at `+0xCC`.
#[cfg(test)]
mod fn_vectors_listeners_g1 {
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    /// The array slots every case's buffer holds; no count is read past them.
    const SLOTS: usize = 8;

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn half(b: &[u8], off: usize) -> usize {
        usize::from(u16::from_le_bytes([b[off], b[off + 1]]))
    }

    fn load(text: &'static str, function: &str, least: usize) -> (Vectors, Vec<Case>) {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let cases = v.cases.clone();
        assert!(cases.len() >= least, "{} rows", cases.len());
        for c in &cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
        }
        (v, cases)
    }

    fn body() -> RigidBody {
        let motion = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
        RigidBody::new(motion, Material { response_type: RESPONSE_SIMPLE_CONTACT, friction: 0.3, restitution: 0.0 }, 1, 0)
    }

    /// The block's array of a case: `None` when the block pointer was null (the harness gives it no buffer).
    fn block(c: &Case, blk: usize, arr: usize, data_at: usize) -> Option<Vec<u32>> {
        if c.inputs[blk].is_empty() {
            return None;
        }
        let count = half(&c.inputs[blk], 0xC);
        assert!(count <= SLOTS, "case {}: count {count}", c.index);
        Some((0..count).map(|k| word(&c.inputs[arr], data_at + 4 * k)).collect())
    }

    /// Inputs: [0] = the entity (0xD0), [1] = the listener, [2] = the block (16), [3] = the array buffer; outputs: the
    /// entity, the block, the array and the block the pool hands out. Every word of the first three is compared. Where the
    /// exe allocates the block (a null `+0xCC`) the array it then grows is in its allocator's memory, so only the count of
    /// the new block is compared.
    fn add_rows(text: &'static str, function: &str, allocating: usize) {
        let (mut reused, mut appended, mut allocated) = (0, 0, 0);
        for c in load(text, function, 60).1 {
            let mut b = body();
            b.entity_listeners = block(&c, 2, 3, 0);
            let before = b.entity_listeners.clone();
            b.add_entity_listener(word(&c.inputs[1], 0));
            let after = b.entity_listeners.expect("the block is there after an add");
            match before {
                None => {
                    assert_ne!(word(&c.outputs[0], 0xCC), 0, "case {} the block is allocated", c.index);
                    assert_eq!(half(&c.outputs[3], 0xC), after.len(), "case {} the new block's count", c.index);
                    assert_eq!(word(&c.outputs[3], 4), 0x8000_0000, "case {} the first array is empty", c.index);
                    allocated += 1;
                }
                Some(before) => {
                    reused += usize::from(after.len() == before.len());
                    appended += usize::from(after.len() == before.len() + 1);
                    assert_eq!(c.outputs[0], c.inputs[0], "case {} the entity", c.index);
                    let mut blk = c.inputs[2].clone();
                    blk[0xC..0xE].copy_from_slice(&(after.len() as u16).to_le_bytes());
                    // the data word is an address: the same buffer before and after
                    assert_eq!(c.outputs[1], blk, "case {} the block", c.index);
                    let mut arr = c.inputs[3].clone();
                    for (k, l) in after.iter().enumerate() {
                        arr[4 * k..4 * k + 4].copy_from_slice(&l.to_le_bytes());
                    }
                    assert_eq!(c.outputs[2], arr, "case {} the array", c.index);
                }
            }
        }
        assert!(reused > 0 && appended > 0 && allocated == allocating, "reused {reused}, appended {appended}, allocated {allocated}");
    }

    /// `0x8DDDD0`, `add_entity_listener`.
    #[test]
    fn fn_008dddd0_add_entity_listener() {
        add_rows(include_str!("../../tests/fn_vectors/008dddd0.vec"), "0x008dddd0", 1);
    }

    /// `0x42CC60`, the proxy's copy of the same code with the entity in `eax`.
    #[test]
    fn fn_0042cc60_add_entity_listener() {
        add_rows(include_str!("../../tests/fn_vectors/0042cc60.vec"), "0x0042cc60", 0);
    }

    /// Inputs as [`add_rows`], the array 4 bytes into its buffer. For a listener that is not there the exe writes the word
    /// before the array, which the port does not hold.
    fn remove_rows(text: &'static str, function: &str) {
        let (mut found, mut missed) = (0, 0);
        for c in load(text, function, 60).1 {
            let mut b = body();
            b.entity_listeners = block(&c, 2, 3, 4);
            let before = b.entity_listeners.clone().expect("every case has a block");
            let listener = word(&c.inputs[1], 0);
            b.remove_entity_listener(listener);
            let after = b.entity_listeners.expect("the block stays");
            assert_eq!(c.outputs[0], c.inputs[0], "case {} the entity", c.index);
            assert_eq!(c.outputs[1], c.inputs[2], "case {} the block", c.index);
            let mut arr = c.inputs[3].clone();
            for (k, l) in after.iter().enumerate() {
                arr[4 + 4 * k..8 + 4 * k].copy_from_slice(&l.to_le_bytes());
            }
            if before.contains(&listener) {
                found += 1;
            } else {
                arr[0..4].copy_from_slice(&0u32.to_le_bytes());
                missed += 1;
            }
            assert_eq!(c.outputs[2], arr, "case {} the array", c.index);
        }
        assert!(found > 10 && missed > 5, "found {found}, missed {missed}");
    }

    /// `0x8DDEB0`, `remove_entity_listener`.
    #[test]
    fn fn_008ddeb0_remove_entity_listener() {
        remove_rows(include_str!("../../tests/fn_vectors/008ddeb0.vec"), "0x008ddeb0");
    }

    /// `0x42CD40`, the proxy's copy of the same code with the entity in `eax`.
    #[test]
    fn fn_0042cd40_remove_entity_listener() {
        remove_rows(include_str!("../../tests/fn_vectors/0042cd40.vec"), "0x0042cd40");
    }

    /// Inputs: [1] = the entity, [2] = the block, [3] = the eight entries; output 2 the calls. Entry `k` of the buffer
    /// points to the listener object of id `k % 4 + 1`, so a non-null entry is named by that id.
    fn walk_rows(text: &'static str, function: &str) {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let (mut skipped, mut called, mut none) = (0, 0, 0);
        for (row, c) in v.cases.iter().enumerate() {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let ids: Vec<u32> = (0..SLOTS).map(|k| if word(&c.inputs[3], 4 * k) == 0 { 0 } else { k as u32 % 4 + 1 }).collect();
            let mut b = body();
            if !c.inputs[2].is_empty() {
                let count = half(&c.inputs[2], 0xC);
                assert!(count <= SLOTS, "case {}: count {count}", c.index);
                b.entity_listeners = Some(ids[..count].to_vec());
            }
            let mut got = Vec::new();
            b.each_entity_listener(|l| got.push(l));
            let exe: Vec<u32> = v.calls(row, 2).expect("calls decode").iter().map(|call| word(&call.args[0].bytes, 4)).collect();
            assert_eq!(got, exe, "case {} the listeners called, in order", c.index);
            assert_eq!(c.outputs[0], c.inputs[2], "case {} the block is not written", c.index);
            assert_eq!(c.outputs[1], c.inputs[3], "case {} the entries are not written", c.index);
            skipped += b.entity_listeners.iter().flatten().filter(|l| **l == 0).count();
            called += got.len();
            none += usize::from(got.is_empty());
        }
        assert!(v.cases.len() >= 8 && skipped > 0 && called > 0 && none > 0, "rows {}, skipped {skipped}, called {called}, none {none}", v.cases.len());
    }

    /// `0x8F4930` entity added, slot `+4`.
    #[test]
    fn fn_008f4930_each_entity_listener() {
        walk_rows(include_str!("../../tests/fn_vectors/008f4930.vec"), "0x008f4930");
    }

    /// `0x8F49E0` entity removed, slot `+8`: the walk of `+0xCC` ([`crate::hkp::HavokWorld::remove_entity`] makes it).
    /// The entity's other listener arrays are empty in the rows.
    #[test]
    fn fn_008f49e0_each_entity_listener() {
        walk_rows(include_str!("../../tests/fn_vectors/008f49e0.vec"), "0x008f49e0");
    }

    /// `0x8F4C20` shape set, slot `+0xC`.
    #[test]
    fn fn_008f4c20_each_entity_listener() {
        walk_rows(include_str!("../../tests/fn_vectors/008f4c20.vec"), "0x008f4c20");
    }

    /// `0x8F4CD0` entity deleted, slot `+0x10`.
    #[test]
    fn fn_008f4cd0_each_entity_listener() {
        walk_rows(include_str!("../../tests/fn_vectors/008f4cd0.vec"), "0x008f4cd0");
    }
}
