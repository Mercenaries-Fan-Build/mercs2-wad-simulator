//! `hkpCachingShapePhantom` (vtable `0xB5988C`, RTTI `0xCDC884`, 0x160 bytes) as pc-v10 builds and runs
//! it: the shape phantom every human's physics actor owns at actor `+0x2B4` (its shape the actor's first
//! capsule), with its collidable, its motion state, its world membership and the cached agents of the
//! collidables its AABB overlaps.
//!
//! Sources: the notes repo's
//! [`character_proxy/README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/character_proxy/README.md)
//! §1.3, §12 (the phantom's slots, the typed pair dispatch, the world side), each function read again in
//! the asm of the unpacked exe at the addresses given.
//!
//! Layout (the constructors `0x8E7D60` → `0x8E7930` → `0x8DF2C0` → `0x8DCAB0`; the clean-load capture's
//! hero phantom `0x1EB62400`): `+0x08` world, `+0x10` the collidable (shape `+0x10`, shapeKey `+0x14`,
//! motion `+0x18` = the motion state, ownerOffset int8 `+0x20` = −16), `+0x24` the broadphase handle
//! (type byte `+0x28` = 2), `+0x2C` collisionFilterInfo, `+0x80` / `+0x8C` the overlap and phantom
//! listener arrays, `+0xA0` the motion state (`hkMotionState`: rotation columns `+0xA0`..`+0xCF`,
//! translation `+0xD0`), `+0x150` collisionDetails.
//!
//! **Listeners.** The phantom's overlap listeners (`+0x80`, called by `FUN_008DF200` / `FUN_008DF260`
//! from the overlap add and remove, and by `FUN_008F9C00` after an AABB set) and its phantom listeners
//! (`+0x8C`) are empty on every captured human phantom (`+0x84` = `+0x90` = 0; README §12), the
//! character proxy's phantom among them; the port's arrays are [`CachingShapePhantom::overlap_listeners`]
//! and [`CachingShapePhantom::phantom_listeners`], empty until something adds, so the rejecting branch of the
//! add is not reachable. The character proxy adds itself to the phantoms it touches (`0x94FDF0`, `0x95183B`).
//!
//! `hkpAabbPhantom` (vtable `0xB594C8`, [`AabbPhantom`]): the shapeless phantom a car owner keeps at
//! `+0x6C` (the notes repo's `vehicle_bodies/README.md` §2.10.2), with its overlap array `+0xC0`.

use super::broadphase::{BroadphaseHandle, FloatAabb};
use super::dispatch::agent2_type;
use super::motion::{matrix_to_quat, quat_to_matrix};
use super::shape::{RootShape, Transform, Vec4};
use super::x87::{ld, st};

/// `f64 [0xBEA940]` = 0.5: the half collision tolerance of calcAabb (`0x8E7907`) and setPosition
/// (`0x8E78A3`).
const HALF: f64 = 0.5;

/// A phantom's motion state (`+0xA0`, `hkMotionState`) as `0xA071D0(position, rotation)` initialises it:
/// the rotation matrix of the quaternion (`0x88D070`), the translation, and the swept transform's
/// rotation (`0xA06F60`: rot0 = rot1 = the quaternion; com0 = com1 = the position).
#[derive(Clone, Debug, PartialEq)]
pub struct PhantomMotionState {
    /// `+0xA0`, `+0xB0`, `+0xC0`: the rotation's columns, w lanes 0.
    pub rotation: [[f32; 4]; 3],
    /// `+0xD0`: the translation, the phantom's position.
    pub translation: Vec4,
    /// The swept transform's rot0 / rot1 (`+0xF0`, `+0x100`).
    pub quaternion: [f32; 4],
}

impl PhantomMotionState {
    /// The world transform (the rotation's columns and the translation).
    pub fn transform(&self) -> Transform {
        let mut t = [0.0f32; 16];
        for c in 0..3 {
            t[4 * c..4 * c + 4].copy_from_slice(&self.rotation[c]);
        }
        t[12..16].copy_from_slice(&self.translation);
        t
    }
}

/// One cached agent of `collisionDetails` (`+0x150`, 8 bytes: `{agent, collidable}`): the agent the
/// dispatcher's agent2 create slot made for the pair (phantom shape, the other collidable's shape), named
/// by its agent2 type ([`super::dispatch::AGENT2_RECORDS`]), and the other collidable, by its broadphase
/// handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CollisionDetail {
    /// `agent2Type[typeA·0x20 + typeB]` (`dispatcher + 0x1A0`), A the phantom's shape.
    pub agent2_type: u8,
    /// `+4`: the other collidable.
    pub collidable: BroadphaseHandle,
}

/// `hkpCachingShapePhantom`.
#[derive(Clone, Debug, PartialEq)]
pub struct CachingShapePhantom {
    /// The collidable's shape (`+0x10`).
    pub shape: RootShape,
    /// The motion state (`+0xA0`); the collidable's motion (`+0x18`) points at it.
    pub motion: PhantomMotionState,
    /// `+0x2C` collisionFilterInfo.
    pub collision_filter_info: u32,
    /// `+0x08`: in a world.
    pub(crate) in_world: bool,
    /// `+0x150` collisionDetails, in the order the overlap adds left them.
    pub(crate) collision_details: Vec<CollisionDetail>,
    /// `+6` the reference count: the maker's one, the world's while it holds the phantom
    /// (`FUN_008DC740` / `0x8DC750`), and one per pending operation that names it.
    pub(crate) references: u16,
    /// `+0x80` (data), `+0x84` (count), `+0x88` (capacity word): the overlap listeners, each the word the exe
    /// stores (the listener object's address; the port names a listener by that word).
    pub overlap_listeners: Vec<u32>,
    /// `+0x8C` (data), `+0x90` (count), `+0x94` (capacity word): the phantom listeners. The character proxy
    /// puts itself here (its `+0xC` sub-object) on every phantom it touches (`0x94FDF0`, `0x95183B`).
    pub phantom_listeners: Vec<u32>,
}

/// Takes `listener` out of a listener array the way `0x8F9D40` (the `+0x8C` array) and `0x8F9DA0` (the `+0x80`
/// array) do: the first entry equal to it is found, the count drops by one and every later entry moves down one
/// place. A listener that is not there is found as index -1: the count still drops by one and the shift runs from
/// index -1, so the entry at index 0 ends up written to the word before the array and the held entries are the old
/// 1..count; the word before the array is outside the array and is not held, and a count of 0 would go to -1,
/// which a `Vec` does not hold, so an empty array stays empty.
fn remove_listener(array: &mut Vec<u32>, listener: u32) {
    match array.iter().position(|l| *l == listener) {
        Some(i) => {
            array.remove(i);
        }
        None => {
            if !array.is_empty() {
                array.remove(0);
            }
        }
    }
}

impl CachingShapePhantom {
    /// The constructor `0x8E7D60(shape, transform, filterInfo)`: the shape phantom's `0x8E7930(shape,
    /// transform)` (the world object's `0x8DF2C0` → `0x8DCAB0(shape, 2)`: no world, handle type 2, empty
    /// listener arrays; then the motion state `0xA071D0(transform.translation, q)` with q the
    /// quaternion of the transform's rotation `0x88D690` → `0x88D4F0`), then the caching phantom's
    /// vtable, an empty collisionDetails and `+0x2C` = filterInfo.
    pub fn new(shape: RootShape, transform: &Transform, collision_filter_info: u32) -> CachingShapePhantom {
        let cols = [0, 1, 2].map(|c| [transform[4 * c], transform[4 * c + 1], transform[4 * c + 2], transform[4 * c + 3]]);
        let q = matrix_to_quat(&cols);
        let motion = PhantomMotionState { rotation: quat_to_matrix(q), translation: [transform[12], transform[13], transform[14], transform[15]], quaternion: q };
        CachingShapePhantom { shape, motion, collision_filter_info, in_world: false, collision_details: Vec::new(), references: 1, overlap_listeners: Vec::new(), phantom_listeners: Vec::new() }
    }

    /// `0x8F9E00(listener)` (`thiscall`, `ret 4`): appends the listener to the `+0x8C` array, growing it through
    /// `0x88CF20` first when the count equals the capacity word's low 30 bits (the `Vec` grows itself).
    pub fn add_phantom_listener(&mut self, listener: u32) {
        self.phantom_listeners.push(listener);
    }

    /// `0x8F9D40(listener)` (`thiscall`, `ret 4`): takes the listener out of the `+0x8C` array
    /// ([`remove_listener`]).
    pub fn remove_phantom_listener(&mut self, listener: u32) {
        remove_listener(&mut self.phantom_listeners, listener);
    }

    /// `0x8F9DA0(listener)` (`thiscall`, `ret 4`): takes the listener out of the `+0x80` array
    /// ([`remove_listener`]).
    pub fn remove_overlap_listener(&mut self, listener: u32) {
        remove_listener(&mut self.overlap_listeners, listener);
    }

    /// `0x8F9C40()` (`thiscall`, plain `ret`): from the last `+0x8C` entry to the first, each entry that is not
    /// null is a listener whose slot `+0x10` (the phantom-deleted callback) is called with the phantom; `call`
    /// stands for that call and gets the entry.
    pub fn phantom_deleted(&self, mut call: impl FnMut(u32)) {
        for listener in self.phantom_listeners.iter().rev() {
            if *listener != 0 {
                call(*listener);
            }
        }
    }

    /// The loop the broadcasts `0x8F9C80`, `0x8F9CC0` and `0x8F9D00` share: from the last `+0x8C` entry to the first, each entry
    /// that is not null is a listener whose slot (`+8`, `+4`, `+0xC`) is called with the phantom; `call` stands for that call
    /// and gets the entry. Then `eax = phantom + 0x8C` and a jump to `0x8F9BC0` ([`CachingShapePhantom::remove_null_listeners`]).
    fn broadcast(&mut self, mut call: impl FnMut(u32)) {
        for listener in self.phantom_listeners.iter().rev() {
            if *listener != 0 {
                call(*listener);
            }
        }
        self.remove_null_listeners();
    }

