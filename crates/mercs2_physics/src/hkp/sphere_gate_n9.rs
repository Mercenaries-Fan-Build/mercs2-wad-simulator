//! Table gates of the sphere-inertia motion (motion type 2, `hkpSphereMotion` vtable `0xB58A4C`)
//! against the listing interpreter, with box rows (motion type 4) for the code the two share: the
//! motion choice of `FUN_008D4E90` ([`super::body`]), the sphere's virtuals ([`super::motion`]), the
//! accumulator build `FUN_008EDCF0` and the solver-path integrator `FUN_008EE2D0`
//! ([`super::integrate`]); and a replay of `FUN_008EE2D0` against a capture.
//!
//! Every expected word of the listing tables is what the listing interpreter `x86e.py` left in memory
//! or in `eax` after executing the objdump listing of the function in `mercs2_unpacked.exe` (pc-v10,
//! sha256 `8c179a99…bc7ba`): x87 arithmetic exact-rational and rounded at precision control 53, every
//! `fstp dword` rounded to f32, the SSE scalar code rounded to f32. No expected word comes from a
//! transcription of a function. Two calls are hooked: `_CIsqrt` `0x9EE730` runs as an x87 `fsqrt`,
//! and `FUN_008EE2D0`'s SecuROM split at `0x8EE2D6` as its stolen `sub esp, 0x124`. The interpreter
//! refuses NaN and infinity loads, so no row holds one.
//!
//! The generator maps only the words a row lists, and the interpreter stops on a read of anything
//! else, so a row's inputs are everything the listing read; the generator also fails when a listing
//! writes a word that is not among the row's outputs. Here every motion field a row does not give
//! holds [`UNMAPPED`], a NaN no code computes, and every test checks that the port left the fields
//! outside the row's outputs as they were.
//!
//! The generator, with the listings it runs, is
//! <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n9/gate/sphere/gate_tables_sphere.py>;
//! the interpreter it imports is in the notes repo's
//! [`havok_contact/n9/sphere/gate/`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/tree/main/docs/reverse_engineer/havok_contact/n9/sphere/gate);
//! the spec is
//! [`havok_contact/n9/sphere/sphere_inertia.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n9/sphere/sphere_inertia.md).
//! `gate_data/n9_sphere/index.txt` gives each table's function, row count and command.

use super::body::dynamic_motion_is_sphere;
use super::integrate::{build_accumulator, integrate_from_solver};
use super::motion::{quat_to_matrix, Motion, MOTION_BOX_INERTIA, MOTION_SPHERE_INERTIA};
use super::shape_gate_n5::{gate_with, Cursor};
use super::solver::{Accumulator, AccumulatorKind};
use super::world::{DeactivationClass, SolverInfo, StepInfo, World};

const INDEX: &str = include_str!("gate_data/n9_sphere/index.txt");

fn gate(file: &'static str, text: &str, f: impl FnMut(&mut Cursor) -> Vec<u32>) {
    gate_with(INDEX, &[], file, text, f);
}

/// The bits of every float a row does not list: a quiet NaN with a payload no arithmetic gives, so a
/// port that reads a word the listing did not read answers a word no row holds.
const UNMAPPED: u32 = 0x7FC0_DEAD;

fn unmapped() -> f32 {
    f32::from_bits(UNMAPPED)
}

/// A motion of `motion_type` whose every float is [`UNMAPPED`].
fn unmapped_motion(motion_type: u8) -> Motion {
    let u = unmapped();
    Motion {
        motion_type,
        deactivation_integrate_counter: 0,
        deactivation_num_inactive_frames: [0, 0],
        rotation: [[u; 4]; 3],
        translation: [u; 4],
        com0: [u; 4],
        com1: [u; 4],
        rot0: [u; 4],
        rot1: [u; 4],
        com_local: [u; 4],
        delta_angle: [u; 4],
        object_radius: u,
        linear_damping: u,
        angular_damping: u,
        max_linear_velocity: 0,
        max_angular_velocity: 0,
        deactivation_class: 0,
        inertia_and_mass_inv: [u; 4],
        linear_velocity: [u; 4],
        angular_velocity: [u; 4],
        deactivation_ref_position: [[u; 4]; 2],
        deactivation_ref_orientation: [UNMAPPED; 2],
    }
}

