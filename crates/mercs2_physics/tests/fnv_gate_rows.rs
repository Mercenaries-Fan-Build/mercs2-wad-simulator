//! Lane gate_rows: the prop joint loop and the powered gates (`hkp::gate`).

use mercs2_formats::phy2_wrapper::{JointRecord, Node};
use mercs2_physics::hkp::body::{instance_body, node_world_matrix, InstanceBody, Matrix};
use mercs2_physics::hkp::broadphase::Broadphase;
use mercs2_physics::hkp::gate::{arrived_event, body_matrix, builder, carried_by_b, command_row, gate_motor, hinge_position, joint_sites, reader_of, release_row, row_targets, slider_position, step_row, stuck_event, travel_fraction, unstuck_event, wake_gate, GateRow, JOINT_PRIORITY};
use mercs2_physics::hkp::input::{CollisionInput, QualityInputs};
use mercs2_physics::hkp::narrowphase::{GroupFilter, OPENING_LEVEL_LAYER_TABLE};
use mercs2_physics::hkp::shape::{BoxShape, Convex, RootShape};
use mercs2_physics::hkp::{Deactivator, HavokWorld, JointData, LimitedHinge, Material, Motion, NoListener, PositionMotor, RigidBody, World, DO_NOT_ACTIVATE};

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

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

    pub fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    pub fn floats<const N: usize>(b: &[u8], off: usize) -> [f32; N] {
        std::array::from_fn(|i| float(b, off + 4 * i))
    }

    pub fn inputs(c: &Case, i: usize) -> &[u8] {
        &c.inputs[i]
    }

    fn signalling(x: f32) -> bool {
        x.is_nan() && x.to_bits() & 0x0040_0000 == 0
    }

    /// Equal bit for bit, but for two differences that are the machine's, not the port's: an invalid operation
    /// gives 0xFFC00000 on x86 and 0x7FC00000 on arm64; and the emulator keeps a signalling NaN through an x87
    /// load where a processor quiets it, so on a case with a signalling input both sides are quieted.
    pub fn same(case: u32, what: &str, exe: u32, port: u32, signalling_inputs: &[f32]) {
        let (mut exe, mut port) = (exe, port);
        if signalling_inputs.iter().any(|&x| signalling(x)) {
            for w in [&mut exe, &mut port] {
                if f32::from_bits(*w).is_nan() {
                    *w |= 0x0040_0000;
                }
            }
        }
        assert!(exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000), "case {case}: {what}: exe {exe:08X} port {port:08X}");
    }
}

use support::{float, floats, inputs, load, same, word};

#[test]
fn fn_00409de0_finds_the_link_of_a_node() {
    let v = load(include_str!("fn_vectors/00409de0.vec"), "0x00409de0");
    for c in &v.cases {
        let count = word(inputs(c, 0), 0x50) as usize;
        assert!(count <= 3, "case {}: {count} links", c.index);
        let links: Vec<InstanceBody> = (0..count).map(|k| InstanceBody { node: word(inputs(c, 3 + k), 0x4C) as usize, body: k }).collect();
        let exe = c.output_u32(0);
        let got = instance_body(&links, c.input_u32(1) as usize).map_or(0, |k| word(inputs(c, 2), 4 * k));
        assert_eq!(got, exe, "case {}", c.index);
    }
}

#[test]
fn fn_00410490_gives_the_share_of_the_travel() {
    let v = load(include_str!("fn_vectors/00410490.vec"), "0x00410490");
    for c in &v.cases {
        let [p, r, o, s] = std::array::from_fn(|i| c.input_f32(i));
        let got = travel_fraction(p, r, o, s, c.input_u32(4) & 0xFF != 0);
        let (mut exe, mut got) = (c.output_f64_st0(), got);
        // The signalling-NaN allowance of `same`, at double width.
        if [p, r, o, s].iter().any(|x| x.is_nan() && x.to_bits() & 0x0040_0000 == 0) {
            let quiet = |x: f64| if x.is_nan() { f64::from_bits(x.to_bits() | 0x0008_0000_0000_0000) } else { x };
            (exe, got) = (quiet(exe), quiet(got));
        }
        let nan_pair = exe.to_bits() == 0xFFF8_0000_0000_0000 && got.to_bits() == 0x7FF8_0000_0000_0000;
        assert!(exe.to_bits() == got.to_bits() || nan_pair,"case {}: ({p}, {r}, {o}, {s}) exe {exe} ({:016X}) port {got} ({:016X})", c.index, exe.to_bits(), got.to_bits());
    }
}

trait St0 {
    fn output_f64_st0(&self) -> f64;
}