    /// `0x8F9C80()` (`thiscall`, plain `ret`), the broadcast the world's removePhantom `0x8D66D0` makes: slot `+8` (removed
    /// from world) of every listener in the `+0x8C` array, then the tail `0x8F9BC0`.
    pub fn removed_from_world(&mut self, call: impl FnMut(u32)) {
        self.broadcast(call);
    }

    /// `0x8F9CC0()` (`thiscall`, plain `ret`), the broadcast the world's addPhantom `0x8D7760` makes: slot `+4` (added to
    /// world) of every listener in the `+0x8C` array, then the tail `0x8F9BC0`.
    pub fn added_to_world(&mut self, call: impl FnMut(u32)) {
        self.broadcast(call);
    }

    /// `0x8F9D00()` (`thiscall`, plain `ret`), the broadcast the phantom's setShape `0x8E7710` makes: slot `+0xC` (shape set)
    /// of every listener in the `+0x8C` array, then the tail `0x8F9BC0`.
    pub fn shape_set(&mut self, call: impl FnMut(u32)) {
        self.broadcast(call);
    }

    /// The tail `0x8F9BC0` (`eax` = the array header): with a count of 0 it returns; otherwise it enters the SecuROM VM
    /// (`0x24BBA90`, whose body is not readable) and what it does to the array is the removal of the null entries: from the
    /// last index to the first, each entry that is 0 leaves, every later entry moving down one place and the count dropping by
    /// one. The words after the new count keep the shifted values (the buffer's stale tail), which a `Vec` does not hold.
    fn remove_null_listeners(&mut self) {
        let mut i = self.phantom_listeners.len();
        while i > 0 {
            i -= 1;
            if self.phantom_listeners[i] == 0 {
                self.phantom_listeners.remove(i);
            }
        }
    }

    /// `+0x08` ≠ 0.
    pub fn in_world(&self) -> bool {
        self.in_world
    }

    /// `+6`: the holders of the phantom.
    pub fn references(&self) -> u16 {
        self.references
    }

    /// `+0x150`.
    pub fn collision_details(&self) -> &[CollisionDetail] {
        &self.collision_details
    }

    /// Slot 6 calcAabb `0x8E78F0`: the shape's getAabb (`+0x1C`) at the motion state with tolerance
    /// F(worldTolerance·0.5) (the collision input `+4`, `0x8E7903`..`0x8E7916`).
    pub fn calc_aabb(&self, world_tolerance: f32) -> FloatAabb {
        let a = self.shape.get_aabb(&self.motion.transform(), st(ld(world_tolerance) * HALF));
        FloatAabb { min: a.min, max: a.max }
    }

    /// setPosition `0x8E7860(position, extraTolerance)`'s first half: the translation `+0xD0`..`+0xDC`
    /// = the four words of `position`; then, in a world, the box the AABB set `FUN_008FA060` takes: the
    /// shape's getAabb at the motion state with tolerance F(F(worldTolerance·0.5) + extraTolerance)
    /// (`0x8E789D`..`0x8E78CD`). Out of a world the phantom only moves (`0x8E7898`).
    pub fn set_position(&mut self, position: Vec4, world_tolerance: f32, extra_tolerance: f32) -> Option<FloatAabb> {
        self.motion.translation = position;
        if !self.in_world {
            return None;
        }
        let tol = st(ld(st(ld(world_tolerance) * HALF)) + ld(extra_tolerance));
        let a = self.shape.get_aabb(&self.motion.transform(), tol);
        Some(FloatAabb { min: a.min, max: a.max })
    }

    /// setTransform `0x8E7800(transform)`: the motion state's rotation columns and translation take the
    /// transform's words (`0x41DE00`: `0x41F2C0` copies the columns, then the translation, by
    /// `fld`/`fstp`; its `this` is set inside the SecuROM split `0x8E7812`..`0x8E7818`, INFERRED the
    /// motion state). The swept transform's quaternion stays: the mid-mission capture's seated hero
    /// phantom `0x1EB5A400` holds identity quaternions beside its tilted rotation. Then, in a world,
    /// the box the AABB set `FUN_008FA060` takes: the shape's getAabb at `transform` with tolerance
    /// F(worldTolerance·0.5) (`0x8E7824`..`0x8E784A`). Out of a world the phantom only moves.
    pub fn set_transform(&mut self, transform: &Transform, world_tolerance: f32) -> Option<FloatAabb> {
        for c in 0..3 {
            self.motion.rotation[c].copy_from_slice(&transform[4 * c..4 * c + 4]);
        }
        self.motion.translation.copy_from_slice(&transform[12..16]);
        if !self.in_world {
            return None;
        }
        let a = self.shape.get_aabb(transform, st(ld(world_tolerance) * HALF));
        Some(FloatAabb { min: a.min, max: a.max })
    }

    /// Slot 7 addOverlappingCollidable `0x8E7BD0(collidable)`, the overlap of another collidable whose
    /// shape type is `other_shape_type`: (the null-shape test `0x8E7BD8` and the listeners' veto
    /// `FUN_008DF200` find a shape and no listener here) the entry `{agent, collidable}` pushed onto
    /// collisionDetails, its agent made by the agent2 create slot `dispatcher[+0x9A0 + 0x14·t]` with
    /// t = `agent2Type[phantomShapeType·0x20 + otherShapeType]` (`0x8E7C3D`..`0x8E7C88`).
    pub fn add_overlapping_collidable(&mut self, collidable: BroadphaseHandle, other_shape_type: u8) {
        let t = agent2_type(self.shape.shape_type(), other_shape_type);
        self.collision_details.push(CollisionDetail { agent2_type: t, collidable });
    }

    /// Slot 9 removeOverlappingCollidable `0x8E7AA0(collidable)`: from the last entry down, the first
    /// whose collidable is this one (`0x8E7AD0`..`0x8E7B2A`) is removed by moving the last entry into
    /// its place; an unknown collidable changes nothing. (The remove listeners `FUN_008DF260` and the
    /// agent's `vtbl[+0x1C]` cleanup run on the way; the port's phantom holds no listener.)
    pub fn remove_overlapping_collidable(&mut self, collidable: BroadphaseHandle) {
        if let Some(i) = self.collision_details.iter().rposition(|d| d.collidable == collidable) {
            self.collision_details.swap_remove(i);
        }
    }

    /// Slot 8 isOverlappingCollidableAdded `0x8E7A50`: whether an entry names the collidable.
    pub fn is_overlapping_collidable_added(&self, collidable: BroadphaseHandle) -> bool {
        self.collision_details.iter().any(|d| d.collidable == collidable)
    }
}

/// `fld dword` / `fstp dword` of each lane: the x87 copy the AABB phantom's box goes through (a
/// signalling NaN comes out quiet).
fn x87_copy(v: Vec4) -> Vec4 {
    v.map(|x| st(ld(x)))
}

/// `hkpAabbPhantom` (vtable `0xB594C8`; the car owner's create arm `0x43281C` allocates 0xD0 bytes for
/// it): a phantom with no shape whose broadphase box is its own `+0xA0`..`+0xBC` (min, then max), and the
/// collidables that box overlaps (`+0xC0`, count `+0xC4`, capacity word `+0xC8`), kept by the
/// broadphase's pair reports through slots 7 and 9.
///
/// Its collidable (`+0x10`) has a null shape (`0x8DCAB0(0, 2)`), so every reader that tests the shape
/// passes it by: a caching phantom's slot 7 (`0x8E7BE0`), the world ray cast's per-handle cast
/// (`0x6B26F0`) and this phantom's own castRay (`0x8DE7D4`). Its overlap listeners (`+0x80`, count
/// `+0x84`) are empty on every captured car phantom (MM 19 of 19), and the port holds none, so slot 7's
/// veto `0x8DF200` always accepts.
#[derive(Clone, Debug, PartialEq)]
pub struct AabbPhantom {
    /// `+0xA0`..`+0xBC`.
    pub aabb: FloatAabb,
    /// `+0x2C` collisionFilterInfo.
    pub collision_filter_info: u32,
    /// `+0x08`: in a world.
    pub(crate) in_world: bool,
    /// `+0xC0`: the overlapping collidables, in the order slots 7 and 9 left them.
    pub(crate) overlapping: Vec<BroadphaseHandle>,
    /// `+6` the reference count, as [`CachingShapePhantom::references`].
    pub(crate) references: u16,
}

impl AabbPhantom {
    /// The constructor `0x8DEEA0(aabb, filterInfo)` (`ret 8`): the world object's `0x8DCAB0(shape 0, type
    /// 2)` (no world, the maker's reference), empty listener arrays (`+0x84`, `+0x90` = 0), the vtable, an
    /// empty overlap array (`+0xC0` = `+0xC4` = 0, `+0xC8` = 0x80000000, then grown to 4 by `0x88CEA0`),
    /// the box's eight words by `fld`/`fstp` (`0x8DEF04`..`0x8DEF4F`) and `+0x2C` = filterInfo. Its stolen
    /// bytes after `0x8DCAB0` (`0x8DEEAE`, `jmp [0x244F404]`) are SecuROM's split of the same body.
    pub fn new(aabb: &FloatAabb, collision_filter_info: u32) -> AabbPhantom {
        AabbPhantom { aabb: FloatAabb { min: x87_copy(aabb.min), max: x87_copy(aabb.max) }, collision_filter_info, in_world: false, overlapping: Vec::new(), references: 1 }
    }

    /// `+0x08` ≠ 0.
    pub fn in_world(&self) -> bool {
        self.in_world
    }

    /// `+6`: the holders of the phantom.
    pub fn references(&self) -> u16 {
        self.references
    }

    /// `+0xC0`, count `+0xC4`.
    pub fn overlapping_collidables(&self) -> &[BroadphaseHandle] {
        &self.overlapping
    }

    /// Slot 6 calcAabb `0x8DE6B0(out)`: the box's eight words by `fld`/`fstp`.
    pub fn calc_aabb(&self) -> FloatAabb {
        FloatAabb { min: x87_copy(self.aabb.min), max: x87_copy(self.aabb.max) }
    }

