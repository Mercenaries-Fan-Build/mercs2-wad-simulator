//! The world's side of one physics step: what `stepBegin` (`FUN_008F72C0`, the single-threaded
//! simulation's, vtable `0xB59E04`) works out before anything moves, the world-time reset its
//! maintenance manager runs (`FUN_008FA410` → `FUN_008FA4A0`), and the finish's advance of the
//! simulation's time (`FUN_008F7B60`). Transcribed in `step_and_integrate.md` §2; the reset and the
//! substep and flag code are read from their disassembly at the addresses given.
//!
//! The world here holds the fields this stage reads and writes: gravity (`hkpWorld` `+0x10`), the
//! solver info's substep counts, deactivation classes and frame flags (`+0x1A0`), the simulation's
//! psi time and raw step length (simulation `+0x18`, `+0x1C`), and the maintenance manager's reset
//! times. The values are the opening level's world in the capture
//! `20261103_new-game-first-mission-start` (world `0x20007800`, simulation `0x20007400`, maintenance
//! manager `0x1FFDFF10`) where the reimplementation's data carries none, as each field says.

use super::motion::Motion;
use super::x87::{fdiv, fmul, ld, st};

/// `hkStepInfo` (`hkpWorld` `+0x190`, copied to the collision input's `+0x50`): the step's start and
/// end on the simulation's clock, its length and that length's inverse.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StepInfo {
    pub start_time: f32,
    pub end_time: f32,
    pub delta_time: f32,
    pub inv_delta_time: f32,
}

/// What `stepBegin` gives the step: the step info, and the solver info fields it writes from it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
    pub info: StepInfo,
    /// Solver info `+0x20` (world `+0x1C0`): f32(dt·g) on four lanes; the single-object integrator
    /// adds it to every body's velocity.
    pub global_accel_per_step: [f32; 4],
    /// Solver info `+0x10` (world `+0x1B0`): f32(g·substepDt) on four lanes, the solver's per substep.
    pub global_accel_per_substep: [f32; 4],
    /// Solver info `+0x10C`: f32(invNumSteps·dt).
    pub substep_delta_time: f32,
    /// Solver info `+0x110`: f32(numSteps·invDt).
    pub substep_inv_delta_time: f32,
    /// When this step's stepBegin ran the world-time reset: the step's end before the reset and its
    /// end after it, the two times `FUN_008FA4A0` hands every island's agents (`FUN_008EB290`,
    /// `0x8FA550`..`0x8FA565`).
    pub time_reset: Option<(f32, f32)>,
}

/// One of the solver info's deactivation class records (`+0x64 + 0x1C·class`, seven 32-bit words).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeactivationClass {
    /// Words 0–3, which the solver's slow-body velocity reduction reads (`step_and_integrate.md` §3.2).
    pub slow_velocity: [f32; 4],
    /// Words 4–5: maxDistSqrd of sample 0 and 1.
    pub max_distance_sqrd: [f32; 2],
    /// Word 6: maxRotSqrd of sample 0 and 1, each an `hkHalf` (the top 16 bits of a float).
    pub max_rotation_sqrd: [u16; 2],
}