impl St0 for mercs2_formats::fn_vectors::Case {
    /// The `st0` capture, the 80-bit register, as the double it holds under the 53-bit control word.
    fn output_f64_st0(&self) -> f64 {
        let b = &self.outputs[0];
        assert_eq!(b.len(), 10, "case {}: the st0 capture's width", self.index);
        let mantissa = u64::from_le_bytes(std::array::from_fn(|i| b[i]));
        let top = u16::from_le_bytes([b[8], b[9]]);
        let (sign, exponent) = (u64::from(top >> 15) << 63, i64::from(top & 0x7FFF));
        let fraction = (mantissa << 1) >> 12;
        assert_eq!(mantissa & 0x7FF, 0, "case {}: more than 53 bits", self.index);
        f64::from_bits(match exponent {
            0x7FFF => sign | 0x7FF0_0000_0000_0000 | fraction,
            0 if mantissa == 0 => sign,
            e => {
                let double = e - 16383 + 1023;
                assert!((1..0x7FF).contains(&double), "case {}: exponent outside a double", self.index);
                sign | (double as u64) << 52 | fraction
            }
        })
    }
}

/// A node record from its bytes.
fn node(b: &[u8], parent: Option<usize>) -> Node {
    Node { translation: floats(b, 4), rotation: floats(b, 0x10), hash: 0, hier_index: 0, mass: None, shape: None, joint: None, parent, first_child: None, next_sibling: None }
}

/// A body's motion with the hkTransform at `+0xE0` of its bytes.
fn motion(b: &[u8]) -> Motion {
    let mut m = Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 1);
    m.rotation = std::array::from_fn(|c| floats(b, 0xE0 + 0x10 * c));
    m.translation = floats(b, 0x110);
    m
}

/// The two rest and two world matrices of a case whose buffers from `first` are bodies A and B, nodes A and B and
/// their parent.
fn frames(c: &mercs2_formats::fn_vectors::Case, bodies: usize, nodes: usize) -> [Matrix; 4] {
    let tree = [node(inputs(c, nodes), Some(2)), node(inputs(c, nodes + 1), Some(2)), node(inputs(c, nodes + 2), None)];
    [node_world_matrix(&tree, Some(0)), node_world_matrix(&tree, Some(1)), body_matrix(&motion(inputs(c, bodies))), body_matrix(&motion(inputs(c, bodies + 1)))]
}

#[test]
fn fn_00401000_carries_a_frame_of_body_a_with_body_b() {
    let v = load(include_str!("fn_vectors/00401000.vec"), "0x00401000");
    for c in &v.cases {
        let [rest_a, rest_b, _, world_b] = frames(c, 5, 7);
        let got = carried_by_b(&rest_a, &rest_b, &world_b);
        for (i, g) in got.iter().enumerate() {
            same(c.index, &format!("element {i}"), word(&c.outputs[0], 4 * i), g.to_bits(), &[]);
        }
    }
}

#[test]
fn fn_00401080_reads_a_slider_of_kind_7() {
    let v = load(include_str!("fn_vectors/00401080.vec"), "0x00401080");
    let mut compared = 0;
    for c in &v.cases {
        let record = inputs(c, 4);
        if word(record, 8) != 7 {
            assert_eq!(c.output_u32(0), 0, "case {}: another kind reads 0", c.index);
            continue;
        }
        let [rest_a, rest_b, world_a, world_b] = frames(c, 5, 7);
        // The harness's `rcpps` of 1 is 1.
        let got = slider_position(floats(record, 0x0C), floats(record, 0xA0), [&rest_a, &rest_b, &world_a, &world_b], 1.0f32.to_bits());
        same(c.index, "position", c.output_u32(0), got.to_bits(), &[]);
        compared += 1;
    }
    assert_eq!(compared, v.cases.len() - 1, "one case is the other kind");
}

#[test]
fn fn_00401200_reads_a_hinge_of_kind_4() {
    let v = load(include_str!("fn_vectors/00401200.vec"), "0x00401200");
    let mut compared = 0;
    for c in &v.cases {
        let record = inputs(c, 4);
        if word(record, 8) != 4 {
            assert_eq!(c.output_u32(0), 0, "case {}: another kind reads 0", c.index);
            continue;
        }
        let [rest_a, rest_b, world_a, world_b] = frames(c, 5, 7);
        let got = hinge_position(floats(record, 0x68), &rest_a, &rest_b, &world_a, &world_b);
        same(c.index, "angle", c.output_u32(0), got.to_bits(), &[]);
        compared += 1;
    }
    assert_eq!(compared, v.cases.len() - 1, "one case is the other kind");
}

fn record(kind: u32, other: Option<usize>, next: Option<usize>) -> JointRecord {
    JointRecord { other, kind, pivot: [0.0; 3], twist: [0.0; 2], cone: [0.0; 2], plane: [0.0; 2], twist_axis: [0.0; 3], plane_axis: [0.0; 3], friction: 0.0, limited: true, hinge: [0.0; 2], hinge_axis: [0.0; 3], slider_limits: [0.0; 2], slider_axis: [0.0; 3], slider_vectors: [[0.0; 3]; 2], next }
}

