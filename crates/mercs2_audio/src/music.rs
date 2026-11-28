//! The dynamic music engine — region tables of music states and a dual-deck crossfading machine.
//!
//! **Oracle (audio_code_map.md §4.3, luacd 08_audio_presentation §2/§3, README §4.2):**
//! * `MusicStateMachine::Transition` **`FUN_0082d7a0`** — **dual-deck**: `this` and `this+0x28`, the
//!   *active* deck is the one whose `+0xc == 1`; deck states are **5 / 4 / 2**. A transition starts
//!   the *inactive* deck on the new cue and crossfades, then flips `active`.
//! * `FUN_0082d970` transition resolve — `FUN_0082df90` MusicMarkers eval, `FUN_0082e140`
//!   MusicTransitions record, `FUN_0082de20` match `(from, to)`.
//! * `MusicManager::Update` **`FUN_00600450`** — pause sync + music-index change drives
//!   `FUN_0082d920/d7a0/d6e0`.
//! * Lua surface: `Sound.AddFactionMusic` (`0x005E1800`), `Sound.AddMusicState` (`0x005E1FA0` →
//!   `0x005FB460` → `0x00600D30`, 0x128-byte state record), `Sound.AddMusicTransition` (`0x005E2110` →
//!   `0x005FB4B0` → `0x00600DF0`), `Sound.BindMusicCue` (`0x005E14A0` → `0x00600EB0`),
//!   `Sound.ClearMusicCues` (`0x005E1580` → `0x00600F00`), `Sound.TransitionMusic` (`0x005E1600`).
//!
//! The music system holds up to 12 region tables at `soundsys[+0x48] + region·0x119C`; the region
//! names are at `+0xD894`, their count at `+0xD8C4` and the current region at `+0xD8C8`. A region
//! holds up to 15 state records of 0x128 bytes (count at `+0x1158`).

use mercs2_formats::hash::pandemic_hash_m2;

/// Region tables in the music system (`M + 0xD894` holds 12 name hashes before the count at `+0xD8C4`).
pub const MAX_REGIONS: usize = 12;
/// State records in a region (`0x1158 / 0x128`; the count sits right after the 15th record).
pub const MAX_STATES: usize = 15;
/// Transitions in a state record (`+0x04 .. +0xF4` at 16 bytes each; the count is at `+0xF4`).
pub const MAX_TRANSITIONS: usize = 15;
/// Bound cues in a state record (`+0xF8 .. +0x104` at 4 bytes each; the count is at `+0x104`).
pub const MAX_CUES: usize = 3;

/// Entry states of the source-music block (`0x005E1DC7`: the count at `+0xD3F0` stops at 4).
pub const MAX_SOURCE_ENTRY_STATES: usize = 4;

/// State hash a fresh music system holds as the hijack-success state (`0x005F9645`, `+0xD91C`).
pub const DEFAULT_HIJACK_SUCCESS_STATE: u32 = 0x397F_AE15;
/// State hash a fresh music system holds as the hijack-resume state (`0x005F964F`, `+0xD920`).
pub const DEFAULT_HIJACK_RESUME_STATE: u32 = 0x8BE8_A301;
/// The source-music state a fresh music system holds (`0x005F938E`, `+0xD3D8`).
pub const DEFAULT_SOURCE_MUSIC_STATE: u32 = 0xB91F_07F6;
/// The one entry state a fresh source-music block holds (`0x005F93E5` at `+0xD3DC`, count 1 from
/// `0x005F93A2`).
pub const DEFAULT_SOURCE_ENTRY_STATE: u32 = 0x4FF9_F863;
/// The hostility decay rate global `0x00D0BE1C` as the image and the new-game capture hold it.
pub const DEFAULT_HOSTILITY_DECAY_RATE: f32 = 1.0;

/// The deck crossfade length: `FUN_0082DD7C` is the only writer of a deck's `T` and writes 0.5.
pub const CROSSFADE_SECONDS: f32 = 0.5;