/// The motion as words in offset order: `+0x08` (type | counter << 8 | inactive frames 0 << 16),
/// `+0x0C` (inactive frames 1), `+0x10`..`+0xB8`, `+0xBC` (the two limits and the class), then
/// `+0xC0`..`+0x114`. [`at`] gives a word's index.
fn words(m: &Motion) -> Vec<u32> {
    let mut w = vec![
        u32::from(m.motion_type) | u32::from(m.deactivation_integrate_counter) << 8 | u32::from(m.deactivation_num_inactive_frames[0]) << 16,
        u32::from(m.deactivation_num_inactive_frames[1]),
    ];
    let lanes = m.rotation.iter().chain([&m.translation, &m.com0, &m.com1, &m.rot0, &m.rot1, &m.com_local, &m.delta_angle]);
    w.extend(lanes.flatten().map(|x| x.to_bits()));
    w.extend([m.object_radius, m.linear_damping, m.angular_damping].map(f32::to_bits));
    w.push(u32::from(m.max_linear_velocity) | u32::from(m.max_angular_velocity) << 8 | u32::from(m.deactivation_class) << 16);
    let lanes = [&m.inertia_and_mass_inv, &m.linear_velocity, &m.angular_velocity].into_iter().chain(&m.deactivation_ref_position);
    w.extend(lanes.flatten().map(|x| x.to_bits()));
    w.extend(m.deactivation_ref_orientation);
    assert_eq!(w.len(), at(0x118));
    w
}

/// The index in [`words`] of the word at motion `offset`.
fn at(offset: usize) -> usize {
    match offset {
        0x08 => 0,
        0x0C => 1,
        0x10..=0xBC => 2 + (offset - 0x10) / 4,
        0xC0..=0x118 => 46 + (offset - 0xC0) / 4,
        _ => panic!("no motion word at +0x{offset:X}"),
    }
}

/// The words of `m` at the `(offset, count)` spans.
fn take(m: &Motion, spans: &[(usize, usize)]) -> Vec<u32> {
    let w = words(m);
    spans.iter().flat_map(|&(offset, n)| w[at(offset)..at(offset) + n].to_vec()).collect()
}

/// Fails when `after` differs from `before` in a word outside `spans`.
fn only_wrote(file: &str, before: &[u32], after: &Motion, spans: &[(usize, usize)]) {
    let after = words(after);
    let written: Vec<usize> = spans.iter().flat_map(|&(offset, n)| at(offset)..at(offset) + n).collect();
    for (i, (b, a)) in before.iter().zip(&after).enumerate() {
        if b != a && !written.contains(&i) {
            panic!("{file}: the port changed motion word {i} ({b:08X} to {a:08X}), which the listing did not write");
        }
    }
}

fn v3(c: &mut Cursor) -> [f32; 3] {
    [c.f(), c.f(), c.f()]
}

fn bits4(v: [f32; 4]) -> [u32; 4] {
    v.map(f32::to_bits)
}

/// `0x8D4F5B`..`0x8D4FDC` (`choice.txt`): [`dynamic_motion_is_sphere`] on the inertia's diagonal, as
/// the motion type the entry goes on to construct.
#[test]
fn the_factory_picks_the_sphere_by_the_inertia() {
    gate("choice.txt", include_str!("gate_data/n9_sphere/choice.txt"), |c| {
        let u = unmapped();
        let inertia = [[c.f(), u, u, u], [u, c.f(), u, u], [u, u, c.f(), u]];
        vec![u32::from(if dynamic_motion_is_sphere(&inertia) { MOTION_SPHERE_INERTIA } else { MOTION_BOX_INERTIA })]
    });
}

