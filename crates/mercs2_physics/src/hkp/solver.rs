//! The contact solve of one island: the constraint query input `FUN_008F4590`, the velocity
//! accumulators, the deferred new-point pass `FUN_008DCF30`, the contact Jacobian builder
//! `FUN_00A209B0`, the solver `FUN_00A2F840` for the contact opcodes with its per-iteration
//! accumulator pass, and the export `FUN_00A3CE20`.
//!
//! All of it is x87 ([`super::x87`]); `st(…)` is a `fstp dword`. Source: `contact_solve.md` §1.6–§1.10,
//! §3, §6–§8, each function read again in the asm at the addresses its doc names. The constants the
//! exe loads as qwords are f32 values widened (bits at each constant), not the nearest doubles.
//!
//! The schema stream is kept as typed records ([`SchemaRecord`]); every float a record holds is the
//! exe's, including the opcode byte in the low mantissa byte of its first float, which the solver
//! and the export multiply by as stored. The goto record (opcode 2, written when the exe's buffer
//! fills) and the header's float residue are buffer artefacts that no number reads, and are not kept.

use super::contact::{ConstraintModifier, ContactAtom, ContactManager, ContactPointConfirmedEvent, ContactPointProperties, FLAG_NEW, FLAG_PAIRED, INFO_RADIUS_DIRTY};
use super::entity::{ContactListener, RigidBody};
use super::chain::{export_chain, solve_chain, ChainInstance, ChainSchema};
use super::joint::Joint;
use super::slab::Slab;
use super::ufloat8;
use super::world::{SolverInfo, Step};
use super::x87::{fadd, fmul, ld, st};

/// `qword 0xBEAA68`: FLT_EPSILON = 2⁻²³, added to K and to a record's first float before its opcode.
pub(crate) const EPS: f64 = 1.192_092_895_507_812_5e-7;
/// `dword 0xBEAABC`: −FLT_EPSILON, the most dataA may be.
const DATA_A_CLAMP: f32 = -1.192_092_9e-7;
/// `dword 0xCE0404`: 1.0, the factor of the frame step in the right-hand side.
const RHS_STEP_FACTOR: f32 = 1.0;
/// `dword 0xCE0408`: 0.05, the share of dataA the right-hand side recovers.
const RHS_DATA_A_FACTOR: f32 = 0.05;
/// `qword 0xB5AB50` = `0x3FEFAE1480000000`, f32(0.99) widened: the pair coupling factor and the
/// maxImpulse breach test.
const PAIR_COUPLING: f64 = 0.990_000_009_536_743_2;
/// `qword 0xB59D28` = `0x3FEFFF2E40000000`, f32(0.9999) widened.
const NORMAL_SPREAD_LIMIT: f64 = 0.999_899_983_406_066_9;
/// `qword 0xB57F98` = `0x3FB99999A0000000`, f32(0.1) widened.
const POINT_ONE: f64 = 0.100_000_001_490_116_12;
/// `qword 0xB59C18` = `0x3FECCCCCC0000000`, f32(0.9) widened.
const DEGENERATE_NORMAL: f64 = 0.899_999_976_158_142_1;
/// `dword 0xBEAB0C`: 1e-6, the smallest rolling radius.
const MIN_ROLLING_RADIUS: f32 = 1.0e-6;
/// `qword 0xB58938`: 1/128, the restitution byte's scale.
const RESTITUTION_SCALE: f64 = 0.007_812_5;
/// `dword 0xB58FD0`: 0.3f, the restitution over which a fast new point bounces.
const RESTITUTION_THRESHOLD: f32 = 0.3;
/// `qword 0xB58958` = `0xBFC99999A0000000`, f32(−0.2) widened: the seed's share of the approach.
const SEED_FACTOR: f64 = -0.200_000_002_980_232_24;
/// `qword 0xB58960` = `0x3DDB7CDFE0000000`, f32(1e-10) widened: added to the seed's mass sum.
const SEED_EPS: f64 = 1.000_000_013_351_432e-10;
/// `qword 0xB59210` = `0xBFF4CCCCC0000000`, f32(−1.3) widened: the seed's solverData factor.
const SEED_SOLVER_DATA_FACTOR: f64 = -1.299_999_952_316_284_2;
/// `qword 0xB6D6C0`: 1e6, the bound on every accumulator velocity lane.
const VELOCITY_BOUND: f64 = 1.0e6;
/// `0xBF65A0`: the identity rows (1,0,0,0) (0,1,0,0) (0,0,1,0) (0,0,0,1): the friction axes, and
/// row 0 the velocity reset.
const IDENTITY_ROWS: [[f32; 4]; 4] = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

/// The constraint query input (job `+0x80`) as `FUN_008F4590(solverInfo, stepInfo)` writes it, x87,
/// each a single f32 product or copy. The per-constraint fields the island step sets (`+0x30`
/// accumulators, `+0x48` the instance, `+0x50` the accumulator indices) are passed to the builders
/// as arguments instead.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QueryIn {
    /// `+0x00` si deltaTime (the substep).
    pub sub_delta_time: f32,
    /// `+0x04` f32(si invNumMicroSteps · si deltaTime).
    pub micro_sub_delta_time: f32,
    /// `+0x08` si invDeltaTime.
    pub sub_inv_delta_time: f32,
    /// `+0x0C`, `+0x10` the frame step's deltaTime and invDeltaTime (integer copies).
    pub frame_delta_time: f32,
    pub frame_inv_delta_time: f32,
    /// `+0x14` si invNumSteps.
    pub inv_num_steps: f32,
    /// `+0x18` frictionMaxFactor = f32(si invNumSteps · si invNumMicroSteps).
    pub friction_max_factor: f32,
    /// `+0x1C` rhsFactor = f32(si tauDivDamp · si invDeltaTime).
    pub rhs_factor: f32,
    /// `+0x20` virtMassFactor = si damping.
    pub virt_mass_factor: f32,
    /// `+0x24` frictionRhsFactor = f32(si frictionTauDivDamp · si invDeltaTime).
    pub friction_rhs_factor: f32,
    /// `+0x40` si tau, `+0x44` si damping.
    pub tau: f32,
    pub damping: f32,
}

impl QueryIn {
    /// `FUN_008F4590` (`0x8F4590`–`0x8F4606`), called by `FUN_00900A00` at `0x900A6C`.
    pub fn new(si: &SolverInfo, step: &Step) -> QueryIn {
        let dt = step.substep_delta_time;
        let inv = step.substep_inv_delta_time;
        QueryIn {
            sub_delta_time: dt,
            micro_sub_delta_time: st(ld(si.inv_num_micro_steps) * ld(dt)),
            sub_inv_delta_time: inv,
            frame_delta_time: step.info.delta_time,
            frame_inv_delta_time: step.info.inv_delta_time,
            inv_num_steps: si.inv_num_steps,
            friction_max_factor: st(ld(si.inv_num_steps) * ld(si.inv_num_micro_steps)),
            rhs_factor: st(ld(si.tau_div_damp) * ld(inv)),
            virt_mass_factor: si.damping,
            friction_rhs_factor: st(ld(si.friction_tau_div_damp) * ld(inv)),
            tau: si.tau,
            damping: si.damping,
        }
    }
}

/// The accumulator's `+0x00` type byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccumulatorKind {
    /// 0, a dynamic body, with `+0x04` its motion's deactivation class.
    Dynamic { deactivation_class: u8 },
    /// 1, the fixed accumulator 0 every fixed body shares.
    Fixed,
}

/// A velocity accumulator (0x80 bytes): what the solver works on in place of a body.
#[derive(Clone, Debug, PartialEq)]
pub struct Accumulator {
    pub kind: AccumulatorKind,
    /// `+0x01` matrixIsIdentity: the Jacobian builder skips the rotation by this accumulator's rows
    /// (`0xA20A9F` for A, `0xA20BDE` for B, each body by its own byte). The byte follows the motion
    /// type's case of the accumulator build: 0 for types 0, 4, 5, 8 (`0x8EDF4D`); 1 for types 2, 3, 9
    /// (`0x8EE178`), 6 (`0x8EE28D`), 7 (`0x8EE192`) and the fixed accumulator 0 (`0x8FD267`).
    pub matrix_is_identity: bool,
    /// `+0x10` linear velocity.
    pub linear_velocity: [f32; 4],
    /// `+0x20` angular velocity in the frame of the rows at `+0x50`: the body ("core") frame for a
    /// box, the world frame for an identity accumulator.
    pub angular_velocity: [f32; 4],
    /// `+0x30` inverse inertia (body x, y, z) and inverse mass.
    pub inv_inertia_and_mass: [f32; 4],
    /// `+0x40` the centre of mass at the step's start until the solver's prologue zeroes it, then the
    /// sum of the linear velocities.
    pub sum_linear_velocity: [f32; 4],
    /// `+0x50`, `+0x60`, `+0x70` the core-from-world rotation's columns; from the prologue on, column 0
    /// (`+0x50`) is the sum of the angular velocities.
    pub rotation: [[f32; 4]; 3],
}

impl Accumulator {
    /// The fixed accumulator 0 `FUN_008FD040` writes (`0x8FD262`–`0x8FD2C1`): type 1, identity 1,
    /// `+0x10`..`+0x7C` all 0.0 (the matrix too).
    pub fn fixed() -> Accumulator {
        Accumulator {
            kind: AccumulatorKind::Fixed,
            matrix_is_identity: true,
            linear_velocity: [0.0; 4],
            angular_velocity: [0.0; 4],
            inv_inertia_and_mass: [0.0; 4],
            sum_linear_velocity: [0.0; 4],
            rotation: [[0.0; 4]; 3],
        }
    }

    /// `+0x50` read as the angular velocity sum.
    pub fn sum_angular_velocity(&self) -> [f32; 4] {
        self.rotation[0]
    }

    /// The centre of mass at the step's start (`+0x40` before the solve).
    pub(crate) fn center_of_mass(&self) -> [f32; 3] {
        [self.sum_linear_velocity[0], self.sum_linear_velocity[1], self.sum_linear_velocity[2]]
    }

    /// M·v as the Jacobian builder rounds it: row k = f32((c60_k·v.y + c50_k·v.x) + c70_k·v.z)
    /// (`0xA20B86`–`0xA20BE2`), or v itself for an identity accumulator.
    pub(crate) fn rotate(&self, v: [f32; 3]) -> [f32; 3] {
        if self.matrix_is_identity {
            return v;
        }
        let c = &self.rotation;
        [0, 1, 2].map(|k| st(fadd(fadd(fmul(ld(c[1][k]), ld(v[1])), fmul(ld(v[0]), ld(c[0][k]))), fmul(ld(c[2][k]), ld(v[2])))))
    }
}

