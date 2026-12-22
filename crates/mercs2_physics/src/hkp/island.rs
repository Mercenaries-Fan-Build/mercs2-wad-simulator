//! `hkpSimulationIsland` (0x6C bytes, vtable `0xB59BB8`, constructor `0x8EBC30`): the entities that
//! are solved together, their agent entries and actions, and the island's place in the world's
//! arrays. Source: the notes repo's
//! [`islands_and_dynamic_pairs.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/islands_and_dynamic_pairs.md)
//! §A.1–§A.2 and §A.7,
//! [`islands_followup.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/islands_followup.md)
//! §6, and
//! [`n7/solver/two_dynamic_bodies.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n7/solver/two_dynamic_bodies.md)
//! §C1 (`FUN_008FD040` over the island's entity array).
//!
//! The island's solve is [`solve_island`]: the single-CPU solver `FUN_008FD040` (accumulators in the
//! order of the entity array, the deferred new-point pass, the Jacobians, the solve, the export, the
//! solver-path integrator). The world ([`super::havok_world::HavokWorld`]) owns the islands and calls
//! it from the integrate job.

use super::entities::Entities;
use super::contact::ContactManager;
use super::entity::{ConstraintRef, RigidBody, NO_STORAGE_INDEX};
use super::chain::{build_chain, ChainBody, ChainInstance};
use super::joint::{build_joint, Joint, JointBody, PositionMotor};
use super::integrate::{build_accumulator, integrate_from_solver};
use super::motion::Motion;
use super::slab::Slab;
use super::narrowphase::AgentEntry;
use super::solver::{build_constraint, deferred_new_point_pass, export, solve, Accumulator, ExportTargets, ImpulseLimitBreach, QueryIn, SchemaRecord};
use super::world::{Step, World};

/// Simulation `+0xE8`: `FUN_009001B0` sends an island that has a constraint and at least this many
/// entities or constraints to the multi-job solver (`0x9003AD`–`0x9003C5`, `jae`), which is not
/// ported: [`solve_island`] says so once and solves such an island itself. The simulation constructor writes it (`0x8F7708` → `0x8D6000`: `mov dword [ecx], 0x46`).
pub const SINGLE_CPU_LIMIT: usize = 70;
/// `+0x20` of the fixed island, and `+0x22` of an island that is not on the dirty list
/// (`0x8EBC30`).
pub const NO_INDEX: u16 = 0xFFFF;
/// `f32 [0xB59BD4]`: the constructor's `+0x44`.
const NEVER_DEACTIVATED: f32 = -10.0;
/// An agent entry's size and a sector's (`FUN_009090C0` writes `e[+3]` = 0x80; `FUN_00909B50`
/// compares the bytes used against 0x200): four entries a sector.
const ENTRIES_PER_SECTOR: usize = 0x200 / 0x80;

/// What the integrate job of one island answers.
#[derive(Clone, Debug, PartialEq)]
pub struct StepOutcome {
    /// The integrators' answer: the smallest over the bodies of max(inactive count 0, count 1).
    pub inactive_frames: i32,
    /// Whether the island took the solver path (it held a constraint).
    pub solved: bool,
    /// The export's maxImpulse breaches (`FUN_008FD040` hands them to `FUN_008EAFC0`).
    pub impulse_limit_breaches: Vec<ImpulseLimitBreach>,
}

/// One simulation island.
#[derive(Clone, Debug, PartialEq)]
pub struct Island {
    /// `+0x48` the entities, in the order the solve numbers them.
    pub entities: Vec<usize>,
    /// `+0x20`: the island's index in the world's active or inactive array; 0xFFFF in the fixed island.
    pub storage_index: u16,
    /// `+0x22`: its index in the world's dirty array, 0xFFFF off it.
    pub dirty_index: u16,
    /// `+0x24`: the per-step counter the split check reads: the low byte of entity 0's uid at creation
    /// (`0x247F153`, `0x8DA7C4`), `+= 1` each integrate job (`0x9002CC`).
    pub split_counter: u8,
    /// `+0x25`: bits 0–1 split check requested, bits 2–3 sparse, bits 4–5 the action list holds nulls.
    pub flags25: u8,
    /// `+0x26`: bits 0–1 the island is in the world's active array, bits 2–3 the active mark (what the
    /// island should be). The constructor's bits 6–7 are heap bytes it never writes; they are 0 here.
    pub flags26: u8,
    /// `+0x44`: the step start at which the island was put to sleep (`0x6B1F9A`); −10.0 from the
    /// constructor.
    pub time_of_deactivation: f32,
    /// `+0x38` the actions; a removed action leaves a null (`0x8EB590`) until the dirty-island cleanup
    /// compacts the list.
    pub actions: Vec<Option<usize>>,
    /// `+0x58` / `+0x5C` the agent track: the entries of its sectors in order.
    pub track: Vec<AgentEntry>,
    /// `+0x1C` the number of constraints: the master records of its entities.
    pub num_constraints: i32,
    /// The uid of the entity the last [`Island::remove_entity`] took out: the pointer the exe's array keeps in slot 0 after its
    /// count drops to 0 (the array is not cleared, `0x8EB530`), which an empty island's sort key reads.
    pub last_removed_uid: Option<u32>,
}

