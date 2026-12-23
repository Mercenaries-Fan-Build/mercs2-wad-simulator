//! Job shapeless: rigid bodies without a shape. The exe's vectors of the world's add, batch add, removal and body
//! queries, and worlds that hold such a body.

use mercs2_formats::fn_vectors::{Case, End, Vectors};
use mercs2_physics::hkp::broadphase::{Broadphase, BroadphaseHandle};
use mercs2_physics::hkp::entity::RESPONSE_SIMPLE_CONTACT;
use mercs2_physics::hkp::input::{CollisionInput, QualityInputs};
use mercs2_physics::hkp::narrowphase::{GroupFilter, OPENING_LEVEL_LAYER_TABLE};
use mercs2_physics::hkp::shape::{BoxShape, Convex, RootShape};
use mercs2_physics::hkp::{HavokWorld, JointData, LimitedHinge, Material, Motion, NoListener, RigidBody, World, ACTIVATE, DO_NOT_ACTIVATE};

const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

mod support {
    use super::{Case, End, Vectors, IMAGE_SHA256};

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((v.header("function"), v.header("image_sha256")), (Some(function), Some(IMAGE_SHA256)));
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}: {}", c.index, c.detail);
        }
        v
    }

    /// The word at `offset` of a buffer input or output.
    pub fn word(b: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(b[offset..offset + 4].try_into().expect("four bytes"))
    }

    /// The names of the stubs case `c` called, in order.
    pub fn called(v: &Vectors, c: &Case) -> Vec<String> {
        v.calls(c.index as usize, 0).unwrap_or_else(|e| panic!("{e}")).into_iter().map(|c| c.stub).collect()
    }
}

use support::{called, load, word};

fn world() -> HavokWorld {
    HavokWorld::new(World::default(), CollisionInput::opening_level(), QualityInputs::opening_level(), GroupFilter { layer_table: OPENING_LEVEL_LAYER_TABLE }, Broadphase::opening_level())
}

fn material() -> Material {
    Material { response_type: RESPONSE_SIMPLE_CONTACT, friction: 0.5, restitution: 0.0 }
}

fn cube() -> Option<RootShape> {
    Some(RootShape::Convex(Convex::Box(BoxShape { radius: 0.05, half_extents: [0.5, 0.5, 0.5, 0.05] })))
}