/// One record of the solver schema stream.
#[derive(Clone, Debug, PartialEq)]
pub enum SchemaRecord {
    /// Opcode 1 (16 B) as the contact builder writes it (`0xA20A48`–`0xA20A7F`): byte 1 the atom's properties
    /// stride, `+4`/`+6` the two accumulators the rows after it act on, `+8` &properties[0] (the manager whose
    /// properties the export writes), `+0xC` the instance.
    Header { acc_a: usize, acc_b: usize, manager: usize },
    /// Opcode 1 as `FUN_00A1C030(q, &w, props, stride)` writes it for the mass changer with props 0 and stride 0
    /// (`0xA202E5`–`0xA202F4`): byte 1 = 0 and `+8` = 0 where [`SchemaRecord::Header`] holds the stride and
    /// &properties[0]; the accumulators and the instance as there. A row after it before the next header would
    /// write its properties through null; none comes (the next records are [`SchemaRecord::InvMasses`] and the
    /// child's own header).
    ModifierHeader { acc_a: usize, acc_b: usize, manager: usize },
    /// Solver opcode 0x17 (32 B, `FUN_00A22200`): the inverse inertia (x, y, z) and inverse mass the solver copies
    /// (`fld`/`fstp`) into the current header's accumulator A (`a`) and B (`b`) `+0x30..+0x3C` every walk
    /// (`0xA35262`–`0xA35294`). `a[0]` is the tagged word (FLT_EPSILON added, low byte 0x17, as stored).
    InvMasses { a: [f32; 4], b: [f32; 4] },
    /// Opcode 0x0F (or 0x11 with a maxImpulse), 48 B: [0..3] n (tagged), [3] rhs, [4..7] angA,
    /// [7] effMass, [8..11] angB, [0xB] K (0x11: the maxImpulse).
    Single { opcode: u8, row: [f32; 12] },
    /// Opcode 0x13 (112 B): two such rows ([0x0..0xC] tagged 0x13, [0xC..0x18] clean), [0xB] inv00,
    /// [0x17] inv11, [0x18] inv01.
    Pair([f32; 25]),
    /// Opcode 0x15 (112 B): two friction rows as a pair, [0x18] inv01, [0x19] maxImpulse; the export
    /// pointer ([0x1A]) is the manager's atom info.data[1..].
    Friction { row: [f32; 26], manager: usize },
    /// Opcode 0x16 (144 B): as 0x15 with the rolling row: [0x18..0x1B] angA, [0x1B] its effective
    /// mass over the radius, [0x1C..0x1F] angB, [0x1F] rhs, [0x20] inv01, [0x21] maxImpulse,
    /// [0x22] radius.
    Rolling { row: [f32; 35], manager: usize },
    /// Opcode 1 as `FUN_00A1C940` writes it for a joint (`0xA1CC9E`–`0xA1CCC7`): byte 1 the stride of its results (8),
    /// `+8` its runtime, which the export writes a pair a result into, `+0xC` the instance.
    JointHeader { acc_a: usize, acc_b: usize, joint: usize },
    /// Opcode 3 (16 B, byte `+4` the count): the results of an atom that has no row now. The solver passes it
    /// (`0xA2F9E8`); the export leaves those results as they are (`0xA3CF5C`).
    Skip { results: usize },
    /// Opcode 5 (48 B), a ball-and-socket row: as [`SchemaRecord::Single`]'s, but two-sided.
    Ball([f32; 12]),
    /// Opcode 0xB (32 B), an angular row: [0..3] angA (tagged), [3] effMass, [4..7] angB, [7] rhs.
    Angular([f32; 8]),
    /// Opcode 0xC (48 B), a limit: [0..3] angA (tagged), [3] effMass, [4..7] angB, [7] rhs, [8] and [9] its bounds,
    /// [10] tau.
    AngularLimit([f32; 11]),
    /// Opcode 0xD (48 B), friction: [0..3] angA (tagged), [3] 1/K, [4..7] angB, [7] rhs, [8] the most impulse.
    AngularFriction([f32; 9]),
    /// Opcode 0xE (64 B), a motor: [0..3] angA (tagged), [3] 1/K, [4..7] angB, [7] rhs, [8] the most and [9] the
    /// least impulse, [10] the target velocity, [11] tau, [12] damping.
    AngularMotor([f32; 13]),
    /// Opcode 7 (64 B), a linear limit: [0..3] n (tagged), [3] rhs, [4..7] angA, [7] effMass, [8..11] angB, [0xB] K,
    /// [0xC] and [0xD] the bounds times −rhsFactor.
    LinearLimit([f32; 14]),
    /// Opcode 8 (64 B), linear friction: as a linear limit's to [0xB], then [0xC] the most impulse; the three floats
    /// after are not written.
    LinearFriction([f32; 13]),
    /// Opcode 9 (80 B), a linear motor: [0..3] n (tagged), [3] rhs, [4..7] angA, [7] 1/K, [8..11] angB, [0xB] K,
    /// [0xC] and [0xD] the most and least impulse, [0xE] the target velocity, [0xF] tau, [0x10] damping.
    LinearMotor([f32; 17]),
    /// Opcode 0x1B, a ball-and-socket chain's record (`0xA251F0`, [`super::chain`]): its links' rows and the factor
    /// the solve `0xA269D0` runs through; 3 elemTemps a link.
    BallSocketChain(Box<ChainSchema>),
}

impl SchemaRecord {
    /// The elemTemp floats the record takes (`DAT_00CE0444`, a byte an opcode; byte 0x17 = 0).
    pub fn elem_temps(&self) -> usize {
        match self {
            SchemaRecord::Header { .. } | SchemaRecord::ModifierHeader { .. } | SchemaRecord::InvMasses { .. } => 0,
            SchemaRecord::JointHeader { .. } | SchemaRecord::Skip { .. } => 0,
            SchemaRecord::Single { .. } => 1,
            SchemaRecord::Ball(_) | SchemaRecord::Angular(_) | SchemaRecord::AngularLimit(_) => 1,
            SchemaRecord::LinearLimit(_) => 1,
            SchemaRecord::Pair(_) | SchemaRecord::AngularFriction(_) | SchemaRecord::LinearFriction(_) => 2,
            SchemaRecord::Friction { .. } | SchemaRecord::AngularMotor(_) | SchemaRecord::LinearMotor(_) => 3,
            SchemaRecord::Rolling { .. } => 4,
            SchemaRecord::BallSocketChain(c) => 3 * c.rows.len(),
        }
    }
}

/// A maxImpulse breach the export logs (`{0, instance, &props}` from schemas+0x10; the exe hands
/// them to `FUN_008EAFC0`'s world listeners).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImpulseLimitBreach {
    pub manager: usize,
    pub point: usize,
}

/// `tag(rec, op)`: the record's first float plus FLT_EPSILON, stored, then its low byte the opcode
/// (`fadd qword [0xBEAA68]; fstp; mov byte [rec], op`).
pub(crate) fn tag(x: f32, opcode: u8) -> f32 {
    f32::from_bits((st(ld(x) + EPS).to_bits() & !0xFF) | u32::from(opcode))
}

/// The dwords `FUN_00A1C790(q, &cursor, runtime, stride)` writes for [`SchemaRecord::JointHeader`], 16 bytes: opcode 1
/// tagged into `first` (the float the record's place held) with byte 1 the `stride` of its results, `+4`/`+6` the two
/// accumulators, `+8` the runtime, `+0xC` the instance (`q+0x50`, `q+0x54`, `q+0x48`: the record's `acc_a`, `acc_b`,
/// `joint` hold the port's values for them). Any other record has no such form.
pub fn joint_header_words(record: &SchemaRecord, first: f32, stride: u8, runtime: u32) -> Option<[u32; 4]> {
    let SchemaRecord::JointHeader { acc_a, acc_b, joint } = *record else { return None };
    let head = (tag(first, 0x01).to_bits() & !0xFF00) | u32::from(stride) << 8;
    Some([head, acc_a as u32 & 0xFFFF | (acc_b as u32) << 16, runtime, joint as u32])
}

/// `FUN_00A22260(velocity, word, &cursor)`: the opcode-0x18 record a modifier atom puts around its contact rows,
/// 32 bytes of which the first 20 are written: the four floats (`fld`/`fstp`), the first then tagged 0x18, and `word`
/// at `+0x10`.
pub fn modifier_velocity_record(velocity: [f32; 4], word: u32) -> [u32; 5] {
    let [x, y, z, w] = velocity.map(|v| st(ld(v)));
    [tag(x, 0x18).to_bits(), y.to_bits(), z.to_bits(), w.to_bits(), word]
}

/// `FUN_008DCF30(data, q, atom)`, the deferred new-point pass (entry SecuROM-spliced at `0x8DCF36`,
/// the stolen `sub esp, 0xF4` through the gadget `0x4AE427`; body `0x8DCF3C`–`0x8DD3B1`). For every
/// new point, ascending: the projected velocity from the bodies' motion velocities (already damped by
/// the accumulator build) about the accumulators' centres of mass, the confirmed callbacks, then the
/// seed: impulse = f32(((k·−0.2)·v)·(1+e)), k = f32(1/(f32(invMassB + invMassA) + 1e-10));
/// solverData = w = f32(f32((e·v)·dt)·−1.3); dataA = f32(w + distance). The new bit is cleared,
/// then the island's callback request.
///
/// The restitution path (`FUN_008FB200`, taken when −restingVelocity > v and e > 0.3f) is not read
/// and is refused.
pub(crate) fn deferred_new_point_pass(
    manager: &mut ContactManager,
    bodies: &mut Slab<RigidBody>,
    world_listeners: &mut [Box<dyn ContactListener>],
    acc: (&Accumulator, &Accumulator),
    q: &QueryIn,
    resting_velocity: f32,
) {
    let (a, b) = (manager.body_a, manager.body_b);
    for i in 0..manager.atom.points.len() {
        if manager.atom.properties[i].flags & FLAG_NEW == 0 {
            continue;
        }
        let cp = manager.atom.points[i];
        let velocity = |body: &RigidBody, acc: &Accumulator| -> [f32; 3] {
            let com = acc.center_of_mass();
            let r = [0, 1, 2].map(|k| st(ld(cp.position[k]) - ld(com[k])));
            let w = body.motion.angular_velocity.map(ld);
            let (rx, ry, rz) = (ld(r[0]), ld(r[1]), ld(r[2]));
            let c = [st(w[1] * rz - w[2] * ry), st(w[2] * rx - w[0] * rz), st(w[0] * ry - w[1] * rx)];
            let v = body.motion.linear_velocity;
            [0, 1, 2].map(|k| st(ld(v[k]) + ld(c[k])))
        };
        let va = velocity(&bodies[a], acc.0);
        let vb = velocity(&bodies[b], acc.1);
        let d = [0, 1, 2].map(|k| ld(st(ld(va[k]) - ld(vb[k]))));
        let n = cp.separating_normal.map(ld);
        let projected = st((d[1] * n[1] + d[0] * n[0]) + d[2] * n[2]);
        // `0x8D3AF0`: the id table searched from its end for the point's index (`0x8D3B0D`–`0x8D3B1C`).
        let id = manager.id_table.iter().rposition(|&t| usize::from(t) == i).map_or(0xFFFF, |k| k as u16);
        let mut event = ContactPointConfirmedEvent { body_a: a, body_b: b, id, point: cp, properties: &mut manager.atom.properties[i], projected_velocity: projected };
        for l in world_listeners.iter_mut().rev() {
            l.contact_point_confirmed(&mut event);
        }
        for body in [a, b] {
            for l in bodies[body].contact_listeners.iter_mut().rev() {
                l.contact_point_confirmed(&mut event);
            }
        }
        let pv = event.projected_velocity;
        let props = event.properties;
        let e = st(f64::from(props.restitution) * RESTITUTION_SCALE);
        // `fld rv; fchs; fcomp st(1); test ah, 0x41; jne SEED` then `fld 0.3f; fld e; fcom st(1); test
        // ah, 0x41; jne SEED` (`0x8DD1DE`–`0x8DD200`): restitution only when −rv > v and e > 0.3f.
        if -resting_velocity > pv && e > RESTITUTION_THRESHOLD {
            panic!("FUN_008DCF30: a new point at {pv} m/s with restitution {e} takes the restitution path FUN_008FB200, which is not ported");
        }
        let s = st(ld(bodies[b].motion.inertia_and_mass_inv[3]) + ld(bodies[a].motion.inertia_and_mass_inv[3]));
        let k = st(1.0 / (ld(s) + SEED_EPS));
        props.impulse = st(((ld(k) * SEED_FACTOR) * ld(pv)) * (1.0 + ld(e)));
        let w0 = st((ld(e) * ld(pv)) * ld(q.sub_delta_time));
        let w = st(ld(w0) * SEED_SOLVER_DATA_FACTOR);
        props.solver_data = w;
        props.data_a = st(ld(w) + ld(cp.distance()));
        props.flags &= !FLAG_NEW;
    }
    manager.callback_request_flags &= !1;
}

/// The sums the point loop hands the friction part (`0xA211AC`: `[S+0xF8]` sumFric, `[S+0x88]`
/// sumImp, `[S+0xFC]` invN, `[S+0xC0]` Σpos, `[S+0x70]` Σn with Σdistance in w).
struct PointSums {
    inv_n: f32,
    friction: f32,
    impulse: f32,
    position: [f32; 3],
    normal: [f32; 4],
}