/// The solver info fields that outlive a step (`hkpWorld` `+0x1A0`).
#[derive(Clone, Debug, PartialEq)]
pub struct SolverInfo {
    /// `+0x00`: the bound the solver's slow-body test compares every lane against (`FUN_00A2F840`,
    /// 0xA35601).
    pub one: f32,
    /// `+0x04` tau, `+0x08` damping, `+0x0C` frictionTau = f32(0.5·tau): written by
    /// [`Self::set_tau_and_damping`].
    pub tau: f32,
    pub damping: f32,
    pub friction_tau: f32,
    /// `+0x30` integrateVelocityFactor (four lanes of tauDivDamp); the solver's sum update reads lane 0.
    pub integrate_velocity_factor: [f32; 4],
    /// `+0x40` invIntegrateVelocityFactor (four lanes of dampDivTau).
    pub inv_integrate_velocity_factor: [f32; 4],
    /// `+0x50` dampDivTau, `+0x54` tauDivDamp, `+0x58` dampDivFrictionTau, `+0x5C` frictionTauDivDamp.
    pub damp_div_tau: f32,
    pub tau_div_damp: f32,
    pub damp_div_friction_tau: f32,
    pub friction_tau_div_damp: f32,
    /// `+0x114` numSteps.
    pub num_steps: i32,
    /// `+0x118` numMicroSteps.
    pub num_micro_steps: i32,
    /// `+0x11C` invNumMicroSteps.
    pub inv_num_micro_steps: f32,
    /// `+0x120` invNumSteps.
    pub inv_num_steps: f32,
    /// `+0x64` the deactivation class records, indexed by a motion's `+0xBE`.
    pub deactivation_classes: [DeactivationClass; 6],
    /// `+0x125`, `+0x126`: the select flags each body's inactive counts carry (§2.1).
    pub deactivation_select_flags: [u8; 2],
    /// `+0x127`: the step count the select flags turn on.
    pub deactivation_integrate_counter: u8,
}

/// The physics world one step at a time.
#[derive(Clone, Debug, PartialEq)]
pub struct World {
    /// `hkpWorld` `+0x10` gravity.
    pub gravity: [f32; 4],
    pub solver_info: SolverInfo,
    /// Simulation `+0x18` currentPsiTime: where the next step starts.
    pub current_psi_time: f32,
    /// Simulation `+0x1C` physicsDeltaTime: the game's step length, as `stepBegin` received it.
    pub physics_delta_time: f32,
    /// Maintenance manager `+0x0C`: a step that starts at or past this time resets the clock.
    pub time_reset_threshold: f32,
    /// Maintenance manager `+0x08`: the time the reset puts the step's start at.
    pub time_reset_base: f32,
    /// `+0x200` contactRestingVelocity (the deferred new-point pass reaches it as
    /// `[[[entity+8]+0x6C]+0x64]+0x70`, `0x8DD1B0`–`0x8DD1BB`): a new point approaching faster than it,
    /// with restitution over 0.3, takes the restitution path instead of the impulse seed.
    pub contact_resting_velocity: f32,
}

impl SolverInfo {
    /// `FUN_008D5F80(tau, damping)` (thiscall on the solver info), x87:
    /// tau and damping stored; frictionTau = f32(0.5·tau) (`qword 0xBEA940`);
    /// dampDivTau = f32(damping/tau), dampDivFrictionTau = f32(damping/frictionTau),
    /// tauDivDamp = f32(tau/damping), frictionTauDivDamp = f32(frictionTau/damping); the four lanes of
    /// integrateVelocityFactor are tauDivDamp and those of invIntegrateVelocityFactor dampDivTau
    /// (`0x8D5F80`–`0x8D5FF1`; `de fb` at `0x8D5FB1` is st(3)/st(0), `de f2` at `0x8D5FC2` st(0)/st(2)).
    pub fn set_tau_and_damping(&mut self, tau: f32, damping: f32) {
        self.tau = tau;
        let friction_tau = st(fmul(0.5, ld(tau)));
        self.friction_tau = friction_tau;
        self.damping = damping;
        self.damp_div_tau = st(fdiv(ld(damping), ld(tau)));
        self.damp_div_friction_tau = st(fdiv(ld(damping), ld(friction_tau)));
        self.tau_div_damp = st(fdiv(ld(tau), ld(damping)));
        self.friction_tau_div_damp = st(fdiv(ld(friction_tau), ld(damping)));
        self.integrate_velocity_factor = [self.tau_div_damp; 4];
        self.inv_integrate_velocity_factor = [self.damp_div_tau; 4];
    }
}

