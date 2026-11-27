//! Table gates of the boat actor ([`crate::boat`], pc-v10 vtable `0xBA9340`) against the executable's
//! own bytes.
//!
//! The tables (`gate_data/boat_action/*.bin`) are made by
//! <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/boat/gate/boat_action.py>,
//! which executes, in the notes repo's emulator
//! ([`havok_contact/n10/gates/emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/gates/emu.py)),
//! the exe's pre-step `0x446BD0` with its patch sampler `0x447650`, applyAction `0x447260` with thrust
//! `0x447350`, the engine `0x4464F0`, steering `0x447F00`, the springs `0x4477A0` and drag `0x448210`,
//! the smoother `0x714D90`, getMass `0x8DF470`, the self-righting callees (`0x825370`, `0x401630`,
//! `0x8231D0`, `0x405D00`, `0x944AB0`, `0x88A860`), the motion's five slots the action calls
//! (`+0x40`..`+0x50`) and the sleep answer `0x447300`, on the boat actors of the captures
//! `20261103_new-game-first-mission-start` (NG, the Speed Boat) and
//! `20261021_chris-jacobs-flying-winch` (WI, two boats), whose fields, listener and body are rewritten
//! each step.
//!
//! A step's row holds its inputs and six hashes: after the pre-step, after the contact timers and
//! thrust, after steering, after the springs, after drag, and the sleep answer. A hash covers the
//! actor's `+0x28`..`+0x244` (the dwords `+0x164`, which the port does not keep, and `+0x23C`, a
//! pointer, zeroed), the listener's three fields, every side effect in order with its argument bits
//! (the two queries' points, each wake, each motion call), and the body's two velocities.
//!
//! Stand-ins on both sides: the waterline query `0x480440` (a synthetic surface, [`Around`]; the
//! query has its own gate in `mercs2_water`), the ground query `0x4423A0` (a given answer), the wake
//! `0x8DDA50` (recorded). `D3DXVec3TransformCoord` is the generator's transcription of the capture's
//! module on the exe's side and `mercs2_physics`'s port here, for both values of `rcpps(1.0)` (one
//! table each); the CRT's `_CIsqrt` is an x87 root on the exe's side.

use std::cell::RefCell;

use glam::Vec3;
use mercs2_formats::boat_physics::BoatPhysics;
use mercs2_physics::hkp::Motion;

use crate::boat::{Boat, BoatBody, BoatInput, BoatWorld, DriveState, GroundAnswer, Spring, EPSILON};

const NG_SEED7: &[u8] = include_bytes!("../gate_data/boat_action/NG_seed7_rcp3F800000.bin");
const WI_SEED21: &[u8] = include_bytes!("../gate_data/boat_action/WI_seed21_rcp3F7FF000.bin");
const NEG_KMH: &[u8] = include_bytes!("../gate_data/boat_action/NG_seed3_neg_BA8734.bin");
const NEG_GRAVITY: &[u8] = include_bytes!("../gate_data/boat_action/NG_seed3_neg_BEB438.bin");
const NEG_IN_WATER: &[u8] = include_bytes!("../gate_data/boat_action/NG_seed3_neg_BEAE30.bin");
const NEG_SMOOTH: &[u8] = include_bytes!("../gate_data/boat_action/NG_seed3_neg_BEAA70.bin");

/// The actor's bytes a row holds: `+0x28`..`+0x244`.
const BLOCK: usize = 0x21C;
const STAGES: [&str; 6] = ["the pre-step 0x446BD0", "the contact timers and thrust 0x447350", "steering 0x447F00", "the springs 0x4477A0", "drag 0x448210", "the sleep answer 0x447300"];

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn bytes(&mut self, n: usize) -> &[u8] {
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        a
    }
    fn u8(&mut self) -> u8 {
        self.bytes(1)[0]
    }
    fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.bytes(4).try_into().expect("four bytes"))
    }
    fn u64(&mut self) -> u64 {
        u64::from_le_bytes(self.bytes(8).try_into().expect("eight bytes"))
    }
    fn f32(&mut self) -> f32 {
        f32::from_bits(self.u32())
    }
    fn v3(&mut self) -> [f32; 3] {
        [self.f32(), self.f32(), self.f32()]
    }
    fn v4(&mut self) -> [f32; 4] {
        [self.f32(), self.f32(), self.f32(), self.f32()]
    }
}

