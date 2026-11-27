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
//! (`+0x8C`) are empty on every captured human phantom (`+0x84` = `+0x90` = 0; README §12); the
//! port holds no listener, so the rejecting branch of the add is not reachable.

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
        CachingShapePhantom { shape, motion, collision_filter_info, in_world: false, collision_details: Vec::new(), references: 1 }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hkp::shape::{CapsuleShape, Convex, SHAPE_CAPSULE, SHAPE_LIST};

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
