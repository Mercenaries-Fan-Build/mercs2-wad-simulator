//! The frame clock: the timer object `0xD6CE58` (`[0x1175D34]`), its step `0x4F5530`, the frame step `0x4C16E0`
//! that publishes it, the master update's counters (`0x4C14F0`), and the `[framerate]` settings that select its
//! mode (`0x4F4AA0`, `0x4F53B0`). One game step per frame on the frame's own measured time.
//! Notes: <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/scheduler_tick_code_map.md>

/// `[0xBCD278]`: the step of a timer that is not running.
pub const NOT_RUNNING_DT: f32 = f32::from_bits(0x3C88_8889);
/// `[0xB977F8]`: the shortest frame the step takes, and the sim dt at or under which it is 0.
pub const DT_MIN: f32 = f32::from_bits(0x38D1_B717);
/// `[0xB92B58]`: the longest frame.
pub const DT_MAX: f32 = f32::from_bits(0x3DCC_CCCD);
/// `[0xBEAB10]`: the sim dt's floor, after the time scale.
pub const DT_FLOOR: f32 = f32::from_bits(0x3BA3_D70A);
/// `[0xBEAAAC]`: the tick counters' ticks a second.
pub const TICKS_PER_SECOND: f32 = 3000.0;
/// `[0xDFDDC8]`: the master update's counter, milliseconds a second.
pub const MS_PER_SECOND: f32 = 1000.0;
/// `[0xB9854C]`: what the second scale grows by when the timer asks (`+0x44`).
pub const SECOND_SCALE_RAMP: f32 = f32::from_bits(0x3E4C_CCCD);
/// `[0xB977D0]`: `[0xD1E63C]` without a fixed-step controller.
pub const NO_CONTROLLER_RATE: f32 = 30.0;
/// `[0xB9C174]`: the lowest `rate`, and the defaults of the two smoothing percentages.
pub const RATE_FLOOR: f32 = 10.0;
/// `[0xB92870]`: the highest smoothing percentage.
pub const PERCENT_MAX: f32 = 100.0;

/// The `[framerate]` settings `0x175186C..0x175189A` (defaults `0x4F4AA0`; read by `0x4F4DB0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameRate {
    /// `[0x175186C]`: 0 variable, 1 adaptive, 2 hybrid.
    pub mode: i32,
    /// `[0x1751870]`: the mode while networked (`[0xDFBD75]`).
    pub net_mode: i32,
    /// `[0x1751874]`: steps a second of the fixed-step modes.
    pub rate: f32,
    /// `[0x1751878]`, `[0x175187C]`: the fewest and most steps a frame (`0x290A000`, `0x4CEF80`).
    pub min_steps: i32,
    pub max_steps: i32,
    /// `[0x1751880]`, `[0x1751884]`: the same while networked.
    pub net_min_steps: i32,
    pub net_max_steps: i32,
    /// `[0x1751888]`, `[0x175188C]`: percentages the controller's margins take (`0x4F561A`, `0x4F562C`).
    pub margin_up: f32,
    pub margin_down: f32,
    /// `[0x1751890]`, `[0x1751894]`: seconds the controller waits before it changes its steps.
    pub wait_down: f32,
    pub wait_up: f32,
    /// `[0x1751898]`.
    pub b898: bool,
    /// `[0x1751899]`: the frame cap `0x4F59A0` posts the flip without waiting.
    pub no_wait: bool,
    /// `[0x175189A]`: the controller averages every step (`+0x1C`).
    pub strict: bool,
}

impl Default for FrameRate {
    /// `0x4F4AA0`.
    fn default() -> Self {
        Self {
            mode: 2,
            net_mode: 0,
            rate: 60.0,
            min_steps: 1,
            max_steps: 6,
            net_min_steps: 2,
            net_max_steps: 6,
            margin_up: RATE_FLOOR,
            margin_down: RATE_FLOOR,
            wait_down: 1.0,
            wait_up: 0.0,
            b898: false,
            no_wait: true,
            strict: false,
        }
    }
}