/// FNV-1a 64 of `bytes`.
fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xCBF2_9CE4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01B3))
}

fn put(out: &mut Vec<u8>, v: &[f32]) {
    v.iter().for_each(|x| out.extend(x.to_bits().to_le_bytes()));
}

/// The boat and its inputs an actor's bytes hold (`block` = actor `+0x28`..`+0x244`; the field map is
/// the notes repo's
/// [`boat/drive_spec.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/boat/drive_spec.md)
/// §A).
fn load(block: &[u8]) -> (Boat, BoatInput) {
    let u = |at: usize| u32::from_le_bytes(block[at - 0x28..at - 0x24].try_into().expect("four bytes"));
    let f = |at: usize| f32::from_bits(u(at));
    let byte = |at: usize| block[at - 0x28] != 0;
    assert_eq!((f(0x128).to_bits(), f(0x140)), (0, 1.0), "the engine curve's ends, which the constructor writes");
    let physics = BoatPhysics {
        mass: 0.0,
        max_speed: f(0x28),
        max_speed_reverse: f(0x2C),
        steering: f(0x30),
        water_drag_fwd: f(0x34),
        water_drag_side: f(0x38),
        water_drag_up: f(0x3C),
        brake_drag: f(0x40),
        no_speed_steering: f(0x44),
        low_speed_steering: f(0x48),
        low_speed_limit: f(0x4C),
        high_speed_steer_loss: f(0x50),
        ang_damp_roll: f(0x54),
        ang_damp_pitch: f(0x58),
        ang_damp_yaw: f(0x5C),
        roll_from_turning: f(0x60),
        pitch_from_acceleration: f(0x64),
        roll_inertia: f(0x68),
        pitch_up_speed: f(0x6C),
        pitch_down_inertia: f(0x70),
        spring_lo_speed_start_offset: f(0x74),
        spring_lo_speed_end_offset: f(0x78),
        spring_hi_speed_start_offset: f(0x7C),
        spring_hi_speed_end_offset: f(0x80),
        spring_lo_speed_strength: f(0x84),
        spring_hi_speed_strength: f(0x88),
        spring_lo_speed_dampening: f(0x8C),
        spring_hi_speed_dampening: f(0x90),
        steer_inertia: f(0x94),
        steer_no_input_inertia: f(0x98),
        hand_brake_inertia: f(0x9C),
        hand_brake_steer_boost: f(0xA0),
        hand_brake_anti_side_drag: f(0xA4),
        hand_brake_momentum_keep: f(0xA8),
        vis_rudder_bone: u(0xAC),
        vis_rudder_max_angle: f(0xB0),
        vis_rudder_inertia: f(0xB4),
        air_ctrl_steering: f(0xB8),
        shallow_depth: f(0xBC),
        shallow_lin_damp: f(0xC0),
        shallow_ang_damp: f(0xC4),
        spring_water_smoothing: f(0xC8),
        collision_stabilization: f(0xCC),
        center_of_mass_offset: [f(0xD0), f(0xD4), f(0xD8)],
        num_samples_per_spring_x: u(0xDC),
        num_samples_per_spring_z: u(0xE0),
        out_of_water_gravity_factor_up: f(0xE4),
        out_of_water_gravity_factor_down: f(0xE8),
        engine_torque_multi_at_collision: f(0xEC),
        hull_friction: f(0xF0),
        flip_on_land_enable: byte(0xF4),
        engine_torque_ratio: [f(0x12C), f(0x134), f(0x13C), f(0x144)],
        engine_torque_pos: [f(0x130), f(0x138)],
        engine_inertia: f(0x148),
        engine_torque: f(0x14C),
        engine_reverse_torque: f(0x150),
        wake_offset: [0.0; 3],
        wake_rate: 0.0,
        wake_speed: 0.0,
        wake_life_time: 0.0,
        wake_size: 0.0,
    };
    let spring = |k: usize| {
        let r = 0x16C + 0x34 * k;
        Spring { water: f(r), found: byte(r + 4), raw: f(r + 8), roll: f(r + 0xC), pitch: f(r + 0x10), lo: Vec3::new(f(r + 0x14), f(r + 0x18), f(r + 0x1C)), hi: Vec3::new(f(r + 0x20), f(r + 0x24), f(r + 0x28)), inward: (f(r + 0x2C), f(r + 0x30)) }
    };
    let drive = DriveState { steer: f(0x108), handbrake: f(0x10C), engine: f(0x11C), thrust: f(0x120), ratio: f(0x124), in_water: f(0x154), rudder: f(0x158), reversing: byte(0x168), since_contact: 0.0, contacts: 0 };
    let boat = Boat {
        physics,
        box_min: Vec3::ZERO,
        box_max: Vec3::ZERO,
        com: Vec3::ZERO,
        drive,
        roll: f(0x110),
        pitch: f(0x114),
        stabilise: f(0x118),
        ground: f(0x15C),
        water: f(0x160),
        righting: f(0x240),
        in_contact: 0.0,
        springs: [spring(0), spring(1), spring(2), spring(3)],
    };
    (boat, BoatInput { throttle: f(0xF8), brake: f(0xFC), turn: f(0x100), handbrake: f(0x104) })
}

