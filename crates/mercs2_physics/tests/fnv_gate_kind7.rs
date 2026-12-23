//! Lane gate_kind7: the slider gate (kind 7), the factory's data cache, the row counts and the `PhysicsActor` test.

use mercs2_formats::phy2_wrapper::{JointRecord, Node, Phy2Header, Phy2Records};
use mercs2_physics::hkp::body::{BuildArgs, EnableBits, InstanceBody, ModelPhysics, IDENTITY_MATRIX, OWNER_LAYER_RECORDS};
use mercs2_physics::hkp::broadphase::Broadphase;
use mercs2_physics::hkp::gate::{all_rows_done, builder, stuck_rows, GateEvent, GateRow, PoweredGates};
use mercs2_physics::hkp::input::{CollisionInput, QualityInputs};
use mercs2_physics::hkp::narrowphase::{GroupFilter, OPENING_LEVEL_LAYER_TABLE};
use mercs2_physics::hkp::shape::{BoxShape, Convex, RootShape};
use mercs2_physics::hkp::{Deactivator, HavokWorld, JointData, Material, Motion, NoListener, RigidBody, World, DO_NOT_ACTIVATE};

mod support {
    use mercs2_formats::fn_vectors::{End, Vectors};

    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(!v.cases.is_empty(), "no cases");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
        }
        v
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }
}

use support::{load, word};

/// Where the three rows of the capture's `RtPoweredGate` block lie in the mapped page `0x1FD3C000`.
const ROWS: [usize; 3] = [0x800, 0x830, 0x860];

/// The pool's rows as the port's, with the done and stuck bytes the case set: those a hash slot of the case's index
/// holds (slot 68 row 0, slot 11 row 1, slot 69 row 2 when the case puts it there).
fn pool_rows(page: &[u8], index: &[u8]) -> Vec<GateRow> {
    let third = word(index, 0x114) == 2;
    ROWS.iter()
        .take(if third { 3 } else { 2 })
        .map(|&at| {
            let mut row = GateRow::new(word(page, at), 7, 0, 1, (-7.0, 0.0));
            (row.done, row.stuck) = (page[at + 0x26] != 0, page[at + 0x27] != 0);
            row
        })
        .collect()
}

#[test]
fn fn_00410ab0_says_whether_all_rows_of_an_entity_are_done() {
    let v = load(include_str!("fn_vectors/00410ab0.vec"), "0x00410ab0");
    let mut answers = [0; 2];
    for c in &v.cases {
        let exe = c.output_u32(0) & 0xFF != 0;
        assert_eq!(all_rows_done(&pool_rows(&c.outputs[1], &c.outputs[2]), c.input_u32(0)), exe, "case {}", c.index);
        answers[usize::from(exe)] += 1;
    }
    assert!(answers.iter().all(|&n| n > 0), "both answers: {answers:?}");
}

#[test]
fn fn_00410c30_counts_the_stuck_rows_of_an_entity() {
    let v = load(include_str!("fn_vectors/00410c30.vec"), "0x00410c30");
    let mut counts = [0; 3];
    for c in &v.cases {
        let exe = c.output_u32(0);
        assert_eq!(stuck_rows(&pool_rows(&c.outputs[1], &c.outputs[2]), c.input_u32(0)) as u32, exe, "case {}", c.index);
        assert!(exe <= 2, "case {}: {exe} stuck rows", c.index);
        counts[exe as usize] += 1;
    }
    assert!(counts.iter().all(|&n| n > 0), "none, one and two stuck rows: {counts:?}");
}

/// A joint record of `kind` from node 0 to node 1, a hinge with limits or a slider of 7 m up.
fn record(kind: u32) -> JointRecord {
    JointRecord { other: Some(1), kind, pivot: [0.0, 1.0, 0.0], twist: [-10.0, 10.0], cone: [20.0, 20.0], plane: [-10.0, 10.0], twist_axis: [1.0, 0.0, 0.0], plane_axis: [0.0, 0.0, 1.0], friction: 0.0, limited: true, hinge: [0.0, 90.0], hinge_axis: [0.0, 1.0, 0.0], slider_limits: [0.0, 7.0], slider_axis: [0.0, 1.0, 0.0], slider_vectors: [[1.0, 0.0, 0.0]; 2], next: None }
}

