//! Table gates of the joints ([`super::joint`]) and of the solver's and the export's joint cases, against the exe's
//! own bytes.
//!
//! `gate_data/joints/` is written by `joints.py` (the project's `handoff/parity/ws-joints2/`), which runs the exe's
//! functions in the notes emulator on objects, bodies and runtimes of the captures: the 11 joints of the live ragdoll
//! template (`[0x01175070]`) in four captures, and the four limited hinges that were in a world when two of them were
//! taken. Every row ran twice, under two fills of the stack, the schema buffer and the unwritten input bytes, with
//! equal outputs. The bodies' poses and velocities are moved at random from the template's; the variants of a joint
//! (motors on, friction, strong motors, a slot without one, frames facing away, an angle turns away from its memory)
//! are the generator's, made of the template's bytes.

use super::joint::{build_joint, AngularFriction, AngularLimit, ConeLimit, Joint, JointBody, JointData, LimitedHinge, LocalFrames, PositionMotor, Ragdoll, RagdollLimits, Runtime, TwistLimit};
use super::integrate::{build_accumulator, integrate_from_solver, integrate_single_object};
use super::motion::{Motion, MOTION_STABILIZED_BOX_INERTIA};
use super::slab::Slab;
use super::solver::{export, solve, Accumulator, AccumulatorKind, ExportTargets, QueryIn, SchemaRecord};
use super::world::{Step, World};

const DATA: &str = include_str!("gate_data/joints/data.tsv");
const INFO: &str = include_str!("gate_data/joints/info.tsv");
const WORLD: &str = include_str!("gate_data/joints/world.tsv");
const ROWS: &str = include_str!("gate_data/joints/rows.tsv");
const STABILIZED: &str = include_str!("gate_data/joints/stabilized.tsv");
pub(super) const ISLAND: &str = include_str!("gate_data/joints/island.tsv");
const LIMITS: &str = include_str!("gate_data/chain/limits.tsv");

pub(super) fn words(s: &str) -> Vec<u32> {
    s.split(',').map(|w| u32::from_str_radix(w, 16).unwrap_or_else(|e| panic!("{w:?}: {e}"))).collect()
}

fn hexes(v: impl IntoIterator<Item = u32>) -> String {
    v.into_iter().map(|x| format!("{x:08X}")).collect::<Vec<_>>().join(",")
}

/// A table's rows, each its columns.
fn table(text: &str, rows: usize) -> Vec<Vec<&str>> {
    let t: Vec<Vec<&str>> = text.lines().skip(2).map(|l| l.split('\t').collect()).collect();
    assert_eq!(t.len(), rows);
    t
}

/// A data object's words from `+0x10`.
pub(super) struct Object(Vec<u32>);

impl Object {
    pub(super) fn new(words: Vec<u32>) -> Object {
        Object(words)
    }
    fn word(&self, at: usize) -> u32 {
        self.0[(at - 0x10) / 4]
    }
    fn f(&self, at: usize) -> f32 {
        f32::from_bits(self.word(at))
    }
    fn byte(&self, at: usize) -> u8 {
        self.word(at & !3).to_le_bytes()[at & 3]
    }
    fn v(&self, at: usize) -> [f32; 3] {
        [0, 4, 8].map(|o| self.f(at + o))
    }
    fn axes(&self, at: usize) -> [[f32; 3]; 3] {
        [0, 0x10, 0x20].map(|o| self.v(at + o))
    }
    fn set(&mut self, at: usize, w: u32) {
        self.0[(at - 0x10) / 4] = w;
    }
    fn set_f(&mut self, at: usize, x: f32) {
        self.set(at, x.to_bits());
    }
    fn set_axes(&mut self, at: usize, m: &[[f32; 3]; 3]) {
        for (i, c) in m.iter().enumerate() {
            for (k, &x) in c.iter().enumerate() {
                self.set_f(at + 0x10 * i + 4 * k, x);
            }
        }
    }
}

