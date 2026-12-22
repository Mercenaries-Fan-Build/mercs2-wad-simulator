//! The voice pool: allocation, **priority-steal**, and the **16-state instance FSM**.
//!
//! **Oracle (audio_code_map.md §1, §3.1, §3.5, §8):** the PC build has **no hardware voice pool** —
//! the entire `PalSoundXenonVoiceManager::{CreateVoice,DeleteVoice,KillOldVoice,…}` family has *no PC
//! counterpart*. Waves are software-mixed into one streaming DirectSound buffer, and contention is
//! handled purely in shared code via:
//! * `PalSoundInstance::GetLowestPrioritySound` **`FUN_00837830`** — victim selection.
//! * `PalSoundInstance::StealWave` **`FUN_00837c50`** — wave→Stop(1), state→3/2, `FUN_008387b0` detach.
//! * `PalSoundInstance::GetWavePriority` **`~0x00837e30`** (Ghidra gap; string `0xbe2120`).
//!
//! The per-instance lifetime is `PalSoundInstance::Update` **`FUN_00836c70`** (a ~3 KB state machine
//! with 8 inlined scope-named sub-passes: CalcSubmitValues / CreateWave / WaveUpdate / MaxDistCheck /
//! StopCheck / WaveSubmitValues / CheckFinished) driving the instance state byte at **`+0x88`**
//! (`0 starting / 1 playing / 2 finished / 3 steal-pending`). The high-level Pg per-instance machine
//! is `FUN_006036c0` (1127 B). [`InstanceState`] is the union of both: a **16-state** lifecycle whose
//! variants each carry a `// oracle:` note back to a `+0x88` value or an inlined sub-pass.

/// The 16-state sound-instance FSM.
///
/// The exe stores a compact state byte at instance `+0x88` (4 values); the richer lifecycle here
/// unrolls the inlined sub-passes of `FUN_00836c70` and the Pg-level machine `FUN_006036c0` into
/// distinct, testable states. The `+0x88` mapping is noted per variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum InstanceState {
    /// Slot unused / available for allocation. oracle: not yet an instance.
    Free = 0,
    /// Allocated from the pool ring (`FUN_00834660`), parameters bound, not yet started.
    Allocated = 1,
    /// Waiting out the distance start-delay (`+0x70`, `FUN_008369e0`). oracle: `+0x88 == 0`.
    StartDelay = 2,
    /// Start latched; about to create its wave. oracle: `+0x88 == 0` (starting).
    Starting = 3,
    /// CreateWave sub-pass — wave object built/format-bound. oracle: inlined `CreateWave`.
    CreatingWave = 4,
    /// Actively playing (submitting samples each mix). oracle: `+0x88 == 1` (playing).
    Playing = 5,
    /// Playing and set to loop at end-of-wave rather than finish. oracle: `+0x88 == 1`, loop flag.
    Looping = 6,
    /// Volume being pulled down by a category duck/fade while still audible. oracle: WaveSubmitValues.
    Ducked = 7,
    /// Held (system pause / `Sound.PauseSound`); cursor frozen. oracle: Pg UpdatePause `FUN_006079c0`.
    Paused = 8,
    /// Fading toward stop (explicit `StopSound` with a fade). oracle: StopCheck sub-pass.
    FadingOut = 9,
    /// Marked as a steal victim; wave being stopped for a higher-priority cue.
    /// oracle: `StealWave` `FUN_00837c50`, `+0x88 == 3`.
    StealPending = 10,
    /// Stop requested, wave being torn down. oracle: `PalSoundInstance::Reset` `FUN_00836be0`, `+0x88 == 2`.
    Stopping = 11,
    /// Culled because it went past `max_dist`. oracle: `MaxDistCheck` inlined pass.
    MaxDistCulled = 12,
    /// Wave reached its natural end. oracle: `CheckFinished` sub-pass, `+0x88 == 2` (finished).
    Finished = 13,
    /// Wave detached from its source (`FUN_008387b0`); instance about to free.
    Detaching = 14,
    /// Reaped by the source reap loop (`FUN_00838670`); returns to [`Free`](Self::Free) next tick.
    Reaped = 15,
}