/// `FUN_00A209B0(atom, q, writeHeader, &w)` (`0xA209B0`–`0xA221F0`) with writeHeader 1, as
/// `FUN_008FD040` calls it for a contact atom: the header, one row a point (single, maxImpulse or
/// paired with the point before), and the 2-D friction record, with the rolling row when there is
/// more than one point. It also writes each point's dataA and the atom's friction axis and radius. `a` and `b`
/// are the accumulators the query's `+0x30` / `+0x34` point at (the island's, or a mass changer's copies);
/// `acc_ab` their indices (`+0x50` / `+0x54`), which the header carries.
pub fn build_contact_jacobian(atom: &mut ContactAtom, q: &QueryIn, (a, b): (&Accumulator, &Accumulator), acc_ab: (usize, usize), manager: usize, schema: &mut Vec<SchemaRecord>) {
    let n = atom.points.len();
    if n == 0 {
        panic!("FUN_00A209B0: a contact atom with no points runs its loop once on stale memory (do-while at 0xA20A90); the island never holds one");
    }
    let (acc_a, acc_b) = acc_ab;
    let mut sums = PointSums { inv_n: st(1.0 / n as f64), friction: 0.0, impulse: 0.0, position: [0.0; 3], normal: [0.0; 4] };
    schema.push(SchemaRecord::Header { acc_a, acc_b, manager });
    let vmf = ld(q.virt_mass_factor);
    for i in 0..n {
        let cp = atom.points[i];
        let p = &mut atom.properties[i];
        let nrm = cp.separating_normal;
        let mut rec = [0.0f32; 12];
        rec[..4].copy_from_slice(&nrm);
        let (ca, cb) = (a.center_of_mass(), b.center_of_mass());
        let ra = [0, 1, 2].map(|k| ld(st(ld(cp.position[k]) - ld(ca[k]))));
        let rb = [0, 1, 2].map(|k| ld(st(ld(cp.position[k]) - ld(cb[k]))));
        let nd = nrm.map(ld);
        // r_A × n (`0xA20B15`–`0xA20B60`) and n × r_B (`0xA20BEA`–`0xA20C35`).
        let xa = [st(nd[2] * ra[1] - nd[1] * ra[2]), st(ra[2] * nd[0] - ra[0] * nd[2]), st(ra[0] * nd[1] - ra[1] * nd[0])];
        let xb = [st(nd[1] * rb[2] - nd[2] * rb[1]), st(rb[0] * nd[2] - rb[2] * nd[0]), st(rb[1] * nd[0] - rb[0] * nd[1])];
        rec[4..7].copy_from_slice(&a.rotate(xa));
        rec[8..11].copy_from_slice(&b.rotate(xb));
        let k = st(ld(effective_mass_sum(a, b, &rec[4..7], &rec[8..11], true)) + EPS);
        rec[11] = k;
        rec[7] = st(vmf / ld(k));
        sums.friction = st(ld(ufloat8::value(p.friction)) + ld(sums.friction));
        sums.impulse = st(ld(p.impulse) + ld(sums.impulse));
        rec[3] = right_hand_side(p, cp.distance(), q);
        for k in 0..3 {
            sums.position[k] = st(ld(sums.position[k]) + ld(cp.position[k]));
        }
        for (s, x) in sums.normal.iter_mut().zip(nrm) {
            *s = st(ld(*s) + ld(x));
        }
        if p.flags & FLAG_PAIRED == 0 {
            rec[0] = tag(rec[0], 0x0F);
            let mut opcode = 0x0F;
            if p.max_impulse != 0 {
                rec[0] = tag(rec[0], 0x11);
                rec[11] = ufloat8::value(p.max_impulse);
                opcode = 0x11;
            }
            schema.push(SchemaRecord::Single { opcode, row: rec });
        } else {
            let prev = match schema.pop() {
                Some(SchemaRecord::Single { row, .. }) => row,
                other => panic!("FUN_00A209B0: point {i} pairs with the record before it (prev = esi - 0x30, 0xA20F4C), which is {other:?}, not a single contact row"),
            };
            schema.push(SchemaRecord::Pair(pair(a, b, prev, rec, vmf)));
        }
    }
    build_friction(atom, q, (a, b), manager, &sums, schema);
}

/// `FUN_008FD040`'s Jacobian dispatch for one constraint (`0x8FD4E0`, and `0x8FD5E7` for priority 3 and up): the
/// internal record's atoms, the head of the manager's modifier chain or else its contact atom, go to the
/// contact builder `FUN_00A209B0` when of type 0x16 and to `FUN_00A1C940(atoms, size, q, &w)` otherwise, with q
/// the island step's query (`+0x30`/`+0x34` the accumulators `acc[acc_ab.0]`, `acc[acc_ab.1]`).
///
/// `FUN_00A1C940` first writes an opcode-1 header (`0xA1CC9E`–`0xA1CCC7`); a modifier case takes it back (w −= 16)
/// and builds its child (`+0x14`): the contact atom by `FUN_00A209B0(child, q', 1, w)`, another modifier by
/// `FUN_00A1C940(child, +0x12, q', w)`; then it steps past its own size (0x30), which ends the loop
/// (`0xA2081D`). So a chain leaves no record of `FUN_00A1C940`'s own; see [`ConstraintModifier`] for the two
/// cases.
pub fn build_constraint(m: &mut ContactManager, mi: usize, q: &QueryIn, acc: &[Accumulator], acc_ab: (usize, usize), schema: &mut Vec<SchemaRecord>) {
    let ContactManager { atom, modifiers, .. } = m;
    build_chain(modifiers, atom, q, (&acc[acc_ab.0], &acc[acc_ab.1]), acc_ab, mi, schema);
}

/// The chain from its head: a soft contact (`0xA1FFC4`–`0xA2020A`) or a mass changer (`0xA202AB`–`0xA20533`) over
/// the rest, the contact atom last.
///
/// - Soft contact (A, B): q' = q with virtMassFactor `+0x20`, tau `+0x40` and damping `+0x44` each f32(A·x)
///   (A loaded and stored as f32 first); for every point of the contact atom (unrolled by four at `0xA20070`,
///   the rest at `0xA20174`, the same arithmetic): t = f32(((B·q`+0x04`)·q`+0x00`)/A) with this call's q, v =
///   t + distance unrounded, and dataA = f32(v) when dataA > v (`fcomp`; `test ah, 0x41`; `jne`: kept when less,
///   equal or unordered); then the child with q'.
/// - Mass changer (A, B): the header ([`SchemaRecord::ModifierHeader`]); copies of both accumulators (0x80 bytes,
///   `rep movsd`) whose inverse inertia and mass are f32(A·x) for A and f32(B·x) for B; a
///   [`SchemaRecord::InvMasses`] of those scaled values (the first tagged); the child against the copies (q' =
///   q with `+0x30`/`+0x34` at the copies); and an [`SchemaRecord::InvMasses`] of the original values, tagged the
///   same way. So once the solver has walked the restore record, accumulator A's inverse inertia x is
///   tag(x, 0x17) = f32(x + FLT_EPSILON) with its low byte 0x17 until the scaled record runs again, and every
///   later row on that accumulator reads it: defined behaviour, ported as it is.
fn build_chain(chain: &[ConstraintModifier], atom: &mut ContactAtom, q: &QueryIn, (a, b): (&Accumulator, &Accumulator), acc_ab: (usize, usize), manager: usize, schema: &mut Vec<SchemaRecord>) {
    match chain.split_first() {
        None => build_contact_jacobian(atom, q, (a, b), acc_ab, manager, schema),
        Some((&ConstraintModifier::SoftContact { factor_a, factor_b }, rest)) => {
            let fa = ld(factor_a);
            let mut q2 = *q;
            q2.virt_mass_factor = st(fa * ld(q.virt_mass_factor));
            q2.tau = st(ld(q.tau) * fa);
            q2.damping = st(fa * ld(q.damping));
            for (p, cp) in atom.properties.iter_mut().zip(&atom.points) {
                let t = st(((ld(factor_b) * ld(q.micro_sub_delta_time)) * ld(q.sub_delta_time)) / fa);
                let v = ld(t) + ld(cp.distance());
                if ld(p.data_a) > v {
                    p.data_a = st(v);
                }
            }
            build_chain(rest, atom, &q2, (a, b), acc_ab, manager, schema);
        }
        Some((&ConstraintModifier::MassChanger { factor_a, factor_b }, rest)) => {
            let (acc_a, acc_b) = acc_ab;
            schema.push(SchemaRecord::ModifierHeader { acc_a, acc_b, manager });
            let (fa, fb) = (ld(factor_a), ld(factor_b));
            let (orig_a, orig_b) = (a.inv_inertia_and_mass, b.inv_inertia_and_mass);
            let scaled_a = orig_a.map(|x| st(fa * ld(x)));
            let scaled_b = orig_b.map(|x| st(fb * ld(x)));
            let ca = Accumulator { inv_inertia_and_mass: scaled_a, ..a.clone() };
            let cb = Accumulator { inv_inertia_and_mass: scaled_b, ..b.clone() };
            let inv_masses = |mut a: [f32; 4], b: [f32; 4]| {
                a[0] = tag(a[0], 0x17);
                SchemaRecord::InvMasses { a, b }
            };
            schema.push(inv_masses(scaled_a, scaled_b));
            build_chain(rest, atom, q, (&ca, &cb), acc_ab, manager, schema);
            schema.push(inv_masses(orig_a, orig_b));
        }
    }
}

/// K before its FLT_EPSILON (`0xA20CC0`–`0xA20D7C`): q_j = f32(ang_j²), s_j = f32(f32(invI_Bj·qB_j) +
/// f32(invI_Aj·qA_j)), then f32(((s_0 + s_1) + s_2) + m) with m = f32(invMassB + invMassA); without
/// the mass for the rolling row. The friction rows add (s_y + s_x) first, which gives the same bits.
pub(crate) fn effective_mass_sum(a: &Accumulator, b: &Accumulator, ang_a: &[f32], ang_b: &[f32], with_mass: bool) -> f32 {
    let s = [0, 1, 2].map(|j| {
        let qa = st(fmul(ld(ang_a[j]), ld(ang_a[j])));
        let qb = st(fmul(ld(ang_b[j]), ld(ang_b[j])));
        let sa = st(fmul(ld(a.inv_inertia_and_mass[j]), ld(qa)));
        let sb = st(fmul(ld(b.inv_inertia_and_mass[j]), ld(qb)));
        ld(st(fadd(ld(sb), ld(sa))))
    });
    let sum = fadd(fadd(s[0], s[1]), s[2]);
    if with_mass {
        let m = st(fadd(ld(b.inv_inertia_and_mass[3]), ld(a.inv_inertia_and_mass[3])));
        st(fadd(sum, ld(m)))
    } else {
        st(sum)
    }
}

/// The right-hand side (`0xA20DC0`–`0xA20EA4`), writing dataA:
/// D = f32(dist − t), E = f32(−solverData − D), Aq = f32(1.0·frameDt), Bq = f32(−0.05·t) with
/// t = dataA; L = Aq unless Aq > Bq; M = f32(t + L), N = f32(D − L); when (L + L) + Aq < E,
/// M = f32(M − E) and N = f32(E + N); dataA = M if M < −FLT_EPSILON else −FLT_EPSILON; rhs =
/// f32(−N·rhsFactor).
pub(crate) fn right_hand_side(p: &mut ContactPointProperties, distance: f32, q: &QueryIn) -> f32 {
    let t = ld(p.data_a);
    let d = st(ld(distance) - t);
    let e = st(-ld(p.solver_data) - ld(d));
    let aq = st(ld(RHS_STEP_FACTOR) * ld(q.frame_delta_time));
    let bq = st(-ld(RHS_DATA_A_FACTOR) * t);
    // `fcom; test ah, 0x41; jne`: Aq when Aq < Bq, equal or unordered.
    let l = if aq > bq { bq } else { aq };
    let mut m = st(t + ld(l));
    let mut nn = st(ld(d) - ld(l));
    // `fcomp; test ah, 5; jp skip`: the correction runs only when (L + L) + Aq < E, ordered.
    if (ld(l) + ld(l)) + ld(aq) < ld(e) {
        m = st(ld(m) - ld(e));
        nn = st(ld(e) + ld(nn));
    }
    p.data_a = if m < DATA_A_CLAMP { m } else { DATA_A_CLAMP };
    st(-ld(nn) * ld(q.rhs_factor))
}

/// The pair branch (`0xA20F4C`–`0xA21184`): the coupling c of the previous row and this one, the 2×2
/// inverse, and the previous row re-tagged 0x13. prev[0xB] is that row's K (or T[maxImpulse] for a
/// 0x11 row, which the re-tag then drops).
fn pair(a: &Accumulator, b: &Accumulator, prev: [f32; 12], cur: [f32; 12], vmf: f64) -> [f32; 25] {
    let (ma, mb) = (ld(a.inv_inertia_and_mass[3]), ld(b.inv_inertia_and_mass[3]));
    let t = [0, 1, 2].map(|j| {
        let pn = ld(st(ld(cur[j]) * ld(prev[j])));
        let pa = st(ld(cur[4 + j]) * ld(prev[4 + j]));
        let pb = st(ld(cur[8 + j]) * ld(prev[8 + j]));
        let la = st(ma * pn);
        let lb = st(mb * pn);
        let ia = st(ld(pa) * ld(a.inv_inertia_and_mass[j]));
        let ib = st(ld(pb) * ld(b.inv_inertia_and_mass[j]));
        let l = st(ld(lb) + ld(la));
        let i = st(ld(ib) + ld(ia));
        ld(st(ld(l) + ld(i)))
    });
    let csum = st((t[0] + t[1]) + t[2]);
    let c = st(ld(csum) * PAIR_COUPLING);
    let (pk, k) = (prev[11], cur[11]);
    // det = K·pK − c·c stays on the x87 stack (`0xA21141`–`0xA2114D`).
    let f = st(vmf / (ld(k) * ld(pk) - ld(c) * ld(c)));
    let mut out = [0.0f32; 25];
    out[..12].copy_from_slice(&prev);
    out[12..24].copy_from_slice(&cur);
    out[0xB] = st(ld(f) * ld(k));
    out[0x17] = st(ld(pk) * ld(f));
    out[0x18] = st(-ld(c) * ld(f));
    out[0] = tag(prev[0], 0x13);
    out
}