fn head(kind: u16, enabled: bool, byte3: u8) -> u32 {
    u32::from(kind) | u32::from(enabled) << 16 | u32::from(byte3) << 24
}

fn bytes(b: [u8; 4]) -> u32 {
    u32::from_le_bytes(b)
}

fn friction_of(o: &Object, at: usize) -> AngularFriction {
    AngularFriction { enabled: o.byte(at + 2) != 0, first_axis: o.byte(at + 3), num_axes: o.byte(at + 4), max_torque: o.f(at + 8) }
}

fn cone_of(o: &Object, at: usize) -> ConeLimit {
    ConeLimit { enabled: o.byte(at + 2) != 0, axis_a: o.byte(at + 3), axis_b: o.byte(at + 4), mode: o.byte(at + 5), offset_memory: o.byte(at + 6), min_angle: o.f(at + 8), max_angle: o.f(at + 0xC), tau: o.f(at + 0x10) }
}

/// The port's data of an object's bytes, `motors` its slots' handles.
pub(super) fn parse(class: &str, o: &Object, motors: &[Option<usize>]) -> JointData {
    let frames = LocalFrames { axes_a: o.axes(0x20), pivot_a: o.v(0x50), axes_b: o.axes(0x60), pivot_b: o.v(0x90) };
    match class {
        "H" => JointData::LimitedHinge(LimitedHinge {
            frames,
            motor_enabled: o.byte(0xA2) != 0,
            motor_axis: o.byte(0xA3),
            target_angle: o.f(0xAC),
            motor: motors[0],
            friction: friction_of(o, 0xB4),
            limit: AngularLimit { enabled: o.byte(0xC2) != 0, axis: o.byte(0xC3), min_angle: o.f(0xC4), max_angle: o.f(0xC8), tau: o.f(0xCC) },
            free_axis: o.byte(0xD2),
        }),
        "R" => JointData::Ragdoll(Ragdoll {
            frames,
            motors_enabled: o.byte(0xA2) != 0,
            target_axes: o.axes(0xB0),
            motors: [motors[0], motors[1], motors[2]],
            friction: friction_of(o, 0xF0),
            twist: TwistLimit { enabled: o.byte(0xFE) != 0, twist_axis: o.byte(0xFF), reference_axis: o.byte(0x100), min_angle: o.f(0x104), max_angle: o.f(0x108), tau: o.f(0x10C) },
            cone: cone_of(o, 0x110),
            plane: cone_of(o, 0x124),
        }),
        // `hkpRagdollLimitsData`: SET_LOCAL_ROTATIONS's axes at `+0x20` and `+0x50`, the limits at `+0x80`, `+0x94`,
        // `+0xA8`.
        "L" => JointData::RagdollLimits(RagdollLimits {
            frames: LocalFrames { axes_a: o.axes(0x20), pivot_a: [0.0; 3], axes_b: o.axes(0x50), pivot_b: [0.0; 3] },
            twist: TwistLimit { enabled: o.byte(0x82) != 0, twist_axis: o.byte(0x83), reference_axis: o.byte(0x84), min_angle: o.f(0x88), max_angle: o.f(0x8C), tau: o.f(0x90) },
            cone: cone_of(o, 0x94),
            plane: cone_of(o, 0xA8),
        }),
        c => panic!("class {c:?}"),
    }
}