impl InstanceState {
    /// Is the voice producing samples this tick? (Playing/Looping/Ducked/FadingOut all submit.)
    pub fn is_audible(&self) -> bool {
        matches!(
            self,
            InstanceState::Playing
                | InstanceState::Looping
                | InstanceState::Ducked
                | InstanceState::FadingOut
        )
    }

    /// Has the instance reached a terminal state the pool can recycle?
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            InstanceState::Finished
                | InstanceState::MaxDistCulled
                | InstanceState::Detaching
                | InstanceState::Reaped
        )
    }

    /// The compact `+0x88` state byte the exe would store for this lifecycle state.
    pub fn engine_state_byte(&self) -> u8 {
        match self {
            InstanceState::Playing | InstanceState::Looping | InstanceState::Ducked => 1,
            InstanceState::Stopping
            | InstanceState::Finished
            | InstanceState::MaxDistCulled
            | InstanceState::FadingOut => 2,
            InstanceState::StealPending => 3,
            _ => 0,
        }
    }
}

/// A stable handle to a voice slot in the [`VoicePool`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VoiceId(pub u32);

/// Parameters to start one voice — the fields the mixer and the steal logic need. Populated from a
/// resolved [`crate::sounddb::CueEntry`] plus per-emitter overrides.
#[derive(Clone, Debug)]
pub struct VoiceRequest {
    /// Resolved cue GUID (for diagnostics / VO cancel-by-cue).
    pub cue_guid: u32,
    /// Steal priority (higher wins). oracle: `GetWavePriority`.
    pub priority: u8,
    /// Category id (indexes [`crate::categories::Categories`]).
    pub category: u8,
    /// Base linear gain before category/attenuation.
    pub gain: f32,
    /// True if the voice loops until stopped.
    pub looping: bool,
    /// True if 3D-positional (panned/attenuated).
    pub positional: bool,
    /// Start delay in seconds (distance / speed-of-sound); `StartDelay` until it elapses.
    pub start_delay: f32,
}

impl Default for VoiceRequest {
    fn default() -> Self {
        VoiceRequest {
            cue_guid: 0,
            priority: 128,
            category: 0,
            gain: 1.0,
            looping: false,
            positional: false,
            start_delay: 0.0,
        }
    }
}

/// A single voice slot. Mixing state (the sample source, cursor, computed pan/atten) lives in the
/// mixer; this carries the FSM-relevant fields.
#[derive(Clone, Debug)]
pub struct Voice {
    pub id: VoiceId,
    pub state: InstanceState,
    pub cue_guid: u32,
    pub priority: u8,
    pub category: u8,
    /// Base gain (0..1).
    pub gain: f32,
    /// Current fade/duck multiplier applied on top of `gain` (1.0 = none).
    pub fade: f32,
    pub looping: bool,
    pub positional: bool,
    /// Remaining start delay in seconds.
    pub start_delay: f32,
    /// Age in seconds since the voice entered [`InstanceState::Playing`] (tie-breaker for steal).
    pub age: f32,
}

impl Voice {
    fn free(id: VoiceId) -> Voice {
        Voice {
            id,
            state: InstanceState::Free,
            cue_guid: 0,
            priority: 0,
            category: 0,
            gain: 0.0,
            fade: 1.0,
            looping: false,
            positional: false,
            start_delay: 0.0,
            age: 0.0,
        }
    }
}

/// The fixed-capacity voice pool: the port's side of the exe's sound instance pool. The capacity is configurable here.
#[derive(Clone, Debug)]
pub struct VoicePool {
    voices: Vec<Voice>,
    /// The instance allocator whose `+0xAC` ring ([`InstanceAllocator::recycled`]) hands slots out in release order
    /// (`FUN_00834660` pops it, `FUN_008346E0` pushes onto it). The ring holds a slot's index plus one: the exe's ring
    /// holds instance pointers and returns 0 for an empty ring, so a slot id of 0 is held as 1. The `+0x7C` ring is
    /// the stream region nodes' and the pool does not use it.
    alloc: InstanceAllocator,
}