    /// setAabb `0x8DE700(aabb)`'s first half: the eight words into `+0xA0`..`+0xBC` by `fld`/`fstp`
    /// (`0x8DE704`..`0x8DE739`). It then jumps to the AABB set `0x8FA060` with the stored box
    /// ([`super::havok_world::HavokWorld::set_aabb_phantom_aabb`]).
    pub(crate) fn store_aabb(&mut self, aabb: &FloatAabb) {
        self.aabb = FloatAabb { min: x87_copy(aabb.min), max: x87_copy(aabb.max) };
    }

    /// Slot 7 addOverlappingCollidable `0x8DEB80(collidable)`: the overlap listeners' veto `0x8DF200`
    /// (none here: it answers accept), then the collidable pushed onto `+0xC0` (grown by `0x88CF20` when
    /// full). No shape test: a collidable without a shape is held too.
    pub fn add_overlapping_collidable(&mut self, collidable: BroadphaseHandle) {
        self.overlapping.push(collidable);
    }

    /// Slot 8 isOverlappingCollidableAdded `0x8DEB40(&bool, collidable)`: whether an entry names it,
    /// searched from the first.
    pub fn is_overlapping_collidable_added(&self, collidable: BroadphaseHandle) -> bool {
        self.overlapping.contains(&collidable)
    }

    /// Slot 9 removeOverlappingCollidable `0x8DEBD0(collidable)`: from the first entry up, the first that
    /// names it (`0x8DEBF0`..`0x8DEBFC`); the remove listeners `0x8DF260` with whether it was found (none
    /// here); then, found, the count drops and the last entry moves into its place (`0x8DEC17`..`0x8DEC2D`).
    /// An unknown collidable changes nothing.
    pub fn remove_overlapping_collidable(&mut self, collidable: BroadphaseHandle) {
        if let Some(i) = self.overlapping.iter().position(|&c| c == collidable) {
            self.overlapping.swap_remove(i);
        }
    }
}

/// A phantom of the world's store: the world's phantom array `+0xE4` holds both kinds, dispatched
/// through their vtables.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum WorldPhantom {
    /// `hkpCachingShapePhantom` (vtable `0xB5988C`).
    CachingShape(CachingShapePhantom),
    /// `hkpAabbPhantom` (vtable `0xB594C8`).
    Aabb(AabbPhantom),
}

impl WorldPhantom {
    pub(crate) fn in_world(&self) -> bool {
        match self {
            WorldPhantom::CachingShape(p) => p.in_world,
            WorldPhantom::Aabb(p) => p.in_world,
        }
    }

    pub(crate) fn set_in_world(&mut self, in_world: bool) {
        match self {
            WorldPhantom::CachingShape(p) => p.in_world = in_world,
            WorldPhantom::Aabb(p) => p.in_world = in_world,
        }
    }

    pub(crate) fn references_mut(&mut self) -> &mut u16 {
        match self {
            WorldPhantom::CachingShape(p) => &mut p.references,
            WorldPhantom::Aabb(p) => &mut p.references,
        }
    }

    /// `+0x2C`.
    pub(crate) fn collision_filter_info(&self) -> u32 {
        match self {
            WorldPhantom::CachingShape(p) => p.collision_filter_info,
            WorldPhantom::Aabb(p) => p.collision_filter_info,
        }
    }

    pub(crate) fn set_collision_filter_info(&mut self, filter_info: u32) {
        match self {
            WorldPhantom::CachingShape(p) => p.collision_filter_info = filter_info,
            WorldPhantom::Aabb(p) => p.collision_filter_info = filter_info,
        }
    }

    /// The collidable's shape (`+0x10`): `None` for the AABB phantom's null shape.
    pub(crate) fn shape(&self) -> Option<&RootShape> {
        match self {
            WorldPhantom::CachingShape(p) => Some(&p.shape),
            WorldPhantom::Aabb(_) => None,
        }
    }

    /// Slot 6 calcAabb: the caching phantom's `0x8E78F0`, the AABB phantom's `0x8DE6B0`.
    pub(crate) fn calc_aabb(&self, world_tolerance: f32) -> FloatAabb {
        match self {
            WorldPhantom::CachingShape(p) => p.calc_aabb(world_tolerance),
            WorldPhantom::Aabb(p) => p.calc_aabb(),
        }
    }

    /// Slot 7 for `collidable`, whose shape type is `other_shape_type` (`None`: a null shape). The
    /// caching phantom's `0x8E7BD0` passes a collidable without a shape by (`0x8E7BE0`, `je 0x8E7C9E`).
    pub(crate) fn add_overlapping_collidable(&mut self, collidable: BroadphaseHandle, other_shape_type: Option<u8>) {
        match self {
            WorldPhantom::CachingShape(p) => {
                if let Some(t) = other_shape_type {
                    p.add_overlapping_collidable(collidable, t);
                }
            }
            WorldPhantom::Aabb(p) => p.add_overlapping_collidable(collidable),
        }
    }

    /// Slot 8.
    pub(crate) fn is_overlapping_collidable_added(&self, collidable: BroadphaseHandle) -> bool {
        match self {
            WorldPhantom::CachingShape(p) => p.is_overlapping_collidable_added(collidable),
            WorldPhantom::Aabb(p) => p.is_overlapping_collidable_added(collidable),
        }
    }

