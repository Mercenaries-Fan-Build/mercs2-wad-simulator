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
        self.wait_down = self.wait_down.clamp(0.0, RATE_FLOOR);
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

    /// `0x4F54B0` (a SecuROM slot: `jmp [0x245A2C4]` to the thunk `0x24E3C50`, whose VM body gives the value): the most steps a frame.
    pub fn most_steps(&self, networked: bool) -> i32 {
        match self.mode_for(networked) {
            1 | 2 if networked => self.net_max_steps,
            1 | 2 => self.max_steps,
            _ => 1,
        }
    }
}

/// `[0xB97EEC]`: the percentage scale the controller's margins take (`0x4F560E`).
pub const MARGIN_SCALE: f32 = f32::from_bits(0x3C23_D70A);

/// Slots of a [`FrameRing`] (`0x4F4C45` masks the indices with 0xF).
pub const RING_SLOTS: usize = 16;

/// Slots of a controller's history (`0x4F4C21` masks the indices with 0xFF).
pub const HISTORY_SLOTS: usize = 256;

/// The 16 weights `0x4F5BF0` writes at ring `+0x58`, as the exe's own run gave them (`tests/fn_vectors/004f5bf0.vec`,
/// every row): `1 / (sqrt([0xBEAED0]) * [0xBEAECC])` times `pow([0xBEAEC0], x * x * [0xBEAEBC])` for `x` from `[0xBEAEC8]`
/// in steps of `[0xBEAEB8]` (`__libm_sse2_pow`, MSVCR80), each divided by their sum. The values depend on constants alone.
pub const RING_WEIGHT_BITS: [u32; RING_SLOTS] = [
    0x3AE8_A745, 0x3BB2_431A, 0x3C68_C887, 0x3D01_8467, 0x3D75_A07A, 0x3DC6_79C3, 0x3E08_A9C5, 0x3E20_602E, 0x3E20_602E, 0x3E08_A9C5, 0x3DC6_79C6, 0x3D75_A07C,
    0x3D01_8469, 0x3C68_C88B, 0x3BB2_4324, 0x3AE8_A74C,
];

/// The ring of the last 16 frame times of the mode 1 controller: the object at controller `+0x20` (`0x4F5BF0` builds it).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameRing {
    /// `+0`: the average is out of date.
    pub dirty: bool,
    /// `+4`: the weighted average of the slots in use.
    pub sum: f32,
    /// `+8`: the slot the next time goes in.
    pub head: i32,
    /// `+0xC`: the oldest slot in use.
    pub tail: i32,
    /// `+0x10`: the slots in use.
    pub count: i32,
    /// `+0x14`: every slot is in use.
    pub full: bool,
    /// `+0x18`: the times.
    pub data: [f32; RING_SLOTS],
    /// `+0x58`: the weights, oldest slot first.
    pub weights: [f32; RING_SLOTS],
}

impl Default for FrameRing {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameRing {
    /// `0x4F5BF0` (register `esi` = the ring): the flags, sum and indices cleared and the 16 weights ([`RING_WEIGHT_BITS`]).
    /// The slots at `+0x18` are not written by the exe; the port's start at 0.
    pub fn new() -> Self {
        Self {
            dirty: false,
            sum: 0.0,
            head: 0,
            tail: 0,
            count: 0,
            full: false,
            data: [0.0; RING_SLOTS],
            weights: RING_WEIGHT_BITS.map(f32::from_bits),
        }
    }

    /// `0x4F5DD0` (a SecuROM slot, `jmp [0x245A2B8]` to the VM entry `0x24F02D0`): the slots in use as two runs, each
    /// `(first slot, length)`, `None` when the exe writes a null pointer and a length of 0. The runs come from `head`,
    /// `tail` and `full` (the count at `+0x10` is not read): from the oldest slot to the head, or, when the head is not
    /// past the tail, to the end of the array and then from the start of the array to the head; a head on the tail is an
    /// empty ring unless `full` is set.
    pub fn segments(&self) -> [Option<(usize, usize)>; 2] {
        let head = (self.head as usize) & (RING_SLOTS - 1);
        let tail = (self.tail as usize) & (RING_SLOTS - 1);
        let run = |at: usize, n: usize| (n > 0).then_some((at, n));
        if head > tail {
            [run(tail, head - tail), None]
        } else if head == tail && !self.full {
            [None, None]
        } else {
            [run(tail, RING_SLOTS - tail), run(0, head)]
        }
    }

    /// `0x4F5D40` (stack argument = the ring, `ret 4`; the result in `xmm0`): when the ring is out of date, the sum of the
    /// slots in use times the weights, oldest first (`0x8405C0` over each run of [`FrameRing::segments`]); the flag is
    /// cleared. Returns the sum.
    pub fn average(&mut self) -> f32 {
        if self.dirty {
            self.sum = 0.0;
            let [first, second] = self.segments();
            let run = |s: Option<(usize, usize)>, w: usize| s.map_or(0.0, |(at, n)| weighted_sum(&self.data[at..at + n], &self.weights[w..w + n]));
            let a = run(first, 0);
            let b = run(second, first.map_or(0, |s| s.1));
            self.sum = b + a;
            self.dirty = false;
        }
        self.sum
    }

