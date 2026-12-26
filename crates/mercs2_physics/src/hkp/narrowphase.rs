//! The narrowphase of one island as the pc-v10 executable runs it on the discrete path: the
//! post-integrate child AABBs (`FUN_008EF520`), the agent entries of body pairs the broadphase reports
//! (`FUN_008F70A0` → `FUN_008EB300` → `FUN_00909000`, `FUN_009090C0`; the overlap end `FUN_008F7170`
//! → `FUN_00908DA0`, `FUN_008EB3E0`, `FUN_00909A20`), and the narrowphase job's walk (`FUN_008FDA80`)
//! through the Nn machine `FUN_00909CA0`: command 2 for list vs list (agent3 #9 `FUN_00927710` with
//! `FUN_00926900`, `FUN_009427D0`, `FUN_00928CE0`, `FUN_0090CF30`) and shape vs list (agent3 #8
//! `0x925410`), command 4 for convex vs convex (agent3 #10 under the Nn TIM). Below them: convex vs
//! MOPP (agent3 #3 `FUN_009089A0` with `FUN_00907EF0`), its flipped form (#2, `FUN_0090C140` and the
//! mirror), the 1n machine `FUN_0090C290` over a MOPP's triangles or a list's children, the TIM
//! entries of agent3 #10 ([`super::convex_agent`]), and the game's collision filter (`FUN_006AF040`,
//! `FUN_006AF0D0`, `FUN_006AF110`). The agents are picked by the dispatcher's tables
//! ([`super::dispatch`]). [`Narrowphase`] holds every body's collidable and the collision inputs; the
//! agent entries are each island's track ([`super::island::Island::track`]), which the world
//! ([`super::havok_world::HavokWorld`]) hands to the functions here.
//!
//! Sources: the notes repo's [`docs/reverse_engineer/havok_contact/query_path.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/query_path.md) §1–§4 and §7,
//! `support_and_tim.md` §2–§4 (which correct `query_path.md` §4.4), `convex_convex.md` §1 and §3,
//! `n5/tim.md` (the Nn command 4, the #9 child commands, #8, the top-level flip),
//! `pair_order_and_broadphase.md` §2.5–§3, `step_and_integrate.md` §5 with `s2/fork_aabb.md` A, and the
//! functions read in the asm at the addresses given (the sweep `0x9427D0`..`0x942B7F`, the destroy
//! slots `0x8C3EA0`, `0x925320` → `FUN_0090BCB0`, the 1n commands 2 and 3 `0x90C68B`..`0x90C80D`, the
//! entry lookup `FUN_00908DA0`, the overlap end `FUN_008F7170`, `FUN_008EB3E0`, `FUN_00909A20`, the
//! time-reset walk `FUN_008EB290` → `FUN_00908CE0` → `FUN_0090AAC0`, the filter `FUN_006AF110`, the
//! MOPP and collection getAabb `0xA12520`, `0x725BA0`).
//!
//! Agent3 #9 with a bv-tree on a side (`0x9278AC`..`0x928661` of `FUN_00927710`): bodies reach it as a
//! MOPP child of one list against a MOPP child of another (`tbl[11][11]` = 9), a command-2 child entry
//! with a stream of its own. The queried tree is chosen by [`select_tree`]; that tree is queried once
//! with the other shape's whole AABB (`FUN_00907EF0`), each hit key gets a record
//! ([`hit_record`]), the other side's children are all enumerated (`FUN_00926900`), and from there the
//! list path's sweep, pair sort and merge run. Source:
//! [`bvtree_branch.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/bvtree_branch.md),
//! read again in the listing at the addresses given. No capture holds an entry of this branch (§8
//! there): it is gated against the exe's listings (`bvtree_gate_n8`) and by synthetic scenes.
//!
//! The broadphase (`hkp3AxisSweep`, [`super::broadphase`]) is the world's: an island's collide is the
//! records `FUN_008EF520` wrote after the integrate ([`CollisionBody::update_aabb`]), the broadphase's
//! pairs reported as new and ended overlaps ([`Narrowphase::create_entry`],
//! [`Narrowphase::destroy_entry`]) in the order the pair's two bodies come from it, after the collision
//! filter's pair test (`FUN_008CD7A0` calls `filter->vtbl[+4]` before the listener), then
//! [`Narrowphase::process_entry`] for each entry of the track. The narrowphase reads only the
//! unexpanded child boxes, because the pair's quality is discrete (quality info `+0x10` = 0,
//! `query_path.md` §3.2).

use super::aabb::{quantize, update_aabb, ChildAabb32, EntityAabb, RANK_LIMIT};
use super::agent2::{Agent2Body, Agent2Instance, BRIDGE_ENTRY_COMMAND};
use super::body::{has_alternate_type, ALTERNATE_TYPES};
use super::contact::{ContactPoint, ProcessEntry};
use super::convex_agent::{create, process, remove_points, AgentInput, ConvexAgent, ShapeB};
use super::dispatch::{agent2_record, agent2_type, agent3_record, agent3_type, AGENT_BRIDGE, AGENT_BV_TREE, AGENT_BV_TREE_FLIPPED, AGENT_CONVEX, AGENT_LIST_LIST, AGENT_SHAPE_LIST, FLIP};
use super::entities::Entities;
use super::entity::RESPONSE_SIMPLE_CONTACT;
use super::input::{CollisionInput, ContactMgr, ProcessOutput, QualityInfo, QualityInfos, QualityInputs, COLLISION_QUALITY_TABLE, OUTPUT_NO_TOI_BITS};
use super::motion::Motion;
use super::penetrations::{self, Collector, PenBody, PenInput};
use super::shape::{
    a_inverse_times_b, collection_first_key, collection_next_key, inverse, motion_transform, Aabb, ChildShape, Convex, ConvexShape, ListShape, MoppBvTreeShape, RootShape, Transform, TriangleShape, Vec4, SHAPE_LIST,
    SHAPE_MOPP, SHAPE_TRIANGLE, SHAPE_TRIANGLE_COLLECTION,
};
use super::sort::hoare_quicksort;
use super::x87::{ld, st};
use mercs2_formats::havok::MeshShape;
use mercs2_formats::mopp::query_aabb;

/// `f64 [0xBEA940]` = 0.5: the half tolerance of `FUN_008EF520` (`0x8EF52C`) and of the MOPP query
/// box (`0x908460`).
const HALF: f64 = 0.5;
/// The min.x of the four records `FUN_00927710` appends to each child list (decomp lines 605–622).
const SENTINEL_MIN_X: u32 = 0xFFFF_FFFF;
/// The sweep's pair capacity (`push 0xFFF` before `0x928811`).
const MAX_PAIRS: usize = 0xFFF;
/// The MOPP query's key capacity (`0x1000`, `FUN_009089A0`; `FUN_00927710` pushes the same at
/// `0x9278FB` and `0x92795B`).
const MAX_KEYS: usize = 0x1000;
/// `f32 [0xB12A50]` = −1.0: the time of a new TIM entry (`0x9091D9`, `0x90C5C1`, `0x90D29B`).
const NEW_ENTRY_TIME: f32 = -1.0;
/// `f64 [0xB57F98]` = `0x3FB99999A0000000`: the 1n reset's factor on quality `+0x14` (`0x90CB2C`; the
/// #9 child command 4 the same at `0x90D8FF`..`0x90D924`).
const RESET_FACTOR: f64 = 0.100_000_001_490_116_12;
/// `f32 [0xB11AD8]` = bits `0xFF7FFFEE` (−3.40282e38; bytes `ee ff 7f ff` at file offset `0x711AD8`):
/// the Nn command 4's reset distance (`0x909E66`).
const NN_RESET_DISTANCE_BITS: u32 = 0xFF7F_FFEE;
/// `WpMeshShape16` getCollisionFilterInfo (container slot 4, `0x811D30`): 0 for every key.
const TRIANGLE_COLLISION_FILTER_INFO: u32 = 0;
/// The id a refused point leaves (`0x8D3DA0` answers 0xFFFF).
pub(crate) const NO_ID: u16 = 0xFFFF;
/// The alternate-type bits `FUN_006AF110` tests on each ancestor of cdBodyA, in its order
/// (`0x6AF16C`, `0x6AF174`, `0x6AF17C`, `0x6AF184`): 0x100 a collection, 0x200 a bv-tree, 0x100000 the
/// root's info, 0x200000 accept.
const ALT_COLLECTION: u32 = 8;
const ALT_BV_TREE: u32 = 9;
const ALT_ROOT_INFO: u32 = 20;
const ALT_ACCEPT: u32 = 21;

/// The game's pair filter: Havok's `hkpGroupFilter` layout (`0x100` bytes, type 2) whose pair test is
/// game code. The layer table is `filter + 0x34`, one word per layer (the capture's `0x1FFFF734`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupFilter {
    pub layer_table: [u32; 32],
}

/// The layer table at `filter + 0x34` (`0x1FFFF734`) of the capture
/// `20261103_new-game-first-mission-start`, identical in `20261021_chris-jacobs-flying-winch`
/// (`body_construction.md` §2.2). The game builds it in `FUN_00413310`, whose pair list is not
/// transcribed, so it is the captured words.
pub const OPENING_LEVEL_LAYER_TABLE: [u32; 32] = [
    0xFFFFFFFF, 0x1EB5B36D, 0x14F5B36F, 0x1CF5B36F, 0x18800001, 0x14F5B36F, 0x1CF5B36F, 0x18800001,
    0x2EFDBF6F, 0x2EFDBF6F, 0x10A00301, 0x0EBDBB01, 0x24F5BB6F, 0x1CF5BB6F, 0x08800001, 0x24F5BB6F,
    0x1CF5BB6F, 0x08800001, 0x28F5BB6F, 0x00E00B01, 0x28C5BB6F, 0x2AEDBF6F, 0x02BDB36D, 0xFEFFFFFF,
    0x00000001, 0x28E00B03, 0x0081BB6F, 0x22B76BDB, 0x108124FF, 0x0AB49301, 0x00800001, 0x00800001,
];

impl GroupFilter {
    /// `FUN_006AF040(filter, a, b)`: a shared nonzero system group (bits 16–31) rejects; two nonzero
    /// and different subsystem ids (bits 5–9) reject; otherwise the bit of layer a in the word of
    /// layer b (`query_path.md` §3.6).
    pub fn is_collision_enabled(&self, a: u32, b: u32) -> bool {
        if (b ^ a) & 0xFFFF_0000 == 0 && b & 0xFFFF_0000 != 0 {
            return false;
        }
        let (sb, sa) = ((b >> 5) & 31, (a >> 5) & 31);
        if sb != 0 && sa != 0 && sb != sa {
            return false;
        }
        self.layer_table[(b & 31) as usize] & (1 << (a & 31)) != 0
    }
}

/// One record of `FUN_00926900`'s child list (0x20 bytes): `u32 min[3], key, max[3], w`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListRecord {
    pub min: [u32; 3],
    pub key: u32,
    pub max: [u32; 3],
}

/// A box quantised with the collision input's offsets and scale (min with `+0x20`, max with `+0x30`).
fn quantize_aabb(input: &CollisionInput, min: &Vec4, max: &Vec4) -> ([u32; 3], [u32; 3]) {
    let lo = [0, 1, 2].map(|c| quantize(min[c], input.aabb32_offset_low[c], input.aabb32_scale[c]));
    let hi = [0, 1, 2].map(|c| quantize(max[c], input.aabb32_offset_high[c], input.aabb32_scale[c]));
    (lo, hi)
}

/// An entity's numChildShapeAabbs (u16 `+0x50`) for the root shape `shape`: the list's child count for
/// a list, the value both captures' list bodies hold (NG terrain 1 child, +0x50 = 1; the boat 13, 13),
/// and 0 for a convex shape, the value of the winch capture's bare-hull bodies. The writer of `+0x50`
/// is not read, so the rule is the captures', not the exe's.
pub fn num_child_shape_aabbs(shape: &RootShape) -> u16 {
    match shape {
        RootShape::List(l) => u16::try_from(l.children.len()).unwrap_or_else(|_| panic!("a list of {} children does not fit numChildShapeAabbs (u16 +0x50)", l.children.len())),
        RootShape::Convex(_) => 0,
    }
}

/// The collision side of one rigid body: its entity handle, the shape on its collidable (`+0x00`; `None`
/// for a null shape: the body is in the world and not in the broadphase, so it is in no pair),
/// the collidable's filter info (`+0x1C` of the collidable, entity `+0x2C`) and quality type (`+0x2A`),
/// the entity's numChildShapeAabbs (u16 `+0x50`), its bounding volume data (`+0x30`) and the child
/// records under it (`+0x54`), which only `FUN_008EF520` fills: a non-fixed body's at each step, a
/// fixed body's when the world's single add (`FUN_006AF720`) runs it. A batch-added fixed body's
/// record is invalidated (`FUN_008DA450`: min.x 1 > max.x 0 at `0x8DA78C`/`0x8DA793`, as the captured
/// terrain body's is), so `FUN_00926900` does not take its cached path (`0x926951`); such a body holds
/// neither here. And its collisionEntries (`+0x4C`).
#[derive(Clone, Debug, PartialEq)]
pub struct CollisionBody {
    pub body: usize,
    pub shape: Option<RootShape>,
    pub collision_filter_info: u32,
    pub quality_type: u16,
    /// Entity `+0x50` numChildShapeAabbs, the count `FUN_008EF520` branches on (`0x8EF564`) and ranks
    /// (`0x8F11F2`): a list body's child count in both captures (NG terrain `0x1EC16A00`: 1, the
    /// boat: 13), 0 on a bare convex body (WI `0x1D2A8600`, `0x1D3D8E00`).
    pub num_child_shape_aabbs: u16,
    /// Entity `+0x30`..`+0x4F`: `None` is the record the world-object constructor `FUN_008DCAB0`
    /// leaves (through `0x8A9080`: `[+0x30]` = 1 and `[+0x40]` = 0 at `0x8A9091`, min.x above max.x,
    /// the other words unwritten), which `FUN_008EF520` replaces. The batch add (`0x8DA78C`,
    /// `0x8DA793`), `FUN_008DD7D0` and the removal's reset `0x8EF4F0` write the same two words over a
    /// record ([`EntityAabb::invalidate`]).
    pub entity_aabb: Option<EntityAabb>,
    pub child_aabbs: Option<Vec<ChildAabb32>>,
    /// `+0x4C` collisionEntries {agent entry, partner}: pushed by `FUN_009090C0` (A's list gets
    /// {e, B}, then B's {e, A}), swap-removed by `FUN_00909A20` (`0x909A80`..`0x909AB7`), searched by
    /// `FUN_00908DA0`. The entry by its id, the partner by entity handle.
    pub(crate) collision_entries: Vec<(u64, usize)>,
}

impl CollisionBody {
    /// A body with no child records yet, its numChildShapeAabbs by [`num_child_shape_aabbs`] (0 without a shape).
    pub fn new(body: usize, shape: impl Into<Option<RootShape>>, collision_filter_info: u32, quality_type: u16) -> CollisionBody {
        let shape = shape.into();
        let n = shape.as_ref().map_or(0, num_child_shape_aabbs);
        CollisionBody { body, shape, collision_filter_info, quality_type, num_child_shape_aabbs: n, entity_aabb: None, child_aabbs: None, collision_entries: Vec::new() }
    }

    /// The shape of a body in a pair. Only the broadphase makes pairs, and a body without a shape is never
    /// in it (`0x6AF73A`, `0x8DA736`).
    pub fn pair_shape(&self) -> &RootShape {
        self.shape.as_ref().unwrap_or_else(|| panic!("entity {} has no shape and is in a pair; the broadphase never held it", self.body))
    }

    /// `FUN_008EF520` for this body after its integration ([`update_aabb`]): the entity record, and on
    /// the child path the child records.
    ///
    /// `FUN_008EF520` reads the shape's vtable with no null test (`0x8EF56D`), and the island jobs hand it every
    /// entity of their island (`0x90039E`, `0x8FD717`, `0x92CCCF`): the exe faults on a body without a shape in
    /// an island that is stepped. Construction gives such a body only mass 0 (`0x418539`), whose island is the
    /// fixed one, which no job runs. Here such a body gets no record and one line.
    pub fn update_aabb(&mut self, input: &CollisionInput, motion: &Motion) {
        let Some(shape) = &self.shape else {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| eprintln!("[havok] 0x008EF520 (0x8EF56D): entity {} has no shape in an island that is stepped; the exe faults here, the body gets no box", self.body));
            return;
        };
        let u = update_aabb(input, shape, self.num_child_shape_aabbs, motion);
        self.entity_aabb = Some(u.entity);
        if let Some(children) = u.children {
            self.child_aabbs = Some(children);
        }
    }
}

/// The Hoare quicksort ([`hoare_quicksort`]) on an unsigned u32 key, as the exe has it twice:
/// `FUN_008F21A0(pairs, lo, hi, _)`, `FUN_008EF520`'s rank sort of {min.x, index} pairs
/// (`0x8F21B2`..`0x8F223C`), and `FUN_00928B00(records, lo, hi, _)`, `FUN_00926900`'s sort of its
/// 0x20-byte records by min.x (`+0x00`). `FUN_00928B00` copies the pivot record to `esp + 0x40` at
/// `0x928B40`..`0x928B69` and reloads its key after each swap (`0x928C8E`); i from lo while key[i] <
/// pivot (`0x928B77`/`0x928B86`: `jae`/`jb`), j from hi while pivot < key[j] (`0x928B95`/`0x928BA6`);
/// j < i (signed, `0x928BB0`) ends the pass; i = j swaps nothing (`je 0x928C92`); repeated while i ≤ j
/// (`0x928CA2`); recursion on (lo, j) when lo < j (`0x928CAD`), then the loop on (i, hi) when i < hi
/// (`0x928CC3`). `FUN_00928B00`'s instruction at `0x928B2E` is a SecuROM split (`jmp [0x02450054]`,
/// splice row 2044): the emulated stub runs the stolen `mov dword [esp + 0x1C], 2` (the count of the
/// pivot copy's two 16-byte halves) and resumes at `0x928B36`.
fn quicksort_by_u32_key<T: Clone>(items: &mut [T], key: impl Fn(&T) -> u32, lo: i32, hi: i32) {
    hoare_quicksort(items, &|a: &T, b: &T| key(a) < key(b), lo, hi);
}

/// A TIM entry of agent3 #10: its time and separating normal (`+0x0C`/`+0x10` in a child stream,
/// `+0x18`/`+0x20` at top level) and the agent's data.
#[derive(Clone, Debug, PartialEq)]
struct Tim {
    time: f32,
    sep: Vec4,
    agent: ConvexAgent,
}

impl Tim {
    /// A new TIM entry: time −1.0, sep (+0, +0, +0, +0) (`0x9091D9`..`0x9091F3`, `0x90C5BD`..`0x90C5D9`,
    /// `0x90D29B`..), the agent's create.
    fn new(agent: ConvexAgent) -> Tim {
        Tim { time: NEW_ENTRY_TIME, sep: [0.0; 4], agent }
    }

    /// The world-time reset of a TIM entry's time (`0x908D35`..`0x908D5B` at top level,
    /// `0x90AB42`..`0x90AB60` in a stream): the new end when it equals the old end (`fucompp; test ah,
    /// 0x44; jp`), −1.0 otherwise.
    fn shift_time(&mut self, old_end: f32, new_end: f32) {
        self.time = if self.time == old_end { new_end } else { NEW_ENTRY_TIME };
    }

    /// The invalidation of a TIM entry (`0x90AA53`..`0x90AA68` in a stream, `0x908C9E`..`0x908CB8` at top level):
    /// time −1.0, sep zero; the manifold and the GSK cache stay.
    fn invalidate(&mut self) {
        (self.time, self.sep) = (NEW_ENTRY_TIME, [0.0; 4]);
    }
}