    /// Slot 9.
    pub(crate) fn remove_overlapping_collidable(&mut self, collidable: BroadphaseHandle) {
        match self {
            WorldPhantom::CachingShape(p) => p.remove_overlapping_collidable(collidable),
            WorldPhantom::Aabb(p) => p.remove_overlapping_collidable(collidable),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hkp::havok_world::HavokWorld;
    use crate::hkp::shape::{CapsuleShape, Convex, SHAPE_CAPSULE, SHAPE_LIST};
    use std::collections::HashMap;

    /// The clean-load hero's phantom shape: cap0, A (0, 1.4, 0), B (0, 0.4, 0), r 0.4
    /// (`character_proxy/captures/cleanload_hero_onfoot.txt`).
    fn cap0() -> RootShape {
        RootShape::Convex(Convex::Capsule(CapsuleShape { radius: 0.4, vertex_a: [0.0, 1.4, 0.0, 0.4], vertex_b: [0.0, 0.4, 0.0, 0.4] }))
    }

    fn at(x: f32, y: f32, z: f32) -> Transform {
        [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, x, y, z, 0.0]
    }

    /// A capsule phantom's agent against a list body is agent2 #19, whose create `0x8AEAB0` builds the
    /// agent of vtable `0xB57254` that every captured cached agent of a human phantom has
    /// (`0x8AEA77`: `mov [esi], 0xB57254`); the removal swaps the last entry in, and an unknown
    /// collidable is no change.
    #[test]
    fn the_overlap_add_and_remove_keep_collision_details() {
        let mut p = CachingShapePhantom::new(cap0(), &at(1.0, 2.0, 3.0), 0x0063_0015);
        assert_eq!(p.shape.shape_type(), SHAPE_CAPSULE);
        let (a, b, c) = (BroadphaseHandle::Entity(4), BroadphaseHandle::Entity(9), BroadphaseHandle::Phantom(2));
        p.add_overlapping_collidable(a, SHAPE_LIST);
        p.add_overlapping_collidable(b, SHAPE_LIST);
        p.add_overlapping_collidable(c, SHAPE_CAPSULE);
        assert_eq!(p.collision_details()[0], CollisionDetail { agent2_type: 19, collidable: a });
        assert_eq!(super::super::dispatch::agent2_record(19).create, 0x8AEAB0);
        assert_eq!(p.collision_details()[2].agent2_type, 38);
        assert!(p.is_overlapping_collidable_added(b));
        p.remove_overlapping_collidable(a);
        assert_eq!(p.collision_details().iter().map(|d| d.collidable).collect::<Vec<_>>(), [c, b]);
        p.remove_overlapping_collidable(BroadphaseHandle::Entity(77));
        assert_eq!(p.collision_details().len(), 2);
    }

    /// setPosition `0x8E7860` and calcAabb `0x8E78F0` executed from the exe's bytes on the clean-load
    /// hero's phantom `0x1EB62400` (the notes repo's `character_proxy/gates/gate_phantom_aabb.py`; its
    /// world's tolerance 0.1, its cap0 `0x1EB6E680`, its captured rotation): 1250 boxes bit for bit, at
    /// positions from the captured one to 3 km off, w lanes and extra tolerances included.
    #[test]
    fn the_phantoms_boxes_equal_the_exes_on_the_clean_load_hero() {
        let table = include_str!("gate_data/character_proxy/phantom_aabb_CL.tsv");
        let hex = |s: &str| u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s}: {e}"));
        let words = |s: &str| s.split(',').map(hex).map(f32::from_bits).collect::<Vec<f32>>();
        let shape = RootShape::Convex(Convex::Capsule(CapsuleShape {
            radius: f32::from_bits(0x3ECC_CCCD),
            vertex_a: [0.0, f32::from_bits(0x3FB3_3333), 0.0, f32::from_bits(0x3ECC_CCCD)],
            vertex_b: [0.0, f32::from_bits(0x3ECC_CCCD), 0.0, f32::from_bits(0x3ECC_CCCD)],
        }));
        let tolerance = f32::from_bits(0x3DCC_CCCD);
        let mut n = 0;
        for line in table.lines().filter(|l| !l.starts_with('#') && !l.is_empty()) {
            let t: Vec<&str> = line.split('\t').collect();
            let pos = words(t[1]);
            let extra = f32::from_bits(hex(t[2]));
            let r = words(t[3]);
            let want: Vec<u32> = t[4].split(',').map(hex).collect();
            let mut p = CachingShapePhantom::new(shape.clone(), &at(0.0, 0.0, 0.0), 0x0063_0015);
            p.motion.rotation = [[r[0], r[1], r[2], r[3]], [r[4], r[5], r[6], r[7]], [r[8], r[9], r[10], r[11]]];
            p.in_world = true;
            let pos = [pos[0], pos[1], pos[2], pos[3]];
            let b = match t[0] {
                "set" => p.set_position(pos, tolerance, extra).expect("in a world"),
                "calc" => {
                    p.motion.translation = pos;
                    p.calc_aabb(tolerance)
                }
                k => panic!("row kind {k}"),
            };
            assert_eq!([b.min, b.max].concat().iter().map(|v| v.to_bits()).collect::<Vec<u32>>(), want, "{line}");
            n += 1;
        }
        assert_eq!(n, 1250);
    }

    /// One capture's census (`character_proxy/gates/phantom_overlaps.py`) against its broadphase (the
    /// `bp_f32_*_pre.txt` table): every caching phantom's captured collisionDetails is the set the port
    /// gives it from its node's overlaps now ([`super::super::broadphase::Broadphase::requery`]), the group
    /// filter `FUN_006AF040` on the captured layer table (pair order as addPairs passes it), the null-shape
    /// skip of `0x8E7BD0` (the sweep's border objects and the `hkpAabbPhantom`s) and the agent2 type of
    /// [`CachingShapePhantom::add_overlapping_collidable`]; each agent2 type the port names is created by
    /// one captured agent vtable, #19 (capsule vs the game's list) by `0xB57254`. Answers (phantoms,
    /// entries, the type → vtable pairs seen).
    fn census(pre: &str, overlaps: &str) -> (usize, usize, std::collections::BTreeMap<u8, u32>) {
        use crate::hkp::broadphase::{Broadphase, Endpoint, Node};
        use crate::hkp::narrowphase::GroupFilter;
        use std::collections::{BTreeMap, BTreeSet, HashMap};
        let hex = |s: &str| u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s}: {e}"));
        let mut fields = [[0u32; 4]; 8];
        let mut nodes = Vec::new();
        let mut axes: [Vec<Endpoint>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for t in pre.lines().filter(|l| !l.starts_with('#')).map(|l| l.split_whitespace().collect::<Vec<_>>()) {
            match t[0] {
                "F" => fields[(hex(t[1]) as usize - 0x20) / 0x10] = [hex(t[2]), hex(t[3]), hex(t[4]), hex(t[5])],
                "N" => {
                    let index: Vec<u16> = t[2..8].iter().map(|s| s.parse().expect("u16")).collect();
                    let h = hex(t[8]);
                    nodes.push(Node { index: index.try_into().expect("6"), handle: (nodes.len() != 0).then_some(h) });
                }
                "E" => axes[t[1].parse::<usize>().expect("axis")].push(Endpoint { value: t[2].parse().expect("v"), node: t[3].parse().expect("n") }),
                k => panic!("pre row {k}"),
            }
        }
        let bp: Broadphase<u32> = Broadphase::from_parts(fields, nodes, axes);
        let mut layer = [0u32; 32];
        let mut info: HashMap<u32, (u8, u32, i32)> = HashMap::new();
        let mut phantoms: Vec<(u32, u32, Vec<(u32, u32)>)> = Vec::new();
        for t in overlaps.lines().filter(|l| !l.starts_with('#')).map(|l| l.split_whitespace().collect::<Vec<_>>()) {
            match t[0] {
                "L" => {
                    for (k, w) in t[1..].iter().enumerate() {
                        layer[k] = hex(w);
                    }
                }
                "H" => {
                    info.insert(hex(t[1]), (t[2].parse().expect("type"), hex(t[3]), t[4].parse().expect("shape type")));
                }
                "P" => phantoms.push((hex(t[1]), hex(t[3]), Vec::new())),
                "C" => phantoms.last_mut().expect("a phantom").2.push((hex(t[1]), hex(t[2]))),
                "O" => {}
                k => panic!("census row {k}"),
            }
        }
        let filter = GroupFilter { layer_table: layer };
        let as_handle = |h: u32| if info[&h].0 == 2 { BroadphaseHandle::Phantom(h as usize) } else { BroadphaseHandle::Entity(h as usize) };
        let (mut entries, mut vt) = (0, BTreeMap::new());
        for (ph, f, captured) in &phantoms {
            let mut p = CachingShapePhantom::new(cap0(), &at(0.0, 0.0, 0.0), *f);
            for (_, other) in bp.requery(*ph) {
                let (_, of, st) = info[&other];
                if filter.is_collision_enabled(of, *f) && st >= 0 {
                    p.add_overlapping_collidable(as_handle(other), st as u8);
                }
            }
            let got: BTreeSet<BroadphaseHandle> = p.collision_details().iter().map(|d| d.collidable).collect();
            let want: BTreeSet<BroadphaseHandle> = captured.iter().map(|(h, _)| as_handle(*h)).collect();
            assert_eq!(got, want, "phantom handle {ph:08X}");
            for (h, agent_vt) in captured {
                let d = p.collision_details().iter().find(|d| d.collidable == as_handle(*h)).expect("entry");
                if let Some(v) = vt.insert(d.agent2_type, *agent_vt) {
                    assert_eq!(v, *agent_vt, "agent2 type {} is made by two vtables", d.agent2_type);
                }
                entries += 1;
            }
        }
        (phantoms.len(), entries, vt)
    }

    #[test]
    fn every_captured_phantoms_cached_agents_are_its_filtered_overlaps() {
        let (n, e, vt) = census(include_str!("gate_data/broadphase/bp_f32_CL_pre.txt"), include_str!("gate_data/character_proxy/phantom_overlaps_CL.txt"));
        assert_eq!((n, e), (1, 2));
        assert_eq!(vt.get(&19), Some(&0x00B5_7254));
        let (n, e, vt) = census(include_str!("gate_data/broadphase/bp_f32_MM_pre.txt"), include_str!("gate_data/character_proxy/phantom_overlaps_MM.txt"));
        assert_eq!((n, e), (41, 92));
        // 86 entries against lists (#19), 4 against convex shapes (#29, types 7 and 12), 2 between two
        // phantoms (#38, capsule against capsule: each phantom holds the other).
        assert_eq!(vt.into_iter().collect::<Vec<_>>(), [(19, 0x00B5_7254), (29, 0x00B5_875C), (38, 0x00B5_7724)]);
    }

    /// The mid-mission capture's world as far as the phantoms' pair reports read it: its broadphase
    /// (`bp_f32_MM_pre.txt`), its group filter's layer table and each node's type and filter info
    /// (`phantom_overlaps_MM.txt`), entities (type 1, and the sweep's six border objects, type 3, which no
    /// row pairs) on a placeholder box, caching phantoms on a placeholder capsule and the 19 car owners'
    /// AABB phantoms as `car_phantom.py overlaps` reads them (`C` rows: the box, the filter and the array
    /// in its captured order), in the world (its reference and `+0xE4`) and with every node's handle in
    /// node order. Answers the world, each node's handle by its captured address and each car's phantom by
    /// its guid; `layer_26` replaces the table's word 26 (a control).
    fn mm_phantom_world(layer_26: Option<u32>) -> (HavokWorld, HashMap<u32, BroadphaseHandle>, HashMap<u32, usize>) {
        use crate::hkp::broadphase::{Broadphase, Endpoint, Node};
        use crate::hkp::entity::{Material, RigidBody, RESPONSE_SIMPLE_CONTACT};
        use crate::hkp::input::{CollisionInput, QualityInputs};
        use crate::hkp::motion::Motion;
        use crate::hkp::narrowphase::GroupFilter;
        use crate::hkp::shape::BoxShape;
        use crate::hkp::world::World;
        let hex = |s: &str| u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s}: {e}"));
        let mut fields = [[0u32; 4]; 8];
        let mut raw: Vec<([u16; 6], u32)> = Vec::new();
        let mut axes: [Vec<Endpoint>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for t in include_str!("gate_data/broadphase/bp_f32_MM_pre.txt").lines().filter(|l| !l.starts_with('#')).map(|l| l.split_whitespace().collect::<Vec<_>>()) {
            match t[0] {
                "F" => fields[(hex(t[1]) as usize - 0x20) / 0x10] = [hex(t[2]), hex(t[3]), hex(t[4]), hex(t[5])],
                "N" => raw.push((t[2..8].iter().map(|s| s.parse().expect("u16")).collect::<Vec<u16>>().try_into().expect("6"), hex(t[8]))),
                "E" => axes[t[1].parse::<usize>().expect("axis")].push(Endpoint { value: t[2].parse().expect("v"), node: t[3].parse().expect("n") }),
                k => panic!("pre row {k}"),
            }
        }
        let mut layer = [0u32; 32];
        let mut info: HashMap<u32, (u8, u32, i32)> = HashMap::new();
        for t in include_str!("gate_data/character_proxy/phantom_overlaps_MM.txt").lines().filter(|l| !l.starts_with('#')).map(|l| l.split_whitespace().collect::<Vec<_>>()) {
            match t[0] {
                "L" => t[1..].iter().enumerate().for_each(|(k, w)| layer[k] = hex(w)),
                "H" => {
                    info.insert(hex(t[1]), (t[2].parse().expect("type"), hex(t[3]), t[4].parse().expect("shape type")));
                }
                _ => {}
            }
        }
        if let Some(w) = layer_26 {
            layer[26] = w;
        }
        let mut cars: HashMap<u32, (u32, Vec<u32>, u32, Vec<u32>)> = HashMap::new();
        for t in include_str!("gate_data/car_phantom/overlaps_MM.tsv").lines().filter(|l| l.starts_with("C\t")).map(|l| l.split('\t').collect::<Vec<_>>()) {
            let list = if t[5] == "-" { Vec::new() } else { t[5].split(',').map(hex).collect() };
            cars.insert(hex(t[2]), (hex(t[1]), t[3].split(',').map(hex).collect(), hex(t[4]), list));
        }
        assert_eq!(cars.len(), 19, "the capture's car phantoms");
        let (mut entities, mut phantoms) = (0usize, 0usize);
        let mut handle: HashMap<u32, BroadphaseHandle> = HashMap::new();
        for &(_, addr) in &raw[1..] {
            let h = if info[&addr].0 == 2 {
                phantoms += 1;
                BroadphaseHandle::Phantom(phantoms - 1)
            } else {
                entities += 1;
                BroadphaseHandle::Entity(entities - 1)
            };
            handle.insert(addr, h);
        }
        let nodes = raw.iter().enumerate().map(|(i, (index, addr))| Node { index: *index, handle: (i != 0).then(|| handle[addr]) }).collect();
        let bp: Broadphase<BroadphaseHandle> = Broadphase::from_parts(fields, nodes, axes);
        let mut w = HavokWorld::new(World::default(), CollisionInput::opening_level(), QualityInputs::opening_level(), GroupFilter { layer_table: layer }, bp);
        let material = Material { response_type: RESPONSE_SIMPLE_CONTACT, friction: 1.0, restitution: 0.0 };
        let placeholder = RootShape::Convex(Convex::Box(BoxShape::new([1.0, 1.0, 1.0, 0.0], 0.0)));
        let mut by_guid = HashMap::new();
        for &(_, addr) in &raw[1..] {
            let (kind, filter, shape_type) = info[&addr];
            match handle[&addr] {
                BroadphaseHandle::Entity(e) => {
                    let body = RigidBody::new(Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material, 2, 0xFFFF);
                    assert_eq!(w.create_entity(body, placeholder.clone(), filter, 1), e, "node {addr:08X}: entity handle (type {kind})");
                }
                BroadphaseHandle::Phantom(p) if shape_type >= 0 => assert_eq!(w.create_phantom(CachingShapePhantom::new(cap0(), &at(0.0, 0.0, 0.0), filter)), p, "node {addr:08X}"),
                BroadphaseHandle::Phantom(p) => {
                    let (guid, bx, f, list) = &cars[&addr];
                    assert_eq!(*f, filter, "car 0x{guid:08X}: the phantom's filter info");
                    let aabb = FloatAabb { min: [0, 1, 2, 3].map(|k| f32::from_bits(bx[k])), max: [4, 5, 6, 7].map(|k| f32::from_bits(bx[k])) };
                    let mut ph = AabbPhantom::new(&aabb, filter);
                    ph.in_world = true;
                    ph.references = 2;
                    ph.overlapping = list.iter().map(|a| handle[a]).collect();
                    assert_eq!(w.create_aabb_phantom(ph), p, "node {addr:08X}");
                    w.world_phantoms.push(p);
                    by_guid.insert(*guid, p);
                }
            }
        }
        (w, handle, by_guid)
    }

    fn box_words(a: &FloatAabb) -> String {
        a.min.iter().chain(&a.max).map(|x| format!("{:08X}", x.to_bits())).collect::<Vec<_>>().join(",")
    }

    /// The overlap array `+0xC0` of the 19 car phantoms of `20261021_chris-jacobs-mid-mission`, kept as the
    /// exe keeps it: the table `gate_data/car_phantom/overlaps_MM.tsv` of the notes repo's
    /// [`vehicle_bodies/gate/car_phantom.py overlaps`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_bodies/gate/car_phantom.py),
    /// which runs setAabb `0x8DE700` (into `0x8FA060`: the broadphase update, removeDuplicates, removePairs
    /// and addPairs through the phantom listener into slots 9 and 7) from the exe's bytes on the capture for
    /// a sequence of boxes per car (the captured box; moved 3 m and 12 m along x and z; lifted 500 m; and
    /// moved, then back), and the toggle `0x4327D0` off then on (removePhantom, removeReference, the create
    /// arm's ctor and addPhantom). The port runs [`HavokWorld::set_aabb_phantom_aabb`] for each box on the
    /// captured world ([`mm_phantom_world`]) and, for `recreate`, [`HavokWorld::remove_phantom`],
    /// [`HavokWorld::release_phantom`], [`AabbPhantom::new`] on the box the exe's create arm made with
    /// filter 0, the filter store and [`HavokWorld::add_phantom`]: after each step the stored box's words
    /// and the array in order are the exe's, bit for bit (and the new phantom's filter and references).
    ///
    /// 228 rows, 103 of them with an array the boxes change. Negative controls (pinned counts): the arrays
    /// started in the broadphase's node order instead of their captured order change 22 rows (the cars
    /// whose captured order is history's); layer 26 paired with every layer (word 26 all ones) changes 83.
    #[test]
    fn the_car_phantoms_overlap_arrays_are_kept_as_the_exe_keeps_them() {
        use super::super::havok_world::NoListener;
        let hex = |s: &str| u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s}: {e}"));
        let rows: Vec<Vec<&str>> = include_str!("gate_data/car_phantom/overlaps_MM.tsv").lines().filter(|l| l.starts_with("R\t")).map(|l| l.split('\t').collect()).collect();
        assert_eq!(rows.len(), 228, "the overlap rows (19 cars, 12 variants)");
        let run = |r: &[&str], node_order: bool, layer_26: Option<u32>| -> Vec<String> {
            let (mut w, handle, by_guid) = mm_phantom_world(layer_26);
            let addr: HashMap<BroadphaseHandle, u32> = handle.iter().map(|(a, h)| (*h, *a)).collect();
            let p = by_guid[&hex(r[1])];
            if node_order {
                let node = |h: &BroadphaseHandle| w.broadphase().id(*h);
                let mut list = w.aabb_phantom(p).overlapping.clone();
                list.sort_by_key(node);
                match &mut w.phantoms[p] {
                    WorldPhantom::Aabb(ph) => ph.overlapping = list,
                    WorldPhantom::CachingShape(_) => unreachable!(),
                }
            }
            let list = |w: &HavokWorld, p: usize| {
                let l: Vec<String> = w.aabb_phantom(p).overlapping.iter().map(|h| format!("{:08X}", addr[h])).collect();
                if l.is_empty() { "-".to_string() } else { l.join(",") }
            };
            if r[2] == "recreate" {
                w.remove_phantom(p, &mut NoListener);
                w.release_phantom(p);
                assert!(w.phantoms.get(p).is_none(), "the off arm deletes the phantom");
                let (bx, _) = r[4].split_once('|').expect("box|array");
                let b: Vec<u32> = bx.split(',').map(hex).collect();
                let aabb = FloatAabb { min: [0, 1, 2, 3].map(|k| f32::from_bits(b[k])), max: [4, 5, 6, 7].map(|k| f32::from_bits(b[k])) };
                let q = w.create_aabb_phantom(AabbPhantom::new(&aabb, 0));
                w.set_phantom_filter_info(q, hex(r[5]));
                assert!(w.add_phantom(q, &mut NoListener), "unlocked: added at once");
                let ph = w.aabb_phantom(q);
                vec![format!("{}|{}", box_words(&ph.aabb), list(&w, q)), format!("{:08X}", ph.collision_filter_info), format!("{:04X}", ph.references)]
            } else {
                r[3].split(';')
                    .map(|bx| {
                        let b: Vec<u32> = bx.split(',').map(hex).collect();
                        let aabb = FloatAabb { min: [0, 1, 2, 3].map(|k| f32::from_bits(b[k])), max: [4, 5, 6, 7].map(|k| f32::from_bits(b[k])) };
                        w.set_aabb_phantom_aabb(p, &aabb, &mut NoListener);
                        format!("{}|{}", box_words(&w.aabb_phantom(p).aabb), list(&w, p))
                    })
                    .collect()
            }
        };
        let want = |r: &[&str]| -> Vec<String> {
            if r[2] == "recreate" {
                vec![r[4].to_string(), r[5].to_string(), r[7].to_string()]
            } else {
                r[4].split(';').map(str::to_string).collect()
            }
        };
        let (mut differ, mut node_order, mut all_layers, mut changed) = (Vec::new(), 0, 0, 0);
        for r in &rows {
            let (got, exe) = (run(r, false, None), want(r));
            if got != exe {
                differ.push(format!("car {} {}: port {got:?}\n  exe {exe:?}", r[1], r[2]));
            }
            if r[2] != "same" && r[2] != "recreate" && exe.iter().any(|s| !s.ends_with(&format!("|{}", rows.iter().find(|q| q[1] == r[1] && q[2] == "same").expect("same")[4].split_once('|').expect("|").1))) {
                changed += 1;
            }
            node_order += usize::from(run(r, true, None) != exe);
            all_layers += usize::from(run(r, false, Some(u32::MAX)) != exe);
        }
        for d in &differ {
            println!("[car-phantom] {d}");
        }
        assert!(differ.is_empty(), "{} of {} rows differ from the exe", differ.len(), rows.len());
        println!("[car-phantom] rows {}, with a changed array {changed}; controls: node order {node_order}, layer 26 against all {all_layers}", rows.len());
        assert_eq!(changed, 103, "rows whose boxes change the array");
        assert_eq!((node_order, all_layers), (22, 83), "rows the controls change");
    }