impl Island {
    /// The constructor `0x8EBC30`: no entity, off the dirty list, flags `+0x25` = 0 and `+0x26` low
    /// nibble 5 (in the active array, marked active), `+0x44` = −10.0, an empty track. `+0x20` and
    /// `+0x24` are its creator's to write.
    pub fn new() -> Island {
        Island {
            entities: Vec::new(),
            storage_index: NO_INDEX,
            dirty_index: NO_INDEX,
            split_counter: 0,
            flags25: 0,
            flags26: 5,
            time_of_deactivation: NEVER_DEACTIVATED,
            actions: Vec::new(),
            track: Vec::new(),
            num_constraints: 0,
            last_removed_uid: None,
        }
    }

    /// `+0x26` bits 0–1: the island is in the world's active array.
    pub fn is_active(&self) -> bool {
        self.flags26 & 3 != 0
    }

    /// `+0x26` bits 2–3: the island is marked active.
    pub fn is_marked_active(&self) -> bool {
        self.flags26 & 0xC != 0
    }

    /// `+0x25` bits 0–1: a split check is requested.
    pub fn split_requested(&self) -> bool {
        self.flags25 & 3 != 0
    }

    /// The split request as its writers set it: `(b & ~2) | 1` (`0x8DA5AD`, `0x8E0BFE`, `0x8EB57D`,
    /// `0x6B027A`).
    pub fn request_split(&mut self) {
        self.flags25 = (self.flags25 & !2) | 1;
    }

    /// The active mark set: `(b & ~8) | 4` (`0x28E7005`, `0x6B12C5`, `0x6B1F26`).
    pub fn mark_active(&mut self) {
        self.flags26 = (self.flags26 & !8) | 4;
    }

    /// `island.add(entity)` `0x8EB610`: the entity appended, its `+0x94` the old count and its `+0xB8`
    /// this island (`handle`).
    pub fn add_entity(&mut self, handle: usize, entities: &mut Entities, entity: usize) {
        let body = &mut entities.bodies[entity];
        body.storage_index = u16::try_from(self.entities.len()).unwrap_or_else(|_| panic!("0x8EB610: an island of {} entities does not fit the u16 entity +0x94", self.entities.len()));
        body.island = Some(handle);
        self.entities.push(entity);
    }

    /// `island.remove(entity)` `0x8EB530`: the last entity takes the removed one's place and its
    /// `+0x94` (no test for the entity being the last, which then writes itself); the count drops; the
    /// entity's `+0xB8` = 0 and `+0x94` = 0xFFFF; the split request (`0x8EB57D`).
    pub fn remove_entity(&mut self, entities: &mut Entities, entity: usize) {
        let k = usize::from(entities.bodies[entity].storage_index);
        if self.entities.get(k) != Some(&entity) {
            panic!("0x8EB530: entity {entity} holds the storage index {k}, where its island holds {:?}", self.entities.get(k));
        }
        let last = *self.entities.last().expect("the island holds the entity");
        self.entities[k] = last;
        entities.bodies[last].storage_index = k as u16;
        self.entities.pop();
        self.last_removed_uid = Some(entities.bodies[entity].uid);
        let body = &mut entities.bodies[entity];
        body.island = None;
        body.storage_index = NO_STORAGE_INDEX;
        self.request_split();
    }
}

impl Default for Island {
    fn default() -> Island {
        Island::new()
    }
}