/// The agent of a child entry, in a list-vs-list stream (`FUN_0090CF30`) or a 1n stream
/// (`FUN_0090C290`).
#[derive(Clone, Debug, PartialEq)]
enum Child {
    /// Command 0: the filter rejected the pair (agent3 #0).
    Null,
    /// Command 2, agent3 #3 (convex vs MOPP), or command 3, agent3 #2 (MOPP vs convex, run on
    /// `FUN_0090C140`'s flipped input and mirrored): the 1n stream over the MOPP's triangles.
    BvTree { flipped: bool, stream: Vec<KeyEntry> },
    /// Command 4, agent3 #10 under the TIM.
    Convex(Tim),
    /// Command 2, agent3 #9 on two child cdBodies (`tbl[11][11]`: a MOPP child against a MOPP child;
    /// create `0x925540`, the empty stream of `FUN_0090AC80`): the child's own list-vs-list stream,
    /// run by `FUN_00927710` (`bvtree_branch.md` §7).
    ListList { stream: Vec<ChildEntry> },
}

impl Child {
    /// The entry's command byte.
    fn command(&self) -> u8 {
        match self {
            Child::Null => 0,
            Child::BvTree { flipped, .. } => 2 + u8::from(*flipped),
            Child::Convex(_) => 4,
            Child::ListList { .. } => 2,
        }
    }

    /// The entry's numContactPoints byte (`+2`): agent #10 writes its manifold's; the others leave the
    /// creation's 0.
    fn num_contact_points(&self) -> u8 {
        match self {
            Child::Convex(t) => t.agent.num_contact_points(),
            Child::Null | Child::BvTree { .. } | Child::ListList { .. } => 0,
        }
    }

    /// agent3[type] slot 1: type 0 is `0x8C3EA0` (`ret`); types 2 and 3 are `0x925320` →
    /// `FUN_0090BCB0`, which calls slot 1 of every entry of the stream in stream order
    /// (`0x90BCD7`..`0x90BD56`); type 10 is `0x901360` → `0x901310`, which removes the points. Type 9's
    /// slot 1 is the same `0x925320` over its list-vs-list stream.
    fn destroy(&mut self, mgr: &mut IslandMgr) {
        match self {
            Child::Null => {}
            Child::BvTree { stream, .. } => {
                for e in stream.iter_mut() {
                    e.agent.destroy(mgr);
                }
            }
            Child::Convex(t) => remove_points(&mut t.agent, mgr),
            Child::ListList { stream } => {
                for e in stream.iter_mut() {
                    e.agent.destroy(mgr);
                }
            }
        }
    }

    /// The invalidation walk `0x90A9F0` over a stream entry: commands 4 and 5 invalidate the TIM, commands 2, 3 and
    /// 6 call the agent's slot 0 (types 2, 3, 8 and 9: `0x90A9F0` over the agent's stream), command 0 is skipped.
    fn invalidate_times(&mut self) {
        match self {
            Child::Null => {}
            Child::BvTree { stream, .. } => stream.iter_mut().for_each(|e| e.agent.invalidate_times()),
            Child::Convex(t) => t.invalidate(),
            Child::ListList { stream } => stream.iter_mut().for_each(|e| e.agent.invalidate_times()),
        }
    }

    /// The world-time reset's walk (`FUN_0090AAC0`): commands 2 and 3 forward to the agent's slot 9
    /// (types 2 and 3: `0x907E40` → `FUN_0090AAC0` over the 1n stream), commands 4 and 5 shift the
    /// time (agent3[10]'s slot 9 is 0); command 0 is skipped. Type 9's slot 9 is `0x925D90` →
    /// `FUN_0090AAC0` over its stream.
    fn shift_times(&mut self, old_end: f32, new_end: f32) {
        match self {
            Child::Null => {}
            Child::BvTree { stream, .. } => {
                for e in stream.iter_mut() {
                    e.agent.shift_times(old_end, new_end);
                }
            }
            Child::Convex(t) => t.shift_time(old_end, new_end),
            Child::ListList { stream } => {
                for e in stream.iter_mut() {
                    e.agent.shift_times(old_end, new_end);
                }
            }
        }
    }
}

/// One entry of a 1n stream (`FUN_0090C290`): `+8` keyB and the agent (`+4` keyA is −1).
#[derive(Clone, Debug, PartialEq)]
struct KeyEntry {
    key: u32,
    agent: Child,
}

/// One entry of a list-vs-list stream (`FUN_0090CF30`): `+4` keyA, `+8` keyB and the agent.
#[derive(Clone, Debug, PartialEq)]
struct ChildEntry {
    key_a: u32,
    key_b: u32,
    agent: Child,
}

/// The agent of a top-level entry.
#[derive(Clone, Debug, PartialEq)]
enum TopAgent {
    /// Command 2, agent3 #9: list vs list, the child stream.
    ListList(Vec<ChildEntry>),
    /// Command 2, agent3 #8: a convex shape vs a list, the 1n stream over the list's children.
    ShapeList(Vec<KeyEntry>),
    /// Command 4, agent3 #10 under the Nn TIM.
    Convex(Tim),
    /// Command 6, agent3 #1: the bridge `0x8D20E0` made an agent2 instance for the pair, which the Nn machine's command 6
    /// processes through the instance's slot `+0x18` itself (`0x909CCC`) and the removal cleans up through `0x8D1FC0`.
    Bridge(Agent2Instance),
    /// An agent3 type the port does not run ([`unported_agent`]): the entry is made, the pair makes no
    /// contacts.
    Unported(u8),
}

/// One agent entry of an island's track (`island + 0x58`, 0x80 bytes, `FUN_009090C0`): collA
/// (`+0x10`) and collB (`+0x14`) as entity handles, in the order after the dispatcher's flip; the
/// contact manager (`+0x08`); the quality byte (`+0x0C`); the agent.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentEntry {
    pub(crate) id: u64,
    pub(crate) a: usize,
    pub(crate) b: usize,
    pub(crate) manager: usize,
    quality: u8,
    agent: TopAgent,
}

impl AgentEntry {
    /// collA and collB (`+0x10`, `+0x14`).
    pub fn bodies(&self) -> (usize, usize) {
        (self.a, self.b)
    }

    /// The contact manager (`+0x08`).
    pub fn manager(&self) -> usize {
        self.manager
    }

    /// `0x908C60` on the entry: a command-4 entry takes time −1.0 and a zero separating normal (`+0x18`,
    /// `+0x20`..`+0x2C`; agent3 #10's own slot 0 is null); commands 2 and 6 call the agent's slot 0, which for #8 and
    /// #9 walks the stream (`0x90A9F0`) and for the bridge #1 (`0x8D2030`) calls the instance's slot `+0x24`,
    /// `0x8CE060` (`ret 4`) for #31, #33, #37, #38 and the null object.
    pub(crate) fn invalidate_times(&mut self) {
        match &mut self.agent {
            TopAgent::ListList(children) => children.iter_mut().for_each(|c| c.agent.invalidate_times()),
            TopAgent::ShapeList(stream) => stream.iter_mut().for_each(|k| k.agent.invalidate_times()),
            TopAgent::Convex(t) => t.invalidate(),
            TopAgent::Bridge(_) | TopAgent::Unported(_) => {}
        }
    }
}

/// The contact manager calls of one agent, on the world's bodies and managers: `cd_a` is the entity
/// of the cdBodyA the agent passes to addContactPoint (X of `0x8D3DA0`), `cd_b` the other.
struct IslandMgr<'a> {
    entities: &'a mut Entities,
    manager: usize,
    cd_a: usize,
    cd_b: usize,
}

impl IslandMgr<'_> {
    /// The manager calls of an agent run on `FUN_0090C140`'s flipped input, whose cdBodyA is the
    /// pair's B.
    fn flipped(&mut self) -> IslandMgr<'_> {
        IslandMgr { entities: &mut *self.entities, manager: self.manager, cd_a: self.cd_b, cd_b: self.cd_a }
    }
}

impl ContactMgr for IslandMgr<'_> {
    fn add_contact_point(&mut self, point: &ContactPoint) -> u16 {
        self.entities.add_contact_point(self.manager, self.cd_a, *point).unwrap_or(NO_ID)
    }

    fn remove_contact_point(&mut self, id: u16) {
        self.entities.remove_contact_point(self.manager, id);
    }
}

/// A cdBody's shape (`hkpCdBody` `+0x00`) as the agents see it.
#[derive(Clone, Copy)]
pub(crate) enum CdShape<'a> {
    List(&'a ListShape),
    Mopp(&'a MoppBvTreeShape),
    Convex(&'a Convex),
    Triangle(&'a TriangleShape),
}

impl CdShape<'_> {
    /// `+0x0C` the shape type.
    pub(crate) fn shape_type(&self) -> u8 {
        match self {
            CdShape::List(_) => SHAPE_LIST,
            CdShape::Mopp(_) => SHAPE_MOPP,
            CdShape::Convex(c) => c.shape_type(),
            CdShape::Triangle(_) => SHAPE_TRIANGLE,
        }
    }

    pub(crate) fn of_root(s: &RootShape) -> CdShape<'_> {
        match s {
            RootShape::List(l) => CdShape::List(l),
            RootShape::Convex(c) => CdShape::Convex(c),
        }
    }

    fn of_child(s: &ChildShape) -> CdShape<'_> {
        match s {
            ChildShape::Convex(c) => CdShape::Convex(c),
            ChildShape::Mopp(m) => CdShape::Mopp(m),
        }
    }

    /// getAabb (vtable `+0x1C`): the list's `0x8C8B20`, the MOPP's `0xA12520`, a convex shape's, the
    /// triangle's `0x8AAC10`.
    pub(crate) fn get_aabb(&self, t: &Transform, tolerance: f32) -> Aabb {
        match self {
            CdShape::List(l) => l.get_aabb(t, tolerance),
            CdShape::Mopp(m) => m.get_aabb(t, tolerance),
            CdShape::Convex(c) => c.get_aabb(t, tolerance),
            CdShape::Triangle(tri) => tri.get_aabb(t, tolerance),
        }
    }
}

/// One `hkpCdBody`: the shape, its key under the parent (`+0x04`; a root collidable's is not read on
/// these paths), the motion (`+0x08`, the root's for every child: its transform and its objectRadius
/// `+0xA0`), the parent (`+0x0C`), and for a root the collidable's collisionFilterInfo (`+0x1C`) and
/// the child records its bounding volume data holds (`+0x44`; [`CollisionBody::child_aabbs`]).
#[derive(Clone, Copy)]
struct CdBody<'a> {
    shape: CdShape<'a>,
    key: Option<u32>,
    transform: &'a Transform,
    object_radius: f32,
    parent: Option<&'a CdBody<'a>>,
    root_info: Option<u32>,
    child_aabbs: Option<&'a [ChildAabb32]>,
}

impl<'a> CdBody<'a> {
    fn root(shape: CdShape<'a>, transform: &'a Transform, object_radius: f32, collision_filter_info: u32, child_aabbs: Option<&'a [ChildAabb32]>) -> CdBody<'a> {
        CdBody { shape, key: None, transform, object_radius, parent: None, root_info: Some(collision_filter_info), child_aabbs }
    }

    /// The child cdBody `{shape, key, the parent's motion, parent}` (`0x90CF77`..`0x90CFB0`,
    /// `0x90C50D`..`0x90C527`).
    fn child(parent: &'a CdBody<'a>, shape: CdShape<'a>, key: u32) -> CdBody<'a> {
        CdBody { shape, key: Some(key), transform: parent.transform, object_radius: parent.object_radius, parent: Some(parent), root_info: None, child_aabbs: None }
    }

    fn key(&self) -> u32 {
        self.key.unwrap_or_else(|| panic!("a root cdBody's key is read"))
    }

    fn info_at_root(&self) -> u32 {
        self.root_info.unwrap_or_else(|| panic!("a child cdBody's +0x1C is read"))
    }

    /// The root collidable of this cdBody's chain.
    fn top(&self) -> &CdBody<'a> {
        let mut c = self;
        while let Some(p) = c.parent {
            c = p;
        }
        c
    }
}

/// The collision filter's answer for cdBodyA's side in `FUN_006AF110`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FilterA {
    Info(u32),
    Accept,
}

/// `FUN_006AF110`'s walk up cdBodyA's chain (`0x6AF126`..`0x6AF1FC`, `query_path.md` §4.4): no
/// parent → the collidable's info (`+0x1C`); otherwise per ancestor from the parent up, on its shape
/// type's alternate-type word: bit 0x100 (a collection) → its container's getCollisionFilterInfo of
/// the key of the cdBody under it (container `+0x10` at shape `+0x10`); bit 0x200 (a bv-tree) → the
/// same through `FUN_00907EC0`'s container; bit 0x100000 → the root collidable's info; bit 0x200000 →
/// accept without the pair test; past the root → the root's info.
fn filter_info_a(a: &CdBody) -> FilterA {
    let Some(mut ancestor) = a.parent else {
        return FilterA::Info(a.info_at_root());
    };
    let mut below = a;
    loop {
        let t = ancestor.shape.shape_type();
        if has_alternate_type(t, ALT_COLLECTION) {
            let CdShape::List(l) = ancestor.shape else { panic!("FUN_006AF110: a collection ancestor of shape type {t}: only the list's container (0x8C8840) is ported") };
            return FilterA::Info(l.collision_filter_info(below.key()));
        }
        if has_alternate_type(t, ALT_BV_TREE) {
            let CdShape::Mopp(_) = ancestor.shape else { panic!("FUN_006AF110: a bv-tree ancestor of shape type {t}: only the MOPP's WpMeshShape16 container (0x811D30) is ported") };
            return FilterA::Info(TRIANGLE_COLLISION_FILTER_INFO);
        }
        if has_alternate_type(t, ALT_ROOT_INFO) {
            return FilterA::Info(a.top().info_at_root());
        }
        if has_alternate_type(t, ALT_ACCEPT) {
            return FilterA::Accept;
        }
        below = ancestor;
        match ancestor.parent {
            Some(p) => ancestor = p,
            None => return FilterA::Info(below.info_at_root()),
        }
    }
}

/// The process input in3 (`hkpAgent3ProcessInput`) the agents read: bodyA (`+0x00`), bodyB (`+0x04`),
/// aTb (`+0x10`) and linearTimInfo (`+0x60`); the collision input, the manager and the distance
/// (`+0x50`) go separately.
struct In3<'a> {
    a: &'a CdBody<'a>,
    b: &'a CdBody<'a>,
    a_t_b: Transform,
    lin: Vec4,
}

impl<'a> In3<'a> {
    /// The copy with bodyB replaced (the child inputs of `FUN_0090C290` and `FUN_0090CF30`, 0x70-byte
    /// copies of in3).
    fn with(&self, a: &'a CdBody<'a>, b: &'a CdBody<'a>) -> In3<'a> {
        In3 { a, b, a_t_b: self.a_t_b, lin: self.lin }
    }

    /// `FUN_0090C140(ecx = in, eax = out)` (`n5/tim.md` §2.2): bodyA and bodyB swapped, lin.xyz negated
    /// (`fchs`, an exact f32 store), lin.w kept, aTb = `FUN_008931E0`(aTb).
    fn flipped(&self) -> In3<'a> {
        In3 { a: self.b, b: self.a, a_t_b: inverse(&self.a_t_b), lin: [-self.lin[0], -self.lin[1], -self.lin[2], self.lin[3]] }
    }
}

/// What every agent of one top-level entry reads besides in3.
struct Ctx<'a> {
    input: &'a CollisionInput,
    quality: &'a QualityInfo,
    filter: &'a GroupFilter,
}

/// Agent #10's input from in3 and the distance `+0x50`: cdBodyA's shape convex or a triangle (the
/// agent reaches A only through its vtable; a triangle's `+0x10`, `+0x24`, `+0x30` and `+0x34` are
/// [`TriangleShape`]'s [`ConvexShape`], `bvtree_branch.md` §7), cdBodyB's convex or a triangle.
fn agent_input<'b>(ctx: &'b Ctx, in3: &'b In3, dist: f32) -> AgentInput<'b> {
    let a: &dyn ConvexShape = match in3.a.shape {
        CdShape::Convex(c) => c,
        CdShape::Triangle(t) => t,
        other => panic!("agent3 #10 (0x901510) with cdBodyA of shape type {}", other.shape_type()),
    };
    let shape_b = match in3.b.shape {
        CdShape::Convex(c) => ShapeB::Convex(c),
        CdShape::Triangle(t) => ShapeB::Triangle(t),
        other => panic!("agent3 #10 (0x901510) with cdBodyB of shape type {}", other.shape_type()),
    };
    AgentInput { shape_a: a, shape_b, world_from_a: in3.a.transform, world_from_b: in3.b.transform, a_t_b: &in3.a_t_b, input: ctx.input, quality: ctx.quality, dist_at_t1: dist }
}

/// Agent #10's create (`0x901380`) on in3. Create reads no distance: its helpers read only in3
/// `+0x10` (`n5/tim.md` §1.2), and `FUN_009090C0`'s create input has no `+0x50`.
fn create_convex(ctx: &Ctx, in3: &In3) -> Tim {
    Tim::new(create(&agent_input(ctx, in3, f32::NAN)))
}

/// The `[unported]` line (once per agent3 type and shape pair) for an agent3 type a stream or the
/// track does not run; the caller makes an entry that makes no contacts.
fn unported_agent(site: &str, t: u8, type_a: u8, type_b: u8) {
    static SEEN: std::sync::Mutex<Vec<(u8, u8, u8)>> = std::sync::Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if seen.contains(&(t, type_a, type_b)) {
        return;
    }
    seen.push((t, type_a, type_b));
    let r = agent3_record(t);
    println!(
        "[unported] 0x{:08X} {site}: shape types ({type_a}, {type_b}) dispatch to agent3 #{t} (create 0x{:08X}, process 0x{:08X}), which is not ported; the pair makes no contacts",
        r.create, r.create, r.process
    );
}

/// The `[unported]` line (once per site) for a quality info with `+0x10` set, whose continuous path `what` is
/// not ported; the caller goes on with the discrete path (`instead`), a DEPARTURE.
pub(crate) fn unported_continuous(site: &'static str, what: &'static str, instead: &'static str) {
    static SEEN: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if seen.contains(&site) {
        return;
    }
    seen.push(site);
    println!("[unported] {site}: quality info +0x10 set takes {what}, which is not ported; {instead}");
}

/// The machine around a TIM entry.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TimMachine {
    /// `FUN_00909CA0` command 4 (`0x909CED`..`0x90A06E`, top level).
    Nn,
    /// `FUN_0090C290` command 4 (`0x90CAEB`..`0x90CCDB`).
    OneN,
    /// `FUN_0090CF30` command 4 (`0x90D8C4`..`0x90DB31`), identical to the 1n one.
    ListChild,
}