/// The object the exe would hold for `data`: every atom's type, offsets and fields at their places, `slots` the motor
/// words, and zero where the exe's constructor writes nothing.
fn object_of(data: &JointData, slots: &[u32]) -> Object {
    let friction = |o: &mut Object, at: usize, f: &AngularFriction| {
        o.set(at, head(0x11, f.enabled, f.first_axis));
        o.set(at + 4, u32::from(f.num_axes));
        o.set_f(at + 8, f.max_torque);
    };
    let frames = |o: &mut Object, f: &LocalFrames| {
        o.set(0x10, 2);
        o.set_axes(0x20, &f.axes_a);
        o.set_axes(0x60, &f.axes_b);
        for k in 0..3 {
            o.set_f(0x50 + 4 * k, f.pivot_a[k]);
            o.set_f(0x90 + 4 * k, f.pivot_b[k]);
        }
    };
    match data {
        JointData::LimitedHinge(h) => {
            let mut o = Object(vec![0; (0xE0 - 0x10) / 4]);
            frames(&mut o, &h.frames);
            o.set(0xA0, head(0x12, h.motor_enabled, h.motor_axis));
            o.set(0xA4, 0x0044_0040);
            o.set(0xA8, 0x10);
            o.set_f(0xAC, h.target_angle);
            o.set(0xB0, slots[0]);
            friction(&mut o, 0xB4, &h.friction);
            o.set(0xC0, head(0x0E, h.limit.enabled, h.limit.axis));
            o.set_f(0xC4, h.limit.min_angle);
            o.set_f(0xC8, h.limit.max_angle);
            o.set_f(0xCC, h.limit.tau);
            o.set(0xD0, 0x0C | u32::from(h.free_axis) << 16);
            o.set(0xD4, 5);
            o
        }
        JointData::Ragdoll(r) => {
            let mut o = Object(vec![0; (0x140 - 0x10) / 4]);
            frames(&mut o, &r.frames);
            o.set(0xA0, head(0x13, r.motors_enabled, 0));
            o.set(0xA4, 0x0064_0060);
            o.set_axes(0xB0, &r.target_axes);
            for k in 0..3 {
                o.set(0xE0 + 4 * k, slots[k]);
            }
            friction(&mut o, 0xF0, &r.friction);
            let t = &r.twist;
            o.set(0xFC, head(0x0F, t.enabled, t.twist_axis));
            o.set(0x100, u32::from(t.reference_axis));
            for (k, x) in [t.min_angle, t.max_angle, t.tau].into_iter().enumerate() {
                o.set_f(0x104 + 4 * k, x);
            }
            for (at, c) in [(0x110, &r.cone), (0x124, &r.plane)] {
                o.set(at, head(0x10, c.enabled, c.axis_a));
                o.set(at + 4, bytes([c.axis_b, c.mode, c.offset_memory, 0]));
                for (k, x) in [c.min_angle, c.max_angle, c.tau].into_iter().enumerate() {
                    o.set_f(at + 8 + 4 * k, x);
                }
            }
            o.set(0x138, 5);
            o
        }
        JointData::RagdollLimits(_) | JointData::Prismatic(_) => unreachable!("the constructors' table holds hinges and ragdolls"),
    }
}

fn motor_slots(class: &str, o: &Object) -> Vec<u32> {
    match class {
        "H" => vec![o.word(0xB0)],
        _ => [0xE0, 0xE4, 0xE8].map(|a| o.word(a)).to_vec(),
    }
}

/// A position motor from its object's words (`+0x08` type 1).
pub(super) fn motor(w: &[u32]) -> PositionMotor {
    assert_eq!((w[0], w[2] & 0xFF), (0x00B5_9530, 1), "a position motor");
    let f = |k: usize| f32::from_bits(w[k]);
    PositionMotor::new(f(3), f(4), f(5), f(6), f(7), f(8))
}