/// A table of the music system is full. The exe does not check: the next record would overwrite the
/// count that follows the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MusicError {
    /// A 13th `AddFactionMusic` (`0x005E1800` writes `names[count]` with no bound).
    RegionTableFull,
    /// A 16th `AddMusicState` in one region (`0x00600D30`).
    StateTableFull,
    /// A 16th `AddMusicTransition` from one state (`0x00600DF0`).
    TransitionTableFull,
    /// A 4th `BindMusicCue` to one state (`0x00600EB0`).
    CueListFull,
    /// A 5th `AddSourceMusicEntryState` (`0x005E1DC7` compares the count with 4 and returns without
    /// storing, so the exe drops the state silently).
    SourceEntryStatesFull,
}

impl std::fmt::Display for MusicError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (what, cap, at) = match self {
            MusicError::RegionTableFull => ("region table", MAX_REGIONS, "0x005E1800"),
            MusicError::StateTableFull => ("state table of a region", MAX_STATES, "0x00600D30"),
            MusicError::TransitionTableFull => ("transition list of a state", MAX_TRANSITIONS, "0x00600DF0"),
            MusicError::CueListFull => ("cue list of a state", MAX_CUES, "0x00600EB0"),
            MusicError::SourceEntryStatesFull => {
                return write!(
                    f,
                    "the source-music entry list holds {MAX_SOURCE_ENTRY_STATES} states and the exe drops the next one without a word (0x005E1DC7); this state would be the {}th",
                    MAX_SOURCE_ENTRY_STATES + 1
                );
            }
        };
        write!(
            f,
            "the {what} holds {cap} entries and the exe writes the next one over its own count ({at}); this entry would be the {}th",
            cap + 1
        )
    }
}

impl std::error::Error for MusicError {}

/// The numeric arguments of `Sound.AddMusicState(name, p1, p2, p3, p4, p5[, p6])` as `0x005E1FA0`
/// reads them and `0x00600D30` stores them into the state record.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MusicStateParams {
    /// Record `+0x108`, a float.
    pub p1: f32,
    /// Record `+0x10C`, an integer.
    pub p2: i32,
    /// Record `+0x110`, a float.
    pub p3: f32,
    /// Record `+0x114`, a float.
    pub p4: f32,
    /// Record `+0x11C`, one byte of flags.
    pub p5: u8,
    /// Record `+0x118`, a float; the optional 7th argument, 0.0 when the call has none (`0x005E20C1`).
    pub p6: f32,
}

/// One transition of a state record: 16 bytes at `state + 4 + 16·i`, `{to-state, a, c, b}`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MusicTransition {
    /// Index of the first state of the region whose hash equals the `to` argument (the record holds
    /// that state's address).
    pub to: usize,
    /// Record `+4`, the float 4th argument of `AddMusicTransition`.
    pub a: f32,
    /// Record `+8`, the 6th argument.
    pub c: i32,
    /// Record `+0xC`, the 5th argument.
    pub b: i32,
}

/// A declared music state (`Sound.AddMusicState`, the 0x128-byte record written by `FUN_00600d30`).
#[derive(Clone, Debug, PartialEq)]
pub struct MusicState {
    /// Record `+0`: the name hash; the exe keeps no name.
    pub name_hash: u32,
    /// Record `+4`, count at `+0xF4`.
    pub transitions: Vec<MusicTransition>,
    /// Record `+0xF8`, count at `+0x104`: cue hashes bound by `Sound.BindMusicCue`.
    pub cues: Vec<u32>,
    pub params: MusicStateParams,
    /// Record `+0x120` / `+0x124`, `Sound.SetActionThresholdsMusic`; zero until set.
    pub action_thresholds: [f32; 2],
}

/// The address of a state record: the region table it sits in and its index there. A region's
/// `+0x1164` holds such an address, and `0x00601350` copies it to another region unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StateRef {
    pub region: usize,
    pub state: usize,
}

/// One region table: the state records of one faction or freeplay area.
#[derive(Clone, Debug, Default)]
pub struct MusicRegion {
    states: Vec<MusicState>,
    /// Region `+0x1164`: the state the machine is in, set by `0x006012D0` after every `AddMusicState`.
    current_state: Option<StateRef>,
    /// Region `+0x115C`: the requested state hash.
    requested: u32,
}