#[test]
fn fn_004100f0_takes_the_row_targets_from_the_record() {
    let v = load(include_str!("fn_vectors/004100f0.vec"), "0x004100f0");
    let mut made = 0;
    for c in &v.cases {
        let (node_id, rec) = (c.input_u32(0) as usize, inputs(c, 4));
        let count = word(inputs(c, 5), 0x50) as usize;
        assert!(count <= 2, "case {}: {count} links", c.index);
        // Link A is the body of node 1 (id 100), link B of node 2 (id 101); only A's list holds the instance.
        let links: Vec<InstanceBody> = [InstanceBody { node: 1, body: 100 }, InstanceBody { node: 2, body: 101 }][..count].to_vec();
        let mut joint = record(word(rec, 8), Some(word(rec, 4) as usize), None);
        joint.hinge = [0.0, float(rec, 0x64)];
        joint.slider_limits = [float(rec, 0x98), float(rec, 0x9C)];
        let (a, b) = (instance_body(&links, node_id), instance_body(&links, word(rec, 4) as usize));
        let targets = row_targets(&joint);
        let al = c.output_u32(0) & 0xFF;
        assert_eq!(al != 0, a == Some(100) && b.is_some() && targets.is_some(), "case {}: made", c.index);
        let row = &c.outputs[1];
        if let (Some(a), Some(b), Some((open, closed))) = (a, b, targets) {
            assert_eq!((word(row, 0x0C) as usize, word(row, 0x10) as usize, word(row, 0x18)), (a, b, joint.kind), "case {}", c.index);
            let signalling = [float(rec, 0x64), float(rec, 0x98), float(rec, 0x9C)];
            same(c.index, "open", word(row, 0x1C), open.to_bits(), &signalling);
            same(c.index, "closed", word(row, 0x20), closed.to_bits(), &signalling);
            made += 1;
        }
    }
    assert!(made > 20, "{made} rows with targets");
}

/// A row of the vectors' row bytes.
fn row_of(b: &[u8]) -> GateRow {
    let mut r = GateRow::new(word(b, 0), word(b, 0x18), 0, word(b, 0x10) as usize, (float(b, 0x1C), float(b, 0x20)));
    (r.open, r.moving, r.done, r.stuck, r.at_rest) = (b[0x24] != 0, b[0x25] != 0, b[0x26] != 0, b[0x27] != 0, b[0x28] != 0);
    r.stuck_position = float(b, 0x2C);
    r
}

fn flags(r: &GateRow) -> [bool; 5] {
    [r.open, r.moving, r.done, r.stuck, r.at_rest]
}

fn row_flags(b: &[u8]) -> [bool; 5] {
    std::array::from_fn(|i| b[0x24 + i] != 0)
}

/// A command writes the flag bytes of the row and one word of the data: everything else is as it was.
fn untouched(case: u32, (row, row_after): (&[u8], &[u8]), (data, data_after): (&[u8], &[u8]), target_at: Option<usize>) {
    let written = |i: usize| matches!(i, 0x24 | 0x26 | 0x28);
    for i in 0..row.len() {
        assert!(written(i) || row[i] == row_after[i], "case {case}: row +{i:X} changed");
    }
    for i in 0..data.len() {
        assert!(target_at.is_some_and(|at| (at..at + 4).contains(&i)) || data[i] == data_after[i], "case {case}: data +{i:X} changed");
    }
}

#[test]
fn fn_004103e0_tells_a_row_to_open() {
    let v = load(include_str!("fn_vectors/004103e0.vec"), "0x004103e0");
    let mut kinds = [0; 2];
    for c in &v.cases {
        let before = inputs(c, 0);
        let mut row = row_of(before);
        let target = command_row(&mut row, true);
        let (after, data) = (&c.outputs[0], &c.outputs[1]);
        assert_eq!(flags(&row), row_flags(after), "case {}: flags", c.index);
        // Kind 4's data takes it at +0xAC, kind 7's at +0xA8, any other none.
        let signalling = [float(before, 0x1C)];
        let at = match row.kind {
            4 => Some(0xAC),
            7 => Some(0xA8),
            _ => None,
        };
        if let Some(off) = at {
            same(c.index, "target", word(data, off), target.to_bits(), &signalling);
        }
        untouched(c.index, (before, after), (inputs(c, 1), data), at);
        kinds[0] += usize::from(at == Some(0xAC));
        kinds[1] += usize::from(at == Some(0xA8));
    }
    assert!(kinds.iter().all(|&n| n > 0), "both kinds are reached: {kinds:?}");
}