/// A model of two nodes, the first holding one joint of `kind` to the second.
fn two_node_model(kind: u32) -> ModelPhysics {
    let node = Node { translation: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0], hash: 0, hier_index: 0, mass: None, shape: None, joint: None, parent: None, first_child: None, next_sibling: None };
    let header = Phy2Header { word00: 0, name_hash: 7, node_count: 2, mass_count: 0, shape_count: 0, joint_count: 1, words18: [0; 2], packfile_size: 0, words24: [0; 3] };
    let records = Phy2Records { header, nodes: vec![Node { joint: Some(0), ..node.clone() }, node], masses: Vec::new(), shapes: Vec::new(), joints: vec![record(kind)], records_start: 0, trailer_len: 0 };
    ModelPhysics { records, shapes: Vec::new() }
}

fn args() -> BuildArgs {
    BuildArgs { matrix: IDENTITY_MATRIX, layer_record: OWNER_LAYER_RECORDS[3], quality: 3, extra_shape: None, subsystem_bits: 0, owner_merges: false, enable: EnableBits { words: vec![u32::MAX; 32] }, quality_promotion: false, layer_global: 30, stabilized: false, two_pass: false }
}

fn world() -> HavokWorld {
    HavokWorld::new(World::default(), CollisionInput::opening_level(), QualityInputs::opening_level(), GroupFilter { layer_table: OPENING_LEVEL_LAYER_TABLE }, Broadphase::opening_level())
}