impl Default for World {
    /// The opening level's world.
    ///
    /// - The simulation's clock starts at 0: the `hkpSimulation` constructor `0x8F2320` zeroes
    ///   `+0x14` and `+0x18`.
    /// - Gravity (0, −9, 0, 0): world `0x20007800` `+0x10` in the capture.
    /// - numSteps 4 and invNumSteps 0.25: solver info `0x200079A0` `+0x114`, `+0x120` in the capture.
    /// - The six deactivation classes: `0x20007A04`..`0x20007AAB` in the capture.
    /// - The select flags and their counter are the capture's before its step: the capture holds
    ///   (0, 0, 1) after a step whose count reached 1, at which none of the flags turns. The world
    ///   constructor copies its own from the game's `hkpWorldCinfo` (`+0x84`, `+0xA4`..`+0xA6`, at
    ///   `0x8D904F`–`0x8D9076`), which is not read.
    /// - The reset at 63 s back to 33 s: maintenance manager `0x1FFDFF10` `+0x0C` and `+0x08` in the
    ///   capture.
    /// - physicsDeltaTime 0 until the first step writes it, as the simulation constructor leaves it.
    /// - The solver's one (1.0), numMicroSteps 1 and invNumMicroSteps 1.0: solver info `+0x00`,
    ///   `+0x118`, `+0x11C` in the capture; tau `0x3F666666` (0.9) and damping `0x3F8CCCCD` (1.1)
    ///   (`+0x04`, `+0x08`), from which [`SolverInfo::set_tau_and_damping`] derives the rest.
    /// - contactRestingVelocity `0x7F7FFFEE`: world `+0x200` in the capture.
    fn default() -> World {
        let class = |slow: [u32; 4]| DeactivationClass {
            slow_velocity: slow.map(f32::from_bits),
            max_distance_sqrd: [f32::from_bits(0x39D1_B717), f32::from_bits(0x3BD1_B717)],
            max_rotation_sqrd: [0x3ACF, 0x3983],
        };
        let mut world = World {
            gravity: [0.0, -9.0, 0.0, 0.0],
            solver_info: SolverInfo {
                one: 1.0,
                tau: 0.0,
                damping: 0.0,
                friction_tau: 0.0,
                integrate_velocity_factor: [0.0; 4],
                inv_integrate_velocity_factor: [0.0; 4],
                damp_div_tau: 0.0,
                tau_div_damp: 0.0,
                damp_div_friction_tau: 0.0,
                friction_tau_div_damp: 0.0,
                num_steps: 4,
                num_micro_steps: 1,
                inv_num_micro_steps: 1.0,
                inv_num_steps: 0.25,
                deactivation_classes: [
                    class([0x4963_8E39, 0x497C_D6E9, 0x3F80_0000, 0x7D7F_FFEE]),
                    class([0x4963_8E39, 0x497C_D6E9, 0x3F80_0000, 0x7D7F_FFEE]),
                    class([0x4131_C71D, 0x4145_87E7, 0x3F77_CED9, 0x3D4C_CCCE]),
                    class([0x40D1_267B, 0x40E8_63A4, 0x3F73_F3F4, 0x3CA3_D70B]),
                    class([0x40B1_C71D, 0x40C5_87E7, 0x3F70_A3D7, 0x3C5A_740E]),
                    class([0x408E_38E3, 0x409E_0651, 0x3F6F_9DB2, 0x3C23_D70B]),
                ],
                deactivation_select_flags: [0, 0],
                deactivation_integrate_counter: 0,
            },
            current_psi_time: 0.0,
            physics_delta_time: 0.0,
            time_reset_threshold: 63.0,
            time_reset_base: 33.0,
            contact_resting_velocity: f32::from_bits(0x7F7F_FFEE),
        };
        world.solver_info.set_tau_and_damping(f32::from_bits(0x3F66_6666), f32::from_bits(0x3F8C_CCCD));
        world
    }
}

