//! The dynamic music engine: which music should play. The regions' music states, the per-frame update
//! that moves between them and picks a cue, and the manager that hands the cue to the decks
//! ([`crate::decks`], which play it).
//!
//! **Oracle (exe, pc-v10):**
//! * `Sound.TransitionMusic(state)` (`0x005E1600`) only asks: it writes the current region's `+0x115C` and
//!   `+0x1163`.
//! * The region update (`0x00600F80`, once a frame through `0x00600240`) takes the asked state, or with
//!   dynamic music on (`+0x1160`, `Sound.SetDynamicMusic`) one it draws itself, and after the state's
//!   delay picks one of its bound cues.
//! * The pick (`0x006018A0`) and the orders to the decks (`0x00607B10`) run in the SecuROM machine on PC;
//!   they are read in the Xbox build (`0x823634E0` at `0x82363924`, and `0x8236BE50`).
//! * The manager (`0x00600450`) asks the decks again for a wanted cue they dropped.
//! * Lua surface: `Sound.AddFactionMusic` (`0x005E1800`), `Sound.AddMusicState` (`0x005E1FA0` →
//!   `0x005FB460` → `0x00600D30`, 0x128-byte state record), `Sound.AddMusicTransition` (`0x005E2110` →
//!   `0x005FB4B0` → `0x00600DF0`), `Sound.BindMusicCue` (`0x005E14A0` → `0x00600EB0`),
//!   `Sound.ClearMusicCues` (`0x005E1580` → `0x00600F00`), `Sound.TransitionMusic` (`0x005E1600`).
//!
//! The music system holds up to 12 region tables at `soundsys[+0x48] + region·0x119C`; the region
//! names are at `+0xD894`, their count at `+0xD8C4` and the current region at `+0xD8C8`. A region
//! holds up to 15 state records of 0x128 bytes (count at `+0x1158`).
//!
//! Not ported: the action levels a fight raises (`0x006000A0`; the scripts' own levels are used), and the
//! source music of radios and clubs (`0x00600790`).

use mercs2_core::random::Lcg;
use mercs2_formats::hash::pandemic_hash_m2;

use crate::decks::{Decks, MusicCues, MusicMarkers};
use crate::select::PalRng;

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

impl MusicState {
    /// A state record as the exe's record constructor `0x005F9510` leaves it: name hash 0 (`+0x0`), no
    /// transitions (`+0xF4`, each slot built by `0x005F94F0`), no cues (`+0x104`), the numbers
    /// `+0x108` 0.0, `+0x10C` -1, `+0x110` / `+0x114` / `+0x118` 0.0, the flags `+0x11C` 0, and both
    /// thresholds (`+0x120`, `+0x124`) 0.0.
    pub fn initial() -> MusicState {
        MusicState {
            name_hash: 0,
            transitions: Vec::new(),
            cues: Vec::new(),
            params: MusicStateParams { p1: 0.0, p2: -1, p3: 0.0, p4: 0.0, p5: 0, p6: 0.0 },
            action_thresholds: [0.0; 2],
        }
    }
}

/// The address of a state record: the region table it sits in and its index there. A region's
/// `+0x1164` holds such an address, and `0x00601350` copies it to another region unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StateRef {
    pub region: usize,
    pub state: usize,
}

/// A region's place in its current state: region `+0x1164..+0x117C`. `0x006012D0` starts it afresh,
/// `0x00601350` copies it to another region, and a holding state keeps a second one at `+0x1180`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Progress {
    /// `+0x1164`: the state the region is in, set by `0x006012D0` after every `AddMusicState`.
    state: Option<StateRef>,
    /// `+0x1168`: seconds in the state, up to its delay and its duration.
    time: f32,
    /// `+0x116C`: seconds since the action level was last looked at.
    level_time: f32,
    /// `+0x1170`: seconds towards the state's shortest stay.
    stay: f32,
    /// `+0x1174`: the state's cue has been picked.
    picked: bool,
    /// `+0x1175`: a deck has been in use since the state was entered.
    heard: bool,
    /// `+0x117C`: the state's time ran out and the move it allows was drawn.
    timed_out: bool,
}

/// One region table: the state records of one faction or freeplay area.
#[derive(Clone, Debug, Default)]
pub struct MusicRegion {
    states: Vec<MusicState>,
    progress: Progress,
    /// `+0x1180..+0x1198`: the state a holding one will return to.
    held: Option<Progress>,
    /// Region `+0x115C`: the requested state hash.
    requested: u32,
    /// Region `+0x1163`: 1 while a request is waiting to be picked up (`TransitionMusic` sets it).
    request_pending: bool,
    /// Region `+0x1160`: the dynamic flag `Sound.SetDynamicMusic` writes. It gates the automatic choices of
    /// the region update (`FUN_00600F80` at `0x601085`). The region init `FUN_00600C40` sets it to 1.
    dynamic: bool,
    /// Region `+0x1161`: the flag `Sound.SetTimerUpdateMusic` (`0x005E17A0` → `0x005FB3F0`) writes. The region
    /// init (`0x005F9440`, `0x00600C40`) sets it to 1.
    timer_update: bool,
}

impl MusicRegion {
    /// A region as the exe's region constructor `0x005F9440` leaves it: no states (`+0x1158`), no request
    /// (`+0x115C` zero) but one pending (`+0x1163` = 1), the dynamic flag (`+0x1160`) and the timer-update
    /// flag (`+0x1161`) set, and no place in any state (`+0x1164..+0x117C`, `+0x1180..+0x1198` zero).
    pub fn initial() -> MusicRegion {
        MusicRegion {
            states: Vec::new(),
            progress: Progress::default(),
            held: None,
            requested: 0,
            request_pending: true,
            dynamic: true,
            timer_update: true,
        }
    }