/// The friction part of `FUN_00A209B0` (`0xA211AC`–`0xA221F0`).
fn build_friction(atom: &mut ContactAtom, q: &QueryIn, (a, b): (&Accumulator, &Accumulator), manager: usize, sums: &PointSums, schema: &mut Vec<SchemaRecord>) {
    let inv_n = sums.inv_n;
    let mut base = st((ld(sums.friction) * ld(sums.impulse)) * ld(inv_n));
    // `fcom; test ah, 5; jp`: friction only when 0 < base, ordered (`0xA211D2`).
    if not_greater(base, 0.0) {
        return;
    }
    let sq = |v: [f32; 3]| st((ld(v[0]) * ld(v[0]) + ld(v[1]) * ld(v[1])) + ld(v[2]) * ld(v[2]));
    let sum_nrm = sums.normal;
    let s = sq([sum_nrm[0], sum_nrm[1], sum_nrm[2]]);
    let in2 = st(ld(inv_n) * ld(inv_n));
    let cp0 = atom.points[0].separating_normal;
    let nf: [f32; 4] = if ld(s) * ld(in2) > NORMAL_SPREAD_LIMIT {
        cp0
    } else if ld(s) > POINT_ONE {
        let inv = inverse_sqrt(s);
        sum_nrm.map(|x| st(ld(inv) * ld(x)))
    } else if ld(sq([cp0[0], cp0[1], cp0[2]])) < DEGENERATE_NORMAL {
        base = 0.0;
        [0.0, 1.0, 0.0, 0.0]
    } else {
        cp0
    };
    let nd = nf.map(ld);
    let cross_axis = |e: [f32; 4]| {
        let e = e.map(ld);
        [st(e[1] * nd[2] - e[2] * nd[1]), st(e[2] * nd[0] - e[0] * nd[2]), st(e[0] * nd[1] - e[1] * nd[0])]
    };
    let axis_row = |index: u16| -> [f32; 4] {
        *IDENTITY_ROWS.get(usize::from(index)).unwrap_or_else(|| panic!("FUN_00A209B0: friction axis index {index} is past the identity rows at 0xBF65A0"))
    };
    let mut t = cross_axis(axis_row(atom.info_index));
    // `fcomp; test ah, 0x41; je keep` (`0xA213E7`): re-pick when |t|² ≤ 0.1 or NaN.
    if not_greater(ld(sq(t)), POINT_ONE) {
        let (ax, ay, az) = (nf[0].abs(), nf[1].abs(), nf[2].abs());
        let axis = if not_greater(ay, ax) {
            if az > ay {
                1
            } else {
                2
            }
        } else if not_greater(az, ax) {
            2
        } else {
            0
        };
        atom.info_index = axis;
        atom.info_data[2] = 0.0;
        atom.info_data[4] = 0.0;
        t = cross_axis(axis_row(axis));
    }
    let t2 = sq(t);
    let inv = if t2 == 0.0 { 0.0 } else { inverse_sqrt(t2) };
    let t = [st(ld(t[0]) * ld(inv)), st(ld(t[1]) * ld(inv)), st(ld(t[2]) * ld(inv)), st(ld(inv) * 0.0)];
    let td = t.map(ld);
    let d0 = [st(td[2] * nd[1] - td[1] * nd[2]), st(td[0] * nd[2] - td[2] * nd[0]), st(td[1] * nd[0] - td[0] * nd[1])];
    let p = sums.position;
    let centre = [st(ld(p[0]) * ld(inv_n)), st(ld(p[1]) * ld(inv_n)), st(ld(inv_n) * ld(p[2]))];
    let vmf = ld(q.virt_mass_factor);
    let (ca, cb) = (a.center_of_mass(), b.center_of_mass());
    let ra = [0, 1, 2].map(|k| ld(st(ld(centre[k]) - ld(ca[k]))));
    let rb = [0, 1, 2].map(|k| ld(st(ld(centre[k]) - ld(cb[k]))));
    // r_A × d and d × r_B for a friction direction d (`0xA2167F`–`0xA21798`, `0xA21972`–`0xA21A77`).
    let angular = |d: [f32; 3]| {
        let d = d.map(ld);
        let xa = [st(ra[1] * d[2] - ra[2] * d[1]), st(d[0] * ra[2] - ra[0] * d[2]), st(ra[0] * d[1] - d[0] * ra[1])];
        let xb = [st(rb[2] * d[1] - rb[1] * d[2]), st(rb[0] * d[2] - d[0] * rb[2]), st(d[0] * rb[1] - rb[0] * d[1])];
        (a.rotate(xa), b.rotate(xb))
    };
    let mut r = [0.0f32; 35];
    r[..3].copy_from_slice(&d0);
    let (a0, b0) = angular(d0);
    r[4..7].copy_from_slice(&a0);
    r[8..11].copy_from_slice(&b0);
    let k0 = st(ld(effective_mass_sum(a, b, &a0, &b0, true)) + EPS);
    r[7] = st(vmf / ld(k0));
    r[3] = st(ld(atom.info_data[2]) * ld(q.friction_rhs_factor));
    r[0xC..0xF].copy_from_slice(&t[..3]);
    let (a1, b1) = angular([t[0], t[1], t[2]]);
    r[0x10..0x13].copy_from_slice(&a1);
    r[0x14..0x17].copy_from_slice(&b1);
    let k1 = st(ld(effective_mass_sum(a, b, &a1, &b1, true)) + EPS);
    r[0x13] = st(vmf / ld(k1));
    r[0xF] = st(ld(atom.info_data[4]) * ld(q.friction_rhs_factor));
    // The coupling of the two rows, without the pair's 0.99 (`0xA21BD1`–`0xA21D93`).
    let (ma, mb) = (ld(a.inv_inertia_and_mass[3]), ld(b.inv_inertia_and_mass[3]));
    let tot = [0, 1, 2].map(|j| {
        let dd = ld(st(ld(r[0xC + j]) * ld(r[j])));
        let pa = st(ld(r[4 + j]) * ld(r[0x10 + j]));
        let pb = st(ld(r[8 + j]) * ld(r[0x14 + j]));
        let la = st(ma * dd);
        let lb = st(mb * dd);
        let aa = st(ld(a.inv_inertia_and_mass[j]) * ld(pa));
        let ab = st(ld(pb) * ld(b.inv_inertia_and_mass[j]));
        let lin = st(ld(lb) + ld(la));
        let ang = st(ld(ab) + ld(aa));
        ld(st(ld(lin) + ld(ang)))
    });
    let c = st((tot[0] + tot[1]) + tot[2]);
    let f = st(vmf / (ld(k0) * ld(k1) - ld(c) * ld(c)));
    r[0xB] = st(ld(f) * ld(k1));
    r[0x17] = st(ld(f) * ld(k0));
    let inv01 = st(-ld(c) * ld(f));
    let max_impulse = st(ld(q.friction_max_factor) * ld(base));
    r[0x18] = inv01;
    r[0x19] = max_impulse;
    r[0] = tag(r[0], 0x15);
    let friction = |r: &[f32; 35]| {
        let mut row = [0.0f32; 26];
        row.copy_from_slice(&r[..26]);
        SchemaRecord::Friction { row, manager }
    };
    if atom.points.len() <= 1 {
        schema.push(friction(&r));
        return;
    }
    if atom.info_flags & INFO_RADIUS_DIRTY != 0 {
        atom.info_data[0] = 0.0;
        for p in &atom.points {
            let d = [0, 1, 2].map(|k| ld(st(ld(p.position[k]) - ld(centre[k]))));
            let r2 = st((d[1] * d[1] + d[0] * d[0]) + d[2] * d[2]);
            let rt = st(ld(r2).sqrt());
            atom.info_data[0] = st(ld(rt) + ld(atom.info_data[0]));
        }
        let radius = st(ld(inv_n) * ld(atom.info_data[0]));
        atom.info_data[0] = radius;
        // `fcomp; test ah, 5; jnp` (`0xA21F36`): a radius under 1e-6 leaves the 0x15 record.
        if radius < MIN_ROLLING_RADIUS {
            schema.push(friction(&r));
            return;
        }
        atom.info_flags &= !INFO_RADIUS_DIRTY;
    }
    let inv_r = st(1.0 / ld(atom.info_data[0]));
    let ar = a.rotate([nf[0], nf[1], nf[2]]);
    let br = b.rotate([-nf[0], -nf[1], -nf[2]]);
    r[0x18..0x1B].copy_from_slice(&ar);
    r[0x1C..0x1F].copy_from_slice(&br);
    let k2 = st(ld(effective_mass_sum(a, b, &ar, &br, false)) + EPS);
    r[0x1B] = st(ld(st(vmf / ld(k2))) * ld(inv_r));
    r[0x1F] = st(ld(atom.info_data[6]) * ld(q.friction_rhs_factor));
    r[0x20] = inv01;
    r[0x21] = max_impulse;
    r[0x22] = atom.info_data[0];
    r[0] = tag(r[0], 0x16);
    schema.push(SchemaRecord::Rolling { row: r, manager });
}

/// An x87 compare's "not greater": a ≤ b, or the pair unordered (a NaN either side).
pub(crate) fn not_greater<T: PartialOrd>(a: T, b: T) -> bool {
    !matches!(a.partial_cmp(&b), Some(std::cmp::Ordering::Greater))
}

/// An x87 compare's "not less": a ≥ b, or the pair unordered.
fn not_less<T: PartialOrd>(a: T, b: T) -> bool {
    !matches!(a.partial_cmp(&b), Some(std::cmp::Ordering::Less))
}

/// f32(1/f32(√x)) through `_CIsqrt` (`0x9EE730`): `call; fstp; fld; fld1; fdivrp`.
fn inverse_sqrt(x: f32) -> f32 {
    st(1.0 / ld(st(ld(x).sqrt())))
}

/// Two accumulators at once; a row never joins an accumulator to itself.
fn pair_mut(acc: &mut [Accumulator], a: usize, b: usize) -> (&mut Accumulator, &mut Accumulator) {
    assert_ne!(a, b, "a constraint row joins accumulator {a} to itself");
    if a < b {
        let (l, r) = acc.split_at_mut(b);
        (&mut l[a], &mut r[0])
    } else {
        let (l, r) = acc.split_at_mut(a);
        (&mut r[0], &mut l[b])
    }
}

/// rhs − Jv of one row (`0xA30AD4`–`0xA30C18`): per lane dl = f32(linA − linB), aA = f32(angA·row.angA),
/// aB = f32(angB·row.angB), dl = f32(row.lin·dl), s = f32(f32(aB + aA) + dl); Jv = f32((s_y + s_x) +
/// s_z). `lin` is `None` for the rolling row, which has no linear part.
#[inline(always)]
fn row_delta(a: &Accumulator, b: &Accumulator, lin: Option<&[f32]>, rhs: f32, ang_a: &[f32], ang_b: &[f32]) -> f32 {
    let s = [0, 1, 2].map(|j| {
        let aa = st(ld(a.angular_velocity[j]) * ld(ang_a[j]));
        let ab = st(ld(b.angular_velocity[j]) * ld(ang_b[j]));
        let s = st(ld(ab) + ld(aa));
        match lin {
            Some(lin) => {
                let dl = st(ld(a.linear_velocity[j]) - ld(b.linear_velocity[j]));
                let dl = st(ld(lin[j]) * ld(dl));
                ld(st(ld(s) + ld(dl)))
            }
            None => ld(s),
        }
    });
    let jv = st((s[1] + s[0]) + s[2]);
    st(ld(rhs) - ld(jv))
}