impl MusicRegion {
    /// Index of the first state with this name hash (every lookup of `0x00600D30`..`0x00600F00`
    /// scans from the first record).
    pub fn state_index(&self, hash: u32) -> Option<usize> {
        self.states.iter().position(|s| s.name_hash == hash)
    }

    pub fn states(&self) -> &[MusicState] {
        &self.states
    }

    /// The state the region is in (`+0x1164`), `None` while no state has been added. The record may
    /// sit in another region's table: [`MusicStateMachine::set_faction_music`] carries it over.
    pub fn current_state(&self) -> Option<StateRef> {
        self.current_state
    }

    /// The requested state hash (`+0x115C`).
    pub fn requested(&self) -> u32 {
        self.requested
    }
}

/// Deck playback state (`FUN_0082d7a0` deck states 5/4/2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeckState {
    /// No cue loaded / silent. (Deck `+0xc == 0`.)
    Idle,
    /// State 5 — ramping its cue up during a crossfade.
    FadingIn,
    /// State 4 — the live/active deck at full gain. (`+0xc == 1`.)
    Playing,
    /// State 2 — ramping down and about to go idle.
    FadingOut,
}

/// One music deck: a cue and its current mix gain.
#[derive(Clone, Copy, Debug)]
pub struct Deck {
    pub state: DeckState,
    pub cue: u32,
    pub gain: f32,
}

impl Default for Deck {
    fn default() -> Self {
        Deck {
            state: DeckState::Idle,
            cue: 0,
            gain: 0.0,
        }
    }
}

/// The music system: the region tables and the dual-deck machine.
#[derive(Clone, Debug)]
pub struct MusicStateMachine {
    decks: [Deck; 2],
    /// Index of the active deck (the one whose `+0xc == 1`).
    active: usize,
    /// Region names (`+0xD894`, count `+0xD8C4`), one entry per `AddFactionMusic`.
    region_names: Vec<u32>,
    /// All 12 region tables exist from the start (the music system is one zeroed block).
    regions: Vec<MusicRegion>,
    /// The current region (`+0xD8C8`).
    current_region: usize,
    /// The name-hash of the current logical state (what `TransitionMusic` last targeted).
    current: u32,
    /// Seconds and total-length of the crossfade in flight (`0.0..=len`), if any.
    fade_t: f32,
    fade_len: f32,
    fading: bool,
    /// Dynamic-music enable (Lua `Sound.SetDynamicMusic`); transitions are honored only when true.
    dynamic: bool,
    /// `+0xD910`, `Sound.LockFactionMusic`: while set, `0x006001A0` changes nothing.
    faction_locked: bool,
    /// `+0xD911`, `Sound.LockActionLevelMusic`.
    action_level_locked: bool,
    /// `+0xD914`, `Sound.SetRootFactionRegionMusic`.
    root_region: u32,
    /// `+0xD918`: the region hash `Sound.ActivateFactionRegionMusic` selects.
    active_region: u32,
    /// `+0xD91C` / `+0xD920`, `Sound.SetHijackMusic(success, resume)`.
    hijack_states: [u32; 2],
    /// `+0xD8CC..+0xD8E8`, `Sound.SetActionLevelsMusic(l1, l2, l3, l4)` in argument order. The exe
    /// also stores each value truncated to an integer (`cvttss2si`) at `+0xD8DC..+0xD8E8`.
    action_levels: [f32; 4],
    /// `+0xD3D8`, `Sound.SetSourceMusic`.
    source_music: u32,
    /// `+0xD3DC..+0xD3EC` with the count at `+0xD3F0`, `Sound.AddSourceMusicEntryState`.
    source_entry_states: Vec<u32>,
    /// The global `0x00D0BE1C`, `Sound.SetHostilityDecayRateMusic`.
    hostility_decay_rate: f32,
}

impl Default for MusicStateMachine {
    fn default() -> Self {
        MusicStateMachine {
            decks: [Deck::default(); 2],
            active: 0,
            region_names: Vec::new(),
            regions: vec![MusicRegion::default(); MAX_REGIONS],
            current_region: 0,
            current: 0,
            fade_t: 0.0,
            fade_len: 0.0,
            fading: false,
            dynamic: false,
            faction_locked: false,
            action_level_locked: false,
            root_region: 0,
            active_region: 0,
            hijack_states: [DEFAULT_HIJACK_SUCCESS_STATE, DEFAULT_HIJACK_RESUME_STATE],
            action_levels: [0.0; 4],
            source_music: DEFAULT_SOURCE_MUSIC_STATE,
            source_entry_states: vec![DEFAULT_SOURCE_ENTRY_STATE],
            hostility_decay_rate: DEFAULT_HOSTILITY_DECAY_RATE,
        }
    }
}