/// The actor's bytes `+0x28`..`+0x244` with `boat`'s state written over `before`, and the dwords
/// `+0x164` and `+0x23C` zeroed as the generator zeroes them.
fn image(boat: &Boat, before: &[u8]) -> Vec<u8> {
    let mut out = before.to_vec();
    let mut f = |at: usize, v: f32| out[at - 0x28..at - 0x24].copy_from_slice(&v.to_bits().to_le_bytes());
    let d = &boat.drive;
    for (at, v) in [(0x108, d.steer), (0x10C, d.handbrake), (0x110, boat.roll), (0x114, boat.pitch), (0x118, boat.stabilise), (0x11C, d.engine), (0x120, d.thrust), (0x124, d.ratio)] {
        f(at, v);
    }
    for (at, v) in [(0x154, d.in_water), (0x158, d.rudder), (0x15C, boat.ground), (0x160, boat.water), (0x240, boat.righting)] {
        f(at, v);
    }
    for (k, s) in boat.springs.iter().enumerate() {
        f(0x16C + 0x34 * k, s.water);
        f(0x16C + 0x34 * k + 8, s.raw);
    }
    f(0x164, 0.0);
    f(0x23C, 0.0);
    out[0x168 - 0x28] = u8::from(d.reversing);
    for (k, s) in boat.springs.iter().enumerate() {
        out[0x16C + 0x34 * k + 4 - 0x28] = u8::from(s.found);
    }
    out
}

/// The action's body for the gate: its motion, and what the action did to it, in order.
struct Body {
    motion: Motion,
    effects: Vec<u8>,
}

impl Body {
    fn note(&mut self, tag: u8, vectors: &[[f32; 4]]) {
        self.effects.push(tag);
        vectors.iter().for_each(|v| put(&mut self.effects, v));
    }
}

impl BoatBody for Body {
    fn motion(&self) -> &Motion {
        &self.motion
    }
    fn wake(&mut self) {
        self.effects.push(b'W');
    }
    fn set_linear_velocity(&mut self, v: [f32; 4]) {
        self.note(b'v', &[v]);
        self.motion.set_linear_velocity(v);
    }
    fn set_angular_velocity(&mut self, w: [f32; 4]) {
        self.note(b'w', &[w]);
        self.motion.set_angular_velocity(w);
    }
    fn apply_linear_impulse(&mut self, impulse: [f32; 4]) {
        self.note(b'L', &[impulse]);
        self.motion.apply_linear_impulse(impulse);
    }
    fn apply_point_impulse(&mut self, impulse: [f32; 4], point: [f32; 4]) {
        self.note(b'P', &[impulse, point]);
        self.motion.apply_point_impulse(impulse, point);
    }
    fn apply_angular_impulse(&mut self, impulse: [f32; 4]) {
        self.note(b'A', &[impulse]);
        self.motion.apply_angular_impulse(impulse);
    }
}