/// Step 1's gate. The stream the port holds for a joint is the exe's byte for byte: for the 44 joints of the ragdoll
/// template in four captures and the four live hinges, the object written back from the parsed data equals the captured
/// one on every byte the exe's constructor writes (the rest is heap residue), its offsets and types included; and
/// [`LimitedHinge::new`] and [`Ragdoll::new`] are the constructors' objects. Every joint of the template is priority 1
/// and off; the two live hinges with a motor have it on and their friction off.
#[test]
fn the_atom_streams_are_the_exes() {
    let rows = table(DATA, 50);
    let mask = |class: &str| words(rows.iter().find(|r| r[0] == "ctor" && r[1] == class).expect("the constructor's row")[5]);
    let (mut motors_on, mut motor_words) = (0, 0);
    for r in &rows {
        let (name, class) = (r[0], r[1]);
        let o = Object(words(r[2]));
        let slots = motor_slots(class, &o);
        let handles: Vec<Option<usize>> = slots.iter().map(|&s| (s != 0).then_some(s as usize)).collect();
        let data = if name == "ctor" {
            if class == "H" { JointData::LimitedHinge(LimitedHinge::new()) } else { JointData::Ragdoll(Ragdoll::new()) }
        } else {
            parse(class, &o, &handles)
        };
        let m = mask(class);
        let held = |o: &Object| o.0.iter().zip(&m).map(|(w, m)| w & m).collect::<Vec<_>>();
        assert_eq!(hexes(held(&object_of(&data, &slots))), hexes(held(&o)), "{name}");
        if name == "ctor" {
            continue;
        }
        for w in r[4].split(';').filter(|w| *w != "-") {
            motor(&words(w));
            motor_words += 1;
        }
        let (on, friction) = match &data {
            JointData::LimitedHinge(h) => (h.motor_enabled, h.friction.enabled),
            JointData::Ragdoll(r) => (r.motors_enabled, r.friction.enabled),
            JointData::RagdollLimits(_) | JointData::Prismatic(_) => unreachable!("the constructors' table holds hinges and ragdolls"),
        };
        assert_ne!(on, friction, "{name}");
        motors_on += usize::from(on);
        let live = ["MM:1D3060F0", "MM:1DCA9B00", "FW:1CA830C0", "FW:1CC9E600"].contains(&name);
        assert!(live || (r[3] == "1" && !on), "{name}");
    }
    assert_eq!((motors_on, motor_words), (2, 4 * (7 * 3 + 4) + 2));
}

/// getConstraintInfo and getRuntimeInfo; the hinge's counts are also what the live records hold (`+0x14` 0x1A0,
/// `+0x16` 8, `+0x18` 11, `+0x20` 0x50).
#[test]
fn the_buffer_counts_are_the_exes() {
    for r in table(INFO, 2) {
        let data = if r[0] == "H" { JointData::LimitedHinge(LimitedHinge::new()) } else { JointData::Ragdoll(Ragdoll::new()) };
        let i = data.info();
        let stream = if r[0] == "H" { 0xC6 } else { 0x12A };
        assert_eq!([i.schema_bytes, i.solver_results, i.elem_temps, 0x10, stream, data.runtime_bytes(), i.solver_results].map(|x| x.to_string())[..], r[1..]);
    }
}

/// setInWorldSpace of both classes and the ragdoll's target orientation, on random bodies (an axis of length 0, axes
/// along the world's and one with equal components among them).
#[test]
fn the_frames_set_in_the_world_are_the_exes() {
    for (n, r) in table(WORLD, 48).into_iter().enumerate() {
        let (ta, tb, v) = (words(r[1]), words(r[2]), words(r[3]));
        let axes = |t: &[u32]| [0, 4, 8].map(|o| [0, 1, 2].map(|k| f32::from_bits(t[o + k])));
        let vec = |t: &[u32], o: usize| [0, 1, 2].map(|k| f32::from_bits(t[o + k]));
        let (a, b) = ((&axes(&ta), vec(&ta, 12)), (&axes(&tb), vec(&tb, 12)));
        let mut out = Object(Vec::new());
        let span = match r[0] {
            "H" => {
                let mut h = LimitedHinge::new();
                h.set_in_world_space(a, b, vec(&v, 0), vec(&v, 4));
                out = object_of(&JointData::LimitedHinge(h), &[0]);
                (0x20, 0xA0)
            }
            "R" => {
                let mut g = Ragdoll::new();
                g.set_in_world_space(a, b, vec(&v, 0), vec(&v, 4), vec(&v, 8));
                out = object_of(&JointData::Ragdoll(g), &[0; 3]);
                // The exe's setter stops at the target frame; the motor atom's head lies between the two.
                for w in 0xA0 / 4..0xB0 / 4 {
                    out.set(4 * w, 0);
                }
                (0x20, 0xE0)
            }
            _ => {
                let mut g = Ragdoll::new();
                g.frames.axes_a = *b.0;
                g.set_target_orientation(a.0);
                out.0 = object_of(&JointData::Ragdoll(g), &[0; 3]).0;
                (0xB0, 0xE0)
            }
        };
        assert_eq!(hexes((span.0..span.1).step_by(4).map(|at| out.word(at))), r[4], "row {n} ({})", r[0]);
    }
}