    /// The timer-update flag (`+0x1161`).
    pub fn timer_update(&self) -> bool {
        self.timer_update
    }

    /// Index of the first state with this name hash (every lookup of `0x00600D30`..`0x00600F00`
    /// scans from the first record). `0x00601470` is that scan: it returns the record's address for
    /// the first of the region's `+0x1158` records whose name hash matches, and 0 when none does.
    pub fn state_index(&self, hash: u32) -> Option<usize> {
        self.states.iter().position(|s| s.name_hash == hash)
    }

    pub fn states(&self) -> &[MusicState] {
        &self.states
    }

    /// The state the region is in (`+0x1164`), `None` while no state has been added. The record may
    /// sit in another region's table: [`MusicStateMachine::set_faction_music`] carries it over.
    pub fn current_state(&self) -> Option<StateRef> {
        self.progress.state
    }

    /// The requested state hash (`+0x115C`).
    pub fn requested(&self) -> u32 {
        self.requested
    }

    /// Whether a request is waiting (`+0x1163`).
    pub fn request_pending(&self) -> bool {
        self.request_pending
    }

    /// The dynamic flag (`+0x1160`).
    pub fn dynamic(&self) -> bool {
        self.dynamic
    }
}

/// What the region update orders from the decks: the sound player's `+0x148..+0x151`, which
/// `0x006073C0` acts on and clears the same frame (its calls are read in the Xbox build, `0x8236BE50`;
/// on PC they sit in the SecuROM call `0x00607B10`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Orders {
    /// `+0x148`: the cue last picked.
    cue: u32,
    /// `+0x14C`: the picked cue need not wait for the playing one's marker.
    at_once: bool,
    /// `+0x14D`: play the picked cue.
    play: bool,
    /// `+0x14E` with `+0x14F`: hold or resume the decks.
    pause: Option<bool>,
    /// `+0x150` with `+0x151`: lay the picked cue over the held decks, or stop it.
    overlay: Option<bool>,
}

/// State flags (`+0x11C`): the state waits for its music to end, then moves on.
const LEAVES_AT_END: u8 = 1;
/// The state holds the one it came from, plays its cue over it, and returns to it.
const HOLDS: u8 = 2;
/// The state's cue plays at once.
const AT_ONCE: u8 = 4;
/// The state passes on to one that fits the action level.
const PASSES_ON: u8 = 8;

/// `AddMusicTransition`'s 5th argument (`+0xC` of the record): when the region update takes it.
const ON_LEVEL: i32 = 0;
const ON_TIME: i32 = 1;
const ON_END: i32 = 2;
const ON_PASS: i32 = 3;

/// A state's action level (`+0x10C`) that fits levels 1 and 2 alike.
const ANY_ACTION: i32 = 3;

/// The music system: the region tables, the state update, and the decks.
#[derive(Clone, Debug)]
pub struct MusicStateMachine {
    /// Region names (`+0xD894`, count `+0xD8C4`), one entry per `AddFactionMusic`.
    region_names: Vec<u32>,
    /// All 12 region tables exist from the start (the music system is one zeroed block).
    regions: Vec<MusicRegion>,
    /// The current region (`+0xD8C8`).
    current_region: usize,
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
    /// The deck machine `DAT_011763F8`.
    decks: Decks,
    /// The sound player's order words `+0x148..+0x151`.
    orders: Orders,
    /// The music manager's record (the argument of `0x00600450`): `+0` a transition is in progress,
    /// `+1` a deck is in use, `+4` the cue that should be playing, `+8` a cue is laid over the decks.
    /// The region update reads the first two as the last frame left them (`+0x152`, `+0x153`).
    busy: bool,
    playing: bool,
    wanted: u32,
    overlaid: bool,
}

impl Default for MusicStateMachine {
    fn default() -> Self {
        MusicStateMachine {
            region_names: Vec::new(),
            // The region init `FUN_00600C40` writes `+0x1160 = 1`.
            regions: vec![MusicRegion { dynamic: true, timer_update: true, ..MusicRegion::default() }; MAX_REGIONS],
            current_region: 0,
            faction_locked: false,
            action_level_locked: false,
            root_region: 0,
            active_region: 0,
            hijack_states: [DEFAULT_HIJACK_SUCCESS_STATE, DEFAULT_HIJACK_RESUME_STATE],
            action_levels: [0.0; 4],
            source_music: DEFAULT_SOURCE_MUSIC_STATE,
            source_entry_states: vec![DEFAULT_SOURCE_ENTRY_STATE],
            hostility_decay_rate: DEFAULT_HOSTILITY_DECAY_RATE,
            decks: Decks::default(),
            orders: Orders::default(),
            busy: false,
            playing: false,
            wanted: 0,
            overlaid: false,
        }
    }
}