    /// The shape inputs the AABB phantom's casts hand each member: the table
    /// `gate_data/car_phantom/casts_MM.tsv` of `car_phantom.py casts`, which runs castRay `0x8DE750` and the
    /// closest cast `0x8DE940` from the exe's bytes on each of the 19 car phantoms of
    /// `20261021_chris-jacobs-mid-mission` with its captured array (13 members: terrain cells, other cars'
    /// bodies turned by their motion, static owners), each member's castRayWithCollector `0x8CC2B0` and
    /// castRay `0x8C89B0` hooked to record the call: one request per wheel (enable 0) and one with enable 1
    /// and filterInfo 0x1A, each also with another car's phantom (no shape) put first. The port's member
    /// walk ([`crate::hkp::raycast::aabb_phantom_members`], which both casts run) visits the same members
    /// in the same order with the same ten words (from, to, filterInfo, and the world group filter's `+0x10`
    /// exactly when the enable byte is set), bit for bit, for both of the exe's casts.
    ///
    /// Negative controls (pinned counts): every member's translation one ulp up changes all 194 rows; the
    /// array walked from the last member changes 94;
    /// the phantom in no world makes each of the 38 enable rows an error naming `0x8DE7A2`. The closest
    /// cast's root and normal turn (`0x8DEAD3`, `0x88EB30`) are not reached here: the hooks answer no hit.
    #[test]
    fn the_aabb_phantoms_casts_hand_each_member_the_exes_shape_input() {
        use crate::hkp::narrowphase::GroupFilter;
        use crate::hkp::raycast::{aabb_phantom_members, Collidable, ShapeRayFilter, WorldRayCastInput, NO_KEY};
        let hex = |s: &str| u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s}: {e}"));
        let table = include_str!("gate_data/car_phantom/casts_MM.tsv");
        let mut members: HashMap<u32, (u32, [f32; 16])> = HashMap::new();
        for t in table.lines().filter(|l| l.starts_with("M\t")).map(|l| l.split('\t').collect::<Vec<_>>()) {
            let m: Vec<u32> = t[3].split(',').map(hex).collect();
            members.insert(hex(t[1]), (hex(t[2]), std::array::from_fn(|k| f32::from_bits(m[k]))));
        }
        assert_eq!(members.len(), 13, "the members (12 entities and one car phantom)");
        let rows: Vec<Vec<&str>> = table.lines().filter(|l| l.starts_with("R\t")).map(|l| l.split('\t').collect()).collect();
        assert_eq!(rows.len(), 194, "the cast rows");
        let filter = GroupFilter { layer_table: [0; 32] };
        let shape = cap0();
        // The exe's pointer to the world group filter's +0x10 (world +0x70 = 0x1FFFF700).
        const FILTER_10: u32 = 0x1FFF_F710;
        let walk = |r: &[&str], nudge: bool, reverse: bool, in_world: bool| -> Result<String, String> {
            let w: Vec<u32> = r[4].split(',').map(hex).collect();
            let input = WorldRayCastInput {
                from: [0, 1, 2, 3].map(|k| f32::from_bits(w[k])),
                to: [4, 5, 6, 7].map(|k| f32::from_bits(w[k])),
                enable_shape_collection_filter: w[8] != 0,
                filter_info: w[9],
            };
            let mut array: Vec<u32> = r[3].split(',').map(hex).collect();
            if reverse {
                array.reverse();
            }
            let mut calls = Vec::new();
            aabb_phantom_members(
                &array,
                &input,
                in_world.then_some(&filter),
                &mut |m| {
                    let (s, mut motion) = members[&m];
                    if nudge {
                        for t in &mut motion[12..15] {
                            *t = f32::from_bits(t.to_bits() + 1);
                        }
                    }
                    Ok(Collidable { shape: (s != 0).then_some(&shape), key: NO_KEY, motion, filter_info: 0 })
                },
                &mut |m, _, si, _| {
                    let f = match si.filter {
                        None => 0,
                        Some(ShapeRayFilter::Group(g)) if std::ptr::eq(g, &filter) => FILTER_10,
                        Some(other) => panic!("a filter {other:?}"),
                    };
                    let words: Vec<String> = si.from.iter().chain(&si.to).map(|x| x.to_bits()).chain([si.filter_info, f]).map(|x| format!("{x:08X}")).collect();
                    calls.push(format!("{m:08X}:{:08X}:{}", members[&m].0, words.join(",")));
                    Ok(())
                },
            )?;
            Ok(if calls.is_empty() { "-".into() } else { calls.join(";") })
        };
        let (mut differ, mut nudged, mut reversed, mut refused, mut enable_rows) = (Vec::new(), 0, 0, 0, 0);
        for r in &rows {
            let got = walk(r, false, false, true).unwrap_or_else(|e| panic!("{e}"));
            for (method, want) in [("0x8DE750", r[5]), ("0x8DE940", r[6])] {
                if got != want {
                    differ.push(format!("car {} request {} {method}: port {got}\n  exe {want}", r[1], r[2]));
                }
            }
            nudged += usize::from(walk(r, true, false, true).ok().as_deref() != Some(r[5]));
            reversed += usize::from(walk(r, false, true, true).ok().as_deref() != Some(r[5]));
            enable_rows += usize::from(r[4].split(',').nth(8) == Some("00000001"));
            refused += usize::from(walk(r, false, false, false).is_err_and(|e| e.contains("0x8DE7A2")));
        }
        for d in differ.iter().take(8) {
            println!("[car-phantom-cast] {d}");
        }
        assert!(differ.is_empty(), "{} of {} calls differ from the exe", differ.len(), 2 * rows.len());
        println!("[car-phantom-cast] rows {}; controls: translation +1 ulp {nudged}, reversed {reversed}, out of the world {refused} of {enable_rows} enable rows", rows.len());
        assert_eq!((nudged, reversed, refused, enable_rows), (194, 94, 38, 38), "rows the controls change");
    }

    /// The casts past the member walk, run (an execution test, not an exe gate: no capture holds the members'
    /// shapes): a world's AABB phantom holding another AABB phantom (no shape, passed by) and a unit box
    /// turned 90° about z, a ray straight down onto it. [`HavokWorld`]'s [`super::super::havok_world::WorldAabbPhantomCast`]
    /// hands the box's hit to the collector with the box as its root (`0x8DE750`'s collector wiring), and
    /// the closest cast `0x8DE940` sets the root and turns the box-local normal (its local +x face) by the
    /// box's motion to the world's +y (`0x88EB30`); both find the top face at the same fraction.
    #[test]
    fn the_aabb_phantoms_casts_run_to_the_collector_and_the_closest_output() {
        use crate::hkp::entity::{Material, RigidBody, RESPONSE_SIMPLE_CONTACT};
        use crate::hkp::havok_world::WorldAabbPhantomCast;
        use crate::hkp::input::{CollisionInput, QualityInputs};
        use crate::hkp::motion::Motion;
        use crate::hkp::narrowphase::{GroupFilter, OPENING_LEVEL_LAYER_TABLE};
        use crate::hkp::raycast::{aabb_phantom_cast_ray_closest, ClosestRayHit, PhantomRayCast, RayOutput, WorldRayCastInput};
        use crate::hkp::shape::BoxShape;
        use crate::hkp::world::World;
        let bp = crate::hkp::broadphase::Broadphase::opening_level();
        let mut w = HavokWorld::new(World::default(), CollisionInput::opening_level(), QualityInputs::opening_level(), GroupFilter { layer_table: OPENING_LEVEL_LAYER_TABLE }, bp);
        let material = Material { response_type: RESPONSE_SIMPLE_CONTACT, friction: 1.0, restitution: 0.0 };
        let body = RigidBody::new(Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material, 2, 0xFFFF);
        let e = w.create_entity(body, RootShape::Convex(Convex::Box(BoxShape::new([1.0, 1.0, 1.0, 0.0], 0.0))), 0x1, 1);
        let m = w.motion_mut(e);
        m.rotation = [[0.0, 1.0, 0.0, 0.0], [-1.0, 0.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];
        m.translation = [0.0, 0.0, 0.0, 0.0];
        let unit = FloatAabb { min: [-8.0, -8.0, -8.0, 0.0], max: [8.0, 8.0, 8.0, 0.0] };
        let other = w.create_aabb_phantom(AabbPhantom::new(&unit, 0x1A));
        let mut ph = AabbPhantom::new(&unit, 0x1A);
        ph.in_world = true;
        ph.overlapping = vec![BroadphaseHandle::Phantom(other), BroadphaseHandle::Entity(e)];
        let p = w.create_aabb_phantom(ph);
        let input = WorldRayCastInput { from: [0.0, 5.0, 0.0, 0.0], to: [0.0, -5.0, 0.0, 0.0], enable_shape_collection_filter: false, filter_info: 0 };
        let mut c = ClosestRayHit::new();
        WorldAabbPhantomCast { world: &w, phantom: p }.cast_ray(&input, &mut c).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(c.hit.root, Some(BroadphaseHandle::Entity(e)), "the box's hit, rooted at the box");
        assert!((c.hit.hit_fraction - 0.4).abs() < 1e-6 && c.early_out == c.hit.hit_fraction, "the top face: {:?}", c.hit);
        assert!((c.hit.normal[1] - 1.0).abs() < 1e-6 && c.hit.normal[0].abs() < 1e-6, "the leaf's world normal: {:?}", c.hit.normal);
        let (mut out, mut root) = (RayOutput::new(), None);
        let members = w.aabb_phantom(p).overlapping_collidables().to_vec();
        aabb_phantom_cast_ray_closest(&members, &input, Some(&w.narrowphase.filter), &mut out, &mut root, &mut |h| Ok(w.collidable(h))).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(root, Some(BroadphaseHandle::Entity(e)), "the closest cast's root");
        assert_eq!(out.hit_fraction.to_bits(), c.hit.hit_fraction.to_bits(), "both casts find the same fraction");
        assert!((out.normal[1] - 1.0).abs() < 1e-6 && out.normal[0].abs() < 1e-6 && out.normal[3] == 0.0, "the box-local +x normal turned to the world's +y: {:?}", out.normal);
    }

    /// setTransform takes every word of the transform into the motion state and keeps its
    /// quaternion; in a world it answers the box at the new transform with F(0.1·0.5), the box
    /// calcAabb gives there.
    #[test]
    fn set_transform_takes_the_words_and_answers_the_box_in_a_world() {
        let mut p = CachingShapePhantom::new(cap0(), &at(0.0, 0.0, 0.0), 0x15);
        let q = p.motion.quaternion;
        let (c, s) = (0.6f32, 0.8f32);
        let t: Transform = [c, 0.0, -s, 0.0, 0.0, 1.0, 0.0, 0.0, s, 0.0, c, 0.0, 5.0, 6.0, 7.0, 1.0];
        assert_eq!(p.set_transform(&t, 0.1), None);
        assert_eq!(p.motion.transform(), t);
        assert_eq!(p.motion.quaternion, q);
        p.in_world = true;
        let b = p.set_transform(&at(1.0, 2.0, 3.0), 0.1).expect("in a world");
        let calc = p.calc_aabb(0.1);
        assert_eq!((b.min, b.max), (calc.min, calc.max));
        let want = p.shape.get_aabb(&at(1.0, 2.0, 3.0), st(ld(0.1) * HALF));
        assert_eq!((b.min, b.max), (want.min, want.max));
    }

    /// Out of a world setPosition only moves the phantom; in one it answers the box at the moved
    /// motion state with the tolerance F(F(0.1·0.5) + extra).
    #[test]
    fn set_position_moves_the_translation_and_answers_the_box_in_a_world() {
        let mut p = CachingShapePhantom::new(cap0(), &at(0.0, 0.0, 0.0), 0x15);
        assert_eq!(p.set_position([3794.04, 450.81, -3911.03, 0.0], 0.1, 2.15), None);
        assert_eq!(p.motion.translation, [3794.04, 450.81, -3911.03, 0.0]);
        p.in_world = true;
        let b = p.set_position([10.0, 20.0, 30.0, 0.0], 0.1, 2.15).expect("in a world");
        let tol = st(ld(st(ld(0.1) * HALF)) + ld(2.15));
        let want = p.shape.get_aabb(&at(10.0, 20.0, 30.0), tol);
        assert_eq!((b.min, b.max), (want.min, want.max));
    }
}