/// `FUN_00909B50(dst, src)`, the agent tracks of two islands that merge (`0x6B12F2`–`0x6B132C`; the
/// entry move is `FUN_009093D0`): while dst's last sector is not full and src still has entries, src's
/// last entry moves to dst's end; then src's remaining sectors are appended whole. So dst's entries,
/// then min(free slots of dst's last sector, src's count) entries from src's end, newest first, then
/// src's remaining entries in their order. An empty dst (no sector, bytes used 0x200) moves nothing.
pub fn merge_tracks<T>(dst: &mut Vec<T>, src: &mut Vec<T>) {
    let free = (ENTRIES_PER_SECTOR - dst.len() % ENTRIES_PER_SECTOR) % ENTRIES_PER_SECTOR;
    for _ in 0..free.min(src.len()) {
        let e = src.pop().expect("src holds an entry");
        dst.push(e);
    }
    dst.append(src);
}

/// `FUN_008FD040` (StSolver_1Cpu) for `island` (whose handle is `handle`) to the integrate: the fixed
/// accumulator 0; the accumulator of `entities[i]` at index i + 1 (`[entity+0x90]` = 0x80·(i + 1),
/// `0x8FD2C6`–`0x8FD2F0`); for each entity in array order its master constraints in order, the
/// deferred new-point pass when requested, then the Jacobians (priority 3 and up after the walk, in
/// the order met, `0x8FD541`–`0x8FD62B`); the solve, the export and the solver-path integrator
/// (`0x8FD66C`–`0x8FD73A`). A constraint finds its two accumulators by its bodies' `+0x90`
/// (`0x8FD483`–`0x8FD4DA`): 0 for a fixed body, the island position + 1 for a member.
///
/// Hard error: a constraint whose non-fixed body is in another island (its `+0x90` is an offset into
/// that island's buffer: the merge `FUN_008E1030` asked for at `0x8E10BD` is still queued). An island of
/// [`SINGLE_CPU_LIMIT`] entities or constraints belongs to the multi-job path `0x9004A5`, not ported: said once,
/// and solved here.
pub fn solve_island(entities: &mut Entities, island: &Island, handle: usize, world: &World, step: &Step) -> (i32, Vec<ImpulseLimitBreach>) {
    let n = island.entities.len();
    let constraints = usize::try_from(island.num_constraints).unwrap_or_else(|_| panic!("island {handle} counts {} constraints", island.num_constraints));
    if n.max(constraints) >= SINGLE_CPU_LIMIT {
        static MULTI_JOB: std::sync::Once = std::sync::Once::new();
        MULTI_JOB.call_once(|| eprintln!("[hkp] not ported: the multi-job solver 0x9004A5 for an island of {SINGLE_CPU_LIMIT} or more entities or constraints (this one {n} and {constraints}); the single-CPU solver 0x8FD040 runs it"));
    }
    let si = &world.solver_info;
    let mut acc = vec![Accumulator::fixed()];
    for &e in &island.entities {
        acc.push(build_accumulator(&step.info, &mut entities.bodies[e].motion));
    }
    let Entities { bodies, managers, joints, chains, motors, world_contact_listeners, .. } = &mut *entities;
    let index = |bodies: &Slab<RigidBody>, c: ConstraintRef, b: usize| -> usize {
        let body = &bodies[b];
        if body.is_fixed() {
            return 0;
        }
        if body.island != Some(handle) {
            panic!("FUN_008FD040 0x8FD483: constraint {c:?} of island {handle} names entity {b} of island {:?}; its solverData +0x90 belongs to that island's solve", body.island);
        }
        usize::from(body.storage_index) + 1
    };
    let q = QueryIn::new(si, step);
    // The builder's dispatch on the record's atoms (`0x8FD4E0`, `0x8FD5E7`): a contact's, or a joint's stream.
    let build = |c: ConstraintRef, bodies: &Slab<RigidBody>, managers: &mut Slab<ContactManager>, joints: &mut Slab<Joint>, chains: &Slab<ChainInstance>, motors: &Slab<PositionMotor>, schema: &mut Vec<SchemaRecord>| match c {
        // buildJacobian `0x8E8EA0` through the data's bridge atom: every chained entity's accumulator by its `+0x90`.
        ConstraintRef::Chain(ci) => {
            let chain = &chains[ci];
            let parts: Vec<ChainBody> = chain.entities.iter().map(|&e| {
                let k = index(bodies, c, e);
                ChainBody::new(k, &acc[k], &bodies[e].motion)
            }).collect();
            schema.push(SchemaRecord::BallSocketChain(Box::new(build_chain(&chain.data, ci, &q, &parts))));
        }
        ConstraintRef::Contact(mi) => {
            let ab = (index(bodies, c, managers[mi].body_a), index(bodies, c, managers[mi].body_b));
            build_constraint(&mut managers[mi], mi, &q, &acc, ab, schema);
        }
        ConstraintRef::Joint(ji) => {
            let Joint { body_a, body_b, data, runtime, .. } = &mut joints[ji];
            let (ia, ib) = (index(bodies, c, *body_a), index(bodies, c, *body_b));
            build_joint(data, runtime, motors, &q, JointBody::new(&acc[ia], &bodies[*body_a].motion), JointBody::new(&acc[ib], &bodies[*body_b].motion), (ia, ib), ji, schema);
        }
    };
    let mut schema: Vec<SchemaRecord> = Vec::new();
    let mut later = Vec::new();
    for &e in &island.entities {
        for c in bodies[e].constraints_master.clone() {
            let priority = match c {
                ConstraintRef::Contact(mi) => {
                    let (a, b) = (managers[mi].body_a, managers[mi].body_b);
                    let (ia, ib) = (index(bodies, c, a), index(bodies, c, b));
                    let m = &mut managers[mi];
                    if m.callback_request_flags & 1 != 0 {
                        deferred_new_point_pass(m, bodies, world_contact_listeners, (&acc[ia], &acc[ib]), &q, world.contact_resting_velocity);
                    }
                    if m.callback_request_flags & 4 != 0 {
                        panic!("FUN_008FD040: contact manager {mi} requests the constraint data's +0x28 callback (0x8FD418), which is not read");
                    }
                    m.priority
                }
                // A joint's record asks for no callback (`0x8E10FD`).
                ConstraintRef::Joint(j) => joints[j].priority,
                ConstraintRef::Chain(j) => chains[j].priority,
            };
            if priority >= 3 {
                later.push(c);
                continue;
            }
            build(c, bodies, managers, joints, chains, motors, &mut schema);
        }
    }
    for c in later {
        build(c, bodies, managers, joints, chains, motors, &mut schema);
    }
    let mut elem = vec![0.0f32; schema.iter().map(SchemaRecord::elem_temps).sum()];
    solve(si, step, &schema, &mut acc, &mut elem);
    let breaches = export(si, step, &elem, &schema, &acc, ExportTargets { managers, joints, chains });
    let inactive = with_motions(entities, &island.entities, |motions| integrate_from_solver(si, &step.info, &acc[1..], motions));
    (inactive, breaches)
}