/// One row's impulse λ on both accumulators (`0xA30C2D`–`0xA30DED`): tA = f32(λ·invI_A), mA =
/// f32(invMassA·λ) (B likewise), the linear parts f32(lin·m) added to A and taken from B, then
/// f32(tA·angA) and f32(tB·angB) added to the angular velocities.
#[inline(always)]
fn apply_row(a: &mut Accumulator, b: &mut Accumulator, lin: &[f32], ang_a: &[f32], ang_b: &[f32], lambda: f32) {
    let l = ld(lambda);
    let ta = [0, 1, 2].map(|j| st(l * ld(a.inv_inertia_and_mass[j])));
    let ma = ld(st(ld(a.inv_inertia_and_mass[3]) * l));
    let tb = [0, 1, 2].map(|j| st(l * ld(b.inv_inertia_and_mass[j])));
    let mb = ld(st(ld(b.inv_inertia_and_mass[3]) * l));
    for (v, &n) in a.linear_velocity.iter_mut().zip(lin).take(3) {
        let pa = st(ld(n) * ma);
        *v = st(ld(*v) + ld(pa));
    }
    for (v, &n) in b.linear_velocity.iter_mut().zip(lin).take(3) {
        let pb = st(ld(n) * mb);
        *v = st(ld(*v) - ld(pb));
    }
    for j in 0..3 {
        let t = st(ld(ta[j]) * ld(ang_a[j]));
        a.angular_velocity[j] = st(ld(t) + ld(a.angular_velocity[j]));
        let t = st(ld(tb[j]) * ld(ang_b[j]));
        b.angular_velocity[j] = st(ld(b.angular_velocity[j]) + ld(t));
    }
}

/// An angular row's impulse λ on both accumulators (`0xA32B02`–`0xA32BFD`, `0xA330CB`–`0xA331CC`): the angular half
/// of [`apply_row`].
fn apply_angular(a: &mut Accumulator, b: &mut Accumulator, ang_a: &[f32], ang_b: &[f32], lambda: f32) {
    for (acc, ang) in [(a, ang_a), (b, ang_b)] {
        for j in 0..3 {
            let t = st(ld(st(ld(acc.inv_inertia_and_mass[j]) * ld(lambda))) * ld(ang[j]));
            acc.angular_velocity[j] = st(ld(t) + ld(acc.angular_velocity[j]));
        }
    }
}

/// What a limit or motor row measures (`0xA32800`–`0xA32AC5`, `0xA32DB5`–`0xA33070`), with ω the accumulators' angular
/// velocities and s their running sums: the sum over the lanes of f32(f32(f32(tau·f)·J·s) + f32(damping·J·(ω − s))),
/// f the lane's 1/integrateVelocityFactor.
fn blended_velocity(si: &SolverInfo, a: &Accumulator, b: &Accumulator, ang_a: &[f32], ang_b: &[f32], tau: f32, damping: f32) -> f32 {
    let (sa, sb) = (a.sum_angular_velocity(), b.sum_angular_velocity());
    let t = ld(st(ld(tau) * ld(si.inv_integrate_velocity_factor[0])));
    let lanes = [0, 1, 2].map(|j| {
        let pa = st(ld(st(ld(a.angular_velocity[j]) - ld(sa[j]))) * ld(ang_a[j]));
        let pb = st(ld(st(ld(b.angular_velocity[j]) - ld(sb[j]))) * ld(ang_b[j]));
        let velocity = st(ld(pb) + ld(pa));
        let sum = st(ld(st(ld(sb[j]) * ld(ang_b[j]))) + ld(st(ld(sa[j]) * ld(ang_a[j]))));
        ld(st(ld(st(ld(sum) * t)) + ld(st(ld(damping) * ld(velocity)))))
    });
    st((lanes[0] + lanes[1]) + lanes[2])
}

/// What a linear motor row measures (`0xA347E0`–`0xA34CB4`): [`blended_velocity`] with each lane's linear part added,
/// the line's direction `n` dotted with the two bodies' velocity difference: the sum over the lanes of
/// f32(f32((n·(ΣvA − ΣvB) + Jang·s)·f32(tau·f)) + f32(damping·(n·((vA − ΣvA) − (vB − ΣvB)) + Jang·(ω − s)))).
fn blended_linear_velocity(si: &SolverInfo, a: &Accumulator, b: &Accumulator, row: &[f32; 17]) -> f32 {
    let (lin, ang_a, ang_b, tau, damping) = (&row[0..3], &row[4..7], &row[8..11], row[15], row[16]);
    let (sa, sb) = (a.sum_angular_velocity(), b.sum_angular_velocity());
    let t = ld(st(ld(tau) * ld(si.inv_integrate_velocity_factor[0])));
    let lanes = [0, 1, 2].map(|j| {
        let dl_a = st(ld(a.linear_velocity[j]) - ld(a.sum_linear_velocity[j]));
        let dl_b = st(ld(b.linear_velocity[j]) - ld(b.sum_linear_velocity[j]));
        let relative = st(ld(st(ld(dl_a) - ld(dl_b))) * ld(lin[j]));
        let pa = st(ld(st(ld(a.angular_velocity[j]) - ld(sa[j]))) * ld(ang_a[j]));
        let pb = st(ld(st(ld(b.angular_velocity[j]) - ld(sb[j]))) * ld(ang_b[j]));
        let velocity = st(ld(st(ld(pb) + ld(pa))) + ld(relative));
        let moved = st(ld(st(ld(a.sum_linear_velocity[j]) - ld(b.sum_linear_velocity[j]))) * ld(lin[j]));
        let turned = st(ld(st(ld(sb[j]) * ld(ang_b[j]))) + ld(st(ld(sa[j]) * ld(ang_a[j]))));
        let sum = st(ld(turned) + ld(moved));
        ld(st(ld(st(ld(sum) * t)) + ld(st(ld(damping) * ld(velocity)))))
    });
    st((lanes[0] + lanes[1]) + lanes[2])
}

/// `elem = f32(λ + elem)`.
#[inline(always)]
fn accumulate(elem: &mut f32, lambda: f32) {
    *elem = st(ld(lambda) + ld(*elem));
}

/// `FUN_00A2F840(si, schemas, accumulators, elemTemp)`, the solver, for the contact opcodes.
///
/// Its first act is the Havok keycode check `FUN_00A3EA60(0)` (`0xA2F84C`); for this exe's key
/// (`0x59FDC5DA` against the string at `0xBA8848`, table entry 1) it passes every time, so the solver
/// always returns 1 and the island step always exports and integrates.
///
/// The prologue zeroes every accumulator's `+0x40`..`+0x5C` and adds the gravity per substep to the
/// dynamic ones' linear velocity (x, y, z, w, each one f32 add). Then numSteps iterations, each one
/// walk of the stream per microstep (at least one) and the accumulator pass
/// ([`integrate_accumulator`]). elemTemp is walked from its start every walk, so the impulses sum over
/// all iterations; the scales of the friction records hold the last walk's.
pub fn solve(si: &SolverInfo, step: &Step, schema: &[SchemaRecord], acc: &mut [Accumulator], elem: &mut [f32]) {
    let g = step.global_accel_per_substep;
    for a in acc.iter_mut() {
        a.sum_linear_velocity = [0.0; 4];
        a.rotation[0] = [0.0; 4];
        if let AccumulatorKind::Dynamic { .. } = a.kind {
            for (v, gk) in a.linear_velocity.iter_mut().zip(g).take(3) {
                *v = st(ld(*v) + ld(gk));
            }
            a.linear_velocity[3] = st(ld(g[3]) + ld(a.linear_velocity[3]));
        }
    }
    let inv_ivf = st(ld(si.inv_num_steps) * ld(si.inv_integrate_velocity_factor[0]));
    for iter in 0..si.num_steps {
        let mut micro = si.num_micro_steps;
        let mut first_micro = 1.0;
        loop {
            walk(si, schema, acc, elem, first_micro);
            first_micro = 0.0;
            micro -= 1;
            if micro <= 0 {
                break;
            }
        }
        let last = iter == si.num_steps - 1;
        for a in acc.iter_mut() {
            integrate_accumulator(si, a, g, last, inv_ivf);
        }
    }
}

/// A joint's row of the walk on its two accumulators, `elem` from the row's elemTemp. Out of [`walk`], whose contact rows
/// every world runs.
#[inline(never)]
fn joint_row(si: &SolverInfo, record: &SchemaRecord, a: &mut Accumulator, b: &mut Accumulator, elem: &mut [f32], first_micro: f32) {
    match record {
        // `0xA33426`: the contact row without its sign test.
        SchemaRecord::Ball(r) => {
            let delta = row_delta(a, b, Some(&r[0..3]), r[3], &r[4..7], &r[8..11]);
            let lambda = st(ld(delta) * ld(r[7]));
            apply_row(a, b, &r[0..3], &r[4..7], &r[8..11], lambda);
            accumulate(&mut elem[0], lambda);
        }
        // `0xA33214`.
        SchemaRecord::Angular(r) => {
            let lambda = st(ld(row_delta(a, b, None, r[7], &r[0..3], &r[4..7])) * ld(r[3]));
            apply_angular(a, b, &r[0..3], &r[4..7], lambda);
            accumulate(&mut elem[0], lambda);
        }
        // `0xA327F3`: the part of the correction past the lower bound when that is positive (`fcom; test ah, 0x41`,
        // `0xA32AE2`), else the part past the upper one when that is negative (`test ah, 5`, `0xA32C16`); between
        // the bounds, or unordered, nothing.
        SchemaRecord::AngularLimit(r) => {
            let v = blended_velocity(si, a, b, &r[0..3], &r[4..7], r[10], si.damping);
            let c = st(ld(r[10]) * ld(r[7]) - ld(v));
            let low = st(ld(c) - ld(r[8]));
            let past = if low > 0.0 { low } else { st(ld(c) - ld(r[9])) };
            if low > 0.0 || past < 0.0 {
                let lambda = st(ld(past) * ld(r[3]));
                apply_angular(a, b, &r[0..3], &r[4..7], lambda);
                accumulate(&mut elem[0], lambda);
            }
        }
        // `0xA32593`: the impulse scaled to the most the friction gives, the scale kept for the export.
        SchemaRecord::AngularFriction(r) => {
            let mut lambda = st(ld(row_delta(a, b, None, r[7], &r[0..3], &r[4..7])) * ld(r[3]));
            elem[1] = 1.0;
            if r[8] < lambda.abs() {
                let s = st(ld(r[8]) / ld(lambda.abs()));
                lambda = st(ld(lambda) * ld(s));
                elem[1] = s;
            }
            apply_angular(a, b, &r[0..3], &r[4..7], lambda);
            accumulate(&mut elem[0], lambda);
        }
        // `0xA32D78`: the target moves on by the target velocity each iteration; the impulse is held between the
        // bounds, its scale kept for the export.
        SchemaRecord::AngularMotor(r) => {
            elem[2] = st(ld(r[10]) * ld(first_micro) + ld(elem[2]));
            let v = blended_velocity(si, a, b, &r[0..3], &r[4..7], r[11], r[12]);
            let goal = st(ld(elem[2]) + ld(r[7]));
            let mut lambda = st(ld(st(ld(r[11]) * ld(goal) - ld(v))) * ld(r[3]));
            elem[1] = 1.0;
            if r[8] < lambda {
                elem[1] = st(ld(r[8]) / ld(lambda));
                lambda = r[8];
            } else if r[9] > lambda {
                elem[1] = st(ld(r[9]) / ld(lambda));
                lambda = r[9];
            }
            apply_angular(a, b, &r[0..3], &r[4..7], lambda);
            accumulate(&mut elem[0], lambda);
        }
        // `0xA3423F`: the gap's correction past the lower bound when that is positive, and then the part past the upper
        // one when that is negative, both from the one correction measured before either (the lower bound's path jumps
        // back into the upper's test, `0xA34580`); between the bounds, or unordered, nothing.
        SchemaRecord::LinearLimit(r) => {
            let c = row_delta(a, b, Some(&r[0..3]), r[3], &r[4..7], &r[8..11]);
            let mut push = |past: f32| {
                let lambda = st(ld(past) * ld(r[7]));
                apply_row(a, b, &r[0..3], &r[4..7], &r[8..11], lambda);
                accumulate(&mut elem[0], lambda);
            };
            let low = st(ld(c) - ld(r[12]));
            if low > 0.0 {
                push(low);
            }
            let high = st(ld(c) - ld(r[13]));
            if high < 0.0 {
                push(high);
            }
        }
        // `0xA33E87`: as the angular friction, with the linear part.
        SchemaRecord::LinearFriction(r) => {
            let mut lambda = st(ld(row_delta(a, b, Some(&r[0..3]), r[3], &r[4..7], &r[8..11])) * ld(r[7]));
            elem[1] = 1.0;
            if r[12] < lambda.abs() {
                let s = st(ld(r[12]) / ld(lambda.abs()));
                lambda = st(ld(lambda) * ld(s));
                elem[1] = s;
            }
            apply_row(a, b, &r[0..3], &r[4..7], &r[8..11], lambda);
            accumulate(&mut elem[0], lambda);
        }
        // `0xA347B0`: as the angular motor, with the linear part.
        SchemaRecord::LinearMotor(r) => {
            elem[2] = st(ld(r[14]) * ld(first_micro) + ld(elem[2]));
            let v = blended_linear_velocity(si, a, b, r);
            let goal = st(ld(elem[2]) + ld(r[3]));
            let mut lambda = st(ld(st(ld(r[15]) * ld(goal) - ld(v))) * ld(r[7]));
            elem[1] = 1.0;
            if r[12] < lambda {
                elem[1] = st(ld(r[12]) / ld(lambda));
                lambda = r[12];
            } else if r[13] > lambda {
                elem[1] = st(ld(r[13]) / ld(lambda));
                lambda = r[13];
            }
            apply_row(a, b, &r[0..3], &r[4..7], &r[8..11], lambda);
            accumulate(&mut elem[0], lambda);
        }
        _ => {}
    }
}