impl VoicePool {
    /// The pool size the engine builds. It is not the exe's: the descriptor `FUN_006067B0` builds asks for `0x180` =
    /// 384 sound instances (`+0x10A`, the capacity of the `+0xAC` ring).
    pub const DEFAULT_CAPACITY: usize = 160;

    /// A pool with `capacity` slots, all [`InstanceState::Free`]. The instance ring is filled in slot order, slot 0 at
    /// the head: `FUN_00833E80` builds the `[+0x10A]` instances in order and pushes each at the tail of the `+0xAC`
    /// ring (inline, `0x834378..0x8343CA`); that ring's capacity is the instance count (`FUN_00833950` gives the `+0xAC`
    /// ring and `+0x10A` the same argument).
    pub fn new(capacity: usize) -> VoicePool {
        let voices: Vec<Voice> = (0..capacity)
            .map(|i| Voice::free(VoiceId(i as u32)))
            .collect();
        let mut alloc = InstanceAllocator {
            free: Ring::new(0),
            recycled: Ring::new(i32::try_from(capacity).unwrap_or(i32::MAX)),
            destroy_on_release: 0,
            live: 0,
            outstanding: 0,
        };
        for v in &voices {
            alloc.recycled.push(v.id.0.wrapping_add(1));
        }
        VoicePool { voices, alloc }
    }

    /// Total slot count.
    pub fn capacity(&self) -> usize {
        self.voices.len()
    }

    /// Currently non-free voices.
    pub fn active_count(&self) -> usize {
        self.voices
            .iter()
            .filter(|v| v.state != InstanceState::Free)
            .count()
    }

    /// Immutable access to a voice slot.
    pub fn get(&self, id: VoiceId) -> Option<&Voice> {
        self.voices.get(id.0 as usize)
    }
    /// Mutable access to a voice in use; `None` for a [`Free`](InstanceState::Free) slot. A free slot is on the instance
    /// ring already: taking it out of `Free` from outside would have [`tick`](Self::tick) push it a second time. This
    /// also guards [`stop`](Self::stop), the `mark_*` signals and the engine's pause.
    pub fn get_mut(&mut self, id: VoiceId) -> Option<&mut Voice> {
        self.voices
            .get_mut(id.0 as usize)
            .filter(|v| v.state != InstanceState::Free)
    }

    /// Iterate active voices.
    pub fn iter_active(&self) -> impl Iterator<Item = &Voice> {
        self.voices
            .iter()
            .filter(|v| v.state != InstanceState::Free)
    }

    /// `PalSoundInstance::GetLowestPrioritySound` (`FUN_00837830`): the *stealable* voice with the
    /// lowest priority. Ties broken by **oldest** (largest `age`) — the exe's KillOldVoice bias.
    /// Free/terminal/steal-pending slots are not victims. Returns `None` if nothing is stealable.
    pub fn get_lowest_priority(&self) -> Option<VoiceId> {
        self.voices
            .iter()
            .filter(|v| {
                v.state != InstanceState::Free
                    && v.state != InstanceState::StealPending
                    && !v.state.is_terminal()
            })
            .min_by(|a, b| {
                a.priority
                    .cmp(&b.priority)
                    .then(b.age.total_cmp(&a.age)) // older loses ties
            })
            .map(|v| v.id)
    }