/// Runs `f` on the motions of `handles`, in that order (the integrators take an island's entity
/// array): each motion is taken out of its body for the call and put back after it.
pub(crate) fn with_motions<R>(entities: &mut Entities, handles: &[usize], f: impl FnOnce(&mut [&mut Motion]) -> R) -> R {
    let mut motions: Vec<Motion> = handles.iter().map(|&e| entities.bodies[e].motion.clone()).collect();
    let r = f(&mut motions.iter_mut().collect::<Vec<_>>());
    for (&e, m) in handles.iter().zip(motions) {
        entities.bodies[e].motion = m;
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `0x909B50` against [`merge_tracks`] on the exe's bytes (23 rows): the entries of dst after the merge, the sector
    /// count and the bytes used of dst, src left empty (`0x200`, no sector), and the pool frees (`0x88CBD0`, size `0x200`, tag
    /// `0x27`, the stub's recorded calls) of the src sectors the moves empty, last sector first. The array shrink `0x88CFC0` and
    /// the array growth of `0x90A930` (arrays whose capacity word has bit 31 clear) are not run: the spec's arrays are not owned.
    #[test]
    fn fn_00909b50_merge_tracks_matches_the_exe() {
        use mercs2_formats::fn_vectors::{End, Vectors};
        let text = include_str!("../../tests/fn_vectors/00909b50.vec");
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00909b50"));
        assert_eq!(v.header("image_sha256"), Some("8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba"));
        let word = |b: &[u8], off: usize| u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]]);
        // The ids of a track's entries, the sector buffers in array order, `used` bytes in the last.
        let ids = |sectors: &[&[u8]], used: u32| -> Vec<u32> {
            let mut out = Vec::new();
            for (k, s) in sectors.iter().enumerate() {
                let entries = if k + 1 == sectors.len() { (used / 0x80) as usize } else { ENTRIES_PER_SECTOR };
                out.extend((0..entries).map(|e| word(s, 0x20 + 0x80 * e)));
            }
            out
        };
        let (mut moved_rows, mut appended_rows, mut freed_rows) = (0, 0, 0);
        for (i, c) in v.cases.iter().enumerate() {
            assert_eq!(c.end, End::Returned, "row {i} returned");
            let (dst, src, darr, sarr) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3]);
            let (nd, ns) = (word(dst, 8) as usize, word(src, 8) as usize);
            let d_in: Vec<&[u8]> = (0..nd).map(|k| &c.inputs[4 + k][..]).collect();
            let s_in: Vec<&[u8]> = (0..ns).map(|k| &c.inputs[6 + k][..]).collect();
            let mut d = ids(&d_in, word(dst, 0));
            let mut s = ids(&s_in, word(src, 0));
            let (d_before, s_before) = (d.len(), s.len());
            merge_tracks(&mut d, &mut s);
            // The exe's result: its sector pointers by the address each input array held, read in the output array's order.
            let at: Vec<(u32, usize)> = (0..2).map(|k| (word(darr, 4 * k), 3 + k)).chain((0..3).map(|k| (word(sarr, 4 * k), 5 + k))).collect();
            let (dst_after, darr_after) = (&c.outputs[0], &c.outputs[2]);
            let n_after = word(dst_after, 8) as usize;
            let sectors: Vec<&[u8]> = (0..n_after).map(|k| {
                let p = word(darr_after, 4 * k);
                let (_, out) = at.iter().find(|(a, _)| *a == p).copied().unwrap_or_else(|| panic!("row {i}: the exe's array holds an unknown sector 0x{p:X}"));
                &c.outputs[out][..]
            }).collect();
            assert_eq!(d, ids(&sectors, word(dst_after, 0)), "row {i}: dst's entries after the merge");
            assert!(s.is_empty(), "row {i}: the port leaves src empty");
            assert_eq!((word(&c.outputs[1], 8), word(&c.outputs[1], 0)), (0, 0x200), "row {i}: the exe leaves src with no sector and 0x200 bytes used");
            let tail = d.len() % ENTRIES_PER_SECTOR;
            assert_eq!((n_after, word(dst_after, 0)), (d.len().div_ceil(ENTRIES_PER_SECTOR), if tail == 0 { 0x200 } else { 0x80 * tail as u32 }), "row {i}: dst's sector count and bytes used");
            // The sectors the moves empty: the entries come off src's end, its last sector holds `used / 0x80` of them, every other four.
            let moved = if d_before % ENTRIES_PER_SECTOR == 0 { 0 } else { (ENTRIES_PER_SECTOR - d_before % ENTRIES_PER_SECTOR).min(s_before) };
            let last = (word(src, 0) / 0x80) as usize;
            let emptied = if ns == 0 || moved < last { 0 } else { 1 + (moved - last) / ENTRIES_PER_SECTOR };
            let calls = &c.outputs[8];
            assert_eq!(word(calls, 0) as usize, emptied, "row {i}: the exe's pool frees");
            for j in 0..emptied {
                let rec = 4 + 24 * j;
                assert_eq!((word(calls, rec + 12), word(calls, rec + 16), word(calls, rec + 20)), (word(sarr, 4 * (ns - 1 - j)), 0x200, 0x27), "row {i}: free {j}: the sector, its size and the tag");
            }
            moved_rows += (d_before > 0 && s_before > 0 && d_before % ENTRIES_PER_SECTOR != 0) as i32;
            appended_rows += (ns > 1) as i32;
            freed_rows += (emptied > 0) as i32;
        }
        assert!(moved_rows > 5 && appended_rows > 3 && freed_rows >= 8, "{moved_rows} rows moved entries, {appended_rows} appended whole sectors, {freed_rows} freed a sector");
    }

    /// The order `FUN_00909B50` leaves, for every fill of dst's last sector: dst, then the entries
    /// taken from src's end (newest first) until that sector is full, then the rest of src.
    #[test]
    fn the_track_merge_fills_the_last_sector_from_the_end_of_src() {
        let run = |n_dst: usize, n_src: usize| {
            let mut dst: Vec<i32> = (0..n_dst as i32).collect();
            let mut src: Vec<i32> = (100..100 + n_src as i32).collect();
            merge_tracks(&mut dst, &mut src);
            assert!(src.is_empty());
            dst
        };
        assert_eq!(run(0, 3), [100, 101, 102]);
        assert_eq!(run(4, 2), [0, 1, 2, 3, 100, 101]);
        assert_eq!(run(1, 2), [0, 101, 100]);
        assert_eq!(run(2, 5), [0, 1, 104, 103, 100, 101, 102]);
        assert_eq!(run(3, 9), [0, 1, 2, 108, 100, 101, 102, 103, 104, 105, 106, 107]);
        assert_eq!(run(5, 0), [0, 1, 2, 3, 4]);
        assert_eq!(run(6, 1), [0, 1, 2, 3, 4, 5, 100]);
    }
}