/// A TIM entry's step in binary order (`n5/tim.md` §1.3, §2.3; `support_and_tim.md` §2.3). PLANE when
/// the step's start equals the entry's time (`fucompp; test ah, 0x44; jnp`, ordered equal) or, in the
/// 1n and child machines only, the step's end is ≤ it (`test ah, 0x41; jnp`); otherwise (discrete)
/// RESET: time = end, d = the reset distance (Nn: `f32 [0xB11AD8]`; 1n and child:
/// f32(quality `+0x14`·0.10000000149)), sep = (0, 0, 0, d), the agent with d. PLANE: time = end,
/// p = f32(((sep.y·lin.y + sep.x·lin.x) + sep.z·lin.z) + lin.w), dist = f32(sep.w − p); when the
/// tolerance > dist or unordered (`fcomp; test ah, 0x41; jp`) the agent runs with dist (sep.w
/// unwritten); else sep.w = dist and, with points, removePoints (slot 2) and no agent. The Nn machine
/// builds aTb only before its call (`0x909E8E`), the same value in3 carries.
fn tim_step(ctx: &Ctx, in3: &In3, tim: &mut Tim, machine: TimMachine, output: &mut ProcessOutput, mgr: &mut IslandMgr) {
    let ti = &ctx.input.step_info;
    let plane = ti.start_time == tim.time || (machine != TimMachine::Nn && ti.end_time <= tim.time);
    let dist = if plane {
        tim.time = ti.end_time;
        let dist = plane_distance(&tim.sep, &in3.lin);
        if !(ctx.input.tolerance > dist || dist.is_nan()) {
            tim.sep[3] = dist;
            if tim.agent.num_contact_points() != 0 {
                remove_points(&mut tim.agent, mgr);
            }
            return;
        }
        dist
    } else {
        if ctx.quality.use_continuous_physics != 0 {
            let site = match machine {
                TimMachine::Nn => "0x909E5A (CONT 0x909ECB)",
                TimMachine::OneN => "0x90CB1C (CONT 0x90CBAD)",
                TimMachine::ListChild => "0x90D8F5 (CONT 0x90D9B6)",
            };
            unported_continuous(site, "the continuous TIM update (agent slot 10 0x9013E0)", "the entry takes the discrete reset");
        }
        tim.time = ti.end_time;
        let d = match machine {
            TimMachine::Nn => f32::from_bits(NN_RESET_DISTANCE_BITS),
            TimMachine::OneN | TimMachine::ListChild => st(ld(ctx.quality.min_separation) * RESET_FACTOR),
        };
        tim.sep = [0.0, 0.0, 0.0, d];
        d
    };
    process(&agent_input(ctx, in3, dist), &mut tim.agent, &mut tim.sep, output, mgr);
}

/// A command-3 child's call (`FUN_0090CF30` `0x90D415`..`0x90D56B`, `FUN_0090C290`
/// `0x90C6E6`..`0x90C80D`): the agent `run` on the flipped input with the flipped manager calls, then
/// [`mirror_flipped_point`] on every point it wrote. When the output's ToI time `+0x3030` changed
/// during the call (`fucompp; test ah, 0x44; jnp` skips only on ordered equal) the exe negates
/// `+0x3020`..`+0x3028` and calls `FUN_008AD120` (`convex_convex.md` ND-4), which is not ported: the
/// discrete agents never write `+0x3030`, so a change is a hard error.
fn mirrored(site: &str, output: &mut ProcessOutput, run: impl FnOnce(&mut ProcessOutput)) {
    let toi = output.toi_time;
    let first = output.points.len();
    run(output);
    for p in &mut output.points[first..] {
        mirror_flipped_point(&mut p.point);
    }
    if !(output.toi_time == toi) {
        panic!("{site}: the output's ToI time +0x3030 changed from {toi} to {}; the tail that negates +0x3020..+0x3028 and calls FUN_008AD120 is not ported", output.toi_time);
    }
}

/// The world's collision side: every body's collidable by entity handle, the collision input, the
/// quality infos' inputs and the filter.
pub struct Narrowphase {
    /// The world's collision input (`world + 0x6C`); its step info is set at each step begin.
    pub input: CollisionInput,
    /// The dispatcher's quality infos (`FUN_008C4430`).
    pub quality_infos: QualityInfos,
    pub filter: GroupFilter,
    /// The collidables, each at its entity's handle.
    bodies: Vec<Option<CollisionBody>>,
    next_entry_id: u64,
}

impl Narrowphase {
    /// A narrowphase with no bodies and no agent entries. A nonzero `input.flag68` is refused here: it
    /// is provably 0 on the game's path (the world ctor stores `cinfo + 0x91 != 0` at
    /// `0x8D962F`..`0x8D9642`, the cinfo ctor `FUN_008E2DA0` writes `cinfo + 0x91` = 0 at `0x8E2EAE`,
    /// `FUN_00413310` does not write it, and the job copies the master's byte at
    /// `0x900A4C`/`0x900A56`), and the potential-contact pass it enables is not ported.
    pub fn new(input: CollisionInput, quality_inputs: QualityInputs, filter: GroupFilter) -> Narrowphase {
        if input.flag68 != 0 {
            panic!("collisionInput+0x68 = {}: the potential-contact pass (0x9186B7, FUN_0090AED0) is not ported", input.flag68);
        }
        Narrowphase { input, quality_infos: quality_inputs.infos(), filter, bodies: Vec::new(), next_entry_id: 0 }
    }

    /// Adds a body's collidable at its entity's handle. A handle already present is a hard error.
    pub fn add_body(&mut self, body: CollisionBody) {
        let h = body.body;
        if self.bodies.len() <= h {
            self.bodies.resize_with(h + 1, || None);
        }
        if self.bodies[h].is_some() {
            panic!("entity {h} already has a collidable in the narrowphase");
        }
        self.bodies[h] = Some(body);
    }

    /// Takes a body's collidable out, with its entity. A body that still has an agent entry is a hard
    /// error: the removal from the world ends every entry before the entity can be freed.
    pub fn remove_body(&mut self, handle: usize) -> CollisionBody {
        let body = self.bodies.get_mut(handle).and_then(Option::take).unwrap_or_else(|| panic!("entity {handle} has no collidable in the narrowphase"));
        if !body.collision_entries.is_empty() {
            panic!("entity {handle} is freed with {} agent entries", body.collision_entries.len());
        }
        body
    }

    /// The collidable of entity `handle`.
    pub fn body(&self, handle: usize) -> &CollisionBody {
        self.bodies.get(handle).and_then(Option::as_ref).unwrap_or_else(|| panic!("entity {handle} has no collidable in the narrowphase"))
    }

    /// The collidable of entity `handle`, to write.
    pub fn body_mut(&mut self, handle: usize) -> &mut CollisionBody {
        self.bodies.get_mut(handle).and_then(Option::as_mut).unwrap_or_else(|| panic!("entity {handle} has no collidable in the narrowphase"))
    }

    /// The collision quality of a pair (`a`, `b`): table[qA·10 + qB] of the dispatcher's `+0x1BB0`
    /// ([`COLLISION_QUALITY_TABLE`]), which the entity listener `FUN_008F70A0` (`0x8F712D`..`0x8F7143`)
    /// and the finish (`0x8F7D47`..`0x8F7D5B`) read before `FUN_008EB300`; 0 makes no agent.
    pub fn pair_quality(&self, a: usize, b: usize) -> u8 {
        COLLISION_QUALITY_TABLE[usize::from(self.body(a).quality_type) * 10 + usize::from(self.body(b).quality_type)]
    }

    /// `FUN_008EB300`'s second half for a new overlap of entities (`a`, `b`), in the order the
    /// broadphase reports it, onto `track` (the track of the island `FUN_008EB300` chose from the
    /// unswapped pair, `0x8EB347`–`0x8EB368`): `FUN_00909000`'s agent3 type t =
    /// tbl[typeA][typeB] and flip = (agent3[t] `+0x40` = 2) (`0x909044`), the type then tbl[typeB][typeA];
    /// on a flip A and B are swapped (`0x8EB385`..`0x8EB390`, the only swap); the manager from the
    /// factory indexed by the unswapped response types (`0x8EB392`..`0x8EB3A9`; the port has the
    /// RESPONSE_SIMPLE_CONTACT factory `0x8D4740` only) built with the swapped pair
    /// (`factory->vtbl[+0xC](A', B')`, `0x8EB3B2`) and info[v − 1]'s priority; then `FUN_009090C0`: the
    /// entry on the track with the quality byte table[qA'·10 + qB'] (`0x909190`) and collA', collB'
    /// pushed on each other's collisionEntries, command 4 with
    /// time −1.0, sep 0 and the agent's create when agent3[t] slot 10 ≠ 0 (`0x9091CF`), command 2 with
    /// the create otherwise. Answers the entry's place on the track.
    ///
    /// For t = 1, the bridge `0x8D20E0`, the flip is not the agent3 record's: `FUN_00909000` reads the isFlipped byte
    /// (`+0x10`) of the agent2 record of the discrete agent2 table's type for (typeA, typeB) (`0x90904F`..), and the
    /// entry's agent is the agent2 instance the bridge's create makes ([`Agent2Instance::create`]). An agent3 type
    /// the port does not run, and an agent2 type it does not, log an `[unported]` line and make an entry that makes
    /// no contacts.
    pub fn create_entry(&mut self, island: &mut Entities, track: &mut Vec<AgentEntry>, a: usize, b: usize) -> usize {
        // The caller's collision input +0x10 is info[v − 1] +0x10 of the unswapped pair (0x8F7157, 0x8F7D77).
        let continuous = self.quality_info(self.pair_quality(a, b)).use_continuous_physics != 0;
        let (ca, cb) = (self.body(a), self.body(b));
        let (ta, tb) = (ca.pair_shape().shape_type(), cb.pair_shape().shape_type());
        let t = agent3_type(continuous, ta, tb);
        let flip = if t == AGENT_BRIDGE { agent2_record(agent2_type(ta, tb)).flags & 0xFF != 0 } else { agent3_record(t).flip == FLIP };
        let t = if flip { agent3_type(continuous, tb, ta) } else { t };
        for h in [a, b] {
            let r = island.bodies[h].material.response_type;
            if r != RESPONSE_SIMPLE_CONTACT {
                panic!("FUN_008EB300 0x8EB392: body {h} has response type {r}; the factory of the port is RESPONSE_SIMPLE_CONTACT's (0x8D4740)");
            }
        }
        let (a, b) = if flip { (b, a) } else { (a, b) };
        // FUN_009090C0 reads the entry's quality byte again with its own collA', collB' (0x909190).
        let (ca, cb) = (self.body(a), self.body(b));
        let v = COLLISION_QUALITY_TABLE[usize::from(ca.quality_type) * 10 + usize::from(cb.quality_type)];
        let quality = self.quality_info(v);
        let manager = island.create_contact_manager(a, b, quality.priority_byte());
        let agent = self.create_top(island, t, a, b, &quality, (continuous, manager));
        let id = self.next_entry_id;
        self.next_entry_id += 1;
        track.push(AgentEntry { id, a, b, manager, quality: v, agent });
        self.body_mut(a).collision_entries.push((id, b));
        self.body_mut(b).collision_entries.push((id, a));
        track.len() - 1
    }

    /// `FUN_009090C0`'s create for agent3 type `t` on (A, B): #9 and #8 create `0x925540` (an empty
    /// stream, `FUN_0090AC80`); #10 `0x901380` on {A, B, input, mgr, aTb = `FUN_008933D0`(A, B)}
    /// (`0x90916C`..`0x90918B`), an input without linearTimInfo (`+0x60`), which create does not read; #1 the bridge
    /// `0x8D20E0` on (A', B') (the shape types after the flip), which takes `bridge`: the collision input's `+0x10` ≠ 0
    /// and the entry's contact manager.
    fn create_top(&self, island: &Entities, t: u8, a: usize, b: usize, quality: &QualityInfo, bridge: (bool, usize)) -> TopAgent {
        let (ca, cb) = (self.body(a), self.body(b));
        let (sa, sb) = (ca.pair_shape(), cb.pair_shape());
        match (t, sa, sb) {
            (AGENT_BRIDGE, _, _) => TopAgent::Bridge(Agent2Instance::create(bridge.0, sa.shape_type(), sb.shape_type(), bridge.1)),
            (AGENT_LIST_LIST, RootShape::List(_), RootShape::List(_)) => TopAgent::ListList(Vec::new()),
            (AGENT_SHAPE_LIST, RootShape::Convex(_), RootShape::List(_)) => TopAgent::ShapeList(Vec::new()),
            (AGENT_CONVEX, RootShape::Convex(_), RootShape::Convex(_)) => {
                let (ma, mb) = (&island.bodies[a].motion, &island.bodies[b].motion);
                let (ta, tb) = (motion_transform(ma), motion_transform(mb));
                let ra = CdBody::root(CdShape::of_root(sa), &ta, ma.object_radius, ca.collision_filter_info, ca.child_aabbs.as_deref());
                let rb = CdBody::root(CdShape::of_root(sb), &tb, mb.object_radius, cb.collision_filter_info, cb.child_aabbs.as_deref());
                let in3 = In3 { a: &ra, b: &rb, a_t_b: a_inverse_times_b(&ta, &tb), lin: [f32::NAN; 4] };
                let ctx = Ctx { input: &self.input, quality, filter: &self.filter };
                TopAgent::Convex(create_convex(&ctx, &in3))
            }
            _ => {
                unported_agent("FUN_009090C0", t, sa.shape_type(), sb.shape_type());
                TopAgent::Unported(t)
            }
        }
    }

    /// `FUN_00908DA0(collA, collB)`: the agent entry of entities (`a`, `b`), in either order: it scans
    /// the collisionEntries of A, or of B when A holds more (`jg` at `0x908DB0`), for the first entry
    /// whose partner is the other, and answers its id, or `None`.
    pub fn find_entry(&self, a: usize, b: usize) -> Option<u64> {
        let (ca, cb) = (self.body(a), self.body(b));
        let (scan, other) = if ca.collision_entries.len() > cb.collision_entries.len() { (cb, a) } else { (ca, b) };
        scan.collision_entries.iter().find(|&&(_, p)| p == other).map(|&(id, _)| id)
    }

    /// `FUN_00909A20(track, entry, dispatcher, island)` for the entry `id` on `track`: the agent's
    /// destroy (slot 1 on the agent data of a command-2 entry `+0x20` and a command-4 entry `+0x30`,
    /// `0x909A29`), collA's and then collB's collisionEntries lose the entry by swap-with-last
    /// (`0x909A6B`..`0x909AB7`), and the entry leaves the track by the last entry taking its place
    /// (`FUN_00909230`, `0x909B1E`). Answers the entry's contact manager, which its caller
    /// `FUN_008EB3E0` deletes next (`0x8EB47E`). An entry that is not on `track` is a hard error.
    pub fn destroy_entry(&mut self, island: &mut Entities, track: &mut Vec<AgentEntry>, id: u64) -> usize {
        let i = track.iter().position(|e| e.id == id).unwrap_or_else(|| panic!("FUN_00909A20: collisionEntries name agent entry {id}, which is not on the track FUN_008EB3E0 chose"));
        let (ea, eb, manager) = (track[i].a, track[i].b, track[i].manager);
        let mut mgr = IslandMgr { entities: island, manager, cd_a: ea, cd_b: eb };
        match &mut track[i].agent {
            TopAgent::ListList(children) => {
                for c in children.iter_mut() {
                    c.agent.destroy(&mut mgr);
                }
            }
            TopAgent::ShapeList(stream) => {
                for e in stream.iter_mut() {
                    e.agent.destroy(&mut mgr);
                }
            }
            TopAgent::Convex(t) => remove_points(&mut t.agent, &mut mgr),
            TopAgent::Bridge(instance) => instance.cleanup(&mut mgr),
            TopAgent::Unported(_) => {}
        }
        for h in [ea, eb] {
            let list = &mut self.body_mut(h).collision_entries;
            let k = list.iter().position(|&(e, _)| e == id).unwrap_or_else(|| panic!("agent entry {id} is not in body {h}'s collisionEntries"));
            list.swap_remove(k);
        }
        track.swap_remove(i);
        manager
    }

    /// The quality info of a quality byte v: info[v − 1] ([`QualityInfos::for_quality`]).
    fn quality_info(&self, v: u8) -> QualityInfo {
        *self.quality_infos.for_quality(v)
    }
}

/// A child's stream as (key, command, numContactPoints).
fn stream_view(c: &Child) -> Vec<(u32, u8, u8)> {
    match c {
        Child::BvTree { stream, .. } => stream.iter().map(|e| (e.key, e.agent.command(), e.agent.num_contact_points())).collect(),
        Child::Null | Child::Convex(_) => Vec::new(),
        Child::ListList { .. } => panic!("a nested list-vs-list entry's stream is keyed by pairs: Narrowphase::nested_entries"),
    }
}

/// The (collA, collB) of every agent entry of `track`, in track order: the order after the
/// dispatcher's flip.
pub fn entry_bodies(track: &[AgentEntry]) -> Vec<(usize, usize)> {
    track.iter().map(|e| (e.a, e.b)).collect()
}

/// The agent entry of bodies (a, b), in either order, on `track`.
fn entry(track: &[AgentEntry], a: usize, b: usize) -> &AgentEntry {
    let mut found = track.iter().filter(|e| (e.a, e.b) == (a, b) || (e.a, e.b) == (b, a));
    let e = found.next().unwrap_or_else(|| panic!("no agent entry for bodies ({a}, {b})"));
    if found.next().is_some() {
        panic!("more than one agent entry for bodies ({a}, {b})");
    }
    e
}

/// The contact manager of the entry of bodies (a, b) on `track`.
pub fn entry_manager(track: &[AgentEntry], a: usize, b: usize) -> usize {
    entry(track, a, b).manager
}

/// The command and agent3 type of the entry of bodies (a, b): (2, 9), (2, 8) or (4, 10).
pub fn entry_kind(track: &[AgentEntry], a: usize, b: usize) -> (u8, u8) {
    match &entry(track, a, b).agent {
        TopAgent::ListList(_) => (2, AGENT_LIST_LIST),
        TopAgent::ShapeList(_) => (2, AGENT_SHAPE_LIST),
        TopAgent::Convex(_) => (4, AGENT_CONVEX),
        TopAgent::Bridge(_) => (BRIDGE_ENTRY_COMMAND, AGENT_BRIDGE),
        TopAgent::Unported(t) => (if agent3_record(*t).sep_normal != 0 { 4 } else { 2 }, *t),
    }
}

/// The time, separating normal and numContactPoints of the command-4 entry of bodies (a, b).
pub fn convex_entry(track: &[AgentEntry], a: usize, b: usize) -> (f32, Vec4, u8) {
    match &entry(track, a, b).agent {
        TopAgent::Convex(t) => (t.time, t.sep, t.agent.num_contact_points()),
        _ => panic!("the entry of bodies ({a}, {b}) is not a command-4 entry"),
    }
}

/// The agent2 instance of the entry of bodies (a, b) when it is a bridge entry (command 6, agent3 #1).
pub fn bridge_entry(track: &[AgentEntry], a: usize, b: usize) -> Option<Agent2Instance> {
    match &entry(track, a, b).agent {
        TopAgent::Bridge(i) => Some(*i),
        _ => None,
    }
}

/// The child entries of the list-vs-list entry of bodies (a, b), as (keyA, keyB, command) in stream
/// order.
pub fn child_entries(track: &[AgentEntry], a: usize, b: usize) -> Vec<(u32, u32, u8)> {
    children(track, a, b).iter().map(|c| (c.key_a, c.key_b, c.agent.command())).collect()
}

fn children(track: &[AgentEntry], a: usize, b: usize) -> &[ChildEntry] {
    match &entry(track, a, b).agent {
        TopAgent::ListList(c) => c,
        _ => panic!("the entry of bodies ({a}, {b}) is not a list-vs-list entry"),
    }
}

/// The triangle entries under the bv-tree child (key_a, key_b) of the list-vs-list entry of bodies
/// (a, b), as (key, command, numContactPoints).
pub fn triangle_entries(track: &[AgentEntry], a: usize, b: usize, key_a: u32, key_b: u32) -> Vec<(u32, u8, u8)> {
    let c = children(track, a, b).iter().find(|c| (c.key_a, c.key_b) == (key_a, key_b)).unwrap_or_else(|| panic!("no child entry ({key_a}, {key_b})"));
    stream_view(&c.agent)
}

/// The entries under the nested list-vs-list child (key_a, key_b) of the list-vs-list entry of
/// bodies (a, b) (a MOPP child against a MOPP child), as (keyA, keyB, command, numContactPoints)
/// in stream order.
pub fn nested_entries(track: &[AgentEntry], a: usize, b: usize, key_a: u32, key_b: u32) -> Vec<(u32, u32, u8, u8)> {
    let c = children(track, a, b).iter().find(|c| (c.key_a, c.key_b) == (key_a, key_b)).unwrap_or_else(|| panic!("no child entry ({key_a}, {key_b})"));
    match &c.agent {
        Child::ListList { stream } => stream.iter().map(|e| (e.key_a, e.key_b, e.agent.command(), e.agent.num_contact_points())).collect(),
        other => panic!("the child entry ({key_a}, {key_b}) is a command-{} entry, not a nested list-vs-list entry", other.command()),
    }
}