    /// Acquire a voice for `req`.
    ///
    /// 1. Take the slot at the head of the instance ring (`FUN_00834660`, as `FUN_00840280` and `FUN_0083BEC0` do): the
    ///    slot that has been free longest. A voice goes back on the ring's tail when it is reaped ([`tick`](Self::tick)).
    /// 2. Otherwise pick the lowest-priority active voice (`get_lowest_priority`). If its priority is
    ///    **strictly less** than the request's, **steal** it (`StealWave` `FUN_00837c50`) and reuse
    ///    the slot; if not, the request is denied. This step is the port's: on an empty ring `FUN_00834660` returns 0
    ///    and `FUN_00840280` then starts nothing.
    pub fn acquire(&mut self, req: &VoiceRequest) -> Option<VoiceId> {
        // 1. the head of the instance ring
        let popped = self.alloc.pop_instance();
        if popped != 0 {
            if let Some(v) = self.voices.get_mut(popped.wrapping_sub(1) as usize) {
                let id = v.id;
                Self::start_voice(v, req);
                return Some(id);
            }
        }
        // 2. steal the lowest-priority voice if we outrank it
        let victim = self.get_lowest_priority()?;
        let victim_prio = self.voices[victim.0 as usize].priority;
        if req.priority <= victim_prio {
            return None; // cannot outrank the field — cue is dropped, faithful to the exe
        }
        // StealWave: stop + detach the victim, then reuse the slot.
        {
            let v = &mut self.voices[victim.0 as usize];
            v.state = InstanceState::StealPending;
        }
        let v = &mut self.voices[victim.0 as usize];
        Self::start_voice(v, req);
        Some(victim)
    }

    fn start_voice(v: &mut Voice, req: &VoiceRequest) {
        v.cue_guid = req.cue_guid;
        v.priority = req.priority;
        v.category = req.category;
        v.gain = req.gain;
        v.fade = 1.0;
        v.looping = req.looping;
        v.positional = req.positional;
        v.start_delay = req.start_delay;
        v.age = 0.0;
        v.state = if req.start_delay > 0.0 {
            InstanceState::StartDelay
        } else {
            InstanceState::Starting
        };
    }

    /// Request a stop on a voice (`Sound.StopSound`). With `fade > 0` it enters [`FadingOut`];
    /// otherwise it goes straight to [`Stopping`]. (InstanceState `+0x88` → 2.)
    pub fn stop(&mut self, id: VoiceId, fade: bool) {
        if let Some(v) = self.get_mut(id) {
            v.state = if fade {
                InstanceState::FadingOut
            } else {
                InstanceState::Stopping
            };
        }
    }

    /// Advance every voice's FSM by `dt` seconds. This is the shared-code half of
    /// `PalSoundInstance::Update` (`FUN_00836c70`): resolve start delays, promote Starting→Playing,
    /// tear down Stopping/Finished, and recycle terminal slots to Free. Sample production and the
    /// end-of-wave `CheckFinished` signal come from the mixer, which flips a voice to
    /// [`Finished`](InstanceState::Finished) via [`mark_finished`](Self::mark_finished).
    pub fn tick(&mut self, dt: f32) {
        let alloc = &mut self.alloc;
        for v in &mut self.voices {
            match v.state {
                InstanceState::StartDelay => {
                    v.start_delay -= dt;
                    if v.start_delay <= 0.0 {
                        v.state = InstanceState::Starting;
                    }
                }
                InstanceState::Starting => {
                    v.state = InstanceState::CreatingWave;
                }
                InstanceState::CreatingWave => {
                    v.state = if v.looping {
                        InstanceState::Looping
                    } else {
                        InstanceState::Playing
                    };
                }
                InstanceState::Playing | InstanceState::Looping | InstanceState::Ducked => {
                    v.age += dt;
                }
                InstanceState::FadingOut => {
                    v.age += dt;
                    v.fade -= dt * 4.0; // ~0.25 s stop fade
                    if v.fade <= 0.0 {
                        v.fade = 0.0;
                        v.state = InstanceState::Stopping;
                    }
                }
                InstanceState::StealPending | InstanceState::Stopping => {
                    v.state = InstanceState::Detaching;
                }
                InstanceState::Finished
                | InstanceState::MaxDistCulled
                | InstanceState::Detaching => {
                    v.state = InstanceState::Reaped;
                }
                InstanceState::Reaped => {
                    *v = Voice::free(v.id);
                    // `FUN_008346E0` (and inline in `FUN_0083FEE0`, `0x84012B..0x84017E`): the released instance goes
                    // onto the instance ring's tail.
                    alloc.recycle(v.id.0.wrapping_add(1));
                }
                InstanceState::Free | InstanceState::Paused | InstanceState::Allocated => {}
            }
        }
    }