#[cfg(test)]
mod fn_vectors {
    use super::*;
    use crate::hkp::shape::{CapsuleShape, Convex};
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// `0x8E7860` (`FUN_008e7860`), `setPosition` of a phantom out of a world: the four words of the position at `+0xD0`..`+0xDC`,
    /// and no other byte of the object changes (the exe returns at `0x8E7898` with `[this+8]` zero). The port's item is
    /// `set_position`, whose in-world part (the AABB set `0x8FA060` on a broadphase, and the shape's virtual box) is not run by
    /// these rows. The object's other bytes are compared as the exe leaves them.
    #[test]
    fn fn_008e7860_set_position_out_of_world() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/008e7860.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x008e7860"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(!v.cases.is_empty());
        let word = |b: &[u8], o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        let shape = RootShape::Convex(Convex::Capsule(CapsuleShape { radius: 0.4, vertex_a: [0.0, 1.4, 0.0, 0.4], vertex_b: [0.0, 0.4, 0.0, 0.4] }));
        let identity: Transform = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            // inputs: [0] = the object block (0x100), [1] = the position, [2] = the extra tolerance; outputs: [0] = the object block
            let (before, after) = (&c.inputs[0], &c.outputs[0]);
            let pos: Vec4 = std::array::from_fn(|k| f32::from_bits(word(&c.inputs[1], 4 * k)));
            let extra = f32::from_bits(word(&c.inputs[2], 0));
            let mut p = CachingShapePhantom::new(shape.clone(), &identity, 0x15);
            assert_eq!(p.set_position(pos, 0.1, extra), None, "case {} out of a world", c.index);
            assert_eq!(p.motion.translation.map(f32::to_bits), pos.map(f32::to_bits), "case {} the port's translation", c.index);
            for k in 0..4 {
                assert_eq!(word(after, 0xD0 + 4 * k), pos[k].to_bits(), "case {} translation word {k}", c.index);
            }
            assert!((0..after.len()).filter(|o| !(0xD0..0xE0).contains(o)).all(|o| after[o] == before[o]), "case {} the other bytes change", c.index);
        }
    }
}