pub(super) fn accumulator(w: &[u32]) -> Accumulator {
    let f = |k: usize| [0, 1, 2, 3].map(|j| f32::from_bits(w[4 * k + j]));
    let kind = match w[0] & 0xFF {
        0 => AccumulatorKind::Dynamic { deactivation_class: w[1] as u8 },
        1 => AccumulatorKind::Fixed,
        t => panic!("accumulator type {t}"),
    };
    Accumulator { kind, matrix_is_identity: (w[0] >> 8) & 0xFF != 0, linear_velocity: f(1), angular_velocity: f(2), inv_inertia_and_mass: f(3), sum_linear_velocity: f(4), rotation: [f(5), f(6), f(7)] }
}

pub(super) fn accumulator_words(a: &Accumulator) -> impl Iterator<Item = u32> + '_ {
    [a.linear_velocity, a.angular_velocity, a.inv_inertia_and_mass, a.sum_linear_velocity, a.rotation[0], a.rotation[1], a.rotation[2]].into_iter().flatten().map(f32::to_bits)
}

fn schema_text(schema: &[SchemaRecord]) -> String {
    let w = |op: u8, xs: &[f32]| format!("{op:X}:{}", xs.iter().map(|x| format!("{:08X}", x.to_bits())).collect::<Vec<_>>().join(":"));
    schema
        .iter()
        .map(|r| match r {
            SchemaRecord::JointHeader { acc_a, acc_b, joint } => format!("1:{:08X}:{joint}:{joint}", acc_a | acc_b << 16),
            SchemaRecord::Skip { results } => format!("3:{results}"),
            SchemaRecord::Ball(r) => w(0x05, r),
            SchemaRecord::Angular(r) => w(0x0B, r),
            SchemaRecord::AngularLimit(r) => w(0x0C, r),
            SchemaRecord::AngularFriction(r) => w(0x0D, r),
            SchemaRecord::AngularMotor(r) => w(0x0E, r),
            r => panic!("a joint's walk wrote {r:?}"),
        })
        .collect::<Vec<_>>()
        .join(";")
}

/// The step of the new-game capture, whose query and solver info the tables ran with.
pub(super) fn captured_step() -> (World, Step) {
    let mut world = World { current_psi_time: f32::from_bits(0x4263_B9B8), ..World::default() };
    let step = world.step_begin(f32::from_bits(0x3C88_164F), &mut []);
    (world, step)
}

/// A joint of a table: class, object words, motors (`;` a slot), accumulators (`a,b`), runtime.
struct Row<'a> {
    class: &'a str,
    object: &'a str,
    motors: &'a str,
    idx: &'a str,
    runtime: &'a str,
}

