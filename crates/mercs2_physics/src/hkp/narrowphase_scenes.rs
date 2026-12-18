//! Synthetic scenes of the narrowphase's pair kinds ([`super::narrowphase`]) stepped through the
//! world's jobs with the pairs reported by the scene (`HavokWorld::step_without_broadphase`): the
//! shape-vs-list agent with the dispatcher's flip (#8, a moving list on a fixed
//! bare hull), list vs list with the fixed list on A (#9 with command-3 children, the mirror end to
//! end) and on B, the top-level convex agent under the Nn TIM (#10, bare hull on bare hull), a mesh on
//! a mesh (#9 under #9 through the tree branch, with triangle-vs-triangle #10 entries), and the
//! hard errors of the agents that are not ported.
//!
//! No retail gate: neither capture holds a moving body with contact points against a bare convex body,
//! under a list-vs-list entry whose A is the fixed list, under a top-level convex entry that was
//! ever processed (`n5/gate.md` §1), or under a nested #9 entry
//! ([`bvtree_branch.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/bvtree_branch.md)
//! §8). These scenes check what the specs state: which entry and which
//! order the dispatcher makes, the Nn TIM's create, reset and cull, the sense of the mirrored points,
//! and that each body comes to rest on what it falls onto.

use super::contact::{ContactPointAddedEvent, ContactPointConfirmedEvent, ContactPointRemovedEvent, ContactProcessEvent};
use super::entity::{ContactListener, ContactPointCounter, Material, RESPONSE_SIMPLE_CONTACT};
use super::broadphase::Broadphase;
use super::havok_world::{HavokWorld, NoListener, ACTIVATE};
use super::input::{CollisionInput, QualityInputs};
use super::motion::Motion;
use super::narrowphase::{entry_bodies, linear_tim_info, plane_distance, GroupFilter};
use super::shape::{BoxShape, CapsuleShape, ChildShape, Convex, ConvexVerticesShape, ListChild, ListShape, MoppBvTreeShape, RootShape};
use super::world::World;
use super::RigidBody;
use mercs2_formats::havok::{MeshShape, MeshSubpart, MeshTriangle};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;

const STEP: f32 = 1.0 / 60.0;
/// The convex radius of every hull here (the captured hulls' and boxes', `convex_convex.md` §2.5).
const RADIUS: f32 = 0.05;
/// The quality types of the captured boat (3) and terrain (1): the quality table gives 1 for both
/// orders (`[3·10 + 1]`, `[1·10 + 3]`).
const DYNAMIC_QUALITY: u16 = 3;
const FIXED_QUALITY: u16 = 1;
/// The half extents of the falling box.
const BOX: [f32; 3] = [1.0, 0.5, 1.5];
/// A layer table that lets every layer meet every other (filter infos 0 throughout).
pub(super) const OPEN: GroupFilter = GroupFilter { layer_table: [u32::MAX; 32] };

pub(super) fn material() -> Material {
    Material { response_type: RESPONSE_SIMPLE_CONTACT, friction: 0.5, restitution: 0.0 }
}

/// A hull of the box `centre` ± `he`: eight vertices at ± (he − radius) in two blocks of four, so its
/// surface with the radius is the box; its half extents and centre those of the vertices.
pub(super) fn box_hull(centre: [f32; 3], he: [f32; 3]) -> ConvexVerticesShape {
    let v: Vec<[f32; 3]> = (0..8).map(|i: usize| [0, 1, 2].map(|c| centre[c] + if i >> c & 1 == 0 { RADIUS - he[c] } else { he[c] - RADIUS })).collect();
    let block = |k: usize| [0, 1, 2].map(|c| [0, 1, 2, 3].map(|l| v[4 * k + l][c]));
    ConvexVerticesShape { radius: RADIUS, aabb_half_extents: [he[0] - RADIUS, he[1] - RADIUS, he[2] - RADIUS, 0.0], aabb_center: [centre[0], centre[1], centre[2], 0.0], rotated_vertices: vec![block(0), block(1)], num_vertices: 8, plane_equations: Vec::new() }
}

/// A list of one child.
fn list_of(shape: ChildShape) -> RootShape {
    RootShape::List(ListShape::new(vec![ListChild { shape, collision_filter_info: 0 }]))
}