    /// The ring's part of the update `0x4F4BC0` (`0x4F4C3A..0x4F4C75`): a full ring drops its oldest time, `dt` takes the
    /// head slot, the ring is out of date.
    pub fn push(&mut self, dt: f32) {
        if self.full {
            self.tail = (self.tail.wrapping_add(1)) & 0xF;
            self.count = self.count.wrapping_sub(1);
            self.full = false;
        }
        self.data[(self.head as usize) & (RING_SLOTS - 1)] = dt;
        self.head = (self.head.wrapping_add(1)) & 0xF;
        if self.head == self.tail {
            self.full = true;
        }
        self.count = self.count.wrapping_add(1);
        self.dirty = true;
    }
}

/// `0x8405C0` (count in `eax`, the two arrays on the stack, `xmm0` the result): the sum of the products, taken in order
/// from 0.0, in single precision.
pub fn weighted_sum(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).fold(0.0, |sum, (x, y)| x * y + sum)
}

/// `cvttss2si`: truncation, with `0x80000000` for a value the integer cannot hold.
fn cvttss2si(v: f32) -> i32 {
    if v.is_nan() || v >= 2_147_483_648.0 || v < -2_147_483_648.0 {
        i32::MIN
    } else {
        v as i32
    }
}

/// The mode 1 frame-rate controller: the plain 0x8D8-byte object (no vtable) that `0x4F5530` keeps at timer `+0x28`,
/// built by `0x4F4B30` and updated by `0x4F4BC0` each frame. It holds the steps a frame takes and changes them when the
/// frame times the ring averages say a different count fits.
#[derive(Clone, Copy, Debug)]
pub struct FrameController {
    /// `+0`: steps a second, `[0x1751874]` truncated.
    pub rate: i32,
    /// `+4`, `+8`: the fewest and most steps a frame (`0x4F54F0`, `0x4F54B0`).
    pub fewest: i32,
    pub most: i32,
    /// `+0xC`: `[0x1751888]` times [`MARGIN_SCALE`]; seconds taken off every step count's threshold.
    pub margin_a: f32,
    /// `+0x10`: `[0x175188C]` times [`MARGIN_SCALE`]; taken off as well for a count under the current steps.
    pub margin_b: f32,
    /// `+0x14`: `[0x1751890]` times the rate; the frames wanting fewer steps that make it change.
    pub wait_fewer: f32,
    /// `+0x18`: `[0x1751894]` times the rate; the same for more steps.
    pub wait_more: f32,
    /// `+0x1C`, a byte (`[0x175189A]` zero-extended, stored whole by the constructor): not 0 compares the frame's own time, not
    /// the ring's average.
    pub strict: u8,
    /// `+0x20`: the last 16 frame times.
    pub ring: FrameRing,
    /// `+0xB8`: the steps a frame takes now.
    pub steps: i32,
    /// `+0xBC`: the fewest steps, as built.
    pub base_steps: i32,
    /// `+0xC0`: frames in a row that wanted fewer steps.
    pub fewer_frames: i32,
    /// `+0xC4`: frames in a row that wanted more.
    pub more_frames: i32,
    /// `+0xC8`, `+0xCC`, `+0xD0`, `+0xD4`: the history's write index, oldest index, count and full flag.
    pub history_head: i32,
    pub history_tail: i32,
    pub history_count: i32,
    pub history_full: bool,
    /// `+0xD8`: the 256 `(frame time, ring average)` pairs, 8 bytes each.
    pub history: [(f32, f32); HISTORY_SLOTS],
}

impl FrameController {
    /// `0x4F4B30` (`edi` = the object, eight stack arguments, `ret 0x20`), arguments in the exe's order: the rate, the fewest
    /// and most steps, the two margins `[+0xC, +0x10]`, the two waits `[+0x14, +0x18]` and the strict byte; the ring is
    /// built by `0x4F5BF0`, the steps are the fewest.
    pub fn new(rate: i32, fewest: i32, most: i32, margins: [f32; 2], waits: [f32; 2], strict: u8) -> Self {
        Self {
            rate,
            fewest,
            most,
            margin_a: margins[0],
            margin_b: margins[1],
            wait_fewer: waits[0],
            wait_more: waits[1],
            strict,
            ring: FrameRing::new(),
            steps: fewest,
            base_steps: fewest,
            fewer_frames: 0,
            more_frames: 0,
            history_head: 0,
            history_tail: 0,
            history_count: 0,
            history_full: false,
            history: [(0.0, 0.0); HISTORY_SLOTS],
        }
    }

    /// `0x4F4B30` as `0x4F55D1..0x4F563A` calls it for the `[framerate]` settings `cfg`: the rate truncated, the margins
    /// ([`FrameRate::margin_up`] is `[0x1751888]`, [`FrameRate::margin_down`] `[0x175188C]`) times [`MARGIN_SCALE`], the waits
    /// ([`FrameRate::wait_down`] is `[0x1751890]`, [`FrameRate::wait_up`] `[0x1751894]`) times the rate.
    pub fn from_settings(cfg: &FrameRate, fewest: i32, most: i32) -> Self {
        Self::new(
            cvttss2si(cfg.rate),
            fewest,
            most,
            [cfg.margin_up * MARGIN_SCALE, cfg.margin_down * MARGIN_SCALE],
            [cfg.rate * cfg.wait_down, cfg.rate * cfg.wait_up],
            u8::from(cfg.strict),
        )
    }