/// `0x8DF370` (`set_mass.txt`): [`Motion::set_mass`] of a sphere motion.
#[test]
fn sphere_set_mass() {
    gate("set_mass.txt", include_str!("gate_data/n9_sphere/set_mass.txt"), |c| {
        let mut m = unmapped_motion(MOTION_SPHERE_INERTIA);
        let before = words(&m);
        m.set_mass(c.f());
        only_wrote("set_mass.txt", &before, &m, &[(0xCC, 1)]);
        take(&m, &[(0xCC, 1)])
    });
}

fn getter(file: &'static str, text: &str, get: impl Fn(&Motion) -> [[f32; 4]; 3]) {
    gate(file, text, |c| {
        let mut m = unmapped_motion(MOTION_SPHERE_INERTIA);
        m.inertia_and_mass_inv[0] = c.f();
        get(&m).into_iter().flatten().map(f32::to_bits).collect()
    });
}

/// `0x8F5570`, `0x8F55D0`, `0x8F5730`, `0x8F5780` (`get_inertia_*.txt`): the sphere's four inertia
/// getters.
#[test]
fn sphere_inertia_getters() {
    getter("get_inertia_local.txt", include_str!("gate_data/n9_sphere/get_inertia_local.txt"), Motion::get_inertia_local);
    getter("get_inertia_world.txt", include_str!("gate_data/n9_sphere/get_inertia_world.txt"), Motion::get_inertia_world);
    getter("get_inertia_inv_local.txt", include_str!("gate_data/n9_sphere/get_inertia_inv_local.txt"), Motion::get_inertia_inv_local);
    getter("get_inertia_inv_world.txt", include_str!("gate_data/n9_sphere/get_inertia_inv_world.txt"), Motion::get_inertia_inv_world);
}

fn setter(file: &'static str, text: &str, set: impl Fn(&mut Motion, [f32; 3])) {
    gate(file, text, |c| {
        let mut m = unmapped_motion(MOTION_SPHERE_INERTIA);
        let before = words(&m);
        set(&mut m, v3(c));
        only_wrote(file, &before, &m, &[(0xC0, 3)]);
        take(&m, &[(0xC0, 3)])
    });
}

/// `0x8F5630`, `0x8F56C0` (`set_inertia_local.txt`, `set_inertia_inv_local.txt`): the sphere's two
/// inertia setters.
#[test]
fn sphere_inertia_setters() {
    setter("set_inertia_local.txt", include_str!("gate_data/n9_sphere/set_inertia_local.txt"), Motion::set_inertia_local);
    setter("set_inertia_inv_local.txt", include_str!("gate_data/n9_sphere/set_inertia_inv_local.txt"), Motion::set_inertia_inv_local);
}

/// `invI.x invI.y invI.z invMass com1.x com1.y com1.z v(4) w(4)` into a sphere motion.
fn impulse_state(c: &mut Cursor) -> Motion {
    let mut m = unmapped_motion(MOTION_SPHERE_INERTIA);
    m.inertia_and_mass_inv = c.v4();
    m.com1[..3].copy_from_slice(&v3(c));
    m.linear_velocity = c.v4();
    m.angular_velocity = c.v4();
    m
}

/// A point argument: x, y, z from the row, the w lane unmapped.
fn point(c: &mut Cursor) -> [f32; 4] {
    let [x, y, z] = v3(c);
    [x, y, z, unmapped()]
}

const VELOCITIES: [(usize, usize); 2] = [(0xD0, 4), (0xE0, 4)];