impl MusicStateMachine {
    /// A fresh, dynamic-music-enabled machine with both decks idle.
    pub fn new() -> MusicStateMachine {
        MusicStateMachine {
            dynamic: true,
            ..Default::default()
        }
    }

    /// `Sound.AddFactionMusic(name)` (`0x005E1800`): append a region and make it current.
    pub fn add_faction_music(&mut self, name: &str) -> Result<(), MusicError> {
        if self.region_names.len() >= MAX_REGIONS {
            return Err(MusicError::RegionTableFull);
        }
        self.current_region = self.region_names.len();
        self.region_names.push(pandemic_hash_m2(name));
        Ok(())
    }

    /// The region names (`+0xD894`) in the order they were added.
    pub fn region_names(&self) -> &[u32] {
        &self.region_names
    }

    /// Every region table in order (`M + region·0x119C`), the 12 slots of the music system.
    pub fn regions(&self) -> &[MusicRegion] {
        &self.regions
    }

    /// The current region (`+0xD8C8`). Region 0 exists before any `AddFactionMusic`.
    pub fn region(&self) -> &MusicRegion {
        &self.regions[self.current_region]
    }

    fn region_mut(&mut self) -> &mut MusicRegion {
        &mut self.regions[self.current_region]
    }

    /// `Sound.AddMusicState(name, p1..p5[, p6])` (`0x00600D30`): append a record to the current
    /// region, then `0x006012D0` makes the first state of that name the region's state, requests it
    /// and clears the region's timers.
    pub fn add_music_state(&mut self, name: &str, params: MusicStateParams) -> Result<(), MusicError> {
        let hash = pandemic_hash_m2(name);
        let current = self.current_region;
        let region = self.region_mut();
        if region.states.len() >= MAX_STATES {
            return Err(MusicError::StateTableFull);
        }
        region.states.push(MusicState {
            name_hash: hash,
            transitions: Vec::new(),
            cues: Vec::new(),
            params,
            action_thresholds: [0.0; 2],
        });
        let index = region.state_index(hash).expect("the state was just pushed");
        region.current_state = Some(StateRef { region: current, state: index });
        region.requested = hash;
        Ok(())
    }

    /// `Sound.AddMusicTransition(from, to, a, b, c)` (`0x00600DF0`): for every state named `from`,
    /// when a state named `to` exists, append `{to, a, c, b}`. A name no state carries appends nothing.
    pub fn add_music_transition(&mut self, from: &str, to: &str, a: f32, b: i32, c: i32) -> Result<(), MusicError> {
        let (from, to) = (pandemic_hash_m2(from), pandemic_hash_m2(to));
        let region = self.region_mut();
        let Some(to_index) = region.state_index(to) else {
            return Ok(());
        };
        for state in region.states.iter_mut().filter(|s| s.name_hash == from) {
            if state.transitions.len() >= MAX_TRANSITIONS {
                return Err(MusicError::TransitionTableFull);
            }
            state.transitions.push(MusicTransition { to: to_index, a, c, b });
        }
        Ok(())
    }

    /// `Sound.BindMusicCue(cue, state)` (`0x00600EB0`): append the cue hash to the first state of
    /// that name in the current region; a name no state carries binds nothing.
    pub fn bind_music_cue(&mut self, cue: &str, state: &str) -> Result<(), MusicError> {
        let cue = pandemic_hash_m2(cue);
        let hash = pandemic_hash_m2(state);
        let region = self.region_mut();
        let Some(index) = region.state_index(hash) else {
            return Ok(());
        };
        let state = &mut region.states[index];
        if state.cues.len() >= MAX_CUES {
            return Err(MusicError::CueListFull);
        }
        state.cues.push(cue);
        Ok(())
    }