#[test]
fn fn_004108e0_makes_the_row_motor() {
    let v = load(include_str!("fn_vectors/004108e0.vec"), "0x004108e0");
    let mut kinds = [0; 2];
    for c in &v.cases {
        let kind = word(inputs(c, 0), 0x18);
        let mut body = Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 1);
        body.inertia_and_mass_inv[3] = float(inputs(c, 5), 0x19C);
        let calls = v.calls(c.index as usize, 0).expect("the calls decode");
        let set = calls.iter().find(|k| k.stub.starts_with("set_motor"));
        match gate_motor(kind, body.mass()) {
            None => assert!(set.is_none(), "case {}: kind {kind} gets no motor", c.index),
            Some(m) => {
                let set = set.unwrap_or_else(|| panic!("case {}: no motor set", c.index));
                assert_eq!(set.stub, if kind == 4 { "set_motor_hinge" } else { "set_motor_slider" }, "case {}", c.index);
                let motor = &set.args[1].bytes;
                let port = [m.min_force, m.max_force, m.tau, m.damping, m.proportional_recovery_velocity, m.constant_recovery_velocity];
                for (i, p) in port.iter().enumerate() {
                    same(c.index, &format!("motor +{:X}", 0x0C + 4 * i), word(motor, 0x0C + 4 * i), p.to_bits(), &[float(inputs(c, 5), 0x19C)]);
                }
                assert_eq!(calls.last().map(|k| k.args[2].word != 0), Some(true), "case {}: enabled", c.index);
                kinds[usize::from(kind == 7)] += 1;
            }
        }
    }
    assert!(kinds.iter().all(|&n| n > 0), "both kinds are reached: {kinds:?}");
}

#[test]
fn fn_00410620_updates_one_row() {
    let v = load(include_str!("fn_vectors/00410620.vec"), "0x00410620");
    for c in &v.cases {
        let before = inputs(c, 0);
        let mut row = row_of(before);
        let body = inputs(c, 5);
        let position = float(inputs(c, 1), 4);
        let step = step_row(&mut row, floats(body, 0x1A0), floats(body, 0x1B0), || position);
        let after = &c.outputs[0];
        assert_eq!(flags(&row), row_flags(after), "case {}: flags of {step:?}", c.index);
        same(c.index, "stuck position", word(after, 0x2C), row.stuck_position.to_bits(), &[position]);
        let exe: Vec<String> = v.calls(c.index as usize, 1).expect("the calls decode").into_iter().map(|k| k.stub).filter(|s| s != "physics_row").collect();
        let mut port = Vec::new();
        let arrived = step.arrived.map(|open| if open { "opened" } else { "closed" });
        for (yes, name) in [(step.unstuck, "unstuck"), (step.started, "started"), (step.stopped, "stopped")] {
            if yes {
                port.push(name);
            }
        }
        port.extend(arrived);
        if step.stuck {
            port.push("stuck");
        }
        assert_eq!(exe, port, "case {}: calls", c.index);
    }
}

#[test]
fn fn_0068f940_walks_the_joint_records() {
    let v = load(include_str!("fn_vectors/0068f940.vec"), "0x0068f940");
    // Node 0 holds records 0 then 1, node 1 record 2; their other nodes are 1, 2 and 2.
    let joints = [record(4, Some(1), Some(1)), record(4, Some(2), None), record(4, Some(2), None)];
    let empty = Node { translation: [0.0; 3], rotation: [0.0; 4], hash: 0, hier_index: 0, mass: None, shape: None, joint: None, parent: None, first_child: None, next_sibling: None };
    let nodes = [Node { joint: Some(0), ..empty.clone() }, Node { joint: Some(2), ..empty.clone() }, empty];
    let mut seen = 0;
    for c in &v.cases {
        let listed = word(inputs(c, 5), 0x38) as usize;
        let count = word(inputs(c, 13), 0x50) as usize;
        assert!(listed <= 3 && count <= 3, "case {}: {listed} nodes, {count} links", c.index);
        let links: Vec<InstanceBody> = (0..count).map(|k| InstanceBody { node: k, body: k }).collect();
        // Body 0 has a constraint from record 1 already.
        let port: Vec<[u32; 3]> = joint_sites(&nodes[..listed], &joints, &links, |a, r| a == 0 && r == 1).iter().map(|s| [s.record as u32, s.body_a as u32, s.body_b as u32]).collect();
        let exe: Vec<[u32; 3]> = v
            .calls(c.index as usize, 0)
            .expect("the calls decode")
            .iter()
            .map(|k| {
                assert!(k.args[3..].iter().all(|a| a.word == 0), "case {}: the static path's arguments are 0", c.index);
                std::array::from_fn(|i| word(&k.args[i].bytes, 0))
            })
            .collect();
        assert_eq!(exe, port, "case {}", c.index);
        seen += exe.len();
    }
    // Two with every link and node, one with links 0 and 1, one with node 0 listed alone, two with nodes 0 and 1.
    assert_eq!(seen, 6, "factory calls");
}