/// `0x8F57D0` (`apply_point_impulse.txt`): [`Motion::apply_point_impulse`] of a sphere motion.
#[test]
fn sphere_apply_point_impulse() {
    gate("apply_point_impulse.txt", include_str!("gate_data/n9_sphere/apply_point_impulse.txt"), |c| {
        let mut m = impulse_state(c);
        let before = words(&m);
        m.apply_point_impulse(c.v4(), point(c));
        only_wrote("apply_point_impulse.txt", &before, &m, &VELOCITIES);
        take(&m, &VELOCITIES)
    });
}

/// `0x8F5900` (`apply_angular_impulse.txt`): [`Motion::apply_angular_impulse`] of a sphere motion.
/// The box's slot 20 on the same rows (the rotation the identity) leaves ω.w where the sphere's adds
/// invMass·J.w, so it must differ on the rows whose J.w is not 0.
#[test]
fn sphere_apply_angular_impulse() {
    let mut box_differs = 0;
    gate("apply_angular_impulse.txt", include_str!("gate_data/n9_sphere/apply_angular_impulse.txt"), |c| {
        let mut m = unmapped_motion(MOTION_SPHERE_INERTIA);
        m.inertia_and_mass_inv = c.v4();
        m.angular_velocity = c.v4();
        let impulse = c.v4();
        let mut as_box = Motion { motion_type: MOTION_BOX_INERTIA, rotation: quat_to_matrix([0.0, 0.0, 0.0, 1.0]), ..m.clone() };
        let before = words(&m);
        m.apply_angular_impulse(impulse);
        only_wrote("apply_angular_impulse.txt", &before, &m, &[(0xE0, 4)]);
        as_box.apply_angular_impulse(impulse);
        box_differs += usize::from(bits4(as_box.angular_velocity) != bits4(m.angular_velocity));
        take(&m, &[(0xE0, 4)])
    });
    assert!(box_differs >= 150, "the box's applyAngularImpulse differs from the sphere's on {box_differs} rows only");
}

/// `0x8F59F0` (`apply_force_at.txt`): [`Motion::apply_force_at`] of a sphere motion.
#[test]
fn sphere_apply_force_at() {
    gate("apply_force_at.txt", include_str!("gate_data/n9_sphere/apply_force_at.txt"), |c| {
        let (dt, force, p) = (c.f(), c.v4(), point(c));
        let mut m = impulse_state(c);
        let before = words(&m);
        m.apply_force_at(dt, force, p);
        only_wrote("apply_force_at.txt", &before, &m, &VELOCITIES);
        take(&m, &VELOCITIES)
    });
}

/// `0x8F5960` (`apply_force.txt`): [`Motion::apply_force`] of a sphere motion.
#[test]
fn sphere_apply_force() {
    gate("apply_force.txt", include_str!("gate_data/n9_sphere/apply_force.txt"), |c| {
        let (dt, force) = (c.f(), c.v4());
        let mut m = unmapped_motion(MOTION_SPHERE_INERTIA);
        m.inertia_and_mass_inv[3] = c.f();
        m.linear_velocity = c.v4();
        let before = words(&m);
        m.apply_force(dt, force);
        only_wrote("apply_force.txt", &before, &m, &[(0xD0, 4)]);
        take(&m, &[(0xD0, 4)])
    });
}

/// `0x8F5A40` (`apply_torque.txt`): [`Motion::apply_torque`] of a sphere motion.
#[test]
fn sphere_apply_torque() {
    gate("apply_torque.txt", include_str!("gate_data/n9_sphere/apply_torque.txt"), |c| {
        let (dt, torque) = (c.f(), c.v4());
        let mut m = unmapped_motion(MOTION_SPHERE_INERTIA);
        m.inertia_and_mass_inv = c.v4();
        m.angular_velocity = c.v4();
        let before = words(&m);
        m.apply_torque(dt, torque);
        only_wrote("apply_torque.txt", &before, &m, &[(0xE0, 4)]);
        take(&m, &[(0xE0, 4)])
    });
}