/// The generator's stand-ins for the two queries: water where x > `x0` at height (`h0` + `a`·x) +
/// `b`·z, answered true for a point at or under it; the terrain's given answer. Each call is noted
/// with its arguments.
struct Around {
    surface: [f32; 4],
    ground: Option<f32>,
    calls: RefCell<Vec<u8>>,
}

impl BoatWorld for Around {
    fn water(&self, p: [f32; 3]) -> Option<f32> {
        let mut calls = self.calls.borrow_mut();
        calls.push(b'Q');
        put(&mut calls, &p);
        let [h0, a, b, x0] = self.surface;
        if !(p[0] > x0) {
            return None;
        }
        let h = (h0 + a * p[0]) + b * p[2];
        (p[1] <= h).then_some(h)
    }
    /// The generator's hook of `0x4423A0` (`h_ground`) answers AL = the row's flag and writes the row's
    /// height on a true, +0.0 on a false.
    fn ground(&self, x: f32, z: f32) -> Result<GroundAnswer, String> {
        let mut calls = self.calls.borrow_mut();
        calls.push(b'G');
        put(&mut calls, &[x, z]);
        Ok(match self.ground {
            Some(h) => GroundAnswer { al: true, h, normal: [0.0, 1.0, 0.0] },
            None => GroundAnswer { al: false, h: 0.0, normal: [0.0, 1.0, 0.0] },
        })
    }
}

/// What a table's header says of the exe's conditional jumps in the boat's functions.
struct Coverage {
    seen: u32,
    both_ways: u32,
    /// (address, 1 = only taken, 2 = only fallen through).
    one_way: Vec<(u32, u8)>,
}