impl World {
    /// `stepBegin(dt)` (`FUN_008F72C0`) for a step the game gives `dt`, with `bodies` the active
    /// islands' bodies (the world-time reset moves their start times):
    ///
    /// - start = psi, end = f32(dt + psi), dt' = f32(end − psi), inv = 0 for a dt' of 0 else f32(1/dt')
    ///   (`0x8F7318`–`0x8F7339`);
    /// - the maintenance manager's reset ([`Self::reset_world_time`]) when start ≥ 63;
    /// - substepDt = f32(invNumSteps·dt'), substepInv = f32(numSteps·inv), the gravity per substep and
    ///   per step (`0x8F740C`–`0x8F7497`);
    /// - the deactivation frame flags (`0x8F7541`–`0x8F7585`).
    ///
    /// The three parts in the exe's order with nothing between them: [`Self::step_times`],
    /// [`Self::step_of`], [`Self::advance_deactivation_flags`]. The exe runs the dirty-island cleanup
    /// `0x6B1C80` between the first two (`0x8F73C7`) and the actions between the last two (`0x8F74FB`);
    /// a world with islands ([`super::havok_world::HavokWorld`]) calls the parts.
    pub fn step_begin(&mut self, dt: f32, bodies: &mut [&mut Motion]) -> Step {
        let (info, time_reset) = self.step_times(dt, bodies);
        let step = self.step_of(info, time_reset);
        self.advance_deactivation_flags();
        step
    }

    /// stepBegin's times (`0x8F7318`–`0x8F7339`) and the maintenance manager's reset
    /// (`FUN_008FA410`, [`Self::reset_world_time`] over `bodies`, the active islands' bodies): the step
    /// info, and the step's end before and after a reset.
    pub fn step_times(&mut self, dt: f32, bodies: &mut [&mut Motion]) -> (StepInfo, Option<(f32, f32)>) {
        self.physics_delta_time = dt;
        let start = self.current_psi_time;
        let end = st(ld(dt) + ld(start));
        let delta = st(ld(end) - ld(start));
        let inv = if delta == 0.0 { 0.0 } else { st(1.0 / ld(delta)) };
        let mut info = StepInfo { start_time: start, end_time: end, delta_time: delta, inv_delta_time: inv };
        let mut time_reset = None;
        if self.time_reset_due(info.start_time) {
            let old_end = info.end_time;
            info = self.reset_world_time(info, bodies);
            time_reset = Some((old_end, info.end_time));
        }
        (info, time_reset)
    }

    /// Whether a step that starts at `start` resets the clock: `fld start; fld threshold; fcompp;
    /// test ah, 0x41; jp skip` (`0x8FA452`), so when the threshold is below or equal to the start,
    /// never for an unordered pair.
    pub fn time_reset_due(&self, start: f32) -> bool {
        self.time_reset_threshold <= start
    }

    /// The solver info fields stepBegin writes from the step info (`0x8F740C`–`0x8F7497`).
    pub fn step_of(&self, info: StepInfo, time_reset: Option<(f32, f32)>) -> Step {
        let si = &self.solver_info;
        let substep_delta_time = st(ld(si.inv_num_steps) * ld(info.delta_time));
        let substep_inv_delta_time = st(f64::from(si.num_steps) * ld(info.inv_delta_time));
        let global_accel_per_substep = self.gravity.map(|g| st(ld(g) * ld(substep_delta_time)));
        let global_accel_per_step = self.gravity.map(|g| st(ld(info.delta_time) * ld(g)));
        Step { info, global_accel_per_step, global_accel_per_substep, substep_delta_time, substep_inv_delta_time, time_reset }
    }