    /// `0x4F4BC0` (`esi` = the controller; the frame time `dt` and the `steps` the frame took on the stack, `ret 8`): each
    /// of the `steps` takes the frame time (at most `most / rate`) into the ring and the history; then the fewest
    /// step count whose threshold clears the ring's average (or, strict, the frame time) is compared with the current one,
    /// and after enough frames wanting the same change the current steps take it.
    pub fn update(&mut self, dt: f32, steps: i32) {
        let rate = self.rate as f32;
        let longest = self.most as f32 / rate;
        let mut dt = dt;
        if dt > longest {
            dt = longest;
        }
        let mut measure = dt;
        let mut left = steps;
        if steps > 0 {
            loop {
                if self.history_full {
                    self.history_tail = self.history_tail.wrapping_add(1) & 0xFF;
                    self.history_count = self.history_count.wrapping_sub(1);
                    self.history_full = false;
                }
                self.ring.push(dt);
                let average = self.ring.average();
                self.history[(self.history_head as usize) & (HISTORY_SLOTS - 1)] = (dt, average);
                self.history_head = self.history_head.wrapping_add(1) & 0xFF;
                if self.history_head == self.history_tail {
                    self.history_full = true;
                }
                self.history_count = self.history_count.wrapping_add(1);
                left -= 1;
                if left == 0 {
                    break;
                }
            }
        }
        if self.strict == 0 {
            measure = self.ring.average();
        }
        let inv = 1.0 / rate;
        let (margin_b, margin_a) = (self.margin_b * inv, self.margin_a * inv);
        let current = self.steps;
        let mut wanted = self.fewest;
        if wanted <= self.most {
            loop {
                let mut threshold = wanted as f32 * inv - margin_a;
                if wanted < current {
                    threshold -= margin_b;
                }
                if threshold >= measure {
                    break;
                }
                wanted += 1;
                if wanted > self.most {
                    wanted = self.most;
                    break;
                }
            }
        } else {
            wanted = self.most;
        }
        if wanted < current {
            self.fewer_frames = self.fewer_frames.wrapping_add(steps);
            self.more_frames = 0;
        } else if wanted > current {
            self.more_frames = self.more_frames.wrapping_add(steps);
            self.fewer_frames = 0;
        }
        if (self.fewer_frames as f32 > self.wait_fewer && wanted < current) || (self.more_frames as f32 > self.wait_more && wanted > current) {
            self.steps = wanted;
            self.fewer_frames = 0;
            self.more_frames = 0;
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
    /// Timer `+0x24`, a byte: the resets `0x4F5B30` and `0x4F5B70` clear it.
    pub flag_24: bool,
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
            flag_24: false,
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

    /// Timer vtable `+0x0C`, `0x4F5B30`: the timer's fields go back to a timer that has not stepped: the sim time 0,
    /// both step counts 1, the sim dt `[0xBCD278]` ([`NOT_RUNNING_DT`]), the frame dt `[0xB977F8]` ([`DT_MIN`]) and the
    /// byte `+0x24` ([`Time::flag_24`]) clear. The controller word at `+0x28` is cleared as well, which the port does
    /// not hold.
    pub fn reset(&mut self) {
        self.elapsed = 0.0;
        (self.steps, self.substeps) = (1, 1);
        self.dt = NOT_RUNNING_DT;
        self.frame_dt = DT_MIN;
        self.flag_24 = false;
    }

    /// Timer vtable `+0x10`, `0x4F5B70`: the mode-1 controller at `+0x28`, when there is one, is torn down
    /// (`0x4F5960`) and the fields go back as [`Time::reset`] sets them. The port holds no controller, so there is
    /// nothing to tear down.
    pub fn release(&mut self) {
        self.reset();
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

    /// `0x4F5530` as the game runs it: without the mode 1 controller, so a mode 1 step logs its `[unported]` line and
    /// keeps its last dt and steps.
    fn step_timer(&mut self, real_dt: f32, paused: bool, in_state: bool) {
        self.step_with(None, real_dt, paused, in_state);
    }

    /// `0x4F5530` with its mode 1 frame-rate controller, the object at timer `+0x28`, which the caller holds in
    /// `controller`: built for mode 1, torn down in another mode, and run for the frame. It belongs together with the
    /// present interval `0x4F59A0`, which holds each frame for the steps the controller takes; the game does not call it,
    /// because without that interval a frame steps more sim time than it lasts.
    pub fn step_timer_controlled(&mut self, controller: &mut Option<FrameController>, real_dt: f32, paused: bool, in_state: bool) {
        self.step_with(Some(controller), real_dt, paused, in_state);
    }

    /// The body of `0x4F5530`; `controller` is the timer's `+0x28` where the caller runs the mode 1 controller.
    fn step_with(&mut self, mut controller: Option<&mut Option<FrameController>>, real_dt: f32, paused: bool, in_state: bool) {
        if !self.running {
            self.elapsed = 0.0;
            (self.steps, self.substeps) = (1, 1);
            (self.dt, self.frame_dt) = (NOT_RUNNING_DT, NOT_RUNNING_DT);
            return;
        }
        let cfg = self.frame_rate;
        let mode = cfg.mode_for(self.networked);
        // `0x4F5589..0x4F566D`: the fixed-step controller is built for mode 1 (again when its fewest or most steps are not
        // the settings') and torn down otherwise; both set the step counts, to the fewest steps and to 1.
        if let Some(slot) = controller.as_deref_mut() {
            if mode == 1 {
                let (fewest, most) = (cfg.fewest_steps(self.networked), cfg.most_steps(self.networked));
                if !matches!(slot, Some(c) if c.fewest == fewest && c.most == most) {
                    *slot = Some(FrameController::from_settings(&cfg, fewest, most));
                    (self.steps, self.substeps) = (fewest, fewest);
                }
            } else if slot.take().is_some() {
                (self.steps, self.substeps) = (1, 1);
            }
        }
        self.mode = mode;
        // `0x4F5699`: the controller's rate over its current steps, as integers; the exe faults on a zero divisor (steps
        // are the fewest at least, which the reader clamps to 1..6), where the port keeps the last value.
        self.step_rate = match controller.as_deref().and_then(Option::as_ref) {
            None => NO_CONTROLLER_RATE,
            Some(c) => c.rate.checked_div(c.steps).map_or(self.step_rate, |q| q as f32),
        };
        self.rate = cfg.rate;
        match mode {
            0 => {
                // `0x4F57C3..0x4F57DA`; a NaN passes as `clamp` passes it.
                (self.steps, self.substeps) = (1, 1);
                self.dt = real_dt.clamp(DT_MIN, DT_MAX);
            }
            1 => {
                // `0x4F5780..0x4F57BB`: the controller takes the frame (`0x4F4BC0`) and gives the steps a frame takes; the
                // sim dt is the length of one step.
                if let Some(c) = controller.and_then(Option::as_mut) {
                    c.update(real_dt, self.steps);
                    (self.steps, self.substeps) = (c.steps, c.steps);
                    self.dt = 1.0 / cfg.rate;
                } else if !std::mem::replace(&mut self.mode_1_reported, true) {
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
                    self.dt = real_dt.clamp(DT_MIN, DT_MAX);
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
        // `0x4F58AD..0x4F58BB`: `ecx = most + 1` wraps, and a negative steps gives 0, else steps above `ecx` gives `ecx`,
        // which is negative when the most steps is -2 or less.
        let limit = (if matches!(mode, 1 | 2) { cfg.most_steps(self.networked) } else { 1 }).wrapping_add(1);
        let n = if self.steps < 0 { 0 } else if self.steps > limit { limit } else { self.steps };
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

    /// Mode 1 with its controller (presets 2 to 6): it is built on the first step, the fixed presets (3 and 4) keep their
    /// steps, each step is `1 / rate` long, and `[0xD1E63C]` is the rate over the steps (`0x4F5699`).
    #[test]
    fn mode_1_fixed_preset_steps_the_preset_count_of_one_rate_steps() {
        let mut t = Time::new(FrameRate::preset(3));
        t.start();
        let mut controller = None;
        t.step_timer_controlled(&mut controller, 0.05, false, true);
        assert!(controller.is_some());
        assert_eq!((t.steps, t.substeps, t.mode), (3, 3, 1));
        assert_eq!(t.dt, (1.0 / 60.0) * 3.0);
        assert_eq!(t.step_rate, 20.0);
        let mut f = FrameRate::preset(4);
        f.rate = 60.0;
        let mut t = Time::new(f);
        t.start();
        let mut controller = None;
        t.step_timer_controlled(&mut controller, 0.05, false, true);
        assert_eq!((t.steps, t.substeps, t.step_rate), (2, 2, 30.0));
    }

    /// The controller goes when the mode leaves 1 (`0x4F5655..0x4F566D`).
    #[test]
    fn the_controller_goes_when_the_mode_leaves_1() {
        let mut t = Time::new(FrameRate::preset(5));
        t.start();
        let mut controller = None;
        t.step_timer_controlled(&mut controller, 0.02, false, true);
        assert!(controller.is_some());
        t.frame_rate.mode = 0;
        t.step_timer_controlled(&mut controller, 0.02, false, true);
        assert!(controller.is_none());
        assert_eq!((t.steps, t.step_rate), (1, NO_CONTROLLER_RATE));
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

    /// The clock the game steps, for the defaults (preset 0) and presets 1 to 7 at 60 and 30 frames a second: mode 0 takes
    /// the frame's time; mode 1 (presets 2 to 6), whose controller the game does not run, keeps the dt of a new clock; mode 2
    /// takes the first whole multiple of `1 / 60` past the frame within its bounds, else the frame's time. One step a frame
    /// and `[0xD1E63C]` 30 in every mode.
    #[test]
    fn every_preset_steps_the_games_clock_by_its_modes_rule() {
        let inv = 1.0f32 / 60.0;
        for preset in 0..=7 {
            let cfg = FrameRate::preset(preset);
            for real in [1.0f32 / 60.0, 1.0 / 30.0] {
                let own = real.clamp(DT_MIN, DT_MAX);
                let (dt, substeps) = match cfg.mode {
                    0 => (own, 1),
                    1 => (NOT_RUNNING_DT, 1),
                    _ => (cfg.min_steps..=cfg.max_steps).find(|&k| k as f32 * inv > real).map_or((own, cfg.max_steps), |k| (k as f32 * inv, k)),
                };
                let mut t = Time::new(cfg);
                t.start();
                for frame in 0..600 {
                    t.frame_step(real, false, true);
                    let got = (t.dt.to_bits(), t.frame_dt.to_bits(), t.steps, t.substeps, t.step_rate.to_bits(), t.rate.to_bits());
                    let want = (dt.to_bits(), dt.to_bits(), 1, substeps, NO_CONTROLLER_RATE.to_bits(), 60.0f32.to_bits());
                    assert_eq!(got, want, "preset {preset}, {real} s frames, frame {frame}");
                }
            }
        }
    }
}

#[cfg(test)]
mod fn_vectors_i2_core_01 {
    //! `0x4F5530` against the exe's own bytes (`tests/fn_vectors/004f5530.yaml` and `004f5530_hybrid.yaml`, written by
    //! `mercs2_probe fn-vectors`): the step's private item `Time::step_timer`, on the timer object and globals each case
    //! gives, compared word by word with what the exe left.
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x004f5530"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    fn word(b: &[u8], o: usize) -> u32 {
        u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
    }

    /// An invalid operation gives `0xFFC00000` on any x86 processor and `0x7FC00000` on the arm64 machine the tests run on
    /// (BRIEF_LANE.md, "The NaN an invalid operation gives"); where the exe's word is exactly the first and the port's
    /// exactly the second they are the same result. Nothing else is loosened.
    fn same_f32(want: u32, got: u32) -> bool {
        want == got || (want == 0xFFC0_0000 && got == 0x7FC0_0000)
    }

    /// The port's `Time` as the case's globals hold it, and the step's three arguments `(real_dt, paused, in_state)`.
    /// Inputs in the spec's order: timer, real_dt, paused, in_state, `[0x1175D2A]` (running, zero dt), `[0xDFBD75]`, the
    /// `[framerate]` block, the clock object (time scale at `+0x3C`), its pointer, `[0xDFDC98]`, `[0x1175DA0]`,
    /// `[0x1176170]`, `[0x1175D38]`, `[0xD1E63C]`, `[0xD1EA6C]`.
    fn time_of(c: &Case) -> (Time, f32, bool, bool) {
        let (timer, cfg, ts) = (&c.inputs[0], &c.inputs[6], &c.inputs[7]);
        let f = |b: &[u8], o: usize| f32::from_bits(word(b, o));
        let frame_rate = FrameRate {
            mode: word(cfg, 0x00) as i32,
            net_mode: word(cfg, 0x04) as i32,
            rate: f(cfg, 0x08),
            min_steps: word(cfg, 0x0C) as i32,
            max_steps: word(cfg, 0x10) as i32,
            net_min_steps: word(cfg, 0x14) as i32,
            net_max_steps: word(cfg, 0x18) as i32,
            margin_up: f(cfg, 0x1C),
            margin_down: f(cfg, 0x20),
            wait_down: f(cfg, 0x24),
            wait_up: f(cfg, 0x28),
            b898: cfg[0x2C] != 0,
            no_wait: cfg[0x2D] != 0,
            strict: cfg[0x2E] != 0,
        };
        let t = Time {
            steps: word(timer, 0x10) as i32,
            substeps: word(timer, 0x14) as i32,
            elapsed: f(timer, 0x18),
            dt: f(timer, 0x1C),
            frame_dt: f(timer, 0x20),
            flag_24: timer[0x24] != 0,
            running: c.inputs[4][0] != 0,
            zero_dt: c.inputs[4][1] != 0,
            mode: word(&c.inputs[12], 0) as i32,
            networked: c.inputs[5][0] != 0,
            timescale: f(ts, 0x3C),
            second_scale: f(&c.inputs[9], 0),
            ramp_done: word(timer, 0x44) == 1,
            step_rate: f(&c.inputs[13], 0),
            rate: f(&c.inputs[14], 0),
            frame_rate,
            ..Time::default()
        };
        (t, f(&c.inputs[1], 0), word(&c.inputs[2], 0) & 0xFF != 0, word(&c.inputs[3], 0) & 0xFF != 0)
    }

    fn check(text: &str, rows: usize) {
        let v = load(text);
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len() - ok.len()), (rows, 0));
        let (mut not_running, mut stepped) = (0, 0);
        for c in ok {
            let (mut t, real_dt, paused, in_state) = time_of(c);
            let was = t;
            t.step_timer(real_dt, paused, in_state);
            let (timer, rz) = (&c.outputs[0], &c.outputs[1]);
            let n = c.index;
            let before = &c.inputs[0];
            assert_eq!(word(timer, 0x10), t.steps as u32, "case {n} +0x10 steps");
            assert_eq!(word(timer, 0x14), t.substeps as u32, "case {n} +0x14 substeps");
            for (o, want, name) in [(0x18, t.elapsed, "sim time"), (0x1C, t.dt, "sim dt"), (0x20, t.frame_dt, "frame dt")] {
                assert!(same_f32(word(timer, o), want.to_bits()), "case {n} +{o:#X} {name}: exe {:#010X}, port {:#010X}", word(timer, o), want.to_bits());
            }
            assert_eq!(&timer[0x24..0x44], &before[0x24..0x44], "case {n} the timer's bytes +0x24..+0x44 (the controller pointer and the critical section) are untouched");
            assert_eq!(word(timer, 0x44) == 1, t.ramp_done, "case {n} +0x44 the ramp word is 1 exactly when it is taken");
            if !was.ramp_done {
                assert!(word(timer, 0x44) == 1 || !t.running, "case {n} +0x44 set when the timer runs");
            }
            assert_eq!(&timer[0x48..], &before[0x48..], "case {n} the timer's bytes past +0x48 are untouched");
            assert_eq!(rz[0] != 0, t.running, "case {n} [0x1175D2A]");
            assert_eq!(rz[1] != 0, t.zero_dt, "case {n} [0x1175D2B]");
            assert_eq!(word(&c.outputs[2], 0), t.mode as u32, "case {n} [0x1175D38]");
            assert!(same_f32(word(&c.outputs[3], 0), t.step_rate.to_bits()), "case {n} [0xD1E63C]");
            assert!(same_f32(word(&c.outputs[4], 0), t.rate.to_bits()), "case {n} [0xD1EA6C]");
            assert!(same_f32(word(&c.outputs[5], 0), t.second_scale.to_bits()), "case {n} [0xDFDC98]");
            if was.running {
                stepped += 1;
            } else {
                not_running += 1;
            }
        }
        assert!(stepped > 0 && not_running > 0, "the cases reach the not-running return and the step");
    }

    /// `0x4F5530`, `Time::step_timer`, framerate mode 0 (Variable) and the default arm (any other mode): the timer object, the
    /// pause and in-state bytes, the running byte, the networked byte, the `[framerate]` block, the time scale and the second
    /// scale are read; the timer's step counts and times, `[0x1175D2B]`, `[0x1175D38]`, `[0xD1E63C]`, `[0xD1EA6C]` and
    /// `[0xDFDC98]` are written. PARTIAL: the mode 1 controller arm, a non-zero `[0x1175DA0]` / `[0x1176170]` (the calls
    /// `0x50C830` and `0x6C8F20`, which the port does not make), a non-zero controller pointer `+0x28`, and the networked
    /// session's answer of `0x6CECF0` (the spec replaces it by the identity on the steps) are not compared.
    #[test]
    fn fn_004f5530_step_timer_variable_and_default_arm() {
        check(include_str!("../tests/fn_vectors/004f5530.vec"), 400);
    }

    /// `0x4F5530`, `Time::step_timer`, framerate mode 2 (hybrid): the arm that takes the first whole multiple of `1 / rate`
    /// over the frame, within the fewest and most steps (`0x4F54F0`, `0x4F54B0`, which the harness runs as the image has
    /// them). The same PARTIAL as above.
    #[test]
    fn fn_004f5530_hybrid_step_timer() {
        check(include_str!("../tests/fn_vectors/004f5530_hybrid.vec"), 401);
    }
}

#[cfg(test)]
mod fn_vectors_w_timer {
    //! `0x4F5530` in framerate mode 1 against the exe's own bytes (`tests/fn_vectors/004f5530_mode1.yaml`: a controller at timer
    //! `+0x28`; `004f5530_mode1_new.yaml`: none): `Time::step_timer_controlled`, on the timer object, controller and globals
    //! each case gives, compared word by word with what the exe left.
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The first two rows of each run end `fault`: the harness resolves the VM's own slots `0x02A40048` (row 0) and `0x02A4001C`
    /// (row 1) at their first reads, inside the run (`# via: 0 | slot 0x02A40048 … bytes of body differ from the file` in the
    /// file's header); every later row runs the entries as resolved. Those two rows are not compared.
    fn load(text: &str, rows: usize) -> Vec<Case> {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x004f5530"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases[..2].iter().all(|c| c.end == End::Fault), "rows 0 and 1 are the slot resolutions");
        assert!(v.cases[0].detail.contains("0x029D0E95") && v.cases[1].detail.contains("0x004062B2"), "the two faults are the VM's: {:?}", [&v.cases[0].detail, &v.cases[1].detail]);
        for via in [
            "# via: 0 | slot 0x02A40048 -> 0x03C0F278 (dump chris-jacobs-mid-mission, 162 bytes of body differ from the file)",
            "# via: 1 | slot 0x02A4001C -> 0x03C0F120 (dump chris-jacobs-mid-mission, 29 bytes of body differ from the file)",
        ] {
            assert!(text.contains(via), "the header says rows 0 and 1 resolved the VM's slots: {via}");
        }
        let ok: Vec<Case> = v.cases.iter().skip(2).filter(|c| c.end == End::Returned).cloned().collect();
        assert_eq!((ok.len(), v.cases.len() - 2 - ok.len()), (rows, 0), "every row after the first two returned");
        ok
    }

    fn word(b: &[u8], o: usize) -> u32 {
        u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
    }

    fn f(b: &[u8], o: usize) -> f32 {
        f32::from_bits(word(b, o))
    }

    /// An invalid operation gives `0xFFC00000` on any x86 processor and `0x7FC00000` on the arm64 machine the tests run on
    /// (BRIEF_LANE.md, "The NaN an invalid operation gives"); where the exe's word is exactly the first and the port's
    /// exactly the second they are the same result. Nothing else is loosened.
    fn same_f32(want: u32, got: u32) -> bool {
        want == got || (want == 0xFFC0_0000 && got == 0x7FC0_0000)
    }

    /// The port's controller from the first `0x218` bytes of the exe's object.
    fn controller_of(b: &[u8]) -> FrameController {
        let mut c = FrameController::new(word(b, 0) as i32, word(b, 4) as i32, word(b, 8) as i32, [f(b, 0xC), f(b, 0x10)], [f(b, 0x14), f(b, 0x18)], b[0x1C]);
        c.ring = FrameRing {
            dirty: b[0x20] != 0,
            sum: f(b, 0x24),
            head: word(b, 0x28) as i32,
            tail: word(b, 0x2C) as i32,
            count: word(b, 0x30) as i32,
            full: b[0x34] != 0,
            data: std::array::from_fn(|i| f(b, 0x38 + 4 * i)),
            weights: std::array::from_fn(|i| f(b, 0x78 + 4 * i)),
        };
        c.steps = word(b, 0xB8) as i32;
        c.base_steps = word(b, 0xBC) as i32;
        c.fewer_frames = word(b, 0xC0) as i32;
        c.more_frames = word(b, 0xC4) as i32;
        c.history_head = word(b, 0xC8) as i32;
        c.history_tail = word(b, 0xCC) as i32;
        c.history_count = word(b, 0xD0) as i32;
        c.history_full = b[0xD4] != 0;
        c
    }

    /// The first `0x218` bytes of the port's controller, as `controller_of` reads them.
    fn bytes_of(c: &FrameController) -> Vec<u8> {
        let mut b = vec![0u8; 0x218];
        let mut put = |o: usize, w: u32| b[o..o + 4].copy_from_slice(&w.to_le_bytes());
        put(0, c.rate as u32);
        put(4, c.fewest as u32);
        put(8, c.most as u32);
        put(0xC, c.margin_a.to_bits());
        put(0x10, c.margin_b.to_bits());
        put(0x14, c.wait_fewer.to_bits());
        put(0x18, c.wait_more.to_bits());
        put(0x24, c.ring.sum.to_bits());
        put(0x28, c.ring.head as u32);
        put(0x2C, c.ring.tail as u32);
        put(0x30, c.ring.count as u32);
        for i in 0..RING_SLOTS {
            put(0x38 + 4 * i, c.ring.data[i].to_bits());
            put(0x78 + 4 * i, c.ring.weights[i].to_bits());
        }
        for (o, w) in [(0xB8, c.steps), (0xBC, c.base_steps), (0xC0, c.fewer_frames), (0xC4, c.more_frames), (0xC8, c.history_head), (0xCC, c.history_tail), (0xD0, c.history_count)] {
            put(o, w as u32);
        }
        for i in 0..40 {
            put(0xD8 + 8 * i, c.history[i].0.to_bits());
            put(0xDC + 8 * i, c.history[i].1.to_bits());
        }
        b[0x1C] = c.strict;
        b[0x20] = u8::from(c.ring.dirty);
        b[0x34] = u8::from(c.ring.full);
        b[0xD4] = u8::from(c.history_full);
        b
    }

    /// Run the port's step on the inputs of a case. `at` is the index of the timer in the case's inputs (0 without the controller
    /// object in front of it); the others follow in the specs' order.
    fn run(c: &Case, at: usize) -> (Time, Option<FrameController>) {
        let (timer, cfg, ts) = (&c.inputs[at], &c.inputs[at + 6], &c.inputs[at + 7]);
        let frame_rate = FrameRate {
            mode: word(cfg, 0x00) as i32,
            net_mode: word(cfg, 0x04) as i32,
            rate: f(cfg, 0x08),
            min_steps: word(cfg, 0x0C) as i32,
            max_steps: word(cfg, 0x10) as i32,
            net_min_steps: word(cfg, 0x14) as i32,
            net_max_steps: word(cfg, 0x18) as i32,
            margin_up: f(cfg, 0x1C),
            margin_down: f(cfg, 0x20),
            wait_down: f(cfg, 0x24),
            wait_up: f(cfg, 0x28),
            b898: cfg[0x2C] != 0,
            no_wait: cfg[0x2D] != 0,
            strict: cfg[0x2E] != 0,
        };
        let mut controller = (word(timer, 0x28) != 0).then(|| controller_of(&c.inputs[0]));
        let mut t = Time {
            steps: word(timer, 0x10) as i32,
            substeps: word(timer, 0x14) as i32,
            elapsed: f(timer, 0x18),
            dt: f(timer, 0x1C),
            frame_dt: f(timer, 0x20),
            running: c.inputs[at + 4][0] != 0,
            zero_dt: c.inputs[at + 4][1] != 0,
            mode: word(&c.inputs[at + 12], 0) as i32,
            networked: c.inputs[at + 5][0] != 0,
            timescale: f(ts, 0x3C),
            second_scale: f(&c.inputs[at + 9], 0),
            ramp_done: word(timer, 0x44) == 1,
            step_rate: f(&c.inputs[at + 13], 0),
            rate: f(&c.inputs[at + 14], 0),
            frame_rate,
            ..Time::default()
        };
        let (real_dt, paused, in_state) = (f(&c.inputs[at + 1], 0), word(&c.inputs[at + 2], 0) & 0xFF != 0, word(&c.inputs[at + 3], 0) & 0xFF != 0);
        // The controller's update loops over the timer's steps: the specs give 1..6.
        assert!((0..=6).contains(&t.steps), "case {} steps {}", c.index, t.steps);
        t.step_timer_controlled(&mut controller, real_dt, paused, in_state);
        (t, controller)
    }

    /// The exe's timer words and globals against the port's, the outputs in the specs' order from `at`: the timer, then the
    /// running bytes, `[0x1175D38]`, `[0xD1E63C]`, `[0xD1EA6C]` and `[0xDFDC98]`.
    fn compare(c: &Case, at: usize, o: usize, t: &Time, controller: &Option<FrameController>) {
        let (timer, before) = (&c.outputs[0], &c.inputs[at]);
        let n = c.index;
        assert_eq!(word(timer, 0x10), t.steps as u32, "case {n} +0x10 steps");
        assert_eq!(word(timer, 0x14), t.substeps as u32, "case {n} +0x14 substeps");
        for (o, want, name) in [(0x18, t.elapsed, "sim time"), (0x1C, t.dt, "sim dt"), (0x20, t.frame_dt, "frame dt")] {
            assert!(same_f32(word(timer, o), want.to_bits()), "case {n} +{o:#X} {name}: exe {:#010X}, port {:#010X}", word(timer, o), want.to_bits());
        }
        assert_eq!(word(timer, 0x28) != 0, controller.is_some(), "case {n} +0x28 the controller is there");
        assert_eq!(&timer[0x24..0x28], &before[0x24..0x28], "case {n} +0x24 is untouched");
        assert_eq!(&timer[0x2C..0x44], &before[0x2C..0x44], "case {n} the critical section is untouched");
        assert_eq!(word(timer, 0x44) == 1, t.ramp_done, "case {n} +0x44 the ramp word");
        assert_eq!(&timer[0x48..], &before[0x48..], "case {n} the bytes past +0x48 are untouched");
        let rz = &c.outputs[o + 1];
        assert_eq!((rz[0] != 0, rz[1] != 0), (t.running, t.zero_dt), "case {n} [0x1175D2A]");
        assert_eq!(word(&c.outputs[o + 2], 0), t.mode as u32, "case {n} [0x1175D38]");
        assert!(same_f32(word(&c.outputs[o + 3], 0), t.step_rate.to_bits()), "case {n} [0xD1E63C]: exe {:#010X}, port {:#010X}", word(&c.outputs[o + 3], 0), t.step_rate.to_bits());
        assert!(same_f32(word(&c.outputs[o + 4], 0), t.rate.to_bits()), "case {n} [0xD1EA6C]");
        assert!(same_f32(word(&c.outputs[o + 5], 0), t.second_scale.to_bits()), "case {n} [0xDFDC98]");
    }

    /// `0x4F5530`, `Time::step_timer_controlled`, framerate mode 1 with a controller at timer `+0x28` (and the rows of other modes that tear
    /// it down): kept when its fewest and most steps are the settings' (`0x4F559D..0x4F55AC`), else torn down and built again
    /// (`0x4F55B6..0x4F563F`); the controller's bytes are compared when the exe kept the object. PARTIAL: a non-zero
    /// `[0x1175DA0]` / `[0x1176170]` and the networked session's answer of `0x6CECF0` are not compared (the spec replaces it by
    /// the identity on the steps).
    #[test]
    fn fn_004f5530_mode1_step_timer_with_a_controller() {
        let (mut kept, mut rebuilt, mut dropped) = (0, 0, 0);
        for c in load(include_str!("../tests/fn_vectors/004f5530_mode1.vec"), 120) {
            let (t, controller) = run(&c, 1);
            compare(&c, 1, 1, &t, &controller);
            let (before, after) = (word(&c.inputs[1], 0x28), word(&c.outputs[0], 0x28));
            if after == before && before != 0 {
                kept += 1;
                let want = bytes_of(&controller.expect("the exe kept the controller"));
                let got = &c.outputs[1];
                for o in (0..0x218).step_by(4) {
                    assert!(same_f32(word(got, o), word(&want, o)), "case {} controller +{o:#X}: exe {:#010X}, port {:#010X}", c.index, word(got, o), word(&want, o));
                }
            } else {
                // The teardown `0x4F5960` (a VM entry) leaves the object's bytes as they were but the ring's head, tail and full
                // flag, which it clears; the object is freed, so the port holds nothing of it.
                let mut want = c.inputs[0].clone();
                want[0x28..0x30].fill(0);
                want[0x34] = 0;
                assert_eq!(&c.outputs[1], &want, "case {} the torn-down object's bytes", c.index);
                if after == 0 {
                    dropped += 1;
                } else {
                    rebuilt += 1;
                }
            }
        }
        assert!(kept > 0 && rebuilt > 0 && dropped > 0, "the cases keep, rebuild and drop the controller: {kept} {rebuilt} {dropped}");
    }

    /// `0x4F5530`, `Time::step_timer_controlled`, framerate mode 1 with no controller: built from the settings (`0x4F55BB..0x4F563F`) and
    /// run for the frame. The same PARTIAL as above. The new object is captured at the bump allocator's first block, `0x0C000000`
    /// (the word the exe leaves at timer `+0x28`), and its `0x218` bytes are compared with the port's after that frame.
    #[test]
    fn fn_004f5530_mode1_new_step_timer_builds_the_controller() {
        let mut built = 0;
        for c in load(include_str!("../tests/fn_vectors/004f5530_mode1_new.vec"), 114) {
            let (t, controller) = run(&c, 0);
            compare(&c, 0, 0, &t, &controller);
            if let Some(ctl) = &controller {
                assert_eq!(word(&c.outputs[0], 0x28), 0x0C00_0000, "case {} the object is the captured block", c.index);
                let (want, got) = (bytes_of(ctl), &c.outputs[6]);
                assert_eq!(got.len(), want.len());
                for o in (0..want.len()).step_by(4) {
                    assert!(same_f32(word(got, o), word(&want, o)), "case {} new controller +{o:#X}: exe {:#010X}, port {:#010X}", c.index, word(got, o), word(&want, o));
                }
                built += 1;
            }
        }
        assert!(built > 0, "the cases build a controller");
    }
}