impl FrameRate {
    /// The names `Preset` takes, in the order of `0x4F53B0`'s cases 1..7 (strings `0xBB14A0..0xBB14F0`).
    pub const PRESETS: [&'static str; 7] = ["Variable", "Basic VSYNC", "Fixed 20", "Fixed 30", "Strict Adaptive", "Loose Adaptive", "Loose Hybrid 30"];

    /// `0x4F53B0(n)`: the defaults, then preset `n` (1..7); another `n` leaves the defaults.
    pub fn preset(n: i32) -> Self {
        let mut f = Self::default();
        match n {
            1 => f.mode = 0,
            2 => {
                f.mode = 1;
                (f.wait_down, f.margin_down, f.margin_up) = (0.0, 0.0, 0.0);
            }
            3 | 4 => {
                let steps = if n == 3 { 3 } else { 2 };
                f.mode = 1;
                (f.min_steps, f.net_min_steps, f.net_max_steps, f.max_steps) = (steps, steps, steps, steps);
            }
            5 => {
                f.mode = 1;
                f.strict = true;
            }
            6 => f.mode = 1,
            7 => {
                f.mode = 2;
                (f.min_steps, f.max_steps) = (1, 2);
            }
            _ => {}
        }
        f
    }

    /// `0x4F52C3..0x4F53A2`, the reader's last clamps: the rate's floor, the most steps at least the fewest, the
    /// margins within 0..100 and the wait down within 0..10.
    pub fn clamp(&mut self) {
        if RATE_FLOOR > self.rate {
            self.rate = RATE_FLOOR;
        }
        if self.min_steps > self.max_steps {
            self.max_steps = self.min_steps;
        }
        if self.net_min_steps > self.net_max_steps {
            self.net_max_steps = self.net_min_steps;
        }
        let within = |v: f32, hi: f32| if 0.0 > v { 0.0 } else if v > hi { hi } else { v };
        self.margin_down = within(self.margin_down, PERCENT_MAX);
        self.margin_up = within(self.margin_up, PERCENT_MAX);
        // `0x4F5371`: `0 > v` stores 0; `v > 10` stores `[0xB9C174]`; a NaN is kept.
        let v = self.wait_down;
        self.wait_down = if 0.0 > v { 0.0 } else if v > RATE_FLOOR { RATE_FLOOR } else { v };
    }

    fn mode_for(&self, networked: bool) -> i32 {
        if networked {
            self.net_mode
        } else {
            self.mode
        }
    }

    /// `0x4F54F0` (`0x290A000`): the fewest steps a frame.
    pub fn fewest_steps(&self, networked: bool) -> i32 {
        match self.mode_for(networked) {
            1 | 2 if networked => self.net_min_steps,
            1 | 2 => self.min_steps,
            _ => 1,
        }
    }

    /// `0x4F54B0` (`0x4CEF80`, reached through the SecuROM slot `0x24E3C50`): the most steps a frame.
    pub fn most_steps(&self, networked: bool) -> i32 {
        match self.mode_for(networked) {
            1 | 2 if networked => self.net_max_steps,
            1 | 2 => self.max_steps,
            _ => 1,
        }
    }
}

/// The frame's clock: the timer's fields, what `0x4C16E0` publishes, and the master update's counters.
#[derive(Clone, Copy, Debug)]
pub struct Time {
    /// `[0x1175A90]` (timer `+0x1C`): the sim dt every system the master update runs is given.
    pub dt: f32,
    /// `[0xD26394]` (timer `+0x20`): the frame's time before the time scale and the pause.
    pub frame_dt: f32,
    /// `[0x1176048]`: the measured time of the frame before, which this frame's step read.
    pub real_dt: f32,
    /// Timer `+0x18`: the sim time summed since the timer started.
    pub elapsed: f32,
    /// Timer `+0x10`: the steps the frame's dt holds; `+0x14` the steps of the fixed-step modes.
    pub steps: i32,
    pub substeps: i32,
    /// `[0x1175D2A]`: the timer runs (`0x4F5BC0`; `0x4F5BD0` stops it).
    pub running: bool,
    /// `[0x1175D2B]`: the sim dt is 0.
    pub zero_dt: bool,
    /// `[0x1175D38]`: the mode the step ran in.
    pub mode: i32,
    /// `[0xDFBD75]`: a networked session (written by `0x6CECF0`).
    pub networked: bool,
    /// `[[0x1175CDC]+0x3C]`: the time scale `Sys.SetTimeScale` sets (`0x5E4E70`).
    pub timescale: f32,
    /// `[0xDFDC98]`: what both dts are divided by.
    pub second_scale: f32,
    /// Timer `+0x44` is 1: the second scale has taken its ramp.
    pub ramp_done: bool,
    /// `[0xDCBAD4]`, `[0xDCBAE8]`: the tick counters, 3000 a second of sim and of frame time, fraction dropped.
    pub main_ticks: u32,
    pub real_ticks: u32,
    /// `[0xDCBADC]`, `[0xDCBAF0]`: their scales.
    pub main_tick_scale: f32,
    pub real_tick_scale: f32,
    /// `[0x11765BC]`: master updates run.
    pub tick: u64,
    /// `[0x11765CC]`, `[0x198DC48]`: the master update's milliseconds and their carried fraction.
    pub ms: u32,
    pub ms_carry: f32,
    /// `[0x17BBD00]`: layer-stack ticks.
    pub layer_ticks: u32,
    /// `[0xD1E63C]`: the controller's rate over its steps, 30 without one; `[0xD1EA6C]` the rate.
    pub step_rate: f32,
    pub rate: f32,
    /// The `[framerate]` settings.
    pub frame_rate: FrameRate,
    /// The mode 1 controller's unported line is printed.
    pub mode_1_reported: bool,
}

impl Default for Time {
    /// The timer before it starts: the step it would take, `[0xBCD278]`. The second scale 1.0 with its ramp
    /// taken, as in the unpacked image and every capture (INFERRED static: the image was taken from a process).
    fn default() -> Self {
        Self {
            dt: NOT_RUNNING_DT,
            frame_dt: NOT_RUNNING_DT,
            real_dt: 0.0,
            elapsed: 0.0,
            steps: 1,
            substeps: 1,
            running: false,
            zero_dt: false,
            mode: 0,
            networked: false,
            timescale: 1.0,
            second_scale: 1.0,
            ramp_done: true,
            main_ticks: 0,
            real_ticks: 0,
            main_tick_scale: 1.0,
            real_tick_scale: 1.0,
            tick: 0,
            ms: 0,
            ms_carry: 0.0,
            layer_ticks: 0,
            step_rate: NO_CONTROLLER_RATE,
            rate: 60.0,
            frame_rate: FrameRate::preset(1),
            mode_1_reported: false,
        }
    }
}

impl Time {
    /// A clock on `frame_rate`, not yet running.
    pub fn new(frame_rate: FrameRate) -> Self {
        Self { frame_rate, ..Self::default() }
    }