    /// The deactivation frame flags (`0x8F7541`–`0x8F7585`, byte arithmetic): c = ++counter; select
    /// flag 0's bit 0 turns when c − 4 is a multiple of 8 and its bit 1 when c is; every 16 steps
    /// select flag 1 turns (1 − flag) and the counter starts again from 0.
    pub fn advance_deactivation_flags(&mut self) {
        let si = &mut self.solver_info;
        si.deactivation_integrate_counter = si.deactivation_integrate_counter.wrapping_add(1);
        let c = si.deactivation_integrate_counter;
        if c.wrapping_sub(4) & 7 == 0 {
            si.deactivation_select_flags[0] ^= 1;
        }
        if c & 7 == 0 {
            si.deactivation_select_flags[0] ^= 2;
        }
        if c & 0xF == 0 {
            si.deactivation_select_flags[1] = 1u8.wrapping_sub(si.deactivation_select_flags[1]);
            si.deactivation_integrate_counter = 0;
        }
    }

    /// The world-time reset (`FUN_008FA4A0`): the step keeps its length and starts at the base time.
    ///
    /// d = f32(end − start); start' = base; end' = f32(d + base); dt' = d; inv' = f32(1/d);
    /// shift = f32(start' − start); psi = start'; every body's com0.w = f32(shift + com0.w).
    ///
    /// The reset also moves the simulation's `+0x14` and `+0x20` times by the shift, hands each
    /// island's collision agents the old and new end times (`FUN_008EB290` → `0x908CE0` for each agent
    /// of the island's sectors; [`Step::time_reset`] carries them to the collide) and calls the
    /// simulation's slot `+0x38` with the shift. The simulation's `+0x14` and `+0x20` have no reader
    /// here, and its own events are the collision stages'.
    fn reset_world_time(&mut self, old: StepInfo, bodies: &mut [&mut Motion]) -> StepInfo {
        let base = self.time_reset_base;
        let d = st(ld(old.end_time) - ld(old.start_time));
        let new = StepInfo { start_time: base, end_time: st(ld(d) + ld(base)), delta_time: d, inv_delta_time: st(1.0 / ld(d)) };
        let shift = st(ld(new.start_time) - ld(old.start_time));
        self.current_psi_time = new.start_time;
        for body in bodies.iter_mut() {
            body.com0[3] = st(ld(shift) + ld(body.com0[3]));
        }
        new
    }