/// The tests of the phantom listener functions the infill job `proxy1` added to this file.
#[cfg(test)]
mod fn_vectors_proxy1 {
    use super::*;
    use crate::hkp::shape::{CapsuleShape, Convex};
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn phantom() -> CachingShapePhantom {
        let shape = RootShape::Convex(Convex::Capsule(CapsuleShape { radius: 0.4, vertex_a: [0.0, 1.4, 0.0, 0.4], vertex_b: [0.0, 0.4, 0.0, 0.4] }));
        let identity: Transform = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        CachingShapePhantom::new(shape, &identity, 0)
    }

    fn load(text: &'static str, function: &str) -> Vec<Case> {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
        }
        v.cases
    }

    /// Every word of `got` equals the same word of `want`.
    fn same_words(got: &[u8], want: &[u8], what: &str, case: u32) {
        assert_eq!(got.len(), want.len(), "case {case} {what} length");
        for o in (0..want.len()).step_by(4) {
            assert_eq!(word(got, o), word(want, o), "case {case} {what} word at {o:#x}");
        }
    }

    /// `0x8F9E00` (`FUN_008f9e00`), `add_phantom_listener`: the `this` block comes out as it went in but for the count word
    /// `+0x90`, and the array holds the port's entries then the rest of the buffer as it was, every word compared. The grow
    /// branch (count equal to the capacity word's low 30 bits, `0x88CF20`) is not in the rows.
    #[test]
    fn fn_008f9e00_add_phantom_listener() {
        add_rows(include_str!("../../tests/fn_vectors/008f9e00.vec"), "0x008f9e00");
    }

    /// `0x42CDF0` (slot `0x245DA4C`, native body `0x409350`), the character proxy's phantom add: the same append with
    /// the phantom in `eax`.
    #[test]
    fn fn_0042cdf0_add_phantom_listener() {
        add_rows(include_str!("../../tests/fn_vectors/0042cdf0.vec"), "0x0042cdf0");
    }

    /// `0x42CE30`, the character proxy's phantom remove: the phantom in `eax`, the listener in `edi`, on the `+0x8C` array.
    #[test]
    fn fn_0042ce30_remove_phantom_listener() {
        remove_rows(include_str!("../../tests/fn_vectors/0042ce30.vec"), "0x0042ce30", 0x90, CachingShapePhantom::remove_phantom_listener, |p| &mut p.phantom_listeners);
    }

    fn add_rows(text: &'static str, function: &str) {
        let (mut flagged, mut last) = (0, 0);
        for c in load(text, function) {
            // inputs: [0] = the phantom block (0xA0), [1] = the listener, [2] = the array buffer (64); outputs: [0], [2] as inputs
            let (this, arr) = (&c.inputs[0], &c.inputs[2]);
            let count = word(this, 0x90) as usize;
            let mut p = phantom();
            p.phantom_listeners = (0..count).map(|k| word(arr, 4 * k)).collect();
            p.add_phantom_listener(word(&c.inputs[1], 0));
            let mut want_this = this.clone();
            want_this[0x90..0x94].copy_from_slice(&(p.phantom_listeners.len() as u32).to_le_bytes());
            same_words(&c.outputs[0], &want_this, "this", c.index);
            let mut want_arr = arr.clone();
            for (k, l) in p.phantom_listeners.iter().enumerate() {
                want_arr[4 * k..4 * k + 4].copy_from_slice(&l.to_le_bytes());
            }
            same_words(&c.outputs[1], &want_arr, "array", c.index);
            flagged += usize::from(word(this, 0x94) & 0xC000_0000 != 0);
            last += usize::from(count == 15);
        }
        assert!(flagged > 0 && last > 0, "rows with the capacity flag bits {flagged}, with the last free slot {last}");
    }

    /// The removal rows `0x8F9D40` and `0x8F9DA0` share: `count_at` is the count word, the array sits 4 bytes into its buffer. Every
    /// word of the block and the buffer is compared. An absent listener leaves the first entry in the word before the array (the
    /// exe writes `data[-1] = data[0]`), which the port has no place for: that word is checked against the exe's rule on its own.
    /// A count of 0 goes to -1 in the exe, which a `Vec` does not hold; the port stays empty and the exe's word is checked.
    fn remove_rows(text: &'static str, function: &str, count_at: usize, remove: fn(&mut CachingShapePhantom, u32), list: fn(&mut CachingShapePhantom) -> &mut Vec<u32>) {
        let (mut found, mut absent, mut empty, mut last) = (0, 0, 0, 0);
        for c in load(text, function) {
            // inputs: [0] = the phantom block (0xA0), [1] = the listener, [2] = the buffer (0x24; the array at +4)
            let (this, arr) = (&c.inputs[0], &c.inputs[2]);
            let count = word(this, count_at) as usize;
            let listener = word(&c.inputs[1], 0);
            let entries: Vec<u32> = (0..count).map(|k| word(arr, 4 + 4 * k)).collect();
            let mut p = phantom();
            *list(&mut p) = entries.clone();
            remove(&mut p, listener);
            let kept = list(&mut p).clone();
            let mut want_this = this.clone();
            let mut want_arr = arr.clone();
            if count == 0 {
                assert!(kept.is_empty());
                want_this[count_at..count_at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
                empty += 1;
            } else {
                want_this[count_at..count_at + 4].copy_from_slice(&(kept.len() as u32).to_le_bytes());
                for (k, l) in kept.iter().enumerate() {
                    want_arr[4 + 4 * k..8 + 4 * k].copy_from_slice(&l.to_le_bytes());
                }
                if entries.contains(&listener) {
                    found += 1;
                    last += usize::from(entries.last() == Some(&listener));
                } else {
                    absent += 1;
                    want_arr[0..4].copy_from_slice(&entries[0].to_le_bytes());
                }
            }
            same_words(&c.outputs[0], &want_this, "this", c.index);
            same_words(&c.outputs[1], &want_arr, "buffer", c.index);
        }
        assert!(found > 0 && absent > 0 && empty > 0 && last > 0, "rows: found {found}, absent {absent}, empty {empty}, at the last place {last}");
    }

    /// `0x8F9D40` (`FUN_008f9d40`), `remove_phantom_listener`, on the `+0x8C` array.
    #[test]
    fn fn_008f9d40_remove_phantom_listener() {
        remove_rows(include_str!("../../tests/fn_vectors/008f9d40.vec"), "0x008f9d40", 0x90, CachingShapePhantom::remove_phantom_listener, |p| &mut p.phantom_listeners);
    }

    /// `0x8F9DA0` (`FUN_008f9da0`), `remove_overlap_listener`, on the `+0x80` array (count word `+0x84`).
    #[test]
    fn fn_008f9da0_remove_overlap_listener() {
        remove_rows(include_str!("../../tests/fn_vectors/008f9da0.vec"), "0x008f9da0", 0x84, CachingShapePhantom::remove_overlap_listener, |p| &mut p.overlap_listeners);
    }

    /// `0x8F9C40` (`FUN_008f9c40`), `phantom_deleted`: the listeners the port calls are the ones the exe called. Listener `k` is
    /// the object at entry `k` of the array; the exe's call appends to its `+0x8C` array through `0x8F9E00`, so its count word is
    /// the number of calls it got and the shared array's first word is the phantom's address once any call ran. The order of
    /// the calls is not observable through these captures (the port goes last to first, as the loop reads).
    #[test]
    fn fn_008f9c40_phantom_deleted() {
        let (mut skipped, mut called, mut none) = (0, 0, 0);
        for c in load(include_str!("../../tests/fn_vectors/008f9c40.vec"), "0x008f9c40") {
            // inputs: [0] = the phantom block, [1] = the entries (16), [2..6] = the four listener blocks (0xA0), [6] = vtable, [7] = shared array
            let (this, ents) = (&c.inputs[0], &c.inputs[1]);
            let count = word(this, 0x90) as usize;
            let mut p = phantom();
            p.phantom_listeners = (0..count).map(|k| word(ents, 4 * k)).collect();
            let mut calls = Vec::new();
            p.phantom_deleted(|l| calls.push(l));
            for k in 0..4 {
                let got = calls.iter().filter(|l| word(ents, 4 * k) == **l).count() as u32;
                let mut want = c.inputs[2 + k].clone();
                want[0x90..0x94].copy_from_slice(&got.to_le_bytes());
                same_words(&c.outputs[k], &want, &format!("listener {k}"), c.index);
                called += got as usize;
            }
            skipped += (0..count).filter(|k| word(ents, 4 * k) == 0).count();
            let any = !calls.is_empty();
            none += usize::from(!any);
            if any {
                assert_ne!(word(&c.outputs[4], 0), word(&c.inputs[7], 0), "case {} the call wrote the phantom's address to the shared array's first word", c.index);
            } else {
                assert_eq!(word(&c.outputs[4], 0), word(&c.inputs[7], 0), "case {} no call, the first word stays", c.index);
            }
            same_words(&c.outputs[4][4..], &c.inputs[7][4..], "shared array after word 0", c.index);
            // the listeners the port was called for are in the array's order, last to first
            let order: Vec<u32> = p.phantom_listeners.iter().rev().copied().filter(|l| *l != 0).collect();
            assert_eq!(calls, order, "case {} the port's order", c.index);
        }
        assert!(skipped > 0 && called > 0 && none > 0, "rows: null entries skipped {skipped}, calls {called}, rows with none {none}");
    }
}