    /// Timer vtable `+0x14`, `0x4F5BC0`: the sim time restarts and the timer runs.
    pub fn start(&mut self) {
        self.elapsed = 0.0;
        self.running = true;
    }

    /// Timer vtable `+0x18`, `0x4F5BD0`: the timer stops.
    pub fn stop(&mut self) {
        self.running = false;
    }

    /// `0x4C16E0`: the timer's step on the frame before's measured time `real_dt`, then the published dts and the
    /// two tick counters (`0x4C1743..0x4C17A0`). `paused` is the pause byte `[0x1175A8D]`; `in_state` is 1 unless
    /// the game state `[[0x1175C7C]+4]` is one of the four `0x4C1708..0x4C171D` names (read only while networked).
    pub fn frame_step(&mut self, real_dt: f32, paused: bool, in_state: bool) {
        self.real_dt = real_dt;
        self.step_timer(real_dt, paused, in_state);
        let main = (self.dt * TICKS_PER_SECOND) as i32 as f32 * self.main_tick_scale;
        self.main_ticks = self.main_ticks.wrapping_add(main as i32 as u32);
        let real = (self.frame_dt * TICKS_PER_SECOND) as i32 as f32 * self.real_tick_scale;
        self.real_ticks = self.real_ticks.wrapping_add(real as i32 as u32);
    }

    /// `0x4C14F0`'s counters, before `0x84AE70` and the layer stack: the frame counter and the milliseconds, the
    /// fraction carried.
    pub fn master_tick(&mut self) {
        let x = self.dt * MS_PER_SECOND + self.ms_carry;
        self.tick += 1;
        let whole = x as i32;
        self.ms = self.ms.wrapping_add(whole as u32);
        self.ms_carry = x - whole as f32;
        self.layer_ticks = self.layer_ticks.wrapping_add(1);
    }