/// The joints built in order on `accumulators` (1 up; 0 the fixed one) at `transforms`, solved and exported: the
/// schema, the runtimes after the build, the accumulators and elemTemp after the solve, the runtimes after the export.
fn run(joints: &[Row], accumulators: &str, transforms: &str, fixed: &str) -> [String; 5] {
    let (world, step) = captured_step();
    let q = QueryIn::new(&world.solver_info, &step);
    let mut acc = vec![Accumulator::fixed()];
    acc.extend(accumulators.split(';').map(|a| accumulator(&words(a))));
    let places: Vec<Vec<u32>> = std::iter::once(words(fixed)).chain(transforms.split(';').map(words)).collect();
    let mut motors = Slab::default();
    let mut held: Slab<Joint> = Slab::default();
    let mut schema = Vec::new();
    for (j, r) in joints.iter().enumerate() {
        let slots: Vec<Option<usize>> = r.motors.split(';').map(|m| (m != "-").then(|| motors.insert(motor(&words(m))))).collect();
        let ix: Vec<usize> = r.idx.split(',').map(|s| s.parse().expect("an index")).collect();
        let mut joint = Joint::new(ix[0], ix[1], parse(r.class, &Object(words(r.object)), &slots), 1);
        joint.runtime = Runtime(words(r.runtime).try_into().expect("32 words"));
        let body = |i: usize| {
            let t = |o: usize| [0, 1, 2].map(|k| f32::from_bits(places[i][o + k]));
            JointBody { accumulator: &acc[i], axes: [t(0), t(4), t(8)], translation: t(12) }
        };
        build_joint(&joint.data, &mut joint.runtime, &motors, &q, body(ix[0]), body(ix[1]), (ix[0], ix[1]), j, &mut schema);
        assert_eq!(held.insert(joint), j);
    }
    let runtimes = |held: &Slab<Joint>| hexes(held.iter().flat_map(|(_, j)| j.runtime.0));
    let (text, built) = (schema_text(&schema), runtimes(&held));
    let mut elem = vec![0.0f32; schema.iter().map(SchemaRecord::elem_temps).sum()];
    solve(&world.solver_info, &step, &schema, &mut acc, &mut elem);
    export(&world.solver_info, &step, &elem, &schema, &acc, ExportTargets { managers: &mut Slab::default(), joints: &mut held, chains: &mut Slab::default() });
    let solved = hexes(acc.iter().flat_map(accumulator_words));
    [text, built, solved, hexes(elem.iter().map(|x| x.to_bits())), runtimes(&held)]
}

const COLUMNS: [&str; 5] = ["schema", "runtime after the build", "accumulators", "elemTemp", "runtime after the export"];

/// Steps 2 and 3's gate, bit for bit: `FUN_00A1C940`'s rows and runtime writes, the solver `FUN_00A2F840` over them
/// and the export `FUN_00A3CE20`, for one joint a row. The rows reach every opcode a limited hinge or a ragdoll
/// writes (pinned below), the inactive cone, a motor slot without a motor, the opposite-axes case and the unwrapping.
#[test]
fn one_joints_rows_solve_and_results_are_the_exes() {
    let rows = table(ROWS, 125);
    let mut opcodes = std::collections::BTreeMap::<String, usize>::new();
    for r in &rows {
        let got = run(&[Row { class: r[1], object: r[2], motors: r[3], idx: r[4], runtime: r[8] }], r[6], r[7], r[5]);
        for (k, name) in COLUMNS.iter().enumerate() {
            assert_eq!(got[k], r[9 + k], "{}: {name}", r[0]);
        }
        for record in r[9].split(';') {
            *opcodes.entry(record.split(':').next().expect("an opcode").to_string()).or_default() += 1;
        }
    }
    let count = |op: &str| opcodes.get(op).copied().unwrap_or(0);
    println!("[joints] rows {} records {opcodes:?}", rows.len());
    assert_eq!([count("5"), count("B")], [3 * 125, 2 * 58], "a ball socket a joint, a 2D row pair a hinge");
    assert!(["3", "C", "D", "E"].iter().all(|op| count(op) > 20), "{opcodes:?}");
}

/// The winch cable's `hkpRagdollLimitsData` between its cargo (A) and its hook (B), from the copter-drop capture
/// (`gate_data/chain/limits.tsv`, written by `handoff/parity/ws-release1/w1_limits_tr.py` as `joints.py` writes
/// rows.tsv): the walk's SET_LOCAL_ROTATIONS case and three limits, the solve and the export, bit for bit, at the
/// captured bodies and five random moves of them.
#[test]
fn the_cables_limits_rows_solve_and_results_are_the_exes() {
    let rows = table(LIMITS, 6);
    for r in &rows {
        let got = run(&[Row { class: r[1], object: r[2], motors: r[3], idx: r[4], runtime: r[8] }], r[6], r[7], r[5]);
        for (k, name) in COLUMNS.iter().enumerate() {
            assert_eq!(got[k], r[9 + k], "{}: {name}", r[0]);
        }
        assert_eq!(r[9].split(';').filter(|x| x.starts_with("C:")).count(), 3, "{}: three limits", r[0]);
    }
}