#[test]
fn fn_0041a1d0_picks_the_builder_of_a_kind() {
    let v = load(include_str!("fn_vectors/0041a1d0.vec"), "0x0041a1d0");
    for c in &v.cases {
        let rec = inputs(c, 7);
        let (kind, cached) = (word(rec, 8), word(rec, 0x110));
        let calls = v.calls(c.index as usize, 0).expect("the calls decode");
        let exe: Vec<u32> = calls
            .iter()
            .filter(|k| k.stub != "instance")
            .map(|k| u32::from_str_radix(&k.stub[1..], 16).expect("a builder stub is named for its address"))
            .collect();
        let port: Vec<u32> = if cached == 0 { builder(kind).into_iter().collect() } else { Vec::new() };
        assert_eq!(exe, port, "case {}: kind {kind}, cached {cached}", c.index);
        // The instance is made of the record's data (each builder stub answers its own address; a cached word is
        // used as it is) with the port's priority.
        let instance = calls.iter().find(|k| k.stub == "instance").unwrap_or_else(|| panic!("case {}: no instance", c.index));
        let data = if cached == 0 { builder(kind).unwrap_or(0) } else { cached };
        assert_eq!((instance.args[3].word, instance.args[4].word), (data, u32::from(JOINT_PRIORITY)), "case {}: data and priority", c.index);
    }
}

/// The event a stubbed helper run queued, as the port's type word.
fn queued(v: &mercs2_formats::fn_vectors::Vectors, index: u32, output: usize) -> Option<u32> {
    v.calls(index as usize, output).expect("the calls decode").iter().find(|k| k.stub == "queue").map(|k| {
        assert_eq!((word(&k.args[0].bytes, 0), word(&k.args[0].bytes, 8)), (1, 0), "case {index}: the record's entity and third word");
        word(&k.args[0].bytes, 4)
    })
}

#[test]
fn fn_00410bc0_reports_a_gate_open_when_all_rows_are_done() {
    let v = load(include_str!("fn_vectors/00410bc0.vec"), "0x00410bc0");
    for c in &v.cases {
        let done = c.input_u32(0) != 0;
        assert_eq!(queued(&v, c.index, 0), arrived_event(true, done).and_then(|k| k.queue_type()), "case {}", c.index);
    }
}

#[test]
fn fn_00410b80_reports_a_gate_closed_when_all_rows_are_done() {
    let v = load(include_str!("fn_vectors/00410b80.vec"), "0x00410b80");
    for c in &v.cases {
        let done = c.input_u32(0) != 0;
        assert_eq!(queued(&v, c.index, 0), arrived_event(false, done).and_then(|k| k.queue_type()), "case {}", c.index);
    }
}

#[test]
fn fn_00410cd0_reports_stuck_for_the_first_stuck_row() {
    let v = load(include_str!("fn_vectors/00410cd0.vec"), "0x00410cd0");
    for c in &v.cases {
        let count = c.input_u32(0) as usize;
        assert_eq!(queued(&v, c.index, 0), stuck_event(count).and_then(|k| k.queue_type()), "case {}", c.index);
    }
}

#[test]
fn fn_00410d10_reports_unstuck_when_no_row_is() {
    let v = load(include_str!("fn_vectors/00410d10.vec"), "0x00410d10");
    for c in &v.cases {
        let count = c.input_u32(0) as usize;
        assert_eq!(queued(&v, c.index, 0), unstuck_event(count).and_then(|k| k.queue_type()), "case {}", c.index);
    }
}

#[test]
fn fn_00410d50_picks_the_reader_of_the_row_kind() {
    let v = load(include_str!("fn_vectors/00410d50.vec"), "0x00410d50");
    for c in &v.cases {
        let kind = word(inputs(c, 0), 0x18);
        let exe: Vec<u32> = v.calls(c.index as usize, 0).expect("the calls decode").iter().filter_map(|k| u32::from_str_radix(k.stub.strip_prefix('r')?, 16).ok()).collect();
        assert_eq!(exe, reader_of(kind).into_iter().collect::<Vec<_>>(), "case {}: kind {kind}", c.index);
    }
}

#[test]
fn fn_005d1a83_closes_a_row() {
    let v = load(include_str!("fn_vectors/005d1a83.vec"), "0x005d1a83");
    for c in &v.cases {
        // Arguments: EBX, the row, its data.
        let before = inputs(c, 1);
        let mut row = row_of(before);
        let (after, data) = (&c.outputs[0], &c.outputs[1]);
        let target = command_row(&mut row, false);
        assert_eq!(flags(&row), row_flags(after), "case {}: flags", c.index);
        let at = match row.kind {
            4 => Some(0xAC),
            7 => Some(0xA8),
            _ => None,
        };
        if let Some(off) = at {
            same(c.index, "target", word(data, off), target.to_bits(), &[float(before, 0x20)]);
        }
        untouched(c.index, (before, after), (inputs(c, 2), data), at);
    }
}