/// Replays a table: every step's six hashes equal. The steps compared and the table's coverage, or
/// the first step and stage that differ.
fn replay(table: &[u8], rcpps_one: u32) -> Result<(usize, Coverage), String> {
    let mut t = Reader(table);
    assert_eq!(t.bytes(4), b"BOA1");
    assert_eq!(t.u32(), 1, "table version");
    assert_eq!(t.u32(), rcpps_one, "the table's rcpps(1.0)");
    let (cases, steps, _seed) = (t.u32(), t.u32(), t.u32());
    let (seen, both_ways, n) = (t.u32(), t.u32(), t.u32());
    let coverage = Coverage { seen, both_ways, one_way: (0..n).map(|_| (t.u32(), t.u8())).collect() };
    let mut headers = Vec::new();
    for _ in 0..cases {
        let (actor, _body) = (t.u32(), t.u32());
        let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0);
        m.motion_type = t.u8();
        m.inertia_and_mass_inv = t.v4();
        m.rotation = [t.v4(), t.v4(), t.v4()];
        m.translation = t.v4();
        m.com1 = t.v4();
        headers.push((actor, m));
    }
    let mut compared = 0;
    for (actor, motion) in headers {
        let mut body = Body { motion, effects: Vec::new() };
        for step in 0..steps {
            let full = t.u8() != 0;
            let dt = t.f32();
            for k in 0..3 {
                let column = t.v3();
                body.motion.rotation[k][..3].copy_from_slice(&column);
            }
            body.motion.rot1 = t.v4();
            let (position, com) = (t.v3(), t.v3());
            body.motion.translation[..3].copy_from_slice(&position);
            body.motion.com1[..3].copy_from_slice(&com);
            body.motion.linear_velocity = t.v4();
            body.motion.angular_velocity = t.v4();
            body.motion.inertia_and_mass_inv[3] = t.f32();
            let before = t.bytes(BLOCK).to_vec();
            let (mut boat, input) = load(&before);
            (boat.drive.since_contact, boat.in_contact, boat.drive.contacts) = (t.f32(), t.f32(), t.u32());
            let surface = t.v4();
            let (found, height) = (t.u8() != 0, t.f32());
            let around = Around { surface, ground: found.then_some(height), calls: RefCell::new(Vec::new()) };
            let expected: [u64; 6] = std::array::from_fn(|_| t.u64());

            // The state a stage leaves, as the generator hashes it; the effects are taken.
            let state = |boat: &Boat, body: &mut Body, around: &Around| {
                let mut bytes = image(boat, &before);
                put(&mut bytes, &[boat.drive.since_contact, boat.in_contact]);
                bytes.extend(boat.drive.contacts.to_le_bytes());
                bytes.append(&mut around.calls.borrow_mut());
                bytes.append(&mut body.effects);
                put(&mut bytes, &body.motion.linear_velocity);
                put(&mut bytes, &body.motion.angular_velocity);
                bytes
            };
            let check = |stage: usize, bytes: &[u8]| {
                if fnv(bytes) == expected[stage] {
                    return Ok(());
                }
                let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
                Err(format!("boat actor 0x{actor:08X} step {step}: {} differs from the executable (stage {stage}); the port's bytes: {hex}", STAGES[stage]))
            };
            let fail = |stage: usize, e: String| format!("boat actor 0x{actor:08X} step {step}, {}: {e}", STAGES[stage]);

            boat.pre_step_with(&body.motion, &input, &around, dt, full, rcpps_one).map_err(|e| fail(0, e))?;
            check(0, &state(&boat, &mut body, &around))?;

            // applyAction as one call on a copy, to hold against its parts below.
            let (mut whole, mut whole_body) = (boat.clone(), Body { motion: body.motion.clone(), effects: Vec::new() });
            let info = mercs2_physics::hkp::StepInfo { start_time: 0.0, end_time: 0.0, delta_time: dt, inv_delta_time: 1.0 / dt };
            whole.apply_action_with(&mut whole_body, &input, &info, rcpps_one).map_err(|e| fail(4, e))?;

            let runs = !(EPSILON > dt);
            if runs {
                boat.contact_timers(dt);
                boat.thrust(&mut body, &input, dt);
            }
            check(1, &state(&boat, &mut body, &around))?;
            if runs {
                boat.steer(&mut body, &input, dt);
            }
            check(2, &state(&boat, &mut body, &around))?;
            if runs {
                boat.springs(&mut body, dt, rcpps_one).map_err(|e| fail(3, e))?;
            }
            check(3, &state(&boat, &mut body, &around))?;
            if runs {
                boat.drag(&mut body, dt).map_err(|e| fail(4, e))?;
            }
            check(4, &state(&boat, &mut body, &around))?;
            check(5, &[u8::from(boat.may_sleep())])?;
            if state(&whole, &mut Body { motion: whole_body.motion, effects: Vec::new() }, &around) != state(&boat, &mut body, &around) {
                return Err(format!("boat actor 0x{actor:08X} step {step}: applyAction as one call leaves another state than its four parts"));
            }
            compared += 1;
        }
    }
    assert!(t.0.is_empty(), "{} bytes of the table are left", t.0.len());
    Ok((compared, coverage))
}

/// The conditional jumps of the boat's functions (114 executed) that no schedule takes both ways:
/// (address, 1 = only taken, 2 = only fallen through). None can go the other way from a state the
/// action can be in:
///
/// - `0x405D72`, `0x405E55` (taken) and `0x405D7F` (fallen through): `FUN_00405D00`'s tests of
///   1/T − 1e-4 against 0 and against the angular gain's length, with T the constant 0.25 and the gain
///   the constant (5, 5, 5);
/// - `0x405DD1`, `0x405EAA` (fallen through): the same function's skip for a gain of length 0;
/// - `0x44731F`, `0x448CAA` (fallen through): the sleep answer's and drag's tests for an actor without
///   a contact listener, which applyAction reads through at `0x447285` before either;
/// - `0x447BBF` (fallen through): the springs' 0 > share, the share being a depth held at or above 0
///   over a length above 1e-4;
/// - `0x448A79` (taken): drag's 0 > K·0.0;
/// - `0x82329B` (taken): `FUN_008231D0`'s m22 > m[i][i] under a trace not above 0, which a level
///   frame's rows never give (its m11 is the largest then);
/// - `0x944B2E` (taken): the soft keyframe's placing of the body, for a body further from the world's
///   origin than `FLT_MAX`.
const ONE_WAY: [(u32, u8); 11] = [(0x405D72, 1), (0x405D7F, 2), (0x405DD1, 2), (0x405E55, 1), (0x405EAA, 2), (0x44731F, 2), (0x447BBF, 2), (0x448A79, 1), (0x448CAA, 2), (0x82329B, 1), (0x944B2E, 1)];
/// Two more the flying-winch table's two boats take one way only, both of which the new-game table
/// takes both ways: the springs' high-speed length not above 0 (`0x4479B2`) and drag's shallow share
/// above 1 (`0x4486E7`).
const ONE_WAY_WI_ONLY: [(u32, u8); 2] = [(0x4479B2, 1), (0x4486E7, 2)];