    /// The mixer signals a wave reached its end (`CheckFinished`): finish it, or restart if looping.
    pub fn mark_finished(&mut self, id: VoiceId) {
        if let Some(v) = self.get_mut(id) {
            if v.looping {
                v.age = 0.0; // loop: keep playing
            } else {
                v.state = InstanceState::Finished;
            }
        }
    }

    /// The mixer signals a positional voice went past `max_dist` (`MaxDistCheck`).
    pub fn mark_maxdist(&mut self, id: VoiceId) {
        if let Some(v) = self.get_mut(id) {
            v.state = InstanceState::MaxDistCulled;
        }
    }
}

/// A ring FIFO of `u32` ids, the exe's layout read from the ring's base: count `+0`, capacity `+4`, full byte `+8`,
/// head `+0xC`, tail `+0x10`, data pointer `+0x14`. The instance allocator (at `[0x1176400]`) embeds nine of them, built
/// by `FUN_00833950` (bases `+4`, `+0x1C`, `+0x34`, `+0x4C`, `+0x64`, `+0x7C`, `+0x94`, `+0xAC`, `+0xC4`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ring {
    /// Entries held (`+0`); signed, the exe adds and subtracts without a bound.
    pub count: i32,
    /// Slots in `data` (`+4`); the exe divides by it, so a push or a pop that steps a zero-capacity ring faults there.
    /// The one such ring the port builds is the pool's unused `+0x7C` ring ([`InstanceAllocator::free`]).
    pub cap: i32,
    /// Set when head meets tail after a push (`+8`).
    pub full: u8,
    /// Index of the next entry out (`+0xC`).
    pub head: i32,
    /// Index of the next free slot (`+0x10`).
    pub tail: i32,
    /// The slots (`+0x14`, a pointer in the exe).
    pub data: Vec<u32>,
}

impl Ring {
    /// An empty ring of `cap` slots, all zero: `FUN_00834988` (reached through the splice `0x834980`, which stores `cap`
    /// at `+4`) after its allocation (`count`, `full`, `head`, `tail` zero, slots `0..cap` written 0). A `cap` of zero
    /// or below is kept as given and writes no slots, as the exe's signed loop (`jle` at `0x8349AB`) does.
    pub fn new(cap: i32) -> Ring {
        Ring { count: 0, cap, full: 0, head: 0, tail: 0, data: vec![0; cap.max(0) as usize] }
    }

    /// `(i + 1) mod cap` with the signed divide the exe uses; a zero capacity (a fault in the exe) leaves `i + 1`.
    fn step(&self, i: i32) -> i32 {
        i.wrapping_add(1).checked_rem(self.cap).unwrap_or_else(|| i.wrapping_add(1))
    }

    /// The pop shared by `FUN_008344F0` (ring at `+4`), `FUN_00834520` (`+0x4C`), `FUN_00834550` (`+0x7C`, under the
    /// lock at `+0x110`), `FUN_00834610` (`+0x94`), `FUN_00834660` (`+0xAC`) and `FUN_00834720` (`+0xC4`): 0 when the
    /// ring is not full and head
    /// equals tail, else the slot at head, head advanced modulo the capacity, count down one, full cleared.
    pub fn pop(&mut self) -> u32 {
        if self.full == 0 && self.tail == self.head {
            return 0;
        }
        let v = self.data.get(self.head as usize).copied().unwrap_or(0);
        self.head = self.step(self.head);
        self.count = self.count.wrapping_sub(1);
        self.full = 0;
        v
    }