/// The fixed floor hull: the box (±10, 0.5, ±10) whose top is y = 0.
pub(super) fn floor_hull() -> Convex {
    Convex::Vertices(box_hull([0.0, -0.5, 0.0], [10.0, 0.5, 10.0]))
}

/// A MOPP over a `WpMeshShape16` grid of 20 × 20 unit squares in the plane y = 0 from (−10, −10),
/// two triangles each, triangle radius 0.01 (the captured cell's), not extruded.
fn floor_mopp() -> ChildShape {
    grid_mopp(20, 1.0, [-10.0, 0.0, -10.0])
}

/// A MOPP over a `WpMeshShape16` grid of `n` × `n` squares of side `cell` in the plane y = origin.y
/// from `origin`, two triangles each (split along the diagonal from the square's low corner),
/// triangle radius 0.01, not extruded.
fn grid_mopp(n: u16, cell: f32, origin: [f32; 3]) -> ChildShape {
    let mut pool = Vec::new();
    for j in 0..=n {
        for i in 0..=n {
            pool.push([i, 0, j]);
        }
    }
    let at = |i: u16, j: u16| j * (n + 1) + i;
    let mut tris = Vec::new();
    for j in 0..n {
        for i in 0..n {
            tris.push([at(i, j), at(i + 1, j), at(i + 1, j + 1)]);
            tris.push([at(i, j), at(i + 1, j + 1), at(i, j + 1)]);
        }
    }
    let verts: Vec<[f32; 3]> = pool.iter().map(|q| [origin[0] + cell * f32::from(q[0]), origin[1] + cell * f32::from(q[1]), origin[2] + cell * f32::from(q[2])]).collect();
    let (code, info) = mercs2_formats::mopp::encode(&tris.iter().map(|t| t.map(u32::from)).collect::<Vec<_>>(), &verts);
    let mesh = MeshShape {
        disable_welding: 0,
        radius: 0.01,
        subparts: vec![MeshSubpart { origin: [origin[0], origin[1], origin[2], 0.0], scale: [cell; 4], triangles: tris.iter().map(|t| MeshTriangle { indices: *t, extrusion: 0 }).collect(), aabb_vertices: (0..pool.len() as u16).collect() }],
        pool,
    };
    ChildShape::Mopp(MoppBvTreeShape { code, info, mesh })
}

/// The shape keys of [`box_mesh`]'s second subpart start here.
const SUBPART_1: u32 = 1 << 24;

/// A MOPP over a `WpMeshShape16` of the closed box ± [`BOX`]: twelve triangles in two subparts of
/// six (the bottom, the top and the x = −1 side; the three other sides), triangle radius 0.01, not
/// extruded, the MOPP's terminals keyed by subpart and triangle.
fn box_mesh() -> ChildShape {
    let pool: Vec<[u16; 3]> = (0..8u16).map(|i| [i & 1, i >> 1 & 1, i >> 2]).collect();
    let faces: [[u16; 4]; 6] = [[0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5], [0, 2, 3, 1], [4, 5, 7, 6]];
    let tris: Vec<[u16; 3]> = faces.iter().flat_map(|f| [[f[0], f[1], f[2]], [f[0], f[2], f[3]]]).collect();
    let (origin, scale) = ([-BOX[0], -BOX[1], -BOX[2]], [2.0 * BOX[0], 2.0 * BOX[1], 2.0 * BOX[2]]);
    let verts: Vec<[f32; 3]> = pool.iter().map(|q| [0, 1, 2].map(|c| origin[c] + scale[c] * f32::from(q[c]))).collect();
    let keys: Vec<u32> = (0..12u32).map(|t| if t < 6 { t } else { SUBPART_1 | (t - 6) }).collect();
    let (code, info) = mercs2_formats::mopp::encode_keyed(&tris.iter().map(|t| t.map(u32::from)).collect::<Vec<_>>(), &verts, &keys);
    let subpart = |t: &[[u16; 3]]| MeshSubpart { origin: [origin[0], origin[1], origin[2], 0.0], scale: [scale[0], scale[1], scale[2], 1.0], triangles: t.iter().map(|t| MeshTriangle { indices: *t, extrusion: 0 }).collect(), aabb_vertices: (0..8).collect() };
    let mesh = MeshShape { disable_welding: 0, radius: 0.01, subparts: vec![subpart(&tris[..6]), subpart(&tris[6..])], pool };
    ChildShape::Mopp(MoppBvTreeShape { code, info, mesh })
}