fn covered(c: &Coverage, also: &[(u32, u8)]) {
    let mut expected: Vec<(u32, u8)> = ONE_WAY.iter().chain(also).copied().collect();
    expected.sort_unstable();
    assert_eq!(c.one_way, expected, "{} of {} conditional jumps seen both ways", c.both_ways, c.seen);
    assert_eq!((c.seen, c.seen as usize), (114, c.both_ways as usize + expected.len()));
}

/// The boat's whole step against the exe's bytes with `rcpps(1.0)` exactly 1.0 (the table's value): 1,500 steps on the Speed Boat of the new-game capture, each step's six hashes equal,
/// and 103 of the 114 conditional jumps the exe executes in the boat's functions taken both ways
/// ([`ONE_WAY`] lists the rest). The schedule rewrites the inputs, every state, the listener, the
/// pose and velocities each step, a third of the steps with tuning away from the record's, and a few
/// with the forward straight up, with no forward at all, with an inverse mass of 0 or with a 20 s
/// step.
#[test]
fn the_boat_step_equals_the_executable_stage_by_stage() {
    let (compared, coverage) = replay(NG_SEED7, 0x3F80_0000).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(compared, 1500);
    covered(&coverage, &[]);
}

/// The same with `rcpps(1.0)` = [`mercs2_physics::hkp::body::RCPPS_ONE_CAPTURE_CPU`], the value the port
/// runs with: 500 steps of another seed on each of the two boats of the flying-winch capture.
#[test]
fn the_boat_step_equals_the_executable_under_the_capture_cpu_reciprocal() {
    assert_eq!(mercs2_physics::hkp::body::RCPPS_ONE_CAPTURE_CPU, 0x3F7F_F000);
    let (compared, coverage) = replay(WI_SEED21, mercs2_physics::hkp::body::RCPPS_ONE_CAPTURE_CPU).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(compared, 1000);
    covered(&coverage, &ONE_WAY_WI_ONLY);
}

/// The hull setup `FUN_00446930` against the exe's bytes (`gate_data/boat_action/construct_{NG,WI}.txt`,
/// generator
/// <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/boat/gate/boat_construct.py>):
/// 100 rows on each of the three captured boats, the first the capture's own record and the rest
/// with random `RollFromTurning`, `PitchFromAcceleration`, spring start offsets and
/// `CenterOfMassOffset`. Per row the four spring records' coefficients, points and inward signs, and
/// the centre of mass handed to setCenterOfMassLocal `0x8D5290`; the box is the shape's getAabb,
/// executed.
#[test]
fn the_hull_setup_equals_the_executable() {
    let mut rows = 0;
    for table in [include_str!("../gate_data/boat_action/construct_NG.txt"), include_str!("../gate_data/boat_action/construct_WI.txt")] {
        for line in table.lines() {
            let w: Vec<f32> = line.split(' ').skip(2).map(|t| f32::from_bits(u32::from_str_radix(t, 16).unwrap_or_else(|e| panic!("{t:?}: {e}")))).collect();
            assert_eq!(w.len(), 6 + 7 + 40 + 4, "{line}");
            // An actor of zeros but for the engine curve's end.
            let mut block = vec![0u8; BLOCK];
            block[0x140 - 0x28..0x144 - 0x28].copy_from_slice(&1.0f32.to_le_bytes());
            let (mut boat, _) = load(&block);
            let p = &mut boat.physics;
            (p.roll_from_turning, p.pitch_from_acceleration, p.spring_lo_speed_start_offset, p.spring_hi_speed_start_offset, p.center_of_mass_offset) = (w[6], w[7], w[8], w[9], [w[10], w[11], w[12]]);
            let built = Boat::with_box(boat.physics, Vec3::new(w[0], w[1], w[2]), Vec3::new(w[3], w[4], w[5]));
            let mut got = Vec::new();
            for s in &built.springs {
                got.extend([s.roll, s.pitch, s.lo.x, s.lo.y, s.lo.z, s.hi.x, s.hi.y, s.hi.z, s.inward.0, s.inward.1]);
            }
            got.extend([built.com.x, built.com.y, built.com.z, 0.0]);
            assert_eq!(got.iter().map(|x| x.to_bits()).collect::<Vec<_>>(), w[13..].iter().map(|x| x.to_bits()).collect::<Vec<_>>(), "{line}");
            rows += 1;
        }
    }
    assert_eq!(rows, 300);
}