/// The 1n entries of the shape-vs-list entry of bodies (a, b), as (key, command,
/// numContactPoints) in stream order.
pub fn list_entries(track: &[AgentEntry], a: usize, b: usize) -> Vec<(u32, u8, u8)> {
    match &entry(track, a, b).agent {
        TopAgent::ShapeList(s) => s.iter().map(|e| (e.key, e.agent.command(), e.agent.num_contact_points())).collect(),
        _ => panic!("the entry of bodies ({a}, {b}) is not a shape-vs-list entry"),
    }
}

/// The walk of an island's agents with two times (`FUN_008EB290(island, tOld, tNew)`): every entry
/// of the track through `FUN_00908CE0`, which for command 2 and 6 calls the agent's slot 9 (#9
/// `0x925D90` and #8 `0x925390` → `FUN_0090AAC0` over the child stream) and for command 4 rewrites the
/// time at `+0x18` (`0x908D35`..`0x908D5B`: tNew when it equals tOld, else −1.0; #10's slot 9 is 0);
/// in a stream the same per entry ([`Child::shift_times`]). Its callers: the world-time reset
/// `FUN_008FA4A0` at stepBegin with (the step's end before the reset, its end after it), over the
/// active islands (`0x8FA54B`–`0x8FA565`), and the island activation `0x6B1D80` with (the island's
/// `+0x44`, the step's start `world + 0x190`) (`0x6B1E9D`–`0x6B1EB5`).
pub fn shift_times(track: &mut [AgentEntry], t_old: f32, t_new: f32) {
    for e in track {
        match &mut e.agent {
            TopAgent::ListList(children) => {
                for c in children.iter_mut() {
                    c.agent.shift_times(t_old, t_new);
                }
            }
            TopAgent::ShapeList(stream) => {
                for k in stream.iter_mut() {
                    k.agent.shift_times(t_old, t_new);
                }
            }
            TopAgent::Convex(t) => t.shift_time(t_old, t_new),
            // command 6: the bridge's shift-time word 9 `0x8D2050` calls the instance's slot `+0x28`, `0x8CE070`
            // (`ret 0xC`) for #31 and the null object
            TopAgent::Bridge(_) | TopAgent::Unported(_) => {}
        }
    }
}

impl Narrowphase {
    /// `FUN_008EF520` for entity `handle` at `motion` ([`CollisionBody::update_aabb`] with the world's
    /// collision input).
    pub fn update_aabb(&mut self, handle: usize, motion: &Motion) {
        let Narrowphase { input, bodies, .. } = self;
        let body = bodies.get_mut(handle).and_then(Option::as_mut).unwrap_or_else(|| panic!("entity {handle} has no collidable in the narrowphase"));
        body.update_aabb(input, motion);
    }

    /// One entry of the narrowphase job `FUN_008FDA80` (`0x8FDBBD`..`0x8FDC59`; the finish runs the
    /// same on a deferred pair's new entry, `0x8F7D8C`..`0x8F7E0E`): the quality info, an empty
    /// output, `FUN_00909CA0`, and processContact (manager slot 6) with (collA, collB) when the output
    /// got points. An output whose ToI time left its initial `f32 [0xBEAB40]` (the compare against
    /// `qword 0xB58BF8` at `0x8FDC59`, where unordered counts as different) raises the ToI event
    /// `0x92B4D0`, which is not read: a hard error.
    pub fn process_entry(&self, island: &mut Entities, e: &mut AgentEntry) {
        let quality = self.quality_info(e.quality);
        let Narrowphase { input, filter, .. } = self;
        let (ca, cb) = (self.body(e.a), self.body(e.b));
        let (ma, mb) = (island.bodies[e.a].motion.clone(), island.bodies[e.b].motion.clone());
        let (ta, tb) = (motion_transform(&ma), motion_transform(&mb));
        let ra = CdBody::root(CdShape::of_root(ca.pair_shape()), &ta, ma.object_radius, ca.collision_filter_info, ca.child_aabbs.as_deref());
        let rb = CdBody::root(CdShape::of_root(cb.pair_shape()), &tb, mb.object_radius, cb.collision_filter_info, cb.child_aabbs.as_deref());
        let in3 = In3 { a: &ra, b: &rb, a_t_b: a_inverse_times_b(&ta, &tb), lin: linear_tim_info(&ma, &mb, input.step_info.delta_time) };
        let ctx = Ctx { input, quality: &quality, filter };
        let mut output = ProcessOutput::default();
        let mut mgr = IslandMgr { entities: island, manager: e.manager, cd_a: e.a, cd_b: e.b };
        match &mut e.agent {
            TopAgent::ListList(children) => list_list(&ctx, &in3, children, &mut output, &mut mgr),
            TopAgent::ShapeList(stream) => shape_list(&ctx, &in3, stream, &mut output, &mut mgr),
            TopAgent::Convex(tim) => tim_step(&ctx, &in3, tim, TimMachine::Nn, &mut output, &mut mgr),
            // command 6 (`0x909CCC`): the instance's slot `+0x18` with (cdBodyA, cdBodyB, input, output)
            TopAgent::Bridge(instance) => {
                let (ba, bb) = (Agent2Body { shape: ra.shape, transform: &ta }, Agent2Body { shape: rb.shape, transform: &tb });
                instance.process(&ba, &bb, input.tolerance, &mut output, &mut mgr);
            }
            TopAgent::Unported(_) => {}
        }
        if !output.points.is_empty() {
            let refreshed: Vec<ProcessEntry> = output.points.iter().map(|p| ProcessEntry { point: p.point, id: p.id as u16 }).collect();
            island.process_contact(e.manager, e.a, e.b, &refreshed);
        }
        if !(output.toi_time == f32::from_bits(OUTPUT_NO_TOI_BITS)) {
            panic!("FUN_008FDA80 0x8FDC59: the entry of entities ({}, {}) answered the ToI time {}; the ToI event 0x92B4D0 is not read", e.a, e.b, output.toi_time);
        }
    }

    /// `0x908C00(entry, input, island)`: an entry of command 2, 4 or 6 calls its agent3 record's slot `+0x18`
    /// (`dispatcher + 0x16C8 + 0x50·t`). Read in the flying-winch dump: #8 `0x9253C0` and #3/#2 `0x907E70` walk their
    /// 1n stream ([`filter_one_n`]), #9 `0x925DC0` its child stream ([`filter_list_list`]); #10 holds 0.
    pub fn update_entry_filter(&self, island: &mut Entities, e: &mut AgentEntry) {
        if !matches!(e.agent, TopAgent::ShapeList(_) | TopAgent::ListList(_)) {
            return;
        }
        let quality = self.quality_info(e.quality);
        let Narrowphase { input, filter, .. } = self;
        let (ca, cb) = (self.body(e.a), self.body(e.b));
        let (ma, mb) = (island.bodies[e.a].motion.clone(), island.bodies[e.b].motion.clone());
        let (ta, tb) = (motion_transform(&ma), motion_transform(&mb));
        let ra = CdBody::root(CdShape::of_root(ca.pair_shape()), &ta, ma.object_radius, ca.collision_filter_info, ca.child_aabbs.as_deref());
        let rb = CdBody::root(CdShape::of_root(cb.pair_shape()), &tb, mb.object_radius, cb.collision_filter_info, cb.child_aabbs.as_deref());
        let in3 = In3 { a: &ra, b: &rb, a_t_b: a_inverse_times_b(&ta, &tb), lin: linear_tim_info(&ma, &mb, input.step_info.delta_time) };
        let ctx = Ctx { input, quality: &quality, filter };
        let mut mgr = IslandMgr { entities: island, manager: e.manager, cd_a: e.a, cd_b: e.b };
        match &mut e.agent {
            TopAgent::ShapeList(stream) => {
                let CdShape::List(list) = in3.b.shape else { panic!("0x9253C0 on a cdBodyB of shape type {}", in3.b.shape.shape_type()) };
                filter_one_n(&ctx, &in3, Container::List(list), stream, &mut mgr);
            }
            TopAgent::ListList(children) => filter_list_list(&ctx, &in3, children, &mut mgr),
            // the bridge's filter slot (word 6) forwards to the instance's slot `+0x24`, `0x8CE060` (`ret 4`)
            TopAgent::Convex(_) | TopAgent::Bridge(_) | TopAgent::Unported(_) => {}
        }
    }
}

/// An accepted child's slot `+0x18`: a bv-tree child (#3, and #2 on the swapped input, `0x90BA9D`) `0x907E70`, the
/// 1n walk over the MOPP's mesh; a list-vs-list child (#9) `0x925DC0`; a convex child (#10) and a null one have none.
fn filter_child(ctx: &Ctx, in3: &In3, agent: &mut Child, mgr: &mut IslandMgr) {
    match agent {
        Child::BvTree { flipped: false, stream } => {
            let CdShape::Mopp(m) = in3.b.shape else { panic!("0x907E70 on a cdBodyB of shape type {}", in3.b.shape.shape_type()) };
            filter_one_n(ctx, in3, Container::Mesh(&m.mesh), stream, mgr);
        }
        Child::BvTree { flipped: true, stream } => {
            let f = in3.flipped();
            let CdShape::Mopp(m) = f.b.shape else { panic!("0x907E70 on a flipped cdBodyA of shape type {}", f.b.shape.shape_type()) };
            filter_one_n(ctx, &f, Container::Mesh(&m.mesh), stream, &mut mgr.flipped());
        }
        Child::ListList { stream } => filter_list_list(ctx, in3, stream, mgr),
        Child::Null | Child::Convex(_) => {}
    }
}

/// `0x925DC0` → `0x90BC90` → the walker `0x90B6D0` with the visitor `0x90BB40` over a list-vs-list stream: per entry
/// the pair's filter as [`new_child`] tests it; refused, the agent is destroyed and the entry dropped (`0x90BC87`);
/// accepted, [`filter_child`] on the two child cdBodies.
fn filter_list_list(ctx: &Ctx, in3: &In3, children: &mut Vec<ChildEntry>, mgr: &mut IslandMgr) {
    let (cont_a, cont_b) = (container(in3.a), container(in3.b));
    for mut e in std::mem::take(children) {
        if !ctx.filter.is_collision_enabled(cont_b.collision_filter_info(e.key_b), cont_a.collision_filter_info(e.key_a)) {
            e.agent.destroy(mgr);
            continue;
        }
        let (child_a, child_b) = (cont_a.child(e.key_a), cont_b.child(e.key_b));
        let cd_a = CdBody::child(in3.a, child_a.shape(), e.key_a);
        let cd_b = CdBody::child(in3.b, child_b.shape(), e.key_b);
        filter_child(ctx, &in3.with(&cd_a, &cd_b), &mut e.agent, mgr);
        children.push(e);
    }
}

/// `0x90BB20` → the walker `0x90B6D0` with the visitor `0x90BA10` over a 1n stream: per entry the collection filter
/// `0x6AF110` as the stream's creation tests it ([`one_n`]); a refused entry's agent is destroyed (record `+0x04`) and
/// the entry dropped (the visitor returns its write place, `0x90BB13`); an accepted one [`filter_child`].
fn filter_one_n(ctx: &Ctx, in3: &In3, cont: Container, stream: &mut Vec<KeyEntry>, mgr: &mut IslandMgr) {
    for mut e in std::mem::take(stream) {
        let child = cont.child(e.key);
        let cd_b = CdBody::child(in3.b, child.shape(), e.key);
        let key_in3 = in3.with(in3.a, &cd_b);
        let accept = match filter_info_a(in3.a) {
            FilterA::Accept => true,
            FilterA::Info(ia) => ctx.filter.is_collision_enabled(cont.collision_filter_info(e.key), ia),
        };
        if !accept {
            e.agent.destroy(mgr);
            continue;
        }
        filter_child(ctx, &key_in3, &mut e.agent, mgr);
        stream.push(e);
    }
}

/// The 1n PLANE test's predicted distance (`0x90CC3D`..`0x90CC70`): p = f32(((sep.y·lin.y +
/// sep.x·lin.x) + sep.z·lin.z) + lin.w), dist = f32(sep.w − p).
pub fn plane_distance(sep: &Vec4, lin: &Vec4) -> f32 {
    let (s, l) = (sep.map(ld), lin.map(ld));
    let p = st(((s[1] * l[1] + s[0] * l[0]) + s[2] * l[2]) + l[3]);
    st(ld(sep[3]) - ld(p))
}

/// `FUN_0090CF30`'s mirror of a point a flipped child wrote (commands 3 and 5, which ran their agent on
/// `FUN_0090C140`'s swapped input): for every point from the write pointer before the call to the
/// write pointer after it, with m = the point's distance (`+0x1C`), pos.x = f32(m·n.x + pos.x), pos.y
/// = f32(n.y·m + pos.y), pos.z = f32(n.z·m + pos.z), pos.w = f32(m·dist + pos.w), n.xyz = −n.xyz
/// (`fchs`), the distance kept (`0x90D4BD`..`0x90D51B` for command 3, `0x90D670`..`0x90D6CE` for 5; the
/// 1n command 3 `0x90C762`..`0x90C7BD` multiplies m·n on every lane, the same values). The ToI tail
/// is [`mirrored`]'s.
pub fn mirror_flipped_point(p: &mut ContactPoint) {
    let m = ld(p.separating_normal[3]);
    let n = p.separating_normal.map(ld);
    let pos = p.position.map(ld);
    p.position = [st(m * n[0] + pos[0]), st(n[1] * m + pos[1]), st(n[2] * m + pos[2]), st(m * n[3] + pos[3])];
    for k in 0..3 {
        p.separating_normal[k] = -p.separating_normal[k];
    }
}

/// `FUN_00909CA0` command 2's input for (A, B) (`support_and_tim.md` §2.1, `0x90A06F`..`0x90A1BA`):
/// dA = f32(com0 − com1) of A and dB = f32(com1 − com0) of B on four lanes; fA = f32(A.com1.w·dt),
/// fB = f32(dt·B.com1.w); lin = f32(dB·fB + f32(dA·fA)) on four lanes, then lin.w =
/// f32(((fA·A.deltaAngle.w)·A.objectRadius) + ((fB·B.deltaAngle.w)·B.objectRadius)). Command 4
/// (`0x909D14`..`0x909E3D`) builds the same values (its operand swaps are commutative, `n5/tim.md`
/// §1.3).
pub fn linear_tim_info(ma: &Motion, mb: &Motion, delta_time: f32) -> Vec4 {
    let dt = ld(delta_time);
    let da = [0, 1, 2, 3].map(|k| st(ld(ma.com0[k]) - ld(ma.com1[k])));
    let db = [0, 1, 2, 3].map(|k| st(ld(mb.com1[k]) - ld(mb.com0[k])));
    let fa = st(ld(ma.com1[3]) * dt);
    let fb = st(dt * ld(mb.com1[3]));
    let mut lin = [0, 1, 2, 3].map(|k| st(ld(db[k]) * ld(fb) + ld(st(ld(da[k]) * ld(fa)))));
    lin[3] = st(((ld(fa) * ld(ma.delta_angle[3])) * ld(ma.object_radius)) + ((ld(fb) * ld(mb.delta_angle[3])) * ld(mb.object_radius)));
    lin
}

/// `FUN_00926900(body, container, out)`: the cached records when the body's bounding
/// volume data holds them (a root collidable, `+0xC` = 0 at `0x92690F`; records at `+0x54`,
/// `0x926941`; the record's min.x ≤ max.x unsigned, `ja` at `0x926951`: here a body holding child
/// records, which [`CollisionBody`] holds only beside a record `FUN_008EF520` wrote) (`0x92690F`..`0x926A22`: record n copied to slot `sortIndex` while n < 0x100
/// and to slot n from there (`0x926973`, `jge`), its key written; a list of 0x100 records or more is
/// then sorted, `0x926A22`), else every enabled child's getAabb at the body's transform with the full
/// tolerance, quantised (`0x926AF9`..`0x9273BA`), and a list of more than one record sorted. The sort
/// is `FUN_00928B00` by min.x ([`quicksort_by_u32_key`]). A child cdBody (`+0xC` ≠ 0: the MOPP
/// child of a list, whose container is its `WpMeshShape16`'s) holds no records and takes the second
/// path (`jne 0x926A49` at `0x926930`) over every key of the container (`bvtree_branch.md` §5). The
/// caller's buffer, sized by the container's getNumChildShapes (`0x928662`, `0x9286DC`; the mesh's is
/// `0x725590`), is memory only.
fn child_list(input: &CollisionInput, body: &CdBody, cont: Container) -> Vec<ListRecord> {
    match body.child_aabbs {
        Some(cached) => {
            let mut out = vec![None; cached.len()];
            let mut key = cont.first_key();
            let mut n = 0;
            while key != u32::MAX {
                let src = cached.get(n).unwrap_or_else(|| panic!("FUN_00926900: key {key} past the {} cached records", cached.len()));
                let slot = if n < RANK_LIMIT { usize::from(src.sort_index) } else { n };
                if slot >= out.len() {
                    panic!("FUN_00926900: cached record {n} goes to slot {slot}, past the {} records", out.len());
                }
                if out[slot].is_some() {
                    panic!("FUN_00926900: two cached records go to slot {slot}");
                }
                out[slot] = Some(ListRecord { min: src.min, key, max: src.max });
                n += 1;
                key = cont.next_key(key);
            }
            let mut out: Vec<ListRecord> = out.into_iter().map(|r| r.unwrap_or_else(|| panic!("FUN_00926900: a slot has no record"))).collect();
            if n >= RANK_LIMIT {
                quicksort_by_u32_key(&mut out, |r| r.min[0], 0, n as i32 - 1);
            }
            out
        }
        None => {
            let mut out = Vec::new();
            let mut key = cont.first_key();
            while key != u32::MAX {
                if cont.is_child_enabled(key) {
                    let aabb = cont.child(key).shape().get_aabb(body.transform, input.tolerance);
                    out.push(hit_record(input, &aabb, key));
                }
                key = cont.next_key(key);
            }
            if out.len() > 1 {
                let hi = out.len() as i32 - 1;
                quicksort_by_u32_key(&mut out, |r| r.min[0], 0, hi);
            }
            out
        }
    }
}

/// One 0x20-byte record of a child list from the child's box `aabb` and its key: the tree branch's
/// per-key block of `FUN_00927710` (`0x928264`..`0x9285F1`, `bvtree_branch.md` §4.2) and
/// `FUN_00926900`'s (`0x92735B`..): per lane m = f32(f32(offset + x)·scale) with the low offset
/// (input `+0x20`) for min and the high one (`+0x30`) for max, the clamps at 2147352576
/// (`f32 [0xCDF690]`; NaN takes the constant) and 0 (`f32 [0xB132F0]`), `fistp`; the key overwrites
/// the word of min.w (`0x9285EE`). The word of max.w (`+0x1C`) is read by nothing on these paths and
/// is not kept.
pub fn hit_record(input: &CollisionInput, aabb: &Aabb, key: u32) -> ListRecord {
    let (min, max) = quantize_aabb(input, &aabb.min, &aabb.max);
    ListRecord { min, key, max }
}

/// Whether record c overlaps b in y and z: none of (b.max.y − c.min.y), (b.max.z − c.min.z),
/// (c.max.y − b.min.y), (c.max.z − b.min.z) has its sign bit (`0x942813`..`0x9428B3`).
fn overlaps_yz(c: &ListRecord, b: &ListRecord) -> bool {
    let d = b.max[1].wrapping_sub(c.min[1]) | b.max[2].wrapping_sub(c.min[2]) | c.max[1].wrapping_sub(b.min[1]) | c.max[2].wrapping_sub(b.min[2]);
    d & 0x8000_0000 == 0
}