/// One walk of the schema stream; `first_micro` (`[S+0x16C]`) is 1 on an iteration's first microstep and 0 on the
/// rest, the factor of a motor's target velocity.
fn walk(si: &SolverInfo, schema: &[SchemaRecord], acc: &mut [Accumulator], elem: &mut [f32], first_micro: f32) {
    let (mut ia, mut ib) = (usize::MAX, usize::MAX);
    let mut e = 0;
    for record in schema {
        match record {
            SchemaRecord::Header { acc_a, acc_b, .. } | SchemaRecord::ModifierHeader { acc_a, acc_b, .. } | SchemaRecord::JointHeader { acc_a, acc_b, .. } => {
                (ia, ib) = (*acc_a, *acc_b);
            }
            SchemaRecord::Skip { .. } => {}
            SchemaRecord::InvMasses { a, b } => {
                acc[ia].inv_inertia_and_mass = *a;
                acc[ib].inv_inertia_and_mass = *b;
            }
            SchemaRecord::Single { opcode, row } => {
                let (a, b) = pair_mut(acc, ia, ib);
                let delta = row_delta(a, b, Some(&row[0..3]), row[3], &row[4..7], &row[8..11]);
                // `fcom delta, 0; test ah, 5; jnp skip` (`0xA30C1C`): skipped only when delta < 0.
                if not_less(delta, 0.0) {
                    let mut lambda = st(ld(delta) * ld(row[7]));
                    if *opcode == 0x11 {
                        // `0xA30F83`–`0xA30FB7`: clamped when max < f32(e0 + λ), ordered.
                        let (max, e0) = (row[11], elem[e]);
                        let s = st(ld(e0) + ld(lambda));
                        if max < s {
                            lambda = st(ld(max) - ld(e0));
                        }
                    }
                    apply_row(a, b, &row[0..3], &row[4..7], &row[8..11], lambda);
                    accumulate(&mut elem[e], lambda);
                }
            }
            SchemaRecord::Pair(r) => {
                let (a, b) = pair_mut(acc, ia, ib);
                let d0 = row_delta(a, b, Some(&r[0..3]), r[3], &r[4..7], &r[8..11]);
                let d1 = row_delta(a, b, Some(&r[0xC..0xF]), r[0xF], &r[0x10..0x13], &r[0x14..0x17]);
                let l0 = st(ld(r[0xB]) * ld(d0) + ld(d1) * ld(r[0x18]));
                let l1 = st(ld(r[0x17]) * ld(d1) + ld(d0) * ld(r[0x18]));
                let row0 = |a: &mut Accumulator, b: &mut Accumulator, l: f32| apply_row(a, b, &r[0..3], &r[4..7], &r[8..11], l);
                let row1 = |a: &mut Accumulator, b: &mut Accumulator, l: f32| apply_row(a, b, &r[0xC..0xF], &r[0x10..0x13], &r[0x14..0x17], l);
                let mut only0 = false;
                // `0xA2FCC9`, `0xA2FCDC`: both rows when l0 > 0 and l1 > 0 (ordered).
                if l0 > 0.0 {
                    if l1 > 0.0 {
                        row0(a, b, l0);
                        accumulate(&mut elem[e], l0);
                        row1(a, b, l1);
                        accumulate(&mut elem[e + 1], l1);
                    } else {
                        only0 = true;
                    }
                } else {
                    let l1s = st(ld(d1) * ld(r[0x13]));
                    // `test ah, 0x41; jp` (`0xA30089`): row 1 alone when l1s > 0 or NaN.
                    if l1s > 0.0 || l1s.is_nan() {
                        row1(a, b, l1s);
                        accumulate(&mut elem[e + 1], l1s);
                    } else {
                        only0 = true;
                    }
                }
                if only0 {
                    let l0s = st(ld(d0) * ld(r[7]));
                    if l0s > 0.0 {
                        row0(a, b, l0s);
                        accumulate(&mut elem[e], l0s);
                    }
                }
            }
            SchemaRecord::Friction { row: r, .. } => {
                let (a, b) = pair_mut(acc, ia, ib);
                let d0 = row_delta(a, b, Some(&r[0..3]), r[3], &r[4..7], &r[8..11]);
                let d1 = row_delta(a, b, Some(&r[0xC..0xF]), r[0xF], &r[0x10..0x13], &r[0x14..0x17]);
                let max = r[0x19];
                let mx2 = st(ld(max) * ld(max));
                let mut l0 = st(ld(r[0xB]) * ld(d0) + ld(d1) * ld(r[0x18]));
                let mut l1 = st(ld(d1) * ld(r[0x17]) + ld(d0) * ld(r[0x18]));
                let s = st(ld(l1) * ld(l1) + ld(l0) * ld(l0));
                // `fcom; test ah, 5; jp` (`0xA3217F`): scaled only when mx2 < S, ordered.
                if mx2 < s {
                    let sc = st(ld(st(ld(mx2) / ld(s))).sqrt());
                    l0 = st(ld(sc) * ld(l0));
                    l1 = st(ld(sc) * ld(l1));
                    elem[e + 2] = sc;
                } else {
                    elem[e + 2] = 1.0;
                }
                apply_row(a, b, &r[0..3], &r[4..7], &r[8..11], l0);
                accumulate(&mut elem[e], l0);
                apply_row(a, b, &r[0xC..0xF], &r[0x10..0x13], &r[0x14..0x17], l1);
                accumulate(&mut elem[e + 1], l1);
            }
            SchemaRecord::Rolling { row: r, .. } => {
                let (a, b) = pair_mut(acc, ia, ib);
                let d0 = row_delta(a, b, Some(&r[0..3]), r[3], &r[4..7], &r[8..11]);
                let d1 = row_delta(a, b, Some(&r[0xC..0xF]), r[0xF], &r[0x10..0x13], &r[0x14..0x17]);
                let d2 = row_delta(a, b, None, r[0x1F], &r[0x18..0x1B], &r[0x1C..0x1F]);
                let mut l2 = st(ld(r[0x1B]) * ld(d2));
                let mut l0 = st(ld(r[0xB]) * ld(d0) + ld(d1) * ld(r[0x20]));
                let mut l1 = st(ld(d1) * ld(r[0x17]) + ld(d0) * ld(r[0x20]));
                let s = st((ld(l0) * ld(l0) + ld(l1) * ld(l1)) + ld(l2) * ld(l2));
                let max = r[0x21];
                let mx2 = st(ld(max) * ld(max));
                // `fcomp; test ah, 5; jp` (`0xA3195D`): scaled only when mx2 < S, ordered.
                if mx2 < s {
                    let inv = st(1.0 / ld(st(ld(s).sqrt())));
                    let sc = st(ld(inv) * ld(max));
                    l0 = st(ld(l0) * ld(sc));
                    l1 = st(ld(sc) * ld(l1));
                    l2 = st(ld(l2) * ld(sc));
                    elem[e + 3] = sc;
                } else {
                    elem[e + 3] = 1.0;
                }
                let p2 = st(ld(r[0x22]) * ld(l2));
                apply_row(a, b, &r[0..3], &r[4..7], &r[8..11], l0);
                accumulate(&mut elem[e], l0);
                apply_row(a, b, &r[0xC..0xF], &r[0x10..0x13], &r[0x14..0x17], l1);
                accumulate(&mut elem[e + 1], l1);
                for j in 0..3 {
                    let ua = st(ld(r[0x18 + j]) * ld(st(ld(p2) * ld(a.inv_inertia_and_mass[j]))));
                    let ub = st(ld(st(ld(p2) * ld(b.inv_inertia_and_mass[j]))) * ld(r[0x1C + j]));
                    a.angular_velocity[j] = st(ld(ua) + ld(a.angular_velocity[j]));
                    b.angular_velocity[j] = st(ld(ub) + ld(b.angular_velocity[j]));
                }
                accumulate(&mut elem[e + 2], p2);
            }
            SchemaRecord::Ball(_)
            | SchemaRecord::Angular(_)
            | SchemaRecord::AngularLimit(_)
            | SchemaRecord::AngularFriction(_)
            | SchemaRecord::AngularMotor(_)
            | SchemaRecord::LinearLimit(_)
            | SchemaRecord::LinearFriction(_)
            | SchemaRecord::LinearMotor(_) => {
                let (a, b) = pair_mut(acc, ia, ib);
                joint_row(si, record, a, b, &mut elem[e..], first_micro);
            }
            // `0xA353B3`: the chain's own solve over its own accumulators.
            SchemaRecord::BallSocketChain(c) => solve_chain(si, c, acc, &mut elem[e..]),
        }
        e += record.elem_temps();
    }
}

/// The accumulator pass after each iteration (`0xA3547E`, jump table `0xA36364`).
///
/// A dynamic accumulator first gets the slow-body reduction of its deactivation class record
/// r = si+0x64+0x1C·class: m_j = f32(r1·|ω_j| + f32(|v_j|·r0)) (computed before the reset below and not
/// again); a lane x, y or z at or past 1e6 in size, or NaN, resets both velocities to (1, 0, 0, 0);
/// when m_x, m_y, m_z ≤ si.one (ordered), both velocities are zeroed if they are also ≤ r3, else
/// scaled by r2 on all four lanes. Then, as for the fixed accumulator (with g = 0, `0xB132F0`), the
/// blend on four lanes: dl = f32(v − Σv), Σv = f32(f·dl + Σv) with f = si+0x30; on the last iteration
/// Σv = f32(invIVF·Σv) and v = dl, otherwise v = f32(f32(Σv + dl) + g) (ω the same without g).
fn integrate_accumulator(si: &SolverInfo, a: &mut Accumulator, g: [f32; 4], last: bool, inv_ivf: f32) {
    let g = match a.kind {
        AccumulatorKind::Dynamic { deactivation_class } => {
            let class = si.deactivation_classes.get(usize::from(deactivation_class)).unwrap_or_else(|| {
                panic!("FUN_00A2F840: deactivation class {deactivation_class} is past the world's {} records", si.deactivation_classes.len())
            });
            let [r0, r1, r2, r3] = class.slow_velocity;
            let m = [0, 1, 2, 3].map(|j| {
                let t = st(ld(a.linear_velocity[j].abs()) * ld(r0));
                st(ld(r1) * ld(a.angular_velocity[j].abs()) + ld(t))
            });
            let ok = |x: f32| ld(x.abs()) < VELOCITY_BOUND && !x.is_nan();
            if !(0..3).all(|j| ok(a.linear_velocity[j]) && ok(a.angular_velocity[j])) {
                a.linear_velocity = IDENTITY_ROWS[0];
                a.angular_velocity = IDENTITY_ROWS[0];
            }
            if (0..3).all(|j| m[j] <= si.one) {
                if (0..3).all(|j| m[j] <= r3) {
                    a.linear_velocity = [0.0; 4];
                    a.angular_velocity = [0.0; 4];
                } else {
                    a.angular_velocity = a.angular_velocity.map(|w| st(ld(r2) * ld(w)));
                    a.linear_velocity = a.linear_velocity.map(|v| st(ld(r2) * ld(v)));
                }
            }
            g
        }
        AccumulatorKind::Fixed => [0.0; 4],
    };
    let f = ld(si.integrate_velocity_factor[0]);
    let dl = [0, 1, 2, 3].map(|j| st(ld(a.linear_velocity[j]) - ld(a.sum_linear_velocity[j])));
    let da = [0, 1, 2, 3].map(|j| st(ld(a.angular_velocity[j]) - ld(a.rotation[0][j])));
    for j in 0..4 {
        a.sum_linear_velocity[j] = st(f * ld(dl[j]) + ld(a.sum_linear_velocity[j]));
        a.rotation[0][j] = st(f * ld(da[j]) + ld(a.rotation[0][j]));
    }
    if last {
        for j in 0..4 {
            a.sum_linear_velocity[j] = st(ld(inv_ivf) * ld(a.sum_linear_velocity[j]));
            a.rotation[0][j] = st(ld(inv_ivf) * ld(a.rotation[0][j]));
        }
        a.linear_velocity = dl;
        a.angular_velocity = da;
    } else {
        for j in 0..4 {
            a.linear_velocity[j] = st(ld(st(ld(a.sum_linear_velocity[j]) + ld(dl[j]))) + ld(g[j]));
            a.angular_velocity[j] = st(ld(a.rotation[0][j]) + ld(da[j]));
        }
    }
}