    /// `Sys.MainTimeStamp` / `Sys.TimeStampGetElapsed`'s clock: `[0xDCBAD4]` in seconds.
    pub fn main_stamp(&self) -> f64 {
        f64::from(self.main_ticks) / f64::from(TICKS_PER_SECOND)
    }

    /// `0x4F5530`.
    fn step_timer(&mut self, real_dt: f32, paused: bool, in_state: bool) {
        if !self.running {
            self.elapsed = 0.0;
            (self.steps, self.substeps) = (1, 1);
            (self.dt, self.frame_dt) = (NOT_RUNNING_DT, NOT_RUNNING_DT);
            return;
        }
        let cfg = self.frame_rate;
        let mode = cfg.mode_for(self.networked);
        // `0x4F5589..0x4F566D`: the fixed-step controller is built for mode 1 and torn down otherwise; it is not
        // ported (the mode 1 arm), so there is none to tear down and the steps stay as they are.
        self.mode = mode;
        self.step_rate = NO_CONTROLLER_RATE;
        self.rate = cfg.rate;
        match mode {
            0 => {
                let d = if DT_MIN > real_dt {
                    DT_MIN
                } else if real_dt > DT_MAX {
                    DT_MAX
                } else {
                    real_dt
                };
                (self.steps, self.substeps) = (1, 1);
                self.dt = d;
            }
            1 => {
                if !std::mem::replace(&mut self.mode_1_reported, true) {
                    println!("[unported] 0x004F4BC0 the framerate's mode 1 (adaptive) fixed-step controller: its frame average 0x4F5D40 reads the ring through the SecuROM slot 0x4F5DD0 (0x24F02D0), a stub in every capture, which the splice emulator runs without reading the ring; the step keeps its last dt and steps (the switch's default arm)");
                }
            }
            2 => {
                self.steps = 1;
                let inv = 1.0 / cfg.rate;
                let most = cfg.most_steps(self.networked);
                self.substeps = cfg.fewest_steps(self.networked);
                while self.substeps <= most {
                    let d = self.substeps as f32 * inv;
                    self.dt = d;
                    if d > real_dt {
                        break;
                    }
                    self.substeps += 1;
                }
                if self.substeps > most {
                    self.substeps = most;
                    self.dt = if DT_MIN > real_dt {
                        DT_MIN
                    } else if real_dt > DT_MAX {
                        DT_MAX
                    } else {
                        real_dt
                    };
                }
            }
            _ => {}
        }
        self.frame_dt = self.steps as f32 * self.dt;
        if !self.networked {
            self.dt *= self.timescale;
            if DT_FLOOR > self.dt {
                self.dt = DT_FLOOR;
            }
            // `0x4F5831`: `comiss` 1e-4 against the dt; an unordered compare keeps it.
            if paused || DT_MIN >= self.dt {
                self.dt = 0.0;
            }
        } else if paused && in_state {
            self.dt = 0.0;
        }
        // `0x6CECF0` hands the steps back unchanged without a client session (`+0xC` = 1); the clamp after it.
        let limit = if matches!(mode, 1 | 2) { cfg.most_steps(self.networked) } else { 1 } + 1;
        let n = self.steps.clamp(0, limit.max(0));
        self.dt *= n as f32;
        self.elapsed += self.dt;
        self.zero_dt = self.dt == 0.0;
        if !self.ramp_done {
            self.second_scale += SECOND_SCALE_RAMP;
            self.ramp_done = true;
        }
        let inv = 1.0 / self.second_scale;
        self.frame_dt *= inv;
        self.dt *= inv;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running() -> Time {
        let mut t = Time::default();
        t.start();
        t
    }

    /// The ada55455 pmc capture: a 2.66 ms frame gives the 5 ms floor, and the frame dt keeps the measured time;
    /// the flying-winch capture: 16.02 ms passes as it is (`f1_dump_constants.txt`).
    #[test]
    fn mode_0_takes_the_frame_with_the_floor_after_the_scale() {
        let mut t = running();
        let real = f32::from_bits(0x3B2E_8AC2);
        t.frame_step(real, false, true);
        assert_eq!((t.dt.to_bits(), t.frame_dt.to_bits()), (0x3BA3_D70A, 0x3B2E_8AC2));
        let real = f32::from_bits(0x3C83_3391);
        t.frame_step(real, false, true);
        assert_eq!((t.dt.to_bits(), t.frame_dt.to_bits()), (0x3C83_3391, 0x3C83_3391));
    }

    #[test]
    fn mode_0_clamps_to_a_tenth_and_pause_zeroes_only_the_sim_dt() {
        let mut t = running();
        t.frame_step(0.5, false, true);
        assert_eq!(t.dt, DT_MAX);
        t.frame_step(0.02, true, true);
        assert_eq!((t.dt, t.frame_dt, t.zero_dt), (0.0, 0.02, true));
    }

    /// `Sys.SetTimeScale(0)` leaves the floor: a time scale of 0 steps 5 ms a frame.
    #[test]
    fn a_time_scale_of_zero_still_steps_the_floor() {
        let mut t = running();
        t.timescale = 0.0;
        t.frame_step(0.02, false, true);
        assert_eq!(t.dt, DT_FLOOR);
    }

    #[test]
    fn a_timer_that_is_not_running_steps_a_sixtieth() {
        let mut t = Time::default();
        t.frame_step(0.5, true, true);
        assert_eq!((t.dt.to_bits(), t.frame_dt.to_bits()), (0x3C88_8889, 0x3C88_8889));
    }

    /// The original's clock over `supply/copter_winch_clock/1219_180629`, frames 3565 -> 3566: ms 24862 + the
    /// 18.7616 ms frame with carry 0.9145231 gives 24881 and carry 0.67612.
    #[test]
    fn the_master_update_counts_whole_milliseconds_and_carries_the_rest() {
        let mut t = running();
        t.ms = 24862;
        t.ms_carry = 0.914_523_1;
        t.dt = 0.018_761_6;
        t.master_tick();
        assert_eq!(t.ms, 24881);
        assert!((t.ms_carry - 0.676_120_76).abs() < 1e-6, "{}", t.ms_carry);
    }

    /// The tick counter drops each frame's fraction of a tick (`0x4C1762..0x4C1782`).
    #[test]
    fn the_tick_counter_drops_the_fraction_of_a_tick() {
        let mut t = running();
        for _ in 0..3 {
            t.frame_step(0.010_05, false, true);
        }
        assert_eq!(t.main_ticks, 90);
    }

    /// `0x4F53B0`: Variable is mode 0; the defaults (`0x4F4AA0`) are mode 2.
    #[test]
    fn the_variable_preset_is_mode_0_and_the_defaults_mode_2() {
        assert_eq!(FrameRate::preset(1).mode, 0);
        assert_eq!(FrameRate::default().mode, 2);
        assert_eq!(FrameRate::preset(7), FrameRate { min_steps: 1, max_steps: 2, ..FrameRate::default() });
    }

    /// The step bounds as `0x290A000` and `0x4CEF80` give them (the latter through the splice emulator,
    /// `f1_splice_24e3c50_*.txt`: 1 in mode 0, `[0x175187C]` in modes 1 and 2, `[0x1751884]` networked).
    #[test]
    fn the_step_bounds_follow_the_mode() {
        let mut f = FrameRate { min_steps: 11, max_steps: 22, net_min_steps: 33, net_max_steps: 44, net_mode: 1, ..FrameRate::preset(1) };
        assert_eq!((f.fewest_steps(false), f.most_steps(false)), (1, 1));
        assert_eq!((f.fewest_steps(true), f.most_steps(true)), (33, 44));
        f.mode = 2;
        assert_eq!((f.fewest_steps(false), f.most_steps(false)), (11, 22));
    }

    /// Mode 2: the first multiple of a step longer than the frame, within the bounds; past the most, the
    /// frame's own time.
    #[test]
    fn mode_2_takes_the_first_whole_step_past_the_frame() {
        let mut t = Time::new(FrameRate { min_steps: 1, max_steps: 2, ..FrameRate::default() });
        t.start();
        t.frame_step(0.020, false, true);
        assert_eq!((t.substeps, t.dt), (2, 2.0 * (1.0 / 60.0)));
        t.frame_step(0.050, false, true);
        assert_eq!((t.substeps, t.dt), (2, 0.050));
    }
}