/// `FUN_009427D0(L1, n1, L2, n2, out, 0xFFF, &overflow)`, the one-axis sweep over two lists sorted by
/// min.x, each followed by four records of min.x 0xFFFFFFFF. While both counts last: with a.min.x >
/// b.min.x (unsigned, `0x9427F5`), when a.min.x < b.max.x the records of L1 from a are taken in groups
/// of four against b while the group's first min.x < b.max.x (`0x942997`, `jb`); the first record of a
/// group is emitted (c.key, b.key) on its y/z overlap alone, the other three also need c.min.x ≤
/// b.max.x (`ja` at `0x94290E`, `0x942939`, `0x942964`); then b advances. Otherwise the same with the
/// roles swapped, emitting (a.key, c.key), and a advances. The loop ends when the count of the list
/// that advanced reaches 0 (`0x942B67`).
///
/// The exe's rule for more than 0xFFF pairs: a pair is stored only while the write pointer is below
/// `out + 8·0xFFF` (`cmp ebx, [esp+0x3C]; jae` at `0x9428C9`, `0x942910`, `0x94293B`, `0x942966`, and
/// at `0x942A82`, `0x942AC4`, `0x942AEE`, `0x942B18` in the other branch); past it the sweep goes on
/// and only adds 1 to the overflow counter (`0x9428ED`, …). `FUN_00927710` zeroes that counter at `0x9287E5`, passes its
/// address and never reads it again (`0x928846`..`0x928A01`), so the first 0xFFF pairs in emission
/// order are kept and the rest are dropped (`bvtree_branch.md` §1, §6).
pub fn sweep(l1: &[ListRecord], l2: &[ListRecord]) -> Vec<(u32, u32)> {
    let sentinel = ListRecord { min: [SENTINEL_MIN_X, 0, 0], key: 0, max: [0; 3] };
    let pad = |l: &[ListRecord]| -> Vec<ListRecord> {
        let mut v = l.to_vec();
        v.extend([sentinel; 4]);
        v
    };
    let (la, lb) = (pad(l1), pad(l2));
    let mut pairs = Vec::new();
    let mut emit = |p: (u32, u32)| {
        if pairs.len() < MAX_PAIRS {
            pairs.push(p);
        }
    };
    let (mut ia, mut ib) = (0usize, 0usize);
    let (mut n1, mut n2) = (l1.len() as i32, l2.len() as i32);
    if n1 <= 0 || n2 <= 0 {
        return pairs;
    }
    loop {
        let (a, b) = (la[ia], lb[ib]);
        if a.min[0] > b.min[0] {
            if a.min[0] < b.max[0] {
                let mut g = ia;
                loop {
                    for (j, c) in la[g..g + 4].iter().enumerate() {
                        if overlaps_yz(c, &b) && (j == 0 || c.min[0] <= b.max[0]) {
                            emit((c.key, b.key));
                        }
                    }
                    g += 4;
                    if la[g].min[0] >= b.max[0] {
                        break;
                    }
                }
            }
            ib += 1;
            n2 -= 1;
            if n2 <= 0 {
                break;
            }
        } else {
            if b.min[0] < a.max[0] {
                let mut g = ib;
                loop {
                    for (j, c) in lb[g..g + 4].iter().enumerate() {
                        if overlaps_yz(c, &a) && (j == 0 || c.min[0] <= a.max[0]) {
                            emit((a.key, c.key));
                        }
                    }
                    g += 4;
                    if lb[g].min[0] >= a.max[0] {
                        break;
                    }
                }
            }
            ia += 1;
            n1 -= 1;
            if n1 <= 0 {
                break;
            }
        }
    }
    pairs
}

/// What `FUN_00907ED0(cdBody)` answers (`0x907ED0`..`0x907EE2`): 0 unless the shape's type (`+0x0C`)
/// is 11, else the MOPP's child collection (`+0x34`), of which `FUN_00927710` reads the type and, of
/// a list, the child count (`+0x1C`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoppChild {
    /// The shape is not a MOPP: 0.
    None,
    /// A list (type 10) of this many children (`+0x1C`, read signed).
    List(i32),
    /// A collection of another type (a `WpMeshShape16` is type 22).
    Other(u8),
}

/// What `FUN_00927710` reads of one cdBody to choose its branch (`0x927759`..`0x927845`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TreeSide {
    /// The alternate-type word of the shape's type (`dispatcher + 0x110 + 4·type`; `0x927768` for A,
    /// `0x927777` for B).
    pub alternate_type: u32,
    /// The cdBody is a root collidable (`+0x0C` = 0) whose child records pointer (`+0x44`) is set
    /// (`0x92779E`..`0x9277AE` for A, `0x9277B0`..`0x9277C0` for B).
    pub root_with_child_aabbs: bool,
    /// `FUN_00907ED0` of the cdBody.
    pub mopp_child: MoppChild,
    /// The motion state's objectRadius (`[+0x08] + 0xA0`).
    pub object_radius: f32,
}

/// The branch of `FUN_00927710` and the byte `[esp+0x1B]` it leaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    /// The tree branch `0x9278AC` (at least one shape is a bv-tree); otherwise both child lists are
    /// enumerated (`0x928662`; `test [esp+0x4F], bl; jne` at `0x9278A2`).
    pub tree: bool,
    /// `[esp+0x1B]`: B's tree is queried with A's box and A's children are enumerated; when clear, A's
    /// tree with B's box. Written also when the tree branch is not taken.
    pub query_b: bool,
}

/// The choice of the queried tree (`0x927759`..`0x927845`, `bvtree_branch.md` §2). With notBv = the
/// complement of bit 9 (BV_TREE) of a side's alternate-type word: when either side is not a bv-tree
/// (`or al, bl; je` at `0x927791`) the byte is notBvA (`0x927795`), so the one bv-tree is queried.
/// With two bv-trees: a side that is a root collidable with child records, when the other is not
/// (`cmp dl, al; jne` at `0x9277C2`), has the other's tree queried (the byte is A's test, `0x927842`);
/// else by `FUN_00907ED0` of each: two MOPPs over lists compare the child counts signed, `setle` on
/// (A's, B's) (`0x927803`..`0x927809`); one MOPP over a list (`or cl, dl; jne` at `0x927810`) gives
/// A's test (`0x927842`); neither compares the objectRadius, `fld rA; fld rB; fcompp; test ah, 1`
/// (`0x92781C`..`0x927840`): C0, set on rB < rA and on unordered, gives 0, otherwise 1 (a tie
/// queries B's tree).
pub fn select_tree(a: &TreeSide, b: &TreeSide) -> Selection {
    let not_bv = |s: &TreeSide| !(s.alternate_type >> ALT_BV_TREE) & 1 != 0;
    let (not_bv_a, not_bv_b) = (not_bv(a), not_bv(b));
    let query_b = if not_bv_b || not_bv_a {
        not_bv_a
    } else if a.root_with_child_aabbs != b.root_with_child_aabbs {
        a.root_with_child_aabbs
    } else {
        match (a.mopp_child, b.mopp_child) {
            (MoppChild::List(na), MoppChild::List(nb)) => na <= nb,
            (MoppChild::List(_), _) => true,
            (_, MoppChild::List(_)) => false,
            _ => b.object_radius >= a.object_radius,
        }
    };
    Selection { tree: !(not_bv_b && not_bv_a), query_b }
}

/// [`select_tree`]'s reading of a cdBody. The port's collidable holds its child records only where
/// `FUN_008EF520` wrote them ([`CollisionBody::child_aabbs`]), not the pointer `+0x44` itself, so a
/// root collidable with a bv-tree shape and no records is a hard error (the pointer of a body whose
/// record the batch add invalidated is not known here); for any other shape the field is not read.
fn tree_side(body: &CdBody) -> TreeSide {
    let t = body.shape.shape_type();
    let root_with_child_aabbs = match (body.parent, body.child_aabbs) {
        (Some(_), _) => false,
        (None, Some(_)) => true,
        (None, None) if has_alternate_type(t, ALT_BV_TREE) => panic!("FUN_00927710 0x9277A4: a root collidable of bv-tree shape type {t} without child records; whether its +0x44 pointer is set is not held by the port"),
        (None, None) => false,
    };
    let mopp_child = match body.shape {
        CdShape::Mopp(_) => MoppChild::Other(SHAPE_TRIANGLE_COLLECTION),
        CdShape::List(_) | CdShape::Convex(_) | CdShape::Triangle(_) => MoppChild::None,
    };
    TreeSide { alternate_type: ALTERNATE_TYPES[usize::from(t)], root_with_child_aabbs, mopp_child, object_radius: body.object_radius }
}

/// `FUN_00907EC0(cdBody)`: the shape's getContainer (vtable `+0x14`). The list's is its own container
/// (`list + 0x10`); the MOPP's (`0xA0CC90`) is its child collection's (`0x8CBDC0`: the
/// `WpMeshShape16`'s at `+0x10`).
fn container<'a>(body: &CdBody<'a>) -> Container<'a> {
    match body.shape {
        CdShape::List(l) => Container::List(l),
        CdShape::Mopp(m) => Container::Mesh(&m.mesh),
        other => panic!("agent3 #9 (0x927710) on a cdBody of shape type {}: FUN_00907EC0 takes its container, and the port has the list's and the MOPP's", other.shape_type()),
    }
}

/// `FUN_00907EF0(q, t, T, lin, input, NULL, keys, 0x1000)` on its discrete path (`0x908460`..`0x908989`;
/// `query_path.md` §4.2, `bvtree_branch.md` §3) for a query body `q` and a tree body `t`, T mapping
/// q's frame to t's: q's whole shape's getAabb under T with f32(tolerance·0.5) (`0x908460`..`0x908483`);
/// the tree's keys for that box (vtable `+0x28`: the MOPP's slot 10 `FUN_00A12800`, the integer machine
/// of `mercs2_formats::mopp::query_aabb` with its clamp to the code's frame); sorted ascending unsigned
/// (`FUN_008BEC50`, which keeps duplicates). A count that reaches the 0x1000-key buffer (`cmp esi, edi;
/// jl` at `0x908936`) takes the collection filter's overflow callback (`input.filter.vtbl[+8]`,
/// `0x90893A`..`0x908969`), which is not read: a hard error.
fn query_tree(ctx: &Ctx, q: &CdBody, tree: &CdBody, t: &Transform) -> Vec<u32> {
    let CdShape::Mopp(mopp) = tree.shape else { panic!("FUN_00907EF0: the tree body's shape type {} is not a MOPP; only the MOPP's query (vtable +0x28, FUN_00A12800) is ported", tree.shape.shape_type()) };
    let tol = st(ld(ctx.input.tolerance) * HALF);
    let aabb = q.shape.get_aabb(t, tol);
    let mut keys = query_aabb(&mopp.code, &mopp.info, [aabb.min[0], aabb.min[1], aabb.min[2]], [aabb.max[0], aabb.max[1], aabb.max[2]]).unwrap_or_else(|e| panic!("FUN_00A12800: {e}"));
    if keys.len() >= MAX_KEYS {
        panic!("FUN_00907EF0: {} MOPP keys reach the {MAX_KEYS}-key buffer; the collection filter's overflow callback (input.filter vtable +8, 0x90893A..0x908969) is not read", keys.len());
    }
    keys.sort_unstable();
    keys
}

/// The tree branch's hit list (`0x9279BF`..`0x928661`, `bvtree_branch.md` §4.1): per key in the
/// query's ascending order, the tree container's child (`+0x14`), its getAabb at the tree body's
/// transform with the full tolerance (`0x927AC2`..`0x927AE6`), the record ([`hit_record`]); no
/// isChildEnabled call. More than one record is sorted by `FUN_00928B00` (`0x928636`..`0x92865D`).
fn hit_list(input: &CollisionInput, tree: &CdBody, cont: Container, keys: &[u32]) -> Vec<ListRecord> {
    let mut out: Vec<ListRecord> = keys.iter().map(|&key| hit_record(input, &cont.child(key).shape().get_aabb(tree.transform, input.tolerance), key)).collect();
    if out.len() > 1 {
        let hi = out.len() as i32 - 1;
        quicksort_by_u32_key(&mut out, |r| r.min[0], 0, hi);
    }
    out
}

/// agent3 #9 process `FUN_00927710(in3, entry, data, NULL, output)` on two cdBodies whose shapes have
/// containers (lists, or the MOPP children of lists). The branch and the queried tree by
/// [`select_tree`]. Neither a bv-tree (`0x928662`): A's child list, then B's when A has records. The
/// tree branch (`0x9278AC`): the tree body's keys for the other body's box ([`query_tree`]: B's tree
/// with A's box under bTa = `FUN_008931E0`(aTb), `0x9278E3`..`0x927919`, or A's tree with B's box
/// under aTb, `0x927944`..`0x927998`), their records ([`hit_list`]), and the other body's child list
/// when there is a hit (`test edi, edi; je` at `0x9286D8`). Then the sweep with A's list first: the
/// hit list is A's when the tree body is A (`cmp [esp+0x7C], [esi]` at `0x9287DF`: `0x928811`, else
/// `0x92883A`); the pairs sorted ascending by (word0, word1) unsigned (`FUN_00928CE0`); the merge with
/// the child stream (`FUN_0090CF30` with A's and B's containers).
fn list_list(ctx: &Ctx, in3: &In3, children: &mut Vec<ChildEntry>, output: &mut ProcessOutput, mgr: &mut IslandMgr) {
    if ctx.quality.use_continuous_physics != 0 {
        unported_continuous("FUN_00926900", "the swept expansion", "the lists take the discrete expansion");
    }
    let selection = select_tree(&tree_side(in3.a), &tree_side(in3.b));
    let (cont_a, cont_b) = (container(in3.a), container(in3.b));
    let mut pairs = if !selection.tree {
        let la = child_list(ctx.input, in3.a, cont_a);
        let lb = if la.is_empty() { Vec::new() } else { child_list(ctx.input, in3.b, cont_b) };
        sweep(&la, &lb)
    } else if selection.query_b {
        let keys = query_tree(ctx, in3.a, in3.b, &inverse(&in3.a_t_b));
        let hits = hit_list(ctx.input, in3.b, cont_b, &keys);
        let others = if hits.is_empty() { Vec::new() } else { child_list(ctx.input, in3.a, cont_a) };
        sweep(&others, &hits)
    } else {
        let keys = query_tree(ctx, in3.b, in3.a, &in3.a_t_b);
        let hits = hit_list(ctx.input, in3.a, cont_a, &keys);
        let others = if hits.is_empty() { Vec::new() } else { child_list(ctx.input, in3.b, cont_b) };
        sweep(&hits, &others)
    };
    pairs.sort_unstable();
    merge_children(ctx, in3, cont_a, cont_b, &pairs, children, output, mgr);
}

/// `FUN_0090CF30`: the pairs (keyA-first order, then (−1, −1)) against the old stream (its END entry
/// (−1, −1) implicit), with the comparator that orders by keyB first (`0x90D10F` `ja`, `0x90D115`
/// `jbe`): equal → the entry is kept and processed; pair keyB above the entry's, or equal keyB and
/// pair keyA above → the old entry is destroyed (agent3 slot 1) and the pair compared again; else a
/// new entry, processed in the same step. Each pair's cdBodies are the children of A's and B's
/// containers for its keys (a list's child shape, or the triangle a mesh builds for the key).
fn merge_children(ctx: &Ctx, in3: &In3, cont_a: Container, cont_b: Container, pairs: &[(u32, u32)], children: &mut Vec<ChildEntry>, output: &mut ProcessOutput, mgr: &mut IslandMgr) {
    let mut old = std::mem::take(children).into_iter().peekable();
    let end = (u32::MAX, u32::MAX);
    let mut pi = 0;
    loop {
        let (ka, kb) = pairs.get(pi).copied().unwrap_or(end);
        let (ea, eb) = old.peek().map(|e| (e.key_a, e.key_b)).unwrap_or(end);
        if (ka, kb) == end && (ea, eb) == end {
            break;
        }
        if kb > eb || (kb == eb && ka > ea) {
            let mut e = old.next().unwrap_or_else(|| panic!("FUN_0090CF30: destroy past the END entry"));
            e.agent.destroy(mgr);
            continue;
        }
        let (child_a, child_b) = (cont_a.child(ka), cont_b.child(kb));
        let cd_a = CdBody::child(in3.a, child_a.shape(), ka);
        let cd_b = CdBody::child(in3.b, child_b.shape(), kb);
        let child_in3 = in3.with(&cd_a, &cd_b);
        let mut e = if kb == eb && ka == ea { old.next().unwrap_or_else(|| panic!("FUN_0090CF30: the END entry matched a pair")) } else { new_child(ctx, &child_in3, cont_a, cont_b) };
        process_child(ctx, &child_in3, &mut e.agent, TimMachine::ListChild, ("0x90D415", "0x90D570"), output, mgr);
        children.push(e);
        pi += 1;
    }
}

/// A new child entry for in3's two container children (`0x90D169`..`0x90D2F3`): `FUN_006AF0D0` filters
/// with a = B's child info, b = A's, each its container's getCollisionFilterInfo for the key
/// (`query_path.md` §3.6; a mesh answers 0 for every triangle); rejected → NULL `{0, 0, 0, 0x10, kA,
/// kB}`; accepted → [`new_agent`] of agent3 type tbl[typeA][typeB].
fn new_child(ctx: &Ctx, in3: &In3, cont_a: Container, cont_b: Container) -> ChildEntry {
    let (ka, kb) = (in3.a.key(), in3.b.key());
    let (ia, ib) = (cont_a.collision_filter_info(ka), cont_b.collision_filter_info(kb));
    let agent = if ctx.filter.is_collision_enabled(ib, ia) { new_agent(ctx, in3, "FUN_0090CF30", "0x90D570") } else { Child::Null };
    ChildEntry { key_a: ka, key_b: kb, agent }
}

/// The agent of a new child entry on in3 (`FUN_0090CF30` `0x90D20B`.., `FUN_0090C290` `0x90C535`..):
/// t = tbl[A.type][B.type], flip = (agent3[t] `+0x40` = 2) only (`0x90D246`, `0x90C572`), command 4
/// when agent3[t] slot 10 ≠ 0, plus 1 on a flip: #10 → command 4, its create on in3; #3 → command 2,
/// #2 → command 3, #9 → command 2 (record `+0x40` = 0, slot 10 = 0), each the create `0x925540` (an
/// empty stream). A flipped TIM entry (command 5, `cmd5_site`) and every other type are hard errors
/// (`site`).
fn new_agent(ctx: &Ctx, in3: &In3, site: &str, cmd5_site: &str) -> Child {
    let (ta, tb) = (in3.a.shape.shape_type(), in3.b.shape.shape_type());
    let t = agent3_type(ctx.quality.use_continuous_physics != 0, ta, tb);
    let r = agent3_record(t);
    let flip = r.flip == FLIP;
    if flip && r.sep_normal != 0 {
        panic!("{site}: shape types ({ta}, {tb}) dispatch to agent3 #{t}, a flipped TIM entry (command 5, {cmd5_site}), which is not ported");
    }
    match t {
        AGENT_CONVEX => Child::Convex(create_convex(ctx, in3)),
        AGENT_BV_TREE => Child::BvTree { flipped: false, stream: Vec::new() },
        AGENT_BV_TREE_FLIPPED => Child::BvTree { flipped: true, stream: Vec::new() },
        AGENT_LIST_LIST => Child::ListList { stream: Vec::new() },
        _ => {
            unported_agent(site, t, ta, tb);
            Child::Null
        }
    }
}