/// The accumulator's words as the tables give them: the type byte, the identity byte, the
/// deactivation class dword, then `+0x10`..`+0x7C`.
fn accumulator_words(a: &Accumulator) -> Vec<u32> {
    let (kind, class) = match a.kind {
        AccumulatorKind::Dynamic { deactivation_class } => (0, u32::from(deactivation_class)),
        AccumulatorKind::Fixed => panic!("the accumulator build made the fixed accumulator, whose +0x04 no table gives"),
    };
    let mut w = vec![kind, u32::from(a.matrix_is_identity), class];
    let lanes = [&a.linear_velocity, &a.angular_velocity, &a.inv_inertia_and_mass, &a.sum_linear_velocity].into_iter().chain(&a.rotation);
    w.extend(lanes.flatten().map(|x| x.to_bits()));
    w
}

/// One row of an accumulator table into the motion and the step info `FUN_008EDCF0` reads.
fn accumulator_case(c: &mut Cursor) -> (Motion, StepInfo) {
    let motion_type = u8::try_from(c.word()).expect("a motion type byte");
    let step = StepInfo { start_time: c.f(), end_time: unmapped(), delta_time: c.f(), inv_delta_time: unmapped() };
    let mut m = unmapped_motion(motion_type);
    if motion_type == MOTION_BOX_INERTIA {
        for col in &mut m.rotation {
            col[..3].copy_from_slice(&v3(c));
        }
    }
    m.com0 = c.v4();
    m.com1 = c.v4();
    m.linear_damping = c.f();
    m.angular_damping = c.f();
    m.deactivation_class = u8::try_from(c.word()).expect("a deactivation class byte");
    m.inertia_and_mass_inv = c.v4();
    m.linear_velocity = c.v4();
    m.angular_velocity = c.v4();
    (m, step)
}

fn accumulator_gate(file: &'static str, text: &str, motion_type: u8, mut also: impl FnMut(&Motion, &StepInfo, &[u32])) {
    gate(file, text, |c| {
        let (mut m, step) = accumulator_case(c);
        assert_eq!(m.motion_type, motion_type, "{file}: the rows' motion type");
        let start = m.clone();
        let before = words(&m);
        let acc = build_accumulator(&step, &mut m);
        only_wrote(file, &before, &m, &VELOCITIES);
        let mut out = accumulator_words(&acc);
        out.extend(take(&m, &VELOCITIES));
        also(&start, &step, &out);
        out
    });
}

/// `FUN_008EDCF0`, motion type 2 (`accumulator_sphere.txt`): [`build_accumulator`] of a sphere motion:
/// every accumulator word and the damped velocities written back. The box case on the same rows (the
/// rotation the identity, so its rows are the identity too) must differ on every row: it writes the
/// identity flag 0.
#[test]
fn the_accumulator_of_a_sphere_motion() {
    let mut rows = 0;
    accumulator_gate("accumulator_sphere.txt", include_str!("gate_data/n9_sphere/accumulator_sphere.txt"), MOTION_SPHERE_INERTIA, |start, step, sphere| {
        let mut as_box = Motion { motion_type: MOTION_BOX_INERTIA, rotation: quat_to_matrix([0.0, 0.0, 0.0, 1.0]), ..start.clone() };
        let acc = build_accumulator(step, &mut as_box);
        assert_ne!(accumulator_words(&acc)[..], sphere[..31], "the box case reproduced a sphere row");
        rows += 1;
    });
    assert_eq!(rows, 250);
}

/// `FUN_008EDCF0`, motion type 4 (`accumulator_box.txt`): [`build_accumulator`] of a box motion.
#[test]
fn the_accumulator_of_a_box_motion() {
    accumulator_gate("accumulator_box.txt", include_str!("gate_data/n9_sphere/accumulator_box.txt"), MOTION_BOX_INERTIA, |_, _, _| {});
}