/// Two free boxes in a world, added asleep, each with spatial deactivation as a built body has (`body.rs`), so
/// that waking and setting a deactivator both show.
fn two_bodies() -> (HavokWorld, [usize; 2]) {
    let mut w = HavokWorld::new(World::default(), CollisionInput::opening_level(), QualityInputs::opening_level(), GroupFilter { layer_table: OPENING_LEVEL_LAYER_TABLE }, Broadphase::opening_level());
    let bodies = [0.0, 10.0].map(|x| {
        let motion = Motion::new([x, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
        let mut body = RigidBody::new(motion, Material { response_type: 1, friction: 0.5, restitution: 0.0 }, u32::MAX, 0xFFFF);
        body.set_deactivator(Deactivator::Spatial, None);
        let e = w.create_entity(body, RootShape::Convex(Convex::Box(BoxShape::new([0.5, 0.5, 0.5, 0.0], 0.0))), 0, 3);
        w.add_entity(e, DO_NOT_ACTIVATE, &mut NoListener);
        e
    });
    (w, bodies)
}

/// Whether the body's island is marked active (`activate` `0x8DDA50`, island `+0x26` bits 2-3).
fn marked(w: &HavokWorld, e: usize) -> bool {
    let island = w.entities.bodies[e].island().expect("a body in the world has an island");
    (w.island(island).flags26 >> 2) & 3 != 0
}

#[test]
fn fn_00410870_wakes_both_bodies_and_never_lets_body_b_sleep() {
    let v = load(include_str!("fn_vectors/00410870.vec"), "0x00410870");
    for c in &v.cases {
        // The exe's calls on the bodies, in order: (stub, body's tag, argument). Body A's tag is 10, B's 11; 7 is the
        // stub's answer in place of the protected argument of body A.
        let exe: Vec<(String, u32, u32)> = v
            .calls(c.index as usize, 0)
            .expect("the calls decode")
            .into_iter()
            .filter(|k| k.stub == "activate" || k.stub == "deactivator")
            .map(|k| {
                let value = if k.stub == "deactivator" { k.args[1].word } else { 0 };
                (k.stub, word(&k.args[0].bytes, 0), value)
            })
            .collect();
        let want = [("activate", 10, 0), ("deactivator", 10, 7), ("activate", 11, 0), ("deactivator", 11, 1)];
        assert_eq!(exe, want.map(|(s, b, x)| (s.to_string(), b, x)), "case {}", c.index);

        let (mut w, [a, b]) = two_bodies();
        assert!(!marked(&w, a) && !marked(&w, b), "both start asleep");
        assert_ne!(w.entities.bodies[b].motion.deactivation_integrate_counter, 0xFF, "body B can sleep before");
        wake_gate(&mut w, a, b);
        assert!(marked(&w, a) && marked(&w, b), "case {}: both woken", c.index);
        assert_eq!(w.entities.bodies[b].motion.deactivation_integrate_counter, 0xFF, "case {}: body B's deactivator is Never (1)", c.index);
    }
}

// OPEN 0x00410870: body A's setDeactivator is missing from the port.
// The exe (`0x246F9B5`) calls `0x8D52D0` on body A too, between the two activations (the rows above). Its argument
// comes from a protected call and the harness cannot give it; the dump gives the effect: both live gates' frame bodies
// (`0x1E427A00`, `0x1D2AEA00`) hold `+0xD9` = 0xFF (Never), while the other fixed bodies beside them (`0x1DF9A600`,
// `0x1E607000`, `0x1E200400`) hold 0x0F, what spatial deactivation leaves. INFERRED from that: the argument is 1.
// `wake_gate` leaves body A's deactivator as it was. Body A is fixed in every shipped gate record read, and a fixed
// body is never put to sleep, so no play effect is known.

#[test]
fn fn_00410360_drops_the_row_references() {
    let v = load(include_str!("fn_vectors/00410360.vec"), "0x00410360");
    let mut freed = [0; 2];
    for c in &v.cases {
        let before = inputs(c, 0);
        assert_ne!(word(before, 4), 0, "every case has an instance");
        let refs = |i: usize| u16::from_le_bytes([inputs(c, i)[6], inputs(c, i)[7]]);
        let (instance_refs, motor_refs) = (refs(2), refs(4));
        assert!((1..=2).contains(&instance_refs) && (1..=3).contains(&motor_refs), "case {}: {instance_refs} {motor_refs}", c.index);

        let (mut w, [a, b]) = two_bodies();
        let motor = w.entities.create_motor(PositionMotor::new(-1.0, 1.0, 0.6, 1.0, 1.0, 0.1));
        w.entities.motors[motor].references = motor_refs;
        let joint = w.entities.create_joint(a, b, JointData::LimitedHinge(LimitedHinge::new()), JOINT_PRIORITY);
        if instance_refs == 2 {
            // The world's reference is the second one.
            w.add_joint(joint, &mut NoListener);
        }
        let mut row = GateRow::new(1, 4, a, b, (1.0, 0.0));
        (row.joint, row.motor) = (Some(joint), Some(motor));
        release_row(&mut w, &mut row);

        // The exe zeroes the three words and leaves the rest of the row.
        let after = &c.outputs[0];
        assert_eq!([word(after, 4), word(after, 8), word(after, 0x14)], [0; 3], "case {}", c.index);
        assert_eq!(row, GateRow::new(1, 4, a, b, (1.0, 0.0)), "case {}", c.index);
        // Its destructors, told apart by the object's size word: 0x24 the motor, 0x2C the instance (0xE0 is the data,
        // which in the port is the record cache's and no row's).
        let destroyed: Vec<u16> = v.calls(c.index as usize, 1).expect("the calls decode").iter().map(|k| u16::from_le_bytes([k.args[0].bytes[4], k.args[0].bytes[5]])).collect();
        let motor_left = w.entities.motors.iter().count();
        assert_eq!(motor_left == 0, destroyed.contains(&0x24), "case {}: motor freed", c.index);
        if motor_left != 0 {
            assert_eq!(w.entities.motors[motor].references, motor_refs - 1, "case {}: one reference off the motor", c.index);
        }
        let joint_left = w.entities.joints.iter().count();
        assert_eq!(joint_left == 0, destroyed.contains(&0x2C), "case {}: instance freed", c.index);
        freed[0] += usize::from(motor_left == 0);
        freed[1] += usize::from(joint_left == 0);
    }
    assert!(freed.iter().all(|&n| n > 0 && n < v.cases.len()), "both arms of both are reached: {freed:?}");
}

/// The shipped gate models in a world: what the parts do together, on the game's own records.
#[cfg(feature = "retail")]
mod retail {
    use std::path::Path;

    use mercs2_formats::ffcs::load_ffcs_archive;
    use mercs2_formats::ucfx::extract_chunk_body;
    use mercs2_physics::hkp::body::{create_physics, BuildArgs, EnableBits, InstanceBody, ModelPhysics, SystemGroups, IDENTITY_MATRIX, OWNER_LAYER_RECORDS};
    use mercs2_physics::hkp::broadphase::Broadphase;
    use mercs2_physics::hkp::gate::{GateEvent, GateEventKind, PoweredGates};
    use mercs2_physics::hkp::input::{CollisionInput, QualityInputs};
    use mercs2_physics::hkp::narrowphase::{GroupFilter, OPENING_LEVEL_LAYER_TABLE};
    use mercs2_physics::hkp::{HavokWorld, JointData, NoListener, World, ACTIVATE};

    /// `_global_gateentrance`: two kind-4 records on a frame body that has a shape. `_pmcoutpost_gate`
    /// (`0x6307D65B`) and the PMC HQ doors (`0xFA91F7B7`, `0x7A4CEDB3`) hold their joints on a fixed body with no
    /// shape, which the port's world cannot hold, so they get no joint here. `0x4594D8DA` holds its joints on a
    /// shaped body and gets both here; its first link has no shape, which the engine refuses the whole unit for.
    const GATE: u32 = 0xFA82_1B70;

    fn model(hash: u32) -> ModelPhysics {
        let wad = mercs2_formats::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"));
        let mut f = std::fs::File::open(&wad).unwrap_or_else(|e| panic!("open {}: {e}", wad.display()));
        let size = f.metadata().expect("stat vz.wad").len();
        let arch = load_ffcs_archive(&mut f, size).expect("read FFCS tables");
        let container = mercs2_formats::texture::extract_model(&mut f, &arch, hash).unwrap_or_else(|e| panic!("{e}"));
        let body = extract_chunk_body(&container, b"PHY2").unwrap_or_else(|| panic!("model 0x{hash:08X} carries no PHY2"));
        ModelPhysics::from_phy2(&body).unwrap_or_else(|e| panic!("model 0x{hash:08X}: {e}"))
    }

    fn args(x: f32) -> BuildArgs {
        let mut matrix = IDENTITY_MATRIX;
        matrix[12] = x;
        BuildArgs { matrix, layer_record: OWNER_LAYER_RECORDS[3], quality: 3, extra_shape: None, subsystem_bits: 0, owner_merges: false, enable: EnableBits { words: vec![u32::MAX; 32] }, quality_promotion: false, layer_global: 30, stabilized: false, two_pass: false }
    }

    struct Scene {
        world: HavokWorld,
        gates: PoweredGates,
        model: ModelPhysics,
        counter: u16,
    }

    impl Scene {
        fn new(hash: u32) -> Scene {
            let world = HavokWorld::new(World::default(), CollisionInput::opening_level(), QualityInputs::opening_level(), GroupFilter { layer_table: OPENING_LEVEL_LAYER_TABLE }, Broadphase::opening_level());
            Scene { world, gates: PoweredGates::default(), model: model(hash), counter: 0 }
        }

        /// One instance at `x`: bodies built and added, then the joint loop, then the rows of `entity`.
        fn instance(&mut self, entity: u32, x: f32) -> Vec<InstanceBody> {
            let args = args(x);
            let (built, _) = create_physics(&self.model, &args, SystemGroups::Allocate { counter: &mut self.counter }, -1.0).unwrap_or_else(|e| panic!("{e}"));
            let mut bodies = Vec::new();
            for b in built {
                let node = b.node;
                if let Some(w) = b.into_world_body().unwrap_or_else(|e| panic!("{e}")) {
                    let body = self.world.create_entity(w.body, w.shape, w.collision_filter_info, w.quality_type);
                    self.world.add_entity(body, ACTIVATE, &mut NoListener);
                    bodies.push(InstanceBody { node, body });
                }
            }
            self.gates.make_prop_joints(&mut self.world, &self.model, &args, &bodies, &mut NoListener).unwrap_or_else(|e| panic!("{e}"));
            self.gates.create_rows(&mut self.world, entity, &self.model, &bodies);
            bodies
        }

        /// Steps at 60 Hz with the gate update after each step, until an event of `until` for `entity` or `steps`.
        fn run(&mut self, steps: usize, entity: u32, until: GateEventKind) -> Vec<GateEvent> {
            let mut events = Vec::new();
            for _ in 0..steps {
                self.world.step(1.0 / 60.0, &mut NoListener, &mut |_, _, _| {});
                self.gates.update(&self.world, &mut events);
                if events.contains(&GateEvent { entity, kind: until }) {
                    break;
                }
            }
            events
        }

        fn targets(&self) -> Vec<u32> {
            self.gates
                .joints()
                .iter()
                .map(|p| match &self.world.entities.joints[p.joint].data {
                    JointData::LimitedHinge(h) => h.target_angle.to_bits(),
                    other => panic!("a gate joint of another kind: {other:?}"),
                })
                .collect()
        }
    }

    fn count(events: &[GateEvent], kind: GateEventKind) -> usize {
        events.iter().filter(|e| e.kind == kind).count()
    }

    #[test]
    fn a_two_leaf_gate_opens_and_closes_and_reports_once() {
        let mut s = Scene::new(GATE);
        let bodies = s.instance(1, 0.0);
        assert_eq!((s.gates.joints().len(), s.gates.rows().len()), (2, 2), "one joint and one row a leaf");
        for row in s.gates.rows() {
            assert_eq!(s.world.entities.bodies[row.body_b].motion.deactivation_integrate_counter, 0xFF, "body B never sleeps");
        }
        let rest: Vec<[f32; 4]> = bodies.iter().map(|b| s.world.motion(b.body).translation).collect();
        s.gates.open(&mut s.world, 1);
        let events = s.run(1200, 1, GateEventKind::Open);
        let moved: Vec<f32> = bodies.iter().zip(&rest).map(|(b, r)| {
            let t = s.world.motion(b.body).translation;
            ((t[0] - r[0]).powi(2) + (t[1] - r[1]).powi(2) + (t[2] - r[2]).powi(2)).sqrt()
        }).collect();
        println!("events {events:?}\nrows {:?}\nmoved {moved:?}", s.gates.rows());
        assert_eq!((count(&events, GateEventKind::Open), count(&events, GateEventKind::Stuck)), (1, 0));
        assert!(s.gates.rows().iter().all(|r| r.done && r.open), "both leaves arrived");
        s.gates.close(&mut s.world, 1);
        let events = s.run(1200, 1, GateEventKind::Closed);
        println!("events {events:?}\nrows {:?}", s.gates.rows());
        assert_eq!((count(&events, GateEventKind::Closed), count(&events, GateEventKind::Stuck)), (1, 0));
    }

    #[test]
    fn the_data_is_the_records_so_one_command_retargets_every_instance() {
        let mut s = Scene::new(GATE);
        let first = s.instance(1, 0.0);
        let second = s.instance(2, 40.0);
        s.gates.open(&mut s.world, 1);
        let open: Vec<u32> = s.gates.rows().iter().filter(|r| r.entity == 1).map(|r| r.open_target.to_bits()).collect();
        assert_eq!(s.targets(), [open.clone(), open.clone()].concat(), "the second instance holds the first's target");
        assert!(s.gates.rows().iter().filter(|r| r.entity == 2).all(|r| !r.open), "and was told nothing");

        // Both instances gone: the record still holds the target and a motor for the next one.
        for set in [&first, &second] {
            let handles: Vec<usize> = set.iter().map(|b| b.body).collect();
            s.gates.remove_joints(&mut s.world, &handles, &mut NoListener);
        }
        s.gates.release(&mut s.world, 1);
        s.gates.release(&mut s.world, 2);
        assert_eq!(s.world.entities.joints.iter().count(), 0);
        assert_eq!(s.world.entities.motors.iter().count(), 2, "the two records' data hold their motors");
        s.instance(3, 80.0);
        assert_eq!(s.targets(), open);
        let third: Vec<usize> = s.gates.joints().iter().flat_map(|p| [p.body_a, p.body_b]).collect();
        s.gates.remove_joints(&mut s.world, &third, &mut NoListener);
        s.gates.release(&mut s.world, 3);
        s.gates.forget_model(&mut s.world, s.model.records.header.name_hash);
        assert_eq!(s.world.entities.motors.iter().count(), 0);
    }
}