/// A contact listener that counts the points added and the points removed.
#[derive(Clone, Default)]
struct AddRemoveCounter {
    added: Arc<AtomicI32>,
    removed: Arc<AtomicI32>,
}

impl AddRemoveCounter {
    fn counts(&self) -> (i32, i32) {
        (self.added.load(Ordering::Relaxed), self.removed.load(Ordering::Relaxed))
    }
}

impl ContactListener for AddRemoveCounter {
    fn contact_point_added(&mut self, _event: &mut ContactPointAddedEvent<'_>) {
        self.added.fetch_add(1, Ordering::Relaxed);
    }
    fn contact_point_confirmed(&mut self, _event: &mut ContactPointConfirmedEvent<'_>) {}
    fn contact_point_removed(&mut self, _event: &ContactPointRemovedEvent<'_>) {
        self.removed.fetch_add(1, Ordering::Relaxed);
    }
    fn contact_process(&mut self, _event: &ContactProcessEvent<'_>) {}
}

/// A body of mass 1000 at height `y` with the box's inertia and a contact counter.
fn dynamic(y: f32) -> (RigidBody, ContactPointCounter) {
    let mut m = Motion::new([0.0, y, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
    m.set_mass(1000.0);
    let i = |a: f32, b: f32| 1000.0 / 3.0 * (a * a + b * b);
    m.set_inertia_local([i(BOX[1], BOX[2]), i(BOX[0], BOX[2]), i(BOX[0], BOX[1])]);
    let counter = ContactPointCounter::default();
    let mut body = RigidBody::new(m, material(), 0x55, 0);
    body.contact_listeners.push(Box::new(counter.clone()));
    (body, counter)
}

fn fixed() -> RigidBody {
    RigidBody::new(Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material(), 9, 0xFFFF)
}

/// A world with the opening level's inputs and the open filter that holds the falling body (`shape`,
/// at `y`) in an active island of its own and the fixed body (`ground`) in the fixed island
/// (`0x6AF9A0`), neither in the broadphase: the scene reports their pair itself. (world, falling,
/// ground, counter).
fn scene(shape: RootShape, y: f32, ground: RootShape) -> (HavokWorld, usize, usize, ContactPointCounter) {
    let mut w = HavokWorld::new(World::default(), CollisionInput::opening_level(), QualityInputs::opening_level(), OPEN, Broadphase::opening_level());
    let (body, counter) = dynamic(y);
    let d = w.create_entity(body, shape, 0, DYNAMIC_QUALITY);
    let g = w.create_entity(fixed(), ground, 0, FIXED_QUALITY);
    w.add_entity_to_island(d, ACTIVATE);
    w.add_entity_to_island(g, ACTIVATE);
    (w, d, g, counter)
}

/// The track of the island entity `d` is in.
fn track(w: &HavokWorld, d: usize) -> &[super::narrowphase::AgentEntry] {
    &w.island(w.entities.bodies[d].island().expect("the body is in an island")).track
}

/// How far under its rest a body dropped from 1.5 m or more may sink on landing: it lands at about
/// 5.3 m/s, 0.09 m a step, a new point is added only once the predicted distance is −0.01 or less
/// (the 1n/Nn TIM and the agent's FULL test, `support_and_tim.md` §2.5), and the solve that answers
/// it is the next step's (`step_and_integrate.md` §1.1): two steps' fall.
const LANDING_SINK: f32 = 0.2;

/// Steps the scene `n` times; the falling body never sinks more than [`LANDING_SINK`] under `rest`.
fn run(w: &mut HavokWorld, d: usize, rest: f32, n: usize) {
    for k in 0..n {
        w.step_without_broadphase(STEP);
        let y = w.entities.bodies[d].motion.translation[1];
        assert!(y > rest - LANDING_SINK, "step {k}: the body at y {y}, through what it rests on at {rest}");
    }
}

/// At rest on `rest`: still, held by the manager's points, which the counter counts.
fn assert_rests(w: &HavokWorld, d: usize, g: usize, rest: f32, counter: &ContactPointCounter) {
    let m = &w.entities.bodies[d].motion;
    assert!((m.translation[1] - rest).abs() < 0.02, "rests at {:?} against {rest}", m.translation);
    assert!(m.linear_velocity().length() < 0.05, "{:?}", m.linear_velocity());
    let points = w.entities.managers[w.entry_manager(d, g)].atom.num_contact_points();
    assert!(points > 0);
    assert_eq!(counter.count(), points as i32);
}

/// A moving list of one box hull reported as (list, fixed bare hull): tbl[10][7] = 7 flips
/// (`FUN_00909000`), so the entry is (hull, list) with agent3 tbl[7][10] = 8, the manager built in
/// that order (A = the fixed hull); the 1n machine gives the list's child a #10 TIM entry; the body
/// comes to rest on the hull, its points counted.
#[test]
fn a_list_on_a_bare_hull_takes_the_flipped_shape_vs_list_agent() {
    let (mut w, d, g, counter) = scene(list_of(ChildShape::Convex(Convex::Vertices(box_hull([0.0; 3], BOX)))), 2.0, RootShape::Convex(floor_hull()));
    w.pair_added(d, g, &mut NoListener);
    assert_eq!(entry_bodies(track(&w, d)), [(g, d)]);
    assert_eq!(w.entry_kind(d, g), (2, 8));
    let m = w.entry_manager(d, g);
    assert_eq!((w.entities.managers[m].body_a, w.entities.managers[m].body_b), (g, d));
    run(&mut w, d, BOX[1], 240);
    let entries = w.list_entries(g, d);
    assert_eq!(entries.len(), 1);
    assert_eq!((entries[0].0, entries[0].1), (0, 4));
    assert!(entries[0].2 > 0, "{entries:?}");
    assert_rests(&w, d, g, BOX[1], &counter);
}

/// A moving bare hull on a fixed list of one MOPP: tbl[7][10] = 8, no flip, so the entry is (hull,
/// list); the 1n machine of #8 gives the list's MOPP child tbl[7][11] = 3, a command-2 entry
/// (`0x90C68B`) whose own 1n stream holds the triangles' #10 entries; the hull comes to rest on the
/// triangles (radius 0.01), its points counted.
#[test]
fn a_bare_hull_on_a_list_runs_the_1n_command_2() {
    let (mut w, d, g, counter) = scene(RootShape::Convex(Convex::Vertices(box_hull([0.0; 3], BOX))), 2.0, list_of(floor_mopp()));
    w.pair_added(d, g, &mut NoListener);
    assert_eq!(entry_bodies(track(&w, d)), [(d, g)]);
    assert_eq!(w.entry_kind(d, g), (2, 8));
    run(&mut w, d, BOX[1] + 0.01, 240);
    assert_eq!(w.list_entries(d, g), [(0, 2, 0)]);
    assert_rests(&w, d, g, BOX[1] + 0.01, &counter);
}

/// A moving list of one box hull on a fixed list of one floor hull: #9, whose (hull, hull) child is
/// tbl[7][7] = 10, a command-4 child entry under `FUN_0090CF30`'s TIM (`0x90D8C4`, the 1n one's
/// arithmetic); the box comes to rest on the floor, its points counted.
#[test]
fn a_list_on_a_list_of_a_hull_runs_the_child_tim() {
    let (mut w, d, g, counter) = scene(list_of(ChildShape::Convex(Convex::Vertices(box_hull([0.0; 3], BOX)))), 2.0, list_of(ChildShape::Convex(floor_hull())));
    w.pair_added(d, g, &mut NoListener);
    assert_eq!(w.entry_kind(d, g), (2, 9));
    run(&mut w, d, BOX[1], 240);
    assert_eq!(w.child_entries(d, g), [(0, 0, 4)]);
    assert_rests(&w, d, g, BOX[1], &counter);
}

/// A moving list of one box hull and a fixed list of one MOPP: in the order (fixed, moving) the #9
/// entry has the fixed list on A (#9 never flips), so the (MOPP, hull) child is tbl[11][7] = 2,
/// flipped: command 3, run on `FUN_0090C140`'s input and mirrored; in the order (moving, fixed) the
/// child is tbl[7][11] = 3, command 2. Each comes to rest on the triangles (radius 0.01); the mirrored
/// points' normals point from the manager's B to its A, so down from the box in the first order and
/// up to it in the second.
#[test]
fn list_vs_list_in_both_orders_mirrors_the_flipped_child() {
    let mut rest = Vec::new();
    for fixed_first in [true, false] {
        let (mut w, d, g, counter) = scene(list_of(ChildShape::Convex(Convex::Vertices(box_hull([0.0; 3], BOX)))), 2.0, list_of(floor_mopp()));
        let (a, b) = if fixed_first { (g, d) } else { (d, g) };
        w.pair_added(a, b, &mut NoListener);
        assert_eq!(entry_bodies(track(&w, d)), [(a, b)]);
        assert_eq!(w.entry_kind(a, b), (2, 9));
        run(&mut w, d, BOX[1] + 0.01, 240);
        assert_eq!(w.child_entries(a, b), [(0, 0, if fixed_first { 3 } else { 2 })]);
        let tris = w.triangle_entries(a, b, 0, 0);
        assert!(tris.iter().all(|t| t.1 == 4) && tris.iter().any(|t| t.2 > 0), "{tris:?}");
        assert_rests(&w, d, g, BOX[1] + 0.01, &counter);
        let mgr = &w.entities.managers[w.entry_manager(a, b)];
        assert_eq!((mgr.body_a, mgr.body_b), (a, b));
        for p in &mgr.atom.points {
            let down = p.separating_normal[1] < -0.99;
            assert_eq!(down, fixed_first, "normal {:?}", p.separating_normal);
        }
        rest.push(w.entities.bodies[d].motion.translation[1]);
    }
    assert!((rest[0] - rest[1]).abs() < 0.01, "{rest:?}");
}

/// A bare hull falling on a bare hull: tbl[7][7] = 10, no flip, a top-level command-4 entry
/// (`FUN_009090C0`): created by `add_pair` with time −1.0 and sep 0; the first step's RESET (time ≠
/// start) puts the reset distance in and the agent's FULL path rewrites all four lanes of sep from
/// the GSK; while separated by the tolerance or more, each step's PLANE test culls the agent: sep.xyz
/// keeps its bits and sep.w becomes f32(sep.w − f32(sep·lin + lin.w)) with this step's linearTimInfo;
/// the box comes to rest on the floor; thrown up off it, a PLANE cull with points removes them
/// (slot 2).
#[test]
fn a_bare_hull_on_a_bare_hull_runs_the_nn_tim() {
    let (mut w, d, g, counter) = scene(RootShape::Convex(Convex::Vertices(box_hull([0.0; 3], BOX))), 3.0, RootShape::Convex(floor_hull()));
    w.pair_added(d, g, &mut NoListener);
    assert_eq!(entry_bodies(track(&w, d)), [(d, g)]);
    assert_eq!(w.entry_kind(d, g), (4, 10));
    let (time, sep, n) = w.convex_entry(d, g);
    assert_eq!((time.to_bits(), sep.map(f32::to_bits), n), (0xBF80_0000, [0; 4], 0));

    w.step_without_broadphase(STEP);
    let (time, mut sep, _) = w.convex_entry(d, g);
    assert_eq!(time, w.narrowphase.input.step_info.end_time);
    assert_ne!(sep[3].to_bits(), 0xFF7F_FFEE, "the FULL path rewrote sep.w");
    assert!((sep[1].abs() - 1.0).abs() < 1e-5 && (sep[3] - 2.5).abs() < 0.01, "{sep:?}");
    let mut culled = 0;
    while sep[3] >= w.narrowphase.input.tolerance {
        w.step_without_broadphase(STEP);
        let lin = linear_tim_info(&w.entities.bodies[d].motion, &w.entities.bodies[g].motion, w.narrowphase.input.step_info.delta_time);
        let (time, next, _) = w.convex_entry(d, g);
        assert_eq!(time, w.narrowphase.input.step_info.end_time);
        let want = plane_distance(&sep, &lin);
        if want >= w.narrowphase.input.tolerance {
            assert_eq!(next[..3].iter().map(|x| x.to_bits()).collect::<Vec<_>>(), sep[..3].iter().map(|x| x.to_bits()).collect::<Vec<_>>());
            assert_eq!(next[3].to_bits(), want.to_bits());
            culled += 1;
        }
        sep = next;
    }
    assert!(culled > 10, "{culled} culled steps");
    run(&mut w, d, BOX[1], 240);
    assert_rests(&w, d, g, BOX[1], &counter);

    w.entities.bodies[d].motion.set_linear_velocity([0.0, 4.0, 0.0, 0.0]);
    let mut freed = false;
    for _ in 0..30 {
        w.step_without_broadphase(STEP);
        let (_, sep, n) = w.convex_entry(d, g);
        if sep[3] >= w.narrowphase.input.tolerance {
            assert_eq!(n, 0, "a culled entry holds no point");
            assert_eq!(w.entities.managers[w.entry_manager(d, g)].atom.num_contact_points(), 0);
            assert_eq!(counter.count(), 0);
            freed = true;
        }
    }
    assert!(freed, "the box never rose past the tolerance");
}

/// Two bare boxes: tbl[5][5] = 12, the box-box agent, which is not ported: the entry is made (one
/// `[unported]` line) and the pair makes no contacts.
#[test]
fn box_on_box_makes_an_agent_12_entry_with_no_contacts() {
    let cube = || RootShape::Convex(Convex::Box(BoxShape { radius: RADIUS, half_extents: [0.5, 0.5, 0.5, 0.5] }));
    let (mut w, d, g, _) = scene(cube(), 2.0, cube());
    w.pair_added(d, g, &mut NoListener);
    assert_eq!(w.entry_kind(d, g).1, 12);
    w.step_without_broadphase(STEP);
    assert_eq!(w.entities.managers[w.entry_manager(d, g)].atom.points.len(), 0);
}

/// Two moving bodies in two active islands whose pair is reported with the world unlocked:
/// `FUN_008EB300` merges the islands at once (`FUN_006B1200` → `0x6B1260`): with one entity each the
/// first argument's island survives (its index is the lower), the other's entity is appended, and
/// the entry goes on the survivor's track, a top-level convex entry in the reported order. No retail
/// gate: no capture holds a merge in progress.
#[test]
fn two_moving_bodies_are_merged_into_one_island() {
    let (mut w, d, _, _) = scene(RootShape::Convex(floor_hull()), 2.0, RootShape::Convex(floor_hull()));
    let (body, _) = dynamic(5.0);
    let e = w.create_entity(body, RootShape::Convex(floor_hull()), 0, DYNAMIC_QUALITY);
    w.add_entity_to_island(e, ACTIVATE);
    let (of_d, of_e) = (w.entities.bodies[d].island().unwrap(), w.entities.bodies[e].island().unwrap());
    assert_eq!(w.active_islands(), [of_d, of_e]);
    w.pair_added(d, e, &mut NoListener);
    assert_eq!(w.active_islands(), [of_d]);
    assert_eq!(w.island(of_d).entities, [d, e]);
    assert_eq!((w.entities.bodies[e].island(), w.entities.bodies[e].storage_index()), (Some(of_d), 1));
    assert_eq!(entry_bodies(track(&w, d)), [(d, e)]);
    assert_eq!(w.entry_kind(d, e), (4, 10));
}

/// The fixed mesh of the mesh-on-mesh scenes: a 3 × 3 grid of 6 m squares in the plane y = 0 whose
/// centre square (triangles 8 and 9) holds the box's footprint.
fn coarse_floor() -> ChildShape {
    grid_mopp(3, 6.0, [-9.0, 0.0, -9.0])
}

/// The keys of the centre square's two triangles in [`coarse_floor`].
const CENTRE_SQUARE: [u32; 2] = [8, 9];
/// Where [`box_mesh`] rests on a mesh floor at y = 0: its half height over the two triangle radii.
const MESH_REST: f32 = BOX[1] + 0.02;

/// How far over its rest the box starts. A triangle entry adds its first point only once the predicted
/// distance is −0.01 or less (the agent's FULL test, `support_and_tim.md` §2.5), and two triangles
/// have only their radii, 0.02 m together, between touching and crossing: from this height the box
/// meets the floor at about 0.5 m/s, under 0.01 m a step, and stays on the floor's upper side.
const MESH_DROP: f32 = 0.005;

/// A moving list of one MOPP over [`box_mesh`] [`MESH_DROP`] over its rest on a fixed list of one MOPP
/// over [`coarse_floor`], the two motions' objectRadius set, their pair added with the fixed body first
/// or second: (world, A, B, moving, counter, add/remove counts).
fn mesh_scene(fixed_first: bool, moving_radius: f32, fixed_radius: f32) -> (HavokWorld, usize, usize, usize, ContactPointCounter, AddRemoveCounter) {
    let (mut w, d, g, counter) = scene(list_of(box_mesh()), MESH_REST + MESH_DROP, list_of(coarse_floor()));
    w.entities.bodies[d].motion.object_radius = moving_radius;
    w.entities.bodies[g].motion.object_radius = fixed_radius;
    let events = AddRemoveCounter::default();
    w.entities.bodies[d].contact_listeners.push(Box::new(events.clone()));
    let (a, b) = if fixed_first { (g, d) } else { (d, g) };
    w.pair_added(a, b, &mut NoListener);
    assert_eq!(entry_bodies(track(&w, d)), [(a, b)]);
    assert_eq!(w.entry_kind(a, b), (2, 9));
    (w, a, b, d, counter, events)
}

/// A moving list of one MOPP on a fixed list of one MOPP: the #9 child (MOPP, MOPP) is tbl[11][11] = 9,
/// a command-2 entry with its own stream, run by #9's tree branch (`bvtree_branch.md` §7): whichever
/// tree the objectRadius test picks (B's larger or tied radius queries B's tree; in either pair
/// order, for the fixed body's tree and for the box's), the stream holds triangle-vs-triangle
/// entries of tbl[4][4] = 10, command 4, in (keyA, keyB) order, between the box's triangles of both
/// subparts and the two floor triangles under it; the box comes to rest on the floor's triangles,
/// held by points the counter counts, at the same height in the four cases.
///
/// No retail gate: no capture holds a nested #9 entry (`bvtree_branch.md` §8). The scene checks what
/// the spec states: the entry kinds, the stream's order, and that the body rests.
#[test]
fn a_mesh_on_a_mesh_runs_the_nested_list_agent_over_triangle_pairs() {
    let mut rest = Vec::new();
    for (fixed_first, moving_radius, fixed_radius, what) in [
        (false, 2.0, 20.0, "B, the fixed body, has the larger radius: its tree is queried and the box's triangles are enumerated"),
        (true, 2.0, 20.0, "A, the fixed body, has the larger radius: its tree is queried"),
        (true, 1.0, 1.0, "a tie queries B's tree, the box's, and enumerates the floor's 18 triangles"),
        (false, 20.0, 2.0, "A, the box, has the larger radius: its tree is queried and the floor's triangles are enumerated"),
    ] {
        let (mut w, a, b, d, counter, _) = mesh_scene(fixed_first, moving_radius, fixed_radius);
        let g = if fixed_first { a } else { b };
        run(&mut w, d, MESH_REST, 240);
        assert_eq!(w.child_entries(a, b), [(0, 0, 2)], "{what}");
        let nested = w.nested_entries(a, b, 0, 0);
        assert!(nested.iter().all(|e| e.2 == 4), "{what}: {nested:X?}");
        assert!(nested.iter().any(|e| e.3 > 0), "{what}: {nested:X?}");
        assert!(nested.windows(2).all(|w| (w[0].0, w[0].1) < (w[1].0, w[1].1)), "{what}: the stream is in (keyA, keyB) order: {nested:X?}");
        let keys = |of_box: bool| -> std::collections::BTreeSet<u32> { nested.iter().map(|e| if of_box == fixed_first { e.1 } else { e.0 }).collect() };
        let (box_keys, floor_keys) = (keys(true), keys(false));
        assert!(box_keys.contains(&0) && box_keys.contains(&1), "{what}: the box's bottom triangles: {box_keys:X?}");
        assert!(box_keys.iter().any(|k| *k >= SUBPART_1) && box_keys.iter().all(|k| k & 0x00FF_FFFF < 6 && k >> 24 < 2), "{what}: the box's keys: {box_keys:X?}");
        assert_eq!(floor_keys.iter().copied().collect::<Vec<_>>(), CENTRE_SQUARE, "{what}: the floor's triangles under the box");
        assert_rests(&w, d, g, MESH_REST, &counter);
        rest.push(w.entities.bodies[d].motion.translation[1]);
    }
    assert!(rest.iter().all(|y| (y - rest[0]).abs() < 0.01), "{rest:?}");
}

/// With nothing moved between two runs of the agents, the nested stream's pair list is the same, so
/// every pair matches its entry in turn (`FUN_0090CF30`'s equal branch, `0x90D09E`..`0x90D107`): the
/// stream keeps its entries, their point counts and the manager's points, and no point is added or
/// removed. No retail gate (`bvtree_branch.md` §8).
#[test]
fn an_unchanged_pair_set_keeps_the_nested_stream_and_its_points() {
    let (mut w, a, b, d, counter, events) = mesh_scene(false, 2.0, 20.0);
    run(&mut w, d, MESH_REST, 240);
    let manager = w.entry_manager(a, b);
    let before = (w.nested_entries(a, b, 0, 0), events.counts(), w.entities.managers[manager].atom.points.len(), w.entities.managers[manager].id_table.clone());
    assert!(before.2 > 0);
    let island = w.entities.bodies[d].island().expect("the box is in an island");
    for _ in 0..3 {
        w.narrowphase_job(island, &mut NoListener);
        let after = (w.nested_entries(a, b, 0, 0), events.counts(), w.entities.managers[manager].atom.points.len(), w.entities.managers[manager].id_table.clone());
        assert_eq!(after, before);
    }
    assert_eq!(counter.count(), before.2 as i32);
}

/// The nested stream is destroyed through its entries (agent3[9] slot 1 `0x925320` → `FUN_0090BCB0`,
/// which calls slot 1 of every entry, the #10 entries' `0x901360`): when the pair's overlap ends
/// (`remove_pair` → `FUN_00909A20`) and when the two list children's boxes stop overlapping
/// (`FUN_0090CF30`'s destroy branch on the top stream, the box thrown up at 100 m/s for one step), every
/// point the triangle entries held is removed. No retail gate (`bvtree_branch.md` §8).
#[test]
fn destroying_the_nested_stream_removes_its_triangle_entries_points() {
    for end_overlap in [true, false] {
        let (mut w, a, b, d, counter, events) = mesh_scene(true, 2.0, 20.0);
        run(&mut w, d, MESH_REST, 240);
        let manager = w.entry_manager(a, b);
        let held = w.entities.managers[manager].atom.points.len();
        assert!(held > 0 && counter.count() == held as i32);
        let (added, removed) = events.counts();
        if end_overlap {
            w.pair_removed(a, b, &mut NoListener);
            assert!(entry_bodies(track(&w, d)).is_empty());
            // The entry's end deletes its manager (`FUN_008EB3E0` `0x8EB47E`).
            assert!(w.entities.managers.get(manager).is_none());
        } else {
            w.entities.bodies[d].motion.set_linear_velocity([0.0, 100.0, 0.0, 0.0]);
            w.step_without_broadphase(STEP);
            assert!(w.entities.bodies[d].motion.translation[1] > MESH_REST + 1.0, "at {:?}", w.entities.bodies[d].motion.translation);
            assert_eq!(w.child_entries(a, b), [], "the list children's boxes are apart");
            assert_eq!(w.entities.managers[manager].atom.points.len(), 0);
        }
        assert_eq!(counter.count(), 0, "end_overlap {end_overlap}");
        assert_eq!(events.counts(), (added, removed + held as i32), "end_overlap {end_overlap}: each held point removed once, none added");
    }
}

/// A moving bare capsule on a fixed list of one MOPP: #8 (tbl[6][10]), its 1n child (6, 11) is #3, and
/// the triangles under it are tbl[6][4] = 14, the capsule-triangle agent, which is not ported: their
/// entries are made empty (one `[unported]` line) and the capsule makes no contacts.
#[test]
fn capsule_on_triangles_makes_agent_14_entries_with_no_contacts() {
    let capsule = RootShape::Convex(Convex::Capsule(CapsuleShape { radius: 0.3, vertex_a: [-1.0, 0.0, 0.0, 0.0], vertex_b: [1.0, 0.0, 0.0, 0.0] }));
    let (mut w, d, g, _) = scene(capsule, 0.35, list_of(floor_mopp()));
    w.pair_added(d, g, &mut NoListener);
    assert_eq!(w.entry_kind(d, g), (2, 8));
    w.step_without_broadphase(STEP);
    assert_eq!(w.entities.managers[w.entry_manager(d, g)].atom.points.len(), 0);
}