/// What `FUN_008EE2D0` reads for one body.
struct IntegrateCase {
    motion: Motion,
    acc: Accumulator,
    step: StepInfo,
    si: SolverInfo,
}

/// One row of an integrate table (`integrate_sphere.txt`'s format, or `integrate_box.txt`'s for a
/// type-4 row). The solver info's other class records hold unmapped words.
fn integrate_case(c: &mut Cursor) -> IntegrateCase {
    let u = unmapped();
    let (w08, frames1) = (c.word(), c.word());
    let mut m = unmapped_motion(w08 as u8);
    m.deactivation_integrate_counter = (w08 >> 8) as u8;
    m.deactivation_num_inactive_frames = [(w08 >> 16) as u16, u16::try_from(frames1).expect("the inactive frames of sample 1 are a u16")];
    let boxed = m.motion_type == MOTION_BOX_INERTIA;
    if boxed {
        for col in &mut m.rotation {
            col[..3].copy_from_slice(&v3(c));
        }
    }
    m.com1 = c.v4();
    m.rot1 = c.v4();
    m.com_local[..3].copy_from_slice(&v3(c));
    m.object_radius = c.f();
    let limits = c.word();
    m.max_linear_velocity = limits as u8;
    m.max_angular_velocity = (limits >> 8) as u8;
    m.deactivation_class = (limits >> 16) as u8;
    m.deactivation_ref_position = [c.v4(), c.v4()];
    m.deactivation_ref_orientation = [c.word(), c.word()];
    // The box block reads three lanes of acc +0x20 and +0x50; the sphere block copies four.
    let three_or_four = |c: &mut Cursor| if boxed { point(c) } else { c.v4() };
    let linear_velocity = c.v4();
    let angular_velocity = three_or_four(c);
    let sum_linear_velocity = c.v4();
    let sum_angular_velocity = three_or_four(c);
    let acc = Accumulator {
        kind: AccumulatorKind::Dynamic { deactivation_class: m.deactivation_class },
        matrix_is_identity: !boxed,
        linear_velocity,
        angular_velocity,
        inv_inertia_and_mass: [u; 4],
        sum_linear_velocity,
        rotation: [sum_angular_velocity, [u; 4], [u; 4]],
    };
    let step = StepInfo { start_time: c.f(), end_time: u, delta_time: c.f(), inv_delta_time: c.f() };
    let mut si = World::default().solver_info;
    si.deactivation_classes = [DeactivationClass { slow_velocity: [u; 4], max_distance_sqrd: [u; 2], max_rotation_sqrd: [0x7FC0; 2] }; 6];
    let class = &mut si.deactivation_classes[usize::from(m.deactivation_class)];
    class.max_distance_sqrd = [c.f(), c.f()];
    class.max_rotation_sqrd = [c.word(), c.word()].map(|h| u16::try_from(h).expect("maxRotSqrd is an hkHalf"));
    si.deactivation_select_flags = [c.word(), c.word()].map(|s| u8::try_from(s).expect("a select flag byte"));
    IntegrateCase { motion: m, acc, step, si }
}

/// What `FUN_008EE2D0` may write of the motion, in the tables' output order.
const INTEGRATED: [(usize, usize); 13] = [(0x08, 1), (0x0C, 1), (0x10, 12), (0x40, 4), (0x50, 4), (0x60, 4), (0x70, 4), (0x80, 4), (0xA0, 4), (0xD0, 4), (0xE0, 4), (0xF0, 8), (0x110, 2)];

/// The indices, in the 56 words of [`INTEGRATED`], of the 23 the step's arithmetic alone determines:
/// the rotation's nine entries, translation.xyz, com1.xyz, rot1 and deltaAngle.
fn independent_words() -> Vec<usize> {
    let rotation = (0..3).flat_map(|col| (0..3).map(move |k| 2 + 4 * col + k));
    rotation.chain(14..17).chain(22..25).chain(30..34).chain(34..38).collect()
}