/// The tests of the phantom broadcasts and their tail, added by the infill job `proxy2`.
///
/// The tail `0x8F9BC0` enters a SecuROM VM body the splice emulator runs through `slots: auto`; the first row of each file that
/// enters it (a count of 1 or more) ends `fault` there (the stub's body differs from the file's bytes), so every file has exactly
/// that one row ending `fault` and no other. The rows that returned are compared word for word.
#[cfg(test)]
mod fn_vectors_proxy2 {
    use super::*;
    use crate::hkp::shape::{CapsuleShape, Convex};
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn phantom() -> CachingShapePhantom {
        let shape = RootShape::Convex(Convex::Capsule(CapsuleShape { radius: 0.4, vertex_a: [0.0, 1.4, 0.0, 0.4], vertex_b: [0.0, 0.4, 0.0, 0.4] }));
        let identity: Transform = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        CachingShapePhantom::new(shape, &identity, 0)
    }

    /// The rows that returned, and the index of the one `fault` row, which must be the first row whose count word (`count_in`
    /// of the first input) is 1 or more.
    fn load(text: &'static str, function: &str, count_at: usize) -> Vec<Case> {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let first_vm = v.cases.iter().find(|c| word(&c.inputs[0], count_at) >= 1).map(|c| c.index);
        let faults: Vec<u32> = v.cases.iter().filter(|c| c.end == End::Fault).map(|c| c.index).collect();
        assert_eq!(faults.len(), 1, "one fault row");
        assert_eq!(Some(faults[0]), first_vm, "the fault row is the first that enters the VM");
        let rows: Vec<Case> = v.cases.into_iter().filter(|c| c.end != End::Fault).collect();
        for c in &rows {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
        }
        assert!(rows.len() > 20);
        rows
    }

    fn same_words(got: &[u8], want: &[u8], what: &str, case: u32) {
        assert_eq!(got.len(), want.len(), "case {case} {what} length");
        for o in (0..want.len()).step_by(4) {
            assert_eq!(word(got, o), word(want, o), "case {case} {what} word at {o:#x}");
        }
    }

    /// The buffer the exe's tail leaves: the null entries removed from the last index to the first, each removal moving the later
    /// words of the buffer down one place (the last word stays) and dropping the count. Returns the count.
    fn shifted(buf: &mut [u32], mut count: usize) -> usize {
        let mut i = count;
        while i > 0 {
            i -= 1;
            if buf[i] == 0 {
                for j in i..count - 1 {
                    buf[j] = buf[j + 1];
                }
                count -= 1;
            }
        }
        count
    }

    /// `0x8F9BC0` (`FUN_008f9bc0`), the tail: the count word and the entries, every word of the buffer compared, the words after the
    /// new count against the shifted values.
    #[test]
    fn fn_008f9bc0_remove_null_listeners() {
        let (mut removed, mut kept_all, mut empty) = (0, 0, 0);
        for c in load(include_str!("../../tests/fn_vectors/008f9bc0.vec"), "0x008f9bc0", 4) {
            // inputs: [0] = the array header (12), [1] = the 8 entries
            let (arr, ents) = (&c.inputs[0], &c.inputs[1]);
            let count = word(arr, 4) as usize;
            let words: Vec<u32> = (0..8).map(|k| word(ents, 4 * k)).collect();
            let mut p = phantom();
            p.phantom_listeners = words[..count].to_vec();
            p.remove_null_listeners();
            let mut buf = words.clone();
            let n = shifted(&mut buf, count);
            assert_eq!(p.phantom_listeners.len(), n, "case {} count", c.index);
            assert_eq!(&p.phantom_listeners[..], &buf[..n], "case {} entries", c.index);
            let mut want_arr = arr.clone();
            want_arr[4..8].copy_from_slice(&(p.phantom_listeners.len() as u32).to_le_bytes());
            let mut want_ents = ents.clone();
            for (k, w) in buf.iter().enumerate() {
                want_ents[4 * k..4 * k + 4].copy_from_slice(&w.to_le_bytes());
            }
            same_words(&c.outputs[0], &want_arr, "header", c.index);
            same_words(&c.outputs[1], &want_ents, "entries", c.index);
            removed += usize::from(n < count);
            kept_all += usize::from(n == count && count > 0);
            empty += usize::from(count == 0);
        }
        assert!(removed > 10 && kept_all > 0 && empty > 0, "rows: removing {removed}, none to remove {kept_all}, empty {empty}");
    }

    /// The three broadcasts: the listeners the port calls are the ones the exe called (each one's own slot appends the phantom to
    /// its `+0x8C` array through `0x8F9E00`, so its count word is the number of calls it got), the shared array's first word is the
    /// phantom's address once any call ran, and the phantom's own array comes out as the tail leaves it.
    fn broadcast_rows(text: &'static str, function: &str, run: fn(&mut CachingShapePhantom, &mut Vec<u32>)) {
        let (mut skipped, mut called, mut none, mut compacted) = (0, 0, 0, 0);
        for c in load(text, function, 0x90) {
            // inputs: [0] = the phantom block (0xA0), [1] = the entries (32), [2..6] = the four listener blocks, [6] = vtable, [7] = shared array
            let (this, ents) = (&c.inputs[0], &c.inputs[1]);
            let count = word(this, 0x90) as usize;
            let words: Vec<u32> = (0..8).map(|k| word(ents, 4 * k)).collect();
            let mut p = phantom();
            p.phantom_listeners = words[..count].to_vec();
            let mut calls = Vec::new();
            run(&mut p, &mut calls);
            for (k, listener) in words.iter().take(4).enumerate() {
                let got = calls.iter().filter(|l| listener == *l).count() as u32;
                let mut want = c.inputs[2 + k].clone();
                // a listener the case nulled has no buffer (and its entry is a null word): nothing was called
                if want.is_empty() {
                    assert_eq!(got, 0, "case {} a null listener was called", c.index);
                } else {
                    want[0x90..0x94].copy_from_slice(&got.to_le_bytes());
                }
                same_words(&c.outputs[k], &want, &format!("listener {k}"), c.index);
                called += got as usize;
            }
            skipped += words[..count].iter().filter(|l| **l == 0).count();
            none += usize::from(calls.is_empty());
            if calls.is_empty() {
                assert_eq!(word(&c.outputs[4], 0), word(&c.inputs[7], 0), "case {} no call, the first word stays", c.index);
            } else {
                assert_ne!(word(&c.outputs[4], 0), word(&c.inputs[7], 0), "case {} the call wrote the phantom's address", c.index);
            }
            same_words(&c.outputs[4][4..], &c.inputs[7][4..], "shared array after word 0", c.index);
            let order: Vec<u32> = words[..count].iter().rev().copied().filter(|l| *l != 0).collect();
            assert_eq!(calls, order, "case {} the order of the calls", c.index);
            let mut buf = words.clone();
            let n = shifted(&mut buf, count);
            assert_eq!(&p.phantom_listeners[..], &buf[..n], "case {} the array after the tail", c.index);
            let mut want_this = this.clone();
            want_this[0x90..0x94].copy_from_slice(&(n as u32).to_le_bytes());
            same_words(&c.outputs[5], &want_this, "this", c.index);
            let mut want_ents = ents.clone();
            for (k, w) in buf.iter().enumerate() {
                want_ents[4 * k..4 * k + 4].copy_from_slice(&w.to_le_bytes());
            }
            same_words(&c.outputs[6], &want_ents, "entries", c.index);
            compacted += usize::from(n < count);
        }
        assert!(skipped > 0 && called > 0 && none > 0 && compacted > 0, "rows: null entries {skipped}, calls {called}, rows with none {none}, compacted {compacted}");
    }

    /// `0x8F9C80` (`FUN_008f9c80`), `removed_from_world`: slot `+8`.
    #[test]
    fn fn_008f9c80_removed_from_world() {
        broadcast_rows(include_str!("../../tests/fn_vectors/008f9c80.vec"), "0x008f9c80", |p, calls| p.removed_from_world(|l| calls.push(l)));
    }

    /// `0x8F9CC0` (`FUN_008f9cc0`), `added_to_world`: slot `+4`.
    #[test]
    fn fn_008f9cc0_added_to_world() {
        broadcast_rows(include_str!("../../tests/fn_vectors/008f9cc0.vec"), "0x008f9cc0", |p, calls| p.added_to_world(|l| calls.push(l)));
    }

    /// `0x8F9D00` (`FUN_008f9d00`), `shape_set`: slot `+0xC`.
    #[test]
    fn fn_008f9d00_shape_set() {
        broadcast_rows(include_str!("../../tests/fn_vectors/008f9d00.vec"), "0x008f9d00", |p, calls| p.shape_set(|l| calls.push(l)));
    }
}