/// A fixed frame at `x` and a door `up` above it, added asleep: the two bodies of an instance of the model.
fn pair(w: &mut HavokWorld, x: f32, up: f32) -> Vec<InstanceBody> {
    [(0.0, true), (up, false)]
        .into_iter()
        .enumerate()
        .map(|(node, (y, fixed))| {
            let p = [x, y, 0.0, 0.0];
            let motion = if fixed { Motion::new_fixed(p, [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1) } else { Motion::new(p, [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2) };
            let mut body = RigidBody::new(motion, Material { response_type: 1, friction: 0.5, restitution: 0.0 }, u32::MAX, 0xFFFF);
            body.set_deactivator(Deactivator::Spatial, None);
            let e = w.create_entity(body, RootShape::Convex(Convex::Box(BoxShape::new([0.5, 0.5, 0.5, 0.0], 0.0))), 0, 3);
            w.add_entity(e, DO_NOT_ACTIVATE, &mut NoListener);
            InstanceBody { node, body: e }
        })
        .collect()
}

#[test]
fn fn_0041a1d0_builds_a_record_once_and_uses_it_for_every_instance() {
    let v = load(include_str!("fn_vectors/0041a1d0.vec"), "0x0041a1d0");
    let mut seen = [0; 2];
    for c in &v.cases {
        let rec = &c.inputs[7];
        let (kind, cached) = (word(rec, 8), word(rec, 0x110));
        if !matches!(kind, 4 | 5 | 7) {
            continue;
        }
        let model = two_node_model(kind);
        // What a build from the second instance's own bodies gives.
        let mut w = world();
        let mut alone = PoweredGates::default();
        let bodies = pair(&mut w, 20.0, 3.0);
        alone.make_prop_joints(&mut w, &model, &args(), &bodies, &mut NoListener).expect("the joint loop");
        let fresh = w.entities.joints[alone.joints()[0].joint].data;

        // The second instance, after another whose bodies stand otherwise when the record had its data built.
        let mut w = world();
        let mut gates = PoweredGates::default();
        let first = (cached != 0).then(|| {
            let bodies = pair(&mut w, 0.0, 1.0);
            gates.make_prop_joints(&mut w, &model, &args(), &bodies, &mut NoListener).expect("the joint loop");
            w.entities.joints[gates.joints()[0].joint].data
        });
        let bodies = pair(&mut w, 20.0, 3.0);
        gates.make_prop_joints(&mut w, &model, &args(), &bodies, &mut NoListener).expect("the joint loop");
        let made = gates.joints().last().expect("a joint");
        let joint = &w.entities.joints[made.joint];
        let port: Vec<u32> = match first {
            Some(data) => {
                assert_ne!(data, fresh, "the two instances stand so that their builds differ");
                assert_eq!(joint.data, data, "case {}: the record's data", c.index);
                Vec::new()
            }
            None => {
                assert_eq!(joint.data, fresh, "case {}: built from these bodies", c.index);
                builder(kind).into_iter().collect()
            }
        };
        let calls = v.calls(c.index as usize, 0).expect("the calls decode");
        let exe: Vec<u32> = calls.iter().filter(|k| k.stub != "instance").map(|k| u32::from_str_radix(&k.stub[1..], 16).expect("a builder stub is named for its address")).collect();
        assert_eq!(port, exe, "case {}: kind {kind}, cached {cached}", c.index);
        let instance = calls.iter().find(|k| k.stub == "instance").expect("an instance");
        assert_eq!(u32::from(joint.priority), instance.args[4].word, "case {}: priority", c.index);
        seen[usize::from(cached != 0)] += 1;
    }
    assert!(seen.iter().all(|&n| n > 0), "built and cached: {seen:?}");
}

/// Two instances of a slider gate with their rows.
fn two_sliders(has_actor: bool) -> (HavokWorld, PoweredGates, ModelPhysics, [Vec<InstanceBody>; 2]) {
    let model = two_node_model(7);
    let mut w = world();
    let mut gates = PoweredGates::default();
    let sets = [0.0, 20.0].map(|x| pair(&mut w, x, 1.0));
    for (entity, bodies) in sets.iter().enumerate() {
        gates.make_prop_joints(&mut w, &model, &args(), bodies, &mut NoListener).expect("the joint loop");
        gates.create_rows(&mut w, entity as u32 + 1, has_actor, &model, bodies);
    }
    (w, gates, model, sets)
}

fn slider(w: &HavokWorld, joint: usize) -> mercs2_physics::hkp::joint::Prismatic {
    match w.entities.joints[joint].data {
        JointData::Prismatic(p) => p,
        other => panic!("not a slider: {other:?}"),
    }
}

#[test]
fn a_slider_gate_has_a_motor_that_every_instance_follows_and_the_model_releases() {
    let (mut w, mut gates, model, sets) = two_sliders(true);
    assert_eq!((gates.joints().len(), gates.rows().len()), (2, 2));
    let motor = gates.rows()[1].motor.expect("a motor");
    for p in gates.joints() {
        let d = slider(&w, p.joint);
        assert_eq!((d.motor, d.motor_atom.enabled, d.friction.enabled, d.motor_atom.target), (Some(motor), true, false, 0.0), "the last row's motor in every instance");
    }
    gates.open(&mut w, 1);
    for p in gates.joints() {
        assert_eq!(slider(&w, p.joint).motor_atom.target, -7.0, "one command retargets both");
    }
    gates.close(&mut w, 2);
    for p in gates.joints() {
        assert_eq!(slider(&w, p.joint).motor_atom.target.to_bits(), 0.0f32.to_bits());
    }
    let handles: Vec<usize> = sets.iter().flatten().map(|b| b.body).collect();
    gates.remove_joints(&mut w, &handles, &mut NoListener);
    gates.release(&mut w, 1);
    gates.release(&mut w, 2);
    assert_eq!((w.entities.joints.iter().count(), w.entities.motors.iter().count()), (0, 1), "the record's data holds its motor");
    gates.forget_model(&mut w, model.records.header.name_hash);
    assert_eq!(w.entities.motors.iter().count(), 0);
}

#[test]
fn fn_004108e0_noactor_makes_no_motor() {
    let v = load(include_str!("fn_vectors/004108e0_noactor.vec"), "0x004108e0");
    for c in &v.cases {
        assert!(v.calls(c.index as usize, 1).expect("the calls decode").iter().all(|k| k.stub == "physics_row"), "case {}: the exe calls no setter", c.index);
        // In the port such an entity gets no row at all (`0x4101C0` returns first), so no motor either.
        let (w, gates, ..) = two_sliders(false);
        assert_eq!((gates.rows().len(), w.entities.motors.iter().count()), (0, 0), "case {}", c.index);
    }
}

#[test]
fn fn_00410870_noactor_wakes_no_body() {
    let v = load(include_str!("fn_vectors/00410870_noactor.vec"), "0x00410870");
    for c in &v.cases {
        assert!(v.calls(c.index as usize, 0).expect("the calls decode").iter().all(|k| k.stub == "physics_row"), "case {}: the exe calls nothing else", c.index);
        let (w, .., sets) = two_sliders(false);
        for body in sets.iter().flatten() {
            assert_ne!(w.entities.bodies[body.body].motion.deactivation_integrate_counter, 0xFF, "case {}", c.index);
        }
        // With an actor the same bodies are set never to sleep.
        let (w, .., sets) = two_sliders(true);
        for body in sets.iter().flatten() {
            assert_eq!(w.entities.bodies[body.body].motion.deactivation_integrate_counter, 0xFF, "case {}", c.index);
        }
    }
}

#[test]
fn fn_00410620_noactor_passes_the_row_over() {
    let v = load(include_str!("fn_vectors/00410620_noactor.vec"), "0x00410620");
    for c in &v.cases {
        assert_eq!(c.outputs[0], c.inputs[0], "case {}: the exe writes nothing", c.index);
        assert!(v.calls(c.index as usize, 1).expect("the calls decode").iter().all(|k| k.stub == "physics_row"), "case {}: and calls nothing else", c.index);

        // A door at rest told to open: with an actor the update marks it at rest, without one nothing is written.
        let (mut w, mut gates, ..) = two_sliders(true);
        gates.open(&mut w, 1);
        let before = gates.rows().to_vec();
        let mut events: Vec<GateEvent> = Vec::new();
        gates.update(&w, |_| false, &mut events);
        assert_eq!((gates.rows(), events.len()), (&before[..], 0), "case {}", c.index);
        gates.update(&w, |entity| entity == 1, &mut events);
        assert!(gates.rows()[0].at_rest && !gates.rows()[1].at_rest, "only the entity with an actor is updated");
    }
}

/// The shipped gate models in a world: what the parts do together, on the game's own records. Every body is added
/// asleep and left for ten seconds before it is told anything, so that a missing wake shows.
#[cfg(feature = "retail")]
mod retail {
    use std::path::Path;

    use mercs2_formats::ffcs::load_ffcs_archive;
    use mercs2_formats::ucfx::extract_chunk_body;
    use mercs2_physics::hkp::body::{create_physics, InstanceBody, ModelPhysics, SystemGroups, IDENTITY_MATRIX};
    use mercs2_physics::hkp::gate::{GateEvent, GateEventKind, GateRow, PoweredGates};
    use mercs2_physics::hkp::joint::{Prismatic, PrismaticRecord};
    use mercs2_physics::hkp::shape::{motion_transform, BoxShape, Convex, RootShape};
    use mercs2_physics::hkp::{HavokWorld, Material, Motion, NoListener, RigidBody, DO_NOT_ACTIVATE};

    use super::{args, slider, world};

    /// `ocoutpost_wallgate`: one kind-7 record, a door that travels 7 m.
    const SLIDER_GATE: u32 = 0x1F74_6ABF;
    /// `_global_gateentrance`: two kind-4 records, two leaves.
    const HINGE_GATE: u32 = 0xFA82_1B70;

    fn model(hash: u32) -> ModelPhysics {
        let wad = mercs2_formats::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"));
        let mut f = std::fs::File::open(&wad).unwrap_or_else(|e| panic!("open {}: {e}", wad.display()));
        let size = f.metadata().expect("stat vz.wad").len();
        let arch = load_ffcs_archive(&mut f, size).expect("read FFCS tables");
        let container = mercs2_formats::texture::extract_model(&mut f, &arch, hash).unwrap_or_else(|e| panic!("{e}"));
        let body = extract_chunk_body(&container, b"PHY2").unwrap_or_else(|| panic!("model 0x{hash:08X} carries no PHY2"));
        ModelPhysics::from_phy2(&body).unwrap_or_else(|e| panic!("model 0x{hash:08X}: {e}"))
    }

    struct Scene {
        world: HavokWorld,
        gates: PoweredGates,
        model: ModelPhysics,
        counter: u16,
        /// Every body with its shape, for the boxes around it.
        shapes: Vec<(usize, RootShape, u32)>,
        /// The steps of 1/60 s taken.
        steps: usize,
    }

    impl Scene {
        fn new(hash: u32) -> Scene {
            Scene { world: world(), gates: PoweredGates::default(), model: model(hash), counter: 0, shapes: Vec::new(), steps: 0 }
        }

        /// One instance at `x`: bodies built and added asleep, then the joint loop, then the rows of `entity`.
        fn instance(&mut self, entity: u32, x: f32) -> Vec<InstanceBody> {
            let mut args = args();
            let mut matrix = IDENTITY_MATRIX;
            matrix[12] = x;
            args.matrix = matrix;
            let (built, _) = create_physics(&self.model, &args, SystemGroups::Allocate { counter: &mut self.counter }, -1.0).unwrap_or_else(|e| panic!("{e}"));
            let mut bodies = Vec::new();
            for b in built {
                let node = b.node;
                let w = b.into_world_body().unwrap_or_else(|e| panic!("{e}"));
                let body = self.world.create_entity(w.body, w.shape.clone(), w.collision_filter_info, w.quality_type);
                self.world.add_entity(body, DO_NOT_ACTIVATE, &mut NoListener);
                if let Some(shape) = w.shape {
                    self.shapes.push((body, shape, w.collision_filter_info));
                }
                bodies.push(InstanceBody { node, body });
            }
            self.gates.make_prop_joints(&mut self.world, &self.model, &args, &bodies, &mut NoListener).unwrap_or_else(|e| panic!("{e}"));
            self.gates.create_rows(&mut self.world, entity, true, &self.model, &bodies);
            bodies
        }

        fn step(&mut self, events: &mut Vec<GateEvent>) {
            self.world.step(1.0 / 60.0, &mut NoListener, &mut |_, _, _| {});
            self.gates.update(&self.world, |_| true, events);
            self.steps += 1;
        }

        /// Steps until `entity` reports `until`, at most `steps`; what was reported on the way.
        fn run(&mut self, steps: usize, entity: u32, until: GateEventKind) -> Vec<GateEvent> {
            let mut events = Vec::new();
            for _ in 0..steps {
                self.step(&mut events);
                if events.contains(&GateEvent { entity, kind: until }) {
                    return events;
                }
            }
            panic!("entity {entity} did not report {until:?} in {steps} steps: {events:?}, rows {:?}", self.gates.rows());
        }

        /// Ten seconds in which nothing is told anything, and nothing is reported as arrived or stuck.
        fn idle(&mut self) {
            let mut events = Vec::new();
            for _ in 0..600 {
                self.step(&mut events);
            }
            assert!(events.iter().all(|e| matches!(e.kind, GateEventKind::Started | GateEventKind::Stopped)), "{events:?}");
        }

        fn rows_of(&self, entity: u32) -> Vec<GateRow> {
            self.gates.rows().iter().filter(|r| r.entity == entity).cloned().collect()
        }

        fn translation(&self, body: usize) -> [f32; 4] {
            self.world.motion(body).translation
        }

        /// A fixed box of half extent `half` at `at`, collided with as `body`'s own shape is.
        fn obstacle(&mut self, at: [f32; 4], half: f32, body: usize) -> usize {
            let filter = self.shapes.iter().find(|s| s.0 == body).expect("a body of the scene").2;
            let motion = Motion::new_fixed(at, [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1);
            let rigid = RigidBody::new(motion, Material { response_type: 1, friction: 0.5, restitution: 0.0 }, u32::MAX, 0xFFFF);
            // The group bits (the upper word) are dropped, so that the box is no part of the gate's system.
            let e = self.world.create_entity(rigid, RootShape::Convex(Convex::Box(BoxShape::new([half, half, half, 0.0], 0.0))), filter & 0x1F, 0);
            self.world.add_entity(e, DO_NOT_ACTIVATE, &mut NoListener);
            e
        }
    }

    fn count(events: &[GateEvent], entity: u32, kind: GateEventKind) -> usize {
        events.iter().filter(|e| **e == GateEvent { entity, kind }).count()
    }

    #[test]
    fn a_slider_gate_opens_closes_and_reports_and_the_other_instance_stalls() {
        let mut s = Scene::new(SLIDER_GATE);
        let bodies = s.instance(1, 0.0);
        let other = s.instance(2, 40.0);
        assert_eq!((s.gates.joints().len(), s.gates.rows().len()), (2, 2), "one joint and one row a gate");
        let (door, frame) = (s.gates.rows()[0].body_b, s.gates.rows()[0].body_a);
        assert!(bodies.iter().any(|b| b.body == door) && bodies.iter().any(|b| b.body == frame));
        let other_door = s.gates.rows()[1].body_b;
        assert!(other.iter().any(|b| b.body == other_door));
        // The motor's maxForce is 50 times the door's mass: 1.646e6 on the live gate (motor `0x1CBEA1F0`).
        let motor = s.gates.rows()[1].motor.expect("a motor");
        let force = s.world.entities.motors[motor].max_force;
        assert_eq!(force.to_bits(), 0x49C8_EA02, "maxForce {force}");
        let m = s.world.entities.motors[motor];
        // `0x1CBEA1F0` +0x0C, +0x14..+0x20.
        assert_eq!([m.min_force, m.tau, m.damping, m.proportional_recovery_velocity, m.constant_recovery_velocity].map(f32::to_bits), [0xC974_2400, 0x3F80_0000, 0x3F80_0000, 0x3F80_0000, 0x3F80_0000]);
        // The live data `0x1CDCFB00`: the axes of both frames, pivot A, the atoms' axes and the limit's two words.
        let d = slider(&s.world, s.gates.joints()[0].joint);
        let axes = [[0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]];
        assert_eq!((d.frames.axes_a, d.frames.pivot_a, d.frames.axes_b), (axes, [0.0; 3], axes));
        // Pivot B is what the float round trip leaves, so it needs the live placement: the transform of the frame
        // body `0x1E427A00` (`+0xE0`), which the door's body had too when the data was built.
        let live = [0x3440_0000, 0, 0x3F7F_FFFE, 0, 0, 0x3F80_0000, 0, 0, 0xBF7F_FFFE, 0, 0x3440_0000, 0, 0x451E_B521, 0xC207_FFE3, 0x44BA_41E8, 0].map(f32::from_bits);
        let j = &s.model.records.joints[0];
        let record = PrismaticRecord { pivot: j.pivot, travel: j.slider_limits, axis: j.slider_axis, perpendicular_a: j.slider_vectors[0], perpendicular_b: j.slider_vectors[1] };
        // `0x1CDCFB90`.
        assert_eq!(Prismatic::from_record(&record, &live, &live).frames.pivot_b.map(f32::to_bits), [0x3807_75EC, 0, 0x38A9_9A3C]);
        assert_eq!((d.motor_atom.axis, d.friction.enabled, d.friction.axis, d.friction.max_force), (0, false, 0, 0.0));
        assert_eq!((d.first_angular_axis, d.num_angular_axes, d.locked_axes, d.limit.axis), (0, 3, [1, 2], 0));
        assert_eq!([d.limit.min.to_bits(), d.limit.max.to_bits()], [0xC0E0_0000, 0x8000_0000]);
        s.idle();
        let (rest, other_rest, frame_rest) = (s.translation(door), s.translation(other_door), s.translation(frame));

        s.gates.open(&mut s.world, 1);
        let start = s.steps;
        let events = s.run(1200, 1, GateEventKind::Open);
        // The motor's recovery (`0xA243E0`, both factors 1) asks for a speed of error + 1 m/s, so 7 m take about
        // ln 8 = 2.1 s. The window is that estimate's, not a measurement of the exe.
        let took = s.steps - start;
        assert!((100..=150).contains(&took), "opened in {took} steps");
        assert_eq!((count(&events, 1, GateEventKind::Open), count(&events, 1, GateEventKind::Stuck)), (1, 0));
        let row = &s.rows_of(1)[0];
        assert!(row.open && row.done && !row.stuck && row.at_rest, "{row:?}");
        let up = s.translation(door)[1] - rest[1];
        // Both live doors stand 7 m up (row `0x000F9A63` stuck at -6.99999).
        assert!((up - 7.0).abs() < 1.0e-3, "the door rose {up}");
        assert_eq!(s.translation(frame), frame_rest);
        for p in s.gates.joints() {
            assert_eq!(slider(&s.world, p.joint).motor_atom.target, -7.0);
        }
        // The other instance, told nothing, follows the shared target and is reported stuck short of "closed".
        let mut events = events;
        for _ in 0..600 {
            s.step(&mut events);
        }
        let row = &s.rows_of(2)[0];
        assert!(!row.open && !row.done && row.stuck && row.at_rest, "{row:?}");
        assert!((row.stuck_position + 7.0).abs() < 0.1, "stuck at {}", row.stuck_position);
        assert_eq!(count(&events, 2, GateEventKind::Stuck), 1);
        assert!((s.translation(other_door)[1] - other_rest[1] - 7.0).abs() < 0.7);

        s.gates.close(&mut s.world, 1);
        let events = s.run(1200, 1, GateEventKind::Closed);
        assert_eq!((count(&events, 1, GateEventKind::Closed), count(&events, 1, GateEventKind::Stuck)), (1, 0));
        assert!((s.translation(door)[1] - rest[1]).abs() < 0.7);
    }

    /// A box above the door, met after 3 of the 7 m.
    #[test]
    fn a_slider_gate_stopped_by_an_obstacle_reports_stuck_then_unstuck_and_opens() {
        let mut s = Scene::new(SLIDER_GATE);
        s.instance(1, 0.0);
        let door = s.gates.rows()[0].body_b;
        s.idle();
        let rest = s.translation(door);
        let shape = s.shapes.iter().find(|x| x.0 == door).expect("the door's shape").1.clone();
        let box_of_door = shape.get_aabb(&motion_transform(s.world.motion(door)), 0.0);
        let (min, max) = (box_of_door.min, box_of_door.max);
        let half = 0.25;
        let at = [(min[0] + max[0]) * 0.5, max[1] + 3.0 + half, (min[2] + max[2]) * 0.5, 0.0];
        let obstacle = s.obstacle(at, half, door);

        s.gates.open(&mut s.world, 1);
        let events = s.run(1200, 1, GateEventKind::Stuck);
        assert_eq!(count(&events, 1, GateEventKind::Open), 0);
        let row = &s.rows_of(1)[0];
        assert!(row.open && row.stuck && !row.done, "{row:?}");
        let up = s.translation(door)[1] - rest[1];
        assert!(up > 1.5 && up < 5.0, "the door stopped after {up} m");

        s.world.remove_entity(obstacle, &mut NoListener);
        let events = s.run(1200, 1, GateEventKind::Open);
        assert_eq!((count(&events, 1, GateEventKind::Unstuck), count(&events, 1, GateEventKind::Open), count(&events, 1, GateEventKind::Stuck)), (1, 1, 0), "{events:?}");
        assert!(s.rows_of(1)[0].done && !s.rows_of(1)[0].stuck);
    }

    #[test]
    fn a_hinge_gate_opens_and_closes_from_sleep() {
        let mut s = Scene::new(HINGE_GATE);
        s.instance(1, 0.0);
        assert_eq!((s.gates.joints().len(), s.gates.rows().len()), (2, 2), "one joint and one row a leaf");
        s.idle();
        s.gates.open(&mut s.world, 1);
        let start = s.steps;
        let events = s.run(1800, 1, GateEventKind::Open);
        // The recovery asks for the error in rad plus 0.1 rad/s, so a quarter turn takes about ln 16.7 = 2.8 s at
        // the least (`tau` 0.6 slows it). The window is that estimate's, not a measurement of the exe.
        let took = s.steps - start;
        assert!((150..=220).contains(&took), "opened in {took} steps");
        assert_eq!((count(&events, 1, GateEventKind::Open), count(&events, 1, GateEventKind::Stuck)), (1, 0), "{events:?}");
        assert!(s.rows_of(1).iter().all(|r| r.done && r.open), "both leaves arrived");
        s.gates.close(&mut s.world, 1);
        let events = s.run(1800, 1, GateEventKind::Closed);
        assert_eq!((count(&events, 1, GateEventKind::Closed), count(&events, 1, GateEventKind::Stuck)), (1, 0), "{events:?}");
    }

    /// A box where one leaf's centre of mass passes half way through its swing.
    #[test]
    fn a_hinge_gate_stopped_by_an_obstacle_reports_stuck_then_unstuck_and_opens() {
        // The path of the first leaf's centre of mass, from a run with nothing in the way.
        let mut probe = Scene::new(HINGE_GATE);
        probe.instance(1, 0.0);
        let leaf = probe.gates.rows()[0].body_b;
        probe.idle();
        let mut path = vec![probe.world.motion(leaf).com1];
        probe.gates.open(&mut probe.world, 1);
        let mut events = Vec::new();
        for _ in 0..1800 {
            probe.step(&mut events);
            path.push(probe.world.motion(leaf).com1);
            if probe.rows_of(1)[0].done {
                break;
            }
        }
        assert!(probe.rows_of(1)[0].done, "{events:?}");
        let along = |a: &[f32; 4], b: &[f32; 4]| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
        let total = along(&path[0], path.last().expect("a path"));
        let middle = *path.iter().find(|p| along(&path[0], p) > total * 0.5).expect("half way");

        let mut s = Scene::new(HINGE_GATE);
        s.instance(1, 0.0);
        let leaf = s.gates.rows()[0].body_b;
        s.idle();
        let obstacle = s.obstacle(middle, 0.1, leaf);
        s.gates.open(&mut s.world, 1);
        let events = s.run(1800, 1, GateEventKind::Stuck);
        assert_eq!(count(&events, 1, GateEventKind::Open), 0);
        assert!(s.rows_of(1)[0].stuck && !s.rows_of(1)[0].done, "{:?}", s.rows_of(1));

        s.world.remove_entity(obstacle, &mut NoListener);
        let events = s.run(1800, 1, GateEventKind::Open);
        assert_eq!((count(&events, 1, GateEventKind::Unstuck), count(&events, 1, GateEventKind::Open), count(&events, 1, GateEventKind::Stuck)), (1, 1, 0), "{events:?}");
        assert!(s.rows_of(1).iter().all(|r| r.done && !r.stuck));
    }
}