/// One child entry's process (`FUN_0090CF30` and `FUN_0090C290` dispatch on the command): command 0
/// nothing (`0x90DB33`, `0x90CCDD`); command 2 agent3 #3 on in3 (`0x90D38B`, `0x90C68B`: `process(&in3',
/// e, e + 0x10, NULL, output)`); command 3 the same on `FUN_0090C140`'s flipped input, mirrored
/// ([`mirrored`]; `sites.0`); command 4 the TIM step of `machine`. A command-2 entry of agent3 #9
/// is the same call with #9's process, `FUN_00927710` on in3's child cdBodies.
fn process_child(ctx: &Ctx, in3: &In3, agent: &mut Child, machine: TimMachine, sites: (&str, &str), output: &mut ProcessOutput, mgr: &mut IslandMgr) {
    match agent {
        Child::Null => {}
        Child::ListList { stream } => list_list(ctx, in3, stream, output, mgr),
        Child::BvTree { flipped: false, stream } => bv_tree(ctx, in3, stream, output, mgr),
        Child::BvTree { flipped: true, stream } => {
            let flipped = in3.flipped();
            let mut fm = mgr.flipped();
            mirrored(sites.0, output, |out| bv_tree(ctx, &flipped, stream, out, &mut fm));
        }
        Child::Convex(tim) => tim_step(ctx, in3, tim, machine, output, mgr),
    }
}

/// agent3 #3 process `FUN_009089A0` (also #2's) on in3 = (convex, MOPP): bTa = `FUN_008931E0`(aTb);
/// the query box `FUN_00907EF0` (discrete: A's getAabb at bTa with f32(tolerance·0.5),
/// `0x908460`..`0x908476`); the MOPP's keys (slot 10, `mercs2_formats::mopp::query_aabb`), sorted
/// ascending unsigned (`FUN_008BEC50`; equal keys are equal values, so the order is total); then the
/// 1n machine over the MOPP's `WpMeshShape16`.
fn bv_tree(ctx: &Ctx, in3: &In3, stream: &mut Vec<KeyEntry>, output: &mut ProcessOutput, mgr: &mut IslandMgr) {
    let (CdShape::Convex(_), CdShape::Mopp(mopp)) = (in3.a.shape, in3.b.shape) else {
        panic!("agent3 #3 (0x9089A0) on shape types ({}, {})", in3.a.shape.shape_type(), in3.b.shape.shape_type())
    };
    let keys = query_tree(ctx, in3.a, in3.b, &inverse(&in3.a_t_b));
    one_n(ctx, in3, Container::Mesh(&mopp.mesh), &keys, stream, output, mgr);
}

/// agent3 #8 process `0x925410` on in3 = (convex, list): the keys k of 0..childInfo size (`list +
/// 0x1C`) ascending with k ≥ 256 or the enabledChildren bit (`0x925490`..`0x9254BA`, the test of
/// isChildEnabled `0x417620` inline), with no AABB cull; then the 1n machine with the list's container
/// (`0x9254BC`..`0x9254DD`). The container's isWeldingEnabled `0x41BC30` installs the 1n welding
/// buffer, which with collisionInput `+0x68` = 0 changes no number (`n5/tim.md` §3).
fn shape_list(ctx: &Ctx, in3: &In3, stream: &mut Vec<KeyEntry>, output: &mut ProcessOutput, mgr: &mut IslandMgr) {
    let CdShape::List(list) = in3.b.shape else { panic!("agent3 #8 (0x925410) on a cdBodyB of shape type {}", in3.b.shape.shape_type()) };
    let n = u32::try_from(list.children.len()).unwrap_or_else(|_| panic!("a list of {} children", list.children.len()));
    let keys: Vec<u32> = (0..n).filter(|&k| list.is_child_enabled(k)).collect();
    one_n(ctx, in3, Container::List(list), &keys, stream, output, mgr);
}

/// The getPenetrations of the list's agent2 records (#17, #18; `0x8ACF30` is #16's and #19's adapter
/// with the arguments swapped), `0x8AC970(X = the list's cdBody, Y, input, collector)`, the sibling of
/// agent3 #8 above over the same container:
/// - the container (X's shape vtable `+0x14`: the list's at `+0x10`); keys from getFirstKey
///   (`+0x08`) by getNextKey (`+0x0C`) until −1, so 0..n−1 ascending (`0x8AC9D7`..`0x8ACA55`);
/// - per key the collection filter `0x6AF110(input, Y, X, container, key)` (the input's `+8` slot 1):
///   the bit of the child's info (container `+0x10`) in the word of Y's (Y the queried cdBody,
///   [`PenBody::query_filter_info`]); isChildEnabled (`+0x18`) is not called;
/// - an accepted key's child cdBody {getChildShape (`+0x14`), the key, X's transform, parent X}
///   (`0x8ACA0F`..`0x8ACA28`) and the dispatch of (child, Y) with the same collector.
pub(crate) fn list_penetrations<H: Copy>(x: &PenBody<H>, y: &PenBody<H>, input: &PenInput, out: &mut Collector<H>, flip: bool) -> Result<(), String> {
    let CdShape::List(list) = x.shape else {
        return Err(format!("0x8AC970 on a cdBodyA of shape type {}, which is not the game's list", x.shape.shape_type()));
    };
    let cont = Container::List(list);
    let query_info = y.query_filter_info()?;
    let mut key = cont.first_key();
    while key != u32::MAX {
        if input.filter.is_collision_enabled(cont.collision_filter_info(key), query_info) {
            let child = cont.child(key);
            let body = PenBody { shape: child.shape(), key, transform: x.transform, parent: Some(x), root: None };
            penetrations::dispatch(&body, y, input, out, flip)?;
        }
        key = cont.next_key(key);
    }
    Ok(())
}

/// The getPenetrations of the bv-tree's agent2 records (#6, #7, #9, #10, #12, #14, #15, #46; `0x8BEAD0`
/// is the adapter with the arguments swapped), `0x8C79E0(A, B = the MOPP's cdBody, input, collector)`,
/// the sibling of agent3 #3 above:
/// - T = `FUN_008933D0`(B's transform, A's) = B⁻¹·A ([`a_inverse_times_b`], `0x8C7A28`..`0x8C7A39`);
///   A's getAabb under T with the input's tolerance in full (`0x8C7A43`);
/// - the MOPP's keys for that box through its vtable `+0x2C` `0xA12380` (the clamp and the interpreter
///   `0xA49960`, `mercs2_formats::mopp::query_aabb`), in the order the interpreter emits them, unsorted,
///   the array unbounded (it grows, `0x88CF20`);
/// - per key in that order the collection filter `0x6AF110(input, A, B, container, key)`: the bit of the
///   triangle's info (0, `0x811D30`) in the word of A's; an accepted key's triangle
///   (`0x725600`) as the cdBody {the triangle, the key, B's transform, parent B} and the dispatch of
///   (A, triangle) with the same collector (`0x8C7B06`..`0x8C7B85`).
pub(crate) fn mopp_penetrations<H: Copy>(a: &PenBody<H>, b: &PenBody<H>, input: &PenInput, out: &mut Collector<H>, flip: bool) -> Result<(), String> {
    let CdShape::Mopp(mopp) = b.shape else {
        return Err(format!("0x8C79E0 on a cdBodyB of shape type {}, which is not a MOPP", b.shape.shape_type()));
    };
    let t = a_inverse_times_b(&b.transform, &a.transform);
    let aabb = a.shape.get_aabb(&t, input.tolerance);
    let keys = query_aabb(&mopp.code, &mopp.info, [aabb.min[0], aabb.min[1], aabb.min[2]], [aabb.max[0], aabb.max[1], aabb.max[2]]).map_err(|e| format!("0xA12380: {e}"))?;
    let cont = Container::Mesh(&mopp.mesh);
    let query_info = a.query_filter_info()?;
    for key in keys {
        if input.filter.is_collision_enabled(cont.collision_filter_info(key), query_info) {
            let tri = TriangleShape::try_of_key(&mopp.mesh, key)?;
            let body = PenBody { shape: CdShape::Triangle(&tri), key, transform: b.transform, parent: Some(b), root: None };
            penetrations::dispatch(a, &body, input, out, flip)?;
        }
    }
    Ok(())
}

/// The shape container a 1n machine walks (`cont`), and each of the two agent #9 takes
/// (`FUN_00907EC0`).
#[derive(Clone, Copy)]
enum Container<'a> {
    /// A MOPP's `WpMeshShape16` (container vtable `0xBD2404`).
    Mesh(&'a MeshShape),
    /// The game's list (container vtable `0xBA8C6C` at `list + 0x10`).
    List(&'a ListShape),
}

/// A container's child shape: a triangle the collection builds for the key, or a list child.
enum ContainerChild<'a> {
    Triangle(TriangleShape),
    Shape(&'a ChildShape),
}

impl ContainerChild<'_> {
    /// The child as a cdBody's shape.
    fn shape(&self) -> CdShape<'_> {
        match self {
            ContainerChild::Triangle(t) => CdShape::Triangle(t),
            ContainerChild::Shape(s) => CdShape::of_child(s),
        }
    }
}

impl<'a> Container<'a> {
    /// getFirstKey (container `+0x08`, `0x6D5640` for both).
    fn first_key(&self) -> u32 {
        match self {
            Container::Mesh(_) => collection_first_key(),
            Container::List(l) => l.first_key(),
        }
    }

    /// getNextKey (container `+0x0C`: `0x7255B0`, `0x417600`).
    fn next_key(&self, key: u32) -> u32 {
        match self {
            Container::Mesh(m) => collection_next_key(m, key),
            Container::List(l) => l.next_key(key),
        }
    }

    /// isChildEnabled (container `+0x18`: the mesh's `0x954180` is `mov eax, 1; ret 4`; the list's
    /// `0x417620`).
    fn is_child_enabled(&self, key: u32) -> bool {
        match self {
            Container::Mesh(_) => true,
            Container::List(l) => l.is_child_enabled(key),
        }
    }

    /// getChildShape (container `+0x14`: `0x725600`, `0x8C8830`).
    fn child(&self, key: u32) -> ContainerChild<'a> {
        match self {
            Container::Mesh(m) => ContainerChild::Triangle(TriangleShape::of_key(m, key)),
            Container::List(l) => ContainerChild::Shape(&l.child(key).shape),
        }
    }

    /// getCollisionFilterInfo (container `+0x10`: `0x811D30` answers 0, `0x8C8840` childInfo[key] `+4`).
    fn collision_filter_info(&self, key: u32) -> u32 {
        match self {
            Container::Mesh(_) => TRIANGLE_COLLISION_FILTER_INFO,
            Container::List(l) => l.collision_filter_info(key),
        }
    }
}