    /// The finish's time advance (`FUN_008F7B60`): psi += the game's step length (simulation
    /// `+0x18` += `+0x1C`).
    pub fn step_end(&mut self) {
        self.current_psi_time = st(ld(self.current_psi_time) + ld(self.physics_delta_time));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The capture `20261103_new-game-first-mission-start`: simulation `0x20007400` holds psi
    /// `0x4263CABB` and the game's step `0x3C88164F` (`+0x18`, `+0x1C`); world `0x20007800` holds the
    /// step info `+0x190` {`0x4263B9B8`, `0x4263CABB`, `0x3C881800`, `0x4270C674`}, the gravity per
    /// substep `+0x1B0` (0, `0xBD191B00`, 0, 0) and per step `+0x1C0` (0, `0xBE191B00`, 0, 0), substepDt
    /// `+0x2AC` `0x3B881800`, substepInv `+0x2B0` `0x4370C674` and the flag bytes `+0x2C5`..`+0x2C7`
    /// (0, 0, 1). The step began at the step info's start; the finish since moved psi to its end.
    #[test]
    fn step_begin_reproduces_the_captured_step() {
        let mut world = World { current_psi_time: f32::from_bits(0x4263_B9B8), ..World::default() };
        let step = world.step_begin(f32::from_bits(0x3C88_164F), &mut []);
        let i = step.info;
        assert_eq!([i.start_time, i.end_time, i.delta_time, i.inv_delta_time].map(f32::to_bits), [0x4263_B9B8, 0x4263_CABB, 0x3C88_1800, 0x4270_C674]);
        assert_eq!(step.global_accel_per_step.map(f32::to_bits), [0, 0xBE19_1B00, 0, 0]);
        assert_eq!(step.global_accel_per_substep.map(f32::to_bits), [0, 0xBD19_1B00, 0, 0]);
        assert_eq!(step.substep_delta_time.to_bits(), 0x3B88_1800);
        assert_eq!(step.substep_inv_delta_time.to_bits(), 0x4370_C674);
        assert_eq!((world.solver_info.deactivation_select_flags, world.solver_info.deactivation_integrate_counter), ([0, 0], 1));
        world.step_end();
        assert_eq!(world.current_psi_time.to_bits(), 0x4263_CABB);
    }

    /// The gate of `FUN_008D5F80`: from the captured tau `0x3F666666` and damping `0x3F8CCCCD` it
    /// gives the derived fields the capture `20261103_new-game-first-mission-start` holds at solver
    /// info `0x200079A0` `+0x0C` and `+0x30`..`+0x5C`.
    #[test]
    fn the_tau_and_damping_setter_reproduces_the_captured_solver_info() {
        let si = World::default().solver_info;
        assert_eq!([si.tau, si.damping, si.friction_tau].map(f32::to_bits), [0x3F66_6666, 0x3F8C_CCCD, 0x3EE6_6666]);
        assert_eq!(si.integrate_velocity_factor.map(f32::to_bits), [0x3F51_745C; 4]);
        assert_eq!(si.inv_integrate_velocity_factor.map(f32::to_bits), [0x3F9C_71C8; 4]);
        assert_eq!(
            [si.damp_div_tau, si.tau_div_damp, si.damp_div_friction_tau, si.friction_tau_div_damp].map(f32::to_bits),
            [0x3F9C_71C8, 0x3F51_745C, 0x401C_71C8, 0x3ED1_745C]
        );
    }

    /// From 63 s on a step starts again at 33 s with the length it had, and a body's start time moves
    /// with it.
    #[test]
    fn the_clock_resets_at_63_seconds() {
        let mut world = World { current_psi_time: 63.0, ..World::default() };
        let mut body = Motion::new([0.0, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
        body.com0[3] = 62.5;
        let dt = 1.0 / 60.0;
        let step = world.step_begin(dt, &mut [&mut body]);
        let d = st(ld(st(ld(dt) + 63.0)) - 63.0);
        assert_eq!(step.info, StepInfo { start_time: 33.0, end_time: st(ld(d) + 33.0), delta_time: d, inv_delta_time: st(1.0 / ld(d)) });
        assert_eq!(body.com0[3], 32.5);
        assert_eq!(world.current_psi_time, 33.0);
        world.step_end();
        assert_eq!(world.current_psi_time, st(33.0 + ld(dt)));
    }

    /// The select flags over 16 steps: flag 0 bit 0 turns at counts 4 and 12, bit 1 at 8 and 16, and
    /// flag 1 turns at 16, when the counter starts again.
    #[test]
    fn the_deactivation_flags_turn_on_their_counts() {
        let mut world = World::default();
        let mut seen = Vec::new();
        for _ in 0..16 {
            world.step_begin(1.0 / 60.0, &mut []);
            let si = &world.solver_info;
            seen.push((si.deactivation_select_flags, si.deactivation_integrate_counter));
        }
        assert_eq!(seen[3], ([1, 0], 4));
        assert_eq!(seen[7], ([3, 0], 8));
        assert_eq!(seen[11], ([2, 0], 12));
        assert_eq!(seen[15], ([0, 1], 0));
    }
}

/// The exe's own bytes against the port's setter: `mercs2_probe fn-vectors` runs `0x8D5F80` on the spec's cases
/// (`tests/fn_vectors/008d5f80.yaml` -> `.vec`), and the test feeds the same tau and damping to
/// [`SolverInfo::set_tau_and_damping`] and compares the whole object bit for bit.
#[cfg(test)]
mod fn_vectors {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The signalling-NaN rule (BRIEF_LANE.md "Signalling NaNs"): see `cylinder::fn_vectors::is_signalling`.
    fn is_signalling(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// The top fraction bit set on each NaN float at `offsets` of `buf` (the signalling-NaN rule).
    fn quieted(buf: &[u8], offsets: &[usize]) -> Vec<u8> {
        let mut out = buf.to_vec();
        for &o in offsets {
            let b = word(buf, o);
            if b & 0x7F80_0000 == 0x7F80_0000 && b & 0x007F_FFFF != 0 {
                out[o..o + 4].copy_from_slice(&(b | 0x0040_0000).to_le_bytes());
            }
        }
        out
    }

    /// The invalid-operation NaN (BRIEF_LANE.md "The NaN an invalid operation gives"): an invalid operation gives
    /// `0xFFC00000` on any x86 processor and `0x7FC00000` on the arm64 test machine for the same Rust. The words of
    /// `port` at `offsets` that are exactly `0x7FC00000` where `exe` holds exactly `0xFFC00000` are set to `0xFFC00000`;
    /// no other word, and not the pair the other way round, is changed.
    fn same_invalid_nans(exe: &[u8], port: &[u8], offsets: &[usize]) -> Vec<u8> {
        let mut out = port.to_vec();
        for &o in offsets {
            if word(exe, o) == 0xFFC0_0000 && word(port, o) == 0x7FC0_0000 {
                out[o..o + 4].copy_from_slice(&0xFFC0_0000u32.to_le_bytes());
            }
        }
        out
    }

    fn put(b: &mut [u8], off: usize, x: f32) {
        b[off..off + 4].copy_from_slice(&x.to_le_bytes());
    }

    /// `fn_008d5f80_set_tau_and_damping`: `0x8D5F80` on all 343 rows (300 generated, the edge rows among them: zeros,
    /// the ends of the range, infinities and NaNs). The words it writes are compared with the port's fields; the rest of
    /// the object is the exe's input, and the test checks the exe left it as it was.
    #[test]
    fn fn_008d5f80_set_tau_and_damping() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/008d5f80.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x008d5f80"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert_eq!(v.cases.len(), 343);
        // the words the exe writes: tau, damping, frictionTau, the two lane arrays, and the four derived fields
        const WRITTEN: [usize; 15] = [0x04, 0x08, 0x0C, 0x30, 0x34, 0x38, 0x3C, 0x40, 0x44, 0x48, 0x4C, 0x50, 0x54, 0x58, 0x5C];
        let mut snan_rows = 0;
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let (inp, out) = (&c.inputs[0], &c.outputs[0]);
            let (tau, damping) = (c.input_f32(1), c.input_f32(2));
            let mut s = World::default().solver_info;
            s.set_tau_and_damping(tau, damping);
            let mut want = inp.clone();
            put(&mut want, 0x04, s.tau);
            put(&mut want, 0x08, s.damping);
            put(&mut want, 0x0C, s.friction_tau);
            for k in 0..4 {
                put(&mut want, 0x30 + 4 * k, s.integrate_velocity_factor[k]);
                put(&mut want, 0x40 + 4 * k, s.inv_integrate_velocity_factor[k]);
            }
            put(&mut want, 0x50, s.damp_div_tau);
            put(&mut want, 0x54, s.tau_div_damp);
            put(&mut want, 0x58, s.damp_div_friction_tau);
            put(&mut want, 0x5C, s.friction_tau_div_damp);
            let snan_row = is_signalling(tau.to_bits()) || is_signalling(damping.to_bits());
            let (got, expect) = if snan_row {
                snan_rows += 1;
                (quieted(out, &WRITTEN), quieted(&want, &WRITTEN))
            } else {
                (out.clone(), want)
            };
            let expect = same_invalid_nans(&got, &expect, &WRITTEN);
            assert_eq!(got, expect, "case {} the object", c.index);
        }
        assert!(snan_rows > 0, "the signalling-NaN rule is exercised by some rows");
    }
}