    /// `Sound.ClearMusicCues(state)` (`0x00600F00`): zero the cue count of every state of that name.
    pub fn clear_music_cues(&mut self, state: &str) {
        let hash = pandemic_hash_m2(state);
        for s in self.region_mut().states.iter_mut().filter(|s| s.name_hash == hash) {
            s.cues.clear();
        }
    }

    /// Index of the current region (`+0xD8C8`).
    pub fn current_region_index(&self) -> usize {
        self.current_region
    }

    /// `Sound.SetFactionMusic(name)` (`0x005E1880` → `0x006001A0`): make the region of that name
    /// current. With `LockFactionMusic` set, nothing changes (`0x0041E9F6` compares `+0xD910` and
    /// `0x006001A7` returns on non-zero; the SecuROM island in front of it only re-enters there,
    /// `mercs2_probe splice-emulate`). A name no `AddFactionMusic` registered keeps the current
    /// region. `0x00601350` then copies the old current region's state block into the (new) current
    /// region: the state address, the requested state hash.
    pub fn set_faction_music(&mut self, name: &str) {
        self.select_region(pandemic_hash_m2(name));
    }

    /// `Sound.ActivateFactionRegionMusic()` (`0x005E1CC0`): `0x006001A0` on the hash `+0xD918` holds
    /// (set by `SetRootFactionRegionMusic`).
    pub fn activate_faction_region(&mut self) {
        self.select_region(self.active_region);
    }

    fn select_region(&mut self, hash: u32) {
        if self.faction_locked {
            return;
        }
        let old = self.current_region;
        if let Some(index) = self.region_names.iter().position(|&n| n == hash) {
            self.current_region = index;
        }
        let (current_state, requested) = (self.regions[old].current_state, self.regions[old].requested);
        let target = self.region_mut();
        target.current_state = current_state;
        target.requested = requested;
    }

    /// `Sound.LockFactionMusic(lock)` (`0x005E18F0`, byte `+0xD910`).
    pub fn lock_faction_music(&mut self, lock: bool) {
        self.faction_locked = lock;
    }

    /// `Sound.IsFactionLockedMusic()` (`0x005E1960`).
    pub fn is_faction_locked(&self) -> bool {
        self.faction_locked
    }

    /// `Sound.LockActionLevelMusic(lock)` (`0x005E1B00`, byte `+0xD911`).
    pub fn lock_action_level_music(&mut self, lock: bool) {
        self.action_level_locked = lock;
    }

    /// `Sound.IsActionLevelLockedMusic()` (`0x005E1B70`).
    pub fn is_action_level_locked(&self) -> bool {
        self.action_level_locked
    }

    /// `Sound.SetActionLevelsMusic(l1, l2, l3, l4)` (`0x005E19C0`).
    pub fn set_action_levels(&mut self, levels: [f32; 4]) {
        self.action_levels = levels;
    }

    pub fn action_levels(&self) -> [f32; 4] {
        self.action_levels
    }

    /// `Sound.SetHostilityDecayRateMusic(rate)` (`0x005E1BD0`, the global `0x00D0BE1C`).
    pub fn set_hostility_decay_rate(&mut self, rate: f32) {
        self.hostility_decay_rate = rate;
    }

    pub fn hostility_decay_rate(&self) -> f32 {
        self.hostility_decay_rate
    }

    /// `Sound.SetRootFactionRegionMusic(name)` (`0x005E1C40`): writes the hash to both `+0xD914`
    /// and `+0xD918`.
    pub fn set_root_faction_region(&mut self, name: &str) {
        let hash = pandemic_hash_m2(name);
        self.root_region = hash;
        self.active_region = hash;
    }

    /// `Sound.SetActionThresholdsMusic(state, t0, t1)` (`0x005E1E10` → `0x005FB4F0` → `0x00600F30`):
    /// the two thresholds of the first state of that name in the current region (`+0x120`, `+0x124`);
    /// a name no state carries changes nothing.
    pub fn set_action_thresholds(&mut self, state: &str, t0: f32, t1: f32) {
        let hash = pandemic_hash_m2(state);
        let region = self.region_mut();
        if let Some(index) = region.state_index(hash) {
            region.states[index].action_thresholds = [t0, t1];
        }
    }