/// Jsum of a row in the export (`0xA3D2CF`–`0xA3D41C`): the row's Jacobian dotted with the final sums:
/// per lane dl = f32(ΣvA − ΣvB), pa = f32(a·ΣωA), pb = f32(b·ΣωB), t = f32(f32(lin·dl) + f32(pb + pa)) (the
/// rolling row t = f32(pb + pa)); Jsum = f32((t_y + t_x) + t_z).
pub(crate) fn jsum(a: &Accumulator, b: &Accumulator, lin: Option<&[f32]>, ang_a: &[f32], ang_b: &[f32]) -> f32 {
    let (sa, sb) = (a.sum_angular_velocity(), b.sum_angular_velocity());
    let t = [0, 1, 2].map(|k| {
        let pa = st(ld(ang_a[k]) * ld(sa[k]));
        let pb = st(ld(ang_b[k]) * ld(sb[k]));
        let s = st(ld(pb) + ld(pa));
        match lin {
            Some(lin) => {
                let dl = st(ld(a.sum_linear_velocity[k]) - ld(b.sum_linear_velocity[k]));
                let pl = st(ld(lin[k]) * ld(dl));
                ld(st(ld(pl) + ld(s)))
            }
            None => ld(s),
        }
    });
    st((t[1] + t[0]) + t[2])
}

/// f32(f32(rhs·k) − f32(Jsum·T4)).
fn row_memory(rhs: f32, k: f32, jsum: f32, t4: f32) -> f32 {
    st(ld(st(ld(rhs) * ld(k))) - ld(st(ld(jsum) * ld(t4))))
}

/// f32(rhs·dt − Jsum·T4) of a joint's angular row (`r`: [0..3] angA, [4..7] angB), the two products unrounded
/// (`0xA3D6AB`–`0xA3D6D4`, `0xA3D7C2`–`0xA3D7EB`).
fn angular_memory(a: &Accumulator, b: &Accumulator, r: &[f32], rhs: f32, dt: f64, t4: f32) -> f32 {
    st(ld(rhs) * dt - ld(jsum(a, b, None, &r[0..3], &r[4..7])) * ld(t4))
}

/// A joint's row of the export: its impulse and its position memory (dt, kN and T4 as [`export`] has them).
#[inline(never)]
fn joint_result(record: &SchemaRecord, a: &Accumulator, b: &Accumulator, elem: &[f32], (dt, kn, t4): (f64, f32, f32)) -> (f32, f32) {
    let memory = match record {
        SchemaRecord::Ball(r) => row_memory(r[3], kn, jsum(a, b, Some(&r[0..3]), &r[4..7], &r[8..11]), t4),
        SchemaRecord::Angular([r @ ..]) | SchemaRecord::AngularLimit([r @ .., _, _, _]) => angular_memory(a, b, r, r[7], dt, t4),
        SchemaRecord::AngularFriction(r) => st(ld(angular_memory(a, b, r, r[7], dt, t4)) * ld(elem[1])),
        SchemaRecord::AngularMotor(r) => {
            let rhs = st(ld(elem[2]) + ld(r[7]));
            st(ld(angular_memory(a, b, r, rhs, dt, t4)) * ld(elem[1]))
        }
        // `0xA3D2BB`: the ball-and-socket row's.
        SchemaRecord::LinearLimit(r) => row_memory(r[3], kn, jsum(a, b, Some(&r[0..3]), &r[4..7], &r[8..11]), t4),
        // `0xA3D462`.
        SchemaRecord::LinearFriction(r) => st(ld(row_memory(r[3], kn, jsum(a, b, Some(&r[0..3]), &r[4..7], &r[8..11]), t4)) * ld(elem[1])),
        // `0xA3D445`: the rhs moved by the target the row walked (the exe writes it back into the record, which
        // nothing reads again).
        SchemaRecord::LinearMotor(r) => {
            let rhs = st(ld(elem[2]) + ld(r[3]));
            st(ld(row_memory(rhs, kn, jsum(a, b, Some(&r[0..3]), &r[4..7], &r[8..11]), t4)) * ld(elem[1]))
        }
        _ => 0.0,
    };
    (elem[0], memory)
}

/// The constraints [`export`] writes its results into: the contact managers' atoms, the joints' and the chains'
/// runtimes.
pub struct ExportTargets<'a> {
    pub managers: &'a mut Slab<ContactManager>,
    pub joints: &'a mut Slab<Joint>,
    pub chains: &'a mut Slab<ChainInstance>,
}