/// `FUN_0090C290` over the sorted keys (−1 terminated) against the old stream (its END entry, key −1,
/// implicit): equal → kept and dispatched; key below the entry's → a new entry, dispatched in the same
/// step; above → the old entry destroyed (agent3 slot 1) and the key compared again
/// (`support_and_tim.md` §2.2). Each key's input is in3 with bodyB = {getChildShape(key), key, B's
/// motion, parent = B}. A new key: the filter `FUN_006AF110` (a = the container's info for the key,
/// b = [`filter_info_a`]) rejects → NULL `{0, 0, 0, 0x10, −1, key}` (`0x90C620`); else [`new_agent`].
/// The dispatch table `0x90CF10`: 0, 1 → `0x90CCDD`, 2 → `0x90C68B`, 3 → `0x90C6E6`, 4 → `0x90CAEB`,
/// 5 → `0x90C812`, 6 → `0x90C64B`. A new sector's start (`0x90CD5C`) is memory only.
fn one_n(ctx: &Ctx, in3: &In3, cont: Container, keys: &[u32], stream: &mut Vec<KeyEntry>, output: &mut ProcessOutput, mgr: &mut IslandMgr) {
    let mut old = std::mem::take(stream).into_iter().peekable();
    let mut ki = 0;
    loop {
        let key = keys.get(ki).copied().unwrap_or(u32::MAX);
        let ek = old.peek().map(|e| e.key).unwrap_or(u32::MAX);
        if key == u32::MAX && ek == u32::MAX {
            break;
        }
        if key > ek {
            let mut e = old.next().unwrap_or_else(|| panic!("FUN_0090C290: destroy past the END entry"));
            e.agent.destroy(mgr);
            continue;
        }
        let child = cont.child(key);
        let cd_b = CdBody::child(in3.b, child.shape(), key);
        let key_in3 = in3.with(in3.a, &cd_b);
        let mut e = if key == ek {
            old.next().unwrap_or_else(|| panic!("FUN_0090C290: the END entry matched a key"))
        } else {
            let accept = match filter_info_a(in3.a) {
                FilterA::Accept => true,
                FilterA::Info(ia) => ctx.filter.is_collision_enabled(cont.collision_filter_info(key), ia),
            };
            let agent = if accept { new_agent(ctx, &key_in3, "FUN_0090C290", "0x90C812") } else { Child::Null };
            KeyEntry { key, agent }
        };
        process_child(ctx, &key_in3, &mut e.agent, TimMachine::OneN, ("0x90C6E6", "0x90C812"), output, mgr);
        stream.push(e);
        ki += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hkp::input::QualityInputs;

    use super::OPENING_LEVEL_LAYER_TABLE as CAPTURED_LAYER_TABLE;

    /// The captured filter: of the boat's list children (`0x1ED44E00`: 0x00B7001D for 0–10 and 12,
    /// 0x00B7001C for 11) only child 11 collides with the terrain list's child (`0x1EC51D00`:
    /// 0x00050001), and child 11 with a terrain triangle (info 0).
    #[test]
    fn the_captured_filter_admits_only_hull_11_against_terrain() {
        let f = GroupFilter { layer_table: CAPTURED_LAYER_TABLE };
        assert!(f.is_collision_enabled(0x0005_0001, 0x00B7_001C));
        assert!(!f.is_collision_enabled(0x0005_0001, 0x00B7_001D));
        assert!(f.is_collision_enabled(TRIANGLE_COLLISION_FILTER_INFO, 0x00B7_001C));
        // A shared nonzero system group rejects whatever the layers say.
        assert!(!f.is_collision_enabled(0x00B7_0001, 0x00B7_001C));
        // Two different nonzero subsystem ids reject.
        assert!(!f.is_collision_enabled(0x0005_0021, 0x00B7_005C));
    }

    fn rec(key: u32, min: [u32; 3], max: [u32; 3]) -> ListRecord {
        ListRecord { min, key, max }
    }

    /// `0x908C60` on a list-vs-list entry reaches every TIM in its streams (`0x90A9F0`): time −1.0 and a zero
    /// separating normal; the agent's cache and manifold stay.
    #[test]
    fn the_invalidation_reaches_every_tim_and_keeps_the_agents() {
        let cache = crate::hkp::gsk::GskCache { vertex_ids: [1, 2, 3, 4], dim_a: 1, dim_b: 2, max_dims: 0x12, flags: 0 };
        let kept = ConvexAgent { cache, manifold: crate::hkp::manifold::Manifold::empty() };
        let tim = || Child::Convex(Tim { time: 0.25, sep: [0.0, 1.0, 0.0, 0.5], agent: kept.clone() });
        let stream = vec![KeyEntry { key: 3, agent: tim() }, KeyEntry { key: 4, agent: Child::Null }];
        let children = vec![
            ChildEntry { key_a: 0, key_b: 0, agent: tim() },
            ChildEntry { key_a: 0, key_b: 1, agent: Child::BvTree { flipped: false, stream } },
        ];
        let mut entry = AgentEntry { id: 1, a: 0, b: 1, manager: 0, quality: 3, agent: TopAgent::ListList(children) };
        entry.invalidate_times();
        let TopAgent::ListList(children) = &entry.agent else { panic!("the entry keeps its agent") };
        let Child::BvTree { stream, .. } = &children[1].agent else { panic!("the child keeps its agent") };
        for agent in [&children[0].agent, &stream[0].agent] {
            let Child::Convex(t) = agent else { panic!("the child keeps its agent") };
            assert_eq!((t.time, t.sep), (NEW_ENTRY_TIME, [0.0; 4]));
            assert_eq!(t.agent.cache, cache);
        }
        assert!(matches!(stream[1].agent, Child::Null));
    }

    /// The sweep's x test is strict for the first record of a group of four and non-strict for the
    /// other three (`0x942804`/`0x942997` against `0x94290E`/`0x942939`/`0x942964`); y/z are inclusive.
    /// No retail gate (the capture's terrain list has one record).
    #[test]
    fn the_sweep_is_strict_on_the_group_head_only() {
        let b = rec(100, [10, 0, 0], [20, 10, 10]);
        // L1 sorted by min.x: a0 starts after b's min.x, a1 touches b's max.x exactly.
        let l1 = [rec(0, [15, 0, 0], [30, 10, 10]), rec(1, [20, 0, 0], [30, 10, 10]), rec(2, [25, 0, 0], [30, 10, 10])];
        assert_eq!(sweep(&l1, &[b]), [(0, 100), (1, 100)]);
        // As the head of a group a record touching b.max.x is not taken.
        assert_eq!(sweep(&[rec(1, [20, 0, 0], [30, 10, 10])], &[b]), []);
        // y/z touching is an overlap; one unit apart is not.
        assert_eq!(sweep(&[rec(3, [15, 10, 10], [30, 20, 20])], &[b]), [(3, 100)]);
        assert_eq!(sweep(&[rec(4, [15, 11, 0], [30, 20, 10])], &[b]), []);
        // Equal min.x takes the other branch: L2's records against a, emitting (a, c).
        assert_eq!(sweep(&[rec(5, [10, 0, 0], [12, 1, 1])], &[rec(7, [10, 0, 0], [11, 1, 1])]), [(5, 7)]);
    }

    /// The quantisation clamps at 2147352576 (NaN included) and at 0 and rounds half to even.
    #[test]
    fn the_quantisation_clamps_and_rounds_to_even() {
        assert_eq!(quantize(0.0, 0.5, 5.0), 2);
        assert_eq!(quantize(0.0, 1.5, 1.0), 2);
        assert_eq!(quantize(-10.0, 4096.0, 0.0), 0);
        // 0x8F01D4 / 0x9273BE: NaN fails `2147352576 > q` and takes the upper clamp.
        assert_eq!(quantize(f32::NAN, 0.0, 1.0), 0x7FFE_0000);
        assert_eq!(quantize(1.0e30, 0.0, 1.0), 2_147_352_576);
        assert_eq!(quantize(-5.0, 1.0, 1.0), 0);
    }

    /// The sort of `FUN_00928B00` / `FUN_008F21A0`, traced by hand on its listing: unsigned keys, and
    /// the exchange order of equal keys (three equal keys come out reversed: the pass swaps the ends
    /// and stops on the middle). No retail gate: the captured lists are of one record or arrive ranked.
    #[test]
    fn the_list_sort_is_unsigned_and_exchanges_equal_keys() {
        let mut keys = [0x8000_0000u32, 1, 0xFFFF_FFFF, 0, 1];
        quicksort_by_u32_key(&mut keys, |k| *k, 0, 4);
        assert_eq!(keys, [0, 1, 1, 0x8000_0000, 0xFFFF_FFFF]);
        let mut recs = [rec(10, [5, 0, 0], [6, 0, 0]), rec(11, [5, 1, 1], [6, 1, 1]), rec(12, [5, 2, 2], [6, 2, 2])];
        quicksort_by_u32_key(&mut recs, |r| r.min[0], 0, 2);
        assert_eq!(recs.map(|r| r.key), [12, 11, 10]);
    }

    /// A list body of `n` convex-translate(sphere) children at x = n − i + 0.5 (radius 0.5, so min.x
    /// quantises to n − i), with the
    /// collision input's scale 1 on x, y, z and 1e9 on w.
    fn sphere_row(n: usize, num_child_shape_aabbs: u16) -> (CollisionBody, CollisionInput) {
        use crate::hkp::shape::{ConvexTranslateShape, ListChild, SphereShape};
        let children = (0..n)
            .map(|i| ListChild { shape: ChildShape::Convex(Convex::Translate(Box::new(ConvexTranslateShape::new(Convex::Sphere(SphereShape { radius: 0.5 }), [(n - i) as f32 + 0.5, 0.0, 0.0, 0.0])))), collision_filter_info: 0 })
            .collect();
        let mut body = CollisionBody::new(0, RootShape::List(ListShape::new(children)), 0, 1);
        body.num_child_shape_aabbs = num_child_shape_aabbs;
        let input = CollisionInput { tolerance: 0.0, aabb32_offset_low: [0.0; 4], aabb32_offset_high: [0.0; 4], aabb32_scale: [1.0, 1.0, 1.0, 1.0e9], step_info: crate::hkp::StepInfo { start_time: 0.0, end_time: 0.0, delta_time: 0.0, inv_delta_time: 0.0 }, flag68: 0 };
        (body, input)
    }

    /// `FUN_008EF520`'s rank tail counts numChildShapeAabbs, not the records (`0x8F11F2`): with 2 of
    /// 3, the first two are ranked by min.x and the third keeps its `+0x1F`, the high byte of
    /// Q_hi(max.w) = fistp(f32(1e9·0.5)) = 0x1DCD6500 → 0x1D. With 300, the first 0x100 records are
    /// ranked by index (`0x8F130A`) and `FUN_00926900`'s cached path places them by rank, the rest by
    /// position, and sorts the 300 by min.x (`0x926A22`). Spec properties (`aabb_update.md` §3,
    /// `query_path.md` §3.2), no retail gate (the captured bodies have 1 and 13 children).
    #[test]
    fn the_rank_tail_counts_num_child_shape_aabbs() {
        let motion = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
        let (mut body, input) = sphere_row(3, 2);
        body.update_aabb(&input, &motion);
        let ranks: Vec<u8> = body.child_aabbs.as_ref().unwrap().iter().map(|r| r.sort_index).collect();
        assert_eq!(ranks, [1, 0, 0x1D]);

        let (mut body, input) = sphere_row(300, 300);
        body.update_aabb(&input, &motion);
        let recs = body.child_aabbs.as_ref().unwrap();
        assert!(recs[..0x100].iter().enumerate().all(|(i, r)| usize::from(r.sort_index) == i));
        assert!(recs[0x100..].iter().all(|r| r.sort_index == 0x1D));
        let t = motion_transform(&motion);
        let Some(RootShape::List(shape)) = &body.shape else { panic!("a list body") };
        let root = CdBody::root(CdShape::List(shape), &t, motion.object_radius, 0, body.child_aabbs.as_deref());
        let list = child_list(&input, &root, Container::List(shape));
        assert_eq!(list.len(), 300);
        assert!(list.windows(2).all(|p| p[0].min[0] <= p[1].min[0]));
        assert_eq!(list.iter().map(|r| r.key).collect::<Vec<_>>(), (0..300u32).rev().collect::<Vec<_>>());
    }

    /// numChildShapeAabbs past the records the child loop wrote reads records the port does not hold;
    /// 0 is the single-AABB path.
    #[test]
    #[should_panic(expected = "the rank tail reads numChildShapeAabbs = 4 records, but the child loop wrote 3")]
    fn a_rank_count_past_the_records_is_refused() {
        let (mut body, input) = sphere_row(3, 4);
        body.update_aabb(&input, &Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2));
    }

    /// The fourth word of the separating-normal gate (`support_and_tim.md` §2.6): the GSK at the
    /// start-of-step transform writes sep = (be41bbdc, 3f6ea3f0, 3e9dffec, 3814e200) (gated in
    /// `gsk.rs`); the PLANE test with the captured linearTimInfo (0x39800000, 0x3B568000, 0xBA000000,
    /// 0x3B85A877) gives the word the winch capture holds at the sub-entry `0x1E35C270 + 0x1C`,
    /// `0xBBE2056A` (`20261021_chris-jacobs-flying-winch`).
    #[test]
    fn the_plane_test_reproduces_the_captured_sep_w() {
        let sep = [0xBE41_BBDCu32, 0x3F6E_A3F0, 0x3E9D_FFEC, 0x3814_E200].map(f32::from_bits);
        let lin = [0x3980_0000u32, 0x3B56_8000, 0xBA00_0000, 0x3B85_A877].map(f32::from_bits);
        assert_eq!(plane_distance(&sep, &lin).to_bits(), 0xBBE2_056A);
    }

    /// `FUN_00909CA0` command 2's linearTimInfo for the first-mission boat against the terrain
    /// (`support_and_tim.md` §2.1, `lintim.txt`): boat motion state `0x1EBB80E0` com0 `+0x40`, com1
    /// `+0x50`, deltaAngle.w `+0x9C`, objectRadius `+0xA0`; terrain `0x1EC16AE0` (com0 = com1, w 0;
    /// deltaAngle 0); stepInfo dt `0x3C881800` (collision input `0x20017E80 + 0x58`). Captured lin:
    /// (0, 0xBB2B4000, 0, 0x3C61CF01).
    #[test]
    fn the_linear_tim_info_reproduces_the_first_mission_words() {
        let mut boat = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
        boat.com0 = [0xC4D7_DFB6u32, 0xC20E_21D0, 0x4501_4C64, 0x4263_B9B8].map(f32::from_bits);
        boat.com1 = [0xC4D7_DFB6u32, 0xC20E_1F23, 0x4501_4C64, 0x4270_C674].map(f32::from_bits);
        boat.delta_angle = [0x3A1A_4088u32, 0xB7C8_AF92, 0x3B05_8C85, 0x3B0B_0391].map(f32::from_bits);
        boat.object_radius = f32::from_bits(0x40CF_EB04);
        let mut terrain = Motion::new_fixed([-1800.0, 0.0, 2200.0, 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1);
        terrain.object_radius = f32::from_bits(0x43A8_76D0);
        let lin = linear_tim_info(&boat, &terrain, f32::from_bits(0x3C88_1800));
        assert_eq!(lin.map(f32::to_bits), [0, 0xBB2B_4000, 0, 0x3C61_CF01]);
    }

    /// The world-time reset's walk (`FUN_0090AAC0`, and `FUN_00908CE0` at top level): a TIM entry
    /// processed at the pre-reset step's end takes the post-reset end, any other time −1.0; NULL entries
    /// are skipped; a top-level command-4 entry's time (`+0x18`) shifts by the same rule
    /// (`0x908D35`..`0x908D5B`). The stepBegin that resets hands the step info it just built
    /// (`0x8F73B8` pushes its local), so an entry the previous step processed (time = that step's end
    /// = this step's start) becomes −1.0. No retail gate: no capture straddles a reset.
    #[test]
    fn the_time_reset_rewrites_tim_entry_times() {
        use crate::hkp::gsk::GskCache;
        use crate::hkp::manifold::Manifold;
        let agent = || ConvexAgent { cache: GskCache { vertex_ids: [0; 4], dim_a: 1, dim_b: 1, max_dims: 0xFF, flags: 0 }, manifold: Manifold::empty() };
        let tim = |time: f32| Tim { time, sep: [0.0; 4], agent: agent() };
        let key = |key: u32, time: f32| KeyEntry { key, agent: Child::Convex(tim(time)) };
        let stream = vec![key(5, 63.01), key(6, 63.0), KeyEntry { key: 7, agent: Child::Null }, key(8, -1.0)];
        let mut entries = vec![
            AgentEntry {
                id: 0,
                a: 0,
                b: 1,
                manager: 0,
                quality: 1,
                agent: TopAgent::ListList(vec![ChildEntry { key_a: 0, key_b: 0, agent: Child::Null }, ChildEntry { key_a: 11, key_b: 0, agent: Child::BvTree { flipped: false, stream: stream.clone() } }, ChildEntry { key_a: 3, key_b: 0, agent: Child::Convex(tim(63.01)) }]),
            },
            AgentEntry { id: 1, a: 2, b: 1, manager: 1, quality: 1, agent: TopAgent::ShapeList(vec![KeyEntry { key: 0, agent: Child::BvTree { flipped: true, stream } }]) },
            AgentEntry { id: 2, a: 3, b: 1, manager: 2, quality: 1, agent: TopAgent::Convex(tim(63.01)) },
            AgentEntry { id: 3, a: 4, b: 1, manager: 3, quality: 1, agent: TopAgent::Convex(tim(30.0)) },
        ];
        shift_times(&mut entries, 63.01, 33.01);
        let times = |s: &[KeyEntry]| -> Vec<Option<f32>> { s.iter().map(|e| if let Child::Convex(t) = &e.agent { Some(t.time) } else { None }).collect() };
        let TopAgent::ListList(children) = &entries[0].agent else { panic!("entry 0") };
        let Child::BvTree { stream, .. } = &children[1].agent else { panic!("child 1") };
        assert_eq!(times(stream), [Some(33.01), Some(-1.0), None, Some(-1.0)]);
        let Child::Convex(t) = &children[2].agent else { panic!("child 2") };
        assert_eq!(t.time, 33.01);
        let TopAgent::ShapeList(s) = &entries[1].agent else { panic!("entry 1") };
        let Child::BvTree { stream, .. } = &s[0].agent else { panic!("1n child") };
        assert_eq!(times(stream), [Some(33.01), Some(-1.0), None, Some(-1.0)]);
        let tops: Vec<f32> = entries[2..].iter().map(|e| if let TopAgent::Convex(t) = &e.agent { t.time } else { panic!("top") }).collect();
        assert_eq!(tops, [33.01, -1.0]);
    }

    /// `FUN_006AF110`'s side A (`0x6AF126`..`0x6AF1FC`) on each chain the agents build: #8's bodyA is a
    /// bare root convex (no parent: the collidable's `+0x1C`); #3's under #9 is a child of list A (the
    /// list is the first collection ancestor: list A's container info for that key); #2's flipped input
    /// (`FUN_0090C140`) has bodyA = a child of list B (list B's info for its key); a chain with a list
    /// under a list stops at the nearest. No retail gate beyond the captured (hull 11, terrain) answers
    /// of `the_captured_filter_admits_only_hull_11_against_terrain`.
    #[test]
    fn the_filter_walk_takes_the_nearest_collection_ancestor() {
        use crate::hkp::shape::{ListChild, SphereShape};
        let t = [0.0f32; 16];
        let sphere = Convex::Sphere(SphereShape { radius: 0.5 });
        let list = |infos: [u32; 2]| ListShape::new(infos.iter().map(|&i| ListChild { shape: ChildShape::Convex(sphere.clone()), collision_filter_info: i }).collect());
        let (la, lb) = (list([0x11, 0x22]), list([0x33, 0x44]));
        let root = CdBody::root(CdShape::Convex(&sphere), &t, 1.0, 0x0A, None);
        assert_eq!(filter_info_a(&root), FilterA::Info(0x0A));
        let (ra, rb) = (CdBody::root(CdShape::List(&la), &t, 1.0, 0x0A, None), CdBody::root(CdShape::List(&lb), &t, 1.0, 0x0B, None));
        let ca = CdBody::child(&ra, CdShape::Convex(&sphere), 1);
        assert_eq!(filter_info_a(&ca), FilterA::Info(0x22));
        let cb = CdBody::child(&rb, CdShape::Convex(&sphere), 0);
        let in3 = In3 { a: &ca, b: &cb, a_t_b: t, lin: [0.0; 4] };
        assert_eq!(filter_info_a(in3.flipped().a), FilterA::Info(0x33));
        let inner = CdBody::child(&ra, CdShape::List(&lb), 1);
        let deep = CdBody::child(&inner, CdShape::Convex(&sphere), 1);
        assert_eq!(filter_info_a(&deep), FilterA::Info(0x44));
    }

    /// Every branch of `FUN_00927710`'s choice of branch and tree (`0x927759`..`0x927845`,
    /// `bvtree_branch.md` §2), each row naming the compare it exercises; where a later test would
    /// answer the other way, the row's radii are set against the expected answer. Then
    /// [`tree_side`] on the cdBodies the port builds. No retail gate: no capture holds an entry of the
    /// tree branch (`bvtree_branch.md` §8).
    #[test]
    fn the_tree_selection_follows_each_compare() {
        let (list, mopp, bv_tree) = (ALTERNATE_TYPES[usize::from(SHAPE_LIST)], ALTERNATE_TYPES[usize::from(SHAPE_MOPP)], ALTERNATE_TYPES[9]);
        assert_eq!((list, mopp, bv_tree), (0x500, 0xA00, 0x200));
        let side = |alternate_type: u32, root_with_child_aabbs: bool, mopp_child: MoppChild, object_radius: f32| TreeSide { alternate_type, root_with_child_aabbs, mopp_child, object_radius };
        let mesh = MoppChild::Other(SHAPE_TRIANGLE_COLLECTION);
        let child = |mopp_child: MoppChild, r: f32| side(mopp, false, mopp_child, r);
        let nan = f32::NAN;
        // (the compare, A, B, the tree branch, [esp+0x1B])
        let rows = [
            ("0x927791 or al, bl with both clear of bit 9: the byte is notBvA = 1 (0x927795), and 0x9278A2 takes the enumerate-both path", side(list, false, MoppChild::None, 1.0), side(list, false, MoppChild::None, 1.0), false, true),
            ("0x927795: only B is a bv-tree, the byte is notBvA = 1", side(list, true, MoppChild::None, 99.0), child(mesh, 1.0), true, true),
            ("0x927795: only A is a bv-tree, the byte is notBvA = 0", child(mesh, 1.0), side(list, true, MoppChild::None, 99.0), true, false),
            ("0x9277C2 cmp dl, al: A is a root with child records and B is not, the byte is dl = 1 (0x927842)", side(mopp, true, mesh, 99.0), child(mesh, 1.0), true, true),
            ("0x9277C2 cmp dl, al: B is a root with child records and A is not, the byte is dl = 0 (0x927842)", child(mesh, 1.0), side(mopp, true, mesh, 99.0), true, false),
            ("0x9277C2 equal with both roots holding records, then 0x927806 cmp, setle: 3 <= 5", side(mopp, true, MoppChild::List(3), 99.0), side(mopp, true, MoppChild::List(5), 1.0), true, true),
            ("0x927806 cmp, setle: equal child counts", child(MoppChild::List(4), 99.0), child(MoppChild::List(4), 1.0), true, true),
            ("0x927806 cmp, setle: 5 > 3", child(MoppChild::List(5), 1.0), child(MoppChild::List(3), 99.0), true, false),
            ("0x927806 cmp, setle is signed: -1 <= 3", child(MoppChild::List(-1), 99.0), child(MoppChild::List(3), 1.0), true, true),
            ("0x927806 cmp, setle is signed: 3 > -1", child(MoppChild::List(3), 1.0), child(MoppChild::List(-1), 99.0), true, false),
            ("0x927810 or cl, dl: only A's MOPP is over a list (0x9277E3 sete, 0x9277F1 on type 22), the byte is dl = 1", child(MoppChild::List(9), 99.0), child(mesh, 1.0), true, true),
            ("0x927810 or cl, dl: only B's MOPP is over a list, the byte is dl = 0", child(mesh, 1.0), child(MoppChild::List(1), 99.0), true, false),
            ("0x9277E1 je: FUN_00907ED0 answers 0 for A, a bv-tree that is no MOPP, and B's MOPP is over a list: dl = 0", side(bv_tree, false, MoppChild::None, 1.0), child(MoppChild::List(2), 99.0), true, false),
            ("0x9277EF je: FUN_00907ED0 answers 0 for B, and A's MOPP is over a list: dl = 1", child(MoppChild::List(2), 99.0), side(bv_tree, false, MoppChild::None, 1.0), true, true),
            ("0x92782F test ah, 1: rB > rA leaves C0 clear", child(mesh, 2.0), child(mesh, 20.0), true, true),
            ("0x92782F test ah, 1: rB < rA sets C0", child(mesh, 20.0), child(mesh, 2.0), true, false),
            ("0x92782F test ah, 1: rB = rA leaves C0 clear", child(mesh, 6.5), child(mesh, 6.5), true, true),
            ("0x92782F test ah, 1: unordered (rA NaN) sets C0", child(mesh, nan), child(mesh, 1.0), true, false),
            ("0x92782F test ah, 1: unordered (rB NaN) sets C0", child(mesh, 1.0), child(mesh, nan), true, false),
            ("0x92782F test ah, 1: unordered (both NaN) sets C0", child(mesh, nan), child(mesh, nan), true, false),
            ("0x92782F with two bv-trees that are no MOPPs: neither is over a list, the radii decide", side(bv_tree, false, MoppChild::None, 3.0), side(bv_tree, false, MoppChild::None, 2.0), true, false),
        ];
        for (what, a, b, tree, query_b) in rows {
            assert_eq!(select_tree(&a, &b), Selection { tree, query_b }, "{what}");
        }

        // The cdBodies the port builds: a list root, and the MOPP child of a list (a WpMeshShape16 under it).
        let t = [0.0f32; 16];
        let mesh_shape = MeshShape { disable_welding: 0, radius: 0.01, subparts: Vec::new(), pool: Vec::new() };
        let (code, info) = mercs2_formats::mopp::encode(&[], &[]);
        let mopp_shape = MoppBvTreeShape { code, info, mesh: mesh_shape };
        let list_shape = ListShape::new(Vec::new());
        let records: [ChildAabb32; 0] = [];
        let root = CdBody::root(CdShape::List(&list_shape), &t, 7.5, 0, Some(&records));
        assert_eq!(tree_side(&root), side(list, true, MoppChild::None, 7.5));
        let mopp_child = CdBody::child(&root, CdShape::Mopp(&mopp_shape), 0);
        assert_eq!(tree_side(&mopp_child), child(mesh, 7.5));
    }

    /// The pair capacity of `FUN_009427D0` (`0x9428C9` and its seven twins): of 5000 records of L1 that
    /// all overlap the one record of L2, emitted in L1's order by the groups of four, the first 0xFFF
    /// pairs are kept and the rest dropped; `FUN_00927710` does not read the overflow count
    /// (`bvtree_branch.md` §1). No retail gate: no captured list reaches the capacity.
    #[test]
    fn the_sweep_keeps_the_first_0xfff_pairs() {
        let b = rec(7, [10, 0, 0], [10000, 10, 10]);
        let l1: Vec<ListRecord> = (0..5000u32).map(|i| rec(i, [100 + i, 0, 0], [20000, 10, 10])).collect();
        let kept = sweep(&l1, &[b]);
        assert_eq!(kept.len(), 0xFFF);
        assert_eq!(kept, (0..0xFFFu32).map(|k| (k, 7)).collect::<Vec<_>>());
        // One pair under the capacity, and at it, nothing is dropped.
        assert_eq!(sweep(&l1[..0xFFE], &[b]).len(), 0xFFE);
        assert_eq!(sweep(&l1[..0xFFF], &[b]).len(), 0xFFF);
    }

    /// A mesh of eight copies of one triangle under a MOPP: container keys 0..7.
    fn eight_triangles() -> MoppBvTreeShape {
        use mercs2_formats::havok::{MeshSubpart, MeshTriangle};
        let pool = vec![[0u16, 0, 0], [1, 0, 0], [0, 0, 1]];
        let verts = [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let (code, info) = mercs2_formats::mopp::encode(&[[0, 1, 2]; 8], &verts);
        let subpart = MeshSubpart { origin: [0.0; 4], scale: [1.0; 4], triangles: vec![MeshTriangle { indices: [0, 1, 2], extrusion: 0 }; 8], aabb_vertices: vec![0, 1, 2] };
        MoppBvTreeShape { code, info, mesh: MeshShape { disable_welding: 0, radius: 0.01, subparts: vec![subpart], pool } }
    }

    /// `FUN_0090CF30`'s merge on a stream of several B keys, where the pair sort's order (keyA, then
    /// keyB) and the merge's comparator (keyB first: `ja` at `0x90D10F`, `jbe` at `0x90D115`) differ
    /// (`bvtree_branch.md` §6): the stream after each merge and which of its entries the merge kept.
    ///
    /// The two meshes are 100 m apart, so no entry holds a point. An old entry carries a marker
    /// normal and the step's start as its time: kept, it takes the PLANE test, is culled and keeps the
    /// marker; a new entry's normal is the GSK's. No retail gate: no capture holds a stream of
    /// several B keys whose pair set changed (`bvtree_branch.md` §8, §10 item 1).
    #[test]
    fn the_merge_destroys_by_key_b_first() {
        use crate::hkp::gsk::GskCache;
        use crate::hkp::manifold::Manifold;
        use crate::hkp::{Material, RigidBody};
        const MARKER: Vec4 = [0.6, 0.0, 0.8, 50.0];
        const START: f32 = 10.0;
        let (mesh_a, mesh_b) = (eight_triangles(), eight_triangles());
        let ta: Transform = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 100.0, 0.0, 0.0];
        let mut tb = ta;
        tb[13] = 0.0;
        let input = CollisionInput { tolerance: 0.1, aabb32_offset_low: [0.0; 4], aabb32_offset_high: [0.0; 4], aabb32_scale: [1.0; 4], step_info: crate::hkp::StepInfo { start_time: START, end_time: START + 0.016, delta_time: 0.016, inv_delta_time: 62.5 }, flag68: 0 };
        let quality = QualityInputs::opening_level().info0();
        let filter = GroupFilter { layer_table: [u32::MAX; 32] };
        let ctx = Ctx { input: &input, quality: &quality, filter: &filter };
        let (ra, rb) = (CdBody::root(CdShape::Mopp(&mesh_a), &ta, 1.0, 0, None), CdBody::root(CdShape::Mopp(&mesh_b), &tb, 1.0, 0, None));
        let in3 = In3 { a: &ra, b: &rb, a_t_b: a_inverse_times_b(&ta, &tb), lin: [0.0; 4] };
        let material = Material { response_type: RESPONSE_SIMPLE_CONTACT, friction: 0.5, restitution: 0.0 };
        let mut island = Entities::default();
        let a = island.add_body(RigidBody::new(Motion::new([0.0, 100.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2), material, 1, 0));
        let b = island.add_body(RigidBody::new(Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material, 2, 0xFFFF));
        let manager = island.create_contact_manager(a, b, quality.priority_byte());

        let mut merge = |old: &[(u32, u32)], pairs: &[(u32, u32)]| -> Vec<(u32, u32, bool)> {
            let agent = || ConvexAgent { cache: GskCache { vertex_ids: [0, 0, 1, 2], dim_a: 1, dim_b: 3, max_dims: 0x33, flags: 0 }, manifold: Manifold::empty() };
            let mut children: Vec<ChildEntry> = old.iter().map(|&(key_a, key_b)| ChildEntry { key_a, key_b, agent: Child::Convex(Tim { time: START, sep: MARKER, agent: agent() }) }).collect();
            let mut output = ProcessOutput::default();
            let mut mgr = IslandMgr { entities: &mut island, manager, cd_a: a, cd_b: b };
            merge_children(&ctx, &in3, Container::Mesh(&mesh_a.mesh), Container::Mesh(&mesh_b.mesh), pairs, &mut children, &mut output, &mut mgr);
            assert!(output.points.is_empty());
            children
                .iter()
                .map(|c| {
                    let Child::Convex(t) = &c.agent else { panic!("({}, {}) is not a #10 entry", c.key_a, c.key_b) };
                    assert_eq!(t.time, input.step_info.end_time, "({}, {}) was processed", c.key_a, c.key_b);
                    let kept = t.sep == MARKER;
                    // A new entry's normal is the GSK's: along y, A above B, 100 m less the two radii apart.
                    assert!(kept || (t.sep[1] > 0.99 && (t.sep[3] - 99.98).abs() < 1e-3), "({}, {}): sep {:?}", c.key_a, c.key_b, t.sep);
                    (c.key_a, c.key_b, kept)
                })
                .collect()
        };
        // An unchanged pair set: each pair equals the next old entry (0x90D09E..0x90D107).
        assert_eq!(merge(&[(0, 5), (1, 2), (2, 6)], &[(0, 5), (1, 2), (2, 6)]), [(0, 5, true), (1, 2, true), (2, 6, true)]);
        // A new pair (0, 7): its keyB is above (1, 2)'s and (2, 6)'s (0x90D10F ja), so both old entries
        // are destroyed before it is created, and their own pairs, still present, make new entries.
        assert_eq!(merge(&[(0, 5), (1, 2), (2, 6)], &[(0, 5), (0, 7), (1, 2), (2, 6)]), [(0, 5, true), (0, 7, false), (1, 2, false), (2, 6, false)]);
        // A new pair with a keyB below the entry's: created before it, the entry kept.
        assert_eq!(merge(&[(0, 5)], &[(0, 3), (0, 5)]), [(0, 3, false), (0, 5, true)]);
        // Equal keyB, the pair's keyA above the entry's (0x90D115 falls through): the entry is destroyed.
        assert_eq!(merge(&[(1, 4)], &[(2, 4)]), [(2, 4, false)]);
        // Equal keyB, the pair's keyA below the entry's (0x90D115 jbe): a new entry first; the END pair
        // then destroys the old one.
        assert_eq!(merge(&[(2, 4)], &[(1, 4)]), [(1, 4, false)]);
        // A pair gone from the front: (1, 2) meets (0, 5), whose keyB is above its own, so it is created
        // new, and the END pair destroys both old entries, (1, 2)'s among them.
        assert_eq!(merge(&[(0, 5), (1, 2)], &[(1, 2)]), [(1, 2, false)]);
        // No pair: every entry destroyed.
        assert_eq!(merge(&[(0, 5), (1, 2)], &[]), []);
    }

    /// The world-time reset's walk reaches the triangle entries of a nested list-vs-list child
    /// (agent3[9] slot 9 `0x925D90` → `FUN_0090AAC0` over the child's stream): a time equal to the old
    /// end takes the new end, any other −1.0, a NULL entry is skipped. No retail gate
    /// (`bvtree_branch.md` §8).
    #[test]
    fn the_time_reset_reaches_a_nested_stream() {
        use crate::hkp::gsk::GskCache;
        use crate::hkp::manifold::Manifold;
        let tim = |time: f32| Tim { time, sep: [0.0; 4], agent: ConvexAgent { cache: GskCache { vertex_ids: [0; 4], dim_a: 1, dim_b: 1, max_dims: 0xFF, flags: 0 }, manifold: Manifold::empty() } };
        let entry = |key_a: u32, key_b: u32, agent: Child| ChildEntry { key_a, key_b, agent };
        let nested = vec![entry(0, 8, Child::Convex(tim(63.01))), entry(0, 9, Child::Null), entry(0x0100_0002, 8, Child::Convex(tim(63.0))), entry(0x0100_0002, 9, Child::Convex(tim(63.01)))];
        let mut entries = vec![AgentEntry { id: 0, a: 0, b: 1, manager: 0, quality: 1, agent: TopAgent::ListList(vec![entry(12, 0, Child::ListList { stream: nested })]) }];
        shift_times(&mut entries, 63.01, 33.01);
        let TopAgent::ListList(children) = &entries[0].agent else { panic!("entry 0") };
        let Child::ListList { stream } = &children[0].agent else { panic!("child 0") };
        let times: Vec<Option<f32>> = stream.iter().map(|e| if let Child::Convex(t) = &e.agent { Some(t.time) } else { None }).collect();
        assert_eq!(times, [Some(33.01), None, Some(-1.0), Some(33.01)]);
    }

    /// `FUN_0090C140`: bodies swapped, lin.xyz negated bit for bit (−0 from +0), lin.w kept, aTb the
    /// rigid inverse.
    #[test]
    fn the_flipped_input_swaps_and_negates() {
        let t = [0.0f32; 16];
        let sphere = Convex::Sphere(crate::hkp::shape::SphereShape { radius: 0.5 });
        let (a, b) = (CdBody::root(CdShape::Convex(&sphere), &t, 1.0, 1, None), CdBody::root(CdShape::Convex(&sphere), &t, 1.0, 2, None));
        let a_t_b = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 3.0, -2.0, 0.5, 0.0];
        let in3 = In3 { a: &a, b: &b, a_t_b, lin: [0.25, 0.0, -1.5, 0.125] };
        let f = in3.flipped();
        assert_eq!((f.a.info_at_root(), f.b.info_at_root()), (2, 1));
        assert_eq!(f.lin.map(f32::to_bits), [(-0.25f32).to_bits(), 0x8000_0000, 1.5f32.to_bits(), 0.125f32.to_bits()]);
        assert_eq!(f.a_t_b, inverse(&a_t_b));
    }

    /// The reset distance of a stale 1n or child entry: f32(quality +0x14 · 0.10000000149) = bits
    /// 0xDE8AC723 (`support_and_tim.md` §2.3, `reset.txt`).
    #[test]
    fn the_reset_distance_is_the_captured_word() {
        let qi = QualityInputs::opening_level().info0();
        assert_eq!(st(ld(qi.min_separation) * RESET_FACTOR).to_bits(), 0xDE8A_C723);
    }
}

/// Lane p2_physics_5: `FUN_00908DA0` (`find_entry`) against the exe's bytes. In this file because the entries it scans,
/// `CollisionBody::collision_entries`, are `pub(crate)`: a test outside the crate cannot give two bodies their entries.
#[cfg(test)]
mod fn_vectors_p2_physics_5 {
    use super::*;
    use crate::hkp::input::{CollisionInput, QualityInputs};
    use crate::hkp::shape::{BoxShape, Convex};
    use mercs2_formats::fn_vectors::{End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    /// The harness puts the argument buffers in its pool: buffer `a` at `POOL_BASE + 0x100` (0x0E00_0000 + 0x100), buffer `b`
    /// after it at the size `0x60` plus `0x100`, rounded up to 16 (`mercs2_probe` `fn_vectors.rs` `run_case`, the placement loop).
    /// The list pointers of `a` and `b` point at their own buffers; the list records hold these two addresses as partners.
    const A_ADDR: u32 = 0x0E00_0100;
    const B_ADDR: u32 = 0x0E00_0260;

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The partner word of a record as the port's partner: the other body's handle (2 for B, 1 for A), and 9 for any other
    /// address (the record names neither body; the spec's non-matching partners are `B + 0x10` and `A + 0x10`).
    fn partner_handle(word: u32) -> usize {
        match word {
            B_ADDR => 2,
            A_ADDR => 1,
            _ => 9,
        }
    }

    /// Fills `body`'s collisionEntries from the exe's list: the first `count` records, {agent entry, partner}.
    fn entries_of(list: &[u8], count: usize) -> Vec<(u64, usize)> {
        (0..count).map(|i| (u64::from(word(list, 8 * i)), partner_handle(word(list, 8 * i + 4)))).collect()
    }

    #[test]
    fn fn_00908da0_find_entry() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/00908da0.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00908da0"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let (mut jg_taken, mut jg_not, mut none_scanned, mut first, mut later, mut absent) = (0, 0, 0, 0, 0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let (a, b, la, lb) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3]);
            let (ca, cb) = (word(a, 0x50) as i32, word(b, 0x50) as i32);
            let count_of = |n: i32| n.clamp(0, 8) as usize;
            let mut np = Narrowphase::new(CollisionInput::opening_level(), QualityInputs::opening_level(), GroupFilter { layer_table: OPENING_LEVEL_LAYER_TABLE });
            let shape = || RootShape::Convex(Convex::Box(BoxShape::new([1.0, 1.0, 1.0, 0.0], 0.0)));
            np.add_body(CollisionBody::new(1, shape(), 0, 0));
            np.add_body(CollisionBody::new(2, shape(), 0, 0));
            np.body_mut(1).collision_entries = entries_of(la, count_of(ca));
            np.body_mut(2).collision_entries = entries_of(lb, count_of(cb));
            let got = np.find_entry(1, 2);
            // The exe's scan (0x908DA4..0x908DE3): the body with fewer entries (B when A holds more) is scanned for the other.
            let (scan_list, scan_n, other) = if ca > cb { jg_taken += 1; (lb, count_of(cb), A_ADDR) } else { jg_not += 1; (la, count_of(ca), B_ADDR) };
            match (0..scan_n).find(|&i| word(scan_list, 8 * i + 4) == other) {
                _ if scan_n == 0 => none_scanned += 1,
                Some(0) => first += 1,
                Some(_) => later += 1,
                None => absent += 1,
            }
            let eax = c.outputs[0].clone();
            let want = word(&eax, 0);
            assert_eq!(got.is_some(), want != 0, "case {} found (the exe's eax {want:#x})", c.index);
            assert_eq!(got.map_or(0, |id| id as u32), want, "case {} the agent entry", c.index);
            assert_eq!(c.outputs[1], *a, "case {} body a is left as it was", c.index);
            assert_eq!(c.outputs[2], *b, "case {} body b is left as it was", c.index);
        }
        assert!(jg_taken > 0 && jg_not > 0, "both JG directions are reached: taken {jg_taken}, not {jg_not}");
        assert!(none_scanned > 0 && first > 0 && later > 0 && absent > 0, "every branch is reached: count<=0 {none_scanned}, first {first}, later {later}, absent {absent}");
    }

    /// The pool addresses of the flip's bodies: `in` at `POOL_BASE + 0x100`, `out` after it, then `body_a` and `body_b`
    /// (`fn_vectors.rs` `run_case`: each buffer at the previous one plus its size plus 0x100, rounded up to 16).
    const FLIP_BODY_A: u32 = 0x0E00_03E0;
    const FLIP_BODY_B: u32 = 0x0E00_05E0;

    fn snan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// The comparison the BRIEF's two NaN rules allow, and nothing else. (1) On a row where a float input is a signalling
    /// NaN, the top fraction bit of every NaN output is set on both sides (the emulator keeps an SNaN's bits; the processor
    /// quiets them at the load). (2) The invalid operation's NaN: the exe's `0xFFC00000` against the port's `0x7FC00000`
    /// (arm64 gives the second for the same Rust, the x86 processor the first).
    fn float_matches(exe: u32, port: f32, quiet_nans: bool) -> bool {
        let quiet = |b: u32| if quiet_nans && f32::from_bits(b).is_nan() { b | 0x0040_0000 } else { b };
        let (e, p) = (quiet(exe), quiet(port.to_bits()));
        e == p || (exe == 0xFFC0_0000 && port.to_bits() == 0x7FC0_0000)
    }

    /// `FUN_0090C140` (`In3::flipped`): the out's bodies are the in's swapped, its aTb is the inverse, its lin.xyz is negated.
    /// The words the port's In3 does not hold (`+0x08`, `+0x0C`, `+0x54`) are not compared. Rows 335 and 336, aTb words
    /// 12..=14 are not compared either: the port differs there (the `// OPEN 0x0090C140` comment in the loop); every other word of
    /// every row is compared bit for bit.
    #[test]
    fn fn_0090c140_in3_flipped_except_x87_tie_words() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/0090c140.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0090c140"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let sphere = Convex::Sphere(crate::hkp::shape::SphereShape { radius: 0.5 });
        let ident: Transform = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];
        let mut snan_rows = 0;
        let mut ties = 0;
        let mut bad: Vec<String> = Vec::new();
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let inp = &c.inputs[0];
            let out = &c.outputs[0];
            assert_eq!((word(inp, 0), word(inp, 4)), (FLIP_BODY_A, FLIP_BODY_B), "case {} the bodies are at the harness's addresses", c.index);
            assert_eq!((word(out, 0), word(out, 4)), (FLIP_BODY_B, FLIP_BODY_A), "case {} out holds the bodies swapped", c.index);
            let f32_at = |off: usize| f32::from_bits(word(inp, off));
            let float_words: Vec<u32> = (0x08..0x70).step_by(4).filter(|o| *o != 0x50).map(|o| word(inp, o)).collect();
            let quiet = float_words.iter().any(|&b| snan(b));
            if quiet {
                snan_rows += 1;
            }
            let mut t: Transform = [0.0; 16];
            for (k, slot) in t.iter_mut().enumerate() {
                *slot = f32_at(0x10 + 4 * k);
            }
            let lin: Vec4 = [f32_at(0x60), f32_at(0x64), f32_at(0x68), f32_at(0x6C)];
            let ra = CdBody::root(CdShape::Convex(&sphere), &ident, 1.0, 1, None);
            let rb = CdBody::root(CdShape::Convex(&sphere), &ident, 1.0, 2, None);
            let f = In3 { a: &ra, b: &rb, a_t_b: t, lin }.flipped();
            assert_eq!((f.a.info_at_root(), f.b.info_at_root()), (2, 1), "case {} the bodies are swapped", c.index);
            for k in 0..16 {
                let exe = word(out, 0x10 + 4 * k);
                // OPEN 0x0090C140: rows 335 and 336, aTb words 12, 13, 14 (out+0x40, +0x44, +0x48) are NOT compared here.
                // The exe's translation (0x8931F6..0x893264) is x87: FMULP at 0x89321b, 0x893225, 0x893234, 0x893256,
                // 0x89325b and FMUL at 0x893240, 0x893245, 0x89324c, 0x893261, with FADDP at 0x893229, 0x893238, 0x893247,
                // 0x89324e, 0x893264. On these rows two NaNs of equal significand and opposite sign meet; the x87 keeps the
                // one with the sign bit CLEAR (main's ruling; `x87.rs` `nan`). Case 335: exe 0x7FC00000, port 0xFFC00000
                // (words 12, 13, 14). Case 336: exe 0x7FE00000, port 0xFFE00000 (words 12, 13, 14). The port's
                // `shape.rs:1120` `inverse` does the products and sums with plain f64 `*` and `+`, so the host's NaN comes
                // out; with `x87::fmul` / `x87::fadd` there (the five operations per lane in the exe's order) the same
                // inputs give 0x7FC00000 / 0x7FE00000 (review run: evidence/p2_physics_5/review/scratch_tie.txt). No
                // BRIEF rule covers this pair, so the port departs; main orders the `x87::` operations at `shape.rs:1120`.
                if matches!(c.index, 335 | 336) && (12..=14).contains(&k) {
                    ties += 1;
                    continue;
                }
                if !float_matches(exe, f.a_t_b[k], quiet) {
                    bad.push(format!("case {} aTb word {k}: exe {exe:#010x}, port {:#010x}", c.index, f.a_t_b[k].to_bits()));
                }
            }
            for k in 0..4 {
                let exe = word(out, 0x60 + 4 * k);
                if !float_matches(exe, f.lin[k], quiet) {
                    bad.push(format!("case {} lin word {k}: exe {exe:#010x}, port {:#010x}", c.index, f.lin[k].to_bits()));
                }
            }
        }
        assert!(v.cases.len() == 639, "the vectors file has 639 rows: {}", v.cases.len());
        assert!(snan_rows > 0, "the signalling-NaN rule is exercised ({snan_rows} rows)");
        assert_eq!(ties, 6, "the x87 tie words are exactly rows 335 and 336, aTb words 12..14");
        assert!(bad.is_empty(), "{} words differ: {bad:#?}", bad.len());
    }
}