    /// `Sound.SetHijackMusic(success, resume)` (`0x005E1ED0`, `+0xD91C` / `+0xD920`).
    pub fn set_hijack_music(&mut self, success: &str, resume: &str) {
        self.hijack_states = [pandemic_hash_m2(success), pandemic_hash_m2(resume)];
    }

    pub fn hijack_states(&self) -> [u32; 2] {
        self.hijack_states
    }

    /// `Sound.SetSourceMusic(state)` (`0x005E1CF0`, `+0xD3D8`).
    pub fn set_source_music(&mut self, state: &str) {
        self.source_music = pandemic_hash_m2(state);
    }

    pub fn source_music(&self) -> u32 {
        self.source_music
    }

    /// `Sound.AddSourceMusicEntryState(state)` (`0x005E1D60`).
    pub fn add_source_music_entry_state(&mut self, state: &str) -> Result<(), MusicError> {
        if self.source_entry_states.len() >= MAX_SOURCE_ENTRY_STATES {
            return Err(MusicError::SourceEntryStatesFull);
        }
        self.source_entry_states.push(pandemic_hash_m2(state));
        Ok(())
    }

    /// `Sound.ClearSourceMusicEntryStates()` (`0x005E1DF0`).
    pub fn clear_source_music_entry_states(&mut self) {
        self.source_entry_states.clear();
    }

    pub fn source_entry_states(&self) -> &[u32] {
        &self.source_entry_states
    }

    /// `Sound.SetDynamicMusic(bEnable)`.
    pub fn set_dynamic(&mut self, enable: bool) {
        self.dynamic = enable;
    }
    /// `Sound.IsDynamicMusic`.
    pub fn is_dynamic(&self) -> bool {
        self.dynamic
    }

    /// `Sound.TransitionMusic(state)` (`FUN_005e1600` → `FUN_0082d7a0`): start a crossfade to `state`.
    ///
    /// Loads the target state's first cue onto the **inactive** deck (state 5 / FadingIn), sets the
    /// active deck to state 2 / FadingOut, and crossfades over [`CROSSFADE_SECONDS`].
    /// A transition to the state already playing is a no-op. Returns `true` if a crossfade started.
    pub fn transition(&mut self, state: &str) -> bool {
        let to = pandemic_hash_m2(state);
        self.transition_hash(to)
    }

    /// Same as [`transition`](Self::transition) but by pre-hashed state id.
    pub fn transition_hash(&mut self, to: u32) -> bool {
        if !self.dynamic {
            return false;
        }
        let Some(index) = self.region().state_index(to) else {
            return false;
        };
        if to == self.current && self.decks[self.active].state == DeckState::Playing {
            return false; // already there
        }
        let cue = self.region().states[index].cues.first().copied().unwrap_or(0);

        let inactive = 1 - self.active;
        // Inactive deck picks up the new cue and fades in.
        self.decks[inactive] = Deck {
            state: DeckState::FadingIn,
            cue,
            gain: 0.0,
        };
        // Active deck (if live) fades out.
        if self.decks[self.active].state != DeckState::Idle {
            self.decks[self.active].state = DeckState::FadingOut;
        }
        self.current = to;
        self.fade_t = 0.0;
        self.fade_len = CROSSFADE_SECONDS;
        self.fading = true;
        true
    }

    fn finish_fade(&mut self) {
        let inactive = 1 - self.active;
        self.decks[inactive].state = DeckState::Playing;
        self.decks[inactive].gain = 1.0;
        self.decks[self.active] = Deck::default(); // old active goes idle/silent
        self.active = inactive;
        self.fading = false;
        self.fade_t = 0.0;
        self.fade_len = 0.0;
    }

    /// `MusicManager::Update` (`FUN_00600450`) crossfade tick: advance an in-flight crossfade by `dt`.
    pub fn tick(&mut self, dt: f32) {
        if !self.fading {
            return;
        }
        self.fade_t = (self.fade_t + dt).min(self.fade_len);
        let t = self.fade_t / self.fade_len;
        let inactive = 1 - self.active;
        self.decks[inactive].gain = t; // fade in
        self.decks[self.active].gain = 1.0 - t; // fade out
        if self.fade_t >= self.fade_len {
            self.finish_fade();
        }
    }