/// `FUN_00A3CE20(si, elemTemp, schemas, accumulators)`, the export (through the thunk `0xA3EA20`):
/// each contact row's impulse = its elemTemp sum and solverData = f32(f32(rhs·kN) − f32(Jsum·T4)),
/// with kN = f32(dampDivTau·dt), T4 = f32(numSteps·dt) (`0xA3CE2F`–`0xA3CE89`); each friction record's
/// results at its atom's info.data[1..] = (λ0, s·f32(rhs0·kF − Jsum0·T4), λ1, s·…, λroll,
/// s·f32(s·f32(rhs2·kF − Jsum2·T4))) with kF = f32(dampDivFrictionTau·dt) and s the last walk's scale
/// (the rolling difference unrounded until its store, `0xA3E023`–`0xA3E04A`). A 0x11 row whose
/// f32(max·0.99) is under its impulse is a breach (`0xA3D266`–`0xA3D2B9`). The mass changer's records (solver
/// opcode 0x17) export nothing (`0xA3CF24`).
///
/// A joint's rows write a pair each into its runtime, one after the other from the header's `+8`: the impulse, and the
/// row's position memory f32(rhs·dt − Jsum·T4) (one store; angular rows, `0xA3D60A`, `0xA3D611`), times the scale of the
/// last walk for friction (`0xA3D708`) and the motor, whose rhs is first moved by the target it walked (`0xA3D6EB`),
/// or f32(f32(rhs·kN) − f32(Jsum·T4)) for a ball-and-socket row (`0xA3D2C4`).
pub fn export(si: &SolverInfo, step: &Step, elem: &[f32], schema: &[SchemaRecord], acc: &[Accumulator], targets: ExportTargets<'_>) -> Vec<ImpulseLimitBreach> {
    let ExportTargets { managers, joints, chains } = targets;
    let dt = ld(step.substep_delta_time);
    let kn = st(ld(si.damp_div_tau) * dt);
    let kf = st(ld(si.damp_div_friction_tau) * dt);
    let t4 = st(f64::from(si.num_steps) * dt);
    let mut breaches = Vec::new();
    // The header's `+8` properties: `None` after a mass changer's header, whose `+8` is 0.
    let (mut ia, mut ib, mut props_of, mut point) = (usize::MAX, usize::MAX, None, 0usize);
    // A joint's header's `+8`: the joint, and the byte offset in its runtime of its next result.
    let (mut joint_of, mut result) = (usize::MAX, 0usize);
    let props_null = || -> usize { panic!("FUN_00A3CE20: a contact row after the mass changer's header (0xA1C030 with props 0) writes its properties through null") };
    let mut e = 0;
    for record in schema {
        match record {
            SchemaRecord::Header { acc_a, acc_b, manager: m } => {
                (ia, ib, props_of, point) = (*acc_a, *acc_b, Some(*m), 0);
            }
            SchemaRecord::ModifierHeader { acc_a, acc_b, .. } => {
                (ia, ib, props_of, point) = (*acc_a, *acc_b, None, 0);
            }
            SchemaRecord::InvMasses { .. } => {}
            SchemaRecord::JointHeader { acc_a, acc_b, joint } => {
                (ia, ib, joint_of, result) = (*acc_a, *acc_b, *joint, 0);
            }
            SchemaRecord::Skip { results } => result += 8 * results,
            SchemaRecord::Single { opcode, row } => {
                let manager = props_of.unwrap_or_else(props_null);
                if *opcode == 0x11 {
                    let t = st(ld(row[11]) * PAIR_COUPLING);
                    if t < elem[e] {
                        breaches.push(ImpulseLimitBreach { manager, point });
                    }
                }
                let (a, b) = (&acc[ia], &acc[ib]);
                let props = &mut managers[manager].atom.properties[point];
                props.impulse = elem[e];
                props.solver_data = row_memory(row[3], kn, jsum(a, b, Some(&row[0..3]), &row[4..7], &row[8..11]), t4);
                point += 1;
            }
            SchemaRecord::Pair(r) => {
                let manager = props_of.unwrap_or_else(props_null);
                let (a, b) = (&acc[ia], &acc[ib]);
                let j0 = jsum(a, b, Some(&r[0..3]), &r[4..7], &r[8..11]);
                let j1 = jsum(a, b, Some(&r[0xC..0xF]), &r[0x10..0x13], &r[0x14..0x17]);
                let props = &mut managers[manager].atom.properties;
                props[point].impulse = elem[e];
                props[point].solver_data = row_memory(r[3], kn, j0, t4);
                props[point + 1].impulse = elem[e + 1];
                props[point + 1].solver_data = row_memory(r[0xF], kn, j1, t4);
                point += 2;
            }
            SchemaRecord::Friction { row: r, manager: m } => {
                let (a, b) = (&acc[ia], &acc[ib]);
                let s = ld(elem[e + 2]);
                let v0 = row_memory(r[3], kf, jsum(a, b, Some(&r[0..3]), &r[4..7], &r[8..11]), t4);
                let v1 = row_memory(r[0xF], kf, jsum(a, b, Some(&r[0xC..0xF]), &r[0x10..0x13], &r[0x14..0x17]), t4);
                let x = &mut managers[*m].atom.info_data;
                x[1] = elem[e];
                x[2] = st(ld(v0) * s);
                x[3] = elem[e + 1];
                x[4] = st(s * ld(v1));
            }
            SchemaRecord::Rolling { row: r, manager: m } => {
                let (a, b) = (&acc[ia], &acc[ib]);
                let s = ld(elem[e + 3]);
                let v0 = row_memory(r[3], kf, jsum(a, b, Some(&r[0..3]), &r[4..7], &r[8..11]), t4);
                let v1 = row_memory(r[0xF], kf, jsum(a, b, Some(&r[0xC..0xF]), &r[0x10..0x13], &r[0x14..0x17]), t4);
                let j2 = jsum(a, b, None, &r[0x18..0x1B], &r[0x1C..0x1F]);
                let v2 = st(ld(r[0x1F]) * ld(kf) - ld(j2) * ld(t4));
                let u2 = st(ld(v2) * s);
                let x = &mut managers[*m].atom.info_data;
                x[1] = elem[e];
                x[2] = st(ld(v0) * s);
                x[3] = elem[e + 1];
                x[4] = st(ld(v1) * s);
                x[5] = elem[e + 2];
                x[6] = st(s * ld(u2));
            }
            SchemaRecord::Ball(_)
            | SchemaRecord::Angular(_)
            | SchemaRecord::AngularLimit(_)
            | SchemaRecord::AngularFriction(_)
            | SchemaRecord::AngularMotor(_)
            | SchemaRecord::LinearLimit(_)
            | SchemaRecord::LinearFriction(_)
            | SchemaRecord::LinearMotor(_) => {
                let (impulse, memory) = joint_result(record, &acc[ia], &acc[ib], &elem[e..], (dt, kn, t4));
                joints[joint_of].runtime.set_result(&mut result, impulse, memory);
            }
            SchemaRecord::BallSocketChain(c) => export_chain(c, acc, &elem[e..], step.substep_delta_time, t4, &mut chains[c.chain].runtime),
        }
        e += record.elem_temps();
    }
    breaches
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hkp::World;

    /// The step of the capture `20261103_new-game-first-mission-start` (psi `0x4263B9B8`, the game's
    /// step `0x3C88164F`), as `World::step_begin` reproduces it.
    fn captured_step() -> (World, Step) {
        let mut world = World { current_psi_time: f32::from_bits(0x4263_B9B8), ..World::default() };
        let step = world.step_begin(f32::from_bits(0x3C88_164F), &mut []);
        (world, step)
    }

    /// The gate of `FUN_008F4590`: the query input the capture holds at job `0x1ED45A00` `+0x80`
    /// (`0x1ED45A80`..`0x1ED45AC7`; job `+4` is the simulation `0x20007400`), from the captured solver
    /// info and step.
    #[test]
    fn the_query_input_reproduces_the_captured_job() {
        let (world, step) = captured_step();
        let q = QueryIn::new(&world.solver_info, &step);
        let got = [
            q.sub_delta_time,
            q.micro_sub_delta_time,
            q.sub_inv_delta_time,
            q.frame_delta_time,
            q.frame_inv_delta_time,
            q.inv_num_steps,
            q.friction_max_factor,
            q.rhs_factor,
            q.virt_mass_factor,
            q.friction_rhs_factor,
            q.tau,
            q.damping,
        ];
        let want = [0x3B88_1800, 0x3B88_1800, 0x4370_C674, 0x3C88_1800, 0x4270_C674, 0x3E80_0000, 0x3E80_0000, 0x4344_FF75, 0x3F8C_CCCD, 0x42C4_FF75, 0x3F66_6666, 0x3F8C_CCCD];
        assert_eq!(got.map(f32::to_bits), want);
    }

    /// A body of mass 1000 with the given inverse inertia, as a dynamic accumulator at `com` with the
    /// identity rotation.
    fn dynamic(com: [f32; 3], velocity: [f32; 3]) -> Accumulator {
        Accumulator {
            kind: AccumulatorKind::Dynamic { deactivation_class: 2 },
            matrix_is_identity: false,
            linear_velocity: [velocity[0], velocity[1], velocity[2], 0.0],
            angular_velocity: [0.0; 4],
            inv_inertia_and_mass: [2.0e-3, 4.0e-3, 2.0e-3, 1.0e-3],
            sum_linear_velocity: [com[0], com[1], com[2], 0.0],
            rotation: [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]],
        }
    }

    /// A manager whose atom holds the given points on the ground plane, properties as the allocator
    /// and setupProperties (μ byte 38) leave them, with `impulse` each.
    fn atom(points: &[[f32; 3]], impulse: f32) -> ContactManager {
        let mut m = ContactManager::new(1, 0, 1);
        for p in points {
            let id = m.allocate_contact_point(super::super::contact::ContactPoint { position: [p[0], p[1], p[2], 0.0], separating_normal: [0.0, 1.0, 0.0, -0.01] });
            let index = m.point_index(id);
            let props = &mut m.atom.properties[index];
            props.friction = 38;
            props.impulse = impulse;
            props.data_a = -0.01;
        }
        m
    }

    fn build(m: &mut ContactManager, acc: &[Accumulator]) -> Vec<SchemaRecord> {
        let (_, step) = captured_step();
        let q = QueryIn::new(&World::default().solver_info, &step);
        let mut schema = Vec::new();
        build_contact_jacobian(&mut m.atom, &q, (&acc[1], &acc[0]), (1, 0), 0, &mut schema);
        schema
    }

    /// The opcode tag: the first float plus FLT_EPSILON, its low byte the opcode; a 0x11 row is tagged
    /// twice, the first row of a pair once more (0x13), its second row not at all.
    #[test]
    fn rows_carry_their_tagged_opcode() {
        let n = 0.25f32;
        let once = tag(n, 0x0F);
        assert_eq!(once.to_bits(), ((n + f32::EPSILON).to_bits() & !0xFF) | 0x0F);
        assert_eq!(tag(once, 0x11).to_bits() & 0xFF, 0x11);
        let acc = [Accumulator::fixed(), dynamic([0.0, 0.5, 0.0], [0.0; 3])];
        let mut m = atom(&[[0.5, 0.0, 0.5], [-0.5, 0.0, 0.5], [0.0, 0.0, -0.5]], 0.0);
        let schema = build(&mut m, &acc);
        assert!(matches!(schema[0], SchemaRecord::Header { acc_a: 1, acc_b: 0, manager: 0 }));
        let SchemaRecord::Pair(p) = &schema[1] else { panic!("{:?}", schema[1]) };
        assert_eq!(p[0].to_bits(), tag(tag(0.0, 0x0F), 0x13).to_bits());
        assert_eq!(p[0xC].to_bits(), 0.0f32.to_bits());
        let SchemaRecord::Single { opcode: 0x0F, row } = &schema[2] else { panic!("{:?}", schema[2]) };
        assert_eq!(row[0].to_bits(), tag(0.0, 0x0F).to_bits());
        m.atom.properties[2].max_impulse = 100;
        let schema = build(&mut m, &acc);
        let SchemaRecord::Single { opcode: 0x11, row } = &schema[2] else { panic!("{:?}", schema[2]) };
        assert_eq!((row[0].to_bits(), row[11]), (tag(tag(0.0, 0x0F), 0x11).to_bits(), ufloat8::value(100)));
    }

    /// The Jacobian builder tests each body's identity byte on its own (`0xA20A9F` for A, `0xA20BDE`
    /// for B): an accumulator with the byte set keeps the raw cross product, one without it gets the
    /// product with its rows. The rows here are a permutation (v → (v.y, v.z, v.x)) on both bodies, so
    /// only the byte tells the two branches apart.
    #[test]
    fn the_identity_byte_skips_the_rotation_for_its_own_body() {
        let rows = [[0.0, 0.0, 1.0, 0.0], [1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0]];
        let body = |com: [f32; 3], identity: bool| Accumulator { rotation: rows, matrix_is_identity: identity, ..dynamic(com, [0.0; 3]) };
        // Point (2, 0, 3), normal +Y: r_A = (2, −0.5, 3) gives r_A × n = (−3, 0, 2); r_B = (1, 0, 2)
        // gives n × r_B = (2, 0, −1).
        let (xa, xb) = ([-3.0, 0.0, 2.0], [2.0, 0.0, -1.0]);
        let permuted = |v: [f32; 3]| [v[1], v[2], v[0]];
        let (_, step) = captured_step();
        let q = QueryIn::new(&World::default().solver_info, &step);
        for (a_identity, b_identity) in [(false, false), (true, false), (false, true), (true, true)] {
            let acc = [Accumulator::fixed(), body([0.0, 0.5, 0.0], a_identity), body([1.0, 0.0, 1.0], b_identity)];
            let mut m = atom(&[[2.0, 0.0, 3.0]], 0.0);
            let mut schema = Vec::new();
            build_contact_jacobian(&mut m.atom, &q, (&acc[1], &acc[2]), (1, 2), 0, &mut schema);
            let SchemaRecord::Single { row, .. } = &schema[1] else { panic!("{:?}", schema[1]) };
            assert_eq!(row[4..7], if a_identity { xa } else { permuted(xa) }, "A, identity {a_identity}");
            assert_eq!(row[8..11], if b_identity { xb } else { permuted(xb) }, "B, identity {b_identity}");
        }
    }

    /// Friction rows exist only when the previous impulses give the bound a positive base
    /// (base = f32((Σμ·Σimpulse)·1/n)); the rolling row only with more than one point, after which the
    /// radius is cached (its dirty bit cleared).
    #[test]
    fn friction_rows_follow_the_previous_impulse() {
        let acc = [Accumulator::fixed(), dynamic([0.0, 0.5, 0.0], [0.0; 3])];
        let mut resting = atom(&[[0.5, 0.0, 0.5]], 0.0);
        assert_eq!(build(&mut resting, &acc).len(), 2);
        let mut pushed = atom(&[[0.5, 0.0, 0.5]], 10.0);
        let schema = build(&mut pushed, &acc);
        let SchemaRecord::Friction { row, manager: 0 } = &schema[2] else { panic!("{:?}", schema) };
        let base = st((ld(ufloat8::value(38)) * 10.0) * 1.0);
        assert_eq!(row[0x19], st(0.25 * ld(base)));
        assert_eq!(row[0].to_bits() & 0xFF, 0x15);
        let mut four = atom(&[[0.5, 0.0, 0.5], [-0.5, 0.0, 0.5], [-0.5, 0.0, -0.5], [0.5, 0.0, -0.5]], 10.0);
        assert_ne!(four.atom.info_flags & INFO_RADIUS_DIRTY, 0);
        let schema = build(&mut four, &acc);
        let SchemaRecord::Rolling { row, .. } = schema.last().unwrap() else { panic!("{:?}", schema) };
        assert_eq!(row[0].to_bits() & 0xFF, 0x16);
        assert_eq!(four.atom.info_flags & INFO_RADIUS_DIRTY, 0);
        assert!((four.atom.info_data[0] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6, "{}", four.atom.info_data[0]);
        // The axis: with no axis yet (index 3) the smallest |n| component of (0, 1, 0) with ties to the
        // higher index is z.
        assert_eq!(four.atom.info_index, 2);
    }

    /// The right-hand side keeps dataA at most −FLT_EPSILON. The boat point of the winch capture
    /// (manager `0x1C8A6C80`, props `0x1C8A6250`: solverData `0xB532BF00`, dataA `0xB4000000`, distance
    /// `0x377C6000`) stays at the clamp on its next build, as the capture's dataA shows it did on its
    /// last; this is consistency, the capture holds no input of that build.
    #[test]
    fn data_a_stays_clamped_for_the_captured_boat_point() {
        let (world, step) = captured_step();
        let q = QueryIn::new(&world.solver_info, &step);
        let mut p = super::super::contact::ContactPointProperties {
            impulse: f32::from_bits(0x4372_B636),
            solver_data: f32::from_bits(0xB532_BF00),
            user_data: 0,
            friction: 38,
            restitution: 0,
            max_impulse: 0,
            flags: 0,
            data_a: f32::from_bits(0xB400_0000),
        };
        right_hand_side(&mut p, f32::from_bits(0x377C_6000), &q);
        assert_eq!(p.data_a.to_bits(), 0xB400_0000);
    }

    /// A body falling onto a single contact: the normal impulses the solver accumulates are positive
    /// increments only, so after the solve the point's impulse is the sum and never below 0; a
    /// separating body gets none.
    #[test]
    fn normal_increments_are_never_negative() {
        let (world, step) = captured_step();
        let si = &world.solver_info;
        for vy in [-3.0f32, -0.1, 0.0, 0.5] {
            let mut acc = vec![Accumulator::fixed(), dynamic([0.0, 0.5, 0.0], [0.0, vy, 0.0])];
            let mut m = atom(&[[0.0, 0.0, 0.0]], 0.0);
            let schema = build(&mut m, &acc);
            let mut elem = vec![0.0; schema.iter().map(SchemaRecord::elem_temps).sum()];
            solve(si, &step, &schema, &mut acc, &mut elem);
            assert!(elem[0] >= 0.0, "{vy}: {elem:?}");
            if vy > 0.0 {
                assert_eq!(elem[0], 0.0, "{vy}");
            }
            let mut managers = Slab::default();
            managers.insert(m);
            export(si, &step, &elem, &schema, &acc, ExportTargets { managers: &mut managers, joints: &mut Slab::default(), chains: &mut Slab::default() });
            assert_eq!(managers[0].atom.properties[0].impulse, elem[0]);
        }
    }

    /// The accumulator pass: a slow body (every m_j ≤ 1) is scaled by the class's r2 (0.968 for class 2)
    /// each iteration, a very slow one (every m_j ≤ r3 = 0.05) zeroed; the fixed accumulator gets no
    /// gravity.
    #[test]
    fn slow_bodies_are_damped_or_stopped() {
        let (world, _) = captured_step();
        let si = &world.solver_info;
        let r2 = si.deactivation_classes[2].slow_velocity[2];
        let mut slow = dynamic([0.0; 3], [0.02, 0.0, 0.0]);
        slow.sum_linear_velocity = [0.0; 4];
        slow.rotation[0] = [0.0; 4];
        integrate_accumulator(si, &mut slow, [0.0; 4], true, 1.0);
        assert_eq!(slow.linear_velocity[0], st(ld(r2) * ld(0.02)));
        let mut stopped = dynamic([0.0; 3], [0.004, 0.0, 0.0]);
        stopped.sum_linear_velocity = [0.0; 4];
        stopped.rotation[0] = [0.0; 4];
        integrate_accumulator(si, &mut stopped, [0.0; 4], true, 1.0);
        assert_eq!(stopped.linear_velocity, [0.0; 4]);
        let mut fixed = Accumulator::fixed();
        integrate_accumulator(si, &mut fixed, [0.0, -1.0, 0.0, 0.0], false, 1.0);
        assert_eq!(fixed.linear_velocity, [0.0; 4]);
    }
}