/// The boat owner's command handler `0x435790` against the exe's bytes
/// (`gate_data/boat_action/command_NG.txt`, generator
/// <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/boat/gate/boat_command.py>):
/// 72 records on the new-game capture's boat owner `0x1F0AD280`, the four ids it stores, the clear and
/// an id it does not know, each with the payloads 0.0, −0.0, ±1.0, 0.5, the two default NaNs, the
/// smallest denormal and four random ones. Per record the actor's four inputs afterwards and whether
/// the wake `0x8DDA50` was called (60 of the 72: every payload but ±0.0). The id `0x262E1E47` is not in
/// the table: the exe's branch for it sets the body's rotation and position.
#[test]
fn the_command_handler_equals_the_executable() {
    use crate::command::{handle_command, CommandRecord};
    use crate::components::{VehicleClass, VehicleControls};
    let (mut rows, mut wakes) = (0, 0);
    for line in include_str!("../gate_data/boat_action/command_NG.txt").lines() {
        let w: Vec<u32> = line.split(' ').skip(1).map(|t| u32::from_str_radix(t, 16).unwrap_or_else(|e| panic!("{t:?}: {e}"))).collect();
        let [id, payload, b0, b1, b2, b3, a0, a1, a2, a3, wake] = w[..] else { panic!("command_NG.txt: {line:?}") };
        let mut c = VehicleControls::default();
        (c.boat_throttle, c.boat_brake, c.boat_turn, c.boat_handbrake) = (f32::from_bits(b0), f32::from_bits(b1), f32::from_bits(b2), f32::from_bits(b3));
        handle_command(VehicleClass::Boat, &mut c, false, &CommandRecord { target: 0x000B_378F, id, payload: f32::from_bits(payload), aux: 0 });
        assert_eq!([c.boat_throttle, c.boat_brake, c.boat_turn, c.boat_handbrake].map(f32::to_bits), [a0, a1, a2, a3], "{line}");
        assert_eq!(u32::from(c.boat_wake), wake, "{line}");
        rows += 1;
        wakes += wake;
    }
    assert_eq!((rows, wakes), (72, 60));
}

/// Negative controls: four tables made with one constant of the exe raised by one ulp for the run
/// (`BOAT_NEG`). The port fails each: 3.6 (`0xBA8734`) and the smoother's steps per second
/// (`0xBEAA70`), which every stage reads; the in-water factor's gain (`0xBEAE30`), which only the
/// springs read, at the springs' hash; 9.8 (`0xBEB438`), which only drag's gravity reads, at drag's.
#[test]
fn a_constant_one_ulp_off_fails_the_gate() {
    for (table, stage) in [(NEG_KMH, None), (NEG_SMOOTH, None), (NEG_IN_WATER, Some(3)), (NEG_GRAVITY, Some(4))] {
        let e = replay(table, 0x3F80_0000).err().unwrap_or_else(|| panic!("a table with a constant one ulp off passed the gate ({stage:?})"));
        assert!(e.contains("differs from the executable"), "{e}");
        if let Some(stage) = stage {
            assert!(e.contains(&format!("(stage {stage})")), "{e}");
        }
    }
}