/// The exe's own bytes (`tests/fn_vectors/00928b00.vec`, run by `mercs2_probe fn-vectors`) against the port's
/// `quicksort_by_u32_key` (private, so the test lives in this file). `FUN_00928B00` is the exe's Hoare sort of 0x20-byte
/// records by unsigned min.x; its tail jumps through SecuROM slot `0x02450054` into the native body `0x4FBA5C` (the dump),
/// which the harness runs.
#[cfg(test)]
mod fn_vectors {
    use super::quicksort_by_u32_key;
    use mercs2_formats::fn_vectors::{End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    #[test]
    fn fn_00928b00_hoare_sort_of_records() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/00928b00.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00928b00"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert_eq!(v.cases.len(), 436);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            // inputs: [0] = the records (6 x 0x20 bytes), [1] = lo, [2] = hi; outputs: [0] = the records after the exe's sort
            let (lo, hi) = (c.input_u32(1) as i32, c.input_u32(2) as i32);
            let mut recs: Vec<[u8; 32]> = c.inputs[0]
                .chunks_exact(32)
                .map(|r| <[u8; 32]>::try_from(r).expect("32-byte record"))
                .collect();
            quicksort_by_u32_key(&mut recs, |r| word(r, 0), lo, hi);
            let got: Vec<u8> = recs.concat();
            assert_eq!(got, c.outputs[0], "case {} lo {lo} hi {hi}: the records after the sort", c.index);
        }
    }
}