/// [`integrate_from_solver`] on the case: the 56 words of [`INTEGRATED`] and the answer.
fn integrate(file: &str, case: &mut IntegrateCase) -> (Vec<u32>, i32) {
    let before = words(&case.motion);
    let result = integrate_from_solver(&case.si, &case.step, std::slice::from_ref(&case.acc), &mut [&mut case.motion]);
    only_wrote(file, &before, &case.motion, &INTEGRATED);
    (take(&case.motion, &INTEGRATED), result)
}

fn integrate_gate(file: &'static str, text: &str, motion_type: u8) {
    gate(file, text, |c| {
        let mut case = integrate_case(c);
        assert_eq!(case.motion.motion_type, motion_type, "{file}: the rows' motion type");
        let (mut out, result) = integrate(file, &mut case);
        out.push(result as u32);
        out
    });
}

/// `FUN_008EE2D0`, motion type 2 (`integrate_sphere.txt`): [`integrate_from_solver`] of a sphere
/// motion, every word the function writes and its answer.
#[test]
fn the_solver_path_integrator_on_a_sphere_motion() {
    integrate_gate("integrate_sphere.txt", include_str!("gate_data/n9_sphere/integrate_sphere.txt"), MOTION_SPHERE_INERTIA);
}

/// `FUN_008EE2D0`, motion type 4 (`integrate_box.txt`): [`integrate_from_solver`] of a box motion.
#[test]
fn the_solver_path_integrator_on_a_box_motion() {
    integrate_gate("integrate_box.txt", include_str!("gate_data/n9_sphere/integrate_box.txt"), MOTION_BOX_INERTIA);
}

/// The capture replay (`capture_chain.txt`): [`integrate_from_solver`] on the ten chain spheres of
/// `20261021_chris-jacobs-flying-winch.dmp` whose stale accumulator records survive in the solver's
/// buffer at `0x219143E0` (island `0x1CEB9300`; rope segments, counter `0xFF`), each with its pre-step
/// state rebuilt (com1 = the captured com0, rot1 = the captured rot0). The expected words are the
/// capture's own motion words after its last step, which the generator checked the listing
/// reproduces.
///
/// What it proves: the type-2 block and the code after it, on the state the game left, give the
/// game's result: on each body the 23 words the step's arithmetic alone determines (the rotation's
/// nine entries, translation.xyz, com1.xyz, rot1, deltaAngle) and the 33 that are copies of inputs.
/// The box block on the same bodies (with the rotation of rot1, as a box-only port would hold) must
/// differ from the capture in at least one of the 23 on every body.
///
/// What it does not prove: the accumulator build and the solve. Their inputs do not survive: the
/// solve overwrote the records' velocities and sums in place, so the records are what the solve
/// left, not what `FUN_008EDCF0` wrote.
#[test]
fn the_integrator_reproduces_the_captured_chain_spheres() {
    let independent = independent_words();
    assert_eq!(independent.len(), 23);
    let mut bodies = 0;
    gate("capture_chain.txt", include_str!("gate_data/n9_sphere/capture_chain.txt"), |c| {
        let mut case = integrate_case(c);
        assert_eq!(case.motion.motion_type, MOTION_SPHERE_INERTIA);
        let mut as_box = IntegrateCase {
            motion: Motion { motion_type: MOTION_BOX_INERTIA, rotation: quat_to_matrix(case.motion.rot1), ..case.motion.clone() },
            acc: case.acc.clone(),
            step: case.step,
            si: case.si.clone(),
        };
        let (out, _) = integrate("capture_chain.txt", &mut case);
        let (boxed, _) = integrate("capture_chain.txt", &mut as_box);
        assert!(independent.iter().any(|&i| boxed[i] != out[i]), "the box block gives a captured sphere's 23 independent words");
        bodies += 1;
        out
    });
    assert_eq!(bodies, 10);
}