/// The whole template in one solve: its 11 joints over its 12 bodies, at rest, limp, powered to random targets, to the
/// bind pose, and with friction.
#[test]
fn the_ragdoll_templates_solve_is_the_exes() {
    for r in table(ISLAND, 5) {
        let joints: Vec<Vec<&str>> = r[1].split('|').map(|j| j.split('/').collect()).collect();
        assert_eq!(joints.len(), 11);
        let joints: Vec<Row> = joints.iter().map(|j| Row { class: j[0], object: j[1], motors: j[2], idx: j[3], runtime: j[4] }).collect();
        let got = run(&joints, r[2], r[3], &vec!["00000000"; 16].join(","));
        for (k, name) in COLUMNS.iter().enumerate() {
            assert_eq!(got[k], r[4 + k], "{}: {name}", r[0]);
        }
    }
}

/// A motion from its words (`hkpMotion` `+0x00`).
fn motion(w: &[u32]) -> Motion {
    let f = |at: usize| [0, 1, 2, 3].map(|k| f32::from_bits(w[at / 4 + k]));
    let b = |at: usize| w[at / 4].to_le_bytes()[at & 3];
    Motion {
        motion_type: b(0x08),
        deactivation_integrate_counter: b(0x09),
        deactivation_num_inactive_frames: [(w[2] >> 16) as u16, w[3] as u16],
        rotation: [f(0x10), f(0x20), f(0x30)],
        translation: f(0x40),
        com0: f(0x50),
        com1: f(0x60),
        rot0: f(0x70),
        rot1: f(0x80),
        com_local: f(0x90),
        delta_angle: f(0xA0),
        object_radius: f(0xB0)[0],
        linear_damping: f(0xB0)[1],
        angular_damping: f(0xB0)[2],
        max_linear_velocity: b(0xBC),
        max_angular_velocity: b(0xBD),
        deactivation_class: b(0xBE),
        inertia_and_mass_inv: f(0xC0),
        linear_velocity: f(0xD0),
        angular_velocity: f(0xE0),
        deactivation_ref_position: [f(0xF0), f(0x100)],
        deactivation_ref_orientation: [w[0x110 / 4], w[0x114 / 4]],
    }
}

/// The stabilized box motion (type 5), which every body of the template has: the accumulator build `FUN_008EDCF0`, the
/// solver-path integrator `FUN_008EE2D0` over that accumulator with its velocities and sums moved, and the single-object
/// integrator `FUN_008EC5B0`, on the template's 12 bodies at three speeds: every field of the motion and the answer.
#[test]
fn the_stabilized_box_motion_is_the_exes() {
    let (world, step) = captured_step();
    let si = &world.solver_info;
    for (n, r) in table(STABILIZED, 36).into_iter().enumerate() {
        let before = motion(&words(r[1]));
        assert_eq!(before.motion_type, MOTION_STABILIZED_BOX_INERTIA);
        let mut m = before.clone();
        assert_eq!(build_accumulator(&step.info, &mut m), accumulator(&words(r[2])), "row {n}: the build");
        assert_eq!(m, motion(&words(r[4])), "row {n}: the damped motion");
        let answer = integrate_from_solver(si, &step.info, &[accumulator(&words(r[3]))], &mut [&mut m]);
        assert_eq!((m, answer.to_string()), (motion(&words(r[5])), r[6].to_string()), "row {n}: the solver path");
        let mut m = before;
        let answer = integrate_single_object(si, &step, &mut [&mut m]);
        assert_eq!((m, answer.to_string()), (motion(&words(r[7])), r[8].to_string()), "row {n}: alone");
    }
}