impl MusicStateMachine {
    /// A fresh music system: no regions, the decks idle and without their tables.
    pub fn new() -> MusicStateMachine {
        MusicStateMachine::default()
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
        region.progress = Progress { state: Some(StateRef { region: current, state: index }), ..Progress::default() };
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
        let MusicRegion { progress, held, requested, .. } = self.regions[old];
        let target = self.region_mut();
        target.progress = progress;
        target.held = held;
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

    /// The player left a vehicle (`0x005FE880`'s kind 7): while the region is in the hijack-success state, the
    /// hijack-resume state is requested (`FUN_00600210`).
    pub fn hijack_vehicle_left(&mut self) {
        let [success, resume] = self.hijack_states;
        let playing = self.region().current_state().and_then(|s| self.regions.get(s.region)?.states().get(s.state)).map(|s| s.name_hash);
        if playing == Some(success) {
            let region = self.region_mut();
            region.requested = resume;
            region.request_pending = true;
        }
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

    /// `Sound.SetDynamicMusic(bEnable)` (`0x005E16E0` → `FUN_005FB3B0`): writes `+0x1160` of every region.
    pub fn set_dynamic(&mut self, enable: bool) {
        for region in &mut self.regions {
            region.dynamic = enable;
        }
    }

    /// `Sound.SetTimerUpdateMusic(bEnable)` (`0x005E17A0` → `0x005FB3F0`): writes the byte `+0x1161` of
    /// each of the `+0xD8C4` regions the music system holds (one per `AddFactionMusic`). The caller
    /// hands the function the Lua boolean, so the byte is 0 or 1.
    pub fn set_timer_update(&mut self, enable: bool) {
        let held = self.region_names.len();
        for region in self.regions.iter_mut().take(held) {
            region.timer_update = enable;
        }
    }

    /// `Sound.IsDynamicMusic` (`0x005E1740`): the current region's `+0x1160`.
    pub fn is_dynamic(&self) -> bool {
        self.region().dynamic
    }

    /// `0x00600350`: the music system's reset. No region is held (`+0xD8C4`, the 12 names at `+0xD894`) and the first
    /// one is current (`+0xD8C8`); the faction lock (byte `+0xD910`), the root and active region hashes (`+0xD914`,
    /// `+0xD918`) are cleared and the hijack states take their start values (`+0xD91C`, `+0xD920`); every region table
    /// is built afresh by `0x00600C40` ([`MusicRegion::initial`]). The action levels and the action-level lock
    /// (`+0xD8CC..+0xD910`, `+0xD911`) are not written. The function ends by jumping to `0x006005A0` with the
    /// source-music block (`+0xD350`).
    pub fn reset(&mut self) {
        self.region_names.clear();
        self.current_region = 0;
        self.faction_locked = false;
        self.root_region = 0;
        self.active_region = 0;
        self.hijack_states = [DEFAULT_HIJACK_SUCCESS_STATE, DEFAULT_HIJACK_RESUME_STATE];
        for region in &mut self.regions {
            *region = MusicRegion::initial();
        }
        println!("[unported] 0x006005A0 the source-music block (+0xD350) is not reset");
    }

    /// The decks.
    pub fn decks(&self) -> &Decks {
        &self.decks
    }

    /// `0x00607C50`: both music tables came into memory, which switches the decks on.
    pub fn attach_tables(&mut self, markers: MusicMarkers) {
        self.decks.attach(markers);
    }

    /// `0x006004D0` from the sound player's pause change (`0x00607C44`): hold or resume the crossfading decks.
    pub fn set_decks_paused(&mut self, paused: bool, cues: &mut dyn MusicCues) {
        self.decks.set_paused(paused, cues);
    }

    /// `0x00607C50` → `0x0082D6B0`: the music tables leave memory, which switches the decks off.
    pub fn detach_tables(&mut self, cues: &mut dyn MusicCues) {
        self.decks.detach(cues);
    }

    /// One frame of music: the current region's state update (`0x00600F80`), its orders to the decks
    /// (`0x006073C0`), then the manager and the deck machine (`0x00600450`). `rng` is the game's global
    /// random state, which picks states and cues; `pal` the sound engine's, which picks a cue's entry.
    pub fn update(&mut self, dt: f32, rng: &mut Lcg, pal: &mut PalRng, cues: &mut dyn MusicCues) {
        self.update_region(dt, rng);
        self.carry_out_orders(pal, cues);
        self.update_manager(dt, pal, cues);
    }

    fn record(&self, at: StateRef) -> &MusicState {
        &self.regions[at.region].states[at.state]
    }

    /// `0x00600F80` for the current region, which holds no state before its first `AddMusicState`.
    ///
    /// A requested state is taken whether or not dynamic music is on; the flag (`+0x1160`) gates only
    /// the moves the region makes by itself. The action levels are the ones the scripts set: the update
    /// that raises them in a fight (`0x006000A0`) and the source music (`0x00600790`) are not ported.
    fn update_region(&mut self, dt: f32, rng: &mut Lcg) {
        let here = self.current_region;
        let Some(at) = self.regions[here].progress.state else { return };
        let state = self.record(at);
        let (p, flags, name) = (state.params, state.params.p5, state.name_hash);
        let thresholds = state.action_thresholds;

        let region = &self.regions[here];
        let requested = region.requested;
        let mut target = if requested == name { None } else { region.state_index(requested) };

        if !self.busy {
            let now = &mut self.regions[here].progress;
            if p.p3 + p.p1 > 0.0 {
                now.time += dt;
            }
            if p.p4 > 0.0 {
                now.level_time += dt;
            }
            if p.p6 > 0.0 {
                now.stay += dt;
            }
        }
        let [l1, l2, l3, l4] = self.action_levels;
        let level = if l2 + l1 > thresholds[1] {
            2
        } else if l4 + l3 > thresholds[0] {
            1
        } else {
            0
        };

        let now = self.regions[here].progress;
        if self.regions[here].dynamic && target.is_none() {
            if p.p4 > 0.0 && p.p4 <= now.level_time {
                target = self.draw_level_move(name, ON_LEVEL, level, rng);
            }
            if target.is_none() && !now.timed_out && p.p1 > 0.0 && p.p3 + p.p1 < now.time {
                target = self.draw_move(name, ON_TIME, rng, |_| true);
                self.regions[here].progress.timed_out = true;
            }
            if target.is_none() && flags & LEAVES_AT_END != 0 && now.picked && now.heard && !self.playing {
                target = self.draw_move(name, ON_END, rng, |_| true);
            }
        }
        if let Some(mut to) = target {
            let next = &self.regions[here].states[to];
            if next.params.p5 & PASSES_ON != 0 {
                to = self.draw_level_move(next.name_hash, ON_PASS, level, rng).unwrap_or(to);
            }
            if p.p6 <= self.regions[here].progress.stay {
                self.enter(StateRef { region: here, state: to });
            }
        }

        let at = self.regions[here].progress.state.expect("a region that held a state still does");
        let state = self.record(at);
        let (p, flags, name, bound) = (state.params, state.params.p5, state.name_hash, state.cues.clone());
        self.regions[here].requested = name;
        self.regions[here].request_pending = true;
        let now = self.regions[here].progress;
        if !now.picked && now.time >= p.p3 {
            let cue = if bound.is_empty() { 0 } else { bound[rng.next_draw() as usize % bound.len()] };
            self.orders.cue = cue;
            if flags & HOLDS == 0 {
                self.orders.play = true;
                self.orders.at_once = flags & AT_ONCE != 0;
            } else {
                self.orders.overlay = Some(true);
            }
            println!("[music] state 0x{name:08X} picks cue 0x{cue:08X}");
            self.regions[here].progress.picked = true;
        }
        let playing = self.playing;
        let now = &mut self.regions[here].progress;
        if p.p4 > 0.0 && p.p4 < now.level_time {
            now.level_time = dt;
        }
        now.time = now.time.min(p.p3 + p.p1);
        now.stay = now.stay.min(p.p6);
        now.heard |= playing;
    }

    /// `0x006015A0` and `0x00601650`: draw a move to a state that fits the action level, unless the state
    /// named `from` fits it already.
    fn draw_level_move(&self, from: u32, when: i32, level: i32, rng: &mut Lcg) -> Option<usize> {
        let states = self.region().states();
        let own = states[self.region().state_index(from)?].params.p2;
        if own == level || (own == ANY_ACTION && level >= 1) {
            return None;
        }
        self.draw_move(from, when, rng, |to| to.params.p2 == level || to.params.p2 == ANY_ACTION)
    }

    /// `0x00601940` over the moves of kind `when` from the state named `from` to a state `fits` allows:
    /// the first whose running weight passes one draw. A move can ask for a deck in use (`+0x08` = 2) or
    /// none (1); with no move of the kind nothing is drawn.
    fn draw_move(&self, from: u32, when: i32, rng: &mut Lcg, fits: impl Fn(&MusicState) -> bool) -> Option<usize> {
        let states = self.region().states();
        let moves = &states[self.region().state_index(from)?].transitions;
        let moves: Vec<&MusicTransition> = moves.iter().filter(|m| m.b == when && fits(&states[m.to])).collect();
        if moves.is_empty() {
            return None;
        }
        let drawn = rng.next_unit();
        let mut sum = 0.0f32;
        for m in moves {
            if (m.c == 1 && self.playing) || (m.c == 2 && !self.playing) {
                continue;
            }
            sum += m.a;
            if sum > drawn {
                return Some(m.to);
            }
        }
        None
    }

    /// `0x006016C0`: move the current region to `to`. A holding state keeps the one it came from; any
    /// move out of it goes back there, whatever was asked.
    fn enter(&mut self, to: StateRef) {
        let here = self.current_region;
        let now = self.regions[here].progress;
        let from = now.state.expect("the region is in a state");
        if self.record(from).params.p5 & HOLDS != 0 {
            let back = self.regions[here].held.take().unwrap_or_default();
            // A holding state is entered only from another state, which it keeps.
            self.regions[here].progress = Progress { state: back.state.or(now.state), ..back };
            self.orders.pause = Some(false);
            if back.picked {
                self.orders.cue = 0;
                self.orders.overlay = Some(false);
            }
            return;
        }
        let next = self.record(to).params;
        let region = &mut self.regions[here];
        if next.p5 & HOLDS != 0 {
            region.held = Some(now);
            self.orders.pause = Some(true);
        }
        region.progress = Progress {
            state: Some(to),
            time: if next.p5 & AT_ONCE != 0 { next.p3 } else { 0.0 },
            level_time: if region.request_pending { 0.0 } else { now.level_time },
            ..Progress::default()
        };
    }

    /// The part of `0x006073C0` between the state update and the manager: pass the orders to the decks.
    fn carry_out_orders(&mut self, pal: &mut PalRng, cues: &mut dyn MusicCues) {
        let orders = self.orders;
        if orders.play {
            self.decks.transition(orders.cue, orders.at_once, cues, pal);
            self.wanted = orders.cue;
            self.busy = true;
        }
        if let Some(paused) = orders.pause {
            self.decks.set_paused(paused, cues);
        }
        if let Some(on) = orders.overlay {
            self.decks.overlay(on.then_some(orders.cue), cues);
            self.overlaid = on;
        }
        self.orders = Orders { cue: orders.cue, at_once: orders.at_once, ..Orders::default() };
    }

    /// `0x00600450`: ask again for the wanted cue when the decks hold another, run the decks, and drop
    /// the wanted cue once the decks have run out.
    fn update_manager(&mut self, dt: f32, pal: &mut PalRng, cues: &mut dyn MusicCues) {
        if !self.busy && !self.overlaid && self.wanted != self.decks.current_cue() {
            self.decks.transition(self.wanted, false, cues, pal);
            self.busy = true;
        }
        self.decks.update(dt, cues);
        let was_playing = self.playing;
        self.busy = self.decks.busy();
        self.playing = self.decks.in_use();
        if !self.busy && !self.overlaid && was_playing && !self.playing {
            self.wanted = 0;
        }
    }

    /// Look up a declared state of the current region by name.
    pub fn state(&self, name: &str) -> Option<&MusicState> {
        let region = self.region();
        region.state_index(pandemic_hash_m2(name)).map(|i| &region.states[i])
    }

    /// `FUN_005E1600`: `Sound.TransitionMusic(state)` writes the current region's request: the state
    /// hash to `+0x115C` and 1 to `+0x1163` (`0x5E1600`). Nothing else happens here; the transition
    /// runs later from `MusicManager::Update`. Returns the requested state hash.
    pub fn request_state(&mut self, state: &str) -> u32 {
        let hash = pandemic_hash_m2(state);
        self.request_hash(hash);
        hash
    }

    /// `0x005FB430`: write a state hash into the current region's request (`+0x115C`) and set the
    /// pending byte (`+0x1163`). The exe's function does nothing while the byte at `0x00DF67F4`
    /// is zero; the port does not model that byte.
    pub fn request_hash(&mut self, hash: u32) {
        let region = self.region_mut();
        region.requested = hash;
        region.request_pending = true;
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

    /// `0x005FB3B0` (`SetDynamicMusic`) writes `+0x1160` of every region, which starts at 1.
    #[test]
    fn set_dynamic_writes_every_region() {
        let mut m = MusicStateMachine::new();
        m.add_faction_music("pmc").unwrap();
        m.add_faction_music("china").unwrap();
        assert!(m.is_dynamic());
        m.set_dynamic(false);
        assert!(m.regions().iter().all(|r| !r.dynamic()));
        assert!(!m.is_dynamic());
    }

    /// Cues that all play on, at a position that moves.
    #[derive(Default)]
    struct Cues {
        held: Vec<u32>,
        ended: bool,
    }

    impl MusicCues for Cues {
        fn start_held(&mut self, cue: u32) -> Option<crate::engine::CueHandle> {
            self.held.push(cue);
            (cue != 0).then_some(crate::engine::CueHandle(self.held.len() as u32))
        }
        fn release(&mut self, _: crate::engine::CueHandle) {}
        fn is_playing(&self, _: crate::engine::CueHandle) -> bool {
            !self.ended
        }
        fn position(&self, _: crate::engine::CueHandle) -> f32 {
            1.0
        }
        fn seek(&mut self, _: crate::engine::CueHandle, _: f32) {}
        fn set_level(&mut self, _: crate::engine::CueHandle, _: f32) {}
        fn set_paused(&mut self, _: crate::engine::CueHandle, _: bool) {}
        fn stop(&mut self, _: crate::engine::CueHandle) {}
    }

    struct Rig {
        m: MusicStateMachine,
        cues: Cues,
        rng: Lcg,
        pal: PalRng,
    }

    impl Rig {
        /// A region with `_InitializeFaction`'s states (`mrxmusic.lua`), in the last one it adds.
        fn new() -> Rig {
            let mut m = MusicStateMachine::new();
            m.add_faction_music("pmc").unwrap();
            let state = |p1, p2, p3, p4, p5| MusicStateParams { p1, p2, p3, p4, p5, p6: 0.0 };
            for (name, p) in [
                ("none", state(15.0, 0, 0.0, 2.0, 0)),
                ("explore", state(30.0, 0, 0.0, 2.0, 0)),
                ("action", state(0.0, 3, 0.0, 2.0, 0)),
                ("misc", state(0.0, -1, 0.0, 0.0, AT_ONCE)),
                ("pause", state(0.0, -1, 0.25, 0.0, HOLDS)),
                ("failure", state(0.0, -1, 0.0, 0.0, AT_ONCE | LEAVES_AT_END)),
                ("silence", state(0.0, -1, 0.0, 0.0, AT_ONCE)),
            ] {
                m.add_music_state(name, p).unwrap();
                if name != "silence" {
                    m.bind_music_cue(&format!("mu_{name}"), name).unwrap();
                }
            }
            m.add_music_transition("none", "explore", 1.0, 1, 0).unwrap();
            m.add_music_transition("explore", "none", 1.0, 1, 0).unwrap();
            m.add_music_transition("none", "action", 1.0, 0, 0).unwrap();
            m.add_music_transition("failure", "silence", 1.0, 2, 0).unwrap();
            m.attach_tables(MusicMarkers::default());
            Rig { m, cues: Cues::default(), rng: Lcg::game(), pal: PalRng::new(1) }
        }

        fn run(&mut self, frames: usize, dt: f32) {
            for _ in 0..frames {
                self.m.update(dt, &mut self.rng, &mut self.pal, &mut self.cues);
            }
        }

        fn state(&self) -> u32 {
            self.m.record(self.m.region().current_state().unwrap()).name_hash
        }
    }

    fn h(name: &str) -> u32 {
        pandemic_hash_m2(name)
    }

    /// `vzacon001.lua`'s `GetToBeach`: dynamic music goes off, then a state is asked for. It is entered on
    /// the next update and its cue goes to a deck the same frame.
    #[test]
    fn a_requested_state_plays_its_cue_with_dynamic_music_off() {
        let mut r = Rig::new();
        r.m.set_dynamic(false);
        r.m.clear_music_cues("misc");
        r.m.bind_music_cue("mu_threat", "misc").unwrap();
        r.m.request_state("misc");
        assert!(r.cues.held.is_empty());
        r.run(1, 0.5);
        assert_eq!(r.state(), h("misc"));
        assert_eq!(r.cues.held, [h("mu_threat")]);
        assert_eq!(r.m.decks().current_cue(), h("mu_threat"));
        // It stays: one start, however long the state lasts.
        r.run(100, 0.5);
        assert_eq!(r.cues.held, [h("mu_threat")]);
    }

    /// The moves a region makes by itself need dynamic music: after p1 seconds `none` moves to `explore`.
    #[test]
    fn a_state_whose_time_ran_out_moves_on_only_while_dynamic() {
        for dynamic in [false, true] {
            let mut r = Rig::new();
            r.m.set_dynamic(dynamic);
            r.m.request_state("none");
            // Frame 1 enters the state; its clock stands still for frames 2 and 3, while the first cue
            // fades in, and reads 15 s after frame 33.
            r.run(33, 0.5);
            assert_eq!(r.state(), h("none"));
            r.run(1, 0.5);
            let next = if dynamic { "explore" } else { "none" };
            assert_eq!(r.state(), h(next));
        }
    }

    /// An action level over the state's second threshold moves `none` to `action` at the next look.
    #[test]
    fn an_action_level_moves_to_a_state_that_fits_it() {
        let mut r = Rig::new();
        r.m.request_state("none");
        r.run(5, 0.5);
        r.m.set_action_levels([3.0, 0.0, 0.0, 0.0]);
        r.run(5, 0.5);
        assert_eq!(r.state(), h("action"));
    }

    /// A holding state waits out its delay, lays its cue over the paused decks, and goes back to the
    /// state it came from whatever is asked next.
    #[test]
    fn a_holding_state_returns_to_the_one_it_came_from() {
        let mut r = Rig::new();
        r.m.request_state("misc");
        r.run(10, 0.5);
        r.m.request_state("pause");
        r.run(1, 0.125);
        assert_eq!(r.cues.held, [h("mu_misc")], "0.25 s of delay");
        r.run(2, 0.125);
        assert_eq!(r.cues.held, [h("mu_misc"), h("mu_pause")]);
        r.m.request_state("silence");
        r.run(1, 0.125);
        assert_eq!(r.state(), h("misc"));
        r.run(10, 0.125);
        assert_eq!(r.cues.held, [h("mu_misc"), h("mu_pause")], "the held cue goes on; nothing starts again");
    }

    /// A state that leaves at its end moves on once its cue has been heard and the decks ran out.
    #[test]
    fn a_state_leaves_when_its_music_has_ended() {
        let mut r = Rig::new();
        r.m.request_state("failure");
        r.run(10, 0.5);
        assert_eq!(r.state(), h("failure"));
        r.cues.ended = true;
        r.run(3, 0.5);
        assert_eq!(r.state(), h("silence"));
    }

    /// `FUN_005E1600`: a request writes the state hash and the pending flag of the current region.
    #[test]
    fn a_request_writes_the_region_state_and_flag() {
        let mut m = MusicStateMachine::new();
        m.add_faction_music("pmc").unwrap();
        let hash = m.request_state("misc_1");
        assert_eq!(hash, pandemic_hash_m2("misc_1"));
        assert_eq!(m.region().requested(), hash);
        assert!(m.region().request_pending());
    }
}

/// The exe's own bytes against the items above: each test reads the vectors file `mercs2_probe fn-vectors` wrote for one
/// function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the row's inputs to the port's item and compares
/// every captured output bit for bit.
#[cfg(test)]
mod fn_vectors_i1_audio {
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        v
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// A state record that carries only a name hash.
    fn named(hash: u32) -> MusicState {
        MusicState { name_hash: hash, ..MusicState::initial() }
    }

    /// `0x00601470` against `MusicRegion::state_index`: a hit returns the record's address, anything else 0.
    #[test]
    fn fn_00601470_find_state_by_hash() {
        let v = load(include_str!("../tests/fn_vectors/00601470.vec"), "0x00601470");
        assert_eq!(v.cases.len(), 79);
        let (mut none, mut first, mut later, mut miss) = (0, 0, 0, 0);
        for c in &v.cases {
            let (region, hash) = (&c.inputs[0], c.input_u32(1));
            let base = word(region, 0x119C);
            let count = word(region, 0x1158) as i32;
            let r = MusicRegion {
                states: (0..count.max(0) as usize).map(|i| named(word(region, i * 0x128))).collect(),
                ..MusicRegion::default()
            };
            let want = r.state_index(hash).map_or(0, |i| base.wrapping_add(i as u32 * 0x128));
            assert_eq!(c.output_u32(0), want, "case {} count {count} hash {hash:#x}", c.index);
            match r.state_index(hash) {
                _ if count <= 0 => none += 1,
                Some(0) => first += 1,
                Some(_) => later += 1,
                None => miss += 1,
            }
        }
        assert!(none > 0 && first > 0 && later > 0 && miss > 0, "every branch: {none} none, {first} first, {later} later, {miss} miss");
    }

    /// The three 8-byte windows `[region + 0x115C ..)` of `0x005FB430` as the port holds them: the request word, the dynamic
    /// and timer-update bytes, the unmodelled byte as the exe's input has it, and the pending byte.
    fn window_8(r: &MusicRegion, input: &[u8]) -> Vec<u8> {
        let mut b = r.requested.to_le_bytes().to_vec();
        b.extend([u8::from(r.dynamic), u8::from(r.timer_update), input[6], u8::from(r.request_pending)]);
        b
    }

    fn load_windows(m: &mut MusicStateMachine, c: &Case, first: usize, skip: usize) {
        for j in 0..3 {
            let w = &c.inputs[first + j];
            let r = &mut m.regions[j];
            if skip == 0 {
                r.requested = word(w, 0);
            }
            r.dynamic = w[4 - skip] != 0;
            r.timer_update = w[5 - skip] != 0;
            r.request_pending = w[7 - skip] != 0;
        }
    }

    /// `0x005FB430` against `MusicStateMachine::request_hash`: the current region's request word and pending byte; the
    /// other bytes of every region as they were. Rows run with the gate byte `0x00DF67F4` set (the port has no such gate).
    #[test]
    fn fn_005fb430_request_hash() {
        let v = load(include_str!("../tests/fn_vectors/005fb430.vec"), "0x005fb430");
        assert_eq!(v.cases.len(), 107);
        let mut seen = [0usize; 3];
        for c in &v.cases {
            let mut m = MusicStateMachine::new();
            for name in ["a", "b", "c"] {
                m.add_faction_music(name).unwrap();
            }
            let cur = word(&c.inputs[2], 0) as usize;
            m.current_region = cur;
            load_windows(&mut m, c, 3, 0);
            m.request_hash(c.input_u32(1));
            for j in 0..3 {
                assert_eq!(c.outputs[j], window_8(&m.regions[j], &c.inputs[3 + j]), "case {} region {j} current {cur}", c.index);
            }
            seen[cur] += 1;
        }
        assert!(seen.iter().all(|&n| n > 0), "every region was the current one: {seen:?}");
    }

    /// `0x005FB3F0` against `MusicStateMachine::set_timer_update`: byte `+0x1161` of the first `count` regions; every other
    /// byte as it was. Rows run with the gate byte `0x00DF67F4` set (the port has no such gate).
    #[test]
    fn fn_005fb3f0_set_timer_update() {
        let v = load(include_str!("../tests/fn_vectors/005fb3f0.vec"), "0x005fb3f0");
        assert_eq!(v.cases.len(), 74);
        let (mut counts, mut flags) = ([0usize; 5], [0usize; 2]);
        for c in &v.cases {
            let count = word(&c.inputs[2], 0) as i32;
            let flag = c.inputs[1][0] != 0;
            let mut m = MusicStateMachine::new();
            for i in 0..count.max(0) {
                m.add_faction_music(&format!("r{i}")).unwrap();
            }
            load_windows(&mut m, c, 3, 4);
            m.set_timer_update(flag);
            for j in 0..3 {
                let r = &m.regions[j];
                let want = [u8::from(r.dynamic), u8::from(r.timer_update), c.inputs[3 + j][2], u8::from(r.request_pending)];
                assert_eq!(c.outputs[j], want, "case {} region {j} count {count} flag {flag}", c.index);
            }
            counts[(count + 1) as usize] += 1;
            flags[usize::from(flag)] += 1;
        }
        assert!(counts.iter().all(|&n| n > 0) && flags.iter().all(|&n| n > 0), "every count and flag: {counts:?} {flags:?}");
    }

    /// The words of a state record that the port holds, as `MusicState::initial` has them: every one compared with the
    /// 0x128 bytes the exe left. The transition slots (`+0x4..+0xF4`), the cue words (`+0xF8..+0x104`) and the three bytes
    /// after the flags are not in the port's record (its lists hold only what was added).
    fn record_bytes(s: &MusicState) -> Vec<(usize, Vec<u8>)> {
        vec![
            (0x0, s.name_hash.to_le_bytes().to_vec()),
            (0xF4, (s.transitions.len() as u32).to_le_bytes().to_vec()),
            (0x104, (s.cues.len() as u32).to_le_bytes().to_vec()),
            (0x108, s.params.p1.to_bits().to_le_bytes().to_vec()),
            (0x10C, s.params.p2.to_le_bytes().to_vec()),
            (0x110, s.params.p3.to_bits().to_le_bytes().to_vec()),
            (0x114, s.params.p4.to_bits().to_le_bytes().to_vec()),
            (0x118, s.params.p6.to_bits().to_le_bytes().to_vec()),
            (0x11C, vec![s.params.p5]),
            (0x120, s.action_thresholds[0].to_bits().to_le_bytes().to_vec()),
            (0x124, s.action_thresholds[1].to_bits().to_le_bytes().to_vec()),
        ]
    }

    /// The words and bytes of a region table's tail (`+0x1158..+0x119C`) that the port holds, at their offsets: the state
    /// count, the request, the flag bytes, the place in the current state and the place of the state a holding one will
    /// return to (zero when none). The bytes `+0x1162`, `+0x1176..+0x1177` and `+0x1178` are not in the port; the
    /// byte `+0x1162` and the word `+0x1178` are listed as zero, which is what both region initialisers write there.
    fn region_fields(r: &MusicRegion) -> Vec<(usize, Vec<u8>)> {
        let place = |at: usize, p: &Progress| {
            vec![
                (at, vec![0u8; 4]),
                (at + 4, p.time.to_bits().to_le_bytes().to_vec()),
                (at + 8, p.level_time.to_bits().to_le_bytes().to_vec()),
                (at + 12, p.stay.to_bits().to_le_bytes().to_vec()),
                (at + 16, vec![u8::from(p.picked), u8::from(p.heard)]),
                (at + 20, vec![0u8; 4]),
                (at + 24, vec![u8::from(p.timed_out)]),
            ]
        };
        let mut fields = vec![
            (0x1158, (r.states.len() as u32).to_le_bytes().to_vec()),
            (0x115C, r.requested.to_le_bytes().to_vec()),
            (0x1160, vec![u8::from(r.dynamic), u8::from(r.timer_update), 0, u8::from(r.request_pending)]),
        ];
        assert!(r.progress.state.is_none() && r.held.is_none(), "a fresh region is in no state and holds none");
        fields.extend(place(0x1164, &r.progress));
        fields.extend(place(0x1180, &Progress::default()));
        fields
    }

    /// `0x00600350` against `MusicStateMachine::reset`: a machine that holds regions, states, locks, hashes and action
    /// levels, reset, and the fields of the music block the function writes: the 12 names, the count, the current region,
    /// the faction lock, the root, active and hijack hashes and the 12 region tables' tails. The action levels and the
    /// action-level lock stay as they were (the exe's bytes there are still the pattern the spec poked).
    #[test]
    fn fn_00600350_reset_part() {
        let v = load(include_str!("../tests/fn_vectors/00600350.vec"), "0x00600350");
        assert_eq!(v.cases.len(), 1);
        let c = &v.cases[0];
        let mut m = MusicStateMachine::new();
        for name in ["pmc", "china", "ua"] {
            m.add_faction_music(name).unwrap();
            m.add_music_state("s", MusicStateParams::default()).unwrap();
        }
        m.lock_faction_music(true);
        m.lock_action_level_music(true);
        m.set_action_levels([1.0, 2.0, 3.0, 4.0]);
        m.set_root_faction_region("pmc");
        m.activate_faction_region();
        m.set_hijack_music("a", "b");
        m.reset();
        let sys = &c.outputs[0];
        // Window `+0xD894..+0xD924`: names, count, current region, action levels (untouched), the lock bytes and hashes.
        assert!(sys[..0x30].iter().all(|&b| b == 0) && m.region_names().is_empty(), "no region name");
        assert_eq!(word(sys, 0x30), m.region_names().len() as u32, "region count");
        assert_eq!(word(sys, 0x34), m.current_region_index() as u32, "current region");
        assert_eq!(sys[0x7C], u8::from(m.is_faction_locked()), "faction lock");
        assert_eq!((sys[0x7D], m.is_action_level_locked()), (0x5A, true), "the action-level lock is not written");
        assert_eq!(m.action_levels(), [1.0, 2.0, 3.0, 4.0], "the action levels are not written");
        assert!(sys[0x38..0x78].iter().all(|&b| b == 0x5A), "the exe leaves the action levels as they were");
        assert_eq!(word(sys, 0x80), m.root_region, "root region");
        assert_eq!(word(sys, 0x84), m.active_region, "active region");
        assert_eq!([word(sys, 0x88), word(sys, 0x8C)], m.hijack_states(), "hijack states");
        for (i, region) in m.regions.iter().enumerate() {
            let window = &c.outputs[1 + i];
            for (at, bytes) in region_fields(region) {
                let at = at - 0x1158;
                assert_eq!(&window[at..at + bytes.len()], &bytes[..], "region {i} offset {:#x}", at + 0x1158);
            }
        }
    }

    /// `0x005F9510` against `MusicState::initial`: every field the port holds. The exe's transition slots each hold
    /// `{0, 1.0, 0, 0}` (`0x005F94F0`); the port has no slot to compare.
    #[test]
    fn fn_005f9510_state_record_initial_part() {
        let v = load(include_str!("../tests/fn_vectors/005f9510.vec"), "0x005f9510");
        assert_eq!(v.cases.len(), 22);
        let want = MusicState::initial();
        for c in &v.cases {
            let out = &c.outputs[0];
            for (at, bytes) in record_bytes(&want) {
                assert_eq!(&out[at..at + bytes.len()], &bytes[..], "case {} offset {at:#x}", c.index);
            }
        }
    }

    /// `0x005F9440` against `MusicRegion::initial` and `MusicState::initial`: the 15 state records (each as the record
    /// constructor leaves it) and every field of the region the port holds. The exe's bytes `+0x1162` and `+0x1178` (not in
    /// the port) are zero on every row.
    #[test]
    fn fn_005f9440_region_initial_part() {
        let v = load(include_str!("../tests/fn_vectors/005f9440.vec"), "0x005f9440");
        assert_eq!(v.cases.len(), 14);
        let fields = region_fields(&MusicRegion::initial());
        for c in &v.cases {
            let out = &c.outputs[0];
            for i in 0..MAX_STATES {
                for (at, bytes) in record_bytes(&MusicState::initial()) {
                    let at = i * 0x128 + at;
                    assert_eq!(&out[at..at + bytes.len()], &bytes[..], "case {} record {i} offset {:#x}", c.index, at - i * 0x128);
                }
            }
            for (at, bytes) in &fields {
                assert_eq!(&out[*at..*at + bytes.len()], &bytes[..], "case {} offset {at:#x}", c.index);
            }
        }
    }
}