    /// The active deck (the one whose `+0xc == 1`).
    pub fn active_deck(&self) -> &Deck {
        &self.decks[self.active]
    }
    /// The inactive deck.
    pub fn inactive_deck(&self) -> &Deck {
        &self.decks[1 - self.active]
    }
    /// Both decks (for the mixer to sum).
    pub fn decks(&self) -> &[Deck; 2] {
        &self.decks
    }
    /// True while a crossfade is in progress (both decks contributing).
    pub fn is_crossfading(&self) -> bool {
        self.fading
    }
    /// Current logical state name-hash.
    pub fn current_state(&self) -> u32 {
        self.current
    }
    /// Look up a declared state of the current region by name.
    pub fn state(&self, name: &str) -> Option<&MusicState> {
        let region = self.region();
        region.state_index(pandemic_hash_m2(name)).map(|i| &region.states[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> MusicStateParams {
        MusicStateParams::default()
    }

    /// `AddMusicState` appends to the current region, and `0x006012D0` makes the new state the
    /// region's state and request.
    #[test]
    fn adding_a_state_requests_it() {
        let mut m = MusicStateMachine::new();
        m.add_faction_music("pmc").unwrap();
        m.add_music_state("none", MusicStateParams { p1: 15.0, p4: 2.5, ..params() }).unwrap();
        m.add_music_state("explore", MusicStateParams { p1: 30.0, p2: -1, p5: 8, p6: 0.25, ..params() }).unwrap();
        let region = m.region();
        assert_eq!(region.states().len(), 2);
        assert_eq!(region.requested(), pandemic_hash_m2("explore"));
        assert_eq!(region.current_state(), Some(StateRef { region: 0, state: 1 }));
        let none = m.state("none").unwrap();
        assert_eq!((none.params.p1, none.params.p4, none.params.p6), (15.0, 2.5, 0.0));
        let explore = m.state("explore").unwrap().params;
        assert_eq!((explore.p2, explore.p5, explore.p6), (-1, 8, 0.25));
    }

    /// States land in the region `AddFactionMusic` last made current; a second faction starts empty.
    #[test]
    fn each_faction_has_its_own_region() {
        let mut m = MusicStateMachine::new();
        m.add_faction_music("pmc").unwrap();
        m.add_music_state("none", params()).unwrap();
        m.add_faction_music("freeplay_city").unwrap();
        assert!(m.state("none").is_none());
        m.add_music_state("explore", params()).unwrap();
        assert_eq!(m.region_names(), &[pandemic_hash_m2("pmc"), pandemic_hash_m2("freeplay_city")]);
        assert!(m.state("explore").is_some());
    }

    /// `0x00600DF0` links `from` to the first state named `to` and stores `{to, a, c, b}`; a name no
    /// state carries appends nothing.
    #[test]
    fn a_transition_records_a_c_and_b() {
        let mut m = MusicStateMachine::new();
        m.add_faction_music("pmc").unwrap();
        for name in ["none", "explore", "action"] {
            m.add_music_state(name, params()).unwrap();
        }
        m.add_music_transition("none", "explore", 1.5, 1, 7).unwrap();
        m.add_music_transition("none", "nowhere", 1.0, 0, 0).unwrap();
        m.add_music_transition("nowhere", "action", 1.0, 0, 0).unwrap();
        let none = m.state("none").unwrap();
        assert_eq!(none.transitions, vec![MusicTransition { to: 1, a: 1.5, c: 7, b: 1 }]);
        assert!(m.state("action").unwrap().transitions.is_empty());
    }

    /// `0x00600EB0` appends the cue; `0x00600F00` zeroes the count; an unknown state is ignored.
    #[test]
    fn cues_bind_to_a_state_and_clear() {
        let mut m = MusicStateMachine::new();
        m.add_faction_music("pmc").unwrap();
        m.add_music_state("misc1", params()).unwrap();
        m.bind_music_cue("mu_a", "misc1").unwrap();
        m.bind_music_cue("mu_b", "misc1").unwrap();
        m.bind_music_cue("mu_c", "nowhere").unwrap();
        assert_eq!(m.state("misc1").unwrap().cues, vec![pandemic_hash_m2("mu_a"), pandemic_hash_m2("mu_b")]);
        m.clear_music_cues("misc1");
        assert!(m.state("misc1").unwrap().cues.is_empty());
    }

    /// `0x006001A0`: a registered name selects its region and carries the old region's state block
    /// over; an unknown name keeps the region; a lock freezes everything.
    #[test]
    fn set_faction_music_selects_and_carries_state() {
        let mut m = MusicStateMachine::new();
        m.add_faction_music("pmc").unwrap();
        m.add_faction_music("china").unwrap();
        m.add_music_state("calm", params()).unwrap();
        assert_eq!(m.current_region_index(), 1);
        m.set_faction_music("nowhere");
        assert_eq!(m.current_region_index(), 1);
        // The old region's state address and request move into the selected one.
        m.set_faction_music("pmc");
        assert_eq!(m.current_region_index(), 0);
        assert_eq!(m.region().current_state(), Some(StateRef { region: 1, state: 0 }));
        assert_eq!(m.region().requested(), pandemic_hash_m2("calm"));
        m.lock_faction_music(true);
        m.set_faction_music("china");
        assert_eq!(m.current_region_index(), 0);
        assert!(m.is_faction_locked());
    }

    /// `0x005E1C40` writes both hashes, `0x005E1CC0` selects the second one.
    #[test]
    fn the_root_region_is_activated_by_its_hash() {
        let mut m = MusicStateMachine::new();
        m.add_faction_music("pmc").unwrap();
        m.add_faction_music("china").unwrap();
        m.set_root_faction_region("pmc");
        m.activate_faction_region();
        assert_eq!(m.current_region_index(), 0);
    }

    /// `0x00600F30` writes the thresholds of the first state of that name in the current region.
    #[test]
    fn thresholds_land_on_the_named_state() {
        let mut m = MusicStateMachine::new();
        m.add_faction_music("pmc").unwrap();
        m.add_music_state("none", params()).unwrap();
        m.set_action_thresholds("none", 2.0, 0.5);
        m.set_action_thresholds("nowhere", 9.0, 9.0);
        assert_eq!(m.state("none").unwrap().action_thresholds, [2.0, 0.5]);
    }

    /// Defaults of `0x005F9580` / `0x005F9360` and the 4-entry bound of `0x005E1DC7`.
    #[test]
    fn source_music_block_defaults_and_bound() {
        let mut m = MusicStateMachine::new();
        assert_eq!(m.source_music(), 0xB91F_07F6);
        assert_eq!(m.source_entry_states(), &[0x4FF9_F863]);
        assert_eq!(m.hijack_states(), [0x397F_AE15, 0x8BE8_A301]);
        assert_eq!(m.hostility_decay_rate(), 1.0);
        m.clear_source_music_entry_states();
        for i in 0..MAX_SOURCE_ENTRY_STATES {
            m.add_source_music_entry_state(&format!("s{i}")).unwrap();
        }
        assert_eq!(m.add_source_music_entry_state("one_more"), Err(MusicError::SourceEntryStatesFull));
    }

    /// The exe writes past its tables; the port refuses with the table named.
    #[test]
    fn a_full_table_is_refused() {
        let mut m = MusicStateMachine::new();
        for i in 0..MAX_REGIONS {
            m.add_faction_music(&format!("r{i}")).unwrap();
        }
        assert_eq!(m.add_faction_music("one_more"), Err(MusicError::RegionTableFull));
        for i in 0..MAX_STATES {
            m.add_music_state(&format!("s{i}"), params()).unwrap();
        }
        assert_eq!(m.add_music_state("one_more", params()), Err(MusicError::StateTableFull));
        for _ in 0..MAX_TRANSITIONS {
            m.add_music_transition("s0", "s1", 1.0, 0, 0).unwrap();
        }
        assert_eq!(m.add_music_transition("s0", "s1", 1.0, 0, 0), Err(MusicError::TransitionTableFull));
        for i in 0..MAX_CUES {
            m.bind_music_cue(&format!("c{i}"), "s0").unwrap();
        }
        assert_eq!(m.bind_music_cue("one_more", "s0"), Err(MusicError::CueListFull));
    }
}