    /// `FUN_00834930` (value in `edi`): when full, the slot at head is dropped first (head advanced) and returned;
    /// the value goes in at tail, tail advances, count goes up one, and full is set when head then meets tail.
    /// Returns the dropped value, 0 when nothing was dropped.
    pub fn push(&mut self, value: u32) -> u32 {
        let mut dropped = 0;
        if self.full != 0 {
            dropped = self.data.get(self.head as usize).copied().unwrap_or(0);
            self.head = self.step(self.head);
        }
        if let Some(slot) = self.data.get_mut(self.tail as usize) {
            *slot = value;
        }
        let next = self.step(self.tail);
        self.count = self.count.wrapping_add(1);
        let met = self.head == next;
        self.tail = next;
        if met {
            self.full = 1;
        }
        dropped
    }
}

/// The parts of the instance allocator (`PalInstanceAllocator`, the object whose rings `FUN_008344F0` .. `FUN_00834930`
/// work) that its pop and release functions read and write. It pools two kinds of object here: stream region nodes
/// (`+0x7C`: [`pop_free`](Self::pop_free), [`release`](Self::release)) and sound instances (`+0xAC`:
/// [`pop_instance`](Self::pop_instance), [`recycle`](Self::recycle)). [`VoicePool`] uses the sound instances' half.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstanceAllocator {
    /// The stream region nodes' ring (`+0x7C`; the stream table's `FUN_0082D4B0` pops it). No port code uses it.
    pub free: Ring,
    /// The sound instances' ring (`+0xAC`): filled by `FUN_00833E80`, popped by `FUN_00834660`, and `FUN_008346E0`
    /// pushes a recycled instance back onto it.
    pub recycled: Ring,
    /// Pooling-disabled byte (`+0x128`): non-zero destroys a released region node, zero returns it to `free`.
    pub destroy_on_release: u8,
    /// Region nodes alive (`+0x130`, a `u16`).
    pub live: u16,
    /// Sound instances handed out and not yet recycled (`+0x148`).
    pub outstanding: u32,
}

impl InstanceAllocator {
    /// `FUN_00834550`: the next free region node from the ring at `+0x7C` (the critical section at `+0x110` around it
    /// has no counterpart in a single-threaded owner); 0 when none.
    pub fn pop_free(&mut self) -> u32 {
        self.free.pop()
    }

    /// The allocator-side half of `FUN_00834660` (allocator in `ecx`, no lock): the sound instance at the head of the
    /// `+0xAC` ring, 0 when the ring is empty. For a non-null instance one onto `outstanding`; the exe then also writes
    /// -1.0 (`[0xDFDB5C]`) to the instance's `+0x84` and links its `+0x1C` node at the front of the list at `+0x13C`,
    /// which lives in the instances' own memory.
    pub fn pop_instance(&mut self) -> u32 {
        let instance = self.recycled.pop();
        if instance != 0 {
            self.outstanding = self.outstanding.wrapping_add(1);
        }
        instance
    }

    /// `FUN_008345C0` (region node in `eax`): with a non-null node, `destroy_on_release` non-zero calls the node's
    /// destructor (vtable slot 0, argument 1; `destroy` here) and takes one off `live`; zero pushes the node onto
    /// the `free` ring. A null node does nothing.
    pub fn release(&mut self, instance: u32, destroy: &mut dyn FnMut(u32)) {
        if instance == 0 {
            return;
        }
        if self.destroy_on_release != 0 {
            destroy(instance);
            self.live = self.live.wrapping_add(0xFFFF);
        } else {
            self.free.push(instance);
        }
    }

    /// The allocator-side half of `FUN_008346E0` (node in `eax`): for a non-null node, one off `outstanding` when it is
    /// non-zero (returns `true`: the exe then unlinks the node from its list through its `+0x1C` / `+0x20` links and
    /// clears `+0x24`, which lives in the node's own memory), then the node goes onto the `recycled` ring.
    pub fn recycle(&mut self, node: u32) -> bool {
        if node == 0 {
            return false;
        }
        let unlink = self.outstanding != 0;
        if unlink {
            self.outstanding -= 1;
        }
        self.recycled.push(node);
        unlink
    }
}