/// A fixed body at `y`, its collidable with `shape`.
fn fixed(w: &mut HavokWorld, y: f32, shape: Option<RootShape>) -> usize {
    let motion = Motion::new_fixed([0.0, y, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1);
    w.create_entity(RigidBody::new(motion, material(), 0xFFFF_FFFF, 0xFFFF), shape, 0, 1)
}

/// A box of mass 10 at `y`, its collidable with `shape`.
fn moving(w: &mut HavokWorld, y: f32, shape: Option<RootShape>) -> usize {
    let mut m = Motion::new([0.0, y, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
    m.set_mass(10.0);
    let i = 10.0 / 6.0;
    m.set_inertia_local([i, i, i]);
    w.create_entity(RigidBody::new(m, material(), 0xFFFF_FFFF, 0), shape, 0, 3)
}

/// Whether the broadphase holds entity `e` (every body here stands within 100 of the origin).
fn in_broadphase(w: &HavokWorld, e: usize) -> bool {
    w.in_aabb([-100.0; 3], [100.0; 3]).unwrap_or_else(|e| panic!("{e}")).contains(&BroadphaseHandle::Entity(e))
}

#[test]
fn fn_006af720_the_single_add_makes_no_broadphase_entry_without_a_shape() {
    let v = load(include_str!("fn_vectors/006af720.vec"), "0x006af720");
    assert_eq!(v.cases.len(), 2);
    for c in &v.cases {
        let shaped = word(&c.inputs[1], 0x10) != 0;
        let calls = called(&v, c);
        assert_eq!(calls, if shaped { vec!["update_aabb", "bp_add"] } else { Vec::new() }, "case {}", c.index);
        let mut w = world();
        let e = fixed(&mut w, 0.0, if shaped { cube() } else { None });
        assert!(w.add_entity(e, DO_NOT_ACTIVATE, &mut NoListener));
        assert!(w.entities.bodies[e].in_world(), "case {}", c.index);
        assert_eq!(w.narrowphase.body(e).entity_aabb.is_some(), calls.contains(&"update_aabb".to_string()), "case {}: the box", c.index);
        assert_eq!(in_broadphase(&w, e), calls.contains(&"bp_add".to_string()), "case {}: the broadphase", c.index);
    }
}

#[test]
fn fn_006afb20_the_removal_leaves_the_broadphase_alone_without_a_shape() {
    let v = load(include_str!("fn_vectors/006afb20.vec"), "0x006afb20");
    assert_eq!(v.cases.len(), 2);
    for c in &v.cases {
        let shaped = word(&c.inputs[1], 0x10) != 0;
        assert_eq!(called(&v, c), if shaped { vec!["sim_reset", "bp_remove"] } else { Vec::new() }, "case {}", c.index);
        let mut w = world();
        let e = fixed(&mut w, 0.0, if shaped { cube() } else { None });
        let other = fixed(&mut w, 0.25, cube());
        for h in [e, other] {
            w.add_entity(h, DO_NOT_ACTIVATE, &mut NoListener);
            w.add_reference(h);
        }
        // The broadphase's removal panics on a handle it does not hold.
        assert!(w.remove_entity(e, &mut NoListener), "case {}", c.index);
        assert!(!w.entities.bodies[e].in_world() && !in_broadphase(&w, e) && in_broadphase(&w, other), "case {}", c.index);
    }
}

#[test]
fn fn_008da450_the_batch_add_gives_the_broadphase_only_the_shaped_entities() {
    let v = load(include_str!("fn_vectors/008da450.vec"), "0x008da450");
    assert_eq!(v.cases.len(), 11);
    let mut shapeless_seen = 0;
    for c in &v.cases {
        // Inputs: world, entities, n, activation, islands, island, input, e0, e1, e2, …
        let n = c.input_u32(2) as usize;
        assert!(n <= 3, "case {}: the spec has three entities", c.index);
        let activation = c.input_u32(3);
        let entity = |k: usize| &c.inputs[7 + k];
        let calls = v.calls(c.index as usize, 0).unwrap_or_else(|e| panic!("{e}"));
        let of = |name: &str| calls.iter().filter(|call| call.stub == name).collect::<Vec<_>>();
        // The island add is made for every entity, in order; its entity argument names them.
        let all: Vec<u32> = of("island_add").iter().map(|call| call.args[1].word).collect();
        assert_eq!(all.len(), n, "case {}", c.index);
        let boxed: Vec<usize> = of("child_boxes").iter().map(|call| all.iter().position(|&a| a == call.args[0].word).expect("an entity of the batch")).collect();
        let shaped: Vec<bool> = (0..n).map(|k| word(entity(k), 0x10) != 0).collect();
        assert_eq!(boxed, (0..n).filter(|&k| shaped[k]).collect::<Vec<_>>(), "case {}: 0x8DD7D0 for the shaped ones alone", c.index);
        assert_eq!(of("get_aabb").len(), boxed.len(), "case {}", c.index);
        if n > 0 {
            let handles = &of("batch_add")[0].args[1].bytes;
            assert_eq!(word(handles, 4) as usize, boxed.len(), "case {}: the batch's count", c.index);
            for k in 0..n {
                let after = &c.outputs[1 + k];
                assert_eq!((word(after, 0x30), word(after, 0x40)), (1, 0), "case {}: entity {k}'s record is invalid", c.index);
            }
        }
        shapeless_seen += shaped.iter().filter(|s| !**s).count();

        let mut w = world();
        let handles: Vec<usize> = (0..n)
            .map(|k| {
                let shape = if shaped[k] { cube() } else { None };
                if entity(k)[0xD8] == 7 { fixed(&mut w, 2.0 * k as f32, shape) } else { moving(&mut w, 2.0 * k as f32, shape) }
            })
            .collect();
        assert!(w.add_entities(&handles, activation, &mut NoListener), "case {}", c.index);
        let held: Vec<usize> = (0..n).filter(|&k| in_broadphase(&w, handles[k])).collect();
        assert_eq!(held, boxed, "case {}: the broadphase", c.index);
        for &e in &handles {
            assert!(w.entities.bodies[e].in_world() && w.entities.bodies[e].island().is_some(), "case {}", c.index);
            assert!(w.narrowphase.body(e).entity_aabb.is_none(), "case {}: no record is written", c.index);
        }
    }
    assert!(shapeless_seen > 8, "the shapeless arm is reached: {shapeless_seen}");
}

#[test]
fn fn_0041ccf0_the_body_box_cast_misses_a_body_without_a_shape() {
    let v = load(include_str!("fn_vectors/0041ccf0.vec"), "0x0041ccf0");
    let mut w = world();
    let e = fixed(&mut w, 0.0, None);
    w.add_entity(e, DO_NOT_ACTIVATE, &mut NoListener);
    for c in &v.cases {
        let at = |i: usize| [0, 4, 8].map(|o| f32::from_bits(word(&c.inputs[i], o)));
        let got = w.body_ray(e, at(1), at(2)).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(got.to_bits(), c.output_u32(0), "case {}", c.index);
    }
}

#[test]
fn fn_00431370_an_objects_box_passes_over_links_without_a_shape() {
    let v = load(include_str!("fn_vectors/00431370.vec"), "0x00431370");
    let mut w = world();
    let bodies: Vec<BroadphaseHandle> = (0..3)
        .map(|k| {
            let e = fixed(&mut w, 5.0 + k as f32, None);
            w.add_entity(e, DO_NOT_ACTIVATE, &mut NoListener);
            BroadphaseHandle::Entity(e)
        })
        .collect();
    for c in &v.cases {
        let count = word(&c.inputs[0], 0x50) as usize;
        assert!(count <= bodies.len(), "case {}: the spec has three links", c.index);
        let got = w.object_box(&bodies[..count], c.input_u32(2) != 0);
        let want: [u32; 6] = std::array::from_fn(|k| word(&c.outputs[0], 4 * k));
        assert_eq!(got.map(f32::to_bits), want, "case {}", c.index);
    }
}

/// A fixed body without a shape beside a shaped fixed one, a box hinged to it, added one by one or as a batch:
/// the box hangs from it, the queries pass it over, and both leave the world.
fn hang(batch: bool) {
    let mut w = world();
    let ground = fixed(&mut w, -20.0, cube());
    let holder = fixed(&mut w, 5.0, None);
    let leaf = moving(&mut w, 5.0, cube());
    let loose = moving(&mut w, 30.0, cube());
    let all = [ground, holder, leaf, loose];
    if batch {
        assert!(w.add_entities(&all, ACTIVATE, &mut NoListener));
    } else {
        for e in all {
            assert!(w.add_entity(e, ACTIVATE, &mut NoListener));
        }
    }
    for e in all {
        w.add_reference(e);
    }
    assert_eq!(w.entities.bodies[holder].island(), w.entities.bodies[ground].island(), "both fixed bodies are in the fixed island");
    assert!(!in_broadphase(&w, holder) && in_broadphase(&w, ground) && in_broadphase(&w, leaf));
    let joint = w.entities.create_joint(leaf, holder, JointData::LimitedHinge(LimitedHinge::new()), 1);
    assert!(w.add_joint(joint, &mut NoListener));
    for _ in 0..90 {
        w.step(1.0 / 60.0, &mut NoListener, &mut |_, _, _| {});
    }
    let y = |w: &HavokWorld, e: usize| w.motion(e).translation[1];
    assert!((y(&w, leaf) - 5.0).abs() < 0.05, "the hinge holds the box: {}", y(&w, leaf));
    assert!(y(&w, loose) < 25.0, "the free box falls: {}", y(&w, loose));
    assert_eq!(y(&w, holder), 5.0);

    let link = BroadphaseHandle::Entity(holder);
    assert_eq!(w.object_box(&[link], true), [0.0; 6]);
    let around = w.object_box(&[link, BroadphaseHandle::Entity(leaf)], true);
    assert_eq!(around, w.object_box(&[BroadphaseHandle::Entity(leaf)], true));
    let hit = w.object_ray(&[link, BroadphaseHandle::Entity(leaf)], [0.0, 5.0, -5.0], [0.0, 5.0, 5.0]).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(hit.map(|h| h.0), Some(1), "the cast passes the holder over and strikes the box");
    assert!(w.narrowphase.body(holder).shape.is_none());
    w.update_collision_filter_on_entity(holder, true, true, &mut NoListener);

    assert!(w.remove_entity(holder, &mut NoListener));
    w.activate(leaf);
    for _ in 0..60 {
        w.step(1.0 / 60.0, &mut NoListener, &mut |_, _, _| {});
    }
    assert!(y(&w, leaf) < 3.0, "without the hinge the box falls: {}", y(&w, leaf));
    for e in [ground, leaf, loose] {
        assert!(w.remove_entity(e, &mut NoListener));
    }
}

#[test]
fn a_box_hangs_from_a_body_without_a_shape_added_one_by_one() {
    hang(false);
}

#[test]
fn a_box_hangs_from_a_body_without_a_shape_added_as_a_batch() {
    hang(true);
}

/// No construction makes a body that moves without a shape (`0x418539`), and the exe faults on one in a stepped
/// island (`0x8EF56D`); the port keeps stepping it without a box or a broadphase node.
#[test]
fn a_moving_body_without_a_shape_is_stepped_without_a_box() {
    let mut w = world();
    let bare = moving(&mut w, 10.0, None);
    let shaped = moving(&mut w, 10.0, cube());
    w.add_entities(&[bare, shaped], ACTIVATE, &mut NoListener);
    for _ in 0..30 {
        w.step(1.0 / 60.0, &mut NoListener, &mut |_, _, _| {});
    }
    assert!(w.motion(bare).translation[1] < 10.0);
    assert!(w.narrowphase.body(bare).entity_aabb.is_none() && !in_broadphase(&w, bare));
}

/// `_pmcoutpost_gate` as it is built: its joints are held by a fixed body with no shape.
#[cfg(feature = "retail")]
mod retail {
    use std::path::Path;

    use mercs2_formats::ffcs::load_ffcs_archive;
    use mercs2_formats::ucfx::extract_chunk_body;
    use mercs2_physics::hkp::body::{create_physics, BuildArgs, EnableBits, InstanceBody, ModelPhysics, SystemGroups, IDENTITY_MATRIX, OWNER_LAYER_RECORDS};
    use mercs2_physics::hkp::gate::{GateEvent, GateEventKind, PoweredGates};

    use mercs2_physics::hkp::{NoListener, ACTIVATE};

    /// The model's `PHY2` and its intact node-enable bits (a set bit for every node the activation table does not
    /// clear), as CreatePhysics copies them for an instance that is not destroyed.
    fn model(hash: u32) -> (ModelPhysics, EnableBits) {
        let wad = mercs2_formats::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"));
        let mut f = std::fs::File::open(&wad).unwrap_or_else(|e| panic!("open {}: {e}", wad.display()));
        let size = f.metadata().expect("stat vz.wad").len();
        let arch = load_ffcs_archive(&mut f, size).expect("read FFCS tables");
        let container = mercs2_formats::texture::extract_model(&mut f, &arch, hash).unwrap_or_else(|e| panic!("{e}"));
        let body = extract_chunk_body(&container, b"PHY2").unwrap_or_else(|| panic!("model 0x{hash:08X} carries no PHY2"));
        let physics = ModelPhysics::from_phy2(&body).unwrap_or_else(|e| panic!("model 0x{hash:08X}: {e}"));
        let intact = mercs2_formats::render_node::activation_enable(&container).unwrap_or_else(|e| panic!("model 0x{hash:08X}: {e}"));
        let top = physics.records.nodes.iter().map(|n| usize::try_from(n.hier_index).map_or(0, |k| k + 1)).max().unwrap_or(0);
        let bits = intact.len().max(top);
        assert!(bits < 0x10000, "model 0x{hash:08X}: {bits} nodes");
        let words = (0..bits.div_ceil(32)).map(|w| (0..32).fold(0u32, |acc, b| if intact.get(32 * w + b).copied().unwrap_or(true) { acc | 1 << b } else { acc })).collect();
        (physics, EnableBits { words })
    }

    #[test]
    fn a_gate_whose_frame_has_no_shape_gets_its_joints_and_its_leaves_turn() {
        let (model, enable) = model(0x6307_D65B);
        let args = BuildArgs { matrix: IDENTITY_MATRIX, layer_record: OWNER_LAYER_RECORDS[3], quality: 3, extra_shape: None, subsystem_bits: 0, owner_merges: false, enable, quality_promotion: false, layer_global: 30, stabilized: false, two_pass: false };
        let mut w = super::world();
        let mut counter = 0;
        let (built, _) = create_physics(&model, &args, SystemGroups::Allocate { counter: &mut counter }, -1.0).unwrap_or_else(|e| panic!("{e}"));
        let mut bodies = Vec::new();
        for b in built {
            let node = b.node;
            let world_body = b.into_world_body().unwrap_or_else(|e| panic!("{e}"));
            let body = w.create_entity(world_body.body, world_body.shape,world_body.collision_filter_info, world_body.quality_type);
            w.add_entity(body, ACTIVATE, &mut NoListener);
            bodies.push(InstanceBody { node, body });
        }
        let bare: Vec<usize> = bodies.iter().map(|b| b.body).filter(|&b| w.narrowphase.body(b).shape.is_none()).collect();
        assert!(!bare.is_empty() && bare.iter().all(|&b| w.is_fixed(b)), "a fixed body without a shape");
        let mut gates = PoweredGates::default();
        gates.make_prop_joints(&mut w, &model, &args, &bodies, &mut NoListener).unwrap_or_else(|e| panic!("{e}"));
        assert!(!gates.joints().is_empty(), "the joints are made");
        assert!(gates.joints().iter().all(|j| bare.contains(&j.body_a)), "each joint's holder has no shape");
        gates.create_rows(&mut w, 1, true, &model, &bodies);
        let rest: Vec<[[f32; 4]; 3]> = bodies.iter().map(|b| w.motion(b.body).rotation).collect();
        gates.open(&mut w, 1);
        let mut events: Vec<GateEvent> = Vec::new();
        for _ in 0..120 {
            w.step(1.0 / 60.0, &mut NoListener, &mut |_, _, _| {});
            gates.update(&w, |_| true, &mut events);
        }
        let turned: Vec<bool> = bodies.iter().zip(&rest).map(|(b, r)| w.motion(b.body).rotation != *r).collect();
        let jointed: Vec<bool> = bodies.iter().map(|b| !bare.contains(&b.body)).collect();
        assert_eq!(turned, jointed, "the two leaves turn on their joints, the holder stays");
        assert_eq!(events.iter().filter(|e| e.kind == GateEventKind::Started).count(), gates.rows().len());
    }
}
